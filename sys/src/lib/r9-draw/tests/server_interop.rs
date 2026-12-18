//! Exercise r9-draw packets against the `devdraw_srv` interpreter.

use r9_draw::color::{Color, GREY8, RGBA32};
use r9_draw::geom::{Point, Rectangle, ZP};
use r9_draw::wire::{self, PorterDuff};
use r9term_draw::devdraw_srv::DevDrawServer;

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
    assert_eq!(server.image(1).unwrap().chan, RGBA32.0);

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
    let white = [0xFF; 4];
    let black = [0x00, 0x00, 0x00, 0xFF];
    assert_eq!(server.image(4).unwrap().pixels, [white, black, black, white].concat());

    server.apply(&wire::encode_draw(1, 2, 0, rect, ZP, ZP)).expect("draw red");
    assert_eq!(&server.image(1).unwrap().pixels, &[0xFF, 0x00, 0x00, 0xFF].repeat(4));

    server.apply(&wire::encode_clip(1, false, Rectangle::from_coords(0, 0, 1, 1))).expect("clip");
    server.apply(&wire::encode_draw(1, 3, 0, rect, ZP, ZP)).expect("draw clipped blue");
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
    server.apply_stream(&bytes).expect("one batched write");
    assert_eq!(&server.image(dst_id).unwrap().pixels, &[0xFF, 0x00, 0x00, 0xFF].repeat(4));

    let ctl = wire::parse_ctl(&server.ctl_record(4)).expect("ctl record");
    assert_eq!((ctl.client_id, ctl.image_id, ctl.channel), (4, 0, RGBA32));
    assert_eq!(ctl.rect, rect);
}

#[test]
fn alloc_round_trips_through_the_server_oracle() {
    let mut server = DevDrawServer::new();
    let rect = Rectangle::from_coords(-3, 5, 7, 9);
    let clipr = Rectangle::from_coords(-1, 6, 4, 8);
    server.apply(&wire::encode_alloc(9, 0, GREY8, true, rect, clipr, 0x1122_33FF)).expect("alloc");
    let image = server.image(9).unwrap();
    assert_eq!(image.chan, GREY8.0);
    assert!(image.repl);
    let r = |r: r9term_draw::devdraw_srv::Rect| (r.min.x, r.min.y, r.max.x, r.max.y);
    assert_eq!(r(image.rect), (-3, 5, 7, 9));
    assert_eq!(r(image.clipr), (-1, 6, 4, 8));
}

#[test]
fn load_rgba_keeps_red_and_blue_through_every_channel() {
    let rect = Rectangle::from_coords(0, 0, 2, 1);
    let raster = [0xFF, 0x00, 0x00, 0xFF, 0x00, 0x00, 0xFF, 0xFF];
    for chan in [RGBA32, r9_draw::ARGB32, r9_draw::ABGR32, r9_draw::XRGB32, r9_draw::RGB24] {
        let recording = Recording::default();
        let mut display = r9_draw::display::Display::new(recording.clone(), rect, RGBA32);
        let mut img = display.alloc_image(rect, chan, false, Color::BLACK).unwrap();
        img.load_rgba(rect, &raster).unwrap();
        let id = img.id();
        display.flush().unwrap();
        let mut server = DevDrawServer::new();
        server.apply_stream(&recording.0.borrow()).expect("stream");
        assert_eq!(server.image(id).unwrap().pixels, raster, "{}", chan.ctl_name());
    }
}

#[test]
fn gendraw_sends_the_mask_point_and_the_oracle_honours_it() {
    let recording = Recording::default();
    let row = Rectangle::from_coords(0, 0, 4, 1);
    let mut display = r9_draw::display::Display::new(recording.clone(), row, RGBA32);
    let mut dst = display.alloc_image(row, RGBA32, false, Color::BLUE).unwrap();
    let src = display.alloc_image(row, RGBA32, false, Color::RED).unwrap();
    let mut mask = display.alloc_image(row, GREY8, false, Color::BLACK).unwrap();
    mask.load_pixels(row, &[0, 0, 0xFF, 0xFF], 1).unwrap();
    let left = Rectangle::from_coords(0, 0, 2, 1);
    dst.gendraw(left, &src, ZP, Some(&mask), Point::new(2, 0)).unwrap();
    let id = dst.id();
    display.flush().unwrap();
    let mut server = DevDrawServer::new();
    server.apply_stream(&recording.0.borrow()).expect("stream");
    let red = [0xFF, 0x00, 0x00, 0xFF];
    let blue = [0x00, 0x00, 0xFF, 0xFF];
    assert_eq!(server.image(id).unwrap().pixels, [red, red, blue, blue].concat());
}

mod h8 {
    //! The libdraw primitives and font cache through the oracle; expected
    //! pixel sets come from `memgeom`, whose rasters are golden-checked
    //! against Harvey's own libmemdraw C.
    use super::*;
    use r9term_draw::memgeom::{self, Bits, Dst, Src, pt};

