//! `fortune` — a line from the fortune file (`fortune(1)`).

use std::io::Write;

use crate::cmd::random::Rng;

pub const DEFAULT: &str = "/sys/games/lib/fortunes";

const FALLBACK: &[&str] = &[
    "Misfortune favors the bold.",
    "A watched process never exits.",
    "The name space is what you make it.",
    "To err is human; to recurse, divine.",
];

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    if args.len() > 1 || args.first().is_some_and(|argument| argument.starts_with('-')) {
        let _ = writeln!(err, "usage: fortune [file]");
        return 2;
    }
    let path = args.first().map(String::as_str).unwrap_or(DEFAULT);
    let lines = std::fs::read(path)
        .map(|bytes| {
            crate::text::lines_text(&bytes)
                .into_iter()
                .filter(|line| !line.trim().is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|_| FALLBACK.iter().map(|line| (*line).to_string()).collect());
    if args.is_empty() && !std::path::Path::new(path).exists() {
        // The built-in list stands in for a system without the file.
    } else if lines.is_empty() {
        let _ = writeln!(out, "Misfortune!");
        return 1;
    }
    if lines.is_empty() {
        let _ = writeln!(out, "Misfortune!");
        return 1;
    }
    let mut rng = Rng::from_clock();
    let index = (rng.next() % lines.len() as u64) as usize;
    let _ = writeln!(out, "{}", lines[index]);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_with_one_line_answers_it() {
        let dir = crate::text::scratch("fortune");
        let file = dir.join("fortunes");
        std::fs::write(&file, b"only one\n").unwrap();
        let mut out = Vec::new();
        assert_eq!(run(&[file.to_string_lossy().into_owned()], &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "only one\n");
        let mut out = Vec::new();
        assert_eq!(
            run(&[dir.join("none").to_string_lossy().into_owned()], &mut out, &mut Vec::new()),
            0
        );
        assert!(FALLBACK.iter().any(|line| out.ends_with(format!("{line}\n").as_bytes())));
        crate::text::remove_scratch(&dir);
    }
}
