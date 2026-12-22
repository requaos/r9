//! Native V3D 4.2 hardware desktop presenter for `rio` over `#G/v3d`.
//!
//! Translates the live [`WindowedDesktop`] (backdrop, drop shadows, borders,
//! terminal text via `ShellFont`, live `/dev/draw` GUI sub-windows, overlays
//! and pointer cursor) into an [`r9_gpui::Scene`] and presents it through
//! [`V3dPresenter`].  Falls back cleanly to `/dev/draw` if `#G/v3d` is absent
//! or returns an error.

use std::collections::{BTreeMap, HashMap};

use guitools::canvas::glyph_rows;
use r9_desktop_config::ShadowSpec;
use r9_draw::{Color, Point, Rectangle};
use r9_gpui::atlas::{AtlasError, AtlasKind, AtlasTile, GlyphKey};
use r9_gpui::scene::{MonochromeSprite, PolychromeSprite, Quad, Scene, ScenePrimitive, Shadow};
use r9_gpui::{PresentedFrame, PresenterError, ScenePresenter, V3dPresenter};

use super::{
    AssetSource, ConsoleLayout, Image, MENU_ITEM_H, Px, SMALL_CHAR_W, SceneRenderer,
    SceneSnapshot, StyledRow, WindowGeometry, WindowedDesktop, row_style_runs, scale_alpha,
    style_color_px, subtract, window_cursor,
};
use crate::effects::shadow_extent;
use crate::shellfont::ShellFont;
use crate::theme::to_draw_color;
use crate::window::WinId;

const MENU_FONT_ID: u32 = 0xFFFF_0001;
const CURSOR_FONT_ID: u32 = 0xFFFF_0002;
const GUI_FONT_BASE: u32 = 0x8000_0000;
const GUI_TILE_MAX: u32 = 256;

/// Source of live `/dev/draw` GUI sub-window pixels (`clock`, `stats`, `netmgr`).
pub(super) trait GuiPixels {
    fn has(&self, win: WinId) -> bool;
    fn read_rgba(&self, win: WinId, rect: Rectangle) -> Option<Vec<u8>>;
}

pub(super) struct DrawGuiPixels<'a> {
    pub(super) imgs: BTreeMap<WinId, &'a r9_draw::Image>,
}

impl GuiPixels for DrawGuiPixels<'_> {
    fn has(&self, win: WinId) -> bool {
        self.imgs.contains_key(&win)
    }

    fn read_rgba(&self, win: WinId, rect: Rectangle) -> Option<Vec<u8>> {
        let img = self.imgs.get(&win)?;
        let r = rect.intersect(img.rect())?;
        if r.is_empty() {
            return None;
        }
        img.unload_rgba(r).ok()
    }
}

struct CachedGui {
    rect: Rectangle,
    tiles: Vec<(Rectangle, GlyphKey, AtlasTile)>,
}

pub(super) struct V3dDesktop {
    presenter: V3dPresenter,
    snapshot: Option<SceneSnapshot>,
    cursor: Option<(Point, Image)>,
    cursor_tile: Option<(u32, u32, GlyphKey, AtlasTile, Vec<u8>)>,
    gui_cache: HashMap<WinId, CachedGui>,
    font_epoch: u32,
    font_metrics: (i32, i32),
    damage: Vec<Rectangle>,
    full: bool,
    frames: u64,
}

impl V3dDesktop {
    #[cfg(target_os = "r9")]
    pub(super) fn try_open(width: u32, height: u32) -> Option<Self> {
        use std::path::Path;
        use r9_gpui::NamespaceV3dDevice;

        let mut last_err = None;
        for prefix in ["/dev/gpu", "#G"] {
            match NamespaceV3dDevice::open(Path::new(prefix)) {
                Ok(device) => match V3dPresenter::new(Box::new(device), width, height) {
                    Ok(presenter) => {
                        let info = presenter.device_info();
                        let mode = if info.back_gpu_va.is_some() {
                            "double-buffered"
                        } else {
                            "single-buffered"
                        };
                        eprintln!(
                            "rio: v3d 4.2 hardware presenter active ({}x{} {mode} via {prefix}/v3d)",
                            info.width, info.height
                        );
                        crate::timing::mark("rio-v3d-ready");
                        return Some(Self::with_presenter(presenter));
                    }
                    Err(err) => {
                        eprintln!("rio: v3d init via {prefix}/v3d failed: {err}");
                        return None;
                    }
                },
                Err(PresenterError::NoGpu) => {}
                Err(err) => last_err = Some((prefix, err)),
            }
        }
        if let Some((prefix, err)) = last_err {
            eprintln!("rio: v3d probe via {prefix}/v3d failed: {err}");
        } else {
            eprintln!("rio: v3d unavailable on /dev/gpu and #G; using /dev/draw software presenter");
        }
        None
    }

