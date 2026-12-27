//! Pruebas de red reales sobre localhost: servidor y cliente en el mismo proceso.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use phonemic_crypto::Identity;
use phonemic_net::client::{self, ClientConfig, ClientEvent, SenderShared, spawn_sender_thread};
use phonemic_net::{AudioSink, MuteSwitch, NetError, PairingPrompt, ReceiverStats, Server, ServerConfig, ServerEvent};
use phonemic_protocol::audio::AudioHeader;
use phonemic_protocol::{ByeReason, Codec, FRAME_SAMPLES, StreamConfig, Transport};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

#[derive(Default)]
struct TestSink {
    packets: Mutex<Vec<(u32, Codec, usize)>>,
    started: AtomicUsize,
    ended: AtomicUsize,
}

impl AudioSink for TestSink {
    fn session_started(&self, _peer: &str, _config: &StreamConfig) {
        self.started.fetch_add(1, Ordering::SeqCst);
    }
    fn packet(&self, seq: u32, header: &AudioHeader, payload: &[u8], _arrival_us: u64) {
        self.packets.lock().unwrap().push((seq, header.codec, payload.len()));
    }
    fn session_ended(&self) {
        self.ended.fetch_add(1, Ordering::SeqCst);
    }
    fn report(&self) -> ReceiverStats {
        ReceiverStats {
            received: 100,
            lost: 0,
            jitter_us: 1000,
            buffer_ms: 20,
        }
    }
}

impl TestSink {
    fn count(&self) -> usize {
        self.packets.lock().unwrap().len()
    }
}

struct TestServer {
    addr: SocketAddr,
    sink: Arc<TestSink>,
    shutdown: watch::Sender<bool>,
    handle: JoinHandle<Result<(), NetError>>,
    pairing_prompts: Arc<AtomicUsize>,
    sas: Arc<Mutex<Option<u32>>>,
    mute: Arc<MuteSwitch>,
}

async fn start_server(bind: &str, trust: Option<PathBuf>, accept: bool) -> TestServer {
    let sink = Arc::new(TestSink::default());
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let mute = Arc::new(MuteSwitch::default());
    let server = Server::bind(
        ServerConfig {
            bind: bind.parse().unwrap(),
            server_name: "pc-de-prueba".into(),
            identity: Identity::generate().unwrap(),
            trust_path: trust,
            mute: mute.clone(),
        },
        sink.clone(),
        ev_tx,
    )
    .await
    .unwrap();
    let addr = server.local_addr();
    let pairing_prompts = Arc::new(AtomicUsize::new(0));
    let sas = Arc::new(Mutex::new(None));
    let (p, s) = (pairing_prompts.clone(), sas.clone());
    tokio::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            if let ServerEvent::PairingRequest(prompt) = ev {
                p.fetch_add(1, Ordering::SeqCst);
                *s.lock().unwrap() = Some(prompt.sas);
                let _ = prompt.reply.send(accept);
            }
        }
    });
    let (sd_tx, sd_rx) = watch::channel(false);
    let handle = tokio::spawn(server.run(sd_rx));
    TestServer {
        addr,
        sink,
        shutdown: sd_tx,
        handle,
        pairing_prompts,
        sas,
        mute,
    }
}

struct TestClient {
    shared: Arc<SenderShared>,
    shutdown: watch::Sender<bool>,
    handle: JoinHandle<Result<(), NetError>>,
    running: Arc<AtomicBool>,
    pairing_prompts: Arc<AtomicUsize>,
    sas: Arc<Mutex<Option<u32>>>,
}

