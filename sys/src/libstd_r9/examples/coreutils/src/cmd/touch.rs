//! `touch` — set a file's mtime, creating it if needed (`touch(1)`), after
//! Harvey's `touch.c`: a `dirwstat` of a nulldir carrying only the mtime,
//! and only when that fails (and `-c` is not given) a `create` with OEXCL,
//! mode 0666, and a `dirfwstat` of the new file whose failure is ignored.

use std::fs::{File, FileTimes, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use crate::text;

/// The two calls `touch.c` makes, so a test can stand in Plan 9's rules.
pub trait Touch {
    /// `dirwstat(name)` of the mtime.
    fn wstat_mtime(&mut self, name: &str, seconds: u64) -> io::Result<()>;
    /// `create(name, OREAD|OEXCL, 0666)` and `dirfwstat` of the mtime,
    /// errors of the latter ignored.
    fn create(&mut self, name: &str, seconds: u64) -> io::Result<()>;
}

/// The process's own namespace, through std.
pub struct Std;

impl Touch for Std {
    fn wstat_mtime(&mut self, name: &str, seconds: u64) -> io::Result<()> {
        text::set_mtime(Path::new(name), seconds)
    }

    fn create(&mut self, name: &str, seconds: u64) -> io::Result<()> {
        #[cfg(target_os = "r9")]
        use std::os::r9::fs::OpenOptionsExt;
        #[cfg(all(unix, not(target_os = "r9")))]
        use std::os::unix::fs::OpenOptionsExt;
        let file: File = OpenOptions::new().write(true).create_new(true).mode(0o666).open(name)?;
        let _ = file.set_times(FileTimes::new().set_modified(text::epoch_time(seconds)));
        Ok(())
    }
}

fn usage(err: &mut dyn Write) -> i32 {
    let _ = writeln!(err, "usage: touch [-c] [-t time] files");
    2
}

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    run_in(&mut Std, text::now().max(0) as u64, args, err)
}

pub fn run_in(fs: &mut dyn Touch, now: u64, args: &[String], err: &mut dyn Write) -> i32 {
    let mut nocreate = false;
    let mut seconds = now;
    let mut index = 0;
    while index < args.len() {
        let argument = args[index].as_str();
        if argument == "--" {
            index += 1;
            break;
        }
        let Some(letters) = argument.strip_prefix('-').filter(|letters| !letters.is_empty()) else {
            break;
        };
        let mut at = 0;
        while at < letters.len() {
            match letters.as_bytes()[at] {
                b'c' => nocreate = true,
                b't' => {
                    // EARGF: the rest of this word, or the next one.
                    let value = if at + 1 < letters.len() {
                        letters[at + 1..].to_string()
                    } else {
                        index += 1;
                        match args.get(index) {
                            Some(value) => value.clone(),
                            None => return usage(err),
                        }
                    };
                    // strtoul(t, &s, 0): decimal, 0x hex or 0 octal, all of it.
                    match text::parse_number(&value, 10, true).filter(|_| value.trim() == value) {
                        Some(value) => seconds = value,
                        None => return usage(err),
                    }
                    break;
                }
                _ => return usage(err),
            }
            at += 1;
        }
        index += 1;
    }
    let names = &args[index..];
    if names.is_empty() {
        return usage(err);
    }
    let mut status = 0;
    for name in names {
        status += touch(fs, nocreate, seconds, name, err);
    }
    i32::from(status != 0)
}

