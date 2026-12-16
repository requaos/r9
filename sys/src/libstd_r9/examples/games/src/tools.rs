//! Command-line front ends for the games and music tools.

use std::io::{Read, Write};

use crate::audio::{
    Jukebox, Playlist, decode_to_pcm, duration_ms, frames, parse_wav, wav_to_mp3,
};
use crate::blockgame::{BlockGame, PieceSet};
use crate::catclock::CatClock;
use crate::juggle::{Juggler, Siteswap};
use crate::jukefs::{Jukefs, Playlistfs, serve};
use crate::life::{Life, Rule};
use crate::mahjongg::{Board, rectangular_layout};
use crate::memo::Memo;
use crate::sokoban::{LEVELS, Sokoban};
use crate::sudoku::SudokuGame;
use crate::textfun::{Festoon, Markov, MemoStyle, WordList, anagrams, phrases};

pub fn run(
    tool: &str,
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    match dispatch(tool, args, stdin, stdout, stderr) {
        Ok(()) => 0,
        Err(err) => {
            let _ = writeln!(stderr, "{tool}: {err}");
            1
        }
    }
}

fn dispatch(
    tool: &str,
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<(), String> {
    match tool {
        "4s" => block_cli(PieceSet::Tetromino, args, stdout),
        "5s" | "xs" => block_cli(PieceSet::Pentomino, args, stdout),
        "life" => life_cli(args, stdin, stdout),
        "sokoban" => sokoban_cli(args, stdout),
        "sudoku" => sudoku_cli(args, stdout),
        "mahjongg" => mahjongg_cli(args, stdout),
        "catclock" => catclock_cli(args, stdout),
        "juggle" => juggle_cli(args, stdout),
        "memo" => memo_cli(args, stdout),
        "ana" => ana_cli(args, stdin, stdout),
        "festoon" => festoon_cli(args, stdout),
        "blabs" => blabs_cli(args, stdin, stdout),
        "mp3dec" => mp3dec_cli(args, stdin, stdout),
        "mp3enc" => mp3enc_cli(args, stdin, stdout),
        "jukebox" => jukebox_cli(args, stdout),
        "jukefs" => music_server(tool, args, |playlist| Jukefs::new(&playlist)),
        "playlistfs" => music_server(tool, args, Playlistfs::new),
        other => {
            let _ = writeln!(stderr, "unknown tool {other}");
            Err("unknown tool".into())
        }
    }
}

/// playlistfs and jukefs (games/music): `[-m mntpt] [-s name] [-d n]
/// [file]`, served on a pipe mounted `MBEFORE` on `/mnt` and posted as
/// `/srv/playlist.<name>` or `/srv/jukefs.<name>` with `-s`.  The file is
/// r9's playlist (jukefs: Harvey's map operand).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MusicOptions {
    pub mntpt: Option<String>,
    pub srvname: Option<String>,
    pub file: Option<String>,
}

pub fn music_options(args: &[String]) -> Result<MusicOptions, String> {
    let mut options = MusicOptions::default();
    let mut at = 0;
    while at < args.len() {
        let arg = &args[at];
        match arg.as_str() {
            "-m" | "-s" | "-d" => {
                at += 1;
                let value = args.get(at).ok_or_else(|| format!("{arg} needs a value"))?.clone();
                match arg.as_str() {
                    "-m" => options.mntpt = Some(value),
                    "-s" => options.srvname = Some(value),
                    _ => {}
                }
            }
            "-a" | "-l" | "-f" => {}
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}")),
            file if options.file.is_none() => options.file = Some(file.to_string()),
            _ => return Err("usage: [-m mntpt] [-s srvname] [-d debug] [file]".into()),
        }
        at += 1;
    }
    Ok(options)
}

pub fn music_post(tool: &str, options: &MusicOptions) -> r9_9p::postmount::Post {
    let prefix = if tool == "jukefs" { "jukefs" } else { "playlist" };
    let srvname = options.srvname.as_ref().map(|name| format!("{prefix}.{name}"));
    let mtpt = options.mntpt.as_deref().unwrap_or("/mnt");
    r9_9p::postmount::Post::new(srvname.as_deref(), Some(mtpt), r9_9p::postmount::MBEFORE)
}

