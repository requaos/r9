//! `r9-draw` renderers for every game: each paints a [`Canvas`] and
//! uploads it to the display as one image.

use std::io;

use r9_draw::display::{Display, DrawTransport};
use r9_draw::geom::ZP;
use r9_draw::{Color, RGBA32};

use crate::blockgame::BlockGame;
use crate::canvas::{Canvas, Rgba};
use crate::catclock::CatClock;
use crate::juggle::Juggler;
use crate::life::Life;
use crate::mahjongg::{Board, Tile};
use crate::memo::{CardState, Memo};
use crate::sokoban::Sokoban;
use crate::sudoku::{CELLS, SudokuGame};

/// Upload a canvas to the display's screen and flush.
pub fn paint<T: DrawTransport + 'static>(
    display: &mut Display<T>,
    canvas: &Canvas,
) -> io::Result<()> {
    let rect = display.screen_rect();
    if rect.dx() != canvas.width() || rect.dy() != canvas.height() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "canvas is {}x{}, screen is {}x{}",
                canvas.width(),
                canvas.height(),
                rect.dx(),
                rect.dy()
            ),
        ));
    }
    let mut image = display.alloc_image(rect, RGBA32, false, Color::BLACK)?;
    image.load_rgba(rect, &canvas.wire_rgba())?;
    display.draw_screen(rect, &image, None, ZP)?;
    display.flush()
}

const BLOCK_COLORS: [Rgba; 13] = [
    Rgba::DARK,
    Rgba::new(230, 200, 60),
    Rgba::new(70, 200, 210),
    Rgba::new(90, 200, 90),
    Rgba::new(150, 170, 220),
    Rgba::new(220, 80, 80),
    Rgba::new(160, 170, 80),
    Rgba::new(80, 110, 230),
    Rgba::new(230, 120, 200),
    Rgba::new(190, 120, 230),
    Rgba::new(240, 150, 70),
    Rgba::new(120, 220, 160),
    Rgba::new(220, 220, 120),
];

/// The block games' cell size in pixels.
pub fn block_cell(game: &BlockGame, width: i32, height: i32) -> i32 {
    ((height - 80) / game.rows).max(8).min((width - 160) / game.cols)
}

pub fn render_blocks(game: &BlockGame, width: i32, height: i32) -> Canvas {
    let mut canvas = Canvas::new(width, height);
    canvas.clear(Rgba::new(18, 18, 26));
    let cell = block_cell(game, width, height);
    let board_w = cell * game.cols;
    let board_h = cell * game.rows;
    let left = 12;
    let top = height - board_h - 12;
    canvas.fill_rect(left - 3, top - 3, board_w + 6, board_h + 6, Rgba::new(60, 60, 80));
    for y in 0..game.rows {
        for x in 0..game.cols {
            let value = game.cell(x, y);
            let color = if value == 0 {
                Rgba::new(30, 30, 42)
            } else {
                BLOCK_COLORS[value as usize % BLOCK_COLORS.len()]
            };
            canvas.fill_rect(left + x * cell, top + y * cell, cell - 1, cell - 1, color);
        }
    }
    if let Some(active) = game.active {
        if let Some(ghost) = game.ghost_y() {
            for (x, y) in game.cells_of(crate::blockgame::Active { y: ghost, ..active }) {
                canvas.frame_rect(
                    left + x * cell + 1,
                    top + y * cell + 1,
                    cell - 3,
                    cell - 3,
                    1,
                    Rgba::new(90, 90, 110),
                );
            }
        }
        let color = BLOCK_COLORS[game.shapes[active.shape].color as usize % BLOCK_COLORS.len()];
        for (x, y) in game.cells_of(active) {
            canvas.fill_rect(left + x * cell, top + y * cell, cell - 1, cell - 1, color);
            canvas.frame_rect(
                left + x * cell,
                top + y * cell,
                cell - 1,
                cell - 1,
                1,
                Rgba::WHITE.with_alpha(90),
            );
        }
    }
    canvas.text(12, 10, "SCORE", 2, Rgba::GREY);
    canvas.text(12, 32, &game.stats.score.to_string(), 3, Rgba::WHITE);
    canvas.text(12, 72, &format!("LINES {}", game.stats.lines), 2, Rgba::GREY);
    canvas.text(12, 94, &format!("LEVEL {}", game.stats.level), 2, Rgba::GREY);
    if let Some(next) = game.queue.first() {
        canvas.text(width - 130, 10, "NEXT", 2, Rgba::GREY);
        let shape = &game.shapes[*next];
        let orientation = &shape.orientations[0];
        let color = BLOCK_COLORS[shape.color as usize % BLOCK_COLORS.len()];
        for (x, y) in &orientation.cells {
            canvas.fill_rect(
                width - 130 + x * 16,
                36 + y * 16,
                14,
                14,
                color,
            );
        }
    }
    if let Some(held) = game.hold {
        canvas.text(width - 130, 110, "HOLD", 2, Rgba::GREY);
        let color = BLOCK_COLORS[game.shapes[held].color as usize % BLOCK_COLORS.len()];
        for (x, y) in &game.shapes[held].orientations[0].cells {
            canvas.fill_rect(width - 130 + x * 14, 136 + y * 14, 12, 12, color);
        }
    }
    if game.paused || game.game_over {
        let label = if game.game_over { "GAME OVER" } else { "PAUSED" };
        let w = Canvas::text_width(label, 4);
        canvas.fill_rect((width - w) / 2 - 12, height / 2 - 20, w + 24, 44, Rgba::new(0, 0, 0));
        canvas.text((width - w) / 2, height / 2 - 10, label, 4, Rgba::WHITE);
    }
    canvas
}

