//! The small `aux/*` helpers: `htmlsanitize`, `lines`, `data2s`,
//! `depend`, `zero`, `reboot`, `mouse`, `rdwr` and `statusbar`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Escape the three HTML metacharacters, as `aux/htmlsanitize` does.
pub fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Copy every line unchanged.
pub fn copy_lines<R: BufRead, W: Write>(mut input: R, output: &mut W) -> io::Result<u64> {
    let mut total = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = input.read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(total);
        }
        output.write_all(&line)?;
        total += read as u64;
    }
}

/// Convert bytes to Plan 9 assembler `DATA` records.
pub fn data2s(name: &str, data: &[u8]) -> String {
    let mut out = String::new();
    let original = data.len();
    let mut at = 0;
    while at < data.len() {
        out.push_str(&format!("DATA {name}code+{at}(SB)/8, $\""));
        for offset in 0..8 {
            match data.get(at + offset) {
                Some(0) | None => out.push_str("\\z"),
                Some(byte) => out.push_str(&format!("\\{byte:o}o")),
            }
        }
        out.push_str("\"\n");
        at += 8;
    }
    let padded = data.len().div_ceil(8) * 8;
    out.push_str(&format!("GLOBL {name}code+0(SB), ${padded}\n"));
    out.push_str(&format!("GLOBL {name}len+0(SB), $4\n"));
    out.push_str(&format!("DATA {name}len+0(SB)/4, ${original}\n"));
    out
}

/// Extract `#include "..."` names from C source.
pub fn parse_includes(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        let Some(rest) = line.strip_prefix("#include") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix('"') else {
            continue;
        };
        if let Some((name, _)) = rest.split_once('"') {
            out.push(name.to_owned());
        }
    }
    out
}

/// Resolve a source file's local includes recursively.
pub fn dependencies(path: &Path, search: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    collect_dependencies(path, search, &mut seen, &mut out)?;
    Ok(out)
}

fn collect_dependencies(
    path: &Path,
    search: &[PathBuf],
    seen: &mut BTreeSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) -> io::Result<()> {
    if !seen.insert(path.to_path_buf()) {
        return Ok(());
    }
    let text = std::fs::read_to_string(path)?;
    for include in parse_includes(&text) {
        let mut candidates = vec![path.parent().unwrap_or_else(|| Path::new(".")).join(&include)];
        candidates.extend(search.iter().map(|dir| dir.join(&include)));
        if let Some(found) = candidates.into_iter().find(|candidate| candidate.is_file()) {
            collect_dependencies(&found, search, seen, out)?;
            out.push(found);
        }
    }
    Ok(())
}

/// Render a `mk` rule.
pub fn depend_rule(target: &Path, deps: &[PathBuf]) -> String {
    let mut out = target.display().to_string();
    out.push(':');
    for dep in deps {
        out.push(' ');
        out.push_str(&dep.display().to_string());
    }
    out.push('\n');
    out
}

/// Copy standard input up to but not including the first zero byte.
pub fn zero_prefix<R: Read, W: Write>(mut input: R, output: &mut W) -> io::Result<u64> {
    let mut total = 0;
    let mut buffer = [0u8; 4096];
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            return Ok(total);
        }
        if let Some(zero) = buffer[..read].iter().position(|&byte| byte == 0) {
            output.write_all(&buffer[..zero])?;
            return Ok(total + zero as u64);
        }
        output.write_all(&buffer[..read])?;
        total += read as u64;
    }
}

/// Write the reboot word to `#c/reboot`.
pub fn reboot(sink: &mut dyn Write) -> io::Result<()> {
    sink.write_all(b"reboot")?;
    sink.flush()
}

/// Reboot through a file path.
pub fn reboot_file(path: &Path) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).open(path)?;
    reboot(&mut file)
}

/// One PS/2 mouse packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MouseEvent {
    /// Button bits: 1 left, 2 middle, 4 right.
    pub buttons: u8,
    /// Horizontal motion, -256..255.
    pub dx: i16,
    /// Vertical motion, -256..255.
    pub dy: i16,
}

