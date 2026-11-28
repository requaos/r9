//! store — where a shard's words live.
//!
//! A [`FlattenedTphtShard`](super::flattened::FlattenedTphtShard) needs two
//! kinds of storage: its home blocks (one 64-byte header per block and an
//! arena of `16 * blocks` value slots), and, when it has banks, its overflow
//! (one chain head per block, and the two-choice banks of
//! [`BANK_NODES`](super::chained::BANK_NODES) nodes each).  [`TphtStore`] is
//! what the shard and its overflow ask of either: build an empty one of a
//! given size, then hand out shared references to the atomics inside.
//!
//! Every field is an atomic and an empty store is all zero, so nothing needs
//! a mutable reference after construction.  Each accessor checks its index:
//! the shard's own arithmetic keeps every index in range (the slot index is
//! masked by the shard, the block index by the block count), so the checks
//! never fire, and with them the read this module once did unchecked —
//! `deref_tiny`'s arena slot, the one `unsafe` site `ds` carried outside
//! its reserved SIMD module — is an ordinary indexed read through whatever
//! store is in use.  The `unsafe` left under `tpht` is the growing table's
//! (`super::growing`): the atomic pointer to the table it owns.
//!
//! No store is the default: every shard names the one it is built on.  The
//! heap-backed [`BoxedStore`] is where every shard's words lived until
//! 2026-11-28; a use that wants the heap names it (the page cache's shard
//! for now, and the tests and benches).  A consumer whose tables must not
//! come from a fixed heap — the per-process mapping log, whose size grows
//! with what a process maps — supplies its own implementation over frames;
//! [`home_layout`] and [`bank_layout`] are the sizes such an implementation
//! lays out, and [`OverflowNode`] is the type its memory must be able to
//! hold.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU16, AtomicU64, AtomicU8, AtomicUsize};

use super::TphtError;
use super::chained::BANK_NODES;
use super::flattened::TphtBucketHeader;

/// One overflow node: a state byte, the 16-bit fingerprint filter, the full
/// 64-bit key (verified after a fingerprint match), the value words and the
/// link to the next node of its chain.
///
/// The fields are this module's to write: everything is an atomic and the
/// two-phase publication in `super::chained` is the only writer.  The two
/// one-byte and 16-bit fields sit together ahead of the 64-bit ones, so a
/// node of two-word values is 32 bytes and tiles a 4 KiB frame: a
/// frame-backed store never has a node straddling two frames.
#[repr(C)]
pub struct OverflowNode<const WORDS: usize> {
    pub(crate) state: AtomicU8,
    pub(crate) fingerprint: AtomicU16,
    pub(crate) next: AtomicU16,
    pub(crate) key: AtomicU64,
    pub(crate) value: [AtomicU64; WORDS],
}

impl<const WORDS: usize> OverflowNode<WORDS> {
    const fn new() -> Self {
        Self {
            state: AtomicU8::new(0),
            fingerprint: AtomicU16::new(0),
            next: AtomicU16::new(CHAIN_END),
            key: AtomicU64::new(0),
            value: [const { AtomicU64::new(0) }; WORDS],
        }
    }
}

/// The chain-end marker: no node is named by this link (`super::chained`'s
/// `END`).
pub const CHAIN_END: u16 = 0xFFFF;

/// The sizes a home store is built to: the bytes of headers and the bytes
/// of arena, both for `blocks` home blocks.
pub fn home_layout<const WORDS: usize>(blocks: usize) -> (usize, usize) {
    (blocks * core::mem::size_of::<TphtBucketHeader>(), blocks * 16 * WORDS * 8)
}

/// The sizes one overflow bank is built to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BankLayout {
    /// Bytes per node: a bank's nodes are this far apart from its first byte.
    pub node: usize,
    /// Nodes in a bank ([`BANK_NODES`]).
    pub nodes: usize,
    /// The byte offset of the bank's in-use counter.
    pub used_at: usize,
    /// The byte offset of the bank's rotating claim cursor.
    pub cursor_at: usize,
    /// Bytes in a whole bank.
    pub bytes: usize,
}

