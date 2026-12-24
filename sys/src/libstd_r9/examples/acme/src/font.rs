//! acme's fixed-cell text face: a Plan 9 `.font` read through
//! [`r9_draw::fontfile`], or the builtin 5×7 face doubled into a 12×16 cell.
//! Glyphs are kept as horizontal ink runs so the scene can paint them as fills.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use r9_desktop_config::FontSpec;
use r9_draw::fontfile::{FontAssetSource, FontError, FontFace, FontLoadOptions, StdFontSource};
use r9_gpui::theme::Theme;

/// Harvey acme's fixed font, then fixed faces shipped in `/lib/font`.
pub const DEFAULT_FONTS: [&str; 3] = [
    "/lib/font/bit/lucm/unicode.9.font",
    "/lib/font/bit/fixed/unicode.7x13.font",
    "/lib/font/bit/fixed/unicode.6x13.font",
];

const BUILTIN_SCALE: i32 = 2;
const BUILTIN_W: i32 = 6 * BUILTIN_SCALE;
const BUILTIN_H: i32 = 8 * BUILTIN_SCALE;
const MAX_CELL: i32 = 256;
const INK: u8 = 0x80;

/// One horizontal ink run: row `y` and columns `x0..x1` from the cell's top left.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct GlyphRun {
    pub y: i32,
    pub x0: i32,
    pub x1: i32,
}

/// A fixed-cell face.
pub struct AcmeFont {
    face: Option<RefCell<FontFace>>,
    width: i32,
    height: i32,
    ascent: i32,
    runs: RefCell<HashMap<char, Rc<[GlyphRun]>>>,
}

impl fmt::Debug for AcmeFont {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcmeFont")
            .field("name", &self.name())
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

impl AcmeFont {
    /// The builtin face.
    pub fn builtin() -> Self {
        Self {
            face: None,
            width: BUILTIN_W,
            height: BUILTIN_H,
            ascent: 7 * BUILTIN_SCALE,
            runs: RefCell::new(HashMap::new()),
        }
    }

    /// Load a fixed-pitch Plan 9 `.font`.
    pub fn load(path: &str, source: &dyn FontAssetSource) -> Result<Self, FontError> {
        let source = FirstMatch { inner: source, font: path };
        let options = FontLoadOptions { require_fixed_pitch: false, ..FontLoadOptions::default() };
        let face = FontFace::load(path, &source, options)?;
        // The cell is the width of `0`, as Harvey's tab stops are.
        let width = face.metrics('0').map_or(face.advance(), |m| m.advance);
        if width <= 0 || face.height() <= 0 || face.ascent() <= 0 {
            return Err(FontError::NoGlyphs);
        }
        Ok(Self {
            width: width.min(MAX_CELL),
            height: face.height().min(MAX_CELL),
            ascent: face.ascent().min(MAX_CELL),
            face: Some(RefCell::new(face)),
            runs: RefCell::new(HashMap::new()),
        })
    }

    /// `-f font` when given, else the first loadable default, else builtin.
    pub fn open(explicit: Option<&str>) -> (Self, Option<String>) {
        let mut warning = None;
        if let Some(path) = explicit {
            match Self::load(path, &StdFontSource) {
                Ok(font) => return (font, None),
                Err(err) => warning = Some(format!("font {path}: {err}; using default")),
            }
        }
        for path in DEFAULT_FONTS {
            if let Ok(font) = Self::load(path, &StdFontSource) {
                return (font, warning);
            }
        }
        (Self::builtin(), warning)
    }

    /// The face for `theme`: an explicit `-f` override wins; a `Plan9` theme
    /// font loads its `.font` path; other sources retain the default/builtin
    /// face chosen by [`Self::open`].
    pub fn for_theme(theme: &Theme, explicit: Option<&str>) -> (Self, Option<String>) {
        if explicit.is_some() {
            return Self::open(explicit);
        }
        match &theme.font {
            FontSpec::Plan9 { path, .. } => Self::load_or_default(path),
            FontSpec::Builtin { .. } | FontSpec::Ttf { .. } => Self::open(None),
        }
    }

