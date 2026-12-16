//! `fstools` — Harvey's disk, file-system and replication tools in one
//! multi-call binary.
//!
//! As `dossrv`, `fdisk`, `mk9660`… (the name the program was run under) it
//! is that tool; as `fstools <tool> …` it names the tool first.  `-l` lists
//! the names it answers to.

#![forbid(unsafe_code)]

pub mod archfs;
pub mod cli;
pub use cli::run;
pub mod crc;
pub mod device;
pub mod ext2;
pub mod history;
pub mod lnfs;
pub mod mkfs;
pub mod replica;
pub mod srvfs;
pub mod stub;
pub mod wikifs;
pub mod fat;
pub mod fdisk;
pub mod iso9660;
pub mod partfs;
pub mod pipefs;
pub mod prep;

/// The tools this binary answers to.
pub const TOOLS: &[&str] = &[
    "fdisk", "prep", "partfs", "mbr", "format", "mkfs", "mkext", "exsort", "dump9660",
    "mk9660", "9660srv", "dossrv", "ext2srv", "srvfs", "pipefile", "archfs", "lnfs",
    "unlnfs", "wikifs", "history", "cdfs", "cfs", "cifs", "aquarela", "cwfs", "fscfs",
    "ramcfs", "ratfs", "srvold9p", "9nfs", "nfs", "applychanges", "applylog", "compactdb",
    "updatedb",
];

/// The names the boot images gave Harvey's tools: `hexportfs` is the
/// images' helper name for exportfs, and a leading `h` is their
/// convention for every other tool.
pub const IMAGE_ALIASES: &[(&str, &str)] = &[("hexportfs", "exportfs")];

/// The tool `name` runs: itself when it is one, an image alias, or any
/// `h<tool>` the images stage (`hfdisk`, `hprep`, …).
pub fn canonical(name: &str) -> Option<&str> {
    if TOOLS.contains(&name) {
        return Some(name);
    }
    if let Some((_, tool)) = IMAGE_ALIASES.iter().find(|(alias, _)| *alias == name) {
        return Some(tool);
    }
    name.strip_prefix('h').filter(|tool| TOOLS.contains(tool))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_images_h_prefixed_names_are_aliases() {
        assert_eq!(canonical("fdisk"), Some("fdisk"));
        assert_eq!(canonical("hfdisk"), Some("fdisk"));
        assert_eq!(canonical("hprep"), Some("prep"));
        assert_eq!(canonical("hexportfs"), Some("exportfs"));
        assert_eq!(canonical("hnotatool"), None);
        for (alias, _) in IMAGE_ALIASES {
            assert!(!TOOLS.contains(alias), "{alias} is a tool of its own");
        }
        assert!(!TOOLS.contains(&"exportfs"));
    }

    #[test]
    fn ext2_inode_zero_no_panic() {
        let mut fs_data = vec![0u8; 1024 * 1024];
        // Valid ext2 superblock
        fs_data[1024 + 56..1024 + 58].copy_from_slice(&0xef53u16.to_le_bytes()); // magic
        fs_data[1024 + 4..1024 + 8].copy_from_slice(&1024u32.to_le_bytes()); // blocks
        fs_data[1024 + 24..1024 + 28].copy_from_slice(&0u32.to_le_bytes()); // block size (0 => 1024)
        fs_data[1024 + 32..1024 + 36].copy_from_slice(&1024u32.to_le_bytes()); // blocks per group
        fs_data[1024 + 40..1024 + 44].copy_from_slice(&1024u32.to_le_bytes()); // inodes per group
        // Block group descriptor at block 2 (offset 2048)
        fs_data[2048..2048 + 4].copy_from_slice(&3u32.to_le_bytes()); // block bitmap
        fs_data[2048 + 4..2048 + 8].copy_from_slice(&4u32.to_le_bytes()); // inode bitmap
        fs_data[2048 + 8..2048 + 12].copy_from_slice(&5u32.to_le_bytes()); // inode table
        let fs = ext2::Ext2Fs::open(fs_data).unwrap();
        assert!(fs.inode(0).is_err());
    }

    #[test]
    fn iso9660_short_nm_record_no_panic() {
        let mut rec = vec![0u8; 60];
        rec[0] = 60; // record length
        rec[25] = 0; // regular file
        rec[32] = 1; // name len
        rec[33] = b'a'; // raw name
        // Rock Ridge NM entry with len = 4 (at bytes 34..38)
        rec[34] = b'N';
        rec[35] = b'M';
        rec[36] = 4; // len = 4, but NM needs at least 5 bytes
        rec[37] = 0; // flags
        let _ = iso9660::parse_record_test(&rec);
    }

    #[test]
    fn fdisk_gpt_overflow_no_panic() {
        let mut img = vec![0u8; 512 * 4];
        img[512..520].copy_from_slice(b"EFI PART");
        img[512 + 12..512 + 16].copy_from_slice(&92u32.to_le_bytes()); // header size
        // extreme entries LBA
        img[512 + 72..512 + 80].copy_from_slice(&u64::MAX.to_le_bytes());
        img[512 + 80..512 + 84].copy_from_slice(&1000u32.to_le_bytes());
        img[512 + 84..512 + 88].copy_from_slice(&512u32.to_le_bytes());
        let mut zeroed = img[512..512 + 92].to_vec();
        zeroed[16..20].fill(0);
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(&zeroed);
        let want = hasher.finalize();
        img[512 + 16..512 + 20].copy_from_slice(&want.to_le_bytes());
        assert!(fdisk::Gpt::read(&img).is_err());
    }
}
