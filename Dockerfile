# syntax=docker/dockerfile:1
# EpicJam server image, plus the Linux client it offers for download.
#
# Stages:
# - `ca`           : CA bundle = Alpine's + the optional extra corporate CA (secret). Only
#                    ever bind-mounted during downloads: never in a layer or the history.
# - `build`        : static musl server binary (rust:alpine).
# - `ffmpeg`       : minimal static ffmpeg built from source with only what EpicJam uses
#                    (AC3/E-AC3/WAV/FLAC/MP3/Ogg/M4A decoding, pan + resampling, LAME MP3
#                    and FLAC encoding). A few MB instead of Alpine's ffmpeg package and
#                    its ~100 shared libraries. LGPL build (no GPL component).
# - `ffmpeg-windows`: the same ffmpeg cross-compiled for Windows (MinGW), shipped by the
#                    native Windows server setup.
# - `linux-client` : the musician client for Linux (PipeWire), built on the oldest
#                    targeted Ubuntu so it also runs on newer releases.
# - runtime        : `scratch`: the server, ffmpeg and the client binaries, nothing else
#                    (no shell, no package manager, no libraries to patch).
# - `*-export`     : `docker build --target X --output dist/...` extracts binaries for a
#                    native install (see scripts/package-client-linux.sh, package-server.sh).
#
# Corporate network support (nothing leaks into the final image):
# - `http_proxy`    : Docker predefined build arg (excluded from image history); also used
#                     for HTTPS if `https_proxy` is unset.
# - `extra_ca_cert` : BuildKit secret holding a base64-encoded CA certificate (PEM, PEM
#                     bundle or DER) of a TLS-inspecting proxy (e.g. Zscaler). docker
#                     compose fills it from the EXTRA_CA_CERT environment variable.
# Both are optional: with neither set, the build is a plain build.

ARG UBUNTU_VERSION=26.04
ARG FFMPEG_VERSION=7.1.1
ARG LAME_VERSION=3.100
# What EpicJam asks ffmpeg to do (sequence.rs, recorder.rs): keep this list in sync.
ARG FFMPEG_FEATURES="--disable-everything --disable-autodetect --disable-doc --disable-debug \
 --disable-network --disable-ffplay --disable-ffprobe --disable-avdevice --disable-swscale \
 --enable-swresample --enable-avfilter --enable-static --disable-shared \
 --enable-libmp3lame --enable-protocol=file,pipe \
 --enable-demuxer=ac3,eac3,wav,flac,mp3,ogg,mov,pcm_f32le \
 --enable-decoder=ac3,ac3_fixed,eac3,flac,mp3,mp3float,vorbis,opus,aac,alac,pcm_s16le,pcm_s24le,pcm_s32le,pcm_f32le,pcm_f64le,pcm_u8,pcm_s16be,pcm_s24be \
 --enable-parser=ac3,flac,mpegaudio,aac,vorbis,opus \
 --enable-encoder=libmp3lame,flac,pcm_s16le --enable-muxer=mp3,flac,pcm_s16le \
 --enable-filter=abuffer,abuffersink,aformat,anull,aresample,pan"

FROM alpine:3 AS ca
# PEM input may be a bundle; DER input: its base64 is exactly a PEM body, so it is wrapped.
RUN --mount=type=secret,id=extra_ca_cert set -eu; \
    mkdir /ca; cp /etc/ssl/certs/ca-certificates.crt /ca/bundle.pem; \
    s=/run/secrets/extra_ca_cert; \
    if [ -s "$s" ]; then \
      tr -d ' \r\n' < "$s" | base64 -d > /tmp/extra; \
      if grep -q 'BEGIN CERTIFICATE' /tmp/extra; then cat /tmp/extra >> /ca/bundle.pem; \
      else { echo '-----BEGIN CERTIFICATE-----'; tr -d ' \r\n' < "$s" | fold -w 64; echo; echo '-----END CERTIFICATE-----'; } >> /ca/bundle.pem; fi; \
      rm /tmp/extra; \
    fi; \
    # Empty data directory for the scratch image, owned by the runtime user.
    mkdir -p /rootfs/data /rootfs/tmp && chown 10001:10001 /rootfs/data && chmod 1777 /rootfs/tmp