    #[cfg(not(target_os = "r9"))]
    pub(super) fn try_open(_width: u32, _height: u32) -> Option<Self> {
        None
    }

    #[allow(dead_code)]
    pub(super) fn with_presenter(presenter: V3dPresenter) -> Self {
        Self {
            presenter,
            snapshot: None,
            cursor: None,
            cursor_tile: None,
            gui_cache: HashMap::new(),
            font_epoch: 1,
            font_metrics: (0, 0),
            damage: Vec::new(),
            full: true,
            frames: 0,
        }
    }

    pub(super) fn invalidate(&mut self, rect: Rectangle) {
        self.damage.push(rect);
    }

    #[allow(dead_code)]
    pub(super) fn invalidate_all(&mut self) {
        self.full = true;
    }

    pub(super) fn resize(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
        self.presenter.resize(width, height)?;
        self.full = true;
        Ok(())
    }

    #[allow(dead_code)]
    pub(super) fn frames(&self) -> u64 {
        self.frames
    }

    pub(super) fn present<S: AssetSource>(
        &mut self,
        renderer: &mut SceneRenderer<S>,
        desk: &WindowedDesktop,
        gui: &dyn GuiPixels,
        at: Point,
    ) -> Result<Option<PresentedFrame>, PresenterError> {
        let screen = desk.wm.screen();
        let snap = SceneSnapshot::of(desk, renderer.backdrop_serial(), &|id| gui.has(id));
        let damaged_rects: Vec<Rectangle> = match &self.snapshot {
            Some(old) if !self.full => match old.damage(&snap) {
                Some(mut found) => {
                    found.append(&mut self.damage);
                    found
                }
                None => {
                    self.damage.clear();
                    vec![screen]
                }
            },
            _ => {
                self.damage.clear();
                vec![screen]
            }
        };
        let full = self.full;
        self.full = false;

        let (origin, pointer) = match window_cursor(desk, at) {
            Some(found) => found,
            None => (at, renderer.pointer(&desk.style.theme).clone()),
        };
        let moved = self
            .cursor
            .as_ref()
            .is_none_or(|(old, image)| *old != origin || image.pixels != pointer.pixels);

        if damaged_rects.is_empty() && !moved && !full {
            self.snapshot = Some(snap);
            return Ok(None);
        }

        // Invalidate the monochrome glyph atlas if font metrics changed (config reload).
        let cell = desk.style.cell;
        let metrics = (cell.width, cell.height);
        if self.font_metrics != metrics {
            self.presenter.atlas_mut().clear_plane(AtlasKind::Monochrome);
            self.font_epoch = self.font_epoch.wrapping_add(1).max(1);
            self.font_metrics = metrics;
        }

        // Prune closed GUI windows from the polychrome cache.
        self.gui_cache.retain(|&id, _| snap.windows.iter().any(|w| w.id == id && w.live_gui));

        // Update any new, resized, or damaged GUI windows in the polychrome atlas.
        let mut reset_happened = false;
        for w in snap.windows.iter().filter(|w| w.live_gui) {
            let Some(publish) = desk.geometry(w.id).and_then(|g| g.publish()) else { continue };
            let needs_upload = full
                || reset_happened
                || self.gui_cache.get(&w.id).is_none_or(|c| c.rect != publish)
                || damaged_rects.iter().any(|d| d.intersect(publish).is_some());
            if needs_upload
                && let Some(rgba) = gui.read_rgba(w.id, publish)
            {
                if self.upload_gui_window(w.id, publish, &rgba) {
                    reset_happened = true;
                }
            }
        }
        if reset_happened {
            for w in snap.windows.iter().filter(|w| w.live_gui) {
                if self.gui_cache.contains_key(&w.id) {
                    continue;
                }
                let Some(publish) = desk.geometry(w.id).and_then(|g| g.publish()) else { continue };
                if let Some(rgba) = gui.read_rgba(w.id, publish) {
                    let _ = self.upload_gui_window(w.id, publish, &rgba);
                }
            }
        }

        // Update pointer cursor tile in the polychrome atlas if its pixels changed.
        let cursor_tile = self.ensure_cursor_tile(&pointer);

        // Build the complete V3D scene.
        let theme = &desk.style.theme;
        let mut scene = Scene::new(screen);
        scene.background = to_draw_color(r9_desktop_config::Rgba { a: 0xFF, ..theme.desktop });

        for w in &snap.windows {
            let Some(geom) = desk.geometry(w.id) else { continue };
            let focused = w.focused;
            let opacity = desk.style.opacity(focused);

            if let Some(spec) = desk.style.resolved.shadow.as_ref()
                && let Some(shadow) = make_shadow(geom.outer(), spec)
            {
                scene.push(ScenePrimitive::Shadow(shadow));
            }

            if geom.has_border() {
                let border_color = to_draw_color(theme.border(focused));
                for strip in geom.border_strips().into_iter().filter(|r| !r.is_empty()) {
                    scene.push(ScenePrimitive::Quad(Quad::new(strip, border_color)));
                }
            }

            let bg_rgba = theme.window_background(focused);
            let bg_color = to_draw_color(r9_desktop_config::Rgba {
                a: scale_alpha(bg_rgba.a, opacity),
                ..bg_rgba
            });

            if w.live_gui {
                if let Some(publish) = geom.publish() {
                    for margin in subtract(geom.inner(), publish) {
                        if !margin.is_empty() {
                            scene.push(ScenePrimitive::Quad(Quad::new(margin, bg_color)));
                        }
                    }
                    if let Some(cached) = self.gui_cache.get(&w.id) {
                        let alpha = (opacity.min(100) as f32) / 100.0;
                        for &(tile_rect, _, tile) in &cached.tiles {
                            let mut sprite = PolychromeSprite::new(tile_rect, tile);
                            sprite.clip = publish;
                            sprite.opacity = alpha;
                            scene.push(ScenePrimitive::PolychromeSprite(sprite));
                        }
                    } else {
                        scene.push(ScenePrimitive::Quad(Quad::new(publish, bg_color)));
                    }
                } else if !geom.inner().is_empty() {
                    scene.push(ScenePrimitive::Quad(Quad::new(geom.inner(), bg_color)));
                }
            } else {
                if !geom.inner().is_empty() {
                    scene.push(ScenePrimitive::Quad(Quad::new(geom.inner(), bg_color)));
                }
                if let Some(term) = desk.terms.get(&w.id).filter(|t| !t.gui_active) {
                    let mut font = renderer.font_mut();
                    self.emit_terminal(&mut scene, desk, geom, focused, term, &mut font);
                }
            }
        }

        // Sweep / drag outline overlay.
        if let Some(rect) = desk.sweep_frame() {
            emit_frame_outline(&mut scene, rect, 2, to_draw_color(theme.sweep));
        }

        // Context menu overlay.
        if let Some(menu) = &desk.menu {
            let mut font = renderer.font_mut();
            let shadow = desk.style.resolved.shadow.as_ref();
            self.emit_menu(&mut scene, theme, menu, shadow, &mut font);
        }

        // Pointer cursor on top.
        if let Some(tile) = cursor_tile {
            let bounds = Rectangle::from_coords(
                origin.x,
                origin.y,
                origin.x + pointer.width as i32,
                origin.y + pointer.height as i32,
            );
            let mut sprite = PolychromeSprite::new(bounds, tile);
            sprite.clip = screen;
            scene.push(ScenePrimitive::PolychromeSprite(sprite));
        }

        let presented = self.presenter.render(&scene)?;
        if self.frames == 0 {
            crate::timing::mark("rio-first-hardware-frame");
        }
        self.frames += 1;
        self.cursor = Some((origin, pointer));
        self.snapshot = Some(snap);
        Ok(Some(presented))
    }

