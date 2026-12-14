//! `nm` — symbol tables of ELF64 and Plan 9 `a.out`, in one listing.

use std::io::Write;

use crate::obj::{Object, Symbol};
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
                    'h' | 'T' => {}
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
    let multiple = files.len() > 1;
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
                let Ok(object) = Object::parse(&member.data) else {
                    continue;
                };
                let symbols = select(&object.symbols(), all, globals, undefined);
                print_symbols(
                    out,
                    &format!("{}[{}]", basename(file), member.name),
                    &symbols,
                    numeric,
                    multiple,
                );
            }
            continue;
        }
        let symbols = if crate::obj::obj7::is_object(&bytes) {
            // A compiler object: the `.7` record stream, not an Exec image.
            match crate::obj::obj7::symbols(&bytes) {
                Ok(symbols) => symbols,
                Err(e) => {
                    let _ = writeln!(err, "nm: {file}: {e}");
                    status = 1;
                    continue;
                }
            }
        } else {
            let object = match Object::parse(&bytes) {
                Ok(o) => o,
                Err(e) => {
                    let _ = writeln!(err, "nm: {file}: {e}");
                    status = 1;
                    continue;
                }
            };
            object.symbols()
        };
        let symbols = select(&symbols, all, globals, undefined);
        print_symbols(out, basename(file), &symbols, numeric, multiple);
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

fn print_symbols(
    out: &mut dyn Write,
    file: &str,
    symbols: &[Symbol],
    numeric: bool,
    multiple: bool,
) {
    let mut list = symbols.to_vec();
    if numeric {
        list.sort_by(|a, b| a.value.cmp(&b.value).then_with(|| a.name.cmp(&b.name)));
    } else {
        list.sort_by(|a, b| a.name.cmp(&b.name));
    }
    let width = if list.iter().any(|s| s.value >= 0x1_0000_0000) { 16 } else { 8 };
    for sym in list {
        if multiple {
            let _ = write!(out, "{file}:");
        }
        if sym.value != 0 {
            let _ = write!(out, "{:width$x} ", sym.value, width = width);
        } else {
            let _ = write!(out, "{:width$} ", "", width = width);
        }
        let _ = writeln!(out, "{} {}", sym.kind, sym.name);
    }
}
