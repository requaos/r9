#![forbid(unsafe_code)]
#![allow(clippy::duplicated_attributes)]

//! Kernel pager bridge (`port/src/pager_bridge.rs`, DIST-16).
//!
//! The bridge joins three halves of the zero-copy `MeshLane::BulkPage`
//! demand pager:
//!
//! - **Ingress.** [`stage_verified_bulk`] runs after the transport's Stage 1
//!   header MAC and Stage 2 payload MAC both verified.  It decrypts only the
//!   parameter block (ChaCha20 counter 0) and stages each 4 KiB data page as
//!   a [`SealedPageTicket`] without decrypting it.
//! - **Fault.** [`SessionPageMaterializer`] decrypts one page at counter
//!   `1 + 64 * pkt_page_idx` under a key snapshot and hands the plaintext to
//!   the architecture's audited commit routine.
//! - **Retiring generation.** [`drain_mount_generation`] materializes every
//!   still-sealed frame under the retiring generation before the transport
//!   scrubs those keys (the `Session::rekey_step_with_drain` seam).
//!
//! Every byte is safe Rust.  The architecture's non-temporal stores and SIMD
//! scrub live behind [`ArchFaultCommit`] in `{x86_64,aarch64}/src/aead_fault.rs`.

use alloc::sync::Arc;
use alloc::vec::Vec;

use crypto::lane::{LaneKeys, MeshLane};
use ds::aead_pager::{
    PagerFaultError, SealedFrameMaterializer, SealedPageTicket, PAGE_SIZE,
};
pub use ds::aead_pager::{AeadBackingTable, FaultResolution};

use crate::chan::msg;
use crate::chan::transport::Session;
use crate::chan::wire::{self, FrameFlags, Verified};
use crate::mcslock::Lock;

/// The largest parameter block of a page-aligned data body (one ChaCha20
/// block, `msg::MAX_PARAMS_LEN`).
pub const MAX_PARAMS_LEN: usize = msg::MAX_PARAMS_LEN;

/// The mount id a kernel-internal sealed session uses when it has no
/// multi-mount registry entry (the loopback `aeadloop=1` mount and the
/// exporter's own session).
pub const DEFAULT_MOUNT_ID: u16 = 0;

/// The architecture half of a page materialization.
///
/// Implemented once per architecture in `{x86_64,aarch64}/src/aead_fault.rs`.
/// `read_cipher_frame` copies the sealed frame through the kernel alias;
/// `commit_dual_path_and_scrub` writes the faulting line cache-hot, streams
/// the remaining 4,032 bytes non-temporally and scrubs every SIMD register
/// before returning.
pub trait ArchFaultCommit: Send + Sync {
    /// Copy the 4 KiB ciphertext frame `cipher_pfn` into `out_4k`.
    fn read_cipher_frame(&self, cipher_pfn: u32, out_4k: &mut [u8; PAGE_SIZE]);

    /// Place one 4 KiB ciphertext page in `cipher_pfn` (the bridge's
    /// self-test and a copying ingress path; a DMA driver may write the
    /// frame directly instead).
    fn write_cipher_frame(&self, cipher_pfn: u32, page: &[u8; PAGE_SIZE]);

    /// Publish `plain_4k` into `dst_pfn`, cache-hot `hot_cache_line`.
    fn commit_dual_path_and_scrub(
        &self,
        dst_pfn: u32,
        plain_4k: &[u8; PAGE_SIZE],
        hot_cache_line: usize,
    );

    /// Reserve one 4 KiB frame to hold a sealed exec page (the default
    /// refuses: a copying ingress path supplies frames through its sink).
    fn alloc_cipher_frame(&self) -> Option<u32> {
        None
    }

    /// Return a frame reserved by [`Self::alloc_cipher_frame`] whose page was
    /// never faulted.
    fn free_cipher_frame(&self, _cipher_pfn: u32) {}
}

/// The ingress destination for verified ciphertext pages.
///
/// A driver whose NIC already DMA-placed the pages implements this as a
/// no-op; the loopback and host paths copy.  The trait keeps the bridge free
/// of raw pointers.
pub trait IngressFrameSink {
    /// Place one 4 KiB ciphertext page in `cipher_pfn`.
    fn write_cipher_frame(&self, cipher_pfn: u32, page: &[u8; PAGE_SIZE]);
}

