#!/usr/bin/env bash
# Instala PhoneMic en Linux: compila el receptor y lo deja en el menú de aplicaciones.
#
#   ./install.sh               # instala o actualiza (solo para tu usuario, en ~/.local)
#   ./install.sh --uninstall   # lo quita (los celulares emparejados se conservan)
#   ./install.sh --yes         # responde "sí" a todo (sin preguntas)
#   ./install.sh --update      # lo usa el botón "Actualizar": no pregunta ni cierra PhoneMic
#
# Si falta algo (Rust, PipeWire para compilar, clang…), lo instala con el gestor de
# paquetes de tu distribución (Arch/CachyOS/Manjaro, Debian/Ubuntu/Mint, Fedora, openSUSE),
# pidiendo tu contraseña con sudo. Se puede correr desde una copia del repositorio o
# suelto: en ese caso baja el código de GitHub.
set -euo pipefail

REPO_URL="https://github.com/pateshito/phonemic.git"
BIN_DIR="$HOME/.local/bin"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
APP_DIR="$DATA_DIR/applications"
ICON_DIR="$DATA_DIR/icons/hicolor"
AUTOSTART="${XDG_CONFIG_HOME:-$HOME/.config}/autostart/phonemic.desktop"

YES=0
UNINSTALL=0
UPDATE=0
for a in "$@"; do
    case "$a" in
        --uninstall) UNINSTALL=1 ;;
        -y|--yes) YES=1 ;;
        --update) UPDATE=1 ;;
        -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
        *) echo "opción desconocida: $a" >&2; exit 2 ;;
    esac
done

bold=$'\e[1m'; green=$'\e[32m'; yellow=$'\e[33m'; red=$'\e[31m'; reset=$'\e[0m'
step() { echo; echo "${bold}==> $*${reset}"; }
ok()   { echo "${green}✔${reset} $*"; }
warn() { echo "${yellow}!${reset} $*"; }
die()  { echo "${red}✖ $*${reset}" >&2; exit 1; }
ask() { # ask "pregunta" [s|n por defecto]
    local def="${2:-s}" ans
    [[ $UPDATE == 1 ]] && return 1 # sin nadie que responda (ni que escriba la contraseña)
    if [[ $YES == 1 ]]; then [[ $def == s ]]; return; fi
    if [[ $def == s ]]; then read -r -p "$1 [S/n] " ans || true; [[ -z $ans || $ans =~ ^[sSyY] ]]
    else read -r -p "$1 [s/N] " ans || true; [[ $ans =~ ^[sSyY] ]]; fi
}
refresh_menus() {
    command -v update-desktop-database >/dev/null && update-desktop-database -q "$APP_DIR" 2>/dev/null || true
    command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$ICON_DIR" 2>/dev/null || true
    command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 >/dev/null 2>&1 || true
    command -v kbuildsycoca5 >/dev/null && kbuildsycoca5 >/dev/null 2>&1 || true
}

# ---------------------------------------------------------------- desinstalar
if [[ $UNINSTALL == 1 ]]; then
    step "Desinstalando PhoneMic"
    pkill -x phonemic 2>/dev/null && sleep 1 || true
    rm -f "$BIN_DIR/phonemic" "$APP_DIR/phonemic.desktop" "$AUTOSTART" \
          "$ICON_DIR/scalable/apps/phonemic.svg" "$ICON_DIR/256x256/apps/phonemic.png"
    refresh_menus
    ok "Listo. Tus celulares emparejados siguen en ~/.config/phonemic (bórrala si no los quieres)."
    exit 0
fi

[[ $EUID == 0 ]] && die "No lo corras con sudo: se instala para tu usuario y pide sudo solo si hace falta."
[[ $(uname -s) == Linux ]] || die "Este instalador es para Linux. En Windows usa PhoneMic-*-windows.exe."

# ---------------------------------------------------------------- código fuente
SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [[ ! -f "$SRC/pc/Cargo.toml" ]]; then
    SRC="${XDG_CACHE_HOME:-$HOME/.cache}/phonemic-src"
    command -v git >/dev/null || die "Falta git para bajar el código (instálalo y vuelve a correr esto)."
    step "Bajando el código de PhoneMic"
    if [[ -d "$SRC/.git" ]]; then git -C "$SRC" pull --ff-only; else git clone --depth 1 "$REPO_URL" "$SRC"; fi
