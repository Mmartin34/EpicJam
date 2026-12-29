//! Real-time audio engine.
//!
//! A single dedicated OS thread (no async runtime, no locks on the hot path)
//! runs this loop, clocked by the server's monotonic clock:
//!
//! ```text
//! every 1.33 ms (one 64-sample frame):
//!   1. poll & dispatch datagrams until the tick deadline
//!   2. apply pending control commands (non-blocking)
//!   3. pull one frame per client from its jitter buffer
//!   4. render metronome + sequence + drum machine, build the bus, send each client its own
//!      mix (everybody but them, at the volumes they chose)
//!   5. build the recording mix (metered in the control room); if recording, push it to the
//!      recorder ring (wait-free)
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
    self, ControlCommand, ControlHandle, DrumSnapshot, DrumUpdate, EngineControl, MetronomeUpdate,
    RecentDiagnosis, RecordSnapshot, SequenceSnapshot, ServerSnapshot,
};
use crate::drumkits::KitId;
use crate::lanprobe::LanProbe;
use crate::mixer::{difference, Backing, Mixer, SourceGains, MUTED};
use crate::recorder::RecordTap;
use crate::sequence::SequencePlayer;
use crate::session::{ClientSession, PingFields, PEAK_DECAY};
use crate::users::AudioKeys;
use nmp_core::audio::{
    frames_for_ms, frames_to_duration, FRAME_DURATION_MS, FRAME_SIZE, SAMPLE_RATE,
};
use nmp_core::auth::{self, NONCE_LEN};
use nmp_core::diag::{LatencyReport, ServerDiag};
use nmp_core::drums::{DrumKit, DrumMachine};
use nmp_core::dsp::{peak, to_dbfs};
use nmp_core::hear::{self, Level, Source, MAX_MEMBERS};
use nmp_core::metronome::{Metronome, MetronomeSettings};
use nmp_core::protocol::{self, session_token, split_tag};
use nmp_core::protocol::{
    ClickInfo, Packet, RejectReason, SoundcheckInfo, VersionNotice, GAIN_UNCHANGED, MAX_NAME_LEN,
    MAX_PACKET_SIZE, SOUNDCHECK_CANCELLED, SOUNDCHECK_RUNNING,
};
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
/// coarser than a 1.33 ms frame. `thread::sleep` uses high-resolution timers.
const POLL_INTERVAL: Duration = Duration::from_micros(200);
/// Housekeeping (timeouts, snapshots) runs every N ticks (~27 ms).
const HOUSEKEEPING_EVERY: u64 = frames_for_ms(27);
/// If the loop falls this many frames behind (~21 ms, e.g. process suspended),
/// re-anchor the clock.
const MAX_BEHIND_FRAMES: u64 = frames_for_ms(21);
/// A tick that starts more than this many frames (2.67 ms) after its deadline is
/// counted late: by then the clients' jitter buffers may have run dry.
const LATE_TICK_FRAMES: u64 = frames_for_ms(3);
/// Housekeeping rounds between two `ClickInfo` to local-click clients (~210 ms): often
/// enough to follow tempo changes, negligible traffic (24 bytes).
const CLICK_INFO_EVERY: u64 = 8;
/// Each musician is told who plays, and how loud, every N housekeeping rounds (~110 ms):
/// often enough for meters. They take turns, so that a round never signs a packet for all.
const BAND_EVERY: u64 = 4;
/// The soundcheck results are repeated this many times (~1 s), in case one is lost.
const SOUNDCHECK_RESULT_ROUNDS: u8 = 5;
/// A handshake cookie (the `Challenge` nonce) is valid this long.
const COOKIE_LIFETIME_S: u32 = 10;
/// Failed audio logins tolerated per source IP and per minute before its `Auth`
/// packets are ignored (slows online password guessing).
const AUTH_FAILS_PER_MINUTE: u32 = 10;
/// Source IPs tracked for failed logins (fixed table, oldest entry recycled).
const FAIL_TABLE_LEN: usize = 128;
/// Accepted nonces remembered to refuse a replayed `Auth` within the cookie lifetime.
const USED_NONCES: usize = 64;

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
    crate::rt::mark_low_latency(&socket);
    let local_addr = socket.local_addr()?;
    let (control, engine_control) = control::channel();
    let shutdown = Arc::new(AtomicBool::new(false));

    let (garbage, trash) = mpsc::channel::<Garbage>();
    std::thread::Builder::new()
        .name("nmp-garbage".into())
        .spawn(move || for _ in trash {})?;
    let lan_probe = LanProbe::spawn(shutdown.clone())?;

    let engine = Engine::new(cfg, socket, engine_control, garbage, lan_probe);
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

/// Failed audio logins of one source IP in the current one-minute window.
#[derive(Clone, Copy)]
struct AuthFailures {
    ip: std::net::IpAddr,
    since: Instant,
    count: u32,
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
    drums: bool,
    sequence: bool,
    sequence_click: bool,
}

impl RecordSources {
    fn each(self) -> [(Source, bool); Source::COUNT] {
        [
            (Source::Drums, self.drums),
            (Source::Sequence, self.sequence),
            (Source::SequenceClick, self.sequence_click),
            (Source::Metronome, self.click),
        ]
    }
}

