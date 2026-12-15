//! fdisk — MBR and GPT partition tables.
//!
//! An MBR is sector zero: four sixteen-byte entries at offset 446 and the
//! `55 aa` signature.  A GPT is a protective MBR, a header in LBA 1 and an
//! entry array from LBA 2; [`Gpt`] reads and writes both.

use crate::crc::crc32;

/// One MBR partition entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Partition {
    pub boot: bool,
    pub kind: u8,
    /// First sector.
    pub start: u64,
    /// Sectors in the partition.
    pub sectors: u64,
}

/// The four MBR entries.
pub fn read_mbr(sector: &[u8]) -> Result<Vec<Partition>, String> {
    if sector.len() < 512 || sector[510] != 0x55 || sector[511] != 0xaa {
        return Err("fdisk: no MBR signature".into());
    }
    let mut out = Vec::new();
    for i in 0..4 {
        let at = 446 + i * 16;
        let kind = sector[at + 4];
        if kind == 0 {
            continue;
        }
        out.push(Partition {
            boot: sector[at] == 0x80,
            kind,
            start: u64::from(u32::from_le_bytes(sector[at + 8..at + 12].try_into().unwrap())),
            sectors: u64::from(u32::from_le_bytes(sector[at + 12..at + 16].try_into().unwrap())),
        });
    }
    Ok(out)
}

/// Write `parts` into a zeroed MBR sector and answer it.
pub fn write_mbr(parts: &[Partition]) -> Result<[u8; 512], String> {
    if parts.len() > 4 {
        return Err("fdisk: an MBR holds four partitions".into());
    }
    let mut sector = [0u8; 512];
    for (i, part) in parts.iter().enumerate() {
        let at = 446 + i * 16;
        if part.start > u64::from(u32::MAX) || part.sectors > u64::from(u32::MAX) {
            return Err("fdisk: an MBR partition is outside 32 bits".into());
        }
        sector[at] = if part.boot { 0x80 } else { 0 };
        // CHS is left unset: every current tool uses the LBA fields.
        sector[at + 1..at + 4].fill(0xfe);
        sector[at + 4] = part.kind;
        sector[at + 5..at + 8].fill(0xfe);
        sector[at + 8..at + 12].copy_from_slice(&(part.start as u32).to_le_bytes());
        sector[at + 12..at + 16].copy_from_slice(&(part.sectors as u32).to_le_bytes());
    }
    sector[510] = 0x55;
    sector[511] = 0xaa;
    Ok(sector)
}

/// One GPT entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GptPartition {
    pub type_guid: [u8; 16],
    pub unique_guid: [u8; 16],
    pub first: u64,
    pub last: u64,
    pub name: String,
}

/// A GPT image: header and entries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gpt {
    pub disk_guid: [u8; 16],
    pub first_usable: u64,
    pub last_usable: u64,
    pub parts: Vec<GptPartition>,
}

const GPT_SIG: &[u8; 8] = b"EFI PART";

impl Gpt {
    /// Read a GPT from at least the first four sectors.
    pub fn read(image: &[u8]) -> Result<Gpt, String> {
        if image.len() < 512 * 3 || &image[512..520] != GPT_SIG {
            return Err("fdisk: no GPT header".into());
        }
        let header = &image[512..1024];
        let size = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
        if !(92..=512).contains(&size) {
            return Err("fdisk: bad GPT header size".into());
        }
        let want = u32::from_le_bytes(header[16..20].try_into().unwrap());
        let mut zeroed = header[..size].to_vec();
        zeroed[16..20].fill(0);
        if crc32(&zeroed) != want {
            return Err("fdisk: GPT header CRC mismatch".into());
        }
        let entries_lba = u64::from_le_bytes(header[72..80].try_into().unwrap());
        let count = u32::from_le_bytes(header[80..84].try_into().unwrap()) as usize;
        let entry_size = u32::from_le_bytes(header[84..88].try_into().unwrap()) as usize;
        if count > 1024 || entry_size < 128 || entry_size > 4096 {
            return Err("fdisk: implausible GPT entry table".into());
        }
        let total_size = count.checked_mul(entry_size).ok_or("fdisk: GPT entry table overflow")?;
        let start = usize::try_from(entries_lba)
            .ok()
            .and_then(|lba| lba.checked_mul(512))
            .ok_or("fdisk: GPT entries LBA overflow")?;
        let end = start.checked_add(total_size).ok_or("fdisk: GPT entry table overflow")?;
        let table = image.get(start..end).ok_or("fdisk: truncated GPT")?;
        let mut parts = Vec::new();
        for i in 0..count {
            let entry = &table[i * entry_size..(i + 1) * entry_size];
            if entry[..16].iter().all(|&b| b == 0) {
                continue;
            }
            let mut type_guid = [0u8; 16];
            type_guid.copy_from_slice(&entry[..16]);
            let mut unique_guid = [0u8; 16];
            unique_guid.copy_from_slice(&entry[16..32]);
            let first = u64::from_le_bytes(entry[32..40].try_into().unwrap());
            let last = u64::from_le_bytes(entry[40..48].try_into().unwrap());
            let mut name = String::new();
            for pair in entry[56..128].chunks_exact(2) {
                let code = u16::from_le_bytes([pair[0], pair[1]]);
                if code == 0 {
                    break;
                }
                name.push(char::from_u32(u32::from(code)).unwrap_or('?'));
            }
            parts.push(GptPartition { type_guid, unique_guid, first, last, name });
        }
        let mut disk_guid = [0u8; 16];
        disk_guid.copy_from_slice(&header[56..72]);
        Ok(Gpt {
            disk_guid,
            first_usable: u64::from_le_bytes(header[40..48].try_into().unwrap()),
            last_usable: u64::from_le_bytes(header[48..56].try_into().unwrap()),
            parts,
        })
    }

