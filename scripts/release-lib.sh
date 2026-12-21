# shellcheck shell=bash
# Shared by build-win.sh and build-linux.sh (source it, do not run it):
#   build_release TARGET-TRIPLE [cargo arguments]   release build without local paths
#   check_leaks FILE-OR-FOLDER...                   fails if a file names a person,
#                                                   the repository or a build path

release_home="${HOME%/}"
release_cargo="${CARGO_HOME:-$release_home/.cargo}"
release_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
release_sysroot="$(rustc --print sysroot)"

# Panic messages hold source paths; rustc rewrites them. The last matching
# prefix wins, so the general one comes first. The flags are given with
# --config, which cargo joins to the target's own rustflags in
# .cargo/config.toml (+crt-static); RUSTFLAGS would replace those.
build_release() {
    local triple=$1 flags="" pair; shift
    for pair in "$release_home=/home" "$release_cargo=/cargo" "$release_sysroot=/rust" "$release_root=/src"; do
        case "$pair" in *[\'\\]*) echo "a build path holds a quote or a backslash: $pair" >&2; return 1 ;; esac
        flags+="'--remap-path-prefix=$pair', "
    done
    (
        unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS
        cargo build --release --target "$triple" --config "target.$triple.rustflags=[$flags]" "$@"
    )
}

# Looks for each string as UTF-8 and as UTF-16LE (Windows resources), and in
# file names. Case-insensitive.
check_leaks() {
    python3 - "$release_home/" "$release_cargo/" "$release_root/" "$release_sysroot/" "$@" <<'PY'
import os, sys
needles = ["github.com/hivle", "hivle"] + sys.argv[1:5]
files = []
for top in sys.argv[5:]:
    if not os.path.lexists(top):
        sys.exit(f"leak check: {top} does not exist")
    if os.path.isdir(top):
        for d, dirs, names in os.walk(top):
            files += [os.path.join(d, n) for n in dirs + names]
    else:
        files.append(top)
bad = 0
for f in files:
    data = os.path.basename(f).encode("utf-8", "surrogateescape") + b"\n"
    if os.path.islink(f):
        data += os.fsencode(os.readlink(f))
    elif os.path.isfile(f):
        with open(f, "rb") as h:
            data += h.read()
    data = data.lower()
    for n in dict.fromkeys(needles):
        for enc in ("utf-8", "utf-16-le"):
            at = data.find(n.lower().encode(enc))
            if n != "/" and at >= 0:
                near = data[max(0, at - 20):at + 80].decode("latin-1")
                print(f"leak check: {f} contains {n!r} ({enc}): {near!r}", file=sys.stderr)
                bad = 1
sys.exit(bad)
PY
}
