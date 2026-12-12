//! `mtime` — print a file's modification time and name (`mtime(1)`).

use std::io::Write;

use crate::text;

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    if args.is_empty() {
        let _ = writeln!(err, "usage: mtime file...");
        return 2;
    }
    let mut failed = false;
    for name in args {
        match std::fs::metadata(name) {
            Ok(metadata) => {
                let _ = writeln!(out, "{:11} {}", text::mtime_seconds(&metadata), name);
            }
            Err(error) => {
                let _ = writeln!(err, "stat {name}: {error}");
                failed = true;
            }
        }
    }
    if failed { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_eleven_columns_wide() {
        let dir = text::scratch("mtime");
        let file = dir.join("f");
        std::fs::write(&file, b"x").unwrap();
        crate::text::set_mtime(&file, 42).unwrap();
        let mut out = Vec::new();
        assert_eq!(run(&[file.to_str().unwrap().to_string()], &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("         42 "), "{text}");
        assert!(text.ends_with("/f\n"));
        assert_eq!(run(&[], &mut Vec::new(), &mut Vec::new()), 2);
        crate::text::remove_scratch(&dir);
    }
}
