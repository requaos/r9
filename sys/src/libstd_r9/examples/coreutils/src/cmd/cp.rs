//! `cp` — copy files (`cp(1)`).
//!
//! `cp [-guxrR] file1 file2` and `cp [-guxrR] file… directory`, after
//! Harvey's `cp.c`.  A new target is created with the source's permission
//! bits and an existing one keeps its own; `-x` then sends the source's mtime
//! and whole mode word (DMAPPEND, DMEXCL…) by `fwstat`, warning, not failing,
//! when that is refused.  `-r` and `-R` copy directory trees without
//! following symbolic links.  `-g` and `-u` ask for a group or owner change,
//! which std cannot send: it warns once and copies the bytes, as the donor
//! does when its `wstat` is refused.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::text;

#[derive(Default, Clone, Copy)]
struct Flags {
    x: bool,
    g: bool,
    u: bool,
    recursive: bool,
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
        if let Err(error) = copy_one(Path::new(from), &to, flags, err) {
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
                    'r' | 'R' => flags.recursive = true,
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
        let _ = writeln!(err, "usage: cp [-guxrR] file1 file2");
        let _ = writeln!(err, "       cp [-guxrR] file ... directory");
        return Err(2);
    }
    Ok((flags, operands))
}

fn copy_one(from: &Path, to: &Path, flags: Flags, err: &mut dyn Write) -> io::Result<()> {
    let metadata = if flags.recursive { fs::symlink_metadata(from)? } else { fs::metadata(from)? };
    if flags.recursive && metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is a symbolic link", from.display()),
        ));
    }
    if metadata.is_dir() {
        if !flags.recursive {
            return Err(io::Error::new(
                io::ErrorKind::IsADirectory,
                format!("{} is a directory", from.display()),
            ));
        }
        return copy_directory(from, to, &metadata, flags, err);
    }
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", from.display()),
        ));
    }
    copy_file(from, to, &metadata, flags, err)
}

fn copy_file(
    from: &Path,
    to: &Path,
    metadata: &fs::Metadata,
    flags: Flags,
    err: &mut dyn Write,
) -> io::Result<()> {
    #[cfg(target_os = "r9")]
    use std::os::r9::fs::OpenOptionsExt;
    #[cfg(all(unix, not(target_os = "r9")))]
    use std::os::unix::fs::OpenOptionsExt;

    if let (Ok(a), Ok(b)) = (fs::canonicalize(from), fs::canonicalize(to))
        && a == b
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} and {} are the same file", from.display(), to.display()),
        ));
    }
    let mode = text::mode_word(metadata);
    let mut reader = File::open(from)?;
    let mut writer =
        OpenOptions::new().write(true).create(true).truncate(true).mode(mode & 0o777).open(to)?;
    let mut buffer = vec![0u8; 16 * 1024];
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buffer[..n])?;
    }
    if flags.x
        && let Err(error) = text::stamp(&writer, mode, metadata.modified().ok())
    {
        let _ = writeln!(err, "cp: warning: can't wstat {}: {error}", to.display());
    }
    Ok(())
}

