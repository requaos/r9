//! Pure-Rust Git pack + idx v2 writer and bounded-paged pack reader.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flate2::read::ZlibDecoder;
use sha1::{Digest, Sha1};

use crate::git::{
    Oid, ObjectKind, apply_delta, hash_object, inflate_at, sha1_bytes, zlib_compress,
};
use crate::paged_pack::{CacheStats, DEFAULT_CACHE_MIB, PagedFile};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub struct PackWriteResult {
    pub hash: String,
    pub pack_path: PathBuf,
    pub idx_path: PathBuf,
    pub object_count: u64,
}

struct IdxRecord {
    oid: Oid,
    offset: u64,
    crc: u32,
}

/// Write one fresh immutable `pack-<hash>.pack` + `.idx` into `pack_dir`
/// from base objects (deduplicated by oid and sorted by oid). Atomic rename
/// makes both files visible only after they are complete.
pub fn write_pack(
    pack_dir: &Path,
    objects: Vec<(Oid, ObjectKind, Vec<u8>)>,
) -> Result<PackWriteResult, String> {
    fs::create_dir_all(pack_dir)
        .map_err(|e| format!("create pack dir {}: {e}", pack_dir.display()))?;
    let mut by_oid: BTreeMap<Oid, (ObjectKind, Vec<u8>)> = BTreeMap::new();
    for (oid, kind, data) in objects {
        by_oid.entry(oid).or_insert((kind, data));
    }
    let count = by_oid.len() as u32;
    let temp_id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_pack = pack_dir.join(format!("tmp_pack_{}_{temp_id}", std::process::id()));
    let tmp_idx = pack_dir.join(format!("tmp_idx_{}_{temp_id}", std::process::id()));

    let mut records = Vec::with_capacity(by_oid.len());
    let mut hasher = Sha1::new();
    let mut offset = 0u64;

    let write_result = (|| -> Result<[u8; 20], String> {
        let file =
            File::create(&tmp_pack).map_err(|e| format!("create {}: {e}", tmp_pack.display()))?;
        let mut writer = BufWriter::new(file);
        let mut header = [0u8; 12];
        header[0..4].copy_from_slice(b"PACK");
        header[4..8].copy_from_slice(&2u32.to_be_bytes());
        header[8..12].copy_from_slice(&count.to_be_bytes());
        writer
            .write_all(&header)
            .map_err(|e| format!("write pack header: {e}"))?;
        hasher.update(header);
        offset += 12;

        for (oid, (kind, data)) in &by_oid {
            let compressed = zlib_compress(data)?;
            let mut entry = Vec::with_capacity(16 + compressed.len());
            encode_pack_header(kind.pack_type(), data.len() as u64, &mut entry);
            entry.extend_from_slice(&compressed);
            let crc = crc32fast::hash(&entry);
            writer
                .write_all(&entry)
                .map_err(|e| format!("write pack entry: {e}"))?;
            hasher.update(&entry);
            records.push(IdxRecord {
                oid: *oid,
                offset,
                crc,
            });
            offset += entry.len() as u64;
        }
        let digest: [u8; 20] = hasher.finalize().into();
        writer
            .write_all(&digest)
            .map_err(|e| format!("write pack trailer: {e}"))?;
        writer.flush().map_err(|e| format!("flush pack: {e}"))?;
        Ok(digest)
    })();

    let pack_digest = match write_result {
        Ok(d) => d,
        Err(e) => {
            let _ = fs::remove_file(&tmp_pack);
            return Err(e);
        }
    };
    let hash = Oid(pack_digest).to_hex();

    let idx_bytes = build_idx_bytes(&records, &pack_digest);
    if let Err(e) = fs::write(&tmp_idx, &idx_bytes) {
        let _ = fs::remove_file(&tmp_pack);
        let _ = fs::remove_file(&tmp_idx);
        return Err(format!("write idx {}: {e}", tmp_idx.display()));
    }

    let pack_path = pack_dir.join(format!("pack-{hash}.pack"));
    let idx_path = pack_dir.join(format!("pack-{hash}.idx"));
    if let Err(e) = fs::rename(&tmp_pack, &pack_path) {
        let _ = fs::remove_file(&tmp_pack);
        let _ = fs::remove_file(&tmp_idx);
        return Err(format!("rename pack to {}: {e}", pack_path.display()));
    }
    if let Err(e) = fs::rename(&tmp_idx, &idx_path) {
        let _ = fs::remove_file(&tmp_idx);
        return Err(format!("rename idx to {}: {e}", idx_path.display()));
    }
    Ok(PackWriteResult {
        hash,
        pack_path,
        idx_path,
        object_count: records.len() as u64,
    })
}

