//! The wait message (plan 09-11, STD-05): what `await(2)` writes, read
//! back.
//!
//! The kernel writes `{pid} 0 0 0 {msg}`, NUL-terminated
//! (`x86_64/src/syscall.rs`: `sys_await`), the message %q-quoted when it
//! is empty or holds a byte at or below a space, or a quote
//! (`quote_status`): `''`, `'two words'`, `'it''s'`; any other message
//! stands as it is.
//!
//! And what a message means to a Rust process (Phase 9's D-06): empty is
//! the code 0, a decimal is its number — the runtime's `exit` writes a
//! code so — and anything else is a message that is no code: a note the
//! process died of, or a program's own words.
//!
//! Plain memory, so it is also compiled on the host, by `xtask`'s test
//! `process_waitmsg` — the way `waiters.rs` is — with `std`'s `crate::vec`
//! answered by one module of that test.

// The module is a file of `process/r9.rs`'s in std, of `std::os::r9`'s in
// std too (plan 09-19: `os::r9::wait` reads the same records, the file
// included by path), and of the test crate's root on the host: `super` is
// where its caller is in each.
#![forbid(unsafe_code)]

use crate::vec::Vec;

/// The pid and its status as the kernel wrote them, the status still
/// quoted; `None` for a text that is not a wait message.
pub(super) fn split(buf: &[u8]) -> Option<(u32, &[u8])> {
    let space = buf.iter().position(|&b| b == b' ')?;
    let pid = buf[..space].iter().try_fold(0u32, |pid, &d| {
        if !d.is_ascii_digit() {
            return None;
        }
        pid.checked_mul(10)?.checked_add(u32::from(d - b'0'))
    })?;
    let rest = buf[space + 1..].strip_prefix(b"0 0 0 ")?;
    Some((pid, rest))
}

/// The message with the kernel's quoting taken off; `None` for a text
/// `quote_status` could not have written.
pub(super) fn unquote(quoted: &[u8]) -> Option<Vec<u8>> {
    let Some(inner) = quoted.strip_prefix(b"'") else {
        // Unquoted: no byte at or below a space, and no quote.
        return (!quoted.is_empty() && !quoted.iter().any(|&b| b <= b' ' || b == b'\''))
            .then(|| quoted.to_vec());
    };
    let inner = inner.strip_suffix(b"'")?;
    let mut msg = Vec::with_capacity(inner.len());
    let mut bytes = inner;
    while !bytes.is_empty() {
        if bytes[0] == b'\'' {
            // A quote inside is written twice; one alone is not written.
            bytes = bytes.strip_prefix(b"''")?;
            msg.push(b'\'');
        } else {
            msg.push(bytes[0]);
            bytes = &bytes[1..];
        }
    }
    Some(msg)
}

/// The code a message spells, where it spells one (D-06): empty is the
/// code 0, a decimal is its number, `-` before it for a negative one, and
/// nothing else — inside an `i32`.
pub(super) fn code(msg: &[u8]) -> Option<i32> {
    if msg.is_empty() {
        return Some(0);
    }
    let (negative, digits) = match msg.strip_prefix(b"-") {
        Some(digits) => (true, digits),
        None => (false, msg),
    };
    if digits.is_empty() || !digits.iter().all(|d| d.is_ascii_digit()) {
        return None;
    }
    let mut value = digits
        .iter()
        .try_fold(0i64, |value, &d| value.checked_mul(10)?.checked_add(i64::from(d - b'0')))?;
    if negative {
        value = -value;
    }
    i32::try_from(value).ok()
}
