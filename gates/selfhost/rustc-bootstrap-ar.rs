//! Minimal deterministic GNU `ar` writer for r9 build scripts (`cc`'s
//! `ar cqs <out> <obj>...`): short synthetic member names, no symbol index;
//! rust-lld reads GNU archives without one.
#![forbid(unsafe_code)]
use std::env;
use std::fs;
use std::path::Path;

fn pad(field: &mut [u8], text: &str) {
    field.fill(b' ');
    field[..text.len()].copy_from_slice(text.as_bytes());
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "--help") {
        println!("r9 rustc-bootstrap ar 1");
        return;
    }
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a.starts_with('-')
            || (!a.contains('/') && !a.contains('.') && a.chars().all(|c| "crsqStTDUP".contains(c)))
        {
            i += 1;
        } else {
            break;
        }
    }
    if i >= args.len() {
        eprintln!("ar: missing archive path");
        std::process::exit(2);
    }
    let archive = Path::new(&args[i]);
    let files = &args[i + 1..];
    if files.is_empty() {
        return;
    }
    let mut out = b"!<arch>\n".to_vec();
    for (idx, f) in files.iter().enumerate() {
        let data = match fs::read(f) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("ar: read {f}: {e}");
                std::process::exit(1);
            }
        };
        let name = format!("o{idx}");
        if name.len() + 1 > 16 || data.len() > 9_999_999_999 {
            eprintln!("ar: member {idx} too large");
            std::process::exit(1);
        }
        let mut header = [b' '; 60];
        let mut member = name;
        member.push('/');
        pad(&mut header[0..16], &member);
        pad(&mut header[16..28], "0");
        pad(&mut header[28..34], "0");
        pad(&mut header[34..40], "0");
        pad(&mut header[40..48], "100755");
        pad(&mut header[48..58], &data.len().to_string());
        header[58] = b'`';
        header[59] = b'\n';
        out.extend_from_slice(&header);
        out.extend_from_slice(&data);
        if data.len() % 2 == 1 {
            out.push(b'\n');
        }
    }
    if let Some(parent) = archive.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Err(e) = fs::write(archive, out) {
        eprintln!("ar: write {}: {e}", archive.display());
        std::process::exit(1);
    }
}
