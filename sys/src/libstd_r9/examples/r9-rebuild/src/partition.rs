#![forbid(unsafe_code)]

//! Target-disk layout, Plan 9 partition-table writing, and real
//! Venti/Fossil formatting for factory reset.
//!
//! The planner mirrors `inst::wizard::plan_disk_partitions` (8 KiB aligned
//! 9fat/r9nvram/swap/fossil layout).  The table is the Plan 9 text table in
//! sector 1 (`fstools::prep` layout).  Formatting uses the same Venti/Fossil
//! format routines as `fossilsrv --format` and `mkfossil`, over a byte-range
//! adapter on [`FactoryStorage`].

use std::collections::BTreeSet;

use fossil::fs::{Fs, FsOptions};
use venti::blockdev::{BlockDevice, DevError};
use venti::compress::CompressLevel;

use crate::extents::BoardExtents;
use crate::storage::FactoryStorage;

pub const SECTOR_SIZE: u64 = 512;
pub const ALIGN_BYTES: u64 = 8192;
pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;
pub const FOSSIL_BUDGET_BYTES: u64 = 64 * MIB;
pub const FOSSIL_CACHE_BYTES: usize = 4 * MIB as usize;
pub const PARTITION_TABLE_OFFSET: u64 = SECTOR_SIZE;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedPartition {
    pub name: String,
    pub start_byte: u64,
    pub size_bytes: u64,
}

impl PlannedPartition {
    pub fn end_byte(&self) -> u64 {
        self.start_byte + self.size_bytes
    }

    pub fn start_sector(&self) -> u64 {
        self.start_byte / SECTOR_SIZE
    }

