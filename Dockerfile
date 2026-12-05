# syntax=docker/dockerfile:1
# Server image only: the client runs natively on musicians' machines (it needs audio devices).
#
# Stages:
# - `ca`    : CA bundle = Alpine's + the optional extra corporate CA (secret). Only ever
#             bind-mounted during downloads, so it never ends up in a layer or history.
# - `build` : static musl server binary (rust:alpine).
# - runtime : alpine + ffmpeg (sequence decoding, MP3 recording) + the binary.
#
# Corporate network support (nothing leaks into the final image):
# - `http_proxy`    : Docker predefined build arg (excluded from image history); also used
#                     for HTTPS if `https_proxy` is unset.
# - `extra_ca_cert` : BuildKit secret holding a base64-encoded CA certificate (PEM, PEM
#                     bundle or DER) of a TLS-inspecting proxy (e.g. Zscaler). docker
#                     compose fills it from the EXTRA_CA_CERT environment variable.
# Both are optional: with neither set, the build is a plain build.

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
    fi

FROM rust:1-alpine AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# Only the server is built; the client (cpal/ALSA) is not compiled here.
# libcurl only uses `https_proxy` for HTTPS URLs, so fall back to `http_proxy`.
# The binary stays fully static (no NEEDED entry): portable and independent of the
# runtime image's libraries.
RUN --mount=type=bind,from=ca,source=/ca/bundle.pem,target=/tmp/ca.pem \
    CARGO_HTTP_CAINFO=/tmp/ca.pem \
    https_proxy="${https_proxy:-${http_proxy:-}}" \
    HTTPS_PROXY="${HTTPS_PROXY:-${https_proxy:-${http_proxy:-}}}" \
    cargo build --release --locked -p nmp-server \
    && ! readelf -d target/release/nmp-server | grep -q NEEDED \
    && strip target/release/nmp-server

FROM alpine:3
# ffmpeg runs as a separate process, never inside the audio engine. The extra CA is
# bind-mounted over the system bundle only while apk downloads.
RUN --mount=type=bind,from=ca,source=/ca/bundle.pem,target=/etc/ssl/certs/ca-certificates.crt \
    https_proxy="${https_proxy:-${http_proxy:-}}" \
    apk add --no-cache ffmpeg \
    && adduser -D -H -u 10001 nmp \
    && mkdir -p /data && chown nmp:nmp /data
COPY --from=build /src/target/release/nmp-server /usr/local/bin/nmp-server
# Client binaries offered on the web panel (built beforehand with ./epicjam.sh build or
# scripts/package-client.sh; the folder may hold only .gitkeep). A volume mounted on
# /clients overrides them.
COPY dist/clients/ /clients/
# /data (users, TLS certificate, sequences, recordings) is meant to be a volume.
ENV NMP_CLIENTS_DIR=/clients NMP_DATA_DIR=/data
USER nmp
# 7400/udp = audio, 8080/tcp = web control panel (HTTPS)
EXPOSE 7400/udp 8080/tcp
ENTRYPOINT ["/usr/local/bin/nmp-server"]