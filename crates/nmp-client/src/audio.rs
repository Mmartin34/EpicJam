//! Audio device I/O with cpal (WASAPI on Windows, CoreAudio on macOS, ALSA/JACK on Linux).
//!
//! Real-time rules followed in the callbacks: no allocation, no blocking lock
//! (`try_lock` only), no logging. The input callback encodes and sends a packet
//! as soon as a full frame is captured (non-blocking socket), which avoids the
//! extra wake-up latency of handing the frame to another thread.

use crate::net::AudioSender;
use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, FromSample, SampleFormat, SizedSample, Stream, StreamConfig, SupportedStreamConfig,
};
use nmp_core::audio::{FRAME_SIZE, SAMPLE_RATE};
use nmp_core::jitter::JitterBuffer;
use std::sync::{Arc, Mutex};

/// Capacity of the software local-monitor ring (input -> output), in samples.
const MONITOR_RING: usize = 4096;

/// User-selectable audio settings.
#[derive(Debug, Clone)]
pub struct AudioOptions {
    /// Substring of the input device name (default device if `None`).
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// Which channel of the input device carries the instrument (0-based).
    pub input_channel: usize,
    /// Requested device buffer in frames (`None` = driver default).
    pub buffer_frames: Option<u32>,
    pub input_gain: f32,
    /// Software local monitoring level (0 = off). Prefer the interface's direct monitoring.
    pub local_monitor: f32,
    /// Replace the input signal with a 440 Hz test tone.
    pub test_tone: bool,
}

/// Keeps the streams alive; dropping it stops audio.
pub struct AudioStreams {
    _input: Stream,
    _output: Stream,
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
    let (monitor_tx, monitor_rx) = if opts.local_monitor > 0.0 {
        let (p, c) = rtrb::RingBuffer::new(MONITOR_RING);
        (Some(p), Some(c))
    } else {
        (None, None)
    };

    let capture = Capture {
        sender,
        frame: Vec::with_capacity(FRAME_SIZE),
        channel: opts.input_channel,
        channels: in_channels,
        gain: opts.input_gain,
        tone: opts.test_tone.then(Tone::default),
        monitor: monitor_tx,
    };
    let playout = Playout {
        jitter,
        frame: vec![0.0; FRAME_SIZE],
        pos: FRAME_SIZE,
        channels: out_supported.channels() as usize,
        monitor: monitor_rx,
        monitor_gain: opts.local_monitor,
        // Allow at most ~2 device buffers of backlog in the monitor path.
        monitor_backlog: 2 * opts.buffer_frames.unwrap_or(256) as usize,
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
    match name {
        None => if input {
            host.default_input_device()
        } else {
            host.default_output_device()
        }
        .ok_or_else(|| {
            anyhow!(
                "no default {} device",
                if input { "input" } else { "output" }
            )
        }),
        Some(name) => {
            let mut devices = if input {
                host.input_devices()?
            } else {
                host.output_devices()?
            };
            devices
                .find(|d| d.to_string().contains(name))
                .ok_or_else(|| anyhow!("no device matching '{name}' (see `nmp-client devices`)"))
        }
    }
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
            for frame in data.chunks(capture.channels) {
                let s = frame
                    .get(capture.channel)
                    .map(|&v| <f32 as FromSample<T>>::from_sample_(v))
                    .unwrap_or(0.0);
                capture.process(s);
            }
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
            for frame in data.chunks_mut(channels) {
                let v = T::from_sample_(playout.next_sample());
                frame.fill(v);
            }
        },
        |e| tracing::error!("output stream error: {e}"),
        None,
    )?;
    Ok(stream)
}

/// Input side state, owned by the input callback.
struct Capture {
    sender: AudioSender,
    frame: Vec<f32>,
    channel: usize,
    channels: usize,
    gain: f32,
    tone: Option<Tone>,
    monitor: Option<rtrb::Producer<f32>>,
}

impl Capture {
    #[inline]
    fn process(&mut self, input: f32) {
        let s = match &mut self.tone {
            Some(t) => t.next(),
            None => input * self.gain,
        };
        if let Some(m) = &mut self.monitor {
            let _ = m.push(s); // ring full -> drop (output side is not consuming)
        }
        self.frame.push(s);
        if self.frame.len() == FRAME_SIZE {
            self.sender.send_frame(&self.frame);
            self.frame.clear();
        }
    }
}

/// Output side state, owned by the output callback.
struct Playout {
    jitter: Arc<Mutex<JitterBuffer>>,
    frame: Vec<f32>,
    pos: usize,
    channels: usize,
    monitor: Option<rtrb::Consumer<f32>>,
    monitor_gain: f32,
    monitor_backlog: usize,
}

impl Playout {
    #[inline]
    fn next_sample(&mut self) -> f32 {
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
        if let Some(m) = &mut self.monitor {
            if let Ok(v) = m.pop() {
                s += v * self.monitor_gain;
            }
        }
        s
    }

    /// Input and output devices may run on different clocks: never let the
    /// monitor ring grow, or local monitoring latency would creep up.
    fn trim_monitor_backlog(&mut self) {
        if let Some(m) = &mut self.monitor {
            let excess = m.slots().saturating_sub(self.monitor_backlog);
            if excess > 0 {
                if let Ok(chunk) = m.read_chunk(excess) {
                    chunk.commit_all();
                }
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
