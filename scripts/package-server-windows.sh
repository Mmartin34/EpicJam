#!/usr/bin/env bash
# Native Windows server setup: dist/EpicJam-Server-Setup-<version>-windows-x86_64.exe
# (Inno Setup), with the server, a minimal static ffmpeg and every client binary of
# dist/clients (build them first: ./epicjam.sh build). The setup installs the server
# as a background task started at boot, opens the firewall and shows the first admin
# password. See packaging/windows/epicjam-server.iss.
#
# Run from Git Bash on Windows. Needs Rust (MSVC), Inno Setup 7 (or 6.6+, for the dark
# wizard), and Docker to build ffmpeg.exe, unless FFMPEG_EXE points to one (CI builds
# it on Linux). ISCC from the PATH wins over the standard install folders.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/docker-build-args.sh

version="${EPICJAM_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)}"
# Compiled into the server (version shown in the control room).
export EPICJAM_VERSION="$version"
stage=dist/windows-server
rm -rf "$stage"
mkdir -p "$stage/clients"

cargo build --release --locked -p nmp-server
cp target/release/nmp-server.exe "$stage/"

if [ -n "${FFMPEG_EXE:-}" ]; then
  cp "$FFMPEG_EXE" "$stage/ffmpeg.exe"
else
  docker build ${docker_build_args[@]+"${docker_build_args[@]}"} \
    --target ffmpeg-windows-export --output dist/.ffmpeg-windows .
  cp dist/.ffmpeg-windows/ffmpeg.exe "$stage/"
  rm -rf dist/.ffmpeg-windows
fi

find dist/clients -maxdepth 1 -type f -name 'nmp-client-*' -exec cp {} "$stage/clients/" \;
if [ -z "$(ls -A "$stage/clients")" ]; then
  echo "no client in dist/clients: build them first (./epicjam.sh build)" >&2
  exit 1
fi

iscc=$(command -v iscc || true)
# Newest first: the dark wizard needs Inno Setup 6.6+ (Inno Setup 7 recommended).
for candidate in "/c/Program Files/Inno Setup 7/ISCC.exe" \
  "/c/Program Files (x86)/Inno Setup 7/ISCC.exe" \
  "/c/Program Files (x86)/Inno Setup 6/ISCC.exe" \
  "${LOCALAPPDATA:+$(cygpath -u "$LOCALAPPDATA")/Programs/Inno Setup 7/ISCC.exe}" \
  "${LOCALAPPDATA:+$(cygpath -u "$LOCALAPPDATA")/Programs/Inno Setup 6/ISCC.exe}"; do
  if [ -z "$iscc" ] && [ -n "$candidate" ] && [ -f "$candidate" ]; then
    iscc=$candidate
  fi
done
if [ -z "$iscc" ]; then
  echo "Inno Setup not found (winget install --id JRSoftware.InnoSetup.7 -e)" >&2
  exit 1
fi
echo "Using $iscc"
# Keep MSYS from turning /Q and /D... into paths.
MSYS2_ARG_CONV_EXCL='*' "$iscc" /Q "/DAppVersion=$version" packaging/windows/epicjam-server.iss
rm -rf "$stage"
echo "Packaged dist/EpicJam-Server-Setup-$version-windows-x86_64.exe"