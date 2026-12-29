//! End-to-end test of the audio engine over real UDP sockets on localhost.
//!
//! Two simulated musicians join through the authenticated handshake and stream at
//! the real frame rate. Alice sends a pulse; Bob, who placed her hard left, must hear it
//! on the left of his stereo mix only (and measure the latency), Alice must not (N-1 mix).

use nmp_core::audio::{frames_for_ms, frames_to_duration, FRAME_SIZE};
use nmp_core::auth;
use nmp_core::codec::{decoder_for, AudioEncoder, CodecId, Pcm16};
use nmp_core::diag::{ClientDiag, LatencyReport, ServerDiag, NA};
use nmp_core::drums::Meter;
use nmp_core::hear::{gain_to_wire, BandMember, HearMember, Level, Source, BAND_YOU_ARE_MUTED};
use nmp_core::instrument::Instrument;
use nmp_core::link::{LinkEncoder, LinkMode};
use nmp_core::metronome::MetronomeSettings;
use nmp_core::protocol::{seal, Packet, RejectReason, VersionNotice, VERSION};
use nmp_core::tempo::{Beat, TempoMap};
use nmp_server::config::EngineConfig;
use nmp_server::control::{
    ClientUpdate, ControlCommand, DrumUpdate, MetronomeUpdate, SequenceTransport,
};
use nmp_server::drumkits::{self, KitId};
use nmp_server::engine;
use nmp_server::sequence::Sequence;
use nmp_server::users::AudioKeys;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct FakeClient {
    socket: UdpSocket,
    token: u32,
    session_key: auth::Key,
}

const PASSWORD: &str = "test-password";

/// Engine accepting users "alice" and "bob" (password `PASSWORD`).
fn config() -> EngineConfig {
    let mut users = AudioKeys::new();
    for (i, name) in ["alice", "bob"].into_iter().enumerate() {
        let salt = [i as u8; auth::SALT_LEN];
        users.insert(name.to_owned(), (salt, auth::derive_key(PASSWORD, &salt)));
    }
    EngineConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        users: Arc::new(users),
        ..EngineConfig::default()
    }
}

impl FakeClient {
    /// Hello -> Challenge -> Auth -> Welcome (or Reject).
    fn try_join(server: SocketAddr, name: &str, password: &str) -> Result<Self, RejectReason> {
        Self::try_join_with(server, name, password, 0)
    }

    fn try_join_with(
        server: SocketAddr,
        name: &str,
        password: &str,
        flags: u8,
    ) -> Result<Self, RejectReason> {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.connect(server).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let mut buf = Vec::new();
        Packet::Hello { flags, name }.encode(&mut buf).unwrap();
        let mut rx = [0u8; 2048];
        for _ in 0..10 {
            socket.send(&buf).unwrap();
            let Ok(n) = socket.recv(&mut rx) else {
                continue;
            };
            let Ok(Packet::Challenge { salt, nonce }) = Packet::decode(&rx[..n]) else {
                continue;
            };
            let key = auth::derive_key(password, &salt);
            let mac = auth::challenge_response(&key, &nonce);
            let mut auth_pkt = Vec::new();
            Packet::Auth {
                flags,
                name,
                nonce,
                mac,
            }
            .encode(&mut auth_pkt)
            .unwrap();
            socket.send(&auth_pkt).unwrap();
            if let Ok(n) = socket.recv(&mut rx) {
                match Packet::decode(&rx[..n]) {
                    Ok(Packet::Welcome { token, .. }) => {
                        return Ok(Self {
                            socket,
                            token,
                            session_key: auth::session_key(&key, &nonce),
                        })
                    }
                    Ok(Packet::Reject { reason }) => return Err(reason),
                    _ => {}
                }
            }
        }
        panic!("no answer for {name}");
    }

    fn join(server: SocketAddr, name: &str) -> Self {
        Self::try_join(server, name, PASSWORD).unwrap_or_else(|r| panic!("{name} rejected: {r:?}"))
    }

    fn send(&self, seq: u32, frame: &[f32]) {
        self.send_with_key(seq, frame, &self.session_key);
    }

    /// Sends an interleaved stereo frame (codec `Pcm16Stereo`).
    fn send_stereo(&self, seq: u32, frame: &[f32]) {
        let mut payload = Vec::new();
        Pcm16.encode(frame, &mut payload);
        self.send_packet(&Packet::Audio {
            token: self.token,
            seq,
            codec: CodecId::Pcm16Stereo as u8,
            payload: &payload,
        });
    }

    /// Sends an audio packet tagged with `key` (the right one, or a forged one).
    fn send_with_key(&self, seq: u32, frame: &[f32], key: &auth::Key) {
        let mut payload = Vec::new();
        Pcm16.encode(frame, &mut payload);
        let mut buf = Vec::new();
        Packet::Audio {
            token: self.token,
            seq,
            codec: 1,
            payload: &payload,
        }
        .encode(&mut buf)
        .unwrap();
        seal(&mut buf, key).unwrap();
        self.socket.send(&buf).unwrap();
    }

    /// Sends any client packet, sealed with the session key.
    fn send_packet(&self, packet: &Packet<'_>) {
        let mut buf = Vec::new();
        packet.encode(&mut buf).unwrap();
        seal(&mut buf, &self.session_key).unwrap();
        self.socket.send(&buf).unwrap();
    }

    /// Chooses how this musician hears the others and the server's sources.
    fn hear(&self, seq: u32, sources: [f32; Source::COUNT], members: &[HearMember]) {
        let mut bytes = Vec::new();
        members.iter().for_each(|m| m.encode(&mut bytes));
        self.send_packet(&Packet::Hear {
            token: self.token,
            seq,
            flags: 0,
            sources: sources.map(gain_to_wire),
            members: &bytes,
        });
    }