fn encode_pack_header(kind: u8, mut size: u64, out: &mut Vec<u8>) {
    let mut byte = ((kind & 7) << 4) | ((size & 0x0f) as u8);
    size >>= 4;
    while size > 0 {
        out.push(byte | 0x80);
        byte = (size & 0x7f) as u8;
        size >>= 7;
    }
    out.push(byte);
}

fn build_idx_bytes(records: &[IdxRecord], pack_digest: &[u8; 20]) -> Vec<u8> {
    let mut idx = Vec::new();
    idx.extend_from_slice(&[0xff, 0x74, 0x4f, 0x63]);
    idx.extend_from_slice(&2u32.to_be_bytes());
    let mut fan = [0u32; 256];
    for r in records {
        let first = r.oid.0[0] as usize;
        for f in &mut fan[first..] {
            *f += 1;
        }
    }
    for v in fan {
        idx.extend_from_slice(&v.to_be_bytes());
    }
    for r in records {
        idx.extend_from_slice(&r.oid.0);
    }
    for r in records {
        idx.extend_from_slice(&r.crc.to_be_bytes());
    }
    let mut large: Vec<u64> = Vec::new();
    for r in records {
        if r.offset < 0x8000_0000 {
            idx.extend_from_slice(&(r.offset as u32).to_be_bytes());
        } else {
            let large_index = large.len() as u32;
            idx.extend_from_slice(&(0x8000_0000 | large_index).to_be_bytes());
            large.push(r.offset);
        }
    }
    for off in large {
        idx.extend_from_slice(&off.to_be_bytes());
    }
    idx.extend_from_slice(pack_digest);
    let sum = sha1_bytes(&idx);
    idx.extend_from_slice(&sum);
    idx
}

// ---------- Pack index reader ----------

pub struct PackIndex {
    pub hash: String,
    pub object_count: u64,
    pub paged: PagedFile,
    oid_table: u64,
    offset_table: u64,
    large_offset_table: u64,
    pub pack_checksum: [u8; 20],
}

