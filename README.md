<h1 align="center">EpicJam</h1>

<p align="center">
  <b>Rehearse with your band, everyone from home, in real time.</b><br>
  A low-latency networked music performance server and client, written in Rust.
</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-stable-orange?logo=rust">
  <img alt="Platforms" src="https://img.shields.io/badge/client-Windows%20%7C%20Linux%20%7C%20macOS-8b7cff">
  <img alt="Server" src="https://img.shields.io/badge/server-Docker%20%7C%20Linux-3ecf8e">
  <img alt="License" src="https://img.shields.io/badge/license-MIT-blue">
</p>

<p align="center">
  <img src="docs/images/archi.png" alt="EpicJam architecture: musicians' native clients send their audio over UDP to a central server that mixes it and returns a personal mix to each one, while a web control panel drives the session" width="100%">
</p>

<p align="center"><i>How it works: each musician's client streams audio to the EpicJam server, which mixes it and sends everyone their own mix back in real time.</i></p>

<p align="center">
  <img src="docs/images/server-panel.png" alt="EpicJam web control room: the video wall sidebar on the left with two cameras and three audio-only musicians, the mixing console with four musicians, a stereo backing sequence and its click, the metronome and master while recording, and the band chat sidebar on the right" width="100%">
</p>

<p align="center">
  <img src="docs/images/client.png" alt="EpicJam desktop client connected: levels and monitoring, round trip with the link mode of each direction, jitter buffer, device block, dropouts, and a latency diagnosis splitting the delay stage by stage" width="100%">
</p>

<p align="center"><i>Top: the web control room: video wall (left), mixer, chat (right). Bottom: the musician's client with its latency diagnosis.</i></p>

---

## Why EpicJam

Playing together over the internet only works if the sound arrives **within a few
milliseconds**. Beyond ~30 ms mouth-to-ear, a band can no longer keep a tempo.
Video-call tools add 100-300 ms; EpicJam is built from the ground up for the opposite
goal: **add as little as possible on top of the network itself**.

* **Low latency by design**: raw PCM over UDP (zero codec delay), 2.67 ms frames,
  adaptive jitter buffers that shrink back as soon as the link allows, real-time
  thread priority and DSCP "expedited forwarding" packet marking. Measured on the
  server: **~4 ms** from a musician's packet to the others' mix.
* **One central mix**: each musician receives a personal **N−1** mix (everyone but
  themself, who they hear locally without delay), in **stereo**, with pan, mute and
  levels set from a mixing console in the browser.
* **Made for rehearsals**: server **metronome** inside the mix (sample-aligned for
  everybody), **backing sequences** with their own click (e.g. 5.0 AC3 files),
  **recording** in MP3 320 or FLAC 24-bit, and instant **playback of a take** to the
  whole band.
* **Works through home routers**: only the server needs an open port; musicians
  connect from behind any NAT, even carrier-grade.
* **Easy to deploy**: one Docker command, or a native Linux package with systemd.
  The server offers the client downloads itself (Windows, Linux, macOS).

## Built in Rust, for a reason

Real-time audio is unforgiving: a single 5 ms pause is an audible click for the whole
band. Rust gives the predictability of C with safety guarantees, which is exactly what
a server exposed to the internet and handling live audio needs.

| | What it brings to EpicJam |
|---|---|
| **No garbage collector** | No pauses, ever. The audio engine runs a fixed 2.67 ms tick with no allocation, lock or system call on the hot path: memory is preallocated and reused. |
| **Fearless concurrency** | The real-time engine, the web panel (async tokio/axum), the recorder and the decoder threads share data only through lock-free rings and message channels; the compiler rejects data races. |
| **Memory safety** | Every network packet is parsed by bounds-checked, zero-copy code: no buffer overflows on an internet-facing UDP port. |
| **Zero-cost abstractions** | Codecs, frame sinks and audio backends sit behind traits; the mixer and resampler compile to tight loops (mix of 16 musicians: a few µs per frame). |
| **Single static binaries** | The server is one static binary (no OpenSSL: TLS is rustls); the Docker image is `scratch` plus a minimal ffmpeg, **~47 MB** including all client downloads. The Windows client is one `.exe`, no installer. |
| **Cross-platform audio** | One code base (cpal) for ASIO and WASAPI on Windows, PipeWire and ALSA on Linux, CoreAudio on macOS. |
| **Tested end to end** | Pure logic (protocol, jitter buffer, mixer, metronome, resampler, auth) is unit-tested; the engine is tested over real UDP sockets, including latency and security checks. |

