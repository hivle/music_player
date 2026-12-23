#!/usr/bin/env bash
# Starts WinPlayer on a Mac nobody sits at (a GitHub runner) in every way
# there is, and writes down all that can be seen from outside: pictures,
# window lists, the app's own log (WP_LOG), what it printed, where it hangs,
# the files it saved, crash reports. scripts/e2e-macos.sh says whether the app
# works; this one is for finding out why it does not. The parts do not need
# each other, only `setup`:
#   scripts/report-macos.sh setup      tools, music of invented tones, the app
#                                      from target/dist, facts about the Mac
#   scripts/report-macos.sh bundle     started as the Finder does it: first
#                                      start, a file opened with it, Quit, again
#   scripts/report-macos.sh direct     the program itself: playing, Lyrics,
#                                      settings menu, dark, mini mode, a second
#                                      instance, SIGTERM, again (by clicks and
#                                      keys, which the system has to allow)
#   scripts/report-macos.sh settings   dark, Chinese, and mini mode by clicking
#                                      away: reached without a click
#   scripts/report-macos.sh menubar    the title and the buttons in the menu bar:
#                                      playing, paused, a long title, dark, off;
#                                      clicked, and switched off and on
#   scripts/report-macos.sh debug      a build with debug assertions (objc2 then
#                                      checks the types of every AppKit call)
#   scripts/report-macos.sh lldb       that build in the debugger, which says
#                                      where exceptions and panics come from
#   scripts/report-macos.sh demos      the screens without a player, all states
#   scripts/report-macos.sh collect    crash reports, the system's log
#   scripts/report-macos.sh pictures   small copies of the pictures as base64 on
#                                      standard output ("PIC name data" lines)
# Exit code 1 if something looks wrong; report/summary.txt says what.
#   WP_REPORT=folder   where it all goes (default: report)
# It uses the data folder and the Music folder of this user, and stops every
# WinPlayer there is: so it wants CI=1.
#
# (Written for bash 3.2, which macOS has.)
set -uo pipefail
cd "$(dirname "$0")/.." || exit 2
[ -n "${CI:-}" ] || { echo "report: for a throw-away Mac only (set CI=1 if this is one)" >&2; exit 2; }

part="${1:-}"
case "$part" in
    setup|bundle|direct|settings|menubar|debug|lldb|demos|collect|pictures) ;;
    *) echo "report: which part? See the head of $0" >&2; exit 2 ;;
esac
W="${WP_REPORT_WORK:-/tmp/wp-report}" # (short: a socket goes there)
mkdir -p "${WP_REPORT:-report}/$part" "$W" || exit 2
REPORT="$(cd "${WP_REPORT:-report}" && pwd -P)"
OUT="$REPORT/$part"
TOOL="$W/tool"
APP="$W/app/WinPlayer.app"; BIN="$APP/Contents/MacOS/WinPlayer"
DEBUG="$(cd "${CARGO_TARGET_DIR:-target}" 2>/dev/null && pwd -P)/debug"
MUSIC="$W/music/Invented Album"
FIRST="$MUSIC/01 First Tone.wav"; SECOND="$MUSIC/02 Second Tone.wav"; THIRD="$MUSIC/03 第三音.wav"
HOME_DATA="$HOME/Library/Application Support/WinPlayer"
ID=local.winplayer.WinPlayer
PID=""
LOG=""
bad=0

