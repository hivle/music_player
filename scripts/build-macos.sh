#!/usr/bin/env bash
# Builds WinPlayer.app for Apple silicon and Intel in one, signs it ad hoc and
# packs it with its README. Runs on a Mac with Xcode's command line tools:
#   rustup target add aarch64-apple-darwin x86_64-apple-darwin
#   scripts/build-macos.sh     ->  target/dist/winplayer-<version>-macos.zip
#                                  (inside: WinPlayer.app and README.txt)
# Options:
#   --host-only    only for this Mac's processor (quicker, for a test)
#   --bin FILE     pack this program instead of building one (for tests)
# Fails if the package holds a build path or the repository's address, or if the
# program links to a library that is not part of macOS.
#
# (Written for bash 3.2, which macOS has.)
set -euo pipefail
cd "$(dirname "$0")/.."
# shellcheck source=scripts/release-lib.sh
. scripts/release-lib.sh

# The oldest macOS for both processors: the first one for Apple silicon.
MINIMUM=11.0

die() { echo "build-macos: $*" >&2; exit 1; }
bin="" host_only=""
while [ $# -gt 0 ]; do
    case "$1" in
        --host-only) host_only=1 ;;
        --bin) [ $# -ge 2 ] || die "--bin needs a file"; bin="$2"; shift ;;
        *) die "unknown option $1" ;;
    esac
    shift
done
for tool in lipo otool codesign ditto python3; do
    command -v "$tool" >/dev/null || die "'$tool' is missing (a Mac with Xcode's command line tools has it)"
done

target="${CARGO_TARGET_DIR:-target}"
version="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)"
[ -n "$version" ] || die "no version in Cargo.toml"
dist="$target/dist"
name="winplayer-$version-macos"
mkdir -p "$dist"
work="$(mktemp -d "$dist/work.XXXXXX")"
trap 'rm -rf -- "${work:?}"' EXIT

if [ -z "$bin" ]; then
    # Read by rustc, and by the C compiler if a build script runs one.
    export MACOSX_DEPLOYMENT_TARGET=$MINIMUM
    triples="aarch64-apple-darwin x86_64-apple-darwin"
    [ -z "$host_only" ] || triples="$(rustc -vV | sed -n 's/^host: //p')"
    set --
    for triple in $triples; do
        build_release "$triple" -p winplayer --bin WinPlayer
        set -- "$@" "$target/$triple/release/WinPlayer"
    done
    bin="$work/program"
    lipo -create -output "$bin" "$@"
fi
lipo -info "$bin"

app="$work/$name/WinPlayer.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "$bin" "$app/Contents/MacOS/WinPlayer"
fill() { sed -e "s/@VERSION@/$version/g" -e "s/@MINIMUM@/$MINIMUM/g" "$1" >"$2"; chmod 644 "$2"; }
fill packaging/macos/Info.plist "$app/Contents/Info.plist"
install -m 644 packaging/macos/WinPlayer.icns "$app/Contents/Resources/"
printf 'APPL????' >"$app/Contents/PkgInfo"
# The system shows its own dialogs in a language the bundle has.
for l in en zh-Hans zh-Hant; do mkdir "$app/Contents/Resources/$l.lproj"; done
! command -v plutil >/dev/null || plutil -lint "$app/Contents/Info.plist"

# Lines like "<tab>/usr/lib/libSystem.B.dylib (compatibility ...)", for each
# processor after a line with the program's name.
libs="$(otool -L "$app/Contents/MacOS/WinPlayer" | sed -n 's/^[[:space:]]\{1,\}\([^ ]*\) (.*/\1/p' | sort -u)"
[ -n "$libs" ] || die "cannot tell what the program links to"
extra="$(echo "$libs" | grep -v -e '^/usr/lib/' -e '^/System/Library/' || true)"
[ -z "$extra" ] || die "the program links to libraries that are not part of macOS: $(echo "$extra" | xargs)"

# Without a certificate ("-"): Apple silicon runs no unsigned program at all.
codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict --verbose=2 "$app"
fill packaging/macos/README.txt "$work/$name/README.txt"
check_leaks "$work/$name"

ditto -c -k --norsrc --keepParent "$work/$name" "$work/package"
mv -f "$work/package" "$dist/$name.zip"
ls -l "$dist/$name.zip"
