//! aarch64/src/maplog.rs — the frames the kernel's TPHT tables are built
//! from (the page cache's, and the mapping log's when it follows).
//!
//! The store is `port::framestore::FrameStore`: one implementation, shared
//! with x86_64 and with the page cache's table.  An architecture gives it
//! its frames ([`ArchFrames`]): one zeroed page from the allocator, with
//! its `KZERO + pa` alias mapped in the kernel table.  aarch64 has no
//! permanent mapping of RAM: a page is reached at `KZERO + pa` once its
//! alias is mapped (as the fork's copy loop maps the pages it copies
//! through).  A table frame's alias lasts exactly as long as the table
//! holds the frame: `give` tears it down before the page goes back, since
//! back in the allocator it may be anyone's page next.  On the host there
//! is no allocator and no kernel table: the frames are heap pages.

use port::framestore::{Frames, NoFrame};
use port::mem::PAGE_SIZE_4K;

#[cfg(not(test))]
use port::mem::{PhysAddr, PhysRange};
#[cfg(not(test))]
use crate::pagealloc::{allocate_physpage, deallocate_physpage};
#[cfg(not(test))]
use crate::param::KZERO;
#[cfg(not(test))]
use crate::vm::{self, Entry, PageSize, PhysPageAllocator, RootPageTableType, VaMapping, VmTraitImpl};

/// The kernel's frames: one zeroed page from the allocator, its `KZERO + pa`
/// alias mapped for exactly as long as the table holds it, then given back
/// to the allocator with the alias gone.
pub struct ArchFrames;

/// Map (or idempotently re-map) a page's `KZERO + pa` alias in the kernel
/// table, read/write, as `proc::map_kernel_alias` does for the fork.
#[cfg(not(test))]
fn alias(pa: u64) -> Result<(), vm::PageTableError> {
    let mut physalloc = PhysPageAllocator {};
    let mut vmt = VmTraitImpl {};
    vm::kernel_pagetable()
        .map_phys_range(
            &mut physalloc,
            &mut vmt,
            "tphtframe",
            &PhysRange::with_pa_len(PhysAddr::new(pa), PAGE_SIZE_4K),
            VaMapping::Offset(KZERO),
            Entry::rw_kernel_data(),
            PageSize::Page4K,
            RootPageTableType::Kernel,
        )
        .map(|_| ())
}

/// Prove the frames' contract on this machine, once, with one frame:
/// taken, the frame is written through its alias (so the alias is mapped);
/// given back, the alias is gone.  Called from the one-shot boot
/// information line, after the console exists; every lock it takes it
/// takes alone.
#[cfg(not(test))]
pub fn selftest() {
    let Ok(pa) = <ArchFrames as Frames>::take() else {
        port::println!("maplog: frame selftest skipped, no frame to take");
        return;
    };
    // SAFETY: by the contract of `Frames`, the page `take` handed out is
    // zeroed, held by this caller alone, and mapped read/write at `at(pa)`
    // for `PAGE_SIZE_4K` bytes until `give`.
    unsafe { core::ptr::write_bytes(<ArchFrames as Frames>::at(pa), 0x5a, PAGE_SIZE_4K) };
    <ArchFrames as Frames>::give(pa);
    let va = (pa as usize).wrapping_add(KZERO);
    assert!(!vm::clear_kernel_leaf(va), "maplog: a frame's alias outlived its frame ({va:#x})");
    port::println!("maplog: frame alias selftest ok (pa {pa:#x})");
}

// The host's frames: page-sized, page-aligned heap allocations, counted
// per thread so a test can prove a structure gave every frame back.
#[cfg(test)]
mod seam {
    use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
    use std::cell::Cell;

    use super::NoFrame;
    use super::PAGE_SIZE_4K;

    thread_local! {
        /// Frames this thread has taken and not given back.  A frame may be
        /// given back on another thread than it was taken (a table one
        /// thread built is dropped by another), so the count saturates at
        /// zero rather than fail.
        static OUT: Cell<usize> = const { Cell::new(0) };
    }

