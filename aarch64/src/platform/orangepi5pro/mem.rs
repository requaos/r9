//! Orange Pi 5 Pro physical memory map: multi-bank `/memory` and
//! `/reserved-memory` ingestion for RK3588S (16 GB LPDDR5 split by the
//! 32-bit MMIO hole at 0xF000_0000..0x1_0000_0000).

#![allow(dead_code)]

use alloc::vec::Vec;
use port::Result;
use port::fdt::DeviceTree;
use port::mem::PhysRange;

/// DMA-visible low DRAM ceiling on RK3588S (below the 32-bit MMIO hole).
pub const DMA_LOW_LIMIT: u64 = 0xF000_0000;
/// The 32-bit MMIO/peripheral hole between the low and high DRAM banks.
pub const PERIPHERAL_HOLE_START: u64 = 0xF000_0000;
pub const PERIPHERAL_HOLE_END: u64 = 0x1_0000_0000;
/// Top of the 16 GB LPDDR5 configuration used for sanity checks.
pub const RAM_16GB_END: u64 = 0x4_0000_0000;
/// SCMI shared-memory mailbox advertised by the firmware FDT.
pub const SCMI_SHMEM_BASE: u64 = 0x0010_F000;
pub const SCMI_SHMEM_SIZE: u64 = 0x100;

const PAGE_SIZE_4K: u64 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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

/// Parse every `/memory` node and every reg entry it carries.  RK3588S
/// firmware emits the 16 GB map either as one node with several `reg`
/// entries or as `memory@0` + `memory@100000000`; both are ingested and
/// merged into non-overlapping ascending banks.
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

/// Parse every child of `/reserved-memory` (and any reg on the node itself):
/// TF-A/OP-TEE secure regions, firmware reservations and the SCMI shmem at
/// 0x0010_F000 (size 0x100).  Returns ascending merged ranges.
pub fn parse_reserved_memory(dt: &DeviceTree) -> Vec<PhysRange> {
    let mut ranges = Vec::new();
    let Some(node) = dt.find_by_path("/reserved-memory") else {
        return ranges;
    };
    let mut push_node = |n: port::fdt::Node| {
        for reg in dt.property_translated_reg_iter(n) {
            if let Some(reg) = reg.regblock() {
                let range = PhysRange::from(&reg);
                if range.end().addr() > range.start().addr() {
                    let start = range.start().addr() & !(PAGE_SIZE_4K - 1);
                    let end = range.end().addr().saturating_add(PAGE_SIZE_4K - 1)
                        & !(PAGE_SIZE_4K - 1);
                    ranges.push(PhysRange::with_end(start, end));
                }
            }
        }
    };
    push_node(node);
    for child in dt.children(&node) {
        push_node(child);
    }
    merge_ranges(ranges)
}

fn merge_ranges(mut ranges: Vec<PhysRange>) -> Vec<PhysRange> {
    ranges.sort_by_key(|r| r.start().addr());
    let mut merged: Vec<PhysRange> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && range.start().addr() <= last.end().addr()
        {
            let end = last.end().addr().max(range.end().addr());
            *last = PhysRange::with_end(last.start().addr(), end);
            continue;
        }
        merged.push(range);
    }
    merged
}

/// Remove `reserved` ranges from `banks`, returning the remaining usable
/// physical ranges in ascending order.
pub fn usable_ranges_from(banks: &[MemoryBank], reserved: &[PhysRange]) -> Vec<PhysRange> {
    let mut out = Vec::new();
    for bank in banks {
        let mut cursor = bank.start;
        let bank_end = bank.end();
        for res in reserved {
            let rs = res.start().addr();
            let re = res.end().addr();
            if re <= cursor || rs >= bank_end {
                continue;
            }
            if rs > cursor {
                out.push(PhysRange::with_end(cursor, rs.min(bank_end)));
            }
            cursor = re.max(cursor);
            if cursor >= bank_end {
                break;
            }
        }
        if cursor < bank_end {
            out.push(PhysRange::with_end(cursor, bank_end));
        }
    }
    out
}

