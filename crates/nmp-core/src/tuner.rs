//! Instrument tuner: pitch detection of one string and comparison with the target note.
//!
//! Runs on a helper thread of the client, on a copy of one input: never on the audio
//! path. Detection is the YIN method (de Cheveigné & Kawahara, 2002): the signal is
//! compared with itself shifted by every possible period, which finds the pitch even
//! when the fundamental is much weaker than its harmonics (low bass strings), where
//! the highest peak of a spectrum would be an octave or more too high.

use crate::loudness::Biquad;

/// Reference pitch: A4.
const A4_HZ: f32 = 440.0;
const A4_MIDI: f32 = 69.0;

/// The signal is analysed at about this rate: enough for the notes tuned here, and the
/// cost grows with its square.
const ANALYSIS_RATE: u32 = 22_000;
/// Low-pass before the analysis: removes pick noise and the upper harmonics, which are
/// slightly sharp on real strings (stiffness) and would pull the reading up.
const LOWPASS_HZ: f32 = 1500.0;
/// Length compared at each shift: at least one period of the lowest note. The analysed
/// stretch is this plus the longest period searched (100 ms for a bass).
const WINDOW_S: f32 = 0.05;
/// Below this level (RMS) nothing is played: hum and hiss have a pitch too.
const GATE_DB: f32 = -60.0;
/// Highest YIN difference (0 = perfectly periodic, 1 = noise) taken for a note.
const MAX_DIFFERENCE: f32 = 0.2;
/// A shorter period this close to the best one wins: two periods fit as well as one.
const PERIOD_TOLERANCE: f32 = 0.015;

/// What is being tuned: the notes shown and the pitches searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum TunerMode {
    /// Any note, the nearest semitone.
    #[default]
    Chromatic = 0,
    Guitar = 1,
    Bass = 2,
    /// Bass with a low B.
    Bass5 = 3,
}

impl TunerMode {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Guitar,
            2 => Self::Bass,
            3 => Self::Bass5,
            _ => Self::Chromatic,
        }
    }

    /// MIDI notes of the open strings in standard tuning, low to high.
    /// Empty: no strings (chromatic).
    pub fn strings(self) -> &'static [u8] {
        match self {
            Self::Chromatic => &[],
            Self::Guitar => &[40, 45, 50, 55, 59, 64],
            Self::Bass => &[28, 33, 38, 43],
            Self::Bass5 => &[23, 28, 33, 38, 43],
        }
    }

    /// Pitches searched (Hz): from a slack string, 7 semitones or more below its note in
    /// E flat tuning too (6 for a low B), to the 12th fret harmonic of the highest one. A
    /// narrow range means fewer octave errors and a faster reading.
    fn range_hz(self) -> (f32, f32) {
        match self {
            Self::Chromatic => (20.0, 1500.0),
            Self::Guitar => (45.0, 700.0),
            Self::Bass => (20.0, 400.0),
            Self::Bass5 => (20.0, 400.0),
        }
    }
}

/// A pitch compared with the note to reach.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TunerReading {
    /// Target note (MIDI number).
    pub note: u8,
    /// Distance to it: negative = flat (tighten the string), positive = sharp.
    pub cents: f32,
    /// Index in [`TunerMode::strings`], if the mode has strings.
    pub string: Option<usize>,
    /// The pitch is the string's 12th fret harmonic: compared one octave above `note`.
    pub harmonic: bool,
}

/// Semitones from an open string to its 12th fret harmonic.
const OCTAVE: u8 = 12;
/// A pitch this close (cents) to a harmonic may be one when no string is chosen. Further
/// away, it is rather another string being tuned.
const HARMONIC_SPAN: f32 = 50.0;

/// Compares `hz` with the nearest string, or the nearest semitone in chromatic mode.
/// `half_step_down`: every string is tuned one semitone lower (E flat tuning); no
/// effect in chromatic mode. `string`: compare with this one (index in
/// [`TunerMode::strings`]) however far the pitch is, instead of the nearest.
///
/// Strings are often tuned with their 12th fret harmonic, so a pitch is also compared
/// with the octave of each string: that of a bass' low E is nearer to its open D.
pub fn read_pitch(
    hz: f32,
    mode: TunerMode,
    half_step_down: bool,
    string: Option<usize>,
) -> Option<TunerReading> {
    if !hz.is_finite() || hz <= 0.0 {
        return None;
    }
    let pitch = A4_MIDI + 12.0 * (hz / A4_HZ).log2();
    let reading = |note: u8, string, harmonic| TunerReading {
        note,
        cents: 100.0 * (pitch - (note + if harmonic { OCTAVE } else { 0 }) as f32),
        string,
        harmonic,
    };
    if mode.strings().is_empty() {
        return Some(reading(pitch.round().clamp(0.0, 127.0) as u8, None, false));
    }
    mode.strings()
        .iter()
        .map(|&s| s - u8::from(half_step_down))
        .enumerate()
        .filter(|(i, _)| string.is_none_or(|s| s == *i))
        .flat_map(|(i, note)| [false, true].map(|harmonic| reading(note, Some(i), harmonic)))
        .filter(|r| !r.harmonic || string.is_some() || r.cents.abs() <= HARMONIC_SPAN)
        .min_by(|a, b| a.cents.abs().total_cmp(&b.cents.abs()))
}

