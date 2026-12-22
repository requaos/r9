//! fbcons paints through `guitools::canvas::paint`; the title bar must reach
//! `/dev/draw` as (30,48,68), not with red and blue swapped (H9).

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use guitools::canvas::{self, Draw};
use guitools::pixel::{Image, Rgba};
use r9_draw::color::RGBA32;
use r9_draw::display::{Display, DrawTransport};
use r9_draw::geom::Rectangle;

#[derive(Clone, Default)]
struct Recording(Rc<RefCell<Vec<u8>>>);

impl DrawTransport for Recording {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }
}

#[test]
fn title_bar_reaches_the_screen_without_a_red_blue_swap() {
    let rect = Rectangle::from_coords(0, 0, 4, 2);
    let recording = Recording::default();
    // The kernel's ctl reports the screen as r8g8b8a8.
    let mut display = Display::new(recording.clone(), rect, RGBA32);
    let mut raster = Image::filled(4, 2, Rgba::new(14, 20, 30));
    raster.fill_rect(0, 0, 4, 1, Rgba::new(30, 48, 68));
    canvas::paint(&mut display, &raster).unwrap();

    let bytes = recording.0.borrow();
    assert_eq!(bytes[0], b'y');
    assert_eq!(u32::from_le_bytes(bytes[1..5].try_into().unwrap()), 0, "the screen image");
    let payload = &bytes[21..21 + 4 * 2 * 4];
    // r8g8b8a8 is the little-endian word R<<24|G<<16|B<<8|A: bytes A,B,G,R.
    assert_eq!(&payload[..4], &[255, 68, 48, 30]);
    let decoded = RGBA32.unpack_rgba(rect, payload).unwrap();
    assert_eq!(&decoded[..4], &[30, 48, 68, 255], "title bar");
    assert_eq!(&decoded[16..20], &[14, 20, 30, 255], "background");
}

#[test]
fn console_font_falls_back_cleanly_when_ttf_is_absent() {
    let font = fbcons::font::ConsoleFont::from_paths(&["/no/such/font.ttf".to_string()], 16.0);
    assert!(!font.has_ttf());
    let mut raster = Image::filled(200, 40, Rgba::new(14, 20, 30));
    let end_x = font.draw_text(&mut raster, 10, 10, 16.0, 2, "user: ", Rgba::WHITE);
    assert_eq!(end_x, 10 + 6 * 12);
    assert!(raster.pixels.iter().any(|&p| p == Rgba::WHITE));
}
