//! ext2 — the second extended file system: a formatter, a read/write file
//! system and `ext2srv`'s 9P handler.
//!
//! This is a one-group image with 1 KiB blocks, 128-byte inodes and the
//! usual superblock, group descriptor, bitmaps and inode table.  File data
//! uses the twelve direct block pointers and the single indirect block;
//! double and triple indirect blocks are refused, as is a directory larger
//! than one block (a port limitation, named here rather than silently
//! ignored).

use r9_9p::{DMDIR, Fid, Handler, Qid, Result, Stat};

const BLOCK: usize = 1024;
const INODE_SIZE: usize = 128;
const INODES: usize = 64;
const INODES_PER_GROUP: usize = INODES;
const BLOCKS_PER_GROUP: usize = 8192;
const ROOT_INO: u32 = 2;
const FIRST_INO: u32 = 11;
const MAGIC: u16 = 0xef53;

/// Format a zeroed image of `total_blocks` 1 KiB blocks.
pub fn format(total_blocks: usize) -> Result<Vec<u8>, String> {
    if total_blocks < 32 {
        return Err("ext2: image is too small".into());
    }
    let inode_table_blocks = INODES * INODE_SIZE / BLOCK;
    let first_data = 1 + 1 + 1 + 1 + inode_table_blocks;
    if first_data + 2 > total_blocks {
        return Err("ext2: image is too small for the tables".into());
    }
    let mut image = vec![0u8; total_blocks * BLOCK];
    let sb = &mut image[BLOCK..BLOCK + 1024];
    sb[0..4].copy_from_slice(&(INODES as u32).to_le_bytes());
    sb[4..8].copy_from_slice(&(total_blocks as u32).to_le_bytes());
    sb[8..12].copy_from_slice(&0u32.to_le_bytes());
    sb[12..16].copy_from_slice(&((total_blocks - first_data - 1) as u32).to_le_bytes());
    sb[16..20].copy_from_slice(&((INODES - 10) as u32).to_le_bytes());
    sb[20..24].copy_from_slice(&1u32.to_le_bytes());
    sb[24..28].copy_from_slice(&0u32.to_le_bytes());
    sb[28..32].copy_from_slice(&0u32.to_le_bytes());
    sb[32..36].copy_from_slice(&(BLOCKS_PER_GROUP as u32).to_le_bytes());
    sb[36..40].copy_from_slice(&(BLOCKS_PER_GROUP as u32).to_le_bytes());
    sb[40..44].copy_from_slice(&(INODES_PER_GROUP as u32).to_le_bytes());
    sb[44..48].copy_from_slice(&0u32.to_le_bytes());
    sb[48..52].copy_from_slice(&0u32.to_le_bytes());
    sb[52..54].copy_from_slice(&0u16.to_le_bytes());
    sb[54..56].copy_from_slice(&0xffffu16.to_le_bytes());
    sb[56..58].copy_from_slice(&MAGIC.to_le_bytes());
    sb[58..60].copy_from_slice(&1u16.to_le_bytes());
    sb[60..62].copy_from_slice(&1u16.to_le_bytes());
    sb[62..64].copy_from_slice(&0u16.to_le_bytes());
    sb[64..68].copy_from_slice(&0u32.to_le_bytes());
    sb[68..72].copy_from_slice(&0u32.to_le_bytes());
    sb[72..76].copy_from_slice(&0u32.to_le_bytes());
    sb[76..80].copy_from_slice(&1u32.to_le_bytes());
    sb[80..82].copy_from_slice(&0u16.to_le_bytes());
    sb[82..84].copy_from_slice(&0u16.to_le_bytes());
    sb[84..88].copy_from_slice(&FIRST_INO.to_le_bytes());
    sb[88..90].copy_from_slice(&(INODE_SIZE as u16).to_le_bytes());
    sb[90..92].copy_from_slice(&0u16.to_le_bytes());
    sb[92..96].copy_from_slice(&0u32.to_le_bytes());
    sb[96..100].copy_from_slice(&0u32.to_le_bytes());
    sb[100..104].copy_from_slice(&0u32.to_le_bytes());
    sb[104..120].copy_from_slice(&[0x52; 16]);
    sb[120..136].copy_from_slice(b"r9 ext2         ");
    sb[136..200].fill(0);
    sb[200..204].copy_from_slice(&0u32.to_le_bytes());
    sb[204..208].copy_from_slice(&0u32.to_le_bytes());
    sb[208..212].copy_from_slice(&0u32.to_le_bytes());
    sb[212..216].copy_from_slice(&0u32.to_le_bytes());
    sb[216..220].copy_from_slice(&0u32.to_le_bytes());
    sb[220..224].copy_from_slice(&0x0000_0001u32.to_le_bytes());
    sb[224..226].copy_from_slice(&0u16.to_le_bytes());
    sb[226..228].copy_from_slice(&0u16.to_le_bytes());
    let gd_at = 2 * BLOCK;
    let block_bitmap = 3u32;
    let inode_bitmap = 4u32;
    let inode_table = 5u32;
    image[gd_at..gd_at + 4].copy_from_slice(&block_bitmap.to_le_bytes());
    image[gd_at + 4..gd_at + 8].copy_from_slice(&inode_bitmap.to_le_bytes());
    image[gd_at + 8..gd_at + 12].copy_from_slice(&inode_table.to_le_bytes());
    image[gd_at + 12..gd_at + 14]
        .copy_from_slice(&((total_blocks - first_data - 1) as u16).to_le_bytes());
    image[gd_at + 14..gd_at + 16].copy_from_slice(&((INODES - 10) as u16).to_le_bytes());
    image[gd_at + 16..gd_at + 18].copy_from_slice(&1u16.to_le_bytes());
    // Block bitmap: the boot block, superblock, descriptor and tables.
    for block in 0..first_data {
        set_bit(&mut image[block_bitmap as usize * BLOCK..], block, true);
    }
    // Root directory block.
    set_bit(&mut image[block_bitmap as usize * BLOCK..], first_data, true);
    for ino in 1..FIRST_INO {
        set_bit(&mut image[inode_bitmap as usize * BLOCK..], ino as usize, true);
    }
    set_bit(&mut image[inode_bitmap as usize * BLOCK..], ROOT_INO as usize, true);
    let root = inode_offset(inode_table as usize, ROOT_INO).expect("valid root inode");
    write_inode(&mut image, root, &Inode {
        mode: 0o040755,
        size: BLOCK as u32,
        links: 2,
        blocks: 2,
        block: [first_data as u32, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ..Inode::default()
    });
    let dir = first_data * BLOCK;
    write_dir(&mut image[dir..dir + BLOCK], &[(ROOT_INO, ".", 2), (ROOT_INO, "..", 2)]);
    Ok(image)
}

fn set_bit(bitmap: &mut [u8], bit: usize, value: bool) {
    let byte = bit / 8;
    let mask = 1 << (bit % 8);
    if value {
        bitmap[byte] |= mask;
    } else {
        bitmap[byte] &= !mask;
    }
}

fn get_bit(bitmap: &[u8], bit: usize) -> bool {
    bitmap[bit / 8] & (1 << (bit % 8)) != 0
}

/// Inodes are numbered from one; zero marks an unused directory entry.
fn inode_offset(table_block: usize, ino: u32) -> Result<usize, String> {
    if ino == 0 {
        return Err("ext2: inode 0 is invalid".into());
    }
    let ino_idx = ino as usize - 1;
    let table_off = table_block.checked_mul(BLOCK).ok_or("ext2: table block overflow")?;
    let ino_off = ino_idx.checked_mul(INODE_SIZE).ok_or("ext2: inode index overflow")?;
    table_off.checked_add(ino_off).ok_or_else(|| "ext2: inode offset overflow".into())
}

#[derive(Clone, Debug, Default)]
pub struct Inode {
    mode: u16,
    size: u32,
    links: u16,
    blocks: u32,
    block: [u32; 15],
    mtime: u32,
}

fn read_inode(image: &[u8], table_block: usize, ino: u32) -> Result<Inode, String> {
    let at = inode_offset(table_block, ino)?;
    let raw = image.get(at..at + INODE_SIZE).ok_or("ext2: inode outside the image")?;
    let mut block = [0u32; 15];
    for (i, slot) in block.iter_mut().enumerate() {
        *slot = u32::from_le_bytes(raw[40 + i * 4..44 + i * 4].try_into().unwrap());
    }
    Ok(Inode {
        mode: u16::from_le_bytes([raw[0], raw[1]]),
        size: u32::from_le_bytes(raw[4..8].try_into().unwrap()),
        mtime: u32::from_le_bytes(raw[16..20].try_into().unwrap()),
        links: u16::from_le_bytes([raw[26], raw[27]]),
        blocks: u32::from_le_bytes(raw[28..32].try_into().unwrap()),
        block,
    })
}

fn write_inode(image: &mut [u8], at: usize, inode: &Inode) {
    let raw = &mut image[at..at + INODE_SIZE];
    raw.fill(0);
    raw[0..2].copy_from_slice(&inode.mode.to_le_bytes());
    raw[4..8].copy_from_slice(&inode.size.to_le_bytes());
    raw[8..12].copy_from_slice(&inode.mtime.to_le_bytes());
    raw[12..16].copy_from_slice(&inode.mtime.to_le_bytes());
    raw[16..20].copy_from_slice(&inode.mtime.to_le_bytes());
    raw[26..28].copy_from_slice(&inode.links.to_le_bytes());
    raw[28..32].copy_from_slice(&inode.blocks.to_le_bytes());
    for (i, value) in inode.block.iter().enumerate() {
        raw[40 + i * 4..44 + i * 4].copy_from_slice(&value.to_le_bytes());
    }
}

/// One directory entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub ino: u32,
    pub name: String,
    pub file_type: u8,
}