    fn emit_terminal(
        &mut self,
        scene: &mut Scene,
        desk: &WindowedDesktop,
        geom: WindowGeometry,
        focused: bool,
        term: &super::TermWindow,
        font: &mut ShellFont,
    ) {
        let theme = &desk.style.theme;
        let sb = geom.scroll();
        if !sb.is_empty() {
            scene.push(ScenePrimitive::Quad(Quad::new(sb, to_draw_color(theme.scroll_bg))));
        }
        if let Some(rule) = geom.scroll_rule() {
            scene.push(ScenePrimitive::Quad(Quad::new(rule, to_draw_color(theme.scroll_rule))));
        }
        let layout = ConsoleLayout::new(geom.text(), desk.style.cell);
        let text = term.wrapped(&layout);
        let back = layout.clamp_scroll(text.len(), term.scrollback);
        if let Some(thumb) = layout.thumb(sb, text.len(), back) {
            scene.push(ScenePrimitive::Quad(Quad::new(thumb, to_draw_color(theme.scroll_thumb))));
        }

        let clip = geom.text();
        let selection = term.shell.selection(term).filter(|s| !s.is_empty());
        let base_fg = super::px(theme.window_fg);
        let base_bg = super::px(theme.window_background(focused));
        let (sel_fg, sel_bg) = (super::px(theme.selection_fg), super::px(theme.selection_bg));
        let history_len = term.transcript.lines.len();

        for (n, i) in layout.visible(text.len(), back).enumerate() {
            let row = &text.rows[i];
            let at = layout.row_origin(n);
            let selected = selection.and_then(|s| s.row_span(row));
            let plain = if row.line < history_len {
                term.transcript.styled_line(row.line).is_none_or(StyledRow::is_plain)
            } else {
                term.transcript.styled_partial().is_plain()
            };
            if selected.is_none() && plain {
                self.emit_shell_text(scene, clip, at.x, at.y, &row.text, px_to_color(base_fg), false, font);
                continue;
            }
            let underline_y = at.y + (layout.glyph_height - 2).max(0);
            for (start, end, style) in row_style_runs(term, row) {
                let mut cuts = vec![start, end];
                if let Some(sel) = &selected {
                    if sel.start > start && sel.start < end {
                        cuts.push(sel.start);
                    }
                    if sel.end > start && sel.end < end {
                        cuts.push(sel.end);
                    }
                }
                cuts.sort_unstable();
                cuts.dedup();
                for pair in cuts.windows(2) {
                    let (a, b) = (pair[0], pair[1]);
                    if a >= b {
                        continue;
                    }
                    let is_selected =
                        selected.as_ref().is_some_and(|sel| a >= sel.start && b <= sel.end);
                    let piece = &row.text[a..b];
                    let cells_before = row.text[..a].chars().count() as i32;
                    let x0 = at.x + cells_before * layout.cell_width;
                    let x1 = x0 + piece.chars().count() as i32 * layout.cell_width;
                    let (fg, bg) = if is_selected {
                        (sel_fg, sel_bg)
                    } else {
                        let fg = style.fg.map_or(base_fg, style_color_px);
                        let bg = style.bg.map_or(base_bg, style_color_px);
                        if style.reverse { (bg, fg) } else { (fg, bg) }
                    };
                    let fg = if style.dim && !is_selected { bg.lerp(fg, 0.5) } else { fg };
                    let paint_bg = is_selected || style.bg.is_some() || style.reverse;
                    if paint_bg {
                        let cell_rect = Rectangle::from_coords(x0, at.y, x1, at.y + layout.pitch);
                        let mut q = Quad::new(cell_rect, px_to_color(bg));
                        q.clip = clip;
                        scene.push(ScenePrimitive::Quad(q));
                    }
                    self.emit_shell_text(scene, clip, x0, at.y, piece, px_to_color(fg), style.bold, font);
                    if style.underline {
                        let ul = Rectangle::from_coords(x0, underline_y, x1, underline_y.saturating_add(1));
                        let mut q = Quad::new(ul, px_to_color(fg));
                        q.clip = clip;
                        scene.push(ScenePrimitive::Quad(q));
                    }
                }
            }
        }

        if focused
            && term.transcript.cursor_visible()
            && back == 0
            && let Some(caret) = layout.caret_rect(&text, back)
        {
            let mut q = Quad::new(caret, to_draw_color(theme.caret));
            q.clip = clip;
            scene.push(ScenePrimitive::Quad(q));
        }
    }

