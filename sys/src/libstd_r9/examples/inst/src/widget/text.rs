#![forbid(unsafe_code)]

//! Installer text helpers: secret masking/editing over [`SecretString`] and
//! re-exports of the shared `r9-gpui` text painter and glyph metrics.
//!
//! Text primitives themselves live in `r9_gpui::text`; this module keeps the
//! installer-specific secret UI contract and the historical import path.

pub use crate::secret::SecretString;
pub use r9_gpui::text::{
    CELL_H, CELL_W, GLYPH_H, GLYPH_W, TextPainter, glyph_rows, wrap_text,
};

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

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use r9_draw::{Color, Rectangle};
    use r9_font::UiFont;
    use r9_gpui::atlas::GlyphAtlas;
    use r9_gpui::scene::{Scene, ScenePrimitive};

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
        let clip = Rectangle::from_coords(0, 0, 200, 40);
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
        let font = Rc::new(UiFont::from_paths(
            &[
                format!("{dir}/HackNerdFontMono-Regular.ttf"),
                format!("{dir}/DejaVuSansMNerdFontMono-Regular.ttf"),
            ],
            16.0,
            true,
        ));
        assert!(font.has_ttf(), "Hack Nerd Font Mono fixture did not load");
        let painter = TextPainter::with_font(GlyphAtlas::with_size(1, 2, 1024, 1024), font);
        let cell_w = painter.cell_width(1);
        let cell_h = painter.cell_height(1);
        let mut scene = Scene::new(rectangle_simple());
        painter.begin_frame();
        let clip = Rectangle::from_coords(0, 0, 200, 40);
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
            assert_eq!(sprite.mask.len(), (cell_w * cell_h) as usize);
            assert!(sprite.mask.iter().any(|&byte| byte != 0), "blank glyph mask");
        }
        let g = &sprites[1];
        let bottom_lit = ((cell_h / 2) as usize..cell_h as usize)
            .any(|row| (0..cell_w as usize).any(|col| g.mask[row * cell_w as usize + col] != 0));
        assert!(bottom_lit, "g has no descender pixels in the bottom rows");
    }

    fn rectangle_simple() -> Rectangle {
        Rectangle::from_coords(0, 0, 200, 40)
    }
}
