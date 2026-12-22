//! `netmgr`: live rio GUI window for the network manager engine; `--once`
//! prints a text status snapshot and exits.

#![forbid(unsafe_code)]

use std::fs::OpenOptions;
use std::io::{Read, Write};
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
    width: Option<i32>,
    height: Option<i32>,
    demo: bool,
    once: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { width: None, height: None, demo: false, once: false }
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
                options.width = Some(width);
            }
            "-h" => {
                index += 1;
                let value = args.get(index).ok_or_else(|| USAGE.to_string())?;
                let height: i32 =
                    value.parse().map_err(|_| format!("netmgr: bad height {value:?}"))?;
                if !(1..=16384).contains(&height) {
                    return Err(format!("netmgr: bad height {value:?}"));
                }
                options.height = Some(height);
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

    fn start_ip_config(&mut self, adapter: &str, generation: u64) -> Result<(), String> {
        lock(&self.0).start_ip_config(adapter, generation)
    }

    fn dhcp_status(
        &mut self,
        adapter: &str,
    ) -> Result<Option<netmgr::DhcpStatus>, String> {
        lock(&self.0).dhcp_status(adapter)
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
    let root_screen = if Path::new("/dev/winname").exists() {
        Display::<FsDrawTransport>::connect_root().ok().map(|root| root.screen_rect())
    } else {
        None
    };
    if (options.width.is_some() || options.height.is_some())
        && let Some(screen) = root_screen
    {
        let rect = initial_window_rect(
            screen,
            options.width.unwrap_or(640),
            options.height.unwrap_or(480),
        );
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
    let mut prev_expanded: Option<String> = None;
    let mut collapsed_rect: Option<Rectangle> = None;

    loop {
        if let Some(root) = root_screen {
            sync_window_expansion(
                &engine,
                root,
                Some(display.screen_rect()),
                &mut prev_expanded,
                &mut collapsed_rect,
            );
        }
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

fn parse_wctl_rect(text: &str) -> Option<Rectangle> {
    let mut nums = text.split_whitespace().filter_map(|t| t.parse::<i32>().ok());
    let (x0, y0, x1, y1) = (nums.next()?, nums.next()?, nums.next()?, nums.next()?);
    if x1 > x0 && y1 > y0 {
        Some(Rectangle::from_coords(x0, y0, x1, y1))
    } else {
        None
    }
}

fn read_wctl_rect() -> Option<Rectangle> {
    let mut wctl = std::fs::File::open("/dev/wctl").ok()?;
    let mut buf = [0u8; 128];
    let n = wctl.read(&mut buf).ok()?;
    parse_wctl_rect(&String::from_utf8_lossy(&buf[..n]))
}

fn compute_expanded_rect(
    current: Rectangle,
    screen: Rectangle,
    min_w: i32,
    min_h: i32,
) -> Rectangle {
    let screen = screen.canon();
    let sw = screen.dx().max(1);
    let sh = screen.dy().max(1);
    let w = current.dx().max(min_w).min(sw);
    let h = current.dy().max(min_h).min(sh);
    let x0 = if current.min.x + w <= screen.max.x {
        current.min.x.max(screen.min.x)
    } else {
        (current.max.x.min(screen.max.x) - w).max(screen.min.x)
    };
    let y0 = if current.min.y + h <= screen.max.y {
        current.min.y.max(screen.min.y)
    } else {
        (screen.max.y - h).max(screen.min.y)
    };
    Rectangle::from_coords(x0, y0, (x0 + w).min(screen.max.x), (y0 + h).min(screen.max.y))
}

fn sync_window_expansion(
    engine: &NetMgr,
    root_screen: Rectangle,
    display_rect: Option<Rectangle>,
    prev_expanded: &mut Option<String>,
    collapsed_rect: &mut Option<Rectangle>,
) {
    let current_rect = || {
        read_wctl_rect()
            .or_else(|| display_rect.filter(|r| r.dx() > 0 && r.dy() > 0))
    };
    let was_expanded = prev_expanded.is_some();
    let is_expanded = engine.expanded.is_some();
    if is_expanded {
        if !was_expanded {
            *collapsed_rect = current_rect();
        }
        if let (Some((min_w, min_h)), Some(cur)) =
            (engine.expanded_min_size(), current_rect())
        {
            let target = compute_expanded_rect(cur, root_screen, min_w, min_h);
            if target != cur {
                wctl_resize(target);
            }
        }
    } else if was_expanded {
        if let Some(orig) = collapsed_rect.take() {
            wctl_resize(orig);
        }
    }
    if *prev_expanded != engine.expanded {
        *prev_expanded = engine.expanded.clone();
    }
}

fn wctl_resize(rect: Rectangle) {
    if let Ok(mut wctl) = OpenOptions::new().write(true).open("/dev/wctl") {
        let command =
            format!("resize -r {} {} {} {}\n", rect.min.x, rect.min.y, rect.max.x, rect.max.y);
        let _ = wctl.write_all(command.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expanded_rect_grows_down_and_clamps_to_right_edge() {
        let screen = Rectangle::from_coords(0, 0, 1920, 1080);
        // Compact window near top-right (as launched by startupWindows).
        let cur = Rectangle::from_coords(1584, 0, 1824, 88);
        let expanded = compute_expanded_rect(cur, screen, 400, 320);
        assert_eq!(expanded.dx(), 400);
        assert_eq!(expanded.dy(), 320);
        assert!(expanded.min.x >= screen.min.x && expanded.max.x <= screen.max.x);
        assert_eq!(expanded.min.y, 0);
        assert_eq!(expanded.max.y, 320);
    }

    #[test]
    fn expanded_rect_never_shrinks_already_large_window() {
        let screen = Rectangle::from_coords(0, 0, 1920, 1080);
        let cur = Rectangle::from_coords(100, 100, 800, 600);
        let expanded = compute_expanded_rect(cur, screen, 380, 300);
        assert_eq!(expanded, cur);
    }

    #[test]
    fn wctl_rect_parser_accepts_native_and_wsys_reads() {
        let native = parse_wctl_rect(" 944           0        1184          88 notcurrent visible\n")
            .unwrap();
        assert_eq!(native, Rectangle::from_coords(944, 0, 1184, 88));
        let wsys = parse_wctl_rect("r 944 0 1184 88\n").unwrap();
        assert_eq!(wsys, native);
        assert!(parse_wctl_rect("r 10 10 5 5\n").is_none());
    }

    #[test]
    fn expanded_rect_expands_leftward_on_1280_screen() {
        let screen = Rectangle::from_coords(0, 0, 1280, 720);
        let cur = Rectangle::from_coords(944, 0, 1184, 88);
        let expanded = compute_expanded_rect(cur, screen, 396, 335);
        assert_eq!(expanded, Rectangle::from_coords(788, 0, 1184, 335));
    }
}
