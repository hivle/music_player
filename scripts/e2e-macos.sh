#!/usr/bin/env bash
# End-to-end smoke test of WinPlayer.app on a Mac with a screen (a GitHub macos
# runner has one). It makes a tiny music folder of invented tones and a data
# folder of its own, then:
#   1. starts the app with a file on its command line, waits for the window and
#      takes pictures of it and of the whole screen;
#   2. starts it again with another file: the second instance hands the file
#      to the first and exits;
#   3. ends it with SIGTERM and checks what it saved;
#   4. starts it once more, in dark mode: the session must come back; how much
#      processor time it takes while idle is printed.
# With CI set also (these reach the app through the system, which may answer
# with the wrong app where another WinPlayer is installed): a file opened as
# the Finder does it, and Quit as the Dock sends it. They need permissions the
# system may refuse to a script, so they only warn.
#   scripts/e2e-macos.sh [WinPlayer.app]
#                            exit 0 = passed, 1 = a check failed, 2 = tool missing
#                            (default: unpacks the zip in target/dist)
#   WP_E2E_SHOTS=folder      where the pictures go (default: the work folder)
#   WP_E2E_KEEP=1            keep the work folder (always kept after a failure)
#
# (Written for bash 3.2, which macOS has.)
set -euo pipefail
cd "$(dirname "$0")/.."

for tool in swiftc screencapture python3 ditto; do
    command -v "$tool" >/dev/null || { echo "e2e: '$tool' is not installed" >&2; exit 2; }
done
W="$(mktemp -d "${TMPDIR:-/tmp}/wp-e2e.XXXXXX")"
W="$(cd "$W" && pwd -P)" # (/var is a link: the app may name files the other way)
SHOTS="${WP_E2E_SHOTS:-$W/shots}"
DATA="$W/data"; ALBUM="$W/music/Invented Album"
PID=""
# Kept short: a socket's path must be. The app wants it closed to others.
RUN="$(mktemp -d /tmp/wp-e2e-run.XXXXXX)"
cleanup() {
    code=$?
    set +e
    [ -z "$PID" ] || kill -9 "$PID" 2>/dev/null
    # (The work folder does not outlive a CI machine.)
    [ -z "${WP_E2E_SHOTS:-}" ] || cp "$W/app.log" "$W/debug.log" "$SHOTS/" 2>/dev/null
    wait 2>/dev/null
    rm -rf -- "${RUN:?}"
    if [ $code -eq 0 ] && [ -z "${WP_E2E_KEEP:-}" ]; then rm -rf -- "${W:?}"; else echo "e2e: work folder kept: $W" >&2; fi
    exit $code
}
trap cleanup EXIT
fail() {
    echo "e2e: FAILED: $*" >&2
    screencapture -x "$SHOTS/failed.png" 2>/dev/null || true
    [ ! -s "$W/app.log" ] || { echo "e2e: last lines of $W/app.log:" >&2; tail -n 20 "$W/app.log" >&2; }
    [ ! -s "$W/debug.log" ] || { echo "e2e: the app's log:" >&2; tail -n 150 "$W/debug.log" >&2; }
    exit 1
}
warn() { echo "e2e: WARNING: $*" >&2; }
# until_ok SECONDS COMMAND...: tries until the command succeeds.
until_ok() {
    local n=$(($1 * 4)); shift
    until "$@" >/dev/null 2>&1; do
        n=$((n - 1)); [ $n -gt 0 ] || return 1
        sleep 0.25
    done
}
# wait_for SECONDS "what" COMMAND...: the same, and it has to.
wait_for() {
    local secs=$1 what=$2; shift 2
    until_ok "$secs" "$@" || {
        alive || fail "the app is gone while waiting for: $what"
        fail "timed out after $secs s waiting for: $what"
    }
}
alive() { [ -n "$PID" ] && kill -0 "$PID" 2>/dev/null; }
has() { grep -qF -- "$2" "$1" 2>/dev/null; }
must_have() { has "$1" "$2" || fail "${1##*/} $3: no \"$2\" in it (see $1)"; }

