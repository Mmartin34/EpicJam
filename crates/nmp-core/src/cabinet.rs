//! Guitar cabinet responses ("IR", impulse responses) from WAV files, made ready for
//! [`crate::effects::InputChain::set_cabinet`]: mono, 48 kHz, without the silence at the
//! start (it would delay the guitar) and at the usual loudness.

use crate::audio::SAMPLE_RATE;

/// Longest response kept: ~21 ms, more than a speaker heard from close up lasts.
pub const IR_LEN: usize = 1024;
/// Largest file worth reading.
pub const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CabinetError {
    NotWav,
    /// Compressed or unusual sample format.
    Format,
    Silent,
}

impl std::fmt::Display for CabinetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotWav => "not a WAV file",
            Self::Format => "WAV format not supported (16, 24 or 32 bits expected)",
            Self::Silent => "this file is silent",
        })
    }
}

impl std::error::Error for CabinetError {}

/// Response in the WAV file `bytes`, never empty.
pub fn from_wav(bytes: &[u8]) -> Result<Vec<f32>, CabinetError> {
    let (samples, rate) = first_channel(bytes)?;
    let peak = samples.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    if peak < 1e-6 {
        return Err(CabinetError::Silent);
    }
    // -40 dB under the peak: before that, only the noise of the recording.
    let start = samples.iter().position(|x| x.abs() > 0.01 * peak);
    let samples = &samples[start.unwrap_or(0)..];
    let step = rate as f64 / SAMPLE_RATE as f64;
    let len = ((samples.len() as f64 / step) as usize).clamp(1, IR_LEN);
    let mut ir: Vec<f32> = (0..len)
        .map(|i| {
            let at = i as f64 * step;
            let (k, part) = (at as usize, at.fract() as f32);
            let get = |k: usize| samples.get(k).copied().unwrap_or(0.0);
            get(k) + part * (get(k + 1) - get(k))
        })
        .collect();
    let gain = mean_gain(&ir);
    if gain < 1e-9 {
        return Err(CabinetError::Silent);
    }
    ir.iter_mut().for_each(|x| *x /= gain);
    Ok(ir)
}

/// Average gain over the range of a guitar, 100 Hz to 4 kHz.
fn mean_gain(ir: &[f32]) -> f32 {
    const POINTS: usize = 24;
    let power = |i: usize| {
        let hz = 100.0 * 40f32.powf(i as f32 / (POINTS - 1) as f32);
        let w = std::f32::consts::TAU * hz / SAMPLE_RATE as f32;
        let (re, im) = ir.iter().enumerate().fold((0.0, 0.0), |(re, im), (n, x)| {
            let (s, c) = (w * n as f32).sin_cos();
            (re + x * c, im + x * s)
        });
        re * re + im * im
    };
    ((0..POINTS).map(power).sum::<f32>() / POINTS as f32).sqrt()
}

