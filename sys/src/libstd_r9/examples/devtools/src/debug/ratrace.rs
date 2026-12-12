//! `ratrace` — read `/proc/<pid>/syscall` (Linux or Plan 9 spelling) and
//! print one line per call, optionally symbolized.

use std::io::Write;

use crate::obj::Object;
use crate::util::number;

/// One syscall record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyscallRecord {
    pub number: u64,
    pub args: Vec<u64>,
    pub sp: u64,
    pub pc: u64,
}

/// Parse one `/proc/<pid>/syscall` line.  Linux writes decimal numbers;
/// Plan 9 writes space-separated hexadecimal words.
pub fn parse_line(line: &str) -> Option<SyscallRecord> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.is_empty() {
        return None;
    }
    let hex = words.iter().all(|w| w.starts_with("0x") || w.chars().all(|c| c.is_ascii_hexdigit()));
    let parse = |word: &str| -> u64 {
        if let Some(hex) = word.strip_prefix("0x") {
            u64::from_str_radix(hex, 16).unwrap_or(0)
        } else if hex {
            u64::from_str_radix(word, 16).unwrap_or(0)
        } else {
            word.parse().unwrap_or(0)
        }
    };
    let mut values: Vec<u64> = words.iter().map(|w| parse(w)).collect();
    // A trailing `sp pc` pair is optional; Linux's line has six args and
    // then sp and pc.
    let (sp, pc) = if values.len() >= 8 {
        let pc = values.pop().unwrap_or(0);
        let sp = values.pop().unwrap_or(0);
        (sp, pc)
    } else {
        (0, 0)
    };
    let number = values.first().copied().unwrap_or(0);
    let args = values.into_iter().skip(1).collect();
    Some(SyscallRecord { number, args, sp, pc })
}

pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut file = None;
    let mut binary = None;
    let mut pid = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-f" => {
                i += 1;
                if i < args.len() {
                    file = Some(args[i].clone());
                }
            }
            "-s" | "-b" => {
                i += 1;
                if i < args.len() {
                    binary = Some(args[i].clone());
                }
            }
            arg if arg.starts_with('-') && arg.len() > 1 => {
                let _ = writeln!(err, "usage: ratrace [-f syscallfile] [-s binary] [pid]");
                return 2;
            }
            arg => {
                if let Some(value) = number(arg) {
                    pid = Some(value);
                } else {
                    file = Some(arg.to_string());
                }
            }
        }
        i += 1;
    }
    let text = if let Some(file) = file {
        match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) => {
                let _ = writeln!(err, "ratrace: {file}: {e}");
                return 1;
            }
        }
    } else if let Some(pid) = pid {
        let path = format!("/proc/{pid}/syscall");
        match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) => {
                let _ = writeln!(err, "ratrace: {path}: {e}");
                return 1;
            }
        }
    } else {
        let _ = writeln!(err, "usage: ratrace [-f syscallfile] [-s binary] [pid]");
        return 2;
    };
    let object = binary
        .and_then(|path| std::fs::read(&path).ok().and_then(|bytes| Object::parse(&bytes).ok()));
    for (line_no, line) in text.lines().enumerate() {
        let Some(record) = parse_line(line) else {
            continue;
        };
        let mut args_text = String::new();
        for arg in &record.args {
            args_text.push_str(&format!(" {arg:x}"));
        }
        let pc_text = match (&object, record.pc) {
            (Some(object), pc) if pc != 0 => match object.symbol_at(pc) {
                Some(symbol) => format!(" at {}+0x{:x}", symbol.name, pc - symbol.value),
                None => format!(" at 0x{pc:x}"),
            },
            _ => String::new(),
        };
        let _ = writeln!(
            out,
            "{:4} {:<4} {}{}",
            line_no + 1,
            record.number,
            args_text.trim_start(),
            pc_text
        );
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_line_has_six_args_and_sp_pc() {
        let record = parse_line("1 0x1 0x2 0x3 0x4 0x5 0x6 0x7fff0000 0x401000").unwrap();
        assert_eq!(record.number, 1);
        assert_eq!(record.args.len(), 6);
        assert_eq!(record.sp, 0x7fff0000);
        assert_eq!(record.pc, 0x401000);
    }

    #[test]
    fn plan9_words_are_hex() {
        let record = parse_line("8 1 2 3").unwrap();
        assert_eq!(record.number, 8);
        assert_eq!(record.args, vec![1, 2, 3]);
    }
}
