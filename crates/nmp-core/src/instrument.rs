//! Instrument a musician plays on each track, chosen in the client and shown on the
//! server console's strips.
//!
//! On the wire it is one byte per track at the end of `Ping` (see
//! [`crate::protocol::Packet::Ping`]); the web panel maps [`Instrument::key`] to a
//! picture. Wire values are fixed forever: add new instruments at the end, never
//! renumber. An unknown value (from a newer client) reads as [`Instrument::None`].

/// What a track carries. `None` = not chosen (no picture).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Instrument {
    #[default]
    None = 0,
    Voice = 1,
    ElectricGuitar = 2,
    AcousticGuitar = 3,
    Bass = 4,
    GuitarVoice = 5,
    Drums = 6,
    Percussion = 7,
    Piano = 8,
    Keyboard = 9,
    Saxophone = 10,
    Brass = 11,
    Strings = 12,
    Winds = 13,
    Electronics = 14,
    Other = 15,
}

impl Instrument {
    /// Every instrument, in menu order (`None` first).
    pub const ALL: [Self; 16] = [
        Self::None,
        Self::Voice,
        Self::ElectricGuitar,
        Self::AcousticGuitar,
        Self::Bass,
        Self::GuitarVoice,
        Self::Drums,
        Self::Percussion,
        Self::Piano,
        Self::Keyboard,
        Self::Saxophone,
        Self::Brass,
        Self::Strings,
        Self::Winds,
        Self::Electronics,
        Self::Other,
    ];

    pub fn to_wire(self) -> u8 {
        self as u8
    }

    pub fn from_wire(v: u8) -> Self {
        Self::ALL.get(v as usize).copied().unwrap_or_default()
    }

    /// Stable identifier for the web panel (picture lookup) and the CLI; `""` for `None`.
    pub fn key(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Voice => "voice",
            Self::ElectricGuitar => "electric-guitar",
            Self::AcousticGuitar => "acoustic-guitar",
            Self::Bass => "bass",
            Self::GuitarVoice => "guitar-voice",
            Self::Drums => "drums",
            Self::Percussion => "percussion",
            Self::Piano => "piano",
            Self::Keyboard => "keyboard",
            Self::Saxophone => "saxophone",
            Self::Brass => "brass",
            Self::Strings => "strings",
            Self::Winds => "winds",
            Self::Electronics => "electronics",
            Self::Other => "other",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        let key = key.trim();
        Self::ALL.into_iter().find(|i| i.key() == key)
    }

    /// Display name.
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Not set",
            Self::Voice => "Voice",
            Self::ElectricGuitar => "Electric guitar",
            Self::AcousticGuitar => "Acoustic guitar",
            Self::Bass => "Bass",
            Self::GuitarVoice => "Guitar + voice",
            Self::Drums => "Drums",
            Self::Percussion => "Percussion",
            Self::Piano => "Piano",
            Self::Keyboard => "Keyboard / synth",
            Self::Saxophone => "Saxophone",
            Self::Brass => "Trumpet / brass",
            Self::Strings => "Violin / strings",
            Self::Winds => "Flute / winds",
            Self::Electronics => "DJ / electronics",
            Self::Other => "Other",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_and_key_round_trip_and_unknown_values_read_as_none() {
        for (i, inst) in Instrument::ALL.into_iter().enumerate() {
            assert_eq!(inst.to_wire() as usize, i, "ALL is in wire order");
            assert_eq!(Instrument::from_wire(inst.to_wire()), inst);
            if inst != Instrument::None {
                assert_eq!(Instrument::from_key(inst.key()), Some(inst));
            }
        }
        assert_eq!(Instrument::from_wire(200), Instrument::None);
        assert_eq!(Instrument::from_key("kazoo"), None);
    }
}
