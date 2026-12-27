//! Captured amps: real amplifiers learned by a small neural network, in `.nam` files (Neural
//! Amp Modeler), played in place of the built-in amp of a guitar or bass input.
//!
//! No latency: each output sample only depends on the input up to that sample, and the
//! network runs on the samples the device has just delivered, never waiting for more. They
//! are taken [`BLOCK`] at a time because that is many times cheaper than one by one. Some
//! files were recorded late, though, and play that delay with the amp: it is measured, and
//! refused from [`MAX_DELAY`] on.
//!
//! [`AmpFile`] is read and measured on the UI thread, which also builds every [`LoadedAmp`]
//! and frees the ones no longer used; the input callback only swaps them in.

use nam_rs::{Lstm, Model, ModelConfig, NamModel, WaveNet};
use nmp_core::effects::{InputChain, InputEffects, Source};
use std::time::{Duration, Instant};

/// Most samples computed at once: one audio packet, which then leaves as soon as possible
/// even with a large device buffer.
pub const BLOCK: usize = nmp_core::audio::FRAME_SIZE;
/// Largest file worth reading; usual ones are under 1 MB.
pub const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Share of one processor core above which a capture is refused: the sound would break up.
const MAX_LOAD: f32 = 0.5;
/// Longest that each step of the measure can take, for half a second of sound at most: the
/// window waits meanwhile, and a capture that needs more is far too heavy.
const PATIENCE: Duration = Duration::from_millis(500);
/// Longest delay accepted inside a capture, in seconds. Nearly all are under 0.3 ms.
const MAX_DELAY: f32 = 0.001;
/// The drive knob, from 0 to 1: how much softer or harder than captured the amp is played.
const DRIVE_DB: (f32, f32) = (-12.0, 12.0);
/// Fade of an amp that is replaced, ~5 ms.
const FADE: f32 = 1.0 / 256.0;

fn gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Gain in front of the amp for a drive knob at `amount`.
fn drive_gain(amount: f32) -> f32 {
    gain(DRIVE_DB.0 + (DRIVE_DB.1 - DRIVE_DB.0) * amount)
}

/// Why a capture cannot be played.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    why: String,
    /// It took too long to compute: perhaps only because the computer was busy just then.
    pub too_heavy: bool,
}

impl Refused {
    pub fn too_heavy(why: &str) -> Self {
        Self {
            why: format!("too heavy for this computer ({why})"),
            too_heavy: true,
        }
    }

    /// The same, about the file `name`.
    pub fn about(self, name: &str) -> Self {
        Self {
            why: format!("{name}: {}", self.why),
            ..self
        }
    }
}

