//! `sha1sum` — SHA-1 digests of files (`sha1sum(1)`).

use std::io::{Read, Write};

use crate::hash;

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        if args[index] == "-2" {
            index += 1;
            let bits = args.get(index).map(String::as_str).unwrap_or("");
            if matches!(bits, "224" | "256" | "384" | "512") {
                let _ = writeln!(err, "sha1sum: SHA-2 {bits} is not in this build");
            } else {
                let _ = writeln!(err, "sha1sum: unknown number of sha2 bits: {bits}");
            }
            return 2;
        } else if args[index].starts_with('-') && args[index] != "-" {
            let _ = writeln!(err, "usage: sha1sum [file...]");
            return 2;
        } else {
            names.push(args[index].clone());
        }
        index += 1;
    }
    if names.is_empty() {
        let mut data = Vec::new();
        if let Err(error) = stdin.read_to_end(&mut data) {
            let _ = writeln!(err, "sha1sum: reading stdin: {error}");
            return 1;
        }
        let _ = writeln!(out, "{}", hash::hex(&hash::sha1(&data)));
        return 0;
    }
    let mut failed = false;
    for name in &names {
        match std::fs::read(name) {
            Ok(data) => {
                let _ = writeln!(out, "{}\t{name}", hash::hex(&hash::sha1(&data)));
            }
            Err(error) => {
                let _ = writeln!(err, "sha1sum: can't open {name}: {error}");
                failed = true;
            }
        }
    }
    if failed { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_standard_vectors() {
        let mut out = Vec::new();
        let mut input = std::io::Cursor::new(Vec::new());
        assert_eq!(run(&[], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709\n"
        );
        let mut out = Vec::new();
        let mut input = std::io::Cursor::new(b"abc".to_vec());
        assert_eq!(run(&[], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "a9993e364706816aba3e25717850c26c9cd0d89d\n"
        );
        assert_eq!(run(&["-2".into(), "256".into()], &mut input, &mut Vec::new(), &mut Vec::new()), 2);
    }
}
