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
//!
//! The words a refused name is reported in are built here too (plan 13-01's
//! deferred item 4): [`Words`] carries an error string, static or formatted,
//! and [`namelenerror`] is the donor's path-prefixed report.

/// Plan 9's ERRMAX (`sys/include/libc.h`): the error string's bound, the
/// NUL included.
pub const ERRMAX: usize = 128;

/// The C string's length in an error buffer: to its first NUL, or the
/// whole buffer when it has none.
fn cstrlen(buf: &[u8]) -> usize {
    buf.iter().position(|&b| b == 0).unwrap_or(buf.len())
}

/// A kernel error string (bounded at `ERRMAX - 1` bytes, NUL-terminated when
/// copied into `proc.errstr`): what `namec` and `devmnt::walk` return once an
/// error carries the failing path or a 9P server's own words.  Static errors
/// carry a `&'static str` with no allocation; formatted path-prefixed or
/// server-supplied errors hold a boxed slice of at most `ERRMAX - 1` bytes
/// (so `Result<_, Words>` stays small on the stack).
#[derive(Clone, Eq)]
pub enum Words {
    Static(&'static str),
    Owned(alloc::boxed::Box<[u8]>),
}

impl Words {
    /// An empty error string.
    pub const fn empty() -> Words {
        Words::Static("")
    }

    /// Capture bytes up to their first NUL or `ERRMAX - 1`.
    pub fn from_bytes(bytes: &[u8]) -> Words {
        let n = cstrlen(bytes).min(ERRMAX - 1);
        Words::Owned(alloc::boxed::Box::from(&bytes[..n]))
    }

    /// The words without their NUL terminator (bounded at `ERRMAX - 1` bytes).
    pub fn as_bytes(&self) -> &[u8] {
        let raw = match self {
            Words::Static(s) => s.as_bytes(),
            Words::Owned(b) => b,
        };
        let n = cstrlen(raw).min(ERRMAX - 1);
        &raw[..n]
    }

    /// Copy the words into a NUL-terminated `ERRMAX`-byte buffer.
    pub fn to_buf(&self) -> [u8; ERRMAX] {
        let mut out = [0u8; ERRMAX];
        let b = self.as_bytes();
        out[..b.len()].copy_from_slice(b);
        out
    }

    /// The words as UTF-8, if valid.
    pub fn as_str(&self) -> Option<&str> {
        core::str::from_utf8(self.as_bytes()).ok()
    }
}

impl PartialEq for Words {
    fn eq(&self, other: &Words) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl From<&'static str> for Words {
    fn from(s: &'static str) -> Words {
        Words::Static(s)
    }
}

impl PartialEq<&str> for Words {
    fn eq(&self, other: &&str) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl PartialEq<str> for Words {
    fn eq(&self, other: &str) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl core::fmt::Display for Words {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for chunk in self.as_bytes().utf8_chunks() {
            f.write_str(chunk.valid())?;
            if !chunk.invalid().is_empty() {
                f.write_str("\u{FFFD}")?;
            }
        }
        Ok(())
    }
}

impl core::fmt::Debug for Words {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "\"{self}\"")
    }
}

// ---------------------------------------------------------------------------
// namelenerror — Plan 9's path-prefixed error formatter (9/port/chan.c:1250)
// and its UTF/fmt helpers (libc/port/rune.c, utfnlen.c, utflen.c,
// libc/fmt/fmtquote.c, dofmt.c).  Pinned byte-for-byte against Harvey's C as
// compiled via a host oracle.
// ---------------------------------------------------------------------------

const UTFMAX: usize = 4;
const BITX: u32 = 6;
const TX: u8 = 0x80;
const T2: u8 = 0xC0;
const T3: u8 = 0xE0;
const T4: u8 = 0xF0;
const T5: u8 = 0xF8;
const MASKX: u32 = 0x3F;
const TESTX: u8 = 0xC0;
const RUNE1: u32 = 0x7F;
const RUNE2: u32 = 0x07FF;
const RUNE3: u32 = 0xFFFF;
const RUNE4: u32 = 0x001F_FFFF;
const RUNEERROR: u32 = 0xFFFD;
const RUNEMAX: u32 = 0x0010_FFFF;
const SURROGATE_MIN: u32 = 0xD800;
const SURROGATE_MAX: u32 = 0xDFFF;

