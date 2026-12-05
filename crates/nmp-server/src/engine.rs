//! Real-time audio engine.
//!
//! A single dedicated OS thread (no async runtime, no locks on the hot path)
//! runs this loop, clocked by the server's monotonic clock:
//!
//! ```text
//! every 2.67 ms (one frame):
//!   1. poll & dispatch datagrams until the tick deadline
//!   2. apply pending control commands (non-blocking)
//!   3. pull one frame per client from its jitter buffer
//!   4. render metronome + sequence, build the bus, send each client its N-1 mix
//!   5. if recording: build the recording mix, push it to the recorder ring (wait-free)
//!   6. periodically: expire silent clients, publish a snapshot for the web UI
//! ```
//!
//! The server clock is the session's master clock. Each client's sound card runs
//! at its own slightly different rate; the per-client jitter buffers absorb that
//! drift (see `nmp_core::jitter`).
//!
//! Large objects replaced at runtime (sequences, recorder taps) are never freed on
//! this thread: they are handed to a "garbage" thread, because freeing 40 MB can take
//! longer than a frame.

use crate::config::EngineConfig;
use crate::control::{
    self, ControlCommand, ControlHandle, EngineControl, RecordSnapshot, SequenceSnapshot,
    ServerSnapshot,
};
use crate::mixer::Mixer;
use crate::recorder::RecordTap;
use crate::sequence::SequencePlayer;
use crate::session::ClientSession;
use crate::users::AudioKeys;
use nmp_core::audio::{frames_to_duration, FRAME_DURATION_MS, FRAME_SIZE, SAMPLE_RATE};
use nmp_core::auth::{self, NONCE_LEN};
use nmp_core::codec::{AudioEncoder, Pcm16, Pcm16Stereo};
use nmp_core::dsp::{peak, to_dbfs};
use nmp_core::metronome::{Metronome, MetronomeSettings};
use nmp_core::protocol::{Packet, RejectReason, FLAG_SELF_MONITOR, MAX_PACKET_SIZE};
use std::io::{self, ErrorKind};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

/// Receive polling period. Packets are only consumed at tick time, so polling does
/// not add audio latency; it only quantizes arrival timestamps (jitter stats).
/// Chosen over blocking `recv` + `SO_RCVTIMEO`, whose granularity on Windows is far
/// coarser than a 2.67 ms frame. `thread::sleep` uses high-resolution timers.
const POLL_INTERVAL: Duration = Duration::from_micros(200);
/// Housekeeping (timeouts, snapshots) runs every N ticks (~27 ms).
const HOUSEKEEPING_EVERY: u64 = 10;
/// If the loop falls this many frames behind (e.g. process suspended), re-anchor the clock.
const MAX_BEHIND_FRAMES: u64 = 8;
/// Meter decay per tick (~ -20 dB/s at 375 ticks/s), like the per-client meters.
const PEAK_DECAY: f32 = 0.994;
/// Pending handshakes: bounded so a flood of Hellos cannot grow memory.
const MAX_PENDING: usize = 64;
const PENDING_TIMEOUT: Duration = Duration::from_secs(5);

/// Anything whose destruction must not happen on the audio thread.
type Garbage = Box<dyn Send>;

