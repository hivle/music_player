#!/usr/bin/env bash
# Cargo runner for the x86_64-pc-windows-gnu target: runs a test or app .exe
# under Wine. Wine is started from a clean environment (some sandboxes export
# variables that crash it); LANG is needed for non-ASCII file names.
# WP_* and RUST_* variables are passed through.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PREFIX="${WP_WINEPREFIX:-$ROOT/target/wine-prefix}"
mkdir -p "$(dirname "$PREFIX")"
pass=()
while IFS='=' read -r k v; do
    case "$k" in WP_*|RUST_*|CARGO_MANIFEST_DIR|CARGO_PKG_*|DISPLAY|PULSE_SERVER|XDG_RUNTIME_DIR) pass+=("$k=$v") ;; esac
done < <(env)
exec env -i HOME="${HOME:-/root}" PATH=/usr/bin:/bin LANG=C.UTF-8 \
    WINEPREFIX="$PREFIX" WINEDEBUG="${WINEDEBUG:--all}" "${pass[@]}" wine "$@"
