#!/bin/sh
# Run the NNS registrar on a VPS.
#   curl -fsSL https://raw.githubusercontent.com/nocktoshi/nns/main/install.sh | sudo sh
#
# This pulls the published image. The image build seals the kernel.
# Building from source still needs JOCK_READ_TOKEN. The name log stays in /var/lib/nns.

set -eu

IMAGE="${NNS_IMAGE:-ghcr.io/nocktoshi/nns:latest}"
NAME="${NNS_NAME:-nns}"
PORT="${NNS_PORT:-8088}"
BIND="${NNS_BIND:-127.0.0.1}"
DATA="${NNS_DATA:-/var/lib/nns}"
CHAIN="${NNS_CHAIN_ENDPOINT:-https://rpc.nockchain.net}"

if [ "$(id -u)" -ne 0 ]; then
  echo "Run this as root: curl -fsSL https://raw.githubusercontent.com/nocktoshi/nns/main/install.sh | sudo sh" >&2
  exit 1
fi

if ! command -v docker >/dev/null 2>&1; then
  echo "Installing Docker..."
  curl -fsSL https://get.docker.com | sh
fi

mkdir -p "$DATA"

echo "Pulling ${IMAGE}..."
if ! docker pull "$IMAGE"; then
  echo "Could not pull ${IMAGE}." >&2
  echo "The published image is built from the kernel jam in this repo." >&2
  echo "Set NNS_IMAGE if you were given a different name." >&2
  exit 1
fi

if docker ps -a --format '{{.Names}}' | grep -qx "$NAME"; then
  docker stop -t 30 "$NAME" >/dev/null || true
  docker rm "$NAME" >/dev/null
fi

docker run -d \
  --name "$NAME" \
  --restart unless-stopped \
  -p "${BIND}:${PORT}:8080" \
  -v "${DATA}:/data" \
  -e NNS_CHAIN_ENDPOINT="$CHAIN" \
  "$IMAGE" >/dev/null

echo "Waiting for the registrar..."
i=0
while [ "$i" -lt 60 ]; do
  if command -v curl >/dev/null 2>&1; then
    curl -fsS "http://${BIND}:${PORT}/health" >/dev/null 2>&1 && break
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O /dev/null "http://${BIND}:${PORT}/health" && break
  else
    docker inspect -f '{{.State.Running}}' "$NAME" | grep -qx true && break
  fi
  i=$((i + 1))
  sleep 1
done

if [ "$i" -eq 60 ]; then
  echo "The container started, but /health did not answer." >&2
  docker logs "$NAME" >&2 || true
  exit 1
fi

echo "Registrar is up."
echo "  health:  http://${BIND}:${PORT}/health"
echo "  log:     ${DATA}/.nns-data/log.jsonl"
echo "It listens on ${BIND}:${PORT}. Put nginx, or another reverse proxy, on port 80 and proxy to that address."
echo "The name log is on disk. Re-run this script to update the container."
