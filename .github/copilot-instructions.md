# Copilot instructions — EpicJam

EpicJam is a low-latency networked music performance system in Rust: a central
server mixes musicians' audio over UDP and serves a web control panel; a native
client captures/plays audio with cpal. Read `docs/ARCHITECTURE.md` before
structural changes.

These instructions are shared by every AI assistant working on the repository
(GitHub Copilot reads this file; `CLAUDE.md` imports it for Claude Code): edit them
here only.

**Latency is the primary constraint.** EpicJam exists so that musicians can play
together in real time: every millisecond on the audio path counts. Before
implementing a change that could add latency, stop and ask first: say what it does
to the audio path, its estimated cost (samples or ms, per direction) and a
lower-latency alternative if there is one. This includes:

- buffering or queuing audio: device buffer, jitter buffer target or minimum, ring
  sizes, frame size, and defaults for any of them;
- processing with delay or lookahead: filters, resampling, codecs with algorithmic
  delay, look-ahead limiters;
- an extra thread hop, copy, lock or allocation between capture, network and playback;
- the engine tick, packet pacing, redundancy or the wire format.

UI, web panel and helper-thread changes need no confirmation. When in doubt, ask.
After such a change, report `nmp-client probe` / loopback latency before and after.

## Workspace layout

- `crates/nmp-core` — pure, I/O-free logic: `protocol` (wire format), `codec`
  (`AudioEncoder`/`AudioDecoder` traits, PCM16, IMA ADPCM with redundant frames, empty
  silence frames), `link` (adaptive link: `LinkAdapter` decision, `LinkEncoder`/`LinkDecoder`;
  `SilenceGate` turns quiet frames into silence frames at the same packet rate), `diag`
  (latency report wire format + `analyze` stages/findings), `jitter` (jitter buffer),
  `metronome`, `hear` (personal mixes: volumes a listener asks for, who plays with them), `drums` (drum machine: `patterns` step grid format and meters, `styles` the grooves of each style, `kit` recorded hits; rendered in the
  server's tick, bars composed without allocation), `dsp`, `text` (sentences with named places), `resample` (low-latency device-rate <-> 48 kHz conversion), `stats`,
  `effects` (client's voice, guitar and bass inputs: gate, low cut, octaver, auto-wah,
  compressor, gain, amp, cabinet, EQ, chorus, delay; the sound is never delayed;
  `ReadyMade`: ready-made sounds),
  `cabinet` (guitar and bass cabinet responses read from WAV files),
  `reverb` (same inputs: returns the tail only),
  `loudness` (K-weighted soundcheck measure and input gain correction), `tempo` (click-track beat map),
  `instrument` (per-track instrument, wire value + key shown by the panel), `tuner` (YIN
  pitch detection, target notes of the client's tuner). Global
  audio constants live in `nmp_core::audio` (48 kHz, 64-sample frames; uplink and return mix each mono or stereo;
  a split uplink carries two mono tracks in its stereo frame). `nmp_core::VERSION` is the
  release version (`EPICJAM_VERSION` at build time) shown by both UIs.
- `crates/nmp-icon` — the icons, drawn in code (`App::Client` violet, `App::Server` green):
  client's window icon, and icons of the Windows executables written by both `build.rs`.
- `crates/nmp-netprobe` — first-hop (local link) ICMP RTT probe for the diagnosis,
  shared by client and server; blocking, so never call it from the engine or a callback
  (the server runs it on `lanprobe`'s helper thread).
- `crates/nmp-support` — troubleshooting shared by client and server: `logs` (rotating
  log files, `tracing` setup; lines go through a bounded queue to a writer thread so
  logging never blocks the engine), `crash` (panic backtrace, fatal signal / native
  exception notes, Linux `SIGXCPU` guard), `system`, `report` (ZIP via
  `nmp_core::archive`). Server: `GET /api/admin/report`; client: report button and
  `nmp-client report`. Never log from audio callbacks.
- `crates/nmp-server` — `engine` (real-time thread), `session` (per-client state),
  `mixer` (N−1 mix of each listener at the volumes they chose + recording mix, the only one that the
  control room's faders change), `control` (commands + snapshots between web and engine),
  `sequence` (ffmpeg decode + engine player), `drumkits` (kits of the drum machine embedded from
  `drumkits/*.flac`, decoded off the engine and never freed: recordings only with a licence as free as
  CC0, and a line in `drumkits/CREDITS.txt`), `recorder` (ring -> ffmpeg MP3/FLAC thread),
  `lanprobe` (server first-hop probe thread, atomics only toward the engine),
  `chat` (text chat + WebRTC signaling relay for the browsers' video wall; media is
  peer-to-peer and never reaches the server), `stun` (own STUN thread and port, never
  the engine's; browsers also get the public STUN URLs of `NMP_STUN_URLS`, validated by
  `chat::parse_stun_urls`: plain `stun:` only, never TURN or credentials),
  `diaglog` (saved latency diagnoses, fed from the snapshot's `recent_diagnoses`),
  `users` (accounts, web sessions, server secret), `prefs` (per-account control room
  layout applied by `web/layout.js`, admin's public join port), `tls` (self-signed cert), `rt`
  (real-time thread priority, DSCP), `web` (axum routes + auth middleware; pages in
  `web/*.html`, scripts in `web/*.js`, shared `web/style.css`, embedded with
  `include_str!`), `config` (clap + env). Persistent state lives in `NMP_DATA_DIR`.
- Auth: `nmp_core::auth` (Argon2id key + HMAC challenge, session keys, packet tags) is
  shared by the web login and the UDP handshake. Every route except `/login`,
  `/api/login`, `/healthz` and `/assets/*` sits behind `require_login`; admin-only
  handlers (users, kick, mute for everyone, soundcheck, sequence upload/delete, recording delete) call `require_admin`.
- Web security: no inline JavaScript or `on*=` attributes (the CSP forbids them: put
  code in `web/*.js` served under `/assets/`); insert user data with `textContent`;
  error responses must not leak paths or tool output (log details instead).
- UDP security: client -> server `Audio`/`Ping`/`Bye`/`DiagRequest`/`DiagResult` are
  sealed with `protocol::seal` (session tag) and checked before use; the handshake stays
  stateless (cookie nonce) and no reply may be larger than its request (`Hello` and
  `DiagRequest` are padded for that).
- `crates/nmp-client` — `net` (handshake, sender, receiver thread, pinger, `FrameSink`
  trait), `audio` (cpal streams, input mixer of up to 8 inputs mixed in the input
  callback, `AudioControls` atomics shared with the UI), `captured_amp` (Neural Amp Modeler
  `.nam` files played by `nam-rs` in place of the built-in amp: runs on the samples already
  delivered, never waits for a block; built and freed on the UI thread only),
  `forced_quantum` (Linux: chosen buffer in place of a larger block size the computer forces, during a session or practice), `session`
  (one live connection, shared by CLI and GUI), `hear` (volumes of "You hear", kept by musician name; never
  change what the others hear nor the recording), `practice` (the same audio streams without a
  server: only the musician hears; never open together with a session), `gui` (egui/eframe window, default when
  launched without arguments), `instrument_pictures` (instrument pictures, same as
  `web/index.js` `INSTRUMENTS`: keep in sync), `probe` (headless latency measurement), `diag`
  (on-demand latency diagnosis on a helper thread), `asio_drivers` (Windows: lists the ASIO
  drivers in a second copy of the executable, so that one that crashes does not take the
  client down; never walk ASIO devices in the client itself), `launcher` (`epicjam://` links from the
  control room: handler registration, prefill server/user, never a password), `gui/layout`
  (user arrangement of the window's cards), `gui/practice_view` (practice: start, stop, its
  volume in the status bar), `tuner` (pitch detection thread, fed by
  a lock-free copy of the tuned input; window in `gui/tuner_panel`,
  headstocks in `gui/tuner_head`), `main` (CLI).
  Every text of the window is a key of `crates/nmp-client/lang/*.json` (one file per language, embedded by
  `build.rs`), read with `t!("key", name = value)` of `lang`: never a literal in the GUI nor in an error it
  shows. A new text goes in **every** file (French: neutral tone, no "tu" nor "vous"), as a whole sentence;
  tests list what is missing or unused, and fit the views in every language. Sizes follow the text
  (`widgets::text_width`), never a width measured on the English word.
  The GUI has four views: Setup (cards of `gui.rs`), You send (all that the whole band hears: `gui/effects`:
  effects of each input by instrument, never one that
  delays the sound; `gui/input_panel`: inputs with their gain and meters; with the input mixer `gui/mixer_view`, strips
  in `gui/mixer_strip`, a click on one opens its effects; cabinet files in `gui/cabinets`, captured amps in `gui/amps` (those of `crates/nmp-client/amps` are inside the executable, listed in `gui/included_amps`: only with a licence as free as MIT, and a line in `CREDITS.txt`, which `gui/credits` shows; GPL ones are never in the repository nor in the packages: `gui/online_amps` downloads them from their original site when the musician asks), both kept by `gui/files`; the amp has its own block with its picture, `gui/amp_block`: drawings in `gui/amp_drawings` (made for EpicJam, never a logo; one for each amp included or downloaded, tested), the musician's own pictures in `gui/amp_photos`, sounds saved by the musician in `gui/sounds`), You hear (`gui/hear_view`: all that changes for this musician only) and Diagnostics; rows shared by the views in `gui/levels`. Each setting is in one view only. Setup, You send and You hear must fit the default window without
  scrolling (`gui/fit_tests`).
  The GUI must never touch samples or block audio: only atomics / `Session` methods.
- UI style is "dark bento" in both UIs with one shared palette (bg `#0b0d10`, card
  `#14171c`, accent `#8b7cff`, ok/warn/bad `#3ecf8e`/`#f5a623`/`#ff5c5c`), defined in
  `gui.rs` (`palette`) and `web/style.css` (`:root`). Keep them in sync.
- Windows client builds always include ASIO: they need LLVM (libclang) and the
  Steinberg ASIO SDK (auto-downloaded, or `CPAL_ASIO_DIR`). See README.
  `.cargo/config.toml` links the MSVC C runtime statically: keep the client a single
  self-contained `.exe` (no runtime DLL beyond Windows system ones).
- The default audio port is `nmp_core::protocol::DEFAULT_AUDIO_PORT` (7400), shared by
  server defaults and client address parsing (`with_default_port`); never hard-code 7400.
- Linux client: cpal's PipeWire host (preferred, ALSA fallback); building it needs
  `libpipewire-0.3-dev libspa-0.2-dev libasound2-dev libdbus-1-dev clang pkg-config`.
  The distributed Linux client is built in Docker on Ubuntu 26.04 (`Dockerfile`
  `linux-client` stage, `scripts/package-client-linux.sh`).
- Releases: pushing a `v*` tag runs `.github/workflows/release.yml` (Windows setup via
  `scripts/package-server-windows.sh` + `packaging/windows/epicjam-server.iss`, Linux
  tarball via `scripts/package-server.sh`, both with all clients). The Windows ffmpeg is
  cross-built in the Dockerfile (`ffmpeg-windows` stage) with the same feature list.
  The release text starts with `.github/release-notes/<tag>.md` when present.
- The server offers prebuilt clients from a folder (`downloads.rs`), named
  `nmp-client-<os>-<arch>[.exe]` (produced by `scripts/package-client*.sh`). Only listed
  files may be served (no path built from user input).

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
  The engine may only receive preloaded data (`Arc`) or a lock-free ring producer, and
  must hand anything big it drops to the garbage thread (never free on the audio thread).
- ffmpeg (sequence decode, MP3/FLAC encode) always runs as a separate process from a
  blocking/helper thread, never from the engine.

## How to extend

- **New control action**: add a variant to `ControlCommand` (+ fields in
  `ServerSnapshot`/`ClientSnapshot` if displayed), handle it in
  `Engine::apply_commands`, expose a route in `web.rs`, update `web/index.js`.
  The panel receives state only via the `/api/ws` WebSocket push: never add polling.
- **New codec** (e.g. Opus): add a `CodecId`, implement `AudioEncoder`/`AudioDecoder`
  (decoders must stay zero-sized: `decoder_for` boxes them on the audio thread),
  register it in `codec::decoder_for`, and offer it through `link::LinkMode`.
  Engine and jitter buffer must not change.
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
- Keep `docs/ARCHITECTURE.md`, `docs/SEQUENCES.md` (PlantUML sequence diagrams of the
  protocols) and `README.md` in sync with behaviour changes.

## Validation

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

- Scripts are bash only (no `.ps1`): `epicjam.sh` (build / up / package / down) at the
  root, `scripts/*.sh` and `packaging/linux/*`. They must also run from Git Bash on
  Windows (except the Linux install script) and stay LF-only.

- Pure logic gets unit tests next to the code (`#[cfg(test)]`).
- Engine behaviour is tested end-to-end over localhost UDP in
  `crates/nmp-server/tests/loopback.rs` (it prints the measured latency).
- Manual end-to-end check without audio hardware: run the server, then
  `NMP_PASSWORD=... nmp-client probe --server 127.0.0.1 --user <name>`; `late_ticks` in `/api/state` (also pushed on the `/api/ws` WebSocket) must stay 0 (also while recording / loading a sequence).
- `nmp-client probe` / loopback tests are the latency references: report them when a
  change touches the audio path.
- Docker build supports corporate networks via optional `http_proxy` and `EXTRA_CA_CERT`
  (base64 CA cert) build args, applied in the build stage only. Keep it that way: never
  bake proxy settings or certificates into the runtime image, and keep `Dockerfile` LF-only.
- The server runtime image is `scratch`: a static musl server (built on `rust:alpine`)
  and a minimal static ffmpeg built from source (`ffmpeg` stage: only the decoders,
  encoders and filters listed there; extend that list when `sequence.rs` or
  `recorder.rs` need more). Server crates must stay free of C shared libraries (no
  OpenSSL; TLS is rustls + ring); the build fails if a binary has `NEEDED` entries.
  The extra CA is a BuildKit secret bind-mounted only during downloads: never an ARG
  in the final stage. Keep the compose hardening (read-only, `cap_drop: ALL`,
  `no-new-privileges`, non-root, `rtprio` ulimit for the engine).
