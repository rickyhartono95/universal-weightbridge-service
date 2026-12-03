#!/usr/bin/env bash
# Cross-compile .exe Windows dari Linux.
#
# Prasyarat (sekali saja):
#   rustup target add x86_64-pc-windows-gnu
#   sudo apt install mingw-w64
#
# Hasil: dist/WeightbridgeBridge.exe (beserta README dan contoh konfigurasi)
set -euo pipefail

cd "$(dirname "$0")"

TARGET=x86_64-pc-windows-gnu
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc
export CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++

echo "== uji inti =="
cargo test -p weighbridge-core

echo "== bangun .exe ($TARGET) =="
cargo build --release --target "$TARGET" -p weightbridge-bridge-app

mkdir -p dist
cp "target/$TARGET/release/WeightbridgeBridge.exe" dist/
cp README.md dist/
cp config.example.json dist/
cp test-client.html dist/

echo "== selesai =="
ls -l dist/
