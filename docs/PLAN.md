# PhoneMic: plan y decisiones técnicas

## Árbol de archivos (objetivo final)

```
phonemic/
├── Cargo.toml                    # workspace
├── README.md                     # Fase 6 (español: instalación en 5 pasos + solución de problemas)
├── docs/PLAN.md                  # este archivo
├── crates/
│   ├── protocol/                 # Fase 2 ✔: paquetes, framing TCP, control (serde + postcard), URI del QR
│   │   └── src/{lib.rs, audio.rs, frame.rs, control.rs, uri.rs}
│   ├── codec/                    # Fase 2 ✔: Opus, PCM, jitter buffer adaptativo, PLC, drift (rubato)
│   │   └── src/{lib.rs, opus.rs, pcm.rs, jitter.rs, decoder.rs, drift.rs}
│   ├── net/                      # Fase 3 ✔: TCP/UDP (tokio), emparejamiento, reconexión; mDNS en la Fase 5
│   │   ├── src/{lib.rs, channel.rs, pairing.rs, server.rs, client.rs}
│   │   └── tests/loopback.rs
│   └── crypto/                   # Fase 2 ✔: Noise XX (snow) + código de verificación de 6 dígitos
│       └── src/{lib.rs, identity.rs, handshake.rs, transport.rs, trust.rs}
├── pc/                           # binario `phonemic`
│   ├── tests/pipeline.rs         # Fase 2 ✔: integración celular → PC en memoria
│   ├── src/
│   │   ├── main.rs               # CLI (clap), --headless           [Fase 1 ✔]
│   │   ├── virtual_mic.rs        # nodo PipeWire Audio/Source       [Fase 1 ✔]
│   │   ├── meter.rs              # VU + contadores atómicos         [Fase 1 ✔]
│   │   ├── tone.rs               # tono de prueba                   [Fase 1 ✔]
│   │   ├── lib.rs                # biblioteca compartida con el cliente de prueba [Fase 3 ✔]
│   │   ├── receiver.rs           # red → jitter → Opus → drift → ring    [Fase 3 ✔]
│   │   ├── capture.rs            # captura PipeWire (cliente de prueba)   [Fase 3 ✔]
│   │   ├── terminal.rs, paths.rs # preguntas por terminal, ~/.config     [Fase 3 ✔]
│   │   ├── adb.rs                # detección + adb reverse               (Fase 5)
│   │   ├── qr.rs                 # QR con IP:puerto + huella             (Fase 5)
│   │   ├── denoise.rs            # nnnoiseless                           (Fase 6)
│   │   ├── ui.rs / tray.rs       # Slint + ksni                          (Fase 6)
│   │   └── config.rs             # ~/.config/phonemic (dispositivos de confianza)
│   ├── examples/send_pc_mic.rs   # Fase 3 ✔: cliente de prueba (mic del PC o tono, UDP o TCP)
│   └── packaging/
│       ├── PKGBUILD
│       ├── phonemic.desktop
│       ├── phonemic.service      # systemd --user
│       └── firewall/{firewalld.xml, ufw.profile}
└── android/                      # Fase 4
    ├── rust/                     # cdylib `libphonemic_android.so` (AAudio + Opus + red + UI Slint)
    │   └── src/{lib.rs, capture.rs, sender.rs, jni.rs, ui.rs}
    ├── app/                      # Gradle: capa Kotlin mínima
    │   ├── build.gradle.kts
    │   └── src/main/{AndroidManifest.xml, kotlin/.../MicService.kt, MainActivity.kt}
    └── build-android.sh
```

## Decisiones que cambian el prompt original (con motivo)

1. **`media.class = Audio/Source`, no `Audio/Source/Virtual`.** Probado aquí (WirePlumber
   0.5.19, PipeWire 1.6.12): un *stream* con `Audio/Source/Virtual` se queda con 0 puertos
   (también `pw-cat` y `pw-loopback`), así que nadie puede grabar de él. Con `Audio/Source`
   funciona. Se puede cambiar con `--media-class`.
2. **USB: el audio va por TCP, no por UDP.** `adb reverse` solo reenvía TCP (y sockets
   locales), no UDP. En USB los frames van dentro del canal TCP con longitud prefijada y
   `TCP_NODELAY`. Por cable casi no hay pérdidas, así que el bloqueo de cabeza de línea no se
   nota y la latencia sigue dentro de < 40 ms. En LAN se usa UDP.
