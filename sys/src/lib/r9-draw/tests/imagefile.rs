//! Plan 9 `image(6)` files, uncompressed and compressed.

mod common;

use common::compress::compress_image;
use r9_draw::geom::Rectangle;
use r9_draw::imagefile::{ImageFileError, bytes_per_line, parse_chan, read_header, read_image};

fn field(text: &str) -> Vec<u8> {
    format!("{text:>11} ").into_bytes()
}

fn header(chan: &str, r: (i32, i32, i32, i32)) -> Vec<u8> {
    let mut out = field(chan);
    for v in [r.0, r.1, r.2, r.3] {
        out.extend(field(&v.to_string()));
    }
    out
}

fn compressed_file(
    chan: &str,
    r: (i32, i32, i32, i32),
    pixels: &[u8],
    rows_per_block: usize,
) -> Vec<u8> {
    let (_, depth) = parse_chan(chan).unwrap();
    let bpl = bytes_per_line(Rectangle::from_coords(r.0, r.1, r.2, r.3), depth).unwrap();
    compress_image(&header(chan, r), pixels, r.1, bpl, rows_per_block)
}

fn pattern(len: usize) -> Vec<u8> {
    let mut seed = 0x1234_5678u32;
    (0..len)
        .map(|i| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            if (i / 97) % 2 == 0 { (i % 7) as u8 } else { (seed >> 16) as u8 }
        })
        .collect()
}

#[test]
fn channel_strings_follow_strtochan() {
    assert_eq!(parse_chan("r8g8b8a8").unwrap().1, 32);
    assert_eq!(parse_chan("k1").unwrap(), (vec![(b'k', 1)], 1));
    assert_eq!(parse_chan("x8r8g8b8").unwrap().0[0], (b'x', 8));
    for bad in ["", "bgr8", "r8g8b", "k3", "r4g4b4", "q8", "k0"] {
        assert_eq!(parse_chan(bad), None, "{bad}");
    }
}

#[test]
fn bytes_per_line_matches_libdraw() {
    let r = |x0, x1| Rectangle::from_coords(x0, 0, x1, 1);
    assert_eq!(bytes_per_line(r(0, 10), 1), Some(2));
    assert_eq!(bytes_per_line(r(3, 10), 1), Some(2));
    assert_eq!(bytes_per_line(r(9, 17), 1), Some(2));
    assert_eq!(bytes_per_line(r(-3, 5), 1), Some(2));
    assert_eq!(bytes_per_line(r(-3, 5), 32), Some(32));
    assert_eq!(bytes_per_line(r(2, 7), 24), Some(15));
}

#[test]
fn uncompressed_images_report_their_extent() {
    let mut file = header("k8", (0, 0, 3, 2));
    file.extend([1, 2, 3, 4, 5, 6, 0xEE]);
    let image = read_image(&file, 1 << 20).unwrap();
    assert!(!image.header.compressed);
    assert_eq!(image.header.depth, 8);
    assert_eq!(image.pixels, [1, 2, 3, 4, 5, 6]);
    assert_eq!(image.len, 66);
    assert_eq!(read_image(&file[..65], 1 << 20), Err(ImageFileError::TruncatedPixels));
}

#[test]
fn hand_encoded_block_decodes() {
    // Row 0: literal "abc", then a 3-byte match at distance 3 ("abc").
    // Row 1: a 6-byte match at distance 6 (the whole of row 0).
    let block = [0x82, b'a', b'b', b'c', 0x00, 0x02, 0x0C, 0x05];
    let mut file = b"compressed\n".to_vec();
    file.extend(header("k8", (0, 0, 6, 2)));
    file.extend(field("2"));
    file.extend(field(&block.len().to_string()));
    file.extend(block);
    file.extend(b"tail");
    let image = read_image(&file, 1 << 20).unwrap();
    assert!(image.header.compressed);
    assert_eq!(image.pixels, b"abcabcabcabc");
    assert_eq!(image.len, file.len() - 4);
}