    pub fn end_sector(&self) -> u64 {
        self.end_byte() / SECTOR_SIZE
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskLayout {
    pub total_bytes: u64,
    pub sector_size: u64,
    pub partitions: Vec<PlannedPartition>,
}

impl DiskLayout {
    pub fn partition(&self, name: &str) -> Option<&PlannedPartition> {
        self.partitions.iter().find(|part| part.name == name)
    }
}

const fn align_down(value: u64, align: u64) -> u64 {
    (value / align) * align
}

const fn align_up(value: u64, align: u64) -> u64 {
    value.div_ceil(align) * align
}

/// Board-extent-aware planner: 9fat and r9nvram come from the manifest at
/// their exact shipped extents; data roles start after the manifest's end.
/// Unlike the legacy planner this never truncates a requested role: a disk
/// that cannot hold the manifest plus the requested roles is an error.
pub fn plan_disk_layout_with_extents(
    total_bytes: u64,
    want_venti: bool,
    want_fossil: bool,
    extents: &BoardExtents,
) -> Result<DiskLayout, String> {
    extents.validate()?;
    let boot = extents.region("9fat").ok_or("manifest lacks 9fat")?;
    let nvram = extents.region("r9nvram").ok_or("manifest lacks r9nvram")?;
    // Leave the trailing 1 MiB for the backup GPT entry array/header.
    let usable_end = align_down(total_bytes.saturating_sub(MIB), ALIGN_BYTES);
    let mut parts = vec![
        PlannedPartition {
            name: "9fat".to_owned(),
            start_byte: boot.start,
            size_bytes: boot.length,
        },
        PlannedPartition {
            name: "r9nvram".to_owned(),
            start_byte: nvram.start,
            size_bytes: nvram.length,
        },
    ];
    if boot.end().is_none_or(|end| end > total_bytes) || nvram.end().is_none_or(|end| end > total_bytes) {
        return Err(format!(
            "target disk is too small for the board extents (need at least {:#x} bytes)",
            extents.data_start()?
        ));
    }
    let mut cursor = align_up(extents.data_start()?, ALIGN_BYTES);
    if cursor > usable_end {
        return Err(format!(
            "target disk is too small for the board extents: data starts at {cursor:#x}, usable end {usable_end:#x}"
        ));
    }
    let mut alloc = |name: &str, requested: u64, cursor: &mut u64| -> Result<(), String> {
        let available = usable_end.saturating_sub(*cursor);
        if requested == 0 || requested > available || requested % ALIGN_BYTES != 0 {
            return Err(format!(
                "target disk is too small for partition '{name}': need {requested} bytes, available {available}"
            ));
        }
        parts.push(PlannedPartition {
            name: name.to_owned(),
            start_byte: *cursor,
            size_bytes: requested,
        });
        *cursor += requested;
        Ok(())
    };
    if total_bytes >= 8 * GIB {
        alloc("swap", 2 * GIB, &mut cursor)?;
    }
    let remaining = usable_end.saturating_sub(cursor);
    let minimum_data = venti::format::MIN_DEVICE_SIZE.div_ceil(ALIGN_BYTES) * ALIGN_BYTES;
    if want_venti && want_fossil {
        if remaining < 64 * MIB + minimum_data + ALIGN_BYTES {
            return Err(format!(
                "target disk is too small for combined Venti+Fossil layout: {remaining} bytes remaining"
            ));
        }
        let arenas = align_down((remaining * 65) / 100, ALIGN_BYTES);
        let isect = align_down(((arenas * 6) / 100).max(64 * MIB), ALIGN_BYTES);
        alloc("isect0", isect, &mut cursor)?;
        alloc("arenas0", arenas, &mut cursor)?;
        let fossil = usable_end.saturating_sub(cursor);
        if fossil < minimum_data {
            return Err(format!(
                "target disk is too small for fossil partition: {fossil} bytes remaining"
            ));
        }
        alloc("fossil", fossil, &mut cursor)?;
    } else if want_venti {
        let isect = align_down((remaining * 6) / 100, ALIGN_BYTES);
        if remaining < minimum_data + 4096 * 8 + isect {
            return Err(format!(
                "target disk is too small for Venti layout: {remaining} bytes remaining"
            ));
        }
        alloc("isect0", isect, &mut cursor)?;
        let arenas = usable_end.saturating_sub(cursor);
        if arenas < minimum_data {
            return Err(format!(
                "target disk is too small for arenas partition: {arenas} bytes remaining"
            ));
        }
        alloc("arenas0", arenas, &mut cursor)?;
    } else if want_fossil {
        if remaining < minimum_data {
            return Err(format!(
                "target disk is too small for fossil partition: {remaining} bytes remaining"
            ));
        }
        alloc("fossil", remaining, &mut cursor)?;
    }
    let layout = DiskLayout { total_bytes, sector_size: SECTOR_SIZE, partitions: parts };
    validate_layout_with_extents(&layout, extents)?;
    Ok(layout)
}

/// The same 8 KiB-aligned planner as the installer wizard: 9fat (128 MiB),
/// r9nvram (4 MiB), swap on disks >= 8 GiB (2 GiB), then Venti/Fossil
/// partitions from the remaining space.
pub fn plan_disk_layout(total_bytes: u64, want_venti: bool, want_fossil: bool) -> DiskLayout {
    let mut cursor = ALIGN_BYTES;
    let usable_end = align_down(total_bytes, ALIGN_BYTES);
    let mut parts: Vec<PlannedPartition> = Vec::new();

    let mut alloc = |name: &'static str, requested: u64, cursor: &mut u64| {
        let available = usable_end.saturating_sub(*cursor);
        let size = align_down(requested.min(available), ALIGN_BYTES);
        if size >= ALIGN_BYTES {
            parts.push(PlannedPartition {
                name: name.to_owned(),
                start_byte: *cursor,
                size_bytes: size,
            });
            *cursor += size;
        }
    };

    alloc("9fat", 128 * MIB, &mut cursor);
    alloc("r9nvram", 4 * MIB, &mut cursor);
    if total_bytes >= 8 * GIB {
        alloc("swap", 2 * GIB, &mut cursor);
    }

    let remaining = usable_end.saturating_sub(cursor);
    if remaining < 64 * MIB {
        return DiskLayout { total_bytes, sector_size: SECTOR_SIZE, partitions: parts };
    }

    if want_venti && want_fossil {
        let arenas = align_down((remaining * 65) / 100, ALIGN_BYTES);
        let isect = align_down(((arenas * 6) / 100).max(64 * MIB), ALIGN_BYTES);
        alloc("isect0", isect, &mut cursor);
        alloc("arenas0", arenas, &mut cursor);
        let fossil = usable_end.saturating_sub(cursor);
        alloc("fossil", fossil, &mut cursor);
    } else if want_venti {
        alloc("isect0", align_down((remaining * 6) / 100, ALIGN_BYTES), &mut cursor);
        let arenas = usable_end.saturating_sub(cursor);
        alloc("arenas0", arenas, &mut cursor);
    } else {
        alloc("fossil", remaining, &mut cursor);
    }
    DiskLayout { total_bytes, sector_size: SECTOR_SIZE, partitions: parts }
}

/// Validates the layout geometry: 512-byte aligned, non-empty, inside the
/// disk, disjoint, and with safe partition names.
pub fn validate_layout(layout: &DiskLayout) -> Result<(), String> {
    if layout.sector_size != SECTOR_SIZE {
        return Err(format!("unsupported sector size {}", layout.sector_size));
    }
    if layout.total_bytes < ALIGN_BYTES {
        return Err(format!("target disk is too small ({} bytes)", layout.total_bytes));
    }
    let mut names = BTreeSet::new();
    for (index, part) in layout.partitions.iter().enumerate() {
        if part.name.is_empty()
            || part.name.bytes().any(|b| b == b' ' || b == b'/' || b < 0x20)
        {
            return Err(format!("bad partition name '{}'", part.name));
        }
        if !names.insert(part.name.as_str()) {
            return Err(format!("duplicate partition '{}'", part.name));
        }
        if part.size_bytes == 0 || part.start_byte % SECTOR_SIZE != 0 || part.size_bytes % SECTOR_SIZE != 0 {
            return Err(format!("partition '{}' is not sector aligned or empty", part.name));
        }
        if part.start_byte < ALIGN_BYTES {
            return Err(format!(
                "partition '{}' overlaps the boot/partition-table area",
                part.name
            ));
        }
        let end = part.start_byte.checked_add(part.size_bytes).ok_or_else(|| {
            format!("partition '{}' byte range overflows", part.name)
        })?;
        if end > layout.total_bytes {
            return Err(format!(
                "partition '{}' ends at {end}, past disk size {}",
                part.name, layout.total_bytes
            ));
        }
        for other in &layout.partitions[index + 1..] {
            if part.start_byte < other.end_byte() && other.start_byte < end {
                return Err(format!("partitions '{}' and '{}' overlap", part.name, other.name));
            }
        }
    }
    Ok(())
}

/// Checks a layout against the board manifest: the manifest's 9fat and
/// r9nvram allocations must match exactly and no planned partition may
/// overlap any preserved (firmware, bootfs, recovery) extent.
pub fn validate_layout_with_extents(
    layout: &DiskLayout,
    extents: &BoardExtents,
) -> Result<(), String> {
    extents.validate()?;
    validate_layout(layout)?;
    let total = layout.total_bytes;
    if extents.data_start()? > total {
        return Err(format!(
            "layout size {total} is smaller than manifest end {:#x}",
            extents.data_start()?
        ));
    }
    for name in ["9fat", "r9nvram"] {
        let region = extents.region(name).ok_or_else(|| format!("manifest lacks {name}"))?;
        let part = layout
            .partition(name)
            .ok_or_else(|| format!("disk layout has no {name} partition"))?;
        if part.start_byte != region.start || part.size_bytes != region.length {
            return Err(format!(
                "layout {name} ({:#x}+{:#x}) does not match manifest ({:#x}+{:#x})",
                part.start_byte, part.size_bytes, region.start, region.length
            ));
        }
    }
    for region in &extents.regions {
        for part in &layout.partitions {
            let same = part.name == region.name
                && part.start_byte == region.start
                && part.size_bytes == region.length;
            if same {
                continue;
            }
            let part_end = part.end_byte();
            let region_end = region.end().ok_or_else(|| format!("region '{}' overflow", region.name))?;
            if part.start_byte < region_end && region.start < part_end {
                return Err(format!(
                    "partition '{}' overlaps manifest region '{}'",
                    part.name, region.name
                ));
            }
        }
    }
    Ok(())
}

/// Encodes the Plan 9 text partition table for sector 1.
pub fn encode_plan9_table(layout: &DiskLayout) -> Result<[u8; 512], String> {
    validate_layout(layout)?;
    let mut text = String::new();
    for part in &layout.partitions {
        text.push_str(&format!(
            "part {} {} {}\n",
            part.name,
            part.start_sector(),
            part.end_sector()
        ));
    }
    if text.len() > 512 {
        return Err(format!("Plan 9 partition table is {} bytes; sector is 512", text.len()));
    }
    let mut sector = [0u8; 512];
    sector[..text.len()].copy_from_slice(text.as_bytes());
    Ok(sector)
}

/// Parses a Plan 9 sector-1 table into the same byte-range partition shape.
pub fn parse_plan9_table(sector: &[u8]) -> Result<Vec<PlannedPartition>, String> {
    if sector.len() < 512 {
        return Err("plan9 partition table sector is short".to_owned());
    }
    let end = sector.iter().position(|byte| *byte == 0).unwrap_or(sector.len());
    let text = std::str::from_utf8(&sector[..end])
        .map_err(|_| "plan9 partition table is not UTF-8".to_owned())?;
    if !text.starts_with("part ") && !text.is_empty() {
        return Err("plan9 partition table does not start with 'part'".to_owned());
    }
    let mut out = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.is_empty() {
            continue;
        }
        if fields.len() != 4 || fields[0] != "part" {
            return Err(format!("bad plan9 partition table line '{line}'"));
        }
        let start: u64 = fields[2].parse().map_err(|_| format!("bad start in '{line}'"))?;
        let end: u64 = fields[3].parse().map_err(|_| format!("bad end in '{line}'"))?;
        if start >= end {
            return Err(format!("empty plan9 partition in '{line}'"));
        }
        out.push(PlannedPartition {
            name: fields[1].to_owned(),
            start_byte: start * SECTOR_SIZE,
            size_bytes: (end - start) * SECTOR_SIZE,
        });
    }
    Ok(out)
}

