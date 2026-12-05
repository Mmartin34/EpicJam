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

use std::fmt;

/// Magic bytes identifying our datagrams.
pub const MAGIC: [u8; 2] = *b"NM";
/// Protocol version; bump on any incompatible change.
pub const VERSION: u8 = 1;
/// Upper bound for a datagram, kept below a typical 1500-byte MTU to avoid IP fragmentation.
pub const MAX_PACKET_SIZE: usize = 1400;
/// Maximum length of a client display name, in bytes.
pub const MAX_NAME_LEN: usize = 32;

/// Hello flag: the client wants its own signal in its return mix (used for latency probes).
pub const FLAG_SELF_MONITOR: u8 = 0b0000_0001;

const HEADER_LEN: usize = 4;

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
            _ => return None,
        })
    }
}

/// Reason sent by the server when it refuses a client.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    ServerFull = 1,
    Unknown = 255,
}

/// A decoded datagram. Borrowed variants point into the receive buffer.
#[derive(Debug, Clone, PartialEq)]
pub enum Packet<'a> {
    /// Client -> server: join request.
    Hello { flags: u8, name: &'a str },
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
    /// Client -> server: RTT probe. Also reports the last measured RTT for monitoring.
    Ping {
        token: u32,
        client_time_us: u64,
        last_rtt_us: u32,
    },
    /// Server -> client: echo of a ping.
    Pong { client_time_us: u64 },
    /// Client -> server: graceful leave.
    Bye { token: u32 },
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
            } => {
                out.push(Kind::Ping as u8);
                out.extend_from_slice(&token.to_le_bytes());
                out.extend_from_slice(&client_time_us.to_le_bytes());
                out.extend_from_slice(&last_rtt_us.to_le_bytes());
            }
            Packet::Pong { client_time_us } => {
                out.push(Kind::Pong as u8);
                out.extend_from_slice(&client_time_us.to_le_bytes());
            }
            Packet::Bye { token } => {
                out.push(Kind::Bye as u8);
                out.extend_from_slice(&token.to_le_bytes());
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
                let flags = r.u8()?;
                let len = r.u8()? as usize;
                let name =
                    std::str::from_utf8(r.bytes(len)?).map_err(|_| ProtocolError::InvalidUtf8)?;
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
            },
            Kind::Pong => Packet::Pong {
                client_time_us: r.u64()?,
            },
            Kind::Bye => Packet::Bye { token: r.u32()? },
        };
        Ok(packet)
    }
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
        });
        roundtrip(Packet::Pong { client_time_us: 99 });
        roundtrip(Packet::Bye { token: 7 });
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
    fn rejects_garbage() {
        assert_eq!(Packet::decode(b"NM"), Err(ProtocolError::TooShort));
        assert_eq!(Packet::decode(b"XX\x01\x01"), Err(ProtocolError::BadMagic));
        assert_eq!(
            Packet::decode(b"NM\x09\x01"),
            Err(ProtocolError::UnsupportedVersion(9))
        );
        assert_eq!(
            Packet::decode(b"NM\x01\x63"),
            Err(ProtocolError::UnknownKind(0x63))
        );
        // Truncated Welcome must not panic.
        assert_eq!(
            Packet::decode(b"NM\x01\x02\x01\x02"),
            Err(ProtocolError::TooShort)
        );
    }
}
