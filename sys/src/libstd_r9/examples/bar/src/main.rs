//! `bar`: live desktop status bar over `/dev/draw`, with stdin status text.

#![forbid(unsafe_code)]

use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bar::{DEFAULT_BAR_HEIGHT, Options, Placement, StatusModel};
use r9_draw::Color;
use r9_draw::display::{Display, FsDrawTransport};
use r9_draw::input::{BUTTON_3, Keyboardctl, MouseEvent, Mousectl};

enum Event {
    Mouse(MouseEvent),
    Key(char),
    Tick,
    Stdin(String),
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let once = raw.iter().any(|arg| arg == "--once");
    let argv: Vec<String> = raw.into_iter().filter(|arg| arg != "--once").collect();
    let options = match bar::parse_args(&argv) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    if once {
        let mut model = StatusModel::default();
        let mut prev_sysstat = None;
        refresh(&mut model, &mut prev_sysstat);
        println!("{}", bar::format_line(&model, &options));
        return ExitCode::SUCCESS;
    }
    match run(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("bar: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(options: Options) -> Result<(), String> {
    let bar_width = options.width.unwrap_or(260).max(1);
    if Path::new("/dev/winname").exists() {
        if let Ok(root) = Display::<FsDrawTransport>::connect_root() {
            let screen = root.screen_rect();
            let rect = bar::bar_rect(&options, screen, bar_width, DEFAULT_BAR_HEIGHT);
            wctl_resize(rect);
        }
    }

    let mut display =
        Display::<FsDrawTransport>::connect().map_err(|error| format!("draw: {error}"))?;
    let mut model = StatusModel::default();
    let mut prev_sysstat: Option<bar::SysstatSample> = None;
    let mut dirty = true;

    let (tx, rx) = mpsc::channel::<Event>();

    let mouse_tx = tx.clone();
    let _ = std::thread::Builder::new().name("bar-mouse".into()).spawn(move || {
        if let Ok(mut mouse) = Mousectl::open() {
            while let Ok(event) = mouse.read() {
                if mouse_tx.send(Event::Mouse(event)).is_err() {
                    break;
                }
            }
        }
    });

    let key_tx = tx.clone();
    let _ = std::thread::Builder::new().name("bar-kbd".into()).spawn(move || {
        if let Ok(mut keyboard) = Keyboardctl::open() {
            while let Ok(ch) = keyboard.read_rune() {
                if key_tx.send(Event::Key(ch)).is_err() {
                    break;
                }
            }
        }
    });

    let tick_tx = tx.clone();
    let _ = std::thread::Builder::new().name("bar-tick".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_millis(1000));
        if tick_tx.send(Event::Tick).is_err() {
            break;
        }
    });

    let stdin_tx = tx.clone();
    let _ = std::thread::Builder::new().name("bar-stdin".into()).spawn(move || {
        let mut reader = BufReader::new(std::io::stdin());
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let text = line.trim_end_matches(['\r', '\n']).to_string();
                    if stdin_tx.send(Event::Stdin(text)).is_err() {
                        break;
                    }
                }
            }
        }
    });
    drop(tx);

    loop {
        if dirty {
            refresh(&mut model, &mut prev_sysstat);
            paint(&mut display, &options, &model, bar_width)?;
            dirty = false;
        }
        let Ok(first) = rx.recv() else { return Ok(()) };
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        for event in batch {
            match event {
                Event::Mouse(event) if event.resized => {
                    let _ = display.reattach_winname();
                    dirty = true;
                }
                Event::Mouse(event) if event.has_button(BUTTON_3) => return Ok(()),
                Event::Mouse(_) => {}
                Event::Key(ch) if matches!(ch, 'q' | 'Q' | '\u{7f}' | '\u{1b}' | '\u{03}' | '\u{04}') => {
                    return Ok(());
                }
                Event::Key(_) => {}
                Event::Tick => dirty = true,
                Event::Stdin(line) => {
                    model.set_stdin_line(&line);
                    dirty = true;
                }
            }
        }
    }
}

fn wctl_resize(rect: r9_draw::Rectangle) {
    if let Ok(mut wctl) = OpenOptions::new().write(true).open("/dev/wctl") {
        let _ = write!(
            wctl,
            "resize -r {} {} {} {}\n",
            rect.min.x, rect.min.y, rect.max.x, rect.max.y
        );
    }
}

fn refresh(model: &mut StatusModel, prev_sysstat: &mut Option<bar::SysstatSample>) {
    model.time_secs = read_time_secs();
    if let Some(text) = read_first(&["#c/sysname", "/dev/sysname"]) {
        model.set_sysname(&text);
    }
    if let Some(text) = read_first(&["/dev/sysstat", "#c/sysstat"]) {
        if let Some(sample) = bar::parse_sysstat(&text) {
            let pct = match prev_sysstat {
                Some(prev) => bar::sysstat_load_delta(prev, &sample)
                    .unwrap_or_else(|| sample.load_percent()),
                None => sample.load_percent(),
            };
            model.load_pct = Some(pct);
            *prev_sysstat = Some(sample);
        }
    }
    if let Some(text) = read_first(&["/dev/swap", "#c/swap"]) {
        model.apply_swap(&text);
    }
}

fn read_time_secs() -> u64 {
    if let Some(text) = read_first(&["#c/time", "/dev/time"]) {
        if let Some(secs) = text
            .split_whitespace()
            .next()
            .and_then(|field| field.parse::<u64>().ok())
        {
            return secs;
        }
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

fn read_first(paths: &[&str]) -> Option<String> {
    for path in paths {
        if let Ok(content) = std::fs::read_to_string(path) {
            return Some(content);
        }
    }
    None
}

fn paint(
    display: &mut Display<FsDrawTransport>,
    options: &Options,
    model: &StatusModel,
    bar_width: i32,
) -> Result<(), String> {
    let screen = display.screen_rect();
    if screen.dx() <= 0 || screen.dy() <= 0 {
        return Ok(());
    }
    let text = bar::format_line(model, options);
    let content_width = (text.chars().count() as i32 + 1) * 6 + 6;
    let rect = if matches!(options.placement, Placement::Top | Placement::Bottom)
        || options.bottom_bar
    {
        bar::bar_rect(options, screen, content_width, DEFAULT_BAR_HEIGHT)
    } else {
        bar::bar_rect(options, screen, bar_width.max(content_width), DEFAULT_BAR_HEIGHT)
    };
    let pixels = bar::render_bar(&text, rect.dx(), rect.dy());
    display
        .fill_screen(screen, Color::rgba(16, 18, 24, 255))
        .map_err(|error| error.to_string())?;
    display
        .screen
        .load_rgba(rect, &pixels)
        .map_err(|error| error.to_string())?;
    display.flush().map_err(|error| error.to_string())
}
