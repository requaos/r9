//! `bind` — Plan 9's name-space bind in Rust for r9: the thin shell over
//! its core (`lib.rs`, which holds the pins the host runs).  Here only
//! the process's own is read: the arguments as bytes (`args_os`, which a
//! name that is not UTF-8 cannot panic on), the name space's bind and the
//! existence check the core's three-way wording needs, and the error
//! stream.  The donor's status is its word, so the shell flushes and
//! hands it to `std::os::r9::exit` (Phase 11's D-03 seam).
//!
//! The shell is the only place the kernel is called: the core's [`Sys`]
//! answers with `std::os::r9::bind` and `std::fs::metadata` (the donor's
//! `access(name, 0)`), and the flag word is the core's
//! [`bind::Flags`] mapped to [`MountFlags`].

use std::ffi::OsStr;
use std::io::{self, Write};
use std::os::r9::MountFlags;
use std::path::Path;

/// The process's name space.
struct TheNameSpace;

impl bind::Sys for TheNameSpace {
    fn bind(&mut self, new: &OsStr, old: &OsStr, flags: bind::Flags) -> Result<(), String> {
        let mut word = MountFlags::MREPL;
        if flags.before {
            word |= MountFlags::MBEFORE;
        }
        if flags.after {
            word |= MountFlags::MAFTER;
        }
        if flags.create {
            word |= MountFlags::MCREATE;
        }
        std::os::r9::bind(Path::new(new), Path::new(old), word).map_err(|error| error.to_string())
    }

    fn exists(&mut self, name: &OsStr) -> bool {
        std::fs::metadata(name).is_ok()
    }
}

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mut name_space = TheNameSpace;
    let mut err = io::stderr().lock();
    let status = bind::run(&args, &mut name_space, &mut err);
    let _ = err.flush();
    std::os::r9::exit(status.message());
}
