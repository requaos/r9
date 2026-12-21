//! Host tests for the portable simple-framebuffer core.

use crate::devdraw::{Framebuffer2D, Rect};
use crate::fdt::{DeviceTree, FDT_HEADER_SIZE};
use crate::simplefb::*;

const RGBA: u32 = 0x1234_56AB;

#[test]
fn pixel_formats_names_sizes_and_round_trips() {
    let formats = [
        (PixelFormat::A8R8G8B8, "a8r8g8b8", 4),
        (PixelFormat::X8R8G8B8, "x8r8g8b8", 4),
        (PixelFormat::A8B8G8R8, "a8b8g8r8", 4),
        (PixelFormat::X8B8G8R8, "x8b8g8r8", 4),
        (PixelFormat::R5G6B5, "r5g6b5", 2),
    ];
    for (format, name, bpp) in formats {
        assert_eq!(format.as_str(), name);
        assert_eq!(PixelFormat::from_name(name), Some(format));
        assert_eq!(PixelFormat::from_name(&name.to_ascii_uppercase()), Some(format));
        assert_eq!(format.bytes_per_pixel(), bpp);
    }
    assert_eq!(PixelFormat::from_name("rgb888"), None);
    assert_eq!(PixelFormat::from_name(""), None);

    // R=0x12 G=0x34 B=0x56 A=0xAB, little-endian word and byte order.
    assert_eq!(PixelFormat::A8R8G8B8.pack(RGBA), 0xAB12_3456);
    assert_eq!(PixelFormat::X8R8G8B8.pack(RGBA), 0x0012_3456);
    assert_eq!(PixelFormat::A8B8G8R8.pack(RGBA), 0xAB56_3412);
    assert_eq!(PixelFormat::X8B8G8R8.pack(RGBA), 0x0056_3412);
    // R5=0b00010, G6=0b001101, B5=0b01010 -> 0x11AA.
    assert_eq!(PixelFormat::R5G6B5.pack(RGBA), 0x11AA);

    assert_eq!(PixelFormat::A8R8G8B8.unpack(PixelFormat::A8R8G8B8.pack(RGBA)), RGBA);
    assert_eq!(PixelFormat::A8B8G8R8.unpack(PixelFormat::A8B8G8R8.pack(RGBA)), RGBA);
    // X formats replace the stored filler byte with opaque alpha on decode.
    assert_eq!(
        PixelFormat::X8R8G8B8.unpack(PixelFormat::X8R8G8B8.pack(RGBA)),
        (RGBA & 0xFFFF_FF00) | 0xFF
    );
    assert_eq!(
        PixelFormat::X8B8G8R8.unpack(PixelFormat::X8B8G8R8.pack(RGBA)),
        (RGBA & 0xFFFF_FF00) | 0xFF
    );
    assert_eq!(PixelFormat::X8R8G8B8.unpack(0xFF12_3456), (RGBA & 0xFFFF_FF00) | 0xFF);
    assert_eq!(PixelFormat::X8B8G8R8.unpack(0xFF56_3412), (RGBA & 0xFFFF_FF00) | 0xFF);
    // R5G6B5 expands by bit replication.
    assert_eq!(PixelFormat::R5G6B5.unpack(0x11AA), 0x1034_52FF);
    assert_eq!(PixelFormat::R5G6B5.unpack(0xFFFF), 0xFFFF_FFFF);
    assert_eq!(PixelFormat::R5G6B5.unpack(0), 0x0000_00FF);
    // High bits beyond 16 are ignored for RGB565.
    assert_eq!(PixelFormat::R5G6B5.unpack(0xABCD_11AA), PixelFormat::R5G6B5.unpack(0x11AA));
}

#[test]
fn config_validation_and_geometry() {
    let config = SimpleFbConfig::new(
        0x9000_0000,
        1920 * 1080 * 4,
        1920,
        1080,
        1920 * 4,
        PixelFormat::X8R8G8B8,
    );
    assert_eq!(config.validate(), Ok(()));
    assert_eq!(config.bytes_per_pixel(), 4);
    assert_eq!(config.row_bytes(), 1920 * 4);
    assert_eq!(config.required_size(), Some(1920 * 1080 * 4));

    let base = SimpleFbConfig::new(0, 0x1000, 8, 8, 32, PixelFormat::R5G6B5);
    assert_eq!(base.validate(), Ok(()));
    assert_eq!(base.row_bytes(), 16);
    assert_eq!(base.required_size(), Some(256));

    let zero_w = SimpleFbConfig::new(0, 0x1000, 0, 8, 32, PixelFormat::X8R8G8B8);
    assert!(zero_w.validate().is_err());
    let zero_h = SimpleFbConfig::new(0, 0x1000, 8, 0, 32, PixelFormat::X8R8G8B8);
    assert!(zero_h.validate().is_err());
    let short_stride = SimpleFbConfig::new(0, 0x1000, 8, 8, 24, PixelFormat::X8R8G8B8);
    assert!(short_stride.validate().is_err());
    let small_region = SimpleFbConfig::new(0, 255, 8, 8, 32, PixelFormat::X8R8G8B8);
    assert!(small_region.validate().is_err());
    let exact_region = SimpleFbConfig::new(0, 256, 8, 8, 32, PixelFormat::X8R8G8B8);
    assert_eq!(exact_region.validate(), Ok(()));
    let padded = SimpleFbConfig::new(0, 0x1000, 5, 3, 32, PixelFormat::X8R8G8B8);
    assert_eq!(padded.required_size(), Some(96));
    assert_eq!(padded.validate(), Ok(()));

    let overflow =
        SimpleFbConfig::new(0, u64::MAX, u32::MAX, u32::MAX, u32::MAX, PixelFormat::R5G6B5);
    assert_eq!(overflow.required_size(), Some(0xFFFF_FFFE_0000_0001));
    let huge = SimpleFbConfig::new(0, u64::MAX, 4, 1, u32::MAX, PixelFormat::X8R8G8B8);
    assert_eq!(huge.required_size(), Some(u32::MAX as u64));
}

