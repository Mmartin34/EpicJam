//! Drum machine: plays a style with a recorded kit, sample-accurate, in the mix.
//!
//! Rendered by the server inside its tick, exactly like the metronome: no block to wait
//! for, no decoder, no allocation, so it adds no latency to anybody. The kits are
//! decoded beforehand and live as long as the process (`&'static`), so a ringing cymbal
//! survives a change of kit and nothing is ever freed on the audio thread.
//!
//! It never loops: each bar is composed when it starts, from the chosen groove of the
//! style (or another one every four bars), chance notes, fills, another take of each drum and small human
//! variations of force and timing.

pub mod kit;
pub mod patterns;
mod styles;

pub use kit::{DrumKit, KitError, Piece};
pub use patterns::Meter;
pub use styles::Style;

use crate::audio::SAMPLE_RATE;
use kit::{Hit, PIECES};
use patterns::Line;
use serde::{Deserialize, Serialize};

/// Bars before the groove changes.
const PHRASE_BARS: u32 = 4;
/// Shortest verse or chorus played by [`Part::Auto`].
const MIN_SECTION_BARS: u32 = 8;
/// Drums ringing together, long cymbals included.
const VOICES: usize = 40;
/// Events of the busiest bar, with room to spare (never grown while playing).
const MAX_EVENTS: usize = 160;
/// An open hi-hat is stopped by the closed one within this time.
const CHOKE_S: f32 = 0.03;
/// Headroom of the kit: a full groove sits with the musicians.
const LEVEL: f32 = 0.65;
/// Largest random timing error of a hit, either way.
const HUMAN_MS: f32 = 4.0;

/// Part of the song played.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Part {
    /// Verse and chorus in turn.
    #[default]
    Auto,
    Verse,
    Chorus,
}

/// User-facing settings. The tempo is the metronome's: the band has only one.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct DrumSettings {
    pub style: Style,
    /// One the style has (4/4 always is).
    pub meter: Meter,
    /// Groove of the style in this meter, from 1; 0: another one every few bars.
    pub groove: u8,
    pub part: Part,
    /// A fill ends every so many bars (0 = never).
    pub fill_every: u8,
}

impl Default for DrumSettings {
    fn default() -> Self {
        Self {
            style: Style::Rock,
            meter: Meter::FourFour,
            groove: 0,
            part: Part::Auto,
            fill_every: 8,
        }
    }
}

impl DrumSettings {
    pub const MAX_FILL_EVERY: u8 = 16;

    /// Returns a copy with every field in its valid range.
    pub fn sanitized(self) -> Self {
        // A meter the style does not have: 4/4. A groove it does not have: all in turn.
        let (meter, bars) = match self.style.bars(self.meter) {
            Some(bars) => (self.meter, bars),
            None => (Meter::FourFour, self.style.book().four_four),
        };
        Self {
            meter,
            groove: if self.groove as usize <= bars.grooves.len() {
                self.groove
            } else {
                0
            },
            fill_every: self.fill_every.min(Self::MAX_FILL_EVERY),
            ..self
        }
    }
}

/// A hit of the current bar.
#[derive(Debug, Clone, Copy)]
struct Event {
    /// Beats from the start of the bar.
    at: f64,
    piece: Piece,
    velocity: f32,
}

/// A drum ringing.
#[derive(Clone, Copy)]
struct Voice {
    pcm: &'static [i16],
    piece: Piece,
    pos: usize,
    /// Samples before it starts, inside the tick being rendered.
    delay: usize,
    gains: [f32; 2],
    fade: f32,
    fade_step: f32,
}

