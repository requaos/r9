//! `ar` — the portable (ASCII) Plan 9 archive format: members, their
//! headers, extraction, deletion and the `__.SYMDEF` table of `T`/`D`
//! symbols that the linker reads.

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use object::read::archive::ArchiveFile;

use crate::obj::Object;

pub const ARMAG: &[u8; 8] = b"!<arch>\n";
pub const HDR: usize = 60;
pub const SYMDEF: &str = "__.SYMDEF";

/// One archive member.
#[derive(Clone, Debug)]
pub struct Member {
    pub name: String,
    pub date: u64,
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
    pub data: Vec<u8>,
}

impl Member {
    pub fn object(name: impl Into<String>, data: Vec<u8>) -> Member {
        Member { name: name.into(), date: 0, uid: 0, gid: 0, mode: 0o644, data }
    }
}

/// An archive in memory.
#[derive(Clone, Debug, Default)]
pub struct Archive {
    pub members: Vec<Member>,
}

fn field(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_string()
}

impl Archive {
    /// Parse with `object`: GNU/BSD long names and thin archives included.
    pub fn parse(bytes: &[u8]) -> Result<Archive, String> {
        let file = ArchiveFile::parse(bytes).map_err(|e| e.to_string())?;
        let mut members = Vec::new();
        for member in file.members() {
            let member = member.map_err(|e| e.to_string())?;
            let name = String::from_utf8_lossy(member.name()).trim_end_matches('/').to_string();
            if name.is_empty() || name == SYMDEF {
                continue;
            }
            let data = member.data(bytes).map_err(|e| e.to_string())?.to_vec();
            members.push(Member {
                name,
                date: member.date().unwrap_or(0),
                uid: member.uid().unwrap_or(0) as u32,
                gid: member.gid().unwrap_or(0) as u32,
                mode: member.mode().map(|mode| mode as u32).unwrap_or(0o644),
                data,
            });
        }
        Ok(Archive { members })
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.members.iter().position(|m| m.name == trim_name(name))
    }

    /// Serialize, rebuilding `__.SYMDEF` when `symdef` is set and every
    /// member is an object file carrying `T`/`D` symbols.
    pub fn write(&self, symdef: bool) -> Vec<u8> {
        let members: Vec<&Member> = self.members.iter().filter(|m| m.name != SYMDEF).collect();
        // Collect the symbols first: the table's length decides every
        // member's archive offset.
        let mut symbols: Vec<Vec<(char, String)>> = Vec::new();
        for member in &members {
            let mut found = Vec::new();
            if symdef && let Ok(object) = Object::parse(&member.data) {
                for sym in object.symbols() {
                    if sym.global && (sym.kind == 'T' || sym.kind == 'D') {
                        found.push((sym.kind, sym.name));
                    }
                }
            }
            symbols.push(found);
        }
        let table_len = symbols
            .iter()
            .flat_map(|s| s.iter())
            .map(|(_, name)| 5 + name.len() + 1)
            .sum::<usize>();
        let table_len = if table_len == 0 { 0 } else { table_len + (table_len & 1) };

        let mut body = Vec::new();
        let base = ARMAG.len() + if table_len == 0 { 0 } else { HDR + table_len };
        let mut table: Vec<(char, u64, String)> = Vec::new();
        for (member, found) in members.iter().zip(symbols.iter()) {
            let offset = (base + body.len() + HDR) as u64;
            for (kind, name) in found {
                table.push((*kind, offset, name.clone()));
            }
            push_member(&mut body, member);
        }
        let mut out = Vec::new();
        out.extend_from_slice(ARMAG);
        if table_len != 0 {
            let mut sym = Vec::with_capacity(table_len);
            for (kind, offset, name) in &table {
                sym.push(*kind as u8);
                sym.extend_from_slice(&(*offset as u32).to_le_bytes());
                sym.extend_from_slice(name.as_bytes());
                sym.push(0);
            }
            if sym.len() & 1 != 0 {
                sym.push(0);
            }
            push_member(
                &mut out,
                &Member {
                    name: SYMDEF.to_string(),
                    date: now(),
                    uid: 0,
                    gid: 0,
                    mode: 0o644,
                    data: sym,
                },
            );
        }
        out.extend_from_slice(&body);
        out
    }
}

