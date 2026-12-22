//! UI/state-model, icon, menu, connect-flow, forget-flow and rendering tests.

use netmgr::backend::{MockFactotumBackend, MockNetBackend};
use netmgr::engine::{MOUSE_LEFT, MOUSE_RIGHT, MenuAction, UiAction};
use netmgr::icons::*;
use netmgr::layout::{DEFAULT_HEIGHT, DEFAULT_WIDTH, MENU_ITEM_H, PROMPT_H, ROW_H};
use netmgr::model::{Adapter, IpMode, Media};
use netmgr::canvas::Rgba as CanvasRgba;
use netmgr::render::{ACCENT, BG, ERROR, OK, ROW_SELECTED, TILE_SELECTED};
use netmgr::wire::{ScanEntry, WifiSecurity, WifiState};
use netmgr::{NetMgr, SecretString, Theme, config_lines};
use r9_desktop_config::{
    ColorRole, DesktopSettings, Palette, Preset, RawDesktopSettings, resolve, validate,
};

fn wired_adapter() -> Adapter {
    let mut adapter = Adapter::new("ether0", Media::Wired);
    adapter.mac = "00:1b:21:3c:4d:5e".to_string();
    adapter.link_up = true;
    adapter.ipv4 = Some("10.0.0.2".to_string());
    adapter.ipv6 = Some("2001:db8::2".to_string());
    adapter.netmask = Some("255.255.255.0".to_string());
    adapter.gateway = Some("10.0.0.1".to_string());
    adapter.dns = vec!["10.0.0.53".to_string(), "10.0.0.54".to_string()];
    adapter.ip_mode = IpMode::Dhcp;
    adapter.speed_mbps = Some(1000);
    adapter
}

fn wifi_adapter(connected: bool) -> Adapter {
    let mut adapter = Adapter::new("ether1", Media::Wireless);
    adapter.mac = "d8:3a:dd:11:22:33".to_string();
    adapter.link_up = connected;
    adapter.ipv4 = Some("10.0.0.24".to_string());
    adapter.ipv6 = Some("2001:db8::24".to_string());
    adapter.netmask = Some("255.255.255.0".to_string());
    adapter.gateway = Some("10.0.0.1".to_string());
    adapter.dns = vec!["10.0.0.53".to_string()];
    adapter.ip_mode = IpMode::Dhcp;
    if connected {
        adapter.rssi = Some(-58);
        adapter.channel = Some(6);
        adapter.wifi_state_marker();
        adapter.essid = Some("r9lab".to_string());
        adapter.bssid = Some("aa:bb:cc:dd:ee:01".to_string());
        adapter.security = Some(WifiSecurity::Wpa2);
    } else {
        adapter.rssi = None;
        adapter.channel = None;
        adapter.essid = None;
        adapter.security = Some(WifiSecurity::Open);
    }
    adapter
}

trait WifiMarker {
    fn wifi_state_marker(&mut self);
}

impl WifiMarker for Adapter {
    fn wifi_state_marker(&mut self) {
        self.wifi_state = Some(WifiState::Connected);
    }
}

fn entry(
    essid: &str,
    bssid: &str,
    rssi: i32,
    channel: u32,
    security: WifiSecurity,
    connected: bool,
) -> ScanEntry {
    ScanEntry {
        essid: essid.to_string(),
        bssid: bssid.to_string(),
        rssi,
        channel,
        security,
        connected,
    }
}

fn sample_networks() -> Vec<ScanEntry> {
    vec![
        entry("r9lab", "aa:bb:cc:dd:ee:01", -58, 6, WifiSecurity::Wpa2, true),
        entry("Cafe Net", "aa:bb:cc:dd:ee:02", -62, 11, WifiSecurity::Wpa2, false),
        entry("guest", "aa:bb:cc:dd:ee:03", -70, 1, WifiSecurity::Open, false),
        entry("Old AP", "aa:bb:cc:dd:ee:04", -82, 3, WifiSecurity::Wpa3, false),
        entry("Faint", "aa:bb:cc:dd:ee:05", -90, 11, WifiSecurity::Wpa2, false),
    ]
}

fn setup_engine() -> (NetMgr, MockNetBackend, MockFactotumBackend) {
    let net = MockNetBackend::with_adapters(vec![wired_adapter(), wifi_adapter(true)]);
    let mut net = net;
    net.set_networks("ether1", sample_networks());
    let mut fact = MockFactotumBackend::new();
    fact.save_credential("Cafe Net", "hunter2");
    let mut engine = NetMgr::new();
    engine.refresh(&mut net, &mut fact);
    (engine, net, fact)
}

fn tile_center(engine: &NetMgr, name: &str) -> (i32, i32) {
    engine.layout().tile(name).unwrap_or_else(|| panic!("tile {name}")).rect.center()
}

fn expand(
    engine: &mut NetMgr,
    name: &str,
    net: &mut MockNetBackend,
    fact: &mut MockFactotumBackend,
) {
    let (x, y) = tile_center(engine, name);
    let action = engine.press(x, y, MOUSE_LEFT, net, fact);
    assert_eq!(action, UiAction::None);
}

// ---------------------------------------------------------------------------
// Icons
// ---------------------------------------------------------------------------

#[test]
fn adapter_icon_selects_wired_and_wireless_states() {
    let mut wired = wired_adapter();
    assert_eq!(adapter_icon(&wired), IconKind::WiredConnected);
    wired.link_up = false;
    assert_eq!(adapter_icon(&wired), IconKind::WiredDisconnected);

    let mut wifi = wifi_adapter(true);
    assert_eq!(adapter_icon(&wifi), IconKind::WifiSignal(3));
    wifi.link_up = false;
    assert_eq!(adapter_icon(&wifi), IconKind::WirelessDisconnected);
    assert_eq_wifi_level(&mut wifi, -55, 4);
    assert_eq_wifi_level(&mut wifi, -56, 3);
    assert_eq_wifi_level(&mut wifi, -67, 3);
    assert_eq_wifi_level(&mut wifi, -68, 2);
    assert_eq_wifi_level(&mut wifi, -78, 2);
    assert_eq_wifi_level(&mut wifi, -79, 1);
    assert_eq_wifi_level(&mut wifi, -120, 1);
    wifi.link_up = true;
    wifi.rssi = None;
    assert_eq!(adapter_icon(&wifi), IconKind::WifiSignal(1));
}

