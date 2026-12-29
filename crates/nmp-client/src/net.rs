//! Client networking: handshake, audio sending, receiving, RTT pinging.
//!
//! The socket is *connected* to the server: the OS then filters out datagrams from
//! anyone else, and the NAT mapping created by our first packet is kept alive by
//! the continuous audio + ping traffic.

use crate::hear::HearPrefs;
use anyhow::{bail, Context, Result};
use nmp_core::audio::{FRAME_DURATION_US, FRAME_SIZE, SAMPLE_RATE};
use nmp_core::auth;
use nmp_core::codec::CodecId;
use nmp_core::diag::ServerDiag;
use nmp_core::hear::{gain_to_wire as volume_to_wire, Source, HEAR_MYSELF};
use nmp_core::link::{LinkAdapter, LinkDecoder, LinkEncoder, LinkMode, REPORT_INTERVAL_MS};
use nmp_core::protocol::{
    is_sealed_server_packet, seal, split_tag, with_default_port, ClickInfo, Packet, RejectReason,
    SoundcheckInfo, VersionNotice, MAX_PACKET_SIZE, PING_LOCAL_CLICK, PING_MONO_MIX, VERSION,
};
use nmp_core::stats::JitterEstimator;
use std::io::ErrorKind;
use std::net::{IpAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering,
};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{JoinHandle, Thread};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

const PING_INTERVAL: Duration = Duration::from_millis(REPORT_INTERVAL_MS);
const HELLO_RETRY: Duration = Duration::from_millis(250);
/// Longest sleep of the receive thread, so that it can notice the shutdown flag.
const POLL_TIMEOUT: Duration = Duration::from_millis(200);
/// Shortest time between two warnings about receive errors: a lasting one comes back up to
/// 1000 times a second and would flood the log.
const RECEIVE_WARNING_INTERVAL: Duration = Duration::from_secs(5);
/// Pong samples kept during a diagnosis (fixed capacity: the receive thread never
/// allocates).
pub const DIAG_MAX_PONGS: usize = 256;
/// Smoothing of the send-time average per frame.
const SEND_SMOOTHING: f32 = 0.01;
/// Window of the server clock offset minimum: long enough to catch a ping without
/// queuing, short enough to follow the drift of the two clocks (±100 ppm).
const OFFSET_WINDOW_US: u64 = 5_000_000;

/// Microseconds since process start (monotonic). Used for RTT and latency measurement.
pub fn now_us() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// One ping exchange timestamped on both clocks (for per-direction queuing).
#[derive(Debug, Clone, Copy)]
pub struct PongSample {
    pub client_tx_us: u64,
    pub server_us: u64,
    pub client_rx_us: u64,
}

/// What the receive thread collects for a running diagnosis.
#[derive(Debug, Default)]
pub struct DiagCollector {
    pub active: AtomicBool,
    pub pongs: Mutex<Vec<PongSample>>,
    pub server: Mutex<Option<ServerDiag>>,
}

/// The band as the server last told it (`Packet::Band`).
#[derive(Debug, Clone)]
pub struct Band {
    /// `BAND_*` of `nmp_core::hear`.
    pub flags: u8,
    /// Meters of the server's own sources (`level_from_wire`).
    pub sources: [u8; Source::COUNT],
    /// Entries read by `BandMember::decode_all`.
    pub members: Vec<u8>,
}

impl Default for Band {
    fn default() -> Self {
        Self {
            flags: 0,
            sources: [u8::MAX; Source::COUNT],
            // The receive thread copies each packet here: no allocation then.
            members: Vec::with_capacity(MAX_PACKET_SIZE),
        }
    }
}

/// The personal mix this musician asks for (`Packet::Hear`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HearChoice {
    pub prefs: HearPrefs,
    /// Hear oneself come back from the server.
    pub myself: bool,
}

/// Linear gain shared between threads, 1 at first.
#[derive(Debug)]
pub struct SharedGain(AtomicU32);

impl Default for SharedGain {
    fn default() -> Self {
        Self(AtomicU32::new(1f32.to_bits()))
    }
}

impl SharedGain {
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    pub fn set(&self, gain: f32) {
        self.0.store(gain.to_bits(), Ordering::Relaxed);
    }
}

