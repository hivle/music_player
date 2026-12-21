#!/usr/bin/env bash
# Format check, lints and unit tests for the Rust workspace.
#   scripts/test.sh          Linux: fmt + clippy + tests
#   scripts/test.sh --win    also lint for Windows and run the portable tests under Wine
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
if [ "${1:-}" = "--win" ]; then
    T=x86_64-pc-windows-gnu
    cargo clippy --workspace --all-targets --target $T -- -D warnings
    # wp-ui's widget tests run here only; those that render need a display
    # (they say SKIPPED without one: run under Xvfb to include them).
    cargo test --target $T -p wp-core -p wp-audio -p wp-ui
fi
