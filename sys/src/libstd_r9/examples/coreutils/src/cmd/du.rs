//! `du` — disk usage of a tree (`du(1)`), after Harvey's `du.c`.
//!
//! Each file's length rounds up to the block size, a directory is the
//! sum of what is under it, and a directory met again by its qid (path,
//! type and dev — a bind, a loop) is not walked twice.  An entry that
//! cannot be read is warned about and the walk goes on.

use std::collections::HashSet;
use std::io::Write;

use crate::text::{self, Stat};

const PREFIXES: [&str; 9] = ["", "k", "M", "G", "T", "P", "E", "Z", "Y"];
const USAGE: &str = "usage: du [-aefhnqstu] [-b size] [-p si-pfx] [file ...]";

#[derive(Default)]
struct Du {
    all: bool,
    autoscale: bool,
    float: bool,
    quiet_warnings: bool,
    qid: bool,
    read: bool,
    summary: bool,
    times: bool,
    access: bool,
    block: u64,
    unit: u64,
    seen: HashSet<(u64, u16, u64)>,
}

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut du = Du { block: 1024, ..Du::default() };
    let mut names = Vec::new();
    let mut index = 0;
    let mut options = true;
    while index < args.len() {
        let argument = &args[index];
        if options && argument == "--" {
            options = false;
        } else if options && argument.starts_with('-') && argument != "-" {
            let letters: Vec<char> = argument[1..].chars().collect();
            for (at, letter) in letters.iter().enumerate() {
                let mut value = || -> Option<String> {
                    let attached: String = letters[at + 1..].iter().collect();
                    if attached.is_empty() {
                        index += 1;
                        args.get(index).cloned()
                    } else {
                        Some(attached)
                    }
                };
                match letter {
                    'a' => du.all = true,
                    'e' => du.float = true,
                    'f' => du.quiet_warnings = true,
                    'h' => du.autoscale = true,
                    'n' => {
                        du.all = true;
                        du.block = 1;
                        du.unit = 1;
                    }
                    'q' => du.qid = true,
                    'r' => du.read = true,
                    's' => du.summary = true,
                    't' => du.times = true,
                    'u' => du.access = true,
                    'b' => {
                        let Some(size) = value() else {
                            let _ = writeln!(err, "{USAGE}");
                            return 2;
                        };
                        du.block = block_size(&size);
                        break;
                    }
                    'p' => {
                        let Some(prefix) = value() else {
                            let _ = writeln!(err, "{USAGE}");
                            return 2;
                        };
                        let Some(scale) =
                            PREFIXES.iter().position(|known| known.eq_ignore_ascii_case(&prefix))
                        else {
                            let _ = writeln!(err, "du: unknown suffix {prefix}");
                            return 1;
                        };
                        du.unit = 1024u64.pow(scale as u32);
                        break;
                    }
                    _ => {
                        let _ = writeln!(err, "{USAGE}");
                        return 2;
                    }
                }
            }
        } else {
            names.push(argument.clone());
        }
        index += 1;
    }
    if du.unit == 0 {
        du.unit = if du.qid || du.times || du.access || du.autoscale { 1 } else { 1024 };
    }
    du.block = du.block.max(1);
    if names.is_empty() {
        names.push(".".into());
    }
    for name in &names {
        let stat = du.stat(name, err);
        let amount = du.walk(name, stat.as_ref(), out, err);
        du.print(amount, name, out);
    }
    0
}

/// `-b`: strtoul's number, each trailing `k` a kilo.
fn block_size(text: &str) -> u64 {
    let end = if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        2 + hex.find(|ch: char| !ch.is_ascii_hexdigit()).unwrap_or(hex.len())
    } else {
        text.find(|ch: char| !ch.is_ascii_digit()).unwrap_or(text.len())
    };
    let mut size =
        if end == 0 { 1 } else { crate::text::parse_number(&text[..end], 10, true).unwrap_or(1) };
    for _ in text[end..].chars().take_while(|&ch| ch == 'k') {
        size = size.saturating_mul(1024);
    }
    size
}

impl Du {
    fn warn(&self, name: &str, error: &dyn std::fmt::Display, err: &mut dyn Write) {
        if !self.quiet_warnings {
            let _ = writeln!(err, "du: {name}: {error}");
        }
    }

    fn stat(&self, name: &str, err: &mut dyn Write) -> Option<Stat> {
        match std::fs::metadata(name) {
            Ok(metadata) => Some(text::stat_of(&metadata)),
            Err(error) => {
                self.warn(name, &error, err);
                None
            }
        }
    }

    fn rounded(&self, length: u64) -> u64 {
        length.div_ceil(self.block).saturating_mul(self.block)
    }

    /// du.c's `dirval`: what a line reports for `stat`.
    fn value(&self, stat: &Stat, size: u64) -> u64 {
        if self.qid {
            stat.qid_path
        } else if self.times {
            if self.access { stat.atime } else { stat.mtime }
        } else {
            size
        }
    }

