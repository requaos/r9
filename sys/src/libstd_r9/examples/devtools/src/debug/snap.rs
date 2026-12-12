//! `snap` — a portable process snapshot: the `/proc/<pid>/{status,args,
//! regs,mem,…}` files, the text segment and the memory segments in the
//! Plan 9 text format that `acid`, `db` and `snapfs` read.

use std::collections::BTreeMap;
use std::io::Write;

pub const PAGESIZE: usize = 1024;
pub const DATA_FILES: &[&str] =
    &["args", "fd", "fpregs", "noteid", "ns", "proc", "regs", "status", "segment", "kregs"];

/// One page of a memory segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page {
    Zero,
    Raw(Vec<u8>),
    Ref { kind: char, pid: i64, offset: u64 },
}

/// A segment of text or memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub offset: u64,
    pub len: u64,
    pub pages: Vec<Page>,
}

impl Segment {
    pub fn from_bytes(offset: u64, bytes: &[u8]) -> Segment {
        let mut pages = Vec::new();
        for chunk in bytes.chunks(PAGESIZE) {
            pages.push(Page::Raw(chunk.to_vec()));
        }
        Segment { offset, len: bytes.len() as u64, pages }
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for page in &self.pages {
            match page {
                Page::Zero => out.resize(out.len() + PAGESIZE, 0),
                Page::Raw(bytes) => out.extend_from_slice(bytes),
                Page::Ref { .. } => out.resize(out.len() + PAGESIZE, 0),
            }
        }
        out.truncate(self.len as usize);
        out
    }
}

/// One process in a snapshot.
#[derive(Clone, Debug, Default)]
pub struct SnapProc {
    pub pid: i64,
    pub data: BTreeMap<String, Vec<u8>>,
    pub text: Option<Segment>,
    pub mem: Vec<Segment>,
}

impl SnapProc {
    pub fn read_mem(&self, addr: u64, len: usize) -> Option<Vec<u8>> {
        for segment in &self.mem {
            if addr >= segment.offset && addr + len as u64 <= segment.offset + segment.len {
                let bytes = segment.bytes();
                let at = (addr - segment.offset) as usize;
                return Some(bytes[at..at + len].to_vec());
            }
        }
        None
    }

    pub fn read_u64(&self, addr: u64) -> Option<u64> {
        let bytes = self.read_mem(addr, 8)?;
        let mut word = [0u8; 8];
        word.copy_from_slice(&bytes);
        Some(u64::from_le_bytes(word))
    }

    pub fn data_str(&self, name: &str) -> Option<String> {
        self.data.get(name).map(|b| String::from_utf8_lossy(b).into_owned())
    }

    /// `pc`/`sp` from the `regs` or `kregs` text, accepting amd64 spellings.
    pub fn pc_sp(&self) -> Option<(u64, u64)> {
        let text = self.data_str("regs").or_else(|| self.data_str("kregs"))?;
        let mut pc = None;
        let mut sp = None;
        for line in text.lines() {
            let mut parts = line.split_whitespace();
            let Some(name) = parts.next() else {
                continue;
            };
            let value = parts.next().and_then(parse_number);
            match name {
                "pc" | "rip" | "eip" => pc = value,
                "sp" | "rsp" | "esp" => sp = value,
                _ => {}
            }
        }
        Some((pc?, sp?))
    }
}

fn parse_number(text: &str) -> Option<u64> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()
    } else {
        text.parse().ok()
    }
}

/// A whole snapshot.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub header: String,
    pub procs: Vec<SnapProc>,
}

impl Snapshot {
    pub fn new(header: impl Into<String>) -> Snapshot {
        Snapshot { header: header.into(), procs: Vec::new() }
    }

    pub fn write(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(self.header.as_bytes());
        if !self.header.ends_with('\n') {
            out.push(b'\n');
        }
        for proc in &self.procs {
            for (name, data) in &proc.data {
                out.extend_from_slice(
                    format!("{:<11} {}\n{:<11} ", proc.pid, name, data.len()).as_bytes(),
                );
                out.extend_from_slice(data);
            }
            if let Some(text) = &proc.text {
                out.extend_from_slice(format!("{:<11} text\n", proc.pid).as_bytes());
                write_segment(&mut out, text);
            }
            if !proc.mem.is_empty() {
                out.extend_from_slice(
                    format!("{:<11} mem\n{:<11} ", proc.pid, proc.mem.len()).as_bytes(),
                );
                for segment in &proc.mem {
                    write_segment(&mut out, segment);
                }
            }
        }
        out
    }

