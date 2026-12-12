//! `p` — print a file a page at a time (`p(1)`).
//!
//! Without a console to pause at, the pages are written with a form feed
//! between them.

use std::io::{Read, Write};

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut page = 22usize;
    let mut names = Vec::new();
    for argument in args {
        if let Some(value) = argument.strip_prefix('-') {
            if let Ok(value) = value.parse::<usize>() {
                if value > 0 {
                    page = value;
                }
                continue;
            }
            if !value.is_empty() {
                let _ = writeln!(err, "usage: p [-pages] [file ...]");
                return 2;
            }
            names.push(argument.clone());
        } else {
            names.push(argument.clone());
        }
    }
    let mut data = Vec::new();
    if names.is_empty() {
        if let Err(error) = stdin.read_to_end(&mut data) {
            let _ = writeln!(err, "p: {error}");
            return 1;
        }
    } else {
        for name in &names {
            match std::fs::read(name) {
                Ok(bytes) => data.extend_from_slice(&bytes),
                Err(error) => {
                    let _ = writeln!(err, "p: can't open {name}: {error}");
                    return 1;
                }
            }
        }
    }
    let text = crate::text::lines_text(&data);
    for (index, chunk) in text.chunks(page.max(1)).enumerate() {
        if index > 0 {
            let _ = writeln!(out, "\u{c}");
        }
        for line in chunk {
            let _ = writeln!(out, "{line}");
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_end_with_a_form_feed() {
        let mut input = std::io::Cursor::new(b"1\n2\n3\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&["-2".into()], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "1\n2\n\u{c}\n3\n");
        assert_eq!(run(&["-x".into()], &mut std::io::empty(), &mut Vec::new(), &mut Vec::new()), 2);
    }
}
