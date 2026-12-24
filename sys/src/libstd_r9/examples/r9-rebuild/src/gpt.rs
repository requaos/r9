#![forbid(unsafe_code)]

//! GPT writer for the Orange Pi RV2 SD boot contract.  Firmware partitions
//! keep their manifest extents and GPT names while data partitions are
//! regenerated from the reviewed layout; the bootinfo header at offset 0 is
//! never touched (the protective MBR entry starts at byte 446).

use crate::extents::BoardExtents;
use crate::partition::{DiskLayout, validate_layout_with_extents};
use crate::storage::FactoryStorage;

const SECTOR: u64 = 512;
const ENTRY_COUNT: usize = 128;
const ENTRY_SIZE: usize = 128;
const ENTRY_BYTES: usize = ENTRY_COUNT * ENTRY_SIZE;
const FIRST_USABLE_LBA: u64 = 34;

/// Linux filesystem data GUID in GPT mixed-endian byte order.
const LINUX_DATA_GUID: [u8; 16] = [
    0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d, 0xe4,
];
const DISK_GUID: [u8; 16] = [
    0x52, 0x39, 0x52, 0x56, 0x32, 0x53, 0x44, 0x01, 0x89, 0x42, 0x39, 0x00, 0x00, 0x00, 0x00, 0x01,
];

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn utf16_name(name: &str) -> [u8; 72] {
    let mut out = [0u8; 72];
    for (index, unit) in name.encode_utf16().take(36).enumerate() {
        out[index * 2..index * 2 + 2].copy_from_slice(&unit.to_le_bytes());
    }
    out
}

