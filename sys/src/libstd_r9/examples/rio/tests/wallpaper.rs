//! Wallpaper decoding, scaling and caching against exact pixel oracles.

use std::cell::Cell;
use std::collections::HashMap;
use std::io;

use guitools::codec::{self, Format};
use guitools::{Image, Rgba as Px};
use r9_desktop_config::{Fit, Rgba, WallpaperSpec};
use rio::wallpaper::{
    AssetSource, Backdrop, FsAssets, MAX_INPUT_BYTES, WallpaperCache, WallpaperStats, sniff,
};

#[derive(Default)]
struct MemAssets {
    files: HashMap<String, Vec<u8>>,
    reads: Cell<u32>,
    ignore_limit: bool,
}

impl MemAssets {
    fn with(path: &str, bytes: Vec<u8>) -> Self {
        let mut assets = MemAssets::default();
        assets.files.insert(path.to_string(), bytes);
        assets
    }
}

impl AssetSource for MemAssets {
    fn read_bounded(&self, path: &str, limit: usize) -> io::Result<Vec<u8>> {
        self.reads.set(self.reads.get() + 1);
        let bytes = self.files.get(path).ok_or(io::ErrorKind::NotFound)?;
        if bytes.len() > limit && !self.ignore_limit {
            return Err(io::Error::other("asset exceeds limit"));
        }
        Ok(bytes.clone())
    }
}

const Z: Rgba = Rgba::rgb(1, 2, 3);

fn letter(c: char) -> Rgba {
    match c {
        'A' => Rgba::rgb(10, 20, 30),
        'B' => Rgba::rgb(40, 50, 60),
        'C' => Rgba::rgb(70, 80, 90),
        'D' => Rgba::rgb(100, 110, 120),
        'E' => Rgba::rgb(130, 140, 150),
        'F' => Rgba::rgb(160, 170, 180),
        'Z' => Z,
        other => panic!("no colour {other}"),
    }
}

/// 2×3, every pixel distinct: `AB / CD / EF`.
fn asym() -> Image {
    let mut image = Image::new(2, 3);
    for (i, c) in "ABCDEF".chars().enumerate() {
        let p = letter(c);
        image.set(i as u32 % 2, i as u32 / 2, Px::new(p.r, p.g, p.b));
    }
    image
}

fn oracle(rows: &[&str]) -> Vec<u8> {
    rows.iter()
        .flat_map(|row| row.chars())
        .flat_map(|c| {
            let p = letter(c);
            [p.r, p.g, p.b, 255]
        })
        .collect()
}

fn spec(path: &str, fit: Fit) -> WallpaperSpec {
    WallpaperSpec { path: path.to_string(), fit }
}

fn render(fit: Fit, w: u32, h: u32) -> Vec<u8> {
    let png = codec::encode(&asym(), Format::Png);
    let mut cache = WallpaperCache::new(MemAssets::with("/lib/wall.png", png));
    cache.raster(Some(&spec("/lib/wall.png", fit)), Z, w, h).to_vec()
}

fn solid(color: Rgba, w: u32, h: u32) -> Vec<u8> {
    [color.r, color.g, color.b, 255].repeat((w * h) as usize)
}

#[test]
fn stretch_scales_axes_independently() {
    assert_eq!(render(Fit::Stretch, 2, 3), oracle(&["AB", "CD", "EF"]));
    assert_eq!(
        render(Fit::Stretch, 4, 6),
        oracle(&["AABB", "AABB", "CCDD", "CCDD", "EEFF", "EEFF"])
    );
    assert_eq!(render(Fit::Stretch, 3, 2), oracle(&["ABB", "EFF"]));
    assert_eq!(render(Fit::Stretch, 1, 1), oracle(&["D"]));
}

#[test]
fn cover_uses_max_scale_and_centered_crop_with_odd_spare_bottom() {
    assert_eq!(render(Fit::Cover, 4, 3), oracle(&["AABB", "CCDD", "CCDD"]));
    assert_eq!(render(Fit::Cover, 4, 6), render(Fit::Stretch, 4, 6));
    assert_eq!(render(Fit::Cover, 1, 1), oracle(&["B"]));
    assert_eq!(render(Fit::Cover, 2, 1), oracle(&["CD"]));
    assert_eq!(render(Fit::Cover, 1, 3), oracle(&["A", "C", "E"]));
}

#[test]
fn contain_uses_min_scale_and_centered_bars_with_odd_spare_right_bottom() {
    assert_eq!(render(Fit::Contain, 4, 3), oracle(&["ZABZ", "ZCDZ", "ZEFZ"]));
    assert_eq!(
        render(Fit::Contain, 5, 6),
        oracle(&["AABBZ", "AABBZ", "CCDDZ", "CCDDZ", "EEFFZ", "EEFFZ"])
    );
    assert_eq!(
        render(Fit::Contain, 3, 7),
        oracle(&["ZZZ", "ABB", "CDD", "CDD", "EFF", "ZZZ", "ZZZ"])
    );
    assert_eq!(render(Fit::Contain, 2, 3), oracle(&["AB", "CD", "EF"]));
}

