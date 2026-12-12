//! Ownership transfer for SAF descriptors detached by Kotlin.

use std::os::fd::{FromRawFd, OwnedFd, RawFd};

/// Adopt a descriptor that Kotlin's `ParcelFileDescriptor.detachFd()` has
/// relinquished.
///
/// # Safety
///
/// `fd` must be a live, owned descriptor that the JVM no longer owns.  The
/// caller must not close it elsewhere; [`OwnedFd::drop`] is the sole closer.
pub unsafe fn adopt_detached_fd(fd: RawFd) -> Result<OwnedFd, &'static str> {
    if fd < 0 {
        return Err("SAF broker returned a negative descriptor");
    }
    // SAFETY: the caller guarantees `fd` is live and ownership was detached
    // from the JVM, so constructing exactly one `OwnedFd` is sound.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::os::fd::IntoRawFd;

    #[test]
    fn adopts_exactly_one_owned_descriptor() {
        let file = File::open("/dev/null").expect("open");
        let raw = file.into_raw_fd();
        // SAFETY: `raw` came from `into_raw_fd`, so the JVM/file no longer owns it.
        let owned = unsafe { adopt_detached_fd(raw) }.expect("adopt");
        drop(owned);
    }

    #[test]
    fn refuses_negative_descriptors() {
        // SAFETY: -1 is never a valid descriptor; the function rejects it
        // before constructing an `OwnedFd`.
        let error = unsafe { adopt_detached_fd(-1) }.unwrap_err();
        assert_eq!(error, "SAF broker returned a negative descriptor");
    }
}