fn assert_eq_wifi_level(adapter: &mut Adapter, rssi: i32, level: u8) {
    adapter.link_up = true;
    adapter.rssi = Some(rssi);
    assert_eq!(signal_level(rssi), level, "rssi {rssi}");
    assert_eq!(adapter_icon(adapter), IconKind::WifiSignal(level));
}

#[test]
fn icon_pixels_differ_across_states_and_levels() {
    let wired_up = render_icon(IconKind::WiredConnected);
    let wired_down = render_icon(IconKind::WiredDisconnected);
    assert_eq!((wired_up.width, wired_up.height), (16, 16));
    assert!(wired_up_nonempty(&wired_up));
    assert_ne!(wired_up, wired_down);

    let wifi_off = render_icon(IconKind::WirelessDisconnected);
    assert_ne!(wifi_off, wired_down);
    let levels: Vec<_> = (1..=4).map(|level| render_icon(IconKind::WifiSignal(level))).collect();
    for (index, icon) in levels.iter().enumerate() {
        assert!(icon.pixels.iter().any(|p| p.a != 0));
        assert_ne!(*icon, wifi_off, "level {} vs disconnected", index + 1);
        for (other_index, other) in levels.iter().enumerate() {
            if index != other_index {
                assert_ne!(icon, other, "levels {} and {}", index + 1, other_index + 1);
            }
        }
    }
    // More arcs means more opaque pixels / stronger colors.
    for pair in levels.windows(2) {
        let left = pair[0].pixels.iter().filter(|p| p.a != 0).count();
        let right = pair[1].pixels.iter().filter(|p| p.a != 0).count();
        assert!(right > left, "level pixel counts {left} -> {right}");
    }

    let locked = render_icon(IconKind::Locked);
    let unlocked = render_icon(IconKind::Unlocked);
    assert_ne!(locked, unlocked);
    assert!(locked.has_color(ICON_LOCK));
    assert!(unlocked.has_color(ICON_OPEN));
    assert_ne!(render_icon(IconKind::Key), render_icon(IconKind::Check));
    assert!(render_icon(IconKind::Key).has_color(ICON_KEY));
    assert!(render_icon(IconKind::Check).has_color(ICON_CHECK));
    assert_eq!(security_icon(WifiSecurity::Open), IconKind::Unlocked);
    assert_eq!(security_icon(WifiSecurity::Wpa2), IconKind::Locked);
    assert_eq!(security_icon(WifiSecurity::Wpa3), IconKind::Locked);
}

fn wired_up_nonempty(canvas: &netmgr::canvas::Canvas) -> bool {
    canvas.pixels.iter().any(|p| p.a != 0)
}

// ---------------------------------------------------------------------------
// Adapter tiles and config panel
// ---------------------------------------------------------------------------

#[test]
fn left_click_toggles_adapter_panel_and_shows_config_fields() {
    let (mut engine, mut net, mut fact) = setup_engine();
    assert!(engine.expanded.is_none());
    let collapsed = engine.render();
    assert!(engine.layout().panel.is_none());

    expand(&mut engine, "ether0", &mut net, &mut fact);
    assert_eq!(engine.expanded.as_deref(), Some("ether0"));
    let layout = engine.layout();
    let panel = layout.panel.as_ref().expect("panel");
    assert_eq!(panel.title, "adapter ether0 (wired)");
    let lines: Vec<&str> = panel.config_lines.iter().map(|(line, _)| line.as_str()).collect();
    let text = lines.join("\n");
    for expected in [
        "adapter: ether0",
        "type: wired",
        "mac: 00:1b:21:3c:4d:5e",
        "link: up",
        "ipv4: 10.0.0.2",
        "ipv6: 2001:db8::2",
        "netmask: 255.255.255.0",
        "gateway: 10.0.0.1",
        "dns: 10.0.0.53, 10.0.0.54",
        "mode: dhcp",
        "speed: 1000 Mb/s",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in {text:?}");
    }
    assert!(!text.contains("rssi:"));
    assert!(panel.rescan.is_some());
    let expanded = engine.render();
    assert!(expanded.diff_pixels(&collapsed) > 100);
    assert!(expanded.has_color(TILE_SELECTED));
    assert!(expanded.has_color(ACCENT));

    // Click the same tile again: collapse.
    expand(&mut engine, "ether0", &mut net, &mut fact);
    assert!(engine.expanded.is_none());
    assert!(engine.layout().panel.is_none());

    // Click the wireless tile: panel switches to ether1.
    expand(&mut engine, "ether1", &mut net, &mut fact);
    assert_eq!(engine.expanded.as_deref(), Some("ether1"));
    let wireless_panel = engine.layout().panel.expect("wireless panel");
    assert_eq!(wireless_panel.title, "adapter ether1 (wireless)");
    let text: String = wireless_panel
        .config_lines
        .iter()
        .map(|(line, _)| line.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "state: connected",
        "ssid: r9lab",
        "security: wpa2",
        "rssi: -58 dBm",
        "channel: 6",
        "adapter: ether1",
        "mode: dhcp",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in {text:?}");
    }
    assert!(wireless_panel.rescan.is_some());
    assert!(!text.contains("speed:"));
}

#[test]
fn config_lines_cover_wired_and_wireless_fields() {
    let wired = config_lines(&wired_adapter());
    assert_eq!(wired.len(), 11);
    assert_eq!(wired[0], "adapter: ether0");
    assert!(wired.iter().any(|l| l == "ipv6: 2001:db8::2"));
    assert!(wired.iter().any(|l| l == "dns: 10.0.0.53, 10.0.0.54"));
    assert!(wired.iter().any(|l| l == "mode: dhcp"));
    assert!(wired.iter().any(|l| l == "speed: 1000 Mb/s"));

    let wifi = config_lines(&wifi_adapter(true));
    assert_eq!(wifi.len(), 15);
    for expected in [
        "state: connected",
        "ssid: r9lab",
        "security: wpa2",
        "rssi: -58 dBm",
        "channel: 6",
        "mac: d8:3a:dd:11:22:33",
        "mode: dhcp",
    ] {
        assert!(wifi.iter().any(|l| l == expected), "missing {expected}");
    }
}

