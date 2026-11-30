//! `std::env::args` for r9: the `[argc][argv0]…[nil]` block the kernel
//! seeds at the top of the stack, read back by the platform layer.

#![forbid(unsafe_code)]

use crate::ffi::OsString;
use crate::fmt;
use crate::sys::pal::rt;

pub fn args() -> Args {
    Args { inner: rt::arguments().into_iter() }
}

pub struct Args {
    inner: crate::vec::IntoIter<OsString>,
}

impl fmt::Debug for Args {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.inner.as_slice()).finish()
    }
}

impl Iterator for Args {
    type Item = OsString;

    #[inline]
    fn next(&mut self) -> Option<OsString> {
        self.inner.next()
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl DoubleEndedIterator for Args {
    #[inline]
    fn next_back(&mut self) -> Option<OsString> {
        self.inner.next_back()
    }
}

impl ExactSizeIterator for Args {
    #[inline]
    fn len(&self) -> usize {
        self.inner.len()
    }
}

impl Clone for Args {
    fn clone(&self) -> Args {
        Args { inner: self.inner.as_slice().iter().cloned().collect::<Vec<_>>().into_iter() }
    }
}
