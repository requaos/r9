//! chained — the two-choice dereference banks (`ChainedTphtOverflow`,
//! DS-04; IG-M07).
//!
//! Each bank is an arena of exactly [`BANK_NODES`] (255) overflow nodes,
//! indexed `0..=254`, so a node index always fits in one byte and `0xFF` is
//! never an index.  A home block maps to two candidate banks; a new node goes
//! to the candidate with more free nodes, and when both are full the insert
//! reports [`TphtError::BanksFull`].
//!
//! **Two-phase publication.**  A fresh node is claimed by a compare-exchange
//! of its state byte from free to [`WRITING`] (`0xFF`); the fingerprint, full
//! key, value words and chain link are stored; then the state byte is stored
//! to its published value with `Release`, and only after that is the node
//! linked at its block's chain head.  A reader that reaches a node whose
//! state is `WRITING` or free treats it as absent, so it never returns a
//! value from a node that is not published.
//!
//! **Serialisation contract.**  Claims of nodes in a shared bank by different
//! blocks are concurrent and are what the `WRITING` protocol covers.
//! Mutations of one block's chain (insert, remove) must be serialised by the
//! caller; in the flattened shard that is the block's seqlock, and a reader
//! that needs a consistent view across a concurrent remove validates against
//! that seqlock generation.  Standalone, concurrent readers of a chain with
//! one inserting writer are safe.
//!
//! Compendium listing 9.4 is not copied (CONTEXT D-03; RESEARCH Pitfall 6):
//! no node is written through a pointer cast from a shared reference, and the
//! listing's 7-bit `unpack_tiny_ptr` is not used.  Every field is an atomic,
//! and this module holds no `unsafe`.
//!
//! The words live in a [`TphtStore`](super::store::TphtStore) the consumer
//! names — the heap ([`BoxedStore`](super::store::BoxedStore)) or frames;
//! there is no default.  This module only asks the store for the chain head
//! of a block
//! and for a bank's nodes, counters and cursors.

use core::sync::atomic::Ordering;
#[cfg(test)]
use core::sync::atomic::{AtomicU8, AtomicUsize};

use super::feistel;
use super::store::TphtStore;
#[cfg(test)]
use super::store::BoxedStore;
use super::TphtError;

/// The number of overflow nodes in one bank: indices are `0..=254`, so a node
/// index always fits in one byte and `0xFF` is never an index.
pub const BANK_NODES: usize = 255;

/// The two-phase publication sentinel: a claimed node's state byte is
/// `WRITING` until its payload is stored and published.
pub const WRITING: u8 = 0xFF;

/// A free node's state byte.
const FREE: u8 = 0x00;

/// A published node's state byte.
const LIVE: u8 = 0x01;

/// The chain-end marker: no node is named by this link.
const END: u16 = 0xFFFF;

/// A test-only counter of nodes currently in the [`WRITING`] state, raised at
/// the claim and lowered at publication.  The concurrency pins use it to show
/// that a claim really happened and that no node is left half-published.
#[cfg(test)]
#[derive(Default)]
struct WritingHook {
    writing: AtomicUsize,
    claims: AtomicUsize,
    max_index: AtomicU8,
}

#[cfg(test)]
impl WritingHook {
    fn claimed(&self, index: usize) {
        self.writing.fetch_add(1, Ordering::Relaxed);
        self.claims.fetch_add(1, Ordering::Relaxed);
        self.max_index.fetch_max(index as u8, Ordering::Relaxed);
    }

    fn published(&self) {
        self.writing.fetch_sub(1, Ordering::Relaxed);
    }

    fn writing(&self) -> usize {
        self.writing.load(Ordering::Relaxed)
    }

    fn claims(&self) -> usize {
        self.claims.load(Ordering::Relaxed)
    }

    fn max_index(&self) -> u8 {
        self.max_index.load(Ordering::Relaxed)
    }
}