struct Engine {
    cfg: EngineConfig,
    socket: UdpSocket,
    control: EngineControl,
    garbage: Sender<Garbage>,
    users: Arc<AudioKeys>,
    auth_failures: Vec<AuthFailures>,
    used_nonces: [[u8; NONCE_LEN]; USED_NONCES],
    next_used_nonce: usize,
    sessions: Vec<ClientSession>,
    next_id: u16,
    mixer: Mixer,
    metronome: Metronome,
    /// Beats per bar of the metronome when nothing leads it (see `lead_bar`).
    own_bar: u8,
    sequence: SequencePlayer,
    drums: DrumMachine,
    drum_kit: KitId,
    recording: Option<Recording>,
    record_sources: RecordSources,
    /// Gain of each source in the recording.
    record_gains: SourceGains,
    master_gain: f32,
    /// Musicians muted for everyone, by name: leaving and coming back changes nothing.
    muted_names: Vec<String>,
    // Per-tick scratch buffers (preallocated).
    metro_buf: Vec<f32>,
    seq_music_buf: Vec<f32>,
    drums_buf: Vec<f32>,
    seq_click_buf: Vec<f32>,
    /// Frames left in the running soundcheck (0 = none).
    soundcheck_frames: u32,
    /// Housekeeping rounds left to repeat the soundcheck results.
    soundcheck_result_rounds: u8,
    /// Silent mix sent while a soundcheck measures (preallocated).
    silence: Vec<f32>,
    /// Metronome locked on the sequence's click track.
    metro_sync: bool,
    master_peak: f32,
    click_peak: f32,
    drums_peak: f32,
    started: Instant,
    recv_buf: Vec<u8>,
    send_buf: Vec<u8>,
    payload_buf: Vec<u8>,
    /// Encoded `ServerDiag` (preallocated).
    diag_buf: Vec<u8>,
    /// Encoded `hear::BandMember`s (preallocated).
    band_buf: Vec<u8>,
    mix_time_us: f32,
    late_ticks: u64,
    last_snapshot: Instant,
    housekeeping_count: u64,
    /// When the next tick consumes the jitter buffers (µs since `started`).
    next_tick_us: u64,
    /// Server first-hop RTT, measured off-thread for diagnoses.
    lan_probe: Arc<LanProbe>,
    /// Last diagnoses received (ring, fixed size, no allocation when one arrives),
    /// published so that the web side saves them even after their session ended.
    recent_diags: [Option<ReceivedDiag>; RECENT_DIAGS],
    diag_seq: u64,
}

/// Diagnoses kept by the engine until the web side saves them (it looks every second).
const RECENT_DIAGS: usize = 16;

#[derive(Debug, Clone, Copy)]
struct ReceivedDiag {
    seq: u64,
    client_id: u16,
    name: [u8; MAX_NAME_LEN],
    name_len: u8,
    report: LatencyReport,
    at: Instant,
}

impl Engine {
    fn new(
        cfg: EngineConfig,
        socket: UdpSocket,
        control: EngineControl,
        garbage: Sender<Garbage>,
        lan_probe: Arc<LanProbe>,
    ) -> Self {
        Self {
            users: cfg.users.clone(),
            cfg,
            socket,
            control,
            garbage,
            auth_failures: Vec::with_capacity(FAIL_TABLE_LEN),
            used_nonces: [[0; NONCE_LEN]; USED_NONCES],
            next_used_nonce: 0,
            sessions: Vec::new(),
            next_id: 1,
            mixer: Mixer::new(FRAME_SIZE),
            metronome: Metronome::new(SAMPLE_RATE, MetronomeSettings::default()),
            own_bar: MetronomeSettings::default().beats_per_bar,
            sequence: SequencePlayer::default(),
            drums: DrumMachine::new(unix_secs()),
            drum_kit: KitId::default(),
            recording: None,
            record_sources: RecordSources {
                click: false,
                drums: true,
                sequence: true,
                sequence_click: false,
            },
            record_gains: [1.0; Source::COUNT],
            master_gain: 1.0,
            muted_names: Vec::new(),
            metro_buf: vec![0.0; FRAME_SIZE],
            seq_music_buf: vec![0.0; 2 * FRAME_SIZE],
            drums_buf: vec![0.0; 2 * FRAME_SIZE],
            seq_click_buf: vec![0.0; FRAME_SIZE],
            soundcheck_frames: 0,
            soundcheck_result_rounds: 0,
            silence: vec![0.0; 2 * FRAME_SIZE],
            metro_sync: false,
            master_peak: 0.0,
            click_peak: 0.0,
            drums_peak: 0.0,
            started: Instant::now(),
            recv_buf: vec![0; 2048],
            send_buf: Vec::with_capacity(MAX_PACKET_SIZE),
            payload_buf: Vec::with_capacity(FRAME_SIZE * 4),
            diag_buf: Vec::with_capacity(ServerDiag::WIRE_LEN),
            band_buf: Vec::with_capacity(MAX_PACKET_SIZE),
            recent_diags: [None; RECENT_DIAGS],
            diag_seq: 0,
            mix_time_us: 0.0,
            late_ticks: 0,
            last_snapshot: Instant::now(),
            housekeeping_count: 0,
            next_tick_us: 0,
            lan_probe,
        }
    }

