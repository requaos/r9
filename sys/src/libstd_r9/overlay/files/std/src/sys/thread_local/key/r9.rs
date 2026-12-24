//! Key-based thread-local storage for r9.
//!
//! Every thread finds its table through the pointer in the top of its own
//! Tos page — the kernel gives every process a private one, and its last
//! eight bytes, above the 88-byte `Tos` struct, are r9's.  A thread of the
//! std is an `rfork(RFMEM)` process: the fork copies the spawning thread's
//! Tos page, so until the thread's entry empties the slot it names the
//! spawner's table.  Nothing of the runtime touches a thread-local before
//! that (the entry's first step), and nothing else may: a table is made at
//! the first use of a thread-local by a thread that has none — the main
//! thread's, and a raw program's.
//!
//! Keys are one count for the whole family (a `LazyKey` is a static, and
//! under RFMEM the family shares its statics); the tables are each thread's
//! own, and go back at its exit.  Destructors are the protocol's, in xous's
//! shape: one list for the family, run at a thread's exit by
//! [`destroy_tls`], over that thread's table alone.
//!
//! A floor module: the slot and the tables are reached
//! through raw pointers.  Every `unsafe` is under its `SAFETY:` comment.

use crate::alloc::System;
use crate::boxed::Box;
use crate::mem::ManuallyDrop;
use crate::ptr::{self, null_mut};
use crate::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use crate::sync::atomic::{AtomicPtr, AtomicUsize};

pub type Key = usize;
pub type Dtor = unsafe extern "C" fn(*mut u8);

/// The top of the user stack, the kernel's own — exclusive, so the stack's
/// top page is the one below it — where the Tos lives: x86_64's
/// (`x86_64/src/exec.rs`) and aarch64's (`aarch64/src/exec.rs`; its Tos
/// occupies the top page, above the seed page).
#[cfg(target_arch = "x86_64")]
const USTACKTOP: usize = 0x0000_7fff_ffff_f000;
#[cfg(target_arch = "aarch64")]
const USTACKTOP: usize = 0x0000_8000_0000_0000;
#[cfg(target_arch = "riscv64")]
const USTACKTOP: usize = 0x0000_0020_4000_0000;

/// The Tos page's last eight bytes, above the 88-byte `Tos` struct.  The
/// kernel's seed writes nothing there — its test
/// `the_seed_leaves_the_tos_page_top_to_userland` pins it — and neither
/// does the first thread-local access of every std program.
const TOS_SLOT: usize = USTACKTOP - 8;

/// Keys start at 1; 0 is "no key", the protocol's sentinel.
static NEXT_KEY: AtomicUsize = AtomicUsize::new(1);

/// A table's length: r9's `std` uses a few dozen keys; a program that needs
/// more than this panics at key creation, not by a silent wrap.
pub const KEY_CAP: usize = 256;

type Table = [*mut u8; KEY_CAP];

/// The slot in this thread's Tos page: the address of the eight bytes,
/// as a pointer.  They are this process's own — aligned, mapped for the
/// process's life (the kernel never unmaps the stack's top page) and
/// written by nothing but this module.
#[inline]
fn slot() -> *mut *mut Table {
    ptr::with_exposed_provenance_mut(TOS_SLOT)
}

/// This thread's table, made now if it has none.
#[inline]
fn table() -> *mut Table {
    // SAFETY: the slot is this thread's alone (its own Tos page), and
    // holds a pointer or null: this module's own writing.
    let table = unsafe { slot().read() };
    if !table.is_null() {
        return table;
    }
    let fresh = Box::into_raw(Box::new([null_mut(); KEY_CAP]));
    // SAFETY: as above.  The thread had no table, so the word overwritten
    // here was read by nothing.
    unsafe { slot().write(fresh) };
    fresh
}

/// A spawned thread's table starts empty: its entry calls this before its
/// first thread-local, since the fork copied the spawning thread's pointer
/// — which stays the spawner's.
pub(crate) fn reset() {
    // SAFETY: the slot is this thread's alone (its own Tos page); the table
    // it names is the spawner's and is not touched.
    unsafe { slot().write(null_mut()) };
}