fn music_server<H: r9_9p::Handler<Aux = Vec<usize>>>(
    tool: &str,
    args: &[String],
    build: impl FnOnce(Playlist) -> H,
) -> Result<(), String> {
    use r9_9p::postmount;
    let (child, args) = postmount::split_child(args);
    let options = music_options(args)?;
    let playlist = match &options.file {
        Some(path) => Playlist::parse(&std::fs::read_to_string(path).map_err(|e| e.to_string())?),
        None => Playlist::default(),
    };
    let mut fs = build(playlist);
    if let Some(child) = child {
        return postmount::serve_child(&child, |conn| serve(conn, &mut fs));
    }
    let canonical: fn(&str) -> Option<&str> =
        |name| crate::TOOLS.iter().copied().find(|tool| *tool == name);
    postmount::start_tool(&music_post(tool, &options), tool, canonical, args)
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|arg| arg == flag).and_then(|index| args.get(index + 1)).map(String::as_str)
}

fn should_run_windowed(args: &[String]) -> bool {
    !args.iter().any(|a| a == "--text" || a == "-t")
        && std::path::Path::new("/dev/winname").exists()
}

enum GameEvent {
    Mouse(r9_draw::input::MouseEvent),
    Key(char),
    Tick,
}

fn run_game_gui(
    tick_ms: Option<u64>,
    mut render: impl FnMut(i32, i32) -> crate::canvas::Canvas,
    mut on_event: impl FnMut(GameEvent, r9_draw::geom::Rectangle) -> bool,
) -> Result<(), String> {
    use r9_draw::display::{Display, FsDrawTransport};
    use r9_draw::input::{BUTTON_3, Keyboardctl, Mousectl};
    use std::sync::mpsc;
    use std::time::Duration;

    let mut display = Display::<FsDrawTransport>::connect().map_err(|e| format!("draw: {e}"))?;
    let mut paint = |display: &mut Display<FsDrawTransport>| -> Result<(), String> {
        let r = display.screen_rect();
        if r.dx() <= 0 || r.dy() <= 0 {
            return Ok(());
        }
        let canvas = render(r.dx(), r.dy());
        display.screen.load_rgba(r, &canvas.wire_rgba()).map_err(|e| e.to_string())?;
        display.flush().map_err(|e| e.to_string())
    };
    paint(&mut display)?;

    let (tx, rx) = mpsc::channel();
    let mtx = tx.clone();
    let _ = std::thread::Builder::new().name("game-mouse".into()).spawn(move || {
        if let Ok(mut mouse) = Mousectl::open() {
            while let Ok(ev) = mouse.read() {
                if mtx.send(GameEvent::Mouse(ev)).is_err() {
                    break;
                }
            }
        }
    });
    let ktx = tx.clone();
    let _ = std::thread::Builder::new().name("game-kbd".into()).spawn(move || {
        if let Ok(mut kbd) = Keyboardctl::open() {
            while let Ok(ch) = kbd.read_rune() {
                if ktx.send(GameEvent::Key(ch)).is_err() {
                    break;
                }
            }
        }
    });
    if let Some(ms) = tick_ms {
        let ttx = tx.clone();
        let _ = std::thread::Builder::new().name("game-tick".into()).spawn(move || loop {
            std::thread::sleep(Duration::from_millis(ms));
            if ttx.send(GameEvent::Tick).is_err() {
                break;
            }
        });
    }
    drop(tx);

    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        let mut dirty = false;
        for ev in batch {
            match ev {
                GameEvent::Key('q' | 'Q' | '\x1b' | '\u{03}' | '\u{04}') => return Ok(()),
                GameEvent::Mouse(m) if m.resized => {
                    let _ = display.reattach_winname();
                    dirty = true;
                }
                GameEvent::Mouse(m) if (m.buttons & BUTTON_3) != 0 => return Ok(()),
                other => {
                    dirty |= on_event(other, display.screen_rect());
                }
            }
        }
        if dirty {
            paint(&mut display)?;
        }
    }
    Ok(())
}

