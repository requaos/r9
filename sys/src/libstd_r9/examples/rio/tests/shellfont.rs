//! Pixel goldens for the rio shell font: builtin scaling, size precedence,
//! antialiasing, bold, Plan 9 faces from generated subfonts and fallbacks.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;

use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::{FontSpec, FontWeight};
use r9_draw::fontfile::FontAssetSource;
use r9_draw::geom::Rectangle;
use rio::effects::Compositor;
use rio::shellfont::{CellMetrics, ShellFont};

#[derive(Default)]
struct MemSource {
    files: HashMap<String, Vec<u8>>,
    reads: RefCell<usize>,
}

impl MemSource {
    fn with(mut self, path: &str, bytes: Vec<u8>) -> Self {
        self.files.insert(path.to_string(), bytes);
        self
    }
}

impl FontAssetSource for MemSource {
    fn read_bounded(&self, path: &str, limit: usize) -> io::Result<Vec<u8>> {
        *self.reads.borrow_mut() += 1;
        let bytes = self.files.get(path).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        Ok(bytes[..bytes.len().min(limit.saturating_add(1))].to_vec())
    }
}

fn field(text: &str) -> Vec<u8> {
    format!("{text:>11} ").into_bytes()
}

/// k1 subfont bytes: image header, packed rows, then count/height/ascent and Fontchars.
fn subfont_k1(rows: &[&str], height: i64, ascent: i64, chars: &[(u16, u8, u8, i8, u8)]) -> Vec<u8> {
    let width = rows[0].len();
    let mut out = field("k1");
    for v in [0, 0, width, rows.len()] {
        out.extend(field(&v.to_string()));
    }
    for row in rows {
        let mut line = vec![0u8; width.div_ceil(8)];
        for (i, b) in row.bytes().enumerate() {
            if b == b'#' {
                line[i / 8] |= 0x80 >> (i % 8);
            }
        }
        out.extend(line);
    }
    for v in [chars.len() as i64 - 1, height, ascent] {
        out.extend(field(&v.to_string()));
    }
    for &(x, top, bottom, left, adv) in chars {
        out.extend_from_slice(&x.to_le_bytes());
        out.extend_from_slice(&[top, bottom, left as u8, adv]);
    }
    out
}

const FACE: &str = "/lib/font/t/t.font";

// 'A' (4 columns, full height, left bearing 1) and 'B' (rows 2..6, no bearing).
fn tiny_subfont() -> Vec<u8> {
    let rows = [
        "####....", "#..#....", "#..###..", "####.##.", "#..#..##", "#..##..#", "#..#....", "........",
    ];
    subfont_k1(&rows, 8, 7, &[(0, 0, 8, 1, 6), (4, 2, 6, 0, 6), (8, 0, 0, 0, 0)])
}

fn face_source() -> MemSource {
    MemSource::default()
        .with(FACE, b"8 7\n0x41 0x42 tiny.k1\n".to_vec())
        .with("/lib/font/t/tiny.k1", tiny_subfont())
}

fn builtin(scale: u32, size: u32, weight: FontWeight, antialias: bool) -> FontSpec {
    FontSpec::Builtin { scale, size, line_spacing: 2, padding: 6, weight, antialias }
}

fn plan9(path: &str, scale: u32, size: u32) -> FontSpec {
    FontSpec::Plan9 {
        path: path.to_string(),
        scale,
        size,
        line_spacing: 1,
        padding: 4,
        weight: FontWeight::Normal,
        antialias: false,
    }
}

fn load(spec: &FontSpec) -> ShellFont {
    let (font, diag) = ShellFont::from_spec(spec, &MemSource::default());
    assert!(diag.is_none(), "{diag:?}");
    font
}

/// Black text on white; `#` full ink, `.` background, `+` partial coverage.
fn render(font: &mut ShellFont, text: &str, w: u32, h: u32) -> Vec<String> {
    let mut img = Image::filled(w, h, Px::WHITE);
    let mut comp = Compositor::new();
    let all = Rectangle::from_coords(0, 0, w as i32, h as i32);
    let mut cv = comp.canvas(&mut img, all);
    font.draw_text(&mut cv, 0, 0, text, Px::BLACK);
    ascii(&img)
}

fn ascii(img: &Image) -> Vec<String> {
    (0..img.height)
        .map(|y| {
            (0..img.width)
                .map(|x| match img.pixel(x, y) {
                    p if p == Px::BLACK => '#',
                    p if p == Px::WHITE => '.',
                    _ => '+',
                })
                .collect()
        })
        .collect()
}

fn expand(golden: &[&str], k: usize) -> Vec<String> {
    golden
        .iter()
        .flat_map(|row| {
            let wide: String = row.chars().flat_map(|c| std::iter::repeat_n(c, k)).collect();
            std::iter::repeat_n(wide, k)
        })
        .collect()
}

