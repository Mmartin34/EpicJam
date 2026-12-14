//! Sequence-indexed jitter buffer: statistical depth, loss concealment and clock
//! drift compensation.
//!
//! Absorbs network jitter by holding a few frames before playing them out at the
//! consumer's pace (one [`JitterBuffer::pop`] per frame: server tick or sound card).
//!
//! **Timing model.** Every arrival is stamped with its *lag* `x = pops - seq`: frames
//! the consumer had taken when frame `seq` arrived, minus its sequence number (network
//! delay + clock offset, in frames). Playout takes frame `seq` at pop `seq + K`, so a
//! frame is on time when `x <= K`. `K` (the alignment) only changes by the buffer's
//! own decisions (hold: +1 frame of latency, skip: -1), never by arrivals, which keeps
//! the mechanisms below independent of each other:
//!
//! - **Statistical depth** (adaptive mode, [`JitterBuffer::set_adaptive`]): for every
//!   candidate alignment, the buffer counts the *glitches* the arrivals of the last 15
//!   to 30 s would have caused there. A run of consecutive late frames is one glitch:
//!   a 12 ms stall is one audible event, not 9 lost frames. The target is the smallest
//!   depth with at most [`ALLOWED_GLITCHES`] glitch in that window, counted from the
//!   earliest arrival (the floor). An isolated spike is concealed instead of adding
//!   latency; repeated ones raise the depth at once; when they stop, the depth comes
//!   back down within the window. (Jamulus does the same with simulated buffers of
//!   every size. The former rule, +1 frame per underrun and -1 after 30 s without
//!   any, ratcheted up to 6-7 frames on a clean wired link with drift and rare spikes.)
//! - **No re-priming on an isolated underrun**: a frame missing at its playout time is
//!   concealed and playout moves on (its packet, if it comes, is late and dropped):
//!   one late packet costs one concealed frame, not latency. Playout *holds* (conceals
//!   without moving on: +1 frame of latency) only while the statistics ask for more
//!   depth than the alignment gives, so added latency is paid when a glitch happens
//!   anyway. A stream that stays late for [`REALIGN_LATE`] arrivals (the path got
//!   longer for good) is re-primed.
//! - **Latency trimming / overrun**: when the alignment exceeds the target during a
//!   whole [`TRIM_FRAMES`] window, one frame is skipped; far above it (the path got
//!   shorter, a burst), the excess is dropped at once.
//! - **Clock drift compensation**: the two sound card / server clocks differ by tens
//!   of ppm (one frame every 20-30 s). A slow PI loop keeps the average lag constant by
//!   consuming slightly more or fewer input frames per output frame through a
//!   [`DriftResampler`] (at most ±[`MAX_DRIFT_PPM`] ppm: inaudible), instead of a frame
//!   skipped or concealed every few tens of seconds. Costs 2 samples (0.04 ms).
//! - **Reordering**: frames are stored by sequence number within the window.
//! - **Loss**: a missing frame is concealed by replaying the last output frame
//!   alternately time-reversed and forward ("ping-pong", every junction continuous)
//!   with a smooth decay (-6 dB per 2.67 ms).
//! - **Declicking**: any discontinuity (concealment, skipped frames, resync) is
//!   smoothed by a [`Declicker`] ramp. Without it each loss is heard as a "poc".
//! - **Redundant copies** (ADPCM link mode, see `crate::link`): [`JitterBuffer::recover`]
//!   fills a missing frame from a later packet if it is still before its playout time.
//!
//! All buffers are allocated up front: `push` and `pop` never allocate.

use crate::audio::{frames_for_ms, FRAMES_PER_SECOND};
use crate::dsp::Declicker;
use crate::resample::DriftResampler;

/// Half of the statistics window (~15 s): the adaptive depth is decided on the
/// arrivals of the last 15 to 30 s.
pub const STATS_HALF_FRAMES: u32 = 15 * FRAMES_PER_SECOND;
/// Glitches (runs of late frames) tolerated per statistics window at the chosen depth.
pub const ALLOWED_GLITCHES: u32 = 1;
/// Arrivals before the statistics alone decide (~2 s): until then the target set by
/// the user (or in force at the last restart) is a floor.
const WARMUP_ARRIVALS: u32 = 2 * FRAMES_PER_SECOND;
/// Window for latency trimming (~1 s).
pub const TRIM_FRAMES: u32 = FRAMES_PER_SECOND;
/// Alignment excess (frames, at least) dropped at once instead of trimmed.
const OVERRUN_SLACK: i32 = 4;
/// Consecutive late arrivals (~50 ms) meaning the stream is behind for good: re-prime.
pub const REALIGN_LATE: u32 = frames_for_ms(50) as u32;
/// Candidate alignments tracked by the statistics (frames, ~340 ms).
const LAG_BINS: usize = 256;
/// Bins kept below the floor, so the histogram rarely needs re-centring.
const LAG_MARGIN: i32 = 16;
/// Concealment fades by half every this many samples (2.67 ms at 48 kHz).
const CONCEAL_HALF_LIFE: f32 = 128.0;
/// Largest drift correction (ppm). Sound card clocks are within ±100 ppm.
pub const MAX_DRIFT_PPM: f64 = 1000.0;
/// Averaging of the lag fed to the drift loop (~2 s).
const DRIFT_AVG_FRAMES: f64 = 2.0 * FRAMES_PER_SECOND as f64;
/// Arrivals averaged before the drift loop locks its reference (~4 s).
const DRIFT_LOCK_ARRIVALS: u32 = 4 * FRAMES_PER_SECOND;
/// Time constant of the drift loop (~15 s): slow, so jitter does not modulate the pitch.
const DRIFT_LOOP_FRAMES: f64 = 15.0 * FRAMES_PER_SECOND as f64;
/// The drift loop stops integrating after this long without arrivals (~1 s).
const DRIFT_STALE_FRAMES: u32 = FRAMES_PER_SECOND;

