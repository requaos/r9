//! The system calls exportfs makes on the names it serves: Harvey's
//! open/create/pread/pwrite/remove/dirstat/dirwstat.  On r9 they are the
//! raw syscalls themselves (`raw.rs`, included by path as sdtest does), so
//! a wstat record and a directory's bytes pass through untouched; on the
//! host they are std's, for the tests.

#[cfg(not(target_os = "r9"))]
mod host;
#[cfg(not(target_os = "r9"))]
pub use host::*;

#[cfg(target_os = "r9")]
mod r9;
#[cfg(target_os = "r9")]
pub use r9::*;

/// 9P open-mode bits (open(2)).
pub const OREAD: u8 = 0;
pub const OWRITE: u8 = 1;
pub const ORDWR: u8 = 2;
pub const OEXEC: u8 = 3;
pub const OTRUNC: u8 = 0x10;
pub const ORCLOSE: u8 = 0x40;
