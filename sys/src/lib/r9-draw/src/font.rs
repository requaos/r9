//! Subfont metrics and glyph measurements from Plan 9 `font(2)`.

use crate::geom::{Point, Rectangle};

/// One glyph's horizontal advance and ink bounds.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Glyph {
    /// Distance from this glyph's origin to the next glyph's origin.
    pub advance: i32,
    /// The ink rectangle relative to the glyph origin.
    pub bounds: Rectangle,
    /// The left side bearing.
    pub left: i32,
}

/// A Plan 9 `Fontchar`: one glyph's column in the subfont image plus its
/// ink rows, left bearing and advance.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Fontchar {
    pub x: i32,
    pub top: u8,
    pub bottom: u8,
    pub left: i8,
    pub width: u8,
}

/// A uniformly spaced set of glyphs at one size.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Subfont {
    pub name: String,
    pub height: i32,
    pub ascent: i32,
    pub width: i32,
    pub chars: Vec<Fontchar>,
    pub glyphs: Vec<Glyph>,
}

impl Subfont {
    /// Build a subfont with an explicit per-glyph advance table.
    pub fn new(name: impl Into<String>, height: i32, ascent: i32, advances: &[i32]) -> Self {
        let mut chars = Vec::with_capacity(advances.len() + 1);
        let mut x = 0;
        let bottom = height.clamp(0, u8::MAX as i32) as u8;
        for advance in advances {
            let width = (*advance).clamp(0, u8::MAX as i32) as u8;
            chars.push(Fontchar { x, top: 0, bottom, left: 0, width });
            x += *advance;
        }
        chars.push(Fontchar { x, ..Fontchar::default() });
        let glyphs = advances
            .iter()
            .map(|advance| Glyph {
                advance: *advance,
                bounds: Rectangle::from_coords(0, 0, *advance, height),
                left: 0,
            })
            .collect();
        Self {
            name: name.into(),
            height,
            ascent,
            width: advances.iter().copied().max().unwrap_or(0),
            chars,
            glyphs,
        }
    }

    /// A monospaced subfont.
    pub fn mono(name: impl Into<String>, width: i32, height: i32, ascent: i32) -> Self {
        Self { name: name.into(), height, ascent, width, chars: Vec::new(), glyphs: Vec::new() }
    }

    /// The advance of a glyph index.
    pub fn advance(&self, index: usize) -> i32 {
        if let Some(glyph) = self.glyphs.get(index) {
            return glyph.advance;
        }
        if let (Some(left), Some(right)) = (self.chars.get(index), self.chars.get(index + 1)) {
            return right.x - left.x;
        }
        self.width
    }

    /// The glyph metric, falling back to the uniform cell.
    pub fn glyph(&self, index: usize) -> Glyph {
        self.glyphs.get(index).copied().unwrap_or(Glyph {
            advance: self.width,
            bounds: Rectangle::from_coords(0, 0, self.width, self.height),
            left: 0,
        })
    }
}

/// A font is a stack of subfonts sharing a line height and ascent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Font {
    pub name: String,
    pub height: i32,
    pub ascent: i32,
    pub width: i32,
    pub subfonts: Vec<Subfont>,
}

impl Font {
    /// The conventional Plan 9 terminal cell: 8 wide, 16 high, 12 above the
    /// baseline.
    pub fn builtin_8x16() -> Self {
        Self::mono("r9.8x16", 8, 16, 12)
    }

    /// A monospaced font.
    pub fn mono(name: impl Into<String>, width: i32, height: i32, ascent: i32) -> Self {
        let name = name.into();
        Self {
            subfonts: vec![Subfont::mono(name.clone(), width, height, ascent)],
            name,
            height,
            ascent,
            width,
        }
    }

    /// The advance of one rune.
    pub fn rune_width(&self, ch: char) -> i32 {
        let index = ch as usize;
        self.subfonts
            .iter()
            .find(|subfont| subfont.advance(index) != subfont.width)
            .map_or(self.width, |subfont| subfont.advance(index))
    }

    /// The advance of a UTF-8 string; invalid bytes count as one cell each.
    pub fn string_width(&self, text: &str) -> i32 {
        text.chars().map(|ch| self.rune_width(ch)).sum()
    }

    /// The advance of a byte string decoded as UTF-8, with replacement cells.
    pub fn bytes_width(&self, bytes: &[u8]) -> i32 {
        match std::str::from_utf8(bytes) {
            Ok(text) => self.string_width(text),
            Err(err) => {
                let valid = err.valid_up_to();
                let rest = bytes.len() - valid;
                self.string_width(&String::from_utf8_lossy(&bytes[..valid]))
                    + rest as i32 * self.width
            }
        }
    }

    /// The glyph metric for a rune.
    pub fn glyph(&self, ch: char) -> Glyph {
        let index = ch as usize;
        for subfont in &self.subfonts {
            if let Some(glyph) = subfont.glyphs.get(index) {
                return *glyph;
            }
        }
        Glyph {
            advance: self.width,
            bounds: Rectangle::from_coords(0, self.ascent - self.height, self.width, self.ascent),
            left: 0,
        }
    }

    /// The line height.
    #[inline]
    pub fn line_height(&self) -> i32 {
        self.height
    }

    /// The baseline origin for a glyph cell.
    pub fn baseline(&self, top_left: Point) -> Point {
        Point::new(top_left.x, top_left.y + self.ascent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_metrics_measure_utf8_and_bytes() {
        let font = Font::builtin_8x16();
        assert_eq!(font.rune_width('a'), 8);
        assert_eq!(font.string_width("abc"), 24);
        assert_eq!(font.string_width("→"), 8);
        assert_eq!(font.bytes_width("abc".as_bytes()), 24);
        assert_eq!(font.bytes_width(&[0xFF, 0xFE]), 16);
        assert_eq!(font.baseline(Point::new(10, 20)), Point::new(10, 32));
        assert_eq!(font.height, 16);
    }

    #[test]
    fn per_glyph_advances_and_fontchars() {
        let sub = Subfont::new("prop", 13, 10, &[4, 6, 8]);
        assert_eq!(sub.advance(0), 4);
        assert_eq!(sub.advance(1), 6);
        assert_eq!(sub.advance(99), 8);
        let xs: Vec<i32> = sub.chars.iter().map(|c| c.x).collect();
        assert_eq!(xs, vec![0, 4, 10, 18]);
        assert_eq!(sub.chars[1], Fontchar { x: 4, top: 0, bottom: 13, left: 0, width: 6 });
        assert_eq!(sub.chars[3], Fontchar { x: 18, ..Fontchar::default() });
        assert_eq!(sub.glyph(1).bounds, Rectangle::from_coords(0, 0, 6, 13));
    }
}