mkdir -p "$DATA" "$ALBUM" "$SHOTS"
SHOTS="$(cd "$SHOTS" && pwd -P)"
APP="${1:-}"
if [ -z "$APP" ]; then
    zip="" # the newest
    for z in "${CARGO_TARGET_DIR:-target}"/dist/winplayer-*-macos.zip; do
        [ ! -e "$z" ] || { [ -n "$zip" ] && [ ! "$z" -nt "$zip" ]; } || zip="$z"
    done
    [ -n "$zip" ] || { echo "e2e: no zip in target/dist: run scripts/build-macos.sh" >&2; exit 2; }
    ditto -x -k "$zip" "$W/unpacked"
    APP="$(echo "$W"/unpacked/*/WinPlayer.app)"
fi
BIN="$(cd "$APP" && pwd -P)/Contents/MacOS/WinPlayer"
[ -x "$BIN" ] || { echo "e2e: $BIN is not a program" >&2; exit 2; }
codesign --verify --strict "$APP" || fail "the app's signature is broken"

# wins PID: the process's windows on the screen, "number layer x y width height".
cat >"$W/wins.swift" <<'SWIFT'
import CoreGraphics
import Foundation
let pid = Int(CommandLine.arguments[1]) ?? 0
let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
for w in all where (w[kCGWindowOwnerPID as String] as? Int) == pid {
    let b = w[kCGWindowBounds as String] as? [String: Double] ?? [:]
    let n = ["X", "Y", "Width", "Height"].map { Int(b[$0] ?? 0) }
    print(w[kCGWindowNumber as String] ?? 0, w[kCGWindowLayer as String] ?? 0, n[0], n[1], n[2], n[3])
}
SWIFT
swiftc -o "$W/wins" "$W/wins.swift"

# Three 3-second tones, one with a non-ASCII name.
python3 - "$ALBUM" <<'PY'
import math, struct, sys, wave
for name, hz in [("01 First Tone", 440), ("02 Second Tone", 660), ("03 第三音", 880)]:
    with wave.open(f"{sys.argv[1]}/{name}.wav", "wb") as w:
        w.setnchannels(2); w.setsampwidth(2); w.setframerate(44100)
        w.writeframes(b"".join(
            struct.pack("<hh", *(int(1000 * math.sin(i * hz * math.tau / 44100)),) * 2)
            for i in range(44100 * 3)))
PY
FIRST="$ALBUM/01 First Tone.wav"; SECOND="$ALBUM/02 Second Tone.wav"; THIRD="$ALBUM/03 第三音.wav"
FOLDERS="library.folders=$W/music"
printf 'general.close_to_tray=0\n%s\n' "$FOLDERS" >"$DATA/settings.ini"
export WP_DATA_DIR="$DATA" XDG_RUNTIME_DIR="$RUN" WP_LOG="$W/debug.log"

# Whether anything can be heard here: without an output device nothing plays.
SOUND=""
! system_profiler SPAudioDataType 2>/dev/null | grep -q "Default Output Device: Yes" || SOUND=1
echo "e2e: macOS $(sw_vers -productVersion) $(uname -m), sound output: ${SOUND:-0}, work folder $W"

start_app() { "$BIN" "$@" >>"$W/app.log" 2>&1 & PID=$!; }
# The main window: an ordinary (or floating) one, larger than a tooltip.
main_window() { "$W/wins" "$PID" | awk '$2 <= 3 && $5 >= 200 && $6 >= 200 { print $1; found = 1; exit } END { exit !found }'; }
shoot() {
    local id
    sleep 1 # the first frame, and the window's animation
    id="$(main_window)" || fail "the window is gone"
    "$W/wins" "$PID" | sed "s/^/e2e: $1: window /"
    screencapture -x -o -l"$id" "$SHOTS/$1-window.png" || warn "no picture of the window"
    screencapture -x "$SHOTS/$1-screen.png" || warn "no picture of the screen"
}
# ended SECONDS "how": the app has to exit, with code 0.
ended() {
    local pid=$PID code=0
    until_ok "$1" sh -c "! kill -0 $pid" || fail "the app did not exit within $1 s after $2"
    PID=""; wait "$pid" || code=$?
    [ $code -eq 0 ] || fail "the app exited with code $code after $2"
}
newest_in_history() { grep -v '^#' "$DATA/history.m3u8" 2>/dev/null | head -n 1 | grep -qF -- "$1"; }

