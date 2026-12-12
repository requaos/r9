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
    let _ = (pattern, dirs);
    todo!("11-09 task 2: the donor's walk")
}

/// `matchfn` (`glob.c:138-146`): `match` with the file-name dot rule.
pub fn matchfn(subject: &[u8], pattern: &[u8]) -> bool {
    let _ = (subject, pattern);
    todo!("11-09 task 2: the donor's matcher")
}

/// `match` (`glob.c:148-209`): does `subject` match `pattern` up to
/// `stop`?  The caller passes `0` for `~` and `b'/'` inside a component.
pub fn match_pattern(subject: &[u8], pattern: &[u8], stop: u8) -> bool {
    let _ = (subject, pattern, stop);
    todo!("11-09 task 2: the donor's matcher")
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
