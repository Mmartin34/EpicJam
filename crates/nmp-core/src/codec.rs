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
//!
//! IMA ADPCM ([`AdpcmEncoder`]) is the degraded-link codec (see `crate::link`):
//! 4 bits per sample (~3.8x smaller than PCM16), still **zero algorithmic delay**
//! and a few ns per sample. Every frame is self-contained (its header carries the
//! first sample and the quantizer step), so losing a packet never corrupts the next
//! ones, and the payload can append ADPCM copies of the previous frames:
//!
//! ```text
//! [r: u8][block seq][block seq-1]...[block seq-r]      (r <= MAX_REDUNDANCY)
//! block = per channel: [first sample: i16 LE][step index: u8][(n-1) 4-bit codes]
//! ```
//!
//! Silence ([`CodecId::Silence`], [`CodecId::SilenceStereo`]) has an empty payload:
//! a frame of zeros, sent instead of a quiet frame (see `crate::link::SilenceGate`).
//! Packets keep their rate and sequence numbers, so receivers treat it as any
//! received frame (no loss, no change in the jitter buffer or the drift estimate).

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
    /// IMA ADPCM, mono, with optional redundant copies of previous frames.
    Adpcm = 3,
    /// IMA ADPCM, stereo (one block per channel).
    AdpcmStereo = 4,
    /// A mono frame of silence (empty payload).
    Silence = 5,
    /// A stereo frame of silence (empty payload).
    SilenceStereo = 6,
}

impl CodecId {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Pcm16),
            2 => Some(Self::Pcm16Stereo),
            3 => Some(Self::Adpcm),
            4 => Some(Self::AdpcmStereo),
            5 => Some(Self::Silence),
            6 => Some(Self::SilenceStereo),
            _ => None,
        }
    }

    /// Audio channels carried by one packet.
    pub fn channels(self) -> usize {
        match self {
            Self::Pcm16 | Self::Adpcm | Self::Silence => 1,
            Self::Pcm16Stereo | Self::AdpcmStereo | Self::SilenceStereo => 2,
        }
    }
}

/// Maximum number of redundant frame copies an ADPCM payload may carry.
pub const MAX_REDUNDANCY: usize = 2;

/// Errors that can occur while decoding a payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// Payload length does not match what the codec expects.
    BadLength {
        expected: usize,
        got: usize,
    },
    UnknownCodec(u8),
    /// Malformed redundancy header, or a frame the payload does not carry.
    BadRedundancy,
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadLength { expected, got } => {
                write!(f, "bad payload length: expected {expected}, got {got}")
            }
            Self::UnknownCodec(id) => write!(f, "unknown codec id {id}"),
            Self::BadRedundancy => write!(f, "bad redundancy header"),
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
    /// Decodes the packet's own frame into `out`; `out.len()` is the expected number
    /// of samples.
    fn decode(&mut self, data: &[u8], out: &mut [f32]) -> Result<(), CodecError>;
    /// Frames carried by a payload: 1, plus any redundant copies of previous frames.
    fn frame_count(&self, data: &[u8]) -> Result<usize, CodecError> {
        let _ = data;
        Ok(1)
    }
    /// Decodes frame `age` of the payload: 0 = the packet's frame, `k` = the copy of
    /// the frame sent `k` packets earlier.
    fn decode_frame(&mut self, data: &[u8], age: usize, out: &mut [f32]) -> Result<(), CodecError> {
        if age == 0 {
            self.decode(data, out)
        } else {
            Err(CodecError::BadRedundancy)
        }
    }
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

fn to_s16(s: f32) -> i16 {
    (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16
}

const ADPCM_INDEX: [i8; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];
const ADPCM_STEP: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];
const ADPCM_MAX_INDEX: usize = ADPCM_STEP.len() - 1;

/// Bytes of one ADPCM block (one frame, all channels).
pub const fn adpcm_block_len(samples_per_channel: usize, channels: usize) -> usize {
    // First sample in the header, then one nibble per remaining sample.
    channels * (3 + samples_per_channel / 2)
}

/// Applies one 4-bit code to the decoder state. The encoder uses it too, so both
/// sides reconstruct exactly the same signal.
#[inline]
fn adpcm_expand(code: u8, pred: &mut i32, index: &mut usize) {
    let step = ADPCM_STEP[*index];
    let mut delta = step >> 3;
    if code & 4 != 0 {
        delta += step;
    }
    if code & 2 != 0 {
        delta += step >> 1;
    }
    if code & 1 != 0 {
        delta += step >> 2;
    }
    let p = if code & 8 != 0 {
        *pred - delta
    } else {
        *pred + delta
    };
    *pred = p.clamp(i16::MIN as i32, i16::MAX as i32);
    *index = (*index as i32 + ADPCM_INDEX[code as usize] as i32).clamp(0, ADPCM_MAX_INDEX as i32)
        as usize;
}

