//! `look` — lines beginning with a prefix (`look(1)`).

use std::io::Write;

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut fold = false;
    let mut prefix = None;
    let mut file = "/lib/words".to_string();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-f" | "-d" => fold = true,
            "-b" | "-t" => {}
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: look [-df] prefix [file]");
                return 2;
            }
            other => {
                if prefix.is_none() {
                    prefix = Some(other.to_string());
                } else {
                    file = other.to_string();
                }
            }
        }
        index += 1;
    }
    let Some(prefix) = prefix else {
        let _ = writeln!(err, "usage: look [-df] prefix [file]");
        return 2;
    };
    let data = match std::fs::read(&file) {
        Ok(data) => data,
        Err(error) => {
            let _ = writeln!(err, "look: can't open {file}: {error}");
            return 2;
        }
    };
    let needle = if fold { prefix.to_ascii_lowercase() } else { prefix.clone() };
    for line in crate::text::lines_text(&data) {
        let candidate = if fold { line.to_ascii_lowercase() } else { line.clone() };
        if candidate.starts_with(&needle) {
            let _ = writeln!(out, "{line}");
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prefix_selects_its_lines() {
        let dir = crate::text::scratch("look");
        let file = dir.join("words");
        std::fs::write(&file, b"apple\napricot\nbanana\n").unwrap();
        let mut out = Vec::new();
        let args = ["ap".to_string(), file.to_string_lossy().into_owned()];
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "apple\napricot\n");
        let mut out = Vec::new();
        let args = ["-f".to_string(), "BAN".to_string(), file.to_string_lossy().into_owned()];
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "banana\n");
        assert_eq!(run(&[], &mut Vec::new(), &mut Vec::new()), 2);
        crate::text::remove_scratch(&dir);
    }
}
