//! Retained fbcons screen: first paint matches the full static layout and
//! later prompt/status/input edits upload only their changed band rectangles.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use fbcons::font::ConsoleFont;
use fbcons::screen::ConsoleScreen;
use guitools::pixel::{Image, Rgba};
use r9_draw::color::RGBA32;
use r9_draw::display::{Display, DrawTransport};
use r9_draw::geom::Rectangle;

#[derive(Clone, Default)]
struct Recording(Rc<RefCell<Vec<u8>>>);

impl Recording {
    fn take(&self) -> Vec<u8> {
        std::mem::take(&mut *self.0.borrow_mut())
    }
}

impl DrawTransport for Recording {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }
}

fn font() -> ConsoleFont {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../rio/tests/fixtures/tiny-primary.ttf");
    ConsoleFont::from_paths(&[path.to_string()], 18.0)
}

fn reference(
    font: &ConsoleFont,
    width: u32,
    height: u32,
    status: &str,
    prompt: &str,
    input: &str,
) -> Image {
    let body_px = font.base_px().max(16.0);
    let title_px = (body_px + 4.0).min(24.0);
    let status_px = (body_px - 2.0).max(13.0);
    let mut raster = Image::filled(width, height, Rgba::new(14, 20, 30));
    raster.fill_rect(0, 0, width as i32, 42, Rgba::new(30, 48, 68));
    font.draw_text(&mut raster, 18, 10, title_px, 2, "R9 GRAPHICAL CONSOLE", Rgba::new(220, 235, 245));
    font.draw_text(&mut raster, 18, 64, body_px, 2, "boot complete -- local login required", Rgba::WHITE);
    font.draw_text(&mut raster, 18, 102, status_px, 1, status, Rgba::new(150, 190, 210));
    if !prompt.is_empty() {
        let x = font.draw_text(&mut raster, 18, 144, body_px, 2, prompt, Rgba::new(215, 225, 220));
        let cursor_x = font.draw_text(&mut raster, x, 144, body_px, 2, input, Rgba::new(215, 225, 220));
        let cell_w = font.cell_width(body_px, 2);
        raster.fill_rect(cursor_x, 165, cell_w, 2, Rgba::new(90, 220, 180));
    }
    raster
}

fn apply_loads(screen: &mut Image, loads: &[(Rectangle, Vec<u8>)]) {
    for (rect, rgba) in loads {
        for y in 0..rect.dy() {
            for x in 0..rect.dx() {
                let px = ((y * rect.dx() + x) * 4) as usize;
                let color = Rgba::rgba(rgba[px], rgba[px + 1], rgba[px + 2], rgba[px + 3]);
                screen.set((rect.min.x + x) as u32, (rect.min.y + y) as u32, color);
            }
        }
    }
}

fn parse_loads(bytes: &[u8]) -> Vec<(Rectangle, Vec<u8>)> {
    let mut loads = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'y' => {
                let rect = Rectangle::from_coords(
                    i32::from_le_bytes(bytes[at + 5..at + 9].try_into().unwrap()),
                    i32::from_le_bytes(bytes[at + 9..at + 13].try_into().unwrap()),
                    i32::from_le_bytes(bytes[at + 13..at + 17].try_into().unwrap()),
                    i32::from_le_bytes(bytes[at + 17..at + 21].try_into().unwrap()),
                );
                let len = (rect.dx() * rect.dy() * 4) as usize;
                let payload = &bytes[at + 21..at + 21 + len];
                loads.push((rect, RGBA32.unpack_rgba(rect, payload).unwrap()));
                at += 21 + len;
            }
            b'v' => at += 1,
            other => panic!("unexpected draw opcode {other:#x}"),
        }
    }
    loads
}

#[test]
fn changed_input_and_status_upload_only_their_bands_and_match_full_paint() {
    let font = font();
    let width = 320u32;
    let height = 220u32;
    let rect = Rectangle::from_coords(0, 0, width as i32, height as i32);
    let recording = Recording::default();
    let mut display = Display::new(recording.clone(), rect, RGBA32);
    let mut screen = ConsoleScreen::new(rect, &font);
    let status = "mesh login: your name and vault passphrase";
    let prompt = "user: ";

    screen.paint(&mut display, &font, status, prompt, "").unwrap();
    let first = parse_loads(&recording.take());
    let mut virtual_screen = Image::filled(width, height, Rgba::TRANSPARENT);
    apply_loads(&mut virtual_screen, &first);
    assert_eq!(virtual_screen.pixels, reference(&font, width, height, status, prompt, "").pixels);
    let first_bytes: usize = first.iter().map(|(r, _)| (r.dx() * r.dy() * 4) as usize).sum();
    assert!(first_bytes >= (width * height * 4) as usize, "the static background is uploaded once");

    drop(display);
    let recording = Recording::default();
    let mut display = Display::new(recording.clone(), rect, RGBA32);
    let mut screen = ConsoleScreen::new(rect, &font);
    screen.paint(&mut display, &font, status, prompt, "").unwrap();
    let _ = recording.take();
    virtual_screen = reference(&font, width, height, status, prompt, "");

    screen.paint(&mut display, &font, status, prompt, "a").unwrap();
    let input_edits = parse_loads(&recording.take());
    assert!(!input_edits.is_empty());
    for (r, _) in &input_edits {
        assert!(r.min.y >= 136 && r.max.y <= 192, "input edit rect {r:?} escapes its band");
    }
    let bytes: usize = input_edits.iter().map(|(r, _)| (r.dx() * r.dy() * 4) as usize).sum();
    assert!(bytes < (width * height * 4) as usize / 4, "typed key uploaded {bytes} bytes");
    apply_loads(&mut virtual_screen, &input_edits);
    assert_eq!(virtual_screen.pixels, reference(&font, width, height, status, prompt, "a").pixels);

    screen.paint(&mut display, &font, "login accepted", prompt, "a").unwrap();
    let status_edits = parse_loads(&recording.take());
    assert!(!status_edits.is_empty());
    for (r, _) in &status_edits {
        assert!(r.min.y >= 90 && r.max.y <= 136, "status edit rect {r:?} escapes its band");
    }
    apply_loads(&mut virtual_screen, &status_edits);
    assert_eq!(
        virtual_screen.pixels,
        reference(&font, width, height, "login accepted", prompt, "a").pixels
    );

    screen.paint(&mut display, &font, "login accepted", prompt, "a").unwrap();
    assert!(recording.take().is_empty(), "an unchanged frame uploads nothing");
}