#[inline]
fn adpcm_quantize(sample: i32, pred: &mut i32, index: &mut usize) -> u8 {
    let step = ADPCM_STEP[*index];
    let mut diff = sample - *pred;
    let mut code = 0u8;
    if diff < 0 {
        code = 8;
        diff = -diff;
    }
    if diff >= step {
        code |= 4;
        diff -= step;
    }
    if diff >= step >> 1 {
        code |= 2;
        diff -= step >> 1;
    }
    if diff >= step >> 2 {
        code |= 1;
    }
    adpcm_expand(code, pred, index);
    code
}

/// IMA ADPCM encoder (`CH` = 1 or 2 interleaved channels). The step index carries
/// over between frames for quality, but is written in every block header, so the
/// decoder stays stateless.
#[derive(Debug, Clone, Copy)]
pub struct AdpcmEncoder<const CH: usize> {
    index: [u8; CH],
}

impl<const CH: usize> Default for AdpcmEncoder<CH> {
    fn default() -> Self {
        Self { index: [0; CH] }
    }
}

impl<const CH: usize> AdpcmEncoder<CH> {
    /// Appends one block (no redundancy header) for an interleaved frame.
    pub fn encode_block(&mut self, pcm: &[f32], out: &mut Vec<u8>) {
        for (ch, index) in self.index.iter_mut().enumerate() {
            let mut samples = pcm.iter().skip(ch).step_by(CH).map(|&s| to_s16(s));
            let Some(first) = samples.next() else {
                return;
            };
            out.extend_from_slice(&first.to_le_bytes());
            out.push(*index);
            let (mut pred, mut idx) = (first as i32, *index as usize);
            let mut low: Option<u8> = None;
            for s in samples {
                let code = adpcm_quantize(s as i32, &mut pred, &mut idx);
                match low.take() {
                    Some(l) => out.push(l | (code << 4)),
                    None => low = Some(code),
                }
            }
            if let Some(l) = low {
                out.push(l);
            }
            *index = idx as u8;
        }
    }
}

impl<const CH: usize> AudioEncoder for AdpcmEncoder<CH> {
    fn id(&self) -> CodecId {
        AdpcmDecoder::<CH>.id()
    }

    /// A payload without redundant copies (see `crate::link::LinkEncoder` for those).
    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) {
        out.push(0);
        self.encode_block(pcm, out);
    }
}

/// Stateless IMA ADPCM decoder. Zero-sized like the PCM decoders, so swapping
/// decoders on the audio thread (`Box<dyn AudioDecoder>`) never allocates.
#[derive(Debug, Default, Clone, Copy)]
pub struct AdpcmDecoder<const CH: usize>;

const _: () = assert!(std::mem::size_of::<AdpcmDecoder<2>>() == 0);

impl<const CH: usize> AdpcmDecoder<CH> {
    /// `(redundant copies, block length)` of a payload.
    fn layout(data: &[u8]) -> Result<(usize, usize), CodecError> {
        let (&r, blocks) = data.split_first().ok_or(CodecError::BadRedundancy)?;
        let frames = r as usize + 1;
        if r as usize > MAX_REDUNDANCY || blocks.is_empty() || blocks.len() % frames != 0 {
            return Err(CodecError::BadRedundancy);
        }
        Ok((r as usize, blocks.len() / frames))
    }

    fn decode_block(block: &[u8], out: &mut [f32]) -> Result<(), CodecError> {
        let n = out.len() / CH;
        let per = adpcm_block_len(n, 1);
        if block.len() != per * CH || n == 0 {
            return Err(CodecError::BadLength {
                expected: per * CH,
                got: block.len(),
            });
        }
        for (ch, b) in block.chunks_exact(per).enumerate() {
            let mut pred = i16::from_le_bytes([b[0], b[1]]) as i32;
            // Untrusted header: clamp instead of indexing out of bounds.
            let mut idx = (b[2] as usize).min(ADPCM_MAX_INDEX);
            let mut samples = out.iter_mut().skip(ch).step_by(CH);
            if let Some(o) = samples.next() {
                *o = pred as f32 / i16::MAX as f32;
            }
            let codes = b[3..].iter().flat_map(|&byte| [byte & 0x0f, byte >> 4]);
            for (o, code) in samples.zip(codes) {
                adpcm_expand(code, &mut pred, &mut idx);
                *o = pred as f32 / i16::MAX as f32;
            }
        }
        Ok(())
    }
}

impl<const CH: usize> AudioDecoder for AdpcmDecoder<CH> {
    fn id(&self) -> CodecId {
        if CH == 2 {
            CodecId::AdpcmStereo
        } else {
            CodecId::Adpcm
        }
    }

