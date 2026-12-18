//! Adaptive link quality: PCM16 on a healthy link, ADPCM + redundancy on a bad one.
//!
//! On a congested or lossy link (Wi-Fi, saturated ADSL uplink) the *receiver* of each
//! direction asks its sender for the degraded mode: IMA ADPCM (zero algorithmic
//! delay, ~3.8x smaller) where each packet also carries ADPCM copies of the previous
//! [`DEGRADED_REDUNDANCY`] frames. Same packet rate, ~0.8x the PCM16 bytes:
//!
//! - less queuing on a saturated link (fewer bytes per packet),
//! - an isolated lost packet is rebuilt from the next one (no concealment), **without
//!   deepening the jitter buffer**: a copy is only used if it arrives before its
//!   playout time, so recovery depends on the depth already there (2 frames of
//!   buffer cover the previous frame).
//!
//! It does not fix a long stall (Wi-Fi scan, roaming): only the jitter buffer does.
//!
//! [`LinkAdapter`] decides from receiver-side observations, once per report
//! ([`REPORT_INTERVAL_MS`], the ping period):
//! - **RTT rise**: RTT above its baseline (slowly tracked minimum) by more than
//!   [`RTT_RISE_US`] for [`RISE_REPORTS`] reports = queues are filling. A high RTT
//!   that is only due to distance never triggers it (ADPCM could not help).
//! - **Loss**: at least [`LOSS_EVENTS`] frames missing at playout time or rebuilt from
//!   a copy (`JitterStats::loss_events`) within [`LOSS_WINDOW`] reports. Underruns do
//!   not count: they come from jitter (often a bursty sound card), not loss, and
//!   redundant copies cannot fix them.
//!
//! Back to PCM after [`CLEAN_REPORTS`] clean reports; if the link degrades again
//! shortly after, that hold doubles (up to [`MAX_CLEAN_REPORTS`]) to avoid flapping.
//!
//! In every mode, a sender that has been quiet for a while sends silence frames
//! instead (empty payload, see [`SilenceGate`]): a musician between songs, or a
//! return mix while nobody plays, costs a few bytes per packet instead of the whole
//! frame. No added latency: each frame is decided on its own samples, so the first
//! loud sample is sent in its own frame.

use crate::audio::frames_for_ms;
use crate::codec::{
    adpcm_block_len, decoder_for, AdpcmEncoder, AudioDecoder, AudioEncoder, CodecError, CodecId,
    Pcm16, Pcm16Stereo, MAX_REDUNDANCY,
};

/// Nominal period between two [`LinkAdapter::update`] calls.
pub const REPORT_INTERVAL_MS: u64 = 500;
/// RTT increase over the baseline that counts as queuing.
pub const RTT_RISE_US: u32 = 10_000;
/// Consecutive reports with an RTT rise before degrading (~1 s).
pub const RISE_REPORTS: u32 = 2;
/// Reports over which loss events are summed (~2 s).
pub const LOSS_WINDOW: usize = 4;
/// Loss events within the window that trigger the degraded mode (~0.4 % loss).
pub const LOSS_EVENTS: u64 = 3;
/// Clean reports before returning to PCM (~30 s).
pub const CLEAN_REPORTS: u32 = 60;
/// Upper bound of the hold after repeated degradations (~8 min).
pub const MAX_CLEAN_REPORTS: u32 = 960;
/// Degrading again within this many reports after an upgrade doubles the hold (~60 s).
const FLAP_REPORTS: u32 = 120;
/// After this long in PCM (~10 min), the hold falls back to [`CLEAN_REPORTS`].
const STABLE_REPORTS: u32 = 1200;
/// Upward tracking of the RTT baseline per report (time constant ~4 min): follows a
/// route change, but not a congestion episode.
const BASELINE_DRIFT: f32 = 0.002;
/// Redundant copies sent in the degraded mode.
pub const DEGRADED_REDUNDANCY: u8 = MAX_REDUNDANCY as u8;

/// What a sender puts on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LinkMode {
    #[default]
    Pcm,
    Adpcm {
        redundancy: u8,
    },
}

impl LinkMode {
    pub const DEGRADED: LinkMode = LinkMode::Adpcm {
        redundancy: DEGRADED_REDUNDANCY,
    };

