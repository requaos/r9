//! `bar`: Plan 9 virtual desktop pager pinned across all `rio` desktops.
//!
//! Displays each local virtual desktop (plus any discovered remote `rio`
//! desktops) as a miniature square containing only the outlines of the `rio`
//! windows on that desktop — no window contents, no CPU/RAM/clock stats.

#![forbid(unsafe_code)]

use r9_desktop_config::{
    ColorRole as R, Palette, Preset, ResolvedDesktop, Rgba as CfgRgba, load_active_resolved,
};
use r9_draw::Rectangle;

pub const USAGE: &str = "usage: bar [-b] [-p tl|tr|bl|br|t|b] [-w width] [--once]";
pub const DEFAULT_BAR_HEIGHT: i32 = 56;
pub const PAD: i32 = 4;
pub const TILE_GAP: i32 = 6;

/// Adaptive fallback poll cadence (used only when the desktop event file is
/// unavailable): poll quickly after activity, then back off while idle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PollPolicy {
    pub fast_ms: u64,
    pub max_ms: u64,
    current_ms: u64,
}

impl PollPolicy {
    pub fn new(fast_ms: u64, max_ms: u64) -> Self {
        let fast_ms = fast_ms.max(1);
        let max_ms = max_ms.max(fast_ms);
        Self { fast_ms, max_ms, current_ms: fast_ms }
    }

    pub fn interval_ms(&self) -> u64 {
        self.current_ms
    }

    pub fn changed(&mut self) {
        self.current_ms = self.fast_ms;
    }

    pub fn idle(&mut self) {
        self.current_ms = self.current_ms.saturating_mul(2).min(self.max_ms);
    }
}

impl Default for PollPolicy {
    fn default() -> Self {
        Self::new(250, 2_000)
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Placement {
    Tl,
    Tr,
    Bl,
    Br,
    Top,
    Bottom,
}

impl Placement {
    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "tl" => Ok(Self::Tl),
            "tr" => Ok(Self::Tr),
            "bl" => Ok(Self::Bl),
            "br" => Ok(Self::Br),
            "t" => Ok(Self::Top),
            "b" => Ok(Self::Bottom),
            other => Err(format!("bar: bad placement {other:?}")),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Options {
    pub placement: Option<Placement>,
    pub bottom_bar: bool,
    pub width: Option<i32>,
}

pub fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut options = Options::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-b" => {
                options.bottom_bar = true;
                options.placement = Some(Placement::Bottom);
            }
            "-p" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| USAGE.to_string())?;
                options.placement = Some(Placement::parse(value)?);
            }
            "-w" => {
                i += 1;
                let value = args.get(i).ok_or_else(|| USAGE.to_string())?;
                let width: i32 = value
                    .parse()
                    .map_err(|_| format!("bar: bad width {value:?}"))?;
                if width <= 0 {
                    return Err(format!("bar: bad width {value:?}"));
                }
                options.width = Some(width);
            }
            other => return Err(format!("bar: unknown argument {other:?}\n{USAGE}")),
        }
        i += 1;
    }
    Ok(options)
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct BarTheme {
    pub bg: [u8; 4],
    pub slot_bg: [u8; 4],
    pub slot_active_bg: [u8; 4],
    pub slot_border: [u8; 4],
    pub slot_active_border: [u8; 4],
    pub remote_border: [u8; 4],
    pub win_outline: [u8; 4],
    pub win_focused_outline: [u8; 4],
    pub text: [u8; 4],
    pub menu_bg: [u8; 4],
    pub menu_border: [u8; 4],
    pub menu_hover: [u8; 4],
    pub menu_text: [u8; 4],
    pub menu_hover_text: [u8; 4],
}

fn to_rgba(c: CfgRgba) -> [u8; 4] {
    [c.r, c.g, c.b, 255]
}

fn mix_rgba(a: [u8; 4], b: [u8; 4], num: u32, den: u32) -> [u8; 4] {
    let inv = den - num;
    [
        ((a[0] as u32 * inv + b[0] as u32 * num) / den) as u8,
        ((a[1] as u32 * inv + b[1] as u32 * num) / den) as u8,
        ((a[2] as u32 * inv + b[2] as u32 * num) / den) as u8,
        255,
    ]
}

