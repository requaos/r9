//! Modern VirtIO PCI transport for net, block, GPU, input, console and sound.
//! PCI capability discovery (§4.1.4) precedes feature negotiation (§3.1.1).
//! For example, virtio-net uses PCI device 0x1041; discovery rejects the
//! transitional 0x1000 before negotiation.
//!
//! [`negotiate_with`] takes a device-specific accept mask. [`negotiate`]
//! supplies the net mask, which disables offloads.
//!
//! Host mocks log volatile operations and fences to check their order.
//!
//! Ring barrier discipline (the normative contract):
//! - post: descriptor writes → avail-entry write → `fence(Ordering::Release)`
//!   → avail-idx store → `fence(Ordering::Release)` → used-flags read →
//!   notify write;
//! - retire: used-idx read → `fence(Ordering::Acquire)` →
//!   descriptor-content reads.
//!
//! `fence(Release)` lowers to `dmb ish` and `fence(Acquire)` to `dmb ishld`
//! on the pinned aarch64 toolchain.
//!
//! ## Boot-time contract
//!
//! The arch side supplies three volatile implementations over the io.rs
//! floor:
//! - [`PciCfg`] over the mapped ECAM window (for [`Caps::parse`]);
//! - [`CommonCfg`] over the mapped BAR4 common-config region (the RegBlock
//!   idiom) — the same seam shape serves the device-config region and the
//!   ISR-byte reader (an 8-bit read at the ISR cap's (bar, offset);
//!   read-to-ack per §4.1.4.5 — the read deasserts the level line);
//! - [`RingMem`] over each queue's descriptor/avail/used areas in normal
//!   DMA memory and over the separate MMIO notify register.
//!
//! Net boot call order (§4.1.4.3.2 / §3.1.1):
//! `Caps::parse` → `negotiate` → per queue (rx 0, tx 1): `queue_size` →
//! allocate and map ring pages → `Ring::new` over the virtual addresses →
//! `set_queue_addresses` with the physical
//! addresses → `queue_notify_off` → `enable_queue` LAST → `set_driver_ok`
//! → `rx_replenish` pre-posts the RX buffers (the first notify write —
//! never before DRIVER_OK).

use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use port::Result;

// ---------------------------------------------------------------------------
// PCI capability model (virtio-v1.3 §4.1.4)
// ---------------------------------------------------------------------------

/// PCI status register offset and its capabilities-list bit.
const PCI_OFF_STATUS: usize = 0x06;
const PCI_STATUS_CAP_LIST: u8 = 0x10;
/// The capability-list head pointer (config offset 0x34).
const PCI_OFF_CAP_LIST: usize = 0x34;
/// PCI_CAP_ID_VNDR — the vendor-specific capability id carrying virtio.
const PCI_CAP_ID_VNDR: u8 = 0x09;

// Field offsets inside struct virtio_pci_cap (§4.1.4).
const CAP_OFF_NEXT: usize = 1;
const CAP_OFF_LEN: usize = 2;
const CAP_OFF_CFG_TYPE: usize = 3;
const CAP_OFF_BAR: usize = 4;
const CAP_OFF_OFFSET: usize = 8;
const CAP_OFF_LENGTH: usize = 12;
const CAP_OFF_NOTIFY_MULT: usize = 16;
const CAP_BASE_LEN: usize = 16;
const CAP_NOTIFY_LEN: usize = 20;
/// `id` — which of several capabilities of one type this is (§4.1.4.1).
const CAP_OFF_ID: usize = 5;
/// `struct virtio_pci_cap64`: the base capability and the two high halves.
const CAP64_OFFSET_HI: usize = 16;
const CAP64_LENGTH_HI: usize = 20;
const CAP64_LEN: usize = 24;
/// Walk bound — a list that never terminates is a device fault, not a loop.
const MAX_CAPS: usize = 64;

// cfg_type values (§4.1.4.1).  Unknown/reserved values are skipped, and a
// larger cap_len is accepted (the driver reads only the fields it knows).
const CFG_TYPE_COMMON: u8 = 1;
const CFG_TYPE_NOTIFY: u8 = 2;
const CFG_TYPE_ISR: u8 = 3;
const CFG_TYPE_DEVICE: u8 = 4;
/// The shared-memory capability (§4.1.4.6): a BAR range the device maps
/// host memory into.  virtio-gpu names its host memory aperture with it.
const CFG_TYPE_SHARED_MEMORY: u8 = 8;
/// `VIRTIO_GPU_SHM_ID_HOST_VISIBLE` (1; 0 is `UNDEFINED`): the
/// shared-memory id virtio-gpu's host memory aperture carries
/// (`virtio_gpu.h`; QEMU 11.1.2 writes it with `id = 1`).
const SHM_ID_HOST_VISIBLE: u8 = 1;

/// One capability's (bar, offset, length) triple.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapTriple {
    pub bar: u8,
    pub offset: u32,
    pub length: u32,
}

/// A capability's shared-memory region, as QEMU 11.1.2 writes it — the
/// 64-bit form `struct virtio_pci_cap64`, 24 bytes: the BAR, the region's
/// offset and length within it (two u32 halves each), and `id`.  A shorter
/// `cap_len` leaves the high halves unread, so they stay zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedMem {
    pub bar: u8,
    pub offset: u64,
    pub length: u64,
    pub id: u8,
}

/// The typed capabilities a modern virtio PCI device presents, plus the
/// notify capability's notify_off_multiplier (§4.1.4.4: notify address =
/// BAR(notify.bar) base + notify.offset + queue_notify_off × multiplier).
/// `device` is optional in the transport (virtio-net always carries it —
/// the MAC lives there); so is `shared_memory`, which virtio-gpu carries
/// only with host memory enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub common: CapTriple,
    pub notify: CapTriple,
    pub isr: CapTriple,
    pub device: Option<CapTriple>,
    pub notify_off_multiplier: u32,
    /// The first shared-memory capability on the list.
    pub shared_memory: Option<SharedMem>,
}

/// The PCI config-space read seam — ECAM volatile reads arch-side, a byte
/// slice in the host tests.
pub trait PciCfg {
    /// The config-space extent in bytes (for truncation checks).
    fn len(&self) -> usize;
    fn read_u8(&self, off: usize) -> u8;
    fn read_u32(&self, off: usize) -> u32;
}

impl Caps {
    /// Walk the capability list collecting the vendor-0x09 virtio caps
    /// (§4.1.4.1: unknown cfg_type values are skipped; a larger cap_len is
    /// accepted).  A truncated or non-terminating list errors loudly, as
    /// does a missing common/notify/ISR triple.
    pub fn parse(cfg: &impl PciCfg) -> Result<Caps> {
        if cfg.len() <= PCI_OFF_CAP_LIST {
            return Err("virtio: truncated PCI configuration header");
        }
        if cfg.read_u8(PCI_OFF_STATUS) & PCI_STATUS_CAP_LIST == 0 {
            return Err("virtio: device presents no capability list");
        }
        let mut common = None;
        let mut notify = None;
        let mut isr = None;
        let mut device = None;
        let mut shared_memory = None;
        let mut notify_off_multiplier = 0u32;
        let mut p = cfg.read_u8(PCI_OFF_CAP_LIST) as usize;
        let mut walked = 0usize;
        while p != 0 {
            if p & 3 != 0 {
                // Capability pointers are dword-aligned by
                // spec, but the device is untrusted (V5) — a misaligned
                // pointer would make every read below an unaligned
                // volatile u32 on the real ECAM seam (UB; a Device-memory
                // alignment fault in the kernel).  Reject the pointer
                // BEFORE any read at it.
                return Err("virtio: misaligned capability pointer");
            }
            walked += 1;
            if walked > MAX_CAPS {
                return Err("virtio: capability list does not terminate");
            }
            if p + CAP_BASE_LEN > cfg.len() {
                return Err("virtio: truncated capability list");
            }
            let next = cfg.read_u8(p + CAP_OFF_NEXT) as usize;
            if cfg.read_u8(p) == PCI_CAP_ID_VNDR {
                let cap_len = cfg.read_u8(p + CAP_OFF_LEN) as usize;
                if cap_len < CAP_BASE_LEN {
                    return Err("virtio: vendor capability shorter than the base struct");
                }
                let triple = CapTriple {
                    bar: cfg.read_u8(p + CAP_OFF_BAR),
                    offset: cfg.read_u32(p + CAP_OFF_OFFSET),
                    length: cfg.read_u32(p + CAP_OFF_LENGTH),
                };
                match cfg.read_u8(p + CAP_OFF_CFG_TYPE) {
                    CFG_TYPE_COMMON => common = Some(triple),
                    CFG_TYPE_NOTIFY => {
                        if cap_len < CAP_NOTIFY_LEN {
                            // The cap struct
                            // must OWN its multiplier field — a short
                            // cap_len reads it out of the NEXT cap's
                            // bytes.
                            return Err(
                                "virtio: notify capability shorter than the multiplier field",
                            );
                        }
                        if p + CAP_NOTIFY_LEN > cfg.len() {
                            return Err("virtio: truncated notify capability");
                        }
                        notify_off_multiplier = cfg.read_u32(p + CAP_OFF_NOTIFY_MULT);
                        notify = Some(triple);
                    }
                    CFG_TYPE_ISR => isr = Some(triple),
                    CFG_TYPE_DEVICE => device = Some(triple),
                    CFG_TYPE_SHARED_MEMORY => {
                        let mut shm = SharedMem {
                            bar: triple.bar,
                            offset: u64::from(triple.offset),
                            length: u64::from(triple.length),
                            id: cfg.read_u8(p + CAP_OFF_ID),
                        };
                        if cap_len >= CAP64_LEN {
                            if p + CAP64_LEN > cfg.len() {
                                return Err("virtio: truncated shared memory capability");
                            }
                            shm.offset |= u64::from(cfg.read_u32(p + CAP64_OFFSET_HI)) << 32;
                            shm.length |= u64::from(cfg.read_u32(p + CAP64_LENGTH_HI)) << 32;
                        }
                        // The host-visible region (id 1) is the one
                        // virtio-gpu's aperture is named by; another id,
                        // or a second naming, is walked past.
                        if shm.id == SHM_ID_HOST_VISIBLE {
                            shared_memory = shared_memory.or(Some(shm));
                        }
                    }
                    // PCI_CFG / VENDOR / reserved: walked past per
                    // §4.1.4.1 (unknown cfg_type/bar are ignored).
                    _ => {}
                }
            }
            p = next;
        }
        match (common, notify, isr) {
            (Some(common), Some(notify), Some(isr)) => {
                Ok(Caps { common, notify, isr, device, notify_off_multiplier, shared_memory })
            }
            _ => Err("virtio: common/notify/ISR capabilities incomplete"),
        }
    }
}

// ---------------------------------------------------------------------------
// Common-config registers (§4.1.4.3) + the §3.1.1 negotiation machine
// ---------------------------------------------------------------------------

// Common-cfg offsets from the COMMON_CFG cap's (bar, offset).
pub const CFG_DEVICE_FEATURE_SELECT: usize = 0x00;
pub const CFG_DEVICE_FEATURE: usize = 0x04;
pub const CFG_DRIVER_FEATURE_SELECT: usize = 0x08;
pub const CFG_DRIVER_FEATURE: usize = 0x0C;
pub const CFG_DEVICE_STATUS: usize = 0x14;
pub const CFG_QUEUE_SELECT: usize = 0x16;
pub const CFG_QUEUE_SIZE: usize = 0x18;
pub const CFG_QUEUE_ENABLE: usize = 0x1C;
pub const CFG_QUEUE_NOTIFY_OFF: usize = 0x1E;
pub const CFG_QUEUE_DESC: usize = 0x20;
pub const CFG_QUEUE_DRIVER: usize = 0x28;
pub const CFG_QUEUE_DEVICE: usize = 0x30;

// Device status bits (§3.1).
pub const STATUS_ACKNOWLEDGE: u8 = 1;
pub const STATUS_DRIVER: u8 = 2;
pub const STATUS_DRIVER_OK: u8 = 4;
pub const STATUS_FEATURES_OK: u8 = 8;
pub const STATUS_FAILED: u8 = 128;

// Feature bits (§6 + §5.1.3).  The zero-offload accept mask is
// MAC | STATUS | VERSION_1 and NOTHING else — MRG_RXBUF(15), CSUM(0),
// EVENT_IDX(29) and CTRL_VQ(17) are never accepted.
pub const VIRTIO_NET_F_MAC: u32 = 5;
pub const VIRTIO_NET_F_STATUS: u32 = 16;
pub const VIRTIO_F_VERSION_1: u32 = 32;

/// Low feature window (bits 0..31) accept mask: MAC | STATUS.
pub const ACCEPT_LO: u32 = (1 << VIRTIO_NET_F_MAC) | (1 << VIRTIO_NET_F_STATUS);
/// High feature window (bits 32..63) accept mask: VERSION_1 only.
pub const ACCEPT_HI: u32 = 1 << (VIRTIO_F_VERSION_1 - 32);

/// Bound on the post-reset status read-back spin (§4.1.4.3.2: the driver
/// MUST NOT stop reading until the status reads 0 — a device that never
/// clears is broken, not slow, so the spin is bounded and loud).
const RESET_SPINS: u32 = 1_000_000;

/// The volatile common-config register seam (§4.1.3.1 access discipline:
/// width-matched accesses; 64-bit fields are written as two independent
/// 32-bit halves, low first).  Also the right seam for the DEVICE_CFG
/// region (the virtio-net MAC at offset 0) — same discipline, other cap.
pub trait CommonCfg {
    fn read8(&self, off: usize) -> u8;
    fn read16(&self, off: usize) -> u16;
    fn read32(&self, off: usize) -> u32;
    fn write8(&self, off: usize, v: u8);
    fn write16(&self, off: usize, v: u16);
    fn write32(&self, off: usize, v: u32);
}

/// The negotiated feature subset — the bind-time audit print consumes this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureMask {
    pub lo: u32,
    pub hi: u32,
}

impl FeatureMask {
    pub fn has_mac(&self) -> bool {
        self.lo & (1 << VIRTIO_NET_F_MAC) != 0
    }
    pub fn has_status(&self) -> bool {
        self.lo & (1 << VIRTIO_NET_F_STATUS) != 0
    }
    pub fn has_version_1(&self) -> bool {
        self.hi & (1 << (VIRTIO_F_VERSION_1 - 32)) != 0
    }
}

/// Negotiate net features: MAC|STATUS low and VERSION_1 high.
pub fn negotiate(cfg: &impl CommonCfg) -> Result<FeatureMask> {
    negotiate_with(cfg, FeatureMask { lo: ACCEPT_LO, hi: ACCEPT_HI })
}

/// The §3.1.1 init sequence through FEATURES_OK with the caller's accept
/// mask: reset (write
/// 0, wait for the read-back 0), ACKNOWLEDGE, DRIVER, the two-window
/// feature read, the accepted-subset write (offered ∩ want in the low
/// window, VERSION_1 alone in the high one), FEATURES_OK with the re-read
/// check.  Queue setup and DRIVER_OK are the caller's later steps
/// (queue_enable LAST; DRIVER_OK before any notify).  A device without
/// VERSION_1 is rejected and left FAILED.
pub fn negotiate_with(cfg: &impl CommonCfg, want: FeatureMask) -> Result<FeatureMask> {
    // Step 1: reset — write 0, then wait for the read-back 0 (§4.1.4.3.2:
    // the driver MUST NOT stop reading until the status reads 0).
    cfg.write8(CFG_DEVICE_STATUS, 0);
    let mut spins = 0u32;
    while cfg.read8(CFG_DEVICE_STATUS) != 0 {
        spins += 1;
        if spins >= RESET_SPINS {
            return Err("virtio: device status never read back 0 after reset");
        }
    }
    // Steps 2-3: ACKNOWLEDGE, then DRIVER (the status set is cumulative).
    cfg.write8(CFG_DEVICE_STATUS, STATUS_ACKNOWLEDGE);
    cfg.write8(CFG_DEVICE_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER);
    // Step 4: two-window feature read; write the accepted subset.
    cfg.write32(CFG_DEVICE_FEATURE_SELECT, 0);
    let offered_lo = cfg.read32(CFG_DEVICE_FEATURE);
    cfg.write32(CFG_DEVICE_FEATURE_SELECT, 1);
    let offered_hi = cfg.read32(CFG_DEVICE_FEATURE);
    if offered_hi & ACCEPT_HI == 0 {
        // §6: "A driver MAY fail to operate further if VIRTIO_F_VERSION_1
        // is not offered".
        cfg.write8(CFG_DEVICE_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FAILED);
        return Err("virtio: VIRTIO_F_VERSION_1 not offered — legacy/transitional rejected");
    }
    let accepted = FeatureMask { lo: offered_lo & want.lo, hi: offered_hi & ACCEPT_HI };
    cfg.write32(CFG_DRIVER_FEATURE_SELECT, 0);
    cfg.write32(CFG_DRIVER_FEATURE, accepted.lo);
    cfg.write32(CFG_DRIVER_FEATURE_SELECT, 1);
    cfg.write32(CFG_DRIVER_FEATURE, accepted.hi);
    // Steps 5-6: FEATURES_OK, then the re-read check.
    cfg.write8(CFG_DEVICE_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK);
    if cfg.read8(CFG_DEVICE_STATUS) & STATUS_FEATURES_OK == 0 {
        cfg.write8(CFG_DEVICE_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FAILED);
        return Err("virtio: device rejected the feature subset (FEATURES_OK not reflected)");
    }
    Ok(accepted)
}

/// Read a queue's size (0 = unavailable).  qemu's virtio-net queues are
/// 256; `Ring::new` rejects offers above `MAX_QSIZE` rather than downsizing.
pub fn queue_size(cfg: &impl CommonCfg, queue: u16) -> u16 {
    cfg.write16(CFG_QUEUE_SELECT, queue);
    cfg.read16(CFG_QUEUE_SIZE)
}

/// Read a queue's notify offset (multiplied by notify_off_multiplier for
/// the notify address — §4.1.4.4).
pub fn queue_notify_off(cfg: &impl CommonCfg, queue: u16) -> u16 {
    cfg.write16(CFG_QUEUE_SELECT, queue);
    cfg.read16(CFG_QUEUE_NOTIFY_OFF)
}

/// Program the three queue area physical addresses (descriptor / avail /
/// used) as two 32-bit halves each (§4.1.3.1).  queue_enable stays
/// untouched here — the caller writes it LAST (§4.1.4.3.2).
pub fn set_queue_addresses(
    cfg: &impl CommonCfg,
    queue: u16,
    desc_pa: u64,
    avail_pa: u64,
    used_pa: u64,
) {
    cfg.write16(CFG_QUEUE_SELECT, queue);
    cfg.write32(CFG_QUEUE_DESC, desc_pa as u32);
    cfg.write32(CFG_QUEUE_DESC + 4, (desc_pa >> 32) as u32);
    cfg.write32(CFG_QUEUE_DRIVER, avail_pa as u32);
    cfg.write32(CFG_QUEUE_DRIVER + 4, (avail_pa >> 32) as u32);
    cfg.write32(CFG_QUEUE_DEVICE, used_pa as u32);
    cfg.write32(CFG_QUEUE_DEVICE + 4, (used_pa >> 32) as u32);
}

/// Enable a queue.  §4.1.4.3.2: every other virtqueue field MUST be
/// configured before this write; never write 0.
pub fn enable_queue(cfg: &impl CommonCfg, queue: u16) {
    cfg.write16(CFG_QUEUE_SELECT, queue);
    cfg.write16(CFG_QUEUE_ENABLE, 1);
}

/// DRIVER_OK — the device is live; notifications may follow (never before).
pub fn set_driver_ok(cfg: &impl CommonCfg) {
    cfg.write8(
        CFG_DEVICE_STATUS,
        STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK,
    );
}

// ---------------------------------------------------------------------------
// Split-virtqueue ring index model (§2.7) — the allocator.rs index/arena
// idiom re-expressed: side-table metadata + typed u16 indices, no intrusive
// pointers, raw memory only through the RingMem seam.
// ---------------------------------------------------------------------------

// Descriptor flags (§2.7.5.1).
pub const DESC_F_NEXT: u16 = 1;
pub const DESC_F_WRITE: u16 = 2;

// Ring layout (§2.7's table: desc 16-byte aligned, avail 2, used 4).
const DESC_STRIDE: usize = 16;
const DESC_OFF_ADDR: usize = 0;
const DESC_OFF_LEN: usize = 8;
const DESC_OFF_FLAGS: usize = 12;
const DESC_OFF_NEXT: usize = 14;
const AVAIL_OFF_FLAGS: usize = 0;
const AVAIL_OFF_IDX: usize = 2;
const AVAIL_OFF_RING: usize = 4;
const USED_OFF_FLAGS: usize = 0;
const USED_OFF_IDX: usize = 2;
const USED_OFF_RING: usize = 4;
const USED_ELEM_STRIDE: usize = 8;

/// used-ring flags bit: the device asks the driver not to notify
/// (§2.7.10.1 — the only suppression input; EVENT_IDX is never negotiated).
const USED_F_NO_NOTIFY: u16 = 1;

/// The queue-size ceiling the index model supports.  qemu's virtio-net
/// queues are 256 (accepted as offered); a larger offer fails at
/// construction rather than truncating the side tables.
pub const MAX_QSIZE: u16 = 256;
const MAX_SLOTS: usize = (MAX_QSIZE / 2) as usize;