echo "e2e: 1. launch with a file"
start_app "$FIRST"
wait_for 40 "the main window" main_window
wait_for 40 "the library scan (library.rs.idx)" test -s "$DATA/library.rs.idx"
[ -z "$SOUND" ] || wait_for 40 "the first track in history.m3u8" has "$DATA/history.m3u8" "01 First Tone.wav"
shoot 1-light

echo "e2e: 2. second instance forwards a file"
code=0
"$BIN" "$SECOND" >>"$W/app.log" 2>&1 & second=$!
until_ok 20 sh -c "! kill -0 $second" || { kill -9 $second; fail "the second instance did not exit within 20 s"; }
wait $second || code=$?
[ $code -eq 0 ] || fail "the second instance exited with code $code"
[ -z "$SOUND" ] || wait_for 40 "the forwarded track on top of history.m3u8" newest_in_history "02 Second Tone.wav"
alive || fail "the first instance is gone"

LAST="02 Second Tone.wav"
if [ -n "${CI:-}" ]; then
    echo "e2e: 2b. a file opened through the system"
    open -a "$APP" "$THIRD" || warn "open: $?"
    if [ -n "$SOUND" ] && until_ok 15 newest_in_history "03 第三音.wav"; then
        LAST="03 第三音.wav"
    else
        warn "the opened file was not played (or there is no sound output to tell)"
    fi
    # Not another instance beside the one under test.
    for p in $(pgrep -f "$BIN" || true); do [ "$p" = "$PID" ] || { warn "a second instance was started"; kill "$p"; }; done
fi

echo "e2e: 3. SIGTERM, then the data files"
kill -TERM "$PID"
ended 30 SIGTERM
for f in settings.ini queue.m3u8 library.rs.idx; do
    [ -s "$DATA/$f" ] || fail "$f is missing or empty"
done
must_have "$DATA/settings.ini" "$FOLDERS" "lost the library folder"
must_have "$DATA/settings.ini" "session.index=0" "has the wrong session index"
must_have "$DATA/settings.ini" "window.main.x=" "has no window placement"
if [ -n "$SOUND" ] || [ -z "${CI:-}" ]; then
    must_have "$DATA/queue.m3u8" "$LAST" "does not hold the playing track"
fi
for name in "01 First Tone.wav" "02 Second Tone.wav" "03 第三音.wav"; do
    grep -aqF "$name" "$DATA/library.rs.idx" || fail "library.rs.idx does not list $name"
done
[ ! -e "$RUN/winplayer.sock" ] || fail "the socket was left behind"

echo "e2e: 4. relaunch: the session resumes"
cp "$DATA/queue.m3u8" "$W/queue.before"
# (The last line of a key wins.)
echo "theme=dark" >>"$DATA/settings.ini"
start_app
wait_for 40 "the main window after the relaunch" main_window
shoot 2-dark
cpu() { ps -o time= -p "$PID" | awk -F: '{ s = 0; for (i = 1; i <= NF; i++) s = s * 60 + $i; print s }'; }
sleep 3; before="$(cpu)"; sleep 10
alive || fail "the app did not stay up after the relaunch"
echo "e2e: processor time in 10 idle seconds: $(echo "$(cpu) $before" | awk '{ print $1 - $2 }') s, memory: $(ps -o rss= -p "$PID" | awk '{ print int($1 / 1024) }') MB"
if [ -n "${CI:-}" ] && osascript -e 'tell application id "local.winplayer.WinPlayer" to quit' && until_ok 15 sh -c "! kill -0 $PID"; then
    ended 5 "the Quit event"
else
    [ -z "${CI:-}" ] || warn "the Quit event did not end the app"
    kill -TERM "$PID"
    ended 30 SIGTERM
fi
cmp -s "$DATA/queue.m3u8" "$W/queue.before" || fail "queue.m3u8 changed across a relaunch (compare $W/queue.before)"
[ ! -s "$W/debug.log" ] || { echo "e2e: the app's log:"; tail -n 20 "$W/debug.log"; }
echo "e2e: PASSED (pictures: $SHOTS)"