#[test]
fn pixel_read_write_respects_stride_and_bounds() {
    let config = SimpleFbConfig::new(0, 64, 3, 2, 16, PixelFormat::X8R8G8B8);
    let mut mem = vec![0u8; 64];
    assert!(config.put_pixel(&mut mem, 0, 0, 0xFF00_00FF));
    assert!(config.put_pixel(&mut mem, 2, 1, 0x1122_33FF));
    assert_eq!(config.raw_pixel(&mem, 0, 0), Some(0x00FF_0000));
    assert_eq!(config.raw_pixel(&mem, 2, 1), Some(0x0011_2233));
    assert_eq!(config.pixel(&mem, 0, 0), Some(0xFF00_00FF));
    assert_eq!(config.pixel(&mem, 2, 1), Some(0x1122_33FF));

    // Row 1 starts at byte 16; its third pixel is at 16 + 2 * 4 = 24.
    assert_eq!(&mem[24..28], &[0x33, 0x22, 0x11, 0x00]);
    assert_eq!(&mem[12..16], &[0, 0, 0, 0]);
    assert_eq!(&mem[28..32], &[0, 0, 0, 0]);

    assert!(!config.put_pixel(&mut mem, -1, 0, 0xFFFF_FFFF));
    assert!(!config.put_pixel(&mut mem, 3, 0, 0xFFFF_FFFF));
    assert!(!config.put_pixel(&mut mem, 0, 2, 0xFFFF_FFFF));
    assert_eq!(config.pixel(&mem, -1, 0), None);
    assert_eq!(config.pixel(&mem, 3, 0), None);
    assert_eq!(config.pixel(&mem, 0, 2), None);
    assert_eq!(config.raw_pixel(&mem, 0, 2), None);

    // A short memory slice yields None rather than panicking.
    let empty: [u8; 0] = [];
    assert_eq!(config.pixel(&empty, 0, 0), None);
    assert_eq!(config.raw_pixel(&mem[..15], 0, 1), None);
    let mut short = [0u8; 15];
    assert!(!config.put_pixel(&mut short, 0, 1, 0));
}

#[test]
fn blit_packs_all_formats_exactly() {
    let cases = [
        (PixelFormat::A8R8G8B8, 4usize, 0xAB12_3456u32),
        (PixelFormat::X8R8G8B8, 4, 0x0012_3456),
        (PixelFormat::A8B8G8R8, 4, 0xAB56_3412),
        (PixelFormat::X8B8G8R8, 4, 0x0056_3412),
        (PixelFormat::R5G6B5, 2, 0x11AA),
    ];
    for (format, bpp, raw) in cases {
        let config = SimpleFbConfig::new(0, 64, 1, 1, 16, format);
        let mut mem = vec![0xA5u8; 64];
        let mut fb = Framebuffer2D::new(1, 1, RGBA);
        fb.put_pixel(0, 0, RGBA);
        config.blit(&mut mem, &fb, None).expect("blit");
        assert_eq!(&mem[..bpp], &raw.to_le_bytes()[..bpp], "{format:?}");
        // The stride padding and tail remain sentinel bytes.
        assert!(mem[bpp..].iter().all(|&b| b == 0xA5), "{format:?} touched padding");
        assert_eq!(config.pixel(&mem, 0, 0), Some(format.unpack(raw)));
        assert_eq!(config.raw_pixel(&mem, 0, 0), Some(raw));
    }
}

fn pattern_fb(width: u32, height: u32) -> Framebuffer2D {
    let mut fb = Framebuffer2D::new(width, height, 0);
    for y in 0..height {
        for x in 0..width {
            let r = (x * 37 + y * 11 + 5) & 0xFF;
            let g = (x * 17 + y * 53 + 9) & 0xFF;
            let b = (x * 7 + y * 29 + 3) & 0xFF;
            let a = (x * 13 + y * 19 + 0x40) & 0xFF;
            fb.put_pixel(x as i32, y as i32, (r << 24) | (g << 16) | (b << 8) | a);
        }
    }
    fb
}