/// The raw ring-memory volatile seam: the arch side implements this over
/// io.rs wrappers on the ring's pagealloc pages (mapped Normal at
/// KZERO+PA — never a device mapping); the host tests implement it over a
/// Vec arena recording op order.  All accesses are volatile by contract.
pub trait RingMem {
    fn read_u16(&self, off: usize) -> u16;
    fn read_u32(&self, off: usize) -> u32;
    fn read_u64(&self, off: usize) -> u64;
    fn write_u16(&self, off: usize, v: u16);
    fn write_u32(&self, off: usize, v: u32);
    fn write_u64(&self, off: usize, v: u64);

    /// The §2.7.13/§2.7.14 barrier at the ring's ordering points.  The
    /// default lowers to core's fence — Release → `dmb ish`, Acquire →
    /// `dmb ishld` on the pinned aarch64 toolchain. Host mocks record the
    /// fence position in the operation log.
    fn fence(&self, order: Ordering) {
        core::sync::atomic::fence(order);
    }
}

/// Queue direction: RX descriptors are device-writable (WRITE on both
/// chain members), TX descriptors are device-read (neither) — the
/// ethervirtio.c ring semantics re-expressed in the index model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Rx,
    Tx,
}

/// A retired used-ring buffer: the owning slot plus the device-written
/// byte count.  RX lengths INCLUDE the 12-byte header (the frame length is
/// `len - VIRTIO_NET_HDR_LEN`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsedBuf {
    pub slot: u16,
    pub len: u32,
}

/// The descriptor index pool: a fixed-size free stack of u16 descriptor
/// indices (allocator.rs's index/arena idiom — side-table metadata, typed
/// indices, no intrusive links in the descriptor area itself).
pub(crate) struct DescPool {
    free: [u16; MAX_QSIZE as usize],
    /// free[0..len] is the free stack (top at len-1; a fresh pool pops
    /// ascending from 0).
    len: u16,
}

impl DescPool {
    pub(crate) fn new(qsize: u16) -> DescPool {
        let mut free = [0u16; MAX_QSIZE as usize];
        // Pop order runs ascending: free[0] = qsize-1 … free[qsize-1] = 0.
        let mut i = 0u16;
        while i < qsize {
            free[(qsize - 1 - i) as usize] = i;
            i += 1;
        }
        DescPool { free, len: qsize }
    }

    pub(crate) fn alloc(&mut self) -> Option<u16> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        Some(self.free[self.len as usize])
    }

    /// Recycle an index. Live net queues keep their descriptor pairs.
    #[allow(dead_code)]
    pub(crate) fn free(&mut self, idx: u16) {
        self.free[self.len as usize] = idx;
        self.len += 1;
    }
}

/// The split-virtqueue ring state machine — pure index/arena logic over
/// the RingMem volatile seam; zero MMIO knowledge, zero unsafe.
pub struct Ring<M: RingMem> {
    desc: M,
    avail: M,
    used: M,
    qsize: u16,
    dir: Dir,
    pool: DescPool,
    /// Per-slot descriptor chain head (nslots entries) — the avail
    /// pre-link table: a slot's chain head never changes, so posting is a
    /// fixed-value avail-entry write plus the idx advance.
    slot_head: [u16; MAX_SLOTS],
    /// Driver-side ownership: the slot holds a posted buffer (the C
    /// driver's `blocks[i] != nil`).
    posted: [bool; MAX_SLOTS],
    /// What we last stored to avail->idx (u16 wrap at 2^16).
    avail_idx: u16,
    /// Our used-drain position.
    last_used: u16,
    /// Used-len validation bounds (V5 — the device is untrusted input):
    /// RX queues carry (12, buffer capacity); TX (0, u32::MAX) — TX lens
    /// are informational only.
    used_len_min: u32,
    used_len_max: u32,
}

impl<M: RingMem> Ring<M> {
    /// Build the ring over three pre-carved memory regions (desc 16×qsize
    /// bytes, avail 6+2×qsize, used 6+8×qsize — §2.7's alignments are the
    /// arch side's problem).  Assembles the two-descriptor chains (header
    /// desc NEXT-flagged to the payload desc; RX both flagged WRITE, TX
    /// neither) and pre-links every avail entry to its slot's chain head.
    /// `hdr_pa` is the shared per-queue header page's physical address
    /// (its 12-byte content is never consumed by the driver — MRG_RXBUF is
    /// off, so num_buffers is always 1 — so one header per queue suffices,
    /// ethervirtio.c's shape).
    pub fn new(
        desc: M,
        avail: M,
        used: M,
        qsize: u16,
        dir: Dir,
        hdr_pa: u64,
        rx_buf_cap: u32,
    ) -> Result<Ring<M>> {
        if qsize < 2 || qsize > MAX_QSIZE || !qsize.is_power_of_two() {
            return Err("virtio: bad queue size (want a power of two in 2..=256)");
        }
        let (used_len_min, used_len_max) = match dir {
            Dir::Rx => (VIRTIO_NET_HDR_LEN as u32, rx_buf_cap),
            Dir::Tx => (0, u32::MAX),
        };
        let mut ring = Ring {
            desc,
            avail,
            used,
            qsize,
            dir,
            pool: DescPool::new(qsize),
            slot_head: [0; MAX_SLOTS],
            posted: [false; MAX_SLOTS],
            avail_idx: 0,
            last_used: 0,
            used_len_min,
            used_len_max,
        };
        // The driver wants interrupts: leave Rnointerrupt clear in
        // avail.flags (ethervirtio.c's `q->avail->flags &= ~Rnointerrupt`).
        ring.avail.write_u16(AVAIL_OFF_FLAGS, 0);
        ring.setup_chains(hdr_pa);
        Ok(ring)
    }

    /// Assemble the two-descriptor chains and pre-link the avail ring.  A
    /// fresh pool pops ascending, so slot i gets chain head 2i —
    /// ethervirtio.c's static layout, reproduced organically.
    fn setup_chains(&mut self, hdr_pa: u64) {
        let nslots = self.nslots();
        let dir_flag = match self.dir {
            Dir::Rx => DESC_F_WRITE,
            Dir::Tx => 0,
        };
        for slot in 0..nslots {
            let head = self.pool.alloc().expect("virtio: fresh pool covers 2 descriptors per slot");
            let payload =
                self.pool.alloc().expect("virtio: fresh pool covers 2 descriptors per slot");
            let hb = head as usize * DESC_STRIDE;
            self.desc.write_u64(hb + DESC_OFF_ADDR, hdr_pa);
            self.desc.write_u32(hb + DESC_OFF_LEN, VIRTIO_NET_HDR_LEN as u32);
            self.desc.write_u16(hb + DESC_OFF_FLAGS, DESC_F_NEXT | dir_flag);
            self.desc.write_u16(hb + DESC_OFF_NEXT, payload);
            let pb = payload as usize * DESC_STRIDE;
            self.desc.write_u16(pb + DESC_OFF_FLAGS, dir_flag);
            self.desc.write_u16(pb + DESC_OFF_NEXT, 0);
            self.slot_head[slot] = head;
        }
        // Avail pre-linking: every avail position permanently names its
        // slot's chain head, so posting is the fixed-value entry write
        // plus the idx advance.
        for p in 0..self.qsize {
            let slot = (p as usize) & (nslots - 1);
            self.avail.write_u16(AVAIL_OFF_RING + 2 * p as usize, self.slot_head[slot]);
        }
    }

    fn nslots(&self) -> usize {
        (self.qsize / 2) as usize
    }

    fn qmask(&self) -> u16 {
        self.qsize - 1
    }

    fn slot_mask(&self) -> u16 {
        (self.qsize >> 1) - 1
    }

    /// The queue size accepted from the device at setup.
    pub fn qsize(&self) -> u16 {
        self.qsize
    }

    /// The driver's avail position (telemetry + tests).
    pub fn avail_idx(&self) -> u16 {
        self.avail_idx
    }

    /// The driver's used-drain position (telemetry + tests).
    pub fn last_used(&self) -> u16 {
        self.last_used
    }

    /// The DEVICE's used position (the ring's used.idx, read volatile) —
    /// the ifstats line's `used=` field.  Reading it
    /// carries no ordering obligation on its own (telemetry only); the
    /// drain path's acquire fence is what content-trust requires.
    pub fn used_idx(&self) -> u16 {
        self.used.read_u16(USED_OFF_IDX)
    }

    /// The slot the next TX post would occupy, when it is free (None =
    /// the ring is full — the caller blocks until a retire frees one).
    /// Lets the TX caller bind the slot's payload buffer BEFORE posting
    /// (devether's write path copies the frame into the slot's page).
    pub fn tx_next_slot(&self) -> Option<u16> {
        if self.dir != Dir::Tx {
            return None;
        }
        let slot = (self.avail_idx & self.slot_mask()) as usize;
        if self.posted[slot] { None } else { Some(slot as u16) }
    }

    /// Post a TX frame: fill the slot's payload descriptor, then the
    /// §2.7.13 publication sequence — descriptor writes → avail-entry →
    /// fence(Release) → avail-idx store → fence(Release) → used-flags
    /// read → notify.  A full ring is a loud error, never an alias —
    /// retire used entries first.  The `Posted` return carries the notify
    /// truth so the caller's nnote accounting stays exact under
    /// suppression (the rx_replenish `Replenish` shape).
    pub fn tx_post(
        &mut self,
        payload_pa: u64,
        payload_len: u32,
        notify: &M,
        notify_off: usize,
        queue_index: u16,
    ) -> Result<Posted> {
        if self.dir != Dir::Tx {
            return Err("virtio: tx_post on an RX ring");
        }
        let slot = (self.avail_idx & self.slot_mask()) as usize;
        if self.posted[slot] {
            return Err("virtio: TX ring full — retire used entries first");
        }
        let payload = self.slot_head[slot] + 1;
        let pb = payload as usize * DESC_STRIDE;
        self.desc.write_u64(pb + DESC_OFF_ADDR, payload_pa);
        self.desc.write_u32(pb + DESC_OFF_LEN, payload_len);
        // The avail entry permanently names the slot's chain head (the
        // pre-linked value); the write is part of the §2.7.13 publication.
        let p = (self.avail_idx & self.qmask()) as usize;
        self.avail.write_u16(AVAIL_OFF_RING + 2 * p, self.slot_head[slot]);
        // §2.7.13 step 4: the device must see the descriptor table and the
        // avail ring entry before the idx update.
        self.avail.fence(Ordering::Release);
        self.avail_idx = self.avail_idx.wrapping_add(1);
        self.avail.write_u16(AVAIL_OFF_IDX, self.avail_idx);
        // §2.7.13.4.1: the idx must be visible before the suppression check.
        self.used.fence(Ordering::Release);
        let flags = self.used.read_u16(USED_OFF_FLAGS);
        let mut notified = false;
        if flags & USED_F_NO_NOTIFY == 0 {
            notify.write_u16(notify_off, queue_index);
            notified = true;
        }
        self.posted[slot] = true;
        Ok(Posted { slot: slot as u16, notified })
    }

    /// RX replenish-until-caught-up, then ONE notify (ethervirtio.c's
    /// rxproc loop): per slot — payload desc write → avail-entry →
    /// fence(Release) → idx advance; after the loop — fence(Release) →
    /// used-flags → notify.  `alloc` yields (payload_pa, capacity) for a
    /// fresh buffer FOR THE SLOT BEING POSTED (the arch side binds each
    /// slot's buffer page there), or None when the pool is empty.
    pub fn rx_replenish(
        &mut self,
        mut alloc: impl FnMut(u16) -> Option<(u64, u32)>,
        notify: &M,
        notify_off: usize,
        queue_index: u16,
    ) -> Result<Replenish> {
        if self.dir != Dir::Rx {
            return Err("virtio: rx_replenish on a TX ring");
        }
        let mut offered = 0u32;
        loop {
            let slot = (self.avail_idx & self.slot_mask()) as usize;
            if self.posted[slot] {
                break;
            }
            let Some((pa, cap)) = alloc(slot as u16) else {
                break;
            };
            let payload = self.slot_head[slot] + 1;
            let pb = payload as usize * DESC_STRIDE;
            self.desc.write_u64(pb + DESC_OFF_ADDR, pa);
            self.desc.write_u32(pb + DESC_OFF_LEN, cap);
            let p = (self.avail_idx & self.qmask()) as usize;
            self.avail.write_u16(AVAIL_OFF_RING + 2 * p, self.slot_head[slot]);
            self.avail.fence(Ordering::Release);
            self.avail_idx = self.avail_idx.wrapping_add(1);
            self.avail.write_u16(AVAIL_OFF_IDX, self.avail_idx);
            self.posted[slot] = true;
            offered += 1;
            // ethervirtio.c's replenish loop: post until caught up with the
            // device's used position, then ONE notify for the whole burst.
            if self.avail_idx == self.used.read_u16(USED_OFF_IDX) {
                break;
            }
        }
        let mut notified = false;
        if offered > 0 {
            self.used.fence(Ordering::Release);
            let flags = self.used.read_u16(USED_OFF_FLAGS);
            if flags & USED_F_NO_NOTIFY == 0 {
                notify.write_u16(notify_off, queue_index);
                notified = true;
            }
        }
        Ok(Replenish { offered, notified })
    }

    /// Drain one used-ring entry: None when caught up
    /// (last_used == used.idx); otherwise the §2.7.14 acquire side — idx
    /// read → fence(Acquire) → entry reads — then the V5 validation (id <
    /// qsize and even; len within the queue's bounds).  A failed
    /// validation is a device fault: surfaced as Err with the bogus entry
    /// consumed and the slot left posted (the caller retires the device,
    /// not the ring).
    pub fn next_used(&mut self) -> Option<Result<UsedBuf>> {
        let used_idx = self.used.read_u16(USED_OFF_IDX);
        if self.last_used == used_idx {
            return None;
        }
        // §2.7.14: the entry contents are trusted only after an acquire
        // barrier observing the idx advance.
        self.used.fence(Ordering::Acquire);
        let eoff = USED_OFF_RING + (self.last_used & self.qmask()) as usize * USED_ELEM_STRIDE;
        let id = self.used.read_u32(eoff);
        let len = self.used.read_u32(eoff + 4);
        self.last_used = self.last_used.wrapping_add(1);
        // V5: the device wrote id/len — validate before either indexes or
        // sizes anything (a device fault is a loud error, never an alias).
        if id >= u32::from(self.qsize) || id & 1 != 0 {
            return Some(Err("virtio: used-ring id out of range (device fault)"));
        }
        if len < self.used_len_min {
            return Some(Err("virtio: used-ring len below the minimum (device fault)"));
        }
        if len > self.used_len_max {
            return Some(Err("virtio: used-ring len beyond the buffer capacity (device fault)"));
        }
        // Slot recovery (ethervirtio.c): the used id is the chain head.
        let slot = ((id & u32::from(self.qmask())) >> 1) as usize;
        // Slot liveness: a duplicated used id (a lying
        // device double-completing a chain head) reaches here with the
        // slot already recovered — retiring it again would push one
        // buffer page into the caller's free stack twice, aliasing two
        // live chains onto the same page.  Loud reject in the same
        // family as the checks above; never a panic (V5 posture).
        if !self.posted[slot] {
            return Some(Err("virtio: used-ring id for an unposted slot (device fault)"));
        }
        self.posted[slot] = false;
        Some(Ok(UsedBuf { slot: slot as u16, len }))
    }
}

// ---------------------------------------------------------------------------
// The virtio-net packet header (§5.1.6)
// ---------------------------------------------------------------------------

/// The header is 12 bytes whenever VIRTIO_F_VERSION_1 is negotiated —
/// regardless of MRG_RXBUF (§5.1.6.1 + qemu's virtio_net_set_mrg_rx_bufs;
/// the 10-byte form is legacy-only).
pub const VIRTIO_NET_HDR_LEN: usize = 12;

/// The modeled header (§5.1.6.1); little-endian on the wire.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VirtioNetHdr {
    pub flags: u8,
    pub gso_type: u8,
    pub hdr_len: u16,
    pub gso_size: u16,
    pub csum_start: u16,
    pub csum_offset: u16,
    pub num_buffers: u16,
}

const _: () = assert!(core::mem::size_of::<VirtioNetHdr>() == VIRTIO_NET_HDR_LEN);

impl VirtioNetHdr {
    /// The TX header under the zero-offload mask: flags, gso_type and
    /// num_buffers zeroed (§5.1.6.2.1 — no CSUM, no GSO, no merging).
    pub fn tx() -> VirtioNetHdr {
        VirtioNetHdr::default()
    }

    /// The little-endian wire bytes (the arch side volatile-writes them
    /// into the queue's header page).
    pub fn to_le_bytes(&self) -> [u8; VIRTIO_NET_HDR_LEN] {
        let mut b = [0u8; VIRTIO_NET_HDR_LEN];
        b[0] = self.flags;
        b[1] = self.gso_type;
        b[2..4].copy_from_slice(&self.hdr_len.to_le_bytes());
        b[4..6].copy_from_slice(&self.gso_size.to_le_bytes());
        b[6..8].copy_from_slice(&self.csum_start.to_le_bytes());
        b[8..10].copy_from_slice(&self.csum_offset.to_le_bytes());
        b[10..12].copy_from_slice(&self.num_buffers.to_le_bytes());
        b
    }
}

// ---------------------------------------------------------------------------
// virtio-net — queue indices, ISR semantics, the RX
// frame-length rule, and the IRQ-accounting counters.  Pure data and
// small safe helpers — the arch side owns the volatile implementations
// and the publish-once device state.
// ---------------------------------------------------------------------------

/// §5.1.2 queue indices: queue 0 is receiveq1, queue 1 transmitq1.
/// There is no control queue because CTRL_VQ is never negotiated.
pub const VIRTIO_NET_QUEUE_RX: u16 = 0;
pub const VIRTIO_NET_QUEUE_TX: u16 = 1;

/// ISR status byte bits (§4.1.4.5): bit 0 = queue interrupt (used-ring
/// progress), bit 1 = device configuration change (virtio-net: link
/// status).  Reading the byte resets it to 0 and deasserts the interrupt
/// line — a handler's FIRST device touch is always this read.
pub const VIRTIO_ISR_QUEUE: u8 = 0x1;
pub const VIRTIO_ISR_CONFIG: u8 = 0x2;

/// `VIRTIO_NET_S_LINK_UP` (§5.1.4): bit 0 of the device-config link-status
/// le16 at offset 6.
pub const VIRTIO_NET_S_LINK_UP: u16 = 0x0001;

/// RX frame length from a used-ring length: strip the 12-byte header
/// (§5.1.6 — the used len includes it).  Callers pass a len already
/// bounds-validated by `Ring::next_used` (≥ VIRTIO_NET_HDR_LEN), so the
/// subtraction cannot underflow.
pub const fn virtio_net_frame_len(used_len: u32) -> u32 {
    used_len - VIRTIO_NET_HDR_LEN as u32
}

/// The offset WITHIN an RX payload buffer at which the delivered frame
/// begins: ZERO — the frame begins at the payload descriptor's offset 0.
/// RX buffers are posted as two-descriptor chains
/// (setup_chains/rx_replenish): a 12-byte virtio_net_hdr descriptor
/// pointing at the queue's shared header page, NEXT-chained to the
/// payload descriptor.  Per §5.1.6.3.2 the device writes the header into
/// the FIRST descriptor and the frame into the SECOND at offset 0 — the
/// descriptor boundary is a hard I/O-vector boundary (qemu's iov_from_buf
/// fills desc-1's exactly 12 bytes before touching desc-2).  The used
/// length includes the header (virtio_net_frame_len strips it), but the
/// payload buffer never contains it.
pub const fn virtio_net_frame_offset() -> usize {
    0
}

/// Per-queue IRQ accounting for `ifstats` (ethervirtio.c's nintr/nnote).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct VirtioNetCounters {
    /// Interrupts that observed work, per queue (ethervirtio.c's nintr:
    /// one per interrupt per queue with pending used entries).
    pub nintr: [u32; 2],
    /// Notifications written, per queue (ethervirtio.c's nnote).
    pub nnote: [u32; 2],
}

/// The rx_replenish outcome: how many buffers were offered and whether
/// the closing notify was written (the caller's nnote accounting input —
/// suppression stays inside the ring, the count stays exact).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Replenish {
    pub offered: u32,
    pub notified: bool,
}

/// The tx_post outcome: the slot the frame occupies plus whether the
/// notify write happened (the caller's nnote accounting input — the same
/// suppression-exactness contract as `Replenish`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Posted {
    pub slot: u16,
    pub notified: bool,
}

// ---------------------------------------------------------------------------
// virtio-blk — §5.2 feature bits, config readers and one-request queue.
// Pure index logic over the RingMem seam, as the net Ring is.  The header
// of record is Linux's uapi linux/virtio_blk.h (nixpkgs linux-headers
// 6.0), which restates the virtio 1.x §5.2 numbers; the lines cited here
// are its.
// ---------------------------------------------------------------------------

/// Feature bits (virtio_blk.h:34-49, §5.2.3). The driver uses one queue
/// and counts capacity in 512-byte sectors regardless of block size.
pub const VIRTIO_BLK_F_SIZE_MAX: u32 = 1;
pub const VIRTIO_BLK_F_SEG_MAX: u32 = 2;
pub const VIRTIO_BLK_F_RO: u32 = 5;
pub const VIRTIO_BLK_F_FLUSH: u32 = 9;
pub const VIRTIO_BLK_F_CONFIG_WCE: u32 = 11;
pub const VIRTIO_BLK_F_DISCARD: u32 = 13;

