//! # nmp-core
//!
//! Shared, I/O-free building blocks used by both the server and the client:
//!
//! - [`auth`]: password key derivation and the UDP challenge/response.
//! - [`protocol`]: binary UDP wire format (zero-copy decoding).
//! - [`fingerprint`]: short SHA-256 identifier of a binary (client version check).
//! - [`codec`]: audio payload encoders/decoders behind traits (PCM16, IMA ADPCM).
//! - [`link`]: adaptive link quality (PCM16 or ADPCM + redundancy, decided by the receiver).
//! - [`diag`]: latency diagnosis report (stages from sound card to sound card, findings).
//! - [`jitter`]: sequence-indexed jitter buffer with loss concealment and drift control.
//! - [`metronome`]: sample-accurate click generator.
//! - [`dsp`]: small real-time-safe helpers (soft clipping, peak metering).
//! - [`resample`]: low-latency sample-rate conversion (devices not running at 48 kHz).
//! - [`stats`]: network quality estimators (RFC 3550 inter-arrival jitter).
//! - [`loudness`]: K-weighted loudness of each track for the soundcheck.
//! - [`tempo`]: tempo and beat detection of a sequence's click track.
//! - [`instrument`]: instrument chosen per track, shown on the server console.
//!
//! Everything here is deterministic and allocation-free on the hot path so it can be
//! unit-tested in isolation and called from real-time audio callbacks.

/// EpicJam release version shown by both UIs: `EPICJAM_VERSION` at build time (the
/// release tag, set by CI and the packaging scripts), else the crate version.
pub const VERSION: &str = match option_env!("EPICJAM_VERSION") {
    Some(v) if !v.is_empty() => v,
    _ => env!("CARGO_PKG_VERSION"),
};

pub mod auth;
pub mod codec;
pub mod diag;
pub mod dsp;
pub mod fingerprint;
pub mod instrument;
pub mod jitter;
pub mod link;
pub mod loudness;
pub mod metronome;
pub mod protocol;
pub mod resample;
pub mod stats;
pub mod tempo;

/// Global audio parameters shared by every participant of a session.
///
/// They are fixed at compile time on purpose: a single sample rate and frame size
/// means no resampling and no re-framing anywhere in the pipeline, which is the
/// cheapest way to keep latency low and behaviour predictable.
pub mod audio {
    /// Sample rate in Hz. 48 kHz is natively supported by virtually every audio interface.
    pub const SAMPLE_RATE: u32 = 48_000;

    /// Samples per network packet (mono). 128 samples = 2.67 ms at 48 kHz.
    ///
    /// Smaller frames lower packetization delay but raise the packet rate
    /// (and header overhead). 128 is the usual sweet spot for NMP.
    pub const FRAME_SIZE: usize = 128;

    /// Duration of one frame in microseconds.
    pub const FRAME_DURATION_US: u64 = FRAME_SIZE as u64 * 1_000_000 / SAMPLE_RATE as u64;

    /// Duration of one frame in milliseconds (for display).
    pub const FRAME_DURATION_MS: f64 = FRAME_SIZE as f64 * 1000.0 / SAMPLE_RATE as f64;

    /// Exact duration of `frames` frames. Use this (not `FRAME_DURATION_US * n`) for
    /// scheduling: 2666 µs vs 2666.67 µs would drift by 250 ppm.
    pub fn frames_to_duration(frames: u64) -> std::time::Duration {
        let nanos = frames as u128 * FRAME_SIZE as u128 * 1_000_000_000 / SAMPLE_RATE as u128;
        std::time::Duration::from_nanos(nanos as u64)
    }
}
