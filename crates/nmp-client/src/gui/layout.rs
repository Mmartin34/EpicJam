//! Arrangement of the client window's cards, chosen by the user: in each view, two
//! columns at the top (side by side on a wide window) then full-width cards, any card
//! folded to its title. Saved with the settings, so it belongs to whoever uses this
//! computer. One arrangement holds the cards of every view; a view draws its own.
//!
//! Cards are stored by key (strings): a settings file written by a newer client with
//! more cards still loads, unknown keys are dropped and missing cards get their default
//! place.

use super::View;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Card {
    Session,
    Audio,
    Quality,
    Stats,
    Test,
    Diagnosis,
    Troubleshooting,
}

impl Card {
    pub const ALL: [Card; 7] = [
        Card::Session,
        Card::Audio,
        Card::Quality,
        Card::Stats,
        Card::Test,
        Card::Diagnosis,
        Card::Troubleshooting,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Card::Session => "session",
            Card::Audio => "audio",
            Card::Quality => "quality",
            Card::Stats => "stats",
            Card::Test => "test",
            Card::Diagnosis => "diagnosis",
            Card::Troubleshooting => "troubleshooting",
        }
    }

    pub fn from_key(key: &str) -> Option<Card> {
        Card::ALL.into_iter().find(|c| c.key() == key)
    }

    pub fn title(self) -> &'static str {
        match self {
            Card::Session => t!("card.server"),
            Card::Audio => t!("card.audio"),
            Card::Quality => t!("card.quality"),
            Card::Stats => t!("card.stats"),
            Card::Test => t!("card.test"),
            Card::Diagnosis => t!("card.diagnosis"),
            Card::Troubleshooting => t!("card.troubleshooting"),
        }
    }

    /// The view that shows this card.
    pub fn view(self) -> View {
        match self {
            Card::Session | Card::Audio | Card::Quality => View::Setup,
            Card::Stats | Card::Test | Card::Diagnosis | Card::Troubleshooting => View::Diagnostics,
        }
    }
}

/// Where a card sits: one of the two top columns, or the full-width list below them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Left,
    Right,
    Wide,
}

impl Zone {
    pub const ALL: [Zone; 3] = [Zone::Left, Zone::Right, Zone::Wide];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CardLayout {
    left: Vec<String>,
    right: Vec<String>,
    wide: Vec<String>,
    collapsed: Vec<String>,
}

impl Default for CardLayout {
    fn default() -> Self {
        let keys = |cards: &[Card]| cards.iter().map(|c| c.key().to_owned()).collect();
        Self {
            left: keys(&[Card::Session]),
            right: keys(&[Card::Audio]),
            wide: keys(&[
                Card::Quality,
                Card::Stats,
                Card::Test,
                Card::Diagnosis,
                Card::Troubleshooting,
            ]),
            collapsed: Vec::new(),
        }
    }
}

impl CardLayout {
    /// Arrangement of a version whose "You send" and "You hear" were cards of Setup: they
    /// often were a whole column. Without them it would stay empty: the default places then,
    /// with the same cards folded.
    pub fn without_the_levels(self) -> Self {
        let layout = self.sanitized();
        let empty = |zone| layout.cards(zone).is_empty();
        if empty(Zone::Left) || empty(Zone::Right) {
            return Self {
                collapsed: layout.collapsed,
                ..Self::default()
            };
        }
        layout
    }

    /// Arrangement of a version whose connection quality was under the server by default,
    /// which left a hole beside it: at its new place, unless the musician moved the cards.
    pub fn with_the_quality_below(self) -> Self {
        let mut layout = self.sanitized();
        if layout.cards(Zone::Left) == [Card::Session, Card::Quality]
            && layout.cards(Zone::Right) == [Card::Audio]
        {
            layout.move_card(Card::Quality, Zone::Wide, 0);
        }
        layout
    }

    /// Every card exactly once: unknown and repeated keys dropped, missing cards put
    /// back in their default zone (after the cards they follow by default).
    pub fn sanitized(mut self) -> Self {
        let mut seen = Vec::new();
        for zone in Zone::ALL {
            self.list_mut(zone).retain(|k| match Card::from_key(k) {
                Some(c) if !seen.contains(&c) => {
                    seen.push(c);
                    true
                }
                _ => false,
            });
        }
        let default = CardLayout::default();
        for zone in Zone::ALL {
            for (i, key) in default.list(zone).iter().enumerate() {
                let card = Card::from_key(key).expect("default keys are known");
                if !seen.contains(&card) {
                    let list = self.list_mut(zone);
                    list.insert(i.min(list.len()), key.clone());
                    seen.push(card);
                }
            }
        }
        let mut folded = Vec::new();
        self.collapsed.retain(|k| match Card::from_key(k) {
            Some(c) if !folded.contains(&c) => {
                folded.push(c);
                true
            }
            _ => false,
        });
        self
    }

    fn list(&self, zone: Zone) -> &Vec<String> {
        match zone {
            Zone::Left => &self.left,
            Zone::Right => &self.right,
            Zone::Wide => &self.wide,
        }
    }

