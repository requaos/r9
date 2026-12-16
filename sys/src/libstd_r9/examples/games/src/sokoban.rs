//! Sokoban: level parsing, push physics and undo, after Harvey's
//! `sys/src/games/sokoban`.

use std::collections::BTreeSet;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    pub fn delta(self) -> (i32, i32) {
        match self {
            Direction::Up => (0, -1),
            Direction::Down => (0, 1),
            Direction::Left => (-1, 0),
            Direction::Right => (1, 0),
        }
    }

    pub fn parse(ch: char) -> Option<Direction> {
        match ch.to_ascii_lowercase() {
            'u' | 'k' | '8' => Some(Direction::Up),
            'd' | 'j' | '2' => Some(Direction::Down),
            'l' | 'h' | '4' => Some(Direction::Left),
            'r' | 'w' | '6' => Some(Direction::Right),
            _ => None,
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MoveOutcome {
    Blocked,
    Moved,
    Pushed,
    Won,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct History {
    player: (i32, i32),
    pushed: Option<(i32, i32)>,
    direction: Direction,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sokoban {
    pub name: String,
    pub width: i32,
    pub height: i32,
    walls: Vec<bool>,
    pub goals: Vec<bool>,
    pub boxes: BTreeSet<(i32, i32)>,
    pub player: (i32, i32),
    history: Vec<History>,
    pub moves: u32,
    pub pushes: u32,
}

impl Sokoban {
    /// Parse Harvey's level alphabet: `#` wall, `.` goal, `$` box,
    /// `*` box on goal, `@` player, `+` player on goal, space floor.
    pub fn parse(name: &str, text: &str) -> Result<Self, String> {
        let lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
        if lines.is_empty() {
            return Err("empty level".into());
        }
        let width = lines.iter().map(|line| line.chars().count()).max().unwrap_or(0) as i32;
        let height = lines.len() as i32;
        if width == 0 {
            return Err("empty level".into());
        }
        let mut walls = vec![false; (width * height) as usize];
        let mut goals = vec![false; (width * height) as usize];
        let mut boxes = BTreeSet::new();
        let mut player = None;
        for (y, line) in lines.iter().enumerate() {
            for (x, ch) in line.chars().enumerate() {
                let index = y as i32 * width + x as i32;
                match ch {
                    '#' => walls[index as usize] = true,
                    '.' => goals[index as usize] = true,
                    '$' => {
                        boxes.insert((x as i32, y as i32));
                    }
                    '*' => {
                        goals[index as usize] = true;
                        boxes.insert((x as i32, y as i32));
                    }
                    '@' => player = Some((x as i32, y as i32)),
                    '+' => {
                        goals[index as usize] = true;
                        player = Some((x as i32, y as i32));
                    }
                    ' ' | '-' => {}
                    other => return Err(format!("bad level character {other:?}")),
                }
            }
        }
        let player = player.ok_or("level has no player")?;
        if boxes.is_empty() {
            return Err("level has no boxes".into());
        }
        let goal_count = goals.iter().filter(|goal| **goal).count();
        if goal_count != boxes.len() {
            return Err(format!("{goal_count} goals but {} boxes", boxes.len()));
        }
        Ok(Self {
            name: name.to_string(),
            width,
            height,
            walls,
            goals,
            boxes,
            player,
            history: Vec::new(),
            moves: 0,
            pushes: 0,
        })
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        Some((y * self.width + x) as usize)
    }

    pub fn is_wall(&self, x: i32, y: i32) -> bool {
        match self.index(x, y) {
            Some(index) => self.walls[index],
            None => true,
        }
    }

    pub fn is_goal(&self, x: i32, y: i32) -> bool {
        self.index(x, y).is_some_and(|index| self.goals[index])
    }

    pub fn has_box(&self, x: i32, y: i32) -> bool {
        self.boxes.contains(&(x, y))
    }

    pub fn box_on_goal(&self, x: i32, y: i32) -> bool {
        self.boxes.contains(&(x, y)) && self.is_goal(x, y)
    }

    pub fn is_solved(&self) -> bool {
        !self.boxes.is_empty() && self.boxes.iter().all(|(x, y)| self.is_goal(*x, *y))
    }

    pub fn step(&mut self, direction: Direction) -> MoveOutcome {
        let (dx, dy) = direction.delta();
        let (px, py) = self.player;
        let target = (px + dx, py + dy);
        if self.is_wall(target.0, target.1) {
            return MoveOutcome::Blocked;
        }
        let mut pushed = None;
        if self.has_box(target.0, target.1) {
            let beyond = (target.0 + dx, target.1 + dy);
            if self.is_wall(beyond.0, beyond.1) || self.has_box(beyond.0, beyond.1) {
                return MoveOutcome::Blocked;
            }
            pushed = Some(target);
        }
        self.history.push(History {
            player: self.player,
            pushed,
            direction,
        });
        if let Some(pushed_at) = pushed {
            self.boxes.remove(&pushed_at);
            self.boxes.insert((pushed_at.0 + dx, pushed_at.1 + dy));
            self.pushes += 1;
        }
        self.player = target;
        self.moves += 1;
        if self.is_solved() {
            MoveOutcome::Won
        } else if pushed.is_some() {
            MoveOutcome::Pushed
        } else {
            MoveOutcome::Moved
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(last) = self.history.pop() else { return false };
        self.player = last.player;
        if let Some(pushed_at) = last.pushed {
            let (dx, dy) = last.direction.delta();
            self.boxes.remove(&(pushed_at.0 + dx, pushed_at.1 + dy));
            self.boxes.insert(pushed_at);
            self.pushes = self.pushes.saturating_sub(1);
        }
        self.moves = self.moves.saturating_sub(1);
        true
    }

    pub fn restart(&mut self) {
        while self.undo() {}
        self.moves = 0;
        self.pushes = 0;
    }

    fn walkable(&self, x: i32, y: i32) -> bool {
        !self.is_wall(x, y) && !self.has_box(x, y)
    }

    /// Harvey's `mouse2route`: a click in line with the player that pushes
    /// the adjacent box there (`validpush`), else a walk around boxes
    /// (`findroute`).
    pub fn route_to(&self, target: (i32, i32)) -> Option<Vec<Direction>> {
        let (px, py) = self.player;
        let (qx, qy) = (target.0 - px, target.1 - py);
        if (qx, qy) == (0, 0) {
            return None;
        }
        if qx == 0 || qy == 0 {
            let (dir, count) = match (qx.signum(), qy.signum()) {
                (-1, _) => (Direction::Left, -qx),
                (1, _) => (Direction::Right, qx),
                (_, -1) => (Direction::Up, -qy),
                _ => (Direction::Down, qy),
            };
            let (dx, dy) = dir.delta();
            let pushes = self.has_box(px + dx, py + dy)
                && (2..=count + 1).all(|i| self.walkable(px + dx * i, py + dy * i));
            if pushes {
                return Some(vec![dir; count as usize]);
            }
        }
        self.find_route(target)
    }

    /// Breadth-first walk over floor and goals, trying Up, Down, Left, Right.
    pub fn find_route(&self, target: (i32, i32)) -> Option<Vec<Direction>> {
        use std::collections::{BTreeMap, VecDeque};
        if !self.walkable(target.0, target.1) {
            return None;
        }
        let mut from: BTreeMap<(i32, i32), ((i32, i32), Direction)> = BTreeMap::new();
        let mut queue = VecDeque::from([self.player]);
        while let Some(at) = queue.pop_front() {
            if at == target {
                let mut route = Vec::new();
                let mut cur = at;
                while cur != self.player {
                    let (prev, dir) = from[&cur];
                    route.push(dir);
                    cur = prev;
                }
                route.reverse();
                return Some(route);
            }
            for dir in [Direction::Up, Direction::Down, Direction::Left, Direction::Right] {
                let (dx, dy) = dir.delta();
                let next = (at.0 + dx, at.1 + dy);
                if next != self.player && !from.contains_key(&next) && self.walkable(next.0, next.1) {
                    from.insert(next, (at, dir));
                    queue.push_back(next);
                }
            }
        }
        None
    }

    pub fn render_text(&self) -> String {
        let mut out = String::new();
        for y in 0..self.height {
            for x in 0..self.width {
                let ch = if self.is_wall(x, y) {
                    '#'
                } else if (x, y) == self.player {
                    if self.is_goal(x, y) { '+' } else { '@' }
                } else if self.has_box(x, y) {
                    if self.is_goal(x, y) { '*' } else { '$' }
                } else if self.is_goal(x, y) {
                    '.'
                } else {
                    ' '
                };
                out.push(ch);
            }
            out.push('\n');
        }
        out
    }
}

/// A Harvey `.slc` collection: `;` comment lines, levels split by blank lines.
pub fn parse_collection(text: &str) -> Vec<Sokoban> {
    let mut levels = Vec::new();
    let mut current = String::new();
    let flush = |current: &mut String, levels: &mut Vec<Sokoban>| {
        if !current.trim().is_empty()
            && let Ok(level) = Sokoban::parse(&format!("level {}", levels.len() + 1), current)
        {
            levels.push(level);
        }
        current.clear();
    };
    for line in text.lines() {
        if line.starts_with(';') {
            continue;
        }
        if line.trim().is_empty() {
            flush(&mut current, &mut levels);
        } else {
            current.push_str(line);
            current.push('\n');
        }
    }
    flush(&mut current, &mut levels);
    levels
}

/// The first levels of Harvey's `sokoban/levels` collection.
pub const LEVELS: &[(&str, &str)] = &[
    (
        "intro",
        "####\n# .#\n#  ###\n#*@  #\n#  $ #\n#  ###\n####\n",
    ),
    (
        "corner",
        "######\n#    #\n# #@ #\n# $* #\n# .* #\n#    #\n######\n",
    ),
    (
        "three",
        "  ####\n###  ####\n#  .  $ #\n# #  #$ #\n# .  # $#\n#@  .   #\n#########\n",
    ),
];

#[cfg(test)]
mod tests {
    use super::{Direction, LEVELS, MoveOutcome, Sokoban};

    fn intro() -> Sokoban {
        Sokoban::parse(LEVELS[0].0, LEVELS[0].1).unwrap()
    }

    #[test]
    fn parses_harvey_level_alphabet() {
        let level = Sokoban::parse("t", "#####\n#@$.#\n#####\n").unwrap();
        assert_eq!(level.player, (1, 1));
        assert!(level.has_box(2, 1));
        assert!(level.is_goal(3, 1));
        assert!(level.is_wall(0, 0));
        assert!(!level.is_solved());
        assert!(Sokoban::parse("t", "no player") .is_err());
    }

    #[test]
    fn pushes_boxes_and_detects_a_win() {
        let mut level = Sokoban::parse("t", "#####\n#@$.#\n#####\n").unwrap();
        assert_eq!(level.step(Direction::Right), MoveOutcome::Won);
        assert!(level.is_solved());
        assert_eq!(level.pushes, 1);
        assert_eq!(level.player, (2, 1));
        assert!(level.box_on_goal(3, 1));
    }

    #[test]
    fn walls_and_boxes_block_pushes() {
        let mut level = Sokoban::parse("t", "#####\n#@$##\n#  .#\n#####\n").unwrap();
        assert_eq!(level.step(Direction::Right), MoveOutcome::Blocked);
        assert_eq!(level.player, (1, 1));
        let mut stacked = Sokoban::parse("t", "######\n#@$$..#\n######\n").unwrap();
        assert_eq!(stacked.step(Direction::Right), MoveOutcome::Blocked);
    }

    #[test]
    fn undo_restores_player_and_box() {
        let mut level = Sokoban::parse("t", "#####\n#@$.#\n#####\n").unwrap();
        level.step(Direction::Right);
        assert!(level.undo());
        assert_eq!(level.player, (1, 1));
        assert!(level.has_box(2, 1));
        assert!(!level.has_box(3, 1));
        assert!(!level.undo());
    }

    #[test]
    fn clicks_route_like_mouse2route() {
        let level = Sokoban::parse("t", "#######\n#@$  .#\n#     #\n#######\n").unwrap();
        assert_eq!(level.route_to((3, 1)), Some(vec![Direction::Right; 2]));
        assert_eq!(level.route_to((4, 1)), Some(vec![Direction::Right; 3]));
        let walk = level.route_to((3, 2)).unwrap();
        assert_eq!(walk.len(), 3);
        assert_eq!(walk[0], Direction::Down);
        assert_eq!(level.route_to((1, 1)), None);
        assert_eq!(level.route_to((0, 0)), None);
    }

    #[test]
    fn collections_split_on_blank_lines() {
        let text = "; #1\n#####\n#@$.#\n#####\n\n; #2\n######\n#@ $.#\n######\n";
        let levels = super::parse_collection(text);
        assert_eq!(levels.len(), 2);
        assert_eq!(levels[1].player, (1, 1));
    }

    #[test]
    fn every_builtin_level_parses_and_renders() {
        for (name, text) in LEVELS {
            let level = Sokoban::parse(name, text).unwrap();
            let rendered = level.render_text();
            assert_eq!(rendered.lines().count(), level.height as usize);
            assert!(rendered.contains('@') || rendered.contains('+'));
        }
        let mut level = intro();
        assert_eq!(level.step(Direction::Left), MoveOutcome::Blocked);
    }
}
