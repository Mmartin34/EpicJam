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
  <img src="docs/images/server-panel.png" alt="EpicJam web control room: the video wall sidebar on the left with one camera and four audio-only musicians, the mixing console with a strip for each musician (one of them playing two separate tracks), the Soundcheck button, a backing sequence with its detected click tempo, the metronome synced to it and master while recording, and the band chat sidebar on the right" width="100%">
</p>

<p align="center">
  <img src="docs/images/client.png" alt="EpicJam desktop client, input mixer: eight strips (instrument picture, mute, tuner, pan, fader, meter, name) above the master gain and the level sent to the band, with the round trip, jitter buffer, device block and dropouts in the status bar" width="100%">
</p>

<p align="center"><i>Top: the web control room: video wall (left), mixer, chat (right). Bottom: the musician's client and its input mixer.</i></p>

---

## Why EpicJam

Playing together over the internet only works if the sound arrives **within a few
milliseconds**. Beyond ~30 ms mouth-to-ear, a band can no longer keep a tempo.
Video-call tools add 100-300 ms; EpicJam is built from the ground up for the opposite
goal: **add as little as possible on top of the network itself**.

* **Low latency by design**: raw PCM over UDP (zero codec delay), 1.33 ms frames,
  statistical jitter buffers (sized from the late arrivals of the last 15-30 s, like
  Jamulus' auto mode) with clock drift compensation, real-time thread priority and
  DSCP "expedited forwarding" packet marking. Measured on the server: **~2.6 ms**
  from a musician's packet to the others' mix (localhost, median).
* **One central mix**: each musician receives a personal **N−1** mix (everyone but
  themself, who they hear locally without delay), in **stereo**, at the volumes they chose
  for each of the others: turning the guitar down in your headphones changes nothing for
  the rest of the band.
* **Made for rehearsals**: server **metronome** inside the mix (sample-aligned for
  everybody), **drum machine** (14 styles, from rock to bossa nova), **backing sequences** with their own click (e.g. 5.0 AC3 files),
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
| **No garbage collector** | No pauses, ever. The audio engine runs a fixed 1.33 ms tick with no allocation, lock or system call on the hot path: memory is preallocated and reused. |
| **Fearless concurrency** | The real-time engine, the web panel (async tokio/axum), the recorder and the decoder threads share data only through lock-free rings and message channels; the compiler rejects data races. |
| **Memory safety** | Every network packet is parsed by bounds-checked, zero-copy code: no buffer overflows on an internet-facing UDP port. |
| **Zero-cost abstractions** | Codecs, frame sinks and audio backends sit behind traits; the mixer and resampler compile to tight loops (mix of 16 musicians: a few µs per frame). |
| **Single static binaries** | The server is one static binary (no OpenSSL: TLS is rustls); the Docker image is `scratch` plus a minimal ffmpeg, **~47 MB** including all client downloads. The Windows client is one `.exe`, no installer. |
| **Cross-platform audio** | One code base (cpal) for ASIO and WASAPI on Windows, PipeWire and ALSA on Linux, CoreAudio on macOS. |
| **Tested end to end** | Pure logic (protocol, jitter buffer, mixer, metronome, resampler, auth) is unit-tested; the engine is tested over real UDP sockets, including latency and security checks. |

## Features

**Audio**
* 48 kHz, 64-sample frames (1.33 ms), 16-bit PCM: no compression delay.
* Adaptive link: a congested or lossy direction (Wi-Fi, saturated upload) switches
  to ADPCM with redundant copies of the previous frames, still with no codec delay,
  so isolated lost packets are rebuilt instead of concealed; back to PCM when clean.
* Silence frames: while a musician (or the whole band) is not playing, packets carry
  no sound, just a few bytes (-72 % up, -86 % for a stereo return mix), and the first
  note goes out at once: no added latency.
* Stereo return mix, or its mono fold-down to halve the download (each musician's
  choice, in the client); inputs
  sent as **mono**, as a **stereo** pair (any two channels: keyboards, stereo effects),
  or as **two separate tracks** (e.g. voice + guitar), each with its own volume and pan
  for everyone who listens, for the bandwidth of a stereo uplink.
* **Personal mix**: in the client, each musician sets how loud **they** hear every other
  musician, the drum machine, the sequence and the clicks. Remembered for each musician
  from one rehearsal to the next. No added latency.
* **Soundcheck**: one click measures every track for 8 s (return mixes muted) and sets every
  musician's **input gain** (saved by their client) so all musicians arrive at the same level, flagging clipping and too-quiet
  inputs. Gain only: no added latency.
* **Instrument** per track, chosen in the client (voice, guitars, bass, drums or
  one piece of the kit, keys, brass, strings...): shown with a picture on the musician's strip in the console.
* Statistical jitter buffers on both sides: an isolated late packet costs one concealed
  frame, not latency; latency trimming after bursts; clock drift between sound cards
  compensated by an inaudible resampling (no periodic skips).
* High-quality sample-rate conversion for devices stuck at 44.1 kHz (~0.5 ms).
* Click-free loss concealment, NAT rebinding, real-time thread priority, DSCP EF marking.

**Rehearsal tools**
* Metronome rendered into the mix (BPM, beats per bar, accent, level), which can
  **follow a sequence's click track** (tempo, bar and beats detected at load time),
  or be played by each client **ahead of time** (latency-compensated local click), so
  every musician lands on the beat at the server whatever their distance.
* Drum machine played by the server for the whole band: 14 styles with several grooves
  each, in 4/4, 3/4, 6/8 or 12/8, 4 drum sounds, its own fills and variations, at the
  metronome's tempo, driven by anyone from the control room.
* Backing sequences: music in stereo plus their own click track (any ffmpeg-readable
  file; AC3 5.0 layout by default), decoded once, played sample-accurately; several
  files can be uploaded at once.
* Recording of the full mix, MP3 320 kbps or FLAC 24-bit, stereo or mono, choosing
  which of sequence / clicks go into the file; playback of a take into the band mix;
  bulk deletion of takes.

**Control room (web)**
* Console-style mixer **of the recording**: one strip per musician (fader, peak meter, pan,
  **R** to record them or not), drums, sequence, click and master strips. It changes nothing
  in the musicians' headphones. Each meter holds its
peak for a moment, then lets it fall; the held value is shown above the fader (orange
above -12 dBFS, red near 0; click to reset). Meters follow the fader; a red
**CLIP** says that a musician arrives too loud, whatever the fader.
* Live state pushed over a WebSocket, link quality per musician (RTT, jitter, loss,
  link mode of each direction) and the musicians' latency diagnoses.
* **Video wall and text chat**: small camera tiles (240x180, peer-to-peer between
  browsers, never through the server or the audio), choice of camera and chat
  microphone, optional chat microphone (off by default), video paused automatically
  while your audio link is degraded (unless "Keep camera on"), camera reopened by
  itself if the system stops it.
* Accounts with admin role (mute a musician for everyone, disconnect or temporarily block a user), HTTPS, client
  downloads with build fingerprints; the EpicJam version is shown in both UIs.

**Client**
* Desktop window (egui) or command line; ASIO (Windows), PipeWire (Linux), CoreAudio.
* Input/output meters, local monitoring, output level, test tone, latency probe.
* **Practice** without a server: hear yourself with your effects, tune, prepare your sounds.
* **Latency diagnosis** on demand: where the milliseconds go, stage by stage, in both
  directions (sound card, client, your Ethernet/Wi-Fi link, internet, server link,
  server buffers), with plain-language advice.

**Security**
* Argon2id password hashing; challenge/response audio login (the password never
  travels); every client packet authenticated with a session key.
* Login throttling, strict Content-Security-Policy, roles, hardened container
  (non-root, read-only, no capabilities) and systemd unit.

See **[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)** for the design, the latency budget
and the trade-offs, and **[docs/SEQUENCES.md](docs/SEQUENCES.md)** for sequence
diagrams of the protocols (join, audio path, control, video wall, STUN/ICE).

## Quick start

### 1. Run the server

**Ready-made packages**: the [Releases](https://github.com/Mmartin34/EpicJam/releases)
page has a **Windows server installer** (`EpicJam-Server-Setup-*.exe`: background
service at boot, firewall rules, admin password chosen during the setup or generated
and shown at the end) and a **Linux
server package** (`epicjam-server-*-linux-x86_64.tar.gz`: `tar xzf`, then
`sudo ./epicjam/install.sh`, which asks for the admin password), both including the
Windows, Linux and macOS clients, plus the
clients alone.

**Docker** (any Linux host, or Docker Desktop):

```sh
docker compose up -d --build
docker compose logs nmp-server | grep admin     # first admin password
```

* Forward **UDP 7400** (audio) from your router to the server.
* The control room is on **https://localhost:8080** (self-signed certificate; typing
  `http://` on that port redirects to `https://`). To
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

The native dev server keeps its data (accounts, TLS certificate, logs) in `./tmp`, so a
machine-wide `NMP_DATA_DIR` — set by the Windows installer to `C:\ProgramData\EpicJam` —
never hijacks a dev run. Use another folder with
`./epicjam.sh up -- --data-dir <dir>`.

### Deployment options on Linux

| Option | Command | Notes |
|---|---|---|
| **Docker Compose** | `docker compose up -d --build` | Recommended. Hardened: non-root, read-only, no capabilities, `rtprio` limit for the audio thread. Data in the `epicjam-data` volume. |
| **Docker + HTTPS proxy** | `EPICJAM_DOMAIN=jam.example.com docker compose -f docker-compose.yml -f docker-compose.proxy.yml up -d` | Adds Caddy with an automatic Let's Encrypt certificate. Best for internet exposure. |
| **Native (systemd)** | release `.tar.gz` (or `./epicjam.sh package`), then `sudo ./epicjam/install.sh` on the server | Static binaries in `/opt/epicjam`, settings in `/etc/epicjam/epicjam.env`, data in `/var/lib/epicjam`, sandboxed unit with `LimitRTPRIO`. Any x86_64 distribution. |
| **ARM64 (Raspberry Pi 4/5)** | download `epicjam-server-*-linux-aarch64.tar.gz` from the release, then `sudo ./epicjam/install.sh` | Built natively on an ARM runner (no emulation) by the Release workflow, like x86_64. The *ARM64 server* workflow (Actions) still builds one on demand from a branch. |
| **From source** | `cargo run --release -p nmp-server -- --help` | Needs ffmpeg on the `PATH` for sequences and recording. |

The Docker image is a multi-stage build: a static musl server, a **minimal static
ffmpeg compiled from source** with only the codecs EpicJam uses, and the Linux client
built on Ubuntu; the runtime image is `scratch` (~47 MB, it was 232 MB on Alpine).

### Windows server

The release installer (or `bash scripts/package-server-windows.sh`, which needs Inno
Setup 7 (`winget install --id JRSoftware.InnoSetup.7 -e`; 6.6+ also works) for its
dark wizard, and Docker) installs the server in `Program Files\EpicJam Server` with a
minimal ffmpeg and the clients, keeps the data in `C:\ProgramData\EpicJam` (readable
by administrators only; the uninstaller asks whether to delete it, kept by default)
and runs it as a background scheduled task
at boot (as SYSTEM, high priority). Logs: `C:\ProgramData\EpicJam\logs\server.log`
(Start menu > EpicJam server log). When it finds data from a previous installation,
the setup asks for an **Update** (keeps accounts, passwords, recordings and settings;
default, and what a silent install does) or a **Clean install** (deletes that data
after a confirmation). The `admin` password page only appears on a first or clean
install (leave it empty to generate one: it is then shown at the end of the setup and
kept in `initial-admin-password.txt` until an admin changes it). Lost admin password:
in an administrator console, `nmp-server --data-dir C:\ProgramData\EpicJam --init
--reset-admin --admin-password-file <file>` (first line = new password) gives the
`admin` account that password back (recreated if deleted) and changes nothing else. It also sets
`NMP_DATA_DIR` machine-wide, so `nmp-server.exe` started by hand uses the same data
(and accounts) as the background task instead of a new `data` folder.

### Starting and stopping the server

The audio engine (UDP) and the control room (web) are one process: stopping it stops
both.

| Platform | Stop / start now | Do not start at boot / start at boot again |
|---|---|---|
| **Windows** (PowerShell *run as administrator*) | `Stop-ScheduledTask "EpicJam Server"` / `Start-ScheduledTask "EpicJam Server"` | `Disable-ScheduledTask "EpicJam Server"` / `Enable-ScheduledTask "EpicJam Server"` |
| **Linux** (systemd) | `sudo systemctl stop epicjam` / `sudo systemctl start epicjam` | `sudo systemctl disable epicjam` / `sudo systemctl enable epicjam` |
| **Docker** | `docker compose stop` / `docker compose start` | `restart: "no"` instead of `unless-stopped` in `docker-compose.yml` |

On Windows the task runs as SYSTEM, so it is only visible to an **elevated**
administrator: a normal PowerShell or Task Scheduler window answers "Access denied"
(open them with *Run as administrator*; in the Task Scheduler: task "EpicJam Server",
End, Run, Disable). Start menu > EpicJam > **Start EpicJam server** does it with one
click (Windows asks for administrator approval). Admins can also stop it from the control room (**Users** page, Server
card: **Stop the server**); start it again with the commands above (Docker restarts
the container by itself: use `docker compose stop` to keep it down). To refuse
musicians without stopping the server, block their accounts on the Users page.

### Publishing a release

Push a version tag: GitHub Actions (`.github/workflows/release.yml`) builds both
clients, both server packages and publishes them with checksums. The release text
starts with `.github/release-notes/<tag>.md` when that file exists (commit it before
tagging).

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
* **Video wall**: nothing more to forward; browsers use a public STUN server
  (`NMP_STUN_URLS`). To keep the musicians' IPs away from it, set
  `NMP_STUN_URLS=none` and forward UDP 3478 (own STUN server) instead.

### Configuration

Environment variables (see `docker-compose.yml` or `packaging/linux/epicjam.env`):

| Variable | Default | Meaning |
|---|---|---|
| `NMP_AUDIO_BIND` / `NMP_HTTP_BIND` | `0.0.0.0:7400` / `0.0.0.0:8080` | UDP audio and HTTPS panel addresses |
| `NMP_ADMIN_PASSWORD` | random, logged once | password of the first `admin` account |
| `NMP_ADMIN_PASSWORD_FILE` | none | same, read from a file (installers, Docker secrets) |
| `NMP_DATA_DIR` | `data` (`/data` in Docker) | users, secrets, certificate, sequences, recordings |
| `NMP_JITTER_FRAMES` | `2` | starting jitter buffer per musician (frames of 1.33 ms) |
| `NMP_JITTER_FIXED` | off | keep jitter buffers fixed instead of statistical |
| `NMP_CODEC_FIXED` | off | always PCM16, never switch a bad link to ADPCM + redundancy |
| `NMP_NO_SILENCE_FRAMES` | off | always send the full return mix, even when nobody plays |
| `NMP_STUN_URLS` | `stun:stun.cloudflare.com:3478,stun:stun.l.google.com:19302` | public STUN for the browsers' video wall, queried by the browsers themselves (no port to forward; the providers see the musicians' public IPs, never media; two ports because some networks block UDP 3478). Comma-separated `stun:host[:port]` (max 4, no `turn:`), or `none` |
| `NMP_STUN_BIND` / `NMP_NO_STUN` | `0.0.0.0:3478` / off | own STUN server, or disable it. Only useful from the internet if this UDP port is forwarded: with `NMP_STUN_URLS=none` it keeps the musicians' IPs in-house |
| `NMP_MAX_CLIENTS` / `NMP_CLIENT_TIMEOUT_SECS` | `16` / `5` | capacity, silence before a musician is dropped |
| `NMP_PUBLIC_AUDIO_ADDR` | page host + port | address shown to musicians (NAT, proxy, port remap) |
| `NMP_TLS_CERT` / `NMP_TLS_KEY` / `NMP_TLS_HOSTNAMES` | self-signed | your certificate, or extra names in the self-signed one |
| `NMP_NO_TLS` / `NMP_COOKIE_SECURE` | off | plain HTTP behind a TLS reverse proxy (keep cookies Secure) |
| `NMP_SEQ_CHANNELS` | `1,2:4,5` | sequence channels: music left,right : click left,right |
| `NMP_CLIENTS_DIR` / `NMP_FFMPEG` | auto | client downloads folder, ffmpeg executable (default: next to the server, else `PATH`) |
| `NMP_LOG_FILE` | `<data>/logs/server.log` | log file, rotated at each start and at 8 MB (the 5 previous ones are kept as `server.1.log`...) |
| `NMP_NO_LOG_FILE` | off | console logs only |
| `RUST_LOG` | `info` | log level |

