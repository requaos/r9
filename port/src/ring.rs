//! ring — the `#M` shared submission/completion ring (`DIST-08`, D-12;
//! `06-11-RING-DESIGN.md`).
//!
//! The live node maps a `SharedSegment`; this module is the same protocol
//! over the safe atomic header and descriptor words, so the host pins
//! exercise the exact layout, bounds checks and SPSC ordering.  Every
//! descriptor is validated against the data arena before the arena is
//! touched; a hostile `len`/`buf_off` completes with `EINVAL`, never an
//! out-of-bounds access.
//!
//! `#[forbid(unsafe_code)]`.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::mcslock::Lock;

/// The header magic (`"R9RING01"` little-endian).
pub const RING_MAGIC: u64 = 0x5253_4e49_4f52_3931;
/// The protocol version.
pub const RING_VERSION: u32 = 1;
/// The header page.
pub const RING_HEADER_LEN: usize = 4096;
/// One descriptor's cache-line size.
pub const RING_DESC_LEN: usize = 64;
/// `header.flags` bit 0.
pub const RING_ENABLED: u32 = 1;
/// `header.flags` bit 1.
pub const RING_HUNGUP: u32 = 1 << 1;
/// Descriptor opcodes.
pub const OP_READ: u8 = 1;
pub const OP_WRITE: u8 = 2;
pub const OP_FLUSH: u8 = 3;
/// `status` for a malformed descriptor.
pub const STATUS_EINVAL: i16 = -22;
/// `status` for a hung ring.
pub const STATUS_EIO: i16 = -5;

const DESC_WORDS: usize = 8;
const MAX_ENTRIES: usize = 4096;

/// Why a ring operation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingError {
    /// The descriptor/data geometry is invalid.
    Invalid,
    /// The submission queue is full.
    Full,
    /// The completion queue is empty.
    Empty,
    /// The ring is hung up.
    Hungup,
    /// The header/descriptor allocation failed.
    NoMemory,
}

/// The kernel consumer's data-path seam: one connection's read/write/flush
/// operations.  `#m/<conn>/ring` backs it with the connection's `MntIo`.
pub trait RingIo {
    /// Read up to `max` bytes (the descriptor's `len`).
    fn read(&mut self, max: u32) -> core::result::Result<Vec<u8>, RingError>;
    /// Write one whole descriptor payload; the count is the completion's
    /// `len`.
    fn write(&mut self, data: &[u8]) -> core::result::Result<u32, RingError>;
    /// Flush pending output.
    fn flush(&mut self) -> core::result::Result<(), RingError>;
}

/// One validated submission, before its completion is published.
pub struct RingRequest {
    /// The free-running SQ slot the completion will name.
    pub slot: u32,
    /// The producer's descriptor.
    pub desc: RingDesc,
    /// The request's arena bytes (a read descriptor names the buffer; a
    /// write descriptor carries its payload).
    pub data: Vec<u8>,
    /// Whether the descriptor's arena range was in bounds.
    pub valid: bool,
}

/// One 64-byte descriptor, packed into eight words.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RingDesc {
    pub opcode: u8,
    pub flags: u8,
    pub status: i16,
    pub len: u32,
    pub buf_off: u32,
    pub tag: u32,
    pub _reserved: [u8; 16],
    pub _pad: [u8; 32],
}

const _: () = assert!(core::mem::size_of::<RingDesc>() == RING_DESC_LEN);

impl RingDesc {
    /// A request descriptor.
    pub fn request(opcode: u8, buf_off: u32, len: u32, tag: u32) -> RingDesc {
        RingDesc { opcode, flags: 0, status: 0, len, buf_off, tag, _reserved: [0; 16], _pad: [0; 32] }
    }

    /// A completion descriptor.
    pub fn completion(opcode: u8, status: i16, tag: u32) -> RingDesc {
        RingDesc {
            opcode,
            flags: 1,
            status,
            len: 0,
            buf_off: 0,
            tag,
            _reserved: [0; 16],
            _pad: [0; 32],
        }
    }

