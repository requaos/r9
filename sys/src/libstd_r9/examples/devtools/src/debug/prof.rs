//! Profilers and tracing: `prof` (the call-tree record stream),
//! `tprof`/`kprof` (pc-sample counters), `ktrace` (a kernel stack),
//! `trace` (scheduler events), and `rdbfs` (a read-only 9P view of a
//! snapshot's memory and process files).

use std::io::{Read, Write};

use crate::debug::snap::{Snapshot, capture};
use crate::obj::Object;
use crate::util::{be32, number};

/// One `prof.out` record: the donor's `Data`, big-endian on the wire.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProfRecord {
    pub down: u16,
    pub right: u16,
    pub pc: u32,
    pub count: u32,
    pub time: u32,
}

pub fn parse_prof(bytes: &[u8]) -> Vec<ProfRecord> {
    bytes
        .chunks_exact(16)
        .map(|c| ProfRecord {
            down: u16::from_be_bytes([c[0], c[1]]),
            right: u16::from_be_bytes([c[2], c[3]]),
            pc: be32(c, 4),
            count: be32(c, 8),
            time: be32(c, 12),
        })
        .collect()
}

fn symbol_name(object: &Object, pc: u32) -> String {
    match object.symbol_at(pc as u64) {
        Some(symbol) => {
            let offset = pc as u64 - symbol.value;
            if offset == 0 { symbol.name } else { format!("{}+0x{offset:x}", symbol.name) }
        }
        None => format!("0x{pc:08x}"),
    }
}

/// Aggregate each function's time.
pub fn flat_profile(records: &[ProfRecord], object: &Object) -> Vec<(String, u64)> {
    let mut table: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
    for record in records {
        *table.entry(symbol_name(object, record.pc)).or_default() += record.time as u64;
    }
    let mut out: Vec<(String, u64)> = table.into_iter().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

/// Render the call tree from record 0's `down`/`right` links.
pub fn call_tree(records: &[ProfRecord], object: &Object) -> String {
    let mut out = String::new();
    if records.is_empty() {
        return out;
    }
    let mut seen = std::collections::BTreeSet::new();
    tree_node(records, 0, object, 0, &mut out, &mut seen);
    out
}

fn tree_node(
    records: &[ProfRecord],
    index: usize,
    object: &Object,
    depth: usize,
    out: &mut String,
    seen: &mut std::collections::BTreeSet<usize>,
) {
    let Some(record) = records.get(index) else {
        return;
    };
    if !seen.insert(index) {
        out.push_str(&format!("{}... cycle at {index}\n", "    ".repeat(depth)));
        return;
    }
    out.push_str(&format!(
        "{}{} {} {}\n",
        "    ".repeat(depth),
        symbol_name(object, record.pc),
        record.count,
        record.time
    ));
    if record.down != 0 {
        tree_node(records, record.down as usize, object, depth + 1, out, seen);
    }
    if record.right != 0 {
        tree_node(records, record.right as usize, object, depth, out, seen);
    }
    seen.remove(&index);
}

fn read_object(path: &str) -> Result<Object, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    Object::parse(&bytes).map_err(|e| format!("{path}: {e}"))
}