#[test]
fn blit_clips_to_smaller_destination_and_preserves_stride_padding() {
    let fb = pattern_fb(6, 5);
    let config = SimpleFbConfig::new(0, 128, 4, 3, 20, PixelFormat::A8B8G8R8);
    let mut mem = vec![0xCCu8; 128];
    config.blit(&mut mem, &fb, None).expect("blit");
    for y in 0..3 {
        for x in 0..4 {
            assert_eq!(config.pixel(&mem, x, y), fb.pixel(x, y), "pixel ({x},{y})");
        }
        // 4 pixels * 4 bytes = 16 bytes per row, stride 20 leaves 4 padding bytes.
        assert!(mem[y as usize * 20 + 16..y as usize * 20 + 20].iter().all(|&b| b == 0xCC));
    }
    // Bytes after the last used row are untouched.
    assert!(mem[3 * 20..].iter().all(|&b| b == 0xCC));
}

#[test]
fn blit_clips_to_smaller_source() {
    let fb = pattern_fb(3, 2);
    let config = SimpleFbConfig::new(0, 256, 5, 4, 32, PixelFormat::A8R8G8B8);
    let mut mem = vec![0x5Au8; 256];
    config.blit(&mut mem, &fb, None).expect("blit");
    for y in 0..4 {
        for x in 0..5 {
            if x < 3 && y < 2 {
                assert_eq!(config.pixel(&mem, x, y), fb.pixel(x, y), "copied pixel ({x},{y})");
            } else {
                assert_eq!(
                    config.raw_pixel(&mem, x, y),
                    Some(0x5A5A_5A5A),
                    "untouched pixel ({x},{y})"
                );
            }
        }
    }
}

#[test]
fn dirty_rect_blits_intersect_source_destination_and_dirty_bounds() {
    let fb = pattern_fb(8, 8);
    let config = SimpleFbConfig::new(0, 512, 6, 6, 32, PixelFormat::A8R8G8B8);
    let sentinel = config.format.pack(0x00FF_00FF);
    let mut mem = vec![0u8; 512];
    for y in 0..6 {
        for x in 0..6 {
            assert!(config.put_pixel(&mut mem, x, y, 0x00FF_00FF));
        }
    }
    let original = mem.clone();
    let dirty = Rect::from_coords(1, 1, 4, 4);
    config.blit(&mut mem, &fb, Some(dirty)).expect("dirty blit");
    for y in 0..6 {
        for x in 0..6 {
            let inside = (1..4).contains(&x) && (1..4).contains(&y);
            if inside {
                assert_eq!(config.pixel(&mem, x, y), fb.pixel(x, y), "dirty ({x},{y})");
            } else {
                assert_eq!(config.pixel(&mem, x, y), Some(0x00FF_00FF), "outside dirty ({x},{y})");
            }
        }
    }
    assert_eq!(config.raw_pixel(&mem, 0, 0), Some(sentinel));
    assert_eq!(&mem[..4], &original[..4]);

    // Negative and oversized dirty rectangles clip to the screen.
    let mut clipped = original.clone();
    let dirty = Rect::from_coords(-5, -3, 2, 2);
    config.blit(&mut clipped, &fb, Some(dirty)).expect("clipped blit");
    for y in 0..6 {
        for x in 0..6 {
            if x < 2 && y < 2 {
                assert_eq!(config.pixel(&clipped, x, y), fb.pixel(x, y));
            } else {
                assert_eq!(config.pixel(&clipped, x, y), Some(0x00FF_00FF));
            }
        }
    }

    let mut beyond = original.clone();
    let dirty = Rect::from_coords(5, 5, 99, 99);
    config.blit(&mut beyond, &fb, Some(dirty)).expect("clipped edge");
    assert_eq!(config.pixel(&beyond, 5, 5), fb.pixel(5, 5));
    for y in 0..5 {
        for x in 0..5 {
            assert_eq!(config.pixel(&beyond, x, y), Some(0x00FF_00FF));
        }
    }

    // Dirty rectangles wholly outside, empty or inverted touch nothing.
    for dirty in [
        Rect::from_coords(6, 0, 10, 10),
        Rect::from_coords(0, 6, 10, 10),
        Rect::from_coords(-10, -10, 0, 0),
        Rect::from_coords(3, 2, 3, 5),
        Rect::from_coords(4, 4, 2, 2),
    ] {
        let mut untouched = original.clone();
        config.blit(&mut untouched, &fb, Some(dirty)).expect("empty dirty");
        assert_eq!(untouched, original, "dirty {dirty:?} wrote bytes");
    }

    // Source clipping also limits the dirty rectangle.
    let small = pattern_fb(2, 2);
    let mut source_clip = original.clone();
    config
        .blit(&mut source_clip, &small, Some(Rect::from_coords(1, 1, 6, 6)))
        .expect("source clip");
    for y in 0..6 {
        for x in 0..6 {
            if x == 1 && y == 1 {
                assert_eq!(config.pixel(&source_clip, x, y), small.pixel(1, 1));
            } else {
                assert_eq!(config.pixel(&source_clip, x, y), Some(0x00FF_00FF));
            }
        }
    }
}

