//! `--qr-draw`: present a QR symbol on the Plan 9 `/dev/draw` surface.
//!
//! The QR matrix is rasterized once into a crisp integer-scaled RGBA32
//! bitmap with a four-module white quiet zone, uploaded through `'y'`, and
//! composited onto the screen with a single `'d'` before the `'v'` flush.

#![forbid(unsafe_code)]

use r9_draw::color::{Color, RGBA32};
use r9_draw::display::{Display, DrawTransport, FsDrawTransport};
use r9_draw::geom::{Point, Rectangle, ZP};
use r9_draw::input::{BUTTON_1, BUTTON_2, BUTTON_3, Mousectl};

use crate::invite::InviteSummary;
use crate::qr_iso18004::QrMatrix;

/// The mandatory ISO/IEC 18004 quiet zone in modules.
pub const QUIET_MODULES: usize = 4;
/// Space reserved above the symbol for the enrollment banner.
pub const HEADER_PX: i32 = 72;
/// Space reserved below the symbol.
pub const FOOTER_PX: i32 = 24;
/// Side margin around the symbol.
pub const MARGIN_PX: i32 = 16;

const COLOR_RIO_BG: Color = Color::rgba(0xEE, 0xFF, 0xEE, 0xFF);
const COLOR_BORDER: Color = Color::rgba(0x55, 0xAA, 0xAA, 0xFF);
const COLOR_WHITE: Color = Color::rgba(0xFF, 0xFF, 0xFF, 0xFF);
const COLOR_SAS_BADGE: Color = Color::rgba(0xE0, 0xF4, 0xF4, 0xFF);
const COLOR_OFFLINE_BADGE: Color = Color::rgba(0xF4, 0xF4, 0xF4, 0xFF);

/// The chosen geometry for one paint.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct QrDrawLayout {
    /// QR version side length in modules.
    pub modules: usize,
    /// Integer pixels per module.
    pub scale: i32,
    /// The off-screen image rectangle, always starting at `(0, 0)`.
    pub image_rect: Rectangle,
    /// Where the image lands on the screen.
    pub dest_rect: Rectangle,
}

impl QrDrawLayout {
    /// The screen rectangle occupied by one matrix module.
    pub fn module_rect(&self, mx: usize, my: usize) -> Rectangle {
        let local = self.image_module_rect(mx, my);
        Rectangle::from_coords(
            self.dest_rect.min.x + local.min.x,
            self.dest_rect.min.y + local.min.y,
            self.dest_rect.min.x + local.max.x,
            self.dest_rect.min.y + local.max.y,
        )
    }

    /// The off-screen image rectangle occupied by one matrix module.
    pub fn image_module_rect(&self, mx: usize, my: usize) -> Rectangle {
        let scale = self.scale.max(1);
        let x = (mx as i32 + QUIET_MODULES as i32) * scale;
        let y = (my as i32 + QUIET_MODULES as i32) * scale;
        Rectangle::from_coords(x, y, x + scale, y + scale)
    }

    /// The noise-free pixels per module.
    pub fn pixels_per_module(&self) -> i32 {
        self.scale
    }
}

/// Choose the largest integer scale that fits the QR symbol and its quiet
/// zone inside the screen, leaving room for the header/footer.
pub fn layout_for(screen: Rectangle, qr: &QrMatrix) -> QrDrawLayout {
    let total = (qr.size + QUIET_MODULES * 2) as i32;
    let avail_w = (screen.dx() - MARGIN_PX * 2).max(total);
    let avail_h = (screen.dy() - HEADER_PX - FOOTER_PX).max(total);
    let scale = (avail_w / total).min(avail_h / total).max(1);
    let side = total * scale;
    let x = screen.min.x + ((screen.dx() - side).max(0) / 2);
    let y = screen.min.y + HEADER_PX + ((screen.dy() - HEADER_PX - FOOTER_PX - side).max(0) / 2);
    let dest_rect = Rectangle::from_coords(x, y, x + side, y + side);
    QrDrawLayout {
        modules: qr.size,
        scale,
        image_rect: Rectangle::from_coords(0, 0, side, side),
        dest_rect,
    }
}

/// Rasterize the matrix and quiet zone as `RGBA32` wire bytes (`[B,G,R,A]`).
pub fn rasterize(qr: &QrMatrix, layout: &QrDrawLayout) -> Vec<u8> {
    let side = layout.image_rect.dx().max(1) as usize;
    let scale = layout.scale.max(1) as usize;
    let mut pixels = vec![0xFFu8; side * side * 4];
    for my in 0..qr.size {
        for mx in 0..qr.size {
            if !qr.get(mx, my) {
                continue;
            }
            let px0 = (mx + QUIET_MODULES) * scale;
            let py0 = (my + QUIET_MODULES) * scale;
            for dy in 0..scale {
                let row = (py0 + dy) * side * 4;
                for dx in 0..scale {
                    let index = row + (px0 + dx) * 4;
                    pixels[index..index + 4].copy_from_slice(&[0x00, 0x00, 0x00, 0xFF]);
                }
            }
        }
    }
    pixels
}

