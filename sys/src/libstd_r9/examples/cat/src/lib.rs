//! `cat`'s core — Plan 9's catenate (`cat(1)`; Harvey's
//! `sys/src/cmd/cat.c` is the C it replaces), in the pure-core shape:
//! ordinary `std` over the readers and the writer it is handed, and
//! nothing of the process's own read here.  `src/main.rs` is the shell
//! that gives it the arguments, the standard input, the files and the
//! two output streams; the host's unit tests below give it in-memory
//! ones (`cargo xtask test-user`), and `cargo xtask std` builds the same
//! code for r9.
//!
//! The donor's behaviour, rule for rule:
//!
//! * with no operands, the standard input is copied and its label is
//!   `<stdin>`;
//! * otherwise each operand is opened in order and copied;
//! * the copy loop's buffer is 16 KiB, and each read's bytes are written
//!   with `write_all` — a short write is retried, a failed one is the
//!   `write error copying` message;
//! * an open failure is `can't open`, a read failure `error reading`, a
//!   write failure `write error copying`, each `NAME: ERRSTR` as the
//!   donor's `sysfatal` spells it;
//! * the status is that message; the shell hands it to
//!   `std::os::r9::exit`, which is why the core's error type is the
//!   message itself;
//! * `-` is a file name like any other: Plan 9's `cat` has no stdin
//!   alias and no option parsing at all.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, Read, Write};

/// The donor's buffer: `char buf[16*1024]`.
pub const BUFFER: usize = 16 * 1024;

/// The label the donor gives the standard input when no operand names
/// one (`cat(0, "<stdin>")`).
pub const STDIN: &str = "<stdin>";

/// Why [`run`] stopped: the donor's `sysfatal` message, which is also the
/// process's status (`exits(buf)`), so it is kept as bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    text: Vec<u8>,
}

impl Message {
    /// The message as the status the shell exits with.
    pub fn as_bytes(&self) -> &[u8] {
        &self.text
    }

    /// The message, for a shell that says it.
    pub fn into_bytes(self) -> Vec<u8> {
        self.text
    }
}

impl fmt::Display for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&String::from_utf8_lossy(&self.text))
    }
}

impl std::error::Error for Message {}

/// The error the donor's `sysfatal("PREFIX %s: %r", name)` builds: the
/// prefix, the name as its bytes, and the stream's own words.
fn message(prefix: &str, name: &OsStr, error: &io::Error) -> Message {
    let mut text = Vec::with_capacity(prefix.len() + name.len() + 2 + 32);
    text.extend_from_slice(prefix.as_bytes());
    text.extend_from_slice(name.as_encoded_bytes());
    text.extend_from_slice(b": ");
    text.extend_from_slice(error.to_string().as_bytes());
    Message { text }
}

/// Where the named files come from: the shell's part, handed in — the
/// core opens nothing.
pub trait Files {
    /// The file `name` names, to be read.
    fn open(&mut self, name: &OsStr) -> io::Result<Box<dyn Read>>;
}

/// Copy one reader to the writer, the donor's loop: a 16 KiB buffer, each
/// read's bytes written whole, the first failure the donor's message.
fn copy(name: &OsStr, input: &mut dyn Read, out: &mut dyn Write) -> Result<(), Message> {
    let mut buffer = [0u8; BUFFER];
    loop {
        let read = match input.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(error) => return Err(message("error reading ", name, &error)),
        };
        if let Err(error) = out.write_all(&buffer[..read]) {
            return Err(message("write error copying ", name, &error));
        }
    }
}

