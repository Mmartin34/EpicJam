//! "You hear": the personal mix of each musician.
//!
//! Every listener has their own volume (and place) for each musician's track and for
//! each source of the server ([`Source`]): it changes nothing for the others, nor for the
//! recording. The server tells its clients who plays ([`BandMember`], in
//! `Packet::Band`); a client answers with the volumes it wants ([`HearMember`], in
//! `Packet::Hear`).
//!
//! `Hear` always carries the whole choice and is repeated with the pings: a lost one is
//! repaired by the next, without acknowledgement. A musician it does not name is heard
//! at 0 dB. Entries are read straight from the datagram: the server allocates nothing.

use crate::protocol::ProtocolError;

/// Loudest personal volume: +6 dB.
pub const MAX_GAIN: f32 = 2.0;
/// Musicians named in one packet: it always fits in a datagram. The next ones are heard
/// at 0 dB.
pub const MAX_MEMBERS: usize = 32;

/// `Packet::Hear` flag: the listener's own signal comes back in the mix, delayed by the
/// network (to test the link).
pub const HEAR_MYSELF: u8 = 0b0000_0001;

/// `Packet::Band` flags.
pub const BAND_YOU_ARE_MUTED: u8 = 0b0000_0001;
pub const BAND_DRUMS_PLAYING: u8 = 0b0000_0010;
pub const BAND_SEQUENCE_LOADED: u8 = 0b0000_0100;
pub const BAND_METRONOME_ON: u8 = 0b0000_1000;

/// What the server itself plays in the mixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Drums = 0,
    Sequence = 1,
    SequenceClick = 2,
    Metronome = 3,
}

impl Source {
    pub const COUNT: usize = 4;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Drums,
        Self::Sequence,
        Self::SequenceClick,
        Self::Metronome,
    ];
}

/// Volume and place of one track for one listener.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Level {
    /// Linear, 0.0..=[`MAX_GAIN`].
    pub gain: f32,
    /// -1 left .. +1 right.
    pub pan: f32,
}

impl Default for Level {
    fn default() -> Self {
        Self {
            gain: 1.0,
            pan: 0.0,
        }
    }
}

/// Steps of a gain of 1 on the wire.
const GAIN_STEPS: f32 = 16_384.0;
const PAN_STEPS: f32 = 100.0;

/// Volume on the wire. Not a number: silence, never a burst.
pub fn gain_to_wire(gain: f32) -> u16 {
    // A NaN goes through `clamp`, and is 0 as an integer.
    (gain.clamp(0.0, MAX_GAIN) * GAIN_STEPS).round() as u16
}

pub fn gain_from_wire(v: u16) -> f32 {
    (v as f32 / GAIN_STEPS).min(MAX_GAIN)
}

/// Meter level on the wire: half dB below full scale, 255 = silence.
pub fn level_to_wire(dbfs: f32) -> u8 {
    // A NaN gives 0 here, hence the test.
    if dbfs.is_nan() {
        return u8::MAX;
    }
    (-2.0 * dbfs).round().clamp(0.0, 255.0) as u8
}

/// dBFS, -infinity for silence.
pub fn level_from_wire(v: u8) -> f32 {
    if v == u8::MAX {
        f32::NEG_INFINITY
    } else {
        v as f32 / -2.0
    }
}

/// How a listener hears one musician.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HearMember {
    /// `client_id` of the musician.
    pub id: u16,
    /// Of each track; the second one only matters for a musician who sends two.
    pub tracks: [Level; 2],
}

impl HearMember {
    const WIRE_LEN: usize = 8;

    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.id.to_le_bytes());
        for t in self.tracks {
            out.extend_from_slice(&gain_to_wire(t.gain).to_le_bytes());
            out.push((t.pan.clamp(-1.0, 1.0) * PAN_STEPS).round() as i8 as u8);
        }
    }

    /// Entries of a `Packet::Hear`, every value in its range.
    pub fn decode_all(members: &[u8]) -> impl Iterator<Item = Self> + '_ {
        let (entries, _) = members.as_chunks::<{ Self::WIRE_LEN }>();
        entries.iter().take(MAX_MEMBERS).map(|e| {
            let track = |b: &[u8]| Level {
                gain: gain_from_wire(u16::from_le_bytes([b[0], b[1]])),
                pan: (b[2] as i8 as f32 / PAN_STEPS).clamp(-1.0, 1.0),
            };
            Self {
                id: u16::from_le_bytes([e[0], e[1]]),
                tracks: [track(&e[2..5]), track(&e[5..8])],
            }
        })
    }

    /// Same as not being named.
    pub fn is_default(&self) -> bool {
        self.tracks == [Level::default(); 2]
    }
}

/// A musician, as told to the others.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BandMember<'a> {
    /// `client_id` of their session.
    pub id: u16,
    /// They send two tracks, each with its own volume.
    pub split: bool,
    /// Muted for everyone by an admin.
    pub muted: bool,
    /// Level of each track as received (dBFS), before the listener's volume.
    pub levels: [f32; 2],
    /// `Instrument` wire values.
    pub instruments: [u8; 2],
    pub name: &'a str,
}