impl PackIndex {
    pub fn open(idx_path: impl AsRef<Path>, cache_mib: u64) -> Result<PackIndex, String> {
        let path = idx_path.as_ref();
        let mut paged = PagedFile::open_with_cache_mib(path, cache_mib)
            .map_err(|e| format!("open idx {}: {e}", path.display()))?;
        let hash = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("pack-"))
            .unwrap_or("")
            .to_string();
        let mut header = [0u8; 8];
        paged
            .read_exact_at(0, &mut header)
            .map_err(|e| format!("read idx header {}: {e}", path.display()))?;
        if header[0..4] != [0xff, 0x74, 0x4f, 0x63] {
            return Err(format!("{}: unsupported v1 pack index", path.display()));
        }
        let version = u32::from_be_bytes(header[4..8].try_into().unwrap());
        if version != 2 {
            return Err(format!(
                "{}: unsupported pack index version {version}",
                path.display()
            ));
        }
        let mut fan = [0u8; 1024];
        paged
            .read_exact_at(8, &mut fan)
            .map_err(|e| format!("read idx fanout {}: {e}", path.display()))?;
        let count = u32::from_be_bytes(fan[1020..1024].try_into().unwrap()) as u64;
        let oid_table = 8 + 1024;
        let crc_table_size = count
            .checked_mul(4)
            .ok_or_else(|| "idx crc table overflow".to_string())?;
        let offset_table = oid_table + count * 20 + crc_table_size;
        let large_offset_table = offset_table + count * 4;
        let len = paged.len();
        let min_len = large_offset_table + 40;
        if len < min_len {
            return Err(format!(
                "{}: idx truncated ({len} < {min_len})",
                path.display()
            ));
        }
        let mut pack_checksum = [0u8; 20];
        paged
            .read_exact_at(len - 40, &mut pack_checksum)
            .map_err(|e| format!("read idx pack checksum {}: {e}", path.display()))?;
        Ok(PackIndex {
            hash,
            object_count: count,
            paged,
            oid_table,
            offset_table,
            large_offset_table,
            pack_checksum,
        })
    }

    pub fn telemetry(&self) -> CacheStats {
        self.paged.telemetry()
    }

    pub fn find(&mut self, oid: &Oid) -> Result<Option<u64>, String> {
        let mut lo = 0u64;
        let mut hi = self.object_count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let mut buf = [0u8; 20];
            self.paged
                .read_exact_at(self.oid_table + mid * 20, &mut buf)
                .map_err(|e| format!("idx oid read: {e}"))?;
            match buf.cmp(&oid.0) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => {
                    let off = self.read_offset(mid)?;
                    return Ok(Some(off));
                }
            }
        }
        Ok(None)
    }

    fn read_offset(&mut self, index: u64) -> Result<u64, String> {
        let mut b = [0u8; 4];
        self.paged
            .read_exact_at(self.offset_table + index * 4, &mut b)
            .map_err(|e| format!("idx offset read: {e}"))?;
        let raw = u32::from_be_bytes(b);
        if raw & 0x8000_0000 == 0 {
            return Ok(raw as u64);
        }
        let large_index = (raw & 0x7fff_ffff) as u64;
        let mut big = [0u8; 8];
        self.paged
            .read_exact_at(self.large_offset_table + large_index * 8, &mut big)
            .map_err(|e| format!("idx large offset read: {e}"))?;
        Ok(u64::from_be_bytes(big))
    }

    pub fn entries(&mut self) -> Result<Vec<(Oid, u64)>, String> {
        let count = self.object_count as usize;
        let mut out = Vec::with_capacity(count);
        let chunk = 256usize;
        let mut i = 0usize;
        while i < count {
            let n = chunk.min(count - i);
            let mut oid_buf = vec![0u8; n * 20];
            self.paged
                .read_exact_at(self.oid_table + (i * 20) as u64, &mut oid_buf)
                .map_err(|e| format!("idx oid table read: {e}"))?;
            let mut off_buf = vec![0u8; n * 4];
            self.paged
                .read_exact_at(self.offset_table + (i * 4) as u64, &mut off_buf)
                .map_err(|e| format!("idx offset table read: {e}"))?;
            for j in 0..n {
                let oid = Oid::from_bytes(&oid_buf[j * 20..j * 20 + 20]).expect("20 bytes");
                let raw = u32::from_be_bytes(off_buf[j * 4..j * 4 + 4].try_into().unwrap());
                let off = if raw & 0x8000_0000 == 0 {
                    raw as u64
                } else {
                    let large_index = (raw & 0x7fff_ffff) as u64;
                    let mut big = [0u8; 8];
                    self.paged
                        .read_exact_at(self.large_offset_table + large_index * 8, &mut big)
                        .map_err(|e| format!("idx large offset read: {e}"))?;
                    u64::from_be_bytes(big)
                };
                out.push((oid, off));
            }
            i += n;
        }
        Ok(out)
    }
}

// ---------- Pack reader over PagedFile ----------

pub struct PackReader {
    pub pack: PagedFile,
    pub index: PackIndex,
}

struct PagedCursor<'a> {
    paged: &'a mut PagedFile,
    pos: u64,
    len: u64,
}

impl Read for PagedCursor<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min((self.len - self.pos) as usize);
        self.paged.read_exact_at(self.pos, &mut buf[..n])?;
        self.pos += n as u64;
        Ok(n)
    }
}

fn inflate_from_paged(paged: &mut PagedFile, offset: u64) -> Result<Vec<u8>, String> {
    let len = paged.len();
    let cursor = PagedCursor {
        paged,
        pos: offset,
        len,
    };
    let mut dec = ZlibDecoder::new(cursor);
    let mut out = Vec::new();
    dec.read_to_end(&mut out)
        .map_err(|e| format!("inflate pack entry at {offset}: {e}"))?;
    Ok(out)
}

enum ParsedHeader {
    Base {
        kind: ObjectKind,
        size: u64,
        data_offset: u64,
    },
    OfsDelta {
        size: u64,
        data_offset: u64,
        base_offset: u64,
    },
    RefDelta {
        size: u64,
        data_offset: u64,
        base_oid: Oid,
    },
}

fn read_byte(paged: &mut PagedFile, offset: u64) -> Result<u8, String> {
    let mut b = [0u8; 1];
    paged
        .read_exact_at(offset, &mut b)
        .map_err(|e| format!("pack header read at {offset}: {e}"))?;
    Ok(b[0])
}

