//! `mkdir` — make directories (`mkdir(1)`), after Harvey's `mkdir.c`.
//!
//! `mkdir [-p] [-m mode] dir ...`: each directory is one `create` with
//! `DMDIR | mode` (default 0777, masked by the parent's as Plan 9's create
//! does), and no `wstat` after it.  An existing name is an error unless
//! `-p`, which makes every missing prefix first.

use std::fs::DirBuilder;
use std::io::{self, Write};
use std::path::Path;

/// The two calls `mkdir.c` makes, so a test can hold Plan 9's rules.
pub trait Dirs {
    /// `access(name, AEXIST)`.
    fn exists(&self, name: &str) -> bool;
    /// `create(name, OREAD, DMDIR | mode)`, closed at once.
    fn create(&mut self, name: &str, mode: u32) -> io::Result<()>;
}

/// The process's own namespace, through std.
pub struct Std;

impl Dirs for Std {
    fn exists(&self, name: &str) -> bool {
        std::fs::symlink_metadata(name).is_ok()
    }

    fn create(&mut self, name: &str, mode: u32) -> io::Result<()> {
        #[cfg(target_os = "r9")]
        use std::os::r9::fs::DirBuilderExt;
        #[cfg(all(unix, not(target_os = "r9")))]
        use std::os::unix::fs::DirBuilderExt;
        DirBuilder::new().mode(mode).create(Path::new(name))
    }
}

fn usage(err: &mut dyn Write) -> i32 {
    let _ = writeln!(err, "usage: mkdir [-p] [-m mode] dir...");
    2
}

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    run_in(&mut Std, args, err)
}

pub fn run_in(dirs: &mut dyn Dirs, args: &[String], err: &mut dyn Write) -> i32 {
    let mut pflag = false;
    let mut mode = 0o777;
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
                b'p' => pflag = true,
                b'm' => {
                    let value = if at + 1 < letters.len() {
                        &letters[at + 1..]
                    } else {
                        index += 1;
                        match args.get(index) {
                            Some(value) => value.as_str(),
                            None => return usage(err),
                        }
                    };
                    match octal(value) {
                        Some(value) if value <= 0o777 => mode = value,
                        _ => return usage(err),
                    }
                    break;
                }
                _ => return usage(err),
            }
            at += 1;
        }
        index += 1;
    }
    let mut failed = false;
    for name in &args[index..] {
        let made =
            if pflag { mkdirp(dirs, name, mode, err) } else { makedir(dirs, name, mode, err) };
        failed |= made.is_err();
    }
    i32::from(failed)
}

/// `strtoul(m, &m, 8)`: the leading octal digits, none being zero.
fn octal(text: &str) -> Option<u32> {
    let digits: &str = &text[..text.bytes().take_while(|b| (b'0'..=b'7').contains(b)).count()];
    if digits.is_empty() { Some(0) } else { u32::from_str_radix(digits, 8).ok() }
}

fn makedir(dirs: &mut dyn Dirs, name: &str, mode: u32, err: &mut dyn Write) -> Result<(), ()> {
    if dirs.exists(name) {
        let _ = writeln!(err, "mkdir: {name} already exists");
        return Err(());
    }
    dirs.create(name, mode).map_err(|error| {
        let _ = writeln!(err, "mkdir: can't create {name}: {error}");
    })
}

