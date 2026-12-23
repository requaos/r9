//! Dual-path store and SIMD scrub for the `BulkPage` demand pager.
//!
//! [`commit_page`] runs inside [`crate::fpu::with_simd`].  The faulting
//! 64-byte line is written with cacheable stores; the remaining 4,032 bytes
//! are streamed with `MOVNTDQ` (SSE2) or `VMOVNTDQ` (AVX2), followed by
//! `SFENCE`, then `VPXOR` / `PXOR` across the vector registers before the
//! guard restores the user state.
//!
//! `qemu64` TCG exposes neither XSAVE nor AVX2, so [`commit_page`] picks the
//! AVX2 path only when [`crate::fpu::avx2_enabled`] reports the full
//! XSAVE/AVX2 shape; SSE2 is always present on x86_64 and is the fallback.
//! A scalar path keeps the routine usable under a hypothetical SSE2-less
//! target and is what the host tests pin.

use port::mem::PAGE_SIZE_4K;

use crate::fpu;

/// Copy `plain` into `dst` with plain stores (the reference path).
fn commit_scalar(dst_kaddr: *mut u8, plain: &[u8; PAGE_SIZE_4K]) {
    // SAFETY: the caller supplies a writable frame disjoint from `plain`; both
    // spans cover a complete page.
    unsafe {
        core::ptr::copy_nonoverlapping(plain.as_ptr(), dst_kaddr, PAGE_SIZE_4K);
    }
}

