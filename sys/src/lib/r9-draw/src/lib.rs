//! Safe, pure-Rust bindings for Plan 9 `draw(3)` and `libframe(2)`.
//!
//! The crate speaks the same little-endian binary opcodes as the r9
//! `/dev/draw` server.  All I/O goes through [`wire::DrawTransport`] and
//! [`input::InputTransport`], so host tests can exercise the complete
//! protocol against deterministic in-memory streams.

#![forbid(unsafe_code)]

pub mod color;
pub mod damage;
pub mod display;
pub mod font;
pub mod fontfile;
pub mod frame;
pub mod geom;
pub mod image;
pub mod imagefile;
pub mod input;
pub mod scroll;
pub mod subfont;
pub mod wire;

pub use color::{CMAP8, Channel, Color, GREY8, RGB24, RGBA32, XRGB32};
pub use display::{Display, FsDrawTransport};
pub use font::{Font, Fontchar, Glyph, Subfont};
pub use frame::{FrBox, FrBoxKind, Frame, FrameColors};
pub use geom::{Point, Rect, Rectangle, ZP, ZR};
pub use image::Image;
pub use input::{
    BUTTON_1, BUTTON_2, BUTTON_3, KeyEvent, Keyboardctl, MouseEvent, Mousectl, SCROLL_DOWN,
    SCROLL_UP,
};