impl DirEntry {
    pub fn is_dir(&self) -> bool {
        self.file_type == 2
    }
}

fn write_dir(block: &mut [u8], entries: &[(u32, &str, u8)]) {
    block.fill(0);
    let mut at = 0usize;
    for (i, (ino, name, kind)) in entries.iter().enumerate() {
        let len = (8 + name.len()).div_ceil(4) * 4;
        let rec_len = if i + 1 == entries.len() {
            (BLOCK - at) as u16
        } else {
            len as u16
        };
        block[at..at + 4].copy_from_slice(&ino.to_le_bytes());
        block[at + 4..at + 6].copy_from_slice(&rec_len.to_le_bytes());
        block[at + 6] = name.len() as u8;
        block[at + 7] = *kind;
        block[at + 8..at + 8 + name.len()].copy_from_slice(name.as_bytes());
        at += len;
    }
}

/// An opened ext2 image.
pub struct Ext2Fs {
    data: Vec<u8>,
    blocks: usize,
    block_bitmap: usize,
    inode_bitmap: usize,
    inode_table: usize,
}

impl Ext2Fs {
    pub fn open(data: Vec<u8>) -> Result<Ext2Fs, String> {
        if data.len() < 3 * BLOCK {
            return Err("ext2: image is too small".into());
        }
        let sb = &data[BLOCK..BLOCK + 1024];
        if u16::from_le_bytes([sb[56], sb[57]]) != MAGIC {
            return Err("ext2: bad superblock magic".into());
        }
        let blocks = u32::from_le_bytes(sb[4..8].try_into().unwrap()) as usize;
        if data.len() < blocks * BLOCK {
            return Err("ext2: image is shorter than its superblock says".into());
        }
        let gd = 2 * BLOCK;
        let block_bitmap =
            u32::from_le_bytes([data[gd], data[gd + 1], data[gd + 2], data[gd + 3]]) as usize;
        let inode_bitmap = u32::from_le_bytes([
            data[gd + 4],
            data[gd + 5],
            data[gd + 6],
            data[gd + 7],
        ]) as usize;
        let inode_table = u32::from_le_bytes([
            data[gd + 8],
            data[gd + 9],
            data[gd + 10],
            data[gd + 11],
        ]) as usize;
        Ok(Ext2Fs { data, blocks, block_bitmap, inode_bitmap, inode_table })
    }

