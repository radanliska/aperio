#!/usr/bin/env bash
# Builds the Linux x86_64 image (aperio:dev) and extracts the standalone static binary to
# dist/aperio-linux-x86_64 (+ .sha256). Everything runs inside Docker (BuildKit); nothing
# is installed on the host. Needs a running Docker daemon (on macOS: `colima start`).
#
# Usage: scripts/build-linux.sh [image-tag]     (default tag: aperio:dev)
set -euo pipefail

cd "$(dirname "$0")/.."
TAG="${1:-aperio:dev}"
PLATFORM=linux/amd64
DOCKERFILE=docker/Dockerfile

echo ">> building image ${TAG} (${PLATFORM})"
docker buildx build --platform "${PLATFORM}" -f "${DOCKERFILE}" --target runtime --load -t "${TAG}" .

echo ">> extracting the standalone binary from the image"
mkdir -p dist
cid="$(docker create --platform "${PLATFORM}" "${TAG}")"
trap 'docker rm -f "${cid}" >/dev/null 2>&1 || true' EXIT
docker cp "${cid}:/usr/local/bin/aperio" dist/aperio-linux-x86_64
chmod 755 dist/aperio-linux-x86_64

# Portable checksum file (relative name, works with `sha256sum -c` and `shasum -a 256 -c`).
(cd dist && { sha256sum aperio-linux-x86_64 2>/dev/null || shasum -a 256 aperio-linux-x86_64; } \
  > aperio-linux-x86_64.sha256)

echo ">> done"
ls -l dist/aperio-linux-x86_64 dist/aperio-linux-x86_64.sha256
cat dist/aperio-linux-x86_64.sha256
docker image ls "${TAG}"
