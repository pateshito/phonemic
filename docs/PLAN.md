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
├── build-android.sh              # Fase 4 ✔: .so por ABI (cargo + NDK) y APK firmado
└── android/                      # Fase 4 ✔
    ├── rust/                     # cdylib `libphonemic_android.so`
    │   └── src/{lib.rs, engine.rs, aaudio.rs, jni_api.rs, tests.rs}
    ├── app/                      # Gradle (AGP 9, Kotlin integrado, sin AndroidX)
    │   └── src/main/{AndroidManifest.xml, java/dev/phonemic/*.kt, res/}
    └── gradlew                   # wrapper de Gradle 9.6.1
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

### Fase 4

18. **Bindings propios de AAudio en vez del crate `ndk`** (cambia la decisión 4). El preset
    de entrada (`AAudioStreamBuilder_setInputPreset`) es de la API 28: enlazarlo directo
    impide que la `.so` cargue en Android 8.0/8.1. Se declaran a mano las 20 funciones de
    la API 26 y el preset se busca con `dlsym`. Es el único `unsafe` del proyecto junto con
    las funciones JNI, todo documentado (`android/rust/src/aaudio.rs`).
19. **La interfaz de Android es Kotlin con vistas nativas, no Slint** (cambia la decisión 5).
    Slint en Android necesita `NativeActivity`, que choca con tener además una `Activity`
    Kotlin para permisos y un `Service`. Una pantalla de vistas nativas son ~250 líneas, sin
    dependencias (ni AndroidX), y el APK pesa 4 MB con 3 ABIs. Toda la lógica sigue en Rust
    (`engine.rs`), que se prueba en el PC contra un servidor real.
20. **Puente JNI de 6 funciones con JSON**: `start(config)`, `stop`, `status`, `replyPairing`,
    `setGainDb`, `fingerprint`. Kotlin consulta `status` cada 100 ms; no hay callbacks de Rust
    a la JVM, así que no hay que adjuntar hilos a la JVM ni guardar referencias globales.
21. **Android 17 exige `ACCESS_LOCAL_NETWORK`** (permiso en tiempo de ejecución del grupo
    "Dispositivos cercanos") para conectarse a IPs privadas. Sin él, la conexión por Wi-Fi
    se agota en silencio. Se pide solo en modo Wi-Fi; USB (127.0.0.1) no lo necesita.
22. **Servicio en primer plano tipo `microphone`** con `PARTIAL_WAKE_LOCK` y `WifiLock`
    `LOW_LATENCY` (API 29+, `HIGH_PERF` antes): sin el WifiLock, el ahorro de energía del
    Wi-Fi agrupa paquetes y el jitter sube a cientos de ms.
23. **Sin remuestreo en el celular**: se pide 48 kHz mono float y AAudio convierte si el
    hardware usa otra frecuencia. Si el stream abierto no es 48 kHz, se reintenta en modo
    compartido (donde el sistema sí convierte) antes de fallar. Si da estéreo, se mezcla a mono.
24. **Probado en el emulador de API 37** (USB y Wi-Fi, tono y micrófono). Falta probar en
    API 26 y en el Galaxy A50; la decisión 4 (respaldo con OpenSL ES) queda pendiente de eso.

### Fase 5

25. **`adb reverse` automático desde el PC**: un hilo consulta `adb devices -l` cada 2 s y
    crea el túnel en cada celular autorizado (y lo rehace cada 15 s por si adb se reinició).
    Busca `adb` en `$ADB`, el PATH y el SDK de Android. Funciona con varios celulares
    conectados a la vez.
26. **Descubrimiento con NsdManager en Android, `mdns-sd` en el PC.** El servicio del sistema
    no necesita `MulticastLock` ni librerías. El PC anuncia solo IPv4 y excluye interfaces
    virtuales (Docker, puentes, VPN de contenedores): si no, la app recibiría IPs
    inalcanzables como 172.17.0.1. El TXT lleva la huella (`fp`), el nombre (`n`) y la
    versión (`v`).
27. **QR como enlace `phonemic://`, sin lector propio.** No hay API de Android para leer QR
    sin dependencias (ZXing/CameraX o Play Services, que contradicen "sin servicios
    externos"). La cámara del sistema o el Escáner de Xiaomi abren el enlace y la app lo
    recibe con un intent-filter. Si una cámara no ofrece abrirlo, quedan mDNS y la IP.
28. **Emparejamiento asimétrico cuando un lado ya confía**: si un lado ya conoce al otro (o lo
    verificó por QR/mDNS con la huella) y el otro no, el primero acepta solo y únicamente
    *muestra* el código; confirma el que no confiaba. Con QR, se confirma solo en el PC.
29. **Retardo objetivo según el atraso máximo de los últimos 2 s**, no 4× el jitter de
    RFC 3550. El Poco C85 entrega el micrófono en ráfagas de 20 ms (modo compartido): el
    jitter medio era 10 ms y el objetivo subía a ~57 ms. Con el atraso máximo (10 ms) más
    un frame de margen queda en ~22 ms. Los picos de red siguen subiéndolo al instante y
    baja en ~10 s.
30. **Mensajes de error accionables en la app**: "No se encontró PhoneMic en el PC por USB…",
    "No se encontró el PC en IP… firewall…", huella distinta del QR, etc.
31. **La pregunta de emparejamiento en la terminal pausa la línea de estado** (antes la
    tapaba y parecía que el PC no respondía).

### Fase 6

32. **egui (eframe) en vez de Slint** para la ventana: sin lenguaje de marcado aparte,
    compila igual para Linux y Windows (también cruzado con mingw) y no tiene licencia
    dual. Corre en el hilo principal; PipeWire pasa a su propio hilo y se cierra con
    un temporizador que mira una bandera (las señales de pipewire-rs exigen el hilo
    `main`, así que solo se registran en `--headless`).
33. **Motor separado de la salida** (`engine.rs` / `output.rs`): red, reproducción, adb y
    mDNS son iguales en los dos modos y en los dos sistemas; cambia solo quién vacía el ring.
34. **Windows con VB-CABLE.** Un micrófono propio requiere un driver de kernel firmado por
    Microsoft (inviable). La salida usa cpal (WASAPI) hacia "CABLE Input", con conversión
    de frecuencia lineal si el dispositivo no está a 48 kHz, y se reintenta cada 2 s para
    detectar VB-CABLE instalado con la app abierta.
35. **El `.exe` es su propio instalador**: la primera vez se copia a
    `%LOCALAPPDATA%\Programs\PhoneMic`, crea el acceso del menú Inicio y la entrada de
    desinstalación en HKCU. Sin permisos de administrador ni NSIS/Inno Setup; el manifiesto
    `asInvoker` evita que Windows lo eleve por llamarse "instalador".
36. **`install.sh` compila en el equipo** en vez de distribuir un binario: PipeWire y glibc
    varían entre distros. Se instala por usuario en `~/.local`.
37. **Ganancia en vivo** como atómico en `StreamStats`: la ventana la cambia sin tocar el
    hilo de audio.
38. **Opus en modo AUDIO, no VOIP, y FEC solo con pérdidas reales.** Con VOIP a 64 kbps
    y FEC con 5 % de pérdida fija, Opus alternaba entre CELT y el modo híbrido SILK
    (banda de teléfono), y se oía metálico, con el fondo apareciendo y desapareciendo
    (reportado con el Poco C85). Ahora es AUDIO, la pérdida esperada es la medida por el
    PC (0 si es menor al 2 %) y Wi-Fi usa 96 kbps: queda en CELT, a calidad completa.
    `crates/codec/examples/opus_modes.rs` muestra el modo elegido en cada configuración.
39. **Silenciar manda silencio, no corta el audio.** El celular sigue enviando paquetes (con
    ganancia 0) y el PC sigue vaciando el ring, así la sesión y el colchón siguen vivos y al
    reactivar el audio vuelve al instante. (Hasta la 0.4.0 eran dos interruptores
    independientes; ver 42.)
40. **La negociación de emparejamiento escucha mientras el usuario decide**: si el otro lado
    rechaza o se va, la pregunta se cierra sola en vez de quedar hasta 2 minutos.
41. **Un solo hilo arranca y detiene el motor en Android**: "Detener" durante el arranque ya
    no deja el micrófono abierto, y un error sin reintento apaga el servicio.
42. **El silencio se sincroniza con un mensaje nuevo (`SetMuted`)** al final de la lista de
    mensajes de control, para no cambiar los números de los demás. `PROTOCOL_VERSION` sigue
    en 1: el PC solo lo manda a una app 0.5 o posterior, y la app solo después de recibir
    uno, así que las versiones anteriores siguen funcionando. Al conectar gana el silencio:
    nunca se abre un micrófono que alguien dejó cerrado.
43. **Tecla global**: `global-hotkey` en Windows y X11. En Wayland una app no puede escuchar
    el teclado, así que se usa el portal *GlobalShortcuts* y la tecla la administra el
    escritorio.
44. **Aviso de versión nueva**: consulta a la API pública de GitHub al abrir y cada hora. Es
    una excepción pedida a "nada de servidores externos": no manda datos y no descarga nada
    por su cuenta (ver 45).
    Lee la lista de versiones y no `/latest`, que ignora las marcadas como prueba. Avisa
    solo si la versión trae el archivo de ese lado (`.exe` para el PC, `.apk` para la app).
45. **Actualizar con un botón** (`pc/src/self_update.rs`). Windows: baja el `.exe`, comprueba
    tamaño y SHA-256 con los que publica GitHub y lo corre con `--update`; el programa abierto
    no se puede sobrescribir, pero sí renombrar. Linux: baja el código de la versión y corre
    `install.sh --update`, porque un binario ya compilado depende de la glibc de cada
    distribución. Se instala con PhoneMic abierto y al final se reinicia (`--restarted` espera
    a que se libere el puerto). El SHA-256 llega del mismo GitHub que el archivo: protege de
    descargas dañadas, no de que roben la cuenta.
46. **Lector de QR en la app**: Camera2 y ZXing (Java puro), sin servicios de Google. El lector
    de Google no abre enlaces `phonemic://` y los busca en internet. Lo escaneado en la app
    conecta directamente; un enlace abierto desde fuera solo configura, porque podría venir de
    una página web.
47. **Aviso sonoro al silenciar** (`pc/src/cue.rs`): sale por la salida predeterminada, nunca por
    el micrófono virtual. En Windows se evita VB-CABLE aunque sea la predeterminada.
