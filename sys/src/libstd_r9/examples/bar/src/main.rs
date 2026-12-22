//! `bar`: live virtual desktop pager pinned across all `rio` desktops.

#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

use bar::{
    BarTheme, ContextMenuSpec, DEFAULT_BAR_HEIGHT, DesktopKind, DesktopSlot, MenuCommand, Options,
    PagerModel, build_context_menu, draw_menu_overlay, hit_tile, merge_discovered_remotes,
    parse_vdesk_map, parse_vdesk_table, placement_rect, render_pager, text_width,
};
use r9_draw::Rectangle;
use r9_draw::display::{Display, FsDrawTransport};
use r9_draw::input::{BUTTON_1, BUTTON_3, Keyboardctl, MouseEvent, Mousectl};
use r9_draw::menu::{Menu, MenuEvent, MenuHit};

const VDESK_PATH: &str = "/dev/wsys/vdesk";
const VDESKMAP_PATH: &str = "/dev/wsys/vdeskmap";
const MENU_ITEM_H: i32 = 16;

enum Event {
    Mouse(MouseEvent),
    Key(char),
    Tick,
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
        let model = read_model();
        println!("{}", bar::format_summary(&model));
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
    // Pin `bar` visible across every virtual desktop.
    wctl_write("sticky\n");

    if (options.placement.is_some() || options.width.is_some())
        && Path::new("/dev/winname").exists()
        && let Ok(root) = Display::<FsDrawTransport>::connect_root()
    {
        let screen = root.screen_rect();
        let placement = options.placement.unwrap_or(bar::Placement::Br);
        let width = options.width.unwrap_or(280).max(1);
        let rect = placement_rect(placement, screen, width, DEFAULT_BAR_HEIGHT);
        wctl_write(&format!(
            "resize -r {} {} {} {}\n",
            rect.min.x, rect.min.y, rect.max.x, rect.max.y
        ));
    }

    let mut display =
        Display::<FsDrawTransport>::connect().map_err(|error| format!("draw: {error}"))?;
    let mut theme = BarTheme::active();
    let mut model = read_model();
    let mut prev_buttons = 0i32;
    let mut open_menu: Option<(ContextMenuSpec, Menu, MenuHit)> = None;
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
        std::thread::sleep(Duration::from_millis(250));
        if tick_tx.send(Event::Tick).is_err() {
            break;
        }
    });
    drop(tx);

    loop {
        if dirty {
            paint(&mut display, &model, &theme, &open_menu)?;
            dirty = false;
        }
        let Ok(first) = rx.recv() else { return Ok(()) };
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        for event in batch {
            match event {
                Event::Mouse(m) if m.resized => {
                    let _ = display.reattach_winname();
                    open_menu = None;
                    prev_buttons = 0;
                    dirty = true;
                }
                Event::Mouse(m) => {
                    let rect = display.screen_rect();
                    if let Some((spec, mut menu, mut hit)) = open_menu.take() {
                        match hit.track(&mut menu, &m) {
                            MenuEvent::Tracking => {
                                open_menu = Some((spec, menu, hit));
                                dirty = true;
                            }
                            MenuEvent::Chosen(item) => {
                                if let Some(cmd) = spec.actions.get(item) {
                                    if execute_menu_command(cmd, &model) {
                                        return Ok(());
                                    }
                                    model = read_model();
                                }
                                dirty = true;
                            }
                            MenuEvent::Cancelled => {
                                dirty = true;
                            }
                        }
                        prev_buttons = m.buttons;
                        continue;
                    }
                    let left_pressed = m.has_button(BUTTON_1) && (prev_buttons & BUTTON_1) == 0;
                    let right_pressed = m.has_button(BUTTON_3) && (prev_buttons & BUTTON_3) == 0;
                    let lx = m.xy.x - rect.min.x;
                    let ly = m.xy.y - rect.min.y;
                    let hovered = hit_tile(model.slots.len(), rect.dx(), rect.dy(), lx, ly);
                    if left_pressed {
                        if let Some(idx) = hovered
                            && let Some(slot) = model.slots.get(idx)
                        {
                            activate_slot(slot);
                            model = read_model();
                            dirty = true;
                        }
                    } else if right_pressed {
                        let spec = build_context_menu(&model, hovered);
                        let mut menu = Menu::new(&spec.labels);
                        let hit = MenuHit::start(
                            3,
                            &mut menu,
                            |label| text_width(label, 1),
                            MENU_ITEM_H,
                            &m,
                            rect,
                        );
                        open_menu = Some((spec, menu, hit));
                        dirty = true;
                    }
                    prev_buttons = m.buttons;
                }
                Event::Key(ch) => match ch {
                    'q' | 'Q' | '\u{7f}' | '\u{1b}' | '\u{03}' | '\u{04}' => return Ok(()),
                    'n' | 'N' => {
                        let next = model.next_local_number();
                        vdesk_write(&format!("new local desk{next}\n"));
                        model = read_model();
                        dirty = true;
                    }
                    '1'..='9' => {
                        let idx = (ch as u8 - b'1') as usize;
                        if let Some(slot) = model.slots.get(idx) {
                            activate_slot(slot);
                            model = read_model();
                            dirty = true;
                        }
                    }
                    _ => {}
                },
                Event::Tick => {
                    let next_model = read_model();
                    let next_theme = BarTheme::active();
                    if next_model != model || next_theme != theme {
                        model = next_model;
                        theme = next_theme;
                        dirty = true;
                    }
                }
            }
        }
    }
}