/// The overflow structure entries spill into: 255-node banks with two-choice
/// placement and the two-phase [`WRITING`] publication.  The words live in
/// `S`, a [`TphtStore`] the consumer names: the heap, or frames for a
/// consumer whose tables must not come from it.
pub struct ChainedTphtOverflow<const WORDS: usize, S: TphtStore<WORDS>> {
    store: S,
    #[cfg(test)]
    hook: WritingHook,
}

impl<const WORDS: usize, S: TphtStore<WORDS>> ChainedTphtOverflow<WORDS, S> {
    /// Build an overflow with `num_blocks` home blocks and `num_banks` banks.
    ///
    /// The block count follows [`super::index_bits`] (a power of two from 1
    /// to `1 << 32`); zero banks is [`TphtError::BadBlockCount`], and a store
    /// that cannot be had is [`TphtError::NoMemory`].
    pub fn new(num_blocks: usize, num_banks: usize) -> Result<Self, TphtError> {
        super::index_bits(num_blocks)?;
        if num_banks == 0 {
            return Err(TphtError::BadBlockCount);
        }
        Ok(Self {
            store: S::empty_overflow(num_blocks, num_banks)?,
            #[cfg(test)]
            hook: WritingHook::default(),
        })
    }

    /// The two candidate banks for a home block: `mix32(block) % num_banks`
    /// and `mix32(block ^ 0x9E37_79B9) % num_banks`; when they are equal and
    /// there is more than one bank, the second is the next bank.
    pub fn candidate_banks(&self, block: usize) -> (usize, usize) {
        let num_banks = self.store.banks();
        let mixed = block as u32;
        let first = (feistel::mix32(mixed) as usize) % num_banks;
        let mut second = (feistel::mix32(mixed ^ 0x9E37_79B9) as usize) % num_banks;
        if first == second && num_banks > 1 {
            second = (first + 1) % num_banks;
        }
        (first, second)
    }

    /// Insert `value` under `key` in `block`'s overflow chain.
    ///
    /// Returns [`TphtError::Exists`] when the full key is already present in
    /// the chain and [`TphtError::BanksFull`] when both candidate banks are
    /// full.  The caller serialises mutations of the block's chain.
    pub fn insert(&self, block: usize, key: u64, value: [u64; WORDS]) -> Result<(), TphtError> {
        let fingerprint = Self::fingerprint_of(key);
        if self.find(block, key, fingerprint).is_some() {
            return Err(TphtError::Exists);
        }
        let (first, second) = self.candidate_banks(block);
        let chosen = if self.free_count(second) > self.free_count(first) {
            second
        } else {
            first
        };
        let (bank, index) = match self.claim(chosen) {
            Some(index) => (chosen, index),
            None => {
                let other = if chosen == first { second } else { first };
                match self.claim(other) {
                    Some(index) => (other, index),
                    None => return Err(TphtError::BanksFull),
                }
            }
        };
        let choice = if bank == first { 0u16 } else { 1u16 };
        let node = self.store.node(bank, index);
        node.fingerprint.store(fingerprint, Ordering::Relaxed);
        node.key.store(key, Ordering::Relaxed);
        for (word, stored) in node.value.iter().zip(value.iter()) {
            word.store(*stored, Ordering::Relaxed);
        }
        let head = self.store.chain_head(block).load(Ordering::Acquire);
        node.next.store(head, Ordering::Relaxed);
        // Publish: the Release store makes the payload and the chain link
        // visible to a reader that observes `LIVE`.
        node.state.store(LIVE, Ordering::Release);
        #[cfg(test)]
        self.hook.published();
        self.store.chain_head(block).store((choice << 8) | index as u16, Ordering::Release);
        Ok(())
    }

    /// The entries on `block`'s chain: a walk of it, for the writer that
    /// serialises the block and is about to add to it (never the lookup
    /// path).  A node that is not published ends the count there.
    pub fn chain_len(&self, block: usize) -> usize {
        let (first, second) = self.candidate_banks(block);
        let mut link = self.store.chain_head(block).load(Ordering::Acquire);
        let mut len = 0;
        while link != END {
            let (choice, index) = decode(link);
            let bank = if choice == 0 { first } else { second };
            let node = self.store.node(bank, index);
            if node.state.load(Ordering::Acquire) != LIVE {
                break;
            }
            len += 1;
            link = node.next.load(Ordering::Acquire);
        }
        len
    }