    fn run(mut self, shutdown: &AtomicBool) {
        if crate::rt::promote_current_thread() {
            info!("audio engine running with real-time priority");
        } else {
            warn!(
                "audio engine could not get real-time priority (Linux: raise the rtprio limit: \
                 `ulimits: rtprio` in docker-compose.yml, LimitRTPRIO in systemd, or \
                 `ulimit -r 80`); late ticks are more likely under load"
            );
        }
        let mut anchor = Instant::now();
        let mut tick: u64 = 0;
        while !shutdown.load(Ordering::Relaxed) {
            let deadline = anchor + frames_to_duration(tick + 1);
            self.next_tick_us = deadline.saturating_duration_since(self.started).as_micros() as u64;
            self.receive_until(deadline);

            let now = Instant::now();
            if now > deadline + frames_to_duration(LATE_TICK_FRAMES) {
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
        // Musicians learn the server is gone instead of waiting for silence.
        while !self.sessions.is_empty() {
            self.close_session(self.sessions.len() - 1, protocol::CLOSED_SERVER_STOPPED);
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
        let datagram = &buf[..len];
        if protocol::is_session_packet(datagram) {
            match split_tag(datagram).map(|(body, tag)| (Packet::decode(body), body, tag)) {
                Some((Ok(packet), body, tag)) => self.on_session_packet(packet, body, tag, from),
                Some((Err(e), ..)) => debug!(%from, "dropping invalid datagram: {e}"),
                None => debug!(%from, "dropping untagged datagram"),
            }
        } else if let Some(version) = VersionNotice::foreign_hello(datagram) {
            // A client of another version would otherwise wait for an answer that never
            // comes: tell it which server this is. Smaller than its Hello, from the
            // preallocated send buffer.
            debug!(%from, version, "Hello of another protocol version");
            VersionNotice::encode(nmp_core::VERSION, len, &mut self.send_buf);
            let _ = self.socket.send_to(&self.send_buf, from);
        } else {
            match Packet::decode(datagram) {
                Ok(Packet::Hello { flags, name }) => self.on_hello(flags, name, from),
                Ok(Packet::Auth {
                    flags,
                    name,
                    nonce,
                    mac,
                }) => self.on_auth(flags, name, &nonce, &mac, from),
                // Server-to-client packets are ignored if received.
                Ok(_) => {}
                Err(e) => debug!(%from, "dropping invalid datagram: {e}"),
            }
        }
        self.recv_buf = buf;
    }

    /// `Audio`, `Ping`, `Bye`, `DiagRequest`, `DiagResult` or `Hear` of an established session.
    /// The tag is checked before anything else, so the cleartext token alone can
    /// neither inject audio, follow a "NAT rebinding" to another address, nor end the
    /// session.
    fn on_session_packet(&mut self, packet: Packet<'_>, body: &[u8], tag: &[u8], from: SocketAddr) {
        let Some(token) = session_token(&packet) else {
            return;
        };
        let Some(pos) = self.sessions.iter().position(|s| s.token == token) else {
            return;
        };
        if !auth::verify_tag(self.sessions[pos].session_key(), body, tag) {
            debug!(%from, "dropping packet with a bad session tag");
            return;
        }
        let now = Instant::now();
        let arrival_us = now.saturating_duration_since(self.started).as_micros() as u64;
        let s = &mut self.sessions[pos];
        if s.addr != from {
            info!(client = s.id, old = %s.addr, new = %from, "client address changed (NAT rebinding)");
            s.addr = from;
        }
        s.last_seen = now;
        match packet {
            Packet::Audio {
                seq,
                codec,
                payload,
                ..
            } => {
                let tick_wait = self.next_tick_us.saturating_sub(arrival_us);
                let soundcheck = self.soundcheck_frames > 0;
                if let Err(e) = s.on_audio(seq, codec, payload, arrival_us, tick_wait, soundcheck) {
                    debug!(client = s.id, "bad audio payload: {e}");
                }
            }
            Packet::Ping {
                client_time_us,
                last_rtt_us,
                down_mode,
                flags,
                input_gains,
                gain_ack,
                instruments,
                ..
            } => {
                if last_rtt_us > 0 {
                    s.rtt_us = Some(last_rtt_us);
                }
                let ping = PingFields {
                    down_mode,
                    flags,
                    input_gains,
                    gain_ack,
                    instruments,
                };
                let up_mode = s.on_ping(ping, now).to_wire();
                let pong = Packet::Pong {
                    client_time_us,
                    server_time_us: arrival_us,
                    up_mode,
                };
                self.send_to(&pong, from);
            }
            Packet::DiagRequest { start: true, .. } => {
                s.diag_start(self.late_ticks);
                self.lan_probe.request(from.ip());
            }
            Packet::DiagRequest { start: false, .. } => {
                let diag =
                    s.server_diag(self.lan_probe.result(), self.mix_time_us, self.late_ticks);
                let mut report = std::mem::take(&mut self.diag_buf);
                report.clear();
                diag.encode(&mut report);
                self.send_to(&Packet::DiagReport { report: &report }, from);
                self.diag_buf = report;
            }
            Packet::DiagResult { report, .. } => match LatencyReport::decode(report) {
                Some(r) => {
                    s.set_report(r);
                    self.diag_seq += 1;
                    let mut name = [0; MAX_NAME_LEN];
                    let len = s.name.len().min(MAX_NAME_LEN);
                    name[..len].copy_from_slice(&s.name.as_bytes()[..len]);
                    self.recent_diags[(self.diag_seq as usize) % RECENT_DIAGS] =
                        Some(ReceivedDiag {
                            seq: self.diag_seq,
                            client_id: s.id,
                            name,
                            name_len: len as u8,
                            report: r,
                            at: now,
                        });
                }
                None => debug!(client = s.id, "ignoring malformed diagnosis report"),
            },
            Packet::Hear {
                seq,
                flags,
                sources,
                members,
                ..
            } => {
                // Answered at once the first time: the volumes a musician chose for the
                // others need their ids.
                if s.on_hear(seq, flags, sources, members) {
                    self.send_band(pos);
                }
            }
            Packet::Bye { .. } => {
                let s = self.sessions.remove(pos);
                info!(client = s.id, name = %s.name, "client left");
                let _ = self.garbage.send(Box::new(s));
            }
            _ => {}
        }
    }

    /// Step 1 of the handshake: answer with the user's salt and a stateless cookie as
    /// nonce. Nothing is stored, so spoofed Hellos cannot fill any table, and the
    /// reply is never larger than the (padded) Hello: no amplification.
    fn on_hello(&mut self, _flags: u8, name: &str, from: SocketAddr) {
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
            .map_or_else(|| fake_salt(&self.cfg.secret, name), |(salt, _)| *salt);
        let nonce = cookie(&self.cfg.secret, from, name, unix_secs());
        self.send_to(&Packet::Challenge { salt, nonce }, from);
    }

    /// Step 2: check the cookie and the HMAC, then create the session.
    fn on_auth(
        &mut self,
        flags: u8,
        name: &str,
        nonce: &[u8; NONCE_LEN],
        mac: &[u8],
        from: SocketAddr,
    ) {
        if !cookie_valid(&self.cfg.secret, from, name, nonce, unix_secs())
            || self.used_nonces.contains(nonce)
        {
            return; // stale, forged or replayed: ignore (the client retries with a Hello)
        }
        if self.too_many_failures(from) {
            debug!(%from, "ignoring Auth: too many failed logins");
            return;
        }
        let key = self.users.get(name).map(|(_, key)| *key);
        let ok = key.is_some_and(|key| auth::verify_response(&key, nonce, mac));
        if !ok {
            // One line per failure: easy to feed to fail2ban.
            warn!(%from, user = %name, "audio login failed: bad credentials");
            self.record_failure(from);
            self.reject(RejectReason::BadCredentials, from);
            return;
        }
        let key = key.expect("checked above");
        self.used_nonces[self.next_used_nonce] = *nonce;
        self.next_used_nonce = (self.next_used_nonce + 1) % USED_NONCES;
        if self.sessions.len() >= self.cfg.max_clients {
            warn!(%from, "rejecting client: server full");
            self.reject(RejectReason::ServerFull, from);
            return;
        }
        // One session per user: a reconnect replaces the previous one.
        while let Some(i) = self.sessions.iter().position(|s| s.name == name) {
            self.close_session(i, protocol::CLOSED_REPLACED);
        }
        let id = self.allocate_id();
        let token = u32::from_le_bytes(crate::users::random_bytes::<4>());
        let mut session = ClientSession::new(
            id,
            token,
            from,
            name,
            flags,
            auth::session_key(&key, nonce),
            &self.cfg,
        );
        session.muted_for_all = self.muted_names.iter().any(|n| n == name);
        info!(client = id, user = %name, %from, "client joined");
        let packet = welcome(&session);
        self.sessions.push(session);
        self.send_to(&packet, from);
        // Whoever muted them for themself must give their new id before they are heard.
        for i in 0..self.sessions.len() {
            if self.sessions[i].wants_band() {
                self.send_band(i);
            }
        }
    }

    fn reject(&mut self, reason: RejectReason, to: SocketAddr) {
        self.send_to(&Packet::Reject { reason }, to);
    }

    fn too_many_failures(&self, from: SocketAddr) -> bool {
        self.auth_failures.iter().any(|f| {
            f.ip == from.ip()
                && f.since.elapsed() < Duration::from_secs(60)
                && f.count >= AUTH_FAILS_PER_MINUTE
        })
    }

    fn record_failure(&mut self, from: SocketAddr) {
        let now = Instant::now();
        if let Some(f) = self.auth_failures.iter_mut().find(|f| f.ip == from.ip()) {
            if f.since.elapsed() >= Duration::from_secs(60) {
                (f.since, f.count) = (now, 0);
            }
            f.count += 1;
            return;
        }
        let entry = AuthFailures {
            ip: from.ip(),
            since: now,
            count: 1,
        };
        if self.auth_failures.len() < FAIL_TABLE_LEN {
            self.auth_failures.push(entry);
        } else if let Some(oldest) = self.auth_failures.iter_mut().min_by_key(|f| f.since) {
            *oldest = entry;
        }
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
                ControlCommand::SetMetronome(update) => self.update_metronome(update),
                ControlCommand::SetMetronomeSync(on) => {
                    self.metro_sync = on;
                    self.apply_sync_tempo();
                }
                ControlCommand::SetDrums { update, kit } => self.update_drums(update, kit),
                ControlCommand::MuteForAll { id, muted } => self.mute_for_all(id, muted),
                ControlCommand::Soundcheck(true) => self.start_soundcheck(),
                ControlCommand::Soundcheck(false) => self.cancel_soundcheck(),
                ControlCommand::SetMasterGain(g) if g.is_finite() => {
                    self.master_gain = g.clamp(0.0, hear::MAX_GAIN)
                }
                ControlCommand::SetMasterGain(_) => {}
                ControlCommand::UpdateClient { id, update } => {
                    if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
                        s.apply(update);
                    }
                }
                ControlCommand::Kick { id } => {
                    if let Some(i) = self.sessions.iter().position(|s| s.id == id) {
                        info!(client = id, user = %self.sessions[i].name, "client kicked");
                        self.close_session(i, protocol::CLOSED_KICKED);
                    }
                }
                ControlCommand::SetUsers(users) => {
                    while let Some(i) = self
                        .sessions
                        .iter()
                        .position(|s| !users.contains_key(&s.name))
                    {
                        let s = &self.sessions[i];
                        info!(client = s.id, user = %s.name, "user removed or blocked: disconnecting");
                        self.close_session(i, protocol::CLOSED_ACCOUNT);
                    }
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
                    self.apply_sync_tempo();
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
                    self.set_record_gain(Source::Sequence, m.music_gain);
                    self.set_record_gain(Source::SequenceClick, m.click_gain);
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
                    r.drums = u.drums.unwrap_or(r.drums);
                    r.sequence = u.sequence.unwrap_or(r.sequence);
                    r.sequence_click = u.sequence_click.unwrap_or(r.sequence_click);
                }
            }
        }
    }