pub struct DrumMachine {
    settings: DrumSettings,
    kit: Option<&'static DrumKit>,
    playing: bool,
    /// Beats since the start of the bar.
    pos: f64,
    /// Next beat to report.
    next_beat: u8,
    bar: u32,
    /// Of the current bar: `settings` may already ask for another one.
    meter: Meter,
    events: Vec<Event>,
    next_event: usize,
    voices: [Option<Voice>; VOICES],
    /// Last take used of each piece.
    last_take: [usize; PIECES],
    groove: usize,
    /// Level of the style of the current bar.
    level: f32,
    chorus: bool,
    /// The current bar ends with a fill.
    filling: bool,
    rng: u32,
}

impl DrumMachine {
    /// `seed`: any number; two machines with the same one play the same.
    pub fn new(seed: u32) -> Self {
        Self {
            settings: DrumSettings::default(),
            kit: None,
            playing: false,
            pos: 0.0,
            next_beat: 0,
            bar: 0,
            meter: Meter::default(),
            events: Vec::with_capacity(MAX_EVENTS),
            next_event: 0,
            voices: [None; VOICES],
            last_take: [0; PIECES],
            groove: 0,
            level: 1.0,
            chorus: false,
            filling: false,
            // xorshift never leaves zero.
            rng: seed | 1,
        }
    }

    pub fn settings(&self) -> DrumSettings {
        self.settings
    }

    /// Style, meter, part and fills are heard from the next bar, so a change is never a stumble.
    pub fn set_settings(&mut self, settings: DrumSettings) {
        self.settings = settings.sanitized();
    }

    /// The next hits come from `kit`; the drums still ringing finish.
    pub fn set_kit(&mut self, kit: &'static DrumKit) {
        self.kit = Some(kit);
    }

