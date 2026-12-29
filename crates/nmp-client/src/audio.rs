//! Audio device I/O with cpal (ASIO or WASAPI on Windows, CoreAudio on macOS, ALSA/JACK on Linux).
//!
//! Host choice matters most on Windows: WASAPI shared mode delivers 10 ms blocks
//! whatever buffer is requested, while ASIO (audio interface drivers) honours small
//! buffers (64-128 samples). ASIO is therefore preferred when a driver is installed.
//!
//! Devices run at 48 kHz when they support it. Otherwise (e.g. 44.1 kHz-only guitar
//! multi-effects) the callbacks convert between the device rate and the 48 kHz
//! network rate with `nmp_core::resample` (24 samples = 0.5 ms of added delay): the
//! input before the effects, so effects and captured amps run at 48 kHz whatever the
//! device runs at, and the output back.
//!
//! Real-time rules followed in the callbacks: no allocation, no blocking lock
//! (`try_lock` only), no logging. The input callback encodes and sends a packet
//! as soon as a full frame is captured (non-blocking socket), which avoids the
//! extra wake-up latency of handing the frame to another thread.
//!
//! Settings that can change while playing (gains, test tone, input mixer) and level
//! meters are shared with the UI through [`AudioControls`] atomics, read once per
//! callback.
//!
//! Input mixer (on demand, any interface): up to [`MIXER_STRIPS`] inputs
//! can be mixed here, sample by sample in the input callback, into the one or two
//! channels that are sent (mono, stereo or "2 tracks"). No buffering, so no added
//! latency, and the protocol, the upload and the server are unchanged.
//!
//! Tuner: while it is open, the input callback copies the tuned input into a lock-free
//! ring read by the `tuner` thread, and silences that input in what is sent. The sent
//! samples never go through the ring, so no added latency.
//!
//! Effects: each voice, guitar or bass goes through its own chain
//! (`nmp_core::effects`) as soon as it is read, sample by sample, then feeds a reverb
//! (`nmp_core::reverb`). The echoes and the reverb's tail are added to what is sent and to
//! the local monitor. The sound itself is never delayed, so no added latency; with
//! everything off nothing is computed and the inputs are sent bit-exact.

use crate::captured_amp::{self, AmpFile, AmpPlayer, LoadedAmp};
#[cfg(target_os = "linux")]
use crate::forced_quantum::SessionQuantum;
use crate::net::{now_us, AudioSender, NetStats};
use crate::playback::JitterPlayer;
use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, FromSample, SampleFormat, SizedSample, Stream, StreamConfig, SupportedBufferSize,
    SupportedStreamConfig,
};
use nmp_core::audio::{FRAME_SIZE, SAMPLE_RATE};
use nmp_core::dsp::soft_clip_from;
use nmp_core::effects::{InputChain, InputEffects};
use nmp_core::loudness::{MAX_GAIN_DB, MIN_GAIN_DB};
use nmp_core::metronome::{ClickSchedule, LocalClick};
use nmp_core::protocol::ClickInfo;
use nmp_core::resample::{PullResampler, PushResampler};
use nmp_core::reverb::Reverb;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Capacity of the software local-monitor ring (input -> output), in samples
/// (interleaved L/R pairs).
const MONITOR_RING: usize = 8192;
/// Monitor backlog allowed when the driver picks the buffer size, in frames.
const DEFAULT_MONITOR_BACKLOG: usize = 512;
/// Name of the ASIO host as reported by cpal.
const ASIO: &str = "ASIO";

/// How the input channels are sent to the band.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum InputMode {
    /// One channel (`input_channel`).
    #[default]
    Mono,
    /// `input_channel` left, `input_channel_2` right: one stereo source (keyboards,
    /// stereo effects). 2x uplink.
    Stereo,
    /// `input_channel` and `input_channel_2` as two independent tracks (e.g. voice and
    /// guitar), each with its own fader and pan on the server. Same uplink as stereo.
    Split,
}

impl InputMode {
    /// Frames carry two channels.
    pub fn two_channels(self) -> bool {
        self != Self::Mono
    }
}

/// Most inputs the input mixer takes (strips of the client's virtual console).
pub const MIXER_STRIPS: usize = 8;
/// Top of a mixer strip's fader (linear gain, +6 dB), like the server console's.
pub const MIXER_MAX_GAIN: f32 = 2.0;
/// Loudest an input can get in the mix: its Gain knob (`MAX_GAIN_DB`, a factor of 15.9)
/// and its fader both at the top.
const MAX_COEFFICIENT: f32 = 32.0;

/// Reverb of one input.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ReverbSend {
    pub on: bool,
    /// Loudness of the tail, 0..=1 (1: about as loud as the input).
    pub amount: f32,
}

impl Default for ReverbSend {
    fn default() -> Self {
        Self {
            on: false,
            amount: 0.25,
        }
    }
}

impl ReverbSend {
    /// Level of the input in its reverb; 0 when switched off.
    fn level(self) -> f32 {
        if self.on {
            sanitize(self.amount, 1.0)
        } else {
            0.0
        }
    }
}

/// One strip of the input mixer: strip `i` is input `i` of the interface.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct MixerStrip {
    /// Gain knob (dB), to bring a quiet input up to the others: it adds to the fader, which
    /// then only balances. A soundcheck never changes it.
    pub gain_db: f32,
    /// Fader, linear gain 0 (silence) ..= [`MIXER_MAX_GAIN`].
    pub gain: f32,
    /// -1 = left .. +1 = right (stereo mode).
    pub pan: f32,
    /// Track the strip goes to in "2 tracks" mode: 0 or 1.
    pub track: usize,
    pub mute: bool,
    /// Effects of the input while it is a voice, before the fader, and its reverb, taken
    /// after the fader and mute.
    pub voice_effects: InputEffects,
    pub voice_reverb: ReverbSend,
    /// The same while it is an electric guitar: an input that changes instrument gets
    /// back the settings it had with it.
    pub guitar_effects: InputEffects,
    pub guitar_reverb: ReverbSend,
    /// And while it is a bass.
    pub bass_effects: InputEffects,
    pub bass_reverb: ReverbSend,
    /// And while it is an acoustic guitar.
    pub acoustic_effects: InputEffects,
    pub acoustic_reverb: ReverbSend,
}

/// Levels of an input: as it comes from the interface (it may clip there), then after its
/// effects, before its fader. The second one is for the strips of the mixer only: without
/// it, what is sent has its own meters.
pub type StripPeak = [f32; 2];

impl MixerStrip {
    /// Gain from the effects to the mix: the knob and the fader, unless muted. The settings
    /// file may hold anything.
    pub fn level(&self) -> f32 {
        if self.mute {
            return 0.0;
        }
        let fader = if self.gain.is_finite() {
            self.gain.clamp(0.0, MIXER_MAX_GAIN)
        } else {
            1.0
        };
        fader * self.knob()
    }

    /// The gain knob alone, linear.
    pub fn knob(&self) -> f32 {
        let db = if self.gain_db.is_finite() {
            self.gain_db.clamp(MIN_GAIN_DB, MAX_GAIN_DB)
        } else {
            0.0
        };
        10f32.powf(db / 20.0)
    }
}

impl Default for MixerStrip {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            gain: 1.0,
            pan: 0.0,
            track: 0,
            mute: false,
            voice_effects: InputEffects::default(),
            voice_reverb: ReverbSend::default(),
            guitar_effects: InputEffects::default(),
            guitar_reverb: ReverbSend::default(),
            bass_effects: InputEffects::default(),
            bass_reverb: ReverbSend::default(),
            acoustic_effects: InputEffects::default(),
            acoustic_reverb: ReverbSend::default(),
        }
    }
}

/// Six signals side by side: the two sent channels, what feeds the reverb of each one,
/// and the echoes of the inputs in each one. Only "2 tracks" mode uses the second reverb:
/// a track must not carry the tail of the other. In mono and stereo a single reverb
/// serves both channels.
type Bus = [f32; 6];

/// Level of each input in the two sent channels and in their reverbs.
pub type InputMix = [[f32; 4]; MIXER_STRIPS];

