# PhoneMic

Usa el micrófono de tu celular Android como micrófono real de tu PC con **Linux** o
**Windows**. En Linux el PC crea un dispositivo de entrada **nativo de PipeWire**
llamado **"PhoneMic"**, que aparece en Discord, Vesktop, OBS, navegadores, juegos y
en el mezclador de KDE como cualquier otro micrófono. En Windows el audio sale por
**VB-CABLE** (ver [por qué](#por-qué-windows-necesita-vb-cable)). El audio nunca
sale de tu red local o del cable USB; lo único que se consulta en internet es si hay
una [versión nueva](#versiones-nuevas) en GitHub.

> **Estado del proyecto: en desarrollo (Fase 6 de 6).**
> Funciona de punta a punta: la **app de Android** captura el micrófono y lo manda
> al PC por **USB** (el túnel se crea solo al enchufar el cable) o por **Wi-Fi**
> (el celular encuentra al PC solo, o escaneas un QR), cifrado y emparejado con un
> código de 6 dígitos. El PC tiene **ventana propia** e **instaladores** para Linux
> (`install.sh`) y Windows (un `.exe`). Probado con un Poco C85 (Android 16) en
> CachyOS; Windows probado con Wine. Ver [Hoja de ruta](#hoja-de-ruta).

## Instalación rápida

**Linux** (Arch/CachyOS, Debian/Ubuntu, Fedora, openSUSE):

```bash
git clone https://github.com/pateshito/phonemic.git && cd phonemic && ./install.sh
```

Instala lo que falte (pide tu contraseña para eso), compila y deja **PhoneMic** en el
menú de aplicaciones. Compilar usa más de 1 GB de disco, que se borra solo al terminar;
por eso cada actualización vuelve a tardar unos minutos. Para quitarlo:
`./install.sh --uninstall`.

**Windows 10/11:** baja `PhoneMic-x.y.z-windows.exe` de
[Releases](https://github.com/pateshito/phonemic/releases) y ábrelo. La primera vez
ofrece **instalarse** (menú Inicio y, si quieres, escritorio; se desinstala desde
*Aplicaciones instaladas*). Después la ventana te guía para instalar
[VB-CABLE](https://vb-audio.com/Cable/) (gratis): en Discord eliges **"CABLE
Output"** como micrófono. Windows SmartScreen puede advertir que el programa no
está firmado: *Más información → Ejecutar de todas formas*.

**Celular:** baja el `.apk` de [Releases](https://github.com/pateshito/phonemic/releases)
desde el celular y ábrelo.

Con PhoneMic abierto en el PC, abre la app en el celular: por Wi-Fi escanea el QR de
la ventana (o toca tu PC en la lista), por cable elige USB. Detalles abajo.

---

## Índice

1. [Requisitos](#requisitos)
2. [Instalación desde el código](#instalación-desde-el-código) (ver también la [instalación rápida](#instalación-rápida))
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

**1.** Abre **PhoneMic** en el PC (menú de aplicaciones, o `phonemic` en la terminal).

**2.** Conecta el cable. PhoneMic detecta el celular y crea el túnel solo
(`adb reverse`); en la ventana, en *Por cable USB*, aparece
*"25078PC3EG: listo. En la app elige USB y toca Conectar."*

Si en vez de eso dice que lo desbloquees, desbloquea el celular y acepta
*"¿Permitir depuración USB?"*. El túnel se rehace solo cada vez que desconectas y
vuelves a conectar el cable. (Para desactivarlo: `--no-adb`.)

**3.** En la app elige **USB** y toca **Conectar**. Acepta el permiso de micrófono.

**4.** La primera vez, el celular y el PC muestran el mismo código de 6 dígitos.
Si coincide, toca *Sí, coincide* en los dos (en modo `--headless`, responde `s` en
la terminal).
Las siguientes veces conecta sin preguntar.

**5.** Elige **PhoneMic** como micrófono en tu app (ver
[Elegir "PhoneMic" en tus apps](#elegir-phonemic-en-tus-apps)).

### Por Wi-Fi

El celular y el PC tienen que estar en la misma red, y el puerto **47820 TCP y
UDP** abierto en el firewall del PC (ver
[Solución de problemas](#el-celular-no-conecta-por-wi-fi-firewall)).

Hay tres formas de decirle a la app dónde está el PC:

- **Sola (mDNS):** al elegir **Wi-Fi**, la app busca y lista los PCs con PhoneMic
  abierto en la red. Toca el tuyo. Para que funcione, el firewall del PC tiene que
  dejar pasar mDNS (puerto **5353/udp**, ver
  [Solución de problemas](#el-celular-no-conecta-por-wi-fi-firewall)).
- **Con el QR:** en la app toca **Escanear QR del PC** y apunta al código de la ventana de
  PhoneMic (en `--headless`, el de la terminal). Se conecta solo. La cámara se usa solo ahí;
  las imágenes no se guardan ni salen del celular.
  También sirve la app *Escáner* de Xiaomi: abre el enlace y la app queda configurada. El
  lector de Google no, porque busca el enlace en internet en vez de abrirlo.
- **A mano:** escribe la IP que el receptor muestra debajo del QR
  (*"IP para escribir a mano"*).

Elegir el PC de la lista o por QR tiene una ventaja: la app ya sabe la **huella**
del PC, así que verifica que sea el correcto y la primera vez solo tienes que
confirmar el código en el PC.

Después toca **Conectar**. En Android 17 o superior la app pide el permiso de
**dispositivos cercanos**: sin él, Android no deja buscar ni conectarse a la red local.

### Qué muestra la app

- **Nivel**: el VU del micrófono del celular.
- **PC: buffer / jitter / perdidos**: lo que informa el PC cada segundo. Con Wi-Fi
  normal verás un buffer de 20–40 ms y casi 0 % de pérdidas.
- **RTT**: ida y vuelta de red.
- **Ganancia**: se aplica en vivo, de −20 a +20 dB.
- **Silenciar**: manda silencio sin cortar la conexión. Está en la app, en su
  notificación, en la ventana del PC y en una [tecla](#silenciar-con-una-tecla). Van
  sincronizados: silencias en un lado y reactivas en el otro. Al conectar, si alguno
  estaba silenciado quedan silenciados los dos. (Hace falta la 0.5.0 o posterior en
  ambos; con una versión anterior en un lado son independientes y hay que reactivar
  en los dos.)
- **Reducción de ruido y eco del celular**: usa el procesamiento de voz del propio
  teléfono (preset `VOICE_COMMUNICATION`). Desactívalo para audio sin procesar
  (música, instrumentos).
- **Sin compresión (PCM)**: solo en USB; más ancho de banda, cero artefactos de Opus.
- **Tono de prueba**: manda un "La" de 440 Hz en vez del micrófono, para probar la
  conexión sin hablar.

La transmisión sigue con la pantalla apagada: corre como **servicio en primer
plano** con su notificación, desde la cual también se puede silenciar o detener.
La app también funciona en **horizontal**, si el celular tiene activada la rotación.

### Silenciar con una tecla

En la ventana del PC, debajo del botón **Silenciar**, toca **Elegir tecla**. Funciona
aunque estés en un juego o en otra ventana.

- **Windows y Linux con X11**: pulsa la tecla o combinación que quieras. Las teclas de
  escribir necesitan Ctrl o Alt (por ejemplo `Ctrl+Alt+M`); de F1 a F24 van solas.
- **Linux con Wayland**: la tecla la administra el escritorio (KDE Plasma, GNOME 48 o
  posterior), que propone `Ctrl+Alt+M`. Se cambia desde los atajos del sistema.

Al silenciar suenan dos notas que bajan y al reactivar dos que suben, silencies desde el
PC, la tecla o el celular. Solo las oyes tú: van a tus parlantes o auriculares, no al
micrófono. Se desactiva con la casilla **Sonido al silenciar y al reactivar**.

### Versiones nuevas

El programa del PC y la app preguntan a GitHub si hay una versión nueva al abrirse y
cada hora (la app, mientras está en pantalla). No mandan ningún dato tuyo: es la misma
consulta pública que hace un navegador al ver
[Releases](https://github.com/pateshito/phonemic/releases). Si la hay, muestran un aviso:

- **PC con Windows**: **Actualizar** baja el programa, comprueba que sea el publicado
  (SHA-256) y lo instala. Al final toca **Reiniciar ahora**.
- **PC con Linux**: **Actualizar** baja el código de esa versión y lo compila en segundo
  plano (unos minutos y 2 GB de disco, que se liberan al terminar). Puedes seguir usando
  PhoneMic mientras tanto.
- **Celular**: abre la página de la versión en GitHub para bajar el `.apk`.

Nada se descarga ni se instala sin que toques el botón. **Actualizar** solo aparece en la
copia instalada; en una recién compilada está el enlace a GitHub.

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
  --headless                Sin ventana, todo en la terminal (solo Linux; también si no hay pantalla)
  --install                 Windows: instalar sin preguntar
  --no-install              Windows: abrir sin ofrecer instalar
  --uninstall               Windows: desinstalar
  --quiet                   No imprimir el estado cada segundo
  --no-adb                  No crear el túnel USB automáticamente
  --no-mdns                 No anunciarse en la red (la app no lo encuentra sola)
  --no-qr                   No mostrar el código QR al arrancar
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
| `~/.config/phonemic/settings.json` | Preferencias de la ventana (ganancia, tecla y sonido al silenciar) |
| `~/.config/phonemic/test-client/` | Identidad y confianza del cliente de prueba |

En Windows están en `%APPDATA%\PhoneMic` y el programa en
`%LOCALAPPDATA%\Programs\PhoneMic`. Los celulares emparejados también se pueden
olvidar desde la ventana.

### Por qué Windows necesita VB-CABLE

Para que aparezca un micrófono nuevo en Windows hace falta un **driver de audio
en modo kernel**, y Windows solo carga drivers firmados por Microsoft (certificado
EV pagado y aprobación de Microsoft). Eso no es viable para un proyecto así, y por
eso apps como WO Mic o VoiceMeeter usan su propio driver o uno de terceros.
[VB-CABLE](https://vb-audio.com/Cable/) es gratuito y ya está firmado: PhoneMic
le manda el audio a su lado *"CABLE Input"* y las apps lo leen del lado *"CABLE
Output"*. PhoneMic lo detecta solo, incluso si lo instalas con la ventana abierta.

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

La app dice *"No se encontró el PC en …"*. Abre el puerto **47820 TCP y UDP** en
el PC receptor, y **5353/udp** para que la app lo encuentre sola (mDNS):

```bash
sudo firewall-cmd --add-port=47820/tcp --add-port=47820/udp --add-service=mdns --permanent && sudo firewall-cmd --reload
```

Con ufw:

```bash
sudo ufw allow 47820/tcp && sudo ufw allow 47820/udp && sudo ufw allow 5353/udp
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

### En modo USB dice "No se encontró PhoneMic en el PC por USB"

Revisa en la terminal del receptor que aparezca *"celular por USB: … túnel listo"*.
Si no aparece: el cable puede ser solo de carga (prueba otro; al conectarlo, el PC
debería ofrecer abrir los archivos del celular), el celular puede estar en modo
"Solo carga" (cámbialo a *Transferencia de archivos*), o falta `adb`
(`sudo pacman -S android-tools`; el receptor también usa el de `~/Android/Sdk`).

### Tengo dos celulares conectados (uno compartiendo internet)

No hay problema: el receptor crea el túnel en todos los autorizados. El que solo
comparte internet puede quedar "sin autorizar" sin afectar nada.

### La app no encuentra el PC en la lista

El celular y el PC tienen que estar en la **misma red** (no sirve si el PC sale a
internet por el anclaje de *otro* celular). Revisa el firewall (5353/udp) o usa el
QR o la IP.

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
- **Sin telemetría** ni cuentas. La única conexión fuera de tu red es la consulta de
  [versiones nuevas](#versiones-nuevas) a GitHub, y la descarga si tocas **Actualizar**.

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
├── pc/                 receptor `phonemic`: ventana (egui), motor, salida PipeWire / VB-CABLE
│   ├── examples/       send_pc_mic: cliente de prueba que hace de celular
│   └── tests/          prueba de integración celular → PC en memoria
├── android/
│   ├── rust/           motor nativo: AAudio, puente JNI y lógica (tests en el PC)
│   └── app/            app Kotlin mínima: pantalla, servicio en primer plano, permisos
├── assets/             ícono (SVG, PNG, ICO)
├── install.sh          instalador para Linux (compila y agrega al menú)
├── build-windows.sh    compila el .exe de Windows desde Linux (mingw)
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

Para compilar el `.exe` de Windows desde Linux (necesita `mingw-w64-gcc` y
`rustup target add x86_64-pc-windows-gnu`):

```bash
./build-windows.sh
```

Queda en `dist/PhoneMic-<versión>-windows.exe`. Se puede probar con Wine.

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
| 5 | Modo USB (`adb reverse` automático) y modo Wi-Fi (mDNS, QR, emparejamiento) | ✅ Hecha |
| 6 | Ventana (egui), instaladores para Linux (`install.sh`) y Windows (`.exe` + VB-CABLE) | ✅ Hecha |
| — | Pendiente: bandeja del sistema, supresión de ruido en el PC, PKGBUILD | ⏳ |
