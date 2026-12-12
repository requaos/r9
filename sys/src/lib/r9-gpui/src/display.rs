//! Display identity, bounds and DPI scale.

use std::fs;

use r9_draw::Rectangle;

use crate::geometry::{Bounds, Pixels, Point, Size, px};

/// A display index.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct DisplayId(pub u32);

/// The GPUI-shaped display trait.
pub trait PlatformDisplay {
    fn id(&self) -> DisplayId;
    fn bounds(&self) -> Bounds<Pixels>;
    fn scale_factor(&self) -> f32;
}

/// A Plan r9 display: the draw server's screen rectangle and `/env/ui_scale`.
#[derive(Clone, Debug, PartialEq)]
pub struct R9Display {
    id: DisplayId,
    bounds: Bounds<Pixels>,
    scale_factor: f32,
}

impl R9Display {
    pub fn new(id: DisplayId, bounds: Bounds<Pixels>, scale_factor: f32) -> Self {
        let scale_factor = if (0.25..=8.0).contains(&scale_factor) { scale_factor } else { 1.0 };
        Self { id, bounds, scale_factor }
    }

    /// Build from a device-pixel rectangle, reading `/env/ui_scale`.
    pub fn from_rect(raw_id: u32, rect: Rectangle) -> Self {
        Self::with_scale(raw_id, rect, ui_scale_from_env().unwrap_or(1.0))
    }

    /// Build from a device-pixel rectangle with an explicit scale.
    pub fn with_scale(raw_id: u32, rect: Rectangle, scale: f32) -> Self {
        let scale = if (0.25..=8.0).contains(&scale) { scale } else { 1.0 };
        let bounds = Bounds::new(
            Point::new(px(rect.min.x as f32 / scale), px(rect.min.y as f32 / scale)),
            Size::new(px(rect.dx().max(1) as f32 / scale), px(rect.dy().max(1) as f32 / scale)),
        );
        Self::new(DisplayId(raw_id), bounds, scale)
    }

    pub fn set_bounds(&mut self, bounds: Bounds<Pixels>) {
        self.bounds = bounds;
    }

    pub fn display_id(&self) -> u32 {
        self.id.0
    }

    pub fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    pub fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    pub fn device_size(&self) -> Size<u32> {
        Size::new(
            (self.bounds.size.width.0 * self.scale_factor).round().max(1.0) as u32,
            (self.bounds.size.height.0 * self.scale_factor).round().max(1.0) as u32,
        )
    }
}

impl PlatformDisplay for R9Display {
    fn id(&self) -> DisplayId {
        self.id
    }

    fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    fn scale_factor(&self) -> f32 {
        self.scale_factor
    }
}

fn ui_scale_from_env() -> Option<f32> {
    let text = fs::read_to_string("/env/ui_scale").ok()?;
    text.trim().parse::<f32>().ok()
}
