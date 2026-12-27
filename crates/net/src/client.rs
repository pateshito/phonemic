//! Cliente (celular, o el cliente de prueba del PC).
//!
//! Dos partes:
//!
//! * [`run`]: tarea async que conecta, empareja, configura y mantiene viva la
//!   sesión. Si la red se cae, reintenta sola con espera creciente (0,5 s → 5 s).
//! * [`spawn_sender_thread`]: hilo normal (no async) que toma muestras del ring
//!   buffer de captura, las codifica (Opus o PCM), las cifra y las envía por UDP
//!   o por el túnel TCP. Mientras no hay sesión, descarta el audio.
//!
//! Comparten el estado con [`SenderShared`].

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use phonemic_codec::opus::{EncoderConfig, OpusEncoder};
use phonemic_codec::pcm::{self, PCM_FRAME_BYTES};
use phonemic_crypto::{Identity, Role, SecureTransport, TAG_LEN, TrustStore};
use phonemic_protocol::audio::{AudioHeader, FLAG_FEC, OUTER_HEADER_LEN, OuterHeader, PacketKind};
use phonemic_protocol::frame::FrameKind;
use phonemic_protocol::{
    ByeReason, Codec, ControlMessage, FRAME_SAMPLES, MAX_DATAGRAM, PROTOCOL_VERSION, StreamConfig, Transport,
};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant as TokioInstant, interval, sleep, sleep_until, timeout};

use crate::channel::{ControlChannel, FrameReader, FrameSender, Incoming, finish_writer, frame_bytes, handshake, lock, spawn_writer};
use crate::mute::MuteSwitch;
use crate::pairing::{PairingOutcome, PairingPrompt, negotiate};
use crate::server::ReceiverStats;
use crate::{HANDSHAKE_TIMEOUT, IDLE_TIMEOUT, KEEPALIVE_INTERVAL, NetError, SETUP_TIMEOUT, micros_since, session_id_from_hash};

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `host:puerto` del PC (`127.0.0.1:47820` en modo USB).
    pub server: String,
    pub device_name: String,
    pub identity: Identity,
    pub trust_path: Option<PathBuf>,
    pub stream: StreamConfig,
    /// Huella leída del QR: si coincide, no hace falta confirmar el código.
    pub expected_fingerprint: Option<String>,
}

#[derive(Debug)]
pub enum ClientEvent {
    Connecting { server: String },
    PairingRequest(PairingPrompt),
    Paired { server_name: String, fingerprint: String },
    Streaming { server_name: String, config: StreamConfig },
    Report { stats: ReceiverStats, rtt_ms: f64 },
    Disconnected { reason: String, retry_in: Option<Duration> },
}

/// Hacia dónde manda el hilo emisor los datagramas.
#[derive(Clone)]
enum AudioOut {
    Udp(Arc<std::net::UdpSocket>),
    Tunnel(FrameSender),
}

#[derive(Clone)]
struct TxSession {
    transport: Arc<Mutex<SecureTransport>>,
    session_id: u32,
    config: StreamConfig,
    out: AudioOut,
    generation: u64,
}

/// Estado compartido entre la tarea de red y el hilo emisor.
#[derive(Default)]
pub struct SenderShared {
    session: Mutex<Option<TxSession>>,
    generation: AtomicU64,
    gain_bits: AtomicU32,
    peak_bits: AtomicU32,
    mute: MuteSwitch,
    loss_pct: AtomicU8,
    sent: AtomicU64,
}

impl SenderShared {
    pub fn new() -> Arc<Self> {
        let s = Self::default();
        s.gain_bits.store(1f32.to_bits(), Ordering::Relaxed);
        Arc::new(s)
    }

    fn install(&self, transport: Arc<Mutex<SecureTransport>>, session_id: u32, config: StreamConfig, out: AudioOut) {
        // Las pérdidas de la sesión anterior (quizá en otra red) no valen para esta.
        self.loss_pct.store(0, Ordering::Relaxed);
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        *lock(&self.session) = Some(TxSession {
            transport,
            session_id,
            config,
            out,
            generation,
        });
    }

