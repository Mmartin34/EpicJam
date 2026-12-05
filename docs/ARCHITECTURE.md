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
    (skipped if the web side is reading).

Any future feature (video, recording, chat, auth) goes on the control-plane side.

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
| Hello   | C -> S    | join (name, flags e.g. self-monitor)                 |
| Welcome | S -> C    | session token, client id, audio format check         |
| Reject  | S -> C    | server full                                          |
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
  from the web panel: a fibre user may run at 1 frame, a Wi-Fi user needs more.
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
  localhost. Workaround: ~5 frames for that musician. Real fix: ASIO (cpal `asio`
  feature) or WASAPI low-latency shared mode (IAudioClient3). The GUI shows the
  actual device block size so this is visible.

## 7. Codec: PCM now, Opus later

| Codec           | Algorithmic delay | Bitrate (mono)      | CPU        |
|-----------------|-------------------|---------------------|------------|
| PCM16 (current) | 0                 | ~0.9 Mbit/s w/ headers | negligible |
| Opus CELT 2.5 ms| +2.5 ms look-ahead| 64–128 kbit/s       | low        |

PCM16 is the right start: zero delay, bit-exact (tests and latency probe rely on it),
fine on fibre/cable. For ADSL or 4G uplinks, Opus becomes the better trade-off.
Codecs sit behind the `AudioEncoder` / `AudioDecoder` traits and every packet carries
a codec id, so Opus can be added without touching the engine or jitter buffer.

## 8. Mixing and monitoring

* The server sends each musician an **N−1 mix** (everyone but themself), computed in
  O(N): sum the bus once, subtract each listener's own contribution.
* Musicians hear themselves **locally**: ideally with their audio interface's direct
  monitoring (zero latency), or with the client's software monitor
  (`--local-monitor`, lock-free ring between input and output callbacks).
* `self_monitor` (Hello flag or web toggle) puts a musician back in their own mix:
  used by the latency probe, or to hear what the band hears.
* A soft clipper protects against overload when many loud signals sum up.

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

## 11. Security (current state)

* The session token prevents trivial spoofing but is **not authentication**.
* The web panel has **no authentication**: the compose file binds it to localhost;
  reach it via SSH tunnel or an authenticating reverse proxy.
* Planned: session password in Hello, token-protected web API.

## 12. Roadmap

1. ✅ **Foundations** — protocol, PCM codec, jitter buffer, N−1 mixer, server
   metronome, web panel, latency probe, Docker, CI, desktop client GUI.
2. **Field tests** — measure with `nmp-client probe` and real musicians; tune buffers;
   adaptive jitter-buffer target from the measured jitter; ASIO / low-latency WASAPI
   on Windows (10 ms shared-mode blocks today).
3. **Audio quality** — adaptive resampling for drift (no frame skips), Opus codec,
   stereo, per-listener personal mixes (each musician sets their own balance).
4. **Timing** — latency-compensated local metronome; recording on the server.
5. **Security** — session password, authenticated web panel.
6. **Video** — WebRTC + SFU, as in §10.
