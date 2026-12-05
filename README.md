# EpicJam

Low-latency **networked music performance**: rehearse with your band, everyone from
home, over a regular internet connection.

* **Server** (Rust, Docker): receives every musician over UDP, mixes, sends each one
  a personal *N−1* mix with an integrated metronome and optional backing sequence,
  records the mix (MP3 or FLAC, stereo) on demand, and serves an HTTPS control panel with accounts.
* **Client** (Rust, Windows / macOS / Linux): captures your instrument, plays back
  the mix. Includes a headless latency probe.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the design, latency budget and
trade-offs.

## Quick start

### One command: build & run

`epicjam.sh` at the repository root builds everything in release and starts the
server. It is a bash script: on Windows run it from **Git Bash** (plain `bash` in
PowerShell is WSL's, which does not see the Windows toolchain).

```sh
./epicjam.sh build              # client -> dist/clients, native server, Docker image
./epicjam.sh build --no-docker  # same without the Docker image
./epicjam.sh up                 # build, then run the server natively (default, Ctrl+C to stop)
./epicjam.sh up --docker        # build the client, then docker compose up -d --build
./epicjam.sh down               # stop the Docker stack
./epicjam.sh up -- --http-bind 127.0.0.1:8080   # extra arguments for the native server
```

The client is always built first, so the server (native or Docker) offers the
up-to-date binary for download. Build prerequisites: see [Client](#client) below.

### Server (Docker)

```sh
docker compose up -d --build
```

* Audio: UDP port `7400` must be reachable from the musicians (open it on the
  server firewall).
* Web panel: **https://localhost:8080** (bound to localhost by default; use
  `ssh -L 8080:localhost:8080 your-server` from your laptop, or publish the port).
  The certificate is self-signed: accept the browser warning once.
* Persistent data (users, TLS certificate, sequences, recordings) lives in the
  `epicjam-data` volume (`/data`), natively in `./data`.

Configuration via environment variables (see `docker-compose.yml`):
`NMP_AUDIO_BIND`, `NMP_HTTP_BIND`, `NMP_JITTER_FRAMES`, `NMP_MAX_CLIENTS`,
`NMP_CLIENT_TIMEOUT_SECS`, `NMP_CLIENTS_DIR`, `NMP_PUBLIC_AUDIO_ADDR`, `NMP_DATA_DIR`,
`NMP_ADMIN_PASSWORD`, `NMP_TLS_CERT` / `NMP_TLS_KEY` (your own certificate),
`NMP_TLS_HOSTNAMES`, `NMP_NO_TLS` (behind a TLS reverse proxy only), `NMP_FFMPEG`,
`NMP_SEQ_CHANNELS`, `NMP_MONO_MIX` (send mono mixes by default: half the downlink),
`RUST_LOG`.

The image is a multi-stage build: a `rust:alpine` stage compiles a static musl binary;
the runtime image is `alpine` + `ffmpeg` (sequence decoding and MP3 encoding run as
separate ffmpeg processes, never inside the audio engine), running as uid 10001.

Without Docker: `cargo run --release -p nmp-server -- --help` (ffmpeg must be on the
`PATH` for sequences and recording; everything else works without it).

#### Accounts and the control panel

On first start the server creates an **`admin`** account: its password is
`NMP_ADMIN_PASSWORD`, or a random one printed once in the logs
(`docker compose logs nmp-server | grep admin`). Admins manage accounts on the
**Users** page (create, delete, make/remove admin, set password); every logged-in user
can drive the mixer, sequence and recording, and change their own password. Musicians
use the same user name and password in the client: the audio handshake is a
challenge/response, the password never travels over UDP. Deleting a user disconnects
them at once.

The panel opens on the **mixer** (one vertical strip per musician: dB fader with
cubic taper, peak meter with hold, M mute, S hear self, ST stereo/mono return mix,
pan slider (double-click: centre), jitter-buffer stepper, kick;
then SEQ, SEQ CLICK, CLICK and MASTER strips). Double-click a fader for 0 dB, mouse
wheel for fine moves. Below: sequence transport, metronome, recordings, health tiles
and link quality. The page receives the live state over a WebSocket (`/api/ws`,
10 updates/s) instead of polling, so an open panel adds almost no traffic next to the
audio. **Join the jam** (header) opens the client download and server address.

#### Stereo

The mix is stereo: sequences keep their stereo image and each musician can be panned.
Each musician receives the **stereo** mix by default (~1.6 Mbit/s down) or, with ST
off, its mono fold-down (~0.8 Mbit/s, for weak connections). The client always plays
stereo (a mono mix is sent to both ears; a mono output device gets L+R).

#### Sequences (backing tracks with their own click)

Upload a sequence (`.ac3`, or wav/flac/mp3/ogg/m4a) in the Sequence card, then Load
and Play. The file must carry the music on channels 1+2 and its click on channels 4+5
(change with `NMP_SEQ_CHANNELS`, e.g. `1,2:3,4`); a plain stereo file plays as music
only. ffmpeg decodes it once into memory (stereo music, high-quality resampling) and the engine plays it inside its audio
tick like the metronome: **no added latency**. Everyone hears SEQ and SEQ CLICK; use
the server metronome (CLICK) only when there is no sequence.

#### Recording

**REC** in the header records the mix to `recordings/epicjam-<date>-<time>.mp3` or
`.flac`, listed for download in the Recordings card. The card chooses the format of the
next recording: **MP3 320 kbps** or **FLAC 24-bit** (lossless), **stereo** or mono.
ffmpeg receives the float mix, so the only quantization is the encoder's. Musicians are always recorded;
the **R** button on SEQ, SEQ CLICK and CLICK chooses which of them go into the file
(default: sequence music yes, clicks no). Recording costs the engine one extra mix and
a wait-free copy into a ring buffer; encoding runs in ffmpeg on another thread, and if
it ever falls behind, samples are dropped (and shown) rather than delaying the band.

#### Client downloads

The web panel's **Join the jam** card shows the server address to enter in the client
(with a copy button) and download buttons for the client binaries the server holds;
the visitor's OS is highlighted. The server only serves files named
`nmp-client-<os>-<arch>[.exe]` from its clients folder:

* **Native**: `NMP_CLIENTS_DIR` / `--clients-dir`, default a `clients` folder next to
  the server executable, else `./dist/clients`.
* **Docker**: `dist/clients/` is copied into the image at build time (`/clients`); or
  mount a folder on `/clients` (see `docker-compose.yml`) to change them without a rebuild.

`docker compose up -d --build` alone does **not** rebuild the client: it bakes in
whatever `dist/clients/` holds. Fill that folder by building on each platform (the
Windows client needs its toolchain, so it cannot be built inside the Linux image),
with `./epicjam.sh build` or just the client step:

```sh
bash scripts/package-client.sh
# Windows (Git Bash) -> nmp-client-windows-x86_64.exe
# Linux / macOS      -> nmp-client-linux-x86_64 / nmp-client-macos-aarch64
```

CI does this on Windows, Linux and macOS and bakes all three into the image it builds.

**Which build am I running?** Each download shows an **id** (first 8 hex digits of the
file's SHA-256). The client shows its own id at the top right of its window (hover for
version and build time) and with `nmp-client version`. Same id = byte-identical build.
The client is a single self-contained executable (the Windows one links the C runtime
statically: no installer, no VC++ redistributable). On Linux/macOS run `chmod +x`
after downloading; the macOS binary is unsigned (right-click > Open the first time).

The displayed address is the page's host name plus the audio port. Set
`NMP_PUBLIC_AUDIO_ADDR` (e.g. `jam.example.com:7400`) when musicians must use another
address (SSH tunnel to the panel, Docker port remapping, NAT).

#### Behind a corporate proxy / TLS inspection (e.g. Zscaler)

The image build downloads crates and Alpine packages, so it honours two optional
variables, read from your environment by `docker compose build` (nothing is stored in
the final image):

* `http_proxy` — e.g. `http://proxy.example.com:80`; also used for HTTPS unless
  `https_proxy` is set.
* `EXTRA_CA_CERT` — base64-encoded CA certificate of the inspecting proxy (PEM, PEM
  bundle or DER). Compose passes it as a BuildKit **secret**, only mounted during the
  downloads (with plain `docker build`: `--secret id=extra_ca_cert,env=EXTRA_CA_CERT`).

Unset = plain build. Note that a Zscaler client on the laptop may intercept Docker's
traffic even at home without any proxy: an `SSL peer certificate ... unable to get
local issuer certificate` error means `EXTRA_CA_CERT` is needed.

### Client

#### Build requirements

| Platform | Needed to **build** the client                                          |
|----------|-------------------------------------------------------------------------|
| All      | Rust (stable)                                                            |
| Windows  | MSVC build tools (Visual Studio C++), **LLVM** (libclang), ASIO SDK (auto) |
| Linux    | `libasound2-dev`, `pkg-config`, X11/Wayland headers (`libx11-dev`, `libxkbcommon-dev`, `libwayland-dev`) |
| macOS    | Xcode command-line tools                                                 |

These are **build-time only**: the resulting `nmp-client` binary needs nothing
special. On Windows it just uses the ASIO driver shipped with your audio interface
(or WASAPI if there is none).

Windows details (ASIO support is always compiled in on Windows):

1. **LLVM** is used by `bindgen` to generate the ASIO bindings. Install it once,
   from an administrator terminal:

   ```powershell
   winget install --id LLVM.LLVM -e
   ```

   If `libclang` is not found at build time, point to it:
   `$env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"`.

2. **Steinberg ASIO SDK**: not stored in this repository (Steinberg licence).
   `scripts/package-client.sh` (and so `./epicjam.sh`) downloads it once into
   `%LOCALAPPDATA%\ASIOSDK` and sets `CPAL_ASIO_DIR` for the build. A plain
   `cargo build` relies on asio-sys's own download into `%TEMP%`, which fails on some
   machines (PowerShell module errors): then set `CPAL_ASIO_DIR` to that folder.

Then, from Git Bash on Windows or any shell on Linux/macOS:

```sh
bash scripts/package-client.sh   # or: cargo build --release -p nmp-client
```

Launched without arguments (e.g. double-click), `nmp-client` opens a **desktop
window** (on Windows, release builds open no console window next to it; with
arguments, output goes to the terminal that launched it). It uses the same dark bento style: session (server, name, connect), levels
(input gain, segmented meters for what you send and what you hear, local monitor,
output level, jitter buffer with **Auto** mode, test tone), live tiles (round trip, jitter buffer, device block,
dropouts) and the audio interface (driver ASIO/WASAPI, input, channel, buffer, actual
sample rate). Settings are remembered between launches. The command line remains
available:

```sh
# Open the window explicitly
nmp-client gui

# List audio devices
nmp-client devices

# The password comes from NMP_PASSWORD (or --password, visible in shell history).
export NMP_PASSWORD='...'

# Measure network + server latency (no sound card needed).
# Without a port, the server's default audio port 7400 is used.
nmp-client probe --server jam.example.com --user alice

# Play
nmp-client run --server jam.example.com:7400 --user alice \
  --input-device "Scarlett" --input-channel 0 --buffer 128 --jitter-frames 2
```

In the window, enter the server, your user name and password (the password is never
saved). The **Output** fader sets the headphones level (band mix + local monitor);
`--output-gain` on the command line.

Useful `run` options: `--host ASIO|WASAPI` (audio driver API; ASIO is chosen
automatically when a driver is installed), `--test-tone` (send a 440 Hz tone instead
of the input), `--local-monitor 0.8` (software monitoring if your interface has no
direct monitoring), `--self-monitor` (hear yourself back from the server).

**Windows: use ASIO.** WASAPI shared mode delivers audio in 10 ms blocks whatever
buffer you request; frames then leave in bursts and the server needs ~5 frames of
jitter buffer for you. With the interface's ASIO driver the requested buffer
(e.g. 128 samples) is honoured. Measured on a Valeton GP-200: server-side jitter
0.55 ms and no underruns, versus 3.8 ms and ~26 underruns/s with WASAPI. With ASIO,
input and output always use the same driver.

**Sample rate**: the network runs at 48 kHz. Devices that cannot run at 48 kHz (many
guitar multi-effects are 44.1 kHz only) are converted on the fly with a low-latency
windowed-sinc resampler (~0.5 ms); the window shows when this happens. If the driver
reports a fatal error (e.g. a reset request), the client closes the session cleanly
instead of streaming on; just connect again. Some old ASIO drivers are unstable
(seen: Line 6 POD X3 crashes the client): use WASAPI with those.


**Jitter buffer**: in **Auto** mode (default; `--no-auto-jitter` to disable) the
client buffer grows by one frame after each dropout (up to 8 frames, ~21 ms) and
shrinks back after 30 s without one, down to the value you set.

**Logs**: the release window has no console. To capture logs (e.g. after a crash),
start it from `cmd` with `set RUST_LOG=debug` then
`nmp-client-windows-x86_64.exe gui 2> client.log`.

Tips: use Ethernet rather than Wi-Fi, headphones rather than speakers, and an audio
interface rather than the built-in sound card. If you hear crackles, raise
`--jitter-frames` (network) or `--buffer` (sound card; `--buffer 0` keeps the driver's).

## Development

```sh
cargo test --workspace                                # unit + loopback integration tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

Layout:

```
crates/
  nmp-core/     pure building blocks (protocol, codec, jitter buffer, metronome, DSP, resampler)
  nmp-server/   real-time engine, mixer, sequences, recorder, users/TLS, web panel (web/)
  nmp-client/   cpal audio I/O (ASIO/WASAPI/CoreAudio/ALSA), networking, desktop GUI, latency probe
docs/           architecture
```

## License

MIT