    /// The wire words (the shared segment's atomics).
    pub fn to_words(&self) -> [u64; DESC_WORDS] {
        let mut words = [0u64; DESC_WORDS];
        words[0] = self.opcode as u64
            | (self.flags as u64) << 8
            | (self.status as u16 as u64) << 16
            | (self.len as u64) << 32;
        words[1] = self.buf_off as u64 | (self.tag as u64) << 32;
        words
    }

    /// Decode the wire words.
    pub fn from_words(words: &[u64; DESC_WORDS]) -> RingDesc {
        RingDesc {
            opcode: words[0] as u8,
            flags: (words[0] >> 8) as u8,
            status: (words[0] >> 16) as u16 as i16,
            len: (words[0] >> 32) as u32,
            buf_off: words[1] as u32,
            tag: (words[1] >> 32) as u32,
            _reserved: [0; 16],
            _pad: [0; 32],
        }
    }

    fn is_valid(&self, data_len: usize) -> bool {
        if !(OP_READ..=OP_FLUSH).contains(&self.opcode) || self.buf_off % 4 != 0 {
            return false;
        }
        let Ok(off) = usize::try_from(self.buf_off) else { return false };
        let Ok(len) = usize::try_from(self.len) else { return false };
        let Some(end) = off.checked_add(len) else { return false };
        end <= data_len
    }
}

/// The shared header words (16 u32 words; the rest of the page is zero).
struct Header {
    words: [AtomicU32; 16],
}

impl Header {
    fn new(entries: usize, data_off: usize, data_len: usize) -> Header {
        let words = core::array::from_fn(|_| AtomicU32::new(0));
        let header = Header { words };
        header.words[0].store(RING_MAGIC as u32, Ordering::Relaxed);
        header.words[1].store((RING_MAGIC >> 32) as u32, Ordering::Relaxed);
        header.words[2].store(RING_VERSION, Ordering::Relaxed);
        header.words[3].store(entries as u32, Ordering::Relaxed);
        header.words[4].store(RING_HEADER_LEN as u32, Ordering::Relaxed);
        header.words[5].store(data_off as u32, Ordering::Relaxed);
        header.words[6].store(data_len as u32, Ordering::Relaxed);
        header.words[11].store(RING_ENABLED, Ordering::Release);
        header
    }

    fn load(&self, index: usize) -> u32 {
        self.words[index].load(Ordering::Acquire)
    }

    fn store(&self, index: usize, value: u32, order: Ordering) {
        self.words[index].store(value, order);
    }
}

/// The heap-backed ring shared state the host pins use (the live node
/// substitutes the mapped `SharedSegment`).
pub struct RingShared {
    header: Header,
    descs: Box<[AtomicU64]>,
    data: Box<[AtomicU32]>,
    entries: usize,
    data_len: usize,
}

impl RingShared {
    /// Build a ring with `entries` descriptors and `data_len` arena bytes.
    pub fn new(entries: usize, data_len: usize) -> Result<Arc<RingShared>, RingError> {
        if !entries.is_power_of_two()
            || !(2..=MAX_ENTRIES).contains(&entries)
            || data_len == 0
            || !data_len.is_multiple_of(4096)
        {
            return Err(RingError::Invalid);
        }
        let desc_bytes = entries
            .checked_mul(RING_DESC_LEN)
            .and_then(|bytes| bytes.checked_mul(2))
            .ok_or(RingError::Invalid)?;
        let data_off = (RING_HEADER_LEN + desc_bytes).div_ceil(4096) * 4096;
        let total_bytes = data_off.checked_add(data_len).ok_or(RingError::Invalid)?;
        if u32::try_from(total_bytes).is_err() {
            return Err(RingError::Invalid);
        }
        let words = entries * DESC_WORDS * 2;
        let data_words = data_len.div_ceil(4);
        Ok(Arc::new(RingShared {
            header: Header::new(entries, data_off, data_len),
            descs: (0..words).map(|_| AtomicU64::new(0)).collect::<Vec<_>>().into_boxed_slice(),
            data: (0..data_words).map(|_| AtomicU32::new(0)).collect::<Vec<_>>().into_boxed_slice(),
            entries,
            data_len,
        }))
    }

