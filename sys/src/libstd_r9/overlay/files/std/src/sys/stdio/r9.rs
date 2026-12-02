//! The standard streams for r9: descriptors 0, 1 and 2, as the kernel
//! preopens them, read and written through `pread`/`pwrite` in streaming
//! mode.

#![forbid(unsafe_code)]

use crate::io;
use crate::sys::pal::{cvt, raw};

pub struct Stdin;
pub struct Stdout;
pub struct Stderr;

impl Stdin {
    pub const fn new() -> Stdin {
        Stdin
    }
}

impl io::Read for Stdin {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        cvt(raw::pread(0, buf, raw::STREAM))
    }

    fn is_read_vectored(&self) -> bool {
        // The kernel takes one buffer a call.
        false
    }
}

impl Stdout {
    pub const fn new() -> Stdout {
        Stdout
    }
}

impl io::Write for Stdout {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        cvt(raw::pwrite(1, buf, raw::STREAM))
    }

    fn is_write_vectored(&self) -> bool {
        // The kernel takes one buffer a call.
        false
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Stderr {
    pub const fn new() -> Stderr {
        Stderr
    }
}

impl io::Write for Stderr {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        cvt(raw::pwrite(2, buf, raw::STREAM))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The standard input's buffer.  Zero until 2026-12-01: a `BufReader` with
/// no buffer reads into an empty slice, every `BufRead` method (`read_line`,
/// `lines`, `read_until`, `fill_buf`) saw end of file at once, and only a
/// plain `Read::read` — which bypasses an empty buffer — reached the kernel
/// (09-01's second finding).  Upstream's size.
pub const STDIN_BUF_SIZE: usize = 8 * 1024;

/// r9 has no EBADF to recognise: an error on a standard stream is any
/// other error.
pub fn is_ebadf(_err: &io::Error) -> bool {
    false
}

/// A panic message goes to descriptor 2, unbuffered.
pub fn panic_output() -> Option<Stderr> {
    Some(Stderr)
}
