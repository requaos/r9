//! Plan 9's option letters — `ARGBEGIN`, `ARGEND`, `ARGF` and `EARGF`
//! (arg(2), `sys/include/libc.h`) — as one safe iterator.
//!
//! A command line is option letters, then operands.  The letters are the
//! characters of every argument that begins with a dash and has more
//! (`-abc` is three), read until an argument that is exactly `--` (which
//! is not an operand), exactly `-` (which is one), or anything that does
//! not begin with a dash.  A letter's value is the rest of its argument
//! (`-n30`) or the next argument (`-n 30`), whatever it looks like.
//!
//! ```no_run
//! # fn main() -> Result<(), r9_cmdlib::MissingValue> {
//! let args: Vec<String> = std::env::args().skip(1).collect();
//! let mut options = ArgParser::new(&args);
//! let mut number = 0u32;
//! let mut verbose = false;
//! while let Some(letter) = options.next_flag() {
//!     match letter {
//!         'n' => number = options.earg()?.parse().unwrap_or(0),
//!         'v' => verbose = true,
//!         // An unknown letter is the tool's to report: its usage line.
//!         other => eprintln!("unknown option -{other}"),
//!     }
//! }
//! for operand in options.operands() {
//!     // …
//!     let _ = operand;
//! }
//! # let _ = (number, verbose);
//! # Ok(())
//! # }
//! ```
//!
//! The C quirks are kept where a program could rely on them: a value
//! may begin with a dash (`-n -x` gives `n` the value `-x`), `--` after
//! a letter that takes a value is that value, and a letter late in a
//! cluster still takes the next argument (`-ab x` gives `b` the value
//! `x`).  What the C cannot say, this does: a letter with no value left
//! is [`MissingValue`] from [`ArgParser::earg`], where `EARGF(x)` would
//! call the tool's usage and abort.

use std::ffi::OsString;
use std::fmt;

/// What `EARGF(x)` hands `x`: an option letter with no argument left to
/// take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissingValue {
    /// The option letter.
    pub flag: char,
}

impl fmt::Display for MissingValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "option -{} requires an argument", self.flag)
    }
}

impl std::error::Error for MissingValue {}

/// The option letters of a command line, in the order `ARGBEGIN` visits
/// them.
///
/// `new` takes the arguments WITHOUT the program's name (the `argv++` of
/// `ARGBEGIN`).
#[derive(Debug, Clone)]
pub struct ArgParser<'a> {
    /// The command line.
    args: &'a [String],
    /// The next argument to look at: the one the options end at is the
    /// first operand.
    next: usize,
    /// The letters not yet visited of the argument being read (`_args`);
    /// empty once that letter's value took the argument — or the rest of
    /// it — and once the letters run out.
    rest: &'a str,
    /// The letter last read, for [`ArgParser::earg`] to name when nothing
    /// is left to take; `-?` before any.
    flag: char,
    /// The options are over (`ARGEND` was reached): no letter after them
    /// is one, whatever it looks like.
    done: bool,
}

impl<'a> ArgParser<'a> {
    /// The command line `args`, its program name left off.
    pub fn new(args: &'a [String]) -> Self {
        Self { args, next: 0, rest: "", flag: '?', done: false }
    }

    /// The next option letter (`ARGBEGIN`'s switch, `ARGC()`), or `None`
    /// at `ARGEND` — and at every call after it.
    pub fn next_flag(&mut self) -> Option<char> {
        loop {
            // The argument being read has a letter left.
            if let Some(letter) = self.rest.chars().next() {
                self.rest = &self.rest[letter.len_utf8()..];
                self.flag = letter;
                return Some(letter);
            }
            if self.done {
                return None;
            }
            // The next argument is a cluster — or the end of the options,
            // at nothing, at `--` (which is not an operand), at a lone `-`
            // or at anything that does not begin with a dash.
            let args = self.args;
            let Some(argument) = args.get(self.next) else {
                self.done = true;
                return None;
            };
            if argument == "--" || argument == "-" || !argument.starts_with('-') {
                if argument == "--" {
                    self.next += 1;
                }
                self.done = true;
                return None;
            }
            self.next += 1;
            self.rest = &argument[1..];
        }
    }