fn block_cli(set: PieceSet, args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let seed = flag_value(args, "-s").and_then(|value| value.parse().ok()).unwrap_or(1);
    if should_run_windowed(args) {
        let game = std::cell::RefCell::new(BlockGame::new(set, seed));
        return run_game_gui(
            Some(450),
            |w, h| crate::render::render_blocks(&game.borrow(), w, h),
            |ev, _| {
                let mut g = game.borrow_mut();
                match ev {
                    GameEvent::Tick => !g.game_over && g.tick_gravity(),
                    GameEvent::Key('h' | 'a' | 'A') => g.move_left(),
                    GameEvent::Key('l' | 'd' | 'D') => g.move_right(),
                    GameEvent::Key('j' | 's' | 'S') => g.move_by(0, 1),
                    GameEvent::Key('k' | 'w' | 'W') => g.rotate_cw(),
                    GameEvent::Key('z' | 'Z') => g.rotate_ccw(),
                    GameEvent::Key(' ') => {
                        g.hard_drop();
                        true
                    }
                    GameEvent::Key('r' | 'R') => {
                        g.reset(seed.wrapping_add(1));
                        true
                    }
                    _ => false,
                }
            },
        );
    }
    let drops = flag_value(args, "-d").and_then(|value| value.parse().ok()).unwrap_or(5);
    let mut game = BlockGame::new(set, seed);
    for _ in 0..drops {
        if game.game_over {
            break;
        }
        game.hard_drop();
    }
    let mut out = String::new();
    for y in 0..game.rows {
        for x in 0..game.cols {
            out.push(if game.cell(x, y) == 0 { '.' } else { '#' });
        }
        out.push('\n');
    }
    let _ = writeln!(stdout, "{out}score {} pieces {}", game.stats.score, game.stats.pieces);
    Ok(())
}

fn life_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let windowed = should_run_windowed(args);
    let mut text = String::new();
    if let Some(path) = args.iter().find(|arg| !arg.starts_with('-')) {
        text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    } else if !windowed {
        let _ = stdin.read_to_string(&mut text);
    }
    let mut life = if text.contains("x =") || text.contains("x=") {
        let (cells, width, height, rule) =
            Life::parse_rle(&text).ok_or("bad run-length pattern")?;
        let mut life = Life::new(width.max(8), height.max(8), rule.unwrap_or(Rule::CONWAY));
        life.stamp(1, 1, &cells);
        life
    } else if windowed {
        let mut life = Life::new(48, 32, Rule::CONWAY);
        // Classic R-pentomino + glider so life immediately comes alive.
        life.stamp(22, 14, &[(1, 0), (2, 0), (0, 1), (1, 1), (1, 2)]);
        life.stamp(4, 4, &[(1, 0), (2, 1), (0, 2), (1, 2), (2, 2)]);
        life
    } else {
        let mut life = Life::new(32, 16, Rule::CONWAY);
        life.stamp(4, 4, &[(0, 0), (1, 0), (2, 0)]);
        life
    };
    if windowed {
        let state = std::cell::RefCell::new((life, true));
        return run_game_gui(
            Some(200),
            |w, h| crate::render::render_life(&state.borrow().0, w, h),
            |ev, r| {
                let mut st = state.borrow_mut();
                match ev {
                    GameEvent::Tick if st.1 => {
                        st.0.step();
                        true
                    }
                    GameEvent::Key(' ') => {
                        st.1 = !st.1;
                        false
                    }
                    GameEvent::Key('s' | 'n') => {
                        st.0.step();
                        true
                    }
                    GameEvent::Mouse(m) if (m.buttons & r9_draw::input::BUTTON_1) != 0 => {
                        let cw = (r.dx() / st.0.width.max(1)).max(1);
                        let ch = (r.dy() / st.0.height.max(1)).max(1);
                        let gx = (m.xy.x - r.min.x) / cw;
                        let gy = (m.xy.y - r.min.y) / ch;
                        st.0.toggle(gx, gy);
                        true
                    }
                    _ => false,
                }
            },
        );
    }
    let generations = flag_value(args, "-g").and_then(|value| value.parse().ok()).unwrap_or(10);
    life.step_many(generations);
    for y in 0..life.height {
        let mut line = String::new();
        for x in 0..life.width {
            line.push(if life.alive(x, y) { '#' } else { '.' });
        }
        let _ = writeln!(stdout, "{line}");
    }
    let _ = writeln!(stdout, "population {} generation {generations}", life.population());
    Ok(())
}

