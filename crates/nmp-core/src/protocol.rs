//! Binary UDP wire protocol.
//!
//! Every datagram starts with a 4-byte header:
//!
//! ```text
//! +------+------+---------+------+------------------+
//! | 'N'  | 'M'  | version | kind | kind-specific... |
//! +------+------+---------+------+------------------+
//! ```
//!
//! All integers are little-endian. Decoding is zero-copy: [`Packet`] borrows the
//! receive buffer, so the hot path does not allocate.
//!
//! Design notes:
//! - Plain UDP, no retransmission: a late audio packet is worthless, so reliability
//!   is handled by the jitter buffer (concealment), not by the transport.
//! - The client always speaks first. Its NAT/ISP router then creates a mapping that
//!   lets server replies through, so no port forwarding is needed on the musician side.
//! - A random session `token` identifies the client independently of its address, so
//!   a NAT rebinding (new public port) does not kill the session.
//! - Joining is authenticated (see [`crate::auth`]):
//!   `Hello(user)` -> `Challenge(salt, nonce)` -> `Auth(user, nonce, hmac)` -> `Welcome`.
//!   The password never travels. The nonce is a stateless server cookie, so the
//!   server keeps no per-handshake state (nothing to flood), and `Hello` is padded to
//!   [`HELLO_MIN_LEN`] so a spoofed one is never answered with more bytes than it has.
//! - Every client -> server `Audio`, `Ping`, `Bye`, `DiagRequest` and `DiagResult`
//!   ends with an [`auth::TAG_LEN`] byte tag ([`auth::packet_tag`] under the session
//!   key): the token only routes, the tag proves the sender. Server -> client packets
//!   carry no tag.
//! - Link adaptation (see [`crate::link`]): the receiver of each direction picks the
//!   mode it wants. The client asks for its downlink mode in `Ping`; the server
//!   answers with the uplink mode in `Pong`, which also carries the server clock so
//!   the client can measure the queuing of each direction separately.
//! - Diagnosis (see [`crate::diag`]): `DiagRequest` starts a measurement or fetches
//!   the server's figures (`DiagReport`); `DiagResult` hands the complete report
//!   to the server for its web panel. `DiagRequest` is padded so the report is never
//!   larger than the request.
//!
//! [`auth::TAG_LEN`]: crate::auth::TAG_LEN
//! [`auth::packet_tag`]: crate::auth::packet_tag

use crate::auth::{self, Key, MAC_LEN, NONCE_LEN, SALT_LEN, TAG_LEN};
use crate::diag::ServerDiag;
use std::fmt;

/// Magic bytes identifying our datagrams.
pub const MAGIC: [u8; 2] = *b"NM";
/// Protocol version; bump on any incompatible change (v3: stereo return mix,
/// v4: stereo uplink, stateless authenticated handshake, tagged client packets,
/// v5: adaptive ADPCM link modes, server clock in Pong, latency diagnosis).
pub const VERSION: u8 = 5;
/// Upper bound for a datagram, kept below a typical 1500-byte MTU to avoid IP fragmentation.
pub const MAX_PACKET_SIZE: usize = 1400;
/// Maximum length of a client display name, in bytes.
pub const MAX_NAME_LEN: usize = 32;
/// UDP port the server listens on by default; clients assume it when none is given.
pub const DEFAULT_AUDIO_PORT: u16 = 7400;

/// Appends [`DEFAULT_AUDIO_PORT`] to a server address typed without a port.
///
/// Accepts `host`, `host:port`, `1.2.3.4`, `[::1]` and `[::1]:port`. A bare IPv6
/// address without brackets is returned unchanged (its colons are ambiguous).
pub fn with_default_port(addr: &str) -> String {
    let addr = addr.trim();
    let has_port = if let Some(rest) = addr.strip_prefix('[') {
        rest.split_once(']')
            .is_some_and(|(_, tail)| tail.starts_with(':'))
    } else {
        // Any colon: either `host:port`, or an unbracketed IPv6 address (left alone).
        addr.contains(':')
    };
    if has_port || addr.is_empty() {
        addr.to_owned()
    } else {
        format!("{addr}:{DEFAULT_AUDIO_PORT}")
    }
}

