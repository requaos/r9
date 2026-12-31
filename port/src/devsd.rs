//! devsd — the storage device `#S` over the arch-published virtio-blk
//! driver. Source references below are to Harvey's `sys/src/9/port/devsd.c`.
//!
//! The tree is the donor's flat one (devsd.c:472-608): `#S/` holds
//! `sdctl` and one directory per unit, `sdF<n>/` with `ctl`, `data` and
//! the named partitions.  The qid path packs four fields (devsd.c:31-70):
//! the type in bits 0..3, the partition index in 4..11, the unit in
//! 12..19 and the controller letter in 20..27 — `F`, the letter the
//! donor's virtio driver asks for (9/pc/sdvirtio.c).
//!
//! Ported with the donor's arithmetic and words (Harvey's port/error.h,
//! each behind the device prefix):
//! - the partition table — `part` and `delpart` on a unit's ctl
//!   (devsd.c:73-158, 1326-1367): a name re-added with the same bounds
//!   is a no-op, with others "bad process or channel control request"; a
//!   range past the disk is "i/o error"; an open file of a deleted
//!   partition answers "media or partition has changed";
//! - the ctl text (devsd.c:1172-1212): `inquiry`, `geometry <sectors>
//!   512`, and one `part <name> <start> <end>` a partition, in sectors;
//! - one call's bounds (devsd.c:781-813, `sdbio`): byte-addressed, clipped
//!   at 2 MiB (sd.h:136, SDmaxio) and at the partition's last sector; a
//!   read at or past the end returns 0, a write there is "i/o error".
//!
//! Kept quirks of the donor, each pinned: an aligned zero-length write is
//! "i/o error" (devsd.c:788-790 — its sector count is 0), `part`'s search
//! for a duplicate name stops at the first free slot (devsd.c:85-97), and
//! a number the C's strtoull cannot read is 0, so `part x abc def` makes
//! an empty partition (devsd.c:1350-1351).
//!
//! Not ported, by name: no `raw` file — it is a SCSI command channel and
//! virtio-blk takes no CDBs; `sdctl` reads empty and refuses every write
//! (the donor's controller has no top-level control either — a nil
//! wtopctl is "bad process or channel control request"); permission bits
//! are reported as the donor's. Opening either ctl file for writing
//! requires `iseve()`. Partition names are limited to 64 bytes.
//!
//! I/O — one transfer at a time per unit.  The transfer takes the unit's
//! ownership (a per-unit owner and waiter list under `XFER`, a sleep lock:
//! the lock is never held across `block()`), then moves whole sectors in
//! requests of at most 8 ([`BLK_MAX_SECTORS`]) through the
//! driver's slot page — a chunk the request covers whole goes straight
//! from or to the caller's buffer, a partial one through a bounce page
//! (at most two a transfer: the unaligned head and tail).  The owner
//! registers for the completion under the same lock the IRQ side's
//! [`completed`] takes, so no completion can be missed; a request once
//! posted is waited for, a note cannot abandon it (its completion would
//! be taken by the next transfer).  Serializing a unit costs its queue
//! depth — nothing issues a second request while the owner waits — and
//! buys the partial write: two processes mending different halves of one
//! sector cannot lose an update.  (The donor drops its unit lock around
//! the I/O for fixed media, devsd.c:796-799, which leaves that race open.)
//!
//! Two locks.  `TABLE` (unranked, the device-top precedent) holds the
//! tree and the driver ops and is never taken from interrupt context.
//! `XFER` (rank `BlkIrq`) holds each unit's owner, waiters and completion
//! and is the one the IRQ handler touches: nothing under it allocates,
//! calls a hook or reaches the driver.

extern crate alloc;

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::Result;
use crate::dat::{Chan, DEV_MESH, DEV_SD, OMASK, ORDWR, OREAD, Qid};
use crate::mcslock::{IrqSpinLock, Lock, LockNode};
use crate::smp::LockRank;
use crate::swap_blk::{BLOCK_SIZE, SwapBlkError, SwapBlockDev};

/// Request types (virtio_blk.h:136-145, §5.2.6.1): IN reads data, OUT
/// writes it, FLUSH pushes the device's cache to the medium, DISCARD trims
/// sectors.
pub const VIRTIO_BLK_T_IN: u32 = 0;
pub const VIRTIO_BLK_T_OUT: u32 = 1;
pub const VIRTIO_BLK_T_FLUSH: u32 = 4;
pub const VIRTIO_BLK_T_DISCARD: u32 = 11;

/// A sector, in bytes: the unit of `capacity` and of a request's sector
/// field while BLK_SIZE is not negotiated (§5.2.4, §5.2.6.1).
pub const BLK_SECTOR: u32 = 512;
/// The most sectors one request carries: one 4 KiB page a request (the
/// arch side's bounce page).
pub const BLK_MAX_SECTORS: u32 = 8;

/// Request type (IN, OUT, FLUSH or DISCARD) and header sector field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlkReq {
    pub typ: u32,
    pub sector: u64,
}

/// The block/wake hooks (the devpipe idiom — registered once by the arch
/// side before the first exec).  `current` names the calling proc; `block`
/// parks the caller mid-syscall; `wake` readies the pids; `note_pending`
/// is the note probe around the ownership wait.
#[derive(Clone, Copy)]
pub struct SdHooks {
    pub current: fn() -> u64,
    pub block: fn(),
    pub wake: fn(&[u64]),
    pub note_pending: fn() -> bool,
}

static HOOKS: Lock<Option<SdHooks>> = Lock::new("devsdhooks", None);

/// Register the arch-side hooks.  Called once during boot before any user
/// process exists; a second registration is a boot bug.
pub fn set_hooks(hooks: SdHooks) {
    let node = LockNode::new();
    let mut guard = HOOKS.lock(&node);
    assert!(guard.is_none(), "devsd: hooks registered twice");
    *guard = Some(hooks);
}

fn hooks() -> Result<SdHooks> {
    let node = LockNode::new();
    if let Some(h) = *HOOKS.lock(&node) {
        return Ok(h);
    }
    // The unified kproc registry stands in when
    // no devsd hook was installed, as devpipe's does.
    crate::kproc::hooks()
        .map(|k| SdHooks {
            current: k.current,
            block: k.block,
            wake: k.wake,
            note_pending: k.note_pending,
        })
        .ok_or("devsd: block/wake hooks not registered")
}

// ---------------------------------------------------------------------------
// The driver seam: the arch-side bind publishes the bound devices here;
// attach errors "no block device" until it does.
// ---------------------------------------------------------------------------

/// Request data: OUT bytes, IN byte count, DISCARD sector count or
/// no data for FLUSH.
#[derive(Clone, Copy)]
pub enum SdData<'a> {
    None,
    Read { len: u32 },
    Write(&'a [u8]),
    /// Discard `sectors` 512-byte sectors at the request's sector.
    Discard { sectors: u32 },
}

/// A unit's proven durability contract for explicit barriers, published by
/// the bind from what it negotiated — never inferred from a write returning
/// `Ok`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SdDurability {
    /// The cache is off (virtio CONFIG_WCE cleared and read back): a
    /// completed write is on the medium, so a barrier only serializes with
    /// the unit.
    WriteThrough,
    /// The device has a working FLUSH: a barrier issues VIRTIO_BLK_T_FLUSH
    /// after all prior writes and waits for its real completion.
    Flush,
    /// No proven cache barrier: durable operations fail closed.
    Unsupported,
}