/// Counters exposed for monitoring.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct JitterStats {
    pub received: u64,
    /// Frames that arrived after their playout time.
    pub late: u64,
    /// Frames concealed because they never arrived (or arrived too late).
    pub lost: u64,
    /// Times the buffer had nothing to play.
    pub underruns: u64,
    /// Frames discarded to bring latency back to target.
    pub dropped: u64,
    /// Times the buffer was reset because a packet was far outside the window.
    pub resyncs: u64,
    /// Times playout was re-primed because the stream stayed late.
    pub realigns: u64,
    /// Target changes made by the adaptive mode.
    pub adaptations: u64,
    /// Frames skipped to bring the latency back to the target (also in `dropped`).
    pub trims: u64,
    /// Missing frames rebuilt from a redundant copy in a later packet (not in `received`).
    pub recovered: u64,
}

impl JitterStats {
    /// Frames missing at playout time, or rebuilt from a redundant copy (they *would*
    /// have been missing): what redundancy can fix. Underruns are left out on purpose:
    /// they come from jitter, often the sound card's own bursts (WASAPI 10 ms blocks),
    /// which copies cannot help.
    pub fn loss_events(&self) -> u64 {
        self.lost + self.recovered
    }
}

/// What `pop` produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopOutcome {
    /// A real frame was played.
    Played,
    /// A synthetic frame (loss / underrun concealment) was produced.
    Concealed,
    /// Nothing received yet, or waiting for the first frames: silence.
    Silent,
}

impl PopOutcome {
    fn rank(self) -> u8 {
        match self {
            Self::Played => 0,
            Self::Concealed => 1,
            Self::Silent => 2,
        }
    }
}

/// Late-arrival statistics over a sliding window of two halves.
///
/// `events[h][k]` counts the runs of arrivals later than the alignment `base + k`
/// (glitches that alignment would have had) in half `h`.
#[derive(Clone)]
struct LagStats {
    base: i32,
    events: [[u16; LAG_BINS]; 2],
    /// Earliest lag of each half.
    floor: [i32; 2],
    cur: usize,
    frames: u32,
    prev: Option<i32>,
    arrivals: u32,
    /// Counts changed since the target was last computed.
    dirty: bool,
}

impl LagStats {
    fn new() -> Self {
        Self {
            base: 0,
            events: [[0; LAG_BINS]; 2],
            floor: [i32::MAX; 2],
            cur: 0,
            frames: 0,
            prev: None,
            arrivals: 0,
            dirty: true,
        }
    }

    fn record(&mut self, x: i32) {
        self.arrivals = self.arrivals.saturating_add(1);
        self.dirty = true;
        let prev = self.prev.replace(x);
        if prev.is_none() {
            self.rebase(x);
        }
        self.floor[self.cur] = self.floor[self.cur].min(x);
        let floor = self.floor().unwrap_or(x);
        if x - self.base < LAG_MARGIN / 4 || floor - self.base > 3 * LAG_MARGIN {
            self.rebase(floor.min(x));
        }
        let Some(p) = prev else { return };
        // Alignments in [p, x) see a new late run start with this arrival.
        let lo = (p - self.base).max(0) as usize;
        let hi = (x - self.base).clamp(0, LAG_BINS as i32) as usize;
        for e in self.events[self.cur].iter_mut().take(hi).skip(lo) {
            *e = e.saturating_add(1);
        }
    }

    /// Moves the histogram so that `lowest` sits [`LAG_MARGIN`] bins above bin 0.
    fn rebase(&mut self, lowest: i32) {
        let delta = (lowest - LAG_MARGIN) as i64 - self.base as i64;
        self.base = lowest - LAG_MARGIN;
        let d = delta.unsigned_abs() as usize;
        for h in &mut self.events {
            if d >= LAG_BINS {
                h.fill(0);
            } else if delta > 0 {
                h.copy_within(d.., 0);
                h[LAG_BINS - d..].fill(0);
            } else if delta < 0 {
                h.copy_within(..LAG_BINS - d, d);
                h[..d].fill(0);
            }
        }
    }

    /// One consumer frame: rotates the halves of the window.
    fn tick(&mut self) {
        self.frames += 1;
        if self.frames >= STATS_HALF_FRAMES {
            self.frames = 0;
            self.cur ^= 1;
            self.events[self.cur].fill(0);
            self.floor[self.cur] = i32::MAX;
            self.dirty = true;
        }
    }

    fn floor(&self) -> Option<i32> {
        let f = self.floor[0].min(self.floor[1]);
        (f != i32::MAX).then_some(f)
    }

    /// Smallest depth (frames, from the floor) with at most [`ALLOWED_GLITCHES`]
    /// glitches over the window.
    fn required_depth(&self) -> Option<u32> {
        let floor = self.floor()?;
        let worst = (0..LAG_BINS)
            .rev()
            .find(|&k| {
                u32::from(self.events[0][k]) + u32::from(self.events[1][k]) > ALLOWED_GLITCHES
            })
            .map_or(i32::MIN, |k| self.base + k as i32 + 1);
        Some((worst.max(floor) - floor + 1) as u32)
    }
}

/// PI loop keeping the average lag constant (see module docs).
#[derive(Debug, Clone, Default)]
struct DriftControl {
    avg: f64,
    arrivals: u32,
    reference: Option<f64>,
    integral: f64,
    since_arrival: u32,
    correction: f64,
}

impl DriftControl {
    const W: f64 = 1.0 / DRIFT_LOOP_FRAMES;
    /// Critically damped: no overshoot of the latency after a lock.
    const KP: f64 = 2.0 * Self::W;
    const KI: f64 = Self::W * Self::W;
    const MAX: f64 = MAX_DRIFT_PPM * 1e-6;

