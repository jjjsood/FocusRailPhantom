#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Usage: tools/smoke-package.sh <archive>
#
# Runs the packed example client against the packed program, its scene
# downloaded from this checkout.
set -euo pipefail
[ $# -eq 1 ] || { echo "usage: tools/smoke-package.sh <archive>" >&2; exit 2; }
archive="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

fail() {
  echo "smoke: $*" >&2
  exit 1
}

scenes="$repo/crates/focusrailphantom/scenes"
python="${PYTHON:-python3}"
case "$(uname -s)" in
  MINGW* | MSYS*)
    scenes="/$(cygpath -m "$scenes")"
    python="${PYTHON:-python}"
    ;;
esac

work="$(mktemp -d)"
server=
cleanup() {
  if [ -n "$server" ]; then
    kill "$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT

mkdir "$work/unpack" "$work/run"
case "$archive" in
  *.zip) "$python" -m zipfile -e "$archive" "$work/unpack" ;;
  *) tar -C "$work/unpack" -xzf "$archive" ;;
esac
unpacked=("$work"/unpack/*)
[ ${#unpacked[@]} -eq 1 ] || fail "the archive holds more than one top folder"
folder="${unpacked[0]}"
program="$folder/focusrailphantom-cli"
[ ! -f "$program.exe" ] || program="$program.exe"
for file in scene-LICENSE.txt scene-ATTRIBUTION.txt; do
  [ -s "$folder/$file" ] || fail "$file is not in the archive"
done

cd "$work/run"
FOCUSRAILPHANTOM_SCENE_URL="file://$scenes" "$program" serve --port 0 \
  </dev/null >"$work/serve.out" 2>"$work/serve.err" &
server=$!
for _ in $(seq 600); do
  grep -q '^listening on ' "$work/serve.out" && break
  kill -0 "$server" 2>/dev/null || break
  sleep 0.2
done
cat "$work/serve.err" "$work/serve.out"
port="$(sed -n 's/^listening on 127\.0\.0\.1:\([0-9]*\) .*/\1/p' "$work/serve.out")"
[ -n "$port" ] || fail "the program is not listening"

for file in scene.json image.png depth.f32 LICENSE ATTRIBUTION.txt; do
  [ -s "$folder/scenes/cicindela_campestris_front/$file" ] ||
    fail "$file is not beside the program"
done

"$python" "$folder/example_client.py" --port "$port" --out "$work/photos"
for photo in "$work/photos/shot_0001.png" "$work/photos/shot_0002.png"; do
  [ "$(head -c 4 "$photo" | tail -c 3)" = PNG ] || fail "$photo is no PNG"
done

case "$(uname -s)" in
  Linux)
    echo "highest glibc symbol: $(objdump -T "$program" |
      grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -n 1)"
    ;;
  Darwin) file "$program" ;;
esac
echo "smoke: ok"