/// The virtio-blk accept mask, low window: FLUSH | CONFIG_WCE | RO |
/// DISCARD.  VERSION_1 rides the negotiation machine itself, as for the net.
pub const BLK_ACCEPT_LO: u32 = (1 << VIRTIO_BLK_F_FLUSH)
    | (1 << VIRTIO_BLK_F_CONFIG_WCE)
    | (1 << VIRTIO_BLK_F_RO)
    | (1 << VIRTIO_BLK_F_DISCARD);

pub use port::devsd::{
    BLK_MAX_SECTORS, BLK_SECTOR, BlkReq, VIRTIO_BLK_T_DISCARD, VIRTIO_BLK_T_FLUSH,
    VIRTIO_BLK_T_IN, VIRTIO_BLK_T_OUT,
};

/// The device's status byte (virtio_blk.h:198-200).
pub const VIRTIO_BLK_S_OK: u8 = 0;
pub const VIRTIO_BLK_S_IOERR: u8 = 1;
pub const VIRTIO_BLK_S_UNSUP: u8 = 2;

/// The port-layer outcome of a virtio-blk status byte: OK succeeds,
/// UNSUP stays distinct as the barrier-unsupported refusal, and IOERR or
/// any unknown status fails as an I/O error.
pub fn blk_status_result(status: u8) -> port::Result<()> {
    match status {
        VIRTIO_BLK_S_OK => Ok(()),
        VIRTIO_BLK_S_UNSUP => Err(port::devsd::EUNSUP),
        _ => Err(port::devsd::EIO),
    }
}

/// The queue index: virtio-blk without MQ has exactly one (§5.2.2).
pub const VIRTIO_BLK_QUEUE: u16 = 0;

// The request header on its page (virtio_blk.h:166-173 — type, the
// reserved word, the sector — little-endian) and the status byte after it.
const BLK_HDR_LEN: usize = 16;
const BLK_HDR_OFF_TYPE: usize = 0;
const BLK_HDR_OFF_RESERVED: usize = 4;
const BLK_HDR_OFF_SECTOR: usize = 8;
const BLK_STATUS_OFF: usize = 16;

// Device configuration offsets (virtio_blk.h:7-31, §5.2.4): every field is
// little-endian and present only under its feature bit.
const BLK_CFG_CAPACITY: usize = 0; // le64
const BLK_CFG_SIZE_MAX: usize = 8; // le32, VIRTIO_BLK_F_SIZE_MAX
const BLK_CFG_WCE: usize = 32; // u8, VIRTIO_BLK_F_CONFIG_WCE

// The one request chain's descriptor indices.
const DESC_HEADER: u16 = 0;
const DESC_DATA: u16 = 1;
const DESC_STATUS: u16 = 2;

impl FeatureMask {
    /// Is feature bit `feature` (0..31) accepted?
    pub fn has(&self, feature: u32) -> bool {
        self.lo & (1 << feature) != 0
    }
}

/// The device configuration this driver reads (§5.2.4): the capacity in
/// sectors and, under their feature bits, the largest data descriptor the
/// device takes and its writeback byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlkConfig {
    /// Capacity in 512-byte sectors (blk_size is never negotiated).
    pub capacity: u64,
    /// The largest data descriptor the device takes (F_SIZE_MAX); None
    /// when the bit is not negotiated and no bound is stated.
    pub size_max: Option<u32>,
    /// The writeback byte as the device had it (F_CONFIG_WCE); None when
    /// the bit is not negotiated.
    pub writeback: Option<u8>,
}

/// Read the device configuration AFTER negotiation (§4.1.4.3.1: a device
/// reports only the fields whose feature bits were accepted).  Every
/// field is assembled from byte reads — the status byte of the header page
/// is read the same way, and no access here is wider than a byte.
pub fn blk_read_config(cfg: &impl CommonCfg, negotiated: &FeatureMask) -> BlkConfig {
    let r32 = |at: usize| {
        let mut v = 0u32;
        for i in 0..4 {
            v |= u32::from(cfg.read8(at + i)) << (8 * i);
        }
        v
    };
    let capacity = u64::from(r32(BLK_CFG_CAPACITY)) | (u64::from(r32(BLK_CFG_CAPACITY + 4)) << 32);
    BlkConfig {
        capacity,
        size_max: negotiated.has(VIRTIO_BLK_F_SIZE_MAX).then(|| r32(BLK_CFG_SIZE_MAX)),
        writeback: negotiated.has(VIRTIO_BLK_F_CONFIG_WCE).then(|| cfg.read8(BLK_CFG_WCE)),
    }
}

/// Write the writeback byte (F_CONFIG_WCE): 0 is write-through — a write
/// the device has completed has reached the medium, and no flush follows
/// it (§5.2.6.3 makes the flush a request only a caching device needs).
pub fn blk_set_writeback(cfg: &impl CommonCfg, writeback: u8) {
    cfg.write8(BLK_CFG_WCE, writeback);
}

/// The one-request virtio-blk queue.  Descriptor 0 is the request header
/// (NEXT), 1 the data (NEXT, and WRITE for IN), 2 the one-byte status
/// (WRITE); a FLUSH chains the header straight to the status, so a
/// zero-length data descriptor is never offered.  One request is
/// outstanding at a time: the arch side's slot page is the only data
/// buffer and `#S` holds one transfer at a time per unit (devsd's
/// per-unit owner), so a second slot would have no issuer.
pub struct BlkQueue<M: RingMem> {
    desc: M,
    avail: M,
    used: M,
    /// The page holding the request header (bytes 0..16) and the status
    /// byte (byte 16; byte 17 is spare).
    hdr: M,
    qsize: u16,
    /// The outstanding request: (data byte count, whether the device
    /// writes the data) — the used-length check's input.
    outstanding: Option<(u32, bool)>,
    /// What we last stored to avail->idx (u16 wrap at 2^16).
    avail_idx: u16,
    /// Our used-drain position.
    last_used: u16,
}

impl<M: RingMem> BlkQueue<M> {
    /// Build the queue over four pre-carved ZEROED memory regions (desc
    /// 16×qsize bytes, avail 6+2×qsize, used 6+8×qsize — §2.7's alignments
    /// are the arch side's problem — and the header/status page).
    /// `hdr_pa` is that page's physical address, `data_pa` the slot page's.
    pub fn new(
        desc: M,
        avail: M,
        used: M,
        hdr: M,
        qsize: u16,
        hdr_pa: u64,
        data_pa: u64,
    ) -> Result<BlkQueue<M>> {
        if !(2..=MAX_QSIZE).contains(&qsize) || !qsize.is_power_of_two() {
            return Err("virtio: bad queue size (want a power of two in 2..=256)");
        }
        let queue = BlkQueue {
            desc,
            avail,
            used,
            hdr,
            qsize,
            outstanding: None,
            avail_idx: 0,
            last_used: 0,
        };
        let hb = DESC_HEADER as usize * DESC_STRIDE;
        queue.desc.write_u64(hb + DESC_OFF_ADDR, hdr_pa);
        queue.desc.write_u32(hb + DESC_OFF_LEN, BLK_HDR_LEN as u32);
        queue.desc.write_u16(hb + DESC_OFF_FLAGS, DESC_F_NEXT);
        queue.desc.write_u16(hb + DESC_OFF_NEXT, DESC_DATA);
        let db = DESC_DATA as usize * DESC_STRIDE;
        queue.desc.write_u64(db + DESC_OFF_ADDR, data_pa);
        queue.desc.write_u16(db + DESC_OFF_NEXT, DESC_STATUS);
        let sb = DESC_STATUS as usize * DESC_STRIDE;
        queue.desc.write_u64(sb + DESC_OFF_ADDR, hdr_pa + BLK_STATUS_OFF as u64);
        queue.desc.write_u32(sb + DESC_OFF_LEN, 1);
        queue.desc.write_u16(sb + DESC_OFF_FLAGS, DESC_F_WRITE);
        queue.desc.write_u16(sb + DESC_OFF_NEXT, 0);
        // The driver wants interrupts: leave Rnointerrupt clear in
        // avail.flags (ethervirtio.c's `q->avail->flags &= ~Rnointerrupt`).
        queue.avail.write_u16(AVAIL_OFF_FLAGS, 0);
        Ok(queue)
    }

    fn qmask(&self) -> u16 {
        self.qsize - 1
    }

    /// The queue size accepted from the device at setup.
    pub fn qsize(&self) -> u16 {
        self.qsize
    }

    /// The queue's used-drain position (telemetry + tests).
    pub fn last_used(&self) -> u16 {
        self.last_used
    }

    /// Is a request outstanding?
    pub fn is_outstanding(&self) -> bool {
        self.outstanding.is_some()
    }

    /// Post the one request: the header's bytes, the data descriptor's
    /// direction and length, then the §2.7.13 publication sequence —
    /// descriptor writes → avail-entry → fence(Release) → avail-idx store
    /// → fence(Release) → used-flags read → notify.  `data_len` is 0 for a
    /// FLUSH, 16 for a single DISCARD range, or 1..=8 whole sectors
    /// ([`BLK_MAX_SECTORS`]) for IN and OUT; the
    /// device is untrusted, but so is a caller — a bad length is a loud
    /// error before anything is published.  Returns whether the notify
    /// write happened.
    pub fn post(
        &mut self,
        req: BlkReq,
        data_len: u32,
        notify: &M,
        notify_off: usize,
    ) -> Result<bool> {
        if self.outstanding.is_some() {
            return Err("virtio-blk: a request is already outstanding");
        }
        let read = req.typ == VIRTIO_BLK_T_IN;
        let flush = req.typ == VIRTIO_BLK_T_FLUSH;
        let discard = req.typ == VIRTIO_BLK_T_DISCARD;
        if !read && !flush && !discard && req.typ != VIRTIO_BLK_T_OUT {
            return Err("virtio-blk: unknown request type");
        }
        if flush != (data_len == 0) {
            return Err("virtio-blk: only a FLUSH carries no data");
        }
        if discard {
            if data_len != 16 {
                return Err("virtio-blk: a DISCARD carries one discard descriptor");
            }
        } else if !data_len.is_multiple_of(BLK_SECTOR) || data_len > BLK_MAX_SECTORS * BLK_SECTOR {
            return Err("virtio-blk: a request carries 1..=8 whole sectors");
        }
        // Mark the request outstanding BEFORE the device can see it: a
        // fast completion (a discard or flush under load) may reach the
        // IRQ handler the moment `avail.idx` is stored, and `reap` must
        // never meet a used entry with no outstanding request.
        self.outstanding = Some((data_len, read));
        let hb = DESC_HEADER as usize * DESC_STRIDE;
        self.desc.write_u16(hb + DESC_OFF_NEXT, if flush { DESC_STATUS } else { DESC_DATA });
        if !flush {
            let db = DESC_DATA as usize * DESC_STRIDE;
            self.desc.write_u32(db + DESC_OFF_LEN, data_len);
            self.desc
                .write_u16(db + DESC_OFF_FLAGS, DESC_F_NEXT | if read { DESC_F_WRITE } else { 0 });
        }
        self.hdr.write_u32(BLK_HDR_OFF_TYPE, req.typ);
        self.hdr.write_u32(BLK_HDR_OFF_RESERVED, 0);
        self.hdr.write_u64(BLK_HDR_OFF_SECTOR, req.sector);
        // The status sentinel (16 bits: the byte and its spare): a
        // completion the device wrote nothing into cannot read as OK.
        self.hdr.write_u16(BLK_STATUS_OFF, 0xFFFF);
        // The avail entry names the chain's head.
        let p = (self.avail_idx & self.qmask()) as usize;
        self.avail.write_u16(AVAIL_OFF_RING + 2 * p, DESC_HEADER);
        // §2.7.13 step 4: the device must see the descriptor table, the
        // header and the avail ring entry before the idx update.
        self.avail.fence(Ordering::Release);
        self.avail_idx = self.avail_idx.wrapping_add(1);
        self.avail.write_u16(AVAIL_OFF_IDX, self.avail_idx);
        // §2.7.13.4.1: the idx must be visible before the suppression check.
        self.used.fence(Ordering::Release);
        let flags = self.used.read_u16(USED_OFF_FLAGS);
        let mut notified = false;
        if flags & USED_F_NO_NOTIFY == 0 {
            notify.write_u16(notify_off, VIRTIO_BLK_QUEUE);
            notified = true;
        }
        Ok(notified)
    }

    /// Retire the request once the device has used it: None while a used
    /// entry has not arrived (and when nothing is outstanding); otherwise
    /// the §2.7.14 acquire side — fence(Acquire), THEN the used-idx read
    /// and the entry reads — then the V5 validation and the status byte.
    /// The barrier comes before the idx read, not between it and the
    /// entry: the caller has just read the device's ISR byte, and the
    /// device wrote the entry and the idx before that byte.  Without the
    /// barrier a weakly ordered CPU (aarch64) may perform the idx load
    /// before the load that saw the ISR, read the old idx, answer "nothing
    /// used" — and the waiter sleeps on for an interrupt that already
    /// came (Linux's virtio_ring: "only get used array entries after they
    /// have been exposed by host").  On x86 every load is ordered after
    /// the one before it, and the fence is the compiler's alone.
    /// The entry must name the chain's head, and its length is the status
    /// byte alone or, for IN, the data and the status (devices report
    /// either).  A failed validation is a device fault: Err with the entry
    /// consumed and nothing outstanding (the caller retires the device,
    /// not the ring).
    pub fn reap(&mut self) -> Option<Result<u8>> {
        self.used.fence(Ordering::Acquire);
        let used_idx = self.used.read_u16(USED_OFF_IDX);
        if self.last_used == used_idx {
            return None;
        }
        let eoff = USED_OFF_RING + (self.last_used & self.qmask()) as usize * USED_ELEM_STRIDE;
        let id = self.used.read_u32(eoff);
        let len = self.used.read_u32(eoff + 4);
        self.last_used = self.last_used.wrapping_add(1);
        let Some((data_len, read)) = self.outstanding else {
            return Some(Err(
                "virtio-blk: used-ring entry with no request outstanding (device fault)",
            ));
        };
        self.outstanding = None;
        if id != u32::from(DESC_HEADER) {
            return Some(Err(
                "virtio-blk: used-ring id is not the request's chain head (device fault)",
            ));
        }
        if len != 1 && !(read && len == data_len + 1) {
            return Some(Err(
                "virtio-blk: used-ring len is neither the status byte nor the data and it (device fault)",
            ));
        }
        Some(Ok((self.hdr.read_u16(BLK_STATUS_OFF) & 0xFF) as u8))
    }
}

// ---------------------------------------------------------------------------
// virtio-gpu:
// the §5.7 feature bits, the one synchronous controlq (`GpuQueue`), and
// the backend that adapts it to `port::devgpu::GpuBackend`.  Pure index
// logic over the RingMem seam, as the net Ring and BlkQueue are; the
// request/response DMA pages and the 2D scanout buffer are the arch
// side's, behind the two narrow seams below.
// ---------------------------------------------------------------------------

/// `VIRTIO_GPU_F_VIRGL` (bit 0): 3D contexts and the Venus capset.
pub const VIRTIO_GPU_F_VIRGL: u32 = 0;
/// `VIRTIO_GPU_F_RESOURCE_BLOB` (bit 3): blob resources and the
/// host-visible staging memory Venus needs.
pub const VIRTIO_GPU_F_RESOURCE_BLOB: u32 = 3;
/// `VIRTIO_GPU_F_CONTEXT_INIT` (bit 4): `CTX_CREATE`'s context-init word.
pub const VIRTIO_GPU_F_CONTEXT_INIT: u32 = 4;

/// The Venus accept mask: exactly VIRGL | RESOURCE_BLOB | CONTEXT_INIT.
/// A software `virtio-gpu-pci` offers none of them; the bind then keeps
/// the 2D scanout path and never constructs a Venus context.
pub const GPU_ACCEPT_LO: u32 = (1 << VIRTIO_GPU_F_VIRGL)
    | (1 << VIRTIO_GPU_F_RESOURCE_BLOB)
    | (1 << VIRTIO_GPU_F_CONTEXT_INIT);

/// The control queue's index (§5.7.2: queue 0).
pub const VIRTIO_GPU_QUEUE_CONTROL: u16 = 0;
pub const VIRTIO_GPU_EVENT_DISPLAY: u32 = 1;
pub const GPU_CFG_EVENTS_READ: usize = 0;
pub const GPU_CFG_EVENTS_CLEAR: usize = 4;

/// Whether the device has an unacknowledged display event.
pub fn display_event_pending(cfg: &impl CommonCfg) -> bool {
    cfg.read32(GPU_CFG_EVENTS_READ) & VIRTIO_GPU_EVENT_DISPLAY != 0
}

/// Acknowledge a pending display event and report whether a query is due.
pub fn take_display_event(cfg: &impl CommonCfg, force: bool) -> bool {
    let pending = display_event_pending(cfg);
    if pending {
        cfg.write32(GPU_CFG_EVENTS_CLEAR, VIRTIO_GPU_EVENT_DISPLAY);
    }
    force || pending
}

/// The GPU accept mask through the one §3.1.1 machine.
pub fn negotiate_gpu(cfg: &impl CommonCfg) -> Result<FeatureMask> {
    negotiate_with(cfg, FeatureMask { lo: GPU_ACCEPT_LO, hi: 0 })
}

impl FeatureMask {
    /// Whether every Venus bit was accepted.
    pub fn venus(&self) -> bool {
        self.lo & GPU_ACCEPT_LO == GPU_ACCEPT_LO
    }
}

/// The queue's descriptor layout: every request page first, the response
/// page last.  `GpuQueue::new` fixes it for the queue's life.
const GPU_PAGE: usize = 4096;
const DESC_REQ0: u16 = 0;

/// A synchronous controlq request.  The chain is one descriptor a request
/// page (NEXT-chained) and the response page last (WRITE); one request is
/// outstanding at a time, as `BlkQueue`'s is.  The avail ring asks the
/// device not to raise the queue interrupt (NO_INTERRUPT): the GPU bind
/// polls, so no ISR handler drains a used entry this queue is waiting
/// for.
pub struct GpuQueue<M: RingMem> {
    desc: M,
    avail: M,
    used: M,
    /// The request buffer's pages and their physical addresses.
    request: Vec<(M, u64)>,
    /// The response page and its physical address.
    response: M,
    response_pa: u64,
    response_cap: u32,
    qsize: u16,
    /// The outstanding response capacity (None when idle).
    outstanding: Option<u32>,
    avail_idx: u16,
    last_used: u16,
}

impl<M: RingMem> GpuQueue<M> {
    /// Build the queue over the ring's three memory regions, the request
    /// pages and the response page.  Every region is pre-carved ZEROED
    /// memory (§2.7's alignments are the arch side's problem); the
    /// response page must hold at least [`port::devgpu::CTRL_HDR_LEN`]
    /// bytes.
    pub fn new(
        desc: M,
        avail: M,
        used: M,
        request: Vec<(M, u64)>,
        response: M,
        response_pa: u64,
        response_cap: u32,
        qsize: u16,
    ) -> Result<GpuQueue<M>> {
        if !(2..=MAX_QSIZE).contains(&qsize) || !qsize.is_power_of_two() {
            return Err("virtio-gpu: bad queue size (want a power of two in 2..=256)");
        }
        if request.is_empty() {
            return Err("virtio-gpu: no request buffer pages");
        }
        // One descriptor a request page plus the response descriptor must
        // fit the table.
        if request.len().saturating_add(1) > usize::from(qsize) {
            return Err("virtio-gpu: request buffer pages exceed the descriptor table");
        }
        if response_cap < port::devgpu::CTRL_HDR_LEN as u32 || response_cap as usize > GPU_PAGE {
            return Err("virtio-gpu: response cap outside one page");
        }
        let queue = GpuQueue {
            desc,
            avail,
            used,
            request,
            response,
            response_pa,
            response_cap,
            qsize,
            outstanding: None,
            avail_idx: 0,
            last_used: 0,
        };
        // The driver wants no used-ring interrupt: the GPU issue path
        // polls the used ring (the synchronous controlq).
        queue.avail.write_u16(AVAIL_OFF_FLAGS, 1);
        Ok(queue)
    }

    fn qmask(&self) -> u16 {
        self.qsize - 1
    }

    /// The queue size accepted from the device at setup.
    pub fn qsize(&self) -> u16 {
        self.qsize
    }

    /// The request buffer's total capacity, bytes.
    pub fn request_capacity(&self) -> usize {
        self.request.len() * GPU_PAGE
    }

    /// The queue's used-drain position (telemetry + tests).
    pub fn last_used(&self) -> u16 {
        self.last_used
    }

    /// Is a request outstanding?
    pub fn is_outstanding(&self) -> bool {
        self.outstanding.is_some()
    }

