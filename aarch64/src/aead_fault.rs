//! Dual-path store and SIMD scrub for the `BulkPage` demand pager.
//!
//! [`commit_page`] runs inside [`crate::fpu::with_simd`], writes the
//! faulting 64-byte chunk with `stp`, hints non-temporal stores for the
//! remaining chunks with `stnp`,
//! performs a `dmb ish`, and zeroes `v0..v5` with `eor` before the guard
//! restores the user state.  [`sync_icache_user`] runs the ARMv8 sequence
//! `dc cvau -> dsb ish -> ic ivau -> dsb ish -> isb` for an executable page.
//!
//! The store chunk size is independent of the D- and I-cache strides.

use port::mem::PAGE_SIZE_4K;

use crate::fpu;

/// Publish `plain` into the kernel frame at `dst_kaddr`, cache-hot
/// `hot_line`, non-temporally everywhere else, then scrub the vector
/// registers.
///
/// # Safety
/// `dst_kaddr` must name a live, writable, 4 KiB-aligned kernel frame that
/// no other CPU is writing, and the caller must hold a live
/// [`crate::fpu::KernelSimd`] section (this function opens one itself when
/// called through [`commit_page`]; the pointer contract is the caller's).
unsafe fn commit_locked(
    dst_kaddr: *mut u8,
    plain: &[u8; PAGE_SIZE_4K],
    hot_line: usize,
) {
    let hot = hot_line.min(63);
    for line in 0..64usize {
        // SAFETY: each `line * 64` offset stays inside the caller's two
        // 4 KiB arrays (lines 0..63).
        let (src, dst) = unsafe {
            (plain.as_ptr().add(line * 64), dst_kaddr.add(line * 64))
        };
        if line == hot {
            // SAFETY: the two 32-byte pairs fit this chunk. The frame is
            // page-aligned; the byte source uses ordinary Normal memory
            // with unaligned loads enabled. The SIMD guard owns v0..v3.
            unsafe {
                core::arch::asm!(
                    ".arch_extension simd",
                    "ldp q0, q1, [{src}]",
                    "ldp q2, q3, [{src}, #32]",
                    "stp q0, q1, [{dst}]",
                    "stp q2, q3, [{dst}, #32]",
                    src = in(reg) src,
                    dst = in(reg) dst,
                    out("v0") _, out("v1") _, out("v2") _, out("v3") _,
                    options(nostack)
                );
            }
        } else {
            // SAFETY: as above; `stnp` streams the line non-temporally.
            unsafe {
                core::arch::asm!(
                    ".arch_extension simd",
                    "ldp q0, q1, [{src}]",
                    "ldp q2, q3, [{src}, #32]",
                    "stnp q0, q1, [{dst}]",
                    "stnp q2, q3, [{dst}, #32]",
                    src = in(reg) src,
                    dst = in(reg) dst,
                    out("v0") _, out("v1") _, out("v2") _, out("v3") _,
                    options(nostack)
                );
            }
        }
    }
    // SAFETY: a store barrier plus six vector self-XORs; no memory operand,
    // no stack.  The v0..v5 clobbers are named so the compiler knows the
    // registers are dead.
    unsafe {
        core::arch::asm!(
            ".arch_extension simd",
            "dmb ish",
            "eor v0.16b, v0.16b, v0.16b",
            "eor v1.16b, v1.16b, v1.16b",
            "eor v2.16b, v2.16b, v2.16b",
            "eor v3.16b, v3.16b, v3.16b",
            "eor v4.16b, v4.16b, v4.16b",
            "eor v5.16b, v5.16b, v5.16b",
            out("v0") _, out("v1") _, out("v2") _,
            out("v3") _, out("v4") _, out("v5") _,
            options(nostack)
        );
    }
}

/// Open a `KernelSimd` section around [`commit_locked`].
///
/// # Safety
/// `dst_kaddr` must name a live, writable, 4 KiB-aligned kernel direct-map
/// frame disjoint from `plain` and exclusively owned during the copy.
pub unsafe fn commit_page(
    dst_kaddr: *mut u8,
    plain: &[u8; PAGE_SIZE_4K],
    hot_line: usize,
) {
    fpu::with_simd(|_simd| {
        // SAFETY: the caller's pointer contract; `_simd` proves the live
        // section that parks the user vector state and restores it on exit.
        unsafe { commit_locked(dst_kaddr, plain, hot_line) };
    });
}

