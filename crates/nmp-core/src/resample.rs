//! Streaming sample-rate conversion between a device rate and the 48 kHz network rate.
//!
//! Some devices only run at another rate (many guitar multi-effects are 44.1 kHz only):
//! these converters run inside the audio callbacks.
//!
//! Design: polyphase **windowed-sinc** interpolation (48 taps, Blackman window, 256
//! phases linearly interpolated). Flat within 0.2 dB to 16 kHz with aliasing below
//! about -70 dB, for a fixed delay of 24 input samples (0.5 ms at 48 kHz). A cubic
//! interpolator would save 0.45 ms but audibly dulls cymbals and backing tracks
//! (several dB lost above 10 kHz) and aliases: quality wins here, the delay is
//! negligible next to the network. The kernel table is built in `new` (outside
//! callbacks); processing never allocates.

const TAPS: usize = 48;
const HALF: usize = TAPS / 2;
const PHASES: usize = 256;
/// Passband edge relative to the lower Nyquist frequency.
const CUTOFF: f64 = 0.88;

/// Delay added by a converter, in input samples.
pub const DELAY_INPUT_SAMPLES: usize = HALF;

/// Precomputed kernel: `PHASES + 1` rows of `TAPS` coefficients.
#[derive(Debug, Clone)]
struct Kernel {
    table: Box<[[f32; TAPS]]>,
}

impl Kernel {
    /// `cutoff` is the normalized cutoff in units of the input Nyquist frequency.
    fn new(cutoff: f64) -> Self {
        let table = (0..=PHASES)
            .map(|p| {
                let frac = p as f64 / PHASES as f64;
                let mut row = [0f64; TAPS];
                for (k, c) in row.iter_mut().enumerate() {
                    // Distance (in input samples) between tap k and the output instant,
                    // which lies `frac` after tap HALF-1.
                    let x = k as f64 - (HALF as f64 - 1.0) - frac;
                    *c = cutoff * sinc(cutoff * x) * blackman(x);
                }
                // Unity DC gain for every phase (no level ripple between phases).
                let sum: f64 = row.iter().sum();
                row.map(|c| (c / sum) as f32)
            })
            .collect();
        Self { table }
    }

    /// Filters `hist` (TAPS samples, oldest first) at fractional position `frac`.
    #[inline]
    fn apply(&self, hist: &[f32], frac: f64) -> f32 {
        let p = frac * PHASES as f64;
        let i = (p as usize).min(PHASES - 1);
        let t = (p - i as f64) as f32;
        let (a, b) = (&self.table[i], &self.table[i + 1]);
        let mut acc = 0.0f32;
        for k in 0..TAPS {
            acc += hist[k] * (a[k] + t * (b[k] - a[k]));
        }
        acc
    }
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-9 {
        1.0
    } else {
        let px = std::f64::consts::PI * x;
        px.sin() / px
    }
}

/// Blackman window over [-HALF, HALF].
fn blackman(x: f64) -> f64 {
    let n = x / HALF as f64;
    if n.abs() >= 1.0 {
        return 0.0;
    }
    let a = std::f64::consts::PI * n;
    0.42 + 0.5 * a.cos() + 0.08 * (2.0 * a).cos()
}

fn cutoff_for(in_rate: u32, out_rate: u32) -> f64 {
    CUTOFF * (out_rate as f64 / in_rate as f64).min(1.0)
}

/// History of the last TAPS input frames of `N` channels. Stored twice (mirror) so the
/// window is always one contiguous slice: no shifting, no modulo in the filter loop.
#[derive(Debug, Clone)]
struct History<const N: usize> {
    buf: [[f32; 2 * TAPS]; N],
    pos: usize,
}

impl<const N: usize> History<N> {
    fn new() -> Self {
        Self {
            buf: [[0.0; 2 * TAPS]; N],
            pos: 0,
        }
    }

    #[inline]
    fn push(&mut self, frame: [f32; N]) {
        for (ch, &v) in self.buf.iter_mut().zip(&frame) {
            ch[self.pos] = v;
            ch[self.pos + TAPS] = v;
        }
        self.pos = (self.pos + 1) % TAPS;
    }

    /// Oldest-first window of channel `ch`.
    #[inline]
    fn window(&self, ch: usize) -> &[f32] {
        &self.buf[ch][self.pos..self.pos + TAPS]
    }
}

/// Push-mode converter: feed input frames, receive any number of output frames.
/// Used on the capture side (device rate -> network rate).
#[derive(Debug, Clone)]
pub struct PushResampler<const N: usize = 1> {
    kernel: Kernel,
    hist: History<N>,
    /// Input samples advanced per output sample (`in_rate / out_rate`).
    step: f64,
    /// Fractional read position between the two centre taps.
    pos: f64,
}

