#!/usr/bin/env bash
# Run WinPlayer.exe under Wine on a virtual X display, optionally drive it
# with xdotool, and take screenshots. For development/CI only.
#
#   wine-run.sh <exe> <out_dir> [seconds] [-- program args...]
#   WP_ACTIONS="sleep 3; shot main; key space; sleep 2; shot playing" wine-run.sh ...
#
# Actions run inside the X session (bash, with helpers):
#   shot <name>              screenshot → <out_dir>/<name>.png
#   click <x> <y>            left click at screen coords
#   dclick <x> <y>           double click
#   rclick <x> <y>           right click
#   key <keysym...>          xdotool key
#   type <text>              xdotool type
#   drag <x1> <y1> <x2> <y2> mouse drag
#
# Notes: this sandbox's environment breaks Wine, so it runs under `env -i`.
# Free CJK fonts are copied into the prefix (DirectWrite in Wine only sees
# fonts it can enumerate); set WP_FONT to force the UI font for screenshots.
set -uo pipefail
EXE="$(readlink -f "$1")"; OUTDIR="$(readlink -f "$2")"; SECS="${3:-20}"; shift 3 || true
[ "${1:-}" = "--" ] && shift
mkdir -p "$OUTDIR"
PREFIX="${WP_WINEPREFIX:-$OUTDIR/.wineprefix}"
RES="${WP_SCREEN:-1280x800}"
ACTIONS="${WP_ACTIONS:-sleep 6; shot screen}"

if [ ! -d "$PREFIX/drive_c" ]; then
    env -i HOME="$HOME" PATH=/usr/bin:/bin WINEPREFIX="$PREFIX" WINEDEBUG=-all wineboot -i >/dev/null 2>&1
fi
mkdir -p "$PREFIX/drive_c/windows/Fonts"
for f in /usr/share/fonts/truetype/wqy/*.ttc /usr/share/fonts/opentype/ipafont-gothic/*.ttf \
         /usr/share/fonts/truetype/dejavu/DejaVuSans*.ttf /usr/share/fonts/opentype/unifont/unifont.otf; do
    [ -f "$f" ] || continue
    b="$(basename "$f")"
    if [ ! -f "$PREFIX/drive_c/windows/Fonts/$b" ]; then
        cp "$f" "$PREFIX/drive_c/windows/Fonts/"
        # Wine's DirectWrite only enumerates registry-registered fonts.
        env -i HOME="$HOME" PATH=/usr/bin:/bin WINEPREFIX="$PREFIX" WINEDEBUG=-all \
            wine reg add 'HKLM\Software\Microsoft\Windows NT\CurrentVersion\Fonts' \
            /v "${b%.*} (TrueType)" /d "$b" /f >/dev/null 2>&1
    fi
done

cat > "$OUTDIR/.actions.sh" <<EOF
shot()   { xwd -root -silent | convert xwd:- "$OUTDIR/\$1.png"; echo "shot \$1"; }
click()  { xdotool mousemove \$1 \$2 click 1; }
dclick() { xdotool mousemove \$1 \$2 click --repeat 2 --delay 60 1; }
rclick() { xdotool mousemove \$1 \$2 click 3; }
key()    { xdotool key "\$@"; }
type()   { xdotool type --delay 40 "\$*"; }
drag()   { xdotool mousemove \$1 \$2 mousedown 1 mousemove \$(( (\$1+\$3)/2 )) \$(( (\$2+\$4)/2 )) mousemove \$3 \$4 mouseup 1; }
$ACTIONS
EOF

ARGS=""
for a in "$@"; do ARGS="$ARGS '$a'"; done
env -i HOME="$HOME" PATH=/usr/bin:/bin WINEPREFIX="$PREFIX" WINEDEBUG="${WINEDEBUG:-err+all,fixme-all}" \
    WP_DATA_DIR="${WP_DATA_DIR:-}" WP_FONT="${WP_FONT:-}" LIBGL_ALWAYS_SOFTWARE=1 \
    timeout $((SECS + 60)) xvfb-run -a -s "-screen 0 ${RES}x24" bash -c "
        wine '$EXE' $ARGS > '$OUTDIR/wine.log' 2>&1 &
        source '$OUTDIR/.actions.sh'
        sleep 1
        wineserver -k 2>/dev/null; true"
echo "log: $OUTDIR/wine.log"
