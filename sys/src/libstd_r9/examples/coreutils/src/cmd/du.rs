//! `du` — disk usage of a tree (`du(1)`).

use std::io::Write;

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut all = false;
    let mut summary = false;
    let mut bytes = false;
    let mut human = false;
    let mut block = 1024u64;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if argument.starts_with('-') && argument != "-" {
            for letter in argument[1..].chars() {
                match letter {
                    'a' => all = true,
                    's' => summary = true,
                    'n' => bytes = true,
                    'h' => human = true,
                    'q' | 'u' | 't' | 'e' | 'f' => {}
                    'b' => {
                        index += 1;
                        block = args
                            .get(index)
                            .and_then(|value| crate::text::parse_number(value, 10, true))
                            .unwrap_or(1024)
                            .max(1);
                    }
                    _ => {
                        let _ = writeln!(err, "usage: du [-aefhnqstu] [-b size] [file ...]");
                        return 2;
                    }
                }
            }
        } else {
            names.push(argument.clone());
        }
        index += 1;
    }
    if names.is_empty() {
        names.push(".".into());
    }
    let mut failed = false;
    for name in &names {
        if let Err(error) = walk(name, all, summary, bytes, human, block, out, true) {
            let _ = writeln!(err, "du: {name}: {error}");
            failed = true;
        }
    }
    if failed { 1 } else { 0 }
}

#[allow(clippy::too_many_arguments)]
fn walk(
    path: &str,
    all: bool,
    summary: bool,
    bytes: bool,
    human: bool,
    block: u64,
    out: &mut dyn Write,
    top: bool,
) -> Result<u64, String> {
    let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
    let total = if metadata.is_dir() {
        let mut total = metadata.len();
        let entries = std::fs::read_dir(path).map_err(|error| error.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let child = entry.path();
            let child_name = child.to_string_lossy();
            let size = walk(&child_name, all, summary, bytes, human, block, out, false)?;
            total += size;
        }
        if !summary {
            report(total, path, bytes, human, block, out);
        }
        total
    } else {
        // Plan 9's du reports a named file, and every file under -a.
        if all || top {
            report(metadata.len(), path, bytes, human, block, out);
        }
        metadata.len()
    };
    Ok(total)
}

fn report(total: u64, path: &str, bytes: bool, human: bool, block: u64, out: &mut dyn Write) {
    let value = if bytes { total } else { total.div_ceil(block) };
    if human {
        let _ = writeln!(out, "{}\t{path}", human_size(total));
    } else {
        let _ = writeln!(out, "{value}\t{path}");
    }
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "K", "M", "G", "T", "P"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1}{}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_file_is_reported() {
        let dir = crate::text::scratch("du-file");
        std::fs::write(dir.join("one"), vec![b'x'; 2048]).unwrap();
        let mut out = Vec::new();
        let args = vec![dir.join("one").to_string_lossy().into_owned()];
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text, format!("2\t{}\n", args[0]));
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn a_tree_is_summed_in_blocks() {
        let dir = crate::text::scratch("du");
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/file"), vec![b'x'; 1024]).unwrap();
        std::fs::write(dir.join("top"), b"y").unwrap();
        let mut out = Vec::new();
        let args = vec![dir.to_string_lossy().into_owned(), "-n".into()];
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("/sub\n"));
        assert!(!text.contains("\ttop"));
        let mut out = Vec::new();
        let args = vec!["-a".into(), "-n".into(), dir.to_string_lossy().into_owned()];
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("/top"));
        crate::text::remove_scratch(&dir);
    }
}