    const RED: [u8; 4] = [0xFF, 0x00, 0x00, 0xFF];
    const BLUE: [u8; 4] = [0x00, 0x00, 0xFF, 0xFF];
    const BLACK: [u8; 4] = [0x00, 0x00, 0x00, 0xFF];
    const SIDE: i32 = 64;

    fn server() -> DevDrawServer {
        let mut server = DevDrawServer::new();
        let full = Rectangle::from_coords(0, 0, SIDE, SIDE);
        server.apply(&wire::encode_alloc(1, 0, RGBA32, false, full, full, Color::BLACK.0)).unwrap();
        let tile = Rectangle::from_coords(0, 0, 1, 1);
        server.apply(&wire::encode_alloc(2, 0, RGBA32, true, tile, big(), Color::RED.0)).unwrap();
        server.apply(&wire::encode_alloc(5, 0, RGBA32, true, tile, big(), Color::BLUE.0)).unwrap();
        server
    }

    fn geometry() -> (Bits, Dst, Src) {
        let r = memgeom::Rect::new(0, 0, SIDE, SIDE);
        let b = memgeom::Rect::new(-0x3FFF_FFFF, -0x3FFF_FFFF, 0x3FFF_FFFF, 0x3FFF_FFFF);
        let src = Src { rect: memgeom::Rect::new(0, 0, 1, 1), clipr: b, repl: true };
        (Bits::new(r).unwrap(), Dst { rect: r, clipr: r }, src)
    }

    fn assert_pixels(server: &DevDrawServer, bits: &Bits, what: &str) {
        let px = &server.image(1).unwrap().pixels;
        let mut set = 0;
        for y in 0..SIDE {
            for x in 0..SIDE {
                let i = 4 * (y * SIDE + x) as usize;
                let want = if bits.get(x, y) { RED } else { BLACK };
                assert_eq!(&px[i..i + 4], &want, "{what} at ({x},{y})");
                set += usize::from(bits.get(x, y));
            }
        }
        assert!(set > 20, "{what}: only {set} pixels");
    }

    #[test]
    fn line_and_polys_paint_the_memgeom_pixel_set() {
        let ends = wire::arrow(9, 11, 3);
        let mut s = server();
        let l = wire::encode_line(
            1,
            Point::new(5, 9),
            Point::new(57, 40),
            wire::END_DISC,
            ends,
            2,
            2,
            ZP,
        );
        s.apply_stream(&l).unwrap();
        let (mut bits, dst, src) = geometry();
        memgeom::line(&mut bits, &dst, pt(5, 9), pt(57, 40), 1, ends, 2, &src, pt(0, 0), 11);
        assert_pixels(&s, &bits, "L");

        let pts = [Point::new(4, 4), Point::new(60, 10), Point::new(-90, 50), Point::new(30, 60)];
        let gpts: Vec<memgeom::Pt> = pts.iter().map(|p| pt(p.x, p.y)).collect();
        let mut s = server();
        let p = wire::encode_poly(false, 1, &pts, 0, wire::END_ARROW, 1, 2, ZP).unwrap();
        s.apply_stream(&p).unwrap();
        let (mut bits, dst, src) = geometry();
        memgeom::poly(&mut bits, &dst, &gpts, 0, 2, 1, &src, pt(0, 0), 11);
        assert_pixels(&s, &bits, "p");

        for wind in [!0, 1] {
            let mut s = server();
            s.apply_stream(&wire::encode_fill_poly(1, &pts, wind, 2, ZP).unwrap()).unwrap();
            let (mut bits, dst, _) = geometry();
            memgeom::fillpoly(&mut bits, &dst, &gpts, wind, pt(0, 0), 11);
            assert_pixels(&s, &bits, "P");
        }
    }

    #[test]
    fn ellipses_and_arcs_paint_the_memgeom_pixel_set() {
        let c = Point::new(32, 30);
        for (filled, thick) in [(false, 0), (false, 3), (true, 0), (false, 9)] {
            let mut s = server();
            s.apply_stream(&wire::encode_ellipse(filled, 1, 2, c, 25, 14, thick, ZP, 0, 0))
                .unwrap();
            let (mut bits, dst, _) = geometry();
            let t = if filled { -1 } else { thick };
            memgeom::ellipse(&mut bits, &dst, pt(32, 30), 25, 14, t, pt(0, 0), 11);
            assert_pixels(&s, &bits, "e/E");

            let mut s = server();
            s.apply_stream(&wire::encode_arc(filled, 1, 2, c, 25, 14, thick, ZP, 30, 200)).unwrap();
            let (mut bits, dst, _) = geometry();
            memgeom::arc(&mut bits, &dst, pt(32, 30), 25, 14, t, pt(0, 0), 30, 200, 11);
            assert_pixels(&s, &bits, "arc");
        }
        let mut s = server();
        let neg = wire::encode_ellipse(false, 1, 2, c, -1, 4, 0, ZP, 0, 0);
        assert!(s.apply_stream(&neg).is_err(), "devdraw: invalid ellipse semidiameter");
    }