fn copy_directory(
    from: &Path,
    to: &Path,
    metadata: &fs::Metadata,
    flags: Flags,
    err: &mut dyn Write,
) -> io::Result<()> {
    let source = fs::canonicalize(from)?;
    let target = match fs::canonicalize(to) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let parent = to.parent().unwrap_or_else(|| Path::new("."));
            let name = to.file_name().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "destination has no file name")
            })?;
            fs::canonicalize(parent)?.join(name)
        }
        Err(error) => return Err(error),
    };
    if target == source || target.starts_with(&source) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} cannot be copied into itself", from.display()),
        ));
    }
    let mode = text::mode_word(metadata);
    match fs::metadata(to) {
        Ok(target_meta) if target_meta.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} is not a directory", to.display()),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(to)?;
            text::set_mode_word(to, mode)?;
        }
        Err(error) => return Err(error),
    }
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        copy_one(&entry.path(), &to.join(entry.file_name()), flags, err)?;
    }
    if flags.x {
        let stamped =
            File::open(to).and_then(|file| text::stamp(&file, mode, metadata.modified().ok()));
        if let Err(error) = stamped {
            let _ = writeln!(err, "cp: warning: can't wstat {}: {error}", to.display());
        }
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
    fn a_new_copy_takes_the_mode_and_x_takes_mode_and_mtime() {
        let dir = text::scratch("cp-mode");
        let from = dir.join("from");
        fs::write(&from, b"x").unwrap();
        text::set_permission_mode(&from, 0o640).unwrap();
        let mtime = text::epoch_time(1_000_000);
        File::options().write(true).open(&from).unwrap().set_modified(mtime).unwrap();
        let to = dir.join("to");
        let (code, _) = run_it(&dir, &[from.to_str().unwrap(), to.to_str().unwrap()]);
        assert_eq!(code, 0);
        let meta = fs::metadata(&to).unwrap();
        assert_eq!(text::permission_mode(&meta), 0o640);
        assert_ne!(meta.modified().unwrap(), mtime, "no -x: the copy's own mtime");

        text::set_permission_mode(&to, 0o600).unwrap();
        let (code, _) = run_it(&dir, &[from.to_str().unwrap(), to.to_str().unwrap()]);
        assert_eq!(code, 0);
        assert_eq!(text::permission_mode(&fs::metadata(&to).unwrap()), 0o600, "kept");

        let (code, err) = run_it(&dir, &["-x", from.to_str().unwrap(), to.to_str().unwrap()]);
        assert_eq!((code, err.as_str()), (0, ""));
        let meta = fs::metadata(&to).unwrap();
        assert_eq!(text::permission_mode(&meta), 0o640);
        assert_eq!(meta.modified().unwrap(), mtime);
        assert_eq!(fs::read(&to).unwrap(), b"x");
        text::remove_scratch(&dir);
    }

    #[test]
    fn recursively_copies_nested_directories_and_metadata() {
        let dir = text::scratch("cp-recursive");
        let from = dir.join("tree");
        let nested = from.join("sub/deep");
        fs::create_dir_all(&nested).unwrap();
        fs::write(from.join("root.txt"), b"root").unwrap();
        fs::write(nested.join("leaf.txt"), b"leaf").unwrap();
        text::set_permission_mode(&from, 0o750).unwrap();
        let mtime = text::epoch_time(1_000_100);
        File::open(&from).unwrap().set_modified(mtime).unwrap();
        let to = dir.join("copy");
        let (code, err) = run_it(&dir, &["-Rx", from.to_str().unwrap(), to.to_str().unwrap()]);
        assert_eq!((code, err.as_str()), (0, ""));
        assert_eq!(fs::read(to.join("root.txt")).unwrap(), b"root");
        assert_eq!(fs::read(to.join("sub/deep/leaf.txt")).unwrap(), b"leaf");
        let copied = fs::metadata(&to).unwrap();
        assert_eq!(text::permission_mode(&copied), 0o750);
        assert_eq!(copied.modified().unwrap(), mtime);
        text::remove_scratch(&dir);
    }

    #[test]
    fn recursive_multiple_sources_need_an_existing_target_directory() {
        let dir = text::scratch("cp-recursive-multiple");
        let a = dir.join("a");
        let b = dir.join("b");
        let out = dir.join("out");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        fs::create_dir(&out).unwrap();
        fs::write(a.join("one"), b"1").unwrap();
        fs::write(b.join("two"), b"2").unwrap();
        let (code, err) =
            run_it(&dir, &["-R", a.to_str().unwrap(), b.to_str().unwrap(), out.to_str().unwrap()]);
        assert_eq!((code, err.as_str()), (0, ""));
        assert_eq!(fs::read(out.join("a/one")).unwrap(), b"1");
        assert_eq!(fs::read(out.join("b/two")).unwrap(), b"2");
        let (code, _) = run_it(
            &dir,
            &[
                "-R",
                a.to_str().unwrap(),
                b.to_str().unwrap(),
                dir.join("missing").to_str().unwrap(),
            ],
        );
        assert_eq!(code, 2);
        text::remove_scratch(&dir);
    }

    #[test]
    fn recursive_copy_rejects_its_own_tree() {
        let dir = text::scratch("cp-recursive-self");
        let from = dir.join("tree");
        fs::create_dir(&from).unwrap();
        fs::write(from.join("file"), b"data").unwrap();
        let (code, err) =
            run_it(&dir, &["-R", from.to_str().unwrap(), from.join("sub").to_str().unwrap()]);
        assert_eq!(code, 1);
        assert!(err.contains("into itself"), "{err}");
        text::remove_scratch(&dir);
    }

    #[cfg(all(unix, not(target_os = "r9")))]
    #[test]
    fn recursive_copy_rejects_symbolic_links() {
        let dir = text::scratch("cp-recursive-symlink");
        let from = dir.join("tree");
        fs::create_dir(&from).unwrap();
        fs::write(dir.join("outside"), b"secret").unwrap();
        std::os::unix::fs::symlink(dir.join("outside"), from.join("link")).unwrap();
        let (code, err) =
            run_it(&dir, &["-R", from.to_str().unwrap(), dir.join("copy").to_str().unwrap()]);
        assert_eq!(code, 1);
        assert!(err.contains("symbolic link"), "{err}");
        text::remove_scratch(&dir);
    }
}
