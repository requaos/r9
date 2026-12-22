//! Mahjongg solitaire: the 144-tile set, layered layouts and the
//! freedom/matching rules of Harvey's `sys/src/cmd/games/mahjongg`.

use crate::rng::Rng;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum Tile {
    Character(u8),
    Bamboo(u8),
    Circle(u8),
    Wind(u8),
    Dragon(u8),
    Flower(u8),
    Season(u8),
}

impl Tile {
    pub fn matches(self, other: Tile) -> bool {
        use Tile::*;
        match (self, other) {
            (Flower(_), Flower(_)) | (Season(_), Season(_)) => true,
            (a, b) => a == b,
        }
    }

    pub fn label(self) -> String {
        use Tile::*;
        match self {
            Character(n) => format!("{n}C"),
            Bamboo(n) => format!("{n}B"),
            Circle(n) => format!("{n}O"),
            Wind(n) => format!("W{}", n + 1),
            Dragon(n) => format!("D{}", n + 1),
            Flower(n) => format!("F{}", n + 1),
            Season(n) => format!("S{}", n + 1),
        }
    }
}

pub fn full_set() -> Vec<Tile> {
    let mut tiles = Vec::with_capacity(144);
    for rank in 1..=9 {
        for _ in 0..4 {
            tiles.push(Tile::Character(rank));
            tiles.push(Tile::Bamboo(rank));
            tiles.push(Tile::Circle(rank));
        }
    }
    for wind in 0..4 {
        for _ in 0..4 {
            tiles.push(Tile::Wind(wind));
        }
    }
    for dragon in 0..3 {
        for _ in 0..4 {
            tiles.push(Tile::Dragon(dragon));
        }
    }
    for flower in 0..4 {
        tiles.push(Tile::Flower(flower));
        tiles.push(Tile::Season(flower));
    }
    tiles
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Slot {
    pub x: i32,
    pub y: i32,
    pub layer: i32,
}

/// Build a rectangular layout `cols` by `rows` with `levels` pyramid
/// layers, in half-tile coordinates.
pub fn rectangular_layout(cols: i32, rows: i32, levels: i32) -> Vec<Slot> {
    let mut slots = Vec::new();
    for layer in 0..levels {
        let inset = layer * 2;
        let c0 = inset;
        let c1 = cols - inset;
        let r0 = inset;
        let r1 = rows - inset;
        if c0 >= c1 || r0 >= r1 {
            break;
        }
        for row in r0..r1 {
            for col in c0..c1 {
                slots.push(Slot { x: col * 2, y: row * 2, layer });
            }
        }
    }
    slots
}

/// Harvey's default layout file.
pub const DEFAULT_LAYOUT: &str = "/sys/games/lib/mahjongg/layouts/default.layout";
/// Embedded copy of Harvey's default layout for systems without `/sys/games/lib/mahjongg`.
const EMBEDDED_DEFAULT_LAYOUT: &str = include_str!("../../../../../games/lib/mahjongg/layouts/default.layout");

/// Rows of quarter-tile cells per layer in a layout file (`Ly`).
const LAYOUT_LY: usize = 16;

/// Harvey's `parse`: a kmahjongg layout, 16 lines per layer, where `1`
/// marks a tile's top-left quarter; other lines (the header) are skipped.
pub fn parse_layout(text: &str) -> Vec<Slot> {
    let mut slots = Vec::new();
    let (mut y, mut depth) = (0usize, 0i32);
    for line in text.lines() {
        if !line.starts_with(['.', '1', '2', '3', '4']) {
            continue;
        }
        for (x, c) in line.chars().enumerate() {
            if c == '1' {
                slots.push(Slot { x: x as i32, y: y as i32, layer: depth });
            }
        }
        y = (y + 1) % LAYOUT_LY;
        if y == 0 {
            depth += 1;
        }
    }
    slots
}

/// The classic 144-tile turtle: a 12-wide base of rows 12, 8, 10, 12, 12,
/// 10, 8, 12 with one tile off the left and two off the right, then 6x6,
/// 4x4 and 2x2 layers and a single cap.
pub fn classic_layout() -> Vec<Slot> {
    let mut slots = Vec::new();
    for (row, n) in [12, 8, 10, 12, 12, 10, 8, 12].into_iter().enumerate() {
        let x0 = 2 + (12 - n);
        for i in 0..n {
            slots.push(Slot { x: x0 + 2 * i, y: 2 * row as i32, layer: 0 });
        }
    }
    for x in [0, 26, 28] {
        slots.push(Slot { x, y: 7, layer: 0 });
    }
    for (layer, n) in [(1, 6), (2, 4), (3, 2)] {
        let (x0, y0) = (2 + (12 - n), 7 - (n - 1));
        for row in 0..n {
            for col in 0..n {
                slots.push(Slot { x: x0 + 2 * col, y: y0 + 2 * row, layer });
            }
        }
    }
    slots.push(Slot { x: 13, y: 7, layer: 4 });
    slots
}

/// The layout Harvey starts with: its layout file when present, else
/// [`classic_layout`].
pub fn harvey_layout(path: Option<&str>) -> Vec<Slot> {
    std::fs::read_to_string(path.unwrap_or(DEFAULT_LAYOUT))
        .ok()
        .map(|text| parse_layout(&text))
        .filter(|slots| slots.len() == 144)
        .or_else(|| {
            let slots = parse_layout(EMBEDDED_DEFAULT_LAYOUT);
            (slots.len() == 144).then_some(slots)
        })
        .unwrap_or_else(classic_layout)
}

/// A one-layer outline of 168 tiles.
pub fn turtle_layout() -> Vec<Slot> {
    let mut slots = Vec::new();
    let rows = [
        "  ################  ",
        " ################## ",
        "####################",
        "####################",
        "####################",
        "####################",
        "####################",
        " ################## ",
        "  ################  ",
    ];
    for (y, line) in rows.iter().enumerate() {
        for (x, ch) in line.chars().enumerate() {
            if ch == '#' {
                slots.push(Slot { x: x as i32 * 2, y: y as i32 * 2, layer: 0 });
            }
        }
    }
    slots
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Board {
    pub slots: Vec<Slot>,
    pub tiles: Vec<Option<Tile>>,
    pub selected: Option<usize>,
    pub removed: Vec<usize>,
    history: Vec<(usize, usize, Tile, Tile)>,
    pub matches: u32,
}

impl Board {
    pub fn new(layout: Vec<Slot>, seed: u64) -> Self {
        let mut deck = full_set();
        let mut rng = Rng::new(seed);
        rng.shuffle(&mut deck);
        let count = layout.len() & !1;
        let mut slots = layout;
        slots.truncate(count);
        while deck.len() < count {
            deck.extend(full_set());
        }
        deck.truncate(count);
        let tiles = deck.into_iter().map(Some).collect();
        Self { slots, tiles, selected: None, removed: Vec::new(), history: Vec::new(), matches: 0 }
    }

    pub fn len(&self) -> usize {
        self.tiles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn remaining(&self) -> usize {
        self.tiles.iter().filter(|tile| tile.is_some()).count()
    }

    pub fn tile(&self, index: usize) -> Option<Tile> {
        self.tiles.get(index).copied().flatten()
    }

    pub fn is_removed(&self, index: usize) -> bool {
        self.tiles.get(index).is_some_and(|tile| tile.is_none())
    }

    fn occupied(&self, index: usize) -> Option<Slot> {
        self.tile(index).map(|_| self.slots[index])
    }

    /// A tile is free when nothing rests on it and at least one of its
    /// sides is open.
    pub fn is_free(&self, index: usize) -> bool {
        let Some(slot) = self.occupied(index) else { return false };
        let mut left_blocked = false;
        let mut right_blocked = false;
        for (other, candidate) in self.slots.iter().enumerate() {
            if other == index || self.tile(other).is_none() {
                continue;
            }
            if candidate.layer > slot.layer
                && (candidate.x - slot.x).abs() < 2
                && (candidate.y - slot.y).abs() < 2
            {
                return false;
            }
            if candidate.layer == slot.layer && (candidate.y - slot.y).abs() < 2 {
                if candidate.x == slot.x - 2 {
                    left_blocked = true;
                }
                if candidate.x == slot.x + 2 {
                    right_blocked = true;
                }
            }
        }
        !(left_blocked && right_blocked)
    }

    pub fn select(&mut self, index: usize) -> SelectOutcome {
        let Some(tile) = self.tile(index) else {
            return SelectOutcome::Ignored;
        };
        if !self.is_free(index) {
            return SelectOutcome::Blocked;
        }
        let Some(first) = self.selected else {
            self.selected = Some(index);
            return SelectOutcome::Selected;
        };
        if first == index {
            self.selected = None;
            return SelectOutcome::Deselected;
        }
        let Some(other) = self.tile(first) else {
            self.selected = Some(index);
            return SelectOutcome::Selected;
        };
        if other.matches(tile) {
            self.tiles[first] = None;
            self.tiles[index] = None;
            self.removed.push(first);
            self.removed.push(index);
            self.history.push((first, index, other, tile));
            self.matches += 1;
            self.selected = None;
            if self.remaining() == 0 {
                SelectOutcome::Won
            } else {
                SelectOutcome::Matched
            }
        } else {
            self.selected = Some(index);
            SelectOutcome::Mismatched
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some((first, second, a, b)) = self.history.pop() else { return false };
        self.tiles[first] = Some(a);
        self.tiles[second] = Some(b);
        self.removed.retain(|index| *index != first && *index != second);
        self.matches = self.matches.saturating_sub(1);
        self.selected = None;
        true
    }

    pub fn shuffle_remaining(&mut self, seed: u64) {
        let mut rng = Rng::new(seed);
        let mut live: Vec<usize> =
            (0..self.tiles.len()).filter(|index| self.tiles[*index].is_some()).collect();
        let mut values: Vec<Tile> =
            live.iter().filter_map(|index| self.tiles[*index]).collect();
        rng.shuffle(&mut live);
        rng.shuffle(&mut values);
        for index in 0..self.tiles.len() {
            if self.tiles[index].is_some() {
                self.tiles[index] = None;
            }
        }
        for (index, value) in live.into_iter().zip(values) {
            self.tiles[index] = Some(value);
        }
        self.selected = None;
    }

    /// Find any currently playable pair.
    pub fn hint(&self) -> Option<(usize, usize)> {
        let free: Vec<usize> = (0..self.len()).filter(|index| self.is_free(*index)).collect();
        for (i, first) in free.iter().enumerate() {
            for second in free.iter().skip(i + 1) {
                if self.tile(*first).is_some_and(|a| self.tile(*second).is_some_and(|b| a.matches(b)))
                {
                    return Some((*first, *second));
                }
            }
        }
        None
    }

    pub fn is_deadlocked(&self) -> bool {
        self.remaining() > 0 && self.hint().is_none()
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SelectOutcome {
    Selected,
    Deselected,
    Matched,
    Mismatched,
    Won,
    Blocked,
    Ignored,
}

#[cfg(test)]
mod tests {
    use super::{
        Board, SelectOutcome, Tile, full_set, rectangular_layout, turtle_layout,
    };

    #[test]
    fn the_set_has_144_tiles_in_the_classic_counts() {
        let set = full_set();
        assert_eq!(set.len(), 144);
        assert_eq!(set.iter().filter(|tile| matches!(tile, Tile::Character(_))).count(), 36);
        assert_eq!(set.iter().filter(|tile| matches!(tile, Tile::Flower(_))).count(), 4);
        assert_eq!(set.iter().filter(|tile| matches!(tile, Tile::Season(_))).count(), 4);
        assert!(Tile::Flower(0).matches(Tile::Flower(3)));
        assert!(Tile::Season(1).matches(Tile::Season(2)));
        assert!(!Tile::Flower(0).matches(Tile::Season(0)));
        assert!(Tile::Wind(2).matches(Tile::Wind(2)));
        assert_eq!(Tile::Character(7).label(), "7C");
    }

    #[test]
    fn layouts_have_even_slot_counts() {
        assert_eq!(turtle_layout().len() % 2, 0);
        let pyramid = rectangular_layout(8, 8, 2);
        assert!(!pyramid.is_empty());
        assert_eq!(pyramid.len() % 2, 0);
    }

    #[test]
    fn matching_pair_removes_both_and_undo_restores() {
        let mut board = Board::new(
            vec![
                super::Slot { x: 0, y: 0, layer: 0 },
                super::Slot { x: 2, y: 0, layer: 0 },
            ],
            1,
        );
        board.tiles = vec![Some(Tile::Character(1)), Some(Tile::Character(1))];
        assert_eq!(board.select(0), SelectOutcome::Selected);
        assert_eq!(board.select(1), SelectOutcome::Won);
        assert_eq!(board.remaining(), 0);
        assert!(board.undo());
        assert_eq!(board.remaining(), 2);
    }

    #[test]
    fn a_covering_tile_blocks_and_edges_free() {
        let mut board = Board::new(
            vec![
                super::Slot { x: 0, y: 0, layer: 1 },
                super::Slot { x: 0, y: 0, layer: 0 },
                super::Slot { x: 2, y: 0, layer: 0 },
            ],
            2,
        );
        board.tiles = vec![Some(Tile::Wind(0)), Some(Tile::Wind(0)), Some(Tile::Dragon(0))];
        assert!(board.is_free(0));
        assert!(!board.is_free(1));
        assert_eq!(board.select(1), SelectOutcome::Blocked);
    }

    #[test]
    fn mismatched_selection_moves_to_the_second_tile() {
        let mut board = Board::new(rectangular_layout(2, 2, 1), 4);
        board.tiles = vec![
            Some(Tile::Character(1)),
            Some(Tile::Character(2)),
            Some(Tile::Bamboo(1)),
            Some(Tile::Bamboo(2)),
        ];
        assert_eq!(board.select(0), SelectOutcome::Selected);
        assert_eq!(board.select(1), SelectOutcome::Mismatched);
        assert_eq!(board.selected, Some(1));
    }

    #[test]
    fn shuffle_preserves_the_multiset_of_live_tiles() {
        let mut board = Board::new(turtle_layout(), 8);
        let before: Vec<Tile> = board.tiles.iter().flatten().copied().collect();
        board.shuffle_remaining(99);
        let mut after: Vec<Tile> = board.tiles.iter().flatten().copied().collect();
        let mut before = before;
        before.sort();
        after.sort();
        assert_eq!(before, after);
        assert!(board.remaining() > 0);
    }
}
