//! On-demand latency diagnosis (GUI button, `nmp-client diagnose`).
//!
//! Runs for [`DURATION`] on a helper thread while the session keeps playing:
//! - pings the server 20x faster than usual; each pong carries the server clock, so
//!   the queuing of each direction is measured separately (one-way delay above its
//!   minimum: no clock synchronisation needed);
//! - probes the first router (this machine's Ethernet/Wi-Fi link) in parallel;
//! - samples the client jitter buffer and reads the audio driver latencies;
//! - asks the server for its own figures (`DiagRequest` -> `DiagReport`).
//!
//! The assembled [`LatencyReport`] is returned and also sent to the server
//! (`DiagResult`) so the web panel shows it.

use crate::audio::{is_low_latency_host, AudioControls, StreamInfo};
use crate::net::{now_us, NetStats, PacketSender, PongSample};
use anyhow::{bail, Result};
use nmp_core::audio::{FRAME_DURATION_US, FRAME_SIZE, SAMPLE_RATE};
use nmp_core::diag::{ppm_to_wire, ClientDiag, LatencyReport, Path, NA};
use nmp_core::jitter::JitterBuffer;
use nmp_core::protocol::{gain_to_wire, Packet};
use nmp_netprobe::FirstHop;
use std::net::IpAddr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Length of the measurement.
pub const DURATION: Duration = Duration::from_secs(5);
/// Ping period during the measurement (statistics without loading the link).
const PING_EVERY: Duration = Duration::from_millis(50);
const LAN_PROBES: u32 = 20;
const LAN_PROBE_EVERY: Duration = Duration::from_millis(100);
/// Attempts to fetch the server figures, each waiting this long.
const FETCH_TRIES: u32 = 3;
const FETCH_WAIT: Duration = Duration::from_millis(700);

/// What a diagnosis needs from the live session (see `Session::diag_handle`).
pub struct DiagHandle {
    pub(crate) sender: PacketSender,
    pub(crate) stats: Arc<NetStats>,
    pub(crate) jitter: Arc<Mutex<JitterBuffer>>,
    pub(crate) controls: Arc<AudioControls>,
    pub(crate) info: Option<StreamInfo>,
    pub(crate) server_ip: Option<IpAddr>,
}

/// RTT and per-direction queuing from timestamped ping exchanges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PongFigures {
    rtt: [u32; 3],
    up_queue: [u32; 2],
    down_queue: [u32; 2],
}

fn pong_figures(samples: &[PongSample]) -> Option<PongFigures> {
    if samples.is_empty() {
        return None;
    }
    let up: Vec<i64> = samples
        .iter()
        .map(|s| s.server_us as i64 - s.client_tx_us as i64)
        .collect();
    let down: Vec<i64> = samples
        .iter()
        .map(|s| s.client_rx_us as i64 - s.server_us as i64)
        .collect();
    let rtt: Vec<i64> = samples
        .iter()
        .map(|s| s.client_rx_us.saturating_sub(s.client_tx_us) as i64)
        .collect();
    // Excess over the minimum: the unknown clock offset cancels out.
    let excess = |v: &[i64]| {
        let min = *v.iter().min().expect("not empty");
        let sum: i64 = v.iter().map(|x| x - min).sum();
        let max = v.iter().map(|x| x - min).max().unwrap_or(0);
        [clamp(sum / v.len() as i64), clamp(max)]
    };
    let rtt_sum: i64 = rtt.iter().sum();
    Some(PongFigures {
        rtt: [
            clamp(*rtt.iter().min().expect("not empty")),
            clamp(rtt_sum / rtt.len() as i64),
            clamp(*rtt.iter().max().expect("not empty")),
        ],
        up_queue: excess(&up),
        down_queue: excess(&down),
    })
}

fn clamp(v: i64) -> u32 {
    v.clamp(0, NA as i64 - 1) as u32
}

/// Device buffer duration in µs, from the block size and the device rate.
fn block_us(block: u32, rate: u32) -> u32 {
    if block == 0 || rate == 0 {
        NA
    } else {
        (block as u64 * 1_000_000 / rate as u64) as u32
    }
}

