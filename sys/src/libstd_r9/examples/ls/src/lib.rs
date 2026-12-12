//! `ls`'s core — Plan 9's list (`ls(1)`; Harvey's `sys/src/cmd/ls.c` is
//! the C it replaces), in the pure-core shape: ordinary `std` over the
//! stat(5) records, the directory reads, the clock and the writers it is
//! handed, and nothing of the process's own read here.  `src/main.rs` is
//! the thin shell that gives it the command line, the file system (a
//! `Stat` from each `MetadataExt` record) and the two output streams; the
//! host's unit tests below give it in-memory ones (`cargo xtask
//! test-user`), and `cargo xtask std` builds the same code for r9.
//!
//! The donor's behaviour, rule for rule:
//!
//! * the 13 flags are `F d l m n p q Q r s t T u`, from `ARGBEGIN`; any
//!   other letter is the usage line and the status `usage`;
//! * no arguments is `.` listed bare; a directory argument lists its
//!   contents unless `-d`, a file argument prints itself;
//! * one group at a time: a directory argument flushes the entries
//!   gathered so far, reads its contents with the cleaned argument as the
//!   prefix (`multi ? s : 0`, the `multi` of every operand), and prints
//!   them; a file argument joins the group with its cleaned dirname as its
//!   prefix unless `-p`;
//! * `output` sorts (unless `-n`) by prefix then name, byte for byte, and
//!   reverses with `-r`; equal keys keep their order (the donor's pointer
//!   tie-break is unobservable for unique names);
//! * `dowidths` measures `-s`'s kibibytes, `-q`'s version, `-m`'s bracketed
//!   muid and `-l`'s dev, uid, gid and length — over every group so far,
//!   as the donor's globals grow and never reset;
//! * `-l` is the donor's `%M %C %*ud %*q %*q %*llud %s `: the mode string
//!   `dirmodefmt` builds, the type word as a rune (`%C`, a NUL byte on
//!   r9's devroot-backed files), dev right-justified, uid and gid
//!   left-justified, length right-justified, and `asciitime`'s 12-character
//!   time with the donor's six-month-past / one-day-future rule (`-u`
//!   selects the atime); `-m`'s `[muid] `, `-q`'s `(%.16llux %*lud %.2ux) `,
//!   `-s`'s kibibytes and `-T`'s `t ` or `- ` come before it;
//! * `-F` appends `/` to a directory and `*` to a mode with `0111`;
//! * names are `%q`-quoted with libc's `needsrcquote` unless `-Q`; `-p`
//!   prints the final element only;
//! * a failed stat, open or read is `ls: NAME: ERRSTR` and the status
//!   `errors` at the end; an entry vector that cannot grow is
//!   `ls: malloc fail` and the status `malloc fail`; success is empty.

use std::collections::TryReserveError;
use std::ffi::{OsStr, OsString};
use std::io::{self, Write};

use r9_cmdlib::{
    DMAPPEND, DMAUTH, DMDIR, DMEXCL, DMTMP, OsArgParser, cleanname_bytes, quote_rc_bytes,
};

/// The donor's usage line, exactly (`ls.c:70`), and its status.
pub const USAGE: &[u8] = b"usage: ls [-dlmnpqrstuFQT] [file ...]\n";

/// The donor's statuses: the usage line's, the failed arguments' and the
/// entry vector's, and the empty status of a clean run.
pub const STATUS_USAGE: &[u8] = b"usage";
pub const STATUS_ERRORS: &[u8] = b"errors";
pub const STATUS_MALLOC: &[u8] = b"malloc fail";

/// `growto`'s message before the `malloc fail` status (`ls.c:248`).
pub const MALLOC_LINE: &[u8] = b"ls: malloc fail\n";

/// `QTDIR` (`sys/include/libc.h`): the qid type of a directory, the bit
/// the donor tests to decide whether an argument is listed.
pub const QTDIR: u8 = 0x80;