    fn update_config(&self, config: StreamConfig) {
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(s) = lock(&self.session).as_mut() {
            s.config = config;
            s.generation = generation;
        }
    }

    fn clear(&self) {
        *lock(&self.session) = None;
    }

    fn current(&self) -> Option<TxSession> {
        lock(&self.session).clone()
    }

    pub fn is_streaming(&self) -> bool {
        lock(&self.session).is_some()
    }

    /// Ganancia del lado del celular en dB.
    pub fn set_gain_db(&self, db: f32) {
        let g = 10f32.powf(db.clamp(-40.0, 30.0) / 20.0);
        self.gain_bits.store(g.to_bits(), Ordering::Relaxed);
    }

    /// Silencia el micrófono: se siguen mandando paquetes, pero con silencio, así
    /// la sesión no se corta y al reactivar el audio vuelve al instante.
    pub fn set_muted(&self, muted: bool) {
        self.mute.set(muted);
    }

    pub fn is_muted(&self) -> bool {
        self.mute.is_muted()
    }

    /// Pico desde la última lectura (para el VU del celular).
    pub fn take_peak(&self) -> f32 {
        f32::from_bits(self.peak_bits.swap(0, Ordering::Relaxed))
    }

    pub fn packets_sent(&self) -> u64 {
        self.sent.load(Ordering::Relaxed)
    }
}

/// Borra la sesión del estado compartido al salir (incluso con error).
struct ClearOnDrop<'a>(&'a SenderShared);
impl Drop for ClearOnDrop<'_> {
    fn drop(&mut self) {
        self.0.clear();
    }
}

/// Ciclo principal con reconexión. Termina con `shutdown` o con un error no recuperable
/// (emparejamiento rechazado, versión incompatible, huella distinta, reemplazado).
pub async fn run(
    cfg: ClientConfig,
    shared: Arc<SenderShared>,
    events: mpsc::UnboundedSender<ClientEvent>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), NetError> {
    let mut trust = match &cfg.trust_path {
        Some(p) => TrustStore::load(p)?,
        None => TrustStore::default(),
    };
    let mut backoff = Duration::from_millis(500);
    loop {
        if *shutdown.borrow() {
            return Ok(());
        }
        let started = Instant::now();
        let r = session(&cfg, &shared, &events, &mut trust, &mut shutdown).await;
        if *shutdown.borrow() {
            return Ok(());
        }
        let err = match r {
            Ok(reason) => NetError::Bye(reason),
            Err(e) => e,
        };
        if !err.is_retryable() {
            let _ = events.send(ClientEvent::Disconnected {
                reason: err.to_string(),
                retry_in: None,
            });
            return Err(err);
        }
        if started.elapsed() > Duration::from_secs(10) {
            backoff = Duration::from_millis(500);
        }
        info!("desconectado ({err}); reintento en {backoff:?}");
        let _ = events.send(ClientEvent::Disconnected {
            reason: err.to_string(),
            retry_in: Some(backoff),
        });
        tokio::select! {
            _ = sleep(backoff) => {}
            _ = shutdown.changed() => return Ok(()),
        }
        backoff = (backoff * 2).min(Duration::from_secs(5));
    }
}

