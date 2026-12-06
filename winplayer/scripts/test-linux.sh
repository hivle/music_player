#!/usr/bin/env bash
# Build the portable core + unit tests natively on Linux and run them.
#   sudo apt install g++ cmake libtag1-dev pkg-config
#   winplayer/scripts/test-linux.sh            # all tests
#   winplayer/scripts/test-linux.sh test_lrc   # one test
set -euo pipefail
HERE="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${WP_TEST_BUILD_DIR:-$HERE/build-tests}"
cmake -S "$HERE" -B "$OUT" -DCMAKE_BUILD_TYPE=Debug -DWP_BUILD_TESTS=ON \
      -DCMAKE_CXX_FLAGS="-fsanitize=address,undefined -fno-omit-frame-pointer" >/dev/null
if [ $# -gt 0 ]; then
    cmake --build "$OUT" -j"$(nproc)" --target "$@"
    for t in "$@"; do (cd "$OUT" && WP_DATA_DIR="$OUT/data" "./$t"); done
else
    cmake --build "$OUT" -j"$(nproc)"
    (cd "$OUT" && WP_DATA_DIR="$OUT/data" ctest --output-on-failure)
fi
