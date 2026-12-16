//! Scripted mouse and keyboard through the shared game driver: Harvey's
//! buttons, keys and B2/B3 menus change the game state, and B3 never quits.

use games::blockgame::PieceSet;
use games::gui::{Driver, GameGui, Input, Outcome};
use games::life::{Life, Rule};
use games::mahjongg::{classic_layout, parse_layout};
use games::memo::CardState;
use games::play::{Blocks, LifeGui, MahjonggGui, MemoGui, MemoPhase, SokobanGui, SudokuGui};
use games::render;
use games::sokoban::Sokoban;
use games::sudoku::{CELLS, SudokuGame};
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::MouseEvent;
use r9_draw::keyboard::{KDEL, KESC, KLEFT, KRIGHT};

const R: Rectangle = Rectangle::from_coords(100, 50, 100 + 432, 50 + 480);

fn mouse(x: i32, y: i32, buttons: i32) -> Input {
    Input::Mouse(MouseEvent { xy: Point::new(x, y), buttons, ..MouseEvent::default() })
}

fn click<G: GameGui>(d: &mut Driver<G>, x: i32, y: i32, buttons: i32) -> Outcome {
    let out = d.event(mouse(R.min.x + x, R.min.y + y, buttons), R);
    d.event(mouse(R.min.x + x, R.min.y + y, 0), R);
    out
}

/// Press menu button `mask` at window point (x, y), drag to `item`, release.
fn choose<G: GameGui>(d: &mut Driver<G>, mask: i32, item: &str) -> Outcome {
    let at = Point::new(R.min.x + 200, R.min.y + 200);
    assert_eq!(d.event(mouse(at.x, at.y, mask), R), Outcome::Redraw);
    let menu = d.menu_open().expect("menu opens").clone();
    let items = d.game.menu(if mask == 2 { 2 } else { 3 }).unwrap().items.clone();
    let k = items.iter().position(|s| s == item).expect("item") - menu.off;
    let r = menu.layout.item_rect(k);
    let target = Point::new((r.min.x + r.max.x) / 2, (r.min.y + r.max.y) / 2);
    d.event(mouse(target.x, target.y, mask), R);
    d.event(mouse(target.x, target.y, 0), R)
}

fn key<G: GameGui>(d: &mut Driver<G>, k: char) -> Outcome {
    d.event(Input::Key(k), R)
}

#[test]
fn block_games_rotate_on_b3_and_pause_on_escape() {
    let mut d = Driver::new(Blocks::new(PieceSet::Tetromino, 3));
    let before = d.game.game.active.unwrap();
    assert_ne!(d.event(mouse(R.min.x + 10, R.min.y + 10, 4), R), Outcome::Quit);
    assert!(d.menu_open().is_none());
    let after = d.game.game.active.unwrap();
    assert_ne!(before.orientation, after.orientation, "B3 rotates right");
    d.event(mouse(R.min.x + 10, R.min.y + 10, 0), R);
    d.event(mouse(R.min.x + 10, R.min.y + 10, 1), R);
    assert_eq!(d.game.game.active.unwrap().orientation, before.orientation, "B1 rotates left");

    let x = d.game.game.active.unwrap().x;
    key(&mut d, 'a');
    assert_eq!(d.game.game.active.unwrap().x, x - 1);
    key(&mut d, ';');
    assert_eq!(d.game.game.active.unwrap().x, x);
    d.event(mouse(R.min.x + 200, R.min.y + 10, 1), R);
    assert_eq!(d.game.game.active.unwrap().x, x + 1, "sliding the mouse moves the piece");

    assert_eq!(key(&mut d, KESC), Outcome::Redraw);
    assert!(d.game.game.paused);
    assert_eq!(key(&mut d, 'a'), Outcome::Redraw);
    assert!(!d.game.game.paused, "any key resumes");
    assert_eq!(key(&mut d, 'q'), Outcome::Quit);
}

fn small_level() -> Sokoban {
    Sokoban::parse("one", "#######\n#@$  .#\n#     #\n#######\n").unwrap()
}

fn two_levels() -> Vec<Sokoban> {
    vec![small_level(), Sokoban::parse("two", "######\n#@ $.#\n######\n").unwrap()]
}