/// Paint the enrollment card; the caller owns the display.
pub fn paint_qr_draw<T: DrawTransport + 'static>(
    display: &mut Display<T>,
    qr: &QrMatrix,
    invite: &InviteSummary,
) -> Result<QrDrawLayout, &'static str> {
    let screen = display.screen_rect();
    if screen.is_empty() {
        return Err("empty /dev/draw screen");
    }
    display.screen.fill_rect(screen, COLOR_RIO_BG).map_err(|_| "failed painting background")?;

    let layout = layout_for(screen, qr);
    let badge_color = if invite.ttl_secs.is_some() { COLOR_SAS_BADGE } else { COLOR_OFFLINE_BADGE };
    let badge = Rectangle::from_coords(
        screen.min.x + 12,
        screen.min.y + 10,
        screen.max.x - 12,
        screen.min.y + 60,
    );
    if !badge.is_empty() {
        display.screen.fill_rect(badge, badge_color).map_err(|_| "failed painting SAS badge")?;
    }

    let rgba = rasterize(qr, &layout);
    let mut image = display
        .alloc_image(layout.image_rect, RGBA32, false, COLOR_WHITE)
        .map_err(|_| "failed allocating QR image")?;
    image.load_pixels(layout.image_rect, &rgba, 4).map_err(|_| "failed uploading QR pixels")?;
    display
        .screen
        .draw(layout.dest_rect, &image, None, ZP)
        .map_err(|_| "failed compositing QR image")?;
    display
        .screen
        .border(layout.dest_rect.inset(-2), 2, COLOR_BORDER)
        .map_err(|_| "failed stroking QR border")?;
    display.flush().map_err(|_| "failed flushing /dev/draw")?;
    Ok(layout)
}

/// Open `/dev/draw`, paint the card, and block until button 3 or a B1+B2
/// chord dismisses it.  A rio resize repaints at the new integer scale.
pub fn present_qr_draw_window(qr: &QrMatrix, invite: &InviteSummary) -> Result<(), &'static str> {
    let mut display =
        Display::<FsDrawTransport>::connect().map_err(|_| "failed opening /dev/draw")?;
    paint_qr_draw(&mut display, qr, invite)?;
    let mut mouse = Mousectl::open().map_err(|_| "failed opening /dev/mouse")?;
    loop {
        let event = mouse.read().map_err(|_| "failed reading /dev/mouse")?;
        if event.resized {
            let width = event.xy.x.max(1);
            let height = event.xy.y.max(1);
            display.resize_screen(Rectangle::from_coords(0, 0, width, height));
            paint_qr_draw(&mut display, qr, invite)?;
        } else if event.has_button(BUTTON_3)
            || (event.has_button(BUTTON_1) && event.has_button(BUTTON_2))
        {
            return Ok(());
        }
    }
}

/// The six-digit SAS split for the card's text banner.
pub fn sas_parts(invite: &InviteSummary) -> (u32, u32) {
    (invite.sas_digits / 1_000, invite.sas_digits % 1_000)
}

/// Compatibility alias for the design document's painter name.
pub fn paint_enrollment_card<T: DrawTransport + 'static>(
    display: &mut Display<T>,
    qr: &QrMatrix,
    invite: &InviteSummary,
) -> Result<QrDrawLayout, &'static str> {
    paint_qr_draw(display, qr, invite)
}

/// The design document's graphical façade.
pub mod gui {
    pub use super::{
        QrDrawLayout, layout_for, module_origin, paint_enrollment_card, paint_qr_draw,
        present_qr_draw_window, rasterize, sas_parts,
    };
}

/// The origin of the QR symbol's first module on screen.
pub fn module_origin(layout: &QrDrawLayout) -> Point {
    Point::new(
        layout.dest_rect.min.x + QUIET_MODULES as i32 * layout.scale.max(1),
        layout.dest_rect.min.y + QUIET_MODULES as i32 * layout.scale.max(1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_scales_to_the_window_and_centers() {
        let qr = QrMatrix::encode_bytes_ecc_m(b"r9enroll://v1/test").expect("encode");
        let layout = layout_for(Rectangle::from_coords(0, 0, 320, 240), &qr);
        assert!(layout.scale >= 1);
        assert_eq!(layout.image_rect.dx(), (qr.size + 8) as i32 * layout.scale);
        assert!(layout.dest_rect.min.x >= 0);
        assert!(layout.dest_rect.min.y >= HEADER_PX);
        assert_eq!(module_origin(&layout).x, layout.dest_rect.min.x + 4 * layout.scale);
    }

    #[test]
    fn raster_has_a_white_quiet_zone_and_black_modules() {
        let qr = QrMatrix::encode_bytes_ecc_m(b"qr").expect("encode");
        let layout = layout_for(Rectangle::from_coords(0, 0, 320, 240), &qr);
        let pixels = rasterize(&qr, &layout);
        assert_eq!(pixels.len(), (layout.image_rect.dx() * layout.image_rect.dy() * 4) as usize);
        assert_eq!(&pixels[..4], &[0xFF, 0xFF, 0xFF, 0xFF]);
        let dark = layout.image_module_rect(0, 0);
        let index = ((dark.min.y * layout.image_rect.dx() + dark.min.x) * 4) as usize;
        assert_eq!(&pixels[index..index + 4], &[0, 0, 0, 0xFF]);
    }

    #[test]
    fn sas_parts_are_three_plus_three_digits() {
        let invite = InviteSummary {
            qr_uri: String::new(),
            domain: "lab.r9".into(),
            label_user: "larry".into(),
            sas_digits: 482_910,
            ttl_secs: Some(300),
            groups_mask: 5,
            ticket_path: None,
        };
        assert_eq!(sas_parts(&invite), (482, 910));
    }
}