/// Name of a MIDI note without its octave. `flats`: "Eb" rather than "D#".
pub fn note_name(note: u8, flats: bool) -> &'static str {
    const SHARPS: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    const FLATS: [&str; 12] = [
        "C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B",
    ];
    let names = if flats { &FLATS } else { &SHARPS };
    names[note as usize % 12]
}

/// Pitch of a monophonic signal. Keeps the last ~100 ms; allocates only in [`new`].
///
/// [`new`]: Self::new
pub struct PitchDetector {
    lowpass: Biquad,
    /// One sample out of `decimation` is kept.
    decimation: usize,
    phase: usize,
    rate: f32,
    window: usize,
    /// Latest samples, oldest first; at most `capacity`.
    samples: Vec<f32>,
    capacity: usize,
    /// Difference at each shift.
    difference: Vec<f32>,
    normalised: Vec<f32>,
}

impl PitchDetector {
    /// For a signal at `sample_rate` Hz.
    pub fn new(sample_rate: u32) -> Self {
        let decimation = (sample_rate / ANALYSIS_RATE).max(1) as usize;
        let rate = sample_rate.max(1) as f32 / decimation as f32;
        let window = (rate * WINDOW_S) as usize;
        let capacity = window + longest_lag(rate, TunerMode::Chromatic.range_hz().0) + 1;
        Self {
            lowpass: Biquad::lowpass(LOWPASS_HZ, sample_rate.max(1) as f32),
            decimation,
            phase: 0,
            rate,
            window,
            samples: Vec::with_capacity(2 * capacity),
            capacity,
            difference: Vec::with_capacity(capacity),
            normalised: Vec::with_capacity(capacity),
        }
    }

    /// Forgets the signal (another input).
    pub fn reset(&mut self) {
        self.lowpass.reset();
        self.samples.clear();
    }

    /// Adds the samples captured since the last call.
    pub fn push(&mut self, samples: impl IntoIterator<Item = f32>) {
        for x in samples {
            // A NaN would stay in the filter for ever.
            let y = self.lowpass.process(if x.is_finite() { x } else { 0.0 });
            self.phase += 1;
            if self.phase < self.decimation {
                continue;
            }
            self.phase = 0;
            if self.samples.len() == 2 * self.capacity {
                self.samples.drain(..self.capacity);
            }
            self.samples.push(y);
        }
    }