impl BarTheme {
    pub fn from_palette(p: &Palette) -> Self {
        let bg = to_rgba(p.get(R::WindowBg));
        let slot_bg = to_rgba(p.get(R::Desktop));
        let active_border = to_rgba(p.get(R::FocusBorder));
        let idle_border = to_rgba(p.get(R::IdleBorder));
        let text = to_rgba(p.get(R::WindowFg));
        let slot_active_bg = mix_rgba(slot_bg, active_border, 1, 6);
        let remote_border = to_rgba(p.get(R::SelectionBg));
        Self {
            bg,
            slot_bg,
            slot_active_bg,
            slot_border: idle_border,
            slot_active_border: active_border,
            remote_border,
            win_outline: mix_rgba(text, idle_border, 1, 2),
            win_focused_outline: active_border,
            text,
            menu_bg: to_rgba(p.get(R::MenuBg)),
            menu_border: to_rgba(p.get(R::MenuBorder)),
            menu_hover: to_rgba(p.get(R::MenuHover)),
            menu_text: to_rgba(p.get(R::MenuText)),
            menu_hover_text: to_rgba(p.get(R::MenuHoverText)),
        }
    }

    pub fn from_resolved(resolved: &ResolvedDesktop) -> Self {
        Self::from_palette(&resolved.palette)
    }

    pub fn preset(preset: Preset) -> Self {
        Self::from_palette(&Palette::preset(preset))
    }

    pub fn active() -> Self {
        Self::from_resolved(&load_active_resolved())
    }
}