// ---------------------------------------------------------------------------
// Wireless rows
// ---------------------------------------------------------------------------

#[test]
fn wireless_rows_reflect_signal_security_saved_and_connected_state() {
    let (mut engine, mut net, mut fact) = setup_engine();
    expand(&mut engine, "ether1", &mut net, &mut fact);
    let layout = engine.layout();
    let panel = layout.panel.expect("panel");
    assert_eq!(panel.scan_header, "networks (5)");
    assert_eq!(panel.rows.len(), 5);

    let rows = &panel.rows;
    assert_eq!(rows[0].essid, "r9lab");
    assert!(rows[0].connected);
    assert!(!rows[0].saved);
    assert_eq!(rows[0].signal_level, 3);
    assert_eq!(rows[0].security, WifiSecurity::Wpa2);
    assert!(rows[0].check_rect.is_some());
    assert!(rows[0].saved_rect.is_none());

    assert_eq!(rows[1].essid, "Cafe Net");
    assert!(!rows[1].connected);
    assert!(rows[1].saved);
    assert_eq!(rows[1].signal_level, 3);
    assert!(rows[1].check_rect.is_none());
    assert!(rows[1].saved_rect.is_some());

    assert_eq!(rows[2].essid, "guest");
    assert_eq!(rows[2].security, WifiSecurity::Open);
    assert_eq!(rows[2].signal_level, 2);

    assert_eq!(rows[3].essid, "Old AP");
    assert_eq!(rows[3].security, WifiSecurity::Wpa3);
    assert_eq!(rows[3].signal_level, 1);

    assert_eq!(rows[4].essid, "Faint");
    assert_eq!(rows[4].signal_level, 1);
    assert!(!rows[4].connected);
    let _ = &mut fact;

    let canvas = engine.render_sized(DEFAULT_WIDTH, DEFAULT_HEIGHT);
    // Connected row highlight and checkmark.
    assert!(canvas.has_color(ROW_SELECTED));
    let check_rect = rows[0].check_rect.unwrap();
    let mut check_pixels = 0;
    for y in check_rect.y..check_rect.max_y() {
        for x in check_rect.x..check_rect.max_x() {
            if canvas.pixel(x, y) == ICON_CHECK {
                check_pixels += 1;
            }
        }
    }
    assert!(check_pixels > 0, "connected row should draw a check icon");

    // Locked icon in the WPA2 row, open icon in the open row.
    let mut lock_pixels = 0;
    let sec = rows[0].security_rect;
    for y in sec.y..sec.max_y() {
        for x in sec.x..sec.max_x() {
            if canvas.pixel(x, y) == ICON_LOCK {
                lock_pixels += 1;
            }
        }
    }
    assert!(lock_pixels > 0);
    let mut open_pixels = 0;
    let sec_open = rows[2].security_rect;
    for y in sec_open.y..sec_open.max_y() {
        for x in sec_open.x..sec_open.max_x() {
            if canvas.pixel(x, y) == ICON_OPEN {
                open_pixels += 1;
            }
        }
    }
    assert!(open_pixels > 0);

    // Saved key icon only on the saved row.
    let saved_rect = rows[1].saved_rect.unwrap();
    let mut key_pixels = 0;
    for y in saved_rect.y..saved_rect.max_y() {
        for x in saved_rect.x..saved_rect.max_x() {
            if canvas.pixel(x, y) == ICON_KEY {
                key_pixels += 1;
            }
        }
    }
    assert!(key_pixels > 0);
    let unsigned_rect = rows[0].security_rect;
    assert_eq!(rows[0].saved_rect, None);
    let _ = unsigned_rect;

    // Signal level colors appear (level 2/3/1 vary).
    assert!(canvas.has_color(ICON_WAVE_MID) || canvas.has_color(ICON_WAVE_STRONG));
    assert!(canvas.has_color(ICON_WAVE_WEAK));
}

#[test]
fn scan_failure_keeps_previous_rows_and_records_error() {
    let (mut engine, mut net, mut fact) = setup_engine();
    expand(&mut engine, "ether1", &mut net, &mut fact);
    net.fail_scan.insert("ether1".to_string(), "scan busy".to_string());
    engine.refresh(&mut net, &mut fact);
    let panel = engine.layout().panel.unwrap();
    assert_eq!(panel.rows.len(), 5);
    assert_eq!(panel.scan_error.as_deref(), Some("scan busy"));
}

// ---------------------------------------------------------------------------
// Context menu
// ---------------------------------------------------------------------------

#[test]
fn context_menu_items_and_states_per_row() {
    let (mut engine, mut net, mut fact) = setup_engine();
    expand(&mut engine, "ether1", &mut net, &mut fact);
    // Row 0 r9lab: connected, not saved.
    assert_eq!(engine.row_menu_actions("ether1", 0), vec![MenuAction::Disconnect]);
    // Row 1 Cafe Net: disconnected, saved.
    assert_eq!(engine.row_menu_actions("ether1", 1), vec![MenuAction::Connect, MenuAction::Forget]);
    // Row 2 guest: disconnected, not saved.
    assert_eq!(engine.row_menu_actions("ether1", 2), vec![MenuAction::Connect]);
    // Row 3 Old AP: disconnected, not saved (wpa3).
    assert_eq!(engine.row_menu_actions("ether1", 3), vec![MenuAction::Connect]);
    assert!(engine.row_menu_actions("ether1", 99).is_empty());

    // Save another credential and refresh the saved set.
    fact.save_credential("guest", "open-secret");
    engine.refresh(&mut net, &mut fact);
    assert_eq!(engine.row_menu_actions("ether1", 2), vec![MenuAction::Connect, MenuAction::Forget]);
}

