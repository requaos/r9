//! Sudoku: a seeded generator, a backtracking solver with a uniqueness
//! count, and the interactive board state behind Harvey's
//! `sys/src/games/sudoku`.

use crate::rng::Rng;

pub const SIZE: usize = 9;
pub const CELLS: usize = SIZE * SIZE;

pub type Grid = [u8; CELLS];

pub fn row_of(index: usize) -> usize {
    index / SIZE
}

pub fn col_of(index: usize) -> usize {
    index % SIZE
}

pub fn box_of(index: usize) -> usize {
    (row_of(index) / 3) * 3 + col_of(index) / 3
}

pub fn candidates(grid: &Grid, index: usize) -> u16 {
    if grid[index] != 0 {
        return 0;
    }
    let mut used = 0u16;
    let (row, col, block) = (row_of(index), col_of(index), box_of(index));
    for (i, value) in grid.iter().enumerate() {
        if *value != 0 && (row_of(i) == row || col_of(i) == col || box_of(i) == block) {
            used |= 1 << *value;
        }
    }
    let all = 0b11_1111_1110u16;
    all & !used
}

/// Count solutions up to `limit`, keeping the first one found.
pub fn solve(grid: &Grid, limit: u32) -> (u32, Option<Grid>) {
    let mut work = *grid;
    let mut first = None;
    let mut count = 0;
    search(&mut work, limit, &mut count, &mut first, None);
    (count, first)
}

fn search(
    grid: &mut Grid,
    limit: u32,
    count: &mut u32,
    first: &mut Option<Grid>,
    mut rng: Option<&mut Rng>,
) {
    if *count >= limit {
        return;
    }
    let mut best: Option<(usize, u16)> = None;
    for index in 0..CELLS {
        if grid[index] == 0 {
            let mask = candidates(grid, index);
            if mask == 0 {
                return;
            }
            let popcount = mask.count_ones();
            if best.is_none_or(|(_, best_mask)| popcount < best_mask.count_ones()) {
                best = Some((index, mask));
                if popcount == 1 {
                    break;
                }
            }
        }
    }
    let Some((index, mask)) = best else {
        *count += 1;
        if first.is_none() {
            *first = Some(*grid);
        }
        return;
    };
    let mut values: Vec<u8> = (1..=9).filter(|value| mask & (1 << value) != 0).collect();
    if let Some(rng) = rng.as_deref_mut() {
        rng.shuffle(&mut values);
    }
    for value in values {
        grid[index] = value;
        search(grid, limit, count, first, rng.as_deref_mut());
        grid[index] = 0;
        if *count >= limit {
            return;
        }
    }
}

pub fn valid_complete(grid: &Grid) -> bool {
    for (index, value) in grid.iter().enumerate() {
        if *value == 0 || *value > 9 {
            return false;
        }
        for (other, other_value) in grid.iter().enumerate() {
            if other != index
                && other_value == value
                && (row_of(other) == row_of(index)
                    || col_of(other) == col_of(index)
                    || box_of(other) == box_of(index))
            {
                return false;
            }
        }
    }
    true
}

/// Fill a complete grid from `seed`.
pub fn generate_solution(seed: u64) -> Grid {
    let mut rng = Rng::new(seed);
    let mut grid = [0u8; CELLS];
    let mut count = 0;
    let mut first = None;
    search(&mut grid, 1, &mut count, &mut first, Some(&mut rng));
    first.unwrap_or([0; CELLS])
}

/// A puzzle and which cells were given.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Puzzle {
    pub grid: Grid,
    pub givens: [bool; CELLS],
    pub solution: Grid,
}

