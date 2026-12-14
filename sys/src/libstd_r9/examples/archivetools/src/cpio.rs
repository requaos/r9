//! cpio — the newc (`070701`) and odc (`070707`) archive formats, for
//! `cpiofs`.

use crate::tar::{Entry, Kind};

/// Read every member of a cpio archive.
pub fn entries(data: &[u8]) -> Result<Vec<Entry>, String> {
    if data.starts_with(b"070701") {
        newc(data)
    } else if data.starts_with(b"070707") {
        odc(data)
    } else {
        Err("cpio: unknown archive format".into())
    }
}

fn newc(data: &[u8]) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 110 <= data.len() {
        if &data[at..at + 6] != b"070701" {
            return Err("cpio: bad newc header".into());
        }
        let fields: Vec<u64> = (0..13)
            .map(|i| {
                let start = at + 6 + i * 8;
                let text = std::str::from_utf8(&data[start..start + 8])
                    .map_err(|_| "cpio: bad field")?;
                u64::from_str_radix(text, 16).map_err(|_| "cpio: bad field".to_string())
            })
            .collect::<Result<_, _>>()?;
        let mode = fields[1] as u32;
        let mtime = fields[5];
        let size = fields[6] as usize;
        let name_len = fields[11] as usize;
        let name_at = at + 110;
        let name_end = name_at.checked_add(name_len).ok_or("cpio: name length overflow")?;
        let name_bytes = data.get(name_at..name_end).ok_or("cpio: truncated name")?;
        let name = String::from_utf8_lossy(name_bytes.split(|&b| b == 0).next().unwrap_or(name_bytes))
            .into_owned();
        let body_at = (name_end.checked_add(3).ok_or("cpio: overflow")?) & !3;
        let body_end = body_at.checked_add(size).ok_or("cpio: size overflow")?;
        let body = data.get(body_at..body_end).ok_or("cpio: truncated member")?;
        at = (body_end.checked_add(3).ok_or("cpio: overflow")?) & !3;
        if name == "TRAILER!!!" {
            break;
        }
        out.push(entry(&name, mode, mtime, body));
    }
    Ok(out)
}

fn odc(data: &[u8]) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 76 <= data.len() {
        if &data[at..at + 6] != b"070707" {
            return Err("cpio: bad odc header".into());
        }
        let text = |start: usize, len: usize| -> Result<u64, String> {
            let bytes = &data[at + start..at + start + len];
            let text = std::str::from_utf8(bytes).map_err(|_| "cpio: bad field")?;
            u64::from_str_radix(text.trim_end(), 8).map_err(|_| "cpio: bad field".to_string())
        };
        let mode = text(18, 6)? as u32;
        let mtime = text(46, 11)?;
        let name_len = text(59, 6)? as usize;
        let size = text(65, 11)? as usize;
        let name_at = at + 76;
        let name_end = name_at.checked_add(name_len).ok_or("cpio: name length overflow")?;
        let name_bytes = data.get(name_at..name_end).ok_or("cpio: truncated name")?;
        let name = String::from_utf8_lossy(name_bytes.split(|&b| b == 0).next().unwrap_or(name_bytes))
            .into_owned();
        let body_at = name_end;
        let body_end = body_at.checked_add(size).ok_or("cpio: size overflow")?;
        let body = data.get(body_at..body_end).ok_or("cpio: truncated member")?;
        at = body_end;
        if name == "TRAILER!!!" {
            break;
        }
        out.push(entry(&name, mode, mtime, body));
    }
    Ok(out)
}

fn entry(name: &str, mode: u32, mtime: u64, body: &[u8]) -> Entry {
    let dir = mode & 0o170000 == 0o040000;
    let link = mode & 0o170000 == 0o120000;
    Entry {
        path: name.trim_start_matches("./").to_string(),
        mode: mode & 0o777,
        mtime,
        kind: if dir {
            Kind::Dir
        } else if link {
            Kind::Symlink
        } else {
            Kind::File
        },
        link: if link { String::from_utf8_lossy(body).into_owned() } else { String::new() },
        data: if link || dir { Vec::new() } else { body.to_vec() },
        ..Entry::default()
    }
}