/// Arch driver operations registered at bind. A posted request can
/// complete through the IRQ handler or the polling path.
#[derive(Clone, Copy)]
pub struct SdDriverOps {
    /// How many units the bind found.
    pub units: usize,
    /// A unit's capacity in 512-byte sectors.
    pub capacity: fn(unit: usize) -> u64,
    /// IN and OUT transfer at most `BLK_MAX_SECTORS` whole sectors through
    /// the slot page. DISCARD carries a range; FLUSH skips the data descriptor.
    /// Posting returns before the caller waits for completion.
    pub post: fn(unit: usize, req: BlkReq, data: SdData<'_>) -> Result<()>,
    /// Copy a COMPLETED IN request's data out of the unit's slot page:
    /// `data.len()` is the request's byte count.  The caller has seen the
    /// completion.
    pub take: fn(unit: usize, data: &mut [u8]) -> Result<()>,
    /// Whether a FLUSH must follow every write on a unit: one that
    /// negotiated FLUSH and not CONFIG_WCE, whose cache state is then
    /// unknown — the flush is what makes a completed write reached the
    /// medium.  Decided per device by its own negotiation, so never true
    /// for a unit without FLUSH (it would answer UNSUP); a unit that set
    /// its write-back cache off needs none.
    pub flush_after_write: fn(unit: usize) -> bool,
    /// The unit's explicit-barrier capability. Publish `WriteThrough` only
    /// for a negotiated, read-back cache-off state; `Flush` only when a
    /// FLUSH command is known to work; otherwise `Unsupported`.
    pub durability: fn(unit: usize) -> SdDurability,
    /// The driver queue's state: `(a request is outstanding, the used-ring
    /// drain position)`.  `#S` uses it to retire a stale completion before
    /// posting the next request and to prove the completion it took was
    /// the one it posted.
    pub queue_state: fn(unit: usize) -> (bool, u16),
    /// Retire a completion the IRQ did not deliver: `Some(result)` when a
    /// used entry was waiting, `None` when none was.  The device's verdict
    /// travels so UNSUP stays distinct from IOERR and a device fault.
    pub poll: fn(unit: usize) -> Option<Result<()>>,
}

/// Units this era's kernel takes (the `XFER` slots).
pub const MAX_UNITS: usize = 4;

// Plan 9 Qid type bytes (sys/include/libc.h).
const QTDIR: u8 = 0x80;
const QTFILE: u8 = 0x00;

// The qid path's fields (devsd.c:31-70).  QRAW (5) is not served.
const QTOPDIR: u64 = 1;
const QTOPCTL: u64 = 2;
const QUNITDIR: u64 = 3;
const QCTL: u64 = 4;
const QPART: u64 = 6;
const PART_SHIFT: u32 = 4;
const UNIT_SHIFT: u32 = 12;
const DEV_SHIFT: u32 = 20;
/// The controller letter (9/pc/sdvirtio.c asks for `F`).
const DEV_LETTER: u8 = b'F';

fn qid(dev: u8, unit: usize, part: usize, typ: u64) -> u64 {
    (u64::from(dev) << DEV_SHIFT)
        | ((unit as u64 & 0xFF) << UNIT_SHIFT)
        | ((part as u64 & 0xFF) << PART_SHIFT)
        | typ
}
fn qtype(path: u64) -> u64 {
    path & 0xF
}
fn qpart(path: u64) -> usize {
    ((path >> PART_SHIFT) & 0xFF) as usize
}
fn qunit(path: u64) -> usize {
    ((path >> UNIT_SHIFT) & 0xFF) as usize
}

/// One call's ceiling (sd.h:136, SDmaxio).
pub const SDMAXIO: usize = 2 * 1024 * 1024;
/// The partition array's first size and its growth step (sd.h:137).
const SDNPART: usize = 16;
/// The most partition slots a unit takes (devsd.c:51, NPart).
const NPART: usize = 256;
/// A partition name's ceiling, bytes.
const NAME_MAX: usize = 64;
/// A sector, in bytes (BLK_SIZE is never negotiated).
const SECSIZE: u64 = 512;
/// One request's data, in bytes.
const BOUNCE_LEN: usize = (BLK_MAX_SECTORS * BLK_SECTOR) as usize;

// The donor's error words (port/error.h), behind the device prefix.
pub const EIO: &str = "devsd: i/o error";
/// A device refusing a FLUSH (virtio UNSUP, or an unproven cache barrier).
/// `std`'s errstr classification maps "not implement" to `Unsupported`.
pub const EUNSUP: &str = "devsd: flush unsupported: not implemented";
const EBADCTL: &str = "devsd: bad process or channel control request";
const ECHANGE: &str = "devsd: media or partition has changed";
const ENONEXIST: &str = "devsd: file does not exist";
const EPERM: &str = "devsd: permission denied";
const ENOTDIR: &str = "devsd: not a directory";
const EISDIR: &str = "devsd: file is a directory";
const EBADSPEC: &str = "devsd: bad attach specifier";
const ENOMEM: &str = "devsd: kernel allocate failed";
const ENODEV: &str = "devsd: no block device bound";

// ---------------------------------------------------------------------------
// The table: the units, their partitions and the driver ops (syscalls only).
// ---------------------------------------------------------------------------

/// One partition slot (sd.h:20-27, SDpart).
struct Part {
    valid: bool,
    vers: u32,
    start: u64,
    end: u64,
    name: [u8; NAME_MAX],
    name_len: usize,
}

impl Part {
    const fn empty() -> Part {
        Part { valid: false, vers: 0, start: 0, end: 0, name: [0; NAME_MAX], name_len: 0 }
    }

    fn name(&self) -> &[u8] {
        &self.name[..self.name_len]
    }

