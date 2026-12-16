//! `mv` — move files (`mv(1)`), after Harvey's `mv.c`.
//!
//! Within one directory a move is a `wstat` of the name, after removing
//! any target (a plain remove, so a non-empty directory stops `mv`).
//! Across directories a file is copied to a temporary name beside the
//! target, renamed over it, and only then is the source removed; a
//! directory is never copied.  `mv dir1 dir2` names `dir2` as the new
//! name.  A copy carries the source's mode word and mtime, each a nulldir
//! `wstat`, as `mv.c`'s `dirfwstat` does, errors ignored.

use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::time::SystemTime;

use crate::cmd::cleanname::clean;
use crate::text;

/// What `mv` needs of a file's stat record.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub is_dir: bool,
    pub mode: u32,
    pub mtime: Option<SystemTime>,
}

/// The namespace operations `mv.c` makes, with Plan 9's rules: `rename`
/// changes only the last element, in the file's own directory.
pub trait Namespace {
    fn stat(&self, path: &str) -> io::Result<Entry>;
    /// `samefile`: one name, or one dev/type/qid.
    fn same_file(&self, a: &str, b: &str) -> bool;
    /// A plain `remove(2)`: a file or an empty directory.
    fn remove(&mut self, path: &str) -> io::Result<()>;
    /// `dirwstat` of a nulldir carrying only `elem` as the name.
    fn rename(&mut self, path: &str, elem: &str) -> io::Result<()>;
    /// Create `to` (it must not exist) with `mode` and copy `from` into it.
    fn copy(&mut self, from: &str, to: &str, mode: u32) -> io::Result<()>;
    fn set_mode(&mut self, path: &str, mode: u32) -> io::Result<()>;
    fn set_mtime(&mut self, path: &str, mtime: SystemTime) -> io::Result<()>;
}

/// The process's own namespace, through std.
pub struct Std;

#[cfg(target_os = "r9")]
fn identity(meta: &fs::Metadata) -> Option<(u32, u16, u64, u32, u8)> {
    use std::os::r9::fs::MetadataExt;
    let qid = meta.qid();
    Some((meta.dev(), meta.type_(), qid.path, qid.vers, qid.typ))
}

#[cfg(all(unix, not(target_os = "r9")))]
fn identity(meta: &fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((meta.dev(), meta.ino()))
}

/// A stat of the empty directory part `split` leaves for `/x`.
fn stat_name(path: &str) -> &str {
    if path.is_empty() { "/" } else { path }
}

impl Namespace for Std {
    fn stat(&self, path: &str) -> io::Result<Entry> {
        let meta = fs::metadata(stat_name(path))?;
        Ok(Entry {
            is_dir: meta.is_dir(),
            mode: text::mode_word(&meta),
            mtime: meta.modified().ok(),
        })
    }

    fn same_file(&self, a: &str, b: &str) -> bool {
        if a == b {
            return true;
        }
        match (fs::metadata(stat_name(a)), fs::metadata(stat_name(b))) {
            (Ok(a), Ok(b)) => identity(&a).is_some_and(|id| Some(id) == identity(&b)),
            _ => false,
        }
    }

    fn remove(&mut self, path: &str) -> io::Result<()> {
        if fs::symlink_metadata(path)?.is_dir() {
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        }
    }

    fn rename(&mut self, path: &str, elem: &str) -> io::Result<()> {
        let parent = Path::new(path).parent().unwrap_or(Path::new("."));
        fs::rename(path, parent.join(elem))
    }

    fn copy(&mut self, from: &str, to: &str, mode: u32) -> io::Result<()> {
        #[cfg(target_os = "r9")]
        use std::os::r9::fs::OpenOptionsExt;
        #[cfg(all(unix, not(target_os = "r9")))]
        use std::os::unix::fs::OpenOptionsExt;
        let mut reader = File::open(from)?;
        let mut writer =
            OpenOptions::new().write(true).create_new(true).mode(mode & 0o777).open(to)?;
        io::copy(&mut reader, &mut writer)?;
        Ok(())
    }

    fn set_mode(&mut self, path: &str, mode: u32) -> io::Result<()> {
        if cfg!(target_os = "r9") {
            text::set_mode_word(Path::new(path), mode)
        } else {
            text::set_permission_mode(Path::new(path), mode & 0o7777)
        }
    }

    fn set_mtime(&mut self, path: &str, mtime: SystemTime) -> io::Result<()> {
        fs::set_times(path, FileTimes::new().set_modified(mtime))
    }
}

pub fn run(args: &[String], _out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    run_in(&mut Std, args, err)
}