async fn session(
    cfg: &ClientConfig,
    shared: &SenderShared,
    events: &mpsc::UnboundedSender<ClientEvent>,
    trust: &mut TrustStore,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<ByeReason, NetError> {
    let _ = events.send(ClientEvent::Connecting {
        server: cfg.server.clone(),
    });
    let addr: SocketAddr = tokio::net::lookup_host(&cfg.server)
        .await?
        .next()
        .ok_or_else(|| NetError::Unexpected(format!("no se pudo resolver {}", cfg.server)))?;
    let stream = timeout(Duration::from_secs(3), TcpStream::connect(addr))
        .await
        .map_err(|_| NetError::Timeout("conectar"))??;
    let _ = stream.set_nodelay(true);
    let (rd, wr) = stream.into_split();
    let mut reader = FrameReader::new(rd);
    let (tx, writer) = spawn_writer(wr);
    let _clear = ClearOnDrop(shared);

    let result = async {
        let session = timeout(
            HANDSHAKE_TIMEOUT,
            handshake(&mut reader, &tx, Role::Initiator, &cfg.identity),
        )
        .await
        .map_err(|_| NetError::Timeout("handshake"))??;
        let fingerprint = session.remote_fingerprint();
        let qr_verified = match &cfg.expected_fingerprint {
            Some(fp) if *fp != fingerprint => return Err(NetError::FingerprintMismatch),
            Some(_) => true,
            None => false,
        };
        let remote = session.remote_public;
        let sas = session.sas();
        let session_id = session_id_from_hash(&session.handshake_hash);
        let mut ch = ControlChannel::new(reader, tx.clone(), session.transport);

        ch.send(&ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            device_name: cfg.device_name.clone(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
        })?;
        let ControlMessage::HelloAck {
            protocol_version,
            server_name,
            session_id: sid,
            udp_port,
        } = ch.recv_control(SETUP_TIMEOUT, "HelloAck").await?
        else {
            return Err(NetError::Unexpected("se esperaba HelloAck".into()));
        };
        if protocol_version != PROTOCOL_VERSION {
            return Err(NetError::VersionMismatch {
                local: PROTOCOL_VERSION,
                remote: protocol_version,
            });
        }
        if sid != session_id {
            return Err(NetError::Unexpected("session_id no coincide".into()));
        }

        let trusted = trust.is_trusted(&remote) || qr_verified;
        let outcome = negotiate(&mut ch, trusted, |needs_answer| {
            let (reply, rx) = oneshot::channel();
            let _ = events.send(ClientEvent::PairingRequest(PairingPrompt {
                peer_name: server_name.clone(),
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
        match outcome? {
            PairingOutcome::NewlyPaired => {
                trust.add(&server_name, &remote);
                let _ = events.send(ClientEvent::Paired {
                    server_name: server_name.clone(),
                    fingerprint: fingerprint.clone(),
                });
            }
            PairingOutcome::AlreadyTrusted => {
                if !trust.is_trusted(&remote) {
                    // Verificado por QR: lo recordamos igual.
                    trust.add(&server_name, &remote);
                }
                trust.touch(&remote);
            }
        }
        if let Some(p) = &cfg.trust_path {
            if let Err(e) = trust.save(p) {
                warn!("no se pudo guardar {}: {e}", p.display());
            }
        }

        let mut config = cfg.stream;
        config.validate()?;
        ch.send(&ControlMessage::Configure(config))?;
        ch.send(&ControlMessage::Start)?;

        let out = match config.transport {
            Transport::Udp => {
                let local: SocketAddr = if addr.is_ipv4() {
                    "0.0.0.0:0".parse().expect("dirección fija")
                } else {
                    "[::]:0".parse().expect("dirección fija")
                };
                let sock = std::net::UdpSocket::bind(local)?;
                sock.connect(SocketAddr::new(addr.ip(), udp_port))?;
                AudioOut::Udp(Arc::new(sock))
            }
            Transport::TcpTunnel => AudioOut::Tunnel(ch.tx.clone()),
        };
        shared.install(ch.transport.clone(), session_id, config, out);
        info!("transmitiendo a {server_name} ({addr}) por {:?}", config.transport);
        let _ = events.send(ClientEvent::Streaming {
            server_name: server_name.clone(),
            config,
        });

        let clock = Instant::now();
        let mut ping = interval(KEEPALIVE_INTERVAL);
        let mut nonce = 0u32;
        let mut rtt_ms = 0.0;
        let mut mute_changes = shared.mute.subscribe();
        // Pasa a `true` con el primer `SetMuted` del PC (uno viejo no manda ninguno).
        let mut mute_sync = false;
        let mut deadline = TokioInstant::now() + IDLE_TIMEOUT;
        loop {
            tokio::select! {
                _ = ping.tick() => {
                    nonce = nonce.wrapping_add(1);
                    ch.send(&ControlMessage::Ping { nonce, sent_micros: micros_since(clock) })?;
                }
                r = ch.recv() => {
                    deadline = TokioInstant::now() + IDLE_TIMEOUT;
                    match r? {
                        Incoming::Control(ControlMessage::Pong { sent_micros, .. }) => {
                            rtt_ms = micros_since(clock).saturating_sub(sent_micros) as f64 / 1000.0;
                        }
                        Incoming::Control(ControlMessage::ReceiverReport { received, lost, jitter_us, buffer_ms }) => {
                            let total = received + lost;
                            let pct = if total == 0 { 0 } else { (lost * 100).div_ceil(total).min(50) };
                            shared.loss_pct.store(pct as u8, Ordering::Relaxed);
                            let _ = events.send(ClientEvent::Report {
                                stats: ReceiverStats { received, lost, jitter_us, buffer_ms },
                                rtt_ms,
                            });
                        }
                        Incoming::Control(ControlMessage::RequestConfig(c)) => {
                            // El transporte no se cambia en caliente (requiere reconectar).
                            if c.validate().is_ok() && c.transport == config.transport {
                                config = c;
                                shared.update_config(c);
                                ch.send(&ControlMessage::Configure(c))?;
                            }
                        }
                        Incoming::Control(ControlMessage::SetGain { db }) => shared.set_gain_db(db),
                        Incoming::Control(ControlMessage::SetMuted { muted }) => {
                            if !mute_sync && shared.is_muted() && !muted {
                                // Al empezar gana el que estaba silenciado.
                                ch.send(&ControlMessage::SetMuted { muted: true })?;
                            } else {
                                shared.mute.apply_remote(muted);
                            }
                            mute_sync = true;
                        }
                        Incoming::Control(ControlMessage::Bye(reason)) => return Ok(reason),
                        other => debug!("ignorado: {other:?}"),
                    }
                }
                Ok(()) = mute_changes.changed() => {
                    if mute_sync {
                        ch.send(&ControlMessage::SetMuted { muted: shared.is_muted() })?;
                    }
                }
                _ = sleep_until(deadline) => return Err(NetError::Timeout("sin respuesta del PC")),
                _ = shutdown.changed() => {
                    ch.bye(ByeReason::UserStopped);
                    return Ok(ByeReason::UserStopped);
                }
            }
        }
    }
    .await;

    shared.clear();
    drop(tx);
    finish_writer(writer).await;
    result
}

/// Hilo emisor: captura → (ganancia, VU) → Opus/PCM → cifrado → red.
///
/// No es de tiempo real (el callback de captura solo escribe en el ring), así que
/// puede asignar memoria por paquete sin problema.
pub fn spawn_sender_thread(
    mut capture: rtrb::Consumer<f32>,
    shared: Arc<SenderShared>,
    running: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("phonemic-sender".into())
        .spawn(move || {
            let mut frame = [0f32; FRAME_SAMPLES];
            let mut timestamp: u32 = 0;
            let mut encoder: Option<(u64, OpusEncoder)> = None;
            let mut plain = [0u8; MAX_DATAGRAM];
            let mut pcm_buf = [0u8; PCM_FRAME_BYTES];

            while running.load(Ordering::Relaxed) {
                // Si se acumuló audio (p. ej. el hilo estuvo trabado), saltamos al
                // presente: mejor perder 50 ms que agregar latencia para siempre.
                let avail = capture.slots();
                if avail > FRAME_SAMPLES * 8 {
                    if let Ok(c) = capture.read_chunk(avail - FRAME_SAMPLES * 2) {
                        c.commit_all();
                    }
                }
                let Ok(chunk) = capture.read_chunk(FRAME_SAMPLES) else {
                    thread::sleep(Duration::from_millis(1));
                    continue;
                };
                let (a, b) = chunk.as_slices();
                frame[..a.len()].copy_from_slice(a);
                frame[a.len()..].copy_from_slice(b);
                chunk.commit_all();

                let gain = if shared.is_muted() {
                    0.0
                } else {
                    f32::from_bits(shared.gain_bits.load(Ordering::Relaxed))
                };
                let mut peak = 0f32;
                for s in &mut frame {
                    *s *= gain;
                    peak = peak.max(s.abs());
                }
                let prev = f32::from_bits(shared.peak_bits.load(Ordering::Relaxed));
                if peak > prev {
                    shared.peak_bits.store(peak.to_bits(), Ordering::Relaxed);
                }

                let ts = timestamp;
                timestamp = timestamp.wrapping_add(FRAME_SAMPLES as u32);

                let Some(s) = shared.current() else {
                    encoder = None;
                    continue;
                };
                if let Err(e) = send_frame(&s, &shared, &frame, ts, &mut encoder, &mut plain, &mut pcm_buf) {
                    debug!("no se pudo enviar un frame: {e}");
                }
            }
        })
        .expect("no se pudo crear el hilo emisor")
}

fn send_frame(
    s: &TxSession,
    shared: &SenderShared,
    frame: &[f32],
    ts: u32,
    encoder: &mut Option<(u64, OpusEncoder)>,
    plain: &mut [u8],
    pcm_buf: &mut [u8],
) -> Result<(), NetError> {
    let enc_cfg = EncoderConfig {
        bitrate_bps: s.config.bitrate_bps,
        fec: s.config.fec,
        ..EncoderConfig::default()
    };
    let payload: &[u8] = match s.config.codec {
        Codec::Opus => {
            if encoder.as_ref().map(|(g, _)| *g) != Some(s.generation) {
                *encoder = Some((s.generation, OpusEncoder::new(enc_cfg)?));
            }
            let (_, enc) = encoder.as_mut().expect("encoder recién creado");
            if s.config.fec {
                // Solo pérdidas reales (≥ 2 %): con 0 el códec queda en CELT, a calidad completa.
                let loss = shared.loss_pct.load(Ordering::Relaxed);
                enc.set_expected_loss(if loss >= 2 { loss } else { 0 })?;
            }
            enc.encode(frame)?
        }
        Codec::Pcm16 => {
            let n = pcm::encode(frame, pcm_buf)?;
            &pcm_buf[..n]
        }
    };
    let header = AudioHeader {
        codec: s.config.codec,
        flags: if s.config.fec && s.config.codec == Codec::Opus { FLAG_FEC } else { 0 },
        timestamp: ts,
    };
    let n = header.encode(payload, plain)?;

    let mut dgram = vec![0u8; OUTER_HEADER_LEN + n + TAG_LEN];
    let (seq, m) = lock(&s.transport).seal_audio(&plain[..n], &mut dgram[OUTER_HEADER_LEN..])?;
    OuterHeader {
        kind: PacketKind::Audio,
        session_id: s.session_id,
        seq,
    }
    .write(&mut dgram)?;
    dgram.truncate(OUTER_HEADER_LEN + m);

    match &s.out {
        // Errores de envío UDP (red caída, ICMP) se ignoran: la tarea de control
        // detecta la caída por timeout y reconecta.
        AudioOut::Udp(sock) => {
            let _ = sock.send(&dgram);
        }
        AudioOut::Tunnel(tx) => {
            let _ = tx.send(frame_bytes(FrameKind::Audio, &dgram));
        }
    }
    shared.sent.fetch_add(1, Ordering::Relaxed);
    Ok(())
}