#[test]
fn sokoban_takes_arrows_routes_b1_and_has_both_menus() {
    let mut d = Driver::new(SokobanGui::new(vec![two_levels().remove(1)]));
    key(&mut d, KRIGHT);
    assert_eq!(d.game.level.player, (2, 1));
    key(&mut d, KLEFT);
    assert_eq!(d.game.level.player, (1, 1));
    assert_eq!(key(&mut d, 'h'), Outcome::Nothing, "no vi keys in Harvey's sokoban");

    let mut d = Driver::new(SokobanGui::new(two_levels()));
    key(&mut d, KRIGHT);
    let (cell, ox, oy) = render::sokoban_geometry(&d.game.level, R.dx(), R.dy());
    click(&mut d, ox + 4 * cell + 1, oy + cell + 1, 1);
    assert_eq!(d.game.level.player, (4, 1));
    assert!(d.game.done, "the push route solves the level");

    assert_eq!(choose(&mut d, 2, "level 2"), Outcome::Redraw);
    assert_eq!(d.game.index, 1);
    assert_eq!(d.game.level.name, "two");
    assert_eq!(choose(&mut d, 4, "animate"), Outcome::Redraw);
    assert!(d.game.animate);
    assert_eq!(choose(&mut d, 4, "exit"), Outcome::Quit);
}

fn sudoku() -> Driver<SudokuGui> {
    Driver::new(SudokuGui::new(SudokuGame::generate(7, 32), 32).with_level_dir("/nonexistent"))
}

#[test]
fn sudoku_b1_selects_a_digit_and_fills_cells() {
    let mut d = sudoku();
    click(&mut d, 4 * 48 + 24, 24, 1);
    assert_eq!(d.game.selected, 5);
    let open = (0..CELLS).find(|i| !d.game.game.puzzle.givens[*i]).unwrap();
    let (col, row) = ((open % 9) as i32, (open / 9) as i32);
    click(&mut d, col * 48 + 24, (row + 1) * 48 + 24, 1);
    assert_eq!(d.game.game.puzzle.grid[open], 5);
    click(&mut d, 4 * 48 + 24, 24, 1);
    assert_eq!(d.game.selected, 0, "clicking the digit again deselects");
    click(&mut d, col * 48 + 24, (row + 1) * 48 + 24, 1);
    assert_eq!(d.game.game.puzzle.grid[open], 0, "no digit clears");

    let given = (0..CELLS).find(|i| d.game.game.puzzle.givens[*i]).unwrap();
    let value = d.game.game.puzzle.grid[given];
    click(&mut d, 0, 24, 1);
    click(&mut d, (given % 9) as i32 * 48 + 24, (given / 9 + 1) as i32 * 48 + 24, 1);
    assert_eq!(d.game.game.puzzle.grid[given], value, "locked cells stay");
}

#[test]
fn sudoku_b3_menu_is_harveys() {
    let mut d = sudoku();
    let items = d.game.menu(3).unwrap().items.clone();
    assert_eq!(
        items,
        ["new", "check", "solve", "clear", "save", "load", "print", "offline", "exit"]
    );
    choose(&mut d, 4, "solve");
    assert_eq!(d.game.game.puzzle.grid, d.game.game.puzzle.solution);
    choose(&mut d, 4, "clear");
    assert_ne!(d.game.game.puzzle.grid, d.game.game.puzzle.solution);
    choose(&mut d, 4, "check");
    assert!(d.game.checked);
    assert!(
        d.event(mouse(R.min.x + 5, R.min.y + 5, 2), R) != Outcome::Quit,
        "no level library, no B2 menu"
    );
    assert!(d.menu_open().is_none());
    assert_eq!(choose(&mut d, 4, "exit"), Outcome::Quit);
    let mut d = sudoku();
    assert_eq!(key(&mut d, KDEL), Outcome::Quit);
}

#[test]
fn sudoku_files_use_harveys_formats() {
    let gui = SudokuGui::new(SudokuGame::generate(3, 30), 30);
    let printed = gui.print_board();
    assert_eq!(printed.lines().count(), 18);
    let back = SudokuGui::parse_level(&printed).unwrap();
    assert_eq!(back.grid, gui.game.puzzle.grid);
    assert_eq!(back.solution, gui.game.puzzle.solution);
    let saved = gui.save_bytes();
    assert_eq!(saved.len(), 81 * 12);
    let loaded = SudokuGui::load_bytes(&saved).unwrap();
    assert_eq!(loaded.grid, gui.game.puzzle.grid);
    assert_eq!(loaded.givens, gui.game.puzzle.givens);
    let pretty = gui.pretty_board();
    assert_eq!(pretty.lines().count(), 11);
    assert!(pretty.lines().nth(3).unwrap().starts_with(" ---"));
}

