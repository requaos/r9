#![forbid(unsafe_code)]
#![allow(clippy::duplicated_attributes)]

//! Kernel pager bridge (`port/src/pager_bridge.rs`, DIST-16).
//!
//! `MeshLane::BulkPage` demand paging has three paths:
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
use crate::chan::transport::{Session, VerifiedPage};
use crate::chan::wire::{self, FrameFlags, Verified};
use crate::mcslock::Lock;
pub use crate::numa::DomainHint;

/// The largest parameter block of a page-aligned data body (one ChaCha20
/// block, `msg::MAX_PARAMS_LEN`).
pub const MAX_PARAMS_LEN: usize = msg::MAX_PARAMS_LEN;

/// The mount id a kernel-internal sealed session uses when it has no
/// multi-mount registry entry (the loopback `aeadloop=1` mount and the
/// exporter's own session).
pub const DEFAULT_MOUNT_ID: u16 = 0;

#[cfg(test)]
pub(crate) mod ingress_meter {
    use core::cell::Cell;

    std::thread_local! {
        pub static SCRATCH: Cell<(usize, usize, usize)> = const { Cell::new((0, 0, 0)) };
    }

    pub fn record(allocated: usize, copied: usize) {
        let (n, bytes, copies) = SCRATCH.get();
        SCRATCH.set((n + usize::from(allocated != 0), bytes + allocated, copies + copied));
    }
}

/// The architecture half of a page materialization.
///
/// Implemented once per architecture in `{x86_64,aarch64}/src/aead_fault.rs`.
/// `read_cipher_frame` copies the sealed frame through the kernel alias;
/// `commit_dual_path_and_scrub` writes the faulting line cache-hot, streams
/// the remaining 4,032 bytes non-temporally and scrubs every SIMD register
/// before returning.
pub trait ArchFaultCommit: Send + Sync {
    fn supports_ingress(&self) -> bool {
        false
    }

    /// Lend a fresh frame exclusively to the receiver, never an arbitrary PFN.
    fn receive_private(
        &self, _frame: &mut PrivateFrame<'_, Self>, _fill: &mut PageReceiver<'_>,
    ) -> crate::Result<VerifiedPage> where Self: Sized {
        Err("pager_bridge: direct ingress unsupported")
    }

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

    /// Consumer-domain placement hint for a materialization fault on the
    /// calling CPU.  `DomainHint::NONE` keeps the single-domain/no-hint path;
    /// an architecture with a multi-domain topology returns the faulting
    /// CPU's local domain.  The hint is applied to out-of-place fault-frame
    /// allocation; in-place pages stay at their staging placement.
    fn fault_domain_hint(&self) -> DomainHint {
        DomainHint::NONE
    }

    /// Publish `plain_4k` into `dst_pfn`, threading the fault's consumer-domain
    /// hint.  `out_of_place` is true only when `dst_pfn` was allocated by the
    /// fault path (not the staging cipher frame): only those frames carry the
    /// fault-local placement guarantee.  In-place materialization passes
    /// `DomainHint::NONE` and retains the staging frame's placement.  The
    /// default forwards to [`Self::commit_dual_path_and_scrub`] so existing
    /// implementations keep their exact store/scrub behaviour.
    fn commit_plaintext_frame(
        &self,
        dst_pfn: u32,
        plain_4k: &[u8; PAGE_SIZE],
        hot_cache_line: usize,
        _hint: DomainHint,
        _out_of_place: bool,
    ) {
        self.commit_dual_path_and_scrub(dst_pfn, plain_4k, hot_cache_line);
    }
}

pub type PageReceiver<'a> = dyn FnMut(&mut [u8; PAGE_SIZE]) -> crate::Result<VerifiedPage> + 'a;

/// This guard owns its PFN until the backing table accepts the ticket.
pub struct PrivateFrame<'a, A: ArchFaultCommit> {
    arch: &'a A,
    pfn: u32,
}

impl<A: ArchFaultCommit> PrivateFrame<'_, A> {
    pub fn pfn(&self) -> u32 {
        self.pfn
    }
}