/// Coefficients of each strip into the two sent channels: (left, right) in stereo,
/// (track 1, track 2) in "2 tracks" mode. In mono only the first one is sent (both are
/// equal, so the local monitor hears the mix centred). A muted strip is silent. Pan
/// uses the server's balance law (centre = unity on both sides). The reverb takes the
/// strips that ask for it, each at its own level, after their fader and mute.
/// `reverbs`: the one in use on each strip (none beyond the slice).
pub fn mixer_coefficients(
    strips: &[MixerStrip],
    reverbs: &[ReverbSend],
    mode: InputMode,
) -> InputMix {
    let strips = &strips[..strips.len().min(MIXER_STRIPS)];
    let mut out = [[0.0; 4]; MIXER_STRIPS];
    for (i, (c, s)) in out.iter_mut().zip(strips).enumerate() {
        if s.mute {
            continue;
        }
        let g = s.level();
        let [l, r] = match mode {
            InputMode::Mono => [g, g],
            InputMode::Stereo => {
                let pan = if s.pan.is_finite() {
                    s.pan.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                [g * (1.0 - pan).min(1.0), g * (1.0 + pan).min(1.0)]
            }
            InputMode::Split if s.track == 1 => [0.0, g],
            InputMode::Split => [g, 0.0],
        };
        let send = g * reverbs.get(i).map_or(0.0, |r| r.level());
        *c = match mode {
            InputMode::Split if s.track == 1 => [l, r, 0.0, send],
            _ => [l, r, send, 0.0],
        };
    }
    out
}

/// Without the input mixer the inputs are sent as they are: this only says how much each
/// one feeds the reverb. `sends`: tracks 1 and 2; mono and stereo are one source, the
/// first.
pub fn reverb_coefficients(sends: [ReverbSend; 2], mode: InputMode) -> InputMix {
    let level = sends.map(ReverbSend::level);
    let mut out = [[0.0; 4]; MIXER_STRIPS];
    match mode {
        InputMode::Mono => out[0][2] = level[0],
        InputMode::Stereo => {
            out[0][2] = 0.5 * level[0];
            out[1][2] = 0.5 * level[0];
        }
        InputMode::Split => {
            out[0][2] = level[0];
            out[1][3] = level[1];
        }
    }
    out
}

/// Device-level settings, fixed for the lifetime of the streams.
#[derive(Debug, Clone, Default)]
pub struct AudioOptions {
    /// Audio host/driver API (e.g. "ASIO", "WASAPI"); `None` = [`preferred_host`].
    pub host: Option<String>,
    /// Input device name: exact match first, then substring (default device if `None`).
    pub input_device: Option<String>,
    /// Ignored with ASIO, where playback always uses the input's driver.
    pub output_device: Option<String>,
    /// Which channel of the input device carries the instrument (0-based).
    pub input_channel: usize,
    /// Second channel (0-based), used by [`InputMode::Stereo`] and [`InputMode::Split`].
    pub input_channel_2: usize,
    pub input_mode: InputMode,
    /// Input channels (0-based) of the input mixer's strips, at most [`MIXER_STRIPS`]
    /// (more are ignored). Empty: no mixer, `input_channel`(s) are sent as is. The
    /// strips' levels are live settings ([`AudioControls::set_input_mix`]).
    pub mixer: Vec<usize>,
    /// Requested device buffer in frames (`None` = driver default).
    pub buffer_frames: Option<u32>,
}

/// What was actually opened (for display).
#[derive(Debug, Clone)]
pub struct StreamInfo {
    pub host: String,
    pub input: String,
    pub output: String,
    pub input_rate: u32,
    pub output_rate: u32,
    /// Device buffer asked by the user / requested from the driver (`None` = driver
    /// default). They differ when the driver did not accept the user's size.
    pub buffer_wanted: Option<u32>,
    pub buffer_requested: Option<u32>,
    /// Buffer sizes the driver accepted when the streams were opened.
    pub buffer_range: Option<(u32, u32)>,
}

impl StreamInfo {
    /// True when at least one direction goes through the sample-rate converter.
    pub fn resampling(&self) -> bool {
        self.input_rate != SAMPLE_RATE || self.output_rate != SAMPLE_RATE
    }

    /// Why the buffer is not the one the user chose, if it is not.
    pub fn buffer_note(&self) -> Option<String> {
        if self.buffer_wanted == self.buffer_requested {
            return None;
        }
        let (min, max) = self.buffer_range?;
        let used = self
            .buffer_requested
            .map_or(t!("audio.its_default").to_owned(), |b| b.to_string());
        Some(if min == max {
            t!("audio.accepts_one", samples = min, used = used)
        } else {
            t!("audio.accepts", least = min, most = max, used = used)
        })
    }
}

/// A cabinet response on its way to the input callback, which copies it when `version`
/// changes. It only ever tries the lock, and never frees anything.
#[derive(Debug, Default)]
struct CabinetSlot {
    version: AtomicU32,
    /// At 48 kHz; empty: the built-in speaker.
    ir: Mutex<Vec<f32>>,
}

/// A captured amp on its way to the input callback, which takes `next` when `version`
/// changes and leaves the one it played there: only the UI thread frees it.
#[derive(Debug, Default)]
struct AmpSlot {
    version: AtomicU32,
    next: Mutex<Option<Box<LoadedAmp>>>,
    /// What `next` was built from, to build it again for another audio stream.
    file: Mutex<Option<Arc<AmpFile>>>,
}

/// Lock-free settings and meters shared between the audio callbacks and the UI.
#[derive(Debug)]
pub struct AudioControls {
    /// Input gain of each track (linear). Track 2 is only
    /// used by the "2 tracks" mode; mono and stereo use track 1 for both sides.
    input_gain: [AtomicU32; 2],
    monitor_gain: AtomicU32,
    /// Headphones level, applied to everything played (server mix + local monitor).
    output_gain: AtomicU32,
    test_tone: AtomicBool,
    /// Sent levels: first input channel, and second channel (stereo / split modes).
    input_peak: AtomicU32,
    input_peak_2: AtomicU32,
    output_peak: AtomicU32,
    /// The local monitor plays the reverb and the echoes alone, on top of the interface's
    /// own direct monitoring of the voice.
    monitor_reverb_only: AtomicBool,
    /// Coefficients of each input ([`mixer_coefficients`], [`reverb_coefficients`]), and
    /// the levels of each input ([`StripPeak`]).
    input_mix: [[AtomicU32; 4]; MIXER_STRIPS],
    /// Gain knob of each strip (linear, 1 without the mixer): already in `input_mix`, but its
    /// compressor, before it, must know how loud the input ends up.
    strip_gain: [AtomicU32; MIXER_STRIPS],
    mixer_peak: [[AtomicU32; 2]; MIXER_STRIPS],
    /// Effects of each input ([`InputEffects::to_params`]).
    input_effects: [[AtomicU32; InputEffects::PARAMS]; MIXER_STRIPS],
    /// Guitar cabinet response of each input.
    cabinets: [CabinetSlot; MIXER_STRIPS],
    /// Captured amp of each input.
    amps: [AmpSlot; MIXER_STRIPS],
    /// Input being tuned + 1; 0 = tuner closed.
    tuned_input: AtomicU32,
    /// Samples per callback actually delivered by the driver (may differ from the request).
    input_block: AtomicU32,
    output_block: AtomicU32,
    /// Driver-reported latency (µs, smoothed): capture -> input callback, and output
    /// callback -> playback. 0 = the driver gives no timestamps.
    input_latency_us: AtomicU32,
    output_latency_us: AtomicU32,
    /// When the input callback last fed the local monitor (`now_us`), and how long the
    /// monitor waits between the two callbacks, on top of the latencies above.
    monitor_fed_us: AtomicU64,
    monitor_wait_us: AtomicU32,
    /// First fatal stream error reported by the driver (never touched by the audio
    /// callbacks themselves; only by cpal's error callback and the UI thread).
    stream_error: Mutex<Option<String>>,
}

impl AudioControls {
    /// `input_gain_db`: GAIN of tracks 1 and 2 (dB).
    pub fn new(input_gain_db: [f32; 2], monitor_gain: f32, test_tone: bool) -> Self {
        let c = Self {
            input_gain: [AtomicU32::new(0), AtomicU32::new(0)],
            monitor_gain: AtomicU32::new(0),
            output_gain: AtomicU32::new(1.0f32.to_bits()),
            test_tone: AtomicBool::new(test_tone),
            input_peak: AtomicU32::new(0),
            input_peak_2: AtomicU32::new(0),
            output_peak: AtomicU32::new(0),
            monitor_reverb_only: AtomicBool::new(false),
            input_mix: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU32::new(0))),
            strip_gain: std::array::from_fn(|_| AtomicU32::new(1.0f32.to_bits())),
            mixer_peak: Default::default(),
            input_effects: std::array::from_fn(|_| {
                let off = InputEffects::default().to_params();
                off.map(|v| AtomicU32::new(v.to_bits()))
            }),
            cabinets: Default::default(),
            amps: Default::default(),
            tuned_input: AtomicU32::new(0),
            input_block: AtomicU32::new(0),
            output_block: AtomicU32::new(0),
            input_latency_us: AtomicU32::new(0),
            output_latency_us: AtomicU32::new(0),
            monitor_fed_us: AtomicU64::new(0),
            monitor_wait_us: AtomicU32::new(0),
            stream_error: Mutex::new(None),
        };
        c.set_input_gain_db(0, input_gain_db[0]);
        c.set_input_gain_db(1, input_gain_db[1]);
        c.set_monitor_gain(monitor_gain);
        c
    }

    /// Input gain of `track` (0 or 1) in dB, clamped to the soundcheck range
    /// (`nmp_core::loudness`, -40..+24 dB). Set by the user or a
    /// soundcheck.
    pub fn set_input_gain_db(&self, track: usize, db: f32) {
        if let Some(a) = self.input_gain.get(track) {
            let db = if db.is_finite() {
                db.clamp(MIN_GAIN_DB, MAX_GAIN_DB)
            } else {
                0.0
            };
            store_f32(a, 10f32.powf(db / 20.0));
        }
    }

    /// Input gain of `track` (0 or 1) in dB.
    pub fn input_gain_db(&self, track: usize) -> f32 {
        let g = self.input_gain.get(track).map_or(1.0, load_f32);
        (20.0 * g.max(1e-6).log10()).clamp(MIN_GAIN_DB, MAX_GAIN_DB)
    }

    /// Software local monitor level (0 = off), clamped to 0..=2.
    pub fn set_monitor_gain(&self, g: f32) {
        store_f32(&self.monitor_gain, sanitize(g, 2.0));
    }

    /// The local monitor plays the reverb and the echoes without the voice.
    pub fn set_monitor_reverb_only(&self, on: bool) {
        self.monitor_reverb_only.store(on, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn monitor_gain(&self) -> f32 {
        load_f32(&self.monitor_gain)
    }

    #[cfg(test)]
    pub fn monitor_reverb_only(&self) -> bool {
        self.monitor_reverb_only.load(Ordering::Relaxed)
    }

    /// Linear headphones level, clamped to 0..=2.
    pub fn set_output_gain(&self, g: f32) {
        store_f32(&self.output_gain, sanitize(g, 2.0));
    }

    pub fn set_test_tone(&self, on: bool) {
        self.test_tone.store(on, Ordering::Relaxed);
    }

    /// Peak level sent to the server since the previous call (resets it); with two
    /// channels, the first one.
    pub fn take_input_peak(&self) -> f32 {
        f32::from_bits(self.input_peak.swap(0, Ordering::Relaxed))
    }

    /// Peak level of the second input channel (stereo / split modes), resets it.
    pub fn take_input_peak_2(&self) -> f32 {
        f32::from_bits(self.input_peak_2.swap(0, Ordering::Relaxed))
    }

    /// Peak level played to the headphones since the previous call (resets it).
    pub fn take_output_peak(&self) -> f32 {
        f32::from_bits(self.output_peak.swap(0, Ordering::Relaxed))
    }

    /// Input levels, from [`mixer_coefficients`] with the input mixer, else from
    /// [`reverb_coefficients`]; applied at the next callback.
    pub fn set_input_mix(&self, mix: &InputMix) {
        for (a, m) in self.input_mix.iter().zip(mix) {
            for (a, &v) in a.iter().zip(m) {
                store_f32(a, sanitize(v, MAX_COEFFICIENT));
            }
        }
    }

    /// Gain knobs ([`MixerStrip::knob`]) of the strips, none without the input mixer.
    pub fn set_strip_gains(&self, strips: &[MixerStrip]) {
        for (i, a) in self.strip_gain.iter().enumerate() {
            store_f32(a, strips.get(i).map_or(1.0, MixerStrip::knob));
        }
    }

    fn input_mix(&self) -> InputMix {
        std::array::from_fn(|i| self.input_mix[i].each_ref().map(load_f32))
    }

    /// Effects of each input: strips of the mixer, else the two channels sent. Applied
    /// at the next callback, which clamps them.
    pub fn set_input_effects(&self, effects: &[InputEffects; MIXER_STRIPS]) {
        for (a, e) in self.input_effects.iter().zip(effects) {
            for (a, v) in a.iter().zip(e.to_params()) {
                store_f32(a, v);
            }
        }
    }

    /// Cabinet response of an input (`nmp_core::cabinet`), empty: the built-in speaker.
    /// Same inputs as [`Self::set_input_effects`].
    pub fn set_cabinet(&self, input: usize, ir: &[f32]) {
        let Some(slot) = self.cabinets.get(input) else {
            return;
        };
        if let Ok(mut taps) = slot.ir.lock() {
            taps.clear();
            taps.extend_from_slice(ir);
        }
        slot.version.fetch_add(1, Ordering::Release);
    }

    /// Captured amps of some inputs; none: the built-in amp. Same inputs as
    /// [`Self::set_input_effects`]. Builds them: never call this from an audio callback.
    pub fn set_amps(&self, amps: Vec<(usize, Option<Arc<AmpFile>>)>) {
        // All built first: they then change together, and with the effects set just after.
        let build = |file: &Option<Arc<AmpFile>>| file.as_ref().and_then(|f| f.build());
        let built: Vec<_> = amps.iter().map(|(_, file)| build(file)).collect();
        for ((input, file), next) in amps.into_iter().zip(built) {
            let Some(slot) = self.amps.get(input) else {
                continue;
            };
            if let Ok(mut kept) = slot.file.lock() {
                *kept = file;
            }
            let old = slot.next.lock().map(|mut waiting| {
                // Under the lock: the callback never takes an amp for the version before.
                slot.version.fetch_add(1, Ordering::Release);
                std::mem::replace(&mut *waiting, next)
            });
            // Only now: the callback must not find the lock taken while memory is freed.
            drop(old);
        }
    }

    /// The captured amps for a new audio stream: they play at 48 kHz, whatever the
    /// interface runs at (the input is converted to 48 kHz before the effects).
    fn amp_players(&self) -> Box<[AmpPlayer]> {
        let player = |slot: &AmpSlot| {
            // Read first: a capture chosen meanwhile has a newer one, and is taken later.
            let version = slot.version.load(Ordering::Acquire);
            let file = slot.file.lock().map_or(None, |f| f.clone());
            AmpPlayer::new(SAMPLE_RATE, file.and_then(|f| f.build()), version)
        };
        self.amps.iter().map(player).collect()
    }

    /// Levels of an input since the previous call (resets them): a strip of the mixer, else
    /// the first or second channel sent.
    pub fn take_mixer_peak(&self, strip: usize) -> StripPeak {
        self.mixer_peak.get(strip).map_or([0.0; 2], |peaks| {
            peaks
                .each_ref()
                .map(|a| f32::from_bits(a.swap(0, Ordering::Relaxed)))
        })
    }

    /// Opens the tuner on an input, or closes it (`None`); applied at the next callback.
    /// `input`: a strip of the input mixer, else the track (0 or 1). The input is not
    /// sent to the band meanwhile. Use `tuner::Tuner::set`, which also wakes its thread.
    pub fn set_tuned_input(&self, input: Option<usize>) {
        let v = input.map_or(0, |i| i as u32 + 1);
        self.tuned_input.store(v, Ordering::Relaxed);
    }

    pub fn tuned_input(&self) -> Option<usize> {
        let v = self.tuned_input.load(Ordering::Relaxed);
        v.checked_sub(1).map(|i| i as usize)
    }

    /// A fatal driver error (e.g. an ASIO reset request), if one happened. The session
    /// must then be closed: continuing to stream after a driver asked for a reset is
    /// what makes some drivers (Line 6 POD X3) crash and stay unusable until replugged.
    pub fn stream_error(&self) -> Option<String> {
        self.stream_error.lock().ok().and_then(|e| e.clone())
    }

    /// Forgets a previous session's error (the controls outlive sessions in the GUI).
    pub fn clear_stream_error(&self) {
        if let Ok(mut slot) = self.stream_error.lock() {
            *slot = None;
        }
    }

    /// Delay of the local monitor between the input and the output callback (µs): to add
    /// to [`Self::device_latencies`] for what musicians hear of themselves.
    pub fn monitor_wait_us(&self) -> u32 {
        self.monitor_wait_us.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn fail_for_tests(&self, why: &str) {
        *self.stream_error.lock().unwrap() = Some(why.to_owned());
    }

    fn report_stream_error(&self, input: bool, e: &cpal::Error) {
        // Xruns (driver overload) are recoverable: the stream keeps running.
        if matches!(e.kind(), cpal::ErrorKind::Xrun) {
            return;
        }
        tracing::error!(input, "stream error: {e}");
        // try_lock: cpal may call this from a driver thread; never wait there.
        if let Ok(mut slot) = self.stream_error.try_lock() {
            slot.get_or_insert_with(|| {
                if input {
                    t!("error.driver_input", error = e)
                } else {
                    t!("error.driver_output", error = e)
                }
            });
        }
    }

    /// Last callback sizes (input, output) in device samples per channel; 0 = not started.
    pub fn device_blocks(&self) -> (u32, u32) {
        (
            self.input_block.load(Ordering::Relaxed),
            self.output_block.load(Ordering::Relaxed),
        )
    }

    /// Driver-reported (input, output) latency in µs; 0 = not reported.
    pub fn device_latencies(&self) -> (u32, u32) {
        (
            self.input_latency_us.load(Ordering::Relaxed),
            self.output_latency_us.load(Ordering::Relaxed),
        )
    }
}

/// Smooths a driver latency measurement and publishes it (lock-free, callback-safe).
fn publish_latency(avg: &mut f32, sample: Option<std::time::Duration>, out: &AtomicU32) {
    const SMOOTHING: f32 = 0.05;
    let Some(d) = sample else {
        return;
    };
    let us = d.as_secs_f32() * 1e6;
    *avg = if *avg == 0.0 {
        us
    } else {
        *avg + (us - *avg) * SMOOTHING
    };
    out.store(*avg as u32, Ordering::Relaxed);
}

/// How long the local monitor waits between the callbacks. `queued`: samples per channel
/// (48 kHz) the output callback finds in the ring, `since_fed_us` after the input callback
/// added the last `block` samples (at `rate`). The start of that block is where the
/// driver's input latency is counted from: what was queued before it waits longer.
fn monitor_wait(queued: usize, block: u32, rate: u32, since_fed_us: u64) -> std::time::Duration {
    let queued_us = queued as f64 * 1e6 / SAMPLE_RATE as f64;
    let block_us = block as f64 * 1e6 / rate as f64;
    let us = queued_us - block_us + since_fed_us as f64;
    std::time::Duration::from_micros(us.max(0.0) as u64)
}

fn sanitize(g: f32, max: f32) -> f32 {
    if g.is_finite() {
        g.clamp(0.0, max)
    } else {
        0.0
    }
}

fn store_f32(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Ordering::Relaxed);
}

fn load_f32(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}

/// For non-negative floats, IEEE-754 bit patterns sort like the values, so an
/// integer `fetch_max` is a lock-free float max.
fn publish_peak(a: &AtomicU32, peak: f32) {
    a.fetch_max(peak.min(4.0).to_bits(), Ordering::Relaxed);
}

/// Knee of the input mixer's limiter: -0.45 dBFS. Below it the mix is sent bit-exact,
/// as without the mixer; above it, it bends smoothly towards full scale instead of
/// clipping hard in the 16-bit encoding (a sum of inputs can exceed full scale).
const MIXER_LIMIT_KNEE: f32 = 0.95;

/// Input mixer's limiter on the sent pair. With `meter`, the peaks are taken before it,
/// so that the Sent meters still show a mix that is too hot (above 0 dBFS).
/// Memoryless: no latency.
#[inline]
fn limit_mix(x: [f32; 2], meter: Option<&mut [f32; 2]>) -> [f32; 2] {
    if let Some(peak) = meter {
        peak[0] = peak[0].max(x[0].abs());
        peak[1] = peak[1].max(x[1].abs());
    }
    x.map(|s| soft_clip_from(s, MIXER_LIMIT_KNEE))
}

/// What is sent: the inputs, and the tail (reverb, echoes) if there is one. The sum may
/// exceed full scale: it is then limited like a mix of inputs. Without a tail the inputs
/// are sent bit-exact.
#[inline]
fn add_tail(x: [f32; 2], tail: [f32; 2], peak: &mut [f32; 2]) -> [f32; 2] {
    if tail == [0.0; 2] {
        peak[0] = peak[0].max(x[0].abs());
        peak[1] = peak[1].max(x[1].abs());
        return x;
    }
    limit_mix([x[0] + tail[0], x[1] + tail[1]], Some(peak))
}

/// Keeps the streams alive; dropping it stops audio.
pub struct AudioStreams {
    _input: Stream,
    _output: Stream,
    pub info: StreamInfo,
    /// The tuned input at the device's rate (`info.input_rate`), for the tuner's thread.
    pub tuner: Option<rtrb::Consumer<f32>>,
    /// Last: the computer's setting comes back once the streams are closed.
    #[cfg(target_os = "linux")]
    _quantum: Option<SessionQuantum>,
}

/// A device as shown to the user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub name: String,
    /// Channel count of the device's default configuration.
    pub channels: u16,
    /// Buffer sizes the driver accepted when the list was made (frames).
    pub buffer_range: Option<(u32, u32)>,
    /// Default configuration, or why it could not be read (troubleshooting).
    pub config: String,
}

impl DeviceInfo {
    fn of(name: String, config: Result<SupportedStreamConfig, cpal::Error>, channels: u16) -> Self {
        match config {
            Ok(c) => Self {
                name,
                channels: c.channels(),
                buffer_range: accepted_buffers(&[c.buffer_size()]),
                config: describe(&c),
            },
            Err(e) => Self {
                name,
                channels,
                buffer_range: None,
                config: e.to_string(),
            },
        }
    }
}

/// Available input and output devices of one host.
#[derive(Debug, Clone, Default)]
pub struct DeviceList {
    pub inputs: Vec<DeviceInfo>,
    pub outputs: Vec<DeviceInfo>,
    /// Why some devices may be missing: a driver that crashed or did not answer.
    pub problem: Option<String>,
}

impl DeviceList {
    /// One line per device with its default configuration.
    pub fn describe(&self) -> String {
        let mut s = String::from("  Input devices:\n");
        for d in &self.inputs {
            s += &format!("    - {}  [{}]\n", d.name, d.config);
        }
        s += "  Output devices:\n";
        for d in &self.outputs {
            s += &format!("    - {}  [{}]\n", d.name, d.config);
        }
        if let Some(problem) = &self.problem {
            s += &format!("  {problem}\n");
        }
        s
    }
}
/// Names of the audio hosts available on this machine (e.g. ["ASIO", "WASAPI"]).
pub fn host_names() -> Vec<String> {
    cpal::available_hosts()
        .into_iter()
        .map(|id| id.name().to_owned())
        .collect()
}

/// Low-latency audio APIs, best first: ASIO (Windows), PipeWire (modern Linux, with
/// a per-stream quantum and real-time scheduling), JACK.
const LOW_LATENCY_HOSTS: [&str; 3] = [ASIO, "PipeWire", "JACK"];

/// Frames asked for by `PIPEWIRE_QUANTUM` at launch: see [`take_pipewire_quantum`].
static SESSION_QUANTUM: OnceLock<u32> = OnceLock::new();

/// Makes PipeWire follow the buffer chosen by the musician. `PIPEWIRE_QUANTUM`, which
/// Ubuntu Studio sets for the whole session (1024 frames, 21 ms), takes precedence over
/// the size a stream asks for: far too late to play together, and constant dropouts.
/// Its size is kept for "Driver default", where the computer's setting is what is wanted.
/// Returns the value found and its frames, if it can be read, to be logged.
#[cfg(target_os = "linux")]
pub fn take_pipewire_quantum() -> Option<(std::ffi::OsString, Option<u32>)> {
    let value = std::env::var_os("PIPEWIRE_QUANTUM")?;
    std::env::remove_var("PIPEWIRE_QUANTUM");
    let frames = value.to_str().and_then(quantum_frames);
    if let Some(frames) = frames {
        let _ = SESSION_QUANTUM.set(frames);
    }
    Some((value, frames))
}

/// Frames of a PipeWire quantum, written `frames/rate`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn quantum_frames(value: &str) -> Option<u32> {
    let frames = value.split('/').next()?.trim().parse().ok()?;
    (frames > 0).then_some(frames)
}

/// Buffer to ask for: the one chosen in the client, else (driver default) the size set
/// for the PipeWire session.
fn wanted_buffer(chosen: Option<u32>, host: &str, session: Option<u32>) -> Option<u32> {
    chosen.or_else(|| session.filter(|_| host.eq_ignore_ascii_case("PipeWire")))
}

/// True for the hosts of [`LOW_LATENCY_HOSTS`] (latency diagnosis).
pub fn is_low_latency_host(host: &str) -> bool {
    LOW_LATENCY_HOSTS
        .iter()
        .any(|h| h.eq_ignore_ascii_case(host))
}