impl From<String> for Refused {
    fn from(why: String) -> Self {
        Self {
            why,
            too_heavy: false,
        }
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

/// A capture, checked and measured.
#[derive(Debug)]
pub struct AmpFile {
    model: NamModel,
    /// Rate it was captured at: the only one it sounds right at.
    pub rate: u32,
    /// Whether the speaker was captured too; `None`: the file does not say.
    pub has_cabinet: Option<bool>,
    /// Share of one processor core it takes, 0..=1.
    pub load: f32,
    /// What makes it as loud as the built-in amp, with the drive knob at 0, 1/2 and 1.
    trim: [f32; 3],
    /// What comes out of it in silence: a constant, which must not thump when it comes in.
    rest: f32,
}

impl AmpFile {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        let model = NamModel::from_slice(bytes).map_err(|e| format!("not usable ({e})"))?;
        // Too heavy: once more, in case something else kept the computer busy.
        match Self::measure(&model) {
            Err(e) if e.too_heavy => Self::measure(&model),
            measured => measured,
        }
    }

    fn measure(model: &NamModel) -> Result<Self, Refused> {
        // `Model::from_nam` cannot be stopped, and could take minutes.
        if !starts_quickly(model) {
            return Err(Refused::too_heavy("it takes too long to start"));
        }
        let mut amp = Model::from_nam(model).map_err(|e| format!("not usable ({e})"))?;
        let rate = model.expected_sample_rate().round() as u32;
        if !(8_000..=384_000).contains(&rate) {
            return Err(format!("made for an unusual rate, {rate} Hz").into());
        }
        let has_cabinet = model.includes_cab();
        let speaker = has_cabinet != Some(true);
        let mut rest = [0.0];
        amp.process_buffer(&mut rest);
        let [rest] = rest;
        let too_heavy =
            |load: &str| Err(Refused::too_heavy(&format!("{load} % of a processor core")));
        let Some(late) = delay(&mut amp, rest) else {
            return too_heavy("over 100");
        };
        let late = late as f32 / rate as f32;
        if late > MAX_DELAY {
            let ms = late * 1000.0;
            return Err(format!("recorded {ms:.1} ms late, which would delay your sound").into());
        }
        let input = chord(rate);
        let wanted = loudness(built_in(&input, rate));
        let mut load = f32::INFINITY;
        let mut trim = [1.0; 3];
        for (trim, amount) in trim.iter_mut().zip([0.0, 0.5, 1.0]) {
            amp.reset();
            let mut sound: Vec<f32> = input.iter().map(|x| x * drive_gain(amount)).collect();
            let Some(time) = play_through(&mut amp, &mut sound) else {
                return too_heavy("over 100");
            };
            let seconds = input.len() as f32 / rate as f32;
            // The best of the three: the others were disturbed by something else.
            load = load.min(time.as_secs_f32() / seconds);
            sound.iter_mut().for_each(|y| *y -= rest);
            if speaker {
                sound = through_speaker(&sound, rate);
            }
            let level = loudness(sound);
            if !level.is_finite() || level < 1e-5 {
                return Err("no sound comes out of it".to_owned().into());
            }
            *trim = (wanted / level).min(gain(40.0));
        }
        if load > MAX_LOAD {
            return too_heavy(&format!("{:.0}", load * 100.0));
        }
        Ok(Self {
            model: model.clone(),
            rate,
            has_cabinet,
            load,
            trim,
            rest,
        })
    }

    /// Ready to play. Allocates and computes: never in an audio callback.
    pub fn build(&self) -> Option<Box<LoadedAmp>> {
        // Already built once in `from_bytes`.
        let model = Model::from_nam(&self.model).ok()?;
        Some(Box::new(LoadedAmp {
            model,
            rate: self.rate,
            trim: self.trim,
            rest: self.rest,
        }))
    }
}

/// Whether the silence that settles a new model takes less than [`PATIENCE`] to compute. A
/// file can ask for 20 s of it, of a network of any size.
fn starts_quickly(model: &NamModel) -> bool {
    let mut parts = Vec::new();
    parts_of(model, &mut parts);
    // In a chain of models, each one also waits for those before it to settle.
    let samples = |amp: &Model| amp.prewarm_samples() + amp.receptive_field();
    let all: usize = parts.iter().map(samples).sum();
    let start = Instant::now();
    parts.iter_mut().all(|amp| {
        let mut left = all;
        while left > 0 && start.elapsed() < PATIENCE {
            let block = left.min(BLOCK);
            amp.process_buffer(&mut [0.0; BLOCK][..block]);
            left -= block;
        }
        left == 0
    })
}

/// The networks a model is made of, not settled. Those that cannot be built are left out:
/// `Model::from_nam` then says why.
fn parts_of(model: &NamModel, parts: &mut Vec<Model>) {
    match &model.config {
        ModelConfig::WaveNet(_) => {
            parts.extend(WaveNet::new(model).map(|m| Model::WaveNet(Box::new(m))));
        }
        ModelConfig::Lstm(_) => parts.extend(Lstm::new(model).map(Model::Lstm)),
        ModelConfig::Slimmable(all) => all.submodels.iter().for_each(|m| parts_of(&m.model, parts)),
        ModelConfig::Sequential(all) => all.models.iter().for_each(|m| parts_of(m, parts)),
        // A plain response has nothing to settle.
        _ => {}
    }
}

/// Plays `sound` through the amp. How long it took; `None`: given up, too long.
fn play_through(amp: &mut Model, sound: &mut [f32]) -> Option<Duration> {
    let start = Instant::now();
    for block in sound.chunks_mut(BLOCK) {
        amp.process_buffer(block);
        if start.elapsed() > PATIENCE {
            return None;
        }
    }
    Some(start.elapsed())
}

/// Samples between a click and the start of its sound; `None`: it takes too long to tell.
fn delay(amp: &mut Model, rest: f32) -> Option<usize> {
    let mut sound = vec![0.0; 4 * 1024];
    sound[0] = 0.01;
    amp.reset();
    play_through(amp, &mut sound)?;
    let size = |y: &f32| (y - rest).abs();
    let peak = sound.iter().map(size).fold(0.0, f32::max);
    let first = sound.iter().position(|y| size(y) > 0.1 * peak);
    Some(first.unwrap_or(0))
}

/// Half a second of a guitar chord, about as strong as an interface gives it.
fn chord(rate: u32) -> Vec<f32> {
    let note = |hz: f32, t: f32| -> f32 {
        let partial = |k: usize| (std::f32::consts::TAU * hz * k as f32 * t).sin() / k as f32;
        (1..8).map(partial).sum()
    };
    (0..rate / 2)
        .map(|i| i as f32 / rate as f32)
        .map(|t| 0.06 * (-2.0 * t).exp() * (note(110.0, t) + note(164.8, t)))
        .collect()
}

fn through(effects: InputEffects, sound: &[f32], rate: u32) -> Vec<f32> {
    let mut chain = InputChain::new(rate);
    chain.set(&effects.to_params());
    sound.iter().map(|&x| chain.process(x, 1.0).0).collect()
}

fn speaker() -> InputEffects {
    let mut effects = InputEffects {
        source: Source::Guitar,
        ..InputEffects::default()
    };
    effects.cabinet.on = true;
    effects
}

/// An amp without a speaker is mostly treble that will not be heard.
fn through_speaker(sound: &[f32], rate: u32) -> Vec<f32> {
    through(speaker(), sound, rate)
}

fn built_in(sound: &[f32], rate: u32) -> Vec<f32> {
    let mut effects = speaker();
    effects.drive.on = true;
    through(effects, sound, rate)
}

fn loudness(sound: Vec<f32>) -> f32 {
    let mean = sound.iter().sum::<f32>() / sound.len() as f32;
    let power: f32 = sound.iter().map(|x| (x - mean) * (x - mean)).sum();
    (power / sound.len() as f32).sqrt()
}

/// One playing instance of a capture: each input, and each side of a stereo one, has its own.
pub struct LoadedAmp {
    model: Model,
    rate: u32,
    trim: [f32; 3],
    rest: f32,
}

impl std::fmt::Debug for LoadedAmp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedAmp")
            .field("rate", &self.rate)
            .finish_non_exhaustive()
    }
}