fn parse_entry_header(paged: &mut PagedFile, offset: u64) -> Result<ParsedHeader, String> {
    let mut pos = offset;
    let mut b = read_byte(paged, pos)?;
    pos += 1;
    let typ = (b >> 4) & 7;
    let mut size = (b & 0x0f) as u64;
    let mut shift = 4u32;
    while b & 0x80 != 0 {
        b = read_byte(paged, pos)?;
        pos += 1;
        size |= ((b & 0x7f) as u64) << shift;
        shift += 7;
        if shift > 63 {
            return Err("pack entry size varint overflow".to_string());
        }
    }
    match typ {
        1..=4 => {
            let kind = ObjectKind::from_pack_type(typ)
                .ok_or_else(|| format!("bad pack object type {typ}"))?;
            Ok(ParsedHeader::Base {
                kind,
                size,
                data_offset: pos,
            })
        }
        6 => {
            let mut b = read_byte(paged, pos)?;
            pos += 1;
            let mut value = (b & 0x7f) as u64;
            while b & 0x80 != 0 {
                b = read_byte(paged, pos)?;
                pos += 1;
                value = ((value + 1) << 7) | ((b & 0x7f) as u64);
            }
            let base_offset = offset
                .checked_sub(value)
                .ok_or_else(|| "ofs-delta base offset underflow".to_string())?;
            Ok(ParsedHeader::OfsDelta {
                size,
                data_offset: pos,
                base_offset,
            })
        }
        7 => {
            let mut oid_bytes = [0u8; 20];
            paged
                .read_exact_at(pos, &mut oid_bytes)
                .map_err(|e| format!("ref-delta base oid read: {e}"))?;
            pos += 20;
            Ok(ParsedHeader::RefDelta {
                size,
                data_offset: pos,
                base_oid: Oid(oid_bytes),
            })
        }
        _ => Err(format!("unknown pack entry type {typ}")),
    }
}

impl PackReader {
    pub fn open(
        pack_path: impl AsRef<Path>,
        idx_path: impl AsRef<Path>,
        cache_mib: u64,
    ) -> Result<PackReader, String> {
        let pack_path = pack_path.as_ref();
        let mut pack = PagedFile::open_with_cache_mib(pack_path, cache_mib)
            .map_err(|e| format!("open pack {}: {e}", pack_path.display()))?;
        let index = PackIndex::open(idx_path, cache_mib)?;
        let mut magic = [0u8; 4];
        pack.read_exact_at(0, &mut magic)
            .map_err(|e| format!("read pack header: {e}"))?;
        if &magic != b"PACK" {
            return Err(format!("{}: not a pack file", pack_path.display()));
        }
        Ok(PackReader { pack, index })
    }

    pub fn find_object(&mut self, oid: &Oid) -> Result<Option<(ObjectKind, Vec<u8>)>, String> {
        match self.index.find(oid)? {
            Some(offset) => Ok(Some(self.read_object_at(offset)?)),
            None => Ok(None),
        }
    }

    pub fn read_object_at(&mut self, offset: u64) -> Result<(ObjectKind, Vec<u8>), String> {
        self.read_object_at_depth(offset, 0)
    }

    fn read_object_at_depth(
        &mut self,
        offset: u64,
        depth: u32,
    ) -> Result<(ObjectKind, Vec<u8>), String> {
        if depth > 64 {
            return Err("pack delta chain too deep".to_string());
        }
        match parse_entry_header(&mut self.pack, offset)? {
            ParsedHeader::Base {
                kind,
                size,
                data_offset,
            } => {
                let data = inflate_from_paged(&mut self.pack, data_offset)?;
                if data.len() as u64 != size {
                    return Err(format!(
                        "pack object size mismatch at {offset}: header {size}, got {}",
                        data.len()
                    ));
                }
                Ok((kind, data))
            }
            ParsedHeader::OfsDelta {
                size,
                data_offset,
                base_offset,
            } => {
                let delta = inflate_from_paged(&mut self.pack, data_offset)?;
                if delta.len() as u64 != size {
                    return Err("delta data size mismatch".to_string());
                }
                let (base_kind, base_data) = self.read_object_at_depth(base_offset, depth + 1)?;
                let result = apply_delta(&base_data, &delta)?;
                Ok((base_kind, result))
            }
            ParsedHeader::RefDelta {
                size,
                data_offset,
                base_oid,
            } => {
                let delta = inflate_from_paged(&mut self.pack, data_offset)?;
                if delta.len() as u64 != size {
                    return Err("delta data size mismatch".to_string());
                }
                let base_offset = self
                    .index
                    .find(&base_oid)?
                    .ok_or_else(|| format!("missing ref-delta base {base_oid}"))?;
                let (base_kind, base_data) = self.read_object_at_depth(base_offset, depth + 1)?;
                let result = apply_delta(&base_data, &delta)?;
                Ok((base_kind, result))
            }
        }
    }

