//! tar — POSIX ustar read and write, with PAX extended headers for long
//! paths and GNU long-name blocks accepted on read.
//!
//! A volume is 512-byte blocks; a member is a header, its data rounded up to
//! a block, and the volume ends with two zero blocks.  [`pack`] writes
//! ustar, moving a long path into a PAX `path` record; [`entries`] reads
//! both ustar and the common extensions.

/// One member, its data already read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub mtime: u64,
    pub kind: Kind,
    pub link: String,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    File,
    Dir,
    Symlink,
    Hardlink,
}

const BLOCK: usize = 512;

/// Write `entries` as a ustar volume.
pub fn pack(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in entries {
        let mut path = entry.path.trim_start_matches("./").to_string();
        if entry.kind == Kind::Dir && !path.ends_with('/') {
            path.push('/');
        }
        let mut mut_path = path.clone();
        let mut prefix = String::new();
        if mut_path.len() > 100 {
            if let Some((head, tail)) = split_prefix(&mut_path) {
                prefix = head;
                mut_path = tail;
            } else {
                pax_record(&mut out, "path", path.as_bytes());
                mut_path = path
                    .char_indices()
                    .take(100)
                    .map(|(_, c)| c)
                    .collect::<String>();
            }
        }
        let mut header = [0u8; BLOCK];
        put_str(&mut header[0..100], &mut_path);
        put_octal(&mut header[100..108], u64::from(entry.mode & 0o7777));
        put_octal(&mut header[108..116], u64::from(entry.uid));
        put_octal(&mut header[116..124], u64::from(entry.gid));
        put_octal(&mut header[124..136], entry.data.len() as u64);
        put_octal(&mut header[136..148], entry.mtime);
        header[156] = match entry.kind {
            Kind::File => b'0',
            Kind::Dir => b'5',
            Kind::Symlink => b'2',
            Kind::Hardlink => b'1',
        };
        put_str(&mut header[157..257], &entry.link);
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        put_str(&mut header[265..297], "root");
        put_str(&mut header[297..329], "root");
        put_str(&mut header[345..500], &prefix);
        header[148..156].fill(b' ');
        let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        put_checksum(&mut header[148..156], sum);
        out.extend_from_slice(&header);
        if entry.kind == Kind::File || entry.kind == Kind::Hardlink {
            out.extend_from_slice(&entry.data);
            let pad = entry.data.len().div_ceil(BLOCK) * BLOCK - entry.data.len();
            out.extend(std::iter::repeat_n(0u8, pad));
        }
    }
    out.extend_from_slice(&[0u8; BLOCK * 2]);
    out
}

fn pax_record(out: &mut Vec<u8>, key: &str, value: &[u8]) {
    let body = [key.as_bytes(), b"=", value, b"\n"].concat();
    let mut length = body.len() + 2;
    loop {
        let digits = length.to_string().len();
        let next = body.len() + digits + 1;
        if next == length {
            break;
        }
        length = next;
    }
    let record = [length.to_string().as_bytes(), b" ", &body].concat();
    // The record itself is a file: a header named PaxHeaders.<pid>.
    let mut header = [0u8; BLOCK];
    put_str(&mut header[0..100], "PaxHeaders/archive");
    put_octal(&mut header[100..108], 0o644);
    put_octal(&mut header[108..116], 0);
    put_octal(&mut header[116..124], 0);
    put_octal(&mut header[124..136], record.len() as u64);
    put_octal(&mut header[136..148], 0);
    header[156] = b'x';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    header[148..156].fill(b' ');
    let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
    put_checksum(&mut header[148..156], sum);
    out.extend_from_slice(&header);
    out.extend_from_slice(&record);
    let pad = record.len().div_ceil(BLOCK) * BLOCK - record.len();
    out.extend(std::iter::repeat_n(0u8, pad));
}

/// Read every member of a tar volume.
pub fn entries(data: &[u8]) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    let mut at = 0usize;
    let mut long_name: Option<String> = None;
    let mut long_link: Option<String> = None;
    let mut pax_path: Option<String> = None;
    let mut pax_link: Option<String> = None;
    let mut pax_mtime: Option<u64> = None;
    let mut zeros = 0;
    while at + BLOCK <= data.len() {
        let header = &data[at..at + BLOCK];
        if header.iter().all(|&b| b == 0) {
            zeros += 1;
            at += BLOCK;
            if zeros == 2 {
                break;
            }
            continue;
        }
        zeros = 0;
        verify_checksum(header)?;
        let size = parse_number(&header[124..136])? as usize;
        let kind = header[156];
        let mode = parse_number(&header[100..108])? as u32;
        let uid = parse_number(&header[108..116])? as u32;
        let gid = parse_number(&header[116..124])? as u32;
        let mtime = parse_number(&header[136..148])?;
        let name = string_of(&header[0..100]);
        let magic = &header[257..263];
        let mut path = if magic == b"ustar\0" || magic == b"ustar " {
            let prefix = string_of(&header[345..500]);
            if prefix.is_empty() { name } else { format!("{prefix}/{name}") }
        } else {
            name
        };
        let link = string_of(&header[157..257]);
        let data_at = at + BLOCK;
        let data_end = data_at.checked_add(size).ok_or("tar: size overflow")?;
        let body = data.get(data_at..data_end).ok_or("tar: truncated member")?;
        let pad = (BLOCK - (size % BLOCK)) % BLOCK;
        let next = data_end.checked_add(pad).ok_or("tar: size overflow")?;
        at = next;
        match kind {
            b'x' => {
                parse_pax(body, &mut pax_path, &mut pax_link, &mut pax_mtime)?;
                continue;
            }
            b'g' => continue,
            b'L' => {
                long_name = Some(string_of(body));
                continue;
            }
            b'K' => {
                long_link = Some(string_of(body));
                continue;
            }
            _ => {}
        }
        if let Some(name) = long_name.take() {
            path = name;
        }
        if let Some(name) = pax_path.take() {
            path = name;
        }
        let kind = match kind {
            b'5' => Kind::Dir,
            b'2' => Kind::Symlink,
            b'1' => Kind::Hardlink,
            _ => Kind::File,
        };
        let link = pax_link.take().or_else(|| long_link.take()).unwrap_or(link);
        let mut entry = Entry {
            path,
            mode,
            uid,
            gid,
            mtime: pax_mtime.take().unwrap_or(mtime),
            kind,
            link,
            data: if kind == Kind::File { body.to_vec() } else { Vec::new() },
        };
        if entry.kind == Kind::Dir && !entry.path.ends_with('/') {
            entry.path.push('/');
        }
        out.push(entry);
    }
    Ok(out)
}