    fn set_name(&mut self, name: &[u8]) -> Result<()> {
        if name.len() > self.name.len() {
            return Err("devsd: partition name too long");
        }
        self.name[..name.len()].copy_from_slice(name);
        self.name_len = name.len();
        Ok(())
    }
}

/// One unit (sd.h:29-45, SDunit, as a fixed disk has it): the capacity, the
/// version a media change would bump, and the partition slots.
struct Unit {
    sectors: u64,
    vers: u32,
    /// The allocated slots, valid or not — 16 once the first partition is
    /// added, grown by 16 to at most NPART.
    parts: Vec<Part>,
}

struct Table {
    ops: SdDriverOps,
    units: Vec<Unit>,
}

static TABLE: Lock<Option<Table>> = Lock::new("devsd", None);

/// Run `f` over the table (the device-top lock: syscall context, and
/// allocation under it is the device-top precedent).
fn with_table<R>(f: impl FnOnce(&mut Table) -> Result<R>) -> Result<R> {
    let node = LockNode::new();
    let mut guard = TABLE.lock(&node);
    match guard.as_mut() {
        Some(table) => f(table),
        None => Err(ENODEV),
    }
}

/// sdaddpart (devsd.c:73-134): find the slot, refuse a name reused with
/// other bounds, check the range, fill the slot.  The donor's search for a
/// duplicate stops at the first free slot — kept, and pinned.
fn addpart(unit: &mut Unit, name: &[u8], start: u64, end: u64) -> Result<()> {
    if name.is_empty()
        || name == b"."
        || name == b".."
        || name == b"ctl"
        || name.contains(&b'/')
        || name.contains(&0)
    {
        return Err(EBADCTL);
    }
    // Check name not already used and look for a free slot (devsd.c:83-98).
    let mut partno: Option<usize> = None;
    if !unit.parts.is_empty() {
        for (i, pp) in unit.parts.iter().enumerate() {
            if !pp.valid {
                partno = Some(i);
                break;
            }
            if pp.name() == name {
                if pp.start == start && pp.end == end {
                    return Ok(());
                }
                return Err(EBADCTL);
            }
        }
    } else {
        unit.parts.resize_with(SDNPART, Part::empty);
        partno = Some(0);
    }
    // No free slot: grow the array (devsd.c:110-120).
    let partno = match partno {
        Some(i) => i,
        None => {
            if unit.parts.len() >= NPART {
                return Err(ENOMEM);
            }
            let n = unit.parts.len();
            unit.parts.resize_with(n + SDNPART, Part::empty);
            n
        }
    };
    // Check size and extent are valid (devsd.c:125-126).
    if start > end || end > unit.sectors {
        return Err(EIO);
    }
    let pp = &mut unit.parts[partno];
    pp.start = start;
    pp.end = end;
    pp.set_name(name)?;
    pp.valid = true;
    Ok(())
}

/// sddelpart (devsd.c:136-158): the FIRST slot whose name matches, valid
/// or not, goes invalid and its version moves — an open file of it then
/// answers Echange. Permission to write ctl is checked at open.
fn delpart(unit: &mut Unit, name: &[u8]) -> Result<()> {
    let Some(pp) = unit.parts.iter_mut().find(|pp| pp.name() == name) else {
        return Err(EBADCTL);
    };
    pp.valid = false;
    pp.vers = pp.vers.wrapping_add(1);
    Ok(())
}

/// The bind's publication call (the devether publish_driver idiom): the
/// devices are live and `data` spans each one.  Boot context, once; a
/// second publication is a boot bug.
pub fn publish_driver(ops: SdDriverOps) {
    assert!(ops.units <= MAX_UNITS, "devsd: more units than transfer slots");
    let mut table = Table {
        ops,
        units: (0..ops.units)
            .map(|i| Unit { sectors: (ops.capacity)(i), vers: 0, parts: Vec::new() })
            .collect(),
    };
    // sdinitpart's first act for an on-line disk (devsd.c:201-203): the
    // `data` partition over the whole unit.
    for unit in &mut table.units {
        let sectors = unit.sectors;
        // The range is the unit's own, so the only refusal left is a name
        // that does not fit — five bytes.
        addpart(unit, b"data", 0, sectors).expect("devsd: the data partition");
    }
    let node = LockNode::new();
    {
        let mut guard = TABLE.lock(&node);
        assert!(guard.is_none(), "devsd: driver published twice");
        *guard = Some(table);
    }
    install_waiter_lists(unit_waiter_lists());
}

/// Register a named partition `[start, end)` (in 512-byte sectors) on `unit`.
pub fn register_partition(unit: usize, name: &[u8], start: u64, end: u64) -> Result<()> {
    with_table(|table| {
        let u = table.units.get_mut(unit).ok_or(ENONEXIST)?;
        addpart(u, name, start, end)
    })
}

/// Parse an MBR sector 0 and register its non-empty primary partitions as
/// `p1`..`p4`, plus convenience aliases `boot` (first FAT partition) and
/// `fossil` (first Plan 9 `0x39` / Linux `0x83` partition, or `p2` if non-FAT).
pub fn register_mbr_partitions(unit: usize, mbr: &[u8; 512]) {
    if mbr[510] != 0x55 || mbr[511] != 0xAA {
        return;
    }
    let mut boot_added = false;
    let mut fossil_added = false;
    const NAMES: [&[u8]; 4] = [b"p1", b"p2", b"p3", b"p4"];
    for (idx, pname) in NAMES.iter().enumerate() {
        let off = 446 + idx * 16;
        let ptype = mbr[off + 4];
        let start = u64::from(u32::from_le_bytes([
            mbr[off + 8],
            mbr[off + 9],
            mbr[off + 10],
            mbr[off + 11],
        ]));
        let count = u64::from(u32::from_le_bytes([
            mbr[off + 12],
            mbr[off + 13],
            mbr[off + 14],
            mbr[off + 15],
        ]));
        if ptype == 0 || ptype == 0xEE || count == 0 {
            continue;
        }
        let Some(end) = start.checked_add(count) else { continue };
        if register_partition(unit, pname, start, end).is_err() {
            continue;
        }
        let is_fat = matches!(ptype, 0x06 | 0x0B | 0x0C | 0x0E);
        if !boot_added && is_fat {
            boot_added = register_partition(unit, b"boot", start, end).is_ok();
        }
        let is_fossil = matches!(ptype, 0x39 | 0x83) || (idx == 1 && !is_fat);
        if !fossil_added && is_fossil {
            fossil_added = register_partition(unit, b"fossil", start, end).is_ok();
        }
    }
}

/// Parse a GPT primary header (LBA 1) plus its partition entry array and
/// register every named partition on `unit`.  The RV2 vendor boot chain
/// names firmware partitions (`opensbi`, `uboot`, `bootfs`), so the SD
/// unit exposes those same names as `#S/sdF0/<name>` files.
pub fn register_gpt_partitions(unit: usize, bytes: &[u8]) {
    if bytes.len() < 512 || &bytes[..8] != b"EFI PART" {
        return;
    }
    let read_u32 = |at: usize| -> Option<u32> {
        bytes.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    };
    let read_u64 = |at: usize| -> Option<u64> {
        bytes.get(at..at + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    };
    let header_size = read_u32(12).unwrap_or(0);
    if header_size < 92 || header_size > 512 {
        return;
    }
    let entries_lba = read_u64(72).unwrap_or(0);
    let entry_count = read_u32(80).unwrap_or(0);
    let entry_size = read_u32(84).unwrap_or(0);
    if entries_lba < 2 || entry_count == 0 || entry_count > 256 || entry_size < 128 {
        return;
    }
    let Some(table_start) = (entries_lba - 1)
        .checked_mul(512)
        .and_then(|v| usize::try_from(v).ok())
    else {
        return;
    };
    let table_len = (entry_count as usize).saturating_mul(entry_size as usize);
    if table_start.checked_add(table_len).is_none_or(|end| end > bytes.len()) {
        return;
    }
    for index in 0..entry_count as usize {
        let at = table_start + index * entry_size as usize;
        let entry = &bytes[at..at + entry_size as usize];
        if entry[..16].iter().all(|b| *b == 0) {
            continue;
        }
        let first = u64::from_le_bytes(entry[32..40].try_into().unwrap());
        let last = u64::from_le_bytes(entry[40..48].try_into().unwrap());
        if last < first {
            continue;
        }
        let mut name = Vec::new();
        for chunk in entry[56..128].chunks_exact(2) {
            let unit_code = u16::from_le_bytes([chunk[0], chunk[1]]);
            if unit_code == 0 {
                break;
            }
            if !(0x20..=0x7e).contains(&unit_code) || name.len() >= 64 {
                name.clear();
                break;
            }
            name.push(unit_code as u8);
        }
        if name.is_empty() {
            continue;
        }
        if let Some(end) = last.checked_add(1) {
            let _ = register_partition(unit, &name, first, end);
        }
    }
}

/// The units' waiter lists, each with its capacity already taken:
/// [`MAX_WAITERS`] is a process a slot at the most (a registration is one
/// entry a pid), so a later registration only pushes.
fn unit_waiter_lists() -> [Vec<u64>; MAX_UNITS] {
    core::array::from_fn(|_| Vec::with_capacity(crate::MAX_WAITERS))
}

/// Build the waiter lists outside XFER. Both allocation and dropping the
/// last owner of a buffer take the heap lock, ranked below XFER.
fn install_waiter_lists(waiters: [Vec<u64>; MAX_UNITS]) {
    let node = LockNode::new();
    // What the lists replace leaves the lock in hand, and is dropped below it.
    let replaced = {
        let mut xfer = XFER.lock(&node);
        let mut replaced = [const { Vec::new() }; MAX_UNITS];
        for (u, (list, old)) in xfer.iter_mut().zip(waiters.into_iter().zip(replaced.iter_mut())) {
            *old = core::mem::replace(&mut u.owner_waiters, list);
        }
        replaced
    };
    drop(replaced);
}

/// A unit's waiter list capacity, for the pin that says a registration
/// only ever pushes.
#[cfg(test)]
pub(crate) fn waiter_capacity(unit: usize) -> Option<usize> {
    let node = LockNode::new();
    let xfer = XFER.lock(&node);
    xfer.get(unit).map(|u| u.owner_waiters.capacity())
}

// ---------------------------------------------------------------------------
// The transfer side: each unit's owner, waiters and completion (the IRQ
// handler's one port-side touch, through `completed`).
// ---------------------------------------------------------------------------

struct UnitXfer {
    /// The pid of the transfer in progress, if any.
    owner: Option<u64>,
    /// The pids waiting for the unit; its capacity is reserved at publish.
    owner_waiters: Vec<u64>,
    /// The owner's registration for its outstanding request.
    io_waiter: Option<u64>,
    /// The completion the IRQ side recorded, for the owner to take.
    done: Option<Result<()>>,
    /// A request posted and not yet retired.  A late or duplicate
    /// completion is dropped rather than satisfying the next request.
    in_flight: bool,
}

impl UnitXfer {
    const fn new() -> UnitXfer {
        UnitXfer {
            owner: None,
            owner_waiters: Vec::new(),
            io_waiter: None,
            done: None,
            in_flight: false,
        }
    }
}

/// `completed` and the waiter share `BlkIrq`. Check completion and register
/// under one guard to avoid a lost wake. Never allocate, free, call a hook
/// or enter the driver while holding it.
static XFER: IrqSpinLock<[UnitXfer; MAX_UNITS]> =
    IrqSpinLock::new("devsd_xfer", LockRank::BlkIrq, [const { UnitXfer::new() }; MAX_UNITS]);

/// The IRQ side's entry (the arch handler calls it AFTER its own lock
/// drops): record the completion of the unit's outstanding request with
/// the device's verdict and wake the owner, outside the lock — the wake
/// hook takes PROC_TABLE.  Interrupt context: no print beyond one bounded
/// `iprint!` on a fault.
pub fn completed_status(unit: usize, result: Result<()>) {
    let node = LockNode::new();
    let waiter = {
        let mut guard = XFER.lock(&node);
        let Some(u) = guard.get_mut(unit) else { return };
        if !u.in_flight {
            return;
        }
        u.in_flight = false;
        u.done = Some(result);
        u.io_waiter.take()
    };
    let Some(pid) = waiter else { return };
    if let Ok(h) = hooks() {
        (h.wake)(&[pid]);
    }
}

/// Boolean completion entry (ordinary failure is EIO); UNSUP and device
/// faults use [`completed_status`].
pub fn completed(unit: usize, ok: bool) {
    completed_status(unit, if ok { Ok(()) } else { Err(EIO) });
}

/// Take the unit for one transfer, parking until its owner releases it
/// (devpipe's blocking loop: the note probe, then under the lock the
/// check and the registration after `prepare_block`, then the lock
/// dropped and the park).
fn acquire(unit: usize) -> Result<()> {
    let h = hooks()?;
    let pid = (h.current)();
    let node = LockNode::new();
    loop {
        if (h.note_pending)() {
            return Err("interrupted");
        }
        {
            let mut guard = XFER.lock(&node);
            let Some(u) = guard.get_mut(unit) else { return Err(ENONEXIST) };
            if u.owner.is_none() {
                u.owner = Some(pid);
                // Nothing of ours is outstanding: no completion is ours to take.
                u.done = None;
                u.in_flight = false;
                return Ok(());
            }
            crate::smp::prepare_block();
            if !u.owner_waiters.contains(&pid) {
                u.owner_waiters.push(pid);
            }
        }
        (h.block)();
    }
}

/// Release the unit and wake its waiters in batches (a waiter re-checks
/// and either takes the unit or registers again).
fn release(unit: usize) {
    let node = LockNode::new();
    let h = hooks().ok();
    loop {
        let mut pids = [0u64; crate::WAKE_BATCH];
        let n = {
            let mut guard = XFER.lock(&node);
            let Some(u) = guard.get_mut(unit) else { return };
            u.owner = None;
            u.in_flight = false;
            let mut n = 0;
            while n < pids.len() {
                let Some(pid) = u.owner_waiters.pop() else { break };
                pids[n] = pid;
                n += 1;
            }
            n
        };
        if n == 0 {
            return;
        }
        if let Some(h) = h {
            (h.wake)(&pids[..n]);
        }
    }
}

/// Wait for the outstanding request's completion.  A request once posted
/// is waited for: a note does not abandon it, because its completion
/// would then be taken by the next transfer (the module header).
fn wait_done(ops: SdDriverOps, unit: usize, req: BlkReq) -> Result<()> {
    let h = hooks()?;
    let pid = (h.current)();
    let node = LockNode::new();
    let mut spins = 0u32;
    loop {
        if spins == 4096 {
            crate::println!(
                "swap: #S wait stuck unit={unit} type={} sector={} state={:?}",
                req.typ,
                req.sector,
                (ops.queue_state)(unit)
            );
        }
        spins = spins.wrapping_add(1);
        {
            let mut guard = XFER.lock(&node);
            let Some(u) = guard.get_mut(unit) else { return Err(ENONEXIST) };
            if let Some(result) = u.done.take() {
                return result;
            }
            crate::smp::prepare_block();
            u.io_waiter = Some(pid);
        }
        if let Some(result) = (ops.poll)(unit) {
            completed_status(unit, result);
            continue;
        }
        (h.block)();
    }
}

/// Post one request and wait for it.
///
/// The driver queue is one request deep.  A completion the previous caller
/// did not reap is allowed to drain here, and the used-ring position proves
/// the `done` this call takes belongs to this request rather than to a late
/// duplicate of the last one.
fn request(ops: SdDriverOps, unit: usize, req: BlkReq, data: SdData<'_>) -> Result<()> {
    let mut spins = 0u32;
    while (ops.queue_state)(unit).0 {
        if let Some(result) = (ops.poll)(unit) {
            // The previous request's used entry was waiting with no IRQ
            // left to deliver it; retire it and let the queue go on.
            completed_status(unit, result);
        }
        if spins == 4096 {
            crate::println!(
                "swap: #S busy-wait unit={unit} next_type={} next_sector={} state={:?}",
                req.typ,
                req.sector,
                (ops.queue_state)(unit)
            );
        }
        if spins.is_multiple_of(1024) {
            let _ = crate::kproc::sleep_ms(1);
        }
        spins = spins.wrapping_add(1);
    }
    let before = (ops.queue_state)(unit).1;
    {
        let node = LockNode::new();
        let mut guard = XFER.lock(&node);
        let Some(u) = guard.get_mut(unit) else { return Err(ENONEXIST) };
        u.done = None;
        u.in_flight = true;
    }
    if let Err(err) = (ops.post)(unit, req, data) {
        let node = LockNode::new();
        let (owner, waiter) = {
            let mut guard = XFER.lock(&node);
            match guard.get_mut(unit) {
                Some(u) => {
                    u.in_flight = false;
                    (u.owner, u.io_waiter)
                }
                None => (None, None),
            }
        };
        crate::println!(
            "swap: #S post failed unit={unit} type={} sector={} owner={owner:?} waiter={waiter:?}: {err}",
            req.typ,
            req.sector
        );
        return Err(err);
    }
    loop {
        wait_done(ops, unit, req)?;
        if (ops.queue_state)(unit).1 != before {
            return Ok(());
        }
        // A stale completion satisfied the wait; the real one is still
        // coming.  Record a fresh wait without re-posting.
    }
}

/// Issue one FLUSH request on a held unit and wait for its real status.
fn flush_unit(ops: SdDriverOps, unit: usize) -> Result<()> {
    request(ops, unit, BlkReq { typ: VIRTIO_BLK_T_FLUSH, sector: 0 }, SdData::None)
}

/// Discard `sectors` at `sector` in at most [`BLK_MAX_SECTORS`]
/// requests.  The caller holds the unit.
fn discard_sectors(ops: SdDriverOps, unit: usize, mut sector: u64, mut sectors: u32) -> Result<()> {
    while sectors > 0 {
        let n = sectors.min(BLK_MAX_SECTORS);
        request(
            ops,
            unit,
            BlkReq { typ: VIRTIO_BLK_T_DISCARD, sector },
            SdData::Discard { sectors: n },
        )?;
        sector = sector.saturating_add(u64::from(n));
        sectors -= n;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// One call's bounds and its chunks — sdbio's arithmetic (devsd.c:781-855),
// pure and pinned beside the device.
// ---------------------------------------------------------------------------

/// What one call transfers (devsd.c:781-813): the first sector `bno`
/// (absolute, the partition's start added), how many sectors it touches
/// `nb`, where the request begins inside the first sector `offset`, and
/// how many bytes of the caller's buffer move `len`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Transfer {
    /// The first sector, absolute (the partition's start added).
    pub bno: u64,
    /// How many sectors the call touches, after both clips.
    pub nb: u64,
    /// Where the request begins inside its first sector.
    pub offset: u64,
    /// How many bytes of the caller's buffer move.
    pub len: usize,
}

/// Round the byte range out to whole sectors for the driver. `read_chunks`
/// and `write_chunks` bounce partial chunks. `None` is the "nothing to do"
/// arm (devsd.c:788-795): the first sector is at or past the partition's
/// end, or no sector is touched — a read then returns 0 and a write is
/// "i/o error".
pub(crate) fn plan_transfer(start: u64, end: u64, off: u64, len: usize) -> Option<Transfer> {
    // bno = (off/secsize) + pp->start;
    let bno = (off / SECSIZE).saturating_add(start);
    // nb = ((off+len+secsize-1)/secsize) + pp->start - bno;  — the same
    // count without the C's wrapping sum: the sectors a byte range of
    // `len` from the offset's place in its sector touches.  (The caller's
    // offsets can be anything, a negative one included, so no sum here
    // can overflow: off%512 + len stays under 2^33.)
    let mut nb = (off % SECSIZE + len as u64).div_ceil(SECSIZE);
    // max = SDmaxio/secsize; if(nb > max) nb = max;
    let max = SDMAXIO as u64 / SECSIZE;
    if nb > max {
        nb = max;
    }
    // if(bno+nb > pp->end) nb = pp->end - bno;  (the C's unsigned wrap when
    // bno is past the end is caught by the next test either way)
    if bno.saturating_add(nb) > end {
        nb = end.saturating_sub(bno);
    }
    if bno >= end || nb == 0 {
        return None;
    }
    // offset = off%secsize; if(offset+len > nb*secsize) len = nb*secsize - offset;
    let offset = off % SECSIZE;
    let len =
        if offset + len as u64 > nb * SECSIZE { (nb * SECSIZE - offset) as usize } else { len };
    Some(Transfer { bno, nb, offset, len })
}

/// One request: the sectors it moves and the bytes of the caller's buffer
/// it covers — `buf.pos..buf.pos + (to - from)` lands at `from..to` of the
/// request's data.  A full chunk is one the request covers whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Chunk {
    /// The first sector, absolute.
    pub sector: u64,
    /// The sectors it moves (1..=8).
    pub nsec: u64,
    pub from: usize,
    pub to: usize,
    /// Where it begins in the caller's buffer.
    pub pos: usize,
    pub full: bool,
}

impl Chunk {
    /// Its byte count in the unit's slot page.
    pub fn bytes(&self) -> usize {
        (self.nsec * SECSIZE) as usize
    }
}

/// The next chunk of a transfer, or None when its sectors are exhausted.
/// The cursors: `sector` and `left` walk the sectors, `region` is the
/// byte offset of the chunk inside what the transfer touches, `pos` the
/// bytes of the caller's buffer already moved.
pub(crate) fn next_chunk(
    t: &Transfer,
    sector: &mut u64,
    left: &mut u64,
    region: &mut u64,
    pos: &mut usize,
) -> Option<Chunk> {
    if *left == 0 {
        return None;
    }
    let nsec = (*left).min(u64::from(BLK_MAX_SECTORS));
    let bytes = nsec * SECSIZE;
    let from = (t.offset.max(*region) - *region) as usize;
    let to = ((t.offset + t.len as u64).min(*region + bytes) - *region) as usize;
    let chunk =
        Chunk { sector: *sector, nsec, from, to, pos: *pos, full: from == 0 && to as u64 == bytes };
    *pos += to - from;
    *sector += nsec;
    *left -= nsec;
    *region += bytes;
    Some(chunk)
}

/// A file's version as the donor computes it (devsd.c:797, sd2gen): the
/// unit's and the partition's.  (The sums wrap: four billion deletions of
/// one partition are nobody's plan, and a kernel that panics on one is
/// worse than a version that repeats.)
fn file_vers(unit_vers: u32, part_vers: u32) -> u32 {
    unit_vers.wrapping_add(part_vers)
}

/// What a transfer needs from the table, read once under it: the driver
/// and the partition's extent.  A stale open file answers Echange here
/// (devsd.c:766-768), before the unit is taken.
fn extent(unit: usize, part: usize, vers: u32) -> Result<(SdDriverOps, u64, u64)> {
    with_table(|table| {
        let u = table.units.get(unit).ok_or(ENONEXIST)?;
        let pp = u.parts.get(part).ok_or(ENONEXIST)?;
        // The donor's one test (devsd.c:766-768): a deleted partition's
        // version moved, so its open files answer Echange — not "does not
        // exist", which is a walk's answer.
        if file_vers(u.vers, pp.vers) != vers {
            return Err(ECHANGE);
        }
        if !pp.valid {
            return Err(ENONEXIST);
        }
        Ok((table.ops, pp.start, pp.end))
    })
}

/// A `#S` partition as the authenticated Tier-2 block seam.  Every transfer
/// is whole 4 KiB blocks (or a contiguous run of them), sector-aligned, and
/// the device's one-request queue is already preallocated by the bind, so no
/// page-out path allocates a request or a bounce page for these transfers.
pub struct DevsdSwapDev {
    ops: SdDriverOps,
    unit: usize,
    start: u64,
    end: u64,
    blocks: u64,
}

impl DevsdSwapDev {
    fn byte_offset(&self, slot: u64, len: usize) -> core::result::Result<u64, SwapBlkError> {
        if len == 0 || !len.is_multiple_of(BLOCK_SIZE) {
            return Err(SwapBlkError::BadSlot);
        }
        let count = (len / BLOCK_SIZE) as u64;
        if slot.checked_add(count).is_none_or(|end| end > self.blocks) {
            return Err(SwapBlkError::BadSlot);
        }
        slot.checked_mul(BLOCK_SIZE as u64).ok_or(SwapBlkError::BadSlot)
    }
}

/// Map a device refusal to the swap seam's error, keeping an unsupported
/// barrier distinct from a generic I/O failure.
fn swap_error(err: &'static str) -> SwapBlkError {
    if err.contains("not implement") { SwapBlkError::Unsupported } else { SwapBlkError::Io }
}

impl SwapBlockDev for DevsdSwapDev {
    fn sector_size(&self) -> usize {
        SECSIZE as usize
    }

    fn total_blocks(&self) -> u64 {
        self.blocks
    }

    fn read_block(&self, slot: u64, buf: &mut [u8]) -> core::result::Result<(), SwapBlkError> {
        let off = self.byte_offset(slot, buf.len())?;
        if let Err(err) = acquire(self.unit) {
            crate::println!("swap: #S read acquire slot={slot} failed: {err}");
            return Err(SwapBlkError::Io);
        }
        let result = read_chunks(self.ops, self.unit, self.start, self.end, buf, off);
        release(self.unit);
        match result {
            Ok(n) if n == buf.len() => Ok(()),
            Ok(n) => {
                crate::println!(
                    "swap: #S read short slot={slot} off={off} want={} got={n}",
                    buf.len()
                );
                Err(SwapBlkError::Io)
            }
            Err(err) => {
                let pid = hooks().ok().map_or(0, |h| (h.current)());
                crate::println!(
                    "swap: #S read error slot={slot} off={off} len={} pid={pid}: {err}",
                    buf.len()
                );
                Err(swap_error(err))
            }
        }
    }

    fn write_block(&self, slot: u64, buf: &[u8]) -> core::result::Result<(), SwapBlkError> {
        let off = self.byte_offset(slot, buf.len())?;
        if let Err(err) = acquire(self.unit) {
            crate::println!("swap: #S write acquire slot={slot} failed: {err}");
            return Err(SwapBlkError::Io);
        }
        let result = write_chunks(self.ops, self.unit, self.start, self.end, buf, off);
        release(self.unit);
        match result {
            Ok(n) if n == buf.len() => Ok(()),
            Ok(n) => {
                crate::println!(
                    "swap: #S write short slot={slot} off={off} want={} got={n}",
                    buf.len()
                );
                Err(SwapBlkError::Io)
            }
            Err(err) => {
                let pid = hooks().ok().map_or(0, |h| (h.current)());
                crate::println!(
                    "swap: #S write error slot={slot} off={off} len={} pid={pid}: {err}",
                    buf.len()
                );
                Err(swap_error(err))
            }
        }
    }

    fn flush(&self) -> core::result::Result<(), SwapBlkError> {
        // #S exposes a FLUSH primitive only; it owns no journal/commit
        // semantics.  The burst journal lives in port::burst and requires
        // this explicit barrier.
        match (self.ops.durability)(self.unit) {
            SdDurability::WriteThrough => {
                acquire(self.unit).map_err(|_| SwapBlkError::Io)?;
                release(self.unit);
                Ok(())
            }
            SdDurability::Flush => {
                acquire(self.unit).map_err(|_| SwapBlkError::Io)?;
                let result = flush_unit(self.ops, self.unit);
                release(self.unit);
                result.map_err(swap_error)
            }
            SdDurability::Unsupported => Err(SwapBlkError::Unsupported),
        }
    }

    fn write_block_fua(&self, slot: u64, buf: &[u8]) -> core::result::Result<(), SwapBlkError> {
        let off = self.byte_offset(slot, buf.len())?;
        let durability = (self.ops.durability)(self.unit);
        if durability == SdDurability::Unsupported {
            return Err(SwapBlkError::Unsupported);
        }
        if let Err(err) = acquire(self.unit) {
            crate::println!("swap: #S fua write acquire slot={slot} failed: {err}");
            return Err(SwapBlkError::Io);
        }
        let result = write_chunks(self.ops, self.unit, self.start, self.end, buf, off)
            .and_then(|n| {
                if n != buf.len() {
                    return Err("short fua write");
                }
                match durability {
                    SdDurability::WriteThrough => Ok(()),
                    SdDurability::Flush => flush_unit(self.ops, self.unit),
                    SdDurability::Unsupported => Err(EUNSUP),
                }
            });
        release(self.unit);
        result.map_err(swap_error)
    }

    fn discard_block(&self, slot: u64) -> core::result::Result<(), SwapBlkError> {
        if slot >= self.blocks {
            return Err(SwapBlkError::BadSlot);
        }
        let sectors_per_block = (BLOCK_SIZE / SECSIZE as usize) as u64;
        let offset_sectors = slot.checked_mul(sectors_per_block).ok_or(SwapBlkError::BadSlot)?;
        let sector = self.start.checked_add(offset_sectors).ok_or(SwapBlkError::BadSlot)?;
        let sectors = sectors_per_block as u32;
        if sector.checked_add(u64::from(sectors)).is_none_or(|end| end > self.end) {
            return Err(SwapBlkError::BadSlot);
        }
        acquire(self.unit).map_err(|_| SwapBlkError::Io)?;
        let result = discard_sectors(self.ops, self.unit, sector, sectors);
        release(self.unit);
        result.map_err(swap_error)
    }
}

/// Swap requires a trusted `#S` partition opened `ORDWR`. Mesh channels
/// receive a separate error because they use a dedicated ring.
pub fn open_swap_device(c: &Chan) -> Result<Arc<dyn SwapBlockDev>> {
    if c.untrusted_wire {
        return Err(crate::swap::SWAP_BAD_CHANNEL_MSG);
    }
    if c.dev == DEV_MESH {
        return Err(crate::swap::SWAP_M_RING_MSG);
    }
    if c.dev != DEV_SD || c.qid.typ != QTFILE || qtype(c.qid.path) != QPART {
        return Err(crate::swap::SWAP_BAD_CHANNEL_MSG);
    }
    if c.mode & OMASK != ORDWR {
        return Err("swap: #S partition must be open ORDWR");
    }
    let unit = qunit(c.qid.path);
    let part = qpart(c.qid.path);
    let (ops, start, end) = extent(unit, part, c.qid.vers)?;
    let blocks = end.saturating_sub(start) / (BLOCK_SIZE as u64 / SECSIZE);
    if blocks == 0 {
        return Err("swap: #S partition is smaller than one 4 KiB block");
    }
    Ok(Arc::new(DevsdSwapDev { ops, unit, start, end, blocks }))
}

/// Explicit durability barrier for an open `#S` partition file.  The
/// channel must name a valid, non-stale partition; the unit's published
/// [`SdDurability`] decides whether that is a serialized write-through
/// success, a real FLUSH waited on for completion, or an unsupported
/// refusal that never returns success.
pub fn sync(c: &Chan) -> Result<()> {
    if c.untrusted_wire {
        return Err("sync: untrusted channel cannot sync");
    }
    if c.dev != DEV_SD || c.qid.typ != QTFILE || qtype(c.qid.path) != QPART {
        return Err("sync: device does not implement sync");
    }
    let unit = qunit(c.qid.path);
    let part = qpart(c.qid.path);
    let (ops, _start, _end) = extent(unit, part, c.qid.vers)?;
    match (ops.durability)(unit) {
        SdDurability::WriteThrough => {
            acquire(unit)?;
            release(unit);
            Ok(())
        }
        SdDurability::Flush => {
            acquire(unit)?;
            let result = flush_unit(ops, unit);
            release(unit);
            result
        }
        SdDurability::Unsupported => Err(EUNSUP),
    }
}

#[cfg(test)]
pub(crate) fn swap_dev_for_extent_test(start: u64, end: u64) -> Result<Arc<dyn SwapBlockDev>> {
    let ops = with_table(|table| Ok(table.ops))?;
    let blocks = end.saturating_sub(start) / (BLOCK_SIZE as u64 / SECSIZE);
    if blocks == 0 {
        return Err("swap: #S partition is smaller than one 4 KiB block");
    }
    Ok(Arc::new(DevsdSwapDev { ops, unit: 0, start, end, blocks }))
}

#[cfg(test)]
pub(crate) fn swap_dev_with_blocks_for_test(
    start: u64,
    end: u64,
    blocks: u64,
) -> Result<Arc<dyn SwapBlockDev>> {
    let ops = with_table(|table| Ok(table.ops))?;
    Ok(Arc::new(DevsdSwapDev { ops, unit: 0, start, end, blocks }))
}

/// A read's chunks: a full one lands in the caller's buffer straight from
/// the slot page, a partial one through a bounce page.
fn read_chunks(
    ops: SdDriverOps,
    unit: usize,
    start: u64,
    end: u64,
    buf: &mut [u8],
    off: u64,
) -> Result<usize> {
    let Some(t) = plan_transfer(start, end, off, buf.len()) else { return Ok(0) };
    let (mut sector, mut left, mut region, mut pos) = (t.bno, t.nb, 0u64, 0usize);
    while let Some(chunk) = next_chunk(&t, &mut sector, &mut left, &mut region, &mut pos) {
        let bytes = chunk.bytes();
        let req = BlkReq { typ: VIRTIO_BLK_T_IN, sector: chunk.sector };
        let data = SdData::Read { len: bytes as u32 };
        if chunk.full {
            request(ops, unit, req, data)?;
            (ops.take)(unit, &mut buf[chunk.pos..chunk.pos + bytes])?;
        } else {
            let mut bounce = alloc::vec![0u8; BOUNCE_LEN];
            request(ops, unit, req, data)?;
            (ops.take)(unit, &mut bounce[..bytes])?;
            let n = chunk.to - chunk.from;
            buf[chunk.pos..chunk.pos + n].copy_from_slice(&bounce[chunk.from..chunk.to]);
        }
    }
    Ok(pos)
}

/// A write's chunks: a full one goes from the caller's buffer straight to
/// the slot page; a partial one reads the chunk first and mends it — and
/// never past the partition's last sector, since `plan_transfer` clipped
/// the sectors to it.  One FLUSH closes the call on a unit that needs it
/// (`SdDriverOps::flush_after_write`): it covers every OUT the call posted.
fn write_chunks(
    ops: SdDriverOps,
    unit: usize,
    start: u64,
    end: u64,
    buf: &[u8],
    off: u64,
) -> Result<usize> {
    let Some(t) = plan_transfer(start, end, off, buf.len()) else { return Err(EIO) };
    let (mut sector, mut left, mut region, mut pos) = (t.bno, t.nb, 0u64, 0usize);
    while let Some(chunk) = next_chunk(&t, &mut sector, &mut left, &mut region, &mut pos) {
        let bytes = chunk.bytes();
        let req = BlkReq { typ: VIRTIO_BLK_T_OUT, sector: chunk.sector };
        if chunk.full {
            request(ops, unit, req, SdData::Write(&buf[chunk.pos..chunk.pos + bytes]))?;
        } else {
            let mut bounce = alloc::vec![0u8; BOUNCE_LEN];
            request(
                ops,
                unit,
                BlkReq { typ: VIRTIO_BLK_T_IN, sector: chunk.sector },
                SdData::Read { len: bytes as u32 },
            )?;
            (ops.take)(unit, &mut bounce[..bytes])?;
            let n = chunk.to - chunk.from;
            bounce[chunk.from..chunk.to].copy_from_slice(&buf[chunk.pos..chunk.pos + n]);
            request(ops, unit, req, SdData::Write(&bounce[..bytes]))?;
        }
    }
    if (ops.flush_after_write)(unit) {
        request(ops, unit, BlkReq { typ: VIRTIO_BLK_T_FLUSH, sector: 0 }, SdData::None)?;
    }
    Ok(t.len)
}

/// sdbio (devsd.c:731-855), a read: the unit taken for the whole call,
/// the stale file refused, the chunks moved, the unit released on every
/// path.
fn sdbio_read(c: &Chan, buf: &mut [u8], off: u64) -> Result<usize> {
    let (unit, part) = (qunit(c.qid.path), qpart(c.qid.path));
    let (ops, start, end) = extent(unit, part, c.qid.vers)?;
    acquire(unit)?;
    let result = read_chunks(ops, unit, start, end, buf, off);
    release(unit);
    result
}

/// sdbio, a write: the same, and "i/o error" where a read finds nothing
/// (devsd.c:788-790).
fn sdbio_write(c: &Chan, buf: &[u8], off: u64) -> Result<usize> {
    let (unit, part) = (qunit(c.qid.path), qpart(c.qid.path));
    let (ops, start, end) = extent(unit, part, c.qid.vers)?;
    acquire(unit)?;
    let result = write_chunks(ops, unit, start, end, buf, off);
    release(unit);
    result
}

// ---------------------------------------------------------------------------
// attach + the file tree
// ---------------------------------------------------------------------------

/// attach (devsd.c:610-643): an empty spec is the root; otherwise `sdF<n>`
/// roots the channel at that unit's directory.
pub fn attach(spec: &[u8]) -> Result<Chan> {
    let mut c = Chan::new(DEV_SD, Qid { path: QTOPDIR, vers: 0, typ: QTDIR }, 0);
    c.path = b"#S".to_vec();
    if spec.is_empty() {
        return Ok(c);
    }
    if spec.len() < 3 || &spec[..2] != b"sd" {
        return Err(EBADSPEC);
    }
    if spec[2] != DEV_LETTER {
        return Err(ENONEXIST);
    }
    // strtol(&spec[3], &p, 0) into an int: no digit at all is Ebadspec.
    // (A 32-bit long on Plan 9 amd64 too — the devether readnum note.)
    let (value, digits) = strtol_bits(&spec[3..]);
    if digits == 0 {
        return Err(EBADSPEC);
    }
    let subno = value as u32 as u64;
    let units = with_table(|table| Ok(table.units.len()))?;
    if subno >= units as u64 {
        return Err(ENONEXIST);
    }
    c.qid = Qid { path: qid(DEV_LETTER, subno as usize, 0, QUNITDIR), vers: 0, typ: QTDIR };
    c.path.push(b'/');
    c.path.extend_from_slice(spec);
    Ok(c)
}

/// `sdF<n>` — the unit directories' names.
fn unit_name(unit: usize) -> Vec<u8> {
    let mut name = Vec::from(&b"sdF"[..]);
    name.extend(decu(unit as u64));
    name
}

/// The unit a directory name names, when there is one.
fn unit_of_name(name: &[u8]) -> Option<usize> {
    let digits = name.strip_prefix(b"sdF")?;
    let mut unit = 0usize;
    if digits.is_empty() {
        return None;
    }
    for &b in digits {
        if !b.is_ascii_digit() {
            return None;
        }
        unit = unit.checked_mul(10)?.checked_add(usize::from(b - b'0'))?;
    }
    Some(unit)
}

/// Walk one name component (devwalk over sdgen, devsd.c:472-608).
pub fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    if c.qid.typ != QTDIR {
        return Err(ENOTDIR);
    }
    if name.is_empty() || name.contains(&b'/') {
        return Err("devsd: walk takes a single name component");
    }
    let (path, typ) = match qtype(c.qid.path) {
        QTOPDIR => {
            if name == b"sdctl" {
                (qid(0, 0, 0, QTOPCTL), QTFILE)
            } else {
                let Some(unit) = unit_of_name(name) else { return Err(ENONEXIST) };
                let present = with_table(|table| Ok(unit < table.units.len()))?;
                if !present {
                    return Err(ENONEXIST);
                }
                (qid(DEV_LETTER, unit, 0, QUNITDIR), QTDIR)
            }
        }
        QUNITDIR => {
            let unit = qunit(c.qid.path);
            if name == b"ctl" {
                (qid(DEV_LETTER, unit, 0, QCTL), QTFILE)
            } else {
                // The first valid partition of that name.
                let part = with_table(|table| {
                    table
                        .units
                        .get(unit)
                        .ok_or(ENONEXIST)?
                        .parts
                        .iter()
                        .position(|pp| pp.valid && pp.name() == name)
                        .ok_or(ENONEXIST)
                })?;
                (qid(DEV_LETTER, unit, part, QPART), QTFILE)
            }
        }
        _ => return Err(ENOTDIR),
    };
    let mut nc = Chan::new(DEV_SD, Qid { path, vers: 0, typ }, 0);
    nc.path = c.path.clone();
    nc.path.push(b'/');
    nc.path.extend_from_slice(name);
    Ok(nc)
}

/// Open a walked chan (devopen's discipline + sdopen, devsd.c:657-704):
/// directories OREAD-only; the ctl files open for writing to the host
/// owner alone; the open records the file's version, which a deleted or
/// re-added partition then disagrees with.
pub fn open(c: &Chan, mode: u32) -> Result<Chan> {
    let access = mode & OMASK;
    let mut qid = c.qid;
    if qid.typ == QTDIR {
        if access != OREAD {
            return Err(EISDIR);
        }
    } else {
        let unit = qunit(qid.path);
        let part = qpart(qid.path);
        match qtype(qid.path) {
            QTOPCTL => {
                if access != OREAD && !crate::devcons::iseve()? {
                    return Err(EPERM);
                }
            }
            QCTL => {
                if access != OREAD && !crate::devcons::iseve()? {
                    return Err(EPERM);
                }
                let vers =
                    with_table(|table| table.units.get(unit).map(|u| u.vers).ok_or(ENONEXIST))?;
                qid.vers = vers;
            }
            QPART => {
                let vers = with_table(|table| {
                    let u = table.units.get(unit).ok_or(ENONEXIST)?;
                    let pp = u.parts.get(part).ok_or(ENONEXIST)?;
                    if !pp.valid {
                        return Err(ENONEXIST);
                    }
                    Ok(file_vers(u.vers, pp.vers))
                })?;
                qid.vers = vers;
            }
            _ => return Err("devsd: unknown file"),
        }
    }
    let mut nc = Chan::new(DEV_SD, qid, mode);
    nc.path = c.path.clone();
    Ok(nc)
}

// ---------------------------------------------------------------------------
// stat + directory listings (the stat(5) wire, FOUR strings per record —
// libc's statcheck walks four; convM2D.c)
// ---------------------------------------------------------------------------

/// One stat(5) wire record (the devether shape; uid/gid/muid glenda).
fn write_stat_record(
    sb: &mut [u8],
    name: &[u8],
    qid_path: u64,
    vers: u32,
    typ: u8,
    mode: u32,
    length: u64,
) -> Result<u64> {
    let need = 41 + (2 + name.len()) + 3 * (2 + 6);
    if sb.len() < need {
        return Err("devsd: stat buffer too small");
    }
    let mut w = crate::dat::StatWriter::new(sb);
    w.u16(0); // type: unused this era
    w.u32(DEV_SD as u32);
    w.u8(typ);
    w.u32(vers);
    w.u64(qid_path);
    w.u32(mode);
    w.u32(0); // atime
    w.u32(0); // mtime
    w.u64(length);
    w.string(name);
    w.string(b"glenda");
    w.string(b"glenda");
    w.string(b"glenda"); // muid — the fourth string statcheck walks
    Ok(w.finish())
}

/// The modes the donor reports (devsd.c:485-489, 464-467, 525-528, sd2gen).
const MODE_DIR: u32 = 0x8000_0000 | 0o555;
const MODE_CTL: u32 = 0o644;
const MODE_PART: u32 = 0o640;

/// One file of a unit, as the listing and stat see it.
enum Entry {
    Ctl { vers: u32 },
    Part { index: usize, vers: u32, start: u64, end: u64, name: [u8; NAME_MAX], name_len: usize },
}

/// The unit's files in the donor's order (devsd.c:564-606): `ctl`, then
/// every valid partition in slot order.
fn unit_entries(unit: usize) -> Result<Vec<Entry>> {
    with_table(|table| {
        let u = table.units.get(unit).ok_or(ENONEXIST)?;
        let mut entries = Vec::with_capacity(1 + u.parts.len());
        entries.push(Entry::Ctl { vers: u.vers });
        for (index, pp) in u.parts.iter().enumerate() {
            if pp.valid {
                entries.push(Entry::Part {
                    index,
                    vers: file_vers(u.vers, pp.vers),
                    start: pp.start,
                    end: pp.end,
                    name: pp.name,
                    name_len: pp.name_len,
                });
            }
        }
        Ok(entries)
    })
}

/// One file's stat facts (sd2gen, devsd.c:401-456): its name, qid path,
/// version, mode and length — a partition's length in bytes.
fn entry_facts(unit: usize, entry: &Entry) -> (Vec<u8>, u64, u32, u32, u64) {
    match entry {
        Entry::Ctl { vers } => {
            (Vec::from(&b"ctl"[..]), qid(DEV_LETTER, unit, 0, QCTL), *vers, MODE_CTL, 0)
        }
        Entry::Part { index, vers, start, end, name, name_len } => (
            name[..*name_len].to_vec(),
            qid(DEV_LETTER, unit, *index, QPART),
            *vers,
            MODE_PART,
            (end - start).saturating_mul(SECSIZE),
        ),
    }
}

/// stat of a devsd chan (devstat over sdgen): the chan's own qid path,
/// and the file's name, version, mode and length.
pub fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    if c.qid.typ == QTDIR {
        return match qtype(c.qid.path) {
            QTOPDIR => write_stat_record(sb, b"#S", c.qid.path, 0, QTDIR, MODE_DIR, 0),
            QUNITDIR => {
                let unit = qunit(c.qid.path);
                with_table(|table| table.units.get(unit).ok_or(ENONEXIST).map(|_| ()))?;
                let name = unit_name(unit);
                write_stat_record(sb, &name, c.qid.path, 0, QTDIR, MODE_DIR, 0)
            }
            _ => Err("devsd: stat of unknown file"),
        };
    }
    let unit = qunit(c.qid.path);
    let part = qpart(c.qid.path);
    match qtype(c.qid.path) {
        QTOPCTL => write_stat_record(sb, b"sdctl", c.qid.path, 0, QTFILE, MODE_CTL, 0),
        QCTL => {
            let entries = unit_entries(unit)?;
            let Some(entry) = entries.first() else { return Err(ENONEXIST) };
            let (name, _, vers, mode, length) = entry_facts(unit, entry);
            write_stat_record(sb, &name, c.qid.path, vers, QTFILE, mode, length)
        }
        QPART => {
            let entries = unit_entries(unit)?;
            // A deleted partition (sdgen returns 0 for an invalid slot).
            let Some(entry) =
                entries.iter().find(|e| matches!(e, Entry::Part { index, .. } if *index == part))
            else {
                return Err(ENONEXIST);
            };
            let (name, _, vers, mode, length) = entry_facts(unit, entry);
            write_stat_record(sb, &name, c.qid.path, vers, QTFILE, mode, length)
        }
        _ => Err("devsd: stat of unknown file"),
    }
}

