//! The error table: r9's kernel reports errors as strings (`errstr(2)`,
//! Plan 9's one error channel), and `std::io::Error` carries an integer.
//! Every distinct message is interned once, and the slot number is the
//! "os error" number; a program sees the kernel's own words.
//!
//! A fixed table: the kernel's messages are a bounded set (a file server's
//! are not, in principle, so slot 0 is a shared "os error" one).  Behind
//! `std`'s own mutex: it is read on every failed call, and nothing inside
//! the lock allocates for, or touches, what a lock could depend on — an
//! error interned while the allocator runs would be the one re-entrance,
//! and `cvt` is never called from there.

#![forbid(unsafe_code)]

use crate::sync::Mutex;
use crate::sync::atomic::Ordering::Relaxed;
use crate::sync::atomic::{AtomicI32, Ordering};

/// The most messages the table holds; slot 0 is the shared one.
pub const TABLE_LEN: usize = 1024;

/// The slot of the last error, for `io::Error::last_os_error()`.
static LAST: AtomicI32 = AtomicI32::new(0);

static TABLE: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Take the table under its lock, poisoned or not (a panic inside an
/// error-interning closure cannot leave the table half-written in a way
/// that matters: the slot count and the string are pushed together).
fn with<R>(f: impl FnOnce(&mut Vec<&'static str>) -> R) -> R {
    let mut table = TABLE.lock().unwrap_or_else(|e| e.into_inner());
    if table.is_empty() {
        table.push("os error");
    }
    f(&mut table)
}

pub fn init() {
    with(|_| ());
}

/// The slot of `msg`, interning it on first sight, and the last error.
/// Slot 0 is never handed out.
pub fn intern(msg: &[u8]) -> i32 {
    let slot = with(|table| match table.iter().position(|s| s.as_bytes() == msg) {
        Some(i) => i,
        None if table.len() < TABLE_LEN => {
            table.push(Box::leak(String::from_utf8_lossy(msg).into_owned().into_boxed_str()));
            table.len() - 1
        }
        None => 0,
    });
    LAST.store(slot as i32, Relaxed);
    slot as i32
}

/// The last error's slot.
pub fn last() -> i32 {
    LAST.load(Relaxed)
}

/// The message interned at `code`.
pub fn message(code: i32) -> &'static str {
    with(|table| table.get(code as usize).copied().unwrap_or("os error"))
}
