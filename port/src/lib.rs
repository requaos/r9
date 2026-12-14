#![allow(clippy::upper_case_acronyms)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![cfg_attr(not(any(test)), no_std)]
#![feature(allocator_api)]
#![feature(step_trait)]
#![forbid(unsafe_op_in_unsafe_fn)]

extern crate alloc;

// Every port module carries
// #[forbid(unsafe_code)] EXCEPT the two named floor modules —
// `globalalloc` (the GlobalAlloc shim: the trait's unsafe fn surface, the
// arena-edge Block constructor, realloc, the QuickFit Sync proof) and
// `mcslock` (the lock/cell primitives: the MCS queue's raw node pointers +
// BusyCell + the MntCore Send proof) — plus the ONE named phase-08 bridge
// module `devip_waker` (the smoltcp RawWaker vtable + Waker::from_raw
// construction — irreducibly unsafe; see its entry below).  The forbid is
// a compile-time regression lock, not a promise: no new unsafe can enter
// any other port module without deleting its forbid attribute first.
// aead_loop (Phase 5, 05-20, SMP-13, D-28): the boot-switch-gated in-kernel
// `9P2000.aead` loopback server — a real `FidTable` + `Session` server over an
// `Arc`+`Lock` duplex link, mounted by the kernel's own client only when the
// exact `aeadloop=1` boot token is present.  Safe code only; a default boot
// starts nothing.
#[forbid(unsafe_code)]
pub mod aead_loop;
#[forbid(unsafe_code)]
pub mod allocator;
#[forbid(unsafe_code)]
pub mod attach;
#[forbid(unsafe_code)]
pub mod bitmapalloc;
// chan (Phase 4, D-22): the `9P2000.aead` envelope — the 28-byte header, the
// keyed BLAKE3 packet MAC and the per-direction session keys.  The `fid`
// module and its declaration land in plan 04-09 (Phase 4 D-22).
#[forbid(unsafe_code)]
pub mod chan;
#[forbid(unsafe_code)]
pub mod console;
#[forbid(unsafe_code)]
pub mod dat;
#[forbid(unsafe_code)]
pub mod devcons;
#[forbid(unsafe_code)]
pub mod devenv;
#[forbid(unsafe_code)] pub mod devaudio;
#[forbid(unsafe_code)]
pub mod devdup;
#[forbid(unsafe_code)]
pub mod devether;
#[forbid(unsafe_code)]
pub mod devdraw;
#[forbid(unsafe_code)]
pub mod devgpu;
#[forbid(unsafe_code)] pub mod devvm;
#[forbid(unsafe_code)]
pub mod devip;
// devip_waker (the file is port/src/devip/waker.rs) — the phase-08 ONE
// named unsafe site in the devip work: the smoltcp socket-waker → r9
// wake bridge (D-05).  It is mounted at the crate root via #[path]
// precisely BECAUSE the forbid on `devip` above propagates into
// submodules — as `devip::waker` the named exception would be
// uncompilable.  Every other devip module carries the forbid.  (Beside
// globalalloc/mcslock, the named floor modules — this one is a named
// bridge, not floor; the UNSAFE-AUDIT.md entry carries the site counts.)
#[path = "devip/waker.rs"]
pub mod devip_waker;
#[forbid(unsafe_code)]
pub mod devmnt;
// pager_bridge (06-14, DIST-16): the safe join between verified BulkPage
// ciphertext frames, the ds/ sealed-frame table, the per-arch fault commit
// routine and the retiring-generation rekey drain.  Zero unsafe.
#[forbid(unsafe_code)]
pub mod pager_bridge;
#[forbid(unsafe_code)]
pub mod devpipe;
#[forbid(unsafe_code)]
pub mod devproc;
// proc_mig (Phase M.3): the portable `#p` migration core — the safe
// `ProcMigHooks` seam, the `R9DIRTY1` Roaring dirty stream and the
// `R9PSNAP1` frozen-process snapshot.  Zero unsafe; arch MMU/IPI plumbing
// stays behind the trait.
#[forbid(unsafe_code)]
pub mod proc_mig;
#[forbid(unsafe_code)]
pub mod devsrv;
// devcap (18-02, AUTH-03) — the `#¤` capability device, a semantics
// port of 9k's devcap.c.  Compiles everywhere (aarch64 included — the
// v2.0-pin freeze bars aarch64 SOURCE changes, not port additions);
// the namec registry arm is cfg(dev_cap)-gated so no frozen config
// ever declares the device.
#[forbid(unsafe_code)]
pub mod devcap;
// hmacsha1 (18-02, AUTH-03): hand-rolled SHA-1+HMAC in pure safe Rust
// (the devcons ChaCha20 no-new-crate precedent) — devcap's donor cap
// format hashes with it.
#[forbid(unsafe_code)]
pub mod hmacsha1;
// rc4 (19-04, DESK-04): the donor-verbatim rc4_256 key class + the
// SSL-format framing arithmetic + dec64 — devssl's algorithm half
// (libsec rc4.c / devssl.c / libc u64.c as the donors of record).
#[forbid(unsafe_code)]
pub mod rc4;
// devssl (19-04, DESK-04) — the `#D` device pushssl hard-codes, a
// semantics port of 9k's devssl.c (the devcap skeleton).  Compiles
// everywhere (aarch64 included — the v2.0-pin freeze bars aarch64
// SOURCE changes, not port additions).
#[forbid(unsafe_code)]
pub mod devssl;
#[forbid(unsafe_code)]
pub mod devroot;
// devsd (plan 13-01, STOR-14) — the storage device `#S`, a semantics port
// of Harvey's devsd.c over the arch side's block driver (virtio-blk).
// Compiles everywhere; the namec registry arm is cfg(dev_sd)-gated, so a
// config serves the device by declaring `sd` — and until the arch side
// publishes a driver the tree it attaches carries no unit.
#[forbid(unsafe_code)]
pub mod devsd;
pub mod exportfs;
pub mod legacy_9p;
pub mod mesh;
pub mod mesh_route;
// elf (plan 09-18, STD-K06): what a static ELF64's program headers state,
// read into the image table.  Pure safe code.
#[forbid(unsafe_code)]
pub mod elf;
// errstr (plan 13-01, its deferred items 2 and 4): the error string's
// bound (ERRMAX), ERRSTR(41)'s swap (the donor's generrstr) and the words
// a refused name is reported in (namelenerror).  Pure safe code.
#[forbid(unsafe_code)]
pub mod errstr;
#[forbid(unsafe_code)]
pub mod fdgrp;
#[forbid(unsafe_code)]
pub mod fdt;
// fid (Phase 4, 04-09, D-22; the slab table lands in Phase 5, 05-06, CORR-03):
// the `9P2000.aead` hybrid handle layouts — `StatefulHandle`, `StatelessCap`,
// `FidHandle`, the 56-byte `FidEntry`, the volatility class and the qid codec
// (WIRE-07, WIRE-10, amended by Phase 5 D-07..D-13).  Safe code only: the
// entry is packed field by field with `to_le_bytes`, never transmuted, and the
// `FidTable` wraps the `ds::slab` Boehm seqlock slab under the forbid
// (COMPENDIUM listing 9.6's `PodSlot` + `transmute` is not copied).
#[forbid(unsafe_code)]
pub mod fid;
pub mod globalalloc;
// image (plan 09-18, STD-K06): a process image's loadable segments — the
// one table every consumer asks about a page, filled by an a.out header or
// an ELF64's program headers alike.  Pure safe code.
#[forbid(unsafe_code)]
pub mod image;
// kproc (Phase 17, 17-02, MEM-20, D-05/D-16): kernel-process creation and the
// unified block/wake registry shared by kernel workers and devpipe.
#[forbid(unsafe_code)]
pub mod kproc;
#[forbid(unsafe_code)]
pub mod maths;
pub mod mcslock;
#[forbid(unsafe_code)]
pub mod mem;
#[forbid(unsafe_code)] pub mod migration_wire;
#[forbid(unsafe_code)] pub mod reclaim_batch;
#[forbid(unsafe_code)]
pub mod namec;
#[forbid(unsafe_code)]
pub mod netif;
#[forbid(unsafe_code)]
pub mod pagealloc;
// palloc (Phase 5, 05-16, MEM-07, D-14/D-17/D-21): the portable
// non-cryptographic frame pools — Roaring clean/dirty/active/pinned sets,
// per-frame atomic pin counts, the ~15% High-Water Pager, and the live
// evictor hook (alloc_clean drops PAGE_ALLOC Rank 70 before evict_fn).
#[forbid(unsafe_code)]
pub mod palloc;
// superpage (Phase 5, 05-16, MEM-08): the exact 64-byte, 64-byte-aligned
// SuperpageResidency ([AtomicU64; 8] over 512 4 KiB sub-pages).
#[forbid(unsafe_code)]
pub mod superpage;
// swapindex, swap, pageout (Phase 17, 17-02, MEM-21/MEM-23,
// D-02/D-05/D-07/D-08/D-11/D-12/D-19/D-20): cold frame-backed GrowingTpht
// swap index, address-space table, alias map, CRC32C-verified LZ4 zram pool,
// Tier 2 block-device seam, and kernel pager / quarantine engine.
#[forbid(unsafe_code)]
pub mod swapindex;
#[forbid(unsafe_code)]
pub mod swap;
#[forbid(unsafe_code)]
pub mod swap_blk;
#[forbid(unsafe_code)]
pub mod pageout;
// pagecache (Phase 5, 05-16, MEM-16, D-18/D-29): the growing-TPHT
// `palloc.hash` image page cache — exact (image_id, page_idx) keys on a
// GrowingTpht over FrameStore (page frames, sized by DEBT-04's
// banks_for_occupancy as it doubles; since 2026-11-28 no store is a default
// and none comes from the heap), shared-text rmap tracking, and the
// unpinned eviction selector under PAGE_CACHE (Rank 20).
#[forbid(unsafe_code)]
pub mod pagecache;
#[forbid(unsafe_code)]
pub mod paqfs;
#[forbid(unsafe_code)]
pub mod pgrp;
#[forbid(unsafe_code)]
pub mod rendez;
#[forbid(unsafe_code)]
pub mod rfork;
// tod (plan 09-10, STD-06; the owner's D-12 and D-15): the time of day —
// the wall clock's state, read without a lock from anywhere and written
// under one by the boot's anchor and `#c/bintime`'s three writes (the
// donor's port/tod.c).  Safe code only: five atomics under a seqlock's
// version, both architectures' clocks over the one arithmetic.
#[forbid(unsafe_code)]
pub mod tod;
// sched (Phase 5, 05-08, SMP-11, D-23/D-25/D-26): the portable per-CPU
// work-stealing scheduler run queues — cache-line-aligned
// IrqSpinLock<VecDeque<u64>> queues at LockRank::RunQueue (60), local FIFO
// pop, victim steal via try_lock (never two RunQueue locks held), and the
// idle-cpu bitmask whose enqueue-time consult names the reschedule-IPI
// target.  Host-tested multi-threaded; both arch crates consume it (plans
// 05-09..12).
#[forbid(unsafe_code)]
pub mod sched;
// setops (Phase 5, MEM-17, D-19): the Roaring SIMD dispatch seam re-exported
// across the R4 crate boundary.  The one reserved audited unsafe module stays
// in `ds/src/setops_simd.rs`; the arch crates reach the runtime dispatch and
// boot self-test strictly through `port::setops` without depending on `ds`
// (lintcontract R4).  Safe code only here.
#[forbid(unsafe_code)]
pub mod setops {
    pub use ds::setops::{enable_simd, register_simd_guard, selftest_simd_matches_scalar};
}
// smp (Phase 5, 05-07, SMP-02/SMP-07/SMP-12, D-25/D-26): the portable SMP
// core — the SmpArch per-CPU hook boundary (registered once by the arch
// crate before CPU 1 starts), the documented LockRank table with
// debug/gate rank assertions and the per-cpu progress watchdog, and the
// lock-free TLB shootdown coordinator.  Unsafe-free: the one pointer
// bridge (the publish-once cell behind register_arch) lives in the
// mcslock floor module.
#[forbid(unsafe_code)]
pub mod smp;
// tpht (2026-11-28, the per-process mapping log): the growing Flattened
// TPHT and its storage seam re-exported across the R4 crate boundary, as
// `setops` is.  A log's table is built on the page cache's structure
// (`ds::tpht`); the arch crates reach the growing table, the store trait
// and the layout facts strictly through `port::tpht` without depending on
// `ds` (lintcontract R4).  Safe code only here.
#[forbid(unsafe_code)]
pub mod tpht {
    pub use ds::tpht::flattened::TphtBucketHeader;
    pub use ds::tpht::growing::{Growth, GrowingTpht, Handback, Insert, Snapshot, Table};
    pub use ds::tpht::store::{
        CHAIN_END, OverflowNode, TphtStore, bank_layout, home_layout, overflow_layout,
    };
    pub use ds::tpht::{HOME_SLOTS, TphtError};
    pub use crate::framestore::{FrameStore, Frames, NoFrame};
    pub use crate::proclog::{LogLock, ProcLog, Record};
}
// framestore (2026-11-28, the TPHT on frames): a TPHT's words in whole page
// frames, over a `Frames` source an arch supplies (take a zeroed frame, give
// it back, the kernel's address of a frame).  It holds the one `unsafe`
// block that turns a frame address into a reference, and `Frames` is an
// unsafe trait (a store's soundness rests on its contract), so it carries
// no forbid, as `globalalloc` and `mcslock` do not.
pub mod framestore;

