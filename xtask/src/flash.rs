//! Smart 2-partition MBR + Venti/Fossil sparse disk writer.
//!
//! Because Venti tags locate payloads relative to their 64 KiB super-block and
//! replay never reads past `next_block`, a compact Nix-cached Fossil `root.img`
//! can be retargeted on the fly to any larger partition capacity (e.g. a 32 GB
//! SD card or 1 TB NVMe) by re-encoding only the 4 KiB header and streaming
//! only the `0..next_block` tag slabs and data super-blocks.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use venti::format::{Geometry, HEADER_REGION, HEADER_SIZE, Header};
use venti::tag::{BLOCK_SIZE, TAG_SLAB_SIZE};

use crate::Result;

pub const SECTOR_SIZE: u64 = 512;
pub const ALIGN_SECTORS: u64 = 2048; // 1 MiB
pub const MBR_TYPE_FAT32_LBA: u8 = 0x0C;
pub const MBR_TYPE_PLAN9: u8 = 0x39;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlashStats {
    pub p1_start_lba: u64,
    pub p1_sectors: u64,
    pub p2_start_lba: u64,
    pub p2_sectors: u64,
    pub next_block: u64,
    pub old_block_count: u64,
    pub new_block_count: u64,
    pub new_arena_start: u64,
    pub bytes_written: u64,
    pub disk_bytes: u64,
}

fn align_up(value: u64, align: u64) -> u64 {
    debug_assert!(align > 0);
    value.div_ceil(align) * align
}

fn encode_mbr_entry(active: bool, ptype: u8, start_lba: u32, sectors: u32) -> [u8; 16] {
    let mut e = [0u8; 16];
    e[0] = if active { 0x80 } else { 0x00 };
    // LBA-only CHS sentinel bytes.
    e[1] = 0xFE;
    e[2] = 0xFF;
    e[3] = 0xFF;
    e[4] = ptype;
    e[5] = 0xFE;
    e[6] = 0xFF;
    e[7] = 0xFF;
    e[8..12].copy_from_slice(&start_lba.to_le_bytes());
    e[12..16].copy_from_slice(&sectors.to_le_bytes());
    e
}

/// Build a 512-byte MBR with Partition 1 (FAT32 LBA, bootable) and Partition 2 (Plan 9 Fossil).
pub fn build_mbr(p1_start: u64, p1_sectors: u64, p2_start: u64, p2_sectors: u64) -> Result<[u8; 512]> {
    let p1_s = u32::try_from(p1_start).map_err(|_| "flash: p1 start exceeds MBR 32-bit LBA")?;
    let p1_n = u32::try_from(p1_sectors).map_err(|_| "flash: p1 length exceeds MBR 32-bit LBA")?;
    let p2_s = u32::try_from(p2_start).map_err(|_| "flash: p2 start exceeds MBR 32-bit LBA")?;
    let p2_n = u32::try_from(p2_sectors).map_err(|_| "flash: p2 length exceeds MBR 32-bit LBA")?;

    let mut mbr = [0u8; 512];
    mbr[446..462].copy_from_slice(&encode_mbr_entry(true, MBR_TYPE_FAT32_LBA, p1_s, p1_n));
    mbr[462..478].copy_from_slice(&encode_mbr_entry(false, MBR_TYPE_PLAN9, p2_s, p2_n));
    mbr[510] = 0x55;
    mbr[511] = 0xAA;
    Ok(mbr)
}

fn copy_exact_chunked<R: Read, W: Write>(src: &mut R, dst: &mut W, mut remaining: u64) -> Result<u64> {
    let mut buf = vec![0u8; 1024 * 1024]; // 1 MiB aligned transfer chunks
    let mut total = 0u64;
    while remaining > 0 {
        let want = usize::try_from(remaining.min(buf.len() as u64)).unwrap_or(buf.len());
        src.read_exact(&mut buf[..want])?;
        dst.write_all(&buf[..want])?;
        remaining -= want as u64;
        total += want as u64;
    }
    Ok(total)
}

