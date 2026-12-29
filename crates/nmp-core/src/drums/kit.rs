//! A drum kit: recorded hits of each piece, by velocity layer.
//!
//! The kit is one mono 48 kHz recording holding every hit, plus a text index:
//!
//! ```text
//! mix <piece> <level> <pan>                              # peak level of a hard hit, -1..+1
//! hit <piece> <velocity layer> <start> <length> <gain>   # samples; gain evens the hits out
//! ```

/// Pieces a pattern can play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Piece {
    Kick,
    Snare,
    /// Stick laid across the snare, hitting its rim.
    SideStick,
    HatClosed,
    /// Hi-hat closed with the foot.
    HatPedal,
    HatOpen,
    Ride,
    RideBell,
    Crash,
    TomHigh,
    TomMid,
    TomLow,
    /// Brush stirred on the snare head.
    Sweep,
}

pub const PIECES: usize = 13;

impl Piece {
    pub const ALL: [Self; PIECES] = [
        Self::Kick,
        Self::Snare,
        Self::SideStick,
        Self::HatClosed,
        Self::HatPedal,
        Self::HatOpen,
        Self::Ride,
        Self::RideBell,
        Self::Crash,
        Self::TomHigh,
        Self::TomMid,
        Self::TomLow,
        Self::Sweep,
    ];

    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "kick" => Self::Kick,
            "snare" => Self::Snare,
            "side" => Self::SideStick,
            "hat" => Self::HatClosed,
            "pedal" => Self::HatPedal,
            "open" => Self::HatOpen,
            "ride" => Self::Ride,
            "bell" => Self::RideBell,
            "crash" => Self::Crash,
            "tomhigh" => Self::TomHigh,
            "tommid" => Self::TomMid,
            "tomlow" => Self::TomLow,
            "sweep" => Self::Sweep,
            _ => return None,
        })
    }

    /// Played instead when the kit does not have the piece.
    fn fallback(self) -> Option<Self> {
        match self {
            Self::SideStick => Some(Self::Snare),
            Self::RideBell => Some(Self::Ride),
            _ => None,
        }
    }
}

/// One recorded hit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub start: usize,
    pub len: usize,
    pub gain: f32,
}

#[derive(Debug, Clone, Default)]
struct PieceHits {
    level: f32,
    pan: f32,
    /// From the softest to the hardest.
    layers: Vec<Vec<Hit>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KitError {
    /// Unreadable index line (1-based).
    Line(usize),
    /// A hit outside the recording, or a layer without a hit.
    Hit(usize),
    /// Kick, snare and closed hi-hat are the least a kit must have.
    MissingPiece,
}

impl std::fmt::Display for KitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Line(n) => write!(f, "drum kit index: line {n} is not valid"),
            Self::Hit(n) => write!(f, "drum kit index: line {n} is not a usable hit"),
            Self::MissingPiece => write!(f, "drum kit without kick, snare or hi-hat"),
        }
    }
}

impl std::error::Error for KitError {}

#[derive(Debug, Clone)]
pub struct DrumKit {
    pcm: Vec<i16>,
    pieces: [PieceHits; PIECES],
}