/// Live counters shared between threads.
#[derive(Debug, Default)]
pub struct NetStats {
    /// Last measured round-trip time (0 = unknown).
    pub rtt_us: AtomicU32,
    pub tx_packets: AtomicU64,
    pub rx_packets: AtomicU64,
    /// Audio datagram bytes sent / received (UDP payload, headers of the IP stack not
    /// counted).
    pub tx_bytes: AtomicU64,
    pub rx_bytes: AtomicU64,
    /// Frames sent / received as silence (see `nmp_core::link::SilenceGate`).
    pub tx_silent: AtomicU64,
    pub rx_silent: AtomicU64,
    /// Send every frame as it is, even when quiet (read by the sender each frame).
    pub no_silence_frames: AtomicBool,
    /// `now_us()` of the last mix packet received (meaningful once `rx_packets > 0`).
    pub last_rx_us: AtomicU64,
    /// The server currently sends a stereo mix (else mono, duplicated on both sides).
    pub stereo: AtomicBool,
    /// Uplink mode requested by the server (`LinkMode` wire value), used by the sender.
    pub up_mode: AtomicU8,
    /// Downlink mode this client asks for.
    pub down_mode: AtomicU8,
    /// RFC 3550 inter-arrival jitter of the downlink (µs).
    pub rx_jitter_us: AtomicU32,
    /// Average time to encode, sign and send one frame (µs).
    pub send_us: AtomicU32,
    pub diag: DiagCollector,
    /// Latency-compensated local click (see `audio` and docs/ARCHITECTURE.md §9):
    /// the user wants it (sent in the pings).
    pub local_click: AtomicBool,
    /// The user wants the mono fold-down of the return mix (sent in the pings).
    pub mono_mix: AtomicBool,
    /// Instrument of each track (`Instrument` wire values, sent in the pings).
    pub instruments: [AtomicU8; 2],
    /// User fine tuning of the local click (µs, positive = later).
    pub click_offset_us: AtomicI32,
    /// min(server receive time - client send time) of recent pings, µs: clock offset
    /// plus uplink delay without queuing. Exactly what the click compensation needs,
    /// so an asymmetric link does not bias it.
    pub server_offset_us: AtomicI64,
    /// Last beat grid sent by the server, when (`now_us`) and a change counter.
    pub click_info: Mutex<Option<ClickInfo>>,
    pub click_info_rx_us: AtomicU64,
    pub click_info_version: AtomicU32,
    /// How long before its server beat the local click is heard (µs), for display.
    pub click_lead_us: AtomicU32,
    /// Sequence number of the last GAIN change applied (acknowledged in the pings).
    pub gain_ack: AtomicU8,
    /// Last soundcheck state from the server, and when (`now_us`).
    pub soundcheck: Mutex<Option<SoundcheckInfo>>,
    pub soundcheck_rx_us: AtomicU64,
    /// Reason of the server's sealed `Closed` notice (0 = still open).
    pub closed: AtomicU8,
    /// The personal mix; `None`: never asked for (probe), everything at 0 dB.
    pub hear: Mutex<Option<HearChoice>>,
    /// The band, and when it was last told (`now_us`, 0 = never).
    pub band: Mutex<Band>,
    pub band_rx_us: AtomicU64,
    /// Personal volume of the metronome, for the local click.
    pub click_gain: SharedGain,
    /// The pinging thread, which tells the personal mix.
    pinger: OnceLock<Thread>,
}

impl NetStats {
    /// Has the server told at once of a change in the personal mix, or of the volume of a
    /// musician who just came in. Never waits.
    pub fn wake_pinger(&self) {
        if let Some(t) = self.pinger.get() {
            t.unpark();
        }
    }

    pub fn up_mode(&self) -> LinkMode {
        LinkMode::from_wire(self.up_mode.load(Ordering::Relaxed))
    }

    pub fn down_mode(&self) -> LinkMode {
        LinkMode::from_wire(self.down_mode.load(Ordering::Relaxed))
    }

    /// Flags of our pings: the live client choices.
    pub fn ping_flags(&self) -> u8 {
        let mut flags = 0;
        if self.local_click.load(Ordering::Relaxed) {
            flags |= PING_LOCAL_CLICK;
        }
        if self.mono_mix.load(Ordering::Relaxed) {
            flags |= PING_MONO_MIX;
        }
        flags
    }

    pub fn instruments(&self) -> [u8; 2] {
        [0, 1].map(|t| self.instruments[t].load(Ordering::Relaxed))
    }

