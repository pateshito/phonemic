//! Lectura y escritura de frames sobre TCP, y el canal de control cifrado.

use std::sync::{Arc, Mutex};

use phonemic_crypto::{Handshake, Identity, Role, SecureTransport, Session};
use phonemic_protocol::frame::{FrameDecoder, FrameKind, encode_frame};
use phonemic_protocol::{ByeReason, ControlMessage};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::NetError;

/// Bytes ya codificados como frame, listos para escribir en el socket.
pub type FrameSender = mpsc::UnboundedSender<Vec<u8>>;

/// Codifica un frame completo.
pub fn frame_bytes(kind: FrameKind, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 5);
    // Los cuerpos que generamos nunca superan MAX_FRAME_LEN.
    encode_frame(kind, body, &mut out).expect("frame demasiado grande");
    out
}

/// Lector de frames. `next` es cancel-safe (se puede usar dentro de `select!`).
pub struct FrameReader<R> {
    inner: R,
    dec: FrameDecoder,
    buf: Box<[u8; 16 * 1024]>,
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            dec: FrameDecoder::new(),
            buf: Box::new([0; 16 * 1024]),
        }
    }

    pub async fn next(&mut self) -> Result<(FrameKind, Vec<u8>), NetError> {
        loop {
            if let Some(frame) = self.dec.next_frame()? {
                return Ok(frame);
            }
            let n = self.inner.read(&mut self.buf[..]).await?;
            if n == 0 {
                return Err(NetError::Closed);
            }
            self.dec.push(&self.buf[..n]);
        }
    }
}

/// Lanza la tarea que escribe en el socket todo lo que llega por el canal.
/// Termina cuando se sueltan todos los `FrameSender` (y entonces cierra el socket).
pub fn spawn_writer<W>(mut w: W) -> (FrameSender, JoinHandle<()>)
where
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let handle = tokio::spawn(async move {
        while let Some(bytes) = rx.recv().await {
            if w.write_all(&bytes).await.is_err() {
                break;
            }
        }
        let _ = w.shutdown().await;
    });
    (tx, handle)
}

/// Espera a que salga lo pendiente (el `Bye`) y cierra. Si el otro lado dejó de leer
/// (túnel USB trabado, red caída) la escritura no termina nunca: se corta para no
/// dejar un socket colgado por cada reintento.
pub async fn finish_writer(mut writer: JoinHandle<()>) {
    if timeout(std::time::Duration::from_secs(1), &mut writer).await.is_err() {
        writer.abort();
    }
}

/// Ejecuta el handshake Noise XX intercambiando frames `Handshake`.
pub async fn handshake<R: AsyncRead + Unpin>(
    reader: &mut FrameReader<R>,
    tx: &FrameSender,
    role: Role,
    identity: &Identity,
) -> Result<Session, NetError> {
    let mut hs = Handshake::new(role, identity)?;
    while !hs.is_finished() {
        if hs.is_my_turn() {
            let msg = hs.write_message()?;
            tx.send(frame_bytes(FrameKind::Handshake, &msg))
                .map_err(|_| NetError::Closed)?;
        } else {
            let (kind, body) = reader.next().await?;
            if kind != FrameKind::Handshake {
                return Err(NetError::Unexpected(format!("{kind:?} durante el handshake")));
            }
            hs.read_message(&body)?;
        }
    }
    Ok(hs.finish()?)
}

/// Lo que puede llegar por TCP después del handshake.
#[derive(Debug)]
pub enum Incoming {
    Control(ControlMessage),
    /// Datagrama de audio por el túnel TCP (modo USB).
    Audio(Vec<u8>),
}

/// Canal de control cifrado sobre una conexión TCP.
pub struct ControlChannel<R> {
    pub reader: FrameReader<R>,
    pub tx: FrameSender,
    /// Compartido con el hilo de audio (que cifra/descifra con contadores propios).
    pub transport: Arc<Mutex<SecureTransport>>,
}

impl<R: AsyncRead + Unpin> ControlChannel<R> {
    pub fn new(reader: FrameReader<R>, tx: FrameSender, transport: SecureTransport) -> Self {
        Self {
            reader,
            tx,
            transport: Arc::new(Mutex::new(transport)),
        }
    }

    /// Cifra y encola un mensaje. Cifrar y encolar ocurren juntos, así el orden de
    /// los nonces coincide con el orden en el cable.
    pub fn send(&self, msg: &ControlMessage) -> Result<(), NetError> {
        let ct = lock(&self.transport).seal_control(&msg.to_bytes())?;
        self.tx
            .send(frame_bytes(FrameKind::Control, &ct))
            .map_err(|_| NetError::Closed)
    }

    /// Recibe el próximo frame (cancel-safe).
    pub async fn recv(&mut self) -> Result<Incoming, NetError> {
        let (kind, body) = self.reader.next().await?;
        match kind {
            FrameKind::Control => {
                let pt = lock(&self.transport).open_control(&body)?;
                Ok(Incoming::Control(ControlMessage::from_bytes(&pt)?))
            }
            FrameKind::Audio => Ok(Incoming::Audio(body)),
            FrameKind::Handshake => Err(NetError::Unexpected("handshake fuera de lugar".into())),
        }
    }

    /// Espera el próximo mensaje de control (ignora audio). `Bye` se convierte en error.
    pub async fn recv_control(
        &mut self,
        limit: std::time::Duration,
        what: &'static str,
    ) -> Result<ControlMessage, NetError> {
        let fut = async {
            loop {
                match self.recv().await? {
                    Incoming::Control(ControlMessage::Bye(reason)) => return Err(NetError::Bye(reason)),
                    Incoming::Control(m) => return Ok(m),
                    Incoming::Audio(_) => {}
                }
            }
        };
        timeout(limit, fut).await.map_err(|_| NetError::Timeout(what))?
    }

    /// Manda `Bye` sin importar si falla (la conexión puede estar muriendo).
    pub fn bye(&self, reason: ByeReason) {
        let _ = self.send(&ControlMessage::Bye(reason));
    }
}

/// `lock()` que sobrevive a un panic en otro hilo (el estado del cifrado sigue siendo válido).
pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