pub fn render_life(life: &Life, width: i32, height: i32) -> Canvas {
    let mut canvas = Canvas::new(width, height);
    canvas.clear(Rgba::new(10, 16, 12));
    let cell = (width / life.width).max(1).min(height / life.height).max(1);
    let offset_x = (width - cell * life.width) / 2;
    let offset_y = (height - cell * life.height) / 2;
    for y in 0..life.height {
        for x in 0..life.width {
            if life.alive(x, y) {
                canvas.fill_rect(
                    offset_x + x * cell,
                    offset_y + y * cell,
                    cell.max(1),
                    cell.max(1),
                    Rgba::new(90, 230, 120),
                );
            }
        }
    }
    canvas.text(8, 8, &format!("GEN {}", life.population()), 1, Rgba::GREY);
    canvas
}

/// Sokoban cell size and board origin inside a `width` x `height` window.
pub fn sokoban_geometry(level: &Sokoban, width: i32, height: i32) -> (i32, i32, i32) {
    let cell = (width / level.width.max(1)).min(height / level.height.max(1)).max(4);
    (cell, (width - cell * level.width) / 2, (height - cell * level.height) / 2)
}

pub fn render_sokoban(level: &Sokoban, width: i32, height: i32) -> Canvas {
    let mut canvas = Canvas::new(width, height);
    canvas.clear(Rgba::new(26, 20, 16));
    let (cell, offset_x, offset_y) = sokoban_geometry(level, width, height);
    for y in 0..level.height {
        for x in 0..level.width {
            let px = offset_x + x * cell;
            let py = offset_y + y * cell;
            if level.is_wall(x, y) {
                canvas.fill_rect(px, py, cell, cell, Rgba::new(110, 90, 70));
                canvas.frame_rect(px, py, cell, cell, 2, Rgba::new(80, 64, 50));
            } else {
                canvas.fill_rect(px, py, cell, cell, Rgba::new(42, 34, 28));
                if level.is_goal(x, y) {
                    canvas.disc(px + cell / 2, py + cell / 2, cell / 6, Rgba::new(220, 180, 80));
                }
                if level.has_box(x, y) {
                    let color = if level.is_goal(x, y) {
                        Rgba::new(240, 190, 60)
                    } else {
                        Rgba::new(180, 130, 70)
                    };
                    canvas.fill_rect(px + 2, py + 2, cell - 4, cell - 4, color);
                    canvas.frame_rect(px + 2, py + 2, cell - 4, cell - 4, 2, Rgba::new(90, 60, 30));
                }
                if (x, y) == level.player {
                    canvas.disc(px + cell / 2, py + cell / 2, cell / 3, Rgba::new(230, 230, 240));
                    canvas.disc(px + cell / 2, py + cell / 2 - cell / 8, cell / 8, Rgba::BLACK);
                }
            }
        }
    }
    canvas.text(8, 8, &format!("MOVES {}  PUSHES {}", level.moves, level.pushes), 1, Rgba::WHITE);
    canvas
}

