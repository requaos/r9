#![forbid(unsafe_code)]

//! Small text widget helper for `r9-gpui` scenes.
//!
//! `r9-gpui::scene` has no standalone text primitive: text is a
//! [`MonochromeSprite`] per glyph backed by the existing [`GlyphAtlas`].
//! This module keeps that plumbing in one place, with a builtin 5x7 mask
//! table matching the fallback face used by `rio`/`guitools`, and never
//! stores secret text in scene primitives.

use std::cell::RefCell;
use std::fmt;

use r9_draw::{Color, Rectangle};
use r9_gpui::atlas::{AtlasError, AtlasKind, AtlasTile, GlyphAtlas, GlyphKey};
use r9_gpui::scene::{MonochromeSprite, Scene, ScenePrimitive};

pub const GLYPH_W: i32 = 5;
pub const GLYPH_H: i32 = 7;
pub const CELL_W: i32 = 6;
pub const CELL_H: i32 = 10;

/// A secret that is redacted by `Debug`/`Display` and zeroed on drop.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct SecretString {
    bytes: Vec<u8>,
}

impl SecretString {
    pub fn new(text: impl AsRef<str>) -> Self {
        Self { bytes: text.as_ref().as_bytes().to_vec() }
    }

    /// Explicit access for sealing into a vault/controller; never log this.
    pub fn expose_secret(&self) -> &str {
        std::str::from_utf8(&self.bytes).unwrap_or("")
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn char_len(&self) -> usize {
        self.expose_secret().chars().count()
    }

    pub fn masked(&self) -> String {
        "*".repeat(self.char_len())
    }

    pub fn clear(&mut self) {
        self.bytes.fill(0);
        self.bytes.clear();
    }

    pub fn set(&mut self, text: &str) {
        self.bytes.fill(0);
        self.bytes.clear();
        self.bytes.extend_from_slice(text.as_bytes());
    }

    pub fn insert_char(&mut self, char_index: usize, ch: char) {
        let text = self.expose_secret().to_owned();
        let byte_at = byte_index(&text, char_index);
        let mut updated = String::with_capacity(text.len() + ch.len_utf8());
        updated.push_str(&text[..byte_at]);
        updated.push(ch);
        updated.push_str(&text[byte_at..]);
        self.set(&updated);
    }

    pub fn backspace(&mut self, char_index: usize) -> usize {
        if char_index == 0 {
            return 0;
        }
        let text = self.expose_secret().to_owned();
        let start = byte_index(&text, char_index - 1);
        let end = byte_index(&text, char_index);
        let mut updated = String::with_capacity(text.len());
        updated.push_str(&text[..start]);
        updated.push_str(&text[end..]);
        self.set(&updated);
        char_index - 1
    }

    pub fn delete(&mut self, char_index: usize) -> usize {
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
        self.set(&updated);
        char_index
    }

    pub fn equals(&self, other: &str) -> bool {
        self.expose_secret() == other
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretString(<redacted, {} chars>)", self.char_len())
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.masked())
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.bytes.fill(0);
    }
}

fn byte_index(text: &str, char_index: usize) -> usize {
    text.char_indices().nth(char_index).map_or(text.len(), |(index, _)| index)
}

/// A 5x7 monochrome glyph cache that emits real [`MonochromeSprite`]
/// primitives and remembers the visible text painted in the current frame.
pub struct TextPainter {
    atlas: RefCell<GlyphAtlas>,
    font_id: u32,
    log: RefCell<Vec<String>>,
}

impl TextPainter {
    pub fn new() -> Self {
        Self::with_atlas(GlyphAtlas::with_size(1, 2, 1024, 1024))
    }

    pub fn with_atlas(atlas: GlyphAtlas) -> Self {
        Self { atlas: RefCell::new(atlas), font_id: 1, log: RefCell::new(Vec::new()) }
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

    pub fn text_width(text: &str, scale: i32) -> i32 {
        text.chars().count() as i32 * CELL_W * scale.max(1)
    }

    pub fn line_height(scale: i32) -> i32 {
        CELL_H * scale.max(1)
    }

    pub fn truncate_to_width(text: &str, max_width: i32, scale: i32) -> String {
        let cell = CELL_W * scale.max(1);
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
        let cell_w = CELL_W * scale;
        let cell_h = CELL_H * scale;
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
            if ch != ' ' && ch != '\n' {
                if let Some(tile) = self.glyph_tile(ch, scale) {
                    let bounds = Rectangle::from_coords(
                        cx,
                        y,
                        (cx + GLYPH_W * scale).min(clip.max.x),
                        (y + GLYPH_H * scale).min(clip.max.y),
                    );
                    if !bounds.is_empty() {
                        let mut sprite = MonochromeSprite::new(bounds, tile, color);
                        sprite.clip = clip;
                        scene.push(ScenePrimitive::MonochromeSprite(sprite));
                    }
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
        let scale = scale.max(1);
        if rect.is_empty() {
            return rect.min.x;
        }
        let text = Self::truncate_to_width(text, rect.dx() - pad_x * 2, scale);
        let line_h = Self::line_height(scale);
        let y = rect.min.y + ((rect.dy() - line_h) / 2).max(0);
        self.draw_text(scene, rect, rect.min.x + pad_x, y, &text, color, scale)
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
        let scale = scale.max(1);
        let line_h = Self::line_height(scale) + 2;
        let max_chars = ((rect.dx() - pad_x * 2) / (CELL_W * scale)).max(1) as usize;
        let mut y = rect.min.y;
        for line in wrap_text(text, max_chars) {
            if y + line_h > rect.max.y {
                break;
            }
            let row = Rectangle::from_coords(rect.min.x, y, rect.max.x, y + line_h);
            self.draw_text(scene, row, rect.min.x + pad_x, y, &line, color, scale);
            y += line_h;
        }
    }

    fn glyph_tile(&self, ch: char, scale: i32) -> Option<AtlasTile> {
        let key = GlyphKey::new(self.font_id, ch as u32, scale as u16, AtlasKind::Monochrome);
        let mut atlas = self.atlas.borrow_mut();
        if let Some(tile) = atlas.tile(&key) {
            return Some(tile);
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
        let inserted = atlas.insert(key, w, h, &coverage);
        match inserted {
            Ok(tile) => Some(tile),
            Err(AtlasError::Exhausted) => {
                atlas.clear_plane(AtlasKind::Monochrome);
                atlas.insert(key, w, h, &coverage).ok()
            }
            Err(_) => None,
        }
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
    fn secret_redacts_and_zeroes() {
        let mut secret = SecretString::new("hunter2!");
        assert_eq!(secret.masked(), "********");
        assert!(!format!("{secret:?}").contains("hunter2"));
        assert!(!format!("{secret}").contains("hunter2"));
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
        let sprites = scene
            .primitives()
            .iter()
            .filter(|primitive| matches!(primitive, ScenePrimitive::MonochromeSprite(_)))
            .count();
        assert_eq!(sprites, 3);
        assert!(scene.primitives().iter().all(|p| !matches!(p, ScenePrimitive::Quad(_))));
        assert!(painter.visible_text().contains("Aa1"));
        assert!(painter.atlas_pending() > 0);
    }

    fn rectangle_simple() -> r9_draw::Rectangle {
        r9_draw::Rectangle::from_coords(0, 0, 200, 40)
    }
}
