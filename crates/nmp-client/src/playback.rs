//! Lock-free path between the network receive thread and the audio output callback.
//!
//! The jitter buffer is owned by the audio thread ([`JitterPlayer`]): nothing else ever
//! locks it, so the real-time callback can neither block nor miss a frame because
//! another thread holds a lock. Before, a shared `Mutex` was `try_lock`ed in the
//! callback: each miss concealed a frame without consuming one, which left an extra
//! frame of latency until the next trim plus two audible artifacts.
//!
//! - Network thread -> audio: decoded frames go through a wait-free SPSC ring
//!   ([`JitterFeed`], a [`FrameSink`]), with their arrival time; the audio thread
//!   drains it before each pop. This adds no latency and leaves the buffer's
//!   statistics unchanged: an arrival's lag is counted in pops taken so far, which is
//!   the same whether the frame is stored when it arrives or just before the next pop.
//!   When the callback stops draining (device stalled or still opening), the ring
//!   fills with stale frames: the feed then flags an overflow and the player drops
//!   the whole backlog, so playout resumes on fresh frames instead of ~340 ms of old
//!   audio.
//! - Control (GUI) -> audio: target changes are packed into one atomic word.
//! - Audio -> readers (GUI status, pinger, diagnosis): a snapshot published with
//!   `try_lock` after each pop, skipped if a reader holds it.

use crate::net::FrameSink;
use nmp_core::audio::FRAME_SIZE;
use nmp_core::jitter::{JitterBuffer, JitterStats};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// One interleaved stereo frame.
const FRAME_LEN: usize = 2 * FRAME_SIZE;
/// Window of [`JitterFeed`]'s received bitmap (frames).
const RECEIVED_WINDOW: u32 = 64;
/// Consecutive arrivals older than that window before the feed starts it over at
/// the new sequence (sender restarted). One stray old packet does not reset it.
const RESYNC_RUN: u8 = 3;

struct FrameMsg {
    seq: u32,
    /// `None`: rebuilt from a redundant copy (`JitterBuffer::recover`), not received.
    /// `Some`: received at this time (`now_us()` clock), for `JitterBuffer::push_at`.
    arrival_us: Option<u64>,
    samples: [f32; FRAME_LEN],
}

/// What readers see of the jitter buffer (at most one frame old).
#[derive(Debug, Clone, Copy, Default)]
pub struct JitterView {
    pub depth: u32,
    pub target: u32,
    pub auto: bool,
    pub stats: JitterStats,
    /// Clock drift corrected by the buffer (ppm).
    pub drift_ppm: f64,
}

impl JitterView {
    fn of(jb: &JitterBuffer) -> Self {
        Self {
            depth: jb.depth(),
            target: jb.target_depth(),
            auto: jb.adaptive().is_some(),
            stats: jb.stats(),
            drift_ppm: jb.drift_ppm(),
        }
    }
}

struct Shared {
    view: Mutex<JitterView>,
    /// Pending target change: version (high 32 bits) | auto flag | hi | lo | target.
    command: AtomicU64,
    /// Set by the feed when the ring was full: everything in it is stale.
    overflow: AtomicBool,
}

/// Control and monitoring side (GUI, pinger, diagnosis). Cheap to clone.
#[derive(Clone)]
pub struct JitterHandle {
    shared: Arc<Shared>,
}

impl JitterHandle {
    pub fn view(&self) -> JitterView {
        self.shared.view.lock().map(|v| *v).unwrap_or_default()
    }

    /// Sets the target and the adaptive range (`None` = fixed), applied by the audio
    /// thread at its next frame.
    pub fn set_target(&self, target: u32, adaptive: Option<(u32, u32)>) {
        let byte = |v: u32| u64::from(v.min(u8::MAX as u32));
        let (lo, hi) = adaptive.unwrap_or((0, 0));
        let body =
            byte(target) | byte(lo) << 8 | byte(hi) << 16 | u64::from(adaptive.is_some()) << 24;
        let version = (self.shared.command.load(Ordering::Relaxed) >> 32).wrapping_add(1);
        self.shared
            .command
            .store(version << 32 | body, Ordering::Release);
    }
}

/// Network side: a [`FrameSink`] feeding the audio thread's jitter buffer.
pub struct JitterFeed {
    tx: rtrb::Producer<FrameMsg>,
    shared: Arc<Shared>,
    /// Highest sequence received, and which of the 64 before it (bit i = highest - i).
    highest: Option<u32>,
    received: u64,
    /// Consecutive arrivals older than the window (see [`RESYNC_RUN`]).
    stale_run: u8,
}