    /// Post one request, then publish the §2.7.13 sequence — descriptor
    /// writes → avail-entry → fence(Release) → avail-idx store →
    /// fence(Release) → used-flags read → notify.  `response_cap` is the
    /// most the device may write into the response page for this command
    /// (the caller knows the reply's shape).  Returns whether the notify
    /// write happened.
    pub fn post(
        &mut self,
        request: &[u8],
        response_cap: u32,
        notify: &M,
        notify_off: usize,
    ) -> Result<bool> {
        if self.outstanding.is_some() {
            return Err("virtio-gpu: a control request is already outstanding");
        }
        if request.len() < port::devgpu::CTRL_HDR_LEN || request.len() > self.request_capacity() {
            return Err("virtio-gpu: request outside the request buffer");
        }
        if response_cap < port::devgpu::CTRL_HDR_LEN as u32 || response_cap > self.response_cap {
            return Err("virtio-gpu: response cap outside the response buffer");
        }
        let pages = request.len().div_ceil(GPU_PAGE);
        for (index, page) in self.request.iter().take(pages).enumerate() {
            let at = index * GPU_PAGE;
            let len = core::cmp::min(GPU_PAGE, request.len() - at);
            write_region_bytes(&page.0, 0, &request[at..at + len]);
        }
        for index in 0..pages {
            let at = index * GPU_PAGE;
            let len = core::cmp::min(GPU_PAGE, request.len() - at) as u32;
            // Re-link the chain each post: the last request descriptor
            // points at the response page.
            let next = if index + 1 < pages { index as u16 + 1 } else { pages as u16 };
            let d = (DESC_REQ0 as usize + index) * DESC_STRIDE;
            self.desc.write_u64(d + DESC_OFF_ADDR, self.request[index].1);
            self.desc.write_u32(d + DESC_OFF_LEN, len);
            self.desc.write_u16(d + DESC_OFF_FLAGS, DESC_F_NEXT);
            self.desc.write_u16(d + DESC_OFF_NEXT, next);
        }
        let rsp = pages * DESC_STRIDE;
        self.desc.write_u64(rsp + DESC_OFF_ADDR, self.response_pa);
        self.desc.write_u32(rsp + DESC_OFF_LEN, response_cap);
        self.desc.write_u16(rsp + DESC_OFF_FLAGS, DESC_F_WRITE);
        self.desc.write_u16(rsp + DESC_OFF_NEXT, 0);
        // The avail entry names the chain's head.
        let p = (self.avail_idx & self.qmask()) as usize;
        self.avail.write_u16(AVAIL_OFF_RING + 2 * p, DESC_REQ0);
        // §2.7.13 step 4: the device must see the descriptor table and the
        // avail ring entry before the idx update.
        self.avail.fence(Ordering::Release);
        self.avail_idx = self.avail_idx.wrapping_add(1);
        self.avail.write_u16(AVAIL_OFF_IDX, self.avail_idx);
        // §2.7.13.4.1: the idx must be visible before the suppression check.
        self.used.fence(Ordering::Release);
        let flags = self.used.read_u16(USED_OFF_FLAGS);
        let mut notified = false;
        if flags & USED_F_NO_NOTIFY == 0 {
            notify.write_u16(notify_off, VIRTIO_GPU_QUEUE_CONTROL);
            notified = true;
        }
        self.outstanding = Some(response_cap);
        Ok(notified)
    }

    /// Retire the response once the device has used it: None while no used
    /// entry arrived; otherwise the §2.7.14 acquire side — the fence
    /// BEFORE the used-idx read (the caller has just polled), then the
    /// entry's id and length validated against the one outstanding
    /// response.  A failed validation is a device fault: Err with the
    /// entry consumed and nothing outstanding.
    pub fn reap(&mut self) -> Option<Result<Vec<u8>>> {
        self.used.fence(Ordering::Acquire);
        let used_idx = self.used.read_u16(USED_OFF_IDX);
        if self.last_used == used_idx {
            return None;
        }
        let eoff = USED_OFF_RING + (self.last_used & self.qmask()) as usize * USED_ELEM_STRIDE;
        let id = self.used.read_u32(eoff);
        let len = self.used.read_u32(eoff + 4);
        self.last_used = self.last_used.wrapping_add(1);
        let Some(cap) = self.outstanding else {
            return Some(Err(
                "virtio-gpu: used-ring entry with no request outstanding (device fault)",
            ));
        };
        self.outstanding = None;
        if id != u32::from(DESC_REQ0) {
            return Some(Err(
                "virtio-gpu: used-ring id is not the request's chain head (device fault)",
            ));
        }
        if len < port::devgpu::CTRL_HDR_LEN as u32 || len > cap {
            return Some(Err(
                "virtio-gpu: used-ring len outside the response buffer (device fault)",
            ));
        }
        let mut reply = alloc::vec![0u8; len as usize];
        read_region_bytes(&self.response, 0, &mut reply);
        Some(Ok(reply))
    }
}

// ---------------------------------------------------------------------------
// Byte views over a RingMem region — the packet copies.  RingMem speaks
// 16/32/64-bit words only, so a byte is a width-matched read-modify-write
// and a run is copied in the widest aligned pieces.
// ---------------------------------------------------------------------------

fn read_region_byte(m: &impl RingMem, off: usize) -> u8 {
    let word = m.read_u16(off & !1);
    (word >> (8 * (off & 1))) as u8
}

fn write_region_byte(m: &impl RingMem, off: usize, value: u8) {
    let aligned = off & !1;
    let shift = 8 * (off & 1);
    let word = m.read_u16(aligned);
    let mask = !(0xFFu16 << shift);
    m.write_u16(aligned, (word & mask) | (u16::from(value) << shift));
}

fn read_region_bytes(m: &impl RingMem, off: usize, out: &mut [u8]) {
    let mut at = 0usize;
    while at < out.len() {
        let o = off + at;
        if o.is_multiple_of(4) && out.len() - at >= 4 {
            out[at..at + 4].copy_from_slice(&m.read_u32(o).to_le_bytes());
            at += 4;
        } else if o.is_multiple_of(2) && out.len() - at >= 2 {
            out[at..at + 2].copy_from_slice(&m.read_u16(o).to_le_bytes());
            at += 2;
        } else {
            out[at] = read_region_byte(m, o);
            at += 1;
        }
    }
}

fn write_region_bytes(m: &impl RingMem, off: usize, bytes: &[u8]) {
    let mut at = 0usize;
    while at < bytes.len() {
        let o = off + at;
        if o.is_multiple_of(4) && bytes.len() - at >= 4 {
            let word = u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4"));
            m.write_u32(o, word);
            at += 4;
        } else if o.is_multiple_of(2) && bytes.len() - at >= 2 {
            let word = u16::from_le_bytes(bytes[at..at + 2].try_into().expect("2"));
            m.write_u16(o, word);
            at += 2;
        } else {
            write_region_byte(m, o, bytes[at]);
            at += 1;
        }
    }
}

/// The 2D scanout's machine memory: a list of DMA-visible pages (the
/// `RESOURCE_ATTACH_BACKING` entries) plus the byte view the framebuffer
/// copy needs.  The arch side owns the pages; `port` never maps them.
pub trait GpuDma {
    /// The buffer's size in bytes.
    fn len(&self) -> usize;
    /// Copy `bytes` in at `offset`.
    fn write_bytes(&self, offset: usize, bytes: &[u8]);
    /// Copy `out.len()` bytes out at `offset`.
    fn read_bytes(&self, offset: usize, out: &mut [u8]);
    /// The backing entries, in resource-offset order.
    fn entries(&self) -> &[(u64, u32)];
}

pub fn retire_scanout<B: port::devgpu::GpuBackend + ?Sized>(
    backend: &mut B,
    resource: u32,
) -> Result<()> {
    let disabled = port::devgpu::GpuRect::new(0, 0, 0, 0);
    backend.submit_control(&port::devgpu::encode_set_scanout(0, disabled, 0, 0))?;
    backend.submit_control(&port::devgpu::encode_resource_unref(0, resource))?;
    Ok(())
}

pub fn bind_scanout_resource<B: port::devgpu::GpuBackend + ?Sized>(
    backend: &mut B,
    resource: u32,
    format: u32,
    width: u32,
    height: u32,
    entries: &[(u64, u32)],
) -> Result<()> {
    if resource == 0 || width == 0 || height == 0 {
        return Err("virtio-gpu: invalid scanout resource or size");
    }
    let create = port::devgpu::encode_resource_create_2d(0, resource, format, width, height);
    backend.submit_control(&create)?;
    let attach = port::devgpu::encode_resource_attach_backing(0, resource, entries)?;
    backend.submit_control(&attach)?;
    let rect = port::devgpu::GpuRect::new(0, 0, width, height);
    backend.submit_control(&port::devgpu::encode_set_scanout(0, rect, 0, resource))?;
    Ok(())
}

/// Monotonic microseconds for a polled wait's deadline; `None`: no clock.
pub type PollClock = fn() -> Option<u64>;

/// Reaps between two clock reads.
const POLL_CLOCK_STRIDE: u64 = 64;
/// Reaps a timed wait makes at most, should the clock stop advancing.
pub const POLL_BACKSTOP_SPINS: u64 = 1 << 32;

/// Poll `reap` until it yields or `budget_us` passes on `clock`; without a
/// clock, `fallback_spins` polls.  None when the wait runs out.
pub fn poll_deadline<T>(
    clock: PollClock,
    budget_us: u64,
    fallback_spins: u32,
    mut reap: impl FnMut() -> Option<T>,
) -> Option<T> {
    let Some(start) = clock() else {
        for _ in 0..fallback_spins {
            if let Some(done) = reap() {
                return Some(done);
            }
            core::hint::spin_loop();
        }
        return None;
    };
    for spin in 1..=POLL_BACKSTOP_SPINS {
        if let Some(done) = reap() {
            return Some(done);
        }
        if spin % POLL_CLOCK_STRIDE == 0
            && clock().is_none_or(|now| now.saturating_sub(start) >= budget_us)
        {
            return None;
        }
        core::hint::spin_loop();
    }
    None
}

/// One synchronous controlq reply's deadline (and the late-reply drain's).
pub const GPU_POLL_DEADLINE_US: u64 = 1_000_000;
/// The controlq's poll count when no clock is registered (host tests).
pub const GPU_POLL_SPINS: u32 = 2_000_000;
/// The response page's capacity: the largest command reply (16 scanout
/// modes = 24 + 384 bytes) fits with room.
pub const GPU_RESPONSE_CAP: u32 = GPU_PAGE as u32;

/// The host memory aperture's bytes, as the arch mapped the BAR the
/// shared-memory capability names: device memory the arch reaches with
/// volatile accesses — `port` never touches it itself (the [`GpuDma`]
/// arrangement, for the aperture).
pub trait Aperture {
    /// Store `bytes` at `offset`, both proven inside the aperture.
    fn store(&self, offset: usize, bytes: &[u8]);
    /// Load `out.len()` bytes from `offset` into `out`.
    fn load(&self, offset: usize, out: &mut [u8]);
}

/// The backend's aperture type for a device without host memory (or an
/// arch that does not name it): no blob can then be mapped, so
/// [`Aperture`]'s methods are never reached through it.
#[derive(Debug, Clone, Copy)]
pub struct NoAperture;

impl Aperture for NoAperture {
    fn store(&self, _offset: usize, _bytes: &[u8]) {
        unreachable!("virtio-gpu: no host memory aperture was named")
    }

    fn load(&self, _offset: usize, _out: &mut [u8]) {
        unreachable!("virtio-gpu: no host memory aperture was named")
    }
}

/// The most of an aperture either arch maps, in 4 KiB device pages: a
/// whole blob of the largest size ([`port::devgpu::MAX_BLOB_BYTES`]) fits
/// in it.  A larger aperture's tail is left unnamed — no blob is placed
/// there, and the page tables stay small.
pub const HOSTMEM_MAP_MAX: u64 = 256 * 1024 * 1024;

/// The device's host memory aperture and the blobs mapped into it: the
/// BAR the shared-memory capability names, as the arch mapped it.
struct Hostmem<A: Aperture> {
    mem: A,
    len: u64,
    /// resource id → (offset in the aperture, bytes).
    mapped: alloc::collections::BTreeMap<u32, (u64, u64)>,
}

/// The VirtIO-GPU backend: one synchronous controlq over [`GpuQueue`],
/// plus the 2D scanout the software `virtio-gpu-pci` serves, and the host
/// memory aperture a Venus device with `hostmem` maps blobs into
/// (`A`: how the arch reaches that aperture).
pub struct VirtioGpuBackend<M: RingMem, D: GpuDma, A: Aperture> {
    queue: GpuQueue<M>,
    notify: M,
    notify_off: usize,
    features: u64,
    dma: D,
    width: u32,
    height: u32,
    scanout_res: Option<u32>,
    /// The fence watermark per context (the synchronous controlq retires
    /// every fence at the response, so the watermark is the max seen).
    completed: alloc::collections::BTreeMap<u32, u64>,
    /// The header of a request whose reply missed the poll budget: the
    /// device still owns its chain until the late used entry is drained.
    in_flight: Option<Vec<u8>>,
    clock: PollClock,
    /// `None` until the arch names the aperture ([`Self::set_hostmem`]).
    hostmem: Option<Hostmem<A>>,
}

impl<M: RingMem, D: GpuDma, A: Aperture> VirtioGpuBackend<M, D, A> {
    /// Build the backend over a live queue and the scanout buffer.
    pub fn new(
        queue: GpuQueue<M>,
        notify: M,
        notify_off: usize,
        features: u64,
        dma: D,
        width: u32,
        height: u32,
    ) -> Self {
        Self {
            queue,
            notify,
            notify_off,
            features,
            dma,
            width,
            height,
            scanout_res: None,
            completed: alloc::collections::BTreeMap::new(),
            in_flight: None,
            clock: port::console::now_us,
            hostmem: None,
        }
    }

    /// Name the device's host memory aperture: `len` bytes at `mem`, the
    /// BAR the shared-memory capability names as the arch mapped it.
    /// Until it is called no blob can be made visible to the guest.
    pub fn set_hostmem(&mut self, mem: A, len: u64) {
        self.hostmem =
            (len != 0).then(|| Hostmem { mem, len, mapped: alloc::collections::BTreeMap::new() });
    }

    /// Where a `len`-byte access at `at` inside the mapped blob
    /// `resource_id` lands in the aperture: the blob must be mapped and
    /// the access must stay inside it.
    fn blob_span(&self, resource_id: u32, at: u64, len: u64) -> Result<usize> {
        let ap = self.hostmem.as_ref().ok_or("devgpu: the device has no host memory aperture")?;
        let &(offset, blob_len) =
            ap.mapped.get(&resource_id).ok_or("devgpu: blob is not mapped")?;
        at.checked_add(len)
            .filter(|end| *end <= blob_len)
            .ok_or("devgpu: blob access out of bounds")?;
        let end = offset.checked_add(at).ok_or("devgpu: blob access out of bounds")?;
        // The map proved `offset + blob_len` inside the aperture.
        usize::try_from(end).map_err(|_| "devgpu: blob access out of bounds")
    }

    /// Time the controlq waits on `clock` instead of the console's.
    pub fn with_poll_clock(mut self, clock: PollClock) -> Self {
        self.clock = clock;
        self
    }

    /// Post one control packet and return the raw reply (device error
    /// types included).  The submission is synchronous: the used ring is
    /// polled until the response page is ours again.
    fn transact(&mut self, packet: &[u8]) -> Result<Vec<u8>> {
        self.drain_late_reply()?;
        self.queue.post(packet, GPU_RESPONSE_CAP, &self.notify, self.notify_off)?;
        match self.wait_reply() {
            Some(reply) => reply,
            None => {
                let hdr_len = packet.len().min(port::devgpu::CTRL_HDR_LEN);
                self.in_flight = Some(packet[..hdr_len].to_vec());
                Err("virtio-gpu: controlq response did not arrive")
            }
        }
    }

    /// Wait for the reply of a request that missed its poll budget, while
    /// the device still owes one.  The late reply's only effect worth
    /// keeping is its fence.
    fn drain_late_reply(&mut self) -> Result<()> {
        if let Some(request) = self.in_flight.take() {
            match self.wait_reply() {
                Some(Ok(reply)) => {
                    let _ = self.reply_hdr(&request, &reply);
                }
                Some(Err(_)) => {}
                None => {
                    self.in_flight = Some(request);
                    return Err("virtio-gpu: an earlier controlq request is still in flight");
                }
            }
        }
        Ok(())
    }

    /// Poll the used ring for the outstanding reply until `GPU_POLL_DEADLINE_US`.
    fn wait_reply(&mut self) -> Option<Result<Vec<u8>>> {
        let queue = &mut self.queue;
        poll_deadline(self.clock, GPU_POLL_DEADLINE_US, GPU_POLL_SPINS, || queue.reap())
    }

    /// The reply's header, validated, with the command's own fence
    /// recorded (a `SUBMIT_3D` retires the fence it names when its
    /// response arrives).
    fn reply_hdr(&mut self, request: &[u8], reply: &[u8]) -> Result<port::devgpu::CtrlHdr> {
        let hdr = port::devgpu::decode_ctrl_hdr(reply)?;
        let req = port::devgpu::decode_ctrl_hdr(request)?;
        if req.typ == port::devgpu::VIRTIO_GPU_CMD_SUBMIT_3D && req.fence_id != 0 {
            let at = self.completed.entry(req.ctx_id).or_insert(0);
            *at = (*at).max(req.fence_id);
        }
        if hdr.flags & port::devgpu::VIRTIO_GPU_FLAG_FENCE != 0 && hdr.fence_id != 0 {
            let at = self.completed.entry(hdr.ctx_id).or_insert(0);
            *at = (*at).max(hdr.fence_id);
        }
        Ok(hdr)
    }

    /// One command whose device error types are failures (the 2D path and
    /// the `GpuBackend::submit_control` surface).
    fn command(&mut self, packet: &[u8]) -> Result<Vec<u8>> {
        let reply = self.transact(packet)?;
        let hdr = self.reply_hdr(packet, &reply)?;
        port::devgpu::response_error(hdr.typ)?;
        Ok(reply)
    }

    /// Create the 2D scanout resource, attach its backing and bind it to
    /// scanout 0.  Called once by the bind; `scanout_flush` calls it
    /// lazily too.
    pub fn bind_scanout(&mut self) -> Result<()> {
        if self.scanout_res.is_some() {
            return Ok(());
        }
        if self.width == 0 || self.height == 0 {
            return Err("virtio-gpu: no scanout size");
        }
        let valid_dma = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|px| px.checked_mul(4))
            .is_some_and(|need| need <= self.dma.len());
        if !valid_dma {
            return Err("virtio-gpu: scanout dimensions exceed DMA buffer");
        }
        // Resource 1: the scanouts' ODD ids, against the device core's
        // even ones (one resource table per device — see
        // `GpuDevice`'s `next_resource_id`).
        let res = 1u32;
        let (width, height) = (self.width, self.height);
        let entries = self.dma.entries().to_vec();
        bind_scanout_resource(
            self,
            res,
            port::devgpu::VIRTIO_GPU_FORMAT_A8B8G8R8_UNORM,
            width,
            height,
            &entries,
        )?;
        self.scanout_res = Some(res);
        Ok(())
    }

    /// The scanout's dimensions.
    pub fn scanout_dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

impl<M: RingMem, D: GpuDma, A: Aperture> port::devgpu::GpuBackend for VirtioGpuBackend<M, D, A> {
    fn features(&self) -> u64 {
        self.features
    }

    fn capset_info(&mut self, index: u32) -> Result<Option<port::devgpu::CapsetInfo>> {
        let packet = port::devgpu::encode_get_capset_info(0, index);
        let reply = self.transact(&packet)?;
        let hdr = self.reply_hdr(&packet, &reply)?;
        if hdr.typ != port::devgpu::VIRTIO_GPU_RESP_OK_CAPSET_INFO {
            return Ok(None);
        }
        port::devgpu::decode_capset_info_resp(index, &reply).map(Some)
    }

    fn submit_control(&mut self, packet: &[u8]) -> Result<Vec<u8>> {
        self.command(packet)
    }

    fn fence_completed(&mut self, ctx_id: u32, fence_id: u64) -> Result<bool> {
        Ok(self.completed.get(&ctx_id).is_some_and(|at| fence_id <= *at))
    }

    fn hostmem_size(&self) -> Option<u64> {
        self.hostmem.as_ref().map(|ap| ap.len)
    }

    fn map_blob(
        &mut self,
        resource_id: u32,
        offset: u64,
        len: u64,
    ) -> Result<port::devgpu::BlobMap> {
        let end = offset.checked_add(len).filter(|end| offset < *end);
        let fits = |ap: &Hostmem<A>| match end {
            // Whole pages: the device maps at page granularity.
            Some(end) => {
                offset.is_multiple_of(port::devgpu::BLOB_ALIGN)
                    && end <= ap.len
                    && !ap.mapped.contains_key(&resource_id)
                    && !ap.mapped.values().any(|&(at, n)| at < end && offset < at + n)
            }
            None => false,
        };
        if !self.hostmem.as_ref().is_some_and(fits) {
            return Err("devgpu: the blob does not fit in the host memory aperture");
        }
        let reply = self.command(&port::devgpu::encode_resource_map_blob(resource_id, offset))?;
        let cache = port::devgpu::decode_map_info_resp(&reply)?;
        let Some(ap) = self.hostmem.as_mut() else {
            return Err("devgpu: the device has no host memory aperture");
        };
        ap.mapped.insert(resource_id, (offset, len));
        Ok(port::devgpu::BlobMap { offset, len, cache })
    }

    fn unmap_blob(&mut self, resource_id: u32) -> Result<()> {
        let range = self
            .hostmem
            .as_mut()
            .and_then(|ap| ap.mapped.remove(&resource_id))
            .ok_or("devgpu: blob is not mapped")?;
        if let Err(e) = self.command(&port::devgpu::encode_resource_unmap_blob(resource_id)) {
            // The device may still show it: keep the record so a retry can ask again.
            if let Some(ap) = self.hostmem.as_mut() {
                ap.mapped.insert(resource_id, range);
            }
            return Err(e);
        }
        Ok(())
    }

    fn blob_write(&mut self, resource_id: u32, at: u64, bytes: &[u8]) -> Result<()> {
        let span = self.blob_span(resource_id, at, bytes.len() as u64)?;
        let Some(ap) = self.hostmem.as_ref() else {
            return Err("devgpu: the device has no host memory aperture");
        };
        ap.mem.store(span, bytes);
        Ok(())
    }

