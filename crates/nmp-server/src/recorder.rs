//! Recording of the mix (MP3 or FLAC, mono or stereo), fully outside the real-time path.
//!
//! ```text
//! engine tick ──(128/256 f32, wait-free push)──> rtrb ring (~4 s) ──> recorder thread
//!                                                         └─ f32le ─> ffmpeg ─> .mp3 / .flac
//! ```
//!
//! While recording, the engine only builds one extra mix (128 mono or 256 interleaved
//! stereo samples) and copies it into a preallocated lock-free ring: no allocation,
//! no lock, no I/O, nothing that can block. If the recorder ever falls 4 s behind
//! (disk stall), the engine drops samples and counts them instead of waiting: the
//! live mix always wins. Encoding runs in a separate ffmpeg process, fed with the raw
//! float mix so the only quantization is the encoder's own (24-bit for FLAC).

use anyhow::{Context, Result};
use nmp_core::audio::SAMPLE_RATE;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Ring capacity: 4 s of stereo audio.
const RING_SAMPLES: usize = SAMPLE_RATE as usize * 2 * 4;
const POLL: Duration = Duration::from_millis(20);

/// Output file format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordFormat {
    /// MP3 320 kbit/s: small, universal.
    #[default]
    Mp3,
    /// FLAC 24-bit: lossless, ~3x bigger than MP3.
    Flac,
}

impl RecordFormat {
    fn extension(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Flac => "flac",
        }
    }

    fn codec_args(self) -> &'static [&'static str] {
        match self {
            Self::Mp3 => &["-codec:a", "libmp3lame", "-b:a", "320k"],
            Self::Flac => &[
                "-codec:a",
                "flac",
                "-sample_fmt",
                "s32",
                "-bits_per_raw_sample",
                "24",
            ],
        }
    }
}

/// Recording settings chosen on the web panel (applied at the next start).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordSettings {
    pub format: RecordFormat,
    pub stereo: bool,
}

impl Default for RecordSettings {
    fn default() -> Self {
        Self {
            format: RecordFormat::Mp3,
            stereo: true,
        }
    }
}

/// Producer end, handed to the engine.
pub type RecordTap = rtrb::Producer<f32>;

/// A recording in progress (owned by the web layer).
pub struct ActiveRecording {
    pub file: String,
    thread: Option<JoinHandle<()>>,
}

impl ActiveRecording {
    /// Waits for the encoder to flush, once the engine has dropped its tap.
    pub fn finish(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Starts ffmpeg and the feeder thread. Returns the tap to give to the engine, which
/// must push interleaved L/R samples when `settings.stereo`.
pub fn start(
    ffmpeg: &Path,
    dir: &Path,
    settings: RecordSettings,
) -> Result<(RecordTap, ActiveRecording)> {
    std::fs::create_dir_all(dir)?;
    let file = format!(
        "epicjam-{}.{}",
        utc_timestamp(),
        settings.format.extension()
    );
    let path = dir.join(&file);
    let channels = if settings.stereo { "2" } else { "1" };
    let mut child = Command::new(ffmpeg)
        .args(["-nostdin", "-v", "error", "-y", "-f", "f32le", "-ar"])
        .arg(SAMPLE_RATE.to_string())
        .args(["-ac", channels, "-i", "pipe:0"])
        .args(settings.format.codec_args())
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .context("cannot start ffmpeg")?;
    let stdin = child.stdin.take().context("ffmpeg stdin")?;
    let (producer, consumer) = rtrb::RingBuffer::new(RING_SAMPLES);
    let thread = std::thread::Builder::new()
        .name("nmp-recorder".into())
        .spawn(move || feed(consumer, stdin, child, path))?;
    Ok((
        producer,
        ActiveRecording {
            file,
            thread: Some(thread),
        },
    ))
}

/// Drains the ring into ffmpeg until the engine drops the producer.
fn feed(mut ring: rtrb::Consumer<f32>, mut stdin: ChildStdin, mut child: Child, path: PathBuf) {
    let mut bytes = Vec::with_capacity(RING_SAMPLES * 4);
    loop {
        let abandoned = ring.is_abandoned();
        let n = ring.slots();
        if n > 0 {
            if let Ok(chunk) = ring.read_chunk(n) {
                bytes.clear();
                for s in chunk.into_iter() {
                    bytes.extend_from_slice(&s.clamp(-1.0, 1.0).to_le_bytes());
                }
                if let Err(e) = stdin.write_all(&bytes) {
                    tracing::warn!("recording aborted, ffmpeg stopped: {e}");
                    break;
                }
            }
        } else if abandoned {
            break;
        } else {
            std::thread::sleep(POLL);
        }
    }
    drop(stdin); // EOF: ffmpeg finalizes the file
    match child.wait() {
        Ok(s) if s.success() => tracing::info!(file = %path.display(), "recording saved"),
        Ok(s) => tracing::warn!(file = %path.display(), "ffmpeg exited with {s}"),
        Err(e) => tracing::warn!("ffmpeg wait failed: {e}"),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RecordingEntry {
    pub file: String,
    pub size: u64,
}

/// Lists recordings, newest first (names embed a sortable timestamp).
pub fn list(dir: &Path) -> Vec<RecordingEntry> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut v: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok().filter(|m| m.is_file())?;
            let file = e.file_name().into_string().ok()?;
            is_recording_name(&file).then_some(RecordingEntry {
                file,
                size: meta.len(),
            })
        })
        .collect();
    v.sort_by(|a, b| b.file.cmp(&a.file));
    v
}

/// Only names this module produces may be downloaded or deleted.
pub fn is_recording_name(file: &str) -> bool {
    file.strip_prefix("epicjam-")
        .and_then(|r| r.strip_suffix(".mp3").or_else(|| r.strip_suffix(".flac")))
        .is_some_and(|ts| ts.len() == 15 && ts.chars().all(|c| c.is_ascii_digit() || c == '-'))
}

/// HTTP content type of a recording file.
pub fn content_type(file: &str) -> &'static str {
    if file.ends_with(".flac") {
        "audio/flac"
    } else {
        "audio/mpeg"
    }
}

/// `YYYYMMDD-HHMMSS` in UTC, without a date library (civil-from-days algorithm).
fn utc_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_names_are_accepted_others_not() {
        let name = format!("epicjam-{}.mp3", utc_timestamp());
        assert!(is_recording_name(&name), "{name}");
        assert!(name.starts_with("epicjam-20"));
        assert!(is_recording_name("epicjam-20260101-000000.flac"));
        for bad in [
            "../epicjam-20260101-000000.mp3",
            "epicjam-x.mp3",
            "users.json",
        ] {
            assert!(!is_recording_name(bad), "{bad}");
        }
    }
}
