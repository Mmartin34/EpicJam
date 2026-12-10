//! Sequence-indexed jitter buffer.
//!
//! Absorbs network jitter by holding a small number of frames (`target_depth`)
//! before playing them out at the consumer's pace.
//!
//! Behaviour:
//! - **Priming**: playback starts once `target_depth` frames are buffered.
//! - **Reordering**: packets are stored by sequence number, so out-of-order
//!   arrivals within the window are played in the right order.
//! - **Loss**: a missing frame is concealed by replaying the last output frame
//!   alternately time-reversed and forward ("ping-pong", so every junction is
//!   continuous) with a smooth per-sample decay (-6 dB per frame), then playout
//!   moves on.
//! - **Declicking**: whenever the output does not continue the previous frame
//!   (after concealment, dropped/trimmed frames, resync), the jump is smoothed by a
//!   [`Declicker`] ramp. Without it each loss is heard as a "poc".
//! - **Late packets** (sequence already played) are dropped: late audio is useless.
//! - **Redundant copies** (ADPCM link mode, see `crate::link`): [`JitterBuffer::recover`]
//!   fills a missing frame from a later packet if it is still before its playout time.
//! - **Underrun** (buffer empty): output concealment and re-prime. This naturally
//!   adds latency when the producer is slightly slower than the consumer.
//! - **Overrun** (too many frames, e.g. after a network burst or because the
//!   producer clock is slightly faster): frames are discarded down to the target,
//!   bounding latency.
//!
//! The last two points form a simple clock-drift compensation between two
//! unsynchronised sound cards (typically ±100 ppm ≈ one 2.67 ms frame every
//! ~30 s). A future improvement is an adaptive resampler, which corrects drift
//! without audible frame skips.
//!
//! **Adaptive mode** (optional): each underrun raises the target by one frame (up to a
//! maximum). After [`RELAX_FRAMES`] frames without underrun it lowers it by one (down
//! to the minimum), but only if the buffer always held at least one spare frame during
//! that window: shrinking is then safe, so a link that really needs its depth is not
//! "tested" with a dropout every 30 s. Latency follows the real conditions instead of
//! a worst-case guess.
//!
//! **Latency trimming** (always on): after a burst (late packets arriving together)
//! the queue would otherwise stay deeper than the target forever, since sender and
//! receiver run at the same rate. If the depth stayed above the target for a whole
//! [`TRIM_FRAMES`] window, the oldest frame is dropped: one 2.7 ms skip, then the
//! latency is back to the target.
//!
//! All buffers are allocated up front: `push` and `pop` never allocate.

use crate::dsp::Declicker;

/// Frames without underrun before an adaptive buffer shrinks by one (~30 s).
pub const RELAX_FRAMES: u64 = 11_250;
/// Window for latency trimming (~1 s).
pub const TRIM_FRAMES: u32 = 375;

/// Counters exposed for monitoring.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct JitterStats {
    pub received: u64,
    /// Frames that arrived after their playout time.
    pub late: u64,
    /// Frames concealed because they never arrived in time.
    pub lost: u64,
    /// Times the buffer ran completely dry.
    pub underruns: u64,
    /// Frames discarded to bring latency back to target.
    pub dropped: u64,
    /// Times the buffer was reset because a packet was far outside the window.
    pub resyncs: u64,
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
    /// Nothing received yet: silence.
    Silent,
}

struct Slot {
    seq: u32,
    filled: bool,
    data: Vec<f32>,
}

pub struct JitterBuffer {
    frame_size: usize,
    channels: usize,
    slots: Vec<Slot>,
    target_depth: u32,
    max_depth: u32,
    /// Sequence number of the next frame to play.
    next_seq: Option<u32>,
    /// Highest sequence number received so far.
    highest_seq: Option<u32>,
    primed: bool,
    /// Last output frame: source of the concealment.
    last_frame: Vec<f32>,
    conceal_gain: f32,
    /// Per-sample concealment decay (-6 dB over one frame).
    conceal_decay: f32,
    /// Next concealed frame is played time-reversed.
    conceal_reverse: bool,
    /// The next stored frame directly continues the last output.
    continuous: bool,
    declick: Declicker,
    stats: JitterStats,
    /// `(min, max)` target in adaptive mode.
    adaptive: Option<(u32, u32)>,
    clean_frames: u64,
    /// Lowest depth seen before a pop in the current relax window.
    min_depth: u32,
    /// Lowest depth seen before a pop in the current trim window, and its length.
    trim_min_depth: u32,
    trim_frames: u32,
}