    fn blob_read(&mut self, resource_id: u32, at: u64, out: &mut [u8]) -> Result<()> {
        let span = self.blob_span(resource_id, at, out.len() as u64)?;
        let Some(ap) = self.hostmem.as_ref() else {
            return Err("devgpu: the device has no host memory aperture");
        };
        ap.mem.load(span, out);
        Ok(())
    }

    fn supports_host_blit(&self) -> bool {
        self.hostmem.is_some() && self.width != 0 && self.height != 0
    }

    fn submissions_answered(&mut self) -> Result<()> {
        self.drain_late_reply()
    }

    fn scanout_store(&mut self, x: u32, y: u32, bytes: &[u8]) -> Result<()> {
        let offset =
            port::devgpu::scanout_row_offset(self.width, self.dma.len(), x, y, bytes.len())?;
        self.dma.write_bytes(offset, bytes);
        Ok(())
    }

    fn scanout_load(&mut self, x: u32, y: u32, out: &mut [u8]) -> Result<()> {
        let offset =
            port::devgpu::scanout_row_offset(self.width, self.dma.len(), x, y, out.len())?;
        self.dma.read_bytes(offset, out);
        Ok(())
    }

    fn scanout_show(&mut self, rect: port::devgpu::GpuRect) -> Result<()> {
        self.bind_scanout()?;
        let Some(res) = self.scanout_res else {
            return Err("virtio-gpu: no scanout resource");
        };
        let offset =
            port::devgpu::scanout_rect_offset(self.width, self.height, self.dma.len(), rect)?;
        let transfer = port::devgpu::encode_transfer_to_host_2d(0, res, offset, rect);
        self.command(&transfer)?;
        let flush = port::devgpu::encode_resource_flush(0, res, rect);
        self.command(&flush).map(|_| ())
    }

    fn scanout_size(&self) -> Option<(u32, u32)> {
        (self.width != 0 && self.height != 0).then_some((self.width, self.height))
    }

    fn scanout_resource(&self) -> Option<u32> {
        self.scanout_res
    }

