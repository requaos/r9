//! `echo`'s core — Plan 9's echo (`echo(1)`; Harvey's `sys/src/cmd/echo.c`
//! is the C it replaces), in the pure-core shape: ordinary `std` over the
//! arguments and the writer it is handed, and nothing of the process's own
//! read here.  `src/main.rs` is the shell that gives it the command line
//! and the standard output; the host's unit tests below give it in-memory
//! writers (`cargo xtask test-user`), and `cargo xtask std` builds the same
//! code for r9.
//!
//! The donor's behaviour, rule for rule:
//!
//! * only `argv[1]` is a flag, and only when it is exactly `-n`: a second
//!   `-n` is an operand (`echo -n -n` prints `-n`), and `--` is an
//!   operand;
//! * the operands are joined with one blank and the line ends in a newline
//!   unless `-n`;
//! * the line is one byte buffer written with `write_all` and flushed once,
//!   so `echo -n` survives the exit: r9's stdout is a line buffer and the
//!   runtime's cleanup is empty (Phase 11's Pitfall 1);
//! * a write or flush failure is returned to the shell, which says
//!   `echo: write error: ERRSTR` and exits with the status `write error`
//!   (the donor's `%r` and `exits("write error")`);
//! * the status is empty on success.

use std::ffi::OsString;
use std::io::{self, Write};

/// The donor's one flag word: `strcmp(argv[1], "-n") == 0`.
pub const NFLAG: &[u8] = b"-n";

/// `echo` over a command line (its program's name left off): build the
/// donor's one buffer and write it whole, then flush.  The core owns no
/// message and no status — the shell spells `write error` and exits with
/// it; here the stream's own error is returned.
pub fn run<W: Write>(args: &[OsString], out: &mut W) -> io::Result<()> {
    let nflag = args.first().is_some_and(|arg| arg.as_encoded_bytes() == NFLAG);
    let operands = if nflag { &args[1..] } else { args };
    let mut line = Vec::new();
    for (i, operand) in operands.iter().enumerate() {
        if i > 0 {
            line.push(b' ');
        }
        line.extend_from_slice(operand.as_encoded_bytes());
    }
    if !nflag {
        line.push(b'\n');
    }
    out.write_all(&line)?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    fn args(words: &[&[u8]]) -> Vec<OsString> {
        words.iter().map(|word| OsString::from_vec(word.to_vec())).collect()
    }

    fn line(words: &[&[u8]]) -> (io::Result<()>, Vec<u8>) {
        let mut out = Vec::new();
        (run(&args(words), &mut out), out)
    }

    /// A writer that records every write call and every flush.
    #[derive(Default)]
    struct Record {
        bytes: Vec<u8>,
        writes: usize,
        flushes: usize,
    }

    impl Write for Record {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.writes += 1;
            self.bytes.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }

    /// A writer whose write fails.
    struct ShutWrite;

    impl Write for ShutWrite {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("shut"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A writer that takes the bytes but fails the flush — the line-buffer
    /// hazard itself.
    struct ShutFlush;

    impl Write for ShutFlush {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("shut"))
        }
    }

    /// `echo -n`: an empty line, written nowhere and flushed once.
    #[test]
    fn echo_n_prints_nothing() {
        let mut out = Record::default();
        run(&args(&[b"-n"]), &mut out).expect("the stream is open");
        assert_eq!(out.bytes, b"");
        assert_eq!(out.writes, 0, "an empty line is not a write");
        assert_eq!(out.flushes, 1, "the line buffer is flushed even when empty");
    }

    /// Only the first argument can be the flag: a second `-n` is an
    /// operand (printed without the newline the first `-n` suppressed),
    /// and so is one after a word.
    #[test]
    fn only_the_first_argument_is_the_flag() {
        let (result, out) = line(&[b"-n", b"-n"]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, b"-n");

        let (result, out) = line(&[b"a", b"-n"]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, b"a -n\n");
    }

    /// `-n` suppresses the newline after every operand.
    #[test]
    fn the_flag_suppresses_the_newline() {
        let (result, out) = line(&[b"-n", b"a", b"b"]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, b"a b");
    }

    /// `--` is an operand: echo has no long options and no `--` rule.
    #[test]
    fn a_double_dash_is_an_operand() {
        let (result, out) = line(&[b"--"]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, b"--\n");
    }

    /// No operands: one newline.
    #[test]
    fn no_operands_print_a_newline() {
        let (result, out) = line(&[]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, b"\n");
    }

    /// The operands are joined by one blank; an empty operand still takes
    /// its separator, as the donor's `if(i < argc-1)` does.
    #[test]
    fn operands_are_joined_by_one_blank() {
        let (result, out) = line(&[b"a", b"b"]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, b"a b\n");

        let (result, out) = line(&[b"a", b"b", b""]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, b"a b \n");
    }

    /// A blank inside an operand is kept, not split.
    #[test]
    fn operands_with_blanks_are_kept_whole() {
        let (result, out) = line(&[b"one two", b"three"]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, b"one two three\n");
    }

    /// Operands are bytes, not UTF-8: an invalid sequence rides through.
    #[test]
    fn operands_are_bytes_not_utf8() {
        let (result, out) = line(&[b"a\xffb", b"\x80"]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(out, b"a\xffb \x80\n");
    }

    /// The whole line is one write: one buffer, written whole, then one
    /// flush.
    #[test]
    fn the_whole_line_is_one_write() {
        let mut out = Record::default();
        run(&args(&[b"a", b"b"]), &mut out).expect("the stream is open");
        assert_eq!(out.bytes, b"a b\n");
        assert_eq!(out.writes, 1, "the line reaches the stream in one write");
        assert_eq!(out.flushes, 1);
    }

    /// A write failure is the shell's `write error`.
    #[test]
    fn a_write_failure_is_returned() {
        let error = run(&args(&[b"a"]), &mut ShutWrite).expect_err("the writer is shut");
        assert_eq!(error.to_string(), "shut");
    }

    /// A flush failure is returned too: a line the buffer never delivered
    /// is the donor's write error, not a success.
    #[test]
    fn a_flush_failure_is_returned() {
        let error = run(&args(&[b"-n", b"a"]), &mut ShutFlush).expect_err("the flush is shut");
        assert_eq!(error.to_string(), "shut");
    }
}
