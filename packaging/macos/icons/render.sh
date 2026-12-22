#!/usr/bin/env bash
# Renders the committed pictures of the Mac app:
#   packaging/macos/WinPlayer.icns       from crates/winplayer/res/app.svg, with
#                                        the empty margin Mac icons have
#   crates/winplayer/res/tray-mac.png    from tray.svg (the menu-bar image)
# Run it after an SVG changes (needs rsvg-convert, apt install librsvg2-bin,
# and python3).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
res="$here/../../../crates/winplayer/res"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT

rsvg-convert -w 36 -h 36 -o "$res/tray-mac.png" "$here/tray.svg"

# The picture takes 824 of 1024 pixels, as in Apple's template.
sed 's/viewBox="0 0 18 18"/viewBox="-2.18 -2.18 22.36 22.36"/' "$res/app.svg" >"$work/icon.svg"
grep -q 'viewBox="-2.18' "$work/icon.svg" || { echo "render: app.svg has another viewBox now" >&2; exit 1; }
for size in 32 64 128 256 512 1024; do
    rsvg-convert -w $size -h $size -o "$work/$size.png" "$work/icon.svg"
done
python3 - "$work" "$here/../WinPlayer.icns" <<'PY'
import struct, sys
work, out = sys.argv[1:]
# Type and size in pixels: plain sizes first, then the @2x ones. (Plain 16
# and 32 have types whose PNGs some systems draw wrongly; the @2x ones do.)
KINDS = [("ic07", 128), ("ic08", 256), ("ic09", 512), ("ic11", 32),
         ("ic12", 64), ("ic13", 256), ("ic14", 512), ("ic10", 1024)]
body = b""
for kind, size in KINDS:
    with open(f"{work}/{size}.png", "rb") as f:
        png = f.read()
    body += kind.encode() + struct.pack(">I", len(png) + 8) + png
with open(out, "wb") as f:
    f.write(b"icns" + struct.pack(">I", len(body) + 8) + body)
PY
