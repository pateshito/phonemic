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
use tokio::time::timeout;

use crate::channel::ControlChannel;
use crate::{NetError, PAIRING_TIMEOUT};

/// Pedido de confirmación para la interfaz: mostrar `sas` y responder por `reply`.
#[derive(Debug)]
pub struct PairingPrompt {
    pub peer_name: String,
    pub fingerprint: String,
    /// Código de 6 dígitos (usar `phonemic_crypto::format_sas` para mostrarlo).
    pub sas: u32,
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

/// Ejecuta la negociación. `ask` se llama solo si hay que confirmar el código y
/// devuelve el receptor de la respuesta del usuario.
pub async fn negotiate<R, F>(
    ch: &mut ControlChannel<R>,
    locally_trusted: bool,
    ask: F,
) -> Result<PairingOutcome, NetError>
where
    R: AsyncRead + Unpin,
    F: FnOnce() -> oneshot::Receiver<bool>,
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

    let rx = ask();
    let accepted = matches!(timeout(PAIRING_TIMEOUT, rx).await, Ok(Ok(true)));
    let decision = if accepted {
        PairingDecision::Accepted
    } else {
        PairingDecision::Rejected
    };
    ch.send(&ControlMessage::Pairing(decision))?;
    if !accepted {
        return Err(NetError::PairingRejected);
    }
    match expect_pairing(ch).await? {
        PairingDecision::Accepted => Ok(PairingOutcome::NewlyPaired),
        _ => Err(NetError::PairingRejected),
    }
}