impl Default for BarTheme {
    fn default() -> Self {
        Self::from_resolved(&ResolvedDesktop::default())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DesktopKind {
    Local,
    RemoteConnected,
    RemoteStale,
    RemoteDisconnected,
    RemoteDiscovered,
}

impl DesktopKind {
    pub fn is_remote(&self) -> bool {
        !matches!(self, Self::Local)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesktopSlot {
    pub id: Option<u32>,
    pub kind: DesktopKind,
    pub active: bool,
    pub window_count: usize,
    pub target: String,
    pub label: String,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct WindowOutline {
    pub win_id: u32,
    pub vdesk_id: u32,
    pub rect: Rectangle,
    pub focused: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesktopMap {
    pub screen_w: i32,
    pub screen_h: i32,
    pub windows: Vec<WindowOutline>,
}

impl Default for DesktopMap {
    fn default() -> Self {
        Self { screen_w: 1280, screen_h: 720, windows: Vec::new() }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PagerModel {
    pub slots: Vec<DesktopSlot>,
    pub map: DesktopMap,
}

impl PagerModel {
    pub fn local_count(&self) -> usize {
        self.slots.iter().filter(|s| s.kind == DesktopKind::Local).count()
    }

    pub fn next_local_number(&self) -> u32 {
        let max_id = self.slots.iter().filter_map(|s| s.id).max().unwrap_or(0);
        max_id + 1
    }

    pub fn can_remove(&self, index: usize) -> bool {
        let Some(slot) = self.slots.get(index) else { return false };
        match slot.kind {
            DesktopKind::Local => slot.id.is_some() && self.local_count() > 1,
            DesktopKind::RemoteConnected
            | DesktopKind::RemoteStale
            | DesktopKind::RemoteDisconnected => slot.id.is_some(),
            DesktopKind::RemoteDiscovered => false,
        }
    }
}

/// Parse `/dev/wsys/vdesk` lines: `<id> <kind> <*|-> <windows> <target> <label>`.
pub fn parse_vdesk_table(text: &str) -> Vec<DesktopSlot> {
    let mut slots = Vec::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let Some(id) = words.next().and_then(|w| w.parse::<u32>().ok()) else {
            continue;
        };
        let kind = match words.next().unwrap_or("local") {
            "remote" => DesktopKind::RemoteConnected,
            "remote-stale" => DesktopKind::RemoteStale,
            "remote-disc" => DesktopKind::RemoteDisconnected,
            _ => DesktopKind::Local,
        };
        let active = words.next() == Some("*");
        let window_count = words.next().and_then(|w| w.parse::<usize>().ok()).unwrap_or(0);
        let target = words.next().unwrap_or("-").to_string();
        let label = words.collect::<Vec<_>>().join(" ");
        let label = if label.is_empty() { format!("desk{id}") } else { label };
        slots.push(DesktopSlot { id: Some(id), kind, active, window_count, target, label });
    }
    slots
}

/// Parse `/dev/wsys/vdeskmap` lines:
/// `screen <w> <h>` and `win <id> <vdesk_id> <minx> <miny> <maxx> <maxy> <focused>`.
pub fn parse_vdesk_map(text: &str) -> DesktopMap {
    let mut map = DesktopMap::default();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("screen") => {
                if let (Some(w), Some(h)) = (
                    words.next().and_then(|v| v.parse::<i32>().ok()),
                    words.next().and_then(|v| v.parse::<i32>().ok()),
                ) {
                    map.screen_w = w.max(1);
                    map.screen_h = h.max(1);
                }
            }
            Some("win") => {
                let nums: Vec<i32> = words.filter_map(|v| v.parse::<i32>().ok()).collect();
                if nums.len() >= 7 {
                    let rect = Rectangle::from_coords(nums[2], nums[3], nums[4], nums[5]).canon();
                    if !rect.is_empty() {
                        map.windows.push(WindowOutline {
                            win_id: nums[0] as u32,
                            vdesk_id: nums[1] as u32,
                            rect,
                            focused: nums[6] != 0,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    map
}

/// Append any discovered remote `rio` endpoints not already represented in `slots`.
pub fn merge_discovered_remotes(
    slots: &mut Vec<DesktopSlot>,
    discovered: &[(String, String)],
    local_wsys: Option<&str>,
) {
    for (endpoint, label) in discovered {
        if local_wsys.is_some_and(|local| local == endpoint) {
            continue;
        }
        if slots.iter().any(|s| s.target == *endpoint) {
            continue;
        }
        slots.push(DesktopSlot {
            id: None,
            kind: DesktopKind::RemoteDiscovered,
            active: false,
            window_count: 0,
            target: endpoint.clone(),
            label: label.clone(),
        });
    }
}

/// Compute square desktop tile rectangles inside a `width × height` bar.
pub fn tile_rects(slot_count: usize, width: i32, height: i32) -> Vec<Rectangle> {
    if slot_count == 0 || width <= 0 || height <= 0 {
        return Vec::new();
    }
    let inner_h = (height - 2 * PAD).max(16);
    let max_per_slot = ((width - 2 * PAD - TILE_GAP * (slot_count as i32 - 1)) / slot_count as i32)
        .max(16);
    let side = inner_h.min(max_per_slot);
    let y0 = ((height - side) / 2).max(0);
    let mut out = Vec::with_capacity(slot_count);
    let mut x = PAD;
    for _ in 0..slot_count {
        if x >= width {
            break;
        }
        out.push(Rectangle::from_coords(x, y0, (x + side).min(width), (y0 + side).min(height)));
        x += side + TILE_GAP;
    }
    out
}

pub fn hit_tile(slot_count: usize, width: i32, height: i32, x: i32, y: i32) -> Option<usize> {
    tile_rects(slot_count, width, height)
        .into_iter()
        .position(|r| x >= r.min.x && x < r.max.x && y >= r.min.y && y < r.max.y)
}

/// Project a full-screen window rectangle into a miniature outline inside `inner`.
pub fn project_outline(win: Rectangle, screen_w: i32, screen_h: i32, inner: Rectangle) -> Rectangle {
    let sw = screen_w.max(1) as i64;
    let sh = screen_h.max(1) as i64;
    let iw = inner.dx().max(1) as i64;
    let ih = inner.dy().max(1) as i64;
    let x0 = inner.min.x + ((win.min.x.clamp(0, screen_w) as i64 * iw) / sw) as i32;
    let y0 = inner.min.y + ((win.min.y.clamp(0, screen_h) as i64 * ih) / sh) as i32;
    let mut x1 = inner.min.x + ((win.max.x.clamp(0, screen_w) as i64 * iw) / sw) as i32;
    let mut y1 = inner.min.y + ((win.max.y.clamp(0, screen_h) as i64 * ih) / sh) as i32;
    if x1 <= x0 + 2 {
        x1 = (x0 + 3).min(inner.max.x);
    }
    if y1 <= y0 + 2 {
        y1 = (y0 + 3).min(inner.max.y);
    }
    Rectangle::from_coords(
        x0.clamp(inner.min.x, inner.max.x.saturating_sub(1)),
        y0.clamp(inner.min.y, inner.max.y.saturating_sub(1)),
        x1.clamp(inner.min.x + 1, inner.max.x),
        y1.clamp(inner.min.y + 1, inner.max.y),
    )
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MenuCommand {
    NewDesktop,
    RemoveDesktop { id: u32, remote: bool },
    Exit,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContextMenuSpec {
    pub labels: Vec<String>,
    pub actions: Vec<MenuCommand>,
}

/// Build the right-click menu for `bar` (optionally targeting `hovered_slot`).
pub fn build_context_menu(model: &PagerModel, hovered_slot: Option<usize>) -> ContextMenuSpec {
    let mut labels = vec!["new desktop".to_string()];
    let mut actions = vec![MenuCommand::NewDesktop];
    if let Some(idx) = hovered_slot
        && model.can_remove(idx)
        && let Some(slot) = model.slots.get(idx)
        && let Some(id) = slot.id
    {
        labels.push(format!("remove {}", slot.label));
        actions.push(MenuCommand::RemoveDesktop { id, remote: slot.kind.is_remote() });
    }
    labels.push("exit".to_string());
    actions.push(MenuCommand::Exit);
    ContextMenuSpec { labels, actions }
}

pub fn placement_rect(
    placement: Placement,
    screen: Rectangle,
    bar_width: i32,
    bar_height: i32,
) -> Rectangle {
    let screen = screen.canon();
    let sw = screen.dx();
    let sh = screen.dy();
    let height = bar_height.clamp(1, sh.max(1));
    match placement {
        Placement::Tl | Placement::Tr | Placement::Bl | Placement::Br => {
            let width = bar_width.clamp(1, sw.max(1));
            let x0 = match placement {
                Placement::Tl | Placement::Bl => screen.min.x,
                _ => screen.max.x - width,
            };
            let y0 = match placement {
                Placement::Tl | Placement::Tr => screen.min.y,
                _ => screen.max.y - height,
            };
            Rectangle::from_coords(x0, y0, x0 + width, y0 + height)
        }
        Placement::Top => {
            Rectangle::from_coords(screen.min.x, screen.min.y, screen.max.x, screen.min.y + height)
        }
        Placement::Bottom => {
            Rectangle::from_coords(screen.min.x, screen.max.y - height, screen.max.x, screen.max.y)
        }
    }
}

pub fn format_summary(model: &PagerModel) -> String {
    model
        .slots
        .iter()
        .map(|s| {
            let mark = if s.active { "*" } else { "" };
            let tag = if s.kind.is_remote() { "remote:" } else { "" };
            format!("{mark}{tag}{}({})", s.label, s.window_count)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Render the virtual desktop pager into a `width × height` RGBA buffer.
/// Each desktop square displays miniature outlines of its windows (no contents).
pub fn render_pager(model: &PagerModel, width: i32, height: i32, theme: &BarTheme) -> Vec<u8> {
    if width <= 0 || height <= 0 {
        return Vec::new();
    }
    let w = width as usize;
    let h = height as usize;
    let mut pixels = vec![0u8; w * h * 4];
    fill_rect(&mut pixels, w, h, 0, 0, width, height, theme.bg);

    let rects = tile_rects(model.slots.len(), width, height);
    for (slot, r) in model.slots.iter().zip(rects) {
        let tile_bg = if slot.active { theme.slot_active_bg } else { theme.slot_bg };
        fill_rect(&mut pixels, w, h, r.min.x, r.min.y, r.dx(), r.dy(), tile_bg);

        let border = if slot.active {
            theme.slot_active_border
        } else if slot.kind.is_remote() {
            theme.remote_border
        } else {
            theme.slot_border
        };
        let border_w = if slot.active { 2 } else { 1 };
        frame_rect(&mut pixels, w, h, r, border_w, border);

        // Inner miniature desktop canvas (leaving 3px inside the tile border).
        let inset = border_w + 2;
        let inner = Rectangle::from_coords(
            r.min.x + inset,
            r.min.y + inset,
            r.max.x - inset,
            r.max.y - inset,
        );
        if inner.dx() >= 6 && inner.dy() >= 6 {
            if let Some(slot_id) = slot.id {
                for win in model.map.windows.iter().filter(|w| w.vdesk_id == slot_id) {
                    let outline =
                        project_outline(win.rect, model.map.screen_w, model.map.screen_h, inner);
                    let color = if win.focused {
                        theme.win_focused_outline
                    } else {
                        theme.win_outline
                    };
                    let thick = if win.focused && inner.dx() >= 20 { 2 } else { 1 };
                    frame_rect(&mut pixels, w, h, outline, thick, color);
                }
            }
        }

        // Tiny desktop badge in top-left of tile (e.g. "1", "2", or "R" for remote).
        let badge = if slot.kind.is_remote() {
            format!("R:{}", slot.label.chars().take(4).collect::<String>())
        } else if let Some(id) = slot.id {
            id.to_string()
        } else {
            slot.label.chars().take(3).collect()
        };
        draw_text(&mut pixels, w, h, r.min.x + border_w + 2, r.min.y + border_w + 2, &badge, 1, theme.text);
    }

    pixels
}

pub fn draw_menu_overlay(
    pixels: &mut [u8],
    width: i32,
    height: i32,
    menu_rect: Rectangle,
    items: &[String],
    selected: Option<usize>,
    item_h: i32,
    theme: &BarTheme,
) {
    let w = width as usize;
    let h = height as usize;
    fill_rect(pixels, w, h, menu_rect.min.x, menu_rect.min.y, menu_rect.dx(), menu_rect.dy(), theme.menu_bg);
    frame_rect(pixels, w, h, menu_rect, 1, theme.menu_border);
    for (idx, label) in items.iter().enumerate() {
        let y = menu_rect.min.y + 1 + idx as i32 * item_h;
        let active = selected == Some(idx);
        if active {
            fill_rect(
                pixels,
                w,
                h,
                menu_rect.min.x + 1,
                y,
                (menu_rect.dx() - 2).max(0),
                item_h,
                theme.menu_hover,
            );
        }
        let fg = if active { theme.menu_hover_text } else { theme.menu_text };
        draw_text(pixels, w, h, menu_rect.min.x + 6, y + ((item_h - 7) / 2).max(0), label, 1, fg);
    }
}

pub fn text_width(text: &str, scale: i32) -> i32 {
    let font = r9_font::UiFont::active();
    if let Some(w) = font.measure_width(font.px_for_scale(scale), text) {
        return w;
    }
    text.chars().count() as i32 * 6 * scale.max(1)
}

fn fill_rect(pixels: &mut [u8], w: usize, h: usize, x: i32, y: i32, rw: i32, rh: i32, color: [u8; 4]) {
    if rw <= 0 || rh <= 0 {
        return;
    }
    let x0 = x.max(0) as usize;
    let y0 = y.max(0) as usize;
    let x1 = (x + rw).min(w as i32).max(0) as usize;
    let y1 = (y + rh).min(h as i32).max(0) as usize;
    for row in y0..y1 {
        let base = row * w;
        for col in x0..x1 {
            let off = (base + col) * 4;
            pixels[off..off + 4].copy_from_slice(&color);
        }
    }
}

fn frame_rect(pixels: &mut [u8], w: usize, h: usize, r: Rectangle, thick: i32, color: [u8; 4]) {
    let t = thick.max(1);
    fill_rect(pixels, w, h, r.min.x, r.min.y, r.dx(), t, color);
    fill_rect(pixels, w, h, r.min.x, r.max.y - t, r.dx(), t, color);
    fill_rect(pixels, w, h, r.min.x, r.min.y, t, r.dy(), color);
    fill_rect(pixels, w, h, r.max.x - t, r.min.y, t, r.dy(), color);
}

fn draw_text(
    pixels: &mut [u8],
    w: usize,
    h: usize,
    x: i32,
    y: i32,
    text: &str,
    scale: i32,
    color: [u8; 4],
) {
    let font = r9_font::UiFont::active();
    if font
        .draw_rgba(pixels, w, h, x, y, font.px_for_scale(scale), text, color)
        .is_some()
    {
        return;
    }
    let s = scale.max(1);
    for (idx, ch) in text.chars().enumerate() {
        let x0 = x + idx as i32 * 6 * s;
        if x0 >= w as i32 {
            break;
        }
        let rows = glyph(ch);
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if bits & (1 << (4 - rx)) == 0 {
                    continue;
                }
                fill_rect(pixels, w, h, x0 + rx * s, y + ry as i32 * s, s, s, color);
            }
        }
    }
}

fn glyph(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x11, 0x19, 0x15, 0x13, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        _ => [0x00, 0x0E, 0x01, 0x06, 0x04, 0x00, 0x04],
    }
}