    pub fn has_kit(&self) -> bool {
        self.kit.is_some()
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    /// Starts at the first beat of the first bar, or stops (the cymbals ring out).
    pub fn set_playing(&mut self, playing: bool) {
        let playing = playing && self.kit.is_some();
        if playing && !self.playing {
            self.pos = 0.0;
            self.bar = 0;
            self.filling = false;
            self.compose();
        }
        self.playing = playing;
    }

    /// Bar being played, from 0.
    pub fn bar(&self) -> u32 {
        self.bar
    }

    /// Meter being played.
    pub fn meter(&self) -> Meter {
        self.meter
    }

    /// Groove being played, from 1.
    pub fn groove(&self) -> u8 {
        self.groove as u8 + 1
    }

    pub fn in_chorus(&self) -> bool {
        self.chorus
    }

    pub fn filling(&self) -> bool {
        self.filling
    }

    /// Next beat after what was rendered: (samples from the next sample to render,
    /// position in the bar). Tells the local clicks the grid.
    pub fn next_beat(&self, bpm: f32) -> (f64, u8) {
        (
            ((self.next_beat as f64 - self.pos) * samples_per_beat(bpm)).max(0.0),
            self.next_beat % self.meter.beats(),
        )
    }

    /// Adds this tick to `out` (interleaved stereo). Returns the beat starting in it,
    /// as (sample, position in the bar), for the metronome to follow.
    pub fn render_add(&mut self, out: &mut [f32], bpm: f32) -> Option<(usize, u8)> {
        let n = out.len() / 2;
        let beat = if self.playing {
            self.advance(n, samples_per_beat(bpm))
        } else {
            None
        };
        // Their volume belongs to each listener and to the recording, not to the machine.
        let gain = LEVEL / 32768.0;
        for slot in &mut self.voices {
            if let Some(v) = slot {
                if !v.render_add(out, gain) {
                    *slot = None;
                }
            }
        }
        beat
    }

    /// Moves the bar `n` samples forward and starts the hits met on the way.
    fn advance(&mut self, n: usize, per_beat: f64) -> Option<(usize, u8)> {
        let mut beat = None;
        let sample = |at: f64, pos: f64| ((at - pos) * per_beat).ceil().max(0.0) as usize;
        loop {
            while let Some(&e) = self.events.get(self.next_event) {
                let at = sample(e.at, self.pos);
                if at >= n {
                    break;
                }
                self.next_event += 1;
                self.start(e, at);
            }
            let beats = self.meter.beats();
            while self.next_beat < beats {
                let at = sample(self.next_beat as f64, self.pos);
                if at >= n {
                    break;
                }
                beat = Some((at, self.next_beat));
                self.next_beat += 1;
            }
            if sample(beats as f64, self.pos) >= n {
                break;
            }
            self.pos -= beats as f64;
            self.bar = self.bar.wrapping_add(1);
            self.compose();
        }
        self.pos += n as f64 / per_beat;
        beat
    }

    /// Writes the bar about to start into `events`.
    fn compose(&mut self) {
        let s = self.settings;
        let book = s.style.book();
        self.level = book.level;
        let after_fill = self.filling;
        self.filling =
            s.fill_every > 0 && self.bar.wrapping_add(1).is_multiple_of(s.fill_every as u32);

        let section = MIN_SECTION_BARS.max(s.fill_every as u32);
        let chorus = match s.part {
            Part::Auto => (self.bar / section) % 2 == 1,
            Part::Verse => false,
            Part::Chorus => true,
        };
        let part_changed = chorus != self.chorus;
        self.chorus = chorus;
        // The settings are sanitized: the style has this meter.
        let bars = s.style.bars(s.meter).unwrap_or(book.four_four);
        let meter_changed = s.meter != self.meter;
        self.meter = s.meter;
        let grooves = bars.grooves;
        if s.groove > 0 {
            self.groove = s.groove as usize - 1;
        } else if self.bar == 0 || meter_changed {
            // Starts with the plainest one: the band has to find the beat.
            self.groove = 0;
        } else if part_changed || self.bar.is_multiple_of(PHRASE_BARS) {
            // Another one than the last.
            let step = 1 + self.below(grooves.len() - 1);
            self.groove = (self.groove + step) % grooves.len();
        }
        self.groove %= grooves.len();
        let groove = &grooves[self.groove];
        let phrase = if chorus {
            &groove.chorus
        } else {
            &groove.verse
        };
        let answer = if self.bar.is_multiple_of(2) {
            &[]
        } else {
            phrase.b
        };
        // Fills on the groove's own grid: a straight one in a shuffle is a stumble.
        let triplets = groove.in_triplets(s.meter);
        let on_grid = |f: &&patterns::Fill| f.in_triplets(s.meter) == triplets;
        let fills = if bars.fills.iter().any(|f| on_grid(&f)) {
            bars.fills
        } else {
            styles::spare_fills(triplets)
        };

        self.events.clear();
        self.next_event = 0;
        self.next_beat = 0;
        let fill = if self.filling {
            let chosen = self.below(fills.iter().filter(on_grid).count());
            fills.iter().filter(on_grid).nth(chosen)
        } else {
            None
        };
        let end = s.meter.beats() as f32;
        let until = fill.map_or(end, |f| f.from);
        for line in phrase.a {
            if !answer.iter().any(|l| l.0 == line.0) {
                self.add_line(line, 0.0, until, after_fill);
            }
        }
        for line in answer {
            self.add_line(line, 0.0, until, after_fill);
        }
        if let Some(f) = fill {
            for line in f.lines {
                self.add_line(line, f.from, end, false);
            }
        }
        if after_fill {
            self.push(0.0, Piece::Crash, book.crash);
        }
        self.events.sort_unstable_by(|a, b| a.at.total_cmp(&b.at));
    }

    /// Adds the hits of a line between two beats. `crashed`: a crash takes the first
    /// beat, in place of the cymbal that would play it.
    fn add_line(&mut self, &(piece, steps): &Line, from: f32, until: f32, crashed: bool) {
        let beats_per_step = self.meter.beats() as f32 / steps.len() as f32;
        for (i, step) in steps.bytes().enumerate() {
            let at = i as f32 * beats_per_step;
            let Some((velocity, chance)) = patterns::hit(step) else {
                continue;
            };
            let cymbal = matches!(
                piece,
                Piece::HatClosed | Piece::HatOpen | Piece::Ride | Piece::RideBell
            );
            if at < from || at >= until || (crashed && i == 0 && cymbal) {
                continue;
            }
            if chance >= 1.0 || self.unit() < chance {
                self.push(at as f64, piece, velocity);
            }
        }
    }

    fn push(&mut self, at: f64, piece: Piece, velocity: f32) {
        if self.events.len() < MAX_EVENTS {
            // Two draws: small errors are more likely than large ones.
            let human = self.unit() + self.unit() - 1.0;
            let late = if piece == Piece::Snare {
                self.settings.style.book().laid_back_ms
            } else {
                0.0
            };
            let velocity = (velocity * (1.0 + 0.16 * (self.unit() - 0.5))).min(1.0);
            let ms = human * HUMAN_MS + late;
            self.events.push(Event {
                at: (at + ms as f64 * BEATS_PER_MS).max(0.0),
                piece,
                velocity,
            });
        }
    }

    fn start(&mut self, e: Event, delay: usize) {
        let Some(kit) = self.kit else {
            return;
        };
        let Some(piece) = kit.resolve(e.piece) else {
            return;
        };
        let hits = kit.hits(piece, e.velocity);
        if hits.is_empty() {
            return;
        }
        // Never the same take twice in a row: that is what sounds like a machine.
        let last = &mut self.last_take[piece as usize];
        *last = (*last + 1) % hits.len();
        let hit: Hit = hits[*last];
        if matches!(piece, Piece::HatClosed | Piece::HatPedal) {
            for v in self.voices.iter_mut().flatten() {
                if v.piece == Piece::HatOpen {
                    v.fade_step = 1.0 / (CHOKE_S * SAMPLE_RATE as f32);
                }
            }
        }
        let level = hit.gain * self.level;
        let [l, r] = kit.gains(piece, e.velocity);
        let voice = Voice {
            pcm: kit.samples(hit),
            piece,
            pos: 0,
            delay,
            gains: [l * level, r * level],
            fade: 1.0,
            fade_step: 0.0,
        };
        // All in use: the one nearest to its end makes room, the least audible.
        let slot = self
            .voices
            .iter_mut()
            .min_by_key(|v| v.as_ref().map_or(0, |v| 1 + v.pcm.len() - v.pos));
        if let Some(slot) = slot {
            *slot = Some(voice);
        }
    }

    /// Random number in 0..1 (xorshift: no state to share, no system call).
    fn unit(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        (self.rng >> 8) as f32 / (1u32 << 24) as f32
    }

    /// Random number below `n` (0 when `n` is 0).
    fn below(&mut self, n: usize) -> usize {
        ((self.unit() * n as f32) as usize).min(n.saturating_sub(1))
    }
}

/// The human timing error is a share of the beat, right at 120 BPM: slightly looser on a
/// slow song, tighter on a fast one, as drummers are.
const BEATS_PER_MS: f64 = 120.0 / 60_000.0;

fn samples_per_beat(bpm: f32) -> f64 {
    SAMPLE_RATE as f64 * 60.0 / bpm.max(1.0) as f64
}

impl Voice {
    /// Adds one tick; `false` once finished.
    fn render_add(&mut self, out: &mut [f32], gain: f32) -> bool {
        let skip = std::mem::take(&mut self.delay);
        let [l, r] = self.gains;
        let frames = out.as_chunks_mut::<2>().0.iter_mut().skip(skip);
        for (o, &s) in frames.zip(&self.pcm[self.pos..]) {
            let s = s as f32 * gain * self.fade;
            o[0] += s * l;
            o[1] += s * r;
            self.pos += 1;
            self.fade -= self.fade_step;
            if self.fade <= 0.0 {
                return false;
            }
        }
        self.pos < self.pcm.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::FRAME_SIZE;

    /// Kit whose every piece is one short burst.
    fn kit() -> &'static DrumKit {
        let mut index = String::new();
        for p in [
            "kick", "snare", "side", "hat", "pedal", "open", "ride", "bell", "crash", "tomhigh",
            "tommid", "tomlow",
        ] {
            index += &format!("mix {p} 1 0\nhit {p} 0 0 100 1\nhit {p} 0 100 100 1\n");
        }
        Box::leak(Box::new(
            DrumKit::new(vec![16_000; 200], &index).expect("valid kit"),
        ))
    }

