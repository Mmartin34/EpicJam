//! Backing sequences (playback tracks with their own click), played by the engine.
//!
//! A sequence file (AC3 or anything ffmpeg reads) holds a stereo music pair and a
//! stereo click pair (default channels 1+2 and 4+5, like the band's AC3 files). At
//! load time ffmpeg decodes it **once**, outside the audio thread (high-quality
//! resampler, triangular dither), into a **stereo** music track and a mono click
//! track at 48 kHz / 16 bit, kept in memory (~60 MB for 4 minutes). The engine then
//! plays it sample-accurately inside its tick, exactly like the metronome: no disk
//! or decoder on the real-time path, so the sequence adds no latency.
//!
//! The library is the `<data>/sequences` folder; names are validated so a request can
//! never reach outside it.

use anyhow::{bail, Context, Result};
use nmp_core::audio::SAMPLE_RATE;
use nmp_core::tempo::{self, TempoMap};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Extensions accepted for upload.
const EXTENSIONS: [&str; 7] = ["ac3", "eac3", "wav", "flac", "mp3", "ogg", "m4a"];
const MAX_NAME_LEN: usize = 120;

/// Which input channels (1-based) form the music and the click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelMap {
    pub music: (u8, u8),
    pub click: (u8, u8),
}

impl Default for ChannelMap {
    fn default() -> Self {
        Self {
            music: (1, 2),
            click: (4, 5),
        }
    }
}

impl ChannelMap {
    /// Parses `"1,2:4,5"` (music pair, then click pair; 1-based channel numbers).
    pub fn parse(s: &str) -> Result<Self> {
        let pair = |p: &str| -> Result<(u8, u8)> {
            let (a, b) = p.split_once(',').context("expected 'a,b'")?;
            let (a, b): (u8, u8) = (a.trim().parse()?, b.trim().parse()?);
            if a == 0 || b == 0 || a > 16 || b > 16 {
                bail!("channels are numbered 1..16");
            }
            Ok((a, b))
        };
        let (m, c) = s
            .split_once(':')
            .context("expected 'music:click', e.g. 1,2:4,5")?;
        Ok(Self {
            music: pair(m)?,
            click: pair(c)?,
        })
    }

    /// ffmpeg `pan` filter producing [music L, music R, click] (music kept stereo,
    /// click folded to mono: it is a mono signal on both sides anyway).
    fn pan_filter(&self) -> String {
        let (m1, m2) = (self.music.0 - 1, self.music.1 - 1);
        let (c1, c2) = (self.click.0 - 1, self.click.1 - 1);
        format!("pan=3c|c0=c{m1}|c1=c{m2}|c2=0.5*c{c1}+0.5*c{c2}")
    }
}

/// ffmpeg filters: files without click channels (plain stereo, then mono).
const FALLBACK_FILTERS: [&str; 2] = ["pan=3c|c0=c0|c1=c1|c2=0*c0", "pan=3c|c0=c0|c1=c0|c2=0*c0"];
/// Sample-rate conversion done once at load, so quality is preferred over speed.
const RESAMPLE: &str = "aresample=48000:filter_size=64:dither_method=triangular";

/// A decoded sequence at 48 kHz: stereo music (interleaved L/R) and mono click.
#[derive(Debug)]
pub struct Sequence {
    pub name: String,
    pub music: Box<[i16]>,
    pub click: Box<[i16]>,
    /// Beats found in the click track (see `nmp_core::tempo`), for the metronome sync.
    pub tempo: Option<TempoMap>,
    /// The click track was analysed (an option of the load: `tempo` is then `None`
    /// only when no usable click was found).
    pub tempo_analyzed: bool,
}

impl Sequence {
    /// Length in sample frames.
    pub fn len(&self) -> usize {
        self.click.len()
    }

    pub fn is_empty(&self) -> bool {
        self.click.is_empty()
    }

    pub fn duration_s(&self) -> f64 {
        self.len() as f64 / SAMPLE_RATE as f64
    }
}

