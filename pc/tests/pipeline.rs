//! Prueba de integración de la Fase 2: la cadena completa celular → PC en memoria.
//!
//! handshake Noise por frames TCP → mensajes de control cifrados →
//! Opus → AudioHeader → cifrado → OuterHeader → (red con pérdidas y desorden) →
//! OuterHeader → descifrado → AudioHeader → jitter buffer → decodificador.

use phonemic_codec::{AudioDecoder, EncoderConfig, JitterBuffer, JitterConfig, OpusEncoder, Playout};
use phonemic_crypto::{Handshake, Identity, Role, TrustStore};
use phonemic_protocol::audio::{AudioHeader, Codec, FLAG_FEC, OuterHeader, PacketKind};
use phonemic_protocol::frame::{FrameDecoder, FrameKind, encode_frame};
use phonemic_protocol::{ControlMessage, FRAME_SAMPLES, MAX_DATAGRAM, PROTOCOL_VERSION, StreamConfig};

fn sine_frame(index: usize) -> Vec<f32> {
    (0..FRAME_SAMPLES)
        .map(|i| {
            let n = (index * FRAME_SAMPLES + i) as f32;
            0.5 * (std::f32::consts::TAU * 440.0 * n / 48_000.0).sin()
        })
        .collect()
}

#[test]
fn phone_to_pc_end_to_end() {
    let phone_id = Identity::generate().unwrap();
    let pc_id = Identity::generate().unwrap();

    // --- Handshake por el "socket TCP" (frames) ---
    let mut phone = Handshake::new(Role::Initiator, &phone_id).unwrap();
    let mut pc = Handshake::new(Role::Responder, &pc_id).unwrap();
    let mut to_pc = FrameDecoder::new();
    let mut to_phone = FrameDecoder::new();
    let mut wire = Vec::new();
    while !(phone.is_finished() && pc.is_finished()) {
        if phone.is_my_turn() && !phone.is_finished() {
            wire.clear();
            encode_frame(FrameKind::Handshake, &phone.write_message().unwrap(), &mut wire).unwrap();
            to_pc.push(&wire);
            let (k, body) = to_pc.next_frame().unwrap().unwrap();
            assert_eq!(k, FrameKind::Handshake);
            pc.read_message(&body).unwrap();
        }
        if pc.is_my_turn() && !pc.is_finished() {
            wire.clear();
            encode_frame(FrameKind::Handshake, &pc.write_message().unwrap(), &mut wire).unwrap();
            to_phone.push(&wire);
            let (_, body) = to_phone.next_frame().unwrap().unwrap();
            phone.read_message(&body).unwrap();
        }
    }
    let mut phone = phone.finish().unwrap();
    let mut pc = pc.finish().unwrap();

    // --- Emparejamiento: mismo código en ambas pantallas ---
    assert_eq!(phone.sas(), pc.sas());
    let mut trust = TrustStore::default();
    assert!(!trust.is_trusted(&pc.remote_public));
    trust.add("Galaxy A50", &pc.remote_public);
    assert!(trust.is_trusted(&phone_id.public_key()[..]));

    // --- Control cifrado ---
    let hello = ControlMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        device_name: "Galaxy A50".into(),
        app_version: "0.1.0".into(),
    };
    let ct = phone.transport.seal_control(&hello.to_bytes()).unwrap();
    let got = ControlMessage::from_bytes(&pc.transport.open_control(&ct).unwrap()).unwrap();
    assert_eq!(got, hello);
    let cfg = StreamConfig::lan_default();
    let ct = phone
        .transport
        .seal_control(&ControlMessage::Configure(cfg).to_bytes())
        .unwrap();
    let ControlMessage::Configure(rx_cfg) =
        ControlMessage::from_bytes(&pc.transport.open_control(&ct).unwrap()).unwrap()
    else {
        panic!("se esperaba Configure");
    };
    let session_id = 0x5EED_0001;

    // --- Audio: el celular arma datagramas ---
    let mut enc = OpusEncoder::new(EncoderConfig {
        bitrate_bps: rx_cfg.bitrate_bps,
        fec: rx_cfg.fec,
        ..EncoderConfig::default()
    })
    .unwrap();
    let total = 300;
    let mut datagrams = Vec::new();
    for i in 0..total {
        let pkt = enc.encode(&sine_frame(i)).unwrap().to_vec();
        let header = AudioHeader {
            codec: Codec::Opus,
            flags: FLAG_FEC,
            timestamp: (i * FRAME_SAMPLES) as u32,
        };
        let mut plain = [0u8; MAX_DATAGRAM];
        let n = header.encode(&pkt, &mut plain).unwrap();
        let mut dgram = vec![0u8; MAX_DATAGRAM];
        let mut sealed = [0u8; MAX_DATAGRAM];
        let (seq, m) = phone.transport.seal_audio(&plain[..n], &mut sealed).unwrap();
        let o = OuterHeader {
            kind: PacketKind::Audio,
            session_id,
            seq,
        }
        .write(&mut dgram)
        .unwrap();
        dgram[o..o + m].copy_from_slice(&sealed[..m]);
        dgram.truncate(o + m);
        assert!(dgram.len() < 300, "un paquete Opus de 10 ms debería ser chico (cabe holgado en un datagrama)");
        datagrams.push(dgram);
    }

    // --- Red: se pierde 1 de cada 25, y cada par se entrega invertido ---
    let mut delivered: Vec<(usize, Vec<u8>)> = datagrams
        .into_iter()
        .enumerate()
        .filter(|(i, _)| i % 25 != 13)
        .collect();
    for pair in delivered.chunks_mut(2) {
        pair.reverse();
    }

    // --- PC: recibe, descifra, encola y reproduce ---
    let mut jb = JitterBuffer::new(JitterConfig::default());
    let mut dec = AudioDecoder::new(rx_cfg.codec).unwrap();
    let mut out = Vec::new();
    let mut payload = [0u8; phonemic_codec::jitter::MAX_PAYLOAD];
    let mut frame = [0f32; FRAME_SAMPLES];
    let mut fec_used = 0;
    let mut feed = delivered.into_iter().peekable();
    let mut stats = jb.stats();
    for tick in 0..total + 10 {
        if tick == total {
            // Estadísticas al terminar el stream; después solo queda la cola.
            stats = jb.stats();
        }
        // Cada tick de 10 ms llegan los paquetes "de este momento".
        while let Some((i, _)) = feed.peek() {
            if *i > tick + 1 {
                break;
            }
            let (i, dgram) = feed.next().unwrap();
            let (outer, sealed) = OuterHeader::parse(&dgram).unwrap();
            assert_eq!(outer.session_id, session_id);
            let mut plain = [0u8; MAX_DATAGRAM];
            let n = pc.transport.open_audio(outer.seq, sealed, &mut plain).unwrap();
            let (h, opus) = AudioHeader::decode(&plain[..n]).unwrap();
            assert!(h.has_fec());
            jb.push(outer.seq, h.timestamp, i as u64 * 10_000, opus);
        }
        let p = jb.pop(&mut payload);
        if matches!(p, Playout::LostWithFec(_)) {
            fec_used += 1;
        }
        dec.render(p, &payload, &mut frame).unwrap();
        out.extend_from_slice(&frame);
    }

    assert_eq!(stats.lost, 12, "se perdieron 12 de 300");
    assert_eq!(fec_used, 12, "todas las pérdidas aisladas se recuperan con FEC");
    assert_eq!(stats.late, 0);
    assert_eq!(stats.underruns, 0);

    // El tono de 440 Hz llega entero (ignoramos el arranque y la cola).
    let body = &out[48_00..out.len() - 4800];
    let zc = body.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    let hz = zc as f64 / (body.len() as f64 / 48_000.0);
    assert!((hz - 440.0).abs() < 5.0, "frecuencia recibida {hz:.1} Hz");
}