    /// Wire value: 0 = PCM16, `1 + r` = ADPCM with `r` copies.
    pub fn to_wire(self) -> u8 {
        match self {
            Self::Pcm => 0,
            Self::Adpcm { redundancy } => 1 + redundancy.min(MAX_REDUNDANCY as u8),
        }
    }

    /// Untrusted input: out-of-range redundancy is clamped.
    pub fn from_wire(v: u8) -> Self {
        match v {
            0 => Self::Pcm,
            v => Self::Adpcm {
                redundancy: (v - 1).min(MAX_REDUNDANCY as u8),
            },
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pcm => "PCM",
            Self::Adpcm { redundancy: 0 } => "ADPCM",
            Self::Adpcm { redundancy: 1 } => "ADPCM+1",
            Self::Adpcm { .. } => "ADPCM+2",
        }
    }
}

/// Why the adapter last switched to the degraded mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LinkReason {
    #[default]
    None,
    RttRise,
    Loss,
}

impl LinkReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "",
            Self::RttRise => "RTT rise",
            Self::Loss => "packet loss",
        }
    }
}

/// Receiver-side decision of the mode a direction should use (see module docs).
#[derive(Debug, Clone)]
pub struct LinkAdapter {
    mode: LinkMode,
    reason: LinkReason,
    baseline_us: f32,
    rise_reports: u32,
    losses: [u64; LOSS_WINDOW],
    loss_pos: usize,
    last_loss_total: Option<u64>,
    clean_reports: u32,
    hold: u32,
    pcm_reports: u32,
}

impl Default for LinkAdapter {
    fn default() -> Self {
        Self {
            mode: LinkMode::Pcm,
            reason: LinkReason::None,
            baseline_us: 0.0,
            rise_reports: 0,
            losses: [0; LOSS_WINDOW],
            loss_pos: 0,
            last_loss_total: None,
            clean_reports: 0,
            hold: CLEAN_REPORTS,
            pcm_reports: STABLE_REPORTS,
        }
    }
}

impl LinkAdapter {
    pub fn mode(&self) -> LinkMode {
        self.mode
    }

    pub fn reason(&self) -> LinkReason {
        self.reason
    }

    /// One report: latest RTT (`None`/0 = unknown) and the receiver's cumulative loss
    /// events (`JitterStats::loss_events`). Returns the mode to request.
    pub fn update(&mut self, rtt_us: Option<u32>, loss_total: u64) -> LinkMode {
        let delta = self
            .last_loss_total
            .map_or(0, |last| loss_total.saturating_sub(last));
        self.last_loss_total = Some(loss_total);
        self.losses[self.loss_pos] = delta;
        self.loss_pos = (self.loss_pos + 1) % LOSS_WINDOW;

        let mut rising = false;
        if let Some(rtt) = rtt_us.filter(|&r| r > 0).map(|r| r as f32) {
            if self.baseline_us == 0.0 || rtt < self.baseline_us {
                self.baseline_us = rtt;
            } else {
                self.baseline_us += (rtt - self.baseline_us) * BASELINE_DRIFT;
                rising = rtt > self.baseline_us + RTT_RISE_US as f32;
            }
        }
        self.rise_reports = if rising { self.rise_reports + 1 } else { 0 };
        let lossy = self.losses.iter().sum::<u64>() >= LOSS_EVENTS;
        let degrade = if self.rise_reports >= RISE_REPORTS {
            Some(LinkReason::RttRise)
        } else if lossy {
            Some(LinkReason::Loss)
        } else {
            None
        };

        match self.mode {
            LinkMode::Pcm => {
                self.pcm_reports = self.pcm_reports.saturating_add(1);
                if self.pcm_reports >= STABLE_REPORTS {
                    self.hold = CLEAN_REPORTS;
                }
                if let Some(reason) = degrade {
                    if self.pcm_reports < FLAP_REPORTS {
                        self.hold = (self.hold * 2).min(MAX_CLEAN_REPORTS);
                    }
                    self.mode = LinkMode::DEGRADED;
                    self.reason = reason;
                    self.clean_reports = 0;
                }
            }
            LinkMode::Adpcm { .. } => {
                let clean = delta == 0 && !rising;
                self.clean_reports = if clean { self.clean_reports + 1 } else { 0 };
                if self.clean_reports >= self.hold {
                    self.mode = LinkMode::Pcm;
                    self.reason = LinkReason::None;
                    self.pcm_reports = 0;
                }
            }
        }
        self.mode
    }
}

