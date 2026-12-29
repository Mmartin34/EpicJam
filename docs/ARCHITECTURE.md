# Architecture

EpicJam is a **Networked Music Performance (NMP)** system: musicians play together in
real time, each from home, over their regular ISP connection. The number-one
constraint is **latency**; every design choice below is a trade-off against it.

Step-by-step sequence diagrams (handshake, the path of one audio frame, control on
the audio link, video wall signaling, STUN/ICE) are in [SEQUENCES.md](SEQUENCES.md).

## 1. The problem in numbers

Research on networked ensembles (Chafe et al., Stanford CCRMA) shows that tempo stays
stable up to roughly **20–30 ms one-way** mouth-to-ear delay; beyond ~50 ms, playing
tightly becomes very hard. Light in fibre alone costs ~1 ms per 100 km (one way), and
real routes are longer than straight lines. So the software must add as little as
possible on top of the network.

Latency budget (48 kHz, 64-sample frames = 1.33 ms):

| Stage                                  | Typical        | Notes                                    |
|----------------------------------------|----------------|------------------------------------------|
| Sound card input buffer                | 1.3–2.7 ms     | `--buffer 64` / `128`                    |
| Frame packing                          | 0              | device block >= 64 samples               |
| Uplink (client -> server)              | RTT / 2        | the ISP, out of our control              |
| Server jitter buffer                   | 1–3 × 1.3 ms   | statistical, per client (§6)             |
| Server tick alignment                  | 0–1.3 ms       | waiting for the next mix tick            |
| Downlink (server -> client)            | RTT / 2        |                                          |
| Client jitter buffer                   | 2–3 × 1.3 ms   | statistical, `--jitter-frames` = minimum |
| Sound card output buffer               | 1.3–2.7 ms     | + driver safety margin                   |
| **Total**                              | **≈ 8–14 ms + RTT** |                                     |

With a 15 ms RTT to a well-placed server this is ~25 ms mouth-to-ear: playable.
On a clean wired link the jitter buffers stay at 2-3 frames; they only grow when
glitches would otherwise be frequent (§6).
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
| `nmp-core`   | Wire protocol, codecs, adaptive link, jitter buffer, latency report model, metronome, personal mix format, soundcheck loudness, click-track tempo detection, DSP, stats estimators, sentences with named places (`text`) | none (pure, unit-tested) |
| `nmp-icon` | Icons drawn in code: client window, and Windows executables of the client (violet) and the server (green), embedded by their build scripts | none |
| `nmp-netprobe` | First-hop (local link) RTT probe used by the latency diagnosis on both sides | ICMP |
| `nmp-support` | Troubleshooting on both sides: rotating log files written by a non-blocking writer thread, crash notes (panic backtrace, fatal signal, native exception, Linux `SIGXCPU` guard), system description, ZIP report assembly (`nmp_core::archive`) | files |
| `nmp-server` | Real-time engine (sessions, personal N−1 mixes, recording mix), control plane, web panel        | UDP, HTTP |
| `nmp-client` | Audio devices (cpal: ASIO/WASAPI, PipeWire/ALSA, CoreAudio), networking threads, desktop GUI (egui), latency probe and diagnosis | audio, UDP |

`nmp-core` has no I/O so the hard parts (jitter buffer, protocol parsing, click
generation) are deterministic and tested without sockets or sound cards.

On the client, `session.rs` owns one live connection (cpal streams + network
threads) and is shared by the CLI `run` command and the GUI. The GUI (`gui.rs`) has four
views: Setup, **You send** (what the whole band hears: `gui/effects.rs`, with the inputs in
`gui/input_panel.rs`, or in `gui/mixer_view.rs` with the input mixer), **You hear** (what changes
for this musician only: `gui/hear_view.rs`) and Diagnostics. It never touches samples: live settings (gains, test tone) and meters go through
`AudioControls` atomics read once per audio callback; the blocking handshake runs on
a helper thread so the window stays responsive. The cards of its Setup and Diagnostics views follow a user layout
(`gui/layout.rs`: two top columns and a full-width list, folded cards; saved with the
settings). `launcher.rs` registers the client as the handler of `epicjam://` links
(Windows registry under HKCU, Linux `.desktop` + `xdg-mime`, on a helper thread) so
that the control room can open it with the server and user filled in; a link never
carries a password nor connects by itself.

The texts of the window are in `crates/nmp-client/lang`, one JSON file per language with the same keys.
`build.rs` embeds every file it finds there, so a new language is a new file; the code only holds the
keys (`t!("header.connect")`, see `lang.rs`), whole sentences with named places, never pieces put end to
end. A missing text is shown in English. Tests compare the keys of the code and of the files, and check
that every view fits the window in every language. The command line and the logs stay in English, except
for the errors also shown in the window. `nmp_core::diag` gives a key and values with each finding, and
its English sentence.

## 4. Two planes: real-time audio vs control

The server never lets anything slow touch the audio path.

* **Audio plane** — `engine.rs`: one dedicated OS thread, no async runtime. Every
  1.33 ms tick it polls the UDP socket, pulls one frame per client from its jitter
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
is an example: it only reads a folder of prebuilt binaries, never the engine. So are
the panel preferences (`prefs.rs`): each account's layout (`/api/me/layout`,
`<data>/layouts.json`, applied by `web/layout.js`) and the public audio port an admin
sets for "Join the jam" (`PUT /api/join`, `<data>/join.json`), plain files written
from blocking tasks.

The engine thread asks for **real-time scheduling** (`rt.rs`: SCHED_FIFO 70 on Linux,
highest priority on Windows; best effort). In Docker this only needs the `rtprio`
ulimit (no capability, non-root user), in systemd `LimitRTPRIO`. The client's
network receive thread does the same, so frames reach its jitter buffer on time. That thread
must **sleep between packets** (`net::receive`, `rt::wait_for_packet`: the system wakes it as
a packet arrives). Its socket is shared with the audio callback's sender, which makes it
non-blocking: a plain `recv` loop would never sleep, and with real-time priority (granted to
audio users by Ubuntu Studio) it would starve the whole desktop, except the audio.
On the client the jitter buffer is owned by the audio output callback
(`nmp-client/src/playback.rs`): the receive thread hands decoded frames over, with
their arrival time, through a wait-free ring drained before each pop; target changes
arrive in one atomic word, and the GUI reads a snapshot published with `try_lock`.
The buffer's statistics are unchanged (an arrival's lag counts the pops taken so far,
the same before the next pop as on arrival). With the former shared `Mutex`, each
`try_lock` miss in the callback concealed a frame without consuming one: an audible
artifact plus one extra frame of latency until the next trim.

Scheduling detail: the engine uses a **non-blocking socket polled with 200 µs sleeps**
until the tick deadline rather than `recv` with a timeout, because socket timeouts
have millisecond-level granularity on Windows (measured: 2795 late ticks in 16 s with
timeouts vs 0 with polling). Frames are only consumed at tick time, so polling adds
no audio latency. Tick deadlines are computed from an exact frame counter
(`frames_to_duration`) so the server clock never drifts.

## 5. Wire protocol (UDP)

Defined in `nmp-core/src/protocol.rs`. 4-byte header (`"NM"`, version, kind), little
endian, zero-copy decoding, datagrams kept under 1400 bytes (no IP fragmentation).