    /// `x`: lag of the arrival with its sub-frame part (see `Playout::arrive`).
    fn on_arrival(&mut self, x: f64) {
        self.avg = if self.arrivals == 0 {
            x
        } else {
            self.avg + (x - self.avg) / DRIFT_AVG_FRAMES
        };
        self.arrivals = self.arrivals.saturating_add(1);
        self.since_arrival = 0;
        if self.reference.is_none() && self.arrivals >= DRIFT_LOCK_ARRIVALS {
            self.reference = Some(self.avg);
        }
    }

    /// Once per output frame: input frames to consume per output frame, minus 1.
    fn update(&mut self) -> f64 {
        self.since_arrival = self.since_arrival.saturating_add(1);
        let limit = Self::MAX / Self::KI;
        let e = match self.reference {
            Some(r) if self.since_arrival < DRIFT_STALE_FRAMES => {
                let e = self.avg - r;
                self.integral = (self.integral + e).clamp(-limit, limit);
                e
            }
            _ => 0.0,
        };
        // A lag growing means we consume faster than the sender produces: slow down.
        self.correction = (-(Self::KP * e + Self::KI * self.integral)).clamp(-Self::MAX, Self::MAX);
        self.correction
    }

    /// New alignment: the lag reference is measured again, the learnt drift is kept.
    fn relock(&mut self) {
        self.arrivals = 0;
        self.reference = None;
    }
}

struct Slot {
    seq: u32,
    filled: bool,
    data: Vec<f32>,
}

/// The frame-level buffer (everything but the drift resampler).
struct Playout {
    frame_size: usize,
    channels: usize,
    slots: Vec<Slot>,
    target_depth: u32,
    /// Floor of the adaptive target until the statistics are warmed up.
    warmup_target: u32,
    /// Sequence number of the next frame to play.
    next_seq: Option<u32>,
    /// Highest sequence number received so far.
    highest_seq: Option<u32>,
    primed: bool,
    /// Frames taken by the consumer: the clock of the lags.
    pops: u32,
    /// Subtracted from every lag so they stay small numbers.
    lag_origin: u32,
    lags: LagStats,
    /// Consecutive late arrivals.
    late_run: u32,
    /// Lag of the newest arrival, and the largest one of the current trim window.
    last_lag: i32,
    trim_max_lag: i32,
    /// Time of the last pop (µs, caller's clock, when given) and the consumer's exact
    /// input position then, relative to pops (frames): the sub-frame part of the lags.
    phase_time: Option<u64>,
    phase_offset: f64,
    drift: DriftControl,
    /// Last output frame: source of the concealment.
    last_frame: Vec<f32>,
    conceal_gain: f32,
    /// Per-sample concealment decay.
    conceal_decay: f32,
    /// Next concealed frame is played time-reversed.
    conceal_reverse: bool,
    /// The next stored frame directly continues the last output.
    continuous: bool,
    declick: Declicker,
    stats: JitterStats,
    /// `(min, max)` target in adaptive mode.
    adaptive: Option<(u32, u32)>,
    /// Smallest alignment excess over the target in the current trim window.
    trim_min_excess: i32,
    trim_frames: u32,
    last_outcome: PopOutcome,
}

impl Playout {
    fn depth(&self) -> u32 {
        match (self.next_seq, self.highest_seq) {
            (Some(next), Some(high)) => {
                let d = high.wrapping_sub(next) as i32 + 1;
                d.max(0) as u32
            }
            _ => 0,
        }
    }

    fn set_target_depth(&mut self, target: u32) {
        let cap = self.slots.len() as u32;
        self.target_depth = target.clamp(1, cap / 2);
        self.warmup_target = self.target_depth;
        self.lags.dirty = true;
    }

    fn push(&mut self, seq: u32, samples: &[f32], t_us: Option<u64>) {
        self.stats.received += 1;
        let Some(next) = self.next_seq else {
            self.restart(seq);
            self.arrive(seq, t_us);
            self.store(seq, samples);
            return;
        };
        let offset = seq.wrapping_sub(next) as i32;
        if offset < 0 {
            self.late_run += 1;
            if offset == -1 && self.late_run >= 2 && self.primed && self.depth() == 0 {
                // Two frames in a row just missed their turn, nothing else waiting:
                // the stream slipped by one frame (clock drift before the loop locks,
                // or a slightly longer path). Play this one now: one concealed frame
                // and +1 frame of latency, instead of concealing every frame until
                // a re-prime.
                self.late_run = 0;
                self.next_seq = Some(seq);
                self.note_highest(seq);
                self.arrive(seq, t_us);
                self.store(seq, samples);
                return;
            }
            if self.late_run < REALIGN_LATE {
                self.stats.late += 1;
                self.note_highest(seq);
                self.arrive(seq, t_us);
                return;
            }
            // Behind playout for ~50 ms: the path got longer for good.
            self.stats.realigns += 1;
            self.restart(seq);
        } else if offset as usize >= self.slots.len() {
            // Far outside the window (sender restarted, long outage...): start over.
            self.stats.resyncs += 1;
            self.restart(seq);
        } else {
            self.late_run = 0;
            self.note_highest(seq);
        }
        self.arrive(seq, t_us);
        self.store(seq, samples);
    }

    /// Updates the highest sequence number. Frames skipped by a jump that playout has
    /// already passed (concealed as underruns) were lost: counted here, since playout
    /// could not tell them from late ones.
    fn note_highest(&mut self, seq: u32) {
        let Some(high) = self.highest_seq else {
            self.highest_seq = Some(seq);
            return;
        };
        if (seq.wrapping_sub(high) as i32) <= 0 {
            return;
        }
        if let Some(next) = self.next_seq {
            let end = if (seq.wrapping_sub(next) as i32) > 0 {
                next
            } else {
                seq
            };
            let passed = end.wrapping_sub(high.wrapping_add(1)) as i32;
            if passed > 0 {
                self.stats.lost += passed as u64;
            }
        }
        self.highest_seq = Some(seq);
    }

