//! A live jam session: audio streams + network threads for one connection.
//!
//! Shared by the CLI (`run`) and the GUI so both drive exactly the same pipeline.
//! Dropping the session stops audio, says goodbye to the server and joins threads.

use crate::audio::{self, AudioControls, AudioOptions, AudioStreams};
use crate::net::{now_us, spawn_pinger, spawn_receiver, AudioSender, Connection, NetStats};
use anyhow::Result;
use nmp_core::audio::{FRAME_DURATION_MS, FRAME_SIZE};
use nmp_core::jitter::{JitterBuffer, JitterStats};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Client jitter buffer capacity (frames): max reorder window.
const JITTER_CAPACITY: usize = 64;

/// Snapshot of the session state for display.
#[derive(Debug, Clone)]
pub struct SessionStatus {
    pub client_id: u16,
    pub rtt_ms: Option<f64>,
    pub jb_depth: u32,
    pub jb_target: u32,
    pub jitter: JitterStats,
    pub tx_packets: u64,
    pub rx_packets: u64,
    /// Time since the last mix packet; `None` if nothing was received yet.
    pub since_last_rx: Option<Duration>,
}

impl SessionStatus {
    pub fn jb_target_ms(&self) -> f64 {
        self.jb_target as f64 * FRAME_DURATION_MS
    }
}

pub struct Session {
    conn: Connection,
    stats: Arc<NetStats>,
    jitter: Arc<Mutex<JitterBuffer>>,
    shutdown: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    streams: Option<AudioStreams>,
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
    ) -> Result<Self> {
        let jitter = Arc::new(Mutex::new(JitterBuffer::new(
            FRAME_SIZE,
            JITTER_CAPACITY,
            jitter_frames,
        )));
        let mut session = Self {
            conn,
            stats: Arc::new(NetStats::default()),
            jitter,
            shutdown: Arc::new(AtomicBool::new(false)),
            threads: Vec::new(),
            streams: None,
        };
        // From here on, any error drops `session`, which cleans up what was started.
        session.threads.push(spawn_receiver(
            &session.conn,
            session.jitter.clone(),
            session.stats.clone(),
            session.shutdown.clone(),
        )?);
        session.threads.push(spawn_pinger(
            &session.conn,
            session.stats.clone(),
            session.shutdown.clone(),
        )?);
        let sender = AudioSender::new(&session.conn, session.stats.clone())?;
        session.streams = Some(audio::start(
            audio_opts,
            controls,
            sender,
            session.jitter.clone(),
        )?);
        Ok(session)
    }

    pub fn client_id(&self) -> u16 {
        self.conn.client_id
    }

    /// Changes the local jitter buffer target (frames) while playing.
    pub fn set_jitter_target(&self, frames: u32) {
        if let Ok(mut jb) = self.jitter.lock() {
            jb.set_target_depth(frames);
        }
    }

    pub fn status(&self) -> SessionStatus {
        let (jb_depth, jb_target, jitter) = self
            .jitter
            .lock()
            .map(|jb| (jb.depth(), jb.target_depth(), jb.stats()))
            .unwrap_or_default();
        let rtt_us = self.stats.rtt_us.load(Ordering::Relaxed);
        let rx_packets = self.stats.rx_packets.load(Ordering::Relaxed);
        let since_last_rx = (rx_packets > 0).then(|| {
            let last = self.stats.last_rx_us.load(Ordering::Relaxed);
            Duration::from_micros(now_us().saturating_sub(last))
        });
        SessionStatus {
            client_id: self.conn.client_id,
            rtt_ms: (rtt_us > 0).then(|| rtt_us as f64 / 1000.0),
            jb_depth,
            jb_target,
            jitter,
            tx_packets: self.stats.tx_packets.load(Ordering::Relaxed),
            rx_packets,
            since_last_rx,
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Stop the audio callbacks first: they use the socket and the jitter buffer.
        self.streams.take();
        self.conn.bye();
        self.shutdown.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
