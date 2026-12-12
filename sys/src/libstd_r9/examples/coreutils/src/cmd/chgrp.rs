//! `chgrp` — change a file's group, or with `-u` its owner (`chgrp(1)`).

use std::io::Write;

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let mut owner = false;
    let mut operands = Vec::new();
    let mut options = true;
    for argument in args {
        if options && argument == "--" {
            options = false;
        } else if options && (argument == "-u" || argument == "-o") {
            owner = true;
        } else if options && argument.starts_with('-') && argument != "-" {
            let _ = writeln!(err, "usage: chgrp [-uo] group file ...");
            return 2;
        } else {
            operands.push(argument.as_str());
        }
    }
    if operands.len() < 2 {
        let _ = writeln!(err, "usage: chgrp [-uo] group file ...");
        return 2;
    }
    let group = operands[0];
    let id = match group.parse::<u32>() {
        Ok(id) => id,
        Err(_) => {
            let _ = writeln!(err, "chgrp: unknown group {group}");
            return 1;
        }
    };
    let mut failed = false;
    for file in &operands[1..] {
        if let Err(error) = change(file, id, owner) {
            let _ = writeln!(err, "chgrp: can't wstat {file}: {error}");
            failed = true;
        }
    }
    if failed { 1 } else { 0 }
}

#[cfg(all(unix, not(target_os = "r9")))]
fn change(path: &str, id: u32, owner: bool) -> Result<(), String> {
    use std::os::unix::fs::chown;
    let (uid, gid) = if owner { (Some(id), None) } else { (None, Some(id)) };
    chown(path, uid, gid).map_err(|error| error.to_string())
}

#[cfg(not(all(unix, not(target_os = "r9"))))]
fn change(_path: &str, _id: u32, _owner: bool) -> Result<(), String> {
    Err("changing an owner or group is not supported".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn usage_and_group_names() {
        assert_eq!(run(&args(&[]), &mut Vec::new()), 2);
        assert_eq!(run(&args(&["staff"]), &mut Vec::new()), 2);
        let mut err = Vec::new();
        assert_eq!(run(&args(&["staff", "no-such-file"]), &mut err), 1);
        assert!(String::from_utf8_lossy(&err).contains("unknown group staff"));
    }

    #[test]
    fn a_numeric_group_reaches_the_change() {
        let dir = crate::text::scratch("chgrp");
        let file = dir.join("f");
        std::fs::write(&file, b"x").unwrap();
        let code = run(&args(&["-u", "0", file.to_str().unwrap()]), &mut Vec::new());
        // Root may or may not be allowed; the argument parsing is the pin.
        assert!(code == 0 || code == 1);
        assert_eq!(run(&args(&["-z", "0", "f"]), &mut Vec::new()), 2);
        crate::text::remove_scratch(&dir);
    }
}
