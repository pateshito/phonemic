# PhoneMic

Usa el micrófono de tu celular Android como micrófono real de tu PC con Linux.
El PC crea un dispositivo de entrada **nativo de PipeWire** llamado **"PhoneMic"**,
que aparece en Discord, Vesktop, OBS, navegadores, juegos y en el mezclador de KDE
como cualquier otro micrófono. No usa módulos de PulseAudio ni servidores externos:
todo pasa en tu red local o por el cable USB.

> **Estado del proyecto: en desarrollo (Fase 3 de 6).**
> El receptor del PC ya funciona completo: escucha por la red, empareja con un
> código de 6 dígitos y expone el audio como el micrófono "PhoneMic". Mientras
> llega la app de Android (Fase 4), un **cliente de prueba** hace de celular
> desde el propio PC. Ver [Hoja de ruta](#hoja-de-ruta).

---

## Índice

1. [Requisitos](#requisitos)
2. [Instalación desde el código](#instalación-desde-el-código)
3. [Probarlo ahora (sin celular)](#probarlo-ahora-sin-celular)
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

## Probarlo ahora (sin celular)

Hasta que exista la app de Android, `send_pc_mic` (el cliente de prueba) hace de
celular: captura un micrófono del PC, o genera un tono, y lo manda al receptor
igual que lo hará el teléfono, con cifrado y emparejamiento incluidos.

### A. Receptor + cliente de prueba (recomendado)

**1. Terminal 1: arranca el receptor**

```bash
./target/release/phonemic
```

Crea el micrófono "PhoneMic" y espera conexiones en el puerto **47820** (TCP y UDP):

```
INFO  huella de este PC: 3f9a-0c12-…
INFO  micrófono virtual "PhoneMic" (Audio/Source) listo: 48000 Hz mono, latencia 480/48000
INFO  esperando al celular en el puerto 47820 (TCP y UDP)
```

**2. Terminal 2: compila y arranca el cliente de prueba**

```bash
cargo build --release --examples
```

```bash
./target/release/examples/send_pc_mic --tone 440
```

**3. Empareja.** La primera vez **las dos terminales** muestran el mismo código:

```
┌──────────────────────────────────────────────┐
│  Emparejar con "Cliente de prueba (PC)"
│  Código:  482 913
└──────────────────────────────────────────────┘
¿El otro dispositivo muestra el mismo código 482 913? [s/N]:
```

Si coincide, responde `s` en las dos. Desde ahí se recuerdan mutuamente y las
siguientes conexiones son automáticas.

**4. Elige "PhoneMic" en tu app** (ver más abajo) y deberías oír el tono. El
receptor muestra el estado cada segundo:

```
Cliente de prueba (PC) | nivel █████████████··· -10.4 dBFS | buffer  20/20 ms | jitter 0.7 ms | perdidos 0.0% (FEC 0) | deriva -10 ppm | underruns PW 0
```

Otras variantes del cliente de prueba:

```bash
./target/release/examples/send_pc_mic
```

Captura tu micrófono predeterminado (se niega si el predeterminado es PhoneMic,
para no crear un bucle).

```bash
./target/release/examples/send_pc_mic --tone 660 --transport tcp --codec pcm
```

Simula el modo USB: túnel TCP y PCM sin comprimir. Si lo lanzas mientras corre
otro cliente, la conexión nueva **reemplaza** a la vieja sin cortar el micrófono:
así se pasará de Wi-Fi a USB.

```bash
./target/release/examples/send_pc_mic --server 192.168.1.40:47820 --target alsa_input.usb-XXXX
```

Desde **otro PC** de tu red, capturando una fuente concreta (la lista sale de
`pactl list sources short`). Necesita el puerto abierto en el firewall (ver
[Solución de problemas](#solución-de-problemas)).

Si cierras el receptor y lo vuelves a abrir, el cliente **reconecta solo** en
unos segundos, y Discord sigue usando "PhoneMic" como si nada.

### B. Solo el tono, sin red (prueba de la Fase 1)

```bash
./target/release/phonemic --test-tone
```

### Elegir "PhoneMic" en tus apps

- **Discord / Vesktop:** Ajustes de usuario → Voz y vídeo → *Dispositivo de entrada* →
  **PhoneMic**. Pulsa *Comprobemos* (o *Let's Check*) para escucharte.
- **Discord en el navegador:** igual que arriba. Si el navegador pregunta, dale
  permiso de micrófono y elige PhoneMic.
- **OBS:** Fuentes → + → *Captura de entrada de audio (PulseAudio)* → PhoneMic.
- **KDE:** Configuración del sistema → Sonido → Dispositivos de entrada.

Mientras ninguna app usa el micrófono, el receptor descarta el audio que llega
(verás "nadie está usando el micrófono…" en el log). Así, cuando una app lo abre,
el sonido llega al día y no con retraso acumulado.

**Para cerrar**, usa `Ctrl+C`. El dispositivo desaparece al instante y no deja
nodos huérfanos, aunque el proceso muera con `kill -9`, porque PipeWire borra los
nodos de un cliente cuando este se desconecta.

---

## Opciones de la línea de comandos

**Receptor** (`phonemic`):

```text
  --port <PUERTO>           Puerto TCP y UDP                          [47820]
  --accept-new              Aceptar celulares nuevos sin preguntar (inseguro, solo pruebas)
  --test-tone               Solo tono de prueba, sin red
  --freq <HZ>               Frecuencia del tono de prueba             [440]
  --amplitude <0..1>        Amplitud del tono                         [0.3]
  --gain-db <DB>            Ganancia de salida en dB (acepta negativos) [0]
  --name <NOMBRE>           Nombre que ven las apps                   [PhoneMic]
  --media-class <CLASE>     media.class del nodo                      [Audio/Source]
  --latency-frames <N>      Cuántum pedido a PipeWire (480 = 10 ms)   [480]
  --headless                Sin interfaz (hasta la Fase 6 siempre es así)
  --quiet                   No imprimir el estado cada segundo
```

**Cliente de prueba** (`examples/send_pc_mic`):

```text
  --server <HOST:PUERTO>    Receptor                                  [127.0.0.1:47820]
  --transport udp|tcp       UDP (como Wi-Fi) o túnel TCP (como USB)   [udp]
  --codec opus|pcm          Códec                                     [opus]
  --bitrate <BPS>           Bitrate de Opus                           [64000]
  --no-fec                  Sin FEC de Opus
  --tone <HZ>               Mandar un tono en vez de capturar
  --target <NODO>           Fuente a capturar (node.name)             [la predeterminada]
  --name <NOMBRE>           Nombre que ve el receptor
  --accept                  Aceptar el emparejamiento sin preguntar (inseguro)
  --gain-db <DB>            Ganancia antes de codificar
```

Más detalle en los logs con `RUST_LOG=debug`.

### Archivos de configuración

| Archivo | Contenido |
|---|---|
| `~/.config/phonemic/identity.json` | Clave permanente de este PC (permisos 0600) |
| `~/.config/phonemic/trusted.json` | Celulares emparejados. Borra una entrada para "olvidar" un dispositivo |
| `~/.config/phonemic/test-client/` | Identidad y confianza del cliente de prueba |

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

### El cliente no conecta desde otro equipo (firewall)

Abre el puerto **47820 TCP y UDP** en el PC receptor:

```bash
sudo firewall-cmd --add-port=47820/tcp --add-port=47820/udp --permanent && sudo firewall-cmd --reload
```

Con ufw:

```bash
sudo ufw allow 47820/tcp && sudo ufw allow 47820/udp
```

### "no se pudo abrir el puerto 47820"

Ya hay otro `phonemic` corriendo (`pkill phonemic`), o usa `--port`.

### El emparejamiento se rechaza solo

Sin terminal interactiva (por ejemplo, corriendo como servicio) no hay a quién
preguntar y se rechaza. Empareja una vez desde una terminal; después conecta solo.

### Próximas fases (se completarán en el README final)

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
- **Red** (`crates/net`): el PC escucha TCP y UDP en el mismo puerto y solo recibe
  (nunca manda UDP), así no hay problemas de NAT. Una conexión nueva del celular
  reemplaza a la anterior, lo que permite pasar de Wi-Fi a USB sin cortes. Hay ping
  cada segundo y la sesión se da por muerta tras 5 s sin datos; el celular
  reintenta con espera creciente (0,5 → 5 s).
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
│   ├── crypto/         identidad, Noise XX, código de 6 dígitos, dispositivos de confianza
│   └── net/            servidor y cliente tokio (TCP+UDP), emparejamiento, reconexión
│       └── tests/      pruebas de red reales sobre localhost
├── pc/                 receptor `phonemic` (PipeWire) como biblioteca + binario
│   ├── examples/       send_pc_mic: cliente de prueba que hace de celular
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
| 3 | Receptor de red en el PC + cliente de prueba que envía el micrófono del propio PC | ✅ Hecha |
| 4 | App Android: captura AAudio, Opus, envío, Foreground Service | ⏳ |
| 5 | Modo USB (`adb reverse` automático) y modo Wi-Fi (mDNS, QR, emparejamiento) | ⏳ |
| 6 | Interfaz (Slint), bandeja de KDE, reconexión, supresión de ruido, PKGBUILD, systemd | ⏳ |