    /// `ARGF`: the reading letter's value — the rest of its argument, or
    /// the next argument — or `None` when neither is there.
    pub fn arg(&mut self) -> Option<&'a str> {
        let attached = self.rest;
        self.rest = "";
        if !attached.is_empty() {
            return Some(attached);
        }
        let next = self.args.get(self.next)?;
        self.next += 1;
        Some(next)
    }

    /// `EARGF`: the reading letter's value — the rest of its argument, or
    /// the next argument — or [`MissingValue`] when neither is there.
    pub fn earg(&mut self) -> Result<&'a str, MissingValue> {
        self.arg().ok_or(MissingValue { flag: self.flag })
    }

    /// What is left once the options end (`ARGEND`): the operands, in
    /// their order.  Read earlier, it is what has not been read yet — the
    /// whole command line before the first letter.
    pub fn operands(&self) -> &'a [String] {
        &self.args[self.next..]
    }
}

/// The byte-clean twin of [`ArgParser`]: the same scanner over an
/// `OsString` command line, for a tool whose operands and values are
/// bytes that need not be UTF-8 (`ls`, `rc`).  The letters are ASCII,
/// as `ARGBEGIN`'s are; [`OsArgParser::arg`] and [`OsArgParser::earg`]
/// answer byte slices, and the operands are the `OsString`s themselves.
///
/// `new` takes the arguments WITHOUT the program's name (the `argv++` of
/// `ARGBEGIN`).
#[derive(Debug, Clone)]
pub struct OsArgParser<'a> {
    /// The command line.
    args: &'a [OsString],
    /// The next argument to look at: the one the options end at is the
    /// first operand.
    next: usize,
    /// The bytes not yet visited of the argument being read, and empty
    /// once that letter's value took the argument — or the rest of it.
    rest: &'a [u8],
    /// The letter last read, for [`OsArgParser::earg`] to name when
    /// nothing is left to take; `-?` before any.
    flag: u8,
    /// The options are over (`ARGEND` was reached).
    done: bool,
}

impl<'a> OsArgParser<'a> {
    /// The command line `args`, its program name left off.
    pub fn new(args: &'a [OsString]) -> Self {
        Self { args, next: 0, rest: b"", flag: b'?', done: false }
    }

    /// The next option letter (`ARGBEGIN`'s switch, `ARGC()`), or `None`
    /// at `ARGEND` — and at every call after it.
    pub fn next_flag(&mut self) -> Option<u8> {
        loop {
            if let Some((&letter, rest)) = self.rest.split_first() {
                self.rest = rest;
                self.flag = letter;
                return Some(letter);
            }
            if self.done {
                return None;
            }
            let Some(argument) = self.args.get(self.next) else {
                self.done = true;
                return None;
            };
            let bytes = argument.as_encoded_bytes();
            if bytes == b"--" {
                // The double dash ends the options and is not an operand.
                self.next += 1;
                self.done = true;
                return None;
            }
            if bytes == b"-" || !bytes.starts_with(b"-") {
                self.done = true;
                return None;
            }
            self.next += 1;
            self.rest = &bytes[1..];
        }
    }

