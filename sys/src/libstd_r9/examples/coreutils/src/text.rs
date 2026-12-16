//! Bytes, lines and files shared by the commands.

use std::io::{self, BufRead, Write};

#[cfg(target_os = "r9")]
use std::os::r9::fs::PermissionsExt;
#[cfg(all(unix, not(target_os = "r9")))]
use std::os::unix::fs::PermissionsExt;

/// Every byte of `name`, or of the standard input for `-` and for no
/// name.  `None` is the standard input's own.
pub fn read_source(name: &str, stdin: &mut dyn BufRead) -> io::Result<Vec<u8>> {
    if name == "-" {
        let mut bytes = Vec::new();
        stdin.read_to_end(&mut bytes)?;
        Ok(bytes)
    } else {
        std::fs::read(name)
    }
}

/// Lines without their newlines; a final newline does not make an empty
/// last line, and an empty input has no lines.
pub fn lines(bytes: &[u8]) -> Vec<Vec<u8>> {
    if bytes.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Vec<u8>> = bytes.split(|&b| b == b'\n').map(|line| line.to_vec()).collect();
    if bytes.last() == Some(&b'\n') {
        out.pop();
    }
    out
}

/// One line and its newline.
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

/// `true` for the names a command reads from the standard input.
pub fn is_stdin(name: &str) -> bool {
    name == "-"
}

/// The last element of a path, with `/` as the separator.
pub fn basename(path: &str) -> &str {
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path)
}

/// Parse an unsigned number in `radix`, with a leading `0x` for hex or a
/// leading `0` for octal when `auto` is set, as `strtol(..., 0)` would.
pub fn parse_number(text: &str, radix: u32, auto: bool) -> Option<u64> {
    let text = text.trim();
    if auto && (text.starts_with("0x") || text.starts_with("0X")) {
        let digits = &text[2..];
        return u64::from_str_radix(if digits.is_empty() { "0" } else { digits }, 16).ok();
    }
    if auto && text.len() > 1 && text.starts_with('0') {
        return u64::from_str_radix(&text[1..], 8).ok();
    }
    u64::from_str_radix(text, radix).ok()
}

/// The decimal file mode `mkdir -m` takes: leading zero means octal.
pub fn parse_mode(text: &str) -> Option<u32> {
    let text = text.strip_prefix("0o").unwrap_or(text);
    u32::from_str_radix(text, 8).ok().filter(|mode| *mode <= 0o7777)
}

/// The permission bits of a file, without its type bits.
pub fn permission_mode(metadata: &std::fs::Metadata) -> u32 {
    metadata.permissions().mode() & 0o7777
}

/// Set a file's nine permission bits, keeping the rest of its mode word:
/// on r9 DMDIR, DMAPPEND, DMEXCL and DMTMP stay as the file has them.
pub fn set_permission_mode(path: &std::path::Path, mode: u32) -> io::Result<()> {
    let mut permissions = std::fs::metadata(path)?.permissions();
    if cfg!(target_os = "r9") {
        permissions.set_mode((permissions.mode() & !0o777) | (mode & 0o777));
    } else {
        permissions.set_mode(mode & 0o7777);
    }
    std::fs::set_permissions(path, permissions)
}

/// The same, lossily as text.
pub fn lines_text(bytes: &[u8]) -> Vec<String> {
    lines(bytes).into_iter().map(|line| String::from_utf8_lossy(&line).into_owned()).collect()
}

/// The directory part of a path, as `cleanname` and `fcp` want it.
pub fn dirname(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(index) => &path[..index],
        None => ".",
    }
}

/// The whole mode word, its type and Plan 9 flags included.
pub fn mode_word(metadata: &std::fs::Metadata) -> u32 {
    metadata.permissions().mode()
}

/// Set a whole mode word, as a nulldir `wstat` of the mode does (r9's std
/// keeps DMDIR as the file has it); a host takes its permission bits.
pub fn set_mode_word(path: &std::path::Path, mode: u32) -> io::Result<()> {
    std::fs::set_permissions(path, host_mode(mode))
}

/// The `Permissions` a mode word asks for: the whole word on r9, the
/// permission bits on a host.
fn host_mode(mode: u32) -> std::fs::Permissions {
    let mode = if cfg!(target_os = "r9") { mode } else { mode & 0o7777 };
    std::fs::Permissions::from_mode(mode)
}

/// Harvey's `dirfwstat` after a copy (`cp -x`, `fcp -x`, `mv`): the
/// source's mtime and its whole mode word, on the open target.
pub fn stamp(
    file: &std::fs::File,
    mode: u32,
    mtime: Option<std::time::SystemTime>,
) -> io::Result<()> {
    if let Some(mtime) = mtime {
        file.set_times(std::fs::FileTimes::new().set_modified(mtime))?;
    }
    file.set_permissions(host_mode(mode))
}

pub fn mtime_seconds(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// `seconds` since the epoch as a `SystemTime`.
pub fn epoch_time(seconds: u64) -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds)
}

/// Harvey's `dirwstat` of a nulldir carrying only the mtime: by name, so a
/// directory or a file not open for writing takes it too.
pub fn set_mtime(path: &std::path::Path, seconds: u64) -> io::Result<()> {
    std::fs::set_times(path, std::fs::FileTimes::new().set_modified(epoch_time(seconds)))
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// A temporary directory for a command's tests, removed by the caller.
#[cfg(test)]
pub fn scratch(label: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "r9-coreutils-{}-{label}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[cfg(test)]
pub fn remove_scratch(path: &std::path::Path) {
    let _ = std::fs::remove_dir_all(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_keep_empty_interior_lines_and_drop_one_final_newline() {
        assert_eq!(lines(b""), Vec::<Vec<u8>>::new());
        assert_eq!(lines(b"\n"), vec![Vec::<u8>::new()]);
        assert_eq!(lines(b"a\nb"), vec![b"a".to_vec(), b"b".to_vec()]);
        assert_eq!(lines(b"a\nb\n"), vec![b"a".to_vec(), b"b".to_vec()]);
        assert_eq!(lines(b"a\n\nb\n"), vec![b"a".to_vec(), Vec::new(), b"b".to_vec()]);
    }

    #[test]
    fn names_and_numbers() {
        assert_eq!(basename("/a/b/c"), "c");
        assert_eq!(basename("c"), "c");
        assert_eq!(basename("/a/b/"), "b");
        assert_eq!(parse_mode("0755"), Some(0o755));
        assert_eq!(parse_mode("0o644"), Some(0o644));
        assert_eq!(parse_mode("999"), None);
        assert_eq_parse();
    }

    fn assert_eq_parse() {
        assert_eq!(parse_number("12", 10, false), Some(12));
        assert_eq!(parse_number("0x10", 10, true), Some(16));
        assert_eq!(parse_number("010", 10, true), Some(8));
        assert_eq!(parse_number("x", 10, false), None);
    }
}