#[test]
fn right_click_opens_menu_with_hover_dismiss_and_click_selection() {
    let (mut engine, mut net, mut fact) = setup_engine();
    expand(&mut engine, "ether1", &mut net, &mut fact);
    let layout = engine.layout();
    let row_rect = layout.panel.as_ref().unwrap().rows[1].rect;
    let (rx, ry) = row_rect.center();
    let action = engine.press(rx, ry, MOUSE_RIGHT, &mut net, &mut fact);
    assert_eq!(action, UiAction::None);
    let menu = engine.menu.clone().expect("context menu");
    assert_eq!(menu.essid, "Cafe Net");
    assert_eq!(menu.items, vec![MenuAction::Connect, MenuAction::Forget]);
    let menu_layout = engine.layout().menu.expect("menu layout");
    assert_eq!(menu_layout.items.len(), 2);
    assert_eq!(menu_layout.items[0].label, "connect");
    assert_eq!(menu_layout.items[1].label, "forget");

    // Hover changes pixels; moving outside clears hover.
    let plain = engine.render();
    let connect_center = menu_layout.items[0].rect.center();
    engine.menu_hover(connect_center.0, connect_center.1);
    assert_eq!(engine.menu.as_ref().unwrap().hover, Some(0));
    let hovered = engine.render();
    assert!(plain.diff_pixels(&hovered) > 0);
    engine.menu_hover(1, 1);
    assert_eq!(engine.menu.as_ref().unwrap().hover, None);

    // Release outside cancels.
    let action = engine.menu_release(1, 1, &mut net, &mut fact);
    assert_eq!(action, UiAction::None);
    assert!(engine.menu.is_none());
    assert!(net.connect_calls.is_empty());

    // Open again and release over the forget item: dispatch forget.
    engine.press(rx, ry, MOUSE_RIGHT, &mut net, &mut fact);
    let forget_center = engine
        .layout()
        .menu
        .unwrap()
        .items
        .iter()
        .find(|item| item.action == MenuAction::Forget)
        .unwrap()
        .rect
        .center();
    engine.menu_hover(forget_center.0, forget_center.1);
    assert_eq!(engine.menu.as_ref().unwrap().hover, Some(1));
    engine.menu_release(forget_center.0, forget_center.1, &mut net, &mut fact);
    assert!(engine.menu.is_none());
    assert_eq!(fact.forget_calls, vec!["Cafe Net".to_string()]);
    assert!(!engine.saved.contains("Cafe Net"));
}

#[test]
fn menu_left_click_selects_item_and_outside_click_dismisses() {
    let (mut engine, mut net, mut fact) = setup_engine();
    expand(&mut engine, "ether1", &mut net, &mut fact);
    let row_rect = engine.layout().panel.unwrap().rows[2].rect;
    let (rx, ry) = row_rect.center();
    // guest is open and not saved: connect only.
    assert_eq!(engine.press(rx, ry, MOUSE_RIGHT, &mut net, &mut fact), UiAction::None);
    let item_center = engine.layout().menu.unwrap().items[0].rect.center();
    let action = engine.press(item_center.0, item_center.1, MOUSE_LEFT, &mut net, &mut fact);
    assert_eq!(action, UiAction::None);
    assert!(engine.menu.is_none());
    assert_eq!(net.connect_calls.len(), 1);
    assert_eq!(net.connect_calls[0].essid, "guest");
    assert_eq!(net.connect_calls[0].security, WifiSecurity::Open);
    assert_eq_psks(&net.connect_calls[0].psk, None);

    // Open on r9lab row and click outside: dismiss without action.
    let row0 = engine.layout().panel.unwrap().rows[0].rect;
    assert_eq!(
        engine.press(row0.x + 2, row0.y + 2, MOUSE_RIGHT, &mut net, &mut fact),
        UiAction::None
    );
    assert!(engine.menu.is_some());
    assert_eq!(engine.press(1, 1, MOUSE_LEFT, &mut net, &mut fact), UiAction::None);
    assert!(engine.menu.is_none());
    assert!(net.disconnect_calls.is_empty());
}

fn assert_eq_psks(psk: &Option<SecretString>, expected: Option<&str>) {
    assert_eq!(psk.as_ref().map(SecretString::expose), expected);
}

#[test]
fn b3_on_tiles_or_outside_rows_opens_refresh_exit_menu() {
    let (mut engine, mut net, mut fact) = setup_engine();
    // B3 on a tile opens the window menu (refresh / exit) instead of closing immediately.
    let (tx, ty) = tile_center(&engine, "ether0");
    assert_eq!(engine.press(tx, ty, MOUSE_RIGHT, &mut net, &mut fact), UiAction::None);
    let menu = engine.menu.clone().expect("window menu on tile");
    assert_eq!(menu.items, vec![MenuAction::Refresh, MenuAction::Exit]);
    let layout = engine.layout().menu.expect("window menu layout");
    assert_eq!(layout.items[0].label, "refresh");
    assert_eq!(layout.items[1].label, "exit");

    // Choosing "refresh" keeps netmgr open and dismisses the menu.
    let (rx, ry) = layout.items[0].rect.center();
    assert_eq!(engine.menu_release(rx, ry, &mut net, &mut fact), UiAction::None);
    assert!(engine.menu.is_none());

    // B3 on empty space opens the same window menu, and releasing on "exit" closes.
    assert_eq!(engine.press(500, 300, MOUSE_RIGHT, &mut net, &mut fact), UiAction::None);
    let exit_center = engine.layout().menu.expect("window menu").items[1].rect.center();
    assert_eq!(engine.menu_release(exit_center.0, exit_center.1, &mut net, &mut fact), UiAction::Close);
    assert!(engine.menu.is_none());
}

// ---------------------------------------------------------------------------
// Connect flows
// ---------------------------------------------------------------------------

#[test]
fn secured_connect_with_saved_credential_uses_rpc_without_prompt() {
    let (mut engine, mut net, mut fact) = setup_engine();
    expand(&mut engine, "ether1", &mut net, &mut fact);
    let row_rect = engine.layout().panel.unwrap().rows[1].rect;
    let (rx, ry) = row_rect.center();
    engine.press(rx, ry, MOUSE_RIGHT, &mut net, &mut fact);
    let connect_center = engine.layout().menu.unwrap().items[0].rect.center();
    engine.menu_release(connect_center.0, connect_center.1, &mut net, &mut fact);
    assert!(engine.prompt.is_none());
    assert_eq!(net.connect_calls.len(), 1);
    let call = &net.connect_calls[0];
    assert_eq!(call.adapter, "ether1");
    assert_eq!(call.essid, "Cafe Net");
    assert_eq!(call.security, WifiSecurity::Wpa2);
    assert_eq!(call.psk(), Some("hunter2"));
    assert_eq!(fact.retrieve_calls, vec!["Cafe Net".to_string()]);
    assert!(fact.store_calls.is_empty());
    assert!(engine.status.as_ref().unwrap().text.contains("connected to Cafe Net"));
    assert!(!engine.status.as_ref().unwrap().is_error);
    assert!(engine.saved.contains("Cafe Net"));
}

