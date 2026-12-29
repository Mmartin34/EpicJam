//! nmp-client: lightweight musician client.
//!
//! Launched without arguments, it opens the desktop window (`gui`); launched with an
//! `epicjam://` link (the control room's "Open EpicJam" button), it opens the window
//! with the link's server and user filled in (see `launcher`).
//!
//! Subcommands:
//! - `gui`:     desktop window (default).
//! - `devices`: list audio devices.
//! - `run`:     play with the band (capture instrument, play back the server mix).
//! - `diagnose`: same as `run` for a few seconds, then print where the latency goes.
//! - `probe`:   headless network/server latency measurement (no audio hardware needed).
//! - `report`:  write a troubleshooting archive (logs, machine, audio devices).
//! - `version`: version, build time and executable fingerprint.

// Release builds on Windows are GUI-subsystem programs: no console window when the
// client is double-clicked. CLI subcommands re-attach to the terminal (see `console`).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

// First: its `t!` is used by the modules below.
#[macro_use]
mod lang;

#[cfg(windows)]
mod asio_drivers;
mod audio;
mod build_info;
mod captured_amp;
mod console;
mod diag;
#[cfg(target_os = "linux")]
mod forced_quantum;
mod gui;
mod hear;
mod history;
mod instrument_pictures;
mod launcher;
mod net;
mod playback;
mod practice;
mod probe;
mod rt;
mod session;
mod support;
mod tuner;

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use net::Connection;
use nmp_core::instrument::Instrument;
use nmp_core::protocol::{FLAG_MONO_MIX, FLAG_SELF_MONITOR, FLAG_SPLIT_TRACKS};
use session::{LocalClickState, Session};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Playing time before a `diagnose` measurement, so buffers reach their steady state.
const DIAGNOSE_SETTLE: Duration = Duration::from_secs(2);

#[derive(Parser)]
#[command(name = "nmp-client", version = nmp_core::VERSION, about = "EpicJam musician client")]
struct Cli {
    /// Defaults to `gui` when omitted (e.g. launched by double-click).
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Open the desktop window (default).
    Gui,
    /// List audio input/output devices.
    Devices,
    /// Join a session and play.
    Run(RunArgs),
    /// Join with the same options as `run`, measure for a few seconds and print the
    /// latency of each stage (sound card, local link, internet, server...).
    Diagnose(RunArgs),
    /// Measure network + server latency without audio hardware.
    Probe(ProbeArgs),
    /// Write a troubleshooting archive (log files, machine, audio devices) to send to
    /// whoever helps you.
    Report {
        /// Folder of the archive. Default: your Downloads folder.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
    },
    /// Print version, build time and fingerprint (compare with the server's download page).
    Version,
}

