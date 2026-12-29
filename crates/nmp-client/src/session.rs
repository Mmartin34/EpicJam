//! A live jam session: audio streams + network threads for one connection.
//!
//! Shared by the CLI (`run`) and the GUI so both drive exactly the same pipeline.
//! Dropping the session stops audio, says goodbye to the server and joins threads.

use crate::audio::{self, AudioControls, AudioOptions, AudioStreams, StreamInfo};
use crate::diag::DiagHandle;
use crate::hear::HearPrefs;
use crate::history::Totals;
use crate::net::{
    now_us, spawn_pinger, spawn_receiver, AudioSender, Band, Connection, HearChoice, NetStats,
};
use crate::playback::{self, JitterHandle};
use crate::tuner::Tuner;
use anyhow::Result;
use nmp_core::audio::{FRAME_DURATION_MS, FRAME_SIZE};
use nmp_core::hear::{Source, BAND_YOU_ARE_MUTED};
use nmp_core::instrument::Instrument;
use nmp_core::jitter::{JitterBuffer, JitterStats};
use nmp_core::protocol::{
    closed_reason_text, gain_from_wire, gain_to_wire, SoundcheckInfo, GAIN_UNCHANGED,
};
use nmp_core::tuner::TunerMode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Client jitter buffer capacity (frames, ~170 ms): max reorder window.
const JITTER_CAPACITY: usize = 128;
/// Upper bound of the automatic jitter buffer (frames, 32 ms).
pub const AUTO_JITTER_MAX: u32 = 24;
/// No mix for this long ends the session (the server drops a silent client after 5 s
/// by default, so it is gone by then).
const LINK_LOST_AFTER: Duration = Duration::from_secs(10);

/// A server that knows the personal mixes tells the band about 10 times a second. Without
/// any news for this long after the first request, it is an older one.
const BAND_EXPECTED_WITHIN: Duration = Duration::from_secs(3);

/// Snapshot of the session state for display.
#[derive(Debug, Clone)]
pub struct SessionStatus {
    pub client_id: u16,
    pub rtt_ms: Option<f64>,
    pub jb_depth: u32,
    pub jb_target: u32,
    /// Jitter buffer target follows the late-arrival statistics (the set target is
    /// then the minimum).
    pub jb_auto: bool,
    /// Server clock vs the sound card's, as compensated (ppm).
    pub drift_ppm: f64,
    /// The server sends a stereo mix.
    pub stereo: bool,
    pub jitter: JitterStats,
    pub tx_packets: u64,
    pub rx_packets: u64,
    /// Audio bytes sent / received since the start.
    pub tx_bytes: u64,
    pub rx_bytes: u64,
    /// Frames sent / received as silence frames since the start.
    pub tx_silent: u64,
    pub rx_silent: u64,
    /// Time since the last mix packet; `None` if nothing was received yet.
    pub since_last_rx: Option<Duration>,
    /// Link modes in use (see `nmp_core::link`): what we send / what we receive.
    pub up_codec: &'static str,
    pub down_codec: &'static str,
    /// Fatal audio driver error: the caller must drop the session (see
    /// `AudioControls::stream_error`).
    pub audio_error: Option<String>,
    /// The server ended the session (kick, blocked account, server stopped...) or
    /// stopped answering: the caller must drop the session and show this.
    pub closed: Option<String>,
    pub local_click: LocalClickState,
    /// An admin muted this musician: nobody hears them.
    pub muted_by_admin: bool,
    /// Last soundcheck news from the server and its age.
    pub soundcheck: Option<(SoundcheckInfo, Duration)>,
}

/// What the latency-compensated local click is doing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LocalClickState {
    Off,
    /// Asked for, but no beat grid from the server yet (or a server without it).
    Waiting,
    /// The server's metronome is off: nothing to play.
    MetronomeOff,
    /// Playing, heard this long before the server's beat (ms).
    Playing {
        lead_ms: f64,
    },
}

impl SessionStatus {
    pub fn jb_target_ms(&self) -> f64 {
        self.jb_target as f64 * FRAME_DURATION_MS
    }

    /// Frames played as concealment (lost or not there in time).
    pub fn dropouts(&self) -> u64 {
        self.jitter.underruns + self.jitter.lost
    }

    pub fn totals(&self) -> Totals {
        Totals {
            dropouts: self.dropouts(),
            tx_bytes: self.tx_bytes,
            rx_bytes: self.rx_bytes,
        }
    }
}