    pub fn inode(&self, ino: u32) -> Result<Inode, String> {
        read_inode(&self.data, self.inode_table, ino)
    }

    fn put_inode(&mut self, ino: u32, inode: &Inode) {
        if let Ok(at) = inode_offset(self.inode_table, ino) {
            write_inode(&mut self.data, at, inode);
        }
    }

    fn alloc_inode(&mut self) -> Result<u32, String> {
        for ino in FIRST_INO as usize..INODES + 1 {
            if !get_bit(&self.data[self.inode_bitmap * BLOCK..], ino) {
                set_bit(&mut self.data[self.inode_bitmap * BLOCK..], ino, true);
                self.bump_free(-1, 0);
                return Ok(ino as u32);
            }
        }
        Err("ext2: no free inodes".into())
    }

    fn alloc_block(&mut self) -> Result<u32, String> {
        for block in 1..self.blocks {
            if !get_bit(&self.data[self.block_bitmap * BLOCK..], block) {
                set_bit(&mut self.data[self.block_bitmap * BLOCK..], block, true);
                self.data[block * BLOCK..(block + 1) * BLOCK].fill(0);
                self.bump_free(0, -1);
                return Ok(block as u32);
            }
        }
        Err("ext2: no free blocks".into())
    }

    fn bump_free(&mut self, inodes: i16, blocks: i16) {
        let sb = 1024;
        let free_blocks =
            u32::from_le_bytes(self.data[sb + 12..sb + 16].try_into().unwrap()) as i64;
        let free_inodes =
            u32::from_le_bytes(self.data[sb + 16..sb + 20].try_into().unwrap()) as i64;
        self.data[sb + 12..sb + 16]
            .copy_from_slice(&((free_blocks + i64::from(blocks)).max(0) as u32).to_le_bytes());
        self.data[sb + 16..sb + 20]
            .copy_from_slice(&((free_inodes + i64::from(inodes)).max(0) as u32).to_le_bytes());
        let gd = 2 * BLOCK;
        let gfree = u16::from_le_bytes([self.data[gd + 12], self.data[gd + 13]]) as i64;
        self.data[gd + 12..gd + 14]
            .copy_from_slice(&((gfree + i64::from(blocks)).max(0) as u16).to_le_bytes());
        let gfree_i = u16::from_le_bytes([self.data[gd + 14], self.data[gd + 15]]) as i64;
        self.data[gd + 14..gd + 16]
            .copy_from_slice(&((gfree_i + i64::from(inodes)).max(0) as u16).to_le_bytes());
    }