pub fn render_sudoku(game: &SudokuGame, width: i32, height: i32) -> Canvas {
    let mut canvas = Canvas::new(width, height);
    canvas.clear(Rgba::new(22, 22, 30));
    let size = height.min(width - 10);
    let cell = size / 9;
    let offset_x = (width - cell * 9) / 2;
    let offset_y = 6;
    canvas.fill_rect(offset_x, offset_y, cell * 9, cell * 9, Rgba::new(240, 240, 235));
    for index in 0..CELLS {
        let row = index / 9;
        let col = index % 9;
        let x = offset_x + col as i32 * cell;
        let y = offset_y + row as i32 * cell;
        if game.has_conflict(index) {
            canvas.fill_rect(x + 1, y + 1, cell - 2, cell - 2, Rgba::new(240, 170, 165));
        }
        if game.selected == Some(index) {
            canvas.fill_rect(x + 1, y + 1, cell - 2, cell - 2, Rgba::new(180, 210, 245));
        }
        let value = game.puzzle.grid[index];
        if value != 0 {
            let color = if game.puzzle.givens[index] {
                Rgba::BLACK
            } else {
                Rgba::new(30, 70, 190)
            };
            let text = value.to_string();
            let scale = (cell / 14).max(1);
            let w = Canvas::text_width(&text, scale);
            canvas.text(x + (cell - w) / 2, y + (cell - 7 * scale) / 2, &text, scale, color);
        } else if game.notes[index] != 0 {
            for digit in 1..=9u8 {
                if game.notes[index] & (1 << digit) != 0 {
                    let x = offset_x + col as i32 * cell + ((digit as i32 - 1) % 3) * (cell / 3) + 2;
                    let y = offset_y + row as i32 * cell + ((digit as i32 - 1) / 3) * (cell / 3) + 2;
                    canvas.text(x, y, &digit.to_string(), 1, Rgba::GREY);
                }
            }
        }
        let line = if row % 3 == 0 { 2 } else { 1 };
        if col % 3 == 0 {
            canvas.fill_rect(x, y, 2, cell, Rgba::new(60, 60, 90));
        }
        canvas.fill_rect(x, y, cell, line, Rgba::new(120, 120, 140));
        canvas.fill_rect(x, y, line, cell, Rgba::new(120, 120, 140));
    }
    canvas.frame_rect(offset_x, offset_y, cell * 9, cell * 9, 2, Rgba::new(40, 40, 60));
    canvas
}

fn tile_color(tile: Tile) -> Rgba {
    match tile {
        Tile::Character(n) => Rgba::new(230, 120 + n * 8, 90),
        Tile::Bamboo(n) => Rgba::new(80, 180, 110 + n * 6),
        Tile::Circle(n) => Rgba::new(90, 140, 220 + n * 3),
        Tile::Wind(n) => Rgba::new(200, 200, 200 - n * 20),
        Tile::Dragon(n) => Rgba::new(220, 80 + n * 40, 80),
        Tile::Flower(_) => Rgba::new(240, 160, 210),
        Tile::Season(_) => Rgba::new(230, 210, 110),
    }
}