/// Writes the real Plan 9 table into sector 1 of `disk` and verifies it
/// read back.
pub fn write_plan9_partition_table(
    storage: &mut dyn FactoryStorage,
    disk: &str,
    layout: &DiskLayout,
) -> Result<(), String> {
    let sector = encode_plan9_table(layout)?;
    storage.write_device(disk, PARTITION_TABLE_OFFSET, &sector)?;
    storage.sync_device(disk)?;
    let mut readback = [0u8; 512];
    storage.read_device(disk, PARTITION_TABLE_OFFSET, &mut readback)?;
    if readback != sector {
        return Err(format!("{disk}: partition table read-back mismatch"));
    }
    let parsed = parse_plan9_table(&readback)?;
    if parsed != layout.partitions {
        return Err(format!("{disk}: partition table read-back does not match layout"));
    }
    Ok(())
}

struct StorageBlockDevice<'a> {
    storage: &'a mut dyn FactoryStorage,
    device: String,
    base: u64,
    len: u64,
}

impl<'a> StorageBlockDevice<'a> {
    fn new(storage: &'a mut dyn FactoryStorage, device: &str, base: u64, len: u64) -> Self {
        Self { storage, device: device.to_owned(), base, len }
    }
}

impl BlockDevice for StorageBlockDevice<'_> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        let end = offset.checked_add(buf.len() as u64).ok_or(DevError::OutOfRange)?;
        if end > self.len {
            return Err(DevError::OutOfRange);
        }
        self.storage
            .read_device(&self.device, self.base + offset, buf)
            .map_err(|_| DevError::Io)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        let end = offset.checked_add(buf.len() as u64).ok_or(DevError::OutOfRange)?;
        if end > self.len {
            return Err(DevError::OutOfRange);
        }
        self.storage
            .write_device(&self.device, self.base + offset, buf)
            .map_err(|_| DevError::Io)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.storage.sync_device(&self.device).map_err(|_| DevError::Io)
    }

    fn size(&self) -> u64 {
        self.len
    }
}

