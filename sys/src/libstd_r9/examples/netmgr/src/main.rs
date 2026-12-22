//! `netmgr`: live rio GUI window for the network manager engine; `--once`
//! prints a text status snapshot and exits.

#![forbid(unsafe_code)]

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use netmgr::engine::UiAction;
use netmgr::{
    BackendSnapshot, FactotumBackend, LiveFactotumBackend, LiveNetBackend, MockFactotumBackend,
    MockNetBackend, NetBackend, NetMgr, SecretString, poll_snapshot,
};
use r9_draw::Rectangle;
use r9_draw::display::{Display, FsDrawTransport};
use r9_draw::input::{BUTTON_1, BUTTON_3, Keyboardctl, MouseEvent, Mousectl};

const USAGE: &str = "usage: netmgr [-w width] [-h height] [--demo] [--once]";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Options {
    width: i32,
    height: i32,
    demo: bool,
    once: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { width: 640, height: 480, demo: false, once: false }
    }
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-w" => {
                index += 1;
                let value = args.get(index).ok_or_else(|| USAGE.to_string())?;
                let width: i32 =
                    value.parse().map_err(|_| format!("netmgr: bad width {value:?}"))?;
                if !(1..=16384).contains(&width) {
                    return Err(format!("netmgr: bad width {value:?}"));
                }
                options.width = width;
            }
            "-h" => {
                index += 1;
                let value = args.get(index).ok_or_else(|| USAGE.to_string())?;
                let height: i32 =
                    value.parse().map_err(|_| format!("netmgr: bad height {value:?}"))?;
                if !(1..=16384).contains(&height) {
                    return Err(format!("netmgr: bad height {value:?}"));
                }
                options.height = height;
            }
            "--demo" => options.demo = true,
            "--once" => options.once = true,
            other => return Err(format!("netmgr: unknown argument {other:?}\n{USAGE}")),
        }
        index += 1;
    }
    Ok(options)
}

struct SharedNet(Arc<Mutex<MockNetBackend>>);

impl NetBackend for SharedNet {
    fn list_adapters(&mut self) -> Result<Vec<netmgr::Adapter>, String> {
        lock(&self.0).list_adapters()
    }

    fn scan_wifi(&mut self, adapter: &str) -> Result<Vec<netmgr::ScanEntry>, String> {
        lock(&self.0).scan_wifi(adapter)
    }

    fn trigger_scan(&mut self, adapter: &str) -> Result<(), String> {
        lock(&self.0).trigger_scan(adapter)
    }

    fn connect_wifi(
        &mut self,
        adapter: &str,
        essid: &str,
        security: netmgr::WifiSecurity,
        psk: Option<&SecretString>,
    ) -> Result<(), String> {
        lock(&self.0).connect_wifi(adapter, essid, security, psk)
    }

    fn disconnect_wifi(&mut self, adapter: &str) -> Result<(), String> {
        lock(&self.0).disconnect_wifi(adapter)
    }
}

struct SharedFactotum(Arc<Mutex<MockFactotumBackend>>);

impl FactotumBackend for SharedFactotum {
    fn list_saved(&mut self) -> Result<Vec<String>, String> {
        lock(&self.0).list_saved()
    }

    fn retrieve(&mut self, essid: &str) -> Result<SecretString, String> {
        lock(&self.0).retrieve(essid)
    }

    fn store(&mut self, essid: &str, secret: &SecretString) -> Result<(), String> {
        lock(&self.0).store(essid, secret)
    }

