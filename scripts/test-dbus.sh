#!/usr/bin/env bash
# Checks the Linux desktop integration (crates/winplayer/src/shell/linux:
# tray, notifications, MPRIS, portal dialogs, colour scheme, show in folder)
# against a real D-Bus daemon. Headless: a private session bus is started
# with dbus-run-session and an empty configuration (no service files), and
# examples/dbus-probe.rs plays the desktop's side. MPRIS is driven with
# busctl, dbus-send, gdbus and playerctl, whichever are installed.
#
#   scripts/test-dbus.sh            # build the probe and run it
#
# Exit status: 0 = every check passed.
set -euo pipefail
cd "$(dirname "$0")/.."

command -v dbus-run-session >/dev/null || {
    echo "dbus-run-session is needed (package dbus / dbus-daemon)" >&2
    exit 2
}

cargo build -q -p winplayer --example dbus-probe
target="${CARGO_TARGET_DIR:-target}"
probe="$target/debug/examples/dbus-probe"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cat >"$work/session.conf" <<EOF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <keep_umask/>
  <listen>unix:dir=$work</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
EOF

echo "== with a session bus =="
dbus-run-session --config-file="$work/session.conf" -- "$probe"
echo
echo "== without a session bus =="
"$probe" --no-bus