/// `cat` over a command line (its program's name left off): the operands'
/// files through `files`, or `input` when there is none.  The first
/// failure is the donor's `sysfatal` — the core stops there, as the
/// donor does.
pub fn run<R: Read, F: Files, W: Write>(
    args: &[OsString],
    mut input: R,
    files: &mut F,
    out: &mut W,
) -> Result<(), Message> {
    if args.is_empty() {
        return copy(OsStr::new(STDIN), &mut input, out);
    }
    for name in args {
        let mut file =
            files.open(name).map_err(|error| message("can't open ", name, &error))?;
        copy(name, &mut *file, out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn args(names: &[&str]) -> Vec<OsString> {
        names.iter().map(OsString::from).collect()
    }

    /// In-memory files and a record of every name the core opened.
    #[derive(Default)]
    struct Memory {
        bytes: HashMap<String, &'static [u8]>,
        breaks: HashMap<String, &'static [u8]>,
        opened: Vec<String>,
    }

    impl Files for Memory {
        fn open(&mut self, name: &OsStr) -> io::Result<Box<dyn Read>> {
            let key = name.to_string_lossy().into_owned();
            self.opened.push(key.clone());
            if let Some(bytes) = self.breaks.get(&key) {
                return Ok(Box::new(BreakAfter { bytes, given: false }));
            }
            match self.bytes.get(&key) {
                Some(bytes) => Ok(Box::new(io::Cursor::new(bytes.to_vec()))),
                None => Err(io::Error::new(io::ErrorKind::NotFound, "no such file")),
            }
        }
    }

    /// A reader that gives its bytes once, then fails.
    struct BreakAfter {
        bytes: &'static [u8],
        given: bool,
    }

    impl Read for BreakAfter {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.given {
                return Err(io::Error::other("broke"));
            }
            self.given = true;
            let n = self.bytes.len().min(out.len());
            out[..n].copy_from_slice(&self.bytes[..n]);
            Ok(n)
        }
    }

    /// A writer that is shut.
    struct Shut;

    impl Write for Shut {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("shut"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn call(
        names: &[&str],
        input: &'static [u8],
        mut files: Memory,
    ) -> (Result<(), Message>, Vec<u8>, Vec<String>) {
        let mut out = Vec::new();
        let result = run(&args(names), input, &mut files, &mut out);
        (result, out, files.opened)
    }

    /// One file is copied byte for byte, NULs and 0xff included.
    #[test]
    fn one_file_is_copied_byte_for_byte() {
        let data: &'static [u8] = b"a\0b\xffc\n";
        let mut files = Memory::default();
        files.bytes.insert("f".into(), data);
        let (result, out, opened) = call(&["f"], b"", files);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, data);
        assert_eq!(opened, ["f"]);
    }

    /// Two files are copied in the order of the command line.
    #[test]
    fn two_files_are_concatenated_in_order() {
        let mut files = Memory::default();
        files.bytes.insert("one".into(), b"1\n");
        files.bytes.insert("two".into(), b"2\n");
        let (result, out, opened) = call(&["two", "one"], b"", files);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, b"2\n1\n");
        assert_eq!(opened, ["two", "one"]);
    }

    /// No operands: the standard input is copied and nothing is opened.
    #[test]
    fn no_operands_read_the_standard_input() {
        let (result, out, opened) = call(&[], b"in\n", Memory::default());
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, b"in\n");
        assert!(opened.is_empty());
    }

    /// A literal `-` is a file name: it is opened like any other, and its
    /// failure is the donor's `can't open` message.
    #[test]
    fn a_literal_dash_is_a_file_name() {
        let (result, out, opened) = call(&["-"], b"stdin\n", Memory::default());
        let error = result.expect_err("no file is named -");
        assert_eq!(error.as_bytes(), b"can't open -: no such file");
        assert!(out.is_empty());
        assert_eq!(opened, ["-"]);
    }

    /// An open error carries the operand's name in the donor's words.
    #[test]
    fn an_open_error_carries_its_name() {
        let (result, _, _) = call(&["gone"], b"", Memory::default());
        let error = result.expect_err("the file does not exist");
        assert_eq!(error.to_string(), "can't open gone: no such file");
    }

    /// A reader that fails mid-file is `error reading`, and the bytes
    /// before the failure are already written.
    #[test]
    fn a_reader_that_fails_mid_file_says_error_reading() {
        let mut files = Memory::default();
        files.breaks.insert("f".into(), b"part");
        let (result, out, _) = call(&["f"], b"", files);
        let error = result.expect_err("the reader breaks");
        assert_eq!(error.to_string(), "error reading f: broke");
        assert_eq!(out, b"part");
    }

    /// A writer whose write fails says `write error copying` — never a
    /// silent success.
    #[test]
    fn a_writer_whose_write_fails_says_write_error_copying() {
        let mut files = Memory::default();
        files.bytes.insert("f".into(), b"data");
        let mut out = Shut;
        let error = run(&args(&["f"]), b"".as_slice(), &mut files, &mut out)
            .expect_err("the writer is shut");
        assert_eq!(error.to_string(), "write error copying f: shut");
    }

    /// A file with no trailing newline is copied whole.
    #[test]
    fn a_file_with_no_trailing_newline_is_copied_whole() {
        let mut files = Memory::default();
        files.bytes.insert("f".into(), b"no newline");
        let (result, out, _) = call(&["f"], b"", files);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, b"no newline");
    }

    /// The copy loop asks for the donor's 16 KiB a read.
    #[test]
    fn the_copy_loop_uses_the_donor_s_sixteen_kib_buffer() {
        struct Probe {
            sizes: Vec<usize>,
            left: usize,
        }

        impl Read for Probe {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                self.sizes.push(out.len());
                if self.left == 0 {
                    return Ok(0);
                }
                self.left -= 1;
                out[0] = b'x';
                Ok(1)
            }
        }

        assert_eq!(BUFFER, 16 * 1024);
        let mut probe = Probe { sizes: Vec::new(), left: 3 };
        let mut files = Memory::default();
        let mut out = Vec::new();
        run(&args(&[]), &mut probe, &mut files, &mut out).expect("in memory");
        assert_eq!(probe.sizes, [BUFFER, BUFFER, BUFFER, BUFFER]);
        assert_eq!(out, b"xxx");
    }

    /// A file larger than the buffer is copied whole: a full buffer is
    /// written before the next read, and a short read is not the end.
    #[test]
    fn a_file_larger_than_the_buffer_is_copied_whole() {
        let data: Vec<u8> = (0..BUFFER + 7).map(|i| (i % 251) as u8).collect();
        let leaked: &'static [u8] = Box::leak(data.clone().into_boxed_slice());
        let mut files = Memory::default();
        files.bytes.insert("big".into(), leaked);
        let (result, out, _) = call(&["big"], b"", files);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, data);
    }
}