fn activate_slot(slot: &DesktopSlot) {
    match slot.id {
        Some(id) => vdesk_write(&format!("focus {id}\n")),
        None if slot.kind == DesktopKind::RemoteDiscovered => {
            vdesk_write(&format!("mount {} {}\n", slot.target, slot.label));
        }
        None => {}
    }
}

fn execute_menu_command(cmd: &MenuCommand, model: &PagerModel) -> bool {
    match cmd {
        MenuCommand::NewDesktop => {
            let next = model.next_local_number();
            vdesk_write(&format!("new local desk{next}\n"));
            false
        }
        MenuCommand::RemoveDesktop { id, remote } => {
            if *remote {
                vdesk_write(&format!("unmount {id}\n"));
            } else {
                vdesk_write(&format!("close {id}\n"));
            }
            false
        }
        MenuCommand::Exit => true,
    }
}

fn read_model() -> PagerModel {
    let mut slots = fs::read_to_string(VDESK_PATH)
        .map(|text| parse_vdesk_table(&text))
        .unwrap_or_default();
    if slots.is_empty() {
        slots.push(DesktopSlot {
            id: Some(1),
            kind: DesktopKind::Local,
            active: true,
            window_count: 0,
            target: "-".to_string(),
            label: "desk1".to_string(),
        });
    }
    let discovered = discover_remote_rios();
    let local_wsys = std::env::var("wsys").ok();
    merge_discovered_remotes(&mut slots, &discovered, local_wsys.as_deref());
    let map = fs::read_to_string(VDESKMAP_PATH)
        .map(|text| parse_vdesk_map(&text))
        .unwrap_or_default();
    PagerModel { slots, map }
}

fn discover_remote_rios() -> Vec<(String, String)> {
    let mut out = Vec::new();
    // Local /srv peer rio exports (excluding our own $wsys, filtered in merge).
    if let Ok(entries) = fs::read_dir("/srv") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("rio.") {
                let endpoint = format!("/srv/{name}");
                let label = name.strip_prefix("rio.").unwrap_or(&name).to_string();
                out.push((endpoint, label));
            }
        }
    }
    // Mesh-mounted remote domains under /n/dom/<peer>/srv/rio.*
    if let Ok(peers) = fs::read_dir("/n/dom") {
        for peer in peers.flatten() {
            let peer_name = peer.file_name().to_string_lossy().into_owned();
            let srv_dir = peer.path().join("srv");
            if let Ok(entries) = fs::read_dir(&srv_dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with("rio.") {
                        let endpoint = format!("/n/dom/{peer_name}/srv/{name}");
                        out.push((endpoint, peer_name.clone()));
                    }
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn wctl_write(cmd: &str) {
    if let Ok(mut wctl) = OpenOptions::new().write(true).open("/dev/wctl") {
        let _ = wctl.write_all(cmd.as_bytes());
    }
}

fn vdesk_write(cmd: &str) {
    if let Ok(mut vdesk) = OpenOptions::new().write(true).open(VDESK_PATH) {
        let _ = vdesk.write_all(cmd.as_bytes());
    }
}

fn paint(
    display: &mut Display<FsDrawTransport>,
    model: &PagerModel,
    theme: &BarTheme,
    open_menu: &Option<(ContextMenuSpec, Menu, MenuHit)>,
) -> Result<(), String> {
    let rect = display.screen_rect();
    let width = rect.dx();
    let height = rect.dy();
    if width <= 0 || height <= 0 {
        return Ok(());
    }
    let mut pixels = render_pager(model, width, height, theme);
    if let Some((spec, _, hit)) = open_menu {
        let r = hit.layout.menur;
        let local_rect = Rectangle::from_coords(
            r.min.x - rect.min.x,
            r.min.y - rect.min.y,
            r.max.x - rect.min.x,
            r.max.y - rect.min.y,
        );
        draw_menu_overlay(
            &mut pixels,
            width,
            height,
            local_rect,
            &spec.labels,
            hit.lasti,
            MENU_ITEM_H,
            theme,
        );
    }
    display.screen.load_rgba(rect, &pixels).map_err(|error| format!("draw: {error}"))?;
    display.flush().map_err(|error| format!("draw: {error}"))
}