// lease (Phase 6, 06-10): the 64-byte QTLEASED record, per-client revoke
// fencing and the client volatility cache (DIST-03, DIST-04).  Forbids
// unsafe; the TPHT store is the safe generic seam.
#[forbid(unsafe_code)]
pub mod lease;

// union (Phase 6, 06-11): per-layer Roaring skip filters, speculative
// parallel probes, the 32-byte route cache and MNT_MESH_SOFT isolation
// (DIST-06, RFC §8).  Forbids unsafe; the route shard is the safe
// TphtStore seam.
#[forbid(unsafe_code)]
pub mod union;

// ring (Phase 6, 06-11): the #M shared submission/completion ring
// (DIST-08, D-12).  Forbids unsafe; the live node maps the arch's
// SharedSegment over the same atomic words.
#[forbid(unsafe_code)]
pub mod ring;
// proclog (2026-11-28, the per-process mapping log): a process's per-page
// records on a growing TPHT in frames, safe between two CPUs (reader
// tickets, a walking flag, inserts and steps under the process table's
// lock with the next table built before it).  Generic over the record, the
// frames and the lock, so both arches run the one protocol.  The unsafe
// trait impls live in the arch crates; nothing here is `unsafe`.
#[forbid(unsafe_code)]
pub mod proclog;
#[forbid(unsafe_code)] pub mod devvirtioport;
#[forbid(unsafe_code)]
pub mod virtio;