/// The first low-latency host that is running and has devices, otherwise the platform
/// default (WASAPI, ALSA, CoreAudio).
pub fn preferred_host() -> String {
    preferred_host_with(None)
}

/// [`preferred_host`], with the ASIO devices if they were just listed: loading every
/// driver takes time.
fn preferred_host_with(asio: Option<&DeviceList>) -> String {
    let has_devices = |id: cpal::HostId| {
        if is_single_driver_host(id.name()) {
            let listed = asio.cloned().or_else(|| enumerate_devices(Some(ASIO)).ok());
            return listed.is_some_and(|l| !l.inputs.is_empty() || !l.outputs.is_empty());
        }
        let devices = cpal::host_from_id(id).ok().and_then(|h| h.devices().ok());
        devices.is_some_and(|mut d| d.next().is_some())
    };
    let available = cpal::available_hosts();
    LOW_LATENCY_HOSTS
        .iter()
        .find_map(|want| {
            let id = available
                .iter()
                .find(|id| id.name().eq_ignore_ascii_case(want))?;
            has_devices(*id).then(|| id.name().to_owned())
        })
        .unwrap_or_else(|| cpal::default_host().id().name().to_owned())
}

/// True for host names whose input and output must use the same driver (ASIO).
pub fn is_single_driver_host(host: &str) -> bool {
    host.eq_ignore_ascii_case(ASIO)
}

fn open_host(name: Option<&str>) -> Result<cpal::Host> {
    let name = name.map_or_else(preferred_host, str::to_owned);
    let id = cpal::available_hosts()
        .into_iter()
        .find(|id| id.name().eq_ignore_ascii_case(&name))
        .ok_or_else(|| {
            anyhow!(t!(
                "error.no_host",
                name = name,
                others = host_names().join(", ")
            ))
        })?;
    Ok(cpal::host_from_id(id)?)
}

/// Devices for the window, and the host "Auto" stands for.
pub struct Listing {
    pub preferred: String,
    pub devices: DeviceList,
}

/// Lists the devices of `host` (`None` = the preferred one).
pub fn list_for_window(host: Option<&str>) -> Result<Listing> {
    let has_asio = host_names().iter().any(|h| is_single_driver_host(h));
    let asio = has_asio.then(|| {
        enumerate_devices(Some(ASIO)).unwrap_or_else(|e| DeviceList {
            problem: Some(t!("asio.cannot_list", error = format_args!("{e:#}"))),
            ..DeviceList::default()
        })
    });
    let preferred = preferred_host_with(asio.as_ref().or(Some(&DeviceList::default())));
    let host = host.unwrap_or(&preferred);
    let devices = match asio {
        Some(list) if is_single_driver_host(host) => list,
        // The driver left out is why another host is used.
        Some(list) => DeviceList {
            problem: list.problem,
            ..enumerate_devices(Some(host))?
        },
        None => enumerate_devices(Some(host))?,
    };
    Ok(Listing { preferred, devices })
}

/// Loads each ASIO driver in turn, up to the one named `until`, and reports its input
/// and output. A driver may crash: only for the process made for it (`asio_drivers`).
#[cfg(windows)]
pub fn walk_asio(
    until: Option<&str>,
    mut found: impl FnMut(Option<DeviceInfo>, Option<DeviceInfo>) -> Result<()>,
) -> Result<()> {
    for d in open_host(Some(ASIO))?.devices()? {
        let name = d.to_string();
        let input = d
            .supports_input()
            .then(|| DeviceInfo::of(name.clone(), d.default_input_config(), 1));
        let output = d
            .supports_output()
            .then(|| DeviceInfo::of(name.clone(), d.default_output_config(), 2));
        found(input, output)?;
        if until == Some(name.as_str()) {
            break;
        }
    }
    Ok(())
}

/// Before connecting with ASIO: tries the chosen driver in another process, and puts its
/// full name in `opts`. An error says why it cannot be used. Nothing to do elsewhere.
pub fn check_driver(opts: &mut AudioOptions) -> Result<()> {
    #[cfg(windows)]
    {
        let host = opts.host.get_or_insert_with(preferred_host);
        if is_single_driver_host(host) {
            let list = crate::asio_drivers::list(opts.input_device.as_deref())?;
            opts.input_device = Some(pick_asio(&list, opts.input_device.as_deref())?);
        }
    }
    #[cfg(not(windows))]
    let _ = opts;
    Ok(())
}

/// Input to open among the drivers that answered.
#[cfg_attr(not(windows), allow(dead_code))]
fn pick_asio(list: &DeviceList, wanted: Option<&str>) -> Result<String> {
    let names = || list.inputs.iter().map(|d| &d.name);
    let problem = list
        .problem
        .as_ref()
        .map_or(String::new(), |p| format!(" {p}"));
    let Some(wanted) = wanted else {
        return names()
            .next()
            .cloned()
            .ok_or_else(|| anyhow!("{}{problem}", t!("asio.none")));
    };
    if names().any(|n| n == wanted) {
        // The walk stops at this driver: what failed is itself, when it was closed.
        if !problem.is_empty() {
            bail!("{}{problem}", t!("asio.unusable", name = wanted));
        }
        return Ok(wanted.to_owned());
    }
    names()
        .find(|n| n.contains(wanted))
        .cloned()
        .ok_or_else(|| anyhow!("{}{problem}", not_found(wanted)))
}

/// What to do when the chosen device is not there.
pub fn not_found(device: &str) -> String {
    t!("devices.not_found", name = device)
}

/// Enumerates devices of a host (`None` = [`preferred_host`]). Those of ASIO in another
/// process: see `asio_drivers`.
pub fn enumerate_devices(host: Option<&str>) -> Result<DeviceList> {
    let host = host.map_or_else(preferred_host, str::to_owned);
    #[cfg(windows)]
    if is_single_driver_host(&host) {
        return crate::asio_drivers::list(None);
    }
    let host = open_host(Some(&host))?;
    let inputs = capture_devices(&host)?
        .map(|d| DeviceInfo::of(d.to_string(), d.default_input_config(), 1))
        .collect();
    let outputs = host
        .output_devices()?
        .map(|d| DeviceInfo::of(d.to_string(), d.default_output_config(), 2))
        .collect();
    Ok(DeviceList {
        inputs,
        outputs,
        problem: None,
    })
}

/// Every available host with its devices and default configuration. Opens each
/// driver in turn: not while a session is running.
pub fn describe_all_devices() -> String {
    let preferred = preferred_host();
    let mut s = String::new();
    for name in host_names() {
        let mark = if name == preferred {
            " (preferred)"
        } else {
            ""
        };
        s += &format!("Audio host: {name}{mark}\n");
        match enumerate_devices(Some(&name)) {
            Ok(list) => s += &list.describe(),
            Err(e) => s += &format!("  unavailable: {e}\n"),
        }
    }
    s
}

/// Prints [`describe_all_devices`].
pub fn list_devices() -> Result<()> {
    print!("{}", describe_all_devices());
    Ok(())
}
fn describe(c: &SupportedStreamConfig) -> String {
    format!(
        "{} ch, {} Hz, {:?}, buffer {:?}",
        c.channels(),
        c.sample_rate(),
        c.sample_format(),
        c.buffer_size()
    )
}

/// Opens input and output devices and starts streaming. Without a `sender` (practice),
/// the inputs are only heard in the local monitor.
pub fn start(
    opts: &AudioOptions,
    controls: Arc<AudioControls>,
    sender: Option<AudioSender>,
    jitter: JitterPlayer,
    stats: Arc<NetStats>,
) -> Result<AudioStreams> {
    let host = open_host(opts.host.as_deref())?;
    let host_name = host.id().name();
    let input = find_device(&host, opts.input_device.as_deref(), true)?;
    let output = if is_single_driver_host(host_name) {
        // A process can load only one ASIO driver: playback uses the input's driver.
        input.clone()
    } else {
        find_device(&host, opts.output_device.as_deref(), false)?
    };

    let in_supported = input.default_input_config()?;
    let out_supported = output.default_output_config()?;
    let buffer_range = accepted_buffers(&[in_supported.buffer_size(), out_supported.buffer_size()]);
    let wanted = wanted_buffer(
        opts.buffer_frames,
        host_name,
        SESSION_QUANTUM.get().copied(),
    );
    let buffer = fit_buffer(wanted, buffer_range);
    if buffer != wanted {
        tracing::warn!(
            ?wanted,
            used = ?buffer,
            range = ?buffer_range,
            "buffer size not accepted by the driver right now"
        );
    }
    // With "Driver default", the computer's setting is what is wanted.
    #[cfg(target_os = "linux")]
    let quantum = buffer
        .filter(|_| opts.buffer_frames.is_some() && host_name.eq_ignore_ascii_case("PipeWire"))
        .and_then(|b| SessionQuantum::force(b, SESSION_QUANTUM.get().copied()));
    let in_channels = in_supported.channels() as usize;
    let two = opts.input_mode.two_channels();
    let second = if two {
        opts.input_channel_2
    } else {
        opts.input_channel
    };
    let mixer = &opts.mixer[..opts.mixer.len().min(MIXER_STRIPS)];
    let router = if mixer.is_empty() {
        Router::Pair {
            channel: opts.input_channel,
            channel_2: second,
            mode: opts.input_mode,
        }
    } else {
        let mut sources = [0; MIXER_STRIPS];
        sources[..mixer.len()].copy_from_slice(mixer);
        Router::Mixer {
            sources,
            len: mixer.len(),
        }
    };
    let last_channel = mixer
        .iter()
        .copied()
        .max()
        .unwrap_or_else(|| opts.input_channel.max(second));
    if last_channel >= in_channels {
        bail!(t!(
            "error.channel",
            channel = last_channel + 1,
            channels = in_channels
        ));
    }
    let asio = is_single_driver_host(host_name);
    let in_rate = pick_rate(&input, &in_supported, true);
    let out_rate = pick_rate(&output, &out_supported, false);
    // ASIO: activate only the channels we use (up to the instrument's input, one
    // stereo output pair), like DAWs do. Multi-channel devices (POD X3 Live: many
    // inputs) otherwise get every buffer allocated and switched for nothing.
    let out_device_channels = out_supported.channels() as usize;
    let (in_open, out_open) = if asio {
        (last_channel + 1, out_device_channels.min(2))
    } else {
        (in_channels, out_device_channels)
    };
    tracing::debug!(
        in_format = ?in_supported.sample_format(),
        in_channels,
        in_buffer = ?in_supported.buffer_size(),
        out_format = ?out_supported.sample_format(),
        out_channels = out_device_channels,
        out_buffer = ?out_supported.buffer_size(),
        in_open,
        out_open,
        "driver capabilities"
    );
    let info = StreamInfo {
        host: host_name.to_owned(),
        input: input.to_string(),
        output: output.to_string(),
        input_rate: in_rate,
        output_rate: out_rate,
        buffer_wanted: wanted,
        buffer_requested: buffer,
        buffer_range,
    };
    tracing::info!(?info, "audio devices");

    // Software local monitor: lock-free SPSC ring from the input to the output callback,
    // in the 48 kHz domain so it works whatever the two device rates are.
    // Always created so the level can be changed live; nothing is pushed while it is 0.
    let (monitor_tx, monitor_rx) = rtrb::RingBuffer::new(MONITOR_RING);
    // Same for the tuner: nothing is pushed while it is closed.
    let (tuner_tx, tuner_rx) = rtrb::RingBuffer::new(crate::tuner::ring_capacity(in_rate));

    let mid = Mid48k::new(&router, in_rate);
    let capture = Capture {
        sink: CaptureSink {
            sender,
            stereo: two,
            split: opts.input_mode == InputMode::Split,
            frame_len: FRAME_SIZE * (1 + usize::from(two)),
            frame: Vec::with_capacity(2 * FRAME_SIZE),
            tone: Tone::default(),
            reverb: InputReverb::new(opts.input_mode),
            monitor: monitor_tx,
        },
        mixer: matches!(router, Router::Mixer { .. }),
        router,
        effects: input_chains(SAMPLE_RATE),
        cabinet_versions: [0; MIXER_STRIPS],
        amps: controls.amp_players(),
        tuner: tuner_tx,
        channels: in_open,
        controls: controls.clone(),
    };
    let playout = Playout {
        source: MixSource {
            jitter,
            frame: vec![0.0; 2 * FRAME_SIZE],
            pos: FRAME_SIZE,
            monitor: monitor_rx,
        },
        resampler: (out_rate != SAMPLE_RATE).then(|| PullResampler::new(SAMPLE_RATE, out_rate)),
        channels: out_open,
        click: ClickPlayer::new(stats, controls.clone()),
        controls,
        // Allow at most ~2 device buffers of backlog in the monitor path (L/R pairs).
        monitor_backlog: 2 * buffer.map_or(DEFAULT_MONITOR_BACKLOG, |b| 2 * b as usize),
        input_rate: in_rate,
    };

    // Step-by-step debug logs: if a native driver crashes the process, the last line
    // printed tells which call killed it.
    tracing::debug!(?buffer, "opening input stream");
    let input_stream = build_input(
        &input,
        &in_supported,
        in_rate,
        in_open,
        buffer,
        capture,
        mid,
    )?;
    tracing::debug!("opening output stream");
    let output_stream = build_output(&output, &out_supported, out_rate, out_open, buffer, playout)?;
    tracing::debug!("starting input stream");
    input_stream.play()?;
    tracing::debug!("starting output stream");
    output_stream.play()?;
    tracing::debug!("audio running");
    Ok(AudioStreams {
        _input: input_stream,
        _output: output_stream,
        info,
        tuner: Some(tuner_rx),
        #[cfg(target_os = "linux")]
        _quantum: quantum,
    })
}

/// Input devices of `host`, without the PipeWire outputs that cpal also offers as inputs.
fn capture_devices(host: &cpal::Host) -> Result<impl Iterator<Item = cpal::Device>> {
    let pipewire = host.id().name().eq_ignore_ascii_case("PipeWire");
    Ok(host.input_devices()?.filter(move |d| {
        d.description()
            .map_or(true, |d| is_capture_device(pipewire, d.direction()))
    }))
}

/// cpal reports each PipeWire output as duplex: opened as an input, it records what the
/// output plays. A sound card often gives its input and its output the same name, so the
/// output would be opened in place of the input. Elsewhere, duplex is a real input.
/// The rare PipeWire nodes that really are duplex (`Audio/Duplex`, some virtual cables)
/// are left out too: cpal gives nothing to tell them from an output.
fn is_capture_device(pipewire: bool, direction: cpal::DeviceDirection) -> bool {
    !(pipewire && direction == cpal::DeviceDirection::Duplex)
}

fn find_device(host: &cpal::Host, name: Option<&str>, input: bool) -> Result<cpal::Device> {
    if let (Some(name), true) = (name, is_single_driver_host(host.id().name())) {
        // No further than the wanted driver: each one on the way is loaded, and the next
        // ones may crash (`check_driver` tried this very walk).
        return host
            .devices()?
            .find(|d| d.to_string() == name)
            .ok_or_else(|| anyhow!(not_found(name)));
    }
    let Some(name) = name else {
        return if input {
            host.default_input_device()
        } else {
            host.default_output_device()
        }
        .ok_or_else(|| {
            anyhow!(if input {
                t!("error.no_input")
            } else {
                t!("error.no_output")
            })
        });
    };
    let devices: Vec<cpal::Device> = if input {
        capture_devices(host)?.collect()
    } else {
        host.output_devices()?.collect()
    };
    // Exact match first, so "Speakers" does not pick "Speakers (2)".
    let pos = devices
        .iter()
        .position(|d| d.to_string() == name)
        .or_else(|| devices.iter().position(|d| d.to_string().contains(name)))
        .ok_or_else(|| {
            anyhow!(if input {
                t!("error.no_such_input", name = name)
            } else {
                t!("error.no_such_output", name = name)
            })
        })?;
    Ok(devices.into_iter().nth(pos).expect("index from position"))
}

/// 48 kHz if the device supports it with its default channel count, otherwise the
/// device's default rate (the callbacks then resample).
fn pick_rate(device: &cpal::Device, default: &SupportedStreamConfig, input: bool) -> u32 {
    let covers = |min: u32, max: u32, ch: u16| {
        ch == default.channels() && (min..=max).contains(&SAMPLE_RATE)
    };
    let supported = if input {
        device.supported_input_configs().ok().is_some_and(|mut it| {
            it.any(|r| covers(r.min_sample_rate(), r.max_sample_rate(), r.channels()))
        })
    } else {
        device
            .supported_output_configs()
            .ok()
            .is_some_and(|mut it| {
                it.any(|r| covers(r.min_sample_rate(), r.max_sample_rate(), r.channels()))
            })
    };
    if supported {
        SAMPLE_RATE
    } else {
        default.sample_rate()
    }
}

/// Buffer sizes (frames) every given range accepts; `None` if a driver does not say.
fn accepted_buffers(ranges: &[&SupportedBufferSize]) -> Option<(u32, u32)> {
    let mut accepted: Option<(u32, u32)> = None;
    for r in ranges {
        let SupportedBufferSize::Range { min, max } = r else {
            return None;
        };
        if *min == 0 || min > max {
            return None;
        }
        accepted = Some(accepted.map_or((*min, *max), |(lo, hi)| (lo.max(*min), hi.min(*max))));
    }
    accepted
}

