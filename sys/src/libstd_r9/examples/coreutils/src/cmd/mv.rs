//! `mv` — move files (`mv(1)`).
//!
//! A rename when the two names are on one server, as `wstat` is; a copy
//! and a remove across servers, as the donor's fallback.  A directory is
//! renamed or refused, never copied.  `mv dir1 dir2` names `dir2` as the
//! new name, as `mv(1)` does.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::text;

pub fn run(args: &[String], _out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let operands: Vec<&str> = args.iter().map(String::as_str).collect();
    if operands.len() < 2 {
        let _ = writeln!(err, "usage: mv fromfile tofile");
        let _ = writeln!(err, "       mv fromfile ... todir");
        return 2;
    }
    let last = Path::new(operands[operands.len() - 1]);
    let to_dir = fs::metadata(last).is_ok_and(|meta| meta.is_dir());
    if operands.len() > 2 && !to_dir {
        let _ = writeln!(err, "mv: {} not a directory", last.display());
        return 2;
    }
    let mut failed = false;
    for from in &operands[..operands.len() - 1] {
        let source = Path::new(from);
        let is_dir = fs::metadata(source).is_ok_and(|meta| meta.is_dir());
        let to = if to_dir && !(operands.len() == 2 && is_dir) {
            last.join(text::basename(from))
        } else {
            PathBuf::from(last)
        };
        if let Err(error) = move_one(source, &to) {
            let _ = writeln!(err, "mv: {error}");
            failed = true;
        }
    }
    if failed { 1 } else { 0 }
}

fn move_one(from: &Path, to: &Path) -> io::Result<()> {
    let metadata = fs::metadata(from)?;
    if let (Ok(a), Ok(b)) = (fs::canonicalize(from), fs::canonicalize(to))
        && a == b
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} and {} are the same", from.display(), to.display()),
        ));
    }
    if fs::symlink_metadata(to).is_ok() {
        remove_any(to)?;
    }
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(rename_error) => {
            if metadata.is_dir() {
                return Err(rename_error);
            }
            copy_file(from, to, &metadata)?;
            fs::remove_file(from)
        }
    }
}

fn copy_file(from: &Path, to: &Path, metadata: &fs::Metadata) -> io::Result<()> {
    let mut reader = File::open(from)?;
    let mut writer = OpenOptions::new().write(true).create(true).truncate(true).open(to)?;
    io::copy(&mut reader, &mut writer)?;
    drop(writer);
    text::set_permission_mode(to, text::permission_mode(metadata))?;
    if let Ok(modified) = metadata.modified() {
        let _ =
            OpenOptions::new().write(true).open(to).and_then(|file| file.set_modified(modified));
    }
    Ok(())
}

/// Remove a file, or a directory and everything under it.
pub fn remove_any(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            remove_any(&entry?.path())?;
        }
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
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
        let code = run(&args(parts), &mut Vec::new(), &mut err);
        (code, String::from_utf8_lossy(&err).into_owned())
    }

    #[test]
    fn renames_a_file_and_moves_one_into_a_directory() {
        let dir = text::scratch("mv");
        let one = dir.join("one");
        fs::write(&one, b"1").unwrap();
        let moved = dir.join("moved");
        assert_eq!(run_it(&[one.to_str().unwrap(), moved.to_str().unwrap()]).0, 0);
        assert!(!one.exists());
        assert_eq!(fs::read(&moved).unwrap(), b"1");
        let boxed = dir.join("box");
        fs::create_dir(&boxed).unwrap();
        assert_eq!(run_it(&[moved.to_str().unwrap(), boxed.to_str().unwrap()]).0, 0);
        assert_eq!(fs::read(boxed.join("moved")).unwrap(), b"1");
        text::remove_scratch(&dir);
    }

    #[test]
    fn renames_a_directory_to_a_new_name() {
        let dir = text::scratch("mv-dir");
        fs::create_dir(dir.join("old")).unwrap();
        fs::write(dir.join("old/f"), b"x").unwrap();
        assert_eq!(
            run_it(&[dir.join("old").to_str().unwrap(), dir.join("new").to_str().unwrap()]).0,
            0
        );
        assert_eq!(fs::read(dir.join("new/f")).unwrap(), b"x");
        text::remove_scratch(&dir);
    }

    #[test]
    fn refuses_the_same_file_and_a_missing_destination_directory() {
        let dir = text::scratch("mv-bad");
        let file = dir.join("f");
        fs::write(&file, b"x").unwrap();
        let (code, err) = run_it(&[file.to_str().unwrap(), file.to_str().unwrap()]);
        assert_eq!(code, 1);
        assert!(err.contains("same"), "{err}");
        let (code, _) = run_it(&["a", "b", "c"]);
        assert_eq!(code, 2);
        text::remove_scratch(&dir);
    }
}
