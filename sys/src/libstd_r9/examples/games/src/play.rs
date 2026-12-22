//! Each game's window: Harvey's mouse buttons, keys and `emenuhit` menus
//! on top of the game models.

use std::collections::VecDeque;

use r9_draw::geom::Rectangle;
use r9_draw::input::{BUTTON_1, BUTTON_2, BUTTON_3};
use r9_draw::keyboard::{KBS, KDEL, KDOWN, KEOF, KESC, KLEFT, KRIGHT, KUP};
use r9_draw::menu::Menu;

use crate::blockgame::{BlockGame, PieceSet};
use crate::canvas::{Canvas, Rgba};
use crate::catclock::CatClock;
use crate::gui::{GameGui, Input, Outcome};
use crate::juggle::Juggler;
use crate::life::Life;
use crate::mahjongg::{Board, SelectOutcome, Slot};
use crate::memo::{CardState, Memo};
use crate::render;
use crate::sokoban::{Direction, LEVELS, Sokoban, parse_collection};
use crate::sudoku::{CELLS, Puzzle, SudokuGame, box_of, col_of, row_of};

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_seed() -> u64 {
    now_secs() ^ u64::from(std::process::id()) << 32
}

fn local(r: Rectangle, m: &r9_draw::input::MouseEvent) -> (i32, i32) {
    (m.xy.x - r.min.x, m.xy.y - r.min.y)
}

