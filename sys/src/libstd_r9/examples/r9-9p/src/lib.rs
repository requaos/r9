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
pub mod journal;
pub mod operation;
mod ext;
mod fcall;
mod frame;
pub mod post;
pub mod postmount;
mod serve;
mod stat;
pub mod tlv;

pub use ext::{
    ExtFrame, decode_ext_frame, decode_ext_msg, encode_ext_frame, encode_ext_msg,
};
pub use fcall::{
    EXT_HEADER_LEN, EXT_IO_HDR_SZ, FEAT_BURST_FENCED_WRITES, FEAT_DATAGRAM_WINDOW,
    FEAT_KNOWN, FEAT_MULTIPATH, FEAT_OPERATION_ID, FEAT_PAGE_MANIFEST, FEAT_RAS_CALLBACKS,
    FEAT_SACK_NACK, FID_CURRENT, HEADER_LEN, IO_HDR_SZ, MAX_STRING, MAX_WELEM,
    Msg, NOFID, NOTAG, Qid, STREAM_CREDIT, STREAM_DATA, STREAM_FIN, STREAM_OPEN_READ,
    STREAM_OPEN_WRITE, STREAM_PARAM_LEN, StreamParamBlock, Type, VERSION, VERSION_EXTENDED,
    VolatilityClass,
};
pub use frame::{BAD_LENGTH, read_message, write_message};
pub use serve::{
    COMPOUND_EINVAL, COMPOUND_ENOENT, COMPOUND_EIO, COMPOUND_OK, CallbackQueue, Fid, Handler,
    MAX_COMPOUND_OPS, OCEXEC, OEXEC, ORCLOSE, ORDWR, OREAD, OTRUNC, OWRITE, Result, Server,
    STREAM_DEFAULT_CREDIT, STREAM_TIER_BULK, serve, serve_with_features, serve_with_msize,
};
pub use stat::{
    DMAPPEND, DMDIR, DMEXCL, DMEXEC, DMREAD, DMTMP, DMWRITE, STAT_FIXED_LEN, Stat, stat_check,
};
pub use tlv::{Exts, QidVolatility};
