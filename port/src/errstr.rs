//! errstr — the error string: its bound, and ERRSTR(41), the one door to
//! it (the donor's `generrstr`, 9/port/sysproc.c:644).
//!
//! The error string is a per-process buffer of ERRMAX bytes.  A failing
//! syscall leaves its words there and answers -1; `errstr(2)` is the only
//! way to them, and it is a SWAP: the kernel's words go out to the user's
//! buffer, and the buffer's own bytes — to their first NUL, at most n-1 of
//! them — become the kernel's.  So userland's `werrstr(fmt, ...)` (it
//! formats into a buffer and calls `errstr`) sets the words, and `rerrstr`
//! and the std's `cvt` — a zeroed buffer — take them away: a read
//! consumes.
//!
//! Until plan 13-01's deferred item 2 (2026-12-08) r9 copied out alone:
//! `werrstr` set nothing, and a read error outlived its reading (found at
//! dd's short-write line, which begins `werrstr("")` so that a short write
//! does not print the dregs of an earlier error).

/// Plan 9's ERRMAX (`sys/include/libc.h`): the error string's bound, the
/// NUL included.
pub const ERRMAX: usize = 128;

/// The C string's length in an error buffer: to its first NUL, or the
/// whole buffer when it has none.
fn cstrlen(buf: &[u8]) -> usize {
    buf.iter().position(|&b| b == 0).unwrap_or(buf.len())
}

/// ERRSTR(41)'s swap over the two buffers: `errstr` is the kernel's
/// (ERRMAX bytes) and `buf` the user's, of n bytes.  The kernel's words go
/// out to `buf`, to their NUL and never past n-1; `buf`'s first n bytes,
/// forced to end at n-1 (the donor's `tmp[nbuf-1] = '\0'`), come back as
/// the new kernel buffer — zero beyond n, where the donor leaves the old
/// bytes standing: invisible behind the NUL either way.  An empty `buf` is
/// the caller's to refuse first (the donor's Ebadarg); given one, nothing
/// moves.
pub fn generrstr(errstr: &[u8; ERRMAX], buf: &mut [u8]) -> [u8; ERRMAX] {
    let mut tmp = [0u8; ERRMAX];
    if buf.is_empty() {
        tmp.copy_from_slice(errstr);
        return tmp;
    }
    let cap = buf.len().min(ERRMAX);
    tmp[..cap].copy_from_slice(&buf[..cap]);
    tmp[cap - 1] = 0;
    let len = cstrlen(errstr).min(cap - 1);
    buf[..len].copy_from_slice(&errstr[..len]);
    buf[len] = 0;
    tmp
}

#[cfg(test)]
mod tests {
    use super::{ERRMAX, cstrlen, generrstr};

    /// The C string in an error buffer.
    fn text(buf: &[u8]) -> &str {
        core::str::from_utf8(&buf[..cstrlen(buf)]).expect("the buffer's own words")
    }

    /// A kernel buffer holding `words`.
    fn kernel(words: &[u8]) -> [u8; ERRMAX] {
        let mut e = [0u8; ERRMAX];
        e[..words.len()].copy_from_slice(words);
        e
    }

    /// The words swap both ways, and an empty buffer takes the kernel's
    /// words away (rerrstr's second call; the std's `cvt`).
    #[test]
    fn the_words_swap_both_ways() {
        let e = kernel(b"the kernel's words");
        let mut buf = [0u8; 32];
        buf[..12].copy_from_slice(b"user's words");
        let e = generrstr(&e, &mut buf);
        assert_eq!(&buf[..19], b"the kernel's words\0");
        assert_eq!(text(&e), "user's words");
        let mut empty = [0u8; 32];
        let e = generrstr(&e, &mut empty);
        assert_eq!(&empty[..13], b"user's words\0");
        assert_eq!(text(&e), "");
        // Reading again with an empty buffer finds nothing, and leaves
        // nothing; a buffer that is not empty brings its own bytes back
        // (the one that just received the words, read again unread).
        let mut again = [0u8; 32];
        let e = generrstr(&e, &mut again);
        assert_eq!(again[0], 0);
        assert_eq!(text(&e), "");
        let e = generrstr(&e, &mut empty);
        assert_eq!(text(&e), "user's words");
    }

    /// n bounds both ways: ERRMAX takes ERRMAX-1 bytes of the user's text,
    /// more than ERRMAX the same, and a short buffer n-1 of the kernel's.
    #[test]
    fn n_bounds_both_ways() {
        for n in [ERRMAX, ERRMAX + 1, 300] {
            let mut buf = [b'x'; 300];
            let e = generrstr(&kernel(b"old"), &mut buf[..n]);
            assert_eq!(cstrlen(&e), ERRMAX - 1, "n = {n}");
            assert!(e[..ERRMAX - 1].iter().all(|&b| b == b'x'));
            assert_eq!(e[ERRMAX - 1], 0);
            assert_eq!(&buf[..4], b"old\0");
            assert_eq!(
                &buf[ERRMAX..n],
                &[b'x'; 172][..n - ERRMAX],
                "the user's bytes beyond ERRMAX are not written"
            );
        }
        // n of 1: room for the NUL alone, both ways.
        let mut one = [b'x'];
        let e = generrstr(&kernel(b"old"), &mut one);
        assert_eq!(one, [0]);
        assert_eq!(text(&e), "");
        // The kernel's words cut to n-1, and the buffer's own n-1 bytes
        // (the q's) become the kernel's.
        let mut buf = [b'q'; 8];
        let e = generrstr(&kernel(b"a longer error than four bytes"), &mut buf);
        assert_eq!(&buf, b"a longe\0");
        assert_eq!(text(&e), "qqqqqqq");
    }

    /// What follows the user's NUL does not extend the new words, and a
    /// kernel buffer with no NUL at all reads as its first n-1 bytes.
    #[test]
    fn a_nul_ends_the_new_words() {
        let mut buf = *b"new\0GARBAGE-GARBAGE-GARBAGE-GARBAGE-GARBAGE-GARBAGE!!!!";
        let e = generrstr(&kernel(b"old"), &mut buf);
        assert_eq!(text(&e), "new");
        let full: [u8; ERRMAX] = [b'k'; ERRMAX];
        let mut buf = [0u8; ERRMAX];
        let e = generrstr(&full, &mut buf);
        assert_eq!(cstrlen(&buf), ERRMAX - 1);
        assert_eq!(buf[ERRMAX - 1], 0);
        assert_eq!(text(&e), "");
    }

    /// An empty buffer is the caller's to refuse: given one, nothing moves.
    #[test]
    fn an_empty_buffer_moves_nothing() {
        let e = kernel(b"still here");
        let e = generrstr(&e, &mut []);
        assert_eq!(text(&e), "still here");
    }
}
