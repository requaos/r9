//! Golden byte layouts and an end-to-end display session over a recording
//! transport.  The offsets asserted here are exactly what
//! `tools/r9term/crates/r9term-draw/src/devdraw_srv.rs` reads.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use r9_draw::color::{Color, RGBA32};
use r9_draw::display::{Display, DrawTransport};
use r9_draw::frame::Frame;
use r9_draw::geom::{Point, Rectangle, ZP};
use r9_draw::wire::{self, DrawCtl, PorterDuff};

#[derive(Clone, Default)]
struct Recording {
    bytes: Rc<RefCell<Vec<u8>>>,
}

impl Recording {
    fn take(&self) -> Vec<u8> {
        self.bytes.borrow_mut().clone()
    }
}

impl DrawTransport for Recording {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.bytes.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }
}

fn packet_len(buf: &[u8]) -> usize {
    match buf[0] {
        b'b' => 51,
        b'c' => 22,
        b'd' => 45,
        b'D' => 2,
        b'f' => 5,
        b'O' => 2,
        b'o' => 21,
        b'v' => 1,
        b'y' | b'Y' => {
            let x0 = i32::from_le_bytes(buf[5..9].try_into().unwrap());
            let y0 = i32::from_le_bytes(buf[9..13].try_into().unwrap());
            let x1 = i32::from_le_bytes(buf[13..17].try_into().unwrap());
            let y1 = i32::from_le_bytes(buf[17..21].try_into().unwrap());
            21 + (x1 - x0).max(0) as usize * (y1 - y0).max(0) as usize * 4
        }
        other => panic!("unexpected opcode {other:#x}"),
    }
}

fn decode_ops(buf: &[u8]) -> Vec<u8> {
    let mut ops = Vec::new();
    let mut pos = 0;
    while pos < buf.len() {
        let len = packet_len(&buf[pos..]);
        ops.push(buf[pos]);
        pos += len;
    }
    assert_eq!(pos, buf.len());
    ops
}