impl<A: ArchFaultCommit> Drop for PrivateFrame<'_, A> {
    fn drop(&mut self) {
        self.arch.free_cipher_frame(self.pfn);
    }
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
        let at = match self.param_len {
            4 => 0,
            16 => 12,
            _ => return 0,
        };
        u32::from_le_bytes(self.params[at..at + 4].try_into().expect("four count bytes"))
    }

    fn inspect(session: &Session, verified: &Verified<'_>, ciphertext: &[u8]) -> crate::Result<Self> {
        let header = verified.header();
        if !verified.deferred_bulk() || !FrameFlags::is_page_aligned(header.flags)
            || ciphertext != verified.body()
        {
            return Err("pager_bridge: expected verified BulkPage ciphertext");
        }
        if !matches!(header.typ, wire::RREAD | wire::RSTREAM) {
            return Err("pager_bridge: BulkPage data opcode is not Rread/Rstream");
        }
        let layout = msg::data_layout(header.typ, ciphertext).ok_or("pager_bridge: missing layout")?;
        let param_len = layout.params_len;
        if ciphertext.len() <= param_len {
            return Err("pager_bridge: missing data");
        }
        let len = ciphertext.len() - param_len;
        let mut params = [0u8; MAX_PARAMS_LEN];
        params[..param_len].copy_from_slice(&ciphertext[..param_len]);
        session.decrypt_lane_prefix(MeshLane::BulkPage, header.seq, &mut params[..param_len])?;
        let staged = Self { pages: layout.pages, params, param_len };
        if staged.data_len() as usize != len {
            return Err("pager_bridge: count does not match verified ciphertext");
        }
        Ok(staged)
    }
}

/// Stage a verified page-aligned `BulkPage` packet without decrypting its
/// 4 KiB pages (RFC 9200 §9.1 steps 2 and 3).
///
/// `ciphertext` is the packet's body as opened with `decrypt_inline = false`.
/// `frame_pfns[i]` receives data page `i`; `base_vpage_idx` is the segment's
/// virtual page for the packet's first page. The caller owns the supplied
/// frames and any superseded sealed frames.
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
    let staged = StagedBulk::inspect(session, verified, ciphertext)?;
    stage_verified_bulk_counted(
        session,
        mount_id,
        verified,
        staged,
        staged.data_len() as usize,
        frame_pfns,
        base_vpage_idx,
        sink,
        backing,
        |_| {},
    )
    .map_err(|(err, _)| err)
}