/// What [`stage_verified_bulk`] staged.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct StagedBulk {
    /// The number of 4 KiB pages staged.
    pub pages: usize,
    /// The decrypted parameter block (`count_le` / `StreamParamBlock`).
    pub params: [u8; MAX_PARAMS_LEN],
    /// The valid prefix of [`Self::params`].
    pub param_len: usize,
}

impl StagedBulk {
    /// The `count_le` of an `Rread`, or the data length of an `Rstream`.
    pub fn data_len(&self) -> u32 {
        if self.param_len < 4 {
            return 0;
        }
        u32::from_le_bytes([self.params[0], self.params[1], self.params[2], self.params[3]])
    }
}

/// Stage a verified page-aligned `BulkPage` packet without decrypting its
/// 4 KiB pages (RFC 9200 §9.1 steps 2 and 3).
///
/// `ciphertext` is the packet's body as opened with `decrypt_inline = false`.
/// `frame_pfns[i]` receives data page `i`; `base_vpage_idx` is the segment's
/// virtual page for the packet's first page.
#[allow(clippy::too_many_arguments)]
pub fn stage_verified_bulk<const PAGES: usize, S: IngressFrameSink>(
    session: &Session,
    mount_id: u16,
    verified: &Verified<'_>,
    ciphertext: &[u8],
    frame_pfns: &[u32],
    base_vpage_idx: usize,
    sink: &S,
    backing: &AeadBackingTable<PAGES>,
) -> crate::Result<StagedBulk> {
    let header = verified.header();
    if !FrameFlags::is_page_aligned(header.flags) {
        return Err("pager_bridge: not a PAGE_ALIGNED frame");
    }
    let op = header.typ;
    let param_len = match op {
        wire::RREAD => 4,
        wire::RSTREAM => 16,
        _ => return Err("pager_bridge: BulkPage data opcode is not Rread/Rstream"),
    };
    if ciphertext.len() < param_len || !(ciphertext.len() - param_len).is_multiple_of(PAGE_SIZE) {
        return Err("pager_bridge: page-aligned body is not params plus whole pages");
    }
    let pages = (ciphertext.len() - param_len) / PAGE_SIZE;
    if frame_pfns.len() < pages {
        return Err("pager_bridge: fewer DMA frames than pages");
    }

    let seq = header.seq;
    let mut params = [0u8; MAX_PARAMS_LEN];
    params[..param_len].copy_from_slice(&ciphertext[..param_len]);
    session
        .decrypt_lane_prefix(MeshLane::BulkPage, seq, &mut params[..param_len])
        .map_err(|_| "pager_bridge: parameter block decrypt failed")?;

    let generation = session.generation();
    for (idx, &pfn) in frame_pfns.iter().take(pages).enumerate() {
        let start = param_len + idx * PAGE_SIZE;
        let page: &[u8; PAGE_SIZE] = ciphertext[start..start + PAGE_SIZE]
            .try_into()
            .expect("the page slice is PAGE_SIZE bytes");
        sink.write_cipher_frame(pfn, page);
        let ticket = SealedPageTicket {
            mount_id,
            lane_id: MeshLane::BulkPage as u8,
            flags: header.flags,
            key_gen: generation,
            packet_seq: seq,
            pkt_page_idx: idx as u32,
            cipher_pfn: pfn,
        };
        if !backing.stage_verified_ciphertext(base_vpage_idx + idx, ticket) {
            return Err("pager_bridge: backing slot is contended or out of range");
        }
    }
    Ok(StagedBulk { pages, params, param_len })
}

/// A materializer over a fixed RX key snapshot.
pub struct SessionPageMaterializer<'a, A: ArchFaultCommit> {
    /// The mount the frames belong to.
    pub mount_id: u16,
    /// The generation `keys` belongs to.
    pub key_gen: u32,
    /// The receive-direction lane keys.
    pub keys: &'a [LaneKeys; MeshLane::COUNT],
    /// The architecture commit routine.
    pub arch: &'a A,
}

