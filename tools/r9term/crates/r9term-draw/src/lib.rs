//! `r9term`'s `/dev/draw` and mobile input core.

#![forbid(unsafe_code)]

pub mod atlas;
pub mod chord;
pub mod devdraw_srv;
pub mod memgeom;

/// A device-space point.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Point {
    /// X coordinate.
    pub x: i32,
    /// Y coordinate.
    pub y: i32,
}

impl Point {
    /// Build a point.
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}
