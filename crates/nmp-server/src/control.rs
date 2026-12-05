//! Control plane contract between the web layer and the real-time engine.
//!
//! - Web -> engine: [`ControlCommand`]s through an unbounded channel. The engine
//!   drains it with `try_recv` once per tick, so the audio thread never blocks.
//! - Engine -> web: a [`ServerSnapshot`] published periodically behind a mutex.
//!   The engine only uses `try_lock`; if the web side is reading, the publication
//!   is simply skipped until the next interval.

use nmp_core::metronome::MetronomeSettings;
use serde::{Deserialize, Serialize};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

/// Commands accepted by the engine.
#[derive(Debug, Clone)]
pub enum ControlCommand {
    SetMetronome(MetronomeSettings),
    SetMasterGain(f32),
    UpdateClient { id: u16, update: ClientUpdate },
    Kick { id: u16 },
}

/// Partial update of a client's mix settings (JSON body of `PUT /api/clients/{id}`).
#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct ClientUpdate {
    pub gain: Option<f32>,
    pub muted: Option<bool>,
    pub self_monitor: Option<bool>,
    pub jitter_target: Option<u32>,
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
    pub clients: Vec<ClientSnapshot>,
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
    /// Peak input level (dBFS) with decay, for meters.
    pub level_dbfs: f32,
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
