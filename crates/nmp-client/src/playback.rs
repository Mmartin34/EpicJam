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
//! - Control (GUI) -> audio: target changes are packed into one atomic word.
//! - Audio -> readers (GUI status, pinger, diagnosis): a snapshot published with
//!   `try_lock` after each pop, skipped if a reader holds it.

use crate::net::FrameSink;
use nmp_core::audio::FRAME_SIZE;
use nmp_core::jitter::{JitterBuffer, JitterStats};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// One interleaved stereo frame.
const FRAME_LEN: usize = 2 * FRAME_SIZE;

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
    /// Highest sequence received, and which of the 64 before it (bit i = highest - i).
    highest: Option<u32>,
    received: u64,
}

impl JitterFeed {
    fn send(&mut self, seq: u32, arrival_us: Option<u64>, samples: &[f32]) {
        // Full ring = the audio callback is not running (device stalled or stopping):
        // the frame would be stale anyway.
        if self.tx.is_full() {
            return;
        }
        let mut msg = FrameMsg {
            seq,
            arrival_us,
            samples: [0.0; FRAME_LEN],
        };
        msg.samples.copy_from_slice(samples);
        let _ = self.tx.push(msg);
    }

    fn mark(&mut self, seq: u32) {
        match self.highest {
            None => (self.highest, self.received) = (Some(seq), 1),
            Some(h) => {
                let ahead = seq.wrapping_sub(h) as i32;
                if ahead > 0 {
                    self.received = if ahead < 64 {
                        self.received << ahead | 1
                    } else {
                        1
                    };
                    self.highest = Some(seq);
                } else if ahead.unsigned_abs() < 64 {
                    // `unsigned_abs`: `-ahead` would overflow for a jump of exactly 2^31.
                    self.received |= 1 << ahead.unsigned_abs();
                }
            }
        }
    }
}

impl FrameSink for JitterFeed {
    fn on_frame(&mut self, seq: u32, samples: &[f32], arrival_us: u64) {
        self.mark(seq);
        self.send(seq, Some(arrival_us), samples);
    }

    /// Not received yet and recent: the audio thread still checks that it has not
    /// been played (`JitterBuffer::recover`).
    fn needs(&mut self, seq: u32) -> bool {
        let Some(h) = self.highest else {
            return false;
        };
        let behind = h.wrapping_sub(seq) as i32;
        (1..64).contains(&behind) && self.received & (1 << behind) == 0
    }

    fn on_recovered(&mut self, seq: u32, samples: &[f32]) {
        self.mark(seq);
        self.send(seq, None, samples);
    }
}

/// Audio side: owns the jitter buffer, called from the output callback only.
pub struct JitterPlayer {
    jb: JitterBuffer,
    rx: rtrb::Consumer<FrameMsg>,
    shared: Arc<Shared>,
    command_version: u64,
}

impl JitterPlayer {
    /// Produces the next frame: applies a pending target change, moves the frames
    /// received since the last call into the buffer, pops, publishes the view.
    /// Never blocks, never allocates.
    pub fn pop(&mut self, out: &mut [f32]) {
        let command = self.shared.command.load(Ordering::Acquire);
        if command >> 32 != self.command_version {
            self.command_version = command >> 32;
            let byte = |shift: u32| (command >> shift & 0xff) as u32;
            self.jb.set_target_depth(byte(0));
            self.jb
                .set_adaptive((byte(24) != 0).then(|| (byte(8), byte(16))));
        }
        while let Ok(msg) = self.rx.pop() {
            match msg.arrival_us {
                Some(t) => self.jb.push_at(msg.seq, &msg.samples, t),
                None => {
                    self.jb.recover(msg.seq, &msg.samples);
                }
            }
        }
        self.jb.pop(out);
        if let Ok(mut view) = self.shared.view.try_lock() {
            *view = JitterView::of(&self.jb);
        }
    }
}

/// Splits a jitter buffer into its network, audio and control sides. `queue` bounds
/// the frames in flight between the network and the audio thread.
pub fn split(jb: JitterBuffer, queue: usize) -> (JitterFeed, JitterPlayer, JitterHandle) {
    let (tx, rx) = rtrb::RingBuffer::new(queue);
    let shared = Arc::new(Shared {
        view: Mutex::new(JitterView::of(&jb)),
        command: AtomicU64::new(0),
    });
    (
        JitterFeed {
            tx,
            highest: None,
            received: 0,
        },
        JitterPlayer {
            jb,
            rx,
            shared: shared.clone(),
            command_version: 0,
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
            player.pop(&mut out);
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
            player.pop(&mut out);
            assert_eq!(out[FRAME_LEN - 1], expected);
        }
        assert_eq!(handle.view().stats.recovered, 1);
    }

    #[test]
    fn target_changes_reach_the_player() {
        let (_feed, mut player, handle) = split(JitterBuffer::new(FRAME_LEN, 2, 16, 2), 32);
        let mut out = [0.0; FRAME_LEN];
        handle.set_target(4, Some((4, 8)));
        player.pop(&mut out);
        let v = handle.view();
        assert_eq!((v.target, v.auto), (4, true));
        handle.set_target(3, None);
        player.pop(&mut out);
        let v = handle.view();
        assert_eq!((v.target, v.auto), (3, false));
    }

    #[test]
    fn a_full_queue_drops_new_frames_without_blocking() {
        let (mut feed, _player, _handle) = split(JitterBuffer::new(FRAME_LEN, 2, 16, 2), 4);
        for seq in 0..10 {
            feed.on_frame(seq, &frame(0.0), 0);
        }
        assert_eq!(feed.tx.slots(), 0);
    }
}