#[derive(clap::Args)]
struct RunArgs {
    /// Server UDP address, e.g. jam.example.com (port 7400 if omitted) or jam.example.com:7400
    #[arg(long, short)]
    server: String,
    #[command(flatten)]
    credentials: Credentials,
    /// Audio host / driver API (e.g. ASIO, WASAPI). Defaults to ASIO when a driver is installed.
    #[arg(long)]
    host: Option<String>,
    /// Input device (substring of its name). Default device if omitted.
    #[arg(long)]
    input_device: Option<String>,
    /// Output device (substring of its name). Default device if omitted.
    #[arg(long)]
    output_device: Option<String>,
    /// Input channel carrying the instrument (0-based).
    #[arg(long, default_value_t = 0)]
    input_channel: usize,
    /// Second input channel (0-based) for `--stereo-input` / `--split-tracks`.
    /// Default: the channel after `--input-channel`.
    #[arg(long)]
    input_channel_2: Option<usize>,
    /// Send the two channels as a stereo pair (keyboards, stereo effects; doubles
    /// the uplink to ~1.6 Mbit/s).
    #[arg(long, conflicts_with = "split_tracks")]
    stereo_input: bool,
    /// Send the two channels as two separate tracks (e.g. voice + guitar), each with
    /// its own fader and pan on the server. Same uplink as `--stereo-input`.
    #[arg(long)]
    split_tracks: bool,
    /// Audio device buffer in frames. Lower = less latency, more risk of glitches. 0 = driver default.
    #[arg(long, default_value_t = 128)]
    buffer: u32,
    /// Client jitter buffer target in frames (1 frame = 1.33 ms). With the automatic
    /// mode (default), the minimum the buffer shrinks back to.
    #[arg(long, default_value_t = 2)]
    jitter_frames: u32,
    /// Keep the jitter buffer fixed instead of following the late-arrival statistics.
    #[arg(long)]
    no_auto_jitter: bool,
    /// Input gain in dB (-40..+24), also set by a soundcheck (track 1, or the only one).
    #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
    input_gain_db: f32,
    /// Input gain of track 2 in dB (`--split-tracks`).
    #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
    input_gain_db_2: f32,
    /// Software local monitoring level (0 = off). Prefer your interface's direct monitoring.
    #[arg(long, default_value_t = 0.0)]
    local_monitor: f32,
    /// Send a 440 Hz test tone instead of the input signal.
    #[arg(long)]
    test_tone: bool,
    /// Ask the server to include your own signal in your mix.
    #[arg(long)]
    self_monitor: bool,
    /// Linear headphones level (mix + local monitor).
    #[arg(long, default_value_t = 1.0)]
    output_gain: f32,
    /// Play the server metronome as is instead of the latency-compensated local click
    /// (by default the click is played here, ahead of time, so that your playing
    /// reaches the server exactly on the beat).
    #[arg(long)]
    no_local_click: bool,
    /// Accepted for compatibility: the local click is now the default.
    #[arg(long, hide = true, conflicts_with = "no_local_click")]
    local_click: bool,
    /// Fine tuning of the local click in ms (positive = later, -100..100).
    #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
    click_offset_ms: f32,
    /// Receive the mono fold-down of the band's mix instead of stereo (half the
    /// download: ~0.8 instead of ~1.6 Mbit/s).
    #[arg(long)]
    mono_mix: bool,
    /// Send every frame as it is. By default, after 200 ms below -70 dBFS (not playing),
    /// frames go out as silence frames of a few bytes (no added latency).
    #[arg(long)]
    no_silence_frames: bool,
    /// Instrument shown on your strip(s) of the server console, e.g. `voice` or, with
    /// `--split-tracks`, `voice,acoustic-guitar`. Keys: voice, electric-guitar,
    /// acoustic-guitar, bass, guitar-voice, drums, kick-drum, snare-drum, toms,
    /// overheads, percussion, piano, keyboard, saxophone, brass, strings, winds, electronics, other.
    #[arg(long, value_delimiter = ',', num_args = 1..=2, value_parser = parse_instrument)]
    instrument: Vec<Instrument>,
}

fn parse_instrument(key: &str) -> Result<Instrument, String> {
    Instrument::from_key(key).ok_or_else(|| format!("unknown instrument '{key}'"))
}

/// Account created by the server admin (Users page).
#[derive(clap::Args)]
struct Credentials {
    /// User name (also displayed in the mixer).
    #[arg(long, short, alias = "name")]
    user: String,
    /// Password. Prefer the NMP_PASSWORD environment variable: command lines are visible
    /// to other processes and saved in shell history.
    #[arg(long, env = "NMP_PASSWORD", hide_env_values = true)]
    password: String,
}

#[derive(clap::Args)]
struct ProbeArgs {
    /// Server UDP address, e.g. jam.example.com (port 7400 if omitted) or jam.example.com:7400
    #[arg(long, short)]
    server: String,
    #[command(flatten)]
    credentials: Credentials,
    /// Probe duration in seconds.
    #[arg(long, default_value_t = 10)]
    seconds: u64,
    /// Interval between pulses in milliseconds (must exceed the expected round trip).
    #[arg(long, default_value_t = 250)]
    pulse_ms: u64,
}

