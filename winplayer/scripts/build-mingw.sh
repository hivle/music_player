#!/usr/bin/env bash
# Cross-compile WinPlayer.exe for 64-bit Windows from Linux with MinGW-w64.
#
#   sudo apt install g++-mingw-w64-x86-64-posix cmake curl
#   winplayer/scripts/build-mingw.sh            # → build-win/WinPlayer.exe
#
# TagLib 1.13.1 is fetched from the Ubuntu source archive and built statically
# once (cached in build-deps/). Output exe depends only on Windows system DLLs.
set -euo pipefail
HERE="$(cd "$(dirname "$0")/.." && pwd)"
DEPS="${WP_DEPS_DIR:-$HERE/build-deps}"
OUT="${WP_BUILD_DIR:-$HERE/build-win}"
TYPE="${WP_BUILD_TYPE:-Release}"
mkdir -p "$DEPS"

TOOLCHAIN="$DEPS/mingw-toolchain.cmake"
cat > "$TOOLCHAIN" <<'EOF'
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_C_COMPILER x86_64-w64-mingw32-gcc-posix)
set(CMAKE_CXX_COMPILER x86_64-w64-mingw32-g++-posix)
set(CMAKE_RC_COMPILER x86_64-w64-mingw32-windres)
set(CMAKE_FIND_ROOT_PATH /usr/x86_64-w64-mingw32)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY BOTH)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE BOTH)
set(CMAKE_FIND_ROOT_PATH_MODE_PACKAGE BOTH)
EOF

PREFIX="$DEPS/prefix"
if [ ! -f "$PREFIX/lib/libtag.a" ]; then
    echo "== building TagLib (static, MinGW)"
    mkdir -p "$DEPS/src"
    if [ ! -d "$DEPS/src/taglib-1.13.1" ]; then
        curl -fsSL http://archive.ubuntu.com/ubuntu/pool/main/t/taglib/taglib_1.13.1.orig.tar.gz | tar xz -C "$DEPS/src"
    fi
    cmake -S "$DEPS/src/taglib-1.13.1" -B "$DEPS/build-taglib" -DCMAKE_TOOLCHAIN_FILE="$TOOLCHAIN" \
        -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$PREFIX" -DBUILD_SHARED_LIBS=OFF \
        -DBUILD_TESTING=OFF -DBUILD_EXAMPLES=OFF -DBUILD_BINDINGS=OFF \
        -DCMAKE_DISABLE_FIND_PACKAGE_ZLIB=ON -Wno-dev >/dev/null
    cmake --build "$DEPS/build-taglib" -j"$(nproc)" >/dev/null
    cmake --install "$DEPS/build-taglib" >/dev/null
fi

echo "== building WinPlayer ($TYPE)"
STRIP="-s"
[ "$TYPE" = Release ] || STRIP=""   # keep symbols for winedbg backtraces
PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig" PKG_CONFIG_SYSROOT_DIR= \
cmake -S "$HERE" -B "$OUT" -DCMAKE_TOOLCHAIN_FILE="$TOOLCHAIN" -DCMAKE_BUILD_TYPE="$TYPE" \
    -DCMAKE_PREFIX_PATH="$PREFIX" -DWP_BUILD_TESTS=OFF \
    -DCMAKE_CXX_FLAGS="-DTAGLIB_STATIC -I$PREFIX/include" \
    -DCMAKE_EXE_LINKER_FLAGS="-static -static-libgcc -static-libstdc++ $STRIP" >/dev/null
cmake --build "$OUT" -j"$(nproc)" 2>&1 | grep -Ev "^\[|^$" || true
test -f "$OUT/WinPlayer.exe" && ls -la "$OUT/WinPlayer.exe"