/// The directory listing (devdirread's shape): rebuilt per call; the
/// streaming-offset convention.  The root holds `sdctl` and the unit
/// directories; a unit directory holds its files in slot order.
fn dir_listing(c: &Chan) -> Result<Vec<u8>> {
    let mut listing = Vec::new();
    let mut emit =
        |name: &[u8], qid_path: u64, vers: u32, typ: u8, mode: u32, length: u64| -> Result<()> {
            let start = listing.len();
            listing.resize(start + 41 + (2 + name.len()) + 3 * (2 + 6), 0);
            write_stat_record(&mut listing[start..], name, qid_path, vers, typ, mode, length)?;
            Ok(())
        };
    match qtype(c.qid.path) {
        QTOPDIR => {
            emit(b"sdctl", qid(0, 0, 0, QTOPCTL), 0, QTFILE, MODE_CTL, 0)?;
            let units = with_table(|table| Ok(table.units.len()))?;
            for unit in 0..units {
                let name = unit_name(unit);
                emit(&name, qid(DEV_LETTER, unit, 0, QUNITDIR), 0, QTDIR, MODE_DIR, 0)?;
            }
        }
        QUNITDIR => {
            let unit = qunit(c.qid.path);
            for entry in unit_entries(unit)? {
                let (name, qid_path, vers, mode, length) = entry_facts(unit, &entry);
                emit(&name, qid_path, vers, QTFILE, mode, length)?;
            }
        }
        _ => return Err("devsd: read of a non-directory"),
    }
    Ok(listing)
}

