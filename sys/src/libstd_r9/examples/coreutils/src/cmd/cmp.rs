//! `cmp` — compare two files byte by byte (`cmp(1)`).

use std::io::Write;

use crate::text;

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut silent = false;
    let mut list = false;
    let mut lines = false;
    let mut operands = Vec::new();
    for argument in args {
        match argument.as_str() {
            "-s" => silent = true,
            "-l" => list = true,
            "-L" => lines = true,
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: cmp [-lLs] file1 file2 [offset1 [offset2]]");
                return 2;
            }
            other => operands.push(other.to_string()),
        }
    }
    if operands.len() < 2 || operands.len() > 4 {
        let _ = writeln!(err, "usage: cmp [-lLs] file1 file2 [offset1 [offset2]]");
        return 2;
    }
    let mut data = Vec::new();
    for name in &operands[..2] {
        match std::fs::read(name) {
            Ok(bytes) => data.push(bytes),
            Err(error) => {
                if !silent {
                    let _ = writeln!(err, "cmp: {name}: {error}");
                }
                return 2;
            }
        }
    }
    let offsets = [
        operands.get(2).and_then(|value| text::parse_number(value, 10, true)).unwrap_or(0) as usize,
        operands.get(3).and_then(|value| text::parse_number(value, 10, true)).unwrap_or(0) as usize,
    ];
    if offsets[0] > data[0].len() || offsets[1] > data[1].len() {
        if !silent {
            let _ = writeln!(err, "cmp: seek past end of file");
        }
        return 2;
    }
    let left = &data[0][offsets[0]..];
    let right = &data[1][offsets[1]..];
    let mut line = 1i64;
    let mut differ = false;
    for index in 0..left.len().min(right.len()) {
        if left[index] != right[index] {
            differ = true;
            if silent {
                return 1;
            }
            if !list {
                let _ = write!(out, "{} {} differ: char {}", operands[0], operands[1], index + 1);
                if lines {
                    let _ = writeln!(out, " line {line}");
                } else {
                    let _ = writeln!(out);
                }
                return 1;
            }
            let _ = writeln!(out, "{:6} 0x{:02x} 0x{:02x}", index + 1, left[index], right[index]);
        }
        if left[index] == b'\n' {
            line += 1;
        }
    }
    if left.len() == right.len() {
        return if differ { 1 } else { 0 };
    }
    if !silent {
        let (shorter, longer, count) = if left.len() < right.len() {
            (&operands[0], &operands[1], left.len())
        } else {
            (&operands[1], &operands[0], right.len())
        };
        let _ = writeln!(out, "EOF on {shorter} after {count} bytes");
        let _ = longer;
    }
    1
}

// The donor prints its report on the standard output.

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn equal_and_different_files() {
        let dir = text::scratch("cmp");
        let one = dir.join("one");
        let two = dir.join("two");
        std::fs::write(&one, b"abc\ndef\n").unwrap();
        std::fs::write(&two, b"abc\ndef\n").unwrap();
        assert_eq!(
            run(
                &args(&[one.to_str().unwrap(), two.to_str().unwrap()]),
                &mut Vec::new(),
                &mut Vec::new()
            ),
            0
        );
        std::fs::write(&two, b"abc\nxef\n").unwrap();
        let mut out = Vec::new();
        assert_eq!(
            run(&args(&[one.to_str().unwrap(), two.to_str().unwrap()]), &mut out, &mut Vec::new()),
            1
        );
        assert!(String::from_utf8_lossy(&out).contains("differ: char 5"));
        let mut out = Vec::new();
        assert_eq!(
            run(
                &args(&["-L", one.to_str().unwrap(), two.to_str().unwrap()]),
                &mut out,
                &mut Vec::new()
            ),
            1
        );
        assert!(String::from_utf8_lossy(&out).contains("line 2"));
        assert_eq!(
            run(
                &args(&["-s", one.to_str().unwrap(), two.to_str().unwrap()]),
                &mut Vec::new(),
                &mut Vec::new()
            ),
            1
        );
        text::remove_scratch(&dir);
    }

    #[test]
    fn a_short_file_is_an_eof() {
        let dir = text::scratch("cmp-eof");
        let one = dir.join("one");
        let two = dir.join("two");
        std::fs::write(&one, b"abc").unwrap();
        std::fs::write(&two, b"abcd").unwrap();
        let mut out = Vec::new();
        assert_eq!(
            run(&args(&[one.to_str().unwrap(), two.to_str().unwrap()]), &mut out, &mut Vec::new()),
            1
        );
        assert!(String::from_utf8_lossy(&out).contains("EOF on"));
        text::remove_scratch(&dir);
    }
}
