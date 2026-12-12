//! `acid` and `db` — a symbolic stack and memory inspector over a live
//! `/proc/<pid>/` or a `snap` file.  Symbols come from ELF64 `.symtab` or
//! a Plan 9 `a.out`; memory comes from the snapshot's segments.

use std::collections::BTreeSet;
use std::io::Write;

use crate::debug::snap::{Snapshot, capture};
use crate::obj::Object;
use crate::util::number;

/// A debugger session.
pub struct Debugger {
    pub object: Object,
    pub snapshot: Snapshot,
    pub selected: usize,
    pub db: bool,
}

impl Debugger {
    pub fn new(binary: &str, snapshot: Snapshot, db: bool) -> Result<Debugger, String> {
        let bytes = std::fs::read(binary).map_err(|e| format!("{binary}: {e}"))?;
        let object = Object::parse(&bytes).map_err(|e| format!("{binary}: {e}"))?;
        Ok(Debugger { object, snapshot, selected: 0, db })
    }

    pub fn proc(&self) -> Option<&crate::debug::snap::SnapProc> {
        self.snapshot.procs.get(self.selected)
    }

    fn pick(&mut self, pid: i64) -> Result<(), String> {
        let Some(index) = self.snapshot.procs.iter().position(|p| p.pid == pid) else {
            return Err(format!("no process {pid} in the snapshot"));
        };
        self.selected = index;
        Ok(())
    }

