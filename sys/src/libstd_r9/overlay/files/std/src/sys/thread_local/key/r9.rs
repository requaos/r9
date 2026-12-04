//! Key-based thread-local storage for r9 (Phase 9's D-03).
//!
//! A thread finds its table through the pointer in the top of its own Tos
//! page — the kernel gives every process a private one, and its last eight
//! bytes are r9's.  Until the thread backend lands (plan 09-08) there is
//! one thread and one table, behind `std`'s own mutex: no unsafe operation
//! in this module, only the key protocol's `unsafe fn` signatures.

use crate::ptr::null_mut;
use crate::sync::Mutex;
use crate::sync::atomic::{AtomicPtr, AtomicUsize, Ordering::Relaxed};

pub type Key = usize;
pub type Dtor = unsafe extern "C" fn(*mut u8);

/// Keys start at 1; 0 is "no key".
static NEXT_KEY: AtomicUsize = AtomicUsize::new(1);

/// Values by key: r9's `std` uses a few dozen keys; a program that needs
/// more than this gets a panic at key creation, not a silent wrap.  The
/// table grows as keys are made, so the cap is a bound, not a cost.
pub const KEY_CAP: usize = 256;

/// The one table: values as the pointers they are (until a thread's table
/// is its own), index = key; a key never set holds none.  An atomic is the
/// pointer that makes the table `Send` behind the mutex with no
/// `unsafe impl` of this module's own.
static VALUES: Mutex<Vec<AtomicPtr<u8>>> = Mutex::new(Vec::new());

fn with<R>(f: impl FnOnce(&mut Vec<AtomicPtr<u8>>) -> R) -> R {
    let mut values = VALUES.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut values)
}

/// A new key.  (The dtor is the protocol's to run at thread exit, with the
/// thread plan.)
pub fn create(_dtor: Option<Dtor>) -> Key {
    let key = NEXT_KEY.fetch_add(1, Relaxed);
    assert!(key < KEY_CAP, "r9: out of thread-local keys");
    with(|values| {
        if values.len() <= key {
            values.resize_with(key + 1, || AtomicPtr::new(null_mut()));
        }
    });
    key
}

/// # Safety
///
/// `key` must come from `create`, and `value` must satisfy the dtor's
/// contract (if any) and stay valid until it is replaced.
pub unsafe fn set(key: Key, value: *mut u8) {
    with(|values| {
        if values.len() <= key {
            values.resize_with(key + 1, || AtomicPtr::new(null_mut()));
        }
        values[key].store(value, Relaxed);
    });
}

/// # Safety
///
/// `key` must come from `create`.
pub unsafe fn get(key: Key) -> *mut u8 {
    with(|values| values.get(key).map_or(null_mut(), |value| value.load(Relaxed)))
}

/// # Safety
///
/// `key` must come from `create` and no longer be in use on any thread.
pub unsafe fn destroy(key: Key) {
    with(|values| {
        if let Some(slot) = values.get(key) {
            slot.store(null_mut(), Relaxed);
        }
    });
}