3. **Emparejamiento: Noise XX + código de verificación (SAS) de 6 dígitos, no PIN como clave.**
   Usar un PIN de 6 dígitos como PSK de Noise permite fuerza bruta offline (10⁶ intentos) a
   quien capture el handshake. En su lugar: handshake Noise XX con claves estáticas X25519,
   ambos lados muestran 6 dígitos derivados del hash del handshake, el usuario confirma que
   coinciden y se fijan las claves públicas (TOFU). Para el usuario se ve igual ("mismo PIN en
   los dos lados"). En UDP se usa `snow::StatelessTransportState` con el número de secuencia
   como nonce, porque UDP puede reordenar.
4. **Captura en Android: AAudio directo (crate `ndk`, feature `audio`), no `oboe`.** El crate
   `oboe` está poco mantenido y falla con NDKs recientes. AAudio existe desde la API 26.
   Riesgo: AAudio en Android 8.0 tiene bugs de entrada conocidos. Se prueba en un emulador
   con API 26 durante la Fase 4 y, si hace falta, se agrega un respaldo con OpenSL ES.
5. **UI: Slint en PC y Android** (en lugar de egui): en Android maneja bien el teclado en
   pantalla (necesario para ingresar la IP a mano) y en PC corre nativo en Wayland.
6. **La capa Kotlin es inevitable para**: el `Service` en primer plano (no hay equivalente
   en el NDK), los permisos en tiempo de ejecución, la notificación y `WifiManager.MulticastLock`
   (sin él Android descarta el multicast de mDNS). Todo lo demás es Rust.
7. **Drift de reloj**: el grafo de PipeWire marca el ritmo (pull). El receptor mide el nivel
   del jitter buffer y un controlador PI ajusta la relación de `rubato` (máximo ±0,5 %;
   kp = 1e-3/480, ki = 1e-9 → ζ ≈ 0,7). Simulado: 30 min con ±300 ppm, retardo estable en
   20 ms, sin underruns.
8. **`postcard` en lugar de `bincode`.** `bincode` 3.0.0 es un crate vacío que solo da error
   de compilación (el proyecto se abandonó) y 2.x ya no tiene mantenimiento. `postcard` 1.x
   es estable, compacto y usa serde igual. Los paquetes de audio no usan serde: tienen un
   formato binario fijo escrito a mano (camino caliente, sin asignaciones).
9. **Nonces separados**: audio = número de secuencia (< 2³²), control = 2⁶³ + contador, ambos
   en modo *stateless* de snow. Nunca se repiten bajo la misma clave. Ventana anti-repetición
   de 128 paquetes para el audio.
10. **Underrun = estirar, no saltar**: si el jitter buffer se queda sin datos, aplica PLC sin
    consumir el número de secuencia. Un paquete que llega tarde igual se reproduce y el retardo
    real crece junto con el objetivo. Después de 60 ms sin datos vuelve a rellenar desde cero.
11. **Códec fijo por sesión**: el jitter buffer guarda solo el payload. Cambiar entre Opus y
    PCM implica crear un decodificador nuevo y reiniciar el buffer.
12. **Emparejamiento simétrico**: cada lado manda `Trusted` o `NeedsConfirmation`. Si
    alguno no confía, *ambos* muestran el código y confirman. Así siempre se puede
    comparar, aunque uno de los dos ya conociera al otro.
13. **session_id derivado del hash del handshake**: ambos lados lo calculan, no hace falta
    generarlo al azar. El PC solo acepta datagramas de la sesión activa.
14. **Una sola sesión activa, la nueva gana**: una conexión que completa el emparejamiento
    reemplaza a la anterior (`Bye(Replaced)`). Es lo que permite cambiar de Wi-Fi a USB.
    Un cliente reemplazado no reintenta, para que dos instancias no se peleen.
15. **Si nadie escucha, se vacía el jitter buffer** (`flush`, que conserva el jitter
    aprendido). Sin esto, al abrir Discord había medio segundo de audio viejo.
16. **Nivel medido antes de `pop`, más medio frame**: medido después del `pop`, el controlador
    veía un error sistemático de −10 ms. Con un cuántum de PipeWire grande (1024, consumo
    en ráfagas) queda un sesgo pequeño que la parte integral corrige en ~20 s; mientras
    tanto, la corrección es de ~700 ppm (0,07 %, inaudible).
17. **Pendiente medir la latencia de extremo a extremo** con el celular real (Fase 4/5).
    Estimación por LAN: captura 10 ms + red 2–5 ms + jitter 20 ms + ring (cuántum + 5 ms)
    + cuántum de PipeWire ≈ 55–65 ms con cuántum de 480.
