//! Plan 9 `.font` / subfont loader coverage with generated fixtures.

mod common;

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;

use common::compress::compress_image;
use r9_draw::font::Font;
use r9_draw::fontfile::{
    DEFAULT_MAX_ASSET_BYTES, DEFAULT_MAX_CACHED_GLYPHS, DEFAULT_MAX_MASK_BYTES, DEFAULT_MAX_RANGES,
    FontAssetSource, FontError, FontFace, FontLoadOptions, GlyphCache, StdFontSource,
    parse_font_file,
};
use r9_draw::subfont::{GlyphBitmap, GlyphMetrics, MaskDepth, SubfontFile};

#[derive(Copy, Clone)]
struct Fc {
    x: u16,
    top: u8,
    bottom: u8,
    left: i8,
    width: u8,
}

const fn fc(x: u16, top: u8, bottom: u8, left: i8, width: u8) -> Fc {
    Fc { x, top, bottom, left, width }
}

fn field(text: &str) -> Vec<u8> {
    format!("{text:>11} ").into_bytes()
}

fn pack_rows(depth: u32, min_x: u32, max_x: u32, rows: &[Vec<u8>]) -> Vec<u8> {
    let stride = ((max_x * depth).div_ceil(8) - (min_x * depth) / 8) as usize;
    let base = (min_x * depth / 8) * 8;
    let mut out = Vec::new();
    for row in rows {
        let mut line = vec![0u8; stride];
        for (i, value) in row.iter().enumerate() {
            let bit = (min_x + i as u32) * depth - base;
            let shift = 8 - depth - bit % 8;
            line[(bit / 8) as usize] |= value << shift;
        }
        out.extend_from_slice(&line);
    }
    out
}

fn image_header(chan: &str, rect: (i64, i64, i64, i64)) -> Vec<u8> {
    let mut out = field(chan);
    for value in [rect.0, rect.1, rect.2, rect.3] {
        out.extend(field(&value.to_string()));
    }
    out
}

