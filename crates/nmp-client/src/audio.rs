//! Audio device I/O with cpal (WASAPI on Windows, CoreAudio on macOS, ALSA/JACK on Linux).
//!
//! Real-time rules followed in the callbacks: no allocation, no blocking lock
//! (`try_lock` only), no logging. The input callback encodes and sends a packet
//! as soon as a full frame is captured (non-blocking socket), which avoids the
//! extra wake-up latency of handing the frame to another thread.
//!
//! Settings that can change while playing (gains, test tone) and level meters are
//! shared with the UI through [`AudioControls`] atomics, read once per callback.

use crate::net::AudioSender;
use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, FromSample, SampleFormat, SizedSample, Stream, StreamConfig, SupportedStreamConfig,
};
use nmp_core::audio::{FRAME_SIZE, SAMPLE_RATE};
use nmp_core::jitter::JitterBuffer;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// Capacity of the software local-monitor ring (input -> output), in samples.
const MONITOR_RING: usize = 4096;
/// Monitor backlog allowed when the driver picks the buffer size.
const DEFAULT_MONITOR_BACKLOG: usize = 512;

/// Device-level settings, fixed for the lifetime of the streams.
#[derive(Debug, Clone)]
pub struct AudioOptions {
    /// Input device name: exact match first, then substring (default device if `None`).
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// Which channel of the input device carries the instrument (0-based).
    pub input_channel: usize,
    /// Requested device buffer in frames (`None` = driver default).
    pub buffer_frames: Option<u32>,
}

/// Lock-free settings and meters shared between the audio callbacks and the UI.
#[derive(Debug)]
pub struct AudioControls {
    input_gain: AtomicU32,
    monitor_gain: AtomicU32,
    test_tone: AtomicBool,
    input_peak: AtomicU32,
    output_peak: AtomicU32,
    /// Samples per callback actually delivered by the driver (may differ from the request).
    input_block: AtomicU32,
    output_block: AtomicU32,
}

impl AudioControls {
    pub fn new(input_gain: f32, monitor_gain: f32, test_tone: bool) -> Self {
        let c = Self {
            input_gain: AtomicU32::new(0),
            monitor_gain: AtomicU32::new(0),
            test_tone: AtomicBool::new(test_tone),
            input_peak: AtomicU32::new(0),
            output_peak: AtomicU32::new(0),
            input_block: AtomicU32::new(0),
            output_block: AtomicU32::new(0),
        };
        c.set_input_gain(input_gain);
        c.set_monitor_gain(monitor_gain);
        c
    }

    /// Linear input gain, clamped to 0..=4.
    pub fn set_input_gain(&self, g: f32) {
        store_f32(&self.input_gain, sanitize(g, 4.0));
    }

    /// Software local monitor level (0 = off), clamped to 0..=2.
    pub fn set_monitor_gain(&self, g: f32) {
        store_f32(&self.monitor_gain, sanitize(g, 2.0));
    }

    pub fn set_test_tone(&self, on: bool) {
        self.test_tone.store(on, Ordering::Relaxed);
    }

    /// Peak level sent to the server since the previous call (resets it).
    pub fn take_input_peak(&self) -> f32 {
        f32::from_bits(self.input_peak.swap(0, Ordering::Relaxed))
    }

    /// Last callback sizes (input, output) in samples per channel; 0 = not started.
    pub fn device_blocks(&self) -> (u32, u32) {
        (
            self.input_block.load(Ordering::Relaxed),
            self.output_block.load(Ordering::Relaxed),
        )
    }

    /// Peak level played to the headphones since the previous call (resets it).
    pub fn take_output_peak(&self) -> f32 {
        f32::from_bits(self.output_peak.swap(0, Ordering::Relaxed))
    }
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

/// Keeps the streams alive; dropping it stops audio.
pub struct AudioStreams {
    _input: Stream,
    _output: Stream,
}

/// A device as shown to the user.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceInfo {
    pub name: String,
    /// Channel count of the device's default configuration.
    pub channels: u16,
}

/// Available input and output devices.
#[derive(Debug, Clone, Default)]
pub struct DeviceList {
    pub inputs: Vec<DeviceInfo>,
    pub outputs: Vec<DeviceInfo>,
}

/// Enumerates devices of the default host (used by the GUI).
pub fn enumerate_devices() -> Result<DeviceList> {
    let host = cpal::default_host();
    let inputs = host
        .input_devices()?
        .map(|d| DeviceInfo {
            channels: d.default_input_config().map(|c| c.channels()).unwrap_or(1),
            name: d.to_string(),
        })
        .collect();
    let outputs = host
        .output_devices()?
        .map(|d| DeviceInfo {
            channels: d.default_output_config().map(|c| c.channels()).unwrap_or(2),
            name: d.to_string(),
        })
        .collect();
    Ok(DeviceList { inputs, outputs })
}

