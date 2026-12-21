#!/usr/bin/env bash
# End-to-end smoke test of the native Linux WinPlayer: the four scenarios of
# e2e-wine.sh. Builds the app, makes a tiny music folder of invented tones and
# starts its own X server (Xvfb), sound server (PulseAudio with a null sink)
# and D-Bus session bus. Then:
#   1. starts the app with a file on its command line: the file plays and the
#      library folder named in settings.ini is scanned;
#   2. starts it again with another file: the second instance hands the file
#      to the first and exits, and that file plays;
#   3. closes its window (WM_DELETE_WINDOW, as a window manager's close button
#      does) and checks what it saved;
#   4. starts and closes it once more: the session must come back unchanged.
# Nothing in the window itself is exercised.
#   scripts/e2e-linux.sh     exit 0 = passed, 1 = a check failed, 2 = tool missing
#   WP_E2E_KEEP=1            keep the work folder (always kept after a failure)
#   WP_E2E_BIN=file          test this program instead of building one
# Debian/Ubuntu: apt install xvfb pulseaudio pulseaudio-utils libasound2-plugins
#                            dbus python3 libx11-6
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [ -z "${WP_E2E_WORK:-}" ]; then
    for tool in Xvfb pulseaudio pactl python3 timeout dbus-run-session; do
        command -v "$tool" >/dev/null || { echo "e2e: '$tool' is not installed" >&2; exit 2; }
    done
    compgen -G '/usr/lib*/alsa-lib/libasound_module_pcm_pulse.so' >/dev/null ||
        compgen -G '/usr/lib/*/alsa-lib/libasound_module_pcm_pulse.so' >/dev/null ||
        { echo "e2e: the ALSA plugin for PulseAudio is not installed (libasound2-plugins)" >&2; exit 2; }
    if [ -z "${WP_E2E_BIN:-}" ]; then
        echo "e2e: building WinPlayer"
        cargo build --release -p winplayer --bin WinPlayer
        WP_E2E_BIN="${CARGO_TARGET_DIR:-$ROOT/target}/release/WinPlayer"
    fi
    WP_E2E_BIN="$(realpath -- "$WP_E2E_BIN")"
    [ -x "$WP_E2E_BIN" ] || { echo "e2e: $WP_E2E_BIN is not a program" >&2; exit 2; }
    WP_E2E_WORK="$(mktemp -d "${TMPDIR:-/tmp}/wp-e2e.XXXXXX")"
    # A bus of our own that starts no services of this machine.
    cat >"$WP_E2E_WORK/bus.conf" <<'CONF'
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
CONF
    export WP_E2E_BIN WP_E2E_WORK
    exec dbus-run-session --config-file="$WP_E2E_WORK/bus.conf" -- "$ROOT/scripts/e2e-linux.sh"
fi

BIN="$WP_E2E_BIN"; W="$WP_E2E_WORK"
unset WP_E2E_BIN WP_E2E_WORK
DATA="$W/data"; ALBUM="$W/music/Invented Album"
APP=""; CLOSING=""; XVFB=""; PULSE=""; SOCK=""
cleanup() {
    code=$?
    set +e
    # Only what this script started: the app, its X server, its sound server.
    # (-9: one that hangs must go too.)
    for pid in $APP $CLOSING; do kill -9 "$pid"; done 2>/dev/null
    [ -n "$PULSE" ] && kill "$PULSE" 2>/dev/null
    [ -n "$XVFB" ] && kill "$XVFB" 2>/dev/null
    wait 2>/dev/null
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
    local n=$(($1 * 4)) what=$2 secs=$1 code; shift 2
    until "$@" >/dev/null 2>&1; do
        n=$((n - 1)); [ $n -gt 0 ] || fail "timed out after $secs s waiting for: $what"
        if [ -n "$APP" ] && ! kill -0 "$APP" 2>/dev/null; then
            code=0; wait "$APP" || code=$?; APP=""
            fail "the app exited (code $code) while waiting for: $what"
        fi
        sleep 0.25
    done
}
has() { grep -qF -- "$2" "$1" 2>/dev/null; }
must_have() { has "$1" "$2" || fail "${1##*/} $3: no \"$2\" in it (see $1)"; }

mkdir -p "$DATA" "$ALBUM" "$W/home"
# Unix socket paths must be short, whatever TMPDIR is.
SOCK="$(mktemp -d /tmp/wp-e2e-sock.XXXXXX)"

# Three 3-second tones, one with a non-ASCII name.
python3 - "$ALBUM" <<'PY'
import math, struct, sys, wave
for name, hz in [("01 First Tone", 440), ("02 Second Tone", 660), ("03 第三音", 880)]:
    with wave.open(f"{sys.argv[1]}/{name}.wav", "wb") as w:
        w.setnchannels(2); w.setsampwidth(2); w.setframerate(44100)
        w.writeframes(b"".join(
            struct.pack("<hh", *(int(4000 * math.sin(i * hz * math.tau / 44100)),) * 2)
            for i in range(44100 * 3)))
