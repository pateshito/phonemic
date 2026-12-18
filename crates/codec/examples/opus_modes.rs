//! Muestra qué modo elige Opus (SILK, híbrido o CELT) con distintas configuraciones.
use opus::{Application, Bitrate, Channels};

fn mode(toc: u8) -> &'static str {
    match toc >> 3 {
        0..=11 => "SILK",
        12..=15 => "híbrido",
        _ => "CELT",
    }
}

fn main() {
    // Señal tipo voz: armónicos de 140 Hz con formantes, modulada a 4 Hz, más ruido de fondo.
    let mut seed = 1u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
    };
    let n = 48_000 * 3;
    let sig: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / 48_000.0;
            let env = (0.5 + 0.5 * (std::f32::consts::TAU * 4.0 * t).sin()).powi(2);
            let mut v = 0.0;
            for h in 1..40 {
                let f = 140.0 * h as f32;
                let form = (-((f - 700.0) / 300.0).powi(2)).exp() + 0.6 * (-((f - 1800.0) / 400.0).powi(2)).exp() + 0.2;
                v += form * (std::f32::consts::TAU * f * t).sin() / h as f32;
            }
            0.15 * env * v + 0.01 * noise()
        })
        .collect();
    for (app, an) in [(Application::Voip, "VOIP"), (Application::Audio, "AUDIO")] {
        for (br, fec, loss) in [(64_000, true, 5), (64_000, false, 0), (96_000, false, 0), (64_000, true, 0)] {
            let mut e = opus::Encoder::new(48_000, Channels::Mono, app).unwrap();
            e.set_bitrate(Bitrate::Bits(br)).unwrap();
            e.set_inband_fec(fec).unwrap();
            e.set_packet_loss_perc(loss).unwrap();
            e.set_complexity(10).unwrap();
            let mut out = [0u8; 1500];
            let mut counts = std::collections::BTreeMap::new();
            for f in sig.chunks_exact(480) {
                let len = e.encode_float(f, &mut out).unwrap();
                if len > 1 {
                    *counts.entry(mode(out[0])).or_insert(0) += 1;
                }
            }
            println!("{an:5} {:>3} kbps FEC {:5} pérdida {loss}% → {counts:?}", br / 1000, fec);
        }
    }
}
