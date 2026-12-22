//! `fbcons`: mesh login before termrc starts any desktop services.  The
//! boot factotum must already be mounted on `/mnt`.

#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use factotum::login::FileFactotum;
use fbcons::Mode;
use fbcons::font::ConsoleFont;
use fbcons::screen::ConsoleScreen;
use r9_draw::display::{Display, DrawTransport, FsDrawTransport};
use r9_draw::input::Keyboardctl;

const MAX_LOGIN_CHARS: usize = 1024;

struct RawConsole(File);

impl RawConsole {
    fn enable() -> io::Result<Self> {
        let mut file = OpenOptions::new().write(true).open("/dev/consctl")?;
        Write::write_all(&mut file, b"rawon")?;
        Write::flush(&mut file)?;
        Ok(Self(file))
    }
}

impl Drop for RawConsole {
    fn drop(&mut self) {
        let _ = Write::write_all(&mut self.0, b"rawoff");
        let _ = Write::flush(&mut self.0);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let session = match fbcons::parse_args(&args) {
        Ok(Mode::Version) => {
            println!("fbcons mesh-login-3");
            return;
        }
        Ok(Mode::Watch { pid, user }) => {
            let mut io = FileFactotum::new("/mnt");
            match factotum::supervise::supervise_login(&mut io, &user, pid, || false, "fbcons") {
                Ok(_) => return,
                Err(error) => {
                    eprintln!("fbcons: not supervising {user}: {error}");
                    std::process::exit(1);
                }
            }
        }
        Ok(Mode::Login { session }) => session,
        Err(usage) => {
            eprintln!("{usage}");
            std::process::exit(1);
        }
    };
    match run() {
        Ok(user) => watch(session, &user),
        Err(error) => {
            eprintln!("fbcons: {error}; authentication remains closed");
            std::process::exit(1);
        }
    }
}

/// Start the login-session supervisor for termrc's session (login step 9):
/// std's spawn puts it in its own note group, so the hangup it may post to
/// the session's group never reaches it.
fn watch(session: Option<u32>, user: &str) {
    let Some(pid) = session else { return };
    let spawned = std::process::Command::new("/bin/fbcons")
        .args(["-w", &pid.to_string(), user])
        .spawn();
    if let Err(error) = spawned {
        eprintln!("fbcons: session supervisor not started: {error}");
    }
}

fn run() -> io::Result<String> {
    let mut display = Display::<FsDrawTransport>::connect()
        .map_err(|error| io::Error::new(error.kind(), format!("open /dev/draw: {error}")))?;
    let rect = display.screen_rect();
    let font = ConsoleFont::load_default();
    let mut screen = ConsoleScreen::new(rect, &font);
    // Raw mode suppresses kernel echo. Unlike Keyboardctl::open's optional
    // consctl handling, login refuses to continue unless rawon succeeds.
    let _raw_console = RawConsole::enable()
        .map_err(|error| io::Error::new(error.kind(), format!("enable raw #c/consctl: {error}")))?;
    let input = File::open("/dev/cons")
        .map_err(|error| io::Error::new(error.kind(), format!("open /dev/cons: {error}")))?;
    let mut keyboard = Keyboardctl::with_transport(input);
    let mut factotum = FileFactotum::new("/mnt");
    if let Err(error) = fbcons::load_login_keys(&mut factotum) {
        let _ = paint(
            &mut display,
            &mut screen,
            &font,
            "mesh login keys unavailable; authentication closed",
            "",
            "",
        );
        return Err(io::Error::other(error));
    }
    let mut status = String::from("mesh login: your name and vault passphrase");
    loop {
        let user = read_line(
            &mut display,
            &mut screen,
            &font,
            &mut keyboard,
            fbcons::USER_PROMPT,
            true,
            &status,
        )?;
        let mut passphrase = read_line(
            &mut display,
            &mut screen,
            &font,
            &mut keyboard,
            fbcons::PASSPHRASE_PROMPT,
            false,
            &status,
        )?;
        paint(&mut display, &mut screen, &font, "unlocking vault...", "", "")?;
        let attempt = fbcons::attempt(&mut factotum, &mut fbcons::ConsHost, &user, &passphrase);
        passphrase.replace_range(.., &"\0".repeat(passphrase.len()));
        status = attempt.status;
        paint(&mut display, &mut screen, &font, &status, "", "")?;
        if attempt.accepted {
            eprintln!("fbcons: {status}");
            return Ok(user);
        }
    }
}

fn read_line<T: DrawTransport + 'static>(
    display: &mut Display<T>,
    screen: &mut ConsoleScreen,
    font: &ConsoleFont,
    keyboard: &mut Keyboardctl,
    prompt: &str,
    echo: bool,
    status: &str,
) -> io::Result<String> {
    let mut line = String::new();
    paint(display, screen, font, status, prompt, "")?;
    loop {
        let rune = keyboard
            .read_rune()
            .map_err(|error| io::Error::new(error.kind(), format!("read /dev/cons: {error}")))?;
        match rune {
            '\n' | '\r' => return Ok(line),
            '\u{04}' => {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "login input cancelled"));
            }
            '\u{08}' | '\u{7f}' => {
                line.pop();
            }
            '\u{15}' => line.clear(),
            ch if !ch.is_control() && line.chars().count() < MAX_LOGIN_CHARS => line.push(ch),
            _ => {}
        }
        let visible = if echo { line.as_str() } else { "" };
        paint(display, screen, font, status, prompt, visible)?;
    }
}

fn paint<T: DrawTransport + 'static>(
    display: &mut Display<T>,
    screen: &mut ConsoleScreen,
    font: &ConsoleFont,
    status: &str,
    prompt: &str,
    input: &str,
) -> io::Result<()> {
    screen.paint(display, font, status, prompt, input)?;
    static PAINTED: AtomicBool = AtomicBool::new(false);
    if !PAINTED.swap(true, Ordering::Relaxed) {
        fbcons::timing::mark("login-first-paint");
    }
    Ok(())
}
