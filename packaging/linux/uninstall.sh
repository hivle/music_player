#!/bin/sh
# Removes what install.sh installed for the current user. Your music is never
# touched. Settings, playlists and history (~/.config/winplayer) stay, unless
# you ask for them to go too:
#   ./uninstall.sh          the program, its menu entry and icons
#   ./uninstall.sh --data   also the data; shows what goes and asks first
#   ./uninstall.sh --data --yes   the same without asking
# (The app itself can do this too: Options, "Uninstall WinPlayer...".)
set -eu
data_too=; yes=
for arg; do
    case $arg in
        --data) data_too=1 ;;
        --yes) yes=1 ;;
        *) sed -n '2,8s/^# \{0,1\}//p' "$0"; [ "$arg" = --help ] || exit 2; exit 0 ;;
    esac
done
: "${HOME:?HOME is not set}"
bin=$HOME/.local/bin/winplayer
share=${XDG_DATA_HOME:-$HOME/.local/share}
case ${XDG_CONFIG_HOME:-} in /*) config=$XDG_CONFIG_HOME ;; *) config=$HOME/.config ;; esac
data=${WP_DATA_DIR:-$config/winplayer}

# Deletes what the app writes, and only that: the same names as in
# crates/winplayer/src/uninstall/mod.rs. Links and unknown files stay, and
# with them the folder.
own_files() { # prints them, one per line
    for f in settings.ini history.m3u8 history.times.txt queue.m3u8 library.rs.idx \
        tagcache.rs.txt loudness.txt library.idx tagcache.txt; do
        printf '%s\n' "$f" "$f.tmp"
    done
    # Lists are called 1, 2, 3 ...; others, and big numbers without a name in
    # the settings, are files the user put there.
    if [ ! -L playlists ]; then
        for f in playlists/*.m3u8 playlists/*.m3u8.tmp; do
            id=${f#playlists/}; id=${id%.tmp}; id=${id%.m3u8}
            case $id in '' | 0?* | *[!0-9]*) continue ;; esac
            [ ${#id} -le 3 ] || grep -q "^playlists\.name\.$id=" settings.ini 2>/dev/null || continue
            printf '%s\n' "$f"
        done
    fi
    if [ ! -L covers ]; then
        for f in covers/*_*.jpg covers/*_*.jpg.tmp; do
            name=${f#covers/}; name=${name%.tmp}; name=${name%.jpg}
            hash=${name%%_*}; px=${name#*_}
            case $hash in *[!0-9a-f]*) continue ;; esac
            case $px in '' | *[!0-9]*) continue ;; esac
            [ ${#hash} -eq 16 ] && printf '%s\n' "$f"
        done
    fi
    return 0
}
existing() { while IFS= read -r f; do if [ -f "$f" ] && [ ! -L "$f" ]; then printf '%s\n' "$f"; fi; done; }

if [ -n "$data_too" ] && [ -d "$data" ]; then
    here=$(cd -- "$data" && pwd -P)
    # A folder that is or holds the home or a music folder is not only ours.
    shared=
    holds() { case "$(cd -- "$1" 2>/dev/null && pwd -P)/" in "$here"/*) shared=1 ;; esac; }
    [ "$here" != / ] || shared=1
    holds "$HOME"
    for d in Desktop Documents Downloads Movies Music Pictures Public Videos .config .local/share; do
        holds "$HOME/$d"
    done
    holds "$config"
    holds "$share"
    folders=$(sed -n 's/^library\.folders=//p' "$data/settings.ini" 2>/dev/null || true)
    while [ -n "$folders" ]; do
        holds "${folders%%|*}"
        case $folders in *'|'*) folders=${folders#*|} ;; *) folders= ;; esac
    done
    if [ -n "$shared" ]; then
        echo "uninstall: $data also holds other things of yours; nothing in it is deleted." >&2
        exit 1
    fi
    not_running() { # also not from another place, or an AppImage
        for exe in /proc/[0-9]*/exe; do
            case $(readlink "$exe" 2>/dev/null || true) in
                "$bin" | */winplayer | */winplayer' (deleted)' | */WinPlayer | */WinPlayer' (deleted)')
                    echo "uninstall: WinPlayer is running. Exit it first (it would save its data again)." >&2
                    exit 1 ;;
            esac
        done
    }
    not_running
    n=$(cd -- "$data" && own_files | existing | wc -l)
    echo "Deletes $((n)) files of WinPlayer in $data:"
    echo "settings, playlists, play history, the library list and covers."
    echo "Your music files are never touched. This cannot be undone."
    if [ -z "$yes" ]; then
        printf 'Delete them? [y/N] '
        read -r answer || answer=
        case $answer in y | Y | yes | YES) ;; *) echo "Nothing was removed."; exit 1 ;; esac
        not_running
    fi
fi

# (The names beside the program: an update that was cut off left them.)
rm -f -- "$bin" "$bin.update-part" "$bin.update" "$bin.before-update" \
    "$share/applications/winplayer.desktop" \
    "$share"/icons/hicolor/*/apps/winplayer.png
[ ! -d "$share/icons/hicolor" ] || touch -- "$share/icons/hicolor"
if [ -d "$share/applications" ] && command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q "$share/applications" || true
fi

if [ -z "$data_too" ]; then
    echo "WinPlayer is removed. Your settings and playlists are still in $data"
    echo "(./uninstall.sh --data removes them too)."
    exit 0
fi
# (An empty file that says whether the app runs.)
[ -z "${XDG_RUNTIME_DIR:-}" ] || rm -f -- "$XDG_RUNTIME_DIR/winplayer.lock"
if [ -d "$data" ]; then
    (cd -- "$data" && list=$(own_files | existing) && printf '%s\n' "$list" |
        while IFS= read -r f; do [ -z "$f" ] || rm -f -- "$f"; done) || true
    for d in "$data/playlists" "$data/covers" "$data"; do
        [ -L "$d" ] || rmdir -- "$d" 2>/dev/null || true
    done
fi
if [ -d "$data" ]; then
    echo "WinPlayer is removed. This is still in $data (not WinPlayer's, or it could not be deleted):"
    ls -A -- "$data"
else
    echo "WinPlayer and its data are removed."
fi
