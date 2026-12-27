//! Servidor del PC: recibe conexiones del celular y entrega el audio.
//!
//! * TCP y UDP en el mismo puerto (por defecto 47820).
//! * Una sola sesión activa. Si el mismo celular (u otro de confianza) se conecta
//!   de nuevo, la conexión nueva reemplaza a la vieja: así se pasa de Wi-Fi a USB,
//!   o se recupera de un corte, sin reiniciar nada en el PC.
//! * El PC nunca manda audio ni UDP: solo recibe. No hay problemas de NAT.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use log::{debug, info, warn};
use phonemic_crypto::{Identity, Role, SecureTransport, TrustStore, TrustedDevice};
use phonemic_protocol::audio::{AudioHeader, OuterHeader};
use phonemic_protocol::{ByeReason, ControlMessage, MAX_DATAGRAM, PROTOCOL_VERSION, StreamConfig};
use tokio::net::tcp::OwnedReadHalf;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant as TokioInstant, interval, sleep_until, timeout};

use crate::channel::{ControlChannel, FrameReader, Incoming, finish_writer, handshake, lock, spawn_writer};
use crate::mute::{MuteSwitch, supports_sync};
use crate::pairing::{PairingOutcome, PairingPrompt, negotiate};
use crate::{HANDSHAKE_TIMEOUT, IDLE_TIMEOUT, KEEPALIVE_INTERVAL, NetError, SETUP_TIMEOUT, micros_since, session_id_from_hash};

/// Estadísticas que el receptor reporta al celular cada segundo.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReceiverStats {
    /// Paquetes recibidos desde el último reporte.
    pub received: u32,
    /// Frames perdidos desde el último reporte.
    pub lost: u32,
    pub jitter_us: u32,
    pub buffer_ms: u16,
}

/// Destino del audio recibido (en el PC: jitter buffer + reproducción).
///
/// Los métodos se llaman desde tareas de red: deben ser rápidos y no bloquear.
pub trait AudioSink: Send + Sync + 'static {
    /// Empieza una sesión (o cambia la configuración): reiniciar el jitter buffer.
    fn session_started(&self, peer_name: &str, config: &StreamConfig);
    /// Llegó un paquete autenticado.
    fn packet(&self, seq: u32, header: &AudioHeader, payload: &[u8], arrival_us: u64);
    /// Terminó la sesión: emitir silencio.
    fn session_ended(&self);
    /// Estadísticas para el ReceiverReport (desde el último llamado).
    fn report(&self) -> ReceiverStats;
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Dirección de escucha, p. ej. `0.0.0.0:47820`.
    pub bind: SocketAddr,
    pub server_name: String,
    pub identity: Identity,
    /// Dónde guardar los dispositivos de confianza (`None` = solo en memoria).
    pub trust_path: Option<PathBuf>,
    /// Silencio del PC; se mantiene igual al del celular conectado.
    pub mute: Arc<MuteSwitch>,
}

/// Eventos para la interfaz o el log.
#[derive(Debug)]
pub enum ServerEvent {
    Listening { addr: SocketAddr },
    Connecting { peer: SocketAddr },
    /// Hay que mostrar el código de 6 dígitos y responder.
    PairingRequest(PairingPrompt),
    Paired { name: String, fingerprint: String },
    Streaming { name: String, peer: SocketAddr, config: StreamConfig },
    /// Silenciaron o reactivaron desde el celular (ya aplicado a `ServerConfig::mute`).
    Muted { name: String, muted: bool },
    Disconnected { name: String, reason: String },
}

struct Active {
    conn_id: u64,
    session_id: u32,
    transport: Arc<Mutex<SecureTransport>>,
    kick: watch::Sender<Option<ByeReason>>,
}

struct Inner {
    server_name: String,
    identity: Identity,
    udp_port: u16,
    trust: Mutex<TrustStore>,
    trust_path: Option<PathBuf>,
    active: Mutex<Option<Active>>,
    sink: Arc<dyn AudioSink>,
    mute: Arc<MuteSwitch>,
    events: mpsc::UnboundedSender<ServerEvent>,
    clock: Instant,
    next_conn_id: AtomicU64,
}

pub struct Server {
    tcp: TcpListener,
    udp: UdpSocket,
    inner: Arc<Inner>,
}