    /// Records the lag of an arrival. The statistics use whole frames (a frame is on
    /// time or not); the drift loop adds the time since the last pop as a fraction of
    /// a frame, without which a clean link would show no drift until a whole frame
    /// slipped.
    fn arrive(&mut self, seq: u32, t_us: Option<u64>) {
        let x = self.pops.wrapping_sub(seq).wrapping_sub(self.lag_origin) as i32;
        self.last_lag = x;
        self.trim_max_lag = self.trim_max_lag.max(x);
        self.lags.record(x);
        let frac = match (t_us, self.phase_time) {
            (Some(t), Some(p)) => {
                self.phase_offset + t.saturating_sub(p) as f64 * FRAMES_PER_SECOND as f64 / 1e6
            }
            _ => 0.0,
        };
        self.drift.on_arrival(f64::from(x) + frac);
    }

    fn store(&mut self, seq: u32, samples: &[f32]) {
        let cap = self.slots.len();
        let slot = &mut self.slots[seq as usize % cap];
        slot.seq = seq;
        slot.filled = true;
        slot.data.copy_from_slice(samples);
    }

    fn needs(&self, seq: u32) -> bool {
        let Some(next) = self.next_seq else {
            return false;
        };
        let offset = seq.wrapping_sub(next) as i32;
        if offset < 0 || offset as usize >= self.slots.len() {
            return false;
        }
        let slot = &self.slots[seq as usize % self.slots.len()];
        !(slot.filled && slot.seq == seq)
    }

    fn recover(&mut self, seq: u32, samples: &[f32]) -> bool {
        if !self.needs(seq) {
            return false;
        }
        self.stats.recovered += 1;
        if self
            .highest_seq
            .is_none_or(|h| (seq.wrapping_sub(h) as i32) > 0)
        {
            self.highest_seq = Some(seq);
        }
        self.store(seq, samples);
        true
    }

    fn pop_frame(&mut self, out: &mut [f32]) -> PopOutcome {
        let outcome = self.produce(out);
        let played = outcome == PopOutcome::Played;
        // `produce` clears `continuous` when it skipped frames before this one.
        self.declick.process(out, !(played && self.continuous));
        self.continuous = played;
        if played {
            self.last_frame.copy_from_slice(out);
            self.conceal_gain = 1.0;
            self.conceal_reverse = true;
        }
        self.last_outcome = outcome;
        outcome
    }

    fn produce(&mut self, out: &mut [f32]) -> PopOutcome {
        let pop_index = self.pops;
        self.pops = self.pops.wrapping_add(1);
        self.lags.tick();
        self.update_target();

        let Some(mut next) = self.next_seq else {
            out.fill(0.0);
            return PopOutcome::Silent;
        };
        if !self.primed {
            if self.depth() >= self.target_depth {
                self.primed = true;
                self.reset_trim();
            } else {
                self.conceal(out);
                return PopOutcome::Silent;
            }
        }

        // Alignment of this pop vs the one the target asks for. Latency is only ever
        // removed down to what the recent arrivals needed: the newest one for an
        // immediate drop, every arrival of the window for a trim.
        let k = pop_index.wrapping_sub(next).wrapping_sub(self.lag_origin) as i32;
        let mut hold = false;
        if let Some(floor) = self.lags.floor() {
            let mut excess = k - (floor + self.target_depth as i32 - 1);
            if excess > OVERRUN_SLACK.max(self.target_depth as i32) {
                let n = excess.min(k - self.last_lag);
                if n > 0 {
                    self.skip(&mut next, n as u32);
                    excess -= n;
                }
            }
            self.trim_min_excess = self.trim_min_excess.min(excess);
            self.trim_frames += 1;
            if self.trim_frames >= TRIM_FRAMES {
                let k = pop_index.wrapping_sub(next).wrapping_sub(self.lag_origin) as i32;
                if self.trim_min_excess >= 1 && self.trim_max_lag < k {
                    self.skip(&mut next, 1);
                    self.stats.trims += 1;
                }
                self.reset_trim();
            }
            hold = excess < 0;
        }

        let depth = self.depth();
        let cap = self.slots.len();
        let slot = &mut self.slots[next as usize % cap];
        if slot.filled && slot.seq == next {
            out.copy_from_slice(&slot.data);
            slot.filled = false;
            self.next_seq = Some(next.wrapping_add(1));
            return PopOutcome::Played;
        }
        if depth == 0 {
            self.stats.underruns += 1;
        }
        self.conceal(out);
        if !hold {
            // Keep the schedule: a late frame is dropped when it comes.
            if depth > 0 {
                self.stats.lost += 1;
            }
            self.next_seq = Some(next.wrapping_add(1));
        }
        PopOutcome::Concealed
    }

    fn update_target(&mut self) {
        let Some((lo, hi)) = self.adaptive else {
            return;
        };
        if !self.lags.dirty {
            return;
        }
        self.lags.dirty = false;
        let Some(mut t) = self.lags.required_depth() else {
            return;
        };
        if self.lags.arrivals < WARMUP_ARRIVALS {
            t = t.max(self.warmup_target);
        }
        let t = t.clamp(lo, hi).clamp(1, self.slots.len() as u32 / 2);
        if t != self.target_depth {
            self.target_depth = t;
            self.stats.adaptations += 1;
        }
    }

    /// Moves playout `n` frames ahead (latency down by `n` frames).
    fn skip(&mut self, next: &mut u32, n: u32) {
        for i in 0..n.min(self.slots.len() as u32) {
            self.clear_slot(next.wrapping_add(i));
        }
        *next = next.wrapping_add(n);
        self.next_seq = Some(*next);
        self.stats.dropped += n as u64;
        self.continuous = false;
    }

    fn reset_trim(&mut self) {
        (self.trim_frames, self.trim_min_excess, self.trim_max_lag) = (0, i32::MAX, i32::MIN);
    }

