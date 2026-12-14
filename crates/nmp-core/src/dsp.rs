//! Small real-time-safe DSP helpers.

/// Smooth limiter: linear below `KNEE`, then a tanh curve that asymptotically
/// approaches ±1. Prevents harsh digital clipping when several loud musicians
/// sum up in the mix, without colouring normal-level signals.
#[inline]
pub fn soft_clip(x: f32) -> f32 {
    const KNEE: f32 = 0.8;
    const RANGE: f32 = 1.0 - KNEE;
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        x.signum() * (KNEE + RANGE * ((a - KNEE) / RANGE).tanh())
    }
}

/// Absolute peak of a buffer.
#[inline]
pub fn peak(buf: &[f32]) -> f32 {
    buf.iter().fold(0.0f32, |m, &s| m.max(s.abs()))
}

/// Converts a linear amplitude to dBFS, floored at -120 dB.
#[inline]
pub fn to_dbfs(amplitude: f32) -> f32 {
    if amplitude <= 1e-6 {
        -120.0
    } else {
        20.0 * amplitude.log10()
    }
}

/// Removes clicks at stream discontinuities (lost or skipped frames, resumption
/// after concealment) without adding latency: the step between the last output
/// sample and the first sample of the new frame is spread over a short
/// raised-cosine ramp, so the waveform stays continuous. Interleaved frames.
pub struct Declicker {
    channels: usize,
    tail: Vec<f32>,
    ramp: Vec<f32>,
}

impl Declicker {
    /// Ramp length in samples per channel (~1.3 ms at 48 kHz): long enough not to
    /// click, short enough to stay inaudible as a level change.
    pub const DEFAULT_FADE: usize = 64;

    pub fn new(channels: usize, fade: usize) -> Self {
        let channels = channels.max(1);
        // Weight 1 on the first sample, exactly 0 on the last one of the ramp, so a
        // ramp as long as the frame ends on the new signal.
        let span = fade.saturating_sub(1).max(1) as f32;
        let ramp = (0..fade)
            .map(|i| 0.5 * (1.0 + (std::f32::consts::PI * i as f32 / span).cos()))
            .collect();
        Self {
            channels,
            tail: vec![0.0; channels],
            ramp,
        }
    }

    /// Smooths the start of `frame` if it does not continue the previous one, then
    /// remembers its last sample per channel.
    pub fn process(&mut self, frame: &mut [f32], discontinuous: bool) {
        let ch = self.channels;
        if frame.len() < ch {
            return;
        }
        if discontinuous {
            for c in 0..ch {
                let step = self.tail[c] - frame[c];
                for (s, w) in frame[c..].iter_mut().step_by(ch).zip(&self.ramp) {
                    *s += step * w;
                }
            }
        }
        self.tail.copy_from_slice(&frame[frame.len() - ch..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declicker_joins_discontinuous_frames_and_leaves_continuous_ones() {
        let mut d = Declicker::new(2, 4);
        let mut a = [0.5, -0.5, 0.5, -0.5, 0.5, -0.5, 0.5, -0.5, 0.5, -0.5];
        d.process(&mut a, false);
        assert_eq!(a[0], 0.5, "continuous frame untouched");
        let mut b = [0.0f32; 10];
        d.process(&mut b, true);
        assert_eq!((b[0], b[1]), (0.5, -0.5), "starts at the previous sample");
        assert!(b[2] > 0.0 && b[2] < 0.5 && b[3] < 0.0 && b[3] > -0.5);
        assert_eq!((b[8], b[9]), (0.0, 0.0), "new signal after the ramp");
    }

    #[test]
    fn soft_clip_is_transparent_below_knee_and_bounded_above() {
        assert_eq!(soft_clip(0.5), 0.5);
        assert_eq!(soft_clip(-0.8), -0.8);
        for x in [0.9f32, 1.5, 10.0, -3.0] {
            let y = soft_clip(x);
            assert!(y.abs() <= 1.0 && y.abs() > 0.8, "{x} -> {y}");
        }
    }
}