impl<const N: usize> PushResampler<N> {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            kernel: Kernel::new(cutoff_for(in_rate, out_rate)),
            hist: History::new(),
            step: in_rate as f64 / out_rate as f64,
            pos: 0.0,
        }
    }

    /// Consumes one input frame and calls `emit` for each output frame it completes.
    #[inline]
    pub fn push(&mut self, input: [f32; N], mut emit: impl FnMut([f32; N])) {
        self.hist.push(input);
        while self.pos < 1.0 {
            let mut out = [0.0; N];
            for (ch, o) in out.iter_mut().enumerate() {
                *o = self.kernel.apply(self.hist.window(ch), self.pos);
            }
            emit(out);
            self.pos += self.step;
        }
        self.pos -= 1.0;
    }
}

/// Pull-mode converter: asks for input frames on demand, returns one output frame.
/// Used on the playback side (network rate -> device rate).
#[derive(Debug, Clone)]
pub struct PullResampler<const N: usize = 1> {
    kernel: Kernel,
    hist: History<N>,
    step: f64,
    pos: f64,
}

impl<const N: usize> PullResampler<N> {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            kernel: Kernel::new(cutoff_for(in_rate, out_rate)),
            hist: History::new(),
            step: in_rate as f64 / out_rate as f64,
            pos: 0.0,
        }
    }

    /// Produces the next output frame, calling `next_input` as many times as needed.
    #[inline]
    pub fn pull(&mut self, mut next_input: impl FnMut() -> [f32; N]) -> [f32; N] {
        while self.pos >= 1.0 {
            self.hist.push(next_input());
            self.pos -= 1.0;
        }
        let mut out = [0.0; N];
        for (ch, o) in out.iter_mut().enumerate() {
            *o = self.kernel.apply(self.hist.window(ch), self.pos);
        }
        self.pos += self.step;
        out
    }
}

/// Variable-ratio converter for **clock drift compensation** (ratios within ±0.1 %):
/// plays interleaved frames pulled on demand at `step` input samples per output sample.
///
/// 4-point cubic (Catmull-Rom) interpolation rather than the windowed sinc above: at a
/// ratio this close to 1 the fractional position sweeps very slowly, so the only
/// effect is a slowly varying top-end loss of at most 0.5 dB at 10 kHz (2.5 dB at
/// 15 kHz, for the instants the position is half-way), while the delay is 2 samples
/// (0.04 ms) instead of 24: this sits on the audio path of every frame.
#[derive(Debug, Clone)]
pub struct DriftResampler {
    channels: usize,
    /// Current input frame (interleaved) and the next sample to read in it.
    frame: Vec<f32>,
    pos: usize,
    /// Last 4 input samples per channel, oldest first (`c * 4 + i`).
    hist: Vec<f32>,
    /// Output position after `hist[1]`, in input samples.
    frac: f64,
}

impl DriftResampler {
    /// Delay added at a ratio of exactly 1, in samples.
    pub const DELAY_SAMPLES: usize = 2;

    /// `frame_len` interleaved samples of `channels` channels per pulled frame.
    pub fn new(frame_len: usize, channels: usize) -> Self {
        let channels = channels.max(1);
        Self {
            channels,
            frame: vec![0.0; frame_len],
            pos: frame_len / channels,
            hist: vec![0.0; 4 * channels],
            // The first output shifts a first sample in: exactly DELAY_SAMPLES behind.
            frac: 1.0,
        }
    }

    /// Position in the current input frame, in frames (about 0..1; continuous across
    /// pulls when added to the number of frames pulled): for drift measurement.
    pub fn input_phase(&self) -> f64 {
        let n = (self.frame.len() / self.channels) as f64;
        (self.pos as f64 + self.frac - 1.0) / n
    }

    /// Fills `out` (interleaved), consuming `step` input samples per output sample;
    /// `pull` refills a whole input frame when the current one is used up.
    /// Allocation-free.
    pub fn process(&mut self, out: &mut [f32], step: f64, mut pull: impl FnMut(&mut [f32])) {
        let ch = self.channels;
        let n = self.frame.len() / ch;
        let step = step.clamp(0.5, 2.0);
        for o in out.chunks_exact_mut(ch) {
            while self.frac >= 1.0 {
                self.frac -= 1.0;
                if self.pos >= n {
                    pull(&mut self.frame);
                    self.pos = 0;
                }
                for c in 0..ch {
                    let h = &mut self.hist[4 * c..4 * c + 4];
                    h.copy_within(1.., 0);
                    h[3] = self.frame[self.pos * ch + c];
                }
                self.pos += 1;
            }
            let t = self.frac as f32;
            for (c, o) in o.iter_mut().enumerate() {
                let h = &self.hist[4 * c..4 * c + 4];
                *o = catmull_rom(h[0], h[1], h[2], h[3], t);
            }
            self.frac += step;
        }
    }
}

