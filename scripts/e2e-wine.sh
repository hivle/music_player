#!/usr/bin/env bash
# End-to-end smoke test of WinPlayer.exe under Wine. Builds the exe, makes a
# tiny music folder of invented tones and starts its own X server (Xvfb),
# sound server (PulseAudio with a null sink) and Wine server. Then:
#   1. starts the app with a file on its command line: the file plays and the
#      library folder named in settings.ini is scanned;
#   2. starts it again with another file: the second instance hands the file
#      to the first and exits, and that file plays;
#   3. closes it (WM_CLOSE, as the close button does) and checks what it saved;
#   4. starts and closes it once more: the session must come back unchanged.
# The app is driven through its command line and second-instance forwarding
# only (no xdotool, no clicks), so nothing in the window itself is exercised.
#   scripts/e2e-wine.sh      exit 0 = passed, 1 = a check failed, 2 = tool missing
#   WP_E2E_KEEP=1            keep the work folder (always kept after a failure)
#   WP_E2E_PREFIX=dir        the Wine prefix to use (made on the first run, about
#                            1.3 GB, then reused; default: <target>/e2e-wine-prefix).
#                            It must not be shared with anything else that runs.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
T=x86_64-pc-windows-gnu
for tool in cargo wine wineserver Xvfb pulseaudio pactl python3 timeout; do
    command -v "$tool" >/dev/null || { echo "e2e: '$tool' is not installed" >&2; exit 2; }
done

echo "e2e: building WinPlayer.exe"
cargo build --release --target $T -p winplayer
EXE="${CARGO_TARGET_DIR:-$ROOT/target}/$T/release/WinPlayer.exe"

PREFIX="${WP_E2E_PREFIX:-${CARGO_TARGET_DIR:-$ROOT/target}/e2e-wine-prefix}"
W="$(mktemp -d "${TMPDIR:-/tmp}/wp-e2e.XXXXXX")"
DATA="$W/data"; ALBUM="$W/music/Invented Album"
APP=""; XVFB=""; PULSE=""; SOCK=""
wine_env() { env -i HOME="${HOME:-/root}" PATH=/usr/bin:/bin WINEPREFIX="$PREFIX" "$@"; }
cleanup() {
    code=$?
    set +e
    # Only what this script started: the app, its private Wine server,
    # its X server and its sound server.
    [ -n "$APP" ] && kill "$APP" 2>/dev/null
    [ -d "$PREFIX" ] && wine_env wineserver -k 2>/dev/null
    [ -n "$XVFB" ] && kill "$XVFB" 2>/dev/null
    [ -n "$PULSE" ] && kill "$PULSE" 2>/dev/null
    [ -n "$SOCK" ] && rm -rf "$SOCK"
    if [ $code -eq 0 ] && [ -z "${WP_E2E_KEEP:-}" ]; then rm -rf "$W"; else echo "e2e: work folder kept: $W" >&2; fi
    exit $code
}
trap cleanup EXIT
fail() {
    echo "e2e: FAILED: $*" >&2
    [ ! -s "$W/app.log" ] || { echo "e2e: last lines of $W/app.log:" >&2; tail -n 5 "$W/app.log" >&2; }
    exit 1
}
# wait_for SECONDS "what" COMMAND...: polls until the command succeeds
# (and fails at once if the app dies meanwhile).
wait_for() {
    local n=$(($1 * 4)) what=$2; shift 2
    until "$@" >/dev/null 2>&1; do
        n=$((n - 1)); [ $n -gt 0 ] || fail "timed out waiting for: $what"
        [ -z "$APP" ] || kill -0 "$APP" 2>/dev/null || fail "the app exited while waiting for: $what"
        sleep 0.25
    done
}
winpath() { printf 'Z:%s' "${1//\//\\}"; }
mkdir -p "$DATA" "$ALBUM" "$W/run"; chmod 700 "$W/run"
# A Unix socket path must be short, whatever TMPDIR is.
SOCK="$(mktemp -d /tmp/wp-e2e-sock.XXXXXX)"
has() { grep -qF -- "$2" "$1" 2>/dev/null; }

# Three 3-second tones, one with a non-ASCII name.
python3 - "$ALBUM" <<'EOF'
import math, struct, sys, wave
for name, hz in [("01 First Tone", 440), ("02 Second Tone", 660), ("03 第三音", 880)]:
    with wave.open(f"{sys.argv[1]}/{name}.wav", "wb") as w:
        w.setnchannels(2); w.setsampwidth(2); w.setframerate(44100)
        w.writeframes(b"".join(
            struct.pack("<hh", *(int(4000 * math.sin(i * hz * math.tau / 44100)),) * 2)
            for i in range(44100 * 3)))
EOF
FIRST="$(winpath "$ALBUM/01 First Tone.wav")"; SECOND="$(winpath "$ALBUM/02 Second Tone.wav")"
# settings.ini escapes backslashes.
FOLDERS="library.folders=$(winpath "$W/music" | sed 's/\\/\\\\/g')"
printf 'general.close_to_tray=0\n%s\n' "$FOLDERS" >"$DATA/settings.ini"