// The allocator's tests live at the crate root (NOT under the
// forbidden allocator module) so the pin tests' arena constructions keep
// their unsafe blocks — the test bodies are byte-verbatim from the
// pre-redesign module; the wave-3 additions pin the tripwire/exhaustion/
// realloc-stress behavior of the index/arena model.
#[cfg(test)]
mod allocator_tests;
// The virtio transport's tests live at the crate root for the same
// reason: the Vec-backed mock arenas and the op-order log need alloc/std
// while port::virtio itself keeps its unsafe-free forbid attribute.
#[cfg(test)]
mod virtio_tests;
// The VirtIO-GPU controlq pins (Phase 14, GFX-02/GFX-03) live here for
// the same reason: the queue simulator and the scanout DMA mock need
// alloc/std while port::virtio keeps its unsafe-free forbid attribute.
#[cfg(test)]
mod virtio_gpu_tests;
#[cfg(test)]
mod virtio_input_tests;
// The VirtIO-Console queue pins (Phase M.1) live here for the same reason.
#[cfg(test)]
mod virtio_console_tests;
// The devether/netif pins live at the crate root for the same reason:
// the frame-store drive and the stub wake log need alloc/std while
// port::devether/port::netif keep their unsafe-free forbid attributes.
#[cfg(test)]
mod devether_tests;
// The RX chain slice-arithmetic pins live at the crate root for the
// same reason: the Vec-backed ring arena and the device-write
// simulation need alloc/std while port::virtio keeps its forbid.
#[cfg(test)]
mod rx_chain_tests;
// The devip seam pins live at the crate root for the same reason: the
// scripted-device drives and the stub wake log need alloc/std while
// port::devip keeps its unsafe-free forbid attribute (and the waker
// bridge keeps its lone documented exception).
#[cfg(test)]
mod devip_tests;
// The namec union pins (17-05, WINDOWS #45) live at the crate root for
// the same reason: the synthetic paqfs image and the stub env-group
// hook need alloc/std while port::namec keeps its unsafe-free forbid
// attribute.
#[cfg(test)]
mod namec_tests;
// The devcap pins (18-02) live at the crate root for the same reason:
// the stub user/tick hooks and the FIFO fixtures need alloc/std while
// port::devcap keeps its unsafe-free forbid attribute.
#[cfg(test)]
mod devcap_tests;
// The devssl pins (19-04) live at the crate root for the same reason:
// the devcons user-seam stub + the pipe loopback fixtures need
// alloc/std while port::devssl keeps its unsafe-free forbid attribute.
#[cfg(test)]
mod devssl_tests;
// The console's pins live at the crate root for the same reason: the
// fake uart, the wedged printer's parked thread and the fake clock need
// std while port::console keeps its unsafe-free forbid attribute.
#[cfg(test)]
mod console_tests;
// The virtio-blk transport's pins (13-01, STOR-14) live at the crate root
// for the same reason: the logged mock memory and the device-side
// completion need std while port::virtio keeps its forbid attribute.
#[cfg(test)]
mod virtio_blk_tests;
// The devsd pins (13-01, STOR-14) live at the crate root for the same
// reason: the RAM-disk mock driver and the stub block/wake hooks need
// alloc/std while port::devsd keeps its unsafe-free forbid attribute.
#[cfg(test)]
mod devsd_tests;

pub type Result<T> = core::result::Result<T, &'static str>;

/// The shared fixed capacity of every kernel waiter set (WR-05, 17-03):
/// one waiter slot per possible proc.  The port crate cannot import the
/// arch crates' `MAX_PROCS` (they depend on port), so the value is
/// defined HERE, once, and mirrors both arches' `MAX_PROCS` under the
/// same `cfg(dev_churn)` split (`x86_64/src/proc.rs` and
/// `aarch64/src/proc.rs`, each asserting `port::MAX_WAITERS == MAX_PROCS`
/// at compile time).  The waiter sets' loud full arm (counted + reported,
/// never a silent drop) remains as the runtime guard; callers drain in
/// [`WAKE_BATCH`]-sized stack chunks so 2,048 slots never put a 16 KiB
/// buffer on a 28 KiB kernel stack.
#[cfg(not(dev_churn))]
pub const MAX_WAITERS: usize = 512;
#[cfg(dev_churn)]
pub const MAX_WAITERS: usize = 2048;

/// Stack-buffer chunk size for allocation-free waiter drains (512 bytes
/// on the stack — safe even when an IRQ interrupts a deep kernel call).
pub(crate) const WAKE_BATCH: usize = 64;
