//! Deterministic geometry for tiles, the expanded adapter panel, network
//! rows, context menus and the password dialog.  Renderer and hit testing
//! share this one layout pass.

use crate::canvas::text_width;
use crate::engine::{NetMgr, config_lines, row_connected};
use crate::icons::signal_level;
use crate::wire::WifiSecurity;

pub const DEFAULT_WIDTH: i32 = 640;
pub const DEFAULT_HEIGHT: i32 = 480;
pub const MARGIN: i32 = 8;
pub const TOP_H: i32 = 64;
pub const TILE_W: i32 = 88;
pub const TILE_H: i32 = 52;
pub const TILE_GAP: i32 = 8;
pub const PANEL_PAD: i32 = 8;
pub const LINE_H: i32 = 10;
pub const ROW_H: i32 = 21;
pub const ROW_INNER_H: i32 = 19;
pub const STATUS_H: i32 = 18;
pub const RESCAN_W: i32 = 66;
pub const RESCAN_H: i32 = 15;
pub const MENU_ITEM_H: i32 = 14;
pub const PROMPT_W: i32 = 340;
pub const PROMPT_H: i32 = 112;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn max_x(&self) -> i32 {
        self.x + self.w
    }

    pub const fn max_y(&self) -> i32 {
        self.y + self.h
    }

    pub const fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.max_x() && y < self.max_y()
    }

    pub const fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    pub fn intersect(&self, other: &Rect) -> Rect {
        let x0 = if self.x > other.x { self.x } else { other.x };
        let y0 = if self.y > other.y { self.y } else { other.y };
        let x1 = if self.max_x() < other.max_x() { self.max_x() } else { other.max_x() };
        let y1 = if self.max_y() < other.max_y() { self.max_y() } else { other.max_y() };
        Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ViewButton {
    Rescan,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileLayout {
    pub adapter: String,
    pub rect: Rect,
    pub icon_rect: Rect,
    pub label_at: (i32, i32),
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowLayout {
    pub index: usize,
    pub essid: String,
    pub connected: bool,
    pub saved: bool,
    pub signal_level: u8,
    pub security: WifiSecurity,
    pub rect: Rect,
    pub signal_rect: Rect,
    pub text_at: (i32, i32),
    pub max_chars: usize,
    pub security_rect: Rect,
    pub saved_rect: Option<Rect>,
    pub check_rect: Option<Rect>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelLayout {
    pub rect: Rect,
    pub title_at: (i32, i32),
    pub title: String,
    pub config_lines: Vec<(String, (i32, i32))>,
    pub rescan: Option<Rect>,
    pub scan_header_at: (i32, i32),
    pub scan_header: String,
    pub scan_error: Option<String>,
    pub scan_error_at: Option<(i32, i32)>,
    pub rows: Vec<RowLayout>,
    pub more_at: Option<(String, (i32, i32))>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuEntryLayout {
    pub action: crate::engine::MenuAction,
    pub label: String,
    pub rect: Rect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuLayout {
    pub rect: Rect,
    pub anchor: (i32, i32),
    pub items: Vec<MenuEntryLayout>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptLayout {
    pub rect: Rect,
    pub title: String,
    pub title_at: (i32, i32),
    pub network: String,
    pub network_at: (i32, i32),
    pub input_rect: Rect,
    pub input_at: (i32, i32),
    pub hint: String,
    pub hint_at: (i32, i32),
    pub masked: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub width: i32,
    pub height: i32,
    pub tiles: Vec<TileLayout>,
    pub panel: Option<PanelLayout>,
    pub menu: Option<MenuLayout>,
    pub prompt: Option<PromptLayout>,
    pub status_at: (i32, i32),
    pub status_max_chars: usize,
}

impl Layout {
    pub fn tile(&self, adapter: &str) -> Option<&TileLayout> {
        self.tiles.iter().find(|tile| tile.adapter == adapter)
    }

    pub fn tile_at(&self, x: i32, y: i32) -> Option<&TileLayout> {
        self.tiles.iter().find(|tile| tile.rect.contains(x, y))
    }

    pub fn row_at(&self, x: i32, y: i32) -> Option<&RowLayout> {
        self.panel.as_ref()?.rows.iter().find(|row| row.rect.contains(x, y))
    }

    pub fn menu_item_at(&self, x: i32, y: i32) -> Option<&MenuEntryLayout> {
        self.menu.as_ref()?.items.iter().find(|item| item.rect.contains(x, y))
    }

    /// The button under `(x, y)`, if any (prompt and menu take precedence).
    pub fn button_at(&self, x: i32, y: i32) -> Option<ViewButton> {
        if self.prompt.is_some() || self.menu.is_some() {
            return None;
        }
        if let Some(panel) = &self.panel
            && let Some(rescan) = panel.rescan
            && rescan.contains(x, y)
        {
            return Some(ViewButton::Rescan);
        }
        None
    }
}

impl NetMgr {
    /// Minimum rio window `(width, height)` needed to show the expanded
    /// adapter info panel (and scan rows for wireless adapters) without clipping.
    pub fn expanded_min_size(&self) -> Option<(i32, i32)> {
        let name = self.expanded.as_deref()?;
        let state = self.adapter_state(name)?;
        let adapter = &state.adapter;
        let tiles_w = MARGIN * 2
            + (self.adapter_states.len().max(1) as i32) * (TILE_W + TILE_GAP);
        let min_w = if adapter.is_wireless() {
            tiles_w.max(380)
        } else {
            tiles_w.max(320)
        };
        let config_n = config_lines(adapter).len() as i32;
        let mut h = TOP_H + 6 + 12 + config_n * LINE_H + 4 + RESCAN_H + 4;
        if adapter.is_wireless() {
            h += 12;
            if state.scan_error.is_some() {
                h += LINE_H;
            }
            let visible_rows = (state.scan.len() as i32).clamp(1, 6);
            h += visible_rows * ROW_H + 8;
        }
        // Room for status line, panel padding, and rio window borders.
        h += STATUS_H + MARGIN * 2 + 16;
        Some((min_w + 16, h))
    }

    pub fn layout_for(&self, width: i32, height: i32) -> Layout {
        let width = width.max(1);
        let height = height.max(1);
        let mut tiles = Vec::new();
        for (index, state) in self.adapter_states.iter().enumerate() {
            let x = MARGIN + index as i32 * (TILE_W + TILE_GAP);
            let y = (TOP_H - TILE_H) / 2;
            let rect = Rect::new(x, y, TILE_W, TILE_H);
            let icon_rect = Rect::new(x + (TILE_W - 32) / 2, y + 2, 32, 32);
            tiles.push(TileLayout {
                adapter: state.adapter.name.clone(),
                rect,
                icon_rect,
                label_at: (x + 5, y + 38),
                selected: self.expanded.as_deref() == Some(state.adapter.name.as_str()),
            });
        }

        let mut panel = None;
        if let Some(name) = &self.expanded
            && let Some(state) = self.adapter_state(name)
        {
            let adapter = &state.adapter;
            let panel_rect = Rect::new(
                MARGIN,
                TOP_H,
                (width - 2 * MARGIN).max(1),
                (height - TOP_H - MARGIN).max(1),
            );
            let inner_x = panel_rect.x + PANEL_PAD;
            let inner_w = (panel_rect.w - 2 * PANEL_PAD).max(1);
            let bottom = panel_rect.max_y() - STATUS_H - 2;
            let mut y = panel_rect.y + 6;
            let title = format!("adapter {} ({})", adapter.name, adapter.media.as_str());
            let title_at = (inner_x, y);
            y += 12;

            let lines = config_lines(adapter);
            let mut config_positions = Vec::with_capacity(lines.len());
            for line in lines {
                config_positions.push((line, (inner_x, y)));
                y += LINE_H;
            }
            y += 4;

            let rescan_rect = Rect::new(inner_x, y, RESCAN_W, RESCAN_H);
            let rescan = Some(rescan_rect);
            y += RESCAN_H + 4;

            let mut scan_header_at = (inner_x, y);
            let mut scan_header = String::new();
            let mut scan_error = None;
            let mut scan_error_at = None;
            let mut rows = Vec::new();
            let mut more_at = None;

            if adapter.is_wireless() {
                scan_header = format!("networks ({})", state.scan.len());
                scan_header_at = (inner_x, y);
                y += 12;
                if let Some(error) = &state.scan_error {
                    scan_error = Some(error.clone());
                    scan_error_at = Some((inner_x, y));
                    y += LINE_H;
                }
                let right = inner_x + inner_w;
                let mut index = 0usize;
                while index < state.scan.len() && y + ROW_INNER_H <= bottom {
                    let entry = &state.scan[index];
                    let rect = Rect::new(inner_x, y, inner_w, ROW_INNER_H);
                    let connected = row_connected(adapter, entry);
                    let saved = self.saved.contains(&entry.essid);
                    let signal_rect = Rect::new(rect.x + 4, rect.y + 1, 16, 16);
                    let text_x = rect.x + 24;
                    let text_y = rect.y + 6;
                    let security_rect = Rect::new(right - 60, rect.y + 1, 16, 16);
                    let saved_rect = saved.then(|| Rect::new(right - 40, rect.y + 1, 16, 16));
                    let check_rect = connected.then(|| Rect::new(right - 20, rect.y + 1, 16, 16));
                    let max_chars = (((right - 64) - text_x).max(0) / 6) as usize;
                    rows.push(RowLayout {
                        index,
                        essid: entry.essid.clone(),
                        connected,
                        saved,
                        signal_level: signal_level(entry.rssi),
                        security: entry.security,
                        rect,
                        signal_rect,
                        text_at: (text_x, text_y),
                        max_chars,
                        security_rect,
                        saved_rect,
                        check_rect,
                    });
                    y += ROW_H;
                    index += 1;
                }
                if index < state.scan.len() && y + 8 <= bottom {
                    more_at = Some((format!("+{} more", state.scan.len() - index), (inner_x, y)));
                }
            }

            panel = Some(PanelLayout {
                rect: panel_rect,
                title_at,
                title,
                config_lines: config_positions,
                rescan,
                scan_header_at,
                scan_header,
                scan_error,
                scan_error_at,
                rows,
                more_at,
            });
        }

        let menu = self.menu.as_ref().map(|menu| {
            let max_text =
                menu.items.iter().map(|action| text_width(action.label(), 1)).max().unwrap_or(0);
            let w = (max_text + 16).max(64);
            let h = menu.items.len() as i32 * MENU_ITEM_H + 8;
            let mut x = menu.anchor.0;
            let mut y = menu.anchor.1;
            if x + w > width {
                x = width - w;
            }
            if y + h > height {
                y = height - h;
            }
            if x < 0 {
                x = 0;
            }
            if y < 0 {
                y = 0;
            }
            let rect = Rect::new(x, y, w.min(width.max(1)), h.min(height.max(1)));
            let items = menu
                .items
                .iter()
                .enumerate()
                .map(|(i, action)| MenuEntryLayout {
                    action: *action,
                    label: action.label().to_string(),
                    rect: Rect::new(
                        rect.x + 4,
                        rect.y + 4 + i as i32 * MENU_ITEM_H,
                        (rect.w - 8).max(1),
                        MENU_ITEM_H,
                    ),
                })
                .collect();
            MenuLayout { rect, anchor: menu.anchor, items }
        });

        let prompt = self.prompt.as_ref().map(|prompt| {
            let w = PROMPT_W.min((width - 16).max(80)).max(80);
            let h = PROMPT_H.min((height - 16).max(60)).max(60);
            let x = ((width - w) / 2).max(0);
            let y = ((height - h) / 2).max(0);
            let rect = Rect::new(x, y, w, h);
            PromptLayout {
                rect,
                title: format!("connect to {}", prompt.essid),
                title_at: (rect.x + 12, rect.y + 10),
                network: format!("{} ({})", prompt.essid, prompt.security.as_str()),
                network_at: (rect.x + 12, rect.y + 24),
                input_rect: Rect::new(rect.x + 12, rect.y + 42, (w - 24).max(20), 20),
                input_at: (rect.x + 18, rect.y + 48),
                hint: "enter: connect   esc: cancel".to_string(),
                hint_at: (rect.x + 12, rect.y + 74),
                masked: prompt.input.masked(),
            }
        });

        let (status_at, status_width) = match &panel {
            Some(panel) => {
                ((panel.rect.x + PANEL_PAD, panel.rect.max_y() - 14), panel.rect.w - 2 * PANEL_PAD)
            }
            None => ((MARGIN, height - 14), width - 2 * MARGIN),
        };
        Layout {
            width,
            height,
            tiles,
            panel,
            menu,
            prompt,
            status_at,
            status_max_chars: (status_width.max(0) / 6) as usize,
        }
    }
}
