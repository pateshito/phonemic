#!/usr/bin/env bash
# Compila la app Android de PhoneMic: el motor Rust para cada ABI y el APK firmado.
#
#   ./build-android.sh                 # APK de release firmado, 3 ABIs
#   ./build-android.sh --debug         # APK de depuración (más rápido de compilar)
#   ./build-android.sh --abi arm64-v8a # solo una ABI (celulares de 64 bits)
#   ./build-android.sh --install       # además, lo instala con adb
#
# Requisitos: rustup con los targets de Android, Android SDK y NDK (ver README).
set -euo pipefail
cd "$(dirname "$0")"

PROFILE=release
ABIS=(arm64-v8a armeabi-v7a x86_64)
INSTALL=0
while [[ $# -gt 0 ]]; do
    case "$1" in
        --debug) PROFILE=debug ;;
        --abi) shift; ABIS=("$1") ;;
        --install) INSTALL=1 ;;
        -h|--help) sed -n '2,9p' "$0"; exit 0 ;;
        *) echo "opción desconocida: $1" >&2; exit 2 ;;
    esac
    shift
done

MIN_API=26
SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}"
[[ -d "$SDK" ]] || { echo "No encuentro el Android SDK en $SDK (define ANDROID_HOME)" >&2; exit 1; }
NDK="${ANDROID_NDK_HOME:-}"
if [[ -z "$NDK" ]]; then
    NDK=$(ls -d "$SDK"/ndk/* 2>/dev/null | sort -V | tail -1 || true)
fi
[[ -d "$NDK" ]] || { echo "No encuentro el NDK (instálalo en $SDK/ndk o define ANDROID_NDK_HOME)" >&2; exit 1; }
TOOLS="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin"
command -v rustup >/dev/null || { echo "Falta rustup: sudo pacman -S rustup && rustup default stable" >&2; exit 1; }

echo "SDK: $SDK"
echo "NDK: $NDK"

triple_for() {
    case "$1" in
        arm64-v8a) echo aarch64-linux-android ;;
        armeabi-v7a) echo armv7-linux-androideabi ;;
        x86_64) echo x86_64-linux-android ;;
        x86) echo i686-linux-android ;;
        *) echo "ABI desconocida: $1" >&2; exit 2 ;;
    esac
}
clang_for() {
    case "$1" in
        armv7-linux-androideabi) echo "$TOOLS/armv7a-linux-androideabi$MIN_API-clang" ;;
        *) echo "$TOOLS/$1$MIN_API-clang" ;;
    esac
}

CARGO_FLAGS=(-p phonemic-android)
[[ $PROFILE == release ]] && CARGO_FLAGS+=(--release)
# Sin símbolos de depuración en la .so: de ~10 MB a ~2 MB por ABI.
export CARGO_PROFILE_RELEASE_STRIP=symbols
export ANDROID_NDK_HOME="$NDK" ANDROID_NDK="$NDK"

JNI=android/app/src/main/jniLibs
rm -rf "$JNI"
for abi in "${ABIS[@]}"; do
    t=$(triple_for "$abi")
    rustup target list --installed | grep -qx "$t" || rustup target add "$t"
    T=$(echo "$t" | tr 'a-z-' 'A-Z_')
    t_=$(echo "$t" | tr '-' '_')
    cc=$(clang_for "$t")
    export "CC_$t_=$cc" "AR_$t_=$TOOLS/llvm-ar" "CARGO_TARGET_${T}_LINKER=$cc"
    # libopus se compila con cmake: que use la toolchain del NDK.
    export "CMAKE_TOOLCHAIN_FILE_$t_=$NDK/build/cmake/android.toolchain.cmake"
    export ANDROID_ABI="$abi" ANDROID_PLATFORM="android-$MIN_API"
    echo "==> Rust para $abi ($t)"
    cargo build "${CARGO_FLAGS[@]}" --target "$t"
    mkdir -p "$JNI/$abi"
    cp "target/$t/$PROFILE/libphonemic_android.so" "$JNI/$abi/"
done
unset ANDROID_ABI ANDROID_PLATFORM

cd android
echo "sdk.dir=$SDK" > local.properties

if [[ $PROFILE == release && ! -f keystore.properties ]]; then
    # Clave de firma propia, creada una sola vez. Guárdala: sin ella no se puede
    # actualizar la app instalada (habría que desinstalarla primero).
    echo "==> Creando la clave de firma (android/phonemic-release.jks)"
    PASS=$(head -c 24 /dev/urandom | base64 | tr -d '/+=')
    keytool -genkeypair -keystore phonemic-release.jks -alias phonemic \
        -keyalg RSA -keysize 3072 -validity 10000 \
        -storepass "$PASS" -keypass "$PASS" -dname "CN=PhoneMic" >/dev/null
    umask 077
    cat > keystore.properties <<PROPS
storeFile=phonemic-release.jks
storePassword=$PASS
keyAlias=phonemic
keyPassword=$PASS
PROPS
fi

if [[ $PROFILE == release ]]; then
    ./gradlew --console=plain -q assembleRelease
    APK=app/build/outputs/apk/release/app-release.apk
else
    ./gradlew --console=plain -q assembleDebug
    APK=app/build/outputs/apk/debug/app-debug.apk
fi
cd ..
mkdir -p dist
OUT="dist/phonemic-$PROFILE.apk"
cp "android/$APK" "$OUT"
echo "==> APK: $OUT ($(du -h "$OUT" | cut -f1))"

if [[ $INSTALL == 1 ]]; then
    ADB="$SDK/platform-tools/adb"
    "$ADB" install -r "$OUT"
fi