Protocol version 8 (64-sample frames, silence frames). Sequence diagrams: [joining](SEQUENCES.md#1-joining-a-session-stateless-authenticated-handshake),
[one audio frame](SEQUENCES.md#2-one-audio-frame-mouth-to-ear-no-added-latency),
[pings, link adaptation, soundcheck and personal mix](SEQUENCES.md#3-control-on-the-same-link-pings-link-adaptation-soundcheck-personal-mix-kick).

| Kind    | Direction | Purpose                                              |
|---------|-----------|------------------------------------------------------|
| Hello     | C -> S  | join (user name, flags: self-monitor, split tracks, mono return mix), zero-padded to 64 bytes |
| Challenge | S -> C  | user's salt + nonce (a stateless server cookie)      |
| Auth      | C -> S  | user, flags, nonce + HMAC-SHA256(Argon2id(password, salt), nonce) |
| Welcome   | S -> C  | session token, client id, audio format check         |
| Reject    | S -> C  | server full / bad credentials                        |
| VersionNotice | S -> C | answer to a `Hello` of another protocol version: server protocol version + release. Frozen format (`'N' 'M' <version> 0xFF <len> <release>`, `Hello` stays kind 1) so that any client version reads it; never larger than the `Hello` |
| Audio   | both      | token, sequence number, codec id, payload (+ tag C -> S) |
| Ping    | C -> S    | RTT probe + last RTT (displayed in the web panel) + downlink mode wanted + flags (local click, mono mix) + input gain of each track + GainSet acknowledgement + instrument of each track (optional trailing bytes, see below) + tag |
| Pong    | S -> C    | ping echo + server clock + uplink mode wanted        |
| ClickInfo | S -> C  | metronome beat grid on the server clock, only to clients asking for a local click (§9) |
| GainSet | S -> C    | new input gain of each track (soundcheck), resent until acknowledged + tag |
| Hear    | C -> S    | personal mix: volume of each source of the server, volume and pan of each musician not heard at 0 dB, "hear myself" flag (§8) + tag |
| Band    | S -> C    | who plays, for the "You hear" view: name, instruments, level of each track, muted or not, level of each source (§8), only to clients that sent a `Hear` + tag |
| Soundcheck | S -> C | soundcheck progress, then each track's gain change and findings + tag |
| Closed  | S -> C    | the server ended the session: kicked, account blocked or deleted, same user joined elsewhere, server stopped, timed out + tag |
| Bye     | C -> S    | graceful leave + tag                                 |
| DiagRequest | C -> S | start a latency diagnosis / fetch the server figures, padded + tag |
| DiagReport  | S -> C | server figures of the diagnosis (`ServerDiag`)      |
| DiagResult  | C -> S | complete report, shown in the web panel + tag       |

Decoders ignore trailing bytes and a missing optional trailing field reads as its
default, so an optional field appended at the end of a packet needs no version bump:
the `Ping`'s two instrument bytes (`nmp_core::instrument`, shown as a picture on the
console strips) read as "not set" from 0.5 clients, and 0.5 servers ignore them.

`Hear` and `Band` are new kinds, which older versions ignore: an older client hears everyone
at 0 dB, and on an older server a newer client says that the volumes cannot be set there.

Every client -> server `Audio`, `Ping`, `Bye`, `DiagRequest`, `DiagResult` and `Hear` ends
with an 8-byte **tag**:
`HMAC(session_key, packet)` truncated, where `session_key = HMAC(key, "session" ||
nonce)` is known only to the client (from the password) and the server. The token
only routes packets; the tag proves the sender (cost: 0.4 µs per packet, 8 bytes).
The server's `GainSet`, `Soundcheck` and `Band` carry the same tag the other way: they change
what a musician sends, or say that an admin muted them, so the client rejects a spoofed one. So does `Closed` (sent
twice), so nobody can end a musician's session by spoofing it; a 0.5 client ignores
this unknown kind. The client also ends a session after 10 s without any mix (the
server dropped it after 5 s): an older server, a crash or a network cut.

**Why raw UDP**: TCP (and anything built on it, like WebSockets) retransmits and
blocks on loss (head-of-line blocking): a lost packet would delay every following
packet. For live audio a late packet is worthless, so we accept loss and conceal it.
WebRTC would also work, but adds ICE/DTLS/SRTP complexity and less control over
buffering, for no gain with a native client and a public server.

## 6. Going through ISPs: NAT, jitter, loss, drift

* **NAT / firewalls**: the client always sends first, which opens a mapping in the
  home router (works behind CGNAT too). Continuous audio + 2 Hz pings keep it open.
  Only the server needs an open UDP port. A random **session token** identifies the
  client, so if the NAT changes its public port (rebinding) the server follows, but
  only for packets carrying a valid session tag (§5).
* **QoS**: audio sockets mark their packets **DSCP EF** (expedited forwarding).
  Routers and Wi-Fi access points that honour it (WMM voice queue) send them first.
* **Jitter**: absorbed by a jitter buffer on each side (`nmp-core/src/jitter.rs`),
  indexed by sequence number (handles reordering). Each arrival is stamped with its
  *lag* (frames the consumer has taken minus the frame's sequence number); playout
  plays frame `seq` at pop `seq + K`, and `K` only changes by the buffer's own
  decisions, so the mechanisms below are independent.
* **Statistical depth** (adaptive mode, default on both sides, like Jamulus' auto
  buffer): for every candidate depth the buffer counts the *glitches* the arrivals of
  the last 15–30 s would have caused there (a run of consecutive late frames is one
  glitch: a 12 ms stall is one event, not 9 lost frames) and uses the smallest depth
  with at most 1 glitch in that window, between 1 frame (server) or the user's minimum
  (client) and 24 frames (32 ms). An isolated spike is concealed instead of adding
  latency; repeated spikes raise the depth at once; when they stop, the depth comes
  back within the window. During the first 2 s the configured target is a floor.
  The former rule (+1 frame per underrun, -1 after 30 s without any) ratcheted up to
  6–7 frames (15 ms) on a clean wired link with clock drift and rare spikes.
* **No re-priming on an isolated underrun**: a frame missing at its turn is concealed
  and playout keeps its schedule (the late packet is dropped): one late packet costs
  one concealed frame, not latency. Playout only *holds* (+1 frame) when the
  statistics ask for more depth, i.e. when a glitch happens anyway. A one-frame slip
  (two consecutive frames just late, nothing buffered) is caught up by playing the
  late frame; a stream late for 50 ms (longer path) is re-primed.
* **Latency trimming / overrun**: when the alignment exceeds the target for 1 s (and
  every arrival of that second had a spare frame), one 1.33 ms frame is skipped; far
  above it (shorter path, burst), the excess is dropped at once.
* **Loss**: missing frames are concealed by replaying the last frame alternately
  time-reversed and forward (so the waveform never jumps) with a smooth fade
  (-6 dB per 2.67 ms), then playout continues. Late packets are discarded; frames
  missing at the head of the stream are counted lost when the next one arrives.
* **Declicking**: any other discontinuity (resuming after concealment, dropped or
  trimmed frames, resync) is smoothed by a 64-sample (~1.3 ms)
  raised-cosine ramp (`dsp::Declicker`), which removes the "poc" heard on loss. It
  adds no latency.
* **Adaptive link** (`nmp_core::link`): on a congested or lossy link (Wi-Fi,
  saturated uplink) a direction switches from PCM16 to **IMA ADPCM + 2 redundant
  copies**: every packet carries its frame plus ADPCM copies of the 2 previous ones,
  at the same packet rate and ~0.85x the PCM16 bytes. ADPCM has zero algorithmic
  delay and each frame is self-contained. The receiver rebuilds a lost frame from
  the next packet (`JitterBuffer::recover`, counted as `recovered`) if it arrives
  before its playout time: no added buffering, so a 2-frame buffer recovers isolated
  losses but not long stalls (Wi-Fi scans: only the jitter buffer helps there). The
  **receiver** of each direction decides (it sees the losses): the client asks for
  its downlink mode in `Ping`, the server for the uplink mode in `Pong`. Trigger:
  RTT above its slowly tracked minimum by > 10 ms for 1 s (queues filling; a high
  RTT due to distance never triggers, since ADPCM cannot help it), or ≥ 3 frames
  lost or recovered in 2 s. Underruns do not count: they come from jitter (a WASAPI
  sound card's 10 ms bursts cause them even on localhost), which copies cannot fix.
  Back to PCM after 30 s clean; a relapse within 60 s doubles that hold (up
  to 8 min) to avoid flapping. `NMP_CODEC_FIXED` keeps PCM16 everywhere.
* **Measured quality**: RTT, RFC 3550 inter-arrival jitter, buffer depth, lost / late /
  underrun / recovered counters and the link mode of each direction are shown per
  musician in the web panel.

### Latency diagnosis

On demand from the client (GUI "Diagnose latency" button, or `nmp-client diagnose`),
a ~5 s measurement while the session keeps playing splits the mouth-to-ear latency
into stages, both directions, with plain-language findings (`nmp_core::diag`), each one in
English and as a key with its values, for the language files:

| Stage | Measured by |
|-------|-------------|
| Sound card input / output | cpal callback timestamps (driver-reported), else the buffer size |
| Frame packing | wait for the rest of a 64-sample frame when the device block is smaller |
| Client send | encode + sign + `send` time of each frame |
| Musician's link (Ethernet/Wi-Fi) | ICMP RTT / 2 to the client's first router (`nmp-netprobe`) |
| Internet up / down | min RTT / 2 + the queuing of that direction − both local links |
| Server's link | ICMP RTT / 2 to the server's first router (helper thread, never the engine) |
| Server jitter buffer + tick | average frame residency + wait for the next tick |
| Server mix | average tick time; findings for late engine ticks during the measure |
| Client jitter buffer | sampled depth |

The report also carries the clock drift compensated in each direction (ppm, see
below) and the engine ticks that ran late during the measure (each one is a glitch
for everybody: overloaded host, no real-time priority, VM timers).

One-way delays cannot be measured without synchronised clocks, but their
**variation** can: each `Pong` carries the server clock, and the excess of each
direction's one-way delay over its minimum is that direction's queuing (the clock
offset cancels out). The client pings at 20 Hz during the measurement; the server
rate-limits its uplink adaptation to the normal 2 Hz. The first-hop probe needs no
privileges (Windows IP Helper ICMP API; unprivileged ICMP sockets on Linux/macOS);
behind a VPN whose tunnel is the default route it probes the physical router the
tunnel runs over. In a Docker bridge network the server's first hop is the bridge.
The client sends the complete report to the server (`DiagResult`), and the web panel
shows the last one per musician; the analysis is built while serializing the
snapshot, on the web side, never on the engine thread. The engine also keeps its last
16 reports, numbered, in a fixed ring (no allocation when one arrives) published with
the snapshot (`recent_diagnoses`, not sent to browsers), so that a web task
(`diaglog.rs`) saves each one to `<data>/diagnoses.json` (newest 500, with their
analysis), also when the client disconnects right after (`nmp-client diagnose`). The
panel's **Diagnosis history** card lists them (`GET /api/diagnoses`); admins remove
some or all (`DELETE /api/diagnoses`).

* **Clock drift compensation**: each sound card runs at its own rate (±100 ppm ≈ one
  1.33 ms frame every ~13 s). The server clock is the master. Each jitter buffer runs
  a slow PI loop (time constant ~15 s) that keeps the average lag of the arrivals
  constant by consuming slightly more or fewer frames per output frame through a
  `resample::DriftResampler` (4-point cubic, ±1000 ppm max, 2 samples = 0.04 ms of
  delay, at most -0.5 dB at 10 kHz at the worst fractional position, which sweeps
  over tens of seconds). The lag gets its sub-frame part from the arrival and pop
  times (`push_at` / `pop_at`) and the resampler's exact read position: without
  it a clean link shows no drift until a whole frame slips. Simulated: ±100 ppm is
  measured within 1 ppm and causes no slip; it used to cost one skipped or
  concealed frame every 13–27 s per direction. The GUI shows it ("drift ±N ppm").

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
  streaming on. Startup steps are logged at debug level in the client's log file, so
  the last log line locates a crash inside a driver (a native exception is noted
  there too). Some old drivers (seen: Line 6 POD X3) crash in `ASIOCreateBuffers`:
  use WASAPI with those.
* **Looking for the ASIO drivers** (`asio_drivers`): cpal finds them by loading each
  installed one in turn, inside the process. A driver that crashed there (seen: Realtek
  ASIO, an integer division by zero while the audio interface was switched off) took the
  client down at each start. A second copy of the executable therefore makes that walk
  and prints what it finds; a driver that crashes or stays silent for 10 s ends only the
  copy, and is named from the library in its crash note. Before each connection the
  copy tries the walk up to the chosen driver, then the client repeats exactly that one
  and no more. Limits: cpal cannot skip a driver, so those after a crashing one (registry
  order) are not reachable, and a driver that crashes while playing still ends the
  client (audio through another process would add latency). Nothing of this runs while
  playing. The window opens at once and gets the list from a helper thread; a chosen
  ASIO interface that is switched off stays chosen, with its channels.
* **ASIO buffer size**: many drivers report min == max == the size of their control
  panel, and cpal refuses any other size (`UnsupportedConfig`) before opening the
  streams. That setting can change under us (the panel, or another application using
  the driver), so a size that worked minutes before fails. The client therefore asks
  for the user's size brought into the range the driver reports right now, and shows
  when it differs (`StreamInfo::buffer_note`).
* **Linux real-time limit**: cpal promotes its PipeWire threads to real-time with an
  `RLIMIT_RTTIME` budget of a few ms (rtkit); a thread that runs longer without
  blocking gets `SIGXCPU`, whose default action kills the process (e.g. a stream
  teardown freeing memory on the real-time thread, RustAudio/cpal#1447). The client
  catches `SIGXCPU` (counted, noted in the log): the hard limit still stops a truly
  runaway thread.
* **Logging stays off the audio path**: nothing logs from the audio callbacks; the
  engine logs a few events (joins, leaves), and log lines go through a bounded queue
  to a writer thread, so a slow disk or console never delays a tick (a full queue
  drops lines and counts them).
* **Device sample rate**: the network is always 48 kHz. Devices that cannot run at
  48 kHz (many guitar multi-effects are 44.1 kHz only) are converted inside the audio
  callbacks by `nmp_core::resample`: polyphase windowed sinc (48 taps, Blackman,
  256 phases), flat within 0.2 dB to 16 kHz, aliasing < -70 dB, **0.5 ms** of delay,
  allocation-free, generic over the channel count. (A cubic interpolator saved
  0.45 ms but audibly dulled and aliased the sequence.) The input is converted
  **before** its effects (`audio::Mid48k`: only the inputs in use, each once), so that
  the effects and the captured amps always run at 48 kHz; the delay is the same as after
  them. A device at 48 kHz has no such step: its samples are read where the driver put
  them, without a copy. The tuner and the mixer's CLIP lights read the device's own
  samples, before the conversion. Drift compensation uses a
  cubic on purpose: its ratio stays within ±0.1 %, where the cubic's loss is small
  and slowly varying, and it sits on every frame's path where 0.5 ms would count.

## 7. Codec: PCM, ADPCM on bad links, Opus later

| Codec           | Algorithmic delay | Bitrate             | CPU        |
|-----------------|-------------------|---------------------|------------|
| PCM16 (uplink, mono) | 0            | ~1.1 Mbit/s w/ headers | negligible |
| PCM16 stereo (return mix) | 0       | ~1.8 Mbit/s w/ headers (mono: ~1.0) | negligible |
| IMA ADPCM + 2 copies (bad links, codecs 3/4) | 0 | ~0.9 Mbit/s mono, ~1.5 Mbit/s stereo w/ headers | negligible |
| Silence frames (quiet senders, codecs 5/6) | 0 | ~0.3 Mbit/s up, ~0.25 Mbit/s down w/ headers | negligible |
| Opus CELT 2.5 ms| +2.5 ms look-ahead| 64–128 kbit/s       | low        |

PCM16 is the right start: zero delay, bit-exact (tests and latency probe rely on it),
fine on fibre/cable. ADPCM (4 bits/sample) is the degraded mode of the adaptive link
(§6): it trades some hiss for bytes, which pay for loss recovery. For ADSL or 4G
uplinks, Opus becomes the better trade-off (it needs 120-sample frames or Opus
Custom for our 64-sample frames). Codecs sit behind the `AudioEncoder` /
`AudioDecoder` traits (with optional redundant frames per payload) and every packet
carries a codec id; all decoders are zero-sized, so switching codec never allocates
on the audio thread.

**Silence frames** (DTX-like, in every link mode, both directions): once a sender's
frames have stayed below -70 dBFS for 200 ms (`link::SilenceGate`: below the hiss
of most interfaces; the hangover keeps note and reverb tails), it sends packets with
codec 5/6 and an empty payload, which decode to zeros. A musician between songs, or
a return mix while nobody plays, then costs ~49 (up) / ~41 (down) bytes per packet
instead of ~177 (mono PCM16 up) / ~297 (stereo PCM16 down), IP/UDP included.
Deliberately **not** "send nothing": the packet rate and sequence numbers stay the
same, so the jitter buffers, loss statistics, drift estimate, link adapter and the
client's "connection lost" timer see an ordinary received frame. No latency is
added: the decision uses only the frame's own samples, so the first loud sample goes
out in its own frame (measured end to end in `loopback.rs`). Disabled with
`--no-silence-frames` (server: `NMP_NO_SILENCE_FRAMES`, client CLI option).

## 8. Mixing and monitoring

* The server sends each musician an **N−1 mix** (everyone but themself), computed in
  O(N): sum the bus once, subtract each listener's own contribution.
* **Personal mix** (`nmp_core::hear`, "You hear" in the client). Each listener has their own
  volume and pan for each musician's track, and their own volume for the drum machine, the
  sequence, its click and the metronome. It changes nothing for the others, nor for the
  recording. The bus is still summed once, with everybody at 0 dB; for each listener the engine
  adds only what differs (`mixer::difference`: their own signal out, and the musicians they
  moved). The mix is thus as cheap as before while nobody moves anything, and costs one more
  multiply-add pass per musician moved. No buffer, no packet on the audio path: **no added
  latency**.
  * The client keeps the volumes **by musician name** in its settings (`hear.rs`), so they are
    found again at the next rehearsal, whatever the ids. It sends them in `Hear` from the pinger
    thread, at once after a change, then with every ping: the packet always carries the whole
    choice and a counter, so a lost one is repaired by the next and a late one cannot undo it.
    No acknowledgement. At most 32 musicians; the list is stored in place, nothing is allocated.
  * The server answers with `Band` every ~110 ms (musicians take turns, so that one round never
    signs a packet for all), at once to the first `Hear`, and at once to everyone when someone
    joins: volumes are kept by name but sent by id, which the client learns there. A musician
    muted by one listener who reconnects is thus heard at 0 dB for about one round trip at most,
    generally over before their sound card has started.
  * Pans are ignored in a mono return mix: the fold-down of a track on one side would be 6 dB
    lower, and the client hides the pans in mono.
  * The metronome's volume also applies to the local click (§9), the headphones volume to
    everything.
* **Muted for everyone** (`PUT /api/clients/{id}/mute`, admins): out of every mix and of the
  recording, e.g. a howling microphone. The musician is told in `Band`, and shown so in every
  view of their client. Kept by name until the server restarts: reconnecting does not undo it.
* The bus is **stereo**: sessions store interleaved stereo frames (a mono uplink is
  duplicated), placed with a balance pan law (centre = unity on both sides, so the
  mono fold-down is unchanged); sequences are stereo; clicks are centred. Each
  listener gets the stereo mix (`Pcm16Stereo`, codec 2) or its mono fold-down
  (`Pcm16`), chosen by each musician in their client (`FLAG_MONO_MIX` at join, then
  `PING_MONO_MIX` in the pings; the console only shows it): it is their headphones
  and their download. A musician may also **send** stereo (two
  input channels, any pair, e.g. a keyboard: `--stereo-input`), at twice the uplink.
  The client always plays stereo frames (mono mixes are duplicated on reception).
* **Two separate tracks** (`FLAG_SPLIT_TRACKS` in `Hello`/`Auth`, `--split-tracks`,
  "2 tracks" in the GUI): a musician singing and playing sends both inputs in the
  stereo uplink, left = track 1, right = track 2, and the server mixes each as its
  own mono source (volume, pan and meter in each personal mix and in the recording: the
  snapshot has the received level, to which the console applies its fader, and `clipping`,
  held 2 s). No new codec, packet or buffer: the
  bandwidth and latency of a stereo uplink. Each source is mixed through a 2x2 gain
  matrix (`mixer::Gains`) instead of one gain per side, so a split source places its
  tracks anywhere (4 multiply-adds per sample instead of 2), and the N−1 subtraction
  uses the same matrix. More than two tracks would need a protocol change and
  multiply the upload; two covers "voice + instrument" for the price of stereo.
* **Input mixer (client only).** On demand, whatever the number of inputs (it pays
  off with more inputs than channels sent: a band member with several mics, a drum
  kit), the client mixes up to its first 8 inputs (one strip each) before sending: the input callback reads each strip's input
  and accumulates it into the two sent channels with per-strip coefficients
  (`audio::mixer_coefficients`: gain knob, which the compressor before it takes into account, fader, mute, then the server's balance pan law in
  stereo, or a track choice in "2 tracks" mode). The coefficients are atomics
  written by the UI and read once per callback; the sum goes through the input gain
  (master) and a memoryless limiter (`dsp::soft_clip_from`, knee at -0.45 dBFS), as a
  sum of inputs can exceed full scale: below the knee the mix is sent bit-exact, as
  without the mixer, and the Sent meters read before the limiter so that a mix too hot
  still shows above 0 dBFS. The knob (−40..+24 dB) raises a single quiet microphone, which the
  fader (+6 dB at most) could not; a soundcheck only sets the gain of the sum. A strip's meter
  shows its level after the effects, with the knob, fader and mute applied by the UI; its CLIP light watches the raw input. The raw level is
  measured without the mixer too (one `max` per sample and input, an atomic per callback), for the
  In meter of You send (`gui/input_panel.rs`). Sample by sample, no buffer: no added latency, and the
  protocol, the upload and the server are unchanged. The band hears the musician's
  mix as one source (two in "2 tracks" mode). Each strip's instrument (picture as on
  the console, `instrument_pictures.rs`) is a label for the musician: the server
  shows one instrument per track, deduced from them (`Instrument::of_mix`).
* **Input effects (client only).** Offered for the inputs whose instrument is Voice,
  Electric guitar, Acoustic guitar or Bass (`gui/effects.rs` says which effects each has; an input keeps
  separate settings for each). Each one goes through its own `nmp_core::effects::InputChain` as
  soon as it is read, at 48 kHz (see "Device sample rate"), sample by sample: noise gate, low cut (40-240
  Hz, 12 dB/octave), octaver, auto-wah, compressor (soft knee, 5 ms attack, 120 ms release, **no lookahead**;
  its detector hears the input with the track's gain), gain, drive, cabinet, three-band EQ,
  chorus and delay. The amp has two saturating stages: lows are cut and upper mids pushed
  before them, the lows come back after. They run at 8 times the rate against aliasing,
  without the usual delay of oversampling: the extra points are interpolated between the
  previous sample and the current one, and a recursive filter is the only one before coming
  back down. The built-in cabinet is made of recursive filters; a cabinet file (IR, at most
  21 ms, silence at its start removed) is applied by direct convolution, not by blocks. It
  reaches the callback through a `try_lock` and a version, and is copied into memory
  allocated beforehand, between a fade out and a fade in of ~5 ms if the cabinet is heard
  (`leave_cabinet`, `set_cabinet`): an instant change would click. Amp and cabinet round off an attack like the ones they imitate: the
  sound starts at the same sample, half of a click is out 7 samples (0.15 ms) later with
  the whole guitar chain, and the phase of their filters is worth about 0.3 ms between 1
  and 2.5 kHz and 1 ms at 220 Hz. Low cuts also hold back the body of the notes just above them
  (their attack and upper partials are not), by 8 ms on the low E with steep ones as in real
  amps and speakers. So the only one before the distortion is of the first order, and the
  built-in cabinet has none: with the ready-made sounds, about 3 ms at 82 Hz, 2 ms at 110 Hz,
  1 ms at 147 Hz (tested). For a **bass** the amp lets the lows (one-pole split at 350 Hz) go around
  the distortion, clean, a gentle treble cut (first order, 1.3 kHz) before it keeps the hiss
  of the pickups from being brought up behind the notes, and its cabinet has no low cut, so that the body of a note is less
  than 1.5 ms late down to 41 Hz (tested too). The ready-made sounds of a **voice** have the low
  cut singers use, at 80 Hz: under 3 ms at 82 Hz, 2 ms at 110 Hz and 1.2 ms at 147 Hz, hardly
  anything above 220 Hz; those of an **acoustic guitar** have none, their EQ turns the boom down:
  under 1 ms down to 82 Hz (tested too). The octaver flips the polarity of the lowest
  partial one cycle out of two, like the first octave pedals, instead of shifting the pitch,
  which would need to hear some cycles first; the auto-wah is a resonant filter (up to 5 ms
  at its resonance, that is its sound), and part of the bass goes around it. The input gain comes after the
  amp: it changes its loudness, not its sound. Every output sample comes
  from the current input sample and past ones, so no added latency. The two sides of a
  stereo source share what follows the level of the notes (gate, compressor, auto-wah,
  octaver), or the sound would move from side to side; two tracks do not. An effect that is
  switched on again starts with an empty memory. The echoes are
  returned apart and added to the sound. The delay follows the band's tempo if asked: the
  GUI turns the beat of `ClickInfo` into a time. Settings reach the callback as plain
  numbers (`InputEffects::to_params`) through atomics, read once per block; switches fade
  over ~5 ms and a new delay time crossfades. Measured per 64 samples at ~3.5 µs
  with every voice effect on, ~13 µs with every guitar effect and a cabinet file, ~20 µs with every bass effect (more
  with a long cabinet file). With everything off the input is sent bit-exact.
* **Captured amps (client only).** A `.nam` file (Neural Amp Modeler: a small neural network
  that learned a real amp) can take the place of the built-in amp of a guitar or bass
  (`captured_amp.rs`, inference by the `nam-rs` crate; files in `gui/amps.rs`,
  those inside the executable in `gui/included_amps.rs`, read from memory and never written to
  disk). Most of those that the ready-made sounds use are under the GNU GPL: they are not
  distributed with EpicJam, but downloaded by the musicians who ask for them
  (`gui/online_amps.rs`: helper thread, HTTPS from the original repository at a fixed commit,
  SHA-256 checked, saved in the folder of their captured amps). The ready-made sounds in use
  then take them by themselves, unless a setting was changed (`upgrade_ready_made`). The network is
  causal, so there is no lookahead. It runs on the samples the device has just delivered, at
  most 64 at a time, which is many times cheaper than one by one and **waits for nothing**:
  `InputChain` is cut in two around the amp (`before_amp`, `after_amp`), the first half and the
  network run for those samples, then everything goes on sample by sample. The result does not
  depend on the device's buffer, and a change of the input is heard at that very sample (both
  tested). What it costs is computing time in the callback, before the packets leave: see the
  load shown when hovering the name of the amp. The file is parsed, checked and measured on the UI thread: load
  (refused above half a core), delay recorded in the file itself (rare; refused above 1 ms, as
  nothing can remove it), loudness at three positions of the drive knob, so that turning it
  changes the sound more than the level, and output at rest. The callback takes a new amp by
  swapping two pointers under a `try_lock`, after a fade of ~5 ms, and leaves the old one there
  for the UI thread to free: it neither allocates nor frees (tested with a counting allocator).
  Each audio stream builds its own amps from the files kept in `AudioControls`. They run at
  48 kHz whatever the device runs at. No resampling around the amp: it would add delay on
  both sides, so a capture made at another rate than 48 kHz (rare) is not played, even on a
  device that runs at that rate; the built-in amp is, and the GUI says why. In that case the cabinet comes back if the
  capture had its own (`ClientApp::needs_cabinet`), and a ready-made sound changes to its
  built-in version (`fit_ready_made`), as settings made for one amp are wrong for another. Not
  when it was refused for its load, though: the computer may only have been busy at that time. The
  file is measured again at once, then when the musician chooses it again, and the settings stay. A
  file is measured once, then remembered, even refused, and a step of the measure gives up after
  half a second, the silence that settles the network included (`starts_quickly`): the window
  waits meanwhile. New amps are read before any setting is sent, so
  that the old amp is never heard with the settings of the next one.
* **Pictures of the amps (client only).** `gui/amp_block.rs` shows the amp of a guitar or bass
  above its other effects and lets one choose in a gallery. The pictures are drawings written in
  code as small SVG documents (`gui/amp_drawings.rs`: a table of colours and shapes, no logo, a
  neutral one for amps that EpicJam does not know). An image next to a `.nam` file under the
  same name takes their place (`gui/amp_photos.rs`: size limits, on the
  file and on the decoded picture; read on a helper thread, one at a time, reduced, and read again
  only if the file changes). None of it touches a sample.
* **Input reverb (client only).** After the effects above. The
  input callback computes six signals instead of two (`audio::Bus`): the two sent
  channels, their echoes, and what feeds the reverb of each one (voice and echoes, after the strip's fader and mute, times
  the loudness chosen for that input; the pan does not apply). `nmp_core::reverb` returns the **tail alone**, which is added to
  the sent channels: the voice never goes through a delay line, so no added latency, and
  the protocol, the upload and the server are unchanged. It is a feedback delay network
  (four all-pass diffusers, eight damped lines of 24 to 71 ms, Hadamard matrix; ~1.5 s
  of decay) with preallocated memory, measured at ~2 µs per 64 samples. Mono and stereo
  use one reverb (a wide tail in stereo); "2 tracks" mode has one per track, so that a
  track never carries the tail of the other. With a tail, the sum goes through the same
  memoryless limiter as the input mixer; without one (switched off, or silence for
  ~0.1 s after the tail) the reverb sleeps and the inputs are sent bit-exact. It runs at
  48 kHz, after the device-rate conversion. The local monitor plays what is sent, or with
  "Reverb, delay" (offered while an input has one of them on) the tail and echoes alone, even once
  they are switched off (the plain sound would come back on top of the direct one), for musicians
  who hear their voice through their interface's direct monitoring: the few ms of the software monitor then only add to the
  pre-delay of the reverb. The test tone never feeds the reverb. A
  test runs the whole capture path without and with each effect, then all of them: every packet
  must leave after the same input sample, and the voice stay at the same place in it. In the GUI, `gui/effects.rs` maps each instrument to its effects
  (`effects_for`); an effect that would delay the sound (lookahead, block processing) has
  no place there.
* **Tuner (client only).** While it is open on an input, the input callback copies that
  input's raw samples (before any gain) into a lock-free ring and zeroes its level in
  what is sent (`audio::Router::tune`): its mixer strip, its track, or both sides of a
  stereo pair. The band then gets silence from it (silence frames if nothing else is
  sent), at the same packet rate, and the local monitor does not play it either. The
  sent samples never go through the ring: no added latency, and nothing is copied while
  the tuner is closed. A `tuner` thread (parked while closed) reads the ring every 40 ms
  and publishes the pitch in an atomic for the window; a full ring drops samples of the
  copy only. Detection is YIN (`nmp_core::tuner`) on ~100 ms low-passed at 1.5 kHz and
  decimated to ~24 kHz: unlike a spectrum peak it finds a low bass string whose
  fundamental is weaker than its harmonics. The median of 5 detections hides stray
  octave errors. "Half step down" only lowers the target notes by one semitone. The
  session closes the tuner when it ends, so an input is never left silenced. The GUI
  offers it for guitars and basses: the input's instrument gives the strings, the
  pitches searched and the headstock drawn (`gui/tuner_head.rs`: an SVG generated from
  the geometry of the strings). The target is the string nearest to the pitch, or the
  one the musician clicked; the 12th fret harmonic of a string counts as that string.
* **Practice (client only, no server).** `practice.rs` opens the same audio streams as a session
  with `audio::start`, without an `AudioSender` and with a jitter buffer that never receives
  anything. The input callback then only feeds the local monitor (and the tuner), so the musician
  hears the inputs with their effects after the delay of the sound card, plus the wait in the
  monitor's ring between the two callbacks (0 ms with ASIO, 2 to 9 ms with WASAPI; the output callback
  measures it, `audio::monitor_wait`, and the status bar shows the sum). The code is the one
  of a session, not a second path: a test checks that both play the same samples at the same time.
  For a session it costs one `Option` check per 64-sample frame, no added latency. The GUI
  (`gui/practice_view.rs`) holds either a `Session` or a `Practice`, never both (an ASIO driver
  serves one user at a time): Connect is disabled until practice stops, and the other way round.
  Practice has its own volume and always plays everything, whatever the local monitor of the
  sessions, which is often at 0 or on the tails alone.
* **Input gain, in the client.** Level differences between musicians come
  from upstream of the software (instrument output, interface preamp, input gain),
  so the fix is the input gain, applied by the **client** before sending: its meters
  and local monitor follow, and it is saved with the client's settings. The client
  reports its gains in every ping (tenths of dB). Only a soundcheck sets them from the
  server, with a sealed `GainSet` with a sequence number, resent every ~210 ms until the
  client acknowledges it in a ping, and applied once per number (a repeat cannot undo a
  change the musician made meanwhile). Range −40..+24 dB. The control room has no gain knob:
  it would change what the band hears, and everything there but the mute is for the recording.
* **Soundcheck** (`nmp_core::loudness`, admin button): for 8 s every return mix is
  replaced by silence (nobody hears the band while everybody plays at once) and each
  track is measured inside the tick: ITU-R BS.1770 K-weighting (two biquads, the LUFS
  filter), frames under -55 dB gated out, mean of the rest, and the peak (taken on
  the frames as received: concealment and declicking ramps in the jitter buffer can
  overshoot the sent signal and would read as clipping after a late tick). Then each
  track's input gain is set to `current + (-20 dB - loudness)` and sent with `GainSet`;
  the results (change, and `WARN_CLIP` / `WARN_LOW` above +18 dB / `WARN_NO_SIGNAL`
  under 1.5 s of playing) go to the console and to the client (`Soundcheck`). One shot
  ("learn then freeze"): nothing moves while the band plays, unlike an automatic
  gain that would pump or lift soft passages. Preallocated meters, a few float
  operations per sample: no allocation, no added latency.
* Musicians hear themselves **locally**: ideally with their audio interface's direct
  monitoring (zero latency), or with the client's software monitor
  (`--local-monitor`, lock-free ring between input and output callbacks).
* `self_monitor` (Hello flag, then "Hear myself" in `Hear`) puts a musician back in their own mix:
  used by the latency probe, or to hear what the band hears.
* A soft clipper protects against overload when many loud signals sum up.
* **Sequences** (backing tracks with their own click, e.g. 5.0 AC3 files: music on
  channels 1+2, click on 4+5) are decoded once by ffmpeg, off the audio thread
  (`aresample` with a 64-tap filter and triangular dither), into a stereo music track
  and a mono click track, 48 kHz i16, in memory (~70 MB for 4 min). The engine reads them
  inside its tick like the metronome: no disk, no decoder, no added latency. Music
  and click are added to each mix at the volume chosen by its listener.
  Replaced sequences are freed by a "garbage" thread, never on the audio thread.
* **Recording** (`recorder.rs`): the engine builds one extra mix per tick, once the live ones
  are sent: every musician and source selected with the R buttons, at the volumes of the
  **control room's faders**. These faders, pans and the master are for the recording only:
  nobody hears them move, and no personal volume is recorded. The mix is made even while nothing
  is recorded, so that the faders can be set beforehand, watching the master's meter. While
  recording, its 64 mono or 128 stereo samples go into a preallocated lock-free SPSC ring (4 s). A recorder thread pipes the
  raw float samples to an ffmpeg process (MP3 320 kbps or FLAC 24-bit, stereo or mono,
  chosen on the panel). No lock, allocation or I/O on the audio path; if
  the recorder falls behind, samples are dropped and counted instead of blocking.
  Measured: 0 late ticks while recording or decoding a sequence; the loopback test
  `recording_tap_receives_the_mix_without_touching_live_audio` guards it.
* **Playback of a take**: a recording can be loaded in place of the sequence
  (decoded by ffmpeg, off-thread) so the whole band listens to it through the SEQ
  strip, each at their own volume. No engine code: it is just a sequence without
  a click.

## 9. Metronome

The click is rendered **by the server into the mix stream**, so it is sample-aligned
with everyone else's audio and needs no clock synchronisation.

Honest limitation: each musician hears the click `downlink` late and their playing
reaches the server `uplink` later, so at the server each musician is offset by their
own RTT. Players naturally lock onto what they hear, which mostly hides this for
similar RTTs.

**Latency-compensated local click** ("Local click → Ahead of time" in the client, **on
by default**; `--no-local-click` in the CLI): the client plays the metronome itself, early by exactly the time
its sound needs to reach the server's mix, so that the musician's playing lands on
the server's beat whatever their distance.

* The client sets `PING_LOCAL_CLICK` in its pings. The server then
  leaves its metronome (not the sequence click) out of that musician's mix, and
  ~5 times per second sends a `ClickInfo` to that session's address: next beat time
  on the server clock (the mix position where the click would be rendered), beat
  period, bar position, level, on/off, and how long this musician's frames wait on
  the server (tick alignment + jitter buffer).
* Clock: from the pongs, the client keeps `D = min(server receive time − client send
  time)` over a 5–10 s window. D is the clock offset *plus* the uplink delay without
  queuing — exactly the quantity needed, so the up/down asymmetry of the link does
  not matter (no RTT/2 guess).
* A beat at server time `T` must be *heard* at client time
  `T − D − server_wait − one frame − input latency` (+ the user's fine tuning). The
  output callback tags each 48 kHz sample with the time it will be heard (callback
  time + driver output latency, smoothed) and `nmp_core::metronome::LocalClick`
  starts a click when a beat is reached (same waveform as the server's).
* Real-time: one `try_lock` per output callback (only when a new grid arrived),
  atomics otherwise, no allocation, **no added buffering**. The click follows tempo,
  bar, level and the sequence sync (the grid is recomputed by the engine from the
  same state, in its housekeeping, never per sample). Without a recent grid (old
  server, metronome off) the client plays nothing and the server click stays.

**Following a sequence's click** (`nmp_core::tempo`, "Detect tempo" at load, then
"Sync seq."): when a sequence is loaded with the option, its click track is analysed once on the decoding thread (onset detection,
dominant beat spacing -> tempo; accented clicks, by level or by pitch via zero
crossings -> bar length and downbeats; otherwise 4/4 from the first click). The result
is a beat map (sample position and bar position of every click). With the sync on,
the metronome takes that tempo and bar, and while the sequence plays it renders in
"follow" mode: a beat starts exactly at each sequence click position (binary search in
the map, once per tick, no allocation), so it stays locked through tempo changes and
never drifts. The beat display follows even with the server click switched off.

**Drum machine** (`nmp_core::drums`, kits in `nmp-server/src/drumkits.rs`): rendered by the
engine inside its tick, like the click and at its tempo, then added to each mix at the volume its
listener chose in "You hear" (and into the recording with its own fader and R button). No added
latency.

* *Kits* are inside the executable: one mono FLAC per kit plus a text index (piece, velocity
  layer, position, gain). A kit is decoded on a blocking thread the first time it is chosen
  (`claxon`, pure Rust) and kept for the life of the process: the engine receives a
  `&'static DrumKit` with `ControlCommand::SetDrums`, so there is nothing to free on the audio
  thread and a ringing cymbal survives a change of kit.
* *Patterns* (`drums/patterns.rs`, the styles in `drums/styles/`) are step grids: 4 steps
  in a beat (sixteenths) or 3 (triplets, for shuffle and swing), fills replacing the end of a bar. A style has at least four named
  grooves, each a two-bar phrase for the verse and one for the chorus (the second bar only lists
  what changes); the panel gets its menus from `GET /api/drums`, so a new style or groove needs
  no change there. A bar is composed when it starts, into a preallocated list: the chosen groove (or another one
  every four bars), optional notes drawn at random, small errors of force and timing (± 4 ms at most), and
  never the same take of a drum twice in a row. Beats themselves stay on the exact grid.
* *Meters* (`Meter`): 4/4 for every style, 3/4, 6/8 and 12/8 where `Style::bars` has grooves
  written for them (never a 4/4 groove with a beat cut off). In 6/8 and 12/8 a beat is a dotted
  quarter note (2 or 4 in a bar, 3 or 6 steps each), and the BPM counts these beats: neither the
  metronome nor the wire format needs to know about compound meters. A new meter starts with the
  next bar, and the metronome takes the number of beats of the bar being played at each tick. It
  gets its own bar back when the drums stop, and takes the sequence's while it is locked on it
  (`Engine::lead_bar`). `PUT /api/metronome` is a partial update for this reason too: the panel shows
  the bar of the drums, and must not send it back as the metronome's own with a new tempo.
* *One clock*: while the drums play, the metronome is in "follow" mode on their beats, and
  `ClickInfo` describes their grid, so the click, the beat display and the local clicks agree
  with them. A sequence with "Sync seq." keeps priority on the metronome: the
  drums do not follow it.
* *Everyone's*: `PUT /api/drums` is a partial update open to any logged-in user. The requests
  take their turn: a Stop never overtakes the Play before it, still decoding its kit.
* The drums are not played ahead of time by the clients (unlike the local click): each
  musician plays along with what reaches them, as with a sequence.

## 10. Video wall and chat: strictly outside the audio path

Camera feedback helps playing together, but video is heavy, bursty and has much
higher latency anyway (encoding alone > 30 ms). The control room has a **video wall
and text chat** (`web/chat.js`, `chat.rs`, `stun.rs`) built so that it cannot touch
the audio (sequence diagrams: [signaling](SEQUENCES.md#4-video-wall-signaling-through-the-server-media-peer-to-peer),
[STUN and ICE](SEQUENCES.md#5-stun-and-ice-how-two-browsers-behind-nat-find-each-other)):

1. **Browser only**: the native client is unchanged. Musicians open the control room
   next to it; musicians playing without a browser appear as "audio only" tiles.
2. **Peer-to-peer WebRTC mesh**: video and the optional chat microphone go browser
   to browser. The server only relays small signaling messages (SDP, ICE) and the
   chat over a WebSocket (`/api/chat`) on the tokio side: **no media in the server
   process, nothing on the engine thread or the audio port**. A page leaving for
   another one (Users, Help) closes its sockets on `pagehide` and reconnects on
   `pageshow`: a page frozen in the browser's back/forward cache would otherwise keep
   its socket open and stay listed as a ghost peer.
3. **STUN without an extra port.** Browsers behind NAT need their public address to
   reach each other. By default they ask a **public STUN server** themselves
   (`NMP_STUN_URLS`, default Cloudflare on 3478 and Google on 19302: some networks
   block outbound UDP 3478, the browser uses whichever answers): the server only
   forwards the audio and web ports. The providers see the musicians' public IP
   addresses (which peers see anyway), never media. The list is validated at
   startup and again in the browser: plain `stun:host:port` only, at most 4, never
   `turn:` (a relay would need credentials visible to every logged-in browser, and
   would bring video through the server). A STUN port is never shared with the
   audio port: a Binding answer (32 bytes) is larger than its request (20 bytes),
   and it would run on the engine thread. The **own STUN server**
   (`NMP_STUN_BIND`, default `3478/udp`, own socket and thread) keeps the musicians'
   IPs in-house when that port is forwarded and `NMP_STUN_URLS=none`; it is
   Binding-only and rate-limited per IP and globally. Strict (symmetric) NATs would
   need a TURN server: not provided.
4. **Bounded upload**: video is opt-in, 240x180 at 15 fps, ≤ 150 kbit/s per viewer
   and ≤ 600 kbit/s in total (the per-viewer cap shrinks as viewers join; a mesh
   sends one copy per viewer, so beyond ~5 cameras it gets heavy). Audio packets are
   DSCP EF, video is not.
5. **Auto-pause**: a musician's video stops while their audio link is degraded
   (ADPCM mode in either direction, §6) and resumes when it is clean, unless they
   tick "Keep camera on" (their choice: a steady picture over a weak link). A camera
   track ended by the system (device unplugged, taken by another application, sleep)
   is reopened every 3 s while the user wants it on. Camera and chat microphone are
   chosen per browser among the devices it sees.
6. The chat microphone is **off by default** (echo cancellation on): it picks up the
   instrument and headphones bleed otherwise.
7. Chat history: last 200 messages, in memory only. Messages are length-limited,
   stripped of control characters and inserted with `textContent`.

What it still shares with the audio is the musician's own uplink and Wi-Fi. That is
why it is small, capped and paused on a degraded link. Video lags audio by design:
it is for visual cues, not for sync.

## 11. Security

* **Accounts** (`users.rs`, `<data>/users.json`): per user a random salt and
  `key = Argon2id(password, salt)`; passwords are never stored. An `admin` account is
  created on first start (`NMP_ADMIN_PASSWORD` or a random password logged once). The
  last admin can be neither deleted nor demoted.
* **Web panel**: HTTPS (rustls, `ring` provider; self-signed certificate generated in
  `<data>/tls/` and reused, its SHA-256 logged at startup, or `NMP_TLS_CERT` /
  `NMP_TLS_KEY`; for Internet exposure prefer `docker-compose.proxy.yml`: Caddy with
  Let's Encrypt). A plain `http://` request on the HTTPS port is detected from its
  first byte (a TLS handshake starts with `0x16`) and answered with a 307 redirect to
  the same host, port and path in `https://` (`https_redirect.rs`; `Host` and path
  are validated, nothing else is served in clear; temporary so that no browser
  caches it if TLS later moves to a reverse proxy). Login sets a random 256-bit session cookie (`HttpOnly; Secure;
  SameSite=Strict`, 24 h, in memory). Every request re-reads the user, so deleting
  or demoting someone takes effect immediately; changing one's password logs out
  the other browsers. **Login throttling**: 5 failures per 5 min per IP and per user
  name (HTTP 429), each failure logged (fail2ban-friendly); unknown users cost the
  same Argon2 time as real ones. Responses carry a strict CSP (scripts are external
  files, no inline JS), `nosniff`, `X-Frame-Options: DENY`, `no-referrer`; errors
  never expose paths or ffmpeg output. Passwords: 10+ characters.
* **Roles**: admins manage users, kick musicians, upload and delete sequences and
  delete recordings. Every logged-in user may drive the mixer, transport and
  recording. Admins can also **disconnect** a user (audio session kicked, web
  sessions removed) or **block** them for a while or until unblocked:
  `blocked_until` is stored in `users.json`, blocked users are left out of the
  engine's credentials (`SetUsers` drops their session, the handshake refuses them)
  and refused by the web login and on every request; a web task lifts expired blocks.
  Installers can set the first admin password without a command line
  (`--admin-password-file`). An admin can also **stop the server** from the Users
  page (`POST /api/server/stop`): same clean path as Ctrl+C / a service stop (a
  recording in progress is finished first; open WebSockets get 3 s), exit code 0 so
  neither systemd (`Restart=on-failure`) nor the Windows task restarts it.
* **Uploads and ffmpeg**: uploads stream to disk (512 MB cap, never held in memory);
  ffmpeg runs with `-protocol_whitelist file,pipe` and a demuxer forced from the
  validated extension, so an uploaded file cannot make it fetch URLs.
* **Audio**: the UDP handshake is a challenge/response with the same key (see §5): the
  password never travels and a captured exchange cannot be replayed. The nonce is a
  **stateless cookie** (`time || HMAC(secret, address, user, time)`, valid 10 s,
  recently used ones refused): no handshake table to flood. `Hello` is padded to
  the size of its answer: no amplification. Unknown users get a decoy salt keyed by
  the server secret (`<data>/secret.key`), so user names cannot be probed. Failed
  audio logins are limited to 10 per minute per IP. After joining, every client
  packet is **tagged** (§5): knowing the cleartext token is not enough to inject
  audio, redirect the return mix or end someone's session. `DiagRequest` is padded
  to the size of the `DiagReport` it may trigger and `Pong` is smaller than `Ping`:
  no reply is larger than its request. Diagnosis values are untrusted display data
  (fixed-size integers; malformed reports are dropped). Audio is not encrypted
  (latency and CPU), and an authenticated musician could still point their own
  return mix at another address.
* **Deployment**: the image is `scratch` (static server + static minimal ffmpeg, no
  shell); the compose file runs it non-root, read-only, with every capability
  dropped and `no-new-privileges`. The systemd unit of the native package applies
  the equivalent sandboxing.
* Limitations: the stored key is password-equivalent for the audio handshake (keep
  the data volume private).

## 12. Deployment

* **Docker** (`Dockerfile`, multi-stage): static musl server, a minimal static ffmpeg
  compiled with only the decoders, encoders and filters EpicJam uses, and the Linux
  client built on Ubuntu; the runtime image is `scratch` (~47 MB, of which ~22 MB are
  the downloadable clients; it was 232 MB with Alpine's ffmpeg).
* **Native Linux**: `scripts/package-server.sh` builds (in Docker) a tarball with the
  same static binaries, a hardened systemd unit and `install.sh`.
* **Linux client**: cpal's **PipeWire** host (low-latency quantum per stream, input
  and output in the same graph cycle, real-time audio threads), chosen automatically,
  ALSA as fallback. `PIPEWIRE_QUANTUM` would override the chosen buffer: it is taken out
  of the environment at launch and only used for "Driver default". When the
  computer forces a larger size (Ubuntu Studio: 1024 at each login), the chosen buffer takes
  its place in `clock.force-quantum` while a session runs; the setting is put back once the
  streams are closed (`forced_quantum`, with `pw-metadata`, never from a callback). It is noted meanwhile
  in a locked file of the client's folder (`pipewire-quantum`): after a crash the lock is gone, and the
  next launch puts the setting back. Outputs are not listed
  as inputs (cpal offers their monitor). Built on the oldest targeted Ubuntu (26.04 LTS)
  so it runs on newer ones; needs `libpipewire-0.3` and `libasound2` (present on Ubuntu
  Desktop).

## 13. Roadmap

1. ✅ **Foundations** — protocol, PCM codec, jitter buffer, N−1 mixer, server
   metronome, web panel, latency probe, Docker, CI, desktop client GUI, ASIO,
   device sample-rate conversion, "dark bento" UIs with a console-style mixer.
2. **Field tests** — measure with `nmp-client probe` and real musicians; tune buffers;
   ✅ statistical jitter buffers (Jamulus-like), latency trimming and clock drift
   compensation on both sides.
3. **Audio quality** — ✅ adaptive resampling for drift (no frame skips), Opus codec,
   ✅ stereo (return mix and uplink), ✅ per-listener personal mixes (each musician sets
   their own balance). ✅ 64-sample frames (1.33 ms) at 48 kHz.
   (Lowering the sample rate would not help: buffers are sized in samples, devices
   run at 44.1/48 kHz, and quality would suffer.)
4. **Timing** — ✅ latency-compensated local metronome; ✅ server-side recording (MP3/FLAC),
   playback of takes into the mix, and backing sequences; ✅ metronome following the
   sequence's click track.
5. ✅ **Security** — accounts, HTTPS panel with login, roles and throttling,
   authenticated handshake and tagged audio packets, hardened container. Next:
   optional audio encryption.
6. **Video** — WebRTC + SFU, as in §10.