fi

# ---------------------------------------------------------------- dependencias
step "Revisando lo necesario para compilar"
. /etc/os-release 2>/dev/null || true
family=""
case " ${ID:-} ${ID_LIKE:-} " in
    *" arch "*|*" cachyos "*|*" manjaro "*|*" endeavouros "*) family=arch ;;
    *" debian "*|*" ubuntu "*) family=debian ;;
    *" fedora "*|*" rhel "*) family=fedora ;;
    *" suse "*|*" opensuse "*|*opensuse*) family=suse ;;
esac

missing=()
command -v cc >/dev/null || missing+=(compilador-C)
command -v clang >/dev/null || missing+=(clang)
command -v pkg-config >/dev/null || command -v pkgconf >/dev/null || missing+=(pkg-config)
command -v cmake >/dev/null || missing+=(cmake)
if command -v pkg-config >/dev/null && ! pkg-config --exists libpipewire-0.3 2>/dev/null; then
    missing+=(pipewire-dev)
fi

if (( ${#missing[@]} )); then
    warn "Falta: ${missing[*]}"
    case $family in
        arch)   cmd=(sudo pacman -S --needed --noconfirm base-devel clang pkgconf cmake pipewire) ;;
        debian) cmd=(sudo apt-get install -y build-essential clang libclang-dev pkg-config cmake libpipewire-0.3-dev libspa-0.2-dev) ;;
        fedora) cmd=(sudo dnf install -y gcc clang clang-devel pkgconf-pkg-config cmake pipewire-devel) ;;
        suse)   cmd=(sudo zypper install -y gcc clang clang-devel pkg-config cmake pipewire-devel) ;;
        *) die "No reconozco tu distribución (${ID:-?}). Instala a mano: compilador C, clang, pkg-config, cmake y los headers de PipeWire (libpipewire-0.3)." ;;
    esac
    [[ $family == debian ]] && echo "  (primero: sudo apt-get update)"
    echo "  ${cmd[*]}"
    ask "¿Lo instalo ahora?" || die "Sin eso no se puede compilar."
    [[ $family == debian ]] && sudo apt-get update
    "${cmd[@]}"
fi
ok "Herramientas de compilación"

if ! command -v cargo >/dev/null; then
    [[ -x "$HOME/.cargo/bin/cargo" ]] && export PATH="$HOME/.cargo/bin:$PATH"
fi
if ! command -v cargo >/dev/null; then
    warn "Falta Rust."
    ask "¿Instalo Rust con rustup (https://rustup.rs, solo para tu usuario)?" || die "Sin Rust no se puede compilar."
    command -v curl >/dev/null || die "Falta curl para bajar rustup."
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
    export PATH="$HOME/.cargo/bin:$PATH"
fi
# El proyecto usa Rust 2024 (1.85 o más nuevo).
rust_minor=$(rustc --version | sed -E 's/rustc 1\.([0-9]+).*/\1/')
if (( rust_minor < 85 )); then
    if command -v rustup >/dev/null; then rustup update stable
    else die "Tu Rust es muy viejo ($(rustc --version)); hace falta 1.85 o más nuevo."; fi
fi
ok "$(rustc --version)"

# ---------------------------------------------------------------- compilar
# En una carpeta propia, para borrarla después (más de 1 GB) sin tocar lo que haya
# compilado en target/ quien programe. Si algo falla se conserva: al reintentar, sigue.
BUILD="$SRC/target/install"
step "Compilando PhoneMic (tarda unos minutos)"
cargo build --release --locked -p phonemic --manifest-path "$SRC/Cargo.toml" --target-dir "$BUILD"
BIN="$BUILD/release/phonemic"
[[ -x "$BIN" ]] || die "No se generó $BIN"

