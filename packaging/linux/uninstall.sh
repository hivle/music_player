#!/bin/sh
# Removes what install.sh installed for the current user. Your settings,
# playlists and history (~/.config/winplayer) and your music stay.
set -eu
: "${HOME:?HOME is not set}"
share=${XDG_DATA_HOME:-$HOME/.local/share}
rm -f -- "$HOME/.local/bin/winplayer" "$share/applications/winplayer.desktop" \
    "$share"/icons/hicolor/*/apps/winplayer.png
[ ! -d "$share/icons/hicolor" ] || touch -- "$share/icons/hicolor"
if [ -d "$share/applications" ] && command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q "$share/applications" || true
fi
echo "WinPlayer is removed. Your settings and playlists are still in ${XDG_CONFIG_HOME:-$HOME/.config}/winplayer."
