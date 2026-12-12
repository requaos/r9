//! `read` — one line, `-n` lines, or `-m` every line (`read(1)`).

use std::io::{Read, Write};

pub fn run(args: &[String], stdin: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut multi = false;
    let mut count: Option<usize> = None;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-m" => multi = true,
            "-n" => {
                index += 1;
                match args.get(index).and_then(|value| value.parse::<usize>().ok()) {
                    Some(value) => count = Some(value),
                    None => {
                        let _ = writeln!(err, "usage: read [-m] [-n nlines] [files...]");
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: read [-m] [-n nlines] [files...]");
                return 2;
            }
            other => names.push(other.to_string()),
        }
        index += 1;
    }
    let budget = |from: &mut usize| -> bool {
        if multi {
            return true;
        }
        if *from == 0 {
            return false;
        }
        *from -= 1;
        true
    };
    let mut written = false;
    if names.is_empty() {
        let mut remaining = count.unwrap_or(1);
        while budget(&mut remaining) {
            match copy_line(stdin, out) {
                Ok(0) => break,
                Ok(_) => written = true,
                Err(error) => {
                    let _ = writeln!(err, "read: error reading <stdin>: {error}");
                    return 1;
                }
            }
        }
    } else {
        for name in names {
            let mut file = match std::fs::File::open(&name) {
                Ok(file) => file,
                Err(error) => {
                    let _ = writeln!(err, "read: can't open {name}: {error}");
                    return 1;
                }
            };
            let mut remaining = count.unwrap_or(1);
            while budget(&mut remaining) {
                match copy_line(&mut file, out) {
                    Ok(0) => break,
                    Ok(_) => written = true,
                    Err(error) => {
                        let _ = writeln!(err, "read: error reading {name}: {error}");
                        return 1;
                    }
                }
            }
        }
    }
    let _ = out.flush();
    if written { 0 } else { 1 }
}

fn copy_line(reader: &mut dyn Read, out: &mut dyn Write) -> std::io::Result<usize> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        let count = reader.read(&mut byte)?;
        if count == 0 {
            break;
        }
        line.push(byte[0]);
        if byte[0] == b'\n' {
            break;
        }
    }
    if !line.is_empty() {
        out.write_all(&line)?;
    }
    Ok(line.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_is_the_default_and_m_takes_all() {
        let mut input = std::io::Cursor::new(b"a\nb\nc\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&[], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(out, b"a\n");
        let mut input = std::io::Cursor::new(b"a\nb\nc\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&["-m".into()], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(out, b"a\nb\nc\n");
        let mut input = std::io::Cursor::new(b"a\nb\nc\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&["-n".into(), "2".into()], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(out, b"a\nb\n");
    }

    #[test]
    fn an_empty_input_is_an_eof_status() {
        let mut input = std::io::Cursor::new(Vec::new());
        assert_eq!(run(&[], &mut input, &mut Vec::new(), &mut Vec::new()), 1);
        assert_eq!(
            run(&["-n".into(), "x".into()], &mut input, &mut Vec::new(), &mut Vec::new()),
            2
        );
    }
}
