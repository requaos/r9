//! roaring — the hand-written Roaring bitmap (array, bitmap and run
//! containers) with its differential tests against a `BTreeSet` model and
//! the crates.io `roaring` test oracle.
//!
//! A bitmap is a sorted vector of chunks keyed by the high 16 bits of the
//! value; each chunk holds exactly one container over the low 16 bits:
//!
//! * `Array` — a sorted `Vec<u16>` holding at most [`ARRAY_MAX`] values;
//! * `Bitmap` — a boxed `[u64; 1024]` (65,536 bits) plus its cardinality;
//! * `Run` — sorted `(start, length)` pairs, where a pair covers
//!   `start ..= start + length` and `length` counts the additional values
//!   (Lemire et al., arXiv:1603.06549).
//!
//! The conversion sites are fixed so results are deterministic: an array
//! becomes a bitmap when an insert would take its cardinality past
//! [`ARRAY_MAX`]; a bitmap becomes an array when a removal brings it down to
//! [`ARRAY_MAX`]; a run container becomes a bitmap when an edit would leave
//! it more pairs than a bitmap container's bytes (a fragmented run list
//! never outgrows the bitmap it replaces); [`RoaringBitmap::run_optimize`]
//! rewrites each container in the smallest of the three forms; and the
//! crate-visible `insert_compact` applies that same smallest-form rule to
//! the one container it touched.
//! Set operations are not conversion sites: they build new containers (array
//! at or below [`ARRAY_MAX`], else bitmap) and an empty result container is
//! dropped with its chunk.
//!
//! [`crate::setops`] dispatches bitmap operations to scalar or SIMD kernels
//! and implements array intersection.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::{Range, RangeInclusive};

use crate::setops;

pub mod idset64;

/// The cardinality at which an array container becomes a bitmap container.
pub const ARRAY_MAX: usize = 4096;

const CHUNK_BITS: u32 = 16;
const CHUNK_LOW_MASK: u32 = 0xFFFF;
const BITMAP_BITS: usize = 65_536;
const BITMAP_BYTES: usize = 8_192;

#[derive(Clone)]
struct Chunk {
    key: u16,
    container: Container,
}

#[derive(Clone)]
enum Container {
    Array(Vec<u16>),
    Bitmap(Box<[u64; 1024]>, u32),
    Run(Vec<(u16, u16)>),
}

/// A hand-written Roaring bitmap over the full `u32` range.
#[derive(Clone)]
pub struct RoaringBitmap {
    chunks: Vec<Chunk>,
}

impl RoaringBitmap {
    /// An empty bitmap.
    pub const fn new() -> Self {
        Self { chunks: Vec::new() }
    }

    /// Inserts `v`; returns whether it was absent.
    pub fn insert(&mut self, v: u32) -> bool {
        self.insert_inner(v)
    }

    fn insert_inner(&mut self, v: u32) -> bool {
        let key = (v >> CHUNK_BITS) as u16;
        let low = (v & CHUNK_LOW_MASK) as u16;
        let at = self.chunks.partition_point(|chunk| chunk.key < key);
        if at < self.chunks.len() && self.chunks[at].key == key {
            let container = &mut self.chunks[at].container;
            let inserted = container.insert_low(low);
            if inserted {
                container.maybe_upgrade_array();
            }
            inserted
        } else {
            self.chunks.insert(
                at,
                Chunk {
                    key,
                    container: Container::Array(vec![low]),
                },
            );
            true
        }
    }

    /// Removes `v`; returns whether it was present.
    pub fn remove(&mut self, v: u32) -> bool {
        let key = (v >> CHUNK_BITS) as u16;
        let low = (v & CHUNK_LOW_MASK) as u16;
        let at = self.chunks.partition_point(|chunk| chunk.key < key);
        if at >= self.chunks.len() || self.chunks[at].key != key {
            return false;
        }
        if !self.chunks[at].container.remove_low(low) {
            return false;
        }
        if self.chunks[at].container.is_empty() {
            self.chunks.remove(at);
        } else {
            self.chunks[at].container.maybe_downgrade_bitmap();
        }
        true
    }

    /// Whether `v` is present.
    pub fn contains(&self, v: u32) -> bool {
        let key = (v >> CHUNK_BITS) as u16;
        self.contains_chunk_value(key, (v & CHUNK_LOW_MASK) as u16)
    }

    /// Whether the chunk `key` holds `low`.
    fn contains_chunk_value(&self, key: u16, low: u16) -> bool {
        let at = self.chunks.partition_point(|chunk| chunk.key < key);
        at < self.chunks.len() && self.chunks[at].key == key && self.chunks[at].container.contains_low(low)
    }

    /// Whether the bitmap has any value in the chunk `key`.
    fn has_chunk(&self, key: u16) -> bool {
        let at = self.chunks.partition_point(|chunk| chunk.key < key);
        at < self.chunks.len() && self.chunks[at].key == key
    }

    /// The first run of `len` consecutive values of the bitmap, none of
    /// them in `a` or in `b`: its first value, or `None` when there is
    /// none (and for `len` 0).  The page allocator finds the frames it
    /// hands the kernel heap this way.  Each chunk is walked once; a
    /// chunk with nothing of `a` or `b` in it that is one run container
    /// is answered from its pairs, which is the shape of a machine's
    /// free memory at boot.
    pub fn find_run_excluding(&self, len: usize, a: &Self, b: &Self) -> Option<u32> {
        if len == 0 {
            return None;
        }
        // The run being counted: its first value and how long it is so
        // far; a gap or an excluded value starts it over.
        let (mut start, mut run) = (0u32, 0usize);
        for chunk in &self.chunks {
            let high = (u32::from(chunk.key)) << CHUNK_BITS;
            if !a.has_chunk(chunk.key) && !b.has_chunk(chunk.key) && let Container::Run(runs) = &chunk.container {
                for &(low, length) in runs {
                    let (first, last) = (high | u32::from(low), high | u32::from(low + length));
                    if run > 0 && first == start + run as u32 {
                        run += length as usize + 1;
                    } else {
                        (start, run) = (first, length as usize + 1);
                    }
                    if run >= len {
                        return Some(start);
                    }
                    // Only a pair ending at the chunk's top can carry the
                    // run into the next chunk.
                    run = if last == high | CHUNK_LOW_MASK { run } else { 0 };
                }
                continue;
            }
            let values = ContainerValues::new(chunk);
            for low in values {
                if a.contains_chunk_value(chunk.key, low) || b.contains_chunk_value(chunk.key, low) {
                    run = 0;
                    continue;
                }
                let value = high | u32::from(low);
                if run > 0 && value == start + run as u32 {
                    run += 1;
                } else {
                    (start, run) = (value, 1);
                }
                if run == len {
                    return Some(start);
                }
            }
        }
        None
    }

    /// The number of distinct values.
    pub fn len(&self) -> u64 {
        self.chunks.iter().map(|chunk| chunk.container.cardinality() as u64).sum()
    }