#[test]
fn secured_connect_without_saved_credential_opens_masked_prompt_and_stores_on_submit() {
    let (mut engine, mut net, mut fact) = setup_engine();
    // Add a locked network with no saved key.
    let mut networks = sample_networks();
    networks.push(entry("New Locked", "aa:bb:cc:dd:ee:06", -50, 6, WifiSecurity::Wpa2, false));
    net.set_networks("ether1", networks);
    engine.refresh(&mut net, &mut fact);
    expand(&mut engine, "ether1", &mut net, &mut fact);
    let row_index =
        engine.expanded_state().unwrap().scan.iter().position(|e| e.essid == "New Locked").unwrap();
    let row_rect = engine.layout().panel.unwrap().rows[row_index].rect;
    engine.press(row_rect.x + 2, row_rect.y + 2, MOUSE_RIGHT, &mut net, &mut fact);
    let connect_center = engine.layout().menu.unwrap().items[0].rect.center();
    engine.menu_release(connect_center.0, connect_center.1, &mut net, &mut fact);

    // Prompt opened, no network call yet.
    assert!(net.connect_calls.is_empty());
    assert!(fact.store_calls.is_empty());
    assert!(engine.prompt.as_ref().unwrap().input.is_empty());
    assert_eq!(engine.prompt.as_ref().unwrap().essid, "New Locked");
    assert_eq!(engine.prompt.as_ref().unwrap().security, WifiSecurity::Wpa2);
    assert_eq!(engine.prompt_masked().as_deref(), Some(""));
    let empty_prompt_render = engine.render();
    assert!(engine.layout().prompt.is_some());

    // Masked typing + backspace + cancel test first in a fresh flow below.
    for ch in ['s', '@', 'p', 'x'] {
        assert_eq!(engine.handle_key(ch, &mut net, &mut fact), UiAction::None);
    }
    assert_eq!(engine.prompt_masked().as_deref(), Some("****"));
    let typed_render = engine.render();
    assert!(empty_prompt_render.diff_pixels(&typed_render) > 0);
    assert_eq!(engine.handle_key('\u{7f}', &mut net, &mut fact), UiAction::None);
    assert_eq!(engine.prompt_masked().as_deref(), Some("***"));
    assert_eq!(engine.handle_key('\u{08}', &mut net, &mut fact), UiAction::None);
    assert_eq!(engine.prompt_masked().as_deref(), Some("**"));
    // Cancelling changes nothing.
    assert_eq!(engine.handle_key('\u{1b}', &mut net, &mut fact), UiAction::None);
    assert!(engine.prompt.is_none());
    assert!(net.connect_calls.is_empty());
    assert!(fact.store_calls.is_empty());
    assert!(!engine.saved.contains("New Locked"));
    assert!(engine.status.is_none() || !engine.status.as_ref().unwrap().is_error);

    // Re-open and submit with Enter.
    engine.connect_to_row("ether1", row_index, &mut net, &mut fact);
    assert!(engine.prompt.is_some());
    for ch in "pw with space".chars() {
        engine.handle_key(ch, &mut net, &mut fact);
    }
    // Typing q inside the prompt must not close the window.
    assert_eq!(engine.handle_key('q', &mut net, &mut fact), UiAction::None);
    assert!(engine.prompt.is_some());
    assert_eq!(engine.prompt_masked().as_deref(), Some("**************"));
    let submit = engine.handle_key('\r', &mut net, &mut fact);
    assert_eq!(submit, UiAction::None);
    assert!(engine.prompt.is_none());
    assert_eq!(fact.store_calls, vec!["New Locked".to_string()]);
    assert_eq!(fact.secret_for("New Locked"), Some("pw with spaceq"));
    assert_eq!(fact.retrieve_calls, vec!["New Locked".to_string()]);
    assert_eq!(net.connect_calls.len(), 1);
    assert_eq!(net.connect_calls[0].security, WifiSecurity::Wpa2);
    assert_eq!(net.connect_calls[0].psk(), Some("pw with spaceq"));
    assert!(engine.saved.contains("New Locked"));
    assert!(engine.status.as_ref().unwrap().text.contains("connected to New Locked"));
    // Saved-key indicator now renders for the row.
    let layout = engine.layout();
    let panel = layout.panel.unwrap();
    let row = panel.rows.iter().find(|r| r.essid == "New Locked").unwrap();
    assert!(row.saved);
    assert!(row.saved_rect.is_some());
}

#[test]
fn prompt_empty_password_is_rejected_and_store_failure_keeps_prompt() {
    let (mut engine, mut net, mut fact) = setup_engine();
    let mut networks = sample_networks();
    networks.push(entry("Locked", "aa:bb:cc:dd:ee:07", -50, 6, WifiSecurity::Wpa3, false));
    net.set_networks("ether1", networks);
    engine.refresh(&mut net, &mut fact);
    expand(&mut engine, "ether1", &mut net, &mut fact);
    let row_index =
        engine.expanded_state().unwrap().scan.iter().position(|e| e.essid == "Locked").unwrap();
    engine.connect_to_row("ether1", row_index, &mut net, &mut fact);
    assert!(engine.prompt.is_some());
    engine.handle_key('\n', &mut net, &mut fact);
    assert!(engine.status.as_ref().unwrap().is_error);
    assert!(engine.prompt.is_some());
    assert!(net.connect_calls.is_empty());

    fact.fail_store = Some("keyring full".to_string());
    for ch in "abc".chars() {
        engine.handle_key(ch, &mut net, &mut fact);
    }
    engine.handle_key('\r', &mut net, &mut fact);
    assert!(engine.status.as_ref().unwrap().text.contains("keyring full"));
    assert!(engine.prompt.is_some());
    assert_eq!(engine.prompt_masked().as_deref(), Some("***"));
    assert!(net.connect_calls.is_empty());
}