/// A frame whose samples all stay below this (-70 dBFS, about 10 steps of 16-bit
/// PCM) is quiet: below the hiss of most interfaces and amps, so a quiet input is
/// really silent, while a note fading out stays above it long enough.
pub const SILENCE_PEAK: f32 = 3.2e-4;
/// Quiet time before silence frames are sent: the tail of a note or a reverb that
/// dips below [`SILENCE_PEAK`] for a moment is still sent as is.
pub const SILENCE_HANGOVER_MS: u64 = 200;

/// Decides, frame by frame, when a sender may send silence instead of its samples:
/// after [`SILENCE_HANGOVER_MS`] of frames below [`SILENCE_PEAK`]. One sample above
/// it sends its frame at once (the decision never waits for later frames).
#[derive(Debug, Clone, Default)]
pub struct SilenceGate {
    quiet_frames: u64,
}

impl SilenceGate {
    /// Feeds one frame; true when it can be sent as silence.
    pub fn is_silent(&mut self, frame: &[f32]) -> bool {
        if frame.iter().any(|s| s.abs() > SILENCE_PEAK) {
            self.quiet_frames = 0;
            return false;
        }
        self.quiet_frames = self.quiet_frames.saturating_add(1);
        self.quiet_frames > frames_for_ms(SILENCE_HANGOVER_MS)
    }
}

/// Sender side: encodes frames in the requested mode. Keeps the ADPCM blocks of the
/// previous frames to append them as redundancy. Allocation-free after `new`.
pub struct LinkEncoder {
    /// `None`: silence frames disabled, quiet frames are sent as they are.
    gate: Option<SilenceGate>,
    mono: AdpcmEncoder<1>,
    stereo: AdpcmEncoder<2>,
    /// Previous ADPCM blocks, newest first.
    history: [Vec<u8>; MAX_REDUNDANCY],
    history_len: usize,
    history_channels: usize,
    block: Vec<u8>,
}

impl LinkEncoder {
    /// `samples_per_channel`: frame length (`FRAME_SIZE`).
    pub fn new(samples_per_channel: usize) -> Self {
        let cap = adpcm_block_len(samples_per_channel, 2);
        Self {
            gate: Some(SilenceGate::default()),
            mono: AdpcmEncoder::default(),
            stereo: AdpcmEncoder::default(),
            history: std::array::from_fn(|_| Vec::with_capacity(cap)),
            history_len: 0,
            history_channels: 0,
            block: Vec::with_capacity(cap),
        }
    }

    /// Silence frames on (default) or off (every frame sent as it is).
    pub fn set_silence_frames(&mut self, on: bool) {
        if on != self.gate.is_some() {
            self.gate = on.then(SilenceGate::default);
        }
    }

    /// Appends the payload of one frame (`channels` interleaved) to `out` and returns
    /// the codec id to put in the packet. Must be called once per sequence number, so
    /// the history matches `seq - 1`, `seq - 2`.
    pub fn encode(
        &mut self,
        pcm: &[f32],
        channels: usize,
        mode: LinkMode,
        out: &mut Vec<u8>,
    ) -> CodecId {
        let stereo = channels == 2;
        if self.gate.as_mut().is_some_and(|g| g.is_silent(pcm)) {
            // Nothing to copy as redundancy: a lost silence frame is concealed with
            // what came before it, which was quiet too.
            self.history_len = 0;
            return if stereo {
                CodecId::SilenceStereo
            } else {
                CodecId::Silence
            };
        }
        let LinkMode::Adpcm { redundancy } = mode else {
            self.history_len = 0;
            return if stereo {
                Pcm16Stereo.encode(pcm, out);
                CodecId::Pcm16Stereo
            } else {
                Pcm16.encode(pcm, out);
                CodecId::Pcm16
            };
        };
        if channels != self.history_channels {
            self.history_len = 0;
            self.history_channels = channels;
        }
        self.block.clear();
        if stereo {
            self.stereo.encode_block(pcm, &mut self.block);
        } else {
            self.mono.encode_block(pcm, &mut self.block);
        }
        let r = (redundancy as usize).min(self.history_len);
        out.push(r as u8);
        out.extend_from_slice(&self.block);
        for h in &self.history[..r] {
            out.extend_from_slice(h);
        }
        // Rotating moves the Vecs (no allocation); the oldest one is reused.
        self.history.rotate_right(1);
        self.history[0].clear();
        self.history[0].extend_from_slice(&self.block);
        self.history_len = (self.history_len + 1).min(MAX_REDUNDANCY);
        if stereo {
            CodecId::AdpcmStereo
        } else {
            CodecId::Adpcm
        }
    }
}