impl Server {
    /// Abre los sockets. Con puerto 0 elige uno libre (útil para tests).
    pub async fn bind(
        cfg: ServerConfig,
        sink: Arc<dyn AudioSink>,
        events: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<Self, NetError> {
        let tcp = TcpListener::bind(cfg.bind).await?;
        let addr = tcp.local_addr()?;
        let udp = UdpSocket::bind(addr).await?;
        let trust = match &cfg.trust_path {
            Some(p) => TrustStore::load(p)?,
            None => TrustStore::default(),
        };
        Ok(Self {
            tcp,
            udp,
            inner: Arc::new(Inner {
                server_name: cfg.server_name,
                identity: cfg.identity,
                udp_port: addr.port(),
                trust: Mutex::new(trust),
                trust_path: cfg.trust_path,
                active: Mutex::new(None),
                sink,
                mute: cfg.mute,
                events,
                clock: Instant::now(),
                next_conn_id: AtomicU64::new(1),
            }),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.tcp.local_addr().expect("socket TCP sin dirección")
    }

    /// Acceso a la lista de celulares emparejados mientras el servidor corre.
    pub fn handle(&self) -> ServerHandle {
        ServerHandle {
            inner: self.inner.clone(),
        }
    }

    /// Atiende conexiones hasta que `shutdown` pase a `true`.
    pub async fn run(self, mut shutdown: watch::Receiver<bool>) -> Result<(), NetError> {
        let addr = self.local_addr();
        let _ = self.inner.events.send(ServerEvent::Listening { addr });
        info!("escuchando en {addr} (TCP y UDP)");

        let udp_task = tokio::spawn(udp_loop(self.inner.clone(), self.udp, shutdown.clone()));
        let mut conns = tokio::task::JoinSet::new();

        loop {
            tokio::select! {
                r = self.tcp.accept() => {
                    let (stream, peer) = match r {
                        Ok(x) => x,
                        Err(e) => {
                            warn!("accept: {e}");
                            continue;
                        }
                    };
                    let inner = self.inner.clone();
                    let sd = shutdown.clone();
                    conns.spawn(async move {
                        let _ = inner.events.send(ServerEvent::Connecting { peer });
                        let (name, result) = handle_conn(&inner, stream, peer, sd).await;
                        let reason = match result {
                            Ok(r) => format!("{r:?}"),
                            Err(e) => e.to_string(),
                        };
                        info!("{peer} ({name}) desconectado: {reason}");
                        let _ = inner.events.send(ServerEvent::Disconnected { name, reason });
                    });
                }
                Some(_) = conns.join_next(), if !conns.is_empty() => {}
                _ = shutdown.changed() => break,
            }
        }

        // Las conexiones ven el mismo `shutdown`, mandan Bye y terminan.
        let _ = timeout(std::time::Duration::from_secs(2), async {
            while conns.join_next().await.is_some() {}
        })
        .await;
        udp_task.abort();
        Ok(())
    }
}

/// Para que la interfaz vea y borre celulares emparejados sin parar el servidor.
#[derive(Clone)]
pub struct ServerHandle {
    inner: Arc<Inner>,
}

impl ServerHandle {
    pub fn trusted_devices(&self) -> Vec<TrustedDevice> {
        lock(&self.inner.trust).devices().to_vec()
    }

    /// Olvida un celular: la próxima vez tendrá que emparejarse de nuevo.
    pub fn forget(&self, fingerprint: &str) -> bool {
        let mut store = lock(&self.inner.trust);
        let removed = store.remove(fingerprint);
        if removed {
            self.inner.save_trust(&store);
        }
        removed
    }
}

impl Inner {
    /// Procesa un datagrama de audio (llegado por UDP o por el túnel TCP).
    fn handle_datagram(&self, data: &[u8]) {
        let Ok((outer, sealed)) = OuterHeader::parse(data) else {
            return;
        };
        let transport = match lock(&self.active).as_ref() {
            Some(a) if a.session_id == outer.session_id => a.transport.clone(),
            _ => return, // sesión vieja o desconocida
        };
        let mut plain = [0u8; MAX_DATAGRAM];
        let n = match lock(&transport).open_audio(outer.seq, sealed, &mut plain) {
            Ok(n) => n,
            Err(e) => {
                debug!("datagrama descartado: {e}");
                return;
            }
        };
        if let Ok((header, payload)) = AudioHeader::decode(&plain[..n]) {
            self.sink
                .packet(outer.seq, &header, payload, micros_since(self.clock));
        }
    }

    fn save_trust(&self, store: &TrustStore) {
        if let Some(p) = &self.trust_path {
            if let Err(e) = store.save(p) {
                warn!("no se pudo guardar {}: {e}", p.display());
            }
        }
    }
}

async fn udp_loop(inner: Arc<Inner>, udp: UdpSocket, mut shutdown: watch::Receiver<bool>) {
    let mut buf = [0u8; 2048];
    loop {
        tokio::select! {
            r = udp.recv_from(&mut buf) => match r {
                Ok((n, _from)) => inner.handle_datagram(&buf[..n]),
                Err(e) => debug!("udp: {e}"),
            },
            _ = shutdown.changed() => break,
        }
    }
}

/// Atiende una conexión. Devuelve el nombre del celular y cómo terminó.
async fn handle_conn(
    inner: &Arc<Inner>,
    stream: TcpStream,
    peer: SocketAddr,
    mut shutdown: watch::Receiver<bool>,
) -> (String, Result<ByeReason, NetError>) {
    let _ = stream.set_nodelay(true);
    let (rd, wr) = stream.into_split();
    let mut reader = FrameReader::new(rd);
    let (tx, writer) = spawn_writer(wr);

    let mut name = peer.to_string();
    let result = async {
        let session = timeout(
            HANDSHAKE_TIMEOUT,
            handshake(&mut reader, &tx, Role::Responder, &inner.identity),
        )
        .await
        .map_err(|_| NetError::Timeout("handshake"))??;
        let session_id = session_id_from_hash(&session.handshake_hash);
        let remote = session.remote_public;
        let fingerprint = session.remote_fingerprint();
        let sas = session.sas();
        let mut ch = ControlChannel::new(reader, tx.clone(), session.transport);

        // Hello / HelloAck
        let ControlMessage::Hello {
            protocol_version,
            device_name,
            app_version,
        } = ch.recv_control(SETUP_TIMEOUT, "Hello").await?
        else {
            return Err(NetError::Unexpected("se esperaba Hello".into()));
        };
        if protocol_version != PROTOCOL_VERSION {
            ch.bye(ByeReason::VersionMismatch);
            return Err(NetError::VersionMismatch {
                local: PROTOCOL_VERSION,
                remote: protocol_version,
            });
        }
        name = device_name.clone();
        ch.send(&ControlMessage::HelloAck {
            protocol_version: PROTOCOL_VERSION,
            server_name: inner.server_name.clone(),
            session_id,
            udp_port: inner.udp_port,
        })?;

        // Emparejamiento
        let trusted = lock(&inner.trust).is_trusted(&remote);
        let outcome = negotiate(&mut ch, trusted, |needs_answer| {
            let (reply, rx) = oneshot::channel();
            let _ = inner.events.send(ServerEvent::PairingRequest(PairingPrompt {
                peer_name: device_name.clone(),
                fingerprint: fingerprint.clone(),
                sas,
                needs_answer,
                reply,
            }));
            rx
        })
        .await;
        if let Err(NetError::PairingRejected) = outcome {
            ch.bye(ByeReason::PairingRejected);
        }
        {
            let mut store = lock(&inner.trust);
            match outcome? {
                PairingOutcome::NewlyPaired => {
                    store.add(&device_name, &remote);
                    let _ = inner.events.send(ServerEvent::Paired {
                        name: device_name.clone(),
                        fingerprint: fingerprint.clone(),
                    });
                }
                PairingOutcome::AlreadyTrusted => store.touch(&remote),
            }
            inner.save_trust(&store);
        }

        // Configuración y arranque
        let mut config = loop {
            match ch.recv_control(SETUP_TIMEOUT, "Configure").await? {
                ControlMessage::Configure(c) => {
                    c.validate()?;
                    break c;
                }
                ControlMessage::Ping { nonce, sent_micros } => {
                    ch.send(&ControlMessage::Pong { nonce, sent_micros })?;
                }
                other => return Err(NetError::Unexpected(format!("{other:?} antes de Configure"))),
            }
        };
        loop {
            match ch.recv_control(SETUP_TIMEOUT, "Start").await? {
                ControlMessage::Start => break,
                ControlMessage::Configure(c) => {
                    c.validate()?;
                    config = c;
                }
                other => return Err(NetError::Unexpected(format!("{other:?} antes de Start"))),
            }
        }

        // Activar (reemplaza a la sesión anterior, si la hay)
        let conn_id = inner.next_conn_id.fetch_add(1, Ordering::Relaxed);
        let (kick_tx, kick_rx) = watch::channel(None);
        {
            let mut active = lock(&inner.active);
            if let Some(old) = active.take() {
                let _ = old.kick.send(Some(ByeReason::Replaced));
            }
            *active = Some(Active {
                conn_id,
                session_id,
                transport: ch.transport.clone(),
                kick: kick_tx,
            });
        }
        inner.sink.session_started(&device_name, &config);
        info!("{peer} ({device_name}) transmitiendo: {config:?}");
        let _ = inner.events.send(ServerEvent::Streaming {
            name: device_name.clone(),
            peer,
            config,
        });

        let r = stream_loop(inner, &mut ch, kick_rx, &mut shutdown, &device_name, peer, supports_sync(&app_version)).await;

        let mut active = lock(&inner.active);
        if active.as_ref().map(|a| a.conn_id) == Some(conn_id) {
            *active = None;
            inner.sink.session_ended();
        }
        r
    }
    .await;

    drop(tx);
    finish_writer(writer).await;
    (name, result)
}

async fn stream_loop(
    inner: &Arc<Inner>,
    ch: &mut ControlChannel<OwnedReadHalf>,
    mut kick: watch::Receiver<Option<ByeReason>>,
    shutdown: &mut watch::Receiver<bool>,
    name: &str,
    peer: SocketAddr,
    mute_sync: bool,
) -> Result<ByeReason, NetError> {
    let mut mute_changes = inner.mute.subscribe();
    if mute_sync {
        ch.send(&ControlMessage::SetMuted { muted: inner.mute.is_muted() })?;
    }
    let mut report = interval(KEEPALIVE_INTERVAL);
    report.tick().await;
    let mut deadline = TokioInstant::now() + IDLE_TIMEOUT;
    loop {
        tokio::select! {
            r = ch.recv() => {
                deadline = TokioInstant::now() + IDLE_TIMEOUT;
                match r? {
                    Incoming::Audio(d) => inner.handle_datagram(&d),
                    Incoming::Control(m) => match m {
                        ControlMessage::Ping { nonce, sent_micros } => {
                            ch.send(&ControlMessage::Pong { nonce, sent_micros })?;
                        }
                        ControlMessage::Configure(c) => {
                            c.validate()?;
                            inner.sink.session_started(name, &c);
                            let _ = inner.events.send(ServerEvent::Streaming {
                                name: name.to_string(),
                                peer,
                                config: c,
                            });
                        }
                        ControlMessage::SetMuted { muted } => {
                            inner.mute.apply_remote(muted);
                            // Eco: si los dos lados cambiaron a la vez, quedan iguales.
                            ch.send(&ControlMessage::SetMuted { muted })?;
                            let _ = inner.events.send(ServerEvent::Muted { name: name.to_string(), muted });
                        }
                        ControlMessage::Bye(reason) => return Ok(reason),
                        other => debug!("ignorado: {other:?}"),
                    },
                }
            }
            Ok(()) = mute_changes.changed() => {
                if mute_sync {
                    ch.send(&ControlMessage::SetMuted { muted: inner.mute.is_muted() })?;
                }
            }
            _ = report.tick() => {
                let s = inner.sink.report();
                ch.send(&ControlMessage::ReceiverReport {
                    received: s.received,
                    lost: s.lost,
                    jitter_us: s.jitter_us,
                    buffer_ms: s.buffer_ms,
                })?;
            }
            _ = sleep_until(deadline) => {
                ch.bye(ByeReason::Timeout);
                return Err(NetError::Timeout("sin datos del celular"));
            }
            _ = kick.changed() => {
                let reason = (*kick.borrow()).unwrap_or(ByeReason::Replaced);
                ch.bye(reason);
                return Ok(reason);
            }
            _ = shutdown.changed() => {
                ch.bye(ByeReason::ShuttingDown);
                return Ok(ByeReason::ShuttingDown);
            }
        }
    }
}
