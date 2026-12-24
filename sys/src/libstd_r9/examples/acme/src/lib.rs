//! `acme` — the r9 programmer's editor and `/mnt/acme` 9P2000 filesystem.
//!
//! The column layout, rune buffer and address engine, plumbing rules and
//! the synthetic filesystem are safe Rust over [`r9_9p`] and [`r9_draw`].
//! acme is a rio client: it draws in its window and serves `/mnt/acme` on
//! an internal pipe that the commands it runs mount.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

pub mod addr;
pub mod app;
pub mod exec;
pub mod font;
pub mod fs;
pub mod gpui_view;
pub mod layout;
pub mod look;
pub mod plumb;
pub mod plumbing;
pub mod regex;
pub mod srv;
pub mod text;

pub use addr::{RuneRange, TextBuf, eval_address};
pub use font::AcmeFont;
pub use fs::{AcmeAux, AcmeFile, AcmeFs, AcmeNode, Document, format_event_line, parse_event_line};
pub use gpui_view::{AcmeChordOutcome, AcmeColors, AcmeGpuiView, AcmeInputOutcome};
pub use layout::{
    AcmeLayout, ColId, ColumnLayout, LINE_HEIGHT, MIN_COL_W, MIN_PANE_H, PaneLayout, TAG_HEIGHT,
    TextId, WinId,
};
pub use look::Action;
pub use plumb::{
    PlumbAction, PlumbMessage, PlumbOutcome, PlumbRule, RuleSet, resolve_path, split_file_line,
};
pub use plumbing::{PlumbLook, PlumbSend};
pub use regex::{Match, Regex};
