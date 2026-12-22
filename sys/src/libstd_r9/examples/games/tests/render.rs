//! Renderer tests: every game paints a canvas and ships it to a
//! recording `/dev/draw` transport as alloc/load/draw/flush.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use games::blockgame::{BlockGame, PieceSet};
use games::canvas::{Canvas, Rgba};
use games::catclock::CatClock;
use games::juggle::{Juggler, Siteswap};
use games::life::{Life, Rule};
use games::mahjongg::{self, Board};
use games::memo::Memo;
use games::audio::{Jukebox, Playlist};
use games::render::{
    paint, render_ana, render_blabs, render_blocks, render_catclock, render_festoon,
    render_juggle, render_jukebox, render_life, render_mahjongg, render_memo, render_panel,
    render_sokoban, render_sudoku,
};
use games::sokoban::{LEVELS, Sokoban};
use games::sudoku::SudokuGame;
use r9_draw::color::RGBA32;
use r9_draw::display::{Display, DrawTransport};
use r9_draw::geom::Rectangle;

#[derive(Clone, Default)]
struct Recording {
    bytes: Rc<RefCell<Vec<u8>>>,
}

impl Recording {
    fn written(&self) -> Vec<u8> {
        self.bytes.borrow().clone()
    }
}

impl DrawTransport for Recording {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.bytes.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }
}

fn opcodes(bytes: &[u8]) -> Vec<u8> {
    let mut ops = Vec::new();
    let mut pos = 0;
    while pos < bytes.len() {
        let op = bytes[pos];
        let len = match op {
            b'b' => 51,
            b'c' => 22,
            b'd' => 45,
            b'D' => 2,
            b'f' => 5,
            b'O' => 2,
            b'o' => 21,
            b'v' => 1,
            b'y' | b'Y' => {
                let x0 = i32::from_le_bytes(bytes[pos + 5..pos + 9].try_into().unwrap());
                let y0 = i32::from_le_bytes(bytes[pos + 9..pos + 13].try_into().unwrap());
                let x1 = i32::from_le_bytes(bytes[pos + 13..pos + 17].try_into().unwrap());
                let y1 = i32::from_le_bytes(bytes[pos + 17..pos + 21].try_into().unwrap());
                21 + (x1 - x0).max(0) as usize * (y1 - y0).max(0) as usize * 4
            }
            other => panic!("unexpected opcode {other:#x} at {pos}"),
        };
        ops.push(op);
        pos += len;
    }
    assert_eq!(pos, bytes.len(), "packets do not tile the stream");
    ops
}

fn paint_and_check(canvas: &Canvas) -> Vec<u8> {
    let recording = Recording::default();
    let rect = Rectangle::from_coords(0, 0, canvas.width(), canvas.height());
    let mut display = Display::new(recording.clone(), rect, RGBA32);
    paint(&mut display, canvas).unwrap();
    let bytes = recording.written();
    let ops = opcodes(&bytes);
    assert!(ops.contains(&b'b'), "no image allocation");
    assert!(ops.contains(&b'y') || ops.contains(&b'Y'), "no pixel load");
    assert!(ops.contains(&b'd'), "no draw to the screen");
    assert_eq!(ops.last(), Some(&b'v'), "no flush");
    let loaded: usize = ops.iter().filter(|op| **op == b'y' || **op == b'Y').count();
    assert!(loaded >= 1);
    bytes
}

#[test]
fn block_games_ship_frames_for_both_piece_sets() {
    for set in [PieceSet::Tetromino, PieceSet::Pentomino] {
        let mut game = BlockGame::new(set, 7);
        let canvas = render_blocks(&game, 420, 620);
        paint_and_check(&canvas);
        game.hard_drop();
        game.move_left();
        game.rotate_cw();
        let canvas = render_blocks(&game, 420, 620);
        paint_and_check(&canvas);
    }
}

