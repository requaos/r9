//! Bytes, lines, numbers and files shared by the commands.

use std::io::{self, BufRead, Read, Write};
use std::path::Path;

#[cfg(target_os = "r9")]
use std::os::r9::fs::PermissionsExt;
#[cfg(all(unix, not(target_os = "r9")))]
use std::os::unix::fs::PermissionsExt;

/// Every byte of `name`, or the standard input for `-`.
pub fn read_source(name: &str, stdin: &mut dyn Read) -> io::Result<Vec<u8>> {
    if name == "-" {
        let mut bytes = Vec::new();
        stdin.read_to_end(&mut bytes)?;
        Ok(bytes)
    } else {
        std::fs::read(name)
    }
}

/// Lines without their newlines; a final newline does not make an empty
/// last line.
pub fn lines(bytes: &[u8]) -> Vec<Vec<u8>> {
    if bytes.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Vec<u8>> = bytes.split(|&byte| byte == b'\n').map(<[u8]>::to_vec).collect();
    if bytes.last() == Some(&b'\n') {
        out.pop();
    }
    out
}

/// The same, lossily as text.
pub fn lines_text(bytes: &[u8]) -> Vec<String> {
    lines(bytes)
        .into_iter()
        .map(|line| String::from_utf8_lossy(&line).into_owned())
        .collect()
}

pub fn write_line(out: &mut dyn Write, line: &[u8]) -> io::Result<()> {
    out.write_all(line)?;
    out.write_all(b"\n")
}

pub fn write_lines(out: &mut dyn Write, lines: &[Vec<u8>]) -> io::Result<()> {
    for line in lines {
        write_line(out, line)?;
    }
    Ok(())
}

pub fn basename(path: &str) -> &str {
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path)
}

pub fn dirname(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(index) => &path[..index],
        None => ".",
    }
}

/// Words at ASCII whitespace.
pub fn words(text: &str) -> Vec<&str> {
    text.split_whitespace().collect()
}

/// Fields at one separator, empty ones kept.
pub fn fields(text: &str, separator: char) -> Vec<String> {
    text.split(separator).map(str::to_string).collect()
}

/// `strtol(..., 0)`: 0x hex, a leading 0 octal, else decimal.
pub fn parse_number(text: &str, radix: u32, auto: bool) -> Option<u64> {
    let text = text.trim();
    if auto && (text.starts_with("0x") || text.starts_with("0X")) {
        let digits = &text[2..];
        return u64::from_str_radix(if digits.is_empty() { "0" } else { digits }, 16).ok();
    }
    if auto && text.len() > 1 && text.starts_with('0') {
        return u64_from(&text[1..], 8);
    }
    u64::from_str_radix(text, radix).ok()
}

fn u64_from(digits: &str, radix: u32) -> Option<u64> {
    u64::from_str_radix(digits, radix).ok()
}

/// A decimal or 0x/0 prefixed integer with a sign.
pub fn parse_int(text: &str) -> Option<i64> {
    let text = text.trim();
    let (sign, body) = match text.as_bytes().first() {
        Some(b'-') => (-1, &text[1..]),
        Some(b'+') => (1, &text[1..]),
        _ => (1, text),
    };
    parse_number(body, 10, true).map(|value| sign * value as i64)
}

/// The octal mode `chmod`'s numeric form takes.
pub fn parse_mode(text: &str) -> Option<u32> {
    let text = text.strip_prefix("0o").unwrap_or(text);
    u32::from_str_radix(text, 8).ok().filter(|mode| *mode <= 0o7777)
}

pub fn permission_mode(metadata: &std::fs::Metadata) -> u32 {
    mode_word(metadata) & 0o777
}

/// The whole mode word, its type and Plan 9 flags included.
pub fn mode_word(metadata: &std::fs::Metadata) -> u32 {
    metadata.permissions().mode()
}

/// Set a whole mode word; a host keeps its nine permission bits.
pub fn set_mode_word(path: &Path, mode: u32) -> io::Result<()> {
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(mode);
    std::fs::set_permissions(path, permissions)
}

pub fn set_permission_mode(path: &Path, mode: u32) -> io::Result<()> {
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(mode);
    std::fs::set_permissions(path, permissions)
}

pub fn mtime_seconds(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

pub fn set_mtime(path: &Path, seconds: i64) -> io::Result<()> {
    let file = std::fs::OpenOptions::new().write(true).open(path)?;
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds.max(0) as u64);
    file.set_modified(time)
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// Read a text file as lines, or empty if it cannot be read.
pub fn read_lines(path: &str) -> Vec<String> {
    std::fs::read(path).map(|bytes| lines_text(&bytes)).unwrap_or_default()
}

/// A whole stream, split at ASCII whitespace.
pub fn read_words(reader: &mut dyn BufRead) -> io::Result<Vec<String>> {
    let mut text = String::new();
    reader.read_to_string(&mut text)?;
    Ok(text.split_whitespace().map(str::to_string).collect())
}

/// A temporary directory for a command's tests, removed by the caller.
#[cfg(test)]
pub fn scratch(label: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "r9-coreutils2-{}-{label}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[cfg(test)]
pub fn remove_scratch(path: &Path) {
    let _ = std::fs::remove_dir_all(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_keep_interior_empties_and_drop_one_final_newline() {
        assert_eq!(lines(b""), Vec::<Vec<u8>>::new());
        assert_eq!(lines(b"\n"), vec![Vec::<u8>::new()]);
        assert_eq!(lines(b"a\nb"), vec![b"a".to_vec(), b"b".to_vec()]);
        assert_eq!(lines(b"a\n\nb\n"), vec![b"a".to_vec(), Vec::new(), b"b".to_vec()]);
    }

    #[test]
    fn numbers_are_strtols() {
        assert_eq!(parse_number("10", 10, true), Some(10));
        assert_eq!(parse_number("0x10", 10, true), Some(16));
        assert_eq!(parse_number("010", 10, true), Some(8));
        assert_eq!(parse_number("08", 10, true), None);
        assert_eq!(parse_int("-42"), Some(-42));
        assert_eq!(parse_mode("0755"), Some(0o755));
        assert_eq!(parse_mode("999"), None);
    }

    #[test]
    fn paths_split_as_the_donor() {
        assert_eq!(basename("/a/b/"), "b");
        assert_eq!(basename("/"), "/");
        assert_eq!(dirname("/a/b"), "/a");
        assert_eq!(dirname("b"), ".");
        assert_eq!(dirname("/b"), "/");
    }
}
