//! Loudness measurement for the soundcheck.
//!
//! During a soundcheck every musician plays normally for a few seconds; each track's
//! loudness is measured and the gain that brings it to [`TARGET_LOUDNESS`] is sent
//! to the musician's client (its "Input gain", also the console's GAIN knob). It is
//! one shot ("learn then freeze"): no gain ever moves while the band plays.
//!
//! The measure is K-weighted (ITU-R BS.1770, the filter of LUFS meters at 48 kHz) so
//! a bass, a voice and a guitar are compared roughly as the ear hears them, and gated
//! so silences between phrases do not lower it. Real-time safe: a few float operations
//! per sample, no allocation (the engine feeds it inside its tick).

use crate::audio::{FRAME_SIZE, SAMPLE_RATE};

/// Loudness every track is brought to (K-weighted, ≈ dBFS RMS for typical
/// instruments: peaks around -8 dBFS, comfortable headroom).
pub const TARGET_LOUDNESS: f32 = -20.0;
/// Input gain range of the clients (dB).
pub const MIN_GAIN_DB: f32 = -40.0;
pub const MAX_GAIN_DB: f32 = 24.0;
/// Frames quieter than this (K-weighted mean square, dB) are not playing.
const GATE_DB: f32 = -55.0;
/// Peaks at or above this (dBFS) mean the signal clipped somewhere.
const CLIP_DB: f32 = -0.5;
/// [`CLIP_DB`] as an amplitude, for the CLIP lights of the consoles.
pub const CLIP_PEAK: f32 = 0.944;
/// A gain above this boosts the noise of the chain too: better raise the hardware gain.
const LOW_GAIN_DB: f32 = 18.0;
/// Less playing than this cannot be trusted.
const MIN_ACTIVE_S: f32 = 1.5;

/// Soundcheck findings (bit flags, also on the wire).
pub const WARN_CLIP: u8 = 0b001;
pub const WARN_LOW: u8 = 0b010;
pub const WARN_NO_SIGNAL: u8 = 0b100;

/// Biquad, transposed direct form II.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Biquad {
    const fn new(b: [f32; 3], a: [f32; 2]) -> Self {
        Self { b, a, z: [0.0; 2] }
    }

    /// Butterworth low-pass at `cutoff` Hz (below half of `rate`).
    pub(crate) fn lowpass(cutoff: f32, rate: f32) -> Self {
        let w = std::f32::consts::TAU * (cutoff / rate).min(0.49);
        let alpha = w.sin() * std::f32::consts::FRAC_1_SQRT_2;
        let (cos, a0) = (w.cos(), 1.0 + alpha);
        let b = (1.0 - cos) / (2.0 * a0);
        Self::new([b, 2.0 * b, b], [-2.0 * cos / a0, (1.0 - alpha) / a0])
    }

    pub(crate) fn reset(&mut self) {
        self.z = [0.0; 2];
    }

    #[inline]
    pub(crate) fn process(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// BS.1770 K-weighting at 48 kHz: high shelf (head) then high-pass (RLB).
#[derive(Debug, Clone, Copy)]
struct KWeighting {
    shelf: Biquad,
    highpass: Biquad,
}

impl Default for KWeighting {
    fn default() -> Self {
        Self {
            shelf: Biquad::new(
                [1.535_124_9, -2.691_696_2, 1.198_392_8],
                [-1.690_659_3, 0.732_480_8],
            ),
            highpass: Biquad::new([1.0, -2.0, 1.0], [-1.990_047_5, 0.990_072_3]),
        }
    }
}

/// What a soundcheck measured on one track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measurement {
    /// Gated K-weighted loudness (dB); `None` when the track barely played.
    pub loudness_db: Option<f32>,
    pub peak_db: f32,
    pub active_s: f32,
}

/// Gated loudness of one track over a soundcheck.
#[derive(Debug, Clone, Copy)]
pub struct LoudnessMeter {
    k: KWeighting,
    sum: f64,
    active_frames: u32,
    peak: f32,
}

impl Default for LoudnessMeter {
    fn default() -> Self {
        Self {
            k: KWeighting::default(),
            sum: 0.0,
            active_frames: 0,
            peak: 0.0,
        }
    }
}

impl LoudnessMeter {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Feeds one network frame of this track (`FRAME_SIZE` samples): loudness and peak.
    /// Tests only: the server measures the loudness on the played stream and the peak
    /// on the received frames ([`feed_loudness`](Self::feed_loudness),
    /// [`feed_peak`](Self::feed_peak)), since playout can overshoot.
    #[cfg(test)]
    fn feed(&mut self, samples: impl Iterator<Item = f32>) {
        let mut peak = self.peak;
        self.feed_loudness(samples.inspect(|x| peak = peak.max(x.abs())));
        self.peak = peak;
    }

