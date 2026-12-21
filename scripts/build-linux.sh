#!/usr/bin/env bash
# Builds WinPlayer for Linux and packs it (program, menu entry, icons, install
# scripts, README):
#   sudo apt install libasound2-dev pkg-config binutils
#   scripts/build-linux.sh     ->  target/dist/winplayer-<version>-linux-<arch>.tar.gz
# Options:
#   --appimage         also target/dist/WinPlayer-<version>-<arch>.AppImage (x86_64;
#                      needs mksquashfs: apt install squashfs-tools). The AppImage
#                      runtime is downloaded once, from a fixed release, and its
#                      SHA-256 is checked; WP_APPIMAGE_RUNTIME=file avoids the download.
#   --max-glibc X.Y    fail if the program needs a newer glibc than X.Y
#   --bin FILE         pack this program instead of building one (for tests)
# Fails if the package holds a build path or the repository's address, or if the
# program links to a library that a desktop may not have.
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=scripts/release-lib.sh
. scripts/release-lib.sh

RUNTIME_URL=https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
# Everything else (X11, D-Bus, ...) is loaded at run time or spoken directly.
ALLOWED_LIBS='^(libc|libm|libdl|libpthread|librt|libgcc_s|libasound|ld-linux-[a-z0-9_-]+)\.so\.[0-9]+$'

die() { echo "build-linux: $*" >&2; exit 1; }
appimage="" max_glibc="" bin=""
while [ $# -gt 0 ]; do
    case "$1" in
        --appimage) appimage=1 ;;
        --max-glibc) max_glibc="${2:?--max-glibc needs a version}"; shift ;;
        --bin) bin="$(realpath -- "${2:?--bin needs a file}")"; shift ;;
        *) die "unknown option $1" ;;
    esac
    shift
done

triple="$(rustc -vV | sed -n 's/^host: //p')"
arch="${triple%%-*}"
target="$(realpath -m -- "${CARGO_TARGET_DIR:-target}")"
version="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)"
[ -n "$version" ] || die "no version in Cargo.toml"
if [ -z "$bin" ]; then
    build_release "$triple" -p winplayer --bin WinPlayer
    bin="$target/$triple/release/WinPlayer"
fi

dist="$target/dist"
name="winplayer-$version-linux-$arch"
mkdir -p "$dist"
work="$(mktemp -d "$dist/work.XXXXXX")"
trap 'rm -rf -- "$work"' EXIT
stage="$work/$name"

mkdir -p "$stage/icons"
install -m 755 "$bin" "$stage/winplayer"
strip --strip-all "$stage/winplayer"
glibc="$(objdump -T "$stage/winplayer" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -n 1 | cut -d_ -f2)"
[ -n "$glibc" ] || die "cannot tell which glibc the program needs"
libs="$(objdump -p "$stage/winplayer" | awk '$1 == "NEEDED" { print $2 }')"
echo "build-linux: needs glibc $glibc and: $(echo "$libs" | xargs)"
extra="$(grep -vE "$ALLOWED_LIBS" <<<"$libs" || true)"
[ -z "$extra" ] || die "the program links to unexpected libraries: $(echo "$extra" | xargs)"
if [ -n "$max_glibc" ] && [ "$(printf '%s\n' "$glibc" "$max_glibc" | sort -V | tail -n 1)" != "$max_glibc" ]; then
    die "the program needs glibc $glibc, more than $max_glibc: build on an older system"
fi

install -m 755 packaging/linux/install.sh packaging/linux/uninstall.sh "$stage/"
install -m 644 packaging/linux/winplayer.desktop "$stage/"
install -m 644 packaging/linux/icons/*.png "$stage/icons/"
sed "s/@GLIBC@/$glibc/" packaging/linux/README.txt >"$stage/README.txt"
chmod 644 "$stage/README.txt"
! command -v desktop-file-validate >/dev/null || desktop-file-validate "$stage/winplayer.desktop"
check_leaks "$stage"

# The same input gives the same package: fixed order, owner and time.
SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2>/dev/null || echo 0)}"
export SOURCE_DATE_EPOCH
tar -C "$work" --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$SOURCE_DATE_EPOCH" \
    -cf - "$name" | gzip -9n >"$work/package"
mv -f "$work/package" "$dist/$name.tar.gz"
ls -l "$dist/$name.tar.gz"

[ -n "$appimage" ] || exit 0
[ "$arch" = x86_64 ] || die "--appimage: only x86_64 has a pinned runtime"
command -v mksquashfs >/dev/null || die "--appimage needs mksquashfs (package squashfs-tools)"
runtime="${WP_APPIMAGE_RUNTIME:-$dist/appimage-runtime-$RUNTIME_SHA256}"
if [ ! -e "$runtime" ]; then
    curl -sSfL --retry 3 -o "$work/runtime" "$RUNTIME_URL"
    mv "$work/runtime" "$runtime"
fi
if ! echo "$RUNTIME_SHA256  $runtime" | sha256sum -c --quiet -; then
    die "$runtime is not the pinned AppImage runtime; delete it"
fi
# The program needs only system libraries, so nothing is bundled.
app="$work/AppDir"
icons="$app/usr/share/icons/hicolor/256x256/apps"
mkdir -p "$app/usr/bin" "$icons"
cp -p "$stage/winplayer" "$app/usr/bin/"
# Launchers that add AppImages to the menu rewrite Exec but may miss TryExec.
grep -v "^TryExec=" "$stage/winplayer.desktop" >"$app/winplayer.desktop"
cp -p "$stage/icons/256.png" "$app/winplayer.png"
cp -p "$stage/icons/256.png" "$icons/winplayer.png"
ln -s winplayer.png "$app/.DirIcon"
ln -s usr/bin/winplayer "$app/AppRun"
mksquashfs "$app" "$work/squashfs" -root-owned -noappend -comp zstd -b 128K -quiet -no-progress
image="$dist/WinPlayer-$version-$arch.AppImage"
cat "$runtime" "$work/squashfs" >"$work/image"
chmod 755 "$work/image"
mv -f "$work/image" "$image"
ls -l "$image"