    /// Whether the bitmap holds no values.
    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// Ascending iteration over the values.
    pub fn iter(&self) -> Iter<'_> {
        Iter {
            chunks: self.chunks.iter(),
            current: None,
        }
    }

    /// The largest value, or `None` when the bitmap is empty.  The last
    /// chunk holds it (chunks are sorted and never empty) and each
    /// container knows its own top: a lookup, not a walk.
    pub fn last(&self) -> Option<u32> {
        let chunk = self.chunks.last()?;
        Some((u32::from(chunk.key) << CHUNK_BITS) | u32::from(chunk.container.last_low()?))
    }

    /// The smallest value, or `None` when the bitmap is empty: a lookup in
    /// the first chunk's container, the mirror of [`Self::last`].
    pub fn first(&self) -> Option<u32> {
        let chunk = self.chunks.first()?;
        Some((u32::from(chunk.key) << CHUNK_BITS) | u32::from(chunk.container.first_low()?))
    }

    /// The smallest value at or above `from` that is NOT in the bitmap, or
    /// `None` when every value in `from..=u32::MAX` is present.  A slot
    /// allocator keeping its occupied set here finds its lowest free slot
    /// as `next_absent(0)`.  A chunk the bitmap does not hold answers at
    /// once; a held one is asked of its container, and only a container
    /// full from the query point to its top passes the query on.
    pub fn next_absent(&self, from: u32) -> Option<u32> {
        let mut key = from >> CHUNK_BITS;
        let mut low = (from & CHUNK_LOW_MASK) as u16;
        let mut at = self.chunks.partition_point(|chunk| u32::from(chunk.key) < key);
        loop {
            let held = self.chunks.get(at).filter(|chunk| u32::from(chunk.key) == key);
            let Some(chunk) = held else {
                return Some((key << CHUNK_BITS) | u32::from(low));
            };
            if let Some(free) = chunk.container.next_absent_low(low) {
                return Some((key << CHUNK_BITS) | u32::from(free));
            }
            if key == u32::from(u16::MAX) {
                return None;
            }
            (key, low, at) = (key + 1, 0, at + 1);
        }
    }

    /// Remove and return the largest value, or `None` when the bitmap is
    /// empty.
    pub fn pop_last(&mut self) -> Option<u32> {
        let value = self.last()?;
        self.remove(value);
        Some(value)
    }

    /// Inserts every value in `range`.
    pub fn insert_range(&mut self, range: RangeInclusive<u32>) {
        for value in range {
            self.insert(value);
        }
    }

    /// Inserts every value of the half-open `range`, building each chunk's
    /// container whole: a chunk the range covers entirely and that holds
    /// nothing yet takes ONE run pair, so a machine's frames cost a few
    /// bytes of memory per chunk, never an 8 KiB bitmap container. A chunk
    /// the range only partly covers, or that already holds values, takes
    /// the values one by one and is then rewritten in its smallest form.
    pub fn insert_run(&mut self, range: Range<u32>) {
        let (start, end) = (range.start, range.end);
        if start >= end {
            return;
        }
        let (first_chunk, last_chunk) = (start >> CHUNK_BITS, (end - 1) >> CHUNK_BITS);
        for chunk in first_chunk..=last_chunk {
            let key = chunk as u16;
            // The range's own bounds on its first and last chunk, the
            // chunk's on the ones between.
            let low_start = if chunk == first_chunk { start & CHUNK_LOW_MASK } else { 0 };
            let low_end = if ((chunk + 1) << CHUNK_BITS) <= end { 1 << CHUNK_BITS } else { end & CHUNK_LOW_MASK };
            let at = self.chunks.partition_point(|chunk| chunk.key < key);
            let whole = low_start == 0 && low_end == 1 << CHUNK_BITS;
            if whole && (at == self.chunks.len() || self.chunks[at].key != key) {
                self.chunks.insert(at, Chunk { key, container: Container::Run(vec![(0, u16::MAX)]) });
            } else {
                for low in low_start..low_end {
                    self.insert_inner((chunk << CHUNK_BITS) | low);
                }
                let at = self.chunks.partition_point(|chunk| chunk.key < key);
                self.chunks[at].container.compact();
            }
        }
    }

    /// Rewrites every container in the smallest of the three forms.
    pub fn run_optimize(&mut self) {
        for chunk in &mut self.chunks {
            chunk.container.compact();
        }
    }

    /// Inserts `v` and rewrites only the touched container in its smallest
    /// form — the same rule [`Self::run_optimize`] applies to every one.
    /// `ClientSet` uses this for every insert in its `Roaring` state, so
    /// contiguous ids collapse into one run container (DS-06).
    pub(crate) fn insert_compact(&mut self, v: u32) -> bool {
        let inserted = self.insert_inner(v);
        let key = (v >> CHUNK_BITS) as u16;
        let at = self.chunks.partition_point(|chunk| chunk.key < key);
        if at < self.chunks.len() && self.chunks[at].key == key {
            self.chunks[at].container.compact();
        }
        inserted
    }

    /// Union with `other`.
    pub fn union(&self, other: &Self) -> Self {
        self.combine(other, SetOp::Union)
    }

    /// Intersection with `other`.
    pub fn intersection(&self, other: &Self) -> Self {
        self.combine(other, SetOp::Intersection)
    }

    /// Difference `self \ other`.
    pub fn difference(&self, other: &Self) -> Self {
        self.combine(other, SetOp::Difference)
    }

    /// In place: `self` becomes `self \ other`.
    pub fn andnot(&mut self, other: &Self) {
        *self = self.difference(other);
    }

    /// Chunk-wise merge of the two sorted chunk lists.
    fn combine(&self, other: &Self, op: SetOp) -> Self {
        self.combine_with(other, op, combine_containers)
    }

    fn combine_with(
        &self,
        other: &Self,
        op: SetOp,
        combine_pair: impl Fn(&Container, &Container, SetOp) -> Option<Container>,
    ) -> Self {
        let mut chunks = Vec::new();
        let mut left = 0usize;
        let mut right = 0usize;
        while left < self.chunks.len() || right < other.chunks.len() {
            let key = match (self.chunks.get(left), other.chunks.get(right)) {
                (Some(a), Some(b)) => a.key.min(b.key),
                (Some(a), None) => a.key,
                (None, Some(b)) => b.key,
                (None, None) => break,
            };
            let a = if self.chunks.get(left).is_some_and(|chunk| chunk.key == key) {
                let chunk = &self.chunks[left];
                left += 1;
                Some(chunk)
            } else {
                None
            };
            let b = if other.chunks.get(right).is_some_and(|chunk| chunk.key == key) {
                let chunk = &other.chunks[right];
                right += 1;
                Some(chunk)
            } else {
                None
            };
            let container = match (a, b) {
                (Some(a), Some(b)) => combine_pair(&a.container, &b.container, op),
                (Some(a), None) => match op {
                    SetOp::Union | SetOp::Difference => Some(a.container.clone()),
                    SetOp::Intersection => None,
                },
                (None, Some(b)) => match op {
                    SetOp::Union => Some(b.container.clone()),
                    SetOp::Intersection | SetOp::Difference => None,
                },
                (None, None) => None,
            };
            if let Some(container) = container {
                chunks.push(Chunk { key, container });
            }
        }
        Self { chunks }
    }
}

/// The three results a pair of containers can produce.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SetOp {
    Union,
    Intersection,
    Difference,
}

fn combine_containers(a: &Container, b: &Container, op: SetOp) -> Option<Container> {
    match (a, b) {
        (Container::Bitmap(a_words, _), Container::Bitmap(b_words, _)) => {
            let mut out = zero_words();
            let card = match op {
                SetOp::Union => setops::bitmap_or(a_words, b_words, &mut out),
                SetOp::Intersection => setops::bitmap_and(a_words, b_words, &mut out),
                SetOp::Difference => setops::bitmap_andnot(a_words, b_words, &mut out),
            };
            Container::from_words(card, out)
        }
        (Container::Array(a_values), Container::Array(b_values)) => match op {
            SetOp::Union => array_union(a_values, b_values),
            SetOp::Intersection => {
                let mut out = Vec::new();
                setops::array_intersect(a_values, b_values, &mut out);
                if out.is_empty() {
                    None
                } else {
                    Some(Container::Array(out))
                }
            }
            SetOp::Difference => array_difference(a_values, b_values),
        },
        (Container::Array(values), other) => combine_array_with(values, other, true, op),
        (other, Container::Array(values)) => combine_array_with(values, other, false, op),
        _ => {
            let a_words = a.to_words();
            let b_words = b.to_words();
            let mut out = zero_words();
            let card = match op {
                SetOp::Union => setops::bitmap_or(&a_words, &b_words, &mut out),
                SetOp::Intersection => setops::bitmap_and(&a_words, &b_words, &mut out),
                SetOp::Difference => setops::bitmap_andnot(&a_words, &b_words, &mut out),
            };
            Container::from_words(card, out)
        }
    }
}

/// A mixed pairing: the sorted array probes or paints the other container,
/// so no word loop over two bitmap containers is written here.
fn combine_array_with(values: &[u16], other: &Container, array_is_left: bool, op: SetOp) -> Option<Container> {
    match op {
        SetOp::Union => {
            let mut words = other.to_words();
            let mut card = other.cardinality();
            for &value in values {
                let word = value as usize / 64;
                let mask = 1u64 << (value as usize % 64);
                if words[word] & mask == 0 {
                    words[word] |= mask;
                    card += 1;
                }
            }
            Container::from_words(card, words)
        }
        SetOp::Intersection => {
            let mut out = Vec::with_capacity(values.len());
            for &value in values {
                if other.contains_low(value) {
                    out.push(value);
                }
            }
            if out.is_empty() {
                None
            } else {
                Some(Container::Array(out))
            }
        }
        SetOp::Difference => {
            if array_is_left {
                let mut out = Vec::with_capacity(values.len());
                for &value in values {
                    if !other.contains_low(value) {
                        out.push(value);
                    }
                }
                if out.is_empty() {
                    None
                } else {
                    Some(Container::Array(out))
                }
            } else {
                let mut words = other.to_words();
                let card = other.cardinality();
                let mut removed = 0u32;
                for &value in values {
                    let word = value as usize / 64;
                    let mask = 1u64 << (value as usize % 64);
                    if words[word] & mask != 0 {
                        words[word] &= !mask;
                        removed += 1;
                    }
                }
                Container::from_words(card - removed, words)
            }
        }
    }
}