    fn print(&self, amount: u64, name: &str, out: &mut dyn Write) {
        if self.read {
            return;
        }
        let name = text::rc_quote(name);
        let _ = if self.autoscale {
            let mut value = amount as f64 / self.unit as f64;
            let mut scale = 0;
            while value.abs() >= 1024.0 && scale < PREFIXES.len() - 1 {
                scale += 1;
                value /= 1024.0;
            }
            writeln!(out, "{}{}\t{name}", general(value), PREFIXES[scale])
        } else if self.float {
            writeln!(out, "{}\t{name}", general(amount as f64 / self.unit as f64))
        } else if self.qid {
            writeln!(out, "{:016x}\t{name}", amount.div_ceil(self.unit))
        } else {
            writeln!(out, "{}\t{name}", amount.div_ceil(self.unit))
        };
    }

    fn walk(
        &mut self,
        name: &str,
        stat: Option<&Stat>,
        out: &mut dyn Write,
        err: &mut dyn Write,
    ) -> u64 {
        let Some(stat) = stat else {
            return 0;
        };
        if !stat.is_dir() {
            return self.value(stat, self.rounded(stat.length));
        }
        let entries = match std::fs::read_dir(name) {
            Ok(entries) => entries,
            Err(error) => {
                self.warn(name, &error, err);
                return 0;
            }
        };
        let mut total = 0u64;
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    self.warn(name, &error, err);
                    break;
                }
            };
            let entry_name = entry.file_name().to_string_lossy().into_owned();
            let path = format!("{}/{entry_name}", name.trim_end_matches('/'));
            let path = if name == "/" { format!("/{entry_name}") } else { path };
            let child = match std::fs::metadata(&path) {
                Ok(metadata) => text::stat_of(&metadata),
                Err(error) => {
                    self.warn(&path, &error, err);
                    continue;
                }
            };
            if !child.is_dir() {
                let size = self.rounded(child.length);
                if self.all || self.read {
                    if self.read {
                        self.read_file(&path, err);
                    }
                    let value = self.value(&child, size);
                    self.print(value, &path, out);
                    total += value;
                } else {
                    total += size;
                }
                continue;
            }
            if entry_name == "." || entry_name == ".." || !self.seen.insert(child.identity()) {
                continue;
            }
            let size = self.walk(&path, Some(&child), out, err);
            total += size;
            if !self.summary {
                let value = self.value(&child, size);
                self.print(value, &path, out);
            }
        }
        self.value(stat, total)
    }

    /// `-r`: read every block of the file and drop it.
    fn read_file(&self, path: &str, err: &mut dyn Write) {
        use std::io::Read;
        match std::fs::File::open(path) {
            Ok(mut file) => {
                let mut buffer = vec![0u8; self.block.min(1 << 20) as usize];
                loop {
                    match file.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(_) => {}
                        Err(error) => {
                            self.warn(path, &error, err);
                            break;
                        }
                    }
                }
            }
            Err(error) => self.warn(path, &error, err),
        }
    }
}

/// `%.6g`.
fn general(value: f64) -> String {
    crate::cmd::awk::sprintf_g(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_file_is_reported() {
        let dir = crate::text::scratch("du-file");
        std::fs::write(dir.join("one"), vec![b'x'; 2048]).unwrap();
        let mut out = Vec::new();
        let args = vec![dir.join("one").to_string_lossy().into_owned()];
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text, format!("2\t{}\n", args[0]));
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn a_tree_is_summed_from_its_rounded_files() {
        let dir = crate::text::scratch("du");
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/file"), vec![b'x'; 1024]).unwrap();
        std::fs::write(dir.join("top"), b"y").unwrap();
        let root = dir.to_string_lossy().into_owned();
        let mut out = Vec::new();
        assert_eq!(run(std::slice::from_ref(&root), &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), format!("1\t{root}/sub\n2\t{root}\n"));
        let mut out = Vec::new();
        assert_eq!(run(&["-n".into(), root.clone()], &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(&format!("1\t{root}/top\n")), "{text}");
        assert!(text.ends_with(&format!("1025\t{root}\n")), "{text}");
        let mut out = Vec::new();
        assert_eq!(run(&["-s".into(), root.clone()], &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), format!("2\t{root}\n"));
        crate::text::remove_scratch(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_met_twice_by_its_qid_is_counted_once_and_errors_go_on() {
        let dir = crate::text::scratch("du-loop");
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/file"), vec![b'x'; 1024]).unwrap();
        std::os::unix::fs::symlink(dir.join("sub"), dir.join("again")).unwrap();
        std::os::unix::fs::symlink(dir.join("missing"), dir.join("dangling")).unwrap();
        let root = dir.to_string_lossy().into_owned();
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run(&["-s".into(), root.clone()], &mut out, &mut err), 0);
        assert_eq!(String::from_utf8(out).unwrap(), format!("1\t{root}\n"));
        assert!(String::from_utf8_lossy(&err).contains("dangling"));
        let mut err = Vec::new();
        assert_eq!(run(&["-sf".into(), root], &mut Vec::new(), &mut err), 0);
        assert!(err.is_empty(), "-f keeps the warnings quiet");
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn units_and_names() {
        assert_eq!(block_size("4k"), 4096);
        assert_eq!(block_size("512"), 512);
        assert_eq!(block_size("0x10"), 16);
        let mut du = Du { unit: 1, autoscale: true, ..Du::default() };
        let mut out = Vec::new();
        du.print(1536, "a b", &mut out);
        du.autoscale = false;
        du.qid = true;
        du.print(0x2a, "q", &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "1.5k\t'a b'\n000000000000002a\tq\n");
    }
}
