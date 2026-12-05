# syntax=docker/dockerfile:1
# Server image only: the client runs natively on musicians' machines (it needs audio devices).
#
# The server is built as a fully static musl binary and shipped on `scratch`:
# no libc, no shell, no package manager, no CA store (it makes no outgoing TLS calls).
# Tiny attack surface and image (a few MB). musl's allocator is slower than glibc's,
# which is irrelevant here: the audio engine does not allocate on its hot path.
#
# Corporate network support (build stage only, nothing leaks into the final image):
# - `http_proxy`    : Docker predefined build arg; also used for HTTPS if `https_proxy` is unset.
# - `EXTRA_CA_CERT` : base64-encoded CA certificate (PEM or DER) of a TLS-inspecting proxy
#                     (e.g. Zscaler). Added to the system trust store used by cargo.
# Both are optional: with neither set, the build is a plain build.

# rust:alpine already ships musl-dev, gcc and ca-certificates: no `apk add` is needed,
# so nothing is downloaded before the extra CA certificate is installed.
FROM rust:1-alpine AS build
ARG EXTRA_CA_CERT=""
# PEM input may be a bundle: split it into one file per certificate (update-ca-certificates
# expects that). DER input: its base64 is exactly a PEM body, so it is just wrapped.
RUN set -eu; \
    if [ -n "$EXTRA_CA_CERT" ]; then \
      dir=/usr/local/share/ca-certificates; \
      mkdir -p "$dir"; \
      printf '%s' "$EXTRA_CA_CERT" | tr -d ' \r\n' | base64 -d > /tmp/extra-ca; \
      if grep -q 'BEGIN CERTIFICATE' /tmp/extra-ca; then \
        awk -v dir="$dir" '/BEGIN CERTIFICATE/ { n++; f = sprintf("%s/extra-ca-%d.crt", dir, n) } f { print > f } /END CERTIFICATE/ { f = "" }' /tmp/extra-ca; \
      else \
        { echo '-----BEGIN CERTIFICATE-----'; printf '%s' "$EXTRA_CA_CERT" | tr -d ' \r\n' | fold -w 64; echo; echo '-----END CERTIFICATE-----'; } > "$dir/extra-ca-1.crt"; \
      fi; \
      rm /tmp/extra-ca; \
      update-ca-certificates; \
    fi
# Cargo (libcurl/OpenSSL) reads the system bundle refreshed above.
ENV CARGO_HTTP_CAINFO=/etc/ssl/certs/ca-certificates.crt

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# Only the server is built; the client (cpal/ALSA) is not compiled here.
# libcurl only uses `https_proxy` for HTTPS URLs, so fall back to `http_proxy`.
# The musl target links statically by default (static-pie); fail the build if any shared
# library is required, since `scratch` has none.
RUN https_proxy="${https_proxy:-${http_proxy:-}}" \
    HTTPS_PROXY="${HTTPS_PROXY:-${https_proxy:-${http_proxy:-}}}" \
    cargo build --release --locked -p nmp-server \
    && ! readelf -d target/release/nmp-server | grep -q NEEDED \
    && strip target/release/nmp-server

FROM scratch
COPY --from=build /src/target/release/nmp-server /nmp-server
# No /etc/passwd in scratch: run as an arbitrary unprivileged numeric uid/gid.
USER 10001:10001
# 7400/udp = audio, 8080/tcp = web control panel
EXPOSE 7400/udp 8080/tcp
ENTRYPOINT ["/nmp-server"]