#!/usr/bin/env bash
# Builds the Linux client (PipeWire, real-time audio threads) in Docker, on the oldest
# targeted Ubuntu (see Dockerfile, `linux-client` stage), and copies it into
# dist/clients/nmp-client-linux-<arch>, where nmp-server offers it for download, with the
# credits of the captured amps it contains.
# Works from Linux, macOS and Windows (Git Bash): only Docker is needed.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/docker-build-args.sh

out=dist/.linux-client
rm -rf "$out"
docker build ${docker_build_args[@]+"${docker_build_args[@]}"} \
  --target linux-client-export --output "$out" .
mkdir -p dist/clients
for f in "$out"/nmp-client-*; do
  cp "$f" dist/clients/
  echo "Packaged dist/clients/$(basename "$f")"
done
rm -rf "$out"