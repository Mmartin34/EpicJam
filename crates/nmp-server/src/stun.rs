//! Minimal STUN server (RFC 8489 Binding only) for the browsers' WebRTC video chat.
//!
//! Browsers behind NAT need to learn their public address to connect to each other
//! (peer-to-peer mesh, see `chat`). Answering it here avoids sending the musicians'
//! IP addresses to a third-party STUN server.
//!
//! It runs on its **own socket and thread**, never on the audio engine or its port:
//! the engine's UDP port stays dedicated to audio, so video setup cannot delay a tick.
//!
//! A Binding response (32 bytes for IPv4) is larger than the request (20 bytes), so a
//! spoofed request yields a small amplification; responses are therefore rate-limited
//! per source IP and globally, which bounds what an attacker can reflect.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

const MAGIC_COOKIE: u32 = 0x2112_A442;
const BINDING_REQUEST: u16 = 0x0001;
const BINDING_SUCCESS: u16 = 0x0101;
const XOR_MAPPED_ADDRESS: u16 = 0x0020;
const HEADER_LEN: usize = 20;
/// Responses per source IP per second (ICE gathering needs a handful).
const PER_IP_PER_SECOND: u32 = 10;
/// Responses per second for all sources together.
const GLOBAL_PER_SECOND: u32 = 200;
/// Source IPs tracked by the limiter (table cleared when full).
const TRACKED_IPS: usize = 4096;
/// Receive timeout so the thread notices shutdown.
const POLL: Duration = Duration::from_millis(500);

/// Transaction id of a valid Binding request, `None` for anything else.
pub fn parse_binding_request(packet: &[u8]) -> Option<[u8; 12]> {
    if packet.len() < HEADER_LEN {
        return None;
    }
    let kind = u16::from_be_bytes([packet[0], packet[1]]);
    let len = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    let cookie = u32::from_be_bytes(packet[4..8].try_into().expect("4 bytes"));
    // The two top bits of a STUN message are 0 and attributes are 4-byte aligned.
    if kind != BINDING_REQUEST
        || cookie != MAGIC_COOKIE
        || !len.is_multiple_of(4)
        || HEADER_LEN + len != packet.len()
    {
        return None;
    }
    packet[8..20].try_into().ok()
}

/// Encodes a Binding success response carrying `XOR-MAPPED-ADDRESS = from`.
pub fn binding_response(txid: &[u8; 12], from: SocketAddr, out: &mut Vec<u8>) {
    out.clear();
    let (family, addr): (u8, Vec<u8>) = match from.ip() {
        IpAddr::V4(ip) => (1, ip.octets().to_vec()),
        IpAddr::V6(ip) => (2, ip.octets().to_vec()),
    };
    let mut key = MAGIC_COOKIE.to_be_bytes().to_vec();
    key.extend_from_slice(txid);
    let xaddr: Vec<u8> = addr.iter().zip(&key).map(|(a, k)| a ^ k).collect();
    let attr_len = 4 + xaddr.len();
    out.extend_from_slice(&BINDING_SUCCESS.to_be_bytes());
    out.extend_from_slice(&((4 + attr_len) as u16).to_be_bytes());
    out.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
    out.extend_from_slice(txid);
    out.extend_from_slice(&XOR_MAPPED_ADDRESS.to_be_bytes());
    out.extend_from_slice(&(attr_len as u16).to_be_bytes());
    out.extend_from_slice(&[0, family]);
    out.extend_from_slice(&(from.port() ^ (MAGIC_COOKIE >> 16) as u16).to_be_bytes());
    out.extend_from_slice(&xaddr);
}

/// Per-IP and global response budget, per one-second window.
struct Limiter {
    window: Instant,
    total: u32,
    per_ip: HashMap<IpAddr, u32>,
}

impl Limiter {
    fn new() -> Self {
        Self {
            window: Instant::now(),
            total: 0,
            per_ip: HashMap::new(),
        }
    }

