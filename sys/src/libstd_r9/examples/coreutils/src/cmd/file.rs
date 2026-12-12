//! `file` — guess a file's type from its first bytes (`file(1)`).

use std::io::Write;

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    if args.is_empty() {
        let _ = writeln!(err, "usage: file file ...");
        return 2;
    }
    let mut failed = false;
    for name in args {
        match std::fs::read(name) {
            Ok(data) => {
                let _ = writeln!(out, "{}", identify(&data));
            }
            Err(error) => {
                let _ = writeln!(err, "file: {name}: {error}");
                failed = true;
            }
        }
    }
    if failed { 1 } else { 0 }
}

pub fn identify(data: &[u8]) -> String {
    if data.is_empty() {
        return "empty file".into();
    }
    if data.starts_with(b"\x7fELF") {
        let class = if data.get(4) == Some(&2) { "64" } else { "32" };
        let kind = data.get(16).copied().unwrap_or(0);
        let kind = match kind {
            1 => "relocatable",
            2 => "executable",
            3 => "shared object",
            4 => "core",
            _ => "object",
        };
        return format!("ELF{class} {kind}");
    }
    if data.starts_with(b"\x1f\x8b") {
        return "gzip compressed".into();
    }
    if data.starts_with(b"BZh") {
        return "bzip2 compressed".into();
    }
    if data.starts_with(b"PK\x03\x04") {
        return "zip archive".into();
    }
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "PNG image".into();
    }
    if data.starts_with(b"\xff\xd8\xff") {
        return "JPEG image".into();
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return "GIF image".into();
    }
    if data.starts_with(b"%PDF-") {
        return "PDF document".into();
    }
    if data.len() >= 262 && &data[257..262] == b"ustar" {
        return "tar archive".into();
    }
    if data.len() >= 4 && data[0] == 0x07 && data[1] == 0x01 && data[2] == 0 && data[3] == 0 {
        return "Plan 9 executable".into();
    }
    if data.len() >= 4 && data[0..2] == [0x1f, 0x9d] {
        return "compressed".into();
    }
    classify_text(data)
}

fn classify_text(data: &[u8]) -> String {
    let sample = &data[..data.len().min(4096)];
    if sample.contains(&0) {
        return "binary".into();
    }
    let mut controls = 0usize;
    let mut letters = 0usize;
    for &byte in sample {
        if byte == b'\n' || byte == b'\t' || byte == b'\r' || byte == 0x0c {
            continue;
        }
        if byte < 0x20 {
            controls += 1;
        } else if byte.is_ascii_alphabetic() || byte == b' ' {
            letters += 1;
        } else if byte >= 0x80 {
            return "UTF-8 text".into();
        }
    }
    if controls > sample.len() / 20 {
        return "binary".into();
    }
    if letters * 10 >= sample.len() * 7 { "English text".into() } else { "Ascii".into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_magics_are_read() {
        assert_eq!(identify(b""), "empty file");
        assert_eq!(
            identify(b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x02"),
            "ELF64 executable"
        );
        assert_eq!(identify(b"\x1f\x8b\x08"), "gzip compressed");
        assert_eq!(identify(b"hello, world\n"), "English text");
        assert_eq!(identify(b"\x00\x01\x02"), "binary");
    }

    #[test]
    fn a_file_is_named_by_its_type_alone() {
        let dir = crate::text::scratch("file");
        let file = dir.join("f");
        std::fs::write(&file, b"hello there\n").unwrap();
        let mut out = Vec::new();
        assert_eq!(run(&[file.to_str().unwrap().into()], &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "English text\n");
        assert_eq!(run(&[], &mut Vec::new(), &mut Vec::new()), 2);
        crate::text::remove_scratch(&dir);
    }
}