impl LoadedAmp {
    /// Level that keeps the loudness steady when the drive knob turns.
    fn trim(&self, amount: f32) -> f32 {
        let [low, mid, high] = self.trim;
        let at = amount.clamp(0.0, 1.0) * 2.0;
        let (from, to, part) = if at < 1.0 {
            (low, mid, at)
        } else {
            (mid, high, at - 1.0)
        };
        from * (to / from).powf(part)
    }
}

/// The captured amp of one input, owned by the input callback. Never allocates, frees nor
/// blocks.
#[derive(Debug)]
pub struct AmpPlayer {
    amp: Option<Box<LoadedAmp>>,
    rate: u32,
    /// Version of the capture in `AudioControls` that `amp` is.
    pub version: u32,
    /// Another one is waiting: fades out.
    leaving: bool,
    fade: f32,
    /// What it is fed comes in progressively too: a note already sounding would hit it.
    entry: f32,
    /// Heard in the previous block: its memory is what was just played.
    running: bool,
    /// Gains before and after the amp, at the end of the previous block.
    gains: [f32; 2],
    /// The current block, before and after the amp; the latter only when `ready`.
    pub fed: [f32; BLOCK],
    sound: [f32; BLOCK],
    ready: bool,
}

impl AmpPlayer {
    pub fn new(rate: u32, amp: Option<Box<LoadedAmp>>, version: u32) -> Self {
        Self {
            amp,
            rate,
            version,
            leaving: false,
            fade: 1.0,
            entry: 0.0,
            running: false,
            gains: [0.0; 2],
            fed: [0.0; BLOCK],
            sound: [0.0; BLOCK],
            ready: false,
        }
    }

