#!/usr/bin/env bash
# Checks a directory of release assets: all four binaries and their .sha256 files exist, are not
# empty, and every checksum matches. Used by the release workflow before it publishes, and
# usable by hand on downloaded assets.
# Usage: scripts/verify-release-assets.sh <dir>
set -euo pipefail

dir="${1:?usage: verify-release-assets.sh <dir>}"
names="aperio-linux-x86_64 aperio-linux-arm64 aperio-macos-arm64 aperio-macos-x86_64"

if command -v sha256sum > /dev/null; then
  check() { sha256sum -c "$1"; }
else
  check() { shasum -a 256 -c "$1"; }
fi

missing=0
for n in $names; do
  for f in "$n" "$n.sha256"; do
    if [ ! -s "$dir/$f" ]; then
      echo "FAILED: missing or empty release asset: $f" >&2
      missing=1
    fi
  done
done
[ "$missing" = 0 ] || exit 1

extra="$(cd "$dir" && ls | grep -v -x -F -e aperio-linux-x86_64 -e aperio-linux-x86_64.sha256 -e aperio-linux-arm64 -e aperio-linux-arm64.sha256 -e aperio-macos-arm64 -e aperio-macos-arm64.sha256 -e aperio-macos-x86_64 -e aperio-macos-x86_64.sha256 || true)"
if [ -n "$extra" ]; then
  echo "FAILED: unexpected files in $dir: $extra" >&2
  exit 1
fi

for n in $names; do
  (cd "$dir" && check "$n.sha256")
done
echo "all four binaries and their checksums are present and match"