const A_1X: [&str; 8] =
    [".###..", "#...#.", "#...#.", "#####.", "#...#.", "#...#.", "#...#.", "......"];

const BOX_1X: [&str; 8] =
    ["#####.", "#...#.", "#...#.", "#...#.", "#...#.", "#...#.", "#####.", "......"];

#[test]
fn defaults_give_twelve_by_eighteen_cells_and_padding_six() {
    let font = load(&builtin(2, 0, FontWeight::Normal, false));
    let m = font.metrics();
    assert_eq!(m, CellMetrics { width: 12, height: 16, ascent: 14, line_spacing: 2, padding: 6 });
    assert_eq!(m.pitch(), 18);
    assert!(font.is_builtin());
}

#[test]
fn builtin_scale_one_two_three_goldens() {
    for k in 1..=3u32 {
        let mut font = load(&builtin(k, 0, FontWeight::Normal, false));
        assert_eq!((font.metrics().width, font.metrics().height), (6 * k as i32, 8 * k as i32));
        assert_eq!(render(&mut font, "A", 6 * k, 8 * k), expand(&A_1X, k as usize), "scale {k}");
    }
}

#[test]
fn size_takes_precedence_over_scale() {
    let mut sized = load(&builtin(3, 16, FontWeight::Normal, false));
    let mut scaled = load(&builtin(2, 0, FontWeight::Normal, false));
    assert_eq!(sized.metrics(), scaled.metrics());
    assert_eq!(render(&mut sized, "Az", 24, 16), render(&mut scaled, "Az", 24, 16));
}

#[test]
fn explicit_fractional_size_uses_nearest_neighbour() {
    let mut font = load(&builtin(1, 12, FontWeight::Normal, false));
    let m = font.metrics();
    assert_eq!((m.width, m.height, m.ascent, m.pitch()), (9, 12, 11, 14));
    let mut golden = vec!["...#.....".to_string(); 10];
    golden.extend(vec![".........".to_string(); 2]);
    assert_eq!(render(&mut font, "|", 9, 12), golden);
}

#[test]
fn antialias_produces_fractional_edges_where_nearest_neighbour_is_binary() {
    let mut nn = load(&builtin(1, 12, FontWeight::Normal, false));
    let mut aa = load(&builtin(1, 12, FontWeight::Normal, true));
    let n = nn.mask('|');
    assert!(n.coverage.iter().all(|&c| c == 0 || c == 255));
    let a = aa.mask('|');
    assert_eq!((a.width, a.height), (9, 12));
    for y in 0..10 {
        assert_eq!((a.coverage_at(3, y), a.coverage_at(4, y), a.coverage_at(2, y)), (255, 128, 0));
    }
    assert_eq!((a.coverage_at(3, 10), a.coverage_at(4, 10), a.coverage_at(3, 11)), (128, 64, 0));

    let mut img = Image::filled(9, 12, Px::WHITE);
    let mut comp = Compositor::new();
    let mut cv = comp.canvas(&mut img, Rectangle::from_coords(0, 0, 9, 12));
    aa.draw_glyph(&mut cv, 0, 0, '|', Px::BLACK);
    assert_eq!(img.pixel(4, 0), Px::WHITE.over(Px::rgba(0, 0, 0, 128)));
    assert_eq!(img.pixel(3, 0), Px::BLACK);
}

#[test]
fn integer_scale_antialias_matches_nearest_neighbour() {
    let mut nn = load(&builtin(2, 0, FontWeight::Normal, false));
    let mut aa = load(&builtin(2, 0, FontWeight::Normal, true));
    assert_eq!(nn.mask('g'), aa.mask('g'));
}

#[test]
fn bold_dilates_one_pixel_within_the_cell() {
    let mut font = load(&builtin(1, 0, FontWeight::Bold, false));
    let mut golden = vec!["..##....".to_string(); 7];
    golden.push("........".into());
    assert_eq!(render(&mut font, "|", 8, 8), golden);
    let h = render(&mut font, "H", 8, 8);
    assert_eq!(h[0], "##..##..");
    assert_eq!(h[3], "######..");
}

#[test]
fn translucent_ink_blends_with_coverage() {
    let mut font = load(&builtin(1, 0, FontWeight::Normal, false));
    let mut img = Image::filled(6, 8, Px::WHITE);
    let mut comp = Compositor::new();
    let mut cv = comp.canvas(&mut img, Rectangle::from_coords(0, 0, 6, 8));
    let fg = Px::rgba(200, 0, 0, 100);
    font.draw_glyph(&mut cv, 0, 0, 'A', fg);
    assert_eq!(img.pixel(1, 0), Px::WHITE.over(fg));
    assert_eq!(img.pixel(0, 0), Px::WHITE);
}