/// `prof [-drv] [binary] [prof.out]`
pub fn prof_main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut tree = false;
    let mut verbose = false;
    let mut files = Vec::new();
    for arg in args {
        if arg.starts_with('-') && arg.len() > 1 {
            for c in arg[1..].chars() {
                match c {
                    'd' => tree = true,
                    'r' => {}
                    'v' => verbose = true,
                    _ => {
                        let _ = writeln!(err, "usage: prof [-dr] [binary] [prof.out]");
                        return 2;
                    }
                }
            }
        } else {
            files.push(arg.clone());
        }
    }
    let binary = files.first().cloned().unwrap_or_else(|| "8.out".to_string());
    let data = files.get(1).cloned().unwrap_or_else(|| "prof.out".to_string());
    let object = match read_object(&binary) {
        Ok(object) => object,
        Err(e) => {
            let _ = writeln!(err, "prof: {e}");
            return 1;
        }
    };
    let bytes = match std::fs::read(&data) {
        Ok(bytes) => bytes,
        Err(e) => {
            let _ = writeln!(err, "prof: {data}: {e}");
            return 1;
        }
    };
    let records = parse_prof(&bytes);
    if records.is_empty() {
        let _ = writeln!(err, "prof: {data}: no profile records");
        return 1;
    }
    if tree {
        let _ = write!(out, "{}", call_tree(&records, &object));
        return 0;
    }
    let flat = flat_profile(&records, &object);
    let total: u64 = flat.iter().map(|(_, time)| time).sum();
    let _ = writeln!(out, "    ms      %   sym");
    for (name, time) in &flat {
        let percent = if total == 0 { 0.0 } else { *time as f64 * 100.0 / total as f64 };
        if verbose || *time != 0 {
            let _ = writeln!(out, "{time:6}\t{percent:5.1}\t{name}");
        }
    }
    let _ = writeln!(out, "{total:6}\t100.0\ttotal");
    0
}

// The pc counters are the donors' big-endian ulongs.
pub fn parse_counters(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks_exact(4).map(|c| be32(c, 0)).collect()
}

/// Flat function histogram from pc counters based at `base`, one tick
/// every `resolution` bytes (8 in the donors).
pub fn counter_profile(
    object: &Object,
    counters: &[u32],
    base: u64,
    resolution: u64,
) -> Vec<(String, u64)> {
    let mut symbols: Vec<_> =
        object.symbols().into_iter().filter(|s| s.kind == 'T' || s.kind == 't').collect();
    symbols.sort_by_key(|s| s.value);
    if symbols.is_empty() {
        return Vec::new();
    }
    let text_base = symbols[0].value & !(4095);
    let base = if base == 0 { text_base } else { base };
    let mut out = Vec::new();
    for (index, symbol) in symbols.iter().enumerate() {
        let end = symbols.get(index + 1).map(|s| s.value).unwrap_or(u64::MAX);
        let mut sum = 0u64;
        for (slot, &count) in counters.iter().enumerate().skip(2) {
            let pc = base + slot as u64 * resolution;
            if pc >= symbol.value && pc < end && pc >= base {
                sum += count as u64;
            }
        }
        if sum != 0 {
            out.push((symbol.name.clone(), sum));
        }
    }
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

fn print_counters(out: &mut dyn Write, flat: &[(String, u64)], total: u64) {
    let _ = writeln!(out, "    ms      %   sym");
    for (name, time) in flat {
        let percent = if total == 0 { 0.0 } else { *time as f64 * 100.0 / total as f64 };
        let _ = writeln!(out, "{time:6}\t{percent:5.1}\t{name}");
    }
}

/// `tprof pid [binary]`
pub fn tprof_main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(pid) = args.first() else {
        let _ = writeln!(err, "usage: tprof pid [binary]");
        return 2;
    };
    let binary = args.get(1).cloned().unwrap_or_else(|| format!("/proc/{pid}/text"));
    let object = match read_object(&binary) {
        Ok(object) => object,
        Err(e) => {
            let _ = writeln!(err, "tprof: {e}");
            return 1;
        }
    };
    let profile = std::fs::read(format!("/proc/{pid}/profile"))
        .or_else(|_| std::fs::read(format!("/proc/{pid}/prof")));
    let Ok(bytes) = profile else {
        let _ = writeln!(err, "tprof: /proc/{pid}/profile: no profile counters");
        return 1;
    };
    let counters = parse_counters(&bytes);
    let total = counters.first().copied().unwrap_or(0) as u64;
    let flat = counter_profile(&object, &counters, 0, 8);
    let _ = writeln!(out, "total: {total}");
    print_counters(out, &flat, total);
    0
}