/// Receiver side: decodes any codec into interleaved stereo frames (mono sources are
/// duplicated, so consumers have a single code path), including redundant copies.
pub struct LinkDecoder {
    decoder: Box<dyn AudioDecoder>,
    mono: Vec<f32>,
    frame: Vec<f32>,
}

impl LinkDecoder {
    pub fn new(samples_per_channel: usize) -> Self {
        Self {
            decoder: decoder_for(CodecId::Pcm16 as u8).expect("PCM16 always available"),
            mono: vec![0.0; samples_per_channel],
            frame: vec![0.0; 2 * samples_per_channel],
        }
    }

    /// Selects the decoder for `codec` and returns how many frames `payload` carries
    /// (1 + redundant copies). Decoders are zero-sized: switching never allocates.
    pub fn frames(&mut self, codec: u8, payload: &[u8]) -> Result<usize, CodecError> {
        if self.decoder.id() as u8 != codec {
            self.decoder = decoder_for(codec)?;
        }
        self.decoder.frame_count(payload)
    }

    /// Decodes frame `age` (0 = the packet's own) of the payload given to [`frames`].
    ///
    /// [`frames`]: Self::frames
    pub fn decode(&mut self, payload: &[u8], age: usize) -> Result<&[f32], CodecError> {
        if self.stereo() {
            self.decoder.decode_frame(payload, age, &mut self.frame)?;
        } else {
            self.decoder.decode_frame(payload, age, &mut self.mono)?;
            for (lr, &s) in self.frame.as_chunks_mut::<2>().0.iter_mut().zip(&self.mono) {
                *lr = [s, s];
            }
        }
        Ok(&self.frame)
    }

