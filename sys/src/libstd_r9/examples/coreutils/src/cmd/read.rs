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
    // read.c's `lines`: a line that comes back empty is the end, and the
    // status says so; `-m` always reads to it.
    let mut eof = false;
    let mut lines =
        |reader: &mut dyn Read, name: &str, out: &mut dyn Write| -> Result<(), String> {
            let mut remaining = count.unwrap_or(1);
            loop {
                match copy_line(reader, out) {
                    Ok(0) => {
                        eof = true;
                        return Ok(());
                    }
                    Ok(_) => {}
                    Err(error) => return Err(format!("read: error reading {name}: {error}")),
                }
                remaining = remaining.saturating_sub(1);
                if !multi && remaining == 0 {
                    return Ok(());
                }
            }
        };
    if names.is_empty() {
        if let Err(error) = lines(stdin, "<stdin>", out) {
            let _ = writeln!(err, "{error}");
            return 1;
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
            if let Err(error) = lines(&mut file, &name, out) {
                let _ = writeln!(err, "{error}");
                return 1;
            }
        }
    }
    let _ = out.flush();
    if eof { 1 } else { 0 }
}

/// One line, a byte per read as read.c takes it, so nothing past the
/// newline leaves the descriptor.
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
        assert_eq!(run(&["-m".into()], &mut input, &mut out, &mut Vec::new()), 1);
        assert_eq!(out, b"a\nb\nc\n");
        let mut input = std::io::Cursor::new(b"a\nb\nc\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&["-n".into(), "2".into()], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(out, b"a\nb\n");
    }

    #[test]
    fn nothing_past_the_newline_is_read() {
        let mut input = std::io::Cursor::new(b"a\nb\nc".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&[], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(input.position(), 2, "the next process gets b");
        assert_eq!(run(&["-n".into(), "2".into()], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(out, b"a\nb\nc", "an unterminated line comes back as it was");
    }

    #[test]
    fn running_out_of_lines_is_the_eof_status() {
        let mut input = std::io::Cursor::new(b"a\nb\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&["-n".into(), "3".into()], &mut input, &mut out, &mut Vec::new()), 1);
        assert_eq!(out, b"a\nb\n");
        let mut input = std::io::Cursor::new(b"a\n".to_vec());
        assert_eq!(run(&["-m".into()], &mut input, &mut Vec::new(), &mut Vec::new()), 1);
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
