//! `lock` — keep a lock while a command runs (`lock(1)`).

use std::io::Write;

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let mut wait = false;
    let mut debug = false;
    let mut operands = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-w" => wait = true,
            "-d" => debug = true,
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: lock [-dw] lock [command [file]...]");
                return 2;
            }
            other => operands.push(other.to_string()),
        }
        index += 1;
    }
    if operands.is_empty() {
        let _ = writeln!(err, "usage: lock [-dw] lock [command [file]...]");
        return 2;
    }
    let lock = &operands[0];
    let guard = match acquire(lock, wait) {
        Ok(guard) => guard,
        Err(error) => {
            let _ = writeln!(err, "lock: {lock}: {error}");
            return 1;
        }
    };
    if debug {
        let _ = writeln!(err, "lock: holding {lock}");
    }
    if operands.len() == 1 {
        // No command: hold the lock until interrupted, as the donor does.
        let _ = guard;
        return 0;
    }
    let status = std::process::Command::new(&operands[1])
        .args(&operands[2..])
        .status();
    match status {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            let _ = writeln!(err, "lock: {}: {error}", operands[1]);
            1
        }
    }
}

fn acquire(path: &str, wait: bool) -> Result<std::fs::File, String> {
    let mut attempts = 0;
    loop {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(file) => return Ok(file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && wait => {
                attempts += 1;
                if attempts > 100 {
                    return Err("lock is held".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_is_created_and_refuses_a_second() {
        let dir = crate::text::scratch("lock");
        let path = dir.join("l");
        let args = vec![path.to_string_lossy().into_owned()];
        assert_eq!(run(&args, &mut Vec::new()), 0);
        assert!(path.exists());
        let mut err = Vec::new();
        assert_eq!(run(&args, &mut err), 1);
        assert!(String::from_utf8_lossy(&err).contains("lock:"));
        assert_eq!(run(&[], &mut Vec::new()), 2);
        crate::text::remove_scratch(&dir);
    }
}
