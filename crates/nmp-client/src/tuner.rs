//! Instrument tuner of a session: pitch detection on a helper thread.
//!
//! While the tuner is open, the input callback copies the tuned input into a lock-free
//! ring (and sends silence in its place, see `audio::Router::tune`); this thread reads
//! the ring, detects the pitch (`nmp_core::tuner`) and publishes it in an atomic for
//! the window. Nothing here can delay the audio: a full ring only drops samples of the
//! copy. While the tuner is closed the thread is parked and the callback copies nothing.

use crate::audio::AudioControls;
use anyhow::Result;
use nmp_core::tuner::{PitchDetector, PitchTracker, TunerMode};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// Time between two detections: a needle that moves smoothly, at a small CPU cost.
const PERIOD: Duration = Duration::from_millis(40);
/// Detections without a pitch before the last one disappears (~1 s).
const HOLD: u32 = 25;

/// Capacity of the ring between the input callback and the tuner: 200 ms, several
/// detection periods.
pub fn ring_capacity(sample_rate: u32) -> usize {
    sample_rate as usize / 5
}

#[derive(Default)]
struct Shared {
    mode: AtomicU8,
    /// Detected pitch (Hz, `f32` bits); 0 = none.
    hz: AtomicU32,
    shutdown: AtomicBool,
}

/// The tuner's thread; dropping it closes the tuner and stops it.
pub struct Tuner {
    controls: Arc<AudioControls>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Tuner {
    /// `samples`: the tuned input at `sample_rate`, from the input callback.
    pub fn spawn(
        samples: rtrb::Consumer<f32>,
        sample_rate: u32,
        controls: Arc<AudioControls>,
    ) -> Result<Self> {
        let shared = Arc::new(Shared::default());
        let thread = std::thread::Builder::new().name("tuner".into()).spawn({
            let (controls, shared) = (controls.clone(), shared.clone());
            move || run(samples, sample_rate, &controls, &shared)
        })?;
        Ok(Self {
            controls,
            shared,
            thread: Some(thread),
        })
    }

    /// Tunes `input` (see [`AudioControls::set_tuned_input`]), or closes the tuner: the
    /// input is then sent to the band again.
    pub fn set(&self, input: Option<usize>, mode: TunerMode) {
        self.shared.mode.store(mode as u8, Ordering::Relaxed);
        self.controls.set_tuned_input(input);
        self.wake();
    }

    /// Detected pitch (Hz).
    pub fn pitch(&self) -> Option<f32> {
        let hz = f32::from_bits(self.shared.hz.load(Ordering::Relaxed));
        (hz > 0.0).then_some(hz)
    }

    fn wake(&self) {
        if let Some(t) = &self.thread {
            t.thread().unpark();
        }
    }
}

impl Drop for Tuner {
    fn drop(&mut self) {
        // The controls outlive the session: never leave an input silenced.
        self.controls.set_tuned_input(None);
        self.shared.shutdown.store(true, Ordering::Release);
        self.wake();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(
    mut samples: rtrb::Consumer<f32>,
    sample_rate: u32,
    controls: &AudioControls,
    shared: &Shared,
) {
    let mut detector = PitchDetector::new(sample_rate);
    let mut tracker = PitchTracker::new(HOLD);
    let mut tuned = None;
    while !shared.shutdown.load(Ordering::Acquire) {
        let Some(input) = controls.tuned_input() else {
            tuned = None;
            shared.hz.store(0, Ordering::Relaxed);
            // `set` and `drop` wake it up; a wake-up before this line is not lost.
            std::thread::park();
            continue;
        };
        let mode = TunerMode::from_u8(shared.mode.load(Ordering::Relaxed));
        if tuned != Some((input, mode)) {
            // What the ring still holds may be from another input.
            while samples.pop().is_ok() {}
            detector.reset();
            tracker.reset();
            tuned = Some((input, mode));
        }
        std::thread::park_timeout(PERIOD);
        detector.push(std::iter::from_fn(|| samples.pop().ok()));
        let hz = tracker.update(detector.detect(mode)).unwrap_or(0.0);
        shared.hz.store(hz.to_bits(), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const RATE: u32 = 48_000;

    /// Plays `hz` into the ring in real time until `done`, at most 5 s.
    fn play_until(tx: &mut rtrb::Producer<f32>, hz: f32, mut done: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        let mut n = 0u32;
        while start.elapsed() < Duration::from_secs(5) {
            if done() {
                return true;
            }
            let until = (start.elapsed().as_secs_f32() * RATE as f32) as u32;
            while n < until {
                let turns = (n as f64 * hz as f64 / RATE as f64).fract() as f32;
                let _ = tx.push(0.2 * (std::f32::consts::TAU * turns).sin());
                n += 1;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn follows_the_input_and_gives_it_back_when_closed() {
        let controls = Arc::new(AudioControls::new([0.0; 2], 0.0, false));
        let (mut tx, rx) = rtrb::RingBuffer::new(ring_capacity(RATE));
        let tuner = Tuner::spawn(rx, RATE, controls.clone()).unwrap();
        assert_eq!(tuner.pitch(), None);

        let near = |hz: f32| {
            tuner
                .pitch()
                .is_some_and(|p| (1200.0 * (p / hz).log2()).abs() < 2.0)
        };
        tuner.set(Some(0), TunerMode::Guitar);
        assert_eq!(controls.tuned_input(), Some(0));
        assert!(play_until(&mut tx, 110.0, || near(110.0)), "A string");
        // Another input, with another instrument.
        tuner.set(Some(1), TunerMode::Bass);
        assert!(play_until(&mut tx, 41.2, || near(41.2)), "low E string");

        tuner.set(None, TunerMode::Bass);
        assert_eq!(controls.tuned_input(), None);
        let start = Instant::now();
        while tuner.pitch().is_some() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(tuner.pitch(), None);

        // The session ends with the tuner open.
        tuner.set(Some(0), TunerMode::Guitar);
        drop(tuner);
        assert_eq!(controls.tuned_input(), None);
    }
}