/// A running engine: control handle plus lifecycle management.
pub struct RunningEngine {
    pub control: ControlHandle,
    pub local_addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl RunningEngine {
    /// Signals the engine thread to stop and waits for it.
    pub fn stop(mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for RunningEngine {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
    }
}

/// Binds the UDP socket and starts the engine on a dedicated thread.
pub fn spawn(cfg: EngineConfig) -> io::Result<RunningEngine> {
    let socket = UdpSocket::bind(cfg.bind)?;
    socket.set_nonblocking(true)?;
    let local_addr = socket.local_addr()?;
    let (control, engine_control) = control::channel();
    let shutdown = Arc::new(AtomicBool::new(false));

    let (garbage, trash) = mpsc::channel::<Garbage>();
    std::thread::Builder::new()
        .name("nmp-garbage".into())
        .spawn(move || for _ in trash {})?;

    let engine = Engine::new(cfg, socket, engine_control, garbage);
    let flag = shutdown.clone();
    let thread = std::thread::Builder::new()
        .name("nmp-audio-engine".into())
        .spawn(move || engine.run(&flag))?;
    info!(%local_addr, "audio engine started");
    Ok(RunningEngine {
        control,
        local_addr,
        shutdown,
        thread: Some(thread),
    })
}

/// A client between `Hello` and `Auth`.
struct Pending {
    addr: SocketAddr,
    name: String,
    flags: u8,
    nonce: [u8; NONCE_LEN],
    since: Instant,
}

struct Recording {
    tap: RecordTap,
    file: String,
    stereo: bool,
    started: Instant,
    dropped: u64,
}

#[derive(Clone, Copy)]
struct RecordSources {
    click: bool,
    sequence: bool,
    sequence_click: bool,
}

struct Engine {
    cfg: EngineConfig,
    socket: UdpSocket,
    control: EngineControl,
    garbage: Sender<Garbage>,
    users: Arc<AudioKeys>,
    pending: Vec<Pending>,
    sessions: Vec<ClientSession>,
    next_id: u16,
    mixer: Mixer,
    metronome: Metronome,
    sequence: SequencePlayer,
    recording: Option<Recording>,
    record_sources: RecordSources,
    // Per-tick scratch buffers (preallocated).
    metro_buf: Vec<f32>,
    seq_music_buf: Vec<f32>,
    seq_click_buf: Vec<f32>,
    monitor_click_buf: Vec<f32>,
    record_click_buf: Vec<f32>,
    master_gain: f32,
    master_peak: f32,
    click_peak: f32,
    started: Instant,
    recv_buf: Vec<u8>,
    send_buf: Vec<u8>,
    payload_buf: Vec<u8>,
    mix_time_us: f32,
    late_ticks: u64,
    last_snapshot: Instant,
}

impl Engine {
    fn new(
        cfg: EngineConfig,
        socket: UdpSocket,
        control: EngineControl,
        garbage: Sender<Garbage>,
    ) -> Self {
        Self {
            users: cfg.users.clone(),
            cfg,
            socket,
            control,
            garbage,
            pending: Vec::with_capacity(MAX_PENDING),
            sessions: Vec::new(),
            next_id: 1,
            mixer: Mixer::new(FRAME_SIZE),
            metronome: Metronome::new(SAMPLE_RATE, MetronomeSettings::default()),
            sequence: SequencePlayer::default(),
            recording: None,
            record_sources: RecordSources {
                click: false,
                sequence: true,
                sequence_click: false,
            },
            metro_buf: vec![0.0; FRAME_SIZE],
            seq_music_buf: vec![0.0; 2 * FRAME_SIZE],
            seq_click_buf: vec![0.0; FRAME_SIZE],
            monitor_click_buf: vec![0.0; FRAME_SIZE],
            record_click_buf: vec![0.0; FRAME_SIZE],
            master_gain: 1.0,
            master_peak: 0.0,
            click_peak: 0.0,
            started: Instant::now(),
            recv_buf: vec![0; 2048],
            send_buf: Vec::with_capacity(MAX_PACKET_SIZE),
            payload_buf: Vec::with_capacity(FRAME_SIZE * 4),
            mix_time_us: 0.0,
            late_ticks: 0,
            last_snapshot: Instant::now(),
        }
    }

    fn run(mut self, shutdown: &AtomicBool) {
        let mut anchor = Instant::now();
        let mut tick: u64 = 0;
        while !shutdown.load(Ordering::Relaxed) {
            let deadline = anchor + frames_to_duration(tick + 1);
            self.receive_until(deadline);

            let now = Instant::now();
            if now > deadline + frames_to_duration(1) {
                self.late_ticks += 1;
            }
            if now > deadline + frames_to_duration(MAX_BEHIND_FRAMES) {
                // Far behind schedule: re-anchor rather than emitting a burst of catch-up frames.
                warn!("engine fell behind schedule, re-anchoring clock");
                anchor = now - frames_to_duration(tick + 1);
            }

            self.apply_commands();
            self.mix_and_send();
            tick += 1;
            if tick.is_multiple_of(HOUSEKEEPING_EVERY) {
                self.housekeeping();
            }
        }
        // Let the recorder finish the file.
        if let Some(r) = self.recording.take() {
            let _ = self.garbage.send(Box::new(r.tap));
        }
        info!("audio engine stopped");
    }

    /// Receives and dispatches datagrams until `deadline`.
    fn receive_until(&mut self, deadline: Instant) {
        loop {
            // Drain everything already queued by the OS.
            loop {
                match self.socket.recv_from(&mut self.recv_buf) {
                    Ok((len, from)) => self.handle_datagram(len, from),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    // Windows reports ICMP "port unreachable" of a previous send as ConnectionReset
                    // on the next recv. Harmless for UDP: the dead client will time out.
                    Err(e) if e.kind() == ErrorKind::ConnectionReset => {}
                    Err(e) => {
                        warn!("recv error: {e}");
                        break;
                    }
                }
            }
            let now = Instant::now();
            if now >= deadline {
                return;
            }
            std::thread::sleep((deadline - now).min(POLL_INTERVAL));
        }
    }

    fn handle_datagram(&mut self, len: usize, from: SocketAddr) {
        // `Packet` borrows the buffer: move it out of `self` so handlers can take `&mut self`.
        let buf = std::mem::take(&mut self.recv_buf);
        match Packet::decode(&buf[..len]) {
            Ok(packet) => self.handle_packet(packet, from),
            Err(e) => debug!(%from, "dropping invalid datagram: {e}"),
        }
        self.recv_buf = buf;
    }

    fn handle_packet(&mut self, packet: Packet<'_>, from: SocketAddr) {
        let arrival_us = self.started.elapsed().as_micros() as u64;
        match packet {
            Packet::Hello { flags, name } => self.on_hello(flags, name, from),
            Packet::Auth { nonce, mac } => self.on_auth(&nonce, &mac, from),
            Packet::Audio {
                token,
                seq,
                codec,
                payload,
            } => {
                if let Some(s) = self.session_by_token(token, from) {
                    if let Err(e) = s.on_audio(seq, codec, payload, arrival_us) {
                        debug!(client = s.id, "bad audio payload: {e}");
                    }
                }
            }
            Packet::Ping {
                token,
                client_time_us,
                last_rtt_us,
            } => {
                if let Some(s) = self.session_by_token(token, from) {
                    if last_rtt_us > 0 {
                        s.rtt_us = Some(last_rtt_us);
                    }
                    self.send_to(&Packet::Pong { client_time_us }, from);
                }
            }
            Packet::Bye { token } => {
                if let Some(pos) = self.sessions.iter().position(|s| s.token == token) {
                    let s = self.sessions.remove(pos);
                    info!(client = s.id, name = %s.name, "client left");
                }
            }
            // Server-to-client packets are ignored if received.
            Packet::Welcome { .. }
            | Packet::Reject { .. }
            | Packet::Pong { .. }
            | Packet::Challenge { .. } => {}
        }
    }

    /// Step 1 of the handshake: answer with the user's salt and a fresh nonce.
    fn on_hello(&mut self, flags: u8, name: &str, from: SocketAddr) {
        // Repeated Hello after a lost Welcome: the session already exists.
        if let Some(s) = self
            .sessions
            .iter()
            .find(|s| s.addr == from && s.name == name)
        {
            let welcome = welcome(s);
            self.send_to(&welcome, from);
            return;
        }
        // Unknown users get a challenge too (with a fake salt), so the reply does not
        // reveal whether a user name exists.
        let salt = self
            .users
            .get(name)
            .map_or_else(|| fake_salt(name), |(salt, _)| *salt);
        let nonce = crate::users::random_bytes::<NONCE_LEN>();
        self.pending
            .retain(|p| p.addr != from && p.since.elapsed() < PENDING_TIMEOUT);
        if self.pending.len() >= MAX_PENDING {
            self.pending.remove(0);
        }
        self.pending.push(Pending {
            addr: from,
            name: name.to_owned(),
            flags,
            nonce,
            since: Instant::now(),
        });
        self.send_to(&Packet::Challenge { salt, nonce }, from);
    }

    /// Step 2: check the HMAC, then create the session.
    fn on_auth(&mut self, nonce: &[u8; NONCE_LEN], mac: &[u8], from: SocketAddr) {
        let Some(pos) = self
            .pending
            .iter()
            .position(|p| p.addr == from && &p.nonce == nonce)
        else {
            return; // stale or forged: ignore (the client retries with a new Hello)
        };
        let p = self.pending.swap_remove(pos);
        let ok = self
            .users
            .get(&p.name)
            .is_some_and(|(_, key)| auth::verify_response(key, nonce, mac));
        if !ok {
            warn!(%from, user = %p.name, "rejecting client: bad credentials");
            self.reject(RejectReason::BadCredentials, from);
            return;
        }
        if self.sessions.len() >= self.cfg.max_clients {
            warn!(%from, "rejecting client: server full");
            self.reject(RejectReason::ServerFull, from);
            return;
        }
        // One session per user: a reconnect replaces the previous one.
        self.sessions.retain(|s| s.name != p.name);
        let id = self.allocate_id();
        let token = u32::from_le_bytes(crate::users::random_bytes::<4>());
        let session = ClientSession::new(
            id,
            token,
            from,
            &p.name,
            p.flags & FLAG_SELF_MONITOR != 0,
            &self.cfg,
        );
        info!(client = id, user = %p.name, %from, "client joined");
        let packet = welcome(&session);
        self.sessions.push(session);
        self.send_to(&packet, from);
    }

    fn reject(&mut self, reason: RejectReason, to: SocketAddr) {
        self.send_to(&Packet::Reject { reason }, to);
    }

    /// Finds a session by token and follows NAT rebinding (same token, new address).
    fn session_by_token(&mut self, token: u32, from: SocketAddr) -> Option<&mut ClientSession> {
        let s = self.sessions.iter_mut().find(|s| s.token == token)?;
        if s.addr != from {
            info!(client = s.id, old = %s.addr, new = %from, "client address changed (NAT rebinding)");
            s.addr = from;
        }
        s.last_seen = Instant::now();
        Some(s)
    }

    fn allocate_id(&mut self) -> u16 {
        loop {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1);
            if !self.sessions.iter().any(|s| s.id == id) {
                return id;
            }
        }
    }

    fn apply_commands(&mut self) {
        while let Some(cmd) = self.control.try_next() {
            match cmd {
                ControlCommand::SetMetronome(settings) => self.metronome.set_settings(settings),
                ControlCommand::SetMasterGain(g) if g.is_finite() => {
                    self.master_gain = g.clamp(0.0, 2.0)
                }
                ControlCommand::SetMasterGain(_) => {}
                ControlCommand::UpdateClient { id, update } => {
                    if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
                        s.apply(update);
                    }
                }
                ControlCommand::Kick { id } => self.sessions.retain(|s| s.id != id),
                ControlCommand::SetUsers(users) => {
                    self.sessions.retain(|s| {
                        let keep = users.contains_key(&s.name);
                        if !keep {
                            info!(client = s.id, user = %s.name, "user removed: disconnecting");
                        }
                        keep
                    });
                    let old = std::mem::replace(&mut self.users, users);
                    let _ = self.garbage.send(Box::new(old));
                }
                ControlCommand::LoadSequence(seq) => {
                    let old = std::mem::replace(&mut self.sequence.sequence, seq);
                    self.sequence.pos = 0;
                    self.sequence.playing = false;
                    if let Some(old) = old {
                        let _ = self.garbage.send(Box::new(old));
                    }
                }
                ControlCommand::SequenceTransport(t) => {
                    if let Some(seek) = t.seek_s.filter(|s| s.is_finite()) {
                        let len = self.sequence.sequence.as_ref().map_or(0, |s| s.len());
                        self.sequence.pos =
                            ((seek.max(0.0) * SAMPLE_RATE as f64) as usize).min(len);
                    }
                    if let Some(play) = t.play {
                        self.sequence.playing = play && self.sequence.sequence.is_some();
                    }
                }
                ControlCommand::SequenceMix(m) => {
                    let gain =
                        |g: Option<f32>| g.filter(|g| g.is_finite()).map(|g| g.clamp(0.0, 2.0));
                    if let Some(g) = gain(m.music_gain) {
                        self.sequence.music_gain = g;
                    }
                    if let Some(g) = gain(m.click_gain) {
                        self.sequence.click_gain = g;
                    }
                    if let Some(v) = m.music_muted {
                        self.sequence.music_muted = v;
                    }
                    if let Some(v) = m.click_muted {
                        self.sequence.click_muted = v;
                    }
                }
                ControlCommand::StartRecording { tap, file, stereo } => {
                    self.stop_recording();
                    self.recording = Some(Recording {
                        tap,
                        file,
                        stereo,
                        started: Instant::now(),
                        dropped: 0,
                    });
                }
                ControlCommand::StopRecording => self.stop_recording(),
                ControlCommand::RecordSources(u) => {
                    let r = &mut self.record_sources;
                    r.click = u.click.unwrap_or(r.click);
                    r.sequence = u.sequence.unwrap_or(r.sequence);
                    r.sequence_click = u.sequence_click.unwrap_or(r.sequence_click);
                }
            }
        }
    }