pub struct Session {
    conn: Connection,
    stats: Arc<NetStats>,
    jitter: JitterHandle,
    shutdown: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    streams: Option<AudioStreams>,
    tuner: Option<Tuner>,
    controls: Arc<AudioControls>,
    started: Instant,
}

impl Session {
    /// Starts audio and network threads on an accepted connection.
    ///
    /// Must be called on the thread that will own the session: cpal streams are not
    /// `Send` on every platform.
    pub fn start(
        conn: Connection,
        audio_opts: &AudioOptions,
        controls: Arc<AudioControls>,
        jitter_frames: u32,
        auto_jitter: bool,
    ) -> Result<Self> {
        // Frames are stored as interleaved stereo (see `net::FrameSink`).
        let mut jb = JitterBuffer::new(2 * FRAME_SIZE, 2, JITTER_CAPACITY, jitter_frames);
        jb.set_adaptive(auto_jitter.then(|| auto_range(jitter_frames)));
        // The audio callback owns the buffer: no lock on the real-time path.
        let (feed, player, jitter) = playback::split(jb, 2 * JITTER_CAPACITY);
        let mut session = Self {
            conn,
            stats: Arc::new(NetStats::default()),
            jitter,
            shutdown: Arc::new(AtomicBool::new(false)),
            threads: Vec::new(),
            streams: None,
            tuner: None,
            controls: controls.clone(),
            started: Instant::now(),
        };
        // From here on, any error drops `session`, which cleans up what was started.
        session.threads.push(spawn_receiver(
            &session.conn,
            feed,
            session.stats.clone(),
            session.shutdown.clone(),
            {
                // Soundcheck: applied like the user's own Input gain.
                let controls = controls.clone();
                move |gains: [i16; 2]| {
                    for (track, g) in gains.into_iter().enumerate() {
                        if g != GAIN_UNCHANGED {
                            controls.set_input_gain_db(track, gain_from_wire(g));
                        }
                    }
                }
            },
        )?);
        session.threads.push(spawn_pinger(
            &session.conn,
            session.stats.clone(),
            session.shutdown.clone(),
            {
                let jitter = session.jitter.clone();
                move || jitter.view().stats.loss_events()
            },
            {
                let controls = controls.clone();
                move || [0, 1].map(|t| gain_to_wire(controls.input_gain_db(t)))
            },
        )?);
        let sender = AudioSender::new(
            &session.conn,
            session.stats.clone(),
            audio_opts.input_mode.two_channels(),
        )?;
        controls.clear_stream_error();
        let mut streams = audio::start(
            audio_opts,
            controls.clone(),
            Some(sender),
            player,
            session.stats.clone(),
        )?;
        let (tuner, input_rate) = (streams.tuner.take(), streams.info.input_rate);
        session.streams = Some(streams);
        if let Some(samples) = tuner {
            session.tuner = Some(Tuner::spawn(samples, input_rate, controls)?);
        }
        tracing::info!(
            client_id = session.conn.client_id,
            input_mode = ?audio_opts.input_mode,
            jitter_frames,
            auto_jitter,
            "session started"
        );
        Ok(session)
    }

    pub fn client_id(&self) -> u16 {
        self.conn.client_id
    }

    /// Host, devices and sample rates actually opened.
    pub fn stream_info(&self) -> Option<&StreamInfo> {
        self.streams.as_ref().map(|s| &s.info)
    }

    /// Everything a latency diagnosis needs, movable to a helper thread.
    pub fn diag_handle(&self) -> Result<DiagHandle> {
        Ok(DiagHandle {
            sender: self.conn.packet_sender()?,
            stats: self.stats.clone(),
            jitter: self.jitter.clone(),
            controls: self.controls.clone(),
            info: self.stream_info().cloned(),
            server_ip: self.conn.server_ip(),
        })
    }

    /// Changes the local jitter buffer target (frames) while playing; in automatic
    /// mode it becomes the minimum the buffer may shrink back to.
    pub fn set_jitter_target(&self, frames: u32, auto: bool) {
        self.jitter
            .set_target(frames, auto.then(|| auto_range(frames)));
    }