impl JitterFeed {
    /// Queues a frame for the audio thread; false if it was dropped.
    fn send(&mut self, seq: u32, arrival_us: Option<u64>, samples: &[f32]) -> bool {
        if self.tx.is_full() {
            // The audio callback is not draining (device stalled or still opening):
            // the ring only holds frames older than this one. The producer cannot
            // drop them, so it asks the player to (`JitterPlayer::pop`).
            self.shared.overflow.store(true, Ordering::Release);
            return false;
        }
        let mut msg = FrameMsg {
            seq,
            arrival_us,
            samples: [0.0; FRAME_LEN],
        };
        msg.samples.copy_from_slice(samples);
        self.tx.push(msg).is_ok()
    }

    /// Records a frame handed to the player (only those: a dropped frame is still
    /// missing, so its redundant copy is still worth decoding).
    fn mark(&mut self, seq: u32) {
        let Some(h) = self.highest else {
            return self.restart(seq);
        };
        let ahead = seq.wrapping_sub(h) as i32;
        if ahead > 0 {
            self.stale_run = 0;
            self.received = if (ahead as u32) < RECEIVED_WINDOW {
                self.received << ahead | 1
            } else {
                1
            };
            self.highest = Some(seq);
        } else if ahead.unsigned_abs() < RECEIVED_WINDOW {
            // `unsigned_abs`: `-ahead` would overflow for a jump of exactly 2^31.
            self.stale_run = 0;
            self.received |= 1 << ahead.unsigned_abs();
        } else {
            // Older than the window: a stray packet, or the sequence started over
            // (sender restarted). Without a reset, `needs` would answer false until
            // the sequence passed the old maximum.
            self.stale_run += 1;
            if self.stale_run >= RESYNC_RUN {
                self.restart(seq);
            }
        }
    }

    fn restart(&mut self, seq: u32) {
        (self.highest, self.received, self.stale_run) = (Some(seq), 1, 0);
    }
}

impl FrameSink for JitterFeed {
    fn on_frame(&mut self, seq: u32, samples: &[f32], arrival_us: u64) {
        if self.send(seq, Some(arrival_us), samples) {
            self.mark(seq);
        }
    }

    /// Not received yet and recent: the audio thread still checks that it has not
    /// been played (`JitterBuffer::recover`).
    fn needs(&mut self, seq: u32) -> bool {
        let Some(h) = self.highest else {
            return false;
        };
        let behind = h.wrapping_sub(seq) as i32;
        (1..RECEIVED_WINDOW as i32).contains(&behind) && self.received & (1 << behind) == 0
    }

    fn on_recovered(&mut self, seq: u32, samples: &[f32]) {
        if self.send(seq, None, samples) {
            self.mark(seq);
        }
    }
}

/// Audio side: owns the jitter buffer, called from the output callback only.
pub struct JitterPlayer {
    jb: JitterBuffer,
    rx: rtrb::Consumer<FrameMsg>,
    shared: Arc<Shared>,
    command_version: u64,
    /// Largest backlog worth playing (frames): older frames are dropped.
    keep: usize,
}

impl JitterPlayer {
    /// Produces the next frame at `now_us` (`net::now_us` clock, like the arrival
    /// times): applies a pending target change, moves the frames received since the
    /// last call into the buffer, pops, publishes the view. Never blocks, never
    /// allocates.
    ///
    /// The time gives the drift loop the fraction of a frame elapsed since the last
    /// pop at each arrival (`JitterBuffer::pop_at`); without it the arrival times are
    /// ignored and a -100 ppm drift is measured as about -78 ppm. Callbacks that pop
    /// several frames at once (WASAPI blocks) are fine: all get the callback's time,
    /// and the lag of an arrival is then the continuous one plus a constant.
    pub fn pop_at(&mut self, out: &mut [f32], now_us: u64) {
        let command = self.shared.command.load(Ordering::Acquire);
        if command >> 32 != self.command_version {
            self.command_version = command >> 32;
            let byte = |shift: u32| (command >> shift & 0xff) as u32;
            self.jb.set_target_depth(byte(0));
            self.jb
                .set_adaptive((byte(24) != 0).then(|| (byte(8), byte(16))));
        }
        // After an overflow the ring only holds frames older than the ones dropped
        // (the feed cannot push while it is full, so nothing fresh is discarded here).
        // Without overflow, a backlog longer than `keep` is just as stale.
        let backlog = self.rx.slots();
        let stale = if self.shared.overflow.swap(false, Ordering::Acquire) {
            backlog
        } else {
            backlog.saturating_sub(self.keep)
        };
        if let Ok(chunk) = self.rx.read_chunk(stale) {
            chunk.commit_all();
        }
        while let Ok(msg) = self.rx.pop() {
            match msg.arrival_us {
                Some(t) => self.jb.push_at(msg.seq, &msg.samples, t),
                None => {
                    self.jb.recover(msg.seq, &msg.samples);
                }
            }
        }
        self.jb.pop_at(out, now_us);
        if let Ok(mut view) = self.shared.view.try_lock() {
            *view = JitterView::of(&self.jb);
        }
    }
}

