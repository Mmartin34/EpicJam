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
//! - Every client -> server `Audio`, `Ping`, `Bye`, `DiagRequest`, `DiagResult` and
//!   `Hear` ends with an [`auth::TAG_LEN`] byte tag ([`auth::packet_tag`] under the session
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
//! - Local click: a client setting [`PING_LOCAL_CLICK`] gets [`ClickInfo`] (the beat
//!   grid on the server clock) a few times per second, only at its session address.
//! - Version notice (see [`VersionNotice`]): a `Hello` of another protocol version
//!   gets a tiny reply in a format frozen across versions, so the musician is told to
//!   change their client instead of getting no answer at all.
//! - Personal mix (see [`crate::hear`]): a client that sends `Hear` (the volumes its
//!   musician chose, sealed, repeated with the pings) gets `Band` (who plays, sealed) a few
//!   times per second. Both are unknown to older peers, which ignore them: no version bump.
//! - Fields may be appended at the end of a packet without a version bump when they
//!   are optional (decoders ignore trailing bytes and default missing ones): e.g. the
//!   instruments of `Ping`.
//!
//! [`auth::TAG_LEN`]: crate::auth::TAG_LEN
//! [`auth::packet_tag`]: crate::auth::packet_tag

use crate::auth::{self, Key, MAC_LEN, NONCE_LEN, SALT_LEN, TAG_LEN};
use crate::diag::ServerDiag;
use crate::hear::Source;
use std::fmt;

/// Magic bytes identifying our datagrams.
pub const MAGIC: [u8; 2] = *b"NM";
/// Protocol version; bump on any incompatible change (v3: stereo return mix,
/// v4: stereo uplink, stateless authenticated handshake, tagged client packets,
/// v5: adaptive ADPCM link modes, server clock in Pong, latency diagnosis,
/// v6: Ping flags (local click, return mix chosen by the client), ClickInfo,
/// v7: 64-sample frames (1.33 ms), drift / late ticks / frame packing in the diagnosis,
/// v8: silence frames (codecs 5 and 6, empty payload)).
pub const VERSION: u8 = 8;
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
/// Hello/Auth flag: the stereo uplink carries two independent mono tracks (e.g. voice
/// on the left channel, guitar on the right), each mixed with its own gain and pan.
/// Same bandwidth as a stereo uplink.
pub const FLAG_SPLIT_TRACKS: u8 = 0b0000_0010;
/// Hello/Auth flag: send this client the mono fold-down of its return mix (half the
/// downlink) instead of stereo. The client's choice; it can change it later in its
/// pings ([`PING_MONO_MIX`]).
pub const FLAG_MONO_MIX: u8 = 0b0000_0100;
/// Minimum `Hello` size (zero-padded): at least as large as the `Challenge` reply,
/// so the server cannot be used to amplify a spoofed request.
pub const HELLO_MIN_LEN: usize = 64;

const HEADER_LEN: usize = 4;
/// Minimum `DiagRequest` size before its tag: never smaller than the `DiagReport`
/// it may trigger (no amplification).
pub const DIAG_REQUEST_LEN: usize = HEADER_LEN + ServerDiag::WIRE_LEN;

/// Kind byte of `Hello` and of the [`VersionNotice`]: both frozen in every protocol
/// version, so that peers of different versions recognise each other's join attempt.
const HELLO_KIND: u8 = 1;
const VERSION_NOTICE_KIND: u8 = 0xFF;
/// Longest release name carried by a [`VersionNotice`].
const MAX_RELEASE_LEN: usize = 32;

/// Server's answer to a `Hello` of another protocol version. Its format never changes:
/// `'N' 'M' <server protocol version> 0xFF <len u8> <release, UTF-8>`. It is never
/// larger than the padded `Hello` it answers (no amplification).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionNotice<'a> {
    /// The server's protocol version ([`VERSION`] on its side).
    pub protocol: u8,
    /// The server's release, e.g. `0.6.0` (`crate::VERSION` on its side).
    pub release: &'a str,
}

impl<'a> VersionNotice<'a> {
    /// Protocol version of a `Hello` this build cannot read (another version), if
    /// `datagram` is one. Only padded `Hello`s qualify (all versions since v4 pad).
    pub fn foreign_hello(datagram: &[u8]) -> Option<u8> {
        (datagram.len() >= HELLO_MIN_LEN
            && datagram[0..2] == MAGIC
            && datagram[3] == HELLO_KIND
            && datagram[2] != VERSION)
            .then_some(datagram[2])
    }