    fn emit_shell_text(
        &mut self,
        scene: &mut Scene,
        clip: Rectangle,
        x: i32,
        y: i32,
        text: &str,
        color: Color,
        bold: bool,
        font: &mut ShellFont,
    ) {
        let cell_w = font.metrics().width;
        let mut cx = x;
        for ch in text.chars() {
            if ch != ' ' {
                if let Some(tile) = self.ensure_shell_glyph(ch, bold, font) {
                    let bounds = Rectangle::from_coords(
                        cx,
                        y,
                        cx + tile.rect.width as i32,
                        y + tile.rect.height as i32,
                    );
                    let mut sprite = MonochromeSprite::new(bounds, tile, color);
                    sprite.clip = clip;
                    scene.push(ScenePrimitive::MonochromeSprite(sprite));
                }
            }
            cx = cx.saturating_add(cell_w);
        }
    }

    fn ensure_shell_glyph(&mut self, ch: char, bold: bool, font: &mut ShellFont) -> Option<AtlasTile> {
        let key = GlyphKey::new(self.font_epoch, ch as u32, u16::from(bold), AtlasKind::Monochrome);
        if let Some(tile) = self.presenter.atlas_mut().tile(&key) {
            return Some(tile);
        }
        let mask = font.mask(ch);
        let (w, h) = (mask.width, mask.height);
        if w == 0 || h == 0 {
            return None;
        }
        let owned;
        let pixels: &[u8] = if bold {
            let mut smeared = mask.coverage.clone();
            for row in 0..h as usize {
                let base = row * w as usize;
                for col in (1..w as usize).rev() {
                    smeared[base + col] = smeared[base + col].max(smeared[base + col - 1]);
                }
            }
            owned = smeared;
            &owned
        } else {
            &mask.coverage
        };
        match self.presenter.atlas_mut().insert(key, w, h, pixels) {
            Ok(tile) => Some(tile),
            Err(AtlasError::Exhausted) => {
                self.presenter.atlas_mut().clear_plane(AtlasKind::Monochrome);
                self.presenter.atlas_mut().insert(key, w, h, pixels).ok()
            }
            Err(_) => None,
        }
    }

