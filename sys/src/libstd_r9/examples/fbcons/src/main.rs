//! `fbcons`: mesh login before termrc starts any desktop services.  The
//! boot factotum must already be mounted on `/mnt`.

#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{self, Write};

use factotum::login::FileFactotum;
use fbcons::Mode;
use fbcons::font::ConsoleFont;
use guitools::canvas;
use guitools::pixel::{Image, Rgba};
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
    let mut raster = Image::filled(rect.dx().max(1) as u32, rect.dy().max(1) as u32, Rgba::DARK);
    let font = ConsoleFont::load_default();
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
            &mut raster,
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
            &mut raster,
            &font,
            &mut keyboard,
            fbcons::USER_PROMPT,
            true,
            &status,
        )?;
        let mut passphrase = read_line(
            &mut display,
            &mut raster,
            &font,
            &mut keyboard,
            fbcons::PASSPHRASE_PROMPT,
            false,
            &status,
        )?;
        paint(&mut display, &mut raster, &font, "unlocking vault...", "", "")?;
        let attempt = fbcons::attempt(&mut factotum, &mut fbcons::ConsHost, &user, &passphrase);
        passphrase.replace_range(.., &"\0".repeat(passphrase.len()));
        status = attempt.status;
        paint(&mut display, &mut raster, &font, &status, "", "")?;
        if attempt.accepted {
            eprintln!("fbcons: {status}");
            return Ok(user);
        }
    }
}

fn read_line<T: DrawTransport + 'static>(
    display: &mut Display<T>,
    raster: &mut Image,
    font: &ConsoleFont,
    keyboard: &mut Keyboardctl,
    prompt: &str,
    echo: bool,
    status: &str,
) -> io::Result<String> {
    let mut line = String::new();
    paint(display, raster, font, status, prompt, "")?;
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
        paint(display, raster, font, status, prompt, visible)?;
    }
}

fn paint<T: DrawTransport + 'static>(
    display: &mut Display<T>,
    raster: &mut Image,
    font: &ConsoleFont,
    status: &str,
    prompt: &str,
    input: &str,
) -> io::Result<()> {
    let body_px = font.base_px().max(16.0);
    let title_px = (body_px + 4.0).min(24.0);
    let status_px = (body_px - 2.0).max(13.0);
    raster.clear(Rgba::new(14, 20, 30));
    raster.fill_rect(0, 0, raster.width as i32, 42, Rgba::new(30, 48, 68));
    font.draw_text(raster, 18, 10, title_px, 2, "R9 GRAPHICAL CONSOLE", Rgba::new(220, 235, 245));
    font.draw_text(raster, 18, 64, body_px, 2, "boot complete -- local login required", Rgba::WHITE);
    font.draw_text(raster, 18, 102, status_px, 1, status, Rgba::new(150, 190, 210));
    if !prompt.is_empty() {
        let x = font.draw_text(raster, 18, 144, body_px, 2, prompt, Rgba::new(215, 225, 220));
        let cursor_x = font.draw_text(raster, x, 144, body_px, 2, input, Rgba::new(215, 225, 220));
        let cell_w = font.cell_width(body_px, 2);
        raster.fill_rect(cursor_x, 165, cell_w, 2, Rgba::new(90, 220, 180));
    }
    canvas::paint(display, raster)
}