PY
FIRST="$ALBUM/01 First Tone.wav"; SECOND="$ALBUM/02 Second Tone.wav"
FOLDERS="library.folders=$W/music"
printf 'general.close_to_tray=0\n%s\n' "$FOLDERS" >"$DATA/settings.ini"

# x11.py find PID    exit 0 if the process has a normal window on screen
# x11.py close PID   asks those windows to close, as a window manager would
# (plain Xlib through ctypes: no window manager runs here, so the app's
# windows are children of the root window)
cat >"$W/x11.py" <<'PY'
import ctypes as C, sys
X = C.CDLL("libX11.so.6")
ulong, P = C.c_ulong, C.c_void_p
class Attr(C.Structure):  # XWindowAttributes
    _fields_ = [("x", C.c_int), ("y", C.c_int), ("w", C.c_int), ("h", C.c_int), ("bw", C.c_int),
                ("depth", C.c_int), ("visual", P), ("root", ulong), ("cls", C.c_int),
                ("bit_gravity", C.c_int), ("win_gravity", C.c_int), ("backing", C.c_int),
                ("planes", ulong), ("pixel", ulong), ("save_under", C.c_int), ("colormap", ulong),
                ("map_installed", C.c_int), ("map_state", C.c_int), ("all_events", C.c_long),
                ("your_events", C.c_long), ("no_propagate", C.c_long),
                ("override_redirect", C.c_int), ("screen", P)]
class Message(C.Structure):  # XClientMessageEvent
    _fields_ = [("type", C.c_int), ("serial", ulong), ("send_event", C.c_int), ("display", P),
                ("window", ulong), ("message_type", ulong), ("format", C.c_int), ("data", C.c_long * 5)]
class Event(C.Union):
    _fields_ = [("message", Message), ("pad", C.c_long * 24)]
X.XOpenDisplay.restype = P
X.XInternAtom.argtypes, X.XInternAtom.restype = [P, C.c_char_p, C.c_int], ulong
X.XDefaultRootWindow.argtypes, X.XDefaultRootWindow.restype = [P], ulong
X.XQueryTree.argtypes = [P, ulong] + [P] * 4
X.XGetWindowAttributes.argtypes = [P, ulong, P]
X.XGetWindowProperty.argtypes = [P, ulong, ulong, C.c_long, C.c_long, C.c_int, ulong] + [P] * 5
X.XSendEvent.argtypes = [P, ulong, C.c_int, C.c_long, P]
X.XSync.argtypes = [P, C.c_int]
IGNORE = C.CFUNCTYPE(C.c_int, P, P)(lambda d, e: 0)  # a window may vanish meanwhile
X.XSetErrorHandler(IGNORE)
d = X.XOpenDisplay(None)
if not d:
    sys.exit("x11.py: cannot open the display")
atom = lambda name: X.XInternAtom(d, name, 0)

def longs(win, name):
    kind, fmt, n, left, data = ulong(), C.c_int(), ulong(), ulong(), C.POINTER(ulong)()
    X.XGetWindowProperty(d, win, atom(name), 0, 64, 0, 0, C.byref(kind), C.byref(fmt),
                         C.byref(n), C.byref(left), C.byref(data))
    return [data[i] for i in range(n.value)] if data and fmt.value == 32 else []

def windows(pid):
    r, parent, kids, n = ulong(), ulong(), C.POINTER(ulong)(), C.c_uint()
    X.XQueryTree(d, X.XDefaultRootWindow(d), C.byref(r), C.byref(parent), C.byref(kids), C.byref(n))
    for win in [kids[i] for i in range(n.value)]:
        a = Attr()
        if (X.XGetWindowAttributes(d, win, C.byref(a)) and a.map_state == 2 and not a.override_redirect
                and longs(win, b"_NET_WM_PID") == [pid]):
            yield win

wins = list(windows(int(sys.argv[2])))
if not wins:
    sys.exit("x11.py: the process has no window on screen with its _NET_WM_PID")
if sys.argv[1] == "close":
    delete = atom(b"WM_DELETE_WINDOW")
    wins = [w for w in wins if delete in longs(w, b"WM_PROTOCOLS")]
    if not wins:
        sys.exit("x11.py: no window of the process accepts WM_DELETE_WINDOW")
    for win in wins:
        e = Event()
        e.message.type, e.message.window, e.message.format = 33, win, 32
        e.message.message_type, e.message.data[0] = atom(b"WM_PROTOCOLS"), delete
        X.XSendEvent(d, win, 0, 0, C.byref(e))
    X.XSync(d, 0)
PY

echo "e2e: starting Xvfb and PulseAudio (work folder $W)"
# Nothing of the caller's desktop or account reaches the app.
unset WAYLAND_DISPLAY WAYLAND_SOCKET DISPLAY XAUTHORITY PULSE_SERVER XDG_CURRENT_DESKTOP
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME XDG_STATE_HOME
export HOME="$W/home" XDG_RUNTIME_DIR="$SOCK" LANG=C.UTF-8 LC_ALL=C.UTF-8 WP_DATA_DIR="$DATA"
# Xvfb picks a free display itself and writes its number.
Xvfb -displayfd 3 -ac -nolisten tcp -screen 0 1280x800x24 3>"$W/display" >"$W/xvfb.log" 2>&1 & XVFB=$!
# (Its own folder in XDG_RUNTIME_DIR is called "pulse", so the socket is not.)
pulseaudio -n --daemonize=no --exit-idle-time=-1 --load=module-null-sink \
    --load="module-native-protocol-unix socket=$SOCK/sound auth-anonymous=1" >"$W/pulse.log" 2>&1 & PULSE=$!