impl DrumKit {
    /// Builds a kit from its recording and its index (see the module documentation).
    pub fn new(pcm: Vec<i16>, index: &str) -> Result<Self, KitError> {
        let mut pieces: [PieceHits; PIECES] = Default::default();
        for (i, line) in index.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let bad = KitError::Line(i + 1);
            let mut words = line.split_whitespace();
            let kind = words.next().ok_or(bad)?;
            let piece = words.next().and_then(Piece::from_name).ok_or(bad)?;
            let p = &mut pieces[piece as usize];
            let mut number = || -> Result<f32, KitError> {
                let n: f32 = words.next().and_then(|w| w.parse().ok()).ok_or(bad)?;
                if n.is_finite() {
                    Ok(n)
                } else {
                    Err(bad)
                }
            };
            match kind {
                "mix" => {
                    p.level = number()?.clamp(0.0, 2.0);
                    p.pan = number()?.clamp(-1.0, 1.0);
                }
                "hit" => {
                    let layer = number()? as usize;
                    // Whole sample positions: exact in an f32 only up to 2^24.
                    let mut position = || -> Result<usize, KitError> {
                        words.next().and_then(|w| w.parse().ok()).ok_or(bad)
                    };
                    let (start, len) = (position()?, position()?);
                    let gain: f32 = words.next().and_then(|w| w.parse().ok()).ok_or(bad)?;
                    let inside = start.checked_add(len).is_some_and(|end| end <= pcm.len());
                    // Layers come in order: a new one is the next.
                    if !inside || len == 0 || !gain.is_finite() || layer > p.layers.len() {
                        return Err(KitError::Hit(i + 1));
                    }
                    if layer == p.layers.len() {
                        p.layers.push(Vec::new());
                    }
                    p.layers[layer].push(Hit { start, len, gain });
                }
                _ => return Err(bad),
            }
        }
        let has = |p: Piece| !pieces[p as usize].layers.is_empty();
        if ![Piece::Kick, Piece::Snare, Piece::HatClosed]
            .into_iter()
            .all(has)
        {
            return Err(KitError::MissingPiece);
        }
        Ok(Self { pcm, pieces })
    }

    pub fn has(&self, piece: Piece) -> bool {
        !self.pieces[piece as usize].layers.is_empty()
    }

    /// The piece really played for `piece` (`None`: this kit leaves it out).
    pub fn resolve(&self, piece: Piece) -> Option<Piece> {
        if self.has(piece) {
            return Some(piece);
        }
        piece.fallback().filter(|&p| self.has(p))
    }

    /// Hits of the layer matching `velocity` (0..=1); the piece must exist.
    pub fn hits(&self, piece: Piece, velocity: f32) -> &[Hit] {
        let layers = &self.pieces[piece as usize].layers;
        let i = (velocity.clamp(0.0, 1.0) * layers.len() as f32) as usize;
        layers
            .get(i.min(layers.len().saturating_sub(1)))
            .map_or(&[], Vec::as_slice)
    }

    /// Left and right gains of a hit of `piece` at `velocity`.
    pub fn gains(&self, piece: Piece, velocity: f32) -> [f32; 2] {
        let p = &self.pieces[piece as usize];
        // Ear-like dynamics: half the velocity is about 9 dB softer.
        let g = p.level * velocity.clamp(0.0, 1.0).powf(1.5);
        [g * (1.0 - p.pan).min(1.0), g * (1.0 + p.pan).min(1.0)]
    }

    pub fn samples(&self, hit: Hit) -> &[i16] {
        &self.pcm[hit.start..hit.start + hit.len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDEX: &str = "# comment\nmix kick 0.9 0\nhit kick 0 0 10 1\nhit kick 1 10 10 1\n\
                         mix snare 0.8 -0.5\nhit snare 0 20 5 0.5\nmix hat 0.3 0.3\nhit hat 0 25 5 1\n";

    #[test]
    fn velocity_chooses_the_layer_and_the_level() {
        let kit = DrumKit::new(vec![0; 30], INDEX).unwrap();
        assert_eq!(kit.hits(Piece::Kick, 0.2)[0].start, 0);
        assert_eq!(kit.hits(Piece::Kick, 0.9)[0].start, 10);
        assert_eq!(kit.hits(Piece::Kick, 1.0)[0].start, 10);
        assert_eq!(kit.gains(Piece::Kick, 1.0), [0.9, 0.9]);
        let [l, r] = kit.gains(Piece::Snare, 1.0);
        assert!((l - 0.8).abs() < 1e-6 && (r - 0.4).abs() < 1e-6);
        assert!(kit.gains(Piece::Kick, 0.5)[0] < 0.4);
    }

    #[test]
    fn missing_pieces_fall_back_or_are_left_out() {
        let kit = DrumKit::new(vec![0; 30], INDEX).unwrap();
        assert_eq!(kit.resolve(Piece::SideStick), Some(Piece::Snare));
        assert_eq!(kit.resolve(Piece::Sweep), None);
        assert_eq!(kit.resolve(Piece::RideBell), None);
    }

    #[test]
    fn wrong_indexes_are_refused() {
        let new = |extra: &str| DrumKit::new(vec![0; 30], &format!("{INDEX}{extra}")).err();
        assert_eq!(new("hit kick 1 25 6 1"), Some(KitError::Hit(9)));
        assert_eq!(new("hit kick 3 0 5 1"), Some(KitError::Hit(9)));
        assert_eq!(new("hit gong 0 0 5 1"), Some(KitError::Line(9)));
        assert_eq!(new("mix kick loud 0"), Some(KitError::Line(9)));
        assert_eq!(
            DrumKit::new(vec![0; 30], "").err(),
            Some(KitError::MissingPiece)
        );
    }
}