    /// Server clock offset known (at least one pong received).
    pub fn server_offset(&self) -> Option<i64> {
        let v = self.server_offset_us.load(Ordering::Relaxed);
        (v != 0 && v != i64::MAX).then_some(v)
    }
}

/// An accepted session with the server.
pub struct Connection {
    socket: UdpSocket,
    /// Signs every packet we send (see `nmp_core::auth::packet_tag`).
    session_key: auth::Key,
    pub token: u32,
    pub client_id: u16,
}

impl Connection {
    /// Resolves `server` and joins as user `name`:
    /// `Hello` -> `Challenge` -> `Auth` (HMAC of the nonce with the password-derived
    /// key; the password never leaves this machine) -> `Welcome` or `Reject`.
    /// Retries until `timeout`.
    pub fn connect(
        server: &str,
        name: &str,
        password: &str,
        flags: u8,
        timeout: Duration,
    ) -> Result<Self> {
        let server = &with_default_port(server);
        let addrs: Vec<_> = server
            .to_socket_addrs()
            .with_context(|| t!("error.cannot_resolve", server = server))?
            .collect();
        // Prefer IPv4: the server binds 0.0.0.0 by default, while names such as
        // "localhost" often resolve to IPv6 first.
        let addr = addrs
            .iter()
            .find(|a| a.is_ipv4())
            .or_else(|| addrs.first())
            .copied()
            .with_context(|| t!("error.no_address", server = server))?;
        let bind = if addr.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        let socket = UdpSocket::bind(bind)?;
        socket.connect(addr)?;
        crate::rt::mark_low_latency(&socket);
        socket.set_read_timeout(Some(HELLO_RETRY))?;

        let mut hello = Vec::new();
        Packet::Hello { flags, name }.encode(&mut hello)?;
        let mut buf = [0u8; 2048];
        let mut auth = Vec::new();
        // Argon2 is deliberately slow: derive once per salt, not per retry.
        let mut key: Option<([u8; auth::SALT_LEN], auth::Key)> = None;
        let deadline = Instant::now() + timeout;
        info!(%addr, user = name, "connecting");
        while Instant::now() < deadline {
            let _ = socket.send(&hello);
            let len = match socket.recv(&mut buf) {
                Ok(len) => len,
                // Timeout, or ICMP "port unreachable" (server not started yet): retry.
                Err(_) => continue,
            };
            if let Some(notice) = VersionNotice::decode(&buf[..len]) {
                bail!("{}", version_mismatch(notice));
            }
            match Packet::decode(&buf[..len]) {
                Ok(Packet::Challenge { salt, nonce }) => {
                    let k = match key {
                        Some((s, k)) if s == salt => k,
                        _ => {
                            let k = auth::derive_key(password, &salt);
                            key = Some((salt, k));
                            k
                        }
                    };
                    let mac = auth::challenge_response(&k, &nonce);
                    Packet::Auth {
                        flags,
                        name,
                        nonce,
                        mac,
                    }
                    .encode(&mut auth)?;
                    let _ = socket.send(&auth);
                    let session_key = auth::session_key(&k, &nonce);
                    // Wait for the verdict before sending a new Hello.
                    if let Ok(len) = socket.recv(&mut buf) {
                        if let Some(conn) = Self::verdict(&buf[..len], &socket, session_key)? {
                            return Ok(conn);
                        }
                    }
                }
                // A Welcome without our Auth just before cannot be used: we would not
                // know the session key. Only a Reject is meaningful here.
                Ok(Packet::Reject { .. }) => {
                    Self::verdict(&buf[..len], &socket, [0; auth::KEY_LEN])?;
                }
                _ => {}
            }
        }
        bail!(t!("error.no_answer", server = server))
    }

    /// Interprets a Welcome/Reject; `Ok(None)` for any other packet.
    fn verdict(packet: &[u8], socket: &UdpSocket, session_key: auth::Key) -> Result<Option<Self>> {
        match Packet::decode(packet) {
            Ok(Packet::Welcome {
                token,
                client_id,
                sample_rate,
                frame_size,
            }) => {
                if sample_rate != SAMPLE_RATE || frame_size as usize != FRAME_SIZE {
                    bail!(t!(
                        "error.audio_format",
                        rate = sample_rate,
                        samples = frame_size
                    ));
                }
                info!(client_id, "connected");
                Ok(Some(Self {
                    socket: socket.try_clone()?,
                    session_key,
                    token,
                    client_id,
                }))
            }
            Ok(Packet::Reject { reason }) => match reason {
                RejectReason::ServerFull => bail!(t!("error.server_full")),
                RejectReason::BadCredentials => bail!(t!("error.bad_password")),
                RejectReason::Unknown => bail!(t!("error.rejected")),
            },
            _ => Ok(None),
        }
    }

