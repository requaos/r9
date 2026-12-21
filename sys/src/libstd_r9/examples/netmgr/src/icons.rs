//! Pixel-art icon set rasterized into 16x16 [`Canvas`]es: wired/wireless
//! adapter states, four Wi-Fi signal-strength buckets, lock/open security,
//! saved-key and connected-check badges.

use crate::canvas::{Canvas, Rgba};
use crate::model::Adapter;
use crate::wire::WifiSecurity;

pub const ICON_SIZE: i32 = 16;

pub const ICON_OFF: Rgba = Rgba::new(122, 132, 150);
pub const ICON_DOWN: Rgba = Rgba::new(226, 74, 74);
pub const ICON_UP: Rgba = Rgba::new(78, 208, 122);
pub const ICON_WAVE_WEAK: Rgba = Rgba::new(230, 178, 72);
pub const ICON_WAVE_MID: Rgba = Rgba::new(102, 190, 246);
pub const ICON_WAVE_STRONG: Rgba = Rgba::new(78, 208, 122);
pub const ICON_LOCK: Rgba = Rgba::new(250, 200, 76);
pub const ICON_OPEN: Rgba = Rgba::new(152, 218, 228);
pub const ICON_KEY: Rgba = Rgba::new(255, 206, 82);
pub const ICON_CHECK: Rgba = Rgba::new(84, 228, 140);
pub const ICON_DARK: Rgba = Rgba::new(18, 22, 30);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum IconKind {
    WiredDisconnected,
    WiredConnected,
    WirelessDisconnected,
    /// Connected wireless, levels 1..=4 (4 strongest).
    WifiSignal(u8),
    Locked,
    Unlocked,
    Key,
    Check,
}

/// Map an RSSI in dBm to a level 1..=4.
pub fn signal_level(rssi: i32) -> u8 {
    if rssi >= -55 {
        4
    } else if rssi >= -67 {
        3
    } else if rssi >= -78 {
        2
    } else {
        1
    }
}

pub fn adapter_icon(adapter: &Adapter) -> IconKind {
    if adapter_media_wireless(adapter) {
        if !adapter.link_up {
            return IconKind::WirelessDisconnected;
        }
        let level = adapter.rssi.map(signal_level).unwrap_or(1);
        IconKind::WifiSignal(level.clamp(1, 4))
    } else if adapter.link_up {
        IconKind::WiredConnected
    } else {
        IconKind::WiredDisconnected
    }
}

fn adapter_media_wireless(adapter: &Adapter) -> bool {
    adapter.is_wireless()
}

pub fn security_icon(security: WifiSecurity) -> IconKind {
    if security.is_secured() { IconKind::Locked } else { IconKind::Unlocked }
}

pub fn render_icon(kind: IconKind) -> Canvas {
    match kind {
        IconKind::WiredDisconnected => wired_icon(false),
        IconKind::WiredConnected => wired_icon(true),
        IconKind::WirelessDisconnected => wireless_disconnected(),
        IconKind::WifiSignal(level) => wireless_connected(level.clamp(1, 4)),
        IconKind::Locked => lock_icon(true),
        IconKind::Unlocked => lock_icon(false),
        IconKind::Key => key_icon(),
        IconKind::Check => check_icon(),
    }
}

fn wired_icon(connected: bool) -> Canvas {
    let mut c = Canvas::new(ICON_SIZE, ICON_SIZE);
    let body = if connected { ICON_UP } else { ICON_OFF };
    // Ethernet jack body with pins on top and cable stem below.
    c.frame_rect(3, 5, 10, 6, 1, body);
    c.fill_rect(5, 3, 1, 2, body);
    c.fill_rect(10, 3, 1, 2, body);
    c.fill_rect(7, 11, 2, 4, body);
    if connected {
        // Bright link check inside the port.
        c.line(5, 7, 6, 8, ICON_CHECK);
        c.line(6, 8, 9, 6, ICON_CHECK);
        c.set(6, 8, ICON_CHECK);
        c.set(7, 8, ICON_CHECK);
    } else {
        // Red cross: disconnected.
        c.line(2, 2, 13, 13, ICON_DOWN);
        c.line(13, 2, 2, 13, ICON_DOWN);
    }
    c
}