fn format_venti_partition(
    storage: &mut dyn FactoryStorage,
    disk: &str,
    part: &PlannedPartition,
) -> Result<u64, String> {
    let mut dev = StorageBlockDevice::new(storage, disk, part.start_byte, part.size_bytes);
    let geometry = venti::format::format(&mut dev)
        .map_err(|error| format!("format Venti {}: {error:?}", part.name))?;
    dev.flush().map_err(|_| format!("sync Venti {}", part.name))?;
    Ok(geometry.block_count)
}

fn format_index_partition(
    storage: &mut dyn FactoryStorage,
    disk: &str,
    part: &PlannedPartition,
    store_block_count: u64,
) -> Result<(), String> {
    let mut dev = StorageBlockDevice::new(storage, disk, part.start_byte, part.size_bytes);
    venti::disk_index::format_index(&mut dev, store_block_count)
        .map_err(|error| format!("format Venti index {}: {error:?}", part.name))?;
    dev.flush().map_err(|_| format!("sync Venti index {}", part.name))
}

fn format_fossil_partition(
    storage: &mut dyn FactoryStorage,
    disk: &str,
    part: &PlannedPartition,
) -> Result<(), String> {
    let dev = StorageBlockDevice::new(storage, disk, part.start_byte, part.size_bytes);
    let options = FsOptions::new(FOSSIL_BUDGET_BYTES, FOSSIL_CACHE_BYTES);
    let mut fs = Fs::format(dev, options)
        .map_err(|error| format!("format Fossil {}: {error}", part.name))?;
    fs.commit(b"initial", 0, CompressLevel::Three)
        .map_err(|error| format!("commit initial Fossil snapshot: {error}"))?;
    fs.flush().map_err(|error| format!("flush Fossil {}: {error}", part.name))?;
    let mut dev = fs.into_store().into_device();
    dev.flush().map_err(|_| format!("sync formatted Fossil {}", part.name))
}