    /// Independent handle on the same socket (for another thread).
    pub fn socket(&self) -> Result<UdpSocket> {
        Ok(self.socket.try_clone()?)
    }

    /// IP address of the server (connected peer).
    pub fn server_ip(&self) -> Option<IpAddr> {
        self.socket.peer_addr().ok().map(|a| a.ip())
    }

    /// Sends signed session packets from another thread (diagnosis).
    pub fn packet_sender(&self) -> Result<PacketSender> {
        Ok(PacketSender {
            socket: self.socket()?,
            token: self.token,
            session_key: self.session_key,
            buf: Vec::with_capacity(MAX_PACKET_SIZE),
        })
    }

    /// Best-effort graceful leave.
    pub fn bye(&self) {
        let mut buf = Vec::new();
        if (Packet::Bye { token: self.token }).encode(&mut buf).is_ok()
            && seal(&mut buf, &self.session_key).is_ok()
        {
            let _ = self.socket.send(&buf);
        }
    }
}

/// Signs and sends client session packets (`Ping`, `DiagRequest`, ...).
pub struct PacketSender {
    socket: UdpSocket,
    pub token: u32,
    session_key: auth::Key,
    buf: Vec<u8>,
}

impl PacketSender {
    pub fn send(&mut self, packet: &Packet<'_>) {
        if packet.encode(&mut self.buf).is_ok() && seal(&mut self.buf, &self.session_key).is_ok() {
            let _ = self.socket.send(&self.buf);
        }
    }
}

/// Encodes and sends audio frames. Owned by whoever produces frames (audio callback or probe).
pub struct AudioSender {
    socket: UdpSocket,
    token: u32,
    session_key: auth::Key,
    seq: u32,
    /// Frames are interleaved stereo.
    stereo: bool,
    /// PCM16, or ADPCM with redundant copies when the server asks for it.
    encoder: LinkEncoder,
    payload: Vec<u8>,
    packet: Vec<u8>,
    stats: Arc<NetStats>,
    send_us: f32,
}

impl AudioSender {
    /// `stereo`: frames are interleaved L/R (`2 * FRAME_SIZE` samples), sent as
    /// stereo (2x uplink bandwidth).
    pub fn new(conn: &Connection, stats: Arc<NetStats>, stereo: bool) -> Result<Self> {
        let socket = conn.socket()?;
        // Never block the audio callback: if the OS send buffer is full, drop the frame. This
        // also goes for the receive thread, whose handle is on the same socket (`receive`).
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            token: conn.token,
            session_key: conn.session_key,
            seq: 0,
            stereo,
            encoder: LinkEncoder::new(FRAME_SIZE),
            payload: Vec::with_capacity(FRAME_SIZE * 4),
            packet: Vec::with_capacity(MAX_PACKET_SIZE),
            stats,
            send_us: 0.0,
        })
    }

    /// Sender without a session, to test what produces the frames.
    #[cfg(test)]
    pub fn for_tests(socket: UdpSocket, stats: Arc<NetStats>, stereo: bool) -> Self {
        Self {
            socket,
            token: 0,
            session_key: Default::default(),
            seq: 0,
            stereo,
            encoder: LinkEncoder::new(FRAME_SIZE),
            payload: Vec::new(),
            packet: Vec::new(),
            stats,
            send_us: 0.0,
        }
    }

    /// Sends one frame (`FRAME_SIZE` samples, or `2 * FRAME_SIZE` interleaved in
    /// stereo) in the uplink mode requested by the server. Allocation-free.
    pub fn send_frame(&mut self, frame: &[f32]) {
        let start = Instant::now();
        self.payload.clear();
        let channels = if self.stereo { 2 } else { 1 };
        self.encoder
            .set_silence_frames(!self.stats.no_silence_frames.load(Ordering::Relaxed));
        let codec = self
            .encoder
            .encode(frame, channels, self.stats.up_mode(), &mut self.payload);
        if matches!(codec, CodecId::Silence | CodecId::SilenceStereo) {
            self.stats.tx_silent.fetch_add(1, Ordering::Relaxed);
        }
        let packet = Packet::Audio {
            token: self.token,
            seq: self.seq,
            codec: codec as u8,
            payload: &self.payload,
        };
        if packet.encode(&mut self.packet).is_ok()
            && seal(&mut self.packet, &self.session_key).is_ok()
            && self.socket.send(&self.packet).is_ok()
        {
            self.stats.tx_packets.fetch_add(1, Ordering::Relaxed);
            self.stats
                .tx_bytes
                .fetch_add(self.packet.len() as u64, Ordering::Relaxed);
        }
        self.seq = self.seq.wrapping_add(1);
        let elapsed = start.elapsed().as_secs_f32() * 1e6;
        self.send_us += (elapsed - self.send_us) * SEND_SMOOTHING;
        self.stats
            .send_us
            .store(self.send_us as u32, Ordering::Relaxed);
    }
}