    fn free_blocks_of(&mut self, inode: &Inode) {
        for &block in &inode.block[..12] {
            if block != 0 {
                set_bit(&mut self.data[self.block_bitmap * BLOCK..], block as usize, false);
                self.bump_free(0, 1);
            }
        }
        if inode.block[12] != 0 {
            let table = inode.block[12] as usize * BLOCK;
            for i in 0..BLOCK / 4 {
                let block = u32::from_le_bytes(self.data[table + i * 4..table + i * 4 + 4].try_into().unwrap());
                if block != 0 {
                    set_bit(&mut self.data[self.block_bitmap * BLOCK..], block as usize, false);
                    self.bump_free(0, 1);
                }
            }
            set_bit(&mut self.data[self.block_bitmap * BLOCK..], inode.block[12] as usize, false);
            self.bump_free(0, 1);
        }
    }

    /// A directory's entries.
    pub fn read_dir(&self, ino: u32) -> Result<Vec<DirEntry>, String> {
        let inode = self.inode(ino)?;
        if inode.mode & 0o170000 != 0o040000 {
            return Err("ext2: not a directory".into());
        }
        let mut out = Vec::new();
        for index in 0..(inode.size as usize).div_ceil(BLOCK).min(12) {
            let block = inode.block[index];
            if block == 0 {
                continue;
            }
            let start = (block as usize).checked_mul(BLOCK).ok_or("ext2: block offset overflow")?;
            let end = start.checked_add(BLOCK).ok_or("ext2: block offset overflow")?;
            let bytes = self.data.get(start..end).ok_or("ext2: block outside image")?;
            let mut at = 0usize;
            while at + 8 <= bytes.len() {
                let child = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
                let rec_len = usize::from(u16::from_le_bytes([bytes[at + 4], bytes[at + 5]]));
                let name_len = usize::from(bytes[at + 6]);
                if rec_len < 8 || at + rec_len > bytes.len() || name_len > rec_len - 8 {
                    break;
                }
                if child != 0 {
                    let name = String::from_utf8_lossy(&bytes[at + 8..at + 8 + name_len]).into_owned();
                    if name != "." && name != ".." {
                        out.push(DirEntry { ino: child, name, file_type: bytes[at + 7] });
                    }
                }
                at += rec_len;
            }
        }
        Ok(out)
    }

    pub fn lookup(&self, dir: u32, name: &str) -> Result<Option<DirEntry>, String> {
        Ok(self.read_dir(dir)?.into_iter().find(|entry| entry.name == name))
    }

