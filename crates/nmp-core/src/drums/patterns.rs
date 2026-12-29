//! How a style is written: grooves and fills in a meter, as step grids (see [`super::styles`]).
//!
//! A line is one bar of one piece, one character per step. The number of steps in a beat
//! gives the notes: 4 are sixteenths, 3 are triplets (shuffle and swing) or the eighths of
//! a compound meter (6/8, 12/8), 6 are the sixteenths of the latter. See [`hit`] for the
//! characters. `?` and `y` are left to chance, so a bar is rarely played twice alike.

use super::kit::Piece;
use serde::{Deserialize, Serialize};

pub type Line = (Piece, &'static str);

/// Time signature. A beat is what the foot taps and what the tempo counts: a dotted
/// quarter note (three eighths) in 6/8 and 12/8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Meter {
    #[default]
    #[serde(rename = "4/4")]
    FourFour,
    #[serde(rename = "3/4")]
    ThreeFour,
    #[serde(rename = "6/8")]
    SixEight,
    #[serde(rename = "12/8")]
    TwelveEight,
}

impl Meter {
    /// In the order of the menu.
    pub const ALL: [Self; 4] = [
        Self::FourFour,
        Self::ThreeFour,
        Self::SixEight,
        Self::TwelveEight,
    ];

    /// Beats of a bar.
    pub const fn beats(self) -> u8 {
        match self {
            Self::FourFour | Self::TwelveEight => 4,
            Self::ThreeFour => 3,
            Self::SixEight => 2,
        }
    }
}

/// A two-bar phrase: the second bar answers the first.
pub struct Phrase {
    pub a: &'static [Line],
    /// Only what changes in the second bar: these lines replace those of the same pieces.
    pub b: &'static [Line],
}

/// One way of playing a style.
pub struct Groove {
    pub name: &'static str,
    pub verse: Phrase,
    pub chorus: Phrase,
}

impl Groove {
    /// `verse` and `chorus`: first bar, then the changes of the second one.
    pub const fn new(
        name: &'static str,
        verse: [&'static [Line]; 2],
        chorus: [&'static [Line]; 2],
    ) -> Self {
        Self {
            name,
            verse: Phrase {
                a: verse[0],
                b: verse[1],
            },
            chorus: Phrase {
                a: chorus[0],
                b: chorus[1],
            },
        }
    }

    /// Beats in three (shuffle, swing, compound meter): its fills must be so too.
    pub fn in_triplets(&self, meter: Meter) -> bool {
        in_triplets(self.verse.a, meter)
    }
}

/// Replaces the end of a bar, from `from` (in beats from its start).
pub struct Fill {
    pub from: f32,
    pub lines: &'static [Line],
}

impl Fill {
    pub fn in_triplets(&self, meter: Meter) -> bool {
        in_triplets(self.lines, meter)
    }
}

fn in_triplets(lines: &[Line], meter: Meter) -> bool {
    let steps = |l: &Line| l.1.len() / meter.beats() as usize;
    lines.first().is_some_and(|l| steps(l).is_multiple_of(3))
}

/// What a style plays in one meter.
#[derive(Clone, Copy)]
pub struct Bars {
    /// The first one is the plainest: it starts the song.
    pub grooves: &'static [Groove],
    pub fills: &'static [Fill],
}

pub struct StyleBook {
    pub name: &'static str,
    /// In 4/4, which every style has; the other meters are in `Style::bars`.
    pub four_four: Bars,
    /// Velocity of the crash that ends a fill.
    pub crash: f32,
    /// Level of the style: a light touch must still be heard among the others.
    pub level: f32,
    /// How far behind the beat the snare sits (ms).
    pub laid_back_ms: f32,
}

/// A step: `(velocity, probability)`, `None` for a rest.
pub fn hit(step: u8) -> Option<(f32, f32)> {
    match step {
        b'X' => Some((0.92, 1.0)),
        b'x' => Some((0.70, 1.0)),
        b'o' => Some((0.50, 1.0)),
        // Ghost note.
        b'g' => Some((0.28, 1.0)),
        // Ghost note, or nothing.
        b'?' => Some((0.28, 0.45)),
        // Played now and then.
        b'y' => Some((0.65, 0.4)),
        _ => None,
    }
}
