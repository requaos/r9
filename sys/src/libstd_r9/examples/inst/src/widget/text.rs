#![forbid(unsafe_code)]

//! Small text widget helper for `r9-gpui` scenes.
//!
//! `r9-gpui::scene` has no standalone text primitive: text is a
//! [`MonochromeSprite`] per glyph backed by the existing [`GlyphAtlas`].
//! This module keeps that plumbing in one place, with a builtin 5x7 mask
//! table matching the fallback face used by `rio`/`guitools`, and never
//! stores secret text in scene primitives.

use std::cell::RefCell;
use std::collections::HashMap;

use r9_draw::{Color, Rectangle};
use r9_font::UiFont;
use r9_gpui::atlas::{AtlasError, AtlasKind, AtlasTile, GlyphAtlas, GlyphKey};
use r9_gpui::scene::{MonochromeSprite, Scene, ScenePrimitive};

pub const GLYPH_W: i32 = 5;
pub const GLYPH_H: i32 = 7;
pub const CELL_W: i32 = 8;
pub const CELL_H: i32 = 14;

pub use crate::secret::SecretString;

/// UI-side masking/editing helpers over `inst::secret::SecretString`.
/// Committed secrets always live in `WizardCore.secrets`/`NetworkState`;
/// this trait never duplicates storage.
pub trait SecretUiExt {
    fn masked(&self) -> String;
    fn char_len(&self) -> usize;
    fn equals(&self, other: &str) -> bool;
    fn set_secret(&mut self, text: &str);
    fn insert_char(&mut self, char_index: usize, ch: char);
    fn backspace(&mut self, char_index: usize) -> usize;
    fn delete(&mut self, char_index: usize) -> usize;
}

impl SecretUiExt for SecretString {
    fn masked(&self) -> String {
        "*".repeat(self.char_len())
    }

    fn char_len(&self) -> usize {
        self.expose_secret().chars().count()
    }

    fn equals(&self, other: &str) -> bool {
        self.expose_secret() == other
    }

    fn set_secret(&mut self, text: &str) {
        *self = SecretString::new(text);
    }

    fn insert_char(&mut self, char_index: usize, ch: char) {
        let text = self.expose_secret().to_owned();
        let byte_at = byte_index(&text, char_index);
        let mut updated = String::with_capacity(text.len() + ch.len_utf8());
        updated.push_str(&text[..byte_at]);
        updated.push(ch);
        updated.push_str(&text[byte_at..]);
        *self = SecretString::new(updated);
    }

    fn backspace(&mut self, char_index: usize) -> usize {
        if char_index == 0 {
            return 0;
        }
        let text = self.expose_secret().to_owned();
        let start = byte_index(&text, char_index - 1);
        let end = byte_index(&text, char_index);
        let mut updated = String::with_capacity(text.len());
        updated.push_str(&text[..start]);
        updated.push_str(&text[end..]);
        *self = SecretString::new(updated);
        char_index - 1
    }

    fn delete(&mut self, char_index: usize) -> usize {
        let text = self.expose_secret().to_owned();
        let chars = text.chars().count();
        if char_index >= chars {
            return char_index;
        }
        let start = byte_index(&text, char_index);
        let end = byte_index(&text, char_index + 1);
        let mut updated = String::with_capacity(text.len());
        updated.push_str(&text[..start]);
        updated.push_str(&text[end..]);
        *self = SecretString::new(updated);
        char_index
    }
}

fn byte_index(text: &str, char_index: usize) -> usize {
    text.char_indices().nth(char_index).map_or(text.len(), |(index, _)| index)
}

/// A monochrome glyph cache that emits real [`MonochromeSprite`] primitives
/// and remembers the visible text painted in the current frame.  When the
/// configured TTF face (`r9-font`: Hack Nerd Font Mono with lazy DejaVu
/// fallback) is present, glyphs rasterize into one cell; otherwise the
/// builtin 5x7 table is the fallback.
pub struct TextPainter {
    atlas: RefCell<GlyphAtlas>,
    font_id: u32,
    font: &'static UiFont,
    glyphs: RefCell<HashMap<(char, i32), (AtlasTile, Vec<u8>, i32, i32)>>,
    log: RefCell<Vec<String>>,
}

impl TextPainter {
    pub fn new() -> Self {
        Self::with_atlas(GlyphAtlas::with_size(1, 2, 1024, 1024))
    }

    pub fn with_atlas(atlas: GlyphAtlas) -> Self {
        Self::with_font(atlas, UiFont::active())
    }