    /// Writes the notice for this build into `out` (cleared first, no allocation
    /// within its capacity), at most `max_len` bytes: the size of the `Hello`.
    pub fn encode(release: &str, max_len: usize, out: &mut Vec<u8>) {
        let mut len = release
            .len()
            .min(MAX_RELEASE_LEN)
            .min(max_len.saturating_sub(HEADER_LEN + 1));
        while !release.is_char_boundary(len) {
            len -= 1;
        }
        out.clear();
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(VERSION_NOTICE_KIND);
        out.push(len as u8);
        out.extend_from_slice(&release.as_bytes()[..len]);
    }

    /// Reads a notice sent by a server of any protocol version.
    pub fn decode(datagram: &'a [u8]) -> Option<Self> {
        if datagram.len() < HEADER_LEN + 1
            || datagram[0..2] != MAGIC
            || datagram[3] != VERSION_NOTICE_KIND
        {
            return None;
        }
        let len = datagram[HEADER_LEN] as usize;
        let release = datagram.get(HEADER_LEN + 1..HEADER_LEN + 1 + len)?;
        Some(Self {
            protocol: datagram[2],
            release: std::str::from_utf8(release).ok()?,
        })
    }
}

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
    ClickInfo = 13,
    GainSet = 14,
    Soundcheck = 15,
    Closed = 16,
    Hear = 17,
    Band = 18,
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
            13 => Self::ClickInfo,
            14 => Self::GainSet,
            15 => Self::Soundcheck,
            16 => Self::Closed,
            17 => Self::Hear,
            18 => Self::Band,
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
        /// [`PING_LOCAL_CLICK`], [`PING_MONO_MIX`]: live client choices.
        flags: u8,
        /// The client's input gain of each track (see [`gain_to_wire`]), from
        /// which a soundcheck computes the new one.
        input_gains: [i16; 2],
        /// Sequence number of the last [`Packet::GainSet`] applied (acknowledgement).
        gain_ack: u8,
        /// Instrument of each track ([`crate::instrument::Instrument`] wire values).
        /// Optional at the end of the packet: a ping from an older client (without
        /// it) decodes as `[0; 2]`, and older servers ignore it, so no version bump.
        instruments: [u8; 2],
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
    /// Server -> client, only to clients asking for a local click ([`PING_LOCAL_CLICK`]):
    /// the metronome's beat grid on the server clock (see [`ClickInfo`]).
    ClickInfo(ClickInfo),
    /// Server -> client, sealed: set the input gain of each track ([`GAIN_UNCHANGED`]
    /// = leave it), after a soundcheck. Resent until the
    /// client acknowledges `seq` in its pings.
    GainSet { seq: u8, gains: [i16; 2] },
    /// Server -> client, sealed: soundcheck progress and results.
    Soundcheck(SoundcheckInfo),
    /// Server -> client, sealed: the server ended this session ([`CLOSED_KICKED`]...).
    /// Sealed so nobody can end a musician's session by spoofing it. Unknown to 0.5
    /// clients, which ignore it (no version bump).
    Closed { reason: u8 },
    /// Client -> server: how this musician wants to hear the others (see [`crate::hear`]).
    Hear {
        token: u32,
        /// Increasing: one overtaken on the way must not undo the next.
        seq: u32,
        /// [`crate::hear::HEAR_MYSELF`].
        flags: u8,
        /// Volume of each [`Source`] (`crate::hear::gain_to_wire`).
        sources: [u16; Source::COUNT],
        /// Encoded [`crate::hear::HearMember`]s.
        members: &'a [u8],
    },
    /// Server -> client, sealed, only to the clients that send `Hear`: who plays with this
    /// musician, and how loud.
    Band {
        /// `crate::hear::BAND_*`.
        flags: u8,
        /// Meter of each [`Source`] (`crate::hear::level_to_wire`).
        sources: [u8; Source::COUNT],
        /// Encoded [`crate::hear::BandMember`]s, without this musician.
        members: &'a [u8],
    },
}

/// [`Packet::Closed`] reasons.
pub const CLOSED_KICKED: u8 = 1;
/// The account was blocked or deleted.
pub const CLOSED_ACCOUNT: u8 = 2;
/// The same user joined from somewhere else.
pub const CLOSED_REPLACED: u8 = 3;
pub const CLOSED_SERVER_STOPPED: u8 = 4;
/// Nothing received from the client for too long.
pub const CLOSED_TIMEOUT: u8 = 5;