    /// Records the peak of samples as the musician sent them. Kept apart from the
    /// loudness when that is measured on the played stream: concealment and its
    /// declicking ramps can overshoot the sent signal and would read as clipping.
    pub fn feed_peak(&mut self, samples: impl Iterator<Item = f32>) {
        self.peak = samples.fold(self.peak, |p, x| p.max(x.abs()));
    }

    /// Feeds one frame of this track to the loudness only (consecutive frames: the
    /// K-weighting filters run across them).
    pub fn feed_loudness(&mut self, samples: impl Iterator<Item = f32>) {
        let mut sq = 0.0f32;
        let mut n = 0u32;
        for x in samples {
            let y = self.k.highpass.process(self.k.shelf.process(x));
            sq += y * y;
            n += 1;
        }
        if n == 0 {
            return;
        }
        let ms = sq / n as f32;
        if to_db(ms) >= GATE_DB {
            self.sum += ms as f64;
            self.active_frames += 1;
        }
    }

    pub fn measurement(&self) -> Measurement {
        let active_s = self.active_frames as f32 * FRAME_SIZE as f32 / SAMPLE_RATE as f32;
        let loudness_db = (active_s >= MIN_ACTIVE_S)
            .then(|| to_db((self.sum / self.active_frames as f64) as f32));
        Measurement {
            loudness_db,
            peak_db: 20.0 * self.peak.max(1e-6).log10(),
            active_s,
        }
    }
}

/// Outcome of a soundcheck for one track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Correction {
    /// New input gain of the client (dB), `None` = leave it (no usable signal).
    pub gain_db: Option<f32>,
    pub warnings: u8,
}

/// Gain that brings a track measured `m`, sent with `current_gain_db`, to the target.
pub fn correction(m: Measurement, current_gain_db: f32) -> Correction {
    let Some(loudness) = m.loudness_db else {
        return Correction {
            gain_db: None,
            warnings: WARN_NO_SIGNAL,
        };
    };
    let gain = (current_gain_db + TARGET_LOUDNESS - loudness).clamp(MIN_GAIN_DB, MAX_GAIN_DB);
    let mut warnings = 0;
    if m.peak_db >= CLIP_DB {
        warnings |= WARN_CLIP;
    }
    if gain > LOW_GAIN_DB {
        warnings |= WARN_LOW;
    }
    Correction {
        gain_db: Some(gain),
        warnings,
    }
}

fn to_db(power: f32) -> f32 {
    10.0 * power.max(1e-12).log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds `seconds` of a 1 kHz sine at `amp` (K-weighting is ~+0.7 dB at 1 kHz).
    fn sine(meter: &mut LoudnessMeter, amp: f32, seconds: f32) {
        let mut phase = 0.0f32;
        for _ in 0..(seconds * SAMPLE_RATE as f32 / FRAME_SIZE as f32) as usize {
            meter.feed((0..FRAME_SIZE).map(|_| {
                phase += std::f32::consts::TAU * 1000.0 / SAMPLE_RATE as f32;
                amp * phase.sin()
            }));
        }
    }

    #[test]
    fn brings_a_quiet_and_a_loud_track_to_the_target() {
        let (mut quiet, mut loud) = (LoudnessMeter::default(), LoudnessMeter::default());
        sine(&mut quiet, 0.01, 4.0); // ~ -43 dB RMS
        sine(&mut loud, 0.5, 4.0); // ~ -9 dB RMS
        let q = correction(quiet.measurement(), 0.0);
        let l = correction(loud.measurement(), 0.0);
        // A 1 kHz sine of amplitude A: RMS = A/√2, K-weighting adds ~0.7 dB.
        let expected = |amp: f32| TARGET_LOUDNESS - (20.0 * (amp / 2f32.sqrt()).log10() + 0.7);
        assert!((q.gain_db.unwrap() - expected(0.01)).abs() < 0.5, "{q:?}");
        assert!((l.gain_db.unwrap() - expected(0.5)).abs() < 0.5, "{l:?}");
        assert_eq!(
            q.warnings, WARN_LOW,
            "+23 dB of digital gain: raise the hardware gain"
        );
        assert_eq!(l.warnings, 0);
        // The current gain is taken into account: the result is absolute.
        let again = correction(quiet.measurement(), 6.0);
        assert!(
            (again.gain_db.unwrap() - (q.gain_db.unwrap() + 6.0).min(MAX_GAIN_DB)).abs() < 1e-3
        );
    }

    #[test]
    fn silence_and_clipping_are_reported() {
        let mut m = LoudnessMeter::default();
        sine(&mut m, 0.0, 4.0);
        assert_eq!(
            correction(m.measurement(), 0.0),
            Correction {
                gain_db: None,
                warnings: WARN_NO_SIGNAL
            }
        );
        let mut hot = LoudnessMeter::default();
        sine(&mut hot, 1.0, 3.0);
        assert!(correction(hot.measurement(), 0.0).warnings & WARN_CLIP != 0);
    }
}
