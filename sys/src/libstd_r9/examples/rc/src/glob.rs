//! `glob.c`: the donor's file-name globbing over the lexer's marked bytes.
//!
//! The lexer encodes metacharacters in the word bytes as `GLOB` (`\001`)
//! before `*`, `[`, `?` and before a literal `\001` (`lex.c:362-368`,
//! `rc.h:115-123`).  This module is the inverse: [`deglob`] strips the
//! marks, [`matchfn`] reads a marked metacharacter and an unmarked byte
//! literally, and [`glob`] walks the pattern's components through a
//! [`Dirs`] file system — matching each component, recursing into matched
//! directories, sorting a run's matches byte-wise (`globsort`,
//! `glob.c:29-39`), and keeping the whole pattern literal with its marks
//! removed when nothing matches (`glob`, `glob.c:92-113`).
//!
//! The dot rule is the donor's exactly: only the names `.` and `..` are
//! matched by a pattern that does not begin with a literal `.`
//! (`matchfn`, `glob.c:138-146`); any other dotfile is matched by `*`
//! (verified against plan9port: `touch .hidden; echo *` prints `.hidden`).
//! A `GLOB` byte in a pattern is always an operator prefix; a name that
//! contains `\001` is matched only by the marked mark (`GLOBGLOB`), never
//! by a bare mark (`T-11-27`).
//!
//! [`match_pattern`] is the donor's `match` without the file-name rule,
//! for `~` (11-10); [`glob`] is the walk.  The core never opens a real
//! directory: the interpreter implements [`Dirs`] over its process
//! boundary (11-10) and the host pins use a mock that records every read.

use crate::ast::deglob;
use crate::lex::GLOB;

/// The file system the walk reads through (`Opendir`/`Readdir`/`access`,
/// `glob.c:47-90`; `plan9.c:439-506`).
pub trait Dirs {
    /// A directory's entry names, in the host's order.  `name` is `.`
    /// for the current directory, as the donor's empty prefix opens it
    /// (`glob.c:76`).
    fn read_dir(&mut self, name: &[u8]) -> Vec<Vec<u8>>;

    /// Whether `name` is accessible, and whether it is a directory:
    /// `None` is `access(name, 0) != 0`; `Some(true)` recurses.
    fn stat(&mut self, name: &[u8]) -> Option<bool>;
}

/// `glob` (`glob.c:92-113`): every file name `pattern` matches, or the
/// pattern itself — deglobbed — when there are no metacharacters or no
/// matches.
pub fn glob(pattern: &[u8], dirs: &mut dyn Dirs) -> Vec<Vec<u8>> {
    if !has_glob(pattern) {
        return vec![deglob(pattern)];
    }
    let mut walk = Walk { pattern, dirs, name: Vec::new(), matches: Vec::new() };
    walk.globdir(0, 0);
    if walk.matches.is_empty() {
        return vec![deglob(pattern)];
    }
    walk.matches.sort();
    walk.matches
}

/// `Globsize != 0` (`plan9.c:415-430`): a mark before anything but a
/// literal mark is a metacharacter.
fn has_glob(pattern: &[u8]) -> bool {
    let mut at = 0;
    while at < pattern.len() {
        if pattern[at] == GLOB {
            match pattern.get(at + 1) {
                Some(&next) if next != GLOB => return true,
                _ => at += 2,
            }
        } else {
            at += 1;
        }
    }
    false
}

struct Walk<'a> {
    pattern: &'a [u8],
    dirs: &'a mut dyn Dirs,
    name: Vec<u8>,
    matches: Vec<Vec<u8>>,
}