    /// `ARGF`: the reading letter's value — the rest of its argument, or
    /// the next argument — or `None` when neither is there.
    pub fn arg(&mut self) -> Option<&'a [u8]> {
        let attached = self.rest;
        self.rest = b"";
        if !attached.is_empty() {
            return Some(attached);
        }
        let next = self.args.get(self.next)?;
        self.next += 1;
        Some(next.as_encoded_bytes())
    }

    /// `EARGF`: the reading letter's value — the rest of its argument, or
    /// the next argument — or [`MissingValue`] when neither is there.
    pub fn earg(&mut self) -> Result<&'a [u8], MissingValue> {
        self.arg().ok_or(MissingValue { flag: self.flag as char })
    }

    /// What is left once the options end (`ARGEND`): the operands, in
    /// their order.
    pub fn operands(&self) -> &'a [OsString] {
        &self.args[self.next..]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    fn letters(args: &[&str]) -> Vec<char> {
        let args = owned(args);
        let mut parser = ArgParser::new(&args);
        let mut out = Vec::new();
        while let Some(letter) = parser.next_flag() {
            out.push(letter);
        }
        assert!(parser.next_flag().is_none(), "the end stays the end");
        out
    }

    /// The letters before the last one of a cluster, each a flag of its
    /// own; the last one takes its value from the next argument.
    fn flags_then_value(args: &[&str]) -> (Vec<char>, Result<String, MissingValue>) {
        let args = owned(args);
        let mut parser = ArgParser::new(&args);
        let mut out = Vec::new();
        let value = loop {
            let Some(letter) = parser.next_flag() else { break Ok(String::new()) };
            if parser.rest.is_empty() {
                break parser.earg().map(str::to_string);
            }
            out.push(letter);
        };
        (out, value)
    }

    /// A cluster is its letters, in the order they are written, across
    /// arguments.
    #[test]
    fn a_cluster_is_its_letters_in_order() {
        assert_eq!(letters(&["-abc"]), ['a', 'b', 'c']);
        assert_eq!(letters(&["-a", "-bc", "-d"]), ['a', 'b', 'c', 'd']);
        assert_eq!(letters(&["-a", "--", "-bc"]), ['a']);
    }

    /// A letter's value is the rest of its argument, or the next one.
    #[test]
    fn a_value_is_attached_or_the_next_argument() {
        let args = owned(&["-n30", "-o", "out", "-vw"]);
        let mut parser = ArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some('n'));
        assert_eq!(parser.earg().unwrap(), "30");
        assert_eq!(parser.next_flag(), Some('o'));
        assert_eq!(parser.arg().unwrap(), "out");
        assert_eq!(parser.next_flag(), Some('v'));
        assert_eq!(parser.next_flag(), Some('w'));
        assert!(parser.operands().is_empty(), "a value is not an operand");
    }

    /// A letter late in a cluster takes the next argument.
    #[test]
    fn a_letter_late_in_a_cluster_takes_the_next_argument() {
        assert_eq!(flags_then_value(&["-ab", "x"]), (vec!['a'], Ok("x".to_string())));
        assert_eq!(flags_then_value(&["-ab"]), (vec!['a'], Err(MissingValue { flag: 'b' })));
        assert_eq!(flags_then_value(&["-ab", "-x"]), (vec!['a'], Ok("-x".to_string())));
    }

    /// `EARGF` takes the next argument whatever it looks like.
    #[test]
    fn a_value_may_look_like_an_option() {
        let args = owned(&["-n", "-x"]);
        let mut parser = ArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some('n'));
        assert_eq!(parser.earg().unwrap(), "-x");
        assert_eq!(parser.next_flag(), None, "`-x` was the value, not an option");
        assert!(parser.operands().is_empty());
    }

    /// Even the double dash.
    #[test]
    fn the_double_dash_after_a_letter_is_its_value() {
        let args = owned(&["-n", "--", "x"]);
        let mut parser = ArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some('n'));
        assert_eq!(parser.earg().unwrap(), "--");
        assert_eq!(parser.next_flag(), None);
        assert_eq!(parser.operands(), ["x".to_string()].as_slice());
    }

    /// `EARGF` with no value left is the usage call, naming the letter.
    #[test]
    fn a_letter_with_no_value_is_an_error_naming_it() {
        let args = owned(&["-n"]);
        let mut parser = ArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some('n'));
        let missing = parser.earg().expect_err("nothing is left");
        assert_eq!(missing, MissingValue { flag: 'n' });
        assert_eq!(missing.to_string(), "option -n requires an argument");

        let args = owned(&["-ab"]);
        let mut parser = ArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some('a'));
        assert_eq!(parser.next_flag(), Some('b'));
        assert_eq!(parser.earg(), Err(MissingValue { flag: 'b' }));
    }

    /// `ARGF` is `EARGF` without the usage call.
    #[test]
    fn arg_is_earg_without_the_error() {
        let args = owned(&["-v"]);
        let mut parser = ArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some('v'));
        assert_eq!(parser.arg(), None);

        let args = owned(&["-o", "f"]);
        let mut parser = ArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some('o'));
        assert_eq!(parser.arg(), Some("f"));
    }

    /// Options end after `--`, which is not an operand.
    #[test]
    fn the_double_dash_ends_the_options_and_is_not_an_operand() {
        let args = owned(&["-a", "--", "-b", "c"]);
        let mut parser = ArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some('a'));
        assert_eq!(parser.next_flag(), None);
        assert_eq!(parser.operands(), ["-b".to_string(), "c".to_string()].as_slice());
        assert_eq!(letters(&["--", "-b"]), [], "a leading `--` ends them at once");
    }

    /// The end is for good: nothing read after it is a letter, however it
    /// is spelled.
    #[test]
    fn the_end_is_for_good() {
        let args = owned(&["--", "-bc"]);
        let mut parser = ArgParser::new(&args);
        assert!(parser.next_flag().is_none());
        assert!(parser.next_flag().is_none(), "a cluster after `--` is an operand");
        assert_eq!(parser.operands(), ["-bc".to_string()].as_slice());

        let args = owned(&["file", "-bc"]);
        let mut parser = ArgParser::new(&args);
        assert!(parser.next_flag().is_none());
        assert!(parser.next_flag().is_none(), "a cluster after an operand is an operand");
    }

    /// … before a lone `-`, which is an operand.
    #[test]
    fn a_lone_dash_is_an_operand_and_ends_the_options() {
        let args = owned(&["-", "-a"]);
        let mut parser = ArgParser::new(&args);
        assert!(parser.next_flag().is_none());
        assert!(parser.next_flag().is_none());
        assert_eq!(parser.operands(), ["-".to_string(), "-a".to_string()].as_slice());
    }

    /// … and before an argument that does not begin with a dash.
    #[test]
    fn an_operand_ends_the_options() {
        let args = owned(&["file", "-a"]);
        let mut parser = ArgParser::new(&args);
        assert!(parser.next_flag().is_none());
        assert_eq!(parser.operands(), ["file".to_string(), "-a".to_string()].as_slice());
    }

    /// An empty command line has no letter and no operand.
    #[test]
    fn no_arguments_is_no_letter_and_no_operand() {
        let args = owned(&[]);
        assert!(ArgParser::new(&args).next_flag().is_none());
        assert!(ArgParser::new(&args).operands().is_empty());
    }

    /// The letters are runes, as `chartorune` reads them.
    #[test]
    fn a_letter_may_be_any_rune() {
        assert_eq!(letters(&["-é"]), ['é']);
        let args = owned(&["-néc"]);
        let mut parser = ArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some('n'));
        assert_eq!(parser.earg().unwrap(), "éc");
    }

    /// The operands are known before the end, and the end leaves them.
    #[test]
    fn the_operands_are_what_the_end_leaves() {
        let args = owned(&["-ab", "x", "y", "-z"]);
        let mut parser = ArgParser::new(&args);
        assert_eq!(
            parser.operands(),
            ["-ab".to_string(), "x".to_string(), "y".to_string(), "-z".to_string()].as_slice()
        );
        assert_eq!(parser.next_flag(), Some('a'));
        assert_eq!(parser.next_flag(), Some('b'));
        assert_eq!(parser.earg().unwrap(), "x");
        assert_eq!(parser.next_flag(), None);
        assert_eq!(parser.operands(), ["y".to_string(), "-z".to_string()].as_slice());
    }
}

