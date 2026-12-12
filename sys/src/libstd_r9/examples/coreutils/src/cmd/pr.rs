//! `pr` — print files in pages with headings (`pr(1)`).

use std::io::{Read, Write};

pub fn run(args: &[String], stdin: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut length = 66usize;
    let mut header = String::new();
    let mut columns = 1usize;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-h" => {
                index += 1;
                match args.get(index) {
                    Some(value) => header = value.clone(),
                    None => {
                        let _ = writeln!(
                            err,
                            "usage: pr [-h header] [-l lines] [-n columns] [file ...]"
                        );
                        return 2;
                    }
                }
            }
            "-l" => {
                index += 1;
                match args.get(index).and_then(|value| value.parse::<usize>().ok()) {
                    Some(value) if value > 5 => length = value,
                    _ => return 2,
                }
            }
            "-n" | "-c" => {
                index += 1;
                match args.get(index).and_then(|value| value.parse::<usize>().ok()) {
                    Some(value) if value > 0 => columns = value,
                    _ => return 2,
                }
            }
            "-t" | "-d" | "-f" | "-m" | "-s" | "-w" => {}
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: pr [-h header] [-l lines] [-n columns] [file ...]");
                return 2;
            }
            other => names.push(other.to_string()),
        }
        index += 1;
    }
    let mut data = Vec::new();
    if names.is_empty() {
        if let Err(error) = stdin.read_to_end(&mut data) {
            let _ = writeln!(err, "pr: {error}");
            return 1;
        }
    } else {
        for name in &names {
            match std::fs::read(name) {
                Ok(bytes) => data.extend_from_slice(&bytes),
                Err(error) => {
                    let _ = writeln!(err, "pr: {name}: {error}");
                    return 1;
                }
            }
        }
    }
    let lines = crate::text::lines_text(&data);
    let header =
        if header.is_empty() { names.first().cloned().unwrap_or_default() } else { header };
    pr(&lines, length, columns, &header, out);
    0
}

fn pr(lines: &[String], length: usize, columns: usize, header: &str, out: &mut dyn Write) {
    let body = length.saturating_sub(5).max(1);
    let per_page = body * columns;
    let pages = lines.len().div_ceil(per_page.max(1));
    for page in 0..pages {
        let _ = writeln!(out, "{header} Page {}", page + 1);
        let _ = writeln!(out);
        let _ = writeln!(out);
        let start = page * per_page;
        let end = (start + per_page).min(lines.len());
        for chunk in lines[start..end].chunks(columns.max(1)) {
            let _ = writeln!(out, "{}", chunk.join("\t"));
        }
        let _ = writeln!(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_has_a_heading_and_breaks() {
        let mut input = std::io::Cursor::new(b"a\nb\nc\nd\ne\nf\ng\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(
            run(
                &["-h".into(), "head".into(), "-l".into(), "7".into()],
                &mut input,
                &mut out,
                &mut Vec::new()
            ),
            0
        );
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("head Page 1"));
        assert!(text.contains("head Page 2"));
        assert!(text.contains("a\nb\n"));
    }
}
