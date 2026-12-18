# PhoneMic

Usa el micrófono de tu celular Android como micrófono real de tu PC con Linux.
El PC crea un dispositivo de entrada **nativo de PipeWire** llamado **"PhoneMic"**,
que aparece en Discord, Vesktop, OBS, navegadores, juegos y en el mezclador de KDE
como cualquier otro micrófono. No usa módulos de PulseAudio ni servidores externos:
todo pasa en tu red local o por el cable USB.

> **Estado del proyecto: en desarrollo (Fase 4 de 6).**
> Ya funciona de punta a punta: la **app de Android** captura el micrófono y lo
> manda al PC por **USB** o por **Wi-Fi**, cifrado y emparejado con un código de
> 6 dígitos, y el PC lo expone como el micrófono "PhoneMic". Por ahora el modo USB
> necesita un comando `adb` y en Wi-Fi se escribe la IP del PC a mano; la Fase 5
> lo automatiza (y agrega QR y descubrimiento). Ver [Hoja de ruta](#hoja-de-ruta).

---

## Índice

1. [Requisitos](#requisitos)
2. [Instalación desde el código](#instalación-desde-el-código)
3. [Usarlo con el celular](#usarlo-con-el-celular)
4. [Probarlo sin celular](#probarlo-sin-celular)
5. [Opciones de la línea de comandos](#opciones-de-la-línea-de-comandos)
6. [Comprobaciones útiles](#comprobaciones-útiles)
7. [Solución de problemas](#solución-de-problemas)
8. [Cómo funciona](#cómo-funciona)
9. [Desarrollo](#desarrollo)
10. [Hoja de ruta](#hoja-de-ruta)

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
| **android-tools** (`adb`) | — | Modo USB e instalar la app |

Probado en **CachyOS** (Arch) con **KDE Plasma 6 sobre Wayland**. Debería
funcionar en cualquier distro con PipeWire ≥ 0.3.49.

### Celular

Android 8.0 (API 26) o superior, arm64, armv7 o x86_64. Probado en el emulador de
Android 17 (API 37); falta probar el Samsung Galaxy A50 (Android 11).

### Para compilar la app de Android

| Qué | Versión probada | Cómo |
|---|---|---|
| **rustup** con targets de Android | Rust 1.100 | ver abajo |
| **Android SDK** (platform 37, build-tools) | 36.0.0 | Android Studio, o el paquete `android-sdk` |
| **Android NDK** | r30 | Android Studio → SDK Manager → SDK Tools → *NDK (Side by side)* |
| **JDK** | 17 o superior (probado con 21) | `sudo pacman -S jdk21-openjdk` |

Gradle no hace falta instalarlo: el proyecto trae su *wrapper* (`android/gradlew`).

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

**5. Compila la app de Android** (solo la primera vez y cuando cambie el código):

```bash
sudo pacman -S --needed rustup android-tools jdk21-openjdk
```

Si tenías el paquete `rust`, pacman ofrece reemplazarlo por `rustup`: acepta.
Después:

```bash
rustup default stable
```

```bash
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
```

```bash
./build-android.sh
```

El script busca el SDK en `~/Android/Sdk` (o en `$ANDROID_HOME`) y el NDK más
nuevo dentro de él. Compila el motor en Rust para las 3 arquitecturas, crea la
**clave de firma** la primera vez (`android/phonemic-release.jks`, **guárdala**:
sin ella no se puede actualizar la app sin desinstalarla) y deja el APK firmado en
`dist/phonemic-release.apk` (~4 MB). Otras opciones: `--debug`,
`--abi arm64-v8a` (solo 64 bits, más rápido) e `--install` (lo instala con adb).

---

## Usarlo con el celular

### Instalar la app

1. En el celular, activa las **Opciones de desarrollador**: *Ajustes → Acerca del
   teléfono → Información de software* → toca 7 veces **Número de compilación**.
2. En *Ajustes → Opciones de desarrollador*, activa **Depuración USB**.
3. Conecta el cable. En el celular aparece *"¿Permitir depuración USB?"*: marca
   *Permitir siempre desde este equipo* y acepta.
4. Instala:

```bash
adb install -r dist/phonemic-release.apk
```

(También puedes copiar el APK al celular y abrirlo; Android pedirá permitir
"instalar apps desconocidas".)

### Por USB (menor latencia)

**1.** Arranca el receptor en el PC:

```bash
./target/release/phonemic
```

**2.** Con el cable conectado, redirige el puerto (una vez por cada conexión del cable):

```bash
adb reverse tcp:47820 tcp:47820
```

**3.** En la app elige **USB** y toca **Conectar**. Acepta el permiso de micrófono.

**4.** La primera vez, el celular y la terminal del PC muestran el mismo código de
6 dígitos. Si coincide, toca *Sí, coincide* en el celular y responde `s` en el PC.
Las siguientes veces conecta sin preguntar.

**5.** Elige **PhoneMic** como micrófono en tu app (ver
[Elegir "PhoneMic" en tus apps](#elegir-phonemic-en-tus-apps)).

### Por Wi-Fi

El celular y el PC tienen que estar en la misma red, y el puerto **47820 TCP y
UDP** abierto en el firewall del PC (ver
[Solución de problemas](#el-celular-no-conecta-por-wi-fi-firewall)).

**1.** Busca la IP del PC:

```bash
ip -4 addr show scope global | grep inet
```

**2.** Arranca el receptor (`./target/release/phonemic`), elige **Wi-Fi** en la
app, escribe la IP (por ejemplo `192.168.1.40`) y toca **Conectar**. En Android 17
o superior la app pide además el permiso de **dispositivos cercanos**: sin él,
Android no deja conectarse a ninguna IP de la red local.

### Qué muestra la app

- **Nivel**: el VU del micrófono del celular.
- **PC: buffer / jitter / perdidos**: lo que informa el PC cada segundo. Con Wi-Fi
  normal verás un buffer de 20–40 ms y casi 0 % de pérdidas.
- **RTT**: ida y vuelta de red.
- **Ganancia**: se aplica en vivo, de −20 a +20 dB.
- **Reducción de ruido y eco del celular**: usa el procesamiento de voz del propio
  teléfono (preset `VOICE_COMMUNICATION`). Desactívalo para audio sin procesar
  (música, instrumentos).
- **Sin compresión (PCM)**: solo en USB; más ancho de banda, cero artefactos de Opus.
- **Tono de prueba**: manda un "La" de 440 Hz en vez del micrófono, para probar la
  conexión sin hablar.

La transmisión sigue con la pantalla apagada: corre como **servicio en primer
plano** con su notificación, desde la cual también se puede detener.

---

## Probarlo sin celular

`send_pc_mic` (el cliente de prueba) hace de celular: captura un micrófono del PC,
o genera un tono, y lo manda al receptor igual que el teléfono, con cifrado y
emparejamiento incluidos.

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

### El celular no conecta por Wi-Fi (firewall)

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

Comprueba también que el celular no esté en una red de invitados (aísla a los
clientes entre sí) y que la IP sea la del PC en esa misma red.

### `adb devices` muestra "unauthorized"

Desbloquea el celular: tiene que aparecer el aviso *"¿Permitir depuración USB?"*.
Si no aparece, desconecta el cable, toca *Revocar autorizaciones de depuración
USB* en las Opciones de desarrollador y vuelve a conectarlo.

### En modo USB se queda en "Conectando…"

Falta `adb reverse tcp:47820 tcp:47820` (hay que repetirlo cada vez que se
desconecta el cable o se reinicia adb), o el receptor no está corriendo en el PC.

### "no se pudo abrir el micrófono con AAudio"

Otra app tiene el micrófono tomado (por ejemplo, una llamada) o falta el permiso.
Revisa *Ajustes → Apps → PhoneMic → Permisos → Micrófono*. Si el micrófono falla
durante la transmisión (una llamada entrante), la app lo reabre sola al terminar.

### Se corta con la pantalla apagada (Samsung y otros)

Algunos fabricantes cierran apps en segundo plano aunque tengan servicio en primer
plano. En Samsung: *Ajustes → Apps → PhoneMic → Batería → **Sin restricciones***.

### Ver los registros de la app

```bash
adb logcat -s PhoneMic
```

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
├── android/
│   ├── rust/           motor nativo: AAudio, puente JNI y lógica (tests en el PC)
│   └── app/            app Kotlin mínima: pantalla, servicio en primer plano, permisos
├── build-android.sh    compila el motor para cada ABI y el APK firmado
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

Para revisar también el código que solo compila para Android (AAudio y JNI):

```bash
./build-android.sh --debug --abi arm64-v8a
```

Reglas del proyecto: nada de `unsafe` fuera de los bindings FFI/JNI
(`unsafe_code = "forbid"` en el workspace; en `android/rust` es `deny` y solo
`aaudio.rs` y las funciones JNI lo permiten, cada bloque documentado), ninguna
asignación de memoria ni bloqueo en los hilos de audio, y `clippy -D warnings`
limpio.

---

## Hoja de ruta

| Fase | Contenido | Estado |
|---|---|---|
| 1 | Micrófono virtual PipeWire con tono de prueba | ✅ Hecha |
| 2 | Protocolo, códec (Opus, jitter buffer, PLC, deriva) y cifrado, con tests | ✅ Hecha |
| 3 | Receptor de red en el PC + cliente de prueba que envía el micrófono del propio PC | ✅ Hecha |
| 4 | App Android: captura AAudio, Opus, envío, Foreground Service | ✅ Hecha |
| 5 | Modo USB (`adb reverse` automático) y modo Wi-Fi (mDNS, QR, emparejamiento) | ⏳ |
| 6 | Interfaz (Slint), bandeja de KDE, reconexión, supresión de ruido, PKGBUILD, systemd | ⏳ |
