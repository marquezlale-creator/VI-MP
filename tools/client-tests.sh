#!/bin/sh
# The client's tests that need no game and no Windows (the pure parts of client/*.h), built with the
# local C++ compiler and run from the repo's root. CI runs this on Linux; on Windows, CMake builds them (client/).
#   tools/client-tests.sh [c++ compiler, default c++]
set -eu
cxx="${1:-c++}"
root="$(cd "$(dirname "$0")/.." && pwd)"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
cd "$root"
fail=0
for t in follow interp netlost anim jitter pending logup aim arm outfit combat sha256 filecache status; do
    "$cxx" -std=c++20 -O1 -Wall -Iclient "client/${t}_test.cpp" -o "$out/$t"
    if "$out/$t" > "$out/$t.log" 2>&1 && ! grep -q '^FAIL' "$out/$t.log"; then
        echo "ok   ${t}_test"
    else
        echo "FAIL ${t}_test"
        grep '^FAIL' "$out/$t.log" || tail -20 "$out/$t.log"
        fail=1
    fi
done
exit $fail