/// The user's buffer size, brought into what the driver accepts right now.
///
/// Many ASIO drivers accept a single size, the one set in their control panel
/// (min == max), which the panel or another application using the driver can change
/// at any time: asking for anything else then fails as "not supported", although the
/// same size worked minutes before. A size out of range would fail the same way, so
/// the nearest accepted one is used instead; no common size: the driver's default.
fn fit_buffer(wanted: Option<u32>, accepted: Option<(u32, u32)>) -> Option<u32> {
    let wanted = wanted?;
    match accepted {
        None => Some(wanted),
        Some((lo, hi)) if lo <= hi => Some(wanted.clamp(lo, hi)),
        Some(_) => None,
    }
}

fn stream_config(
    supported: &SupportedStreamConfig,
    rate: u32,
    channels: usize,
    buffer_frames: Option<u32>,
) -> StreamConfig {
    let mut cfg = supported.config();
    cfg.sample_rate = rate;
    cfg.channels = channels as u16;
    cfg.buffer_size = buffer_frames
        .map(BufferSize::Fixed)
        .unwrap_or(BufferSize::Default);
    cfg
}

/// Generic over the device sample type; converts to/from f32 at the edges.
macro_rules! dispatch_format {
    ($fmt:expr, $f:ident, $($args:expr),*) => {
        match $fmt {
            SampleFormat::F32 => $f::<f32>($($args),*),
            SampleFormat::F64 => $f::<f64>($($args),*),
            SampleFormat::I16 => $f::<i16>($($args),*),
            SampleFormat::I24 => $f::<cpal::I24>($($args),*),
            SampleFormat::I32 => $f::<i32>($($args),*),
            SampleFormat::U16 => $f::<u16>($($args),*),
            other => bail!(t!("error.sample_format", format = format_args!("{other:?}"))),
        }
    };
}

fn build_input(
    device: &cpal::Device,
    supported: &SupportedStreamConfig,
    rate: u32,
    channels: usize,
    buffer: Option<u32>,
    capture: Capture,
    mid: Option<Mid48k>,
) -> Result<Stream> {
    let cfg = stream_config(supported, rate, channels, buffer);
    dispatch_format!(
        supported.sample_format(),
        input_stream,
        device,
        cfg,
        capture,
        mid
    )
    .with_context(|| t!("error.open_input", device = device, rate = rate))
}

fn build_output(
    device: &cpal::Device,
    supported: &SupportedStreamConfig,
    rate: u32,
    channels: usize,
    buffer: Option<u32>,
    playout: Playout,
) -> Result<Stream> {
    let cfg = stream_config(supported, rate, channels, buffer);
    dispatch_format!(
        supported.sample_format(),
        output_stream,
        device,
        cfg,
        playout
    )
    .with_context(|| t!("error.open_output", device = device, rate = rate))
}

fn input_stream<T>(
    device: &cpal::Device,
    cfg: StreamConfig,
    mut capture: Capture,
    mut mid: Option<Mid48k>,
) -> Result<Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let errors = capture.controls.clone();
    let mut latency = 0.0f32;
    let stream = device.build_input_stream(
        cfg,
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            let ts = info.timestamp();
            publish_latency(
                &mut latency,
                ts.callback.checked_duration_since(ts.capture),
                &capture.controls.input_latency_us,
            );
            let channels = capture.channels;
            let frames = data.len() / channels;
            let mut peak = [0.0f32; 2];
            let mut strip_peak = [StripPeak::default(); MIXER_STRIPS];
            let read = |frame: usize, ch: usize| {
                let v = data.get(frame * channels + ch).filter(|_| ch < channels);
                v.map_or(0.0, |&v| <f32 as FromSample<T>>::from_sample_(v))
            };
            capture.process(frames, read, &mut mid, &mut strip_peak, &mut peak);
            publish_peak(&capture.controls.input_peak, peak[0]);
            publish_peak(&capture.controls.input_peak_2, peak[1]);
            let inputs = capture.router.inputs();
            let strips = capture
                .controls
                .mixer_peak
                .iter()
                .zip(&strip_peak[..inputs]);
            for (a, &p) in strips.flat_map(|(a, p)| a.iter().zip(p)) {
                publish_peak(a, p);
            }
            let c = &capture.controls;
            c.input_block.store(frames as u32, Ordering::Relaxed);
            // At the end: an ASIO driver calls the output right after, in the same tick.
            c.monitor_fed_us.store(now_us(), Ordering::Relaxed);
        },
        move |e| errors.report_stream_error(true, &e),
        None,
    )?;
    Ok(stream)
}

fn output_stream<T>(
    device: &cpal::Device,
    cfg: StreamConfig,
    mut playout: Playout,
) -> Result<Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = playout.channels;
    let rate = cfg.sample_rate;
    let errors = playout.controls.clone();
    let (mut latency, mut wait) = (0.0f32, 0.0f32);
    let stream = device.build_output_stream(
        cfg,
        move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
            let ts = info.timestamp();
            publish_latency(
                &mut latency,
                ts.playback.checked_duration_since(ts.callback),
                &playout.controls.output_latency_us,
            );
            playout.source.trim_monitor_backlog(playout.monitor_backlog);
            let queued = playout.source.monitor.slots() / 2;
            if queued > 0 {
                let c = &playout.controls;
                let since = now_us().saturating_sub(c.monitor_fed_us.load(Ordering::Relaxed));
                let block = c.input_block.load(Ordering::Relaxed);
                let now = monitor_wait(queued, block, playout.input_rate, since);
                publish_latency(&mut wait, Some(now), &c.monitor_wait_us);
            }
            playout.click.begin_block(data.len() / channels, rate);
            let monitor_gain = load_f32(&playout.controls.monitor_gain);
            let output_gain = load_f32(&playout.controls.output_gain);
            let mut peak = 0.0f32;
            for frame in data.chunks_mut(channels) {
                let [l, r] = playout.next_sample(monitor_gain).map(|s| s * output_gain);
                peak = peak.max(l.abs()).max(r.abs());
                if channels == 1 {
                    frame[0] = T::from_sample_(0.5 * (l + r));
                } else {
                    // Even channels get left, odd ones right (every output pair is fed).
                    for (i, o) in frame.iter_mut().enumerate() {
                        *o = T::from_sample_(if i % 2 == 0 { l } else { r });
                    }
                }
            }
            publish_peak(&playout.controls.output_peak, peak);
            let frames = (data.len() / channels) as u32;
            playout
                .controls
                .output_block
                .store(frames, Ordering::Relaxed);
        },
        move |e| errors.report_stream_error(false, &e),
        None,
    )?;
    Ok(stream)
}

/// Live settings sampled once per input callback.
struct BlockSettings {
    /// Left / right input gains (track 1 on both sides unless "2 tracks").
    gain: [f32; 2],
    /// Level of each input (without the mixer, only its reverb part is used).
    mix: InputMix,
    /// Gains that each input gets later on, for its compressor: the knob of its strip and the
    /// gain of its track. Not the fader, which only balances.
    effect_gain: [f32; MIXER_STRIPS],
    /// Limit the sent channels above [`MIXER_LIMIT_KNEE`] (`limit_mix`): the input mixer
    /// and the effects can exceed full scale, a plain input cannot.
    limit: bool,
    /// Device channel to copy to the tuner.
    tuned_channel: Option<usize>,
    tone: bool,
    monitor: bool,
    monitor_reverb_only: bool,
}

/// Inputs through their effects: each one's sound, and its echoes apart.
trait Effects {
    fn one(&mut self, input: usize, x: f32) -> (f32, f32);
    /// The two sides of a stereo source, inputs 0 and 1.
    fn pair(&mut self, x: [f32; 2]) -> [(f32, f32); 2];
}

struct Chains<'a> {
    chains: &'a mut [InputChain],
    /// Captured amps, and the sample of their current block that is asked for.
    amps: &'a [AmpPlayer],
    at: usize,
    gain: &'a [f32; MIXER_STRIPS],
}

impl Chains<'_> {
    /// This input already went through the first half of its effects, with its captured amp.
    #[inline]
    fn captured(&self, input: usize) -> Option<&AmpPlayer> {
        self.amps.get(input).filter(|a| a.ready())
    }
}

impl Effects for Chains<'_> {
    #[inline]
    fn one(&mut self, input: usize, x: f32) -> (f32, f32) {
        let Some((x, sound)) = self
            .captured(input)
            .map(|a| (a.fed[self.at], a.sound(self.at)))
        else {
            return self.chains[input].process(x, self.gain[input]);
        };
        self.chains[input].after_amp(x, sound)
    }

    #[inline]
    fn pair(&mut self, x: [f32; 2]) -> [(f32, f32); 2] {
        let captured = self.captured(0).or(self.captured(1)).is_some();
        let [left, right, ..] = &mut *self.chains else {
            return x.map(|x| (x, 0.0));
        };
        if captured {
            let [a, b, ..] = self.amps else {
                return x.map(|x| (x, 0.0));
            };
            let fed = [a, b].map(|amp| amp.fed[self.at]);
            let sound = [a, b].map(|amp| amp.sound(self.at));
            return InputChain::after_amp_pair(left, right, fed, sound);
        }
        InputChain::process_pair(left, right, x, self.gain[0])
    }
}

/// Where the two sent channels (L/R, or tracks 1/2) come from.
enum Router {
    /// Two device channels as they are (equal in mono mode: the source lands on both
    /// sides).
    Pair {
        channel: usize,
        channel_2: usize,
        /// One source on both sides (mono), the two sides of one, or two sources.
        mode: InputMode,
    },
    /// The input mixer: strip `i` reads device channel `sources[i]`, `i < len`.
    Mixer {
        sources: [usize; MIXER_STRIPS],
        len: usize,
    },
}

impl Router {
    /// Inputs it reads: strips of the mixer, else channels sent.
    fn inputs(&self) -> usize {
        match self {
            Self::Mixer { len, .. } => *len,
            Self::Pair { mode, .. } => 1 + usize::from(mode.two_channels()),
        }
    }

    /// Device channel of each input, when each has its own effects. `None`: the two sides
    /// of a stereo source.
    fn separate(&self) -> Option<([usize; MIXER_STRIPS], usize)> {
        match *self {
            Self::Pair {
                mode: InputMode::Stereo,
                ..
            } => None,
            Self::Pair {
                channel,
                channel_2,
                mode,
            } => {
                let mut sources = [channel; MIXER_STRIPS];
                sources[1] = channel_2;
                Some((sources, 1 + usize::from(mode == InputMode::Split)))
            }
            Self::Mixer { sources, len } => Some((sources, len)),
        }
    }

    /// Device channels read by [`Self::route`]; the same one may come several times.
    fn channels(&self) -> impl Iterator<Item = usize> {
        let (channels, len) = match *self {
            Self::Pair {
                channel, channel_2, ..
            } => {
                let mut channels = [channel; MIXER_STRIPS];
                channels[1] = channel_2;
                (channels, 2)
            }
            Self::Mixer { sources, len } => (sources, len),
        };
        channels.into_iter().take(len)
    }

    /// Level of each input as the interface delivers it, for its raw meter and, for mixer
    /// strips, its CLIP light. Read before conversion to 48 kHz, whose filter would hide
    /// a short clipping.
    #[inline]
    fn meter_inputs(&self, sample: impl Fn(usize) -> f32, peaks: &mut [StripPeak; MIXER_STRIPS]) {
        match self {
            Self::Mixer { sources, len } => {
                for (&ch, p) in sources[..*len].iter().zip(peaks) {
                    p[0] = p[0].max(sample(ch).abs());
                }
            }
            Self::Pair {
                channel,
                channel_2,
                mode,
            } => {
                peaks[0][0] = peaks[0][0].max(sample(*channel).abs());
                if mode.two_channels() {
                    peaks[1][0] = peaks[1][0].max(sample(*channel_2).abs());
                }
            }
        }
    }

    /// Tuner open on `input` (mixer strip, or track without the mixer): silences it in
    /// the levels of this block and returns the device channel to listen to. The other
    /// mixer strips, or the other track (`split`), are still sent. A stereo pair is one
    /// source: both sides are silenced, the left one is tuned. `None`: no such input.
    fn tune(
        &self,
        input: usize,
        split: bool,
        gain: &mut [f32; 2],
        mix: &mut InputMix,
    ) -> Option<usize> {
        match self {
            Self::Mixer { sources, len } => {
                let channel = *sources[..*len].get(input)?;
                mix[input] = [0.0; 4];
                Some(channel)
            }
            Self::Pair {
                channel, channel_2, ..
            } if split => {
                let channel = *[channel, channel_2].get(input)?;
                gain[input] = 0.0;
                Some(*channel)
            }
            Self::Pair { channel, .. } => {
                if input > 0 {
                    return None;
                }
                *gain = [0.0; 2];
                Some(*channel)
            }
        }
    }

    /// The [`Bus`] of one device frame; `sample(ch)` reads device channel `ch`,
    /// `effects` returns an input through its effects, and its echoes. `peaks` gets the
    /// levels of each input.
    #[inline]
    fn route(
        &self,
        sample: impl Fn(usize) -> f32,
        mix: &InputMix,
        mut effects: impl Effects,
        peaks: &mut [StripPeak; MIXER_STRIPS],
    ) -> Bus {
        match self {
            Self::Pair {
                channel,
                channel_2,
                mode,
            } => {
                let left = sample(*channel);
                peaks[0][0] = peaks[0][0].max(left.abs());
                let mut second = || {
                    let right = sample(*channel_2);
                    peaks[1][0] = peaks[1][0].max(right.abs());
                    right
                };
                let [(a, echo_a), (b, echo_b)] = match mode {
                    // The effects of a single source are computed once.
                    InputMode::Mono => [effects.one(0, left); 2],
                    InputMode::Stereo => effects.pair([left, second()]),
                    InputMode::Split => [effects.one(0, left), effects.one(1, second())],
                };
                let send = |i: usize| (a + echo_a) * mix[0][i] + (b + echo_b) * mix[1][i];
                [a, b, send(2), send(3), echo_a, echo_b]
            }
            Self::Mixer { sources, len } => {
                let mut out = [0.0f32; 6];
                let strips = sources[..*len].iter().zip(mix).zip(peaks.iter_mut());
                for (i, ((&ch, m), p)) in strips.enumerate() {
                    let (x, echo) = effects.one(i, sample(ch));
                    p[1] = p[1].max((x + echo).abs());
                    out[0] += x * m[0];
                    out[1] += x * m[1];
                    out[2] += (x + echo) * m[2];
                    out[3] += (x + echo) * m[3];
                    out[4] += echo * m[0];
                    out[5] += echo * m[1];
                }
                out
            }
        }
    }
}

/// The effects of every input, at 48 kHz: allocated once, whether they are used or not,
/// since they can be switched on while playing.
fn input_chains(rate: u32) -> Box<[InputChain]> {
    vec![InputChain::new(rate); MIXER_STRIPS].into_boxed_slice()
}

/// Most device frames converted in one go: keeps [`Mid48k`] bounded whatever the driver
/// hands out in a callback (WASAPI shared mode gives 10 ms blocks whatever was asked).
const RESAMPLE_CHUNK: usize = 8192;

/// The inputs in use converted to 48 kHz, for a device that runs at another rate: what the
/// effects and the captured amps run on. Owned by the input callback and reused across
/// callbacks: no allocation while playing.
struct Mid48k {
    /// Each device channel in use, once, and its converter: the others cost nothing.
    inputs: Box<[(usize, PushResampler<1>)]>,
    /// Place in `inputs` of each device channel. Only those of the router are ever read.
    slots: Box<[usize]>,
    /// Converted frames, interleaved in the order of `inputs`.
    buf: Box<[f32]>,
    /// 48 kHz frames written by the last fill.
    frames: usize,
}

impl Mid48k {
    /// `None` when the device already runs at 48 kHz: its samples are then read where the
    /// driver put them, without a copy.
    fn new(router: &Router, in_rate: u32) -> Option<Self> {
        if in_rate == SAMPLE_RATE {
            return None;
        }
        let mut channels: Vec<usize> = router.channels().collect();
        channels.sort_unstable();
        channels.dedup();
        let mut slots = vec![0; channels.last().map_or(0, |&last| last + 1)];
        for (slot, &ch) in channels.iter().enumerate() {
            slots[ch] = slot;
        }
        // A chunk of device frames at `in_rate`, plus the converters' start-up.
        let in_rate_frames = in_rate.max(1) as usize;
        let most = (RESAMPLE_CHUNK * SAMPLE_RATE as usize).div_ceil(in_rate_frames) + 64;
        Some(Self {
            buf: vec![0.0; channels.len() * most].into_boxed_slice(),
            slots: slots.into_boxed_slice(),
            inputs: channels
                .into_iter()
                .map(|ch| (ch, PushResampler::new(in_rate, SAMPLE_RATE)))
                .collect(),
            frames: 0,
        })
    }