    fn stop_recording(&mut self) {
        if let Some(r) = self.recording.take() {
            // Dropping the producer tells the recorder thread to finish the file.
            let _ = self.garbage.send(Box::new(r.tap));
        }
    }

    /// One audio tick: pull, mix, encode, send (+ record tap).
    fn mix_and_send(&mut self) {
        let t0 = Instant::now();
        for s in &mut self.sessions {
            s.pull_frame();
        }

        // Clicks and sequence for this tick, rendered into preallocated buffers.
        self.metro_buf.fill(0.0);
        self.metronome.render_add(&mut self.metro_buf);
        self.click_peak = (self.click_peak * PEAK_DECAY).max(peak(&self.metro_buf));
        self.sequence
            .render(&mut self.seq_music_buf, &mut self.seq_click_buf);
        for ((m, &a), &b) in self
            .monitor_click_buf
            .iter_mut()
            .zip(&self.metro_buf)
            .zip(&self.seq_click_buf)
        {
            *m = a + b;
        }

        self.mixer.begin(
            self.sessions.iter().map(|s| (s.frame(), s.mix_gains())),
            &self.seq_music_buf,
            &self.monitor_click_buf,
        );
        self.master_peak =
            (self.master_peak * PEAK_DECAY).max(self.mixer.bus_peak() * self.master_gain);

        for s in &mut self.sessions {
            let mix = self.mixer.mix_for(
                s.frame(),
                s.mix_gains(),
                s.self_monitor,
                self.master_gain,
                s.stereo,
            );
            self.payload_buf.clear();
            // Stateless codecs: picking one per listener costs nothing.
            let codec = if s.stereo {
                Pcm16Stereo.encode(mix, &mut self.payload_buf);
                Pcm16Stereo.id()
            } else {
                Pcm16.encode(mix, &mut self.payload_buf);
                Pcm16.id()
            };
            let packet = Packet::Audio {
                token: s.token,
                seq: s.tx_seq,
                codec: codec as u8,
                payload: &self.payload_buf,
            };
            if packet.encode(&mut self.send_buf).is_ok() {
                // Errors are ignored on purpose: one unreachable client must not stall others.
                let _ = self.socket.send_to(&self.send_buf, s.addr);
            }
            s.tx_seq = s.tx_seq.wrapping_add(1);
        }

        // Sent after the live mixes so recording never delays them.
        if let Some(rec) = &mut self.recording {
            let src = self.record_sources;
            for ((r, &a), &b) in self
                .record_click_buf
                .iter_mut()
                .zip(&self.metro_buf)
                .zip(&self.seq_click_buf)
            {
                *r = if src.click { a } else { 0.0 } + if src.sequence_click { b } else { 0.0 };
            }
            let mix = self.mixer.record_mix(
                src.sequence,
                &self.record_click_buf,
                self.master_gain,
                rec.stereo,
            );
            match rec.tap.write_chunk_uninit(mix.len()) {
                Ok(chunk) => {
                    chunk.fill_from_iter(mix.iter().copied());
                }
                Err(_) => rec.dropped += mix.len() as u64,
            }
        }

        let elapsed = t0.elapsed().as_secs_f32() * 1e6;
        self.mix_time_us += (elapsed - self.mix_time_us) * 0.01;
    }

