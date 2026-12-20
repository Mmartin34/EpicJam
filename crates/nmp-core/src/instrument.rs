//! Instrument a musician plays on each track, chosen in the client and shown on the
//! server console's strips.
//!
//! On the wire it is one byte per track at the end of `Ping` (see
//! [`crate::protocol::Packet::Ping`]); the web panel maps [`Instrument::key`] to a
//! picture. Wire values are fixed forever: give a new instrument the next free value, never
//! renumber (its place in [`Instrument::ALL`], the menu order, is free). An unknown value (from a newer client) reads as [`Instrument::None`].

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
    KickDrum = 16,
    SnareDrum = 17,
    Toms = 18,
    Overheads = 19,
}

impl Instrument {
    /// Every instrument, in menu order (`None` first).
    pub const ALL: [Self; 20] = [
        Self::None,
        Self::Voice,
        Self::ElectricGuitar,
        Self::AcousticGuitar,
        Self::Bass,
        Self::GuitarVoice,
        Self::Drums,
        Self::KickDrum,
        Self::SnareDrum,
        Self::Toms,
        Self::Overheads,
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
        Self::ALL
            .into_iter()
            .find(|i| i.to_wire() == v)
            .unwrap_or_default()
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
            Self::KickDrum => "kick-drum",
            Self::SnareDrum => "snare-drum",
            Self::Toms => "toms",
            Self::Overheads => "overheads",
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

    /// What stands for several instruments mixed into one track: the instrument they all
    /// are, the whole kit for pieces of it, guitar and voice, else `Other`. Inputs
    /// without an instrument do not count; `None` when none has one.
    pub fn of_mix(inputs: impl IntoIterator<Item = Self>) -> Self {
        use Instrument::*;
        let mut inputs = inputs.into_iter().filter(|i| *i != None);
        let Option::Some(first) = inputs.next() else {
            return None;
        };
        let (mut same, mut kit) = (true, first.is_drum_kit());
        let (mut guitar, mut voice, mut rest) = (false, false, false);
        for i in std::iter::once(first).chain(inputs) {
            same &= i == first;
            kit &= i.is_drum_kit();
            match i {
                ElectricGuitar | AcousticGuitar => guitar = true,
                Voice => voice = true,
                GuitarVoice => (guitar, voice) = (true, true),
                _ => rest = true,
            }
        }
        if same {
            first
        } else if kit {
            Drums
        } else if guitar && voice && !rest {
            GuitarVoice
        } else {
            Other
        }
    }

    /// The drum kit or one of its pieces.
    fn is_drum_kit(self) -> bool {
        matches!(
            self,
            Self::Drums | Self::KickDrum | Self::SnareDrum | Self::Toms | Self::Overheads
        )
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
            Self::KickDrum => "Kick drum",
            Self::SnareDrum => "Snare drum",
            Self::Toms => "Toms",
            Self::Overheads => "Overheads",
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
        let mut values: Vec<u8> = Instrument::ALL.iter().map(|i| i.to_wire()).collect();
        values.sort_unstable();
        assert!(values.into_iter().eq(0..20), "each value once, no gap");
        // Fixed forever: clients and servers of other versions use them.
        assert_eq!(Instrument::Drums.to_wire(), 6);
        assert_eq!(Instrument::Other.to_wire(), 15);
        for inst in Instrument::ALL {
            assert_eq!(Instrument::from_wire(inst.to_wire()), inst);
            if inst != Instrument::None {
                assert_eq!(Instrument::from_key(inst.key()), Some(inst));
            }
        }
        assert_eq!(Instrument::from_wire(200), Instrument::None);
        assert_eq!(Instrument::from_key("kazoo"), None);
    }

    #[test]
    fn a_mix_is_named_after_what_it_contains() {
        use Instrument::*;
        for (inputs, expected) in [
            (&[][..], None),
            (&[None, None], None),
            (&[None, Bass, None], Bass),
            (&[KickDrum], KickDrum),
            (&[Voice, Voice], Voice),
            (&[KickDrum, SnareDrum, Toms, Overheads, Overheads], Drums),
            (&[Voice, None, AcousticGuitar], GuitarVoice),
            (&[ElectricGuitar, GuitarVoice], GuitarVoice),
            (&[ElectricGuitar, AcousticGuitar], Other),
            (&[ElectricGuitar, Voice, Bass], Other),
            (&[KickDrum, Voice], Other),
        ] {
            assert_eq!(
                Instrument::of_mix(inputs.iter().copied()),
                expected,
                "{inputs:?}"
            );
        }
    }
}