/// The layout of one overflow bank for `WORDS`-word values.
pub const fn bank_layout<const WORDS: usize>() -> BankLayout {
    let node = core::mem::size_of::<OverflowNode<WORDS>>();
    let used_at = node * BANK_NODES;
    let cursor_at = used_at + core::mem::size_of::<AtomicUsize>();
    BankLayout { node, nodes: BANK_NODES, used_at, cursor_at, bytes: cursor_at + core::mem::size_of::<AtomicUsize>() }
}

/// The sizes an overflow store is built to: the bytes of chain heads (two
/// per block) and, per bank, [`bank_layout`].
pub fn overflow_layout(blocks: usize) -> usize {
    blocks * core::mem::size_of::<AtomicU16>()
}

/// Where a shard's words live: an empty store of a given size, and shared
/// references to the atomics inside it.
pub trait TphtStore<const WORDS: usize> {
    /// An empty store for `blocks` home blocks: `blocks` zeroed headers and
    /// `16 * blocks` zeroed value slots.  [`TphtError::NoMemory`] when it
    /// cannot be had.
    fn empty_home(blocks: usize) -> Result<Self, TphtError>
    where
        Self: Sized;

    /// An empty store for the overflow of `blocks` home blocks with `banks`
    /// banks: `blocks` chain heads, each at the chain-end marker
    /// (`0xFFFF`, which all-zero memory does not hold — the implementation
    /// sets them), and `banks` zeroed banks.  [`TphtError::NoMemory`] when
    /// it cannot be had.
    fn empty_overflow(blocks: usize, banks: usize) -> Result<Self, TphtError>
    where
        Self: Sized;

    /// The home blocks the store was built for.
    fn blocks(&self) -> usize;

    /// The banks of an overflow store; 0 for a home store.
    fn banks(&self) -> usize;

    /// The header of home block `block`.
    fn header(&self, block: usize) -> &TphtBucketHeader;

    /// The value slot `slot` of `0..16 * blocks`.
    fn slot(&self, slot: usize) -> &[AtomicU64; WORDS];

    /// The chain head of `block`: the link to the first node of the block's
    /// overflow chain, or the chain-end marker.
    fn chain_head(&self, block: usize) -> &AtomicU16;

    /// Overflow node `index` (`0..BANK_NODES`) of bank `bank`.
    fn node(&self, bank: usize, index: usize) -> &OverflowNode<WORDS>;

    /// The counter of nodes in use in bank `bank`.
    fn bank_used(&self, bank: usize) -> &AtomicUsize;

    /// The rotating claim cursor of bank `bank`.
    fn bank_cursor(&self, bank: usize) -> &AtomicUsize;
}

/// One bank on the heap: exactly [`BANK_NODES`] nodes, a counter of nodes
/// in use and a rotating claim cursor.
struct Bank<const WORDS: usize> {
    nodes: Box<[OverflowNode<WORDS>]>,
    used: AtomicUsize,
    cursor: AtomicUsize,
}

/// A store on the heap, in `Box`ed slices.  Never a default: a use that
/// wants it names it.
pub struct BoxedStore<const WORDS: usize> {
    headers: Box<[TphtBucketHeader]>,
    arena: Box<[[AtomicU64; WORDS]]>,
    heads: Box<[AtomicU16]>,
    banks: Box<[Bank<WORDS>]>,
}

impl<const WORDS: usize> BoxedStore<WORDS> {
    fn home_is_empty(&self) -> bool {
        self.headers.is_empty()
    }
}

impl<const WORDS: usize> TphtStore<WORDS> for BoxedStore<WORDS> {
    fn empty_home(blocks: usize) -> Result<Self, TphtError> {
        super::index_bits(blocks)?;
        let headers = (0..blocks).map(|_| TphtBucketHeader::new()).collect::<Vec<_>>().into_boxed_slice();
        let arena = (0..super::HOME_SLOTS * blocks)
            .map(|_| core::array::from_fn(|_| AtomicU64::new(0)))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Ok(Self { headers, arena, heads: Vec::new().into_boxed_slice(), banks: Vec::new().into_boxed_slice() })
    }