    /// Converts the next `frames` device frames, [`RESAMPLE_CHUNK`] at most; `sample(i, ch)`
    /// reads device channel `ch` of frame `i`. The converters are all fed the same number of
    /// frames, so they all return the same number: the channels stay aligned.
    fn fill(&mut self, frames: usize, sample: impl Fn(usize, usize) -> f32) {
        let width = self.inputs.len();
        for (slot, (ch, converter)) in self.inputs.iter_mut().enumerate() {
            let mut written = 0;
            for i in 0..frames {
                converter.push([sample(i, *ch)], |[x]| {
                    self.buf[written * width + slot] = x;
                    written += 1;
                });
            }
            self.frames = written;
        }
    }

    /// Device channel `ch` of 48 kHz frame `frame`.
    #[inline]
    fn get(&self, frame: usize, ch: usize) -> f32 {
        self.buf[frame * self.inputs.len() + self.slots[ch]]
    }
}

/// Input side state, owned by the input callback. Everything here runs at 48 kHz, whatever
/// the device runs at ([`Mid48k`]): a captured amp only sounds right at its own rate, and
/// nearly all of them, those EpicJam offers included, are made at 48 kHz.
struct Capture {
    sink: CaptureSink,
    router: Router,
    /// One per input ([`MIXER_STRIPS`]), at 48 kHz; idle ones cost nothing.
    effects: Box<[InputChain]>,
    /// Version of each cabinet response in `effects`.
    cabinet_versions: [u32; MIXER_STRIPS],
    /// Captured amp of each input, at 48 kHz.
    amps: Box<[AmpPlayer]>,
    /// Copy of the tuned input at the device's rate, for the tuner's thread.
    tuner: rtrb::Producer<f32>,
    /// The input mixer is used.
    mixer: bool,
    channels: usize,
    controls: Arc<AudioControls>,
}

impl Capture {
    fn begin_block(&mut self) -> BlockSettings {
        let g1 = load_f32(&self.controls.input_gain[0]);
        let g2 = if self.sink.split {
            load_f32(&self.controls.input_gain[1])
        } else {
            g1
        };
        let mut gain = [g1, g2];
        let mut mix = self.controls.input_mix();
        for (chain, params) in self.effects.iter_mut().zip(&self.controls.input_effects) {
            chain.set(&params.each_ref().map(load_f32));
        }
        let cabinets = self
            .controls
            .cabinets
            .iter()
            .zip(&mut self.cabinet_versions);
        for (chain, (slot, seen)) in self.effects.iter_mut().zip(cabinets) {
            let version = slot.version.load(Ordering::Acquire);
            // The one that is heard fades out first, over the next blocks.
            if version != *seen && chain.leave_cabinet() {
                // Being written: at the next block.
                if let Ok(ir) = slot.ir.try_lock() {
                    chain.set_cabinet(&ir);
                    *seen = version;
                }
            }
        }
        for (amp, slot) in self.amps.iter_mut().zip(&self.controls.amps) {
            // Another one was chosen: this one fades out first, over the next blocks.
            if slot.version.load(Ordering::Acquire) != amp.version && amp.leave() {
                // Being written: at the next block.
                if let Ok(mut next) = slot.next.try_lock() {
                    amp.swap(&mut next, slot.version.load(Ordering::Acquire));
                }
            }
        }
        // An input that is only on the right, or on track 2, gets the second gain.
        let effect_gain = std::array::from_fn(|i| {
            let second = if self.mixer {
                mix[i][0] == 0.0 && mix[i][1] > 0.0
            } else {
                i == 1
            };
            gain[usize::from(second)] * load_f32(&self.controls.strip_gain[i])
        });
        let tuned_channel = self
            .controls
            .tuned_input()
            .and_then(|i| self.router.tune(i, self.sink.split, &mut gain, &mut mix));
        BlockSettings {
            gain,
            mix,
            effect_gain,
            limit: self.mixer || self.effects.iter().any(InputChain::active),
            tuned_channel,
            tone: self.controls.test_tone.load(Ordering::Relaxed),
            monitor: load_f32(&self.controls.monitor_gain) > 0.0,
            monitor_reverb_only: self.controls.monitor_reverb_only.load(Ordering::Relaxed),
        }
    }

    /// Processes the `frames` the device has just delivered; `sample(i, ch)` reads device
    /// channel `ch` of frame `i`. `mid`: converts them to 48 kHz first; `None` when the
    /// device already runs at 48 kHz, whose samples are read in place.
    #[inline]
    fn process(
        &mut self,
        frames: usize,
        sample: impl Fn(usize, usize) -> f32,
        mid: &mut Option<Mid48k>,
        strip_peak: &mut [StripPeak; MIXER_STRIPS],
        peak: &mut [f32; 2],
    ) {
        let block = self.begin_block();
        self.read_raw(frames, &sample, block.tuned_channel, strip_peak);
        let Some(mid) = mid else {
            self.play(frames, sample, &block, strip_peak, peak);
            return;
        };
        for start in (0..frames).step_by(RESAMPLE_CHUNK) {
            let len = (frames - start).min(RESAMPLE_CHUNK);
            mid.fill(len, |i, ch| sample(start + i, ch));
            self.play(mid.frames, |i, ch| mid.get(i, ch), &block, strip_peak, peak);
        }
    }

    /// What needs the samples exactly as the device delivers them, at its own rate and
    /// before any gain: the tuner and the CLIP lights.
    #[inline]
    fn read_raw(
        &mut self,
        frames: usize,
        sample: impl Fn(usize, usize) -> f32,
        tuned: Option<usize>,
        strip_peak: &mut [StripPeak; MIXER_STRIPS],
    ) {
        for i in 0..frames {
            if let Some(ch) = tuned {
                // Ring full -> drop: the tuner is late.
                let _ = self.tuner.push(sample(i, ch));
            }
            self.router.meter_inputs(|ch| sample(i, ch), strip_peak);
        }
    }

    /// Effects, amps and sending of `frames` 48 kHz frames.
    #[inline]
    fn play(
        &mut self,
        frames: usize,
        sample: impl Fn(usize, usize) -> f32,
        block: &BlockSettings,
        strip_peak: &mut [StripPeak; MIXER_STRIPS],
        peak: &mut [f32; 2],
    ) {
        for start in (0..frames).step_by(captured_amp::BLOCK) {
            let len = (frames - start).min(captured_amp::BLOCK);
            self.play_amps(len, |i, ch| sample(start + i, ch), block);
            for i in 0..len {
                let read = |ch: usize| sample(start + i, ch);
                self.process_frame(i, read, block, strip_peak, peak);
            }
        }
    }

    /// Captured amps of the inputs that have one, for the next `len` frames, and the
    /// effects before them. They are all there already: nothing waits.
    fn play_amps(
        &mut self,
        len: usize,
        sample: impl Fn(usize, usize) -> f32,
        block: &BlockSettings,
    ) {
        let mut any = false;
        for (amp, chain) in self.amps.iter_mut().zip(&self.effects) {
            any |= amp.prepare(chain.amp_on());
        }
        if !any {
            return;
        }
        if let Some((sources, count)) = self.router.separate() {
            let inputs = self.amps.iter_mut().zip(&mut self.effects);
            for (input, (amp, chain)) in inputs.enumerate().take(count) {
                if !amp.ready() {
                    continue;
                }
                for (i, fed) in amp.fed[..len].iter_mut().enumerate() {
                    *fed = chain.before_amp(sample(i, sources[input]), block.effect_gain[input]);
                }
                amp.play(len, chain.drive_amount());
            }
        } else if let (
            Router::Pair {
                channel, channel_2, ..
            },
            [left, right, ..],
            [a, b, ..],
        ) = (&self.router, &mut *self.effects, &mut *self.amps)
        {
            if !a.ready() && !b.ready() {
                return;
            }
            for i in 0..len {
                let x = [sample(i, *channel), sample(i, *channel_2)];
                let gain = block.effect_gain[0];
                [a.fed[i], b.fed[i]] = InputChain::before_amp_pair(left, right, x, gain);
            }
            for (amp, chain) in [(a, left), (b, right)] {
                if amp.ready() {
                    amp.play(len, chain.drive_amount());
                }
            }
        }
    }

    /// Processes one 48 kHz input frame (L and R are equal for a mono source);
    /// `sample(ch)` reads device channel `ch`. `at`: its place in the captured amps' block.
    #[inline]
    fn process_frame(
        &mut self,
        at: usize,
        sample: impl Fn(usize) -> f32,
        block: &BlockSettings,
        strip_peak: &mut [StripPeak; MIXER_STRIPS],
        peak: &mut [f32; 2],
    ) {
        let effects = Chains {
            chains: &mut self.effects,
            amps: &self.amps,
            at,
            gain: &block.effect_gain,
        };
        let mut x = self.router.route(sample, &block.mix, effects, strip_peak);
        for (i, x) in x.iter_mut().enumerate() {
            *x *= block.gain[i % 2];
        }
        if block.limit {
            // The test tone replaces the input later on: only meter the real input.
            let sent = limit_mix([x[0], x[1]], (!block.tone).then_some(&mut *peak));
            [x[0], x[1]] = sent;
        }
        // Already at 48 kHz: the sink takes it as it is.
        self.sink.emit(x, block, peak);
    }
}

/// Reverb of the inputs that ask for it, in the 48 kHz domain.
struct InputReverb {
    /// Of both sent channels, or of each track.
    tracks: [Reverb; 2],
    mode: InputMode,
}

impl InputReverb {
    fn new(mode: InputMode) -> Self {
        Self {
            tracks: [Reverb::new(), Reverb::new()],
            mode,
        }
    }

    /// The tail to add to each sent channel; exactly 0 when no voice was heard lately.
    /// `send` already has the level of each reverb: turning it down lets the tail of
    /// what was sung before die away.
    #[inline]
    fn next(&mut self, send: [f32; 2]) -> [f32; 2] {
        let [l, r] = self.tracks[0].process(send[0]);
        match self.mode {
            InputMode::Mono => [l; 2],
            InputMode::Stereo => [l, r],
            InputMode::Split => [l, self.tracks[1].process(send[1])[0]],
        }
    }
}

/// 48 kHz side of the capture path: test tone, tails, local monitor, framing, sending.
struct CaptureSink {
    /// `None` in practice: nothing is sent.
    sender: Option<AudioSender>,
    /// Frames are interleaved L/R when true, mono (left) otherwise.
    stereo: bool,
    /// L and R are two separate tracks: the local monitor hears them both centred.
    split: bool,
    /// Samples per network frame: `FRAME_SIZE`, or twice that in stereo.
    frame_len: usize,
    frame: Vec<f32>,
    tone: Tone,
    reverb: InputReverb,
    /// Interleaved L/R pairs.
    monitor: rtrb::Producer<f32>,
}

impl CaptureSink {
    #[inline]
    fn emit(&mut self, s: Bus, block: &BlockSettings, peak: &mut [f32; 2]) {
        let (voice, send, echo) = if block.tone {
            // Scaled like the input it replaces, so GAIN and the soundcheck act on it.
            let t = self.tone.next();
            let tone = [t * block.gain[0], t * block.gain[1]];
            (tone, [0.0; 2], [0.0; 2])
        } else {
            ([s[0], s[1]], [s[2], s[3]], [s[4], s[5]])
        };
        let reverb = self.reverb.next(send);
        let tail = [reverb[0] + echo[0], reverb[1] + echo[1]];
        let [l, r] = add_tail(voice, tail, peak);
        // Whole pairs only, so L/R never swap; ring full -> drop (output not consuming).
        if block.monitor && self.monitor.slots() >= 2 {
            // The test tone has no tail: it would not be heard.
            let [ml, mr] = if block.monitor_reverb_only && !block.tone {
                tail
            } else {
                [l, r]
            };
            let [ml, mr] = if self.split { [ml + mr; 2] } else { [ml, mr] };
            let _ = self.monitor.push(ml);
            let _ = self.monitor.push(mr);
        }
        self.frame.push(l);
        if self.stereo {
            self.frame.push(r);
        }
        if self.frame.len() == self.frame_len {
            if let Some(sender) = &mut self.sender {
                sender.send_frame(&self.frame);
            }
            self.frame.clear();
        }
    }
}

/// Output side state, owned by the output callback.
struct Playout {
    source: MixSource,
    /// `None` when the device already runs at 48 kHz.
    resampler: Option<PullResampler<2>>,
    channels: usize,
    controls: Arc<AudioControls>,
    monitor_backlog: usize,
    /// Of the input device, which feeds the monitor.
    input_rate: u32,
    click: ClickPlayer,
}

impl Playout {
    #[inline]
    fn next_sample(&mut self, monitor_gain: f32) -> [f32; 2] {
        let Self {
            source,
            resampler,
            click,
            ..
        } = self;
        let mut generate = || {
            let s = source.next(monitor_gain);
            let c = click.next();
            [s[0] + c, s[1] + c]
        };
        match resampler {
            None => generate(),
            Some(r) => r.pull(generate),
        }
    }
}

/// Latency-compensated local click, played in the output callback (48 kHz domain).
///
/// Each sample is tagged with the time it will be heard (client clock); the
/// [`LocalClick`] generator starts a click when a beat of the schedule is reached.
/// The schedule is the server's beat grid shifted earlier by everything between the
/// musician playing and their sound being mixed on the server (see
/// docs/ARCHITECTURE.md §9), so their playing lands on the server's beat. Adds no
/// buffering: only atomics and a `try_lock` per callback.
struct ClickPlayer {
    stats: Arc<NetStats>,
    controls: Arc<AudioControls>,
    gen: LocalClick,
    /// Heard time of the next 48 kHz sample (µs, `now_us` clock).
    clock_us: f64,
    info: Option<ClickInfo>,
    version: u32,
}

/// A beat grid older than this is ignored (server gone, or no longer sending).
const CLICK_INFO_MAX_AGE_US: u64 = 1_000_000;
/// Time base jumps larger than this are applied at once; smaller ones are smoothed.
const CLICK_RESYNC_US: f64 = 5_000.0;
const SAMPLE_US: f64 = 1e6 / SAMPLE_RATE as f64;

impl ClickPlayer {
    fn new(stats: Arc<NetStats>, controls: Arc<AudioControls>) -> Self {
        Self {
            stats,
            controls,
            gen: LocalClick::default(),
            clock_us: 0.0,
            info: None,
            version: 0,
        }
    }

    /// Called at the start of each output callback (`frames` device frames at `rate`).
    fn begin_block(&mut self, frames: usize, rate: u32) {
        let now = now_us();
        let wanted = self.stats.local_click.load(Ordering::Relaxed);
        let fresh = now.saturating_sub(self.stats.click_info_rx_us.load(Ordering::Relaxed))
            < CLICK_INFO_MAX_AGE_US;
        if !(wanted && fresh) {
            self.gen.set_schedule(ClickSchedule::default());
            self.stats.click_lead_us.store(0, Ordering::Relaxed);
            return;
        }
        // Time base: when this block's first sample will be heard. Driver timestamps
        // jitter: follow them smoothly, jump only on large gaps.
        let out_us = match self.controls.output_latency_us.load(Ordering::Relaxed) {
            0 => frames as f64 * 1e6 / rate as f64,
            us => us as f64,
        };
        let measured = now as f64 + out_us;
        let error = measured - self.clock_us;
        if error.abs() > CLICK_RESYNC_US {
            self.clock_us = measured;
        } else {
            self.clock_us += error * 0.05;
        }

        let version = self.stats.click_info_version.load(Ordering::Acquire);
        if version != self.version {
            if let Ok(slot) = self.stats.click_info.try_lock() {
                self.info = *slot;
                self.version = version;
            }
        }
        let (Some(info), Some(offset)) = (self.info, self.stats.server_offset()) else {
            return;
        };
        let in_us = match self.controls.input_latency_us.load(Ordering::Relaxed) {
            0 => self.controls.input_block.load(Ordering::Relaxed) as f64 * SAMPLE_US,
            us => us as f64,
        };
        // From the musician playing to their sound in the server's mix: input
        // buffering, filling one network frame, then (offset) uplink + clock offset,
        // then waiting for the server's tick and jitter buffer.
        let behind = in_us + FRAME_SIZE as f64 * SAMPLE_US + info.server_wait_us as f64;
        let user = self.stats.click_offset_us.load(Ordering::Relaxed) as f64;
        self.gen.set_schedule(ClickSchedule {
            enabled: info.enabled,
            anchor_us: info.beat_server_us as f64 - offset as f64 - behind + user,
            period_us: info.period_ns as f64 / 1000.0,
            anchor_in_bar: info.beat_in_bar,
            beats_per_bar: info.beats_per_bar,
            volume: info.volume as f32 / 255.0 * self.stats.click_gain.get(),
        });
        let up_us = self.stats.rtt_us.load(Ordering::Relaxed) as f64 / 2.0;
        self.stats
            .click_lead_us
            .store((behind + up_us - user).max(0.0) as u32, Ordering::Relaxed);
    }