// ---------------------------------------------------------------------------
// read
// ---------------------------------------------------------------------------

/// readstr's window onto a content byte string (9k dev.c): offset
/// semantics, u64::MAX = the streaming chan offset.
fn read_str(c: &mut Chan, buf: &mut [u8], offset: u64, content: &[u8]) -> u64 {
    let off = if offset == u64::MAX { c.offset } else { offset };
    let start = usize::try_from(off).map(|o| o.min(content.len())).unwrap_or(content.len());
    let avail = &content[start..];
    let n = avail.len().min(buf.len());
    buf[..n].copy_from_slice(&avail[..n]);
    if offset == u64::MAX {
        c.offset = c.offset.saturating_add(n as u64);
    }
    n as u64
}

/// Read from a devsd chan (sdread, devsd.c:1137-1246): directories serve
/// the stat-wire listing; `sdctl` reads empty (no controller reports);
/// a unit's ctl serves its text; `data` and the partitions serve bytes.
pub fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    if c.qid.typ == QTDIR {
        let listing = dir_listing(c)?;
        return Ok(read_str(c, buf, offset, &listing));
    }
    match qtype(c.qid.path) {
        QTOPCTL => Ok(0),
        QCTL => {
            let content = ctl_content(qunit(c.qid.path))?;
            Ok(read_str(c, buf, offset, &content))
        }
        QPART => {
            let off = if offset == u64::MAX { c.offset } else { offset };
            let n = sdbio_read(c, buf, off)?;
            if offset == u64::MAX {
                c.offset = c.offset.saturating_add(n as u64);
            }
            Ok(n as u64)
        }
        _ => Err("devsd: read of unknown file"),
    }
}

