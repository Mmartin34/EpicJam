# Architecture

EpicJam is a **Networked Music Performance (NMP)** system: musicians play together in
real time, each from home, over their regular ISP connection. The number-one
constraint is **latency**; every design choice below is a trade-off against it.

## 1. The problem in numbers

Research on networked ensembles (Chafe et al., Stanford CCRMA) shows that tempo stays
stable up to roughly **20–30 ms one-way** mouth-to-ear delay; beyond ~50 ms, playing
tightly becomes very hard. Light in fibre alone costs ~1 ms per 100 km (one way), and
real routes are longer than straight lines. So the software must add as little as
possible on top of the network.

Latency budget of the current prototype (48 kHz, 128-sample frames = 2.67 ms):

| Stage                                  | Typical        | Notes                                    |
|----------------------------------------|----------------|------------------------------------------|
| Sound card input buffer                | 2.7 ms         | `--buffer 128`                           |
| Uplink (client -> server)              | RTT / 2        | the ISP, out of our control              |
| Server jitter buffer                   | 2 × 2.7 ms     | `NMP_JITTER_FRAMES`, tunable per client  |
| Server tick alignment                  | 0–2.7 ms       | waiting for the next mix tick            |
| Downlink (server -> client)            | RTT / 2        |                                          |
| Client jitter buffer                   | 2 × 2.7 ms     | `--jitter-frames`                        |
| Sound card output buffer               | 2.7 ms         | + driver safety margin                   |
| **Total**                              | **≈ 17 ms + RTT** |                                       |

With a 15 ms RTT to a well-placed server this is ~32 ms mouth-to-ear: playable.
Takeaway: **server location and wired connections matter more than any code
optimisation**. Host the server roughly in the middle of the musicians (latency-wise).

## 2. Topology: star (central server) — and why not P2P

```mermaid
flowchart LR
    subgraph Home A
      IA[Instrument] --> CA[nmp-client]
      CA --> HA[Headphones]
    end
    subgraph Home B
      IB[Instrument] --> CB[nmp-client]
      CB --> HB[Headphones]
    end
    subgraph Server [Server - Docker]
      E[Audio engine<br/>real-time thread]
      W[Web panel<br/>tokio/axum]
      W -- commands --> E
      E -- snapshots --> W
    end
    CA <-- UDP audio --> E
    CB <-- UDP audio --> E
    Browser -- HTTP --> W
```

* **Star (chosen)**: each client sends 1 stream and receives 1 mix, whatever the band
  size. Uplink bandwidth is constant (home uplinks are the scarce resource), the mix
  and metronome live in one place, and NAT traversal is trivial (see §6).
  Cost: one extra hop compared with a direct link.
* **Full-mesh P2P** (e.g. SoundJack): saves the hop when two musicians are close to
  each other but far from any server, but upload grows as N−1 streams and needs NAT
  hole punching, which fails behind some carrier-grade NATs. Worth revisiting only
  for duos; the protocol could support it later without touching the core crate.

## 3. Crates and responsibilities

| Crate        | Responsibility                                                         | I/O |
|--------------|-------------------------------------------------------------------------|-----|
| `nmp-core`   | Wire protocol, codecs, jitter buffer, metronome, DSP, stats estimators  | none (pure, unit-tested) |
| `nmp-server` | Real-time engine (sessions, N−1 mixer), control plane, web panel        | UDP, HTTP |
| `nmp-client` | Audio devices (cpal), networking threads, desktop GUI (egui), latency probe | audio, UDP |

`nmp-core` has no I/O so the hard parts (jitter buffer, protocol parsing, click
generation) are deterministic and tested without sockets or sound cards.

On the client, `session.rs` owns one live connection (cpal streams + network
threads) and is shared by the CLI `run` command and the GUI. The GUI (`gui.rs`)
never touches samples: live settings (gains, test tone) and meters go through
`AudioControls` atomics read once per audio callback; the blocking handshake runs on
a helper thread so the window stays responsive.

## 4. Two planes: real-time audio vs control

The server never lets anything slow touch the audio path.

* **Audio plane** — `engine.rs`: one dedicated OS thread, no async runtime. Every
  2.67 ms tick it polls the UDP socket, pulls one frame per client from its jitter
  buffer, mixes and sends. No locks, no allocation per packet, no blocking calls.
