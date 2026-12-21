#!/bin/sh
# Installs WinPlayer for the current user: the program into ~/.local/bin, the
# menu entry and the icons into $XDG_DATA_HOME (~/.local/share). Needs no root.
# Run it again to repair or update an installation; uninstall.sh undoes it.
set -eu
here=$(cd -- "$(dirname -- "$0")" && pwd)
: "${HOME:?HOME is not set}"
bin=$HOME/.local/bin
share=${XDG_DATA_HOME:-$HOME/.local/share}
nl='
'
case $bin in *"$nl"*) echo "install: the home folder's name has a line break" >&2; exit 1 ;; esac

# Copies a file into place in one step, so a running WinPlayer is not disturbed.
put() { # mode source destination
    mkdir -p -- "$(dirname -- "$3")"
    cp -- "$2" "$3.new"
    chmod "$1" "$3.new"
    mv -f -- "$3.new" "$3"
}

put 755 "$here/winplayer" "$bin/winplayer"
for png in "$here"/icons/*.png; do
    size=$(basename -- "$png" .png)
    put 644 "$png" "$share/icons/hicolor/${size}x$size/apps/winplayer.png"
done

# The menu entry names the program by its full path, because ~/.local/bin is
# not on every desktop's PATH. Exec has two levels of escaping (a quoted
# argument inside a string value) and % codes; TryExec only the first.
exec_path=$(printf '%s\n' "$bin/winplayer" | sed -e 's/[\\"`$]/\\&/g' -e 's/\\/\\\\/g' -e 's/%/%%/g')
try_path=$(printf '%s\n' "$bin/winplayer" | sed -e 's/\\/\\\\/g')
tmp=$(mktemp)
trap 'rm -f -- "$tmp"' EXIT
while IFS= read -r line; do
    case $line in
        Exec=*) printf 'Exec="%s" %%F\n' "$exec_path" ;;
        TryExec=*) printf 'TryExec=%s\n' "$try_path" ;;
        *) printf '%s\n' "$line" ;;
    esac
done <"$here/winplayer.desktop" >"$tmp"
put 644 "$tmp" "$share/applications/winplayer.desktop"

# Tell the desktop; both are optional.
touch -- "$share/icons/hicolor"
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q "$share/applications" || true
fi

echo "WinPlayer is installed: look for it in the applications menu."
case :${PATH:-}: in
    *":$bin:"*) ;;
    *) echo "To start it from a terminal, use $bin/winplayer (that folder is not on your PATH)." ;;
esac
