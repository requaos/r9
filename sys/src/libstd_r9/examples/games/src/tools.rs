//! Command-line front ends for the games and music tools.

use std::io::{self, Read, Write};

use crate::audio::{Jukebox, MP3ENC_UNAVAILABLE, PcmSink, Playlist, decode_stereo};
use crate::blockgame::{BlockGame, PieceSet};
use crate::catclock::CatClock;
use crate::juggle::{Juggler, Siteswap};
use crate::jukefs::{Jukefs, Playlistfs, serve};
use crate::life::{Life, Rule};
use crate::mahjongg::{Board, harvey_layout};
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
        "mp3dec" => mp3dec_cli(args, stdin, stderr),
        "mp3enc" => mp3enc_cli(args),
        "jukebox" => jukebox_cli(args, stdout),
        "jukefs" => {
            let playlist = playlist_arg(args)?;
            let mut fs = Jukefs::new(&playlist);
            let mut conn = Stdio;
            serve(&mut conn, &mut fs).map_err(|err| err.to_string())
        }
        "playlistfs" => {
            let playlist = playlist_arg(args)?;
            let mut fs = Playlistfs::new(playlist);
            let mut conn = Stdio;
            serve(&mut conn, &mut fs).map_err(|err| err.to_string())
        }
        other => {
            let _ = writeln!(stderr, "unknown tool {other}");
            Err("unknown tool".into())
        }
    }
}

struct Stdio;

impl Read for Stdio {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        io::stdin().lock().read(buf)
    }
}

impl Write for Stdio {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        io::stdout().lock().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().lock().flush()
    }
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|arg| arg == flag).and_then(|index| args.get(index + 1)).map(String::as_str)
}

fn should_run_windowed(args: &[String]) -> bool {
    !args.iter().any(|a| a == "--text" || a == "-t")
        && std::path::Path::new("/dev/winname").exists()
}

fn block_cli(set: PieceSet, args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let seed = flag_value(args, "-s").and_then(|value| value.parse().ok()).unwrap_or(1);
    if should_run_windowed(args) {
        return crate::gui::run(crate::play::Blocks::new(set, seed));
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
        return crate::gui::run(crate::play::LifeGui::new(life));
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
    let path = args.iter().find(|arg| !arg.starts_with('-'));
    if should_run_windowed(args) {
        let gui = match path {
            Some(path) => {
                let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
                crate::play::SokobanGui::new(crate::sokoban::parse_collection(&text))
            }
            None => crate::play::SokobanGui::harvey(),
        };
        return crate::gui::run(gui);
    }
    let level = if let Some(path) = path {
        let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
        Sokoban::parse(path, &text)?
    } else {
        let (name, text) = LEVELS[0];
        Sokoban::parse(name, text)?
    };
    let _ = write!(stdout, "{}", level.render_text());
    let _ = writeln!(stdout, "{}x{} boxes {}", level.width, level.height, level.boxes.len());
    Ok(())
}

fn sudoku_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let seed = flag_value(args, "-s").and_then(|value| value.parse().ok()).unwrap_or(1);
    let clues = flag_value(args, "-c").and_then(|value| value.parse().ok()).unwrap_or(32);
    let game = SudokuGame::generate(seed, clues);
    if should_run_windowed(args) {
        return crate::gui::run(crate::play::SudokuGui::new(game, clues));
    }
    let _ = writeln!(stdout, "{}", game.puzzle.render());
    let _ = writeln!(stdout, "remaining {}", game.remaining());
    Ok(())
}

fn mahjongg_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let seed = flag_value(args, "-s").and_then(|value| value.parse().ok()).unwrap_or(1);
    let layout = harvey_layout(flag_value(args, "-l"));
    if should_run_windowed(args) {
        return crate::gui::run(crate::play::MahjonggGui::new(layout, seed));
    }
    let board = Board::new(layout, seed);
    let _ = writeln!(stdout, "tiles {} free hint {:?}", board.remaining(), board.hint());
    Ok(())
}

fn catclock_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let hour = flag_value(args, "-h").and_then(|value| value.parse().ok()).unwrap_or(12);
    let minute = flag_value(args, "-m").and_then(|value| value.parse().ok()).unwrap_or(0);
    if should_run_windowed(args) {
        return crate::gui::run(crate::play::catclock(CatClock::new(hour, minute, 0)));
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
        return crate::gui::run(crate::play::juggle(juggler));
    }
    juggler.tick(0.5);
    let _ = writeln!(stdout, "{} balls {} live", siteswap.balls(), juggler.balls().len());
    Ok(())
}

fn memo_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let level = if args.iter().any(|arg| arg == "-h") { 36 } else { 16 };
    if should_run_windowed(args) {
        return crate::gui::run(crate::play::MemoGui::new(level, std::process::id().into()));
    }
    let side = (level as f64).sqrt() as i32;
    let memo = Memo::new(level / 2, side, 1);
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

/// Harvey `mp3dec [-o outfile] [file...]`: PCM to `outfile`, else to
/// `/dev/audio`, as 16-bit little-endian stereo.
fn mp3dec_cli(args: &[String], stdin: &mut dyn Read, stderr: &mut dyn Write) -> Result<(), String> {
    let (outfile, files) = match args {
        [flag, path, rest @ ..] if flag == "-o" => (Some(path.as_str()), rest),
        [flag, ..] if flag.starts_with('-') && flag != "-" => {
            return Err("usage: mp3dec [-o outfile] [file...]".into());
        }
        rest => (None, rest),
    };
    let (mut out, mut ctl) = match outfile {
        Some(path) => (std::fs::File::create(path).map_err(|err| format!("create {path}: {err}"))?, None),
        None => {
            let audio = std::fs::OpenOptions::new()
                .write(true)
                .open("/dev/audio")
                .map_err(|err| format!("open /dev/audio: {err}"))?;
            let ctl = ["/dev/volume", "/dev/audioctl"]
                .iter()
                .find_map(|path| std::fs::OpenOptions::new().write(true).open(path).ok());
            (audio, ctl)
        }
    };
    let mut play = |data: &[u8], name: &str| -> Result<(), String> {
        let mut sink = PcmWriter(&mut out);
        decode_stereo(data, &mut sink, |rate| match ctl.as_mut() {
            Some(ctl) => {
                let _ = write!(ctl, "speed {rate}");
            }
            None => {
                let _ = writeln!(stderr, "warning: audio sample rate is {rate} Hz");
            }
        })
        .map(|_| ())
        .map_err(|err| format!("{name}: {err}"))
    };
    if files.is_empty() {
        let mut data = Vec::new();
        stdin.read_to_end(&mut data).map_err(|err| format!("reading input: {err}"))?;
        return play(&data, "standard input");
    }
    for path in files {
        let data = std::fs::read(path).map_err(|err| format!("open {path}: {err}"))?;
        play(&data, path)?;
    }
    Ok(())
}

struct PcmWriter<'a, W: Write>(&'a mut W);

impl<W: Write> PcmSink for PcmWriter<'_, W> {
    fn write_pcm(&mut self, pcm: &[u8]) -> io::Result<()> {
        self.0.write_all(pcm)
    }
}

/// Harvey's mp3enc is LAME; with no encoder r9 refuses instead of
/// writing silence in place of the user's audio.
fn mp3enc_cli(_args: &[String]) -> Result<(), String> {
    Err(MP3ENC_UNAVAILABLE.into())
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