#[test]
fn clip_dirty_reports_the_intersection() {
    let fb = Framebuffer2D::new(4, 3, 0);
    let config = SimpleFbConfig::new(0, 0x1000, 6, 5, 24, PixelFormat::X8R8G8B8);
    assert_eq!(
        config.clip_dirty(&fb, None),
        Some(Rect::from_coords(0, 0, 4, 3)),
        "None clips to min(fb, screen)"
    );
    assert_eq!(
        config.clip_dirty(&fb, Some(Rect::from_coords(-2, 1, 99, 99))),
        Some(Rect::from_coords(0, 1, 4, 3))
    );
    assert_eq!(config.clip_dirty(&fb, Some(Rect::from_coords(4, 0, 8, 8))), None);
    assert_eq!(config.clip_dirty(&fb, Some(Rect::from_coords(0, 3, 2, 4))), None);
    assert_eq!(config.clip_dirty(&fb, Some(Rect::from_coords(2, 2, 2, 3))), None);
}

#[test]
fn blit_rejects_short_buffer_and_invalid_config() {
    let fb = Framebuffer2D::new(4, 4, 0xFFFF_FFFF);
    let config = SimpleFbConfig::new(0, 256, 4, 4, 16, PixelFormat::R5G6B5);
    let mut short = vec![0u8; 63];
    assert_eq!(config.blit(&mut short, &fb, None), Err("simplefb: destination buffer too small"));
    assert!(short.iter().all(|&b| b == 0));
    let mut exact = vec![0u8; 64];
    assert_eq!(config.blit(&mut exact, &fb, None), Ok(()));
    assert_eq!(config.blit(&mut exact, &fb, Some(Rect::from_coords(0, 0, 0, 0))), Ok(()));

    let bad = SimpleFbConfig::new(0, 16, 4, 4, 16, PixelFormat::R5G6B5);
    let mut buf = vec![0u8; 64];
    assert_eq!(bad.blit(&mut buf, &fb, None), Err("simplefb: framebuffer region too small"));
}

fn push_bytes(words: &mut Vec<u32>, bytes: &[u8]) {
    for chunk in bytes.chunks(4) {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        words.push(u32::from_be_bytes(word));
    }
}

struct DtbBuilder {
    words: Vec<u32>,
    strings: Vec<u8>,
}

impl DtbBuilder {
    fn new() -> Self {
        Self { words: Vec::new(), strings: Vec::new() }
    }

    fn intern(&mut self, name: &str) -> u32 {
        self.strings.extend_from_slice(name.as_bytes());
        self.strings.push(0);
        (self.strings.len() - name.len() - 1) as u32
    }

    fn begin_node(&mut self, name: &str) {
        self.words.push(0x1);
        let mut bytes = name.as_bytes().to_vec();
        bytes.push(0);
        push_bytes(&mut self.words, &bytes);
    }

    fn end_node(&mut self) {
        self.words.push(0x2);
    }

    fn prop_bytes(&mut self, name: &str, value: &[u8]) {
        let nameoff = self.intern(name);
        self.words.push(0x3);
        self.words.push(value.len() as u32);
        self.words.push(nameoff);
        push_bytes(&mut self.words, value);
    }

    fn prop_u32(&mut self, name: &str, value: u32) {
        self.prop_bytes(name, &value.to_be_bytes());
    }

    fn prop_string(&mut self, name: &str, value: &str) {
        let mut bytes = value.as_bytes().to_vec();
        bytes.push(0);
        self.prop_bytes(name, &bytes);
    }

    fn prop_reg(&mut self, addr: u64, size: u64, addr_cells: usize, size_cells: usize) {
        let mut bytes = Vec::new();
        if addr_cells == 2 {
            bytes.extend_from_slice(&((addr >> 32) as u32).to_be_bytes());
            bytes.extend_from_slice(&(addr as u32).to_be_bytes());
        } else {
            bytes.extend_from_slice(&(addr as u32).to_be_bytes());
        }
        if size_cells == 2 {
            bytes.extend_from_slice(&((size >> 32) as u32).to_be_bytes());
            bytes.extend_from_slice(&(size as u32).to_be_bytes());
        } else {
            bytes.extend_from_slice(&(size as u32).to_be_bytes());
        }
        self.prop_bytes("reg", &bytes);
    }