/// The same pins for the byte-clean twin: every `ARGBEGIN` quirk, plus
/// the bytes a `String` line cannot hold.
#[cfg(test)]
mod os_tests {
    use super::*;

    fn owned(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    fn letters(args: &[&str]) -> Vec<u8> {
        let args = owned(args);
        let mut parser = OsArgParser::new(&args);
        let mut out = Vec::new();
        while let Some(letter) = parser.next_flag() {
            out.push(letter);
        }
        assert!(parser.next_flag().is_none(), "the end stays the end");
        out
    }

    fn flags_then_value(args: &[&str]) -> (Vec<u8>, Result<Vec<u8>, MissingValue>) {
        let args = owned(args);
        let mut parser = OsArgParser::new(&args);
        let mut out = Vec::new();
        let value = loop {
            let Some(letter) = parser.next_flag() else { break Ok(Vec::new()) };
            if parser.rest.is_empty() {
                break parser.earg().map(<[u8]>::to_vec);
            }
            out.push(letter);
        };
        (out, value)
    }

    /// A cluster is its letters, in order, across arguments; trailing
    /// letters are letters even when the value is missing.
    #[test]
    fn a_cluster_is_its_letters_in_order() {
        assert_eq!(letters(&["-abc"]), b"abc");
        assert_eq!(letters(&["-a", "-bc", "-d"]), b"abcd");
        assert_eq!(letters(&["-a", "--", "-bc"]), b"a");
    }

    /// A value is the rest of its argument, or the next one.
    #[test]
    fn a_value_is_attached_or_the_next_argument() {
        let args = owned(&["-n30", "-o", "out", "-vw"]);
        let mut parser = OsArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some(b'n'));
        assert_eq!(parser.earg().unwrap(), b"30");
        assert_eq!(parser.next_flag(), Some(b'o'));
        assert_eq!(parser.arg().unwrap(), b"out");
        assert_eq!(parser.next_flag(), Some(b'v'));
        assert_eq!(parser.next_flag(), Some(b'w'));
        assert!(parser.operands().is_empty(), "a value is not an operand");
    }

    /// A letter late in a cluster takes the next argument, whatever it
    /// looks like.
    #[test]
    fn a_letter_late_in_a_cluster_takes_the_next_argument() {
        assert_eq!(flags_then_value(&["-ab", "x"]), (b"a".to_vec(), Ok(b"x".to_vec())));
        assert_eq!(
            flags_then_value(&["-ab"]),
            (b"a".to_vec(), Err(MissingValue { flag: 'b' }))
        );
        assert_eq!(flags_then_value(&["-ab", "-x"]), (b"a".to_vec(), Ok(b"-x".to_vec())));
    }

