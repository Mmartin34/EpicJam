//! Control plane contract between the web layer and the real-time engine.
//!
//! - Web -> engine: [`ControlCommand`]s through an unbounded channel. The engine
//!   drains it with `try_recv` once per tick, so the audio thread never blocks.
//! - Engine -> web: a [`ServerSnapshot`] published periodically behind a mutex.
//!   The engine only uses `try_lock`; if the web side is reading, the publication
//!   is simply skipped until the next interval.

use crate::recorder::RecordTap;
use crate::sequence::Sequence;
use crate::users::AudioKeys;
use nmp_core::diag::LatencyReport;
use nmp_core::metronome::MetronomeSettings;
use serde::{Deserialize, Serialize};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

/// Commands accepted by the engine.
pub enum ControlCommand {
    SetMetronome(MetronomeSettings),
    SetMasterGain(f32),
    UpdateClient {
        id: u16,
        update: ClientUpdate,
    },
    Kick {
        id: u16,
    },
    /// New credential set; connected users that no longer exist are dropped.
    SetUsers(Arc<AudioKeys>),
    /// Replace the loaded sequence (`None` = unload). Decoded beforehand, off-thread.
    LoadSequence(Option<Arc<Sequence>>),
    SequenceTransport(SequenceTransport),
    SequenceMix(SequenceMixUpdate),
    /// Start feeding the recorder (interleaved L/R when `stereo`); `file` is only displayed.
    StartRecording {
        tap: RecordTap,
        file: String,
        stereo: bool,
    },
    StopRecording,
    RecordSources(RecordSourcesUpdate),
}

/// JSON body of `POST /api/sequence/transport`.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct SequenceTransport {
    pub play: Option<bool>,
    /// Absolute position in seconds.
    pub seek_s: Option<f64>,
}

/// JSON body of `PUT /api/sequence/mix` (partial).
#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct SequenceMixUpdate {
    pub music_gain: Option<f32>,
    pub music_muted: Option<bool>,
    pub click_gain: Option<f32>,
    pub click_muted: Option<bool>,
}

/// JSON body of `PUT /api/record/sources` (partial): what goes into the recording
/// besides the musicians (always recorded).
#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct RecordSourcesUpdate {
    /// Server metronome click.
    pub click: Option<bool>,
    /// Sequence music.
    pub sequence: Option<bool>,
    /// Sequence's own click track.
    pub sequence_click: Option<bool>,
}

/// Partial update of a client's mix settings (JSON body of `PUT /api/clients/{id}`).
#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct ClientUpdate {
    pub gain: Option<f32>,
    pub muted: Option<bool>,
    pub self_monitor: Option<bool>,
    pub jitter_target: Option<u32>,
    /// Position in the stereo mix, -1 (left) .. +1 (right).
    pub pan: Option<f32>,
    /// Send this client a stereo return mix (else its mono fold-down).
    pub stereo: Option<bool>,
}

