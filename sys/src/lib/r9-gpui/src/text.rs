#![forbid(unsafe_code)]

//! Shared text painter for `r9-gpui` scenes.
//!
//! `r9-gpui::scene` has no standalone text primitive: text is a
//! [`MonochromeSprite`] per glyph backed by [`GlyphAtlas`].  This module owns
//! a reloadable [`UiFont`] plus its cached font key, invalidates glyph/atlas
//! generations when the theme font changes, and derives all cell metrics from
//! the loaded face and `FontSpec`.  It never stores secret text in scene
//! primitives.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use r9_desktop_config::{FontSpec, ResolvedDesktop};
use r9_draw::{Color, Rectangle};
use r9_font::UiFont;

use crate::atlas::{AtlasError, AtlasKind, AtlasTile, GlyphAtlas, GlyphKey, SharedGlyphAtlas};
use crate::scene::{MonochromeSprite, Scene, ScenePrimitive};
use crate::theme::Theme;

pub const GLYPH_W: i32 = 5;
pub const GLYPH_H: i32 = 7;
pub const CELL_W: i32 = 8;
pub const CELL_H: i32 = 14;

/// A monochrome glyph cache that emits real [`MonochromeSprite`] primitives
/// and remembers the visible text painted in the current frame.  When the
/// configured TTF face (`r9-font`) is present, glyphs rasterize into one cell;
/// otherwise the builtin 5x7 table is the fallback.
pub struct TextPainter {
    atlas: SharedGlyphAtlas,
    font_id: Cell<u32>,
    font: RefCell<Rc<UiFont>>,
    font_key: RefCell<Option<FontSpec>>,
    glyphs: RefCell<HashMap<(u32, char, i32), (AtlasTile, Vec<u8>, i32, i32)>>,
    log: RefCell<Vec<String>>,
}

impl TextPainter {
    pub fn new() -> Self {
        Self::from_font(
            GlyphAtlas::shared_with_size(1, 2, 1024, 1024),
            Rc::new(UiFont::load_active()),
            None,
        )
    }

    pub fn with_atlas(atlas: GlyphAtlas) -> Self {
        Self::from_font(Rc::new(RefCell::new(atlas)), Rc::new(UiFont::load_active()), None)
    }

    /// Build a painter around an owned font.  The next `ensure_font` or
    /// `set_resolved_font` call with a different spec replaces it.
    pub fn with_font(atlas: GlyphAtlas, font: Rc<UiFont>) -> Self {
        Self::from_font(Rc::new(RefCell::new(atlas)), font, None)
    }

    /// Share the presenter's atlas handle so rasterized glyphs upload into the
    /// presenter's GPU atlas.
    pub fn with_shared_atlas(atlas: SharedGlyphAtlas) -> Self {
        Self::from_font(atlas, Rc::new(UiFont::load_active()), None)
    }

    pub fn with_shared_atlas_and_font(atlas: SharedGlyphAtlas, font: Rc<UiFont>) -> Self {
        Self::from_font(atlas, font, None)
    }

    pub fn shared_atlas(&self) -> SharedGlyphAtlas {
        Rc::clone(&self.atlas)
    }

    fn from_font(atlas: SharedGlyphAtlas, font: Rc<UiFont>, key: Option<FontSpec>) -> Self {
        Self {
            atlas,
            font_id: Cell::new(1),
            font: RefCell::new(font),
            font_key: RefCell::new(key),
            glyphs: RefCell::new(HashMap::new()),
            log: RefCell::new(Vec::new()),
        }
    }

    /// Rebuild the font only when `theme.font` differs from the cached key.
    /// On change the glyph cache is cleared, the monochrome atlas plane is
    /// reset and the generation (`GlyphKey.font_id`) is bumped so old atlas
    /// tiles cannot collide.
    pub fn ensure_font(&self, theme: &Theme) {
        if self.font_key.borrow().as_ref() == Some(&theme.font) {
            return;
        }
        self.install_font(Rc::new(UiFont::from_font_spec(&theme.font)), Some(theme.font.clone()));
    }