    /// Replays the last output frame, alternately reversed and forward so it joins
    /// the previous output without a jump, fading out smoothly.
    fn conceal(&mut self, out: &mut [f32]) {
        let ch = self.channels;
        let n = self.frame_size / ch;
        let reverse = self.conceal_reverse;
        self.conceal_reverse = !reverse;
        let mut g = self.conceal_gain;
        for i in 0..n {
            g *= self.conceal_decay;
            let src = if reverse { n - 1 - i } else { i };
            for c in 0..ch {
                out[i * ch + c] = self.last_frame[src * ch + c] * g;
            }
        }
        // Flush to zero: denormals are very slow on the real-time thread.
        self.conceal_gain = if g < 1e-6 { 0.0 } else { g };
    }

    fn clear_slot(&mut self, seq: u32) {
        let cap = self.slots.len();
        let slot = &mut self.slots[seq as usize % cap];
        if slot.seq == seq {
            slot.filled = false;
        }
    }

    /// Starts playout again at `seq`: empty buffer, priming, fresh statistics.
    fn restart(&mut self, seq: u32) {
        for s in &mut self.slots {
            s.filled = false;
        }
        self.next_seq = Some(seq);
        self.highest_seq = Some(seq);
        self.primed = false;
        self.continuous = false;
        self.late_run = 0;
        // The first frame gets lag 0.
        self.lag_origin = self.pops.wrapping_sub(seq);
        self.lags = LagStats::new();
        self.drift.relock();
        self.warmup_target = self.target_depth;
        self.reset_trim();
    }
}

pub struct JitterBuffer {
    p: Playout,
    resampler: DriftResampler,
    drift_on: bool,
}

impl JitterBuffer {
    /// `frame_size` counts interleaved samples of `channels` channels; `capacity`
    /// bounds the reorder window (in frames); `target_depth` is the
    /// latency/robustness trade-off (each frame = 1.33 ms at 64 samples / 48 kHz).
    /// Clock drift compensation is on.
    pub fn new(frame_size: usize, channels: usize, capacity: usize, target_depth: u32) -> Self {
        assert!(capacity >= 4, "capacity too small");
        assert!(
            channels > 0 && frame_size.is_multiple_of(channels) && frame_size >= channels,
            "frame size must hold whole multi-channel samples"
        );
        let per_channel = frame_size / channels;
        let slots = (0..capacity)
            .map(|_| Slot {
                seq: 0,
                filled: false,
                data: vec![0.0; frame_size],
            })
            .collect();
        let mut p = Playout {
            frame_size,
            channels,
            slots,
            target_depth: 1,
            warmup_target: 1,
            next_seq: None,
            highest_seq: None,
            primed: false,
            pops: 0,
            lag_origin: 0,
            lags: LagStats::new(),
            late_run: 0,
            last_lag: 0,
            trim_max_lag: i32::MIN,
            phase_time: None,
            phase_offset: 0.0,
            drift: DriftControl::default(),
            last_frame: vec![0.0; frame_size],
            conceal_gain: 0.0,
            conceal_decay: 0.5f32.powf(1.0 / CONCEAL_HALF_LIFE),
            conceal_reverse: true,
            continuous: false,
            declick: Declicker::new(channels, Declicker::DEFAULT_FADE.min(per_channel)),
            stats: JitterStats::default(),
            adaptive: None,
            trim_min_excess: i32::MAX,
            trim_frames: 0,
            last_outcome: PopOutcome::Silent,
        };
        p.set_target_depth(target_depth);
        Self {
            p,
            resampler: DriftResampler::new(frame_size, channels),
            drift_on: true,
        }
    }

    /// Clock drift compensation on/off (on by default). Off, frames come out
    /// bit-exact and undelayed (tests, measurements).
    pub fn set_drift_compensation(&mut self, on: bool) {
        self.drift_on = on;
    }

    /// Current drift correction in ppm: how much faster (+) or slower (-) than the
    /// consumer the sender's clock runs, as compensated.
    pub fn drift_ppm(&self) -> f64 {
        if self.drift_on {
            self.p.drift.correction * 1e6
        } else {
            0.0
        }
    }

    /// Changes the target depth (frames). In adaptive mode it is only the starting
    /// point (and the floor during the warm-up of the statistics).
    pub fn set_target_depth(&mut self, target: u32) {
        self.p.set_target_depth(target);
    }

    /// Enables adaptive mode between `min` and `max` frames (`None` = fixed target).
    /// The current target is brought into the range.
    pub fn set_adaptive(&mut self, range: Option<(u32, u32)>) {
        self.p.adaptive = range.map(|(lo, hi)| (lo.max(1), hi.max(lo.max(1))));
        if let Some((lo, hi)) = self.p.adaptive {
            self.p.set_target_depth(self.p.target_depth.clamp(lo, hi));
        }
    }

    pub fn adaptive(&self) -> Option<(u32, u32)> {
        self.p.adaptive
    }

    pub fn target_depth(&self) -> u32 {
        self.p.target_depth
    }

    pub fn stats(&self) -> JitterStats {
        self.p.stats
    }

    /// Number of frames between the playout cursor and the newest received frame.
    pub fn depth(&self) -> u32 {
        self.p.depth()
    }

    /// Stores a received frame. `samples.len()` must equal the frame size.
    pub fn push(&mut self, seq: u32, samples: &[f32]) {
        debug_assert_eq!(samples.len(), self.p.frame_size);
        self.p.push(seq, samples, None);
    }

    /// [`push`] with the arrival time (µs, same clock as [`pop_at`]): gives the drift
    /// compensation sub-frame resolution. Use it whenever a clock is at hand.
    ///
    /// [`push`]: Self::push
    /// [`pop_at`]: Self::pop_at
    pub fn push_at(&mut self, seq: u32, samples: &[f32], now_us: u64) {
        debug_assert_eq!(samples.len(), self.p.frame_size);
        self.p.push(seq, samples, Some(now_us));
    }

