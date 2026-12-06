//! `r9-cmdlib` — Plan 9's userland idioms for Rust programs: the option
//! letters of a command line, the quoted strings of rc and the control
//! files, and the tokenizer between them.  Ordinary `std`, nothing of
//! r9's own: a program's pure core depends on it and its unit tests run
//! on the host (the `test-user` leg of `cargo xtask test`), while the
//! same code is built for r9 by `cargo xtask std`.
//!
//! Three parts, each pinned against the C it replaces (`ARGBEGIN` and
//! its kin in libc.h, `tokenize` and `quote` in libc):
//!
//! * [`ArgParser`] — `ARGBEGIN`/`ARGEND` as an iterator over option
//!   letters, with `ARGF` and `EARGF` as [`ArgParser::arg`] and
//!   [`ArgParser::earg`].
//! * [`tokenize`] — libc's `tokenize`: a line into words, single quotes
//!   grouping and a doubled quote one quote (`'foo''bar'` is `foo'bar`).
//! * [`quote`] and [`quote_rc`] — `%q` (quote(2)): a word into the form
//!   `tokenize` reads back, for a control file and for rc.

// Every module is safe code; there is nothing below it to reach for.
#![forbid(unsafe_code)]

mod arg;
mod quote;

pub use arg::{ArgParser, MissingValue};
pub use quote::{Unterminated, quote, quote_rc, tokenize};