/// Destination of decoded mix frames (Open/Closed: playback and probe plug in here).
pub trait FrameSink: Send + 'static {
    /// `samples` is one interleaved stereo frame (`2 * FRAME_SIZE`): mono mixes are
    /// duplicated on both sides, so sinks never care what the server sent.
    /// `arrival_us`: `now_us()` when the packet was received.
    fn on_frame(&mut self, seq: u32, samples: &[f32], arrival_us: u64);
    /// True if frame `seq` is missing and a redundant copy of it would be used.
    fn needs(&mut self, seq: u32) -> bool {
        let _ = seq;
        false
    }
    /// A missing frame rebuilt from a redundant copy (only called if [`needs`]).
    ///
    /// [`needs`]: Self::needs
    fn on_recovered(&mut self, seq: u32, samples: &[f32]) {
        let _ = (seq, samples);
    }
}

/// Next packet from a socket that does not block; `None`: nothing yet, after having slept
/// until something comes or `POLL_TIMEOUT`. `last_warning`: when an error was last logged.
fn receive(
    socket: &UdpSocket,
    buf: &mut [u8],
    last_warning: &mut Option<Instant>,
) -> Option<usize> {
    match socket.recv(buf) {
        Ok(len) => return Some(len),
        // Nothing left to read: the packets already there never waited.
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            crate::rt::wait_for_packet(socket, POLL_TIMEOUT);
        }
        // An earlier packet did not reach the server (ICMP): reading it cleared it.
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused
            ) => {}
        Err(e) => {
            if warning_due(last_warning, Instant::now()) {
                warn!("receive error: {e}");
            }
            // It may last: this thread has real-time priority, it must not spin.
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    None
}

/// Whether a receive error may be logged at `now`, which `last` then remembers.
fn warning_due(last: &mut Option<Instant>, now: Instant) -> bool {
    let due = last.is_none_or(|t| now.saturating_duration_since(t) >= RECEIVE_WARNING_INTERVAL);
    if due {
        *last = Some(now);
    }
    due
}