#[test]
fn center_is_unscaled_and_clipped() {
    assert_eq!(render(Fit::Center, 5, 4), oracle(&["ZABZZ", "ZCDZZ", "ZEFZZ", "ZZZZZ"]));
    assert_eq!(render(Fit::Center, 1, 2), oracle(&["A", "C"]));
    assert_eq!(render(Fit::Center, 3, 1), oracle(&["CDZ"]));
}

#[test]
fn tile_repeats_from_top_left() {
    assert_eq!(render(Fit::Tile, 3, 4), oracle(&["ABA", "CDC", "EFE", "ABA"]));
    assert_eq!(render(Fit::Tile, 1, 1), oracle(&["A"]));
}

#[test]
fn aliases_render_like_their_targets() {
    for (w, h) in [(4, 3), (1, 1), (5, 6), (3, 7), (7, 2)] {
        assert_eq!(render(Fit::Fill, w, h), render(Fit::Cover, w, h), "fill {w}x{h}");
        assert_eq!(render(Fit::Fit, w, h), render(Fit::Contain, w, h), "fit {w}x{h}");
    }
}

#[test]
fn transparency_blends_once_over_opaque_fallback() {
    let mut image = Image::new(2, 1);
    image.set(0, 0, Px::rgba(200, 100, 0, 128));
    image.set(1, 0, Px::rgba(9, 9, 9, 0));
    let assets = MemAssets::with("a.png", codec::encode(&image, Format::Png));
    let mut cache = WallpaperCache::new(assets);
    let fallback = Rgba { r: 0, g: 0, b: 100, a: 7 };
    let out = cache.raster(Some(&spec("a.png", Fit::Stretch)), fallback, 2, 1).to_vec();
    assert_eq!(out, vec![100, 50, 50, 255, 0, 0, 100, 255]);
}

fn decode_through(path: &str, bytes: Vec<u8>) -> (Vec<u8>, Vec<String>) {
    let mut cache = WallpaperCache::new(MemAssets::with(path, bytes));
    let out = cache.raster(Some(&spec(path, Fit::Center)), Z, 2, 3).to_vec();
    (out, cache.take_diagnostics())
}

#[test]
fn all_six_formats_decode() {
    let want = oracle(&["AB", "CD", "EF"]);
    for (path, format) in [
        ("w.png", Format::Png),
        ("w.bmp", Format::Bmp),
        ("w.gif", Format::Gif),
        ("w.ppm", Format::Ppm),
        ("w.tga", Format::Tga),
    ] {
        let (out, diags) = decode_through(path, codec::encode(&asym(), format));
        assert!(diags.is_empty(), "{path}: {diags:?}");
        assert_eq!(out, want, "{path}");
    }
    let flat = Image::filled(8, 8, Px::new(200, 100, 50));
    let mut cache =
        WallpaperCache::new(MemAssets::with("w.jpg", codec::encode(&flat, Format::Jpeg)));
    let out = cache.raster(Some(&spec("w.jpg", Fit::Center)), Z, 8, 8).to_vec();
    assert!(cache.take_diagnostics().is_empty());
    for px in out.chunks(4) {
        assert!(px[0].abs_diff(200) <= 4 && px[1].abs_diff(100) <= 4 && px[2].abs_diff(50) <= 4);
        assert_eq!(px[3], 255);
    }
}

#[test]
fn gif_uses_first_frame() {
    let (out, diags) =
        decode_through("a.gif", include_bytes!("../../guitools/tests/data/animated.gif").to_vec());
    assert!(diags.is_empty(), "{diags:?}");
    let first =
        codec::decode(include_bytes!("../../guitools/tests/data/animated.gif"), Some(Format::Gif))
            .unwrap();
    let mut cache = WallpaperCache::new(MemAssets::with(
        "a.gif",
        include_bytes!("../../guitools/tests/data/animated.gif").to_vec(),
    ));
    let full =
        cache.raster(Some(&spec("a.gif", Fit::Center)), Z, first.width, first.height).to_vec();
    let expect: Vec<u8> = first
        .pixels
        .iter()
        .flat_map(|p| {
            let c = Rgba { r: p.r, g: p.g, b: p.b, a: p.a }.over_opaque(Z);
            [c.r, c.g, c.b, 255]
        })
        .collect();
    assert_eq!(full, expect);
    assert_eq!(out.len(), 2 * 3 * 4);
}