    fn machine(style: Style) -> DrumMachine {
        machine_in(style, Meter::FourFour)
    }

    /// Every style in every meter it has.
    fn all() -> impl Iterator<Item = (Style, Meter)> {
        let with = |s: Style| Meter::ALL.map(|m| (s, m));
        let has = |&(s, m): &(Style, Meter)| s.bars(m).is_some();
        Style::ALL.into_iter().flat_map(with).filter(has)
    }

    /// Ticks of a bar at 120 BPM.
    fn bar_ticks(meter: Meter) -> usize {
        375 * meter.beats() as usize
    }

    fn machine_in(style: Style, meter: Meter) -> DrumMachine {
        let mut m = DrumMachine::new(7);
        m.set_kit(kit());
        m.set_settings(DrumSettings {
            style,
            meter,
            ..Default::default()
        });
        m.set_playing(true);
        assert_eq!(m.meter(), meter);
        m
    }

    /// Renders `ticks`; returns the audio and the beats as (sample, position in bar).
    fn play(m: &mut DrumMachine, ticks: usize, bpm: f32) -> (Vec<f32>, Vec<(usize, u8)>) {
        let mut out = vec![0.0; ticks * 2 * FRAME_SIZE];
        let mut beats = Vec::new();
        for (i, tick) in out.chunks_mut(2 * FRAME_SIZE).enumerate() {
            if let Some((at, b)) = m.render_add(tick, bpm) {
                beats.push((i * FRAME_SIZE + at, b));
            }
        }
        (out, beats)
    }

