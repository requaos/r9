//! The event loop every windowed game shares: mouse, keyboard and timer
//! events go to the game, and a B2/B3 press opens the game's `emenuhit`
//! menu (r9-draw's [`MenuHit`]) which owns the mouse until release.

use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::MouseEvent;
use r9_draw::menu::{Menu, MenuEvent, MenuHit, MenuPaint};

use crate::canvas::{Canvas, Rgba};

/// One input event.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Input {
    Mouse(MouseEvent),
    Key(char),
    Tick,
}

/// What an event asks of the loop.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Nothing,
    Redraw,
    Quit,
}

impl Outcome {
    pub fn redraw_if(changed: bool) -> Self {
        if changed { Outcome::Redraw } else { Outcome::Nothing }
    }
}

/// A game in its rio window.  `r` is the window rectangle in screen
/// coordinates, the space mouse events arrive in.
pub trait GameGui {
    fn render(&self, width: i32, height: i32) -> Canvas;
    fn input(&mut self, ev: Input, r: Rectangle) -> Outcome;
    /// The menu button `but` (2 or 3) opens, if any.
    fn menu(&mut self, _but: u32) -> Option<&mut Menu> {
        None
    }
    fn menu_hit(&mut self, _but: u32, _item: usize, _r: Rectangle) -> Outcome {
        Outcome::Redraw
    }
    fn tick_ms(&self) -> Option<u64> {
        None
    }
    /// Window size to ask rio for at start, as Harvey's `resize()` does.
    fn wctl_size(&self) -> Option<(i32, i32)> {
        None
    }
}

/// The font menus are drawn in: the canvas 5x7 glyphs at scale 2.
pub const MENU_FONT_HEIGHT: i32 = 16;
const MENU_SCALE: i32 = 2;

pub fn menu_text_width(s: &str) -> i32 {
    Canvas::text_width(s, MENU_SCALE)
}

/// A game plus the menu it has open.
pub struct Driver<G: GameGui> {
    pub game: G,
    open: Option<(u32, MenuHit)>,
    buttons: i32,
}

impl<G: GameGui> Driver<G> {
    pub fn new(game: G) -> Self {
        Self { game, open: None, buttons: 0 }
    }

    pub fn menu_open(&self) -> Option<&MenuHit> {
        self.open.as_ref().map(|(_, hit)| hit)
    }

    pub fn event(&mut self, ev: Input, r: Rectangle) -> Outcome {
        if let Some((but, mut hit)) = self.open.take() {
            let Input::Mouse(m) = ev else { return Outcome::Nothing };
            self.buttons = m.buttons;
            let Some(menu) = self.game.menu(but) else { return Outcome::Redraw };
            let before = hit.highlighted();
            return match hit.track(menu, &m) {
                MenuEvent::Tracking => {
                    let moved = before != hit.highlighted();
                    self.open = Some((but, hit));
                    Outcome::redraw_if(moved)
                }
                MenuEvent::Chosen(item) => match self.game.menu_hit(but, item, r) {
                    Outcome::Nothing => Outcome::Redraw,
                    other => other,
                },
                MenuEvent::Cancelled => Outcome::Redraw,
            };
        }
        if let Input::Mouse(m) = ev {
            let pressed = m.buttons & !self.buttons;
            self.buttons = m.buttons;
            for (but, mask) in [(2u32, 2i32), (3, 4)] {
                if pressed & mask == 0 {
                    continue;
                }
                if let Some(menu) = self.game.menu(but)
                    && !menu.items.is_empty()
                {
                    let hit = MenuHit::start(but, menu, menu_text_width, MENU_FONT_HEIGHT, &m, r);
                    self.open = Some((but, hit));
                    return Outcome::Redraw;
                }
            }
        }
        self.game.input(ev, r)
    }