FROM rust:1-alpine AS build
# Release version shown by the panel (`nmp_core::VERSION`); empty = Cargo version.
ARG EPICJAM_VERSION=
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# libcurl only uses `https_proxy` for HTTPS URLs, so fall back to `http_proxy`.
# The binary stays fully static (no NEEDED entry): portable, runs in `scratch`.
RUN --mount=type=bind,from=ca,source=/ca/bundle.pem,target=/tmp/ca.pem \
    --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    CARGO_HTTP_CAINFO=/tmp/ca.pem \
    https_proxy="${https_proxy:-${http_proxy:-}}" \
    HTTPS_PROXY="${HTTPS_PROXY:-${https_proxy:-${http_proxy:-}}}" \
    cargo build --release --locked -p nmp-server \
    && ! readelf -d target/release/nmp-server | grep -q NEEDED \
    && strip -o /nmp-server target/release/nmp-server

FROM alpine:3 AS ffmpeg-src
ARG FFMPEG_VERSION
ARG LAME_VERSION
RUN --mount=type=bind,from=ca,source=/ca/bundle.pem,target=/etc/ssl/certs/ca-certificates.crt \
    https_proxy="${https_proxy:-${http_proxy:-}}" \
    apk add --no-cache curl xz
WORKDIR /build
RUN --mount=type=bind,from=ca,source=/ca/bundle.pem,target=/tmp/ca.pem \
    set -eu; export https_proxy="${https_proxy:-${http_proxy:-}}"; \
    curl -fsSL --cacert /tmp/ca.pem -o lame.tgz \
      "https://downloads.sourceforge.net/project/lame/lame/${LAME_VERSION}/lame-${LAME_VERSION}.tar.gz"; \
    curl -fsSL --cacert /tmp/ca.pem -o ffmpeg.txz \
      "https://ffmpeg.org/releases/ffmpeg-${FFMPEG_VERSION}.tar.xz"; \
    tar xzf lame.tgz && tar xJf ffmpeg.txz && rm lame.tgz ffmpeg.txz \
    && mv lame-* lame && mv ffmpeg-* ffmpeg

FROM alpine:3 AS ffmpeg
ARG FFMPEG_FEATURES
RUN --mount=type=bind,from=ca,source=/ca/bundle.pem,target=/etc/ssl/certs/ca-certificates.crt \
    https_proxy="${https_proxy:-${http_proxy:-}}" \
    apk add --no-cache build-base nasm
COPY --from=ffmpeg-src /build /build
RUN cd /build/lame \
    && ./configure --prefix=/opt/lame --disable-shared --enable-static \
       --disable-frontend --disable-decoder \
    && make -j"$(nproc)" && make install
RUN cd /build/ffmpeg \
    && ./configure ${FFMPEG_FEATURES} --pkg-config-flags=--static \
       --extra-cflags=-I/opt/lame/include --extra-ldflags="-L/opt/lame/lib -static" \
    && make -j"$(nproc)" \
    && ! readelf -d ffmpeg | grep -q NEEDED \
    && strip -o /ffmpeg ffmpeg

