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

impl MetronomeSettings {
    /// A click that sits with the musicians: room to double it.
    pub const DEFAULT_VOLUME: f32 = 0.5;
}

impl Default for MetronomeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            bpm: 120.0,
            beats_per_bar: 4,
            volume: Self::DEFAULT_VOLUME,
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
                Self::DEFAULT_VOLUME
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
    /// Last rendered with [`Self::render_follow`]: the phase belongs to the external
    /// beat source and must not be reset when the click is switched on.
    following: bool,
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
            following: false,
        }
    }

    pub fn settings(&self) -> MetronomeSettings {
        self.settings
    }

    /// Applies new settings. Turning the metronome on restarts at the bar's first beat,
    /// except while following external beats: it then waits for the next one, so the
    /// first click is on time.
    pub fn set_settings(&mut self, settings: MetronomeSettings) {
        let settings = settings.sanitized();
        if settings.enabled && !self.settings.enabled && !self.following {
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
        self.following = false;
        if !self.settings.enabled {
            return;
        }
        let samples_per_beat = self.sample_rate as f64 * 60.0 / self.settings.bpm as f64;
        // Back from [`Self::render_follow`], the position may exceed a beat: resume
        // the regular grid from the last followed beat instead of catching up.
        if self.pos_in_beat >= samples_per_beat {
            self.pos_in_beat %= samples_per_beat;
        }
        for o in out.iter_mut() {
            if self.pos_in_beat < Self::click_len(self.sample_rate) {
                *o += self.click_sample();
            }
            self.pos_in_beat += 1.0;
            if self.pos_in_beat >= samples_per_beat {
                self.pos_in_beat -= samples_per_beat;
                self.beat = (self.beat + 1) % self.settings.beats_per_bar;
            }
        }
    }

    /// Follows an external beat source (a sequence's click track) instead of the
    /// internal grid: a beat starts only at `next = (offset in out, beat in bar)`, so
    /// the click lands exactly on the sequence's clicks, tempo changes included. The
    /// beat counter advances even when the metronome is disabled (beat display).
    pub fn render_follow(&mut self, out: &mut [f32], next: Option<(usize, u8)>) {
        self.following = true;
        let click_len = Self::click_len(self.sample_rate);
        for (i, o) in out.iter_mut().enumerate() {
            if let Some((_, beat)) = next.filter(|&(at, _)| at == i) {
                self.pos_in_beat = 0.0;
                self.beat = beat % self.settings.beats_per_bar;
            }
            if self.settings.enabled && self.pos_in_beat < click_len {
                *o += self.click_sample();
            }
            self.pos_in_beat += 1.0;
        }
    }

    fn click_len(sample_rate: f32) -> f64 {
        (Self::CLICK_LEN_S * sample_rate) as f64
    }

    /// Click waveform at the current position.
    fn click_sample(&self) -> f32 {
        let t = self.pos_in_beat as f32 / self.sample_rate;
        self.settings.volume * click_wave(t, self.beat == 0)
    }

    /// Next beat of the internal grid after what was rendered: (samples from the next
    /// sample to render, position in the bar). Used to tell local clicks the grid.
    pub fn next_beat(&self) -> (f64, u8) {
        let samples_per_beat = self.sample_rate as f64 * 60.0 / self.settings.bpm as f64;
        if self.pos_in_beat < 1.0 {
            // The beat counter already moved on: the click starts at the next sample.
            (0.0, self.beat)
        } else {
            (
                (samples_per_beat - self.pos_in_beat).max(0.0),
                (self.beat + 1) % self.settings.beats_per_bar,
            )
        }
    }
}

/// Click waveform `t` seconds after the beat: an exponentially decaying sine burst,
/// short, percussive, easy to hear; higher pitched on the downbeat.
pub fn click_wave(t: f32, accent: bool) -> f32 {
    let freq = if accent {
        Metronome::ACCENT_HZ
    } else {
        Metronome::BEAT_HZ
    };
    (-t * 150.0).exp() * (TAU * freq * t).sin()
}

/// Beat grid of a local click on the *client* clock: when each click must be heard.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ClickSchedule {
    pub enabled: bool,
    /// Time (µs, client clock) at which beat `anchor_in_bar` must be heard.
    pub anchor_us: f64,
    pub period_us: f64,
    pub anchor_in_bar: u8,
    pub beats_per_bar: u8,
    pub volume: f32,
}

/// Latency-compensated click generated by the client (see docs/ARCHITECTURE.md, §9).
///
/// Fed one 48 kHz sample at a time with the time at which that sample will be heard;
/// starts a click when a beat of the [`ClickSchedule`] is reached. Real-time safe.
#[derive(Debug)]
pub struct LocalClick {
    schedule: ClickSchedule,
    /// Seconds since the current click started (`None` = silent).
    pos: Option<f32>,
    accent: bool,
    /// Time of the last beat that started a click (never twice the same beat).
    last_beat_us: f64,
}

impl Default for LocalClick {
    fn default() -> Self {
        Self {
            schedule: ClickSchedule::default(),
            pos: None,
            accent: false,
            last_beat_us: f64::NEG_INFINITY,
        }
    }
}