/// Retarget a Venti/Fossil image onto `dst` starting at `dst_offset` for a
/// partition of `target_part_bytes`, copying only the header region, used tag
/// slabs (`0..next_block`), and used data super-blocks (`0..next_block`).
pub fn retarget_venti<R: Read + Seek, W: Write + Seek>(
    src: &mut R,
    dst: &mut W,
    dst_offset: u64,
    target_part_bytes: u64,
) -> Result<(Header, u64)> {
    src.seek(SeekFrom::Start(0))?;
    let mut raw_hdr = [0u8; HEADER_SIZE];
    src.read_exact(&mut raw_hdr)?;
    let old_hdr = Header::decode(&raw_hdr)
        .map_err(|e| format!("flash: invalid Venti/Fossil source header: {e:?}"))?;

    let new_geom = Geometry::new(target_part_bytes, old_hdr.geometry.arena_shift)
        .map_err(|e| format!("flash: target partition geometry invalid: {e:?}"))?;
    if old_hdr.next_block > new_geom.block_count {
        return Err(format!(
            "flash: target partition ({} blocks) is smaller than used blocks ({})",
            new_geom.block_count, old_hdr.next_block
        )
        .into());
    }

    let new_hdr = Header {
        geometry: new_geom,
        next_block: old_hdr.next_block,
        user_root: old_hdr.user_root,
        aux_root: old_hdr.aux_root,
        checksum: [0; 32],
    };

    // 1. Write 64 KiB header region (4 KiB encoded header + 60 KiB zeros).
    let mut hdr_region = vec![0u8; HEADER_REGION as usize];
    let mut encoded = [0u8; HEADER_SIZE];
    new_hdr.encode(&mut encoded);
    hdr_region[..HEADER_SIZE].copy_from_slice(&encoded);
    dst.seek(SeekFrom::Start(dst_offset))?;
    dst.write_all(&hdr_region)?;
    let mut written = HEADER_REGION;

    // 2. Copy used tag slabs (0..next_block), padded to 4 KiB for 4K-native raw disks.
    let used_tag_bytes = old_hdr
        .next_block
        .checked_mul(TAG_SLAB_SIZE as u64)
        .ok_or("flash: tag size overflow")?;
    if used_tag_bytes > 0 {
        src.seek(SeekFrom::Start(old_hdr.geometry.tag_start))?;
        dst.seek(SeekFrom::Start(dst_offset + new_geom.tag_start))?;
        written += copy_exact_chunked(src, dst, used_tag_bytes)?;
        let pad = (4096 - (used_tag_bytes % 4096)) % 4096;
        if pad > 0 && new_geom.tag_start + used_tag_bytes + pad <= new_geom.arena_start {
            let zeros = [0u8; 4096];
            dst.write_all(&zeros[..pad as usize])?;
            written += pad;
        }
    }

    // 3. Copy used data super-blocks (0..next_block) directly to new_arena_start.
    let used_data_bytes = old_hdr
        .next_block
        .checked_mul(BLOCK_SIZE as u64)
        .ok_or("flash: data size overflow")?;
    if used_data_bytes > 0 {
        src.seek(SeekFrom::Start(old_hdr.geometry.arena_start))?;
        dst.seek(SeekFrom::Start(dst_offset + new_geom.arena_start))?;
        written += copy_exact_chunked(src, dst, used_data_bytes)?;
    }

    Ok((new_hdr, written))
}