impl MouseEvent {
    /// The Plan 9 `mouse` line: `m dx dy buttons`.
    pub fn to_line(self) -> String {
        format!("m {} {} {}\n", self.dx, self.dy, self.buttons)
    }
}

/// A three-byte PS/2 mouse decoder.
#[derive(Clone, Debug, Default)]
pub struct MouseDecoder {
    buffer: [u8; 3],
    at: usize,
}

impl MouseDecoder {
    /// A decoder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one byte; a completed packet answers an event.
    pub fn feed(&mut self, byte: u8) -> Option<MouseEvent> {
        if self.at == 0 && byte & 0x08 == 0 {
            return None;
        }
        self.buffer[self.at] = byte;
        self.at += 1;
        if self.at < 3 {
            return None;
        }
        self.at = 0;
        let flags = self.buffer[0];
        let mut dx = i16::from(self.buffer[1]);
        let mut dy = i16::from(self.buffer[2]);
        if flags & 0x10 != 0 {
            dx -= 256;
        }
        if flags & 0x20 != 0 {
            dy -= 256;
        }
        Some(MouseEvent { buttons: flags & 0x07, dx, dy })
    }
}

/// One read/write round trip on a file: rewrite `input`, then read it back.
pub fn rdwr_once<S: Read + Write + Seek>(stream: &mut S, input: &[u8]) -> io::Result<Vec<u8>> {
    stream.seek(SeekFrom::Start(0))?;
    stream.write_all(input)?;
    stream.flush()?;
    stream.seek(SeekFrom::Start(0))?;
    let mut out = Vec::new();
    stream.read_to_end(&mut out)?;
    Ok(out)
}

/// A textual status bar.
#[derive(Clone, Debug, Default)]
pub struct StatusBar {
    /// The work total.
    pub total: u64,
    /// The work done.
    pub done: u64,
    /// When the work started, Unix seconds.
    pub started: i64,
    /// The current time, Unix seconds.
    pub now: i64,
}

impl StatusBar {
    /// The completed fraction, 0..1.
    pub fn fraction(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        (self.done as f64 / self.total as f64).clamp(0.0, 1.0)
    }

    /// The completion rate in units per second.
    pub fn rate(&self) -> f64 {
        let elapsed = (self.now - self.started).max(1) as f64;
        self.done as f64 / elapsed
    }

    /// Render a bar of the given width.
    pub fn render(&self, width: usize) -> String {
        let width = width.max(4);
        let inner = width - 2;
        let filled = (self.fraction() * inner as f64).round() as usize;
        let mut out = String::with_capacity(width + 24);
        out.push('[');
        for index in 0..inner {
            out.push(if index < filled { '#' } else { '-' });
        }
        out.push(']');
        out.push_str(&format!(" {:>3.0}% {:>6.2}/s", self.fraction() * 100.0, self.rate()));
        out
    }
}

/// A tiny append-only log, for tools that need one.
#[derive(Clone, Debug, Default)]
pub struct Log {
    /// Lines by tag.
    pub lines: BTreeMap<String, Vec<String>>,
}

impl Log {
    /// Append a line under a tag.
    pub fn add(&mut self, tag: &str, line: impl Into<String>) {
        self.lines.entry(tag.to_owned()).or_default().push(line.into());
    }