/// Hello flag: the client wants its own signal in its return mix (used for latency probes).
pub const FLAG_SELF_MONITOR: u8 = 0b0000_0001;
/// Minimum `Hello` size (zero-padded): at least as large as the `Challenge` reply,
/// so the server cannot be used to amplify a spoofed request.
pub const HELLO_MIN_LEN: usize = 64;

const HEADER_LEN: usize = 4;
/// Minimum `DiagRequest` size before its tag: never smaller than the `DiagReport`
/// it may trigger (no amplification).
pub const DIAG_REQUEST_LEN: usize = HEADER_LEN + ServerDiag::WIRE_LEN;

/// Packet type discriminant (4th header byte).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Hello = 1,
    Welcome = 2,
    Reject = 3,
    Audio = 4,
    Ping = 5,
    Pong = 6,
    Bye = 7,
    Challenge = 8,
    Auth = 9,
    DiagRequest = 10,
    DiagReport = 11,
    DiagResult = 12,
}

impl Kind {
    fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => Self::Hello,
            2 => Self::Welcome,
            3 => Self::Reject,
            4 => Self::Audio,
            5 => Self::Ping,
            6 => Self::Pong,
            7 => Self::Bye,
            8 => Self::Challenge,
            9 => Self::Auth,
            10 => Self::DiagRequest,
            11 => Self::DiagReport,
            12 => Self::DiagResult,
            _ => return None,
        })
    }
}

/// Reason sent by the server when it refuses a client.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    ServerFull = 1,
    /// Unknown user or wrong password (deliberately not distinguished).
    BadCredentials = 2,
    Unknown = 255,
}

/// A decoded datagram. Borrowed variants point into the receive buffer.
#[derive(Debug, Clone, PartialEq)]
pub enum Packet<'a> {
    /// Client -> server: join request. `name` is the user name (also displayed).
    Hello { flags: u8, name: &'a str },
    /// Server -> client: prove you know the password of `name`.
    Challenge {
        salt: [u8; SALT_LEN],
        nonce: [u8; NONCE_LEN],
    },
    /// Client -> server: `mac = HMAC(derive_key(password, salt), nonce)`. Repeats the
    /// user and flags because the server keeps no handshake state.
    Auth {
        flags: u8,
        name: &'a str,
        nonce: [u8; NONCE_LEN],
        mac: [u8; MAC_LEN],
    },
    /// Server -> client: join accepted. The token must be echoed in subsequent packets.
    Welcome {
        token: u32,
        client_id: u16,
        sample_rate: u32,
        frame_size: u16,
    },
    /// Server -> client: join refused.
    Reject { reason: RejectReason },
    /// Both directions: one encoded audio frame.
    Audio {
        token: u32,
        seq: u32,
        codec: u8,
        payload: &'a [u8],
    },
    /// Client -> server: RTT probe. Also reports the last measured RTT for monitoring
    /// and the downlink mode the client wants (`LinkMode` wire value).
    Ping {
        token: u32,
        client_time_us: u64,
        last_rtt_us: u32,
        down_mode: u8,
    },
    /// Server -> client: echo of a ping, with the server clock (µs since its start)
    /// and the uplink mode the server wants.
    Pong {
        client_time_us: u64,
        server_time_us: u64,
        up_mode: u8,
    },
    /// Client -> server: graceful leave.
    Bye { token: u32 },
    /// Client -> server: `start` = begin a diagnosis (reset the server's counters),
    /// otherwise = send me your figures (`DiagReport`). Padded to [`DIAG_REQUEST_LEN`].
    DiagRequest { token: u32, start: bool },
    /// Server -> client: encoded [`ServerDiag`].
    DiagReport { report: &'a [u8] },
    /// Client -> server: encoded [`crate::diag::LatencyReport`], shown in the web panel.
    DiagResult { token: u32, report: &'a [u8] },
}

/// Errors returned by [`Packet::decode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    TooShort,
    BadMagic,
    UnsupportedVersion(u8),
    UnknownKind(u8),
    InvalidUtf8,
    TooLarge,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => write!(f, "packet too short"),
            Self::BadMagic => write!(f, "bad magic"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported protocol version {v}"),
            Self::UnknownKind(k) => write!(f, "unknown packet kind {k}"),
            Self::InvalidUtf8 => write!(f, "invalid utf-8 in name"),
            Self::TooLarge => write!(f, "packet exceeds MAX_PACKET_SIZE"),
        }
    }
}