    /// The game's frame with any open menu painted over it.
    pub fn render(&mut self, r: Rectangle) -> Canvas {
        let mut canvas = self.game.render(r.dx(), r.dy());
        if let Some((but, hit)) = &self.open
            && let Some(menu) = self.game.menu(*but)
        {
            paint_menu(&mut canvas, &hit.paint(menu, menu_text_width), r.min);
        }
        canvas
    }
}

fn rgb(v: u32) -> Rgba {
    Rgba::new((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

fn paint_menu(canvas: &mut Canvas, ops: &[MenuPaint], origin: Point) {
    for op in ops {
        match op {
            MenuPaint::Fill { r, rgb: c } => {
                let r = r.sub_pt(origin);
                canvas.fill_rect(r.min.x, r.min.y, r.dx(), r.dy(), rgb(*c));
            }
            MenuPaint::Border { r, width, rgb: c } => {
                let r = r.sub_pt(origin);
                canvas.frame_rect(r.min.x, r.min.y, r.dx(), r.dy(), *width, rgb(*c));
            }
            MenuPaint::Text { at, text, rgb: c } => {
                let at = at.sub(origin);
                canvas.text(at.x, at.y + 1, text, MENU_SCALE, rgb(*c));
            }
        }
    }
}

/// Ask rio to resize this window, as Harvey's games write `/dev/wctl`.
pub fn wctl_resize(dx: i32, dy: i32) {
    use std::io::Write;
    if let Ok(mut wctl) = std::fs::OpenOptions::new().write(true).open("/dev/wctl") {
        let command = format!("resize -dx {dx} -dy {dy}\n");
        let _ = wctl.write_all(command.as_bytes());
    }
}

/// Run `game` in this process's rio window until it quits.
pub fn run<G: GameGui>(game: G) -> Result<(), String> {
    use r9_draw::display::{Display, FsDrawTransport};
    use r9_draw::input::{Keyboardctl, Mousectl};
    use std::sync::mpsc;
    use std::time::Duration;

    if let Some((dx, dy)) = game.wctl_size() {
        wctl_resize(dx, dy);
    }
    let mut driver = Driver::new(game);
    let mut display = Display::<FsDrawTransport>::connect().map_err(|e| format!("draw: {e}"))?;
    let paint =
        |display: &mut Display<FsDrawTransport>, driver: &mut Driver<G>| -> Result<(), String> {
            let r = display.screen_rect();
            if r.dx() <= 0 || r.dy() <= 0 {
                return Ok(());
            }
            let canvas = driver.render(r);
            display.screen.load_rgba(r, &canvas.wire_rgba()).map_err(|e| e.to_string())?;
            display.flush().map_err(|e| e.to_string())
        };
    paint(&mut display, &mut driver)?;

    let (tx, rx) = mpsc::channel();
    let mtx = tx.clone();
    let _ = std::thread::Builder::new().name("game-mouse".into()).spawn(move || {
        if let Ok(mut mouse) = Mousectl::open() {
            while let Ok(ev) = mouse.read() {
                if mtx.send(Input::Mouse(ev)).is_err() {
                    break;
                }
            }
        }
    });
    let ktx = tx.clone();
    let _ = std::thread::Builder::new().name("game-kbd".into()).spawn(move || {
        if let Ok(mut kbd) = Keyboardctl::open() {
            while let Ok(ch) = kbd.read_rune() {
                if ktx.send(Input::Key(ch)).is_err() {
                    break;
                }
            }
        }
    });
    if let Some(ms) = driver.game.tick_ms() {
        let ttx = tx.clone();
        let _ = std::thread::Builder::new().name("game-tick".into()).spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(ms));
                if ttx.send(Input::Tick).is_err() {
                    break;
                }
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
            if let Input::Mouse(m) = ev
                && m.resized
            {
                let _ = display.reattach_winname();
                dirty = true;
                continue;
            }
            match driver.event(ev, display.screen_rect()) {
                Outcome::Quit => return Ok(()),
                Outcome::Redraw => dirty = true,
                Outcome::Nothing => {}
            }
        }
        if dirty {
            paint(&mut display, &mut driver)?;
        }
    }
    Ok(())
}
