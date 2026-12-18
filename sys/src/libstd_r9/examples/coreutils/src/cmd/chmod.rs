//! `chmod` — change a file's mode (`chmod(1)`), after Harvey's `chmod.c`.
//!
//! An octal word replaces the nine permission bits; a symbolic
//! `[who]op[rwxalt]` clause is the donor's `parsemode`, with Plan 9's `a`
//! (append), `l` (exclusive) and `t` (temporary) flags.  `+` and `-`
//! touch only the bits they name, so a file keeps DMAPPEND, DMEXCL and
//! DMTMP through `chmod +x`; `=` sets the flags too, as the donor's does.
//! Clauses may be joined with `,` (each applied in turn), which the donor
//! does not take.  The new word goes out as a nulldir `wstat` of the mode.

use std::io::{self, Write};
use std::path::Path;

pub const DMAPPEND: u32 = 0x4000_0000;
pub const DMEXCL: u32 = 0x2000_0000;
pub const DMTMP: u32 = 0x0400_0000;

const DMRWE: u32 = 0o7;

const fn all(bits: u32) -> u32 {
    (bits << 6) | (bits << 3) | bits
}

/// One clause: the bits to take from `mode` in place of the old ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub mask: u32,
    pub mode: u32,
}

impl Change {
    pub fn apply(self, old: u32) -> u32 {
        (old & !self.mask) | (self.mode & self.mask)
    }
}

/// The mode words `chmod.c` reads and writes, so a test can hold Plan 9's.
pub trait Modes {
    fn mode(&self, path: &str) -> io::Result<u32>;
    fn set_mode(&mut self, path: &str, mode: u32) -> io::Result<()>;
}

/// The process's own namespace: the whole mode word through std, which on
/// r9 sends it as a nulldir `wstat` with DMDIR as the file has it.
pub struct Std;

impl Modes for Std {
    fn mode(&self, path: &str) -> io::Result<u32> {
        Ok(crate::text::mode_word(&std::fs::metadata(path)?))
    }

    fn set_mode(&mut self, path: &str, mode: u32) -> io::Result<()> {
        crate::text::set_mode_word(Path::new(path), mode)
    }
}

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    run_in(&mut Std, args, err)
}

pub fn run_in(files: &mut dyn Modes, args: &[String], err: &mut dyn Write) -> i32 {
    if args.len() < 2 {
        let _ = writeln!(err, "usage: chmod 0777 file ... or chmod [who]op[rwxalt] file ...");
        return 2;
    }
    let spec = &args[0];
    let Some(changes) = parse(spec) else {
        let _ = writeln!(err, "chmod: bad mode: {spec}");
        return 1;
    };
    let mut failed = false;
    for file in &args[1..] {
        let old = match files.mode(file) {
            Ok(old) => old,
            Err(error) => {
                let _ = writeln!(err, "chmod: can't stat {file}: {error}");
                failed = true;
                continue;
            }
        };
        let new = changes.iter().fold(old, |mode, change| change.apply(mode));
        if let Err(error) = files.set_mode(file, new) {
            let _ = writeln!(err, "chmod: can't wstat {file}: {error}");
            failed = true;
        }
    }
    i32::from(failed)
}

/// An octal word (`strtol(spec, &p, 8)` and nothing after it) or the
/// symbolic clauses.
pub fn parse(spec: &str) -> Option<Vec<Change>> {
    if !spec.is_empty() && spec.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        let mode = u32::from_str_radix(spec, 8).unwrap_or(u32::MAX);
        return Some(vec![Change { mask: all(DMRWE), mode }]);
    }
    spec.split(',').map(parse_symbolic).collect()
}