    fn emit_menu(
        &mut self,
        scene: &mut Scene,
        theme: &crate::theme::Theme,
        menu: &super::ContextMenu,
        shadow: Option<&ShadowSpec>,
        font: &mut ShellFont,
    ) {
        let mr = menu.rect();
        if let Some(spec) = shadow
            && let Some(shadow) = make_shadow(mr, spec)
        {
            scene.push(ScenePrimitive::Shadow(shadow));
        }
        scene.push(ScenePrimitive::Quad(Quad::new(mr, to_draw_color(theme.menu_bg))));
        emit_frame_outline(scene, mr, 2, to_draw_color(theme.menu_border));
        let metrics = font.metrics();
        let use_shell_font = !font.is_builtin() && metrics.height <= MENU_ITEM_H;
        let step_w = if use_shell_font { metrics.width.max(1) } else { SMALL_CHAR_W };
        let max_chars = ((mr.dx() - 16) / step_w).max(1) as usize;
        for (idx, item) in menu.items.iter().enumerate() {
            let iy = mr.min.y + 2 + idx as i32 * MENU_ITEM_H;
            let hovered = menu.hovered == Some(idx);
            if hovered {
                let row = Rectangle::from_coords(mr.min.x + 2, iy, mr.max.x - 2, iy + MENU_ITEM_H);
                scene.push(ScenePrimitive::Quad(Quad::new(row, to_draw_color(theme.menu_hover))));
            }
            let fg = to_draw_color(if hovered { theme.menu_hover_text } else { theme.menu_text });
            let label: String = item.label.chars().take(max_chars).collect();
            if use_shell_font {
                let ty = iy + ((MENU_ITEM_H - metrics.height) / 2).max(1);
                self.emit_shell_text(scene, mr, mr.min.x + 8, ty, &label, fg, false, font);
            } else {
                let mut cx = mr.min.x + 8;
                for ch in label.chars() {
                    if ch != ' '
                        && let Some(tile) = self.ensure_menu_glyph(ch)
                    {
                        let bounds = Rectangle::from_coords(cx, iy + 7, cx + 5, iy + 14);
                        let mut sprite = MonochromeSprite::new(bounds, tile, fg);
                        sprite.clip = mr;
                        scene.push(ScenePrimitive::MonochromeSprite(sprite));
                    }
                    cx += SMALL_CHAR_W;
                }
            }
        }
    }

