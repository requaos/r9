//! `acme` — the r9 programmer's editor and `/mnt/acme` 9P2000 filesystem.
//!
//! The column layout, rune buffer and address engine, plumbing rules and
//! the synthetic filesystem are safe Rust over [`r9_9p`] and [`r9_draw`].

#![forbid(unsafe_code)]

pub mod addr;
pub mod exec;
pub mod fs;
pub mod gpui_view;
pub mod layout;
pub mod plumb;
pub mod regex;
pub mod srv;

use std::io::{self, Read, Write};

use r9_draw::geom::Rectangle;

pub use addr::{RuneRange, TextBuf, eval_address};
pub use fs::{AcmeAux, AcmeFile, AcmeFs, AcmeNode, Document, format_event_line, parse_event_line};
pub use gpui_view::{AcmeChordOutcome, AcmeGpuiView, AcmeInputOutcome};
pub use layout::{
    AcmeLayout, ColId, ColumnLayout, LINE_HEIGHT, MIN_COL_W, MIN_PANE_H, PaneLayout, TAG_HEIGHT,
    WinId,
};
pub use plumb::{
    PlumbAction, PlumbMessage, PlumbOutcome, PlumbRule, RuleSet, resolve_path, split_file_line,
};
pub use regex::{Match, Regex};

/// Serve `/mnt/acme` over standard input and output with one empty window.
pub fn serve_stdio() -> io::Result<()> {
    let mut fs = AcmeFs::new(Rectangle::from_coords(0, 0, 1280, 800));
    fs.new_window();
    let mut conn = Stdio;
    r9_9p::serve(&mut conn, &mut fs)
}

/// The standard streams as one duplex connection.
pub struct Stdio;

impl Read for Stdio {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        io::stdin().lock().read(buf)
    }
}

impl Write for Stdio {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        io::stdout().lock().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().lock().flush()
    }
}