impl Walk<'_> {
    /// `globdir` (`glob.c:47-90`): copy the pattern's literal run into
    /// the name; at a mark, read the directory and recurse for every
    /// entry the component matches.
    fn globdir(&mut self, p: usize, mut namep: usize) {
        if p == self.pattern.len() {
            self.matches.push(self.name.clone());
            return;
        }
        self.name.truncate(namep);
        let mut at = p;
        let mut component = p;
        while at < self.pattern.len() {
            let byte = self.pattern[at];
            if byte == GLOB {
                break;
            }
            self.name.push(byte);
            at += 1;
            if byte == b'/' {
                namep = self.name.len();
                component = at;
            }
        }
        if at == self.pattern.len() {
            let name = self.name.clone();
            if self.dirs.stat(&name).is_some() {
                self.matches.push(name);
            }
            return;
        }

        // `at` is the component's mark; `namep` is where an entry is
        // written, so truncating drops the component's literal prefix,
        // as the donor's `*namep='\0'` does.
        self.name.truncate(namep);
        let mut end = at;
        while end < self.pattern.len() && self.pattern[end] != b'/' {
            end += 1;
        }
        let directory = directory_name(&self.name[..namep]);
        let entries = self.dirs.read_dir(&directory);
        let component_pattern = &self.pattern[component..end];
        for entry in entries {
            if !matchfn(&entry, component_pattern) {
                continue;
            }
            self.name.truncate(namep);
            self.name.extend_from_slice(&entry);
            if end == self.pattern.len() {
                self.matches.push(self.name.clone());
                continue;
            }
            // `end` is the '/' after the component; a file yields no
            // entries, which is the donor's failed Opendir.
            let written = self.name.len();
            let directory = self.name.clone();
            if self.dirs.stat(&directory) == Some(true) {
                self.globdir(end, written);
            }
        }
    }
}

/// The directory a component prefix names.  The donor's `globname` keeps
/// the trailing slash (`"a/"`); trimming it names the same directory and
/// lets a plain `read_dir("a")` answer, while an empty prefix is the
/// donor's `"."` (`glob.c:76`).
fn directory_name(prefix: &[u8]) -> Vec<u8> {
    if prefix.is_empty() {
        return b".".to_vec();
    }
    let mut name = prefix.to_vec();
    while name.len() > 1 && name.last() == Some(&b'/') {
        name.pop();
    }
    name
}

/// `matchfn` (`glob.c:138-146`): `match` with the file-name dot rule.
pub fn matchfn(subject: &[u8], pattern: &[u8]) -> bool {
    if (subject == b"." || subject == b"..") && pattern.first() != Some(&b'.') {
        return false;
    }
    match_pattern(subject, pattern, b'/')
}

/// `match` (`glob.c:148-209`): does `subject` match `pattern` up to
/// `stop`?  The caller passes `0` for `~` and `b'/'` inside a component.
pub fn match_pattern(subject: &[u8], pattern: &[u8], stop: u8) -> bool {
    let mut s = 0;
    let mut p = 0;
    while p < pattern.len() && pattern[p] != stop {
        if pattern[p] != GLOB {
            if s >= subject.len() {
                return false;
            }
            let (rune, len) = next_rune(pattern, p);
            let (other, other_len) = next_rune(subject, s);
            if rune != other || (len == 1 && other_len == 1 && pattern[p] != subject[s]) {
                return false;
            }
            p += len;
            s += other_len;
            continue;
        }
        match pattern.get(p + 1).copied() {
            Some(GLOB) => {
                if s >= subject.len() || subject[s] != GLOB {
                    return false;
                }
                s += 1;
                p += 2;
            }
            Some(b'*') => {
                let q = p + 2;
                loop {
                    if match_pattern(&subject[s..], &pattern[q..], stop) {
                        return true;
                    }
                    if s >= subject.len() {
                        return false;
                    }
                    s += next_rune(subject, s).1;
                }
            }
            Some(b'?') => {
                if s >= subject.len() {
                    return false;
                }
                s += next_rune(subject, s).1;
                p += 2;
            }
            Some(b'[') => {
                if s >= subject.len() {
                    return false;
                }
                let (rune, len) = next_rune(subject, s);
                match class(rune, pattern, p + 2) {
                    Some(next) => p = next,
                    None => return false,
                }
                s += len;
            }
            // The lexer never marks anything else; the donor's switch
            // falls through and consumes one rune without comparing.
            Some(_) => {
                if s >= subject.len() {
                    return false;
                }
                s += next_rune(subject, s).1;
                p += 2;
            }
            None => return false,
        }
    }
    s == subject.len()
}