pub fn run_in(ns: &mut dyn Namespace, args: &[String], err: &mut dyn Write) -> i32 {
    if args.len() < 2 {
        let _ = writeln!(err, "usage: mv fromfile tofile");
        let _ = writeln!(err, "       mv fromfile ... todir");
        return 2;
    }
    let names: Vec<String> = args.iter().map(|name| clean(name)).collect();
    let last = &names[names.len() - 1];
    let (todir, toelem) = if ns.stat(last).is_ok_and(|entry| entry.is_dir) {
        if names.len() == 2 && ns.stat(&names[0]).is_ok_and(|entry| entry.is_dir) {
            let (dir, elem) = split(last);
            (dir, Some(elem))
        } else {
            (last.clone(), None)
        }
    } else {
        let (dir, elem) = split(last);
        (dir, Some(elem))
    };
    if names.len() > 2 && toelem.is_some() {
        let _ = writeln!(err, "mv: {last} not a directory");
        return 2;
    }
    let mut failed = false;
    for from in &names[..names.len() - 1] {
        let Ok(entry) = ns.stat(from).inspect_err(|error| {
            let _ = writeln!(err, "mv: can't stat {from}: {error}");
        }) else {
            failed = true;
            continue;
        };
        match mv1(ns, from, entry, &todir, toelem.as_deref(), err) {
            Ok(()) => {}
            Err(Failure::One) => failed = true,
            Err(Failure::Fatal) => return 1,
        }
    }
    i32::from(failed)
}

enum Failure {
    One,
    /// `hardremove` failed: Harvey's `mv` exits there.
    Fatal,
}

fn mv1(
    ns: &mut dyn Namespace,
    from: &str,
    entry: Entry,
    todir: &str,
    toelem: Option<&str>,
    err: &mut dyn Write,
) -> Result<(), Failure> {
    let (fromdir, fromelem) = split(from);
    let toelem = toelem.unwrap_or(&fromelem);
    if toelem.is_empty() {
        let _ = writeln!(err, "mv: null last name element moving {from}");
        return Err(Failure::One);
    }
    let toname = format!("{todir}/{toelem}");

    if ns.same_file(&fromdir, todir) {
        if ns.same_file(from, &toname) {
            let _ = writeln!(err, "mv: {from} and {toname} are the same");
            return Err(Failure::One);
        }
        if ns.stat(&toname).is_ok() {
            hardremove(ns, &toname, err)?;
        }
        match ns.rename(from, toelem) {
            Ok(()) => return Ok(()),
            Err(error) if entry.is_dir => {
                let _ = writeln!(err, "mv: can't rename directory {from}: {error}");
                return Err(Failure::One);
            }
            Err(_) => {}
        }
    }

    if entry.is_dir {
        let _ = writeln!(err, "mv: {from} is a directory, not copied to {toname}");
        return Err(Failure::One);
    }
    let target = ns.stat(&toname).ok();
    if target.is_some_and(|target| target.is_dir) {
        let _ = writeln!(err, "mv: can't create {toname}: is a directory");
        return Err(Failure::One);
    }
    let temp = format!("{todir}/{toelem}.mv{}", std::process::id());
    if let Err(error) = ns.copy(from, &temp, entry.mode) {
        let _ = ns.remove(&temp);
        let _ = writeln!(err, "mv: can't copy {from} to {toname}: {error}");
        return Err(Failure::One);
    }
    // Errors ignored as mv.c's dirfwstat ignores them.
    let _ = ns.set_mode(&temp, entry.mode);
    if let Some(mtime) = entry.mtime {
        let _ = ns.set_mtime(&temp, mtime);
    }
    if target.is_some()
        && let Err(error) = ns.remove(&toname)
    {
        let _ = ns.remove(&temp);
        let _ = writeln!(err, "mv: can't remove {toname}: {error}");
        return Err(Failure::One);
    }
    if let Err(error) = ns.rename(&temp, toelem) {
        let _ = writeln!(err, "mv: can't rename {temp} to {toelem}: {error}; {from} kept");
        return Err(Failure::One);
    }
    if let Err(error) = ns.remove(from) {
        let _ = writeln!(err, "mv: can't remove {from}: {error}");
        return Err(Failure::One);
    }
    Ok(())
}

/// Remove until the name is gone, as union directories may need; a first
/// failure is fatal.
fn hardremove(ns: &mut dyn Namespace, path: &str, err: &mut dyn Write) -> Result<(), Failure> {
    if let Err(error) = ns.remove(path) {
        let _ = writeln!(err, "mv: can't remove {path}: {error}");
        return Err(Failure::Fatal);
    }
    while ns.remove(path).is_ok() {}
    Ok(())
}