/// Text shown to the musician for a [`Packet::Closed`] reason.
pub fn closed_reason_text(reason: u8) -> &'static str {
    match reason {
        CLOSED_KICKED => "Disconnected by an admin",
        CLOSED_ACCOUNT => "Your account was blocked or removed by an admin",
        CLOSED_REPLACED => "You joined from another place with the same user",
        CLOSED_SERVER_STOPPED => "The server was stopped",
        CLOSED_TIMEOUT => "The server lost contact with this client",
        _ => "The server closed the session",
    }
}

/// Input gain on the wire: tenths of a dB.
pub fn gain_to_wire(db: f32) -> i16 {
    if db.is_finite() {
        (db * 10.0).round().clamp(-32_000.0, 32_000.0) as i16
    } else {
        -32_000
    }
}

pub fn gain_from_wire(v: i16) -> f32 {
    v as f32 / 10.0
}

/// [`Packet::GainSet`] value of a track whose gain must not change.
pub const GAIN_UNCHANGED: i16 = i16::MIN;

/// Soundcheck state sent to each client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundcheckInfo {
    /// [`SOUNDCHECK_RUNNING`], [`SOUNDCHECK_DONE`] or [`SOUNDCHECK_CANCELLED`].
    pub phase: u8,
    pub remaining_s: u8,
    /// Per track: gain change applied (wire units, [`GAIN_UNCHANGED`] = none).
    pub change: [i16; 2],
    /// Per track: `nmp_core::loudness::WARN_*` flags.
    pub warnings: [u8; 2],
}

pub const SOUNDCHECK_RUNNING: u8 = 1;
pub const SOUNDCHECK_DONE: u8 = 2;
pub const SOUNDCHECK_CANCELLED: u8 = 3;

/// Ping flag: the client plays the metronome click itself, ahead of time (see
/// [`ClickInfo`]); the server then leaves its click out of this client's mix.
pub const PING_LOCAL_CLICK: u8 = 0b0000_0001;
/// Ping flag: the client wants the mono fold-down of its return mix (else stereo).
pub const PING_MONO_MIX: u8 = 0b0000_0010;