fn trim_name(name: &str) -> String {
    name.trim_end_matches('/').to_string()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn push_member(out: &mut Vec<u8>, member: &Member) {
    let mut header = [b' '; HDR];
    let name = trim_name(&member.name);
    let name_bytes = name.as_bytes();
    let n = name_bytes.len().min(16);
    header[..n].copy_from_slice(&name_bytes[..n]);
    write_field(&mut header[16..28], &member.date.to_string());
    write_field(&mut header[28..34], &member.uid.to_string());
    write_field(&mut header[34..40], &member.gid.to_string());
    write_field(&mut header[40..48], &format!("{:o}", member.mode));
    write_field(&mut header[48..58], &member.data.len().to_string());
    header[58] = b'`';
    header[59] = b'\n';
    out.extend_from_slice(&header);
    out.extend_from_slice(&member.data);
    if member.data.len() & 1 != 0 {
        out.push(b'\n');
    }
}

fn write_field(dst: &mut [u8], text: &str) {
    let bytes = text.as_bytes();
    let n = bytes.len().min(dst.len());
    dst[..n].copy_from_slice(&bytes[..n]);
    for b in &mut dst[n..] {
        *b = b' ';
    }
}

fn member_data<'a>(bytes: &'a [u8], wanted: &str) -> Option<&'a [u8]> {
    if bytes.len() < 8 || &bytes[..8] != ARMAG {
        return None;
    }
    let mut at = 8;
    while at + HDR <= bytes.len() {
        let header = &bytes[at..at + HDR];
        if &header[58..60] != b"`\n" {
            return None;
        }
        let name = field(&header[0..16]);
        let name = name.trim_end_matches('/');
        let size: usize = field(&header[48..58]).parse().ok()?;
        let start = at + HDR;
        let end = start.checked_add(size)?;
        if end > bytes.len() {
            return None;
        }
        if name == wanted {
            return Some(&bytes[start..end]);
        }
        at = end + (size & 1);
    }
    None
}

/// The `__.SYMDEF` entries of an archive.
///
/// `object` treats the BSD symbol table as special and hides it, and
/// Plan 9's table is not the BSD layout, so the one member is read here.
pub fn symdef(bytes: &[u8]) -> Vec<(char, u64, String)> {
    let Some(data) = member_data(bytes, SYMDEF) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut at = 0;
    while at + 5 < data.len() {
        let kind = data[at] as char;
        let offset =
            u32::from_le_bytes([data[at + 1], data[at + 2], data[at + 3], data[at + 4]]) as u64;
        at += 5;
        let end = data[at..].iter().position(|&b| b == 0).map_or(data.len(), |n| at + n);
        let name = String::from_utf8_lossy(&data[at..end]).into_owned();
        at = end + 1;
        out.push((kind, offset, name));
    }
    out
}

/// The object a member holds, if it is one.
pub fn member_object(member: &Member) -> Option<Object> {
    Object::parse(&member.data).ok()
}

