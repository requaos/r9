//! `fcp` — a fast copy, one or many files (`fcp(1)`), after Harvey's
//! `fcp.c`: the target is created with the source's permission bits (one
//! that is there keeps its own), and `-x` sends the source's mtime and
//! whole mode word by `fwstat` after the copy, warning if it is refused.
//! `-g` and `-u` are taken; std cannot send an owner or group.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use crate::text;

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let mut preserve = false;
    let mut names = Vec::new();
    for argument in args {
        if argument.starts_with('-') && argument != "-" {
            for letter in argument[1..].chars() {
                match letter {
                    'x' => preserve = true,
                    'g' | 'u' => {}
                    _ => {
                        let _ = writeln!(err, "usage: fcp [-gux] fromfile tofile");
                        let _ = writeln!(err, "       fcp [-x] fromfile ... todir");
                        return 2;
                    }
                }
            }
        } else {
            names.push(argument.clone());
        }
    }
    if names.len() < 2 {
        let _ = writeln!(err, "usage: fcp [-gux] fromfile tofile");
        let _ = writeln!(err, "       fcp [-x] fromfile ... todir");
        return 2;
    }
    let last = Path::new(names.last().expect("two names"));
    let to_directory = last.is_dir();
    if names.len() > 2 && !to_directory {
        let _ = writeln!(err, "fcp: {} not a directory", last.display());
        return 2;
    }
    let mut failed = false;
    for from in &names[..names.len() - 1] {
        let to = if to_directory { last.join(text::basename(from)) } else { last.to_path_buf() };
        if let Err(error) = one(from, &to, preserve, err) {
            let _ = writeln!(err, "fcp: {error}");
            failed = true;
        }
    }
    if failed { 1 } else { 0 }
}

fn one(from: &str, to: &Path, preserve: bool, err: &mut dyn Write) -> Result<(), String> {
    #[cfg(target_os = "r9")]
    use std::os::r9::fs::OpenOptionsExt;
    #[cfg(all(unix, not(target_os = "r9")))]
    use std::os::unix::fs::OpenOptionsExt;

    let metadata =
        std::fs::metadata(from).map_err(|error| format!("can't stat {from}: {error}"))?;
    if metadata.is_dir() {
        return Err(format!("{from} is a directory"));
    }
    if let (Ok(a), Ok(b)) = (std::fs::canonicalize(from), std::fs::canonicalize(to))
        && a == b
    {
        return Err(format!("{from} and {} are the same file", to.display()));
    }
    let mode = text::mode_word(&metadata);
    let mut reader = File::open(from).map_err(|error| format!("can't open {from}: {error}"))?;
    let mut writer = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode & 0o777)
        .open(to)
        .map_err(|error| format!("can't create {}: {error}", to.display()))?;
    io::copy(&mut reader, &mut writer).map_err(|error| format!("{}: {error}", to.display()))?;
    if preserve && let Err(error) = text::stamp(&writer, mode, metadata.modified().ok()) {
        let _ = writeln!(err, "fcp: warning: can't wstat {}: {error}", to.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(parts: &[&Path]) -> Vec<String> {
        parts.iter().map(|part| part.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn one_file_and_a_directory() {
        let dir = text::scratch("fcp");
        let one = dir.join("one");
        std::fs::write(&one, b"one").unwrap();
        let two = dir.join("two");
        assert_eq!(run(&strings(&[&one, &two]), &mut Vec::new()), 0);
        assert_eq!(std::fs::read(&two).unwrap(), b"one");
        let sub = dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let mut args = strings(&[&one, &sub]);
        args.insert(0, "-x".into());
        assert_eq!(run(&args, &mut Vec::new()), 0);
        assert_eq!(std::fs::read(sub.join("one")).unwrap(), b"one");
        assert_eq!(run(&[], &mut Vec::new()), 2);
        let mut err = Vec::new();
        assert_eq!(run(&strings(&[&sub, &two]), &mut err), 1);
        assert!(String::from_utf8_lossy(&err).contains("is a directory"));
        text::remove_scratch(&dir);
    }

    #[test]
    fn x_carries_the_mode_and_the_mtime() {
        let dir = text::scratch("fcp-x");
        let from = dir.join("from");
        std::fs::write(&from, b"data").unwrap();
        text::set_permission_mode(&from, 0o750).unwrap();
        let mtime = text::epoch_time(1_000_000);
        File::options().write(true).open(&from).unwrap().set_modified(mtime).unwrap();
        let to = dir.join("to");
        std::fs::write(&to, b"old").unwrap();
        text::set_permission_mode(&to, 0o600).unwrap();
        let mut args = strings(&[&from, &to]);
        args.insert(0, "-x".into());
        let mut err = Vec::new();
        assert_eq!(run(&args, &mut err), 0, "{}", String::from_utf8_lossy(&err));
        let meta = std::fs::metadata(&to).unwrap();
        assert_eq!(text::permission_mode(&meta), 0o750);
        assert_eq!(meta.modified().unwrap(), mtime);
        assert_eq!(std::fs::read(&to).unwrap(), b"data");
        text::remove_scratch(&dir);
    }
}
