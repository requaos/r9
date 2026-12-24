//! The GUI main loop's dispatch, fed from scripted `/dev/mouse` and
//! `/dev/cons` transports.

use std::cell::{Cell, RefCell};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use acme::AcmeFs;
use acme::app::{App, Host, Input, Step, WindowSurface, open_window_mouse};
use acme::gpui_view::AcmeColors;
use r9_desktop_config::{
    ColorRole, DesktopFile, DesktopSettings, FontSource, LaunchMeta, Preset, encode,
};
use r9_draw::input::{
    BUTTON_2, Keyboardctl, MouseEvent, Mousectl, SCROLL_DOWN, ScriptStep, ScriptedTransport,
};
use r9_draw::{Color, Display, Point, RGBA32, Rectangle};
use r9_gpui::theme::{Theme, ThemeWatcher};
use r9_gpui::{R9Display, R9Window, SoftwareSurface, WindowRequest, WsysBackend, WsysHandle};

const RECT: Rectangle = Rectangle::from_coords(100, 50, 1000, 650);

struct NoWsys;

impl WsysBackend for NoWsys {
    fn create_window(&self, _: &WindowRequest) -> io::Result<WsysHandle> {
        Err(io::Error::other("unused"))
    }
    fn query_rect(&self, _: u32) -> io::Result<Rectangle> {
        Err(io::Error::other("unused"))
    }
    fn write_wctl(&self, _: u32, _: &str) -> io::Result<()> {
        Ok(())
    }
    fn close_window(&self, _: u32) {}
    fn read_snarf(&self) -> io::Result<String> {
        Ok(String::new())
    }
    fn write_snarf(&self, _: &str) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct Fills(Cell<usize>);

impl SoftwareSurface for Fills {
    fn fill_rect(&self, _: Rectangle, _: Color) -> io::Result<()> {
        self.0.set(self.0.get() + 1);
        Ok(())
    }
    fn flush(&self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct Log {
    ran: Vec<(Option<u32>, String)>,
    reattached: usize,
    windows: Vec<Rectangle>,
}

struct FakeHost {
    log: Rc<RefCell<Log>>,
    resized_to: Rectangle,
    fills: Rc<Fills>,
}

impl Host for FakeHost {
    fn reattach(&mut self) -> io::Result<Rectangle> {
        self.log.borrow_mut().reattached += 1;
        Ok(self.resized_to)
    }

    fn window(&mut self, rect: Rectangle) -> R9Window {
        self.log.borrow_mut().windows.push(rect);
        let display = R9Display::with_scale(1, rect, 1.0);
        let window = R9Window::new(1, display, Rc::new(NoWsys), self.fills.clone(), None);
        window.set_scroll_file("/nonexistent/acme-app-scroll");
        window
    }

    fn run(&mut self, win: Option<u32>, command: &str) {
        self.log.borrow_mut().ran.push((win, command.to_string()));
    }
}

fn app(body: &str) -> (App<FakeHost>, Rc<RefCell<Log>>, u32) {
    let mut fs = AcmeFs::new(Rectangle::from_coords(0, 0, 10, 10));
    let id = fs.alloc_window("", body, None);
    let log = Rc::new(RefCell::new(Log::default()));
    let host = FakeHost {
        log: log.clone(),
        resized_to: Rectangle::from_coords(200, 100, 800, 500),
        fills: Rc::new(Fills::default()),
    };
    (App::new(Arc::new(Mutex::new(fs)), host, RECT), log, id)
}

// A screen point over the first characters of the window's body.
fn body_point(app: &App<FakeHost>, id: u32) -> Point {
    let fs = app.fs.lock().unwrap();
    let local = fs.layout.pane(id).unwrap().body_rect.min.add(Point::new(4, 6));
    local.add(RECT.min)
}

fn mouse(records: &[MouseEvent]) -> Mousectl {
    let bytes = records.iter().flat_map(MouseEvent::encode_49b).collect();
    Mousectl::with_transport(ScriptedTransport::new([ScriptStep::Bytes(bytes)]))
}

fn feed(app: &mut App<FakeHost>, mut source: Mousectl, n: usize) -> Vec<Step> {
    (0..n).map(|_| app.dispatch(Input::Mouse(source.read().unwrap())).unwrap()).collect()
}

fn at(xy: Point, buttons: i32, msec: u32) -> MouseEvent {
    MouseEvent { xy, buttons, msec, resized: false }
}

#[test]
fn the_layout_is_the_window_in_local_coordinates() {
    let (app, log, _) = app("x\n");
    assert_eq!(app.fs.lock().unwrap().layout.screen(), Rectangle::from_coords(0, 0, 900, 600));
    assert_eq!(log.borrow().windows, [RECT]);
}

#[test]
fn button_two_on_a_command_runs_it_in_the_host() {
    let (mut app, log, id) = app("echo hi\n");
    let p = body_point(&app, id);
    let steps = feed(&mut app, mouse(&[at(p, BUTTON_2, 1), at(p, 0, 2)]), 2);
    assert_eq!(steps[0], Step::Redraw);
    assert_eq!(log.borrow().ran, [(Some(id), String::from("echo"))]);
}

#[test]
fn button_two_on_a_builtin_does_not_reach_the_host() {
    let (mut app, log, id) = app("Snarf\n");
    let p = body_point(&app, id);
    feed(&mut app, mouse(&[at(p, BUTTON_2, 1), at(p, 0, 2)]), 2);
    assert!(log.borrow().ran.is_empty());
    assert_eq!(app.fs.lock().unwrap().snarf, b"");
}

#[test]
fn exit_quits_the_main_loop() {
    let (mut app, log, id) = app("Exit\n");
    let p = body_point(&app, id);
    let steps = feed(&mut app, mouse(&[at(p, BUTTON_2, 1)]), 1);
    assert_eq!(steps, [Step::Quit]);
    assert!(log.borrow().ran.is_empty());
}

#[test]
fn the_wheel_scrolls_the_hovered_pane() {
    let text = (0..200).map(|line| format!("line {line}\n")).collect::<String>();
    let (mut app, _, id) = app(&text);
    let p = body_point(&app, id);
    let steps = feed(&mut app, mouse(&[at(p, SCROLL_DOWN, 1), at(p, 0, 2)]), 2);
    assert_eq!(steps[0], Step::Redraw);
    assert_eq!(app.fs.lock().unwrap().layout.pane(id).unwrap().scroll_line, 3);
}

#[test]
fn a_resize_record_reattaches_and_relayouts() {
    let (mut app, log, id) = app("x\n");
    let resize = MouseEvent { xy: Point::new(0, 0), buttons: 0, msec: 5, resized: true };
    assert_eq!(feed(&mut app, mouse(&[resize]), 1), [Step::Redraw]);
    assert_eq!(log.borrow().reattached, 1);
    assert_eq!(log.borrow().windows.last(), Some(&Rectangle::from_coords(200, 100, 800, 500)));
    let fs = app.fs.lock().unwrap();
    assert_eq!(fs.layout.screen(), Rectangle::from_coords(0, 0, 600, 400));
    assert!(fs.layout.pane(id).unwrap().body_rect.max.x <= 600);
}

// H22/H14 live: on #i/mousex acme never saw rio's 'r' record and left its window blank.
#[test]
fn the_pointer_is_the_windows_dev_mouse_and_carries_rios_resize() {
    let (mut app, log, _) = app("x\n");
    let resize = MouseEvent { xy: Point::new(0, 0), buttons: 0, msec: 5, resized: true };
    let opened = RefCell::new(None);
    let source = open_window_mouse(|path| {
        *opened.borrow_mut() = Some(path.to_path_buf());
        Ok(ScriptedTransport::new([ScriptStep::Bytes(resize.encode_49b().to_vec())]))
    })
    .unwrap();
    assert_eq!(opened.into_inner().as_deref(), Some(std::path::Path::new("/dev/mouse")));
    assert_eq!(feed(&mut app, source, 1), [Step::Redraw]);
    assert_eq!(log.borrow().reattached, 1);
}

#[test]
fn typed_runes_edit_the_focused_body() {
    let (mut app, _, id) = app("");
    let mut keys = Keyboardctl::with_transport(ScriptedTransport::new([ScriptStep::Bytes(
        "hé\x08y".as_bytes().to_vec(),
    )]));
    for _ in 0..4 {
        assert_eq!(app.dispatch(Input::Key(keys.read_rune().unwrap())).unwrap(), Step::Redraw);
    }
    assert_eq!(app.fs.lock().unwrap().docs[&id].body.as_str(), "hy");
}

#[test]
fn a_server_change_redraws_and_draw_fills_the_window() {
    let (mut app, _, _) = app("x\n");
    assert_eq!(app.dispatch(Input::Changed).unwrap(), Step::Redraw);
    let frame = app.draw().unwrap();
    assert!(frame.primitives > 0);
}

#[test]
fn commands_written_back_to_event_run_in_the_host() {
    let (mut app, log, id) = app("echo hi\nExit\n");
    app.fs.lock().unwrap().write_event(id, "MX0 4\n").unwrap();
    assert_eq!(app.dispatch(Input::Changed).unwrap(), Step::Redraw);
    assert_eq!(log.borrow().ran, [(Some(id), String::from("echo"))]);
    app.fs.lock().unwrap().write_event(id, "MX8 12\n").unwrap();
    assert_eq!(app.dispatch(Input::Changed).unwrap(), Step::Quit);
}

#[derive(Clone, Default)]
struct Recording(Rc<RefCell<Vec<u8>>>);

impl r9_draw::display::DrawTransport for Recording {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }
}

#[test]
fn the_window_surface_draws_local_rects_at_the_window_origin() {
    let local = Recording::default();
    let display = Rc::new(RefCell::new(Display::new(local.clone(), RECT, RGBA32)));
    let surface = WindowSurface::new(display.clone());
    surface.fill_rect(Rectangle::from_coords(0, 0, 10, 10), Color::WHITE).unwrap();
    display.borrow().flush().unwrap();

    let global = Recording::default();
    let direct = Display::new(global.clone(), RECT, RGBA32);
    direct.fill_screen(Rectangle::from_coords(100, 50, 110, 60), Color::WHITE).unwrap();
    direct.flush().unwrap();
    assert_eq!(*local.0.borrow(), *global.0.borrow());
}

fn preset_theme(preset: Preset) -> Theme {
    let mut settings = DesktopSettings::default();
    settings.theme.preset = preset;
    Theme::from_desktop(&settings)
}

fn fixture_font() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../../xtask/fixtures/root/lib/font/bit/fixed/unicode.6x13.font")
        .to_string_lossy()
        .into_owned()
}

fn plan9_theme() -> Theme {
    let mut settings = DesktopSettings::default();
    settings.shell.font.source = FontSource::Plan9;
    settings.shell.font.path = Some(fixture_font());
    Theme::from_desktop(&settings)
}

fn cfg_bytes(preset: Preset) -> Vec<u8> {
    let mut settings = DesktopSettings::default();
    settings.theme.preset = preset;
    encode(&DesktopFile {
        launch: LaunchMeta {
            vdbar: false,
            workspaces: 1,
            autolaunch: Vec::new(),
            startup_windows: Vec::new(),
        },
        settings,
        legacy: false,
    })
    .unwrap()
}

fn temp_path(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("acme-theme-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir.join("desktop.cfg")
}

fn scene_has(scene: &r9_gpui::scene::Scene, color: Color) -> bool {
    scene
        .primitives()
        .iter()
        .any(|p| matches!(p, r9_gpui::scene::ScenePrimitive::Quad(q) if q.background == color))
}

#[test]
fn a_theme_change_updates_the_view_palette_and_redraws() {
    let (mut app, _, _) = app("hello\n");
    assert_eq!(app.theme(), &Theme::classic());
    let dark = preset_theme(Preset::Dark);
    assert_eq!(app.dispatch(Input::Theme(dark.clone())).unwrap(), Step::Redraw);
    assert_eq!(app.theme(), &dark);

    let fs = app.fs.lock().unwrap();
    let colors = AcmeColors::from_theme(&dark);
    let classic = AcmeColors::from_theme(&Theme::classic());
    assert_eq!(colors.body_back, dark.color(ColorRole::WindowBg));
    assert_ne!(colors.body_back, classic.body_back);
    let scene = app.view().build_scene(&fs);
    assert!(scene_has(&scene, colors.body_back));
    assert!(scene_has(&scene, colors.tag_back));
    assert!(scene_has(&scene, colors.text));
    drop(fs);

    assert_eq!(app.dispatch(Input::Theme(dark)).unwrap(), Step::Idle);
}

#[test]
fn a_resize_keeps_the_active_theme() {
    let (mut app, _, _) = app("x\n");
    let dark = preset_theme(Preset::Dark);
    app.dispatch(Input::Theme(dark.clone())).unwrap();
    let resize = MouseEvent { xy: Point::new(0, 0), buttons: 0, msec: 5, resized: true };
    assert_eq!(feed(&mut app, mouse(&[resize]), 1), [Step::Redraw]);
    assert_eq!(app.theme(), &dark);
}

#[test]
fn a_plan9_theme_font_rebuilds_the_face_and_layout_metrics() {
    let (mut app, _, _) = app("Acme\n");
    assert_eq!((app.font().width(), app.font().height()), (12, 16));
    let theme = plan9_theme();
    assert_eq!(app.dispatch(Input::Theme(theme)).unwrap(), Step::Redraw);
    assert_eq!((app.font().width(), app.font().height()), (6, 13));
    let fs = app.fs.lock().unwrap();
    assert_eq!(fs.layout.metrics(), (6, 13));
    assert_eq!(fs.layout.row_tag_rect().dy(), 13);
}

#[test]
fn an_explicit_font_override_survives_theme_font_changes() {
    let (mut app, _, _) = app("x\n");
    app.set_explicit_font(true);
    assert_eq!(app.dispatch(Input::Theme(plan9_theme())).unwrap(), Step::Redraw);
    assert_eq!((app.font().width(), app.font().height()), (12, 16));
    assert_eq!(app.fs.lock().unwrap().layout.metrics(), (12, 16));
}

#[test]
fn the_theme_watcher_delivers_live_theme_changes_to_the_loop() {
    let path = temp_path("live");
    fs::write(&path, cfg_bytes(Preset::Dark)).unwrap();
    let (mut app, _, _) = app("x\n");
    let (tx, rx) = mpsc::channel();
    let mut watcher = ThemeWatcher::for_path(path.to_string_lossy().into_owned()).spawn_background(
        Duration::from_millis(20),
        move |theme| {
            let _ = tx.send(Input::Theme(theme));
        },
    );
    let first = rx.recv_timeout(Duration::from_secs(2)).expect("initial theme");
    assert_eq!(app.dispatch(first).unwrap(), Step::Redraw);
    assert_eq!(
        app.theme().rgba(ColorRole::WindowBg),
        preset_theme(Preset::Dark).rgba(ColorRole::WindowBg)
    );

    fs::write(&path, cfg_bytes(Preset::Light)).unwrap();
    let second = rx.recv_timeout(Duration::from_secs(2)).expect("changed theme");
    assert_eq!(app.dispatch(second).unwrap(), Step::Redraw);
    assert_eq!(
        app.theme().rgba(ColorRole::WindowBg),
        preset_theme(Preset::Light).rgba(ColorRole::WindowBg)
    );

    watcher.stop();
    let _ = fs::remove_dir_all(path.parent().unwrap());
}