    pub fn status(&self) -> SessionStatus {
        let jb = self.jitter.view();
        let (jb_depth, jb_target, jb_auto, jitter, drift_ppm) =
            (jb.depth, jb.target, jb.auto, jb.stats, jb.drift_ppm);
        let rtt_us = self.stats.rtt_us.load(Ordering::Relaxed);
        let rx_packets = self.stats.rx_packets.load(Ordering::Relaxed);
        let since_last_rx = (rx_packets > 0).then(|| {
            let last = self.stats.last_rx_us.load(Ordering::Relaxed);
            Duration::from_micros(now_us().saturating_sub(last))
        });
        SessionStatus {
            client_id: self.conn.client_id,
            rtt_ms: (rtt_us > 0).then_some(rtt_us as f64 / 1000.0),
            jb_depth,
            jb_target,
            jb_auto,
            drift_ppm,
            stereo: self.stats.stereo.load(Ordering::Relaxed),
            jitter,
            tx_packets: self.stats.tx_packets.load(Ordering::Relaxed),
            rx_packets,
            tx_bytes: self.stats.tx_bytes.load(Ordering::Relaxed),
            rx_bytes: self.stats.rx_bytes.load(Ordering::Relaxed),
            tx_silent: self.stats.tx_silent.load(Ordering::Relaxed),
            rx_silent: self.stats.rx_silent.load(Ordering::Relaxed),
            since_last_rx,
            up_codec: self.stats.up_mode().label(),
            down_codec: self.stats.down_mode().label(),
            audio_error: self.controls.stream_error(),
            closed: self.closed(since_last_rx),
            local_click: self.local_click_state(),
            muted_by_admin: self
                .band()
                .is_some_and(|b| b.flags & BAND_YOU_ARE_MUTED != 0),
            soundcheck: self
                .stats
                .soundcheck
                .lock()
                .ok()
                .and_then(|s| *s)
                .map(|info| {
                    let rx = self.stats.soundcheck_rx_us.load(Ordering::Relaxed);
                    (info, Duration::from_micros(now_us().saturating_sub(rx)))
                }),
        }
    }

    /// Why the session is over, if it is: the server's sealed `Closed` notice, or no
    /// mix for [`LINK_LOST_AFTER`] (the server has long dropped the session then: an
    /// older server, a crash or a network cut).
    fn closed(&self, since_last_rx: Option<Duration>) -> Option<String> {
        let reason = self.stats.closed.load(Ordering::Relaxed);
        if reason != 0 {
            return Some(closed_reason_text(reason).to_owned());
        }
        let silent = since_last_rx.unwrap_or_else(|| self.started.elapsed());
        (silent > LINK_LOST_AFTER)
            .then(|| t!("error.link_lost", seconds = LINK_LOST_AFTER.as_secs()))
    }

    /// Personal mix: the volume of each musician and source, for this listener only.
    /// `myself`: also hear oneself come back from the server. Told to the server at once.
    pub fn set_hear(&self, prefs: &HearPrefs, myself: bool) {
        // The local click is played here: the server does not know its volume.
        let click = prefs.source_gains()[Source::Metronome as usize];
        self.stats.click_gain.set(click);
        let choice = HearChoice {
            prefs: prefs.clone(),
            myself,
        };
        if let Ok(mut slot) = self.stats.hear.lock() {
            *slot = Some(choice);
        }
        self.stats.wake_pinger();
    }

    /// Who plays, as last told by the server; `None` until then.
    pub fn band(&self) -> Option<Band> {
        if self.stats.band_rx_us.load(Ordering::Relaxed) == 0 {
            return None;
        }
        self.stats.band.lock().ok().map(|b| b.clone())
    }

    /// This server is too old for personal volumes: it never tells who plays.
    pub fn no_personal_mix(&self) -> bool {
        self.stats.band_rx_us.load(Ordering::Relaxed) == 0
            && self.started.elapsed() > BAND_EXPECTED_WITHIN
    }

    /// Return mix: stereo, or its mono fold-down (half the download). Applied by the
    /// server at the next ping (≤ 0.5 s).
    pub fn set_mono_mix(&self, mono: bool) {
        self.stats.mono_mix.store(mono, Ordering::Relaxed);
    }

    /// Quiet frames sent as silence frames (default) or as they are.
    pub fn set_silence_frames(&self, on: bool) {
        self.stats.no_silence_frames.store(!on, Ordering::Relaxed);
    }

    /// Instrument of each track, shown on the server console. Sent at the next ping.
    pub fn set_instruments(&self, instruments: [Instrument; 2]) {
        for (slot, i) in self.stats.instruments.iter().zip(instruments) {
            slot.store(i.to_wire(), Ordering::Relaxed);
        }
    }

