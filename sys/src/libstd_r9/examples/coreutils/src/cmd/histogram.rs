//! `histogram` — a text histogram of numbers from the input.
//!
//! Plan 9's `histogram` draws a window; a program with no unsafe code
//! and no draw device prints the same data as bars.

use std::io::{Read, Write};

pub fn run(args: &[String], stdin: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut width = 40usize;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-w" => {
                index += 1;
                match args.get(index).and_then(|value| value.parse::<usize>().ok()) {
                    Some(value) if value > 0 => width = value,
                    _ => {
                        let _ = writeln!(err, "usage: histogram [-w width] [file ...]");
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: histogram [-w width] [file ...]");
                return 2;
            }
            other => names.push(other.to_string()),
        }
        index += 1;
    }
    let mut values = Vec::new();
    if names.is_empty() {
        let mut input = String::new();
        if let Err(error) = stdin.read_to_string(&mut input) {
            let _ = writeln!(err, "histogram: {error}");
            return 1;
        }
        collect(&input, &mut values, err);
    } else {
        for name in &names {
            match std::fs::read(name) {
                Ok(bytes) => collect(&String::from_utf8_lossy(&bytes), &mut values, err),
                Err(error) => {
                    let _ = writeln!(err, "histogram: {name}: {error}");
                    return 1;
                }
            }
        }
    }
    let maximum = values.iter().copied().fold(0.0f64, f64::max);
    for value in values {
        let length = if maximum > 0.0 {
            ((value.max(0.0) / maximum) * width as f64).round() as usize
        } else {
            0
        };
        let _ = writeln!(out, "{value:12.6} {}", "#".repeat(length));
    }
    0
}

fn collect(input: &str, values: &mut Vec<f64>, err: &mut dyn Write) {
    for word in input.split_whitespace() {
        match word.parse::<f64>() {
            Ok(value) => values.push(value),
            Err(_) => {
                let _ = writeln!(err, "histogram: bad value {word}");
            }
        }
    }
}

#[allow(dead_code)]
fn scratch_marker() {}

#[cfg(test)]
use crate::text;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_scale_to_the_largest() {
        let mut input = std::io::Cursor::new(b"1 2 4\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&["-w".into(), "4".into()], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "    1.000000 #\n    2.000000 ##\n    4.000000 ####\n"
        );
    }

    #[test]
    fn a_plain_reader_skips_usage() {
        let mut input = std::io::Cursor::new(Vec::new());
        assert_eq!(
            run(&["-w".into(), "x".into()], &mut input, &mut Vec::new(), &mut Vec::new()),
            2
        );
        assert_eq!(run(&["-z".into()], &mut input, &mut Vec::new(), &mut Vec::new()), 2);
        let _ = text::now();
    }
}
