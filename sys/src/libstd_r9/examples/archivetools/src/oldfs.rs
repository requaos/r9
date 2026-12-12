//! The pre-BSD Unix file systems `tapefs` mounts: v6, V10 and 32V.
//!
//! All three put the superblock in block 1, an inode table after it, and
//! 16-byte directory records of an inode number and a 14-byte name.  They
//! differ in block size, inode size and address width:
//!
//! * v6 — 512-byte blocks, 32-byte inodes, 16-bit addresses, root inode 1.
//! * V10 — 4096-byte blocks, 64-byte inodes, 24-bit addresses, root 2.
//! * 32V — 512-byte blocks, 64-byte inodes, 24-bit addresses, root 2.

use crate::tar::{Entry, Kind};

#[derive(Clone, Copy)]
pub enum Format {
    V6,
    V10,
    V32,
}

#[derive(Clone, Copy)]
struct Layout {
    block: usize,
    inode_block: usize,
    inode_size: usize,
    root: u32,
    addr_width: usize,
    addrs: usize,
    direct: usize,
    dir_mode: u16,
    reg_mode: u16,
    small_size: bool,
}

impl Format {
    fn layout(self) -> Layout {
        match self {
            Format::V6 => Layout {
                block: 512,
                inode_block: 2,
                inode_size: 32,
                root: 1,
                addr_width: 2,
                addrs: 8,
                direct: 8,
                dir_mode: 0o140000,
                reg_mode: 0o100000,
                small_size: true,
            },
            Format::V10 => Layout {
                block: 4096,
                inode_block: 2,
                inode_size: 64,
                root: 2,
                addr_width: 3,
                addrs: 13,
                direct: 10,
                dir_mode: 0o040000,
                reg_mode: 0o100000,
                small_size: false,
            },
            Format::V32 => Layout {
                block: 512,
                inode_block: 2,
                inode_size: 64,
                root: 2,
                addr_width: 3,
                addrs: 13,
                direct: 10,
                dir_mode: 0o040000,
                reg_mode: 0o100000,
                small_size: false,
            },
        }
    }
}

/// Read the whole tree of a Unix image as archive entries.
pub fn entries(format: Format, image: &[u8]) -> Result<Vec<Entry>, String> {
    let layout = format.layout();
    let fs = OldFs { image, layout };
    let mut out = Vec::new();
    fs.walk(layout.root, "", 0, &mut out)?;
    Ok(out)
}

struct OldFs<'a> {
    image: &'a [u8],
    layout: Layout,
}

struct Inode {
    mode: u16,
    size: u64,
    addrs: Vec<u32>,
    mtime: u32,
}

impl OldFs<'_> {
    fn inode(&self, number: u32) -> Result<Inode, String> {
        if number == 0 {
            return Err("oldfs: inode 0".into());
        }
        let l = &self.layout;
        let per_block = l.block / l.inode_size;
        let block = l.inode_block + (number as usize - 1) / per_block;
        let offset = block * l.block + (number as usize - 1) % per_block * l.inode_size;
        let raw = self
            .image
            .get(offset..offset + l.inode_size)
            .ok_or_else(|| "oldfs: truncated inode".to_string())?;
        let mode = u16::from_le_bytes([raw[0], raw[1]]);
        let size = if l.small_size {
            (u64::from(raw[4]) << 16) | u64::from(u16::from_le_bytes([raw[5], raw[6]]))
        } else {
            u64::from(u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]))
        };
        let addr_at = if l.small_size { 8 } else { 12 };
        let mut addrs = Vec::with_capacity(l.addrs);
        for i in 0..l.addrs {
            let at = addr_at + i * l.addr_width;
            let mut value = 0u32;
            for (byte, &b) in raw[at..at + l.addr_width].iter().enumerate() {
                value |= u32::from(b) << (8 * byte);
            }
            addrs.push(value);
        }
        let time_at = if l.small_size { 28 } else { 56 };
        let mtime = if time_at + 4 <= raw.len() {
            u32::from_le_bytes(raw[time_at..time_at + 4].try_into().unwrap())
        } else {
            0
        };
        Ok(Inode { mode, size, addrs, mtime })
    }

    fn block_address(&self, inode: &Inode, index: usize) -> Option<usize> {
        let l = &self.layout;
        if index < l.direct {
            return Some(inode.addrs[index] as usize);
        }
        let per = l.block / l.addr_width;
        let indirect = index - l.direct;
        let table_block = *inode.addrs.get(l.direct)? as usize;
        if table_block == 0 || indirect >= per {
            return None;
        }
        let at = table_block * l.block + indirect * l.addr_width;
        let raw = self.image.get(at..at + l.addr_width)?;
        let mut value = 0u32;
        for (byte, &b) in raw.iter().enumerate() {
            value |= u32::from(b) << (8 * byte);
        }
        Some(value as usize)
    }

    fn read(&self, inode: &Inode) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(inode.size as usize);
        let blocks = (inode.size as usize).div_ceil(self.layout.block);
        for index in 0..blocks {
            let at = self.block_address(inode, index).unwrap_or(0) * self.layout.block;
            let mut chunk = vec![0u8; self.layout.block];
            if at != 0
                && let Some(data) = self.image.get(at..at + self.layout.block)
            {
                chunk.copy_from_slice(data);
            }
            out.extend_from_slice(&chunk);
        }
        out.truncate(inode.size as usize);
        Ok(out)
    }

    fn walk(&self, number: u32, path: &str, depth: usize, out: &mut Vec<Entry>) -> Result<(), String> {
        if depth > 64 {
            return Err("oldfs: directory loop".into());
        }
        let inode = self.inode(number)?;
        let data = self.read(&inode)?;
        for record in data.chunks_exact(16) {
            let child = u32::from(u16::from_le_bytes([record[0], record[1]]));
            if child == 0 {
                continue;
            }
            let name = record[2..16]
                .split(|&b| b == 0)
                .next()
                .unwrap_or(&[])
                .to_vec();
            if name.is_empty() || name == b"." || name == b".." {
                continue;
            }
            let name = String::from_utf8_lossy(&name).into_owned();
            let child_path = if path.is_empty() { name.clone() } else { format!("{path}/{name}") };
            let child_inode = self.inode(child)?;
            let mode = child_inode.mode;
            let kind = if mode & 0o170000 == self.layout.dir_mode {
                Kind::Dir
            } else if mode & 0o170000 == self.layout.reg_mode {
                Kind::File
            } else {
                continue;
            };
            let body = if kind == Kind::File { self.read(&child_inode)? } else { Vec::new() };
            out.push(Entry {
                path: child_path.clone(),
                mode: u32::from(mode & 0o777),
                mtime: u64::from(child_inode.mtime),
                kind,
                data: body,
                ..Entry::default()
            });
            if kind == Kind::Dir {
                self.walk(child, &child_path, depth + 1, out)?;
            }
        }
        Ok(())
    }
}