/// `kprof text data`
pub fn kprof_main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    if args.len() < 2 {
        let _ = writeln!(err, "usage: kprof text data");
        return 2;
    }
    let object = match read_object(&args[0]) {
        Ok(object) => object,
        Err(e) => {
            let _ = writeln!(err, "kprof: {e}");
            return 1;
        }
    };
    let bytes = match std::fs::read(&args[1]) {
        Ok(bytes) => bytes,
        Err(e) => {
            let _ = writeln!(err, "kprof: {}: {e}", args[1]);
            return 1;
        }
    };
    let counters = parse_counters(&bytes);
    let total = counters.first().copied().unwrap_or(0) as u64;
    let flat = counter_profile(&object, &counters, 0, 8);
    let _ = writeln!(out, "total: {total}");
    print_counters(out, &flat, total);
    0
}

/// `ktrace [-i] kernel pc sp [link]`
pub fn ktrace_main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut positional = Vec::new();
    for arg in args {
        if arg.starts_with('-') && arg.len() > 1 {
            continue;
        }
        positional.push(arg.clone());
    }
    if positional.len() < 3 {
        let _ = writeln!(err, "usage: ktrace [-i] kernel pc sp [link]");
        return 2;
    }
    let object = match read_object(&positional[0]) {
        Ok(object) => object,
        Err(e) => {
            let _ = writeln!(err, "ktrace: {e}");
            return 1;
        }
    };
    let pc = number(&positional[1]).unwrap_or(0);
    let sp = number(&positional[2]).unwrap_or(0);
    let link = positional.get(3).and_then(|l| number(l)).unwrap_or(0);
    let describe = |addr: u64| match object.symbol_at(addr) {
        Some(symbol) => format!("{}+0x{:x}", symbol.name, addr - symbol.value),
        None => format!("0x{addr:x}"),
    };
    let _ = writeln!(out, "pc   {pc:#x} {}", describe(pc));
    let _ = writeln!(out, "sp   {sp:#x}");
    if link != 0 {
        let _ = writeln!(out, "link {link:#x} {}", describe(link));
    }
    0
}

const EVENTS: &[&str] = &[
    "admit", "release", "edf", "run", "ready", "sleep", "yield", "slice", "deadline", "expel",
    "dead", "ints", "inte", "user", "lock",
];

/// One scheduler trace record: `Traceevent` (pid, etype, time, core).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TraceEvent {
    pub pid: u32,
    pub etype: u32,
    pub time: u64,
    pub core: u32,
}

pub fn parse_trace(bytes: &[u8]) -> Vec<TraceEvent> {
    // The record is 20 bytes: u32 pid, u32 type, u64 time, u32 core, with
    // the 64-bit stamp aligned at 8, and the donor writes native order.
    bytes
        .chunks_exact(20)
        .map(|c| TraceEvent {
            pid: u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
            etype: u32::from_le_bytes([c[4], c[5], c[6], c[7]]),
            time: u64::from_le_bytes([c[8], c[9], c[10], c[11], c[12], c[13], c[14], c[15]]),
            core: u32::from_le_bytes([c[16], c[17], c[18], c[19]]),
        })
        .collect()
}

/// `trace [-r] file`
pub fn trace_main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut raw = false;
    let mut file = None;
    for arg in args {
        if arg == "-r" {
            raw = true;
        } else if arg.starts_with('-') && arg.len() > 1 {
            let _ = writeln!(err, "usage: trace [-r] file");
            return 2;
        } else {
            file = Some(arg.clone());
        }
    }
    let Some(file) = file else {
        let _ = writeln!(err, "usage: trace [-r] file");
        return 2;
    };
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(e) => {
            let _ = writeln!(err, "trace: {file}: {e}");
            return 1;
        }
    };
    let events = parse_trace(&bytes);
    if raw {
        for event in &events {
            let name = EVENTS.get(event.etype as usize).copied().unwrap_or("unknown");
            let _ = writeln!(out, "{} {} {} {}", event.time, event.pid, event.core, name);
        }
        return 0;
    }
    let mut counts: std::collections::BTreeMap<&str, u64> = std::collections::BTreeMap::new();
    let mut pids: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    let mut start = u64::MAX;
    let mut end = 0u64;
    for event in &events {
        let name = EVENTS.get(event.etype as usize).copied().unwrap_or("unknown");
        *counts.entry(name).or_default() += 1;
        pids.insert(event.pid);
        start = start.min(event.time);
        end = end.max(event.time);
    }
    let _ = writeln!(
        out,
        "{} events, {} processes, {} ns",
        events.len(),
        pids.len(),
        end.saturating_sub(start)
    );
    for (name, count) in counts {
        let _ = writeln!(out, "{count:8} {name}");
    }
    0
}

