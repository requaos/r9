//! `cpuprobe` — the cpu fixture's stat and cap legs.
#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};

use crate::args::short_flags;

const TARGET: &str = "/lib/namespace";
const CAPHASH: &str = "#¤/caphash";
const CAPUSE: &str = "#¤/capuse";
const BOGUS: &[u8] = b"glenda@bogus@key";
const HASHLEN: usize = 20;

pub fn cpuprobe(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    let (flags, operands) = short_flags(args, &[])?;
    if !flags.is_empty() || operands.len() != 1 {
        return Err("usage: cpuprobe stat|cap".into());
    }
    match operands[0].as_str() {
        "stat" => statlegs(out),
        "cap" => caplegs(out),
        _ => Err("usage: cpuprobe stat|cap".into()),
    }
}

fn statlegs(out: &mut dyn Write) -> Result<(), String> {
    let meta = std::fs::metadata(TARGET).map_err(|e| {
        let _ = writeln!(out, "cpuprobe: FAIL dirstat: {e}");
        "dirstat".to_string()
    })?;
    let mut permissions = meta.permissions();
    permissions.set_readonly(!permissions.readonly());
    if std::fs::set_permissions(TARGET, permissions).is_ok() {
        writeln!(out, "cpuprobe: FAIL wstat: succeeded, want an error")
            .map_err(|e| e.to_string())?;
        return Err("wstat".into());
    }

    let mut file = File::open(TARGET).map_err(|e| {
        let _ = writeln!(out, "cpuprobe: FAIL open: {e}");
        "open".to_string()
    })?;
    let mut byte = [0u8; 1];
    file.read_exact(&mut byte).map_err(|e| {
        let _ = writeln!(out, "cpuprobe: FAIL fwstat-read: {e}");
        "fwstat-read".to_string()
    })?;
    drop(file);

    if std::fs::remove_file(TARGET).is_ok() {
        writeln!(out, "cpuprobe: FAIL remove: succeeded, want an error")
            .map_err(|e| e.to_string())?;
        return Err("remove".into());
    }
    let mut file = File::open(TARGET).map_err(|e| {
        let _ = writeln!(out, "cpuprobe: FAIL remove-open: {e}");
        "remove-open".to_string()
    })?;
    file.read_exact(&mut byte).map_err(|e| {
        let _ = writeln!(out, "cpuprobe: FAIL remove-read: {e}");
        "remove-read".to_string()
    })?;
    drop(file);
    writeln!(out, "cpuprobe: ok stat").map_err(|e| e.to_string())
}

fn caplegs(out: &mut dyn Write) -> Result<(), String> {
    let mut hash = [0u8; HASHLEN];
    for (i, byte) in hash.iter_mut().enumerate() {
        *byte = b'a' + i as u8;
    }
    let mut file = OpenOptions::new().write(true).open(CAPHASH).map_err(|e| {
        let _ = writeln!(out, "cpuprobe: FAIL caphash-open: {e}");
        "caphash-open".to_string()
    })?;
    file.write_all(&hash).map_err(|e| {
        let _ = writeln!(out, "cpuprobe: FAIL caphash-write: {e}");
        "caphash-write".to_string()
    })?;

    let mut use_file = OpenOptions::new().write(true).open(CAPUSE).map_err(|e| {
        let _ = writeln!(out, "cpuprobe: FAIL capuse-open: {e}");
        "capuse-open".to_string()
    })?;
    match use_file.write_all(BOGUS) {
        Ok(()) => {
            writeln!(out, "cpuprobe: FAIL capuse: succeeded, want an error")
                .map_err(|e| e.to_string())?;
            return Err("capuse".into());
        }
        Err(err) => {
            let text = err.to_string();
            if !text.starts_with("invalid capability") {
                writeln!(out, "cpuprobe: FAIL capuse: errstr '{text}', want 'invalid capability'")
                    .map_err(|e| e.to_string())?;
                return Err("capuse".into());
            }
        }
    }
    drop(use_file);

    match file.write_all(&hash[..HASHLEN / 2]) {
        Ok(()) => {
            writeln!(out, "cpuprobe: FAIL caphash-short: succeeded, want an error")
                .map_err(|e| e.to_string())?;
            return Err("caphash-short".into());
        }
        Err(err) => {
            let text = err.to_string();
            if !text.contains("devcap: i/o count too small") {
                writeln!(
                    out,
                    "cpuprobe: FAIL caphash-short: errstr '{text}', want 'devcap: i/o count too small'"
                )
                .map_err(|e| e.to_string())?;
                return Err("caphash-short".into());
            }
        }
    }
    drop(file);
    writeln!(out, "cpuprobe: ok cap").map_err(|e| e.to_string())
}