    pub fn with_font(atlas: GlyphAtlas, font: &'static UiFont) -> Self {
        Self {
            atlas: RefCell::new(atlas),
            font_id: 1,
            font,
            glyphs: RefCell::new(HashMap::new()),
            log: RefCell::new(Vec::new()),
        }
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

    /// Advance width of one glyph cell at `scale`.  The cell is sized for
    /// the configured TTF face (`UiFont::px_for_scale`) rather than the old
    /// 6x10 bitmap grid, so Hack's glyphs are not clipped or squeezed.
    pub fn cell_width(scale: i32) -> i32 {
        match scale.max(1) {
            1 => CELL_W,
            2 => 11,
            s => CELL_W + (s - 1) * 3,
        }
    }

    /// Line height of one text row at `scale`.
    pub fn cell_height(scale: i32) -> i32 {
        match scale.max(1) {
            1 => CELL_H,
            2 => 19,
            s => CELL_H + (s - 1) * 5,
        }
    }

    pub fn text_width(text: &str, scale: i32) -> i32 {
        text.chars().count() as i32 * Self::cell_width(scale)
    }

    pub fn line_height(scale: i32) -> i32 {
        Self::cell_height(scale)
    }

    pub fn truncate_to_width(text: &str, max_width: i32, scale: i32) -> String {
        let cell = Self::cell_width(scale);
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
        let cell_w = Self::cell_width(scale);
        let cell_h = Self::cell_height(scale);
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
        let text = Self::truncate_to_width(text, rect.dx() - pad_x * 2, scale);
        let line_h = Self::line_height(scale);
        let y = rect.min.y + ((rect.dy() - line_h) / 2).max(0);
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
        let line_h = Self::line_height(scale) + 2;
        let max_chars = ((rect.dx() - pad_x * 2) / Self::cell_width(scale)).max(1) as usize;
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
        if let Some((tile, mask, gw, gh)) = self.glyphs.borrow().get(&(ch, scale)).cloned() {
            return Some((tile, mask, gw, gh));
        }
        let key = GlyphKey::new(self.font_id, ch as u32, scale as u16, AtlasKind::Monochrome);
        if self.font.has_ttf() {
            let w = Self::cell_width(scale) as u32;
            let h = Self::cell_height(scale) as u32;
            let mut coverage = vec![0u8; (w * h) as usize];
            let px = self.font.px_for_scale(scale);
            let mut buf = [0u8; 4];
            let text = ch.encode_utf8(&mut buf);
            let rendered = self.font.draw_alpha(0, 0, px, text, |x, y, a| {
                if x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h {
                    let idx = (y as usize) * (w as usize) + x as usize;
                    if a > coverage[idx] {
                        coverage[idx] = a;
                    }
                }
            });
            if rendered.is_some() {
                return self.store_glyph(ch, scale, key, w, h, coverage);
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
        self.store_glyph(ch, scale, key, w, h, coverage)
    }

    fn store_glyph(
        &self,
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
                    atlas.insert(key, w, h, &coverage).ok()?
                }
                Err(_) => return None,
            },
        };
        let gw = w as i32;
        let gh = h as i32;
        self.glyphs.borrow_mut().insert((ch, scale), (tile, coverage.clone(), gw, gh));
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
    fn secret_redacts_and_edits() {
        let mut secret = SecretString::new("hunter2!");
        assert_eq!(secret.masked(), "********");
        assert!(!format!("{secret:?}").contains("hunter2"));
        assert_eq!(secret.expose_secret(), "hunter2!");
        secret.insert_char(0, 'X');
        assert_eq!(secret.expose_secret(), "Xhunter2!");
        assert_eq!(secret.backspace(1), 0);
        assert_eq!(secret.expose_secret(), "hunter2!");
    }

    #[test]
    fn painter_emits_monochrome_sprites_not_placeholder_quads() {
        let painter = TextPainter::new();
        let mut scene = Scene::new(rectangle_simple());
        painter.begin_frame();
        let clip = r9_draw::Rectangle::from_coords(0, 0, 200, 40);
        painter.draw_text(&mut scene, clip, 2, 2, "Aa1", Color::WHITE, 1);
        let sprites: Vec<_> = scene
            .primitives()
            .iter()
            .filter_map(|primitive| match primitive {
                ScenePrimitive::MonochromeSprite(sprite) => Some(sprite),
                _ => None,
            })
            .collect();
        assert_eq!(sprites.len(), 3);
        for sprite in &sprites {
            assert!(sprite.mask.len() >= (GLYPH_W * GLYPH_H) as usize);
            assert!(sprite.mask.iter().any(|&byte| byte != 0), "blank glyph mask");
        }
        assert!(scene.primitives().iter().all(|p| !matches!(p, ScenePrimitive::Quad(_))));
        assert!(painter.visible_text().contains("Aa1"));
        assert!(painter.atlas_pending() > 0);
    }

    #[test]
    fn ttf_painter_uses_cell_masks_and_hack_descenders() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../../xtask/fixtures/fonts/nerd");
        let font: &'static UiFont = Box::leak(Box::new(UiFont::from_paths(
            &[
                format!("{dir}/HackNerdFontMono-Regular.ttf"),
                format!("{dir}/DejaVuSansMNerdFontMono-Regular.ttf"),
            ],
            16.0,
            true,
        )));
        assert!(font.has_ttf(), "Hack Nerd Font Mono fixture did not load");
        let painter = TextPainter::with_font(GlyphAtlas::with_size(1, 2, 1024, 1024), font);
        let mut scene = Scene::new(rectangle_simple());
        painter.begin_frame();
        let clip = r9_draw::Rectangle::from_coords(0, 0, 200, 40);
        painter.draw_text(&mut scene, clip, 2, 2, "pg", Color::WHITE, 1);
        let sprites: Vec<_> = scene
            .primitives()
            .iter()
            .filter_map(|primitive| match primitive {
                ScenePrimitive::MonochromeSprite(sprite) => Some(sprite),
                _ => None,
            })
            .collect();
        assert_eq!(sprites.len(), 2);
        for sprite in &sprites {
            assert_eq!(sprite.mask.len(), (CELL_W * CELL_H) as usize);
            assert!(sprite.mask.iter().any(|&byte| byte != 0), "blank glyph mask");
        }
        let g = &sprites[1];
        let bottom_lit = (8..CELL_H as usize)
            .any(|row| (0..CELL_W as usize).any(|col| g.mask[row * CELL_W as usize + col] != 0));
        assert!(bottom_lit, "g has no descender pixels in the bottom rows");
    }

    fn rectangle_simple() -> r9_draw::Rectangle {
        r9_draw::Rectangle::from_coords(0, 0, 200, 40)
    }
}