say() { echo "report: $*"; }
sum() {
    echo "$1 $part: $2" | tee -a "$REPORT/summary.txt"
    [ -z "${GITHUB_STEP_SUMMARY:-}" ] || echo "- $1 **$part**: $2" >>"$GITHUB_STEP_SUMMARY"
}
good() { sum "ok     " "$*"; }
wrong() { sum "PROBLEM" "$*"; bad=1; }
# limit SECONDS COMMAND...: ends it after that time.
limit() { perl -e 'alarm shift; exec @ARGV or exit 127' "$@"; }
# until_ok SECONDS COMMAND...: tries until it succeeds.
until_ok() {
    local n=$(($1 * 4)); shift
    until "$@" >/dev/null 2>&1; do
        n=$((n - 1)); [ $n -gt 0 ] || return 1
        sleep 0.25
    done
}
alive() { [ -n "$PID" ] && kill -0 "$PID" 2>/dev/null; }
gone() { ! alive; }
# What a part that ran into its time limit left behind. (Only programs from
# our own folders.)
sweep() {
    local p
    for p in "$BIN" "^$DEBUG/WinPlayer" "^$DEBUG/examples/"; do
        ! pkill -9 -f "$p" 2>/dev/null || say "ended what was left of $p"
    done
}
# The app's main window or strip: "number x y width height". Without the tool
# the app's own word for it has to do, and nothing can be clicked.
window() {
    if [ ! -x "$TOOL" ]; then
        alive && { [ -z "$LOG" ] || grep -q 'viewable true' "$LOG"; }
        return
    fi
    limit 10 "$TOOL" wins "${PID:-0}" |
        awk '$2 <= 3 && $5 >= 200 && $6 >= 20 && $7 == "onscreen" { print $1, $3, $4, $5, $6; found = 1; exit } END { exit !found }'
}
# shellcheck disable=SC2317 # (called through until_ok)
window_or_end() { gone || window; }
windows() { limit 10 "$TOOL" wins "${PID:-0}" | awk '$7 == "onscreen" && $5 >= 20 && $6 >= 20' | wc -l | tr -d ' '; }
# where NAME: what every thread does, now.
where() {
    alive || return 0
    say "$1: sampling process $PID"
    limit 30 sample "$PID" 2 -mayDie -file "$OUT/$1-sample.txt" >/dev/null 2>&1
    # (The main thread's part, in the job's log.)
    [ ! -s "$OUT/$1-sample.txt" ] || sed -n '/^Call graph/,/^ *$/p' "$OUT/$1-sample.txt" | head -n 60
}
hang() {
    where "$1"
    # Also what the kernel and other processes do for it.
    alive && limit 60 sudo -n spindump "$PID" 3 -noBinary -file "$OUT/$1-spindump.txt" >/dev/null 2>&1
}
# look NAME: everything that can be seen now.
look() {
    local id n=0
    sleep 1 # (the window's animation)
    if gone; then wrong "$1: the app is not running"; return; fi
    : >"$OUT/$1-windows.txt"
    if [ -x "$TOOL" ]; then
        limit 10 "$TOOL" wins "$PID" >"$OUT/$1-windows.txt" 2>&1
        limit 10 "$TOOL" all >"$OUT/$1-all-windows.txt" 2>&1
    fi
    ps -o pid,state,time,rss,command -p "$PID" >"$OUT/$1-process.txt" 2>&1
    limit 15 screencapture -x "$OUT/$1-screen.png" || say "no picture of the screen"
    while read -r id; do
        n=$((n + 1))
        limit 15 screencapture -x -o -l"$id" "$OUT/$1-window$n.png" </dev/null || say "no picture of window $id"
    done < <(awk '$7 == "onscreen" && $5 >= 20 && $6 >= 20 { print $1 }' "$OUT/$1-windows.txt")
    say "$1: windows (number layer x y width height):"
    sed 's/^/report:   /' "$OUT/$1-windows.txt"
    if window >/dev/null; then good "$1: a window is on the screen"
    else wrong "$1: no window on the screen"; where "$1"; fi
}
wait_window() { # NAME
    until_ok 40 window_or_end
    window >/dev/null && return
    gone && { wrong "$1: the app ended before it showed a window"; return 1; }
    wrong "$1: no window after 40 s"
    hang "$1"
}
# run NAME PROGRAM ARGS...: starts it, as a child of this script.
run() {
    local name=$1; shift
    LOG="$OUT/$name.log"
    WP_LOG="$LOG" RUST_BACKTRACE=1 "$@" >"$OUT/$name-output.txt" 2>&1 &
    PID=$!
}
ended() { # NAME HOW ["not a child"]: it has to end now
    local pid=$PID code
    if ! until_ok 20 gone; then
        wrong "$1: still running 20 s after $2"
        hang "$1-end"
        kill -9 "$pid" 2>/dev/null
    fi
    PID=""
    if [ -z "${3:-}" ]; then
        wait "$pid" 2>/dev/null; code=$?
        if [ $code -eq 0 ]; then good "$1: ended after $2"; else wrong "$1: exit code $code after $2"; fi
    fi
    show "$1"
}
show() { # NAME: what the app said
    [ ! -s "$OUT/$1-output.txt" ] || { say "$1: it printed:"; tail -n 40 "$OUT/$1-output.txt"; }
    if [ ! -s "$OUT/$1.log" ]; then
        wrong "$1: the app wrote no log: it did not get as far as main"
        return
    fi
    say "$1: its log:"; tail -n 120 "$OUT/$1.log"
    ! grep -q '^\[.*PANIC' "$OUT/$1.log" || wrong "$1: a panic: $(grep -m 1 -A 1 '^\[.*PANIC' "$OUT/$1.log" | tr '\n' ' ')"
    ! grep -q '^\[.*EXCEPTION' "$OUT/$1.log" || wrong "$1: an exception: $(grep -m 1 '^\[.*EXCEPTION' "$OUT/$1.log")"
    grep -q 'minimized [a-z]*, active true, ' "$OUT/$1.log" || say "$1: no window was active when the app looked"
    grep -q ' [1-9][0-9]* pictures' "$OUT/$1.log" || wrong "$1: the app has painted nothing"
    grep -q ' the event loop ended with 0' "$OUT/$1.log" || say "$1: the log has no proper end (Quit by the system ends the process inside the loop)"
}
stop() { [ -z "$PID" ] || { kill -9 "$PID" 2>/dev/null; wait "$PID" 2>/dev/null; PID=""; }; }
saved() { # NAME FOLDER
    [ -d "$2" ] || { wrong "$1: there is no data folder $2"; return; }
    mkdir -p "$OUT/$1-data" && cp -R "$2/" "$OUT/$1-data/"
    say "$1: saved files:"; (cd "$2" && find . -type f -exec ls -l {} +)
    say "$1: settings.ini:"; cat "$2/settings.ini" 2>&1
}
fresh() { # SETTINGS...: a data folder of our own
    local d
    d="$(mktemp -d "$W/run.XXXXXX")" || exit 2
    mkdir "$d/data"
    export WP_DATA_DIR="$d/data" XDG_RUNTIME_DIR="$d"
    printf '%s\n' "library.folders=$W/music" general.close_to_tray=0 window.main.x=100 window.main.y=60 window.bars=1 "$@" >"$d/data/settings.ini"
}
# (window.bars=1: the bars start off where the system asks for less motion,
# as test machines may.)
# press X Y: clicks at this point of the window (as the design counts, from
# its top left).
press() {
    local at x y
    at="$(window)" && [ -n "$at" ] || return 0
    x="$(echo "$at" | cut -d' ' -f2)"; y="$(echo "$at" | cut -d' ' -f3)"
    limit 10 "$TOOL" click $((x + $1)) $((y + $2))
}
need() { # PROGRAM
    [ -x "$TOOL" ] || say "there is no tool (see setup): no window lists, no clicks"
    [ -x "$1" ] || { wrong "$1 is missing (see setup, and the builds)"; exit 1; }
}
trap stop EXIT