wait_for 20 "the X server (see $W/xvfb.log)" test -s "$W/display"
DISPLAY=":$(cat "$W/display")"
export DISPLAY PULSE_SERVER="unix:$SOCK/sound"
wait_for 20 "the sound server (see $W/pulse.log)" pactl info
# The app plays to ALSA's "default", which leads to our sound server.
printf 'pcm.!default { type pulse }\nctl.!default { type pulse }\n' >"$W/asound.conf"
export ALSA_CONFIG_PATH="$W/asound.conf"

start_app() { "$BIN" "$@" >>"$W/app.log" 2>&1 & APP=$!; }
close_app() {
    local pid=$APP code=0
    python3 "$W/x11.py" close "$pid" >>"$W/app.log" 2>&1 || fail "could not ask the app's window to close"
    CLOSING=$pid; APP="" # it is meant to go away now
    wait_for 30 "the app to exit after WM_DELETE_WINDOW" bash -c "! kill -0 $pid"
    CLOSING=""; wait "$pid" || code=$?
    [ $code -eq 0 ] || fail "the app exited with code $code after WM_DELETE_WINDOW"
}
# A stream that is running (a paused one is corked or absent).
playing() { pactl list sink-inputs | grep -q 'Corked: no'; }
newest_in_history() { [[ "$(grep -v '^#' "$DATA/history.m3u8" | head -n 1)" == *"$1"* ]]; }
window_up() { python3 "$W/x11.py" find "$APP"; }

echo "e2e: 1. launch with a file"
start_app "$FIRST"
wait_for 40 "the main window (mapped, with _NET_WM_PID)" window_up
wait_for 40 "the library scan (library.rs.idx)" test -s "$DATA/library.rs.idx"
wait_for 40 "audio reaching the sound server" playing
wait_for 40 "the first track in history.m3u8" has "$DATA/history.m3u8" "01 First Tone.wav"
kill -0 "$APP" 2>/dev/null || fail "the app is gone after starting to play"

echo "e2e: 2. second instance forwards a file"
code=0; timeout 20 "$BIN" "$SECOND" >>"$W/app.log" 2>&1 || code=$?
[ $code -ne 124 ] || fail "the second instance did not exit within 20 s (it must hand its file over and leave)"
[ $code -eq 0 ] || fail "the second instance exited with code $code"
wait_for 40 "the forwarded track on top of history.m3u8" newest_in_history "02 Second Tone.wav"
sleep 1 # let it play a little

echo "e2e: 3. close and check the data files"
close_app
for f in settings.ini history.m3u8 queue.m3u8 library.rs.idx; do
    [ -s "$DATA/$f" ] || fail "$f is missing or empty"
done
must_have "$DATA/settings.ini" "$FOLDERS" "lost the library folder"
must_have "$DATA/settings.ini" "session.index=0" "has the wrong session index"
must_have "$DATA/settings.ini" "session.position=" "has no session position"
must_have "$DATA/settings.ini" "window.main.x=" "has no window placement"
must_have "$DATA/queue.m3u8" "02 Second Tone.wav" "does not hold the playing track"
must_have "$DATA/history.m3u8" "01 First Tone.wav" "lost the first track"
newest_in_history "02 Second Tone.wav" || fail "history.m3u8 is not most-recent-first"
for name in "01 First Tone.wav" "02 Second Tone.wav" "03 第三音.wav"; do
    grep -aqF "$name" "$DATA/library.rs.idx" || fail "library.rs.idx does not list $name"
done

echo "e2e: 4. relaunch: the session resumes"
cp "$DATA/queue.m3u8" "$W/queue.before"; cp "$DATA/history.m3u8" "$W/history.before"
grep '^session\.' "$DATA/settings.ini" >"$W/session.before"
start_app
wait_for 40 "the main window after the relaunch" window_up
sleep 4 # resumes paused: nothing may play, nothing may be recorded
kill -0 "$APP" 2>/dev/null || fail "the app did not stay up after the relaunch"
! playing || fail "the resumed session started playing by itself"
close_app
cmp -s "$DATA/queue.m3u8" "$W/queue.before" || fail "queue.m3u8 changed across a relaunch (compare $W/queue.before)"
cmp -s "$DATA/history.m3u8" "$W/history.before" || fail "history.m3u8 changed across a relaunch (compare $W/history.before)"
grep '^session\.' "$DATA/settings.ini" >"$W/session.after" || true
cmp -s "$W/session.after" "$W/session.before" ||
    fail "the session keys changed across a relaunch: $(diff "$W/session.before" "$W/session.after" | grep '^[<>]' | xargs)"
test -s "$DATA/library.rs.idx" || fail "library.rs.idx is gone after the relaunch"
echo "e2e: PASSED"
