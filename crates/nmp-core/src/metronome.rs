//! Sample-accurate metronome.
//!
//! The server renders the click *into the mix stream* so every musician hears it
//! aligned with the other players, with no dependency on local clocks.
//! The generator is pure (no I/O, no allocation) so it can also run on the client
//! later, e.g. for a latency-compensated local click (see docs/ARCHITECTURE.md).

use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;

/// User-facing settings (also the JSON body of the web API).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MetronomeSettings {
    pub enabled: bool,
    /// Beats per minute, clamped to [`Metronome::MIN_BPM`, `Metronome::MAX_BPM`].
    pub bpm: f32,
    /// Beats per bar; beat 0 is accented. Clamped to 1..=16.
    pub beats_per_bar: u8,
    /// Linear click volume, 0.0..=1.0.
    pub volume: f32,
}

impl Default for MetronomeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            bpm: 120.0,
            beats_per_bar: 4,
            volume: 0.5,
        }
    }
}

impl MetronomeSettings {
    /// Returns a copy with every field clamped to its valid range.
    pub fn sanitized(self) -> Self {
        Self {
            enabled: self.enabled,
            bpm: if self.bpm.is_finite() {
                self.bpm.clamp(Metronome::MIN_BPM, Metronome::MAX_BPM)
            } else {
                120.0
            },
            beats_per_bar: self.beats_per_bar.clamp(1, 16),
            volume: if self.volume.is_finite() {
                self.volume.clamp(0.0, 1.0)
            } else {
                0.5
            },
        }
    }
}

/// Click generator.
pub struct Metronome {
    settings: MetronomeSettings,
    sample_rate: f32,
    /// Position inside the current beat, in samples (fractional to avoid tempo drift).
    pos_in_beat: f64,
    beat: u8,
}

impl Metronome {
    pub const MIN_BPM: f32 = 20.0;
    pub const MAX_BPM: f32 = 300.0;
    /// Length of a click in seconds.
    const CLICK_LEN_S: f32 = 0.03;
    const ACCENT_HZ: f32 = 1_600.0;
    const BEAT_HZ: f32 = 1_000.0;

    pub fn new(sample_rate: u32, settings: MetronomeSettings) -> Self {
        Self {
            settings: settings.sanitized(),
            sample_rate: sample_rate as f32,
            pos_in_beat: 0.0,
            beat: 0,
        }
    }

    pub fn settings(&self) -> MetronomeSettings {
        self.settings
    }

    /// Applies new settings. Turning the metronome on restarts at the bar's first beat.
    pub fn set_settings(&mut self, settings: MetronomeSettings) {
        let settings = settings.sanitized();
        if settings.enabled && !self.settings.enabled {
            self.pos_in_beat = 0.0;
            self.beat = 0;
        }
        if self.beat >= settings.beats_per_bar {
            self.beat = 0;
        }
        self.settings = settings;
    }

    /// Index of the current beat in the bar (0 = downbeat).
    pub fn current_beat(&self) -> u8 {
        self.beat
    }

    /// Adds the click signal into `out` (mono). Does nothing when disabled.
    pub fn render_add(&mut self, out: &mut [f32]) {
        if !self.settings.enabled {
            return;
        }
        let samples_per_beat = self.sample_rate as f64 * 60.0 / self.settings.bpm as f64;
        let click_len = (Self::CLICK_LEN_S * self.sample_rate) as f64;
        for o in out.iter_mut() {
            if self.pos_in_beat < click_len {
                let t = self.pos_in_beat as f32 / self.sample_rate;
                let freq = if self.beat == 0 {
                    Self::ACCENT_HZ
                } else {
                    Self::BEAT_HZ
                };
                // Exponentially decaying sine burst: short, percussive, easy to hear.
                let env = (-t * 150.0).exp();
                *o += self.settings.volume * env * (TAU * freq * t).sin();
            }
            self.pos_in_beat += 1.0;
            if self.pos_in_beat >= samples_per_beat {
                self.pos_in_beat -= samples_per_beat;
                self.beat = (self.beat + 1) % self.settings.beats_per_bar;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_metronome_is_silent() {
        let mut m = Metronome::new(48_000, MetronomeSettings::default());
        let mut buf = [0.0f32; 256];
        m.render_add(&mut buf);
        assert!(buf.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn clicks_on_every_beat_with_correct_spacing() {
        let settings = MetronomeSettings {
            enabled: true,
            bpm: 120.0, // 0.5 s per beat = 24_000 samples
            beats_per_bar: 4,
            volume: 1.0,
        };
        let mut m = Metronome::new(48_000, settings);
        let mut buf = vec![0.0f32; 48_000 * 2];
        m.render_add(&mut buf);
        // Detect click onsets: first non-zero sample after a long silent stretch.
        let onsets: Vec<usize> = (1..buf.len())
            .filter(|&i| buf[i] != 0.0 && buf[i.saturating_sub(100)..i].iter().all(|&s| s == 0.0))
            .collect();
        // sin(0) = 0, so each click becomes audible one sample after the beat boundary.
        assert_eq!(onsets, vec![1, 24_001, 48_001, 72_001]);
        assert_eq!(m.current_beat(), 0); // 4 beats elapsed -> back to downbeat
    }

    #[test]
    fn sanitizes_out_of_range_values() {
        let s = MetronomeSettings {
            enabled: true,
            bpm: 5_000.0,
            beats_per_bar: 0,
            volume: f32::NAN,
        }
        .sanitized();
        assert_eq!(
            (s.bpm, s.beats_per_bar, s.volume),
            (Metronome::MAX_BPM, 1, 0.5)
        );
    }
}