/// The donor's `parsemode` of one clause.
pub fn parse_symbolic(spec: &str) -> Option<Change> {
    let bytes = spec.as_bytes();
    let mut mask = DMAPPEND | DMEXCL | DMTMP;
    let mut at = 0;
    while let Some(&who) = bytes.get(at) {
        match who {
            b'u' => mask |= DMRWE << 6,
            b'g' => mask |= DMRWE << 3,
            b'o' => mask |= DMRWE,
            b'a' => mask |= all(DMRWE),
            _ => break,
        }
        at += 1;
    }
    let op = *bytes.get(at)?;
    if at == 0 {
        mask |= all(DMRWE);
    }
    if !matches!(op, b'+' | b'-' | b'=') {
        return None;
    }
    let mut mode = 0;
    for &perm in &bytes[at + 1..] {
        mode |= match perm {
            b'r' => all(0o4),
            b'w' => all(0o2),
            b'x' => all(0o1),
            b'a' => DMAPPEND,
            b'l' => DMEXCL,
            b't' => DMTMP,
            _ => return None,
        };
    }
    if op == b'+' || op == b'-' {
        mask &= mode;
    }
    if op == b'-' {
        mode = !mode;
    }
    Some(Change { mask, mode })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const DMDIR: u32 = 0x8000_0000;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    /// Plan 9 mode words, whole, as a file server keeps them; a wstat that
    /// changes DMDIR is refused, as lib9p's is.
    #[derive(Default)]
    struct Plan9(BTreeMap<String, u32>);

    impl Modes for Plan9 {
        fn mode(&self, path: &str) -> io::Result<u32> {
            self.0.get(path).copied().ok_or(io::Error::new(io::ErrorKind::NotFound, "no file"))
        }

        fn set_mode(&mut self, path: &str, mode: u32) -> io::Result<()> {
            let old = self.mode(path)?;
            if (old ^ mode) & DMDIR != 0 {
                return Err(io::Error::other("wstat -- attempt to change DMDIR bit"));
            }
            self.0.insert(path.to_string(), mode);
            Ok(())
        }
    }

    fn chmod(files: &mut Plan9, spec: &str, file: &str) -> u32 {
        assert_eq!(run_in(files, &args(&[spec, file]), &mut Vec::new()), 0, "{spec}");
        files.0[file]
    }

    #[test]
    fn plus_and_minus_keep_append_exclusive_and_tmp() {
        let mut files = Plan9::default();
        files.0.insert("f".into(), 0o644);
        assert_eq!(chmod(&mut files, "+al", "f"), DMAPPEND | DMEXCL | 0o644);
        assert_eq!(chmod(&mut files, "+x", "f"), DMAPPEND | DMEXCL | 0o755);
        assert_eq!(chmod(&mut files, "u+w", "f"), DMAPPEND | DMEXCL | 0o755);
        assert_eq!(chmod(&mut files, "go-rx", "f"), DMAPPEND | DMEXCL | 0o700);
        assert_eq!(chmod(&mut files, "+t", "f"), DMAPPEND | DMEXCL | DMTMP | 0o700);
        assert_eq!(chmod(&mut files, "-a", "f"), DMEXCL | DMTMP | 0o700);
        assert_eq!(chmod(&mut files, "0640", "f"), DMEXCL | DMTMP | 0o640);
        assert_eq!(chmod(&mut files, "u=rw", "f"), 0o640, "= sets the flags too");
    }

    #[test]
    fn a_directory_keeps_dmdir() {
        let mut files = Plan9::default();
        files.0.insert("d".into(), DMDIR | 0o775);
        assert_eq!(chmod(&mut files, "o-rx", "d"), DMDIR | 0o770);
        assert_eq!(chmod(&mut files, "700", "d"), DMDIR | 0o700);
        assert_eq!(chmod(&mut files, "a=rwx", "d"), DMDIR | 0o777);
    }

    #[test]
    fn parsemode_is_the_donors() {
        let special = DMAPPEND | DMEXCL | DMTMP;
        let one = |spec| parse_symbolic(spec).map(|c| (c.mask, c.mode));
        assert_eq!(one("u+x"), Some((0o100, 0o111)));
        assert_eq!(one("go-w"), Some((0o022, !0o222)));
        assert_eq!(one("a=rw"), Some((special | 0o777, 0o666)));
        assert_eq!(one("+al"), Some((DMAPPEND | DMEXCL, DMAPPEND | DMEXCL)));
        assert_eq!(one("=r"), Some((special | 0o777, 0o444)));
        assert_eq!(one("u+z"), None);
        assert_eq!(one("u"), None);
        assert_eq!(one("u*x"), None);
        assert_eq!(parse("0755"), Some(vec![Change { mask: 0o777, mode: 0o755 }]));
        assert_eq!(parse("u=rw,go=r").unwrap().iter().fold(0o777, |m, c| c.apply(m)), 0o644);
        assert_eq!(parse("u+x,bad"), None);
    }

    #[test]
    fn errors_name_the_file_and_the_rest_go_on() {
        let mut files = Plan9::default();
        files.0.insert("f".into(), 0o600);
        let mut err = Vec::new();
        assert_eq!(run_in(&mut files, &args(&["+r", "missing", "f"]), &mut err), 1);
        assert!(String::from_utf8_lossy(&err).starts_with("chmod: can't stat missing:"));
        assert_eq!(files.0["f"], 0o644);
        assert_eq!(run_in(&mut files, &args(&["0644"]), &mut Vec::new()), 2);
        assert_eq!(run_in(&mut files, &args(&["bad", "f"]), &mut Vec::new()), 1);
    }

    #[test]
    fn std_reaches_the_file() {
        let dir = crate::text::scratch("chmod");
        let file = dir.join("f");
        std::fs::write(&file, b"x").unwrap();
        let path = file.to_str().unwrap();
        let mode = || crate::text::permission_mode(&std::fs::metadata(&file).unwrap());
        assert_eq!(run(&args(&["0640", path]), &mut Vec::new()), 0);
        assert_eq!(mode(), 0o640);
        assert_eq!(run(&args(&["u+x", path]), &mut Vec::new()), 0);
        assert_eq!(mode(), 0o740);
        assert_eq!(run(&args(&["a-w", path]), &mut Vec::new()), 0);
        assert_eq!(mode(), 0o540);
        crate::text::remove_scratch(&dir);
    }
}
