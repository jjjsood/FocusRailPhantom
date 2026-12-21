#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Usage: tools/package.sh [tag]
#
# Packs the release build for this system into target/dist/. The archive's
# README links to the tag `v<the version>`, so a tag has to be that.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)"
[ -n "$version" ] || { echo "package: no version in Cargo.toml" >&2; exit 1; }
tag="${1:-}"
if [ -n "$tag" ] && [ "$tag" != "v$version" ]; then
  echo "package: the tag $tag is not v$version, the version in Cargo.toml" >&2
  exit 2
fi

exe=
case "$(uname -s)" in
  Linux) os=linux ;;
  Darwin) os=macos ;;
  MINGW* | MSYS*) os=windows exe=.exe ;;
  *) echo "package: unknown system $(uname -s)" >&2; exit 1 ;;
esac
case "$(uname -m)" in
  x86_64) arch=x86_64 ;;
  arm64 | aarch64) arch=arm64 ;;
  *) echo "package: unknown processor $(uname -m)" >&2; exit 1 ;;
esac

cargo build --release --locked -p focusrailphantom-cli

name="focusrailphantom-$version-$os-$arch"
dist=target/dist
rm -rf "${dist:?}"
mkdir -p "$dist/$name"
cp "${CARGO_TARGET_DIR:-target}/release/focusrailphantom-cli$exe" \
  LICENSE docs/example_client.py "$dist/$name/"
# The program holds the scene, so its licence and credits travel with it.
scene=crates/focusrailphantom/scenes/cicindela_campestris_front
cp "$scene/LICENSE" "$dist/$name/scene-LICENSE.txt"
cp "$scene/ATTRIBUTION.txt" "$dist/$name/scene-ATTRIBUTION.txt"
# The archive holds no docs/ and no crates/, so those links go to the repository.
sed -E -e "s#\]\(docs/images/#](https://raw.githubusercontent.com/jjjsood/FocusRailPhantom/v$version/docs/images/#g" \
    -e "s#\]\((docs|crates)/#](https://github.com/jjjsood/FocusRailPhantom/blob/v$version/\1/#g" \
  README.md >"$dist/$name/README.md"
if [ "$os" = windows ]; then
  (cd "$dist" && python -m zipfile -c "$name.zip" "$name")
  archive="$dist/$name.zip"
else
  tar -C "$dist" -czf "$dist/$name.tar.gz" "$name"
  archive="$dist/$name.tar.gz"
fi
rm -rf "${dist:?}/$name"
echo "$archive"