    fn scanout_flush(&mut self, fb: &port::devdraw::Framebuffer2D) -> Result<()> {
        self.bind_scanout()?;
        let Some(res) = self.scanout_res else {
            return Err("virtio-gpu: no scanout resource");
        };
        let w = self.width.min(fb.width());
        let h = self.height.min(fb.height());
        if w == 0 || h == 0 {
            return Ok(());
        }
        let stride = (self.width as usize)
            .checked_mul(4)
            .ok_or("virtio-gpu: scanout stride overflows")?;
        let needed = (h as usize)
            .checked_sub(1)
            .and_then(|last_y| last_y.checked_mul(stride))
            .and_then(|off| off.checked_add((w as usize).checked_mul(4)?))
            .ok_or("virtio-gpu: scanout flush bounds overflow")?;
        if needed > self.dma.len() {
            return Err("virtio-gpu: scanout flush exceeds DMA buffer");
        }
        let mut row = alloc::vec![0u8; w as usize * 4];
        for y in 0..h {
            for x in 0..w {
                let pixel = fb.pixel(x as i32, y as i32).unwrap_or(0);
                let at = x as usize * 4;
                row[at..at + 4].copy_from_slice(&pixel.to_le_bytes());
            }
            self.dma.write_bytes(y as usize * stride, &row);
        }
        let rect = port::devgpu::GpuRect::new(0, 0, w, h);
        let transfer = port::devgpu::encode_transfer_to_host_2d(0, res, 0, rect);
        self.command(&transfer)?;
        let flush = port::devgpu::encode_resource_flush(0, res, rect);
        self.command(&flush)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// virtio-input — polled event queues and evdev translation (VirtIO 1.2 §5.8).
// ---------------------------------------------------------------------------

pub const VIRTIO_INPUT_QUEUE_EVENT: u16 = 0;
pub const INPUT_EVENT_LEN: u32 = 8;

pub fn negotiate_input(cfg: &impl CommonCfg) -> Result<FeatureMask> {
    negotiate_with(cfg, FeatureMask { lo: 0, hi: 0 })
}

pub struct InputQueue<M: RingMem> {
    desc: M,
    avail: M,
    used: M,
    qsize: u16,
    posted: [bool; MAX_QSIZE as usize],
    avail_idx: u16,
    last_used: u16,
}

impl<M: RingMem> InputQueue<M> {
    pub fn new(desc: M, avail: M, used: M, qsize: u16) -> Result<Self> {
        if !(2..=MAX_QSIZE).contains(&qsize) || !qsize.is_power_of_two() {
            return Err("virtio-input: bad event queue size");
        }
        // Polled queue: suppress unused host interrupts.
        avail.write_u16(AVAIL_OFF_FLAGS, 1);
        Ok(Self {
            desc,
            avail,
            used,
            qsize,
            posted: [false; MAX_QSIZE as usize],
            avail_idx: 0,
            last_used: 0,
        })
    }

    fn post(&mut self, slot: u16, pa: u64, notify: &M, notify_off: usize) -> Result<()> {
        if slot >= self.qsize {
            return Err("virtio-input: event slot outside the queue");
        }
        let index = slot as usize;
        if self.posted[index] {
            return Err("virtio-input: event slot posted twice");
        }
        let d = index * DESC_STRIDE;
        self.desc.write_u64(d + DESC_OFF_ADDR, pa);
        self.desc.write_u32(d + DESC_OFF_LEN, INPUT_EVENT_LEN);
        self.desc.write_u16(d + DESC_OFF_FLAGS, DESC_F_WRITE);
        self.desc.write_u16(d + DESC_OFF_NEXT, 0);
        let p = (self.avail_idx & (self.qsize - 1)) as usize;
        self.avail.write_u16(AVAIL_OFF_RING + 2 * p, slot);
        self.avail.fence(Ordering::Release);
        self.avail_idx = self.avail_idx.wrapping_add(1);
        self.avail.write_u16(AVAIL_OFF_IDX, self.avail_idx);
        self.used.fence(Ordering::Release);
        if self.used.read_u16(USED_OFF_FLAGS) & USED_F_NO_NOTIFY == 0 {
            notify.write_u16(notify_off, VIRTIO_INPUT_QUEUE_EVENT);
        }
        self.posted[index] = true;
        Ok(())
    }

    fn reap(&mut self) -> Option<Result<(u16, u32)>> {
        let used_idx = self.used.read_u16(USED_OFF_IDX);
        if self.last_used == used_idx {
            return None;
        }
        self.used.fence(Ordering::Acquire);
        let at = USED_OFF_RING + (self.last_used & (self.qsize - 1)) as usize * USED_ELEM_STRIDE;
        let id = self.used.read_u32(at);
        let len = self.used.read_u32(at + 4);
        self.last_used = self.last_used.wrapping_add(1);
        if id >= u32::from(self.qsize) || len != INPUT_EVENT_LEN {
            return Some(Err("virtio-input: malformed used event"));
        }
        let slot = id as u16;
        if !self.posted[slot as usize] {
            return Some(Err("virtio-input: used event for an unposted slot"));
        }
        self.posted[slot as usize] = false;
        Some(Ok((slot, len)))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputEvent {
    pub typ: u16,
    pub code: u16,
    pub value: i32,
}

pub struct InputQueues<M: RingMem> {
    event: InputQueue<M>,
    buffers: Vec<(M, u64)>,
    notify: M,
    notify_off: usize,
}

impl<M: RingMem> InputQueues<M> {
    pub fn new(
        event: InputQueue<M>,
        buffers: Vec<(M, u64)>,
        notify: M,
        notify_off: usize,
    ) -> Result<Self> {
        if buffers.len() != usize::from(event.qsize) {
            return Err("virtio-input: event buffer count differs from queue size");
        }
        Ok(Self { event, buffers, notify, notify_off })
    }

    pub fn post_all(&mut self) -> Result<()> {
        for slot in 0..self.buffers.len() {
            let pa = self.buffers[slot].1;
            self.event.post(slot as u16, pa, &self.notify, self.notify_off)?;
        }
        Ok(())
    }

    pub fn pending(&self) -> bool {
        self.event.last_used != self.event.used.read_u16(USED_OFF_IDX)
    }

    pub fn poll(&mut self) -> Result<Option<InputEvent>> {
        let Some((slot, _)) = self.event.reap().transpose()? else {
            return Ok(None);
        };
        let (buffer, pa) = &self.buffers[usize::from(slot)];
        let event = InputEvent {
            typ: buffer.read_u16(0),
            code: buffer.read_u16(2),
            value: buffer.read_u32(4) as i32,
        };
        self.event.post(slot, *pa, &self.notify, self.notify_off)?;
        Ok(Some(event))
    }
}

pub const MOD_CTRL: u8 = 1 << 0;
pub const MOD_ALT: u8 = 1 << 1;
pub const MOD_SHIFT: u8 = 1 << 2;
pub const MOD_META: u8 = 1 << 3;

// Down-mask bit per physical modifier: L/R Ctrl, Alt, Shift, Meta.
const MODIFIER_KEYS: [u16; 8] = [29, 97, 56, 100, 42, 54, 125, 126];

#[derive(Clone, Copy, Debug, Default)]
pub struct EvdevKeymap {
    down: u8,
}

impl EvdevKeymap {
    pub const fn new() -> Self {
        Self { down: 0 }
    }

    pub fn reset(&mut self) {
        self.down = 0;
    }

    /// The modifier snapshot: bit 0 Ctrl, 1 Alt, 2 Shift, 3 Meta.
    pub fn mods(&self) -> u8 {
        (0..4).fold(0, |mods, pair| {
            if self.down & (0b11 << (2 * pair)) != 0 { mods | (1 << pair) } else { mods }
        })
    }

    pub fn map(&mut self, event: InputEvent) -> Option<char> {
        if event.typ == 0 && event.code == SYN_DROPPED {
            self.reset();
        }
        if event.typ != 1 {
            return None;
        }
        let down = event.value != 0;
        if let Some(bit) = MODIFIER_KEYS.iter().position(|&code| code == event.code) {
            match event.value {
                0 => self.down &= !(1 << bit),
                1 => self.down |= 1 << bit,
                _ => {}
            }
        }
        let mods = self.mods();
        let shift = mods & MOD_SHIFT != 0;
        let ctrl = mods & MOD_CTRL != 0;
        if !down || mods & MOD_ALT != 0 {
            return None;
        }
        let ordinary = match event.code {
            1 => '\x1b',
            14 => '\x08',
            15 => '\t',
            28 => '\n',
            57 => ' ',
            111 => '\x7f',
            2..=11 => {
                const PLAIN: &[u8; 10] = b"1234567890";
                const SHIFTED: &[u8; 10] = b"!@#$%^&*()";
                let at = usize::from(event.code - 2);
                (if shift { SHIFTED[at] } else { PLAIN[at] }) as char
            }
            16..=25 => {
                const PLAIN: &[u8; 10] = b"qwertyuiop";
                let ch = PLAIN[usize::from(event.code - 16)] as char;
                if shift { ch.to_ascii_uppercase() } else { ch }
            }
            30..=38 => {
                const PLAIN: &[u8; 9] = b"asdfghjkl";
                let ch = PLAIN[usize::from(event.code - 30)] as char;
                if shift { ch.to_ascii_uppercase() } else { ch }
            }
            46 => {
                if ctrl {
                    '\x03'
                } else if shift {
                    'C'
                } else {
                    'c'
                }
            }
            44..=50 => {
                const PLAIN: &[u8; 7] = b"zxcvbnm";
                let ch = PLAIN[usize::from(event.code - 44)] as char;
                if shift { ch.to_ascii_uppercase() } else { ch }
            }
            12 => {
                if shift {
                    '_'
                } else {
                    '-'
                }
            }
            13 => {
                if shift {
                    '+'
                } else {
                    '='
                }
            }
            26 => {
                if shift {
                    '{'
                } else {
                    '['
                }
            }
            27 => {
                if shift {
                    '}'
                } else {
                    ']'
                }
            }
            39 => {
                if shift {
                    ':'
                } else {
                    ';'
                }
            }
            40 => {
                if shift {
                    '"'
                } else {
                    '\''
                }
            }
            41 => {
                if shift {
                    '~'
                } else {
                    '`'
                }
            }
            43 => {
                if shift {
                    '|'
                } else {
                    '\\'
                }
            }
            51 => {
                if shift {
                    '<'
                } else {
                    ','
                }
            }
            52 => {
                if shift {
                    '>'
                } else {
                    '.'
                }
            }
            53 => {
                if shift {
                    '?'
                } else {
                    '/'
                }
            }
            _ => return None,
        };
        if ctrl && ordinary.is_ascii_alphabetic() {
            return Some(((ordinary as u8) & 0x1f) as char);
        }
        Some(ordinary)
    }
}

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const SYN_REPORT: u16 = 0;
const SYN_DROPPED: u16 = 3;
const REL_WHEEL: u16 = 8;
const REL_WHEEL_HI_RES: u16 = 11;
const WHEEL_UNITS: i64 = 120;
/// Detents emitted per pump round; the excess carries to later rounds.
pub const MAX_WHEEL_DETENTS: i64 = 16;
/// Saturation bound on carried detents, so draining stays within 16 rounds.
pub const MAX_WHEEL_CARRY: i64 = 16 * MAX_WHEEL_DETENTS;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TabletState {
    pub x: i32,
    pub y: i32,
    pub buttons: i32,
    moved: bool,
    wheel: i64,
    carry: i64,
    spent: i64,
    frame_coarse: i64,
    frame_hires: i64,
    frame_has_hires: bool,
}

impl TabletState {
    pub const fn new() -> Self {
        Self {
            x: 0,
            y: 0,
            buttons: 0,
            moved: false,
            wheel: 0,
            carry: 0,
            spent: 0,
            frame_coarse: 0,
            frame_hires: 0,
            frame_has_hires: false,
        }
    }

    /// Apply one event; button changes and wheel detents (at `SYN_REPORT`)
    /// emit `(x, y, buttons)` at once, motion waits for `flush_motion`.
    pub fn apply(
        &mut self,
        event: InputEvent,
        width: u32,
        height: u32,
        emit: &mut impl FnMut(i32, i32, i32),
    ) {
        let scale = |value: i32, extent: u32| {
            let value = value.clamp(0, 32767) as i64;
            ((value * i64::from(extent.saturating_sub(1)) + 16383) / 32767) as i32
        };
        let bit = match (event.typ, event.code) {
            (EV_ABS, 0) => {
                self.x = scale(event.value, width);
                self.moved = true;
                return;
            }
            (EV_ABS, 1) => {
                self.y = scale(event.value, height);
                self.moved = true;
                return;
            }
            (EV_REL, REL_WHEEL) => {
                self.frame_coarse = self.frame_coarse.saturating_add(i64::from(event.value));
                return;
            }
            (EV_REL, REL_WHEEL_HI_RES) => {
                self.frame_hires = self.frame_hires.saturating_add(i64::from(event.value));
                self.frame_has_hires = true;
                return;
            }
            (EV_SYN, SYN_REPORT) => return self.end_frame(emit),
            (EV_SYN, SYN_DROPPED) => return self.drop_frame(),
            (EV_KEY, 0x110) => 1,
            (EV_KEY, 0x111) => 4,
            (EV_KEY, 0x112) => 2,
            _ => return,
        };
        let buttons = if event.value != 0 { self.buttons | bit } else { self.buttons & !bit };
        if buttons == self.buttons {
            self.moved = true;
            return;
        }
        self.buttons = buttons;
        self.moved = false;
        emit(self.x, self.y, self.buttons);
    }

    /// Refill the per-round detent budget and emit carried detents first.
    pub fn begin_round(&mut self, emit: &mut impl FnMut(i32, i32, i32)) {
        self.spent = 0;
        self.emit_carry(emit);
    }

    /// Carried detents remain; newer events must wait to keep their order.
    pub fn wheel_pending(&self) -> bool {
        self.carry != 0
    }

    pub fn reset(&mut self) {
        self.drop_frame();
        self.wheel = 0;
    }

    pub fn flush_motion(&mut self, emit: &mut impl FnMut(i32, i32, i32)) {
        if core::mem::take(&mut self.moved) {
            emit(self.x, self.y, self.buttons);
        }
    }

    fn drop_frame(&mut self) {
        self.frame_coarse = 0;
        self.frame_hires = 0;
        self.frame_has_hires = false;
        self.carry = 0;
    }

    // Hi-res units win over coarse ticks in the same frame; residue carries.
    fn end_frame(&mut self, emit: &mut impl FnMut(i32, i32, i32)) {
        let units = if self.frame_has_hires {
            self.frame_hires
        } else {
            self.frame_coarse.saturating_mul(WHEEL_UNITS)
        };
        (self.frame_coarse, self.frame_hires, self.frame_has_hires) = (0, 0, false);
        self.wheel = self.wheel.saturating_add(units);
        let detents = self.wheel / WHEEL_UNITS;
        self.wheel -= detents * WHEEL_UNITS;
        self.carry = self.carry.saturating_add(detents).clamp(-MAX_WHEEL_CARRY, MAX_WHEEL_CARRY);
        self.emit_carry(emit);
    }

    fn emit_carry(&mut self, emit: &mut impl FnMut(i32, i32, i32)) {
        let count = self.carry.abs().min(MAX_WHEEL_DETENTS - self.spent);
        let pulse = if self.carry > 0 { 8 } else { 16 };
        for _ in 0..count {
            emit(self.x, self.y, self.buttons | pulse);
            emit(self.x, self.y, self.buttons);
            self.moved = false;
        }
        self.spent += count;
        self.carry -= count * self.carry.signum();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MouseSample {
    pub x: i32,
    pub y: i32,
    pub buttons: i32,
    pub mods: u8,
}

pub trait InputSource {
    fn next_event(&mut self) -> Result<Option<InputEvent>>;
}

impl<M: RingMem> InputSource for InputQueues<M> {
    fn next_event(&mut self) -> Result<Option<InputEvent>> {
        self.poll()
    }
}

/// Events taken from each queue per pump round.
pub const PUMP_ROUND_EVENTS: usize = 64;
const RUNE_FIFO: usize = 256;

/// The serialized keyboard+tablet pump: per round the keyboard drains
/// first, so every tablet sample carries the modifiers known at that point.
pub struct InputPump {
    pub keymap: EvdevKeymap,
    pub tablet: TabletState,
    runes: [char; RUNE_FIFO],
    head: usize,
    len: usize,
    pub dropped_runes: u64,
    width: u32,
    height: u32,
}

impl Default for InputPump {
    fn default() -> Self {
        Self::new()
    }
}

impl InputPump {
    pub const fn new() -> Self {
        Self {
            keymap: EvdevKeymap::new(),
            tablet: TabletState::new(),
            runes: ['\0'; RUNE_FIFO],
            head: 0,
            len: 0,
            dropped_runes: 0,
            width: 1024,
            height: 768,
        }
    }

    pub fn set_screen(&mut self, width: u32, height: u32) {
        (self.width, self.height) = (width, height);
    }

    pub fn runes_pending(&self) -> bool {
        self.len != 0
    }

    fn push_rune(&mut self, ch: char) {
        if self.len == RUNE_FIFO {
            self.head = (self.head + 1) % RUNE_FIFO;
            self.len -= 1;
            self.dropped_runes += 1;
        }
        self.runes[(self.head + self.len) % RUNE_FIFO] = ch;
        self.len += 1;
    }

    /// Pop whole UTF-8 runes into `out`; returns the bytes written.
    pub fn pop_utf8(&mut self, out: &mut [u8]) -> usize {
        let mut used = 0;
        while self.len != 0 {
            let mut encoded = [0u8; 4];
            let bytes = self.runes[self.head].encode_utf8(&mut encoded).as_bytes();
            if used + bytes.len() > out.len() {
                break;
            }
            out[used..used + bytes.len()].copy_from_slice(bytes);
            used += bytes.len();
            self.head = (self.head + 1) % RUNE_FIFO;
            self.len -= 1;
        }
        used
    }

    /// One bounded round: keyboard first, then the tablet.  No allocation.
    pub fn round(
        &mut self,
        keyboard: Option<&mut impl InputSource>,
        tablet: Option<&mut impl InputSource>,
        emit: &mut impl FnMut(MouseSample),
    ) -> Result<()> {
        let mut result = Ok(());
        if let Some(keyboard) = keyboard {
            for _ in 0..PUMP_ROUND_EVENTS {
                match keyboard.next_event() {
                    Ok(Some(event)) => {
                        if let Some(ch) = self.keymap.map(event) {
                            self.push_rune(ch);
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        self.keymap.reset();
                        result = Err(error);
                        break;
                    }
                }
            }
        }
        if let Some(source) = tablet {
            let mods = self.keymap.mods();
            let (width, height) = (self.width, self.height);
            let mut out = |x, y, buttons| emit(MouseSample { x, y, buttons, mods });
            self.tablet.begin_round(&mut out);
            for _ in 0..PUMP_ROUND_EVENTS {
                if self.tablet.wheel_pending() {
                    break;
                }
                match source.next_event() {
                    Ok(Some(event)) => self.tablet.apply(event, width, height, &mut out),
                    Ok(None) => break,
                    Err(error) => {
                        self.tablet.reset();
                        result = result.and(Err(error));
                        break;
                    }
                }
            }
            self.tablet.flush_motion(&mut out);
        }
        result
    }
}

pub const VIRTIO_INPUT_CFG_EV_BITS: u8 = 0x11;
const KEY_A: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputRole {
    Keyboard,
    Pointer,
    Unknown,
}

/// Classify a virtio-input device from its config-space `EV_BITS`.
pub fn input_role(cfg: &impl CommonCfg) -> InputRole {
    let select = |ev: u16| {
        cfg.write8(0, VIRTIO_INPUT_CFG_EV_BITS);
        cfg.write8(1, ev as u8);
        usize::from(cfg.read8(2))
    };
    let role = if select(EV_ABS) != 0 || select(EV_REL) != 0 {
        InputRole::Pointer
    } else if KEY_A / 8 < select(EV_KEY) && cfg.read8(8 + KEY_A / 8) & (1 << (KEY_A % 8)) != 0 {
        InputRole::Keyboard
    } else {
        InputRole::Unknown
    };
    cfg.write8(0, 0);
    cfg.write8(1, 0);
    role
}

// ---------------------------------------------------------------------------
// virtio-console — the §5.3
// multiport feature bits, the control queues (`vq 2`/`vq 3`) and the
// per-port data queues (`vq 0`/`vq 1`, `vq 4`/`vq 5`, ...), and the backend
// that adapts them to `port::devvirtioport::VirtioPortBackend`.  Pure index
// logic over the RingMem seam, as the net Ring, BlkQueue and GpuQueue are.
// ---------------------------------------------------------------------------

/// `VIRTIO_CONSOLE_F_SIZE` (bit 0): the config carries `cols`/`rows`.
pub const VIRTIO_CONSOLE_F_SIZE: u32 = 0;
/// `VIRTIO_CONSOLE_F_MULTIPORT` (bit 1): the control queues and the
/// port-id-indexed data queues exist.
pub const VIRTIO_CONSOLE_F_MULTIPORT: u32 = 1;

/// The console accept mask, low window: SIZE | MULTIPORT.  The negotiation
/// falls back to single-port when the host offers no MULTIPORT.
pub const CONSOLE_ACCEPT_LO: u32 = (1 << VIRTIO_CONSOLE_F_SIZE) | (1 << VIRTIO_CONSOLE_F_MULTIPORT);

/// Control queue indices: `vq 2` receiveq, `vq 3` transmitq (§5.3.2).
pub const VIRTIO_CONSOLE_CONTROL_RX: u16 = 2;
pub const VIRTIO_CONSOLE_CONTROL_TX: u16 = 3;

/// The bounded control-message buffer: the 8-byte header plus a 48-byte
/// sanitized port name.
pub const CONSOLE_CONTROL_BUF: u32 = 64;
/// The per-port DMA chunk (matches `devvirtioport::DMA_CHUNK_BYTES`).
pub const CONSOLE_PORT_BUF: u32 = 4096;
/// Posted buffers per control queue.
pub const CONSOLE_CONTROL_BUFFERS: usize = 8;
/// Posted buffers per port RX queue.
pub const CONSOLE_PORT_RX_BUFFERS: usize = 4;
/// Posted buffers per port TX queue.
pub const CONSOLE_PORT_TX_BUFFERS: usize = 4;

impl FeatureMask {
    /// Was `VIRTIO_CONSOLE_F_MULTIPORT` negotiated?
    pub fn multiport(&self) -> bool {
        self.lo & (1 << VIRTIO_CONSOLE_F_MULTIPORT) != 0
    }
}

/// The console's negotiation through the one §3.1.1 machine: SIZE |
/// MULTIPORT when the host offers MULTIPORT, SIZE alone otherwise (the
/// single-port device has no control queues and only `vq 0`/`vq 1`).
pub fn negotiate_console(cfg: &impl CommonCfg) -> Result<FeatureMask> {
    cfg.write32(CFG_DEVICE_FEATURE_SELECT, 0);
    let offered_lo = cfg.read32(CFG_DEVICE_FEATURE);
    let multiport = offered_lo & (1 << VIRTIO_CONSOLE_F_MULTIPORT) != 0;
    let want_lo =
        (1 << VIRTIO_CONSOLE_F_SIZE) | if multiport { 1 << VIRTIO_CONSOLE_F_MULTIPORT } else { 0 };
    negotiate_with(cfg, FeatureMask { lo: want_lo, hi: 1 })
}

/// Read the 12-byte `virtio_console_config` (`cols`, `rows`, `max_nr_ports`,
/// `emerg_wr`) through byte reads — no access here is wider than a byte.
pub fn console_read_config(cfg: &impl CommonCfg) -> (u16, u16, u32) {
    let r16 = |at: usize| u16::from(cfg.read8(at)) | (u16::from(cfg.read8(at + 1)) << 8);
    let r32 = |at: usize| {
        u32::from(cfg.read8(at))
            | (u32::from(cfg.read8(at + 1)) << 8)
            | (u32::from(cfg.read8(at + 2)) << 16)
            | (u32::from(cfg.read8(at + 3)) << 24)
    };
    (r16(0), r16(2), r32(4))
}

/// One retire from a console queue: the descriptor slot and the
/// device-written byte count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleUsed {
    pub slot: u16,
    pub len: u32,
}

/// One split-virtqueue of single-buffer descriptors.  Every slot owns one
/// pre-carved buffer for the queue's life; posting publishes the slot's
/// fixed descriptor with the Release/Acquire sequence `GpuQueue` uses.
pub struct ConsoleQueue<M: RingMem> {
    desc: M,
    avail: M,
    used: M,
    queue_index: u16,
    notify_off: usize,
    dir: Dir,
    qsize: u16,
    buffers: Vec<(M, u64)>,
    buffer_cap: u32,
    posted: Vec<bool>,
    avail_idx: u16,
    last_used: u16,
}

impl<M: RingMem> ConsoleQueue<M> {
    /// Build one queue over its three zeroed ring regions and the slot
    /// buffers (each a `(memory, physical address)` pair of `buffer_cap`
    /// bytes).  Descriptors are assembled once; posting only re-publishes.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        desc: M,
        avail: M,
        used: M,
        queue_index: u16,
        notify_off: usize,
        dir: Dir,
        qsize: u16,
        buffers: Vec<(M, u64)>,
        buffer_cap: u32,
    ) -> Result<ConsoleQueue<M>> {
        if !(2..=MAX_QSIZE).contains(&qsize) || !qsize.is_power_of_two() {
            return Err("virtio-console: bad queue size (want a power of two in 2..=256)");
        }
        if buffers.is_empty() || buffers.len() > qsize as usize {
            return Err("virtio-console: buffers do not fit the descriptor table");
        }
        if buffer_cap == 0 {
            return Err("virtio-console: zero-length queue buffers");
        }
        let queue = ConsoleQueue {
            desc,
            avail,
            used,
            queue_index,
            notify_off,
            dir,
            qsize,
            buffers,
            buffer_cap,
            posted: alloc::vec![false; qsize as usize],
            avail_idx: 0,
            last_used: 0,
        };
        let flags = match dir {
            Dir::Rx => DESC_F_WRITE,
            Dir::Tx => 0,
        };
        for (slot, &(_, pa)) in queue.buffers.iter().enumerate() {
            let d = slot * DESC_STRIDE;
            queue.desc.write_u64(d + DESC_OFF_ADDR, pa);
            queue.desc.write_u32(d + DESC_OFF_LEN, buffer_cap);
            queue.desc.write_u16(d + DESC_OFF_FLAGS, flags);
            queue.desc.write_u16(d + DESC_OFF_NEXT, 0);
        }
        // The driver wants interrupts: leave Rnointerrupt clear.
        queue.avail.write_u16(AVAIL_OFF_FLAGS, 0);
        Ok(queue)
    }

    fn qmask(&self) -> u16 {
        self.qsize - 1
    }

    /// The queue size accepted from the device at setup.
    pub fn qsize(&self) -> u16 {
        self.qsize
    }

    /// The number of posted buffers this queue can carry.
    pub fn slots(&self) -> usize {
        self.buffers.len()
    }

    /// The buffer capacity per slot.
    pub fn buffer_cap(&self) -> u32 {
        self.buffer_cap
    }

    /// The first slot not currently posted.
    pub fn free_slot(&self) -> Option<usize> {
        (0..self.buffers.len()).find(|&slot| !self.posted[slot])
    }

    /// Is any slot posted?
    pub fn posted(&self) -> usize {
        self.posted.iter().filter(|&&p| p).count()
    }

    /// Publish one slot's descriptor: descriptor writes → avail-entry →
    /// fence(Release) → avail-idx store → fence(Release) → used-flags read
    /// → notify (§2.7.13).  `len` is the buffer's byte length (the fixed
    /// capacity for RX, the chunk for TX).  Returns whether the notify
    /// write happened.
    pub fn post(&mut self, slot: usize, len: u32, notify: &M) -> Result<bool> {
        if slot >= self.buffers.len() || self.posted[slot] {
            return Err("virtio-console: posting an unposted slot");
        }
        if len == 0 || len > self.buffer_cap {
            return Err("virtio-console: post length outside the buffer");
        }
        if self.dir == Dir::Rx && len != self.buffer_cap {
            return Err("virtio-console: an RX post carries the whole buffer");
        }
        let d = slot * DESC_STRIDE;
        self.desc.write_u32(d + DESC_OFF_LEN, len);
        let p = (self.avail_idx & self.qmask()) as usize;
        self.avail.write_u16(AVAIL_OFF_RING + 2 * p, slot as u16);
        self.avail.fence(Ordering::Release);
        self.avail_idx = self.avail_idx.wrapping_add(1);
        self.avail.write_u16(AVAIL_OFF_IDX, self.avail_idx);
        self.used.fence(Ordering::Release);
        // Read the suppression flags, then kick unconditionally: the
        // console's receivers poll, and relying on the device's NO_NOTIFY
        // bit has no accounting payoff here.
        let _flags = self.used.read_u16(USED_OFF_FLAGS);
        notify.write_u16(self.notify_off, self.queue_index);
        self.posted[slot] = true;
        Ok(true)
    }

    /// Post every free slot (the initial RX publication).
    pub fn post_all(&mut self, notify: &M) -> Result<u32> {
        let mut posted = 0u32;
        for slot in 0..self.buffers.len() {
            if !self.posted[slot] {
                self.post(slot, self.buffer_cap, notify)?;
                posted += 1;
            }
        }
        Ok(posted)
    }

    /// Retire one used entry: fence(Acquire) BEFORE the used-idx read, then
    /// the entry's id/len validated against the posted slots and the buffer
    /// capacity (§2.7.14 + V5's device-is-untrusted posture).
    pub fn reap(&mut self) -> Option<Result<ConsoleUsed>> {
        self.used.fence(Ordering::Acquire);
        let used_idx = self.used.read_u16(USED_OFF_IDX);
        if self.last_used == used_idx {
            return None;
        }
        let eoff = USED_OFF_RING + (self.last_used & self.qmask()) as usize * USED_ELEM_STRIDE;
        let id = self.used.read_u32(eoff);
        let len = self.used.read_u32(eoff + 4);
        self.last_used = self.last_used.wrapping_add(1);
        if id >= u32::from(self.qsize) {
            return Some(Err("virtio-console: used-ring id out of range (device fault)"));
        }
        let slot = id as usize;
        if slot >= self.buffers.len() || !self.posted[slot] {
            return Some(Err("virtio-console: used-ring id for an unposted slot (device fault)"));
        }
        if len > self.buffer_cap {
            return Some(Err("virtio-console: used-ring len beyond the buffer (device fault)"));
        }
        self.posted[slot] = false;
        Some(Ok(ConsoleUsed { slot: slot as u16, len }))
    }

    /// Copy `len` device-written bytes out of one slot.
    pub fn read_buffer(&self, slot: usize, out: &mut [u8], len: u32) {
        let n = core::cmp::min(out.len(), len as usize);
        if let Some((mem, _)) = self.buffers.get(slot) {
            read_region_bytes(mem, 0, &mut out[..n]);
        }
    }

    /// Copy guest bytes into one TX slot.
    pub fn write_buffer(&self, slot: usize, data: &[u8]) {
        if let Some((mem, _)) = self.buffers.get(slot) {
            write_region_bytes(mem, 0, data);
        }
    }
}

/// The console device's queues: two control queues (multiport only), plus
/// one RX/TX pair per port.
pub struct ConsoleQueues<M: RingMem> {
    control_rx: Option<ConsoleQueue<M>>,
    control_tx: Option<ConsoleQueue<M>>,
    port_rx: Vec<ConsoleQueue<M>>,
    port_tx: Vec<ConsoleQueue<M>>,
    multiport: bool,
    max_ports: u32,
    cols: u16,
    rows: u16,
}

impl<M: RingMem> ConsoleQueues<M> {
    /// Assemble the queue set.  Multiport requires both control queues;
    /// single-port has neither and exactly one port.
    pub fn new(
        control_rx: Option<ConsoleQueue<M>>,
        control_tx: Option<ConsoleQueue<M>>,
        port_rx: Vec<ConsoleQueue<M>>,
        port_tx: Vec<ConsoleQueue<M>>,
        multiport: bool,
        cols: u16,
        rows: u16,
    ) -> Result<ConsoleQueues<M>> {
        if port_rx.is_empty() || port_rx.len() != port_tx.len() {
            return Err("virtio-console: port queue pairs do not match");
        }
        if port_rx.len() > port::devvirtioport::MAX_VIRTIO_PORTS {
            return Err("virtio-console: more ports than the bounded table");
        }
        if multiport != (control_rx.is_some() && control_tx.is_some()) {
            return Err("virtio-console: control queues disagree with multiport");
        }
        if !multiport && port_rx.len() != 1 {
            return Err("virtio-console: single-port mode carries exactly one port");
        }
        let max_ports = port_rx.len() as u32;
        Ok(ConsoleQueues {
            control_rx,
            control_tx,
            port_rx,
            port_tx,
            multiport,
            max_ports,
            cols,
            rows,
        })
    }

    /// Is the multiport feature live (control queues present)?
    pub fn multiport(&self) -> bool {
        self.multiport
    }

    /// The port table's size (`max_nr_ports`, capped at 8).
    pub fn max_ports(&self) -> u32 {
        self.max_ports
    }

    /// The device config's `cols`/`rows`.
    pub fn dimensions(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    /// Post every RX buffer on the control queue and every port RX queue.
    /// Call AFTER DRIVER_OK (the first notify must not precede it).
    pub fn post_initial(&mut self, notify: &M) -> Result<()> {
        if let Some(queue) = self.control_rx.as_mut() {
            queue.post_all(notify)?;
        }
        for queue in &mut self.port_rx {
            queue.post_all(notify)?;
        }
        Ok(())
    }

    /// Post every free RX slot again (a later queue restart).
    pub fn replenish(&mut self, notify: &M) -> Result<()> {
        self.post_initial(notify)
    }

    /// Send one complete control message on `vq 3`.
    pub fn send_control(&mut self, message: &[u8], notify: &M) -> Result<()> {
        let Some(queue) = self.control_tx.as_mut() else {
            return Err("virtio-console: no control TX queue (single-port)");
        };
        if queue.free_slot().is_none() {
            match queue.reap() {
                Some(Ok(_)) => {}
                Some(Err(err)) => return Err(err),
                None => {}
            }
        }
        let slot = queue.free_slot().ok_or("virtio-console: control TX ring full")?;
        if message.len() > queue.buffer_cap() as usize {
            return Err("virtio-console: control message exceeds the buffer");
        }
        queue.write_buffer(slot, message);
        queue.post(slot, message.len() as u32, notify)?;
        Ok(())
    }

    /// Take one complete control message from `vq 2`; None when the queue
    /// is empty.  The slot is re-posted after its bytes are copied.
    pub fn recv_control(&mut self, out: &mut [u8], notify: &M) -> Result<Option<usize>> {
        let Some(queue) = self.control_rx.as_mut() else {
            return Ok(None);
        };
        let Some(used) = queue.reap() else {
            return Ok(None);
        };
        let used = used?;
        if used.len as usize > out.len() {
            let _ = queue.post(used.slot as usize, queue.buffer_cap(), notify);
            return Err("virtio-console: control message exceeds the receive buffer");
        }
        queue.read_buffer(used.slot as usize, out, used.len);
        queue.post(used.slot as usize, queue.buffer_cap(), notify)?;
        Ok(Some(used.len as usize))
    }

    /// Take host bytes from one port's RX queue; 0 when none are ready.
    pub fn read_port(&mut self, port_id: u32, out: &mut [u8], notify: &M) -> Result<usize> {
        let Some(queue) = self.port_rx.get_mut(port_id as usize) else {
            return Err("virtio-console: no such port queue");
        };
        let Some(used) = queue.reap() else {
            return Ok(0);
        };
        let used = used?;
        let n = core::cmp::min(out.len(), used.len as usize);
        queue.read_buffer(used.slot as usize, out, used.len);
        queue.post(used.slot as usize, queue.buffer_cap(), notify)?;
        Ok(n)
    }

    /// Move guest bytes to one port's TX queue; the count taken is 0 when
    /// every TX slot is still in flight.
    pub fn write_port(&mut self, port_id: u32, data: &[u8], notify: &M) -> Result<usize> {
        let Some(queue) = self.port_tx.get_mut(port_id as usize) else {
            return Err("virtio-console: no such port queue");
        };
        match queue.reap() {
            Some(Ok(_)) => {}
            Some(Err(err)) => return Err(err),
            None => {}
        }
        let Some(slot) = queue.free_slot() else {
            return Ok(0);
        };
        let n = core::cmp::min(data.len(), queue.buffer_cap() as usize);
        queue.write_buffer(slot, &data[..n]);
        queue.post(slot, n as u32, notify)?;
        Ok(n)
    }

    /// The number of posted buffers on one port RX queue (telemetry).
    pub fn port_rx_posted(&self, port_id: u32) -> Option<usize> {
        self.port_rx.get(port_id as usize).map(|q| q.posted())
    }
}

/// The VirtIO-Console backend: the queue set plus the notify window, over
/// the `devvirtioport` state machine's safe seam.
pub struct VirtioConsoleBackend<M: RingMem> {
    queues: ConsoleQueues<M>,
    notify: M,
    features: u64,
    synthetic: alloc::collections::VecDeque<Vec<u8>>,
    rx_pending: [alloc::collections::VecDeque<u8>; port::devvirtioport::MAX_VIRTIO_PORTS],
}

impl<M: RingMem> VirtioConsoleBackend<M> {
    /// Build the backend over live queues and the notify window.  In
    /// single-port mode the state machine is told about port 0 and its
    /// `cc` name with two synthetic control messages (the host has no
    /// control queue to announce them on).
    pub fn new(queues: ConsoleQueues<M>, notify: M, features: u64) -> Self {
        let mut synthetic = alloc::collections::VecDeque::new();
        if !queues.multiport() {
            synthetic.push_back(port::devvirtioport::encode_control(
                port::devvirtioport::ConsoleControlHdr {
                    id: 0,
                    event: port::devvirtioport::VIRTIO_CONSOLE_DEVICE_ADD,
                    value: 0,
                },
                &[],
            ));
            synthetic.push_back(port::devvirtioport::encode_control(
                port::devvirtioport::ConsoleControlHdr {
                    id: 0,
                    event: port::devvirtioport::VIRTIO_CONSOLE_PORT_NAME,
                    value: 0,
                },
                port::devvirtioport::CC_ALIAS_NAME.as_bytes(),
            ));
        }
        VirtioConsoleBackend {
            queues,
            notify,
            features,
            synthetic,
            rx_pending: core::array::from_fn(|_| alloc::collections::VecDeque::new()),
        }
    }

    /// The negotiated feature bits.
    pub fn features(&self) -> u64 {
        self.features
    }

    /// The queues (telemetry).
    pub fn queues(&self) -> &ConsoleQueues<M> {
        &self.queues
    }

    /// Is multiport live?
    pub fn multiport(&self) -> bool {
        self.queues.multiport()
    }
}

impl<M: RingMem> port::devvirtioport::VirtioPortBackend for VirtioConsoleBackend<M> {
    fn send_control(
        &mut self,
        hdr: port::devvirtioport::ConsoleControlHdr,
        payload: &[u8],
    ) -> Result<()> {
        if !self.queues.multiport() {
            return Ok(());
        }
        let message = port::devvirtioport::encode_control(hdr, payload);
        self.queues.send_control(&message, &self.notify)
    }

    fn write_port(&mut self, port_id: u32, data: &[u8]) -> Result<usize> {
        self.queues.write_port(port_id, data, &self.notify)
    }

    fn read_port(&mut self, port_id: u32, buf: &mut [u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let idx = port_id as usize;
        if idx >= self.rx_pending.len() {
            return Err("virtio-console: no such port queue");
        }
        if !self.rx_pending[idx].is_empty() {
            let n = core::cmp::min(buf.len(), self.rx_pending[idx].len());
            for (slot, byte) in buf[..n].iter_mut().zip(self.rx_pending[idx].drain(..n)) {
                *slot = byte;
            }
            return Ok(n);
        }
        if buf.len() >= CONSOLE_PORT_BUF as usize {
            return self.queues.read_port(port_id, buf, &self.notify);
        }
        let mut stage = [0u8; CONSOLE_PORT_BUF as usize];
        let total = self.queues.read_port(port_id, &mut stage, &self.notify)?;
        if total == 0 {
            return Ok(0);
        }
        let take = core::cmp::min(buf.len(), total);
        buf[..take].copy_from_slice(&stage[..take]);
        if take < total {
            self.rx_pending[idx].extend(&stage[take..total]);
        }
        Ok(take)
    }

    fn recv_control(&mut self, buf: &mut [u8]) -> Result<Option<usize>> {
        if let Some(message) = self.synthetic.pop_front() {
            if message.len() > buf.len() {
                return Err("virtio-console: synthetic control message too large");
            }
            buf[..message.len()].copy_from_slice(&message);
            return Ok(Some(message.len()));
        }
        self.queues.recv_control(buf, &self.notify)
    }
}

// ---------------------------------------------------------------------------
// virtio-sound — the VirtIO 1.2 sound
// device (device id 25, PCI 1af4:1059), the control/event/TX/RX queues and
// the backend that adapts them to `port::devaudio::AudioDmaBackend`.  The
// wire structures are Linux's uapi `linux/virtio_snd.h` (virtio 1.2 §5.14);
// every field is little-endian.
// ---------------------------------------------------------------------------

/// `VIRTIO_SND_F_CTLS` (bit 0): control elements exist.
pub const VIRTIO_SND_F_CTLS: u32 = 0;

/// The sound accept mask: VERSION_1 only.  Control elements are not
/// implemented, so CTLS is never accepted.
pub const SOUND_ACCEPT_LO: u32 = 0;

/// Device virtqueue indices (§5.14.2).
pub const VIRTIO_SND_QUEUE_CONTROL: u16 = 0;
pub const VIRTIO_SND_QUEUE_EVENT: u16 = 1;
pub const VIRTIO_SND_QUEUE_TX: u16 = 2;
pub const VIRTIO_SND_QUEUE_RX: u16 = 3;

/// PCM control request types.
pub const VIRTIO_SND_R_PCM_INFO: u32 = 0x0100;
pub const VIRTIO_SND_R_PCM_SET_PARAMS: u32 = 0x0101;
pub const VIRTIO_SND_R_PCM_PREPARE: u32 = 0x0102;
pub const VIRTIO_SND_R_PCM_RELEASE: u32 = 0x0103;
pub const VIRTIO_SND_R_PCM_START: u32 = 0x0104;
pub const VIRTIO_SND_R_PCM_STOP: u32 = 0x0105;

/// Common status codes.
pub const VIRTIO_SND_S_OK: u32 = 0x8000;
pub const VIRTIO_SND_S_BAD_MSG: u32 = 0x8001;
pub const VIRTIO_SND_S_NOT_SUPP: u32 = 0x8002;
pub const VIRTIO_SND_S_IO_ERR: u32 = 0x8003;

/// Event codes.
pub const VIRTIO_SND_EVT_PCM_PERIOD_ELAPSED: u32 = 0x1100;
pub const VIRTIO_SND_EVT_PCM_XRUN: u32 = 0x1101;

/// Dataflow directions.
pub const VIRTIO_SND_D_OUTPUT: u8 = 0;
pub const VIRTIO_SND_D_INPUT: u8 = 1;

/// Sample formats this driver maps (`#A` serves 16- and 24-bit PCM).
pub const VIRTIO_SND_PCM_FMT_S16: u8 = 5;
/// 24-bit samples in three bytes.
pub const VIRTIO_SND_PCM_FMT_S24_3: u8 = 11;

/// Frame rates this driver maps.
pub const VIRTIO_SND_PCM_RATE_8000: u8 = 1;
pub const VIRTIO_SND_PCM_RATE_11025: u8 = 2;
pub const VIRTIO_SND_PCM_RATE_16000: u8 = 3;
pub const VIRTIO_SND_PCM_RATE_22050: u8 = 4;
pub const VIRTIO_SND_PCM_RATE_32000: u8 = 5;
pub const VIRTIO_SND_PCM_RATE_44100: u8 = 6;
pub const VIRTIO_SND_PCM_RATE_48000: u8 = 7;
pub const VIRTIO_SND_PCM_RATE_64000: u8 = 8;
pub const VIRTIO_SND_PCM_RATE_88200: u8 = 9;
pub const VIRTIO_SND_PCM_RATE_96000: u8 = 10;
pub const VIRTIO_SND_PCM_RATE_176400: u8 = 11;
pub const VIRTIO_SND_PCM_RATE_192000: u8 = 12;

/// Wire lengths.
pub const SOUND_HDR_LEN: usize = 4;
pub const SOUND_QUERY_INFO_LEN: usize = 16;
pub const SOUND_PCM_HDR_LEN: usize = 8;
pub const SOUND_PCM_INFO_LEN: usize = 32;
pub const SOUND_PCM_SET_PARAMS_LEN: usize = 24;
pub const SOUND_PCM_XFER_LEN: usize = 4;
pub const SOUND_PCM_STATUS_LEN: usize = 8;
pub const SOUND_EVENT_LEN: usize = 8;

/// The bounded control request/response page.
pub const SOUND_CONTROL_BUF: u32 = 4096;
/// One PCM data page per queue slot.
pub const SOUND_PCM_BUF: u32 = 4096;
/// Posted event buffers per event queue.
pub const SOUND_EVENT_BUFFERS: usize = 8;
/// PCM queue slots per direction (each slot is three descriptors).
pub const SOUND_PCM_BUFFERS: usize = 4;
/// One control reply's deadline: PREPARE opens the host voice synchronously.
pub const SOUND_CONTROL_DEADLINE_US: u64 = 2_000_000;
/// One PCM transfer's deadline: the device returns it at the backend's pace.
pub const SOUND_PCM_DEADLINE_US: u64 = 500_000;
/// The poll count for either wait when no clock is registered (host tests).
pub const SOUND_POLL_SPINS: u32 = 2_000_000;

/// SET_PARAMS, PREPARE and START.
const CONFIGURE_STEPS: usize = 3;

/// Poll `reap` until `budget_us` on `clock`; None when the wait runs out.
fn sound_poll<T>(clock: PollClock, budget_us: u64, reap: impl FnMut() -> Option<T>) -> Option<T> {
    poll_deadline(clock, budget_us, SOUND_POLL_SPINS, reap)
}

/// `virtio_snd_config` (§5.14.4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SoundConfig {
    pub jacks: u32,
    pub streams: u32,
    pub chmaps: u32,
    pub controls: u32,
}

/// Read the sound device config through byte reads (no access wider than
/// a byte — the PCI device-config seam's discipline).
pub fn sound_read_config(cfg: &impl CommonCfg) -> SoundConfig {
    let r32 = |at: usize| {
        u32::from(cfg.read8(at))
            | (u32::from(cfg.read8(at + 1)) << 8)
            | (u32::from(cfg.read8(at + 2)) << 16)
            | (u32::from(cfg.read8(at + 3)) << 24)
    };
    SoundConfig { jacks: r32(0), streams: r32(4), chmaps: r32(8), controls: r32(12) }
}

/// The sound negotiation through the one §3.1.1 machine.
pub fn negotiate_sound(cfg: &impl CommonCfg) -> Result<FeatureMask> {
    negotiate_with(cfg, FeatureMask { lo: SOUND_ACCEPT_LO, hi: 0 })
}

/// A common control header.
pub fn encode_sound_hdr(code: u32) -> [u8; SOUND_HDR_LEN] {
    code.to_le_bytes()
}

/// `virtio_snd_query_info` (PCM_INFO).
pub fn encode_sound_query_info(
    code: u32,
    start_id: u32,
    count: u32,
    size: u32,
) -> [u8; SOUND_QUERY_INFO_LEN] {
    let mut out = [0u8; SOUND_QUERY_INFO_LEN];
    out[0..4].copy_from_slice(&code.to_le_bytes());
    out[4..8].copy_from_slice(&start_id.to_le_bytes());
    out[8..12].copy_from_slice(&count.to_le_bytes());
    out[12..16].copy_from_slice(&size.to_le_bytes());
    out
}

/// A `virtio_snd_pcm_hdr` request (PREPARE/START/STOP/RELEASE).
pub fn encode_sound_pcm_hdr(code: u32, stream_id: u32) -> [u8; SOUND_PCM_HDR_LEN] {
    let mut out = [0u8; SOUND_PCM_HDR_LEN];
    out[0..4].copy_from_slice(&code.to_le_bytes());
    out[4..8].copy_from_slice(&stream_id.to_le_bytes());
    out
}

/// A `virtio_snd_pcm_set_params` request.
#[allow(clippy::too_many_arguments)]
pub fn encode_sound_pcm_set_params(
    stream_id: u32,
    buffer_bytes: u32,
    period_bytes: u32,
    features: u32,
    channels: u8,
    format: u8,
    rate: u8,
) -> [u8; SOUND_PCM_SET_PARAMS_LEN] {
    let mut out = [0u8; SOUND_PCM_SET_PARAMS_LEN];
    out[0..4].copy_from_slice(&VIRTIO_SND_R_PCM_SET_PARAMS.to_le_bytes());
    out[4..8].copy_from_slice(&stream_id.to_le_bytes());
    out[8..12].copy_from_slice(&buffer_bytes.to_le_bytes());
    out[12..16].copy_from_slice(&period_bytes.to_le_bytes());
    out[16..20].copy_from_slice(&features.to_le_bytes());
    out[20] = channels;
    out[21] = format;
    out[22] = rate;
    out
}

/// A `virtio_snd_pcm_xfer` request header.
pub fn encode_sound_pcm_xfer(stream_id: u32) -> [u8; SOUND_PCM_XFER_LEN] {
    stream_id.to_le_bytes()
}

/// The status word at the head of every control reply.
pub fn sound_reply_status(reply: &[u8]) -> Result<u16> {
    let bytes = reply.get(0..SOUND_HDR_LEN).ok_or("virtio-sound: short control reply")?;
    let status = u32::from_le_bytes(bytes.try_into().expect("4"));
    u16::try_from(status).map_err(|_| "virtio-sound: malformed control status")
}

/// Reject a non-OK control status.
pub fn expect_sound_ok(reply: &[u8]) -> Result<()> {
    let status = sound_reply_status(reply)?;
    if status == VIRTIO_SND_S_OK as u16 {
        Ok(())
    } else {
        Err("virtio-sound: device refused the control request")
    }
}

/// One decoded `virtio_snd_pcm_info` record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundPcmInfo {
    pub stream_id: u32,
    pub direction: u8,
    pub channels_min: u8,
    pub channels_max: u8,
    pub formats: u64,
    pub rates: u64,
}

/// Decode the first PCM info record in a PCM_INFO reply (status + items).
/// The record carries no stream id: the query's `start_id` names it.
pub fn decode_sound_pcm_info(reply: &[u8], stream_id: u32) -> Result<SoundPcmInfo> {
    expect_sound_ok(reply)?;
    let item = reply
        .get(SOUND_HDR_LEN..SOUND_HDR_LEN + SOUND_PCM_INFO_LEN)
        .ok_or("virtio-sound: short PCM info reply")?;
    Ok(SoundPcmInfo {
        stream_id,
        formats: u64::from_le_bytes(item[8..16].try_into().expect("8")),
        rates: u64::from_le_bytes(item[16..24].try_into().expect("8")),
        direction: item[24],
        channels_min: item[25],
        channels_max: item[26],
    })
}

/// The VirtIO format byte for a `#A` PCM format.
pub fn sound_format(format: port::devaudio::PcmFormat) -> Result<u8> {
    match format.bit_depth {
        16 => Ok(VIRTIO_SND_PCM_FMT_S16),
        24 => Ok(VIRTIO_SND_PCM_FMT_S24_3),
        _ => Err("virtio-sound: unsupported PCM bit depth"),
    }
}

/// The VirtIO rate byte for a `#A` sample rate.
pub fn sound_rate(rate: u32) -> Result<u8> {
    match rate {
        8_000 => Ok(VIRTIO_SND_PCM_RATE_8000),
        11_025 => Ok(VIRTIO_SND_PCM_RATE_11025),
        16_000 => Ok(VIRTIO_SND_PCM_RATE_16000),
        22_050 => Ok(VIRTIO_SND_PCM_RATE_22050),
        32_000 => Ok(VIRTIO_SND_PCM_RATE_32000),
        44_100 => Ok(VIRTIO_SND_PCM_RATE_44100),
        48_000 => Ok(VIRTIO_SND_PCM_RATE_48000),
        64_000 => Ok(VIRTIO_SND_PCM_RATE_64000),
        88_200 => Ok(VIRTIO_SND_PCM_RATE_88200),
        96_000 => Ok(VIRTIO_SND_PCM_RATE_96000),
        176_400 => Ok(VIRTIO_SND_PCM_RATE_176400),
        192_000 => Ok(VIRTIO_SND_PCM_RATE_192000),
        _ => Err("virtio-sound: unsupported PCM sample rate"),
    }
}

/// The synchronous control queue: one request page (NEXT-chained to the
/// response page, device-writable), one request outstanding at a time.
pub struct SoundControlQueue<M: RingMem> {
    desc: M,
    avail: M,
    used: M,
    request: M,
    request_cap: u32,
    response: M,
    response_cap: u32,
    qsize: u16,
    outstanding: Option<u32>,
    /// A `transact` reply missed the poll budget: the device still owns
    /// the chain until the late used entry is drained.
    in_flight: bool,
    avail_idx: u16,
    last_used: u16,
    clock: PollClock,
}

impl<M: RingMem> SoundControlQueue<M> {
    /// Build the control queue over the ring's three regions and the
    /// request/response pages (all pre-carved, zeroed pages).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        desc: M,
        avail: M,
        used: M,
        request: M,
        request_pa: u64,
        request_cap: u32,
        response: M,
        response_pa: u64,
        response_cap: u32,
        qsize: u16,
    ) -> Result<SoundControlQueue<M>> {
        if !(2..=MAX_QSIZE).contains(&qsize) || !qsize.is_power_of_two() {
            return Err("virtio-sound: bad control queue size");
        }
        if request_cap < SOUND_HDR_LEN as u32 || response_cap < SOUND_HDR_LEN as u32 {
            return Err("virtio-sound: control buffer smaller than a header");
        }
        let queue = SoundControlQueue {
            desc,
            avail,
            used,
            request,
            request_cap,
            response,
            response_cap,
            qsize,
            outstanding: None,
            in_flight: false,
            avail_idx: 0,
            last_used: 0,
            clock: port::console::now_us,
        };
        queue.desc.write_u64(DESC_OFF_ADDR, request_pa);
        queue.desc.write_u32(DESC_OFF_LEN, request_cap);
        queue.desc.write_u16(DESC_OFF_FLAGS, DESC_F_NEXT);
        queue.desc.write_u16(DESC_OFF_NEXT, 1);
        let rsp = DESC_STRIDE;
        queue.desc.write_u64(rsp + DESC_OFF_ADDR, response_pa);
        queue.desc.write_u32(rsp + DESC_OFF_LEN, response_cap);
        queue.desc.write_u16(rsp + DESC_OFF_FLAGS, DESC_F_WRITE);
        queue.desc.write_u16(rsp + DESC_OFF_NEXT, 0);
        queue.avail.write_u16(AVAIL_OFF_FLAGS, 1);
        Ok(queue)
    }

    fn qmask(&self) -> u16 {
        self.qsize - 1
    }

    /// The queue size accepted from the device at setup.
    pub fn qsize(&self) -> u16 {
        self.qsize
    }

    /// The queue's used-drain position (telemetry + tests).
    pub fn last_used(&self) -> u16 {
        self.last_used
    }

    /// Is a control request outstanding?
    pub fn is_outstanding(&self) -> bool {
        self.outstanding.is_some()
    }

    /// Post one request and publish the §2.7.13 sequence.
    pub fn post(&mut self, request: &[u8], notify: &M) -> Result<bool> {
        self.post_at(request, notify, 0)
    }

    /// Post one request at an explicit notify offset.
    pub fn post_at(&mut self, request: &[u8], notify: &M, notify_off: usize) -> Result<bool> {
        if self.outstanding.is_some() {
            return Err("virtio-sound: a control request is already outstanding");
        }
        if request.len() < SOUND_HDR_LEN || request.len() > self.request_cap as usize {
            return Err("virtio-sound: control request outside the request page");
        }
        write_region_bytes(&self.request, 0, request);
        self.desc.write_u32(DESC_OFF_LEN, request.len() as u32);
        let p = (self.avail_idx & self.qmask()) as usize;
        self.avail.write_u16(AVAIL_OFF_RING + 2 * p, 0);
        self.avail.fence(Ordering::Release);
        self.avail_idx = self.avail_idx.wrapping_add(1);
        self.avail.write_u16(AVAIL_OFF_IDX, self.avail_idx);
        self.used.fence(Ordering::Release);
        let _flags = self.used.read_u16(USED_OFF_FLAGS);
        notify.write_u16(notify_off, VIRTIO_SND_QUEUE_CONTROL);
        self.outstanding = Some(self.response_cap);
        Ok(true)
    }

    /// Retire the response: None while no used entry arrived; otherwise
    /// the §2.7.14 acquire side and the entry's validation.
    pub fn reap(&mut self) -> Option<Result<Vec<u8>>> {
        self.used.fence(Ordering::Acquire);
        let used_idx = self.used.read_u16(USED_OFF_IDX);
        if self.last_used == used_idx {
            return None;
        }
        let eoff = USED_OFF_RING + (self.last_used & self.qmask()) as usize * USED_ELEM_STRIDE;
        let id = self.used.read_u32(eoff);
        let len = self.used.read_u32(eoff + 4);
        self.last_used = self.last_used.wrapping_add(1);
        let Some(cap) = self.outstanding else {
            return Some(Err("virtio-sound: control reply with no request outstanding"));
        };
        self.outstanding = None;
        if id != 0 {
            return Some(Err("virtio-sound: control used-ring id is not the request head"));
        }
        if len < SOUND_HDR_LEN as u32 || len > cap {
            return Some(Err("virtio-sound: control reply outside the response page"));
        }
        let mut reply = alloc::vec![0u8; len as usize];
        read_region_bytes(&self.response, 0, &mut reply);
        Some(Ok(reply))
    }

    /// Did a `transact` reply miss its budget and not yet arrive?
    pub fn is_in_flight(&self) -> bool {
        self.in_flight
    }

    /// Wait for the reply whose `transact` timed out: None when nothing is
    /// in flight, an error while the device still owns the chain.
    pub fn drain_late(&mut self) -> Result<Option<Result<Vec<u8>>>> {
        if !self.in_flight {
            return Ok(None);
        }
        let late = sound_poll(self.clock, SOUND_CONTROL_DEADLINE_US, || self.reap())
            .ok_or("virtio-sound: an earlier control request is still in flight")?;
        self.in_flight = false;
        Ok(Some(late))
    }

    /// One synchronous control request.  A reply that missed an earlier
    /// call's budget is drained (and dropped) before the chain is reused.
    pub fn transact(&mut self, request: &[u8], notify: &M, notify_off: usize) -> Result<Vec<u8>> {
        self.drain_late()?;
        self.post_at(request, notify, notify_off)?;
        sound_poll(self.clock, SOUND_CONTROL_DEADLINE_US, || self.reap()).unwrap_or_else(|| {
            self.in_flight = true;
            Err("virtio-sound: control reply did not arrive")
        })
    }
}

/// One `virtio_snd_event`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundEvent {
    pub code: u32,
    pub data: u32,
}

/// The event queue: device-writable 8-byte event buffers.
pub struct SoundEventQueue<M: RingMem> {
    desc: M,
    avail: M,
    used: M,
    queue_index: u16,
    notify_off: usize,
    qsize: u16,
    buffers: Vec<(M, u64)>,
    posted: Vec<bool>,
    avail_idx: u16,
    last_used: u16,
}

impl<M: RingMem> SoundEventQueue<M> {
    /// Build the event queue over its ring regions and one buffer per slot.
    pub fn new(
        desc: M,
        avail: M,
        used: M,
        queue_index: u16,
        notify_off: usize,
        qsize: u16,
        buffers: Vec<(M, u64)>,
    ) -> Result<SoundEventQueue<M>> {
        if !(2..=MAX_QSIZE).contains(&qsize) || !qsize.is_power_of_two() {
            return Err("virtio-sound: bad event queue size");
        }
        if buffers.is_empty() || buffers.len() > qsize as usize {
            return Err("virtio-sound: event buffers do not fit the queue");
        }
        let queue = SoundEventQueue {
            desc,
            avail,
            used,
            queue_index,
            notify_off,
            qsize,
            buffers,
            posted: alloc::vec![false; qsize as usize],
            avail_idx: 0,
            last_used: 0,
        };
        for (slot, &(_, pa)) in queue.buffers.iter().enumerate() {
            let d = slot * DESC_STRIDE;
            queue.desc.write_u64(d + DESC_OFF_ADDR, pa);
            queue.desc.write_u32(d + DESC_OFF_LEN, SOUND_EVENT_LEN as u32);
            queue.desc.write_u16(d + DESC_OFF_FLAGS, DESC_F_WRITE);
            queue.desc.write_u16(d + DESC_OFF_NEXT, 0);
        }
        queue.avail.write_u16(AVAIL_OFF_FLAGS, 1);
        Ok(queue)
    }

    fn qmask(&self) -> u16 {
        self.qsize - 1
    }

    pub fn qsize(&self) -> u16 {
        self.qsize
    }

    pub fn post_all(&mut self, notify: &M) -> Result<u32> {
        let mut posted = 0;
        for slot in 0..self.buffers.len() {
            if !self.posted[slot] {
                self.post(slot, notify)?;
                posted += 1;
            }
        }
        Ok(posted)
    }

    /// Publish one event buffer (device-writable, whole buffer).
    pub fn post(&mut self, slot: usize, notify: &M) -> Result<bool> {
        if slot >= self.buffers.len() || self.posted[slot] {
            return Err("virtio-sound: posting an unposted event slot");
        }
        let p = (self.avail_idx & self.qmask()) as usize;
        self.avail.write_u16(AVAIL_OFF_RING + 2 * p, slot as u16);
        self.avail.fence(Ordering::Release);
        self.avail_idx = self.avail_idx.wrapping_add(1);
        self.avail.write_u16(AVAIL_OFF_IDX, self.avail_idx);
        self.used.fence(Ordering::Release);
        let _flags = self.used.read_u16(USED_OFF_FLAGS);
        notify.write_u16(self.notify_off, self.queue_index);
        self.posted[slot] = true;
        Ok(true)
    }

    /// Retire one event; the slot is NOT re-posted by this call.
    pub fn reap(&mut self) -> Option<Result<(u16, SoundEvent)>> {
        self.used.fence(Ordering::Acquire);
        let used_idx = self.used.read_u16(USED_OFF_IDX);
        if self.last_used == used_idx {
            return None;
        }
        let eoff = USED_OFF_RING + (self.last_used & self.qmask()) as usize * USED_ELEM_STRIDE;
        let id = self.used.read_u32(eoff);
        let len = self.used.read_u32(eoff + 4);
        self.last_used = self.last_used.wrapping_add(1);
        let slot = id as usize;
        if slot >= self.buffers.len() || !self.posted[slot] {
            return Some(Err("virtio-sound: event used-ring id for an unposted slot"));
        }
        if len < SOUND_HDR_LEN as u32 || len > SOUND_EVENT_LEN as u32 {
            return Some(Err("virtio-sound: event used-ring length out of range"));
        }
        self.posted[slot] = false;
        let (mem, _) = &self.buffers[slot];
        let code = mem.read_u32(0);
        let data = if len >= SOUND_EVENT_LEN as u32 { mem.read_u32(4) } else { 0 };
        Some(Ok((slot as u16, SoundEvent { code, data })))
    }

    /// Copy one event slot's bytes out (the test/host seam).
    pub fn read_buffer(&self, slot: usize, out: &mut [u8]) {
        if let Some((mem, _)) = self.buffers.get(slot) {
            read_region_bytes(mem, 0, out);
        }
    }
}

/// One PCM queue slot: the 4-byte xfer header, the data page and the
/// 8-byte status record.
pub struct SoundPcmSlot<M: RingMem> {
    pub xfer: M,
    pub xfer_pa: u64,
    pub data: M,
    pub data_pa: u64,
    pub data_cap: u32,
    pub status: M,
    pub status_pa: u64,
}

/// One Tx/Rx PCM queue.  Each slot is a three-descriptor chain: xfer
/// (driver-read), data (driver-read on TX, device-writable on RX), status
/// (device-writable).  This is Linux's `virtio_pcm_msg` shape.
pub struct SoundPcmQueue<M: RingMem> {
    desc: M,
    avail: M,
    used: M,
    queue_index: u16,
    notify_off: usize,
    dir: Dir,
    qsize: u16,
    slots: Vec<SoundPcmSlot<M>>,
    posted: Vec<bool>,
    posted_len: Vec<u32>,
    avail_idx: u16,
    last_used: u16,
    clock: PollClock,
}

impl<M: RingMem> SoundPcmQueue<M> {
    /// Build one PCM queue over its ring regions and slot pages.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        desc: M,
        avail: M,
        used: M,
        queue_index: u16,
        notify_off: usize,
        dir: Dir,
        qsize: u16,
        slots: Vec<SoundPcmSlot<M>>,
    ) -> Result<SoundPcmQueue<M>> {
        if !(2..=MAX_QSIZE).contains(&qsize) || !qsize.is_power_of_two() {
            return Err("virtio-sound: bad PCM queue size");
        }
        if slots.is_empty() || slots.len() * 3 > qsize as usize {
            return Err("virtio-sound: PCM slots do not fit the descriptor table");
        }
        if slots.iter().any(|slot| slot.data_cap == 0) {
            return Err("virtio-sound: zero-length PCM data buffer");
        }
        let queue = SoundPcmQueue {
            desc,
            avail,
            used,
            queue_index,
            notify_off,
            dir,
            qsize,
            slots,
            posted: alloc::vec![false; qsize as usize],
            posted_len: alloc::vec![0; qsize as usize],
            avail_idx: 0,
            last_used: 0,
            clock: port::console::now_us,
        };
        for (slot, spec) in queue.slots.iter().enumerate() {
            let head = (slot * 3) as u16;
            let data = head + 1;
            let status = head + 2;
            let d = head as usize * DESC_STRIDE;
            queue.desc.write_u64(d + DESC_OFF_ADDR, spec.xfer_pa);
            queue.desc.write_u32(d + DESC_OFF_LEN, SOUND_PCM_XFER_LEN as u32);
            queue.desc.write_u16(d + DESC_OFF_FLAGS, DESC_F_NEXT);
            queue.desc.write_u16(d + DESC_OFF_NEXT, data);
            let d = data as usize * DESC_STRIDE;
            queue.desc.write_u64(d + DESC_OFF_ADDR, spec.data_pa);
            queue.desc.write_u32(d + DESC_OFF_LEN, spec.data_cap);
            let data_flags = DESC_F_NEXT | if queue.dir == Dir::Rx { DESC_F_WRITE } else { 0 };
            queue.desc.write_u16(d + DESC_OFF_FLAGS, data_flags);
            queue.desc.write_u16(d + DESC_OFF_NEXT, status);
            let d = status as usize * DESC_STRIDE;
            queue.desc.write_u64(d + DESC_OFF_ADDR, spec.status_pa);
            queue.desc.write_u32(d + DESC_OFF_LEN, SOUND_PCM_STATUS_LEN as u32);
            queue.desc.write_u16(d + DESC_OFF_FLAGS, DESC_F_WRITE);
            queue.desc.write_u16(d + DESC_OFF_NEXT, 0);
        }
        queue.avail.write_u16(AVAIL_OFF_FLAGS, 1);
        Ok(queue)
    }

    fn qmask(&self) -> u16 {
        self.qsize - 1
    }

    pub fn qsize(&self) -> u16 {
        self.qsize
    }

    /// The queue's direction (Tx playback, Rx capture).
    pub fn dir(&self) -> Dir {
        self.dir
    }

    pub fn slots(&self) -> usize {
        self.slots.len()
    }

    pub fn data_cap(&self) -> u32 {
        self.slots.first().map_or(0, |slot| slot.data_cap)
    }

    pub fn last_used(&self) -> u16 {
        self.last_used
    }

    pub fn is_outstanding(&self) -> bool {
        self.posted.iter().any(|&p| p)
    }

    fn free_slot(&self) -> Option<usize> {
        (0..self.slots.len()).find(|&slot| !self.posted[slot])
    }

    /// Publish one PCM transfer.  TX data is driver-read; RX data is
    /// device-writable and must cover the whole slot buffer.
    pub fn post(&mut self, slot: usize, stream_id: u32, data_len: u32, notify: &M) -> Result<bool> {
        if slot >= self.slots.len() || self.posted[slot] {
            return Err("virtio-sound: posting an unposted PCM slot");
        }
        let spec = &self.slots[slot];
        if data_len == 0 || data_len > spec.data_cap {
            return Err("virtio-sound: PCM data outside the slot buffer");
        }
        if self.dir == Dir::Rx && data_len != spec.data_cap {
            return Err("virtio-sound: an RX post carries the whole buffer");
        }
        spec.xfer.write_u32(0, stream_id);
        let data = (slot * 3 + 1) * DESC_STRIDE;
        self.desc.write_u32(data + DESC_OFF_LEN, data_len);
        let p = (self.avail_idx & self.qmask()) as usize;
        self.avail.write_u16(AVAIL_OFF_RING + 2 * p, (slot * 3) as u16);
        self.avail.fence(Ordering::Release);
        self.avail_idx = self.avail_idx.wrapping_add(1);
        self.avail.write_u16(AVAIL_OFF_IDX, self.avail_idx);
        self.used.fence(Ordering::Release);
        let _flags = self.used.read_u16(USED_OFF_FLAGS);
        notify.write_u16(self.notify_off, self.queue_index);
        self.posted[slot] = true;
        self.posted_len[slot] = data_len;
        Ok(true)
    }

    /// Copy TX bytes into one slot's data page.
    pub fn write_data(&self, slot: usize, bytes: &[u8]) {
        if let Some(spec) = self.slots.get(slot) {
            write_region_bytes(&spec.data, 0, bytes);
        }
    }

    /// Copy one slot's data page out.
    pub fn read_data(&self, slot: usize, out: &mut [u8]) {
        if let Some(spec) = self.slots.get(slot) {
            read_region_bytes(&spec.data, 0, out);
        }
    }

    /// Retire one PCM transfer with the §2.7.14 acquire side.
    pub fn reap(&mut self) -> Option<Result<SoundPcmStatus>> {
        self.used.fence(Ordering::Acquire);
        let used_idx = self.used.read_u16(USED_OFF_IDX);
        if self.last_used == used_idx {
            return None;
        }
        let eoff = USED_OFF_RING + (self.last_used & self.qmask()) as usize * USED_ELEM_STRIDE;
        let id = self.used.read_u32(eoff);
        let len = self.used.read_u32(eoff + 4);
        self.last_used = self.last_used.wrapping_add(1);
        let slot = (id / 3) as usize;
        if !id.is_multiple_of(3) || slot >= self.slots.len() || !self.posted[slot] {
            return Some(Err("virtio-sound: PCM used-ring id is not a posted chain"));
        }
        self.posted[slot] = false;
        let data_len = self.posted_len[slot];
        // Devices report either the status record alone or the data and
        // the status; both are the same chain.
        let status_len = SOUND_PCM_STATUS_LEN as u32;
        if len != status_len && data_len.checked_add(status_len) != Some(len) {
            return Some(Err("virtio-sound: PCM used-ring length is not the status chain"));
        }
        let spec = &self.slots[slot];
        let status = spec.status.read_u32(0);
        let latency_bytes = spec.status.read_u32(4);
        Some(Ok(SoundPcmStatus { slot: slot as u16, status, latency_bytes }))
    }

    /// Retire every transfer the device has already returned.  Their
    /// statuses are dropped: those callers already saw a timeout.
    fn reap_ready(&mut self) -> Result<()> {
        while let Some(done) = self.reap() {
            done?;
        }
        Ok(())
    }

    /// Poll until `slot` retires; a late earlier transfer is retired on the
    /// way instead of standing in for this one.
    fn wait_slot(&mut self, slot: usize) -> Option<Result<SoundPcmStatus>> {
        let clock = self.clock;
        sound_poll(clock, SOUND_PCM_DEADLINE_US, || match self.reap() {
            Some(Ok(done)) if done.slot as usize != slot => None,
            other => other,
        })
    }
}

/// One retired PCM transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundPcmStatus {
    pub slot: u16,
    pub status: u32,
    pub latency_bytes: u32,
}

/// The four sound queues plus the negotiated feature word and the
/// configured output stream.
pub struct SoundQueues<M: RingMem> {
    control: SoundControlQueue<M>,
    events: SoundEventQueue<M>,
    tx: SoundPcmQueue<M>,
    rx: SoundPcmQueue<M>,
    notify: M,
    control_notify_off: usize,
    features: u64,
    streams: u32,
    stream_id: u32,
    /// The configure steps (SET_PARAMS, PREPARE, START) the device has
    /// acknowledged; 3 is a running stream.
    stage: usize,
    /// The configure step whose reply missed the poll budget.
    pending_step: Option<usize>,
    /// The format `stage` was reached with.
    format: Option<port::devaudio::PcmFormat>,
}

impl<M: RingMem> SoundQueues<M> {
    /// Assemble the queue set.  `streams` is the device config's count; the
    /// configured output stream defaults to the first one.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        control: SoundControlQueue<M>,
        events: SoundEventQueue<M>,
        tx: SoundPcmQueue<M>,
        rx: SoundPcmQueue<M>,
        notify: M,
        control_notify_off: usize,
        features: u64,
        streams: u32,
    ) -> Result<SoundQueues<M>> {
        if tx.dir() != Dir::Tx || rx.dir() != Dir::Rx {
            return Err("virtio-sound: Tx/Rx queues swapped");
        }
        Ok(SoundQueues {
            control,
            events,
            tx,
            rx,
            notify,
            control_notify_off,
            features,
            streams,
            stream_id: 0,
            stage: 0,
            pending_step: None,
            format: None,
        })
    }

