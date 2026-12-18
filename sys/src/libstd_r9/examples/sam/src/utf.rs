//! Harvey `libc/port/rune.c`, `utflen.c` and `utfrune.c` over byte slices.
//! Bytes past the end of a slice read as NUL, as they do for a C string.

pub type Rune = u32;

pub const UTFMAX: usize = 4;
pub const RUNESELF: u32 = 0x80;
pub const RUNEERROR: Rune = 0xFFFD;
pub const RUNEMAX: Rune = 0x10FFFF;

const TX: u32 = 0x80;
const TESTX: u32 = 0xC0;
const BITX: u32 = 6;

fn t(i: u32) -> u32 {
    (((1u32 << (7 - i + 1)) - 1) ^ 0xFF) & 0xFF
}

fn runex(i: u32) -> u32 {
    (1u32 << ((7 - i) + (i - 1) * BITX)) - 1
}

fn byte(s: &[u8], i: usize) -> u32 {
    s.get(i).copied().unwrap_or(0) as u32
}

/// Decode one rune; returns the rune and the bytes it used.
pub fn chartorune(s: &[u8]) -> (Rune, usize) {
    let c0 = byte(s, 0);
    if c0 < TX {
        return (c0, 1);
    }
    let mut l = c0;
    for i in 1..UTFMAX as u32 {
        let c = byte(s, i as usize) ^ TX;
        if c & TESTX != 0 {
            break;
        }
        l = (l << BITX) | c;
        if c0 < t(i + 2) {
            l &= runex(i + 1);
            if i == 1 {
                if c0 < t(2) || l <= 0x7F {
                    break;
                }
            } else if l <= runex(i) || l > RUNEMAX {
                break;
            }
            if i == 2 && (0xD800..=0xDFFF).contains(&l) {
                break;
            }
            return (l, i as usize + 1);
        }
    }
    (RUNEERROR, 1)
}

/// Encode one rune, appending to `out`; returns the bytes written.
pub fn runetochar(out: &mut Vec<u8>, r: Rune) -> usize {
    let mut c = r;
    if c <= 0x7F {
        out.push(c as u8);
        return 1;
    }
    for i in 2..=UTFMAX as u32 {
        if i == 3 && (c > RUNEMAX || (0xD800..=0xDFFF).contains(&c)) {
            c = RUNEERROR;
        }
        if c <= runex(i) || i == UTFMAX as u32 {
            out.push((t(i) | (c >> ((i - 1) * BITX))) as u8);
            for j in 1..i {
                out.push((TX | ((c >> ((i - j - 1) * BITX)) & 0x3F)) as u8);
            }
            return i as usize;
        }
    }
    UTFMAX
}

pub fn fullrune(s: &[u8]) -> bool {
    let n = s.len();
    if n == 0 {
        return false;
    }
    let c = s[0] as u32;
    if c < TX {
        return true;
    }
    for i in 3..=UTFMAX as u32 {
        if c < t(i) {
            return n >= i as usize - 1;
        }
    }
    n >= UTFMAX
}

/// Runes of a NUL-terminated UTF-8 string (stops at the first NUL).
pub fn utf_to_runes(s: &[u8]) -> Vec<Rune> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() && s[i] != 0 {
        let (r, w) = chartorune(&s[i..]);
        out.push(r);
        i += w;
    }
    out
}

pub fn runes_to_utf(r: &[Rune]) -> Vec<u8> {
    let mut out = Vec::with_capacity(r.len());
    for &c in r {
        runetochar(&mut out, c);
    }
    out
}

pub fn utflen(s: &[u8]) -> usize {
    utf_to_runes(s).len()
}

/// `utfrune(s, c) != nil`: as in C, c == NUL matches the terminator.
pub fn utfrune(s: &str, c: u32) -> bool {
    c == 0 || s.chars().any(|ch| ch as u32 == c)
}

pub fn runes(s: &str) -> Vec<Rune> {
    s.chars().map(|c| c as u32).collect()
}

pub fn to_string(r: &[Rune]) -> String {
    String::from_utf8_lossy(&runes_to_utf(r)).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_rejects_bad_bytes() {
        let s = "aé€😀";
        let r = utf_to_runes(s.as_bytes());
        assert_eq!(r, vec![0x61, 0xE9, 0x20AC, 0x1F600]);
        assert_eq!(runes_to_utf(&r), s.as_bytes());
        assert_eq!(chartorune(&[0xFF]), (RUNEERROR, 1));
        assert_eq!(chartorune(&[0xED, 0xA0, 0x80]), (RUNEERROR, 1));
        assert!(!fullrune(&[0xE2, 0x82]));
        assert!(fullrune(&[0xE2, 0x82, 0xAC]));
    }
}