# --------------------------------------------------------------------------
do_setup() {
    {
        sw_vers; uname -a; sysctl -n machdep.cpu.brand_string hw.ncpu hw.memsize
        echo "user $(id -un), console user $(stat -f %Su /dev/console)"
        echo "session: $(launchctl managername 2>&1)"
        csrutil status
        limit 60 system_profiler SPDisplaysDataType SPAudioDataType
        defaults read -g AppleInterfaceStyle; defaults read -g AppleLanguages
        find "$HOME/Music" "$HOME/Library/Caches" -maxdepth 1
        vm_stat | head -n 5
    } >"$OUT/mac.txt" 2>&1
    grep -E 'ProductVersion|Resolution|Output Device|session' "$OUT/mac.txt"
    say "Reduce Motion: $(limit 20 osascript -l JavaScript -e 'ObjC.import("AppKit"); $.NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion' 2>&1)"
    if swiftc -o "$TOOL" scripts/macos/tool.swift >"$OUT/tool-build.txt" 2>&1; then
        limit 20 "$TOOL" access 2>&1 | tee "$OUT/access.txt"
        limit 20 "$TOOL" all >"$OUT/all-windows.txt" 2>&1
    else
        wrong "tool.swift does not compile"; cat "$OUT/tool-build.txt"
    fi
    limit 15 screencapture -x "$OUT/screen.png" || wrong "no picture of the screen can be taken"

    mkdir -p "$MUSIC" "$HOME/Music/Invented Album"
    python3 - "$MUSIC" <<'PY' || wrong "the tones could not be made"
import math, struct, sys, wave
for name, hz in [("01 First Tone", 440), ("02 Second Tone", 660), ("03 第三音", 880)]:
    second = b"".join(
        struct.pack("<hh", *(int(sum(2500 * math.sin(i * (hz * k // 4) * math.tau / 44100) for k in (1, 4, 10, 32))),) * 2)
        for i in range(44100))
    with wave.open(f"{sys.argv[1]}/{name}.wav", "wb") as w:
        w.setnchannels(2); w.setsampwidth(2); w.setframerate(44100)
        w.writeframes(second * 90)
    with open(f"{sys.argv[1]}/{name}.lrc", "w", encoding="utf-8") as f:
        for i in range(18):
            f.write(f"[{i * 5 // 60:02d}:{i * 5 % 60:02d}.00]An invented line, number {i + 1}\n")
            f.write(f"[{i * 5 // 60:02d}:{i * 5 % 60:02d}.00]第 {i + 1} 句，凭空编的\n")
PY
    cp "$MUSIC"/* "$HOME/Music/Invented Album/"

    local zip="" z
    for z in "${CARGO_TARGET_DIR:-target}"/dist/winplayer-*-macos.zip; do
        [ ! -e "$z" ] || { [ -n "$zip" ] && [ ! "$z" -nt "$zip" ]; } || zip="$z"
    done
    if [ -z "$zip" ]; then wrong "there is no zip in target/dist"; return; fi
    [ -d "$W/app" ] || { ditto -x -k "$zip" "$W/unpacked" && mv "$W"/unpacked/* "$W/app"; }
    [ -x "$BIN" ] || { wrong "no WinPlayer.app in $zip"; return; }
    {
        find "$APP" -exec ls -ld {} +
        codesign -dvvv "$APP"; codesign --verify --strict --verbose=4 "$APP"
        spctl --assess --type execute --verbose=4 "$APP"
        lipo -info "$BIN"; otool -L "$BIN"; otool -l "$BIN" | grep -A 5 LC_BUILD_VERSION
        plutil -p "$APP/Contents/Info.plist"
    } >"$OUT/app.txt" 2>&1
    if codesign --verify --strict "$APP" 2>/dev/null; then good "the app is unpacked and its signature holds"
    else wrong "the app's signature is broken (app.txt)"; fi
}

# The way the Finder starts it: no terminal, launchd's child.
open_app() { # NAME
    LOG="$OUT/$1.log"
    limit 60 open -n -a "$APP" --stdout "$OUT/$1-output.txt" --stderr "$OUT/$1-output.txt" \
        --env WP_LOG="$LOG" --env RUST_BACKTRACE=1 2>&1 || wrong "$1: open failed"
    PID=""
    until_ok 20 pgrep -f "$BIN" || { wrong "$1: no process 20 s after open"; return 1; }
    PID="$(pgrep -f "$BIN" | head -n 1)"
}
do_bundle() {
    need "$BIN"
    unset WP_DATA_DIR XDG_RUNTIME_DIR
    [ ! -e "$HOME_DATA" ] || say "not a first start: $HOME_DATA exists"
    if open_app first-start; then
        wait_window first-start && look first-start
        say "a file opened with the running app"
        limit 30 open -a "$APP" "$FIRST" || wrong "open with a file failed"
        if until_ok 15 grep -q 'from the desktop: Open' "$LOG"; then good "the opened file reached the app"
        else wrong "the opened file did not reach the app"; fi
        sleep 2; look opened-file
        say "the app opened again (as by its Dock icon)"
        limit 30 open -a "$APP"
        sleep 1
        [ "$(pgrep -f "$BIN" | wc -l)" -eq 1 ] || wrong "there are several processes: $(pgrep -fl "$BIN" | tr '\n' ' ')"
        say "Quit, as the Dock sends it"
        limit 20 osascript -e "tell application id \"$ID\" to quit" || wrong "the Quit event was refused"
        ended first-start "Quit" "not a child"
        saved first-start "$HOME_DATA"
    else
        limit 60 log show --last 2m --style compact --predicate 'eventMessage CONTAINS "WinPlayer"' | tail -n 60
    fi
    if open_app relaunch; then
        wait_window relaunch && look relaunch
        kill -TERM "$PID"
        ended relaunch SIGTERM "not a child"
        saved relaunch "$HOME_DATA"
    fi
}

do_direct() {
    need "$BIN"
    local before size code
    fresh theme=light
    run start "$BIN" "$FIRST"
    wait_window start || { ended start "nothing"; return; }
    look 1-playing
    where 1-playing
    press 299 176; look 2-lyrics
    press 299 176
    before="$(windows)"
    press 224 11; look 3-settings-menu
    if [ "$(windows)" -gt "$before" ]; then good "a click opened the settings menu"
    else wrong "the click on Settings opened nothing (see setup/access.txt: is this script allowed to click?)"; fi
    limit 10 "$TOOL" key 53 # Esc
    sleep 0.5
    limit 10 "$TOOL" key 17 cmd # Cmd+T: the other theme
    look 4-dark
    size="$(window | cut -d' ' -f4,5)"
    press 254 11; look 5-mini
    if [ "$(window | cut -d' ' -f4,5)" != "$size" ]; then good "a click switched to mini mode"
    else wrong "the click on Mini mode changed nothing"; fi
    say "a second instance"
    WP_LOG="$OUT/second.log" limit 20 "$BIN" "$SECOND" >"$OUT/second-output.txt" 2>&1; code=$?
    if [ $code -eq 0 ] && until_ok 10 grep -q 'a second launch hands over' "$LOG"; then good "the second instance handed its file over"
    else wrong "the second instance: exit code $code"; cat "$OUT/second.log" "$OUT/second-output.txt"; fi
    look 6-second-instance
    say "processor time and memory, 5 s apart, playing:"
    ps -o time=,rss= -p "$PID"; sleep 5; ps -o time=,rss= -p "$PID"
    kill -TERM "$PID"
    ended start SIGTERM
    saved start "$WP_DATA_DIR"
    if grep -q '^theme=dark' "$WP_DATA_DIR/settings.ini"; then good "Cmd+T changed the theme, and it was saved"
    else wrong "no theme=dark in settings.ini after Cmd+T"; fi
    run relaunch "$BIN"
    wait_window relaunch && look 7-relaunch
    kill -TERM "$PID" 2>/dev/null
    ended relaunch SIGTERM
    saved relaunch "$WP_DATA_DIR"
}

do_settings() {
    need "$BIN"
    local h
    fresh theme=dark
    run dark "$BIN" "$FIRST"
    wait_window dark && look dark
    kill -TERM "$PID" 2>/dev/null; ended dark SIGTERM
    fresh theme=light ui.language=zh
    run chinese "$BIN" "$THIRD"
    wait_window chinese && look chinese
    kill -TERM "$PID" 2>/dev/null; ended chinese SIGTERM
}

# Our items in the menu bar, from left to right: "x y width height". (They are
# windows of the status level. A later macOS may give them to another process:
# then there are none here, only the pictures.)
bar_items() {
    [ -x "$TOOL" ] || return 0
    limit 10 "$TOOL" wins "${PID:-0}" |
        awk '$2 == 25 && $4 < 40 && $6 <= 60 && $7 == "onscreen" { print $3, $4, $5, $6 }' | sort -n
}
# shellcheck disable=SC2317 # (called through until_ok)
bar_count() { [ "$(bar_items | wc -l | tr -d ' ')" -eq "$1" ]; }
# bar NAME COUNT: a picture of the menu bar, and whether COUNT items are ours.
bar() {
    local wide
    sleep 1
    wide="$(limit 10 "$TOOL" access | awk -F '[(, )]+' '/^screen/ { print int($4); exit }')"
    limit 15 screencapture -x -R"0,0,${wide:-1024},40" "$OUT/$1-bar.png" || say "no picture of the menu bar"
    say "$1: our items in the menu bar (x y width height):"
    bar_items | sed 's/^/report:   /'
    if until_ok 5 bar_count "$2"; then good "$1: $2 items in the menu bar"
    else wrong "$1: not $2 items in the menu bar (no room, or not windows of this process: see the picture)"; fi
}
# bar_press NAME COMMAND: the same button as VoiceOver presses it.
bar_press() {
    local n said
    n="$(grep -c "from the desktop: Command($2)" "$LOG")"
    said="$(limit 20 osascript -e "tell application \"System Events\" to tell (first process whose unix id is $PID) to perform action \"AXPress\" of (first menu bar item of menu bar 2 whose description is \"$1\")" 2>&1)"
    sleep 1
    n="$(($(grep -c "from the desktop: Command($2)" "$LOG") - n))"
    if [ $n -eq 1 ]; then good "pressed by accessibility: $1"
    else
        wrong "pressed by accessibility, $1 should be $2 once, was $n times: $said"
        limit 20 osascript -e "tell application \"System Events\" to tell (first process whose unix id is $PID) to get {description, title, role, enabled} of every menu bar item of menu bar 2" 2>&1
    fi
}
in_front() { limit 10 lsappinfo info -only name "$(lsappinfo front)" 2>/dev/null; }
# bar_click N COMMAND: clicks our item N with another app in front.
bar_click() {
    local at n
    at="$(bar_items | sed -n "$1p")"
    [ -n "$at" ] || { wrong "there is no item $1 to click ($2)"; return; }
    limit 10 open -a Finder; sleep 1
    n="$(grep -c "from the desktop: Command($2)" "$LOG")"
    # shellcheck disable=SC2086 # (four numbers)
    set -- "$2" "$n" $at
    limit 10 "$TOOL" click $(($3 + $5 / 2)) $(($4 + $6 / 2))
    sleep 1
    n="$(($(grep -c "from the desktop: Command($1)" "$LOG") - $2))"
    if [ $n -eq 1 ]; then good "a click in the menu bar: $1"
    else wrong "a click in the menu bar should be $1 once, was $n times"; fi
    case "$(in_front)" in
        *WinPlayer*) wrong "the click on $1 brought the app to the front" ;;
        *) good "the click on $1 left the other app in front" ;;
    esac
}
key() { limit 10 "$TOOL" key "$1"; sleep 0.2; }
# Settings > Options > "Play buttons in the menu bar", by keys. How far down
# it is, the source knows.
switch_buttons() {
    local n
    n="$(sed -n '/PopupReq::Options => {/,/SetMenuBarButtons(!/p' crates/winplayer/src/ui/popup.rs | grep -c 'Command::Set[A-Za-z]*(!')"
    n=$((n - 1)) # ("Stay over borderless full screen" is not there on a Mac.)
    press 60 11 # (the window's title: it is active now)
    sleep 0.5
    press 224 11; sleep 1
    key 126; key 126; key 124; sleep 0.5 # Up: Exit, Options; Right
    while [ "$n" -gt 0 ]; do key 125; n=$((n - 1)); done
    key 36; sleep 0.5 # Return
    limit 15 screencapture -x "$OUT/options-$1-screen.png"
    key 53; key 53
    grep -q "^desktop.menu_bar_buttons=$1" "$WP_DATA_DIR/settings.ini" ||
        wrong "the option could not be switched to $1 (the picture options-$1 shows where the keys went)"
}
do_menubar() {
    need "$BIN"
    local long
    fresh theme=light
    run on "$BIN" "$FIRST"
    wait_window on || { ended on "nothing"; return; }
    bar playing 4
    bar_click 3 PlayPause; bar paused 4
    bar_click 3 PlayPause; bar_click 4 Next; bar next 4
    bar_click 2 Prev
    bar_press Pause PlayPause; bar pressed 4; bar_press Play PlayPause; bar_press Next Next
    # Does the tool's click reach the menu bar at all? Of the item right of
    # ours, which is the system's.
    local own
    own="$(bar_items | tail -n 1 | awk '{ print $1 + $3 + 16 }')"
    limit 10 "$TOOL" click "${own:-800}" 12
    sleep 2; limit 15 screencapture -x -C "$OUT/system-item-screen.png"; key 53
    # The note still opens the menu.
    local at
    at="$(bar_items | head -n 1)"
    if [ -n "$at" ]; then
        # shellcheck disable=SC2086
        set -- $at
        limit 10 "$TOOL" click $(($1 + $3 / 2)) $(($2 + $4 / 2))
        sleep 1; limit 15 screencapture -x "$OUT/menu-screen.png"
        key 53
    fi
    if limit 20 osascript -e 'tell application "System Events" to tell appearance preferences to set dark mode to true' >/dev/null 2>&1; then
        sleep 2; bar dark 4
        limit 20 osascript -e 'tell application "System Events" to tell appearance preferences to set dark mode to false' >/dev/null 2>&1
        sleep 1
    else say "no dark menu bar: the script may not switch it"; fi
    switch_buttons 0; bar switched-off 1
    switch_buttons 1; bar switched-on 4
    kill -TERM "$PID" 2>/dev/null; ended on SIGTERM

    mkdir -p "$W/long"
    long="$W/long/An invented song with a title that goes on and on 还有很长很长的中文歌名 until nobody reads it.wav"
    cp "$FIRST" "$long"
    fresh theme=light
    run long "$BIN" "$long"
    wait_window long && bar long 4
    kill -TERM "$PID" 2>/dev/null; ended long SIGTERM

    fresh theme=light desktop.menu_bar_buttons=0 desktop.menu_bar_title=0
    run off "$BIN" "$FIRST"
    wait_window off && bar off 1
    kill -TERM "$PID" 2>/dev/null; ended off SIGTERM
}

do_debug() {
    need "$DEBUG/WinPlayer"
    fresh theme=light
    run debug "$DEBUG/WinPlayer" "$FIRST"
    wait_window debug && look debug
    press 299 176; press 224 11; look debug-clicked
    kill -TERM "$PID" 2>/dev/null; ended debug SIGTERM
}

do_lldb() {
    need "$DEBUG/WinPlayer"
    fresh theme=light
    # (`breakpoint command add` keeps only the last of several -o. And a
    # command that fails ends the file: so what needs a process, or may not
    # be liked by another version, is said when there is one.)
    cat >"$W/lldb.txt" <<EOF
settings set target.env-vars RUST_BACKTRACE=1
breakpoint set --name main --one-shot true --auto-continue true --command "process handle SIGTERM --stop false --notify true --pass true"
breakpoint set --name objc_exception_throw --auto-continue true --command "bt 40" --command "po \$arg1"
breakpoint set --func-regex "rust_panic\$" --auto-continue true --command "bt 60"
process launch --stdout "$OUT/program-output.txt" --stderr "$OUT/program-output.txt" -- "$FIRST"
EOF
    WP_LOG="$OUT/program.log" limit 150 lldb --batch --source "$W/lldb.txt" \
        --one-line-on-crash "bt all" --one-line-on-crash "register read" --one-line-on-crash "quit 1" \
        "$DEBUG/WinPlayer" >"$OUT/lldb.txt" 2>&1 &
    local debugger=$!
    until_ok 90 pgrep -f "^$DEBUG/WinPlayer" || wrong "the debugger did not start the app"
    sleep 15
    pkill -TERM -f "^$DEBUG/WinPlayer"
    wait $debugger
    pkill -9 -f "^$DEBUG/WinPlayer"
    tail -n 150 "$OUT/lldb.txt"
    if grep -q 'exited with status = 0' "$OUT/lldb.txt"; then good "the app ran and ended in the debugger"
    else wrong "the app did not end well in the debugger (lldb.txt)"; fi
}

demo() { # NAME PROGRAM ARGS...: a picture of its windows
    local name=$1; shift
    [ $failed -lt 4 ] || return
    "$@" >"$OUT/$name-output.txt" 2>&1 &
    PID=$!
    until_ok 15 window_or_end
    if window >/dev/null; then
        sleep 1 # (the popup comes a moment after the window)
        [ ! -x "$TOOL" ] || limit 10 "$TOOL" wins "$PID" >"$OUT/$name-windows.txt"
        limit 15 screencapture -x "$OUT/$name.png"
        gone && wrong "$name: it ended by itself"
        failed=0
    else
        failed=$((failed + 1))
        if gone; then
            wait "$PID"; wrong "$name: exit code $? before it showed a window"; PID=""
        else
            wrong "$name: no window"; where "$name"
        fi
        tail -n 20 "$OUT/$name-output.txt"
    fi
    stop
}
do_demos() {
    need "$DEBUG/examples/screens-demo"
    local s theme failed=0
    for theme in light dark; do
        for s in playlist albums songs history lyrics nolyrics menu options picker upnext empty mini ask; do
            demo "$s-$theme" "$DEBUG/examples/screens-demo" --pos 100,60 --theme $theme --screen $s
        done
    done
    demo chinese-options "$DEBUG/examples/screens-demo" --pos 100,60 --theme light --screen options --zh
    demo parts-light "$DEBUG/examples/ui-demo" --pos 100,60 --theme light --parts
    demo parts-dark "$DEBUG/examples/ui-demo" --pos 100,60 --theme dark --parts
    [ $failed -lt 4 ] || wrong "stopped after four demos in a row without a window"
    [ $bad -ne 0 ] || good "every screen opened"
}

do_collect() {
    local f n=0
    # (A report is written some seconds after the crash.)
    ! grep -qE 'exit code 1[0-9][0-9]|ended before|not running' "$REPORT/summary.txt" 2>/dev/null || sleep 20
    for f in "$HOME/Library/Logs/DiagnosticReports"/* /Library/Logs/DiagnosticReports/*; do
        case "${f##*/}" in *WinPlayer*|*winplayer*|*screens-demo*|*ui-demo*|*controller-smoke*|wp_*) ;; *) continue ;; esac
        n=$((n + 1))
        cp "$f" "$OUT/" 2>/dev/null || sudo -n cp "$f" "$OUT/"
    done
    sudo -n chown -R "$(id -un)" "$OUT" 2>/dev/null
    limit 120 log show --last 45m --info --style compact \
        --predicate 'process == "WinPlayer" OR (process == "tccd" AND eventMessage CONTAINS "winplayer") OR process == "ReportCrash"' \
        >"$OUT/system-log.txt" 2>&1
    if [ $n -eq 0 ]; then good "no crash reports"; return; fi
    wrong "$n crash or hang reports"
    # The part of each that says what happened.
    python3 - "$OUT" <<'PY'
import glob, json, sys
for path in sorted(glob.glob(sys.argv[1] + "/*.ips")):
    print("=====", path.rsplit("/", 1)[-1])
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            f.readline()
            r = json.loads(f.read())
        for key in ("procLaunch", "captureTime", "exception", "termination", "asi", "asiBacktraces", "faultingThread"):
            if key in r:
                print(f"{key}: {r[key]}")
        images = r.get("usedImages", [])
        def frames(name, list_):
            print(name)
            for f in list_[:45]:
                i = f.get("imageIndex", -1)
                image = images[i].get("name", "?") if 0 <= i < len(images) else "?"
                print(f"   {image:28} {f.get('symbol', hex(f.get('imageOffset', 0)))} + {f.get('symbolLocation', 0)}")
        if "lastExceptionBacktrace" in r:
            frames("exception thrown at:", r["lastExceptionBacktrace"])
        for t in r.get("threads", []):
            if t.get("triggered"):
                frames("crashed thread:", t.get("frames", []))
    except Exception as e:
        print("cannot be read:", e)
PY
}

do_pictures() {
    local f n
    # Whole screens of the real app, not the many of the demos.
    find "$REPORT" \( -name '*-screen.png' -o -name '*-bar.png' \) ! -path '*/demos/*' | sort | while IFS= read -r f; do
        n="$(basename "$(dirname "$f")")-$(basename "$f" -screen.png)"
        sips -s format jpeg -s formatOptions 60 "$f" --out "$W/pic.jpg" >/dev/null 2>&1 || continue
        echo "PIC $n $(base64 <"$W/pic.jpg" | tr -d '\n')"
    done
}

sweep
case "$part" in
    setup) do_setup ;;
    bundle) do_bundle ;;
    direct) do_direct ;;
    settings) do_settings ;;
    menubar) do_menubar ;;
    debug) do_debug ;;
    lldb) do_lldb ;;
    demos) do_demos ;;
    collect) do_collect ;;
    pictures) do_pictures ;;
esac
exit $bad