fn array_union(a: &[u16], b: &[u16]) -> Option<Container> {
    let mut merged: Vec<u16> = Vec::with_capacity(a.len() + b.len());
    let mut i = 0usize;
    let mut j = 0usize;
    while i < a.len() || j < b.len() {
        let value = if j >= b.len() || (i < a.len() && a[i] < b[j]) {
            let value = a[i];
            i += 1;
            value
        } else if i >= a.len() || b[j] < a[i] {
            let value = b[j];
            j += 1;
            value
        } else {
            let value = a[i];
            i += 1;
            j += 1;
            value
        };
        merged.push(value);
    }
    if merged.is_empty() {
        return None;
    }
    if merged.len() <= ARRAY_MAX {
        Some(Container::Array(merged))
    } else {
        let card = merged.len() as u32;
        let mut words = zero_words();
        for value in merged {
            words[value as usize / 64] |= 1u64 << (value as usize % 64);
        }
        Some(Container::Bitmap(words, card))
    }
}

fn array_difference(a: &[u16], b: &[u16]) -> Option<Container> {
    let mut out: Vec<u16> = Vec::with_capacity(a.len());
    let mut j = 0usize;
    for &value in a {
        while j < b.len() && b[j] < value {
            j += 1;
        }
        if j < b.len() && b[j] == value {
            continue;
        }
        out.push(value);
    }
    if out.is_empty() {
        None
    } else {
        Some(Container::Array(out))
    }
}

impl Default for RoaringBitmap {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for RoaringBitmap {
    /// Equality is by contents: the same values in different container kinds
    /// are equal.
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl Eq for RoaringBitmap {}

impl core::fmt::Debug for RoaringBitmap {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "RoaringBitmap {{ len: {} }}", self.len())
    }
}

/// Ascending iterator over a [`RoaringBitmap`].
pub struct Iter<'a> {
    chunks: core::slice::Iter<'a, Chunk>,
    current: Option<(u16, ContainerValues<'a>)>,
}

impl Iterator for Iter<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        loop {
            if let Some((key, values)) = self.current.as_mut() {
                if let Some(low) = values.next() {
                    return Some(((*key as u32) << CHUNK_BITS) | low as u32);
                }
                self.current = None;
            }
            let chunk = self.chunks.next()?;
            self.current = Some((chunk.key, ContainerValues::new(chunk)));
        }
    }
}

enum ContainerValues<'a> {
    Array(core::slice::Iter<'a, u16>),
    Bitmap {
        words: &'a [u64; 1024],
        index: usize,
        word: u64,
    },
    Run {
        runs: core::slice::Iter<'a, (u16, u16)>,
        next: u32,
        end: u32,
    },
}

impl<'a> ContainerValues<'a> {
    fn new(chunk: &'a Chunk) -> Self {
        match &chunk.container {
            Container::Array(values) => Self::Array(values.iter()),
            Container::Bitmap(words, _) => Self::Bitmap {
                words,
                index: 0,
                word: 0,
            },
            Container::Run(runs) => Self::Run {
                runs: runs.iter(),
                next: 1,
                end: 0,
            },
        }
    }
}

impl Iterator for ContainerValues<'_> {
    type Item = u16;

    fn next(&mut self) -> Option<u16> {
        match self {
            Self::Array(values) => values.next().copied(),
            Self::Bitmap { words, index, word } => loop {
                if *word != 0 {
                    let bit = word.trailing_zeros() as usize;
                    *word &= *word - 1;
                    return Some(((*index - 1) * 64 + bit) as u16);
                }
                if *index >= words.len() {
                    return None;
                }
                *word = words[*index];
                *index += 1;
            },
            Self::Run { runs, next, end } => loop {
                if *next <= *end {
                    let value = *next;
                    *next += 1;
                    return Some(value as u16);
                }
                let (start, length) = runs.next()?;
                *next = *start as u32;
                *end = *start as u32 + *length as u32;
            },
        }
    }
}

impl Container {
    fn cardinality(&self) -> u32 {
        match self {
            Self::Array(values) => values.len() as u32,
            Self::Bitmap(_, card) => *card,
            Self::Run(runs) => runs.iter().map(|&(_, length)| length as u32 + 1).sum(),
        }
    }

    fn is_empty(&self) -> bool {
        self.cardinality() == 0
    }

    /// The largest low value, `None` when the container is empty.
    fn last_low(&self) -> Option<u16> {
        match self {
            Self::Array(values) => values.last().copied(),
            Self::Bitmap(words, _) => words.iter().rev().position(|&word| word != 0).map(|from_top| {
                let word = words[words.len() - 1 - from_top];
                ((words.len() - 1 - from_top) * 64) as u16 + (63 - word.leading_zeros()) as u16
            }),
            Self::Run(runs) => runs.last().map(|&(start, length)| start + length),
        }
    }

    /// The smallest low value, `None` when the container is empty.
    fn first_low(&self) -> Option<u16> {
        match self {
            Self::Array(values) => values.first().copied(),
            Self::Bitmap(words, _) => words
                .iter()
                .position(|&word| word != 0)
                .map(|at| (at * 64) as u16 + words[at].trailing_zeros() as u16),
            Self::Run(runs) => runs.first().map(|&(start, _)| start),
        }
    }

    /// The smallest low value at or above `from` that the container does
    /// not hold; `None` when it holds every value from `from` to 0xFFFF.
    fn next_absent_low(&self, from: u16) -> Option<u16> {
        let mut want = u32::from(from);
        match self {
            Self::Array(values) => {
                // Sorted and distinct: past `from`'s position, a value
                // equal to the candidate pushes it up by one.
                let at = values.partition_point(|&value| value < from);
                for &value in &values[at..] {
                    if u32::from(value) != want {
                        break;
                    }
                    want += 1;
                }
            }
            Self::Bitmap(words, _) => {
                let mut word = from as usize / 64;
                let mut free = !words[word] & (u64::MAX << (from as usize % 64));
                while free == 0 {
                    word += 1;
                    if word == words.len() {
                        return None;
                    }
                    free = !words[word];
                }
                want = (word * 64) as u32 + free.trailing_zeros();
            }
            Self::Run(runs) => {
                let mut at = runs.partition_point(|&(start, _)| u32::from(start) <= want);
                // A run covering the candidate moves it past its end; the
                // list is non-adjacent, but a following run that starts
                // exactly there is stepped over all the same.
                if at > 0 {
                    let (start, length) = runs[at - 1];
                    let end = u32::from(start) + u32::from(length);
                    if want <= end {
                        want = end + 1;
                        while let Some(&(start, length)) = runs.get(at)
                            && u32::from(start) == want
                        {
                            want = u32::from(start) + u32::from(length) + 1;
                            at += 1;
                        }
                    }
                }
            }
        }
        u16::try_from(want).ok()
    }

    fn contains_low(&self, low: u16) -> bool {
        match self {
            Self::Array(values) => values.binary_search(&low).is_ok(),
            Self::Bitmap(words, _) => words[low as usize / 64] & (1u64 << (low as usize % 64)) != 0,
            Self::Run(runs) => {
                let at = runs.partition_point(|&(start, _)| start <= low);
                if at == 0 {
                    return false;
                }
                let (start, length) = runs[at - 1];
                (low as u32) <= start as u32 + length as u32
            }
        }
    }

    fn insert_low(&mut self, low: u16) -> bool {
        match self {
            Self::Array(values) => match values.binary_search(&low) {
                Ok(_) => false,
                Err(at) => {
                    values.insert(at, low);
                    true
                }
            },
            Self::Bitmap(words, card) => {
                let word = low as usize / 64;
                let mask = 1u64 << (low as usize % 64);
                if words[word] & mask != 0 {
                    false
                } else {
                    words[word] |= mask;
                    *card += 1;
                    true
                }
            }
            Self::Run(runs) => {
                let inserted = run_insert(runs, low);
                self.outgrow_runs();
                inserted
            }
        }
    }

