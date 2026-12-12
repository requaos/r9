//! `tee` — copy the standard input to files and the standard output.

use std::io::{Read, Write};

pub fn run(args: &[String], stdin: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut append = false;
    let mut names = Vec::new();
    for argument in args {
        match argument.as_str() {
            "-a" => append = true,
            "-i" | "-u" => {}
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: tee [-ai] [file ...]");
                return 2;
            }
            other => names.push(other.to_string()),
        }
    }
    let mut files = Vec::new();
    let mut failed = false;
    for name in &names {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).mode_append(append);
        match options.open(name) {
            Ok(file) => files.push(file),
            Err(error) => {
                let _ = writeln!(err, "tee: cannot open {name}: {error}");
                failed = true;
            }
        }
    }
    let mut buffer = [0u8; 8192];
    loop {
        let count = match stdin.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) => {
                let _ = writeln!(err, "tee: read: {error}");
                failed = true;
                break;
            }
        };
        if let Err(error) = out.write_all(&buffer[..count]) {
            let _ = writeln!(err, "tee: write: {error}");
            failed = true;
            break;
        }
        for file in &mut files {
            if let Err(error) = file.write_all(&buffer[..count]) {
                let _ = writeln!(err, "tee: write: {error}");
                failed = true;
            }
        }
    }
    let _ = out.flush();
    if failed { 1 } else { 0 }
}

trait AppendMode {
    fn mode_append(&mut self, append: bool);
}

impl AppendMode for std::fs::OpenOptions {
    fn mode_append(&mut self, append: bool) {
        if append {
            self.append(true);
        } else {
            self.truncate(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_writes_every_destination() {
        let dir = crate::text::scratch("tee");
        let one = dir.join("one");
        let two = dir.join("two");
        let mut input = std::io::Cursor::new(b"hello\n".to_vec());
        let mut out = Vec::new();
        let code = run(
            &[one.to_str().unwrap().into(), two.to_str().unwrap().into()],
            &mut input,
            &mut out,
            &mut Vec::new(),
        );
        assert_eq!(code, 0);
        assert_eq!(out, b"hello\n");
        assert_eq!(std::fs::read(&one).unwrap(), b"hello\n");
        assert_eq!(std::fs::read(&two).unwrap(), b"hello\n");
        let mut input = std::io::Cursor::new(b"more\n".to_vec());
        run(
            &["-a".into(), one.to_str().unwrap().into()],
            &mut input,
            &mut Vec::new(),
            &mut Vec::new(),
        );
        assert_eq!(std::fs::read(&one).unwrap(), b"hello\nmore\n");
        crate::text::remove_scratch(&dir);
    }
}