#[inline]
pub fn create(dtor: Option<Dtor>) -> Key {
    let key = NEXT_KEY.fetch_add(1, Relaxed);
    assert!(key < KEY_CAP, "r9: out of thread-local keys");
    if let Some(dtor) = dtor {
        register_dtor(key, dtor);
    }
    key
}

/// # Safety
///
/// `key` must come from `create`, and `value` must satisfy the dtor's
/// contract (if any) and stay valid until it is replaced.
#[inline]
pub unsafe fn set(key: Key, value: *mut u8) {
    debug_assert!(key < KEY_CAP);
    // SAFETY: `table()` is a live table of this thread's, which no other
    // thread reaches; `key` is below the table's length.
    unsafe { (*table())[key] = value }
}

/// # Safety
///
/// `key` must come from `create`.
#[inline]
pub unsafe fn get(key: Key) -> *mut u8 {
    debug_assert!(key < KEY_CAP);
    // SAFETY: as `set`: this thread's live table, `key` within it.
    unsafe { (*table())[key] }
}

/// # Safety
///
/// `key` must come from `create` and no longer be in use on any thread.
#[inline]
pub unsafe fn destroy(_key: Key) {
    // The key leaks: a `LazyKey` is a static, and a count that came round
    // again would hand one thread-local another's slot.
}

struct Node {
    dtor: Dtor,
    key: Key,
    next: *mut Node,
}

/// The family's destructors, newest first: pushed by compare-exchange, so
/// two threads making keys at once both land.
static DTORS: AtomicPtr<Node> = AtomicPtr::new(null_mut());

/// `create`'s own: the key is one it just made, so not registered yet.
fn register_dtor(key: Key, dtor: Dtor) {
    // The System allocator, as xous does: the list is reached while a
    // thread's thread-locals are still being made, and the allocator must
    // not depend on one.
    let mut node = ManuallyDrop::new(Box::new_in(Node { key, dtor, next: null_mut() }, System));
    // The head is swapped in whole, so every reader walks nodes whose
    // `next` is set.
    let mut head = DTORS.load(Acquire);
    loop {
        node.next = head;
        match DTORS.compare_exchange(head, &mut **node, Release, Acquire) {
            Ok(_) => return,
            Err(cur) => head = cur,
        }
    }
}

/// A thread's exit: the destructors over its table, the runtime's own
/// cleanup, and the table back.  The thread's entry calls it after the
/// thread's last code and before it exits; it acts on the calling thread
/// alone, and a thread that made no table has nothing to destroy.
pub(crate) fn destroy_tls() {
    // SAFETY: the slot is this thread's alone (its own Tos page), and
    // holds a pointer or null.
    let table = unsafe { slot().read() };
    if table.is_null() {
        return;
    }
    // SAFETY: this thread's table is live until the last line, and the
    // list is only ever added to.
    unsafe { run_dtors() };
    // SAFETY: the slot is this thread's.  It is cleared first, so nothing
    // after this point finds the freed table.
    unsafe { slot().write(null_mut()) };
    // SAFETY: the table is the Box `table()` made, this thread's alone, and
    // freed once: the slot no longer names it.
    drop(unsafe { Box::from_raw(table) });
}

/// The family's destructors over the calling thread's table.
///
/// # Safety
///
/// Called on the thread whose table it is, with that table live for the
/// call, and at that thread's exit: the destructors take each value.
// `inline(never)`, so that the table's deallocation is not reordered to
// before the destructors (xous's, from rust's PR 144465).
#[inline(never)]
unsafe fn run_dtors() {
    let mut any_run = true;
    // Rounds, so that a destructor which makes a new thread-local of this
    // thread has it destroyed too (Windows's and xous's five).
    for _ in 0..5 {
        if !any_run {
            break;
        }
        any_run = false;
        // The head is taken under its acquire; the list is only ever added
        // to, so a node reached lives as long as the family.
        let mut cur = DTORS.load(Acquire);
        while !cur.is_null() {
            // SAFETY: `cur` is a node of the list; its key came from
            // `create`, and the slot it names is this thread's table's,
            // which the contract says is live.
            unsafe {
                let key = (*cur).key;
                let value = get(key);
                if !value.is_null() {
                    set(key, null_mut());
                    ((*cur).dtor)(value);
                    any_run = true;
                }
                cur = (*cur).next;
            }
        }
    }
    crate::rt::thread_cleanup();
}
