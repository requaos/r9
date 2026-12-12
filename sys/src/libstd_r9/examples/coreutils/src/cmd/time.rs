//! `time` — run a command and report its time (`time(1)`).
//!
//! The std gives a child's wall clock and status, not its user and
//! system split, so those two are zero and the real time is measured.

use std::io::Write;
use std::time::Instant;

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    if args.is_empty() {
        let _ = writeln!(err, "usage: time command");
        return 2;
    }
    let start = Instant::now();
    let mut command = std::process::Command::new(&args[0]);
    command.args(&args[1..]);
    let status = command.status();
    let elapsed = start.elapsed().as_secs_f64();
    let (code, message) = match status {
        Ok(status) => (
            status.code().unwrap_or(1),
            status.code().map(|code| format!(" # status={code}")).unwrap_or_default(),
        ),
        Err(error) => {
            let _ = writeln!(err, "time: {}: {error}", args[0]);
            return 1;
        }
    };
    let _ = writeln!(
        err,
        "0.00u 0.00s {elapsed:.2}r\t{}",
        args.iter().take(5).cloned().collect::<Vec<_>>().join(" ")
    );
    let _ = message;
    if code == 0 { 0 } else { 1 }
}

pub fn format_time(user_ms: u64, system_ms: u64, real_ms: u64) -> String {
    format!(
        "{}.{:02}u {}.{:02}s {}.{:02}r",
        user_ms / 1000,
        (user_ms % 1000) / 10,
        system_ms / 1000,
        (system_ms % 1000) / 10,
        real_ms / 1000,
        (real_ms % 1000) / 10
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_fields_are_seconds_hundredths() {
        assert_eq!(format_time(1234, 567, 9999), "1.23u 0.56s 9.99r");
    }

    #[test]
    fn it_runs_a_command_or_asks_for_one() {
        assert_eq!(run(&[], &mut Vec::new()), 2);
        assert_eq!(run(&["/bin/sh".into(), "-c".into(), "true".into()], &mut Vec::new()), 0);
        assert_eq!(run(&["/bin/sh".into(), "-c".into(), "false".into()], &mut Vec::new()), 1);
        assert_eq!(run(&["/no/such/program".into()], &mut Vec::new()), 1);
    }
}