    fn empty_overflow(blocks: usize, banks: usize) -> Result<Self, TphtError> {
        super::index_bits(blocks)?;
        if banks == 0 {
            return Err(TphtError::BadBlockCount);
        }
        let heads = (0..blocks).map(|_| AtomicU16::new(CHAIN_END)).collect::<Vec<_>>().into_boxed_slice();
        let banks = (0..banks)
            .map(|_| {
                let nodes = (0..BANK_NODES).map(|_| OverflowNode::new()).collect::<Vec<_>>().into_boxed_slice();
                Bank { nodes, used: AtomicUsize::new(0), cursor: AtomicUsize::new(0) }
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Ok(Self { headers: Vec::new().into_boxed_slice(), arena: Vec::new().into_boxed_slice(), heads, banks })
    }

    fn blocks(&self) -> usize {
        if self.home_is_empty() { self.heads.len() } else { self.headers.len() }
    }

    fn banks(&self) -> usize {
        self.banks.len()
    }

    fn header(&self, block: usize) -> &TphtBucketHeader {
        &self.headers[block]
    }

    fn slot(&self, slot: usize) -> &[AtomicU64; WORDS] {
        &self.arena[slot]
    }

    fn chain_head(&self, block: usize) -> &AtomicU16 {
        &self.heads[block]
    }

    fn node(&self, bank: usize, index: usize) -> &OverflowNode<WORDS> {
        &self.banks[bank].nodes[index]
    }

    fn bank_used(&self, bank: usize) -> &AtomicUsize {
        &self.banks[bank].used
    }

    fn bank_cursor(&self, bank: usize) -> &AtomicUsize {
        &self.banks[bank].cursor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::miri_scaled;

    /// The layouts are the sizes the boxed store is built to, so a
    /// frame-backed one that lays out by them holds the same things.
    #[test]
    fn layouts_match_the_boxed_store() {
        const WORDS: usize = 2;
        let (header_bytes, arena_bytes) = home_layout::<WORDS>(64);
        assert_eq!(header_bytes, 64 * core::mem::size_of::<TphtBucketHeader>());
        assert_eq!(arena_bytes, 64 * 16 * WORDS * 8);
        let bank = bank_layout::<WORDS>();
        assert_eq!(bank.node, core::mem::size_of::<OverflowNode<WORDS>>());
        assert_eq!(bank.node % core::mem::align_of::<OverflowNode<WORDS>>(), 0, "nodes tile a bank without padding");
        assert_eq!(bank.node, 32, "a node of two-word values is 32 bytes and tiles a 4 KiB frame");
        assert_eq!(bank.nodes, BANK_NODES);
        assert_eq!(bank.cursor_at - bank.used_at, core::mem::size_of::<AtomicUsize>());
        assert_eq!(bank.bytes, BANK_NODES * core::mem::size_of::<OverflowNode<WORDS>>() + 2 * core::mem::size_of::<AtomicUsize>());
        assert_eq!(overflow_layout(64), 64 * 2);
    }

    /// A home store has blocks and no banks; an overflow store has both.
    #[test]
    fn a_store_reports_what_it_was_built_for() {
        let home = <BoxedStore<2> as TphtStore<2>>::empty_home(miri_scaled(64, 4)).unwrap();
        assert_eq!((home.blocks(), home.banks()), (miri_scaled(64, 4), 0));
        let overflow = <BoxedStore<2> as TphtStore<2>>::empty_overflow(miri_scaled(64, 4), 2).unwrap();
        assert_eq!((overflow.blocks(), overflow.banks()), (miri_scaled(64, 4), 2));
        assert_eq!(overflow.chain_head(0).load(core::sync::atomic::Ordering::Relaxed), 0xFFFF, "every chain starts empty");
        assert_eq!(
            <BoxedStore<2> as TphtStore<2>>::empty_overflow(4, 0).err(),
            Some(TphtError::BadBlockCount)
        );
        assert_eq!(<BoxedStore<2> as TphtStore<2>>::empty_home(3).err(), Some(TphtError::BadBlockCount));
    }
}