    /// Time the control and PCM waits on `clock` instead of the console's.
    pub fn with_poll_clock(mut self, clock: PollClock) -> Self {
        self.control.clock = clock;
        self.tx.clock = clock;
        self.rx.clock = clock;
        self
    }

    pub fn features(&self) -> u64 {
        self.features
    }

    pub fn streams(&self) -> u32 {
        self.streams
    }

    pub fn stream_id(&self) -> u32 {
        self.stream_id
    }

    /// Did the last configure complete (SET_PARAMS, PREPARE, START)?
    pub fn configured(&self) -> bool {
        self.stage == CONFIGURE_STEPS
    }

    pub fn control(&self) -> &SoundControlQueue<M> {
        &self.control
    }

    pub fn tx_queue(&self) -> &SoundPcmQueue<M> {
        &self.tx
    }

    pub fn rx_queue(&self) -> &SoundPcmQueue<M> {
        &self.rx
    }

    /// Post every event buffer (the initial publication after DRIVER_OK).
    pub fn post_initial(&mut self) -> Result<()> {
        self.events.post_all(&self.notify)?;
        Ok(())
    }

    /// Query the first stream's PCM info (status + one record).
    pub fn pcm_info(&mut self, count: u32) -> Result<SoundPcmInfo> {
        let request =
            encode_sound_query_info(VIRTIO_SND_R_PCM_INFO, 0, count, SOUND_PCM_INFO_LEN as u32);
        let reply = self.transact(&request)?;
        decode_sound_pcm_info(&reply, 0)
    }