    pub fn all_objects(&mut self) -> Result<Vec<(Oid, ObjectKind, Vec<u8>)>, String> {
        let entries = self.index.entries()?;
        let mut out = Vec::with_capacity(entries.len());
        for (oid, offset) in entries {
            let (kind, data) = self.read_object_at(offset)?;
            out.push((oid, kind, data));
        }
        Ok(out)
    }

    pub fn telemetry(&self) -> CacheStats {
        let a = self.pack.telemetry();
        let b = self.index.telemetry();
        CacheStats {
            hits: a.hits + b.hits,
            misses: a.misses + b.misses,
            evictions: a.evictions + b.evictions,
            pages_resident: a.pages_resident + b.pages_resident,
            capacity_pages: a.capacity_pages + b.capacity_pages,
            page_size: a.page_size,
        }
    }
}

/// Read only the last fanout entry (object count) from a v2 idx through a
/// bounded 64 KiB-paged reader, returning telemetry too.
pub fn idx_object_count(idx_path: &Path, cache_mib: u64) -> Result<(u64, CacheStats), String> {
    let mut paged = PagedFile::open_with_cache_mib(idx_path, cache_mib)
        .map_err(|e| format!("open idx {}: {e}", idx_path.display()))?;
    let mut buf = [0u8; 8 + 1024];
    paged
        .read_exact_at(0, &mut buf)
        .map_err(|e| format!("read idx {}: {e}", idx_path.display()))?;
    if buf[0..4] != [0xff, 0x74, 0x4f, 0x63] {
        return Err(format!("{}: unsupported pack index", idx_path.display()));
    }
    let count = u32::from_be_bytes(buf[8 + 1020..8 + 1024].try_into().unwrap()) as u64;
    Ok((count, paged.telemetry()))
}

pub fn default_cache_mib() -> u64 {
    DEFAULT_CACHE_MIB
}