    /// Open a log file.
    pub fn open(path: &Path) -> io::Result<File> {
        OpenOptions::new().create(true).append(true).open(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn html_escapes_only_metacharacters() {
        assert_eq!(html_escape("<a & b>"), "&lt;a &amp; b&gt;");
        assert_eq!(html_escape("plain"), "plain");
        assert_eq!(html_escape("café"), "café");
    }

    #[test]
    fn lines_are_copied_byte_for_byte() {
        let mut out = Vec::new();
        let total = copy_lines(Cursor::new(b"one\ntwo\n".to_vec()), &mut out).unwrap();
        assert_eq!(out, b"one\ntwo\n");
        assert_eq!(total, 8);
    }

    #[test]
    fn data2s_emits_plan9_records() {
        let text = data2s("tab", &[1, 0, 0xff]);
        assert!(text.starts_with("DATA tabcode+0(SB)/8, $\"\\1o\\z\\377o\\z\\z\\z\\z\\z\"\n"));
        assert!(text.contains("GLOBL tabcode+0(SB), $8"));
        assert!(text.contains("GLOBL tablen+0(SB), $4"));
        assert!(text.ends_with("DATA tablen+0(SB)/4, $3\n"));
        assert_eq!(
            data2s("empty", &[]),
            "GLOBL emptycode+0(SB), $0\nGLOBL emptylen+0(SB), $4\nDATA emptylen+0(SB)/4, $0\n"
        );
    }

    #[test]
    fn includes_and_dependencies_resolve() {
        use crate::util::TempDir;
        let dir = TempDir::new("depend").unwrap();
        std::fs::write(dir.join("a.c"), "#include \"b.h\"\n#include <stdio.h>\n").unwrap();
        std::fs::write(dir.join("b.h"), "#include \"c.h\"\n").unwrap();
        std::fs::write(dir.join("c.h"), "int x;\n").unwrap();
        assert_eq!(parse_includes("#include \"b.h\"\n#include <x>\n"), vec![String::from("b.h")]);
        let deps = dependencies(&dir.join("a.c"), &[]).unwrap();
        assert_eq!(deps.len(), 2);
        assert!(deps[0].ends_with("c.h"));
        assert!(deps[1].ends_with("b.h"));
        let rule = depend_rule(Path::new("a.o"), &deps);
        assert!(rule.starts_with("a.o: "));
    }

    #[test]
    fn zero_stops_at_the_first_nul() {
        let mut out = Vec::new();
        zero_prefix(Cursor::new(b"abc\0def".to_vec()), &mut out).unwrap();
        assert_eq!(out, b"abc");
        let mut out = Vec::new();
        zero_prefix(Cursor::new(b"no zero".to_vec()), &mut out).unwrap();
        assert_eq!(out, b"no zero");
    }

    #[test]
    fn reboot_writes_the_word() {
        let mut out = Vec::new();
        reboot(&mut out).unwrap();
        assert_eq!(out, b"reboot");
    }

    #[test]
    fn mouse_packets_decode_sign_and_buttons() {
        let mut decoder = MouseDecoder::new();
        assert!(decoder.feed(0x09).is_none());
        assert!(decoder.feed(0x02).is_none());
        let event = decoder.feed(0x03).unwrap();
        assert_eq!(event, MouseEvent { buttons: 1, dx: 2, dy: 3 });
        assert_eq!(event.to_line(), "m 2 3 1\n");
        let mut decoder = MouseDecoder::new();
        decoder.feed(0x08 | 0x10 | 0x20);
        decoder.feed(0xff);
        let event = decoder.feed(0xff).unwrap();
        assert_eq!(event.dx, -1);
        assert_eq!(event.dy, -1);
        let mut decoder = MouseDecoder::new();
        assert!(decoder.feed(0x00).is_none());
        assert!(decoder.feed(0x00).is_none());
    }

    #[test]
    fn rdwr_round_trips_a_cursor() {
        let mut cursor = Cursor::new(Vec::new());
        let data = rdwr_once(&mut cursor, b"hello").unwrap();
        assert_eq!(data, b"hello");
        assert_eq!(cursor.get_ref(), b"hello");
    }

    #[test]
    fn status_bar_renders_and_rates() {
        let bar = StatusBar { total: 100, done: 50, started: 0, now: 10 };
        assert_eq!(bar.fraction(), 0.5);
        assert_eq!(bar.rate(), 5.0);
        let line = bar.render(22);
        assert!(line.starts_with("[##########----------]"));
        assert!(line.contains("50%"));
        assert_eq!(StatusBar::default().fraction(), 0.0);
    }
}
