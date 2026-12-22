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

/// Harvey's `default.tileset` sprite dimensions (`Facex × Facey`, 9 cols × 5 rows = 486×340).
const MJ_FACE_W: u32 = 54;
const MJ_FACE_H: u32 = 68;
const MJ_DEFAULT_TILESET_PATH: &str = "/sys/games/lib/mahjongg/tilesets/default.tileset";
const MJ_DEFAULT_BG_PATH: &str = "/sys/games/lib/mahjongg/backgrounds/default.bit";
const MJ_EMBEDDED_TILESET: &[u8] =
    include_bytes!("../../../../../games/lib/mahjongg/tilesets/default.tileset");
const MJ_EMBEDDED_BG: &[u8] =
    include_bytes!("../../../../../games/lib/mahjongg/backgrounds/default.bit");

/// Decoded RGBA bitmap from a Plan 9 `image(6)` file.
#[derive(Clone, Debug)]
pub struct DecodedArt {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Graphical Mahjongg tileset + optional background loaded from Harvey's Plan 9 assets.
#[derive(Clone, Debug)]
pub struct MahjonggArt {
    pub tileset: DecodedArt,
    pub background: Option<DecodedArt>,
}

fn decode_plan9_image(bytes: &[u8]) -> Option<DecodedArt> {
    let img = r9_draw::imagefile::read_image(bytes, 16 << 20).ok()?;
    let chan = r9_draw::color::Channel::from_ctl_name(&img.header.chan)?;
    let rgba = chan.unpack_rgba(img.header.rect, &img.pixels)?;
    let width = img.header.rect.dx().max(0) as u32;
    let height = img.header.rect.dy().max(0) as u32;
    if width == 0 || height == 0 || rgba.len() != (width as usize * height as usize * 4) {
        return None;
    }
    Some(DecodedArt { width, height, rgba })
}

impl MahjonggArt {
    /// Load a tileset/background from explicit paths, falling back to
    /// `/sys/games/lib/mahjongg` and finally the embedded Harvey assets.
    pub fn load(tileset_path: Option<&str>, bg_path: Option<&str>) -> Option<Self> {
        let tileset_bytes = tileset_path
            .and_then(|p| std::fs::read(p).ok())
            .or_else(|| std::fs::read(MJ_DEFAULT_TILESET_PATH).ok());
        let tileset = tileset_bytes
            .as_deref()
            .and_then(decode_plan9_image)
            .or_else(|| decode_plan9_image(MJ_EMBEDDED_TILESET))?;
        let bg_bytes = bg_path
            .and_then(|p| std::fs::read(p).ok())
            .or_else(|| std::fs::read(MJ_DEFAULT_BG_PATH).ok());
        let background = bg_bytes
            .as_deref()
            .and_then(decode_plan9_image)
            .or_else(|| decode_plan9_image(MJ_EMBEDDED_BG));
        Some(Self { tileset, background })
    }

    pub fn default_cached() -> Option<&'static Self> {
        static CACHE: std::sync::OnceLock<Option<MahjonggArt>> = std::sync::OnceLock::new();
        CACHE.get_or_init(|| Self::load(None, None)).as_ref()
    }
}

/// Sprite `(col, row)` in Harvey's 9×5 `default.tileset` (`level.c:indexpt`).
fn tile_sprite_cell(tile: Tile) -> (u32, u32) {
    match tile {
        Tile::Character(n) => ((n.saturating_sub(1) as u32).min(8), 0),
        Tile::Bamboo(n) => ((n.saturating_sub(1) as u32).min(8), 1),
        Tile::Circle(n) => ((n.saturating_sub(1) as u32).min(8), 2),
        Tile::Season(n) => ((n as u32).min(3), 3),
        Tile::Wind(n) => (4 + (n as u32).min(3), 3),
        Tile::Flower(n) => ((n as u32).min(3), 4),
        Tile::Dragon(n) => (4 + (n as u32).min(2), 4),
    }
}

fn blit_scaled_art(
    canvas: &mut Canvas,
    src: &DecodedArt,
    sx: u32,
    sy: u32,
    sw: u32,
    sh: u32,
    dx: i32,
    dy: i32,
    dw: i32,
    dh: i32,
) {
    if dw <= 0 || dh <= 0 || sw == 0 || sh == 0 || sx + sw > src.width || sy + sh > src.height {
        return;
    }
    let src_stride = src.width as usize * 4;
    for row in 0..dh {
        let py = dy + row;
        if py < 0 || py >= canvas.height() {
            continue;
        }
        let fy = (row as u64 * sh as u64 * 256) / dh as u64;
        let y0 = (fy >> 8) as u32;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = (fy & 255) as u32;
        let row0 = (sy + y0) as usize * src_stride;
        let row1 = (sy + y1) as usize * src_stride;
        for col in 0..dw {
            let px = dx + col;
            if px < 0 || px >= canvas.width() {
                continue;
            }
            let fx = (col as u64 * sw as u64 * 256) / dw as u64;
            let x0 = (fx >> 8) as u32;
            let x1 = (x0 + 1).min(sw - 1);
            let wx = (fx & 255) as u32;
            let i00 = row0 + (sx + x0) as usize * 4;
            let i10 = row0 + (sx + x1) as usize * 4;
            let i01 = row1 + (sx + x0) as usize * 4;
            let i11 = row1 + (sx + x1) as usize * 4;
            let w00 = (256 - wx) * (256 - wy);
            let w10 = wx * (256 - wy);
            let w01 = (256 - wx) * wy;
            let w11 = wx * wy;
            let b = |c: usize| -> u8 {
                ((src.rgba[i00 + c] as u32 * w00
                    + src.rgba[i10 + c] as u32 * w10
                    + src.rgba[i01 + c] as u32 * w01
                    + src.rgba[i11 + c] as u32 * w11
                    + 32768)
                    >> 16) as u8
            };
            canvas.set(px, py, Rgba::new(b(0), b(1), b(2)));
        }
    }
}