/// Metronome beat grid sent to a client playing a latency-compensated local click.
///
/// Times are on the server clock (µs since its start, the clock of `Pong`): a beat is
/// "on time" when it lines up, in the server's mix, with the musicians' audio.
/// Sent only to an authenticated session's address, a few times per second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClickInfo {
    /// The click is audible (metronome on); else only the grid is sent.
    pub enabled: bool,
    /// Server time at which beat `beat_in_bar` starts in the mix.
    pub beat_server_us: u64,
    /// Beat period in nanoseconds (20 BPM = 3e9 fits a u32).
    pub period_ns: u32,
    pub beat_in_bar: u8,
    pub beats_per_bar: u8,
    /// Click level, 0..=255 for 0.0..=1.0.
    pub volume: u8,
    /// How long this client's audio waits on the server before being mixed (jitter
    /// buffer + tick alignment), µs: part of the compensation.
    pub server_wait_us: u32,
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
                flags,
                input_gains,
                gain_ack,
                instruments,
            } => {
                out.push(Kind::Ping as u8);
                out.extend_from_slice(&token.to_le_bytes());
                out.extend_from_slice(&client_time_us.to_le_bytes());
                out.extend_from_slice(&last_rtt_us.to_le_bytes());
                out.push(*down_mode);
                out.push(*flags);
                for g in input_gains {
                    out.extend_from_slice(&g.to_le_bytes());
                }
                out.push(*gain_ack);
                out.extend_from_slice(instruments);
            }
            Packet::GainSet { seq, gains } => {
                out.push(Kind::GainSet as u8);
                out.push(*seq);
                for g in gains {
                    out.extend_from_slice(&g.to_le_bytes());
                }
            }
            Packet::Soundcheck(s) => {
                out.push(Kind::Soundcheck as u8);
                out.push(s.phase);
                out.push(s.remaining_s);
                for c in s.change {
                    out.extend_from_slice(&c.to_le_bytes());
                }
                out.extend_from_slice(&s.warnings);
            }
            Packet::Closed { reason } => {
                out.push(Kind::Closed as u8);
                out.push(*reason);
            }
            Packet::Hear {
                token,
                seq,
                flags,
                sources,
                members,
            } => {
                out.push(Kind::Hear as u8);
                out.extend_from_slice(&token.to_le_bytes());
                out.extend_from_slice(&seq.to_le_bytes());
                out.push(*flags);
                for g in sources {
                    out.extend_from_slice(&g.to_le_bytes());
                }
                out.extend_from_slice(members);
            }
            Packet::Band {
                flags,
                sources,
                members,
            } => {
                out.push(Kind::Band as u8);
                out.push(*flags);
                out.extend_from_slice(sources);
                out.extend_from_slice(members);
            }
            Packet::ClickInfo(c) => {
                out.push(Kind::ClickInfo as u8);
                out.push(u8::from(c.enabled));
                out.push(c.beat_in_bar);
                out.push(c.beats_per_bar);
                out.push(c.volume);
                out.extend_from_slice(&c.beat_server_us.to_le_bytes());
                out.extend_from_slice(&c.period_ns.to_le_bytes());
                out.extend_from_slice(&c.server_wait_us.to_le_bytes());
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
                flags: r.u8()?,
                input_gains: [r.i16()?, r.i16()?],
                gain_ack: r.u8()?,
                // Absent in pings of clients older than the instrument choice.
                instruments: r.array().unwrap_or_default(),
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
            Kind::ClickInfo => {
                let (enabled, beat_in_bar, beats_per_bar, volume) =
                    (r.u8()? != 0, r.u8()?, r.u8()?, r.u8()?);
                Packet::ClickInfo(ClickInfo {
                    enabled,
                    beat_in_bar,
                    beats_per_bar,
                    volume,
                    beat_server_us: r.u64()?,
                    period_ns: r.u32()?,
                    server_wait_us: r.u32()?,
                })
            }
            Kind::GainSet => Packet::GainSet {
                seq: r.u8()?,
                gains: [r.i16()?, r.i16()?],
            },
            Kind::Soundcheck => Packet::Soundcheck(SoundcheckInfo {
                phase: r.u8()?,
                remaining_s: r.u8()?,
                change: [r.i16()?, r.i16()?],
                warnings: r.array()?,
            }),
            Kind::Closed => Packet::Closed { reason: r.u8()? },
            Kind::Hear => Packet::Hear {
                token: r.u32()?,
                seq: r.u32()?,
                flags: r.u8()?,
                sources: [r.u16()?, r.u16()?, r.u16()?, r.u16()?],
                members: r.rest(),
            },
            Kind::Band => Packet::Band {
                flags: r.u8()?,
                sources: r.array()?,
                members: r.rest(),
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
/// `DiagRequest`, `DiagResult`, `Hear`).
pub fn is_session_packet(datagram: &[u8]) -> bool {
    datagram.get(3).is_some_and(|&k| {
        [
            Kind::Audio,
            Kind::Ping,
            Kind::Bye,
            Kind::DiagRequest,
            Kind::DiagResult,
            Kind::Hear,
        ]
        .iter()
        .any(|kind| *kind as u8 == k)
    })
}

/// True for the server packet kinds that carry a session tag (`GainSet`, `Soundcheck`,
/// `Closed`, `Band`): they change what a musician sends or is told, so a spoofed one must
/// not be accepted.
pub fn is_sealed_server_packet(datagram: &[u8]) -> bool {
    datagram.get(3).is_some_and(|&k| {
        [Kind::GainSet, Kind::Soundcheck, Kind::Closed, Kind::Band]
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
        | Packet::DiagResult { token, .. }
        | Packet::Hear { token, .. } => Some(token),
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
pub(crate) fn truncate_utf8(s: &str, max: usize) -> &str {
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
pub(crate) struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        let end = self.pos.checked_add(n).ok_or(ProtocolError::TooShort)?;
        let slice = self.buf.get(self.pos..end).ok_or(ProtocolError::TooShort)?;
        self.pos = end;
        Ok(slice)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N], ProtocolError> {
        Ok(self.bytes(N)?.try_into().expect("length checked"))
    }

    pub(crate) fn u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.bytes(1)?[0])
    }
    pub(crate) fn u16(&mut self) -> Result<u16, ProtocolError> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn i16(&mut self) -> Result<i16, ProtocolError> {
        Ok(i16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32, ProtocolError> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64, ProtocolError> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    /// Length-prefixed UTF-8 user name.
    pub(crate) fn name(&mut self) -> Result<&'a str, ProtocolError> {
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
            flags: PING_LOCAL_CLICK,
            input_gains: [gain_to_wire(6.5), gain_to_wire(-12.0)],
            gain_ack: 7,
            instruments: [1, 5],
        });
        roundtrip(Packet::GainSet {
            seq: 8,
            gains: [gain_to_wire(3.0), GAIN_UNCHANGED],
        });
        roundtrip(Packet::Soundcheck(SoundcheckInfo {
            phase: SOUNDCHECK_DONE,
            remaining_s: 0,
            change: [gain_to_wire(-4.2), GAIN_UNCHANGED],
            warnings: [0, 4],
        }));
        roundtrip(Packet::ClickInfo(ClickInfo {
            enabled: true,
            beat_server_us: 12_345_678,
            period_ns: 500_000_000,
            beat_in_bar: 3,
            beats_per_bar: 4,
            volume: 128,
            server_wait_us: 6_000,
        }));
        roundtrip(Packet::Pong {
            client_time_us: 99,
            server_time_us: 1_000_001,
            up_mode: 0,
        });
        roundtrip(Packet::Bye { token: 7 });
        roundtrip(Packet::Hear {
            token: 7,
            seq: 12,
            flags: crate::hear::HEAR_MYSELF,
            sources: [16_384, 0, 1, 32_768],
            members: &[1; 16],
        });
        roundtrip(Packet::Band {
            flags: crate::hear::BAND_DRUMS_PLAYING,
            sources: [0, 12, 255, 40],
            members: &[],
        });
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
            flags: 0,
            input_gains: [0; 2],
            gain_ack: 0,
            instruments: [0; 2],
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
    fn pings_without_instruments_still_decode() {
        let mut ping = Vec::new();
        Packet::Ping {
            token: 3,
            client_time_us: 1,
            last_rtt_us: 2,
            down_mode: 0,
            flags: 0,
            input_gains: [0; 2],
            gain_ack: 4,
            instruments: [6, 0],
        }
        .encode(&mut ping)
        .unwrap();
        // A 0.5 client's ping: everything but the trailing instruments.
        let old = &ping[..ping.len() - 2];
        assert!(matches!(
            Packet::decode(old),
            Ok(Packet::Ping {
                gain_ack: 4,
                instruments: [0, 0],
                ..
            })
        ));
    }

    #[test]
    fn gains_on_the_wire_and_sealed_server_packets() {
        assert_eq!(gain_to_wire(-3.04), -30);
        assert_eq!(gain_from_wire(gain_to_wire(24.0)), 24.0);
        assert_ne!(gain_to_wire(f32::NEG_INFINITY), GAIN_UNCHANGED);
        let mut buf = Vec::new();
        Packet::GainSet {
            seq: 1,
            gains: [0, 0],
        }
        .encode(&mut buf)
        .unwrap();
        assert!(is_sealed_server_packet(&buf) && !is_session_packet(&buf));
        Packet::Band {
            flags: 0,
            sources: [255; 4],
            members: &[],
        }
        .encode(&mut buf)
        .unwrap();
        assert!(is_sealed_server_packet(&buf) && !is_session_packet(&buf));
        Packet::Closed {
            reason: CLOSED_KICKED,
        }
        .encode(&mut buf)
        .unwrap();
        assert!(is_sealed_server_packet(&buf) && !is_session_packet(&buf));
        assert_eq!(
            Packet::decode(&buf),
            Ok(Packet::Closed {
                reason: CLOSED_KICKED
            })
        );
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
    fn version_notice_answers_other_versions_only() {
        let mut hello = Vec::new();
        Packet::Hello {
            flags: 0,
            name: "ann",
        }
        .encode(&mut hello)
        .unwrap();
        assert_eq!(hello[3], HELLO_KIND, "Hello's kind byte is frozen");
        assert_eq!(VersionNotice::foreign_hello(&hello), None, "same version");
        hello[2] = VERSION + 1;
        assert_eq!(VersionNotice::foreign_hello(&hello), Some(VERSION + 1));
        assert_eq!(VersionNotice::foreign_hello(&hello[..20]), None, "unpadded");

        let mut out = Vec::new();
        VersionNotice::encode("0.7.0-ü", hello.len(), &mut out);
        assert!(out.len() <= hello.len(), "no amplification");
        // Read by a client of any version: the header's version is not checked.
        out[2] = 3;
        let n = VersionNotice::decode(&out).unwrap();
        assert_eq!((n.protocol, n.release), (3, "0.7.0-ü"));
        // Truncated at a character boundary when the Hello is short.
        VersionNotice::encode("0.7.0-ü", 12, &mut out);
        assert_eq!(VersionNotice::decode(&out).unwrap().release, "0.7.0-");
        assert_eq!(VersionNotice::decode(&out[..out.len() - 1]), None);
        // This build's own packets are never taken for a notice.
        assert_eq!(VersionNotice::decode(&hello), None);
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