    /// The descriptor count.
    pub fn entries(&self) -> usize {
        self.entries
    }

    /// The arena length.
    pub fn data_len(&self) -> usize {
        self.data_len
    }

    /// The header's data-arena offset.
    pub fn data_off(&self) -> usize {
        self.header.load(5) as usize
    }

    /// The header's flags.
    pub fn flags(&self) -> u32 {
        self.header.load(11)
    }

    /// Enable or hang up the ring.
    pub fn set_flags(&self, flags: u32) {
        self.header.store(11, flags, Ordering::Release);
    }

    fn desc_index(&self, slot: usize) -> usize {
        (slot & (self.entries - 1)) * DESC_WORDS
    }

    fn cq_desc_index(&self, slot: usize) -> usize {
        (self.entries + (slot & (self.entries - 1))) * DESC_WORDS
    }

    fn read_desc(&self, slot: usize, completion: bool) -> RingDesc {
        let at = if completion { self.cq_desc_index(slot) } else { self.desc_index(slot) };
        let mut words = [0u64; DESC_WORDS];
        for (i, word) in words.iter_mut().enumerate() {
            *word = self.descs[at + i].load(Ordering::Acquire);
        }
        RingDesc::from_words(&words)
    }

    fn write_desc(&self, slot: usize, desc: &RingDesc, completion: bool) {
        let at = if completion { self.cq_desc_index(slot) } else { self.desc_index(slot) };
        for (i, word) in desc.to_words().iter().enumerate() {
            self.descs[at + i].store(*word, Ordering::Release);
        }
    }

    fn write_arena(&self, off: u32, data: &[u8]) {
        let base = off as usize / 4;
        for (i, chunk) in data.chunks(4).enumerate() {
            let mut word = [0u8; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            self.data[base + i].store(u32::from_le_bytes(word), Ordering::Release);
        }
    }

    fn read_arena(&self, off: u32, len: u32) -> Vec<u8> {
        let base = off as usize / 4;
        let mut out = Vec::with_capacity(len as usize);
        let mut left = len as usize;
        let mut at = base;
        while left > 0 {
            let word = self.data[at].load(Ordering::Acquire).to_le_bytes();
            let take = left.min(4);
            out.extend_from_slice(&word[..take]);
            left -= take;
            at += 1;
        }
        out
    }

    /// Host pin seam: inject a raw descriptor at the producer tail and
    /// advance it (a hostile user's exact bytes).
    #[doc(hidden)]
    pub fn inject_desc_for_test(&self, desc: &RingDesc) {
        let tail = self.header.load(8);
        self.write_desc(tail as usize, desc, false);
        self.header.store(8, tail.wrapping_add(1), Ordering::Release);
    }
}

/// The producer (the user side).
pub struct RingProducer {
    shared: Arc<RingShared>,
}

impl RingProducer {
    /// Wrap a shared ring.
    pub fn new(shared: Arc<RingShared>) -> RingProducer {
        RingProducer { shared }
    }

    /// The shared state.
    pub fn shared(&self) -> &Arc<RingShared> {
        &self.shared
    }