fn start_client(addr: SocketAddr, identity: Identity, trust: Option<PathBuf>, stream: StreamConfig) -> TestClient {
    let shared = SenderShared::new();
    let running = Arc::new(AtomicBool::new(true));
    let (mut prod, cons) = rtrb::RingBuffer::<f32>::new(48_000);
    // "Micrófono": 10 ms de tono cada 10 ms.
    let r = running.clone();
    std::thread::spawn(move || {
        let mut n = 0u64;
        while r.load(Ordering::Relaxed) {
            for _ in 0..FRAME_SAMPLES {
                let v = (n as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.3;
                let _ = prod.push(v);
                n += 1;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    spawn_sender_thread(cons, shared.clone(), running.clone());

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let pairing_prompts = Arc::new(AtomicUsize::new(0));
    let sas = Arc::new(Mutex::new(None));
    let (p, s) = (pairing_prompts.clone(), sas.clone());
    tokio::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            if let ClientEvent::PairingRequest(prompt) = ev {
                p.fetch_add(1, Ordering::SeqCst);
                *s.lock().unwrap() = Some(prompt.sas);
                let _ = prompt.reply.send(true);
            }
        }
    });
    let (sd_tx, sd_rx) = watch::channel(false);
    let cfg = ClientConfig {
        server: addr.to_string(),
        device_name: "Galaxy de prueba".into(),
        identity,
        trust_path: trust,
        stream,
        expected_fingerprint: None,
    };
    let handle = tokio::spawn(client::run(cfg, shared.clone(), ev_tx, sd_rx));
    TestClient {
        shared,
        shutdown: sd_tx,
        handle,
        running,
        pairing_prompts,
        sas,
    }
}

impl TestClient {
    async fn stop(self) -> Result<(), NetError> {
        let _ = self.shutdown.send(true);
        let r = tokio::time::timeout(Duration::from_secs(3), self.handle).await.unwrap().unwrap();
        self.running.store(false, Ordering::Relaxed);
        r
    }
}

async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..300 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("tiempo agotado esperando: {what}");
}

fn temp_path(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("phonemic-net-{tag}-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&p);
    p
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn udp_stream_after_pairing() {
    let srv = start_server("127.0.0.1:0", None, true).await;
    let cli = start_client(srv.addr, Identity::generate().unwrap(), None, StreamConfig::lan_default());

    wait_for("50 paquetes por UDP", || srv.sink.count() >= 50).await;
    assert_eq!(srv.pairing_prompts.load(Ordering::SeqCst), 1);
    assert_eq!(cli.pairing_prompts.load(Ordering::SeqCst), 1);
    let (a, b) = (*srv.sas.lock().unwrap(), *cli.sas.lock().unwrap());
    assert!(a.is_some() && a == b, "ambos lados deben mostrar el mismo código");
    assert_eq!(srv.sink.started.load(Ordering::SeqCst), 1);

    let packets = srv.sink.packets.lock().unwrap().clone();
    assert!(packets.iter().all(|(_, c, len)| *c == Codec::Opus && *len > 10 && *len < 300));
    // Llegan en orden en localhost y con secuencia continua.
    for w in packets.windows(2) {
        assert_eq!(w[1].0, w[0].0 + 1);
    }

    cli.stop().await.unwrap();
    wait_for("fin de sesión", || srv.sink.ended.load(Ordering::SeqCst) == 1).await;
    let _ = srv.shutdown.send(true);
    srv.handle.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tcp_tunnel_with_pcm() {
    let srv = start_server("127.0.0.1:0", None, true).await;
    let mut cfg = StreamConfig::usb_default();
    cfg.codec = Codec::Pcm16;
    assert_eq!(cfg.transport, Transport::TcpTunnel);
    let cli = start_client(srv.addr, Identity::generate().unwrap(), None, cfg);
    wait_for("50 paquetes por el túnel", || srv.sink.count() >= 50).await;
    let packets = srv.sink.packets.lock().unwrap().clone();
    assert!(packets.iter().all(|(_, c, len)| *c == Codec::Pcm16 && *len == FRAME_SAMPLES * 2));
    cli.stop().await.unwrap();
    let _ = srv.shutdown.send(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn second_connection_skips_pairing() {
    let srv_trust = temp_path("srv-trust");
    let cli_trust = temp_path("cli-trust");
    let srv = start_server("127.0.0.1:0", Some(srv_trust.clone()), true).await;
    let phone = Identity::generate().unwrap();

    let cli = start_client(srv.addr, phone.clone(), Some(cli_trust.clone()), StreamConfig::lan_default());
    wait_for("primera sesión", || srv.sink.count() >= 10).await;
    cli.stop().await.unwrap();
    assert!(srv_trust.exists() && cli_trust.exists(), "ambos guardan la confianza");

    let cli2 = start_client(srv.addr, phone, Some(cli_trust.clone()), StreamConfig::lan_default());
    wait_for("segunda sesión", || srv.sink.started.load(Ordering::SeqCst) == 2).await;
    assert_eq!(cli2.pairing_prompts.load(Ordering::SeqCst), 0);
    assert_eq!(srv.pairing_prompts.load(Ordering::SeqCst), 1, "solo la primera vez");
    cli2.stop().await.unwrap();
    let _ = srv.shutdown.send(true);
    let _ = std::fs::remove_file(srv_trust);
    let _ = std::fs::remove_file(cli_trust);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rejected_pairing_stops_client() {
    let srv = start_server("127.0.0.1:0", None, false).await;
    let cli = start_client(srv.addr, Identity::generate().unwrap(), None, StreamConfig::lan_default());
    let r = tokio::time::timeout(Duration::from_secs(5), cli.handle).await.unwrap().unwrap();
    assert!(
        matches!(r, Err(NetError::PairingRejected) | Err(NetError::Bye(ByeReason::PairingRejected))),
        "{r:?}"
    );
    cli.running.store(false, Ordering::Relaxed);
    assert_eq!(srv.sink.count(), 0);
    assert_eq!(srv.sink.started.load(Ordering::SeqCst), 0);
    let _ = srv.shutdown.send(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn new_connection_replaces_old_one() {
    let srv = start_server("127.0.0.1:0", None, true).await;
    let phone = Identity::generate().unwrap();
    let a = start_client(srv.addr, phone.clone(), None, StreamConfig::lan_default());
    wait_for("sesión A", || srv.sink.count() >= 10).await;

    // El "mismo celular" vuelve por USB.
    let b = start_client(srv.addr, phone, None, StreamConfig::usb_default());
    let ra = tokio::time::timeout(Duration::from_secs(5), a.handle).await.unwrap().unwrap();
    assert!(matches!(ra, Err(NetError::Bye(ByeReason::Replaced))), "{ra:?}");
    a.running.store(false, Ordering::Relaxed);

    let before = srv.sink.count();
    wait_for("audio de B", || srv.sink.count() >= before + 20).await;
    assert!(b.shared.is_streaming());
    assert_eq!(srv.sink.started.load(Ordering::SeqCst), 2);
    b.stop().await.unwrap();
    let _ = srv.shutdown.send(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn client_reconnects_when_server_restarts() {
    let srv = start_server("127.0.0.1:0", None, true).await;
    let addr = srv.addr;
    let phone = Identity::generate().unwrap();
    let cli = start_client(addr, phone, None, StreamConfig::lan_default());
    wait_for("primera sesión", || srv.sink.count() >= 10).await;

    // Se "reinicia la app del PC".
    let _ = srv.shutdown.send(true);
    srv.handle.await.unwrap().unwrap();
    wait_for("el cliente detecta la caída", || !cli.shared.is_streaming()).await;

    let srv2 = start_server(&addr.to_string(), None, true).await;
    wait_for("reconexión automática", || srv2.sink.count() >= 20).await;
    assert!(cli.shared.is_streaming());
    cli.stop().await.unwrap();
    let _ = srv2.shutdown.send(true);
}

/// Servidor que deja la pregunta de emparejamiento sin responder y la entrega al test.
async fn start_undecided_server() -> (SocketAddr, mpsc::UnboundedReceiver<PairingPrompt>, watch::Sender<bool>) {
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let server = Server::bind(
        ServerConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            server_name: "pc-de-prueba".into(),
            identity: Identity::generate().unwrap(),
            trust_path: None,
            mute: Arc::default(),
        },
        Arc::new(TestSink::default()),
        ev_tx,
    )
    .await
    .unwrap();
    let addr = server.local_addr();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            if let ServerEvent::PairingRequest(p) = ev {
                let _ = tx.send(p);
            }
        }
    });
    let (sd_tx, sd_rx) = watch::channel(false);
    tokio::spawn(server.run(sd_rx));
    (addr, rx, sd_tx)
}

/// Si el celular se va mientras el PC pregunta, la pregunta se cierra sola
/// (antes quedaba en pantalla hasta 2 minutos).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn prompt_closes_when_peer_leaves() {
    let (addr, mut prompts, sd) = start_undecided_server().await;
    let cli = start_client(addr, Identity::generate().unwrap(), None, StreamConfig::lan_default());
    let prompt = tokio::time::timeout(Duration::from_secs(5), prompts.recv()).await.unwrap().unwrap();
    // El celular ya aceptó: la pregunta del PC tiene que seguir abierta.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!prompt.reply.is_closed());
    cli.handle.abort();
    wait_for("que se cierre la pregunta", || prompt.reply.is_closed()).await;
    cli.running.store(false, Ordering::Relaxed);
    let _ = sd.send(true);
}

/// El celular acepta primero y el PC después: la sesión arranca igual.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peer_accepting_first_still_pairs() {
    let (addr, mut prompts, sd) = start_undecided_server().await;
    let cli = start_client(addr, Identity::generate().unwrap(), None, StreamConfig::lan_default());
    let prompt = tokio::time::timeout(Duration::from_secs(5), prompts.recv()).await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    prompt.reply.send(true).unwrap();
    wait_for("la sesión", || cli.shared.is_streaming()).await;
    cli.stop().await.unwrap();
    let _ = sd.send(true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mute_is_synchronized_both_ways() {
    let srv = start_server("127.0.0.1:0", None, true).await;
    let cli = start_client(srv.addr, Identity::generate().unwrap(), None, StreamConfig::lan_default());
    wait_for("la sesión", || srv.sink.count() >= 5).await;

    srv.mute.set(true);
    wait_for("silencio del PC en el celular", || cli.shared.is_muted()).await;
    cli.shared.set_muted(false);
    wait_for("el celular reactiva el PC", || !srv.mute.is_muted()).await;
    cli.shared.set_muted(true);
    wait_for("silencio del celular en el PC", || srv.mute.is_muted()).await;
    srv.mute.toggle();
    wait_for("el PC reactiva el celular", || !cli.shared.is_muted()).await;

    // Muchos cambios cruzados: al final los dos quedan iguales.
    for i in 0..50 {
        if i % 2 == 0 { srv.mute.toggle() } else { cli.shared.set_muted(i % 3 == 0); true };
        tokio::time::sleep(Duration::from_micros(300)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(srv.mute.is_muted(), cli.shared.is_muted());

    let before = srv.sink.count();
    wait_for("que siga llegando audio", || srv.sink.count() > before + 5).await;
    cli.stop().await.unwrap();
    let _ = srv.shutdown.send(true);
}

/// Al conectar, si uno estaba silenciado, quedan silenciados los dos.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn muted_side_wins_when_connecting() {
    for pc_muted in [true, false] {
        let srv = start_server("127.0.0.1:0", None, true).await;
        srv.mute.set(pc_muted);
        let cli = start_client(srv.addr, Identity::generate().unwrap(), None, StreamConfig::lan_default());
        cli.shared.set_muted(!pc_muted);
        wait_for("la sesión", || srv.sink.count() >= 5).await;
        wait_for("los dos silenciados", || srv.mute.is_muted() && cli.shared.is_muted()).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(srv.mute.is_muted() && cli.shared.is_muted());
        cli.stop().await.unwrap();
        let _ = srv.shutdown.send(true);
    }
}