impl std::error::Error for ProtocolError {}

impl<'a> Packet<'a> {
    /// Serializes the packet into `out` (cleared first). Reusing `out` avoids allocations.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), ProtocolError> {
        out.clear();
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        match self {
            Packet::Hello { flags, name } => {
                out.push(Kind::Hello as u8);
                out.push(*flags);
                // Truncate on a char boundary so the receiver always gets valid UTF-8.
                let name = truncate_utf8(name, MAX_NAME_LEN);
                out.push(name.len() as u8);
                out.extend_from_slice(name.as_bytes());
                out.resize(out.len().max(HELLO_MIN_LEN), 0);
            }
            Packet::Welcome {
                token,
                client_id,
                sample_rate,
                frame_size,
            } => {
                out.push(Kind::Welcome as u8);
                out.extend_from_slice(&token.to_le_bytes());
                out.extend_from_slice(&client_id.to_le_bytes());
                out.extend_from_slice(&sample_rate.to_le_bytes());
                out.extend_from_slice(&frame_size.to_le_bytes());
            }
            Packet::Reject { reason } => {
                out.push(Kind::Reject as u8);
                out.push(*reason as u8);
            }
            Packet::Audio {
                token,
                seq,
                codec,
                payload,
            } => {
                out.push(Kind::Audio as u8);
                out.extend_from_slice(&token.to_le_bytes());
                out.extend_from_slice(&seq.to_le_bytes());
                out.push(*codec);
                out.extend_from_slice(payload);
            }
            Packet::Ping {
                token,
                client_time_us,
                last_rtt_us,
                down_mode,
            } => {
                out.push(Kind::Ping as u8);
                out.extend_from_slice(&token.to_le_bytes());
                out.extend_from_slice(&client_time_us.to_le_bytes());
                out.extend_from_slice(&last_rtt_us.to_le_bytes());
                out.push(*down_mode);
            }
            Packet::Pong {
                client_time_us,
                server_time_us,
                up_mode,
            } => {
                out.push(Kind::Pong as u8);
                out.extend_from_slice(&client_time_us.to_le_bytes());
                out.extend_from_slice(&server_time_us.to_le_bytes());
                out.push(*up_mode);
            }
            Packet::Bye { token } => {
                out.push(Kind::Bye as u8);
                out.extend_from_slice(&token.to_le_bytes());
            }
            Packet::DiagRequest { token, start } => {
                out.push(Kind::DiagRequest as u8);
                out.extend_from_slice(&token.to_le_bytes());
                out.push(u8::from(*start));
                out.resize(out.len().max(DIAG_REQUEST_LEN), 0);
            }
            Packet::DiagReport { report } => {
                out.push(Kind::DiagReport as u8);
                out.extend_from_slice(report);
            }
            Packet::DiagResult { token, report } => {
                out.push(Kind::DiagResult as u8);
                out.extend_from_slice(&token.to_le_bytes());
                out.extend_from_slice(report);
            }
            Packet::Challenge { salt, nonce } => {
                out.push(Kind::Challenge as u8);
                out.extend_from_slice(salt);
                out.extend_from_slice(nonce);
            }
            Packet::Auth {
                flags,
                name,
                nonce,
                mac,
            } => {
                out.push(Kind::Auth as u8);
                out.push(*flags);
                let name = truncate_utf8(name, MAX_NAME_LEN);
                out.push(name.len() as u8);
                out.extend_from_slice(name.as_bytes());
                out.extend_from_slice(nonce);
                out.extend_from_slice(mac);
            }
        }
        if out.len() > MAX_PACKET_SIZE {
            return Err(ProtocolError::TooLarge);
        }
        Ok(())
    }

    /// Parses a datagram without copying its payload.
    pub fn decode(buf: &'a [u8]) -> Result<Packet<'a>, ProtocolError> {
        if buf.len() < HEADER_LEN {
            return Err(ProtocolError::TooShort);
        }
        if buf[0..2] != MAGIC {
            return Err(ProtocolError::BadMagic);
        }
        if buf[2] != VERSION {
            return Err(ProtocolError::UnsupportedVersion(buf[2]));
        }
        let kind = Kind::from_u8(buf[3]).ok_or(ProtocolError::UnknownKind(buf[3]))?;
        let mut r = Reader::new(&buf[HEADER_LEN..]);
        let packet = match kind {
            Kind::Hello => {
                if buf.len() < HELLO_MIN_LEN {
                    return Err(ProtocolError::TooShort);
                }
                let flags = r.u8()?;
                let name = r.name()?;
                Packet::Hello { flags, name }
            }
            Kind::Welcome => Packet::Welcome {
                token: r.u32()?,
                client_id: r.u16()?,
                sample_rate: r.u32()?,
                frame_size: r.u16()?,
            },
            Kind::Reject => Packet::Reject {
                reason: match r.u8()? {
                    1 => RejectReason::ServerFull,
                    2 => RejectReason::BadCredentials,
                    _ => RejectReason::Unknown,
                },
            },
            Kind::Audio => Packet::Audio {
                token: r.u32()?,
                seq: r.u32()?,
                codec: r.u8()?,
                payload: r.rest(),
            },
            Kind::Ping => Packet::Ping {
                token: r.u32()?,
                client_time_us: r.u64()?,
                last_rtt_us: r.u32()?,
                down_mode: r.u8()?,
            },
            Kind::Pong => Packet::Pong {
                client_time_us: r.u64()?,
                server_time_us: r.u64()?,
                up_mode: r.u8()?,
            },
            Kind::Bye => Packet::Bye { token: r.u32()? },
            Kind::DiagRequest => {
                if buf.len() < DIAG_REQUEST_LEN {
                    return Err(ProtocolError::TooShort);
                }
                Packet::DiagRequest {
                    token: r.u32()?,
                    start: r.u8()? != 0,
                }
            }
            Kind::DiagReport => Packet::DiagReport { report: r.rest() },
            Kind::DiagResult => Packet::DiagResult {
                token: r.u32()?,
                report: r.rest(),
            },
            Kind::Challenge => Packet::Challenge {
                salt: r.array()?,
                nonce: r.array()?,
            },
            Kind::Auth => Packet::Auth {
                flags: r.u8()?,
                name: r.name()?,
                nonce: r.array()?,
                mac: r.array()?,
            },
        };
        Ok(packet)
    }
}