/// Wait of the first sample of a network frame for the rest of it, when the device
/// delivers smaller blocks than a frame (µs); [`NA`] if the block is unknown.
fn pack_us(block: u32, rate: u32) -> u32 {
    if block == 0 || rate == 0 {
        return NA;
    }
    let block_48k = block as u64 * SAMPLE_RATE as u64 / rate as u64;
    (FRAME_SIZE as u64).saturating_sub(block_48k) as u32 * 1_000_000 / SAMPLE_RATE
}

/// Runs the diagnosis (blocks for about [`DURATION`] + 1 s).
pub fn run(mut h: DiagHandle) -> Result<LatencyReport> {
    let token = h.sender.token;
    let collector = &h.stats.diag;
    if let Ok(mut p) = collector.pongs.lock() {
        p.clear();
        p.reserve(crate::net::DIAG_MAX_PONGS);
    }
    if let Ok(mut s) = collector.server.lock() {
        *s = None;
    }
    collector.active.store(true, Ordering::Relaxed);
    let base = h.jitter.lock().map(|jb| jb.stats()).unwrap_or_default();
    h.sender.send(&Packet::DiagRequest { token, start: true });

    let lan = h.server_ip.map(|ip| {
        std::thread::spawn(move || nmp_netprobe::first_hop(ip, LAN_PROBES, LAN_PROBE_EVERY))
    });

    let start = Instant::now();
    let mut depth_sum = 0u64;
    let mut depth_n = 0u64;
    while start.elapsed() < DURATION {
        h.sender.send(&Packet::Ping {
            token,
            client_time_us: now_us(),
            last_rtt_us: h.stats.rtt_us.load(Ordering::Relaxed),
            down_mode: h.stats.down_mode.load(Ordering::Relaxed),
            flags: h.stats.ping_flags(),
            input_gains: [0, 1].map(|t| gain_to_wire(h.controls.input_gain_db(t))),
            gain_ack: h.stats.gain_ack.load(Ordering::Relaxed),
            instruments: h.stats.instruments(),
        });
        if let Ok(jb) = h.jitter.lock() {
            depth_sum += jb.depth() as u64;
            depth_n += 1;
        }
        std::thread::sleep(PING_EVERY);
    }
    // Let the last pongs come back.
    std::thread::sleep(Duration::from_millis(200));
    collector.active.store(false, Ordering::Relaxed);

    let mut server = None;
    for _ in 0..FETCH_TRIES {
        h.sender.send(&Packet::DiagRequest {
            token,
            start: false,
        });
        let until = Instant::now() + FETCH_WAIT;
        while server.is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
            server = collector.server.lock().ok().and_then(|s| *s);
        }
        if server.is_some() {
            break;
        }
    }
    let Some(server) = server else {
        bail!("the server did not answer the diagnosis request");
    };

    let pongs = collector
        .pongs
        .lock()
        .map(|p| p.clone())
        .unwrap_or_default();
    let figures = pong_figures(&pongs);
    let (lan_avg, lan_max) = match lan.map(|t| t.join()) {
        Some(Ok(Ok(FirstHop::Measured(s)))) if s.received > 0 => (s.avg_us, s.max_us),
        Some(Ok(Err(e))) => {
            tracing::warn!("first-hop probe failed: {e}");
            (NA, NA)
        }
        _ => (NA, NA),
    };
    let (now, drift_ppm) = h
        .jitter
        .lock()
        .map(|jb| (jb.stats(), ppm_to_wire(jb.drift_ppm())))
        .unwrap_or((Default::default(), NA));
    let delta = |a: u64, b: u64| a.saturating_sub(b).min(NA as u64 - 1) as u32;
    let (in_block, out_block) = h.controls.device_blocks();
    let (in_lat, out_lat) = h.controls.device_latencies();
    let info = h.info.as_ref();
    let in_rate = info.map_or(SAMPLE_RATE, |i| i.input_rate);
    let out_rate = info.map_or(SAMPLE_RATE, |i| i.output_rate);
    // The driver figure includes the buffer; without timestamps, the buffer alone.
    let device = |lat: u32, block: u32, rate: u32| {
        if lat > 0 {
            lat
        } else {
            block_us(block, rate)
        }
    };
    let jb_us = if depth_n > 0 {
        // The average frame waits half a frame less than the average depth.
        let depth = depth_sum as f64 / depth_n as f64;
        ((depth - 0.5).max(0.0) * FRAME_DURATION_US as f64) as u32
    } else {
        NA
    };
    let client = ClientDiag {
        low_latency_host: info.is_some_and(|i| is_low_latency_host(&i.host)) as u32,
        resampling: info.is_some_and(StreamInfo::resampling) as u32,
        input_us: device(in_lat, in_block, in_rate),
        pack_us: pack_us(in_block, in_rate),
        output_us: device(out_lat, out_block, out_rate),
        send_us: h.stats.send_us.load(Ordering::Relaxed),
        lan_rtt_avg_us: lan_avg,
        lan_rtt_max_us: lan_max,
        rtt_min_us: figures.map_or(NA, |f| f.rtt[0]),
        rtt_avg_us: figures.map_or(NA, |f| f.rtt[1]),
        rtt_max_us: figures.map_or(NA, |f| f.rtt[2]),
        up_queue_avg_us: figures.map_or(NA, |f| f.up_queue[0]),
        up_queue_max_us: figures.map_or(NA, |f| f.up_queue[1]),
        down_queue_avg_us: figures.map_or(NA, |f| f.down_queue[0]),
        down_queue_max_us: figures.map_or(NA, |f| f.down_queue[1]),
        rx_jitter_us: h.stats.rx_jitter_us.load(Ordering::Relaxed),
        jb_us,
        received: delta(now.received, base.received),
        lost: delta(now.lost, base.lost),
        late: delta(now.late, base.late),
        underruns: delta(now.underruns, base.underruns),
        recovered: delta(now.recovered, base.recovered),
        drift_ppm,
    };
    let report = LatencyReport { client, server };
    let mut bytes = Vec::with_capacity(LatencyReport::WIRE_LEN);
    report.encode(&mut bytes);
    h.sender.send(&Packet::DiagResult {
        token,
        report: &bytes,
    });
    Ok(report)
}

