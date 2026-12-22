//! Retained login screen: the static clear/title/labels are composed once and
//! each prompt/status/input change uploads only the changed pixels.

use std::io;

use guitools::pixel::{Image, Rgba};
use r9_draw::display::{Display, DrawTransport};
use r9_draw::geom::Rectangle;

use crate::font::ConsoleFont;

const STATUS_TOP: i32 = 90;
const STATUS_BOTTOM: i32 = 136;
const INPUT_TOP: i32 = 136;
const INPUT_BOTTOM: i32 = 192;

struct Band {
    top: i32,
    base: Image,
    current: Image,
    shown: Image,
}

impl Band {
    fn new(background: &Image, top: i32, bottom: i32) -> Option<Self> {
        let height = (bottom - top).max(0);
        if height == 0 {
            return None;
        }
        let base = background.crop(0, top as u32, background.width, height as u32);
        Some(Self {
            top,
            current: base.clone(),
            shown: base.clone(),
            base,
        })
    }

    fn reset(&mut self) {
        self.current.pixels.copy_from_slice(&self.base.pixels);
    }
}

pub struct ConsoleScreen {
    rect: Rectangle,
    background: Image,
    status: Option<Band>,
    input: Option<Band>,
    body_px: f32,
    status_px: f32,
    painted: bool,
}

impl ConsoleScreen {
    pub fn new(rect: Rectangle, font: &ConsoleFont) -> Self {
        let width = rect.dx().max(1) as u32;
        let height = rect.dy().max(1) as u32;
        let body_px = font.base_px().max(16.0);
        let title_px = (body_px + 4.0).min(24.0);
        let status_px = (body_px - 2.0).max(13.0);
        let mut background = Image::filled(width, height, Rgba::new(14, 20, 30));
        background.fill_rect(0, 0, width as i32, 42, Rgba::new(30, 48, 68));
        font.draw_text(&mut background, 18, 10, title_px, 2, "R9 GRAPHICAL CONSOLE", Rgba::new(220, 235, 245));
        font.draw_text(
            &mut background,
            18,
            64,
            body_px,
            2,
            "boot complete -- local login required",
            Rgba::WHITE,
        );
        let status = Band::new(&background, STATUS_TOP.min(height as i32), STATUS_BOTTOM.min(height as i32));
        let input = Band::new(&background, INPUT_TOP.min(height as i32), INPUT_BOTTOM.min(height as i32));
        Self { rect, background, status, input, body_px, status_px, painted: false }
    }

    pub fn paint<T: DrawTransport + 'static>(
        &mut self,
        display: &mut Display<T>,
        font: &ConsoleFont,
        status: &str,
        prompt: &str,
        input: &str,
    ) -> io::Result<()> {
        let first = !self.painted;
        let mut dirty = first;
        if first {
            display.screen.load_rgba(self.rect, &self.background.wire_rgba())?;
        }
        let status_px = self.status_px;
        if let Some(band) = self.status.as_mut() {
            band.reset();
            font.draw_text(
                &mut band.current,
                18,
                102 - band.top,
                status_px,
                1,
                status,
                Rgba::new(150, 190, 210),
            );
        }
        let body_px = self.body_px;
        if let Some(band) = self.input.as_mut() {
            band.reset();
            if !prompt.is_empty() {
                let x = font.draw_text(
                    &mut band.current,
                    18,
                    144 - band.top,
                    body_px,
                    2,
                    prompt,
                    Rgba::new(215, 225, 220),
                );
                let cursor_x = font.draw_text(
                    &mut band.current,
                    x,
                    144 - band.top,
                    body_px,
                    2,
                    input,
                    Rgba::new(215, 225, 220),
                );
                let cell_w = font.cell_width(body_px, 2);
                band.current.fill_rect(
                    cursor_x,
                    165 - band.top,
                    cell_w,
                    2,
                    Rgba::new(90, 220, 180),
                );
            }
        }
        for band in [self.status.as_mut(), self.input.as_mut()].into_iter().flatten() {
            if let Some(changed) = changed_rect(band) {
                let crop = band.current.crop(
                    changed.min.x as u32,
                    changed.min.y as u32,
                    changed.dx() as u32,
                    changed.dy() as u32,
                );
                let screen = Rectangle::from_coords(
                    self.rect.min.x + changed.min.x,
                    self.rect.min.y + band.top + changed.min.y,
                    self.rect.min.x + changed.max.x,
                    self.rect.min.y + band.top + changed.max.y,
                );
                display.screen.load_rgba(screen, &crop.wire_rgba())?;
                mark_shown(band, changed);
                dirty = true;
            }
        }
        if dirty {
            display.flush()?;
        }
        self.painted = true;
        Ok(())
    }
}

fn changed_rect(band: &Band) -> Option<Rectangle> {
    let width = band.current.width;
    let height = band.current.height;
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    for y in 0..height {
        let row = (y * width) as usize;
        for x in 0..width {
            if band.current.pixels[row + x as usize] != band.shown.pixels[row + x as usize] {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x + 1);
                max_y = max_y.max(y + 1);
            }
        }
    }
    (min_x < max_x).then(|| {
        Rectangle::from_coords(min_x as i32, min_y as i32, max_x as i32, max_y as i32)
    })
}

fn mark_shown(band: &mut Band, rect: Rectangle) {
    let width = band.current.width as usize;
    for y in rect.min.y..rect.max.y {
        let row = y as usize * width;
        let start = row + rect.min.x as usize;
        let end = row + rect.max.x as usize;
        band.shown.pixels[start..end].copy_from_slice(&band.current.pixels[start..end]);
    }
}