/// Read-only view of the whole server state, serialized as JSON for the UI.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ServerSnapshot {
    pub uptime_s: f64,
    pub sample_rate: u32,
    pub frame_size: usize,
    pub frame_ms: f64,
    pub master_gain: f32,
    pub metronome: MetronomeSettings,
    pub metronome_beat: u8,
    /// Average time spent mixing one frame (µs). Must stay far below `frame_ms`.
    pub mix_time_us: f32,
    /// Ticks that started more than one frame late (scheduling problems).
    pub late_ticks: u64,
    /// Peak level of the master bus (dBFS) with decay, for the master meter.
    pub master_level_dbfs: f32,
    /// Peak of the server metronome click (dBFS).
    pub click_level_dbfs: f32,
    pub sequence: Option<SequenceSnapshot>,
    pub record: RecordSnapshot,
    pub clients: Vec<ClientSnapshot>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SequenceSnapshot {
    pub name: String,
    pub duration_s: f64,
    pub position_s: f64,
    pub playing: bool,
    pub music_gain: f32,
    pub music_muted: bool,
    pub music_level_dbfs: f32,
    pub click_gain: f32,
    pub click_muted: bool,
    pub click_level_dbfs: f32,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RecordSnapshot {
    pub active: bool,
    pub file: Option<String>,
    pub elapsed_s: f64,
    /// Samples dropped because the recorder could not keep up (should stay 0).
    pub dropped_samples: u64,
    pub stereo: bool,
    pub include_click: bool,
    pub include_sequence: bool,
    pub include_sequence_click: bool,
}

/// Per-musician monitoring data.
#[derive(Debug, Clone, Serialize)]
pub struct ClientSnapshot {
    pub id: u16,
    pub name: String,
    pub addr: String,
    pub gain: f32,
    pub muted: bool,
    pub self_monitor: bool,
    pub pan: f32,
    /// Receives the stereo return mix.
    pub stereo: bool,
    /// Sends a stereo signal (pan then acts as a balance).
    pub stereo_input: bool,
    /// Round-trip time reported by the client (ping/pong), if known.
    pub rtt_ms: Option<f64>,
    /// RFC 3550 inter-arrival jitter of the uplink, in ms.
    pub jitter_ms: f64,
    pub jb_depth: u32,
    pub jb_target: u32,
    pub received: u64,
    pub lost: u64,
    pub late: u64,
    pub underruns: u64,
    pub dropped: u64,
    /// Missing uplink frames rebuilt from redundant copies (ADPCM link mode).
    pub recovered: u64,
    /// Link modes (see `nmp_core::link`): what the client sends, why, and what it gets.
    pub up_codec: &'static str,
    pub up_reason: &'static str,
    pub down_codec: &'static str,
    /// Peak input level (dBFS) with decay, for meters.
    pub level_dbfs: f32,
    /// Last latency diagnosis run by this musician's client.
    pub diag: Option<DiagSnapshot>,
}

/// A client's latency diagnosis. Only the raw report is copied on the engine thread:
/// the analysis (strings, vectors) is built while the web layer serializes it.
#[derive(Debug, Clone, Copy)]
pub struct DiagSnapshot {
    pub report: LatencyReport,
    /// Seconds since the client sent it.
    pub age_s: f64,
}

impl Serialize for DiagSnapshot {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("DiagSnapshot", 3)?;
        s.serialize_field("age_s", &self.age_s)?;
        s.serialize_field("analysis", &self.report.analyze())?;
        s.serialize_field("report", &self.report)?;
        s.end()
    }
}

/// Error returned when the engine thread is gone.
#[derive(Debug, Clone, Copy)]
pub struct EngineStopped;

impl std::fmt::Display for EngineStopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "audio engine stopped")
    }
}

impl std::error::Error for EngineStopped {}

/// Cloneable handle used by the web layer (or tests) to drive the engine.
#[derive(Clone)]
pub struct ControlHandle {
    commands: Sender<ControlCommand>,
    snapshot: Arc<Mutex<ServerSnapshot>>,
}

impl ControlHandle {
    pub fn send(&self, cmd: ControlCommand) -> Result<(), EngineStopped> {
        self.commands.send(cmd).map_err(|_| EngineStopped)
    }

    /// Latest published snapshot.
    pub fn snapshot(&self) -> ServerSnapshot {
        self.snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// Engine-side end of the control plane.
pub struct EngineControl {
    commands: Receiver<ControlCommand>,
    snapshot: Arc<Mutex<ServerSnapshot>>,
}

impl EngineControl {
    /// Non-blocking: next pending command, if any.
    pub fn try_next(&self) -> Option<ControlCommand> {
        self.commands.try_recv().ok()
    }

    /// Publishes a snapshot unless the web side currently holds the lock.
    /// `build` is only called if the lock was acquired.
    pub fn try_publish(&self, build: impl FnOnce() -> ServerSnapshot) -> bool {
        match self.snapshot.try_lock() {
            Ok(mut guard) => {
                *guard = build();
                true
            }
            Err(_) => false,
        }
    }
}

/// Creates the two connected ends of the control plane.
pub fn channel() -> (ControlHandle, EngineControl) {
    let (tx, rx) = mpsc::channel();
    let snapshot = Arc::new(Mutex::new(ServerSnapshot::default()));
    (
        ControlHandle {
            commands: tx,
            snapshot: snapshot.clone(),
        },
        EngineControl {
            commands: rx,
            snapshot,
        },
    )
}