/// Formats the layout's Venti arenas, Venti disk indexes, and Fossil root
/// in `disk` using the real Venti/Fossil format helpers.  9fat boot assets,
/// swap, and r9nvram are not formatted here; the caller wipes them or
/// preserves them explicitly.
pub fn format_layout(
    storage: &mut dyn FactoryStorage,
    disk: &str,
    layout: &DiskLayout,
) -> Result<(), String> {
    validate_layout(layout)?;
    let mut arena_blocks: Option<u64> = None;
    for part in &layout.partitions {
        if part.name.starts_with("arenas") {
            let blocks = format_venti_arena(storage, disk, part)?;
            arena_blocks = Some(arena_blocks.unwrap_or(0).saturating_add(blocks));
        }
    }
    for part in &layout.partitions {
        if part.name.starts_with("isect") {
            let blocks = arena_blocks.ok_or_else(|| {
                format!("{} is present without an arenas partition", part.name)
            })?;
            format_index_partition(storage, disk, part, blocks)?;
        }
    }
    for part in &layout.partitions {
        if part.name == "fossil" {
            format_fossil_partition(storage, disk, part)?;
        }
    }
    Ok(())
}

fn format_venti_arena(
    storage: &mut dyn FactoryStorage,
    disk: &str,
    part: &PlannedPartition,
) -> Result<u64, String> {
    format_venti_partition(storage, disk, part)
}