impl<A: ArchFaultCommit> SealedFrameMaterializer for SessionPageMaterializer<'_, A> {
    fn materialize_page(
        &self,
        ticket: &SealedPageTicket,
        dst_pfn: u32,
        hot_cache_line: usize,
    ) -> Result<(), PagerFaultError> {
        if ticket.mount_id != self.mount_id || ticket.key_gen != self.key_gen {
            return Err(PagerFaultError::SessionClosedOrGenerationScrubbed);
        }
        let lane = MeshLane::from_u8(ticket.lane_id)
            .ok_or(PagerFaultError::SessionClosedOrGenerationScrubbed)?;
        if lane != MeshLane::BulkPage {
            return Err(PagerFaultError::SessionClosedOrGenerationScrubbed);
        }
        let mut page = [0u8; PAGE_SIZE];
        self.arch.read_cipher_frame(ticket.cipher_pfn, &mut page);
        self.keys[lane as usize]
            .keystream(ticket.packet_seq, ticket.chacha_block_counter(), &mut page)
            .map_err(|_| PagerFaultError::FrameAllocFailed)?;
        self.arch.commit_dual_path_and_scrub(dst_pfn, &page, hot_cache_line.min(63));
        page.fill(0);
        Ok(())
    }
}

/// One installed `BulkPage` segment: the VA range and its page pager.
pub struct BulkPageSegment {
    /// The owning process id.
    pub pid: u64,
    /// The segment's first user virtual address.
    pub va_start: usize,
    /// One past the segment's last user virtual address.
    pub va_end: usize,
    /// The pager that resolves faults inside the range.
    pub pager: Arc<dyn BulkPagePager>,
    /// The mount the frames belong to (`drain_mount_generation` key).
    pub mount_id: u16,
}

/// The fault and rekey half of an installed `BulkPage` pager.
pub trait BulkPagePager: Send + Sync {
    /// Resolve a fault at `fault_va` into a freshly allocated `dst_pfn`.
    fn resolve(&self, fault_va: usize, dst_pfn: u32) -> Result<FaultResolution, PagerFaultError>;

    /// Materialize every still-sealed page of `generation` under `keys`.
    fn drain_generation(
        &self,
        generation: u32,
        keys: &[LaneKeys; MeshLane::COUNT],
    ) -> Result<usize, PagerFaultError>;

    /// Install the next generation's RX keys after a cutover.
    fn install_keys(&self, generation: u32, keys: [LaneKeys; MeshLane::COUNT]);

    /// Stage one verified page-aligned `BulkPage` packet into this pager
    /// without decrypting its pages (the exec ingress path).  The default
    /// refuses; a segment pager over real frames implements it.
    fn stage_bulk(
        &self,
        _session: &Session,
        _verified: &Verified<'_>,
        _ciphertext: &[u8],
        _first_vpage: usize,
    ) -> crate::Result<StagedBulk> {
        Err("pager_bridge: this pager does not stage wire pages")
    }

    /// Note that `fault_va`'s materialized frame is now owned by a user
    /// mapping, so process teardown must not free it twice.
    fn note_mapped(&self, _fault_va: usize) {}
}

/// A `BulkPageSegment` pager over an [`AeadBackingTable`](AeadBackingTable).
pub struct SealedSegmentPager<const PAGES: usize, A: ArchFaultCommit> {
    mount_id: u16,
    va_start: usize,
    base_vpage_idx: usize,
    backing: Arc<AeadBackingTable<PAGES>>,
    keys: Lock<Option<([LaneKeys; MeshLane::COUNT], u32)>>,
    arch: Arc<A>,
    /// Materialize a fault over the frame that holds the ciphertext (the
    /// exec path owns one frame per staged page).
    in_place: bool,
    /// Pages whose materialized frame a user mapping now owns.
    mapped: Vec<core::sync::atomic::AtomicBool>,
}

