//! Audio payload codecs.
//!
//! The rest of the system only depends on the [`AudioEncoder`] / [`AudioDecoder`]
//! traits (dependency inversion), so adding a compressed codec such as Opus is a
//! matter of implementing them and registering a new [`CodecId`].
//!
//! Why PCM16 first:
//! - Zero algorithmic delay and negligible CPU cost.
//! - Bit-exact, which makes latency measurements and tests trivial.
//! - Cost: ~768 kbit/s per mono stream (+ UDP/IP headers ~ 0.9 Mbit/s). Fine on
//!   fibre/cable, too much for weak ADSL uplinks, where Opus (CELT, 2.5 ms frames,
//!   ~64-128 kbit/s, +2.5 ms look-ahead) becomes the better trade-off.

use std::fmt;

/// Codec identifier carried in every audio packet.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecId {
    /// Signed 16-bit little-endian PCM, mono.
    Pcm16 = 1,
    /// Signed 16-bit little-endian PCM, stereo interleaved (L, R, L, R...).
    /// Used for the return mix when stereo is enabled (2x the downlink bandwidth).
    Pcm16Stereo = 2,
    // Reserved: Opus = 3,
}

impl CodecId {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Pcm16),
            2 => Some(Self::Pcm16Stereo),
            _ => None,
        }
    }

    /// Audio channels carried by one packet.
    pub fn channels(self) -> usize {
        match self {
            Self::Pcm16 => 1,
            Self::Pcm16Stereo => 2,
        }
    }
}

/// Errors that can occur while decoding a payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// Payload length does not match what the codec expects.
    BadLength {
        expected: usize,
        got: usize,
    },
    UnknownCodec(u8),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadLength { expected, got } => {
                write!(f, "bad payload length: expected {expected}, got {got}")
            }
            Self::UnknownCodec(id) => write!(f, "unknown codec id {id}"),
        }
    }
}

impl std::error::Error for CodecError {}

/// Turns a frame of f32 samples into bytes.
pub trait AudioEncoder: Send {
    fn id(&self) -> CodecId;
    /// Appends the encoded frame to `out`.
    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>);
}

/// Turns bytes back into a frame of f32 samples (interleaved when multichannel).
pub trait AudioDecoder: Send {
    fn id(&self) -> CodecId;
    fn channels(&self) -> usize {
        self.id().channels()
    }
    /// Decodes into `out`; `out.len()` is the expected number of samples.
    fn decode(&mut self, data: &[u8], out: &mut [f32]) -> Result<(), CodecError>;
}

/// Stateless 16-bit PCM codec.
#[derive(Debug, Default, Clone, Copy)]
pub struct Pcm16;

impl AudioEncoder for Pcm16 {
    fn id(&self) -> CodecId {
        CodecId::Pcm16
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) {
        out.reserve(pcm.len() * 2);
        for &s in pcm {
            let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
}

impl AudioDecoder for Pcm16 {
    fn id(&self) -> CodecId {
        CodecId::Pcm16
    }

    fn decode(&mut self, data: &[u8], out: &mut [f32]) -> Result<(), CodecError> {
        decode_s16(data, out)
    }
}

/// Stateless 16-bit PCM, stereo interleaved. Same sample format as [`Pcm16`]: only
/// the codec id (and thus the expected frame length) differs.
#[derive(Debug, Default, Clone, Copy)]
pub struct Pcm16Stereo;

impl AudioEncoder for Pcm16Stereo {
    fn id(&self) -> CodecId {
        CodecId::Pcm16Stereo
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) {
        Pcm16.encode(pcm, out);
    }
}

impl AudioDecoder for Pcm16Stereo {
    fn id(&self) -> CodecId {
        CodecId::Pcm16Stereo
    }

    fn decode(&mut self, data: &[u8], out: &mut [f32]) -> Result<(), CodecError> {
        decode_s16(data, out)
    }
}

fn decode_s16(data: &[u8], out: &mut [f32]) -> Result<(), CodecError> {
    if data.len() != out.len() * 2 {
        return Err(CodecError::BadLength {
            expected: out.len() * 2,
            got: data.len(),
        });
    }
    let (pairs, _) = data.as_chunks::<2>();
    for (dst, &pair) in out.iter_mut().zip(pairs) {
        *dst = i16::from_le_bytes(pair) as f32 / i16::MAX as f32;
    }
    Ok(())
}

/// Factory: builds a decoder for a codec id received from the network.
pub fn decoder_for(id: u8) -> Result<Box<dyn AudioDecoder>, CodecError> {
    match CodecId::from_u8(id) {
        Some(CodecId::Pcm16) => Ok(Box::new(Pcm16)),
        Some(CodecId::Pcm16Stereo) => Ok(Box::new(Pcm16Stereo)),
        None => Err(CodecError::UnknownCodec(id)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm16_roundtrip_is_close_and_clamps() {
        let input = [0.0, 0.5, -0.5, 1.0, -1.0, 2.0, -2.0];
        let mut bytes = Vec::new();
        Pcm16.encode(&input, &mut bytes);
        let mut out = [0.0f32; 7];
        Pcm16.decode(&bytes, &mut out).unwrap();
        for (i, (a, b)) in input.iter().zip(out).enumerate() {
            assert!(
                (a.clamp(-1.0, 1.0) - b).abs() < 1e-4,
                "sample {i}: {a} vs {b}"
            );
        }
    }

    #[test]
    fn pcm16_rejects_wrong_length() {
        let mut out = [0.0f32; 4];
        assert!(Pcm16.decode(&[0u8; 7], &mut out).is_err());
    }
}