    /// Look `key` up in `block`'s overflow chain: the 16-bit fingerprint is
    /// the first check, the full 64-bit key stored in the node is the second.
    pub fn lookup(&self, block: usize, key: u64) -> Option<[u64; WORDS]> {
        self.find(block, key, Self::fingerprint_of(key)).map(|(value, _link)| value)
    }

    /// Replace `key`'s value with `new` in place when its stored value equals
    /// `expected`.  The caller holds the home block's seqlock.
    pub fn compare_exchange_value(
        &self,
        block: usize,
        key: u64,
        expected: &[u64; WORDS],
        new: &[u64; WORDS],
    ) -> bool {
        let fingerprint = Self::fingerprint_of(key);
        let (first, second) = self.candidate_banks(block);
        let mut link = self.store.chain_head(block).load(Ordering::Acquire);
        while link != END {
            let (choice, index) = decode(link);
            let bank = if choice == 0 { first } else { second };
            let node = self.store.node(bank, index);
            if node.state.load(Ordering::Acquire) != LIVE {
                return false;
            }
            if node.fingerprint.load(Ordering::Relaxed) == fingerprint
                && node.key.load(Ordering::Relaxed) == key
            {
                let mut current = [0u64; WORDS];
                for (word, out) in node.value.iter().zip(current.iter_mut()) {
                    *out = word.load(Ordering::Relaxed);
                }
                if &current != expected {
                    return false;
                }
                for (word, out) in node.value.iter().zip(new.iter()) {
                    word.store(*out, Ordering::Release);
                }
                return true;
            }
            link = node.next.load(Ordering::Acquire);
        }
        false
    }

    /// Remove `key` from `block`'s overflow chain, returning whether an entry
    /// was removed.  The caller serialises mutations of the block's chain.
    pub fn remove(&self, block: usize, key: u64) -> bool {
        let fingerprint = Self::fingerprint_of(key);
        let (first, second) = self.candidate_banks(block);
        let mut previous: Option<u16> = None;
        let mut link = self.store.chain_head(block).load(Ordering::Acquire);
        while link != END {
            let (choice, index) = decode(link);
            let bank = if choice == 0 { first } else { second };
            let node = self.store.node(bank, index);
            if node.state.load(Ordering::Acquire) != LIVE {
                return false;
            }
            if node.fingerprint.load(Ordering::Relaxed) == fingerprint
                && node.key.load(Ordering::Relaxed) == key
            {
                let next = node.next.load(Ordering::Acquire);
                match previous {
                    None => self.store.chain_head(block).store(next, Ordering::Release),
                    Some(previous_link) => {
                        let (previous_choice, previous_index) = decode(previous_link);
                        let previous_bank = if previous_choice == 0 { first } else { second };
                        self.store.node(previous_bank, previous_index).next.store(next, Ordering::Release);
                    }
                }
                // Unlink first, free second: a reader still holding the old
                // link sees a free node and treats it as absent.
                node.state.store(FREE, Ordering::Release);
                self.store.bank_used(bank).fetch_sub(1, Ordering::Release);
                return true;
            }
            previous = Some(link);
            link = node.next.load(Ordering::Acquire);
        }
        false
    }

    /// The nodes in use and the capacity: `(sum of the banks' used counters,
    /// num_banks * 255)`.
    pub fn fill(&self) -> (usize, usize) {
        let used = (0..self.store.banks()).map(|bank| self.store.bank_used(bank).load(Ordering::Relaxed)).sum();
        (used, self.store.banks() * BANK_NODES)
    }

