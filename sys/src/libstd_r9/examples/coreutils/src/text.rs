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

/// A named input read as it arrives, as Bio reads it: the standard input
/// for `-`, otherwise the file through its own buffer.
pub enum Input<'a> {
    Stdin(&'a mut dyn BufRead),
    File(io::BufReader<std::fs::File>),
}

impl io::Read for Input<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Input::Stdin(stdin) => stdin.read(buf),
            Input::File(file) => file.read(buf),
        }
    }
}

impl BufRead for Input<'_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        match self {
            Input::Stdin(stdin) => stdin.fill_buf(),
            Input::File(file) => file.fill_buf(),
        }
    }

    fn consume(&mut self, amount: usize) {
        match self {
            Input::Stdin(stdin) => stdin.consume(amount),
            Input::File(file) => file.consume(amount),
        }
    }
}

/// Open `name` for streaming; `-` is the standard input.
pub fn open_input<'a>(name: &str, stdin: &'a mut dyn BufRead) -> io::Result<Input<'a>> {
    if name == "-" {
        Ok(Input::Stdin(stdin))
    } else {
        std::fs::File::open(name).map(|file| Input::File(io::BufReader::new(file)))
    }
}

/// The next line into `line`, its newline dropped (`Brdline`): `None` at
/// the end, otherwise whether the line had a newline.  It reads no further
/// than the newline, so a caller that stops early leaves the rest unread.
pub fn next_line(source: &mut dyn BufRead, line: &mut Vec<u8>) -> io::Result<Option<bool>> {
    line.clear();
    if source.read_until(b'\n', line)? == 0 {
        return Ok(None);
    }
    if line.last() == Some(&b'\n') {
        line.pop();
        Ok(Some(true))
    } else {
        Ok(Some(false))
    }
}

/// The standard input as its own unbuffered descriptor, for the commands
/// that must leave unread bytes to the next process (`read`) or keep the
/// writer's record boundaries (`dd`).
pub fn raw_stdin() -> io::Result<std::fs::File> {
    use std::os::fd::AsFd;
    io::stdin().as_fd().try_clone_to_owned().map(std::fs::File::from)
}

/// The stat(5) record of a file, as `walk -e` and `du` print it.  On a
/// host the inode stands for the qid path and owners are numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stat {
    pub qid_path: u64,
    pub qid_vers: u32,
    pub qid_type: u8,
    pub dev: u64,
    pub kind: u16,
    pub mode: u32,
    pub atime: u64,
    pub mtime: u64,
    pub length: u64,
    pub uid: String,
    pub gid: String,
    pub muid: String,
}

pub const QTDIR: u8 = 0x80;
pub const QTTMP: u8 = 0x04;
pub const DMDIR: u32 = 0x8000_0000;
pub const DMEXEC: u32 = 0x1;

impl Stat {
    pub fn is_dir(&self) -> bool {
        self.qid_type & QTDIR != 0
    }

    /// du.c's and walk.c's `seen` key: the qid path, type and dev.
    pub fn identity(&self) -> (u64, u16, u64) {
        (self.qid_path, self.kind, self.dev)
    }
}

#[cfg(target_os = "r9")]
pub fn stat_of(metadata: &std::fs::Metadata) -> Stat {
    use std::os::r9::fs::MetadataExt;
    let qid = metadata.qid();
    Stat {
        qid_path: qid.path,
        qid_vers: qid.vers,
        qid_type: qid.typ,
        dev: u64::from(metadata.dev()),
        kind: metadata.type_(),
        mode: metadata.mode(),
        atime: u64::from(metadata.atime()),
        mtime: u64::from(metadata.mtime()),
        length: metadata.length(),
        uid: metadata.uid().to_string_lossy().into_owned(),
        gid: metadata.gid().to_string_lossy().into_owned(),
        muid: metadata.muid().to_string_lossy().into_owned(),
    }
}