    #[inline]
    fn next(&mut self) -> f32 {
        let c = self.gen.next(self.clock_us);
        self.clock_us += SAMPLE_US;
        c
    }
}

/// 48 kHz playback source: stereo server mix from the jitter buffer + local monitor.
struct MixSource {
    /// Owned jitter buffer, fed lock-free by the network thread.
    jitter: JitterPlayer,
    /// One interleaved L/R frame (mono mixes are duplicated on reception).
    frame: Vec<f32>,
    pos: usize,
    monitor: rtrb::Consumer<f32>,
}

impl MixSource {
    #[inline]
    fn next(&mut self, monitor_gain: f32) -> [f32; 2] {
        if self.pos == FRAME_SIZE {
            self.jitter.pop_at(&mut self.frame, now_us());
            self.pos = 0;
        }
        let mut s = [self.frame[2 * self.pos], self.frame[2 * self.pos + 1]];
        self.pos += 1;
        if self.monitor.slots() >= 2 {
            if let (Ok(l), Ok(r)) = (self.monitor.pop(), self.monitor.pop()) {
                s = [s[0] + l * monitor_gain, s[1] + r * monitor_gain];
            }
        }
        s
    }

    /// Input and output devices may run on different clocks: never let the
    /// monitor ring grow, or local monitoring latency would creep up.
    fn trim_monitor_backlog(&mut self, max: usize) {
        // Even count: drop whole L/R pairs.
        let excess = self.monitor.slots().saturating_sub(max) & !1;
        if excess > 0 {
            if let Ok(chunk) = self.monitor.read_chunk(excess) {
                chunk.commit_all();
            }
        }
    }
}

/// 440 Hz sine (generated at 48 kHz) used to test the chain without an instrument.
#[derive(Default)]
struct Tone {
    phase: f32,
}

