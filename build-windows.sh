#!/usr/bin/env bash
# Compila PhoneMic para Windows desde Linux y deja el .exe en dist/.
#
# Requisitos: mingw-w64-gcc (sudo pacman -S mingw-w64-gcc) y
#             rustup target add x86_64-pc-windows-gnu
set -euo pipefail
cd "$(dirname "$0")"
TARGET=x86_64-pc-windows-gnu
command -v x86_64-w64-mingw32-gcc >/dev/null || { echo "Falta mingw-w64-gcc" >&2; exit 1; }
rustup target list --installed 2>/dev/null | grep -qx "$TARGET" || rustup target add "$TARGET"
cargo build --release --locked --target "$TARGET" -p phonemic
VERSION=$(cargo pkgid -p phonemic | sed 's/.*[#@]//')
mkdir -p dist
OUT="dist/PhoneMic-$VERSION-windows.exe"
cp "target/$TARGET/release/phonemic.exe" "$OUT"
x86_64-w64-mingw32-strip "$OUT"
echo "==> $OUT ($(du -h "$OUT" | cut -f1))"
