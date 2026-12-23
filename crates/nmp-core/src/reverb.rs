//! Reverb of the client's voice inputs: mono in, stereo out, **reverberated sound only**.
//!
//! The caller adds the result to the voice, which therefore never goes through a delay
//! line: the effect adds no latency to what is played, only a tail after it.
//!
//! Design: a feedback delay network. Four all-pass diffusers turn each sound into a
//! dense burst, which feeds eight delay lines of mutually prime lengths, mixed by a
//! Hadamard matrix (lossless: only the per-line gains set the decay time) with a low-pass
//! in each line, as air and walls absorb the high frequencies first. The shortest line
//! (24 ms) is the pre-delay that keeps the words intelligible.
//!
//! Real-time safe: the memory is allocated in `new`, and a silent reverb costs one
//! comparison per sample.

use crate::audio::SAMPLE_RATE;

const LINES: usize = 8;
/// Delay lines, in samples: 24 to 71 ms, primes so that their echoes never pile up.
const LINE_LEN: [usize; LINES] = [1153, 1433, 1709, 2011, 2341, 2689, 3019, 3407];
/// Power of two above the longest line.
const LINE_SIZE: usize = 4096;

const DIFFUSERS: usize = 4;
const DIFFUSER_LEN: [usize; DIFFUSERS] = [173, 229, 449, 613];
const DIFFUSER_GAIN: [f32; DIFFUSERS] = [0.75, 0.75, 0.625, 0.625];
const DIFFUSER_SIZE: usize = 1024;

/// Time for the tail to fall by 60 dB: a medium hall, long enough to be heard behind a
/// band, short enough not to blur a fast verse.
const DECAY_S: f32 = 1.6;
/// Low cut before the reverb: pops, rumble and proximity effect would muddy the tail.
const LOW_CUT_HZ: f32 = 200.0;
/// Low-pass in each line: the tail gets darker as it fades.
const DAMPING_HZ: f32 = 6_000.0;
/// Makes the tail of a steady sound about as loud as the sound itself.
const OUTPUT_GAIN: f32 = 0.3;

/// Below this (-100 dBFS, under the 16-bit wire format) a sample counts as silence.
const SILENCE: f32 = 1e-5;
/// Longest time a sound can stay in the lines without reaching the output, in samples.
const MEMORY: usize = 173 + 229 + 449 + 613 + 3407;

/// One mono-in, stereo-out reverb at 48 kHz.
#[derive(Debug, Clone)]
pub struct Reverb {
    /// Delay lines side by side: one write per sample touches a single cache line.
    lines: Box<[[f32; LINES]]>,
    line_gain: [f32; LINES],
    damped: [f32; LINES],
    diffusers: Box<[[f32; DIFFUSERS]]>,
    pos: usize,
    low: f32,
    low_cut: f32,
    damping: f32,
    /// Samples since something was last heard, in or out.
    quiet: usize,
}

impl Default for Reverb {
    fn default() -> Self {
        Self::new()
    }
}

impl Reverb {
    pub fn new() -> Self {
        let rate = SAMPLE_RATE as f32;
        // One-pole smoothing coefficient of a cutoff frequency.
        let pole = |hz: f32| 1.0 - (-std::f32::consts::TAU * hz / rate).exp();
        Self {
            lines: vec![[0.0; LINES]; LINE_SIZE].into_boxed_slice(),
            // -60 dB after DECAY_S, whatever the number of trips through the line.
            line_gain: LINE_LEN.map(|n| 10f32.powf(-3.0 * n as f32 / (DECAY_S * rate))),
            damped: [0.0; LINES],
            diffusers: vec![[0.0; DIFFUSERS]; DIFFUSER_SIZE].into_boxed_slice(),
            pos: 0,
            low: 0.0,
            low_cut: pole(LOW_CUT_HZ),
            damping: pole(DAMPING_HZ),
            quiet: MEMORY,
        }
    }

    /// Feeds one sample and returns the tail (left, right), without the sample itself.
    #[inline]
    pub fn process(&mut self, input: f32) -> [f32; 2] {
        // A NaN from a driver would otherwise stay in the lines for ever.
        let x = if input.is_finite() {
            input.clamp(-4.0, 4.0)
        } else {
            0.0
        };
        if x.abs() > SILENCE {
            self.quiet = 0;
        } else if self.quiet >= MEMORY {
            // Asleep. This also stops the tail before it reaches denormal numbers, which
            // are very slow to compute on some processors.
            return [0.0; 2];
        }

        self.low += self.low_cut * (x - self.low);
        let mut burst = x - self.low;
        for i in 0..DIFFUSERS {
            let from = self.pos.wrapping_sub(DIFFUSER_LEN[i]) % DIFFUSER_SIZE;
            let out = self.diffusers[from][i] - DIFFUSER_GAIN[i] * burst;
            self.diffusers[self.pos % DIFFUSER_SIZE][i] = burst + DIFFUSER_GAIN[i] * out;
            burst = out;
        }

        let mut taps = [0.0f32; LINES];
        for (i, tap) in taps.iter_mut().enumerate() {
            let from = self.pos.wrapping_sub(LINE_LEN[i]) % LINE_SIZE;
            let damped = &mut self.damped[i];
            *damped += self.damping * (self.lines[from][i] - *damped);
            *tap = *damped * self.line_gain[i];
        }
        // Different lines on each side: a wide tail around a centred voice.
        let left = OUTPUT_GAIN * (taps[0] - taps[2] + taps[4] - taps[6]);
        let right = OUTPUT_GAIN * (taps[1] - taps[3] + taps[5] - taps[7]);

        mix_lines(&mut taps);
        self.lines[self.pos % LINE_SIZE] = taps.map(|t| t + burst);
        self.pos = self.pos.wrapping_add(1);

        if left.abs().max(right.abs()) > SILENCE {
            self.quiet = 0;
        } else {
            self.quiet += 1;
        }
        [left, right]
    }
}