# ---------------------------------------------------------------- instalar
step "Instalando en tu usuario"
[[ $UPDATE == 0 ]] && pkill -x phonemic 2>/dev/null && { warn "Cerré el PhoneMic que estaba abierto."; sleep 1; } || true
install -Dm755 "$BIN" "$BIN_DIR/phonemic"
install -Dm644 "$SRC/assets/phonemic.svg" "$ICON_DIR/scalable/apps/phonemic.svg"
install -Dm644 "$SRC/assets/phonemic-256.png" "$ICON_DIR/256x256/apps/phonemic.png"
mkdir -p "$APP_DIR"
cat > "$APP_DIR/phonemic.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=PhoneMic
GenericName=Micrófono del celular
Comment=Usa el micrófono de tu celular Android como micrófono del PC
Exec=$BIN_DIR/phonemic
Icon=phonemic
Terminal=false
Categories=AudioVideo;Audio;
Keywords=micrófono;microphone;mic;android;celular;teléfono;phone;
StartupWMClass=phonemic
StartupNotify=true
EOF
refresh_menus
ok "PhoneMic está en el menú de aplicaciones (y como 'phonemic' en la terminal)"
[[ ":$PATH:" == *":$BIN_DIR:"* ]] || warn "$BIN_DIR no está en tu PATH: desde la terminal usa $BIN_DIR/phonemic"

freed=$(du -sh "$BUILD" | cut -f1)
rm -rf "$BUILD"
ok "Borré los archivos temporales de la compilación ($freed)"
# Hasta la 0.5.0 este instalador compilaba en target/release y lo dejaba ahí.
if [[ -d "$SRC/target/release" ]]; then
    old=$(du -sh "$SRC/target" | cut -f1)
    if [[ $YES == 0 ]] && ask "Quedan $old de compilaciones anteriores en $SRC/target. ¿Los borro?"; then
        rm -rf "$SRC/target"
        ok "Borrados"
    else
        warn "Quedan $old en $SRC/target; puedes borrar esa carpeta cuando quieras."
    fi
fi

if [[ $UPDATE == 1 ]]; then ok "Actualizado"; exit 0; fi

# ---------------------------------------------------------------- extras
step "Opcional"
if ! command -v adb >/dev/null && [[ ! -x "$HOME/Android/Sdk/platform-tools/adb" ]]; then
    warn "No tienes adb: sin él solo funciona por Wi-Fi (por cable USB hace falta)."
    case $family in
        arch) adb_cmd=(sudo pacman -S --needed --noconfirm android-tools) ;;
        debian) adb_cmd=(sudo apt-get install -y adb) ;;
        fedora) adb_cmd=(sudo dnf install -y android-tools) ;;
        suse) adb_cmd=(sudo zypper install -y android-tools) ;;
        *) adb_cmd=() ;;
    esac
    if (( ${#adb_cmd[@]} )) && ask "¿Instalo adb para usar el celular por cable?"; then "${adb_cmd[@]}"; fi
else
    ok "adb instalado: el modo USB funciona solo"
fi

if command -v ufw >/dev/null && sudo -n true 2>/dev/null && sudo ufw status 2>/dev/null | grep -q "Status: active"; then
    fw=ufw
elif command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
    fw=firewalld
elif command -v ufw >/dev/null && systemctl is-active -q ufw 2>/dev/null; then
    fw=ufw
else
    fw=""
fi
if [[ -n $fw ]]; then
    warn "Tienes firewall ($fw): para Wi-Fi hay que abrir 47820 TCP/UDP y 5353/udp (mDNS)."
    if ask "¿Los abro ahora?"; then
        if [[ $fw == ufw ]]; then
            sudo ufw allow 47820/tcp && sudo ufw allow 47820/udp && sudo ufw allow 5353/udp
        else
            sudo firewall-cmd --add-port=47820/tcp --add-port=47820/udp --add-service=mdns --permanent && sudo firewall-cmd --reload
        fi
        ok "Puertos abiertos"
    fi
fi

if ask "¿Abrir PhoneMic solo al iniciar sesión?" n; then
    mkdir -p "$(dirname "$AUTOSTART")"
    cp "$APP_DIR/phonemic.desktop" "$AUTOSTART"
    ok "Se abrirá al iniciar sesión"
else
    rm -f "$AUTOSTART"
fi

echo
echo "${bold}${green}Listo.${reset} Abre ${bold}PhoneMic${reset} desde el menú de aplicaciones."
echo "En Discord, OBS, etc. elige ${bold}PhoneMic${reset} como micrófono."
echo "Para desinstalar: $0 --uninstall"
