//! Negociación del emparejamiento (igual en ambos lados).
//!
//! 1. Cada lado manda `Trusted` (ya conoce la clave del otro) o `NeedsConfirmation`.
//! 2. Si los dos mandaron `Trusted`, listo.
//! 3. Si no, los **dos** muestran el código de 6 dígitos y mandan la decisión del
//!    usuario (`Accepted` o `Rejected`). Que ambos lo muestren aunque uno ya confíe
//!    permite comparar el código siempre.

use phonemic_protocol::{ControlMessage, PairingDecision};
use tokio::io::AsyncRead;
use tokio::sync::oneshot;
use tokio::time::sleep;

use crate::channel::ControlChannel;
use crate::{NetError, PAIRING_TIMEOUT};

/// Pedido de confirmación para la interfaz: mostrar `sas` y responder por `reply`.
#[derive(Debug)]
pub struct PairingPrompt {
    pub peer_name: String,
    pub fingerprint: String,
    /// Código de 6 dígitos (usar `phonemic_crypto::format_sas` para mostrarlo).
    pub sas: u32,
    /// `false` si este lado ya confía en el otro (lo conoce, o lo verificó por QR):
    /// solo hay que *mostrar* el código para que el otro lado lo compare, y la
    /// respuesta por `reply` se ignora.
    pub needs_answer: bool,
    pub reply: oneshot::Sender<bool>,
}

/// Resultado del emparejamiento.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingOutcome {
    /// Ambos ya se conocían.
    AlreadyTrusted,
    /// El usuario confirmó el código: hay que guardar al otro como de confianza.
    NewlyPaired,
}

async fn expect_pairing<R: AsyncRead + Unpin>(ch: &mut ControlChannel<R>) -> Result<PairingDecision, NetError> {
    match ch.recv_control(PAIRING_TIMEOUT, "emparejamiento").await? {
        ControlMessage::Pairing(d) => Ok(d),
        other => Err(NetError::Unexpected(format!("se esperaba Pairing, llegó {other:?}"))),
    }
}

/// Ejecuta la negociación. `ask(needs_answer)` se llama solo si hay que mostrar el
/// código y devuelve el receptor de la respuesta del usuario.
///
/// Si este lado ya confía en el otro y el otro no, este lado acepta solo
/// (`ask(false)`, solo para mostrar el código) y el otro lado es quien confirma.
pub async fn negotiate<R, F>(
    ch: &mut ControlChannel<R>,
    locally_trusted: bool,
    ask: F,
) -> Result<PairingOutcome, NetError>
where
    R: AsyncRead + Unpin,
    F: FnOnce(bool) -> oneshot::Receiver<bool>,
{
    let mine = if locally_trusted {
        PairingDecision::Trusted
    } else {
        PairingDecision::NeedsConfirmation
    };
    ch.send(&ControlMessage::Pairing(mine))?;
    let theirs = expect_pairing(ch).await?;
    match theirs {
        PairingDecision::Rejected => return Err(NetError::PairingRejected),
        PairingDecision::Accepted => {
            return Err(NetError::Unexpected("Accepted antes de tiempo".into()));
        }
        PairingDecision::Trusted if mine == PairingDecision::Trusted => {
            return Ok(PairingOutcome::AlreadyTrusted);
        }
        _ => {}
    }

    let mut peer_accepted = false;
    let accepted = if mine == PairingDecision::Trusted {
        drop(ask(false));
        true
    } else {
        // Mientras el usuario decide hay que seguir escuchando: si el otro lado
        // rechaza o se desconecta, se sale enseguida y la pregunta se cierra
        // (al soltar `rx`, `PairingPrompt::reply` queda cerrado).
        let mut rx = ask(true);
        let deadline = sleep(PAIRING_TIMEOUT);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                biased;
                r = &mut rx => break matches!(r, Ok(true)),
                _ = &mut deadline => break false,
                r = expect_pairing(ch) => match r? {
                    PairingDecision::Accepted if !peer_accepted => peer_accepted = true,
                    PairingDecision::Rejected => return Err(NetError::PairingRejected),
                    other => return Err(NetError::Unexpected(format!("{other:?} fuera de lugar"))),
                },
            }
        }
    };
    let decision = if accepted {
        PairingDecision::Accepted
    } else {
        PairingDecision::Rejected
    };
    ch.send(&ControlMessage::Pairing(decision))?;
    if !accepted {
        return Err(NetError::PairingRejected);
    }
    if peer_accepted {
        return Ok(PairingOutcome::NewlyPaired);
    }
    match expect_pairing(ch).await? {
        PairingDecision::Accepted => Ok(PairingOutcome::NewlyPaired),
        _ => Err(NetError::PairingRejected),
    }
}