    /// Opens the tuner on an input (mixer strip, else track 0 or 1) or closes it. The
    /// input is not sent to the band while it is tuned.
    pub fn set_tuner(&self, input: Option<usize>, mode: TunerMode) {
        if let Some(t) = &self.tuner {
            t.set(input, mode);
        }
    }

    /// Pitch of the tuned input (Hz); `None` when nothing clear is played.
    pub fn tuner_pitch(&self) -> Option<f32> {
        self.tuner.as_ref().and_then(Tuner::pitch)
    }

    /// Latency-compensated local click on/off, with a fine tuning (ms, + = later).
    /// Takes effect at the next ping (≤ 0.5 s): the server then stops sending its
    /// metronome click to this musician and sends the beat grid instead.
    pub fn set_local_click(&self, on: bool, offset_ms: f32) {
        self.stats.local_click.store(on, Ordering::Relaxed);
        let offset = if offset_ms.is_finite() {
            (offset_ms.clamp(-100.0, 100.0) * 1000.0) as i32
        } else {
            0
        };
        self.stats.click_offset_us.store(offset, Ordering::Relaxed);
    }

    /// Beat of the band's tempo, in ms. Known once the server has told it, which it does
    /// for the local click.
    pub fn beat_ms(&self) -> Option<f32> {
        if !self.stats.local_click.load(Ordering::Relaxed) {
            return None;
        }
        let info = self.stats.click_info.lock().ok().and_then(|i| *i)?;
        Some(info.period_ns as f32 / 1e6)
    }

    fn local_click_state(&self) -> LocalClickState {
        if !self.stats.local_click.load(Ordering::Relaxed) {
            return LocalClickState::Off;
        }
        let age = now_us().saturating_sub(self.stats.click_info_rx_us.load(Ordering::Relaxed));
        let info = self.stats.click_info.lock().ok().and_then(|i| *i);
        match info {
            Some(i) if age < 1_000_000 => {
                if i.enabled {
                    LocalClickState::Playing {
                        lead_ms: self.stats.click_lead_us.load(Ordering::Relaxed) as f64 / 1000.0,
                    }
                } else {
                    LocalClickState::MetronomeOff
                }
            }
            _ => LocalClickState::Waiting,
        }
    }
}

fn auto_range(min: u32) -> (u32, u32) {
    (min, AUTO_JITTER_MAX.max(min))
}

/// What a soundcheck tells this musician, one line each (CLI and GUI).
pub fn soundcheck_text(info: &SoundcheckInfo) -> Vec<String> {
    use nmp_core::loudness::{WARN_CLIP, WARN_LOW, WARN_NO_SIGNAL};
    use nmp_core::protocol::{SOUNDCHECK_CANCELLED, SOUNDCHECK_RUNNING};
    match info.phase {
        SOUNDCHECK_RUNNING => vec![t!("soundcheck.running", seconds = info.remaining_s)],
        SOUNDCHECK_CANCELLED => vec![t!("soundcheck.cancelled").into()],
        _ => {
            let both = info.change[1] != GAIN_UNCHANGED || info.warnings[1] != 0;
            let mut lines = Vec::new();
            for t in 0..if both { 2 } else { 1 } {
                let w = info.warnings[t];
                let mut line = if w & WARN_NO_SIGNAL != 0 {
                    t!("soundcheck.no_signal").to_owned()
                } else {
                    let c = gain_from_wire(info.change[t]);
                    t!("soundcheck.gain", gain = format_args!("{c:+.1}"))
                };
                if w & WARN_CLIP != 0 {
                    line += t!("soundcheck.clipped");
                }
                if w & WARN_LOW != 0 {
                    line += t!("soundcheck.quiet");
                }
                lines.push(if both {
                    t!("soundcheck.track", number = t + 1, text = line)
                } else {
                    line
                });
            }
            lines
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let s = self.status();
        tracing::info!(
            client_id = s.client_id,
            minutes = self.started.elapsed().as_secs() / 60,
            sent = %crate::history::format_bytes(s.tx_bytes),
            received = %crate::history::format_bytes(s.rx_bytes),
            lost = s.jitter.lost,
            late = s.jitter.late,
            underruns = s.jitter.underruns,
            "session closed"
        );
        // Stop the audio callbacks first: they use the socket and the jitter buffer.
        self.streams.take();
        self.conn.bye();
        self.shutdown.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            // The pinging thread may be waiting.
            t.thread().unpark();
            let _ = t.join();
        }
    }
}