echo "e2e: starting Xvfb, PulseAudio and Wine (work folder $W)"
D=90; while [ -e "/tmp/.X11-unix/X$D" ]; do D=$((D + 1)); [ $D -lt 200 ] || fail "no free X display"; done
Xvfb ":$D" -ac -nolisten tcp -screen 0 1280x800x24 >"$W/xvfb.log" 2>&1 & XVFB=$!
XDG_RUNTIME_DIR="$W/run" pulseaudio -n --daemonize=no --exit-idle-time=-1 --load=module-null-sink \
    --load="module-native-protocol-unix socket=$SOCK/pulse auth-anonymous=1" >"$W/pulse.log" 2>&1 & PULSE=$!
export WP_WINEPREFIX="$PREFIX" PULSE_SERVER="unix:$SOCK/pulse" XDG_RUNTIME_DIR="$W/run"
export WP_DATA_DIR; WP_DATA_DIR="$(winpath "$DATA")"
wait_for 20 "the X server" test -e "/tmp/.X11-unix/X$D"
wait_for 20 "the sound server" pactl info
# The prefix is made without a display, so Wine shows no first-run dialogs;
# its server is then stopped, so the app's gets one with the display.
if [ ! -e "$PREFIX/system.reg" ]; then
    mkdir -p "$(dirname "$PREFIX")"
    timeout 300 scripts/wine-runner.sh wineboot -i >"$W/wineboot.log" 2>&1 || fail "wineboot: $(tail -n 2 "$W/wineboot.log")"
fi
wine_env wineserver -k 2>/dev/null || true
export DISPLAY=":$D"

start_app() { scripts/wine-runner.sh "$EXE" "$@" >>"$W/app.log" 2>&1 & APP=$!; }
close_app() {
    local pid=$APP; APP=""
    timeout 60 scripts/wine-runner.sh taskkill /IM WinPlayer.exe >>"$W/app.log" 2>&1 || fail "taskkill could not reach the app"
    wait_for 30 "the app to exit after WM_CLOSE" bash -c "! kill -0 $pid"
    wait "$pid" || fail "the app exited with code $?"
}
# A stream that is running (a paused one is corked or absent).
playing() { pactl list sink-inputs | grep -q 'Corked: no'; }
newest_in_history() { [[ "$(grep -v '^#' "$DATA/history.m3u8" | head -n 1)" == *"$1"* ]]; }

echo "e2e: 1. launch with a file"
start_app "$FIRST"
wait_for 40 "the library scan (library.rs.idx)" test -s "$DATA/library.rs.idx"
wait_for 40 "audio reaching the sound server" playing
wait_for 40 "the first track in history.m3u8" has "$DATA/history.m3u8" "01 First Tone.wav"
kill -0 "$APP" 2>/dev/null || fail "the app is gone after starting to play"

echo "e2e: 2. second instance forwards a file"
timeout 60 scripts/wine-runner.sh "$EXE" "$SECOND" >>"$W/app.log" 2>&1 || fail "the second instance exited with code $? (or hung)"
wait_for 40 "the forwarded track on top of history.m3u8" newest_in_history "02 Second Tone.wav"
sleep 1 # let it play a little

echo "e2e: 3. close and check the data files"
close_app
for f in settings.ini history.m3u8 queue.m3u8 library.rs.idx; do
    [ -s "$DATA/$f" ] || fail "$f is missing or empty"
done
has "$DATA/settings.ini" "$FOLDERS" || fail "settings.ini lost library.folders"
has "$DATA/settings.ini" "session.index=0" || fail "settings.ini has no session.index=0"
has "$DATA/settings.ini" "window.main.x=" || fail "settings.ini has no window placement"
has "$DATA/queue.m3u8" "02 Second Tone.wav" || fail "queue.m3u8 does not hold the playing track"
has "$DATA/history.m3u8" "01 First Tone.wav" || fail "history.m3u8 lost the first track"
newest_in_history "02 Second Tone.wav" || fail "history.m3u8 is not most-recent-first"
for name in "01 First Tone.wav" "02 Second Tone.wav" "03 第三音.wav"; do
    grep -aqF "$name" "$DATA/library.rs.idx" || fail "library.rs.idx does not list $name"
done
has "$DATA/settings.ini" "session.position=" || fail "settings.ini has no session position"

echo "e2e: 4. relaunch: the session resumes"
cp "$DATA/queue.m3u8" "$W/queue.before"; cp "$DATA/history.m3u8" "$W/history.before"
grep '^session\.' "$DATA/settings.ini" >"$W/session.before"
start_app
sleep 4 # resumes paused: nothing may play, nothing may be recorded
kill -0 "$APP" 2>/dev/null || fail "the app did not stay up after the relaunch"
playing && fail "the resumed session started playing by itself"
close_app
cmp -s "$DATA/queue.m3u8" "$W/queue.before" || fail "queue.m3u8 changed across a relaunch"
cmp -s "$DATA/history.m3u8" "$W/history.before" || fail "history.m3u8 changed across a relaunch"
grep '^session\.' "$DATA/settings.ini" | cmp -s - "$W/session.before" || fail "the session keys changed across a relaunch"
test -s "$DATA/library.rs.idx" || fail "library.rs.idx is gone after the relaunch"
echo "e2e: PASSED"
