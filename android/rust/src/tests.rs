use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use phonemic_crypto::Identity;
use phonemic_net::{AudioSink, ReceiverStats, Server, ServerConfig, ServerEvent};
use phonemic_protocol::audio::AudioHeader;
use phonemic_protocol::{Codec, InputPreset, StreamConfig, Transport};
use tokio::sync::{mpsc, watch};

use crate::engine::{Engine, EngineConfig};

fn cfg(json: &str) -> EngineConfig {
    serde_json::from_str(json).unwrap()
}

#[test]
fn config_defaults_and_modes() {
    let c = cfg(r#"{"mode":"usb"}"#);
    let s = c.stream_config().unwrap();
    assert_eq!(s.transport, Transport::TcpTunnel);
    assert_eq!(s.codec, Codec::Opus);
    assert!(!s.fec);
    assert_eq!(c.server_addr(), "127.0.0.1:47820");

    let c = cfg(r#"{"mode":"wifi","server":"192.168.1.40","codec":"opus","bitrate_bps":32000,"input_preset":"unprocessed"}"#);
    let s = c.stream_config().unwrap();
    assert_eq!(s.transport, Transport::Udp);
    assert!(s.fec);
    assert_eq!(s.bitrate_bps, 32_000);
    assert_eq!(s.input_preset, InputPreset::Unprocessed);

    let s = cfg(r#"{"mode":"usb","codec":"pcm"}"#).stream_config().unwrap();
    assert_eq!(s.codec, Codec::Pcm16);

    assert!(cfg(r#"{"mode":"bluetooth"}"#).stream_config().is_err());
    assert!(cfg(r#"{"codec":"mp3"}"#).stream_config().is_err());
}

#[test]
fn server_addr_forms() {
    let a = |s: &str| cfg(&format!(r#"{{"server":"{s}"}}"#)).server_addr();
    assert_eq!(a("192.168.1.40"), "192.168.1.40:47820");
    assert_eq!(a(" 192.168.1.40:5000 "), "192.168.1.40:5000");
    assert_eq!(a("mipc.local"), "mipc.local:47820");
    assert_eq!(a("fe80::1"), "[fe80::1]:47820");
    assert_eq!(a("[fe80::1]:5000"), "[fe80::1]:5000");
}

#[derive(Default)]
struct CountingSink {
    packets: AtomicUsize,
}

impl AudioSink for CountingSink {
    fn session_started(&self, _peer: &str, _config: &StreamConfig) {}
    fn packet(&self, _seq: u32, _h: &AudioHeader, _p: &[u8], _arrival: u64) {
        self.packets.fetch_add(1, Ordering::SeqCst);
    }
    fn session_ended(&self) {}
    fn report(&self) -> ReceiverStats {
        ReceiverStats::default()
    }
}

/// El motor completo (tono → Opus → red) contra un servidor real, con el
/// emparejamiento confirmado desde la "interfaz".
#[test]
fn engine_streams_to_server_after_pairing() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let sink = Arc::new(CountingSink::default());
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let server = rt
        .block_on(Server::bind(
            ServerConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                server_name: "pc".into(),
                identity: Identity::generate().unwrap(),
                trust_path: None,
                mute: Arc::default(),
            },
            sink.clone(),
            ev_tx,
        ))
        .unwrap();
    let port = server.local_addr().port();
    rt.spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            if let ServerEvent::PairingRequest(p) = ev {
                let _ = p.reply.send(true);
            }
        }
    });
    let (sd_tx, sd_rx) = watch::channel(false);
    rt.spawn(server.run(sd_rx));

    for mode in ["wifi", "usb"] {
        let dir = std::env::temp_dir().join(format!("phonemic-android-test-{}-{mode}", std::process::id()));
        let config = cfg(&format!(
            r#"{{"mode":"{mode}","server":"127.0.0.1:{port}","test_tone_hz":440,"device_name":"test","files_dir":{:?}}}"#,
            dir.to_str().unwrap()
        ));
        let engine = Engine::start(config, |_, _| unreachable!("usa el tono")).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while engine.status().sas.is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let st = engine.status();
        assert_eq!(st.state, "pairing", "{st:?}");
        assert!(st.sas_needs_answer);
        assert_eq!(st.sas.as_deref().map(str::len), Some(7));
        assert!(engine.reply_pairing(true));

        let before = sink.packets.load(Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(5);
        while sink.packets.load(Ordering::SeqCst) < before + 50 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let st = engine.status();
        assert_eq!(st.state, "streaming", "{st:?}");
        assert!(sink.packets.load(Ordering::SeqCst) >= before + 50, "{mode}: no llegó audio");
        assert!(st.level_db > -12.0, "el VU debería ver el tono: {st:?}");

        // Silenciado: sin nivel, pero la sesión sigue y los paquetes también.
        engine.set_muted(true);
        std::thread::sleep(Duration::from_millis(100));
        engine.status(); // descarta el pico de antes de silenciar
        let before = sink.packets.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(300));
        let st = engine.status();
        assert!(st.muted && st.state == "streaming" && st.level_db <= -100.0, "{st:?}");
        assert!(sink.packets.load(Ordering::SeqCst) >= before + 10, "{mode}: se cortó al silenciar");
        engine.set_muted(false);
        std::thread::sleep(Duration::from_millis(200));
        let st = engine.status();
        assert!(!st.muted && st.level_db > -12.0, "{st:?}");
        engine.stop();
        let _ = std::fs::remove_dir_all(dir);
    }
    let _ = sd_tx.send(true);
}

#[test]
fn rejected_pairing_ends_in_error() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let server = rt
        .block_on(Server::bind(
            ServerConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                server_name: "pc".into(),
                identity: Identity::generate().unwrap(),
                trust_path: None,
                mute: Arc::default(),
            },
            Arc::new(CountingSink::default()),
            ev_tx,
        ))
        .unwrap();
    let port = server.local_addr().port();
    rt.spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            if let ServerEvent::PairingRequest(p) = ev {
                let _ = p.reply.send(true);
            }
        }
    });
    let (_sd_tx, sd_rx) = watch::channel(false);
    rt.spawn(server.run(sd_rx));

    let dir = std::env::temp_dir().join(format!("phonemic-android-test-{}-reject", std::process::id()));
    let config = cfg(&format!(
        r#"{{"mode":"wifi","server":"127.0.0.1:{port}","test_tone_hz":440,"files_dir":{:?}}}"#,
        dir.to_str().unwrap()
    ));
    let engine = Engine::start(config, |_, _| unreachable!()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine.status().sas.is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(engine.reply_pairing(false));
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine.status().state != "error" && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(engine.status().state, "error");
    engine.stop();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn friendly_errors() {
    use crate::engine::friendly_error;
    let usb = friendly_error("E/S: Connection refused (os error 111)", true, "127.0.0.1:47820");
    assert!(usb.contains("por USB"), "{usb}");
    let usb = friendly_error("la conexión se cerró", true, "127.0.0.1:47820");
    assert!(usb.contains("por USB"), "{usb}");
    let wifi = friendly_error("se agotó el tiempo de espera (conectar)", false, "192.168.1.24:47820");
    assert!(wifi.contains("192.168.1.24:47820") && wifi.contains("firewall"), "{wifi}");
    let fp = friendly_error("la huella del PC no coincide con la del código QR", false, "x");
    assert!(fp.contains("QR"), "{fp}");
    let stuck = friendly_error("se agotó el tiempo de espera (handshake)", true, "127.0.0.1:47820");
    assert!(stuck.contains("túnel USB"), "{stuck}");
    assert_eq!(friendly_error("algo raro", false, "x"), "algo raro");
}

/// Con la huella correcta (del QR o mDNS) no se pide el código; con una
/// equivocada, la conexión se rechaza.
#[test]
fn expected_fingerprint_skips_or_blocks_pairing() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let identity = Identity::generate().unwrap();
    let good_fp = identity.fingerprint();
    let sink = Arc::new(CountingSink::default());
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let server = rt
        .block_on(Server::bind(
            ServerConfig {
                bind: "127.0.0.1:0".parse().unwrap(),
                server_name: "pc".into(),
                identity,
                trust_path: None,
                mute: Arc::default(),
            },
            sink.clone(),
            ev_tx,
        ))
        .unwrap();
    let port = server.local_addr().port();
    rt.spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            if let ServerEvent::PairingRequest(p) = ev {
                let _ = p.reply.send(true);
            }
        }
    });
    let (_sd_tx, sd_rx) = watch::channel(false);
    rt.spawn(server.run(sd_rx));

    let dir = std::env::temp_dir().join(format!("phonemic-android-test-{}-fp", std::process::id()));
    let start = |fp: &str| {
        Engine::start(
            cfg(&format!(
                r#"{{"mode":"wifi","server":"127.0.0.1:{port}","test_tone_hz":440,"files_dir":{:?},"expected_fingerprint":"{fp}"}}"#,
                dir.to_str().unwrap()
            )),
            |_, _| unreachable!(),
        )
        .unwrap()
    };

    let engine = start("0000-0000-0000-0000");
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine.status().state != "error" && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let st = engine.status();
    assert_eq!(st.state, "error");
    assert!(st.message.contains("QR"), "{st:?}");
    engine.stop();

    let engine = start(&good_fp);
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine.status().state != "streaming" && Instant::now() < deadline {
        assert!(!engine.status().sas_needs_answer, "con la huella correcta el celular no pregunta nada");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(engine.status().state, "streaming");
    engine.stop();
    let _ = std::fs::remove_dir_all(dir);
}