    /// True if frame `seq` is still to be played and missing: only then is a redundant
    /// copy worth decoding (copies of frames already played are useless).
    pub fn needs(&self, seq: u32) -> bool {
        self.p.needs(seq)
    }

    /// Stores a frame rebuilt from a redundant copy if it is still [`needed`]
    /// (counted in `recovered`, not `received`). Returns whether it was used.
    ///
    /// [`needed`]: Self::needs
    pub fn recover(&mut self, seq: u32, samples: &[f32]) -> bool {
        debug_assert_eq!(samples.len(), self.p.frame_size);
        self.p.recover(seq, samples)
    }

    /// Produces the next frame into `out` (length = frame size). With drift
    /// compensation, it may take slightly more or fewer than one buffered frame; the
    /// outcome is then the worst of the frames it used.
    pub fn pop(&mut self, out: &mut [f32]) -> PopOutcome {
        self.pop_inner(out, None)
    }

    /// [`pop`] at time `now_us` (see [`push_at`]).
    ///
    /// [`pop`]: Self::pop
    /// [`push_at`]: Self::push_at
    pub fn pop_at(&mut self, out: &mut [f32], now_us: u64) -> PopOutcome {
        self.pop_inner(out, Some(now_us))
    }

    fn pop_inner(&mut self, out: &mut [f32], now_us: Option<u64>) -> PopOutcome {
        debug_assert_eq!(out.len(), self.p.frame_size);
        self.p.phase_time = now_us;
        if !self.drift_on {
            self.p.phase_offset = 0.0;
            return self.p.pop_frame(out);
        }
        let step = 1.0 + self.p.drift.update();
        let p = &mut self.p;
        let mut worst: Option<PopOutcome> = None;
        self.resampler.process(out, step, |frame| {
            let o = p.pop_frame(frame);
            worst = Some(worst.map_or(o, |w| if o.rank() > w.rank() { o } else { w }));
        });
        // `pops` counts whole frames pulled; the last one is partly consumed.
        self.p.phase_offset = self.resampler.input_phase() - 1.0;
        worst.unwrap_or(self.p.last_outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::FRAME_SIZE;

    const N: usize = FRAME_SIZE;

    fn frame(v: f32) -> [f32; N] {
        [v; N]
    }

    /// Fixed target, no drift resampling: frames come out bit-exact.
    fn jb(target: u32) -> JitterBuffer {
        let mut b = JitterBuffer::new(N, 1, 64, target);
        b.set_drift_compensation(false);
        b
    }

    /// Value after the declick ramp (frames following a discontinuity are smoothed).
    fn settled(out: &[f32; N]) -> f32 {
        out[N - 1]
    }

    #[test]
    fn waits_for_target_depth_before_playing() {
        let mut b = jb(2);
        let mut out = [0.0; N];
        b.push(10, &frame(1.0));
        assert_eq!(b.pop(&mut out), PopOutcome::Silent);
        b.push(11, &frame(2.0));
        assert_eq!(b.pop(&mut out), PopOutcome::Played);
        assert_eq!(settled(&out), 1.0);
        assert_eq!(b.pop(&mut out), PopOutcome::Played);
        assert_eq!(out, frame(2.0));
    }

    #[test]
    fn reorders_packets() {
        let mut b = jb(3);
        let mut out = [0.0; N];
        b.push(0, &frame(0.0));
        b.push(2, &frame(2.0));
        b.push(1, &frame(1.0));
        for expected in [0.0, 1.0, 2.0] {
            assert_eq!(b.pop(&mut out), PopOutcome::Played);
            assert_eq!(out, frame(expected));
        }
    }

    #[test]
    fn conceals_lost_frame_and_counts_late_arrival() {
        let mut b = jb(3);
        let mut out = [0.0; N];
        b.push(0, &frame(1.0));
        b.push(1, &frame(1.0));
        b.push(3, &frame(3.0)); // seq 2 lost
        assert_eq!(b.pop(&mut out), PopOutcome::Played); // ramps up from silence
        assert_eq!(b.pop(&mut out), PopOutcome::Played);
        assert_eq!(b.pop(&mut out), PopOutcome::Concealed);
        assert!(
            out[0] > 0.99 && (settled(&out) - 0.71).abs() < 0.01,
            "smooth decay: {}",
            settled(&out)
        );
        assert_eq!(b.pop(&mut out), PopOutcome::Played);
        assert_eq!(settled(&out), 3.0);
        b.push(2, &frame(2.0)); // arrives too late
        let s = b.stats();
        assert_eq!((s.lost, s.late), (1, 1));
    }

    #[test]
    fn loss_and_resumption_do_not_click() {
        // 440 Hz sine; seq 3 and 4 lost, then the stream resumes out of phase.
        let sine = |seq: u32| -> [f32; N] {
            std::array::from_fn(|i| {
                let t = (seq as usize * N + i) as f32 / 48_000.0;
                0.5 * (std::f32::consts::TAU * 440.0 * t).sin()
            })
        };
        // Largest step of a clean 0.5-amplitude 440 Hz sine at 48 kHz ~= 0.029.
        let max_step = 0.06;
        let mut b = jb(1);
        let mut out = [0.0; N];
        let mut prev = 0.0f32;
        for seq in 0..20u32 {
            if seq != 3 && seq != 4 {
                b.push(seq, &sine(seq + 7));
            }
            b.pop(&mut out);
            for &s in &out {
                assert!(
                    (s - prev).abs() < max_step,
                    "click at seq {seq}: {prev} -> {s}"
                );
                prev = s;
            }
        }
        // Missing at the head of the stream: underruns, then counted lost when the
        // next frame shows they never came.
        let s = b.stats();
        assert_eq!((s.underruns, s.lost), (2, 2));
    }

    #[test]
    fn redundant_copy_fills_only_missing_future_frames() {
        let mut b = jb(2);
        let mut out = [0.0; N];
        b.push(0, &frame(0.0));
        b.push(2, &frame(2.0)); // seq 1 lost on the way
        assert!(b.needs(1) && !b.needs(2), "only the hole is wanted");
        assert!(b.recover(1, &frame(1.0)));
        assert!(!b.recover(1, &frame(9.0)), "a second copy is ignored");
        for expected in [0.0, 1.0, 2.0] {
            assert_eq!(b.pop(&mut out), PopOutcome::Played);
            assert_eq!(settled(&out), expected);
        }
        assert!(!b.needs(1), "already played");
        let s = b.stats();
        assert_eq!((s.received, s.recovered, s.lost), (2, 1, 0));
        assert_eq!(s.loss_events(), 1);
    }

    #[test]
    fn underruns_alone_do_not_count_as_loss() {
        let mut b = jb(1);
        let mut out = [0.0; N];
        b.push(0, &frame(1.0));
        b.pop(&mut out);
        assert_eq!(b.pop(&mut out), PopOutcome::Concealed);
        assert_eq!(b.stats().underruns, 1);
        assert_eq!(
            b.stats().loss_events(),
            0,
            "a dry buffer is jitter, not loss"
        );
    }

    #[test]
    fn an_isolated_late_frame_costs_one_frame_not_latency() {
        // Steady stream, one frame each pop. Frame 100 comes 2 frames late.
        let mut b = jb(2);
        let mut out = [0.0; N];
        b.push(0, &frame(0.0));
        for seq in 1..200u32 {
            if seq != 100 {
                b.push(seq, &frame(seq as f32));
            }
            if seq == 102 {
                b.push(100, &frame(100.0));
            }
            b.pop(&mut out);
        }
        let s = b.stats();
        assert_eq!((s.lost, s.late, s.underruns, s.realigns), (1, 1, 0, 0));
        // Still one frame behind the newest: the depth did not grow.
        assert_eq!(b.depth(), 1);
        assert_eq!(settled(&out), 198.0);
    }

    #[test]
    fn a_one_frame_slip_is_caught_up_without_dropout() {
        // The consumer clock is faster: from frame 50 on, every frame arrives just
        // after its turn.
        let mut b = jb(1);
        let mut out = [0.0; N];
        let mut concealed = 0;
        for seq in 0..50u32 {
            b.push(seq, &frame(seq as f32));
            b.pop(&mut out);
        }
        b.pop(&mut out); // the extra pop of the faster clock
        for seq in 50..150u32 {
            b.push(seq, &frame(seq as f32));
            if b.pop(&mut out) != PopOutcome::Played {
                concealed += 1;
            }
        }
        let s = b.stats();
        assert_eq!(s.realigns, 0);
        assert!(concealed <= 2, "{concealed} frames concealed");
        assert_eq!(settled(&out), 149.0, "steady again");
    }

    #[test]
    fn a_stream_late_for_good_is_realigned() {
        let mut b = jb(2);
        let mut out = [0.0; N];
        b.push(0, &frame(0.0));
        b.push(1, &frame(1.0));
        // The path gets 20 frames longer: nothing for 20 pops, then late frames.
        let mut seq = 2u32;
        for _ in 0..20 {
            b.pop(&mut out);
        }
        let mut played_after = 0;
        for _ in 0..200 {
            b.push(seq, &frame(seq as f32));
            seq += 1;
            if b.pop(&mut out) == PopOutcome::Played {
                played_after += 1;
            }
        }
        let s = b.stats();
        assert_eq!(s.realigns, 1);
        assert!(s.late < REALIGN_LATE as u64 + 1, "{}", s.late);
        assert!(played_after > 150, "{played_after}");
    }

    #[test]
    fn overrun_drops_back_to_target() {
        let mut b = jb(2);
        let mut out = [0.0; N];
        for seq in 0..10 {
            b.push(seq, &frame(seq as f32));
        }
        assert_eq!(b.pop(&mut out), PopOutcome::Played);
        // Dropped down to 2 buffered frames (8, 9) before playing 8.
        assert_eq!(settled(&out), 8.0);
        assert_eq!(b.stats().dropped, 8);
    }

    #[test]
    fn handles_sequence_wraparound_and_resync() {
        let mut b = jb(1);
        let mut out = [0.0; N];
        b.push(u32::MAX, &frame(1.0));
        b.push(0, &frame(2.0));
        assert_eq!(b.pop(&mut out), PopOutcome::Played);
        assert_eq!(b.pop(&mut out), PopOutcome::Played);
        assert_eq!(out, frame(2.0));
        b.push(1_000, &frame(9.0)); // far ahead -> resync
        assert_eq!(b.stats().resyncs, 1);
        assert_eq!(b.pop(&mut out), PopOutcome::Played);
        assert_eq!(settled(&out), 9.0);
    }

    /// Network + clocks of a simulated session.
    #[derive(Clone, Copy)]
    struct Link {
        /// Consumer clock vs sender clock (ppm, + = consumer slower).
        drift_ppm: f64,
        /// Mean of the exponential one-way jitter (ms).
        jitter_ms: f64,
        /// A stall of `spike_ms` every `spike_every_s` seconds on average (0 = none).
        spike_every_s: f64,
        spike_ms: f64,
        /// The sender delivers its frames in blocks of this many (sound card bursts).
        burst: u32,
    }

    const WIRED: Link = Link {
        drift_ppm: 0.0,
        jitter_ms: 0.3,
        spike_every_s: 0.0,
        spike_ms: 0.0,
        burst: 1,
    };

    #[derive(Debug)]
    struct Outcome {
        /// Average time a frame waits in the buffer (ms).
        wait_ms: f64,
        /// Audible events: runs of concealed frames.
        glitches: u64,
        target: u32,
        drift_ppm: f64,
    }

    /// Plays `seconds` of a FIFO network link into an adaptive buffer (minimum 1
    /// frame). Statistics are taken over the last `measure_s` seconds.
    fn simulate(link: Link, seconds: f64, measure_s: f64) -> Outcome {
        let frame_ms = 1000.0 / FRAMES_PER_SECOND as f64;
        let pop_ms = frame_ms * (1.0 + link.drift_ppm * 1e-6);
        let mut b = JitterBuffer::new(N, 1, 128, 2);
        b.set_adaptive(Some((1, 24)));
        let mut out = [0.0f32; N];
        let mut rng: u64 = 0x2545_f491_4f6c_dd1d;
        let mut rand = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 11) as f64 / (1u64 << 53) as f64
        };
        let end = seconds * 1000.0;
        let measure_from = end - measure_s * 1000.0;
        let (mut seq, mut pops) = (0u32, 0u64);
        let mut last_arrival = 0.0f64;
        let mut queue = std::collections::VecDeque::new();
        let (mut wait_sum, mut n) = (0.0, 0u64);
        let (mut glitches, mut playing) = (0u64, true);
        loop {
            let t_send = (seq / link.burst + 1) as f64 * link.burst as f64 * frame_ms;
            let t_pop = pops as f64 * pop_ms + 0.4;
            if t_send.min(t_pop) > end {
                break;
            }
            if t_send <= t_pop {
                let mut d = -link.jitter_ms * (1.0 - rand()).ln();
                if link.spike_every_s > 0.0 && rand() < frame_ms / (link.spike_every_s * 1000.0) {
                    d += link.spike_ms;
                }
                let a = (t_send + 5.0 + d).max(last_arrival);
                last_arrival = a;
                queue.push_back((a, seq));
                seq += 1;
            } else {
                while queue.front().is_some_and(|&(a, _)| a <= t_pop) {
                    let (a, s) = queue.pop_front().unwrap();
                    b.push_at(s, &frame(0.25), (a * 1000.0) as u64);
                }
                let measuring = t_pop >= measure_from;
                if measuring {
                    wait_sum += (b.depth() as f64 - 0.5).max(0.0) * frame_ms;
                    n += 1;
                }
                let played = b.pop_at(&mut out, (t_pop * 1000.0) as u64) == PopOutcome::Played;
                if measuring && playing && !played {
                    glitches += 1;
                }
                playing = played;
                pops += 1;
            }
        }
        Outcome {
            wait_ms: wait_sum / n as f64,
            glitches,
            target: b.target_depth(),
            drift_ppm: b.drift_ppm(),
        }
    }

