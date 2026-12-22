//! Pure software renderer: turns the engine state + layout into an RGBA
//! [`Canvas`] that `main.rs` uploads to `r9-draw`.

use crate::canvas::{Canvas, Rgba, fit_text, text_width};
use crate::engine::{NetMgr, row_connected};
use crate::icons::{adapter_icon, render_icon_with, security_icon};
use crate::layout::Layout;

pub const BG: Rgba = Rgba::new(255, 255, 255);
pub const PANEL_BG: Rgba = Rgba::new(214, 214, 214);
pub const PANEL_BORDER: Rgba = Rgba::new(158, 238, 238);
pub const TILE_BG: Rgba = Rgba::new(204, 204, 204);
pub const TILE_SELECTED: Rgba = Rgba::new(158, 238, 238);
pub const ACCENT: Rgba = Rgba::new(85, 170, 170);
pub const FG: Rgba = Rgba::new(0, 0, 0);
pub const MUTED: Rgba = Rgba::new(100, 116, 139);
pub const ERROR: Rgba = Rgba::new(220, 48, 48);
pub const OK: Rgba = Rgba::new(68, 136, 68);
pub const BUTTON_BG: Rgba = Rgba::new(204, 204, 204);
pub const BUTTON_BORDER: Rgba = Rgba::new(85, 170, 170);
pub const ROW_BG: Rgba = Rgba::new(255, 255, 255);
pub const ROW_SELECTED: Rgba = Rgba::new(158, 238, 238);
pub const MENU_BG: Rgba = Rgba::new(234, 255, 234);
pub const MENU_BORDER: Rgba = Rgba::new(68, 136, 68);
pub const MENU_TEXT: Rgba = Rgba::new(0, 0, 0);
pub const MENU_HOVER: Rgba = Rgba::new(68, 136, 68);
pub const MENU_HOVER_TEXT: Rgba = Rgba::new(255, 255, 255);
pub const DIALOG_BG: Rgba = Rgba::new(214, 214, 214);
pub const DIALOG_BORDER: Rgba = Rgba::new(85, 170, 170);
pub const INPUT_BG: Rgba = Rgba::new(255, 255, 255);

impl NetMgr {
    pub fn render(&self) -> Canvas {
        let (width, height) = self.viewport();
        self.render_sized(width, height)
    }

    pub fn render_rgba(&self) -> Vec<u8> {
        self.render().to_rgba_bytes()
    }

    pub fn render_sized(&self, width: i32, height: i32) -> Canvas {
        let width = width.max(1);
        let height = height.max(1);
        let layout = self.layout_for(width, height);
        let mut canvas = Canvas::filled(width, height, self.theme.bg);
        self.draw_tiles(&layout, &mut canvas);
        if let Some(panel) = &layout.panel {
            self.draw_panel(&layout, panel, &mut canvas);
        }
        self.draw_status(&layout, &mut canvas);
        self.draw_menu(&layout, &mut canvas);
        self.draw_prompt(&layout, &mut canvas);
        canvas
    }

    fn draw_tiles(&self, layout: &Layout, canvas: &mut Canvas) {
        let t = &self.theme;
        for tile in &layout.tiles {
            let bg = if tile.selected { t.tile_selected } else { t.tile_bg };
            canvas.fill_rect(tile.rect.x, tile.rect.y, tile.rect.w, tile.rect.h, bg);
            let border = if tile.selected { t.accent } else { t.panel_border };
            canvas.frame_rect(tile.rect.x, tile.rect.y, tile.rect.w, tile.rect.h, 1, border);
            if let Some(state) = self.adapter_state(&tile.adapter) {
                let icon = render_icon_with(adapter_icon(&state.adapter), t);
                canvas.blit(&icon, tile.icon_rect.x, tile.icon_rect.y, 2);
                let label = fit_text(&state.adapter.name, (tile.rect.w - 8).max(1) as usize / 6);
                canvas.text(tile.label_at.0, tile.label_at.1, &label, 1, t.fg);
            }
        }
        canvas.fill_rect(0, crate::layout::TOP_H - 1, layout.width, 1, t.panel_border);
    }