    /// Pitch of the latest samples (Hz); `None` when nothing clear is played.
    pub fn detect(&mut self, mode: TunerMode) -> Option<f32> {
        let (min_hz, max_hz) = mode.range_hz();
        let longest = longest_lag(self.rate, min_hz);
        let shortest = ((self.rate / max_hz) as usize).max(2);
        let start = self.samples.len().checked_sub(self.window + longest + 1)?;
        let x = &self.samples[start..];
        if rms_db(x) < GATE_DB {
            return None;
        }

        let reference = &x[..self.window];
        self.difference.clear();
        self.difference
            .extend((0..=longest).map(|lag| squared_difference(reference, &x[lag..])));
        let d = &self.difference;

        // Cumulative mean normalisation (YIN): 1 for noise, near 0 at a period.
        let mut sum = 0.0;
        self.normalised.clear();
        self.normalised.extend(d.iter().enumerate().map(|(lag, v)| {
            sum += v;
            v * lag as f32 / sum.max(f32::MIN_POSITIVE)
        }));
        let norm = &self.normalised;
        let dips =
            || (shortest..longest).filter(|&lag| d[lag] <= d[lag - 1] && d[lag] < d[lag + 1]);
        let best = dips().map(|lag| norm[lag]).min_by(f32::total_cmp)?;
        if best > MAX_DIFFERENCE {
            return None;
        }
        // The first dip about as good as the best one is the period; later ones are its
        // multiples (an octave or more too low).
        let lag = dips().find(|&lag| norm[lag] <= best + PERIOD_TOLERANCE)?;
        // Between two samples: vertex of the parabola through the dip.
        let (a, b, c) = (d[lag - 1], d[lag], d[lag + 1]);
        let curve = a - 2.0 * b + c;
        let offset = if curve > 0.0 {
            (0.5 * (a - c) / curve).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        Some(self.rate / (lag as f32 + offset))
    }
}

fn longest_lag(rate: f32, min_hz: f32) -> usize {
    (rate / min_hz).ceil() as usize + 1
}

fn rms_db(x: &[f32]) -> f32 {
    let n = x.len().max(1) as f32;
    // Around the mean: some interfaces have a DC offset.
    let mean = x.iter().sum::<f32>() / n;
    let power = x.iter().map(|s| (s - mean) * (s - mean)).sum::<f32>() / n;
    10.0 * power.max(1e-12).log10()
}

/// Sum of (a - b)² over `a`'s length, in lanes so that it compiles to SIMD (a float sum
/// in order cannot): this is nearly all the cost of a detection.
fn squared_difference(a: &[f32], b: &[f32]) -> f32 {
    const LANES: usize = 8;
    let mut sums = [0.0f32; LANES];
    for (a, b) in a
        .as_chunks::<LANES>()
        .0
        .iter()
        .zip(b.as_chunks::<LANES>().0)
    {
        for i in 0..LANES {
            let e = a[i] - b[i];
            sums[i] += e * e;
        }
    }
    sums.iter().sum()
}

/// Detections the displayed pitch is the median of.
const MEDIAN: usize = 5;
/// Detections needed before showing a pitch (the pick's attack is not the note).
const MIN_READINGS: usize = 3;

/// Steadies successive detections: a stray octave error never shows, and the last pitch
/// stays readable for a moment once the string has died away.
#[derive(Debug, Clone)]
pub struct PitchTracker {
    /// Latest detections, oldest first.
    recent: [f32; MEDIAN],
    len: usize,
    misses: u32,
    /// Detections without a pitch before the last one is forgotten.
    hold: u32,
}

impl PitchTracker {
    pub fn new(hold: u32) -> Self {
        Self {
            recent: [0.0; MEDIAN],
            len: 0,
            misses: 0,
            hold,
        }
    }

    pub fn reset(&mut self) {
        self.len = 0;
        self.misses = 0;
    }