    #[test]
    fn wired_link_with_drift_and_rare_spikes_stays_shallow() {
        // The case that used to ratchet the client buffer to 6-7 frames (15 ms).
        let link = Link {
            drift_ppm: -50.0,
            spike_every_s: 45.0,
            spike_ms: 12.0,
            ..WIRED
        };
        let o = simulate(link, 300.0, 240.0);
        assert!(o.wait_ms < 4.0, "{o:?}");
        assert!(o.target <= 4, "{o:?}");
        // Spikes concealed (~1 per 45 s) rather than buffered, plus the tolerated
        // jitter tail: about one glitch per 15 s.
        assert!(o.glitches <= 24, "{o:?}");
        assert!((o.drift_ppm + 50.0).abs() < 15.0, "drift measured: {o:?}");
    }

    #[test]
    fn drift_is_compensated_without_extra_glitches() {
        for drift_ppm in [-100.0, 100.0] {
            let o = simulate(Link { drift_ppm, ..WIRED }, 240.0, 150.0);
            // Only the tolerated jitter tail (<= ~1 per 15 s), no drift slips.
            assert!(o.glitches <= 10, "{drift_ppm} ppm: {o:?}");
            assert!((o.drift_ppm - drift_ppm).abs() < 10.0, "{o:?}");
            assert!(o.wait_ms < 4.0, "{o:?}");
        }
    }

