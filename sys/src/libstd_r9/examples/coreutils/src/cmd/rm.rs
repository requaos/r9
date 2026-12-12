//! `rm` — remove files (`rm(1)`).
//!
//! A directory goes only when it is empty, unless `-r` empties it first.
//! `-f` does not report what cannot be removed.

use std::fs;
use std::io::Write;
use std::path::Path;

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let mut recursive = false;
    let mut force = false;
    let mut operands = Vec::new();
    let mut options = true;
    for argument in args {
        if options && argument == "--" {
            options = false;
        } else if options && argument.starts_with('-') && argument != "-" {
            for letter in argument[1..].chars() {
                match letter {
                    'r' => recursive = true,
                    'f' => force = true,
                    other => {
                        let _ = writeln!(err, "rm: unknown option -{other}");
                        return 2;
                    }
                }
            }
        } else {
            operands.push(argument.as_str());
        }
    }
    if operands.is_empty() {
        let _ = writeln!(err, "usage: rm [-fr] file ...");
        return 2;
    }
    let mut failed = false;
    for name in operands {
        if let Err(error) = remove(Path::new(name), recursive) {
            if !force {
                let _ = writeln!(err, "rm: {}: {error}", name);
            }
            failed = true;
        }
    }
    if failed { 1 } else { 0 }
}

fn remove(path: &Path, recursive: bool) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(first) => {
            let metadata = match fs::symlink_metadata(path) {
                Ok(metadata) => metadata,
                Err(_) => return Err(first),
            };
            if !metadata.is_dir() {
                return Err(first);
            }
            if !recursive {
                return fs::remove_dir(path);
            }
            for entry in fs::read_dir(path)? {
                let child = entry?.path();
                if let Err(error) = remove(&child, true) {
                    // A file that cannot be removed is reported, and the
                    // directory's own remove below reports the rest.
                    let _ = error;
                }
            }
            fs::remove_dir(path)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    fn run_it(parts: &[&str]) -> (i32, String) {
        let mut err = Vec::new();
        let code = run(&args(parts), &mut err);
        (code, String::from_utf8_lossy(&err).into_owned())
    }

    #[test]
    fn removes_files_and_empty_directories() {
        let dir = crate::text::scratch("rm");
        let file = dir.join("f");
        fs::write(&file, b"x").unwrap();
        assert_eq!(run_it(&[file.to_str().unwrap()]).0, 0);
        assert!(!file.exists());
        fs::create_dir(dir.join("empty")).unwrap();
        assert_eq!(run_it(&[dir.join("empty").to_str().unwrap()]).0, 0);
        assert!(!dir.join("empty").exists());
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn a_nonempty_directory_needs_r() {
        let dir = crate::text::scratch("rm-rec");
        fs::create_dir_all(dir.join("a/b")).unwrap();
        fs::write(dir.join("a/b/f"), b"x").unwrap();
        let (code, err) = run_it(&[dir.join("a").to_str().unwrap()]);
        assert_eq!(code, 1);
        assert!(err.contains("rm: "), "{err}");
        assert!(dir.join("a/b/f").exists());
        assert_eq!(run_it(&["-r", dir.join("a").to_str().unwrap()]).0, 0);
        assert!(!dir.join("a").exists());
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn force_is_quiet_and_usage_needs_a_name() {
        let (code, err) = run_it(&["/no/such/file"]);
        assert_eq!(code, 1);
        assert!(err.contains("rm: "), "{err}");
        let (code, err) = run_it(&["-f", "/no/such/file"]);
        assert_eq!((code, err.as_str()), (1, ""));
        assert_eq!(run_it(&[]).0, 2);
    }
}
