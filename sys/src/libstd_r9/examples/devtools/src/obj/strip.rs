//! `strip` — drop symbol tables from ELF64 and Plan 9 `a.out` images.

use std::io::Write;

use crate::obj::Object;

pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut result: Option<String> = None;
    let mut files: Vec<&String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-o" {
            i += 1;
            if i >= args.len() {
                let _ = writeln!(err, "strip: -o needs a file");
                return 2;
            }
            result = Some(args[i].clone());
        } else if let Some(name) = arg.strip_prefix("-o") {
            if !name.is_empty() {
                result = Some(name.to_string());
            }
        } else if arg.starts_with('-') && arg.len() > 1 {
            let _ = writeln!(err, "usage: strip [-o ofile] file ...");
            return 2;
        } else {
            files.push(arg);
        }
        i += 1;
    }
    if files.is_empty() {
        let _ = writeln!(err, "usage: strip [-o ofile] file ...");
        return 2;
    }
    let mut status = 0;
    for file in files {
        let bytes = match std::fs::read(file) {
            Ok(b) => b,
            Err(e) => {
                let _ = writeln!(err, "strip: {file}: {e}");
                status = 1;
                continue;
            }
        };
        let object = match Object::parse(&bytes) {
            Ok(o) => o,
            Err(e) => {
                let _ = writeln!(err, "strip: {file}: {e}");
                status = 1;
                continue;
            }
        };
        if object.is_stripped() {
            let _ = writeln!(err, "strip: {file}: already stripped");
            continue;
        }
        let stripped = match object.stripped() {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(err, "strip: {file}: {e}");
                status = 1;
                continue;
            }
        };
        let target = result.clone().unwrap_or_else(|| (*file).clone());
        if let Err(e) = std::fs::write(&target, &stripped) {
            let _ = writeln!(err, "strip: {target}: {e}");
            status = 1;
        } else if result.is_none() {
            let _ = writeln!(out, "strip: {file}: {} bytes", stripped.len());
        }
    }
    status
}