/// A file's qid, stat(5)'s identity of it: the server's number, its
/// version and its kind (`QTDIR` for a directory).  The core's own, so
/// the host pins need no r9 std; the shell maps `MetadataExt::qid()`'s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Qid {
    /// The server's number for the file.
    pub path: u64,
    /// The version of the file's contents.
    pub vers: u32,
    /// The kind of file (`QTDIR` for a directory).
    pub typ: u8,
}

/// The stat(5) fields `ls` reads, as one record: the fixed part and the
/// owners, whether the shell read it from a file or a directory entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stat {
    /// The device the file is on.
    pub dev: u32,
    /// The file's qid.
    pub qid: Qid,
    /// The mode word: the permissions and the flags above them.
    pub mode: u32,
    /// The length in bytes.
    pub length: u64,
    /// The last read, in seconds since the epoch.
    pub atime: u32,
    /// The last write, in seconds since the epoch.
    pub mtime: u32,
    /// The record's type word, "for kernel use" — `%C`'s rune.
    pub type_: u16,
    /// The owner, a byte string rather than a uid.
    pub uid: Vec<u8>,
    /// The file's group.
    pub gid: Vec<u8>,
    /// The last writer.
    pub muid: Vec<u8>,
}

/// Where the records and the directory listings come from: the shell's
/// part, handed in — the core opens nothing.
pub trait Fs {
    /// The record of the file `name` names.
    fn metadata(&mut self, name: &OsStr) -> io::Result<Stat>;

    /// The contents of the directory `name` names: each entry's name and
    /// its record, read with the directory.
    fn read_dir(&mut self, name: &OsStr) -> io::Result<Vec<(Vec<u8>, Stat)>>;
}

/// The donor's 13 flags, one field each: `F` is [`Flags::f`] and `Q` is
/// [`Flags::big_q`] because a Rust field is snake case.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Flags {
    f: bool,
    d: bool,
    l: bool,
    m: bool,
    n: bool,
    p: bool,
    q: bool,
    big_q: bool,
    r: bool,
    s: bool,
    t: bool,
    big_t: bool,
    u: bool,
}

/// One entry of the donor's `dirbuf`: its record, the prefix its printed
/// name carries (a directory argument's cleaned name, or a file
/// argument's dirname) and its own name.
struct Entry {
    stat: Stat,
    prefix: Option<Vec<u8>>,
    name: Vec<u8>,
}

/// The donor's width globals: the widest `-s`, `-q`, `-m` and `-l` fields
/// seen so far.  They grow across groups and never reset, as the donor's
/// do.
#[derive(Debug, Default)]
struct Widths {
    swidth: usize,
    qwidth: usize,
    vwidth: usize,
    uwidth: usize,
    mwidth: usize,
    lwidth: usize,
    gwidth: usize,
}

/// `ls` over a command line (its program's name left off): the flags from
/// `ARGBEGIN`, the operands through `fs`, and the donor's status — empty,
/// `usage`, `errors` or `malloc fail` — which the shell exits with.  An
/// `Err` is an output-stream failure, which the donor's unchecked `Bprint`
/// would have kept; the shell says it and exits `errors`.
pub fn run<F: Fs, W: Write, E: Write>(
    _args: &[OsString],
    _fs: &mut F,
    _now: u32,
    _out: &mut W,
    _err: &mut E,
) -> io::Result<Vec<u8>> {
    unimplemented!("the core is written after its pins fail (11-04 RED)")
}

/// `asciitime`: 12 characters, `Mmm dd hh:mm` inside the donor's window
/// (six months in the past to a day in the future) and `Mmm dd yyyy`
/// outside it.
fn asciitime(_time: u32, _now: u32) -> [u8; 12] {
    unimplemented!("the core is written after its pins fail (11-04 RED)")
}

/// `dirmodefmt`: the 11-character mode string — the kind, `l` or `-` for
/// `DMEXCL`, then the three permission triplets.
fn mode_string(_mode: u32) -> [u8; 11] {
    unimplemented!("the core is written after its pins fail (11-04 RED)")
}

/// `growto`: room for `additional` more entries, or the error `malloc
/// fail` reports.
fn grow(_entries: &mut Vec<Entry>, _additional: usize) -> Result<(), TryReserveError> {
    unimplemented!("the core is written after its pins fail (11-04 RED)")
}

