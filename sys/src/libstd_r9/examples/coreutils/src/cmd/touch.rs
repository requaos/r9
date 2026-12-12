//! `touch` — set a file's mtime, creating it if needed (`touch(1)`).

use std::io::Write;
use std::path::Path;

use crate::text;

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let mut create = true;
    let mut seconds = text::now();
    let mut operands = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-c" => create = false,
            "-t" => {
                index += 1;
                match args.get(index).and_then(|value| value.parse::<i64>().ok()) {
                    Some(value) => seconds = value,
                    None => {
                        let _ = writeln!(err, "usage: touch [-c] [-t time] files");
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: touch [-c] [-t time] files");
                return 2;
            }
            other => operands.push(other.to_string()),
        }
        index += 1;
    }
    if operands.is_empty() {
        let _ = writeln!(err, "usage: touch [-c] [-t time] files");
        return 2;
    }
    let mut failed = false;
    for name in operands {
        let path = Path::new(&name);
        if !path.exists() {
            if !create {
                let _ = writeln!(err, "touch: {name}: does not exist");
                failed = true;
                continue;
            }
            if let Err(error) =
                std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(path)
            {
                let _ = writeln!(err, "touch: {name}: {error}");
                failed = true;
                continue;
            }
        }
        if let Err(error) = text::set_mtime(path, seconds) {
            let _ = writeln!(err, "touch: {name}: {error}");
            failed = true;
        }
    }
    if failed { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn it_creates_and_times_a_file() {
        let dir = text::scratch("touch");
        let file = dir.join("new");
        assert_eq!(run(&args(&["-t", "1000000000", file.to_str().unwrap()]), &mut Vec::new()), 0);
        let metadata = std::fs::metadata(&file).unwrap();
        assert_eq!(text::mtime_seconds(&metadata), 1_000_000_000);
        assert_eq!(
            run(&args(&["-c", "-t", "1", dir.join("no").to_str().unwrap()]), &mut Vec::new()),
            1
        );
        assert!(!dir.join("no").exists());
        assert_eq!(run(&args(&[]), &mut Vec::new()), 2);
        text::remove_scratch(&dir);
    }
}
