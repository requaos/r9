//! acme's GUI main loop: Harvey's `acme.c` mouse/keyboard threads feeding
//! one dispatcher, drawing into the rio window acme runs in.

use std::cell::RefCell;
use std::io;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};

use r9_draw::display::DrawTransport;
use r9_draw::input::{InputTransport, MouseEvent, Mousectl};
use r9_draw::{Color, Display, Rectangle};
use r9_gpui::theme::Theme;
use r9_gpui::{PresentedFrame, PresenterError, R9Window, SoftwareSurface, px};

use crate::font::AcmeFont;
use crate::fs::AcmeFs;
use crate::gpui_view::{AcmeChordOutcome, AcmeGpuiView, AcmeInputOutcome};
use crate::layout::WinId;

/// The window's pointer file (Harvey `initmouse(nil)`); rio's resize records and
/// focus routing arrive only here, never on the kernel's global `#i/mousex`.
pub const WINDOW_MOUSE: &str = "/dev/mouse";

/// Open the window's `/dev/mouse` with `open`.
pub fn open_window_mouse<T, O>(open: O) -> io::Result<Mousectl>
where
    T: InputTransport + 'static,
    O: FnOnce(&Path) -> io::Result<T>,
{
    Ok(Mousectl::with_transport(open(Path::new(WINDOW_MOUSE))?))
}

/// One event for the main loop.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Input {
    Mouse(MouseEvent),
    Key(char),
    /// The 9P server changed the model.
    Changed,
    /// The active desktop theme changed.
    Theme(Theme),
}

/// What the main loop does next.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    Idle,
    Redraw,
    Quit,
}

/// What the main loop needs from the window system and the process API.
pub trait Host {
    /// Re-attach to the window after a resize; its new screen rectangle.
    fn reattach(&mut self) -> io::Result<Rectangle>;
    /// The input/presentation window over screen rectangle `rect`.
    fn window(&mut self, rect: Rectangle) -> R9Window;
    /// Run an external command, for window `win` when it has one.
    fn run(&mut self, win: Option<WinId>, command: &str);
}

/// The dispatcher: the shared model, its view and the window.
pub struct App<H: Host> {
    pub fs: Arc<Mutex<AcmeFs>>,
    view: AcmeGpuiView,
    window: R9Window,
    host: H,
    /// `-f font` was given: theme font changes leave the face alone.
    explicit_font: bool,
}

fn local(rect: Rectangle) -> Rectangle {
    Rectangle::from_coords(0, 0, rect.dx().max(1), rect.dy().max(1))
}

impl<H: Host> App<H> {
    /// Lay acme out over the window at screen rectangle `rect`, with the
    /// builtin face and the classic theme.
    pub fn new(fs: Arc<Mutex<AcmeFs>>, host: H, rect: Rectangle) -> Self {
        Self::with_font(fs, host, rect, Rc::new(AcmeFont::builtin()))
    }

    /// Lay acme out drawing with `font` and the classic theme.
    pub fn with_font(fs: Arc<Mutex<AcmeFs>>, host: H, rect: Rectangle, font: Rc<AcmeFont>) -> Self {
        Self::with_theme_font(fs, host, rect, font, Theme::classic())
    }

    /// Lay acme out drawing with `font` and the shared `theme`.
    pub fn with_theme_font(
        fs: Arc<Mutex<AcmeFs>>,
        mut host: H,
        rect: Rectangle,
        font: Rc<AcmeFont>,
        theme: Theme,
    ) -> Self {
        let window = host.window(rect);
        window.set_line_height(px(font.height() as f32));
        {
            let mut model = lock(&fs);
            model.layout.set_metrics(font.width(), font.height());
            model.layout.set_screen(local(rect));
        }
        let view = AcmeGpuiView::with_theme_font(local(rect), font, theme);
        Self { fs, view, window, host, explicit_font: false }
    }

    /// Mark whether `-f` pinned the drawing face; a pinned face survives
    /// theme font changes.
    pub fn set_explicit_font(&mut self, explicit: bool) {
        self.explicit_font = explicit;
    }

    /// The active shared theme.
    pub fn theme(&self) -> &Theme {
        self.view.theme()
    }

    /// The active drawing face.
    pub fn font(&self) -> &AcmeFont {
        self.view.font()
    }

