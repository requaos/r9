//! `r9-waybridge`: a pure-Rust Wayland proxy compositor that maps Linux guest
//! `xdg_toplevel` surfaces onto native Plan r9 `rio` windows.
//!
//! The crate is deliberately self-contained: [`wl_wire`] implements the
//! little-endian Wayland wire format from scratch, and [`rio_bridge`] speaks
//! the exact `wctl` and `r9-draw` byte dialects used by `rio`. There is no
//! `libwayland` dependency and no `unsafe` code.

#![forbid(unsafe_code)]

pub mod rio_bridge;
pub mod wl_wire;

mod keymap;