#[cfg(test)]
pub fn parse_pax_test(
    body: &[u8],
    path: &mut Option<String>,
    link: &mut Option<String>,
    mtime: &mut Option<u64>,
) -> Result<(), String> {
    parse_pax(body, path, link, mtime)
}

fn parse_pax(
    body: &[u8],
    path: &mut Option<String>,
    link: &mut Option<String>,
    mtime: &mut Option<u64>,
) -> Result<(), String> {
    let mut at = 0usize;
    while at < body.len() {
        let space = body[at..].iter().position(|&b| b == b' ').ok_or("tar: bad pax record")?;
        let length: usize =
            std::str::from_utf8(&body[at..at + space]).map_err(|_| "tar: bad pax length")?
                .parse().map_err(|_| "tar: bad pax length")?;
        // A PAX record's length includes the decimal length itself and the separating space.
        if length <= space || at.checked_add(length).map_or(true, |end| end > body.len()) {
            return Err("tar: bad pax length".into());
        }
        let record = &body[at + space + 1..at + length];
        let record = record.strip_suffix(b"\n").unwrap_or(record);
        if let Some(eq) = record.iter().position(|&b| b == b'=') {
            let key = &record[..eq];
            let value = &record[eq + 1..];
            match key {
                b"path" => *path = Some(String::from_utf8_lossy(value).into_owned()),
                b"linkpath" => *link = Some(String::from_utf8_lossy(value).into_owned()),
                b"mtime" => {
                    if let Ok(text) = std::str::from_utf8(value) {
                        *mtime = text.parse().ok();
                    }
                }
                _ => {}
            }
        }
        at += length;
    }
    Ok(())
}

fn verify_checksum(header: &[u8]) -> Result<(), String> {
    let want = parse_number(&header[148..156])?;
    let mut sum = 0u32;
    for (i, &byte) in header.iter().enumerate() {
        sum += if (148..156).contains(&i) { u32::from(b' ') } else { u32::from(byte) };
    }
    if u64::from(sum) != want {
        return Err("tar: header checksum mismatch".into());
    }
    Ok(())
}

fn parse_number(field: &[u8]) -> Result<u64, String> {
    if field.first().is_some_and(|&b| b & 0x80 != 0) {
        let mut mut_value = u64::from(field[0] & 0x7f);
        for &byte in &field[1..] {
            mut_value = (mut_value << 8) | u64::from(byte);
        }
        return Ok(mut_value);
    }
    let text = field.iter().take_while(|&&b| b != 0 && b != b' ').copied().collect::<Vec<_>>();
    if text.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(std::str::from_utf8(&text).map_err(|_| "tar: bad number")?, 8)
        .map_err(|_| "tar: bad number".into())
}

fn put_octal(field: &mut [u8], value: u64) {
    let width = field.len();
    field.fill(b'0');
    let text = format!("{value:o}");
    let bytes = text.as_bytes();
    let n = bytes.len().min(width - 1);
    field[width - 1 - n..width - 1].copy_from_slice(&bytes[bytes.len() - n..]);
    field[width - 1] = 0;
}

fn put_str(field: &mut [u8], text: &str) {
    let bytes = text.as_bytes();
    let n = bytes.len().min(field.len());
    field[..n].copy_from_slice(&bytes[..n]);
}

fn put_checksum(field: &mut [u8], sum: u32) {
    let text = format!("{sum:06o}\0 ");
    field.copy_from_slice(text.as_bytes());
}

fn string_of(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn split_prefix(path: &str) -> Option<(String, String)> {
    let bytes = path.as_bytes();
    if bytes.len() > 255 {
        return None;
    }
    for split in (1..bytes.len()).rev() {
        if bytes[split] == b'/' && bytes.len() - split - 1 <= 100 && split <= 155 {
            return Some((path[..split].to_string(), path[split + 1..].to_string()));
        }
    }
    None
}