    fn layout() -> Layout {
        Layout::from_size_align(PAGE_SIZE_4K, PAGE_SIZE_4K).expect("a page's layout")
    }

    pub(super) fn take() -> Result<u64, NoFrame> {
        // SAFETY: the layout is non-zero (a constant 4 KiB).
        let page = unsafe { alloc(layout()) };
        if page.is_null() {
            handle_alloc_error(layout());
        }
        // SAFETY: `page` is `PAGE_SIZE_4K` bytes just allocated, as the
        // layout says.
        unsafe { page.write_bytes(0, PAGE_SIZE_4K) };
        OUT.with(|out| out.set(out.get() + 1));
        Ok(page as u64)
    }

    pub(super) fn give(pa: u64) {
        // SAFETY: `pa` came from `take`'s `alloc` with this layout, and is
        // given back once here.
        unsafe { dealloc(pa as *mut u8, layout()) };
        OUT.with(|out| out.set(out.get().saturating_sub(1)));
    }

    pub(super) fn outstanding() -> usize {
        OUT.with(Cell::get)
    }
}

// SAFETY: in the kernel, `allocate_physpage` hands out a page that is
// zeroed and that nobody else reads or writes until `deallocate_physpage`
// returns it, and `take` maps that page read/write at `KZERO + pa` in the
// kernel table before returning, so `at` is a mapped address for as long
// as the page is held; `give` tears that alias down before the page goes
// back, so nothing reaches the page through the kernel's table once the
// allocator may hand it to anyone.
// On the host, `take` hands out a zeroed, page-aligned, exclusively held
// heap allocation and `give` returns it once.
unsafe impl Frames for ArchFrames {
    fn take() -> Result<u64, NoFrame> {
        #[cfg(not(test))]
        {
            let pa = allocate_physpage().map_err(|_| NoFrame)?.addr();
            if alias(pa).is_err() {
                let _ = deallocate_physpage(PhysAddr::new(pa));
                return Err(NoFrame);
            }
            Ok(pa)
        }
        #[cfg(test)]
        {
            seam::take()
        }
    }

    fn give(pa: u64) {
        #[cfg(not(test))]
        {
            // The alias goes down before the page goes back: it runs under
            // the kernel VM lock with nothing else held (a replaced table
            // is freed after the lock that guarded it), and a frame taken
            // and given back without its alias (the map failed) has none
            // to clear.
            let va = (pa as usize).wrapping_add(KZERO);
            let _ = vm::clear_kernel_leaf(va);
            if let Err(err) = deallocate_physpage(PhysAddr::new(pa)) {
                port::println!("maplog: give back frame {pa:#x}: {err:?}");
            }
        }
        #[cfg(test)]
        {
            seam::give(pa);
        }
    }

    fn at(pa: u64) -> *mut u8 {
        #[cfg(not(test))]
        {
            (pa as usize).wrapping_add(KZERO) as *mut u8
        }
        #[cfg(test)]
        {
            pa as *mut u8
        }
    }
}

#[cfg(test)]
mod tests {
    use super::seam::outstanding;
    use super::*;

    /// The host frames are heap pages: one taken is found at its own
    /// address, zeroed, and given back once.
    #[test]
    fn the_host_frames_are_zeroed_pages_given_back_once() {
        let before = outstanding();
        let pa = <ArchFrames as Frames>::take().expect("a page");
        assert_eq!(outstanding(), before + 1);
        let page = <ArchFrames as Frames>::at(pa) as usize;
        assert_eq!(page, pa as usize, "on the host a frame's address is the page");
        // SAFETY (test): `take`'s page is `PAGE_SIZE_4K` zeroed bytes for
        // as long as it is held, by the `Frames` contract.
        let bytes = unsafe { core::slice::from_raw_parts(page as *const u8, PAGE_SIZE_4K) };
        assert!(bytes.iter().all(|&byte| byte == 0), "a frame comes zeroed");
        <ArchFrames as Frames>::give(pa);
        assert_eq!(outstanding(), before, "given back once");
    }

}