#[allow(clippy::too_many_arguments)]
fn stage_verified_bulk_counted<const PAGES: usize, S: IngressFrameSink>(
    session: &Session,
    mount_id: u16,
    verified: &Verified<'_>,
    staged: StagedBulk,
    mapped_len: usize,
    frame_pfns: &[u32],
    base_vpage_idx: usize,
    sink: &S,
    backing: &AeadBackingTable<PAGES>,
    release: impl Fn(u32),
) -> core::result::Result<StagedBulk, (&'static str, usize)> {
    let header = verified.header();
    let pages = staged.pages;
    if frame_pfns.len() < pages {
        return Err(("pager_bridge: fewer DMA frames than pages", 0));
    }
    let end_vpage = base_vpage_idx
        .checked_add(pages)
        .ok_or(("pager_bridge: backing slot is contended or out of range", 0))?;
    if end_vpage > PAGES {
        return Err(("pager_bridge: backing slot is contended or out of range", 0));
    }

    let data = &verified.body()[staged.param_len..][..mapped_len];
    let generation = session.recv_generation();
    for (idx, (chunk, &pfn)) in data.chunks(PAGE_SIZE).zip(frame_pfns).enumerate() {
        let Ok(pkt_page_idx) = u32::try_from(idx) else {
            return Err(("pager_bridge: packet page index overflow", idx));
        };
        if let Ok(page) = chunk.try_into() {
            sink.write_cipher_frame(pfn, page);
        } else {
            let mut local = alloc::vec![0; PAGE_SIZE];
            #[cfg(test)]
            ingress_meter::record(local.capacity(), chunk.len());
            local[..chunk.len()].copy_from_slice(chunk);
            sink.write_cipher_frame(pfn, local.as_slice().try_into().expect("one local frame"));
        }
        let ticket = SealedPageTicket {
            mount_id,
            lane_id: MeshLane::BulkPage as u8,
            flags: header.flags,
            key_gen: generation,
            packet_seq: header.seq,
            pkt_page_idx,
            valid_len: chunk.len() as u16,
            cipher_pfn: pfn,
        };
        if ticket.checked_chacha_block_counter().is_none() {
            return Err(("pager_bridge: packet page counter overflow", idx));
        }
        match backing.stage_before_mapping(base_vpage_idx + idx, ticket) {
            Ok(Some(old)) if old != pfn => release(old),
            Ok(_) => {}
            Err(_) => return Err(("pager_bridge: backing slot unavailable", idx)),
        }
    }
    Ok(staged)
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
        let counter = ticket
            .checked_chacha_block_counter()
            .ok_or(PagerFaultError::FrameAllocFailed)?;
        let valid = usize::from(ticket.valid_len);
        if !(1..=PAGE_SIZE).contains(&valid) {
            return Err(PagerFaultError::UnmappedSlot);
        }
        let mut page = [0u8; PAGE_SIZE];
        self.arch.read_cipher_frame(ticket.cipher_pfn, &mut page);
        self.keys[lane as usize]
            .keystream(ticket.packet_seq, counter, &mut page[..valid])
            .map_err(|_| PagerFaultError::FrameAllocFailed)?;
        page[valid..].fill(0);
        // Out-of-place materialization writes into the fault path's frame
        // (allocated with the consumer-domain hint); in-place materialization
        // targets the ticket's staging cipher frame and has no fault-local
        // placement guarantee.
        let out_of_place = dst_pfn != ticket.cipher_pfn;
        let hint = if out_of_place { self.arch.fault_domain_hint() } else { DomainHint::NONE };
        self.arch.commit_plaintext_frame(dst_pfn, &page, hot_cache_line.min(63), hint, out_of_place);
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
    /// None selects copying ingress before consuming any body bytes.
    fn receive_page(
        &self, _first_vpage: usize, _fill: &mut PageReceiver<'_>,
    ) -> Option<crate::Result<StagedBulk>> {
        None
    }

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
    /// exec path owns one frame per staged page).  In-place pages stay at
    /// their staging placement and are excluded from the fault-local
    /// guarantee; out-of-place faults allocate `dst_pfn` in the consumer's
    /// domain via the fault path's `DomainHint`.
    in_place: bool,
    image_len: Option<usize>,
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
            image_len: None,
            mapped: (0..PAGES).map(|_| core::sync::atomic::AtomicBool::new(false)).collect(),
        }
    }

    /// The backing table (the ingress path stages into it).
    pub fn backing(&self) -> &Arc<AeadBackingTable<PAGES>> {
        &self.backing
    }

    fn check_range(&self, first_vpage: usize, pages: usize) -> crate::Result<()> {
        if first_vpage < self.base_vpage_idx || first_vpage.checked_add(pages).is_none_or(|end| end > PAGES) {
            return Err("pager_bridge: staging outside segment");
        }
        let first = first_vpage - self.base_vpage_idx;
        if self.mapped[first..first + pages].iter().any(|flag| flag.load(core::sync::atomic::Ordering::Acquire)) {
            return Err("pager_bridge: cannot replace mapped frames");
        }
        Ok(())
    }

    fn receive_one(&self, vpage: usize, fill: &mut PageReceiver<'_>) -> crate::Result<StagedBulk> {
        self.check_range(vpage, 1)?;
        let pfn = self.arch.alloc_cipher_frame().ok_or("pager_bridge: no frame for a sealed exec page")?;
        let mut frame = PrivateFrame { arch: &*self.arch, pfn };
        let page = self.arch.receive_private(&mut frame, fill)?;
        let valid = self.image_len.unwrap_or(page.count as usize);
        if valid > page.count as usize {
            return Err("pager_bridge: missing required image bytes");
        }
        let ticket = SealedPageTicket {
            mount_id: self.mount_id,
            lane_id: MeshLane::BulkPage as u8,
            flags: page.header.flags,
            key_gen: page.generation,
            packet_seq: page.header.seq,
            pkt_page_idx: 0,
            valid_len: valid as u16,
            cipher_pfn: pfn,
        };
        let node = crate::mcslock::LockNode::new();
        let keys = self.keys.lock(&node);
        if keys.as_ref().is_none_or(|(_, generation)| *generation != page.generation) {
            return Err("pager_bridge: receive generation changed");
        }
        let old = self.backing.stage_before_mapping(vpage, ticket)
            .map_err(|_| "pager_bridge: backing slot unavailable")?;
        core::mem::forget(frame);
        drop(keys);
        if let Some(old) = old {
            self.arch.free_cipher_frame(old);
        }
        let mut params = [0; MAX_PARAMS_LEN];
        params[..4].copy_from_slice(&page.count.to_le_bytes());
        Ok(StagedBulk { pages: 1, params, param_len: 4 })
    }
}