    /// Another capture is waiting. `true`: this one is silent, [`Self::swap`] can be called.
    pub fn leave(&mut self) -> bool {
        self.leaving = self.running && self.fade > 0.0;
        !self.leaving
    }

    /// Takes the next capture and leaves the old one in its place, to be freed elsewhere.
    pub fn swap(&mut self, next: &mut Option<Box<LoadedAmp>>, version: u32) {
        std::mem::swap(&mut self.amp, next);
        self.version = version;
        // Comes in with a fade, over the one it replaces or the built-in amp.
        self.fade = if self.running { 0.0 } else { 1.0 };
        self.running = false;
    }

    /// To call before each block: whether it must be given one (`fed`, then [`Self::play`]).
    /// `on`: the amp of this input is switched on.
    pub fn prepare(&mut self, on: bool) -> bool {
        let usable = self.amp.as_ref().is_some_and(|a| a.rate == self.rate);
        self.ready = on && usable;
        self.running &= self.ready;
        self.ready
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    /// Plays the first `len` samples of `fed`. `drive`: the knob, 0..=1.
    pub fn play(&mut self, len: usize, drive: f32) {
        let Some(amp) = &mut self.amp else {
            return;
        };
        let wanted = [drive_gain(drive), amp.trim(drive)];
        if !self.running {
            // What it remembers is old.
            amp.model.reset();
            self.gains = wanted;
            self.entry = 0.0;
            self.running = true;
        }
        let len = len.min(BLOCK);
        let step: [f32; 2] = std::array::from_fn(|i| (wanted[i] - self.gains[i]) / len as f32);
        let sound = &mut self.sound[..len];
        for (y, x) in sound.iter_mut().zip(&self.fed) {
            self.gains[0] += step[0];
            self.entry = (self.entry + FADE).min(1.0);
            *y = self.entry * self.gains[0] * x;
        }
        amp.model.process_buffer(sound);
        if sound.iter().any(|y| !y.is_finite()) {
            sound.fill(amp.rest);
            amp.model.reset();
        }
        let fade = if self.leaving { -FADE } else { FADE };
        for y in sound {
            self.gains[1] += step[1];
            self.fade = (self.fade + fade).clamp(0.0, 1.0);
            *y = (*y - amp.rest) * self.fade * self.gains[1];
        }
        self.gains = wanted;
    }

    /// Sample `at` of the block, after the amp; `None`: the built-in amp is to be used.
    #[inline]
    pub fn sound(&self, at: usize) -> Option<f32> {
        self.ready.then(|| self.sound[at])
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    /// Counts what a thread asks of the allocator, to check the real-time code.
    struct Counting;

    thread_local! {
        static WORK: Cell<usize> = const { Cell::new(0) };
    }

    fn count() {
        let _ = WORK.try_with(|w| w.set(w.get() + 1));
    }

    // SAFETY: everything is handed to the system's allocator as it is.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            count();
            System.alloc(layout)
        }
        unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
            count();
            System.dealloc(p, layout)
        }
        unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            count();
            System.realloc(p, layout, size)
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    /// Allocations and frees made by `f` on this thread.
    pub fn memory_work(f: impl FnOnce()) -> usize {
        let before = WORK.with(Cell::get);
        f();
        WORK.with(Cell::get) - before
    }