/// Each live tile's rectangle `(index, x, y, w, h)`, bottom layer first.
pub fn mahjongg_rects(board: &Board, width: i32, height: i32) -> Vec<(usize, i32, i32, i32, i32)> {
    let tile_w = 34;
    let tile_h = 24;
    let layer_dx = 4;
    let layer_dy = -4;
    let max_x = board.slots.iter().map(|slot| slot.x).max().unwrap_or(0) + 2;
    let max_y = board.slots.iter().map(|slot| slot.y).max().unwrap_or(0) + 2;
    let scale_x = ((width - 40) / max_x.max(1)).clamp(6, tile_w);
    let scale_y = ((height - 60) / max_y.max(1)).clamp(5, tile_h);
    let offset_x = (width - max_x * scale_x) / 2;
    let offset_y = (height - max_y * scale_y) / 2;
    let mut order: Vec<usize> = (0..board.len()).filter(|i| board.tile(*i).is_some()).collect();
    order.sort_by_key(|index| board.slots[*index].layer);
    order
        .into_iter()
        .map(|index| {
            let slot = board.slots[index];
            let x = offset_x + slot.x * scale_x / 2 + slot.layer * layer_dx;
            let y = offset_y + slot.y * scale_y / 2 + slot.layer * layer_dy;
            (index, x, y, scale_x + 2, scale_y + 2)
        })
        .collect()
}

/// Harvey's `findclick`: the topmost live tile under window point (x, y).
pub fn mahjongg_hit(board: &Board, width: i32, height: i32, x: i32, y: i32) -> Option<usize> {
    mahjongg_rects(board, width, height)
        .into_iter()
        .rev()
        .find(|&(_, tx, ty, w, h)| x >= tx && x < tx + w && y >= ty && y < ty + h)
        .map(|(index, ..)| index)
}

pub fn render_mahjongg(board: &Board, width: i32, height: i32) -> Canvas {
    render_mahjongg_lit(board, width, height, &[])
}

/// Mahjongg with the tiles in `lit` outlined, as Harvey marks a hint.
pub fn render_mahjongg_lit(board: &Board, width: i32, height: i32, lit: &[usize]) -> Canvas {
    let mut canvas = Canvas::new(width, height);
    canvas.clear(Rgba::new(18, 50, 28));
    for (index, x, y, w, h) in mahjongg_rects(board, width, height) {
        let Some(tile) = board.tile(index) else { continue };
        let base = tile_color(tile);
        canvas.fill_rect(x + 2, y + 2, w, h, Rgba::new(0, 0, 0).with_alpha(90));
        canvas.fill_rect(x, y, w, h, Rgba::new(245, 240, 225));
        canvas.frame_rect(x, y, w, h, 1, Rgba::new(140, 130, 110));
        canvas.fill_rect(x + 3, y + 3, (w - 6).max(1), (h - 6).max(1), base);
        canvas.text(x + 4, y + (h - 7) / 2, &tile.label(), 1, Rgba::BLACK);
        if board.selected == Some(index) || lit.contains(&index) {
            canvas.frame_rect(x - 1, y - 1, w + 2, h + 2, 2, Rgba::new(255, 230, 80));
        }
    }
    canvas.text(8, 8, &format!("LEFT {}  MATCHES {}", board.remaining(), board.matches), 1, Rgba::WHITE);
    canvas
}

