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

#[cfg(test)]
mod tests {
    use super::*;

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
