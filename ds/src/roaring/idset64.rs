//! Adaptive unsigned sets. See `ds/IDSET64.md` for the `R9IDSET\0` contract.

use super::{Chunk, Container, RoaringBitmap, SetOp, runs_of_values, zero_words};
use crate::clientset::ClientSet;
use alloc::vec::Vec;
use core::cmp::Ordering;

mod wire;
pub use wire::{Error, Limits, WIRE_MAGIC};

/// Keep the bitmap inline so decoding a large directory needs no box per bucket.
#[derive(Clone)]
enum Low {
    Small(ClientSet),
    Large(RoaringBitmap),
}

impl Low {
    fn from_bitmap(bitmap: RoaringBitmap) -> Self {
        if bitmap.len() > 4 {
            return Self::Large(bitmap);
        }
        let mut small = ClientSet::new();
        for id in bitmap.iter() {
            small.insert(id);
        }
        Self::Small(small)
    }

    fn with_bitmap<T>(&self, f: impl FnOnce(&RoaringBitmap) -> T) -> T {
        match self {
            Self::Large(bitmap) => f(bitmap),
            Self::Small(small) => {
                let mut bitmap = RoaringBitmap::new();
                for id in small.iter() {
                    bitmap.insert(id);
                }
                f(&bitmap)
            }
        }
    }

    fn len(&self) -> u64 {
        match self {
            Self::Small(s) => s.len(),
            Self::Large(b) => b.len(),
        }
    }

    fn contains(&self, low: u32) -> bool {
        match self {
            Self::Small(s) => s.contains(low),
            Self::Large(b) => b.contains(low),
        }
    }