    fn set_record_gain(&mut self, source: Source, gain: Option<f32>) {
        if let Some(g) = gain.filter(|g| g.is_finite()) {
            self.record_gains[source as usize] = g.clamp(0.0, hear::MAX_GAIN);
        }
    }

    fn mute_for_all(&mut self, id: u16, muted: bool) {
        let Some(i) = self.sessions.iter().position(|s| s.id == id) else {
            return;
        };
        let s = &mut self.sessions[i];
        s.muted_for_all = muted;
        info!(client = id, user = %s.name, muted, "muted for everyone");
        self.muted_names.retain(|n| *n != s.name);
        if muted {
            self.muted_names.push(s.name.clone());
        }
        // They must know at once why nobody answers them.
        self.send_band(i);
    }

    fn update_metronome(&mut self, u: MetronomeUpdate) {
        let mut settings = self.metronome.settings();
        settings.enabled = u.enabled.unwrap_or(settings.enabled);
        settings.bpm = u.bpm.unwrap_or(settings.bpm);
        settings.beats_per_bar = u.beats_per_bar.unwrap_or(self.own_bar);
        settings.volume = u.volume.unwrap_or(settings.volume);
        settings = settings.sanitized();
        // While the drums play, the bar shown is theirs.
        if !self.drums.playing() {
            self.own_bar = settings.beats_per_bar;
        }
        settings.beats_per_bar = self.lead_bar();
        // Its volume is the recording's: each musician has their own.
        if u.volume.is_some() {
            self.record_gains[Source::Metronome as usize] =
                settings.volume / MetronomeSettings::DEFAULT_VOLUME;
        }
        settings.volume = MetronomeSettings::DEFAULT_VOLUME;
        self.metronome.set_settings(settings);
        self.apply_sync_tempo();
    }