pub fn usable_ranges(dt: &DeviceTree) -> Result<Vec<PhysRange>> {
    let banks = parse_memory_banks(dt)?;
    let reserved = parse_reserved_memory(dt);
    Ok(usable_ranges_from(&banks, &reserved))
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

fn bank_gap_holes(banks: &[MemoryBank]) -> Vec<PhysRange> {
    let Some(first) = banks.first() else { return Vec::new() };
    let Some(last) = banks.last() else { return Vec::new() };
    let span_start = first.start & !(PAGE_SIZE_4K - 1);
    let span_end = last.end().saturating_add(PAGE_SIZE_4K - 1) & !(PAGE_SIZE_4K - 1);
    let mut holes = Vec::new();
    let mut cursor = first.start;
    if cursor > span_start {
        holes.push(PhysRange::with_end(span_start, cursor));
    }
    for bank in banks {
        if bank.start > cursor {
            holes.push(PhysRange::with_end(cursor, bank.start).round(PAGE_SIZE_4K as usize));
        }
        cursor = cursor.max(bank.end());
    }
    if cursor < span_end {
        holes.push(PhysRange::with_end(cursor, span_end).round(PAGE_SIZE_4K as usize));
    }
    holes
}

/// Overall physical span of DRAM and the ranges the page allocator must not
/// hand out: the gaps between banks (including the 32-bit MMIO hole) plus
/// every `/reserved-memory` range (TF-A/OP-TEE, SCMI shmem, ...).  This is
/// the page allocator's `(available_mem, bank_holes)` shape.
pub fn memory_span_and_holes(dt: &DeviceTree) -> Result<(PhysRange, Vec<PhysRange>)> {
    let banks = parse_memory_banks(dt)?;
    let first = banks.first().ok_or("mem: no memory banks")?;
    let last = banks.last().ok_or("mem: no memory banks")?;
    let span_start = first.start & !(PAGE_SIZE_4K - 1);
    let span_end = last.end().saturating_add(PAGE_SIZE_4K - 1) & !(PAGE_SIZE_4K - 1);
    let mut excluded = bank_gap_holes(&banks);
    excluded.extend(parse_reserved_memory(dt));
    Ok((PhysRange::with_end(span_start, span_end), merge_ranges(excluded)))
}

/// Boot-time memory map log line(s): banks, holes and reserved regions.
pub fn log_memory_map(dt: &DeviceTree) {
    match parse_memory_banks(dt) {
        Ok(banks) => {
            let total: u64 = banks.iter().map(|b| b.len).sum();
            port::println!(
                "orangepi5pro: memory: {} bank(s), {} MiB total",
                banks.len(),
                total >> 20
            );
            for (i, bank) in banks.iter().enumerate() {
                port::println!(
                    "orangepi5pro: memory: bank[{i}] {:#x}..{:#x} ({} MiB)",
                    bank.start,
                    bank.end(),
                    bank.len >> 20
                );
            }
            for hole in bank_gap_holes(&banks) {
                port::println!(
                    "orangepi5pro: memory: hole {:#x}..{:#x}",
                    hole.start().addr(),
                    hole.end().addr()
                );
            }
        }
        Err(err) => port::println!("orangepi5pro: memory: parse failed: {err}"),
    }
    let reserved = parse_reserved_memory(dt);
    port::println!("orangepi5pro: reserved-memory: {} range(s)", reserved.len());
    for range in reserved {
        port::println!(
            "orangepi5pro: reserved-memory: {:#x}..{:#x}",
            range.start().addr(),
            range.end().addr()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_dma_clips_below_rk3588_mmio_hole() {
        let banks = [
            MemoryBank::new(0, 0xF000_0000),
            MemoryBank::new(0x1_0000_0000, 0x3_0000_0000),
        ];
        let ranges = low_dma_ranges_from_banks(&banks);
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0].start().addr(), 0);
        assert_eq!(ranges[0].end().addr(), DMA_LOW_LIMIT);
    }

    #[test]
    fn sixteen_gb_span_marks_the_mmio_hole() {
        let banks = merge_banks(alloc::vec![
            MemoryBank::new(0, 0xF000_0000),
            MemoryBank::new(0x1_0000_0000, 0x3_0000_0000),
        ]);
        assert_eq!(banks.len(), 2);
        assert_eq!(banks[1].end(), RAM_16GB_END);
    }

    #[test]
    fn usable_ranges_subtracts_reserved() {
        let banks = [MemoryBank::new(0x1000, 0x10000)];
        let reserved = [PhysRange::with_end(0x2000, 0x3000)];
        let usable = usable_ranges_from(&banks, &reserved);
        assert_eq!(usable.len(), 2);
        assert_eq!(usable[0].start().addr(), 0x1000);
        assert_eq!(usable[0].end().addr(), 0x2000);
        assert_eq!(usable[1].start().addr(), 0x3000);
        assert_eq!(usable[1].end().addr(), 0x11000);
    }
}
