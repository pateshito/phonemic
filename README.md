# PhoneMic

Usa el micrófono de tu celular Android como micrófono real de tu PC con Linux.
El PC crea un dispositivo de entrada **nativo de PipeWire** llamado **"PhoneMic"**,
que aparece en Discord, Vesktop, OBS, navegadores, juegos y en el mezclador de KDE
como cualquier otro micrófono. No usa módulos de PulseAudio ni servidores externos:
todo pasa en tu red local o por el cable USB.

> **Estado del proyecto: en desarrollo (Fase 2 de 6).**
> Hoy funciona la parte del PC: crea el micrófono virtual y lo alimenta con un
> tono de prueba. Ya están el protocolo, el códec y el cifrado, con tests. La app
> de Android llega en la Fase 4. Ver [Hoja de ruta](#hoja-de-ruta).

---

## Índice

1. [Requisitos](#requisitos)
2. [Instalación desde el código](#instalación-desde-el-código)
3. [Probarlo ahora (tono de prueba)](#probarlo-ahora-tono-de-prueba)
4. [Opciones de la línea de comandos](#opciones-de-la-línea-de-comandos)
5. [Comprobaciones útiles](#comprobaciones-útiles)
6. [Solución de problemas](#solución-de-problemas)
7. [Cómo funciona](#cómo-funciona)
8. [Desarrollo](#desarrollo)
9. [Hoja de ruta](#hoja-de-ruta)

---

## Requisitos

### PC

| Qué | Versión probada | Para qué |
|---|---|---|
| Linux con **PipeWire** + **WirePlumber** + **pipewire-pulse** | PipeWire 1.6.12, WirePlumber 0.5.19 | El micrófono virtual |
| **Rust** (cargo) | 1.85 o superior (probado con 1.100) | Compilar |
| **clang** | cualquiera reciente | Genera los bindings de PipeWire (`bindgen` usa libclang) |
| **cmake** | 3.x | Compila libopus estática (no hace falta `libopus` del sistema) |
| **pkgconf** | — | Encuentra las cabeceras de PipeWire |
| **android-tools** (`adb`) | — | Solo para el modo USB (Fase 5) |

Probado en **CachyOS** (Arch) con **KDE Plasma 6 sobre Wayland**. Debería
funcionar en cualquier distro con PipeWire ≥ 0.3.49.

### Celular (a partir de la Fase 4)

Android 8.0 (API 26) o superior. Probado con Samsung Galaxy A50 (Android 11).

---

## Instalación desde el código

**1. Instala las dependencias** (CachyOS / Arch):

```bash
sudo pacman -S --needed rust clang cmake pkgconf pipewire pipewire-pulse wireplumber
```

En Arch las cabeceras de PipeWire vienen dentro del paquete `pipewire`. En
Debian/Ubuntu serían `libpipewire-0.3-dev libclang-dev cmake pkg-config`; en
Fedora, `pipewire-devel clang-devel cmake`.

**2. Verifica que PipeWire esté corriendo:**

```bash
systemctl --user status pipewire wireplumber pipewire-pulse --no-pager
```

```bash
pactl info | grep "Server Name"
```

La segunda línea debe decir `PulseAudio (on PipeWire 1.x)`.

**3. Compila:**

```bash
cd ~/Proyectos/Rust/mic/phonemic
```

```bash
cargo build --release
```

La primera compilación tarda un par de minutos porque compila libopus. El binario
queda en `target/release/phonemic`.

**4. (Opcional) Instálalo en tu PATH:**

```bash
cargo install --path pc
```

Queda en `~/.cargo/bin/phonemic`. El paquete para `makepkg -si` (PKGBUILD) llega
en la Fase 6.

---

## Probarlo ahora (tono de prueba)

**1. Arranca PhoneMic:**

```bash
./target/release/phonemic
```

Vas a ver algo así:

```
INFO  micrófono virtual "PhoneMic" (Audio/Source) listo: 48000 Hz mono, latencia 480/48000
nivel ████████████████████····  -10.5 dBFS | entregado     2.8 s | underruns 0 muestras
```

El medidor muestra "entregado 0.0 s" hasta que alguna app empieza a grabar del
micrófono. Es normal: PipeWire no procesa un dispositivo que nadie usa.

**2. Elige "PhoneMic" en tu app:**

- **Discord / Vesktop:** Ajustes de usuario → Voz y vídeo → *Dispositivo de entrada* →
  **PhoneMic**. Pulsa *Comprobemos* (o *Let's Check*) y deberías oír un tono de 440 Hz
  (un "La").
- **Discord en el navegador:** igual que arriba. Si el navegador pregunta, dale
  permiso de micrófono y elige PhoneMic.
- **OBS:** Fuentes → + → *Captura de entrada de audio (PulseAudio)* → PhoneMic.
- **KDE:** Configuración del sistema → Sonido → Dispositivos de entrada.

**3. Ciérralo** con `Ctrl+C`. El dispositivo desaparece al instante y no deja
nodos huérfanos, aunque el proceso muera con `kill -9`, porque PipeWire borra los
nodos de un cliente cuando este se desconecta.

---

## Opciones de la línea de comandos

```text
phonemic [OPCIONES]

  --no-tone                 No generar el tono (el micrófono emite silencio)
  --freq <HZ>               Frecuencia del tono de prueba            [440]
  --amplitude <0..1>        Amplitud del tono                        [0.3]
  --gain-db <DB>            Ganancia de salida en dB (acepta negativos) [0]
  --name <NOMBRE>           Nombre que ven las apps                  [PhoneMic]
  --media-class <CLASE>     media.class del nodo                     [Audio/Source]
  --latency-frames <N>      Cuántum pedido a PipeWire (480 = 10 ms)  [480]
  --headless                Sin interfaz (en esta fase siempre es así)
  --quiet                   No imprimir el medidor de nivel
```

Más detalle en los logs con `RUST_LOG=debug ./target/release/phonemic`.

---

## Comprobaciones útiles

Con PhoneMic corriendo, en otra terminal:

```bash
pactl list sources short | grep phonemic
```

Debe aparecer `phonemic  PipeWire  float32le 1ch 48000Hz`.

```bash
pw-link -o | grep phonemic
```

Debe mostrar el puerto `phonemic:capture_MONO`.

Graba 3 segundos del micrófono virtual y escúchalos:

```bash
timeout -s INT 3 pw-record --target phonemic /tmp/phonemic.wav; pw-play /tmp/phonemic.wav
```

Después de cerrar PhoneMic, esto no debe mostrar nada:

```bash
pw-cli ls Node | grep -i phonemic
```

---

## Solución de problemas

### Discord / Vesktop no muestra "PhoneMic"

1. Confirma que PhoneMic está corriendo y que `pactl list sources short` lo muestra.
2. **Reinicia Discord.** Electron (Discord, Vesktop) lee la lista de dispositivos al
   abrir y a veces no la refresca. Ciérralo del todo, también desde la bandeja.
3. Si usas Discord **Flatpak**, debe tener acceso a PulseAudio (lo trae por
   defecto). Puedes comprobarlo con `flatpak info --show-permissions com.discordapp.Discord`;
   debe aparecer `pulseaudio` en `sockets`.
4. En el navegador, recarga la pestaña después de arrancar PhoneMic.

### El dispositivo aparece pero no se oye nada

- Mira el medidor en la terminal: si dice `entregado 0.0 s`, ninguna app está
  grabando de PhoneMic. Revisa el dispositivo de entrada elegido.
- Revisa que no esté silenciado: `wpctl status` muestra el volumen de las fuentes.
- No uses `--media-class Audio/Source/Virtual`: con WirePlumber 0.5 ese tipo de nodo
  se queda sin puertos y nadie puede grabar de él (ver [Decisiones técnicas](docs/PLAN.md)).

### "no se pudo conectar con PipeWire"

PipeWire no está corriendo en tu sesión de usuario:

```bash
systemctl --user enable --now pipewire pipewire-pulse wireplumber
```

### Error al compilar: `Unable to find libclang` o `libspa-sys` falla

Falta clang:

```bash
sudo pacman -S clang
```

### Error al compilar: `cmake not found` o falla `opusic-sys`

Falta cmake:

```bash
sudo pacman -S cmake
```

### Audio entrecortado o "underruns" en el medidor

Aumenta el cuántum: `--latency-frames 1024`. Algunas apps fuerzan un cuántum
grande en todo el grafo. Puedes ver el actual con `pw-top`.

### Próximas fases (se completarán en el README final)

- **Firewall** (modo Wi-Fi): habrá que abrir el puerto **47820 TCP y UDP**.
- **Depuración USB** (modo USB): activar *Opciones de desarrollador* en el celular.
- **Ahorro de batería de Samsung**: poner PhoneMic en "Sin restricciones".

---

## Cómo funciona

```text
 Celular Android                                   PC Linux
┌──────────────────────────┐                     ┌─────────────────────────────────────┐
│ AAudio (48 kHz mono)     │                     │ red → jitter buffer (20–80 ms)      │
│   → Opus 10 ms (64 kbps) │  UDP (Wi-Fi)        │   → Opus/PLC/FEC → remuestreo       │
│   → cifrado Noise        │ ──────────────────▶ │     con corrección de deriva        │
│   → UDP o túnel TCP      │  TCP (USB, adb)     │   → ring buffer sin bloqueos        │
│ Foreground Service       │                     │   → nodo PipeWire "PhoneMic"        │
└──────────────────────────┘                     └─────────────────────────────────────┘
```

- **Micrófono virtual:** un `pw_stream` cuyo nodo se anuncia como `Audio/Source`.
  El callback de PipeWire corre en tiempo real: solo copia muestras desde un ring
  buffer lock-free (`rtrb`), sin asignar memoria ni tomar locks.
- **Protocolo** (`crates/protocol`): canal de control TCP con frames
  `[longitud][tipo][cuerpo]` y mensajes `postcard`; audio en datagramas con número de
  secuencia y timestamp. En USB el audio va por el mismo TCP, porque `adb reverse`
  no reenvía UDP.
- **Audio** (`crates/codec`): Opus a 48 kHz con frames de 10 ms, FEC y PLC; modo PCM
  sin compresión para USB. El jitter buffer adaptativo estima el jitter (RFC 3550).
  Un controlador PI ajusta `rubato` (±0,5 % como máximo) para que la diferencia
  entre el reloj del celular y el del PC no llene ni vacíe el buffer. En una
  simulación de 30 minutos con ±300 ppm de deriva, el retardo se mantiene en 20 ms.
- **Seguridad** (`crates/crypto`): handshake `Noise_XX_25519_ChaChaPoly_BLAKE2s`.
  La primera vez ambos lados muestran el **mismo código de 6 dígitos** y el usuario
  confirma que coincide; después el dispositivo queda como de confianza. Todo el
  tráfico va cifrado y autenticado, con protección contra repeticiones.
- **Sin telemetría**, sin cuentas, sin servidores externos.

Las decisiones técnicas y los cambios respecto al diseño original están en
[docs/PLAN.md](docs/PLAN.md).

---

## Desarrollo

```text
phonemic/
├── Cargo.toml          workspace
├── crates/
│   ├── protocol/       formato de paquetes, framing TCP, mensajes de control, URI del QR
│   ├── codec/          Opus, PCM, jitter buffer, PLC, corrección de deriva
│   └── crypto/         identidad, Noise XX, código de 6 dígitos, dispositivos de confianza
├── pc/                 binario `phonemic` (PipeWire)
│   └── tests/          prueba de integración celular → PC en memoria
└── docs/PLAN.md        árbol objetivo, fases y decisiones técnicas
```

Comandos habituales:

```bash
cargo test --workspace
```

```bash
cargo clippy --workspace --all-targets -- -D warnings
```

Para ver los resultados de la simulación de deriva de 30 minutos:

```bash
cargo test -p phonemic-codec thirty -- --nocapture
```

Reglas del proyecto: nada de `unsafe` fuera de los bindings FFI/JNI
(`unsafe_code = "forbid"` en el workspace), ninguna asignación de memoria ni
bloqueo en el hilo de audio, y `clippy -D warnings` limpio.

---

## Hoja de ruta

| Fase | Contenido | Estado |
|---|---|---|
| 1 | Micrófono virtual PipeWire con tono de prueba | ✅ Hecha |
| 2 | Protocolo, códec (Opus, jitter buffer, PLC, deriva) y cifrado, con tests | ✅ Hecha |
| 3 | Receptor de red en el PC + cliente de prueba que envía el micrófono del propio PC | ⏳ |
| 4 | App Android: captura AAudio, Opus, envío, Foreground Service | ⏳ |
| 5 | Modo USB (`adb reverse` automático) y modo Wi-Fi (mDNS, QR, emparejamiento) | ⏳ |
| 6 | Interfaz (Slint), bandeja de KDE, reconexión, supresión de ruido, PKGBUILD, systemd | ⏳ |
