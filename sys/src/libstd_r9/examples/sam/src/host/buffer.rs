//! Harvey `sam/buff.c` and `disk.c`: a rune buffer.  Harvey pages blocks to a
//! temporary file; this one keeps the runes in memory behind a gap, with the
//! same insert/delete/read interface and the same `bufload` decoding.

use crate::utf::{self, Rune};

const GAP: usize = 1024;

#[derive(Clone, Debug, Default)]
pub struct Buffer {
    v: Vec<Rune>,
    gap0: usize,
    gap1: usize,
}

impl Buffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// `nc`: runes held.
    pub fn nc(&self) -> usize {
        self.v.len() - (self.gap1 - self.gap0)
    }

    fn move_gap(&mut self, q: usize) {
        if q < self.gap0 {
            let n = self.gap0 - q;
            self.v.copy_within(q..self.gap0, self.gap1 - n);
            self.gap0 = q;
            self.gap1 -= n;
        } else if q > self.gap0 {
            let n = q - self.gap0;
            self.v.copy_within(self.gap1..self.gap1 + n, self.gap0);
            self.gap0 += n;
            self.gap1 += n;
        }
    }

    pub fn insert(&mut self, q0: usize, s: &[Rune]) {
        assert!(q0 <= self.nc(), "internal error: bufinsert");
        if s.is_empty() {
            return;
        }
        self.move_gap(q0);
        if self.gap1 - self.gap0 < s.len() {
            let grow = s.len() + GAP + self.v.len() / 4;
            let tail = self.v.len() - self.gap1;
            self.v.resize(self.v.len() + grow, 0);
            let newgap1 = self.v.len() - tail;
            self.v.copy_within(self.gap1..self.gap1 + tail, newgap1);
            self.gap1 = newgap1;
        }
        self.v[self.gap0..self.gap0 + s.len()].copy_from_slice(s);
        self.gap0 += s.len();
    }

    pub fn delete(&mut self, q0: usize, q1: usize) {
        assert!(q0 <= q1 && q1 <= self.nc(), "internal error: bufdelete");
        self.move_gap(q0);
        self.gap1 += q1 - q0;
    }

    pub fn readc(&self, q: usize) -> Rune {
        if q < self.gap0 { self.v[q] } else { self.v[q + self.gap1 - self.gap0] }
    }

    pub fn read(&self, q0: usize, n: usize) -> Vec<Rune> {
        assert!(q0 + n <= self.nc(), "bufread: internal error");
        let mut out = Vec::with_capacity(n);
        let end = q0 + n;
        if q0 < self.gap0 {
            out.extend_from_slice(&self.v[q0..end.min(self.gap0)]);
        }
        if end > self.gap0 {
            let a = q0.max(self.gap0) + self.gap1 - self.gap0;
            let b = end + self.gap1 - self.gap0;
            out.extend_from_slice(&self.v[a..b]);
        }
        out
    }

    pub fn reset(&mut self) {
        self.v.clear();
        self.gap0 = 0;
        self.gap1 = 0;
    }

    /// `bufload`: decode UTF-8 from `src` into the buffer at `q0`, eliding
    /// NULs; returns the runes added.
    pub fn load(
        &mut self,
        q0: usize,
        src: &mut dyn std::io::Read,
        nulls: &mut bool,
    ) -> std::io::Result<usize> {
        let mut data = Vec::new();
        src.read_to_end(&mut data)?;
        let r = cvttorunes(&data, nulls);
        self.insert(q0, &r);
        Ok(r.len())
    }
}

/// `cvttorunes` over a whole input: NULs are dropped and flagged.
pub fn cvttorunes(p: &[u8], nulls: &mut bool) -> Vec<Rune> {
    let mut out = Vec::with_capacity(p.len());
    let mut j = 0;
    while j < p.len() {
        let (r, w) = if p[j] < 0x80 { (p[j] as Rune, 1) } else { utf::chartorune(&p[j..]) };
        j += w;
        if r != 0 {
            out.push(r);
        } else {
            *nulls = true;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gap_buffer_edits() {
        let mut b = Buffer::new();
        b.insert(0, &utf::runes("hello world"));
        b.insert(5, &utf::runes(","));
        b.delete(0, 1);
        b.insert(0, &utf::runes("J"));
        assert_eq!(utf::to_string(&b.read(0, b.nc())), "Jello, world");
        assert_eq!(b.readc(6), ' ' as u32);
        b.delete(3, b.nc());
        assert_eq!(utf::to_string(&b.read(0, 3)), "Jel");
        let mut nulls = false;
        assert_eq!(cvttorunes(b"a\0b", &mut nulls), vec![97, 98]);
        assert!(nulls);
    }
}