**Troubleshooting**: admins get a **Troubleshooting** button at the top of the control
room (also on the **Users** page): a ZIP with the server's log files (current and previous runs), its version
and configuration (no password), the machine's description and the live state
(musicians, link statistics, late ticks). A run that did not end normally (crash,
killed) is reported at the next start.

### Using the control room

**Accounts.** Admins manage accounts on the **Users** page and are the only ones who
can mute a musician for everyone, kick musicians, start a soundcheck, upload or delete sequences and delete recordings. On the Users
page they can also **Disconnect** someone (ends their audio session and logs them out
of the control room; they may come back) or **Block** them for 15 min, 1 hour, 1 day,
7 days or until unblocked (no audio, no control room meanwhile; kept across restarts).
Every logged-in
user can drive the mixer, transport, metronome, drum machine and recording, and change their own
password (which logs out their other browsers). Musicians use the same name and
password in the client.

<p align="center">
  <img src="docs/images/login.png" alt="EpicJam login page: user name and password, with an eye button to show the password" width="32%">
  <img src="docs/images/users.png" alt="EpicJam Users page: four musicians (one blocked for a while) and the admin, with Make admin, Set password, Disconnect, Block / Unblock and Delete buttons, a New user form, and a Server card to stop the server" width="66%">
</p>

