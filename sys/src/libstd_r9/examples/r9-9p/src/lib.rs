//! `r9-9p` — the 9P2000 protocol in safe Rust: the message set, the stat
//! record, framing and a serve loop, ported from Harvey's libc and lib9p
//! and pinned against them as they are compiled.
//!
//! A client needs [`Msg`], [`Stat`] and [`read_message`] with
//! [`write_message`]: bytes to messages and back, under the donor's rules
//! and no others.  A server has besides [`serve`]: one conversation, one
//! message at a time, over a [`Handler`] — lib9p's `srv()` without its
//! threads.  [`post`] is lib9p's `postmountsrv` fork for a server that
//! detaches from its caller.
//!
//! Where this crate is not the donor, the module's docs say so: what the
//! wire cannot count it refuses where the donor would write it, where the
//! donor kills its process it ends the conversation, and a few corners of
//! lib9p's own, each named in the serve loop's docs.
//!
//! There is no `unsafe` here.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

pub mod client;
mod fcall;
mod frame;
pub mod post;
pub mod postmount;
mod serve;
mod stat;

pub use fcall::{
    HEADER_LEN, IO_HDR_SZ, MAX_STRING, MAX_WELEM, Msg, NOFID, NOTAG, Qid, Type, VERSION,
};
pub use frame::{BAD_LENGTH, read_message, write_message};
pub use serve::{
    Fid, Handler, OCEXEC, OEXEC, ORCLOSE, ORDWR, OREAD, OTRUNC, OWRITE, Result, Server, serve,
};
pub use stat::{
    DMAPPEND, DMDIR, DMEXCL, DMEXEC, DMREAD, DMTMP, DMWRITE, STAT_FIXED_LEN, Stat, stat_check,
};
