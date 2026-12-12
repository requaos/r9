//! `split` — split a text file into pieces (`split(1)`).

use std::io::{Read, Write};

pub fn run(args: &[String], stdin: &mut dyn Read, err: &mut dyn Write) -> i32 {
    let mut count = 1000usize;
    let mut stem = "x".to_string();
    let mut suffix = String::new();
    let mut name = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-l" | "-n" => {
                index += 1;
                match args.get(index).and_then(|value| value.parse::<usize>().ok()) {
                    Some(value) if value > 0 => count = value,
                    _ => {
                        let _ =
                            writeln!(err, "usage: split [-l lines] [-f stem] [-s suffix] [file]");
                        return 2;
                    }
                }
            }
            "-f" => {
                index += 1;
                match args.get(index) {
                    Some(value) => stem = value.clone(),
                    None => {
                        let _ =
                            writeln!(err, "usage: split [-l lines] [-f stem] [-s suffix] [file]");
                        return 2;
                    }
                }
            }
            "-s" => {
                index += 1;
                match args.get(index) {
                    Some(value) => suffix = value.clone(),
                    None => {
                        let _ =
                            writeln!(err, "usage: split [-l lines] [-f stem] [-s suffix] [file]");
                        return 2;
                    }
                }
            }
            "-x" | "-i" => {}
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: split [-l lines] [-f stem] [-s suffix] [file]");
                return 2;
            }
            other => {
                if name.is_some() {
                    let _ = writeln!(err, "usage: split [-l lines] [-f stem] [-s suffix] [file]");
                    return 2;
                }
                name = Some(other.to_string());
            }
        }
        index += 1;
    }
    let data = match name {
        Some(name) => match std::fs::read(&name) {
            Ok(data) => data,
            Err(error) => {
                let _ = writeln!(err, "split: can't open {name}: {error}");
                return 1;
            }
        },
        None => {
            let mut data = Vec::new();
            if let Err(error) = stdin.read_to_end(&mut data) {
                let _ = writeln!(err, "split: {error}");
                return 1;
            }
            data
        }
    };
    let lines = crate::text::lines_text(&data);
    let mut failed = false;
    for (piece, chunk) in lines.chunks(count.max(1)).enumerate() {
        let name = format!("{stem}{}{suffix}", piece_name(piece, &suffix));
        let mut text = chunk.join("\n");
        text.push('\n');
        if let Err(error) = std::fs::write(&name, text) {
            let _ = writeln!(err, "split: {name}: {error}");
            failed = true;
        }
    }
    if failed { 1 } else { 0 }
}

/// `aa`, `ab`, …; a non-empty suffix is appended instead.
fn piece_name(piece: usize, suffix: &str) -> String {
    if !suffix.is_empty() {
        return piece.to_string();
    }
    let low = b'a' + (piece % 26) as u8;
    let high = b'a' + ((piece / 26) % 26) as u8;
    format!("{}{}", high as char, low as char)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_are_lines_and_names_advance() {
        let dir = crate::text::scratch("split");
        let file = dir.join("in");
        std::fs::write(&file, b"1\n2\n3\n4\n5\n").unwrap();
        let stem = format!("{}/x", dir.display());
        let mut err = Vec::new();
        assert_eq!(
            run(
                &["-l".into(), "2".into(), "-f".into(), stem, file.to_str().unwrap().into()],
                &mut std::io::empty(),
                &mut err
            ),
            0
        );
        assert_eq!(std::fs::read(dir.join("xaa")).unwrap(), b"1\n2\n");
        assert_eq!(std::fs::read(dir.join("xab")).unwrap(), b"3\n4\n");
        assert_eq!(std::fs::read(dir.join("xac")).unwrap(), b"5\n");
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn a_named_stem_and_suffix() {
        let dir = crate::text::scratch("split-stem");
        let stem = format!("{}/part", dir.display());
        let mut input = std::io::Cursor::new(b"a\nb\n".to_vec());
        assert_eq!(
            run(
                &["-l".into(), "1".into(), "-f".into(), stem, "-s".into(), ".txt".into()],
                &mut input,
                &mut Vec::new()
            ),
            0
        );
        assert!(dir.join("part0.txt").exists());
        assert!(dir.join("part1.txt").exists());
        crate::text::remove_scratch(&dir);
    }
}