    fn draw_panel(&self, layout: &Layout, panel: &crate::layout::PanelLayout, canvas: &mut Canvas) {
        let t = &self.theme;
        canvas.fill_rect(panel.rect.x, panel.rect.y, panel.rect.w, panel.rect.h, t.panel_bg);
        canvas.frame_rect(panel.rect.x, panel.rect.y, panel.rect.w, panel.rect.h, 1, t.panel_border);
        let max_chars = ((panel.rect.w - 24).max(0) / 6) as usize;
        let bottom = panel.rect.max_y() - 4;
        if panel.title_at.1 < bottom {
            canvas.text(
                panel.title_at.0,
                panel.title_at.1,
                &fit_text(&panel.title, max_chars),
                1,
                t.accent,
            );
        }
        for (line, (x, y)) in &panel.config_lines {
            if *y + 7 < bottom {
                canvas.text(*x, *y, &fit_text(line, max_chars), 1, t.fg);
            }
        }
        if let Some(rescan) = panel.rescan {
            canvas.fill_rect(rescan.x, rescan.y, rescan.w, rescan.h, t.button_bg);
            canvas.frame_rect(rescan.x, rescan.y, rescan.w, rescan.h, 1, t.button_border);
            let label = "refresh";
            let tx = rescan.x + ((rescan.w - text_width(label, 1)) / 2).max(2);
            let ty = rescan.y + (rescan.h - 7) / 2;
            canvas.text(tx, ty, label, 1, t.fg);
        }
        if !panel.scan_header.is_empty() && panel.scan_header_at.1 + 7 < bottom {
            canvas.text(
                panel.scan_header_at.0,
                panel.scan_header_at.1,
                &fit_text(&panel.scan_header, max_chars),
                1,
                t.muted,
            );
        }
        if let (Some(error), Some((x, y))) = (&panel.scan_error, panel.scan_error_at)
            && y + 7 < bottom
        {
            canvas.text(x, y, &fit_text(error, max_chars), 1, t.error);
        }
        let Some(state) = self.expanded_state() else {
            return;
        };
        for row in &panel.rows {
            let Some(entry) = state.scan.get(row.index) else {
                continue;
            };
            let connected = row_connected(&state.adapter, entry);
            let bg = if connected { t.row_selected } else { t.row_bg };
            canvas.fill_rect(row.rect.x, row.rect.y, row.rect.w, row.rect.h, bg);
            if connected {
                canvas.frame_rect(row.rect.x, row.rect.y, row.rect.w, row.rect.h, 1, t.ok);
            }
            let signal = render_icon_with(
                crate::icons::IconKind::WifiSignal(row.signal_level),
                t,
            );
            canvas.blit(&signal, row.signal_rect.x, row.signal_rect.y, 1);
            let label = fit_text(&row.essid, row.max_chars);
            let text_color = if connected { t.ok } else { t.fg };
            canvas.text(row.text_at.0, row.text_at.1, &label, 1, text_color);
            let security = render_icon_with(security_icon(entry.security), t);
            canvas.blit(&security, row.security_rect.x, row.security_rect.y, 1);
            if let Some(saved_rect) = row.saved_rect {
                let key = render_icon_with(crate::icons::IconKind::Key, t);
                canvas.blit(&key, saved_rect.x, saved_rect.y, 1);
            }
            if let Some(check_rect) = row.check_rect {
                let check = render_icon_with(crate::icons::IconKind::Check, t);
                canvas.blit(&check, check_rect.x, check_rect.y, 1);
            }
        }
        if let Some((more, (x, y))) = &panel.more_at
            && *y + 7 < bottom
        {
            canvas.text(*x, *y, &fit_text(more, max_chars), 1, t.muted);
        }
        let _ = layout;
    }

    fn draw_status(&self, layout: &Layout, canvas: &mut Canvas) {
        let Some(status) = &self.status else {
            return;
        };
        let t = &self.theme;
        let color = if status.is_error { t.error } else { t.ok };
        let text = fit_text(&status.text, layout.status_max_chars);
        canvas.text(layout.status_at.0, layout.status_at.1, &text, 1, color);
    }

    fn draw_menu(&self, layout: &Layout, canvas: &mut Canvas) {
        let Some(menu_layout) = &layout.menu else {
            return;
        };
        let Some(menu) = &self.menu else {
            return;
        };
        let t = &self.theme;
        canvas.fill_rect(
            menu_layout.rect.x,
            menu_layout.rect.y,
            menu_layout.rect.w,
            menu_layout.rect.h,
            t.menu_bg,
        );
        canvas.frame_rect(
            menu_layout.rect.x,
            menu_layout.rect.y,
            menu_layout.rect.w,
            menu_layout.rect.h,
            2,
            t.menu_border,
        );
        for (index, item) in menu_layout.items.iter().enumerate() {
            let lit = menu.hover == Some(index);
            if lit {
                canvas.fill_rect(item.rect.x, item.rect.y, item.rect.w, item.rect.h, t.menu_hover);
            }
            let max_chars = ((item.rect.w - 6).max(0) / 6) as usize;
            let color = if lit { t.menu_hover_text } else { t.menu_text };
            canvas.text(
                item.rect.x + 4,
                item.rect.y + 4,
                &fit_text(&item.label, max_chars),
                1,
                color,
            );
        }
    }

    fn draw_prompt(&self, layout: &Layout, canvas: &mut Canvas) {
        let Some(prompt_layout) = &layout.prompt else {
            return;
        };
        let t = &self.theme;
        canvas.fill_rect(
            prompt_layout.rect.x,
            prompt_layout.rect.y,
            prompt_layout.rect.w,
            prompt_layout.rect.h,
            t.dialog_bg,
        );
        canvas.frame_rect(
            prompt_layout.rect.x,
            prompt_layout.rect.y,
            prompt_layout.rect.w,
            prompt_layout.rect.h,
            2,
            t.dialog_border,
        );
        let width_chars = ((prompt_layout.rect.w - 24).max(0) / 6) as usize;
        canvas.text(
            prompt_layout.title_at.0,
            prompt_layout.title_at.1,
            &fit_text(&prompt_layout.title, width_chars),
            1,
            t.accent,
        );
        canvas.text(
            prompt_layout.network_at.0,
            prompt_layout.network_at.1,
            &fit_text(&prompt_layout.network, width_chars),
            1,
            t.fg,
        );
        canvas.fill_rect(
            prompt_layout.input_rect.x,
            prompt_layout.input_rect.y,
            prompt_layout.input_rect.w,
            prompt_layout.input_rect.h,
            t.input_bg,
        );
        canvas.frame_rect(
            prompt_layout.input_rect.x,
            prompt_layout.input_rect.y,
            prompt_layout.input_rect.w,
            prompt_layout.input_rect.h,
            1,
            t.button_border,
        );
        let input_chars = ((prompt_layout.input_rect.w - 12).max(0) / 6) as usize;
        let shown = format!("{}_", prompt_layout.masked);
        canvas.text(
            prompt_layout.input_at.0,
            prompt_layout.input_at.1,
            &fit_text(&shown, input_chars),
            1,
            t.fg,
        );
        canvas.text(
            prompt_layout.hint_at.0,
            prompt_layout.hint_at.1,
            &fit_text(&prompt_layout.hint, width_chars),
            1,
            t.muted,
        );
    }
}