    fn add_entry(&mut self, dir: u32, name: &str, ino: u32, file_type: u8) -> Result<(), String> {
        let mut inode = self.inode(dir)?;
        let block = if inode.block[0] == 0 {
            let block = self.alloc_block()?;
            inode.block[0] = block;
            inode.size = BLOCK as u32;
            inode.blocks = 2;
            self.put_inode(dir, &inode);
            block
        } else {
            inode.block[0]
        };
        let bytes = &mut self.data[block as usize * BLOCK..(block as usize + 1) * BLOCK];
        let mut at = 0usize;
        while at + 8 <= bytes.len() {
            let rec_len = usize::from(u16::from_le_bytes([bytes[at + 4], bytes[at + 5]]));
            let name_len = usize::from(bytes[at + 6]);
            if rec_len < 8 || at + rec_len > bytes.len() {
                break;
            }
            let used = (8 + name_len).div_ceil(4) * 4;
            let child = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            if child == 0 && rec_len >= (8 + name.len()).div_ceil(4) * 4 {
                let need = (8 + name.len()).div_ceil(4) * 4;
                bytes[at..at + 4].copy_from_slice(&ino.to_le_bytes());
                bytes[at + 4..at + 6].copy_from_slice(&(need as u16).to_le_bytes());
                bytes[at + 6] = name.len() as u8;
                bytes[at + 7] = file_type;
                bytes[at + 8..at + 8 + name.len()].copy_from_slice(name.as_bytes());
                if rec_len > need {
                    let tail = at + need;
                    bytes[tail..tail + 4].fill(0);
                    bytes[tail + 4..tail + 6]
                        .copy_from_slice(&((rec_len - need) as u16).to_le_bytes());
                }
                return Ok(());
            }
            if rec_len >= used + (8 + name.len()).div_ceil(4) * 4 {
                let tail = at + used;
                bytes[at + 4..at + 6].copy_from_slice(&(used as u16).to_le_bytes());
                bytes[tail..tail + 4].copy_from_slice(&ino.to_le_bytes());
                bytes[tail + 4..tail + 6].copy_from_slice(&((rec_len - used) as u16).to_le_bytes());
                bytes[tail + 6] = name.len() as u8;
                bytes[tail + 7] = file_type;
                bytes[tail + 8..tail + 8 + name.len()].copy_from_slice(name.as_bytes());
                return Ok(());
            }
            at += rec_len;
        }
        let _ = block;
        Err("ext2: directory block is full".into())
    }

    /// Create a file or directory.
    pub fn create(&mut self, dir: u32, name: &str, is_dir: bool) -> Result<DirEntry, String> {
        if self.lookup(dir, name)?.is_some() {
            return Err(format!("ext2: {name} already exists"));
        }
        let ino = self.alloc_inode()?;
        let mut inode = Inode {
            mode: if is_dir { 0o040755 } else { 0o100644 },
            mtime: now(),
            links: 1,
            ..Inode::default()
        };
        if is_dir {
            let block = self.alloc_block()?;
            inode.block[0] = block;
            inode.size = BLOCK as u32;
            inode.blocks = 2;
            inode.links = 2;
            write_dir(
                &mut self.data[block as usize * BLOCK..(block as usize + 1) * BLOCK],
                &[(ino, ".", 2), (dir, "..", 2)],
            );
            let mut parent = self.inode(dir)?;
            parent.links += 1;
            self.put_inode(dir, &parent);
        }
        self.put_inode(ino, &inode);
        self.add_entry(dir, name, ino, if is_dir { 2 } else { 1 })?;
        Ok(DirEntry { ino, name: name.into(), file_type: if is_dir { 2 } else { 1 } })
    }