/// Plan 9 `chartorune` (`libc/port/rune.c`): decode one UTF-8 rune, treating
/// past-end bytes as NUL.  Invalid sequences yield `(RUNEERROR, 1)`.
fn chartorune(s: &[u8]) -> (u32, usize) {
    let c0 = s.first().copied().unwrap_or(0);
    if c0 < TX {
        return (u32::from(c0), 1);
    }
    let mut l = u32::from(c0);
    for i in 1..UTFMAX {
        let ci = s.get(i).copied().unwrap_or(0) ^ TX;
        if ci & TESTX != 0 {
            return (RUNEERROR, 1);
        }
        l = (l << BITX) | u32::from(ci);
        let t_next = match i {
            1 => T3,
            2 => T4,
            _ => T5,
        };
        if c0 < t_next {
            let (rx_next, rx_cur) = match i {
                1 => (RUNE2, RUNE1),
                2 => (RUNE3, RUNE2),
                _ => (RUNE4, RUNE3),
            };
            l &= rx_next;
            if i == 1 {
                if c0 < T2 || l <= RUNE1 {
                    return (RUNEERROR, 1);
                }
            } else if l <= rx_cur || l > RUNEMAX {
                return (RUNEERROR, 1);
            }
            if i == 2 && (SURROGATE_MIN..=SURROGATE_MAX).contains(&l) {
                return (RUNEERROR, 1);
            }
            return (l, i + 1);
        }
    }
    (RUNEERROR, 1)
}

/// Plan 9 `runetochar` (`libc/port/rune.c`): encode a rune into UTF-8.
fn runetochar(r: u32) -> ([u8; UTFMAX], usize) {
    if r <= RUNE1 {
        return ([r as u8, 0, 0, 0], 1);
    }
    if r <= RUNE2 {
        return ([T2 | (r >> BITX) as u8, TX | (r & MASKX) as u8, 0, 0], 2);
    }
    let c = if r > RUNEMAX || (SURROGATE_MIN..=SURROGATE_MAX).contains(&r) { RUNEERROR } else { r };
    if c <= RUNE3 {
        return (
            [
                T3 | (c >> (2 * BITX)) as u8,
                TX | ((c >> BITX) & MASKX) as u8,
                TX | (c & MASKX) as u8,
                0,
            ],
            3,
        );
    }
    (
        [
            T4 | (c >> (3 * BITX)) as u8,
            TX | ((c >> (2 * BITX)) & MASKX) as u8,
            TX | ((c >> BITX) & MASKX) as u8,
            TX | (c & MASKX) as u8,
        ],
        4,
    )
}

/// Plan 9 `fullrune` (`libc/port/rune.c`).
fn fullrune(s: &[u8]) -> bool {
    let Some(&c) = s.first() else {
        return false;
    };
    if c < TX {
        return true;
    }
    if c < T3 {
        return s.len() >= 2;
    }
    if c < T4 {
        return s.len() >= 3;
    }
    s.len() >= UTFMAX
}

/// Plan 9 `utfnlen` (`libc/port/utfnlen.c`): number of complete runes in `s`
/// before NUL or a trailing incomplete rune.
fn utfnlen(s: &[u8]) -> usize {
    let mut p = 0;
    let mut n = 0;
    while p < s.len() {
        let c = s[p];
        if c < TX {
            if c == 0 {
                break;
            }
            p += 1;
        } else {
            if !fullrune(&s[p..]) {
                break;
            }
            let (_, w) = chartorune(&s[p..]);
            p += w;
        }
        n += 1;
    }
    n
}

/// Plan 9 `utflen` (`libc/port/utflen.c`) over a NUL-terminated-or-bounded slice.
fn utflen(s: &[u8]) -> usize {
    let mut p = 0;
    let mut n = 0;
    while p < s.len() {
        let c = s[p];
        if c < TX {
            if c == 0 {
                return n;
            }
            p += 1;
        } else {
            let (_, w) = chartorune(&s[p..]);
            p += w;
        }
        n += 1;
    }
    n
}

/// The donor's `memrchr` (`9/port/chan.c:1237`): scan backwards from `n - 1`
/// strictly above index 0 (`for (e = a + n - 1; e > a; e--)`).  Index 0 is
/// never matched.
fn memrchr_donor(a: &[u8], c: u8) -> Option<usize> {
    let mut i = a.len();
    while i > 1 {
        i -= 1;
        if a[i] == c {
            return Some(i);
        }
    }
    None
}

