//! `std::io`: pipes (plan 09-11), the console as the gate gave it, and the
//! adapters every platform compiles — over r9's own two.

use std::fs;
use std::io::{
    self, BufRead, BufReader, BufWriter, Cursor, IsTerminal, Read, Seek, SeekFrom, Write,
};
use std::thread;

use crate::support;

/// A pipe carries bytes one way, and its writer's end closed is its
/// reader's end of file.
#[test]
fn a_pipe_carries_bytes_one_way_and_its_writer_s_end_is_the_reader_s() {
    let (mut reader, mut writer) = io::pipe().unwrap();
    writer.write_all(b"through a pipe").unwrap();
    drop(writer);
    let mut said = String::new();
    reader.read_to_string(&mut said).unwrap();
    assert_eq!(said, "through a pipe");
}

/// A write to a pipe whose reader is gone is a broken pipe, in the kind.
#[test]
fn a_write_to_a_pipe_whose_reader_is_gone_is_a_broken_pipe() {
    let (reader, mut writer) = io::pipe().unwrap();
    drop(reader);
    let err = writer.write_all(b"x").unwrap_err();
    println!("a write to a pipe with no reader: {err} (kind {:?})", err.kind());
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe, "{err}");
}

/// A pipe holds less than this write: it goes through as its reader reads,
/// and every byte arrives.
#[test]
fn a_pipe_s_write_larger_than_its_buffer_waits_for_its_reader() {
    let (mut reader, mut writer) = io::pipe().unwrap();
    let bytes: Vec<u8> = (0..256 * 1024u32).map(|n| n as u8).collect();
    let through = thread::spawn(move || {
        let mut got = Vec::new();
        reader.read_to_end(&mut got).unwrap();
        got
    });
    writer.write_all(&bytes).unwrap();
    drop(writer);
    assert_eq!(through.join().unwrap(), bytes);
}

/// A buffered writer's lines reach the file at its flush — a hundred of
/// them, less than its buffer — and a buffered reader reads them back.
#[test]
fn a_buf_writer_and_a_buf_reader_round_trip_a_file() {
    let scratch = support::scratch("buf");
    let file = scratch.join("lines");
    {
        let mut out = BufWriter::new(fs::File::create(&file).unwrap());
        for n in 0..100 {
            writeln!(out, "line {n}").unwrap();
        }
        assert_eq!(
            fs::metadata(&file).unwrap().len(),
            0,
            "a buffered writer wrote before its flush"
        );
        out.flush().unwrap();
    }
    let in_ = BufReader::new(fs::File::open(&file).unwrap());
    assert_eq!(in_.lines().count(), 100);
    let mut first = String::new();
    let mut in_ = BufReader::new(fs::File::open(&file).unwrap());
    in_.read_line(&mut first).unwrap();
    assert_eq!(first, "line 0\n");
}

/// `io::copy` carries a reader to a writer and says how much.
#[test]
fn copy_carries_a_reader_to_a_writer_and_says_how_much() {
    let bytes: Vec<u8> = (0..100u32 * 1024).map(|n| n as u8).collect();
    let mut out = Vec::new();
    let carried = io::copy(&mut Cursor::new(&bytes[..]), &mut out).unwrap();
    assert_eq!((carried as usize, out), (bytes.len(), bytes));
}

/// `Cursor`, `Take` and `Chain` are the adapters upstream compiles: a
/// cursor keeps its position, a take stops at its count, a chain reads
/// one after the other.
#[test]
fn a_cursor_a_take_and_a_chain_are_the_adapters_upstream_compiles() {
    let mut cursor = Cursor::new(&b"abcdef"[..]);
    let mut got = String::new();
    cursor.read_to_string(&mut got).unwrap();
    assert_eq!((got.as_str(), cursor.position()), ("abcdef", 6));
    assert_eq!(cursor.seek(SeekFrom::Start(3)).unwrap(), 3);

    let mut taken = Cursor::new(&b"abcdef"[..]).take(4);
    let mut got = [0u8; 4];
    taken.read_exact(&mut got).unwrap();
    assert_eq!(&got, b"abcd");

    let mut chain = Cursor::new(&b"ab"[..]).chain(Cursor::new(&b"cd"[..]));
    let mut got = String::new();
    chain.read_to_string(&mut got).unwrap();
    assert_eq!(got, "abcd");

    let mut beyond = (&b"ab"[..]).take(3);
    let err = beyond.read_exact(&mut [0u8; 3]).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof, "{err}");
}

/// Formatting reaches a file, and a file's flush is nothing left unsaid.
#[test]
fn formatting_reaches_a_file() {
    let scratch = support::scratch("fmt");
    let file = scratch.join("f");
    {
        let mut out = io::BufWriter::new(fs::File::create(&file).unwrap());
        write!(out, "{:>6}|{:<4}|{:x}", 42, "r9", 255).unwrap();
        out.flush().unwrap();
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), "    42|r9  |ff");
}

/// `IsTerminal`: a file is not the console.  The standard streams of a
/// test's process are whatever libtest gave them — its output and error
/// as pipes it reads (the console under `--nocapture`), its input the
/// gate's console — and are asked, not asserted.
#[test]
fn is_terminal_is_false_of_a_file() {
    let scratch = support::scratch("terminal");
    let file = fs::File::create(scratch.join("f")).unwrap();
    assert!(!file.is_terminal());
    println!(
        "the standard streams are terminals: in {}, out {}, err {}",
        io::stdin().is_terminal(),
        io::stdout().is_terminal(),
        io::stderr().is_terminal()
    );
}

/// A write through the locked standard streams goes to the harness's pipe
/// and comes back whole when the test fails or says `--nocapture`.
#[test]
fn the_standard_streams_write_and_flush() {
    io::stdout().lock().write_all(b"the suite's standard output\n").unwrap();
    io::stdout().lock().flush().unwrap();
    io::stderr().lock().write_all(b"the suite's standard error\n").unwrap();
    io::stderr().lock().flush().unwrap();
}