    /// A 2-glyph GREY8 subfont: glyph 0 a 3x4 block, glyph 1 a one-pixel bar.
    fn font_server() -> DevDrawServer {
        let mut s = server();
        let bits = Rectangle::from_coords(0, 0, 8, 6);
        s.apply(&wire::encode_alloc(3, 0, GREY8, false, bits, bits, Color::BLACK.0)).unwrap();
        s.apply(&wire::encode_alloc(4, 0, GREY8, false, bits, bits, Color::BLACK.0)).unwrap();
        let mut raster = vec![0u8; 48];
        for y in 1..5 {
            for x in 0..3 {
                raster[y * 8 + x] = 0xFF;
            }
            raster[y * 8 + 5] = 0xFF;
        }
        s.apply(&wire::encode_load(4, bits, &raster, 1).unwrap()).unwrap();
        s.apply(&wire::encode_init_font(3, 2, 5)).unwrap();
        let cell = |x0, x1| Rectangle::from_coords(x0, 0, x1, 6);
        s.apply(&wire::encode_load_glyph(3, 4, 0, cell(0, 4), ZP, 0, 4)).unwrap();
        s.apply(&wire::encode_load_glyph(3, 4, 1, cell(4, 8), Point::new(4, 0), 1, 3)).unwrap();
        s
    }

    #[test]
    fn font_cache_string_draws_glyphs_through_the_cache_mask() {
        let mut s = font_server();
        let font = s.font(3).unwrap();
        assert_eq!(font.ascent, 5);
        let g = font.chars[1];
        assert_eq!((g.minx, g.maxx, g.left, g.width), (4, 8, 1, 3));
        let clip = Rectangle::from_coords(0, 0, SIDE, SIDE);
        let msg = wire::encode_string(1, 2, 3, Point::new(10, 20), clip, ZP, &[0, 1, 0]).unwrap();
        s.apply_stream(&msg).unwrap();
        let px = &s.image(1).unwrap().pixels;
        let at = |x: i32, y: i32| &px[4 * (y * SIDE + x) as usize..][..4];
        // The cell top is baseline 20 - ascent 5; glyph rows 1..5 land at 16..20.
        // Glyph 0 at x 10, glyph 1 (left 1, bar at cell column 1) at 15, glyph 0 at 17.
        let row = [
            (10, RED),
            (12, RED),
            (13, BLACK),
            (14, BLACK),
            (15, BLACK),
            (16, RED),
            (17, RED),
            (19, RED),
            (20, BLACK),
        ];
        for (x, want) in row {
            assert_eq!(at(x, 17), &want, "x={x}");
        }
        assert_eq!(at(10, 15), &BLACK);
        assert_eq!(at(10, 20), &BLACK);

        let narrow = Rectangle::from_coords(0, 0, 11, SIDE);
        let mut s = font_server();
        let x = wire::encode_string_bg(1, 2, 3, Point::new(10, 20), narrow, ZP, &[0, 1], 5, ZP)
            .unwrap();
        s.apply_stream(&x).unwrap();
        let px = &s.image(1).unwrap().pixels;
        let at = |x: i32, y: i32| &px[4 * (y * SIDE + x) as usize..][..4];
        assert_eq!(at(10, 17), &RED, "glyph inside the message clipr");
        assert_eq!(at(10, 15), &BLUE, "background inside the clipr");
        assert_eq!(at(12, 17), &BLACK, "outside the message clipr");
        let clip_after = s.image(1).unwrap().clipr;
        assert_eq!((clip_after.max.x, clip_after.max.y), (SIDE, SIDE), "dst clipr restored");

        let mut s = font_server();
        let bad = wire::encode_string(1, 2, 3, Point::new(10, 20), clip, ZP, &[0, 9]).unwrap();
        assert!(s.apply_stream(&bad).is_err(), "Eindex");
        let px = &s.image(1).unwrap().pixels;
        let first = &px[4 * (17 * SIDE + 10) as usize..][..4];
        assert_eq!(first, &RED, "s draws the glyphs before a bad index");
        let bad_bg =
            wire::encode_string_bg(1, 2, 3, Point::new(30, 40), clip, ZP, &[0, 9], 5, ZP).unwrap();
        assert!(s.apply_stream(&bad_bg).is_err());
        let px = &s.image(1).unwrap().pixels;
        let first = &px[4 * (37 * SIDE + 30) as usize..][..4];
        assert_eq!(first, &BLACK, "x checks every index before painting");
        assert!(s.apply(&wire::encode_load_glyph(1, 4, 0, clip, ZP, 0, 1)).is_err(), "Enotfont");
        assert!(s.apply(&wire::encode_init_font(3, 4097, 1)).is_err());
    }
}