    fn allow(&mut self, ip: IpAddr, now: Instant) -> bool {
        if now.duration_since(self.window) >= Duration::from_secs(1) {
            self.window = now;
            self.total = 0;
            self.per_ip.clear();
        }
        if self.total >= GLOBAL_PER_SECOND {
            return false;
        }
        if self.per_ip.len() >= TRACKED_IPS && !self.per_ip.contains_key(&ip) {
            return false;
        }
        let n = self.per_ip.entry(ip).or_insert(0);
        if *n >= PER_IP_PER_SECOND {
            return false;
        }
        *n += 1;
        self.total += 1;
        true
    }
}

/// Binds `addr` and answers Binding requests on a dedicated thread until `shutdown`.
pub fn spawn(addr: SocketAddr, shutdown: Arc<AtomicBool>) -> std::io::Result<SocketAddr> {
    let socket = UdpSocket::bind(addr)?;
    socket.set_read_timeout(Some(POLL))?;
    let local = socket.local_addr()?;
    std::thread::Builder::new()
        .name("nmp-stun".into())
        .spawn(move || {
            let mut buf = [0u8; 548];
            let mut out = Vec::with_capacity(48);
            let mut limiter = Limiter::new();
            while !shutdown.load(Ordering::Relaxed) {
                let (n, from) = match socket.recv_from(&mut buf) {
                    Ok(r) => r,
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
                        warn!("STUN receive error: {e}");
                        continue;
                    }
                };
                let Some(txid) = parse_binding_request(&buf[..n]) else {
                    continue;
                };
                if !limiter.allow(from.ip(), Instant::now()) {
                    debug!(%from, "STUN rate limit");
                    continue;
                }
                binding_response(&txid, from, &mut out);
                let _ = socket.send_to(&out, from);
            }
        })?;
    info!(%local, "STUN server for the video chat started");
    Ok(local)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_binding_requests_with_the_xored_source_address() {
        let txid = [7u8; 12];
        let mut req = Vec::new();
        req.extend_from_slice(&BINDING_REQUEST.to_be_bytes());
        req.extend_from_slice(&0u16.to_be_bytes());
        req.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
        req.extend_from_slice(&txid);
        assert_eq!(parse_binding_request(&req), Some(txid));
        assert_eq!(parse_binding_request(&req[..19]), None);
        let mut other = req.clone();
        other[1] = 0x11; // not a Binding request
        assert_eq!(parse_binding_request(&other), None);
        assert_eq!(parse_binding_request(b"NM\x05\x04garbage-audio-pkt"), None);

        // RFC 8489 encoding: 192.0.2.1:32853 -> port 0xA147, address e1 12 a6 43.
        let mut out = Vec::new();
        binding_response(&txid, "192.0.2.1:32853".parse().unwrap(), &mut out);
        assert_eq!(out.len(), 32);
        assert_eq!(&out[0..2], &BINDING_SUCCESS.to_be_bytes());
        assert_eq!(&out[2..4], &12u16.to_be_bytes());
        assert_eq!(&out[8..20], &txid);
        assert_eq!(&out[24..32], &[0, 1, 0xA1, 0x47, 0xE1, 0x12, 0xA6, 0x43]);
        binding_response(&txid, "[2001:db8::1]:1".parse().unwrap(), &mut out);
        assert_eq!(out.len(), 44);
    }

    #[test]
    fn limiter_caps_each_ip_and_the_total() {
        let mut l = Limiter::new();
        let now = Instant::now();
        let a: IpAddr = "10.0.0.1".parse().unwrap();
        let allowed = (0..50).filter(|_| l.allow(a, now)).count();
        assert_eq!(allowed, PER_IP_PER_SECOND as usize);
        let mut total = allowed;
        for i in 0..255u8 {
            total += (0..PER_IP_PER_SECOND)
                .filter(|_| l.allow(IpAddr::from([10, 1, 0, i]), now))
                .count();
        }
        assert_eq!(total, GLOBAL_PER_SECOND as usize);
        assert!(l.allow(a, now + Duration::from_secs(1)), "new window");
    }
}
