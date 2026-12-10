//! End-to-end test of the audio engine over real UDP sockets on localhost.
//!
//! Two simulated musicians join through the authenticated handshake and stream at
//! the real frame rate. Alice (panned hard left) sends a pulse; Bob must hear it on
//! the left of his stereo mix only (and measure the latency), Alice must not (N-1 mix).

use nmp_core::audio::{frames_to_duration, FRAME_SIZE};
use nmp_core::auth;
use nmp_core::codec::{decoder_for, AudioEncoder, CodecId, Pcm16};
use nmp_core::diag::{ClientDiag, LatencyReport, ServerDiag, NA};
use nmp_core::link::{LinkEncoder, LinkMode};
use nmp_core::metronome::MetronomeSettings;
use nmp_core::protocol::{seal, Packet, RejectReason};
use nmp_server::config::EngineConfig;
use nmp_server::control::{ClientUpdate, ControlCommand};
use nmp_server::engine;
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
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.connect(server).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let mut buf = Vec::new();
        Packet::Hello { flags: 0, name }.encode(&mut buf).unwrap();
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
                flags: 0,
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
    engine
        .control
        .send(ControlCommand::UpdateClient {
            id: alice_id,
            update: ClientUpdate {
                pan: Some(-1.0),
                ..Default::default()
            },
        })
        .unwrap();

    // Stream ~0.5 s at the real frame rate; Alice sends one DC pulse at frame 100.
    const PULSE_FRAME: u32 = 100;
    let silence = vec![0.0f32; FRAME_SIZE];
    let pulse = vec![0.5f32; FRAME_SIZE];
    let start = Instant::now();
    let mut pulse_sent_at = None;
    for seq in 0..200u32 {
        if seq == PULSE_FRAME {
            pulse_sent_at = Some(Instant::now());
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
        .send(ControlCommand::SetMetronome(settings))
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