    fn ensure_menu_glyph(&mut self, ch: char) -> Option<AtlasTile> {
        let key = GlyphKey::new(MENU_FONT_ID, ch as u32, 1, AtlasKind::Monochrome);
        if let Some(tile) = self.presenter.atlas_mut().tile(&key) {
            return Some(tile);
        }
        let rows = glyph_rows(ch);
        let mut cov = [0u8; 35];
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits >> (4 - rx)) & 1 != 0 {
                    cov[ry * 5 + rx] = 255;
                }
            }
        }
        match self.presenter.atlas_mut().insert(key, 5, 7, &cov) {
            Ok(tile) => Some(tile),
            Err(AtlasError::Exhausted) => {
                self.presenter.atlas_mut().clear_plane(AtlasKind::Monochrome);
                self.presenter.atlas_mut().insert(key, 5, 7, &cov).ok()
            }
            Err(_) => None,
        }
    }

    fn ensure_cursor_tile(&mut self, pointer: &Image) -> Option<AtlasTile> {
        let (w, h) = (pointer.width, pointer.height);
        if w == 0 || h == 0 {
            return None;
        }
        let mut bytes = Vec::with_capacity((w * h * 4) as usize);
        for p in &pointer.pixels {
            bytes.extend_from_slice(&[p.r, p.g, p.b, p.a]);
        }
        if let Some((cw, ch, key, tile, prev)) = &mut self.cursor_tile
            && *cw == w
            && *ch == h
        {
            if *prev == bytes {
                return Some(*tile);
            }
            if let Ok(updated) = self.presenter.atlas_mut().update(*key, &bytes) {
                *prev = bytes;
                *tile = updated;
                return Some(updated);
            }
        }
        let key = GlyphKey::new(CURSOR_FONT_ID, (w << 16) | (h & 0xFFFF), 0, AtlasKind::Polychrome);
        match self.presenter.atlas_mut().insert(key, w, h, &bytes) {
            Ok(tile) => {
                self.cursor_tile = Some((w, h, key, tile, bytes));
                Some(tile)
            }
            Err(AtlasError::Exhausted) => {
                self.reset_polychrome();
                let tile = self.presenter.atlas_mut().insert(key, w, h, &bytes).ok()?;
                self.cursor_tile = Some((w, h, key, tile, bytes));
                Some(tile)
            }
            Err(_) => None,
        }
    }

    fn reset_polychrome(&mut self) {
        self.presenter.atlas_mut().clear_plane(AtlasKind::Polychrome);
        self.gui_cache.clear();
        self.cursor_tile = None;
    }

    fn upload_gui_window(&mut self, win_id: WinId, rect: Rectangle, rgba: &[u8]) -> bool {
        let w = rect.dx().max(0) as u32;
        let h = rect.dy().max(0) as u32;
        if w == 0 || h == 0 || rgba.len() != (w as usize * h as usize * 4) {
            return false;
        }
        // Fast path: same geometry -> overwrite existing tiles in-place.
        if let Some(cached) = self.gui_cache.get(&win_id)
            && cached.rect == rect
        {
            let mut ok = true;
            for &(tile_rect, key, _) in &cached.tiles {
                let sub = extract_subrect(rgba, w, rect, tile_rect);
                if self.presenter.atlas_mut().update(key, &sub).is_err() {
                    ok = false;
                    break;
                }
            }
            if ok {
                return false;
            }
        }
        // Allocate (or reallocate) shelf-packed tiles <= 512x512.
        let mut did_reset = false;
        for attempt in 0..2 {
            let mut tiles = Vec::new();
            let mut exhausted = false;
            let mut tile_idx = 0u16;
            let mut y = rect.min.y;
            while y < rect.max.y {
                let y1 = (y + GUI_TILE_MAX as i32).min(rect.max.y);
                let mut x = rect.min.x;
                while x < rect.max.x {
                    let x1 = (x + GUI_TILE_MAX as i32).min(rect.max.x);
                    let sub_rect = Rectangle::from_coords(x, y, x1, y1);
                    let tw = (x1 - x) as u32;
                    let th = (y1 - y) as u32;
                    let sub = extract_subrect(rgba, w, rect, sub_rect);
                    // Encode dimensions into glyph_id so resized windows never collide.
                    let key = GlyphKey::new(
                        GUI_FONT_BASE.wrapping_add(win_id),
                        (tw << 16) | (th & 0xFFFF),
                        tile_idx,
                        AtlasKind::Polychrome,
                    );
                    let res = if self.presenter.atlas_mut().tile(&key).is_some() {
                        self.presenter.atlas_mut().update(key, &sub)
                    } else {
                        self.presenter.atlas_mut().insert(key, tw, th, &sub)
                    };
                    match res {
                        Ok(tile) => tiles.push((sub_rect, key, tile)),
                        Err(AtlasError::Exhausted) => {
                            exhausted = true;
                            break;
                        }
                        Err(_) => return did_reset,
                    }
                    tile_idx = tile_idx.wrapping_add(1);
                    x = x1;
                }
                if exhausted {
                    break;
                }
                y = y1;
            }
            if !exhausted {
                self.gui_cache.insert(win_id, CachedGui { rect, tiles });
                return did_reset;
            }
            if attempt == 0 {
                self.reset_polychrome();
                did_reset = true;
            }
        }
        did_reset
    }
}

