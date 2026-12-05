# EpicJam

Low-latency **networked music performance**: rehearse with your band, everyone from
home, over a regular internet connection.

* **Server** (Rust, Docker): receives every musician over UDP, mixes, sends each one
  a personal *N−1* mix with an integrated metronome, and serves a web control panel.
* **Client** (Rust, Windows / macOS / Linux): captures your instrument, plays back
  the mix. Includes a headless latency probe.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the design, latency budget and
trade-offs.

## Quick start

### Server (Docker)

```sh
docker compose up -d --build
```

* Audio: UDP port `7400` must be reachable from the musicians (open it on the
  server firewall).
* Web panel: http://localhost:8080 (bound to localhost on purpose, no auth yet;
  use `ssh -L 8080:localhost:8080 your-server` from your laptop).

Configuration via environment variables (see `docker-compose.yml`):
`NMP_AUDIO_BIND`, `NMP_HTTP_BIND`, `NMP_JITTER_FRAMES`, `NMP_MAX_CLIENTS`,
`NMP_CLIENT_TIMEOUT_SECS`, `RUST_LOG`.

The image is a multi-stage build: a `rust:alpine` stage compiles a static musl binary,
and the runtime image is `scratch` containing only that binary (~4 MB, no shell,
runs as uid 10001).

Without Docker: `cargo run --release -p nmp-server -- --help`.

#### Behind a corporate proxy / TLS inspection (e.g. Zscaler)

The image build downloads crates, so it honours two optional variables, read from
your environment by `docker compose build` (nothing is stored in the final image):

* `http_proxy` — e.g. `http://proxy.example.com:80`; also used for HTTPS unless
  `https_proxy` is set.
* `EXTRA_CA_CERT` — base64-encoded CA certificate of the inspecting proxy (PEM, PEM
  bundle or DER), added to the build's trust store.

Unset = plain build. Note that a Zscaler client on the laptop may intercept Docker's
traffic even at home without any proxy: an `SSL peer certificate ... unable to get
local issuer certificate` error means `EXTRA_CA_CERT` is needed.

### Client

Build (Linux needs `libasound2-dev`, `pkg-config` and the usual X11/Wayland
development headers for the window):

```sh
cargo build --release -p nmp-client
```

Launched without arguments (e.g. double-click), `nmp-client` opens a **desktop
window**: server and name, audio devices / input channel / buffer, connect button,
input gain with level meter, local monitor, jitter buffer, test tone, and live link
quality (RTT, buffer, lost/late/underruns, actual device block size). Settings are
remembered between launches. The command line remains available:

```sh
# Open the window explicitly
nmp-client gui

# List audio devices
nmp-client devices

# Measure network + server latency (no sound card needed)
nmp-client probe --server jam.example.com:7400

# Play
nmp-client run --server jam.example.com:7400 --name Alice \
  --input-device "Scarlett" --input-channel 0 --buffer 128 --jitter-frames 2
```

Useful `run` options: `--test-tone` (send a 440 Hz tone instead of the input),
`--local-monitor 0.8` (software monitoring if your interface has no direct
monitoring), `--self-monitor` (hear yourself back from the server).

**Windows note**: the default WASAPI driver in shared mode delivers audio in 10 ms
blocks whatever buffer you request (the window shows the real "device block" size).
Frames then leave in bursts, so the server needs a larger jitter buffer for you
(about 5 frames, settable per musician in the server web panel). ASIO support is on
the roadmap to remove this.

Tips: use Ethernet rather than Wi-Fi, headphones rather than speakers, and an audio
interface rather than the built-in sound card. If you hear crackles, raise
`--jitter-frames` (network) or `--buffer` (sound card).

## Development

```sh
cargo test --workspace                                # unit + loopback integration tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

Layout:

```
crates/
  nmp-core/     pure building blocks (protocol, codec, jitter buffer, metronome, DSP)
  nmp-server/   real-time engine, mixer, control plane, web panel (web/index.html)
  nmp-client/   cpal audio I/O, networking, latency probe
docs/           architecture
```

## License

MIT