#[test]
fn text_advances_by_cell_width_and_clips_to_canvas() {
    let mut font = load(&builtin(1, 0, FontWeight::Normal, false));
    let mut img = Image::filled(9, 8, Px::WHITE);
    let mut comp = Compositor::new();
    let mut cv = comp.canvas(&mut img, Rectangle::from_coords(0, 0, 9, 8));
    assert_eq!(font.draw_text(&mut cv, 0, 0, "AA", Px::BLACK), 12);
    let rows = ascii(&img);
    assert_eq!(rows[3], "#####.###");
}

#[test]
fn builtin_missing_rune_draws_replacement_box() {
    let mut font = load(&builtin(1, 0, FontWeight::Normal, false));
    assert_eq!(render(&mut font, "\u{2603}", 6, 8), BOX_1X);
    assert_eq!(render(&mut font, " ", 6, 8), vec!["......"; 8]);
}

#[test]
fn plan9_face_goldens_with_bearing_and_baseline() {
    let src = face_source();
    let (mut font, diag) = ShellFont::from_spec(&plan9(FACE, 1, 0), &src);
    assert!(diag.is_none(), "{diag:?}");
    assert!(!font.is_builtin());
    assert_eq!(font.metrics(), CellMetrics { width: 6, height: 8, ascent: 7, line_spacing: 1, padding: 4 });
    let golden = [
        ".####.......",
        ".#..#.......",
        ".#..#.##....",
        ".####..##...",
        ".#..#...##..",
        ".#..#.#..#..",
        ".#..#.......",
        "............",
    ];
    assert_eq!(render(&mut font, "AB", 12, 8), golden);

    let (mut big, _) = ShellFont::from_spec(&plan9(FACE, 2, 0), &src);
    assert_eq!(render(&mut big, "AB", 24, 16), expand(&golden, 2));
}

#[test]
fn plan9_face_honours_size() {
    let (font, diag) = ShellFont::from_spec(&plan9(FACE, 3, 16), &face_source());
    assert!(diag.is_none());
    let m = font.metrics();
    assert_eq!((m.width, m.height, m.ascent), (12, 16, 14));
}

#[test]
fn plan9_missing_rune_uses_builtin_in_the_same_cell() {
    let (mut font, _) = ShellFont::from_spec(&plan9(FACE, 1, 0), &face_source());
    let c = [".###..", "#...#.", "#.....", "#.....", "#.....", "#...#.", ".###..", "......"];
    assert_eq!(render(&mut font, "C", 6, 8), c);
    assert_eq!(render(&mut font, "\u{2603}", 6, 8), BOX_1X);
}

#[test]
fn drawing_never_reads_the_asset_source_again() {
    let src = face_source();
    let (mut font, _) = ShellFont::from_spec(&plan9(FACE, 1, 0), &src);
    let reads = *src.reads.borrow();
    for _ in 0..3 {
        render(&mut font, "ABCé\u{2603}", 30, 8);
    }
    assert_eq!(*src.reads.borrow(), reads);
    assert!(font.cached_glyphs() >= 5);
}

#[test]
fn glyph_cache_is_bounded() {
    let mut font = load(&builtin(1, 0, FontWeight::Normal, false));
    for n in 0..(ShellFont::MAX_CACHED_GLYPHS as u32 + 500) {
        font.mask(char::from_u32(0x4E00 + n).unwrap());
    }
    assert!(font.cached_glyphs() <= ShellFont::MAX_CACHED_GLYPHS);
    assert!(font.cache_bytes() <= ShellFont::MAX_CACHE_BYTES);
}

#[test]
fn malformed_face_falls_back_to_builtin_with_one_diagnostic() {
    let src = MemSource::default().with("/bad.font", b"not a font".to_vec());
    let spec = FontSpec::Plan9 {
        path: "/bad.font".into(),
        scale: 1,
        size: 16,
        line_spacing: 3,
        padding: 8,
        weight: FontWeight::Bold,
        antialias: false,
    };
    let (mut font, diag) = ShellFont::from_spec(&spec, &src);
    let diag = diag.expect("diagnostic");
    assert_eq!(diag.path, "/bad.font");
    assert!(!diag.to_string().is_empty());
    assert!(font.is_builtin());
    assert_eq!(font.metrics(), CellMetrics { width: 12, height: 16, ascent: 14, line_spacing: 3, padding: 8 });
    let bold = render(&mut font, "|", 12, 16);
    assert_eq!(bold[0], "....###.....");

    let mut truncated = tiny_subfont();
    truncated.truncate(80);
    let src = MemSource::default()
        .with(FACE, b"8 7\n0x41 0x42 tiny.k1\n".to_vec())
        .with("/lib/font/t/tiny.k1", truncated);
    let (font, diag) = ShellFont::from_spec(&plan9(FACE, 1, 0), &src);
    assert!(font.is_builtin() && diag.is_some());

    let (font, diag) = ShellFont::from_spec(&plan9("/missing.font", 2, 0), &MemSource::default());
    assert!(font.is_builtin());
    assert_eq!(diag.unwrap().path, "/missing.font");
    assert_eq!(font.metrics().width, 12);
}