    pub fn read_file(&self, entry: &DirEntry) -> Result<Vec<u8>, String> {
        let inode = self.inode(entry.ino)?;
        if inode.mode & 0o170000 != 0o100000 {
            return Err("ext2: not a regular file".into());
        }
        let mut out = Vec::with_capacity(inode.size as usize);
        let blocks = (inode.size as usize).div_ceil(BLOCK);
        for index in 0..blocks {
            let block = if index < 12 {
                inode.block[index]
            } else {
                let indirect = inode.block[12];
                if indirect == 0 {
                    0
                } else {
                    let at = (indirect as usize)
                        .checked_mul(BLOCK)
                        .and_then(|b| b.checked_add((index - 12) * 4))
                        .ok_or("ext2: indirect block offset overflow")?;
                    let slice = self.data.get(at..at + 4).ok_or("ext2: indirect block outside image")?;
                    u32::from_le_bytes(slice.try_into().unwrap())
                }
            };
            if block == 0 {
                out.resize((index + 1) * BLOCK, 0);
            } else {
                let start = (block as usize).checked_mul(BLOCK).ok_or("ext2: block offset overflow")?;
                let end = start.checked_add(BLOCK).ok_or("ext2: block offset overflow")?;
                let bytes = self.data.get(start..end).ok_or("ext2: block outside image")?;
                out.extend_from_slice(bytes);
            }
        }
        out.truncate(inode.size as usize);
        Ok(out)
    }

    pub fn write_file(&mut self, ino: u32, data: &[u8]) -> Result<(), String> {
        let mut inode = self.inode(ino)?;
        self.free_blocks_of(&inode.clone());
        let blocks = data.len().div_ceil(BLOCK).max(1);
        if blocks > 12 + BLOCK / 4 {
            return Err("ext2: file needs a double indirect block".into());
        }
        let mut allocated = Vec::new();
        for _ in 0..blocks {
            allocated.push(self.alloc_block()?);
        }
        for (i, chunk) in data.chunks(BLOCK).enumerate() {
            let block = allocated[i] as usize;
            self.data[block * BLOCK..block * BLOCK + chunk.len()].copy_from_slice(chunk);
        }
        if data.is_empty() {
            // Keep one zero block out of the file, with size zero.
            for block in allocated {
                set_bit(&mut self.data[self.block_bitmap * BLOCK..], block as usize, false);
                self.bump_free(0, 1);
            }
            inode.block = [0; 15];
        } else if allocated.len() <= 12 {
            inode.block = [0; 15];
            for (i, block) in allocated.iter().enumerate() {
                inode.block[i] = *block;
            }
        } else {
            let indirect = self.alloc_block()?;
            for (i, block) in allocated.iter().enumerate() {
                if i < 12 {
                    inode.block[i] = *block;
                } else {
                    self.data[indirect as usize * BLOCK + (i - 12) * 4..][..4]
                        .copy_from_slice(&block.to_le_bytes());
                }
            }
            inode.block[12] = indirect;
        }
        inode.size = data.len() as u32;
        inode.blocks = inode.size.div_ceil(BLOCK as u32) * 2;
        self.put_inode(ino, &inode);
        Ok(())
    }

    pub fn image(&self) -> &[u8] {
        &self.data
    }

    pub fn into_image(self) -> Vec<u8> {
        self.data
    }
}

fn now() -> u32 {
    1_700_000_000
}

/// The `ext2srv` 9P handler.
pub struct Ext2Srv {
    fs: Ext2Fs,
}

#[derive(Clone, Debug)]
pub struct Ext2Aux {
    entry: Option<DirEntry>,
}

impl Ext2Srv {
    pub fn new(fs: Ext2Fs) -> Ext2Srv {
        Ext2Srv { fs }
    }

    pub fn into_fs(self) -> Ext2Fs {
        self.fs
    }

    fn qid(aux: &Ext2Aux) -> Qid {
        let path = aux.entry.as_ref().map(|entry| u64::from(entry.ino)).unwrap_or(1);
        let dir = aux.entry.as_ref().is_none_or(DirEntry::is_dir);
        Qid::new(if dir { Qid::QTDIR } else { Qid::QTFILE }, 0, path)
    }

    fn stat_of(&self, aux: &Ext2Aux) -> Stat {
        let (name, mode, length) = match &aux.entry {
            None => ("/".to_string(), 0o755 | DMDIR, 0),
            Some(entry) => {
                let inode = self.fs.inode(entry.ino).unwrap_or_default();
                let mode = if entry.is_dir() {
                    u32::from(inode.mode) | DMDIR
                } else {
                    u32::from(inode.mode) & 0o777
                };
                (entry.name.clone(), mode, i64::from(inode.size))
            }
        };
        Stat {
            qid: Self::qid(aux),
            mode,
            length: if aux.entry.as_ref().is_some_and(DirEntry::is_dir) { 0 } else { length },
            name: name.into_bytes(),
            uid: b"ext2".to_vec(),
            gid: b"ext2".to_vec(),
            ..Stat::default()
        }
    }