/// True for the client packet kinds that carry a session tag (`Audio`, `Ping`, `Bye`,
/// `DiagRequest`, `DiagResult`).
pub fn is_session_packet(datagram: &[u8]) -> bool {
    datagram.get(3).is_some_and(|&k| {
        [
            Kind::Audio,
            Kind::Ping,
            Kind::Bye,
            Kind::DiagRequest,
            Kind::DiagResult,
        ]
        .iter()
        .any(|kind| *kind as u8 == k)
    })
}

/// Session token of a client -> server session packet.
pub fn session_token(packet: &Packet<'_>) -> Option<u32> {
    match *packet {
        Packet::Audio { token, .. }
        | Packet::Ping { token, .. }
        | Packet::Bye { token }
        | Packet::DiagRequest { token, .. }
        | Packet::DiagResult { token, .. } => Some(token),
        _ => None,
    }
}

/// Appends the session tag to an encoded client packet (see module docs).
pub fn seal(packet: &mut Vec<u8>, session_key: &Key) -> Result<(), ProtocolError> {
    let tag = auth::packet_tag(session_key, packet);
    packet.extend_from_slice(&tag);
    if packet.len() > MAX_PACKET_SIZE {
        return Err(ProtocolError::TooLarge);
    }
    Ok(())
}