    /// Submit one descriptor and payload; returns the descriptor slot.
    pub fn submit(&self, desc: RingDesc, payload: &[u8]) -> Result<u32, RingError> {
        let flags = self.shared.flags();
        if flags & RING_HUNGUP != 0 {
            return Err(RingError::Hungup);
        }
        if flags & RING_ENABLED == 0 {
            return Err(RingError::Invalid);
        }
        if !desc.is_valid(self.shared.data_len) {
            return Err(RingError::Invalid);
        }
        match desc.opcode {
            OP_WRITE if payload.len() != desc.len as usize => return Err(RingError::Invalid),
            OP_WRITE | OP_READ | OP_FLUSH => {}
            _ => return Err(RingError::Invalid),
        }
        if desc.opcode != OP_WRITE && !payload.is_empty() {
            return Err(RingError::Invalid);
        }
        let head = self.shared.header.load(7);
        let tail = self.shared.header.load(8);
        if tail.wrapping_sub(head) as usize >= self.shared.entries {
            return Err(RingError::Full);
        }
        if desc.opcode == OP_WRITE && !payload.is_empty() {
            self.shared.write_arena(desc.buf_off, payload);
        }
        self.shared.write_desc(tail as usize, &desc, false);
        self.shared.header.store(8, tail.wrapping_add(1), Ordering::Release);
        Ok(tail)
    }

    /// Reap one completion.
    pub fn poll(&self) -> Option<RingDesc> {
        let head = self.shared.header.load(9);
        let tail = self.shared.header.load(10);
        if head == tail {
            return None;
        }
        let desc = self.shared.read_desc(head as usize, true);
        self.shared.header.store(9, head.wrapping_add(1), Ordering::Release);
        Some(desc)
    }
}

/// The consumer (the kernel side).
pub struct RingConsumer {
    shared: Arc<RingShared>,
}

impl RingConsumer {
    /// Wrap a shared ring.
    pub fn new(shared: Arc<RingShared>) -> RingConsumer {
        RingConsumer { shared }
    }

    /// The shared state.
    pub fn shared(&self) -> &Arc<RingShared> {
        &self.shared
    }

    /// Take the next submission without publishing its completion.
    pub fn next(&self) -> Option<RingRequest> {
        let head = self.shared.header.load(7);
        let tail = self.shared.header.load(8);
        if head == tail {
            return None;
        }
        let desc = self.shared.read_desc(head as usize, false);
        let valid = desc.is_valid(self.shared.data_len);
        let data = if valid {
            match desc.opcode {
                OP_READ => self.shared.read_arena(desc.buf_off, desc.len),
                OP_WRITE => self.shared.read_arena(desc.buf_off, desc.len),
                _ => Vec::new(),
            }
        } else {
            Vec::new()
        };
        Some(RingRequest { slot: head, desc, data, valid })
    }

    /// Publish one completion and retire the SQ entry.
    pub fn complete(&self, request: &RingRequest, status: i16, len: u32) {
        let mut completion = RingDesc::completion(request.desc.opcode, status, request.desc.tag);
        completion.len = len;
        let cq_tail = self.shared.header.load(10);
        self.shared.write_desc(cq_tail as usize, &completion, true);
        self.shared.header.store(10, cq_tail.wrapping_add(1), Ordering::Release);
        self.shared.header.store(7, request.slot.wrapping_add(1), Ordering::Release);
    }

    /// Consume one request, completing it in the CQ.  A malformed
    /// descriptor completes with `EINVAL` without touching the arena.
    pub fn poll(&self) -> Option<(RingDesc, Vec<u8>)> {
        let request = self.next()?;
        let status = if request.valid { 0 } else { STATUS_EINVAL };
        let len = if request.valid { request.data.len() as u32 } else { 0 };
        self.complete(&request, status, len);
        let data = if request.valid && request.desc.opcode == OP_READ {
            request.data
        } else {
            Vec::new()
        };
        Some((request.desc, data))
    }