/// A read-only 9P view of a snapshot: `mem`, `regs`, `status`, `args`.
pub struct RdbFs {
    pub snapshot: Snapshot,
    pub selected: usize,
}

const QROOT: u64 = 0;
const QMEM: u64 = 1;
const QREGS: u64 = 2;
const QSTATUS: u64 = 3;
const QARGS: u64 = 4;

impl RdbFs {
    fn file_names() -> &'static [(&'static str, u64)] {
        &[("mem", QMEM), ("regs", QREGS), ("status", QSTATUS), ("args", QARGS)]
    }

    fn contents(&self, path: u64) -> Option<Vec<u8>> {
        let proc = self.snapshot.procs.get(self.selected)?;
        match path {
            QMEM => {
                let mut out = Vec::new();
                for segment in &proc.mem {
                    out.extend_from_slice(&segment.bytes());
                }
                Some(out)
            }
            QREGS => proc.data.get("regs").cloned(),
            QSTATUS => proc.data.get("status").cloned(),
            QARGS => proc.data.get("args").cloned(),
            _ => None,
        }
    }

    fn qid(path: u64) -> r9_9p::Qid {
        let kind = if path == QROOT { r9_9p::Qid::QTDIR } else { 0 };
        r9_9p::Qid::new(kind, 0, path)
    }
}

impl r9_9p::Handler for RdbFs {
    type Aux = u64;

    fn name(&self) -> &str {
        "rdbfs"
    }

    fn attach(
        &mut self,
        fid: &mut r9_9p::Fid<Self::Aux>,
        _uname: &[u8],
        _aname: &[u8],
    ) -> r9_9p::Result<r9_9p::Qid> {
        fid.aux = Some(QROOT);
        Ok(Self::qid(QROOT))
    }

    fn clone(
        &mut self,
        from: &r9_9p::Fid<Self::Aux>,
        to: &mut r9_9p::Fid<Self::Aux>,
    ) -> r9_9p::Result<()> {
        to.aux = from.aux;
        Ok(())
    }

    fn walk1(&mut self, fid: &mut r9_9p::Fid<Self::Aux>, name: &[u8]) -> r9_9p::Result<r9_9p::Qid> {
        if fid.aux != Some(QROOT) {
            return Err("walk in non-directory".into());
        }
        let name = String::from_utf8_lossy(name);
        let Some((_, path)) = Self::file_names().iter().find(|(file, _)| *file == name) else {
            return Err(format!("file {name} not found"));
        };
        fid.aux = Some(*path);
        Ok(Self::qid(*path))
    }

    fn open(
        &mut self,
        fid: &mut r9_9p::Fid<Self::Aux>,
        mode: u8,
    ) -> r9_9p::Result<(r9_9p::Qid, u32)> {
        if mode & 3 != 0 {
            return Err("permission denied".into());
        }
        Ok((Self::qid(fid.aux.unwrap_or(QROOT)), 0))
    }

    fn read(
        &mut self,
        fid: &mut r9_9p::Fid<Self::Aux>,
        offset: i64,
        buf: &mut [u8],
    ) -> r9_9p::Result<usize> {
        let path = fid.aux.ok_or("unknown fid")?;
        let contents = self.contents(path).ok_or("no such file")?;
        let offset = offset.max(0) as usize;
        if offset >= contents.len() {
            return Ok(0);
        }
        let take = buf.len().min(contents.len() - offset);
        buf[..take].copy_from_slice(&contents[offset..offset + take]);
        Ok(take)
    }

    fn write(
        &mut self,
        _fid: &mut r9_9p::Fid<Self::Aux>,
        _offset: i64,
        _data: &[u8],
    ) -> r9_9p::Result<u32> {
        Err("permission denied".into())
    }