    /// Walk one block's chain for `key`; returns the value and the node link
    /// that names it.
    fn find(&self, block: usize, key: u64, fingerprint: u16) -> Option<([u64; WORDS], u16)> {
        let (first, second) = self.candidate_banks(block);
        let mut link = self.store.chain_head(block).load(Ordering::Acquire);
        while link != END {
            let (choice, index) = decode(link);
            let bank = if choice == 0 { first } else { second };
            let node = self.store.node(bank, index);
            // A node in WRITING or free is not published; treat it as absent.
            if node.state.load(Ordering::Acquire) != LIVE {
                return None;
            }
            if node.fingerprint.load(Ordering::Relaxed) == fingerprint
                && node.key.load(Ordering::Relaxed) == key
            {
                let mut value = [0u64; WORDS];
                for (word, out) in node.value.iter().zip(value.iter_mut()) {
                    *out = word.load(Ordering::Relaxed);
                }
                return Some((value, link));
            }
            link = node.next.load(Ordering::Acquire);
        }
        None
    }

    /// Claim a free node of `bank` by a compare-exchange from free to
    /// [`WRITING`].  A failed exchange means another claimer took that node,
    /// so the scan moves on; a bank with no free node yields `None`.
    fn claim(&self, bank: usize) -> Option<usize> {
        let start = self.store.bank_cursor(bank).fetch_add(1, Ordering::Relaxed) % BANK_NODES;
        for offset in 0..BANK_NODES {
            let index = (start + offset) % BANK_NODES;
            let node = self.store.node(bank, index);
            if node
                .state
                .compare_exchange(FREE, WRITING, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                self.store.bank_used(bank).fetch_add(1, Ordering::Relaxed);
                #[cfg(test)]
                self.hook.claimed(index);
                return Some(index);
            }
        }
        None
    }

    /// The 16-bit filter stored in a node: `feistel::fingerprint` over the
    /// full key, which is this standalone overflow's whole remainder.  A
    /// match is always verified against the node's full key.
    fn fingerprint_of(key: u64) -> u16 {
        feistel::fingerprint(key)
    }

    /// Claim every free node of one bank for a test, leaving them in
    /// `WRITING`; returns how many were claimed.  This constructs the state
    /// two-choice placement exists to handle: a full first candidate bank.
    #[cfg(test)]
    fn claim_bank_for_test(&self, bank: usize) -> usize {
        let mut claimed = 0;
        while self.claim(bank).is_some() {
            claimed += 1;
        }
        claimed
    }

    /// The raw chain-head link of a test block.
    #[cfg(test)]
    fn head_link_for_test(&self, block: usize) -> u16 {
        self.store.chain_head(block).load(Ordering::Relaxed)
    }

    /// The store the chain heads and banks live in.
    pub(crate) fn store(&self) -> &S {
        &self.store
    }

    /// The nodes of `bank` not yet claimed ([`BANK_NODES`] minus its used
    /// counter).
    fn free_count(&self, bank: usize) -> usize {
        BANK_NODES - self.store.bank_used(bank).load(Ordering::Relaxed)
    }

    /// Yield `(key, value)` of every published node of `block`'s chain,
    /// oldest link first.  A node in [`WRITING`] or free ends the walk, as
    /// it does a lookup.
    ///
    /// A chain is only mutated under the home block's seqlock (the
    /// serialisation contract above), and this walk does not take it: the
    /// shard's `for_each_spilled_in_block` does, and validates the block's
    /// generation once the walk is done.
    pub fn for_each_in_block(&self, block: usize, f: &mut impl FnMut(u64, [u64; WORDS])) {
        let (first, second) = self.candidate_banks(block);
        let mut link = self.store.chain_head(block).load(Ordering::Acquire);
        while link != END {
            let (choice, index) = decode(link);
            let bank = if choice == 0 { first } else { second };
            let node = self.store.node(bank, index);
            if node.state.load(Ordering::Acquire) != LIVE {
                return;
            }
            let key = node.key.load(Ordering::Relaxed);
            let mut value = [0u64; WORDS];
            for (word, out) in node.value.iter().zip(value.iter_mut()) {
                *out = word.load(Ordering::Relaxed);
            }
            f(key, value);
            link = node.next.load(Ordering::Acquire);
        }
    }
}