/// Import a complete pack stream (from fetch/clone) into `pack_dir`,
/// generating its v2 `.idx` and verifying pack checksums/deltas.
pub fn import_pack_bytes(pack_dir: &Path, bytes: &[u8]) -> Result<String, String> {
    fs::create_dir_all(pack_dir)
        .map_err(|e| format!("create pack dir {}: {e}", pack_dir.display()))?;
    if bytes.len() < 12 + 20 {
        return Err("pack stream too short".to_string());
    }
    if &bytes[0..4] != b"PACK" {
        return Err("pack stream lacks PACK magic".to_string());
    }
    let version = u32::from_be_bytes(bytes[4..8].try_into().unwrap());
    if version != 2 && version != 3 {
        return Err(format!("unsupported pack version {version}"));
    }
    let count = u32::from_be_bytes(bytes[8..12].try_into().unwrap());
    let mut pos = 12usize;
    let mut records: Vec<IdxRecord> = Vec::with_capacity(count as usize);
    let mut by_offset: BTreeMap<u64, (Oid, ObjectKind, Vec<u8>)> = BTreeMap::new();
    let mut by_oid: BTreeMap<Oid, (ObjectKind, Vec<u8>)> = BTreeMap::new();
    for _ in 0..count {
        let entry_start = pos as u64;
        if pos >= bytes.len() {
            return Err("pack truncated before entry header".to_string());
        }
        let mut b = bytes[pos];
        pos += 1;
        let typ = (b >> 4) & 7;
        let mut size = (b & 0x0f) as u64;
        let mut shift = 4u32;
        while b & 0x80 != 0 {
            if pos >= bytes.len() {
                return Err("pack truncated in entry size".to_string());
            }
            b = bytes[pos];
            pos += 1;
            size |= ((b & 0x7f) as u64) << shift;
            shift += 7;
            if shift > 63 {
                return Err("pack entry size varint overflow".to_string());
            }
        }
        let (kind, data) = match typ {
            1..=4 => {
                let kind = ObjectKind::from_pack_type(typ)
                    .ok_or_else(|| format!("bad pack type {typ}"))?;
                let (data, consumed) = inflate_at(bytes, pos)?;
                pos += consumed;
                if data.len() as u64 != size {
                    return Err("pack entry size mismatch".to_string());
                }
                (kind, data)
            }
            6 => {
                if pos >= bytes.len() {
                    return Err("ofs-delta truncated".to_string());
                }
                let mut ob = bytes[pos];
                pos += 1;
                let mut value = (ob & 0x7f) as u64;
                while ob & 0x80 != 0 {
                    if pos >= bytes.len() {
                        return Err("ofs-delta varint truncated".to_string());
                    }
                    ob = bytes[pos];
                    pos += 1;
                    value = ((value + 1) << 7) | ((ob & 0x7f) as u64);
                }
                let base_offset = entry_start
                    .checked_sub(value)
                    .ok_or_else(|| "ofs-delta base underflow".to_string())?;
                let (delta, consumed) = inflate_at(bytes, pos)?;
                pos += consumed;
                if delta.len() as u64 != size {
                    return Err("delta data size mismatch".to_string());
                }
                let (_, base_kind, base_data) = by_offset
                    .get(&base_offset)
                    .ok_or_else(|| "ofs-delta base missing".to_string())?;
                let result = apply_delta(base_data, &delta)?;
                (*base_kind, result)
            }
            7 => {
                if pos + 20 > bytes.len() {
                    return Err("ref-delta oid truncated".to_string());
                }
                let base_oid = Oid::from_bytes(&bytes[pos..pos + 20]).unwrap();
                pos += 20;
                let (delta, consumed) = inflate_at(bytes, pos)?;
                pos += consumed;
                if delta.len() as u64 != size {
                    return Err("delta data size mismatch".to_string());
                }
                let (base_kind, base_data) = by_oid
                    .get(&base_oid)
                    .ok_or_else(|| format!("ref-delta base {base_oid} missing in pack"))?;
                let result = apply_delta(base_data, &delta)?;
                (*base_kind, result)
            }
            _ => return Err(format!("unknown pack entry type {typ}")),
        };
        let oid = hash_object(kind, &data);
        let crc = crc32fast::hash(&bytes[entry_start as usize..pos]);
        records.push(IdxRecord {
            oid,
            offset: entry_start,
            crc,
        });
        by_offset.insert(entry_start, (oid, kind, data.clone()));
        by_oid.insert(oid, (kind, data));
    }
    if pos + 20 > bytes.len() {
        return Err("pack checksum trailer truncated".to_string());
    }
    let mut digest = [0u8; 20];
    digest.copy_from_slice(&bytes[pos..pos + 20]);
    let computed = sha1_bytes(&bytes[..pos]);
    if computed != digest {
        return Err("pack checksum mismatch".to_string());
    }
    let pack_bytes = &bytes[..pos + 20];
    let hash = Oid(digest).to_hex();
    let pack_path = pack_dir.join(format!("pack-{hash}.pack"));
    let idx_path = pack_dir.join(format!("pack-{hash}.idx"));
    if pack_path.is_file() && idx_path.is_file() {
        return Ok(hash);
    }
    records.sort_by(|a, b| a.oid.cmp(&b.oid));
    let idx_bytes = build_idx_bytes(&records, &digest);
    let temp_id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_pack = pack_dir.join(format!("tmp_import_{}_{temp_id}.pack", std::process::id()));
    let tmp_idx = pack_dir.join(format!("tmp_import_{}_{temp_id}.idx", std::process::id()));
    fs::write(&tmp_pack, pack_bytes)
        .map_err(|e| format!("write imported pack: {e}"))?;
    fs::write(&tmp_idx, &idx_bytes).map_err(|e| format!("write imported idx: {e}"))?;
    fs::rename(&tmp_pack, &pack_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_pack);
        let _ = fs::remove_file(&tmp_idx);
        format!("rename imported pack: {e}")
    })?;
    fs::rename(&tmp_idx, &idx_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_idx);
        format!("rename imported idx: {e}")
    })?;
    Ok(hash)
}