    /// Receives until `pick` accepts a datagram (the mix keeps flowing meanwhile).
    fn recv_until<T>(&self, mut pick: impl FnMut(Packet<'_>) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut rx = [0u8; 2048];
        while Instant::now() < deadline {
            if let Ok(n) = self.socket.recv(&mut rx) {
                if let Some(v) = Packet::decode(&rx[..n]).ok().and_then(&mut pick) {
                    return v;
                }
            }
        }
        panic!("expected datagram never came");
    }

    /// Like `recv_until`, for sealed server packets: checked with the session key like
    /// the real client does.
    fn recv_sealed_until<T>(&self, mut pick: impl FnMut(Packet<'_>) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut rx = [0u8; 2048];
        while Instant::now() < deadline {
            let Ok(n) = self.socket.recv(&mut rx) else {
                continue;
            };
            if !nmp_core::protocol::is_sealed_server_packet(&rx[..n]) {
                continue;
            }
            let (body, tag) = nmp_core::protocol::split_tag(&rx[..n]).unwrap();
            assert!(
                auth::verify_tag(&self.session_key, body, tag),
                "bad server tag"
            );
            if let Some(v) = Packet::decode(body).ok().and_then(&mut pick) {
                return v;
            }
        }
        panic!("expected sealed packet never came");
    }
}

/// Mean level of the left and right channels of one received mix frame.
type Levels = (Instant, [f32; 2]);

/// Collects the per-channel mean level of each received mix frame with its arrival time.
fn spawn_listener(socket: UdpSocket, stop: Arc<AtomicBool>) -> Arc<Mutex<Vec<Levels>>> {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let out = frames.clone();
    std::thread::spawn(move || {
        let mut rx = [0u8; 2048];
        let mut pcm = vec![0.0f32; 2 * FRAME_SIZE];
        while !stop.load(Ordering::Relaxed) {
            if let Ok(n) = socket.recv(&mut rx) {
                if let Ok(Packet::Audio { payload, codec, .. }) = Packet::decode(&rx[..n]) {
                    let mut dec = decoder_for(codec).unwrap();
                    let ch = dec.channels();
                    let pcm = &mut pcm[..ch * FRAME_SIZE];
                    dec.decode(payload, pcm).unwrap();
                    let mut sum = [0.0f32; 2];
                    for (i, s) in pcm.iter().enumerate() {
                        sum[i % ch] += s;
                    }
                    if ch == 1 {
                        sum[1] = sum[0];
                    }
                    let n = FRAME_SIZE as f32;
                    out.lock()
                        .unwrap()
                        .push((Instant::now(), [sum[0] / n, sum[1] / n]));
                }
            }
        }
    });
    frames
}

/// Every source of the server as it is.
const AT_0_DB: [f32; Source::COUNT] = [1.0; Source::COUNT];

/// Musician `id` heard with this (gain, pan) for each track.
fn member(id: u16, tracks: [(f32, f32); 2]) -> HearMember {
    HearMember {
        id,
        tracks: tracks.map(|(gain, pan)| Level { gain, pan }),
    }
}

#[test]
fn pulse_reaches_other_musician_but_not_sender() {
    let engine = engine::spawn(config()).unwrap();
    let alice = FakeClient::join(engine.local_addr, "alice");
    let bob = FakeClient::join(engine.local_addr, "bob");

    let stop = Arc::new(AtomicBool::new(false));
    let alice_hears = spawn_listener(alice.socket.try_clone().unwrap(), stop.clone());
    let bob_hears = spawn_listener(bob.socket.try_clone().unwrap(), stop.clone());
    let alice_id = wait_for_clients(&engine, 2)
        .into_iter()
        .find(|(_, name)| name == "alice")
        .unwrap()
        .0;
    bob.hear(1, AT_0_DB, &[member(alice_id, [(1.0, -1.0), (1.0, 0.0)])]);

    // Stream ~0.5 s at the real frame rate; Alice sends a DC pulse from frame 100.
    // Several frames long: a stall of a shared CI runner can make one packet miss its
    // playout tick, and the jitter buffer then drops it (by design); the next ones are
    // still heard, at most a few frames later, well within the latency bound below.
    const PULSE_FRAMES: std::ops::Range<u32> = 100..108;
    let silence = vec![0.0f32; FRAME_SIZE];
    let pulse = vec![0.5f32; FRAME_SIZE];
    let start = Instant::now();
    let mut pulse_sent_at = None;
    for seq in 0..200u32 {
        if PULSE_FRAMES.contains(&seq) {
            pulse_sent_at.get_or_insert_with(Instant::now);
            alice.send(seq, &pulse);
        } else {
            alice.send(seq, &silence);
        }
        bob.send(seq, &silence);
        if let Some(wait) =
            (start + frames_to_duration(seq as u64 + 1)).checked_duration_since(Instant::now())
        {
            std::thread::sleep(wait);
        }
    }
    std::thread::sleep(Duration::from_millis(100));

    // The web snapshot lists both musicians.
    let snapshot = engine.control.snapshot();
    let mut names: Vec<_> = snapshot.clients.iter().map(|c| c.name.clone()).collect();
    names.sort();
    assert_eq!(names, ["alice", "bob"]);

    stop.store(true, Ordering::Relaxed);
    engine.stop();

    let bob_frames = bob_hears.lock().unwrap();
    let heard = bob_frames
        .iter()
        .find(|(_, [l, _])| *l > 0.35)
        .expect("Bob never heard the pulse");
    assert!(
        bob_frames.iter().all(|(_, [_, r])| r.abs() < 0.05),
        "pan violated: Alice (hard left) reached the right channel"
    );
    let latency = heard.0 - pulse_sent_at.unwrap();
    println!(
        "server-side latency on localhost: {:.2} ms",
        latency.as_secs_f64() * 1000.0
    );
    // Jitter buffer (2 frames) + tick alignment (<= 1 frame) + OS scheduling slack.
    assert!(
        latency < Duration::from_millis(40),
        "latency too high: {latency:?}"
    );

    let alice_frames = alice_hears.lock().unwrap();
    assert!(!alice_frames.is_empty());
    assert!(
        alice_frames
            .iter()
            .all(|(_, [l, r])| l.abs() < 0.05 && r.abs() < 0.05),
        "N-1 violated: Alice heard herself"
    );
}

/// Quiet senders go out as silence frames in both directions (a few bytes instead of
/// the frame), received like any frame (no loss), and the first note after a silence
/// reaches the band as fast as any other frame.
#[test]
fn silence_frames_save_bytes_without_delaying_the_next_note() {
    let engine = engine::spawn(config()).unwrap();
    let alice = FakeClient::join(engine.local_addr, "alice");
    let bob = FakeClient::join(engine.local_addr, "bob");
    wait_for_clients(&engine, 2);

    // Bob notes each mix packet: arrival, codec, payload size, loudest sample.
    let stop = Arc::new(AtomicBool::new(false));
    let bob_hears = Arc::new(Mutex::new(Vec::<(Instant, u8, usize, f32)>::new()));
    {
        let (socket, stop, out) = (
            bob.socket.try_clone().unwrap(),
            stop.clone(),
            bob_hears.clone(),
        );
        std::thread::spawn(move || {
            let mut rx = [0u8; 2048];
            let mut pcm = vec![0.0f32; 2 * FRAME_SIZE];
            while !stop.load(Ordering::Relaxed) {
                let Ok(n) = socket.recv(&mut rx) else {
                    continue;
                };
                if let Ok(Packet::Audio { payload, codec, .. }) = Packet::decode(&rx[..n]) {
                    let mut dec = decoder_for(codec).unwrap();
                    let pcm = &mut pcm[..dec.channels() * FRAME_SIZE];
                    dec.decode(payload, pcm).unwrap();
                    let max = pcm.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                    out.lock()
                        .unwrap()
                        .push((Instant::now(), codec, payload.len(), max));
                }
            }
        });
    }

    // Alice is quiet for 0.4 s (twice the hangover), then plays: her encoder sends
    // silence frames meanwhile, and the note's first frame as PCM.
    const NOTE_FRAME: u32 = 300;
    let quiet = vec![0.0f32; FRAME_SIZE];
    let note = vec![0.5f32; FRAME_SIZE];
    let mut enc = LinkEncoder::new(FRAME_SIZE);
    let mut payload = Vec::new();
    let (mut alice_silent, mut note_sent_at) = (0, None);
    let start = Instant::now();
    for seq in 0..NOTE_FRAME + 100 {
        let frame = if seq >= NOTE_FRAME { &note } else { &quiet };
        payload.clear();
        let codec = enc.encode(frame, 1, LinkMode::Pcm, &mut payload);
        if codec == CodecId::Silence {
            alice_silent += 1;
        }
        if seq == NOTE_FRAME {
            assert_eq!(codec, CodecId::Pcm16, "the note goes out at once");
            note_sent_at = Some(Instant::now());
        }
        alice.send_packet(&Packet::Audio {
            token: alice.token,
            seq,
            codec: codec as u8,
            payload: &payload,
        });
        bob.send(seq, &quiet);
        if let Some(wait) =
            (start + frames_to_duration(seq as u64 + 1)).checked_duration_since(Instant::now())
        {
            std::thread::sleep(wait);
        }
    }
    std::thread::sleep(Duration::from_millis(100));
    let snapshot = engine.control.snapshot();
    stop.store(true, Ordering::Relaxed);
    engine.stop();

    assert!(
        alice_silent > 100,
        "only {alice_silent} silence frames sent"
    );
    let alice_stats = snapshot.clients.iter().find(|c| c.name == "alice").unwrap();
    assert_eq!(
        alice_stats.lost, 0,
        "silence frames are received frames, not losses"
    );

    let note_sent_at = note_sent_at.unwrap();
    let heard = bob_hears.lock().unwrap();
    assert!(
        heard.iter().any(|&(t, codec, len, _)| t < note_sent_at
            && codec == CodecId::SilenceStereo as u8
            && len == 0),
        "Bob's quiet mix never went out as silence frames"
    );
    let &(t, codec, _, _) = heard
        .iter()
        .find(|&&(_, _, _, level)| level > 0.2)
        .expect("Bob never heard the note");
    assert_eq!(codec, CodecId::Pcm16Stereo as u8);
    let latency = t - note_sent_at;
    println!(
        "first note after a silence, server-side latency on localhost: {:.2} ms",
        latency.as_secs_f64() * 1000.0
    );
    assert!(
        latency < Duration::from_millis(40),
        "latency too high: {latency:?}"
    );
}

/// Waits until `n` clients appear in the snapshot; returns their `(id, name)`.
fn wait_for_clients(engine: &engine::RunningEngine, n: usize) -> Vec<(u16, String)> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let clients = engine.control.snapshot().clients;
        if clients.len() == n {
            return clients.into_iter().map(|c| (c.id, c.name)).collect();
        }
        assert!(Instant::now() < deadline, "clients never listed");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn local_click_gets_the_beat_grid_instead_of_the_server_click() {
    let engine = engine::spawn(config()).unwrap();
    let alice = FakeClient::join(engine.local_addr, "alice");
    engine
        .control
        .send(ControlCommand::SetMetronome(MetronomeUpdate {
            enabled: Some(true),
            bpm: Some(120.0),
            beats_per_bar: Some(4),
            volume: Some(1.0),
        }))
        .unwrap();
    let ping = |flags| Packet::Ping {
        token: alice.token,
        client_time_us: 1,
        last_rtt_us: 0,
        down_mode: 0,
        flags,
        input_gains: [0; 2],
        gain_ack: 0,
        instruments: [0; 2],
    };
    // Loudest sample of the mix over `secs` (the click peaks near 1.0).
    let mix_peak = |secs: f32| {
        let end = Instant::now() + Duration::from_secs_f32(secs);
        let mut peak = 0.0f32;
        let mut rx = [0u8; 2048];
        let mut pcm = vec![0.0f32; 2 * FRAME_SIZE];
        while Instant::now() < end {
            if let Ok(n) = alice.socket.recv(&mut rx) {
                if let Ok(Packet::Audio { payload, codec, .. }) = Packet::decode(&rx[..n]) {
                    let mut dec = decoder_for(codec).unwrap();
                    let pcm = &mut pcm[..dec.channels() * FRAME_SIZE];
                    dec.decode(payload, pcm).unwrap();
                    peak = pcm.iter().fold(peak, |m, s| m.max(s.abs()));
                }
            }
        }
        peak
    };
    assert!(mix_peak(0.7) > 0.3, "server click expected in the mix");

    alice.send_packet(&ping(nmp_core::protocol::PING_LOCAL_CLICK));
    let grid = |alice: &FakeClient| {
        alice.recv_until(|p| match p {
            Packet::ClickInfo(i) => Some(i),
            _ => None,
        })
    };
    let a = grid(&alice);
    let b = grid(&alice);
    assert!(a.enabled && a.beats_per_bar == 4);
    assert_eq!(
        a.volume, 128,
        "the knob of the control room is the recording's"
    );
    assert_eq!(a.period_ns, 500_000_000);
    // Both describe the same grid: beats a whole number of periods apart.
    let period = a.period_ns as f64 / 1000.0;
    let beats = (b.beat_server_us as f64 - a.beat_server_us as f64) / period;
    assert!((beats - beats.round()).abs() < 0.01, "{beats}");
    let in_bar = (a.beat_in_bar as i64 + beats.round() as i64).rem_euclid(4) as u8;
    assert_eq!(in_bar, b.beat_in_bar);
    assert!(
        mix_peak(0.7) < 0.05,
        "server click still in a local-click mix"
    );

    alice.send_packet(&ping(0));
    std::thread::sleep(Duration::from_millis(50));
    assert!(mix_peak(0.7) > 0.3, "server click expected back");
    engine.stop();
}

#[test]
fn ended_sessions_are_told_why_with_a_sealed_notice() {
    use nmp_core::protocol::{CLOSED_KICKED, CLOSED_REPLACED};
    let engine = engine::spawn(config()).unwrap();
    let closed = |c: &FakeClient| {
        c.recv_sealed_until(|p| match p {
            Packet::Closed { reason } => Some(reason),
            _ => None,
        })
    };

    // Kick from the console: the client learns it at once instead of playing on.
    let alice = FakeClient::join(engine.local_addr, "alice");
    let id = wait_for_client(&engine, "alice");
    engine.control.send(ControlCommand::Kick { id }).unwrap();
    assert_eq!(closed(&alice), CLOSED_KICKED);

    // The same user joining elsewhere replaces (and notifies) the old session.
    let bob = FakeClient::join(engine.local_addr, "bob");
    let _bob_again = FakeClient::join(engine.local_addr, "bob");
    assert_eq!(closed(&bob), CLOSED_REPLACED);
    engine.stop();
}

/// Id of `name`'s session once the engine has published it.
fn wait_for_client(engine: &engine::RunningEngine, name: &str) -> u16 {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(c) = engine
            .control
            .snapshot()
            .clients
            .iter()
            .find(|c| c.name == name)
        {
            return c.id;
        }
        assert!(Instant::now() < deadline, "{name} never appeared");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_client_chooses_its_return_mix_at_join_and_while_playing() {
    let engine = engine::spawn(config()).unwrap();
    let alice = FakeClient::try_join_with(
        engine.local_addr,
        "alice",
        PASSWORD,
        nmp_core::protocol::FLAG_MONO_MIX,
    )
    .unwrap();
    let codec_channels = |alice: &FakeClient| {
        alice.recv_until(|p| match p {
            Packet::Audio { codec, .. } => Some(decoder_for(codec).unwrap().channels()),
            _ => None,
        })
    };
    assert_eq!(codec_channels(&alice), 1, "mono chosen at join");
    alice.send_packet(&Packet::Ping {
        token: alice.token,
        client_time_us: 1,
        last_rtt_us: 0,
        down_mode: 0,
        flags: 0,
        input_gains: [0; 2],
        gain_ack: 0,
        instruments: [Instrument::Voice.to_wire(), 0],
    });
    let deadline = Instant::now() + Duration::from_secs(1);
    while codec_channels(&alice) != 2 {
        assert!(
            Instant::now() < deadline,
            "stereo never came after the ping"
        );
    }
    // The web snapshot follows within its publication period, with the instrument
    // chosen in the same ping.
    let deadline = Instant::now() + Duration::from_secs(1);
    while !engine
        .control
        .snapshot()
        .clients
        .first()
        .is_some_and(|c| c.stereo && c.instruments == ["voice", ""])
    {
        assert!(
            Instant::now() < deadline,
            "snapshot never showed stereo and the instrument"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    engine.stop();
}

#[test]
fn soundcheck_mutes_the_mixes_then_sets_each_gain_toward_the_target() {
    let engine = engine::spawn(EngineConfig {
        soundcheck: Duration::from_secs(2),
        ..config()
    })
    .unwrap();
    let alice = FakeClient::join(engine.local_addr, "alice");
    let bob = FakeClient::join(engine.local_addr, "bob");
    wait_for_clients(&engine, 2);

    // Bob's mix (which contains Alice): loudest sample of each frame with its time.
    let stop = Arc::new(AtomicBool::new(false));
    let bob_peaks = {
        let socket = bob.socket.try_clone().unwrap();
        let stop = stop.clone();
        let out = Arc::new(Mutex::new(Vec::<(Instant, f32)>::new()));
        let peaks = out.clone();
        std::thread::spawn(move || {
            let mut rx = [0u8; 2048];
            let mut pcm = vec![0.0f32; 2 * FRAME_SIZE];
            while !stop.load(Ordering::Relaxed) {
                if let Ok(n) = socket.recv(&mut rx) {
                    if let Ok(Packet::Audio { payload, codec, .. }) = Packet::decode(&rx[..n]) {
                        let mut dec = decoder_for(codec).unwrap();
                        let pcm = &mut pcm[..dec.channels() * FRAME_SIZE];
                        dec.decode(payload, pcm).unwrap();
                        let p = pcm.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                        peaks.lock().unwrap().push((Instant::now(), p));
                    }
                }
            }
        });
        out
    };

    // 1 kHz sines: Alice quiet (-37 dB RMS), Bob loud (-9 dB RMS).
    let sine = |amp: f32, seq: u32| -> Vec<f32> {
        (0..FRAME_SIZE)
            .map(|i| {
                let n = (seq as usize * FRAME_SIZE + i) as f32;
                amp * (std::f32::consts::TAU * 1000.0 * n / 48_000.0).sin()
            })
            .collect()
    };
    let start = Instant::now();
    let mut started_at = None;
    for seq in 0..frames_for_ms(3200) as u32 {
        if seq == frames_for_ms(267) as u32 {
            engine
                .control
                .send(ControlCommand::Soundcheck(true))
                .unwrap();
            started_at = Some(Instant::now());
        }
        alice.send(seq, &sine(0.02, seq));
        bob.send(seq, &sine(0.5, seq));
        if let Some(wait) =
            (start + frames_to_duration(seq as u64 + 1)).checked_duration_since(Instant::now())
        {
            std::thread::sleep(wait);
        }
    }
    stop.store(true, Ordering::Relaxed);
    let started_at = started_at.unwrap();

    // Sealed server packets: checked with the session key like the real client.
    let sealed = |c: &FakeClient, pick: &mut dyn FnMut(Packet<'_>) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut rx = [0u8; 2048];
        while Instant::now() < deadline {
            let Ok(n) = c.socket.recv(&mut rx) else {
                continue;
            };
            if !nmp_core::protocol::is_sealed_server_packet(&rx[..n]) {
                continue;
            }
            let (body, tag) = nmp_core::protocol::split_tag(&rx[..n]).unwrap();
            assert!(
                auth::verify_tag(&c.session_key, body, tag),
                "bad server tag"
            );
            if pick(Packet::decode(body).unwrap()) {
                return;
            }
        }
        panic!("expected sealed packet never came");
    };
    let gain_of = |c: &FakeClient| {
        let mut gain = 0.0;
        sealed(c, &mut |p| match p {
            Packet::GainSet { gains, .. } => {
                gain = nmp_core::protocol::gain_from_wire(gains[0]);
                true
            }
            _ => false,
        });
        gain
    };
    // Target -20, K-weighting ~+0.7 dB at 1 kHz: Alice +16.3 dB, Bob -11.7 dB.
    let (ga, gb) = (gain_of(&alice), gain_of(&bob));
    assert!((ga - 16.3).abs() < 1.0, "alice gain {ga}");
    assert!((gb + 11.7).abs() < 1.0, "bob gain {gb}");
    // Results for the console (also sent to the clients, a few times only).
    let snap = engine.control.snapshot();
    assert!(snap.soundcheck_s.is_none());
    for c in &snap.clients {
        assert_eq!(c.soundcheck_warnings, [0, 0], "{}", c.name);
        assert!(c.soundcheck_change_db[0].is_some(), "{}", c.name);
    }
    engine.stop();

    // Bob heard Alice before and after, nothing during the soundcheck.
    let peaks = bob_peaks.lock().unwrap();
    let window = |from: Duration, to: Duration| {
        peaks
            .iter()
            .filter(|(t, _)| *t > started_at + from && *t < started_at + to)
            .map(|(_, p)| *p)
            .fold(0.0f32, f32::max)
    };
    assert!(window(Duration::from_millis(100), Duration::from_millis(1800)) < 1e-4);
    assert!(window(Duration::from_millis(2300), Duration::from_millis(2800)) > 0.01);
}

#[test]
fn split_tracks_get_their_own_place_and_volume() {
    let engine = engine::spawn(config()).unwrap();
    // Alice sends voice (left input, 0.4) and guitar (right input, 0.2) as two tracks.
    let alice = FakeClient::try_join_with(
        engine.local_addr,
        "alice",
        PASSWORD,
        nmp_core::protocol::FLAG_SPLIT_TRACKS,
    )
    .unwrap();
    let bob = FakeClient::join(engine.local_addr, "bob");
    let stop = Arc::new(AtomicBool::new(false));
    let bob_hears = spawn_listener(bob.socket.try_clone().unwrap(), stop.clone());
    let alice_id = wait_for_clients(&engine, 2)
        .into_iter()
        .find(|(_, name)| name == "alice")
        .unwrap()
        .0;
    // For Bob: voice hard left, guitar hard right.
    bob.hear(1, AT_0_DB, &[member(alice_id, [(1.0, -1.0), (1.0, 1.0)])]);

    let duo: Vec<f32> = (0..FRAME_SIZE).flat_map(|_| [0.4f32, 0.2]).collect();
    let silence = vec![0.0f32; FRAME_SIZE];
    let start = Instant::now();
    let mut muted_at = None;
    for seq in 0..frames_for_ms(800) as u32 {
        if seq == frames_for_ms(400) as u32 {
            bob.hear(2, AT_0_DB, &[member(alice_id, [(1.0, -1.0), (0.0, 1.0)])]);
            muted_at = Some(Instant::now());
        }
        alice.send_stereo(seq, &duo);
        bob.send(seq, &silence);
        if let Some(wait) =
            (start + frames_to_duration(seq as u64 + 1)).checked_duration_since(Instant::now())
        {
            std::thread::sleep(wait);
        }
    }
    let streamed_until = Instant::now();
    std::thread::sleep(Duration::from_millis(50));
    let snap = engine.control.snapshot();
    let a = snap.clients.iter().find(|c| c.name == "alice").unwrap();
    assert!(a.split && a.recorded_2, "the recording does not follow Bob");
    stop.store(true, Ordering::Relaxed);
    engine.stop();

    let frames = bob_hears.lock().unwrap();
    let muted_at = muted_at.unwrap();
    // Median level of each channel: a stall of a shared CI runner (seen on macOS) makes
    // packets miss their playout tick, and those frames are concealed (faded, silent).
    // A wrong placement or a mute not applied moves every frame, so the median still
    // catches it, while up to half the frames may be concealed.
    let mostly = |set: &[&Levels], want: [f32; 2]| {
        (0..2).all(|ch| {
            let mut v: Vec<f32> = set.iter().map(|(_, l)| l[ch]).collect();
            v.sort_by(f32::total_cmp);
            (v[v.len() / 2] - want[ch]).abs() < 0.02
        })
    };
    // Before the mute (steady state): voice on the left, guitar on the right.
    let before: Vec<_> = frames
        .iter()
        .filter(|(t, _)| *t < muted_at && *t > start + Duration::from_millis(200))
        .collect();
    assert!(!before.is_empty());
    assert!(
        mostly(&before, [0.4, 0.2]),
        "tracks not placed independently"
    );
    // After the mute (+ a few frames of buffering): guitar gone, voice unchanged.
    let after: Vec<_> = frames
        .iter()
        .filter(|(t, _)| *t > muted_at + Duration::from_millis(100) && *t < streamed_until)
        .collect();
    assert!(!after.is_empty());
    assert!(
        mostly(&after, [0.4, 0.0]),
        "track 2 still audible after its mute"
    );
}

#[test]
fn drum_machine_is_heard_and_leads_the_metronome() {
    let engine = engine::spawn(EngineConfig {
        snapshot_interval: Duration::from_millis(10),
        ..config()
    })
    .unwrap();
    let kit = (KitId::Studio, drumkits::load(KitId::Studio).unwrap());
    let alice = FakeClient::join(engine.local_addr, "alice");
    // Peak of Alice's mix, and what a local click is told, over `secs`.
    let listen = |secs: f32| {
        let end = Instant::now() + Duration::from_secs_f32(secs);
        let (mut peak, mut grid) = (0.0f32, None);
        let mut rx = [0u8; 2048];
        let mut pcm = vec![0.0f32; 2 * FRAME_SIZE];
        while Instant::now() < end {
            let Ok(n) = alice.socket.recv(&mut rx) else {
                continue;
            };
            match Packet::decode(&rx[..n]) {
                Ok(Packet::Audio { payload, codec, .. }) => {
                    let mut dec = decoder_for(codec).unwrap();
                    let pcm = &mut pcm[..dec.channels() * FRAME_SIZE];
                    dec.decode(payload, pcm).unwrap();
                    peak = pcm.iter().fold(peak, |m, s| m.max(s.abs()));
                }
                Ok(Packet::ClickInfo(i)) => grid = Some(i),
                _ => {}
            }
        }
        (peak, grid)
    };
    let drums = |update| ControlCommand::SetDrums {
        update,
        kit: Some(kit),
    };
    engine
        .control
        .send(ControlCommand::SetMetronome(MetronomeUpdate {
            enabled: Some(false),
            bpm: Some(120.0),
            beats_per_bar: Some(3),
            volume: Some(0.5),
        }))
        .unwrap();
    assert_eq!(listen(0.3).0, 0.0, "silent before Play");

    let play = |play| DrumUpdate {
        play: Some(play),
        ..Default::default()
    };
    engine.control.send(drums(play(true))).unwrap();
    alice.send_packet(&Packet::Ping {
        token: alice.token,
        client_time_us: 1,
        last_rtt_us: 0,
        down_mode: 0,
        flags: nmp_core::protocol::PING_LOCAL_CLICK,
        input_gains: [0; 2],
        gain_ack: 0,
        instruments: [0; 2],
    });
    let (peak, a) = listen(1.2);
    assert!(peak > 0.1, "drums not heard: {peak}");
    let (_, b) = listen(0.6);
    // The local click gets the drums' grid: whole beats apart, in 4/4.
    let (a, b) = (a.unwrap(), b.unwrap());
    let beats = (b.beat_server_us as f64 - a.beat_server_us as f64) / 500_000.0;
    assert!((beats - beats.round()).abs() < 0.01, "{beats}");
    assert_eq!(
        (a.beat_in_bar as i64 + beats.round() as i64).rem_euclid(4),
        b.beat_in_bar as i64
    );
    let s = engine.control.snapshot();
    assert!(s.drums.playing && s.drums.level_dbfs > -30.0);
    assert_eq!((s.drums.kit, s.drums.bar), (KitId::Studio, 0));
    assert_eq!(s.metronome.beats_per_bar, 4, "the drums set the bar");

    // A new meter: the metronome and the local clicks change with the bar, not before.
    let meter = |meter| DrumUpdate {
        meter: Some(meter),
        ..Default::default()
    };
    engine.control.send(drums(meter(Meter::ThreeFour))).unwrap();
    // A bar lasts 2 s.
    let (_, grid) = listen(2.3);
    let s = engine.control.snapshot();
    assert_eq!(s.drums.playing_meter, Meter::ThreeFour);
    assert_eq!(s.metronome.beats_per_bar, 3);
    assert_eq!(grid.unwrap().beats_per_bar, 3);
    engine.control.send(drums(meter(Meter::FourFour))).unwrap();
    println!("mix time with drums: {:.1} µs per frame", s.mix_time_us);

    // The control room's fader is the recording's; Alice's own one changes what she hears.
    engine
        .control
        .send(drums(DrumUpdate {
            gain: Some(0.0),
            ..Default::default()
        }))
        .unwrap();
    listen(0.1);
    assert!(listen(0.6).0 > 0.1, "drums lowered for the recording only");
    alice.hear(1, [0.0, 1.0, 1.0, 1.0], &[]);
    listen(0.1);
    assert_eq!(listen(0.6).0, 0.0, "muted by Alice");
    let s = engine.control.snapshot();
    assert!(s.drums.playing && s.drums.level_dbfs > -30.0);
    engine.control.send(drums(play(false))).unwrap();
    listen(0.1);
    let s = engine.control.snapshot();
    assert!(!s.drums.playing);
    assert_eq!(s.metronome.beats_per_bar, 3, "its own bar again");
    engine.stop();
}

/// The accents fall on the bar of what gives the beats: the sequence, else the drums.
#[test]
fn the_metronome_takes_the_bar_of_what_it_follows() {
    let engine = engine::spawn(EngineConfig {
        snapshot_interval: Duration::from_millis(10),
        ..config()
    })
    .unwrap();
    let send = |cmd| engine.control.send(cmd).unwrap();
    let bar = |want: u8, when: &str| {
        let deadline = Instant::now() + Duration::from_secs(2);
        while engine.control.snapshot().metronome.beats_per_bar != want {
            assert!(Instant::now() < deadline, "{when}: never {want} beats");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let drums = |play| ControlCommand::SetDrums {
        update: DrumUpdate {
            meter: Some(Meter::SixEight),
            play: Some(play),
            ..Default::default()
        },
        kit: Some((KitId::Studio, drumkits::load(KitId::Studio).unwrap())),
    };
    let play = |play| {
        ControlCommand::SequenceTransport(SequenceTransport {
            play: Some(play),
            ..Default::default()
        })
    };
    // Ten seconds in 3/4, a click every half second.
    let len = 480_000;
    let beats = (0..20).map(|i| Beat {
        at: i * 24_000,
        in_bar: (i % 3) as u8,
    });
    send(ControlCommand::LoadSequence(Some(Arc::new(Sequence {
        name: "song".into(),
        music: vec![0; 2 * len].into(),
        click: vec![0; len].into(),
        tempo: Some(TempoMap {
            bpm: 120.0,
            beats_per_bar: 3,
            meter_detected: true,
            beats: beats.collect(),
        }),
        tempo_analyzed: true,
    }))));
    bar(4, "sync off");
    send(drums(true));
    bar(2, "drums in 6/8");
    // A new tempo says nothing of the bar: that of the drums is not kept after them.
    let tempo = |bpm| {
        ControlCommand::SetMetronome(MetronomeUpdate {
            bpm: Some(bpm),
            ..Default::default()
        })
    };
    send(tempo(100.0));
    send(drums(false));
    send(tempo(110.0));
    let deadline = Instant::now() + Duration::from_secs(2);
    while engine.control.snapshot().metronome.bpm != 110.0 {
        assert!(Instant::now() < deadline, "tempo never applied");
        std::thread::sleep(Duration::from_millis(10));
    }
    let m = engine.control.snapshot().metronome;
    assert_eq!(m.beats_per_bar, 4, "its own bar again");
    assert_eq!(m.volume, MetronomeSettings::DEFAULT_VOLUME);
    send(drums(true));
    bar(2, "drums again");
    send(ControlCommand::SetMetronomeSync(true));
    send(play(true));
    bar(3, "locked on the sequence, whatever the drums");
    send(play(false));
    bar(2, "the drums lead again");
    send(drums(false));
    bar(3, "nothing plays: the bar of the sequence");
    engine.stop();
}

#[test]
fn metronome_command_is_applied() {
    let engine = engine::spawn(EngineConfig {
        snapshot_interval: Duration::from_millis(10),
        ..config()
    })
    .unwrap();
    let settings = MetronomeSettings {
        enabled: true,
        bpm: 90.0,
        beats_per_bar: 3,
        volume: 0.3,
    };
    engine
        .control
        .send(ControlCommand::SetMetronome(MetronomeUpdate {
            enabled: Some(settings.enabled),
            bpm: Some(settings.bpm),
            beats_per_bar: Some(settings.beats_per_bar),
            volume: Some(settings.volume),
        }))
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(2);
    while engine.control.snapshot().metronome != settings {
        assert!(
            Instant::now() < deadline,
            "metronome settings never applied"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    engine.stop();
}

#[test]
fn wrong_password_and_unknown_user_are_rejected() {
    let engine = engine::spawn(config()).unwrap();
    for (user, pw) in [("alice", "not-the-password"), ("mallory", PASSWORD)] {
        assert_eq!(
            FakeClient::try_join(engine.local_addr, user, pw).err(),
            Some(RejectReason::BadCredentials),
            "{user}"
        );
    }
    assert!(engine.control.snapshot().clients.is_empty());
    engine.stop();
}

#[test]
fn a_client_of_another_version_is_told_which_server_this_is() {
    let engine = engine::spawn(config()).unwrap();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.connect(engine.local_addr).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let mut hello = Vec::new();
    Packet::Hello {
        flags: 0,
        name: "alice",
    }
    .encode(&mut hello)
    .unwrap();
    // An older client: same Hello layout, previous version byte.
    hello[2] = VERSION - 1;
    let mut rx = [0u8; 2048];
    let n = (0..5)
        .find_map(|_| {
            socket.send(&hello).unwrap();
            socket.recv(&mut rx).ok()
        })
        .expect("the server answers");
    assert!(n <= hello.len(), "never larger than the Hello");
    let notice = VersionNotice::decode(&rx[..n]).expect("a version notice");
    assert_eq!(
        (notice.protocol, notice.release),
        (VERSION, nmp_core::VERSION)
    );
    assert!(engine.control.snapshot().clients.is_empty());
    engine.stop();
}

#[test]
fn recording_tap_receives_the_mix_without_touching_live_audio() {
    let engine = engine::spawn(EngineConfig {
        snapshot_interval: Duration::from_millis(10),
        ..config()
    })
    .unwrap();
    let alice = FakeClient::join(engine.local_addr, "alice");
    let (tap, mut ring) = rtrb::RingBuffer::<f32>::new(48_000);
    engine
        .control
        .send(ControlCommand::StartRecording {
            tap,
            file: "test.mp3".into(),
            stereo: true,
        })
        .unwrap();

    let tone = vec![0.25f32; FRAME_SIZE];
    let start = Instant::now();
    for seq in 0..100u32 {
        alice.send(seq, &tone);
        if let Some(w) =
            (start + frames_to_duration(seq as u64 + 1)).checked_duration_since(Instant::now())
        {
            std::thread::sleep(w);
        }
    }
    let snap = engine.control.snapshot();
    assert!(snap.record.active && snap.record.dropped_samples == 0);
    // The recording mix must stay cheap. Late ticks are only a scheduling symptom:
    // shared CI VMs are not real-time and produce a few whatever the workload, so a
    // small number is tolerated (on a real machine it stays 0).
    assert!(
        snap.mix_time_us < 300.0,
        "recording made the mix too slow: {} us per frame",
        snap.mix_time_us
    );
    assert!(
        snap.late_ticks <= 5,
        "recording delayed the engine: {} late ticks",
        snap.late_ticks
    );
    engine.control.send(ControlCommand::StopRecording).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    engine.stop();

    let n = ring.slots();
    let recorded: Vec<f32> = ring.read_chunk(n).unwrap().into_iter().collect();
    assert!(
        recorded.len() >= 2 * FRAME_SIZE * 80,
        "{} samples",
        recorded.len()
    );
    // Alice's tone is in the recording (the recording is not an N-1 mix).
    assert!(recorded.iter().any(|&s| (s - 0.25).abs() < 0.01));
    assert!(ring.is_abandoned(), "engine released the tap on stop");
}

/// Steady levels, one per musician: Alice 0.2, Bob 0.4. Returns what Bob hears and what is
/// recorded once `choose` was applied.
fn heard_and_recorded(choose: impl FnOnce(&engine::RunningEngine, &FakeClient, u16)) -> [f32; 2] {
    let engine = engine::spawn(config()).unwrap();
    let alice = FakeClient::join(engine.local_addr, "alice");
    let bob = FakeClient::join(engine.local_addr, "bob");
    let id = wait_for_client(&engine, "alice");
    let stop = Arc::new(AtomicBool::new(false));
    let bob_hears = spawn_listener(bob.socket.try_clone().unwrap(), stop.clone());
    choose(&engine, &bob, id);
    let (tap, mut ring) = rtrb::RingBuffer::<f32>::new(96_000);
    engine
        .control
        .send(ControlCommand::StartRecording {
            tap,
            file: "test.mp3".into(),
            stereo: false,
        })
        .unwrap();
    let start = Instant::now();
    for seq in 0..frames_for_ms(500) as u32 {
        alice.send(seq, &[0.2; FRAME_SIZE]);
        bob.send(seq, &[0.4; FRAME_SIZE]);
        if let Some(wait) =
            (start + frames_to_duration(seq as u64 + 1)).checked_duration_since(Instant::now())
        {
            std::thread::sleep(wait);
        }
    }
    let end = Instant::now();
    stop.store(true, Ordering::Relaxed);
    engine.stop();
    // Medians: a few frames may be concealed on a busy machine.
    let median = |mut v: Vec<f32>| {
        v.sort_by(f32::total_cmp);
        v[v.len() / 2]
    };
    let heard = bob_hears.lock().unwrap();
    let steady = heard
        .iter()
        .filter(|(t, _)| *t > start + Duration::from_millis(150) && *t < end);
    let n = ring.slots();
    let recorded: Vec<f32> = ring.read_chunk(n).unwrap().into_iter().collect();
    let recorded = recorded[recorded.len() / 3..recorded.len() * 9 / 10].to_vec();
    [
        median(steady.map(|(_, l)| l[0]).collect()),
        median(recorded),
    ]
}

#[test]
fn personal_volumes_and_the_recording_do_not_touch_each_other() {
    let close = |got: [f32; 2], want: [f32; 2]| {
        let ok = got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.01);
        assert!(ok, "heard and recorded: {got:?}, expected {want:?}");
    };
    close(heard_and_recorded(|_, _, _| {}), [0.2, 0.6]);
    close(
        heard_and_recorded(|_, bob, alice| {
            bob.hear(1, AT_0_DB, &[member(alice, [(0.5, 0.0), (1.0, 0.0)])]);
        }),
        [0.1, 0.6],
    );
    // In mono there are no sides: placing Alice on one must not lower her.
    close(
        heard_and_recorded(|_, bob, alice| {
            bob.send_packet(&Packet::Ping {
                token: bob.token,
                client_time_us: 1,
                last_rtt_us: 0,
                down_mode: 0,
                flags: nmp_core::protocol::PING_MONO_MIX,
                input_gains: [0; 2],
                gain_ack: 0,
                instruments: [0; 2],
            });
            bob.hear(1, AT_0_DB, &[member(alice, [(1.0, -1.0), (1.0, 0.0)])]);
        }),
        [0.2, 0.6],
    );
    let send = |engine: &engine::RunningEngine, cmd| engine.control.send(cmd).unwrap();
    // Every fader of the control room.
    close(
        heard_and_recorded(|engine, _, id| {
            let update = ClientUpdate {
                gain: Some(2.0),
                ..Default::default()
            };
            send(engine, ControlCommand::UpdateClient { id, update });
            send(engine, ControlCommand::SetMasterGain(0.5));
        }),
        [0.2, 0.4],
    );
    close(
        heard_and_recorded(|engine, _, id| {
            let update = ClientUpdate {
                recorded: Some(false),
                ..Default::default()
            };
            send(engine, ControlCommand::UpdateClient { id, update });
        }),
        [0.2, 0.4],
    );
    // An admin's mute is for all; Bob turning Alice up does not bring her back.
    close(
        heard_and_recorded(|engine, bob, id| {
            bob.hear(1, AT_0_DB, &[member(id, [(2.0, 0.0), (1.0, 0.0)])]);
            send(engine, ControlCommand::MuteForAll { id, muted: true });
        }),
        [0.0, 0.4],
    );
}

#[test]
fn the_band_is_told_who_plays_and_who_is_muted() {
    let engine = engine::spawn(config()).unwrap();
    let alice = FakeClient::join(engine.local_addr, "alice");
    let bob = FakeClient::join(engine.local_addr, "bob");
    let id = wait_for_client(&engine, "alice");
    /// Id, name, muted.
    type Told = (u16, String, bool);
    // (own flags, the others)
    let band = |c: &FakeClient, want: &dyn Fn(u8, &[Told]) -> bool| {
        c.recv_sealed_until(|p| match p {
            Packet::Band { flags, members, .. } => {
                let members: Vec<_> = BandMember::decode_all(members)
                    .map(|m| (m.id, m.name.to_owned(), m.muted))
                    .collect();
                want(flags, &members).then_some(())
            }
            _ => None,
        })
    };
    bob.hear(1, AT_0_DB, &[]);
    band(&bob, &|flags, m| {
        flags & BAND_YOU_ARE_MUTED == 0 && m == [(id, "alice".to_owned(), false)]
    });
    alice.hear(1, AT_0_DB, &[]);
    engine
        .control
        .send(ControlCommand::MuteForAll { id, muted: true })
        .unwrap();
    band(&bob, &|_, m| m == [(id, "alice".to_owned(), true)]);
    band(&alice, &|flags, _| flags & BAND_YOU_ARE_MUTED != 0);

    // Leaving and coming back does not end the mute; the admin does.
    let again = FakeClient::join(engine.local_addr, "alice");
    let new_id = {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let clients = engine.control.snapshot().clients;
            if let Some(c) = clients.iter().find(|c| c.name == "alice" && c.id != id) {
                assert!(c.muted_for_all);
                break c.id;
            }
            assert!(Instant::now() < deadline, "the new session never appeared");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    again.hear(1, AT_0_DB, &[]);
    band(&again, &|flags, _| flags & BAND_YOU_ARE_MUTED != 0);
    engine
        .control
        .send(ControlCommand::MuteForAll {
            id: new_id,
            muted: false,
        })
        .unwrap();
    band(&again, &|flags, _| flags & BAND_YOU_ARE_MUTED == 0);
    engine.stop();
}

#[test]
fn token_without_session_key_cannot_hijack_or_inject() {
    let engine = engine::spawn(EngineConfig {
        snapshot_interval: Duration::from_millis(10),
        ..config()
    })
    .unwrap();
    let alice = FakeClient::join(engine.local_addr, "alice");
    let addr = alice.socket.local_addr().unwrap().to_string();
    // An attacker who read Alice's token sends loud audio from another socket.
    let attacker = FakeClient {
        socket: UdpSocket::bind("127.0.0.1:0").unwrap(),
        token: alice.token,
        session_key: [0xAA; 32],
    };
    attacker.socket.connect(engine.local_addr).unwrap();
    let loud = vec![0.9f32; FRAME_SIZE];
    for seq in 0..40 {
        attacker.send(seq, &loud);
        alice.send(seq, &vec![0.0; FRAME_SIZE]);
        std::thread::sleep(frames_to_duration(1));
    }
    std::thread::sleep(Duration::from_millis(50));
    let snap = engine.control.snapshot();
    let a = &snap.clients[0];
    assert_eq!(a.addr, addr, "session must not follow the attacker");
    assert!(
        a.level_dbfs < -60.0,
        "attacker audio injected: {} dBFS",
        a.level_dbfs
    );
    engine.stop();
}

#[test]
fn adpcm_link_recovers_losses_and_diagnosis_reaches_the_panel() {
    let engine = engine::spawn(EngineConfig {
        snapshot_interval: Duration::from_millis(10),
        // Alice's N-1 mix is silent: without this it would go out as silence frames
        // (no ADPCM copies to check) once the 200 ms hangover is over.
        silence_frames: false,
        // Fixed, and deeper than the lost packet's number: playout starts only once its
        // copy is in, so a scheduling stall on a busy machine cannot make it late.
        jitter_target: 24,
        jitter_auto: false,
        ..config()
    })
    .unwrap();
    let alice = FakeClient::join(engine.local_addr, "alice");

    // Uplink in the degraded mode, paced like a sound card; packet 20 is lost on the
    // way and must be rebuilt from the copy carried by packet 21.
    let mut enc = LinkEncoder::new(FRAME_SIZE);
    let mut payload = Vec::new();
    let start = Instant::now();
    for seq in 0..40u32 {
        payload.clear();
        let codec = enc.encode(&[0.25; FRAME_SIZE], 1, LinkMode::DEGRADED, &mut payload);
        if seq != 20 {
            alice.send_packet(&Packet::Audio {
                token: alice.token,
                seq,
                codec: codec as u8,
                payload: &payload,
            });
        }
        if let Some(wait) =
            (start + frames_to_duration(seq as u64 + 1)).checked_duration_since(Instant::now())
        {
            std::thread::sleep(wait);
        }
    }

    // Asking for the degraded downlink: the next mixes come as ADPCM with copies.
    alice.send_packet(&Packet::Ping {
        token: alice.token,
        client_time_us: 42,
        last_rtt_us: 1_000,
        down_mode: LinkMode::DEGRADED.to_wire(),
        flags: 0,
        input_gains: [0; 2],
        gain_ack: 0,
        instruments: [0; 2],
    });
    let server_time = alice.recv_until(|p| match p {
        Packet::Pong {
            client_time_us: 42,
            server_time_us,
            ..
        } => Some(server_time_us),
        _ => None,
    });
    assert!(server_time > 0, "pong carries the server clock");
    let copies = alice.recv_until(|p| match p {
        Packet::Audio { codec, payload, .. } if codec == CodecId::AdpcmStereo as u8 => {
            let frames = decoder_for(codec).unwrap().frame_count(payload).unwrap();
            (frames == 3).then_some(frames)
        }
        _ => None,
    });
    assert_eq!(copies, 3);

    // Diagnosis: start, fetch the server figures, then publish the full report.
    alice.send_packet(&Packet::DiagRequest {
        token: alice.token,
        start: true,
    });
    alice.send_packet(&Packet::DiagRequest {
        token: alice.token,
        start: false,
    });
    let server = alice.recv_until(|p| match p {
        Packet::DiagReport { report } => ServerDiag::decode(report),
        _ => None,
    });
    assert_eq!(server.down_mode, LinkMode::DEGRADED.to_wire() as u32);
    assert!(server.jb_us != NA && server.tick_wait_us != NA);
    let report = LatencyReport {
        server,
        client: ClientDiag {
            rtt_min_us: 1_000,
            ..ClientDiag::default()
        },
    };
    let mut bytes = Vec::new();
    report.encode(&mut bytes);
    alice.send_packet(&Packet::DiagResult {
        token: alice.token,
        report: &bytes,
    });

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let snap = engine.control.snapshot();
        let c = &snap.clients[0];
        if let Some(diag) = &c.diag {
            assert_eq!(diag.report, report);
            assert!(c.recovered >= 1, "lost uplink frame rebuilt from its copy");
            assert_eq!(c.lost, 0);
            assert_eq!(c.down_codec, "ADPCM+2");
            let json = serde_json::to_value(&snap).unwrap();
            assert!(json["clients"][0]["diag"]["analysis"]["stages"].is_array());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "diagnosis never reached the snapshot"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    engine.stop();
}
