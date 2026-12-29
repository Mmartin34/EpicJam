# Sequence diagrams

How EpicJam's protocols work step by step. The design and the reasons behind it are
in [ARCHITECTURE.md](ARCHITECTURE.md); the section numbers below (§5, §6...) point
there. Diagrams are [PlantUML](https://plantuml.com) (VS Code PlantUML extension,
IntelliJ, or `java -jar plantuml.jar docs/SEQUENCES.md`).

Notation: solid arrows are calls or datagrams, dashed arrows are replies, `->>`
marks UDP datagrams (no retransmission), activation bars show which thread is busy.

- [Sequence diagrams](#sequence-diagrams)
  - [1. Joining a session: stateless authenticated handshake](#1-joining-a-session-stateless-authenticated-handshake)
  - [2. One audio frame, mouth to ear: no added latency](#2-one-audio-frame-mouth-to-ear-no-added-latency)
  - [3. Control on the same link: pings, link adaptation, soundcheck, personal mix, kick](#3-control-on-the-same-link-pings-link-adaptation-soundcheck-personal-mix-kick)
  - [4. Video wall: signaling through the server, media peer to peer](#4-video-wall-signaling-through-the-server-media-peer-to-peer)
  - [5. STUN and ICE: how two browsers behind NAT find each other](#5-stun-and-ice-how-two-browsers-behind-nat-find-each-other)

## 1. Joining a session: stateless authenticated handshake

The password never travels and the server keeps no state before the proof arrives:
the nonce is a cookie it can recheck (§5, §11). `Hello` is padded so no reply is
larger than its request (no amplification). The client resends `Hello` every 250 ms
until it gets an answer. A `Hello` of another protocol version (an old client after a
server update, or the reverse) gets a `VersionNotice` instead, whose format never
changes: the client stops and tells the musician to take the client offered by "Join
the jam".

```plantuml
@startuml
title Joining a session (UDP, port 7400)
autonumber
skinparam sequenceMessageAlign center
participant "nmp-client\n(connect helper thread)" as C
participant "Engine thread\n(nmp-server)" as E
database "users.json\n(salt, Argon2id key)" as U

activate C
C ->> E : Hello(flags, user)\nzero-padded to 64 bytes
activate E
alt Hello of another protocol version
  E -->> C : VersionNotice(server protocol, release)\nframed the same in every version, <= the Hello
  C -> C : stop: "download the client from Join the jam"
end
E -> U : salt of user
activate U
U --> E : salt, or none
deactivate U
E -> E : unknown user: decoy salt = f(server secret, user)\n(the reply does not reveal which users exist)
E -> E : nonce = cookie(server secret, client address, user, time)\nnothing is stored
E -->> C : Challenge(salt, nonce)
deactivate E

C -> C : key = Argon2id(password, salt)\nmac = HMAC-SHA256(key, nonce)
C ->> E : Auth(flags, user, nonce, mac)
activate E
E -> E : cookie valid for this address and user,\nless than 10 s old, not already used?
E -> E : too many failures from this IP?
E -> E : HMAC(stored key, nonce) == mac?
alt proof accepted
  E -> E : session_key = HMAC(key, "session" || nonce)\nrandom token, client id\n(a reconnect replaces the user's old session)
  E -->> C : Welcome(token, client id, 48 kHz, 64 samples)
  C -> C : same session_key derived locally
  note over C, E
    From now on every client -> server packet carries
    an 8-byte tag = HMAC(session_key, packet): the token
    only routes, the tag proves the sender.
  end note
else wrong password / unknown user
  E -->> C : Reject(BadCredentials)\n(logged for fail2ban)
else server full
  E -->> C : Reject(ServerFull)
end
deactivate E
deactivate C
@enduml
```

## 2. One audio frame, mouth to ear: no added latency

The only buffers on the path are the sound cards' and the two jitter buffers (§1).
Nothing else queues a frame: the client encodes and sends **inside its input
callback** (no thread hop), PCM16 has no codec delay, the engine handles packets as
they arrive and mixes on an exact 1.33 ms clock (§4), and the receive thread hands
frames straight to the playback buffer.

```plantuml
@startuml
title One 64-sample frame from musician A to musician B (1.33 ms of audio)
autonumber
skinparam sequenceMessageAlign center
participant "Client A\ninput callback\n(cpal, real-time)" as AIN
participant "Engine thread\n(nmp-server, real-time)" as E
collections "Server jitter\nbuffers (1 per\nmusician)" as SJB
participant "Client B\nnmp-net-rx thread\n(real-time)" as BRX
collections "Client B\njitter buffer" as BJB
participant "Client B\noutput callback\n(cpal, real-time)" as BOUT

activate AIN
AIN -> AIN : 64 samples captured (+ resampling if the\ndevice is not at 48 kHz), input gain, meters
AIN -> AIN : encode PCM16 (or ADPCM + 2 redundant\ncopies on a bad uplink; an empty silence frame\nafter 200 ms below -70 dBFS), seal with the tag\npreallocated buffers, no allocation
AIN ->> E : Audio(token, seq, codec, payload, tag)\nDSCP EF, right from the callback
deactivate AIN

activate E
E -> E : non-blocking socket polled every 200 µs\nuntil the tick deadline: check the tag
E -> SJB : push_at(seq, frame, arrival time)\n(reordered by sequence number, lag recorded)
activate SJB
deactivate SJB

== tick deadline (exact frame counter, no drift) ==

E -> E : apply web commands (try_recv, never waits)
E -> SJB : pull one frame per musician
activate SJB
SJB --> E : frame, or concealment if missing\n(rebuilt from a redundant copy when possible)
deactivate SJB
E -> E : render metronome, sequence and drums for this tick
E -> E : bus = sum of every musician at 0 dB\nmix for B = bus - B's own signal (N-1, O(N))\n+ what B turned up, down or to a side\n+ drums, sequence and clicks at B's volumes\nsoft clip, encode stereo or mono\n(silence frame when quiet for 200 ms)
E ->> BRX : Audio(token, seq, codec, mix)
E -> E : recording mix (faders of the control room),\npushed into a lock-free ring\n(after the live mixes, never delays them)
deactivate E

activate BRX
BRX -> BJB : (seq, frame, arrival time) into a lock-free ring\n(or a lost one rebuilt from the copies)
activate BJB
deactivate BJB
deactivate BRX

activate BOUT
BOUT -> BJB : every 64 samples: drain the ring (push_at) + pop\n(the audio thread owns the buffer: no lock)
activate BJB
BJB --> BOUT : next frame (statistical depth, drift\ncompensated by a tiny resampling), or concealment
deactivate BJB
BOUT -> BOUT : declick (64-sample ramp) if needed\n+ local monitor (lock-free ring from the input)\n+ local click ahead of time (optional, §9)
BOUT -> BOUT : headphones
deactivate BOUT
@enduml
```

Where the time goes (48 kHz, 64-sample frames): input buffer 1.3-2.7 ms + uplink
RTT/2 + server jitter buffer 1-3 frames + wait for the next tick 0-1.3 ms + downlink
RTT/2 + client jitter buffer 2-3 frames + output buffer 1.3-2.7 ms (§1). `nmp-client
probe` and the "Diagnose latency" button measure it stage by stage (§6).

## 3. Control on the same link: pings, link adaptation, soundcheck, personal mix, kick

Control travels on the same UDP session as the audio but never waits on it: pings
come from their own thread every 500 ms, the engine answers inside its loop, and
the web panel only talks to the engine through a command queue and a published
snapshot (§4).

```plantuml
@startuml
title Pings, link adaptation, soundcheck, personal mix and the web console
autonumber
skinparam sequenceMessageAlign center
participant "Client\nnmp-net-ping thread" as P
participant "Client\nnmp-net-rx thread" as RX
participant "Client audio\ncallbacks" as A
participant "Engine thread" as E
participant "Web server\n(tokio / axum)" as W
actor "Admin's\nbrowser" as B

== every 500 ms ==
activate P
P ->> E : Ping(client time, last RTT, downlink mode wanted,\nflags: local click / mono mix, input gains,\nGAIN ack, instruments) + tag
deactivate P
activate E
E -> E : check tag, record choices and gains\nuplink adapter: queuing (RTT rise) or losses?\n-> PCM16 or ADPCM + copies
E -->> RX : Pong(client time, server time, uplink mode wanted)
deactivate E
activate RX
RX -> RX : RTT = now - client time\nD = min(server time - client time) (local click, §9)
RX -> A : uplink mode (atomic): next frames use it
deactivate RX

== admin starts a soundcheck ==
B -> W : POST /api/soundcheck (session cookie, admin)
activate W
W -> E : ControlCommand (mpsc queue)
W --> B : 200 OK
deactivate W
activate E
E -> E : next tick: try_recv the command\nmeasures every track for 8 s, then computes the gains
loop every ~210 ms until acknowledged (UDP may lose it)
  E -->> RX : GainSet(seq, gains) + tag
  activate RX
  RX -> RX : check the server tag, apply seq only once
  RX -> A : input gain (atomics, read once per callback)
  deactivate RX
end
P ->> E : next Ping: GAIN ack = seq -> resends stop
deactivate E

== a musician lowers another one, for themself ("You hear") ==
activate P
P ->> E : Hear(counter, volumes of the drums, sequence and clicks,\nvolume and pan of each musician moved) + tag\nat once, then with every ping (repairs a loss)
deactivate P
activate E
E -> E : check tag, ignore an older counter\nused from the next tick, in this musician's mix only
E -->> RX : Band(who plays, levels, muted or not) + tag\nat once the first time and when someone joins, then every ~110 ms
deactivate E
activate RX
RX -> RX : check the server tag\nstrips and meters of "You hear" (try_lock)
deactivate RX

== admin mutes a musician for everyone ==
B -> W : PUT /api/clients/{id}/mute (session cookie, admin)
activate W
W -> E : ControlCommand::MuteForAll
W --> B : 202 Accepted
deactivate W
activate E
E -> E : out of every mix and of the recording
E -->> RX : Band(you are muted) + tag
deactivate E

== every 100 ms ==
E -> W : ServerSnapshot (try_lock: skipped if the web side is reading)
activate E
activate W
W -> B : one JSON push to every open panel\n(WebSocket /api/ws, no polling)
deactivate W
deactivate E

== admin kicks the musician (Musicians card) ==
B -> W : DELETE /api/clients/{id}
activate W
W -> E : ControlCommand::Kick
W --> B : 202 Accepted
deactivate W
activate E
E -->> RX : Closed(kicked) + tag, sent twice
E -> E : session removed, its buffers\nhanded to the garbage thread
deactivate E
activate RX
RX -> RX : check the server tag (a spoofed\nnotice cannot end a session)
RX -> A : session ends: "Disconnected by an admin"
deactivate RX
note over RX, E
  Same notice when the account is blocked or deleted, the user
  joins from elsewhere, the server stops, or the client timed out.
  Without any mix for 10 s the client ends the session by itself.
end note
@enduml
```

## 4. Video wall: signaling through the server, media peer to peer

The server relays only small JSON messages (`chat.rs`, tokio side). Video and the
chat microphone go browser to browser with WebRTC (DTLS-SRTP), never through the
server and never near the audio engine (§10).

```plantuml
@startuml
title Video wall: WebSocket signaling, then a direct WebRTC connection
autonumber
skinparam sequenceMessageAlign center
actor "Browser A\n(chat.js)" as A
participant "Web server\nchat hub (chat.rs)" as S
actor "Browser B\n(chat.js)" as B

A -> S : WebSocket /api/chat (session cookie, same origin)
activate S
S --> A : welcome(id, user, ice: own STUN + public stun: URLs,\npeers, chat history)
deactivate S
activate A
A -> A : iceServers = stun: URLs only (checked again here,\nnever a TURN relay or credentials)
deactivate A

B -> S : WebSocket /api/chat
activate S
S --> B : welcome(peers = [A], ...)
S -> A : join(id B, user)
deactivate S
note over A, B : each side creates an RTCPeerConnection for the other\n"perfect negotiation": the peer with the higher id is polite

== A clicks "Camera" ==
activate A
A -> A : getUserMedia 240x180, 15 fps\naddTrack -> negotiationneeded
A -> S : signal(to B, offer SDP)
activate S
S -> B : signal(from A, offer)\nonly to an existing peer, bounded queues
deactivate S
activate B
B -> B : setRemoteDescription, createAnswer
B -> S : signal(to A, answer SDP)
activate S
S -> A : signal(from B, answer)
deactivate S
A -> S : media(cam: on)
S -> B : media(id A, cam: on)
deactivate A

loop trickle ICE (see diagram 5)
  A -> S : signal(to B, candidate)
  S -> B : signal(from A, candidate)
  B -> S : signal(to A, candidate)
  S -> A : signal(from B, candidate)
end

A <-> B : DTLS handshake, then SRTP video directly between the browsers\n<= 150 kbit/s per viewer, <= 600 kbit/s in total
deactivate B

== A's audio link degrades (ADPCM in the state pushed on /api/ws) ==
activate A
A -> A : video encodings active = false\n(unless "Keep camera on")
A -> S : media(cam: off)
S -> B : media(id A, cam: off)
deactivate A
@enduml
```

## 5. STUN and ICE: how two browsers behind NAT find each other

A browser only knows its private address. It asks a STUN server what public
address its packets come from, then both browsers try every pair of addresses;
the outgoing checks open the NAT mappings ("hole punching"). Default STUN servers:
Cloudflare (UDP 3478) and Google (UDP 19302), queried by the browsers themselves, so
the EpicJam server needs no extra port (`NMP_STUN_URLS`, §10).

```plantuml
@startuml
title STUN discovery and ICE connectivity checks
autonumber
skinparam sequenceMessageAlign center
actor "Browser A" as A
participant "Home router A\n(NAT)" as NA
participant "Public STUN\n(Cloudflare 3478,\nGoogle 19302)" as STUN
participant "Home router B\n(NAT)" as NB
actor "Browser B" as B

activate A
A -> A : host candidate: 192.168.1.10:50000
A ->> NA : STUN Binding Request
activate NA
NA ->> STUN : from public 203.0.113.5:61000 (new NAT mapping)
deactivate NA
activate STUN
STUN -->> NA : Binding Success\nXOR-MAPPED-ADDRESS = 203.0.113.5:61000
deactivate STUN
activate NA
NA -->> A : (mapping)
deactivate NA
A -> A : srflx candidate: 203.0.113.5:61000\nsent to B through the signaling (diagram 4)
deactivate A

activate B
B ->> NB : STUN Binding Request
activate NB
NB ->> STUN : from public 198.51.100.7:52000
deactivate NB
activate STUN
STUN -->> NB : Binding Success\nXOR-MAPPED-ADDRESS = 198.51.100.7:52000
deactivate STUN
activate NB
NB -->> B : (mapping)
deactivate NB
B -> B : srflx candidate sent to A through the signaling
deactivate B

== ICE connectivity checks (STUN between the browsers) ==
activate A
A ->> NA : check to 198.51.100.7:52000
activate NA
NA ->> NB : opens A's mapping toward B
deactivate NA
activate NB
NB -> NB : no mapping toward A yet: dropped
deactivate NB
activate B
B ->> NB : check to 203.0.113.5:61000
activate NB
NB ->> NA : opens B's mapping toward A
deactivate NB
activate NA
NA ->> A : accepted: A's mapping exists
deactivate NA
A -->> B : check response (through both mappings)
B ->> A : A's next check now gets through too: pair selected
A <-> B : DTLS-SRTP media on the selected pair, directly
deactivate A
deactivate B

alt both browsers on the same network
  note over A, B : host candidates connect directly, STUN not needed
else a strict (symmetric) NAT: 4G, some company networks
  note over A, B
    the mapping changes for each destination: checks fail,
    no video between these two (no TURN relay, on purpose:
    it would bring video through the server)
  end note
end

note over STUN
  Own STUN instead (NMP_STUN_URLS=none): the server's STUN
  thread on UDP 3478 (port forwarded), Binding only,
  rate-limited, never the audio port or the engine thread
end note
@enduml
```