    /// Adds a detection and returns the pitch to show (Hz).
    pub fn update(&mut self, detected: Option<f32>) -> Option<f32> {
        match detected {
            Some(hz) => {
                self.misses = 0;
                if self.len == MEDIAN {
                    self.recent.rotate_left(1);
                    self.len -= 1;
                }
                self.recent[self.len] = hz;
                self.len += 1;
            }
            None => {
                self.misses += 1;
                if self.misses >= self.hold {
                    self.len = 0;
                }
            }
        }
        if self.len < MIN_READINGS {
            return None;
        }
        let mut sorted = self.recent;
        let sorted = &mut sorted[..self.len];
        sorted.sort_unstable_by(f32::total_cmp);
        Some(sorted[sorted.len() / 2])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn hz_of(note: u8, cents: f32) -> f32 {
        A4_HZ * 2f32.powf((note as f32 - A4_MIDI + cents / 100.0) / 12.0)
    }

    fn cents_between(a: f32, b: f32) -> f32 {
        1200.0 * (a / b).log2()
    }

    /// Reproducible white noise, -1..1.
    fn noise(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *seed as f32 / u32::MAX as f32 * 2.0 - 1.0
    }

    /// A decaying string: `harmonics` are the levels of the fundamental and up.
    fn string(hz: f32, rate: u32, seconds: f32, harmonics: &[f32], noise_level: f32) -> Vec<f32> {
        let mut seed = 1;
        (0..(rate as f32 * seconds) as usize)
            .map(|i| {
                let t = i as f64 / rate as f64;
                let s: f32 = harmonics
                    .iter()
                    .enumerate()
                    .map(|(k, level)| {
                        let k = k + 1;
                        let turns = (t * hz as f64 * k as f64).fract() as f32;
                        level * (TAU * turns + k as f32).sin() * (-(t as f32) * k as f32).exp()
                    })
                    .sum();
                0.2 * s + noise_level * noise(&mut seed)
            })
            .collect()
    }

    fn detect(signal: &[f32], rate: u32, mode: TunerMode) -> Option<f32> {
        let mut d = PitchDetector::new(rate);
        d.push(signal.iter().copied());
        d.detect(mode)
    }

    const MODES: [TunerMode; 4] = [
        TunerMode::Chromatic,
        TunerMode::Guitar,
        TunerMode::Bass,
        TunerMode::Bass5,
    ];

    const PLUCKED: [f32; 8] = [1.0, 0.8, 0.5, 0.4, 0.25, 0.2, 0.1, 0.1];

    #[test]
    fn every_string_within_one_cent() {
        for rate in [44_100, 48_000, 96_000] {
            for mode in MODES {
                for &s in TunerMode::Guitar.strings().iter().chain(&[23, 28, 33]) {
                    if mode != TunerMode::Chromatic && !mode.strings().contains(&s) {
                        continue;
                    }
                    // Standard, half a step down, and out of tune.
                    for cents in [0.0, -100.0, -37.0, 12.5] {
                        let hz = hz_of(s, cents);
                        let x = string(hz, rate, 0.3, &PLUCKED, 0.001);
                        let got = detect(&x, rate, mode)
                            .unwrap_or_else(|| panic!("{mode:?} {hz} Hz at {rate}: nothing"));
                        let error = cents_between(got, hz);
                        assert!(
                            error.abs() < 1.0,
                            "{mode:?} {hz} Hz at {rate}: {got} Hz, {error} cents"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn weak_fundamental_is_not_an_octave_error() {
        // Small pickups and DI boxes: the bass' second harmonic dominates.
        let harmonics = [0.25, 1.0, 0.5, 0.4, 0.2];
        for &s in TunerMode::Bass5.strings() {
            let hz = hz_of(s, 0.0);
            let x = string(hz, 48_000, 0.3, &harmonics, 0.002);
            let got = detect(&x, 48_000, TunerMode::Bass5).expect("a pitch");
            assert!(cents_between(got, hz).abs() < 3.0, "{hz} Hz: {got} Hz");
        }
    }

    #[test]
    fn silence_noise_and_bad_samples_give_no_note() {
        let mut seed = 7;
        let hiss: Vec<f32> = (0..24_000).map(|_| 0.1 * noise(&mut seed)).collect();
        // Inaudible hum, with a DC offset.
        let hum: Vec<f32> = string(50.0, 48_000, 0.5, &[0.002], 0.0)
            .into_iter()
            .map(|x| x + 0.1)
            .collect();
        for mode in MODES {
            assert_eq!(detect(&[], 48_000, mode), None);
            assert_eq!(detect(&[0.0; 24_000], 48_000, mode), None);
            assert_eq!(detect(&hiss, 48_000, mode), None, "{mode:?} hiss");
            assert_eq!(detect(&hum, 48_000, mode), None, "{mode:?} hum");
        }
        // Works again after a driver glitch.
        let mut d = PitchDetector::new(48_000);
        d.push([f32::NAN, f32::INFINITY]);
        d.push(string(110.0, 48_000, 0.3, &PLUCKED, 0.0));
        assert!(d.detect(TunerMode::Guitar).is_some());
    }

    #[test]
    fn detector_follows_the_latest_note_without_growing() {
        let mut d = PitchDetector::new(48_000);
        let memory = d.samples.capacity();
        for hz in [82.4, 110.0, 146.8, 196.0] {
            for block in string(hz, 48_000, 1.0, &PLUCKED, 0.0).chunks(480) {
                d.push(block.iter().copied());
            }
            let got = d.detect(TunerMode::Guitar).expect("a pitch");
            assert!(cents_between(got, hz).abs() < 1.0, "{hz}: {got}");
        }
        assert_eq!(d.samples.capacity(), memory);
    }

    #[test]
    fn nearest_string_and_half_step_down() {
        let r = read_pitch(82.41, TunerMode::Guitar, false, None).unwrap();
        assert_eq!((r.note, r.string), (40, Some(0)));
        assert!(r.cents.abs() < 0.1);
        // The same string is a semitone sharp for E flat tuning...
        let r = read_pitch(82.41, TunerMode::Guitar, true, None).unwrap();
        assert_eq!((note_name(r.note, true), r.string), ("Eb", Some(0)));
        assert!((r.cents - 100.0).abs() < 0.1);
        // ...whose strings are Eb Ab Db Gb Bb Eb.
        let names: Vec<_> = TunerMode::Guitar
            .strings()
            .iter()
            .map(|s| note_name(s - 1, true))
            .collect();
        assert_eq!(names, ["Eb", "Ab", "Db", "Gb", "Bb", "Eb"]);
        // A flat string reads negative.
        let r = read_pitch(hz_of(28, -20.0), TunerMode::Bass, false, None).unwrap();
        assert_eq!((r.note, r.string), (28, Some(0)));
        assert!((r.cents + 20.0).abs() < 0.1);
        // The low B only with 5 strings.
        let r = read_pitch(hz_of(23, 0.0), TunerMode::Bass5, false, None).unwrap();
        assert_eq!((note_name(r.note, false), r.string), ("B", Some(0)));
        // A chosen string, so slack that another one is nearer.
        let slack = hz_of(45, -400.0);
        let r = read_pitch(slack, TunerMode::Guitar, false, None).unwrap();
        assert_eq!(r.string, Some(0));
        let r = read_pitch(slack, TunerMode::Guitar, false, Some(1)).unwrap();
        assert_eq!((r.note, r.string), (45, Some(1)));
        assert!((r.cents + 400.0).abs() < 0.1);
        assert_eq!(read_pitch(slack, TunerMode::Guitar, false, Some(9)), None);
        // Chromatic: the nearest semitone, whatever the tuning.
        for half_step_down in [false, true] {
            let r =
                read_pitch(hz_of(61, 30.0), TunerMode::Chromatic, half_step_down, None).unwrap();
            assert_eq!((note_name(r.note, false), r.string), ("C#", None));
            assert!((r.cents - 30.0).abs() < 0.1);
        }
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(read_pitch(bad, TunerMode::Guitar, false, None), None);
        }
    }

    #[test]
    fn twelfth_fret_harmonic_tunes_its_own_string() {
        for mode in [TunerMode::Guitar, TunerMode::Bass, TunerMode::Bass5] {
            for half_step_down in [false, true] {
                for (i, s) in mode.strings().iter().enumerate() {
                    let note = s - u8::from(half_step_down);
                    for chosen in [None, Some(i)] {
                        let hz = hz_of(note + 12, -8.0);
                        let r = read_pitch(hz, mode, half_step_down, chosen).unwrap();
                        assert_eq!((r.note, r.string), (note, Some(i)), "{mode:?}");
                        assert!(r.harmonic && (r.cents + 8.0).abs() < 0.1, "{r:?}");
                        let r = read_pitch(hz_of(note, 8.0), mode, half_step_down, chosen);
                        let r = r.unwrap();
                        assert_eq!((r.string, r.harmonic), (Some(i), false));
                    }
                }
            }
        }
        // A whole tone below its note, a G string is not a low E's harmonic...
        let r = read_pitch(hz_of(53, 0.0), TunerMode::Guitar, false, None).unwrap();
        assert_eq!((r.string, r.harmonic), (Some(3), false));
        // ...and a chosen string stays an open one however slack.
        let r = read_pitch(hz_of(57, 0.0), TunerMode::Guitar, false, Some(4)).unwrap();
        assert_eq!((r.string, r.harmonic), (Some(4), false));
        assert!((r.cents + 200.0).abs() < 0.1);
    }

    #[test]
    fn slack_strings_are_still_read() {
        for (mode, semitones) in [
            (TunerMode::Guitar, 9.0),
            (TunerMode::Bass, 11.0),
            (TunerMode::Bass5, 7.0),
        ] {
            for &s in mode.strings() {
                let hz = hz_of(s, -100.0 * semitones);
                let x = string(hz, 48_000, 0.4, &PLUCKED, 0.001);
                let got = detect(&x, 48_000, mode).unwrap_or_else(|| panic!("{mode:?} {hz}"));
                assert!(cents_between(got, hz).abs() < 2.0, "{mode:?} {hz}: {got}");
            }
        }
    }

    #[test]
    fn tracker_hides_glitches_and_holds_the_last_pitch() {
        let mut t = PitchTracker::new(4);
        assert_eq!(t.update(Some(110.0)), None);
        assert_eq!(t.update(Some(110.0)), None);
        assert_eq!(t.update(Some(110.0)), Some(110.0));
        assert_eq!(t.update(Some(220.0)), Some(110.0), "octave glitch");
        assert_eq!(t.update(Some(110.0)), Some(110.0));
        for _ in 0..3 {
            assert_eq!(t.update(None), Some(110.0), "held");
        }
        assert_eq!(t.update(None), None);
        // Another string shows after 3 detections.
        for _ in 0..5 {
            t.update(Some(110.0));
        }
        t.update(Some(147.0));
        t.update(Some(147.0));
        assert_eq!(t.update(Some(147.0)), Some(147.0));
    }
}