**Recording mix.** The console's faders are for the **recording only**: moving them changes
nothing in anybody's headphones. Each musician sets what they hear in their own client
(**You hear**, below). One strip per musician: dB
fader (double-click = 0 dB, click then wheel = fine: an unclicked control never takes the
wheel, so scrolling the page cannot change a level), peak
meter with hold, pan (double-click = centre) and **R**: in the recording or not. A musician
sending **two tracks** gets a second strip (`#id · 2`), with its own fader, pan and R. Then
**SEQ**, **SEQ CLICK**, **DRUMS** (drum machine), **CLICK** (metronome) and **MASTER**. The
meters move even when nothing is recorded: set your levels beforehand.

**Musicians.** The list of who is connected, with two buttons for admins. **Mute for
everyone** takes a musician out of all the mixes and of the recording, for example when a
microphone howls: their client tells them. It holds until an admin unmutes them, even if they
reconnect, or until the server restarts. **✕** disconnects them. The size of the server's
buffer for each musician is in Link quality, whatever the mixer. Whether a musician receives a stereo or mono
return mix is their choice in the client, shown in the **Mix** column of Link quality.

**Input gain and soundcheck.** The **input gain** is like the trim
of a mixing desk: it changes how loud a musician arrives, for the whole band. It belongs to the
musician, in **You send** of their client, which applies it before sending and saves it, so
their setup stays calibrated from one session to the next (−40..+24 dB). The
**Soundcheck** button (admins) evens out the levels, which differ with every
instrument, interface and setting: everyone plays normally for 8 s with the return
mixes muted (nobody gets blasted), each track's loudness is measured (K-weighted like
LUFS meters, silences ignored) and its input gain set so every track arrives at about
−20 dB RMS. One shot, nothing moves afterwards. Each strip and each client show the
result and what a gain cannot fix: **clipped** (lower the interface's gain if it still
distorts), **very quiet** (raise the interface's gain: digital gain also raises the
noise), **no signal**. Everyone then sets their own balance in **You hear**. No added latency.