/// Cubic between `y1` (t = 0) and `y2` (t = 1); exact at t = 0.
#[inline]
fn catmull_rom(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let a = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
    let b = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c = 0.5 * (y2 - y0);
    ((a * t + b) * t + c) * t + y1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn sine(rate: u32, freq: f64, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (TAU * freq * i as f64 / rate as f64).sin() as f32)
            .collect()
    }

    /// Amplitude of `freq` in `x` (single-bin DFT), skipping the warm-up.
    fn amplitude(x: &[f32], rate: u32, freq: f64) -> f64 {
        let x = &x[1000..];
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &s) in x.iter().enumerate() {
            let a = TAU * freq * i as f64 / rate as f64;
            re += s as f64 * a.cos();
            im += s as f64 * a.sin();
        }
        2.0 * (re * re + im * im).sqrt() / x.len() as f64
    }

    fn db(a: f64) -> f64 {
        20.0 * a.log10()
    }

    #[test]
    fn push_44k1_to_48k_is_flat_and_keeps_rate() {
        for freq in [1_000.0, 10_000.0, 16_000.0] {
            let input = sine(44_100, freq, 44_100);
            let mut r = PushResampler::<1>::new(44_100, 48_000);
            let mut out = Vec::new();
            for &s in &input {
                r.push([s], |[o]| out.push(o));
            }
            assert!((out.len() as i64 - 48_000).abs() <= 1, "{}", out.len());
            let gain = db(amplitude(&out, 48_000, freq));
            assert!(gain.abs() < 0.2, "{freq} Hz: {gain:.2} dB");
        }
    }

    #[test]
    fn pull_48k_to_44k1_is_flat_and_rejects_aliases() {
        let run = |freq: f64| {
            let input = sine(48_000, freq, 60_000);
            let mut it = input.iter().copied();
            let mut r = PullResampler::<1>::new(48_000, 44_100);
            (0..44_100)
                .map(|_| r.pull(|| [it.next().unwrap_or(0.0)])[0])
                .collect::<Vec<f32>>()
        };
        for freq in [1_000.0, 10_000.0, 16_000.0] {
            let gain = db(amplitude(&run(freq), 44_100, freq));
            assert!(gain.abs() < 0.2, "{freq} Hz: {gain:.2} dB");
        }
        // 23 kHz does not exist at 44.1 kHz: it must not fold back to 21.1 kHz.
        let alias = db(amplitude(&run(23_000.0), 44_100, 44_100.0 - 23_000.0));
        assert!(alias < -70.0, "alias {alias:.1} dB");
    }

    #[test]
    fn stereo_channels_stay_independent() {
        let mut r = PushResampler::<2>::new(44_100, 48_000);
        let mut out = Vec::new();
        for _ in 0..2_000 {
            r.push([1.0, 0.0], |f| out.push(f));
        }
        let last = out.last().unwrap();
        assert!(
            (last[0] - 1.0).abs() < 1e-3 && last[1].abs() < 1e-6,
            "{last:?}"
        );
    }

    /// Runs a stereo drift resampler for `frames` output frames of 64 samples.
    fn drift_run(step: f64, frames: usize, input: impl Fn(usize) -> [f32; 2]) -> (Vec<f32>, usize) {
        const N: usize = 64;
        let mut r = DriftResampler::new(2 * N, 2);
        let mut pulled = 0usize;
        let mut out = vec![0.0f32; 2 * N * frames];
        for chunk in out.chunks_mut(2 * N) {
            r.process(chunk, step, |f| {
                for (i, s) in f.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    s.copy_from_slice(&input(pulled * N + i));
                }
                pulled += 1;
            });
        }
        (out, pulled)
    }

    #[test]
    fn drift_resampler_is_an_exact_short_delay_at_unity() {
        let (out, pulled) = drift_run(1.0, 10, |i| [i as f32, -(i as f32)]);
        let d = DriftResampler::DELAY_SAMPLES;
        for i in d..10 * 64 {
            assert_eq!(out[2 * i], (i - d) as f32);
            assert_eq!(out[2 * i + 1], -((i - d) as f32));
        }
        assert_eq!(pulled, 10);
    }

    #[test]
    fn drift_resampler_follows_the_ratio_and_stays_flat() {
        // +1000 ppm: 1000 output frames consume one more input frame.
        let (_, pulled) = drift_run(1.001, 1000, |_| [0.0; 2]);
        assert!((1000..=1002).contains(&pulled), "{pulled}");
        let (_, pulled) = drift_run(0.999, 1000, |_| [0.0; 2]);
        assert!((998..=1000).contains(&pulled), "{pulled}");
        // 5 kHz at a slowly sweeping fraction: level within 0.1 dB.
        let tone = |i: usize| {
            let s = (TAU * 5_000.0 * i as f64 / 48_000.0).sin() as f32;
            [s, s]
        };
        let (out, _) = drift_run(1.0003, 800, tone);
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        let a = amplitude(&left, 48_000, 5_000.0 * 1.0003);
        assert!(db(a).abs() < 0.1, "{:.2} dB", db(a));
    }
}
