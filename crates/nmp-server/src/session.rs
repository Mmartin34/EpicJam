//! State of one connected musician on the server.

use crate::config::EngineConfig;
use crate::control::{ClientSnapshot, ClientUpdate, DiagSnapshot};
use crate::mixer::pan_gains;
use nmp_core::audio::{FRAME_DURATION_US, FRAME_SIZE};
use nmp_core::auth::Key;
use nmp_core::codec::{CodecError, CodecId};
use nmp_core::diag::{LatencyReport, ServerDiag, NA};
use nmp_core::dsp::{peak, to_dbfs};
use nmp_core::jitter::{JitterBuffer, JitterStats};
use nmp_core::link::{LinkAdapter, LinkDecoder, LinkEncoder, LinkMode, REPORT_INTERVAL_MS};
use nmp_core::stats::JitterEstimator;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

/// Peak meter decay per frame (~ -20 dB/s at 375 frames/s).
const PEAK_DECAY: f32 = 0.994;
/// Smoothing of the diagnosis averages per frame (time constant ~0.5 s).
const DIAG_SMOOTHING: f32 = 0.005;
/// Minimum spacing of uplink adapter reports: the client pings faster during a
/// diagnosis, which must not speed up the adaptation.
const ADAPT_EVERY: Duration = Duration::from_millis(REPORT_INTERVAL_MS - 50);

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
    /// Decodes any uplink codec (and its redundant copies) into interleaved stereo.
    decoder: LinkDecoder,
    /// Encodes the return mix in `down_mode`.
    encoder: LinkEncoder,
    jitter: JitterBuffer,
    jitter_est: JitterEstimator,
    peak: f32,
    /// Adaptive link modes allowed (`EngineConfig::adaptive_codec`).
    adaptive: bool,
    /// Decides the uplink mode from what this server receives.
    up_adapter: LinkAdapter,
    last_adapt: Option<Instant>,
    /// Downlink mode requested by the client in its pings.
    down_mode: LinkMode,
    /// Running averages for the diagnosis (µs).
    tick_wait_us: f32,
    jb_us: f32,
    /// Uplink counters when the client started its diagnosis.
    diag_base: JitterStats,
    /// Last diagnosis sent by the client, and when.
    report: Option<(LatencyReport, Instant)>,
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
            decoder: LinkDecoder::new(FRAME_SIZE),
            encoder: LinkEncoder::new(FRAME_SIZE),
            jitter: {
                let mut jb =
                    JitterBuffer::new(2 * FRAME_SIZE, 2, cfg.jitter_capacity, cfg.jitter_target);
                jb.set_adaptive(
                    cfg.jitter_auto
                        .then_some((1, crate::config::AUTO_JITTER_MAX)),
                );
                jb
            },
            jitter_est: JitterEstimator::default(),
            peak: 0.0,
            adaptive: cfg.adaptive_codec,
            up_adapter: LinkAdapter::default(),
            last_adapt: None,
            down_mode: LinkMode::Pcm,
            tick_wait_us: 0.0,
            jb_us: 0.0,
            diag_base: JitterStats::default(),
            report: None,
        }
    }

    /// Handles an incoming audio packet: decode it, and any redundant copy of a frame
    /// still missing, into the jitter buffer. `tick_wait_us`: time until the next mix
    /// tick consumes frames (diagnosis).
    pub fn on_audio(
        &mut self,
        seq: u32,
        codec: u8,
        payload: &[u8],
        arrival_us: u64,
        tick_wait_us: u64,
    ) -> Result<(), CodecError> {
        let frames = self.decoder.frames(codec, payload)?;
        let frame = self.decoder.decode(payload, 0)?;
        self.jitter.push(seq, frame);
        for age in 1..frames {
            let s = seq.wrapping_sub(age as u32);
            if self.jitter.needs(s) {
                let frame = self.decoder.decode(payload, age)?;
                self.jitter.recover(s, frame);
            }
        }
        self.jitter_est.update(seq, arrival_us, FRAME_DURATION_US);
        self.tick_wait_us += (tick_wait_us as f32 - self.tick_wait_us) * DIAG_SMOOTHING;
        Ok(())
    }

    /// Advances playout by one frame (called once per engine tick).
    pub fn pull_frame(&mut self) {
        // The newest frame waits `depth - 1` ticks before being played.
        let waiting = self.jitter.depth().saturating_sub(1) as f32 * FRAME_DURATION_US as f32;
        self.jb_us += (waiting - self.jb_us) * DIAG_SMOOTHING;
        self.jitter.pop(&mut self.frame);
        self.peak = (self.peak * PEAK_DECAY).max(peak(&self.frame));
    }

    /// Handles a ping: records the downlink mode the client wants and, at most once
    /// per report interval, updates the uplink decision. Returns the uplink mode to
    /// request in the pong.
    pub fn on_ping(&mut self, down_mode: u8, now: Instant) -> LinkMode {
        if !self.adaptive {
            return LinkMode::Pcm;
        }
        self.down_mode = LinkMode::from_wire(down_mode);
        if self.last_adapt.is_none_or(|t| now - t >= ADAPT_EVERY) {
            self.last_adapt = Some(now);
            self.up_adapter
                .update(self.rtt_us, self.jitter.stats().loss_events());
        }
        self.up_adapter.mode()
    }

    /// Encodes this tick's return mix (`channels` interleaved) in the downlink mode.
    pub fn encode_mix(&mut self, mix: &[f32], channels: usize, out: &mut Vec<u8>) -> CodecId {
        self.encoder.encode(mix, channels, self.down_mode, out)
    }

    /// Start of a client diagnosis: counters are reported relative to now.
    pub fn diag_start(&mut self) {
        self.diag_base = self.jitter.stats();
    }

    /// Server figures for the client's diagnosis (`lan` = first-hop RTT avg/max).
    pub fn server_diag(&self, lan: (u32, u32), mix_us: f32) -> ServerDiag {
        let now = self.jitter.stats();
        let base = self.diag_base;
        let delta = |a: u64, b: u64| a.saturating_sub(b).min(NA as u64 - 1) as u32;
        ServerDiag {
            lan_rtt_avg_us: lan.0,
            lan_rtt_max_us: lan.1,
            rx_jitter_us: self.jitter_est.jitter_us() as u32,
            jb_us: self.jb_us as u32,
            tick_wait_us: self.tick_wait_us as u32,
            mix_us: mix_us as u32,
            received: delta(now.received, base.received),
            lost: delta(now.lost, base.lost),
            late: delta(now.late, base.late),
            underruns: delta(now.underruns, base.underruns),
            recovered: delta(now.recovered, base.recovered),
            up_mode: self.up_adapter.mode().to_wire() as u32,
            down_mode: self.down_mode.to_wire() as u32,
        }
    }

    /// Stores the complete diagnosis sent by the client (shown in the web panel).
    pub fn set_report(&mut self, report: LatencyReport) {
        self.report = Some((report, Instant::now()));
    }

    pub fn session_key(&self) -> &Key {
        &self.session_key
    }

    /// The client currently sends stereo.
    pub fn stereo_input(&self) -> bool {
        self.decoder.stereo()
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
            recovered: s.recovered,
            up_codec: self.up_adapter.mode().label(),
            up_reason: self.up_adapter.reason().label(),
            down_codec: self.down_mode.label(),
            level_dbfs: to_dbfs(self.peak),
            diag: self.report.map(|(report, at)| DiagSnapshot {
                report,
                age_s: at.elapsed().as_secs_f64(),
            }),
        }
    }
}
