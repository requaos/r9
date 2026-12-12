//! The memory-card game from Harvey's `sys/src/games/memo.c`.

use crate::rng::Rng;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CardState {
    FaceDown,
    FaceUp,
    Matched,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Card {
    pub symbol: u8,
    pub state: CardState,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Memo {
    pub cards: Vec<Card>,
    pub cols: i32,
    pub rows: i32,
    pub moves: u32,
    pub matches: u32,
    pub first: Option<usize>,
    pub second: Option<usize>,
    pub seed: u64,
}

impl Memo {
    pub fn new(pairs: usize, cols: i32, seed: u64) -> Self {
        let pairs = pairs.max(1);
        let mut rng = Rng::new(seed);
        let mut symbols: Vec<u8> = (0..pairs).map(|i| (i % 26) as u8).collect();
        symbols.extend_from_slice(&symbols.clone());
        rng.shuffle(&mut symbols);
        let cards: Vec<Card> = symbols
            .into_iter()
            .map(|symbol| Card { symbol, state: CardState::FaceDown })
            .collect();
        let cols = cols.max(1);
        let rows = (cards.len() as i32 + cols - 1) / cols;
        Self { cards, cols, rows, moves: 0, matches: 0, first: None, second: None, seed }
    }

    pub fn len(&self) -> usize {
        self.cards.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cards.is_empty()
    }

    pub fn visible(&self, index: usize) -> Option<u8> {
        self.cards.get(index).and_then(|card| match card.state {
            CardState::FaceDown => None,
            _ => Some(card.symbol),
        })
    }

    pub fn is_complete(&self) -> bool {
        self.cards.iter().all(|card| card.state == CardState::Matched)
    }

    /// Flip a card.  Returns whether the flip was accepted.
    pub fn flip(&mut self, index: usize) -> bool {
        if index >= self.cards.len() || self.second.is_some() {
            return false;
        }
        if self.cards[index].state != CardState::FaceDown {
            return false;
        }
        self.cards[index].state = CardState::FaceUp;
        match self.first {
            None => {
                self.first = Some(index);
            }
            Some(first) => {
                if first == index {
                    self.cards[index].state = CardState::FaceDown;
                    return false;
                }
                self.second = Some(index);
                self.moves += 1;
                if self.cards[first].symbol == self.cards[index].symbol {
                    self.cards[first].state = CardState::Matched;
                    self.cards[index].state = CardState::Matched;
                    self.first = None;
                    self.second = None;
                    self.matches += 1;
                }
            }
        }
        true
    }

    /// Hide a mismatched pair; a matched pair resolves itself in `flip`.
    pub fn resolve(&mut self) -> bool {
        let (Some(first), Some(second)) = (self.first, self.second) else { return false };
        self.cards[first].state = CardState::FaceDown;
        self.cards[second].state = CardState::FaceDown;
        self.first = None;
        self.second = None;
        true
    }

    pub fn restart(&mut self) {
        let mut rng = Rng::new(self.seed ^ 0x5EED);
        let mut symbols: Vec<u8> = self.cards.iter().map(|card| card.symbol).collect();
        rng.shuffle(&mut symbols);
        for (card, symbol) in self.cards.iter_mut().zip(symbols) {
            card.symbol = symbol;
            card.state = CardState::FaceDown;
        }
        self.moves = 0;
        self.matches = 0;
        self.first = None;
        self.second = None;
    }

    pub fn score(&self) -> i32 {
        if self.moves == 0 {
            return 0;
        }
        let pairs = (self.cards.len() / 2) as i32;
        (pairs * 100 - self.moves as i32 * 10).max(0)
    }
}

#[cfg(test)]
mod tests {
    use super::{CardState, Memo};

    #[test]
    fn deck_is_two_of_each_symbol_and_deterministic() {
        let cards: Vec<u8> = {
            let m = Memo::new(8, 4, 7);
            m.cards.iter().map(|card| card.symbol).collect()
        };
        let same: Vec<u8> = {
            let m = Memo::new(8, 4, 7);
            m.cards.iter().map(|card| card.symbol).collect()
        };
        assert_eq!(cards, same);
        let mut counts = [0u8; 26];
        for symbol in cards {
            counts[symbol as usize] += 1;
        }
        assert!(counts.iter().all(|count| *count == 0 || *count == 2));
        assert_eq!(Memo::new(8, 4, 7).rows, 4);
    }

    #[test]
    fn matching_pair_scores_and_mismatch_needs_resolution() {
        let mut memo = Memo::new(2, 2, 1);
        memo.cards[0].symbol = 3;
        memo.cards[1].symbol = 4;
        memo.cards[2].symbol = 4;
        memo.cards[3].symbol = 3;
        assert!(memo.flip(1));
        assert!(memo.flip(2));
        assert_eq!(memo.matches, 1);
        assert_eq!(memo.cards[1].state, CardState::Matched);
        assert!(memo.flip(0));
        assert!(memo.flip(3));
        assert_eq_states(&memo);
        assert!(memo.is_complete());
        assert_eq!(memo.moves, 2);
        assert_eq!(memo.score(), 180);
    }

    fn assert_eq_states(memo: &Memo) {
        assert_eq!(memo.matches, 2);
    }

    #[test]
    fn mismatched_cards_flip_back_only_on_resolve() {
        let mut memo = Memo::new(2, 2, 2);
        memo.cards[0].symbol = 1;
        memo.cards[1].symbol = 2;
        assert!(memo.flip(0));
        assert!(memo.flip(1));
        assert_eq!(memo.visible(0), Some(1));
        assert_eq!(memo.visible(1), Some(2));
        assert!(!memo.flip(2));
        assert!(memo.resolve());
        assert_eq!(memo.visible(0), None);
        assert_eq!(memo.visible(1), None);
    }

    #[test]
    fn cannot_flip_an_already_visible_card() {
        let mut memo = Memo::new(2, 2, 3);
        assert!(memo.flip(0));
        assert!(!memo.flip(0));
        assert_eq!(memo.visible(0), Some(memo.cards[0].symbol));
    }

    #[test]
    fn restart_reshuffles_and_clears_progress() {
        let mut memo = Memo::new(4, 4, 4);
        memo.flip(0);
        memo.flip(1);
        memo.resolve();
        memo.restart();
        assert_eq!(memo.moves, 0);
        assert!(memo.cards.iter().all(|card| card.state == CardState::FaceDown));
    }
}