fn main() -> Result<()> {
    // The copy that looks for the ASIO drivers: before the log file, which is the client's.
    #[cfg(windows)]
    {
        let mut args = std::env::args().skip(1);
        if args.next().as_deref() == Some(asio_drivers::CHILD_ARG) {
            return asio_drivers::child(args.next().as_deref());
        }
    }
    // Before any thread starts: the environment is not safe to change afterwards.
    #[cfg(target_os = "linux")]
    let session_quantum = audio::take_pipewire_quantum();
    // A link opened from the browser comes alone: the window, without a console.
    let link = std::env::args()
        .nth(1)
        .filter(|a| std::env::args_os().len() == 2 && launcher::is_link(a));
    // Any other argument means CLI use (subcommand, --help...): print to the calling terminal.
    if link.is_none() && std::env::args_os().len() > 1 {
        console::attach_parent_console();
    }
    let command = if link.is_some() {
        Command::Gui
    } else {
        Cli::parse().command.unwrap_or(Command::Gui)
    };
    if matches!(command, Command::Version) {
        println!("EpicJam client {}", build_info::summary());
        return Ok(());
    }
    let previous_crashed = support::init_logging();
    tracing::info!("EpicJam client {}", build_info::summary());
    #[cfg(target_os = "linux")]
    {
        match session_quantum {
            Some((value, Some(_))) => tracing::info!(
                ?value,
                "PIPEWIRE_QUANTUM only used as the driver default buffer"
            ),
            Some((value, None)) => {
                tracing::warn!(?value, "PIPEWIRE_QUANTUM ignored: not a number of frames");
            }
            None => {}
        }
        forced_quantum::restore_left_over();
    }
    let invite = link.as_deref().and_then(|l| {
        let invite = launcher::parse(l);
        if invite.is_none() {
            tracing::warn!("ignored an invalid epicjam:// link");
        }
        invite
    });
    let result = run_command(command, previous_crashed, invite);
    if let Err(e) = &result {
        tracing::error!("{e:#}");
    }
    nmp_support::logs::mark_clean_exit();
    result
}

