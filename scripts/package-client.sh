#!/usr/bin/env bash
# Builds the release client for this machine and copies it into dist/clients as
# nmp-client-<os>-<arch>[.exe], where nmp-server offers it for download (natively,
# or baked into the Docker image). Linux, macOS and Windows (Git Bash).
# Build prerequisites (MSVC + LLVM + ASIO SDK on Windows, ALSA headers on Linux): see README.
set -euo pipefail
cd "$(dirname "$0")/.."

ext=""
case "$(uname -s)" in
  Darwin) os=macos ;;
  Linux) os=linux ;;
  MINGW* | MSYS* | CYGWIN*)
    os=windows
    ext=.exe
    # bindgen (ASIO bindings) needs libclang: use the default LLVM install if unset.
    if [ -z "${LIBCLANG_PATH:-}" ] && [ -f "/c/Program Files/LLVM/bin/libclang.dll" ]; then
      export LIBCLANG_PATH='C:\Program Files\LLVM\bin'
    fi
    # Steinberg ASIO SDK: asio-sys's own download/extraction (PowerShell, %TEMP%) is
    # fragile, so keep one copy in %LOCALAPPDATA%\ASIOSDK and point CPAL_ASIO_DIR to it.
    if [ -z "${CPAL_ASIO_DIR:-}" ]; then
      sdk="$(cygpath -u "$LOCALAPPDATA")/ASIOSDK"
      if [ ! -d "$sdk/common" ]; then
        echo "Downloading the Steinberg ASIO SDK into $sdk"
        zip="$(mktemp -d)/asiosdk.zip"
        curl -fsSL -A "Mozilla/5.0" -o "$zip" https://www.steinberg.net/asiosdk
        unzip -q -o "$zip" -d "$(dirname "$sdk")"
        rm -f "$zip"
      fi
      CPAL_ASIO_DIR="$(cygpath -w "$sdk")"
      export CPAL_ASIO_DIR
    fi
    # ASIO SDK 2.3.5+ includes "host/pc/asiolist.h" (relative to the SDK root), but
    # asio-sys 0.4 only adds host/, common/ and host/pc/ to the include path: add the
    # root for both the C++ helper (cc-rs reads CXXFLAGS) and bindgen.
    asio_root="${CPAL_ASIO_DIR//\\//}"
    case "$asio_root" in
      *' '*) echo "warning: the ASIO SDK path contains spaces ($asio_root); set CPAL_ASIO_DIR to a path without spaces if the build cannot find asiolist.h" >&2 ;;
    esac
    export CXXFLAGS="${CXXFLAGS:-} -I$asio_root"
    # bindgen parses the MSVC headers with the installed LLVM, which may be older than
    # what a newer MSVC STL requires (error STL1000); bindgen only reads declarations,
    # the C++ helper itself is still compiled by MSVC.
    export BINDGEN_EXTRA_CLANG_ARGS="${BINDGEN_EXTRA_CLANG_ARGS:-} -I$asio_root -D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH"
    ;;
  *) os=other ;;
esac

# Optional cross target (Rust triple), e.g. TARGET=x86_64-apple-darwin builds the Intel
# Mac client on Apple Silicon (rustup target add x86_64-apple-darwin first).
if [ -n "${TARGET:-}" ]; then
  cargo build --release --locked -p nmp-client --target "$TARGET"
  triple="$TARGET"
  bin="target/$TARGET/release/nmp-client$ext"
else
  cargo build --release --locked -p nmp-client
  triple=$(rustc -vV | sed -n 's/^host: //p')
  bin="target/release/nmp-client$ext"
fi

# Architecture from the Rust triple, e.g. "x86_64-pc-windows-msvc" -> "x86_64".
arch=${triple%%-*}
dest="dist/clients/nmp-client-$os-$arch$ext"
mkdir -p dist/clients
cp "$bin" "$dest"
echo "Packaged $dest"

# Authors and licences of the captured amps inside the client: they must go wherever it goes.
# The name makes every package take it, and nmp-server not offer it as a client.
amps=crates/nmp-client/amps
cat "$amps/CREDITS.txt" "$amps/MIT-RiffSmith.txt" "$amps/GPL-3.0.txt" \
  > dist/clients/nmp-client-credits.txt