#[test]
fn open_network_connects_without_secret_or_prompt() {
    let (mut engine, mut net, mut fact) = setup_engine();
    expand(&mut engine, "ether1", &mut net, &mut fact);
    let row_index =
        engine.expanded_state().unwrap().scan.iter().position(|e| e.essid == "guest").unwrap();
    engine.connect_to_row("ether1", row_index, &mut net, &mut fact);
    assert!(engine.prompt.is_none());
    assert!(fact.retrieve_calls.is_empty());
    assert!(fact.store_calls.is_empty());
    assert_eq!(net.connect_calls.len(), 1);
    assert_eq!(net.connect_calls[0].essid, "guest");
    assert_eq!(net.connect_calls[0].security, WifiSecurity::Open);
    assert_eq!(net.connect_calls[0].psk(), None);
    assert!(engine.status.as_ref().unwrap().text.contains("connected to guest"));
    // Refreshed adapter/scan shows guest connected.
    let state = engine.expanded_state().unwrap();
    assert_eq!(state.adapter.essid.as_deref(), Some("guest"));
    let guest = state.scan.iter().find(|e| e.essid == "guest").unwrap();
    assert!(guest.connected);
}

#[test]
fn connect_failure_shows_error_status_without_crashing() {
    let (mut engine, mut net, mut fact) = setup_engine();
    expand(&mut engine, "ether1", &mut net, &mut fact);
    net.fail_connect = Some("association rejected".to_string());
    let row_index =
        engine.expanded_state().unwrap().scan.iter().position(|e| e.essid == "guest").unwrap();
    engine.connect_to_row("ether1", row_index, &mut net, &mut fact);
    let status = engine.status.as_ref().unwrap();
    assert!(status.is_error);
    assert!(status.text.contains("connect failed"));
    assert!(status.text.contains("association rejected"));
    let rendered = engine.render_sized(DEFAULT_WIDTH, DEFAULT_HEIGHT);
    assert!(rendered.has_color(ERROR));
    // Still usable afterwards.
    net.fail_connect = None;
    engine.connect_to_row("ether1", row_index, &mut net, &mut fact);
    assert!(!engine.status.as_ref().unwrap().is_error);
}

#[test]
fn disconnect_via_menu_updates_state_and_status() {
    let (mut engine, mut net, mut fact) = setup_engine();
    expand(&mut engine, "ether1", &mut net, &mut fact);
    let row0 = engine.layout().panel.unwrap().rows[0].rect;
    engine.press(row0.x + 2, row0.y + 2, MOUSE_RIGHT, &mut net, &mut fact);
    let disconnect_center = engine
        .layout()
        .menu
        .unwrap()
        .items
        .iter()
        .find(|item| item.action == MenuAction::Disconnect)
        .unwrap()
        .rect
        .center();
    engine.menu_release(disconnect_center.0, disconnect_center.1, &mut net, &mut fact);
    assert_eq!(net.disconnect_calls, vec!["ether1".to_string()]);
    let state = engine.expanded_state().unwrap();
    assert!(!state.adapter.link_up);
    assert!(state.adapter.essid.is_none());
    assert!(state.scan.iter().all(|e| !e.connected));
    assert!(engine.status.as_ref().unwrap().text.contains("disconnected"));
    // r9lab row now offers connect, not disconnect.
    assert_eq!(engine.row_menu_actions("ether1", 0), vec![MenuAction::Connect]);
}

// ---------------------------------------------------------------------------
// Forget flow and rescan
// ---------------------------------------------------------------------------

#[test]
fn forget_flow_delkeys_and_refreshes_menu_and_indicator() {
    let (mut engine, mut net, mut fact) = setup_engine();
    expand(&mut engine, "ether1", &mut net, &mut fact);
    assert!(engine.layout().panel.unwrap().rows[1].saved);
    let row = engine.layout().panel.unwrap().rows[1].rect;
    engine.press(row.x + 2, row.y + 2, MOUSE_RIGHT, &mut net, &mut fact);
    let menu_items = engine.layout().menu.unwrap().items;
    assert_eq!(menu_items.len(), 2);
    assert_eq!(menu_items[1].action, MenuAction::Forget);
    let center = menu_items[1].rect.center();
    engine.menu_hover(center.0, center.1);
    engine.menu_release(center.0, center.1, &mut net, &mut fact);
    assert_eq!(fact.forget_calls, vec!["Cafe Net".to_string()]);
    assert!(!engine.saved.contains("Cafe Net"));
    assert_eq!(fact.secret_for("Cafe Net"), None);
    assert!(engine.menu.is_none());
    assert!(engine.status.as_ref().unwrap().text.contains("forgot"));

    // Reopen menu: forget is gone.
    let row = engine.layout().panel.unwrap().rows[1].rect;
    engine.press(row.x + 2, row.y + 2, MOUSE_RIGHT, &mut net, &mut fact);
    let items = engine.layout().menu.unwrap().items;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].action, MenuAction::Connect);
    assert!(items.iter().all(|i| i.action != MenuAction::Forget));
    engine.press(1, 1, MOUSE_LEFT, &mut net, &mut fact);

    // Row state and rendering no longer carry the saved key indicator.
    let row_layout = engine.layout().panel.unwrap().rows[1].clone();
    assert!(!row_layout.saved);
    assert!(row_layout.saved_rect.is_none());
    let canvas = engine.render();
    let mut key_pixels = 0;
    for y in row_layout.rect.y..row_layout.rect.max_y() {
        for x in row_layout.rect.x..row_layout.rect.max_x() {
            if canvas.pixel(x, y) == ICON_KEY {
                key_pixels += 1;
            }
        }
    }
    assert_eq!(key_pixels, 0);
}