/// Plan 9 `FMTRUNE` into a fixed buffer of `cap` content bytes.
fn fmt_push_rune(buf: &mut [u8], pos: &mut usize, cap: usize, r: u32) -> bool {
    let (enc, w) = runetochar(r);
    if *pos + w > cap {
        return false;
    }
    buf[*pos..*pos + w].copy_from_slice(&enc[..w]);
    *pos += w;
    true
}

/// Plan 9 `_fmtcpy` (`libc/fmt/dofmt.c`) for `nrunes` runes from `src`.
fn fmt_cpy(buf: &mut [u8], pos: &mut usize, cap: usize, src: &[u8], nrunes: usize) -> bool {
    let mut p = 0;
    for _ in 0..nrunes {
        let b = src.get(p).copied().unwrap_or(0);
        let r = if b < TX {
            p += 1;
            u32::from(b)
        } else if src.len() - p >= UTFMAX || fullrune(&src[p..]) {
            let (r, w) = chartorune(&src[p..]);
            p += w;
            r
        } else {
            break;
        };
        if !fmt_push_rune(buf, pos, cap, r) {
            return false;
        }
    }
    true
}

/// Plan 9 `fmtstrcpy` with `FmtPrec` (`%.*s`): advance `prec` runes before NUL,
/// then copy through `_fmtcpy`.
fn fmt_prec_str(buf: &mut [u8], pos: &mut usize, cap: usize, s: &[u8], prec: usize) -> bool {
    let mut sz = 0;
    let mut j = 0;
    while j < prec && sz < s.len() && s[sz] != 0 {
        let (_, w) = chartorune(&s[sz..]);
        sz += w;
        j += 1;
    }
    fmt_cpy(buf, pos, cap, &s[..sz], j)
}

/// Plan 9 `%#q` (`libc/fmt/fmtquote.c`, `_quotestrfmt` with `FmtSharp`,
/// `nin = -1`, `doquote = nil`).
fn fmt_quote_sharp(buf: &mut [u8], pos: &mut usize, cap: usize, s: &[u8]) -> bool {
    let outlen = cap - *pos;
    if outlen < 2 {
        return true;
    }
    let mut nbytesout = 2usize;
    let mut nbytesin = 0usize;
    let mut nrunesin = 0usize;
    let mut p = 0usize;
    while p < s.len() {
        let (c, w) = chartorune(&s[p..]);
        if c == 0 {
            break;
        }
        if nbytesout + w > outlen {
            break;
        }
        if c == u32::from(b'\'') {
            if 1 + nbytesout + w > outlen {
                break;
            }
            nbytesout += 1;
        }
        p += w;
        nbytesin += w;
        nrunesin += 1;
        nbytesout += w;
    }
    if !fmt_push_rune(buf, pos, cap, u32::from(b'\'')) {
        return false;
    }
    let src = &s[..nbytesin];
    let mut q = 0usize;
    for _ in 0..nrunesin {
        let b = src.get(q).copied().unwrap_or(0);
        let r = if b < TX {
            q += 1;
            u32::from(b)
        } else if src.len() - q >= UTFMAX || fullrune(&src[q..]) {
            let (r, w) = chartorune(&src[q..]);
            q += w;
            r
        } else {
            break;
        };
        if !fmt_push_rune(buf, pos, cap, r) {
            return false;
        }
        if r == u32::from(b'\'') && !fmt_push_rune(buf, pos, cap, r) {
            return false;
        }
    }
    fmt_push_rune(buf, pos, cap, u32::from(b'\''))
}