    #[test]
    fn beats_stay_on_the_grid_for_minutes() {
        for (bpm, meter) in [
            (20.0, Meter::FourFour),
            (97.3, Meter::FourFour),
            (300.0, Meter::FourFour),
            (97.3, Meter::ThreeFour),
            (61.7, Meter::SixEight),
            (61.7, Meter::TwelveEight),
        ] {
            let mut m = machine_in(Style::Blues, meter);
            let (_, beats) = play(&mut m, 750 * 120, bpm);
            assert_eq!(beats[0], (0, 0));
            let per_beat = 48_000.0 * 60.0 / bpm as f64;
            for (i, &(at, b)) in beats.iter().enumerate() {
                assert_eq!(b as usize, i % meter.beats() as usize);
                let error = at as f64 - i as f64 * per_beat;
                assert!(error.abs() <= 1.01, "{bpm} BPM, beat {i}: {error}");
            }
            assert_eq!(beats.len(), (120.0 * bpm as f64 / 60.0).ceil() as usize);
        }
    }

    #[test]
    fn next_beat_tells_where_the_next_one_starts() {
        let mut m = machine(Style::Pop);
        assert_eq!(m.next_beat(120.0), (0.0, 0));
        let (_, beats) = play(&mut m, 100, 120.0);
        assert_eq!(beats.len(), 1);
        let (samples, b) = m.next_beat(120.0);
        assert!((samples - (24_000.0 - 6_400.0)).abs() < 1e-3);
        assert_eq!(b, 1);
    }