    fn finish(mut self) -> Vec<u8> {
        self.words.push(0x9);
        let rsv_off = FDT_HEADER_SIZE;
        let rsv_len = 16usize;
        let struct_off = rsv_off + rsv_len;
        let struct_len = self.words.len() * 4;
        let strings_off = struct_off + struct_len;
        let total = strings_off + self.strings.len();
        let mut out = vec![0u8; total];
        let mut put = |off: usize, value: u32| {
            out[off..off + 4].copy_from_slice(&value.to_be_bytes());
        };
        put(0, 0xd00d_feed);
        put(4, total as u32);
        put(8, struct_off as u32);
        put(12, strings_off as u32);
        put(16, rsv_off as u32);
        put(20, 17);
        put(24, 16);
        put(28, 0);
        put(32, self.strings.len() as u32);
        put(36, struct_len as u32);
        for (i, &word) in self.words.iter().enumerate() {
            put(struct_off + i * 4, word);
        }
        out[strings_off..].copy_from_slice(&self.strings);
        out
    }
}

#[allow(clippy::too_many_arguments)]
fn simplefb_node(
    b: &mut DtbBuilder,
    name: &str,
    compat: &str,
    addr: u64,
    size: u64,
    width: u32,
    height: u32,
    stride: u32,
    format: &str,
    addr_cells: usize,
    size_cells: usize,
) {
    b.begin_node(name);
    b.prop_string("compatible", compat);
    b.prop_reg(addr, size, addr_cells, size_cells);
    b.prop_u32("width", width);
    b.prop_u32("height", height);
    b.prop_u32("stride", stride);
    b.prop_string("format", format);
    b.end_node();
}

fn minimal_dtb(format: &str, stride: u32, size: u64) -> Vec<u8> {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.prop_string("compatible", "rockchip,rk3588s");
    b.begin_node("chosen");
    simplefb_node(
        &mut b,
        "framebuffer",
        "simple-framebuffer",
        0x0,
        size,
        1920,
        1080,
        stride,
        format,
        2,
        2,
    );
    b.end_node();
    b.end_node();
    b.finish()
}

#[test]
fn fdt_parses_simple_framebuffer_under_chosen_with_root_cells() {
    let blob = minimal_dtb("a8r8g8b8", 1920 * 4, 0x20_00000);
    let dt = DeviceTree::new(&blob).expect("dt");
    let config = SimpleFbConfig::from_fdt(&dt).expect("parse");
    assert_eq!(
        config,
        SimpleFbConfig::new(0x0, 0x20_00000, 1920, 1080, 1920 * 4, PixelFormat::A8R8G8B8)
    );
    assert_eq!(parse_fdt(&dt), Ok(config));
    let node = find_fdt_node(&dt).expect("node");
    assert_eq!(parse_fdt_node(&dt, node), Ok(config));
    assert_eq!(SimpleFramebuffer::from_fdt(&dt).unwrap().config(), &config);
}

#[test]
fn fdt_parses_root_node_and_all_format_names() {
    let cases = [
        ("a8r8g8b8", PixelFormat::A8R8G8B8),
        ("x8r8g8b8", PixelFormat::X8R8G8B8),
        ("a8b8g8r8", PixelFormat::A8B8G8R8),
        ("x8b8g8r8", PixelFormat::X8B8G8R8),
        ("r5g6b5", PixelFormat::R5G6B5),
    ];
    for (name, format) in cases {
        let mut b = DtbBuilder::new();
        b.begin_node("");
        b.prop_u32("#address-cells", 2);
        b.prop_u32("#size-cells", 2);
        b.begin_node("framebuffer@90000000");
        b.prop_string("compatible", "simple-framebuffer");
        b.prop_reg(0x9_0000_0000, 0x1000_0000, 2, 2);
        b.prop_u32("width", 64);
        b.prop_u32("height", 32);
        b.prop_u32("stride", 64 * format.bytes_per_pixel() as u32 + 8);
        b.prop_string("format", name);
        b.end_node();
        b.end_node();
        let blob = b.finish();
        let dt = DeviceTree::new(&blob).expect("dt");
        let config = parse_fdt(&dt).expect("parse");
        assert_eq!(config.phys_addr, 0x9_0000_0000);
        assert_eq!(config.size, 0x1000_0000);
        assert_eq!(config.width, 64);
        assert_eq!(config.height, 32);
        assert_eq!(config.stride, 64 * format.bytes_per_pixel() as u32 + 8);
        assert_eq!(config.format, format);
    }
}

#[test]
fn fdt_parses_32_bit_reg_cells_and_fallback_compatibles() {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 1);
    b.prop_u32("#size-cells", 1);
    simplefb_node(
        &mut b,
        "fb",
        "allwinner,simple-framebuffer",
        0x3F00_0000,
        0x00A0_0000,
        1024,
        768,
        4096,
        "r5g6b5",
        1,
        1,
    );
    b.end_node();
    let blob = b.finish();
    let dt = DeviceTree::new(&blob).expect("dt");
    let config = SimpleFbConfig::from_fdt(&dt).expect("parse");
    assert_eq!(
        config,
        SimpleFbConfig::new(0x3F00_0000, 0x00A0_0000, 1024, 768, 4096, PixelFormat::R5G6B5)
    );
}

