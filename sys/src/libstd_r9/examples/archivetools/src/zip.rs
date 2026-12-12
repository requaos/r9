//! zip — the central directory, local headers, and stored or deflated
//! members, for `zipfs`.

use crate::crc32::crc32;
use crate::deflate;
use crate::tar::{Entry, Kind};

const EOCD: u32 = 0x0605_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const LOCAL: u32 = 0x0403_4b50;

/// Read every member of a zip archive.
pub fn entries(data: &[u8]) -> Result<Vec<Entry>, String> {
    let eocd = find_eocd(data).ok_or("zip: no end of central directory")?;
    let count = le16(data, eocd + 10)? as usize;
    let mut at = le32(data, eocd + 16)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if le32(data, at)? != CENTRAL {
            return Err("zip: bad central directory entry".into());
        }
        let flags = le16(data, at + 8)?;
        let method = le16(data, at + 10)?;
        let want_crc = le32(data, at + 16)?;
        let comp_size = le32(data, at + 20)? as usize;
        let plain_size = le32(data, at + 24)? as usize;
        let name_len = le16(data, at + 28)? as usize;
        let extra_len = le16(data, at + 30)? as usize;
        let comment_len = le16(data, at + 32)? as usize;
        let external = le32(data, at + 38)?;
        let local = le32(data, at + 42)? as usize;
        let name = text(data, at + 46, name_len)?;
        at += 46 + name_len + extra_len + comment_len;
        if flags & 1 != 0 {
            return Err(format!("zip: {name}: encrypted members are not supported"));
        }
        if le32(data, local)? != LOCAL {
            return Err(format!("zip: {name}: bad local header"));
        }
        let local_name = le16(data, local + 26)? as usize;
        let local_extra = le16(data, local + 28)? as usize;
        let start = local + 30 + local_name + local_extra;
        let body = data.get(start..start + comp_size).ok_or("zip: truncated member")?;
        let plain = match method {
            0 => body.to_vec(),
            8 => deflate::decompress_prefix(body)?.0,
            other => return Err(format!("zip: {name}: unsupported method {other}")),
        };
        if plain.len() != plain_size {
            return Err(format!("zip: {name}: size mismatch"));
        }
        if crc32(&plain) != want_crc {
            return Err(format!("zip: {name}: CRC mismatch"));
        }
        let dir = name.ends_with('/');
        let symlink = (external >> 16) & 0o170000 == 0o120000;
        out.push(Entry {
            path: name,
            mode: if dir { 0o755 } else { 0o644 },
            mtime: dos_time(le16(data, local + 12)?, le16(data, local + 14)?),
            kind: if dir {
                Kind::Dir
            } else if symlink {
                Kind::Symlink
            } else {
                Kind::File
            },
            link: if symlink { String::from_utf8_lossy(&plain).into_owned() } else { String::new() },
            data: if symlink { Vec::new() } else { plain },
            ..Entry::default()
        });
    }
    Ok(out)
}

fn find_eocd(data: &[u8]) -> Option<usize> {
    if data.len() < 22 {
        return None;
    }
    let start = data.len().saturating_sub(22 + 65_535);
    (start..=data.len() - 22).rev().find(|&at| le32(data, at).ok() == Some(EOCD))
}

fn dos_time(time: u16, date: u16) -> u64 {
    let year = 1980 + u64::from(date >> 9);
    let month = u64::from((date >> 5) & 0xf);
    let day = u64::from(date & 0x1f);
    let hour = u64::from(time >> 11);
    let minute = u64::from((time >> 5) & 0x3f);
    let second = u64::from(time & 0x1f) * 2;
    // A rough UTC: days since the epoch, good enough for a listing.
    let mut days = 0u64;
    for y in 1970..year {
        days += if leap(y) { 366 } else { 365 };
    }
    for m in 1..month.max(1) {
        days += match m {
            2 => if leap(year) { 29 } else { 28 },
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
    }
    days += day.saturating_sub(1);
    days * 86_400 + hour * 3600 + minute * 60 + second
}

fn leap(year: u64) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn le16(data: &[u8], at: usize) -> Result<u16, String> {
    let bytes = data.get(at..at + 2).ok_or("zip: truncated header")?;
    Ok(u16::from_le_bytes(bytes.try_into().unwrap()))
}

fn le32(data: &[u8], at: usize) -> Result<u32, String> {
    let bytes = data.get(at..at + 4).ok_or("zip: truncated header")?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

fn text(data: &[u8], at: usize, len: usize) -> Result<String, String> {
    let bytes = data.get(at..at + len).ok_or("zip: truncated name")?;
    Ok(String::from_utf8_lossy(bytes).into_owned())
}