#[test]
fn sniffing_uses_magic_and_tga_extension_only() {
    assert_eq!(sniff(&codec::encode(&asym(), Format::Png), "x.jpg"), Some(Format::Png));
    assert_eq!(sniff(&codec::encode(&asym(), Format::Bmp), "x"), Some(Format::Bmp));
    assert_eq!(sniff(&codec::encode(&asym(), Format::Gif), "x"), Some(Format::Gif));
    assert_eq!(sniff(&codec::encode(&asym(), Format::Ppm), "x"), Some(Format::Ppm));
    assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0], "x"), Some(Format::Jpeg));
    let tga = codec::encode(&asym(), Format::Tga);
    assert_eq!(sniff(&tga, "x.TGA"), Some(Format::Tga));
    assert_eq!(sniff(&tga, "x.png"), None);
    assert_eq!(sniff(&tga, "x"), None);
    assert_eq!(sniff(b"II*\0rest", "x.tiff"), None);
    assert_eq!(sniff(&codec::encode(&asym(), Format::Ico), "x.ico"), None);
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn png_header(w: u32, h: u32) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = b"IHDR".to_vec();
    chunk.extend_from_slice(&w.to_be_bytes());
    chunk.extend_from_slice(&h.to_be_bytes());
    chunk.extend_from_slice(&[8, 6, 0, 0, 0]);
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(&chunk);
    out.extend_from_slice(&crc32(&chunk).to_be_bytes());
    let mut idat = b"IDAT".to_vec();
    idat.extend_from_slice(&[0x78, 0x9C, 0x03, 0x00]);
    out.extend_from_slice(&4u32.to_be_bytes());
    out.extend_from_slice(&idat);
    out.extend_from_slice(&crc32(&idat).to_be_bytes());
    out
}

fn assert_falls_back(path: &str, assets: MemAssets, needle: &str) {
    let mut cache = WallpaperCache::new(assets);
    let s = spec(path, Fit::Cover);
    assert_eq!(cache.raster(Some(&s), Z, 3, 2), solid(Z, 3, 2).as_slice(), "{path}");
    let diags = cache.take_diagnostics();
    assert_eq!(diags.len(), 1, "{path}: {diags:?}");
    assert!(diags[0].contains(path) && diags[0].contains(needle), "{path}: {diags:?}");
    for (w, h) in [(3, 2), (5, 5)] {
        assert_eq!(
            cache.raster(Some(&s), Rgba::rgb(9, 9, 9), w, h),
            solid(Rgba::rgb(9, 9, 9), w, h).as_slice()
        );
    }
    assert!(cache.take_diagnostics().is_empty(), "{path}: diagnosed twice");
    assert_eq!(cache.stats().rescales, 0);
    cache.invalidate();
    cache.raster(Some(&s), Z, 3, 2);
    assert_eq!(cache.take_diagnostics().len(), 1, "{path}: new revision diagnoses again");
}

#[test]
fn bad_inputs_fall_back_once_per_path_and_revision() {
    assert_falls_back("missing.png", MemAssets::default(), "unavailable");
    assert_falls_back(
        "c.png",
        MemAssets::with("c.png", b"\x89PNG\r\n\x1a\ngarbage".to_vec()),
        "corrupt",
    );
    let mut png = codec::encode(&asym(), Format::Png);
    png.truncate(png.len() / 2);
    assert_falls_back("t.png", MemAssets::with("t.png", png), "corrupt");
    let mut bmp = codec::encode(&asym(), Format::Bmp);
    bmp.truncate(40);
    assert_falls_back("t.bmp", MemAssets::with("t.bmp", bmp), "corrupt");
    assert_falls_back("u.tif", MemAssets::with("u.tif", b"II*\0rest".to_vec()), "unsupported");
    assert_falls_back("e.png", MemAssets::with("e.png", Vec::new()), "unsupported");
    let tga = codec::encode(&asym(), Format::Tga);
    assert_falls_back("t.img", MemAssets::with("t.img", tga), "unsupported");
}

#[test]
fn over_budget_images_are_rejected_before_decoding() {
    assert_falls_back("wide.png", MemAssets::with("wide.png", png_header(8193, 1)), "budget");
    assert_falls_back("huge.png", MemAssets::with("huge.png", png_header(8192, 8192)), "budget");
    assert_falls_back(
        "tall.ppm",
        MemAssets::with("tall.ppm", b"P6\n1 9000\n255\n\0\0\0".to_vec()),
        "budget",
    );
    assert_falls_back(
        "many.ppm",
        MemAssets::with("many.ppm", b"P6\n4096 4097\n255\n\0\0\0".to_vec()),
        "budget",
    );
    assert_falls_back(
        "wide.bmp",
        MemAssets::with("wide.bmp", {
            let mut bmp = codec::encode(&asym(), Format::Bmp);
            bmp[18..22].copy_from_slice(&9000i32.to_le_bytes());
            bmp
        }),
        "budget",
    );
    let mut lying = MemAssets::with("big.png", vec![0x89; MAX_INPUT_BYTES + 1]);
    lying.ignore_limit = true;
    assert_falls_back("big.png", lying, "budget");
    assert_falls_back(
        "big2.png",
        MemAssets::with("big2.png", vec![0x89; MAX_INPUT_BYTES + 1]),
        "unavailable",
    );
}

