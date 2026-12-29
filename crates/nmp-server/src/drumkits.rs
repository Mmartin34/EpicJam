//! Drum kits of the drum machine, inside the executable (`drumkits/`, see its credits).
//!
//! A kit is decoded the first time someone chooses it, never on the audio thread, then
//! kept for good: the engine plays it by reference and has nothing to free.

use anyhow::{ensure, Context, Result};
use nmp_core::audio::SAMPLE_RATE;
use nmp_core::drums::DrumKit;
use serde::{Deserialize, Serialize};
use std::sync::{Mutex, OnceLock};

/// Kits offered by the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KitId {
    #[default]
    Rock,
    Studio,
    Brushes,
    Electro,
}

impl KitId {
    pub const ALL: [Self; 4] = [Self::Rock, Self::Studio, Self::Brushes, Self::Electro];

    /// (recording, index) of the kit.
    fn files(self) -> (&'static [u8], &'static str) {
        macro_rules! kit {
            ($name:literal) => {
                (
                    include_bytes!(concat!("../drumkits/", $name, ".flac")),
                    include_str!(concat!("../drumkits/", $name, ".txt")),
                )
            };
        }
        match self {
            Self::Rock => kit!("rock"),
            Self::Studio => kit!("studio"),
            Self::Brushes => kit!("brushes"),
            Self::Electro => kit!("electro"),
        }
    }
}

/// The kit, decoded on first use (a fraction of a second): call it from a blocking
/// thread, never from the engine.
pub fn load(id: KitId) -> Result<&'static DrumKit> {
    static KITS: [OnceLock<DrumKit>; KitId::ALL.len()] =
        [const { OnceLock::new() }; KitId::ALL.len()];
    /// Two requests at once decode a kit only once.
    static DECODING: Mutex<()> = Mutex::new(());

    let slot = &KITS[id as usize];
    if let Some(kit) = slot.get() {
        return Ok(kit);
    }
    let _one = DECODING.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(kit) = slot.get() {
        return Ok(kit);
    }
    let kit = decode(id).with_context(|| format!("drum kit {id:?}"))?;
    Ok(slot.get_or_init(|| kit))
}

fn decode(id: KitId) -> Result<DrumKit> {
    let (flac, index) = id.files();
    let mut reader = claxon::FlacReader::new(flac)?;
    let info = reader.streaminfo();
    ensure!(
        (info.sample_rate, info.channels, info.bits_per_sample) == (SAMPLE_RATE, 1, 16),
        "expected mono 48 kHz 16 bit"
    );
    let mut pcm = Vec::with_capacity(info.samples.unwrap_or(0) as usize);
    for s in reader.samples() {
        pcm.push(s? as i16);
    }
    Ok(DrumKit::new(pcm, index)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nmp_core::audio::FRAME_SIZE;
    use nmp_core::drums::{DrumMachine, DrumSettings, Meter, Piece, Style};
    use nmp_core::dsp::peak;
    use nmp_core::loudness::LoudnessMeter;

    #[test]
    fn every_kit_plays_every_style_at_a_sane_level() {
        let mut wrong = Vec::new();
        for id in KitId::ALL {
            let kit = load(id).unwrap();
            assert!(std::ptr::eq(kit, load(id).unwrap()), "decoded once");
            for piece in [
                Piece::Crash,
                Piece::HatOpen,
                Piece::HatPedal,
                Piece::Ride,
                Piece::TomHigh,
                Piece::TomMid,
                Piece::TomLow,
                Piece::SideStick,
                Piece::RideBell,
            ] {
                assert!(kit.resolve(piece).is_some(), "{id:?} has no {piece:?}");
            }
            let with = |s: Style| Meter::ALL.map(|m| (s, m));
            let all = Style::ALL.into_iter().flat_map(with);
            for (style, meter) in all.filter(|&(s, m)| s.bars(m).is_some()) {
                let mut m = DrumMachine::new(3);
                m.set_kit(kit);
                m.set_settings(DrumSettings {
                    style,
                    meter,
                    fill_every: 4,
                    ..Default::default()
                });
                m.set_playing(true);
                // 20 s at 120 BPM: ten bars of 4/4, two fills.
                let mut out = vec![0.0f32; 20 * 2 * SAMPLE_RATE as usize];
                for tick in out.chunks_mut(2 * FRAME_SIZE) {
                    m.render_add(tick, 120.0);
                }
                let level = peak(&out);
                let mut loud = LoudnessMeter::default();
                for frame in out.chunks(2 * FRAME_SIZE) {
                    loud.feed_loudness(frame.iter().step_by(2).copied());
                }
                let loudness = loud.measurement().loudness_db.unwrap();
                println!("{id:?} {style:?} {meter:?}: peak {level:.2}, loudness {loudness:.1} dB");
                // Kick and snare together may just reach full scale: the mix is soft clipped.
                if !(0.1..1.1).contains(&level) {
                    wrong.push(format!("{id:?} {style:?} {meter:?}: {level}"));
                }
                if (style, meter) == (Style::Rock, Meter::FourFour) {
                    // Changing the kit must not change the level of the band.
                    assert!((loudness + 25.0).abs() < 2.0, "{id:?}: {loudness} dB");
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }
}