impl LocalClick {
    /// Samples later than this after their beat do not start a click (after a jump
    /// of the time base, a late click would be off the beat anyway).
    const LATE_US: f64 = 5_000.0;

    pub fn set_schedule(&mut self, schedule: ClickSchedule) {
        self.schedule = schedule;
    }

    /// Next sample of the click; `t_us` is when this sample will be heard.
    #[inline]
    pub fn next(&mut self, t_us: f64) -> f32 {
        let s = &self.schedule;
        if s.enabled && s.period_us > 0.0 && s.beats_per_bar > 0 {
            let k = ((t_us - s.anchor_us) / s.period_us).floor();
            let beat_us = s.anchor_us + k * s.period_us;
            let since = t_us - beat_us;
            if since < Self::LATE_US && beat_us > self.last_beat_us + 0.5 * s.period_us {
                self.last_beat_us = beat_us;
                let in_bar = (s.anchor_in_bar as i64 + k as i64).rem_euclid(s.beats_per_bar as i64);
                self.accent = in_bar == 0;
                self.pos = Some((since * 1e-6) as f32);
            }
        }
        let Some(t) = self.pos else {
            return 0.0;
        };
        let out = if s.enabled {
            s.volume * click_wave(t, self.accent)
        } else {
            0.0
        };
        let next = t + 1.0 / SAMPLE_RATE_F32;
        self.pos = (next < Metronome::CLICK_LEN_S).then_some(next);
        out
    }
}

/// The network sample rate (local clicks run in the 48 kHz domain).
const SAMPLE_RATE_F32: f32 = crate::audio::SAMPLE_RATE as f32;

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
    fn follow_mode_clicks_only_on_external_beats() {
        let mut m = Metronome::new(
            48_000,
            MetronomeSettings {
                enabled: true,
                volume: 1.0,
                ..Default::default()
            },
        );
        let mut buf = [0.0f32; 128];
        m.render_follow(&mut buf, None);
        // Long silence since the last beat, then a beat at sample 40, bar position 2.
        let mut buf = [0.0f32; 128];
        for _ in 0..100 {
            buf.fill(0.0);
            m.render_follow(&mut buf, None);
        }
        assert!(buf.iter().all(|&s| s == 0.0));
        m.render_follow(&mut buf, Some((40, 2)));
        let first = buf.iter().position(|&s| s != 0.0);
        assert_eq!(first, Some(41));
        assert_eq!(m.current_beat(), 2);

        // Disabled: silent, but the beat display still follows.
        m.set_settings(MetronomeSettings::default());
        let mut buf = [0.0f32; 128];
        m.render_follow(&mut buf, Some((0, 3)));
        assert!(buf.iter().all(|&s| s == 0.0));
        assert_eq!(m.current_beat(), 3);

        // Switched back on mid-beat while following: silent until the next beat.
        for _ in 0..20 {
            m.render_follow(&mut buf, None);
        }
        m.set_settings(MetronomeSettings {
            enabled: true,
            ..Default::default()
        });
        let mut buf = [0.0f32; 128];
        m.render_follow(&mut buf, None);
        assert!(buf.iter().all(|&s| s == 0.0), "stray click off the beat");
        m.render_follow(&mut buf, Some((10, 0)));
        assert_eq!(buf.iter().position(|&s| s != 0.0), Some(11));
    }

    #[test]
    fn local_click_plays_on_the_schedule_with_accents() {
        let mut c = LocalClick::default();
        c.set_schedule(ClickSchedule {
            enabled: true,
            anchor_us: 10_000.0,
            period_us: 500_000.0,
            anchor_in_bar: 3,
            beats_per_bar: 4,
            volume: 1.0,
        });
        let dt = 1e6 / 48_000.0;
        let mut onsets = Vec::new();
        let mut was_playing = false;
        for i in 0..48_000 * 2 {
            let t = i as f64 * dt;
            let _ = c.next(t);
            let playing = c.pos.is_some();
            if playing && !was_playing {
                onsets.push((t, c.accent));
            }
            was_playing = playing;
        }
        // Beats at 10 ms, 510 ms, 1010 ms, 1510 ms; beat 3 then the downbeat.
        let times: Vec<i64> = onsets
            .iter()
            .map(|(t, _)| (*t / 1000.0).round() as i64)
            .collect();
        assert_eq!(times, [10, 510, 1010, 1510]);
        assert_eq!(
            onsets.iter().map(|(_, a)| *a).collect::<Vec<_>>(),
            [false, true, false, false]
        );
        // A slightly moved anchor (new clock estimate) does not replay the same beat.
        let mut s = c.schedule;
        s.anchor_us += 300.0;
        c.set_schedule(s);
        assert_eq!(c.next(1_510_400.0), 0.0);
    }

    #[test]
    fn next_beat_of_the_internal_grid() {
        let mut m = Metronome::new(
            48_000,
            MetronomeSettings {
                enabled: true,
                ..Default::default()
            },
        );
        assert_eq!(m.next_beat(), (0.0, 0));
        let mut buf = [0.0f32; 1000];
        m.render_add(&mut buf);
        let (samples, in_bar) = m.next_beat();
        assert!((samples - 23_000.0).abs() < 1e-6 && in_bar == 1);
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