    #[test]
    fn silent_until_started_and_without_a_kit() {
        let mut m = DrumMachine::new(1);
        m.set_playing(true);
        assert!(!m.playing(), "no kit yet");
        m.set_kit(kit());
        let (out, beats) = play(&mut m, 750, 120.0);
        assert!(beats.is_empty() && out.iter().all(|&s| s == 0.0));
        m.set_playing(true);
        let (out, _) = play(&mut m, 750, 120.0);
        // The first beat comes at once (within the human timing error).
        let first = out.iter().position(|&s| s != 0.0).unwrap() / 2;
        assert!(first < 300, "{first}");
    }

    #[test]
    fn bars_differ_and_fills_come_on_time() {
        for (style, meter) in all() {
            let mut m = machine_in(style, meter);
            m.set_settings(DrumSettings {
                fill_every: 4,
                ..m.settings()
            });
            let mut bars = Vec::new();
            // A bar is composed with its first sample: look just after it.
            play(&mut m, 1, 120.0);
            for bar in 0..32u32 {
                assert_eq!(m.bar(), bar);
                assert_eq!(m.filling(), bar % 4 == 3, "{style:?} bar {bar}");
                assert_eq!(m.in_chorus(), (bar / 8) % 2 == 1, "{style:?} bar {bar}");
                let crash = m.events.iter().any(|e| e.piece == Piece::Crash);
                assert_eq!(crash, bar > 0 && bar % 4 == 0, "{style:?} bar {bar}");
                assert!(m.events.len() > 4 && m.events.len() < MAX_EVENTS / 2);
                let steps: Vec<_> = m
                    .events
                    .iter()
                    .map(|e| ((e.at * 12.0).round() as i32, e.piece as u8))
                    .collect();
                bars.push(steps);
                play(&mut m, bar_ticks(meter), 120.0);
            }
            bars.sort();
            bars.dedup();
            let n = bars.len();
            // Fewer notes, so fewer ways, in the short bars of 6/8.
            let enough = if meter == Meter::SixEight { 9 } else { 12 };
            assert!(n >= enough, "{style:?} {meter:?}: {n} different bars");
        }
    }

    #[test]
    fn a_chosen_groove_stays_and_varied_changes() {
        for (chosen, expected) in [(2, 1), (0, 3), (99, 3)] {
            let mut m = machine(Style::Funk);
            m.set_settings(DrumSettings {
                groove: chosen,
                ..m.settings()
            });
            m.set_playing(false);
            m.set_playing(true);
            let mut seen = Vec::new();
            for _ in 0..32 {
                play(&mut m, 1500, 120.0);
                seen.push(m.groove());
            }
            if chosen == 2 {
                assert!(seen.iter().all(|&g| g == 2), "{seen:?}");
            }
            seen.sort();
            seen.dedup();
            assert!(seen.len() >= expected, "{chosen}: {seen:?}");
        }
    }

    #[test]
    fn a_new_meter_waits_for_the_next_bar_and_leaves_no_gap() {
        let mut m = machine(Style::Rock);
        let ask = |m: &mut DrumMachine, style, meter| {
            m.set_settings(DrumSettings {
                style,
                meter,
                ..m.settings()
            })
        };
        // In the middle of the first bar.
        let (_, mut beats) = play(&mut m, 700, 120.0);
        ask(&mut m, Style::Rock, Meter::ThreeFour);
        assert_eq!(m.meter(), Meter::FourFour);
        beats.extend(play(&mut m, 375 * 4, 120.0).1);
        assert_eq!((m.meter(), m.groove()), (Meter::ThreeFour, 1));
        // Disco is never in three.
        ask(&mut m, Style::Disco, Meter::ThreeFour);
        assert_eq!(m.settings().meter, Meter::FourFour);
        beats.extend(play(&mut m, 375 * 3, 120.0).1);
        let in_bar: Vec<_> = beats.iter().map(|b| b.1).collect();
        assert_eq!(in_bar, [0, 1, 2, 3, 0, 1, 2, 0, 1]);
        assert_eq!(m.meter(), Meter::FourFour);
    }

