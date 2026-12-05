# syntax=docker/dockerfile:1
# Server image only: the client runs natively on musicians' machines (it needs audio devices).

FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# Only the server is built; the client (cpal/ALSA) is not compiled here.
RUN cargo build --release --locked -p nmp-server

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 nmp
COPY --from=build /src/target/release/nmp-server /usr/local/bin/nmp-server
USER nmp
# 7400/udp = audio, 8080/tcp = web control panel
EXPOSE 7400/udp 8080/tcp
ENTRYPOINT ["/usr/local/bin/nmp-server"]