    /// The current source is stereo.
    pub fn stereo(&self) -> bool {
        self.decoder.channels() == 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: usize = 128;

    fn frame(v: f32) -> Vec<f32> {
        vec![v; N]
    }

    #[test]
    fn mode_wire_values_roundtrip_and_clamp() {
        for m in [
            LinkMode::Pcm,
            LinkMode::Adpcm { redundancy: 0 },
            LinkMode::DEGRADED,
        ] {
            assert_eq!(LinkMode::from_wire(m.to_wire()), m);
        }
        assert_eq!(LinkMode::from_wire(200), LinkMode::DEGRADED);
    }

    #[test]
    fn redundant_copies_rebuild_previous_frames() {
        let mut enc = LinkEncoder::new(N);
        let mut dec = LinkDecoder::new(N);
        let mut payload = Vec::new();
        for (i, v) in [0.1f32, 0.2, 0.3].into_iter().enumerate() {
            payload.clear();
            let id = enc.encode(&frame(v), 1, LinkMode::DEGRADED, &mut payload);
            assert_eq!(id, CodecId::Adpcm);
            assert_eq!(
                dec.frames(id as u8, &payload).unwrap(),
                i + 1,
                "copies build up"
            );
        }
        // Third packet: its own frame, then copies of the two previous ones.
        for (age, v) in [(0, 0.3f32), (1, 0.2), (2, 0.1)] {
            let out = dec.decode(&payload, age).unwrap();
            assert!((out[N - 1] - v).abs() < 0.01, "age {age}: {}", out[N - 1]);
            assert_eq!(out[0], out[1], "mono duplicated on both sides");
        }
        assert!(dec.decode(&payload, 3).is_err());
        assert!(payload.len() < 2 * N, "3 ADPCM frames < 1 PCM16 frame");
    }

    #[test]
    fn pcm_mode_and_channel_change_reset_the_history() {
        let mut enc = LinkEncoder::new(N);
        let mut dec = LinkDecoder::new(N);
        let mut p = Vec::new();
        enc.encode(&frame(0.1), 1, LinkMode::DEGRADED, &mut p);
        p.clear();
        assert_eq!(
            enc.encode(&frame(0.1), 1, LinkMode::Pcm, &mut p),
            CodecId::Pcm16
        );
        assert_eq!(dec.frames(CodecId::Pcm16 as u8, &p).unwrap(), 1);
        p.clear();
        enc.encode(&frame(0.1), 1, LinkMode::DEGRADED, &mut p);
        p.clear();
        let id = enc.encode(&vec![0.1; 2 * N], 2, LinkMode::DEGRADED, &mut p);
        assert_eq!(id, CodecId::AdpcmStereo);
        assert_eq!(
            dec.frames(id as u8, &p).unwrap(),
            1,
            "no mono copy in a stereo packet"
        );
        assert!(dec.stereo());
    }

    #[test]
    fn quiet_frames_become_silence_after_the_hangover_and_loud_ones_go_out_at_once() {
        let hangover = frames_for_ms(SILENCE_HANGOVER_MS) as usize;
        let mut enc = LinkEncoder::new(N);
        let mut dec = LinkDecoder::new(N);
        let mut p = Vec::new();
        let quiet = frame(1e-4);
        for _ in 0..hangover {
            p.clear();
            assert_eq!(enc.encode(&quiet, 1, LinkMode::Pcm, &mut p), CodecId::Pcm16);
        }
        p.clear();
        let id = enc.encode(&quiet, 1, LinkMode::Pcm, &mut p);
        assert_eq!((id, p.len()), (CodecId::Silence, 0));
        assert_eq!(dec.frames(id as u8, &p).unwrap(), 1);
        assert!(dec.decode(&p, 0).unwrap().iter().all(|&s| s == 0.0));
        // One loud sample: its frame is sent as it is, in any mode.
        let mut onset = quiet.clone();
        onset[N - 1] = 0.5;
        p.clear();
        assert_eq!(
            enc.encode(&onset, 1, LinkMode::DEGRADED, &mut p),
            CodecId::Adpcm
        );
        assert_eq!(
            dec.frames(CodecId::Adpcm as u8, &p).unwrap(),
            1,
            "no copy of silence"
        );
        // Stereo, and the gate can be turned off.
        let mut enc = LinkEncoder::new(N);
        let silent = vec![0.0; 2 * N];
        let ids: Vec<_> = (0..=hangover)
            .map(|_| enc.encode(&silent, 2, LinkMode::Pcm, &mut Vec::new()))
            .collect();
        assert_eq!(ids[hangover], CodecId::SilenceStereo);
        enc.set_silence_frames(false);
        assert_eq!(
            enc.encode(&silent, 2, LinkMode::Pcm, &mut Vec::new()),
            CodecId::Pcm16Stereo
        );
    }

    #[test]
    fn a_silence_payload_must_be_empty() {
        let mut dec = LinkDecoder::new(N);
        dec.frames(CodecId::SilenceStereo as u8, &[]).unwrap();
        assert!(dec.stereo());
        assert!(dec.decode(&[1], 0).is_err());
    }

    #[test]
    fn adapter_degrades_on_rtt_rise_but_not_on_distance() {
        let mut a = LinkAdapter::default();
        // A far but stable server: 80 ms is the baseline, nothing to fix.
        for _ in 0..20 {
            assert_eq!(a.update(Some(80_000), 0), LinkMode::Pcm);
        }
        assert_eq!(
            a.update(Some(95_000), 0),
            LinkMode::Pcm,
            "one spike is tolerated"
        );
        assert_eq!(a.update(Some(95_000), 0), LinkMode::DEGRADED);
        assert_eq!(a.reason(), LinkReason::RttRise);
    }

    #[test]
    fn adapter_degrades_on_loss_and_recovers_with_backoff() {
        let mut a = LinkAdapter::default();
        let mut loss = 0;
        a.update(Some(20_000), loss);
        loss += 3;
        assert_eq!(a.update(Some(20_000), loss), LinkMode::DEGRADED);
        assert_eq!(a.reason(), LinkReason::Loss);
        let mut reports = 0;
        while a.update(Some(20_000), loss) != LinkMode::Pcm {
            reports += 1;
        }
        assert_eq!(reports + 1, CLEAN_REPORTS);
        // Degrades again right away: the next hold is twice as long.
        loss += 3;
        assert_eq!(a.update(Some(20_000), loss), LinkMode::DEGRADED);
        let mut reports = 0;
        while a.update(Some(20_000), loss) != LinkMode::Pcm {
            reports += 1;
        }
        assert_eq!(reports + 1, 2 * CLEAN_REPORTS);
    }
}