fn sokoban_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let level = if let Some(path) = args.iter().find(|arg| !arg.starts_with('-')) {
        let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
        Sokoban::parse(path, &text)?
    } else {
        let (name, text) = LEVELS[0];
        Sokoban::parse(name, text)?
    };
    if should_run_windowed(args) {
        use crate::sokoban::Direction;
        let state = std::cell::RefCell::new((level, 0usize));
        return run_game_gui(
            None,
            |w, h| crate::render::render_sokoban(&state.borrow().0, w, h),
            |ev, _| {
                let mut st = state.borrow_mut();
                match ev {
                    GameEvent::Key('h' | 'a' | 'A') => {
                        st.0.step(Direction::Left);
                        true
                    }
                    GameEvent::Key('l' | 'd' | 'D') => {
                        st.0.step(Direction::Right);
                        true
                    }
                    GameEvent::Key('k' | 'w' | 'W') => {
                        st.0.step(Direction::Up);
                        true
                    }
                    GameEvent::Key('j' | 's' | 'S') => {
                        st.0.step(Direction::Down);
                        true
                    }
                    GameEvent::Key('n' | 'N') => {
                        st.1 = (st.1 + 1) % LEVELS.len();
                        let (name, text) = LEVELS[st.1];
                        if let Ok(lvl) = Sokoban::parse(name, text) {
                            st.0 = lvl;
                        }
                        true
                    }
                    GameEvent::Key('r' | 'R') => {
                        let (name, text) = LEVELS[st.1];
                        if let Ok(lvl) = Sokoban::parse(name, text) {
                            st.0 = lvl;
                        }
                        true
                    }
                    _ => false,
                }
            },
        );
    }
    let _ = write!(stdout, "{}", level.render_text());
    let _ = writeln!(stdout, "{}x{} boxes {}", level.width, level.height, level.boxes.len());
    Ok(())
}

fn sudoku_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let seed = flag_value(args, "-s").and_then(|value| value.parse().ok()).unwrap_or(1);
    let clues = flag_value(args, "-c").and_then(|value| value.parse().ok()).unwrap_or(32);
    let game = SudokuGame::generate(seed, clues);
    if should_run_windowed(args) {
        return run_game_gui(None, |w, h| crate::render::render_sudoku(&game, w, h), |_, _| false);
    }
    let _ = writeln!(stdout, "{}", game.puzzle.render());
    let _ = writeln!(stdout, "remaining {}", game.remaining());
    Ok(())
}

fn mahjongg_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let seed = flag_value(args, "-s").and_then(|value| value.parse().ok()).unwrap_or(1);
    let board = Board::new(rectangular_layout(8, 4, 1), seed);
    if should_run_windowed(args) {
        return run_game_gui(
            None,
            |w, h| crate::render::render_mahjongg(&board, w, h),
            |_, _| false,
        );
    }
    let _ = writeln!(stdout, "tiles {} free hint {:?}", board.remaining(), board.hint());
    Ok(())
}

