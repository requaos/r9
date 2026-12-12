//! Conway's Game of Life and its rule-table relatives, after Harvey's
//! `sys/src/games/life.c`.

use crate::rng::Rng;

/// A birth/survival rule, as in `B3/S23`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Rule {
    pub birth: u16,
    pub survive: u16,
}

impl Rule {
    pub const CONWAY: Rule = Rule { birth: 0b1000, survive: 0b1100 };
    pub const HIGHLIFE: Rule = Rule { birth: 0b0100_1000, survive: 0b1100 };

    pub fn parse(text: &str) -> Option<Rule> {
        let text: String =
            text.chars().filter(|ch| !ch.is_whitespace()).collect::<String>().to_ascii_uppercase();
        let text = text.as_str();
        let (birth, survive) = if let Some(rest) = text.strip_prefix('B') {
            let (b, s) = rest.split_once('/')?;
            (b, s.strip_prefix('S')?)
        } else if let Some(rest) = text.strip_prefix("RULE=B") {
            let (b, s) = rest.split_once('/')?;
            (b, s.strip_prefix('S')?)
        } else {
            return None;
        };
        Some(Rule { birth: digits(birth)?, survive: digits(survive)? })
    }

    pub fn to_notation(self) -> String {
        format!("B{}/S{}", bits(self.birth), bits(self.survive))
    }

    pub fn births(self, neighbours: u8) -> bool {
        neighbours < 16 && self.birth & (1 << neighbours) != 0
    }
}

fn digits(text: &str) -> Option<u16> {
    let mut mask = 0u16;
    for ch in text.chars() {
        let digit = ch.to_digit(10)?;
        if digit > 8 {
            return None;
        }
        mask |= 1 << digit;
    }
    Some(mask)
}

fn bits(mask: u16) -> String {
    (0..9).filter(|n| mask & (1 << n) != 0).map(|n| n.to_string()).collect()
}

/// Parsed run-length pattern: cells, width, height and an optional rule.
pub type RlePattern = (Vec<(i32, i32)>, i32, i32, Option<Rule>);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Life {
    pub width: i32,
    pub height: i32,
    pub rule: Rule,
    cells: Vec<bool>,
    scratch: Vec<bool>,
}

impl Life {
    pub fn new(width: i32, height: i32, rule: Rule) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        let count = (width * height) as usize;
        Self { width, height, rule, cells: vec![false; count], scratch: vec![false; count] }
    }

    #[inline]
    pub fn alive(&self, x: i32, y: i32) -> bool {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return false;
        }
        self.cells[(y * self.width + x) as usize]
    }

    pub fn set(&mut self, x: i32, y: i32, alive: bool) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        self.cells[(y * self.width + x) as usize] = alive;
    }

    pub fn toggle(&mut self, x: i32, y: i32) {
        let value = self.alive(x, y);
        self.set(x, y, !value);
    }

    pub fn clear(&mut self) {
        self.cells.fill(false);
    }

    pub fn population(&self) -> u32 {
        self.cells.iter().filter(|cell| **cell).count() as u32
    }

    pub fn neighbours(&self, x: i32, y: i32) -> u8 {
        let mut count = 0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                if self.alive(x + dx, y + dy) {
                    count += 1;
                }
            }
        }
        count
    }

    /// One generation; cells outside the grid count as dead.
    pub fn step(&mut self) {
        for y in 0..self.height {
            for x in 0..self.width {
                let count = self.neighbours(x, y);
                let next = if self.alive(x, y) {
                    self.rule.survive & (1 << count) != 0
                } else {
                    self.rule.birth & (1 << count) != 0
                };
                self.scratch[(y * self.width + x) as usize] = next;
            }
        }
        std::mem::swap(&mut self.cells, &mut self.scratch);
    }

    pub fn step_many(&mut self, generations: u32) {
        for _ in 0..generations {
            self.step();
        }
    }

    pub fn randomize(&mut self, seed: u64, percent: u32) {
        let mut rng = Rng::new(seed);
        for cell in &mut self.cells {
            *cell = rng.chance(percent);
        }
    }

    pub fn stamp(&mut self, x: i32, y: i32, pattern: &[(i32, i32)]) {
        for (dx, dy) in pattern {
            self.set(x + dx, y + dy, true);
        }
    }

    /// Parse a run-length encoded pattern (`x = 3, y = 3, rule = B3/S23`).
    pub fn parse_rle(text: &str) -> Option<RlePattern> {
        let mut rule = None;
        let mut width = 0;
        let mut height = 0;
        let mut body = String::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("x") {
                for field in rest.split(',') {
                    let field = field.trim();
                    if let Some(value) = field.strip_prefix("x =").or_else(|| field.strip_prefix("x=")) {
                        width = value.trim().parse().ok()?;
                    } else if let Some(value) =
                        field.strip_prefix("y =").or_else(|| field.strip_prefix("y="))
                    {
                        height = value.trim().parse().ok()?;
                    } else if let Some(value) =
                        field.strip_prefix("rule =").or_else(|| field.strip_prefix("rule="))
                    {
                        rule = Rule::parse(value.trim());
                    }
                }
            } else {
                body.push_str(line);
            }
        }
        let mut cells = Vec::new();
        let (mut x, mut y) = (0, 0);
        let mut count = 0usize;
        for ch in body.chars() {
            match ch {
                '0'..='9' => count = count * 10 + ch.to_digit(10)? as usize,
                'b' => {
                    x += count.max(1) as i32;
                    count = 0;
                }
                'o' => {
                    for _ in 0..count.max(1) {
                        cells.push((x, y));
                        x += 1;
                    }
                    count = 0;
                }
                '$' => {
                    y += count.max(1) as i32;
                    x = 0;
                    count = 0;
                }
                '!' => break,
                _ => {}
            }
        }
        if width == 0 {
            width = cells.iter().map(|c| c.0).max().unwrap_or(0) + 1;
        }
        if height == 0 {
            height = cells.iter().map(|c| c.1).max().unwrap_or(0) + 1;
        }
        Some((cells, width, height, rule))
    }
}