    fn remove_low(&mut self, low: u16) -> bool {
        match self {
            Self::Array(values) => match values.binary_search(&low) {
                Ok(at) => {
                    values.remove(at);
                    true
                }
                Err(_) => false,
            },
            Self::Bitmap(words, card) => {
                let word = low as usize / 64;
                let mask = 1u64 << (low as usize % 64);
                if words[word] & mask == 0 {
                    false
                } else {
                    words[word] &= !mask;
                    *card -= 1;
                    true
                }
            }
            Self::Run(runs) => {
                let removed = run_remove(runs, low);
                self.outgrow_runs();
                removed
            }
        }
    }

    /// Conversion site (4): a run container left with more pairs than a
    /// bitmap container has bytes becomes one, so a run list fragmented
    /// one value at a time never takes more memory than the bitmap it
    /// replaces (the frame allocator's pools are edited exactly so).
    fn outgrow_runs(&mut self) {
        let card = match self {
            Self::Run(runs) if runs.len() * core::mem::size_of::<(u16, u16)>() > BITMAP_BYTES => {
                runs.iter().map(|&(_, length)| length as u32 + 1).sum()
            }
            _ => return,
        };
        *self = Self::Bitmap(self.to_words(), card);
    }

    /// Conversion site (1): an array past [`ARRAY_MAX`] becomes a bitmap.
    fn maybe_upgrade_array(&mut self) {
        let card = match self {
            Self::Array(values) => values.len(),
            _ => return,
        };
        if card <= ARRAY_MAX {
            return;
        }
        let mut words = zero_words();
        if let Self::Array(values) = self {
            for &value in values.iter() {
                words[value as usize / 64] |= 1u64 << (value as usize % 64);
            }
        }
        *self = Self::Bitmap(words, card as u32);
    }

    /// Conversion site (2): a bitmap at [`ARRAY_MAX`] becomes an array.
    fn maybe_downgrade_bitmap(&mut self) {
        let card = match self {
            Self::Bitmap(_, card) => *card,
            _ => return,
        };
        if card as usize != ARRAY_MAX {
            return;
        }
        let values = if let Self::Bitmap(words, _) = self {
            array_of_words(words)
        } else {
            Vec::new()
        };
        *self = Self::Array(values);
    }

    /// Conversion site (3): rewrite this container in its smallest form.
    fn compact(&mut self) {
        let previous = core::mem::replace(self, Self::Array(Vec::new()));
        *self = previous.smallest_form();
    }

    /// The smallest of the three forms, by payload bytes.  Ties prefer the
    /// array, then the run, then the bitmap.
    fn smallest_form(self) -> Self {
        let card = self.cardinality() as usize;
        if card == 0 {
            return self;
        }
        let runs = self.runs();
        let run_bytes = runs.len() * 4;
        let array_bytes = card * 2;
        if card <= ARRAY_MAX && array_bytes <= run_bytes && array_bytes <= BITMAP_BYTES {
            Self::Array(self.into_array())
        } else if run_bytes <= BITMAP_BYTES {
            Self::Run(runs)
        } else {
            match self {
                Self::Bitmap(words, card) => Self::Bitmap(words, card),
                other => Self::Bitmap(other.to_words(), card as u32),
            }
        }
    }

    /// The run-compressed form, ascending.
    fn runs(&self) -> Vec<(u16, u16)> {
        match self {
            Self::Run(runs) => runs.clone(),
            Self::Array(values) => runs_of_values(values.iter().copied()),
            Self::Bitmap(words, _) => runs_of_values(BitmapValues::new(words)),
        }
    }

    fn into_array(self) -> Vec<u16> {
        match self {
            Self::Array(values) => values,
            Self::Bitmap(words, _) => array_of_words(&words),
            Self::Run(runs) => {
                let capacity = runs.iter().map(|&(_, length)| length as usize + 1).sum();
                let mut values = Vec::with_capacity(capacity);
                for (start, length) in runs {
                    for value in start as u32..=start as u32 + length as u32 {
                        values.push(value as u16);
                    }
                }
                values
            }
        }
    }

    /// This container as a bitmap container's words (the mixed-pairing path).
    fn to_words(&self) -> Box<[u64; 1024]> {
        match self {
            Self::Bitmap(words, _) => words.clone(),
            Self::Array(values) => {
                let mut words = zero_words();
                for &value in values.iter() {
                    words[value as usize / 64] |= 1u64 << (value as usize % 64);
                }
                words
            }
            Self::Run(runs) => {
                let mut words = zero_words();
                for &(start, length) in runs.iter() {
                    for value in start as u32..=start as u32 + length as u32 {
                        words[value as usize / 64] |= 1u64 << (value as usize % 64);
                    }
                }
                words
            }
        }
    }

    /// A result container from words: array at or below [`ARRAY_MAX`], else
    /// bitmap; an empty result yields `None` so no empty container survives.
    fn from_words(card: u32, words: Box<[u64; 1024]>) -> Option<Self> {
        if card == 0 {
            return None;
        }
        if card as usize <= ARRAY_MAX {
            Some(Self::Array(array_of_words(&words)))
        } else {
            Some(Self::Bitmap(words, card))
        }
    }
}

/// A boxed all-zero bitmap container, built without an 8 KiB stack copy.
fn zero_words() -> Box<[u64; 1024]> {
    let words: Box<[u64]> = vec![0u64; 1024].into_boxed_slice();
    match words.try_into() {
        Ok(words) => words,
        Err(_) => unreachable!("a 1024-word slice converts to a boxed 1024-word array"),
    }
}

fn array_of_words(words: &[u64; 1024]) -> Vec<u16> {
    let mut values = Vec::new();
    for (index, &word) in words.iter().enumerate() {
        let mut remaining = word;
        while remaining != 0 {
            let bit = remaining.trailing_zeros() as usize;
            values.push((index * 64 + bit) as u16);
            remaining &= remaining - 1;
        }
    }
    values
}

/// Ascending iteration over a bitmap container's set bits.
struct BitmapValues<'a> {
    words: &'a [u64; 1024],
    index: usize,
    word: u64,
}

impl<'a> BitmapValues<'a> {
    fn new(words: &'a [u64; 1024]) -> Self {
        Self {
            words,
            index: 0,
            word: 0,
        }
    }
}

impl Iterator for BitmapValues<'_> {
    type Item = u16;

    fn next(&mut self) -> Option<u16> {
        loop {
            if self.word != 0 {
                let bit = self.word.trailing_zeros() as usize;
                self.word &= self.word - 1;
                return Some(((self.index - 1) * 64 + bit) as u16);
            }
            if self.index >= BITMAP_BITS / 64 {
                return None;
            }
            self.word = self.words[self.index];
            self.index += 1;
        }
    }
}

/// The ascending run-compressed form of an ascending value stream.
fn runs_of_values<I: Iterator<Item = u16>>(values: I) -> Vec<(u16, u16)> {
    let mut runs: Vec<(u16, u16)> = Vec::new();
    let mut current: Option<(u16, u16)> = None;
    for value in values {
        match current {
            None => current = Some((value, value)),
            Some((start, last)) => {
                if last as u32 + 1 == value as u32 {
                    current = Some((start, value));
                } else {
                    runs.push((start, last - start));
                    current = Some((value, value));
                }
            }
        }
    }
    if let Some((start, last)) = current {
        runs.push((start, last - start));
    }
    runs
}

/// Inserts `low` into an ascending, non-adjacent run list, extending or
/// merging runs as needed.
fn run_insert(runs: &mut Vec<(u16, u16)>, low: u16) -> bool {
    let value = low as u32;
    let at = runs.partition_point(|&(start, _)| (start as u32) <= value);
    if at > 0 {
        let (start, length) = runs[at - 1];
        let end = start as u32 + length as u32;
        if value <= end {
            return false;
        }
        if value == end + 1 {
            let next_starts_after_value = runs.get(at).is_some_and(|&(next, _)| next as u32 == value + 1);
            if next_starts_after_value {
                let (next_start, next_length) = runs[at];
                let merged_end = next_start as u32 + next_length as u32;
                runs[at - 1] = (start, (merged_end - start as u32) as u16);
                runs.remove(at);
            } else {
                runs[at - 1] = (start, (value - start as u32) as u16);
            }
            return true;
        }
    }
    if let Some(&(start, length)) = runs.get(at)
        && start as u32 == value + 1
    {
        runs[at] = (low, (start as u32 + length as u32 - value) as u16);
        return true;
    }
    runs.insert(at, (low, 0));
    true
}