impl<const PAGES: usize, A: ArchFaultCommit> SealedSegmentPager<PAGES, A> {
    /// Build a pager for `[va_start, va_start + PAGES * 4 KiB)`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        mount_id: u16,
        va_start: usize,
        base_vpage_idx: usize,
        backing: Arc<AeadBackingTable<PAGES>>,
        generation: u32,
        keys: [LaneKeys; MeshLane::COUNT],
        arch: Arc<A>,
        in_place: bool,
    ) -> Self {
        Self {
            mount_id,
            va_start,
            base_vpage_idx,
            backing,
            keys: Lock::new("pager_bridge.keys", Some((keys, generation))),
            arch,
            in_place,
            mapped: (0..PAGES).map(|_| core::sync::atomic::AtomicBool::new(false)).collect(),
        }
    }

    /// The backing table (the ingress path stages into it).
    pub fn backing(&self) -> &Arc<AeadBackingTable<PAGES>> {
        &self.backing
    }

    fn keys_for(&self, generation: u32) -> Option<[LaneKeys; MeshLane::COUNT]> {
        let node = crate::mcslock::LockNode::new();
        self.keys
            .lock(&node)
            .as_ref()
            .filter(|(_, kgen)| *kgen == generation)
            .map(|(keys, _)| keys.clone())
    }
}

impl<const PAGES: usize, A: ArchFaultCommit + IngressFrameSink> BulkPagePager
    for SealedSegmentPager<PAGES, A>
{
    fn resolve(&self, fault_va: usize, dst_pfn: u32) -> Result<FaultResolution, PagerFaultError> {
        if fault_va < self.va_start || fault_va >= self.va_start + PAGES * PAGE_SIZE {
            return Err(PagerFaultError::UnmappedSlot);
        }
        let generation = {
            let node = crate::mcslock::LockNode::new();
            match self.keys.lock(&node).as_ref() {
                Some((_, kgen)) => *kgen,
                None => return Err(PagerFaultError::SessionClosedOrGenerationScrubbed),
            }
        };
        let keys = self
            .keys_for(generation)
            .ok_or(PagerFaultError::SessionClosedOrGenerationScrubbed)?;
        let materializer = SessionPageMaterializer {
            mount_id: self.mount_id,
            key_gen: generation,
            keys: &keys,
            arch: &*self.arch,
        };
        let vpage = self.base_vpage_idx + (fault_va - self.va_start) / PAGE_SIZE;
        if self.in_place {
            self.backing.resolve_page_fault_in_place(vpage, fault_va, &materializer)
        } else {
            self.backing.resolve_page_fault(vpage, fault_va, dst_pfn, &materializer)
        }
    }

    fn drain_generation(
        &self,
        generation: u32,
        keys: &[LaneKeys; MeshLane::COUNT],
    ) -> Result<usize, PagerFaultError> {
        let materializer = SessionPageMaterializer {
            mount_id: self.mount_id,
            key_gen: generation,
            keys,
            arch: &*self.arch,
        };
        self.backing.materialize_retiring_generation(self.mount_id, generation, &materializer)
    }

    fn install_keys(&self, generation: u32, keys: [LaneKeys; MeshLane::COUNT]) {
        let node = crate::mcslock::LockNode::new();
        *self.keys.lock(&node) = Some((keys, generation));
    }

    fn stage_bulk(
        &self,
        session: &Session,
        verified: &Verified<'_>,
        ciphertext: &[u8],
        first_vpage: usize,
    ) -> crate::Result<StagedBulk> {
        if verified.header().typ != wire::RREAD
            || ciphertext.len() < 4
            || !(ciphertext.len() - 4).is_multiple_of(PAGE_SIZE)
        {
            return Err("pager_bridge: staging wants a page-aligned Rread");
        }
        let pages = (ciphertext.len() - 4) / PAGE_SIZE;
        if pages == 0 {
            return Err("pager_bridge: staging wants at least one page");
        }
        let mut pfns = Vec::with_capacity(pages);
        for _ in 0..pages {
            let Some(pfn) = self.arch.alloc_cipher_frame() else {
                for pfn in &pfns {
                    self.arch.free_cipher_frame(*pfn);
                }
                return Err("pager_bridge: no frame for a sealed exec page");
            };
            pfns.push(pfn);
        }
        match stage_verified_bulk::<PAGES, A>(
            session,
            self.mount_id,
            verified,
            ciphertext,
            &pfns,
            first_vpage,
            &*self.arch,
            &self.backing,
        ) {
            Ok(staged) => Ok(staged),
            Err(e) => {
                let staged: Vec<u32> = (0..pages)
                    .filter_map(|i| {
                        self.backing.sealed_ticket(first_vpage + i).map(|t| t.cipher_pfn)
                    })
                    .collect();
                for pfn in pfns {
                    if !staged.contains(&pfn) {
                        self.arch.free_cipher_frame(pfn);
                    }
                }
                Err(e)
            }
        }
    }

    fn note_mapped(&self, fault_va: usize) {
        if fault_va < self.va_start {
            return;
        }
        let vpage = (fault_va - self.va_start) / PAGE_SIZE;
        if let Some(slot) = self.mapped.get(vpage) {
            slot.store(true, core::sync::atomic::Ordering::Release);
        }
    }
}

