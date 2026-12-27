//! Effects of one input (voice, guitars, bass) before its reverb: noise gate, low
//! cut, octaver, auto-wah, compressor, gain, drive, cabinet, 3-band EQ, chorus, delay, in
//! this order. The UI only switches on those of the instrument.
//!
//! **None of them delays the sound**: every output sample is computed from the current
//! input sample and past ones (recursive filters, no lookahead, no block processing). The
//! delay returns its echoes apart, to be added to the sound, like the tail of
//! [`crate::reverb`].
//!
//! Real-time safe: the memory is allocated in `new`, filters are only recomputed when a
//! setting changes, and with everything off the sound comes out bit-exact.

use serde::{Deserialize, Serialize};

/// Longest echo, in ms: a beat at 40 BPM.
pub const MAX_DELAY_MS: f32 = 1500.0;
pub const MIN_DELAY_MS: f32 = 20.0;
/// Most of an echo that is repeated: more would hardly ever die away.
pub const MAX_REPEAT: f32 = 0.85;
/// Range of the EQ bands and of the compressor's level, in dB.
pub const MAX_EQ_DB: f32 = 12.0;
pub const LOW_CUT_HZ: (f32, f32) = (40.0, 240.0);
pub const GATE_DB: (f32, f32) = (-80.0, -20.0);
pub const MAX_BOOST_DB: f32 = 24.0;
pub const CHORUS_HZ: (f32, f32) = (0.1, 4.0);

/// What the input is: the same effect is not tuned alike for each.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    Voice,
    /// Electric.
    Guitar,
    Bass,
    Acoustic,
}

impl Source {
    fn to_param(self) -> f32 {
        match self {
            Self::Voice => 0.0,
            Self::Guitar => 1.0,
            Self::Bass => 2.0,
            Self::Acoustic => 3.0,
        }
    }

    fn from_param(x: f32) -> Self {
        if x > 2.5 {
            Self::Acoustic
        } else if x > 1.5 {
            Self::Bass
        } else if x > 0.5 {
            Self::Guitar
        } else {
            Self::Voice
        }
    }

    /// Low shelf, middle and high shelf of the EQ (Hz).
    fn eq_hz(self) -> [f32; 3] {
        match self {
            // Chest and boom, body and nose, air.
            Self::Voice => [200.0, 1_200.0, 6_000.0],
            // Under what a guitar speaker lets through.
            Self::Guitar => [160.0, 750.0, 2_800.0],
            // Weight, growl, strings and pick.
            Self::Bass => [90.0, 500.0, 2_200.0],
            // Boom of the body, box, shine of the strings.
            Self::Acoustic => [150.0, 700.0, 5_000.0],
        }
    }
}

/// Silence between the notes: a driven guitar brings up the noise of its pickups.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gate {
    pub on: bool,
    /// Level of the input under which it closes.
    pub threshold_db: f32,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            on: false,
            threshold_db: -60.0,
        }
    }
}

/// The note one octave below, added to the one that is played. Single notes only.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Octave {
    pub on: bool,
    /// Loudness of the octave below, 0..=1.
    pub sub: f32,
    /// Loudness of the bass itself, 0..=1.
    pub dry: f32,
}

impl Default for Octave {
    fn default() -> Self {
        Self {
            on: false,
            sub: 0.5,
            dry: 1.0,
        }
    }
}

/// Filter that opens with each note: the harder it is played, the brighter.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wah {
    pub on: bool,
    /// How easily it opens, 0..=1.
    pub sense: f32,
    /// How much the filter sings, 0..=1.
    pub peak: f32,
}

impl Default for Wah {
    fn default() -> Self {
        Self {
            on: false,
            sense: 0.5,
            peak: 0.5,
        }
    }
}

/// Clean gain in front of the amplifier, with a compressor for clean sounds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Boost {
    pub on: bool,
    pub db: f32,
    /// 0 (none) ..= 1.
    pub compress: f32,
}

impl Default for Boost {
    fn default() -> Self {
        Self {
            on: false,
            db: 6.0,
            compress: 0.0,
        }
    }
}

/// Voicing of the amplifier.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AmpChannel {
    Clean,
    /// British rock amplifier, pushed.
    #[default]
    Crunch,
    Lead,
}

impl AmpChannel {
    pub const ALL: [Self; 3] = [Self::Clean, Self::Crunch, Self::Lead];

    fn to_param(self) -> f32 {
        match self {
            Self::Clean => 0.0,
            Self::Crunch => 1.0,
            Self::Lead => 2.0,
        }
    }

