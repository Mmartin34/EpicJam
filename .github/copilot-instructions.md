# Copilot instructions — EpicJam

EpicJam is a low-latency networked music performance system in Rust: a central
server mixes musicians' audio over UDP and serves a web control panel; a native
client captures/plays audio with cpal. Read `docs/ARCHITECTURE.md` before
structural changes. **Latency is the primary constraint**: justify any change that
adds buffering, copying or a hop on the audio path.

## Workspace layout

- `crates/nmp-core` — pure, I/O-free logic: `protocol` (wire format), `codec`
  (`AudioEncoder`/`AudioDecoder` traits, PCM16), `jitter` (jitter buffer), `metronome`,
  `dsp`, `stats`. Global audio constants live in `nmp_core::audio`
  (48 kHz, 128-sample mono frames).
- `crates/nmp-server` — `engine` (real-time thread), `session` (per-client state),
  `mixer` (N−1), `control` (commands + snapshots between web and engine), `web`
  (axum routes; UI in `web/index.html`, embedded with `include_str!`), `config` (clap + env).
- `crates/nmp-client` — `net` (handshake, sender, receiver thread, pinger, `FrameSink`
  trait), `audio` (cpal streams, `AudioControls` atomics shared with the UI), `session`
  (one live connection, shared by CLI and GUI), `gui` (egui/eframe window, default when
  launched without arguments), `probe` (headless latency measurement), `main` (CLI).
  The GUI must never touch samples or block audio: only atomics / `Session` methods.

## Real-time rules (non-negotiable)

Applies to the server engine tick, cpal callbacks, and anything they call:

- No heap allocation per frame/packet: preallocate and reuse buffers (`Vec::clear` + reuse).
- No blocking: no `Mutex::lock` in audio callbacks (use `try_lock`, lock-free `rtrb`,
  or atomics), no blocking I/O, no `println!`/`tracing` inside callbacks.
- The engine is single-threaded and owns its state; the web layer must only use
  `ControlHandle` (send `ControlCommand`, read `ServerSnapshot`). Never share engine
  state through locks the engine waits on.
- Schedule with exact frame counters (`frames_to_duration`), never by accumulating
  rounded durations.
- Video, recording, auth or any heavy feature must live outside the audio engine.

## How to extend

- **New control action**: add a variant to `ControlCommand` (+ fields in
  `ServerSnapshot`/`ClientSnapshot` if displayed), handle it in
  `Engine::apply_commands`, expose a route in `web.rs`, update `web/index.html`.
- **New codec** (e.g. Opus): add a `CodecId`, implement `AudioEncoder`/`AudioDecoder`,
  register it in `codec::decoder_for`. Engine and jitter buffer must not change.
- **Protocol change**: add a `Kind` + `Packet` variant with encode/decode and a
  roundtrip test; bump `protocol::VERSION` for any incompatible change.
- **New consumer of received audio** on the client: implement `net::FrameSink`.

## Conventions

- All code comments and documentation are written in **English**.
- Comment the *why* (latency trade-offs, real-time constraints), not the obvious.
- Follow SOLID: small single-purpose modules, depend on traits at boundaries
  (codecs, frame sinks), keep `nmp-core` free of I/O and platform dependencies.
- Validate and clamp every value coming from the network or the web API
  (see `MetronomeSettings::sanitized`, `ClientSession::apply`).
- Errors: `anyhow` in binaries, typed errors in `nmp-core`.
- Keep `docs/ARCHITECTURE.md` and `README.md` in sync with behaviour changes.

## Validation

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

- Pure logic gets unit tests next to the code (`#[cfg(test)]`).
- Engine behaviour is tested end-to-end over localhost UDP in
  `crates/nmp-server/tests/loopback.rs` (it prints the measured latency).
- Manual end-to-end check without audio hardware: run the server, then
  `nmp-client probe --server 127.0.0.1:7400`; `late_ticks` in `/api/state` must stay 0.
- The client binary on Linux needs `libasound2-dev` and `pkg-config`.
- Docker build supports corporate networks via optional `http_proxy` and `EXTRA_CA_CERT`
  (base64 CA cert) build args, applied in the build stage only. Keep it that way: never
  bake proxy settings or certificates into the runtime image, and keep `Dockerfile` LF-only.
- The server runtime image is `scratch` with a static musl binary (built on `rust:alpine`):
  no shell, libc or CA store. Server dependencies must stay pure Rust (no OpenSSL or other
  C shared libraries); the build fails if the binary has `NEEDED` dynamic entries.
