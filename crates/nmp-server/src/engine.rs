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
//!   4. build the bus + metronome, send each client its N-1 mix
//!   5. periodically: expire silent clients, publish a snapshot for the web UI
//! ```
//!
//! The server clock is the session's master clock. Each client's sound card runs
//! at its own slightly different rate; the per-client jitter buffers absorb that
//! drift (see `nmp_core::jitter`).

use crate::config::EngineConfig;
use crate::control::{self, ControlCommand, ControlHandle, EngineControl, ServerSnapshot};
use crate::mixer::Mixer;
use crate::session::ClientSession;
use nmp_core::audio::{frames_to_duration, FRAME_DURATION_MS, FRAME_SIZE, SAMPLE_RATE};
use nmp_core::codec::{AudioEncoder, Pcm16};
use nmp_core::metronome::{Metronome, MetronomeSettings};
use nmp_core::protocol::{Packet, RejectReason, FLAG_SELF_MONITOR, MAX_PACKET_SIZE};
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, ErrorKind};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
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
    let engine = Engine::new(cfg, socket, engine_control);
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

struct Engine {
    cfg: EngineConfig,
    socket: UdpSocket,
    control: EngineControl,
    sessions: Vec<ClientSession>,
    next_id: u16,
    mixer: Mixer,
    metronome: Metronome,
    encoder: Pcm16,
    master_gain: f32,
    started: Instant,
    recv_buf: Vec<u8>,
    send_buf: Vec<u8>,
    payload_buf: Vec<u8>,
    mix_time_us: f32,
    late_ticks: u64,
    last_snapshot: Instant,
    random: RandomState,
}

impl Engine {
    fn new(cfg: EngineConfig, socket: UdpSocket, control: EngineControl) -> Self {
        Self {
            cfg,
            socket,
            control,
            sessions: Vec::new(),
            next_id: 1,
            mixer: Mixer::new(FRAME_SIZE),
            metronome: Metronome::new(SAMPLE_RATE, MetronomeSettings::default()),
            encoder: Pcm16,
            master_gain: 1.0,
            started: Instant::now(),
            recv_buf: vec![0; 2048],
            send_buf: Vec::with_capacity(MAX_PACKET_SIZE),
            payload_buf: Vec::with_capacity(FRAME_SIZE * 2),
            mix_time_us: 0.0,
            late_ticks: 0,
            last_snapshot: Instant::now(),
            random: RandomState::new(),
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
            Packet::Welcome { .. } | Packet::Reject { .. } | Packet::Pong { .. } => {}
        }
    }

    fn on_hello(&mut self, flags: u8, name: &str, from: SocketAddr) {
        // Repeated Hello (lost Welcome): answer with the existing session.
        let welcome = if let Some(s) = self.sessions.iter().find(|s| s.addr == from) {
            Packet::Welcome {
                token: s.token,
                client_id: s.id,
                sample_rate: SAMPLE_RATE,
                frame_size: FRAME_SIZE as u16,
            }
        } else if self.sessions.len() >= self.cfg.max_clients {
            warn!(%from, "rejecting client: server full");
            self.send_to(
                &Packet::Reject {
                    reason: RejectReason::ServerFull,
                },
                from,
            );
            return;
        } else {
            let id = self.allocate_id();
            let token = self.random_token();
            let session = ClientSession::new(
                id,
                token,
                from,
                name,
                flags & FLAG_SELF_MONITOR != 0,
                self.cfg.jitter_target,
                self.cfg.jitter_capacity,
            );
            info!(client = id, %name, %from, "client joined");
            self.sessions.push(session);
            Packet::Welcome {
                token,
                client_id: id,
                sample_rate: SAMPLE_RATE,
                frame_size: FRAME_SIZE as u16,
            }
        };
        self.send_to(&welcome, from);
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

    /// Unpredictable 32-bit session token (std's SipHash keys are randomly seeded).
    fn random_token(&self) -> u32 {
        let mut h = self.random.build_hasher();
        h.write_u128(self.started.elapsed().as_nanos());
        h.write_u16(self.next_id);
        h.finish() as u32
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
            }
        }
    }

    /// One audio tick: pull, mix, encode, send.
    fn mix_and_send(&mut self) {
        let t0 = Instant::now();
        for s in &mut self.sessions {
            s.pull_frame();
        }
        self.mixer.begin(
            self.sessions
                .iter()
                .map(|s| (s.frame(), s.effective_gain())),
            &mut self.metronome,
        );
        for s in &mut self.sessions {
            let mix = self.mixer.mix_for(
                s.frame(),
                s.effective_gain(),
                s.self_monitor,
                self.master_gain,
            );
            self.payload_buf.clear();
            self.encoder.encode(mix, &mut self.payload_buf);
            let packet = Packet::Audio {
                token: s.token,
                seq: s.tx_seq,
                codec: self.encoder.id() as u8,
                payload: &self.payload_buf,
            };
            if packet.encode(&mut self.send_buf).is_ok() {
                // Errors are ignored on purpose: one unreachable client must not stall others.
                let _ = self.socket.send_to(&self.send_buf, s.addr);
            }
            s.tx_seq = s.tx_seq.wrapping_add(1);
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

        if self.last_snapshot.elapsed() >= self.cfg.snapshot_interval {
            let published = self.control.try_publish(|| ServerSnapshot {
                uptime_s: self.started.elapsed().as_secs_f64(),
                sample_rate: SAMPLE_RATE,
                frame_size: FRAME_SIZE,
                frame_ms: FRAME_DURATION_MS,
                master_gain: self.master_gain,
                metronome: self.metronome.settings(),
                metronome_beat: self.metronome.current_beat(),
                mix_time_us: self.mix_time_us,
                late_ticks: self.late_ticks,
                clients: self.sessions.iter().map(ClientSession::snapshot).collect(),
            });
            if published {
                self.last_snapshot = Instant::now();
            }
        }
    }

    fn send_to(&mut self, packet: &Packet<'_>, to: SocketAddr) {
        if packet.encode(&mut self.send_buf).is_ok() {
            let _ = self.socket.send_to(&self.send_buf, to);
        }
    }
}
