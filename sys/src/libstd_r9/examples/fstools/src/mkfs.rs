//! `mkfs`/`mkext` — the Plan 9 mkfs archive and its extraction.
//!
//! An archive is a sequence of entries: a line
//! `<path> <mode> <uid> <gid> <mtime> <length>\n` followed by exactly
//! `length` bytes of file data, with no padding.  A directory has length
//! zero.  `exsort` sorts the entries by path.

use std::path::Path;

/// One archive member.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub mode: u32,
    pub uid: String,
    pub gid: String,
    pub mtime: u64,
    pub data: Vec<u8>,
}

/// Write entries as a mkfs archive.
pub fn write(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in entries {
        out.extend_from_slice(
            format!(
                "{} {:o} {} {} {} {}\n",
                quote(&entry.path),
                entry.mode,
                quote(&entry.uid),
                quote(&entry.gid),
                entry.mtime,
                entry.data.len()
            )
            .as_bytes(),
        );
        out.extend_from_slice(&entry.data);
    }
    out
}

/// Read a mkfs archive.
pub fn read(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    let mut at = 0usize;
    while at < bytes.len() {
        let end = bytes[at..].iter().position(|&b| b == b'\n').ok_or("mkext: truncated header")?;
        let line = std::str::from_utf8(&bytes[at..at + end])
            .map_err(|_| "mkext: header is not UTF-8")?;
        at += end + 1;
        if line.trim().is_empty() {
            continue;
        }
        let fields: Vec<String> = split_quoted(line)?;
        if fields.len() != 6 {
            return Err(format!("mkext: bad header {line:?}"));
        }
        let mode = u32::from_str_radix(&fields[1], 8).map_err(|_| "mkext: bad mode")?;
        let mtime: u64 = fields[4].parse().map_err(|_| "mkext: bad mtime")?;
        let length: usize = fields[5].parse().map_err(|_| "mkext: bad length")?;
        let data = bytes.get(at..at + length).ok_or("mkext: truncated member")?.to_vec();
        at += length;
        entries.push(Entry {
            path: fields[0].clone(),
            mode,
            uid: fields[2].clone(),
            gid: fields[3].clone(),
            mtime,
            data,
        });
    }
    Ok(entries)
}

/// The entry's path with a leading `./` and trailing `/` removed.
pub fn clean(path: &str) -> String {
    path.trim_start_matches("./").trim_end_matches('/').to_string()
}

fn quote(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c == ' ' || c == '\\' || c == '\t' {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn split_quoted(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for c in line.chars() {
        if escaped {
            current.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == ' ' || c == '\t' {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
        } else {
            current.push(c);
        }
    }
    if escaped {
        return Err("mkext: trailing escape".into());
    }
    if !current.is_empty() {
        out.push(current);
    }
    Ok(out)
}

/// Read a proto file into archive entries.
///
/// The supported lines are `dir <path> [mode]`, `file <path> [mode]` and
/// `#` comments; a file's bytes are read from `<source>/<path>`.  Modes are
/// octal, and the defaults are 0755 for a directory and 0644 for a file.
pub fn read_proto(text: &str, source: &Path) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<String> = split_quoted(line)?;
        if !(2..=3).contains(&fields.len()) {
            return Err(format!("mkfs: proto line {} is not dir/file", number + 1));
        }
        let kind = fields[0].as_str();
        let path = fields[1].as_str();
        let mode = fields.get(2).map(String::as_str);
        let mode = match mode {
            Some(mode) => u32::from_str_radix(mode, 8)
                .map_err(|_| format!("mkfs: proto line {}: bad mode", number + 1))?,
            None => {
                if kind == "dir" { 0o755 } else { 0o644 }
            }
        };
        let path = clean(path);
        if path.is_empty() {
            return Err(format!("mkfs: proto line {}: empty path", number + 1));
        }
        match kind {
            "dir" => out.push(Entry {
                path: path.to_string(),
                mode: mode | 0o040000,
                uid: "sys".into(),
                gid: "sys".into(),
                mtime: 0,
                data: Vec::new(),
            }),
            "file" => {
                let data = std::fs::read(source.join(&path))
                    .map_err(|error| format!("mkfs: {path}: {error}"))?;
                out.push(Entry {
                    path: path.to_string(),
                    mode: mode | 0o100000,
                    uid: "sys".into(),
                    gid: "sys".into(),
                    mtime: 0,
                    data,
                });
            }
            other => {
                return Err(format!(
                    "mkfs: proto line {}: unknown kind {other}",
                    number + 1
                ))
            }
        }
    }
    Ok(out)
}
