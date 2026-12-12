//! `ps` — process status (`ps(1)`), from Plan 9's `/proc`.
//!
//! `/proc/<pid>/status`'s twelve fields are read as the donor reads them:
//! text, user, state, six CPU times, memory, base priority, priority.
//! `-a` shows the args, `-p` the priorities, `-r` the elapsed real time.

use std::io::Write;
use std::path::Path;

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    run_in(Path::new("/proc"), args, out, err)
}

pub fn run_in(root: &Path, args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut show_args = false;
    let mut show_priority = false;
    let mut show_real = false;
    for argument in args {
        if argument.starts_with('-') && argument.len() > 1 {
            for letter in argument[1..].chars() {
                match letter {
                    'a' => show_args = true,
                    'p' => show_priority = true,
                    'r' => show_real = true,
                    other => {
                        let _ = writeln!(err, "ps: unknown option -{other}");
                        return 2;
                    }
                }
            }
        } else {
            let _ = writeln!(err, "usage: ps [-apr]");
            return 2;
        }
    }
    let mut pids = Vec::new();
    let directory = match std::fs::read_dir(root) {
        Ok(directory) => directory,
        Err(error) => {
            let _ = writeln!(err, "ps: /proc: {error}");
            return 1;
        }
    };
    for entry in directory.flatten() {
        if let Some(name) = entry.file_name().to_str()
            && let Ok(pid) = name.parse::<u32>()
        {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    if pids.is_empty() {
        let _ = writeln!(err, "ps: empty directory /proc");
        return 1;
    }
    for pid in pids {
        let status = match std::fs::read_to_string(root.join(pid.to_string()).join("status")) {
            Ok(status) => status,
            Err(_) => continue,
        };
        let fields: Vec<&str> = status.split_whitespace().collect();
        if fields.len() < 12 {
            continue;
        }
        let utime = fields[3].parse::<u64>().unwrap_or(0) / 1000;
        let stime = fields[4].parse::<u64>().unwrap_or(0) / 1000;
        let rtime = fields[5].parse::<u64>().unwrap_or(0) / 1000;
        let size = fields[9];
        let mut priority = String::new();
        if show_priority {
            priority = format!(" {:2} {:2}", fields[10], fields[11]);
        }
        let mut real = String::new();
        if show_real {
            let text = if rtime >= 86_400 {
                format!(
                    "{}:{:02}:{:02}:{:02}",
                    rtime / 86_400,
                    (rtime / 3600) % 24,
                    (rtime / 60) % 60,
                    rtime % 60
                )
            } else if rtime >= 3_600 {
                format!("{}:{:02}:{:02}", rtime / 3600, (rtime / 60) % 60, rtime % 60)
            } else {
                format!("{}:{:02}", rtime / 60, rtime % 60)
            };
            real = format!(" {text:>12}");
        }
        let state = format!("{:<8.8}", fields[2]);
        let _ = write!(
            out,
            "{:<10} {:>8}{} {:>4}:{:02} {:>3}:{:02} {} {:>7}K {:<8} ",
            fields[1],
            pid,
            real,
            utime / 60,
            utime % 60,
            stime / 60,
            stime % 60,
            priority,
            size,
            state
        );
        let name = fields[0];
        if show_args {
            match std::fs::read_to_string(root.join(pid.to_string()).join("args")) {
                Ok(args) if !args.is_empty() => {
                    let _ = writeln!(out, "{}", args.trim_end().replace('\n', " "));
                }
                _ => {
                    let _ = writeln!(out, "{name}");
                }
            }
        } else {
            let _ = writeln!(out, "{name}");
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    fn fixture() -> std::path::PathBuf {
        let root = crate::text::scratch("ps");
        for (pid, status, cmd, command_args) in [
            (1, "init glenda Running 1000 0 5000 0 0 0 512 10 10", "init", None),
            (12, "cat wanda Wakeme 2000 3000 9000 0 0 0 256 10 5", "cat", Some("-u file\n")),
        ] {
            let dir = root.join(pid.to_string());
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("status"), format!("{status}\n")).unwrap();
            if let Some(content) = command_args {
                std::fs::write(dir.join("args"), content).unwrap();
            }
            let _ = cmd;
        }
        root
    }

    #[test]
    fn the_donor_columns_are_there() {
        let root = fixture();
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run_in(&root, &args(&[]), &mut out, &mut err), 0);
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("glenda"), "{text}");
        assert!(text.contains("Running"), "{text}");
        assert!(text.contains("    512K"), "{text}");
        assert!(text.lines().count() == 2, "{text}");
        crate::text::remove_scratch(&root);
    }

    #[test]
    fn a_p_r_choose_args_priorities_and_time() {
        let root = fixture();
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run_in(&root, &args(&["-a", "-p", "-r"]), &mut out, &mut err), 0);
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("10 10"), "{text}");
        assert!(text.contains("0:09"), "{text}");
        assert!(text.contains("-u file"), "{text}");
        crate::text::remove_scratch(&root);
    }

    #[test]
    fn an_empty_or_missing_proc_is_an_error() {
        let root = crate::text::scratch("ps-empty");
        let mut err = Vec::new();
        assert_eq!(run_in(&root, &args(&[]), &mut Vec::new(), &mut err), 1);
        assert!(String::from_utf8_lossy(&err).contains("empty"), "{err:?}");
        crate::text::remove_scratch(&root);
        assert_eq!(run_in(Path::new("/no/proc"), &args(&[]), &mut Vec::new(), &mut Vec::new()), 1);
    }
}