fn run_command(
    command: Command,
    previous_crashed: bool,
    invite: Option<launcher::Invite>,
) -> Result<()> {
    if matches!(command, Command::Gui) {
        // The window handles its own lifecycle; no Ctrl+C handler needed.
        if let Err(e) = gui::run(previous_crashed, invite) {
            tracing::error!("{e:#}");
            nmp_support::logs::mark_clean_exit();
            console::report_fatal(&format!("{e:#}"));
            std::process::exit(1);
        }
        return Ok(());
    }

    let shutdown = Arc::new(AtomicBool::new(false));
    {
        let flag = shutdown.clone();
        ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))?;
    }

    match command {
        Command::Gui | Command::Version => unreachable!("handled above"),
        Command::Devices => audio::list_devices(),
        Command::Report { out } => {
            let audio = audio::describe_all_devices();
            let path = support::write_report(&[("audio.txt", audio)], out.as_deref())?;
            println!("Troubleshooting archive written: {}", path.display());
            Ok(())
        }
        Command::Run(args) => run(args, shutdown),
        Command::Diagnose(args) => {
            let session = start_session(args)?;
            std::thread::sleep(DIAGNOSE_SETTLE);
            println!(
                "Measuring for {} s (the session keeps playing)...",
                diag::DURATION.as_secs()
            );
            let report = diag::run(session.diag_handle()?)?;
            diag::print(&report);
            drop(session);
            Ok(())
        }
        Command::Probe(args) => {
            let conn = Connection::connect(
                &args.server,
                &args.credentials.user,
                &args.credentials.password,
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

/// Connects and starts audio + network threads (shared by `run` and `diagnose`).
fn start_session(args: RunArgs) -> Result<Session> {
    let input_mode = if args.split_tracks {
        audio::InputMode::Split
    } else if args.stereo_input {
        audio::InputMode::Stereo
    } else {
        audio::InputMode::Mono
    };
    let mut flags = 0;
    if args.self_monitor {
        flags |= FLAG_SELF_MONITOR;
    }
    if input_mode == audio::InputMode::Split {
        flags |= FLAG_SPLIT_TRACKS;
    }
    if args.mono_mix {
        flags |= FLAG_MONO_MIX;
    }
    let mut opts = audio::AudioOptions {
        host: args.host,
        input_device: args.input_device,
        output_device: args.output_device,
        input_channel: args.input_channel,
        input_channel_2: args.input_channel_2.unwrap_or(args.input_channel + 1),
        input_mode,
        mixer: Vec::new(),
        buffer_frames: (args.buffer > 0).then_some(args.buffer),
    };
    audio::check_driver(&mut opts)?;
    let conn = Connection::connect(
        &args.server,
        &args.credentials.user,
        &args.credentials.password,
        flags,
        CONNECT_TIMEOUT,
    )?;
    let controls = Arc::new(audio::AudioControls::new(
        [args.input_gain_db, args.input_gain_db_2],
        args.local_monitor,
        args.test_tone,
    ));
    controls.set_output_gain(args.output_gain);
    let (local_click, click_offset_ms, mono_mix) =
        (!args.no_local_click, args.click_offset_ms, args.mono_mix);
    let instruments = [0, 1].map(|t| args.instrument.get(t).copied().unwrap_or_default());
    let session = Session::start(
        conn,
        &opts,
        controls,
        args.jitter_frames,
        !args.no_auto_jitter,
    )?;
    session.set_local_click(local_click, click_offset_ms);
    session.set_mono_mix(mono_mix);
    // Everything at 0 dB. The server only tells those who ask who plays, and that an admin
    // muted them: once is not enough, a packet may be lost.
    session.set_hear(&hear::HearPrefs::default(), args.self_monitor);
    session.set_silence_frames(!args.no_silence_frames);
    session.set_instruments(instruments);
    if let Some(i) = session.stream_info() {
        println!(
            "Audio: {} | in '{}' @ {} Hz | out '{}' @ {} Hz{}",
            i.host,
            i.input,
            i.input_rate,
            i.output,
            i.output_rate,
            if i.resampling() {
                " (resampled to 48 kHz)"
            } else {
                ""
            }
        );
    }
    println!(
        "Connected as {} (session #{} on the server).",
        args.credentials.user,
        session.client_id()
    );
    Ok(session)
}

fn run(args: RunArgs, shutdown: Arc<AtomicBool>) -> Result<()> {
    let session = start_session(args)?;
    println!("Press Ctrl+C to leave.");
    let mut history = history::History::default();
    // Status line once per second; the real work happens in the audio/network threads.
    while !shutdown.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_secs(1));
        let s = session.status();
        if let Some(window) = history.update(Instant::now(), s.totals()) {
            log_dropout_window(window, &s);
        }
        if let Some(e) = s.audio_error {
            // Close the driver cleanly right away (drop) instead of streaming on.
            drop(session);
            bail!("{e}. Session closed; reconnect to restart the audio.");
        }
        if let Some(why) = s.closed {
            drop(session);
            bail!("{why}. Session closed.");
        }
        println!(
            "{}RTT {:6.2} ms | {} | link up {} down {} | jitter buffer {}/{} ({:.1} ms{}) | dropouts {} in {} s | lost {} late {} underruns {} recovered {} dropped {}{}",
            if s.muted_by_admin {
                "MUTED BY AN ADMIN | "
            } else {
                ""
            },
            s.rtt_ms.unwrap_or(0.0),
            if s.stereo { "stereo" } else { "mono" },
            s.up_codec,
            s.down_codec,
            s.jb_depth,
            s.jb_target,
            s.jb_target_ms(),
            if s.jb_auto { ", auto" } else { "" },
            history.recent(history::WINDOW_S),
            history::WINDOW_S,
            s.jitter.lost,
            s.jitter.late,
            s.jitter.underruns,
            s.jitter.recovered,
            s.jitter.dropped,
            match s.local_click {
                LocalClickState::Off => String::new(),
                LocalClickState::Waiting => " | local click: waiting for the server".into(),
                LocalClickState::MetronomeOff => " | local click: metronome off".into(),
                LocalClickState::Playing { lead_ms } =>
                    format!(" | local click {lead_ms:.1} ms ahead"),
            }
        );
        if let Some((info, _)) = s
            .soundcheck
            .filter(|(_, age)| *age < Duration::from_secs(2))
        {
            println!(
                "Soundcheck: {}",
                session::soundcheck_text(&info).join(" | ")
            );
        }
    }
    // Dropping the session stops audio, sends Bye and joins the network threads.
    drop(session);
    Ok(())
}

/// Logs a [`history::WINDOW_S`] window that had dropouts, with what explains them:
/// the log then shows when the audio broke up, not just a total at the end.
pub(crate) fn log_dropout_window(dropouts: u64, s: &session::SessionStatus) {
    if dropouts == 0 {
        return;
    }
    tracing::warn!(
        dropouts,
        window_s = history::WINDOW_S,
        rtt_ms = s.rtt_ms.unwrap_or(0.0),
        jb_target = s.jb_target,
        jb_depth = s.jb_depth,
        lost_total = s.jitter.lost,
        late_total = s.jitter.late,
        underruns_total = s.jitter.underruns,
        up = s.up_codec,
        down = s.down_codec,
        "dropouts"
    );
}