    /// Rebuild the font from a resolved desktop configuration.
    pub fn set_resolved_font(&self, resolved: &ResolvedDesktop) {
        if self.font_key.borrow().as_ref() == Some(&resolved.font) {
            return;
        }
        self.install_font(
            Rc::new(UiFont::from_font_spec(&resolved.font)),
            Some(resolved.font.clone()),
        );
    }

    /// Rebuild the font from a `FontSpec`.
    pub fn set_font_spec(&self, spec: &FontSpec) {
        if self.font_key.borrow().as_ref() == Some(spec) {
            return;
        }
        self.install_font(Rc::new(UiFont::from_font_spec(spec)), Some(spec.clone()));
    }

    /// Replace the font unconditionally (no spec key).
    pub fn set_font(&self, font: Rc<UiFont>) {
        self.install_font(font, None);
    }

    fn install_font(&self, font: Rc<UiFont>, key: Option<FontSpec>) {
        *self.font.borrow_mut() = font;
        *self.font_key.borrow_mut() = key;
        let next = self.font_id.get().wrapping_add(1).max(1);
        self.font_id.set(next);
        self.glyphs.borrow_mut().clear();
        self.atlas.borrow_mut().clear_plane(AtlasKind::Monochrome);
    }

    pub fn atlas_mut(&self) -> std::cell::RefMut<'_, GlyphAtlas> {
        self.atlas.borrow_mut()
    }

    /// The active font generation (`GlyphKey.font_id`).
    pub fn font_generation(&self) -> u32 {
        self.font_id.get()
    }

    /// The cached font key, when the font was set from a `FontSpec`.
    pub fn font_key(&self) -> Option<FontSpec> {
        self.font_key.borrow().clone()
    }

    pub fn font(&self) -> Rc<UiFont> {
        Rc::clone(&self.font.borrow())
    }

    pub fn font_diagnostic(&self) -> Option<String> {
        self.font.borrow().diagnostic().map(str::to_owned)
    }

    pub fn begin_frame(&self) {
        self.log.borrow_mut().clear();
    }

    /// Every string painted since the last `begin_frame`, one per draw call.
    pub fn painted_lines(&self) -> Vec<String> {
        self.log.borrow().clone()
    }

    pub fn visible_text(&self) -> String {
        self.log.borrow().join("\n")
    }

    pub fn atlas_pending(&self) -> usize {
        self.atlas.borrow().pending_len()
    }

    pub fn atlas_len(&self) -> usize {
        self.atlas.borrow().len()
    }

    pub fn atlas_stats(&self) -> crate::atlas::AtlasStats {
        self.atlas.borrow().stats()
    }

    /// Advance width of one glyph cell at `scale`.
    pub fn cell_width(&self, scale: i32) -> i32 {
        self.font.borrow().cell_width(scale)
    }

    /// Line height of one text row at `scale`.
    pub fn cell_height(&self, scale: i32) -> i32 {
        self.font.borrow().cell_height(scale)
    }

    pub fn text_width(&self, text: &str, scale: i32) -> i32 {
        self.font.borrow().text_width(text, scale)
    }

    /// Row pitch including configured line spacing.
    pub fn line_height(&self, scale: i32) -> i32 {
        self.font.borrow().line_height(scale)
    }

    pub fn truncate_to_width(&self, text: &str, max_width: i32, scale: i32) -> String {
        self.font.borrow().truncate_to_width(text, max_width, scale)
    }

    /// Static default cell width (legacy 5x7 grid, used by tests and layout
    /// code that has no painter yet).
    pub fn default_cell_width(scale: i32) -> i32 {
        match scale.max(1) {
            1 => CELL_W,
            2 => 11,
            s => CELL_W + (s - 1) * 3,
        }
    }

    /// Static default cell height.
    pub fn default_cell_height(scale: i32) -> i32 {
        match scale.max(1) {
            1 => CELL_H,
            2 => 19,
            s => CELL_H + (s - 1) * 5,
        }
    }

    pub fn default_text_width(text: &str, scale: i32) -> i32 {
        text.chars().count() as i32 * Self::default_cell_width(scale)
    }

    pub fn default_line_height(scale: i32) -> i32 {
        Self::default_cell_height(scale)
    }

    pub fn default_truncate_to_width(text: &str, max_width: i32, scale: i32) -> String {
        let cell = Self::default_cell_width(scale);
        let max_chars = (max_width / cell).max(0) as usize;
        if text.chars().count() <= max_chars {
            return text.to_owned();
        }
        if max_chars <= 1 {
            return "…".chars().take(max_chars).collect();
        }
        let mut out: String = text.chars().take(max_chars - 1).collect();
        out.push('…');
        out
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &self,
        scene: &mut Scene,
        clip: Rectangle,
        x: i32,
        y: i32,
        text: &str,
        color: Color,
        scale: i32,
    ) -> i32 {
        let scale = scale.max(1);
        let cell_w = self.cell_width(scale);
        let cell_h = self.cell_height(scale);
        let mut visible = String::new();
        let mut cx = x;
        for ch in text.chars() {
            if cx >= clip.max.x {
                break;
            }
            if cx + cell_w <= clip.min.x {
                cx += cell_w;
                visible.push(ch);
                continue;
            }
            if ch != ' '
                && ch != '\n'
                && let Some((tile, mask, gw, gh)) = self.glyph_tile(ch, scale)
            {
                let bounds = Rectangle::from_coords(
                    cx,
                    y,
                    (cx + gw).min(clip.max.x),
                    (y + gh).min(clip.max.y),
                );
                if !bounds.is_empty() {
                    let mut sprite = MonochromeSprite::new(bounds, tile, color).with_mask(mask);
                    sprite.clip = clip;
                    scene.push(ScenePrimitive::MonochromeSprite(sprite));
                }
            }
            visible.push(ch);
            cx = cx.saturating_add(cell_w);
        }
        if cx > clip.min.x && y + cell_h > clip.min.y && y < clip.max.y {
            self.log.borrow_mut().push(visible);
        }
        cx
    }

    /// Draw text clipped to `rect`, padding vertically into the cell.
    pub fn draw_in_rect(
        &self,
        scene: &mut Scene,
        rect: Rectangle,
        text: &str,
        color: Color,
        scale: i32,
        pad_x: i32,
    ) -> i32 {
        self.draw_in_rect_clipped(scene, rect, rect, text, color, scale, pad_x)
    }

    /// Draw text laid out in `rect` but painted only inside `clip`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_in_rect_clipped(
        &self,
        scene: &mut Scene,
        rect: Rectangle,
        clip: Rectangle,
        text: &str,
        color: Color,
        scale: i32,
        pad_x: i32,
    ) -> i32 {
        let scale = scale.max(1);
        if rect.is_empty() {
            return rect.min.x;
        }
        let Some(clip) = rect.intersect(clip) else { return rect.min.x };
        let text = self.truncate_to_width(text, rect.dx() - pad_x * 2, scale);
        let cell_h = self.cell_height(scale);
        let y = rect.min.y + ((rect.dy() - cell_h) / 2).max(0);
        self.draw_text(scene, clip, rect.min.x + pad_x, y, &text, color, scale)
    }

    pub fn draw_wrapped(
        &self,
        scene: &mut Scene,
        rect: Rectangle,
        text: &str,
        color: Color,
        scale: i32,
        pad_x: i32,
    ) {
        self.draw_wrapped_clipped(scene, rect, rect, text, color, scale, pad_x)
    }

    /// Wrap text in `rect` but paint only inside `clip`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_wrapped_clipped(
        &self,
        scene: &mut Scene,
        rect: Rectangle,
        clip: Rectangle,
        text: &str,
        color: Color,
        scale: i32,
        pad_x: i32,
    ) {
        let scale = scale.max(1);
        let line_h = self.line_height(scale);
        let max_chars = ((rect.dx() - pad_x * 2) / self.cell_width(scale)).max(1) as usize;
        let mut y = rect.min.y;
        for line in wrap_text(text, max_chars) {
            if y + line_h > rect.max.y {
                break;
            }
            let row = Rectangle::from_coords(rect.min.x, y, rect.max.x, y + line_h);
            if let Some(visible) = row.intersect(clip) {
                self.draw_text(scene, visible, rect.min.x + pad_x, y, &line, color, scale);
            }
            y += line_h;
        }
    }

    fn glyph_tile(&self, ch: char, scale: i32) -> Option<(AtlasTile, Vec<u8>, i32, i32)> {
        let generation = self.font_id.get();
        let cache_key = (generation, ch, scale);
        let cached = self.glyphs.borrow().get(&cache_key).cloned();
        if let Some((tile, mask, gw, gh)) = cached {
            let key = GlyphKey::new(generation, ch as u32, scale as u16, AtlasKind::Monochrome);
            let current = self.atlas.borrow().tile(&key);
            match current {
                Some(current) if current == tile => return Some((tile, mask, gw, gh)),
                Some(current) => {
                    self.glyphs
                        .borrow_mut()
                        .insert(cache_key, (current, mask.clone(), gw, gh));
                    return Some((current, mask, gw, gh));
                }
                None => {
                    self.glyphs.borrow_mut().remove(&cache_key);
                }
            }
        }
        let font = self.font.borrow().clone();
        let key = GlyphKey::new(generation, ch as u32, scale as u16, AtlasKind::Monochrome);
        if font.has_ttf() {
            let w = self.cell_width(scale).max(1) as u32;
            let h = self.cell_height(scale).max(1) as u32;
            let mut coverage = vec![0u8; (w * h) as usize];
            let px = font.px_for_scale(scale);
            let mut buf = [0u8; 4];
            let text = ch.encode_utf8(&mut buf);
            let rendered = font.draw_alpha(0, 0, px, text, |x, y, a| {
                if x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h {
                    let idx = (y as usize) * (w as usize) + x as usize;
                    if a > coverage[idx] {
                        coverage[idx] = a;
                    }
                }
            });
            if rendered.is_some() {
                return self.store_glyph(generation, ch, scale, key, w, h, coverage);
            }
        }
        let rows = glyph_rows(ch);
        let w = (GLYPH_W as u32) * scale as u32;
        let h = (GLYPH_H as u32) * scale as u32;
        let mut coverage = vec![0u8; (w * h) as usize];
        let s = scale as usize;
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..GLYPH_W as usize {
                if (bits >> (4 - rx)) & 1 == 0 {
                    continue;
                }
                for sy in 0..s {
                    for sx in 0..s {
                        let px = rx * s + sx;
                        let py = ry * s + sy;
                        coverage[py * w as usize + px] = 255;
                    }
                }
            }
        }
        self.store_glyph(generation, ch, scale, key, w, h, coverage)
    }

    #[allow(clippy::too_many_arguments)]
    fn store_glyph(
        &self,
        generation: u32,
        ch: char,
        scale: i32,
        key: GlyphKey,
        w: u32,
        h: u32,
        coverage: Vec<u8>,
    ) -> Option<(AtlasTile, Vec<u8>, i32, i32)> {
        let mut atlas = self.atlas.borrow_mut();
        let tile = match atlas.tile(&key) {
            Some(tile) => tile,
            None => match atlas.insert(key, w, h, &coverage) {
                Ok(tile) => tile,
                Err(AtlasError::Exhausted) => {
                    atlas.clear_plane(AtlasKind::Monochrome);
                    self.glyphs.borrow_mut().clear();
                    atlas.insert(key, w, h, &coverage).ok()?
                }
                Err(_) => return None,
            },
        };
        let gw = w as i32;
        let gh = h as i32;
        self.glyphs.borrow_mut().insert((generation, ch, scale), (tile, coverage.clone(), gw, gh));
        Some((tile, coverage, gw, gh))
    }
}

