//! The safe host-side geometry used by the platform traits.
//!
//! These mirror GPUI's `Pixels`, `Point<T>`, `Size<T>` and `Bounds<T>`
//! closely enough that Phase GPUI.1 can translate without a conversion
//! layer, while staying pure `std` Rust.

use std::ops::{Add, Sub};

/// A logical pixel distance.
#[derive(Copy, Clone, Debug, Default, PartialEq, PartialOrd)]
pub struct Pixels(pub f32);

/// Construct logical pixels.
pub const fn px(value: f32) -> Pixels {
    Pixels(value)
}

/// A point in logical or device coordinates.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Point<T> {
    pub x: T,
    pub y: T,
}

impl<T> Point<T> {
    pub const fn new(x: T, y: T) -> Self {
        Self { x, y }
    }
}

impl Point<Pixels> {
    pub fn distance_to(self, other: Self) -> f32 {
        let dx = self.x.0 - other.x.0;
        let dy = self.y.0 - other.y.0;
        (dx * dx + dy * dy).sqrt()
    }
}

/// A width and height.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Size<T> {
    pub width: T,
    pub height: T,
}

impl<T> Size<T> {
    pub const fn new(width: T, height: T) -> Self {
        Self { width, height }
    }
}

impl Size<Pixels> {
    pub const fn area(self) -> f32 {
        self.width.0 * self.height.0
    }
}

/// An origin and size.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Bounds<T> {
    pub origin: Point<T>,
    pub size: Size<T>,
}

impl<T> Bounds<T> {
    pub const fn new(origin: Point<T>, size: Size<T>) -> Self {
        Self { origin, size }
    }
}

impl Bounds<Pixels> {
    pub fn max_x(&self) -> Pixels {
        px(self.origin.x.0 + self.size.width.0)
    }

    pub fn max_y(&self) -> Pixels {
        px(self.origin.y.0 + self.size.height.0)
    }

    /// A logical rectangle view of the bounds.
    pub fn to_rectangle(&self) -> r9_draw::Rectangle {
        r9_draw::Rectangle::from_coords(
            self.origin.x.0.round() as i32,
            self.origin.y.0.round() as i32,
            self.max_x().0.round() as i32,
            self.max_y().0.round() as i32,
        )
    }
}

impl Add for Pixels {
    type Output = Self;

    fn add(self, rhs: Self) -> Self::Output {
        Self(self.0 + rhs.0)
    }
}

impl Sub for Pixels {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self::Output {
        Self(self.0 - rhs.0)
    }
}
