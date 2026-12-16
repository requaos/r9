//! Harvey `sam/string.c`: rune strings that may carry a trailing NUL.

use super::error::{Err, R, error};
use crate::utf::{self, Rune};

pub const STRSIZE: usize = 2 * super::BLOCKSIZE;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Str {
    pub s: Vec<Rune>,
}

fn insure(n: usize) -> R<()> {
    if n > STRSIZE {
        return Err(error(Err::Etoolong));
    }
    Ok(())
}

impl Str {
    /// `Strinit`: empty.
    pub fn new() -> Self {
        Self { s: Vec::new() }
    }
    /// `Strinit0`: just the NUL.
    pub fn new0() -> Self {
        Self { s: vec![0] }
    }
    pub fn from_runes(r: &[Rune]) -> Self {
        Self { s: r.to_vec() }
    }
    /// `tmpcstr`: the runes of a C string, without its NUL.
    pub fn from_c(s: &str) -> Self {
        Self { s: utf::runes(s) }
    }
    pub fn n(&self) -> usize {
        self.s.len()
    }
    /// `s->s[i]`; reads past the end as NUL.
    pub fn at(&self, i: usize) -> Rune {
        self.s.get(i).copied().unwrap_or(0)
    }
    pub fn zero(&mut self) {
        self.s.clear();
    }
    /// `Strdupl`: copies through the NUL.
    pub fn dupl(&mut self, r: &[Rune]) -> R<()> {
        let n = r.iter().position(|&c| c == 0).unwrap_or(r.len());
        insure(n + 1)?;
        self.s.clear();
        self.s.extend_from_slice(&r[..n]);
        self.s.push(0);
        Ok(())
    }
    pub fn duplstr(&mut self, q: &Str) -> R<()> {
        insure(q.n())?;
        self.s.clone_from(&q.s);
        Ok(())
    }
    pub fn addc(&mut self, c: Rune) -> R<()> {
        insure(self.n() + 1)?;
        self.s.push(c);
        Ok(())
    }
    pub fn insert(&mut self, q: &[Rune], p0: usize) -> R<()> {
        insure(self.n() + q.len())?;
        self.s.splice(p0..p0, q.iter().copied());
        Ok(())
    }
    pub fn delete(&mut self, p1: usize, p2: usize) {
        self.s.drain(p1..p2);
    }
    /// `Strtoc`: UTF-8, stopping at an embedded NUL as C would.
    pub fn to_c(&self) -> String {
        let n = self.s.iter().position(|&c| c == 0).unwrap_or(self.s.len());
        utf::to_string(&self.s[..n])
    }
    /// `Strtoc` bytes, all runes including NULs (`strlen` callers trim).
    pub fn to_utf(&self) -> Vec<u8> {
        utf::runes_to_utf(&self.s)
    }
}

/// `Strcmp`, with its NUL fudge.
pub fn strcmp(a: &Str, b: &Str) -> i64 {
    let n = a.n().min(b.n());
    for i in 0..n {
        let c = a.s[i] as i64 - b.s[i] as i64;
        if c != 0 {
            return c;
        }
    }
    let i = a.n() as i64 - b.n() as i64;
    if i == 1 {
        if a.s[a.n() - 1] == 0 {
            return 0;
        }
    } else if i == -1 && b.s[b.n() - 1] == 0 {
        return 0;
    }
    i
}

/// `Strispre`: is `a` a prefix of `b`?
pub fn strispre(a: &Str, b: &Str) -> bool {
    let n = a.n().min(b.n());
    for i in 0..n {
        if a.s[i] != b.s[i] {
            return a.s[i] == 0;
        }
    }
    n == a.n()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nul_terminated_and_counted_strings_compare_equal() {
        let a = Str::from_c("abc");
        let mut b = Str::from_c("abc");
        b.addc(0).unwrap();
        assert_eq!(strcmp(&a, &b), 0);
        assert_eq!(strcmp(&b, &a), 0);
        assert!(strcmp(&Str::from_c("abd"), &a) > 0);
        assert!(strispre(&Str::from_c("ab"), &a));
        let mut p = Str::from_c("ab");
        p.addc(0).unwrap();
        assert!(strispre(&p, &a));
        assert!(!strispre(&Str::from_c("abx"), &a));
        let mut big = Str::new();
        for _ in 0..STRSIZE {
            big.addc('x' as u32).unwrap();
        }
        assert!(big.addc('x' as u32).is_err());
    }
}