/// Write a complete 2-partition MBR image or raw block device from a FAT32
/// boot partition image and a Venti/Fossil root image.
pub fn flash_two_partition_disk(
    boot_fat_path: &Path,
    fossil_root_path: &Path,
    output_path: &Path,
    explicit_disk_bytes: Option<u64>,
) -> Result<FlashStats> {
    let mut boot_file = File::open(boot_fat_path)
        .map_err(|e| format!("flash: open boot fat {}: {e}", boot_fat_path.display()))?;
    let boot_bytes = boot_file.metadata()?.len();
    if boot_bytes == 0 || !boot_bytes.is_multiple_of(SECTOR_SIZE) {
        return Err(format!("flash: boot fat size {boot_bytes} must be a non-zero multiple of 512").into());
    }
    let p1_start_lba = ALIGN_SECTORS;
    let p1_sectors = boot_bytes / SECTOR_SIZE;
    let p2_start_lba = align_up(p1_start_lba + p1_sectors, ALIGN_SECTORS);
    let p2_start_bytes = p2_start_lba * SECTOR_SIZE;

    let mut fossil_file = File::open(fossil_root_path)
        .map_err(|e| format!("flash: open fossil root {}: {e}", fossil_root_path.display()))?;
    let fossil_file_bytes = fossil_file.metadata()?.len();
    let mut raw_hdr = [0u8; HEADER_SIZE];
    fossil_file.read_exact(&mut raw_hdr)?;
    let old_hdr = Header::decode(&raw_hdr)
        .map_err(|e| format!("flash: invalid source Fossil image: {e:?}"))?;

    let is_existing_non_regular = output_path
        .metadata()
        .map(|m| !m.file_type().is_file())
        .unwrap_or(false);

    let mut out_file = if is_existing_non_regular {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(output_path)
            .map_err(|e| format!("flash: open device {}: {e}", output_path.display()))?
    } else {
        if let Some(parent) = output_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(output_path)
            .map_err(|e| format!("flash: create {}: {e}", output_path.display()))?
    };

    let disk_bytes = match explicit_disk_bytes {
        Some(n) => n,
        None if is_existing_non_regular => {
            let detected = out_file.seek(SeekFrom::End(0)).unwrap_or(0);
            if detected == 0 {
                return Err(
                    "flash: could not detect raw device size; pass --disk-bytes <bytes>".into(),
                );
            }
            detected
        }
        None => p2_start_bytes + align_up(fossil_file_bytes, 1024 * 1024),
    };

    let total_sectors = disk_bytes / SECTOR_SIZE;
    if total_sectors <= p2_start_lba {
        return Err(format!(
            "flash: disk ({disk_bytes} bytes) too small for boot partition ending at sector {p2_start_lba}"
        )
        .into());
    }
    let p2_sectors = total_sectors - p2_start_lba;
    let p2_bytes = p2_sectors * SECTOR_SIZE;

    // 1. Write MBR at sector 0.
    let mbr = build_mbr(p1_start_lba, p1_sectors, p2_start_lba, p2_sectors)?;
    out_file.seek(SeekFrom::Start(0))?;
    out_file.write_all(&mbr)?;
    let mut bytes_written = SECTOR_SIZE;

    // 2. Write FAT32 boot partition at sector 2048.
    boot_file.seek(SeekFrom::Start(0))?;
    out_file.seek(SeekFrom::Start(p1_start_lba * SECTOR_SIZE))?;
    bytes_written += copy_exact_chunked(&mut boot_file, &mut out_file, boot_bytes)?;

    // 3. Stream retargeted Venti/Fossil partition at p2_start_lba.
    let (new_hdr, venti_written) =
        retarget_venti(&mut fossil_file, &mut out_file, p2_start_bytes, p2_bytes)?;
    bytes_written += venti_written;

    // Ensure regular file length reflects the declared disk_bytes only when compact
    // (or sparse when --disk-bytes was explicitly requested).
    if !is_existing_non_regular {
        let min_len = p2_start_bytes
            + new_hdr.geometry.arena_start
            + new_hdr.next_block * BLOCK_SIZE as u64;
        out_file.set_len(disk_bytes.max(min_len))?;
    }
    out_file.sync_all()?;

    Ok(FlashStats {
        p1_start_lba,
        p1_sectors,
        p2_start_lba,
        p2_sectors,
        next_block: new_hdr.next_block,
        old_block_count: old_hdr.geometry.block_count,
        new_block_count: new_hdr.geometry.block_count,
        new_arena_start: new_hdr.geometry.arena_start,
        bytes_written,
        disk_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fossil::fs::{Fs, FsOptions};
    use std::collections::BTreeMap;
    use std::io::Cursor;
    use venti::blockdev::{BlockDevice, DevError};

    /// Sparse in-memory 4 KiB-paged BlockDevice so we can test a real 32 GiB
    /// retargeted Venti/Fossil filesystem in RAM without allocating 32 GiB.
    struct SparseDevice {
        size: u64,
        pages: BTreeMap<u64, [u8; 4096]>,
        pos: u64,
    }

    impl SparseDevice {
        fn new(size: u64) -> Self {
            Self { size, pages: BTreeMap::new(), pos: 0 }
        }
    }

    impl Read for SparseDevice {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let avail = self.size.saturating_sub(self.pos) as usize;
            let n = buf.len().min(avail);
            for (i, slot) in buf[..n].iter_mut().enumerate() {
                let off = self.pos + i as u64;
                let page = off / 4096;
                let in_page = (off % 4096) as usize;
                *slot = self.pages.get(&page).map_or(0, |p| p[in_page]);
            }
            self.pos += n as u64;
            Ok(n)
        }
    }

    impl Write for SparseDevice {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            for (i, &b) in buf.iter().enumerate() {
                let off = self.pos + i as u64;
                let page = off / 4096;
                let in_page = (off % 4096) as usize;
                self.pages.entry(page).or_insert([0u8; 4096])[in_page] = b;
            }
            self.pos += buf.len() as u64;
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Seek for SparseDevice {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            let next = match pos {
                SeekFrom::Start(n) => n as i128,
                SeekFrom::Current(d) => self.pos as i128 + d as i128,
                SeekFrom::End(d) => self.size as i128 + d as i128,
            };
            if next < 0 {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "negative seek"));
            }
            self.pos = next as u64;
            Ok(self.pos)
        }
    }

    impl BlockDevice for SparseDevice {
        fn size(&self) -> u64 {
            self.size
        }

        fn read_at(&self, offset: u64, buf: &mut [u8]) -> core::result::Result<(), DevError> {
            if offset.checked_add(buf.len() as u64).is_none_or(|e| e > self.size) {
                return Err(DevError::OutOfRange);
            }
            for (i, slot) in buf.iter_mut().enumerate() {
                let off = offset + i as u64;
                let page = off / 4096;
                let in_page = (off % 4096) as usize;
                *slot = self.pages.get(&page).map_or(0, |p| p[in_page]);
            }
            Ok(())
        }

        fn write_at(&mut self, offset: u64, buf: &[u8]) -> core::result::Result<(), DevError> {
            if offset.checked_add(buf.len() as u64).is_none_or(|e| e > self.size) {
                return Err(DevError::OutOfRange);
            }
            for (i, &b) in buf.iter().enumerate() {
                let off = offset + i as u64;
                let page = off / 4096;
                let in_page = (off % 4096) as usize;
                self.pages.entry(page).or_insert([0u8; 4096])[in_page] = b;
            }
            Ok(())
        }

        fn flush(&mut self) -> core::result::Result<(), DevError> {
            Ok(())
        }
    }

    #[test]
    fn retarget_32mib_fossil_to_32gib_preserves_files_and_writes_only_used_blocks() {
        let small_bytes = 32 * 1024 * 1024u64;
        let small_dev = SparseDevice::new(small_bytes);
        let opts = FsOptions::new(64 * 1024 * 1024, 4 * 1024 * 1024);
        let mut fs = Fs::format(small_dev, opts).expect("format small fossil");
        fs.mkdir(b"/cfg").unwrap();
        fs.mkdir(b"/cfg/r9").unwrap();
        fs.create(b"/cfg/r9/configuration.nix").unwrap();
        let cfg = b"{ system.arch = \"arm64\"; }\n";
        fs.write(b"/cfg/r9/configuration.nix", 0, cfg).unwrap();

        let payload: Vec<u8> = (0..180_000usize).map(|i| (i.wrapping_mul(31) & 0xFF) as u8).collect();
        fs.mkdir(b"/bin").unwrap();
        fs.create(b"/bin/sample").unwrap();
        fs.write(b"/bin/sample", 0, &payload).unwrap();
        let small_dev = fs.into_store().into_device();

        // Flatten small_dev into a Cursor for retarget_venti.
        let mut flat = vec![0u8; small_bytes as usize];
        small_dev.read_at(0, &mut flat).unwrap();
        let mut src = Cursor::new(flat);

        // Retarget onto a full 31.87 GiB SD card Partition 2!
        let big_bytes = 31_870 * 1024 * 1024u64;
        let mut big_dev = SparseDevice::new(big_bytes);
        let (new_hdr, written) = retarget_venti(&mut src, &mut big_dev, 0, big_bytes).unwrap();
        assert!(new_hdr.geometry.block_count > 490_000, "full 31.87 GiB geometry");
        assert!(written < 4 * 1024 * 1024, "only used blocks written: {written} bytes");

        // Open the 31.87 GiB Fossil filesystem and verify both files + new writes!
        let mut big_fs = Fs::open(big_dev, opts).expect("open retargeted 31.87 GiB fossil");
        let mut cfg_out = vec![0u8; 1024];
        let n = big_fs.read(b"/cfg/r9/configuration.nix", 0, &mut cfg_out).unwrap();
        assert_eq!(&cfg_out[..n], cfg);
        let mut sample_out = vec![0u8; payload.len() + 64];
        let n = big_fs.read(b"/bin/sample", 0, &mut sample_out).unwrap();
        assert_eq!(&sample_out[..n], payload.as_slice());
        big_fs.create(b"/after-grow").unwrap();
        big_fs.write(b"/after-grow", 0, b"ok").unwrap();
        let mut grow_out = [0u8; 16];
        let n = big_fs.read(b"/after-grow", 0, &mut grow_out).unwrap();
        assert_eq!(&grow_out[..n], b"ok");
    }

    #[test]
    fn build_mbr_sets_fat32_and_plan9_entries() {
        let mbr = build_mbr(2048, 262_144, 264_192, 62_257_152).unwrap();
        assert_eq!(&mbr[510..512], &[0x55, 0xAA]);
        assert_eq!(mbr[446], 0x80);
        assert_eq!(mbr[446 + 4], MBR_TYPE_FAT32_LBA);
        assert_eq!(u32::from_le_bytes(mbr[446 + 8..446 + 12].try_into().unwrap()), 2048);
        assert_eq!(u32::from_le_bytes(mbr[446 + 12..446 + 16].try_into().unwrap()), 262_144);
        assert_eq!(mbr[462 + 4], MBR_TYPE_PLAN9);
        assert_eq!(u32::from_le_bytes(mbr[462 + 8..462 + 12].try_into().unwrap()), 264_192);
        assert_eq!(u32::from_le_bytes(mbr[462 + 12..462 + 16].try_into().unwrap()), 62_257_152);
    }
}