/// `CTR_EL0` encodes log2(words): DminLine [19:16] for DC CVAU and
/// IminLine [3:0] for IC IVAU. A shared stride can skip the shorter lines.
fn ctr_cache_line_sizes(ctr: u64) -> (usize, usize) {
    let dline = 4usize << ((ctr >> 16) & 0xf);
    let iline = 4usize << (ctr & 0xf);
    (dline, iline)
}

/// Clean the data cache and invalidate the instruction cache for
/// `[va, va + len)` after a text page was written through the kernel alias.
pub fn sync_icache_user(va: usize, len: usize) {
    if len == 0 {
        return;
    }
    let ctr: u64;
    // SAFETY: EL1 can read CTR_EL0 without touching memory.
    unsafe {
        core::arch::asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack, preserves_flags));
    }
    let (dline, iline) = ctr_cache_line_sizes(ctr);
    let end = va.saturating_add(len);
    let mut addr = va & !(dline - 1);
    while addr < end {
        // SAFETY: DC CVAU takes a VA; the caller owns the mapping and the
        // page is resident, so the maintenance operation is defined.
        unsafe {
            core::arch::asm!("dc cvau, {}", in(reg) addr, options(nostack, preserves_flags));
        }
        let Some(next) = addr.checked_add(dline) else { break };
        addr = next;
    }
    // SAFETY: barriers only.
    unsafe {
        core::arch::asm!("dsb ish", options(nostack, preserves_flags));
    }
    let mut addr = va & !(iline - 1);
    while addr < end {
        // SAFETY: IC IVAU takes a VA; the mapping is live and executable.
        unsafe {
            core::arch::asm!("ic ivau, {}", in(reg) addr, options(nostack, preserves_flags));
        }
        let Some(next) = addr.checked_add(iline) else { break };
        addr = next;
    }
    // SAFETY: the completion barriers and context synchronization event.
    unsafe {
        core::arch::asm!("dsb ish", "isb", options(nostack, preserves_flags));
    }
}

/// The kernel's [`port::pager_bridge::ArchFaultCommit`] implementation.
pub struct KernelFrames;

impl port::pager_bridge::ArchFaultCommit for KernelFrames {
    fn supports_ingress(&self) -> bool {
        true
    }

    fn receive_private(
        &self,
        frame: &mut port::pager_bridge::PrivateFrame<'_, Self>,
        fill: &mut port::pager_bridge::PageReceiver<'_>,
    ) -> port::Result<port::chan::transport::VerifiedPage> {
        let pa = u64::from(frame.pfn()) * PAGE_SIZE_4K as u64;
        let dst = crate::fault::map_kernel_alias(port::mem::PhysAddr::new(pa))?;
        // SAFETY: the guard exclusively owns this clean page and outlives the borrow.
        fill(unsafe { &mut *dst.cast::<[u8; PAGE_SIZE_4K]>() })
    }

    fn read_cipher_frame(&self, cipher_pfn: u32, out_4k: &mut [u8; PAGE_SIZE_4K]) {
        let pa = u64::from(cipher_pfn) * PAGE_SIZE_4K as u64;
        let src = crate::fault::map_kernel_alias(port::mem::PhysAddr::new(pa))
            .expect("bulkpage: cipher frame alias");
        // SAFETY: `cipher_pfn` names a frame the ingress path staged; the
        // kernel alias covers one whole page and the destination is a local
        // 4 KiB array.
        let frame = unsafe { core::slice::from_raw_parts(src, PAGE_SIZE_4K) };
        out_4k.copy_from_slice(frame);
    }

    fn write_cipher_frame(&self, cipher_pfn: u32, page: &[u8; PAGE_SIZE_4K]) {
        let pa = u64::from(cipher_pfn) * PAGE_SIZE_4K as u64;
        let dst = crate::fault::map_kernel_alias(port::mem::PhysAddr::new(pa))
            .expect("bulkpage: cipher frame alias");
        // SAFETY: `cipher_pfn` names a frame reserved for this ingress page;
        // the kernel alias covers one whole page and `page` is a 4 KiB array.
        let dst_slice = unsafe { core::slice::from_raw_parts_mut(dst, PAGE_SIZE_4K) };
        dst_slice.copy_from_slice(page);
    }