/// First channel of a WAV file, and its rate. Reads no more than a response needs.
fn first_channel(bytes: &[u8]) -> Result<(Vec<f32>, u32), CabinetError> {
    use CabinetError::{Format, NotWav};
    if bytes.get(..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return Err(NotWav);
    }
    let u16_at = |b: &[u8], i: usize| Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?));
    let u32_at = |b: &[u8], i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let mut format = None;
    let mut at = 12;
    while let (Some(id), Some(size)) = (bytes.get(at..at + 4), u32_at(bytes, at + 4)) {
        let start = at + 8;
        // A size that lies (some recorders leave 0xFFFFFFFF): up to the end of the file.
        let end = start.saturating_add(size as usize).min(bytes.len());
        let chunk = &bytes[start..end];
        if id == b"fmt " {
            let mut tag = u16_at(chunk, 0).ok_or(NotWav)?;
            if tag == 0xFFFE {
                // "Extensible": the real format is at the start of the GUID.
                tag = u16_at(chunk, 24).ok_or(NotWav)?;
            }
            let channels = u16_at(chunk, 2).ok_or(NotWav)?;
            let rate = u32_at(chunk, 4).ok_or(NotWav)?;
            let bits = u16_at(chunk, 14).ok_or(NotWav)?;
            format = Some((tag, usize::from(channels), rate, bits));
        } else if id == b"data" {
            let (tag, channels, rate, bits) = format.ok_or(NotWav)?;
            if channels == 0 || !(8_000..=384_000).contains(&rate) {
                return Err(Format);
            }
            let read: fn(&[u8]) -> f32 = match (tag, bits) {
                (1, 16) => |b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0,
                (1, 24) => |b| i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2f32.powi(31),
                (1, 32) => |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2f32.powi(31),
                (3, 32) => |b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                _ => return Err(Format),
            };
            let width = usize::from(bits / 8);
            // One second is plenty, silence at the start included.
            let samples = chunk
                .chunks_exact(width * channels)
                .take(rate as usize)
                .map(|frame| read(&frame[..width]))
                .map(|x| if x.is_finite() { x } else { 0.0 })
                .collect();
            return Ok((samples, rate));
        }
        // Chunks are aligned on two bytes.
        at = end + (size as usize & 1);
        if end == bytes.len() {
            break;
        }
    }
    Err(NotWav)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(tag: u16, bits: u16, channels: u16, rate: u32, data: &[u8]) -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WAVE".to_vec();
        // A chunk of odd size that nobody asked for.
        out.extend(b"LIST\x03\0\0\0abc\0");
        out.extend(b"fmt \x10\0\0\0");
        out.extend(tag.to_le_bytes());
        out.extend(channels.to_le_bytes());
        out.extend(rate.to_le_bytes());
        out.extend([0; 6]);
        out.extend(bits.to_le_bytes());
        out.extend(b"data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    /// 100 samples of silence, then a short decay.
    fn decay() -> Vec<f32> {
        let mut x = vec![0.0; 100];
        x.extend((0..400).map(|i| 0.5 * (-(i as f32) / 20.0).exp()));
        x
    }

    #[test]
    fn every_usual_format_gives_the_same_response_without_leading_silence() {
        let x = decay();
        let floats: Vec<u8> = x.iter().flat_map(|x| x.to_le_bytes()).collect();
        let expected = from_wav(&wav(3, 32, 1, 48_000, &floats)).unwrap();
        // The attack is the first sample: the guitar does not wait.
        assert!(expected[0] > expected[1] && expected[0] > 0.0);
        assert!((mean_gain(&expected) - 1.0).abs() < 1e-3);

        let int = |x: f32| (x * 2f32.powi(31)) as i32;
        let pcm = |skip: usize| -> Vec<u8> {
            // Stereo: the other channel must be ignored.
            x.iter()
                .flat_map(|&x| [int(x), int(-0.9)])
                .flat_map(|v| v.to_le_bytes()[skip..].to_vec())
                .collect()
        };
        for (bits, skip) in [(16, 2), (24, 1), (32, 0)] {
            let ir = from_wav(&wav(1, bits, 2, 48_000, &pcm(skip))).unwrap();
            for (a, b) in ir.iter().zip(&expected) {
                assert!((a - b).abs() < 1e-3, "{bits} bits: {a} {b}");
            }
        }
    }

    #[test]
    fn whole_numbers_keep_their_sign() {
        for bits in [16u16, 24, 32] {
            // The smallest step of the format, on 32 bits.
            let step = 1i32 << (32 - bits);
            let samples = [i32::MIN, -(1 << 30), -step, 0, step, 1 << 30];
            let data: Vec<u8> = samples
                .iter()
                .flat_map(|v| v.to_le_bytes()[4 - usize::from(bits / 8)..].to_vec())
                .collect();
            let (read, _) = first_channel(&wav(1, bits, 1, 48_000, &data)).unwrap();
            let expected = samples.map(|v| v as f32 / 2f32.powi(31));
            assert_eq!(read, expected, "{bits} bits");
        }
    }

    #[test]
    fn other_rates_are_converted_and_long_files_cut() {
        let floats: Vec<u8> = vec![0.5f32; 9000]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        let ir = from_wav(&wav(3, 32, 1, 96_000, &floats)).unwrap();
        assert_eq!(ir.len(), IR_LEN);
        let ir = from_wav(&wav(3, 32, 1, 96_000, &floats[..400])).unwrap();
        assert_eq!(ir.len(), 50);
    }

    #[test]
    fn bad_files_are_refused() {
        assert_eq!(from_wav(b""), Err(CabinetError::NotWav));
        assert_eq!(from_wav(b"RIFF\0\0\0\0WAVE"), Err(CabinetError::NotWav));
        assert_eq!(from_wav(&[0; 500]), Err(CabinetError::NotWav));
        let silent = wav(1, 16, 1, 48_000, &[0; 200]);
        assert_eq!(from_wav(&silent), Err(CabinetError::Silent));
        assert_eq!(
            from_wav(&wav(1, 16, 1, 48_000, &[])),
            Err(CabinetError::Silent)
        );
        assert_eq!(
            from_wav(&wav(85, 16, 1, 48_000, &[1; 200])),
            Err(CabinetError::Format)
        );
        assert_eq!(
            from_wav(&wav(1, 16, 0, 48_000, &[1; 200])),
            Err(CabinetError::Format)
        );
        // Truncated anywhere, never a panic.
        let good = wav(1, 24, 2, 44_100, &[7; 600]);
        for cut in 0..good.len() {
            let _ = from_wav(&good[..cut]);
        }
        let nan: Vec<u8> = [f32::NAN, 1.0]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        let ir = from_wav(&wav(3, 32, 1, 48_000, &nan)).unwrap();
        assert!(ir.iter().all(|x| x.is_finite()));
    }
}
