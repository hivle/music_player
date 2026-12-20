#!/usr/bin/env bash
# Cross-compile WinPlayer.exe (64-bit Windows) from Linux.
#   sudo apt install gcc-mingw-w64-x86-64 && rustup target add x86_64-pc-windows-gnu
#   scripts/build-win.sh      ->  target/x86_64-pc-windows-gnu/release/WinPlayer.exe
# The exe is static: it needs only DLLs that ship with Windows 10/11.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release --target x86_64-pc-windows-gnu -p winplayer
ls -la "${CARGO_TARGET_DIR:-target}/x86_64-pc-windows-gnu/release/WinPlayer.exe"
