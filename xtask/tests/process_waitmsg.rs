//! The r9 process backend's wait message, read on the host (plan 09-11,
//! STD-05).
//!
//! `waitmsg.rs` is compiled into `std` for r9 only, where its one consumer
//! turns what `await(2)` wrote into an `ExitStatus` — and a message read
//! wrong there is a child's exit reported as another's, or a note it died
//! of reported as the code 0, in a guest where nothing else would say so.
//! So the file is compiled here too, by path — the way `futex_waiters`
//! compiles `waiters.rs` — with `std`'s `crate::vec` answered by the one
//! module below.  Its caller, the slot and the fork are the guest's to
//! prove (`proctest`).
//!
//! The oracle for the quoting is the kernel's own `quote_status`
//! (`x86_64/src/syscall.rs`), copied below: the wait message is the one
//! place the kernel writes a %q-quoted text for a Rust reader.  If the
//! kernel's copy moves, this one must.
//!
//! Run with `cargo test -p xtask --test process_waitmsg`.

mod vec {
    pub use std::vec::Vec;
}

#[path = "../../sys/src/libstd_r9/overlay/files/std/src/sys/process/r9/waitmsg.rs"]
mod waitmsg;

use waitmsg::{code, split, unquote};

/// The kernel's `quote_status`, as `sys_await` calls it: a message that is
/// empty, or holds a byte at or below a space or a quote, is wrapped in
/// quotes with each quote doubled; any other stands as it is.
fn quote_status(msg: &[u8]) -> Vec<u8> {
    let needs_quote = msg.is_empty() || msg.iter().any(|&b| b <= b' ' || b == b'\'');
    if !needs_quote {
        return msg.to_vec();
    }
    let mut out = Vec::with_capacity(msg.len() + 2);
    out.push(b'\'');
    for &c in msg {
        if c == b'\'' {
            out.push(b'\'');
        }
        out.push(c);
    }
    out.push(b'\'');
    out
}

/// The message as the kernel writes a wait record: `{pid} 0 0 0 {msg}`.
fn record(pid: u32, msg: &[u8]) -> Vec<u8> {
    let mut buf = format!("{pid} 0 0 0 ").into_bytes();
    buf.extend_from_slice(&quote_status(msg));
    buf
}

#[test]
fn a_record_splits_into_its_pid_and_its_quoted_message() {
    assert_eq!(split(b"7 0 0 0 7"), Some((7, &b"7"[..])));
    assert_eq!(split(b"1234 0 0 0 ''"), Some((1234, &b"''"[..])));
    assert_eq!(split(b"12 0 0 0 'two words'"), Some((12, &b"'two words'"[..])));
    // The longest pid and the longest message the kernel writes.
    let head = format!("{} 0 0 0 ", u32::MAX).len();
    let buf = record(u32::MAX, &[b'x'; 127]);
    assert_eq!(split(&buf), Some((u32::MAX, &buf[head..])));
}

#[test]
fn what_is_no_record_is_none() {
    assert_eq!(split(b""), None);
    assert_eq!(split(b"7"), None);
    assert_eq!(split(b"pid 0 0 0 ''"), None);
    assert_eq!(split(b"7 0 0 1 7"), None);
    assert_eq!(split(b"7 0 0 "), None);
    // A pid past 32 bits.
    assert_eq!(split(b"4294967296 0 0 0 1"), None);
}

#[test]
fn the_kernel_s_quoting_comes_off() {
    assert_eq!(unquote(b"''"), Some(Vec::new()));
    assert_eq!(unquote(b"7"), Some(b"7".to_vec()));
    assert_eq!(unquote(b"kill"), Some(b"kill".to_vec()));
    assert_eq!(unquote(b"'two words'"), Some(b"two words".to_vec()));
    assert_eq!(unquote(b"'it''s'"), Some(b"it's".to_vec()));
    assert_eq!(unquote(b"''''"), Some(b"'".to_vec()));
}

#[test]
fn a_text_the_kernel_did_not_write_is_none() {
    assert_eq!(unquote(b""), None);
    // Unquoted, with a byte the kernel quotes for.
    assert_eq!(unquote(b"two words"), None);
    assert_eq!(unquote(b"it's"), None);
    assert_eq!(unquote(b"a\tb"), None);
    // A quote inside that is not doubled, or a wrapper that does not close.
    // One quote alone inside — the kernel doubles it.
    assert_eq!(unquote(b"'''"), None);
    assert_eq!(unquote(b"'a'b'"), None);
    assert_eq!(unquote(b"'"), None);
    assert_eq!(unquote(b"'a"), None);
    assert_eq!(unquote(b"a'"), None);
}

#[test]
fn every_message_round_trips_through_the_kernel_s_quoting() {
    let messages: &[&[u8]] = &[
        b"",
        b"7",
        b"-3",
        b"0",
        b"kill",
        b"rust: abort",
        b"sys: trap: fault 0x0 addr=0x0 pc=0x201234",
        b"it's",
        b"'",
        b"''",
        b"   ",
        b"\n",
        b"a\x00b",
        b"\xff\xfe not utf-8",
        &[b'q'; 127],
    ];
    for msg in messages {
        let quoted = quote_status(msg);
        assert_eq!(unquote(&quoted).as_deref(), Some(&msg[..]), "{msg:?}");
    }
}

#[test]
fn a_code_is_empty_or_a_decimal_inside_an_i32_and_nothing_else() {
    assert_eq!(code(b""), Some(0));
    assert_eq!(code(b"0"), Some(0));
    assert_eq!(code(b"7"), Some(7));
    assert_eq!(code(b"007"), Some(7));
    assert_eq!(code(b"-3"), Some(-3));
    assert_eq!(code(b"2147483647"), Some(i32::MAX));
    assert_eq!(code(b"-2147483648"), Some(i32::MIN));
    assert_eq!(code(b"2147483648"), None);
    assert_eq!(code(b"-2147483649"), None);
    assert_eq!(code(b"99999999999999999999"), None);
    assert_eq!(code(b"-"), None);
    assert_eq!(code(b"+7"), None);
    assert_eq!(code(b"7 "), None);
    assert_eq!(code(b"7\n"), None);
    assert_eq!(code(b"0x7"), None);
    assert_eq!(code(b"kill"), None);
    assert_eq!(code(b"rust: abort"), None);
}

#[test]
fn what_the_runtime_writes_a_parent_reads_back_as_the_code() {
    // `pal::os::exit` spells the code in the message; `await` quotes it.
    for code_written in [0i32, 1, 7, 50, 255, i32::MAX, i32::MIN, -1] {
        let msg =
            if code_written == 0 { Vec::new() } else { code_written.to_string().into_bytes() };
        let buf = record(99, &msg);
        let (pid, quoted) = split(&buf).expect("a record");
        let message = unquote(quoted).expect("quoted as the kernel quotes");
        assert_eq!(pid, 99);
        assert_eq!(code(&message), Some(code_written));
    }
}
