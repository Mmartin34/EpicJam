//! Tempo and beat detection of a sequence's click track.
//!
//! Run once when a sequence is loaded (off the audio thread): click tracks are
//! isolated, percussive and regular, so a simple onset detector is enough. The result
//! is a beat map (sample position + position in the bar of every click) that lets the
//! server metronome follow the sequence exactly, tempo changes included, and gives
//! the tempo to display.
//!
//! The downbeat is found from the accent, the way click tracks mark it: a louder
//! click, or a different pitch (counted with zero crossings). Without a detectable
//! accent, the first click is taken as a downbeat in 4/4.

/// One click of the click track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Beat {
    /// Sample position of the click onset.
    pub at: u32,
    /// Position in the bar, 0 = downbeat.
    pub in_bar: u8,
}

/// Beat map of a click track.
#[derive(Debug, Clone, PartialEq)]
pub struct TempoMap {
    /// Main tempo (from the most common beat spacing).
    pub bpm: f32,
    pub beats_per_bar: u8,
    /// The bar length comes from detected accents (else 4/4 is assumed).
    pub meter_detected: bool,
    pub beats: Box<[Beat]>,
}

impl TempoMap {
    /// First beat at or after `pos` (sample position).
    pub fn next_beat(&self, pos: usize) -> Option<Beat> {
        let i = self.beats.partition_point(|b| (b.at as usize) < pos);
        self.beats.get(i).copied()
    }
}

/// Clicks quieter than this (peak, 16-bit) mean "no click track".
const MIN_PEAK: i32 = 1_000;
/// Onset threshold relative to the loudest click: low enough for unaccented clicks.
const THRESHOLD: f32 = 0.15;
/// Minimum spacing of two onsets (faster than 300 BPM is not a beat).
const REFRACTORY_S: f32 = 0.1;
const AMP_WINDOW_S: f32 = 0.02;
const ZC_WINDOW_S: f32 = 0.01;
/// Beat spacings within this ratio of the median are "regular".
const REGULAR: f32 = 0.08;
/// Relative spread a feature needs to separate accented from plain clicks.
const ACCENT_CONTRAST: f32 = 0.15;
/// Share of bars that must have the same length to trust the detected meter.
const METER_CONSISTENCY: f32 = 0.6;

/// Detects the beats of a mono click track at `sample_rate`. `None` when the track
/// is silent or irregular (no usable tempo).
pub fn analyze(click: &[i16], sample_rate: u32) -> Option<TempoMap> {
    let sr = sample_rate as f32;
    let peak = click.iter().map(|&s| (s as i32).abs()).max()?;
    if peak < MIN_PEAK {
        return None;
    }
    let threshold = (peak as f32 * THRESHOLD) as i32;
    let refractory = (REFRACTORY_S * sr) as usize;
    let amp_window = (AMP_WINDOW_S * sr) as usize;
    let zc_window = (ZC_WINDOW_S * sr) as usize;

    let mut onsets = Vec::new();
    let mut amps = Vec::new();
    let mut zcs = Vec::new();
    let mut i = 0;
    while i < click.len() {
        if (click[i] as i32).abs() >= threshold {
            let amp_end = (i + amp_window).min(click.len());
            amps.push(
                click[i..amp_end]
                    .iter()
                    .map(|&s| (s as i32).abs())
                    .max()
                    .unwrap_or(0) as f32,
            );
            let zc_end = (i + zc_window).min(click.len());
            zcs.push(
                click[i..zc_end]
                    .windows(2)
                    .filter(|w| (w[0] < 0) != (w[1] < 0))
                    .count() as f32,
            );
            onsets.push(i);
            i += refractory;
        } else {
            i += 1;
        }
    }
    if onsets.len() < 4 {
        return None;
    }

    let mut intervals: Vec<usize> = onsets.windows(2).map(|w| w[1] - w[0]).collect();
    intervals.sort_unstable();
    let median = intervals[intervals.len() / 2] as f32;
    let regular: Vec<f32> = intervals
        .iter()
        .map(|&d| d as f32)
        .filter(|d| (d / median - 1.0).abs() <= REGULAR)
        .collect();
    if regular.len() * 2 < intervals.len() {
        return None; // no dominant spacing: not a click track
    }
    let spacing = regular.iter().sum::<f32>() / regular.len() as f32;
    let bpm = 60.0 * sr / spacing;
    if !(20.0..=300.0).contains(&bpm) {
        return None;
    }

    let meter = [&amps, &zcs]
        .into_iter()
        .filter_map(|f| detect_meter(f))
        .max_by(|a, b| a.2.total_cmp(&b.2));
    let (beats_per_bar, accents, meter_detected) = match meter {
        Some((bpb, accents, _)) => (bpb, accents, true),
        None => (4, (0..onsets.len()).map(|i| i % 4 == 0).collect(), false),
    };
    let first = accents.iter().position(|&a| a).unwrap_or(0);
    let mut count =
        (beats_per_bar as usize - first % beats_per_bar as usize) % beats_per_bar as usize;
    let beats = onsets
        .iter()
        .zip(&accents)
        .map(|(&at, &accent)| {
            if accent {
                count = 0;
            }
            let beat = Beat {
                at: at as u32,
                in_bar: count as u8,
            };
            count = (count + 1) % beats_per_bar as usize;
            beat
        })
        .collect();
    Some(TempoMap {
        bpm,
        beats_per_bar,
        meter_detected,
        beats,
    })
}

