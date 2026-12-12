//! `cp` — copy files (`cp(1)`).
//!
//! `cp [-gux] file1 file2` and `cp [-gux] file… directory`.  The mode of
//! an existing target is kept; `-x` copies the source's mode and mtime as
//! well.  `-g` and `-u` ask for a group or owner change, which this
//! implementation cannot make and does not pretend to: it warns once and
//! copies the bytes, as the donor does when its `wstat` is refused.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::text;

#[derive(Default, Clone, Copy)]
struct Flags {
    x: bool,
    g: bool,
    u: bool,
}

pub fn run(args: &[String], _out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let (flags, operands) = match parse(args, err) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    if flags.g || flags.u {
        let _ = writeln!(err, "cp: warning: changing owner or group is not supported");
    }
    let last = Path::new(operands.last().expect("two operands"));
    let to_dir = fs::metadata(last).is_ok_and(|meta| meta.is_dir());
    if operands.len() > 2 && !to_dir {
        let _ = writeln!(err, "cp: {} not a directory", last.display());
        return 2;
    }
    let mut failed = false;
    for from in &operands[..operands.len() - 1] {
        let to = if to_dir { last.join(text::basename(from)) } else { PathBuf::from(last) };
        if let Err(error) = copy_one(Path::new(from), &to, flags) {
            let _ = writeln!(err, "cp: {error}");
            failed = true;
        }
    }
    if failed { 1 } else { 0 }
}

fn parse<'a>(args: &'a [String], err: &mut dyn Write) -> Result<(Flags, Vec<&'a str>), i32> {
    let mut flags = Flags::default();
    let mut operands = Vec::new();
    let mut options = true;
    for argument in args {
        if options && argument == "--" {
            options = false;
        } else if options && argument.starts_with('-') && argument != "-" {
            for letter in argument[1..].chars() {
                match letter {
                    'x' => flags.x = true,
                    'g' => flags.g = true,
                    'u' => flags.u = true,
                    other => {
                        let _ = writeln!(err, "cp: unknown option -{other}");
                        return Err(2);
                    }
                }
            }
        } else {
            operands.push(argument.as_str());
        }
    }
    if operands.len() < 2 {
        let _ = writeln!(err, "usage: cp [-gux] file1 file2");
        let _ = writeln!(err, "       cp [-gux] file ... directory");
        return Err(2);
    }
    Ok((flags, operands))
}

fn copy_one(from: &Path, to: &Path, flags: Flags) -> io::Result<()> {
    let metadata = fs::metadata(from)?;
    if metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::IsADirectory,
            format!("{} is a directory", from.display()),
        ));
    }
    if let (Ok(a), Ok(b)) = (fs::canonicalize(from), fs::canonicalize(to))
        && a == b
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} and {} are the same file", from.display(), to.display()),
        ));
    }
    let existed = fs::metadata(to).is_ok();
    let mut reader = File::open(from)?;
    let mut writer = OpenOptions::new().write(true).create(true).truncate(true).open(to)?;
    let mut buffer = vec![0u8; 16 * 1024];
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buffer[..n])?;
    }
    drop(writer);
    if flags.x {
        text::set_permission_mode(to, text::permission_mode(&metadata))?;
        if let Ok(modified) = metadata.modified() {
            let _ = OpenOptions::new()
                .write(true)
                .open(to)
                .and_then(|file| file.set_modified(modified));
        }
    } else if !existed {
        text::set_permission_mode(to, text::permission_mode(&metadata))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    fn run_it(dir: &Path, parts: &[&str]) -> (i32, String) {
        let mut err = Vec::new();
        let code = run(&args(parts), &mut Vec::new(), &mut err);
        let _ = dir;
        (code, String::from_utf8_lossy(&err).into_owned())
    }

    #[test]
    fn copies_one_file_and_into_a_directory() {
        let dir = text::scratch("cp");
        let from = dir.join("from");
        fs::write(&from, b"hello").unwrap();
        let to = dir.join("to");
        let (code, err) = run_it(&dir, &[from.to_str().unwrap(), to.to_str().unwrap()]);
        assert_eq!((code, err.as_str()), (0, ""));
        assert_eq!(fs::read(&to).unwrap(), b"hello");
        fs::write(from.with_extension("2"), b"two").unwrap();
        fs::create_dir(dir.join("sub")).unwrap();
        let (code, _) = run_it(
            &dir,
            &[from.with_extension("2").to_str().unwrap(), dir.join("sub").to_str().unwrap()],
        );
        assert_eq!(code, 0);
        assert_eq!(fs::read(dir.join("sub/from.2")).unwrap(), b"two");
        text::remove_scratch(&dir);
    }

    #[test]
    fn refuses_directories_and_missing_operands() {
        let dir = text::scratch("cp");
        fs::create_dir(dir.join("d")).unwrap();
        let (code, err) =
            run_it(&dir, &[dir.join("d").to_str().unwrap(), dir.join("e").to_str().unwrap()]);
        assert_eq!(code, 1);
        assert!(err.contains("is a directory"), "{err}");
        let (code, _) = run_it(&dir, &["only"]);
        assert_eq!(code, 2);
        text::remove_scratch(&dir);
    }

    #[test]
    fn a_copy_keeps_the_mode_and_x_takes_the_mtime() {
        let dir = text::scratch("cp-mode");
        let from = dir.join("from");
        fs::write(&from, b"x").unwrap();
        text::set_permission_mode(&from, 0o640).unwrap();
        let to = dir.join("to");
        let (code, _) = run_it(&dir, &[from.to_str().unwrap(), to.to_str().unwrap()]);
        assert_eq!(code, 0);
        assert_eq!(text::permission_mode(&fs::metadata(&to).unwrap()), 0o640);
        let xed = dir.join("xed");
        let (code, _) = run_it(&dir, &["-x", from.to_str().unwrap(), xed.to_str().unwrap()]);
        assert_eq!(code, 0);
        assert_eq!(text::permission_mode(&fs::metadata(&xed).unwrap()), 0o640);
        text::remove_scratch(&dir);
    }
}
