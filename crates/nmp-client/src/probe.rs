//! Headless latency probe: measures the network + server part of the latency
//! without any audio hardware.
//!
//! The probe joins with the self-monitor flag (so the server sends its own signal
//! back), emits a full-scale DC "pulse" frame every `pulse_interval`, silence
//! otherwise, paced by the system clock like a sound card would. It timestamps the
//! pulse when sent and when it comes back in the mix.
//!
//! Measured = uplink + server jitter buffer + server tick alignment + downlink.
//! Not included (add them to get mouth-to-ear): client jitter buffer and the
//! audio interface input/output buffers.

use crate::net::{
    now_us, spawn_pinger, spawn_receiver, AudioSender, Connection, FrameSink, NetStats,
};
use anyhow::Result;
use nmp_core::audio::{frames_to_duration, FRAME_SIZE};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Level of the pulse frame. Below the mixer's soft-clip knee so it comes back unchanged.
const PULSE_LEVEL: f32 = 0.5;
const DETECT_ON: f32 = 0.35;
const DETECT_OFF: f32 = 0.1;

pub struct ProbeOptions {
    pub duration: Duration,
    pub pulse_interval: Duration,
}

/// Detects returning pulses and records their latency.
struct PulseDetector {
    last_pulse_sent_us: Arc<AtomicU64>,
    in_pulse: bool,
    results: Arc<Mutex<Vec<f64>>>,
}

impl FrameSink for PulseDetector {
    fn on_frame(&mut self, _seq: u32, samples: &[f32], _arrival_us: u64) {
        let mean = samples.iter().sum::<f32>() / samples.len() as f32;
        if !self.in_pulse && mean > DETECT_ON {
            self.in_pulse = true;
            let sent = self.last_pulse_sent_us.load(Ordering::Relaxed);
            let latency_ms = now_us().saturating_sub(sent) as f64 / 1000.0;
            if let Ok(mut r) = self.results.lock() {
                r.push(latency_ms);
            }
        } else if self.in_pulse && mean < DETECT_OFF {
            self.in_pulse = false;
        }
    }
}

pub fn run(conn: &Connection, opts: &ProbeOptions, shutdown: Arc<AtomicBool>) -> Result<()> {
    let stats = Arc::new(NetStats::default());
    let last_pulse = Arc::new(AtomicU64::new(0));
    let results = Arc::new(Mutex::new(Vec::new()));

    let detector = PulseDetector {
        last_pulse_sent_us: last_pulse.clone(),
        in_pulse: false,
        results: results.clone(),
    };
    let rx = spawn_receiver(conn, detector, stats.clone(), shutdown.clone(), |_| {})?;
    // No playback buffer: nothing to report for the downlink mode decision; no gain.
    let ping = spawn_pinger(conn, stats.clone(), shutdown.clone(), || 0, || [0; 2])?;

    let mut sender = AudioSender::new(conn, stats.clone(), false)?;
    let silence = vec![0.0f32; FRAME_SIZE];
    let pulse = vec![PULSE_LEVEL; FRAME_SIZE];
    let frames_per_pulse = (opts.pulse_interval.as_secs_f64() / frames_to_duration(1).as_secs_f64())
        .round()
        .max(1.0) as u64;

    println!(
        "Probing for {:?} (pulse every {:?})...",
        opts.duration, opts.pulse_interval
    );
    let start = Instant::now();
    let mut n: u64 = 0;
    // Deadline-based pacing: frame n is due at start + n * frame duration (no drift).
    while start.elapsed() < opts.duration && !shutdown.load(Ordering::Relaxed) {
        if n.is_multiple_of(frames_per_pulse) {
            last_pulse.store(now_us(), Ordering::Relaxed);
            sender.send_frame(&pulse);
        } else {
            sender.send_frame(&silence);
        }
        n += 1;
        let due = start + frames_to_duration(n);
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
    // Let the last pulse come back.
    std::thread::sleep(Duration::from_millis(300));
    shutdown.store(true, Ordering::Relaxed);
    let _ = rx.join();
    let _ = ping.join();

    let mut r = results.lock().map(|r| r.clone()).unwrap_or_default();
    report(&mut r, &stats, n);
    Ok(())
}

fn report(samples: &mut [f64], stats: &NetStats, frames_sent: u64) {
    let rtt = stats.rtt_us.load(Ordering::Relaxed) as f64 / 1000.0;
    let rx = stats.rx_packets.load(Ordering::Relaxed);
    println!("\nframes sent: {frames_sent}, mix frames received: {rx}, ping RTT: {rtt:.2} ms");
    if samples.is_empty() {
        println!("No pulse came back. Check that the server is reachable and not overloaded.");
        return;
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let pct = |p: f64| samples[((samples.len() - 1) as f64 * p).round() as usize];
    println!(
        "audio round trip over {} pulses: min {:.2} ms | median {:.2} ms | p95 {:.2} ms | max {:.2} ms",
        samples.len(),
        samples[0],
        pct(0.5),
        pct(0.95),
        samples[samples.len() - 1]
    );
    println!("(excludes client jitter buffer and sound card buffers)");
}