#[test]
fn life_renders_a_glider_generation() {
    let mut life = Life::new(32, 24, Rule::CONWAY);
    life.stamp(4, 4, &[(0, 0), (1, 0), (2, 0)]);
    life.step();
    let canvas = render_life(&life, 256, 192);
    assert!(canvas.pixels().iter().any(|pixel| pixel.g > 150));
    paint_and_check(&canvas);
}

#[test]
fn sokoban_renders_a_builtin_level() {
    let level = Sokoban::parse(LEVELS[0].0, LEVELS[0].1).unwrap();
    let canvas = render_sokoban(&level, 480, 360);
    assert!(canvas.pixels().iter().any(|pixel| pixel.r > 90 && pixel.g > 70));
    paint_and_check(&canvas);
}

#[test]
fn sudoku_and_mahjongg_render_their_boards() {
    let sudoku = SudokuGame::generate(3, 40);
    let canvas = render_sudoku(&sudoku, 400, 400);
    paint_and_check(&canvas);
    let board = Board::new(mahjongg::rectangular_layout(8, 4, 1), 5);
    let canvas = render_mahjongg(&board, 480, 320);
    paint_and_check(&canvas);
    let art = games::render::MahjonggArt::default_cached().expect("embedded Harvey tileset decodes");
    assert_eq!((art.tileset.width, art.tileset.height), (486, 340));
    let bg = art.background.as_ref().expect("embedded Harvey background decodes");
    assert_eq!((bg.width, bg.height), (924, 604));
}

#[test]
fn clocks_and_jugglers_render_animation_frames() {
    let mut_clock = CatClock::new(10, 9, 30);
    let canvas = render_catclock(&mut_clock, 320, 320);
    paint_and_check(&canvas);
    let mut juggler = Juggler::new(Siteswap::parse("531").unwrap(), 2);
    for _ in 0..20 {
        juggler.tick(0.1);
    }
    let canvas = render_juggle(&juggler, 320, 220);
    assert_eq!(juggler.balls().len(), 3);
    paint_and_check(&canvas);
}

#[test]
fn word_and_music_tool_panels_ship_frames() {
    let ana = render_ana(&["act".into(), "cat".into()], 300, 180);
    assert_eq!(ana.pixel(0, 0), Some(Rgba::new(40, 60, 90)));
    paint_and_check(&ana);
    paint_and_check(&render_festoon("MEMORANDUM\nTO: all", 320, 180));
    paint_and_check(&render_blabs("generated words from the corpus", 320, 180));
    let playlist = Playlist::parse("/music/a.mp3\tAlpha\tA\tB\t12\n");
    let jukebox = Jukebox::new(playlist);
    paint_and_check(&render_jukebox(&jukebox, 320, 180));
}

#[test]
fn memo_and_text_panels_render() {
    let mut memo = Memo::new(6, 3, 2);
    memo.flip(0);
    memo.flip(1);
    let canvas = render_memo(&memo, 360, 260);
    paint_and_check(&canvas);
    let panel = render_panel("ANA", &["act".into(), "cat".into()], 240, 120);
    paint_and_check(&panel);
}

#[test]
fn a_mismatched_canvas_is_refused() {
    let recording = Recording::default();
    let mut display = Display::new(recording, Rectangle::from_coords(0, 0, 100, 100), RGBA32);
    let canvas = Canvas::new(50, 50);
    assert!(paint(&mut display, &canvas).is_err());
}

#[test]
fn paint_ships_plan9_r8g8b8a8_bytes_so_blue_is_not_red() {
    let mut canvas = Canvas::new(2, 1);
    canvas.set(0, 0, Rgba { r: 0, g: 0, b: 255, a: 255 });
    canvas.set(1, 0, Rgba { r: 30, g: 48, b: 68, a: 255 });
    let bytes = paint_and_check(&canvas);
    let y = bytes.iter().position(|&op| op == b'y').expect("y");
    let load = &bytes[y..y + 21 + 8];
    // r8g8b8a8 memory order is the little-endian word: A,B,G,R.
    assert_eq!(&load[21..], &[255, 255, 0, 0, 255, 68, 48, 30]);
}
