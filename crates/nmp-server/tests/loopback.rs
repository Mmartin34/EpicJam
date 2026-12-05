//! End-to-end test of the audio engine over real UDP sockets on localhost.
//!
//! Two simulated musicians stream at the real frame rate. Alice sends a pulse;
//! Bob must hear it (and measure the latency), Alice must not (N-1 mix).

use nmp_core::audio::{frames_to_duration, FRAME_SIZE};
use nmp_core::codec::{AudioDecoder, AudioEncoder, Pcm16};
use nmp_core::metronome::MetronomeSettings;
use nmp_core::protocol::Packet;
use nmp_server::config::EngineConfig;
use nmp_server::control::ControlCommand;
use nmp_server::engine;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct FakeClient {
    socket: UdpSocket,
    token: u32,
}

impl FakeClient {
    fn join(server: SocketAddr, name: &str) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.connect(server).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let mut buf = Vec::new();
        Packet::Hello { flags: 0, name }.encode(&mut buf).unwrap();
        let mut rx = [0u8; 2048];
        for _ in 0..10 {
            socket.send(&buf).unwrap();
            if let Ok(n) = socket.recv(&mut rx) {
                if let Ok(Packet::Welcome { token, .. }) = Packet::decode(&rx[..n]) {
                    return Self { socket, token };
                }
            }
        }
        panic!("no Welcome for {name}");
    }

    fn send(&self, seq: u32, frame: &[f32]) {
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
        self.socket.send(&buf).unwrap();
    }
}

/// Collects the mean level of each received mix frame with its arrival time.
fn spawn_listener(socket: UdpSocket, stop: Arc<AtomicBool>) -> Arc<Mutex<Vec<(Instant, f32)>>> {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let out = frames.clone();
    std::thread::spawn(move || {
        let mut rx = [0u8; 2048];
        let mut pcm = vec![0.0f32; FRAME_SIZE];
        while !stop.load(Ordering::Relaxed) {
            if let Ok(n) = socket.recv(&mut rx) {
                if let Ok(Packet::Audio { payload, .. }) = Packet::decode(&rx[..n]) {
                    Pcm16.decode(payload, &mut pcm).unwrap();
                    let mean = pcm.iter().sum::<f32>() / FRAME_SIZE as f32;
                    out.lock().unwrap().push((Instant::now(), mean));
                }
            }
        }
    });
    frames
}

#[test]
fn pulse_reaches_other_musician_but_not_sender() {
    let engine = engine::spawn(EngineConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        ..EngineConfig::default()
    })
    .unwrap();
    let alice = FakeClient::join(engine.local_addr, "alice");
    let bob = FakeClient::join(engine.local_addr, "bob");

    let stop = Arc::new(AtomicBool::new(false));
    let alice_hears = spawn_listener(alice.socket.try_clone().unwrap(), stop.clone());
    let bob_hears = spawn_listener(bob.socket.try_clone().unwrap(), stop.clone());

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
        .find(|(_, mean)| *mean > 0.35)
        .expect("Bob never heard the pulse");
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
        alice_frames.iter().all(|(_, mean)| mean.abs() < 0.05),
        "N-1 violated: Alice heard herself"
    );
}

#[test]
fn metronome_command_is_applied() {
    let engine = engine::spawn(EngineConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        snapshot_interval: Duration::from_millis(10),
        ..EngineConfig::default()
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
