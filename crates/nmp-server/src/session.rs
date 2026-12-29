//! State of one connected musician on the server.

use crate::config::EngineConfig;
use crate::control::{ClientSnapshot, ClientUpdate, DiagSnapshot};
use crate::mixer::{pan_gains, split_gains, stereo_gains, Gains, SourceGains, MUTED};
use nmp_core::audio::{FRAMES_PER_SECOND, FRAME_DURATION_US, FRAME_SIZE};
use nmp_core::auth::Key;
use nmp_core::codec::{CodecError, CodecId};
use nmp_core::diag::{ppm_to_wire, LatencyReport, ServerDiag, NA};
use nmp_core::dsp::{peak, to_dbfs};
use nmp_core::hear::{
    self, BandMember, HearMember, Level, Source, HEAR_MYSELF, MAX_GAIN, MAX_MEMBERS,
};
use nmp_core::instrument::Instrument;
use nmp_core::jitter::{JitterBuffer, JitterStats};
use nmp_core::link::{LinkAdapter, LinkDecoder, LinkEncoder, LinkMode, REPORT_INTERVAL_MS};
use nmp_core::loudness::{self, LoudnessMeter};
use nmp_core::protocol::{
    gain_from_wire, gain_to_wire, Packet, SoundcheckInfo, FLAG_MONO_MIX, FLAG_SELF_MONITOR,
    FLAG_SPLIT_TRACKS, GAIN_UNCHANGED, PING_LOCAL_CLICK, PING_MONO_MIX, SOUNDCHECK_DONE,
};
use nmp_core::stats::JitterEstimator;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

/// How long a clipped frame is reported to the console (its CLIP lights).
const CLIP_HOLD_US: u64 = 2_000_000;
/// Peak meter decay per frame: -20 dB/s (`per_frame_factor(0.1)` at 750 frames/s,
/// checked by a test).
pub(crate) const PEAK_DECAY: f32 = 0.996_935;
/// Smoothing of the diagnosis averages per frame (time constant ~0.5 s).
const DIAG_SMOOTHING: f32 = 2.0 / FRAMES_PER_SECOND as f32;
/// Minimum spacing of uplink adapter reports: the client pings faster during a
/// diagnosis, which must not speed up the adaptation.
const ADAPT_EVERY: Duration = Duration::from_millis(REPORT_INTERVAL_MS - 50);

/// What a client reports in each `Ping` (see `nmp_core::protocol::Packet::Ping`).
#[derive(Debug, Clone, Copy, Default)]
pub struct PingFields {
    pub down_mode: u8,
    pub flags: u8,
    pub input_gains: [i16; 2],
    pub gain_ack: u8,
    pub instruments: [u8; 2],
}