fn catclock_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let hour = flag_value(args, "-h").and_then(|value| value.parse().ok()).unwrap_or(12);
    let minute = flag_value(args, "-m").and_then(|value| value.parse().ok()).unwrap_or(0);
    if should_run_windowed(args) {
        let state = std::cell::RefCell::new((CatClock::new(hour, minute, 0), 0u32));
        return run_game_gui(
            Some(250),
            |w, h| crate::render::render_catclock(&state.borrow().0, w, h),
            |ev, r| {
                let mut st = state.borrow_mut();
                match ev {
                    GameEvent::Mouse(m) => {
                        let lx = (m.xy.x - r.min.x) as f32;
                        let ly = (m.xy.y - r.min.y) as f32;
                        let cx = r.dx() as f32 * 0.5;
                        let cy = r.dy() as f32 * 0.35;
                        let rad = (r.dx().min(r.dy()) as f32) * 0.25;
                        st.0.look_at((lx, ly), (cx, cy), rad);
                        true
                    }
                    GameEvent::Tick => {
                        st.1 = st.1.wrapping_add(1);
                        if st.1 % 4 == 0 {
                            st.0.time.advance(1);
                        }
                        st.0.tail = ((st.1 as f32) * 0.6).sin();
                        true
                    }
                    GameEvent::Key(_) => false,
                }
            },
        );
    }
    let clock = CatClock::new(hour, minute, 0);
    let _ = writeln!(
        stdout,
        "{:02}:{:02} hour {:.1} minute {:.1} tail {:.1}",
        clock.time.hour,
        clock.time.minute,
        clock.hour_angle(),
        clock.minute_angle(),
        clock.tail
    );
    Ok(())
}

fn juggle_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let pattern = args.iter().find(|arg| !arg.starts_with('-')).map(String::as_str).unwrap_or("531");
    let siteswap = Siteswap::parse(pattern)?;
    let mut juggler = Juggler::new(siteswap.clone(), 1);
    if should_run_windowed(args) {
        let juggler = std::cell::RefCell::new(juggler);
        return run_game_gui(
            Some(100),
            |w, h| crate::render::render_juggle(&juggler.borrow(), w, h),
            |ev, _| match ev {
                GameEvent::Tick => {
                    juggler.borrow_mut().tick(0.1);
                    true
                }
                _ => false,
            },
        );
    }
    juggler.tick(0.5);
    let _ = writeln!(stdout, "{} balls {} live", siteswap.balls(), juggler.balls().len());
    Ok(())
}

fn memo_cli(_args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let memo = Memo::new(8, 4, 1);
    let _ = writeln!(stdout, "cards {} rows {} moves {}", memo.len(), memo.rows, memo.moves);
    Ok(())
}

fn ana_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let mut operands = args.iter().filter(|arg| !arg.starts_with('-'));
    let word = operands.next().ok_or("usage: ana word [dictionary]")?;
    let dictionary: String = if let Some(path) = operands.next() {
        std::fs::read_to_string(path).map_err(|err| err.to_string())?
    } else {
        let mut text = String::new();
        stdin.read_to_string(&mut text).map_err(|err| err.to_string())?;
        text
    };
    let list = WordList::parse(&dictionary);
    for found in anagrams(word, &list) {
        let _ = writeln!(stdout, "{found}");
    }
    for found in phrases(word, &list, 2) {
        let _ = writeln!(stdout, "{found}");
    }
    Ok(())
}

fn festoon_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let subject = args.iter().find(|arg| !arg.starts_with('-')).map(String::as_str).unwrap_or("Administrative Notice");
    let seed = flag_value(args, "-s").and_then(|value| value.parse().ok()).unwrap_or(1);
    let mut festoon = Festoon::new(seed);
    let _ = write!(stdout, "{}", festoon.memo(subject, MemoStyle::Directive));
    Ok(())
}

fn blabs_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let text = if let Some(path) = args.iter().find(|arg| !arg.starts_with('-')) {
        std::fs::read_to_string(path).map_err(|err| err.to_string())?
    } else {
        let mut text = String::new();
        stdin.read_to_string(&mut text).map_err(|err| err.to_string())?;
        text
    };
    let order = flag_value(args, "-o").and_then(|value| value.parse().ok()).unwrap_or(2);
    let words = flag_value(args, "-n").and_then(|value| value.parse().ok()).unwrap_or(60);
    let model = Markov::train(&text, order);
    let _ = writeln!(stdout, "{}", model.generate(7, words));
    Ok(())
}

