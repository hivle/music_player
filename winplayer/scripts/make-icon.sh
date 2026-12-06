#!/usr/bin/env bash
# Regenerate win/app.ico (16, 20, 24, 32, 40, 48, 64, 256 px, 32-bit alpha)
# from win/app_icon.svg with ImageMagick. Each size is rasterised from the
# vector source by the first available renderer: rsvg-convert, ImageMagick's
# own SVG delegate, or headless Chrome; ImageMagick then packs the .ico.
#
#   winplayer/scripts/make-icon.sh
set -euo pipefail
HERE="$(cd "$(dirname "$0")/.." && pwd)"
SVG="$HERE/win/app_icon.svg"
ICO="$HERE/win/app.ico"
SIZES=(256 64 48 40 32 24 20 16)
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

command -v convert >/dev/null || { echo "ImageMagick (convert) is required" >&2; exit 1; }
CHROME="$(command -v google-chrome || command -v chromium || command -v chromium-browser || true)"

if command -v rsvg-convert >/dev/null; then
    for n in "${SIZES[@]}"; do rsvg-convert -w "$n" -h "$n" -b none "$SVG" -o "$TMP/$n.png"; done
elif convert -background none "$SVG" -resize 1x1 null: 2>/dev/null; then
    for n in "${SIZES[@]}"; do convert -background none -density 384 "$SVG" -resize "${n}x${n}" "$TMP/$n.png"; done
elif [ -n "$CHROME" ]; then
    # One page with every size side by side on a transparent background.
    html="$TMP/icons.html"; x=0; body=""
    for n in "${SIZES[@]}"; do
        body+="<img src=\"file://$SVG\" style=\"position:absolute;left:${x}px;top:0;width:${n}px;height:${n}px\">"
        x=$((x + n + 8))
    done
    echo "<html><body style=\"margin:0;background:transparent\">$body</body></html>" > "$html"
    # (TMPDIR=/tmp: Chrome's singleton socket path must stay short.)
    TMPDIR=/tmp "$CHROME" --headless --no-sandbox --disable-gpu --hide-scrollbars --force-device-scale-factor=1 \
        --user-data-dir="$TMP/profile" --default-background-color=00000000 --allow-file-access-from-files \
        --window-size="$x,256" --screenshot="$TMP/all.png" "file://$html" >/dev/null 2>&1
    x=0
    for n in "${SIZES[@]}"; do
        convert "$TMP/all.png" -crop "${n}x${n}+${x}+0" +repage "PNG32:$TMP/$n.png"
        x=$((x + n + 8))
    done
else
    echo "No SVG renderer: install librsvg (rsvg-convert), or ImageMagick with SVG support" >&2
    exit 1
fi

frames=()
for n in 16 20 24 32 40 48 64 256; do frames+=("PNG32:$TMP/$n.png"); done
convert "${frames[@]}" "$ICO"
identify "$ICO"