    fn dir_of(aux: &Ext2Aux) -> u32 {
        aux.entry.as_ref().map(|entry| entry.ino).unwrap_or(ROOT_INO)
    }
}

impl Handler for Ext2Srv {
    type Aux = Ext2Aux;

    fn name(&self) -> &str {
        "ext2srv"
    }

    fn attach(&mut self, fid: &mut Fid<Ext2Aux>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        let aux = Ext2Aux { entry: None };
        let qid = Self::qid(&aux);
        fid.aux = Some(aux);
        Ok(qid)
    }

    fn clone(&mut self, from: &Fid<Ext2Aux>, to: &mut Fid<Ext2Aux>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Ext2Aux>, name: &[u8]) -> Result<Qid> {
        let aux = fid.aux.clone().ok_or("ext2srv: no aux")?;
        let dir = Self::dir_of(&aux);
        let name = String::from_utf8_lossy(name);
        let entry = self
            .fs
            .lookup(dir, &name)?
            .ok_or_else(|| format!("ext2srv: no such file: {name}"))?;
        let next = Ext2Aux { entry: Some(entry) };
        let qid = Self::qid(&next);
        fid.aux = Some(next);
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<Ext2Aux>, mode: u8) -> Result<(Qid, u32)> {
        let aux = fid.aux.clone().ok_or("ext2srv: no aux")?;
        if aux.entry.as_ref().is_some_and(DirEntry::is_dir) && mode & 3 != 0 {
            return Err("ext2srv: is a directory".into());
        }
        Ok((Self::qid(&aux), 0))
    }

    fn create(&mut self, fid: &mut Fid<Ext2Aux>, name: &[u8], perm: u32, _mode: u8) -> Result<(Qid, u32)> {
        let aux = fid.aux.clone().ok_or("ext2srv: no aux")?;
        let dir = Self::dir_of(&aux);
        let name = String::from_utf8_lossy(name);
        let entry = self.fs.create(dir, &name, perm & DMDIR != 0)?;
        let next = Ext2Aux { entry: Some(entry) };
        let qid = Self::qid(&next);
        fid.aux = Some(next);
        Ok((qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<Ext2Aux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let aux = fid.aux.clone().ok_or("ext2srv: no aux")?;
        let bytes = match &aux.entry {
            None => self.listing(&aux)?,
            Some(entry) if entry.is_dir() => self.listing(&aux)?,
            Some(entry) => self.fs.read_file(entry)?,
        };
        let offset = usize::try_from(offset).map_err(|_| "ext2srv: bad offset".to_string())?;
        if offset >= bytes.len() {
            return Ok(0);
        }
        let n = buf.len().min(bytes.len() - offset);
        buf[..n].copy_from_slice(&bytes[offset..offset + n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<Ext2Aux>, offset: i64, data: &[u8]) -> Result<u32> {
        let aux = fid.aux.clone().ok_or("ext2srv: no aux")?;
        let entry = aux.entry.ok_or("ext2srv: write on the root")?;
        if entry.is_dir() {
            return Err("ext2srv: is a directory".into());
        }
        let mut bytes = self.fs.read_file(&entry)?;
        let offset = usize::try_from(offset).map_err(|_| "ext2srv: bad offset".to_string())?;
        if offset > bytes.len() {
            bytes.resize(offset, 0);
        }
        if offset + data.len() > bytes.len() {
            bytes.resize(offset + data.len(), 0);
        }
        bytes[offset..offset + data.len()].copy_from_slice(data);
        self.fs.write_file(entry.ino, &bytes)?;
        Ok(data.len() as u32)
    }

    fn stat(&mut self, fid: &Fid<Ext2Aux>) -> Result<Stat> {
        let aux = fid.aux.as_ref().ok_or("ext2srv: no aux")?;
        Ok(self.stat_of(aux))
    }
}

impl Ext2Srv {
    fn listing(&self, aux: &Ext2Aux) -> Result<Vec<u8>> {
        let dir = Self::dir_of(aux);
        let mut out = Vec::new();
        for entry in self.fs.read_dir(dir)? {
            let child = Ext2Aux { entry: Some(entry) };
            if let Some(bytes) = self.stat_of(&child).to_vec() {
                out.extend_from_slice(&bytes);
            }
        }
        Ok(out)
    }
}