/// Spawns the receive thread: decodes mix packets into `sink`, handles Pong for RTT
/// and the link mode, diagnosis replies, and the server's sealed control packets:
/// GAIN changes go to `on_gains` (wire gains, `GAIN_UNCHANGED` = keep).
pub fn spawn_receiver<S: FrameSink>(
    conn: &Connection,
    mut sink: S,
    stats: Arc<NetStats>,
    shutdown: Arc<AtomicBool>,
    mut on_gains: impl FnMut([i16; 2]) + Send + 'static,
) -> Result<JoinHandle<()>> {
    let socket = conn.socket()?;
    socket.set_nonblocking(true)?;
    let token = conn.token;
    let session_key = conn.session_key;
    let handle = std::thread::Builder::new()
        .name("nmp-net-rx".into())
        .spawn(move || {
            // Frames must reach the jitter buffer as soon as they arrive.
            crate::rt::promote_current_thread();
            let mut buf = [0u8; 2048];
            let mut last_warning = None;
            let mut decoder = LinkDecoder::new(FRAME_SIZE);
            let mut jitter = JitterEstimator::default();
            // Server clock offset: minimum over the current and the previous window.
            let (mut off_cur, mut off_prev, mut off_since) = (i64::MAX, i64::MAX, now_us());
            while !shutdown.load(Ordering::Relaxed) {
                let Some(len) = receive(&socket, &mut buf, &mut last_warning) else {
                    continue;
                };
                let now = now_us();
                // GAIN changes and soundcheck: only with our session's tag.
                let datagram = &buf[..len];
                let packet = if is_sealed_server_packet(datagram) {
                    match split_tag(datagram) {
                        Some((body, tag)) if auth::verify_tag(&session_key, body, tag) => {
                            Packet::decode(body)
                        }
                        _ => {
                            debug!("dropping a server control packet with a bad tag");
                            continue;
                        }
                    }
                } else {
                    Packet::decode(datagram)
                };
                match packet {
                    Ok(Packet::GainSet { seq, gains }) => {
                        // Resent until acknowledged: apply each change once, so a
                        // repeat cannot undo what the musician changed meanwhile.
                        if stats.gain_ack.swap(seq, Ordering::Relaxed) != seq {
                            on_gains(gains);
                        }
                    }
                    Ok(Packet::Soundcheck(info)) => {
                        if let Ok(mut slot) = stats.soundcheck.lock() {
                            *slot = Some(info);
                        }
                        stats.soundcheck_rx_us.store(now, Ordering::Relaxed);
                    }
                    // Only reached with our session's tag (checked above).
                    Ok(Packet::Closed { reason }) => {
                        stats.closed.store(reason.max(1), Ordering::Relaxed);
                    }
                    Ok(Packet::Audio {
                        token: t,
                        seq,
                        codec,
                        payload,
                    }) if t == token => {
                        stats.rx_packets.fetch_add(1, Ordering::Relaxed);
                        stats.rx_bytes.fetch_add(len as u64, Ordering::Relaxed);
                        if CodecId::from_u8(codec)
                            .is_some_and(|c| matches!(c, CodecId::Silence | CodecId::SilenceStereo))
                        {
                            stats.rx_silent.fetch_add(1, Ordering::Relaxed);
                        }
                        stats.last_rx_us.store(now, Ordering::Relaxed);
                        jitter.update(seq, now, FRAME_DURATION_US);
                        stats
                            .rx_jitter_us
                            .store(jitter.jitter_us() as u32, Ordering::Relaxed);
                        let frames = match decoder.frames(codec, payload) {
                            Ok(n) => n,
                            Err(e) => {
                                debug!("{e}");
                                continue;
                            }
                        };
                        match decoder.decode(payload, 0) {
                            Ok(frame) => sink.on_frame(seq, frame, now),
                            Err(e) => {
                                debug!("{e}");
                                continue;
                            }
                        }
                        stats.stereo.store(decoder.stereo(), Ordering::Relaxed);
                        for age in 1..frames {
                            let s = seq.wrapping_sub(age as u32);
                            if sink.needs(s) {
                                if let Ok(frame) = decoder.decode(payload, age) {
                                    sink.on_recovered(s, frame);
                                }
                            }
                        }
                    }
                    Ok(Packet::Pong {
                        client_time_us,
                        server_time_us,
                        up_mode,
                    }) => {
                        let rtt = now.saturating_sub(client_time_us);
                        stats
                            .rtt_us
                            .store(rtt.min(u32::MAX as u64) as u32, Ordering::Relaxed);
                        stats.up_mode.store(up_mode, Ordering::Relaxed);
                        if now.saturating_sub(off_since) > OFFSET_WINDOW_US {
                            (off_prev, off_cur, off_since) = (off_cur, i64::MAX, now);
                        }
                        off_cur = off_cur.min(server_time_us as i64 - client_time_us as i64);
                        stats
                            .server_offset_us
                            .store(off_cur.min(off_prev), Ordering::Relaxed);
                        if stats.diag.active.load(Ordering::Relaxed) {
                            if let Ok(mut pongs) = stats.diag.pongs.lock() {
                                if pongs.len() < DIAG_MAX_PONGS {
                                    pongs.push(PongSample {
                                        client_tx_us: client_time_us,
                                        server_us: server_time_us,
                                        client_rx_us: now,
                                    });
                                }
                            }
                        }
                    }
                    Ok(Packet::DiagReport { report }) => {
                        if let (Some(d), Ok(mut slot)) =
                            (ServerDiag::decode(report), stats.diag.server.lock())
                        {
                            *slot = Some(d);
                        }
                    }
                    Ok(Packet::ClickInfo(info)) => {
                        if let Ok(mut slot) = stats.click_info.lock() {
                            *slot = Some(info);
                        }
                        stats.click_info_rx_us.store(now, Ordering::Relaxed);
                        stats.click_info_version.fetch_add(1, Ordering::Release);
                    }
                    // Only reached with our session's tag. Never wait for the window to
                    // have read the last one: the next comes a tenth of a second later.
                    Ok(Packet::Band {
                        flags,
                        sources,
                        members,
                    }) => {
                        if let Ok(mut band) = stats.band.try_lock() {
                            (band.flags, band.sources) = (flags, sources);
                            band.members.clear();
                            band.members.extend_from_slice(members);
                            stats.band_rx_us.store(now.max(1), Ordering::Relaxed);
                        }
                        // Someone muted here may have come back, with a new id: the server
                        // plays them at 0 dB until it is told.
                        stats.wake_pinger();
                    }
                    Ok(_) => {}
                    Err(e) => debug!("invalid datagram: {e}"),
                }
            }
        })?;
    Ok(handle)
}

