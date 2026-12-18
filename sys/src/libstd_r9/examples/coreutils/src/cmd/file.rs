//! `file` — guess a file's type from its first bytes (`file(1)`).

use std::io::{Read, Write};

/// file.c reads no more than this of a file to judge it.
const SAMPLE: usize = 6000;

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut mime = false;
    let mut names: Vec<&str> = Vec::new();
    let mut options = true;
    for argument in args {
        if options && argument == "--" {
            options = false;
        } else if options && argument == "-m" {
            mime = true;
        } else if options && argument.starts_with('-') && argument != "-" {
            let _ = writeln!(err, "usage: file [-m] [file...]");
            return 2;
        } else {
            names.push(argument);
        }
    }
    if names.is_empty() {
        if !mime {
            let _ = write!(out, "stdin: ");
        }
        let answer = match crate::text::raw_stdin() {
            Ok(mut stdin) => file_type(&mut stdin, mime),
            Err(error) => format!("cannot stat: {error}"),
        };
        let _ = writeln!(out, "{answer}");
        return 0;
    }
    // file.c pads every name to the longest, except for one name under -m.
    let width = if !mime || names.len() > 1 {
        names.iter().map(|name| name.chars().count()).max().unwrap_or(0)
    } else {
        0
    };
    for name in names {
        if width > 0 {
            let _ = write!(out, "{name}:{:pad$}", "", pad = width - name.chars().count() + 1);
        }
        let answer = match std::fs::File::open(name) {
            Ok(mut file) => file_type(&mut file, mime),
            Err(error) => format!("cannot open: {error}"),
        };
        let _ = writeln!(out, "{answer}");
    }
    0
}

/// file.c's `filetype`: the stat first, so a directory or a device is
/// named without a read, then a bounded read of the contents.
fn file_type(file: &mut std::fs::File, mime: bool) -> String {
    const OCTET: &str = "application/octet-stream";
    let metadata = match file.metadata() {
        Ok(metadata) => metadata,
        Err(error) => return format!("cannot stat: {error}"),
    };
    if metadata.is_dir() {
        return if mime { OCTET } else { "directory" }.into();
    }
    if let Some(special) = special_file(&metadata) {
        return if mime { OCTET.into() } else { special };
    }
    let mut data = Vec::with_capacity(SAMPLE);
    if let Err(error) = file.take(SAMPLE as u64).read_to_end(&mut data) {
        return format!("cannot read: {error}");
    }
    if mime {
        return match identify(&data).as_str() {
            "empty file" | "English text" | "Ascii" | "UTF-8 text" => "text/plain".into(),
            _ => OCTET.into(),
        };
    }
    identify(&data)
}

/// A file no file server keeps: on Plan 9 a stat whose type is neither
/// `M` (a mount) nor `|` (a pipe), named `#type/name`.  r9's devices
/// leave the type word zero, so there only a non-zero type is judged.
#[cfg(target_os = "r9")]
fn special_file(metadata: &std::fs::Metadata) -> Option<String> {
    use std::os::r9::fs::MetadataExt;
    let kind = metadata.type_();
    if kind == 0 || kind == u16::from(b'M') || kind == u16::from(b'|') {
        return None;
    }
    let kind = char::from_u32(u32::from(kind)).unwrap_or('?');
    Some(format!("special file #{kind}"))
}

#[cfg(not(target_os = "r9"))]
fn special_file(metadata: &std::fs::Metadata) -> Option<String> {
    let kind = metadata.file_type();
    (!kind.is_file() && !kind.is_dir()).then(|| "special file".into())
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
    fn each_name_is_padded_to_the_longest() {
        let dir = crate::text::scratch("file");
        let file = dir.join("f");
        std::fs::write(&file, b"hello there\n").unwrap();
        let file = file.to_str().unwrap().to_string();
        let directory = dir.to_str().unwrap().to_string();
        let mut out = Vec::new();
        assert_eq!(run(&[file.clone(), directory.clone()], &mut out, &mut Vec::new()), 0);
        let pad = " ".repeat(file.len() - directory.len() + 1);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("{file}: English text\n{directory}:{pad}directory\n")
        );
        let mut out = Vec::new();
        assert_eq!(run(&["-m".into(), file.clone()], &mut out, &mut Vec::new()), 0);
        assert_eq!(out, b"text/plain\n", "one name under -m is not labelled");
        assert_eq!(run(&["-z".into()], &mut Vec::new(), &mut Vec::new()), 2);
        crate::text::remove_scratch(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_device_is_judged_by_its_stat_and_an_endless_one_is_not_read_to_the_end() {
        let mut out = Vec::new();
        assert_eq!(run(&["/dev/null".into()], &mut out, &mut Vec::new()), 0);
        assert_eq!(out, b"/dev/null: special file\n");
        let mut zero = std::fs::File::open("/dev/zero").unwrap();
        assert_eq!(file_type(&mut zero, true), "application/octet-stream");
    }
}