## Features

**Audio**
* 48 kHz, 128-sample frames (2.67 ms), 16-bit PCM: no compression delay.
* Adaptive link: a congested or lossy direction (Wi-Fi, saturated upload) switches
  to ADPCM with redundant copies of the previous frames, still with no codec delay,
  so isolated lost packets are rebuilt instead of concealed; back to PCM when clean.
* Stereo return mix (or mono fold-down per musician to halve the bandwidth); stereo
  uplink option for keyboards and stereo effects.
* Adaptive jitter buffers on both sides, with automatic latency trimming after bursts.
* High-quality sample-rate conversion for devices stuck at 44.1 kHz (~0.5 ms).
* Click-free loss concealment, NAT rebinding, real-time thread priority, DSCP EF marking.

**Rehearsal tools**
* Metronome rendered into the mix (BPM, beats per bar, accent, level).
* Backing sequences: music in stereo plus their own click track (any ffmpeg-readable
  file; AC3 5.0 layout by default), decoded once, played sample-accurately.
* Recording of the full mix, MP3 320 kbps or FLAC 24-bit, stereo or mono, choosing
  which of sequence / clicks go into the file; playback of a take into the band mix.

**Control room (web)**
* Console-style mixer: one strip per musician (fader, peak meter, mute, pan, stereo,
  self-monitor, jitter buffer), sequence, click and master strips.
* Live state pushed over a WebSocket, link quality per musician (RTT, jitter, loss,
  link mode of each direction) and the musicians' latency diagnoses.
* **Video wall and text chat**: small camera tiles (240x180, peer-to-peer between
  browsers, never through the server or the audio), optional chat microphone (off
  by default), video paused automatically while your audio link is degraded.
* Accounts with admin role, HTTPS, client downloads with build fingerprints.

**Client**
* Desktop window (egui) or command line; ASIO (Windows), PipeWire (Linux), CoreAudio.
* Input/output meters, local monitoring, output level, test tone, latency probe.
* **Latency diagnosis** on demand: where the milliseconds go, stage by stage, in both
  directions (sound card, client, your Ethernet/Wi-Fi link, internet, server link,
  server buffers), with plain-language advice.

**Security**
* Argon2id password hashing; challenge/response audio login (the password never
  travels); every client packet authenticated with a session key.
* Login throttling, strict Content-Security-Policy, roles, hardened container
  (non-root, read-only, no capabilities) and systemd unit.

See **[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)** for the design, the latency budget
and the trade-offs.

## Quick start

### 1. Run the server