pub fn render_catclock(clock: &CatClock, width: i32, height: i32) -> Canvas {
    let mut canvas = Canvas::new(width, height);
    canvas.clear(Rgba::new(240, 220, 190));
    let cx = width / 2;
    let cy = height / 2 + 8;
    let radius = (width.min(height) / 2 - 18).max(24);
    canvas.disc(cx, cy, radius, Rgba::new(210, 160, 90));
    canvas.circle(cx, cy, radius, 3, Rgba::new(90, 60, 30));
    for tick in 0..12 {
        let angle = tick as f32 * 30.0;
        let (sin, cos) = angle.to_radians().sin_cos();
        let inner = radius as f32 - 10.0;
        let outer = radius as f32 - 3.0;
        canvas.line(
            cx + (sin * inner) as i32,
            cy - (cos * inner) as i32,
            cx + (sin * outer) as i32,
            cy - (cos * outer) as i32,
            Rgba::new(90, 60, 30),
        );
    }
    let hand = |angle: f32, length: f32| {
        let (sin, cos) = angle.to_radians().sin_cos();
        ((cx as f32 + sin * length) as i32, (cy as f32 - cos * length) as i32)
    };
    let hour = hand(clock.hour_angle(), radius as f32 * 0.5);
    canvas.thick_line(cx, cy, hour.0, hour.1, 5, Rgba::BLACK);
    let minute = hand(clock.minute_angle(), radius as f32 * 0.75);
    canvas.thick_line(cx, cy, minute.0, minute.1, 3, Rgba::BLACK);
    let second = hand(clock.second_angle(), radius as f32 * 0.85);
    canvas.line(cx, cy, second.0, second.1, Rgba::RED);
    let ear_y = cy - radius + 10;
    canvas.thick_line(cx - radius / 2, ear_y + 16, cx - radius / 3, ear_y - 18, 6, Rgba::new(210, 160, 90));
    canvas.thick_line(cx + radius / 2, ear_y + 16, cx + radius / 3, ear_y - 18, 6, Rgba::new(210, 160, 90));
    let eye_y = cy - radius / 3;
    let eye_dx = radius as f32 * 0.22 + clock.eye.0 * 0.4;
    let eye_dy = clock.eye.1 * 0.4;
    for side in [-1.0f32, 1.0] {
        let ex = cx + (side * eye_dx) as i32;
        let ey = eye_y + eye_dy as i32;
        if clock.blinking {
            canvas.fill_rect(ex - 10, ey - 1, 20, 3, Rgba::BLACK);
        } else {
            canvas.disc(ex, ey, 9, Rgba::WHITE);
            canvas.circle(ex, ey, 9, 1, Rgba::BLACK);
            canvas.disc(ex + (clock.eye.0 * 0.12) as i32, ey + (clock.eye.1 * 0.12) as i32, 4, Rgba::BLACK);
        }
    }
    let nose_y = cy + radius / 4;
    canvas.disc(cx, nose_y, 4, Rgba::new(180, 90, 90));
    let tail_x = cx + radius - 4;
    let tail_y = cy + radius / 2;
    let (tail_sin, tail_cos) = clock.tail.to_radians().sin_cos();
    canvas.thick_line(
        tail_x,
        tail_y,
        tail_x + (tail_cos * 44.0) as i32,
        tail_y + (tail_sin * 30.0) as i32,
        5,
        Rgba::new(180, 130, 70),
    );
    canvas.text(8, height - 18, &format!("{:02}:{:02}:{:02}", clock.time.hour, clock.time.minute, clock.time.second), 2, Rgba::BLACK);
    canvas
}

pub fn render_juggle(juggler: &Juggler, width: i32, height: i32) -> Canvas {
    let mut canvas = Canvas::new(width, height);
    canvas.clear(Rgba::new(20, 20, 40));
    canvas.fill_rect(0, height - 30, width, 30, Rgba::new(50, 40, 30));
    canvas.disc(juggler.left_hand.0 as i32, juggler.left_hand.1 as i32, 9, Rgba::new(220, 200, 170));
    canvas.disc(juggler.right_hand.0 as i32, juggler.right_hand.1 as i32, 9, Rgba::new(220, 200, 170));
    for (i, ball) in juggler.balls().iter().enumerate() {
        canvas.disc(ball.x as i32, ball.y as i32, 8, BLOCK_COLORS[1 + i % 12]);
        canvas.circle(ball.x as i32, ball.y as i32, 8, 1, Rgba::BLACK);
    }
    canvas.text(8, 8, &format!("{} BALLS", juggler.siteswap.balls()), 1, Rgba::WHITE);
    canvas.text(8, 20, &juggler.siteswap.notation(), 1, Rgba::GREY);
    canvas
}