/// True when an `ffmpeg` executable can be run.
pub fn ffmpeg_available(ffmpeg: &Path) -> bool {
    Command::new(ffmpeg)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Decodes a file with ffmpeg (blocking, seconds). Files without the click channels
/// (e.g. plain stereo) fall back to music only, with a silent click track.
/// `detect_tempo`: also analyse the click track (tempo, bar) for the metronome sync.
pub fn decode(
    ffmpeg: &Path,
    path: &Path,
    name: &str,
    map: ChannelMap,
    detect_tempo: bool,
) -> Result<Sequence> {
    let pcm = run_ffmpeg(ffmpeg, path, &map.pan_filter()).or_else(|e| {
        tracing::warn!(%name, "channel map {map:?} failed ({e:#}); loading as music only");
        decode_music_only(ffmpeg, path)
    })?;
    Ok(split(name, &pcm, detect_tempo))
}

/// Decodes a plain stereo (or mono) file as music with a silent click, e.g. a
/// recording played back into the band mix.
pub fn decode_music(ffmpeg: &Path, path: &Path, name: &str) -> Result<Sequence> {
    Ok(split(name, &decode_music_only(ffmpeg, path)?, false))
}

fn decode_music_only(ffmpeg: &Path, path: &Path) -> Result<Vec<u8>> {
    run_ffmpeg(ffmpeg, path, FALLBACK_FILTERS[0])
        .or_else(|_| run_ffmpeg(ffmpeg, path, FALLBACK_FILTERS[1]))
}

/// Splits ffmpeg's raw output (interleaved little-endian s16 [music L, music R,
/// click]) into a [`Sequence`] in one pass, analysing the click track when asked
/// (~10 ms for a song in release builds).
fn split(name: &str, raw: &[u8], detect_tempo: bool) -> Sequence {
    let frames = raw.as_chunks::<6>().0;
    let mut music = vec![0i16; frames.len() * 2];
    let mut click = vec![0i16; frames.len()];
    for ((f, m), c) in frames
        .iter()
        .zip(music.as_chunks_mut::<2>().0)
        .zip(click.iter_mut())
    {
        *m = [
            i16::from_le_bytes([f[0], f[1]]),
            i16::from_le_bytes([f[2], f[3]]),
        ];
        *c = i16::from_le_bytes([f[4], f[5]]);
    }
    let tempo = detect_tempo
        .then(|| tempo::analyze(&click, SAMPLE_RATE))
        .flatten();
    if let Some(t) = &tempo {
        tracing::info!(%name, bpm = t.bpm, beats_per_bar = t.beats_per_bar, "click track tempo detected");
    }
    Sequence {
        name: name.to_owned(),
        music: music.into(),
        click: click.into(),
        tempo,
        tempo_analyzed: detect_tempo,
    }
}

/// ffmpeg demuxer for an accepted extension. Forcing it means an uploaded file is
/// parsed only as what its name claims (no content sniffing into playlists etc.).
fn demuxer(path: &Path) -> Result<&'static str> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    Ok(match ext.as_str() {
        "ac3" => "ac3",
        "eac3" => "eac3",
        "wav" => "wav",
        "flac" => "flac",
        "mp3" => "mp3",
        "ogg" => "ogg",
        "m4a" => "mov",
        _ => bail!("unsupported file type"),
    })
}