fn mp3dec_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let data = if let Some(path) = args.iter().find(|arg| !arg.starts_with('-')) {
        std::fs::read(path).map_err(|err| err.to_string())?
    } else {
        let mut data = Vec::new();
        stdin.read_to_end(&mut data).map_err(|err| err.to_string())?;
        data
    };
    if let Some(path) = flag_value(args, "-o") {
        let mut pcm = Vec::new();
        decode_to_pcm(&data, &mut pcm).map_err(|err| err.to_string())?;
        std::fs::write(path, &pcm).map_err(|err| err.to_string())?;
        let _ = writeln!(stdout, "{} bytes", pcm.len());
        return Ok(());
    }
    let headers = frames(&data);
    let first = headers.first().map(|(_, header)| *header);
    let _ = writeln!(
        stdout,
        "frames {} duration {} ms rate {} channels {}",
        headers.len(),
        duration_ms(&data),
        first.map_or(0, |header| header.sample_rate),
        first.map_or(0, |header| header.channels)
    );
    Ok(())
}

fn mp3enc_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let data = if let Some(path) = args.iter().find(|arg| !arg.starts_with('-')) {
        std::fs::read(path).map_err(|err| err.to_string())?
    } else {
        let mut data = Vec::new();
        stdin.read_to_end(&mut data).map_err(|err| err.to_string())?;
        data
    };
    let info = parse_wav(&data)?;
    let mp3 = wav_to_mp3(&data)?;
    if let Some(path) = flag_value(args, "-o").or_else(|| args.iter().filter(|arg| !arg.starts_with('-')).nth(1).map(String::as_str)) {
        std::fs::write(path, &mp3).map_err(|err| err.to_string())?;
    }
    let _ = writeln!(stdout, "{} Hz {} ch -> {} bytes", info.sample_rate, info.channels, mp3.len());
    Ok(())
}

fn playlist_arg(args: &[String]) -> Result<Playlist, String> {
    let Some(path) = args.iter().find(|arg| !arg.starts_with('-')) else {
        return Ok(Playlist::default());
    };
    let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    Ok(Playlist::parse(&text))
}

fn jukebox_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let playlist = playlist_arg(args)?;
    let mut jukebox = Jukebox::new(playlist);
    let _ = writeln!(stdout, "tracks {}", jukebox.playlist.tracks.len());
    for track in &jukebox.playlist.tracks {
        let _ = writeln!(stdout, "{}\t{}", track.title, track.seconds);
    }
    jukebox.play();
    if let Some(track) = jukebox.current() {
        let _ = writeln!(stdout, "now {}", track.title);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::postmount::{MBEFORE, Post};

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn the_music_servers_mount_before_mnt_and_post_as_the_donor() {
        let o = music_options(&args(&[])).unwrap();
        assert_eq!(music_post("playlistfs", &o), Post::new(None, Some("/mnt"), MBEFORE));
        let o = music_options(&args(&["-s", "t", "-d", "1"])).unwrap();
        assert_eq!(music_post("playlistfs", &o), Post::new(Some("playlist.t"), Some("/mnt"), MBEFORE));
        let o = music_options(&args(&["-s", "u", "-m", "/n/m", "map"])).unwrap();
        assert_eq!(o.file.as_deref(), Some("map"));
        assert_eq!(music_post("jukefs", &o), Post::new(Some("jukefs.u"), Some("/n/m"), MBEFORE));
        assert!(music_options(&args(&["-z"])).is_err());
        assert!(music_options(&args(&["a", "b"])).is_err());
    }

    #[test]
    fn the_music_servers_never_read_9p_from_stdin_on_the_host() {
        let err = music_server("playlistfs", &[], Playlistfs::new).unwrap_err();
        assert!(err.contains("-i") || err.contains("r9"), "{err}");
    }
}