impl Default for TextPainter {
    fn default() -> Self {
        Self::new()
    }
}

/// Wrap `text` at word boundaries into lines of at most `max_chars`.
pub fn wrap_text(text: &str, max_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(1);
    let mut out = Vec::new();
    for paragraph in text.split('\n') {
        if paragraph.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if word.chars().count() > max_chars {
                if !line.is_empty() {
                    out.push(std::mem::take(&mut line));
                }
                let mut chunk = String::new();
                for ch in word.chars() {
                    if chunk.chars().count() >= max_chars {
                        out.push(std::mem::take(&mut chunk));
                    }
                    chunk.push(ch);
                }
                if !chunk.is_empty() {
                    line = chunk;
                }
                continue;
            }
            let next_len =
                line.chars().count() + usize::from(!line.is_empty()) + word.chars().count();
            if next_len > max_chars && !line.is_empty() {
                out.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        if !line.is_empty() {
            out.push(line);
        }
    }
    out
}

/// The builtin 5x7 mask table (same face as the `rio`/`guitools` fallback).
pub fn glyph_rows(ch: char) -> [u8; 7] {
    if ch.is_whitespace() {
        return [0; 7];
    }
    match ch {
        'a' => return [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F],
        'b' => return [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x1E],
        'c' => return [0x00, 0x00, 0x0E, 0x11, 0x10, 0x11, 0x0E],
        'd' => return [0x01, 0x01, 0x0F, 0x11, 0x11, 0x11, 0x0F],
        'e' => return [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0E],
        'f' => return [0x06, 0x08, 0x1E, 0x08, 0x08, 0x08, 0x08],
        'g' => return [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'h' => return [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'i' => return [0x04, 0x00, 0x0C, 0x04, 0x04, 0x04, 0x0E],
        'j' => return [0x02, 0x00, 0x06, 0x02, 0x02, 0x12, 0x0C],
        'k' => return [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
        'l' => return [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'm' => return [0x00, 0x00, 0x1A, 0x15, 0x15, 0x15, 0x15],
        'n' => return [0x00, 0x00, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'o' => return [0x00, 0x00, 0x0E, 0x11, 0x11, 0x11, 0x0E],
        'p' => return [0x00, 0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10],
        'q' => return [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x01],
        'r' => return [0x00, 0x00, 0x16, 0x19, 0x10, 0x10, 0x10],
        's' => return [0x00, 0x00, 0x0F, 0x10, 0x0E, 0x01, 0x1E],
        't' => return [0x08, 0x08, 0x1E, 0x08, 0x08, 0x08, 0x06],
        'u' => return [0x00, 0x00, 0x11, 0x11, 0x11, 0x13, 0x0D],
        'v' => return [0x00, 0x00, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'w' => return [0x00, 0x00, 0x11, 0x11, 0x15, 0x15, 0x0A],
        'x' => return [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11],
        'y' => return [0x00, 0x11, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'z' => return [0x00, 0x00, 0x1F, 0x02, 0x04, 0x08, 0x1F],
        _ => {}
    }
    let upper = ch.to_ascii_uppercase();
    match upper {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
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
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x0C, 0x04, 0x08],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        ';' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x04, 0x08],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '\\' => [0x10, 0x08, 0x08, 0x04, 0x02, 0x02, 0x01],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '{' => [0x02, 0x04, 0x04, 0x08, 0x04, 0x04, 0x02],
        '}' => [0x08, 0x04, 0x04, 0x02, 0x04, 0x04, 0x08],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '*' => [0x00, 0x0A, 0x04, 0x1F, 0x04, 0x0A, 0x00],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
        '\'' => [0x04, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
        '"' => [0x0A, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '$' => [0x04, 0x0F, 0x14, 0x0E, 0x05, 0x1E, 0x04],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '&' => [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        '>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
        '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        '@' => [0x0E, 0x11, 0x01, 0x0D, 0x15, 0x15, 0x0E],
        '^' => [0x04, 0x0A, 0x11, 0x00, 0x00, 0x00, 0x00],
        '`' => [0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00],
        '~' => [0x00, 0x00, 0x08, 0x15, 0x02, 0x00, 0x00],
        '…' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        _ => [0x00, 0x0E, 0x01, 0x06, 0x04, 0x00, 0x04],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_keeps_words_and_splits_long_tokens() {
        assert_eq!(wrap_text("hello world", 6), vec!["hello", "world"]);
        assert_eq!(wrap_text("abcdef", 3), vec!["abc", "def"]);
        assert_eq!(wrap_text("a\n\nb", 5), vec!["a", "", "b"]);
    }

    #[test]
    fn default_helpers_match_legacy_grid() {
        assert_eq!(TextPainter::default_cell_width(1), CELL_W);
        assert_eq!(TextPainter::default_cell_height(1), CELL_H);
        assert_eq!(TextPainter::default_cell_width(2), 11);
        assert_eq!(TextPainter::default_cell_height(2), 19);
        assert_eq!(TextPainter::default_text_width("abc", 1), 24);
        assert_eq!(TextPainter::default_truncate_to_width("abcdef", 24, 1), "ab…");
    }
}