    /// One control request, after settling a configure step whose reply
    /// came late: an acknowledged step is not sent again.
    fn transact(&mut self, request: &[u8]) -> Result<Vec<u8>> {
        self.settle()?;
        self.control.transact(request, &self.notify, self.control_notify_off)
    }

    /// Drain a late control reply; a late acknowledgement of a configure
    /// step advances `stage`.
    fn settle(&mut self) -> Result<()> {
        if let Some(late) = self.control.drain_late()?
            && let Some(step) = self.pending_step.take()
            && late.and_then(|reply| expect_sound_ok(&reply)).is_ok()
        {
            self.stage = step + 1;
        }
        Ok(())
    }

    /// Configure the output stream: SET_PARAMS, PREPARE, START.  A retry
    /// after a timeout resumes at the first step the device has not
    /// acknowledged (§5.14.6.6.1: START is refused on a started stream).
    pub fn configure(&mut self, format: port::devaudio::PcmFormat) -> Result<()> {
        if self.streams == 0 {
            return Err("virtio-sound: device offers no PCM stream");
        }
        if self.configured() {
            self.release()?;
        }
        self.stream_id = 0;
        let frame = format.frame_bytes() as u32;
        let cap = self.tx.data_cap().min(self.rx.data_cap());
        let buffer_bytes = (cap / frame).max(1) * frame;
        let period_bytes = ((buffer_bytes / 4) / frame).max(1) * frame;
        let vfmt = sound_format(format)?;
        let vrate = sound_rate(format.sample_rate)?;
        let set = encode_sound_pcm_set_params(
            self.stream_id,
            buffer_bytes,
            period_bytes,
            0,
            format.channels,
            vfmt,
            vrate,
        );
        if self.format != Some(format) {
            // SET_PARAMS is accepted from PARAMS_SET and PREPARED too.
            self.stage = 0;
            self.pending_step = None;
            self.format = Some(format);
        }
        let prepare = encode_sound_pcm_hdr(VIRTIO_SND_R_PCM_PREPARE, self.stream_id);
        let start = encode_sound_pcm_hdr(VIRTIO_SND_R_PCM_START, self.stream_id);
        loop {
            self.settle()?;
            let step = self.stage;
            let request: &[u8] = match step {
                0 => &set,
                1 => &prepare,
                2 => &start,
                CONFIGURE_STEPS => return Ok(()),
                _ => return Err("virtio-sound: configure stage out of range"),
            };
            let reply = self.control.transact(request, &self.notify, self.control_notify_off);
            if self.control.is_in_flight() {
                self.pending_step = Some(step);
            }
            expect_sound_ok(&reply?)?;
            self.stage = step + 1;
        }
    }

    /// Stop and release the stream.
    pub fn release(&mut self) -> Result<()> {
        for code in [VIRTIO_SND_R_PCM_STOP, VIRTIO_SND_R_PCM_RELEASE] {
            let request = encode_sound_pcm_hdr(code, self.stream_id);
            let reply = self.transact(&request)?;
            expect_sound_ok(&reply)?;
        }
        self.stage = 0;
        Ok(())
    }

    /// Post one PCM buffer on the TX queue, in data-page-sized periods,
    /// and poll each to completion.  Returns the device-accepted byte
    /// count.
    pub fn play(&mut self, pcm: &[u8]) -> Result<u32> {
        if !self.configured() {
            return Err("virtio-sound: output stream is not configured");
        }
        self.tx.reap_ready()?;
        let cap = self.tx.data_cap() as usize;
        let mut done = 0usize;
        while done < pcm.len() {
            let n = core::cmp::min(cap, pcm.len() - done);
            let slot = self.tx.free_slot().ok_or("virtio-sound: TX ring full")?;
            self.tx.write_data(slot, &pcm[done..done + n]);
            self.tx.post(slot, self.stream_id, n as u32, &self.notify)?;
            match self.tx.wait_slot(slot) {
                Some(retired) => {
                    if retired?.status != VIRTIO_SND_S_OK {
                        return Err("virtio-sound: TX transfer failed");
                    }
                }
                None => return Err("virtio-sound: TX transfer did not complete"),
            }
            done += n;
        }
        Ok(done as u32)
    }

    /// Post one capture buffer on the RX queue and poll it to completion.
    pub fn capture(&mut self, buf: &mut [u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.rx.reap_ready()?;
        let slot = self.rx.free_slot().ok_or("virtio-sound: RX ring full")?;
        let cap = self.rx.data_cap() as usize;
        let n = core::cmp::min(buf.len(), cap);
        self.rx.post(slot, self.stream_id, self.rx.data_cap(), &self.notify)?;
        let Some(retired) = self.rx.wait_slot(slot) else {
            return Err("virtio-sound: RX transfer did not complete");
        };
        if retired?.status != VIRTIO_SND_S_OK {
            return Err("virtio-sound: RX transfer failed");
        }
        self.rx.read_data(slot, &mut buf[..n]);
        Ok(n)
    }

    /// Drain up to `max` events, re-posting each slot.
    pub fn drain_events(&mut self, max: usize) -> Vec<SoundEvent> {
        let mut events = Vec::new();
        while events.len() < max {
            match self.events.reap() {
                Some(Ok((slot, event))) => {
                    let _ = self.events.post(slot as usize, &self.notify);
                    events.push(event);
                }
                Some(Err(_)) | None => break,
            }
        }
        events
    }
}

/// The VirtIO-Sound backend: the four queues adapted to `#A`'s safe
/// `AudioDmaBackend` seam.
pub struct VirtioSoundBackend<M: RingMem> {
    queues: SoundQueues<M>,
    now_ns: fn() -> u64,
}

impl<M: RingMem> VirtioSoundBackend<M> {
    pub fn new(queues: SoundQueues<M>, now_ns: fn() -> u64) -> Self {
        Self { queues, now_ns }
    }

    pub fn queues(&self) -> &SoundQueues<M> {
        &self.queues
    }
}

impl<M: RingMem> port::devaudio::AudioDmaBackend for VirtioSoundBackend<M> {
    fn service(
        &mut self,
        pcm: port::devaudio::DmaWindow<'_>,
        format: port::devaudio::PcmFormat,
    ) -> Result<port::devaudio::DmaProgress> {
        let frames = pcm.frames(format);
        if pcm.is_empty() {
            return Ok(port::devaudio::DmaProgress {
                consumed_frames: 0,
                starved_frames: 0,
                hw_time_ns: (self.now_ns)(),
                drift_ppb: 0,
            });
        }
        if !self.queues.configured() {
            // The boot configure (or a later retry) failed: try again now.
            self.queues.configure(format)?;
        }
        let mut data = Vec::with_capacity(pcm.head.len() + pcm.tail.len());
        data.extend_from_slice(pcm.head);
        data.extend_from_slice(pcm.tail);
        let bytes = self.queues.play(&data)?;
        let consumed = (bytes / format.frame_bytes() as u32).min(frames);
        Ok(port::devaudio::DmaProgress {
            consumed_frames: consumed,
            starved_frames: frames - consumed,
            hw_time_ns: (self.now_ns)(),
            drift_ppb: 0,
        })
    }

    fn capture(&mut self, buf: &mut [u8], format: port::devaudio::PcmFormat) -> Result<u64> {
        let frame = format.frame_bytes();
        let frames = buf.len() / frame;
        if frames == 0 {
            return Ok(0);
        }
        let n = self.queues.capture(&mut buf[..frames * frame])?;
        Ok((n / frame * frame) as u64)
    }
}

#[cfg(test)]
mod blk_status_tests {
    use super::*;

    #[test]
    fn blk_status_result_keeps_unsup_distinct_from_ioerr_and_unknown_status() {
        assert_eq!(blk_status_result(VIRTIO_BLK_S_OK), Ok(()));
        let unsup = blk_status_result(VIRTIO_BLK_S_UNSUP).unwrap_err();
        assert!(unsup.contains("not implement"), "UNSUP must classify as unsupported: {unsup}");
        assert_ne!(unsup, port::devsd::EIO);
        assert_eq!(blk_status_result(VIRTIO_BLK_S_IOERR).unwrap_err(), port::devsd::EIO);
        assert_eq!(blk_status_result(0xFF).unwrap_err(), port::devsd::EIO);
    }
}
