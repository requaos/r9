//! `nm` — symbol tables of ELF64, Plan 9 `a.out` and Plan 9 compiler
//! objects, in one listing.

use std::io::Write;

use crate::obj::{Object, Symbol, p9obj};
use crate::util::basename;

fn usage(err: &mut dyn Write) {
    let _ = writeln!(err, "usage: nm [-aghnstu] file ...");
}

pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut all = false;
    let mut globals = false;
    let mut numeric = false;
    let mut symdef = false;
    let mut undefined = false;
    let mut headless = false;
    let mut files: Vec<String> = Vec::new();
    for arg in args {
        if arg.starts_with('-') && arg.len() > 1 {
            for c in arg[1..].chars() {
                match c {
                    'a' => all = true,
                    'g' => globals = true,
                    'n' => numeric = true,
                    's' => symdef = true,
                    'u' => undefined = true,
                    'h' => headless = true,
                    'T' => {}
                    _ => {
                        usage(err);
                        return 2;
                    }
                }
            }
        } else {
            files.push(arg.clone());
        }
    }
    if files.is_empty() {
        usage(err);
        return 2;
    }
    let multiple = files.len() > 1 && !headless;
    let mut status = 0;
    for file in &files {
        let bytes = match std::fs::read(file) {
            Ok(b) => b,
            Err(e) => {
                let _ = writeln!(err, "nm: {file}: {e}");
                status = 1;
                continue;
            }
        };
        if bytes.len() >= 8 && &bytes[..8] == b"!<arch>\n" {
            if symdef {
                let entries = crate::obj::ar::symdef(&bytes);
                for (kind, offset, name) in entries {
                    let _ = writeln!(out, "{offset:8x} {kind} {name}");
                }
                continue;
            }
            let archive = match crate::obj::ar::Archive::parse(&bytes) {
                Ok(a) => a,
                Err(e) => {
                    let _ = writeln!(err, "nm: {file}: {e}");
                    status = 1;
                    continue;
                }
            };
            for member in &archive.members {
                if member.name == crate::obj::ar::SYMDEF {
                    continue;
                }
                let symbols = match p9obj::parse(&member.data) {
                    Some(Ok(symbols)) => listed(&symbols, all, globals, undefined),
                    Some(Err(e)) => {
                        let _ = writeln!(err, "nm: {file}[{}]: {e}", member.name);
                        status = 1;
                        continue;
                    }
                    None => match Object::parse(&member.data) {
                        Ok(object) => select(&object.symbols(), all, globals, undefined),
                        Err(_) => continue,
                    },
                };
                print_symbols(out, &member.name, &symbols, numeric, true, !headless);
            }
            continue;
        }
        let symbols = match p9obj::parse(&bytes) {
            Some(Ok(symbols)) => listed(&symbols, all, globals, undefined),
            Some(Err(e)) => {
                let _ = writeln!(err, "nm: {file}: {e}");
                status = 1;
                continue;
            }
            None => match Object::parse(&bytes) {
                Ok(object) => select(&object.symbols(), all, globals, undefined),
                Err(e) => {
                    let _ = writeln!(err, "nm: {file}: {e}");
                    status = 1;
                    continue;
                }
            },
        };
        print_symbols(out, basename(file), &symbols, numeric, !symdef, multiple);
    }
    status
}

fn select(symbols: &[Symbol], all: bool, globals: bool, undefined: bool) -> Vec<Symbol> {
    symbols
        .iter()
        .filter(|s| {
            if undefined {
                return s.kind == 'U';
            }
            if globals {
                return s.global || s.kind == 'U';
            }
            if !all && (s.name.starts_with('.') || s.name.starts_with('$')) {
                return false;
            }
            true
        })
        .cloned()
        .collect()
}

fn listed(symbols: &[Symbol], all: bool, globals: bool, undefined: bool) -> Vec<Symbol> {
    symbols.iter().filter(|s| p9obj::listed(s, all, globals, undefined)).cloned().collect()
}

/// `printsyms`: values padded to 8 once one is non-zero, to 16 once a
/// later one needs it, and none at all when every value is zero.
fn print_symbols(
    out: &mut dyn Write,
    file: &str,
    symbols: &[Symbol],
    numeric: bool,
    sort: bool,
    multiple: bool,
) {
    let mut list = symbols.to_vec();
    if sort && numeric {
        list.sort_by(|a, b| a.value.cmp(&b.value).then_with(|| a.name.cmp(&b.name)));
    } else if sort {
        list.sort_by(|a, b| a.name.cmp(&b.name));
    }
    let mut width = 0;
    for sym in &list {
        if sym.value != 0 && width == 0 {
            width = 8;
        } else if sym.value >= 0x1_0000_0000 && width == 8 {
            width = 16;
        }
    }
    for sym in list {
        if multiple {
            let _ = write!(out, "{file}:");
        }
        if sym.value != 0 || sym.kind == 'a' || sym.kind == 'p' {
            let _ = write!(out, "{:width$x} ", sym.value, width = width);
        } else {
            let _ = write!(out, "{:width$} ", "", width = width);
        }
        let _ = writeln!(out, "{} {}", sym.kind, sym.name);
    }
}