    /// Service every ready descriptor through `io`: `OP_WRITE` submits the
    /// payload, `OP_READ` fills the descriptor's arena range, `OP_FLUSH`
    /// flushes.  Returns how many descriptors completed.
    pub fn service(&self, io: &mut dyn RingIo) -> usize {
        let mut completed = 0;
        while let Some(request) = self.next() {
            if !request.valid {
                self.complete(&request, STATUS_EINVAL, 0);
                completed += 1;
                continue;
            }
            let (status, len) = match request.desc.opcode {
                OP_WRITE => match io.write(&request.data) {
                    Ok(count) => (0, count),
                    Err(RingError::Hungup) => (STATUS_EIO, 0),
                    Err(_) => (STATUS_EINVAL, 0),
                },
                OP_READ => match io.read(request.desc.len) {
                    Ok(data) => {
                        let n = data.len().min(request.desc.len as usize);
                        self.shared.write_arena(request.desc.buf_off, &data[..n]);
                        (0, n as u32)
                    }
                    Err(RingError::Hungup) => (STATUS_EIO, 0),
                    Err(_) => (STATUS_EINVAL, 0),
                },
                OP_FLUSH => match io.flush() {
                    Ok(()) => (0, 0),
                    Err(RingError::Hungup) => (STATUS_EIO, 0),
                    Err(_) => (STATUS_EINVAL, 0),
                },
                _ => (STATUS_EINVAL, 0),
            };
            self.complete(&request, status, len);
            completed += 1;
        }
        completed
    }

    /// The arena bytes a valid read descriptor names.
    pub fn arena(&self, desc: &RingDesc) -> Vec<u8> {
        if desc.is_valid(self.shared.data_len) {
            self.shared.read_arena(desc.buf_off, desc.len)
        } else {
            Vec::new()
        }
    }
}

/// Kernel consumers holding a ring segment: the arch's `release` defers the
/// free while a `MappedRing` can still read the pages.
static HELD: Lock<Vec<crate::attach::SharedId>> = Lock::new("ring-held", Vec::new());

/// Take one kernel reference to `id`.
pub fn hold(id: crate::attach::SharedId) {
    let node = crate::mcslock::LockNode::new();
    let mut held = HELD.lock(&node);
    if !held.contains(&id) {
        held.push(id);
    }
}

/// Whether a kernel consumer holds `id`.
pub fn held(id: crate::attach::SharedId) -> bool {
    let node = crate::mcslock::LockNode::new();
    HELD.lock(&node).contains(&id)
}

/// Drop the kernel consumer reference to `id` once the connection's ring
/// retires so `attach::release_ring` can free the backing pages.
pub fn unhold(id: crate::attach::SharedId) {
    let node = crate::mcslock::LockNode::new();
    HELD.lock(&node).retain(|held| *held != id);
}

/// A ring whose words live in an arch file-backed `SharedSegment` (the live
/// `#m/<conn>/ring` node).  `port` reaches the pages only through the safe
/// word hooks, so this module stays `#[forbid(unsafe_code)]`.
pub struct MappedRing {
    id: crate::attach::SharedId,
    entries: usize,
    data_off: usize,
    data_len: usize,
}

impl MappedRing {
    /// Attach and initialize the header of a file-backed ring.  `entries` is
    /// a power of two in `2..=4096`; `data_len` is a whole number of pages.
    pub fn attach(
        id: crate::attach::SharedId,
        entries: usize,
        data_len: usize,
    ) -> Result<MappedRing, RingError> {
        if !entries.is_power_of_two()
            || !(2..=MAX_ENTRIES).contains(&entries)
            || data_len == 0
            || !data_len.is_multiple_of(4096)
        {
            return Err(RingError::Invalid);
        }
        let desc_bytes = entries
            .checked_mul(RING_DESC_LEN)
            .and_then(|bytes| bytes.checked_mul(2))
            .ok_or(RingError::Invalid)?;
        let data_off = (RING_HEADER_LEN + desc_bytes).div_ceil(4096) * 4096;
        let total_bytes = data_off.checked_add(data_len).ok_or(RingError::Invalid)?;
        if u32::try_from(total_bytes).is_err() {
            return Err(RingError::Invalid);
        }
        let ring = MappedRing { id, entries, data_off, data_len };
        let magic = RING_MAGIC.to_le_bytes();
        ring.store(0, u32::from_le_bytes(magic[..4].try_into().unwrap()), Ordering::Release);
        ring.store(1, u32::from_le_bytes(magic[4..].try_into().unwrap()), Ordering::Release);
        ring.store(2, RING_VERSION, Ordering::Release);
        ring.store(3, entries as u32, Ordering::Release);
        ring.store(4, RING_HEADER_LEN as u32, Ordering::Release);
        ring.store(5, data_off as u32, Ordering::Release);
        ring.store(6, data_len as u32, Ordering::Release);
        ring.store(7, 0, Ordering::Release);
        ring.store(8, 0, Ordering::Release);
        ring.store(9, 0, Ordering::Release);
        ring.store(10, 0, Ordering::Release);
        ring.store(11, RING_ENABLED, Ordering::Release);
        Ok(ring)
    }

