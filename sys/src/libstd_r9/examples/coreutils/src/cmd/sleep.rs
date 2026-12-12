//! `sleep` — suspend execution (`sleep(1)`).
//!
//! One floating-point number of seconds; zero is legal.

use std::io::Write;
use std::time::Duration;

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    if args.len() != 1 {
        let _ = writeln!(err, "usage: sleep time");
        return 2;
    }
    let seconds: f64 = match args[0].parse() {
        Ok(seconds) => seconds,
        Err(_) => {
            let _ = writeln!(err, "sleep: bad time {}", args[0]);
            return 2;
        }
    };
    if !seconds.is_finite() || seconds < 0.0 {
        let _ = writeln!(err, "sleep: bad time {}", args[0]);
        return 2;
    }
    std::thread::sleep(Duration::from_secs_f64(seconds));
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn zero_and_fractions_sleep() {
        assert_eq!(run(&args(&["0"]), &mut Vec::new()), 0);
        let start = std::time::Instant::now();
        assert_eq!(run(&args(&["0.01"]), &mut Vec::new()), 0);
        assert!(start.elapsed() >= std::time::Duration::from_millis(5));
    }

    #[test]
    fn bad_arguments_are_usage() {
        assert_eq!(run(&[], &mut Vec::new()), 2);
        assert_eq!(run(&args(&["-1"]), &mut Vec::new()), 2);
        assert_eq!(run(&args(&["x"]), &mut Vec::new()), 2);
        assert_eq!(run(&args(&["1", "2"]), &mut Vec::new()), 2);
    }
}