#[test]
fn fdt_skips_disabled_nodes_and_picks_the_next_enabled_one() {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.begin_node("fb0");
    b.prop_string("compatible", "simple-framebuffer");
    b.prop_string("status", "disabled");
    b.prop_reg(0x1000, 0x1000, 2, 2);
    b.prop_u32("width", 8);
    b.prop_u32("height", 8);
    b.prop_u32("stride", 32);
    b.prop_string("format", "x8r8g8b8");
    b.end_node();
    b.begin_node("fb1");
    b.prop_string("compatible", "amlogic,simple-framebuffer");
    b.prop_string("status", "okay");
    b.prop_reg(0x8010_0000, 0x400000, 2, 2);
    b.prop_u32("width", 16);
    b.prop_u32("height", 16);
    b.prop_u32("stride", 72);
    b.prop_string("format", "x8r8g8b8");
    b.end_node();
    b.end_node();
    let blob = b.finish();
    let dt = DeviceTree::new(&blob).expect("dt");
    let config = SimpleFbConfig::from_fdt(&dt).expect("parse");
    assert_eq!(config.phys_addr, 0x8010_0000);
    assert_eq!(config.width, 16);
    assert_eq!(config.stride, 72);
}

#[test]
fn fdt_errors_are_reported_for_malformed_nodes() {
    let empty_blob = {
        let mut b = DtbBuilder::new();
        b.begin_node("");
        b.end_node();
        b.finish()
    };
    let no_node = DeviceTree::new(&empty_blob).expect("dt");
    assert_eq!(SimpleFbConfig::from_fdt(&no_node), Err("simplefb: no simple-framebuffer node"));

    let bad_format = minimal_dtb("rgb888", 7680, 0x20_00000);
    let dt = DeviceTree::new(&bad_format).expect("dt");
    assert_eq!(SimpleFbConfig::from_fdt(&dt), Err("simplefb: unsupported pixel format"));

    let short_stride = minimal_dtb("x8r8g8b8", 7676, 0x20_00000);
    let dt = DeviceTree::new(&short_stride).expect("dt");
    assert_eq!(SimpleFbConfig::from_fdt(&dt), Err("simplefb: stride smaller than row"));

    let small_region = minimal_dtb("x8r8g8b8", 7680, 7680 * 1080 - 1);
    let dt = DeviceTree::new(&small_region).expect("dt");
    assert_eq!(SimpleFbConfig::from_fdt(&dt), Err("simplefb: framebuffer region too small"));

    let mutate_and_parse =
        |drop_prop: &str, reg_len: Option<usize>| -> Result<SimpleFbConfig, &'static str> {
            let mut b = DtbBuilder::new();
            b.begin_node("");
            b.prop_u32("#address-cells", 2);
            b.prop_u32("#size-cells", 2);
            b.begin_node("fb");
            b.prop_string("compatible", "simple-framebuffer");
            match reg_len {
                Some(len) => {
                    let bytes = vec![0u8; len];
                    b.prop_bytes("reg", &bytes);
                }
                None if drop_prop != "reg" => b.prop_reg(0, 0x1000, 2, 2),
                _ => {}
            }
            if drop_prop != "width" {
                b.prop_u32("width", 8);
            }
            if drop_prop != "height" {
                b.prop_u32("height", 8);
            }
            if drop_prop != "stride" {
                b.prop_u32("stride", 32);
            }
            if drop_prop != "format" {
                b.prop_string("format", "x8r8g8b8");
            }
            b.end_node();
            b.end_node();
            let blob = b.finish();
            let dt = DeviceTree::new(&blob).expect("dt");
            SimpleFbConfig::from_fdt(&dt)
        };

    assert_eq!(mutate_and_parse("reg", None), Err("simplefb: node has no reg property"));
    assert_eq!(mutate_and_parse("width", None), Err("simplefb: missing or invalid width"));
    assert_eq!(mutate_and_parse("height", None), Err("simplefb: missing or invalid height"));
    assert_eq!(mutate_and_parse("stride", None), Err("simplefb: missing or invalid stride"));
    assert_eq!(mutate_and_parse("format", None), Err("simplefb: missing format"));
    assert_eq!(mutate_and_parse("", Some(6)), Err("simplefb: reg is not cell aligned"));
    assert_eq!(mutate_and_parse("", Some(4)), Err("simplefb: reg property is too short"));
    assert_eq!(mutate_and_parse("", Some(16)), Err("simplefb: reg has zero size"));
}

fn gop_mode_bytes(info: &GopModeInfo) -> [u8; GOP_MODE_INFO_LEN] {
    let mut bytes = [0u8; GOP_MODE_INFO_LEN];
    let mut put = |off: usize, value: u32| {
        bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
    };
    put(0, info.version);
    put(4, info.horizontal_resolution);
    put(8, info.vertical_resolution);
    put(12, info.pixel_format);
    put(16, info.pixel_information[0]);
    put(20, info.pixel_information[1]);
    put(24, info.pixel_information[2]);
    put(28, info.pixel_information[3]);
    put(32, info.pixels_per_scan_line);
    bytes
}