impl Puzzle {
    pub fn generate(seed: u64, clues: usize) -> Self {
        let solution = generate_solution(seed);
        let mut grid = solution;
        let mut order: Vec<usize> = (0..CELLS).collect();
        let mut rng = Rng::new(seed ^ 0xA5A5_5A5A);
        rng.shuffle(&mut order);
        let target = clues.clamp(17, CELLS);
        let mut remaining = CELLS;
        for index in order {
            if remaining <= target {
                break;
            }
            let saved = grid[index];
            grid[index] = 0;
            let (count, _) = solve(&grid, 2);
            if count == 1 {
                remaining -= 1;
            } else {
                grid[index] = saved;
            }
        }
        let mut givens = [false; CELLS];
        for (given, value) in givens.iter_mut().zip(grid) {
            *given = value != 0;
        }
        Self { grid, givens, solution }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut grid = [0u8; CELLS];
        let mut index = 0;
        for ch in text.chars() {
            if ch.is_ascii_digit() || ch == '.' {
                if index >= CELLS {
                    return Err("too many cells".into());
                }
                grid[index] = if ch == '.' { 0 } else { ch.to_digit(10).unwrap() as u8 };
                index += 1;
            }
        }
        if index != CELLS {
            return Err(format!("expected {CELLS} cells, found {index}"));
        }
        let mut puzzle = Self { grid, givens: [false; CELLS], solution: [0; CELLS] };
        for (given, value) in puzzle.givens.iter_mut().zip(grid) {
            *given = value != 0;
        }
        let (count, solution) = solve(&grid, 2);
        if count == 0 {
            return Err("puzzle has no solution".into());
        }
        puzzle.solution = solution.unwrap_or(grid);
        Ok(puzzle)
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        for (index, value) in self.grid.iter().enumerate() {
            if index != 0 && index % 9 == 0 {
                out.push('\n');
            }
            out.push(if *value == 0 { '.' } else { (b'0' + value) as char });
        }
        out
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SudokuGame {
    pub puzzle: Puzzle,
    pub selected: Option<usize>,
    pub conflicts: [bool; CELLS],
    pub mistakes: u32,
    pub notes: [u16; CELLS],
}

impl SudokuGame {
    pub fn new(puzzle: Puzzle) -> Self {
        let mut game = Self {
            puzzle,
            selected: None,
            conflicts: [false; CELLS],
            mistakes: 0,
            notes: [0; CELLS],
        };
        game.recompute_conflicts();
        game
    }

    pub fn generate(seed: u64, clues: usize) -> Self {
        Self::new(Puzzle::generate(seed, clues))
    }

    pub fn select(&mut self, index: usize) {
        if index < CELLS {
            self.selected = Some(index);
        }
    }

    pub fn place(&mut self, value: u8) -> bool {
        let Some(index) = self.selected else { return false };
        if self.puzzle.givens[index] || !(1..=9).contains(&value) {
            return false;
        }
        self.puzzle.grid[index] = value;
        self.notes[index] = 0;
        if value != self.puzzle.solution[index] {
            self.mistakes += 1;
        }
        self.recompute_conflicts();
        true
    }

    pub fn erase(&mut self) -> bool {
        let Some(index) = self.selected else { return false };
        if self.puzzle.givens[index] {
            return false;
        }
        self.puzzle.grid[index] = 0;
        self.recompute_conflicts();
        true
    }

    pub fn note(&mut self, value: u8) -> bool {
        let Some(index) = self.selected else { return false };
        if self.puzzle.givens[index] || !(1..=9).contains(&value) {
            return false;
        }
        self.notes[index] ^= 1 << value;
        true
    }

    pub fn hint(&mut self) -> Option<usize> {
        let index = (0..CELLS).find(|index| {
            self.puzzle.grid[*index] == 0 || self.puzzle.grid[*index] != self.puzzle.solution[*index]
        })?;
        self.puzzle.grid[index] = self.puzzle.solution[index];
        self.puzzle.givens[index] = true;
        self.recompute_conflicts();
        Some(index)
    }

    pub fn recompute_conflicts(&mut self) {
        let mut mask = [false; CELLS];
        for (index, value) in self.puzzle.grid.iter().copied().enumerate() {
            if value == 0 {
                continue;
            }
            mask[index] = (0..CELLS).any(|other| {
                other != index
                    && self.puzzle.grid[other] == value
                    && (row_of(other) == row_of(index)
                        || col_of(other) == col_of(index)
                        || box_of(other) == box_of(index))
            });
        }
        self.conflicts = mask;
    }

    pub fn has_conflict(&self, index: usize) -> bool {
        self.conflicts.get(index).copied().unwrap_or(false)
    }

    pub fn is_complete(&self) -> bool {
        self.puzzle.grid.iter().all(|value| *value != 0) && !self.conflicts.iter().any(|value| *value)
    }

    pub fn remaining(&self) -> u32 {
        self.puzzle.grid.iter().filter(|value| **value == 0).count() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CELLS, Puzzle, SudokuGame, candidates, generate_solution, solve, valid_complete,
    };

    #[test]
    fn solver_completes_a_known_puzzle() {
        let puzzle = "53..7....6..195....98....6.8...6...34..8.3..17...2...6.6....28....419..5....8..79";
        let parsed = Puzzle::parse(puzzle).unwrap();
        assert!(valid_complete(&parsed.solution));
        assert_eq!(parsed.solution[0], 5);
        assert_eq!(parsed.solution[2], 4);
        assert_eq!(parsed.solution[8], 2);
        assert!(parsed.grid.iter().filter(|v| **v == 0).count() > 40);
    }

    #[test]
    fn generated_solutions_are_valid() {
        for seed in 0..4 {
            let solution = generate_solution(seed);
            assert!(valid_complete(&solution));
        }
    }

    #[test]
    fn generated_puzzles_have_one_solution() {
        let puzzle = Puzzle::generate(11, 32);
        let (count, solution) = solve(&puzzle.grid, 2);
        assert_eq!(count, 1);
        assert_eq!(solution.unwrap(), puzzle.solution);
        assert_eq!(puzzle.givens.iter().filter(|g| **g).count(), 32);
    }

    #[test]
    fn candidates_and_conflicts_track_the_board() {
        let mut game = SudokuGame::generate(5, 40);
        let index = (0..CELLS).find(|i| !game.puzzle.givens[*i]).unwrap();
        game.select(index);
        let mask = candidates(&game.puzzle.grid, index);
        assert!(mask.count_ones() >= 1 && mask.count_ones() <= 9);
        let value = mask.trailing_zeros() as u8;
        assert!(game.place(value));
        assert_eq!(game.puzzle.grid[index], value);
        assert!(game.erase());
        assert_eq!(game.puzzle.grid[index], 0);
        let mut duplicate = game.clone();
        let row = super::row_of(index);
        let a = row * 9;
        let b = a + 1;
        duplicate.puzzle.givens[a] = false;
        duplicate.puzzle.givens[b] = false;
        duplicate.puzzle.grid[a] = 4;
        duplicate.puzzle.grid[b] = 4;
        duplicate.recompute_conflicts();
        assert!(duplicate.has_conflict(a) && duplicate.has_conflict(b));
    }

    #[test]
    fn hint_moves_the_board_towards_the_solution() {
        let mut game = SudokuGame::generate(9, 30);
        let before = game.remaining();
        assert!(game.hint().is_some());
        assert_eq!(game.remaining(), before - 1);
        for _ in 0..100 {
            if game.is_complete() {
                break;
            }
            game.hint();
        }
        assert!(game.is_complete());
    }
}