    pub fn parse(bytes: &[u8]) -> Result<Snapshot, String> {
        let mut reader = Reader { bytes, at: 0 };
        let header = reader.line();
        let mut procs = Vec::new();
        loop {
            reader.skip_space();
            if reader.at >= bytes.len() {
                break;
            }
            let pid_text = reader.token();
            if pid_text.is_empty() {
                break;
            }
            let pid: i64 = pid_text.parse().map_err(|_| format!("bad pid {pid_text}"))?;
            let name = reader.token();
            if name == "text" {
                let segment = read_segment(&mut reader)?;
                proc_mut(&mut procs, pid).text = Some(segment);
            } else if name == "mem" {
                let count: usize =
                    reader.token().parse().map_err(|_| "bad segment count".to_string())?;
                let mut mem = Vec::new();
                for _ in 0..count {
                    mem.push(read_segment(&mut reader)?);
                }
                proc_mut(&mut procs, pid).mem = mem;
            } else {
                let len_text = reader.token();
                let len: usize = len_text.parse().map_err(|_| "bad data length".to_string())?;
                reader.pad(len_text.len());
                let data = reader.take(len)?;
                proc_mut(&mut procs, pid).data.insert(name, data);
            }
        }
        let mut snapshot = Snapshot { header, procs };
        snapshot.resolve_refs();
        Ok(snapshot)
    }