    fn housekeeping(&mut self) {
        let timeout = self.cfg.client_timeout;
        self.sessions.retain(|s| {
            let alive = s.last_seen.elapsed() < timeout;
            if !alive {
                info!(client = s.id, name = %s.name, "client timed out");
            }
            alive
        });
        // The recorder died (e.g. ffmpeg crashed): stop feeding it.
        if self
            .recording
            .as_ref()
            .is_some_and(|r| r.tap.is_abandoned())
        {
            warn!("recorder stopped unexpectedly");
            self.stop_recording();
        }

        if self.last_snapshot.elapsed() >= self.cfg.snapshot_interval {
            let published = self.control.try_publish(|| self.snapshot());
            if published {
                self.last_snapshot = Instant::now();
            }
        }
    }

    fn snapshot(&self) -> ServerSnapshot {
        let seq = &self.sequence;
        let src = self.record_sources;
        ServerSnapshot {
            uptime_s: self.started.elapsed().as_secs_f64(),
            sample_rate: SAMPLE_RATE,
            frame_size: FRAME_SIZE,
            frame_ms: FRAME_DURATION_MS,
            master_gain: self.master_gain,
            metronome: self.metronome.settings(),
            metronome_beat: self.metronome.current_beat(),
            mix_time_us: self.mix_time_us,
            master_level_dbfs: to_dbfs(self.master_peak),
            click_level_dbfs: to_dbfs(self.click_peak),
            late_ticks: self.late_ticks,
            sequence: seq.sequence.as_ref().map(|s| SequenceSnapshot {
                name: s.name.clone(),
                duration_s: s.duration_s(),
                position_s: seq.pos as f64 / SAMPLE_RATE as f64,
                playing: seq.playing,
                music_gain: seq.music_gain,
                music_muted: seq.music_muted,
                music_level_dbfs: to_dbfs(seq.music_peak),
                click_gain: seq.click_gain,
                click_muted: seq.click_muted,
                click_level_dbfs: to_dbfs(seq.click_peak),
            }),
            record: RecordSnapshot {
                active: self.recording.is_some(),
                file: self.recording.as_ref().map(|r| r.file.clone()),
                elapsed_s: self
                    .recording
                    .as_ref()
                    .map_or(0.0, |r| r.started.elapsed().as_secs_f64()),
                dropped_samples: self.recording.as_ref().map_or(0, |r| r.dropped),
                stereo: self.recording.as_ref().is_some_and(|r| r.stereo),
                include_click: src.click,
                include_sequence: src.sequence,
                include_sequence_click: src.sequence_click,
            },
            clients: self.sessions.iter().map(ClientSession::snapshot).collect(),
        }
    }

    fn send_to(&mut self, packet: &Packet<'_>, to: SocketAddr) {
        if packet.encode(&mut self.send_buf).is_ok() {
            let _ = self.socket.send_to(&self.send_buf, to);
        }
    }
}

fn welcome(s: &ClientSession) -> Packet<'static> {
    Packet::Welcome {
        token: s.token,
        client_id: s.id,
        sample_rate: SAMPLE_RATE,
        frame_size: FRAME_SIZE as u16,
    }
}

/// Deterministic per-name salt for unknown users (stable across Hellos, so retries
/// look identical to those of a real user). Not secret: it protects nothing.
fn fake_salt(name: &str) -> [u8; auth::SALT_LEN] {
    use std::hash::{Hash, Hasher};
    let mut out = [0u8; auth::SALT_LEN];
    for (i, chunk) in out.chunks_mut(8).enumerate() {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (name, i).hash(&mut h);
        chunk.copy_from_slice(&h.finish().to_le_bytes());
    }
    out
}