fn wireless_disconnected() -> Canvas {
    let mut c = Canvas::new(ICON_SIZE, ICON_SIZE);
    // Antenna mast and base only, with a slash: distinct no-waves icon.
    c.fill_rect(7, 8, 2, 5, ICON_OFF);
    c.fill_rect(6, 13, 4, 1, ICON_OFF);
    c.fill_rect(7, 4, 2, 2, ICON_OFF);
    c.line(2, 2, 13, 13, ICON_DOWN);
    c.line(13, 2, 2, 13, ICON_DOWN);
    c
}

fn wireless_connected(level: u8) -> Canvas {
    let mut c = Canvas::new(ICON_SIZE, ICON_SIZE);
    c.fill_rect(7, 10, 2, 3, ICON_WAVE_MID);
    c.fill_rect(6, 13, 4, 1, ICON_WAVE_MID);
    // Radiating arcs centered near the antenna base; level N draws N arcs.
    let cx = 8;
    let cy = 12;
    for arc in 1..=level {
        let radius = 2 + i32::from(arc) * 2;
        let color = if level >= 3 {
            if arc == level { ICON_WAVE_STRONG } else { ICON_WAVE_MID }
        } else if level == 2 {
            if arc == 2 { ICON_WAVE_MID } else { ICON_WAVE_WEAK }
        } else {
            ICON_WAVE_WEAK
        };
        let r2 = radius * radius;
        let band: i32 = radius;
        for y in 0..=cy {
            for x in 0..ICON_SIZE {
                let dx = x - cx;
                let dy = y - cy;
                let d2 = dx * dx + dy * dy;
                if d2 <= r2 + band && d2 >= r2 - band && dy <= -1 {
                    c.set(x, y, color);
                }
            }
        }
    }
    c
}

fn lock_icon(locked: bool) -> Canvas {
    let mut c = Canvas::new(ICON_SIZE, ICON_SIZE);
    let color = if locked { ICON_LOCK } else { ICON_OPEN };
    // Body.
    c.fill_rect(3, 7, 10, 7, color);
    // Keyhole.
    c.fill_rect(7, 9, 2, 2, ICON_DARK);
    c.fill_rect(7, 11, 2, 1, ICON_DARK);
    // Shackle.
    if locked {
        c.fill_rect(5, 3, 6, 1, color);
        c.fill_rect(4, 4, 1, 4, color);
        c.fill_rect(11, 4, 1, 4, color);
        c.set(5, 3, color);
        c.set(10, 3, color);
    } else {
        // Open shackle: left leg only, top swung right.
        c.fill_rect(4, 4, 1, 4, color);
        c.fill_rect(5, 3, 4, 1, color);
        c.fill_rect(9, 2, 1, 1, color);
    }
    c
}

fn key_icon() -> Canvas {
    let mut c = Canvas::new(ICON_SIZE, ICON_SIZE);
    c.circle(4, 5, 3, 1, ICON_KEY);
    c.fill_rect(4, 5, 1, 1, ICON_KEY);
    c.line(6, 7, 13, 14, ICON_KEY);
    c.line(7, 7, 13, 13, ICON_KEY);
    c.fill_rect(10, 12, 2, 1, ICON_KEY);
    c.fill_rect(8, 11, 1, 2, ICON_KEY);
    c.fill_rect(12, 10, 1, 2, ICON_KEY);
    c
}

fn check_icon() -> Canvas {
    let mut c = Canvas::new(ICON_SIZE, ICON_SIZE);
    c.thick_line(2, 8, 6, 12, 2, ICON_CHECK);
    c.thick_line(6, 12, 13, 3, 2, ICON_CHECK);
    c
}