impl JitterBuffer {
    /// `frame_size` counts interleaved samples of `channels` channels; `capacity`
    /// bounds the reorder window (in frames); `target_depth` is the
    /// latency/robustness trade-off (each frame = 2.67 ms at 128 samples / 48 kHz).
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
        let mut jb = Self {
            frame_size,
            channels,
            slots,
            target_depth: 1,
            max_depth: 1,
            next_seq: None,
            highest_seq: None,
            primed: false,
            last_frame: vec![0.0; frame_size],
            conceal_gain: 0.0,
            conceal_decay: 0.5f32.powf(1.0 / per_channel as f32),
            conceal_reverse: true,
            continuous: false,
            declick: Declicker::new(channels, Declicker::DEFAULT_FADE.min(per_channel)),
            stats: JitterStats::default(),
            adaptive: None,
            clean_frames: 0,
            min_depth: u32::MAX,
            trim_min_depth: u32::MAX,
            trim_frames: 0,
        };
        jb.set_target_depth(target_depth);
        jb
    }

    /// Changes the target depth. Overrun threshold is derived with some hysteresis
    /// so that small jitter does not cause constant frame drops.
    pub fn set_target_depth(&mut self, target: u32) {
        let cap = self.slots.len() as u32;
        self.target_depth = target.clamp(1, cap / 2);
        let slack = self.target_depth.max(2);
        self.max_depth = (self.target_depth + slack).min(cap - 1);
    }

    /// Enables adaptive mode between `min` and `max` frames (`None` = fixed target).
    /// The current target is brought into the range.
    pub fn set_adaptive(&mut self, range: Option<(u32, u32)>) {
        self.adaptive = range.map(|(lo, hi)| (lo.max(1), hi.max(lo.max(1))));
        if let Some((lo, hi)) = self.adaptive {
            self.set_target_depth(self.target_depth.clamp(lo, hi));
        }
        self.clean_frames = 0;
        self.min_depth = u32::MAX;
    }

    pub fn adaptive(&self) -> Option<(u32, u32)> {
        self.adaptive
    }

    pub fn target_depth(&self) -> u32 {
        self.target_depth
    }

    pub fn stats(&self) -> JitterStats {
        self.stats
    }

    /// Number of frames between the playout cursor and the newest received frame.
    pub fn depth(&self) -> u32 {
        match (self.next_seq, self.highest_seq) {
            (Some(next), Some(high)) => {
                let d = high.wrapping_sub(next) as i32 + 1;
                d.max(0) as u32
            }
            _ => 0,
        }
    }

    /// Stores a received frame. `samples.len()` must equal the frame size.
    pub fn push(&mut self, seq: u32, samples: &[f32]) {
        debug_assert_eq!(samples.len(), self.frame_size);
        self.stats.received += 1;
        let cap = self.slots.len();

        match self.next_seq {
            None => self.reset_to(seq),
            Some(next) => {
                let offset = seq.wrapping_sub(next) as i32;
                if offset < 0 {
                    self.stats.late += 1;
                    return;
                }
                if offset as usize >= cap {
                    // Far outside the window (sender restarted, long outage...): start over.
                    self.stats.resyncs += 1;
                    self.reset_to(seq);
                }
            }
        }

        if self
            .highest_seq
            .is_none_or(|h| (seq.wrapping_sub(h) as i32) > 0)
        {
            self.highest_seq = Some(seq);
        }

        let slot = &mut self.slots[seq as usize % cap];
        slot.seq = seq;
        slot.filled = true;
        slot.data.copy_from_slice(samples);
    }

    /// True if frame `seq` is still to be played and missing: only then is a redundant
    /// copy worth decoding (copies of frames already played are useless).
    pub fn needs(&self, seq: u32) -> bool {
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

    /// Stores a frame rebuilt from a redundant copy if it is still [`needed`]
    /// (counted in `recovered`, not `received`). Returns whether it was used.
    ///
    /// [`needed`]: Self::needs
    pub fn recover(&mut self, seq: u32, samples: &[f32]) -> bool {
        debug_assert_eq!(samples.len(), self.frame_size);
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
        let cap = self.slots.len();
        let slot = &mut self.slots[seq as usize % cap];
        slot.seq = seq;
        slot.filled = true;
        slot.data.copy_from_slice(samples);
        true
    }

    /// Produces the next frame into `out` (length = frame size).
    pub fn pop(&mut self, out: &mut [f32]) -> PopOutcome {
        debug_assert_eq!(out.len(), self.frame_size);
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
        outcome
    }

    fn produce(&mut self, out: &mut [f32]) -> PopOutcome {
        let Some(mut next) = self.next_seq else {
            out.fill(0.0);
            return PopOutcome::Silent;
        };

        if !self.primed {
            if self.depth() >= self.target_depth {
                self.primed = true;
            } else {
                self.conceal(out);
                return PopOutcome::Silent;
            }
        }

        // Overrun: discard the oldest frames to get back to target latency.
        if self.depth() > self.max_depth {
            while self.depth() > self.target_depth {
                self.clear_slot(next);
                next = next.wrapping_add(1);
                self.next_seq = Some(next);
                self.stats.dropped += 1;
            }
            self.continuous = false;
        }

        if self.depth() == 0 {
            // Nothing to play: conceal and wait until we are primed again.
            self.primed = false;
            self.stats.underruns += 1;
            self.clean_frames = 0;
            self.min_depth = u32::MAX;
            (self.trim_frames, self.trim_min_depth) = (0, u32::MAX);
            if let Some((_, hi)) = self.adaptive {
                if self.target_depth < hi {
                    self.set_target_depth(self.target_depth + 1);
                    self.stats.adaptations += 1;
                }
            }
            self.conceal(out);
            return PopOutcome::Concealed;
        }
        // Latency trimming: depth above target for a whole window -> skip one frame.
        self.trim_min_depth = self.trim_min_depth.min(self.depth());
        self.trim_frames += 1;
        if self.trim_frames >= TRIM_FRAMES {
            if self.trim_min_depth > self.target_depth {
                self.clear_slot(next);
                next = next.wrapping_add(1);
                self.next_seq = Some(next);
                self.stats.dropped += 1;
                self.stats.trims += 1;
                self.continuous = false;
            }
            (self.trim_frames, self.trim_min_depth) = (0, u32::MAX);
        }
        if let Some((lo, _)) = self.adaptive {
            self.clean_frames += 1;
            self.min_depth = self.min_depth.min(self.depth());
            if self.clean_frames >= RELAX_FRAMES {
                // Depth >= 2 before every pop = at least one spare frame all along.
                if self.target_depth > lo && self.min_depth >= 2 {
                    self.set_target_depth(self.target_depth - 1);
                    self.stats.adaptations += 1;
                }
                self.clean_frames = 0;
                self.min_depth = u32::MAX;
            }
        }

        let cap = self.slots.len();
        let slot = &mut self.slots[next as usize % cap];
        let outcome = if slot.filled && slot.seq == next {
            out.copy_from_slice(&slot.data);
            slot.filled = false;
            PopOutcome::Played
        } else {
            self.stats.lost += 1;
            self.conceal(out);
            PopOutcome::Concealed
        };
        self.next_seq = Some(next.wrapping_add(1));
        outcome
    }

    /// Replays the last output frame, alternately reversed and forward so it joins
    /// the previous output without a jump, fading out by -6 dB per frame.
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

    fn reset_to(&mut self, seq: u32) {
        for s in &mut self.slots {
            s.filled = false;
        }
        self.next_seq = Some(seq);
        self.highest_seq = None;
        self.primed = false;
        self.continuous = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: usize = 128;

    fn frame(v: f32) -> [f32; N] {
        [v; N]
    }

    fn jb(target: u32) -> JitterBuffer {
        JitterBuffer::new(N, 1, 16, target)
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
            out[0] > 0.99 && (settled(&out) - 0.5).abs() < 0.01,
            "smooth decay"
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
        for seq in 0..10u32 {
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
        assert_eq!(b.stats().lost, 2);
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
    fn underrun_reprimes() {
        let mut b = jb(2);
        let mut out = [0.0; N];
        b.push(0, &frame(1.0));
        b.push(1, &frame(1.0));
        b.pop(&mut out);
        b.pop(&mut out);
        assert_eq!(b.pop(&mut out), PopOutcome::Concealed);
        assert_eq!(b.stats().underruns, 1);
        b.push(2, &frame(1.0));
        assert_eq!(b.pop(&mut out), PopOutcome::Silent); // re-priming
        b.push(3, &frame(1.0));
        assert_eq!(b.pop(&mut out), PopOutcome::Played);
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

    #[test]
    fn adaptive_grows_on_underrun_and_relaxes_after_clean_period() {
        let mut b = jb(2);
        b.set_adaptive(Some((2, 5)));
        let mut out = [0.0; N];
        b.push(0, &frame(1.0));
        b.push(1, &frame(1.0));
        b.pop(&mut out);
        b.pop(&mut out);
        assert_eq!(b.pop(&mut out), PopOutcome::Concealed);
        assert_eq!(b.target_depth(), 3, "underrun grows the target");

        // Steady stream at depth 3 for RELAX_FRAMES frames: shrinks back by one.
        let mut seq = 2u32;
        for _ in 0..3 {
            b.push(seq, &frame(1.0));
            seq += 1;
        }
        for _ in 0..RELAX_FRAMES + 1 {
            b.push(seq, &frame(1.0));
            seq += 1;
            b.pop(&mut out);
        }
        assert_eq!(b.target_depth(), 2);
        assert_eq!(b.stats().adaptations, 2);
    }

    #[test]
    fn excess_depth_is_trimmed_then_adaptive_shrinks_safely() {
        let mut b = jb(2);
        b.set_adaptive(Some((1, 5)));
        let mut out = [0.0; N];
        // A burst left 3 frames queued (below the overrun limit, so nothing would ever
        // remove them without trimming); then a perfectly steady stream.
        for seq in 0..3 {
            b.push(seq, &frame(1.0));
        }
        let n = (RELAX_FRAMES + 4 * TRIM_FRAMES as u64) as u32;
        for seq in 3..3 + n {
            b.push(seq, &frame(1.0));
            assert_ne!(b.pop(&mut out), PopOutcome::Concealed);
        }
        assert_eq!(b.target_depth(), 1, "a steady link runs at 1 frame");
        assert!(b.depth() <= 1, "latency trimmed: depth {}", b.depth());
        assert_eq!(b.stats().underruns, 0);
        assert!(b.stats().trims >= 3);
    }

    #[test]
    fn adaptive_does_not_shrink_without_spare_frame() {
        let mut b = jb(2);
        b.set_adaptive(Some((1, 5)));
        let mut out = [0.0; N];
        b.push(0, &frame(1.0));
        b.push(1, &frame(1.0));
        let mut seq = 2u32;
        // Bursty link: two frames every other tick, arriving just after the pop, so
        // the depth before a pop regularly falls to 1 (no spare frame).
        for i in 0..2 * RELAX_FRAMES {
            b.pop(&mut out);
            if i % 2 == 1 {
                b.push(seq, &frame(1.0));
                b.push(seq + 1, &frame(1.0));
                seq += 2;
            }
        }
        assert_eq!(b.target_depth(), 2);
        assert_eq!(b.stats().underruns, 0);
    }
}