#[test]
fn alloc_clip_draw_origin_free_and_flush_are_golden() {
    let alloc = wire::encode_alloc(
        10,
        0,
        RGBA32,
        true,
        Rectangle::from_coords(0, 0, 1, 1),
        Rectangle::from_coords(-0x3FFF_FFFF, -0x3FFF_FFFF, 0x3FFF_FFFF, 0x3FFF_FFFF),
        Color::RED.0,
    );
    assert_eq!(alloc.len(), 51);
    assert_eq!(&alloc[..5], &[b'b', 10, 0, 0, 0]);
    assert_eq!(u32::from_le_bytes(alloc[10..14].try_into().unwrap()), 0x0818_2848);
    assert_eq!(alloc[14], 1);
    assert_eq!(i32::from_le_bytes(alloc[15..19].try_into().unwrap()), 0);
    assert_eq!(i32::from_le_bytes(alloc[31..35].try_into().unwrap()), -0x3FFF_FFFF);
    assert_eq!(i32::from_le_bytes(alloc[43..47].try_into().unwrap()), 0x3FFF_FFFF);
    assert_eq!(u32::from_le_bytes(alloc[47..51].try_into().unwrap()), Color::RED.0);

    let clip = wire::encode_clip(10, false, Rectangle::from_coords(1, 2, 3, 4));
    assert_eq!(clip.len(), 22);
    assert_eq!(u32::from_le_bytes(clip[1..5].try_into().unwrap()), 10);
    assert_eq!(clip[5], 0);
    assert_eq!(i32::from_le_bytes(clip[18..22].try_into().unwrap()), 4);

    let r = Rectangle::from_coords(2, 3, 4, 5);
    let draw = wire::encode_draw(0, 10, 0, r, Point::new(1, 1), Point::new(6, 7));
    assert_eq!(draw.len(), 45);
    assert_eq!(&draw[..13], &[b'd', 0, 0, 0, 0, 10, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(i32::from_le_bytes(draw[29..33].try_into().unwrap()), 1);
    assert_eq!(i32::from_le_bytes(draw[33..37].try_into().unwrap()), 1);
    assert_eq!(i32::from_le_bytes(draw[37..41].try_into().unwrap()), 6);
    assert_eq!(i32::from_le_bytes(draw[41..45].try_into().unwrap()), 7);

    assert_eq!(wire::encode_origin(10, Point::new(5, 6), Point::new(7, 8)).len(), 21);
    assert_eq!(wire::encode_free(10), vec![b'f', 10, 0, 0, 0]);
    assert_eq!(wire::encode_porter_duff(PorterDuff::SoverD), [b'O', PorterDuff::SoverD as u8]);
    assert_eq!(wire::encode_flush(), [b'v']);

    let y = wire::encode_load(10, Rectangle::from_coords(0, 0, 2, 2), &[0x11; 16], 4).unwrap();
    assert_eq!(y.len(), 37);
    assert_eq!(&y[..5], &[b'y', 10, 0, 0, 0]);
    assert_eq!(i32::from_le_bytes(y[5..9].try_into().unwrap()), 0);
    assert_eq!(i32::from_le_bytes(y[13..17].try_into().unwrap()), 2);
    assert_eq!(&y[21..], &[0x11; 16]);
}

#[test]
fn ctl_record_round_trips_at_144_bytes() {
    let ctl = DrawCtl {
        client_id: 4,
        image_id: 0,
        channel: RGBA32,
        replicated: false,
        rect: Rectangle::from_coords(0, 0, 640, 480),
        clipr: Rectangle::from_coords(0, 0, 640, 480),
    };
    let bytes = wire::encode_ctl(&ctl).unwrap();
    assert_eq!(bytes.len(), 144);
    assert!(std::str::from_utf8(&bytes).unwrap().contains("r8g8b8a8"));
    assert_eq!(wire::parse_ctl(&bytes).unwrap(), ctl);
    assert_eq!(wire::parse_new_ctl(&bytes).unwrap(), ctl);
}

#[test]
fn display_session_emits_b_y_b_d_f_v_in_order() {
    let recording = Recording::default();
    let mut display = Display::new(recording.clone(), Rectangle::from_coords(0, 0, 64, 64), RGBA32);
    let rect = Rectangle::from_coords(0, 0, 2, 2);
    let mut image = display.alloc_image(rect, RGBA32, false, Color::WHITE).unwrap();
    image.load_pixels(rect, &[0xFF; 16], 4).unwrap();
    display.screen.draw(rect, &image, None, ZP).unwrap();
    drop(image);
    display.flush().unwrap();

    let bytes = recording.take();
    let ops = decode_ops(&bytes);
    assert_eq!(ops, vec![b'b', b'y', b'b', b'd', b'f', b'v']);

    let alloc = &bytes[..51];
    assert_eq!(u32::from_le_bytes(alloc[1..5].try_into().unwrap()), 10);
    assert_eq!(u32::from_le_bytes(alloc[10..14].try_into().unwrap()), 0x0818_2848);
    assert_eq!(i32::from_le_bytes(alloc[23..27].try_into().unwrap()), 2);
    assert_eq!(i32::from_le_bytes(alloc[27..31].try_into().unwrap()), 2);

    let y = &bytes[51..51 + 21 + 16];
    assert_eq!(&y[21..], &[0xFF; 16]);

    let d = &bytes[51 + 37 + 51..51 + 37 + 51 + 37];
    assert_eq!(d[0], b'd');
    assert_eq!(u32::from_le_bytes(d[5..9].try_into().unwrap()), 10);

    assert_eq!(&bytes[bytes.len() - 6..bytes.len() - 1], &[b'f', 10, 0, 0, 0]);
    assert_eq!(bytes.last(), Some(&b'v'));
}

#[test]
fn fill_rect_uses_a_cached_replicated_tile() {
    let recording = Recording::default();
    let mut display = Display::new(recording.clone(), Rectangle::from_coords(0, 0, 32, 32), RGBA32);
    display.screen.fill_rect(Rectangle::from_coords(0, 0, 32, 32), Color::BLACK).unwrap();
    display.screen.fill_rect(Rectangle::from_coords(1, 1, 8, 8), Color::BLACK).unwrap();
    display.flush().unwrap();
    let bytes = recording.take();
    assert_eq!(decode_ops(&bytes), vec![b'b', b'b', b'd', b'd', b'v']);
    let tile = &bytes[..51];
    assert_eq!(tile[14], 1);
    assert_eq!(u32::from_le_bytes(tile[47..51].try_into().unwrap()), Color::BLACK.0);
}

#[test]
fn image_load_chunks_large_uploads() {
    let recording = Recording::default();
    let mut display =
        Display::new(recording.clone(), Rectangle::from_coords(0, 0, 256, 256), RGBA32);
    let rect = Rectangle::from_coords(0, 0, 128, 128);
    let mut image = display.alloc_image(rect, RGBA32, false, Color::WHITE).unwrap();
    image.load_pixels(rect, &[0x7F; 128 * 128 * 4], 4).unwrap();
    drop(image);
    display.flush().unwrap();
    let ops = decode_ops(&recording.take());
    assert_eq!(ops.iter().filter(|&&op| op == b'y').count(), 16);
    assert_eq!(ops.last(), Some(&b'v'));
}

#[test]
fn frame_selection_draws_the_high_color_tile() {
    let recording = Recording::default();
    let mut display = Display::new(recording.clone(), Rectangle::from_coords(0, 0, 64, 64), RGBA32);
    let mut frame = Frame::new(Rectangle::from_coords(0, 0, 64, 32), 16, 8);
    frame.insert("hello world", 0);
    frame.select(6, 11);
    frame.draw(&mut display.screen).unwrap();
    display.flush().unwrap();
    let bytes = recording.take();
    let ops = decode_ops(&bytes);
    assert!(ops.contains(&b'd'));
    assert_eq!(ops.last(), Some(&b'v'));
    let high = Color::ACCENT_BLUE.0.to_le_bytes();
    assert!(
        bytes.windows(4).any(|window| window == high),
        "no ACCENT_BLUE highlight tile was allocated"
    );
}

fn packets(buf: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < buf.len() {
        let len = packet_len(&buf[pos..]);
        out.push(&buf[pos..pos + len]);
        pos += len;
    }
    out
}

fn le32(p: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(p[at..at + 4].try_into().unwrap())
}

#[test]
fn unmasked_draws_use_one_replicated_opaque_mask_never_id_0() {
    let recording = Recording::default();
    let mut display = Display::new(recording.clone(), Rectangle::from_coords(0, 0, 32, 32), RGBA32);
    let rect = Rectangle::from_coords(0, 0, 2, 2);
    let image = display.alloc_image(rect, RGBA32, false, Color::WHITE).unwrap();
    display.screen.fill_rect(Rectangle::from_coords(0, 0, 8, 8), Color::BLACK).unwrap();
    display.screen.draw(rect, &image, None, ZP).unwrap();
    display.draw_screen(rect, &image, None, ZP).unwrap();
    display.fill_screen(rect, Color::RED).unwrap();
    drop(image);
    drop(display);

    let bytes = recording.take();
    let all = packets(&bytes);
    let draws: Vec<&[u8]> = all.iter().copied().filter(|p| p[0] == b'd').collect();
    assert_eq!(draws.len(), 4);
    let mask = le32(draws[0], 9);
    assert_ne!(mask, 0);
    assert!(draws.iter().all(|d| le32(d, 9) == mask));

    let allocs: Vec<&[u8]> =
        all.iter().copied().filter(|p| p[0] == b'b' && le32(p, 1) == mask).collect();
    assert_eq!(allocs.len(), 1);
    let alloc = allocs[0];
    assert_eq!(alloc[14], 1, "replicated");
    assert_eq!([le32(alloc, 15), le32(alloc, 19), le32(alloc, 23), le32(alloc, 27)], [0, 0, 1, 1]);
    assert_eq!(le32(alloc, 47), 0xFFFF_FFFF);
    assert!(all.iter().any(|p| p[0] == b'f' && le32(p, 1) == mask));
}