**Ready-made packages**: the [Releases](https://github.com/Mmartin34/EpicJam/releases)
page has a **Windows server installer** (`EpicJam-Server-Setup-*.exe`: background
service at boot, firewall rules, first admin password shown at the end) and a **Linux
server package** (`epicjam-server-*-linux-x86_64.tar.gz`: `tar xzf`, then
`sudo ./epicjam/install.sh`), both including the Windows, Linux and macOS clients, plus the
clients alone.

**Docker** (any Linux host, or Docker Desktop):

```sh
docker compose up -d --build
docker compose logs nmp-server | grep admin     # first admin password
```

* Forward **UDP 7400** (audio) from your router to the server.
* The control room is on **https://localhost:8080** (self-signed certificate). To
  reach it from the internet with a real certificate, see
  [Exposing the server](#exposing-the-server-on-the-internet).

**Native Linux** (systemd, no Docker on the server):

```sh
./epicjam.sh package                            # on a build machine with Docker
scp dist/epicjam-server-linux-x86_64.tar.gz server:
ssh server 'tar xzf epicjam-server-linux-x86_64.tar.gz && sudo ./epicjam/install.sh'
```

### 2. Connect the musicians

1. Each musician gets an account (admin: **Users** page) and downloads the client from
   **Join the jam** in the control room.
2. Start the client, enter the server address, user name and password, **Connect**.
3. Wear headphones, use an audio interface, prefer Ethernet to Wi-Fi.

## Server

### Build and run helper

`epicjam.sh` builds everything in release and starts the server. It is a bash script:
on Windows run it from **Git Bash** (plain `bash` in PowerShell is WSL's).

```sh
./epicjam.sh build              # clients -> dist/clients (this OS + Linux via Docker), native server, Docker image
./epicjam.sh build --no-docker  # same without Docker (no Linux client, no image)
./epicjam.sh up                 # build, then run the server natively (default, Ctrl+C to stop)
./epicjam.sh up --docker        # build the clients, then docker compose up -d --build
./epicjam.sh package            # native server packages: Linux tar.gz (+ Windows setup when run on Windows)
./epicjam.sh down               # stop the Docker stack
./epicjam.sh up -- --http-bind 127.0.0.1:8080   # extra arguments for the native server
```

### Deployment options on Linux

| Option | Command | Notes |
|---|---|---|
| **Docker Compose** | `docker compose up -d --build` | Recommended. Hardened: non-root, read-only, no capabilities, `rtprio` limit for the audio thread. Data in the `epicjam-data` volume. |
| **Docker + HTTPS proxy** | `EPICJAM_DOMAIN=jam.example.com docker compose -f docker-compose.yml -f docker-compose.proxy.yml up -d` | Adds Caddy with an automatic Let's Encrypt certificate. Best for internet exposure. |
| **Native (systemd)** | release `.tar.gz` (or `./epicjam.sh package`), then `sudo ./epicjam/install.sh` on the server | Static binaries in `/opt/epicjam`, settings in `/etc/epicjam/epicjam.env`, data in `/var/lib/epicjam`, sandboxed unit with `LimitRTPRIO`. Any x86_64 distribution. |
| **From source** | `cargo run --release -p nmp-server -- --help` | Needs ffmpeg on the `PATH` for sequences and recording. |

The Docker image is a multi-stage build: a static musl server, a **minimal static
ffmpeg compiled from source** with only the codecs EpicJam uses, and the Linux client
built on Ubuntu; the runtime image is `scratch` (~47 MB, it was 232 MB on Alpine).

### Windows server

The release installer (or `bash scripts/package-server-windows.sh`, which needs Inno
Setup 6 and Docker) installs the server in `Program Files\EpicJam Server` with a
minimal ffmpeg and the clients, keeps the data in `C:\ProgramData\EpicJam` (readable
by administrators only, kept on uninstall) and runs it as a background scheduled task
at boot (as SYSTEM, high priority). Logs: `C:\ProgramData\EpicJam\logs\server.log`
(Start menu > EpicJam server log). The first admin password is shown at the end of the
setup and kept in `initial-admin-password.txt` until an admin changes it.

### Publishing a release

Push a version tag: GitHub Actions (`.github/workflows/release.yml`) builds both
clients, both server packages and publishes them with checksums.

```sh
git tag v0.1.0 && git push origin v0.1.0
```

### Exposing the server on the internet

* **Audio**: forward **UDP 7400** to the server. Every audio packet is authenticated,
  the handshake is stateless and cannot be used for amplification.
* **Control room**: prefer the Caddy override above: forward TCP 80 and 443, point a
  DNS name (a dynamic DNS name works) at your public IP, and musicians get a real
  certificate. Otherwise publish `8080:8080/tcp` in `docker-compose.yml` and compare
  the certificate fingerprint logged at startup (`TLS certificate SHA-256: ...`) with
  the one the browser shows before accepting it.
* Use strong passwords (10 characters minimum is enforced). Failed logins are
  throttled and logged (`web login failed`, `audio login failed`), ready for fail2ban.

### Configuration

Environment variables (see `docker-compose.yml` or `packaging/linux/epicjam.env`):

| Variable | Default | Meaning |
|---|---|---|
| `NMP_AUDIO_BIND` / `NMP_HTTP_BIND` | `0.0.0.0:7400` / `0.0.0.0:8080` | UDP audio and HTTPS panel addresses |
| `NMP_ADMIN_PASSWORD` | random, logged once | password of the first `admin` account |
| `NMP_DATA_DIR` | `data` (`/data` in Docker) | users, secrets, certificate, sequences, recordings |
| `NMP_JITTER_FRAMES` | `2` | starting jitter buffer per musician (frames of 2.67 ms) |
| `NMP_JITTER_FIXED` | off | keep jitter buffers fixed instead of adaptive |
| `NMP_MONO_MIX` | off | send mono return mixes by default (half the downlink) |
| `NMP_CODEC_FIXED` | off | always PCM16, never switch a bad link to ADPCM + redundancy |
| `NMP_STUN_BIND` / `NMP_NO_STUN` | `0.0.0.0:3478` / off | STUN server for the browsers' video wall (open/forward this UDP port), or disable it |
| `NMP_MAX_CLIENTS` / `NMP_CLIENT_TIMEOUT_SECS` | `16` / `5` | capacity, silence before a musician is dropped |
| `NMP_PUBLIC_AUDIO_ADDR` | page host + port | address shown to musicians (NAT, proxy, port remap) |
| `NMP_TLS_CERT` / `NMP_TLS_KEY` / `NMP_TLS_HOSTNAMES` | self-signed | your certificate, or extra names in the self-signed one |
| `NMP_NO_TLS` / `NMP_COOKIE_SECURE` | off | plain HTTP behind a TLS reverse proxy (keep cookies Secure) |
| `NMP_SEQ_CHANNELS` | `1,2:4,5` | sequence channels: music left,right : click left,right |
| `NMP_CLIENTS_DIR` / `NMP_FFMPEG` | auto | client downloads folder, ffmpeg executable (default: next to the server, else `PATH`) |
| `NMP_LOG_FILE` | none | also write the logs to this file (background services) |
| `RUST_LOG` | `info` | log level |

### Using the control room

**Accounts.** Admins manage accounts on the **Users** page and are the only ones who
can kick musicians, upload or delete sequences and delete recordings. Every logged-in
user can drive the mixer, transport, metronome and recording, and change their own
password (which logs out their other browsers). Musicians use the same name and
password in the client.

<p align="center">
  <img src="docs/images/login.png" alt="EpicJam login page: user name and password, with an eye button to show the password" width="32%">
  <img src="docs/images/users.png" alt="EpicJam Users page: four musicians and the admin, with Make admin, Set password and Delete buttons, and a New user form" width="66%">
</p>

**Mixer.** One strip per musician: dB fader (double-click = 0 dB, wheel = fine), peak
meter with hold, **M** mute, **S** hear yourself from the server, **ST** stereo or mono
return mix, pan (double-click = centre), jitter buffer, kick. Then **SEQ**, **SEQ
CLICK**, **CLICK** (metronome) and **MASTER**. The **R** buttons choose what goes into
the recording besides the musicians.

**Sequences.** Upload a backing track (`.ac3`, or wav/flac/mp3/ogg/m4a), Load, Play.
The music (channels 1+2) stays stereo and the click (channels 4+5) is a separate
strip; a plain stereo file plays as music only. It is decoded once into memory and
played inside the audio tick: **no added latency**.

**Recording.** **REC** in the header records the mix to `recordings/` in **MP3 320
kbps** or **FLAC 24-bit**, stereo or mono (Recordings card). Encoding runs in a
separate ffmpeg process fed through a lock-free ring: it never delays the band. The
**▶** button next to a take plays it to everyone through the SEQ strip (level, mute,
transport).

**Join the jam.** Shows the server address to enter in the client and the client
downloads, each with an **id** (first 8 hex digits of its SHA-256): the client shows
the same id at the top right of its window and with `nmp-client version` when it is
exactly that build.

**Link quality and diagnosis.** The Link quality table shows, per musician, the link
mode of each direction (**PCM**, or **ADPCM+2** when the link is congested or lossy)
and the frames **recovered** from redundant copies. When a musician runs a latency
diagnosis from the client, its stage-by-stage breakdown and advice appear in the
**Latency diagnosis** card.

<p align="center">
  <img src="docs/images/diagnosis.png" alt="Latency diagnosis card on the web panel: about 58 ms mouth-to-ear, split into stages up and down (sound card input 10 ms and output 31.6 ms flagged, server jitter buffer flagged), with advice to use a low-latency driver and a smaller buffer" width="45%">
</p>

**Video wall and chat.** The video wall is a sidebar on the left and the chat a
sidebar on the right; each collapses to a thin rail (the chat rail counts unread
messages) and the browser remembers it. Every logged-in browser appears as a tile;
musicians playing only with the client show as compact "audio only" rows. **Camera** sends a small video (240x180,
15 fps, at most 150 kbit/s per viewer) directly to the other browsers; **Mic** adds
your voice to the chat (off by default; wear headphones, or the browser picks up your
instrument). Video pauses by itself while your audio link is degraded. Camera and
microphone need HTTPS (or `localhost`), and the STUN port (3478/udp) must be open
for browsers on different networks to see each other; a mesh works well up to ~5
cameras. Chat history is kept in memory (last 200 messages).

### Behind a corporate proxy / TLS inspection (e.g. Zscaler)

The image build downloads crates and packages, so it honours two optional variables,
read from your environment (nothing is stored in the final image):

* `http_proxy`: e.g. `http://proxy.example.com:80`; also used for HTTPS unless
  `https_proxy` is set.
* `EXTRA_CA_CERT`: base64-encoded CA certificate of the inspecting proxy (PEM, PEM
  bundle or DER). Compose passes it as a BuildKit **secret**, only mounted during the
  downloads (with plain `docker build`: `--secret id=extra_ca_cert,env=EXTRA_CA_CERT`;
  the packaging scripts do this for you).

Unset = plain build. A Zscaler client on the laptop may intercept Docker's traffic
even at home: an `unable to get local issuer certificate` error means
`EXTRA_CA_CERT` is needed.

## Client

The client is a single executable. Launched without arguments (double-click) it opens
the desktop window; the server offers it for download (**Join the jam**).

| Platform | Audio API (chosen automatically) | Runtime requirements |
|---|---|---|
| **Windows** | **ASIO** when a driver is installed, else WASAPI | none (single `.exe`) |
| **Linux** | **PipeWire** (low-latency quantum, real-time threads), else ALSA | Ubuntu 26.04 LTS or newer desktop: `libpipewire-0.3`, `libasound2` (installed by default); `chmod +x` after download |
| **macOS** | CoreAudio | `nmp-client-macos-aarch64` (Apple Silicon) or `nmp-client-macos-x86_64` (Intel) from the release page or the server; unsigned: `chmod +x nmp-client-macos-* && xattr -d com.apple.quarantine nmp-client-macos-*`. Allow microphone access for your terminal on first run |

In the window, enter the server, your user name and password (never saved; the eye
button shows it while typing), then **Connect**. Main controls: input gain, local monitor (prefer your interface's
direct monitoring), **Output** (headphones level), jitter buffer with **Auto** mode,
test tone, and the audio interface (driver, input, channel, **Stereo** to send two
channels, buffer). Tiles show round trip (with the link mode of each direction),
jitter buffer, device block and dropouts. **Diagnose latency** measures for ~5 s,
while you keep playing, and shows how many milliseconds each stage adds (sound card,
your Ethernet/Wi-Fi link, internet, server link and buffers, both directions) and
what to fix; the result also appears on the server's web panel.

Command line:

```sh
nmp-client devices                              # list audio devices
export NMP_PASSWORD='...'                       # or --password (visible in shell history)
nmp-client probe --server jam.example.com --user alice      # latency without a sound card
nmp-client run --server jam.example.com --user alice \
  --input-device "Scarlett" --input-channel 0 --buffer 128  # play
nmp-client diagnose --server jam.example.com --user alice   # same options as run: latency per stage
nmp-client version                              # version, build time, id
```

Useful `run` options: `--host ASIO|WASAPI|PipeWire|ALSA`, `--stereo-input` (send
`--input-channel` and the next one), `--test-tone`, `--local-monitor 0.8`,
`--self-monitor`, `--output-gain 0.8`, `--jitter-frames 2`, `--no-auto-jitter`.
Without a port, the server's default audio port 7400 is used.

**Latency tips**
* **Windows: use ASIO.** WASAPI shared mode delivers audio in 10 ms blocks; with ASIO
  the requested buffer is honoured (measured on a Valeton GP-200: 0.55 ms jitter, no
  underruns, versus 3.8 ms and ~26 underruns/s with WASAPI). Some old ASIO drivers
  are unstable (seen: Line 6 POD X3): use WASAPI with those.
* **Linux: PipeWire** is used automatically; for the lowest latency set a small
  quantum, e.g. `pw-metadata -n settings 0 clock.force-quantum 128`.
* Run your interface at **48 kHz** if it can (otherwise the client converts, ~0.5 ms).
* Ethernet rather than Wi-Fi, headphones, close uploads and streaming. If you hear
  crackles, the jitter buffer grows by itself (**Auto**); otherwise raise the buffer.
* Logs: the release window has no console; to capture them, run it from a terminal
  with `RUST_LOG=debug` (Windows `cmd`: `set RUST_LOG=debug` then
  `nmp-client-windows-x86_64.exe gui 2> client.log`).

### Building the clients

```sh
bash scripts/package-client.sh        # this OS -> dist/clients/nmp-client-<os>-<arch>[.exe]
TARGET=x86_64-apple-darwin bash scripts/package-client.sh  # cross target (here: Intel Mac from Apple Silicon)
bash scripts/package-client-linux.sh  # Linux client, built in Docker on Ubuntu 26.04 (from any OS)
```

`./epicjam.sh build` runs both, so the server (native or Docker) offers up-to-date
downloads. The Docker image always builds and includes the Linux client itself; the
Windows and macOS clients must be built on their own OS (the release workflow does it) before the image.

| Platform | Needed to **build** (not to run) |
|---|---|
| All | Rust (stable) |
| Windows | MSVC build tools, **LLVM** (`winget install --id LLVM.LLVM -e`), Steinberg ASIO SDK (downloaded by the script into `%LOCALAPPDATA%\ASIOSDK`) |
| Linux | `libpipewire-0.3-dev libspa-0.2-dev libasound2-dev libdbus-1-dev clang pkg-config libx11-dev libxkbcommon-dev libwayland-dev`, or just Docker with `package-client-linux.sh` |
| macOS | Xcode command-line tools |

If `libclang` is not found on Windows: `$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"`.
The ASIO SDK is not stored in this repository (Steinberg licence). ASIO SDK 2.3.5+
needs its root folder on the include path, which `scripts/package-client.sh` adds; for
a plain `cargo build`, set `CXXFLAGS` and `BINDGEN_EXTRA_CLANG_ARGS` to `-I<ASIO SDK folder>`
(a path without spaces).

## Development

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace          # unit tests + end-to-end engine tests over UDP (prints the latency)
```

```
crates/
  nmp-core/     pure building blocks: protocol, auth, codecs, adaptive link, jitter buffer, diagnosis model, metronome, DSP, resampler
  nmp-netprobe/ first-hop (local link) RTT probe, shared by client and server
  nmp-server/   real-time engine, mixer, sequences, recorder, users/TLS, web control room (web/)
  nmp-client/   audio I/O (ASIO, WASAPI, PipeWire, ALSA, CoreAudio), networking, desktop GUI, probe, diagnosis
docs/           architecture and images
packaging/      Linux systemd unit, settings and installer; Windows setup (Inno Setup)
scripts/        client and server packaging (bash)
```

Contributions are welcome: read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and
[.github/copilot-instructions.md](.github/copilot-instructions.md) (real-time rules
and conventions) first. Latency is the primary constraint: any change that adds
buffering, copying or a hop on the audio path must justify it.

## License

[MIT](LICENSE)