/// Prints available devices and their default configuration.
pub fn list_devices() -> Result<()> {
    let host = cpal::default_host();
    println!("Audio host: {:?}", host.id());
    println!("Input devices:");
    for d in host.input_devices()? {
        let cfg = d
            .default_input_config()
            .map(describe)
            .unwrap_or_else(|e| e.to_string());
        println!("  - {d}  [{cfg}]");
    }
    println!("Output devices:");
    for d in host.output_devices()? {
        let cfg = d
            .default_output_config()
            .map(describe)
            .unwrap_or_else(|e| e.to_string());
        println!("  - {d}  [{cfg}]");
    }
    Ok(())
}

fn describe(c: SupportedStreamConfig) -> String {
    format!(
        "{} ch, {} Hz, {:?}, buffer {:?}",
        c.channels(),
        c.sample_rate(),
        c.sample_format(),
        c.buffer_size()
    )
}

/// Opens input and output devices and starts streaming.
pub fn start(
    opts: &AudioOptions,
    controls: Arc<AudioControls>,
    sender: AudioSender,
    jitter: Arc<Mutex<JitterBuffer>>,
) -> Result<AudioStreams> {
    let host = cpal::default_host();
    let input = find_device(&host, opts.input_device.as_deref(), true)?;
    let output = find_device(&host, opts.output_device.as_deref(), false)?;
    tracing::info!(input = %input, output = %output, "audio devices");

    let in_supported = input.default_input_config()?;
    let out_supported = output.default_output_config()?;
    let in_channels = in_supported.channels() as usize;
    if opts.input_channel >= in_channels {
        bail!(
            "input channel {} out of range (device has {in_channels})",
            opts.input_channel
        );
    }

    // Software local monitor: lock-free SPSC ring from the input to the output callback.
    // Always created so the level can be changed live; nothing is pushed while it is 0.
    let (monitor_tx, monitor_rx) = rtrb::RingBuffer::new(MONITOR_RING);

    let capture = Capture {
        sender,
        frame: Vec::with_capacity(FRAME_SIZE),
        channel: opts.input_channel,
        channels: in_channels,
        controls: controls.clone(),
        tone: Tone::default(),
        monitor: monitor_tx,
    };
    let playout = Playout {
        jitter,
        frame: vec![0.0; FRAME_SIZE],
        pos: FRAME_SIZE,
        channels: out_supported.channels() as usize,
        controls,
        monitor: monitor_rx,
        // Allow at most ~2 device buffers of backlog in the monitor path.
        monitor_backlog: opts
            .buffer_frames
            .map_or(DEFAULT_MONITOR_BACKLOG, |b| 2 * b as usize),
    };

    let input_stream = build_input(&input, &in_supported, opts.buffer_frames, capture)?;
    let output_stream = build_output(&output, &out_supported, opts.buffer_frames, playout)?;
    input_stream.play()?;
    output_stream.play()?;
    Ok(AudioStreams {
        _input: input_stream,
        _output: output_stream,
    })
}

fn find_device(host: &cpal::Host, name: Option<&str>, input: bool) -> Result<cpal::Device> {
    let kind = if input { "input" } else { "output" };
    let Some(name) = name else {
        return if input {
            host.default_input_device()
        } else {
            host.default_output_device()
        }
        .ok_or_else(|| anyhow!("no default {kind} device"));
    };
    let devices: Vec<cpal::Device> = if input {
        host.input_devices()?.collect()
    } else {
        host.output_devices()?.collect()
    };
    // Exact match first, so "Speakers" does not pick "Speakers (2)".
    let pos = devices
        .iter()
        .position(|d| d.to_string() == name)
        .or_else(|| devices.iter().position(|d| d.to_string().contains(name)))
        .ok_or_else(|| anyhow!("no {kind} device matching '{name}' (see `nmp-client devices`)"))?;
    Ok(devices.into_iter().nth(pos).expect("index from position"))
}

/// Forces 48 kHz and the requested buffer size on top of the device's default config.
fn stream_config(supported: &SupportedStreamConfig, buffer_frames: Option<u32>) -> StreamConfig {
    let mut cfg = supported.config();
    cfg.sample_rate = SAMPLE_RATE;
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
            SampleFormat::I16 => $f::<i16>($($args),*),
            SampleFormat::I32 => $f::<i32>($($args),*),
            SampleFormat::U16 => $f::<u16>($($args),*),
            other => bail!("unsupported sample format {other:?}"),
        }
    };
}

fn build_input(
    device: &cpal::Device,
    supported: &SupportedStreamConfig,
    buffer: Option<u32>,
    capture: Capture,
) -> Result<Stream> {
    let cfg = stream_config(supported, buffer);
    dispatch_format!(
        supported.sample_format(),
        input_stream,
        device,
        cfg,
        capture
    )
    .with_context(|| format!("cannot open input '{device}' at {SAMPLE_RATE} Hz, buffer {buffer:?}"))
}

fn build_output(
    device: &cpal::Device,
    supported: &SupportedStreamConfig,
    buffer: Option<u32>,
    playout: Playout,
) -> Result<Stream> {
    let cfg = stream_config(supported, buffer);
    dispatch_format!(
        supported.sample_format(),
        output_stream,
        device,
        cfg,
        playout
    )
    .with_context(|| {
        format!("cannot open output '{device}' at {SAMPLE_RATE} Hz, buffer {buffer:?}")
    })
}