FROM debian:trixie-slim AS ffmpeg-windows
ARG FFMPEG_FEATURES
RUN --mount=type=bind,from=ca,source=/ca/bundle.pem,target=/tmp/ca.pem \
    set -eu; https_proxy="${https_proxy:-${http_proxy:-}}"; export https_proxy; \
    apt-get -o Acquire::https::CAInfo=/tmp/ca.pem update \
    && DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::https::CAInfo=/tmp/ca.pem \
       install -y --no-install-recommends mingw-w64 gcc libc6-dev nasm make pkg-config \
    && rm -rf /var/lib/apt/lists/*
COPY --from=ffmpeg-src /build /build
ENV CROSS=x86_64-w64-mingw32
RUN cd /build/lame \
    && ./configure --host=$CROSS --prefix=/opt/lame --disable-shared --enable-static \
       --disable-frontend --disable-decoder \
    && make -j"$(nproc)" && make install
# Fully static (MinGW runtime and winpthreads included): only Windows system DLLs.
RUN cd /build/ffmpeg \
    && ./configure ${FFMPEG_FEATURES} --target-os=mingw32 --arch=x86_64 \
       --cross-prefix=$CROSS- --pkg-config=pkg-config --pkg-config-flags=--static \
       --extra-cflags=-I/opt/lame/include --extra-ldflags="-L/opt/lame/lib -static" \
    && make -j"$(nproc)" \
    && ! $CROSS-objdump -p ffmpeg.exe | grep 'DLL Name' | grep -viE 'kernel32|user32|advapi32|bcrypt|msvcrt|ws2_32|shell32|ole32|api-ms-win' \
    && $CROSS-strip -o /ffmpeg.exe ffmpeg.exe

# `docker build --target ffmpeg-windows-export --output dist/windows .`
FROM scratch AS ffmpeg-windows-export
COPY --from=ffmpeg-windows /ffmpeg.exe /ffmpeg.exe

FROM ubuntu:${UBUNTU_VERSION} AS linux-client
RUN --mount=type=bind,from=ca,source=/ca/bundle.pem,target=/tmp/ca.pem \
    set -eu; export DEBIAN_FRONTEND=noninteractive; \
    https_proxy="${https_proxy:-${http_proxy:-}}"; export https_proxy; \
    apt-get -o Acquire::https::CAInfo=/tmp/ca.pem update \
    && apt-get -o Acquire::https::CAInfo=/tmp/ca.pem install -y --no-install-recommends \
       ca-certificates curl build-essential pkg-config clang libclang-dev \
       libpipewire-0.3-dev libspa-0.2-dev libasound2-dev libdbus-1-dev \
    && rm -rf /var/lib/apt/lists/* \
    && curl -fsSL --cacert /tmp/ca.pem https://sh.rustup.rs \
       | CURL_CA_BUNDLE=/tmp/ca.pem SSL_CERT_FILE=/tmp/ca.pem sh -s -- -y --profile minimal
ENV PATH=/root/.cargo/bin:$PATH
ARG EPICJAM_VERSION=
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN --mount=type=bind,from=ca,source=/ca/bundle.pem,target=/tmp/ca.pem \
    --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/src/target \
    CARGO_HTTP_CAINFO=/tmp/ca.pem \
    https_proxy="${https_proxy:-${http_proxy:-}}" \
    cargo build --release --locked -p nmp-client \
    && mkdir /out \
    && strip -o "/out/nmp-client-linux-$(uname -m)" target/release/nmp-client \
    # Licences of the captured amps inside the client (see scripts/package-client.sh).
    && cd crates/nmp-client/amps \
    && cat CREDITS.txt MIT-RiffSmith.txt GPL-3.0.txt > /out/nmp-client-credits.txt

# `docker build --target linux-client-export --output dist/clients .`
FROM scratch AS linux-client-export
COPY --from=linux-client /out/ /

# `docker build --target server-export --output dist/server .` (native Linux install)
FROM scratch AS server-export
COPY --from=build /nmp-server /nmp-server
COPY --from=ffmpeg /ffmpeg /ffmpeg

FROM scratch
COPY --from=ca /rootfs/ /
COPY --from=build /nmp-server /usr/local/bin/nmp-server
COPY --from=ffmpeg /ffmpeg /usr/local/bin/ffmpeg
# Client binaries offered on the web panel: the ones built elsewhere (Windows, macOS,
# from ./epicjam.sh build; the folder may hold only .gitkeep), then the Linux client
# built above, which always wins. A volume mounted on /clients overrides them all.
COPY dist/clients/ /clients/
COPY --from=linux-client /out/ /clients/
# /data (users, TLS certificate, sequences, recordings) is meant to be a volume.
ENV NMP_CLIENTS_DIR=/clients NMP_DATA_DIR=/data NMP_FFMPEG=/usr/local/bin/ffmpeg
USER 10001:10001
# 7400/udp = audio, 3478/udp = STUN for the video wall, 8080/tcp = web control panel (HTTPS)
EXPOSE 7400/udp 3478/udp 8080/tcp
HEALTHCHECK --interval=30s --timeout=5s CMD ["/usr/local/bin/nmp-server", "--healthcheck"]
ENTRYPOINT ["/usr/local/bin/nmp-server"]