impl Tone {
    fn next(&mut self) -> f32 {
        let s = 0.2 * (std::f32::consts::TAU * self.phase).sin();
        self.phase = (self.phase + 440.0 / SAMPLE_RATE as f32).fract();
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nmp_core::effects::{Delay, Eq, Source};

    #[test]
    fn pipewire_outputs_are_not_offered_as_inputs() {
        use cpal::DeviceDirection::{Duplex, Input};
        assert!(is_capture_device(true, Input));
        assert!(!is_capture_device(true, Duplex));
        assert!(is_capture_device(false, Duplex));
    }

    #[test]
    fn session_quantum_is_only_the_driver_default() {
        assert_eq!(quantum_frames("64/48000"), Some(64));
        assert_eq!(quantum_frames("0/48000"), None);
        assert_eq!(quantum_frames("fast"), None);
        assert_eq!(wanted_buffer(Some(128), "PipeWire", Some(1024)), Some(128));
        assert_eq!(wanted_buffer(None, "PipeWire", Some(64)), Some(64));
        assert_eq!(wanted_buffer(None, "ALSA", Some(64)), None);
        assert_eq!(wanted_buffer(None, "PipeWire", None), None);
    }

    #[test]
    fn buffer_follows_what_the_driver_accepts_now() {
        let range = |min, max| SupportedBufferSize::Range { min, max };
        // ASIO driver locked to its control panel setting (min == max).
        let locked = accepted_buffers(&[&range(128, 128), &range(128, 128)]);
        assert_eq!(fit_buffer(Some(64), locked), Some(128));
        assert_eq!(
            fit_buffer(Some(128), accepted_buffers(&[&range(32, 2048)])),
            Some(128)
        );
        // Input and output accept different sizes: the common part.
        let both = accepted_buffers(&[&range(64, 256), &range(128, 1024)]);
        assert_eq!(
            (both, fit_buffer(Some(64), both)),
            (Some((128, 256)), Some(128))
        );
        // Nothing in common: the driver's default.
        let disjoint = accepted_buffers(&[&range(32, 64), &range(128, 256)]);
        assert_eq!(fit_buffer(Some(64), disjoint), None);
        // Unknown range, or the driver default asked: unchanged.
        let unknown = accepted_buffers(&[&SupportedBufferSize::Unknown]);
        assert_eq!(fit_buffer(Some(64), unknown), Some(64));
        assert_eq!(fit_buffer(None, locked), None);
    }

    #[test]
    fn peak_meter_keeps_maximum_until_taken() {
        let c = AudioControls::new([0.0; 2], 0.0, false);
        publish_peak(&c.input_peak, 0.25);
        publish_peak(&c.input_peak, 0.75);
        publish_peak(&c.input_peak, 0.5);
        assert_eq!(c.take_input_peak(), 0.75);
        assert_eq!(c.take_input_peak(), 0.0);
    }

    #[test]
    fn gains_are_clamped_and_nan_safe() {
        let c = AudioControls::new([40.0, f32::NAN], f32::NAN, false);
        assert!((c.input_gain_db(0) - MAX_GAIN_DB).abs() < 1e-3);
        assert_eq!(c.input_gain_db(1), 0.0);
        c.set_input_gain_db(1, -6.0);
        assert!((load_f32(&c.input_gain[1]) - 0.501).abs() < 1e-3);
        assert_eq!(load_f32(&c.monitor_gain), 0.0);
    }

    fn strip(gain: f32, pan: f32, track: usize) -> MixerStrip {
        MixerStrip {
            gain,
            pan,
            track,
            ..MixerStrip::default()
        }
    }

    #[test]
    fn the_gain_knob_adds_to_the_fader() {
        let at = |gain_db, gain| {
            let s = MixerStrip {
                gain_db,
                ..strip(gain, 0.0, 0)
            };
            mixer_coefficients(&[s], &[], InputMode::Mono)[0][0]
        };
        assert_eq!(at(0.0, 1.0), 1.0);
        assert!((at(20.0, 0.5) - 5.0).abs() < 1e-4);
        assert_eq!(at(24.0, 0.0), 0.0, "fader down: silence");
        assert!(at(f32::NAN, 1.0) == 1.0 && at(900.0, 9.0) < MAX_COEFFICIENT);
        // Settings saved before the knob: nothing changes.
        let old: MixerStrip = serde_json::from_str(r#"{"gain":0.5}"#).unwrap();
        assert_eq!(old.level(), 0.5);
    }

    #[test]
    fn mixer_coefficients_follow_the_mode() {
        let strips = [strip(1.0, -1.0, 1), strip(0.5, 0.5, 0)];
        let reverbs = [];
        let mono = mixer_coefficients(&strips, &reverbs, InputMode::Mono);
        assert_eq!(mono[0], [1.0, 1.0, 0.0, 0.0]);
        assert_eq!(mono[1], [0.5, 0.5, 0.0, 0.0]);
        // Balance law, like the server: centre = unity, hard left = left only.
        let stereo = mixer_coefficients(&strips, &reverbs, InputMode::Stereo);
        assert_eq!(stereo[0], [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(stereo[1], [0.25, 0.5, 0.0, 0.0]);
        let split = mixer_coefficients(&strips, &reverbs, InputMode::Split);
        assert_eq!(split[0], [0.0, 1.0, 0.0, 0.0]);
        assert_eq!(split[1], [0.5, 0.0, 0.0, 0.0]);
        // Strips that do not exist stay silent.
        assert!(mono[2..].iter().all(|c| *c == [0.0; 4]));
    }

    #[test]
    fn mixer_mute_and_bad_values() {
        let mut strips = [strip(1.0, 0.0, 0); 3];
        strips[1].mute = true;
        let mut reverbs = [ReverbSend::default(); 3];
        reverbs[1].on = true;
        for mode in [InputMode::Mono, InputMode::Stereo, InputMode::Split] {
            let c = mixer_coefficients(&strips, &reverbs, mode);
            assert_eq!(c[1], [0.0; 4], "{mode:?}");
            assert!(c[0][0] > 0.0 && c[2][0] > 0.0, "{mode:?}");
        }
        let c = mixer_coefficients(
            &[
                strip(f32::NAN, f32::NAN, 0),
                strip(99.0, 0.0, 0),
                strip(-1.0, 0.0, 0),
            ],
            &[],
            InputMode::Stereo,
        );
        assert_eq!(c[0], [1.0, 1.0, 0.0, 0.0]);
        assert_eq!(c[1], [MIXER_MAX_GAIN, MIXER_MAX_GAIN, 0.0, 0.0]);
        assert_eq!(c[2], [0.0; 4]);
        // More strips than the mixer has: the extra ones are ignored.
        assert_eq!(
            mixer_coefficients(&[strip(1.0, 0.0, 0); 12], &[], InputMode::Mono).len(),
            MIXER_STRIPS
        );
    }

    #[test]
    fn mixer_limiter_keeps_the_sound_and_meters_the_real_level() {
        // A guitar at -1 dBFS through one strip at 0 dB: sent as without the mixer.
        let mut peak = [0.0; 2];
        assert_eq!(limit_mix([0.89, -0.89], Some(&mut peak)), [0.89, -0.89]);
        // A mix above full scale: bent below it, but the meters show it too hot.
        let mut peak = [0.0; 2];
        let y = limit_mix([1.6, 0.5], Some(&mut peak));
        assert!(
            y[0] > MIXER_LIMIT_KNEE && y[0] <= 1.0 && y[1] == 0.5,
            "{y:?}"
        );
        assert_eq!(peak, [1.6, 0.5]);
    }

    #[test]
    fn router_mixes_inputs_and_meters_each_strip() {
        let frame = [0.5f32, -0.25, 0.1, 0.8];
        let sample = |ch: usize| frame.get(ch).copied().unwrap_or(0.0);
        let mut peaks = [[0.0; 2]; MIXER_STRIPS];
        let pair = Router::Pair {
            channel: 3,
            channel_2: 1,
            mode: InputMode::Split,
        };
        assert_eq!(
            pair.route(sample, &[[0.0; 4]; MIXER_STRIPS], dry, &mut peaks),
            [0.8, -0.25, 0.0, 0.0, 0.0, 0.0]
        );
        // As they come in; what is sent is metered later on.
        assert_eq!(peaks[..3], [[0.8, 0.0], [0.25, 0.0], [0.0; 2]]);
        assert_eq!(pair.inputs(), 2);
        let mut peaks = [[0.0; 2]; MIXER_STRIPS];
        pair.meter_inputs(sample, &mut peaks);
        assert_eq!(peaks[..2], [[0.8, 0.0], [0.25, 0.0]]);
        let mono = Router::Pair {
            channel: 3,
            channel_2: 1,
            mode: InputMode::Mono,
        };
        let mut peaks = [[0.0; 2]; MIXER_STRIPS];
        mono.route(sample, &[[0.0; 4]; MIXER_STRIPS], dry, &mut peaks);
        assert_eq!(peaks[..2], [[0.8, 0.0], [0.0; 2]], "one input");

        let mut peaks = [[0.0; 2]; MIXER_STRIPS];
        let mut sources = [0; MIXER_STRIPS];
        sources[..3].copy_from_slice(&[1, 0, 3]);
        let mixer = Router::Mixer { sources, len: 3 };
        let mut mix = [[0.0; 4]; MIXER_STRIPS];
        mix[0] = [1.0, 0.0, 0.0, 0.0];
        mix[1] = [0.5, 0.5, 0.5, 0.0]; // the only one with reverb
        mix[2] = [0.0; 4]; // muted: still metered
        mixer.meter_inputs(sample, &mut peaks);
        let out = mixer.route(sample, &mix, dry, &mut peaks);
        assert!((out[0] - 0.0).abs() < 1e-6 && (out[1] - 0.25).abs() < 1e-6);
        assert_eq!(out[2..], [0.25, 0.0, 0.0, 0.0]);
        assert_eq!(&peaks[..4], &[[0.25; 2], [0.5; 2], [0.8; 2], [0.0; 2]]);

        // Effects on the second strip only: before its fader, and before its meter, which
        // shows what is sent; the level it came in at is kept apart. Its echo goes
        // where the strip goes, and to the reverb too.
        let mut peaks = [[0.0; 2]; MIXER_STRIPS];
        let effects = |i, x: f32| if i == 1 { (2.0 * x, 0.1) } else { (x, 0.0) };
        mixer.meter_inputs(sample, &mut peaks);
        let out = mixer.route(sample, &mix, effects, &mut peaks);
        for (got, want) in out.iter().zip([0.25, 0.5, 0.55, 0.0, 0.05, 0.05]) {
            assert!((got - want).abs() < 1e-6, "{out:?}");
        }
        assert_eq!(peaks[0], [0.25, 0.25]);
        assert!(peaks[1][0] == 0.5 && (peaks[1][1] - 1.1).abs() < 1e-6);
    }

    impl<F: FnMut(usize, f32) -> (f32, f32)> Effects for F {
        fn one(&mut self, input: usize, x: f32) -> (f32, f32) {
            self(input, x)
        }

        fn pair(&mut self, x: [f32; 2]) -> [(f32, f32); 2] {
            [self(0, x[0]), self(1, x[1])]
        }
    }

    /// No effects.
    fn dry(_: usize, x: f32) -> (f32, f32) {
        (x, 0.0)
    }

    /// A stereo source goes through linked effects, two tracks each through their own.
    #[test]
    fn only_a_stereo_source_has_linked_effects() {
        let balance = |mode| {
            let mut settings = InputEffects::default();
            settings.compressor.on = true;
            let mut chains = input_chains(SAMPLE_RATE);
            for chain in &mut chains {
                chain.set(&settings.to_params());
            }
            let router = Router::Pair {
                channel: 0,
                channel_2: 1,
                mode,
            };
            let mut bus = [0.0; 6];
            for _ in 0..SAMPLE_RATE / 2 {
                let effects = Chains {
                    chains: &mut chains,
                    amps: &[],
                    at: 0,
                    gain: &[1.0; MIXER_STRIPS],
                };
                let mix = [[0.0; 4]; MIXER_STRIPS];
                bus = router.route(
                    |ch| [0.8, 0.08][ch],
                    &mix,
                    effects,
                    &mut [[0.0; 2]; MIXER_STRIPS],
                );
            }
            bus[1] / bus[0]
        };
        assert!((balance(InputMode::Stereo) - 0.1).abs() < 1e-5);
        assert!(balance(InputMode::Split) > 0.15);
    }

    #[test]
    fn the_test_tone_is_heard_in_the_local_monitor() {
        for reverb_only in [false, true] {
            let setup = |c: &AudioControls| {
                c.set_test_tone(true);
                c.set_monitor_reverb_only(reverb_only);
            };
            let (off, none) = (ReverbSend::default(), InputEffects::default());
            let (_, heard) =
                capture_run_with(setup, SAMPLE_RATE, false, off, none, &[], &[0.0; 2000]);
            let peak = heard.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!(peak > 0.05, "reverb only {reverb_only}: {peak}");
        }
    }

    /// With direct monitoring on, the interface already plays the inputs: only what is
    /// added to them is heard, whether another strip is muted or not.
    #[test]
    fn the_tails_alone_never_play_an_input_without_effects() {
        for voice_muted in [false, true] {
            let voice = MixerStrip {
                mute: voice_muted,
                ..MixerStrip::default()
            };
            let reverb = ReverbSend {
                on: true,
                amount: 1.0,
            };
            let strips = [voice, MixerStrip::default()];
            let sends = [reverb, ReverbSend::default()];
            let mix = mixer_coefficients(&strips, &sends, InputMode::Mono);
            let router = Router::Mixer {
                sources: [0, 1, 0, 0, 0, 0, 0, 0],
                len: 2,
            };
            // The voice is silent, the keyboard of the second strip plays.
            let mut chains = input_chains(SAMPLE_RATE);
            let mut peaks = [[0.0; 2]; MIXER_STRIPS];
            let effects = Chains {
                chains: &mut chains,
                amps: &[],
                at: 0,
                gain: &[1.0; MIXER_STRIPS],
            };
            let bus = router.route(|ch| ch as f32 * 0.5, &mix, effects, &mut peaks);
            assert_eq!(bus[0], 0.5, "sent to the band, muted: {voice_muted}");
            assert_eq!(bus[2..], [0.0; 4], "tails, muted: {voice_muted}");
        }
    }

    #[test]
    fn tuner_silences_only_the_tuned_input() {
        let pair = Router::Pair {
            channel: 3,
            channel_2: 1,
            mode: InputMode::Split,
        };
        let run = |router: &Router, input, split| {
            let (mut gain, mut mix) = ([0.5; 2], [[1.0; 4]; MIXER_STRIPS]);
            let channel = router.tune(input, split, &mut gain, &mut mix);
            (channel, gain, mix)
        };
        let full = [[1.0; 4]; MIXER_STRIPS];
        // Mono or stereo: one source.
        assert_eq!(run(&pair, 0, false), (Some(3), [0.0; 2], full));
        assert_eq!(run(&pair, 1, false), (None, [0.5; 2], full));
        // 2 tracks: the other one is still sent.
        assert_eq!(run(&pair, 0, true), (Some(3), [0.0, 0.5], full));
        assert_eq!(run(&pair, 1, true), (Some(1), [0.5, 0.0], full));
        assert_eq!(run(&pair, 2, true), (None, [0.5; 2], full));

        let mut sources = [0; MIXER_STRIPS];
        sources[..3].copy_from_slice(&[4, 5, 6]);
        let mixer = Router::Mixer { sources, len: 3 };
        let mut muted = full;
        muted[1] = [0.0; 4];
        assert_eq!(run(&mixer, 1, false), (Some(5), [0.5; 2], muted));
        assert_eq!(run(&mixer, 3, false), (None, [0.5; 2], full));
    }

    #[test]
    fn only_the_voice_feeds_the_reverb() {
        let send = |amount| ReverbSend { on: true, amount };
        let off = ReverbSend::default();
        let strips = [strip(0.5, -1.0, 1), strip(1.0, 0.0, 0)];
        let reverbs = [send(0.5), off];
        let sends = |mode| mixer_coefficients(&strips, &reverbs, mode).map(|c| [c[2], c[3]]);
        for mode in [InputMode::Mono, InputMode::Stereo] {
            // After the fader, whatever the pan.
            assert_eq!(sends(mode)[..2], [[0.25, 0.0], [0.0; 2]], "{mode:?}");
        }
        assert_eq!(sends(InputMode::Split)[..2], [[0.0, 0.25], [0.0; 2]]);

        // Without the mixer: voice on input 4, guitar on input 2.
        let frame = [0.0f32, -0.25, 0.0, 0.8];
        let pair = Router::Pair {
            channel: 3,
            channel_2: 1,
            mode: InputMode::Split,
        };
        let route = |voice, mode| {
            let mix = reverb_coefficients(voice, mode);
            let bus = pair.route(|ch| frame[ch], &mix, dry, &mut [[0.0; 2]; MIXER_STRIPS]);
            assert_eq!(bus[4..], [0.0; 2], "no echo");
            [bus[0], bus[1], bus[2], bus[3]]
        };
        let guitar_only = route([off, off], InputMode::Split);
        assert_eq!(guitar_only, [0.8, -0.25, 0.0, 0.0]);
        let voice = route([send(1.0), off], InputMode::Split);
        assert_eq!(voice, [0.8, -0.25, 0.8, 0.0]);
        let second = route([off, send(1.0)], InputMode::Split);
        assert_eq!(second, [0.8, -0.25, 0.0, -0.25]);
        // Each voice at its own level; bad values are clamped.
        let both = route([send(0.5), send(9.0)], InputMode::Split);
        assert_eq!(both, [0.8, -0.25, 0.4, -0.25]);
        assert_eq!(send(f32::NAN).level(), 0.0);
        // Mono and stereo: one source, whatever a leftover second instrument says.
        assert_eq!(route([off, send(1.0)], InputMode::Mono)[2..], [0.0; 2]);
        assert_eq!(route([send(1.0); 2], InputMode::Mono)[2..], [0.8, 0.0]);
        let stereo = route([send(1.0), off], InputMode::Stereo);
        assert!((stereo[2] - 0.275).abs() < 1e-6 && stereo[3] == 0.0);
    }

    #[test]
    fn the_reverb_never_delays_nor_changes_the_voice() {
        // No voice input, or the reverb turned down: sent bit-exact, even at full scale.
        let mut peak = [0.0; 2];
        assert_eq!(add_tail([1.0, -0.99], [0.0; 2], &mut peak), [1.0, -0.99]);
        assert_eq!(peak, [1.0, 0.99]);
        // Too hot with its tail: bent, and the meters show it.
        let mut peak = [0.0; 2];
        let y = add_tail([0.9, 0.1], [0.3, 0.1], &mut peak);
        assert!(y[0] > MIXER_LIMIT_KNEE && y[0] <= 1.0, "{y:?}");
        assert!((y[1] - 0.2).abs() < 1e-6 && peak[0] > 1.1);

        // The voice comes out at the very sample it comes in; its tail follows.
        let mut reverb = InputReverb::new(InputMode::Mono);
        let sent: Vec<f32> = (0..SAMPLE_RATE / 2)
            .map(|i| {
                let x = if i == 1000 { 0.5 } else { 0.0 };
                let tail = reverb.next([x, 0.0]);
                add_tail([x; 2], tail, &mut [0.0; 2])[0]
            })
            .collect();
        assert!(sent[..1000].iter().all(|&x| x == 0.0));
        assert_eq!(sent[1000], 0.5);
        assert!(sent[1001..].iter().any(|&x| x != 0.0));
    }

    /// Runs `input` (device samples) through the whole capture path in mono: packets sent
    /// so far after each input sample, and what the local monitor gets.
    fn capture_run(
        rate: u32,
        mixer: bool,
        reverb: ReverbSend,
        effects: InputEffects,
        ir: &[f32],
        input: &[f32],
    ) -> (Vec<u64>, Vec<f32>) {
        capture_run_with(|_| {}, rate, mixer, reverb, effects, ir, input)
    }

    fn capture_run_with(
        setup: impl Fn(&AudioControls),
        rate: u32,
        mixer: bool,
        reverb: ReverbSend,
        effects: InputEffects,
        ir: &[f32],
        input: &[f32],
    ) -> (Vec<u64>, Vec<f32>) {
        let controls = Arc::new(AudioControls::new([0.0; 2], 1.0, false));
        controls.set_input_mix(&if mixer {
            mixer_coefficients(&[MixerStrip::default()], &[reverb], InputMode::Mono)
        } else {
            reverb_coefficients([reverb; 2], InputMode::Mono)
        });
        controls.set_input_effects(&[effects; MIXER_STRIPS]);
        for input in 0..MIXER_STRIPS {
            controls.set_cabinet(input, ir);
        }
        setup(&controls);
        let mode = if mixer { None } else { Some(InputMode::Mono) };
        let (mut capture, mut mid, stats, mut heard, _peer) =
            capture_for_tests(controls, rate, mode);
        let mut sent_after = Vec::new();
        for &x in input {
            capture.process(
                1,
                |_, _| x,
                &mut mid,
                &mut [[0.0; 2]; MIXER_STRIPS],
                &mut [0.0; 2],
            );
            sent_after.push(stats.tx_packets.load(Ordering::Relaxed));
        }
        let heard = std::iter::from_fn(|| heard.pop().ok()).step_by(2);
        (sent_after, heard.collect())
    }

    /// The capture path of a device that delivers channels 0 and 1, its converter to 48 kHz
    /// if it needs one, what it sent, and what the local monitor gets. `mode`: `None` for
    /// the mixer, with one strip. The last one is where the packets go: keep it until the
    /// end, or Linux and macOS refuse some of them.
    fn capture_for_tests(
        controls: Arc<AudioControls>,
        rate: u32,
        mode: Option<InputMode>,
    ) -> (
        Capture,
        Option<Mid48k>,
        Arc<NetStats>,
        rtrb::Consumer<f32>,
        std::net::UdpSocket,
    ) {
        let peer = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.connect(peer.local_addr().unwrap()).unwrap();
        let stats = Arc::new(NetStats::default());
        let (monitor, heard) = rtrb::RingBuffer::new(1 << 17);
        let router = match mode {
            None => Router::Mixer {
                sources: [0; MIXER_STRIPS],
                len: 1,
            },
            Some(mode) => Router::Pair {
                channel: 0,
                channel_2: usize::from(mode != InputMode::Mono),
                mode,
            },
        };
        // Channels the router can read: stereo and "2 tracks" read channel 1 as well.
        let used = match mode {
            Some(InputMode::Stereo | InputMode::Split) => 2,
            _ => 1,
        };
        let mid = Mid48k::new(&router, rate);
        let capture = Capture {
            sink: CaptureSink {
                sender: Some(AudioSender::for_tests(socket, stats.clone(), false)),
                stereo: false,
                split: false,
                frame_len: FRAME_SIZE,
                frame: Vec::with_capacity(FRAME_SIZE),
                tone: Tone::default(),
                reverb: InputReverb::new(InputMode::Mono),
                monitor,
            },
            router,
            effects: input_chains(SAMPLE_RATE),
            cabinet_versions: [0; MIXER_STRIPS],
            amps: controls.amp_players(),
            tuner: rtrb::RingBuffer::new(1).0,
            mixer: mode.is_none(),
            channels: used,
            controls,
        };
        (capture, mid, stats, heard, peer)
    }

    fn with_amp() -> InputEffects {
        let mut effects = InputEffects::default();
        effects.drive.on = true;
        effects
    }

    /// What the local monitor gets of `input` (left, right), delivered `frames` at a time.
    fn heard_with_amp(mode: Option<InputMode>, input: &[[f32; 2]], frames: usize) -> Vec<f32> {
        let controls = Arc::new(AudioControls::new([0.0; 2], 1.0, false));
        if mode.is_none() {
            let strips = [MixerStrip::default()];
            let mix = mixer_coefficients(&strips, &[ReverbSend::default()], InputMode::Mono);
            controls.set_input_mix(&mix);
        }
        controls.set_input_effects(&[with_amp(); MIXER_STRIPS]);
        let amp = Arc::new(captured_amp::tests::standard());
        controls.set_amps((0..2).map(|i| (i, Some(amp.clone()))).collect());
        let (mut capture, mut mid, _, mut heard, _peer) =
            capture_for_tests(controls, SAMPLE_RATE, mode);
        for block in input.chunks(frames) {
            let read = |i: usize, ch: usize| block[i][ch];
            capture.process(
                block.len(),
                read,
                &mut mid,
                &mut [[0.0; 2]; MIXER_STRIPS],
                &mut [0.0; 2],
            );
        }
        std::iter::from_fn(|| heard.pop().ok()).collect()
    }

    /// The device's buffer size changes nothing, and nothing is heard late: a change of the
    /// input cannot be heard before it, but is at that very sample.
    #[test]
    fn a_captured_amp_is_the_same_with_any_buffer_and_is_not_late() {
        const CHANGE: usize = 1700;
        let input: Vec<[f32; 2]> = (0..4000)
            .map(|i| [0.3 * (i as f32 * 0.05).sin(), 0.2 * (i as f32 * 0.03).sin()])
            .collect();
        let mut other = input.clone();
        other[CHANGE] = [0.9; 2];
        for mode in [
            None,
            Some(InputMode::Mono),
            Some(InputMode::Split),
            Some(InputMode::Stereo),
        ] {
            let whole = heard_with_amp(mode, &input, 512);
            assert_eq!(whole.len(), 2 * input.len());
            assert!(whole.iter().any(|x| x.abs() > 0.01), "{mode:?}");
            for frames in [1, 48, 100] {
                let y = heard_with_amp(mode, &input, frames);
                let off = (whole.iter().zip(&y)).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
                assert!(off < 1e-4, "{mode:?}, {frames} frames: {off}");
            }
            let changed = heard_with_amp(mode, &other, 512);
            let first = (0..whole.len()).find(|&i| whole[i] != changed[i]);
            assert_eq!(first.map(|i| i / 2), Some(CHANGE), "{mode:?}");
        }
    }

    /// The callback neither allocates nor frees when amps come, change and go, whatever is
    /// played meanwhile; and no click is heard.
    #[test]
    fn captured_amps_are_changed_without_memory_work_nor_clicks() {
        let controls = Arc::new(AudioControls::new([0.0; 2], 1.0, false));
        controls.set_input_effects(&[with_amp(); MIXER_STRIPS]);
        let mode = Some(InputMode::Mono);
        let (mut capture, mut mid, _, mut heard, _peer) =
            capture_for_tests(controls.clone(), SAMPLE_RATE, mode);
        let standard = Arc::new(captured_amp::tests::standard());
        let plain = Arc::new(captured_amp::tests::plain(SAMPLE_RATE));
        let other_rate = Arc::new(captured_amp::tests::plain(44_100));
        let mut at = 0;
        let mut kinds = Vec::new();
        // The sender made for tests allocates its buffers with the first packets.
        capture.process(
            1280,
            |_, _| 0.0,
            &mut mid,
            &mut [[0.0; 2]; MIXER_STRIPS],
            &mut [0.0; 2],
        );
        while heard.pop().is_ok() {}
        for amp in [
            None,
            Some(&standard),
            Some(&plain),
            Some(&other_rate),
            Some(&standard),
            None,
        ] {
            controls.set_amps(vec![(0, amp.cloned())]);
            let work = captured_amp::tests::memory_work(|| {
                for _ in 0..75 {
                    let read = |i: usize, _| 0.2 * ((at + i) as f32 * 0.02).sin();
                    capture.process(
                        128,
                        read,
                        &mut mid,
                        &mut [[0.0; 2]; MIXER_STRIPS],
                        &mut [0.0; 2],
                    );
                    at += 128;
                }
            });
            assert_eq!(work, 0, "allocations and frees");
            kinds.push(capture.amps[0].ready());
        }
        // Not at 48 kHz, the rate the chain runs at: the built-in amp, rather than a
        // wrong sound.
        assert_eq!(kinds, [false, true, true, false, true, false]);
        let heard: Vec<f32> = std::iter::from_fn(|| heard.pop().ok()).step_by(2).collect();
        let steps = |y: &[f32]| (y.windows(2)).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        let part = 75 * 128;
        let usual = (0..6).map(|k| steps(&heard[k * part + part / 2..(k + 1) * part]));
        let usual = usual.fold(0.0, f32::max);
        for k in 1..6 {
            let step = steps(&heard[k * part - 10..k * part + part / 2]);
            assert!(step < 1.3 * usual, "change {k}: {step}, usually {usual}");
        }
    }

    #[test]
    fn the_wait_of_the_monitor_is_what_was_queued_before_the_last_block() {
        let us = |queued, block, rate, since| monitor_wait(queued, block, rate, since).as_micros();
        // Same tick (ASIO): the block just added is played at once, or after another one.
        assert_eq!(us(64, 64, 48_000, 0), 0);
        assert_eq!(us(128, 64, 48_000, 0), 1333);
        // Two devices: the output comes later, or has already played a part of the block.
        assert_eq!(us(480, 480, 48_000, 4_000), 4_000);
        assert_eq!(us(288, 480, 48_000, 4_000), 0);
        // The ring is at 48 kHz whatever the device.
        assert_eq!(us(480, 441, 44_100, 0), 0);
    }

    /// Practice: the musician hears exactly what a session would play them, at the same
    /// time, and nothing leaves the computer.
    #[test]
    fn practice_only_leaves_out_the_sending() {
        let play = |practice: bool| {
            let controls = Arc::new(AudioControls::new([0.0; 2], 1.0, false));
            controls.set_input_effects(&[with_amp(); MIXER_STRIPS]);
            let mode = Some(InputMode::Mono);
            let (mut capture, mut mid, stats, mut heard, _peer) =
                capture_for_tests(controls, SAMPLE_RATE, mode);
            if practice {
                capture.sink.sender = None;
            }
            let mut arrivals = Vec::new();
            for block in 0..100 {
                let read = |i: usize, _| 0.2 * ((block * 64 + i) as f32 * 0.05).sin();
                capture.process(
                    64,
                    read,
                    &mut mid,
                    &mut [[0.0; 2]; MIXER_STRIPS],
                    &mut [0.0; 2],
                );
                arrivals.push(heard.slots());
            }
            let heard: Vec<f32> = std::iter::from_fn(|| heard.pop().ok()).collect();
            (arrivals, heard, stats.tx_packets.load(Ordering::Relaxed))
        };
        let (session, practice) = (play(false), play(true));
        assert!(session.1.iter().any(|s| s.abs() > 0.01), "nothing heard");
        assert_eq!((session.0, session.1), (practice.0, practice.1));
        assert_eq!((session.2, practice.2), (100, 0));
    }

    /// Every packet leaves after the same input sample with and without effects, and the
    /// voice is at the same place in what is sent.
    #[test]
    fn no_effect_adds_latency_to_the_capture_path() {
        const VOICE_AT: [usize; 3] = [0, 777, 5000];
        let input: Vec<f32> = (0..10_000)
            .map(|i| if VOICE_AT.contains(&i) { 0.5 } else { 0.0 })
            .collect();
        let peak = |v: &[f32]| {
            let after = &v[4000..];
            (0..after.len()).max_by(|&a, &b| after[a].abs().total_cmp(&after[b].abs()))
        };
        let (off, none) = (ReverbSend::default(), InputEffects::default());
        let reverb = ReverbSend {
            on: true,
            amount: 1.0,
        };
        let mut all = none;
        all.low_cut.on = true;
        all.compressor.on = true;
        all.eq = Eq {
            on: true,
            low_db: 6.0,
            mid_db: -3.0,
            high_db: 6.0,
        };
        let mut cases = [
            (reverb, none),
            (off, none),
            (off, none),
            (off, none),
            (off, none),
        ];
        cases[1].1.low_cut.on = true;
        cases[2].1.compressor.on = true;
        cases[3].1.eq = all.eq;
        cases[4].1.delay.on = true;
        all.delay.on = true;
        for (rate, mixer) in [(SAMPLE_RATE, false), (SAMPLE_RATE, true), (44_100, false)] {
            let (packets, dry) = capture_run(rate, mixer, off, none, &[], &input);
            assert!(packets.last() > Some(&100), "{rate} Hz: nothing sent");
            for (i, &(reverb, effects)) in cases.iter().chain([&(reverb, all)]).enumerate() {
                let case = format!("{rate} Hz, mixer {mixer}, case {i}");
                let (packets_wet, wet) = capture_run(rate, mixer, reverb, effects, &[], &input);
                assert_eq!(packets, packets_wet, "{case}: packets sent later");
                assert_eq!(dry.len(), wet.len(), "{case}");
                assert_eq!(peak(&dry), peak(&wet), "{case}: voice moved");
                assert!(dry != wet || effects.delay.on, "{case}: nothing heard");
                if i == 0 {
                    // The reverb only adds: bit-exact until the first tail.
                    assert_eq!(dry[..1000], wet[..1000], "{case}");
                }
            }
        }
    }

    /// The drive and the cabinet change the shape of a sound, so its loudest sample tells
    /// nothing: what must not move is the first sample sent that a pick has any effect on.
    #[test]
    fn no_guitar_effect_adds_latency_to_the_capture_path() {
        // Silence around the pick: over another sound, the very start of its attack can be
        // too small for the precision of the numbers it is added to.
        let quiet = vec![0.0f32; 8_000];
        let mut picked = quiet.clone();
        picked[5000] += 0.5;
        let ir: Vec<f32> = (0..1024)
            .map(|i| (-(i as f32) / 40.0).exp() / 20.0)
            .collect();
        let off = ReverbSend::default();
        let reverb = ReverbSend {
            on: true,
            amount: 0.5,
        };
        type Edit = fn(&mut InputEffects);
        let effects: [(&str, Edit); 13] = [
            ("gate", |e| e.gate.on = true),
            ("gain", |e| e.boost.on = true),
            ("drive", |e| e.drive.on = true),
            ("cabinet", |e| e.cabinet.on = true),
            ("eq", |e| {
                e.eq.on = true;
                e.eq.high_db = 6.0;
            }),
            ("chorus", |e| e.chorus.on = true),
            ("delay", |e| e.delay.on = true),
            ("octaver", |e| e.octave.on = true),
            ("auto-wah", |e| e.wah.on = true),
            ("bass drive", |e| {
                e.source = Source::Bass;
                e.drive.on = true;
            }),
            ("bass cabinet", |e| {
                e.source = Source::Bass;
                e.cabinet.on = true;
            }),
            ("bass", |e| {
                e.source = Source::Bass;
                e.gate.on = true;
                e.octave.on = true;
                e.wah.on = true;
                e.compressor.on = true;
                e.drive.on = true;
                e.cabinet.on = true;
                e.eq.on = true;
            }),
            ("all", |e| {
                e.gate.on = true;
                e.boost.on = true;
                e.drive.on = true;
                e.cabinet.on = true;
                e.eq.on = true;
                e.chorus.on = true;
                e.delay.on = true;
            }),
        ];
        for (rate, mixer) in [(SAMPLE_RATE, false), (SAMPLE_RATE, true), (44_100, false)] {
            let run = |reverb, effects, ir: &[f32]| {
                let (packets, without) = capture_run(rate, mixer, reverb, effects, ir, &quiet);
                let (_, with) = capture_run(rate, mixer, reverb, effects, ir, &picked);
                let first = without.iter().zip(&with).position(|(a, b)| a != b);
                (packets, first)
            };
            let dry = run(off, InputEffects::default(), &[]);
            assert!(dry.0.last() > Some(&100) && dry.1.is_some());
            for (name, edit) in effects {
                let mut effects = InputEffects::default();
                edit(&mut effects);
                let reverb = if name == "all" { reverb } else { off };
                // What leaves is never later: that is the latency this checks, and it holds
                // for every effect at every rate. Where the pick is first *heard* must not
                // move earlier either — except behind a gate at another rate than 48 kHz:
                // the converter spreads a pick's very start over its kernel, below the gate's
                // threshold, and the gate mutes those first samples (inaudibly, and without
                // delaying what follows), so it may move a few samples later.
                let gating = effects.gate.on && rate != SAMPLE_RATE;
                let check = |got: (Vec<u64>, Option<usize>), why: &str| {
                    assert!(
                        got.0 == dry.0,
                        "{rate} Hz, mixer {mixer}: {name}{why}: sent later"
                    );
                    assert!(
                        !gating && got == dry || gating && got.1 >= dry.1,
                        "{rate} Hz, mixer {mixer}: {name}{why}"
                    );
                };
                check(run(reverb, effects, &[]), "");
                if effects.cabinet.on {
                    check(run(reverb, effects, &ir), ", own cabinet");
                }
            }
        }
    }

    #[test]
    fn echoes_come_back_on_time_and_nothing_exceeds_full_scale() {
        let mut effects = InputEffects::default();
        effects.delay = Delay {
            on: true,
            time_ms: 50.0,
            mix: 0.5,
            ..effects.delay
        };
        let mut input = vec![0.0; 6000];
        input[1000] = 0.5;
        for mixer in [false, true] {
            let (_, heard) = capture_run(
                SAMPLE_RATE,
                mixer,
                ReverbSend::default(),
                effects,
                &[],
                &input,
            );
            assert_eq!(heard[1000], 0.5, "the voice itself is untouched");
            assert!((heard[1000 + 2400] - 0.25).abs() < 1e-3);
        }
        // Much too loud: bent below full scale, never cut hard.
        effects.eq = Eq {
            on: true,
            low_db: 12.0,
            ..Eq::default()
        };
        let loud: Vec<f32> = (0..9000).map(|i| (i as f32 * 0.01).sin()).collect();
        let (_, heard) = capture_run(
            SAMPLE_RATE,
            false,
            ReverbSend::default(),
            effects,
            &[],
            &loud,
        );
        assert!(heard.iter().all(|x| x.abs() <= 1.0));
    }

    #[test]
    fn each_track_has_its_own_reverb() {
        let run = |mode, send: [f32; 2]| {
            let mut reverb = InputReverb::new(mode);
            let mut energy = [0.0f32; 2];
            for i in 0..SAMPLE_RATE / 2 {
                let x = if i < 2000 { send } else { [0.0; 2] };
                let tail = reverb.next(x);
                energy[0] += tail[0] * tail[0];
                energy[1] += tail[1] * tail[1];
            }
            energy
        };
        let first = run(InputMode::Split, [0.5, 0.0]);
        assert!(first[0] > 0.0 && first[1] == 0.0, "{first:?}");
        let second = run(InputMode::Split, [0.0, 0.5]);
        assert!(second[0] == 0.0 && second[1] > 0.0, "{second:?}");
        // Mono: both sides equal, only the left one is sent. Stereo: a wide tail.
        let mono = run(InputMode::Mono, [0.5, 0.0]);
        assert_eq!(mono[0], mono[1]);
        let stereo = run(InputMode::Stereo, [0.5, 0.0]);
        assert!(stereo[0] > 0.0 && stereo[1] > 0.0 && stereo[0] != stereo[1]);
    }

    #[test]
    fn tuned_input_round_trips_through_the_controls() {
        let c = AudioControls::new([0.0; 2], 0.0, false);
        assert_eq!(c.tuned_input(), None);
        c.set_tuned_input(Some(0));
        assert_eq!(c.tuned_input(), Some(0));
        c.set_tuned_input(None);
        assert_eq!(c.tuned_input(), None);
    }

    /// A quiet microphone brought up by its knob is compressed as if it were loud.
    #[test]
    fn the_compressor_knows_the_gain_knob_of_the_strip() {
        let controls = Arc::new(AudioControls::new([6.0, 0.0], 0.0, false));
        let (mut capture, ..) = capture_for_tests(controls.clone(), SAMPLE_RATE, None);
        let track = 10f32.powf(6.0 / 20.0);
        assert_eq!(capture.begin_block().effect_gain[0], track);
        let quiet = MixerStrip {
            gain_db: 24.0,
            gain: 0.5,
            ..MixerStrip::default()
        };
        controls.set_strip_gains(&[quiet]);
        let got = capture.begin_block().effect_gain;
        assert!(
            (got[0] / track - 10f32.powf(24.0 / 20.0)).abs() < 1e-3,
            "{got:?}"
        );
        controls.set_strip_gains(&[]);
        assert_eq!(capture.begin_block().effect_gain[0], track, "mixer closed");
    }

    #[test]
    fn mixer_levels_round_trip_through_the_controls() {
        let c = AudioControls::new([0.0; 2], 0.0, false);
        let mut mix = [[0.0; 4]; MIXER_STRIPS];
        mix[0] = [0.5, 1.0, 0.25, 0.0];
        mix[7] = [f32::NAN, 99.0, 0.0, -1.0];
        c.set_input_mix(&mix);
        let got = c.input_mix();
        assert_eq!(got[0], [0.5, 1.0, 0.25, 0.0]);
        assert_eq!(got[7], [0.0, MAX_COEFFICIENT, 0.0, 0.0]);
        publish_peak(&c.mixer_peak[2][0], 0.3);
        publish_peak(&c.mixer_peak[2][1], 0.6);
        assert_eq!(c.take_mixer_peak(2), [0.3, 0.6]);
        assert_eq!(c.take_mixer_peak(2), [0.0; 2]);
        assert_eq!(c.take_mixer_peak(99), [0.0; 2]);
    }

    /// At 48 kHz nothing is converted nor copied. At another rate, only the inputs in use
    /// are, each once, whatever their place on the interface.
    #[test]
    fn only_the_inputs_in_use_are_converted() {
        let mut sources = [0; MIXER_STRIPS];
        sources[..3].copy_from_slice(&[16, 2, 16]);
        let router = Router::Mixer { sources, len: 3 };
        assert!(Mid48k::new(&router, SAMPLE_RATE).is_none());
        let mut mid = Mid48k::new(&router, 44_100).unwrap();
        assert_eq!(mid.inputs.len(), 2);
        // A constant level goes through the converters unchanged.
        mid.fill(441, |_, ch| ch as f32 / 100.0);
        assert!((479..=481).contains(&mid.frames), "{}", mid.frames);
        let last = mid.frames - 1;
        assert!((mid.get(last, 16) - 0.16).abs() < 1e-4);
        assert!((mid.get(last, 2) - 0.02).abs() < 1e-4);
    }

    /// The CLIP light sees what the interface delivers: a single sample at full scale,
    /// which the conversion to 48 kHz would lower.
    #[test]
    fn a_short_clipping_is_seen_at_every_rate() {
        for rate in [44_100, SAMPLE_RATE, 96_000] {
            let controls = Arc::new(AudioControls::new([0.0; 2], 1.0, false));
            let (mut capture, mut mid, _, _heard, _peer) = capture_for_tests(controls, rate, None);
            let mut strips = [[0.0; 2]; MIXER_STRIPS];
            // The buffers of the test's sender grow at the first packets.
            capture.process(1280, |_, _| 0.0, &mut mid, &mut strips, &mut [0.0; 2]);
            let read = |i: usize, _| if i == 100 { -1.0 } else { 0.0 };
            let work = captured_amp::tests::memory_work(|| {
                capture.process(256, read, &mut mid, &mut strips, &mut [0.0; 2]);
            });
            assert_eq!(work, 0, "allocations and frees at {rate} Hz");
            assert_eq!(strips[0][0], 1.0, "{rate} Hz");
        }
    }

    /// The interface runs at 44.1 kHz and the capture was made at 48 kHz — the usual case:
    /// the input is converted before the chain, so the capture plays, and it adds nothing
    /// to the delay (the converters were already on the path).
    #[test]
    fn a_48_khz_capture_plays_at_44_100_and_adds_no_latency() {
        let input: Vec<f32> = (0..8_000).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
        let amp = Arc::new(captured_amp::tests::standard());
        let setup = |c: &AudioControls| c.set_amps(vec![(0, Some(amp.clone()))]);
        let off = ReverbSend::default();
        let (packets, built_in) =
            capture_run_with(|_| {}, 44_100, false, off, with_amp(), &[], &input);
        let (packets_amp, with) =
            capture_run_with(setup, 44_100, false, off, with_amp(), &[], &input);
        // The capture plays: its sound replaces the built-in one's.
        assert!(with.iter().any(|x| x.abs() > 0.01), "nothing heard");
        assert_ne!(built_in, with, "the capture did not play");
        // And nothing leaves later than without it.
        assert_eq!(packets, packets_amp, "the amp delayed the packets");
    }

    /// A capture made at the interface's rate but not 48 kHz still cannot play: the chain
    /// runs at 48 kHz, and the built-in amp takes over.
    #[test]
    fn a_44_100_capture_is_still_refused() {
        let input: Vec<f32> = (0..4_000).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
        let amp = Arc::new(captured_amp::tests::plain(44_100));
        let with = |c: &AudioControls| c.set_amps(vec![(0, Some(amp.clone()))]);
        let off = ReverbSend::default();
        let (packets_a, heard_a) =
            capture_run_with(with, 44_100, false, off, with_amp(), &[], &input);
        let (packets_b, heard_b) =
            capture_run_with(|_| {}, 44_100, false, off, with_amp(), &[], &input);
        assert_eq!(
            (packets_a, heard_a),
            (packets_b, heard_b),
            "the refused capture changed the sound"
        );
    }

    /// Whatever the driver hands out in one callback, the converters and the effects run
    /// the same: one big callback, or many small ones, give the very same sound — and a
    /// callback larger than [`RESAMPLE_CHUNK`] is chunked, not truncated.
    #[test]
    fn the_callback_size_changes_nothing_at_44_100() {
        let input: Vec<f32> = (0..9_000).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
        let run = |step: usize| {
            let controls = Arc::new(AudioControls::new([0.0; 2], 1.0, false));
            controls.set_input_effects(&[InputEffects::default(); MIXER_STRIPS]);
            let (mut capture, mut mid, _, mut heard, _peer) =
                capture_for_tests(controls, 44_100, Some(InputMode::Mono));
            let mut at = 0;
            while at < input.len() {
                let n = step.min(input.len() - at);
                capture.process(
                    n,
                    |i, _| input[at + i],
                    &mut mid,
                    &mut [[0.0; 2]; MIXER_STRIPS],
                    &mut [0.0; 2],
                );
                at += n;
            }
            std::iter::from_fn(|| heard.pop().ok()).collect::<Vec<f32>>()
        };
        // 9_000 > RESAMPLE_CHUNK: the whole run exercises the chunking too.
        let whole = run(9_000);
        assert!(whole.iter().any(|x| x.abs() > 0.01), "nothing heard");
        assert_eq!(whole, run(1));
        assert_eq!(whole, run(64));
        assert_eq!(whole, run(512));
    }

    /// A channel converted beside another must hear the very same sound as alone: the
    /// converters emit the very same frame counts, and each one's frames go to its own
    /// channel of the interleaved buffer. A write index kept across the channels (the
    /// bug this guards) shifted one channel into the other's frames and left holes in
    /// both: a rotten, detuned sound at every rate but 48 kHz.
    #[test]
    fn a_channel_beside_another_hears_what_it_hears_alone() {
        use std::f64::consts::TAU;
        let rate = 44_100;
        // Half a second: the monitor ring holds it all, nothing is dropped.
        let frames = rate as usize / 2;
        let tone = |at: usize, freq: f64| 0.3 * (TAU * freq * at as f64 / rate as f64).sin() as f32;
        let run = |mode: InputMode, first: f64, second: f64| -> Vec<(f32, f32)> {
            let controls = Arc::new(AudioControls::new([0.0; 2], 1.0, false));
            controls.set_input_effects(&[InputEffects::default(); MIXER_STRIPS]);
            let (mut capture, mut mid, _, mut heard, _peer) =
                capture_for_tests(controls, rate, Some(mode));
            let mut at = 0;
            while at < frames {
                let len = 64.min(frames - at);
                capture.process(
                    len,
                    |i, ch| {
                        let freq = if ch == 0 { first } else { second };
                        tone(at + i, freq)
                    },
                    &mut mid,
                    &mut [[0.0; 2]; MIXER_STRIPS],
                    &mut [0.0; 2],
                );
                at += len;
            }
            let heard: Vec<f32> = std::iter::from_fn(|| heard.pop().ok()).collect();
            heard
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| (c[0], c[1]))
                .collect()
        };
        // Channel 0 alone, on the mono path that converts a single channel.
        let alone: Vec<f32> = run(InputMode::Mono, 441.0, 0.0)
            .into_iter()
            .map(|(l, _)| l)
            .collect();
        let (left, right): (Vec<f32>, Vec<f32>) =
            run(InputMode::Stereo, 441.0, 0.0).into_iter().unzip();
        let (_, other): (Vec<f32>, Vec<f32>) =
            run(InputMode::Stereo, 0.0, 441.0).into_iter().unzip();
        assert_eq!(left.len(), alone.len(), "the counts moved");
        assert_eq!(left, alone, "the channel beside another changed");
        assert_eq!(other, alone, "the two channels shifted into each other");
        assert!(
            right.iter().all(|x| x.abs() < 1e-6),
            "the silent channel leaked"
        );
    }
}