    fn decode(&mut self, data: &[u8], out: &mut [f32]) -> Result<(), CodecError> {
        self.decode_frame(data, 0, out)
    }

    fn frame_count(&self, data: &[u8]) -> Result<usize, CodecError> {
        Ok(Self::layout(data)?.0 + 1)
    }

    fn decode_frame(&mut self, data: &[u8], age: usize, out: &mut [f32]) -> Result<(), CodecError> {
        let (r, len) = Self::layout(data)?;
        if age > r {
            return Err(CodecError::BadRedundancy);
        }
        let start = 1 + age * len;
        Self::decode_block(&data[start..start + len], out)
    }
}

/// Silence: an empty payload decodes to zeros (`CH` = 1 or 2 channels).
#[derive(Debug, Default, Clone, Copy)]
pub struct SilenceDecoder<const CH: usize>;

impl<const CH: usize> AudioDecoder for SilenceDecoder<CH> {
    fn id(&self) -> CodecId {
        if CH == 2 {
            CodecId::SilenceStereo
        } else {
            CodecId::Silence
        }
    }

    fn decode(&mut self, data: &[u8], out: &mut [f32]) -> Result<(), CodecError> {
        if !data.is_empty() {
            return Err(CodecError::BadLength {
                expected: 0,
                got: data.len(),
            });
        }
        out.fill(0.0);
        Ok(())
    }
}

/// Factory: builds a decoder for a codec id received from the network.
/// Every decoder is zero-sized: the `Box` does not allocate.
pub fn decoder_for(id: u8) -> Result<Box<dyn AudioDecoder>, CodecError> {
    match CodecId::from_u8(id) {
        Some(CodecId::Pcm16) => Ok(Box::new(Pcm16)),
        Some(CodecId::Pcm16Stereo) => Ok(Box::new(Pcm16Stereo)),
        Some(CodecId::Adpcm) => Ok(Box::new(AdpcmDecoder::<1>)),
        Some(CodecId::AdpcmStereo) => Ok(Box::new(AdpcmDecoder::<2>)),
        Some(CodecId::Silence) => Ok(Box::new(SilenceDecoder::<1>)),
        Some(CodecId::SilenceStereo) => Ok(Box::new(SilenceDecoder::<2>)),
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

    fn sine_frame(n: usize, freq: f32, offset: usize) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let t = (offset + i) as f32 / 48_000.0;
                0.5 * (std::f32::consts::TAU * freq * t).sin()
            })
            .collect()
    }

    #[test]
    fn adpcm_roundtrip_is_close_and_self_contained() {
        let mut enc = AdpcmEncoder::<1>::default();
        let mut payload = Vec::new();
        // Warm up the step index, then check the second frame alone (no decoder state).
        enc.encode(&sine_frame(128, 440.0, 0), &mut payload);
        payload.clear();
        let input = sine_frame(128, 440.0, 128);
        enc.encode(&input, &mut payload);
        assert_eq!(payload.len(), 1 + adpcm_block_len(128, 1));
        assert_eq!(payload.len(), 68, "~3.8x smaller than PCM16 (256 bytes)");
        let mut dec = decoder_for(CodecId::Adpcm as u8).unwrap();
        let mut out = vec![0.0f32; 128];
        dec.decode(&payload, &mut out).unwrap();
        assert_eq!(out[0], (to_s16(input[0]) as f32) / i16::MAX as f32);
        let err = input
            .iter()
            .zip(&out)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(err < 0.02, "max error {err}");
    }

    #[test]
    fn adpcm_stereo_keeps_channels_apart_and_validates_input() {
        let l = sine_frame(128, 440.0, 0);
        let mut input = Vec::new();
        for s in &l {
            input.extend([*s, -*s * 0.5]);
        }
        let mut payload = Vec::new();
        AdpcmEncoder::<2>::default().encode(&input, &mut payload);
        let mut out = vec![0.0f32; 256];
        AdpcmDecoder::<2>.decode(&payload, &mut out).unwrap();
        for (i, pair) in out.as_chunks::<2>().0.iter().enumerate().skip(16) {
            assert!((pair[0] - l[i]).abs() < 0.05 && (pair[1] + l[i] * 0.5).abs() < 0.05);
        }
        // Corrupt headers never panic.
        assert!(AdpcmDecoder::<2>.decode(&payload[..10], &mut out).is_err());
        assert!(AdpcmDecoder::<2>.decode(&[9, 1, 2], &mut out).is_err());
        assert!(AdpcmDecoder::<2>.decode(&[], &mut out).is_err());
        let mut wild = payload.clone();
        wild[3] = 255; // step index out of the table
        assert!(AdpcmDecoder::<2>.decode(&wild, &mut out).is_ok());
    }
}