/// Splits the clicks into accented / plain with one feature. Returns the bar length,
/// the accent flags and the consistency of the bar lengths.
fn detect_meter(feature: &[f32]) -> Option<(u8, Vec<bool>, f32)> {
    let lo = feature.iter().copied().fold(f32::INFINITY, f32::min);
    let hi = feature.iter().copied().fold(0.0f32, f32::max);
    if hi <= 0.0 || (hi - lo) / hi < ACCENT_CONTRAST {
        return None;
    }
    let mid = 0.5 * (lo + hi);
    let mut accents: Vec<bool> = feature.iter().map(|&v| v > mid).collect();
    // The accent is the rarer kind of click (it may be the softer or lower one).
    if accents.iter().filter(|&&a| a).count() * 2 > accents.len() {
        accents.iter_mut().for_each(|a| *a = !*a);
    }
    let marks: Vec<usize> = (0..accents.len()).filter(|&i| accents[i]).collect();
    if marks.len() < 2 {
        return None;
    }
    let mut histogram = [0u32; 17];
    for w in marks.windows(2) {
        if let Some(h) = histogram.get_mut(w[1] - w[0]) {
            *h += 1;
        }
    }
    let (bpb, &votes) = histogram
        .iter()
        .enumerate()
        .skip(2)
        .max_by_key(|(_, &v)| v)?;
    let consistency = votes as f32 / (marks.len() - 1) as f32;
    (consistency >= METER_CONSISTENCY).then_some((bpb as u8, accents, consistency))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    /// Click track: `beats` clicks at `bpm`, starting at `start` samples; the
    /// downbeat of each `bpb` bar uses (`accent_amp`, `accent_hz`).
    fn track(bpm: f32, bpb: usize, beats: usize, start: usize, accent: (f32, f32)) -> Vec<i16> {
        let spacing = 60.0 * SR as f32 / bpm;
        let mut out = vec![0i16; start + (spacing * beats as f32) as usize + SR as usize];
        for b in 0..beats {
            let (amp, hz) = if b % bpb == 0 { accent } else { (0.5, 1_000.0) };
            let at = start + (b as f32 * spacing) as usize;
            for n in 0..(0.03 * SR as f32) as usize {
                let t = n as f32 / SR as f32;
                let v = amp * (-t * 150.0).exp() * (std::f32::consts::TAU * hz * t).sin();
                out[at + n] = (v * 32767.0) as i16;
            }
        }
        out
    }

    #[test]
    fn finds_tempo_and_louder_downbeats() {
        // Starts after some silence; downbeats are louder.
        let t = track(120.0, 4, 32, 1_000, (1.0, 1_000.0));
        let m = analyze(&t, SR).unwrap();
        assert!((m.bpm - 120.0).abs() < 0.2, "{}", m.bpm);
        assert!(m.meter_detected);
        assert_eq!(m.beats_per_bar, 4);
        assert_eq!(m.beats.len(), 32);
        assert_eq!(m.beats[0].in_bar, 0);
        assert_eq!(m.beats[5].in_bar, 1);
        assert!(m.beats[0].at.abs_diff(1_000) < 20, "{}", m.beats[0].at);
        assert_eq!(m.next_beat(1_100).map(|b| b.in_bar), Some(1));
    }

    #[test]
    fn finds_higher_pitched_downbeats_in_three() {
        let t = track(90.0, 3, 24, 0, (0.5, 1_600.0));
        let m = analyze(&t, SR).unwrap();
        assert!((m.bpm - 90.0).abs() < 0.2, "{}", m.bpm);
        assert_eq!((m.beats_per_bar, m.meter_detected), (3, true));
        assert_eq!(
            m.beats[..4].iter().map(|b| b.in_bar).collect::<Vec<_>>(),
            [0, 1, 2, 0]
        );
    }

    #[test]
    fn plain_clicks_assume_four_four_and_silence_has_no_tempo() {
        let t = track(100.0, 4, 16, 0, (0.5, 1_000.0));
        let m = analyze(&t, SR).unwrap();
        assert!(!m.meter_detected && m.beats_per_bar == 4);
        assert!(analyze(&vec![0i16; SR as usize * 4], SR).is_none());
    }
}