/// Plan 9 `namelenerror` (`9/port/chan.c:1250`): format the first `len` bytes
/// of `aname` — keeping a `/`-aligned suffix prefixed with `...` (or the last
/// `ERRMAX / 4` bytes past any leading UTF-8 continuation bytes) when the
/// prefix is long — rc-quoted via `%#q`, followed by a space and `err`,
/// bounded at `ERRMAX - 1` bytes.
pub fn namelenerror(aname: &[u8], len: usize, err: &[u8]) -> Words {
    let aname = &aname[..cstrlen(aname)];
    let len = len.min(aname.len());
    let err = &err[..cstrlen(err)];
    let errlen = err.len();

    let cap = ERRMAX - 1;
    let mut genbuf = [0u8; ERRMAX];
    let mut gen_len = 0usize;

    if len < ERRMAX / 3 || len + errlen < 2 * ERRMAX / 3 {
        let nrunes = utfnlen(&aname[..len]);
        fmt_prec_str(&mut genbuf, &mut gen_len, cap, aname, nrunes);
    } else {
        let ename = len;
        let mut next = ename;
        let mut name;
        loop {
            name = next;
            next = memrchr_donor(&aname[..name], b'/').unwrap_or(0);
            let span = ename - next;
            if !(span < ERRMAX / 3 || span + errlen < 2 * ERRMAX / 3) {
                break;
            }
        }
        if name == ename {
            name = ename - ERRMAX / 4;
            let mut i = 0;
            while i < UTFMAX && name < aname.len() && (aname[name] & 0xC0) == 0x80 {
                name += 1;
                i += 1;
            }
        }
        let mut ok = true;
        for &b in b"..." {
            if !fmt_push_rune(&mut genbuf, &mut gen_len, cap, u32::from(b)) {
                ok = false;
                break;
            }
        }
        if ok {
            let nrunes = utfnlen(&aname[name..ename]);
            fmt_prec_str(&mut genbuf, &mut gen_len, cap, &aname[name..], nrunes);
        }
    }

    let mut out = [0u8; ERRMAX - 1];
    let mut pos = 0usize;
    if fmt_quote_sharp(&mut out, &mut pos, cap, &genbuf[..gen_len])
        && fmt_push_rune(&mut out, &mut pos, cap, u32::from(b' '))
    {
        fmt_cpy(&mut out, &mut pos, cap, err, utflen(err));
    }
    Words::Owned(alloc::boxed::Box::from(&out[..pos]))
}

/// Plan 9 `nameerror` (`9/port/chan.c:1291`): `namelenerror` over the whole
/// path.
pub fn nameerror(aname: &[u8], err: &[u8]) -> Words {
    namelenerror(aname, cstrlen(aname), err)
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
    use super::{ERRMAX, Words, cstrlen, generrstr, nameerror, namelenerror};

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

    /// Golden pins of `namelenerror` against Harvey's C (9/port/chan.c:1250
    /// + libc/fmt/fmtquote.c + libc/port/rune.c, verified over 108,597 inputs
    /// with 0 differences): short path, partial prefix, single-quote doubling,
    /// slash-aligned `...` elision, no-slash `ERRMAX/4` chop past UTF-8
    /// continuation bytes, and the 127-byte output bound.
    #[test]
    fn namelenerror_matches_donor() {
        assert_eq!(
            namelenerror(b"/dev/no-such", 12, b"file does not exist"),
            "'/dev/no-such' file does not exist"
        );
        assert_eq!(
            namelenerror(b"/dev/no-such/deeper", 12, b"devcons: name not found"),
            "'/dev/no-such' devcons: name not found"
        );
        assert_eq!(namelenerror(b"", 0, b"empty"), "'' empty");
        assert_eq!(
            namelenerror(b"/a/b'c/d", 8, b"file does not exist"),
            "'/a/b''c/d' file does not exist"
        );
        assert_eq!(
            nameerror(b"#S/sdF0/p", b"devsd: file does not exist"),
            "'#S/sdF0/p' devsd: file does not exist"
        );

        // Long slash-separated path: keeps the longest suffix below the donor's
        // ERRMAX/3 / 2*ERRMAX/3 thresholds, prefixed with `...`.
        let deep = b"/alpha/bravo/charlie/delta/echo/foxtrot/golf/hotel/india/juliet/kilo/lima";
        let w = namelenerror(deep, deep.len(), b"file does not exist");
        assert_eq!(
            w,
            "'.../charlie/delta/echo/foxtrot/golf/hotel/india/juliet/kilo/lima' file does not exist"
        );

        // Single huge component with no '/': chops to the last ERRMAX/4 (32)
        // bytes and skips leading UTF-8 continuation bytes.
        let mut utf_long = alloc::vec![b'x'; 20];
        for _ in 0..20 {
            utf_long.extend_from_slice("中".as_bytes());
        }
        let w = namelenerror(&utf_long, utf_long.len(), b"file does not exist");
        assert_eq!(w, "'...中中中中中中中中中中' file does not exist");

        // Many single quotes fill the 127-byte bound cleanly without panicking
        // or splitting a rune.
        let quotes = [b'\''; 80];
        let w = namelenerror(&quotes, 40, b"err");
        assert!(w.as_bytes().len() < ERRMAX);
        assert!(w.as_str().is_some());
        assert_eq!(w.to_buf()[w.as_bytes().len()], 0);
        assert_eq!(Words::from("plain"), "plain");
    }
}