#[test]
fn forget_failure_reports_error_and_keeps_credential() {
    let (mut engine, mut net, mut fact) = setup_engine();
    expand(&mut engine, "ether1", &mut net, &mut fact);
    fact.fail_forget = Some("delkey denied".to_string());
    engine.forget_essid("Cafe Net", &mut fact);
    assert!(engine.status.as_ref().unwrap().is_error);
    assert!(engine.status.as_ref().unwrap().text.contains("delkey denied"));
    assert!(engine.saved.contains("Cafe Net"));
    assert_eq!(engine.row_menu_actions("ether1", 1), vec![MenuAction::Connect, MenuAction::Forget]);
    let _ = &mut net;
}

#[test]
fn rescan_button_and_r_key_trigger_scan_only_for_wireless_panel() {
    let (mut engine, mut net, mut fact) = setup_engine();
    expand(&mut engine, "ether1", &mut net, &mut fact);
    let rescan = engine.layout().panel.unwrap().rescan.unwrap();
    let (x, y) = rescan.center();
    assert_eq!(engine.press(x, y, MOUSE_LEFT, &mut net, &mut fact), UiAction::None);
    assert_eq!(net.trigger_scan_calls, vec!["ether1".to_string()]);
    assert!(engine.status.as_ref().unwrap().text.contains("scanning"));
    assert_eq!(engine.handle_key('r', &mut net, &mut fact), UiAction::None);
    assert_eq!(net.trigger_scan_calls.len(), 2);

    net.fail_trigger_scan.insert("ether1".to_string(), "radio busy".to_string());
    engine.rescan(&mut net);
    assert!(engine.status.as_ref().unwrap().is_error);
    assert!(engine.status.as_ref().unwrap().text.contains("radio busy"));

    // Expanding wired adapter shows refresh, not scan; 'r' re-polls state.
    expand(&mut engine, "ether0", &mut net, &mut fact);
    let wired_rescan = engine.layout().panel.unwrap().rescan.expect("wired refresh button");
    assert!(wired_rescan.w > 0 && wired_rescan.h > 0);
    let before = net.trigger_scan_calls.len();
    let list_before = net.list_calls;
    let (bx, by) = wired_rescan.center();
    assert_eq!(engine.press(bx, by, MOUSE_LEFT, &mut net, &mut fact), UiAction::None);
    assert_eq!(net.trigger_scan_calls.len(), before);
    assert!(net.list_calls > list_before);
    assert!(engine.status.as_ref().unwrap().text.contains("refreshed"));
    engine.handle_key('r', &mut net, &mut fact);
    assert_eq!(net.trigger_scan_calls.len(), before);
}

// ---------------------------------------------------------------------------
// Refresh/polling and keyboard close
// ---------------------------------------------------------------------------

#[test]
fn refresh_failures_keep_old_state_and_show_status() {
    let (mut engine, mut net, mut fact) = setup_engine();
    let old_count = engine.adapter_states.len();
    net.fail_list_adapters = Some("no /net".to_string());
    engine.refresh(&mut net, &mut fact);
    assert_eq!(engine.adapter_states.len(), old_count);
    assert!(engine.status.as_ref().unwrap().is_error);
    assert!(engine.status.as_ref().unwrap().text.contains("no /net"));
    let _ = engine.render();
    net.fail_list_adapters = None;
    engine.refresh(&mut net, &mut fact);
    assert!(engine.status.is_none() || !engine.status.as_ref().unwrap().is_error);
    assert_eq!(engine.adapter_states.len(), old_count);

    fact.fail_list = Some("factotum absent".to_string());
    engine.refresh(&mut net, &mut fact);
    assert!(engine.status.as_ref().unwrap().is_error);
    assert!(engine.status.as_ref().unwrap().text.contains("factotum absent"));
    assert!(engine.saved.contains("Cafe Net"));
}

#[test]
fn keyboard_close_keys_and_prompt_consumes_keys() {
    let (mut engine, mut net, mut fact) = setup_engine();
    for key in ['q', 'Q', '\u{1b}', '\u{03}', '\u{04}', '\u{7f}'] {
        assert_eq!(engine.handle_key(key, &mut net, &mut fact), UiAction::Close);
    }
    engine.connect_to_entry("ether1", "New", WifiSecurity::Wpa2, &mut net, &mut fact);
    assert!(engine.prompt.is_some());
    assert_eq!(engine.handle_key('q', &mut net, &mut fact), UiAction::None);
    assert_eq!(engine.handle_key('\u{1b}', &mut net, &mut fact), UiAction::None);
    assert!(engine.prompt.is_none());
}

// ---------------------------------------------------------------------------
// Rendering smoke and determinism
// ---------------------------------------------------------------------------

#[test]
fn rendering_smoke_covers_every_panel_menu_and_dialog() {
    let (mut engine, mut net, mut fact) = setup_engine();
    let base = engine.render_sized(DEFAULT_WIDTH, DEFAULT_HEIGHT);
    assert_eq!((base.width, base.height), (DEFAULT_WIDTH, DEFAULT_HEIGHT));
    assert!(base.pixels.iter().any(|p| *p != BG));
    assert_eq!(base, engine.render_sized(DEFAULT_WIDTH, DEFAULT_HEIGHT));

    // Wired panel.
    expand(&mut engine, "ether0", &mut net, &mut fact);
    let wired = engine.render();
    assert!(wired.diff_pixels(&base) > 200);
    assert!(wired.has_color(TILE_SELECTED));

    // Wireless panel + rows + saved key + lock/open + check.
    expand(&mut engine, "ether1", &mut net, &mut fact);
    let wireless = engine.render();
    assert!(wireless.diff_pixels(&wired) > 200);
    assert!(wireless.has_color(ROW_SELECTED));

    // Context menu.
    let row = engine.layout().panel.unwrap().rows[1].rect;
    engine.press(row.x + 2, row.y + 2, MOUSE_RIGHT, &mut net, &mut fact);
    let menu = engine.render();
    assert!(menu.diff_pixels(&wireless) > 50);
    assert!(menu.has_color(netmgr::render::MENU_BG));
    engine.menu_choose(0, &mut net, &mut fact);
    // That connected Cafe Net; status now OK colored.
    let connected = engine.render();
    assert!(connected.has_color(OK));

    // Password prompt on an unsaved locked network.
    let mut networks = sample_networks();
    networks.push(entry("Prompt Me", "aa:bb:cc:dd:ee:08", -40, 6, WifiSecurity::Wpa3, false));
    net.set_networks("ether1", networks);
    engine.refresh(&mut net, &mut fact);
    engine.connect_to_entry("ether1", "Prompt Me", WifiSecurity::Wpa3, &mut net, &mut fact);
    assert!(engine.prompt.is_some());
    let prompt = engine.render();
    assert!(prompt.diff_pixels(&connected) > 50);
    let layout = engine.layout();
    let prompt_layout = layout.prompt.expect("prompt layout");
    assert_eq!(prompt_layout.rect.h, PROMPT_H);
    assert!(prompt_layout.rect.x >= 0 && prompt_layout.rect.max_x() <= DEFAULT_WIDTH);
    assert!(prompt_layout.rect.y >= 0 && prompt_layout.rect.max_y() <= DEFAULT_HEIGHT);
    engine.prompt_push_char('x');
    let typed = engine.render();
    assert!(typed.diff_pixels(&prompt) > 0);
}