    #[test]
    fn bursty_sender_gets_the_depth_it_needs_at_once() {
        // WASAPI-like: 7 frames every 9.3 ms. The buffer must cover the bursts.
        let o = simulate(Link { burst: 7, ..WIRED }, 60.0, 50.0);
        assert!(o.target >= 7 && o.target <= 10, "{o:?}");
        assert!(o.glitches <= 4, "{o:?}");
    }

    #[test]
    fn frequent_spikes_raise_the_depth_and_it_comes_back_down() {
        let spiky = Link {
            spike_every_s: 2.0,
            spike_ms: 8.0,
            ..WIRED
        };
        let o = simulate(spiky, 60.0, 30.0);
        assert!(o.target >= 6, "covers the 8 ms spikes: {o:?}");
        assert!(o.glitches <= 20, "{o:?}");

        // Then the link calms down: back to a shallow buffer within ~30 s.
        let mut b = JitterBuffer::new(N, 1, 128, 2);
        b.set_drift_compensation(false);
        b.set_adaptive(Some((1, 24)));
        let mut out = [0.0f32; N];
        let spike_every = 2 * FRAMES_PER_SECOND;
        let stall = frames_for_ms(8) as u32;
        let mut held = Vec::new();
        for seq in 0..60 * FRAMES_PER_SECOND {
            // Spiky for the first 20 s: every 2 s, `stall` frames arrive together late.
            if seq < 20 * FRAMES_PER_SECOND && seq % spike_every < stall {
                held.push(seq);
            } else {
                for s in held.drain(..) {
                    b.push(s, &frame(0.1));
                }
                b.push(seq, &frame(0.1));
            }
            b.pop(&mut out);
            if seq == 20 * FRAMES_PER_SECOND {
                assert!(b.target_depth() >= stall, "{}", b.target_depth());
            }
        }
        assert!(b.target_depth() <= 2, "{}", b.target_depth());
        assert!(b.depth() <= 3, "latency trimmed back: {}", b.depth());
    }
}
