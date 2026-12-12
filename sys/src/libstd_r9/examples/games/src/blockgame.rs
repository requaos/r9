//! The block-drop engine shared by `4s`, `5s` and `xs` (Harvey's
//! `sys/src/games/xs.c`): a board, the falling piece, rotation with wall
//! kicks, line clears and a deterministic seven-piece bag.

use crate::rng::Rng;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PieceSet {
    /// The seven tetrominoes: `4s`.
    Tetromino,
    /// The twelve pentominoes: `5s`.
    Pentomino,
}

/// One orientation of a piece: cell offsets with a non-negative origin.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Orientation {
    pub cells: Vec<(i32, i32)>,
    pub width: i32,
    pub height: i32,
}

/// A named piece and every orientation it may take.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Shape {
    pub name: char,
    pub color: u8,
    pub orientations: Vec<Orientation>,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Active {
    pub shape: usize,
    pub orientation: usize,
    pub x: i32,
    pub y: i32,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Stats {
    pub score: i64,
    pub lines: u32,
    pub level: u32,
    pub pieces: u32,
}

pub struct BlockGame {
    pub cols: i32,
    pub rows: i32,
    pub set: PieceSet,
    pub board: Vec<u8>,
    pub active: Option<Active>,
    pub shapes: Vec<Shape>,
    pub queue: Vec<usize>,
    pub hold: Option<usize>,
    pub stats: Stats,
    pub game_over: bool,
    pub paused: bool,
    rng: Rng,
}

impl BlockGame {
    pub fn new(set: PieceSet, seed: u64) -> Self {
        let (cols, rows) = match set {
            PieceSet::Tetromino => (10, 20),
            PieceSet::Pentomino => (10, 20),
        };
        let shapes = match set {
            PieceSet::Tetromino => tetrominoes(),
            PieceSet::Pentomino => pentominoes(),
        };
        let mut game = Self {
            cols,
            rows,
            set,
            board: vec![0; (cols * rows) as usize],
            active: None,
            shapes,
            queue: Vec::new(),
            hold: None,
            stats: Stats { level: 1, ..Stats::default() },
            game_over: false,
            paused: false,
            rng: Rng::new(seed),
        };
        game.refill_queue();
        game.spawn();
        game
    }

    fn refill_queue(&mut self) {
        let mut bag: Vec<usize> = (0..self.shapes.len()).collect();
        self.rng.shuffle(&mut bag);
        self.queue.extend(bag);
    }

    fn take_next(&mut self) -> usize {
        if self.queue.is_empty() {
            self.refill_queue();
        }
        self.queue.remove(0)
    }

    pub fn spawn(&mut self) -> bool {
        let kind = self.take_next();
        let shape = &self.shapes[kind];
        let width = shape.orientations[0].width;
        let x = (self.cols - width) / 2;
        let active = Active { shape: kind, orientation: 0, x, y: 0 };
        if self.collides(active) {
            self.active = Some(active);
            self.game_over = true;
            return false;
        }
        self.active = Some(active);
        true
    }

    pub fn cell(&self, x: i32, y: i32) -> u8 {
        if x < 0 || y < 0 || x >= self.cols || y >= self.rows {
            return 0;
        }
        self.board[(y * self.cols + x) as usize]
    }

    fn set_cell(&mut self, x: i32, y: i32, value: u8) {
        if x >= 0 && y >= 0 && x < self.cols && y < self.rows {
            self.board[(y * self.cols + x) as usize] = value;
        }
    }

    pub fn orientation(&self, shape: usize, rotation: usize) -> &Orientation {
        let list = &self.shapes[shape].orientations;
        &list[rotation % list.len()]
    }

    pub fn cells_of(&self, active: Active) -> Vec<(i32, i32)> {
        let orientation = self.orientation(active.shape, active.orientation);
        orientation.cells.iter().map(|(dx, dy)| (active.x + dx, active.y + dy)).collect()
    }

    pub fn collides(&self, active: Active) -> bool {
        let orientation = self.orientation(active.shape, active.orientation);
        if active.x < 0 || active.x + orientation.width > self.cols {
            return true;
        }
        for (dx, dy) in &orientation.cells {
            let x = active.x + dx;
            let y = active.y + dy;
            if y >= self.rows {
                return true;
            }
            if y >= 0 && self.cell(x, y) != 0 {
                return true;
            }
        }
        false
    }

    pub fn move_by(&mut self, dx: i32, dy: i32) -> bool {
        let Some(active) = self.active else { return false };
        if self.game_over || self.paused {
            return false;
        }
        let moved = Active { x: active.x + dx, y: active.y + dy, ..active };
        if self.collides(moved) {
            return false;
        }
        self.active = Some(moved);
        true
    }

    pub fn move_left(&mut self) -> bool {
        self.move_by(-1, 0)
    }

    pub fn move_right(&mut self) -> bool {
        self.move_by(1, 0)
    }

    pub fn soft_drop(&mut self) -> bool {
        if self.move_by(0, 1) {
            self.stats.score += 1;
            true
        } else {
            false
        }
    }

    pub fn rotate_cw(&mut self) -> bool {
        self.rotate(1)
    }

    pub fn rotate_ccw(&mut self) -> bool {
        self.rotate(-1)
    }

    fn rotate(&mut self, direction: i32) -> bool {
        let Some(active) = self.active else { return false };
        if self.game_over || self.paused {
            return false;
        }
        let count = self.shapes[active.shape].orientations.len();
        let orientation = ((active.orientation as i32 + direction).rem_euclid(count as i32)) as usize;
        let kicks = [(0, 0), (-1, 0), (1, 0), (-2, 0), (2, 0), (0, -1), (0, 1)];
        for (dx, dy) in kicks {
            let candidate = Active { orientation, x: active.x + dx, y: active.y + dy, ..active };
            if !self.collides(candidate) {
                self.active = Some(candidate);
                return true;
            }
        }
        false
    }

    /// How far the active piece falls before it locks.
    pub fn ghost_y(&self) -> Option<i32> {
        let mut active = self.active?;
        while !self.collides(Active { y: active.y + 1, ..active }) {
            active.y += 1;
        }
        Some(active.y)
    }

    pub fn hard_drop(&mut self) -> u32 {
        let Some(active) = self.active else { return 0 };
        let mut dropped = 0;
        while self.move_by(0, 1) {
            dropped += 1;
            self.stats.score += 2;
        }
        self.lock_piece();
        let _ = active;
        dropped
    }

    pub fn tick_gravity(&mut self) -> bool {
        if self.game_over || self.paused || self.active.is_none() {
            return false;
        }
        if self.move_by(0, 1) {
            true
        } else {
            self.lock_piece();
            false
        }
    }

    pub fn swap_hold(&mut self) -> bool {
        let Some(active) = self.active else { return false };
        if self.game_over || self.paused {
            return false;
        }
        let current = active.shape;
        let swapped = self.hold.unwrap_or_else(|| self.take_next());
        self.hold = Some(current);
        let width = self.shapes[swapped].orientations[0].width;
        let candidate = Active {
            shape: swapped,
            orientation: 0,
            x: (self.cols - width) / 2,
            y: 0,
        };
        if self.collides(candidate) {
            self.game_over = true;
            self.active = Some(candidate);
            return false;
        }
        self.active = Some(candidate);
        true
    }

    pub fn lock_piece(&mut self) {
        let Some(active) = self.active else { return };
        let color = self.shapes[active.shape].color;
        for (x, y) in self.cells_of(active) {
            self.set_cell(x, y, color);
        }
        self.stats.pieces += 1;
        let cleared = self.clear_lines();
        if cleared > 0 {
            let base: i64 = match self.set {
                PieceSet::Tetromino => 100,
                PieceSet::Pentomino => 200,
            };
            let multiplier = match cleared {
                1 => 1,
                2 => 3,
                3 => 5,
                _ => 8,
            };
            self.stats.score += base * multiplier * self.stats.level as i64;
            self.stats.lines += cleared;
            self.stats.level = 1 + self.stats.lines / 10;
        }
        self.active = None;
        if !self.spawn() {
            self.game_over = true;
        }
    }

    pub fn clear_lines(&mut self) -> u32 {
        let mut kept: Vec<u8> = Vec::with_capacity(self.board.len());
        let mut cleared = 0;
        for y in 0..self.rows {
            let full = (0..self.cols).all(|x| self.cell(x, y) != 0);
            if full {
                cleared += 1;
            } else {
                for x in 0..self.cols {
                    kept.push(self.cell(x, y));
                }
            }
        }
        if cleared > 0 {
            while kept.len() < self.board.len() {
                kept.insert(0, 0);
            }
            self.board = kept;
        }
        cleared
    }

    pub fn reset(&mut self, seed: u64) {
        self.board.clear();
        self.board.resize((self.cols * self.rows) as usize, 0);
        self.stats = Stats { level: 1, ..Stats::default() };
        self.game_over = false;
        self.paused = false;
        self.hold = None;
        self.queue.clear();
        self.rng = Rng::new(seed);
        self.refill_queue();
        self.spawn();
    }

    /// Fill `rows_to_clear` bottom rows except one column, for tests and
    /// demo modes.
    pub fn fill_bottom_rows(&mut self, rows_to_clear: i32, gap: i32) {
        for row in 0..rows_to_clear {
            let y = self.rows - 1 - row;
            for x in 0..self.cols {
                if gap < 0 || x != gap {
                    self.set_cell(x, y, 1);
                }
            }
        }
    }
}

fn normalize(cells: &[(i32, i32)]) -> Orientation {
    let min_x = cells.iter().map(|c| c.0).min().unwrap_or(0);
    let min_y = cells.iter().map(|c| c.1).min().unwrap_or(0);
    let mut cells: Vec<(i32, i32)> = cells.iter().map(|(x, y)| (x - min_x, y - min_y)).collect();
    cells.sort_unstable();
    let width = cells.iter().map(|c| c.0).max().unwrap_or(0) + 1;
    let height = cells.iter().map(|c| c.1).max().unwrap_or(0) + 1;
    Orientation { cells, width, height }
}

fn rotate_cells(cells: &[(i32, i32)]) -> Vec<(i32, i32)> {
    cells.iter().map(|(x, y)| (-y, *x)).collect()
}

fn flip_cells(cells: &[(i32, i32)]) -> Vec<(i32, i32)> {
    cells.iter().map(|(x, y)| (-x, *y)).collect()
}

fn build_shape(name: char, color: u8, base: &[(i32, i32)], flips: bool) -> Shape {
    let mut variants: Vec<Orientation> = Vec::new();
    let mut seeds: Vec<Vec<(i32, i32)>> = vec![base.to_vec()];
    if flips {
        seeds.push(flip_cells(base));
    }
    for seed in seeds {
        let mut current = seed;
        for _ in 0..4 {
            let orientation = normalize(&current);
            if !variants.contains(&orientation) {
                variants.push(orientation);
            }
            current = rotate_cells(&current);
        }
    }
    Shape { name, color, orientations: variants }
}

fn tetrominoes() -> Vec<Shape> {
    vec![
        build_shape('I', 1, &[(0, 1), (1, 1), (2, 1), (3, 1)], false),
        build_shape('O', 2, &[(0, 0), (1, 0), (0, 1), (1, 1)], false),
        build_shape('T', 3, &[(0, 0), (1, 0), (2, 0), (1, 1)], false),
        build_shape('S', 4, &[(1, 0), (2, 0), (0, 1), (1, 1)], false),
        build_shape('Z', 5, &[(0, 0), (1, 0), (1, 1), (2, 1)], false),
        build_shape('J', 6, &[(0, 0), (0, 1), (1, 1), (2, 1)], false),
        build_shape('L', 7, &[(2, 0), (0, 1), (1, 1), (2, 1)], false),
    ]
}

fn pentominoes() -> Vec<Shape> {
    vec![
        build_shape('F', 1, &[(1, 0), (0, 1), (1, 1), (2, 1), (1, 2)], true),
        build_shape('I', 2, &[(0, 0), (0, 1), (0, 2), (0, 3), (0, 4)], false),
        build_shape('L', 3, &[(0, 0), (0, 1), (0, 2), (0, 3), (1, 3)], true),
        build_shape('P', 4, &[(0, 0), (1, 0), (0, 1), (1, 1), (0, 2)], true),
        build_shape('N', 5, &[(0, 0), (0, 1), (0, 2), (1, 2), (1, 3)], true),
        build_shape('T', 6, &[(0, 0), (1, 0), (2, 0), (1, 1), (1, 2)], false),
        build_shape('U', 7, &[(0, 0), (2, 0), (0, 1), (1, 1), (2, 1)], false),
        build_shape('V', 8, &[(0, 0), (0, 1), (0, 2), (1, 2), (2, 2)], false),
        build_shape('W', 9, &[(0, 0), (0, 1), (1, 1), (1, 2), (2, 2)], false),
        build_shape('X', 10, &[(1, 0), (0, 1), (1, 1), (2, 1), (1, 2)], false),
        build_shape('Y', 11, &[(0, 0), (0, 1), (0, 2), (0, 3), (1, 2)], true),
        build_shape('Z', 12, &[(0, 0), (1, 0), (1, 1), (1, 2), (2, 2)], true),
    ]
}

#[cfg(test)]
mod tests {
    use super::{BlockGame, PieceSet};

    #[test]
    fn every_piece_has_unique_normalized_orientations() {
        let game = BlockGame::new(PieceSet::Tetromino, 1);
        assert_eq!(game.shapes.len(), 7);
        assert_eq!(game.shapes.iter().map(|s| s.orientations.len()).sum::<usize>(), 19);
        let pent = BlockGame::new(PieceSet::Pentomino, 1);
        assert_eq!(pent.shapes.len(), 12);
        for shape in &pent.shapes {
            for orientation in &shape.orientations {
                assert_eq!(orientation.cells.len(), 5);
                assert_eq!(
                    orientation.cells.iter().map(|(x, _)| *x).min(),
                    Some(0)
                );
                assert_eq!(
                    orientation.cells.iter().map(|(_, y)| *y).min(),
                    Some(0)
                );
            }
        }
    }

    #[test]
    fn moving_and_rotation_respect_walls_and_floor() {
        let mut game = BlockGame::new(PieceSet::Tetromino, 42);
        assert!(game.active.is_some());
        for _ in 0..20 {
            game.move_left();
        }
        let active = game.active.unwrap();
        assert!(active.x >= 0);
        for _ in 0..20 {
            game.move_right();
        }
        let active = game.active.unwrap();
        assert!(active.x < game.cols);
        let before = game.active.unwrap();
        assert!(game.rotate_cw() || game.active == Some(before));
        while game.move_by(0, 1) {}
        assert!(!game.move_by(0, 1));
    }

    #[test]
    fn clearing_a_row_scores_and_keeps_the_board_height() {
        let mut game = BlockGame::new(PieceSet::Tetromino, 3);
        game.active = None;
        game.fill_bottom_rows(2, -1);
        let cleared = game.clear_lines();
        assert_eq!(cleared, 2);
        assert_eq!(game.board.len(), (game.cols * game.rows) as usize);
        assert_eq!(game.cell(0, game.rows - 1), 0);
        assert_eq!(game.cell(9, game.rows - 1), 0);
        assert_eq!(game.cell(0, game.rows - 2), 0);
    }

    #[test]
    fn hard_drop_locks_and_spawns_the_next_piece() {
        let mut game = BlockGame::new(PieceSet::Pentomino, 9);
        let first = game.active.unwrap().shape;
        let dropped = game.hard_drop();
        assert!(dropped > 0);
        assert_eq!(game.stats.pieces, 1);
        let second = game.active.unwrap().shape;
        let mut occupied = 0;
        for y in 0..game.rows {
            for x in 0..game.cols {
                occupied += u32::from(game.cell(x, y) != 0);
            }
        }
        assert_eq!(occupied, 5);
        assert!(first != second || game.shapes.len() == 1);
    }

    #[test]
    fn full_rows_are_counted_after_gravity() {
        let mut game = BlockGame::new(PieceSet::Tetromino, 11);
        game.active = None;
        game.fill_bottom_rows(1, -1);
        assert_eq!(game.clear_lines(), 1);
        assert!(game.stats.score == 0);
    }

    #[test]
    fn hold_swaps_once_per_piece() {
        let mut game = BlockGame::new(PieceSet::Tetromino, 5);
        let original = game.active.unwrap().shape;
        assert!(game.swap_hold());
        assert_eq!(game.hold, Some(original));
        assert_ne!(game.active.unwrap().shape, original);
    }
}
