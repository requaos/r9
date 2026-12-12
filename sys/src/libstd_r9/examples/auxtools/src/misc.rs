//! The small `aux/*` helpers: `htmlsanitize`, `lines`, `data2s`,
//! `depend`, `zero`, `reboot`, `mouse`, `rdwr` and `statusbar`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Escape the three HTML metacharacters.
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

const DANGEROUS_TAGS: &[&str] = &[
    "applet", "base", "embed", "frame", "frameset", "iframe", "link", "meta", "object", "script",
    "style",
];

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "keygen", "link", "meta", "param",
    "source", "track", "wbr",
];

const URL_ATTRIBUTES: &[&str] = &[
    "action",
    "background",
    "cite",
    "data",
    "formaction",
    "href",
    "longdesc",
    "poster",
    "src",
    "usemap",
    "xlink:href",
];

/// Sanitise HTML with [`html5gum`]: drop executable elements and their
/// contents, `on*` handlers and script URLs, and re-escape everything else.
pub fn html_sanitize(input: &str) -> String {
    let mut emitter = html5gum::DefaultEmitter::<()>::default();
    emitter.naively_switch_states(true);
    let mut out = String::with_capacity(input.len());
    let mut skipping: Vec<String> = Vec::new();
    for token in html5gum::Tokenizer::new_with_emitter(input, emitter).flatten() {
        match token {
            html5gum::Token::StartTag(tag) => {
                let name = tag_name(tag.name.as_ref());
                if name.is_empty() {
                    continue;
                }
                if is_dangerous(&name) {
                    if !VOID_TAGS.contains(&name.as_str()) {
                        skipping.push(name);
                    }
                    continue;
                }
                if !skipping.is_empty() {
                    continue;
                }
                out.push('<');
                out.push_str(&name);
                for (attribute, value) in &tag.attributes {
                    let attribute = attribute_name(attribute.as_ref());
                    if attribute.is_empty()
                        || attribute.starts_with("on")
                        || attribute == "srcdoc"
                        || attribute == "style"
                    {
                        continue;
                    }
                    let value = String::from_utf8_lossy(value.value.as_ref());
                    if URL_ATTRIBUTES.contains(&attribute.as_str()) && !safe_url(&value) {
                        continue;
                    }
                    out.push(' ');
                    out.push_str(&attribute);
                    out.push_str("=\"");
                    escape_attribute(&value, &mut out);
                    out.push('"');
                }
                if tag.self_closing && !VOID_TAGS.contains(&name.as_str()) {
                    out.push_str("/>");
                } else {
                    out.push('>');
                }
            }
            html5gum::Token::EndTag(tag) => {
                let name = tag_name(tag.name.as_ref());
                if is_dangerous(&name) {
                    if let Some(position) = skipping.iter().rposition(|open| *open == name) {
                        skipping.truncate(position);
                    }
                    continue;
                }
                if !skipping.is_empty() || VOID_TAGS.contains(&name.as_str()) {
                    continue;
                }
                out.push_str("</");
                out.push_str(&name);
                out.push('>');
            }
            html5gum::Token::String(text) => {
                if skipping.is_empty() {
                    out.push_str(&html_escape(&String::from_utf8_lossy(text.value.as_ref())));
                }
            }
            html5gum::Token::Comment(_)
            | html5gum::Token::Doctype(_)
            | html5gum::Token::ProcessingInstruction(_)
            | html5gum::Token::Error(_) => {}
        }
    }
    out
}

fn is_dangerous(name: &str) -> bool {
    DANGEROUS_TAGS.contains(&name)
}

fn tag_name(name: &[u8]) -> String {
    String::from_utf8_lossy(name)
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ':'))
        .collect::<String>()
        .to_ascii_lowercase()
}

fn attribute_name(name: &[u8]) -> String {
    String::from_utf8_lossy(name)
        .chars()
        .filter(|ch| !ch.is_ascii_control() && !matches!(ch, '"' | '\'' | '>' | '<' | '='))
        .collect::<String>()
        .to_ascii_lowercase()
}

fn safe_url(value: &str) -> bool {
    let normalized: String = value
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace() && !ch.is_ascii_control())
        .collect::<String>()
        .to_ascii_lowercase();
    !(normalized.starts_with("javascript:")
        || normalized.starts_with("vbscript:")
        || normalized.starts_with("data:"))
}

fn escape_attribute(value: &str, out: &mut String) {
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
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
    fn html_sanitize_keeps_safe_markup_and_escapes_text() {
        assert_eq!(
            html_sanitize("<p>Hello <b>world</b> &amp; all</p>"),
            "<p>Hello <b>world</b> &amp; all</p>"
        );
        assert_eq!(html_sanitize("1 < 2 & 3 > 2"), "1 &lt; 2 &amp; 3 &gt; 2");
        assert_eq!(html_sanitize("&lt;script&gt;"), "&lt;script&gt;");
        assert_eq!(html_sanitize("<br><img src=\"x.png\">"), "<br><img src=\"x.png\">");
    }

    #[test]
    fn html_sanitize_strips_script_style_and_iframe_contents() {
        let sanitized = html_sanitize(
            "a<script>alert('x')</script>b<style>p{color:red}</style>\
             c<iframe src=\"https://evil\">frame</iframe>d",
        );
        assert_eq!(sanitized, "abcd");
        assert!(!sanitized.contains("alert"));
        assert!(!sanitized.contains("color"));
        assert!(!sanitized.contains("evil"));
        assert_eq!(html_sanitize("<SCRIPT>alert(1)</SCRIPT>x"), "x");
    }

    #[test]
    fn html_sanitize_drops_event_handlers_even_with_quoted_angles() {
        let sanitized = html_sanitize(
            "<img src=x onerror=\"alert('>') \" ONLOAD='steal()'><b onclick=x>ok</b>",
        );
        assert_eq!(sanitized, "<img src=\"x\"><b>ok</b>");
        assert!(!sanitized.to_ascii_lowercase().contains("onerror"));
        assert!(!sanitized.to_ascii_lowercase().contains("onload"));
        assert!(!sanitized.to_ascii_lowercase().contains("onclick"));
    }

    #[test]
    fn html_sanitize_drops_javascript_urls_even_entity_encoded() {
        for link in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "java\tscript:alert(1)",
            "java&#115;cript:alert(1)",
            "javascript&colon;alert(1)",
            "&#x6a;avascript:alert(1)",
            "  javascript:alert(1)",
        ] {
            let html = format!("<a href=\"{link}\">click</a>");
            let sanitized = html_sanitize(&html);
            assert_eq!(sanitized, "<a>click</a>", "{link}");
        }
        assert_eq!(
            html_sanitize("<a href=\"https://example.com/?a=1&amp;b=2\">ok</a>"),
            "<a href=\"https://example.com/?a=1&amp;b=2\">ok</a>"
        );
        assert_eq!(html_sanitize("<a href=\"vbscript:x\">v</a>"), "<a>v</a>");
        assert_eq!(html_sanitize("<div style=\"x\">s</div>"), "<div>s</div>");
        assert_eq!(html_sanitize("<iframe srcdoc=\"<b>x</b>\">y</iframe>"), "");
    }

    #[test]
    fn html_sanitize_handles_unterminated_and_nested_scripts() {
        assert_eq!(html_sanitize("<script>one<b>two</b></script>three"), "three");
        assert_eq!(html_sanitize("<script>one<script>two</script>"), "");
        assert_eq!(html_sanitize("<script/>hidden</script>shown"), "shown");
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
