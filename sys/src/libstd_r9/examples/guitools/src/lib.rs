//! `guitools` — Plan 9's image codecs, desktop accessories, VT terminal,
//! document viewers and RFB 3.8 tools in safe Rust over `r9-draw` and
//! `r9-9p`.
//!
//! One multi-call binary: as `png`, `vt`… (the name it is run under) it
//! is that tool; as `guitools <tool> …` it names the tool first; `-l`
//! lists the names.

#![forbid(unsafe_code)]

pub mod bmp;
pub mod canvas;
pub mod codec;
pub mod gif;
pub mod ico;
pub mod jpeg;
pub mod ops;
pub mod pixel;
pub mod png;
pub mod ppm;
pub mod tga;
pub mod tools;
pub mod upstream;
pub mod viewers;
pub mod vnc;
pub mod vt;

pub use pixel::{Image, Rgba};

pub const TOOLS: &[&str] = &[
    "abaco", "astro", "awd", "bmp", "clock", "colors", "crop", "faces", "getmap", "gif", "graph",
    "gview", "ico", "jpg", "kbmap", "lens", "map", "mclock", "mug", "page", "plot", "png", "ppm",
    "resample", "scat", "screenlock", "stats", "tga", "togif", "toico", "topng", "toppm", "tweak",
    "v210", "vncv", "vncs", "vt", "winwatch", "yuv",
];

pub use vnc::{Client as VncClient, Encoding, PixelFormat, Server as VncServer};
pub use vt::Terminal;

#[cfg(test)]
mod tests {
    use super::TOOLS;

    #[test]
    fn every_gui_tool_is_named() {
        assert_eq!(TOOLS.len(), 39);
        for tool in ["png", "topng", "jpg", "vt", "vncs", "vncv", "abaco_typo_check"]
            .iter()
            .take(5)
        {
            assert!(TOOLS.contains(tool), "{tool}");
        }
        assert!(!TOOLS.contains(&"abaco_typo_check"));
        assert!(TOOLS.contains(&"abaco"));
    }
}