    /// `EARGF` takes the next argument whatever it looks like — even a
    /// double dash.
    #[test]
    fn a_value_may_look_like_an_option() {
        let args = owned(&["-n", "-x"]);
        let mut parser = OsArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some(b'n'));
        assert_eq!(parser.earg().unwrap(), b"-x");
        assert_eq!(parser.next_flag(), None);
        assert!(parser.operands().is_empty());

        let args = owned(&["-n", "--", "x"]);
        let mut parser = OsArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some(b'n'));
        assert_eq!(parser.earg().unwrap(), b"--");
        assert_eq!(parser.next_flag(), None);
        assert_eq!(parser.operands(), [OsString::from("x")].as_slice());
    }

    /// `EARGF` with no value left names the letter.
    #[test]
    fn a_letter_with_no_value_is_an_error_naming_it() {
        let args = owned(&["-n"]);
        let mut parser = OsArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some(b'n'));
        let missing = parser.earg().expect_err("nothing is left");
        assert_eq!(missing, MissingValue { flag: 'n' });

        let args = owned(&["-ab"]);
        let mut parser = OsArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some(b'a'));
        assert_eq!(parser.next_flag(), Some(b'b'));
        assert_eq!(parser.earg(), Err(MissingValue { flag: 'b' }));
    }

    /// Options end after `--`, which is not an operand; a lone `-` is an
    /// operand and ends them.
    #[test]
    fn the_end_is_the_double_dash_or_an_operand() {
        let args = owned(&["-a", "--", "-b", "c"]);
        let mut parser = OsArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some(b'a'));
        assert_eq!(parser.next_flag(), None);
        assert_eq!(
            parser.operands(),
            [OsString::from("-b"), OsString::from("c")].as_slice()
        );
        assert_eq!(letters(&["--", "-b"]), b"", "a leading `--` ends them at once");

        let args = owned(&["-", "-a"]);
        let mut parser = OsArgParser::new(&args);
        assert!(parser.next_flag().is_none());
        assert_eq!(
            parser.operands(),
            [OsString::from("-"), OsString::from("-a")].as_slice()
        );

        let args = owned(&["file", "-a"]);
        let mut parser = OsArgParser::new(&args);
        assert!(parser.next_flag().is_none());
        assert_eq!(
            parser.operands(),
            [OsString::from("file"), OsString::from("-a")].as_slice()
        );
    }

    /// An empty command line has no letter and no operand.
    #[test]
    fn no_arguments_is_no_letter_and_no_operand() {
        let args = owned(&[]);
        assert!(OsArgParser::new(&args).next_flag().is_none());
        assert!(OsArgParser::new(&args).operands().is_empty());
    }

    /// The letters are bytes: a non-ASCII byte is one letter, as it is to
    /// `ARGBEGIN`, and a value may be any bytes at all.
    #[test]
    fn a_letter_and_a_value_may_be_any_byte() {
        use std::os::unix::ffi::OsStringExt;

        let args = vec![OsString::from_vec(b"-v\xff".to_vec())];
        let mut parser = OsArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some(b'v'));
        assert_eq!(parser.next_flag(), Some(0xff));

        let args = vec![OsString::from_vec(b"-n\xff\xfe".to_vec())];
        let mut parser = OsArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some(b'n'));
        assert_eq!(parser.earg().unwrap(), b"\xff\xfe");

        let args = vec![
            OsString::from("-v"),
            OsString::from_vec(b"\xff\xfe".to_vec()),
        ];
        let mut parser = OsArgParser::new(&args);
        assert_eq!(parser.next_flag(), Some(b'v'));
        assert_eq!(parser.next_flag(), None);
        assert_eq!(parser.operands()[0].as_encoded_bytes(), b"\xff\xfe");
    }

    /// The operands are known before the end, and the end leaves them.
    #[test]
    fn the_operands_are_what_the_end_leaves() {
        let args = owned(&["-ab", "x", "y", "-z"]);
        let mut parser = OsArgParser::new(&args);
        assert_eq!(parser.operands().len(), 4);
        assert_eq!(parser.next_flag(), Some(b'a'));
        assert_eq!(parser.next_flag(), Some(b'b'));
        assert_eq!(parser.earg().unwrap(), b"x");
        assert_eq!(parser.next_flag(), None);
        assert_eq!(
            parser.operands(),
            [OsString::from("y"), OsString::from("-z")].as_slice()
        );
    }
}
