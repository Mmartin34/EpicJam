//! "You hear": the volumes this musician gives to the others and to what the server plays.
//!
//! They are kept by name, not by session: the same person is heard the same way at the
//! next rehearsal. The server only knows sessions, so [`HearPrefs::compose`] translates
//! them for the band present (see `nmp_core::hear`).

use nmp_core::hear::{BandMember, HearMember, Level, Source, MAX_GAIN};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Fader, place and mute of one strip.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Volume {
    /// Fader, linear gain 0 (silence) ..= [`MAX_GAIN`].
    pub gain: f32,
    /// -1 = left .. +1 = right.
    pub pan: f32,
    pub mute: bool,
}

impl Default for Volume {
    fn default() -> Self {
        Self {
            gain: 1.0,
            pan: 0.0,
            mute: false,
        }
    }
}

impl Volume {
    /// What is heard with it. The settings file may hold anything.
    pub fn level(self) -> Level {
        let or = |v: f32, other: f32| if v.is_finite() { v } else { other };
        Level {
            gain: if self.mute {
                0.0
            } else {
                or(self.gain, 1.0).clamp(0.0, MAX_GAIN)
            },
            pan: or(self.pan, 0.0).clamp(-1.0, 1.0),
        }
    }
}

/// Every volume the musician chose, saved with the settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HearPrefs {
    /// By user name; the second volume is for a musician who sends two tracks. Only those
    /// that were changed.
    musicians: BTreeMap<String, [Volume; 2]>,
    /// Indexed by [`Source`].
    sources: [Volume; Source::COUNT],
}

impl HearPrefs {
    pub fn musician(&self, name: &str) -> [Volume; 2] {
        self.musicians.get(name).copied().unwrap_or_default()
    }

    pub fn set_musician(&mut self, name: &str, volumes: [Volume; 2]) {
        if volumes == [Volume::default(); 2] {
            self.musicians.remove(name);
        } else {
            self.musicians.insert(name.to_owned(), volumes);
        }
    }

    pub fn source(&self, source: Source) -> Volume {
        self.sources[source as usize]
    }

    pub fn source_mut(&mut self, source: Source) -> &mut Volume {
        &mut self.sources[source as usize]
    }

    /// Everything at 0 dB again: the musicians `present` and the sources. Those who are
    /// away keep their volume: the musician cannot see what they would lose.
    pub fn reset<'a>(&mut self, present: impl Iterator<Item = &'a str>) {
        for name in present {
            self.musicians.remove(name);
        }
        self.sources = Default::default();
    }

    pub fn source_gains(&self) -> [f32; Source::COUNT] {
        self.sources.map(|v| v.level().gain)
    }

    /// Entries of a `Packet::Hear` for the musicians of a `Packet::Band`, written in `out`.
    /// Those left at 0 dB are not named.
    pub fn compose(&self, band: &[u8], out: &mut Vec<u8>) {
        out.clear();
        for m in BandMember::decode_all(band) {
            let member = HearMember {
                id: m.id,
                tracks: self.musician(m.name).map(Volume::level),
            };
            if !member.is_default() {
                member.encode(out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn band(members: &[(u16, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        for &(id, name) in members {
            BandMember {
                id,
                split: false,
                muted: false,
                levels: [-10.0; 2],
                instruments: [0; 2],
                name,
            }
            .encode(&mut out);
        }
        out
    }

    fn quiet(gain: f32) -> [Volume; 2] {
        let v = Volume {
            gain,
            ..Volume::default()
        };
        [v, Volume::default()]
    }

    #[test]
    fn a_musician_is_found_again_under_another_session() {
        let mut prefs = HearPrefs::default();
        prefs.set_musician("ann", quiet(0.5));
        let mut out = Vec::new();
        for id in [3, 9] {
            prefs.compose(&band(&[(1, "bob"), (id, "ann")]), &mut out);
            let got: Vec<_> = HearMember::decode_all(&out).collect();
            assert_eq!(got.len(), 1, "bob is at 0 dB: not named");
            assert_eq!((got[0].id, got[0].tracks[0].gain), (id, 0.5));
        }
        prefs.compose(&band(&[(1, "bob")]), &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn volumes_are_kept_in_the_settings_and_only_when_changed() {
        let mut prefs = HearPrefs::default();
        prefs.set_musician("ann", quiet(0.5));
        prefs.set_musician("bob", quiet(1.0));
        prefs.source_mut(Source::Metronome).mute = true;
        let saved = serde_json::to_string(&prefs).unwrap();
        assert!(!saved.contains("bob"));
        let back: HearPrefs = serde_json::from_str(&saved).unwrap();
        assert_eq!(back, prefs);
        assert_eq!(back.source_gains(), [1.0, 1.0, 1.0, 0.0]);
        assert_eq!(
            serde_json::from_str::<HearPrefs>("{}").unwrap(),
            HearPrefs::default()
        );
    }

    #[test]
    fn a_reset_spares_the_absent() {
        let mut prefs = HearPrefs::default();
        prefs.set_musician("ann", quiet(0.5));
        prefs.set_musician("bob", quiet(0.2));
        prefs.source_mut(Source::Drums).gain = 0.0;
        prefs.reset(["ann"].into_iter());
        assert_eq!(prefs.musician("ann"), [Volume::default(); 2]);
        assert_eq!(prefs.musician("bob"), quiet(0.2));
        assert_eq!(prefs.source(Source::Drums), Volume::default());
    }

    #[test]
    fn a_damaged_file_is_never_loud() {
        let wild = Volume {
            gain: f32::INFINITY,
            pan: f32::NAN,
            mute: false,
        };
        assert_eq!(wild.level(), Level::default());
        let loud = Volume { gain: 90.0, ..wild };
        assert_eq!(loud.level().gain, MAX_GAIN);
        assert_eq!(Volume { mute: true, ..loud }.level().gain, 0.0);
    }
}