const MEMBER_SPLIT: u8 = 0b01;
const MEMBER_MUTED: u8 = 0b10;

impl<'a> BandMember<'a> {
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.id.to_le_bytes());
        let split = if self.split { MEMBER_SPLIT } else { 0 };
        let muted = if self.muted { MEMBER_MUTED } else { 0 };
        out.push(split | muted);
        out.extend_from_slice(&self.levels.map(level_to_wire));
        out.extend_from_slice(&self.instruments);
        let name = crate::protocol::truncate_utf8(self.name, crate::protocol::MAX_NAME_LEN);
        out.push(name.len() as u8);
        out.extend_from_slice(name.as_bytes());
    }

    /// Entries of a `Packet::Band`; ends at the first one that cannot be read.
    pub fn decode_all(members: &'a [u8]) -> impl Iterator<Item = Self> + 'a {
        let mut r = crate::protocol::Reader::new(members);
        std::iter::from_fn(move || Self::decode(&mut r).ok()).take(MAX_MEMBERS)
    }

    fn decode(r: &mut crate::protocol::Reader<'a>) -> Result<Self, ProtocolError> {
        let id = r.u16()?;
        let flags = r.u8()?;
        Ok(Self {
            id,
            split: flags & MEMBER_SPLIT != 0,
            muted: flags & MEMBER_MUTED != 0,
            levels: r.array::<2>()?.map(level_from_wire),
            instruments: r.array()?,
            name: r.name()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::TAG_LEN;
    use crate::protocol::{Packet, MAX_NAME_LEN, MAX_PACKET_SIZE};

    #[test]
    fn volumes_survive_the_wire_and_stay_in_range() {
        let ann = HearMember {
            id: 7,
            tracks: [
                Level {
                    gain: 0.5,
                    pan: -0.4,
                },
                Level::default(),
            ],
        };
        let wild = HearMember {
            id: 8,
            tracks: [
                Level {
                    gain: 50.0,
                    pan: 9.0,
                },
                Level {
                    gain: f32::NAN,
                    pan: f32::NAN,
                },
            ],
        };
        let mut bytes = Vec::new();
        ann.encode(&mut bytes);
        wild.encode(&mut bytes);
        let got: Vec<_> = HearMember::decode_all(&bytes).collect();
        assert_eq!(got[0], ann);
        assert!(!ann.is_default());
        assert_eq!((got[1].tracks[0].gain, got[1].tracks[0].pan), (2.0, 1.0));
        assert_eq!((got[1].tracks[1].gain, got[1].tracks[1].pan), (0.0, 0.0));
        // Hostile bytes: nothing above +6 dB, nothing beyond the sides.
        for m in HearMember::decode_all(&[0xFF; 80]).chain(HearMember::decode_all(&[0x80; 80])) {
            for t in m.tracks {
                assert!((0.0..=MAX_GAIN).contains(&t.gain) && t.pan.abs() <= 1.0);
            }
        }
        assert_eq!(HearMember::decode_all(&bytes[..12]).count(), 1, "cut short");
    }

    #[test]
    fn levels_survive_the_wire() {
        for db in [0.0, -6.5, -100.0] {
            assert_eq!(level_from_wire(level_to_wire(db)), db);
        }
        assert_eq!(level_from_wire(level_to_wire(3.0)), 0.0);
        for silence in [f32::NEG_INFINITY, f32::NAN, -400.0] {
            assert_eq!(level_from_wire(level_to_wire(silence)), f32::NEG_INFINITY);
        }
    }

    #[test]
    fn a_full_band_fits_in_one_datagram() {
        let name = "é".repeat(MAX_NAME_LEN / 2);
        let member = BandMember {
            id: 1,
            split: true,
            muted: true,
            levels: [-6.0, f32::NEG_INFINITY],
            instruments: [1, 5],
            name: &name,
        };
        let (mut band, mut hear) = (Vec::new(), Vec::new());
        for id in 0..MAX_MEMBERS as u16 {
            BandMember { id, ..member }.encode(&mut band);
            HearMember {
                id,
                tracks: Default::default(),
            }
            .encode(&mut hear);
        }
        let got: Vec<_> = BandMember::decode_all(&band).collect();
        assert_eq!(got.len(), MAX_MEMBERS);
        assert_eq!(got[1], member);
        let mut out = Vec::new();
        for packet in [
            Packet::Band {
                flags: BAND_YOU_ARE_MUTED,
                sources: [255; Source::COUNT],
                members: &band,
            },
            Packet::Hear {
                token: 1,
                seq: 2,
                flags: HEAR_MYSELF,
                sources: [gain_to_wire(1.0); Source::COUNT],
                members: &hear,
            },
        ] {
            packet.encode(&mut out).unwrap();
            assert!(out.len() + TAG_LEN <= MAX_PACKET_SIZE, "{}", out.len());
            assert_eq!(Packet::decode(&out), Ok(packet));
        }
        // Cut anywhere, it is read up to there, without a panic.
        for n in 0..band.len().min(100) {
            assert!(BandMember::decode_all(&band[..n]).count() <= 2);
        }
    }
}
