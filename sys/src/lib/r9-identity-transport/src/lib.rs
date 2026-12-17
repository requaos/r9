//! Bounded IS-4 framing. No authentication decisions or identity conversions.
#![no_std]
#![forbid(unsafe_code)]

mod segments;
pub use segments::*;