    fn update_drums(&mut self, u: DrumUpdate, kit: Option<(KitId, &'static DrumKit)>) {
        // Play comes with the kit shown, for the first time only: a kit chosen meanwhile stays.
        if let Some((id, kit)) = kit.filter(|_| u.kit.is_some() || !self.drums.has_kit()) {
            self.drum_kit = id;
            self.drums.set_kit(kit);
        }
        let mut s = self.drums.settings();
        let before = (s.style, s.meter);
        s.style = u.style.unwrap_or(s.style);
        s.meter = u.meter.unwrap_or(s.meter);
        // The meter stays with a new style that has it, else it is back to 4/4.
        s = s.sanitized();
        if (s.style, s.meter) != before {
            // The number of a groove means nothing in another style or meter.
            s.groove = 0;
        }
        s.groove = u.groove.unwrap_or(s.groove);
        s.part = u.part.unwrap_or(s.part);
        s.fill_every = u.fill_every.unwrap_or(s.fill_every);
        self.drums.set_settings(s);
        self.set_record_gain(Source::Drums, u.gain);
        if let Some(play) = u.play {
            self.drums.set_playing(play);
        }
        self.follow_bar();
    }

    /// Beats per bar of what gives the metronome its beats: the sequence it is locked on,
    /// else the drums, else itself. Same bar, so that its accent falls on theirs.
    fn lead_bar(&self) -> u8 {
        let synced = self.metro_sync && self.sequence.playing;
        if let Some(t) = synced.then(|| self.sequence_tempo()).flatten() {
            t.beats_per_bar
        } else if self.drums.playing() {
            self.drums.meter().beats()
        } else {
            self.own_bar
        }
    }

    /// Called at each tick: a new meter of the drums only starts with the next bar, and the
    /// metronome gets its own bar back once nothing leads it.
    fn follow_bar(&mut self) {
        let mut settings = self.metronome.settings();
        let beats = self.lead_bar();
        if settings.beats_per_bar != beats {
            settings.beats_per_bar = beats;
            self.metronome.set_settings(settings);
        }
    }

    fn stop_recording(&mut self) {
        if let Some(r) = self.recording.take() {
            // Dropping the producer tells the recorder thread to finish the file.
            let _ = self.garbage.send(Box::new(r.tap));
        }
    }

    /// With the sync on, the metronome takes the tempo and bar length detected in
    /// the sequence's click track (it keeps them after the sequence stops).
    fn apply_sync_tempo(&mut self) {
        let Some(t) = self.metro_sync.then(|| self.sequence_tempo()).flatten() else {
            return;
        };
        let (bpm, beats_per_bar) = (t.bpm, t.beats_per_bar);
        self.own_bar = beats_per_bar;
        let mut settings = self.metronome.settings();
        settings.bpm = bpm;
        settings.beats_per_bar = self.lead_bar();
        self.metronome.set_settings(settings);
    }

    fn sequence_tempo(&self) -> Option<&nmp_core::tempo::TempoMap> {
        self.sequence.sequence.as_ref()?.tempo.as_ref()
    }

    /// Renders this tick's metronome: locked on the sequence's clicks while it plays
    /// with the sync on (a beat starts exactly on each sequence click), else on the drum
    /// machine while it plays (`drum_beat`: the beat it starts in this tick), else on the
    /// metronome's own grid.
    fn render_metronome(&mut self, drum_beat: Option<(usize, u8)>) {
        let follow = self.metro_sync && self.sequence.playing;
        let next = follow.then(|| self.sequence_tempo()).flatten().map(|t| {
            let pos = self.sequence.pos;
            t.next_beat(pos)
                .filter(|b| (b.at as usize) < pos + FRAME_SIZE)
                .map(|b| (b.at as usize - pos, b.in_bar))
        });
        let next = next.or_else(|| self.drums.playing().then_some(drum_beat));
        match next {
            Some(beat) => self.metronome.render_follow(&mut self.metro_buf, beat),
            None => self.metronome.render_add(&mut self.metro_buf),
        }
    }

    /// One audio tick: pull, mix, encode, send (+ record tap).
    fn mix_and_send(&mut self) {
        let t0 = Instant::now();
        let measuring = self.soundcheck_frames > 0;
        let tick_us = self.next_tick_us;
        for s in &mut self.sessions {
            s.pull_frame(tick_us);
            if measuring {
                s.measure_soundcheck();
            }
        }

        // Drums, clicks and sequence for this tick, rendered into preallocated buffers.
        self.drums_buf.fill(0.0);
        let bpm = self.metronome.settings().bpm;
        let drum_beat = self.drums.render_add(&mut self.drums_buf, bpm);
        self.follow_bar();
        self.drums_peak = (self.drums_peak * PEAK_DECAY).max(peak(&self.drums_buf));
        self.metro_buf.fill(0.0);
        self.render_metronome(drum_beat);
        self.click_peak = (self.click_peak * PEAK_DECAY).max(peak(&self.metro_buf));
        self.sequence
            .render(&mut self.seq_music_buf, &mut self.seq_click_buf);
        let backing = Backing {
            drums: &self.drums_buf,
            sequence: &self.seq_music_buf,
            sequence_click: &self.seq_click_buf,
            metronome: &self.metro_buf,
        };

        self.mixer
            .begin(self.sessions.iter().map(|s| (s.frame(), s.plain_gains())));
        for i in 0..self.sessions.len() {
            let s = &self.sessions[i];
            let me = (s.frame(), difference(MUTED, s.plain_gains()));
            let others = s.hear().iter().filter_map(|h| {
                let other = self
                    .sessions
                    .iter()
                    .find(|o| o.id == h.id && o.id != s.id)?;
                // The mono fold-down of a track placed on one side would lose half of it.
                let level = |t: Level| Level {
                    pan: if s.stereo { t.pan } else { 0.0 },
                    ..t
                };
                let tracks = h.tracks.map(level);
                let change = difference(other.gains_at(tracks), other.plain_gains());
                Some((other.frame(), change))
            });
            let mix = self.mixer.mix_for(
                (!s.self_monitor).then_some(me).into_iter().chain(others),
                &backing,
                &s.source_gains(),
                s.stereo,
            );
            let s = &mut self.sessions[i];
            // Soundcheck: everyone plays at once for the measure; nobody hears it.
            let mix = if measuring {
                &self.silence[..mix.len()]
            } else {
                mix
            };
            self.payload_buf.clear();
            let channels = if s.stereo { 2 } else { 1 };
            let codec = s.encode_mix(mix, channels, &mut self.payload_buf);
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

        // Made after the live mixes are sent, so it never delays them. Also while nothing is
        // recorded: its faders are set beforehand, watching the master's meter.
        let mut gains = self.record_gains;
        for (source, on) in self.record_sources.each() {
            if !on {
                gains[source as usize] = 0.0;
            }
        }
        let (mix, level) = self.mixer.record_mix(
            self.sessions.iter().map(|s| (s.frame(), s.record_gains())),
            &backing,
            &gains,
            self.master_gain,
            self.recording.as_ref().is_none_or(|r| r.stereo),
        );
        self.master_peak = (self.master_peak * PEAK_DECAY).max(level);
        if let Some(rec) = &mut self.recording {
            match rec.tap.write_chunk_uninit(mix.len()) {
                Ok(chunk) => {
                    chunk.fill_from_iter(mix.iter().copied());
                }
                Err(_) => rec.dropped += mix.len() as u64,
            }
        }

        let elapsed = t0.elapsed().as_secs_f32() * 1e6;
        self.mix_time_us += (elapsed - self.mix_time_us) * 0.01;
        if measuring {
            self.soundcheck_frames -= 1;
            if self.soundcheck_frames == 0 {
                self.finish_soundcheck();
            }
        }
    }

    fn start_soundcheck(&mut self) {
        for s in &mut self.sessions {
            s.start_soundcheck();
        }
        self.soundcheck_frames =
            (self.cfg.soundcheck.as_secs_f64() * SAMPLE_RATE as f64 / FRAME_SIZE as f64) as u32;
        info!("soundcheck started");
        self.send_soundcheck_status(SOUNDCHECK_RUNNING);
    }

    /// Computes every track's new input gain and sends it with the results. The results
    /// are repeated a few times (UDP); the gains until acknowledged.
    fn finish_soundcheck(&mut self) {
        for i in 0..self.sessions.len() {
            let info = self.sessions[i].finish_soundcheck();
            self.send_sealed_to(i, &Packet::Soundcheck(info));
            self.send_pending_gain(i);
        }
        self.soundcheck_result_rounds = SOUNDCHECK_RESULT_ROUNDS;
        info!("soundcheck finished");
    }

    fn cancel_soundcheck(&mut self) {
        if self.soundcheck_frames > 0 {
            self.soundcheck_frames = 0;
            info!("soundcheck cancelled");
            self.send_soundcheck_status(SOUNDCHECK_CANCELLED);
        }
    }

    fn send_soundcheck_status(&mut self, phase: u8) {
        let info = SoundcheckInfo {
            phase,
            remaining_s: self.soundcheck_remaining_s(),
            change: [GAIN_UNCHANGED; 2],
            warnings: [0; 2],
        };
        for i in 0..self.sessions.len() {
            self.send_sealed_to(i, &Packet::Soundcheck(info));
        }
    }

    fn soundcheck_remaining_s(&self) -> u8 {
        (frames_to_duration(self.soundcheck_frames as u64)
            .as_secs_f32()
            .ceil())
        .min(255.0) as u8
    }

    /// The input gain change of session `i`, if one waits for its acknowledgement.
    fn send_pending_gain(&mut self, i: usize) {
        if let Some(p) = self.sessions[i].pending_gain() {
            self.send_sealed_to(i, &p);
        }
    }

    /// Server -> client packet carrying the session tag (it changes what the client
    /// sends: a spoofed one must be rejected).
    fn send_sealed_to(&mut self, i: usize, packet: &Packet<'_>) {
        let s = &self.sessions[i];
        if packet.encode(&mut self.send_buf).is_ok()
            && protocol::seal(&mut self.send_buf, s.session_key()).is_ok()
        {
            let _ = self.socket.send_to(&self.send_buf, s.addr);
        }
    }

    /// Tells session `i` who plays with them, and how loud (`Packet::Band`).
    fn send_band(&mut self, i: usize) {
        let me = &self.sessions[i];
        let mut members = std::mem::take(&mut self.band_buf);
        members.clear();
        let others = self.sessions.iter().filter(|s| s.id != me.id);
        for s in others.take(MAX_MEMBERS) {
            s.band_member().encode(&mut members);
        }
        let flags = [
            (me.muted_for_all, hear::BAND_YOU_ARE_MUTED),
            (self.drums.playing(), hear::BAND_DRUMS_PLAYING),
            (self.sequence.sequence.is_some(), hear::BAND_SEQUENCE_LOADED),
            (self.metronome.settings().enabled, hear::BAND_METRONOME_ON),
        ];
        let band = Packet::Band {
            flags: flags.iter().filter(|f| f.0).fold(0, |all, f| all | f.1),
            // In the order of `Source`.
            sources: [
                self.drums_peak,
                self.sequence.music_peak,
                self.sequence.click_peak,
                self.click_peak,
            ]
            .map(|peak| hear::level_to_wire(to_dbfs(peak))),
            members: &members,
        };
        self.send_sealed_to(i, &band);
        self.band_buf = members;
    }

    /// Ends session `i`: tells the client why (sealed, sent twice since UDP may lose
    /// one), then hands the session's buffers to the garbage thread so they are never
    /// freed on the audio thread.
    fn close_session(&mut self, i: usize, reason: u8) {
        for _ in 0..2 {
            self.send_sealed_to(i, &Packet::Closed { reason });
        }
        let s = self.sessions.remove(i);
        let _ = self.garbage.send(Box::new(s));
    }

    fn housekeeping(&mut self) {
        self.housekeeping_count += 1;
        let turn = (self.housekeeping_count % BAND_EVERY) as usize;
        for i in (turn..self.sessions.len()).step_by(BAND_EVERY as usize) {
            if self.sessions[i].wants_band() {
                self.send_band(i);
            }
        }
        if self.housekeeping_count.is_multiple_of(CLICK_INFO_EVERY) {
            self.send_click_info();
            // Resent until acknowledged in the client's pings (UDP may lose them).
            for i in 0..self.sessions.len() {
                self.send_pending_gain(i);
            }
            if self.soundcheck_frames > 0 {
                self.send_soundcheck_status(SOUNDCHECK_RUNNING);
            } else if self.soundcheck_result_rounds > 0 {
                self.soundcheck_result_rounds -= 1;
                for i in 0..self.sessions.len() {
                    if let Some(info) = self.sessions[i].soundcheck {
                        self.send_sealed_to(i, &Packet::Soundcheck(info));
                    }
                }
            }
        }
        let timeout = self.cfg.client_timeout;
        while let Some(i) = self
            .sessions
            .iter()
            .position(|s| s.last_seen.elapsed() >= timeout)
        {
            info!(client = self.sessions[i].id, name = %self.sessions[i].name, "client timed out");
            self.close_session(i, protocol::CLOSED_TIMEOUT);
        }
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

    /// Tells the clients playing a local click where the next beat is, on the server
    /// clock. Called right after a tick: `next_tick_us` is that tick's time, whose
    /// frame was just rendered.
    fn send_click_info(&mut self) {
        if !self.sessions.iter().any(|s| s.local_click) {
            return;
        }
        let st = self.metronome.settings();
        let following = self.metro_sync && self.sequence.playing;
        let next = following
            .then(|| self.sequence_tempo())
            .flatten()
            .and_then(|t| t.next_beat(self.sequence.pos))
            .map(|b| ((b.at as usize - self.sequence.pos) as f64, b.in_bar))
            .or_else(|| self.drums.playing().then(|| self.drums.next_beat(st.bpm)))
            .unwrap_or_else(|| self.metronome.next_beat());
        let sample_us = 1e6 / SAMPLE_RATE as f64;
        let beat_server_us = self.next_tick_us as f64 + (FRAME_SIZE as f64 + next.0) * sample_us;
        let mut info = ClickInfo {
            enabled: st.enabled,
            beat_server_us: beat_server_us as u64,
            period_ns: (60e9 / st.bpm as f64) as u32,
            beat_in_bar: next.1,
            beats_per_bar: st.beats_per_bar,
            volume: (st.volume.clamp(0.0, 1.0) * 255.0).round() as u8,
            server_wait_us: 0,
        };
        for i in 0..self.sessions.len() {
            let s = &self.sessions[i];
            if !s.local_click {
                continue;
            }
            info.server_wait_us = s.server_wait_us();
            let addr = s.addr;
            self.send_to(&Packet::ClickInfo(info), addr);
        }
    }

    fn snapshot(&self) -> ServerSnapshot {
        let seq = &self.sequence;
        let src = self.record_sources;
        ServerSnapshot {
            version: nmp_core::VERSION,
            uptime_s: self.started.elapsed().as_secs_f64(),
            sample_rate: SAMPLE_RATE,
            frame_size: FRAME_SIZE,
            frame_ms: FRAME_DURATION_MS,
            master_gain: self.master_gain,
            soundcheck_s: (self.soundcheck_frames > 0).then(|| self.soundcheck_remaining_s()),
            metronome: MetronomeSettings {
                volume: self.record_gains[Source::Metronome as usize]
                    * MetronomeSettings::DEFAULT_VOLUME,
                ..self.metronome.settings()
            },
            metronome_beat: self.metronome.current_beat(),
            metronome_sync: self.metro_sync,
            mix_time_us: self.mix_time_us,
            master_level_dbfs: to_dbfs(self.master_peak),
            click_level_dbfs: to_dbfs(self.click_peak),
            late_ticks: self.late_ticks,
            drums: DrumSnapshot {
                playing: self.drums.playing(),
                kit: self.drum_kit,
                settings: self.drums.settings(),
                gain: self.record_gains[Source::Drums as usize],
                bar: self.drums.bar(),
                playing_meter: self.drums.meter(),
                playing_groove: self.drums.groove(),
                chorus: self.drums.in_chorus(),
                filling: self.drums.playing() && self.drums.filling(),
                level_dbfs: to_dbfs(self.drums_peak),
            },
            sequence: seq.sequence.as_ref().map(|s| SequenceSnapshot {
                name: s.name.clone(),
                duration_s: s.duration_s(),
                position_s: seq.pos as f64 / SAMPLE_RATE as f64,
                playing: seq.playing,
                music_gain: self.record_gains[Source::Sequence as usize],
                music_level_dbfs: to_dbfs(seq.music_peak),
                click_gain: self.record_gains[Source::SequenceClick as usize],
                click_level_dbfs: to_dbfs(seq.click_peak),
                bpm: s.tempo.as_ref().map(|t| t.bpm),
                beats_per_bar: s.tempo.as_ref().map(|t| t.beats_per_bar),
                meter_detected: s.tempo.as_ref().is_some_and(|t| t.meter_detected),
                tempo_analyzed: s.tempo_analyzed,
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
                include_drums: src.drums,
                include_sequence: src.sequence,
                include_sequence_click: src.sequence_click,
            },
            clients: self.sessions.iter().map(ClientSession::snapshot).collect(),
            recent_diagnoses: self
                .recent_diags
                .iter()
                .flatten()
                .map(|d| RecentDiagnosis {
                    seq: d.seq,
                    client_id: d.client_id,
                    user: String::from_utf8_lossy(&d.name[..d.name_len as usize]).into_owned(),
                    report: d.report,
                    age_s: d.at.elapsed().as_secs_f64(),
                })
                .collect(),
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

/// Stable per-name decoy salt for unknown users, keyed by the server secret so it
/// cannot be computed offline (which would reveal which user names are real).
fn fake_salt(secret: &auth::Key, name: &str) -> [u8; auth::SALT_LEN] {
    let h = auth::keyed_hash(secret, &[b"decoy-salt", name.as_bytes()]);
    h[..auth::SALT_LEN].try_into().expect("32 >= 16")
}

fn unix_secs() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32)
}

/// Bytes identifying a client address (IP + port), without allocating.
fn addr_bytes(addr: SocketAddr) -> ([u8; 18], usize) {
    let mut out = [0u8; 18];
    let n = match addr.ip() {
        std::net::IpAddr::V4(ip) => {
            out[..4].copy_from_slice(&ip.octets());
            4
        }
        std::net::IpAddr::V6(ip) => {
            out[..16].copy_from_slice(&ip.octets());
            16
        }
    };
    out[n..n + 2].copy_from_slice(&addr.port().to_le_bytes());
    (out, n + 2)
}

/// Stateless handshake cookie: `time (4 bytes) || HMAC(secret, addr, name, time)[..12]`.
/// Only the server can mint it, and it binds the answer to this address and user.
fn cookie(secret: &auth::Key, addr: SocketAddr, name: &str, now: u32) -> [u8; NONCE_LEN] {
    let (a, n) = addr_bytes(addr);
    let t = now.to_le_bytes();
    let h = auth::keyed_hash(secret, &[b"cookie", &a[..n], name.as_bytes(), &t]);
    let mut out = [0u8; NONCE_LEN];
    out[..4].copy_from_slice(&t);
    out[4..].copy_from_slice(&h[..NONCE_LEN - 4]);
    out
}

fn cookie_valid(
    secret: &auth::Key,
    addr: SocketAddr,
    name: &str,
    nonce: &[u8; NONCE_LEN],
    now: u32,
) -> bool {
    let t = u32::from_le_bytes(nonce[..4].try_into().expect("4 bytes"));
    let fresh = now.wrapping_sub(t) <= COOKIE_LIFETIME_S;
    // Recomputed and compared in constant time (keys_equal on the full 16 bytes).
    let expected = cookie(secret, addr, name, t);
    let mut a = [0u8; 32];
    let mut b = [0u8; 32];
    a[..NONCE_LEN].copy_from_slice(&expected);
    b[..NONCE_LEN].copy_from_slice(nonce);
    fresh && auth::keys_equal(&a, &b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_bind_address_name_and_time() {
        let secret = [1u8; 32];
        let a: SocketAddr = "1.2.3.4:5000".parse().unwrap();
        let b: SocketAddr = "1.2.3.4:5001".parse().unwrap();
        let c = cookie(&secret, a, "alice", 1000);
        assert!(cookie_valid(&secret, a, "alice", &c, 1005));
        assert!(
            !cookie_valid(&secret, a, "alice", &c, 1000 + COOKIE_LIFETIME_S + 1),
            "expired"
        );
        assert!(
            !cookie_valid(&secret, b, "alice", &c, 1005),
            "other address"
        );
        assert!(!cookie_valid(&secret, a, "bob", &c, 1005), "other user");
        assert!(
            !cookie_valid(&[2u8; 32], a, "alice", &c, 1005),
            "other secret"
        );
        assert_ne!(fake_salt(&secret, "x"), fake_salt(&[2u8; 32], "x"));
    }
}
