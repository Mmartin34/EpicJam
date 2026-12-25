#!/usr/bin/env bash
# Native Linux server package: dist/epicjam-server-linux-<arch>.tar.gz with the static
# server, a minimal static ffmpeg, the client binaries of dist/clients, a hardened
# systemd unit and install.sh. Runs on any Linux distribution with Docker (no
# dependency); built for the host architecture, so `ARCH` labels a foreign one
# (the ARM64 workflow runs it on an ARM runner with ARCH=aarch64).
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/docker-build-args.sh

out=dist/.server
rm -rf "$out"
docker build ${docker_build_args[@]+"${docker_build_args[@]}"} \
  --target server-export --output "$out" .

arch=${ARCH:-x86_64}
pkg=dist/.pkg/epicjam
rm -rf dist/.pkg
mkdir -p "$pkg/bin" "$pkg/clients"
cp "$out/nmp-server" "$out/ffmpeg" "$pkg/bin/"
chmod 755 "$pkg/bin/"*
find dist/clients -maxdepth 1 -type f -name 'nmp-client-*' -exec cp {} "$pkg/clients/" \;
cp packaging/linux/epicjam.service packaging/linux/epicjam.env packaging/linux/install.sh "$pkg/"
chmod 755 "$pkg/install.sh"

version="${EPICJAM_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)}"
tarball="dist/epicjam-server-$version-linux-$arch.tar.gz"
tar --owner=0 --group=0 -czf "$tarball" -C dist/.pkg epicjam
rm -rf "$out" dist/.pkg
echo "Packaged $tarball"
echo "On the server: tar xzf $(basename "$tarball") && sudo ./epicjam/install.sh"