/// Removes `low` from an ascending, non-adjacent run list, shrinking or
/// splitting a run as needed.
fn run_remove(runs: &mut Vec<(u16, u16)>, low: u16) -> bool {
    let value = low as u32;
    let at = runs.partition_point(|&(start, _)| (start as u32) <= value);
    if at == 0 {
        return false;
    }
    let (start, length) = runs[at - 1];
    let start = start as u32;
    let end = start + length as u32;
    if value > end {
        return false;
    }
    if length == 0 {
        runs.remove(at - 1);
    } else if value == start {
        runs[at - 1] = ((start + 1) as u16, length - 1);
    } else if value == end {
        runs[at - 1] = (start as u16, length - 1);
    } else {
        runs[at - 1] = (start as u16, (value - start - 1) as u16);
        runs.insert(at, ((value + 1) as u16, (end - value - 1) as u16));
    }
    true
}

/// The container kind a chunk currently holds (test inspection only).
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContainerKind {
    Array,
    Bitmap,
    Run,
}

#[cfg(test)]
impl RoaringBitmap {
    /// The kind of each chunk's container, in chunk order.
    pub(crate) fn container_kinds(&self) -> Vec<ContainerKind> {
        self.chunks
            .iter()
            .map(|chunk| match chunk.container {
                Container::Array(_) => ContainerKind::Array,
                Container::Bitmap(_, _) => ContainerKind::Bitmap,
                Container::Run(_) => ContainerKind::Run,
            })
            .collect()
    }