    /// Resolve shared pages (`m<pid> <offset>`) to their bytes, so the
    /// snapshot reads the same wherever its pages were first written.
    pub fn resolve_refs(&mut self) {
        for _ in 0..4 {
            let mut pages: std::collections::BTreeMap<(i64, u64), Vec<u8>> =
                std::collections::BTreeMap::new();
            for proc in &self.procs {
                for segment in &proc.mem {
                    for (index, page) in segment.pages.iter().enumerate() {
                        let offset = segment.offset + index as u64 * PAGESIZE as u64;
                        match page {
                            Page::Raw(bytes) => {
                                pages.insert((proc.pid, offset), bytes.clone());
                            }
                            Page::Zero => {
                                pages.insert((proc.pid, offset), vec![0; PAGESIZE]);
                            }
                            Page::Ref { .. } => {}
                        }
                    }
                }
            }
            let mut changed = false;
            for proc in &mut self.procs {
                for segment in &mut proc.mem {
                    for (index, page) in segment.pages.iter_mut().enumerate() {
                        let offset = segment.offset + index as u64 * PAGESIZE as u64;
                        let reference = match page {
                            Page::Ref { pid, offset, .. } => Some((*pid, *offset)),
                            _ => None,
                        };
                        if let Some((pid, source)) = reference {
                            if let Some(bytes) = pages.get(&(pid, source)) {
                                *page = Page::Raw(bytes.clone());
                                changed = true;
                            } else if source == offset && pid == proc.pid {
                                *page = Page::Zero;
                                changed = true;
                            }
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    pub fn proc(&self, pid: i64) -> Option<&SnapProc> {
        self.procs.iter().find(|p| p.pid == pid)
    }
}

fn write_segment(out: &mut Vec<u8>, segment: &Segment) {
    out.extend_from_slice(format!("{:<11} {:<11} ", segment.offset, segment.len).as_bytes());
    for page in &segment.pages {
        match page {
            Page::Zero => out.push(b'z'),
            Page::Raw(bytes) => {
                out.push(b'r');
                out.extend_from_slice(bytes);
            }
            Page::Ref { kind, pid, offset } => {
                out.extend_from_slice(format!("{kind}{pid} {offset} ").as_bytes());
            }
        }
    }
}

fn read_segment(reader: &mut Reader) -> Result<Segment, String> {
    let offset = parse_number(&reader.token()).ok_or("bad segment offset")?;
    let len = parse_number(&reader.token()).ok_or("bad segment length")?;
    let npages = if len == 0 { 0 } else { (len as usize).div_ceil(PAGESIZE) };
    let mut pages = Vec::new();
    for i in 0..npages {
        reader.skip_space();
        let Some(kind) = reader.bump() else {
            return Err("short segment".to_string());
        };
        match kind {
            b'z' => pages.push(Page::Zero),
            b'r' => {
                let remaining = len as usize - i * PAGESIZE;
                let take = remaining.min(PAGESIZE);
                pages.push(Page::Raw(reader.take(take)?));
            }
            b'm' | b't' | b'f' => {
                let pid = reader.number_until_space().ok_or("bad page pid")?;
                let offset = reader.number_until_space().ok_or("bad page offset")?;
                pages.push(Page::Ref { kind: kind as char, pid: pid as i64, offset });
            }
            other => return Err(format!("bad page kind {}", other as char)),
        }
    }
    Ok(Segment { offset, len, pages })
}

fn proc_mut(procs: &mut Vec<SnapProc>, pid: i64) -> &mut SnapProc {
    if let Some(index) = procs.iter().position(|p| p.pid == pid) {
        &mut procs[index]
    } else {
        procs.push(SnapProc { pid, ..SnapProc::default() });
        procs.last_mut().unwrap()
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn bump(&mut self) -> Option<u8> {
        let byte = self.bytes.get(self.at).copied()?;
        self.at += 1;
        Some(byte)
    }

    fn skip_space(&mut self) {
        while self.at < self.bytes.len() && self.bytes[self.at].is_ascii_whitespace() {
            self.at += 1;
        }
    }

    fn separator(&mut self) {
        if self.at < self.bytes.len() && self.bytes[self.at].is_ascii_whitespace() {
            self.at += 1;
        }
    }

    /// The `%-11d ` field before binary data: its padding and separator.
    fn pad(&mut self, token_len: usize) {
        let padding = 11usize.saturating_sub(token_len);
        for _ in 0..padding {
            if self.at < self.bytes.len() && self.bytes[self.at] == b' ' {
                self.at += 1;
            }
        }
        self.separator();
    }

    fn line(&mut self) -> String {
        let start = self.at;
        while self.at < self.bytes.len() && self.bytes[self.at] != b'\n' {
            self.at += 1;
        }
        let text = String::from_utf8_lossy(&self.bytes[start..self.at]).into_owned();
        if self.at < self.bytes.len() {
            self.at += 1;
        }
        text
    }

    fn token(&mut self) -> String {
        self.skip_space();
        let start = self.at;
        while self.at < self.bytes.len() && !self.bytes[self.at].is_ascii_whitespace() {
            self.at += 1;
        }
        String::from_utf8_lossy(&self.bytes[start..self.at]).into_owned()
    }

    fn number_until_space(&mut self) -> Option<u64> {
        // The pid and offset follow the type byte without a separator.
        let start = self.at;
        while self.at < self.bytes.len() && !self.bytes[self.at].is_ascii_whitespace() {
            self.at += 1;
        }
        if self.at < self.bytes.len() {
            self.at += 1;
        }
        String::from_utf8_lossy(&self.bytes[start..self.at]).trim().parse().ok()
    }

    fn take(&mut self, len: usize) -> Result<Vec<u8>, String> {
        let end = self.at + len;
        if end > self.bytes.len() {
            return Err("snapshot ends inside data".to_string());
        }
        let bytes = self.bytes[self.at..end].to_vec();
        self.at = end;
        Ok(bytes)
    }
}

/// Capture a host process from `/proc/<pid>/` when the host exposes one.
pub fn capture(pid: i64) -> Result<SnapProc, String> {
    let base = format!("/proc/{pid}");
    if !std::path::Path::new(&base).exists() {
        return Err(format!("/proc/{pid}: no proc filesystem"));
    }
    let mut proc = SnapProc { pid, ..SnapProc::default() };
    for name in DATA_FILES {
        let path = format!("{base}/{name}");
        if let Ok(bytes) = std::fs::read(&path) {
            proc.data.insert((*name).to_string(), bytes);
        }
    }
    let mem = format!("{base}/mem");
    if let Ok(bytes) = std::fs::read(&mem) {
        proc.mem.push(Segment::from_bytes(0, &bytes));
    }
    Ok(proc)
}

pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut output = "/dev/stdout".to_string();
    let mut pids = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" => {
                i += 1;
                if i >= args.len() {
                    let _ = writeln!(err, "snap: -o needs a file");
                    return 2;
                }
                output = args[i].clone();
            }
            arg if arg.starts_with('-') && arg.len() > 1 => {
                let _ = writeln!(err, "snap: unknown option {arg}");
                return 2;
            }
            arg => pids.push(arg.to_string()),
        }
        i += 1;
    }
    if pids.is_empty() {
        let _ = writeln!(err, "usage: snap [-o snapfile] pid...");
        return 2;
    }
    let mut snapshot = Snapshot::new(format!(
        "process snapshot {} {}@{} {} {} \"{}\"",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        std::env::var("USER").unwrap_or_else(|_| "gre".to_string()),
        "r9",
        std::env::consts::ARCH,
        0,
        "r9"
    ));
    for pid in pids {
        match pid.parse::<i64>() {
            Ok(pid) => match capture(pid) {
                Ok(proc) => snapshot.procs.push(proc),
                Err(e) => {
                    let _ = writeln!(err, "snap: {e}");
                    return 1;
                }
            },
            Err(_) => {
                let _ = writeln!(err, "snap: bad pid {pid}");
                return 1;
            }
        }
    }
    let bytes = snapshot.write();
    if output == "/dev/stdout" || output == "-" {
        let _ = out.write_all(&bytes);
        return 0;
    }
    match std::fs::write(&output, bytes) {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(err, "snap: {output}: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_a_synthetic_snapshot() {
        let mut proc = SnapProc { pid: 42, ..SnapProc::default() };
        proc.data.insert("status".to_string(), b"Running".to_vec());
        proc.data.insert("regs".to_string(), b"pc 0x401000\nsp 0x700000\n".to_vec());
        proc.mem.push(Segment::from_bytes(0x700000, &[1, 2, 3, 4]));
        proc.text = Some(Segment::from_bytes(0x401000, &[0x90, 0xc3]));
        let mut snap = Snapshot::new("process snapshot 0 gre@r9 amd64 0 \"r9\"");
        snap.procs.push(proc);
        let bytes = snap.write();
        eprintln!("SNAP2: {:?}", String::from_utf8_lossy(&bytes));
        let back = Snapshot::parse(&bytes).unwrap();
        assert_eq!(back.procs.len(), 1);
        assert_eq!(back.procs[0].read_mem(0x700000, 4).unwrap(), vec![1, 2, 3, 4]);
        assert_eq!(back.procs[0].pc_sp(), Some((0x401000, 0x700000)));
    }
}
