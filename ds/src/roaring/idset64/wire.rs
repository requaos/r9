use super::{Chunk, Container, IdSet64, Low, RoaringBitmap};
use crate::roaring::{ARRAY_MAX, BITMAP_BYTES, ContainerValues};
use alloc::vec::Vec;

pub const WIRE_MAGIC: &[u8; 8] = b"R9IDSET\0";
const HEADER: usize = 32;
pub(super) const ARRAY: u8 = 0;
pub(super) const RUN: u8 = 1;
const BITMAP: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unsupported,
    Truncated,
    Invalid,
    Overflow,
    Limit,
    Allocation,
    OutputTooSmall,
}

/// Inclusive ceilings for one frame. Envelopes must also budget across frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub bytes: usize,
    pub buckets: usize,
    pub containers: usize,
    pub members: u64,
    /// Frame bytes plus 64 per bucket and 128 per container (not allocator RSS).
    pub charge: usize,
}

pub(super) fn choice(n: usize, runs: usize) -> (u8, usize) {
    if n <= ARRAY_MAX && n * 2 <= runs * 4 {
        (ARRAY, n * 2)
    } else if runs * 4 <= BITMAP_BYTES {
        (RUN, runs * 4)
    } else {
        (BITMAP, BITMAP_BYTES)
    }
}

fn shape(container: &Container) -> (u8, usize) {
    let runs = match container {
        Container::Array(a) => a.chunk_by(|a, b| b - a == 1).count(),
        Container::Run(r) => r.len(),
        Container::Bitmap(words, _) => {
            let mut preceding = 0;
            let mut starts = 0;
            for &word in words.iter() {
                starts += (word & !((word << 1) | preceding)).count_ones() as usize;
                preceding = word >> 63;
            }
            starts
        }
    };
    choice(container.cardinality() as usize, runs)
}

fn write_chunk(out: &mut [u8], chunk: &Chunk) -> usize {
    let (kind, len) = shape(&chunk.container);
    out[..2].copy_from_slice(&chunk.key.to_le_bytes());
    out[2] = kind;
    out[3] = 0;
    out[4..6].copy_from_slice(&((chunk.container.cardinality() - 1) as u16).to_le_bytes());
    out[6..8].copy_from_slice(&(len as u16).to_le_bytes());
    let payload = &mut out[8..8 + len];
    match kind {
        ARRAY => {
            for (dest, value) in payload.chunks_exact_mut(2).zip(ContainerValues::new(chunk)) {
                dest.copy_from_slice(&value.to_le_bytes());
            }
        }
        RUN => {
            let runs = chunk.container.runs();
            for (dest, (start, extra)) in payload.chunks_exact_mut(4).zip(runs) {
                dest[..2].copy_from_slice(&start.to_le_bytes());
                dest[2..].copy_from_slice(&extra.to_le_bytes());
            }
        }
        _ => {
            let Container::Bitmap(words, _) = &chunk.container else { unreachable!() };
            for (dest, word) in payload.chunks_exact_mut(8).zip(words.iter()) {
                dest.copy_from_slice(&word.to_le_bytes());
            }
        }
    }
    8 + len
}

impl IdSet64 {
    pub fn encoded_len(&self) -> Result<usize, Error> {
        u64::try_from(self.len()).map_err(|_| Error::Overflow)?;
        let mut size = HEADER;
        for (_, low) in &self.buckets {
            size = size.checked_add(8).ok_or(Error::Overflow)?;
            size = low.with_bitmap(|b| {
                b.chunks.iter().try_fold(size, |size, c| {
                    size.checked_add(8 + shape(&c.container).1).ok_or(Error::Overflow)
                })
            })?;
        }
        Ok(size)
    }

    pub fn encode_into(&self, dest: &mut [u8]) -> Result<usize, Error> {
        let size = self.encoded_len()?;
        let dest = dest.get_mut(..size).ok_or(Error::OutputTooSmall)?;
        dest[..8].copy_from_slice(WIRE_MAGIC);
        dest[8..16].copy_from_slice(&(size as u64).to_le_bytes());
        dest[16..24].copy_from_slice(&(self.buckets.len() as u64).to_le_bytes());
        dest[24..32].copy_from_slice(&(self.len() as u64).to_le_bytes());
        let mut at = HEADER;
        for (high, low) in &self.buckets {
            low.with_bitmap(|bitmap| {
                dest[at..at + 4].copy_from_slice(&high.to_le_bytes());
                dest[at + 4..at + 8].copy_from_slice(&(bitmap.chunks.len() as u32).to_le_bytes());
                at += 8;
                for chunk in &bitmap.chunks {
                    at += write_chunk(&mut dest[at..], chunk);
                }
            });
        }
        debug_assert_eq!(size, at);
        Ok(size)
    }

    pub fn decode_exact(bytes: &[u8], mut limits: Limits) -> Result<Self, Error> {
        Self::decode_charged(bytes, &mut limits)
    }