/// Runs ffmpeg with `filter` (which must output 3 channels), returns its raw output:
/// interleaved little-endian s16 (converted once, by [`split`]).
pub(crate) fn run_ffmpeg(ffmpeg: &Path, path: &Path, filter: &str) -> Result<Vec<u8>> {
    let out = Command::new(ffmpeg)
        // Local files only (an uploaded playlist cannot make ffmpeg fetch URLs), and
        // the demuxer is chosen from the validated extension.
        .args([
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "file,pipe",
        ])
        .args(["-f", demuxer(path)?, "-i"])
        .arg(path)
        .args(["-af", &format!("{filter},{RESAMPLE}")])
        .args(["-ac", "3", "-f", "s16le", "-acodec", "pcm_s16le", "-"])
        .stdin(Stdio::null())
        .output()
        .context("cannot run ffmpeg")?;
    if !out.status.success() {
        bail!("ffmpeg: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    if out.stdout.len() < 6 {
        bail!("ffmpeg produced no audio");
    }
    Ok(out.stdout)
}

/// File name accepted in the library: no path, no hidden file, known extension.
pub fn validate_name(name: &str) -> Result<()> {
    let ext_ok = name.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
    });
    let chars_ok = name.chars().all(|c| {
        c.is_alphanumeric()
            || matches!(
                c,
                ' ' | '-' | '_' | '.' | '\'' | '(' | ')' | '&' | ',' | '!'
            )
    });
    if name.len() > MAX_NAME_LEN
        || name.starts_with('.')
        || name.contains("..")
        || !chars_ok
        || !ext_ok
    {
        bail!(
            "invalid sequence file name (allowed: letters, digits, spaces, - _ . ' ( ) & , ! and an extension among {})",
            EXTENSIONS.join(", ")
        );
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryEntry {
    pub name: String,
    pub size: u64,
}

/// The sequences folder.
#[derive(Debug, Clone)]
pub struct Library {
    dir: PathBuf,
}

impl Library {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn list(&self) -> Vec<LibraryEntry> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut v: Vec<_> = entries
            .flatten()
            .filter_map(|e| {
                let meta = e.metadata().ok().filter(|m| m.is_file())?;
                let name = e.file_name().into_string().ok()?;
                validate_name(&name).ok()?;
                Some(LibraryEntry {
                    name,
                    size: meta.len(),
                })
            })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    /// Path of an existing, valid library entry.
    pub fn path(&self, name: &str) -> Option<PathBuf> {
        validate_name(name).ok()?;
        let p = self.dir.join(name);
        p.is_file().then_some(p)
    }

    /// Path where a new upload named `name` is written.
    pub fn upload_path(&self, name: &str) -> Result<PathBuf> {
        validate_name(name)?;
        std::fs::create_dir_all(&self.dir)?;
        Ok(self.dir.join(name))
    }
}

/// Engine-side playback state. Lives on the audio thread: `render` never allocates.
#[derive(Debug)]
pub struct SequencePlayer {
    pub sequence: Option<std::sync::Arc<Sequence>>,
    pub pos: usize,
    pub playing: bool,
    pub music_gain: f32,
    pub music_muted: bool,
    pub click_gain: f32,
    pub click_muted: bool,
    pub music_peak: f32,
    pub click_peak: f32,
}

impl Default for SequencePlayer {
    fn default() -> Self {
        Self {
            sequence: None,
            pos: 0,
            playing: false,
            music_gain: 1.0,
            music_muted: false,
            click_gain: 1.0,
            click_muted: false,
            music_peak: 0.0,
            click_peak: 0.0,
        }
    }
}

const PEAK_DECAY: f32 = 0.994;

impl SequencePlayer {
    /// Writes this tick's music (interleaved stereo, `2 * click.len()` samples) and
    /// mono click, gains applied (zeros when stopped). Stops by itself at the end.
    pub fn render(&mut self, music: &mut [f32], click: &mut [f32]) {
        debug_assert_eq!(music.len(), 2 * click.len());
        music.fill(0.0);
        click.fill(0.0);
        let mut mp = 0.0f32;
        let mut cp = 0.0f32;
        if let (true, Some(seq)) = (self.playing, &self.sequence) {
            let mg = if self.music_muted {
                0.0
            } else {
                self.music_gain
            };
            let cg = if self.click_muted {
                0.0
            } else {
                self.click_gain
            };
            const SCALE: f32 = 1.0 / 32768.0;
            let end = (self.pos + click.len()).min(seq.len());
            let n = end.saturating_sub(self.pos);
            for i in 0..n {
                let j = self.pos + i;
                let l = seq.music[2 * j] as f32 * SCALE * mg;
                let r = seq.music[2 * j + 1] as f32 * SCALE * mg;
                let c = seq.click[j] as f32 * SCALE * cg;
                music[2 * i] = l;
                music[2 * i + 1] = r;
                click[i] = c;
                mp = mp.max(l.abs()).max(r.abs());
                cp = cp.max(c.abs());
            }
            self.pos = end;
            if self.pos >= seq.len() {
                self.playing = false;
                self.pos = 0;
            }
        }
        self.music_peak = (self.music_peak * PEAK_DECAY).max(mp);
        self.click_peak = (self.click_peak * PEAK_DECAY).max(cp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn channel_map_parses_and_builds_filter() {
        let m = ChannelMap::parse("1,2:4,5").unwrap();
        assert_eq!(m, ChannelMap::default());
        assert_eq!(m.pan_filter(), "pan=3c|c0=c0|c1=c1|c2=0.5*c3+0.5*c4");
        assert!(ChannelMap::parse("0,1:2,3").is_err());
        assert!(ChannelMap::parse("1,2").is_err());
    }

    #[test]
    fn names_cannot_escape_the_library() {
        assert!(validate_name("01 - JONATHAN ROY - KEEPING ME ALIVE.ac3").is_ok());
        assert!(validate_name("L'Epic (live).wav").is_ok());
        for bad in [
            "../x.ac3",
            "a/b.ac3",
            "a\\b.ac3",
            ".hidden.ac3",
            "song.exe",
            "noext",
            ".ac3",
        ] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn split_reads_music_and_click_from_raw_s16le() {
        // Two frames of [L, R, click]: (1, -2, 3) and (-32768, 32767, 0).
        let raw: Vec<u8> = [1i16, -2, 3, i16::MIN, i16::MAX, 0]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let s = split("t", &raw, false);
        assert_eq!(&*s.music, &[1, -2, i16::MIN, i16::MAX]);
        assert_eq!(&*s.click, &[3, 0]);
        assert!(!s.tempo_analyzed && s.tempo.is_none());
    }

    #[test]
    fn player_renders_with_gains_then_stops_at_end() {
        let seq = Arc::new(Sequence {
            name: "t".into(),
            music: [i16::MIN, 0].repeat(5).into(),
            click: vec![-16384; 5].into(),
            tempo: None,
            tempo_analyzed: false,
        });
        let mut p = SequencePlayer {
            sequence: Some(seq),
            playing: true,
            music_gain: 0.5,
            ..Default::default()
        };
        let (mut m, mut c) = ([0.0f32; 8], [0.0f32; 4]);
        p.render(&mut m, &mut c);
        assert_eq!(m, [-0.5, 0.0].repeat(4)[..], "left/right kept apart");
        assert_eq!(c, [-0.5; 4]);
        p.render(&mut m, &mut c);
        assert_eq!(
            m,
            [-0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            "one frame left"
        );
        assert!(!p.playing && p.pos == 0, "stopped and rewound");
        p.render(&mut m, &mut c);
        assert_eq!(m, [0.0; 8]);
    }
}
