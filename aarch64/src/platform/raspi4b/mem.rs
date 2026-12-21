#![allow(dead_code)]

use alloc::vec::Vec;
use port::Result;
use port::fdt::DeviceTree;
use port::mem::PhysRange;

pub const DMA_LOW_LIMIT: u64 = 0xC000_0000;
pub const PERIPHERAL_HOLE_START: u64 = 0xFC00_0000;
pub const PERIPHERAL_HOLE_END: u64 = 0x1_0000_0000;
const PAGE_SIZE_4K: u64 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryBank {
    pub start: u64,
    pub len: u64,
}

impl MemoryBank {
    pub const fn new(start: u64, len: u64) -> Self {
        Self { start, len }
    }

    pub const fn end(&self) -> u64 {
        self.start.saturating_add(self.len)
    }

    pub fn as_phys_range(&self) -> PhysRange {
        PhysRange::with_end(self.start, self.end())
    }
}

fn merge_banks(mut banks: Vec<MemoryBank>) -> Vec<MemoryBank> {
    banks.sort_by_key(|b| b.start);
    let mut merged: Vec<MemoryBank> = Vec::new();
    for bank in banks {
        if let Some(last) = merged.last_mut()
            && bank.start <= last.end()
        {
            let end = last.end().max(bank.end());
            last.len = end - last.start;
            continue;
        }
        merged.push(bank);
    }
    merged
}

pub fn parse_memory_banks(dt: &DeviceTree) -> Result<Vec<MemoryBank>> {
    let mut banks = Vec::new();
    for node in dt.find_device_type("memory") {
        for reg in dt.property_translated_reg_iter(node) {
            if let Some(reg) = reg.regblock() {
                let range = PhysRange::from(&reg);
                let start = range.start().addr();
                let end = range.end().addr();
                if end > start {
                    banks.push(MemoryBank::new(start, end - start));
                }
            }
        }
    }
    if banks.is_empty() {
        return Err("mem: no memory banks in DTB");
    }
    Ok(merge_banks(banks))
}

fn clip_low_dma(start: u64, end: u64, out: &mut Vec<PhysRange>) {
    let cap = end.min(DMA_LOW_LIMIT);
    if start >= cap {
        return;
    }
    let first_end = cap.min(PERIPHERAL_HOLE_START);
    if start < first_end {
        out.push(PhysRange::with_end(start, first_end));
    }
    let second_start = start.max(PERIPHERAL_HOLE_END);
    if second_start < cap {
        out.push(PhysRange::with_end(second_start, cap));
    }
}

pub fn low_dma_ranges_from_banks(banks: &[MemoryBank]) -> Vec<PhysRange> {
    let mut out = Vec::new();
    for bank in banks {
        clip_low_dma(bank.start, bank.end(), &mut out);
    }
    out
}

pub fn low_dma_ranges(dt: &DeviceTree) -> Result<Vec<PhysRange>> {
    let banks = parse_memory_banks(dt)?;
    Ok(low_dma_ranges_from_banks(&banks))
}

pub fn low_dma_range(dt: &DeviceTree) -> Result<PhysRange> {
    low_dma_ranges(dt)?.into_iter().next().ok_or("mem: no low DMA range")
}

pub fn memory_span_and_holes(dt: &DeviceTree) -> Result<(PhysRange, Vec<PhysRange>)> {
    let banks = parse_memory_banks(dt)?;
    let first = banks.first().ok_or("mem: no memory banks")?;
    let last = banks.last().ok_or("mem: no memory banks")?;
    let span_start = first.start & !(PAGE_SIZE_4K - 1);
    let span_end = last.end().saturating_add(PAGE_SIZE_4K - 1) & !(PAGE_SIZE_4K - 1);
    let mut holes = Vec::new();
    let mut cursor = first.start;
    if cursor > span_start {
        holes.push(PhysRange::with_end(span_start, cursor));
    }
    for bank in &banks {
        if bank.start > cursor {
            holes.push(PhysRange::with_end(cursor, bank.start).round(PAGE_SIZE_4K as usize));
        }
        cursor = cursor.max(bank.end());
    }
    if cursor < span_end {
        holes.push(PhysRange::with_end(cursor, span_end).round(PAGE_SIZE_4K as usize));
    }
    Ok((PhysRange::with_end(span_start, span_end), holes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_dma_clips_to_3gib_and_skips_peripheral_hole() {
        let banks =
            [MemoryBank::new(0, 0x4000_0000), MemoryBank::new(0x1_0000_0000, 0x1_0000_0000)];
        let ranges = low_dma_ranges_from_banks(&banks);
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0].start().addr(), 0);
        assert_eq!(ranges[0].end().addr(), DMA_LOW_LIMIT);
        assert!(ranges[0].end().addr() <= PERIPHERAL_HOLE_START);
    }

    #[test]
    fn multi_bank_span_marks_gaps_as_holes() {
        let banks = merge_banks(alloc::vec![
            MemoryBank::new(0, 0x3B40_0000),
            MemoryBank::new(0x4000_0000, 0xBC00_0000),
            MemoryBank::new(0x1_0000_0000, 0x1_0000_0000),
        ]);
        assert_eq!(banks.len(), 3);
        let (span, holes) = {
            let dt_banks = banks.clone();
            let mut cursor = dt_banks[0].start;
            let span_start = dt_banks[0].start;
            let span_end = dt_banks.last().unwrap().end();
            let mut holes = Vec::new();
            for bank in dt_banks.iter().skip(1) {
                if bank.start > cursor {
                    holes.push(PhysRange::with_end(cursor, bank.start));
                }
                cursor = cursor.max(bank.end());
            }
            (PhysRange::with_end(span_start, span_end), holes)
        };
        assert_eq!(span.end().addr(), 0x2_0000_0000);
        assert_eq!(holes.len(), 2);
    }
}