    /// The scene view.
    pub fn view(&self) -> &AcmeGpuiView {
        &self.view
    }

    /// Apply a changed theme: update the view, rebuild the Plan 9 face when
    /// the font spec changed and no `-f` override is pinned, update layout
    /// metrics and request a redraw.
    pub fn apply_theme(&mut self, theme: Theme) -> Step {
        if self.view.theme() == &theme {
            return Step::Idle;
        }
        let font_changed = self.view.theme().font != theme.font;
        if font_changed && !self.explicit_font {
            let (font, warning) = AcmeFont::for_theme(&theme, None);
            if let Some(warning) = warning {
                eprintln!("acme: {warning}");
            }
            let font = Rc::new(font);
            self.view.set_font(font.clone());
            self.window.set_line_height(px(font.height() as f32));
            lock(&self.fs).layout.set_metrics(font.width(), font.height());
        }
        self.view.set_theme(theme);
        Step::Redraw
    }

    // Commands and `Exit` that arrived through `event` writes.
    fn drain_requests(&mut self) -> Step {
        let (runs, exit) = {
            let mut fs = lock(&self.fs);
            // The plumber's edit-port messages: Harvey's MPlumb case.
            while let Some(m) = fs.pending_plumb.pop_front() {
                fs.plumb_message(&m);
            }
            (fs.pending_runs.drain(..).collect::<Vec<_>>(), std::mem::take(&mut fs.exit_requested))
        };
        if exit {
            return Step::Quit;
        }
        for (win, command) in runs {
            self.host.run(win, &command);
        }
        Step::Redraw
    }

    /// Apply one input event.
    pub fn dispatch(&mut self, input: Input) -> io::Result<Step> {
        match input {
            Input::Changed => Ok(self.drain_requests()),
            Input::Theme(theme) => Ok(self.apply_theme(theme)),
            Input::Key(rune) => {
                let typed = self.view.type_rune(&mut lock(&self.fs), rune);
                Ok(if typed.is_some() { Step::Redraw } else { Step::Idle })
            }
            Input::Mouse(event) if event.resized => {
                let rect = self.host.reattach()?;
                let font = self.view.font_rc();
                let theme = self.view.theme().clone();
                self.window = self.host.window(rect);
                self.window.set_line_height(px(font.height() as f32));
                self.view = AcmeGpuiView::with_theme_font(local(rect), font, theme);
                lock(&self.fs).layout.set_screen(local(rect));
                Ok(Step::Redraw)
            }
            Input::Mouse(event) => {
                let outcomes = self.view.handle_mouse(&mut lock(&self.fs), &self.window, event);
                let mut step = Step::Idle;
                for outcome in outcomes {
                    match outcome {
                        AcmeInputOutcome::Chord(AcmeChordOutcome::None) => {}
                        AcmeInputOutcome::Chord(AcmeChordOutcome::Exit) => return Ok(Step::Quit),
                        AcmeInputOutcome::Chord(AcmeChordOutcome::Run { win, command }) => {
                            self.host.run(win, &command);
                            step = Step::Redraw;
                        }
                        _ => step = Step::Redraw,
                    }
                }
                Ok(step)
            }
        }
    }

    /// Render the model into the window.
    pub fn draw(&self) -> Result<PresentedFrame, PresenterError> {
        let scene = self.view.build_scene(&lock(&self.fs));
        self.window.draw(&scene)
    }
}

fn lock(fs: &Mutex<AcmeFs>) -> MutexGuard<'_, AcmeFs> {
    fs.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The window's draw(3) image as a surface in window-local coordinates.
pub struct WindowSurface<T: DrawTransport + 'static> {
    display: Rc<RefCell<Display<T>>>,
}

impl<T: DrawTransport + 'static> WindowSurface<T> {
    pub fn new(display: Rc<RefCell<Display<T>>>) -> Self {
        Self { display }
    }
}

impl<T: DrawTransport + 'static> SoftwareSurface for WindowSurface<T> {
    fn fill_rect(&self, rect: Rectangle, color: Color) -> io::Result<()> {
        let display = self.display.borrow();
        display.fill_screen(rect.add(display.screen_rect().min), color)
    }

    fn flush(&self) -> io::Result<()> {
        self.display.borrow().flush()
    }
}
