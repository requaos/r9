//! Exercise r9-draw packets against the `devdraw_srv` interpreter.

use r9_draw::color::{Color, GREY8, RGBA32};
use r9_draw::geom::{Point, Rectangle, ZP};
use r9_draw::wire::{self, PorterDuff};
use r9term_draw::devdraw_srv::{DevDrawServer, PixelFormat};

fn big() -> Rectangle {
    Rectangle::from_coords(-0x3FFF_FFFF, -0x3FFF_FFFF, 0x3FFF_FFFF, 0x3FFF_FFFF)
}

#[test]
fn landed_server_accepts_every_supported_r9_draw_packet() {
    let mut server = DevDrawServer::new();
    let rect = Rectangle::from_coords(0, 0, 2, 2);

    server
        .apply(&wire::encode_alloc(1, 0, RGBA32, false, rect, big(), Color::BLACK.0))
        .expect("alloc dst");
    assert_eq!(server.image(1).unwrap().format, PixelFormat::Rgba8);

    server
        .apply(&wire::encode_alloc(
            2,
            0,
            RGBA32,
            true,
            Rectangle::from_coords(0, 0, 1, 1),
            big(),
            Color::RED.0,
        ))
        .expect("alloc red tile");
    server
        .apply(&wire::encode_alloc(
            3,
            0,
            RGBA32,
            true,
            Rectangle::from_coords(0, 0, 1, 1),
            big(),
            Color::BLUE.0,
        ))
        .expect("alloc blue tile");
    server
        .apply(&wire::encode_alloc(4, 0, GREY8, false, rect, big(), Color::WHITE.0))
        .expect("alloc mask");

    server
        .apply(&wire::encode_load(4, rect, &[0xFF, 0x00, 0x00, 0xFF], 1).expect("load"))
        .expect("apply y");
    assert_eq!(&server.image(4).unwrap().pixels, &[0xFF, 0x00, 0x00, 0xFF]);

    server.apply(&wire::encode_draw(1, 2, 0, rect, ZP)).expect("draw red");
    assert_eq!(&server.image(1).unwrap().pixels, &[0xFF, 0x00, 0x00, 0xFF].repeat(4));

    server.apply(&wire::encode_clip(1, false, Rectangle::from_coords(0, 0, 1, 1))).expect("clip");
    server.apply(&wire::encode_draw(1, 3, 0, rect, ZP)).expect("draw clipped blue");
    assert_eq!(&server.image(1).unwrap().pixels[..4], &[0x00, 0x00, 0xFF, 0xFF]);
    assert_eq!(&server.image(1).unwrap().pixels[4..8], &[0xFF, 0x00, 0x00, 0xFF]);

    server.apply(&wire::encode_porter_duff(PorterDuff::S)).expect("porter duff");
    server.apply(&wire::encode_origin(1, Point::new(10, 20), Point::new(30, 40))).expect("origin");
    assert_eq!(
        (
            server.image(1).unwrap().rect.min.x,
            server.image(1).unwrap().rect.min.y,
            server.image(1).unwrap().rect.max.x,
            server.image(1).unwrap().rect.max.y,
        ),
        (10, 20, 12, 22)
    );
    assert_eq!((server.image(1).unwrap().origin.x, server.image(1).unwrap().origin.y), (30, 40));

    server.apply(&wire::encode_free(2)).expect("free");
    assert!(server.image(2).is_none());
    server.apply(b"v").expect("flush");
    assert!(!server.take_dirty().is_empty());
}

#[derive(Clone, Default)]
struct Recording(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

impl r9_draw::display::DrawTransport for Recording {
    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }
}

#[test]
fn opaque_mask_fill_paints_through_the_server_oracle() {
    let recording = Recording::default();
    let rect = Rectangle::from_coords(0, 0, 2, 2);
    let mut display = r9_draw::display::Display::new(recording.clone(), rect, RGBA32);
    let mut dst = display.alloc_image(rect, RGBA32, false, Color::BLACK).unwrap();
    dst.fill_rect(rect, Color::RED).unwrap();
    let dst_id = dst.id();
    display.flush().unwrap();

    let bytes = recording.0.borrow().clone();
    let mut server = DevDrawServer::new();
    let mut pos = 0;
    while pos < bytes.len() {
        let len = match bytes[pos] {
            b'b' => 51,
            b'd' => 37,
            b'v' => 1,
            other => panic!("unexpected opcode {other:#x}"),
        };
        server.apply(&bytes[pos..pos + len]).expect("packet");
        pos += len;
    }
    assert_eq!(&server.image(dst_id).unwrap().pixels, &[0xFF, 0x00, 0x00, 0xFF].repeat(4));
}

#[test]
fn alloc_round_trips_through_the_server_oracle() {
    let mut server = DevDrawServer::new();
    let rect = Rectangle::from_coords(-3, 5, 7, 9);
    let clipr = Rectangle::from_coords(-1, 6, 4, 8);
    server.apply(&wire::encode_alloc(9, 0, GREY8, true, rect, clipr, 0x1122_33FF)).expect("alloc");
    let image = server.image(9).unwrap();
    assert_eq!(image.format, PixelFormat::Grey8);
    assert!(image.repl);
    let r = |r: r9term_draw::devdraw_srv::Rect| (r.min.x, r.min.y, r.max.x, r.max.y);
    assert_eq!(r(image.rect), (-3, 5, 7, 9));
    assert_eq!(r(image.clipr), (-1, 6, 4, 8));
}