fn subfont_tail(n: i64, height: i64, ascent: i64, chars: &[Fc]) -> Vec<u8> {
    let mut out = Vec::new();
    for value in [n, height, ascent] {
        out.extend(field(&value.to_string()));
    }
    for c in chars {
        out.extend_from_slice(&c.x.to_le_bytes());
        out.extend_from_slice(&[c.top, c.bottom, c.left as u8, c.width]);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn subfont_bytes(
    chan: &str,
    depth: u32,
    rect: (u32, u32, u32, u32),
    rows: &[Vec<u8>],
    height: i64,
    ascent: i64,
    chars: &[Fc],
) -> Vec<u8> {
    let mut out = image_header(chan, (rect.0 as i64, rect.1 as i64, rect.2 as i64, rect.3 as i64));
    out.extend(pack_rows(depth, rect.0, rect.2, rows));
    out.extend(subfont_tail(chars.len() as i64 - 1, height, ascent, chars));
    out
}

fn bits(pattern: &[&str]) -> Vec<Vec<u8>> {
    pattern.iter().map(|row| row.bytes().map(|b| u8::from(b == b'#')).collect()).collect()
}

const TINY_ROWS: [&str; 5] = [".##.#####.", "#..##..##.", "####.##.##", "#..##..#.#", "#..##...#."];

const TINY_CHARS: [Fc; 5] = [
    fc(0, 0, 5, 0, 5),
    fc(4, 1, 4, 1, 5),
    fc(8, 2, 5, -1, 5),
    fc(10, 0, 0, 0, 0),
    fc(10, 0, 0, 0, 0),
];

fn tiny_k1() -> Vec<u8> {
    subfont_bytes("k1", 1, (0, 0, 10, 5), &bits(&TINY_ROWS), 5, 4, &TINY_CHARS)
}

fn grey_rows() -> Vec<Vec<u8>> {
    vec![
        vec![0, 128, 255, 10, 20, 30],
        vec![64, 0, 64, 40, 50, 60],
        vec![255, 255, 255, 70, 80, 90],
    ]
}

fn grey_k8() -> Vec<u8> {
    let chars = [fc(0, 0, 3, 0, 5), fc(3, 1, 3, 1, 5), fc(6, 0, 0, 0, 0)];
    subfont_bytes("k8", 8, (0, 0, 6, 3), &grey_rows(), 3, 2, &chars)
}

const FACE_TEXT: &str =
    "5 4\n0x0041 0x0044 bits/tiny.k1\n0x30 0x30 /abs/grey.k8\n0x61 0x62 1 /abs/grey.k8\n";

#[derive(Default)]
struct MemSource {
    files: HashMap<String, Vec<u8>>,
    reads: RefCell<Vec<(String, usize)>>,
}

impl MemSource {
    fn with(mut self, path: &str, bytes: Vec<u8>) -> Self {
        self.files.insert(path.to_string(), bytes);
        self
    }
}

impl FontAssetSource for MemSource {
    fn read_bounded(&self, path: &str, limit: usize) -> io::Result<Vec<u8>> {
        self.reads.borrow_mut().push((path.to_string(), limit));
        let bytes = self.files.get(path).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        Ok(bytes[..bytes.len().min(limit.saturating_add(1))].to_vec())
    }
}

fn face_source() -> MemSource {
    MemSource::default()
        .with("/fonts/test/face.font", FACE_TEXT.as_bytes().to_vec())
        .with("/fonts/test/bits/tiny.k1", tiny_k1())
        .with("/abs/grey.k8", grey_k8())
}

fn load_face(source: &MemSource, options: FontLoadOptions) -> FontFace {
    FontFace::load("/fonts/test/face.font", source, options).expect("face loads")
}

fn mask_rows(bitmap: &GlyphBitmap) -> Vec<Vec<u8>> {
    let w = bitmap.metrics.width as usize;
    if w == 0 {
        return Vec::new();
    }
    bitmap.coverage.chunks(w).map(<[u8]>::to_vec).collect()
}

fn k1_mask(pattern: &[&str]) -> Vec<Vec<u8>> {
    bits(pattern).into_iter().map(|row| row.into_iter().map(|v| v * 255).collect()).collect()
}

#[test]
fn defaults_match_design_limits() {
    let options = FontLoadOptions::default();
    assert_eq!(DEFAULT_MAX_RANGES, 256);
    assert_eq!(DEFAULT_MAX_ASSET_BYTES, 16 << 20);
    assert_eq!(DEFAULT_MAX_CACHED_GLYPHS, 4096);
    assert_eq!(DEFAULT_MAX_MASK_BYTES, 8 << 20);
    assert_eq!(options.max_ranges, DEFAULT_MAX_RANGES);
    assert_eq!(options.max_asset_bytes, DEFAULT_MAX_ASSET_BYTES);
    assert_eq!(options.max_cached_glyphs, DEFAULT_MAX_CACHED_GLYPHS);
    assert_eq!(options.max_mask_bytes, DEFAULT_MAX_MASK_BYTES);
    assert!(options.require_fixed_pitch);
}

#[test]
fn font_file_parses_ranges_offsets_and_paths() {
    let desc = parse_font_file(FACE_TEXT.as_bytes(), 256).unwrap();
    assert_eq!((desc.height, desc.ascent), (5, 4));
    let ranges: Vec<_> =
        desc.ranges.iter().map(|r| (r.min, r.max, r.offset, r.file.as_str())).collect();
    assert_eq!(
        ranges,
        vec![
            (0x41, 0x44, 0, "bits/tiny.k1"),
            (0x30, 0x30, 0, "/abs/grey.k8"),
            (0x61, 0x62, 1, "/abs/grey.k8"),
        ]
    );
}

#[test]
fn face_loads_relative_and_absolute_subfonts_once() {
    let source = face_source();
    let face = load_face(&source, FontLoadOptions::default());
    let reads: Vec<String> = source.reads.borrow().iter().map(|(p, _)| p.clone()).collect();
    assert_eq!(reads, vec!["/fonts/test/face.font", "/fonts/test/bits/tiny.k1", "/abs/grey.k8"]);
    assert_eq!((face.height(), face.ascent(), face.advance()), (5, 4, 5));
    assert_eq!(face.subfont_count(), 2);
    assert_eq!(face.font(), Font::mono("/fonts/test/face.font", 5, 5, 4));
}

#[test]
fn asset_budget_is_shared_across_reads() {
    let source = face_source();
    let _ = load_face(&source, FontLoadOptions::default());
    let reads = source.reads.borrow();
    let font_len = FACE_TEXT.len();
    assert_eq!(reads[0].1, DEFAULT_MAX_ASSET_BYTES);
    assert_eq!(reads[1].1, DEFAULT_MAX_ASSET_BYTES - font_len);
    assert_eq!(reads[2].1, DEFAULT_MAX_ASSET_BYTES - font_len - tiny_k1().len());
}

#[test]
fn metric_advance_and_baseline_goldens() {
    let face = load_face(&face_source(), FontLoadOptions::default());
    let m = |ch| face.metrics(ch);
    let gm = |left, top, bottom, width| GlyphMetrics { left, advance: 5, top, bottom, width };
    assert_eq!(m('A'), Some(gm(0, -4, 1, 4)));
    assert_eq!(m('B'), Some(gm(1, -3, 0, 4)));
    assert_eq!(m('C'), Some(gm(-1, -2, 1, 2)));
    assert_eq!(m('D'), None, "zero-width glyph is missing");
    assert_eq!(m('E'), None, "outside every range");
    assert_eq!(m('0'), Some(gm(0, -2, 1, 3)));
    assert_eq!(m('a'), Some(gm(1, -1, 1, 3)));
    assert_eq!(m('b'), None, "offset maps past the sentinel");
    assert_eq!(m('A').unwrap().height(), 5);
    let glyph = m('B').unwrap().glyph();
    assert_eq!(glyph.advance, 5);
    assert_eq!(glyph.left, 1);
    assert_eq!(glyph.bounds, r9_draw::geom::Rectangle::from_coords(1, -3, 5, 0));
}

#[test]
fn k1_mask_pixel_goldens_crop_rows_and_columns() {
    let mut face = load_face(&face_source(), FontLoadOptions::default());
    let a = face.glyph('A').unwrap();
    assert_eq!(mask_rows(&a), k1_mask(&[".##.", "#..#", "####", "#..#", "#..#"]));
    let b = face.glyph('B').unwrap();
    assert_eq!(mask_rows(&b), k1_mask(&["#..#", ".##.", "#..#"]));
    let c = face.glyph('C').unwrap();
    assert_eq!(mask_rows(&c), k1_mask(&["##", ".#", "#."]));
    assert_eq!(c.coverage_at(1, 1), 255);
    assert_eq!(c.coverage_at(0, 1), 0);
    assert_eq!(c.coverage_at(9, 9), 0);
    assert!(face.glyph('D').is_none());
    assert!(face.glyph('\u{10FFFF}').is_none());
}

#[test]
fn k8_mask_pixel_goldens() {
    let mut face = load_face(&face_source(), FontLoadOptions::default());
    let zero = face.glyph('0').unwrap();
    assert_eq!(mask_rows(&zero), vec![vec![0, 128, 255], vec![64, 0, 64], vec![255, 255, 255]]);
    let a = face.glyph('a').unwrap();
    assert_eq!(mask_rows(&a), vec![vec![40, 50, 60], vec![70, 80, 90]]);
}

#[test]
fn k2_and_k4_scale_to_full_coverage_with_offset_origin() {
    let k2 = subfont_bytes(
        "k2",
        2,
        (0, 0, 3, 1),
        &[vec![0, 1, 3]],
        1,
        1,
        &[fc(0, 0, 1, 0, 3), fc(3, 0, 0, 0, 0)],
    );
    let sub = SubfontFile::parse("k2", k2, DEFAULT_MAX_MASK_BYTES).unwrap();
    assert_eq!(sub.depth(), MaskDepth::K2);
    assert_eq!(sub.mask(0).unwrap().coverage, vec![0, 85, 255]);

    let k4 = subfont_bytes(
        "k4",
        4,
        (1, 0, 4, 2),
        &[vec![15, 8, 0], vec![1, 2, 3]],
        2,
        2,
        &[fc(1, 0, 2, 0, 3), fc(2, 1, 2, 0, 3), fc(4, 0, 0, 0, 0)],
    );
    let sub = SubfontFile::parse("k4", k4, DEFAULT_MAX_MASK_BYTES).unwrap();
    assert_eq!(sub.depth(), MaskDepth::K4);
    assert_eq!(sub.len(), 2);
    assert_eq!(sub.mask(0).unwrap().coverage, vec![255, 17]);
    assert_eq!(sub.mask(1).unwrap().coverage, vec![34, 51]);
    assert_eq!(sub.subfont().chars.len(), 3);
    assert_eq!(sub.subfont().advance(1), 3);
}

#[test]
fn no_io_after_load() {
    let source = face_source();
    let mut face = load_face(&source, FontLoadOptions::default());
    let before = source.reads.borrow().len();
    for ch in "ABCDab0xyz".chars() {
        let _ = face.glyph(ch);
        let _ = face.metrics(ch);
    }
    assert_eq!(source.reads.borrow().len(), before);
}

#[test]
fn std_source_reads_bounded_files() {
    let dir = std::env::temp_dir().join(format!("r9-draw-font-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("bits")).unwrap();
    std::fs::write(dir.join("face.font"), "5 4\n0x41 0x43 bits/tiny.k1\n").unwrap();
    std::fs::write(dir.join("bits/tiny.k1"), tiny_k1()).unwrap();
    let path = dir.join("face.font").to_string_lossy().into_owned();
    let mut face = FontFace::load(&path, &StdFontSource, FontLoadOptions::default()).unwrap();
    assert_eq!(face.glyph('B').unwrap().metrics.width, 4);
    assert_eq!(StdFontSource.read_bounded(&path, 3).unwrap().len(), 4);
    let small = FontLoadOptions { max_asset_bytes: 40, ..FontLoadOptions::default() };
    assert!(matches!(
        FontFace::load(&path, &StdFontSource, small),
        Err(FontError::AssetBudget { .. })
    ));
    let missing = dir.join("missing.font").to_string_lossy().into_owned();
    assert!(matches!(
        FontFace::load(&missing, &StdFontSource, FontLoadOptions::default()),
        Err(FontError::Io { kind: io::ErrorKind::NotFound, .. })
    ));
    let _ = std::fs::remove_dir_all(dir);
}

fn sub_err(bytes: Vec<u8>) -> FontError {
    SubfontFile::parse("bad", bytes, DEFAULT_MAX_MASK_BYTES).expect_err("malformed subfont")
}

#[test]
fn malformed_image_headers_are_rejected() {
    assert_eq!(sub_err(tiny_k1()[..59].to_vec()), FontError::TruncatedHeader);
    assert_eq!(sub_err(Vec::new()), FontError::TruncatedHeader);

    let mut bad_chan = tiny_k1();
    bad_chan[..12].copy_from_slice(&field("x9"));
    assert_eq!(sub_err(bad_chan), FontError::UnsupportedChannel("x9".into()));

    let mut colour = tiny_k1();
    colour[..12].copy_from_slice(&field("r8g8b8"));
    assert_eq!(sub_err(colour), FontError::UnsupportedChannel("r8g8b8".into()));

    let mut compressed = b"compressed\n".to_vec();
    compressed.extend(tiny_k1());
    assert!(matches!(sub_err(compressed), FontError::CorruptCompressed { y: 0, .. }));

    let mut bad_number = tiny_k1();
    bad_number[24..36].copy_from_slice(&field("1x"));
    assert_eq!(sub_err(bad_number), FontError::BadHeaderField { field: "min.y" });

    let inverted = [image_header("k1", (0, 0, -1, 5)), vec![0; 64]].concat();
    assert_eq!(sub_err(inverted), FontError::BadImageRect);

    let negative = [image_header("k1", (-8, 0, 8, 1)), vec![0; 64]].concat();
    assert_eq!(sub_err(negative), FontError::BadImageRect);
}

#[test]
fn stride_overflow_and_huge_rects_fail_before_allocation() {
    let wide = [image_header("k8", (0, 0, 2_000_000_000, 1)), vec![0; 64]].concat();
    assert_eq!(sub_err(wide), FontError::StrideOverflow);
    let tall = [image_header("k8", (0, 0, 60_000, 2_000_000_000)), vec![0; 64]].concat();
    assert_eq!(sub_err(tall), FontError::StrideOverflow);
    let big = [image_header("k8", (0, 0, 4096, 4096)), vec![0; 64]].concat();
    assert_eq!(sub_err(big), FontError::TruncatedPixels);
}

#[test]
fn malformed_subfont_tables_are_rejected() {
    let rows = bits(&TINY_ROWS);
    let build = |chars: &[Fc], height: i64, ascent: i64| {
        subfont_bytes("k1", 1, (0, 0, 10, 5), &rows, height, ascent, chars)
    };
    let mut chars = TINY_CHARS;

    chars[4].x = 11;
    assert_eq!(sub_err(build(&chars, 5, 4)), FontError::BadSentinel);
    chars[4].x = 9;
    assert_eq!(sub_err(build(&chars, 5, 4)), FontError::BadSentinel);

    chars = TINY_CHARS;
    chars[1].x = 12;
    assert_eq!(sub_err(build(&chars, 5, 4)), FontError::XOutOfBounds { index: 1 });

    chars = TINY_CHARS;
    chars[2].x = 3;
    assert_eq!(sub_err(build(&chars, 5, 4)), FontError::XNotMonotonic { index: 2 });

    chars = TINY_CHARS;
    chars[1].top = 4;
    chars[1].bottom = 2;
    assert_eq!(sub_err(build(&chars, 5, 4)), FontError::TopAfterBottom { index: 1 });

    chars = TINY_CHARS;
    chars[0].bottom = 6;
    assert_eq!(sub_err(build(&chars, 5, 4)), FontError::BottomOutOfBounds { index: 0 });

    chars = TINY_CHARS;
    chars[0].left = 10;
    assert_eq!(sub_err(build(&chars, 5, 4)), FontError::BadBearing { index: 0 });

    assert!(matches!(sub_err(build(&TINY_CHARS, 5, 6)), FontError::BadSubfontHeader(_)));
    assert!(matches!(sub_err(build(&TINY_CHARS, 0, 0)), FontError::BadSubfontHeader(_)));

    let mut short = tiny_k1();
    short.truncate(short.len() - 1);
    assert_eq!(sub_err(short), FontError::TruncatedFontchars);

    let mut huge_n = [image_header("k1", (0, 0, 10, 5)), pack_rows(1, 0, 10, &rows)].concat();
    huge_n.extend(subfont_tail(65_536, 5, 4, &[]));
    assert_eq!(sub_err(huge_n.clone()), FontError::TruncatedFontchars);
    let mut too_many = [image_header("k1", (0, 0, 10, 5)), pack_rows(1, 0, 10, &rows)].concat();
    too_many.extend(subfont_tail(99_999_999_999, 5, 4, &[]));
    assert!(matches!(sub_err(too_many), FontError::TooManyGlyphs { .. }));

    let image_only = [image_header("k1", (0, 0, 10, 5)), pack_rows(1, 0, 10, &rows)].concat();
    assert_eq!(sub_err(image_only), FontError::TruncatedSubfontHeader);

    let tight = SubfontFile::parse("tight", tiny_k1(), 19);
    assert_eq!(tight.unwrap_err(), FontError::GlyphTooLarge { index: 0 });
}

#[test]
fn every_truncation_and_byte_flip_fails_cleanly() {
    for bytes in [tiny_k1(), grey_k8()] {
        for len in 0..bytes.len() - 1 {
            assert!(SubfontFile::parse("cut", bytes[..len].to_vec(), 64).is_err(), "len {len}");
        }
        for at in 0..bytes.len() {
            for value in [0u8, 0x20, 0x39, 0x7F, 0xFF] {
                let mut copy = bytes.clone();
                copy[at] = value;
                let _ = SubfontFile::parse("flip", copy, 64);
            }
        }
    }
}

fn face_err(text: &str) -> FontError {
    let source = MemSource::default()
        .with("/f/x.font", text.as_bytes().to_vec())
        .with("/f/tiny.k1", tiny_k1())
        .with("/f/grey.k8", grey_k8());
    FontFace::load("/f/x.font", &source, FontLoadOptions::default()).expect_err("bad face")
}

#[test]
fn malformed_font_files_are_rejected() {
    assert!(matches!(face_err(""), FontError::FontSyntax { .. }));
    assert!(matches!(face_err("5\n0x41 0x41 tiny.k1\n"), FontError::FontSyntax { line: 1, .. }));
    assert!(matches!(face_err("0 0\n0x41 0x41 tiny.k1\n"), FontError::BadFontMetrics(_)));
    assert!(matches!(face_err("5 6\n0x41 0x41 tiny.k1\n"), FontError::BadFontMetrics(_)));
    assert!(matches!(face_err("5 4\n"), FontError::FontSyntax { .. }));
    assert!(matches!(face_err("5 4\n0x41 tiny.k1\n"), FontError::FontSyntax { line: 2, .. }));
    assert!(matches!(face_err("5 4\n0x41 0x4g tiny.k1\n"), FontError::FontSyntax { line: 2, .. }));
    assert!(matches!(face_err("5 4\n-1 0x41 tiny.k1\n"), FontError::FontSyntax { line: 2, .. }));
    assert_eq!(face_err("5 4\n0x44 0x41 tiny.k1\n"), FontError::InvertedRange { line: 2 });
    assert_eq!(face_err("5 4\n0x41 0x110000 tiny.k1\n"), FontError::RuneOutOfRange { line: 2 });
    assert_eq!(
        face_err("5 4\n0x41 0x44 tiny.k1\n0x30 0x30 grey.k8\n0x43 0x50 grey.k8\n"),
        FontError::RangeOverlap { line: 4 }
    );
    assert!(matches!(
        parse_font_file(&[0xFF, 0xFE, b'\n'], 256),
        Err(FontError::FontSyntax { .. })
    ));
    let mut many = String::from("5 4\n");
    for i in 0..257 {
        many.push_str(&format!("{i} {i} tiny.k1\n"));
    }
    assert_eq!(face_err(&many), FontError::TooManyRanges { limit: 256 });
    assert!(matches!(
        face_err("5 4\n0x41 0x41 nothere.k1\n"),
        FontError::Io { kind: io::ErrorKind::NotFound, .. }
    ));
    match face_err("5 4\n0x41 0x41 grey.k8\n0x42 0x42 tiny.k1\n0x43 0x43 bad.k1\n") {
        FontError::Io { path, .. } => assert_eq!(path, "/f/bad.k1"),
        other => panic!("unexpected {other:?}"),
    }
}

/// `sub` re-encoded with a compressed image part of `rows_per_block`-row blocks.
fn compress_subfont(sub: &[u8], bpl: usize, rows: usize, rows_per_block: usize) -> Vec<u8> {
    let end = 60 + bpl * rows;
    let mut out = compress_image(&sub[..60], &sub[60..end], 0, bpl, rows_per_block);
    out.extend_from_slice(&sub[end..]);
    out
}

#[test]
fn compressed_subfonts_decode_like_uncompressed() {
    let k4 = subfont_bytes(
        "k4",
        4,
        (1, 0, 4, 2),
        &[vec![15, 8, 0], vec![1, 2, 3]],
        2,
        2,
        &[fc(1, 0, 2, 0, 3), fc(2, 1, 2, 0, 3), fc(4, 0, 0, 0, 0)],
    );
    for (plain, bpl, rows, per_block) in
        [(tiny_k1(), 2, 5, 2), (tiny_k1(), 2, 5, 5), (grey_k8(), 6, 3, 1), (k4, 2, 2, 1)]
    {
        let packed = compress_subfont(&plain, bpl, rows, per_block);
        let a = SubfontFile::parse("plain", plain, DEFAULT_MAX_MASK_BYTES).unwrap();
        let b = SubfontFile::parse("plain", packed, DEFAULT_MAX_MASK_BYTES).unwrap();
        assert_eq!(a.subfont(), b.subfont());
        assert_eq!(a.depth(), b.depth());
        for index in 0..a.len() {
            assert_eq!(a.mask(index), b.mask(index), "glyph {index}");
        }
    }
}

#[test]
fn harvey_lib_font_bit_subfont_decodes_when_present() {
    let Some(path) = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .map(|dir| dir.join("harvey/lib/font/bit/fixed/7x13.0000"))
        .find(|path| path.is_file())
    else {
        eprintln!("skipped: no harvey/lib/font/bit/fixed/7x13.0000 above the crate");
        return;
    };
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.starts_with(b"compressed\n"));
    let sub = SubfontFile::parse("7x13.0000", bytes, DEFAULT_MAX_MASK_BYTES).unwrap();
    assert_eq!(sub.depth(), MaskDepth::K1);
    assert_eq!(sub.subfont().height, 13);
    assert!(sub.len() > b'z' as usize);
    let a = sub.mask(usize::from(b'A')).expect("'A' has a mask");
    assert_eq!(a.metrics.advance, 7);
    assert!(a.coverage.contains(&255));
    assert!(a.coverage.contains(&0));
}

#[test]
fn compressed_and_variable_pitch_faces_load_or_fail_typed() {
    let source = MemSource::default()
        .with("/f/x.font", b"5 4\n0x41 0x44 c.k1\n".to_vec())
        .with("/f/c.k1", compress_subfont(&tiny_k1(), 2, 5, 3));
    let mut face = FontFace::load("/f/x.font", &source, FontLoadOptions::default()).unwrap();
    let a = face.glyph('A').unwrap();
    assert_eq!(mask_rows(&a), k1_mask(&[".##.", "#..#", "####", "#..#", "#..#"]));

    let mut chars = TINY_CHARS;
    chars[1].width = 6;
    let variable = subfont_bytes("k1", 1, (0, 0, 10, 5), &bits(&TINY_ROWS), 5, 4, &chars);
    let source = MemSource::default()
        .with("/f/x.font", b"5 4\n0x41 0x44 v.k1\n".to_vec())
        .with("/f/v.k1", variable);
    let err = FontFace::load("/f/x.font", &source, FontLoadOptions::default()).unwrap_err();
    assert_eq!(err, FontError::VariablePitch { expected: 5, found: 6 });
    let lenient = FontLoadOptions { require_fixed_pitch: false, ..FontLoadOptions::default() };
    let face = FontFace::load("/f/x.font", &source, lenient).unwrap();
    assert_eq!(face.metrics('B').unwrap().advance, 6);
}

#[test]
fn oversize_assets_are_rejected_by_budget() {
    let source = face_source();
    let options = FontLoadOptions { max_asset_bytes: FACE_TEXT.len() + 20, ..Default::default() };
    let err = FontFace::load("/fonts/test/face.font", &source, options).unwrap_err();
    assert_eq!(err, FontError::AssetBudget { limit: FACE_TEXT.len() + 20 });
    let options = FontLoadOptions { max_asset_bytes: 4, ..Default::default() };
    let err = FontFace::load("/fonts/test/face.font", &source, options).unwrap_err();
    assert_eq!(err, FontError::AssetBudget { limit: 4 });
}

#[test]
fn glyph_count_bound_evicts_least_recently_used() {
    let options = FontLoadOptions { max_cached_glyphs: 2, ..FontLoadOptions::default() };
    let mut face = load_face(&face_source(), options);
    face.glyph('A').unwrap();
    face.glyph('B').unwrap();
    face.glyph('A').unwrap();
    face.glyph('C').unwrap();
    assert_eq!(face.cache().len(), 2);
    assert!(face.cache().contains('A'));
    assert!(!face.cache().contains('B'));
    assert!(face.cache().contains('C'));
}

#[test]
fn mask_byte_bound_evicts_deterministically() {
    let options = FontLoadOptions { max_mask_bytes: 30, ..FontLoadOptions::default() };
    let mut face = load_face(&face_source(), options);
    face.glyph('A').unwrap();
    assert_eq!(face.cache().mask_bytes(), 20);
    face.glyph('B').unwrap();
    assert_eq!(face.cache().mask_bytes(), 12);
    assert!(!face.cache().contains('A'));
    face.glyph('C').unwrap();
    assert_eq!(face.cache().mask_bytes(), 18);
    assert_eq!(face.cache().len(), 2);
    let again = face.glyph('C').unwrap();
    assert_eq!(again.metrics.width, 2);
}

#[test]
fn glyph_cache_respects_both_bounds_directly() {
    let mut cache = GlyphCache::new(3, 10);
    let bitmap = |w: u32| {
        Arc::new(GlyphBitmap {
            metrics: GlyphMetrics { left: 0, advance: 1, top: 0, bottom: 1, width: w },
            coverage: vec![1; w as usize],
        })
    };
    cache.insert('a', bitmap(4));
    cache.insert('b', bitmap(4));
    assert!(cache.get('a').is_some());
    cache.insert('c', bitmap(4));
    assert!(cache.contains('a') && !cache.contains('b') && cache.contains('c'));
    assert_eq!(cache.mask_bytes(), 8);
    cache.insert('d', bitmap(11));
    assert!(!cache.contains('d'), "oversized masks are never cached");
    cache.insert('e', bitmap(0));
    cache.insert('f', bitmap(0));
    assert_eq!(cache.len(), 3);
    assert!(!cache.contains('a'));
    assert!(cache.len() <= 3 && cache.mask_bytes() <= 10);
}

#[test]
fn many_lookups_stay_within_default_bounds() {
    let mut face = load_face(&face_source(), FontLoadOptions::default());
    for _ in 0..10_000 {
        for ch in ['A', 'B', 'C', '0', 'a'] {
            assert!(face.glyph(ch).is_some());
        }
    }
    assert_eq!(face.cache().len(), 5);
    assert_eq!(face.cache().mask_bytes(), 20 + 12 + 6 + 9 + 6);
}