/// A unit's ctl text (devsd.c:1182-1206): the inquiry line — empty for the
/// donor's virtio driver, which fills no inquiry (9/pc/sdvirtio.c:570-579);
/// r9 names the transport — then the geometry and the partitions, in
/// sectors.  64-bit values in decimal (`%llud`).
fn ctl_content(unit: usize) -> Result<Vec<u8>> {
    with_table(|table| {
        let u = table.units.get(unit).ok_or(ENONEXIST)?;
        let mut out = Vec::new();
        out.extend_from_slice(b"inquiry virtio-blk\n");
        out.extend_from_slice(b"geometry ");
        out.extend(decu(u.sectors));
        out.extend_from_slice(b" 512\n");
        for pp in u.parts.iter().filter(|pp| pp.valid) {
            out.extend_from_slice(b"part ");
            out.extend_from_slice(pp.name());
            out.push(b' ');
            out.extend(decu(pp.start));
            out.push(b' ');
            out.extend(decu(pp.end));
            out.push(b'\n');
        }
        Ok(out)
    })
}

/// Decimal ASCII (the devproc dec idiom).
fn decu(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    if v == 0 {
        out.push(b'0');
    }
    while v > 0 {
        out.insert(0, b'0' + (v % 10) as u8);
        v /= 10;
    }
    out
}