/// `ls: malloc fail`, and the status it exits with.
fn malloc_fail<E: Write>(_err: &mut E) -> io::Result<Vec<u8>> {
    unimplemented!("the core is written after its pins fail (11-04 RED)")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::ffi::OsStringExt;

    /// 2001-09-09 01:46:40 UTC: the reference "now" of every pin.
    const NOW: u32 = 1_000_000_000;

    fn args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    /// The one file record most pins read: mode 0644, length 5, owners
    /// glenda, written at NOW and read a minute before.
    fn file() -> Stat {
        Stat {
            dev: 7,
            qid: Qid { path: 0x2a, vers: 1, typ: 0 },
            mode: 0o644,
            length: 5,
            atime: NOW - 60,
            mtime: NOW,
            type_: 0,
            uid: b"glenda".to_vec(),
            gid: b"glenda".to_vec(),
            muid: b"glenda".to_vec(),
        }
    }

    /// A directory record: `DMDIR|0755`, qid type `QTDIR`, length 0.
    fn dir() -> Stat {
        Stat {
            dev: 7,
            qid: Qid { path: 0x51, vers: 0, typ: QTDIR },
            mode: DMDIR | 0o755,
            length: 0,
            atime: NOW,
            mtime: NOW,
            type_: 0,
            uid: b"glenda".to_vec(),
            gid: b"glenda".to_vec(),
            muid: b"glenda".to_vec(),
        }
    }

    fn changed(stat: Stat, change: impl FnOnce(&mut Stat)) -> Stat {
        let mut stat = stat;
        change(&mut stat);
        stat
    }

    /// In-memory files and directories, and a record of what the core
    /// asked for.
    #[derive(Default)]
    struct Tree {
        files: HashMap<Vec<u8>, Stat>,
        dirs: HashMap<Vec<u8>, Vec<(Vec<u8>, Stat)>>,
        opens: Vec<Vec<u8>>,
        reads: Vec<Vec<u8>>,
    }

    impl Tree {
        fn file(mut self, name: &[u8]) -> Self {
            self.files.insert(name.to_vec(), file());
            self
        }

        fn file_of(mut self, name: &[u8], stat: Stat) -> Self {
            self.files.insert(name.to_vec(), stat);
            self
        }

        fn dir(mut self, name: &[u8], entries: &[(&[u8], Stat)]) -> Self {
            self.files.insert(name.to_vec(), dir());
            let entries = entries.iter().map(|(n, s)| (n.to_vec(), s.clone())).collect();
            self.dirs.insert(name.to_vec(), entries);
            self
        }
    }

    impl Fs for Tree {
        fn metadata(&mut self, name: &OsStr) -> io::Result<Stat> {
            let key = name.as_encoded_bytes().to_vec();
            self.opens.push(key.clone());
            self.files
                .get(&key)
                .cloned()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "file does not exist"))
        }

        fn read_dir(&mut self, name: &OsStr) -> io::Result<Vec<(Vec<u8>, Stat)>> {
            let key = name.as_encoded_bytes().to_vec();
            self.reads.push(key.clone());
            self.dirs.get(&key).cloned().ok_or_else(|| io::Error::other("not a directory"))
        }
    }

    /// A writer that is shut: every write is an error.
    struct Shut;

    impl Write for Shut {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("shut"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn go(argv: &[OsString], tree: &mut Tree) -> (io::Result<Vec<u8>>, Vec<u8>, Vec<u8>) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let result = run(argv, tree, NOW, &mut out, &mut err);
        (result, out, err)
    }

    fn go_str(words: &[&str], tree: &mut Tree) -> (io::Result<Vec<u8>>, Vec<u8>, Vec<u8>) {
        go(&args(words), tree)
    }

    /// A run that must succeed cleanly: its output is answered.
    fn ok(words: &[&str], tree: &mut Tree) -> Vec<u8> {
        let (result, out, err) = go_str(words, tree);
        let status = result.expect("the run succeeds");
        assert_eq!(status, b"", "the status must be empty; stderr {}", show(&err));
        out
    }

    fn show(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).into_owned()
    }

    // ---- the flags, the operands and the statuses --------------------

    /// The usage line is the donor's, character for character, and the
    /// first unknown letter asks for it and the `usage` status.
    #[test]
    fn an_unknown_letter_is_the_usage_line_and_usage() {
        let mut tree = Tree::default().dir(b".", &[]);
        let (result, out, err) = go_str(&["-z"], &mut tree);
        assert_eq!(result.unwrap(), STATUS_USAGE);
        assert_eq!(err, USAGE);
        assert_eq!(err, b"usage: ls [-dlmnpqrstuFQT] [file ...]\n");
        assert!(out.is_empty());
    }

    /// Every one of the donor's 13 letters parses, alone and in its
    /// documented combinations, and none is an operand.
    #[test]
    fn every_donor_flag_parses_alone_and_in_combination() {
        for letter in b"FdlmnpqQrstTu" {
            let mut tree = Tree::default().dir(b".", &[]);
            let flag = format!("-{}", *letter as char);
            let (result, _, err) = go_str(&[&flag], &mut tree);
            assert_eq!(result.expect("a donor flag is no usage"), b"", "-{letter}: {}", show(&err));
        }
        for combo in ["-dl", "-lt", "-ut", "-rlt", "-sq", "-lm"] {
            let mut tree = Tree::default().dir(b".", &[]);
            let (result, _, err) = go_str(&[combo], &mut tree);
            assert_eq!(result.expect("a donor combination is no usage"), b"", "{combo}: {}", show(&err));
        }
    }

    /// No arguments is `.`, listed bare (the donor's `ls(".", 0)`).
    #[test]
    fn no_arguments_list_the_current_directory() {
        let mut tree = Tree::default()
            .dir(b".", &[(b"b", file()), (b"a", file())]);
        assert_eq!(ok(&[], &mut tree), b"a\nb\n");
        assert_eq!(tree.opens, [b".".to_vec()]);
        assert_eq!(tree.reads, [b".".to_vec()]);
    }

    /// A directory argument lists its contents under the cleaned
    /// argument, its `xcleanname` prefix; `-p` drops the prefix.
    #[test]
    fn a_directory_argument_lists_its_contents_under_its_name() {
        let mut tree = Tree::default().dir(b"d", &[(b"f", file())]);
        assert_eq!(ok(&["d"], &mut tree), b"d/f\n");
        assert_eq!(tree.opens, [b"d".to_vec()]);
        assert_eq!(tree.reads, [b"d".to_vec()]);

        let mut tree = Tree::default().dir(b"d", &[(b"f", file())]);
        assert_eq!(ok(&["-p", "d"], &mut tree), b"f\n");
    }

    /// The prefix is the cleaned argument: repeated slashes are compressed
    /// and one trailing slash is dropped, while `.` and `..` stay.
    #[test]
    fn a_cleaned_directory_argument_is_the_prefix() {
        let mut tree = Tree::default().dir(b"d//", &[(b"f", file())]);
        assert_eq!(ok(&["d//"], &mut tree), b"d/f\n");
        assert_eq!(tree.opens, [b"d//".to_vec()], "the argument itself is read");
        assert_eq!(tree.reads, [b"d//".to_vec()]);

        let mut tree = Tree::default().dir(b"./d/", &[(b"f", file())]);
        assert_eq!(ok(&["./d/"], &mut tree), b"./d/f\n", "dots stay");
    }

    /// `-d` lists a directory argument itself, not its contents.
    #[test]
    fn dflag_prints_the_directory_itself() {
        let mut tree = Tree::default().dir(b"d", &[(b"f", file())]);
        assert_eq!(ok(&["-d", "d"], &mut tree), b"d\n");
        assert_eq!(tree.opens, [b"d".to_vec()]);
        assert!(tree.reads.is_empty(), "no contents were read");

        let mut tree = Tree::default().dir(b".", &[(b"f", file())]);
        assert_eq!(ok(&["-d"], &mut tree), b".\n", "-d alone prints the dot");
    }

    /// A file argument prints itself: its dirname is its prefix, unless
    /// `-p`, and one trailing slash is dropped.
    #[test]
    fn a_file_argument_prints_itself_and_its_dirname() {
        let mut tree = Tree::default().file(b"a/b");
        assert_eq!(ok(&["a/b"], &mut tree), b"a/b\n");

        let mut tree = Tree::default().file(b"a/b");
        assert_eq!(ok(&["-p", "a/b"], &mut tree), b"b\n");

        let mut tree = Tree::default().file(b"a/");
        assert_eq!(ok(&["a/"], &mut tree), b"a\n");

        let mut tree = Tree::default().file(b"f");
        assert_eq!(ok(&["f"], &mut tree), b"f\n");
    }

    // ---- the sort ---------------------------------------------------

    /// The order is prefix then name, byte for byte; a bare name equal to
    /// a prefix sorts as the donor's `a is longer than b` arm puts it:
    /// before the prefixed one.
    #[test]
    fn files_and_directories_sort_by_prefix_then_name() {
        let mut tree = Tree::default()
            .file(b"b/x")
            .file(b"a")
            .file(b"a/y");
        assert_eq!(ok(&["b/x", "a", "a/y"], &mut tree), b"a\na/x\na/y\nb/x\n");
    }

    /// `-n` keeps the directory's read order; `-r` reverses the sort.
    #[test]
    fn nflag_keeps_the_read_order_and_rflag_reverses_the_sort() {
        let mut tree = Tree::default().dir(
            b"d",
            &[(b"z", file()), (b"a", file()), (b"m", file())],
        );
        assert_eq!(ok(&["-n", "d"], &mut tree), b"d/z\nd/a\nd/m\n");

        let mut tree = Tree::default().file(b"a").file(b"b").file(b"c");
        assert_eq!(ok(&["-r", "a", "b", "c"], &mut tree), b"c\nb\na\n");
    }

    /// Equal names both print (the donor's pointer tie-break is
    /// unobservable for identical lines).
    #[test]
    fn two_identical_names_are_both_printed() {
        let mut tree = Tree::default().file(b"x");
        assert_eq!(ok(&["x", "x"], &mut tree), b"x\nx\n");
    }

    /// `-t` sorts by mtime, latest first; `-u` selects the atime.
    #[test]
    fn tflag_sorts_latest_first() {
        let mut tree = Tree::default()
            .file_of(b"a", changed(file(), |s| s.mtime = 100))
            .file_of(b"b", changed(file(), |s| s.mtime = 300))
            .file_of(b"c", changed(file(), |s| s.mtime = 200));
        assert_eq!(ok(&["-t", "a", "b", "c"], &mut tree), b"b\nc\na\n");

        let mut tree = Tree::default()
            .file_of(b"a", changed(file(), |s| s.atime = 100))
            .file_of(b"b", changed(file(), |s| s.atime = 200))
            .file_of(b"c", changed(file(), |s| s.atime = 300));
        assert_eq!(ok(&["-ut", "a", "b", "c"], &mut tree), b"c\nb\na\n");
    }

    /// `-rlt` is the long, time-sorted listing reversed.
    #[test]
    fn rlt_reverses_the_long_time_order() {
        let mut tree = Tree::default()
            .file_of(b"a", changed(file(), |s| s.mtime = 100))
            .file_of(b"b", changed(file(), |s| s.mtime = 300))
            .file_of(b"c", changed(file(), |s| s.mtime = 200));
        let out = ok(&["-rlt", "a", "b", "c"], &mut tree);
        let names: Vec<&[u8]> = out
            .split(|&b| b == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| line.rsplit(|&b| b == b' ').next().unwrap())
            .collect();
        assert_eq!(names, [b"a".as_slice(), b"c", b"b"]);
    }

    // ---- the long line and its fields -------------------------------

    /// The `-l` line is the donor's format string, field for field: the
    /// mode, the type rune (a NUL on r9's devroot records), dev, uid, gid,
    /// length, the time, and the name.
    #[test]
    fn the_long_line_is_the_donors_field_for_field() {
        let mut tree = Tree::default().file(b"f");
        assert_eq!(
            ok(&["-l", "f"], &mut tree),
            b"--rw-r--r-- \x00 7 glenda glenda 5 Sep  9 01:46 f\n"
        );
    }

    /// The type word is printed as its rune (`%C`): `A` for 0x41.
    #[test]
    fn the_type_word_is_printed_as_a_rune() {
        let mut tree = Tree::default().file_of(b"f", changed(file(), |s| s.type_ = 0x41));
        assert_eq!(
            ok(&["-l", "f"], &mut tree),
            b"--rw-r--r-- A 7 glenda glenda 5 Sep  9 01:46 f\n"
        );
    }

    /// `-u` prints the atime where `-l` prints the mtime.
    #[test]
    fn utime_selects_the_atime_in_the_long_line() {
        let mut tree = Tree::default().file(b"f");
        assert_eq!(
            ok(&["-ul", "f"], &mut tree),
            b"--rw-r--r-- \x00 7 glenda glenda 5 Sep  9 01:45 f\n"
        );
    }

    /// `dirmodefmt`: the kind letter, `l` for `DMEXCL`, and the three
    /// triplets.
    #[test]
    fn dirmodefmt_covers_the_donors_eleven_columns() {
        assert_eq!(&mode_string(0o644), b"--rw-r--r--");
        assert_eq!(&mode_string(0o777), b"--rwxrwxrwx");
        assert_eq!(&mode_string(DMDIR | 0o755), b"d-rwxr-xr-x");
        assert_eq!(&mode_string(DMAPPEND | 0o644), b"a-rw-r--r--");
        assert_eq!(&mode_string(DMAUTH | 0o600), b"A-rw-------");
        assert_eq!(&mode_string(DMEXCL | 0o755), b"-lrwxr-xr-x");
        assert_eq!(&mode_string(DMDIR | DMEXCL | 0o755), b"dlrwxr-xr-x");
    }

    /// `-l` of a directory argument itself (`-dl`).
    #[test]
    fn dflag_with_long_format_prints_the_directory_record() {
        let mut tree = Tree::default().dir(b"d", &[]);
        assert_eq!(
            ok(&["-dl", "d"], &mut tree),
            b"d-rwxr-xr-x \x00 7 glenda glenda 0 Sep  9 01:46 d\n"
        );
    }

    /// The widths span the whole group: a long uid pads every line's uid,
    /// a long length every line's length.
    #[test]
    fn the_widths_span_the_group() {
        let mut tree = Tree::default()
            .file_of(b"one", changed(file(), |s| {
                s.uid = b"root".to_vec();
                s.length = 12000;
            }))
            .file_of(b"two", file());
        assert_eq!(
            ok(&["-l", "one", "two"], &mut tree),
            b"--rw-r--r-- \x00 7 root   glenda 12000 Sep  9 01:46 one\n\
              -rw-r--r-- \x00 7 glenda glenda     5 Sep  9 01:46 two\n"
        );
    }

    /// The width globals carry across groups, as the donor's never reset.
    #[test]
    fn the_widths_carry_across_groups() {
        let mut tree = Tree::default()
            .file_of(b"big", changed(file(), |s| s.length = 12000))
            .dir(b"d", &[(b"small", file())]);
        assert_eq!(
            ok(&["-l", "big", "d"], &mut tree),
            b"--rw-r--r-- \x00 7 glenda glenda 12000 Sep  9 01:46 big\n\
              -rw-r--r-- \x00 7 glenda glenda     5 Sep  9 01:46 d/small\n"
        );
    }

    /// `-s` prints kibibytes, `(length+1023)/1024`, right-justified.
    #[test]
    fn sflag_prints_kibibytes() {
        let mut tree = Tree::default().file_of(b"f", changed(file(), |s| s.length = 2048));
        assert_eq!(ok(&["-s", "f"], &mut tree), b"2 f\n");

        let mut tree = Tree::default().file_of(b"f", changed(file(), |s| s.length = 1024));
        assert_eq!(ok(&["-s", "f"], &mut tree), b"1 f\n");
    }

    /// `-q` is the donor's `(%.16llux %*lud %.2ux) `: the qid path in 16
    /// hex digits, the version right-justified, the type in two hex.
    #[test]
    fn qflag_prints_the_qid_triple() {
        let mut tree = Tree::default().file(b"f");
        assert_eq!(ok(&["-q", "f"], &mut tree), b"(000000000000002a 1 00) f\n");

        let mut tree = Tree::default()
            .file_of(b"f", changed(file(), |s| s.qid = Qid { path: 0x1f, vers: 12345, typ: 0x80 }));
        assert_eq!(ok(&["-q", "f"], &mut tree), b"(000000000000001f 12345 80) f\n");
    }

    /// `-sq` is the size field then the qid field.
    #[test]
    fn sq_prints_the_size_then_the_qid() {
        let mut tree = Tree::default().file_of(b"f", changed(file(), |s| s.length = 2048));
        assert_eq!(ok(&["-sq", "f"], &mut tree), b"2 (000000000000002a 1 00) f\n");
    }

    /// `-m` brackets the muid and pads to the widest bracket, with the
    /// donor's quirk: the pad counts the raw muid's length, not the
    /// quoted one.
    #[test]
    fn mflag_brackets_and_pads_the_muid() {
        let mut tree = Tree::default()
            .file_of(b"a", file())
            .file_of(b"b", changed(file(), |s| s.muid = b"root".to_vec()));
        assert_eq!(ok(&["-m", "a", "b"], &mut tree), b"[glenda] a\n[root]   b\n");
    }

    /// `-lm` puts the bracketed muid before the long fields.
    #[test]
    fn lm_prints_the_muid_before_the_long_fields() {
        let mut tree = Tree::default().file(b"f");
        assert_eq!(
            ok(&["-lm", "f"], &mut tree),
            b"[glenda] -rw-r--r-- \x00 7 glenda glenda 5 Sep  9 01:46 f\n"
        );
    }

    /// `-T` prints `t ` for a `DMTMP` mode and `- ` otherwise.
    #[test]
    fn Tflag_prints_t_for_tmp_and_dash_otherwise() {
        let mut tree = Tree::default().file_of(b"f", changed(file(), |s| s.mode |= DMTMP));
        assert_eq!(ok(&["-T", "f"], &mut tree), b"t f\n");

        let mut tree = Tree::default().file(b"f");
        assert_eq!(ok(&["-T", "f"], &mut tree), b"- f\n");
    }

    /// `-F` appends `/` to a directory and `*` to a mode with `0111`.
    #[test]
    fn fflag_appends_the_kind() {
        let mut tree = Tree::default().dir(
            b"d",
            &[(b"sub", dir()), (b"x", changed(file(), |s| s.mode = 0o755))],
        );
        assert_eq!(ok(&["-F", "d"], &mut tree), b"d/sub/\nd/x*\n");

        let mut tree = Tree::default().file(b"f");
        assert_eq!(ok(&["-F", "f"], &mut tree), b"f\n");
    }

    // ---- quoting ----------------------------------------------------

    /// Names are `%q`-quoted with `needsrcquote` unless `-Q`, which leaves
    /// them raw.
    #[test]
    fn names_are_quoted_with_needsrcquote_unless_Q() {
        let mut tree = Tree::default().file(b"a b");
        assert_eq!(ok(&["a b"], &mut tree), b"'a b'\n");

        let mut tree = Tree::default().file(b"a b");
        assert_eq!(ok(&["-Q", "a b"], &mut tree), b"a b\n");
    }

    /// The quoted set: a blank, a quote (doubled), rc's specials, a
    /// control byte — and a byte above ASCII stays as it is.
    #[test]
    fn the_quote_set_is_needsrcquotes() {
        let mut tree = Tree::default().dir(
            b"d",
            &[
                (b"a b", file()),
                (b"a'b", file()),
                (b"a#b", file()),
                (b"a\tb", file()),
                (b"a\xffb", file()),
                (b"a\x00b", file()),
            ],
        );
        assert_eq!(
            ok(&["-n", "d"], &mut tree),
            b"'d/a b'\n'd/a''b'\n'd/a#b'\n'd/a\tb'\nd/a\xffb\n'd/a\x00b'\n"
        );
    }

    /// Operands and names are bytes, not UTF-8.
    #[test]
    fn operands_are_bytes_not_utf8() {
        let mut tree = Tree::default().file(b"a\xff b");
        let argv = vec![OsString::from_vec(b"a\xff b".to_vec())];
        let (result, out, _) = go(&argv, &mut tree);
        assert_eq!(result.unwrap(), b"");
        assert_eq!(out, b"'a\xff b'\n");
    }

    // ---- the time ---------------------------------------------------

    /// `asciitime`'s window: six months in the past and a day in the
    /// future are short; one second past either is the year form.
    #[test]
    fn the_time_is_short_inside_the_donors_window() {
        assert_eq!(&asciitime(NOW, NOW), b"Sep  9 01:46");
        assert_eq!(&asciitime(NOW - 180 * 24 * 60 * 60, NOW), b"Mar 13 01:46");
        assert_eq!(&asciitime(NOW - 180 * 24 * 60 * 60 - 1, NOW), b"Mar 13  2001");
        assert_eq!(&asciitime(NOW + 24 * 60 * 60, NOW), b"Sep 10 01:46");
        assert_eq!(&asciitime(NOW + 24 * 60 * 60 + 1, NOW), b"Sep 10  2001");
    }

    /// The calendar is the donor's `ctime`'s: month, space-padded day, and
    /// the four-digit year either side of 2000.
    #[test]
    fn the_time_prints_the_donors_calendar() {
        assert_eq!(&asciitime(0, NOW), b"Jan  1  1970");
        assert_eq!(&asciitime(951_782_400, 951_782_400), b"Feb 29 00:00");
        assert_eq!(&asciitime(951_782_400, NOW), b"Feb 29  2000");
        assert_eq!(&asciitime(946_684_740, NOW), b"Dec 31  1999");
    }

    // ---- the statuses -----------------------------------------------

    /// A failed argument says `ls: NAME: ERRSTR`, and the run ends with
    /// `errors` after the arguments that do work.
    #[test]
    fn a_missing_argument_is_errors_and_the_rest_still_print() {
        let mut tree = Tree::default().file(b"ok");
        let (result, out, err) = go_str(&["gone", "ok"], &mut tree);
        assert_eq!(result.unwrap(), STATUS_ERRORS);
        assert_eq!(err, b"ls: gone: file does not exist\n");
        assert_eq!(out, b"ok\n");
    }

    /// A directory that cannot be read is the same message and status,
    /// after the group before it was flushed.
    #[test]
    fn a_directory_that_cannot_be_read_is_errors() {
        let mut tree = Tree::default().file_of(b"d", dir());
        let (result, out, err) = go_str(&["d"], &mut tree);
        assert_eq!(result.unwrap(), STATUS_ERRORS);
        assert_eq!(err, b"ls: d: not a directory\n");
        assert!(out.is_empty());
    }

    /// The entry vector's failure is `ls: malloc fail` and that status.
    #[test]
    fn malloc_fail_is_the_donors_message_and_status() {
        let mut entries: Vec<Entry> = Vec::new();
        assert!(grow(&mut entries, usize::MAX).is_err(), "usize::MAX entries cannot be reserved");
        let mut err = Vec::new();
        assert_eq!(malloc_fail(&mut err).unwrap(), STATUS_MALLOC);
        assert_eq!(err, b"ls: malloc fail\n");
    }

    /// A writer that fails is an `Err`: the shell says so and exits
    /// `errors`.
    #[test]
    fn a_write_failure_is_returned() {
        let mut tree = Tree::default().file(b"f");
        let argv = args(&["f"]);
        let mut err = Vec::new();
        assert!(run(&argv, &mut tree, NOW, &mut Shut, &mut err).is_err());
    }
}