/// `ar`'s command line.
pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut verbose = false;
    let mut create = false;
    let mut update = false;
    let mut set_symdef = false;
    let mut command = None;
    let mut positional: Vec<String> = Vec::new();
    let mut archive_name: Option<String> = None;
    let mut files: Vec<String> = Vec::new();

    for arg in args {
        if archive_name.is_none() && arg.starts_with('-') && arg.len() > 1 {
            for c in arg[1..].chars() {
                match c {
                    'v' => verbose = true,
                    'c' => create = true,
                    'u' => update = true,
                    's' => set_symdef = true,
                    'a' | 'b' | 'i' | 'o' | 'l' | 'T' => positional.push(c.to_string()),
                    'r' | 'q' | 'x' | 't' | 'd' | 'p' | 'm' => command = Some(c),
                    _ => {
                        let _ = writeln!(err, "ar: unknown option {c}");
                        return 2;
                    }
                }
            }
        } else if archive_name.is_none() {
            // A command may be the first word without a dash (`ar r lib.a`),
            // and its modifiers may follow it (`ar rv lib.a`).
            if command.is_none()
                && arg.chars().next().is_some_and(|c| "rqxtdpm".contains(c))
                && arg.chars().all(|c| "rqxtdpmvscuabiloT".contains(c))
            {
                for c in arg.chars() {
                    match c {
                        'v' => verbose = true,
                        'c' => create = true,
                        'u' => update = true,
                        's' => set_symdef = true,
                        'a' | 'b' | 'i' | 'o' | 'l' | 'T' => positional.push(c.to_string()),
                        'r' | 'q' | 'x' | 't' | 'd' | 'p' | 'm' => command = Some(c),
                        _ => {}
                    }
                }
                continue;
            }
            archive_name = Some(arg.clone());
        } else {
            files.push(arg.clone());
        }
    }
    let Some(command) = command else {
        let _ = writeln!(err, "usage: ar [vrxtdps] archive [file ...]");
        return 2;
    };
    let Some(archive_name) = archive_name else {
        let _ = writeln!(err, "ar: no archive named");
        return 2;
    };
    if command == 'r' || command == 'q' {
        // position operands are not needed by the supported commands
        files.retain(|f| {
            !positional.contains(&f.chars().next().map(|c| c.to_string()).unwrap_or_default())
        });
    }

    let existing = std::fs::read(&archive_name).ok();
    let mut archive = match existing.as_deref() {
        Some(bytes) => match Archive::parse(bytes) {
            Ok(a) => a,
            Err(e) => {
                let _ = writeln!(err, "ar: {archive_name}: {e}");
                return 1;
            }
        },
        None => {
            if !create && command != 'r' && command != 'q' {
                let _ = writeln!(err, "ar: {archive_name}: no such archive");
                return 1;
            }
            Archive::default()
        }
    };
    if !create && existing.is_none() && command == 'r' {
        let _ = writeln!(err, "ar: creating {archive_name}");
    }

    let mut status = 0;
    match command {
        't' => {
            for member in &archive.members {
                if member.name == SYMDEF {
                    continue;
                }
                if !files.is_empty() && !files.iter().any(|f| trim_name(f) == member.name) {
                    continue;
                }
                if verbose {
                    let _ = writeln!(
                        out,
                        "{:o} {}/{} {:6} {} {}",
                        member.mode,
                        member.uid,
                        member.gid,
                        member.date,
                        member.data.len(),
                        member.name
                    );
                } else {
                    let _ = writeln!(out, "{}", member.name);
                }
            }
        }
        'p' => {
            for member in &archive.members {
                if member.name == SYMDEF {
                    continue;
                }
                if !files.is_empty() && !files.iter().any(|f| trim_name(f) == member.name) {
                    continue;
                }
                let _ = out.write_all(&member.data);
            }
        }
        'x' => {
            for member in archive.members.clone() {
                if member.name == SYMDEF {
                    continue;
                }
                if !files.is_empty() && !files.iter().any(|f| trim_name(f) == member.name) {
                    continue;
                }
                if member.name.starts_with('/')
                    || member.name.starts_with('\\')
                    || member.name.split('/').any(|p| p == "..")
                {
                    let _ = writeln!(err, "ar: refusing unsafe path {}", member.name);
                    status = 1;
                    continue;
                }
                if verbose {
                    let _ = writeln!(out, "x {}", member.name);
                }
                if let Err(e) = std::fs::write(&member.name, &member.data) {
                    let _ = writeln!(err, "ar: {}: {e}", member.name);
                    status = 1;
                }
            }
        }
        'd' => {
            let before = archive.members.len();
            archive
                .members
                .retain(|m| m.name == SYMDEF || !files.iter().any(|f| trim_name(f) == m.name));
            if archive.members.len() == before && !files.is_empty() {
                let _ = writeln!(err, "ar: no member named {}", files.join(" "));
                status = 1;
            }
        }
        'r' | 'q' => {
            for file in &files {
                let name = trim_name(crate::util::basename(file));
                let data = match std::fs::read(file) {
                    Ok(data) => data,
                    Err(e) => {
                        let _ = writeln!(err, "ar: {file}: {e}");
                        status = 1;
                        continue;
                    }
                };
                let member =
                    Member { name: name.clone(), date: now(), uid: 0, gid: 0, mode: 0o644, data };
                if let Some(index) = archive.find(&name) {
                    if update {
                        let old = &archive.members[index];
                        if old.data == member.data || member.date <= old.date {
                            continue;
                        }
                    }
                    if verbose {
                        let _ = writeln!(out, "r {}", name);
                    }
                    archive.members[index] = member;
                } else {
                    if verbose {
                        let _ = writeln!(out, "a {}", name);
                    }
                    archive.members.push(member);
                }
            }
        }
        _ => unreachable!(),
    }

    if matches!(command, 'r' | 'q' | 'd') || set_symdef {
        let bytes = archive.write(true);
        if let Err(e) = std::fs::write(&archive_name, bytes) {
            let _ = writeln!(err, "ar: {archive_name}: {e}");
            status = 1;
        }
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_members_and_odd_lengths() {
        let mut archive = Archive::default();
        archive.members.push(Member::object("a.o", vec![1, 2, 3]));
        archive.members.push(Member::object("b.o", vec![4, 5]));
        let bytes = archive.write(false);
        let back = Archive::parse(&bytes).unwrap();
        assert_eq!(back.members.len(), 2);
        assert_eq!(back.members[0].data, vec![1, 2, 3]);
        assert_eq!(back.members[1].name, "b.o");
    }

    #[test]
    fn the_header_counts_fields_the_donors_way() {
        assert_eq!(ARMAG, b"!<arch>\n");
        assert_eq!(HDR, 16 + 12 + 6 + 6 + 8 + 10 + 2);
        assert_eq!(crate::util::be32(&[0, 0, 0, 1], 0), 1);
    }

    #[test]
    fn extract_refuses_unsafe_paths() {
        let mut archive = Archive::default();
        archive.members.push(Member::object("../evil.o", vec![1, 2, 3]));
        let bytes = archive.write(false);
        let temp_dir = std::env::temp_dir().join("ar_test_safety");
        let _ = std::fs::create_dir_all(&temp_dir);
        let ar_path = temp_dir.join("test.a");
        std::fs::write(&ar_path, bytes).unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let args = vec!["x".to_string(), ar_path.to_str().unwrap().to_string()];
        let status = main(&args, &mut out, &mut err);
        let _ = std::fs::remove_dir_all(&temp_dir);
        assert_eq!(status, 1);
        let err_str = String::from_utf8_lossy(&err);
        assert!(err_str.contains("refusing unsafe path"), "actual err: {err_str}");
    }
}
