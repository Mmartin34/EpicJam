//! nmp-client: lightweight musician client.
//!
//! Subcommands:
//! - `devices`: list audio devices.
//! - `run`:     play with the band (capture instrument, play back the server mix).
//! - `probe`:   headless network/server latency measurement (no audio hardware needed).

mod audio;
mod net;
mod probe;

use anyhow::Result;
use clap::{Parser, Subcommand};
use net::{spawn_pinger, spawn_receiver, AudioSender, Connection, NetStats};
use nmp_core::audio::{FRAME_DURATION_MS, FRAME_SIZE};
use nmp_core::jitter::JitterBuffer;
use nmp_core::protocol::FLAG_SELF_MONITOR;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing_subscriber::EnvFilter;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Client jitter buffer capacity (frames): max reorder window.
const JITTER_CAPACITY: usize = 64;

#[derive(Parser)]
#[command(name = "nmp-client", version, about = "EpicJam musician client")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List audio input/output devices.
    Devices,
    /// Join a session and play.
    Run(RunArgs),
    /// Measure network + server latency without audio hardware.
    Probe(ProbeArgs),
}

#[derive(clap::Args)]
struct RunArgs {
    /// Server UDP address, e.g. jam.example.com:7400
    #[arg(long, short)]
    server: String,
    /// Name displayed in the web panel.
    #[arg(long, short, default_value = "musician")]
    name: String,
    /// Input device (substring of its name). Default device if omitted.
    #[arg(long)]
    input_device: Option<String>,
    /// Output device (substring of its name). Default device if omitted.
    #[arg(long)]
    output_device: Option<String>,
    /// Input channel carrying the instrument (0-based).
    #[arg(long, default_value_t = 0)]
    input_channel: usize,
    /// Audio device buffer in frames. Lower = less latency, more risk of glitches. 0 = driver default.
    #[arg(long, default_value_t = 128)]
    buffer: u32,
    /// Client jitter buffer target in frames (1 frame = 2.67 ms).
    #[arg(long, default_value_t = 2)]
    jitter_frames: u32,
    /// Linear input gain.
    #[arg(long, default_value_t = 1.0)]
    input_gain: f32,
    /// Software local monitoring level (0 = off). Prefer your interface's direct monitoring.
    #[arg(long, default_value_t = 0.0)]
    local_monitor: f32,
    /// Send a 440 Hz test tone instead of the input signal.
    #[arg(long)]
    test_tone: bool,
    /// Ask the server to include your own signal in your mix.
    #[arg(long)]
    self_monitor: bool,
}

#[derive(clap::Args)]
struct ProbeArgs {
    /// Server UDP address, e.g. jam.example.com:7400
    #[arg(long, short)]
    server: String,
    /// Probe duration in seconds.
    #[arg(long, default_value_t = 10)]
    seconds: u64,
    /// Interval between pulses in milliseconds (must exceed the expected round trip).
    #[arg(long, default_value_t = 250)]
    pulse_ms: u64,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let shutdown = Arc::new(AtomicBool::new(false));
    {
        let flag = shutdown.clone();
        ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))?;
    }

    match Cli::parse().command {
        Command::Devices => audio::list_devices(),
        Command::Run(args) => run(args, shutdown),
        Command::Probe(args) => {
            let conn = Connection::connect(
                &args.server,
                "latency-probe",
                FLAG_SELF_MONITOR,
                CONNECT_TIMEOUT,
            )?;
            let opts = probe::ProbeOptions {
                duration: Duration::from_secs(args.seconds),
                pulse_interval: Duration::from_millis(args.pulse_ms),
            };
            let result = probe::run(&conn, &opts, shutdown);
            conn.bye();
            result
        }
    }
}

fn run(args: RunArgs, shutdown: Arc<AtomicBool>) -> Result<()> {
    let flags = if args.self_monitor {
        FLAG_SELF_MONITOR
    } else {
        0
    };
    let conn = Connection::connect(&args.server, &args.name, flags, CONNECT_TIMEOUT)?;
    let stats = Arc::new(NetStats::default());
    let jitter = Arc::new(Mutex::new(JitterBuffer::new(
        FRAME_SIZE,
        JITTER_CAPACITY,
        args.jitter_frames,
    )));

    let rx = spawn_receiver(&conn, jitter.clone(), stats.clone(), shutdown.clone())?;
    let ping = spawn_pinger(&conn, stats.clone(), shutdown.clone())?;

    let opts = audio::AudioOptions {
        input_device: args.input_device,
        output_device: args.output_device,
        input_channel: args.input_channel,
        buffer_frames: (args.buffer > 0).then_some(args.buffer),
        input_gain: args.input_gain,
        local_monitor: args.local_monitor,
        test_tone: args.test_tone,
    };
    let sender = AudioSender::new(&conn, stats.clone())?;
    let streams = audio::start(&opts, sender, jitter.clone())?;
    println!("Connected as #{}. Press Ctrl+C to leave.", conn.client_id);

    // Status line once per second; the real work happens in the audio/network threads.
    while !shutdown.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_secs(1));
        let rtt = stats.rtt_us.load(Ordering::Relaxed) as f64 / 1000.0;
        if let Ok(jb) = jitter.lock() {
            let s = jb.stats();
            println!(
                "RTT {rtt:6.2} ms | jitter buffer {}/{} ({:.1} ms) | lost {} late {} underruns {} dropped {}",
                jb.depth(),
                jb.target_depth(),
                jb.target_depth() as f64 * FRAME_DURATION_MS,
                s.lost,
                s.late,
                s.underruns,
                s.dropped
            );
        }
    }

    drop(streams);
    conn.bye();
    let _ = rx.join();
    let _ = ping.join();
    Ok(())
}