/// A link names a node as `(bank choice << 8) | node index`; [`END`] is the
/// empty-chain marker.  A node index is `0..=254`, so a link's index byte is
/// never `0xFF`.
fn decode(link: u16) -> (usize, usize) {
    ((link >> 8) as usize, (link & 0xFF) as usize)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Barrier};
    use std::thread;

    use super::*;
    use crate::tpht::miri_scaled;

    /// The overflow on the heap, named: no shard has a default store.
    type Overflow = ChainedTphtOverflow<2, BoxedStore<2>>;

    /// SplitMix64: a tiny seeded PRNG so every randomized test reproduces
    /// from its literal seed (no `rand`, no `proptest`).
    struct SplitMix64(u64);

    impl SplitMix64 {
        fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
    }

    /// Eight literal seeds for the fill pin (the first two are also the
    /// Miri-side run).
    const FILL_SEEDS: [u64; 8] = [
        0x0000_0000_0000_0307,
        0x1111_1111_1111_0307,
        0x2222_2222_2222_0307,
        0x3333_3333_3333_0307,
        0x4444_4444_4444_0307,
        0x5555_5555_5555_0307,
        0x6666_6666_6666_0307,
        0x7777_7777_7777_0307,
    ];

    /// A link is `(bank choice << 8) | node index`, or [`END`]; its index
    /// byte is never `0xFF` because a node index is `0..=254`.
    fn assert_link_is_a_node_index(link: u16) {
        if link != END {
            assert!(
                ((link & 0xFF) as usize) < BANK_NODES,
                "a link's index byte must be a node index, never 0xFF: {link:#06x}"
            );
            assert!(
                (link >> 8) as usize <= 1,
                "a link must name one of the block's two candidate banks: {link:#06x}"
            );
        }
    }

    #[test]
    fn ops_match_btreemap_model() {
        let blocks = miri_scaled(64, 4);
        let banks = miri_scaled(8, 1);
        let ops = miri_scaled(2_000, 50);
        let keys: Vec<u64> =
            (0..32u64).map(|i| 0x9E37_79B9_7F4A_7C15u64.wrapping_mul(i + 1)).collect();
        let overflow =
            Overflow::new(blocks, banks).expect("a power-of-two block count");
        let mut model: BTreeMap<(usize, u64), [u64; 2]> = BTreeMap::new();
        let mut rng = SplitMix64::new(0x0000_0000_0000_0307);
        for step in 0..ops {
            let block = (rng.next() as usize) % blocks;
            let key = keys[(rng.next() as usize) % keys.len()];
            let value = [key, !key];
            match rng.next() % 3 {
                0 => {
                    let result = overflow.insert(block, key, value);
                    if model.contains_key(&(block, key)) {
                        assert_eq!(
                            result,
                            Err(TphtError::Exists),
                            "a second insert must report Exists (step {step}, block {block}, key {key})"
                        );
                        assert_eq!(
                            overflow.lookup(block, key),
                            model.get(&(block, key)).copied(),
                            "a refused insert must leave the first value (step {step})"
                        );
                    } else {
                        result.expect("a table holding 32 keys has room");
                        assert_eq!(
                            overflow.lookup(block, key),
                            Some(value),
                            "an inserted key must resolve to its value (step {step})"
                        );
                        model.insert((block, key), value);
                    }
                }
                1 => {
                    assert_eq!(
                        overflow.lookup(block, key),
                        model.get(&(block, key)).copied(),
                        "lookup disagrees with the model (step {step}, block {block}, key {key})"
                    );
                }
                _ => {
                    let removed = overflow.remove(block, key);
                    assert_eq!(
                        removed,
                        model.remove(&(block, key)).is_some(),
                        "remove disagrees with the model (step {step}, block {block}, key {key})"
                    );
                    assert_eq!(
                        overflow.lookup(block, key),
                        None,
                        "a removed key must not resolve (step {step})"
                    );
                }
            }
        }
        assert_eq!(
            overflow.fill().0,
            model.len(),
            "the fill count must equal the live entries in the model"
        );
        for (&(block, key), &value) in &model {
            assert_eq!(
                overflow.lookup(block, key),
                Some(value),
                "the final state disagrees with the model (block {block}, key {key})"
            );
        }
    }

    #[test]
    fn fingerprint_collisions_are_verified_by_full_key() {
        // Two keys whose 16-bit fingerprints collide, found by an independent
        // search over sequential keys; the test re-derives and asserts the
        // collision, so a change to `fingerprint` cannot silently remove it.
        let (a, b) = (37u64, 568u64);
        assert_ne!(a, b, "the pair must be two different full keys");
        assert_eq!(
            feistel::fingerprint(a),
            feistel::fingerprint(b),
            "the pair must share a 16-bit fingerprint"
        );
        let overflow = Overflow::new(1, 1).expect("one block and one bank");
        overflow.insert(0, a, [a, !a]).expect("the first key stores");
        overflow
            .insert(0, b, [b, !b])
            .expect("the second key stores despite the fingerprint collision");
        assert_eq!(
            overflow.lookup(0, a),
            Some([a, !a]),
            "the fingerprint collision cannot hide key a"
        );
        assert_eq!(
            overflow.lookup(0, b),
            Some([b, !b]),
            "the fingerprint collision cannot hide key b"
        );
    }

    #[test]
    fn bank_holds_exactly_255_nodes() {
        // Spread the 255 inserts over many blocks so each chain scan is short:
        // the capacity is a property of the bank, not of one block's chain.
        let blocks = miri_scaled(64, 64);
        let overflow = Overflow::new(blocks, 1).expect("one bank");
        for key in 0..BANK_NODES as u64 {
            overflow
                .insert(key as usize % blocks, key, [key, !key])
                .expect("a bank holds exactly 255 nodes");
        }
        assert_eq!(
            overflow.insert(0, 0xDEAD_BEEF, [0, 0]),
            Err(TphtError::BanksFull),
            "the 256th node must report BanksFull"
        );
        assert_eq!(overflow.fill(), (BANK_NODES, BANK_NODES), "the bank is full at 255 of 255");
        assert_eq!(overflow.lookup(0, 0), Some([0, !0]), "the first stored key still resolves");
    }

    #[test]
    fn two_choice_fails_over_to_second_bank() {
        let overflow = Overflow::new(2, 2).expect("two blocks and two banks");
        let (first, second) = overflow.candidate_banks(0);
        assert_ne!(first, second, "two banks give a block two distinct candidates");
        assert_eq!(
            overflow.claim_bank_for_test(first),
            BANK_NODES,
            "the test fills the first candidate bank"
        );
        assert_eq!(overflow.fill(), (BANK_NODES, 2 * BANK_NODES), "one bank is fully claimed");
        overflow
            .insert(0, 0x5EED, [0x5EED, !0x5EED])
            .expect("the second candidate bank still has room");
        assert_eq!(overflow.lookup(0, 0x5EED), Some([0x5EED, !0x5EED]));
        assert_eq!(
            overflow.fill().0,
            BANK_NODES + 1,
            "the insert claimed one node of the second bank"
        );
        let link = overflow.head_link_for_test(0);
        assert_ne!(link, END, "the block's chain head names the new node");
        assert_eq!((link >> 8) as usize, 1, "the node went to the second candidate bank");
        assert_link_is_a_node_index(link);
    }

    #[test]
    fn empty_overflow_reads_nothing() {
        // The empty answers (`None`, `false`) are right for an empty
        // structure; this test is a regression guard from the RED skeleton on.
        let overflow =
            Overflow::new(miri_scaled(1, 1), 1).expect("one block and one bank");
        assert_eq!(overflow.lookup(0, 0xDEAD_BEEF), None, "an empty overflow resolves nothing");
        assert!(!overflow.remove(0, 0xDEAD_BEEF), "an empty overflow removes nothing");
    }

    #[test]
    fn fill_exceeds_95_percent_before_first_failure() {
        // Fill is nodes in use divided by (255 * num_banks) at the first
        // insert that finds both candidate banks full.  "Allocation failure"
        // means that insert, not a heap failure (RESEARCH Open Question 7).
        //
        // A two-bank table (the Miri size) cannot show a 64-bank fill
        // figure, so the fraction is asserted only in native runs; the insert
        // loop runs in both, and at least one insert must succeed in both.
        let blocks = miri_scaled(4_096, 4);
        let banks = miri_scaled(64, 1);
        let seed_count = miri_scaled(FILL_SEEDS.len(), 2);
        // Miri runs the insert loop up to the 50-operation floor; the
        // first-BanksFull fill measurement is the native run's.
        let miri_budget = if cfg!(miri) { 50 } else { usize::MAX };
        let capacity = banks * BANK_NODES;
        let mut min_fraction = 1.0f64;
        for &seed in &FILL_SEEDS[..seed_count] {
            let overflow =
                Overflow::new(blocks, banks).expect("a power-of-two block count");
            let mut rng = SplitMix64::new(seed);
            let mut used = 0;
            let mut steps = 0;
            loop {
                if used == miri_budget {
                    break;
                }
                assert!(
                    steps < capacity * 3,
                    "seed {seed:#018x} never reported both candidate banks full"
                );
                steps += 1;
                let block = (rng.next() as usize) % blocks;
                let key = rng.next();
                match overflow.insert(block, key, [key, !key]) {
                    Ok(()) => used += 1,
                    Err(TphtError::BanksFull) => break,
                    Err(TphtError::Exists) => continue,
                    Err(other) => panic!("unexpected insert error: {other:?}"),
                }
            }
            let (reported, reported_capacity) = overflow.fill();
            assert_eq!(
                reported, used,
                "fill() must report the successful inserts (seed {seed:#018x})"
            );
            assert_eq!(reported_capacity, capacity, "fill() must report 255 nodes per bank");
            assert!(used > 0, "at least one insert must succeed (seed {seed:#018x})");
            let fraction = used as f64 / capacity as f64;
            min_fraction = min_fraction.min(fraction);
            println!(
                "FILL chained seed={seed:#018x} used={used} capacity={capacity} fraction={fraction:.4}"
            );
            if !cfg!(miri) {
                assert!(
                    fraction > 0.95,
                    "seed {seed:#018x} filled only {fraction:.4} ({used}/{capacity}) before the first \
                     insert that found both candidate banks full; DS-04 requires over 0.95"
                );
            }
        }
        println!("FILL chained min={min_fraction:.4}");
    }

    #[test]
    fn stress_concurrent_claims_never_share_a_node() {
        let threads = miri_scaled(4, 2);
        let ops = miri_scaled(100, 30);
        let blocks = threads;
        // Two banks natively make every block share both candidate banks;
        // one bank under Miri makes them share the single bank.
        let banks = miri_scaled(2, 1);
        let overflow =
            Arc::new(Overflow::new(blocks, banks).expect("a valid bank count"));
        let barrier = Arc::new(Barrier::new(threads));
        let mut handles = Vec::new();
        for thread_index in 0..threads {
            let overflow = Arc::clone(&overflow);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                barrier.wait();
                let mut inserted = 0;
                for i in 0..ops {
                    let key = ((thread_index as u64) << 32) | i as u64;
                    overflow
                        .insert(thread_index, key, [key, !key])
                        .expect("disjoint key sets under the bank capacity must insert");
                    inserted += 1;
                }
                inserted
            }));
        }
        let total: usize =
            handles.into_iter().map(|handle| handle.join().expect("stress thread completes")).sum();
        assert!(total > 0, "at least one insert must succeed");
        assert_eq!(
            overflow.fill().0,
            total,
            "the fill count must equal the successful inserts, so no node was claimed twice"
        );
        for thread_index in 0..threads {
            for i in 0..ops {
                let key = ((thread_index as u64) << 32) | i as u64;
                assert_eq!(
                    overflow.lookup(thread_index, key),
                    Some([key, !key]),
                    "every inserted key resolves to its own self-checking value"
                );
            }
        }
    }

    #[test]
    fn stress_reader_never_sees_partial_node() {
        let readers = miri_scaled(3, 1);
        let writer_ops = miri_scaled(300, 30);
        // One block's two candidate banks hold up to 510 nodes natively; one
        // bank under Miri still holds the 30-operation floor.
        let banks = miri_scaled(2, 1);
        let overflow = Arc::new(
            Overflow::new(1, banks).expect("one block and a valid bank count"),
        );
        let barrier = Arc::new(Barrier::new(readers + 1));
        let mut handles = Vec::new();
        {
            let overflow = Arc::clone(&overflow);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                barrier.wait();
                let mut inserted = 0;
                for i in 0..writer_ops {
                    let key = i as u64;
                    overflow
                        .insert(0, key, [key, !key])
                        .expect("one block with two banks holds every key");
                    inserted += 1;
                }
                assert!(inserted > 0, "the writer must insert at least one key");
            }));
        }
        for reader in 0..readers {
            let overflow = Arc::clone(&overflow);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                barrier.wait();
                let mut rng = SplitMix64::new(0x0000_0000_0000_0e07 ^ reader as u64);
                for _ in 0..writer_ops {
                    let key = rng.next() % writer_ops as u64;
                    if let Some(value) = overflow.lookup(0, key) {
                        assert_eq!(value[0], key, "a reader got another key's value");
                        assert_eq!(
                            value[1], !key,
                            "a reader got a partially written node for key {key}"
                        );
                    }
                }
            }));
        }
        for handle in handles {
            handle.join().expect("stress thread completes");
        }
    }

    #[test]
    fn writing_sentinel_is_never_a_node_index() {
        let threads = miri_scaled(4, 2);
        let ops = miri_scaled(50, 30);
        let banks = miri_scaled(2, 1);
        let overflow =
            Arc::new(Overflow::new(threads, banks).expect("a valid bank count"));
        let barrier = Arc::new(Barrier::new(threads));
        let mut handles = Vec::new();
        for thread_index in 0..threads {
            let overflow = Arc::clone(&overflow);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                barrier.wait();
                for i in 0..ops {
                    let key = ((thread_index as u64) << 32) | i as u64;
                    overflow
                        .insert(thread_index, key, [key, !key])
                        .expect("disjoint key sets under the bank capacity must insert");
                }
            }));
        }
        for handle in handles {
            handle.join().expect("stress thread completes");
        }
        assert!(
            overflow.hook.claims() >= 1,
            "at least one insert must claim a node before this pin can mean anything"
        );
        assert_eq!(overflow.hook.writing(), 0, "every claimed node was published");
        assert!(
            overflow.hook.max_index() < BANK_NODES as u8,
            "a claimed index is a node index, never 0xFF"
        );
        for block in 0..overflow.store.blocks() {
            assert_link_is_a_node_index(overflow.store.chain_head(block).load(Ordering::Relaxed));
        }
        for bank in 0..overflow.store.banks() {
            for index in 0..BANK_NODES {
                let node = overflow.store.node(bank, index);
                assert_link_is_a_node_index(node.next.load(Ordering::Relaxed));
                let state = node.state.load(Ordering::Relaxed);
                assert!(
                    state == FREE || state == LIVE,
                    "no node is left in WRITING after the run (state {state:#04x})"
                );
            }
        }
    }

    #[test]
    fn compare_exchange_value_updates_chain_node_in_place() {
        let overflow = Overflow::new(miri_scaled(2, 1), 1).expect("valid overflow");
        overflow.insert(0, 77, [77, 100]).expect("insert");
        assert!(!overflow.compare_exchange_value(0, 77, &[77, 999], &[77, 200]));
        assert_eq!(overflow.lookup(0, 77), Some([77, 100]));
        assert!(overflow.compare_exchange_value(0, 77, &[77, 100], &[77, 200]));
        assert_eq!(overflow.lookup(0, 77), Some([77, 200]));
        assert_eq!(overflow.fill().0, 1, "in-place update allocates no extra node");
    }
}