/// Tells the server the personal mix: at once when it changes, and again with each ping, so
/// that a lost packet is repaired.
struct HearSender {
    stats: Arc<NetStats>,
    seq: u32,
    /// What was last sent, and the same being composed.
    sent: HearRequest,
    next: HearRequest,
}

#[derive(Default, PartialEq)]
struct HearRequest {
    flags: u8,
    sources: [u16; Source::COUNT],
    members: Vec<u8>,
}

impl HearSender {
    fn new(stats: Arc<NetStats>) -> Self {
        Self {
            stats,
            seq: 0,
            sent: HearRequest::default(),
            next: HearRequest::default(),
        }
    }

    /// Sends the packet that is due now, if any: none while nothing was ever asked for.
    fn update(&mut self, repeat: bool, send: &mut dyn FnMut(u32, &HearRequest)) {
        let choice = self.stats.hear.lock().ok().and_then(|h| h.clone());
        let Some(choice) = choice else {
            return;
        };
        self.next.flags = if choice.myself { HEAR_MYSELF } else { 0 };
        self.next.sources = choice.prefs.source_gains().map(volume_to_wire);
        if let Ok(band) = self.stats.band.lock() {
            choice.prefs.compose(&band.members, &mut self.next.members);
        }
        if repeat || self.seq == 0 || self.next != self.sent {
            self.seq += 1;
            std::mem::swap(&mut self.sent, &mut self.next);
            send(self.seq, &self.sent);
        }
    }
}

/// Spawns the ping thread: measures RTT, reports it to the server for the web UI,
/// asks for the downlink mode decided from `loss_events` (cumulative loss events
/// of the receiving side, see `JitterStats::loss_events`), and reports the input
/// gains (`gains`, wire units), which a soundcheck starts from. It also tells the personal
/// mix ([`NetStats::hear`]): see [`NetStats::wake_pinger`].
pub fn spawn_pinger(
    conn: &Connection,
    stats: Arc<NetStats>,
    shutdown: Arc<AtomicBool>,
    loss_events: impl Fn() -> u64 + Send + 'static,
    gains: impl Fn() -> [i16; 2] + Send + 'static,
) -> Result<JoinHandle<()>> {
    let mut sender = conn.packet_sender()?;
    let handle = std::thread::Builder::new()
        .name("nmp-net-ping".into())
        .spawn(move || {
            let _ = stats.pinger.set(std::thread::current());
            let mut adapter = LinkAdapter::default();
            let mut hear = HearSender::new(stats.clone());
            let mut next_ping = Instant::now();
            while !shutdown.load(Ordering::Relaxed) {
                let ping_due = Instant::now() >= next_ping;
                let mut tell = |seq, h: &HearRequest| {
                    let token = sender.token;
                    sender.send(&Packet::Hear {
                        token,
                        seq,
                        flags: h.flags,
                        sources: h.sources,
                        members: &h.members,
                    });
                };
                hear.update(ping_due, &mut tell);
                if !ping_due {
                    std::thread::park_timeout(next_ping.saturating_duration_since(Instant::now()));
                    continue;
                }
                next_ping = Instant::now() + PING_INTERVAL;
                let rtt = stats.rtt_us.load(Ordering::Relaxed);
                let down = adapter.update((rtt > 0).then_some(rtt), loss_events());
                stats.down_mode.store(down.to_wire(), Ordering::Relaxed);
                let ping = Packet::Ping {
                    token: sender.token,
                    client_time_us: now_us(),
                    last_rtt_us: rtt,
                    down_mode: down.to_wire(),
                    flags: stats.ping_flags(),
                    input_gains: gains(),
                    gain_ack: stats.gain_ack.load(Ordering::Relaxed),
                    instruments: stats.instruments(),
                };
                sender.send(&ping);
            }
        })?;
    Ok(handle)
}

