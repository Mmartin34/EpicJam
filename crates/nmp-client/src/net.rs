//! Client networking: handshake, audio sending, receiving, RTT pinging.
//!
//! The socket is *connected* to the server: the OS then filters out datagrams from
//! anyone else, and the NAT mapping created by our first packet is kept alive by
//! the continuous audio + ping traffic.

use anyhow::{bail, Context, Result};
use nmp_core::audio::{FRAME_SIZE, SAMPLE_RATE};
use nmp_core::auth;
use nmp_core::codec::{decoder_for, AudioDecoder, AudioEncoder, Pcm16, Pcm16Stereo};
use nmp_core::jitter::JitterBuffer;
use nmp_core::protocol::{seal, with_default_port, Packet, RejectReason, MAX_PACKET_SIZE};
use std::io::ErrorKind;
use std::net::{ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

const PING_INTERVAL: Duration = Duration::from_millis(500);
const HELLO_RETRY: Duration = Duration::from_millis(250);
/// Receive timeout so background threads can notice the shutdown flag.
const POLL_TIMEOUT: Duration = Duration::from_millis(200);

/// Microseconds since process start (monotonic). Used for RTT and latency measurement.
pub fn now_us() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_micros() as u64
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

/// Encodes and sends audio frames. Owned by whoever produces frames (audio callback or probe).
pub struct AudioSender {
    socket: UdpSocket,
    token: u32,
    session_key: auth::Key,
    seq: u32,
    encoder: Box<dyn AudioEncoder>,
    payload: Vec<u8>,
    packet: Vec<u8>,
    stats: Arc<NetStats>,
}

impl AudioSender {
    /// `stereo`: frames are interleaved L/R (`2 * FRAME_SIZE` samples), sent as
    /// `Pcm16Stereo` (2x uplink bandwidth).
    pub fn new(conn: &Connection, stats: Arc<NetStats>, stereo: bool) -> Result<Self> {
        let socket = conn.socket()?;
        // Never block the audio callback: if the OS send buffer is full, drop the frame.
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            token: conn.token,
            session_key: conn.session_key,
            seq: 0,
            encoder: if stereo {
                Box::new(Pcm16Stereo)
            } else {
                Box::new(Pcm16)
            },
            payload: Vec::with_capacity(FRAME_SIZE * 4),
            packet: Vec::with_capacity(MAX_PACKET_SIZE),
            stats,
        })
    }

    /// Sends one frame (`FRAME_SIZE` samples, or `2 * FRAME_SIZE` interleaved in
    /// stereo). Allocation-free.
    pub fn send_frame(&mut self, frame: &[f32]) {
        self.payload.clear();
        self.encoder.encode(frame, &mut self.payload);
        let packet = Packet::Audio {
            token: self.token,
            seq: self.seq,
            codec: self.encoder.id() as u8,
            payload: &self.payload,
        };
        if packet.encode(&mut self.packet).is_ok()
            && seal(&mut self.packet, &self.session_key).is_ok()
            && self.socket.send(&self.packet).is_ok()
        {
            self.stats.tx_packets.fetch_add(1, Ordering::Relaxed);
        }
        self.seq = self.seq.wrapping_add(1);
    }
}

/// Destination of decoded mix frames (Open/Closed: playback and probe plug in here).
pub trait FrameSink: Send + 'static {
    /// `samples` is one interleaved stereo frame (`2 * FRAME_SIZE`): mono mixes are
    /// duplicated on both sides, so sinks never care what the server sent.
    fn on_frame(&mut self, seq: u32, samples: &[f32]);
}

/// Normal playback: frames go to the jitter buffer read by the audio output callback.
impl FrameSink for Arc<Mutex<JitterBuffer>> {
    fn on_frame(&mut self, seq: u32, samples: &[f32]) {
        if let Ok(mut jb) = self.lock() {
            jb.push(seq, samples);
        }
    }
}

/// Spawns the receive thread: decodes mix packets into `sink`, handles Pong for RTT.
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
            let mut frame = vec![0.0f32; 2 * FRAME_SIZE];
            let mut mono = vec![0.0f32; FRAME_SIZE];
            let mut decoder: Box<dyn AudioDecoder> = Box::new(Pcm16);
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
                match Packet::decode(&buf[..len]) {
                    Ok(Packet::Audio {
                        token: t,
                        seq,
                        codec,
                        payload,
                    }) if t == token => {
                        stats.rx_packets.fetch_add(1, Ordering::Relaxed);
                        stats.last_rx_us.store(now_us(), Ordering::Relaxed);
                        if decoder.id() as u8 != codec {
                            match decoder_for(codec) {
                                Ok(d) => decoder = d,
                                Err(e) => {
                                    debug!("{e}");
                                    continue;
                                }
                            }
                        }
                        let stereo = decoder.channels() == 2;
                        let ok = if stereo {
                            decoder.decode(payload, &mut frame).is_ok()
                        } else {
                            let ok = decoder.decode(payload, &mut mono).is_ok();
                            for (lr, &s) in frame.as_chunks_mut::<2>().0.iter_mut().zip(&mono) {
                                *lr = [s, s];
                            }
                            ok
                        };
                        if ok {
                            stats.stereo.store(stereo, Ordering::Relaxed);
                            sink.on_frame(seq, &frame);
                        }
                    }
                    Ok(Packet::Pong { client_time_us }) => {
                        let rtt = now_us().saturating_sub(client_time_us);
                        stats
                            .rtt_us
                            .store(rtt.min(u32::MAX as u64) as u32, Ordering::Relaxed);
                    }
                    Ok(_) => {}
                    Err(e) => debug!("invalid datagram: {e}"),
                }
            }
        })?;
    Ok(handle)
}

/// Spawns the ping thread: measures RTT and reports it to the server for the web UI.
pub fn spawn_pinger(
    conn: &Connection,
    stats: Arc<NetStats>,
    shutdown: Arc<AtomicBool>,
) -> Result<JoinHandle<()>> {
    let socket = conn.socket()?;
    let token = conn.token;
    let session_key = conn.session_key;
    let handle = std::thread::Builder::new()
        .name("nmp-net-ping".into())
        .spawn(move || {
            let mut buf = Vec::new();
            while !shutdown.load(Ordering::Relaxed) {
                let ping = Packet::Ping {
                    token,
                    client_time_us: now_us(),
                    last_rtt_us: stats.rtt_us.load(Ordering::Relaxed),
                };
                if ping.encode(&mut buf).is_ok() && seal(&mut buf, &session_key).is_ok() {
                    let _ = socket.send(&buf);
                }
                std::thread::sleep(PING_INTERVAL);
            }
        })?;
    Ok(handle)
}