/// Splits a tagged client datagram into `(packet, tag)`. The packet must then be
/// decoded, and its tag checked with [`auth::verify_tag`] once the session is known.
pub fn split_tag(datagram: &[u8]) -> Option<(&[u8], &[u8])> {
    let n = datagram.len().checked_sub(TAG_LEN)?;
    (n >= HEADER_LEN).then(|| datagram.split_at(n))
}

/// Returns the longest prefix of `s` that fits in `max` bytes without splitting a char.
fn truncate_utf8(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Minimal bounds-checked little-endian cursor.
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        let end = self.pos.checked_add(n).ok_or(ProtocolError::TooShort)?;
        let slice = self.buf.get(self.pos..end).ok_or(ProtocolError::TooShort)?;
        self.pos = end;
        Ok(slice)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], ProtocolError> {
        Ok(self.bytes(N)?.try_into().expect("length checked"))
    }

    fn u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.bytes(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, ProtocolError> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32, ProtocolError> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64, ProtocolError> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    /// Length-prefixed UTF-8 user name.
    fn name(&mut self) -> Result<&'a str, ProtocolError> {
        let len = self.u8()? as usize;
        if len > MAX_NAME_LEN {
            return Err(ProtocolError::TooLarge);
        }
        std::str::from_utf8(self.bytes(len)?).map_err(|_| ProtocolError::InvalidUtf8)
    }

    fn rest(&mut self) -> &'a [u8] {
        let rest = &self.buf[self.pos..];
        self.pos = self.buf.len();
        rest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(p: Packet<'_>) {
        let mut buf = Vec::new();
        p.encode(&mut buf).unwrap();
        assert_eq!(Packet::decode(&buf).unwrap(), p);
    }

    #[test]
    fn all_packets_roundtrip() {
        roundtrip(Packet::Hello {
            flags: FLAG_SELF_MONITOR,
            name: "guitar",
        });
        roundtrip(Packet::Welcome {
            token: 42,
            client_id: 3,
            sample_rate: 48_000,
            frame_size: 128,
        });
        roundtrip(Packet::Reject {
            reason: RejectReason::ServerFull,
        });
        roundtrip(Packet::Audio {
            token: 7,
            seq: u32::MAX,
            codec: 1,
            payload: &[1, 2, 3],
        });
        roundtrip(Packet::Ping {
            token: 7,
            client_time_us: 123_456_789,
            last_rtt_us: 15_000,
            down_mode: 3,
        });
        roundtrip(Packet::Pong {
            client_time_us: 99,
            server_time_us: 1_000_001,
            up_mode: 0,
        });
        roundtrip(Packet::Bye { token: 7 });
        roundtrip(Packet::DiagRequest {
            token: 7,
            start: true,
        });
        roundtrip(Packet::DiagReport { report: &[1; 52] });
        roundtrip(Packet::DiagResult {
            token: 7,
            report: &[2; 136],
        });
        roundtrip(Packet::Challenge {
            salt: [1; 16],
            nonce: [2; 16],
        });
        roundtrip(Packet::Auth {
            flags: FLAG_SELF_MONITOR,
            name: "keys",
            nonce: [3; 16],
            mac: [4; 32],
        });
        roundtrip(Packet::Reject {
            reason: RejectReason::BadCredentials,
        });
    }

    #[test]
    fn hello_is_padded_and_short_hellos_are_refused() {
        let mut buf = Vec::new();
        Packet::Hello {
            flags: 0,
            name: "a",
        }
        .encode(&mut buf)
        .unwrap();
        assert_eq!(
            buf.len(),
            HELLO_MIN_LEN,
            "no amplification: Hello >= Challenge"
        );
        let mut challenge = Vec::new();
        Packet::Challenge {
            salt: [0; SALT_LEN],
            nonce: [0; NONCE_LEN],
        }
        .encode(&mut challenge)
        .unwrap();
        assert!(challenge.len() <= HELLO_MIN_LEN);
        assert_eq!(Packet::decode(&buf[..20]), Err(ProtocolError::TooShort));
    }

    #[test]
    fn sealed_packets_split_and_verify() {
        let key = [9u8; 32];
        let mut buf = Vec::new();
        Packet::Bye { token: 5 }.encode(&mut buf).unwrap();
        seal(&mut buf, &key).unwrap();
        let (packet, tag) = split_tag(&buf).unwrap();
        assert_eq!(Packet::decode(packet), Ok(Packet::Bye { token: 5 }));
        assert!(auth::verify_tag(&key, packet, tag));
        assert!(split_tag(&buf[..6]).is_none());
    }

    #[test]
    fn diag_and_pong_replies_are_never_larger_than_their_requests() {
        let mut req = Vec::new();
        Packet::DiagRequest {
            token: 1,
            start: false,
        }
        .encode(&mut req)
        .unwrap();
        let mut report = Vec::new();
        ServerDiag::default().encode(&mut report);
        let mut reply = Vec::new();
        Packet::DiagReport { report: &report }
            .encode(&mut reply)
            .unwrap();
        assert!(reply.len() <= req.len());
        assert_eq!(Packet::decode(&req[..20]), Err(ProtocolError::TooShort));

        let mut ping = Vec::new();
        Packet::Ping {
            token: 1,
            client_time_us: 0,
            last_rtt_us: 0,
            down_mode: 0,
        }
        .encode(&mut ping)
        .unwrap();
        let mut pong = Vec::new();
        Packet::Pong {
            client_time_us: 0,
            server_time_us: 0,
            up_mode: 0,
        }
        .encode(&mut pong)
        .unwrap();
        assert!(pong.len() <= ping.len());
        assert!(is_session_packet(&req) && !is_session_packet(&reply));
    }

    #[test]
    fn hello_name_is_truncated_on_char_boundary() {
        let long = "é".repeat(40); // 80 bytes
        let mut buf = Vec::new();
        Packet::Hello {
            flags: 0,
            name: &long,
        }
        .encode(&mut buf)
        .unwrap();
        match Packet::decode(&buf).unwrap() {
            Packet::Hello { name, .. } => assert_eq!(name.len(), MAX_NAME_LEN),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn default_port_is_added_only_when_missing() {
        assert_eq!(with_default_port("jam.example.com"), "jam.example.com:7400");
        assert_eq!(with_default_port(" 10.0.0.2 "), "10.0.0.2:7400");
        assert_eq!(with_default_port("10.0.0.2:9000"), "10.0.0.2:9000");
        assert_eq!(with_default_port("[::1]"), "[::1]:7400");
        assert_eq!(with_default_port("[::1]:9000"), "[::1]:9000");
        assert_eq!(with_default_port("::1"), "::1");
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(Packet::decode(b"NM"), Err(ProtocolError::TooShort));
        assert_eq!(Packet::decode(b"XX\x01\x01"), Err(ProtocolError::BadMagic));
        // A v1 client gets a clean error instead of a garbled parse.
        assert_eq!(
            Packet::decode(b"NM\x01\x01"),
            Err(ProtocolError::UnsupportedVersion(1))
        );
        assert_eq!(
            Packet::decode(b"NM\x09\x01"),
            Err(ProtocolError::UnsupportedVersion(9))
        );
        assert_eq!(
            Packet::decode(&[b'N', b'M', VERSION, 0x63]),
            Err(ProtocolError::UnknownKind(0x63))
        );
        // Truncated Welcome must not panic.
        assert_eq!(
            Packet::decode(&[b'N', b'M', VERSION, 0x02, 0x01, 0x02]),
            Err(ProtocolError::TooShort)
        );
    }
}
