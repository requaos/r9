//! `std::io`'s error backend for r9: the kernel's message, interned by
//! the error table, read back by its slot.

#![forbid(unsafe_code)]

use crate::io::ErrorKind;

/// The slot of the last error (`errstr(2)`'s message, interned).
pub fn errno() -> i32 {
    crate::sys::errno()
}

pub fn is_interrupted(code: i32) -> bool {
    crate::sys::r9err::message(code) == "interrupted"
}

/// The kind the kernel's message names.  r9 has no errno; the message is
/// all there is, so the kinds are read off its words.
pub fn decode_error_kind(code: i32) -> ErrorKind {
    let msg = crate::sys::r9err::message(code);
    match () {
        _ if msg.contains("interrupted") => ErrorKind::Interrupted,
        _ if msg.contains("would block") => ErrorKind::WouldBlock,
        _ if msg.contains("does not exist")
            || msg.contains("not found")
            || msg.contains("not a numeric process name")
            || msg.contains("unknown per-process name")
            || msg.contains("not an fd number")
            || msg.contains("process name overflows")
            || msg.contains("fd number overflows") =>
        {
            ErrorKind::NotFound
        }
        _ if msg.contains("permission denied") || msg.contains("not owner") => {
            ErrorKind::PermissionDenied
        }
        _ if msg.contains("already exist") || msg.contains("file exists") => {
            ErrorKind::AlreadyExists
        }
        _ if msg.contains("closed pipe") => ErrorKind::BrokenPipe,
        // A directory opened for writing, by the kernel's mount device and by a file server.
        _ if msg.contains("is a directory") || msg.contains("directory opens") => {
            ErrorKind::IsADirectory
        }
        _ if msg.contains("not a directory") => ErrorKind::NotADirectory,
        _ if msg.contains("no space") => ErrorKind::StorageFull,
        _ if msg.contains("out of memory") || msg.contains("no free") => ErrorKind::OutOfMemory,
        _ if msg.contains("bad arg") || msg.contains("invalid") => ErrorKind::InvalidInput,
        // seek(2)'s refusals.
        _ if msg.contains("negative offset") => ErrorKind::InvalidInput,
        _ if msg.contains("stream device") => ErrorKind::NotSeekable,
        // A directory that still holds entries cannot be removed.
        _ if msg.contains("not empty") => ErrorKind::DirectoryNotEmpty,
        // What no device of r9's kernel does: wstat (every device today), create (paqfs, among others).
        _ if msg.contains("not implement") || msg.contains("unsupported") || msg.contains("has no create") => {
            ErrorKind::Unsupported
        }
        _ if msg.contains("timeout") || msg.contains("timed out") => ErrorKind::TimedOut,
        _ if msg.contains("connection refused") => ErrorKind::ConnectionRefused,
        _ if msg.contains("connection reset") => ErrorKind::ConnectionReset,
        _ if msg.contains("address in use") => ErrorKind::AddrInUse,
        _ => ErrorKind::Uncategorized,
    }
}

/// The kernel's message for the slot.
pub fn error_string(code: i32) -> String {
    crate::sys::r9err::message(code).to_owned()
}