pub struct ClientSession {
    pub id: u16,
    pub token: u32,
    pub addr: SocketAddr,
    pub name: String,
    pub last_seen: Instant,
    /// In the recording: fader, position (-1 left .. +1 right) and whether it is there.
    /// Of track 1 when the uplink is split.
    pub gain: f32,
    pub pan: f32,
    pub recorded: bool,
    /// Nobody hears this musician, nor does the recording (an admin's choice).
    pub muted_for_all: bool,
    /// Include the client's own signal in its return mix (latency tests, or no local monitoring).
    pub self_monitor: bool,
    /// How this musician hears the others, where it is not at 0 dB in the middle.
    hear: Vec<HearMember>,
    /// How they hear the drums, the sequence and the clicks.
    hear_sources: SourceGains,
    /// Last `Hear` applied; `None`: a client without personal volumes.
    hear_seq: Option<u32>,
    /// Authenticates this client's packets (see `nmp_core::auth::session_key`).
    session_key: Key,
    /// Receives the stereo mix (2x downlink bandwidth) rather than the mono fold-down:
    /// the client's choice (`FLAG_MONO_MIX` at join, then `PING_MONO_MIX`).
    pub stereo: bool,
    /// The uplink carries two independent mono tracks (left and right inputs).
    split: bool,
    /// The same for track 2 of a split uplink.
    pub gain_2: f32,
    pub pan_2: f32,
    pub recorded_2: bool,
    /// Input gain of each track as reported by the client (dB). It applies it before
    /// sending, so it is not applied here: only a soundcheck needs to know it.
    pub input_gain_db: [f32; 2],
    /// Input gain change waiting for the client's acknowledgement: (seq, wire gains).
    gain_cmd: Option<(u8, [i16; 2])>,
    gain_seq: u8,
    /// Soundcheck: loudness of each track while it runs, then its results.
    meters: [LoudnessMeter; 2],
    pub soundcheck: Option<SoundcheckInfo>,
    /// The client plays a latency-compensated local click (`PING_LOCAL_CLICK`): the
    /// server leaves its metronome out of this mix and sends it `ClickInfo`.
    pub local_click: bool,
    /// Instrument of each track, chosen in the client (sent in its pings).
    pub instruments: [Instrument; 2],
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
    /// Peak meters: whole source (or track 1 when split), and track 2.
    peak: f32,
    peak_2: f32,
    /// Arrival of the last clipped frame of each track, and the time of the last tick.
    clipped_us: [Option<u64>; 2],
    tick_us: u64,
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
    /// Uplink counters and engine late ticks when the client started its diagnosis.
    diag_base: JitterStats,
    diag_late_ticks: u64,
    /// Last diagnosis sent by the client, and when.
    report: Option<(LatencyReport, Instant)>,
}