pub fn render_memo(memo: &Memo, width: i32, height: i32) -> Canvas {
    let mut canvas = Canvas::new(width, height);
    canvas.clear(Rgba::new(30, 40, 55));
    let cols = memo.cols;
    let card_w = (width - 20) / cols.max(1) - 8;
    let card_h = (height - 40) / memo.rows.max(1) - 8;
    for (index, card) in memo.cards.iter().enumerate() {
        let col = index as i32 % cols;
        let row = index as i32 / cols;
        let x = 10 + col * (card_w + 8);
        let y = 10 + row * (card_h + 8);
        let (color, label) = match card.state {
            CardState::FaceDown => (Rgba::new(50, 100, 160), String::new()),
            CardState::FaceUp => {
                (Rgba::new(245, 240, 220), ((b'A' + card.symbol % 26) as char).to_string())
            }
            CardState::Matched => {
                (Rgba::new(100, 180, 120), ((b'A' + card.symbol % 26) as char).to_string())
            }
        };
        canvas.fill_rect(x, y, card_w, card_h, color);
        canvas.frame_rect(x, y, card_w, card_h, 2, Rgba::new(20, 20, 30));
        if card.state != CardState::FaceDown {
            let scale = (card_w / 20).max(1);
            let w = Canvas::text_width(&label, scale);
            canvas.text(x + (card_w - w) / 2, y + (card_h - 7 * scale) / 2, &label, scale, Rgba::BLACK);
        }
    }
    canvas.text(10, height - 16, &format!("MOVES {}  SCORE {}", memo.moves, memo.score()), 1, Rgba::WHITE);
    canvas
}

pub fn render_ana(words: &[String], width: i32, height: i32) -> Canvas {
    let mut lines = vec!["ANAGRAMS".to_string()];
    lines.extend(words.iter().cloned());
    render_panel("ANA", &lines, width, height)
}

pub fn render_festoon(memo: &str, width: i32, height: i32) -> Canvas {
    let lines: Vec<String> = memo.lines().map(str::to_string).collect();
    render_panel("FESTOON", &lines, width, height)
}

pub fn render_blabs(text: &str, width: i32, height: i32) -> Canvas {
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    render_panel("BLABS", &lines, width, height)
}

pub fn render_jukebox(jukebox: &crate::audio::Jukebox, width: i32, height: i32) -> Canvas {
    let mut lines = Vec::new();
    for (index, track) in jukebox.playlist.tracks.iter().enumerate() {
        let marker = if index == jukebox.current { ">" } else { " " };
        lines.push(format!("{marker} {}. {}  {}s", index + 1, track.title, track.seconds));
    }
    if lines.is_empty() {
        lines.push("(empty playlist)".to_string());
    }
    render_panel("JUKEBOX", &lines, width, height)
}

/// A generic text panel shared by the word and music tools.
pub fn render_panel(title: &str, lines: &[String], width: i32, height: i32) -> Canvas {
    let mut canvas = Canvas::new(width, height);
    canvas.clear(Rgba::new(16, 18, 24));
    canvas.fill_rect(0, 0, width, 26, Rgba::new(40, 60, 90));
    canvas.text(8, 7, title, 2, Rgba::WHITE);
    let mut y = 36;
    for line in lines {
        if y + 8 > height {
            break;
        }
        canvas.text(8, y, line, 1, Rgba::new(210, 215, 225));
        y += 11;
    }
    canvas
}

#[cfg(test)]
mod tests {
    use super::{Canvas, render_blocks, render_life, render_panel};
    use crate::blockgame::{BlockGame, PieceSet};
    use crate::life::{Life, Rule};

    #[test]
    fn block_renderer_draws_the_active_piece() {
        let game = BlockGame::new(PieceSet::Tetromino, 1);
        let canvas = render_blocks(&game, 420, 620);
        assert_eq!(canvas.width(), 420);
        let active = game.active.unwrap();
        let (x, y) = game.cells_of(active)[0];
        let cell = ((620 - 80) / game.rows).min((420 - 160) / game.cols);
        let px = 12 + x * cell + 2;
        let py = 620 - cell * game.rows - 12 + y * cell + 2;
        assert_ne!(canvas.pixel(px, py), Some(super::Rgba::DARK));
    }

    #[test]
    fn life_and_panel_renderers_fill_their_backgrounds() {
        let mut life = Life::new(16, 16, Rule::CONWAY);
        life.stamp(2, 2, &[(0, 0)]);
        let canvas = render_life(&life, 128, 128);
        assert!(canvas.pixels().iter().any(|pixel| pixel.g > pixel.r));
        let panel = render_panel("TITLE", &["first line".to_string()], 200, 80);
        assert_eq!(panel.pixel(0, 0), Some(super::Rgba::new(40, 60, 90)));
        assert!(Canvas::text_width("abc", 1) == 18);
    }
}
