//! `r9-plumb`: Harvey's libplumb (`sys/src/libplumb/mesg.c`,
//! `plumbsendtext.c`) in safe Rust, for the plumber, the `plumb` command
//! and every client (acme, samterm).
//!
//! A message is plumb(6)'s text: six lines (source, destination, working
//! directory, type, attributes, byte count) and then that many bytes of
//! data. [`pack`] and [`unpack`] are the donor's byte for byte, quoting of
//! attribute values and its C-string limits included; [`open`] finds the
//! plumber as `plumbopen` does (`/mnt/plumb`, `/mnt/term/mnt/plumb`, then a
//! mount of `$plumbsrv`).
//!
//! Where the donor differs from what is here, the item's docs say so.
//! libplumb's `event.c` (`eplumb`, for libevent programs) is not carried:
//! no r9 program uses libevent.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

mod mesg;
mod open;

pub use mesg::{
    Plumbattr, Plumbmsg, addattr, atoi, delattr, lookup, pack, packattr, recv, send, sendtext,
    unpack, unpackattr, unpackpartial,
};
pub use open::{Namespace, OCEXEC, ORDWR, OREAD, OWRITE, System, open, open_in};