#[test]
fn fs_assets_enforce_the_limit() {
    let fs = FsAssets;
    assert!(fs.read_bounded("Cargo.toml", 1 << 20).unwrap().starts_with(b"[package]"));
    assert!(fs.read_bounded("Cargo.toml", 10).is_err());
    assert!(fs.read_bounded("/nonexistent/wallpaper.png", 10).is_err());
}

#[test]
fn unchanged_redraw_costs_nothing_and_resize_resamples_from_source() {
    let png = codec::encode(&asym(), Format::Png);
    let assets = MemAssets::with("w.png", png);
    let mut cache = WallpaperCache::new(assets);
    let s = spec("w.png", Fit::Contain);
    let first = cache.raster(Some(&s), Z, 4, 6).to_vec();
    assert_eq!(
        cache.stats(),
        WallpaperStats { reads: 1, decodes: 1, rescales: 1, ..cache.stats() }
    );
    for _ in 0..5 {
        assert_eq!(cache.raster(Some(&s), Z, 4, 6), first.as_slice());
    }
    assert_eq!((cache.stats().reads, cache.stats().decodes, cache.stats().rescales), (1, 1, 1));

    cache.raster(Some(&s), Z, 1, 1);
    let back = cache.raster(Some(&s), Z, 4, 6).to_vec();
    assert_eq!(back, first);
    assert_eq!((cache.stats().decodes, cache.stats().rescales), (1, 3));

    cache.raster(Some(&s), Rgba::rgb(5, 5, 5), 4, 6);
    cache.raster(Some(&spec("w.png", Fit::Fit)), Rgba::rgb(5, 5, 5), 4, 6);
    assert_eq!(
        (cache.stats().decodes, cache.stats().rescales),
        (1, 4),
        "alias keys like its target"
    );
    cache.raster(Some(&spec("w.png", Fit::Tile)), Rgba::rgb(5, 5, 5), 4, 6);
    assert_eq!((cache.stats().decodes, cache.stats().rescales), (1, 5));

    cache.invalidate();
    cache.raster(Some(&spec("w.png", Fit::Tile)), Rgba::rgb(5, 5, 5), 4, 6);
    assert_eq!((cache.stats().reads, cache.stats().decodes, cache.stats().rescales), (2, 2, 6));
}

#[test]
fn solid_only_path_never_decodes_or_rescales() {
    let mut cache = WallpaperCache::new(MemAssets::default());
    assert!(
        matches!(cache.backdrop(None, Rgba::rgb(7, 8, 9), 3, 3), Backdrop::Solid(c) if c == Rgba::rgb(7, 8, 9))
    );
    assert_eq!(
        cache.raster(None, Rgba::rgb(7, 8, 9), 3, 2),
        solid(Rgba::rgb(7, 8, 9), 3, 2).as_slice()
    );
    assert_eq!(
        cache.raster(None, Rgba { r: 7, g: 8, b: 9, a: 0 }, 1, 1),
        solid(Rgba::rgb(7, 8, 9), 1, 1).as_slice()
    );
    let stats = cache.stats();
    assert_eq!((stats.reads, stats.decodes, stats.rescales), (0, 0, 0));
    assert!(cache.take_diagnostics().is_empty());
}

#[test]
fn backdrop_exposes_cached_pixels_and_path_change_redecodes() {
    let mut assets = MemAssets::with("a.png", codec::encode(&asym(), Format::Png));
    assets.files.insert("b.ppm".into(), codec::encode(&asym(), Format::Ppm));
    let mut cache = WallpaperCache::new(assets);
    match cache.backdrop(Some(&spec("a.png", Fit::Stretch)), Z, 2, 3) {
        Backdrop::Pixels(p) => assert_eq!(p, oracle(&["AB", "CD", "EF"]).as_slice()),
        Backdrop::Solid(_) => panic!("expected pixels"),
    }
    cache.raster(Some(&spec("b.ppm", Fit::Stretch)), Z, 2, 3);
    assert_eq!((cache.stats().decodes, cache.stats().rescales), (2, 2));
    assert_eq!(cache.raster(Some(&spec("a.png", Fit::Stretch)), Z, 0, 5), &[] as &[u8]);
}
