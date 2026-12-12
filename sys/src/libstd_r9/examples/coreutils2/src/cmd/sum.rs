//! `sum` — a file's checksum and size (`sum(1)`).
//!
//! The default is Plan 9's CRC-32 with the length mixed in; `-r` is the
//! Research Unix rotating sum and `-5` the System V byte sum.

use std::io::{Read, Write};

#[derive(Clone, Copy)]
pub enum Mode {
    Crc,
    Research,
    SystemV,
}

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut mode = Mode::Crc;
    let mut names = Vec::new();
    for argument in args {
        match argument.as_str() {
            "-r" => mode = Mode::Research,
            "-5" => mode = Mode::SystemV,
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: sum [-r5] [files]");
                return 2;
            }
            other => names.push(other.to_string()),
        }
    }
    let mut failed = false;
    if names.is_empty() {
        let mut data = Vec::new();
        if let Err(error) = stdin.read_to_end(&mut data) {
            let _ = writeln!(err, "sum: <stdin>: {error}");
            return 1;
        }
        print_sum(&data, None, mode, out);
    } else {
        for name in &names {
            match std::fs::read(name) {
                Ok(data) => print_sum(&data, Some(name), mode, out),
                Err(error) => {
                    let _ = writeln!(err, "sum: {name}: {error}");
                    failed = true;
                }
            }
        }
    }
    if failed { 1 } else { 0 }
}

fn print_sum(data: &[u8], name: Option<&str>, mode: Mode, out: &mut dyn Write) {
    let (value, blocks) = match mode {
        Mode::Crc => (format!("{:08x}", crc32(data)), data.len().to_string()),
        Mode::Research => {
            (format!("{:05}", research(data)), data.len().div_ceil(1024).to_string())
        }
        Mode::SystemV => {
            (format!("{:05}", system_v(data)), data.len().div_ceil(512).to_string())
        }
    };
    let _ = write!(out, "{value} {blocks:>6}");
    if let Some(name) = name {
        let _ = write!(out, " {name}");
    }
    let _ = writeln!(out);
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &byte in data {
        crc = crc_byte(crc, byte);
    }
    let length = data.len() as u64;
    for byte in [
        ((length >> 24) ^ 0xCC) as u8,
        ((length >> 16) ^ 0x55) as u8,
        ((length >> 8) ^ 0xCC) as u8,
        (length ^ 0x55) as u8,
    ] {
        crc = crc_byte(crc, byte);
    }
    crc
}

fn crc_byte(crc: u32, byte: u8) -> u32 {
    let mut value = crc ^ u32::from(byte);
    for _ in 0..8 {
        value = if value & 1 == 1 {
            0xedb8_8320 ^ (value >> 1)
        } else {
            value >> 1
        };
    }
    value
}

pub fn research(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    for &byte in data {
        if sum & 1 == 1 {
            sum = 0xffff & ((sum >> 1) + u32::from(byte) + 0x8000);
        } else {
            sum = 0xffff & ((sum >> 1) + u32::from(byte));
        }
    }
    sum & 0xffff
}

pub fn system_v(data: &[u8]) -> u32 {
    let sum: u32 = data.iter().map(|&byte| u32::from(byte)).sum();
    ((sum >> 16) + sum) & 0xffff
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_algorithms_are_pinned() {
        assert_eq!(format!("{:08x}", crc32(b"")), "2aa280dc");
        assert_eq!(format!("{:08x}", crc32(b"abc")), "05c435fb");
        assert_eq!(format!("{:08x}", crc32(b"hello\n")), "6f4593cd");
        assert_eq!(format!("{:05}", research(b"abc")), "16556");
        assert_eq!(format!("{:05}", system_v(b"abc")), "00294");
    }

    #[test]
    fn the_report_has_the_donor_columns() {
        let dir = crate::text::scratch("sum");
        let file = dir.join("f");
        std::fs::write(&file, b"abc").unwrap();
        let mut out = Vec::new();
        assert_eq!(
            run(&[file.to_str().unwrap().into()], &mut std::io::empty(), &mut out, &mut Vec::new()),
            0
        );
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("05c435fb "), "{text}");
        assert!(text.ends_with("/f\n"));
        let mut out = Vec::new();
        let mut input = std::io::Cursor::new(b"abc".to_vec());
        assert_eq!(run(&["-r".into()], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "16556      1\n");
        crate::text::remove_scratch(&dir);
    }
}