    fn load_or_default(path: &str) -> (Self, Option<String>) {
        match Self::load(path, &StdFontSource) {
            Ok(font) => (font, None),
            Err(err) => {
                let (font, _) = Self::open(None);
                (font, Some(format!("font {path}: {err}; using default")))
            }
        }
    }

    pub fn name(&self) -> String {
        self.face.as_ref().map_or_else(|| String::from("*builtin*"), |f| f.borrow().name().into())
    }

    /// The cell advance.
    pub fn width(&self) -> i32 {
        self.width
    }

    /// The line height.
    pub fn height(&self) -> i32 {
        self.height
    }

    pub fn ascent(&self) -> i32 {
        self.ascent
    }

    /// The ink runs of `ch` inside one cell; empty for blanks.
    pub fn runs(&self, ch: char) -> Rc<[GlyphRun]> {
        if let Some(hit) = self.runs.borrow().get(&ch) {
            return hit.clone();
        }
        let runs: Rc<[GlyphRun]> = match &self.face {
            None => builtin_runs(ch).into(),
            Some(face) => self.face_runs(&mut face.borrow_mut(), ch).into(),
        };
        let mut cache = self.runs.borrow_mut();
        if cache.len() >= 4096 {
            cache.clear();
        }
        cache.insert(ch, runs.clone());
        runs
    }

    fn face_runs(&self, face: &mut FontFace, ch: char) -> Vec<GlyphRun> {
        if ch.is_whitespace() {
            return Vec::new();
        }
        let Some(bitmap) = face.glyph(ch).or_else(|| face.glyph('\u{FFFD}')) else {
            return box_runs(self.width, self.height, self.ascent);
        };
        let m = bitmap.metrics;
        let mut out = Vec::new();
        for row in 0..m.height() {
            let y = self.ascent + m.top + row as i32;
            if !(0..self.height).contains(&y) {
                continue;
            }
            let mut start = None;
            for col in 0..=m.width {
                let on = col < m.width && bitmap.coverage_at(col, row) >= INK;
                let x = m.left + col as i32;
                match (on, start) {
                    (true, None) => start = Some(x),
                    (false, Some(x0)) => {
                        let (x0, x1) = (x0.max(0), x.min(self.width));
                        if x0 < x1 {
                            out.push(GlyphRun { y, x0, x1 });
                        }
                        start = None;
                    }
                    _ => {}
                }
            }
        }
        out
    }
}

// libdraw takes the first range holding a rune; `fontfile` wants ranges that
// do not overlap, so later ranges lose what earlier ones already cover.
struct FirstMatch<'a> {
    inner: &'a dyn FontAssetSource,
    font: &'a str,
}

impl FontAssetSource for FirstMatch<'_> {
    fn read_bounded(&self, path: &str, limit: usize) -> std::io::Result<Vec<u8>> {
        let bytes = self.inner.read_bounded(path, limit)?;
        if path != self.font {
            return Ok(bytes);
        }
        Ok(first_match_ranges(&String::from_utf8_lossy(&bytes)).map_or(bytes, String::into_bytes))
    }
}