fn unique_guid(name: &str) -> [u8; 16] {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&hash.to_le_bytes());
    let mut hash2 = hash ^ 0x9e37_79b9_7f4a_7c15;
    hash2 = hash2.wrapping_mul(0x0000_0100_0000_01b3);
    out[8..].copy_from_slice(&hash2.to_le_bytes());
    if out.iter().all(|byte| *byte == 0) {
        out[0] = 1;
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GptEntry {
    pub name: String,
    pub start_byte: u64,
    pub size_bytes: u64,
}

pub fn gpt_entries(layout: &DiskLayout, extents: &BoardExtents) -> Result<Vec<GptEntry>, String> {
    validate_layout_with_extents(layout, extents)?;
    let mut entries = Vec::new();
    for region in &extents.regions {
        let Some(name) = &region.gpt_name else { continue };
        entries.push(GptEntry {
            name: name.clone(),
            start_byte: region.start,
            size_bytes: region.length,
        });
    }
    for part in &layout.partitions {
        if extents.region(&part.name).is_some() {
            continue;
        }
        entries.push(GptEntry {
            name: part.name.clone(),
            start_byte: part.start_byte,
            size_bytes: part.size_bytes,
        });
    }
    entries.sort_by_key(|entry| entry.start_byte);
    if entries.len() > ENTRY_COUNT {
        return Err(format!("too many GPT partitions: {}", entries.len()));
    }
    let mut names = std::collections::BTreeSet::new();
    for entry in &entries {
        if !names.insert(entry.name.as_str()) {
            return Err(format!("duplicate GPT partition name '{}'", entry.name));
        }
        if entry.size_bytes == 0 || entry.start_byte % SECTOR != 0 || entry.size_bytes % SECTOR != 0 {
            return Err(format!("GPT partition '{}' is not sector aligned", entry.name));
        }
        let end = entry
            .start_byte
            .checked_add(entry.size_bytes)
            .ok_or_else(|| format!("GPT partition '{}' overflows", entry.name))?;
        if end > layout.total_bytes {
            return Err(format!("GPT partition '{}' past disk end", entry.name));
        }
    }
    for (i, left) in entries.iter().enumerate() {
        for right in &entries[i + 1..] {
            if left.start_byte < right.start_byte + right.size_bytes
                && right.start_byte < left.start_byte + left.size_bytes
            {
                return Err(format!(
                    "GPT partitions '{}' and '{}' overlap",
                    left.name, right.name
                ));
            }
        }
    }
    Ok(entries)
}

fn encode_entries(entries: &[GptEntry]) -> Result<[u8; ENTRY_BYTES], String> {
    let mut out = [0u8; ENTRY_BYTES];
    for (index, entry) in entries.iter().enumerate() {
        let at = index * ENTRY_SIZE;
        let slot = &mut out[at..at + ENTRY_SIZE];
        slot[0..16].copy_from_slice(&LINUX_DATA_GUID);
        slot[16..32].copy_from_slice(&unique_guid(&entry.name));
        let first = entry.start_byte / SECTOR;
        let sectors = entry.size_bytes / SECTOR;
        let last = first
            .checked_add(sectors - 1)
            .ok_or_else(|| format!("GPT partition '{}' LBA overflow", entry.name))?;
        slot[32..40].copy_from_slice(&first.to_le_bytes());
        slot[40..48].copy_from_slice(&last.to_le_bytes());
        slot[48..56].copy_from_slice(&0u64.to_le_bytes());
        slot[56..128].copy_from_slice(&utf16_name(&entry.name));
    }
    Ok(out)
}

fn encode_header(
    current_lba: u64,
    backup_lba: u64,
    last_usable_lba: u64,
    entries_lba: u64,
    entries_crc32: u32,
) -> [u8; 512] {
    let mut header = [0u8; 512];
    header[0..8].copy_from_slice(b"EFI PART");
    header[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    header[12..16].copy_from_slice(&92u32.to_le_bytes());
    header[16..20].copy_from_slice(&0u32.to_le_bytes());
    header[20..24].copy_from_slice(&0u32.to_le_bytes());
    header[24..32].copy_from_slice(&current_lba.to_le_bytes());
    header[32..40].copy_from_slice(&backup_lba.to_le_bytes());
    header[40..48].copy_from_slice(&FIRST_USABLE_LBA_FIX);
    header[48..56].copy_from_slice(&last_usable_lba.to_le_bytes());
    header[56..72].copy_from_slice(&DISK_GUID);
    header[72..80].copy_from_slice(&entries_lba.to_le_bytes());
    header[80..84].copy_from_slice(&(ENTRY_COUNT as u32).to_le_bytes());
    header[84..88].copy_from_slice(&(ENTRY_SIZE as u32).to_le_bytes());
    header[88..92].copy_from_slice(&entries_crc32.to_le_bytes());
    let crc = crc32(&header[..92]);
    header[16..20].copy_from_slice(&crc.to_le_bytes());
    header
}

const FIRST_USABLE_LBA_FIX: [u8; 8] = FIRST_USABLE_LBA.to_le_bytes();

/// Writes protective MBR entries (at offset 446, preserving bootinfo) plus
/// primary and backup GPT headers/entries for the manifest + layout.
pub fn write_gpt_preserving(
    storage: &mut dyn FactoryStorage,
    disk: &str,
    layout: &DiskLayout,
    extents: &BoardExtents,
) -> Result<(), String> {
    let total = layout.total_bytes;
    if total % SECTOR != 0 || total / SECTOR < 2 * FIRST_USABLE_LBA + 2 {
        return Err(format!("disk size {total} is too small for GPT"));
    }
    let total_sectors = total / SECTOR;
    let last_usable = total_sectors - FIRST_USABLE_LBA;
    let entries = gpt_entries(layout, extents)?;
    for entry in &entries {
        let first = entry.start_byte / SECTOR;
        let last = first + entry.size_bytes / SECTOR - 1;
        if first < FIRST_USABLE_LBA || last > last_usable {
            return Err(format!(
                "GPT partition '{}' [{first},{last}] outside usable [{FIRST_USABLE_LBA},{last_usable}]",
                entry.name
            ));
        }
    }
    let entries_bytes = encode_entries(&entries)?;
    let entries_crc = crc32(&entries_bytes);

    // Protective MBR entry + signature only; bytes 0..80 are bootinfo and
    // never rewritten.
    let mut mbr_tail = [0u8; 66];
    mbr_tail[0] = 0;
    mbr_tail[1..4].copy_from_slice(&[0xfe, 0xff, 0xff]);
    mbr_tail[4] = 0xee;
    mbr_tail[5..8].copy_from_slice(&[0xfe, 0xff, 0xff]);
    mbr_tail[8..12].copy_from_slice(&1u32.to_le_bytes());
    let protective_sectors = (total_sectors - 1).min(u64::from(u32::MAX)) as u32;
    mbr_tail[12..16].copy_from_slice(&protective_sectors.to_le_bytes());
    mbr_tail[64] = 0x55;
    mbr_tail[65] = 0xaa;
    storage.write_device(disk, 446, &mbr_tail)?;

    let primary_header = encode_header(1, total_sectors - 1, last_usable, 2, entries_crc);
    storage.write_device(disk, SECTOR, &primary_header)?;
    storage.write_device(disk, 2 * SECTOR, &entries_bytes)?;

    let backup_entries_lba = total_sectors - 33;
    let backup_header = encode_header(
        total_sectors - 1,
        1,
        last_usable,
        backup_entries_lba,
        entries_crc,
    );
    storage.write_device(disk, backup_entries_lba * SECTOR, &entries_bytes)?;
    storage.write_device(disk, (total_sectors - 1) * SECTOR, &backup_header)?;
    storage.sync_device(disk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_truncates_and_pads_at_36_units() {
        let name = utf16_name("opensbi");
        assert_eq!(&name[..14], b"o\0p\0e\0n\0s\0b\0i\0");
        assert!(name[14..].iter().all(|b| *b == 0));
        let long = "x".repeat(60);
        let encoded = utf16_name(&long);
        assert_eq!(encoded[70..72], [b'x', 0]);
    }

    #[test]
    fn guid_bytes_are_nonzero() {
        assert_ne!(unique_guid("bootfs"), [0u8; 16]);
        assert_eq!(unique_guid("bootfs"), unique_guid("bootfs"));
        assert_ne!(unique_guid("bootfs"), unique_guid("gen-0000"));
    }

    #[test]
    fn crc32_matches_known_vector() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }
}