* **Control plane** — `web.rs`: tokio/axum. It talks to the engine only through
  `control.rs`:
  * web -> engine: an mpsc command queue drained with `try_recv` at each tick;
  * engine -> web: a `ServerSnapshot` published every 100 ms with `try_lock`
    (skipped if the web side is reading). One web task serializes it once per period
    and pushes it to every open panel over a WebSocket (`/api/ws`, `tokio::watch`:
    a slow browser skips states, nothing queues). No polling: no HTTP request, header
    or TLS round trip per update competing with the audio on the server uplink.

Any future feature (video, recording, chat, auth) goes on the control-plane side.
The client download service (`downloads.rs`, `/api/downloads`, `/download/{file}`)
is an example: it only reads a folder of prebuilt binaries, never the engine.

Scheduling detail: the engine uses a **non-blocking socket polled with 200 µs sleeps**
until the tick deadline rather than `recv` with a timeout, because socket timeouts
have millisecond-level granularity on Windows (measured: 2795 late ticks in 16 s with
timeouts vs 0 with polling). Frames are only consumed at tick time, so polling adds
no audio latency. Tick deadlines are computed from an exact frame counter
(`frames_to_duration`) so the server clock never drifts.

## 5. Wire protocol (UDP)

Defined in `nmp-core/src/protocol.rs`. 4-byte header (`"NM"`, version, kind), little
endian, zero-copy decoding, datagrams kept under 1400 bytes (no IP fragmentation).

| Kind    | Direction | Purpose                                              |
|---------|-----------|------------------------------------------------------|
| Hello     | C -> S  | join (user name, flags e.g. self-monitor)            |
| Challenge | S -> C  | user's salt + fresh random nonce                     |
| Auth      | C -> S  | nonce + HMAC-SHA256(Argon2id(password, salt), nonce) |
| Welcome   | S -> C  | session token, client id, audio format check         |
| Reject    | S -> C  | server full / bad credentials                        |
| Audio   | both      | token, sequence number, codec id, payload            |
| Ping    | C -> S    | RTT probe + last RTT (displayed in the web panel)    |
| Pong    | S -> C    | ping echo                                            |
| Bye     | C -> S    | graceful leave                                       |

**Why raw UDP**: TCP (and anything built on it, like WebSockets) retransmits and
blocks on loss (head-of-line blocking): a lost packet would delay every following
packet. For live audio a late packet is worthless, so we accept loss and conceal it.
WebRTC would also work, but adds ICE/DTLS/SRTP complexity and less control over
buffering, for no gain with a native client and a public server.

## 6. Going through ISPs: NAT, jitter, loss, drift

* **NAT / firewalls**: the client always sends first, which opens a mapping in the
  home router (works behind CGNAT too). Continuous audio + 2 Hz pings keep it open.
  Only the server needs an open UDP port. A random **session token** identifies the
  client, so if the NAT changes its public port (rebinding) the server just follows.