// ---------------------------------------------------------------------------
// write
// ---------------------------------------------------------------------------

/// Write to a devsd chan (sdwrite, devsd.c:1250-1416): a directory refuses
/// (the default arm's Eperm); `sdctl` has no control to run; a unit's ctl
/// takes `part` and `delpart`; `data` and the partitions take bytes.
pub fn write(c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64> {
    if c.qid.typ == QTDIR {
        return Err(EPERM);
    }
    match qtype(c.qid.path) {
        QTOPCTL => Err(EBADCTL),
        QCTL => write_ctl(c, buf),
        QPART => {
            let off = if offset == u64::MAX { c.offset } else { offset };
            let n = sdbio_write(c, buf, off)?;
            if offset == u64::MAX {
                c.offset = c.offset.saturating_add(n as u64);
            }
            Ok(n as u64)
        }
        _ => Err(EPERM),
    }
}

/// The ctl-file write (devsd.c:1326-1367): the stale file refused, the
/// words split on white space, `part <name> <start> <end>` and
/// `delpart <name>` — anything else is the donor's nil wctl, Ebadctl.
fn write_ctl(c: &Chan, buf: &[u8]) -> Result<u64> {
    let words: Vec<&[u8]> = buf
        .split(|&b| b == b' ' || b == b'\t' || b == b'\n' || b == b'\r')
        .filter(|w| !w.is_empty())
        .collect();
    let unit_no = qunit(c.qid.path);
    with_table(|table| {
        let unit = table.units.get_mut(unit_no).ok_or(ENONEXIST)?;
        if unit.vers != c.qid.vers {
            return Err(ECHANGE);
        }
        match words.first() {
            Some(&b"part") => {
                if words.len() != 4 {
                    return Err(EBADCTL);
                }
                let start = strtoull(words[2]);
                let end = strtoull(words[3]);
                addpart(unit, words[1], start, end)?;
            }
            Some(&b"delpart") => {
                if words.len() != 2 || unit.parts.is_empty() {
                    return Err(EBADCTL);
                }
                delpart(unit, words[1])?;
            }
            _ => return Err(EBADCTL),
        }
        Ok(())
    })?;
    Ok(buf.len() as u64)
}

/// The C's strtoull(s, 0, 0) as the ctl parser uses it (devsd.c:1350-1351).
fn strtoull(s: &[u8]) -> u64 {
    strtol_bits(s).0
}

/// The C's strtol/strtoull(s, &p, 0) over a byte slice: white space
/// skipped, a sign taken, base 0 (0x before a hex digit, a leading 0
/// octal, else decimal), the digits read up to the first that does not
/// fit — and no digit at all is 0, never an error (so `part x abc def`
/// makes an empty partition).  Returns the value's 64 bits and how many
/// digits it read; overflow wraps, a negative value is its two's
/// complement.
fn strtol_bits(s: &[u8]) -> (u64, usize) {
    let hex = |b: u8| match b {
        b'0'..=b'9' => Some(u64::from(b - b'0')),
        b'a'..=b'f' => Some(u64::from(b - b'a') + 10),
        b'A'..=b'F' => Some(u64::from(b - b'A') + 10),
        _ => None,
    };
    let mut i = 0;
    while i < s.len() && (s[i] == b' ' || (0x09..=0x0D).contains(&s[i])) {
        i += 1;
    }
    let mut negative = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        negative = s[i] == b'-';
        i += 1;
    }
    let mut base = 10;
    if i + 2 < s.len()
        && s[i] == b'0'
        && (s[i + 1] == b'x' || s[i + 1] == b'X')
        && hex(s[i + 2]).is_some()
    {
        base = 16;
        i += 2;
    } else if i < s.len() && s[i] == b'0' {
        base = 8;
    }
    let mut v = 0u64;
    let mut digits = 0usize;
    while let Some(d) = s.get(i).and_then(|&b| hex(b)).filter(|d| *d < base) {
        v = v.wrapping_mul(base).wrapping_add(d);
        digits += 1;
        i += 1;
    }
    (if negative { v.wrapping_neg() } else { v }, digits)
}