    pub fn command(&mut self, line: &str) -> Result<Vec<String>, String> {
        let line = line.trim();
        if line.is_empty() {
            return Ok(Vec::new());
        }
        let (command, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let args: Vec<&str> = rest.split_whitespace().collect();
        match command {
            "quit" | "q" | "exit" => Ok(vec!["__quit__".to_string()]),
            "help" | "?" => Ok(help()),
            "p" | "proc" => {
                let pid = args.first().and_then(|a| number(a)).ok_or("p needs a pid")? as i64;
                self.pick(pid)?;
                Ok(vec![format!("process {pid}")])
            }
            "info" | "i" => {
                let Some(proc) = self.proc() else {
                    return Ok(vec!["no process selected".to_string()]);
                };
                Ok(vec![
                    format!("pid {} ({})", proc.pid, self.object.format().name()),
                    format!("{} symbols, {} segments", self.object.symbols().len(), proc.mem.len()),
                ])
            }
            "sym" | "symbols" => {
                let pattern = args.first().copied();
                let mut out = Vec::new();
                for symbol in self.object.symbols() {
                    if let Some(pattern) = pattern
                        && !symbol.name.contains(pattern)
                    {
                        continue;
                    }
                    out.push(format!(
                        "{:<24} {} {:016x} {}",
                        symbol.kind, symbol.global, symbol.value, symbol.name
                    ));
                }
                Ok(out)
            }
            "lookup" | "whatis" => {
                let name = args.first().ok_or("lookup needs a name")?;
                let symbol = self
                    .object
                    .symbols()
                    .into_iter()
                    .find(|s| s.name == *name)
                    .ok_or_else(|| format!("no symbol {name}"))?;
                Ok(vec![format!("{} {} 0x{:x}", symbol.name, symbol.kind, symbol.value)])
            }
            "at" | "addr" | "source" => {
                let addr = args.first().and_then(|a| number(a)).ok_or("at needs an address")?;
                Ok(vec![self.describe(addr)])
            }
            "map" | "segments" => {
                let Some(proc) = self.proc() else {
                    return Ok(vec!["no process selected".to_string()]);
                };
                let mut out = Vec::new();
                if let Some(text) = &proc.text {
                    out.push(format!("text 0x{:x} {}", text.offset, text.len));
                }
                for segment in &proc.mem {
                    out.push(format!("mem  0x{:x} {}", segment.offset, segment.len));
                }
                Ok(out)
            }
            "regs" | "registers" => {
                let Some(proc) = self.proc() else {
                    return Ok(vec!["no process selected".to_string()]);
                };
                let Some(text) = proc.data_str("regs").or_else(|| proc.data_str("kregs")) else {
                    return Ok(vec!["no registers in the snapshot".to_string()]);
                };
                Ok(text.lines().map(str::to_string).collect())
            }
            "mem" | "x" | "/x" => {
                let addr = args.first().and_then(|a| number(a)).ok_or("mem needs an address")?;
                let len = args.get(1).and_then(|a| number(a)).unwrap_or(16) as usize;
                self.dump(addr, len)
            }
            "bt" | "stack" | "trace" => {
                let pc = args.first().and_then(|a| number(a));
                let sp = args.get(1).and_then(|a| number(a));
                self.backtrace(pc, sp)
            }
            other => Err(format!("unknown command {other}")),
        }
    }

    pub fn describe(&self, addr: u64) -> String {
        match self.object.symbol_at(addr) {
            Some(symbol) => {
                let offset = addr.saturating_sub(symbol.value);
                if offset == 0 {
                    format!("{} + 0x0 (0x{addr:x})", symbol.name)
                } else {
                    format!("{}+0x{offset:x} (0x{addr:x})", symbol.name)
                }
            }
            None => format!("0x{addr:x}"),
        }
    }

    fn dump(&self, addr: u64, len: usize) -> Result<Vec<String>, String> {
        let Some(proc) = self.proc() else {
            return Err("no process selected".to_string());
        };
        let bytes = proc
            .read_mem(addr, len)
            .ok_or_else(|| format!("0x{addr:x}: not in a snapshot segment"))?;
        let mut out = Vec::new();
        for (row, chunk) in bytes.chunks(16).enumerate() {
            let mut hex = String::new();
            let mut ascii = String::new();
            for byte in chunk {
                hex.push_str(&format!("{byte:02x} "));
                ascii.push(if (0x20..0x7f).contains(byte) { *byte as char } else { '.' });
            }
            out.push(format!("0x{:016x}  {:<48} |{ascii}|", addr + row as u64 * 16, hex));
        }
        Ok(out)
    }

    fn backtrace(&self, pc: Option<u64>, sp: Option<u64>) -> Result<Vec<String>, String> {
        let Some(proc) = self.proc() else {
            return Err("no process selected".to_string());
        };
        let (mut pc, mut sp) = match (pc, sp) {
            (Some(pc), Some(sp)) => (pc, sp),
            _ => proc.pc_sp().ok_or("no pc/sp in the snapshot's regs")?,
        };
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for depth in 0..64 {
            out.push(format!("#{depth}  0x{pc:016x} in {}", self.describe(pc)));
            if !seen.insert(sp) {
                break;
            }
            let Some(saved_fp) = proc.read_u64(sp) else {
                break;
            };
            let Some(ret) = proc.read_u64(sp + 8) else {
                break;
            };
            if ret == 0 || saved_fp == sp {
                break;
            }
            pc = ret;
            sp = saved_fp;
        }
        Ok(out)
    }
}

fn help() -> Vec<String> {
    vec![
        "sym [pattern]       symbols".to_string(),
        "lookup name         address of a symbol".to_string(),
        "at addr             symbol+offset for an address".to_string(),
        "map                 text and memory segments".to_string(),
        "regs                register dump".to_string(),
        "mem addr [len]      hex dump".to_string(),
        "bt [pc sp]          frame-pointer backtrace".to_string(),
        "p pid               select a process".to_string(),
        "info                snapshot summary".to_string(),
        "quit".to_string(),
    ]
}

fn load_snapshot(path: Option<&str>, pid: Option<i64>) -> Result<Snapshot, String> {
    match (path, pid) {
        (Some(path), _) => {
            let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
            Snapshot::parse(&bytes)
        }
        (None, Some(pid)) => {
            let proc = capture(pid)?;
            let mut snapshot = Snapshot::new(format!(
                "process snapshot 0 live@r9 {} 0 \"r9\"",
                std::env::consts::ARCH
            ));
            snapshot.procs.push(proc);
            Ok(snapshot)
        }
        (None, None) => Ok(Snapshot::default()),
    }
}

pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write, db: bool) -> i32 {
    let tool = if db { "db" } else { "acid" };
    let mut snap = None;
    let mut pid = None;
    let mut commands: Vec<String> = Vec::new();
    let mut binary = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-s" => {
                i += 1;
                if i >= args.len() {
                    let _ = writeln!(err, "{tool}: -s needs a snapshot");
                    return 2;
                }
                snap = Some(args[i].clone());
            }
            "-p" => {
                i += 1;
                pid = args.get(i).and_then(|p| p.parse().ok());
            }
            "-c" => {
                i += 1;
                if i < args.len() {
                    commands.push(args[i].clone());
                }
            }
            arg if arg.starts_with('-') && arg.len() > 1 => {
                let _ = writeln!(err, "{tool}: unknown option {arg}");
                return 2;
            }
            arg => binary = Some(arg.to_string()),
        }
        i += 1;
    }
    let Some(binary) = binary else {
        let _ = writeln!(err, "usage: {tool} [-s snapfile] [-p pid] [-c command] binary");
        return 2;
    };
    let snapshot = match load_snapshot(snap.as_deref(), pid) {
        Ok(snapshot) => snapshot,
        Err(e) => {
            let _ = writeln!(err, "{tool}: {e}");
            return 1;
        }
    };
    let mut debugger = match Debugger::new(&binary, snapshot, db) {
        Ok(debugger) => debugger,
        Err(e) => {
            let _ = writeln!(err, "{tool}: {e}");
            return 1;
        }
    };
    if let Some(pid) = pid {
        let _ = debugger.command(&format!("p {pid}"));
    }
    let mut status = 0;
    if !commands.is_empty() {
        for command in &commands {
            match debugger.command(command) {
                Ok(lines) => {
                    if lines.iter().any(|line| line == "__quit__") {
                        break;
                    }
                    for line in lines {
                        let _ = writeln!(out, "{line}");
                    }
                }
                Err(e) => {
                    let _ = writeln!(err, "{tool}: {e}");
                    status = 1;
                }
            }
        }
        return status;
    }
    let mut input = String::new();
    use std::io::Read;
    if std::io::stdin().read_to_string(&mut input).is_err() {
        let _ = writeln!(err, "{tool}: cannot read commands");
        return 1;
    }
    for command in input.lines() {
        match debugger.command(command) {
            Ok(lines) => {
                if lines.iter().any(|line| line == "__quit__") {
                    break;
                }
                for line in lines {
                    let _ = writeln!(out, "{line}");
                }
            }
            Err(e) => {
                let _ = writeln!(err, "{tool}: {e}");
                status = 1;
            }
        }
    }
    status
}