fn parse_num(word: &str) -> Option<u32> {
    if let Some(hex) = word.strip_prefix("0x").or_else(|| word.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else if word.len() > 1 && word.starts_with('0') {
        u32::from_str_radix(&word[1..], 8).ok()
    } else {
        word.parse().ok()
    }
}

/// Rewrite `.font` text so each rune keeps only its first range.
pub fn first_match_ranges(text: &str) -> Option<String> {
    let mut words = text.split_whitespace().peekable();
    let height = words.next()?;
    let ascent = words.next()?;
    let mut out = format!("{height} {ascent}\n");
    let mut taken: Vec<(u32, u32)> = Vec::new();
    while let Some(min) = words.next() {
        let (min, max) = (parse_num(min)?, parse_num(words.next()?)?);
        let mut offset = 0;
        if let Some(n) = words.peek().and_then(|w| parse_num(w)) {
            offset = n;
            words.next();
        }
        let file = words.next()?;
        let mut pieces = vec![(min, max)];
        for &(a, b) in &taken {
            pieces = pieces
                .into_iter()
                .flat_map(|(lo, hi)| {
                    let mut keep = Vec::new();
                    if lo < a {
                        keep.push((lo, hi.min(a - 1)));
                    }
                    if hi > b {
                        keep.push((lo.max(b + 1), hi));
                    }
                    if hi < a || lo > b {
                        keep = vec![(lo, hi)];
                    }
                    keep
                })
                .collect();
        }
        for (lo, hi) in pieces {
            out.push_str(&format!("0x{lo:X} 0x{hi:X} {} {file}\n", offset + (lo - min)));
        }
        taken.push((min, max));
    }
    Some(out)
}

fn box_runs(width: i32, height: i32, ascent: i32) -> Vec<GlyphRun> {
    let (x0, x1) = (1, (width - 1).max(2));
    let (top, bottom) = ((ascent * 3 / 10).max(0), ascent.min(height));
    let mut out = vec![GlyphRun { y: top, x0, x1 }];
    for y in top + 1..bottom - 1 {
        out.push(GlyphRun { y, x0, x1: x0 + 1 });
        out.push(GlyphRun { y, x0: x1 - 1, x1 });
    }
    out.push(GlyphRun { y: bottom - 1, x0, x1 });
    out
}

fn builtin_runs(ch: char) -> Vec<GlyphRun> {
    if ch.is_whitespace() {
        return Vec::new();
    }
    let Some(rows) = glyph_rows(ch) else {
        return box_runs(BUILTIN_W, BUILTIN_H, 7 * BUILTIN_SCALE);
    };
    let mut out = Vec::new();
    for (row, bits) in rows.iter().enumerate() {
        let mut col = 0;
        while col < 5 {
            if bits & (0x10 >> col) == 0 {
                col += 1;
                continue;
            }
            let start = col;
            while col < 5 && bits & (0x10 >> col) != 0 {
                col += 1;
            }
            for dy in 0..BUILTIN_SCALE {
                out.push(GlyphRun {
                    y: BUILTIN_SCALE * (row as i32) + dy + 1,
                    x0: BUILTIN_SCALE * (start + 1),
                    x1: BUILTIN_SCALE * (col + 1),
                });
            }
        }
    }
    out.sort_by_key(|run| (run.y, run.x0));
    out
}

/// Builtin 5×7 rows, bit 4 the leftmost column.
fn glyph_rows(ch: char) -> Option<[u8; 7]> {
    Some(match ch {
        'a' => [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F],
        'b' => [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x1E],
        'c' => [0x00, 0x00, 0x0E, 0x11, 0x10, 0x11, 0x0E],
        'd' => [0x01, 0x01, 0x0F, 0x11, 0x11, 0x11, 0x0F],
        'e' => [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0E],
        'f' => [0x06, 0x08, 0x1E, 0x08, 0x08, 0x08, 0x08],
        'g' => [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'h' => [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'i' => [0x04, 0x00, 0x0C, 0x04, 0x04, 0x04, 0x0E],
        'j' => [0x02, 0x00, 0x06, 0x02, 0x02, 0x12, 0x0C],
        'k' => [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
        'l' => [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'm' => [0x00, 0x00, 0x1A, 0x15, 0x15, 0x15, 0x15],
        'n' => [0x00, 0x00, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'o' => [0x00, 0x00, 0x0E, 0x11, 0x11, 0x11, 0x0E],
        'p' => [0x00, 0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10],
        'q' => [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x01],
        'r' => [0x00, 0x00, 0x16, 0x19, 0x10, 0x10, 0x10],
        's' => [0x00, 0x00, 0x0F, 0x10, 0x0E, 0x01, 0x1E],
        't' => [0x08, 0x08, 0x1E, 0x08, 0x08, 0x08, 0x06],
        'u' => [0x00, 0x00, 0x11, 0x11, 0x11, 0x13, 0x0D],
        'v' => [0x00, 0x00, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'w' => [0x00, 0x00, 0x11, 0x11, 0x15, 0x15, 0x0A],
        'x' => [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11],
        'y' => [0x00, 0x11, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'z' => [0x00, 0x00, 0x1F, 0x02, 0x04, 0x08, 0x1F],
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
        '{' => [0x06, 0x04, 0x04, 0x08, 0x04, 0x04, 0x06],
        '}' => [0x0C, 0x04, 0x04, 0x02, 0x04, 0x04, 0x0C],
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
        _ => return None,
    })
}