    /// Charge all frames in one envelope against the same remaining budget.
    /// Failed frames leave the budget untouched.
    pub fn decode_charged(bytes: &[u8], remaining_limits: &mut Limits) -> Result<Self, Error> {
        let limits = *remaining_limits;
        if bytes.len() > limits.bytes {
            return Err(Error::Limit);
        }
        let mut input = bytes;
        if take(&mut input, 8)? != WIRE_MAGIC {
            return Err(Error::Unsupported);
        }
        let frame = u64::from_le_bytes(read(&mut input)?);
        if frame > bytes.len() as u64 {
            return Err(Error::Truncated);
        }
        if frame != bytes.len() as u64 {
            return Err(Error::Invalid);
        }
        let count = u64::from_le_bytes(read(&mut input)?);
        let members = u64::from_le_bytes(read(&mut input)?);
        let mut remaining = members;
        if count > limits.buckets.min(limits.containers) as u64 || remaining > limits.members {
            return Err(Error::Limit);
        }
        if count > 1 << 32 || count > remaining || count > (input.len() / 18) as u64 {
            return Err(Error::Invalid);
        }
        let mut budget = limits.charge.checked_sub(bytes.len()).ok_or(Error::Limit)?;
        debit(&mut budget, count as usize, 64)?;
        if count > (budget / 128) as u64 {
            return Err(Error::Limit);
        }
        let mut containers = limits.containers;
        let mut out = Self::new();
        out.buckets.try_reserve_exact(count as usize).map_err(|_| Error::Allocation)?;
        for _ in 0..count {
            let high = u32::from_le_bytes(read(&mut input)?);
            let n = u32::from_le_bytes(read(&mut input)?) as usize;
            if out.buckets.last().is_some_and(|b| b.0 >= high)
                || !(1..=65536).contains(&n)
                || n > input.len() / 10
                || n as u64 > remaining
            {
                return Err(Error::Invalid);
            }
            containers = containers.checked_sub(n).ok_or(Error::Limit)?;
            debit(&mut budget, n, 128)?;
            let mut bitmap = RoaringBitmap::new();
            bitmap.chunks.try_reserve_exact(n).map_err(|_| Error::Allocation)?;
            for _ in 0..n {
                let key = u16::from_le_bytes(read(&mut input)?);
                if bitmap.chunks.last().is_some_and(|c| c.key >= key) {
                    return Err(Error::Invalid);
                }
                let [kind, reserved] = read(&mut input)?;
                let card = u32::from(u16::from_le_bytes(read(&mut input)?)) + 1;
                let len = usize::from(u16::from_le_bytes(read(&mut input)?));
                if reserved != 0 || len > BITMAP_BYTES {
                    return Err(Error::Invalid);
                }
                remaining = remaining.checked_sub(u64::from(card)).ok_or(Error::Invalid)?;
                let container = decode_payload(take(&mut input, len)?, kind, card)?;
                bitmap.chunks.push(Chunk { key, container });
            }
            out.buckets.push((high, Low::from_bitmap(bitmap)));
        }
        if remaining != 0 || !input.is_empty() {
            return Err(Error::Invalid);
        }
        *remaining_limits = Limits {
            bytes: limits.bytes - bytes.len(),
            buckets: limits.buckets - count as usize,
            containers,
            members: limits.members - members,
            charge: budget,
        };
        Ok(out)
    }
}

fn debit(budget: &mut usize, count: usize, unit: usize) -> Result<(), Error> {
    *budget =
        budget.checked_sub(count.checked_mul(unit).ok_or(Error::Overflow)?).ok_or(Error::Limit)?;
    Ok(())
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8], Error> {
    let (head, tail) = input.split_at_checked(len).ok_or(Error::Truncated)?;
    *input = tail;
    Ok(head)
}

fn read<const N: usize>(input: &mut &[u8]) -> Result<[u8; N], Error> {
    Ok(take(input, N)?.try_into().expect("fixed field"))
}

fn decode_payload(mut data: &[u8], kind: u8, card: u32) -> Result<Container, Error> {
    let len = data.len();
    let container = match kind {
        ARRAY if len == 2 * card as usize => {
            let mut values = Vec::new();
            values.try_reserve_exact(card as usize).map_err(|_| Error::Allocation)?;
            while !data.is_empty() {
                let value = u16::from_le_bytes(read(&mut data)?);
                if values.last().is_some_and(|&v| v >= value) {
                    return Err(Error::Invalid);
                }
                values.push(value);
            }
            Container::Array(values)
        }
        RUN if len != 0 && len.is_multiple_of(4) => {
            let mut runs = Vec::new();
            runs.try_reserve_exact(len / 4).map_err(|_| Error::Allocation)?;
            let mut next = 0;
            while !data.is_empty() {
                let start = u16::from_le_bytes(read(&mut data)?);
                let extra = u16::from_le_bytes(read(&mut data)?);
                let end = u32::from(start) + u32::from(extra);
                if u32::from(start) < next || end > u16::MAX as u32 {
                    return Err(Error::Invalid);
                }
                next = end + 2;
                runs.push((start, extra));
            }
            Container::Run(runs)
        }
        BITMAP if len == BITMAP_BYTES => {
            let mut words = Vec::new();
            words.try_reserve_exact(BITMAP_BYTES / 8).map_err(|_| Error::Allocation)?;
            let mut bits = 0;
            while !data.is_empty() {
                let word = u64::from_le_bytes(read(&mut data)?);
                bits += word.count_ones();
                words.push(word);
            }
            let words = words.into_boxed_slice().try_into().map_err(|_| Error::Invalid)?;
            Container::Bitmap(words, bits)
        }
        _ => return Err(Error::Invalid),
    };
    if container.cardinality() != card || shape(&container) != (kind, len) {
        return Err(Error::Invalid);
    }
    Ok(container)
}
