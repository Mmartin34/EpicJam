//! The styles of the drum machine and their grooves.

mod compound;
mod loud;
mod pop;
mod roots;
mod waltz;
mod world;

use super::patterns::{Bars, Fill, Meter, StyleBook};
use serde::{Deserialize, Serialize};

/// 4/4 fills of the grooves whose style has none in their own grid.
pub fn spare_fills(triplets: bool) -> &'static [Fill] {
    if triplets {
        roots::BLUES.four_four.fills
    } else {
        pop::POP.four_four.fills
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Style {
    #[default]
    Rock,
    Punk,
    Metal,
    Pop,
    Ballad,
    Disco,
    Funk,
    Soul,
    HipHop,
    Blues,
    Jazz,
    Country,
    Reggae,
    BossaNova,
}

impl Style {
    /// In the order of the menu.
    pub const ALL: [Self; 14] = [
        Self::Rock,
        Self::Punk,
        Self::Metal,
        Self::Pop,
        Self::Ballad,
        Self::Disco,
        Self::Funk,
        Self::Soul,
        Self::HipHop,
        Self::Blues,
        Self::Jazz,
        Self::Country,
        Self::Reggae,
        Self::BossaNova,
    ];

    pub fn book(self) -> &'static StyleBook {
        match self {
            Self::Rock => &loud::ROCK,
            Self::Punk => &loud::PUNK,
            Self::Metal => &loud::METAL,
            Self::Pop => &pop::POP,
            Self::Ballad => &pop::BALLAD,
            Self::Disco => &pop::DISCO,
            Self::Funk => &pop::FUNK,
            Self::Soul => &pop::SOUL,
            Self::HipHop => &pop::HIP_HOP,
            Self::Blues => &roots::BLUES,
            Self::Jazz => &roots::JAZZ,
            Self::Country => &roots::COUNTRY,
            Self::Reggae => &world::REGGAE,
            Self::BossaNova => &world::BOSSA_NOVA,
        }
    }

    /// What the style plays in this meter; `None` where nobody would play it.
    pub fn bars(self, meter: Meter) -> Option<Bars> {
        match meter {
            Meter::FourFour => Some(self.book().four_four),
            Meter::ThreeFour => waltz::three_four(self),
            Meter::SixEight => compound::six_eight(self),
            Meter::TwelveEight => compound::twelve_eight(self),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::patterns::{hit, Line};
    use super::*;
    use crate::drums::Piece;

    /// Every style in every meter it has.
    fn all() -> impl Iterator<Item = (Style, Meter, Bars)> {
        Style::ALL
            .into_iter()
            .flat_map(|s| Meter::ALL.map(|m| (s, m)))
            .filter_map(|(s, m)| Some((s, m, s.bars(m)?)))
    }

    #[test]
    fn every_line_is_a_readable_bar() {
        let check = |at: &str, lines: &[Line], meter: Meter, steps: usize| {
            for (piece, line) in lines {
                let bar = steps * meter.beats() as usize;
                assert_eq!(line.len(), bar, "{at}: {piece:?} {line}");
                for s in line.bytes() {
                    assert!(s == b'.' || hit(s).is_some(), "{at}: {piece:?} {line}");
                }
            }
        };
        // Steps of a beat: the lines of a groove or fill all have the same.
        let steps = |lines: &[Line], meter: Meter| {
            let n = lines[0].1.len() / meter.beats() as usize;
            let compound = matches!(meter, Meter::SixEight | Meter::TwelveEight);
            assert!(n == 3 || n == if compound { 6 } else { 4 }, "{lines:?}");
            n
        };
        for (style, meter, bars) in all() {
            let enough = if meter == Meter::FourFour { 4 } else { 2 };
            assert!(bars.grooves.len() >= enough, "{style:?} {meter:?}");
            for g in bars.grooves {
                let at = format!("{style:?} {meter:?} / {}", g.name);
                let steps = steps(g.verse.a, meter);
                for p in [&g.verse, &g.chorus] {
                    check(&at, p.a, meter, steps);
                    check(&at, p.b, meter, steps);
                    let has = |piece| p.a.iter().any(|l| l.0 == piece);
                    assert!(has(Piece::Kick), "{at}: no kick");
                    assert!(has(Piece::Snare) || has(Piece::SideStick), "{at}: no snare");
                }
                let grid = g.in_triplets(meter);
                let own = bars.fills.iter().any(|f| f.in_triplets(meter) == grid);
                assert!(own || meter == Meter::FourFour, "{at}: no fill on its grid");
            }
            for f in bars.fills {
                let at = format!("{style:?} {meter:?} fill");
                check(&at, f.lines, meter, steps(f.lines, meter));
                for (piece, line) in f.lines {
                    let first = line.bytes().position(|s| s != b'.').unwrap();
                    let beat = (first * meter.beats() as usize) as f32 / line.len() as f32;
                    assert!(beat >= f.from, "{at}: {piece:?} {line} starts too early");
                }
            }
        }
    }

    #[test]
    fn grooves_of_a_style_have_their_own_name_and_notes() {
        for (style, meter, bars) in all() {
            let g = bars.grooves;
            for (i, a) in g.iter().enumerate() {
                for b in &g[i + 1..] {
                    assert_ne!(a.name, b.name, "{style:?} {meter:?}");
                    assert_ne!(a.verse.a, b.verse.a, "{style:?}: {} = {}", a.name, b.name);
                }
            }
        }
    }
}