#[cfg(test)]
mod tests {
    use super::{Life, Rule};

    #[test]
    fn blinker_oscillates_with_period_two() {
        let mut life = Life::new(5, 5, Rule::CONWAY);
        life.stamp(1, 2, &[(0, 0), (1, 0), (2, 0)]);
        assert_eq!(life.population(), 3);
        life.step();
        assert!(life.alive(2, 1) && life.alive(2, 2) && life.alive(2, 3));
        assert_eq_population(&life, 3);
        life.step();
        assert!(life.alive(1, 2) && life.alive(2, 2) && life.alive(3, 2));
    }

    fn assert_eq_population(life: &Life, value: u32) {
        assert_eq!(life.population(), value);
    }

    #[test]
    fn block_is_still_life() {
        let mut life = Life::new(6, 6, Rule::CONWAY);
        life.stamp(2, 2, &[(0, 0), (1, 0), (0, 1), (1, 1)]);
        life.step_many(10);
        assert_eq!(life.population(), 4);
        assert!(life.alive(2, 2) && life.alive(3, 2) && life.alive(2, 3) && life.alive(3, 3));
    }

    #[test]
    fn highlife_rule_births_on_six() {
        let rule = Rule::parse("B36/S23").unwrap();
        assert!(rule.births(6));
        assert_eq!(rule.to_notation(), "B36/S23");
        assert_eq!(Rule::parse("rule = B3/S23"), Some(Rule::CONWAY));
        assert!(Rule::parse("nonsense").is_none());
    }

    #[test]
    fn rle_parses_glider_and_rule() {
        let rle = "x = 3, y = 3, rule = B3/S23\nbob$2bo$3o!";
        let (cells, width, height, rule) = Life::parse_rle(rle).unwrap();
        assert_eq!((width, height), (3, 3));
        assert_eq!(cells.len(), 5);
        assert_eq!(rule, Some(Rule::CONWAY));
        let mut life = Life::new(8, 8, Rule::CONWAY);
        life.stamp(1, 1, &cells);
        assert_eq!(life.population(), 5);
        life.step();
        assert!(life.population() >= 5);
    }

    #[test]
    fn random_fill_is_reproducible() {
        let mut a = Life::new(16, 16, Rule::CONWAY);
        let mut b = Life::new(16, 16, Rule::CONWAY);
        a.randomize(7, 50);
        b.randomize(7, 50);
        assert!(a == b);
        assert!(a.population() > 0);
    }
}
