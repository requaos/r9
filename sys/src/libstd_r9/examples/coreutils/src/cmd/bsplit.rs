//! `bsplit` — split files, or standard input if none are named, at a byte limit.

use std::io::{Read, Write};

pub fn run(args: &[String], stdin: &mut dyn Read, err: &mut dyn Write) -> i32 {
    let mut prefix = "bs.".to_string();
    let mut size = 512 * 1024 * 1024u64;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-d" => {}
            "-p" => {
                index += 1;
                match args.get(index) {
                    Some(value) => prefix = value.clone(),
                    None => {
                        let _ = writeln!(err, "usage: bsplit [-d][-p pfx][-s size] [file...]");
                        return 2;
                    }
                }
            }
            "-s" => {
                index += 1;
                match args.get(index).and_then(|value| crate::text::parse_number(value, 10, true)) {
                    Some(value) if value > 0 => size = value,
                    _ => {
                        let _ = writeln!(err, "usage: bsplit [-d][-p pfx][-s size] [file...]");
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: bsplit [-d][-p pfx][-s size] [file...]");
                return 2;
            }
            other => names.push(other.to_string()),
        }
        index += 1;
    }
    let data: Vec<u8> = if names.is_empty() {
        let mut data = Vec::new();
        match stdin.read_to_end(&mut data) {
            Ok(_) => data,
            Err(error) => {
                let _ = writeln!(err, "bsplit: {error}");
                return 1;
            }
        }
    } else {
        let mut all = Vec::new();
        for name in &names {
            match std::fs::read(name) {
                Ok(mut data) => all.append(&mut data),
                Err(error) => {
                    let _ = writeln!(err, "bsplit: can't open {name}: {error}");
                    return 1;
                }
            }
        }
        all
    };
    for (piece, chunk) in data.chunks(size as usize).enumerate() {
        let name = format!("{prefix}{piece:05}");
        if let Err(error) = std::fs::write(&name, chunk) {
            let _ = writeln!(err, "bsplit: can't create {name}: {error}");
            return 1;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_pieces_are_five_digit_numbered() {
        let dir = crate::text::scratch("bsplit");
        let input = dir.join("in");
        std::fs::write(&input, b"abcdefgh").unwrap();
        let prefix = format!("{}/p", dir.display());
        assert_eq!(
            run(
                &["-s".into(), "3".into(), "-p".into(), prefix, input.to_str().unwrap().into()],
                &mut std::io::empty(),
                &mut Vec::new()
            ),
            0
        );
        assert_eq!(std::fs::read(dir.join("p00000")).unwrap(), b"abc");
        assert_eq!(std::fs::read(dir.join("p00001")).unwrap(), b"def");
        assert_eq!(std::fs::read(dir.join("p00002")).unwrap(), b"gh");
        crate::text::remove_scratch(&dir);
    }
}