#[cfg(all(unix, not(target_os = "r9")))]
pub fn stat_of(metadata: &std::fs::Metadata) -> Stat {
    use std::os::unix::fs::MetadataExt;
    let directory = metadata.is_dir();
    Stat {
        qid_path: metadata.ino(),
        qid_vers: 0,
        qid_type: if directory { QTDIR } else { 0 },
        dev: metadata.dev(),
        kind: 0,
        mode: (metadata.mode() & 0o777) | if directory { DMDIR } else { 0 },
        atime: metadata.atime().max(0) as u64,
        mtime: metadata.mtime().max(0) as u64,
        length: metadata.len(),
        uid: metadata.uid().to_string(),
        gid: metadata.gid().to_string(),
        muid: metadata.uid().to_string(),
    }
}

/// libc's `%q` with `needsrcquote`: a word rc reads back as itself.
pub fn rc_quote(word: &str) -> String {
    let needs =
        word.is_empty() || word.chars().any(|ch| ch <= ' ' || "`^#*[]=|\\'?{}()<>$&;".contains(ch));
    if !needs {
        return word.to_string();
    }
    format!("'{}'", word.replace('\'', "''"))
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

/// Streaming probes for the commands' tests: an input that notes what had
/// been written before each further read, and one that never ends.
#[cfg(test)]
pub mod feed {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io::{self, BufRead, Read, Write};
    use std::rc::Rc;

    #[derive(Clone, Default)]
    pub struct Shared(pub Rc<RefCell<Vec<u8>>>);

    impl Shared {
        pub fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.borrow()).into_owned()
        }
    }

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Hands out one chunk per fill.  `seen[i]` is the output as it stood
    /// when chunk `i` was asked for (the last entry is the ask for EOF).
    pub struct Feed {
        chunks: VecDeque<Vec<u8>>,
        current: Vec<u8>,
        at: usize,
        out: Shared,
        pub seen: Rc<RefCell<Vec<String>>>,
    }

    impl Feed {
        pub fn new(chunks: &[&[u8]], out: &Shared) -> Feed {
            Feed {
                chunks: chunks.iter().map(|chunk| chunk.to_vec()).collect(),
                current: Vec::new(),
                at: 0,
                out: out.clone(),
                seen: Rc::default(),
            }
        }
    }

    impl Read for Feed {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let available = self.fill_buf()?;
            let count = available.len().min(buf.len());
            buf[..count].copy_from_slice(&available[..count]);
            self.consume(count);
            Ok(count)
        }
    }

    impl BufRead for Feed {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            if self.at == self.current.len() {
                self.seen.borrow_mut().push(self.out.text());
                self.current = self.chunks.pop_front().unwrap_or_default();
                self.at = 0;
            }
            Ok(&self.current[self.at..])
        }

        fn consume(&mut self, amount: usize) {
            self.at += amount;
        }
    }

    /// `line` forever, one line per fill; reading more than `limit` bytes
    /// panics, so a command that runs to EOF fails its test.
    pub struct Endless {
        pub line: Vec<u8>,
        at: usize,
        pub served: usize,
        limit: usize,
    }

    impl Endless {
        pub fn new(line: &str, limit: usize) -> Endless {
            Endless { line: line.as_bytes().to_vec(), at: 0, served: 0, limit }
        }
    }

    impl Read for Endless {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let available = self.fill_buf()?;
            let count = available.len().min(buf.len());
            buf[..count].copy_from_slice(&available[..count]);
            self.consume(count);
            Ok(count)
        }
    }

    impl BufRead for Endless {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            if self.at == self.line.len() {
                self.at = 0;
            }
            assert!(self.served <= self.limit, "read {} bytes of an endless input", self.served);
            Ok(&self.line[self.at..])
        }

        fn consume(&mut self, amount: usize) {
            self.at += amount;
            self.served += amount;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_line_stops_at_the_newline() {
        let mut source = io::Cursor::new(b"a\nb".to_vec());
        let mut line = Vec::new();
        assert_eq!(next_line(&mut source, &mut line).unwrap(), Some(true));
        assert_eq!(line, b"a");
        assert_eq!(source.position(), 2);
        assert_eq!(next_line(&mut source, &mut line).unwrap(), Some(false));
        assert_eq!(line, b"b");
        assert_eq!(next_line(&mut source, &mut line).unwrap(), None);
    }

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