fn rgb(v: u32) -> Rgba {
    Rgba::new((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

// ---------------------------------------------------------------- 4s, 5s

/// `xs.c`: the mouse slides the piece, B1 rotates left, B2 drops, B3
/// rotates right; a/j left, f/; right, s/k rotate left, d/l rotate right,
/// space drops; z/p/Esc pause until any key; q/Del/^D quit.  The game
/// ends (and the score is logged) when a piece cannot enter.
pub struct Blocks {
    pub game: BlockGame,
    lastmx: Option<i32>,
    om: i32,
    started: u64,
}

impl Blocks {
    pub fn new(set: PieceSet, seed: u64) -> Self {
        Self { game: BlockGame::new(set, seed), lastmx: None, om: 0, started: now_secs() }
    }

    fn scores_path(&self) -> &'static str {
        match self.game.set {
            PieceSet::Tetromino => "/sys/games/lib/4scores",
            _ => "/sys/games/lib/5scores",
        }
    }

    fn over(&self) -> Outcome {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(self.scores_path()) {
            let user = std::fs::read_to_string("/dev/user").unwrap_or_default();
            let _ = writeln!(
                f,
                "{}\t{}\t{}\t{}",
                self.game.stats.score,
                user.trim(),
                self.started,
                now_secs().saturating_sub(self.started)
            );
        }
        Outcome::Quit
    }

    fn after(&self, changed: bool) -> Outcome {
        if self.game.game_over { self.over() } else { Outcome::redraw_if(changed) }
    }

    fn drop_piece(&mut self) -> Outcome {
        self.game.hard_drop();
        self.after(true)
    }
}

impl GameGui for Blocks {
    fn render(&self, w: i32, h: i32) -> Canvas {
        render::render_blocks(&self.game, w, h)
    }

    fn tick_ms(&self) -> Option<u64> {
        Some(450)
    }

    fn input(&mut self, ev: Input, r: Rectangle) -> Outcome {
        match ev {
            Input::Key('q' | 'Q' | KEOF | KDEL) => Outcome::Quit,
            Input::Key(_) if self.game.paused => {
                self.game.paused = false;
                Outcome::Redraw
            }
            Input::Key('z' | 'Z' | 'p' | 'P' | KESC) => {
                self.game.paused = true;
                Outcome::Redraw
            }
            Input::Key('f' | ';') => Outcome::redraw_if(self.game.move_right()),
            Input::Key('a' | 'j') => Outcome::redraw_if(self.game.move_left()),
            Input::Key('d' | 'l') => Outcome::redraw_if(self.game.rotate_cw()),
            Input::Key('s' | 'k') => Outcome::redraw_if(self.game.rotate_ccw()),
            Input::Key(' ') => self.drop_piece(),
            Input::Key(_) => Outcome::Nothing,
            Input::Tick if self.game.paused => Outcome::Nothing,
            Input::Tick => {
                self.game.tick_gravity();
                self.after(true)
            }
            Input::Mouse(m) => {
                if self.game.paused {
                    self.om = m.buttons;
                    return Outcome::Nothing;
                }
                let dmouse = render::block_cell(&self.game, r.dx(), r.dy()) / 3;
                let lastmx = *self.lastmx.get_or_insert(m.xy.x);
                let mut changed = false;
                if m.xy.x > lastmx + dmouse {
                    changed |= self.game.move_right();
                    self.lastmx = Some(m.xy.x);
                }
                if m.xy.x < lastmx - dmouse {
                    changed |= self.game.move_left();
                    self.lastmx = Some(m.xy.x);
                }
                let pressed = m.buttons & !self.om;
                self.om = m.buttons;
                if pressed & BUTTON_1 != 0 {
                    changed |= self.game.rotate_ccw();
                }
                if pressed & BUTTON_2 != 0 {
                    return self.drop_piece();
                }
                if pressed & BUTTON_3 != 0 {
                    changed |= self.game.rotate_cw();
                }
                Outcome::redraw_if(changed)
            }
        }
    }
}

// ---------------------------------------------------------------- sokoban

pub const SOKOBAN_EASY: &str = "/sys/games/lib/sokoban/levels/easy.slc";
pub const SOKOBAN_HARD: &str = "/sys/games/lib/sokoban/levels/hard.slc";

fn builtin_levels() -> Vec<Sokoban> {
    LEVELS.iter().filter_map(|(name, text)| Sokoban::parse(name, text).ok()).collect()
}

fn load_levels(path: &str) -> Option<Vec<Sokoban>> {
    let levels = parse_collection(&std::fs::read_to_string(path).ok()?);
    (!levels.is_empty()).then_some(levels)
}

/// `sokoban.c`: arrows move, n/p next/previous level, r restarts, q/Del
/// quit; B1 walks (or pushes in a straight line) to the clicked cell, B2
/// picks a level, B3 is restart/easy/hard/animate/exit.
pub struct SokobanGui {
    pub levels: Vec<Sokoban>,
    pub index: usize,
    pub level: Sokoban,
    pub animate: bool,
    pub done: bool,
    route: VecDeque<Direction>,
    won_ticks: u32,
    menu: Menu,
    lmenu: Menu,
}

impl SokobanGui {
    pub fn new(levels: Vec<Sokoban>) -> Self {
        let levels = if levels.is_empty() { builtin_levels() } else { levels };
        let level = levels[0].clone();
        let mut gui = Self {
            levels,
            index: 0,
            level,
            animate: false,
            done: false,
            route: VecDeque::new(),
            won_ticks: 0,
            menu: Menu::new(&["restart", "easy", "hard", "animate", "exit"]),
            lmenu: Menu::default(),
        };
        gui.build_menu();
        gui
    }

    /// Harvey's startup set, `levels/easy.slc`, else the built-in levels.
    pub fn harvey() -> Self {
        Self::new(load_levels(SOKOBAN_EASY).unwrap_or_default())
    }

    fn build_menu(&mut self) {
        self.lmenu.items = (1..=self.levels.len()).map(|i| format!("level {i}")).collect();
    }

    fn goto(&mut self, index: usize) {
        self.index = index;
        self.level = self.levels[index].clone();
        self.done = false;
        self.route.clear();
    }

    fn set(&mut self, levels: Option<Vec<Sokoban>>) {
        if let Some(levels) = levels {
            self.levels = levels;
            self.build_menu();
            self.goto(0);
        }
    }

    fn step(&mut self, dir: Direction) {
        self.level.step(dir);
        if self.level.is_solved() {
            self.done = true;
            self.won_ticks = 0;
            self.route.clear();
        }
    }

    fn walk(&mut self) {
        if self.animate {
            if let Some(dir) = self.route.pop_front() {
                self.step(dir);
            }
        } else {
            while let Some(dir) = self.route.pop_front() {
                self.step(dir);
            }
        }
    }
}

impl GameGui for SokobanGui {
    fn render(&self, w: i32, h: i32) -> Canvas {
        let mut canvas = render::render_sokoban(&self.level, w, h);
        if self.done {
            let label = "YOU WIN";
            let tw = Canvas::text_width(label, 4);
            canvas.fill_rect((w - tw) / 2 - 12, h / 2 - 20, tw + 24, 44, Rgba::BLACK);
            canvas.text((w - tw) / 2, h / 2 - 10, label, 4, Rgba::WHITE);
        }
        canvas
    }

    fn tick_ms(&self) -> Option<u64> {
        Some(200)
    }

    fn menu(&mut self, but: u32) -> Option<&mut Menu> {
        match but {
            2 => {
                self.lmenu.lasthit = self.index;
                Some(&mut self.lmenu)
            }
            3 => Some(&mut self.menu),
            _ => None,
        }
    }

    fn menu_hit(&mut self, but: u32, item: usize, _r: Rectangle) -> Outcome {
        if but == 2 {
            if item < self.levels.len() {
                self.goto(item);
            }
            return Outcome::Redraw;
        }
        self.route.clear();
        match item {
            0 => self.goto(self.index),
            1 => self.set(load_levels(SOKOBAN_EASY).or_else(|| Some(builtin_levels()))),
            2 => self.set(load_levels(SOKOBAN_HARD)),
            3 => {
                self.animate = !self.animate;
                self.menu.items[3] = if self.animate { "noanimate" } else { "animate" }.into();
            }
            _ => return Outcome::Quit,
        }
        Outcome::Redraw
    }

    fn input(&mut self, ev: Input, r: Rectangle) -> Outcome {
        match ev {
            Input::Tick => {
                if self.done {
                    self.won_ticks += 1;
                    if self.won_ticks == 15 && self.index + 1 < self.levels.len() {
                        self.goto(self.index + 1);
                        return Outcome::Redraw;
                    }
                    return Outcome::Nothing;
                }
                if self.route.is_empty() {
                    return Outcome::Nothing;
                }
                self.walk();
                Outcome::Redraw
            }
            Input::Key(_) if self.done => Outcome::Nothing,
            Input::Key(key) => {
                self.route.clear();
                match key {
                    KDEL | 'q' | 'Q' => return Outcome::Quit,
                    'n' | 'N' if self.index + 1 < self.levels.len() => self.goto(self.index + 1),
                    'p' | 'P' if self.index > 0 => self.goto(self.index - 1),
                    'r' | 'R' => self.goto(self.index),
                    KUP => self.step(Direction::Up),
                    KDOWN => self.step(Direction::Down),
                    KLEFT => self.step(Direction::Left),
                    KRIGHT => self.step(Direction::Right),
                    _ => return Outcome::Nothing,
                }
                Outcome::Redraw
            }
            Input::Mouse(m) if m.buttons & BUTTON_1 != 0 && !self.done => {
                let (cell, ox, oy) = render::sokoban_geometry(&self.level, r.dx(), r.dy());
                let (x, y) = local(r, &m);
                let target = ((x - ox).div_euclid(cell), (y - oy).div_euclid(cell));
                self.route = self.level.route_to(target).unwrap_or_default().into();
                if self.route.is_empty() {
                    return Outcome::Nothing;
                }
                if !self.animate {
                    self.walk();
                }
                Outcome::Redraw
            }
            Input::Mouse(_) => Outcome::Nothing,
        }
    }
}

// ---------------------------------------------------------------- sudoku

pub const SUDOKU_BOARDS: &str = "/sys/games/lib/sudoku/boards";
pub const SUDOKU_SAVE: &str = "/tmp/sudoku-save";
pub const SUDOKU_PRINT: &str = "/tmp/sudoku-board";
pub const SUDOKU_OFFLINE: &str = "/tmp/sudoku-print";
const SUDOKU_BORDER: i32 = 4;

/// Harvey's `Cell` order: `brd[x*9 + y]` is column x, row y.
fn harvey_cell(i: usize) -> usize {
    (i % 9) * 9 + i / 9
}

/// `sudoku.c`: a row of digit buttons over the board.  B1 on a button
/// selects that digit (again to deselect); B1 on an open cell writes the
/// selected digit, or clears it with none selected.  B2 picks a board from
/// the level library; B3 is new/check/solve/clear/save/load/print/offline/
/// exit.  q/Del quit.
pub struct SudokuGui {
    pub game: SudokuGame,
    /// Digit 1-9, 0 for none.
    pub selected: u8,
    pub checked: bool,
    orig: Puzzle,
    last1: bool,
    clues: usize,
    level_dir: String,
    levels: Vec<String>,
    curlevel: usize,
    menu: Menu,
    lmenu: Menu,
}

impl SudokuGui {
    pub fn new(game: SudokuGame, clues: usize) -> Self {
        let orig = game.puzzle.clone();
        Self {
            game,
            selected: 0,
            checked: false,
            orig,
            last1: false,
            clues,
            level_dir: SUDOKU_BOARDS.into(),
            levels: Vec::new(),
            curlevel: 0,
            menu: Menu::new(&[
                "new", "check", "solve", "clear", "save", "load", "print", "offline", "exit",
            ]),
            lmenu: Menu::default(),
        }
    }

    pub fn with_level_dir(mut self, dir: &str) -> Self {
        self.level_dir = dir.into();
        self
    }

    /// The square side for a `w` x `h` window: 9 squares across, 10 down.
    pub fn square(w: i32, h: i32) -> i32 {
        (w / 9).min(h / 10).max(8)
    }

    fn set_puzzle(&mut self, puzzle: Puzzle) {
        self.game = SudokuGame::new(puzzle);
        self.orig = self.game.puzzle.clone();
        self.checked = false;
    }

    /// `loadlevel`: 81 cells (`.` open, digits locked) then 81 solution digits,
    /// both in Harvey's column order.
    pub fn parse_level(text: &str) -> Option<Puzzle> {
        let mut chars = text.chars().filter(|c| *c != '\n');
        let mut grid = [0u8; CELLS];
        let mut givens = [false; CELLS];
        for i in 0..CELLS {
            let at = harvey_cell(i);
            match chars.next()? {
                '.' => {}
                c @ '1'..='9' => {
                    grid[at] = c as u8 - b'0';
                    givens[at] = true;
                }
                _ => return None,
            }
        }
        let mut solution = [0u8; CELLS];
        let mut have = true;
        for i in 0..CELLS {
            match chars.next() {
                Some(c @ '1'..='9') => solution[harvey_cell(i)] = c as u8 - b'0',
                _ => {
                    have = false;
                    break;
                }
            }
        }
        if !have {
            solution = crate::sudoku::solve(&grid, 1).1.unwrap_or(grid);
        }
        Some(Puzzle { grid, givens, solution })
    }

    /// `fprintbrd`: the board then the solution, nine cells a line.
    pub fn print_board(&self) -> String {
        let p = &self.game.puzzle;
        let mut out = String::new();
        for i in 0..CELLS {
            let v = p.grid[harvey_cell(i)];
            out.push(if v == 0 { '.' } else { (b'0' + v) as char });
            if (i + 1) % 9 == 0 {
                out.push('\n');
            }
        }
        for i in 0..CELLS {
            out.push((b'0' + p.solution[harvey_cell(i)]) as char);
            if (i + 1) % 9 == 0 {
                out.push('\n');
            }
        }
        out
    }

    /// `fprettyprintbrd`: rows with `|` between boxes and rules between bands.
    pub fn pretty_board(&self) -> String {
        let p = &self.game.puzzle;
        let mut out = String::new();
        for row in 0..9 {
            for col in 0..9 {
                let n = row * 9 + col + 1;
                out.push(' ');
                let v = p.grid[row * 9 + col];
                out.push(if v == 0 { '.' } else { (b'0' + v) as char });
                if n % 9 == 0 {
                    out.push('\n');
                }
                if n % 3 == 0 && n % 9 != 0 {
                    out.push('|');
                }
                if n % 27 == 0 && n % 81 != 0 {
                    out.push_str(" -------------------\n");
                }
            }
        }
        out
    }

    /// `savegame`: 81 Harvey `Cell`s, three little-endian ints each.
    pub fn save_bytes(&self) -> Vec<u8> {
        let p = &self.game.puzzle;
        let mut out = Vec::with_capacity(CELLS * 12);
        for i in 0..CELLS {
            let at = harvey_cell(i);
            let digit = i32::from(p.grid[at]) - 1;
            let solve = i32::from(p.solution[at]) - 1;
            for v in [digit, solve.max(0), i32::from(p.givens[at])] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out
    }

    pub fn load_bytes(data: &[u8]) -> Option<Puzzle> {
        if data.len() < CELLS * 12 {
            return None;
        }
        let mut puzzle = Puzzle { grid: [0; CELLS], givens: [false; CELLS], solution: [0; CELLS] };
        for i in 0..CELLS {
            let at = harvey_cell(i);
            let word = |k: usize| {
                i32::from_le_bytes(data[i * 12 + k * 4..i * 12 + k * 4 + 4].try_into().unwrap())
            };
            let digit = word(0);
            puzzle.grid[at] = if (0..9).contains(&digit) { digit as u8 + 1 } else { 0 };
            puzzle.solution[at] = (word(1).clamp(0, 8) + 1) as u8;
            puzzle.givens[at] = word(2) != 0;
        }
        Some(puzzle)
    }

    fn read_levels(&mut self) {
        if self.levels.is_empty()
            && let Ok(dir) = std::fs::read_dir(&self.level_dir)
        {
            let mut names: Vec<String> = dir
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            self.levels = names;
            self.lmenu.items = self.levels.clone();
        }
    }

    fn wrong(&self, index: usize) -> bool {
        let p = &self.game.puzzle;
        let v = p.grid[index];
        v != 0
            && (0..CELLS).any(|o| {
                o != index
                    && p.grid[o] == v
                    && (row_of(o) == row_of(index)
                        || col_of(o) == col_of(index)
                        || box_of(o) == box_of(index))
            })
    }

    fn click(&mut self, x: i32, y: i32, sq: i32) -> bool {
        if x < 0 || y < 0 {
            return false;
        }
        if y < sq + SUDOKU_BORDER {
            let digit = (x / sq) as u8;
            if digit >= 9 {
                return false;
            }
            self.selected = if self.selected == digit + 1 { 0 } else { digit + 1 };
            return true;
        }
        let (cx, cy) = ((x / sq) as usize, (y / sq) as usize);
        if cx >= 9 || cy == 0 || cy > 9 {
            return false;
        }
        let index = (cy - 1) * 9 + cx;
        if self.game.puzzle.givens[index] {
            return false;
        }
        self.game.puzzle.grid[index] = self.selected;
        self.game.recompute_conflicts();
        true
    }
}

impl GameGui for SudokuGui {
    fn render(&self, w: i32, h: i32) -> Canvas {
        let sq = Self::square(w, h);
        let mut c = Canvas::new(w, h);
        let (bg, sel, brdr) = (rgb(0xFFFFAA), rgb(0xAAFFFF), rgb(0x555555));
        c.clear(brdr);
        c.fill_rect(SUDOKU_BORDER, SUDOKU_BORDER, w - 2 * SUDOKU_BORDER, h - 2 * SUDOKU_BORDER, bg);
        let (maxx, maxy) = (sq * 9, sq * 10);
        for i in 0..9 {
            let t = if i % 3 == 0 { 3 } else { 1 };
            c.fill_rect(i * sq - t / 2, sq, t, maxy - sq, brdr);
            c.fill_rect(0, (i + 1) * sq - t / 2, maxx, t, brdr);
        }
        let scale = (sq / 12).max(1);
        let digit = |c: &mut Canvas, x: i32, y: i32, v: u8, col: Rgba| {
            let s = ((b'0' + v) as char).to_string();
            let tw = Canvas::text_width(&s, scale);
            c.text(x + (sq - tw) / 2 + scale / 2, y + (sq - 7 * scale) / 2, &s, scale, col);
        };
        for d in 1..=9u8 {
            let x = (i32::from(d) - 1) * sq;
            let r = (
                x + SUDOKU_BORDER,
                SUDOKU_BORDER,
                sq - SUDOKU_BORDER * 2 + 2,
                sq - SUDOKU_BORDER * 2 + 2,
            );
            c.fill_rect(r.0, r.1, r.2, r.3, if self.selected == d { sel } else { bg });
            digit(&mut c, x, 0, d, Rgba::BLACK);
        }
        let p = &self.game.puzzle;
        for index in 0..CELLS {
            let v = p.grid[index];
            if v == 0 {
                continue;
            }
            let col = if p.givens[index] {
                rgb(0x0000FF)
            } else if self.checked && self.wrong(index) {
                rgb(0xFF0000)
            } else {
                Rgba::BLACK
            };
            digit(&mut c, col_of(index) as i32 * sq, (row_of(index) as i32 + 1) * sq, v, col);
        }
        c
    }

    fn wctl_size(&self) -> Option<(i32, i32)> {
        let max = 48 * 9 + 2 * SUDOKU_BORDER;
        Some((max, max + 48))
    }

    fn menu(&mut self, but: u32) -> Option<&mut Menu> {
        match but {
            2 => {
                self.read_levels();
                self.lmenu.lasthit = self.curlevel;
                Some(&mut self.lmenu)
            }
            3 => Some(&mut self.menu),
            _ => None,
        }
    }

    fn menu_hit(&mut self, but: u32, item: usize, _r: Rectangle) -> Outcome {
        self.checked = false;
        if but == 2 {
            self.curlevel = item;
            let path = format!("{}/{}", self.level_dir, self.levels[item]);
            let puzzle = std::fs::read_to_string(path).ok().and_then(|t| Self::parse_level(&t));
            self.set_puzzle(puzzle.unwrap_or(Puzzle {
                grid: [0; CELLS],
                givens: [false; CELLS],
                solution: [0; CELLS],
            }));
            return Outcome::Redraw;
        }
        match item {
            0 => self.set_puzzle(Puzzle::generate(now_seed(), self.clues)),
            1 => self.checked = true,
            2 => {
                self.game.puzzle.grid = self.game.puzzle.solution;
                self.game.recompute_conflicts();
            }
            3 => {
                self.game.puzzle = self.orig.clone();
                self.game.recompute_conflicts();
            }
            4 => {
                let _ = std::fs::write(SUDOKU_SAVE, self.save_bytes());
            }
            5 => {
                let puzzle = std::fs::read(SUDOKU_SAVE).ok().and_then(|d| Self::load_bytes(&d));
                self.set_puzzle(puzzle.unwrap_or(Puzzle {
                    grid: [0; CELLS],
                    givens: [false; CELLS],
                    solution: [0; CELLS],
                }));
            }
            6 => {
                let _ = std::fs::write(SUDOKU_PRINT, self.print_board());
            }
            7 => {
                let _ = std::fs::write(SUDOKU_OFFLINE, self.pretty_board());
            }
            _ => return Outcome::Quit,
        }
        Outcome::Redraw
    }

    fn input(&mut self, ev: Input, r: Rectangle) -> Outcome {
        match ev {
            Input::Key(KDEL | 'q' | 'Q') => Outcome::Quit,
            Input::Mouse(m) if m.buttons & BUTTON_1 != 0 => {
                if self.last1 {
                    return Outcome::Nothing;
                }
                self.last1 = true;
                let (x, y) = local(r, &m);
                self.checked = false;
                self.click(x, y, Self::square(r.dx(), r.dy()));
                Outcome::Redraw
            }
            Input::Mouse(_) => {
                self.last1 = false;
                Outcome::Nothing
            }
            _ => Outcome::Nothing,
        }
    }
}

// ---------------------------------------------------------------- mahjongg

/// `mahjongg.c`: B1 picks a free tile (a second matching one removes the
/// pair); B3 is deselect/new/restart/resize/exit; h hint, n new, r restart,
/// c clear, u/Backspace undo, q/Del quit.
pub struct MahjonggGui {
    pub board: Board,
    layout: Vec<Slot>,
    orig: Board,
    pub done: bool,
    pub hint: Vec<usize>,
    clickety: bool,
    menu: Menu,
    custom_art: Option<render::MahjonggArt>,
}

impl MahjonggGui {
    pub fn new(layout: Vec<Slot>, seed: u64) -> Self {
        Self::with_art(layout, seed, None)
    }

    pub fn with_art(layout: Vec<Slot>, seed: u64, custom_art: Option<render::MahjonggArt>) -> Self {
        let board = Board::new(layout.clone(), seed);
        Self {
            layout,
            orig: board.clone(),
            board,
            done: false,
            hint: Vec::new(),
            clickety: false,
            menu: Menu::new(&["deselect", "new", "restart", "resize", "exit"]),
            custom_art,
        }
    }

    fn generate(&mut self, seed: u64) {
        self.board = Board::new(self.layout.clone(), seed);
        self.orig = self.board.clone();
        self.done = false;
        self.hint.clear();
    }

    fn restart(&mut self) {
        self.board = self.orig.clone();
        self.done = false;
        self.hint.clear();
    }

    fn hint(&mut self) {
        self.hint.clear();
        if let Some(s) = self.board.selected {
            let tile = self.board.tile(s);
            if let Some(m) = (0..self.board.len()).find(|&i| {
                i != s
                    && self.board.is_free(i)
                    && self.board.tile(i).zip(tile).is_some_and(|(a, b)| a.matches(b))
            }) {
                self.hint = vec![s, m];
            }
        } else if let Some((a, b)) = self.board.hint() {
            self.hint = vec![a, b];
        }
    }
}

impl GameGui for MahjonggGui {
    fn render(&self, w: i32, h: i32) -> Canvas {
        let art = match &self.custom_art {
            Some(a) => Some(a),
            None => render::MahjonggArt::default_cached(),
        };
        let mut c = render::render_mahjongg_with_art(&self.board, w, h, &self.hint, art);
        if self.done {
            let label = "GAME OVER";
            let tw = Canvas::text_width(label, 4);
            c.fill_rect((w - tw) / 2 - 12, h / 2 - 20, tw + 24, 44, rgb(0x448844));
            c.text((w - tw) / 2, h / 2 - 10, label, 4, Rgba::WHITE);
        }
        c
    }

    fn menu(&mut self, but: u32) -> Option<&mut Menu> {
        (but == 3).then_some(&mut self.menu)
    }

    fn menu_hit(&mut self, _but: u32, item: usize, _r: Rectangle) -> Outcome {
        match item {
            0 => {
                self.board.selected = None;
                self.hint.clear();
            }
            1 => self.generate(now_seed()),
            2 => self.restart(),
            3 => crate::gui::wctl_resize(34 * 21 + 48, 24 * 10 + 68),
            _ => return Outcome::Quit,
        }
        Outcome::Redraw
    }

    fn input(&mut self, ev: Input, r: Rectangle) -> Outcome {
        match ev {
            Input::Key(KDEL | 'q' | 'Q') => Outcome::Quit,
            Input::Key('h' | 'H') if !self.done => {
                self.hint();
                Outcome::Redraw
            }
            Input::Key('n' | 'N') => {
                self.generate(now_seed());
                Outcome::Redraw
            }
            Input::Key('r' | 'R') => {
                self.restart();
                Outcome::Redraw
            }
            Input::Key('c' | 'C') if !self.done => {
                self.board.tiles.iter_mut().for_each(|t| *t = None);
                self.done = true;
                Outcome::Redraw
            }
            Input::Key(KBS | 'u' | 'U') => {
                self.done = false;
                self.board.undo();
                self.hint.clear();
                Outcome::Redraw
            }
            Input::Mouse(m) if m.buttons & BUTTON_1 != 0 => {
                if self.done || self.clickety || self.board.remaining() == 0 {
                    return Outcome::Nothing;
                }
                self.clickety = true;
                let (x, y) = local(r, &m);
                let Some(index) = render::mahjongg_hit(&self.board, r.dx(), r.dy(), x, y) else {
                    return Outcome::Nothing;
                };
                self.hint.clear();
                if self.board.select(index) == SelectOutcome::Won {
                    self.done = true;
                }
                Outcome::Redraw
            }
            Input::Mouse(_) => {
                self.clickety = false;
                Outcome::Nothing
            }
            _ => Outcome::Nothing,
        }
    }
}

// ---------------------------------------------------------------- memo

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MemoPhase {
    /// Every face shown until the first button press.
    Preview,
    Play,
    /// "win in N attempts!" until B1 or B3.
    Won(u32),
}

/// `memo.c`: the faces show until a click, then B1 turns over two cards
/// while held (a pair is removed on release, a mismatch turned back); B3 is
/// restart/easy/hard/exit.
pub struct MemoGui {
    pub memo: Memo,
    pub level: usize,
    pub phase: MemoPhase,
    seed: u64,
    held: bool,
    /// The pair matched during the current press, shown until release.
    pair: Vec<usize>,
    menu: Menu,
}

impl MemoGui {
    pub fn new(level: usize, seed: u64) -> Self {
        let mut gui = Self {
            memo: Memo::new(1, 1, seed),
            level,
            phase: MemoPhase::Preview,
            seed,
            held: false,
            pair: Vec::new(),
            menu: Menu::new(&["restart", "easy", "hard", "exit"]),
        };
        gui.start();
        gui
    }

    fn side(&self) -> i32 {
        (self.level as f64).sqrt() as i32
    }

    fn start(&mut self) {
        self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let sq = self.side();
        self.memo = Memo::new(self.level / 2, sq, self.seed);
        self.phase = MemoPhase::Preview;
        self.held = false;
        self.pair.clear();
    }

    /// `allocblocks`: the card rectangles inside a `w` x `h` window.
    pub fn block(&self, index: usize, w: i32, h: i32) -> (i32, i32, i32, i32) {
        let sq = self.side().max(1);
        let size = (w.min(h) - 10).max(sq);
        let (col, row) = (index as i32 % sq, index as i32 / sq);
        let (x0, y0) = (5 + size * col / sq, 5 + size * row / sq);
        let (x1, y1) = (5 + size * (col + 1) / sq, 5 + size * (row + 1) / sq);
        (x0 + 2, y0 + 2, x1 - x0 - 4, y1 - y0 - 4)
    }

    fn card_at(&self, x: i32, y: i32, w: i32, h: i32) -> Option<usize> {
        (0..self.memo.len()).find(|&i| {
            let (bx, by, bw, bh) = self.block(i, w, h);
            x >= bx && x < bx + bw && y >= by && y < by + bh
        })
    }

    fn flip_at(&mut self, r: Rectangle, m: &r9_draw::input::MouseEvent) -> bool {
        let (x, y) = local(r, m);
        let Some(i) = self.card_at(x, y, r.dx(), r.dy()) else { return false };
        let first = self.memo.first;
        let matches = self.memo.matches;
        if !self.memo.flip(i) {
            return false;
        }
        if self.memo.matches > matches
            && let Some(first) = first
        {
            self.pair = vec![first, i];
        }
        true
    }

    fn release(&mut self) {
        self.pair.clear();
        if self.memo.second.is_some() {
            self.memo.resolve();
        }
        if self.memo.is_complete() {
            self.phase = MemoPhase::Won(self.memo.moves);
        }
    }
}

impl GameGui for MemoGui {
    fn render(&self, w: i32, h: i32) -> Canvas {
        let mut c = Canvas::new(w, h);
        let back = Rgba::new(0xEA, 0xFF, 0xFF);
        let fore = rgb(0xDDDDFF);
        c.clear(back);
        if let MemoPhase::Won(attempts) = self.phase {
            let (px, py) = (w / 8, h / 4);
            c.fill_rect(px, py, w - 2 * px, h - 2 * py, fore);
            c.text(px + 5, py + 5, &format!("win in {attempts} attempts!"), 1, Rgba::BLACK);
            return c;
        }
        for (i, card) in self.memo.cards.iter().enumerate() {
            let (x, y, bw, bh) = self.block(i, w, h);
            let shown = self.phase == MemoPhase::Preview
                || card.state == CardState::FaceUp
                || self.pair.contains(&i);
            if shown {
                c.fill_rect(x, y, bw, bh, Rgba::WHITE);
                let label = ((b'A' + card.symbol % 26) as char).to_string();
                let scale = (bw / 12).max(1);
                let tw = Canvas::text_width(&label, scale);
                c.text(x + (bw - tw) / 2, y + (bh - 7 * scale) / 2, &label, scale, Rgba::BLACK);
            } else if card.state != CardState::Matched {
                c.fill_rect(x, y, bw, bh, fore);
            }
        }
        c
    }

    fn wctl_size(&self) -> Option<(i32, i32)> {
        let sq = self.side();
        let n = 48 * sq + sq * 4 + 17;
        Some((n, n))
    }

    fn menu(&mut self, but: u32) -> Option<&mut Menu> {
        (but == 3 && self.phase == MemoPhase::Play).then_some(&mut self.menu)
    }

    fn menu_hit(&mut self, _but: u32, item: usize, _r: Rectangle) -> Outcome {
        match item {
            0 => {}
            1 => self.level = 16,
            2 => self.level = 36,
            _ => return Outcome::Quit,
        }
        self.start();
        Outcome::Redraw
    }

    fn input(&mut self, ev: Input, r: Rectangle) -> Outcome {
        let Input::Mouse(m) = ev else { return Outcome::Nothing };
        match self.phase {
            MemoPhase::Preview => {
                if m.buttons == 0 {
                    return Outcome::Nothing;
                }
                self.phase = MemoPhase::Play;
                self.held = true;
                if m.buttons == BUTTON_1 {
                    self.flip_at(r, &m);
                }
                Outcome::Redraw
            }
            MemoPhase::Won(_) => {
                if m.buttons & (BUTTON_1 | BUTTON_3) != 0 {
                    self.start();
                    return Outcome::Redraw;
                }
                Outcome::Nothing
            }
            MemoPhase::Play => {
                if m.buttons == 0 {
                    if !self.held {
                        return Outcome::Nothing;
                    }
                    self.held = false;
                    self.release();
                    return Outcome::Redraw;
                }
                if !self.held && m.buttons != BUTTON_1 {
                    return Outcome::Nothing;
                }
                self.held = true;
                Outcome::redraw_if(self.flip_at(r, &m))
            }
        }
    }
}

// ---------------------------------------------------------------- life

/// `life.c`: generations every `delay` ms; 1-9 set the delay in tenths of
/// a second, 0 a second; q/Del quit.  The mouse is ignored.
pub struct LifeGui {
    pub life: Life,
    pub delay: u64,
    elapsed: u64,
}

impl LifeGui {
    pub const TICK: u64 = 100;

    pub fn new(life: Life) -> Self {
        Self { life, delay: 1000, elapsed: 0 }
    }
}

impl GameGui for LifeGui {
    fn render(&self, w: i32, h: i32) -> Canvas {
        render::render_life(&self.life, w, h)
    }

    fn tick_ms(&self) -> Option<u64> {
        Some(Self::TICK)
    }

    fn input(&mut self, ev: Input, _r: Rectangle) -> Outcome {
        match ev {
            Input::Key('q' | KDEL) => Outcome::Quit,
            Input::Key(c @ '1'..='9') => {
                self.delay = u64::from(c as u8 - b'0') * 100;
                Outcome::Nothing
            }
            Input::Key('0') => {
                self.delay = 1000;
                Outcome::Nothing
            }
            Input::Tick => {
                self.elapsed += Self::TICK;
                if self.elapsed < self.delay {
                    return Outcome::Nothing;
                }
                self.elapsed = 0;
                self.life.step();
                Outcome::Redraw
            }
            _ => Outcome::Nothing,
        }
    }
}

// ---------------------------------------------------------------- catclock, juggle

/// `catclock.c` and `juggle.c` read only the mouse, to notice resizes; r9
/// adds q/Del to quit since rio's Delete is the only other way out.
pub struct Animation<T> {
    pub state: T,
    pub tick: u64,
    step: fn(&mut T, Input, Rectangle) -> bool,
    draw: fn(&T, i32, i32) -> Canvas,
}

impl<T> Animation<T> {
    pub fn new(
        state: T,
        tick: u64,
        step: fn(&mut T, Input, Rectangle) -> bool,
        draw: fn(&T, i32, i32) -> Canvas,
    ) -> Self {
        Self { state, tick, step, draw }
    }
}

impl<T> GameGui for Animation<T> {
    fn render(&self, w: i32, h: i32) -> Canvas {
        (self.draw)(&self.state, w, h)
    }

    fn tick_ms(&self) -> Option<u64> {
        Some(self.tick)
    }

    fn input(&mut self, ev: Input, r: Rectangle) -> Outcome {
        match ev {
            Input::Key('q' | KDEL) => Outcome::Quit,
            Input::Key(_) => Outcome::Nothing,
            ev => Outcome::redraw_if((self.step)(&mut self.state, ev, r)),
        }
    }
}

pub fn catclock(clock: CatClock) -> Animation<(CatClock, u32)> {
    Animation::new(
        (clock, 0),
        250,
        |st, ev, _| {
            if ev != Input::Tick {
                return false;
            }
            st.1 = st.1.wrapping_add(1);
            if st.1 % 4 == 0 {
                st.0.time.advance(1);
            }
            st.0.tail = ((st.1 as f32) * 0.6).sin();
            true
        },
        |st, w, h| render::render_catclock(&st.0, w, h),
    )
}

pub fn juggle(juggler: Juggler) -> Animation<Juggler> {
    Animation::new(
        juggler,
        100,
        |j, ev, _| {
            if ev == Input::Tick {
                j.tick(0.1);
                return true;
            }
            false
        },
        render::render_juggle,
    )
}