#[test]
fn gop_mode_info_parses_little_endian_layout() {
    let info = GopModeInfo::new(1280, 720, GOP_PIXEL_BGRX, [0; 4], 1280);
    let bytes = gop_mode_bytes(&info);
    assert_eq!(GopModeInfo::parse(&bytes), Ok(info));
    assert_eq!(parse_gop_mode_info(&bytes), Ok(info));
    assert_eq!(
        GopModeInfo::parse(&bytes[..GOP_MODE_INFO_LEN - 1]),
        Err("simplefb: truncated GOP mode info")
    );
    let mut padded = bytes.to_vec();
    padded.extend_from_slice(&[1, 2, 3, 4]);
    assert_eq!(GopModeInfo::parse(&padded), Ok(info));

    let bitmask = GopModeInfo::new(800, 600, GOP_PIXEL_BITMASK, [1, 2, 3, 4], 800);
    assert_eq!(GopModeInfo::parse(&gop_mode_bytes(&bitmask)), Ok(bitmask));
}

#[test]
fn gop_adapts_rgbx_bgrx_and_bitmask_formats() {
    let rgbx = GopModeInfo::new(2, 1, GOP_PIXEL_RGBX, [0; 4], 2);
    assert_eq!(rgbx.pixel_format(), Ok(PixelFormat::X8B8G8R8));
    let bgrx = GopModeInfo::new(2, 1, GOP_PIXEL_BGRX, [0; 4], 2);
    assert_eq!(bgrx.pixel_format(), Ok(PixelFormat::X8R8G8B8));

    // Prove the endianness mapping: BGRX stores B,G,R,X, RGBX stores R,G,B,X.
    let fb = {
        let mut fb = Framebuffer2D::new(1, 1, 0);
        fb.put_pixel(0, 0, RGBA);
        fb
    };
    let bgrx_config = bgrx.to_config(0x8000_0000, 0x1000).expect("bgrx config");
    let mut bgrx_mem = vec![0u8; 0x1000];
    bgrx_config.blit(&mut bgrx_mem, &fb, None).expect("bgrx blit");
    assert_eq!(&bgrx_mem[..4], &[0x56, 0x34, 0x12, 0x00]);
    let rgbx_config = rgbx.to_config(0x8000_0000, 0x1000).expect("rgbx config");
    let mut rgbx_mem = vec![0u8; 0x1000];
    rgbx_config.blit(&mut rgbx_mem, &fb, None).expect("rgbx blit");
    assert_eq!(&rgbx_mem[..4], &[0x12, 0x34, 0x56, 0x00]);

    let cases = [
        ([0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0], PixelFormat::X8R8G8B8),
        ([0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000], PixelFormat::A8R8G8B8),
        ([0x0000_00FF, 0x0000_FF00, 0x00FF_0000, 0], PixelFormat::X8B8G8R8),
        ([0x0000_00FF, 0x0000_FF00, 0x00FF_0000, 0xFF00_0000], PixelFormat::A8B8G8R8),
        ([0x0000_F800, 0x0000_07E0, 0x0000_001F, 0], PixelFormat::R5G6B5),
    ];
    for (masks, format) in cases {
        let mode = GopModeInfo::new(4, 2, GOP_PIXEL_BITMASK, masks, 4);
        assert_eq!(mode.pixel_format(), Ok(format));
        let config = mode.to_config(0x1000_0000, 0x1000).expect("bitmask config");
        assert_eq!(config.format, format);
    }
    let unsupported = GopModeInfo::new(4, 2, GOP_PIXEL_BITMASK, [1, 2, 3, 4], 4);
    assert_eq!(unsupported.pixel_format(), Err("simplefb: unsupported GOP bitmask format"));
    let blt_only = GopModeInfo::new(4, 2, GOP_PIXEL_BLT_ONLY, [0; 4], 4);
    assert_eq!(blt_only.pixel_format(), Err("simplefb: GOP has no linear framebuffer"));
    let unknown = GopModeInfo::new(4, 2, 7, [0; 4], 4);
    assert_eq!(unknown.pixel_format(), Err("simplefb: unknown GOP pixel format"));
}

