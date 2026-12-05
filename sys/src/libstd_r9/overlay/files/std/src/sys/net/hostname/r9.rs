//! `std::sys::net::hostname` for r9 (plan 09-12, STD-03).
//!
//! Plan 9 keeps the host's name in `#c/sysname` (cons(3)).  r9's console
//! device has no such file — every boot says so at `init` — so the name
//! is read there when the kernel grows it, and is `r9` until then.
//!
//! The public door is upstream's `std::net::hostname`, which is unstable
//! (`gethostname`): nothing written with ordinary std reaches this yet.

#![forbid(unsafe_code)]

use crate::ffi::OsString;
use crate::io::Result;
use crate::sys::pal::raw;

/// `#c/sysname`, NUL-terminated as `open` takes it.
const SYSNAME: &[u8] = b"#c/sysname\0";

/// The name when the kernel has none to give.
const FALLBACK: &str = "r9";

/// The most a name is: past any line the kernel would write.
const NAME_MAX: usize = 256;

pub fn hostname() -> Result<OsString> {
    let fd = raw::open(SYSNAME, raw::OREAD);
    if fd < 0 {
        return Ok(OsString::from(FALLBACK));
    }
    let mut buf = [0u8; NAME_MAX];
    let n = raw::pread(fd as usize, &mut buf, raw::STREAM);
    let _ = raw::close(fd as usize);
    let read = if n > 0 {
        String::from_utf8_lossy(&buf[..n as usize]).trim().to_owned()
    } else {
        String::new()
    };
    Ok(OsString::from(if read.is_empty() { FALLBACK } else { read.as_str() }))
}