**Sequences.** Upload one or several backing tracks (`.ac3`, or wav/flac/mp3/ogg/m4a),
Load, Play.
The music (channels 1+2) stays stereo and the click (channels 4+5) is a separate
strip; a plain stereo file plays as music only. It is decoded once into memory and
played inside the audio tick: **no added latency**. With **Detect tempo** ticked before
Load, the click track is
analysed: its tempo and bar (from the accented clicks, else 4/4 is assumed) are shown
under the sequence. **Sync seq.** (metronome card) locks the metronome on the
sequence's clicks: same tempo and bar, each beat starting exactly on a sequence click
(tempo changes included). The server click itself can stay off: the beat display
then follows the sequence.

**Drum machine.** On the right of the mixer. Choose a **style** (rock, punk, metal, pop,
ballad, disco, funk, soul, hip-hop, blues, jazz, country, reggae, bossa nova), then Play:
the whole band hears it, and any logged-in user can change it while it plays. **Groove**
chooses what the drummer plays in that style (at least four ways in 4/4, two or three in
the others), or **Varied** to go through them, a new one every four bars. **Drum sound** is
the instrument it is played on: rock, studio, brushes or electro, whatever the style.
**Time signature** offers 4/4 and, where the style is really played so, 3/4 (rock, ballad,
blues, jazz, country), 6/8 (rock, pop, ballad, soul, blues) and 12/8 (ballad, soul, blues).
The tempo is the metronome's, whose beats and bar follow the drums. In 6/8 and 12/8 it
counts the big beats, of three eighth notes each: a slow blues in 12/8 is at 60 BPM, not
180. A new style, time signature, groove or part is heard from the next bar. It does not
loop: some notes are left to chance, each drum has several takes and the playing is
slightly human. **Part** chooses the verse, the chorus or both in turn (Auto), and **Fill
every** ends every 4, 8 or 16 bars with a fill. Each musician sets how loud
they hear it in their client (**You hear**); the **DRUMS** strip is its level in the recording. It is rendered inside the audio tick: **no added latency**. As with a
sequence, everyone plays along with what reaches them. It does not follow a sequence's
click.

