//! Streaming sample-rate conversion between a device rate and the 48 kHz network rate.
//!
//! Some devices only run at another rate (many guitar multi-effects are 44.1 kHz only):
//! these converters run inside the audio callbacks.
//!
//! Design: polyphase **windowed-sinc** interpolation (32 taps, Blackman window, 256
//! phases linearly interpolated). Flat to ~19 kHz with aliasing below about -70 dB,
//! for a fixed delay of 16 input samples (0.33 ms at 48 kHz). A cubic interpolator
//! would save ~0.3 ms but audibly dulls cymbals and backing tracks (several dB lost
//! above 10 kHz) and aliases: quality wins here, the delay is negligible next to the
//! network. The kernel table is built in `new` (outside callbacks); processing never
//! allocates.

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
}