impl<A: ArchFaultCommit> SealedSegmentPager<1, A> {
    /// An image segment can end before the file page does. Never expose the
    /// next segment's bytes or turn a short read into a zero-filled mapping.
    pub fn for_image_page(mut self, len: usize) -> crate::Result<Self> {
        if !(1..=PAGE_SIZE).contains(&len) {
            return Err("pager_bridge: bad image page length");
        }
        self.image_len = Some(len);
        Ok(self)
    }
}

impl<const PAGES: usize, A: ArchFaultCommit + IngressFrameSink> BulkPagePager
    for SealedSegmentPager<PAGES, A>
{
    fn receive_page(
        &self, first_vpage: usize, fill: &mut PageReceiver<'_>,
    ) -> Option<crate::Result<StagedBulk>> {
        self.arch.supports_ingress().then(|| self.receive_one(first_vpage, fill))
    }

    fn resolve(&self, fault_va: usize, dst_pfn: u32) -> Result<FaultResolution, PagerFaultError> {
        let seg_bytes = PAGES.checked_mul(PAGE_SIZE).ok_or(PagerFaultError::UnmappedSlot)?;
        let va_end = self.va_start.checked_add(seg_bytes).ok_or(PagerFaultError::UnmappedSlot)?;
        if fault_va < self.va_start || fault_va >= va_end {
            return Err(PagerFaultError::UnmappedSlot);
        }
        let (keys, generation) = {
            let node = crate::mcslock::LockNode::new();
            self.keys
                .lock(&node)
                .clone()
                .ok_or(PagerFaultError::SessionClosedOrGenerationScrubbed)?
        };
        let materializer = SessionPageMaterializer {
            mount_id: self.mount_id,
            key_gen: generation,
            keys: &keys,
            arch: &*self.arch,
        };
        let page_off = (fault_va - self.va_start) / PAGE_SIZE;
        let vpage = self.base_vpage_idx.checked_add(page_off).ok_or(PagerFaultError::UnmappedSlot)?;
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
        let staged = StagedBulk::inspect(session, verified, ciphertext)?;
        let pages = staged.pages;
        let mapped_len = self.image_len.unwrap_or(staged.data_len() as usize);
        if verified.header().typ != wire::RREAD || mapped_len > staged.data_len() as usize {
            return Err("pager_bridge: missing required image bytes");
        }
        self.check_range(first_vpage, pages)?;
        let node = crate::mcslock::LockNode::new();
        if self.keys.lock(&node).as_ref().is_none_or(|(_, generation)| *generation != session.recv_generation()) {
            return Err("pager_bridge: receive generation changed");
        }
        let mut pfns = Vec::with_capacity(pages);
        #[cfg(test)]
        ingress_meter::record(pfns.capacity() * size_of::<u32>(), 0);
        for _ in 0..pages {
            let Some(pfn) = self.arch.alloc_cipher_frame() else {
                for pfn in &pfns {
                    self.arch.free_cipher_frame(*pfn);
                }
                return Err("pager_bridge: no frame for a sealed exec page");
            };
            pfns.push(pfn);
        }
        match stage_verified_bulk_counted::<PAGES, A>(
            session,
            self.mount_id,
            verified,
            staged,
            mapped_len,
            &pfns,
            first_vpage,
            &*self.arch,
            &self.backing,
            |old| self.arch.free_cipher_frame(old),
        ) {
            Ok(staged) => Ok(staged),
            Err((e, staged_count)) => {
                for &pfn in &pfns[staged_count..] {
                    self.arch.free_cipher_frame(pfn);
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
            let Some(vpage) = self.base_vpage_idx.checked_add(i) else {
                continue;
            };
            if let Some(pfn) = self.backing.slot_pfn(vpage) {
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
                valid_len: PAGE_SIZE as u16,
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
            valid_len: PAGE_SIZE as u16,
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

    #[test]
    fn stage_bulk_partial_error_and_base_vpage_drop_never_double_free_or_overflow_va() {
        use crate::chan::transport::{Handshake, Role, TransportConfig};
        use crate::chan::wire::Unverified;

        struct HookSink {
            backing: Arc<AeadBackingTable<2>>,
            next_pfn: core::sync::atomic::AtomicU32,
            live: Lock<Vec<u32>>,
        }
        impl ArchFaultCommit for HookSink {
            fn read_cipher_frame(&self, _pfn: u32, dst: &mut [u8; PAGE_SIZE]) {
                dst.fill(0);
            }
            fn write_cipher_frame(&self, pfn: u32, src: &[u8; PAGE_SIZE]) {
                IngressFrameSink::write_cipher_frame(self, pfn, src);
            }
            fn commit_dual_path_and_scrub(&self, _dst: u32, _src: &[u8; PAGE_SIZE], _hot: usize) {}
            fn alloc_cipher_frame(&self) -> Option<u32> {
                let pfn = self.next_pfn.fetch_add(1, core::sync::atomic::Ordering::SeqCst);
                let node = crate::mcslock::LockNode::new();
                self.live.lock(&node).push(pfn);
                Some(pfn)
            }
            fn free_cipher_frame(&self, pfn: u32) {
                let node = crate::mcslock::LockNode::new();
                let mut live = self.live.lock(&node);
                let pos = live
                    .iter()
                    .position(|&x| x == pfn)
                    .unwrap_or_else(|| panic!("double or invalid free of pfn {pfn}"));
                live.remove(pos);
            }
        }
        impl IngressFrameSink for HookSink {
            fn write_cipher_frame(&self, pfn: u32, _src: &[u8; PAGE_SIZE]) {
                // When writing the second page (pfn == 11), simulate a concurrent
                // CPU resolving the already-staged first page (slot 1, pfn == 10)
                // in-place to STATE_RESIDENT before slot 2 fails out-of-range.
                if pfn == 11 {
                    struct NoopMat;
                    impl SealedFrameMaterializer for NoopMat {
                        fn materialize_page(
                            &self,
                            _t: &SealedPageTicket,
                            _dst: u32,
                            _hot: usize,
                        ) -> Result<(), PagerFaultError> {
                            Ok(())
                        }
                    }
                    let _ = self.backing.resolve_page_fault_in_place(1, 0x2000, &NoopMat);
                }
            }
        }

        let cfg = TransportConfig {
            msize: 32 * 1024,
            datagram_mesh: true,
            ..TransportConfig::default()
        };
        let mut hs_s = Handshake::new(Role::Server, cfg);
        let mut hs_c = Handshake::new(Role::Client, cfg);
        for msg in [&[5, 0, 0, 0, wire::TAUTH], &[5, 0, 0, 0, wire::RAUTH]] {
            hs_s.absorb_plain(msg);
            hs_c.absorb_plain(msg);
        }
        let mut server = hs_s.finish(crypto::key::Key::from_bytes([0x42; 32]));
        let mut client = hs_c.finish(crypto::key::Key::from_bytes([0x42; 32]));

        // Build a valid sealed 2-page BulkPage Rread packet from server -> client.
        let mut body = vec![0u8; 4 + 2 * PAGE_SIZE];
        body[..4].copy_from_slice(&((2 * PAGE_SIZE) as u32).to_le_bytes());
        let mut wire_pkt = server
            .seal_lane(
                MeshLane::BulkPage,
                wire::RREAD,
                1,
                [0u8; 8],
                &Default::default(),
                &body,
                0,
            )
            .expect("seal bulk Rread");
        let verified = client
            .open_lane(
                MeshLane::BulkPage,
                Unverified::new(&mut wire_pkt, 32 * 1024).expect("frame"),
                0,
                false,
            )
            .expect("verify bulk Rread");
        let ct = verified.body().to_vec();

        let backing = Arc::new(AeadBackingTable::<2>::new());
        let sink = Arc::new(HookSink {
            backing: Arc::clone(&backing),
            next_pfn: core::sync::atomic::AtomicU32::new(10),
            live: Lock::new("hooksink.live", Vec::new()),
        });
        let pager = SealedSegmentPager::<2, HookSink>::new(
            7,
            usize::MAX - PAGE_SIZE + 1,
            1, // base_vpage_idx = 1
            Arc::clone(&backing),
            client.generation(),
            client.recv_keys_snapshot(),
            Arc::clone(&sink),
            true,
        );
        // Overflowing va_start + PAGES * PAGE_SIZE must return UnmappedSlot without panicking.
        assert_eq!(pager.resolve(usize::MAX, 99), Err(PagerFaultError::UnmappedSlot));

        let pager2 = SealedSegmentPager::<1, HookSink>::new(
            7,
            0x20_0000,
            1, // base_vpage_idx = 1 inside AeadBackingTable<2>? Wait: PAGES=2 for shared backing:
            Arc::new(AeadBackingTable::<1>::new()),
            client.generation(),
            client.recv_keys_snapshot(),
            Arc::clone(&sink),
            true,
        );
        drop(pager2);
        drop(pager);

        // Also exercise mid-batch contention at slot 2 on PAGES = 3 while HookSink
        // transitions newly-staged slot 1 (pfn) to STATE_RESIDENT before slot 2 fails!
        let backing3 = Arc::new(AeadBackingTable::<3>::new());
        let sink3 = Arc::new(HookSink {
            backing: Arc::new(AeadBackingTable::<2>::new()),
            next_pfn: core::sync::atomic::AtomicU32::new(10),
            live: Lock::new("hooksink3.live", Vec::new()),
        });
        struct MidBatchSink {
            backing: Arc<AeadBackingTable<3>>,
            inner: Arc<HookSink>,
        }
        impl ArchFaultCommit for MidBatchSink {
            fn read_cipher_frame(&self, pfn: u32, dst: &mut [u8; PAGE_SIZE]) {
                self.inner.read_cipher_frame(pfn, dst);
            }
            fn write_cipher_frame(&self, pfn: u32, src: &[u8; PAGE_SIZE]) {
                IngressFrameSink::write_cipher_frame(self, pfn, src);
            }
            fn commit_dual_path_and_scrub(&self, d: u32, s: &[u8; PAGE_SIZE], h: usize) {
                self.inner.commit_dual_path_and_scrub(d, s, h);
            }
            fn alloc_cipher_frame(&self) -> Option<u32> {
                self.inner.alloc_cipher_frame()
            }
            fn free_cipher_frame(&self, pfn: u32) {
                self.inner.free_cipher_frame(pfn);
            }
        }
        impl IngressFrameSink for MidBatchSink {
            fn write_cipher_frame(&self, pfn: u32, _src: &[u8; PAGE_SIZE]) {
                // On the 2nd page of stage_bulk (pfn == 12), resolve slot 1 (pfn == 11)
                // to STATE_RESIDENT while slot 2 is held in STATE_DECRYPTING.
                if pfn == 12 {
                    struct NoopMat;
                    impl SealedFrameMaterializer for NoopMat {
                        fn materialize_page(
                            &self,
                            _t: &SealedPageTicket,
                            _d: u32,
                            _h: usize,
                        ) -> Result<(), PagerFaultError> {
                            Ok(())
                        }
                    }
                    let _ = self.backing.resolve_page_fault_in_place(1, 0x40_0000, &NoopMat);
                    assert_eq!(self.backing.resident_pfn(1), Some(11));
                }
            }
        }
        let pre_pfn = sink3.alloc_cipher_frame().unwrap(); // pfn 10 in slot 2
        assert!(backing3.stage_verified_ciphertext(
            2,
            SealedPageTicket {
                mount_id: 7,
                lane_id: MeshLane::BulkPage as u8,
                flags: 0,
                key_gen: 0,
                packet_seq: 1,
                pkt_page_idx: 0,
                valid_len: PAGE_SIZE as u16,
                cipher_pfn: pre_pfn,
            },
        ));
        let hold_entered = Arc::new(core::sync::atomic::AtomicBool::new(false));
        let hold_release = Arc::new(core::sync::atomic::AtomicBool::new(false));
        let b_hold = Arc::clone(&backing3);
        let he = Arc::clone(&hold_entered);
        let hr = Arc::clone(&hold_release);
        let holder = std::thread::spawn(move || {
            struct HoldMat(Arc<core::sync::atomic::AtomicBool>, Arc<core::sync::atomic::AtomicBool>);
            impl SealedFrameMaterializer for HoldMat {
                fn materialize_page(
                    &self,
                    _t: &SealedPageTicket,
                    _d: u32,
                    _h: usize,
                ) -> Result<(), PagerFaultError> {
                    self.0.store(true, core::sync::atomic::Ordering::SeqCst);
                    while !self.1.load(core::sync::atomic::Ordering::SeqCst) {
                        core::hint::spin_loop();
                    }
                    Ok(())
                }
            }
            let _ = b_hold.resolve_page_fault_in_place(2, 0x40_1000, &HoldMat(he, hr));
        });
        while !hold_entered.load(core::sync::atomic::Ordering::SeqCst) {
            core::hint::spin_loop();
        }

        let mid_sink = Arc::new(MidBatchSink {
            backing: Arc::clone(&backing3),
            inner: Arc::clone(&sink3),
        });
        let pager3 = SealedSegmentPager::<3, MidBatchSink>::new(
            7,
            0x40_0000,
            1, // base_vpage_idx = 1 -> manages slots 1 and 2
            Arc::clone(&backing3),
            client.generation(),
            client.recv_keys_snapshot(),
            mid_sink,
            true,
        );
        // Page 0 (pfn 11) stages at slot 1 and becomes RESIDENT; Page 1 (pfn 12)
        // fails at contended slot 2 and is freed once.
        assert!(pager3.stage_bulk(&client, &verified, &ct, 1).is_err());
        hold_release.store(true, core::sync::atomic::Ordering::SeqCst);
        holder.join().unwrap();
        // Dropping pager3 frees unmapped slots 1 (pfn 11) and 2 (pfn 10) cleanly!
        drop(pager3);
        let node = crate::mcslock::LockNode::new();
        assert!(
            sink3.live.lock(&node).is_empty(),
            "mid-batch rollback + drop must leave zero leaked frames: {:?}",
            *sink3.live.lock(&node)
        );
        let pager_shared = SealedSegmentPager::<2, HookSink>::new(
            7,
            0x40_0000,
            1, // base_vpage_idx = 1
            Arc::clone(&backing),
            client.generation(),
            client.recv_keys_snapshot(),
            Arc::clone(&sink),
            true,
        );
        assert!(pager_shared.stage_bulk(&client, &verified, &ct, 1).is_err());
        drop(pager_shared);
        let node = crate::mcslock::LockNode::new();
        assert!(
            sink.live.lock(&node).is_empty(),
            "all cipher frames must be freed once with zero leaks: {:?}",
            *sink.live.lock(&node)
        );
    }
}