* **Jitter**: absorbed by a jitter buffer on each side (`nmp-core/src/jitter.rs`),
  indexed by sequence number (handles reordering). Target depth is tunable per client
  from the web panel: a fibre user may run at 1 frame, a Wi-Fi user needs more. The
  client buffer is **adaptive** by default: +1 frame per underrun (max 8), -1 frame
  after 30 s without underrun (down to the user's minimum).
* **Loss**: missing frames are concealed by repeating the last frame with a fast fade,
  then playout continues. Late packets are discarded.
* **Clock drift**: each sound card runs at its own rate (±100 ppm ≈ one frame every
  ~30 s). The server clock is the master; jitter buffers re-prime on underrun and
  discard frames on overrun. This is crude but bounded; see roadmap (resampling).
* **Measured quality**: RTT, RFC 3550 inter-arrival jitter, buffer depth, lost / late /
  underrun counters are shown per musician in the web panel.

Practical advice for musicians: **Ethernet, not Wi-Fi** (Wi-Fi adds several ms of
jitter), close uploads/streaming (bufferbloat), use an audio interface.

* **Device block size (Windows)**: cpal's WASAPI backend runs in shared mode, whose
  period is fixed by Windows (10 ms = 480 samples) regardless of the requested buffer.
  Measured on a laptop: frames leave in bursts of ~4, giving ~3.8 ms inter-arrival
  jitter and ~26 server underruns/s with a 2-frame server jitter buffer, even on
  localhost. **Fix: ASIO**, compiled in on Windows and selected automatically when a
  driver is installed. Measured with a Valeton GP-200 at 128 samples: 0.55 ms jitter,
  0 lost/late, a few underruns per minute (clock drift). Only one ASIO driver can be
  loaded per process, so input and output share it. The GUI shows the actual device
  block size.
* **ASIO driver robustness**: the client activates only the channels it uses and
  closes the session cleanly on a fatal driver error (e.g. reset request) instead of
  streaming on. Startup steps are logged at debug level (`RUST_LOG=debug`), so the
  last log line locates a crash inside a driver. Some old drivers (seen: Line 6 POD
  X3) crash in `ASIOCreateBuffers`: use WASAPI with those.
* **Device sample rate**: the network is always 48 kHz. Devices that cannot run at
  48 kHz (many guitar multi-effects are 44.1 kHz only) are converted inside the audio
  callbacks by `nmp_core::resample`: polyphase windowed sinc (48 taps, Blackman,
  256 phases), flat within 0.2 dB to 16 kHz, aliasing < -70 dB, **0.5 ms** of delay,
  allocation-free, generic over the channel count. (A cubic interpolator saved
  0.45 ms but audibly dulled and aliased the sequence.) The same converter is the
  building block for future drift compensation.

## 7. Codec: PCM now, Opus later

| Codec           | Algorithmic delay | Bitrate             | CPU        |
|-----------------|-------------------|---------------------|------------|
| PCM16 (uplink, mono) | 0            | ~0.9 Mbit/s w/ headers | negligible |
| PCM16 stereo (return mix) | 0       | ~1.6 Mbit/s w/ headers | negligible |
| Opus CELT 2.5 ms| +2.5 ms look-ahead| 64–128 kbit/s       | low        |

PCM16 is the right start: zero delay, bit-exact (tests and latency probe rely on it),
fine on fibre/cable. For ADSL or 4G uplinks, Opus becomes the better trade-off.
Codecs sit behind the `AudioEncoder` / `AudioDecoder` traits and every packet carries
a codec id, so Opus can be added without touching the engine or jitter buffer.

## 8. Mixing and monitoring

* The server sends each musician an **N−1 mix** (everyone but themself), computed in
  O(N): sum the bus once, subtract each listener's own contribution.
* The bus is **stereo**: musicians are mono sources placed with a balance pan law
  (centre = unity on both sides, so the mono fold-down is unchanged); sequences are
  stereo; clicks are centred. Each listener gets the stereo mix (`Pcm16Stereo`,
  codec 2, protocol v3) or its mono fold-down (`Pcm16`), selectable per musician.
  The client always plays stereo frames (mono mixes are duplicated on reception).
* Musicians hear themselves **locally**: ideally with their audio interface's direct
  monitoring (zero latency), or with the client's software monitor
  (`--local-monitor`, lock-free ring between input and output callbacks).
* `self_monitor` (Hello flag or web toggle) puts a musician back in their own mix:
  used by the latency probe, or to hear what the band hears.
* A soft clipper protects against overload when many loud signals sum up.
* **Sequences** (backing tracks with their own click, e.g. 5.0 AC3 files: music on
  channels 1+2, click on 4+5) are decoded once by ffmpeg, off the audio thread
  (`aresample` with a 64-tap filter and triangular dither), into a stereo music track
  and a mono click track, 48 kHz i16, in memory (~70 MB for 4 min). The engine reads them
  inside its tick like the metronome: no disk, no decoder, no added latency. Music
  joins the bus (through the master gain), the sequence click joins the monitor click.
  Replaced sequences are freed by a "garbage" thread, never on the audio thread.
* **Recording** (`recorder.rs`): while active, the engine builds one extra mix per
  tick — every musician (not N−1), plus the sources selected with the R buttons
  (sequence, sequence click, metronome) — and pushes its 128 mono or 256 stereo
  samples into a preallocated lock-free SPSC ring (4 s). A recorder thread pipes the
  raw float samples to an ffmpeg process (MP3 320 kbps or FLAC 24-bit, stereo or mono,
  chosen on the panel). No lock, allocation or I/O on the audio path; if
  the recorder falls behind, samples are dropped and counted instead of blocking.
  Measured: 0 late ticks while recording or decoding a sequence; the loopback test
  `recording_tap_receives_the_mix_without_touching_live_audio` guards it.

## 9. Metronome

The click is rendered **by the server into the mix stream**, so it is sample-aligned
with everyone else's audio and needs no clock synchronisation.

Honest limitation: each musician hears the click `downlink` late and their playing
reaches the server `uplink` later, so at the server each musician is offset by their
own RTT. Players naturally lock onto what they hear, which mostly hides this for
similar RTTs. **Planned improvement**: a latency-compensated *local* click — the
client generates the click itself (same `Metronome` code from `nmp-core`), shifted
earlier by its measured RTT, so that every musician's audio arrives at the server
on the beat.

## 10. Video (future): strictly outside the audio path

Camera feedback helps playing together, but video is heavy, bursty and has much
higher latency anyway (encoding alone > 30 ms). Rules:

1. **Never** route video through the audio engine or the audio UDP port.
2. Use **WebRTC in the browser** (camera capture, hardware encoding, congestion
   control built-in), with an SFU container next to the server in the compose stack
   (e.g. LiveKit or mediasoup). The web panel only does the signalling/UI.
3. Cap video bitrate per musician (e.g. 300–500 kbit/s, 360p) so it never saturates
   the home uplink and starves the audio. Optionally mark audio packets with DSCP EF.
4. Accept that video lags audio: it is for visual cues, not for sync.

## 11. Security

* **Accounts** (`users.rs`, `<data>/users.json`): per user a random salt and
  `key = Argon2id(password, salt)`; passwords are never stored. An `admin` account is
  created on first start (`NMP_ADMIN_PASSWORD` or a random password logged once). The
  last admin can be neither deleted nor demoted.
* **Web panel**: HTTPS (rustls, `ring` provider; self-signed certificate generated in
  `<data>/tls/` and reused, or `NMP_TLS_CERT`/`NMP_TLS_KEY`). Login sets a random
  256-bit session cookie (`HttpOnly; Secure; SameSite=Strict`, 7 days, in memory: a
  restart logs everyone out). Every request re-reads the user, so deleting or
  demoting someone takes effect immediately. Admin-only: `/admin`, `/api/users*`.
  Every logged-in user may drive the mixer, sequence and recording.
* **Audio**: the UDP handshake is a challenge/response with the same key (see §5): the
  password never travels, a captured exchange cannot be replayed (fresh nonce), and
  unknown users get a challenge too (deterministic fake salt) so user names cannot
  be probed. One session per user; deleting a user disconnects them. Audio packets
  themselves are neither encrypted nor signed (latency and CPU): the random session
  token only prevents blind injection.
* Limitations: the stored key is password-equivalent for the audio handshake (keep
  the data volume private); no login rate limiting yet (Argon2 slows guessing).

## 12. Roadmap

1. ✅ **Foundations** — protocol, PCM codec, jitter buffer, N−1 mixer, server
   metronome, web panel, latency probe, Docker, CI, desktop client GUI, ASIO,
   device sample-rate conversion, "dark bento" UIs with a console-style mixer.
2. **Field tests** — measure with `nmp-client probe` and real musicians; tune buffers;
   adaptive jitter-buffer target from the measured jitter; drift compensation by
   adjusting the resampler ratio from the jitter-buffer depth.
3. **Audio quality** — adaptive resampling for drift (no frame skips), Opus codec,
   ✅ stereo, per-listener personal mixes (each musician sets their own balance).
   Lower latency option: 64-sample frames (1.33 ms) at 48 kHz, adaptive server-side
   jitter buffer. (Lowering the sample rate would not help: buffers are sized in
   samples, devices run at 44.1/48 kHz, and quality would suffer.)
4. **Timing** — latency-compensated local metronome; ✅ server-side recording (MP3/FLAC)
   and backing sequences.
5. ✅ **Security** — accounts, HTTPS panel with login and user admin, authenticated
   audio handshake. Next: login rate limiting, optional audio encryption.
6. **Video** — WebRTC + SFU, as in §10.