/// Splits a jitter buffer into its network, audio and control sides. `queue` bounds
/// the frames in flight between the network and the audio thread; the player keeps
/// at most half of them when it finds a backlog (the rest is stale).
pub fn split(jb: JitterBuffer, queue: usize) -> (JitterFeed, JitterPlayer, JitterHandle) {
    let (tx, rx) = rtrb::RingBuffer::new(queue);
    let shared = Arc::new(Shared {
        view: Mutex::new(JitterView::of(&jb)),
        command: AtomicU64::new(0),
        overflow: AtomicBool::new(false),
    });
    (
        JitterFeed {
            tx,
            shared: shared.clone(),
            highest: None,
            received: 0,
            stale_run: 0,
        },
        JitterPlayer {
            jb,
            rx,
            shared: shared.clone(),
            command_version: 0,
            keep: (queue / 2).max(1),
        },
        JitterHandle { shared },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(v: f32) -> [f32; FRAME_LEN] {
        [v; FRAME_LEN]
    }

    #[test]
    fn frames_reach_the_player_in_order() {
        let (mut feed, mut player, handle) = split(JitterBuffer::new(FRAME_LEN, 2, 16, 1), 32);
        let mut out = [0.0; FRAME_LEN];
        for seq in 0..3 {
            feed.on_frame(seq, &frame(seq as f32), 0);
        }
        for seq in 0..3 {
            player.pop_at(&mut out, 0);
            assert_eq!(out[FRAME_LEN - 1], seq as f32);
        }
        let v = handle.view();
        assert_eq!((v.stats.received, v.stats.underruns), (3, 0));
    }

    #[test]
    fn needs_only_missing_recent_frames() {
        let (mut feed, mut player, handle) = split(JitterBuffer::new(FRAME_LEN, 2, 16, 2), 32);
        feed.on_frame(10, &frame(0.0), 0);
        feed.on_frame(12, &frame(2.0), 0); // 11 lost on the way
        assert!(feed.needs(11));
        assert!(!feed.needs(10) && !feed.needs(12) && !feed.needs(13));
        assert!(!feed.needs(12u32.wrapping_sub(64)), "too old");
        feed.on_recovered(11, &frame(1.0));
        assert!(!feed.needs(11), "asked once");
        let mut out = [0.0; FRAME_LEN];
        for expected in [0.0, 1.0, 2.0] {
            player.pop_at(&mut out, 0);
            assert_eq!(out[FRAME_LEN - 1], expected);
        }
        assert_eq!(handle.view().stats.recovered, 1);
    }

    #[test]
    fn target_changes_reach_the_player() {
        let (_feed, mut player, handle) = split(JitterBuffer::new(FRAME_LEN, 2, 16, 2), 32);
        let mut out = [0.0; FRAME_LEN];
        handle.set_target(4, Some((4, 8)));
        player.pop_at(&mut out, 0);
        let v = handle.view();
        assert_eq!((v.target, v.auto), (4, true));
        handle.set_target(3, None);
        player.pop_at(&mut out, 0);
        let v = handle.view();
        assert_eq!((v.target, v.auto), (3, false));
    }

    #[test]
    fn after_an_overflow_playout_resumes_on_fresh_frames() {
        let (mut feed, mut player, _handle) = split(JitterBuffer::new(FRAME_LEN, 2, 16, 1), 4);
        // The callback is stalled: the ring fills (stale frames are negative), then
        // frames are dropped without blocking.
        for seq in 0..10 {
            feed.on_frame(seq, &frame(-1.0), 0);
        }
        assert_eq!(feed.tx.slots(), 0);
        // The callback resumes: the stale backlog (0..4) is dropped, fresh frames play.
        let mut out = [0.0; FRAME_LEN];
        player.pop_at(&mut out, 0);
        assert_eq!(feed.tx.slots(), 4);
        for seq in 10..14 {
            feed.on_frame(seq, &frame(1.0), 0);
        }
        assert!(feed.needs(8), "a dropped frame counts as missing");
        for _ in 0..3 {
            player.pop_at(&mut out, 0);
            assert!(out.iter().all(|&v| v >= 0.0), "stale frame played");
        }
        assert!(out[FRAME_LEN - 1] > 0.5, "fresh frames played");
    }

    #[test]
    fn a_long_backlog_keeps_only_the_newest_frames() {
        let (mut feed, mut player, _handle) = split(JitterBuffer::new(FRAME_LEN, 2, 16, 1), 8);
        // 0 and 1 are stale (keep = 4): negative, so any trace of them shows.
        for seq in 0..6 {
            feed.on_frame(seq, &frame(if seq < 2 { -1.0 } else { 1.0 }), 0);
        }
        let mut out = [0.0; FRAME_LEN];
        player.pop_at(&mut out, 0);
        assert!(out.iter().all(|&v| v >= 0.0), "stale frame played");
        assert!(out[FRAME_LEN - 1] > 0.5, "the newest frames played");
    }

    #[test]
    fn needs_follows_a_sequence_restart() {
        let (mut feed, _player, _handle) = split(JitterBuffer::new(FRAME_LEN, 2, 16, 2), 64);
        for seq in 100_000..100_010 {
            feed.on_frame(seq, &frame(0.0), 0);
        }
        feed.on_frame(5, &frame(0.0), 0); // one stray old packet: no reset
        feed.on_frame(100_010, &frame(0.0), 0);
        assert_eq!(feed.highest, Some(100_010));
        // The sender restarted: 0, 1, 2, then 4 (3 lost).
        for seq in [0, 1, 2, 4] {
            feed.on_frame(seq, &frame(0.0), 0);
        }
        assert!(feed.needs(3), "copies of the new sequence are wanted again");
        assert!(!feed.needs(4));
    }

    /// Plays `seconds` of a clean wired link (5 ms + 0.3 ms of jitter) through the
    /// feed and the player, the sound card popping `block` frames per callback on a
    /// clock off by `drift_ppm`. Returns the drift the buffer measured (ppm).
    fn measured_drift(drift_ppm: f64, block: u32, seconds: f64) -> f64 {
        let frame_ms = 1000.0 * FRAME_SIZE as f64 / nmp_core::audio::SAMPLE_RATE as f64;
        let mut jb = JitterBuffer::new(FRAME_LEN, 2, 128, 2);
        jb.set_adaptive(Some((1, 24)));
        let (mut feed, mut player, handle) = split(jb, 256);
        let mut out = [0.0; FRAME_LEN];
        let mut rng: u64 = 0x2545_f491_4f6c_dd1d;
        let mut rand = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut arrival = |seq: u32, after: f64| {
            (seq as f64 * frame_ms + 5.0 - 0.3 * (1.0 - rand()).ln()).max(after)
        };
        let callback_ms = f64::from(block) * frame_ms * (1.0 + drift_ppm * 1e-6);
        let (mut seq, mut t_cb) = (0u32, 0.4);
        let mut next = arrival(0, 0.0);
        while t_cb < seconds * 1000.0 {
            while next <= t_cb {
                feed.on_frame(seq, &frame(0.25), (next * 1000.0) as u64);
                seq += 1;
                next = arrival(seq, next);
            }
            for _ in 0..block {
                player.pop_at(&mut out, (t_cb * 1000.0) as u64);
            }
            t_cb += callback_ms;
        }
        handle.view().drift_ppm
    }

    #[test]
    fn drift_is_measured_with_one_frame_or_block_callbacks() {
        // block 1: ASIO 64; block 8: WASAPI-like 10.7 ms callbacks.
        for block in [1, 8] {
            for drift_ppm in [-100.0, 100.0] {
                let measured = measured_drift(drift_ppm, block, 240.0);
                assert!(
                    (measured - drift_ppm).abs() < 10.0,
                    "block {block}, {drift_ppm} ppm: measured {measured:.1}"
                );
            }
        }
    }
}