    fn insert(&mut self, low: u32) -> bool {
        match self {
            Self::Large(bitmap) => bitmap.insert(low),
            Self::Small(small) if small.len() < 4 || small.contains(low) => small.insert(low),
            Self::Small(small) => {
                let mut b = RoaringBitmap::new();
                for id in small.iter() {
                    b.insert(id);
                }
                b.insert(low);
                *self = Self::Large(b);
                true
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct IdSet64 {
    buckets: Vec<(u32, Low)>,
}

impl IdSet64 {
    pub const fn new() -> Self {
        Self { buckets: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.buckets.is_empty()
    }

    /// Includes the cardinality of the full universe, which cannot fit on the wire.
    pub fn len(&self) -> u128 {
        self.buckets.iter().map(|(_, low)| u128::from(low.len())).sum()
    }

    fn locate(&self, high: u32) -> Result<usize, usize> {
        self.buckets.binary_search_by_key(&high, |b| b.0)
    }

    pub fn contains(&self, id: u64) -> bool {
        self.locate((id >> 32) as u32).is_ok_and(|i| self.buckets[i].1.contains(id as u32))
    }

    pub fn insert(&mut self, id: u64) -> bool {
        let high = (id >> 32) as u32;
        match self.locate(high) {
            Ok(i) => self.buckets[i].1.insert(id as u32),
            Err(i) => {
                self.buckets.insert(i, (high, Low::Small(ClientSet::Single(id as u32))));
                true
            }
        }
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let Ok(i) = self.locate((id >> 32) as u32) else { return false };
        let (removed, empty) = match &mut self.buckets[i].1 {
            Low::Small(s) => (s.remove(id as u32), s.is_empty()),
            Low::Large(b) => (b.remove(id as u32), b.is_empty()),
        };
        if empty {
            self.buckets.remove(i);
        }
        removed
    }

    pub fn iter(&self) -> impl Iterator<Item = u64> + '_ {
        self.buckets.iter().flat_map(|(high, low)| {
            let (small, large) = match low {
                Low::Small(s) => (Some(s.iter()), None),
                Low::Large(b) => (None, Some(b.iter())),
            };
            small
                .into_iter()
                .flatten()
                .chain(large.into_iter().flatten())
                .map(move |v| (u64::from(*high) << 32) | u64::from(v))
        })
    }

    pub fn from_sorted_unique(ids: &[u64]) -> Result<Self, Error> {
        let mut out = Self::new();
        for bucket in ids.chunk_by(|a, b| a >> 32 == b >> 32) {
            let high = (bucket[0] >> 32) as u32;
            if out.buckets.last().is_some_and(|b| b.0 >= high)
                || bucket.windows(2).any(|w| w[0] >= w[1])
            {
                return Err(Error::Invalid);
            }
            if bucket.len() <= 4 {
                let mut small = ClientSet::new();
                for &id in bucket {
                    small.insert(id as u32);
                }
                out.buckets.push((high, Low::Small(small)));
                continue;
            }
            let mut bitmap = RoaringBitmap::new();
            for chunk in bucket.chunk_by(|a, b| a >> 16 == b >> 16) {
                let values = chunk.iter().map(|id| *id as u16);
                let runs = 1 + chunk.windows(2).filter(|w| w[1] - w[0] > 1).count();
                let container = match wire::choice(chunk.len(), runs).0 {
                    wire::ARRAY => Container::Array(values.collect()),
                    wire::RUN => Container::Run(runs_of_values(values)),
                    _ => {
                        let mut words = zero_words();
                        for v in values {
                            words[v as usize / 64] |= 1 << (v % 64);
                        }
                        Container::Bitmap(words, chunk.len() as u32)
                    }
                };
                bitmap.chunks.push(Chunk { key: (chunk[0] >> 16) as u16, container });
            }
            out.buckets.push((high, Low::Large(bitmap)));
        }
        Ok(out)
    }

    pub fn union(&self, other: &Self) -> Self {
        self.combine(other, SetOp::Union)
    }

    pub fn intersection(&self, other: &Self) -> Self {
        self.combine(other, SetOp::Intersection)
    }

    pub fn difference(&self, other: &Self) -> Self {
        self.combine(other, SetOp::Difference)
    }

    fn combine(&self, other: &Self, op: SetOp) -> Self {
        let mut out = Self::new();
        let mut left = self.buckets.iter().peekable();
        let mut right = other.buckets.iter().peekable();
        while let (Some(a), Some(b)) = (left.peek(), right.peek()) {
            match a.0.cmp(&b.0) {
                Ordering::Less => {
                    if op != SetOp::Intersection {
                        out.buckets.push((*a).clone());
                    }
                    left.next();
                }
                Ordering::Greater => {
                    if op == SetOp::Union {
                        out.buckets.push((*b).clone());
                    }
                    right.next();
                }
                Ordering::Equal => {
                    let result = a
                        .1
                        .with_bitmap(|x| b.1.with_bitmap(|y| x.combine_with(y, op, combine_pair)));
                    if !result.is_empty() {
                        out.buckets.push((a.0, Low::from_bitmap(result)));
                    }
                    left.next();
                    right.next();
                }
            }
        }
        if op != SetOp::Intersection {
            out.buckets.extend(left.cloned());
        }
        if op == SetOp::Union {
            out.buckets.extend(right.cloned());
        }
        out
    }
}

// Sweep half-open run boundaries so a full low-32 bucket stays compressed.
fn combine_pair(a: &Container, b: &Container, op: SetOp) -> Option<Container> {
    match (a, b) {
        (Container::Run(_), Container::Run(_) | Container::Array(_))
        | (Container::Array(_), Container::Run(_)) => (),
        _ => return super::combine_containers(a, b, op),
    }
    let left = a.runs();
    let right = b.runs();
    let edges =
        |(start, extra): (u16, u16)| [u32::from(start), u32::from(start) + u32::from(extra) + 1];
    let mut left = left.into_iter().flat_map(edges).peekable();
    let mut right = right.into_iter().flat_map(edges).peekable();
    let mut in_left = false;
    let mut in_right = false;
    let mut start = None;
    let mut result = Vec::new();
    while let Some(at) = left.peek().into_iter().chain(right.peek()).min().copied() {
        if left.next_if_eq(&at).is_some() {
            in_left = !in_left;
        }
        if right.next_if_eq(&at).is_some() {
            in_right = !in_right;
        }
        let active = match op {
            SetOp::Union => in_left || in_right,
            SetOp::Intersection => in_left && in_right,
            SetOp::Difference => in_left && !in_right,
        };
        if active {
            start.get_or_insert(at);
        } else if let Some(first) = start.take() {
            result.push((first as u16, (at - first - 1) as u16));
        }
    }
    (!result.is_empty()).then(|| Container::Run(result).smallest_form())
}
