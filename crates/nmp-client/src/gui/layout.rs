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
    Send,
    Hear,
    Stats,
    Diagnosis,
    Troubleshooting,
}

impl Card {
    pub const ALL: [Card; 7] = [
        Card::Session,
        Card::Audio,
        Card::Send,
        Card::Hear,
        Card::Stats,
        Card::Diagnosis,
        Card::Troubleshooting,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Card::Session => "session",
            Card::Audio => "audio",
            Card::Send => "send",
            Card::Hear => "hear",
            Card::Stats => "stats",
            Card::Diagnosis => "diagnosis",
            Card::Troubleshooting => "troubleshooting",
        }
    }

    pub fn from_key(key: &str) -> Option<Card> {
        Card::ALL.into_iter().find(|c| c.key() == key)
    }

    pub fn title(self) -> &'static str {
        match self {
            Card::Session => "Session",
            Card::Audio => "Audio interface",
            Card::Send => "You send",
            Card::Hear => "You hear",
            Card::Stats => "Link & dropouts",
            Card::Diagnosis => "Latency diagnosis",
            Card::Troubleshooting => "Troubleshooting",
        }
    }

    /// The view that shows this card.
    pub fn view(self) -> View {
        match self {
            Card::Session | Card::Audio | Card::Send | Card::Hear => View::Setup,
            Card::Stats | Card::Diagnosis | Card::Troubleshooting => View::Diagnostics,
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
            left: keys(&[Card::Session, Card::Audio]),
            right: keys(&[Card::Send, Card::Hear]),
            wide: keys(&[Card::Stats, Card::Diagnosis, Card::Troubleshooting]),
            collapsed: Vec::new(),
        }
    }
}

impl CardLayout {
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
        // Session dropped after Audio (slot 2 of the left column, counted before the move).
        l.move_card(Card::Session, Zone::Left, 2);
        assert_eq!(l.cards(Zone::Left), [Card::Audio, Card::Session]);
        l.move_card(Card::Session, Zone::Right, 0);
        assert_eq!(
            l.cards(Zone::Right),
            [Card::Session, Card::Send, Card::Hear]
        );
        assert_eq!(l.zone_of(Card::Session), Some(Zone::Right));
        assert_eq!(l.cards(Zone::Left), [Card::Audio]);
        l.move_card(Card::Hear, Zone::Wide, 99);
        assert_eq!(l.cards(Zone::Wide).last(), Some(&Card::Hear));
    }

    #[test]
    fn saved_layouts_are_repaired() {
        let l: CardLayout = serde_json::from_str(
            r#"{"left":["send","future-card","send"],"right":[],"wide":["stats"],
                "collapsed":["stats","nope","stats"]}"#,
        )
        .unwrap();
        let l = l.sanitized();
        let mut all: Vec<Card> = Zone::ALL.iter().flat_map(|&z| l.cards(z)).collect();
        assert_eq!(all.len(), Card::ALL.len());
        all.dedup();
        assert_eq!(all.len(), Card::ALL.len(), "every card once");
        assert_eq!(l.cards(Zone::Left)[0], Card::Session);
        assert!(l.cards(Zone::Left).contains(&Card::Send));
        assert!(l.is_collapsed(Card::Stats));
        assert_eq!(l.collapsed, ["stats"]);
    }

    #[test]
    fn a_layout_saved_by_v0_8_keeps_the_cards_that_still_exist() {
        // One page then: the levels were one card; the mixer and the soundcheck too.
        let l: CardLayout = serde_json::from_str(
            r#"{"left":["audio","session"],"right":["levels","troubleshooting"],
                "wide":["mixer","soundcheck","stats","diagnosis"],"collapsed":["mixer"]}"#,
        )
        .unwrap();
        let l = l.sanitized();
        assert_eq!(l.cards(Zone::Left), [Card::Audio, Card::Session]);
        assert_eq!(
            l.cards(Zone::Right),
            [Card::Send, Card::Hear, Card::Troubleshooting]
        );
        assert_eq!(l.cards(Zone::Wide), [Card::Stats, Card::Diagnosis]);
        assert!(l.collapsed.is_empty());
    }
}