fn mkdirp(dirs: &mut dyn Dirs, name: &str, mode: u32, err: &mut dyn Write) -> Result<(), ()> {
    for (at, _) in name.match_indices('/').filter(|&(at, _)| at > 0) {
        let prefix = &name[..at];
        if !dirs.exists(prefix) {
            makedir(dirs, prefix, mode, err)?;
        }
    }
    if dirs.exists(name) { Ok(()) } else { makedir(dirs, name, mode, err) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::fs;

    use crate::text;

    const DMDIR: u32 = 0x8000_0000;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    /// Plan 9's create: DMDIR with the asked bits masked by the parent's
    /// (`perm & (~0777 | (dirperm & 0777))`), refused without a parent.
    struct Plan9(BTreeMap<String, u32>);

    impl Plan9 {
        fn new() -> Plan9 {
            Plan9(BTreeMap::from([(".".to_string(), DMDIR | 0o775)]))
        }
    }

    impl Dirs for Plan9 {
        fn exists(&self, name: &str) -> bool {
            self.0.contains_key(name)
        }

        fn create(&mut self, name: &str, mode: u32) -> io::Result<()> {
            let parent = name.rsplit_once('/').map_or(".", |(parent, _)| parent);
            let Some(&dirperm) = self.0.get(parent) else {
                return Err(io::Error::new(io::ErrorKind::NotFound, "file does not exist"));
            };
            self.0.insert(name.to_string(), DMDIR | (mode & dirperm & 0o777));
            Ok(())
        }
    }

    fn run_it(dirs: &mut Plan9, parts: &[&str]) -> (i32, String) {
        let mut err = Vec::new();
        let code = run_in(dirs, &args(parts), &mut err);
        (code, String::from_utf8_lossy(&err).into_owned())
    }

    #[test]
    fn m_creates_with_dmdir_and_the_mode_and_no_wstat() {
        let mut dirs = Plan9::new();
        assert_eq!(run_it(&mut dirs, &["-m", "700", "m"]).0, 0);
        assert_eq!(dirs.0["m"], DMDIR | 0o700);
        assert_eq!(run_it(&mut dirs, &["-m755", "m/n"]).0, 0);
        assert_eq!(dirs.0["m/n"], DMDIR | 0o700, "masked by the parent's");
        assert_eq!(run_it(&mut dirs, &["d"]).0, 0);
        assert_eq!(dirs.0["d"], DMDIR | 0o775, "0777 masked by the parent's");
    }

    #[test]
    fn an_existing_name_is_an_error_unless_p() {
        let mut dirs = Plan9::new();
        assert_eq!(run_it(&mut dirs, &["d"]).0, 0);
        assert_eq!(run_it(&mut dirs, &["d", "e"]), (1, "mkdir: d already exists\n".into()));
        assert!(dirs.exists("e"));
        assert_eq!(run_it(&mut dirs, &["-p", "d"]).0, 0);
        let (code, err) = run_it(&mut dirs, &["x/y"]);
        assert_eq!(code, 1);
        assert!(err.starts_with("mkdir: can't create x/y:"), "{err}");
    }

    #[test]
    fn p_makes_every_missing_prefix() {
        let mut dirs = Plan9::new();
        assert_eq!(run_it(&mut dirs, &["-p", "-m", "750", "a/b/c"]).0, 0);
        assert_eq!(dirs.0["a"], DMDIR | 0o750);
        assert_eq!(dirs.0["a/b/c"], DMDIR | 0o750);
    }

    #[test]
    fn usage_and_bad_modes() {
        let mut dirs = Plan9::new();
        for bad in [&["-m", "1777", "x"][..], &["-m"], &["-q", "x"]] {
            assert_eq!(run_it(&mut dirs, bad), (2, "usage: mkdir [-p] [-m mode] dir...\n".into()));
        }
        assert_eq!(run_it(&mut dirs, &[]).0, 0, "no names: nothing to do");
    }

    #[test]
    fn std_makes_a_directory_with_the_mode_it_is_given() {
        let dir = text::scratch("mkdir");
        let made = dir.join("made");
        assert_eq!(run(&args(&["-m", "0750", made.to_str().unwrap()]), &mut Vec::new()), 0);
        assert!(made.is_dir());
        assert_eq!(text::permission_mode(&fs::metadata(&made).unwrap()), 0o750);
        let deep = dir.join("a/b/c");
        assert_eq!(run(&args(&["-p", deep.to_str().unwrap()]), &mut Vec::new()), 0);
        assert!(deep.is_dir());
        assert_eq!(run(&args(&[deep.to_str().unwrap()]), &mut Vec::new()), 1);
        text::remove_scratch(&dir);
    }
}
