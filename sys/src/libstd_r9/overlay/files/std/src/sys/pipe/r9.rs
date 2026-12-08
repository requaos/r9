//! `std::sys::pipe` for r9: a pipe is two descriptors (plan 09-11, STD-05),
//! made by `pipe(2)` and closed when their ends are dropped.
//!
//! r9's pipe is Plan 9's (`port/src/devpipe.rs`, 9k's devpipe): one object
//! with two 4 KiB queues, each end reading its own and writing the
//! other's, both ends opened read-write.  A read of an empty queue blocks
//! until a write or a hangup; the last close of an end hangs the peer's
//! queue up (its readers see end of file once it is drained) and closes
//! its own (its writers get "write on closed pipe").  A write larger than
//! the queue lands in pieces as room appears, so nothing is refused for
//! its size — and a write nobody drains waits, as on any pipe.
//!
//! There is no non-blocking mode and no poll on r9: `sys::process`'s
//! `read_output` drains two pipes with two threads instead.
#![forbid(unsafe_code)]

use crate::fmt;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut};
use crate::os::fd::{AsFd, AsRawFd, BorrowedFd, IntoRawFd, OwnedFd, RawFd};
use crate::sys::pal::{cvt, raw, rt};
use crate::sys::{FromInner, IntoInner};

/// One end of a pipe: its descriptor, closed when the end is dropped.
pub struct Pipe {
    fd: usize,
}

/// A fresh pipe: the end read and the end written.
#[inline]
pub fn pipe() -> io::Result<(Pipe, Pipe)> {
    let mut fds = [0u32; 2];
    cvt(raw::pipe(&mut fds))?;
    Ok((Pipe { fd: fds[0] as usize }, Pipe { fd: fds[1] as usize }))
}

impl Pipe {
    /// The end open again: a second descriptor on the same end.
    pub fn try_clone(&self) -> io::Result<Self> {
        cvt(raw::dup(self.fd, -1)).map(|fd| Pipe { fd })
    }

    /// The descriptor, for the process backend's child-side dups.
    pub(crate) fn descriptor(&self) -> usize {
        self.fd
    }

    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        cvt(raw::pread(self.fd, buf, raw::STREAM))
    }

    pub fn read_buf(&self, cursor: BorrowedCursor<'_>) -> io::Result<()> {
        crate::io::default_read_buf(|buf| self.read(buf), cursor)
    }

    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        // The kernel takes one buffer a call.
        io::default_read_vectored(|buf| self.read(buf), bufs)
    }

    pub fn is_read_vectored(&self) -> bool {
        false
    }

    /// The end read to its end of file into `buf`; the count is what was
    /// added.  A note that lands mid-read (the sync backend's wake note is
    /// the one this std posts) ends that read with "interrupted", which is
    /// not the end: the read goes on.
    pub fn read_to_end(&self, buf: &mut Vec<u8>) -> io::Result<usize> {
        let start = buf.len();
        // The kernel's queue is 4 KiB; a read brings at most what is in it.
        let mut chunk = [0u8; 4096];
        loop {
            match self.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(buf.len() - start)
    }

    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        cvt(raw::pwrite(self.fd, buf, raw::STREAM))
    }

    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        // The kernel takes one buffer a call.
        io::default_write_vectored(|buf| self.write(buf), bufs)
    }

    pub fn is_write_vectored(&self) -> bool {
        false
    }
}

impl fmt::Debug for Pipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pipe").finish_non_exhaustive()
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        let _ = raw::close(self.fd);
    }
}

// The descriptor as `std::os::fd` has it (plan 09-19), as `sys::fs`'s File
// has it: a number the end keeps and closes, adopted and lent by the floor.
impl AsFd for Pipe {
    #[inline]
    fn as_fd(&self) -> BorrowedFd<'_> {
        rt::borrowed(self, self.fd)
    }
}

impl AsRawFd for Pipe {
    #[inline]
    fn as_raw_fd(&self) -> RawFd {
        self.fd as RawFd
    }
}

impl IntoInner<OwnedFd> for Pipe {
    fn into_inner(self) -> OwnedFd {
        let fd = self.fd;
        core::mem::forget(self);
        rt::adopt(fd)
    }
}

impl FromInner<OwnedFd> for Pipe {
    fn from_inner(owned: OwnedFd) -> Pipe {
        Pipe { fd: owned.into_raw_fd() as usize }
    }
}