    /// Backing shared segment handle.
    pub fn id(&self) -> crate::attach::SharedId {
        self.id
    }

    fn load(&self, index: usize) -> u32 {
        crate::attach::ring_read_word(self.id, index).unwrap_or(0)
    }

    fn store(&self, index: usize, value: u32, _order: Ordering) {
        crate::attach::ring_write_word(self.id, index, value);
    }

    fn desc_index(&self, slot: usize) -> usize {
        RING_HEADER_LEN / 4 + (slot & (self.entries - 1)) * DESC_WORDS * 2
    }

    fn cq_desc_index(&self, slot: usize) -> usize {
        RING_HEADER_LEN / 4 + self.entries * DESC_WORDS * 2 + (slot & (self.entries - 1)) * DESC_WORDS * 2
    }

    fn read_desc(&self, slot: usize, completion: bool) -> RingDesc {
        let at = if completion { self.cq_desc_index(slot) } else { self.desc_index(slot) };
        let mut words = [0u64; DESC_WORDS];
        for (i, word) in words.iter_mut().enumerate() {
            let lo = self.load(at + i * 2) as u64;
            let hi = self.load(at + i * 2 + 1) as u64;
            *word = lo | hi << 32;
        }
        RingDesc::from_words(&words)
    }

    fn write_desc(&self, slot: usize, desc: &RingDesc, completion: bool) {
        let at = if completion { self.cq_desc_index(slot) } else { self.desc_index(slot) };
        for (i, word) in desc.to_words().iter().enumerate() {
            self.store(at + i * 2, *word as u32, Ordering::Release);
            self.store(at + i * 2 + 1, (*word >> 32) as u32, Ordering::Release);
        }
    }

    fn read_arena(&self, off: u32, len: u32) -> Vec<u8> {
        let base = (self.data_off + off as usize) / 4;
        let mut out = Vec::with_capacity(len as usize);
        let mut left = len as usize;
        let mut at = base;
        while left > 0 {
            let word = self.load(at).to_le_bytes();
            let take = left.min(4);
            out.extend_from_slice(&word[..take]);
            left -= take;
            at += 1;
        }
        out
    }