    /// Write a GPT image of `sectors` 512-byte sectors: a protective MBR,
    /// the header, a 128-entry table and the backup header.
    pub fn write(&self, sectors: u64) -> Result<Vec<u8>, String> {
        if sectors < 8 {
            return Err("fdisk: a GPT disk needs at least eight sectors".into());
        }
        let mut image = vec![0u8; (sectors * 512) as usize];
        let protective = write_mbr(&[Partition {
            boot: false,
            kind: 0xee,
            start: 1,
            sectors: sectors.saturating_sub(1).min(u64::from(u32::MAX)),
        }])?;
        image[..512].copy_from_slice(&protective);
        let table_sectors: u64 = (128u64 * 128).div_ceil(512);
        let first_usable: u64 = 2 + table_sectors;
        let last_usable: u64 = sectors - 2 - table_sectors;
        let write_header = |image: &mut Vec<u8>, at: u64, entries_lba: u64, backup: u64| {
            let mut header = vec![0u8; 512];
            header[..8].copy_from_slice(GPT_SIG);
            header[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
            header[12..16].copy_from_slice(&92u32.to_le_bytes());
            header[24..32].copy_from_slice(&at.to_le_bytes());
            header[32..40].copy_from_slice(&backup.to_le_bytes());
            header[40..48].copy_from_slice(&first_usable.to_le_bytes());
            header[48..56].copy_from_slice(&last_usable.to_le_bytes());
            header[56..72].copy_from_slice(&self.disk_guid);
            header[72..80].copy_from_slice(&entries_lba.to_le_bytes());
            header[80..84].copy_from_slice(&128u32.to_le_bytes());
            header[84..88].copy_from_slice(&128u32.to_le_bytes());
            let crc = crc32(&header[..92]);
            header[16..20].copy_from_slice(&crc.to_le_bytes());
            let offset = at as usize * 512;
            image[offset..offset + 512].copy_from_slice(&header);
        };
        let mut table = vec![0u8; 128 * 128];
        for (i, part) in self.parts.iter().take(128).enumerate() {
            let at = i * 128;
            table[at..at + 16].copy_from_slice(&part.type_guid);
            table[at + 16..at + 32].copy_from_slice(&part.unique_guid);
            table[at + 32..at + 40].copy_from_slice(&part.first.to_le_bytes());
            table[at + 40..at + 48].copy_from_slice(&part.last.to_le_bytes());
            for (j, code) in part.name.encode_utf16().take(36).enumerate() {
                table[at + 56 + j * 2..at + 58 + j * 2].copy_from_slice(&code.to_le_bytes());
            }
        }
        let primary = 2usize * 512;
        image[primary..primary + table.len()].copy_from_slice(&table);
        let backup_table = (sectors - 1 - table_sectors) as usize * 512;
        image[backup_table..backup_table + table.len()].copy_from_slice(&table);
        write_header(&mut image, 1, 2, sectors - 1);
        write_header(&mut image, sectors - 1, sectors - 1 - table_sectors, 1);
        Ok(image)
    }
}