fn extract_subrect(rgba: &[u8], full_w: u32, full_rect: Rectangle, sub: Rectangle) -> Vec<u8> {
    let tw = (sub.dx() as usize) * 4;
    let th = sub.dy() as usize;
    let mut out = Vec::with_capacity(tw * th);
    let sx = (sub.min.x - full_rect.min.x) as usize * 4;
    let stride = full_w as usize * 4;
    for row in 0..th {
        let sy = (sub.min.y - full_rect.min.y) as usize + row;
        let start = sy * stride + sx;
        out.extend_from_slice(&rgba[start..start + tw]);
    }
    out
}

fn px_to_color(p: Px) -> Color {
    Color::rgba(p.r, p.g, p.b, p.a)
}

fn emit_frame_outline(scene: &mut Scene, rect: Rectangle, thickness: i32, color: Color) {
    let t = thickness.max(1);
    let strips = [
        Rectangle::from_coords(rect.min.x, rect.min.y, rect.max.x, (rect.min.y + t).min(rect.max.y)),
        Rectangle::from_coords(rect.min.x, (rect.max.y - t).max(rect.min.y), rect.max.x, rect.max.y),
        Rectangle::from_coords(rect.min.x, rect.min.y, (rect.min.x + t).min(rect.max.x), rect.max.y),
        Rectangle::from_coords((rect.max.x - t).max(rect.min.x), rect.min.y, rect.max.x, rect.max.y),
    ];
    for s in strips {
        if !s.is_empty() {
            scene.push(ScenePrimitive::Quad(Quad::new(s, color)));
        }
    }
}