    #[test]
    fn a_new_style_changes_nothing_before_the_next_bar() {
        let louder = Style::ALL
            .into_iter()
            .find(|s| s.book().level != Style::Rock.book().level)
            .expect("styles of different levels");
        let mut kept = machine(Style::Rock);
        let mut changed = machine(Style::Rock);
        play(&mut kept, 700, 120.0);
        play(&mut changed, 700, 120.0);
        changed.set_settings(DrumSettings {
            style: louder,
            ..changed.settings()
        });
        let rest = bar_ticks(Meter::FourFour) - 700;
        let (expected, _) = play(&mut kept, rest, 120.0);
        assert!(expected.iter().any(|&s| s != 0.0));
        assert!(play(&mut changed, rest, 120.0).0 == expected);
        play(&mut changed, 1, 120.0);
        assert_eq!(changed.level, louder.book().level);
    }

    #[test]
    fn fills_keep_the_grid_of_the_groove() {
        for (style, meter) in all() {
            let grooves = style.bars(meter).unwrap().grooves;
            for g in 1..=grooves.len() as u8 {
                let mut m = machine_in(style, meter);
                m.set_settings(DrumSettings {
                    groove: g,
                    fill_every: 1,
                    ..m.settings()
                });
                let triplets = grooves[g as usize - 1].in_triplets(meter);
                let compound = matches!(meter, Meter::SixEight | Meter::TwelveEight);
                let steps = match (compound, triplets) {
                    (true, _) => 6.0,
                    (_, true) => 3.0,
                    _ => 4.0,
                };
                // The first bar was composed before the fills were asked for.
                play(&mut m, 1, 120.0);
                for _ in 0..8 {
                    play(&mut m, bar_ticks(meter), 120.0);
                    assert!(m.filling());
                    for e in &m.events {
                        let off = (e.at * steps - (e.at * steps).round()).abs() / steps;
                        assert!(off < 0.03, "{style:?} {meter:?} groove {g}: {e:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn closed_hat_stops_the_open_one() {
        let pcm = vec![16_000; 48_000];
        let index = "mix kick 1 0\nhit kick 0 0 9 1\nmix snare 1 0\nhit snare 0 0 9 1\n\
                     mix hat 0 0\nhit hat 0 0 9 1\nmix open 1 0\nhit open 0 0 48000 1\n";
        let mut m = DrumMachine::new(1);
        m.set_kit(Box::leak(Box::new(DrumKit::new(pcm, index).unwrap())));
        let hit = |piece| Event {
            at: 0.0,
            piece,
            velocity: 1.0,
        };
        m.start(hit(Piece::HatOpen), 10);
        let (out, _) = play(&mut m, 100, 120.0);
        assert!(out[..20].iter().all(|&s| s == 0.0) && out[20] != 0.0);
        assert!(out[2 * 6_399] != 0.0, "still ringing");
        m.start(hit(Piece::HatClosed), 0);
        let (out, _) = play(&mut m, 100, 120.0);
        let end = out.iter().rposition(|&s| s != 0.0).unwrap() / 2;
        assert!((1_400..1_500).contains(&end), "{end}");
    }

    #[test]
    fn more_hits_than_voices_never_grow_anything() {
        let mut m = machine(Style::Rock);
        let capacity = m.events.capacity();
        for _ in 0..3 * VOICES {
            m.start(
                Event {
                    at: 0.0,
                    piece: Piece::Snare,
                    velocity: 0.9,
                },
                0,
            );
        }
        play(&mut m, 20_000, 300.0);
        assert_eq!(m.events.capacity(), capacity);
    }

    #[test]
    fn sanitizes_out_of_range_values() {
        let s = DrumSettings {
            fill_every: 200,
            ..Default::default()
        }
        .sanitized();
        assert_eq!(s.fill_every, DrumSettings::MAX_FILL_EVERY);
    }
}