#[test]
fn compressed_round_trips_across_blocks_and_the_window() {
    for (chan, r, rows_per_block) in [
        ("k1", (0, 0, 333, 40), 7),
        ("k8", (5, -3, 405, 9), 3),
        ("r8g8b8a8", (-2, 0, 300, 5), 1),
        ("r8g8b8", (0, 0, 17, 64), 64),
    ] {
        let (_, depth) = parse_chan(chan).unwrap();
        let rect = Rectangle::from_coords(r.0, r.1, r.2, r.3);
        let len = bytes_per_line(rect, depth).unwrap() * rect.dy() as usize;
        let pixels = pattern(len);
        let file = compressed_file(chan, r, &pixels, rows_per_block);
        let image = read_image(&file, 1 << 20).unwrap();
        assert_eq!(image.pixels, pixels, "{chan}");
        assert_eq!(image.len, file.len());
        assert_eq!(image.header.rect, rect);
    }
}

#[test]
fn corrupt_compressed_streams_are_refused() {
    let pixels = pattern(64 * 4);
    let good = compressed_file("k8", (0, 0, 64, 4), &pixels, 2);
    let start = 11 + 60;
    let blocked = |maxy: &str, nb: &str, body: &[u8]| {
        let mut f = good[..start].to_vec();
        f.extend(field(maxy));
        f.extend(field(nb));
        f.extend(body);
        f
    };
    let bad =
        |file: &[u8]| matches!(read_image(file, 1 << 20), Err(ImageFileError::BadBlock { .. }));

    assert!(bad(&good[..good.len() - 1]));
    let nb1: usize =
        std::str::from_utf8(&good[start + 12..start + 24]).unwrap().trim().parse().unwrap();
    assert!(bad(&good[..start + 24 + nb1 + 10]));
    assert_eq!(read_image(&good[..start + 10], 1 << 20), Err(ImageFileError::TruncatedPixels));
    assert!(bad(&blocked("0", "4", &[0x83, 1, 2, 3])));
    assert!(bad(&blocked("5", "4", &[0x83, 1, 2, 3])));
    assert!(bad(&blocked("1", "0", &[])));
    assert!(bad(&blocked("1", "6001", &[0; 6001])));
    // A literal running past the 64-byte row end is a phase error.
    let mut over = vec![0xFF];
    over.extend([7; 128]);
    assert!(bad(&blocked("1", &over.len().to_string(), &over)));
    // A match cannot reach before the block's first byte.
    assert!(bad(&blocked("1", "2", &[0x00, 0x00])));
    assert!(bad(&blocked("x", "4", &[0x83, 1, 2, 3])));
}

#[test]
fn sizes_are_bounded_before_allocation() {
    let mut huge = b"compressed\n".to_vec();
    huge.extend(header("r8g8b8a8", (0, 0, 16384, 16384)));
    huge.extend(field("1"));
    huge.extend(field("2"));
    huge.extend([0x7C, 0x00]);
    assert_eq!(read_image(&huge, usize::MAX), Err(ImageFileError::TruncatedPixels));
    assert_eq!(read_image(&huge, 1 << 20), Err(ImageFileError::TooLarge));
    let overflow = header("r8g8b8a8", (-2_147_483_647, 0, 2_147_483_647, 2_147_483_647));
    assert_eq!(read_image(&overflow, usize::MAX), Err(ImageFileError::TooLarge));
    assert_eq!(read_header(&header("k8", (0, 0, -1, 1))), Err(ImageFileError::BadRect));
    assert_eq!(
        read_header(&header("bgr8", (0, 0, 1, 1))),
        Err(ImageFileError::BadChannel("bgr8".into()))
    );
    assert_eq!(read_header(&field("k8")), Err(ImageFileError::TruncatedHeader));
    let mut bad_field = header("k8", (0, 0, 1, 1));
    bad_field[36..48].copy_from_slice(&field("1x"));
    assert_eq!(read_header(&bad_field), Err(ImageFileError::BadField("max.x")));
}