    fn list_mut(&mut self, zone: Zone) -> &mut Vec<String> {
        match zone {
            Zone::Left => &mut self.left,
            Zone::Right => &mut self.right,
            Zone::Wide => &mut self.wide,
        }
    }

    /// Cards of `zone`, in order.
    pub fn cards(&self, zone: Zone) -> Vec<Card> {
        self.list(zone)
            .iter()
            .filter_map(|k| Card::from_key(k))
            .collect()
    }

    pub fn zone_of(&self, card: Card) -> Option<Zone> {
        Zone::ALL
            .into_iter()
            .find(|&z| self.list(z).iter().any(|k| k == card.key()))
    }

    pub fn is_collapsed(&self, card: Card) -> bool {
        self.collapsed.iter().any(|k| k == card.key())
    }

    pub fn set_collapsed(&mut self, card: Card, collapsed: bool) {
        self.collapsed.retain(|k| k != card.key());
        if collapsed {
            self.collapsed.push(card.key().to_owned());
        }
    }

    /// Moves `card` so that it ends at position `index` of `zone`, `index` counted in
    /// the zone as it is before the move (the slot the user dropped it on).
    pub fn move_card(&mut self, card: Card, zone: Zone, index: usize) {
        let mut index = index;
        if let Some(from) = self.zone_of(card) {
            let list = self.list_mut(from);
            let pos = list
                .iter()
                .position(|k| k == card.key())
                .expect("card found");
            list.remove(pos);
            if from == zone && pos < index {
                index -= 1;
            }
        }
        let list = self.list_mut(zone);
        list.insert(index.min(list.len()), card.key().to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_a_card_within_and_across_zones() {
        let mut l = CardLayout::default();
        l.move_card(Card::Quality, Zone::Left, 1);
        // Server dropped after Quality (slot 2 of the left column, counted before the move).
        l.move_card(Card::Session, Zone::Left, 2);
        assert_eq!(l.cards(Zone::Left), [Card::Quality, Card::Session]);
        l.move_card(Card::Session, Zone::Right, 0);
        assert_eq!(l.cards(Zone::Right), [Card::Session, Card::Audio]);
        assert_eq!(l.zone_of(Card::Session), Some(Zone::Right));
        assert_eq!(l.cards(Zone::Left), [Card::Quality]);
        l.move_card(Card::Audio, Zone::Wide, 99);
        assert_eq!(l.cards(Zone::Wide).last(), Some(&Card::Audio));
    }

    #[test]
    fn saved_layouts_are_repaired() {
        let l: CardLayout = serde_json::from_str(
            r#"{"left":["audio","future-card","audio"],"right":[],"wide":["stats"],
                "collapsed":["stats","nope","stats"]}"#,
        )
        .unwrap();
        let l = l.sanitized();
        let mut all: Vec<Card> = Zone::ALL.iter().flat_map(|&z| l.cards(z)).collect();
        assert_eq!(all.len(), Card::ALL.len());
        all.dedup();
        assert_eq!(all.len(), Card::ALL.len(), "every card once");
        assert_eq!(l.cards(Zone::Left)[0], Card::Session);
        assert!(l.cards(Zone::Left).contains(&Card::Audio));
        assert!(l.is_collapsed(Card::Stats));
        assert_eq!(l.collapsed, ["stats"]);
    }

    #[test]
    fn a_layout_saved_with_the_level_cards_leaves_no_empty_column() {
        let saved = |json: &str| {
            let l: CardLayout = serde_json::from_str(json).unwrap();
            l.without_the_levels()
        };
        // Never touched, but a card folded.
        let l = saved(
            r#"{"left":["session","audio"],"right":["send","hear"],
                "wide":["stats","diagnosis","troubleshooting"],"collapsed":["stats","send"]}"#,
        );
        assert_eq!(l.collapsed, ["stats"]);
        assert_eq!(
            CardLayout {
                collapsed: Vec::new(),
                ..l
            },
            CardLayout::default()
        );
        // Arranged by the musician: kept.
        let l = saved(r#"{"left":["audio","send"],"right":["session","hear"],"wide":["stats"]}"#);
        assert_eq!(l.cards(Zone::Right), [Card::Session]);
        assert_eq!(l.cards(Zone::Left), [Card::Audio]);
        assert_eq!(l.cards(Zone::Wide)[0], Card::Quality);
    }

    #[test]
    fn the_quality_goes_below_unless_the_cards_were_moved() {
        let saved = |json: &str| {
            let l: CardLayout = serde_json::from_str(json).unwrap();
            l.with_the_quality_below()
        };
        let wide = r#""wide":["stats","test","diagnosis","troubleshooting"]"#;
        let l = saved(&format!(
            r#"{{"left":["session","quality"],"right":["audio"],{wide}}}"#
        ));
        assert_eq!(l, CardLayout::default());
        let l = saved(&format!(
            r#"{{"left":["session"],"right":["audio","quality"],{wide}}}"#
        ));
        assert_eq!(l.cards(Zone::Right), [Card::Audio, Card::Quality]);
    }
}