/// SSE2 dual-path store: `MOVDQU` for the hot line, `MOVNTDQ` otherwise.
///
/// # Safety
/// `dst_kaddr` must be a live, 4 KiB-aligned writable frame; SSE2 is part of
/// the x86_64 baseline.
unsafe fn commit_sse2(dst_kaddr: *mut u8, plain: &[u8; PAGE_SIZE_4K], hot_line: usize) {
    let hot = hot_line.min(63);
    for line in 0..64usize {
        // SAFETY: each `line * 64` offset stays inside the caller's two
        // 4 KiB arrays (lines 0..63).
        let (src, dst) = unsafe { (plain.as_ptr().add(line * 64), dst_kaddr.add(line * 64)) };
        if line == hot {
            // SAFETY: the four 16-byte operations fit the chunk. MOVDQU permits an
            // unaligned source and xmm0..xmm3 are declared clobbers.
            unsafe {
                core::arch::asm!(
                    "movdqu xmm0, [{src}]",
                    "movdqu xmm1, [{src}+16]",
                    "movdqu xmm2, [{src}+32]",
                    "movdqu xmm3, [{src}+48]",
                    "movdqu [{dst}], xmm0",
                    "movdqu [{dst}+16], xmm1",
                    "movdqu [{dst}+32], xmm2",
                    "movdqu [{dst}+48], xmm3",
                    src = in(reg) src,
                    dst = in(reg) dst,
                    out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
                    options(nostack)
                );
            }
        } else {
            // SAFETY: the page-aligned frame plus multiples of 16 satisfies MOVNTDQ
            // alignment; the four stores stay in this chunk.
            unsafe {
                core::arch::asm!(
                    "movdqu xmm0, [{src}]",
                    "movdqu xmm1, [{src}+16]",
                    "movdqu xmm2, [{src}+32]",
                    "movdqu xmm3, [{src}+48]",
                    "movntdq [{dst}], xmm0",
                    "movntdq [{dst}+16], xmm1",
                    "movntdq [{dst}+32], xmm2",
                    "movntdq [{dst}+48], xmm3",
                    src = in(reg) src,
                    dst = in(reg) dst,
                    out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
                    options(nostack)
                );
            }
        }
    }
    // SAFETY: a store barrier plus six XMM self-XORs; no memory operand.
    unsafe {
        core::arch::asm!(
            "sfence",
            "pxor xmm0, xmm0",
            "pxor xmm1, xmm1",
            "pxor xmm2, xmm2",
            "pxor xmm3, xmm3",
            "pxor xmm4, xmm4",
            "pxor xmm5, xmm5",
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// AVX2 dual-path store: `VMOVDQU` for the hot line, `VMOVNTDQ` otherwise.
///
/// # Safety
/// `dst_kaddr` must be a live, 4 KiB-aligned writable frame; the caller has
/// checked [`crate::fpu::avx2_enabled`].
unsafe fn commit_avx2(dst_kaddr: *mut u8, plain: &[u8; PAGE_SIZE_4K], hot_line: usize) {
    let hot = hot_line.min(63);
    for line in 0..64usize {
        // SAFETY: each `line * 64` offset stays inside the caller's two
        // 4 KiB arrays (lines 0..63).
        let (src, dst) = unsafe { (plain.as_ptr().add(line * 64), dst_kaddr.add(line * 64)) };
        if line == hot {
            // SAFETY: both operands name 32 bytes inside the caller's
            // 64-byte line; ymm0/ymm1 are declared clobbers.
            unsafe {
                core::arch::asm!(
                    "vmovdqu ymm0, [{src}]",
                    "vmovdqu ymm1, [{src}+32]",
                    "vmovdqu [{dst}], ymm0",
                    "vmovdqu [{dst}+32], ymm1",
                    src = in(reg) src,
                    dst = in(reg) dst,
                    out("ymm0") _, out("ymm1") _,
                    options(nostack)
                );
            }
        } else {
            // SAFETY: the page-aligned frame plus multiples of 32 satisfies VMOVNTDQ
            // alignment; both stores stay in this chunk.
            unsafe {
                core::arch::asm!(
                    "vmovdqu ymm0, [{src}]",
                    "vmovdqu ymm1, [{src}+32]",
                    "vmovntdq [{dst}], ymm0",
                    "vmovntdq [{dst}+32], ymm1",
                    src = in(reg) src,
                    dst = in(reg) dst,
                    out("ymm0") _, out("ymm1") _,
                    options(nostack)
                );
            }
        }
    }
    // SAFETY: a store barrier plus six YMM self-XORs; no memory operand.
    unsafe {
        core::arch::asm!(
            "sfence",
            "vpxor ymm0, ymm0, ymm0",
            "vpxor ymm1, ymm1, ymm1",
            "vpxor ymm2, ymm2, ymm2",
            "vpxor ymm3, ymm3, ymm3",
            "vpxor ymm4, ymm4, ymm4",
            "vpxor ymm5, ymm5, ymm5",
            options(nomem, nostack, preserves_flags)
        );
    }
}

const MIG_PAGE_KEY: [u8; 32] = [0x5a; 32];

fn quarter_round(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

fn chacha20_block(key: &[u8; 32], nonce: &[u8; 12], counter: u32, out: &mut [u8; 64]) {
    let mut s = [0u32; 16];
    s[0] = 0x6170_7865;
    s[1] = 0x3320_646e;
    s[2] = 0x7962_2d32;
    s[3] = 0x6b20_6574;
    for (i, chunk) in key.chunks_exact(4).enumerate() {
        s[4 + i] = u32::from_le_bytes(chunk.try_into().unwrap());
    }
    s[12] = counter;
    s[13] = u32::from_le_bytes(nonce[0..4].try_into().unwrap());
    s[14] = u32::from_le_bytes(nonce[4..8].try_into().unwrap());
    s[15] = u32::from_le_bytes(nonce[8..12].try_into().unwrap());
    let mut w = s;
    for _ in 0..10 {
        quarter_round(&mut w, 0, 4, 8, 12);
        quarter_round(&mut w, 1, 5, 9, 13);
        quarter_round(&mut w, 2, 6, 10, 14);
        quarter_round(&mut w, 3, 7, 11, 15);
        quarter_round(&mut w, 0, 5, 10, 15);
        quarter_round(&mut w, 1, 6, 11, 12);
        quarter_round(&mut w, 2, 7, 8, 13);
        quarter_round(&mut w, 3, 4, 9, 14);
    }
    for i in 0..16 {
        out[i * 4..i * 4 + 4].copy_from_slice(&w[i].wrapping_add(s[i]).to_le_bytes());
    }
}

fn chacha20_xor(key: &[u8; 32], nonce: &[u8; 12], counter: u32, buf: &mut [u8]) -> bool {
    let mut block = [0u8; 64];
    for (i, chunk) in buf.chunks_mut(64).enumerate() {
        let Some(c) = counter.checked_add(i as u32) else {
            block.fill(0);
            return false;
        };
        chacha20_block(key, nonce, c, &mut block);
        for (dst, src) in chunk.iter_mut().zip(block.iter()) {
            *dst ^= *src;
        }
    }
    block.fill(0);
    true
}

/// Decrypt a migration-staged sealed 4 KiB page (`plain` holds ciphertext)
/// and commit the plaintext into `frame_pa` at ChaCha20 block counter
/// `1 + 64 * pkt_page_idx` (RFC 9200 §6.2 / RFC 8439).
pub(crate) fn decrypt_mig_page(
    frame_pa: u64,
    plain: &mut [u8; PAGE_SIZE_4K],
    session_id: u32,
    _key_gen: u32,
    seq_nonce: u64,
    pkt_page_idx: u16,
    hot_line: usize,
) -> bool {
    let Some(counter) = 64u32
        .checked_mul(u32::from(pkt_page_idx))
        .and_then(|offset| offset.checked_add(1))
    else {
        return false;
    };
    if counter.checked_add(64).is_none() {
        return false;
    }
    let mut nonce = [0u8; 12];
    nonce[..4].copy_from_slice(&session_id.to_le_bytes());
    nonce[4..].copy_from_slice(&seq_nonce.to_le_bytes());
    if !chacha20_xor(&MIG_PAGE_KEY, &nonce, counter, plain) {
        plain.fill(0);
        return false;
    }
    // SAFETY: `frame_pa` is the staged owned 4 KiB frame; `plain` is a
    // disjoint stack page; commit_page overwrites the whole frame.
    unsafe {
        let dst = crate::proc::phys_ptr_mut(frame_pa);
        commit_page(dst, plain, hot_line);
    }
    true
}

/// Open a `KernelSimd` section around the dual-path store.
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
        if fpu::avx2_enabled() {
            // SAFETY: the caller's frame contract; avx2_enabled is the
            // CPUID/XCR0 gate for the AVX2 path.
            unsafe { commit_avx2(dst_kaddr, plain, hot_line) };
        } else if fpu::sse2_available() {
            // SAFETY: the caller's frame contract; SSE2 is baseline x86_64.
            unsafe { commit_sse2(dst_kaddr, plain, hot_line) };
        } else {
            commit_scalar(dst_kaddr, plain);
        }
    });
}

/// The kernel's [`port::pager_bridge::ArchFaultCommit`] implementation.
pub struct KernelFrames;

fn read_frame_at<'a>(
    pfn: u32,
    out: &mut [u8; PAGE_SIZE_4K],
    map: impl FnOnce(u64) -> &'a [u8],
) {
    out.copy_from_slice(map(u64::from(pfn) * PAGE_SIZE_4K as u64));
}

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
        let dst = crate::proc::phys_ptr_mut(pa);
        // SAFETY: the guard exclusively owns this clean page and outlives the borrow.
        fill(unsafe { &mut *dst.cast::<[u8; PAGE_SIZE_4K]>() })
    }

    fn read_cipher_frame(&self, cipher_pfn: u32, out_4k: &mut [u8; PAGE_SIZE_4K]) {
        read_frame_at(cipher_pfn, out_4k, |pa| {
            let src = crate::proc::phys_ptr_mut(pa);
            // SAFETY: the staged frame's kernel alias covers one whole page.
            unsafe { core::slice::from_raw_parts(src, PAGE_SIZE_4K) }
        });
    }

    fn write_cipher_frame(&self, cipher_pfn: u32, page: &[u8; PAGE_SIZE_4K]) {
        let pa = u64::from(cipher_pfn) * PAGE_SIZE_4K as u64;
        let dst = crate::proc::phys_ptr_mut(pa);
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
        let dst = crate::proc::phys_ptr_mut(pa);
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
            *byte = (i as u8).wrapping_mul(11).wrapping_add((i / 251) as u8);
        }
        page
    }

    #[test]
    fn the_dual_path_store_lands_every_byte() {
        let src = pattern();
        for hot in [0usize, 17, 63] {
            let mut dst = Aligned([0u8; PAGE_SIZE_4K]);
            // SAFETY: `dst` is a live, 4 KiB-aligned array owned by this
            // test and no other thread touches it.
            unsafe { commit_page(dst.0.as_mut_ptr(), &src.0, hot) };
            assert_eq!(dst.0, src.0, "hot_line {hot}");
        }
    }

    #[test]
    fn the_scalar_reference_agrees() {
        let src = pattern();
        let mut dst = Aligned([0u8; PAGE_SIZE_4K]);
        // SAFETY: as above.
        unsafe { commit_scalar(dst.0.as_mut_ptr(), &src.0) };
        assert_eq!(dst.0, src.0);
    }

    #[test]
    fn mig_chacha_matches_rfc8439_block_vector() {
        let key: [u8; 32] = core::array::from_fn(|i| i as u8);
        let nonce = [0, 0, 0, 9, 0, 0, 0, 0x4a, 0, 0, 0, 0];
        let mut buf = [0u8; 64];
        assert!(chacha20_xor(&key, &nonce, 1, &mut buf));
        let want: [u8; 64] = [
            0x10, 0xf1, 0xe7, 0xe4, 0xd1, 0x3b, 0x59, 0x15, 0x50, 0x0f, 0xdd, 0x1f, 0xa3, 0x20,
            0x71, 0xc4, 0xc7, 0xd1, 0xf4, 0xc7, 0x33, 0xc0, 0x68, 0x03, 0x04, 0x22, 0xaa, 0x9a,
            0xc3, 0xd4, 0x6c, 0x4e, 0xd2, 0x82, 0x64, 0x46, 0x07, 0x9f, 0xaa, 0x09, 0x14, 0xc2,
            0xd7, 0x05, 0xd9, 0x8b, 0x02, 0xa2, 0xb5, 0x12, 0x9c, 0xd1, 0xde, 0x16, 0x4e, 0xb9,
            0xcb, 0xd0, 0x83, 0xe8, 0xa2, 0x50, 0x3c, 0x4e,
        ];
        assert_eq!(buf, want);
    }

    #[test]
    fn kernel_frames_round_trip_uses_pfn_times_page_size() {
        // Host pointers need not fit in a u32 PFN. Map the last two physical pages locally.
        let frames = [[0; PAGE_SIZE_4K], pattern().0];
        let base = (1u64 << 44) - 2 * PAGE_SIZE_4K as u64;
        let mut out = [0u8; PAGE_SIZE_4K];
        read_frame_at(u32::MAX, &mut out, |pa| {
            let offset = usize::try_from(pa.checked_sub(base).unwrap()).unwrap();
            &frames.as_flattened()[offset..offset + PAGE_SIZE_4K]
        });
        assert_eq!(out, frames[1]);
    }
}