    /// The number of runs in each chunk's container, in chunk order.
    pub(crate) fn run_counts(&self) -> Vec<usize> {
        self.chunks
            .iter()
            .map(|chunk| match &chunk.container {
                Container::Array(_) | Container::Bitmap(_, _) => chunk.container.runs().len(),
                Container::Run(runs) => runs.len(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Eight literal seeds: every randomized case reproduces from its seed.
    const SEEDS: [u64; 8] = [
        0x0000_0000_0000_0001,
        0x5DEE_CE66_D1CE_4B1D,
        0x1234_5678_9ABC_DEF0,
        0xDEAD_BEEF_CAFE_F00D,
        0x0F1E_2D3C_4B5A_6978,
        0xA5A5_5A5A_1234_4321,
        0xFFFF_FFFF_0000_0000,
        0x9E37_79B9_7F4A_7C15,
    ];

    /// SplitMix64: a seeded generator with no dependency (RESEARCH
    /// "Don't Hand-Roll": no `rand`, no `proptest`).
    struct SplitMix64 {
        state: u64,
    }

    impl SplitMix64 {
        fn new(seed: u64) -> Self {
            Self { state: seed }
        }

        fn next_u64(&mut self) -> u64 {
            self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
    }

    /// The five value distributions used by the differential tests.
    fn value_for(rng: &mut SplitMix64, which: usize) -> u32 {
        match which {
            0 => rng.next_u64() as u32,
            1 => (7u32 << 16) | (rng.next_u64() as u32 & CHUNK_LOW_MASK),
            2 => rng.next_u64() as u32,
            3 => {
                const BOUNDARY: [u32; 10] =
                    [0, 1, 2, 65_534, 65_535, 65_536, 65_537, 131_071, u32::MAX - 1, u32::MAX];
                BOUNDARY[(rng.next_u64() % BOUNDARY.len() as u64) as usize]
            }
            _ => {
                if rng.next_u64() & 1 == 0 {
                    rng.next_u64() as u32
                } else {
                    (3u32 << 16) | (rng.next_u64() as u32 & CHUNK_LOW_MASK)
                }
            }
        }
    }

    /// The top of the bitmap is the model's top after every edit, in
    /// every container form the five distributions reach.
    #[test]
    fn last_is_the_model_s_largest() {
        for seed in SEEDS {
            for which in 0..5usize {
                let mut rng = SplitMix64::new(seed ^ (0x9E37_79B9_7F4A_7C15u64.wrapping_mul(which as u64 + 1)));
                let mut bitmap = RoaringBitmap::new();
                let mut model: BTreeSet<u32> = BTreeSet::new();
                for step in 0..400 + which * 25 {
                    let value = value_for(&mut rng, which);
                    if !rng.next_u64().is_multiple_of(5) {
                        bitmap.insert(value);
                        model.insert(value);
                    } else {
                        bitmap.remove(value);
                        model.remove(&value);
                    }
                    assert_eq!(
                        bitmap.last(),
                        model.iter().next_back().copied(),
                        "last disagrees with the BTreeSet model (seed {seed:#018x}, distribution {which}, step {step})"
                    );
                }
            }
        }
    }

    /// The ends of the range in each container form: an array holding
    /// the last value there is, a run container that is one whole chunk,
    /// and a bitmap container with its top bit set.
    #[test]
    fn last_finds_the_top_in_each_container_form() {
        let mut bitmap = RoaringBitmap::new();
        assert_eq!(bitmap.last(), None);
        assert_eq!(bitmap.pop_last(), None);

        bitmap.insert(u32::MAX);
        assert_eq!(bitmap.last(), Some(u32::MAX));

        bitmap.insert_run(0x1_0000..0x2_0000);
        assert_eq!(bitmap.last(), Some(u32::MAX));
        bitmap.remove(u32::MAX);
        assert_eq!(bitmap.last(), Some(0x1_FFFF));

        // 7 << 16 ..= 7 << 16 | 4998 past ARRAY_MAX: a bitmap container,
        // topped by its last bit.
        for value in 0..5000u32 {
            bitmap.insert((7 << 16) | value);
        }
        bitmap.insert((7 << 16) | 0xFFFF);
        assert_eq!(bitmap.last(), Some((7 << 16) | 0xFFFF));
        bitmap.remove((7 << 16) | 0xFFFF);
        assert_eq!(bitmap.last(), Some((7 << 16) | 4999));

        // Popping walks down from the top and empties the bitmap.
        assert_eq!(bitmap.pop_last(), Some((7 << 16) | 4999));
        assert_eq!(bitmap.last(), Some((7 << 16) | 4998));
        bitmap.remove(0x1_FFFF);
        assert_eq!(bitmap.last(), Some((7 << 16) | 4998), "a chunk emptied of its top value keeps its next");
        let mut small = RoaringBitmap::new();
        small.insert(5);
        small.insert(9);
        assert_eq!(small.pop_last(), Some(9));
        assert_eq!(small.pop_last(), Some(5));
        assert_eq!(small.pop_last(), None);
        assert!(small.is_empty());
    }

    /// The model's lowest value at or above `from` that it does not hold.
    fn model_next_absent(model: &BTreeSet<u32>, from: u32) -> Option<u32> {
        let mut want = from;
        for &value in model.range(from..) {
            if value != want {
                return Some(want);
            }
            want = want.checked_add(1)?;
        }
        Some(want)
    }

    /// `first` and `next_absent` agree with the model after every edit,
    /// in every container form the five distributions reach; the
    /// absent-query starts at a held value, beside one and at random.
    #[test]
    fn first_and_next_absent_match_the_model() {
        for seed in SEEDS {
            for which in 0..5usize {
                let mut rng = SplitMix64::new(seed ^ (0x51ED_270B_2F0C_1D4Bu64.wrapping_mul(which as u64 + 1)));
                let mut bitmap = RoaringBitmap::new();
                let mut model: BTreeSet<u32> = BTreeSet::new();
                for step in 0..300 + which * 25 {
                    let value = value_for(&mut rng, which);
                    if !rng.next_u64().is_multiple_of(5) {
                        bitmap.insert(value);
                        model.insert(value);
                    } else {
                        bitmap.remove(value);
                        model.remove(&value);
                    }
                    if step % 7 == 0 {
                        bitmap.run_optimize();
                    }
                    assert_eq!(bitmap.first(), model.iter().next().copied(), "first (seed {seed:#018x}, {which}, {step})");
                    for from in [value, value.wrapping_add(1), value.wrapping_sub(1), value_for(&mut rng, which), 0] {
                        assert_eq!(
                            bitmap.next_absent(from),
                            model_next_absent(&model, from),
                            "next_absent({from:#x}) (seed {seed:#018x}, distribution {which}, step {step})"
                        );
                    }
                }
            }
        }
    }

    /// The lowest-free walk in each container form, across chunk
    /// boundaries and at the top of the range.
    #[test]
    fn next_absent_in_each_container_form() {
        let mut bitmap = RoaringBitmap::new();
        assert_eq!(bitmap.first(), None);
        assert_eq!(bitmap.next_absent(0), Some(0));
        assert_eq!(bitmap.next_absent(u32::MAX), Some(u32::MAX));

        // Array: 0..=9 held, 11 held.
        for value in (0..10).chain([11]) {
            bitmap.insert(value);
        }
        assert_eq!(bitmap.container_kinds(), [ContainerKind::Array]);
        assert_eq!(bitmap.first(), Some(0));
        assert_eq!(bitmap.next_absent(0), Some(10));
        assert_eq!(bitmap.next_absent(11), Some(12));
        assert_eq!(bitmap.next_absent(12), Some(12));

        // Run: a whole chunk is held, so the walk passes into the next.
        bitmap.insert_run(0x1_0000..0x2_0000);
        bitmap.insert(0x2_0000);
        assert_eq!(bitmap.container_kinds()[1], ContainerKind::Run);
        assert_eq!(bitmap.next_absent(0x1_0000), Some(0x2_0001));
        assert_eq!(bitmap.next_absent(0x1_FFFF), Some(0x2_0001));

        // Bitmap: past ARRAY_MAX values, with one hole high in a word.
        let mut dense = RoaringBitmap::new();
        for value in 0..5000u32 {
            if value != 4321 {
                dense.insert((3 << 16) | value);
            }
        }
        assert_eq!(dense.container_kinds(), [ContainerKind::Bitmap]);
        assert_eq!(dense.first(), Some(3 << 16));
        assert_eq!(dense.next_absent(3 << 16), Some((3 << 16) | 4321));
        assert_eq!(dense.next_absent((3 << 16) | 4322), Some((3 << 16) | 5000));
        assert_eq!(dense.next_absent(0), Some(0), "a chunk it does not hold answers at once");

        // The top of the range: full to u32::MAX answers None.
        let mut top = RoaringBitmap::new();
        top.insert_run(0xFFFF_0000..u32::MAX);
        top.insert(u32::MAX);
        assert_eq!(top.next_absent(0xFFFF_0000), None);
        assert_eq!(top.next_absent(0xFFFE_FFFF), Some(0xFFFE_FFFF));
        top.remove(0xFFFF_1234);
        assert_eq!(top.next_absent(0xFFFF_0000), Some(0xFFFF_1234));
    }

    /// The first run of a given length with nothing of two other sets in
    /// it, against a model: over the seeds and value distributions, in
    /// every container form the walk meets, across chunk boundaries, and
    /// at the ends of the range.
    #[test]
    fn the_first_run_clear_of_two_sets_matches_the_model() {
        fn model(hay: &BTreeSet<u32>, a: &BTreeSet<u32>, b: &BTreeSet<u32>, len: usize) -> Option<u32> {
            if len == 0 {
                return None;
            }
            let (mut start, mut run) = (0u32, 0usize);
            for &v in hay {
                if a.contains(&v) || b.contains(&v) {
                    run = 0;
                    continue;
                }
                if run > 0 && v == start + run as u32 {
                    run += 1;
                } else {
                    (start, run) = (v, 1);
                }
                if run == len {
                    return Some(start);
                }
            }
            None
        }
        for seed in SEEDS {
            for which in 0..5usize {
                let mut rng = SplitMix64::new(seed ^ (0x9E37_79B9_7F4A_7C15u64.wrapping_mul(which as u64 + 77)));
                let mut hay = RoaringBitmap::new();
                let mut a = RoaringBitmap::new();
                let mut b = RoaringBitmap::new();
                let (mut m_hay, mut m_a, mut m_b) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
                // Values near a few chunk boundaries, in every form: a whole
                // chunk through insert_run, singles, then removals that
                // fragment the runs into bitmaps and arrays.
                let bases = [0u32, 0xFFFF - 300, 0x1_0000, 7 << 16, 0x13_ABC0, (0x1FF << 16) + 0xF000];
                for _ in 0..1400 {
                    let value = bases[(rng.next_u64() as usize) % bases.len()] + (rng.next_u64() % 1500) as u32;
                    match rng.next_u64() % 7 {
                        0..=3 => {
                            hay.insert(value);
                            m_hay.insert(value);
                        }
                        4 if m_hay.contains(&value) => {
                            a.insert(value);
                            m_a.insert(value);
                        }
                        5 if m_hay.contains(&value) => {
                            b.insert(value);
                            m_b.insert(value);
                        }
                        _ => {
                            hay.remove(value);
                            m_hay.remove(&value);
                        }
                    }
                }
                hay.insert_run(0x3_0000..0x3_8000);
                (0x3_0000u32..0x3_8000).for_each(|v| {
                    m_hay.insert(v);
                });
                for len in [1usize, 2, 5, 40, 700, 0x800, 0x2000, 0x10000] {
                    assert_eq!(
                        hay.find_run_excluding(len, &a, &b),
                        model(&m_hay, &m_a, &m_b, len),
                        "(seed {seed:#018x}, distribution {which}, len {len})"
                    );
                }
                assert_eq!(hay.find_run_excluding(0, &a, &b), None);
            }
        }
    }

    #[test]
    fn membership_matches_models() {
        for seed in SEEDS {
            for which in 0..5usize {
                let mut rng = SplitMix64::new(seed ^ (0x9E37_79B9_7F4A_7C15u64.wrapping_mul(which as u64 + 1)));
                let mut bitmap = RoaringBitmap::new();
                let mut model: BTreeSet<u32> = BTreeSet::new();
                let mut oracle = ::roaring::RoaringBitmap::new();
                let steps = 400 + which * 25;
                for step in 0..steps {
                    let value = value_for(&mut rng, which);
                    if !rng.next_u64().is_multiple_of(5) {
                        assert_eq!(
                            bitmap.insert(value),
                            model.insert(value),
                            "insert disagrees with the BTreeSet model (seed {seed:#018x}, distribution {which}, step {step})"
                        );
                        oracle.insert(value);
                    } else {
                        assert_eq!(
                            bitmap.remove(value),
                            model.remove(&value),
                            "remove disagrees with the BTreeSet model (seed {seed:#018x}, distribution {which}, step {step})"
                        );
                        oracle.remove(value);
                    }
                    assert_eq!(
                        bitmap.contains(value),
                        model.contains(&value),
                        "contains disagrees with the BTreeSet model (seed {seed:#018x}, distribution {which}, step {step})"
                    );
                    assert_eq!(
                        bitmap.len(),
                        model.len() as u64,
                        "len disagrees with the BTreeSet model (seed {seed:#018x}, distribution {which}, step {step})"
                    );
                    assert_eq!(
                        bitmap.len(),
                        oracle.len(),
                        "len disagrees with the roaring oracle (seed {seed:#018x}, distribution {which}, step {step})"
                    );
                    if step % 16 == 0 {
                        let ours: Vec<u32> = bitmap.iter().collect();
                        let expected: Vec<u32> = model.iter().copied().collect();
                        let oracle_values: Vec<u32> = oracle.iter().collect();
                        assert_eq!(
                            ours, expected,
                            "ascending iteration disagrees with the BTreeSet model (seed {seed:#018x}, distribution {which}, step {step})"
                        );
                        assert_eq!(
                            ours, oracle_values,
                            "ascending iteration disagrees with the roaring oracle (seed {seed:#018x}, distribution {which}, step {step})"
                        );
                    }
                }
                assert_eq!(bitmap.is_empty(), model.is_empty(), "is_empty (seed {seed:#018x}, distribution {which})");
            }
        }
    }

    /// `insert_run` holds exactly the values of its range, whatever it
    /// crosses: chunk boundaries, a range inside one chunk, a chunk that
    /// already holds values, and ranges that overlap.
    #[test]
    fn insert_run_matches_the_model() {
        for seed in SEEDS {
            let mut rng = SplitMix64::new(seed ^ 0x5EED_C0DE_1234_5678);
            let mut bitmap = RoaringBitmap::new();
            let mut model: BTreeSet<u32> = BTreeSet::new();
            let mut oracle = ::roaring::RoaringBitmap::new();
            for _ in 0..24 {
                let start = match rng.next_u64() % 3 {
                    0 => (rng.next_u64() as u32) & !CHUNK_LOW_MASK,
                    1 => ((rng.next_u64() as u32) & !CHUNK_LOW_MASK) + (rng.next_u64() % 70_000) as u32,
                    _ => rng.next_u64() as u32,
                };
                let end = start.saturating_add(1 + (rng.next_u64() % 150_000) as u32);
                bitmap.insert_run(start..end);
                oracle.insert_range(start..end);
                model.extend(start..end);
            }
            let ours: Vec<u32> = bitmap.iter().collect();
            let expected: Vec<u32> = model.iter().copied().collect();
            assert_eq!(ours, expected, "insert_run's values disagree with the model (seed {seed:#018x})");
            assert_eq!(bitmap.len(), oracle.len(), "len disagrees with the roaring oracle (seed {seed:#018x})");
        }
        // Ranges that end on a chunk boundary cover their last chunk
        // whole; an empty range inserts nothing.
        let mut bitmap = RoaringBitmap::new();
        bitmap.insert_run(1 << 16..3 << 16);
        assert_eq!(bitmap.iter().collect::<Vec<u32>>(), (1u32 << 16..3u32 << 16).collect::<Vec<u32>>());
        bitmap.insert_run(5..5);
        #[allow(clippy::reversed_empty_ranges)]
        bitmap.insert_run(9..3);
        assert_eq!(bitmap.iter().collect::<Vec<u32>>(), (1u32 << 16..3u32 << 16).collect::<Vec<u32>>());
    }

    /// A whole chunk takes one run pair, and removing values one at a time
    /// from a run container turns it into a bitmap container once its pairs
    /// would cost more than the bitmap: fragmentation never costs more than
    /// the bitmap it replaces.
    #[test]
    fn a_whole_chunk_is_one_run_and_fragmentation_is_bounded() {
        let mut bitmap = RoaringBitmap::new();
        bitmap.insert_run(0..1 << 16);
        bitmap.insert_run(1 << 16..2 << 16);
        assert_eq!(bitmap.container_kinds(), vec![ContainerKind::Run, ContainerKind::Run]);
        assert_eq!(bitmap.run_counts(), vec![1, 1], "a whole chunk is one run");
        assert_eq!(bitmap.len(), 1 << 17);

        // Every odd value of the first chunk goes: each removal splits a
        // run, so the first chunk's pairs grow to the bitmap's byte count.
        let mut value = 1u32;
        while value < (1 << 16) {
            assert!(bitmap.remove(value), "{value} was in the first chunk");
            value += 2;
        }
        assert_eq!(bitmap.container_kinds(), vec![ContainerKind::Bitmap, ContainerKind::Run]);
        for value in (0..1u32 << 16).step_by(2) {
            assert!(bitmap.contains(value), "the even values stay (seed-free)");
        }
        for value in (1..1u32 << 16).step_by(2) {
            assert!(!bitmap.contains(value), "the odd values are gone");
        }
        assert_eq!(bitmap.len(), (1 << 15) + (1 << 16));

        // The same bound through inserts: a run container of 2048 pairs (the
        // bitmap's byte count) takes one more pair and becomes a bitmap.
        let base = 3u32 << 16;
        let mut bitmap = RoaringBitmap::new();
        for i in 0..2048u32 {
            let start = base + i * 4;
            bitmap.insert_run(start..start + 3);
        }
        bitmap.run_optimize();
        assert_eq!(bitmap.container_kinds(), vec![ContainerKind::Run], "2048 pairs of three values are a run container at the bitmap's byte count");
        assert_eq!(bitmap.run_counts(), vec![2048]);
        assert!(bitmap.insert(base + 8192), "one more value on its own");
        assert_eq!(bitmap.container_kinds(), vec![ContainerKind::Bitmap], "past the bitmap's bytes the run container is one");
        assert_eq!(bitmap.len(), 2048 * 3 + 1);
        assert!(bitmap.contains(base + 8192));
        assert!(bitmap.contains(base + 2047 * 4 + 2));
        assert!(!bitmap.contains(base + 3), "the gaps between the triples stay empty");
    }

    /// A base set from one of the five distributions, reused across pairings
    /// so each seed's sets are built once.
    fn distribution(seed: u64, which: usize) -> RoaringBitmap {
        let mut rng = SplitMix64::new(seed ^ (which as u64).wrapping_mul(0xA24B_AED4_963E_E407));
        let mut bitmap = RoaringBitmap::new();
        match which {
            0 => {
                for _ in 0..1500 {
                    bitmap.insert(rng.next_u64() as u32);
                }
            }
            1 => {
                let base = 7u32 << 16;
                for _ in 0..5000 {
                    bitmap.insert(base | (rng.next_u64() as u32 & CHUNK_LOW_MASK));
                }
                bitmap.insert_range(base + 1000..=base + 2000);
            }
            2 => {
                for _ in 0..40 {
                    let start = rng.next_u64() as u32;
                    let length = (rng.next_u64() % 300) as u32;
                    bitmap.insert_range(start..=start.saturating_add(length));
                }
            }
            3 => {
                for value in [
                    0u32,
                    1,
                    2,
                    65_534,
                    65_535,
                    65_536,
                    65_537,
                    131_071,
                    131_072,
                    u32::MAX - 1,
                    u32::MAX,
                ] {
                    bitmap.insert(value);
                }
            }
            _ => {
                for _ in 0..400 {
                    bitmap.insert(rng.next_u64() as u32);
                }
                bitmap.insert_range((5u32 << 16)..=((5u32 << 16) + 9000));
                let base = 9u32 << 16;
                for _ in 0..3000 {
                    bitmap.insert(base | (rng.next_u64() as u32 & CHUNK_LOW_MASK));
                }
                bitmap.insert(0);
                bitmap.insert(u32::MAX);
            }
        }
        bitmap
    }

    fn prepared(base: &RoaringBitmap, optimize: bool) -> RoaringBitmap {
        let mut copy = base.clone();
        if optimize {
            copy.run_optimize();
        }
        copy
    }

    fn collected(bitmap: &RoaringBitmap) -> Vec<u32> {
        bitmap.iter().collect()
    }

    fn check_operation(
        label: &str,
        name: &str,
        ours: &RoaringBitmap,
        model: &BTreeSet<u32>,
        oracle: &::roaring::RoaringBitmap,
    ) {
        let our_values = collected(ours);
        let model_values: Vec<u32> = model.iter().copied().collect();
        let oracle_values: Vec<u32> = oracle.iter().collect();
        assert_same_contents(&our_values, &model_values, label, name, "the BTreeSet model");
        assert_eq!(
            ours.len(),
            model_values.len() as u64,
            "{name} len vs the BTreeSet model ({label})"
        );
        assert_same_contents(&our_values, &oracle_values, label, name, "the roaring oracle");
        assert_eq!(ours.len(), oracle.len(), "{name} len vs the roaring oracle ({label})");
    }

    /// Reports the first divergence instead of printing whole sets, so a
    /// failing differential run stays readable and the seed identifies it.
    fn assert_same_contents(ours: &[u32], reference: &[u32], label: &str, name: &str, against: &str) {
        if ours == reference {
            return;
        }
        let at = ours
            .iter()
            .zip(reference.iter())
            .position(|(left, right)| left != right)
            .unwrap_or(ours.len().min(reference.len()));
        panic!(
            "{name} contents differ from {against} at index {at}: ours {:?} vs {:?} (lengths {} and {}) ({label})",
            ours.get(at),
            reference.get(at),
            ours.len(),
            reference.len()
        );
    }

    #[test]
    fn set_algebra_matches_models() {
        for seed in SEEDS {
            let bases: Vec<RoaringBitmap> = (0..5).map(|which| distribution(seed, which)).collect();
            let variants: Vec<RoaringBitmap> = (0..5)
                .flat_map(|which| [prepared(&bases[which], false), prepared(&bases[which], true)])
                .collect();
            let models: Vec<BTreeSet<u32>> = variants.iter().map(|bitmap| bitmap.iter().collect()).collect();
            let oracles: Vec<::roaring::RoaringBitmap> =
                variants.iter().map(|bitmap| bitmap.iter().collect()).collect();
            for left in 0..5usize {
                for right in 0..5usize {
                    for variant in 0..4usize {
                        let left_index = left * 2 + (variant & 1);
                        let right_index = right * 2 + ((variant >> 1) & 1);
                        let a = &variants[left_index];
                        let b = &variants[right_index];
                        let model_a = &models[left_index];
                        let model_b = &models[right_index];
                        let oracle_a = &oracles[left_index];
                        let oracle_b = &oracles[right_index];
                        let label = format!(
                            "seed {seed:#018x}, A=distribution {left}, B=distribution {right}, run_optimize variant {variant}"
                        );

                        let union = a.union(b);
                        let model_union: BTreeSet<u32> = model_a.union(model_b).copied().collect();
                        let oracle_union = oracle_a | oracle_b;
                        check_operation(&label, "union", &union, &model_union, &oracle_union);

                        let intersection = a.intersection(b);
                        let model_intersection: BTreeSet<u32> =
                            model_a.intersection(model_b).copied().collect();
                        let oracle_intersection = oracle_a & oracle_b;
                        check_operation(&label, "intersection", &intersection, &model_intersection, &oracle_intersection);

                        let difference = a.difference(b);
                        let model_difference: BTreeSet<u32> =
                            model_a.difference(model_b).copied().collect();
                        let oracle_difference = oracle_a - oracle_b;
                        check_operation(&label, "difference", &difference, &model_difference, &oracle_difference);

                        let mut andnot = a.clone();
                        andnot.andnot(b);
                        let mut oracle_andnot = oracle_a.clone();
                        oracle_andnot -= oracle_b;
                        check_operation(&label, "andnot", &andnot, &model_difference, &oracle_andnot);
                        assert_eq!(andnot, difference, "andnot and difference agree ({label})");
                    }
                }
            }
        }
    }

    #[test]
    fn set_algebra_with_empty() {
        let empty = RoaringBitmap::new();
        let mut nonempty = RoaringBitmap::new();
        nonempty.insert_range(10..=20);
        nonempty.insert(0);
        nonempty.insert(u32::MAX);

        assert_eq!(nonempty.union(&empty), nonempty, "A union empty = A");
        assert_eq!(empty.union(&nonempty), nonempty, "empty union A = A");
        assert!(nonempty.intersection(&empty).is_empty(), "A intersection empty = empty");
        assert!(empty.intersection(&nonempty).is_empty(), "empty intersection A = empty");
        assert_eq!(nonempty.difference(&empty), nonempty, "A difference empty = A");
        assert!(empty.difference(&nonempty).is_empty(), "empty difference A = empty");

        let mut andnot = nonempty.clone();
        andnot.andnot(&empty);
        assert_eq!(andnot, nonempty, "A andnot empty = A");
        let mut empty_andnot = empty.clone();
        empty_andnot.andnot(&nonempty);
        assert!(empty_andnot.is_empty(), "empty andnot A = empty");

        for result in [empty.union(&empty), empty.intersection(&empty), empty.difference(&empty)] {
            assert!(result.is_empty(), "an empty result has no values");
            assert_eq!(result.len(), 0, "an empty result has len zero");
            assert_eq!(result.iter().count(), 0, "iteration agrees with len on an empty result");
            assert!(
                result.container_kinds().is_empty(),
                "an empty result leaves no empty container behind"
            );
        }
        assert!(
            nonempty.intersection(&empty).container_kinds().is_empty(),
            "an empty intersection leaves no empty container behind"
        );
    }

    #[test]
    fn set_algebra_container_pairings() {
        let mut array = RoaringBitmap::new();
        for value in 0..10u32 {
            array.insert(value * 3);
        }
        let mut bitmap = RoaringBitmap::new();
        bitmap.insert_range(0..=4096);
        assert_eq!(
            bitmap.container_kinds(),
            vec![ContainerKind::Bitmap],
            "a contiguous 4097-value chunk is a bitmap before run_optimize"
        );
        let mut run = RoaringBitmap::new();
        run.insert_range(0..=8191);
        run.run_optimize();
        assert_eq!(run.container_kinds(), vec![ContainerKind::Run], "run_optimize makes a run container");

        fn expected_kind(name: &str) -> ContainerKind {
            match name {
                "array" => ContainerKind::Array,
                "bitmap" => ContainerKind::Bitmap,
                _ => ContainerKind::Run,
            }
        }

        let operands: [(&str, &RoaringBitmap); 3] = [("array", &array), ("bitmap", &bitmap), ("run", &run)];
        let mut pairings = 0usize;
        for (name_a, a) in operands {
            for (name_b, b) in operands {
                pairings += 1;
                assert_eq!(
                    a.container_kinds(),
                    vec![expected_kind(name_a)],
                    "the left operand is a {name_a} container"
                );
                assert_eq!(
                    b.container_kinds(),
                    vec![expected_kind(name_b)],
                    "the right operand is a {name_b} container"
                );
                let model_a: BTreeSet<u32> = a.iter().collect();
                let model_b: BTreeSet<u32> = b.iter().collect();

                let union = a.union(b);
                assert_same_contents(
                    &collected(&union),
                    &model_a.union(&model_b).copied().collect::<Vec<u32>>(),
                    &format!("pairing {name_a}/{name_b}"),
                    "union",
                    "the BTreeSet model",
                );
                let intersection = a.intersection(b);
                assert_same_contents(
                    &collected(&intersection),
                    &model_a.intersection(&model_b).copied().collect::<Vec<u32>>(),
                    &format!("pairing {name_a}/{name_b}"),
                    "intersection",
                    "the BTreeSet model",
                );
                let difference = a.difference(b);
                assert_same_contents(
                    &collected(&difference),
                    &model_a.difference(&model_b).copied().collect::<Vec<u32>>(),
                    &format!("pairing {name_a}/{name_b}"),
                    "difference",
                    "the BTreeSet model",
                );
                let mut andnot = a.clone();
                andnot.andnot(b);
                assert_eq!(andnot, difference, "andnot pairing {name_a}/{name_b}");
            }
        }
        assert_eq!(pairings, 9, "every one of the nine operand pairings is exercised");
    }

    #[test]
    fn chunk_boundary_values_survive() {
        let mut a = RoaringBitmap::new();
        for value in [65_535u32, 65_536, 70_000, 0] {
            a.insert(value);
        }
        let mut b = RoaringBitmap::new();
        for value in [65_535u32, 65_536, 1, 2] {
            b.insert(value);
        }
        assert!(a.contains(65_535) && a.contains(65_536), "A holds both sides of the chunk boundary");
        assert!(b.contains(65_535) && b.contains(65_536), "B holds both sides of the chunk boundary");

        let union = a.union(&b);
        assert!(
            union.contains(65_535) && union.contains(65_536),
            "both boundary values survive union"
        );
        let intersection = a.intersection(&b);
        assert!(
            intersection.contains(65_535) && intersection.contains(65_536),
            "both boundary values survive intersection"
        );

        let mut disjoint = RoaringBitmap::new();
        disjoint.insert(1);
        disjoint.insert(2);
        let difference = a.difference(&disjoint);
        assert!(
            difference.contains(65_535) && difference.contains(65_536),
            "both boundary values survive difference"
        );
        let mut andnot = a.clone();
        andnot.andnot(&disjoint);
        assert!(
            andnot.contains(65_535) && andnot.contains(65_536),
            "both boundary values survive andnot"
        );
        assert_eq!(andnot, difference, "andnot and difference agree across the chunk boundary");

        assert!(
            union.container_kinds().len() >= 2,
            "65_535 and 65_536 land in different chunks"
        );
        let model_a: BTreeSet<u32> = a.iter().collect();
        let model_b: BTreeSet<u32> = b.iter().collect();
        assert_same_contents(
            &collected(&union),
            &model_a.union(&model_b).copied().collect::<Vec<u32>>(),
            "chunk boundary",
            "union",
            "the BTreeSet model",
        );
    }

    #[test]
    fn container_kinds_and_conversions() {
        let mut kinds_seen: Vec<ContainerKind> = Vec::new();

        let mut array = RoaringBitmap::new();
        for value in 0..4096u32 {
            assert!(array.insert(value), "first insert of {value}");
        }
        assert_eq!(
            array.container_kinds(),
            vec![ContainerKind::Array],
            "4096 values are an array container at ARRAY_MAX"
        );
        kinds_seen.push(ContainerKind::Array);

        assert!(array.insert(4096), "the 4097th value inserts");
        assert_eq!(
            array.container_kinds(),
            vec![ContainerKind::Bitmap],
            "an insert past ARRAY_MAX converts the array container to a bitmap container"
        );
        kinds_seen.push(ContainerKind::Bitmap);

        array.run_optimize();
        assert_eq!(
            array.container_kinds(),
            vec![ContainerKind::Run],
            "run_optimize turns a contiguous chunk into one run container"
        );
        assert_eq!(array.len(), 4097, "run_optimize preserves the values");
        assert_eq!(array.run_counts(), vec![1], "the contiguous chunk holds one run");
        kinds_seen.push(ContainerKind::Run);

        let mut touching = RoaringBitmap::new();
        touching.insert_range(1..=5);
        touching.insert_range(6..=9);
        assert_eq!(touching.len(), 9, "touching ranges hold nine values");
        touching.run_optimize();
        assert_eq!(touching.container_kinds(), vec![ContainerKind::Run]);
        assert_eq!(
            touching.run_counts(),
            vec![1],
            "two runs that touch ([1..=5] and [6..=9]) are stored as one run after run_optimize"
        );

        assert!(
            kinds_seen.contains(&ContainerKind::Array)
                && kinds_seen.contains(&ContainerKind::Bitmap)
                && kinds_seen.contains(&ContainerKind::Run),
            "all three container kinds must be observed through the helper"
        );
    }
}