    fn from_param(x: f32) -> Self {
        if x < 0.5 {
            Self::Clean
        } else if x < 1.5 {
            Self::Crunch
        } else {
            Self::Lead
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Drive {
    pub on: bool,
    /// Of a guitar; a bass has a single one, which leaves its lows clean.
    pub channel: AmpChannel,
    /// Gain of the channel, 0..=1.
    pub amount: f32,
    /// 0 (dark) ..= 1 (bright).
    pub tone: f32,
    pub level_db: f32,
}

impl Default for Drive {
    fn default() -> Self {
        Self {
            on: false,
            channel: AmpChannel::default(),
            amount: 0.5,
            tone: 0.5,
            level_db: 0.0,
        }
    }
}

/// Guitar or bass speaker: without it, a drive sounds thin and buzzing.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cabinet {
    pub on: bool,
    /// 0 (dark) ..= 1 (bright).
    pub bright: f32,
}

impl Default for Cabinet {
    fn default() -> Self {
        Self {
            on: false,
            bright: 0.5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chorus {
    pub on: bool,
    pub rate_hz: f32,
    pub depth: f32,
}

impl Default for Chorus {
    fn default() -> Self {
        Self {
            on: false,
            rate_hz: 0.8,
            depth: 0.4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LowCut {
    pub on: bool,
    pub hz: f32,
}

impl Default for LowCut {
    fn default() -> Self {
        Self {
            on: false,
            hz: 100.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Compressor {
    pub on: bool,
    /// 0..=1: lower threshold and higher ratio together.
    pub amount: f32,
    pub level_db: f32,
}

impl Default for Compressor {
    fn default() -> Self {
        Self {
            on: false,
            amount: 0.4,
            level_db: 0.0,
        }
    }
}

/// Ready-made sounds, to start from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadyMade {
    Clean,
    /// Round and dark, close to the sound of the guitar itself.
    Jazz,
    /// Echoes on the band's tempo and much reverb behind an amp hardly pushed: U2, Coldplay.
    Ambient,
    /// Snappy and thin, for sixteenth notes on the top strings.
    Funk,
    /// An old valve amp at the edge: clean under a light touch, it sings when played hard.
    Blues,
    Crunch,
    /// British amp turned up, forward and open, every string of a chord heard: AC/DC and the
    /// like. Less gain than one thinks.
    HardRock,
    /// Tight and bright power chords, dry: "American Idiot" and the like.
    PunkRock,
    /// Much gain, but tight: heavy palm mutes, dry.
    Metal,
    Lead,
    BassClean,
    /// Round and warm, hardly any treble: flat strings, as on the records of the Beatles.
    BassSixties,
    /// Snappy, scooped: slap, or tight fingers.
    BassFunk,
    BassRock,
    /// Played with a pick, bright and growling, under such power chords.
    BassPunk,
    /// Growling and heavy: distorted above, its lows whole, under a wall of guitars.
    BassMetal,
    /// Chords strummed in a band: even, bright, its lows left to the bass.
    Strumming,
    /// Picked with the fingers: full and close, each note heard.
    Fingerpicking,
    /// Slow songs, a guitar hardly accompanied: wide, with much reverb.
    Ballad,
    /// The voice itself, cleaned: to talk, or to sing without thinking about it.
    VoiceNatural,
    /// Even and clear, over the guitars.
    VoicePop,
    /// Soft and wide: reverb, and an echo on the beat behind it.
    VoiceBallad,
    /// One short echo, nearly dry: rock'n'roll of the fifties.
    VoiceSlap,
}

impl ReadyMade {
    /// Those of an instrument.
    pub fn of(source: Source) -> &'static [Self] {
        match source {
            Source::Voice => &[
                Self::VoiceNatural,
                Self::VoicePop,
                Self::VoiceBallad,
                Self::VoiceSlap,
            ],
            Source::Acoustic => &[Self::Strumming, Self::Fingerpicking, Self::Ballad],
            Source::Guitar => &[
                Self::Clean,
                Self::Jazz,
                Self::Ambient,
                Self::Funk,
                Self::Blues,
                Self::Crunch,
                Self::HardRock,
                Self::PunkRock,
                Self::Metal,
                Self::Lead,
            ],
            Source::Bass => &[
                Self::BassClean,
                Self::BassSixties,
                Self::BassFunk,
                Self::BassRock,
                Self::BassPunk,
                Self::BassMetal,
            ],
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Clean | Self::BassClean => "Clean",
            Self::Funk | Self::BassFunk => "Funk",
            Self::Jazz => "Jazz",
            Self::Ambient => "Ambient",
            Self::Blues => "Blues",
            Self::Crunch => "Crunch",
            Self::HardRock => "Hard rock",
            Self::PunkRock | Self::BassPunk => "Punk rock",
            Self::Metal | Self::BassMetal => "Metal",
            Self::Lead => "Lead",
            Self::BassSixties => "Sixties",
            Self::BassRock => "Rock",
            Self::Strumming => "Strumming",
            Self::Fingerpicking => "Fingerpicking",
            Self::Ballad | Self::VoiceBallad => "Ballad",
            Self::VoiceNatural => "Natural",
            Self::VoicePop => "Pop / Rock",
            Self::VoiceSlap => "Slap echo",
        }
    }

    /// Its effects, and the level of its reverb (0: off).
    pub fn settings(self) -> (InputEffects, f32) {
        match self {
            Self::BassClean
            | Self::BassSixties
            | Self::BassFunk
            | Self::BassRock
            | Self::BassPunk
            | Self::BassMetal => (self.bass(), 0.0),
            Self::Strumming | Self::Fingerpicking | Self::Ballad => self.acoustic(),
            Self::VoiceNatural | Self::VoicePop | Self::VoiceBallad | Self::VoiceSlap => {
                self.voice()
            }
            _ => self.guitar(),
        }
    }

    fn bass(self) -> InputEffects {
        let mut e = InputEffects::default();
        e.compressor.on = true;
        e.cabinet.on = true;
        // The drive brings up the noise of the pickups with the notes, by 20 dB and more.
        e.drive.on = matches!(self, Self::BassRock | Self::BassPunk | Self::BassMetal);
        e.gate.on = e.drive.on || self == Self::BassFunk;
        e.gate.threshold_db = -55.0;
        match self {
            Self::BassSixties => {
                e.compressor.amount = 0.6;
                // Without treble, it sounds softer than it measures.
                e.compressor.level_db = 4.5;
                // No amp: even at its lowest, it brings the strings of soft notes forward.
                e.cabinet.bright = 0.0;
                e.eq = Eq {
                    on: true,
                    low_db: 1.0,
                    mid_db: 6.0,
                    high_db: -12.0,
                };
            }
            Self::BassFunk => {
                e.compressor.amount = 0.55;
                e.compressor.level_db = 1.0;
                e.cabinet.bright = 0.9;
                e.eq = Eq {
                    on: true,
                    low_db: 2.0,
                    mid_db: -4.0,
                    high_db: 7.0,
                };
            }
            Self::BassRock => {
                e.compressor.amount = 0.45;
                e.drive.amount = 0.3;
            }
            Self::BassPunk => {
                // Both bring up the hiss while a note dies away: no more than needed.
                e.compressor.amount = 0.35;
                e.drive.amount = 0.35;
                e.drive.tone = 0.55;
                // About as loud as the others.
                e.drive.level_db = -1.0;
                e.cabinet.bright = 0.6;
                e.eq = Eq {
                    on: true,
                    low_db: 2.0,
                    mid_db: 1.0,
                    high_db: 1.0,
                };
            }
            Self::BassMetal => {
                e.compressor.amount = 0.35;
                e.drive.amount = 0.5;
                e.drive.level_db = -2.0;
                e.eq = Eq {
                    on: true,
                    // Not more: it would hold back the lowest notes.
                    low_db: 2.0,
                    mid_db: 0.0,
                    high_db: 0.0,
                };
            }
            _ => e.compressor.level_db = 2.0,
        }
        e
    }

    /// Little compression and few highs: the first brings up what else the microphone hears
    /// (speakers: it howls), the second the "s".
    fn voice(self) -> (InputEffects, f32) {
        let mut e = InputEffects::default();
        e.low_cut.on = true;
        e.low_cut.hz = 80.0;
        e.compressor.on = true;
        e.eq.on = true;
        let (amount, level_db, eq, reverb) = match self {
            Self::VoiceNatural => (0.25, 0.0, [0.0, 0.0, 1.0], 0.08),
            Self::VoicePop => (0.45, -1.0, [-2.0, 1.5, 2.0], 0.15),
            Self::VoiceBallad => (0.35, 0.7, [1.0, -1.0, 1.5], 0.25),
            _ => (0.4, -0.6, [-1.0, 1.0, 0.0], 0.08),
        };
        (e.compressor.amount, e.compressor.level_db) = (amount, level_db);
        [e.eq.low_db, e.eq.mid_db, e.eq.high_db] = eq;
        match self {
            Self::VoiceBallad => {
                e.delay = Delay {
                    on: true,
                    // The same at 120 beats per minute, until the band's tempo is known.
                    time_ms: 500.0,
                    sync: DelaySync::Quarter,
                    repeat: 0.25,
                    mix: 0.12,
                };
            }
            Self::VoiceSlap => {
                e.delay = Delay {
                    on: true,
                    time_ms: 110.0,
                    sync: DelaySync::Free,
                    repeat: 0.0,
                    mix: 0.35,
                };
            }
            _ => {}
        }
        (e, reverb)
    }

    /// The boom of the body is turned down by the EQ, not by the low cut: that one would hold
    /// back the body of the lowest notes.
    fn acoustic(self) -> (InputEffects, f32) {
        let mut e = InputEffects::default();
        e.compressor.on = true;
        e.eq.on = true;
        // Fewer mids: the nasal side of a pickup under the saddle.
        let (amount, level_db, eq, reverb) = match self {
            Self::Strumming => (0.5, 1.5, [-4.0, -3.0, 3.0], 0.12),
            Self::Fingerpicking => (0.35, 0.5, [-1.0, -3.0, 2.0], 0.2),
            _ => (0.4, 0.0, [-2.0, -2.0, 1.0], 0.45),
        };
        (e.compressor.amount, e.compressor.level_db) = (amount, level_db);
        [e.eq.low_db, e.eq.mid_db, e.eq.high_db] = eq;
        if self == Self::Ballad {
            e.chorus.on = true;
            e.chorus.depth = 0.25;
        }
        (e, reverb)
    }

    fn guitar(self) -> (InputEffects, f32) {
        let mut e = InputEffects::default();
        e.drive.on = true;
        e.cabinet.on = true;
        e.gate.on = !matches!(self, Self::Clean | Self::Jazz | Self::Ambient | Self::Funk);
        let (channel, amount, tone) = match self {
            Self::Clean => (AmpChannel::Clean, 0.4, 0.55),
            Self::Jazz => (AmpChannel::Clean, 0.2, 0.2),
            Self::Ambient => (AmpChannel::Clean, 0.7, 0.6),
            Self::Blues => (AmpChannel::Crunch, 0.28, 0.4),
            Self::Crunch => (AmpChannel::Crunch, 0.3, 0.5),
            Self::HardRock => (AmpChannel::Crunch, 0.45, 0.58),
            Self::PunkRock => (AmpChannel::Crunch, 0.55, 0.6),
            Self::Funk => (AmpChannel::Clean, 0.25, 0.7),
            Self::Metal => (AmpChannel::Lead, 0.5, 0.6),
            _ => (AmpChannel::Lead, 0.5, 0.5),
        };
        // About as loud as each other.
        e.drive.level_db = match self {
            Self::Clean => 3.0,
            Self::Funk => 8.0,
            Self::Jazz => 7.0,
            Self::Ambient => -3.0,
            Self::Blues => 3.0,
            Self::Crunch => 5.0,
            Self::HardRock => 0.5,
            Self::Metal => -1.0,
            _ => 0.0,
        };
        e.drive.channel = channel;
        e.drive.amount = amount;
        e.drive.tone = tone;
        match self {
            Self::Clean => {
                e.boost = Boost {
                    on: true,
                    db: 0.0,
                    compress: 0.4,
                };
                e.chorus.on = true;
                e.chorus.depth = 0.25;
                (e, 0.25)
            }
            Self::Jazz => {
                e.boost = Boost {
                    on: true,
                    db: 0.0,
                    compress: 0.4,
                };
                e.cabinet.bright = 0.1;
                // As with the tone knob of the guitar turned down.
                e.eq = Eq {
                    on: true,
                    low_db: 1.0,
                    mid_db: 3.0,
                    high_db: -8.0,
                };
                (e, 0.15)
            }
            Self::Ambient => {
                // Long, even notes: the echoes need them.
                e.boost = Boost {
                    on: true,
                    db: 0.0,
                    compress: 0.45,
                };
                e.chorus.on = true;
                e.chorus.depth = 0.2;
                e.delay = Delay {
                    on: true,
                    // The same at 120 beats per minute, until the band's tempo is known.
                    time_ms: 375.0,
                    sync: DelaySync::DottedEighth,
                    repeat: 0.4,
                    mix: 0.35,
                };
                (e, 0.5)
            }
            Self::Funk => {
                // Even strokes, however light: the compressor makes the snap.
                e.boost = Boost {
                    on: true,
                    db: 0.0,
                    compress: 0.6,
                };
                e.cabinet.bright = 0.7;
                // Out of the way of the bass.
                e.eq = Eq {
                    on: true,
                    low_db: -5.0,
                    mid_db: -2.0,
                    high_db: 3.0,
                };
                (e, 0.12)
            }
            Self::Blues => {
                // Just enough for the notes to last: more, and the fingers no longer decide
                // how much the amp distorts.
                e.boost = Boost {
                    on: true,
                    db: 0.0,
                    compress: 0.3,
                };
                // Warm and forward, without bite.
                e.eq = Eq {
                    on: true,
                    low_db: 1.0,
                    mid_db: 3.0,
                    high_db: -2.0,
                };
                (e, 0.2)
            }
            Self::Crunch => (e, 0.1),
            Self::HardRock => {
                // The mids carry it through the band; the lows are left to the bass.
                e.eq = Eq {
                    on: true,
                    low_db: 0.0,
                    mid_db: 4.0,
                    high_db: 1.0,
                };
                (e, 0.1)
            }
            Self::PunkRock => {
                e.gate.threshold_db = -55.0;
                e.eq.on = true;
                e.eq.low_db = 3.0;
                e.eq.mid_db = 2.0;
                (e, 0.0)
            }
            Self::Metal => {
                // So much gain brings the noise up too: closed sooner between the chords.
                e.gate.threshold_db = -50.0;
                e.eq = Eq {
                    on: true,
                    low_db: 5.0,
                    // Not the usual cut: it would hold back the notes just under it.
                    mid_db: 2.0,
                    high_db: 1.0,
                };
                (e, 0.0)
            }
            _ => {
                e.delay.on = true;
                e.delay.mix = 0.25;
                (e, 0.2)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Eq {
    pub on: bool,
    pub low_db: f32,
    pub mid_db: f32,
    pub high_db: f32,
}

/// Where the time between two echoes comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DelaySync {
    /// The musician's own time.
    #[default]
    Free,
    /// The band's tempo.
    Quarter,
    DottedEighth,
    Eighth,
}

impl DelaySync {
    pub const ALL: [Self; 4] = [Self::Free, Self::Quarter, Self::DottedEighth, Self::Eighth];

    fn beats(self) -> Option<f32> {
        match self {
            Self::Free => None,
            Self::Quarter => Some(1.0),
            Self::DottedEighth => Some(0.75),
            Self::Eighth => Some(0.5),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Delay {
    pub on: bool,
    pub time_ms: f32,
    pub sync: DelaySync,
    /// Share of an echo that comes back in the next one, 0..=[`MAX_REPEAT`].
    pub repeat: f32,
    /// Loudness of the first echo, 0..=1.
    pub mix: f32,
}

impl Default for Delay {
    fn default() -> Self {
        Self {
            on: false,
            time_ms: 330.0,
            sync: DelaySync::Free,
            repeat: 0.3,
            mix: 0.2,
        }
    }
}

impl Delay {
    /// Time between two echoes; `beat_ms`: the band's tempo, if known (else the free time
    /// is used). A time too long for the delay line is halved: it stays on the beat.
    pub fn effective_ms(&self, beat_ms: Option<f32>) -> f32 {
        let synced = self.sync.beats().zip(beat_ms).map(|(n, beat)| n * beat);
        let mut ms = synced
            .filter(|ms| ms.is_finite() && *ms > 0.0)
            .unwrap_or(self.time_ms);
        while ms.is_finite() && ms > MAX_DELAY_MS {
            ms /= 2.0;
        }
        bound(ms, MIN_DELAY_MS, MAX_DELAY_MS, 330.0)
    }
}

/// Settings of the effects of one input.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputEffects {
    /// All the effects of this input are switched off together, its reverb included,
    /// whatever their own switches say: applied by the UI ([`Self::switched_off`]).
    pub bypass: bool,
    /// Follows from the instrument.
    #[serde(skip)]
    pub source: Source,
    pub gate: Gate,
    pub low_cut: LowCut,
    pub octave: Octave,
    pub wah: Wah,
    pub compressor: Compressor,
    pub boost: Boost,
    pub drive: Drive,
    pub cabinet: Cabinet,
    pub eq: Eq,
    pub chorus: Chorus,
    pub delay: Delay,
}

impl InputEffects {
    /// Length of [`Self::to_params`].
    pub const PARAMS: usize = 33;

    /// The same settings with every effect off.
    pub fn switched_off(mut self) -> Self {
        self.gate.on = false;
        self.low_cut.on = false;
        self.octave.on = false;
        self.wah.on = false;
        self.compressor.on = false;
        self.boost.on = false;
        self.drive.on = false;
        self.cabinet.on = false;
        self.eq.on = false;
        self.chorus.on = false;
        self.delay.on = false;
        self
    }

    /// As plain numbers, to cross to the audio callback through atomics. The time of a
    /// delay in sync must have been resolved ([`Delay::effective_ms`]).
    pub fn to_params(&self) -> [f32; Self::PARAMS] {
        let on = |on: bool| f32::from(u8::from(on));
        let (c, e, d) = (&self.compressor, &self.eq, &self.delay);
        let (gate, boost, chorus) = (&self.gate, &self.boost, &self.chorus);
        let (drive, cabinet) = (&self.drive, &self.cabinet);
        let (octave, wah) = (&self.octave, &self.wah);
        [
            // A cut at 0 Hz is off.
            if self.low_cut.on {
                self.low_cut.hz
            } else {
                0.0
            },
            on(c.on),
            c.amount,
            c.level_db,
            on(e.on),
            e.low_db,
            e.mid_db,
            e.high_db,
            // Off: no echo comes back, the ones on their way are still heard.
            if d.on { d.repeat } else { -1.0 },
            d.time_ms,
            d.mix,
            on(gate.on),
            gate.threshold_db,
            on(boost.on),
            boost.db,
            on(drive.on),
            drive.amount,
            drive.tone,
            drive.level_db,
            on(cabinet.on),
            cabinet.bright,
            self.source.to_param(),
            on(chorus.on),
            chorus.rate_hz,
            chorus.depth,
            drive.channel.to_param(),
            boost.compress,
            on(octave.on),
            octave.sub,
            octave.dry,
            on(wah.on),
            wah.sense,
            wah.peak,
        ]
    }
}

fn bound(x: f32, min: f32, max: f32, bad: f32) -> f32 {
    if x.is_finite() {
        x.clamp(min, max)
    } else {
        bad
    }
}

/// Second-order recursive filter (transposed direct form II), RBJ cookbook designs.
#[derive(Debug, Clone, Copy, Default)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Biquad {
    /// New response, same memory: turning a knob does not click.
    fn design(&mut self, b: [f32; 3], a: [f32; 3]) {
        self.b = b.map(|x| x / a[0]);
        self.a = [a[1] / a[0], a[2] / a[0]];
    }

    /// (cos w, alpha) of a corner frequency, kept below Nyquist.
    fn angle(hz: f32, rate: f32, q: f32) -> (f32, f32) {
        let w = std::f32::consts::TAU * (hz / rate).min(0.45);
        (w.cos(), w.sin() / (2.0 * q))
    }

    fn high_pass(&mut self, hz: f32, rate: f32) {
        let (c, alpha) = Self::angle(hz, rate, std::f32::consts::FRAC_1_SQRT_2);
        let k = (1.0 + c) / 2.0;
        self.design([k, -2.0 * k, k], [1.0 + alpha, -2.0 * c, 1.0 - alpha]);
    }

    /// First order: takes less away, but holds back what is just above it much less.
    fn soft_high_pass(&mut self, hz: f32, rate: f32) {
        let w = (std::f32::consts::PI * (hz / rate).min(0.45)).tan();
        self.design([1.0, -1.0, 0.0], [1.0 + w, w - 1.0, 0.0]);
    }

    /// First order: hardly rounds off an attack.
    fn soft_low_pass(&mut self, hz: f32, rate: f32) {
        let w = (std::f32::consts::PI * (hz / rate).min(0.45)).tan();
        self.design([w, w, 0.0], [1.0 + w, w - 1.0, 0.0]);
    }

    fn low_pass(&mut self, hz: f32, rate: f32, q: f32) {
        let (c, alpha) = Self::angle(hz, rate, q);
        let k = (1.0 - c) / 2.0;
        self.design([k, 2.0 * k, k], [1.0 + alpha, -2.0 * c, 1.0 - alpha]);
    }

    fn peak(&mut self, hz: f32, rate: f32, q: f32, db: f32) {
        let (c, alpha) = Self::angle(hz, rate, q);
        let g = 10f32.powf(db / 40.0);
        self.design(
            [1.0 + alpha * g, -2.0 * c, 1.0 - alpha * g],
            [1.0 + alpha / g, -2.0 * c, 1.0 - alpha / g],
        );
    }

    /// `side`: 1 = low shelf, -1 = high shelf.
    fn shelf(&mut self, hz: f32, rate: f32, db: f32, side: f32) {
        let (c, alpha) = Self::angle(hz, rate, std::f32::consts::FRAC_1_SQRT_2);
        let g = 10f32.powf(db / 40.0);
        let (c, s) = (side * c, 2.0 * g.sqrt() * alpha);
        let (up, down) = (g + 1.0, g - 1.0);
        self.design(
            [
                g * (up - down * c + s),
                side * 2.0 * g * (down - up * c),
                g * (up - down * c - s),
            ],
            [
                up + down * c + s,
                side * -2.0 * (down + up * c),
                up + down * c - s,
            ],
        );
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z = [
            settle(self.b[1] * x - self.a[0] * y + self.z[1]),
            settle(self.b[2] * x - self.a[1] * y),
        ];
        y
    }
}

/// Denormal numbers are very slow to compute on some processors: far below anything
/// audible, 0 instead.
#[inline]
fn settle(x: f32) -> f32 {
    if x.abs() < 1e-15 {
        0.0
    } else {
        x
    }
}

/// Switches an effect on and off without a click: a short fade between the sound before
/// and after it. Off and faded out, the effect is not computed at all.
#[derive(Debug, Clone, Copy, Default)]
struct Switch {
    on: bool,
    wet: f32,
}

impl Switch {
    /// ~5 ms.
    const STEP: f32 = 1.0 / 256.0;

    fn active(&self) -> bool {
        self.on || self.wet > 0.0
    }

    /// `true`: the effect comes back after it was not computed for a while. It must then
    /// start afresh, or the end of what it heard before would come out.
    fn set(&mut self, on: bool) -> bool {
        let back = on && !self.active();
        self.on = on;
        back
    }

    #[inline]
    fn apply(&mut self, x: f32, effect: impl FnOnce(f32) -> f32) -> f32 {
        if !self.active() {
            return x;
        }
        let y = effect(x);
        let step = if self.on { Self::STEP } else { -Self::STEP };
        self.wet = (self.wet + step).clamp(0.0, 1.0);
        if self.wet == 1.0 {
            y
        } else {
            x + self.wet * (y - x)
        }
    }
}

/// Switches an effect that only remembers numbers.
fn switch<T: Default>((switch, effect): &mut (Switch, T), on: bool) {
    if switch.set(on) {
        *effect = T::default();
    }
}

/// One step of a straight ramp from `x` to `target`.
#[inline]
fn towards(x: f32, target: f32) -> f32 {
    x + (target - x).clamp(-Switch::STEP, Switch::STEP)
}

/// Feed-forward compressor: soft knee, no lookahead (a sharp attack goes through for a
/// few ms rather than the voice waiting for the detector).
#[derive(Debug, Clone, Copy, Default)]
struct Squeeze {
    threshold_db: f32,
    slope: f32,
    /// Makes up for what an ordinary loud note loses, plus the musician's level.
    makeup_db: f32,
    attack: f32,
    release: f32,
    reduction_db: f32,
}

impl Squeeze {
    const KNEE_DB: f32 = 6.0;
    const ATTACK_S: f32 = 0.005;
    const RELEASE_S: f32 = 0.120;
    /// Peaks of a voice after a soundcheck (`crate::loudness`).
    const USUAL_PEAK_DB: f32 = -10.0;

    fn design(&mut self, amount: f32, level_db: f32, rate: f32) {
        self.attack = share(Self::ATTACK_S, rate);
        self.release = share(Self::RELEASE_S, rate);
        self.threshold_db = -14.0 - 16.0 * amount;
        self.slope = 1.0 - 1.0 / (1.5 + 4.5 * amount);
        let usual = (Self::USUAL_PEAK_DB - self.threshold_db) * self.slope;
        self.makeup_db = 0.6 * usual + level_db;
    }

    /// `key`: level of the source ([`InputChain::frame`]). `gain`: applied to the voice later
    /// on; the detector must hear what is sent.
    #[inline]
    fn process(&mut self, x: f32, key: f32, gain: f32) -> f32 {
        let level = 20.0 * (key * gain).max(1e-6).log10();
        let over = level - self.threshold_db + Self::KNEE_DB / 2.0;
        let target = if over <= 0.0 {
            0.0
        } else if over < Self::KNEE_DB {
            self.slope * over * over / (2.0 * Self::KNEE_DB)
        } else {
            self.slope * (over - Self::KNEE_DB / 2.0)
        };
        let speed = if target > self.reduction_db {
            self.attack
        } else {
            self.release
        };
        self.reduction_db = settle(self.reduction_db + speed * (target - self.reduction_db));
        x * 10f32.powf((self.makeup_db - self.reduction_db) / 20.0)
    }
}

/// Share of the way to a new value made in one sample, for a time constant in seconds.
fn share(seconds: f32, rate: f32) -> f32 {
    1.0 - (-1.0 / (seconds * rate)).exp()
}

/// Noise gate. It opens on the note itself, within a fraction of a ms, rather than the
/// note waiting for it.
#[derive(Debug, Clone, Copy, Default)]
struct GateState {
    threshold: f32,
    release: f32,
    opening: f32,
    closing: f32,
    level: f32,
    open: bool,
    gain: f32,
}

impl GateState {
    fn design(&mut self, threshold_db: f32, rate: f32) {
        self.threshold = 10f32.powf(threshold_db / 20.0);
        self.release = share(0.030, rate);
        self.opening = share(0.000_3, rate);
        self.closing = share(0.050, rate);
    }

    #[inline]
    fn process(&mut self, x: f32, key: f32) -> f32 {
        self.level = settle(self.level - self.release * self.level).max(key);
        // Closes 6 dB lower than it opens: a dying note does not make it flutter.
        if self.level > self.threshold {
            self.open = true;
        } else if self.level < 0.5 * self.threshold {
            self.open = false;
        }
        let (target, speed) = if self.open {
            (1.0, self.opening)
        } else {
            (0.0, self.closing)
        };
        self.gain = settle(self.gain + speed * (target - self.gain));
        x * self.gain
    }
}

/// Octave below, the way of the first octave pedals: the lowest partial of the note, turned
/// upside down one cycle out of two. It starts with the note, which goes through untouched,
/// where shifting the pitch would first need to hear a few cycles of it.
#[derive(Debug, Clone, Copy, Default)]
struct Divider {
    sub: f32,
    dry: f32,
    /// Keeps the lowest partial.
    low: [f32; 2],
    low_share: f32,
    release: f32,
    /// Peaks of the input, of that partial, and of its negative half.
    level: f32,
    peak: f32,
    dip: f32,
    armed: bool,
    flipped: bool,
    round: Biquad,
    rumble: Biquad,
}

impl Divider {
    fn design(&mut self, sub: f32, dry: f32, rate: f32) {
        (self.sub, self.dry) = (sub, dry);
        self.low_share = share(1.0 / (std::f32::consts::TAU * 60.0), rate);
        self.release = share(0.060, rate);
        self.round.low_pass(130.0, rate, 0.7);
        self.rumble.high_pass(22.0, rate);
    }

    /// `source`: what the octave is made from, both sides of a stereo source together.
    #[inline]
    fn process(&mut self, x: f32, source: f32) -> f32 {
        let mut low = source;
        for stage in &mut self.low {
            *stage = settle(*stage + self.low_share * (low - *stage));
            low = *stage;
        }
        let keep = 1.0 - self.release;
        self.level = settle(keep * self.level).max(source.abs());
        self.peak = settle(keep * self.peak).max(low.abs());
        self.dip = settle(keep * self.dip).max(-low);
        // Once per cycle, where the signal is zero: no jump. A second partial makes smaller
        // dips, which do not count.
        if low < -0.65 * self.dip {
            self.armed = true;
        } else if self.armed && low >= 0.0 {
            self.armed = false;
            self.flipped = !self.flipped;
        }
        let half = if self.flipped { -low } else { low };
        // As loud as the note, whatever the filter left of it.
        let half = half / self.peak.max(1e-6) * self.level;
        let sub = self.rumble.process(self.round.process(half));
        self.dry * x + self.sub * sub
    }
}

/// Resonant low-pass filter that follows the level of the notes. Some of the bass goes
/// around it: the attack is there before the filter has opened.
#[derive(Debug, Clone, Copy, Default)]
struct AutoWah {
    sense: f32,
    damping: f32,
    through: f32,
    attack: f32,
    release: f32,
    level: f32,
    z: [f32; 2],
}

impl AutoWah {
    const CLOSED_HZ: f32 = 180.0;
    const OCTAVES: f32 = 3.6;
    const AROUND: f32 = 0.3;

    fn design(&mut self, sense: f32, peak: f32, rate: f32) {
        self.sense = 10f32.powf((24.0 * sense - 4.0) / 20.0);
        let q = 1.0 + 5.0 * peak;
        self.damping = 1.0 / q;
        // The more it sings, the less of the rest.
        self.through = q.powf(-0.35);
        self.attack = share(0.002, rate);
        self.release = share(0.120, rate);
    }

    /// `key`, `gain`: as for [`Squeeze::process`].
    #[inline]
    fn process(&mut self, x: f32, key: f32, gain: f32, rate: f32) -> f32 {
        let level = key * gain;
        let speed = if level > self.level {
            self.attack
        } else {
            self.release
        };
        self.level = settle(self.level + speed * (level - self.level));
        let open = (self.sense * self.level).min(1.0);
        let hz = Self::CLOSED_HZ * (Self::OCTAVES * open).exp2();
        // State variable filter: stays stable while its frequency moves at each sample.
        let g = (std::f32::consts::PI * hz / rate).tan();
        let a = 1.0 / (1.0 + g * (g + self.damping));
        let high = x - self.z[1];
        let band = a * (self.z[0] + g * high);
        let low = self.z[1] + g * band;
        self.z = [
            settle(2.0 * band - self.z[0]),
            settle(2.0 * low - self.z[1]),
        ];
        Self::AROUND * x + self.through * low
    }
}

/// Compressor and clean gain in front of the amplifier.
#[derive(Debug, Clone, Copy, Default)]
struct Pedal {
    gain: f32,
    squeeze: Option<Squeeze>,
}

impl Pedal {
    #[inline]
    fn process(&mut self, x: f32, key: f32) -> f32 {
        let x = match &mut self.squeeze {
            Some(squeeze) => squeeze.process(x, key, 1.0),
            None => x,
        };
        x * self.gain
    }
}

/// What makes an amplifier channel sound like itself.
struct Voicing {
    /// What is below goes around the distortion, clean: a bass that distorts as a whole
    /// loses its weight. 0: everything is distorted.
    clean_below_hz: f32,
    /// Coupling between the stages: turns the phase of the notes close to it.
    couple_hz: f32,
    /// Lows removed **before** the distortion, or power chords turn to mud; the ones
    /// wanted in the end come back after it (`body_db`).
    tight_hz: f32,
    body_db: f32,
    /// Upper mids pushed into the distortion: bite rather than fizz.
    push_hz: f32,
    push_db: f32,
    /// Gain of the first stage for a knob at 0 and at 1, and of the second one.
    gain_db: (f32, f32),
    second_db: f32,
    /// Brings the channels to about the same loudness.
    trim_db: f32,
}

impl Voicing {
    const BASS: Self = Self {
        clean_below_hz: 350.0,
        couple_hz: 12.0,
        // The split already does it, and `tight` removes the hiss instead (`Amp::design`). A steeper cut would turn the phase of the lows so far
        // that they cancel the clean ones, and come out late.
        tight_hz: 0.0,
        body_db: 0.0,
        push_hz: 900.0,
        push_db: 6.0,
        gain_db: (14.0, 46.0),
        second_db: 10.0,
        trim_db: -12.0,
    };
}

impl AmpChannel {
    fn voicing(self) -> Voicing {
        match self {
            Self::Clean => Voicing {
                clean_below_hz: 0.0,
                couple_hz: 14.0,
                tight_hz: 55.0,
                body_db: 1.0,
                push_hz: 3_200.0,
                push_db: 6.0,
                gain_db: (-6.0, 14.0),
                second_db: 0.0,
                trim_db: 2.0,
            },
            Self::Crunch => Voicing {
                clean_below_hz: 0.0,
                couple_hz: 14.0,
                tight_hz: 135.0,
                body_db: 9.0,
                push_hz: 1_700.0,
                push_db: 6.0,
                gain_db: (6.0, 34.0),
                second_db: 8.0,
                trim_db: -16.0,
            },
            Self::Lead => Voicing {
                clean_below_hz: 0.0,
                couple_hz: 14.0,
                tight_hz: 170.0,
                body_db: 8.0,
                push_hz: 1_100.0,
                push_db: 9.0,
                gain_db: (16.0, 44.0),
                second_db: 12.0,
                trim_db: -17.0,
            },
        }
    }
}

/// Guitar or bass amplifier: two tube-like stages with filters around and between them, computed
/// at [`Self::OVER`] times the device's rate: the harmonics they add would otherwise fold
/// back as false notes, heard as fizz.
///
/// Going up and down in rate usually costs a delay. Here the extra points are drawn
/// between the previous sample and the current one, the last of them being the current
/// one, and the filter before coming down is a recursive one.
#[derive(Debug, Clone, Copy, Default)]
struct Amp {
    /// Lows that go around the distortion.
    clean: f32,
    clean_share: f32,
    tight: Biquad,
    push: Biquad,
    first: f32,
    second: f32,
    trim: f32,
    level: f32,
    last: f32,
    /// Between the stages: removes the offset of the first one, and its harshest harmonics.
    couple: f32,
    couple_share: f32,
    smooth: f32,
    smooth_share: f32,
    top: Biquad,
    /// The second stage leaves an offset too.
    offset: f32,
    offset_share: f32,
    body: Biquad,
    tone: Biquad,
}

impl Amp {
    const OVER: usize = 8;
    /// Asymmetry of the first stage, like a tube: even harmonics.
    const BIAS: f32 = 0.25;

    fn design(&mut self, v: Voicing, amount: f32, tone: f32, level_db: f32, rate: f32) {
        self.clean_share = if v.clean_below_hz > 0.0 {
            share(1.0 / (std::f32::consts::TAU * v.clean_below_hz), rate)
        } else {
            self.clean = 0.0;
            0.0
        };
        let gain = |db: f32| 10f32.powf(db / 20.0);
        if v.tight_hz > 0.0 {
            // Steeper, the body of the low notes would come out several ms late.
            self.tight.soft_high_pass(v.tight_hz, rate);
        } else {
            // A bass: the hiss of its pickups would be heard behind each note, brought up
            // by the distortion, which makes the treble it needs by itself.
            self.tight.soft_low_pass(1_300.0, rate);
        }
        self.push.peak(v.push_hz, rate, 0.5, v.push_db);
        self.first = gain(v.gain_db.0 + (v.gain_db.1 - v.gain_db.0) * amount);
        self.second = gain(v.second_db);
        let over = rate * Self::OVER as f32;
        let one_pole = |hz: f32| share(1.0 / (std::f32::consts::TAU * hz), over);
        self.couple_share = one_pole(v.couple_hz);
        self.smooth_share = one_pole(5_500.0);
        self.top.low_pass(11_000.0, over, 0.7);
        self.offset_share = share(1.0 / (std::f32::consts::TAU * 0.375 * v.couple_hz), rate);
        self.body.shelf(150.0, rate, v.body_db, 1.0);
        self.tone.shelf(1_900.0, rate, 16.0 * (tone - 0.5), -1.0);
        self.level = gain(level_db);
        self.trim = gain(v.trim_db);
    }

    /// Soft saturation towards ±1, close to tanh but much cheaper.
    #[inline]
    fn saturate(x: f32) -> f32 {
        let x = x.clamp(-3.0, 3.0);
        x * (27.0 + x * x) / (27.0 + 9.0 * x * x)
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        // What is taken here is given back whole: the two parts add up to the bass.
        self.clean = settle(self.clean + self.clean_share * (x - self.clean));
        let x = x - self.clean;
        let x = self.first * self.push.process(self.tight.process(x));
        let step = (x - self.last) / Self::OVER as f32;
        let mut y = 0.0;
        for i in (0..Self::OVER).rev() {
            let point = x - step * i as f32;
            let bent = Self::saturate(point + Self::BIAS) - Self::saturate(Self::BIAS);
            self.couple = settle(self.couple + self.couple_share * (bent - self.couple));
            let bent = bent - self.couple;
            self.smooth = settle(self.smooth + self.smooth_share * (bent - self.smooth));
            y = self.top.process(Self::saturate(self.second * self.smooth));
        }
        self.last = x;
        self.offset = settle(self.offset + self.offset_share * (y - self.offset));
        let y = self.tone.process(self.body.process(y - self.offset));
        self.level * (self.clean + self.trim * y)
    }

    /// Forgets what it played, keeps its settings.
    fn clear(&mut self) {
        for x in [
            &mut self.clean,
            &mut self.last,
            &mut self.couple,
            &mut self.smooth,
            &mut self.offset,
        ] {
            *x = 0.0;
        }
        for filter in [
            &mut self.tight,
            &mut self.push,
            &mut self.top,
            &mut self.body,
            &mut self.tone,
        ] {
            filter.z = [0.0; 2];
        }
    }
}

/// What follows a captured amp, whose sound is computed by the caller
/// ([`InputChain::after_amp`]): the tone and level knobs of the amp it stands for.
#[derive(Debug, Clone, Copy, Default)]
struct Captured {
    /// 0: the built-in amp is heard, 1: the captured one.
    share: f32,
    /// Offset that a capture can leave.
    offset: f32,
    offset_share: f32,
    tone: Biquad,
    level: f32,
}

impl Captured {
    fn design(&mut self, tone: f32, level_db: f32, rate: f32) {
        self.offset_share = share(1.0 / (std::f32::consts::TAU * 5.0), rate);
        self.tone.shelf(1_900.0, rate, 16.0 * (tone - 0.5), -1.0);
        self.level = 10f32.powf(level_db / 20.0);
    }

    fn clear(&mut self) {
        self.offset = 0.0;
        self.tone.z = [0.0; 2];
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.offset = settle(self.offset + self.offset_share * (x - self.offset));
        self.level * self.tone.process(x - self.offset)
    }
}

/// Longest cabinet response kept: 21 ms at 48 kHz, 2048 samples at 96 kHz. A speaker heard
/// from close up is shorter.
const MAX_TAPS: usize = 2048;

/// Cabinet response of the musician (an "IR"), applied by direct convolution: heavier than
/// the usual block methods, but the sound does not wait for a block.
#[derive(Debug, Clone)]
struct Response {
    /// Backwards; empty = no response loaded.
    taps: Box<[f32]>,
    len: usize,
    /// Last inputs, written twice so that they can always be read in one piece.
    past: Box<[f32]>,
    pos: usize,
}

impl Response {
    fn new() -> Self {
        Self {
            taps: touched(MAX_TAPS),
            len: 0,
            past: touched(2 * MAX_TAPS),
            pos: 0,
        }
    }

    /// `ir`: at 48 kHz, first sample first; empty: none. Neither allocates nor blocks.
    fn load(&mut self, ir: &[f32], rate: f32) {
        let ratio = crate::audio::SAMPLE_RATE as f32 / rate;
        self.len = ((ir.len() as f32 / ratio) as usize).min(MAX_TAPS);
        for i in 0..self.len {
            let at = i as f32 * ratio;
            let (k, part) = (at as usize, at.fract());
            let get = |k: usize| ir.get(k).copied().unwrap_or(0.0);
            // Cut short, it must still end softly.
            let fade = ((self.len - i) as f32 / (1 + self.len / 16) as f32).min(1.0);
            let tap = (get(k) + part * (get(k + 1) - get(k))) * ratio * fade;
            self.taps[self.len - 1 - i] = if tap.is_finite() { tap } else { 0.0 };
        }
        self.past.fill(0.0);
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.pos = if self.pos + 1 == MAX_TAPS {
            0
        } else {
            self.pos + 1
        };
        self.past[self.pos] = x;
        self.past[self.pos + MAX_TAPS] = x;
        let end = self.pos + MAX_TAPS + 1;
        let (taps, past) = (&self.taps[..self.len], &self.past[end - self.len..end]);
        // Eight sums side by side: the compiler turns them into vector instructions.
        let mut sums = [0.0f32; 8];
        let ((a, last_a), (b, last_b)) = (taps.as_chunks::<8>(), past.as_chunks::<8>());
        let rest: f32 = last_a.iter().zip(last_b).map(|(a, b)| a * b).sum();
        for (a, b) in a.iter().zip(b) {
            for i in 0..8 {
                sums[i] += a[i] * b[i];
            }
        }
        rest + sums.iter().sum::<f32>()
    }
}

/// Speaker in its cabinet: the musician's response, or else a close-miked 4x12" (guitar) or
/// 8x10" (bass) drawn with recursive filters.
#[derive(Debug, Clone)]
struct Speaker {
    built_in: [Biquad; 8],
    bright: Biquad,
    response: Response,
    /// Fade around a change of response, which would click.
    level: f32,
    /// Another response is waiting: fades out.
    leaving: bool,
}

impl Speaker {
    fn new() -> Self {
        Self {
            built_in: Default::default(),
            bright: Biquad::default(),
            response: Response::new(),
            level: 1.0,
            leaving: false,
        }
    }

    fn clear(&mut self) {
        self.built_in = Default::default();
        self.bright = Biquad::default();
        self.response.past.fill(0.0);
        (self.level, self.leaving) = (1.0, false);
    }

    fn design(&mut self, source: Source, bright: f32, rate: f32) {
        let [cut, thump, box_, bite, dip, top @ ..] = &mut self.built_in;
        // No steep cut under the lowest note, as a real cabinet has: it would hold the body of
        // the low notes back by 4 or 5 ms.
        let (bright_hz, top_hz) = if source == Source::Bass {
            cut.shelf(100.0, rate, 2.0, 1.0);
            thump.peak(700.0, rate, 0.8, -1.5);
            box_.peak(380.0, rate, 0.8, -4.0);
            bite.peak(1_800.0, rate, 0.8, 5.0);
            dip.peak(4_500.0, rate, 2.0, -4.0);
            (1_500.0, 3_800.0)
        } else {
            cut.shelf(60.0, rate, -3.0, 1.0);
            // Flat: the amp gives enough of it.
            thump.shelf(100.0, rate, 0.0, 1.0);
            box_.peak(430.0, rate, 0.9, -2.5);
            bite.peak(2_900.0, rate, 0.9, 7.0);
            dip.peak(5_600.0, rate, 2.0, -6.0);
            (2_200.0, 4_700.0)
        };
        // Then the cone gives up at once: what is above is only fizz.
        for (filter, q) in top.iter_mut().zip([0.518, 0.707, 1.932]) {
            filter.low_pass(top_hz, rate, q);
        }
        self.bright
            .shelf(bright_hz, rate, 12.0 * (bright - 0.5), -1.0);
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let x = if self.response.len > 0 {
            self.response.process(x)
        } else {
            self.built_in.iter_mut().fold(x, |x, b| b.process(x))
        };
        self.level = towards(self.level, if self.leaving { 0.0 } else { 1.0 });
        self.bright.process(self.level * x)
    }
}

/// A second guitar, slightly late and out of tune, behind the first one, which goes
/// through untouched.
#[derive(Debug, Clone)]
struct Double {
    line: Box<[f32]>,
    pos: usize,
    rate: f32,
    phase: f32,
    phase_step: f32,
    /// Follows the setting slowly: a jump would click.
    depth: f32,
    depth_wanted: f32,
    depth_share: f32,
    /// Fades the sound into the line: the second guitar does not come in at once.
    feed: f32,
}

impl Double {
    const LATE_S: f32 = 0.009;
    const SWING_S: f32 = 0.003;

    fn new(rate: f32) -> Self {
        Self {
            line: touched(((Self::LATE_S + Self::SWING_S) * rate) as usize + 3),
            pos: 0,
            rate,
            phase: 0.0,
            phase_step: 0.0,
            depth: 0.0,
            depth_wanted: 0.0,
            depth_share: share(0.050, rate),
            feed: 0.0,
        }
    }

    fn clear(&mut self) {
        self.line.fill(0.0);
        (self.depth, self.feed) = (0.0, 0.0);
    }

    fn design(&mut self, rate_hz: f32, depth: f32) {
        self.phase_step = rate_hz / self.rate;
        self.depth_wanted = depth;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.depth += self.depth_share * (self.depth_wanted - self.depth);
        self.phase += self.phase_step;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        let swing = self.depth * (std::f32::consts::TAU * self.phase).sin();
        let late = (Self::LATE_S + Self::SWING_S * swing) * self.rate;
        let (whole, part) = (late as usize, late.fract());
        let len = self.line.len();
        self.feed = towards(self.feed, 1.0);
        self.line[self.pos] = self.feed * x;
        let back = |n: usize| {
            let i = self.pos + len - n;
            self.line[if i >= len { i - len } else { i }]
        };
        let second = back(whole) + part * (back(whole + 1) - back(whole));
        self.pos = if self.pos + 1 == len { 0 } else { self.pos + 1 };
        x + 0.7 * self.depth * second
    }
}

/// Silent delay line, written once here: memory straight from the system would only be
/// mapped at its first use, page after page, on the audio thread.
fn touched(len: usize) -> Box<[f32]> {
    let mut line = vec![1.0; len].into_boxed_slice();
    line.fill(0.0);
    line
}

/// Echoes, without the sound itself.
#[derive(Debug, Clone)]
struct Echo {
    line: Box<[f32]>,
    pos: usize,
    /// Samples between two echoes, and the time being faded out after a change.
    time: usize,
    old_time: usize,
    /// Fade from `old_time` to `time`, 1 = done.
    fade: f32,
    fed: bool,
    repeat_wanted: f32,
    mix_wanted: f32,
    /// What is applied: follows the switch and the knobs in ~5 ms, a jump would be heard as
    /// a click in every echo.
    feed: f32,
    repeat: f32,
    mix: f32,
    /// Each echo is a little darker than the previous one.
    dark: f32,
    damping: f32,
    /// Samples since something was last heard, in or out.
    quiet: usize,
}

impl Echo {
    const DAMPING_HZ: f32 = 5_000.0;
    /// ~20 ms: moving the read point at once would click, sliding it would detune.
    const FADE: f32 = 1.0 / 960.0;
    /// -100 dBFS.
    const SILENCE: f32 = 1e-5;

    fn new(rate: f32) -> Self {
        let len = (MAX_DELAY_MS / 1000.0 * rate) as usize + 2;
        Self {
            line: touched(len),
            pos: 0,
            time: 1,
            old_time: 1,
            fade: 1.0,
            fed: false,
            repeat_wanted: 0.0,
            mix_wanted: 0.0,
            feed: 0.0,
            repeat: 0.0,
            mix: 0.0,
            dark: 0.0,
            damping: 1.0 - (-std::f32::consts::TAU * Self::DAMPING_HZ / rate).exp(),
            quiet: len,
        }
    }

    fn asleep(&self) -> bool {
        self.quiet >= self.line.len()
    }

    #[inline]
    fn back(&self, time: usize) -> f32 {
        let len = self.line.len();
        let i = self.pos + len - time;
        self.line[if i >= len { i - len } else { i }]
    }

    /// `time`: the one asked for, in samples.
    #[inline]
    fn process(&mut self, x: f32, time: usize) -> f32 {
        self.feed = towards(self.feed, f32::from(u8::from(self.fed)));
        self.repeat = towards(self.repeat, self.repeat_wanted);
        self.mix = towards(self.mix, self.mix_wanted);
        let x = self.feed * x;
        if x.abs() > Self::SILENCE {
            if self.asleep() {
                // Nothing to fade out: another time would be the start of this very note.
                (self.old_time, self.time, self.fade) = (time, time, 1.0);
            }
            self.quiet = 0;
        } else if self.asleep() {
            return 0.0;
        }
        if self.fade >= 1.0 && time != self.time {
            (self.old_time, self.time, self.fade) = (self.time, time, 0.0);
        }
        let mut echo = self.back(self.time);
        if self.fade < 1.0 {
            let old = self.back(self.old_time);
            echo = old + self.fade * (echo - old);
            self.fade += Self::FADE;
        }
        self.dark = settle(self.dark + self.damping * (echo - self.dark));
        self.line[self.pos] = settle(x + self.repeat * self.dark);
        self.pos += 1;
        if self.pos == self.line.len() {
            self.pos = 0;
        }
        if echo.abs() > Self::SILENCE {
            self.quiet = 0;
        } else {
            self.quiet += 1;
        }
        echo * self.mix
    }
}

/// The effects of one input, at the rate of its device.
#[derive(Debug, Clone)]
pub struct InputChain {
    rate: f32,
    params: [f32; InputEffects::PARAMS],
    gate: (Switch, GateState),
    low_cut: (Switch, Biquad),
    octave: (Switch, Divider),
    wah: (Switch, AutoWah),
    compressor: (Switch, Squeeze),
    boost: (Switch, Pedal),
    drive: (Switch, Amp),
    captured: Captured,
    drive_amount: f32,
    cabinet: (Switch, Speaker),
    eq: (Switch, [Biquad; 3]),
    chorus: (Switch, Double),
    echo: Echo,
    echo_time: usize,
}

impl InputChain {
    pub fn new(rate: u32) -> Self {
        Self {
            rate: rate as f32,
            params: InputEffects::default().to_params(),
            gate: Default::default(),
            low_cut: Default::default(),
            octave: Default::default(),
            wah: Default::default(),
            compressor: Default::default(),
            boost: Default::default(),
            drive: Default::default(),
            captured: Captured::default(),
            drive_amount: 0.0,
            cabinet: (Switch::default(), Speaker::new()),
            eq: Default::default(),
            chorus: (Switch::default(), Double::new(rate as f32)),
            echo: Echo::new(rate as f32),
            echo_time: 1,
        }
    }

    /// Applies settings ([`InputEffects::to_params`]), clamped. Cheap when they are the
    /// same as before: call it at each block.
    pub fn set(&mut self, params: &[f32; InputEffects::PARAMS]) {
        if self.params == *params {
            return;
        }
        self.params = *params;
        let [cut, comp, amount, level, eq, low, mid, high, repeat, time, mix, params @ ..] =
            *params;
        let [gate, threshold, boost, boost_db, drive, drive_amount, tone, drive_level, params @ ..] =
            params;
        let [cabinet, bright, source, chorus, chorus_hz, depth, channel, compress, params @ ..] =
            params;
        let [octave, sub, dry, wah, sense, peak] = params;
        let source = Source::from_param(source);
        let rate = self.rate;
        let db = |x| bound(x, -MAX_EQ_DB, MAX_EQ_DB, 0.0);
        let unit = |x| bound(x, 0.0, 1.0, 0.0);

        switch(&mut self.gate, gate > 0.0);
        switch(&mut self.low_cut, cut > 0.0);
        switch(&mut self.octave, octave > 0.0);
        switch(&mut self.wah, wah > 0.0);
        switch(&mut self.compressor, comp > 0.0);
        switch(&mut self.boost, boost > 0.0);
        switch(&mut self.drive, drive > 0.0);
        if self.cabinet.0.set(cabinet > 0.0) {
            self.cabinet.1.clear();
        }
        switch(&mut self.eq, eq > 0.0);
        if self.chorus.0.set(chorus > 0.0) {
            self.chorus.1.clear();
        }

        let threshold = bound(threshold, GATE_DB.0, GATE_DB.1, GATE_DB.0);
        self.gate.1.design(threshold, rate);
        let compress = unit(compress);
        self.boost.1.gain = 10f32.powf(bound(boost_db, 0.0, MAX_BOOST_DB, 0.0) / 20.0);
        self.boost.1.squeeze = (compress > 0.0).then(|| {
            // Keeps its state: turning the knob does not click.
            let mut squeeze = self.boost.1.squeeze.unwrap_or_default();
            squeeze.design(compress, 0.0, rate);
            squeeze
        });
        let level_db = db(drive_level);
        let voicing = if source == Source::Bass {
            Voicing::BASS
        } else {
            AmpChannel::from_param(channel).voicing()
        };
        self.drive_amount = unit(drive_amount);
        (self.drive.1).design(voicing, self.drive_amount, unit(tone), level_db, rate);
        self.captured.design(unit(tone), level_db, rate);
        self.cabinet.1.design(source, unit(bright), rate);
        self.octave.1.design(unit(sub), unit(dry), rate);
        self.wah.1.design(unit(sense), unit(peak), rate);
        let chorus_hz = bound(chorus_hz, CHORUS_HZ.0, CHORUS_HZ.1, 0.8);
        self.chorus.1.design(chorus_hz, unit(depth));

        // Switched off, it fades out as it was.
        if cut > 0.0 {
            let hz = bound(cut, LOW_CUT_HZ.0, LOW_CUT_HZ.1, 100.0);
            self.low_cut.1.high_pass(hz, rate);
        }
        self.compressor.1.design(unit(amount), db(level), rate);
        let bands = &mut self.eq.1;
        let hz = source.eq_hz();
        bands[0].shelf(hz[0], rate, db(low), 1.0);
        bands[1].peak(hz[1], rate, 0.7, db(mid));
        bands[2].shelf(hz[2], rate, db(high), -1.0);

        self.echo.fed = repeat >= 0.0;
        self.echo.repeat_wanted = bound(repeat, 0.0, MAX_REPEAT, 0.0);
        self.echo.mix_wanted = unit(mix);
        let ms = bound(time, MIN_DELAY_MS, MAX_DELAY_MS, 330.0);
        self.echo_time = ((ms / 1000.0 * rate) as usize).clamp(1, self.echo.line.len() - 1);
    }

    /// Another cabinet response is waiting: the current one fades out over the next samples
    /// (~5 ms). `true`: it is silent, call [`Self::set_cabinet`].
    pub fn leave_cabinet(&mut self) -> bool {
        let (switch, speaker) = &mut self.cabinet;
        speaker.leaving = switch.wet > 0.0;
        !speaker.leaving || speaker.level == 0.0
    }

    /// Cabinet response of this input, at 48 kHz (`crate::cabinet`); empty: the built-in
    /// speaker. Copied: neither allocates nor blocks. It fades in if the cabinet is heard; see
    /// [`Self::leave_cabinet`] for the one before.
    pub fn set_cabinet(&mut self, ir: &[f32]) {
        let (switch, speaker) = &mut self.cabinet;
        speaker.response.load(ir, self.rate);
        for filter in &mut speaker.built_in {
            filter.z = [0.0; 2];
        }
        speaker.level = if switch.wet > 0.0 { 0.0 } else { 1.0 };
        speaker.leaving = false;
    }

    /// Something is on, fading out or still echoing.
    pub fn active(&self) -> bool {
        self.gate.0.active()
            || self.low_cut.0.active()
            || self.octave.0.active()
            || self.wah.0.active()
            || self.compressor.0.active()
            || self.boost.0.active()
            || self.drive.0.active()
            || self.cabinet.0.active()
            || self.eq.0.active()
            || self.chorus.0.active()
            || self.echo.fed
            || self.echo.feed > 0.0
            || !self.echo.asleep()
    }

    /// One sample: the sound through its effects, and its echoes apart. `gain`: applied to
    /// it later on, so that the compressor works on the level that is sent. The drive
    /// ignores it: GAIN and soundchecks must change its loudness, not its sound.
    #[inline]
    pub fn process(&mut self, x: f32, gain: f32) -> (f32, f32) {
        let [out] = Self::frame([self], [x], gain);
        out
    }

    /// The same for the two sides of a stereo source, whose chains have the same settings.
    #[inline]
    pub fn process_pair(
        left: &mut Self,
        right: &mut Self,
        x: [f32; 2],
        gain: f32,
    ) -> [(f32, f32); 2] {
        Self::frame([left, right], x, gain)
    }

    /// The amp is heard, or fading out: with a captured one, its sound is needed.
    pub fn amp_on(&self) -> bool {
        self.drive.0.active()
    }

    /// Its drive knob, 0..=1.
    pub fn drive_amount(&self) -> f32 {
        self.drive_amount
    }

    /// First half of [`Self::process`]: what goes into the amp. For an amp computed by the
    /// caller, a block at a time; [`Self::after_amp`] then takes each of these samples.
    #[inline]
    pub fn before_amp(&mut self, x: f32, gain: f32) -> f32 {
        let [x] = Self::head(&mut [self], [x], gain);
        x
    }

    /// Second half: `x` is what [`Self::before_amp`] returned, `captured` what the amp of
    /// the caller made of it; `None`: the built-in amp. A captured amp must have been
    /// turned down to silence before it goes away: only its return is faded here.
    #[inline]
    pub fn after_amp(&mut self, x: f32, captured: Option<f32>) -> (f32, f32) {
        let [out] = Self::tail(&mut [self], [x], [captured]);
        out
    }

    /// [`Self::before_amp`] of the two sides of a stereo source.
    #[inline]
    pub fn before_amp_pair(left: &mut Self, right: &mut Self, x: [f32; 2], gain: f32) -> [f32; 2] {
        Self::head(&mut [left, right], x, gain)
    }

    /// [`Self::after_amp`] of the two sides of a stereo source.
    #[inline]
    pub fn after_amp_pair(
        left: &mut Self,
        right: &mut Self,
        x: [f32; 2],
        captured: [Option<f32>; 2],
    ) -> [(f32, f32); 2] {
        Self::tail(&mut [left, right], x, captured)
    }

    #[inline]
    fn frame<const N: usize>(
        mut chains: [&mut Self; N],
        x: [f32; N],
        gain: f32,
    ) -> [(f32, f32); N] {
        let x = Self::head(&mut chains, x, gain);
        Self::tail(&mut chains, x, [None; N])
    }

    /// One sample of each channel of a source, up to the amp. What follows the level of the
    /// notes follows the loudest channel, the same for all: each on its own, the sound
    /// would move from side to side.
    #[inline]
    fn head<const N: usize>(chains: &mut [&mut Self; N], mut x: [f32; N], gain: f32) -> [f32; N] {
        if !chains.iter().any(|c| c.active()) {
            return x;
        }
        // A NaN from a driver would stay in the filters for ever.
        for x in &mut x {
            *x = if x.is_finite() {
                x.clamp(-4.0, 4.0)
            } else {
                0.0
            };
        }
        let loudest = |x: &[f32; N]| x.iter().fold(0.0f32, |m, x| m.max(x.abs()));

        let key = loudest(&x);
        for (c, x) in chains.iter_mut().zip(&mut x) {
            let (switch, gate) = &mut c.gate;
            *x = switch.apply(*x, |x| gate.process(x, key));
            let (switch, filter) = &mut c.low_cut;
            *x = switch.apply(*x, |x| filter.process(x));
        }
        // Before the compressor: both follow how the notes are played.
        let source = x.iter().sum::<f32>() / N as f32;
        for (c, x) in chains.iter_mut().zip(&mut x) {
            let (switch, octave) = &mut c.octave;
            *x = switch.apply(*x, |x| octave.process(x, source));
        }
        let key = loudest(&x);
        for (c, x) in chains.iter_mut().zip(&mut x) {
            let (switch, wah) = &mut c.wah;
            *x = switch.apply(*x, |x| wah.process(x, key, gain, c.rate));
        }
        let key = loudest(&x);
        for (c, x) in chains.iter_mut().zip(&mut x) {
            let (switch, squeeze) = &mut c.compressor;
            *x = switch.apply(*x, |x| squeeze.process(x, key, gain));
        }
        let key = loudest(&x);
        for (c, x) in chains.iter_mut().zip(&mut x) {
            let (switch, boost) = &mut c.boost;
            *x = switch.apply(*x, |x| boost.process(x, key));
        }
        x
    }

    /// From the amp to the end.
    #[inline]
    fn tail<const N: usize>(
        chains: &mut [&mut Self; N],
        x: [f32; N],
        captured: [Option<f32>; N],
    ) -> [(f32, f32); N] {
        if !chains.iter().any(|c| c.active()) {
            return x.map(|x| (x, 0.0));
        }
        let mut out = [(0.0, 0.0); N];
        let inputs = x.into_iter().zip(captured);
        for ((c, (x, captured)), out) in chains.iter_mut().zip(inputs).zip(&mut out) {
            let x = c.amp(x, captured);
            let (switch, speaker) = &mut c.cabinet;
            let x = switch.apply(x, |x| speaker.process(x));
            let (switch, bands) = &mut c.eq;
            let x = switch.apply(x, |x| bands.iter_mut().fold(x, |x, b| b.process(x)));
            let (switch, double) = &mut c.chorus;
            let x = switch.apply(x, |x| double.process(x));
            *out = (x, c.echo.process(x, c.echo_time));
        }
        out
    }

    /// The built-in amp or the captured one, with a short fade between them.
    #[inline]
    fn amp(&mut self, x: f32, captured: Option<f32>) -> f32 {
        let (switch, amp) = &mut self.drive;
        let after = &mut self.captured;
        let wanted = if captured.is_some() { 1.0 } else { 0.0 };
        // Not heard yet: the right one from the start.
        if switch.wet == 0.0 && after.share != wanted {
            after.share = wanted;
            after.clear();
            amp.clear();
        }
        switch.apply(x, |x| {
            if after.share == 1.0 && wanted == 0.0 {
                amp.clear();
            } else if after.share == 0.0 && wanted == 1.0 {
                after.clear();
            }
            after.share = towards(after.share, wanted);
            let share = after.share;
            let built_in = if share < 1.0 { amp.process(x) } else { 0.0 };
            if share == 0.0 {
                return built_in;
            }
            let captured = after.process(captured.unwrap_or(0.0));
            built_in + share * (captured - built_in)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: usize = 48_000;

    fn chain(edit: impl Fn(&mut InputEffects)) -> InputChain {
        let mut settings = InputEffects::default();
        edit(&mut settings);
        let mut chain = InputChain::new(RATE as u32);
        chain.set(&settings.to_params());
        chain
    }

    fn guitar(s: &mut InputEffects) {
        s.gate.on = true;
        s.boost.on = true;
        s.drive.on = true;
        s.cabinet.on = true;
        s.source = Source::Guitar;
        s.eq.on = true;
        s.eq.high_db = 4.0;
        s.chorus.on = true;
        s.delay.on = true;
    }

    fn bass(s: &mut InputEffects) {
        s.source = Source::Bass;
        s.gate.on = true;
        s.octave.on = true;
        s.wah.on = true;
        s.compressor.on = true;
        s.drive.on = true;
        s.cabinet.on = true;
        s.eq.on = true;
        s.eq.low_db = 4.0;
    }

    fn all_on(s: &mut InputEffects) {
        s.low_cut.on = true;
        s.compressor.on = true;
        s.eq = Eq {
            on: true,
            low_db: 6.0,
            mid_db: -6.0,
            high_db: 6.0,
        };
        s.delay.on = true;
    }

    /// Level change (dB) of a steady sine, once settled.
    fn response(chain: &mut InputChain, hz: f32, level: f32) -> f32 {
        let (mut dry, mut wet) = (0.0f32, 0.0f32);
        for i in 0..RATE {
            let phase = (hz * i as f32 / RATE as f32).fract();
            let x = level * (std::f32::consts::TAU * phase).sin();
            let y = chain.process(x, 1.0).0;
            if i >= RATE / 2 {
                dry += x * x;
                wet += y * y;
            }
        }
        10.0 * (wet / dry).log10()
    }

    #[test]
    fn everything_off_is_bit_exact() {
        let mut chain = chain(|_| {});
        for x in [0.5, -1.0, 1e-9, 3.0, f32::MIN_POSITIVE] {
            assert_eq!(chain.process(x, 1.0), (x, 0.0));
        }
        assert!(!chain.active());
    }

    #[test]
    fn no_effect_delays_the_voice() {
        type Edit = fn(&mut InputEffects);
        let effects: [(&str, Edit); 8] = [
            ("gate", |s| s.gate.on = true),
            ("gain", |s| s.boost.on = true),
            ("chorus", |s| s.chorus.on = true),
            ("low cut", |s| s.low_cut.on = true),
            ("compressor", |s| s.compressor.on = true),
            ("eq", |s| {
                s.eq = Eq {
                    on: true,
                    low_db: 12.0,
                    mid_db: -12.0,
                    high_db: 12.0,
                }
            }),
            ("delay", |s| s.delay.on = true),
            ("all", all_on),
        ];
        for (name, edit) in effects {
            let mut chain = chain(edit);
            // Past the fade that switches the effect on.
            for _ in 0..1000 {
                assert_eq!(chain.process(0.0, 1.0).0, 0.0);
            }
            let out: Vec<f32> = (0..2000)
                .map(|i| chain.process(if i == 100 { 0.5 } else { 0.0 }, 1.0).0)
                .collect();
            assert!(out[..100].iter().all(|&y| y == 0.0), "{name}");
            let loudest = (0..out.len()).max_by(|&a, &b| out[a].abs().total_cmp(&out[b].abs()));
            assert_eq!(loudest, Some(100), "{name}: the voice comes out at once");
        }
    }

    /// Drive and cabinet round off a click, as an amplifier does: it comes out at once
    /// all the same, and a note is not shifted by more than the phase of their filters.
    #[test]
    fn drive_and_cabinet_answer_at_once() {
        type Edit = fn(&mut InputEffects);
        let effects: [(&str, Edit); 10] = [
            ("bass rock", |s| {
                *s = ReadyMade::BassRock.settings().0;
                s.source = Source::Bass;
            }),
            ("bass punk", |s| {
                *s = ReadyMade::BassPunk.settings().0;
                s.source = Source::Bass;
            }),
            ("drive", |s| s.drive.on = true),
            ("cabinet", |s| s.cabinet.on = true),
            ("guitar", guitar),
            ("octaver", |s| s.octave.on = true),
            ("auto-wah", |s| s.wah.on = true),
            ("bass drive", |s| {
                s.source = Source::Bass;
                s.drive.on = true;
            }),
            ("bass cabinet", |s| {
                s.source = Source::Bass;
                s.cabinet.on = true;
            }),
            // Without the octave below, which grows after the click.
            ("bass", |s| {
                bass(s);
                s.octave.on = false;
            }),
        ];
        for (name, edit) in effects {
            let mut c = chain(edit);
            for _ in 0..20_000 {
                assert!(c.process(0.0, 1.0).0.abs() < 1e-6, "{name}: silent at rest");
            }
            let out: Vec<f32> = (0..2000)
                .map(|i| c.process(if i == 100 { 0.5 } else { 0.0 }, 1.0).0)
                .collect();
            let before = out[..100].iter().fold(0.0f32, |m, y| m.max(y.abs()));
            assert!(before < 1e-7, "{name}");
            assert!(
                out[100].abs() > (10.0 * before).max(1e-9),
                "{name}: starts at once: {}",
                out[100]
            );
            // The filters of a speaker spread an attack over a fraction of a ms: 10 samples
            // are 0.2 ms, or 7 cm between the speaker and the ear.
            let peak = out.iter().fold(0.0f32, |m, y| m.max(y.abs()));
            let half = out.iter().position(|y| y.abs() > 0.5 * peak).unwrap() - 100;
            println!("{name}: half of the attack after {half} samples");
            assert!(half <= 10, "{name}: {half} samples");
        }
    }

    #[test]
    fn gate_silences_the_noise_only() {
        let mut c = chain(|s| s.gate.on = true);
        assert!(response(&mut c, 400.0, 0.0003) < -60.0, "-70 dBFS of noise");
        assert!(response(&mut c, 400.0, 0.01).abs() < 0.1, "a soft note");
        // Closes once the note has died away.
        for _ in 0..RATE {
            c.process(0.0003, 1.0);
        }
        assert!(c.process(0.0003, 1.0).0.abs() < 1e-6);
    }

    #[test]
    fn drive_distorts_at_a_steady_loudness_without_false_notes() {
        let run = |channel, amount: f32, hz: usize, level: f32| {
            let mut c = chain(|s| {
                s.drive.on = true;
                s.drive.channel = channel;
                s.drive.amount = amount;
                s.drive.tone = 1.0;
                // What a speaker does not play does not matter.
                s.cabinet.on = true;
            });
            let sine =
                |i: usize| (std::f32::consts::TAU * (hz * i % RATE) as f32 / RATE as f32).sin();
            for i in 0..RATE {
                c.process(level * sine(i), 1.0);
            }
            (0..RATE)
                .map(|i| c.process(level * sine(i), 1.0).0 as f64)
                .collect::<Vec<_>>()
        };
        let power = |y: &[f64]| y.iter().map(|y| y * y).sum::<f64>() / RATE as f64;
        // Power of the note and its harmonics under half the rate.
        let harmonic = |y: &[f64], hz: usize| {
            (1..RATE / 2 / hz + 1)
                .map(|k| {
                    let (mut re, mut im) = (0.0, 0.0);
                    for (i, y) in y.iter().enumerate() {
                        let w = std::f64::consts::TAU * (k * hz * i % RATE) as f64 / RATE as f64;
                        re += y * w.cos();
                        im += y * w.sin();
                    }
                    2.0 * (re * re + im * im) / (RATE as f64 * RATE as f64)
                })
                .collect::<Vec<_>>()
        };
        for (hz, most_db) in [(441, -55.0), (1_327, -45.0)] {
            let y = run(AmpChannel::Lead, 1.0, hz, 0.2);
            let notes = harmonic(&y, hz);
            assert!(notes[2] > 0.01 * notes[0], "{hz} Hz: distorted");
            let total: f64 = notes.iter().sum();
            let false_notes = (power(&y) - total).max(1e-12);
            let db = 10.0 * (false_notes / total).log10();
            println!("{hz} Hz: false notes at {db:.0} dB");
            assert!(db < most_db, "{hz} Hz: false notes at {db} dB");
        }
        // From nearly clean to high gain, the volume stays in the same range.
        for (channel, amount) in [
            (AmpChannel::Clean, 0.4),
            (AmpChannel::Crunch, 0.2),
            (AmpChannel::Crunch, 0.6),
            (AmpChannel::Crunch, 1.0),
            (AmpChannel::Lead, 0.5),
            (AmpChannel::Lead, 1.0),
        ] {
            let db = 10.0 * power(&run(channel, amount, 330, 0.1)).log10();
            println!("{channel:?} {amount}: {db:.1} dBFS");
            assert!((-26.0..-10.0).contains(&db), "{channel:?} {amount}: {db}");
        }
    }

    /// Upper mids kept (or the guitar is muffled), then nothing: what is above is fizz.
    #[test]
    fn cabinet_keeps_what_a_guitar_speaker_plays() {
        let mut c = chain(|s| s.cabinet.on = true);
        let reference = response(&mut c, 1_000.0, 0.1);
        let mut at = |hz| response(&mut c, hz, 0.1) - reference;
        assert!(at(30.0) < -1.0 && at(82.0) > -3.0);
        assert!(at(3_000.0) > 3.0 && at(4_000.0) > 1.0);
        assert!(at(7_000.0) < -15.0 && at(12_000.0) < -40.0);
    }

    #[test]
    fn a_loaded_cabinet_replaces_the_built_in_one_without_delay() {
        for rate in [48_000, 96_000] {
            let mut settings = InputEffects::default();
            settings.cabinet.on = true;
            let mut c = InputChain::new(rate);
            c.set(&settings.to_params());
            c.set_cabinet(&[0.5, 0.0, 0.0, 0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
            let later = (rate / 48_000) as usize;
            let out: Vec<f32> = (0..3000)
                .map(|i| c.process(if i == 2000 { 1.0 } else { 0.0 }, 1.0).0)
                .collect();
            assert!(out[..2000].iter().all(|&y| y == 0.0));
            assert!(
                (out[2000] - 0.5 / later as f32).abs() < 1e-2,
                "{}",
                out[2000]
            );
            assert!(out[2000 + 3 * later] > 0.0 && out[2000 + 200].abs() < 1e-3);
            // None again.
            c.set_cabinet(&[]);
            assert_eq!(c.cabinet.1.response.len, 0);
        }
        // Too long or broken: cut, never a panic nor a NaN.
        let mut c = chain(|s| s.cabinet.on = true);
        c.set_cabinet(&[f32::NAN; 3 * MAX_TAPS]);
        assert_eq!(c.process(0.5, 1.0).0, 0.5 * (1.0 - Switch::STEP));
    }

    #[test]
    fn a_cabinet_changes_without_a_click() {
        const BLOCK: usize = 64;
        let ir = |sign: f32| -> Vec<f32> {
            let tap = |i: usize| sign * 0.05 * (-(i as f32) / 40.0).exp();
            (0..500).map(tap).collect()
        };
        let input = |i: usize| 0.3 * (std::f32::consts::TAU * 110.0 * i as f32 / 48_000.0).sin();
        let responses = [vec![], ir(1.0), ir(-1.0)];
        for (from, to) in [(0, 1), (1, 2), (2, 0)] {
            let mut c = chain(|s| s.cabinet.on = true);
            c.set_cabinet(&responses[from]);
            let mut waiting = false;
            let mut out = Vec::new();
            for block in 0..300 {
                waiting |= block == 100;
                if waiting && c.leave_cabinet() {
                    c.set_cabinet(&responses[to]);
                    waiting = false;
                    assert!((104..=106).contains(&block), "{block}");
                }
                out.extend((0..BLOCK).map(|i| c.process(input(block * BLOCK + i), 1.0).0));
            }
            assert!(!waiting);
            // No step larger than those of the sound itself.
            let step = |out: &[f32]| {
                let steps = out.windows(2).map(|y| (y[1] - y[0]).abs());
                steps.fold(0.0, f32::max)
            };
            let steady = step(&out[50 * BLOCK..100 * BLOCK]).max(step(&out[200 * BLOCK..]));
            let change = step(&out[99 * BLOCK..200 * BLOCK]);
            assert!(change < 1.3 * steady, "{from} to {to}: {change} {steady}");
            // Then exactly the new one, at its full level.
            let mut fresh = chain(|s| s.cabinet.on = true);
            fresh.set_cabinet(&responses[to]);
            for (i, y) in out.iter().enumerate() {
                let wanted = fresh.process(input(i), 1.0).0;
                assert!(i < 200 * BLOCK || (y - wanted).abs() < 1e-4, "{i}");
            }
        }
        // Not heard: at once.
        assert!(chain(|_| {}).leave_cabinet());
    }

    #[test]
    fn ready_made_sounds_are_about_as_loud_as_each_other() {
        // Two decaying notes, like a power chord.
        let input = |i: usize| {
            let t = i as f32 / RATE as f32;
            let note = |hz: f32| {
                (1..8).map(move |k| (std::f32::consts::TAU * hz * k as f32 * t).sin() / k as f32)
            };
            0.06 * (-2.0 * t).exp() * note(110.0).chain(note(164.8)).sum::<f32>()
        };
        for &sound in ReadyMade::of(Source::Guitar) {
            let mut c = chain(|s| {
                *s = sound.settings().0;
                s.source = Source::Guitar;
            });
            let y: Vec<f32> = (0..RATE).map(|i| c.process(input(i), 1.0).0).collect();
            let rms = (y.iter().map(|y| y * y).sum::<f32>() / RATE as f32).sqrt();
            let db = 20.0 * rms.log10();
            println!("{}: {db:.1} dBFS", sound.name());
            assert!((-20.0..-14.0).contains(&db), "{sound:?}: {db}");
            assert!(y.iter().all(|y| y.abs() < 1.2), "{sound:?}");
        }
    }

    /// A bass note: decaying partials, the second one as strong as the first, as on the low
    /// strings.
    fn bass_note(hz: f32, i: usize) -> f32 {
        let t = i as f32 / RATE as f32;
        let partials = [1.0, 1.0, 0.5, 0.3, 0.2, 0.15, 0.1, 0.08];
        let sum: f32 = (partials.iter().enumerate())
            .map(|(k, a)| a * (std::f32::consts::TAU * (hz * (k + 1) as f32 * t).fract()).sin())
            .sum();
        0.13 * (-1.5 * t).exp() * sum
    }

    /// Level (dB) of one frequency in `y`.
    fn level_at(y: &[f32], hz: f32) -> f32 {
        let len = y.len() as f64;
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, y) in y.iter().enumerate() {
            let w = std::f64::consts::TAU * f64::from(hz) * i as f64 / RATE as f64;
            // Hann window: neighbours do not leak in.
            let window = 1.0 - (std::f64::consts::TAU * i as f64 / len).cos();
            re += f64::from(*y) * w.cos() * window;
            im += f64::from(*y) * w.sin() * window;
        }
        20.0 * (2.0 * re.hypot(im) / len).max(1e-9).log10() as f32
    }

    #[test]
    fn bass_sounds_are_about_as_loud_as_each_other() {
        for &sound in ReadyMade::of(Source::Bass) {
            let mut c = chain(|s| {
                *s = sound.settings().0;
                s.source = Source::Bass;
            });
            let y: Vec<f32> = (0..RATE)
                .map(|i| c.process(bass_note(55.0, i), 1.0).0)
                .collect();
            let rms = (y.iter().map(|y| y * y).sum::<f32>() / RATE as f32).sqrt();
            let db = 20.0 * rms.log10();
            println!("{}: {db:.1} dBFS", sound.name());
            assert!((-20.0..-14.0).contains(&db), "{sound:?}: {db}");
            assert!(y.iter().all(|y| y.abs() < 1.2), "{sound:?}");
        }
    }

    /// Choosing one after the soundcheck does not change the balance of the band: its sounds
    /// are as loud as `played` alone.
    fn check_loudness(source: Source, played: &[f32]) {
        use crate::loudness::{LoudnessMeter, TARGET_LOUDNESS};
        // As the soundcheck hears it.
        let run = |settings: InputEffects, level: f32| -> f32 {
            let mut c = chain(|s| {
                *s = settings;
                s.source = source;
            });
            let y: Vec<f32> = played.iter().map(|x| c.process(level * x, 1.0).0).collect();
            assert!(y.iter().all(|y| y.abs() < 1.0));
            let mut meter = LoudnessMeter::default();
            for frame in y.chunks(64) {
                meter.feed_loudness(frame.iter().copied());
            }
            meter.measurement().loudness_db.unwrap()
        };
        let plain = run(InputEffects::default(), 0.05);
        // Softer, the compressor brings it up; louder, it holds it back.
        for (more_db, most) in [(-4.0, 3.0), (0.0, 0.5), (2.0, 1.5)] {
            let level = 0.05 * 10f32.powf((TARGET_LOUDNESS + more_db - plain) / 20.0);
            let alone = run(InputEffects::default(), level);
            for &sound in ReadyMade::of(source) {
                let db = run(sound.settings().0, level) - alone;
                println!("{} at {alone:.1} dB: {db:+.1} dB", sound.name());
                assert!(db.abs() < most, "{sound:?} at {alone} dB: {db} dB");
            }
        }
    }

    #[test]
    fn voice_sounds_are_as_loud_as_the_voice_alone() {
        // A low and a high voice: three syllables a second, each vowel after a short "s".
        for pitch in [130.0, 260.0] {
            let mut seed = 1u32;
            let mut phase = 0.0f32;
            let sung: Vec<f32> = (0..4 * RATE)
                .map(|i| {
                    let t = (i % (RATE / 3)) as f32 / RATE as f32;
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    if t < 0.05 {
                        // Differences of noise: mostly highs.
                        let noise = |s: u32| s as f32 / u32::MAX as f32 - 0.5;
                        let next = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        return 0.15 * (noise(next) - noise(seed));
                    }
                    let vibrato = 1.0 + 0.01 * (std::f32::consts::TAU * 5.5 * t).sin();
                    phase = (phase + pitch * vibrato / RATE as f32).fract();
                    let shape = ((t - 0.05) / 0.03)
                        .min((1.0 / 3.0 - t) / 0.08)
                        .clamp(0.0, 1.0);
                    let partials = (1..=(4_000.0 / pitch) as usize).map(|k| {
                        let hz = pitch * k as f32;
                        // Resonances of an "a".
                        let near = |at: f32, wide: f32| 1.0 / (1.0 + ((hz - at) / wide).powi(2));
                        let level = near(750.0, 200.0) + 0.6 * near(1_250.0, 200.0);
                        let level = level + 0.15 * near(2_700.0, 400.0) + 0.3 / k as f32;
                        level * (std::f32::consts::TAU * (phase * k as f32).fract()).sin()
                    });
                    shape * partials.sum::<f32>()
                })
                .collect();
            println!("voice at {pitch} Hz");
            check_loudness(Source::Voice, &sung);
        }
    }

    #[test]
    fn acoustic_sounds_are_as_loud_as_the_guitar_alone() {
        // A chord strummed twice a second: six strings, one after the other.
        let strings = [82.4, 123.5, 164.8, 207.7, 246.9, 329.6];
        let chord = |i: usize| -> f32 {
            let string = |(n, hz): (usize, &f32)| {
                let t = (i % (RATE / 2)) as f32 / RATE as f32 - 0.008 * n as f32;
                if t < 0.0 {
                    return 0.0;
                }
                (1..12)
                    .map(|k| {
                        let k = k as f32;
                        let turn = (hz * k * t).fract();
                        (-(1.0 + 0.6 * k) * t).exp() / k * (std::f32::consts::TAU * turn).sin()
                    })
                    .sum::<f32>()
            };
            strings.iter().enumerate().map(string).sum()
        };
        let chords: Vec<f32> = (0..4 * RATE).map(chord).collect();
        check_loudness(Source::Acoustic, &chords);
    }

    /// Behind a note that is held, the gate is open: the drive must not bring the hiss of
    /// the pickups up to it.
    #[test]
    fn bass_sounds_do_not_hiss_behind_the_notes() {
        for &sound in ReadyMade::of(Source::Bass) {
            let run = |hiss: f32| -> Vec<f32> {
                let mut c = chain(|s| {
                    *s = sound.settings().0;
                    s.source = Source::Bass;
                });
                let mut seed = 1u32;
                (0..RATE * 12 / 5)
                    .map(|i| {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let noise = 3.4 * (seed as f32 / u32::MAX as f32 - 0.5);
                        c.process(bass_note(55.0, i) + hiss * noise, 1.0).0
                    })
                    .skip(2 * RATE)
                    .collect()
            };
            let level =
                |y: &[f32]| 10.0 * (y.iter().map(|y| y * y).sum::<f32>() / y.len() as f32).log10();
            // -72 dBFS, two seconds into the note.
            let (clean, noisy) = (run(0.0), run(0.000_25));
            let hiss: Vec<f32> = clean.iter().zip(&noisy).map(|(a, b)| b - a).collect();
            let under = level(&clean) - level(&hiss);
            println!("{sound:?}: hiss {under:.0} dB under a held note");
            assert!(under > 22.0, "{sound:?}: {under} dB");
        }
    }

    #[test]
    fn driven_sounds_are_silent_between_the_notes() {
        for source in [Source::Guitar, Source::Bass] {
            for &sound in ReadyMade::of(source) {
                let mut settings = sound.settings().0;
                if !settings.drive.on || settings.drive.channel == AmpChannel::Clean {
                    continue;
                }
                settings.source = source;
                let mut c = chain(|s| *s = settings);
                // A note, then the hum of the pickups.
                for i in 0..RATE {
                    c.process(bass_note(110.0, i), 1.0);
                }
                let hum = |i: usize| (std::f32::consts::TAU * (i % 960) as f32 / 960.0).sin();
                let left = (0..RATE)
                    .map(|i| c.process(0.000_6 * hum(i), 1.0).0.abs())
                    .skip(RATE / 2)
                    .fold(0.0, f32::max);
                assert!(left < 1e-4, "{sound:?}: {left}");
            }
        }
    }

    #[test]
    fn sixties_bass_is_round_and_funk_snaps() {
        // Strings (2 kHz) and warmth (250 Hz) of each sound, against its lows.
        let tone = |sound: ReadyMade| {
            let mut c = chain(|s| {
                *s = sound.settings().0;
                s.source = Source::Bass;
            });
            let mut at = |hz| response(&mut c, hz, 0.01);
            let low = at(80.0);
            let tone = (at(250.0) - low, at(2_000.0) - low);
            println!(
                "{}: 250 Hz {:.1} dB, 2 kHz {:.1} dB",
                sound.name(),
                tone.0,
                tone.1
            );
            tone
        };
        let sixties = tone(ReadyMade::BassSixties);
        for other in [
            ReadyMade::BassClean,
            ReadyMade::BassRock,
            ReadyMade::BassPunk,
        ] {
            assert!(sixties.1 < tone(other).1 - 9.0, "darker than {other:?}");
        }
        assert!(sixties.0 > -3.0, "not hollow: {sixties:?}");
        let (clean, funk) = (tone(ReadyMade::BassClean), tone(ReadyMade::BassFunk));
        assert!(funk.0 < clean.0 - 2.0 && funk.1 > clean.1 + 3.0, "{funk:?}");
    }

    #[test]
    fn octaver_plays_the_note_below() {
        // From the low E of a bass to the G of the 12th fret.
        for hz in [41.2, 55.0, 98.0, 146.8, 196.0] {
            let mut c = chain(|s| {
                s.octave.on = true;
                s.octave.dry = 0.0;
                s.octave.sub = 1.0;
            });
            let y: Vec<f32> = (0..RATE)
                .map(|i| c.process(bass_note(hz, i), 1.0).0)
                .collect();
            let y = &y[RATE / 10..RATE * 6 / 10];
            let (below, note) = (level_at(y, hz / 2.0), level_at(y, hz));
            println!("{hz} Hz: octave {below:.1} dB, note {note:.1} dB");
            assert!(
                below > note + 12.0,
                "{hz} Hz: {below} dB, not over {note} dB"
            );
            assert!(below > -30.0, "{hz} Hz: {below} dB");
        }
    }

    #[test]
    fn auto_wah_opens_when_played_harder() {
        // A weak high tone over a note that opens the filter or not.
        let brightness = |level: f32| {
            let mut c = chain(|s| s.wah.on = true);
            let tone =
                |i: usize, hz: f32| (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin();
            let y: Vec<f32> = (0..RATE)
                .map(|i| {
                    c.process(level * (tone(i, 60.0) + 0.1 * tone(i, 1_000.0)), 1.0)
                        .0
                        / level
                })
                .collect();
            level_at(&y[RATE / 2..], 1_000.0)
        };
        let (soft, hard) = (brightness(0.02), brightness(0.35));
        println!("auto-wah: 1 kHz at {soft:.1} dB when soft, {hard:.1} dB when hard");
        assert!(hard > soft + 6.0, "{soft} dB, then {hard} dB");
    }

    #[test]
    fn bass_drive_keeps_the_weight() {
        // Level of a low note, and of the third partial that the drive gives it.
        let run = |source| {
            let mut c = chain(|s| {
                s.source = source;
                s.drive.on = true;
            });
            let y: Vec<f32> = (0..RATE)
                .map(|i| {
                    let phase = (50.0 * i as f32 / RATE as f32).fract();
                    c.process(0.3 * (std::f32::consts::TAU * phase).sin(), 1.0)
                        .0
                })
                .collect();
            let y = &y[RATE / 2..];
            (level_at(y, 50.0), level_at(y, 150.0))
        };
        let (bass, guitar) = (run(Source::Bass), run(Source::Guitar));
        println!("50 Hz note, 3rd partial: bass {bass:?} dB, guitar {guitar:?} dB");
        let played = 20.0 * 0.3f32.log10();
        assert!((bass.0 - played).abs() < 4.0, "as loud as it was: {bass:?}");
        assert!(bass.1 < bass.0 - 10.0, "still that note: {bass:?}");
    }

    /// The attack is not everything: filters can also hold back the body of a low note. The
    /// middle of a soft burst must hardly move, down to the low E.
    #[test]
    fn the_body_of_a_note_is_hardly_late() {
        let bass = [41.2, 55.0, 82.4, 110.0, 220.0, 440.0, 880.0].map(|hz| (hz, 1.5));
        // Some low cut is needed before a guitar distorts, or its chords turn to mud.
        let guitar = [
            (82.4, 3.5),
            (110.0, 2.5),
            (146.8, 1.5),
            (220.0, 1.0),
            (440.0, 1.0),
        ];
        let bass = (ReadyMade::of(Source::Bass).iter())
            .flat_map(|&sound| bass.map(|(hz, most)| (Source::Bass, sound, hz, most)));
        let guitar = (ReadyMade::of(Source::Guitar).iter())
            .flat_map(|&sound| guitar.map(|(hz, most)| (Source::Guitar, sound, hz, most)));
        // From its low E up, without the low cut a driven guitar needs.
        let acoustic = (ReadyMade::of(Source::Acoustic).iter()).flat_map(|&sound| {
            [82.4, 110.0, 146.8, 220.0, 440.0].map(|hz| (Source::Acoustic, sound, hz, 1.0))
        });
        // The low cut every singer uses, under the lowest notes.
        let voice = (ReadyMade::of(Source::Voice).iter()).flat_map(|&sound| {
            [
                (82.4, 3.0),
                (110.0, 2.0),
                (146.8, 1.2),
                (220.0, 1.0),
                (440.0, 1.0),
            ]
            .map(|(hz, most)| (Source::Voice, sound, hz, most))
        });
        let all = bass.chain(guitar).chain(acoustic).chain(voice);
        for (source, sound, hz, most) in all {
            let mut c = chain(|s| {
                *s = sound.settings().0;
                s.source = source;
                // It would cut the start and the end.
                s.gate.on = false;
                // A second guitar and echoes, late on purpose.
                s.chorus.on = false;
                s.delay.on = false;
            });
            let len = (8.0 / hz * RATE as f32).max(2_400.0);
            // Middle of the energy of what goes in and comes out: (sum of times, sum).
            let mut middle = [(0.0f64, 0.0f64); 2];
            for i in 0..24_000 {
                let turn = |cycles: f32| std::f32::consts::TAU * cycles.fract();
                let at = ((i as f32 - 4_000.0) / len).clamp(0.0, 1.0);
                let swell = 0.5 - 0.5 * turn(at).cos();
                let x = 0.02 * swell * turn(hz * i as f32 / RATE as f32).sin();
                let y = c.process(x, 1.0).0;
                for (m, v) in middle.iter_mut().zip([x, y]) {
                    let energy = f64::from(v * v);
                    *m = (m.0 + energy * i as f64, m.1 + energy);
                }
            }
            let [dry, wet] = middle.map(|(times, sum)| times / sum);
            let ms = (wet - dry) * 1000.0 / RATE as f64;
            println!("{sound:?} {hz} Hz: {ms:.2} ms");
            assert!(ms < most, "{sound:?}, {hz} Hz: {ms} ms");
        }
    }

    #[test]
    fn pedal_compresses_only_when_asked() {
        let run = |compress, level| {
            let mut c = chain(|s| {
                s.boost.on = true;
                s.boost.db = 0.0;
                s.boost.compress = compress;
            });
            response(&mut c, 400.0, level)
        };
        assert!(run(0.0, 0.03).abs() < 0.01 && run(0.0, 0.5).abs() < 0.01);
        assert!(run(0.6, 0.03) > run(0.6, 0.5) + 6.0);
    }

    #[test]
    fn chorus_adds_a_moving_second_voice() {
        let mut c = chain(|s| s.chorus.on = true);
        let levels: Vec<f32> = (0..2 * RATE)
            .map(|i| c.process(0.3 * (i as f32 * 0.06).sin(), 1.0).0)
            .collect::<Vec<_>>()
            .chunks(1200)
            .skip(4)
            .map(|b| b.iter().fold(0.0f32, |m, y| m.max(y.abs())))
            .collect();
        let max = levels.iter().copied().fold(0.0, f32::max);
        let min = levels.iter().copied().fold(1.0, f32::min);
        assert!(max > 1.1 * min && max < 0.52, "{min} to {max}");
    }

    #[test]
    fn low_cut_removes_the_rumble_only() {
        let mut c = chain(|s| s.low_cut.on = true);
        assert!(response(&mut c, 30.0, 0.5) < -18.0);
        assert!((response(&mut c, 100.0, 0.5) + 3.0).abs() < 0.3);
        assert!(response(&mut c, 1000.0, 0.5).abs() < 0.1);
    }

    #[test]
    fn each_eq_band_changes_its_own_range() {
        type Turn = fn(&mut Eq);
        let bands: [(Turn, [f32; 3]); 3] = [
            (|e| e.low_db = 6.0, [6.0, 0.0, 0.0]),
            (|e| e.mid_db = -6.0, [0.0, -6.0, 0.0]),
            (|e| e.high_db = 6.0, [0.0, 0.0, 6.0]),
        ];
        for (edit, expected) in bands {
            let mut c = chain(|s| {
                s.eq.on = true;
                edit(&mut s.eq);
            });
            for (hz, db) in [50.0, 1200.0, 16_000.0].into_iter().zip(expected) {
                let got = response(&mut c, hz, 0.1);
                assert!((got - db).abs() < 0.7, "{hz} Hz: {got} dB, not {db}");
            }
        }
    }

    #[test]
    fn compressor_brings_soft_and_loud_closer() {
        let mut c = chain(|s| s.compressor.on = true);
        let (soft, loud) = (response(&mut c, 500.0, 0.03), response(&mut c, 500.0, 0.7));
        assert!(soft > 2.0 && soft < 10.0, "soft notes come up: {soft} dB");
        assert!(loud < soft - 6.0, "loud ones go down: {loud} dB");
        // Its detector hears the voice at the level it is sent.
        let mut c = chain(|s| s.compressor.on = true);
        for _ in 0..RATE {
            c.process(0.02, 10.0);
        }
        assert!(c.compressor.1.reduction_db > 3.0);
    }

    #[test]
    fn echoes_are_on_time_softer_each_time_and_end() {
        let mut c = chain(|s| {
            s.delay = Delay {
                on: true,
                time_ms: 100.0,
                repeat: 0.5,
                mix: 0.4,
                ..Delay::default()
            }
        });
        // Let the change of time settle.
        for _ in 0..2000 {
            c.process(0.001, 1.0);
        }
        for _ in 0..3 * RATE {
            c.process(0.0, 1.0);
        }
        let echoes: Vec<f32> = (0..4 * RATE)
            .map(|i| c.process(if i == 0 { 1.0 } else { 0.0 }, 1.0).1)
            .collect();
        // What remains of the warm-up is far below hearing.
        assert!(echoes[..4800].iter().all(|&y| y.abs() < Echo::SILENCE));
        assert!((echoes[4800] - 0.4).abs() < 1e-4, "{}", echoes[4800]);
        let peak = |at: usize| {
            echoes[at..at + 100]
                .iter()
                .fold(0.0f32, |m, y| m.max(y.abs()))
        };
        assert!(peak(9600) > 0.0 && peak(9600) < 0.5 * peak(4800));
        assert_eq!(echoes.last(), Some(&0.0), "asleep once it has died away");
        // Switched off: what is on its way is heard, then nothing.
        c.process(0.5, 1.0);
        c.set(&InputEffects::default().to_params());
        for _ in 0..4 * RATE {
            c.process(0.5, 1.0);
        }
        assert!(!c.active());
        assert_eq!(c.process(0.5, 1.0), (0.5, 0.0));
    }

    /// What comes before the first echo is not one: it would double the attack.
    #[test]
    fn the_first_note_has_no_false_echo() {
        let mut c = chain(|s| {
            s.delay.on = true;
            s.delay.mix = 1.0;
        });
        for _ in 0..1000 {
            c.process(0.0, 1.0);
        }
        let first = (0..RATE / 2).position(|i| c.process(bass_note(110.0, i), 1.0).1 != 0.0);
        let late = first.unwrap() as f32 / RATE as f32;
        assert!((late - 0.330).abs() < 0.001, "first echo after {late} s");
    }

    #[test]
    fn switching_the_delay_while_playing_does_not_click() {
        let mut settings = InputEffects::default();
        settings.delay = Delay {
            time_ms: 50.0,
            repeat: 0.8,
            mix: 1.0,
            ..settings.delay
        };
        let mut c = InputChain::new(RATE as u32);
        let (mut last, mut jump) = (0.0f32, 0.0f32);
        for i in 0..4 * RATE {
            // Now on, now off, wherever the wave is.
            if i % 12_007 == 0 {
                settings.delay.on = !settings.delay.on;
                c.set(&settings.to_params());
            }
            let x = 0.2 * (std::f32::consts::TAU * (100.0 * i as f32 / RATE as f32).fract()).sin();
            let echo = c.process(x, 1.0).1;
            jump = jump.max((echo - last).abs());
            last = echo;
        }
        // The steepest slope of these waves is 0.0026 per echo that is heard.
        println!("largest step of the echoes: {jump:.4}");
        assert!(jump < 0.02, "{jump}");
    }

    /// An effect that comes back must not play what it heard before it was switched off.
    #[test]
    fn an_effect_that_comes_back_starts_afresh() {
        type Edit = fn(&mut InputEffects);
        let effects: [(&str, Edit); 4] = [
            ("chorus", |s| s.chorus.on = true),
            ("cabinet", |s| s.cabinet.on = true),
            ("own cabinet", |s| s.cabinet.on = true),
            ("octaver", |s| s.octave.on = true),
        ];
        for (name, edit) in effects {
            let mut settings = InputEffects::default();
            edit(&mut settings);
            let mut c = InputChain::new(RATE as u32);
            if name == "own cabinet" {
                c.set_cabinet(&[0.05; 1000]);
            }
            c.set(&settings.to_params());
            for i in 0..RATE {
                c.process(bass_note(110.0, i), 1.0);
            }
            c.set(&settings.switched_off().to_params());
            for _ in 0..RATE {
                c.process(0.0, 1.0);
            }
            c.set(&settings.to_params());
            let heard = (0..RATE / 10).fold(0.0f32, |m, _| m.max(c.process(0.0, 1.0).0.abs()));
            println!("{name}: {heard} heard after it came back");
            assert!(heard < 1e-6, "{name}: {heard}");
        }
    }

    /// A stereo source stays where it is, whatever its level.
    /// Cut in two around the amp, the chain is the same one.
    #[test]
    fn the_two_halves_make_the_whole() {
        let mut whole = chain(|s| {
            guitar(s);
            all_on(s);
        });
        let mut halves = whole.clone();
        for i in 0..20_000 {
            let x = bass_note(110.0, i);
            let fed = halves.before_amp(x, 1.0);
            assert_eq!(whole.process(x, 1.0), halves.after_amp(fed, None));
        }
    }

    /// A captured amp takes the place of the built-in one, and only of it.
    #[test]
    fn a_captured_amp_replaces_the_built_in_one_without_a_click() {
        let mut c = chain(|s| {
            s.source = Source::Guitar;
            s.drive.on = true;
        });
        // A "capture" that only halves the sound, with an offset.
        let mut run = |captured: bool, from: usize| -> Vec<f32> {
            (from..from + RATE / 2)
                .map(|i| {
                    let x = 0.2 * (std::f32::consts::TAU * 200.0 * i as f32 / RATE as f32).sin();
                    let fed = c.before_amp(x, 1.0);
                    // The caller turns it down before taking it away.
                    let level = ((from + RATE / 2 - i) as f32 / 256.0).min(1.0);
                    c.after_amp(fed, captured.then_some(level * (0.5 * fed + 0.1)))
                        .0
                })
                .collect()
        };
        let built_in = run(false, 0);
        let captured = run(true, RATE / 2);
        let back = run(false, RATE);
        let peak = |y: &[f32]| y.iter().fold(0.0f32, |m, y| m.max(y.abs()));
        let end = &captured[RATE / 4..RATE / 2 - 256];
        assert!((peak(end) - 0.1).abs() < 0.003, "{}", peak(end));
        assert!((peak(&back[RATE / 4..]) - peak(&built_in[RATE / 4..])).abs() < 0.01);
        let step = |y: &[f32]| (y.windows(2)).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        let usual = step(&built_in[RATE / 4..]).max(step(end));
        let all: Vec<f32> = [built_in, captured, back].concat();
        assert!(step(&all[1000..]) < 1.5 * usual, "{}", step(&all[1000..]));
    }

    #[test]
    fn stereo_does_not_move() {
        type Edit = fn(&mut InputEffects);
        let effects: [(&str, Edit); 5] = [
            ("gate", |s| s.gate.on = true),
            ("compressor", |s| s.compressor.on = true),
            ("pedal", |s| {
                s.boost.on = true;
                s.boost.compress = 0.6;
            }),
            ("auto-wah", |s| s.wah.on = true),
            ("all but the octaver", |s| {
                s.gate.on = true;
                s.compressor.on = true;
                s.wah.on = true;
                s.eq.on = true;
                s.chorus.on = true;
            }),
        ];
        for (name, edit) in effects {
            let (mut left, mut right) = (chain(edit), chain(edit));
            for i in 0..3 * RATE {
                // More on the left; dies away through the threshold of the gate.
                let x = bass_note(110.0, i) * (-2.0 * i as f32 / RATE as f32).exp();
                let [l, r] = InputChain::process_pair(&mut left, &mut right, [x, 0.25 * x], 1.0);
                let moved = (r.0 - 0.25 * l.0).abs();
                assert!(moved <= 1e-5 * l.0.abs().max(0.01), "{name}: {l:?} {r:?}");
            }
        }
        // The octave is the same on both sides, never one against the other.
        let octave = |s: &mut InputEffects| {
            s.octave.on = true;
            s.octave.dry = 0.0;
        };
        let (mut left, mut right) = (chain(octave), chain(octave));
        for i in 0..RATE {
            let x = [bass_note(110.0, i), 0.5 * bass_note(110.0, i + 30)];
            let [l, r] = InputChain::process_pair(&mut left, &mut right, x, 1.0);
            // Past the fade that switches it on.
            assert!(i < 1000 || l.0 == r.0, "{l:?} {r:?}");
        }
    }

    #[test]
    fn eq_bands_follow_the_instrument() {
        for (source, hz) in [
            (Source::Voice, 1_200.0),
            (Source::Guitar, 750.0),
            (Source::Bass, 500.0),
            (Source::Acoustic, 700.0),
        ] {
            let mut c = chain(|s| {
                s.source = source;
                s.eq = Eq {
                    on: true,
                    mid_db: 6.0,
                    ..Eq::default()
                }
            });
            assert!((response(&mut c, hz, 0.1) - 6.0).abs() < 0.2, "{source:?}");
        }
    }

    #[test]
    fn delay_follows_the_tempo() {
        let mut d = Delay::default();
        assert_eq!(d.effective_ms(Some(500.0)), 330.0, "free");
        for (sync, ms) in [
            (DelaySync::Quarter, 500.0),
            (DelaySync::DottedEighth, 375.0),
            (DelaySync::Eighth, 250.0),
        ] {
            d.sync = sync;
            assert_eq!(d.effective_ms(Some(500.0)), ms);
            assert_eq!(d.effective_ms(None), 330.0, "tempo unknown");
        }
        d.sync = DelaySync::Quarter;
        assert_eq!(d.effective_ms(Some(3000.0)), 1500.0, "20 BPM");
        for bad in [f32::NAN, f32::INFINITY, 0.0, -5.0] {
            assert_eq!(d.effective_ms(Some(bad)), 330.0);
        }
    }

    #[test]
    fn switching_and_turning_knobs_never_clicks_or_blows_up() {
        let mut c = InputChain::new(44_100);
        let mut last = 0.0f32;
        for i in 0..20 * 441 {
            if i % 441 == 0 {
                let mut s = InputEffects::default();
                all_on(&mut s);
                let turn = (i / 441) as f32 / 20.0;
                s.low_cut.hz = 40.0 + 200.0 * turn;
                s.eq.mid_db = 12.0 * turn - 6.0;
                s.delay.time_ms = 50.0 + 400.0 * turn;
                let s = if i / 441 % 5 == 4 {
                    s.switched_off()
                } else {
                    s
                };
                c.set(&s.to_params());
            }
            let x = 0.3 * (std::f32::consts::TAU * 200.0 * i as f32 / 44_100.0).sin();
            let (y, echo) = c.process(x, 1.0);
            assert!((y - last).abs() < 0.12, "click at {i}: {last} -> {y}");
            assert!(echo.abs() < 1.0);
            last = y;
        }
    }

    #[test]
    fn bad_samples_and_settings_are_harmless() {
        for instrument in [guitar, bass] {
            let mut c = chain(|s| {
                all_on(s);
                instrument(s);
            });
            for x in [f32::NAN, f32::INFINITY, -1e30] {
                let (y, echo) = c.process(x, 1.0);
                assert!(y.is_finite() && echo.is_finite());
            }
            c.set(&[f32::NAN; InputEffects::PARAMS]);
            c.set(&[1e30; InputEffects::PARAMS]);
            for i in 0..2 * RATE {
                let (y, echo) = c.process(if i % 100 < 50 { 1.0 } else { -1.0 }, 1.0);
                assert!(y.abs() < 500.0 && echo.abs() < 1000.0, "{y} {echo}");
            }
        }
    }
}