    fn stat(&mut self, fid: &r9_9p::Fid<Self::Aux>) -> r9_9p::Result<r9_9p::Stat> {
        let path = fid.aux.unwrap_or(QROOT);
        let name = if path == QROOT {
            ".".to_string()
        } else {
            Self::file_names()
                .iter()
                .find(|(_, p)| *p == path)
                .map(|(n, _)| (*n).to_string())
                .unwrap_or_else(|| "?".to_string())
        };
        let length = self.contents(path).map(|c| c.len()).unwrap_or(0);
        Ok(r9_9p::Stat {
            r#type: 0,
            dev: 0,
            qid: Self::qid(path),
            mode: if path == QROOT { r9_9p::DMDIR | 0o555 } else { 0o444 },
            atime: 0,
            mtime: 0,
            length: length as i64,
            name: name.into_bytes(),
            uid: b"none".to_vec(),
            gid: b"none".to_vec(),
            muid: b"none".to_vec(),
        })
    }
}

pub fn serve_9p<S: Read, D: Write>(
    snapshot: Snapshot,
    input: &mut S,
    output: &mut D,
) -> std::io::Result<()> {
    let mut handler = RdbFs { snapshot, selected: 0 };
    let mut server = r9_9p::Server::new();
    while let Some(bytes) = r9_9p::read_message(input, 8192)? {
        let Some((message, _)) = r9_9p::Msg::decode(&bytes) else {
            break;
        };
        let reply = server.handle(message, &mut handler);
        let mut out = vec![0u8; 8192];
        let Some(n) = reply.encode_into(&mut out) else {
            break;
        };
        r9_9p::write_message(output, &out[..n])?;
    }
    server.close(&mut handler);
    Ok(())
}

/// `rdbfs [-s snapfile] [-p pid]`
pub fn rdbfs_main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut snap = None;
    let mut pid = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-s" => {
                i += 1;
                if i < args.len() {
                    snap = Some(args[i].clone());
                }
            }
            "-p" => {
                i += 1;
                pid = args.get(i).and_then(|p| p.parse().ok());
            }
            "-D" => {}
            arg if arg.starts_with('-') && arg.len() > 1 => {
                let _ = writeln!(err, "rdbfs: unknown option {arg}");
                return 2;
            }
            _ => {}
        }
        i += 1;
    }
    let snapshot = if let Some(path) = snap {
        match std::fs::read(&path) {
            Ok(bytes) => match Snapshot::parse(&bytes) {
                Ok(snapshot) => snapshot,
                Err(e) => {
                    let _ = writeln!(err, "rdbfs: {path}: {e}");
                    return 1;
                }
            },
            Err(e) => {
                let _ = writeln!(err, "rdbfs: {path}: {e}");
                return 1;
            }
        }
    } else if let Some(pid) = pid {
        match capture(pid) {
            Ok(proc) => {
                let mut snapshot = Snapshot::new("process snapshot 0 live@r9 amd64 0 \"r9\"");
                snapshot.procs.push(proc);
                snapshot
            }
            Err(e) => {
                let _ = writeln!(err, "rdbfs: {e}");
                return 1;
            }
        }
    } else {
        Snapshot::default()
    };
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    if let Err(e) = serve_9p(snapshot, &mut input, &mut output) {
        let _ = writeln!(err, "rdbfs: {e}");
        return 1;
    }
    let _ = out;
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_records_are_sixteen_big_endian_bytes() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&0x401000u32.to_be_bytes());
        bytes.extend_from_slice(&3u32.to_be_bytes());
        bytes.extend_from_slice(&99u32.to_be_bytes());
        let records = parse_prof(&bytes);
        assert_eq!(records[0].pc, 0x401000);
    }

    #[test]
    fn trace_records_are_twenty_bytes() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&7u32.to_le_bytes());
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&123u64.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        let events = parse_trace(&bytes);
        assert_eq!(events[0].pid, 7);
        assert_eq!(EVENTS[events[0].etype as usize], "run");
    }
}