impl ClientSession {
    /// `flags`: the `Hello`/`Auth` flags (`FLAG_SELF_MONITOR`, `FLAG_SPLIT_TRACKS`).
    pub fn new(
        id: u16,
        token: u32,
        addr: SocketAddr,
        name: &str,
        flags: u8,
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
            pan: 0.0,
            recorded: true,
            muted_for_all: false,
            self_monitor: flags & FLAG_SELF_MONITOR != 0,
            hear: Vec::with_capacity(MAX_MEMBERS),
            hear_sources: [1.0; Source::COUNT],
            hear_seq: None,
            session_key,
            stereo: flags & FLAG_MONO_MIX == 0,
            split: flags & FLAG_SPLIT_TRACKS != 0,
            gain_2: 1.0,
            pan_2: 0.0,
            recorded_2: true,
            input_gain_db: [0.0; 2],
            gain_cmd: None,
            gain_seq: 0,
            meters: [LoudnessMeter::default(); 2],
            soundcheck: None,
            local_click: false,
            instruments: [Instrument::None; 2],
            rtt_us: None,
            tx_seq: 0,
            frame: vec![0.0; 2 * FRAME_SIZE],
            decoder: LinkDecoder::new(FRAME_SIZE),
            encoder: {
                let mut enc = LinkEncoder::new(FRAME_SIZE);
                enc.set_silence_frames(cfg.silence_frames);
                enc
            },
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
            peak_2: 0.0,
            clipped_us: [None; 2],
            tick_us: 0,
            adaptive: cfg.adaptive_codec,
            up_adapter: LinkAdapter::default(),
            last_adapt: None,
            down_mode: LinkMode::Pcm,
            tick_wait_us: 0.0,
            jb_us: 0.0,
            diag_base: JitterStats::default(),
            diag_late_ticks: 0,
            report: None,
        }
    }

    /// Handles an incoming audio packet: decode it, and any redundant copy of a frame
    /// still missing, into the jitter buffer. `tick_wait_us`: time until the next mix
    /// tick consumes frames (diagnosis). `soundcheck`: a soundcheck is measuring (the
    /// engine's state, so a session that joins during one is measured too): the
    /// frames' peaks feed its meters, as sent by the musician.
    pub fn on_audio(
        &mut self,
        seq: u32,
        codec: u8,
        payload: &[u8],
        arrival_us: u64,
        tick_wait_us: u64,
        soundcheck: bool,
    ) -> Result<(), CodecError> {
        let frames = self.decoder.frames(codec, payload)?;
        let frame = self.decoder.decode(payload, 0)?;
        // On the received frame, as the soundcheck: concealment may overshoot.
        note_clipping(&mut self.clipped_us, self.split, frame, arrival_us);
        if soundcheck {
            feed_tracks(&mut self.meters, self.split, frame, Measure::Peak);
        }
        self.jitter.push_at(seq, frame, arrival_us);
        for age in 1..frames {
            let s = seq.wrapping_sub(age as u32);
            if self.jitter.needs(s) {
                let frame = self.decoder.decode(payload, age)?;
                // A frame rebuilt from a copy is played: its peak counts too.
                if self.jitter.recover(s, frame) {
                    note_clipping(&mut self.clipped_us, self.split, frame, arrival_us);
                    if soundcheck {
                        feed_tracks(&mut self.meters, self.split, frame, Measure::Peak);
                    }
                }
            }
        }
        self.jitter_est.update(seq, arrival_us, FRAME_DURATION_US);
        self.tick_wait_us += (tick_wait_us as f32 - self.tick_wait_us) * DIAG_SMOOTHING;
        Ok(())
    }

    /// Advances playout by one frame (called once per engine tick, at `tick_us`: the
    /// clock of `on_audio`'s `arrival_us`).
    pub fn pull_frame(&mut self, tick_us: u64) {
        // The newest frame waits `depth - 1` ticks before being played.
        let waiting = self.jitter.depth().saturating_sub(1) as f32 * FRAME_DURATION_US as f32;
        self.jb_us += (waiting - self.jb_us) * DIAG_SMOOTHING;
        self.jitter.pop_at(&mut self.frame, tick_us);
        self.tick_us = tick_us;
        let [first, second] = track_peaks(self.split, &self.frame);
        self.peak = (self.peak * PEAK_DECAY).max(first);
        self.peak_2 = (self.peak_2 * PEAK_DECAY).max(second);
    }

    /// Soundcheck: feeds this tick's frame to the loudness meters. The peaks are
    /// taken from the received frames instead (`on_audio`): this frame went through
    /// the jitter buffer, whose concealment and declicking ramps can overshoot what
    /// the musician sent and would be reported as clipping after a late tick.
    pub fn measure_soundcheck(&mut self) {
        feed_tracks(&mut self.meters, self.split, &self.frame, Measure::Loudness);
    }

    pub fn start_soundcheck(&mut self) {
        for m in &mut self.meters {
            m.reset();
        }
        self.soundcheck = None;
    }

    /// End of a soundcheck: computes each track's new input gain, queues it for the
    /// client and keeps the results for the console.
    pub fn finish_soundcheck(&mut self) -> SoundcheckInfo {
        let tracks = if self.split { 2 } else { 1 };
        let mut info = SoundcheckInfo {
            phase: SOUNDCHECK_DONE,
            remaining_s: 0,
            change: [GAIN_UNCHANGED; 2],
            warnings: [0; 2],
        };
        let mut gains = [GAIN_UNCHANGED; 2];
        for (t, gain) in gains.iter_mut().enumerate().take(tracks) {
            let m = self.meters[t].measurement();
            let c = loudness::correction(m, self.input_gain_db[t]);
            // Once per soundcheck: what was measured, to explain a surprising result.
            tracing::info!(
                client = self.id,
                user = %self.name,
                track = t + 1,
                loudness_db = ?m.loudness_db,
                peak_db = m.peak_db,
                active_s = m.active_s,
                gain_before_db = self.input_gain_db[t],
                gain_after_db = ?c.gain_db,
                warnings = c.warnings,
                "soundcheck measure"
            );
            info.warnings[t] = c.warnings;
            if let Some(g) = c.gain_db {
                *gain = gain_to_wire(g);
                info.change[t] = gain_to_wire(g - self.input_gain_db[t]);
            }
        }
        if gains != [GAIN_UNCHANGED; 2] {
            self.queue_gains(gains);
        }
        self.soundcheck = Some(info);
        info
    }

    fn queue_gains(&mut self, gains: [i16; 2]) {
        // 0 is "nothing applied yet" in the client's acknowledgements.
        self.gain_seq = self.gain_seq.wrapping_add(1).max(1);
        self.gain_cmd = Some((self.gain_seq, gains));
    }

    /// The input gain change to (re)send until the client acknowledges it.
    pub fn pending_gain(&self) -> Option<Packet<'static>> {
        self.gain_cmd
            .map(|(seq, gains)| Packet::GainSet { seq, gains })
    }

    /// Handles a ping: records the client's choices (local click, return mix,
    /// instruments) and input gains, the acknowledgement of a gain change, the
    /// downlink mode it wants and, at most once per report interval, updates the
    /// uplink decision. Returns the uplink mode to request in the pong.
    pub fn on_ping(&mut self, ping: PingFields, now: Instant) -> LinkMode {
        let PingFields {
            down_mode,
            flags,
            input_gains,
            gain_ack,
            instruments,
        } = ping;
        self.local_click = flags & PING_LOCAL_CLICK != 0;
        self.stereo = flags & PING_MONO_MIX == 0;
        self.input_gain_db = input_gains.map(gain_from_wire);
        self.instruments = instruments.map(Instrument::from_wire);
        if self.gain_cmd.is_some_and(|(seq, _)| seq == gain_ack) {
            self.gain_cmd = None;
        }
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
    pub fn diag_start(&mut self, late_ticks: u64) {
        self.diag_base = self.jitter.stats();
        self.diag_late_ticks = late_ticks;
    }

    /// Average time this client's frames wait on the server before being mixed:
    /// until the next tick, then in the jitter buffer (µs).
    pub fn server_wait_us(&self) -> u32 {
        (self.tick_wait_us + self.jb_us) as u32
    }

    /// Server figures for the client's diagnosis (`lan` = first-hop RTT avg/max,
    /// `late_ticks` = the engine's counter).
    pub fn server_diag(&self, lan: (u32, u32), mix_us: f32, late_ticks: u64) -> ServerDiag {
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
            late_ticks: delta(late_ticks, self.diag_late_ticks),
            drift_ppm: ppm_to_wire(self.jitter.drift_ppm()),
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

    /// This musician with each track at its own level. A split uplink places each of its
    /// two tracks on its own.
    pub fn gains_at(&self, tracks: [Level; 2]) -> Gains {
        if self.muted_for_all {
            return MUTED;
        }
        let [track1, track2] = tracks.map(|t| pan_gains(t.gain, t.pan));
        if self.split {
            split_gains(track1, track2)
        } else {
            stereo_gains(track1)
        }
    }

    /// As heard by someone who changed nothing: 0 dB, in the middle.
    pub fn plain_gains(&self) -> Gains {
        self.gains_at([Level::default(); 2])
    }

    /// In the recording.
    pub fn record_gains(&self) -> Gains {
        let level = |gain: f32, pan: f32, recorded: bool| Level {
            gain: if recorded { gain } else { 0.0 },
            pan,
        };
        self.gains_at([
            level(self.gain, self.pan, self.recorded),
            level(self.gain_2, self.pan_2, self.recorded_2),
        ])
    }

    /// The volumes chosen by this musician (`Packet::Hear`). Returns true for the first
    /// ones of the session. `sources`, `members`: as received.
    pub fn on_hear(
        &mut self,
        seq: u32,
        flags: u8,
        sources: [u16; Source::COUNT],
        members: &[u8],
    ) -> bool {
        let first = self.hear_seq.is_none();
        // One overtaken by a later one must not undo it.
        if (self.hear_seq).is_some_and(|last| seq.wrapping_sub(last) as i32 <= 0) {
            return false;
        }
        self.hear_seq = Some(seq);
        self.self_monitor = flags & HEAR_MYSELF != 0;
        self.hear_sources = sources.map(hear::gain_from_wire);
        // Never more than the capacity: nothing is allocated.
        self.hear.clear();
        self.hear
            .extend(HearMember::decode_all(members).filter(|m| !m.is_default()));
        first
    }

    /// Musicians this one does not hear at 0 dB in the middle.
    pub fn hear(&self) -> &[HearMember] {
        &self.hear
    }

    /// The client has personal volumes: it is told who plays.
    pub fn wants_band(&self) -> bool {
        self.hear_seq.is_some()
    }

    /// Volumes of the drums, the sequence and the clicks for this musician.
    pub fn source_gains(&self) -> SourceGains {
        let mut gains = self.hear_sources;
        if self.local_click {
            gains[Source::Metronome as usize] = 0.0;
        }
        gains
    }

    /// What the others are told about this musician.
    pub fn band_member(&self) -> BandMember<'_> {
        let levels = if self.muted_for_all {
            [f32::NEG_INFINITY; 2]
        } else {
            [to_dbfs(self.peak), to_dbfs(self.peak_2)]
        };
        BandMember {
            id: self.id,
            split: self.split,
            muted: self.muted_for_all,
            levels,
            instruments: self.instruments.map(Instrument::to_wire),
            name: &self.name,
        }
    }

    pub fn apply(&mut self, update: ClientUpdate) {
        let gain = |g: Option<f32>| g.filter(|g| g.is_finite()).map(|g| g.clamp(0.0, MAX_GAIN));
        let pan = |p: Option<f32>| p.filter(|p| p.is_finite()).map(|p| p.clamp(-1.0, 1.0));
        if let Some(g) = gain(update.gain) {
            self.gain = g;
        }
        if let Some(g) = gain(update.gain_2) {
            self.gain_2 = g;
        }
        if let Some(r) = update.recorded {
            self.recorded = r;
        }
        if let Some(r) = update.recorded_2 {
            self.recorded_2 = r;
        }
        if let Some(p) = pan(update.pan) {
            self.pan = p;
        }
        if let Some(p) = pan(update.pan_2) {
            self.pan_2 = p;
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
            muted_for_all: self.muted_for_all,
            gain: self.gain,
            recorded: self.recorded,
            pan: self.pan,
            stereo: self.stereo,
            stereo_input: self.stereo_input(),
            split: self.split,
            gain_2: self.gain_2,
            recorded_2: self.recorded_2,
            pan_2: self.pan_2,
            level_dbfs_2: to_dbfs(self.peak_2),
            clipping: self
                .clipped_us
                .map(|at| at.is_some_and(|at| self.tick_us.saturating_sub(at) < CLIP_HOLD_US)),
            soundcheck_change_db: self.soundcheck.map_or([None; 2], |s| {
                s.change
                    .map(|c| (c != GAIN_UNCHANGED).then(|| gain_from_wire(c)))
            }),
            soundcheck_warnings: self.soundcheck.map_or([0; 2], |s| s.warnings),
            local_click: self.local_click,
            instruments: self.instruments.map(Instrument::key),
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

/// Peak of each track of an interleaved stereo frame; a single source is track 1.
fn track_peaks(split: bool, frame: &[f32]) -> [f32; 2] {
    if !split {
        return [peak(frame), 0.0];
    }
    frame
        .as_chunks::<2>()
        .0
        .iter()
        .fold([0.0; 2], |[l, r], s| [l.max(s[0].abs()), r.max(s[1].abs())])
}

/// Records in `clipped_us` the arrival of a frame, for each track that clips in it.
fn note_clipping(clipped_us: &mut [Option<u64>; 2], split: bool, frame: &[f32], arrival_us: u64) {
    for (at, peak) in clipped_us.iter_mut().zip(track_peaks(split, frame)) {
        if peak >= loudness::CLIP_PEAK {
            *at = Some(arrival_us);
        }
    }
}

#[derive(Clone, Copy)]
enum Measure {
    Loudness,
    Peak,
}

/// Feeds an interleaved stereo frame to the soundcheck meters: one per track when
/// the uplink is split, else the mid signal of a mono or stereo source.
fn feed_tracks(meters: &mut [LoudnessMeter; 2], split: bool, frame: &[f32], what: Measure) {
    let pairs = frame.as_chunks::<2>().0;
    let feed = |m: &mut LoudnessMeter, samples: &mut dyn Iterator<Item = f32>| match what {
        Measure::Loudness => m.feed_loudness(samples),
        Measure::Peak => m.feed_peak(samples),
    };
    if split {
        let [a, b] = meters;
        feed(a, &mut pairs.iter().map(|s| s[0]));
        feed(b, &mut pairs.iter().map(|s| s[1]));
    } else {
        feed(
            &mut meters[0],
            &mut pairs.iter().map(|s| 0.5 * (s[0] + s[1])),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nmp_core::loudness::WARN_CLIP;

    #[test]
    fn peak_decay_matches_the_frame_rate() {
        let expected = nmp_core::audio::per_frame_factor(0.1);
        assert!((PEAK_DECAY - expected).abs() < 1e-5, "{expected}");
    }

    fn session() -> ClientSession {
        let addr = "127.0.0.1:9".parse().unwrap();
        ClientSession::new(1, 1, addr, "bob", 0, [0; 32], &EngineConfig::default())
    }

    /// Frame `seq` of a 1 kHz sine at `amp`.
    fn sine(amp: f32, seq: u32) -> Vec<f32> {
        (0..FRAME_SIZE)
            .map(|i| {
                let n = (seq as usize * FRAME_SIZE + i) as f32;
                amp * (std::f32::consts::TAU * 1000.0 * n / 48_000.0).sin()
            })
            .collect()
    }

    /// 3 s of soundcheck measure, mono uplink in `mode`: frame `seq` is
    /// `amp(seq)` of a sine, lost on the way if `lost(seq)`. Returns the peak of the
    /// played stream.
    fn measure(
        s: &mut ClientSession,
        mode: LinkMode,
        amp: impl Fn(u32) -> f32,
        lost: impl Fn(u32) -> bool,
    ) -> f32 {
        let mut enc = LinkEncoder::new(FRAME_SIZE);
        let mut payload = Vec::new();
        let mut played_peak = 0.0f32;
        for seq in 0..(3 * FRAMES_PER_SECOND) {
            let t = u64::from(seq) * FRAME_DURATION_US;
            payload.clear();
            let codec = enc.encode(&sine(amp(seq), seq), 1, mode, &mut payload);
            if !lost(seq) {
                s.on_audio(seq, codec as u8, &payload, t, 0, true).unwrap();
            }
            s.pull_frame(t);
            s.measure_soundcheck();
            played_peak = played_peak.max(peak(&s.frame));
        }
        played_peak
    }

    #[test]
    fn concealed_frames_are_not_reported_as_clipping() {
        let mut s = session();
        s.start_soundcheck();
        // A sine at 0.5 (-6 dBFS peak, no clipping), one frame in 25 lost on the
        // way (a late tick on a loaded host does the same).
        let played_peak = measure(&mut s, LinkMode::Pcm, |_| 0.5, |seq| seq % 25 == 12);
        // The case of the bug: the played stream overshoots around the concealments.
        assert!(played_peak > 0.95, "no overshoot to test: {played_peak}");
        let info = s.finish_soundcheck();
        assert_eq!(info.warnings, [0, 0], "played peak {played_peak}");
        assert_ne!(info.change[0], GAIN_UNCHANGED, "loudness still measured");
    }

    #[test]
    fn a_clipped_frame_lights_the_console_for_a_while() {
        let mut s = session();
        assert_eq!(s.snapshot().clipping, [false; 2]);
        // Frame 100 is the only one to clip; the level stays below, whatever the fader.
        let amp = |seq| if seq == 100 { 1.0 } else { 0.5 };
        let mut enc = LinkEncoder::new(FRAME_SIZE);
        let mut lit = 0;
        for seq in 0..(4 * FRAMES_PER_SECOND) {
            let t = u64::from(seq) * FRAME_DURATION_US;
            let mut payload = Vec::new();
            let codec = enc.encode(&sine(amp(seq), seq), 1, LinkMode::Pcm, &mut payload);
            s.on_audio(seq, codec as u8, &payload, t, 0, false).unwrap();
            s.pull_frame(t);
            let clipping = s.snapshot().clipping;
            assert!(!clipping[1], "a mono source has no track 2");
            assert!(seq >= 100 || !clipping[0]);
            lit += u64::from(clipping[0]);
        }
        let lit_us = lit * FRAME_DURATION_US;
        assert!(lit_us.abs_diff(CLIP_HOLD_US) < 10_000, "{lit_us}");
        assert_eq!(track_peaks(true, &[0.1, -0.9, -0.2, 0.3]), [0.2, 0.9]);
        assert_eq!(track_peaks(false, &[0.1, -0.9, -0.2, 0.3]), [0.9, 0.0]);
    }

    #[test]
    fn a_clipping_frame_rebuilt_from_a_copy_is_reported() {
        let mut s = session();
        s.start_soundcheck();
        // The only clipping frame is lost; the next packet's copy rebuilds it.
        let clip = 1000;
        let amp = |seq| if seq == clip { 1.0 } else { 0.25 };
        measure(&mut s, LinkMode::DEGRADED, amp, |seq| seq == clip);
        assert_eq!(
            s.jitter.stats().recovered,
            1,
            "rebuilt in time to be played"
        );
        assert!(s.clipped_us[0].is_some(), "the console's CLIP light");
        assert_eq!(s.finish_soundcheck().warnings[0] & WARN_CLIP, WARN_CLIP);
    }

    #[test]
    fn personal_volumes_are_applied_in_order_and_without_allocating() {
        let mut s = session();
        assert!(!s.wants_band());
        let quieter = |id| HearMember {
            id,
            tracks: [
                Level {
                    gain: 0.5,
                    pan: 0.0,
                },
                Level::default(),
            ],
        };
        let mut members = Vec::new();
        quieter(4).encode(&mut members);
        let half = hear::gain_to_wire(0.5);
        assert!(s.on_hear(u32::MAX, HEAR_MYSELF, [half; 4], &members));
        assert!(s.wants_band() && s.self_monitor);
        assert_eq!(s.hear(), [quieter(4)]);
        // The next one, after the counter wrapped; then the first again, late.
        assert!(
            !s.on_hear(0, 0, [half; 4], &[]),
            "told apart from the first"
        );
        assert!(s.hear().is_empty() && !s.self_monitor);
        s.on_hear(u32::MAX, 0, [half; 4], &members);
        assert!(s.hear().is_empty(), "an old packet undid the new one");
        // A local click replaces the server's metronome.
        s.local_click = true;
        assert_eq!(s.source_gains(), [0.5, 0.5, 0.5, 0.0]);

        let capacity = s.hear.capacity();
        let mut many = Vec::new();
        (0..300).for_each(|id| quieter(id).encode(&mut many));
        s.on_hear(1, 0, [half; 4], &many);
        assert_eq!((s.hear().len(), s.hear.capacity()), (MAX_MEMBERS, capacity));
    }

    #[test]
    fn faders_are_for_the_recording_and_an_admin_mute_for_all() {
        let mut s = session();
        s.apply(ClientUpdate {
            gain: Some(0.5),
            recorded: Some(false),
            ..Default::default()
        });
        assert_eq!(s.record_gains(), MUTED);
        assert_eq!(s.plain_gains(), stereo_gains([1.0, 1.0]));
        s.apply(ClientUpdate {
            recorded: Some(true),
            ..Default::default()
        });
        assert_eq!(s.record_gains(), stereo_gains([0.5, 0.5]));
        s.muted_for_all = true;
        assert_eq!((s.record_gains(), s.plain_gains()), (MUTED, MUTED));
        assert!(s.band_member().muted);
    }

    #[test]
    fn a_session_that_joins_during_a_soundcheck_is_measured_too() {
        // No `start_soundcheck`: the client joined after it started.
        let mut s = session();
        measure(&mut s, LinkMode::Pcm, |_| 1.0, |_| false);
        assert_eq!(s.finish_soundcheck().warnings[0] & WARN_CLIP, WARN_CLIP);
    }
}