    fn write_arena(&self, off: u32, data: &[u8]) {
        let base = (self.data_off + off as usize) / 4;
        for (i, chunk) in data.chunks(4).enumerate() {
            let mut word = [0u8; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            self.store(base + i, u32::from_le_bytes(word), Ordering::Release);
        }
    }

    /// Submit one descriptor and payload (the host/live producer seam).
    pub fn submit(&self, desc: RingDesc, payload: &[u8]) -> Result<u32, RingError> {
        let flags = self.flags();
        if flags & RING_HUNGUP != 0 {
            return Err(RingError::Hungup);
        }
        if flags & RING_ENABLED == 0 {
            return Err(RingError::Invalid);
        }
        if !desc.is_valid(self.data_len) {
            return Err(RingError::Invalid);
        }
        match desc.opcode {
            OP_WRITE if payload.len() != desc.len as usize => return Err(RingError::Invalid),
            OP_WRITE | OP_READ | OP_FLUSH => {}
            _ => return Err(RingError::Invalid),
        }
        if desc.opcode != OP_WRITE && !payload.is_empty() {
            return Err(RingError::Invalid);
        }
        let head = self.load(7);
        let tail = self.load(8);
        if tail.wrapping_sub(head) as usize >= self.entries {
            return Err(RingError::Full);
        }
        if desc.opcode == OP_WRITE && !payload.is_empty() {
            self.write_arena(desc.buf_off, payload);
        }
        self.write_desc(tail as usize, &desc, false);
        self.store(8, tail.wrapping_add(1), Ordering::Release);
        Ok(tail)
    }

    /// Reap one completion.
    pub fn poll(&self) -> Option<RingDesc> {
        let head = self.load(9);
        let tail = self.load(10);
        if head == tail {
            return None;
        }
        let desc = self.read_desc(head as usize, true);
        self.store(9, head.wrapping_add(1), Ordering::Release);
        Some(desc)
    }

    /// Header flags.
    pub fn flags(&self) -> u32 {
        self.load(11)
    }

    /// Enable or hang up the ring.
    pub fn set_flags(&self, flags: u32) {
        self.store(11, flags, Ordering::Release);
    }

    /// Take the next submission without publishing its completion.
    pub fn next(&self) -> Option<RingRequest> {
        let head = self.load(7);
        let tail = self.load(8);
        if head == tail {
            return None;
        }
        let desc = self.read_desc(head as usize, false);
        let valid = desc.is_valid(self.data_len);
        let data = if valid && (desc.opcode == OP_READ || desc.opcode == OP_WRITE) {
            self.read_arena(desc.buf_off, desc.len)
        } else {
            Vec::new()
        };
        Some(RingRequest { slot: head, desc, data, valid })
    }

    /// Publish one completion and retire the SQ entry.
    pub fn complete(&self, request: &RingRequest, status: i16, len: u32) {
        let mut completion = RingDesc::completion(request.desc.opcode, status, request.desc.tag);
        completion.len = len;
        let cq_tail = self.load(10);
        self.write_desc(cq_tail as usize, &completion, true);
        self.store(10, cq_tail.wrapping_add(1), Ordering::Release);
        self.store(7, request.slot.wrapping_add(1), Ordering::Release);
    }

    /// Service every ready descriptor through `io` (the live kernel consumer).
    pub fn service(&self, io: &mut dyn RingIo) -> usize {
        let mut completed = 0;
        while let Some(request) = self.next() {
            if !request.valid {
                self.complete(&request, STATUS_EINVAL, 0);
                completed += 1;
                continue;
            }
            let (status, len) = match request.desc.opcode {
                OP_WRITE => match io.write(&request.data) {
                    Ok(count) => (0, count),
                    Err(RingError::Hungup) => (STATUS_EIO, 0),
                    Err(_) => (STATUS_EINVAL, 0),
                },
                OP_READ => match io.read(request.desc.len) {
                    Ok(data) => {
                        let n = data.len().min(request.desc.len as usize);
                        self.write_arena(request.desc.buf_off, &data[..n]);
                        (0, n as u32)
                    }
                    Err(RingError::Hungup) => (STATUS_EIO, 0),
                    Err(_) => (STATUS_EINVAL, 0),
                },
                OP_FLUSH => match io.flush() {
                    Ok(()) => (0, 0),
                    Err(RingError::Hungup) => (STATUS_EIO, 0),
                    Err(_) => (STATUS_EINVAL, 0),
                },
                _ => (STATUS_EINVAL, 0),
            };
            self.complete(&request, status, len);
            completed += 1;
        }
        completed
    }
}