fn touch(fs: &mut dyn Touch, nocreate: bool, seconds: u64, name: &str, err: &mut dyn Write) -> u32 {
    let Err(error) = fs.wstat_mtime(name, seconds) else {
        return 0;
    };
    if nocreate {
        let _ = writeln!(err, "touch: {name}: cannot wstat: {error}");
        return 1;
    }
    if let Err(error) = fs.create(name, seconds) {
        let _ = writeln!(err, "touch: {name}: cannot create: {error}");
        return 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    fn mtime(path: &Path) -> i64 {
        text::mtime_seconds(&std::fs::metadata(path).unwrap())
    }

    /// Plan 9's rules for the two calls: a wstat on any file that is
    /// there (a directory, a file not open for writing), a create that
    /// refuses a name already taken, and the calls kept in order.
    #[derive(Default)]
    struct Plan9 {
        files: BTreeMap<String, u64>,
        calls: Vec<String>,
    }

    impl Touch for Plan9 {
        fn wstat_mtime(&mut self, name: &str, seconds: u64) -> io::Result<()> {
            self.calls.push(format!("wstat {name} {seconds}"));
            match self.files.get_mut(name) {
                Some(mtime) => {
                    *mtime = seconds;
                    Ok(())
                }
                None => Err(io::Error::new(io::ErrorKind::NotFound, "file does not exist")),
            }
        }

        fn create(&mut self, name: &str, seconds: u64) -> io::Result<()> {
            self.calls.push(format!("create {name}"));
            if self.files.contains_key(name) {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, "file already exists"));
            }
            self.files.insert(name.to_string(), seconds);
            Ok(())
        }
    }

    #[test]
    fn a_file_that_is_there_is_only_wstat() {
        let mut fs = Plan9::default();
        fs.files.insert("f".into(), 5);
        fs.files.insert("dir".into(), 5);
        assert_eq!(run_in(&mut fs, 77, &args(&["-t", "1000000", "f", "dir"]), &mut Vec::new()), 0);
        assert_eq!(fs.files["f"], 1_000_000);
        assert_eq!(fs.files["dir"], 1_000_000);
        assert_eq!(fs.calls, ["wstat f 1000000", "wstat dir 1000000"]);
    }

    #[test]
    fn a_missing_file_is_created_with_the_time_unless_c() {
        let mut fs = Plan9::default();
        assert_eq!(run_in(&mut fs, 77, &args(&["new"]), &mut Vec::new()), 0);
        assert_eq!(fs.files["new"], 77);
        assert_eq!(fs.calls, ["wstat new 77", "create new"]);
        let mut err = Vec::new();
        assert_eq!(run_in(&mut fs, 77, &args(&["-c", "no"]), &mut err), 1);
        assert!(!fs.files.contains_key("no"));
        assert!(String::from_utf8_lossy(&err).contains("touch: no: cannot wstat:"));
    }

    #[test]
    fn t_takes_strtoul_base_zero_and_usage_is_the_donors() {
        let mut fs = Plan9::default();
        fs.files.insert("f".into(), 0);
        assert_eq!(run_in(&mut fs, 0, &args(&["-t0x10", "f"]), &mut Vec::new()), 0);
        assert_eq!(fs.files["f"], 16);
        assert_eq!(run_in(&mut fs, 0, &args(&["-ct", "010", "f"]), &mut Vec::new()), 0);
        assert_eq!(fs.files["f"], 8);
        for bad in [&["-t", "12x", "f"][..], &["-t"], &["-q", "f"], &[]] {
            let mut err = Vec::new();
            assert_eq!(run_in(&mut fs, 0, &args(bad), &mut err), 2, "{bad:?}");
            assert_eq!(err, b"usage: touch [-c] [-t time] files\n");
        }
    }

    #[test]
    fn std_touches_files_directories_and_read_only_files() {
        let dir = text::scratch("touch");
        let file = dir.join("new");
        let name = file.to_str().unwrap();
        assert_eq!(run(&args(&["-t", "1000000000", name]), &mut Vec::new()), 0);
        assert_eq!(mtime(&file), 1_000_000_000);
        assert_eq!(run(&args(&["-t", "1000000", name]), &mut Vec::new()), 0);
        assert_eq!(mtime(&file), 1_000_000);
        text::set_permission_mode(&file, 0o444).unwrap();
        assert_eq!(run(&args(&["-t", "2000000", name]), &mut Vec::new()), 0);
        assert_eq!(mtime(&file), 2_000_000);
        assert_eq!(run(&args(&["-t", "3000000", dir.to_str().unwrap()]), &mut Vec::new()), 0);
        assert_eq!(mtime(&dir), 3_000_000);
        let missing = dir.join("no");
        assert_eq!(run(&args(&["-c", "-t", "1", missing.to_str().unwrap()]), &mut Vec::new()), 1);
        assert!(!missing.exists());
        text::remove_scratch(&dir);
    }
}