/// `mv.c`'s `split`: the directory and the last element.
fn split(name: &str) -> (String, String) {
    match name.rfind('/') {
        Some(index) => (name[..index].to_string(), name[index + 1..].to_string()),
        None if name == ".." => ("..".to_string(), ".".to_string()),
        None => (".".to_string(), name.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The host filesystem under Plan 9's wstat rules: a rename names no
    /// other directory and takes no name already there.
    #[derive(Default)]
    struct Plan9 {
        renames: Vec<(String, String)>,
        fail_copy: bool,
    }

    impl Namespace for Plan9 {
        fn stat(&self, path: &str) -> io::Result<Entry> {
            Std.stat(path)
        }
        fn same_file(&self, a: &str, b: &str) -> bool {
            Std.same_file(a, b)
        }
        fn remove(&mut self, path: &str) -> io::Result<()> {
            Std.remove(path)
        }
        fn rename(&mut self, path: &str, elem: &str) -> io::Result<()> {
            if elem.contains('/') {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "bad character in file name",
                ));
            }
            let parent = Path::new(path).parent().unwrap_or(Path::new("."));
            if fs::symlink_metadata(parent.join(elem)).is_ok() {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, "file already exists"));
            }
            self.renames.push((path.to_string(), elem.to_string()));
            Std.rename(path, elem)
        }
        fn copy(&mut self, from: &str, to: &str, mode: u32) -> io::Result<()> {
            if self.fail_copy {
                fs::write(to, b"partial")?;
                return Err(io::Error::other("write error"));
            }
            Std.copy(from, to, mode)
        }
        fn set_mode(&mut self, path: &str, mode: u32) -> io::Result<()> {
            Std.set_mode(path, mode)
        }
        fn set_mtime(&mut self, path: &str, mtime: SystemTime) -> io::Result<()> {
            Std.set_mtime(path, mtime)
        }
    }

    fn run_ns(ns: &mut Plan9, parts: &[&Path]) -> (i32, String) {
        let args: Vec<String> =
            parts.iter().map(|part| part.to_str().unwrap().to_string()).collect();
        let mut err = Vec::new();
        let code = run_in(ns, &args, &mut err);
        (code, String::from_utf8_lossy(&err).into_owned())
    }

    fn run_it(parts: &[&Path]) -> (i32, String) {
        run_ns(&mut Plan9::default(), parts)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_model_refuses_renames_onto_a_name_and_into_another_directory() {
        let dir = text::scratch("mv-model");
        fs::write(dir.join("a"), b"1").unwrap();
        fs::write(dir.join("b"), b"2").unwrap();
        let mut ns = Plan9::default();
        let a = dir.join("a");
        let error = ns.rename(a.to_str().unwrap(), "b").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(ns.rename(a.to_str().unwrap(), "sub/b").is_err());
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"2");
        text::remove_scratch(&dir);
    }

    #[test]
    fn a_rename_onto_an_existing_name_replaces_it_and_leaves_one_file() {
        let dir = text::scratch("mv-iter5");
        fs::write(dir.join("a"), b"one").unwrap();
        fs::write(dir.join("c"), b"old").unwrap();
        let mut ns = Plan9::default();
        assert_eq!(run_ns(&mut ns, &[&dir.join("a"), &dir.join("b")]).0, 0);
        assert_eq!(run_ns(&mut ns, &[&dir.join("b"), &dir.join("c")]).0, 0);
        assert_eq!(names(&dir), ["c"]);
        assert_eq!(fs::read(dir.join("c")).unwrap(), b"one");
        assert_eq!(ns.renames.len(), 2, "same-directory moves are wstat renames");
        text::remove_scratch(&dir);
    }

    #[test]
    fn a_move_to_another_directory_copies_then_removes_the_source() {
        let dir = text::scratch("mv-cross");
        fs::create_dir(dir.join("a")).unwrap();
        fs::create_dir(dir.join("b")).unwrap();
        fs::write(dir.join("a/f"), b"x").unwrap();
        text::set_permission_mode(&dir.join("a/f"), 0o640).unwrap();
        let mtime = text::epoch_time(1_000_000);
        text::set_mtime(&dir.join("a/f"), 1_000_000).unwrap();
        fs::write(dir.join("b/g"), b"old").unwrap();
        let mut ns = Plan9::default();
        assert_eq!(run_ns(&mut ns, &[&dir.join("a/f"), &dir.join("b/g")]).0, 0);
        assert!(names(&dir.join("a")).is_empty(), "no a/g, no a/f");
        assert_eq!(names(&dir.join("b")), ["g"], "no temporary left");
        assert_eq!(fs::read(dir.join("b/g")).unwrap(), b"x");
        let moved = fs::metadata(dir.join("b/g")).unwrap();
        assert_eq!(text::permission_mode(&moved), 0o640);
        assert_eq!(moved.modified().unwrap(), mtime, "the copy keeps the mtime");
        assert!(ns.renames.iter().all(|(from, _)| !from.ends_with("a/f")));
        text::remove_scratch(&dir);
    }

    #[test]
    fn a_failed_copy_keeps_the_source_and_the_target() {
        let dir = text::scratch("mv-fail");
        fs::create_dir(dir.join("a")).unwrap();
        fs::create_dir(dir.join("b")).unwrap();
        fs::write(dir.join("a/f"), b"new").unwrap();
        fs::write(dir.join("b/f"), b"old").unwrap();
        let mut ns = Plan9 { fail_copy: true, ..Plan9::default() };
        let (code, err) = run_ns(&mut ns, &[&dir.join("a/f"), &dir.join("b")]);
        assert_eq!(code, 1);
        assert!(err.contains("can't copy"), "{err}");
        assert_eq!(fs::read(dir.join("a/f")).unwrap(), b"new");
        assert_eq!(names(&dir.join("b")), ["f"]);
        assert_eq!(fs::read(dir.join("b/f")).unwrap(), b"old");
        text::remove_scratch(&dir);
    }

    #[test]
    fn files_move_into_a_directory_and_many_need_one() {
        let dir = text::scratch("mv-many");
        fs::create_dir(dir.join("box")).unwrap();
        fs::write(dir.join("one"), b"1").unwrap();
        fs::write(dir.join("two"), b"2").unwrap();
        assert_eq!(run_it(&[&dir.join("one"), &dir.join("two"), &dir.join("box")]).0, 0);
        assert_eq!(names(&dir.join("box")), ["one", "two"]);
        assert_eq!(names(&dir), ["box"]);
        fs::write(dir.join("f"), b"x").unwrap();
        let (code, err) = run_it(&[&dir.join("f"), &dir.join("box/one"), &dir.join("g")]);
        assert_eq!(code, 2);
        assert!(err.contains("not a directory"), "{err}");
        text::remove_scratch(&dir);
    }

    #[test]
    fn a_directory_renames_in_its_parent_only() {
        let dir = text::scratch("mv-dir");
        fs::create_dir(dir.join("old")).unwrap();
        fs::write(dir.join("old/f"), b"x").unwrap();
        fs::create_dir(dir.join("empty")).unwrap();
        assert_eq!(run_it(&[&dir.join("old"), &dir.join("new")]).0, 0);
        assert_eq!(run_it(&[&dir.join("new"), &dir.join("empty")]).0, 0);
        assert_eq!(names(&dir), ["empty"]);
        assert_eq!(fs::read(dir.join("empty/f")).unwrap(), b"x");
        fs::create_dir(dir.join("other")).unwrap();
        let (code, err) = run_it(&[&dir.join("empty"), &dir.join("other/d")]);
        assert_eq!(code, 1);
        assert!(err.contains("is a directory, not copied"), "{err}");
        assert_eq!(fs::read(dir.join("empty/f")).unwrap(), b"x");
        text::remove_scratch(&dir);
    }

    #[test]
    fn a_non_empty_directory_target_stops_mv_and_survives() {
        let dir = text::scratch("mv-full");
        fs::create_dir(dir.join("d1")).unwrap();
        fs::create_dir(dir.join("d2")).unwrap();
        fs::write(dir.join("d2/keep"), b"k").unwrap();
        let (code, err) = run_it(&[&dir.join("d1"), &dir.join("d2")]);
        assert_eq!(code, 1);
        assert!(err.contains("can't remove"), "{err}");
        assert_eq!(fs::read(dir.join("d2/keep")).unwrap(), b"k");
        assert!(dir.join("d1").is_dir());
        text::remove_scratch(&dir);
    }

    #[test]
    fn refuses_the_same_file_and_a_file_over_a_directory() {
        let dir = text::scratch("mv-bad");
        let file = dir.join("f");
        fs::write(&file, b"x").unwrap();
        let (code, err) = run_it(&[&file, &file]);
        assert_eq!(code, 1);
        assert!(err.contains("same"), "{err}");
        fs::create_dir_all(dir.join("box/f")).unwrap();
        let (code, err) = run_it(&[&file, &dir.join("box")]);
        assert_eq!(code, 1);
        assert!(err.contains("is a directory"), "{err}");
        assert_eq!(fs::read(&file).unwrap(), b"x");
        text::remove_scratch(&dir);
    }
}