/// The `[...]` body after the mark and `[`; `Some` is the index after
/// `]`, `None` a syntax error or no hit (`glob.c:177-205`).
fn class(rune: u32, pattern: &[u8], mut at: usize) -> Option<usize> {
    let mut complement = false;
    if pattern.get(at) == Some(&b'~') {
        complement = true;
        at += 1;
    }
    let mut hit = false;
    loop {
        match pattern.get(at) {
            Some(b']') => {
                at += 1;
                break;
            }
            Some(_) => {}
            None => return None,
        }
        let (lo, len) = next_rune(pattern, at);
        at += len;
        let hi = if pattern.get(at) == Some(&b'-') {
            at += 1;
            match pattern.get(at) {
                Some(_) => {
                    let (hi, len) = next_rune(pattern, at);
                    at += len;
                    hi
                }
                None => return None,
            }
        } else {
            lo
        };
        let (lo, hi) = if hi < lo { (hi, lo) } else { (lo, hi) };
        if lo <= rune && rune <= hi {
            hit = true;
        }
    }
    if complement {
        hit = !hit;
    }
    hit.then_some(at)
}

/// Decode the UTF-8 rune at `at`; an invalid sequence is one
/// `Runeerror` byte, as `chartorune` answers.
fn next_rune(bytes: &[u8], at: usize) -> (u32, usize) {
    let byte = bytes[at];
    let len = match byte {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => 1,
    };
    if at + len > bytes.len() {
        return (u32::from(char::REPLACEMENT_CHARACTER), 1);
    }
    match std::str::from_utf8(&bytes[at..at + len]) {
        Ok(text) => (text.chars().next().expect("one rune") as u32, len),
        Err(_) => (u32::from(char::REPLACEMENT_CHARACTER), 1),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    use super::*;

    /// A directory tree with the donor's `access` answers, recording
    /// every directory the walk reads, in order.
    #[derive(Clone, Default)]
    struct Mock {
        tree: Rc<BTreeMap<Vec<u8>, Vec<Vec<u8>>>>,
        stats: Rc<BTreeMap<Vec<u8>, bool>>,
        reads: Rc<RefCell<Vec<Vec<u8>>>>,
    }

    impl Mock {
        fn build() -> Self {
            let mut tree = BTreeMap::new();
            let names = |names: &[&[u8]]| names.iter().map(|name| name.to_vec()).collect();
            tree.insert(
                b".".to_vec(),
                names(&[b".", b"..", b".hidden", b"a", b"b", b"c", b"star*", b"\x01"]),
            );
            tree.insert(b"a".to_vec(), names(&[b"b", b"x"]));
            tree.insert(b"a/x".to_vec(), names(&[b"b"]));
            let mut stats = BTreeMap::new();
            stats.insert(b"a".to_vec(), true);
            stats.insert(b"a/x".to_vec(), true);
            for file in [b"b".as_slice(), b"c", b".hidden", b"star*", b"\x01"] {
                stats.insert(file.to_vec(), false);
            }
            stats.insert(b"a/b".to_vec(), false);
            stats.insert(b"a/x/b".to_vec(), false);
            Self { tree: Rc::new(tree), stats: Rc::new(stats), reads: Rc::default() }
        }

        fn reads(&self) -> Vec<Vec<u8>> {
            self.reads.borrow().clone()
        }
    }

    impl Dirs for Mock {
        fn read_dir(&mut self, name: &[u8]) -> Vec<Vec<u8>> {
            self.reads.borrow_mut().push(name.to_vec());
            self.tree.get(name).cloned().unwrap_or_default()
        }

        fn stat(&mut self, name: &[u8]) -> Option<bool> {
            self.stats.get(name).copied()
        }
    }

    fn run(pattern: &[u8]) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
        let mut mock = Mock::build();
        let matches = glob(pattern, &mut mock);
        (matches, mock.reads())
    }

    #[test]
    fn a_star_matches_every_name_but_dot_and_dot_dot() {
        let (matches, reads) = run(b"\x01*");
        assert_eq!(
            matches,
            vec![
                b"\x01".to_vec(),
                b".hidden".to_vec(),
                b"a".to_vec(),
                b"b".to_vec(),
                b"c".to_vec(),
                b"star*".to_vec(),
            ],
            "a dotfile is matched, . and .. are not, and the run sorts byte-wise"
        );
        assert_eq!(reads, vec![b".".to_vec()], "the walk reads the current directory once");
    }

    #[test]
    fn dot_and_dot_dot_need_a_leading_literal_dot() {
        let (matches, _) = run(b".\x01*");
        assert_eq!(
            matches,
            vec![b".".to_vec(), b"..".to_vec(), b".hidden".to_vec()],
            ".* sees . and .. and .hidden, sorted"
        );
        assert!(!matchfn(b".", b"\x01*"));
        assert!(!matchfn(b"..", b"\x01*"));
        assert!(matchfn(b".hidden", b"\x01*"), "only . and .. are protected");
        assert!(match_pattern(b".", b"\x01*", 0), "~ has no file-name dot rule");
    }

    #[test]
    fn a_class_and_a_question_mark_match_one_rune() {
        let (matches, _) = run(b"\x01[a-c]");
        assert_eq!(matches, vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]);
        let (matches, _) = run(b"\x01?");
        assert_eq!(
            matches,
            vec![b"\x01".to_vec(), b"a".to_vec(), b"b".to_vec(), b"c".to_vec()],
            "? is one rune, even a mark byte"
        );
        assert!(matchfn(b"a", b"\x01[~b]"), "a complemented class");
        assert!(!matchfn(b"b", b"\x01[~b]"));
        assert!(matchfn(b"b", b"\x01[b-d]"));
        assert!(!matchfn(b"e", b"\x01[b-d]"));
    }

    #[test]
    fn an_unmarked_star_is_data() {
        assert!(matchfn(b"star*", b"star*"), "a quoted star is one byte of the pattern");
        assert!(!matchfn(b"starx", b"star*"));
    }

    #[test]
    fn a_mark_in_a_name_needs_a_marked_mark() {
        assert!(matchfn(b"\x01", b"\x01\x01"));
        assert!(matchfn(b"\x01z", b"\x01\x01z"));
        assert!(
            !matchfn(b"\x01z", b"\x01z"),
            "a bare mark is an operator prefix, never data (T-11-27)"
        );
        let (matches, _) = run(b"\x01*\x01\x01");
        assert_eq!(
            matches,
            vec![b"\x01".to_vec()],
            "a wildcard plus a marked mark finds the name whose byte is \\001"
        );
        let (matches, reads) = run(b"\x01\x01");
        assert_eq!(matches, vec![b"\x01".to_vec()]);
        assert!(reads.is_empty(), "a pattern with only a literal mark is not a glob");
    }

    #[test]
    fn a_recursive_pattern_walks_only_matched_directories() {
        let (matches, reads) = run(b"a/\x01*/b");
        assert_eq!(matches, vec![b"a/x/b".to_vec()], "a/b/b does not exist; a/x/b does");
        assert_eq!(reads, vec![b"a".to_vec()], "the literal tail is stat-checked, not read");
        let (matches, reads) = run(b"a/\x01*/\x01*");
        assert_eq!(matches, vec![b"a/x/b".to_vec()], "a/b is a file, so it yields no entries");
        assert_eq!(
            reads,
            vec![b"a".to_vec(), b"a/x".to_vec()],
            "the walk reads a, then only the matched directory a/x"
        );
    }

    #[test]
    fn each_components_matches_sort() {
        let (matches, reads) = run(b"a/\x01*");
        assert_eq!(matches, vec![b"a/b".to_vec(), b"a/x".to_vec()], "byte order, not read order");
        assert_eq!(reads, vec![b"a".to_vec()]);
    }

    #[test]
    fn a_pattern_with_no_match_stays_literal() {
        let (matches, reads) = run(b"zz\x01*");
        assert_eq!(matches, vec![b"zz*".to_vec()], "the marks are stripped, the pattern stays");
        assert_eq!(reads, vec![b".".to_vec()], "the walk still read the directory once");
        let (matches, _) = run(b"a/zz\x01*");
        assert_eq!(matches, vec![b"a/zz*".to_vec()]);
    }

    #[test]
    fn a_pattern_without_metacharacters_is_itself() {
        let (matches, reads) = run(b"a/b");
        assert_eq!(matches, vec![b"a/b".to_vec()]);
        assert!(reads.is_empty(), "no mark, no walk");
        let (matches, _) = run(b"missing");
        assert_eq!(matches, vec![b"missing".to_vec()], "a literal name is never stat-checked");
    }
}