    /// The network of most captures ("standard" WaveNet), at `rate`, with made-up weights:
    /// its cost is the real one, its sound is nobody's.
    pub fn standard_file_at(rate: u32) -> String {
        let mut seed = 1u32;
        let mut weights: Vec<f32> = (0..13_801)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1 << 24) as f32 * 0.5 - 0.25
            })
            .collect();
        weights.push(0.5);
        let layers = |input, head, channels, bias| {
            serde_json::json!({
                "input_size": input, "condition_size": 1, "head_size": head,
                "channels": channels, "kernel_size": 3, "activation": "Tanh",
                "dilations": [1, 2, 4, 8, 16, 32, 64, 128, 256, 512],
                "gated": false, "head_bias": bias,
            })
        };
        serde_json::json!({
            "version": "0.5.4", "architecture": "WaveNet", "sample_rate": rate,
            "metadata": { "gear_type": "amp" },
            "config": {
                "layers": [layers(1, 8, 16, false), layers(16, 1, 8, true)],
                "head": null, "head_scale": 0.5,
            },
            "weights": weights,
        })
        .to_string()
    }

    pub fn standard_file() -> String {
        standard_file_at(48_000)
    }

    pub fn standard() -> AmpFile {
        AmpFile::from_bytes(standard_file().as_bytes()).unwrap()
    }

    /// An "amp" and its speaker that change nothing but the level.
    fn plain_file(rate: u32) -> String {
        serde_json::json!({
            "version": "0.5.4", "architecture": "Linear", "sample_rate": rate,
            "metadata": { "gear_type": "amp_cab" },
            "config": { "receptive_field": 1, "bias": false },
            "weights": [0.5],
        })
        .to_string()
    }

    pub fn plain(rate: u32) -> AmpFile {
        AmpFile::from_bytes(plain_file(rate).as_bytes()).unwrap()
    }

    /// Speaker included.
    pub fn rig_file() -> String {
        plain_file(48_000)
    }

    #[test]
    fn a_usual_capture_is_light_enough() {
        let amp = standard();
        println!("load: {:.1} % of a core", 100.0 * amp.load);
        assert!(amp.load < MAX_LOAD);
        assert_eq!((amp.rate, amp.has_cabinet), (48_000, Some(false)));
        assert_eq!(plain(44_100).has_cabinet, Some(true));
    }

    #[test]
    fn a_capture_recorded_late_is_refused() {
        // One weight per sample of the past, the latest first.
        let late = |samples: usize| {
            let mut weights = vec![0.0; 1000];
            weights[samples] = 0.5;
            let file = serde_json::json!({
                "version": "0.5.4", "architecture": "Linear", "sample_rate": 48_000,
                "config": { "receptive_field": 1000, "bias": false },
                "weights": weights,
            });
            let read = AmpFile::from_bytes(file.to_string().as_bytes());
            read.map(|_| ()).map_err(|e| e.to_string())
        };
        assert_eq!(late(0), Ok(()));
        assert_eq!(late(40), Ok(()));
        assert!(late(80).unwrap_err().contains("1.7 ms late"));
        assert!(late(900).unwrap_err().contains("18.8 ms late"));
    }

    #[test]
    fn the_drive_knob_keeps_the_loudness() {
        let input = chord(48_000);
        let wanted = loudness(built_in(&input, 48_000));
        for (file, speaker) in [(standard(), true), (plain(48_000), false)] {
            for drive in [0.0, 0.25, 0.5, 0.8, 1.0] {
                let mut player = AmpPlayer::new(48_000, file.build(), 0);
                let mut sound = Vec::new();
                for block in input.chunks(BLOCK) {
                    assert!(player.prepare(true));
                    player.fed[..block.len()].copy_from_slice(block);
                    player.play(block.len(), drive);
                    sound.extend((0..block.len()).map(|i| player.sound(i).unwrap()));
                }
                if speaker {
                    sound = through_speaker(&sound, 48_000);
                }
                let db = 20.0 * (loudness(sound) / wanted).log10();
                assert!(db.abs() < 1.5, "drive {drive}: {db:.1} dB");
            }
        }
    }

    /// Several times more than a processor core can do.
    pub fn heavy_file() -> String {
        let mut weights = vec![0.0; 1_500_000];
        weights[0] = 0.5;
        serde_json::json!({
            "version": "0.5.4", "architecture": "Linear", "sample_rate": 48_000,
            "config": { "receptive_field": weights.len(), "bias": false },
            "weights": weights,
        })
        .to_string()
    }

    #[test]
    fn a_capture_far_too_heavy_is_refused_quickly() {
        let file = heavy_file();
        let start = Instant::now();
        let e = AmpFile::from_bytes(file.as_bytes()).unwrap_err();
        println!("{e}, in {:?}", start.elapsed());
        assert!(e.too_heavy, "{e}");
        assert!(start.elapsed() < 6 * PATIENCE);
    }

    /// A small file, but 22 s of silence to compute before its first sound.
    #[test]
    fn a_capture_far_too_long_to_start_is_refused_quickly() {
        let mut file: serde_json::Value = serde_json::from_str(&standard_file()).unwrap();
        for layer in file["config"]["layers"].as_array_mut().unwrap() {
            let dilations = layer["dilations"].as_array_mut().unwrap();
            *dilations.last_mut().unwrap() = 250_000.into();
        }
        let bytes = file.to_string();
        let model = NamModel::from_slice(bytes.as_bytes()).unwrap();
        let samples = WaveNet::new(&model).unwrap().prewarm_samples();
        assert!(samples > 500_000, "{samples}");
        let start = Instant::now();
        let e = AmpFile::from_bytes(bytes.as_bytes()).unwrap_err();
        println!("{e}, in {:?}", start.elapsed());
        assert!(e.too_heavy && e.to_string().contains("to start"), "{e}");
        assert!(start.elapsed() < 6 * PATIENCE);
        // A usual one, alone or in a chain, is not.
        let usual: serde_json::Value = serde_json::from_str(&standard_file()).unwrap();
        let chain = serde_json::json!({
            "version": "0.7.0", "architecture": "Sequential", "sample_rate": 48_000,
            "config": { "models": [usual, usual] }, "weights": [],
        });
        for file in [usual, chain] {
            let model = NamModel::from_slice(file.to_string().as_bytes()).unwrap();
            assert!(starts_quickly(&model));
        }
    }

    #[test]
    fn unusable_files_are_refused() {
        let silent = standard_file().replace("\"weights\":[", "\"weights\":[0.0,");
        let mut heavy: serde_json::Value = serde_json::from_str(&standard_file()).unwrap();
        heavy["config"]["layers"][0]["channels"] = 1_000_000_000.into();
        for bad in [
            "",
            "not a capture",
            "{}",
            "[1, 2]",
            &silent,
            &heavy.to_string(),
            &standard_file().replace("48000", "1"),
            &standard_file().replace("WaveNet", "Unknown"),
        ] {
            let e = AmpFile::from_bytes(bad.as_bytes()).unwrap_err().to_string();
            assert!(e.len() < 300, "{e}");
        }
        let mute = serde_json::json!({
            "version": "0.5.4", "architecture": "Linear", "sample_rate": 48_000,
            "config": { "receptive_field": 1, "bias": false }, "weights": [0.0],
        });
        let e = AmpFile::from_bytes(mute.to_string().as_bytes()).unwrap_err();
        assert!(e.to_string().contains("no sound"), "{e}");
    }
}