/// What to tell a musician whose client speaks another protocol than the server.
fn version_mismatch(n: VersionNotice<'_>) -> String {
    let ours = nmp_core::VERSION;
    if n.protocol > VERSION {
        t!("error.server_newer", theirs = n.release, ours = ours)
    } else {
        t!("error.server_older", theirs = n.release, ours = ours)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The receive thread has real-time priority: awake all the time, it can freeze the whole
    /// desktop. The audio sender makes the socket they share non-blocking.
    #[test]
    fn the_receiver_sleeps_until_a_packet_comes() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.connect(server.local_addr().unwrap()).unwrap();
        server.connect(socket.local_addr().unwrap()).unwrap();
        let conn = Connection {
            socket,
            session_key: Default::default(),
            token: 0,
            client_id: 0,
        };
        let _sender = AudioSender::new(&conn, Arc::default(), false).unwrap();
        let ours = conn.socket().unwrap();
        let mut buf = [0u8; 16];
        let start = Instant::now();
        let mut turns = 0;
        while start.elapsed() < 2 * POLL_TIMEOUT {
            assert_eq!(receive(&ours, &mut buf, &mut None), None);
            turns += 1;
        }
        assert!(turns <= 4, "{turns} turns with nothing to receive");

        // Woken up by the packet, not at the end of the wait.
        let mut waits = Vec::new();
        for _ in 0..5 {
            let other = server.try_clone().unwrap();
            let sent = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                let now = Instant::now();
                other.send(b"hello").unwrap();
                now
            });
            let len =
                std::iter::repeat_with(|| receive(&ours, &mut buf, &mut None)).find_map(|len| len);
            let received = Instant::now();
            assert_eq!(len, Some(5));
            waits.push(received.saturating_duration_since(sent.join().unwrap()));
        }
        let best = waits.iter().min().unwrap();
        println!("woken up {best:?} after the packet was sent");
        assert!(*best < Duration::from_millis(20), "{waits:?}");
    }

    #[test]
    fn the_personal_mix_is_told_when_it_changes_and_with_each_ping() {
        use nmp_core::hear::BandMember;
        let stats = Arc::new(NetStats::default());
        let mut sender = HearSender::new(stats.clone());
        let mut sent = Vec::new();
        let mut update = |repeat| {
            let n = sent.len();
            sender.update(repeat, &mut |seq, h: &HearRequest| {
                sent.push((seq, h.members.len()))
            });
            sent[n..].to_vec()
        };
        assert_eq!(update(true), [], "the probe asks for nothing");
        let mut choice = HearChoice::default();
        let mut quiet = choice.prefs.musician("ann");
        quiet[0].gain = 0.5;
        choice.prefs.set_musician("ann", quiet);
        *stats.hear.lock().unwrap() = Some(choice);
        assert_eq!(update(false), [(1, 0)]);
        assert_eq!(update(false), [], "nothing new");
        assert_eq!(update(true), [(2, 0)], "said again");
        // Ann comes in: her volume is told without waiting for the next ping.
        BandMember {
            id: 4,
            split: false,
            muted: false,
            levels: [-10.0; 2],
            instruments: [0; 2],
            name: "ann",
        }
        .encode(&mut stats.band.lock().unwrap().members);
        assert_eq!(update(false), [(3, 8)]);
    }

    #[test]
    fn a_lasting_receive_error_does_not_flood_the_log() {
        let start = Instant::now();
        let mut last = None;
        // Ten seconds of an error that comes back every millisecond.
        let logged = (0..10_000)
            .filter(|&ms| warning_due(&mut last, start + Duration::from_millis(ms)))
            .count();
        assert_eq!(logged, 2);
    }

    #[test]
    fn version_mismatch_says_which_side_to_update() {
        let newer = version_mismatch(VersionNotice {
            protocol: VERSION + 1,
            release: "9.9.9",
        });
        assert!(newer.contains("newer EpicJam (9.9.9)") && newer.contains("Join the jam"));
        let older = version_mismatch(VersionNotice {
            protocol: VERSION - 1,
            release: "0.0.1",
        });
        assert!(older.contains("older EpicJam (0.0.1)") && older.contains("update the server"));
    }
}
