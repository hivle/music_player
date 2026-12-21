#!/usr/bin/env bash
# Renders the committed PNG icons from crates/winplayer/res/app.svg.
# Run it after the SVG changes (needs rsvg-convert: apt install librsvg2-bin).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
for size in 16 22 24 32 48 64 128 256 512; do
    rsvg-convert -w $size -h $size -o "$here/$size.png" "$here/../../../crates/winplayer/res/app.svg"
done