#[test]
fn gop_stride_validation_and_config_construction() {
    let mode = GopModeInfo::new(3, 2, GOP_PIXEL_BGRX, [0; 4], 4);
    assert_eq!(mode.stride_bytes(), Ok(16));
    let config = mode.to_config(0x2_0000_0000, 0x2000).expect("config");
    assert_eq!(config, SimpleFbConfig::new(0x2_0000_0000, 0x2000, 3, 2, 16, PixelFormat::X8R8G8B8));
    assert_eq!(SimpleFbConfig::from_gop(&mode, 0x2_0000_0000, 0x2000), Ok(config));
    assert_eq!(config.validate(), Ok(()));

    let narrow = GopModeInfo::new(8, 2, GOP_PIXEL_BGRX, [0; 4], 7);
    assert_eq!(narrow.stride_bytes(), Err("simplefb: GOP pixels_per_scan_line smaller than width"));
    assert!(narrow.to_config(0x1000, 0x1000).is_err());

    let zero_w = GopModeInfo::new(0, 2, GOP_PIXEL_BGRX, [0; 4], 4);
    assert_eq!(zero_w.stride_bytes(), Err("simplefb: GOP mode has zero dimension"));
    let zero_h = GopModeInfo::new(4, 0, GOP_PIXEL_BGRX, [0; 4], 4);
    assert_eq!(zero_h.stride_bytes(), Err("simplefb: GOP mode has zero dimension"));

    let overflow = GopModeInfo::new(1, 1, GOP_PIXEL_BGRX, [0; 4], u32::MAX);
    assert_eq!(overflow.stride_bytes(), Err("simplefb: GOP stride overflows"));

    // framebuffer_size must cover stride * height.
    let small = mode.to_config(0x1000, 31);
    assert_eq!(small.err(), Some("simplefb: framebuffer region too small"));
    assert!(mode.to_config(0x1000, 32).is_ok());

    let r565 = GopModeInfo::new(2, 2, GOP_PIXEL_BITMASK, [0xF800, 0x07E0, 0x001F, 0], 2);
    assert_eq!(r565.stride_bytes(), Ok(4));
    assert!(r565.to_config(0x1000, 8).is_ok());
    assert_eq!(r565.to_config(0x1000, 7).err(), Some("simplefb: framebuffer region too small"));
}

#[test]
fn simple_framebuffer_core_presents_and_reads_back() {
    let mut fb = Framebuffer2D::new(4, 3, 0);
    fb.fill_rect(Rect::from_coords(0, 0, 4, 3), 0x1122_33FF);
    let config = SimpleFbConfig::new(0x9000_0000, 256, 4, 3, 16, PixelFormat::A8B8G8R8);
    let mut surface = SimpleFramebuffer::new(config).expect("surface");
    assert_eq!(surface.bytes().len(), 48);
    assert_eq!(surface.config(), &config);
    surface.present(&fb, None).expect("present");
    assert_eq!(surface.pixel(0, 0), Some(0x1122_33FF));
    assert_eq!(surface.pixel(3, 2), Some(0x1122_33FF));
    assert_eq!(surface.raw_pixel(0, 0), Some(config.format.pack(0x1122_33FF)));

    assert!(surface.put_pixel(1, 1, 0xAABB_CCDD));
    assert_eq!(surface.pixel(1, 1), Some(0xAABB_CCDD));
    assert!(!surface.put_pixel(4, 0, 0));

    fb.put_pixel(2, 2, 0xFF00_00FF);
    surface.blit(&fb, Some(Rect::from_coords(2, 2, 3, 3))).expect("dirty present");
    assert_eq!(surface.pixel(2, 2), Some(0xFF00_00FF));
    assert_eq!(surface.pixel(1, 1), Some(0xAABB_CCDD), "outside dirty rect untouched");

    let mode = GopModeInfo::new(4, 3, GOP_PIXEL_BGRX, [0; 4], 4);
    let mut gop = SimpleFramebuffer::from_gop(&mode, 0x9000_0000, 256).expect("gop surface");
    gop.present(&fb, None).expect("gop present");
    assert_eq!(gop.pixel(2, 2), Some(0xFF00_00FF));
    assert_eq!(gop.config().format, PixelFormat::X8R8G8B8);

    let blob = minimal_dtb("r5g6b5", 1920 * 2, 0x40_0000);
    let dt = DeviceTree::new(&blob).expect("dt");
    let mut from_fdt = SimpleFramebuffer::from_fdt(&dt).expect("fdt surface");
    from_fdt.present(&fb, None).expect("fdt present");
    assert_eq!(from_fdt.config().format, PixelFormat::R5G6B5);
    assert_eq!(from_fdt.pixel(2, 2).map(|p| p & 0xFF00_0000), Some(0xFF00_0000));

    let bad = SimpleFbConfig::new(0, 8, 4, 4, 16, PixelFormat::X8R8G8B8);
    assert_eq!(SimpleFramebuffer::new(bad).err(), Some("simplefb: framebuffer region too small"));
}

#[test]
fn scanout_flush_alias_matches_blit_contract() {
    let mut fb = Framebuffer2D::new(2, 2, 0);
    fb.put_pixel(0, 0, 0x0102_03FF);
    fb.put_pixel(1, 1, 0xFE9C_8DFF);
    let config = SimpleFbConfig::new(0, 64, 2, 2, 8, PixelFormat::R5G6B5);
    let mut a = vec![0u8; 64];
    let mut b = vec![0u8; 64];
    let dirty = Some(Rect::from_coords(1, 0, 2, 2));
    config.scanout_flush(&mut a, &fb, dirty).expect("flush alias");
    config.blit(&mut b, &fb, dirty).expect("blit");
    assert_eq!(a, b);
    assert_eq!(config.raw_pixel(&a, 0, 0), Some(0));
    assert_eq!(
        config.pixel(&a, 1, 1),
        Some(PixelFormat::R5G6B5.unpack(PixelFormat::R5G6B5.pack(0xFE9C_8DFF)))
    );
}