fn input_stream<T>(device: &cpal::Device, cfg: StreamConfig, mut capture: Capture) -> Result<Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let stream = device.build_input_stream(
        cfg,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            let block = capture.begin_block();
            let mut peak = 0.0f32;
            for frame in data.chunks(capture.channels) {
                let s = frame
                    .get(capture.channel)
                    .map(|&v| <f32 as FromSample<T>>::from_sample_(v))
                    .unwrap_or(0.0);
                peak = peak.max(capture.process(s, &block).abs());
            }
            publish_peak(&capture.controls.input_peak, peak);
            let block = (data.len() / capture.channels) as u32;
            capture.controls.input_block.store(block, Ordering::Relaxed);
        },
        |e| tracing::error!("input stream error: {e}"),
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
    let stream = device.build_output_stream(
        cfg,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            playout.trim_monitor_backlog();
            let monitor_gain = load_f32(&playout.controls.monitor_gain);
            let mut peak = 0.0f32;
            for frame in data.chunks_mut(channels) {
                let s = playout.next_sample(monitor_gain);
                peak = peak.max(s.abs());
                frame.fill(T::from_sample_(s));
            }
            publish_peak(&playout.controls.output_peak, peak);
            let block = (data.len() / channels) as u32;
            playout
                .controls
                .output_block
                .store(block, Ordering::Relaxed);
        },
        |e| tracing::error!("output stream error: {e}"),
        None,
    )?;
    Ok(stream)
}

/// Live settings sampled once per input callback.
struct BlockSettings {
    gain: f32,
    tone: bool,
    monitor: bool,
}

/// Input side state, owned by the input callback.
struct Capture {
    sender: AudioSender,
    frame: Vec<f32>,
    channel: usize,
    channels: usize,
    controls: Arc<AudioControls>,
    tone: Tone,
    monitor: rtrb::Producer<f32>,
}

impl Capture {
    fn begin_block(&self) -> BlockSettings {
        BlockSettings {
            gain: load_f32(&self.controls.input_gain),
            tone: self.controls.test_tone.load(Ordering::Relaxed),
            monitor: load_f32(&self.controls.monitor_gain) > 0.0,
        }
    }

    /// Processes one input sample and returns what is sent to the server.
    #[inline]
    fn process(&mut self, input: f32, block: &BlockSettings) -> f32 {
        let s = if block.tone {
            self.tone.next()
        } else {
            input * block.gain
        };
        if block.monitor {
            let _ = self.monitor.push(s); // ring full -> drop (output side is not consuming)
        }
        self.frame.push(s);
        if self.frame.len() == FRAME_SIZE {
            self.sender.send_frame(&self.frame);
            self.frame.clear();
        }
        s
    }
}

/// Output side state, owned by the output callback.
struct Playout {
    jitter: Arc<Mutex<JitterBuffer>>,
    frame: Vec<f32>,
    pos: usize,
    channels: usize,
    controls: Arc<AudioControls>,
    monitor: rtrb::Consumer<f32>,
    monitor_backlog: usize,
}

impl Playout {
    #[inline]
    fn next_sample(&mut self, monitor_gain: f32) -> f32 {
        if self.pos == FRAME_SIZE {
            // try_lock: if the network thread holds the lock right now, play a silent
            // frame rather than block the real-time thread.
            match self.jitter.try_lock() {
                Ok(mut jb) => {
                    jb.pop(&mut self.frame);
                }
                Err(_) => self.frame.fill(0.0),
            }
            self.pos = 0;
        }
        let mut s = self.frame[self.pos];
        self.pos += 1;
        if let Ok(v) = self.monitor.pop() {
            s += v * monitor_gain;
        }
        s
    }

    /// Input and output devices may run on different clocks: never let the
    /// monitor ring grow, or local monitoring latency would creep up.
    fn trim_monitor_backlog(&mut self) {
        let excess = self.monitor.slots().saturating_sub(self.monitor_backlog);
        if excess > 0 {
            if let Ok(chunk) = self.monitor.read_chunk(excess) {
                chunk.commit_all();
            }
        }
    }
}

/// 440 Hz sine used to test the chain without an instrument.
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

    #[test]
    fn peak_meter_keeps_maximum_until_taken() {
        let c = AudioControls::new(1.0, 0.0, false);
        publish_peak(&c.input_peak, 0.25);
        publish_peak(&c.input_peak, 0.75);
        publish_peak(&c.input_peak, 0.5);
        assert_eq!(c.take_input_peak(), 0.75);
        assert_eq!(c.take_input_peak(), 0.0);
    }

    #[test]
    fn gains_are_clamped_and_nan_safe() {
        let c = AudioControls::new(10.0, f32::NAN, false);
        assert_eq!(load_f32(&c.input_gain), 4.0);
        assert_eq!(load_f32(&c.monitor_gain), 0.0);
    }
}
