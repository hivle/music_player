#!/usr/bin/env bash
# Cross-compile WinPlayer.exe (64-bit Windows) from Linux.
#   sudo apt install gcc-mingw-w64-x86-64 && rustup target add x86_64-pc-windows-gnu
#   scripts/build-win.sh      ->  target/x86_64-pc-windows-gnu/release/WinPlayer.exe
# The exe is static: it needs only DLLs that ship with Windows 10/11.
# Fails if the exe holds a build path or the repository's address.
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=scripts/release-lib.sh
. scripts/release-lib.sh
T=x86_64-pc-windows-gnu
build_release $T -p winplayer
EXE="${CARGO_TARGET_DIR:-target}/$T/release/WinPlayer.exe"
check_leaks "$EXE"
ls -la "$EXE"