/// Normalized 8x8 Hadamard matrix (fast transform): spreads each line into all of them
/// without changing the energy.
#[inline]
fn mix_lines(v: &mut [f32; LINES]) {
    for half in [1, 2, 4] {
        for i in (0..LINES).filter(|i| i & half == 0) {
            let (a, b) = (v[i], v[i + half]);
            v[i] = a + b;
            v[i + half] = a - b;
        }
    }
    *v = v.map(|x| x * std::f32::consts::FRAC_1_SQRT_2 * 0.5);
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: usize = SAMPLE_RATE as usize;

    fn rms(v: &[[f32; 2]], side: usize) -> f32 {
        (v.iter().map(|s| s[side] * s[side]).sum::<f32>() / v.len() as f32).sqrt()
    }

    /// Reproducible white noise in -0.5..0.5.
    fn noise() -> impl FnMut() -> f32 {
        let mut seed = 1u32;
        move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
        }
    }

    /// Half a second of noise, then `seconds` of tail.
    fn tail(reverb: &mut Reverb, seconds: usize) -> Vec<[f32; 2]> {
        let mut noise = noise();
        for _ in 0..RATE / 2 {
            reverb.process(noise());
        }
        (0..seconds * RATE).map(|_| reverb.process(0.0)).collect()
    }

    #[test]
    fn the_matrix_keeps_the_energy() {
        let mut v = [1.0, -2.0, 0.5, 0.0, 3.0, 0.25, -1.0, 0.75];
        let energy = |v: &[f32; LINES]| v.iter().map(|x| x * x).sum::<f32>();
        let before = energy(&v);
        mix_lines(&mut v);
        assert!((energy(&v) - before).abs() < 1e-4 * before);
    }

    #[test]
    fn the_tail_comes_after_the_sound_and_dies_away() {
        let mut reverb = Reverb::new();
        reverb.process(1.0);
        let first = (1..RATE).find(|_| reverb.process(0.0) != [0.0; 2]).unwrap();
        assert_eq!(first, LINE_LEN[0], "pre-delay: the shortest line");

        let tail = tail(&mut Reverb::new(), 4);
        let window = RATE / 10;
        let level = |at: usize| 20.0 * rms(&tail[at..at + window], 0).log10();
        // Darker, so a bit shorter, than the decay time of the undamped lines.
        let fall = level(RATE / 10) - level(RATE / 10 + RATE / 2);
        let decay_s = 60.0 / fall * 0.5;
        assert!((0.6..=DECAY_S * 1.1).contains(&decay_s), "{decay_s} s");
    }

    #[test]
    fn the_tail_is_wide_and_about_as_loud_as_a_steady_sound() {
        let mut reverb = Reverb::new();
        let mut noise = noise();
        let (mut dry, mut wet) = (Vec::new(), Vec::new());
        for i in 0..3 * RATE {
            // Speech has most of its energy in the low mids: noise low-passed at ~1 kHz.
            let last = dry.last().map_or(0.0, |s: &[f32; 2]| s[0]);
            let x = last + 0.12 * (noise() - last);
            dry.push([x; 2]);
            let y = reverb.process(x);
            if i >= RATE {
                wet.push(y);
            }
        }
        let gain = 20.0 * (rms(&wet, 0) / rms(&dry, 0)).log10();
        let balance = 20.0 * (rms(&wet, 0) / rms(&wet, 1)).log10();
        assert!(gain.abs() < 4.0, "{gain} dB");
        assert!(balance.abs() < 1.5, "{balance} dB");
        let cross: f32 = wet.iter().map(|s| s[0] * s[1]).sum::<f32>() / wet.len() as f32;
        let correlation = cross / (rms(&wet, 0) * rms(&wet, 1));
        assert!(correlation.abs() < 0.4, "{correlation}");
    }

    #[test]
    fn it_falls_asleep_in_silence_and_wakes_up() {
        let mut reverb = Reverb::new();
        assert_eq!(reverb.process(0.0), [0.0; 2]);
        assert_eq!(reverb.pos, 0, "asleep until a first sound");
        let tail = tail(&mut reverb, 6);
        assert_eq!(tail.last(), Some(&[0.0; 2]));
        let asleep = reverb.pos;
        reverb.process(0.0);
        assert_eq!(reverb.pos, asleep);
        reverb.process(0.5);
        assert_eq!(reverb.pos, asleep + 1);
    }

    #[test]
    fn bad_samples_do_not_stay_in_the_lines() {
        let mut reverb = Reverb::new();
        for x in [f32::NAN, f32::INFINITY, 1e30, -1e30] {
            reverb.process(x);
        }
        for s in tail(&mut reverb, 6) {
            assert!(s[0].abs() < 8.0 && s[1].abs() < 8.0, "{s:?}");
        }
        assert_eq!(reverb.process(0.0), [0.0; 2]);
    }

    #[test]
    fn a_loud_steady_note_stays_bounded() {
        let mut reverb = Reverb::new();
        for hz in [110.0f32, 440.0, 1000.0, 3000.0] {
            let mut peak = 0.0f32;
            for i in 0..2 * RATE {
                let x = (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin();
                let y = reverb.process(x);
                peak = peak.max(y[0].abs()).max(y[1].abs());
            }
            assert!(peak < 5.0, "{hz} Hz: {peak}");
        }
    }
}
