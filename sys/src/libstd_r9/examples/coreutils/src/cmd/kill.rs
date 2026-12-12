//! `kill` — print commands that kill processes (`kill(1)`).
//!
//! Plan 9's `kill` is the rc script `/rc/bin/kill`: it reads `ps`'s
//! answer and prints, for every process of the current user with a named
//! command, `echo kill >/proc/<pid>/note # <command>`.  `-s` writes the
//! process's `ctl` instead, the script's `slay`.

use std::io::Write;
use std::path::Path;

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let user = current_user();
    run_in_as(Path::new("/proc"), &user, args, out, err)
}

fn current_user() -> String {
    std::env::var("user")
        .ok()
        .filter(|user| !user.is_empty())
        .or_else(|| {
            let text = std::fs::read_to_string("/dev/user").ok()?;
            let user = text.trim();
            (!user.is_empty()).then(|| user.to_string())
        })
        .unwrap_or_else(|| "none".into())
}

pub fn run_in_as(
    root: &Path,
    user: &str,
    args: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut control = false;
    let mut names = Vec::new();
    let mut options = true;
    for argument in args {
        if options && argument == "-s" {
            control = true;
        } else if options && argument.starts_with('-') && argument.len() > 1 {
            let _ = writeln!(err, "usage: kill [-s] name ...");
            return 2;
        } else {
            names.push(argument.as_str());
            options = false;
        }
    }
    if names.is_empty() {
        let _ = writeln!(err, "usage: kill [-s] name ...");
        return 2;
    }
    let directory = match std::fs::read_dir(root) {
        Ok(directory) => directory,
        Err(error) => {
            let _ = writeln!(err, "kill: /proc: {error}");
            return 1;
        }
    };
    let mut pids = Vec::new();
    for entry in directory.flatten() {
        if let Some(name) = entry.file_name().to_str()
            && let Ok(pid) = name.parse::<u32>()
        {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    for pid in pids {
        let status = match std::fs::read_to_string(root.join(pid.to_string()).join("status")) {
            Ok(status) => status,
            Err(_) => continue,
        };
        let fields: Vec<&str> = status.split_whitespace().collect();
        if fields.len() < 2 || fields[1] != user {
            continue;
        }
        if !names.iter().any(|name| *name == fields[0]) {
            continue;
        }
        let file = if control { "ctl" } else { "note" };
        let _ = writeln!(out, "echo kill >/proc/{pid}/{file} # {}", fields[0]);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn names_of_the_current_user_are_selected() {
        let root = crate::text::scratch("kill");
        for (pid, text, user) in [
            (1, "init", "glenda"),
            (2, "cat", "glenda"),
            (3, "cat", "wanda"),
            (4, "grep", "glenda"),
        ] {
            let dir = root.join(pid.to_string());
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(
                dir.join("status"),
                format!("{text} {user} Running 0 0 0 0 0 0 1 1 1\n"),
            )
            .unwrap();
        }
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run_in_as(&root, "glenda", &args(&["cat"]), &mut out, &mut err), 0);
        assert_eq!(String::from_utf8_lossy(&out), "echo kill >/proc/2/note # cat\n");
        let mut out = Vec::new();
        assert_eq!(
            run_in_as(&root, "glenda", &args(&["-s", "cat", "grep"]), &mut out, &mut err),
            0
        );
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("2/ctl") && text.contains("4/ctl"), "{text}");
        crate::text::remove_scratch(&root);
    }

    #[test]
    fn usage_needs_a_name() {
        assert_eq!(run_in_as(Path::new("/proc"), "x", &[], &mut Vec::new(), &mut Vec::new()), 2);
        assert_eq!(
            run_in_as(
                Path::new("/proc"),
                "x",
                &args(&["-z", "cat"]),
                &mut Vec::new(),
                &mut Vec::new()
            ),
            2
        );
    }
}