    fn forget(&mut self, essid: &str) -> Result<(), String> {
        lock(&self.0).forget(essid)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn demo_backends() -> (Arc<Mutex<MockNetBackend>>, Arc<Mutex<MockFactotumBackend>>) {
    let net = Arc::new(Mutex::new(MockNetBackend::demo()));
    let mut fact = MockFactotumBackend::new();
    fact.save_credential("Cafe Net", "demo-secret");
    (net, Arc::new(Mutex::new(fact)))
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let options = match parse_args(&raw) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    if options.once {
        let mut engine = NetMgr::new();
        if options.demo {
            let (net, fact) = demo_backends();
            let mut shared_net = SharedNet(net);
            let mut shared_fact = SharedFactotum(fact);
            engine.refresh(&mut shared_net, &mut shared_fact);
        } else {
            let mut net = LiveNetBackend::new();
            let mut fact = LiveFactotumBackend::new();
            engine.refresh(&mut net, &mut fact);
        }
        print!("{}", engine.summary_text());
        if let Some(status) = &engine.status
            && status.is_error
        {
            eprintln!("netmgr: {}", status.text);
        }
        return ExitCode::SUCCESS;
    }
    match run(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("netmgr: {error}");
            ExitCode::FAILURE
        }
    }
}

enum Event {
    Mouse(MouseEvent),
    Key(char),
    Snapshot(BackendSnapshot),
}

fn run(options: Options) -> Result<(), String> {
    if Path::new("/dev/winname").exists()
        && let Ok(root) = Display::<FsDrawTransport>::connect_root()
    {
        let screen = root.screen_rect();
        let rect = initial_window_rect(screen, options.width, options.height);
        wctl_resize(rect);
    }

    let mut display =
        Display::<FsDrawTransport>::connect().map_err(|error| format!("draw: {error}"))?;

    let (demo_net, demo_fact) = demo_backends();
    let (mut ui_net, mut ui_fact): (Box<dyn NetBackend>, Box<dyn FactotumBackend>) = if options.demo
    {
        (Box::new(SharedNet(demo_net.clone())), Box::new(SharedFactotum(demo_fact.clone())))
    } else {
        (Box::new(LiveNetBackend::new()), Box::new(LiveFactotumBackend::new()))
    };

    let mut engine = NetMgr::with_theme(netmgr::Theme::active());
    let screen = display.screen_rect();
    engine.set_viewport(screen.dx().max(1), screen.dy().max(1));

    let (tx, rx) = mpsc::channel::<Event>();

    let mouse_tx = tx.clone();
    let _ = std::thread::Builder::new().name("netmgr-mouse".into()).spawn(move || {
        if let Ok(mut mouse) = Mousectl::open() {
            while let Ok(event) = mouse.read() {
                if mouse_tx.send(Event::Mouse(event)).is_err() {
                    break;
                }
            }
        }
    });

    let key_tx = tx.clone();
    let _ = std::thread::Builder::new().name("netmgr-kbd".into()).spawn(move || {
        if let Ok(mut keyboard) = Keyboardctl::open() {
            while let Ok(ch) = keyboard.read_rune() {
                if key_tx.send(Event::Key(ch)).is_err() {
                    break;
                }
            }
        }
    });

    let poll_tx = tx.clone();
    let demo = options.demo;
    let poll_net = demo_net.clone();
    let poll_fact = demo_fact.clone();
    let _ = std::thread::Builder::new().name("netmgr-poll".into()).spawn(move || {
        let (mut net, mut fact): (Box<dyn NetBackend>, Box<dyn FactotumBackend>) = if demo {
            (Box::new(SharedNet(poll_net)), Box::new(SharedFactotum(poll_fact)))
        } else {
            (Box::new(LiveNetBackend::new()), Box::new(LiveFactotumBackend::new()))
        };
        loop {
            let snapshot = poll_snapshot(net.as_mut(), fact.as_mut());
            if poll_tx.send(Event::Snapshot(snapshot)).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1500));
        }
    });
    drop(tx);

    let mut prev_buttons = 0i32;
    let mut menu_tracking = false;
    let mut dirty = true;

    loop {
        if dirty {
            let rect = display.screen_rect();
            if rect.dx() > 0 && rect.dy() > 0 {
                engine.set_viewport(rect.dx(), rect.dy());
                let rgba = engine.render_rgba();
                display.screen.load_rgba(rect, &rgba).map_err(|error| format!("draw: {error}"))?;
                display.flush().map_err(|error| format!("draw: {error}"))?;
            }
            dirty = false;
        }
        let Ok(first) = rx.recv() else {
            return Ok(());
        };
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        for event in batch {
            match event {
                Event::Snapshot(snapshot) => {
                    engine.apply_snapshot(snapshot);
                    dirty = true;
                }
                Event::Key(ch) => {
                    let action = engine.handle_key(ch, ui_net.as_mut(), ui_fact.as_mut());
                    if action == UiAction::Close {
                        return Ok(());
                    }
                    dirty = true;
                }
                Event::Mouse(event) if event.resized => {
                    if let Ok(rect) = display.reattach_winname() {
                        engine.set_viewport(rect.dx(), rect.dy());
                    } else {
                        let rect = display.screen_rect();
                        engine.set_viewport(rect.dx(), rect.dy());
                    }
                    prev_buttons = 0;
                    menu_tracking = false;
                    dirty = true;
                }
                Event::Mouse(event) => {
                    let rect = display.screen_rect();
                    engine.set_viewport(rect.dx().max(1), rect.dy().max(1));
                    let x = event.xy.x - rect.min.x;
                    let y = event.xy.y - rect.min.y;
                    let left_pressed = event.has_button(BUTTON_1) && prev_buttons & BUTTON_1 == 0;
                    let right_pressed = event.has_button(BUTTON_3) && prev_buttons & BUTTON_3 == 0;
                    if menu_tracking {
                        if event.has_button(BUTTON_3) {
                            engine.menu_hover(x, y);
                            dirty = true;
                        } else {
                            engine.menu_hover(x, y);
                            let action =
                                engine.menu_release(x, y, ui_net.as_mut(), ui_fact.as_mut());
                            menu_tracking = false;
                            dirty = true;
                            if action == UiAction::Close {
                                return Ok(());
                            }
                        }
                    } else if right_pressed {
                        let action =
                            engine.press(x, y, BUTTON_3, ui_net.as_mut(), ui_fact.as_mut());
                        if action == UiAction::Close {
                            return Ok(());
                        }
                        if engine.menu.is_some() {
                            menu_tracking = true;
                        }
                        dirty = true;
                    } else if left_pressed {
                        let action =
                            engine.press(x, y, BUTTON_1, ui_net.as_mut(), ui_fact.as_mut());
                        if action == UiAction::Close {
                            return Ok(());
                        }
                        dirty = true;
                    }
                    prev_buttons = event.buttons;
                }
            }
        }
    }
}

fn initial_window_rect(screen: Rectangle, width: i32, height: i32) -> Rectangle {
    let screen = screen.canon();
    let w = width.max(1).min(screen.dx().max(1));
    let h = height.max(1).min(screen.dy().max(1));
    let x0 = screen.min.x + (screen.dx() - w).max(0) / 2;
    let y0 = screen.min.y + (screen.dy() - h).max(0) / 2;
    Rectangle::from_coords(x0, y0, x0 + w, y0 + h)
}

fn wctl_resize(rect: Rectangle) {
    if let Ok(mut wctl) = OpenOptions::new().write(true).open("/dev/wctl") {
        let _ =
            writeln!(wctl, "resize -r {} {} {} {}", rect.min.x, rect.min.y, rect.max.x, rect.max.y);
    }
}