/// Each live tile's rectangle `(index, x, y, w, h)`, bottom layer first.
/// Uses Harvey's portrait `54:68` tile proportions and upward-left 3D stacking.
pub fn mahjongg_rects(board: &Board, width: i32, height: i32) -> Vec<(usize, i32, i32, i32, i32)> {
    let max_x = board.slots.iter().map(|slot| slot.x).max().unwrap_or(0) + 2;
    let max_y = board.slots.iter().map(|slot| slot.y).max().unwrap_or(0) + 2;
    let max_layer = board.slots.iter().map(|slot| slot.layer).max().unwrap_or(0);
    let pad_x = 16;
    let pad_top = 24;
    let pad_bot = 12;
    let avail_w = (width - pad_x * 2).max(16);
    let avail_h = (height - pad_top - pad_bot).max(16);
    // Board spans `max_x / 2` tile widths + layer offset, and `max_y / 2` tile heights + layer offset.
    let eff_cols = max_x as f32 * 0.5 + max_layer as f32 * (6.0 / 54.0);
    let eff_rows = max_y as f32 * 0.5 + max_layer as f32 * (6.0 / 68.0);
    let scale = (avail_w as f32 / (eff_cols.max(1.0) * MJ_FACE_W as f32))
        .min(avail_h as f32 / (eff_rows.max(1.0) * MJ_FACE_H as f32));
    let tile_w = ((MJ_FACE_W as f32 * scale).floor() as i32).clamp(12, 81);
    let tile_h = ((MJ_FACE_H as f32 * scale).floor() as i32).clamp(15, 102);
    let layer_dx = -((tile_w + 4) / 9).max(2);
    let layer_dy = -((tile_h + 5) / 11).max(2);
    let board_w = (max_x * tile_w) / 2 + max_layer * (-layer_dx);
    let board_h = (max_y * tile_h) / 2 + max_layer * (-layer_dy);
    let offset_x = (width - board_w) / 2 + max_layer * (-layer_dx);
    let offset_y = pad_top + (avail_h - board_h).max(0) / 2 + max_layer * (-layer_dy);

    let mut order: Vec<usize> = (0..board.len()).filter(|i| board.tile(*i).is_some()).collect();
    order.sort_by_key(|index| {
        let s = board.slots[*index];
        (s.layer, s.y, s.x)
    });
    order
        .into_iter()
        .map(|index| {
            let slot = board.slots[index];
            let x = offset_x + (slot.x * tile_w) / 2 + slot.layer * layer_dx;
            let y = offset_y + (slot.y * tile_h) / 2 + slot.layer * layer_dy;
            (index, x, y, tile_w, tile_h)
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
    render_mahjongg_with_art(board, width, height, lit, MahjonggArt::default_cached())
}

/// Render Mahjongg using Harvey's graphical tileset/background when available.
pub fn render_mahjongg_with_art(
    board: &Board,
    width: i32,
    height: i32,
    lit: &[usize],
    art: Option<&MahjonggArt>,
) -> Canvas {
    let mut canvas = Canvas::new(width, height);
    if let Some(bg) = art.and_then(|a| a.background.as_ref()) {
        blit_scaled_art(&mut canvas, bg, 0, 0, bg.width, bg.height, 0, 0, width, height);
    } else {
        canvas.clear(Rgba::new(18, 50, 28));
    }
    for (index, x, y, w, h) in mahjongg_rects(board, width, height) {
        let Some(tile) = board.tile(index) else { continue };
        // Subtle 3D drop shadow under each tile.
        canvas.fill_rect(x + 2, y + 2, w, h, Rgba::new(0, 0, 0).with_alpha(95));
        if let Some(tileset) = art.map(|a| &a.tileset) {
            let (col, row) = tile_sprite_cell(tile);
            let sx = col * MJ_FACE_W;
            let sy = row * MJ_FACE_H;
            blit_scaled_art(&mut canvas, tileset, sx, sy, MJ_FACE_W, MJ_FACE_H, x, y, w, h);
        } else {
            let base = tile_color(tile);
            canvas.fill_rect(x, y, w, h, Rgba::new(245, 240, 225));
            canvas.frame_rect(x, y, w, h, 1, Rgba::new(140, 130, 110));
            canvas.fill_rect(x + 3, y + 3, (w - 6).max(1), (h - 6).max(1), base);
            canvas.text(x + 4, y + (h - 7) / 2, &tile.label(), 1, Rgba::BLACK);
        }
        if board.selected == Some(index) {
            // Harvey's pale-blue-green translucent selection tint + gold outline.
            for py in y.max(0)..(y + h).min(height) {
                for px in x.max(0)..(x + w).min(width) {
                    canvas.blend(px, py, Rgba::new(120, 210, 210).with_alpha(96));
                }
            }
            canvas.frame_rect(x, y, w, h, 2, Rgba::new(255, 230, 80));
        } else if lit.contains(&index) {
            canvas.frame_rect(x, y, w, h, 2, Rgba::new(80, 235, 110));
        }
    }
    let hud = format!("LEFT {}  MATCHES {}", board.remaining(), board.matches);
    let hud_w = Canvas::text_width(&hud, 1) + 10;
    canvas.fill_rect(4, 4, hud_w, 15, Rgba::new(12, 24, 18).with_alpha(200));
    canvas.text(9, 8, &hud, 1, Rgba::WHITE);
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