impl<const PAGES: usize, A: ArchFaultCommit> Drop for SealedSegmentPager<PAGES, A> {
    fn drop(&mut self) {
        for (i, slot) in self.mapped.iter().enumerate() {
            if slot.load(core::sync::atomic::Ordering::Acquire) {
                continue;
            }
            if let Some(pfn) = self.backing.slot_pfn(i) {
                self.arch.free_cipher_frame(pfn);
            }
        }
    }
}

/// One installed exec page: its user VA and the pager that owns its frame.
#[derive(Clone)]
pub struct SealedImagePage {
    /// The page's user virtual address (4 KiB aligned).
    pub va: usize,
    /// The pager that stages and resolves it.
    pub pager: Arc<dyn BulkPagePager>,
    /// The mount the frame's keys belong to.
    pub mount_id: u16,
}

/// The installed BulkPage segments, keyed by `(pid, va_start)`.
static SEGMENTS: Lock<Vec<BulkPageSegment>> = Lock::new("pager_bridge.segments", Vec::new());

/// The pids whose first BulkPage fault already printed its marker.
static FAULTED: Lock<Vec<u64>> = Lock::new("pager_bridge.faulted", Vec::new());

/// Record the first lazy fault of `pid`; true exactly once per process.
pub fn first_bulkpage_fault(pid: u64) -> bool {
    let node = crate::mcslock::LockNode::new();
    let mut faulted = FAULTED.lock(&node);
    if faulted.contains(&pid) {
        return false;
    }
    faulted.push(pid);
    true
}

/// Forget a process's first-fault record (re-exec / pid reuse).
pub fn forget_bulkpage_faults(pid: u64) {
    let node = crate::mcslock::LockNode::new();
    FAULTED.lock(&node).retain(|p| *p != pid);
}

/// Install a `BulkPage`-backed segment.  Replaces an existing range with the
/// same `(pid, va_start)`.
pub fn register_segment(segment: BulkPageSegment) -> bool {
    if segment.va_start >= segment.va_end {
        return false;
    }
    let node = crate::mcslock::LockNode::new();
    let mut segments = SEGMENTS.lock(&node);
    segments.retain(|s| !(s.pid == segment.pid && s.va_start == segment.va_start));
    segments.push(segment);
    true
}

/// Drop every segment of `pid` (process exit / exec image replacement).
pub fn unregister_process(pid: u64) -> usize {
    let node = crate::mcslock::LockNode::new();
    let mut segments = SEGMENTS.lock(&node);
    let before = segments.len();
    segments.retain(|s| s.pid != pid);
    let removed = before - segments.len();
    drop(segments);
    forget_bulkpage_faults(pid);
    removed
}

/// The pager covering `(pid, va)`, if the page is BulkPage-backed.
pub fn pager_for(pid: u64, va: usize) -> Option<(Arc<dyn BulkPagePager>, u16)> {
    let node = crate::mcslock::LockNode::new();
    let segments = SEGMENTS.lock(&node);
    segments
        .iter()
        .find(|s| s.pid == pid && va >= s.va_start && va < s.va_end)
        .map(|s| (Arc::clone(&s.pager), s.mount_id))
}

/// Materialize every still-sealed frame of `(mount_id, generation)` across
/// the segments bound to that mount.
///
/// Called from `devmnt::on_peer_rekey_marker` with the retiring generation's
/// lane keys, before the session scrubs them.
pub fn drain_mount_generation(
    mount_id: u16,
    generation: u32,
    keys: &[LaneKeys; MeshLane::COUNT],
) -> Result<usize, PagerFaultError> {
    let pagers: Vec<Arc<dyn BulkPagePager>> = {
        let node = crate::mcslock::LockNode::new();
        let segments = SEGMENTS.lock(&node);
        segments
            .iter()
            .filter(|s| s.mount_id == mount_id)
            .map(|s| Arc::clone(&s.pager))
            .collect()
    };
    let mut drained = 0usize;
    for pager in pagers {
        drained += pager.drain_generation(generation, keys)?;
    }
    Ok(drained)
}

