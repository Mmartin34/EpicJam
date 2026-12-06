//! State of one connected musician on the server.

use crate::config::EngineConfig;
use crate::control::{ClientSnapshot, ClientUpdate};
use crate::mixer::pan_gains;
use nmp_core::audio::{FRAME_DURATION_US, FRAME_SIZE};
use nmp_core::auth::Key;
use nmp_core::codec::{decoder_for, AudioDecoder, CodecError};
use nmp_core::dsp::{peak, to_dbfs};
use nmp_core::jitter::JitterBuffer;
use nmp_core::stats::JitterEstimator;
use std::net::SocketAddr;
use std::time::Instant;

/// Peak meter decay per frame (~ -20 dB/s at 375 frames/s).
const PEAK_DECAY: f32 = 0.994;

pub struct ClientSession {
    pub id: u16,
    pub token: u32,
    pub addr: SocketAddr,
    pub name: String,
    pub last_seen: Instant,
    pub gain: f32,
    pub muted: bool,
    /// Include the client's own signal in its return mix (latency tests, or no local monitoring).
    pub self_monitor: bool,
    /// Authenticates this client's packets (see `nmp_core::auth::session_key`).
    session_key: Key,
    /// Position in the stereo mix (-1 left .. +1 right).
    pub pan: f32,
    /// Receives the stereo mix (2x downlink bandwidth) rather than the mono fold-down.
    pub stereo: bool,
    /// Last RTT reported by the client.
    pub rtt_us: Option<u32>,
    /// Sequence number of the next mix packet sent to this client.
    pub tx_seq: u32,
    /// Frame pulled from the jitter buffer for the current tick, interleaved L/R
    /// (a mono uplink is duplicated on both sides, so the mixer has one code path).
    frame: Vec<f32>,
    decoder: Box<dyn AudioDecoder>,
    /// Decoded packet, interleaved stereo.
    decode_buf: Vec<f32>,
    /// Scratch for mono packets before duplication.
    mono_buf: Vec<f32>,
    jitter: JitterBuffer,
    jitter_est: JitterEstimator,
    peak: f32,
}

impl ClientSession {
    pub fn new(
        id: u16,
        token: u32,
        addr: SocketAddr,
        name: &str,
        self_monitor: bool,
        session_key: Key,
        cfg: &EngineConfig,
    ) -> Self {
        Self {
            id,
            token,
            addr,
            name: name.to_owned(),
            last_seen: Instant::now(),
            gain: 1.0,
            muted: false,
            self_monitor,
            session_key,
            pan: 0.0,
            stereo: cfg.stereo_mix,
            rtt_us: None,
            tx_seq: 0,
            frame: vec![0.0; 2 * FRAME_SIZE],
            decoder: decoder_for(nmp_core::codec::CodecId::Pcm16 as u8)
                .expect("PCM16 always available"),
            decode_buf: vec![0.0; 2 * FRAME_SIZE],
            mono_buf: vec![0.0; FRAME_SIZE],
            jitter: {
                let mut jb =
                    JitterBuffer::new(2 * FRAME_SIZE, cfg.jitter_capacity, cfg.jitter_target);
                jb.set_adaptive(
                    cfg.jitter_auto
                        .then_some((1, crate::config::AUTO_JITTER_MAX)),
                );
                jb
            },
            jitter_est: JitterEstimator::default(),
            peak: 0.0,
        }
    }

    /// Handles an incoming audio packet: decode and store in the jitter buffer.
    pub fn on_audio(
        &mut self,
        seq: u32,
        codec: u8,
        payload: &[u8],
        arrival_us: u64,
    ) -> Result<(), CodecError> {
        if self.decoder.id() as u8 != codec {
            // The client switched codec: swap the decoder (rare, allowed to allocate).
            self.decoder = decoder_for(codec)?;
        }
        if self.decoder.channels() == 2 {
            self.decoder.decode(payload, &mut self.decode_buf)?;
        } else {
            self.decoder.decode(payload, &mut self.mono_buf)?;
            for (lr, &s) in self
                .decode_buf
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(&self.mono_buf)
            {
                *lr = [s, s];
            }
        }
        self.jitter.push(seq, &self.decode_buf);
        self.jitter_est.update(seq, arrival_us, FRAME_DURATION_US);
        Ok(())
    }

    /// Advances playout by one frame (called once per engine tick).
    pub fn pull_frame(&mut self) {
        self.jitter.pop(&mut self.frame);
        self.peak = (self.peak * PEAK_DECAY).max(peak(&self.frame));
    }

    pub fn session_key(&self) -> &Key {
        &self.session_key
    }

    /// The client currently sends stereo.
    pub fn stereo_input(&self) -> bool {
        self.decoder.channels() == 2
    }

    /// Current frame for the mixer (interleaved L/R).
    pub fn frame(&self) -> &[f32] {
        &self.frame
    }

    /// Left/right gains actually applied in the mix (0 when muted).
    pub fn mix_gains(&self) -> [f32; 2] {
        let g = if self.muted { 0.0 } else { self.gain };
        pan_gains(g, self.pan)
    }

    pub fn apply(&mut self, update: ClientUpdate) {
        if let Some(g) = update.gain.filter(|g| g.is_finite()) {
            self.gain = g.clamp(0.0, 2.0);
        }
        if let Some(m) = update.muted {
            self.muted = m;
        }
        if let Some(s) = update.self_monitor {
            self.self_monitor = s;
        }
        if let Some(p) = update.pan.filter(|p| p.is_finite()) {
            self.pan = p.clamp(-1.0, 1.0);
        }
        if let Some(s) = update.stereo {
            self.stereo = s;
        }
        if let Some(t) = update.jitter_target {
            self.jitter.set_target_depth(t);
        }
    }

    pub fn snapshot(&self) -> ClientSnapshot {
        let s = self.jitter.stats();
        ClientSnapshot {
            id: self.id,
            name: self.name.clone(),
            addr: self.addr.to_string(),
            gain: self.gain,
            muted: self.muted,
            self_monitor: self.self_monitor,
            pan: self.pan,
            stereo: self.stereo,
            stereo_input: self.stereo_input(),
            rtt_ms: self.rtt_us.map(|us| us as f64 / 1000.0),
            jitter_ms: self.jitter_est.jitter_us() / 1000.0,
            jb_depth: self.jitter.depth(),
            jb_target: self.jitter.target_depth(),
            received: s.received,
            lost: s.lost,
            late: s.late,
            underruns: s.underruns,
            dropped: s.dropped,
            level_dbfs: to_dbfs(self.peak),
        }
    }
}
