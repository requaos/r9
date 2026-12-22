//! Pixel-art icon set rasterized into 16x16 [`Canvas`]es: wired/wireless
//! adapter states, four Wi-Fi signal-strength buckets, lock/open security,
//! saved-key and connected-check badges.

use crate::canvas::{Canvas, Rgba};
use crate::model::Adapter;
use crate::theme::Theme;
use crate::wire::WifiSecurity;

pub const ICON_SIZE: i32 = 16;

pub const ICON_OFF: Rgba = Rgba::new(100, 116, 139);
pub const ICON_DOWN: Rgba = Rgba::new(220, 48, 48);
pub const ICON_UP: Rgba = Rgba::new(68, 136, 68);
pub const ICON_WAVE_WEAK: Rgba = Rgba::new(144, 92, 58);
pub const ICON_WAVE_MID: Rgba = Rgba::new(85, 170, 170);
pub const ICON_WAVE_STRONG: Rgba = Rgba::new(68, 136, 68);
pub const ICON_LOCK: Rgba = Rgba::new(144, 92, 58);
pub const ICON_OPEN: Rgba = Rgba::new(85, 170, 170);
pub const ICON_KEY: Rgba = Rgba::new(93, 59, 37);
pub const ICON_CHECK: Rgba = Rgba::new(68, 136, 68);
pub const ICON_DARK: Rgba = Rgba::new(0, 0, 0);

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
    render_icon_with(kind, &Theme::default())
}

pub fn render_icon_with(kind: IconKind, theme: &Theme) -> Canvas {
    match kind {
        IconKind::WiredDisconnected => wired_icon(false, theme),
        IconKind::WiredConnected => wired_icon(true, theme),
        IconKind::WirelessDisconnected => wireless_disconnected(theme),
        IconKind::WifiSignal(level) => wireless_connected(level.clamp(1, 4), theme),
        IconKind::Locked => lock_icon(true, theme),
        IconKind::Unlocked => lock_icon(false, theme),
        IconKind::Key => key_icon(theme),
        IconKind::Check => check_icon(theme),
    }
}

fn wired_icon(connected: bool, theme: &Theme) -> Canvas {
    let mut c = Canvas::new(ICON_SIZE, ICON_SIZE);
    let body = if connected { theme.icon_up } else { theme.icon_off };
    c.frame_rect(3, 5, 10, 6, 1, body);
    c.fill_rect(5, 3, 1, 2, body);
    c.fill_rect(10, 3, 1, 2, body);
    c.fill_rect(7, 11, 2, 4, body);
    if connected {
        c.line(5, 7, 6, 8, theme.icon_check);
        c.line(6, 8, 9, 6, theme.icon_check);
        c.set(6, 8, theme.icon_check);
        c.set(7, 8, theme.icon_check);
    } else {
        c.line(2, 2, 13, 13, theme.icon_down);
        c.line(13, 2, 2, 13, theme.icon_down);
    }
    c
}

fn wireless_disconnected(theme: &Theme) -> Canvas {
    let mut c = Canvas::new(ICON_SIZE, ICON_SIZE);
    c.fill_rect(7, 8, 2, 5, theme.icon_off);
    c.fill_rect(6, 13, 4, 1, theme.icon_off);
    c.fill_rect(7, 4, 2, 2, theme.icon_off);
    c.line(2, 2, 13, 13, theme.icon_down);
    c.line(13, 2, 2, 13, theme.icon_down);
    c
}

fn wireless_connected(level: u8, theme: &Theme) -> Canvas {
    let mut c = Canvas::new(ICON_SIZE, ICON_SIZE);
    c.fill_rect(7, 10, 2, 3, theme.icon_wave_mid);
    c.fill_rect(6, 13, 4, 1, theme.icon_wave_mid);
    let cx = 8;
    let cy = 12;
    for arc in 1..=level {
        let radius = 2 + i32::from(arc) * 2;
        let color = if level >= 3 {
            if arc == level { theme.icon_wave_strong } else { theme.icon_wave_mid }
        } else if level == 2 {
            if arc == 2 { theme.icon_wave_mid } else { theme.icon_wave_weak }
        } else {
            theme.icon_wave_weak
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

fn lock_icon(locked: bool, theme: &Theme) -> Canvas {
    let mut c = Canvas::new(ICON_SIZE, ICON_SIZE);
    let color = if locked { theme.icon_lock } else { theme.icon_open };
    c.fill_rect(3, 7, 10, 7, color);
    c.fill_rect(7, 9, 2, 2, theme.icon_dark);
    c.fill_rect(7, 11, 2, 1, theme.icon_dark);
    if locked {
        c.fill_rect(5, 3, 6, 1, color);
        c.fill_rect(4, 4, 1, 4, color);
        c.fill_rect(11, 4, 1, 4, color);
        c.set(5, 3, color);
        c.set(10, 3, color);
    } else {
        c.fill_rect(4, 4, 1, 4, color);
        c.fill_rect(5, 3, 4, 1, color);
        c.fill_rect(9, 2, 1, 1, color);
    }
    c
}

fn key_icon(theme: &Theme) -> Canvas {
    let mut c = Canvas::new(ICON_SIZE, ICON_SIZE);
    c.circle(4, 5, 3, 1, theme.icon_key);
    c.fill_rect(4, 5, 1, 1, theme.icon_key);
    c.line(6, 7, 13, 14, theme.icon_key);
    c.line(7, 7, 13, 13, theme.icon_key);
    c.fill_rect(10, 12, 2, 1, theme.icon_key);
    c.fill_rect(8, 11, 1, 2, theme.icon_key);
    c.fill_rect(12, 10, 1, 2, theme.icon_key);
    c
}

fn check_icon(theme: &Theme) -> Canvas {
    let mut c = Canvas::new(ICON_SIZE, ICON_SIZE);
    c.thick_line(2, 8, 6, 12, 2, theme.icon_check);
    c.thick_line(6, 12, 13, 3, 2, theme.icon_check);
    c
}