/// Install the next generation's RX keys on every segment of `mount_id`.
pub fn install_mount_generation(mount_id: u16, generation: u32, keys: [LaneKeys; MeshLane::COUNT]) {
    let pagers: Vec<Arc<dyn BulkPagePager>> = {
        let node = crate::mcslock::LockNode::new();
        let segments = SEGMENTS.lock(&node);
        segments
            .iter()
            .filter(|s| s.mount_id == mount_id)
            .map(|s| Arc::clone(&s.pager))
            .collect()
    };
    for pager in pagers {
        pager.install_keys(generation, keys.clone());
    }
}

/// The in-guest pager proof (`bulkpagetest`): stage two sealed pages, resolve
/// one fault, then drain the other under its retiring generation.
///
/// Returns `(fault_materializations, drained_pages)`.  Both architectures'
/// boot path calls this with two freshly allocated frames, so the audited
/// `commit_page`/`sync_icache_user` routines and the CAS state machine run on
/// real kernel frames on every exec-profile boot.
pub fn selftest<A: ArchFaultCommit>(
    arch: &A,
    cipher_pfns: [u32; 2],
    plain_pfn: u32,
) -> Result<(usize, usize), &'static str> {
    use crypto::key::Key;
    use crypto::lane::derive_lanes;

    let keys = derive_lanes(&Key::from_bytes([0x42; 32]), &[0u8; 32], 0);
    let rx = &keys.s2c;
    let mut plain = [[0u8; PAGE_SIZE]; 2];
    for (p, page) in plain.iter_mut().enumerate() {
        for (i, byte) in page.iter_mut().enumerate() {
            *byte = (p as u8).wrapping_mul(37).wrapping_add((i % 253) as u8);
        }
        rx[MeshLane::BulkPage as usize]
            .keystream(0x77, 1 + 64 * p as u32, page)
            .map_err(|_| "pager_bridge: selftest keystream failed")?;
        arch.write_cipher_frame(cipher_pfns[p], page);
        // `page` now holds the ciphertext; remember the plaintext separately.
        for (i, byte) in page.iter_mut().enumerate() {
            *byte = (p as u8).wrapping_mul(37).wrapping_add((i % 253) as u8);
        }
    }

    let backing = AeadBackingTable::<8>::new();
    for i in 0..2u32 {
        if !backing.stage_verified_ciphertext(
            i as usize,
            SealedPageTicket {
                mount_id: 1,
                lane_id: MeshLane::BulkPage as u8,
                flags: wire::FrameFlags::PAGE_ALIGNED | wire::FrameFlags::HAS_PAYLOAD,
                key_gen: 0,
                packet_seq: 0x77,
                pkt_page_idx: i,
                cipher_pfn: cipher_pfns[i as usize],
            },
        ) {
            return Err("pager_bridge: selftest staging failed");
        }
    }
    let materializer = SessionPageMaterializer { mount_id: 1, key_gen: 0, keys: rx, arch };
    let first = backing
        .resolve_page_fault(0, 0x1003, plain_pfn, &materializer)
        .map_err(|_| "pager_bridge: selftest fault failed")?;
    let materialized = match first {
        FaultResolution::Materialized { plain_pfn: p } if p == plain_pfn => 1,
        _ => return Err("pager_bridge: selftest fault did not materialize"),
    };
    let mut got = [0u8; PAGE_SIZE];
    arch.read_cipher_frame(plain_pfn, &mut got);
    if got != plain[0] {
        return Err("pager_bridge: selftest page 0 differs from its plaintext");
    }
    let again = backing
        .resolve_page_fault(0, 0x1003, plain_pfn, &materializer)
        .map_err(|_| "pager_bridge: selftest resident fault failed")?;
    if !matches!(again, FaultResolution::AlreadyResident { plain_pfn: p } if p == plain_pfn) {
        return Err("pager_bridge: selftest did not observe a resident page");
    }
    let drained = backing
        .materialize_retiring_generation(1, 0, &materializer)
        .map_err(|_| "pager_bridge: selftest retiring drain failed")?;
    if drained != 1 {
        return Err("pager_bridge: selftest drained the wrong page count");
    }
    arch.read_cipher_frame(cipher_pfns[1], &mut got);
    if got != plain[1] {
        return Err("pager_bridge: selftest drained page differs from its plaintext");
    }
    Ok((materialized, drained))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mirror {
        frames: Lock<Vec<[u8; PAGE_SIZE]>>,
    }

    impl ArchFaultCommit for Mirror {
        fn read_cipher_frame(&self, cipher_pfn: u32, out_4k: &mut [u8; PAGE_SIZE]) {
            let node = crate::mcslock::LockNode::new();
            *out_4k = self.frames.lock(&node)[cipher_pfn as usize];
        }

        fn write_cipher_frame(&self, cipher_pfn: u32, page: &[u8; PAGE_SIZE]) {
            let node = crate::mcslock::LockNode::new();
            self.frames.lock(&node)[cipher_pfn as usize] = *page;
        }

        fn commit_dual_path_and_scrub(
            &self,
            dst_pfn: u32,
            plain_4k: &[u8; PAGE_SIZE],
            _hot_cache_line: usize,
        ) {
            let node = crate::mcslock::LockNode::new();
            self.frames.lock(&node)[dst_pfn as usize] = *plain_4k;
        }
    }

    #[test]
    fn registry_routes_a_range_and_drops_it_on_exit() {
        struct Noop;
        impl BulkPagePager for Noop {
            fn resolve(&self, _va: usize, _dst: u32) -> Result<FaultResolution, PagerFaultError> {
                Ok(FaultResolution::AlreadyResident { plain_pfn: 1 })
            }
            fn drain_generation(
                &self,
                _g: u32,
                _k: &[LaneKeys; MeshLane::COUNT],
            ) -> Result<usize, PagerFaultError> {
                Ok(0)
            }
            fn install_keys(&self, _g: u32, _k: [LaneKeys; MeshLane::COUNT]) {}
        }
        let pid = 4242;
        assert!(register_segment(BulkPageSegment {
            pid,
            va_start: 0x10_0000,
            va_end: 0x11_0000,
            pager: Arc::new(Noop),
            mount_id: 3,
        }));
        assert!(pager_for(pid, 0x10_1000).is_some());
        assert!(pager_for(pid, 0x9000).is_none());
        assert_eq!(unregister_process(pid), 1);
        assert!(pager_for(pid, 0x10_1000).is_none());
    }

    #[test]
    fn the_selftest_proves_the_cas_and_the_drain() {
        let frames = Mirror { frames: Lock::new("mirror-selftest", Vec::new()) };
        {
            let node = crate::mcslock::LockNode::new();
            frames.frames.lock(&node).extend([[0u8; PAGE_SIZE]; 4]);
        }
        let (faults, drained) = selftest(&frames, [0, 1], 3).expect("the pager self-test passes");
        assert_eq!((faults, drained), (1, 1));
    }

    #[test]
    fn materializer_decrypts_at_the_page_counter() {
        let frames = Mirror { frames: Lock::new("mirror", Vec::new()) };
        let node = crate::mcslock::LockNode::new();
        frames.frames.lock(&node).extend([[0x5a; PAGE_SIZE]; 4]);

        let secret = crypto::key::Key::from_bytes([0x11; 32]);
        let keys = crypto::lane::derive_lanes(&secret, &[0u8; 32], 0);
        let materializer = SessionPageMaterializer {
            mount_id: 1,
            key_gen: 0,
            keys: &keys.s2c,
            arch: &frames,
        };
        let ticket = SealedPageTicket {
            mount_id: 1,
            lane_id: MeshLane::BulkPage as u8,
            flags: 0,
            key_gen: 0,
            packet_seq: 9,
            pkt_page_idx: 2,
            cipher_pfn: 0,
        };
        materializer.materialize_page(&ticket, 3, 5).expect("materializes");
        let want = {
            let mut page = [0x5a; PAGE_SIZE];
            keys.s2c[MeshLane::BulkPage as usize]
                .keystream(9, 1 + 64 * 2, &mut page)
                .expect("keystream");
            page
        };
        assert_eq!(frames.frames.lock(&node)[3], want);
    }
}
