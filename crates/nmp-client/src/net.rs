//! Client networking: handshake, audio sending, receiving, RTT pinging.
//!
//! The socket is *connected* to the server: the OS then filters out datagrams from
//! anyone else, and the NAT mapping created by our first packet is kept alive by
//! the continuous audio + ping traffic.

use anyhow::{bail, Context, Result};
use nmp_core::audio::{FRAME_DURATION_US, FRAME_SIZE, SAMPLE_RATE};
use nmp_core::auth;
use nmp_core::diag::ServerDiag;
use nmp_core::jitter::JitterBuffer;
use nmp_core::link::{LinkAdapter, LinkDecoder, LinkEncoder, LinkMode, REPORT_INTERVAL_MS};
use nmp_core::protocol::{seal, with_default_port, Packet, RejectReason, MAX_PACKET_SIZE};
use nmp_core::stats::JitterEstimator;
use std::io::ErrorKind;
use std::net::{IpAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

const PING_INTERVAL: Duration = Duration::from_millis(REPORT_INTERVAL_MS);
const HELLO_RETRY: Duration = Duration::from_millis(250);
/// Receive timeout so background threads can notice the shutdown flag.
const POLL_TIMEOUT: Duration = Duration::from_millis(200);
/// Pong samples kept during a diagnosis (fixed capacity: the receive thread never
/// allocates).
pub const DIAG_MAX_PONGS: usize = 256;
/// Smoothing of the send-time average per frame.
const SEND_SMOOTHING: f32 = 0.01;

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

/// Live counters shared between threads.
#[derive(Debug, Default)]
pub struct NetStats {
    /// Last measured round-trip time (0 = unknown).
    pub rtt_us: AtomicU32,
    pub tx_packets: AtomicU64,
    pub rx_packets: AtomicU64,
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
}

impl NetStats {
    pub fn up_mode(&self) -> LinkMode {
        LinkMode::from_wire(self.up_mode.load(Ordering::Relaxed))
    }

    pub fn down_mode(&self) -> LinkMode {
        LinkMode::from_wire(self.down_mode.load(Ordering::Relaxed))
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
            .with_context(|| format!("cannot resolve {server}"))?
            .collect();
        // Prefer IPv4: the server binds 0.0.0.0 by default, while names such as
        // "localhost" often resolve to IPv6 first.
        let addr = addrs
            .iter()
            .find(|a| a.is_ipv4())
            .or_else(|| addrs.first())
            .copied()
            .with_context(|| format!("no address for {server}"))?;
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
        bail!(
            "no answer from {server} (is the server running, its UDP port reachable, and the \
             same EpicJam version?)"
        )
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
                    bail!("server audio format {sample_rate} Hz / {frame_size} samples is incompatible");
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
                RejectReason::ServerFull => bail!("server is full"),
                RejectReason::BadCredentials => bail!("wrong user name or password"),
                RejectReason::Unknown => bail!("server rejected the connection"),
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
        // Never block the audio callback: if the OS send buffer is full, drop the frame.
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

    /// Sends one frame (`FRAME_SIZE` samples, or `2 * FRAME_SIZE` interleaved in
    /// stereo) in the uplink mode requested by the server. Allocation-free.
    pub fn send_frame(&mut self, frame: &[f32]) {
        let start = Instant::now();
        self.payload.clear();
        let channels = if self.stereo { 2 } else { 1 };
        let codec = self
            .encoder
            .encode(frame, channels, self.stats.up_mode(), &mut self.payload);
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
    fn on_frame(&mut self, seq: u32, samples: &[f32]);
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

/// Normal playback: frames go to the jitter buffer read by the audio output callback.
impl FrameSink for Arc<Mutex<JitterBuffer>> {
    fn on_frame(&mut self, seq: u32, samples: &[f32]) {
        if let Ok(mut jb) = self.lock() {
            jb.push(seq, samples);
        }
    }

    fn needs(&mut self, seq: u32) -> bool {
        self.lock().is_ok_and(|jb| jb.needs(seq))
    }

    fn on_recovered(&mut self, seq: u32, samples: &[f32]) {
        if let Ok(mut jb) = self.lock() {
            jb.recover(seq, samples);
        }
    }
}

/// Spawns the receive thread: decodes mix packets into `sink`, handles Pong for RTT
/// and the link mode, and diagnosis replies.
pub fn spawn_receiver<S: FrameSink>(
    conn: &Connection,
    mut sink: S,
    stats: Arc<NetStats>,
    shutdown: Arc<AtomicBool>,
) -> Result<JoinHandle<()>> {
    let socket = conn.socket()?;
    socket.set_read_timeout(Some(POLL_TIMEOUT))?;
    let token = conn.token;
    let handle = std::thread::Builder::new()
        .name("nmp-net-rx".into())
        .spawn(move || {
            // Frames must reach the jitter buffer as soon as they arrive.
            crate::rt::promote_current_thread();
            let mut buf = [0u8; 2048];
            let mut decoder = LinkDecoder::new(FRAME_SIZE);
            let mut jitter = JitterEstimator::default();
            while !shutdown.load(Ordering::Relaxed) {
                let len = match socket.recv(&mut buf) {
                    Ok(len) => len,
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::WouldBlock
                                | ErrorKind::TimedOut
                                | ErrorKind::ConnectionReset
                        ) =>
                    {
                        continue
                    }
                    Err(e) => {
                        warn!("receive error: {e}");
                        continue;
                    }
                };
                let now = now_us();
                match Packet::decode(&buf[..len]) {
                    Ok(Packet::Audio {
                        token: t,
                        seq,
                        codec,
                        payload,
                    }) if t == token => {
                        stats.rx_packets.fetch_add(1, Ordering::Relaxed);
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
                            Ok(frame) => sink.on_frame(seq, frame),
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
                    Ok(_) => {}
                    Err(e) => debug!("invalid datagram: {e}"),
                }
            }
        })?;
    Ok(handle)
}

/// Spawns the ping thread: measures RTT, reports it to the server for the web UI,
/// and asks for the downlink mode decided from `loss_events` (cumulative loss events
/// of the receiving side, see `JitterStats::loss_events`).
pub fn spawn_pinger(
    conn: &Connection,
    stats: Arc<NetStats>,
    shutdown: Arc<AtomicBool>,
    loss_events: impl Fn() -> u64 + Send + 'static,
) -> Result<JoinHandle<()>> {
    let mut sender = conn.packet_sender()?;
    let handle = std::thread::Builder::new()
        .name("nmp-net-ping".into())
        .spawn(move || {
            let mut adapter = LinkAdapter::default();
            while !shutdown.load(Ordering::Relaxed) {
                let rtt = stats.rtt_us.load(Ordering::Relaxed);
                let down = adapter.update((rtt > 0).then_some(rtt), loss_events());
                stats.down_mode.store(down.to_wire(), Ordering::Relaxed);
                let ping = Packet::Ping {
                    token: sender.token,
                    client_time_us: now_us(),
                    last_rtt_us: rtt,
                    down_mode: down.to_wire(),
                };
                sender.send(&ping);
                std::thread::sleep(PING_INTERVAL);
            }
        })?;
    Ok(handle)
}