fn make_shadow(window: Rectangle, spec: &ShadowSpec) -> Option<Shadow> {
    let clip = shadow_extent(window, spec)?;
    let spread = i32::try_from(spec.spread).ok()?;
    let bounds = Rectangle::from_coords(
        window.min.x.checked_sub(spread)?.checked_add(spec.offset_x)?,
        window.min.y.checked_sub(spread)?.checked_add(spec.offset_y)?,
        window.max.x.checked_add(spread)?.checked_add(spec.offset_x)?,
        window.max.y.checked_add(spread)?.checked_add(spec.offset_y)?,
    );
    let mut shadow = Shadow::new(bounds, to_draw_color(spec.color), spec.radius as f32);
    shadow.clip = clip;
    Some(shadow)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use r9_gpui::{PresenterError, V3dBo, V3dDevice, V3dDeviceInfo, V3dPresenter, V3dSubmit};

    use super::*;
    use crate::desktop::{FsAssets, LaunchPlan, PreparedStyle, WindowedDesktop};

    struct MockV3dState {
        next_id: u32,
        next_va: u32,
        bos: HashMap<u32, Vec<u8>>,
        submits: u32,
        flips: u32,
    }

    struct MockV3d(Rc<RefCell<MockV3dState>>);

    impl V3dDevice for MockV3d {
        fn info(&mut self) -> Result<V3dDeviceInfo, PresenterError> {
            Ok(V3dDeviceInfo {
                width: 800,
                height: 600,
                pitch: 800 * 4,
                front_gpu_va: 0x1000_0000,
                back_gpu_va: Some(0x1020_0000),
            })
        }

        fn alloc_bo(&mut self, size: u32, _align: u32) -> Result<V3dBo, PresenterError> {
            let mut s = self.0.borrow_mut();
            let id = s.next_id;
            s.next_id += 1;
            let len = size.div_ceil(4096) * 4096;
            let va = s.next_va;
            s.next_va += len;
            s.bos.insert(id, vec![0u8; len as usize]);
            Ok(V3dBo { id, gpu_va: va, size: len })
        }

        fn free_bo(&mut self, bo: &V3dBo) -> Result<(), PresenterError> {
            self.0.borrow_mut().bos.remove(&bo.id);
            Ok(())
        }

        fn write_bo(&mut self, bo: &V3dBo, offset: u32, data: &[u8]) -> Result<(), PresenterError> {
            let mut s = self.0.borrow_mut();
            let buf = s.bos.get_mut(&bo.id).unwrap();
            buf[offset as usize..offset as usize + data.len()].copy_from_slice(data);
            Ok(())
        }

        fn read_bo(&mut self, bo: &V3dBo, offset: u32, out: &mut [u8]) -> Result<(), PresenterError> {
            let s = self.0.borrow();
            let buf = s.bos.get(&bo.id).unwrap();
            out.copy_from_slice(&buf[offset as usize..offset as usize + out.len()]);
            Ok(())
        }

        fn submit(&mut self, _submit: &V3dSubmit) -> Result<u64, PresenterError> {
            let mut s = self.0.borrow_mut();
            s.submits += 1;
            Ok(u64::from(s.submits))
        }

        fn wait_fence(&mut self, _fence: u64) -> Result<(), PresenterError> {
            Ok(())
        }

        fn flip(&mut self, _back: bool) -> Result<(), PresenterError> {
            self.0.borrow_mut().flips += 1;
            Ok(())
        }
    }

    struct MockGui(HashMap<WinId, Vec<u8>>);

    impl GuiPixels for MockGui {
        fn has(&self, win: WinId) -> bool {
            self.0.contains_key(&win)
        }

        fn read_rgba(&self, win: WinId, _rect: Rectangle) -> Option<Vec<u8>> {
            self.0.get(&win).cloned()
        }
    }

    #[test]
    fn v3d_desktop_renders_terminal_and_gui_and_skips_idle_frames() {
        let state = Rc::new(RefCell::new(MockV3dState {
            next_id: 1,
            next_va: 0x0010_0000,
            bos: HashMap::new(),
            submits: 0,
            flips: 0,
        }));
        let presenter = V3dPresenter::new(Box::new(MockV3d(state.clone())), 800, 600).unwrap();
        let mut v3d = V3dDesktop::with_presenter(presenter);

        let screen = Rectangle::from_coords(0, 0, 800, 600);
        let resolved = r9_desktop_config::ResolvedDesktop::default();
        let PreparedStyle { style, font, .. } =
            super::super::prepare_style_with(&resolved, &r9_draw::fontfile::StdFontSource, &FsAssets, Some((800, 600)));
        let (mut desk, win) = WindowedDesktop::for_launch(screen, style, &LaunchPlan::default());
        if let Some(id) = win {
            desk.apply_shell_output(id, "hello v3d\n");
        }
        let mut renderer = SceneRenderer::new(FsAssets, font, &desk.style.theme);
        let gui = MockGui(HashMap::new());

        let first = v3d.present(&mut renderer, &desk, &gui, Point::new(40, 40)).unwrap();
        assert!(first.is_some());
        assert!(first.unwrap().draw_calls > 0);
        assert_eq!(state.borrow().submits, 1);

        // Idle frame: nothing changed, cursor unchanged -> zero GPU submits.
        let idle = v3d.present(&mut renderer, &desk, &gui, Point::new(40, 40)).unwrap();
        assert!(idle.is_none());
        assert_eq!(state.borrow().submits, 1);

        // Cursor move triggers a second hardware frame and page flip.
        let moved = v3d.present(&mut renderer, &desk, &gui, Point::new(60, 50)).unwrap();
        assert!(moved.is_some());
        assert_eq!(state.borrow().submits, 2);
        assert_eq!(state.borrow().flips, 1);
    }
}
