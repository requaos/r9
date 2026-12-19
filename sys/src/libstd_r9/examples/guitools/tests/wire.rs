//! End-to-end codec, terminal, RFB and statistics tests.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use guitools::codec::{self, Format};
use guitools::pixel::{Image, Rgba};
use guitools::viewers::SysStat;
use guitools::{canvas, ops, vnc, vt};
use r9_draw::color::RGBA32;
use r9_draw::display::{Display, DrawTransport};
use r9_draw::geom::Rectangle;

fn fixture(width: u32, height: u32) -> Image {
    let mut image = Image::new(width, height);
    for y in 0..height {
        for x in 0..width {
            image.set(x, y, Rgba::new((x * 9) as u8, (y * 11) as u8, 77));
        }
    }
    image
}

#[test]
fn every_lossless_codec_round_trips_pixels() {
    let image = fixture(9, 7);
    for format in [Format::Ppm, Format::Bmp, Format::Tga, Format::Png, Format::Ico] {
        let bytes = codec::encode(&image, format);
        let decoded = codec::decode(&bytes, Some(format)).unwrap();
        assert_eq!(decoded, image, "{format:?}");
        assert_eq_sniff(&bytes, format);
    }
    let gif_bytes = codec::encode(&image, Format::Gif);
    assert_eq!(codec::decode(&gif_bytes, Some(Format::Gif)).unwrap(), image);
    let jpeg_bytes = codec::encode(&image, Format::Jpeg);
    let jpeg = codec::decode(&jpeg_bytes, Some(Format::Jpeg)).unwrap();
    assert_eq!((jpeg.width, jpeg.height), (9, 7));
    let error: u64 = image
        .pixels
        .iter()
        .zip(&jpeg.pixels)
        .map(|(a, b)| a.r.abs_diff(b.r) as u64 + a.g.abs_diff(b.g) as u64)
        .sum();
    assert!(error < 9 * 7 * 20);
}

fn assert_eq_sniff(bytes: &[u8], format: Format) {
    assert_eq!(Format::sniff(bytes), Some(format));
}

#[test]
fn plan9_images_are_a_first_class_format() {
    let image = fixture(5, 4);
    let bytes = codec::encode(&image, Format::Plan9);
    assert_eq!(bytes.len(), 60 + 5 * 4 * 3);
    assert_eq!(codec::decode(&bytes, Some(Format::Plan9)).unwrap(), image);
    assert_eq!(codec::decode(&bytes, None).unwrap(), image);
}

#[test]
fn crop_and_resample_keep_geometry() {
    let image = fixture(20, 10);
    let cropped = ops::crop(&image, 3, 2, 10, 5);
    assert_eq!((cropped.width, cropped.height), (10, 5));
    assert_eq!(cropped.pixel(0, 0), image.pixel(3, 2));
    for filter in [ops::Filter::Nearest, ops::Filter::Bilinear, ops::Filter::Lanczos] {
        let scaled = ops::resample(&image, 40, 20, filter);
        assert_eq!((scaled.width, scaled.height), (40, 20));
    }
    let clipped = ops::crop(&image, -5, -5, 10, 10);
    assert_eq!((clipped.width, clipped.height), (5, 5));
}

#[test]
fn vt_parses_csi_and_sgr_across_reads() {
    let mut terminal = vt::Terminal::new(12, 4);
    terminal.feed(b"\x1b[2;3");
    terminal.feed(b"H\x1b[1;31mRED\x1b[0m");
    assert_eq!(terminal.cell(2, 1).ch, 'R');
    assert_eq!(terminal.cell(2, 1).fg, vt::TermColor::Indexed(1));
    assert!(terminal.cell(2, 1).bold);
    terminal.feed(b"\x1b[4;4H\x1b[41mX\x1b[K");
    assert_eq!(terminal.cell(3, 3).ch, 'X');
    assert_eq!(terminal.cell(3, 3).bg, vt::TermColor::Indexed(1));
    assert_eq!(terminal.cell(4, 3).ch, ' ');
    terminal.feed(b"\x1b[?25l");
    assert!(!terminal.cursor_visible);
    let image = vt::render(&terminal);
    assert_eq!((image.width, image.height), (12 * 8, 4 * 14));
}

#[derive(Clone, Default)]
struct Recording(Rc<RefCell<Vec<u8>>>);

impl DrawTransport for Recording {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }
}

#[test]
fn a_vt_frame_reaches_the_draw_transport() {
    let mut terminal = vt::Terminal::new(6, 2);
    terminal.feed_str("r9");
    let recording = Recording::default();
    let mut display =
        Display::new(recording.clone(), Rectangle::from_coords(0, 0, 48, 28), RGBA32);
    canvas::paint(&mut display, &vt::render(&terminal)).unwrap();
    let bytes = recording.0.borrow();
    assert_eq!(bytes.first(), Some(&b'y'));
    assert_eq!(bytes.last(), Some(&b'v'));
}

#[test]
fn rfb_handshake_and_update_wire_format() {
    let framebuffer = Image::filled(10, 8, Rgba::new(30, 90, 150));
    let mut server = vnc::Server::new(framebuffer, "test");
    let mut client = vnc::Client::new();
    let client_version = client.start();
    let types = server.receive(&client_version).unwrap();
    assert_eq!(types, vec![1, 1]);
    let _ = client.receive(&server.hello()).unwrap();
    let selection = client.receive(&types).unwrap();
    let result = server.receive(&selection).unwrap();
    let init = client.receive(&result).unwrap();
    let server_init = server.receive(&init).unwrap();
    client.receive(&server_init).unwrap();
    assert_eq!(client.stage, vnc::HandshakeStage::Ready);
    assert_eq!((client.width, client.height), (10, 8));
    let request = client.request_update(false);
    assert_eq!(request[0], 3);
    let update = server.receive(&request).unwrap();
    assert_eq!(update[0], 0);
    client.apply_update(&update).unwrap();
    assert_eq!(client.framebuffer.unwrap().pixel(9, 7), Rgba::new(30, 90, 150));
}

#[test]
fn rfb_hextile_updates_reconstruct_the_rect() {
    let mut image = Image::new(18, 20);
    image.fill_rect(0, 0, 8, 8, Rgba::new(5, 6, 7));
    let rect = vnc::UpdateRect { x: 0, y: 0, width: 18, height: 20, image };
    let message =
        vnc::encode_framebuffer_update(&[rect], vnc::Encoding::Hextile, vnc::PixelFormat::default());
    let (rects, _) =
        vnc::decode_framebuffer_update(&message, vnc::PixelFormat::default()).unwrap();
    assert_eq!(rects[0].width, 18);
    assert_eq!(rects[0].image.pixel(0, 0), Rgba::new(5, 6, 7));
}

#[test]
fn sysstat_and_swap_parse_the_device_text() {
    let text = "100 20 30 850 0 0 0 0 0 0\n50 10 20 920 0 0 0 0 0 0\n";
    let stat = SysStat::parse(text).unwrap();
    assert_eq!(stat.cpus.len(), 2);
    assert!(stat.aggregate_busy() > 0.0 && stat.aggregate_busy() < 1.0);
}