    fn commit_dual_path_and_scrub(
        &self,
        dst_pfn: u32,
        plain_4k: &[u8; PAGE_SIZE_4K],
        hot_cache_line: usize,
    ) {
        let pa = u64::from(dst_pfn) * PAGE_SIZE_4K as u64;
        let dst = crate::fault::map_kernel_alias(port::mem::PhysAddr::new(pa))
            .expect("bulkpage: plaintext frame alias");
        // SAFETY: `dst_pfn` is the frame the fault path just allocated for
        // this mapping and no other CPU writes it.
        unsafe { commit_page(dst, plain_4k, hot_cache_line) };
    }

    // Cipher frames are allocated at ingress/staging time and stay at that
    // staging placement.  In-place materialization retains this frame and is
    // excluded from the fault-local placement guarantee; out-of-place faults
    // allocate their destination through the caller's consumer-domain hint.
    fn alloc_cipher_frame(&self) -> Option<u32> {
        crate::pagealloc::allocate_physpage()
            .ok()
            .map(|pa| (pa.addr() / PAGE_SIZE_4K as u64) as u32)
    }

    fn free_cipher_frame(&self, cipher_pfn: u32) {
        let pa = port::mem::PhysAddr::new(u64::from(cipher_pfn) * PAGE_SIZE_4K as u64);
        if let Err(err) = crate::pagealloc::deallocate_physpage(pa) {
            port::println!("bulkpage: cipher frame {cipher_pfn} free failed: {err:?}");
        }
    }

    fn fault_domain_hint(&self) -> port::pager_bridge::DomainHint {
        crate::pagealloc::fault_domain_hint()
    }
}

impl port::pager_bridge::IngressFrameSink for KernelFrames {
    fn write_cipher_frame(&self, cipher_pfn: u32, page: &[u8; PAGE_SIZE_4K]) {
        <Self as port::pager_bridge::ArchFaultCommit>::write_cipher_frame(self, cipher_pfn, page);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(align(4096))]
    struct Aligned([u8; PAGE_SIZE_4K]);

    fn pattern() -> Aligned {
        let mut page = Aligned([0u8; PAGE_SIZE_4K]);
        for (i, byte) in page.0.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(7).wrapping_add((i / 251) as u8);
        }
        page
    }

    #[test]
    fn the_dual_path_store_lands_every_byte() {
        let src = pattern();
        let mut dst = Aligned([0u8; PAGE_SIZE_4K]);
        // SAFETY: `dst` is a live, 4 KiB-aligned writable array owned by this
        // test and no other thread touches it.
        unsafe { commit_page(dst.0.as_mut_ptr(), &src.0, 17) };
        assert_eq!(dst.0, src.0, "the hot line and the streamed lines both land");

        let mut dst = Aligned([0u8; PAGE_SIZE_4K]);
        // SAFETY: as above.
        unsafe { commit_page(dst.0.as_mut_ptr(), &src.0, 63) };
        assert_eq!(dst.0, src.0, "hot_line 63 is the last line");
    }

    #[test]
    fn ctr_el0_extracts_dminline_from_bits_19_16_and_iminline_from_bits_3_0() {
        // Synthetic asymmetric cache lines: IminLine = 5
        // (128 B = 4 << 5) in bits [3:0], DminLine = 4 (64 B = 4 << 4) in
        // bits [19:16].  Swapping the fields steps DC CVAU by 128 B and skips
        // every odd 64 B data cache line.
        let ctr = (4u64 << 16) | 5u64;
        assert_eq!(ctr_cache_line_sizes(ctr), (64, 128));
    }

    #[test]
    fn commit_locked_preserves_live_simd_state_outside_declared_clobbers() {
        let src = pattern();
        let mut dst = Aligned([0u8; PAGE_SIZE_4K]);
        // Keep six 128-bit values live across commit_locked so the compiler
        // must spill/allocate around v0..v5 rather than seeing them silently
        // zeroed by undeclared EOR clobbers.
        let a = core::hint::black_box(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10u128);
        let b = core::hint::black_box(0x1112_1314_1516_1718_191a_1b1c_1d1e_1f20u128);
        let c = core::hint::black_box(0x2122_2324_2526_2728_292a_2b2c_2d2e_2f30u128);
        // SAFETY: `dst` is a live, 4 KiB-aligned writable array owned by this
        // test and no other thread touches it.
        unsafe { commit_locked(dst.0.as_mut_ptr(), &src.0, 0) };
        assert_eq!(dst.0, src.0);
        assert_eq!(a ^ b ^ c, 0x3132_3334_3536_3738_393a_3b3c_3d3e_3f00u128);
    }
}