**Recording.** **REC** in the header records the mix to `recordings/` in **MP3 320
kbps** or **FLAC 24-bit**, stereo or mono (Recordings card). Encoding runs in a
separate ffmpeg process fed through a lock-free ring: it never delays the band. The
**▶** button next to a take plays it to everyone in place of the sequence (with its transport; each musician's
volume is **Sequence** in You hear). Admins can tick several takes (or **All**) and **Delete selected**.

**Help.** The **Help** button (header) opens a page explaining what you send and
hear, the recording mix, soundcheck, the clicks and the local click, sequences, video, latency and
administration.

**Join the jam.** Shows the server address to enter in the client and the client
downloads, each with an **id** (first 8 hex digits of its SHA-256): the client shows
the same id in its window (**Diagnostics**) and with `nmp-client version` when it is
exactly that build. After a server update that changes the protocol, an older (or
newer) client trying to connect is told so ("this server runs a newer EpicJam…:
download the client again from Join the jam") instead of getting no answer: the
server answers its join request with a small version notice. Behind an internet box (NAT) that forwards another public port to
the server, an admin sets the **Public audio port** there (saved in
`<data>/join.json`): the copied address then uses it. **Open EpicJam** opens the
client already on the computer with the server address and the user name filled in
(an `epicjam://` link: the client registers itself as its handler when it starts, on
Windows and Linux; the password is never part of the link).

**Layout.** Every panel folds (chevron on its title) and moves: drag the dotted grip
left of its title to another place of the grid; drop the Video or Chat sidebar onto
the other to swap their sides. The arrangement is saved per account on the server
(`<data>/layouts.json`), so each user finds theirs on any browser; **Reset layout**
(header) puts everything back.

**Link quality and diagnosis.** The Link quality table shows, per musician, the link
mode of each direction (**PCM**, or **ADPCM+2** when the link is congested or lossy)
and the frames **recovered** from redundant copies. When a musician runs a latency
diagnosis from the client, its stage-by-stage breakdown and advice appear in the
**Latency diagnosis** card. Every diagnosis is also saved on the server
(`<data>/diagnoses.json`, newest 500) and listed in the **Diagnosis history** card
(date, musician, total, verdict; click a line for the details), also after the
musician left or the server restarted; admins remove selected ones or all of them.

<p align="center">
  <img src="docs/images/diagnosis.png" alt="Latency diagnosis card on the web panel: about 58 ms mouth-to-ear, split into stages up and down (sound card input 10 ms and output 31.6 ms flagged, server jitter buffer flagged), with advice to use a low-latency driver and a smaller buffer" width="45%">
</p>

**Video wall and chat.** The video wall is a sidebar on the left and the chat a
sidebar on the right (they can swap sides); each collapses to a thin rail (the chat
rail counts unread messages), saved with your layout. Every logged-in browser appears as a tile;
musicians playing only with the client show as compact "audio only" rows. **Camera** sends a small video (240x180,
15 fps, at most 150 kbit/s per viewer) directly to the other browsers; **Mic** adds
your voice to the chat (off by default; wear headphones, or the browser picks up your
instrument). The two lists under the buttons choose the camera and the chat
microphone (any device the browser sees, e.g. a USB headset; the list shows names once
the browser was allowed to use a camera or microphone). Video pauses by itself while
your audio link is degraded, to leave it the bandwidth: tick **Keep camera on** to
prevent it. A camera stopped by the system (unplugged, taken by another application,
laptop sleep) is reopened automatically while Camera is on. Camera and
microphone need HTTPS (or `localhost`). Browsers on different networks find each
other through public STUN servers (`NMP_STUN_URLS`, Cloudflare and Google by default): no
extra port to forward. Strict NATs (some 4G and corporate networks) cannot connect
peer to peer; a mesh works well up to ~5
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

The window has four views. **Setup** holds the server, the sound card and the quality of the
connection. **You send** is your sound, as the whole band hears it: input gain, effects,
input mixer. **You hear** is what reaches your headphones: a volume for each musician, which
changes nothing for the others. **Diagnostics** shows where the latency comes from. **Connect** is
at the top right, in every view. The bar at the bottom always shows the round trip,
jitter buffer, device block and dropouts; a click on it opens Diagnostics.

The window is in **English or French**: the language of the computer at first, then the one chosen at
the bottom of Setup, on that computer only. The change is immediate, even while playing.

**Practice**, next to Connect, plays your inputs with their effects to you alone: no server, no
password, nothing is sent. Choose your sounds, set your mixer or tune, then **Stop practice** and
**Connect**: your settings stay. Practice and a session cannot use the sound card together, so each
one waits for the end of the other. In practice the bar at the bottom shows its own **Practice
volume** (how loud you hear yourself, on headphones or speakers: neither your monitor in **You hear** nor
what the band will hear changes), the level you hear and the delay with which you hear
yourself (your sound card's, and the short wait between its input and its output). Switch your interface's direct monitoring off, or the plain sound covers the
effects, and use headphones: a microphone near speakers howls. The metronome comes from the server:
there is none in practice.

Every card of Setup and Diagnostics folds (chevron on its title) and moves (drag the
dotted grip left of its title: into either of the two top columns or the full-width list
below); the arrangement is saved with the client's settings on that computer, and
**Reset layout** (under the cards, once changed) puts it back.

**Setup**, *Server*: the address, your user name and password (never saved; the eye
button shows it while typing). Started from **Open EpicJam** in the control room's Join
the jam, the window opens with the server and user filled in. Once connected, the card shows the data sent and received (MB) and the
current rates.

*Sound card* (fixed while connected): driver, input, buffer, and **channels**: Mono,
Stereo (any two channels as left and right), **2 tracks** (two channels sent as separate
tracks, each with its own strip on the server, e.g. voice + guitar) or **Mixer** (offered
whatever the number of inputs: mixes up to the first 8 inputs in the client and sends the
result in mono, stereo or 2 tracks, its **sent as** choice; no added latency, no extra
upload).

*Connection quality* (rest the mouse on a setting: a tip says what it does and what it costs): the **jitter buffer**, with **Auto** mode (it then shows the size it
chose; off: a fixed size of your choice), the **return mix** (stereo, or mono for half the
download) and **Hear myself**: the server adds your own signal to your mix, after the whole
round trip. It is a test of what the band hears, not a monitor to play with (use **You** in
*You hear*, or your interface's direct monitoring).

**You send**: what the whole band hears, as the badge at the top reminds you (or "Only you, in
practice"). On the left, your inputs; on the right, the effects of the chosen one. Each input has
its **Instrument** (shown with a picture on your strip in the others' clients and in the control
room), its **Input gain** (a soundcheck may set it: the slider follows), its level as it comes
**In** from your interface and as it is **Sent**, after the effects and the gain. **CLIP** lights
up when the input is too loud for your interface, which no gain repairs. The gain comes after the
amp: it changes how loud you are, not how much the amp distorts.

*Input mixer* (**Mixer** under Channels, in Setup): one large strip per input, up to 8:
instrument, mute, tuner, **FX** (effects of a voice, a guitar or a bass), pan (stereo) or
**T1** / **T2** (which track it goes to, in 2 tracks), a **Gain** knob (−40..+24 dB, to raise a
quiet microphone), fader and meter. A click on **FX** or on the name of a strip opens its
effects, with the strip on the left; **All inputs** goes back. At the bottom, the gain of what
is sent (one per track in 2 tracks: the one that a soundcheck sets) and its level. The three add up: a strip at
+6 dB of Gain and −2 dB of fader, in a track at +3 dB, is sent at +7 dB. A
taller window gives longer faders. The instrument shown to the others follows from those of the
strips: pieces of a drum kit show as Drums, a guitar and a voice as Guitar + voice, other mixes
as Other.

*Tune* (once connected or in practice, for a guitar or a bass; a tuning fork on a narrow strip)
opens a tuner on that input, with the head of that instrument: it lights the string you play and says
which way to turn the peg. **Auto** finds the string; click a note to tune that string
only. **Half step down** is for E flat tuning, **Chromatic** takes any note, and a bass
has **4** or **5 strings**. The band does not hear that input until you close the tuner;
your other inputs are still sent.

**You hear**: one strip per musician (two for one who sends two tracks) and one for each of
the drum machine, the sequence, its click and the metronome, with a volume, **M** and, for the
musicians, a pan. **Only you hear these changes**: neither the others nor the recording are touched. They
are kept for the next rehearsals, for each musician by name; **Reset** puts the strips on screen back to
0 dB. A musician muted by an admin is marked **Muted**. The last strip, **You**, is your local
monitor: your own sound, straight from this computer (prefer your interface's direct
monitoring, and leave it at 0). It needs a server and a client that both know personal volumes: with an
older server, the view says so.

Below, for everything you hear:

- **Headphones**: the volume of the whole, and its level.
- **Your monitor**, while an input has its reverb or delay on: **Everything** (direct monitoring
  off, or you hear yourself twice) or **Reverb, delay** only (direct monitoring on: your interface
  already gives you your sound, without delay; it stays so when you switch the effects off).
- **Local click** (ahead of time, on by default) plays the
  server's metronome here, early by your latency (sound card, network, server buffer),
  so that what you play reaches the band exactly on the beat; the server then stops
  sending you its click, and the client shows how far ahead it plays (fine tuning in
  ms, usually 0). No added latency.

The drum machine, the sequence and the metronome are started and stopped in the control room.
During a soundcheck, the top of the window tells you to play and then shows the result; it also
says so when an admin muted you.

*Effects*, in You send: each has
its switch and knobs (drag up or down, double-click for the default), and **All effects** is there to
compare with the plain sound. Each input has its own effects, in the order the sound goes through
them. For a voice:

- **Low cut**: removes pops, rumble and stand noise.
- **Compressor**: evens out soft and loud notes. Set your input gain first (or run a
  soundcheck): it works on the level you send.
- **EQ**: low, mid and high.
- **Delay**: echoes, at a free time or on the band's tempo (1/4, dotted 1/8 or 1/8 note;
  known once connected, with **Local click** on).
- **Reverb**: the sound of a room.

For an electric guitar plugged straight into the interface (instrument input):

- **Noise gate**: silence between the notes. Raise the threshold until the noise stops.
- **Gain**: pushes the amp harder; **Compress** evens out the notes, for clean sounds.
- **Amp**, at the top with its picture: **Clean**, **Crunch** (British rock amp) or **Lead**, or
  a **captured amp**, below. Click the picture or the name to choose one in pictures, or go from
  one to the next with the arrows.
- **Cabinet**: the sound of a guitar speaker. Keep it on with the amp; leave both off if
  your own amplifier or pedalboard already does it. To use your own cabinet responses (IR,
  WAV files), drop them on the window or put them in the folder that the menu opens.
- **EQ**, **Delay** and **Reverb** as above, and **Chorus**: wider, slightly moving.

For an acoustic guitar: **Low cut** (boom of the body), **Compressor**, **EQ**, **Chorus** and
**Reverb**, as above.

For a bass plugged straight into the interface (instrument input):

- **Noise gate**, **Compressor** and **EQ** as above, the EQ tuned for a bass.
- **Octaver**: adds the note one octave below. One note at a time, no chords.
- **Auto-wah**: a filter that opens with each note, for funk. **Sense** sets how easily.
- **Amp**: distorts what is above the lows, which go around it and keep their weight. Or a
  **captured amp**.
- **Cabinet**: a bass speaker, or your own files, as for a guitar.

**Captured amps** are real amps and pedals learned by a small neural network: the `.nam` files
of [Neural Amp Modeler](https://www.neuralampmodeler.com/). The client includes a bass
rig, clean and driven, and downloads 16 other amps if you ask for them: **Download 16 real amps**,
next to the picture of the amp or where you choose one. They come straight from
[where they are published](https://github.com/pelennor2170/NAM_models), under the GNU GPL v3, and
are not part of EpicJam. Many others are free, for example on
[TONE3000](https://www.tone3000.com): drop one on the window, or put it in the folder that
**Open the folder…** shows where you choose an amp. A guitar is not offered the bass amps, nor the other way round; your own files
are offered to both. The pictures are drawings made for EpicJam, which only suggest the look of
each amp; to see your own picture instead, put it in the same folder under the same name
(`My amp.nam`, `My amp.jpg` or `.png`): it stays on your computer. **Drive** at 50 % plays it as it was captured, **Tone** and **Master**
(the volume of the amp, for you and the band) come after it. The cabinet switches itself off when the file, or its name ("cab"), says that the
speaker was captured too ("no cab" is understood). EpicJam plays captures at 48 kHz, whatever
your interface runs at. Nearly all of them are made at that rate; for the others, the built-in amp is used and the client says so. A capture
adds no latency, but takes some processor time, shown when hovering the name of the amp; one that is too
heavy for your computer is refused, and so is one that was itself recorded late, by more than 1 ms. Playing them relies on
[nam-rs](https://github.com/OpenSauce/nam-rs) (MIT).

The menu at the top holds the sounds. **Save as…** keeps all the settings of the input's
effects under a name (with the cabinet file and the captured amp of a guitar or bass); choose it again later to get them
back, or save under the same name to replace it. Each instrument has its own list. There
are also ready-made sounds to start from: **Clean**, **Jazz** (round and dark), **Ambient** (much reverb, dotted 1/8 echoes on
the band's tempo), **Funk** (snappy, for sixteenth notes),
**Blues** (clean under a light touch, sings when played hard), **Crunch**, **Hard rock** (a British amp turned up, open chords, mids forward), **Punk rock** (tight, bright power chords), **Metal** (much gain, heavy palm mutes) and **Lead** for an electric guitar;
**Clean**, **Sixties** (round and warm, little treble), **Funk** (snappy, scooped), **Rock**, **Punk rock** and **Metal** (growling, full lows) for a bass;
**Strumming** (chords in a band: even and bright, lows left to the bass), **Fingerpicking** (full, each note heard) and **Ballad** (wide, much reverb) for an acoustic guitar;
**Natural** (the voice itself, cleaned), **Pop / Rock** (even and clear, over the guitars), **Ballad** (soft, some reverb, a light echo on the beat) and **Slap echo** (one short echo, as in the fifties) for a voice. They replace the settings of its effects, except
its cabinet file; those of an electric guitar or a bass use captured amps, most of which are to download first (above). Without them,
they use settings made for the built-in amp, and the
client says so. After the download, the ready-made sounds in use change to the real amps by
themselves; those whose settings you changed stay as they are.

The band hears them, and so do you in your local monitor. The sound itself is not delayed by
any of them: only the echoes and the reverb come after it. With direct monitoring you hear
your plain sound: the effects other than delay and reverb are then for the band only. To
play with the amp in your ears, switch direct monitoring off and raise the local monitor,
which adds the delay of your audio buffer: keep that one small.

**Diagnostics**: tiles show round trip (with the link mode of each direction),
jitter buffer, device block and **dropouts of the last 20 s** with a per-second curve
of the last 2 minutes (a transient problem shows as a burst, not as a total that
never goes down). **Test tone** sends 440 Hz in place of your inputs, to check the link without
playing; the bar at the bottom reminds you of it in every view. **Diagnose latency** measures for ~5 s,
while you keep playing, and shows how many milliseconds each stage adds (sound card,
your Ethernet/Wi-Fi link, internet, server link and buffers, both directions) and
what to fix; the result also appears on the server's web panel. The troubleshooting
report and the version and build id are there too.

Command line:

```sh
nmp-client devices                              # list audio devices
export NMP_PASSWORD='...'                       # or --password (visible in shell history)
nmp-client probe --server jam.example.com --user alice      # latency without a sound card
nmp-client run --server jam.example.com --user alice \
  --input-device "Scarlett" --input-channel 0 --buffer 128  # play
nmp-client diagnose --server jam.example.com --user alice   # same options as run: latency per stage
nmp-client report                               # troubleshooting archive (logs, machine, devices)
nmp-client version                              # version, build time, id
```

Useful `run` options: `--host ASIO|WASAPI|PipeWire|ALSA`, `--stereo-input` (send
`--input-channel` and `--input-channel-2`, default the next one, as a stereo pair),
`--split-tracks` (the same two channels as two separate tracks), `--no-local-click`
(plain server click instead of the latency-compensated one, whose fine tuning is
`--click-offset-ms`), `--input-gain-db 6`
(and `--input-gain-db-2`), `--instrument voice` (with `--split-tracks`:
`--instrument voice,acoustic-guitar`; `nmp-client run --help` lists the keys),
`--mono-mix`, `--no-silence-frames`, `--test-tone`, `--local-monitor 0.8`,
`--self-monitor`, `--output-gain 0.8`, `--jitter-frames 2`, `--no-auto-jitter`.
Without a port, the server's default audio port 7400 is used.

**Latency tips**
* **Windows: use ASIO.** WASAPI shared mode delivers audio in 10 ms blocks; with ASIO
  the requested buffer is honoured (measured on a Valeton GP-200: 0.55 ms jitter, no
  underruns, versus 3.8 ms and ~26 underruns/s with WASAPI). Some old ASIO drivers
  are unstable (seen: Line 6 POD X3): use WASAPI with those. One that crashes while the
  client looks for devices is left out, and the window still opens.
* **Linux: PipeWire** is used automatically, with the **Buffer** chosen in the client
  (`PIPEWIRE_QUANTUM`, set to 1024 by Ubuntu Studio, is only used with **Driver default**).
  When the computer forces a larger quantum (`clock.force-quantum`, as Ubuntu Studio does),
  yours takes its place while you are connected, for the other applications too, and the
  computer's setting is put back when you leave (at the next launch if the client crashed).
* Run your interface at **48 kHz** if it can (otherwise the client converts, ~0.5 ms).
* Ethernet rather than Wi-Fi, headphones, close uploads and streaming. If you hear
  crackles, the jitter buffer grows by itself (**Auto**); otherwise raise the buffer.
* **ASIO buffer "not supported"**: many ASIO drivers accept only the buffer size set
  in their own control panel, which the panel or another audio application can change
  at any time. The client then uses the nearest size the driver accepts (the Buffer
  list marks the others "not accepted now", and the Audio interface card says which
  size is used); to get yours back, set it in the driver's control panel or close the
  other application.
* **Audio interface "was not found"**: switch it on and click **Connect** again. Your
  choice and its channels are kept. To play without it, choose the **WASAPI** driver
  (more latency).

**Troubleshooting**: the client writes log files (with the driver opening steps) to
`%LOCALAPPDATA%\EpicJam\logs` (Windows), `~/.local/state/epicjam/logs` (Linux) or
`~/Library/Application Support/EpicJam/logs` (macOS), keeping the 5 previous runs; a
crash (panic, fatal signal, native exception in a driver) is noted in the log. The
**Create troubleshooting report** button (Diagnostics view, or `nmp-client report`) saves a ZIP with
the logs, the machine, the audio setup and settings (no password) and the session's
statistics in your Downloads folder, to send to whoever helps you. After a run that
did not end normally, the window offers it at the next start. On Linux, a real-time
audio thread that exceeds its CPU budget (`SIGXCPU`, which would kill the process) is
logged instead.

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
  nmp-icon/     icons drawn in code: client window, Windows executables of client (violet) and server (green)
  nmp-netprobe/ first-hop (local link) RTT probe, shared by client and server
  nmp-support/  troubleshooting shared by client and server: log files, crash notes, system info, report archive
  nmp-server/   real-time engine, mixer, sequences, recorder, users/TLS, web control room (web/)
  nmp-client/   audio I/O (ASIO, WASAPI, PipeWire, ALSA, CoreAudio), networking, desktop GUI, probe, diagnosis
docs/           architecture and images
packaging/      Linux systemd unit, settings and installer; Windows setup (Inno Setup)
scripts/        client and server packaging (bash)
```

**Adding a language to the client** takes one file: copy `crates/nmp-client/lang/en.json` as `es.json`
(or `de.json`, `pt-BR.json`…), translate the texts on the right, and rebuild. The keys on the left and the
names between braces (`{name}`) stay as they are; `language.name` is the name shown in the menu, and
`language.one` the numbers that take the singular. No code to change: the language appears in the menu.
`cargo test -p nmp-client` lists the texts still missing (shown in English meanwhile) and says where a
word is too long for the window.

Contributions are welcome: read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and
[.github/copilot-instructions.md](.github/copilot-instructions.md) (real-time rules
and conventions) first. Latency is the primary constraint: any change that adds
buffering, copying or a hop on the audio path must justify it.

## License

[MIT](LICENSE). The acoustic drum kits of the server are public domain recordings (CC0) by
Karoryfer Samples and Versilian Studios
([crates/nmp-server/drumkits](crates/nmp-server/drumkits/CREDITS.txt)). The two captured amps included in the client
([crates/nmp-client/amps](crates/nmp-client/amps/CREDITS.txt)) are those of RiffSmith, also under
MIT. The ones it can download are under the GNU GPL v3: they are neither in this repository nor in
the packages, and each musician gets them from their original site. The client shows these
credits and licences (**Credits and licences**, at the bottom of Setup), and the packages have
them in `nmp-client-credits.txt`: give that file along with the client.