#[test]
fn mahjongg_b1_removes_a_free_pair_and_b3_menu_works() {
    let mut d = Driver::new(MahjonggGui::new(classic_layout(), 5));
    assert_eq!(d.game.board.len(), 144);
    let (a, b) = d.game.board.hint().unwrap();
    let rects = render::mahjongg_rects(&d.game.board, R.dx(), R.dy());
    let centre = |i: usize| {
        let &(_, x, y, w, h) = rects.iter().find(|r| r.0 == i).unwrap();
        (x + w / 2, y + h / 2)
    };
    let (ax, ay) = centre(a);
    click(&mut d, ax, ay, 1);
    assert_eq!(d.game.board.selected, Some(a));
    assert_eq!(choose(&mut d, 4, "deselect"), Outcome::Redraw);
    assert_eq!(d.game.board.selected, None);
    click(&mut d, ax, ay, 1);
    let (bx, by) = centre(b);
    click(&mut d, bx, by, 1);
    assert!(d.game.board.tile(a).is_none() && d.game.board.tile(b).is_none());
    key(&mut d, 'u');
    assert!(d.game.board.tile(a).is_some());
    key(&mut d, 'h');
    assert_eq!(d.game.hint.len(), 2);
    choose(&mut d, 4, "restart");
    assert_eq!(d.game.board.remaining(), 144);
    assert_eq!(choose(&mut d, 4, "exit"), Outcome::Quit);
}

#[test]
fn memo_shows_then_pairs_on_b1_and_menus_on_b3() {
    let mut d = Driver::new(MemoGui::new(16, 9));
    assert_eq!(d.game.phase, MemoPhase::Preview);
    assert!(d.game.menu(3).is_none(), "the preview ends on any button");
    let cards = d.game.memo.cards.clone();
    let i = 0;
    let j = (1..cards.len()).find(|&j| cards[j].symbol == cards[i].symbol).unwrap();
    let k = (1..cards.len()).find(|&k| cards[k].symbol != cards[i].symbol).unwrap();
    let centre = |gui: &MemoGui, n: usize| {
        let (x, y, w, h) = gui.block(n, R.dx(), R.dy());
        (R.min.x + x + w / 2, R.min.y + y + h / 2)
    };

    let (x, y) = centre(&d.game, i);
    d.event(mouse(x, y, 1), R);
    assert_eq!(d.game.phase, MemoPhase::Play);
    assert_eq!(d.game.memo.cards[i].state, CardState::FaceUp);
    let (x, y) = centre(&d.game, k);
    d.event(mouse(x, y, 1), R);
    d.event(mouse(x, y, 0), R);
    assert_eq!(d.game.memo.cards[i].state, CardState::FaceDown, "a mismatch turns back on release");
    assert_eq!(d.game.memo.cards[k].state, CardState::FaceDown);

    let (x, y) = centre(&d.game, i);
    d.event(mouse(x, y, 1), R);
    let (x, y) = centre(&d.game, j);
    d.event(mouse(x, y, 1), R);
    d.event(mouse(x, y, 0), R);
    assert_eq!(d.game.memo.matches, 1);
    assert_eq!(d.game.memo.cards[j].state, CardState::Matched);

    assert_eq!(choose(&mut d, 4, "hard"), Outcome::Redraw);
    assert_eq!(d.game.memo.len(), 36);
    assert_eq!(d.game.phase, MemoPhase::Preview);
    d.event(mouse(1, 1, 4), R);
    d.event(mouse(1, 1, 0), R);
    assert_eq!(choose(&mut d, 4, "exit"), Outcome::Quit);
}

#[test]
fn life_ignores_b3_and_takes_harveys_speed_keys() {
    let mut d = Driver::new(LifeGui::new(Life::new(8, 8, Rule::CONWAY)));
    assert_ne!(d.event(mouse(110, 60, 4), R), Outcome::Quit);
    key(&mut d, '5');
    assert_eq!(d.game.delay, 500);
    key(&mut d, '0');
    assert_eq!(d.game.delay, 1000);
    assert_eq!(key(&mut d, KDEL), Outcome::Quit);
}

#[test]
fn an_open_menu_paints_over_the_game() {
    let mut d = Driver::new(MahjonggGui::new(classic_layout(), 1));
    let plain = d.render(R);
    d.event(mouse(R.min.x + 200, R.min.y + 200, 4), R);
    let with_menu = d.render(R);
    assert_ne!(plain, with_menu);
    let hit = d.menu_open().unwrap().clone();
    let p = hit.layout.menur.min.sub(R.min);
    let border = with_menu.pixel(p.x, p.y).unwrap();
    assert_eq!((border.r, border.g, border.b), (0x88, 0xCC, 0x88));
}

#[test]
fn the_classic_layout_has_144_tiles_on_five_layers() {
    let slots = classic_layout();
    assert_eq!(slots.len(), 144);
    assert_eq!(slots.iter().map(|s| s.layer).max(), Some(4));
    let text = "kmahjongg-layout-v1.0\n..1212....\n..4343....\n";
    let parsed = parse_layout(text);
    assert_eq!(parsed.len(), 2);
    assert_eq!((parsed[0].x, parsed[0].y, parsed[0].layer), (2, 0, 0));
}