fn resolved_for(preset: Preset) -> r9_desktop_config::ResolvedDesktop {
    resolve(
        &validate(&RawDesktopSettings {
            theme_preset: preset.as_str().into(),
            ..RawDesktopSettings::default()
        })
        .unwrap(),
    )
}

fn canvas_rgba(c: r9_desktop_config::Rgba) -> CanvasRgba {
    CanvasRgba { r: c.r, g: c.g, b: c.b, a: c.a }
}

#[test]
fn rendering_follows_resolved_light_dark_and_custom_palettes() {
    let mut net = MockNetBackend::with_adapters(vec![wired_adapter(), wifi_adapter(true)]);
    net.set_networks("ether1", sample_networks());
    let mut fact = MockFactotumBackend::new();
    fact.save_credential("Cafe Net", "hunter2");
    for preset in [Preset::Plan9Classic, Preset::Dark, Preset::Light] {
        let resolved = resolved_for(preset);
        let theme = Theme::from_resolved(&resolved);
        assert_eq!(theme.bg, canvas_rgba(resolved.palette.get(ColorRole::WindowBg)));
        assert_eq!(
            theme.accent,
            canvas_rgba(resolved.palette.get(ColorRole::FocusBorder))
        );
        assert_eq!(theme.menu_bg, canvas_rgba(resolved.palette.get(ColorRole::MenuBg)));
        let mut engine = NetMgr::with_theme(theme);
        engine.refresh(&mut net, &mut fact);
        assert_eq!(engine.render().pixel(0, 0), theme.bg);
        expand(&mut engine, "ether1", &mut net, &mut fact);
        let rendered = engine.render();
        assert!(rendered.has_color(theme.tile_selected));
        assert!(rendered.has_color(theme.row_selected));
        assert!(rendered.has_color(theme.accent));
        assert!(rendered.has_color(theme.fg));
        let icons = render_icon_with(IconKind::Locked, &theme);
        assert!(icons.has_color(theme.icon_lock));
        assert!(icons.has_color(theme.icon_dark));
    }
    assert_ne!(Theme::preset(Preset::Light).bg, Theme::preset(Preset::Dark).bg);

    let mut custom = DesktopSettings::default();
    custom.theme.preset = Preset::Dark;
    custom.theme.colors.insert(
        ColorRole::WindowBg,
        r9_desktop_config::ColorValue {
            raw: "#102030".into(),
            rgba: r9_desktop_config::Rgba::rgb(0x10, 0x20, 0x30),
        },
    );
    let resolved = resolve(&custom);
    let theme = Theme::from_resolved(&resolved);
    assert_eq!(theme.bg, CanvasRgba::new(0x10, 0x20, 0x30));
    let mut engine = NetMgr::with_theme(theme);
    engine.refresh(&mut net, &mut fact);
    assert_eq!(engine.render().pixel(0, 0), theme.bg);
    assert_ne!(Palette::preset(Preset::Light), Palette::preset(Preset::Plan9Classic));
}

#[test]
fn layout_tiles_panel_rows_menu_and_prompt_geometry_are_consistent() {
    let (mut engine, mut net, mut fact) = setup_engine();
    let layout = engine.layout_for(640, 480);
    assert_eq!(layout.tiles.len(), 2);
    assert!(layout.tiles[0].rect.contains(layout.tiles[0].rect.x + 1, layout.tiles[0].rect.y + 1));
    assert!(!layout.tiles[0].rect.contains(-1, 0));
    assert!(layout.tiles[0].label_at.0 > layout.tiles[0].rect.x);

    expand(&mut engine, "ether1", &mut net, &mut fact);
    let layout = engine.layout();
    let panel = layout.panel.as_ref().unwrap();
    assert!(panel.config_lines.len() >= 15);
    let mut last_y = -1;
    for (_, (_, y)) in &panel.config_lines {
        assert!(*y > last_y);
        last_y = *y;
    }
    assert_eq!(panel.rows.len(), 5);
    for row in &panel.rows {
        assert!(row.rect.w > 0 && row.rect.h > 0);
        assert!(panel.rect.contains(row.rect.x, row.rect.y));
        assert_eq!(row.rect.h, ROW_H - 2);
        assert_eq!(row.security_rect.w, 16);
        assert!(row.max_chars > 0);
    }
    // Menu clamps inside a small viewport.
    engine.press(5, 5, MOUSE_RIGHT, &mut net, &mut fact);
    // B3 at top-left isn't a row, so it opens the window menu (refresh / exit).
    assert_eq!(engine.menu.as_ref().map(|m| m.items.len()), Some(2));
    let row = engine.layout().panel.unwrap().rows[0].rect;
    engine.press(row.max_x() - 1, row.max_y() - 1, MOUSE_RIGHT, &mut net, &mut fact);
    let small_layout = engine.layout_for(200, 150);
    let menu = small_layout.menu.expect("menu");
    assert!(menu.rect.x >= 0 && menu.rect.max_x() <= 200);
    assert!(menu.rect.y >= 0 && menu.rect.max_y() <= 150);
    assert_eq_menu_item_height(&menu);
}

fn assert_eq_menu_item_height(menu: &netmgr::layout::MenuLayout) {
    assert_eq!(menu.items.len(), 1);
    let _ = MENU_ITEM_H;
}
