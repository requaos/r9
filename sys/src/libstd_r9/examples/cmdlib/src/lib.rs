//! `r9-cmdlib` — Plan 9's userland idioms for Rust programs: the option
//! letters of a command line, the quoted strings of rc and the control
//! files, the tokenizer between them, the byte twins of those rules, and
//! the stat(5) mode bits.  Ordinary `std`, nothing of r9's own: a
//! program's pure core depends on it and its unit tests run on the host
//! (the `test-user` leg of `cargo xtask test`), while the same code is
//! built for r9 by `cargo xtask std`.
//!
//! The parts, each pinned against the C it replaces (`ARGBEGIN` and its
//! kin in libc.h, `tokenize` and `quote` in libc, `needsrcquote`,
//! `xcleanname`, stat(5)):
//!
//! * [`ArgParser`] and [`OsArgParser`] — `ARGBEGIN`/`ARGEND` as an
//!   iterator over option letters, with `ARGF` and `EARGF` as `arg` and
//!   `earg`; the second reads an `OsString` line as bytes.
//! * [`tokenize`] — libc's `tokenize`: a line into words, single quotes
//!   grouping and a doubled quote one quote (`'foo''bar'` is `foo'bar`).
//! * [`quote`], [`quote_rc`] and [`quote_rc_bytes`] — `%q` (quote(2)): a
//!   word into the form `tokenize` reads back, for a control file, for
//!   rc, and over bytes.
//! * [`cleanname_bytes`] — `xcleanname`: slashes compressed, a trailing
//!   slash removed, `.` and `..` untouched.
//! * [`auth`] — libauth's server half (`auth_proxy`, `auth_challenge`,
//!   `auth_chuid`) over factotum's rpc file.
//! * [`DMDIR`], [`DMAPPEND`], [`DMEXCL`], [`DMAUTH`] and [`DMTMP`] — the
//!   stat(5) mode bits.

// Every module is safe code; there is nothing below it to reach for.
#![forbid(unsafe_code)]

mod arg;
pub mod auth;
mod clean;
mod mode;
mod quote;

pub use arg::{ArgParser, MissingValue, OsArgParser};
pub use clean::cleanname_bytes;
pub use mode::{DMAPPEND, DMAUTH, DMDIR, DMEXCL, DMTMP};
pub use quote::{Unterminated, quote, quote_rc, quote_rc_bytes, tokenize};