/// Text rendering for the CLI.
pub fn print(report: &LatencyReport) {
    let a = report.analyze();
    println!(
        "\nLatency diagnosis: ~{:.1} ms mouth-to-ear through the server",
        a.total_us as f64 / 1000.0
    );
    println!(
        "Link: uplink {} ({:.1} % loss), downlink {} ({:.1} % loss)\n",
        a.up_codec, a.up_loss_pct, a.down_codec, a.down_loss_pct
    );
    for s in &a.stages {
        let arrow = if s.path == Path::Up { "->" } else { "<-" };
        let value = s.us.map_or("      -".to_owned(), |us| {
            format!("{:7.2}", us as f64 / 1000.0)
        });
        let mark = if s.warn { "  <== check" } else { "" };
        println!("  {arrow} {:<34} {value} ms{mark}", s.name);
    }
    println!();
    for f in &a.findings {
        println!("  * {f}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_packing_waits_only_for_blocks_smaller_than_a_frame() {
        assert_eq!(pack_us(FRAME_SIZE as u32, SAMPLE_RATE), 0);
        assert_eq!(pack_us(2 * FRAME_SIZE as u32, SAMPLE_RATE), 0);
        assert_eq!(
            pack_us(FRAME_SIZE as u32 / 2, SAMPLE_RATE),
            FRAME_DURATION_US as u32 / 2
        );
        assert_eq!(pack_us(0, SAMPLE_RATE), NA);
    }

    #[test]
    fn queuing_is_split_per_direction_whatever_the_clock_offset() {
        // Server clock 1 s ahead; 5 ms one way each direction, then 8 ms of extra
        // queuing on the uplink only for the second ping.
        let s = |tx: u64, up: u64, down: u64| PongSample {
            client_tx_us: tx,
            server_us: tx + up + 1_000_000,
            client_rx_us: tx + up + down,
        };
        let f = pong_figures(&[s(0, 5_000, 5_000), s(50_000, 13_000, 5_000)]).unwrap();
        assert_eq!(f.rtt, [10_000, 14_000, 18_000]);
        assert_eq!(f.up_queue, [4_000, 8_000]);
        assert_eq!(f.down_queue, [0, 0]);
        assert_eq!(pong_figures(&[]), None);
    }
}
