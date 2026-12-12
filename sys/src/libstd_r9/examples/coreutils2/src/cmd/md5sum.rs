//! `md5sum` — MD5 digests of files (`md5sum(1)`).

use std::io::{Read, Write};

use crate::hash;

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    if args.iter().any(|argument| argument.starts_with('-') && argument != "-") {
        let _ = writeln!(err, "usage: md5sum [file...]");
        return 2;
    }
    if args.is_empty() {
        let mut data = Vec::new();
        if let Err(error) = stdin.read_to_end(&mut data) {
            let _ = writeln!(err, "md5sum: reading stdin: {error}");
            return 1;
        }
        let _ = writeln!(out, "{}", hash::hex(&hash::md5(&data)));
        return 0;
    }
    let mut failed = false;
    for name in args {
        match std::fs::read(name) {
            Ok(data) => {
                let _ = writeln!(out, "{}\t{name}", hash::hex(&hash::md5(&data)));
            }
            Err(error) => {
                let _ = writeln!(err, "md5sum: can't open {name}: {error}");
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
    fn a_file_and_the_standard_input_are_both_digested() {
        let dir = crate::text::scratch("md5sum");
        let file = dir.join("f");
        std::fs::write(&file, b"abc").unwrap();
        let mut out = Vec::new();
        assert_eq!(
            run(&[file.to_str().unwrap().into()], &mut std::io::empty(), &mut out, &mut Vec::new()),
            0
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "900150983cd24fb0d6963f7d28e17f72\t".to_string() + file.to_str().unwrap() + "\n"
        );
        let mut out = Vec::new();
        let mut input = std::io::Cursor::new(Vec::new());
        assert_eq!(run(&[], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "d41d8cd98f00b204e9800998ecf8427e\n");
        assert_eq!(run(&["-x".into()], &mut input, &mut Vec::new(), &mut Vec::new()), 2);
        crate::text::remove_scratch(&dir);
    }
}