/// Whether the layout has every partition a configured node needs before
/// destructive work starts.
pub fn validate_layout_for_node(
    layout: &DiskLayout,
    need_venti: bool,
    need_fossil: bool,
) -> Result<(), String> {
    validate_layout(layout)?;
    if layout.partition("9fat").is_none() {
        return Err("disk layout has no 9fat boot partition".to_owned());
    }
    if layout.partition("r9nvram").is_none() {
        return Err("disk layout has no r9nvram partition".to_owned());
    }
    if need_venti {
        let arenas = layout.partition("arenas0").ok_or("disk layout has no arenas0 partition")?;
        let isect = layout.partition("isect0").ok_or("disk layout has no isect0 partition")?;
        if arenas.size_bytes < venti::format::MIN_DEVICE_SIZE {
            return Err(format!(
                "arenas0 partition ({} bytes) is below Venti minimum {}",
                arenas.size_bytes,
                venti::format::MIN_DEVICE_SIZE
            ));
        }
        if isect.size_bytes < 4096 * 8 {
            return Err(format!("isect0 partition ({} bytes) is too small", isect.size_bytes));
        }
    }
    if need_fossil {
        let fossil = layout.partition("fossil").ok_or("disk layout has no fossil partition")?;
        if fossil.size_bytes < venti::format::MIN_DEVICE_SIZE {
            return Err(format!(
                "fossil partition ({} bytes) is below Venti/Fossil minimum {}",
                fossil.size_bytes,
                venti::format::MIN_DEVICE_SIZE
            ));
        }
    }
    Ok(())
}

/// Wipes every byte of `disk` except the preserved 9fat boot range.  This
/// is the persistent-region erase before the new partition table and
/// filesystems are written.
pub fn wipe_disk_except_boot(
    storage: &mut dyn FactoryStorage,
    disk: &str,
    layout: &DiskLayout,
) -> Result<(), String> {
    validate_layout(layout)?;
    let total = storage.device_len(disk)?;
    if total < layout.total_bytes {
        return Err(format!(
            "{disk}: device length {total} is smaller than planned layout {}",
            layout.total_bytes
        ));
    }
    let boot = layout.partition("9fat").ok_or("disk layout has no 9fat partition")?;
    if boot.start_byte > 0 {
        storage.zero_device_range(disk, 0, boot.start_byte)?;
    }
    if boot.end_byte() < total {
        storage.zero_device_range(disk, boot.end_byte(), total - boot.end_byte())?;
    }
    storage.sync_device(disk)
}

/// Wipes every byte of `disk` that is not a preserved manifest extent.
/// Firmware, bootfs, and recovery are preserved byte-for-byte; the mutable
/// NVRAM/data ranges and any gaps are zeroed before the new table/format.
pub fn wipe_disk_preserving(
    storage: &mut dyn FactoryStorage,
    disk: &str,
    layout: &DiskLayout,
    extents: &BoardExtents,
) -> Result<(), String> {
    validate_layout_with_extents(layout, extents)?;
    let total = storage.device_len(disk)?;
    if total < layout.total_bytes {
        return Err(format!(
            "{disk}: device length {total} is smaller than planned layout {}",
            layout.total_bytes
        ));
    }
    let mut cursor = 0u64;
    for (start, end) in extents.preserved_ranges() {
        if start > total {
            break;
        }
        let end = end.min(total);
        if start > cursor {
            storage.zero_device_range(disk, cursor, start - cursor)?;
        }
        cursor = cursor.max(end);
    }
    if cursor < total {
        storage.zero_device_range(disk, cursor, total - cursor)?;
    }
    storage.sync_device(disk)
}

/// Reads a zero-able region and checks it is all zeroes (for tests).
pub fn region_is_zero(
    storage: &mut dyn FactoryStorage,
    device: &str,
    offset: u64,
    len: u64,
) -> Result<bool, String> {
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    while done < len {
        let want = usize::try_from((len - done).min(buf.len() as u64))
            .map_err(|_| "region length overflow".to_owned())?;
        storage.read_device(device, offset + done, &mut buf[..want])?;
        if buf[..want].iter().any(|byte| *byte != 0) {
            return Ok(false);
        }
        done += want as u64;
    }
    Ok(true)
}
