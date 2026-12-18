//! Harvey `samterm/rasp.c`: the terminal's partial copy of a file, a list
//! of sections that either hold their text or are holes still to fetch.

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Section {
    pub nrunes: i64,
    pub text: Option<Vec<char>>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Rasp {
    pub nrunes: i64,
    pub sect: Vec<Section>,
}

impl Rasp {
    pub fn clear(&mut self) {
        self.sect.clear();
    }

    fn splitsect(&mut self, s: usize, n0: i64) {
        assert!(s < self.sect.len(), "splitsect");
        let old = &mut self.sect[s];
        let next = Section {
            nrunes: old.nrunes - n0,
            text: old.text.as_mut().map(|t| t.split_off(n0 as usize)),
        };
        old.nrunes = n0;
        self.sect.insert(s + 1, next);
    }

    /// Find the section holding `q` from section `s` at offset `p`, splitting
    /// so `q` starts one.
    fn findsect(&mut self, mut s: usize, mut p: i64, q: i64) -> usize {
        assert!(s < self.sect.len() || p == q, "findsect");
        while s < self.sect.len() && p + self.sect[s].nrunes <= q {
            p += self.sect[s].nrunes;
            s += 1;
        }
        if p != q {
            self.splitsect(s, q - p);
            s += 1;
        }
        s
    }

    pub fn resize(&mut self, a: i64, old: i64, new: i64) {
        let s = self.findsect(0, 0, a);
        let t = self.findsect(s, a, a + old);
        self.sect.drain(s..t);
        if new > 0 {
            self.sect.insert(s, Section { nrunes: new, text: None });
        }
        self.nrunes += new - old;
    }

    pub fn data(&mut self, p0: i64, p1: i64, cp: &[char]) {
        let s = self.findsect(0, 0, p0);
        let t = self.findsect(s, p0, p1);
        for i in s..t {
            assert!(self.sect[i].text.is_none(), "rdata");
        }
        self.sect.drain(s..t);
        let n = p1 - p0;
        self.sect.insert(s, Section { nrunes: n, text: Some(cp[..n as usize].to_vec()) });
    }

    pub fn clean(&mut self) {
        let mut s = 0;
        while s < self.sect.len() {
            while s + 1 < self.sect.len()
                && self.sect[s].text.is_some() == self.sect[s + 1].text.is_some()
            {
                if self.sect[s].text.is_some() {
                    if self.sect[s].nrunes + self.sect[s + 1].nrunes
                        > crate::mesg::TBLOCKSIZE as i64
                    {
                        break;
                    }
                    let more = self.sect[s + 1].text.take().unwrap_or_default();
                    self.sect[s].text.as_mut().unwrap().extend(more);
                }
                self.sect[s].nrunes += self.sect[s + 1].nrunes;
                self.sect.remove(s + 1);
            }
            s += 1;
        }
    }

    /// `rload`: the text held in `p0..p1`, holes skipped.
    pub fn load(&self, mut p0: i64, p1: i64) -> Vec<char> {
        let mut out = Vec::new();
        let (mut p, mut s) = (0i64, 0usize);
        while s < self.sect.len() && p + self.sect[s].nrunes <= p0 {
            p += self.sect[s].nrunes;
            s += 1;
        }
        while p < p1 && s < self.sect.len() {
            let sec = &self.sect[s];
            if let Some(t) = &sec.text {
                let mut n = sec.nrunes - (p0 - p);
                if n > p1 - p0 {
                    n = p1 - p0;
                }
                let a = (p0 - p) as usize;
                out.extend_from_slice(&t[a..a + n.max(0) as usize]);
            }
            p += sec.nrunes;
            p0 = p;
            s += 1;
        }
        out
    }

    pub fn missing(&self, mut p0: i64, p1: i64) -> i64 {
        let (mut p, mut s, mut nm) = (0i64, 0usize, 0i64);
        while s < self.sect.len() && p + self.sect[s].nrunes <= p0 {
            p += self.sect[s].nrunes;
            s += 1;
        }
        while p < p1 && s < self.sect.len() {
            let sec = &self.sect[s];
            if sec.text.is_none() {
                let mut n = sec.nrunes - (p0 - p);
                if n > p1 - p0 {
                    n = p1 - p0;
                }
                nm += n;
            }
            p += sec.nrunes;
            p0 = p;
            s += 1;
        }
        nm
    }

    pub fn contig(&self, mut p0: i64, p1: i64, text: bool) -> i64 {
        let (mut p, mut s, mut np) = (0i64, 0usize, 0i64);
        while s < self.sect.len() && p + self.sect[s].nrunes <= p0 {
            p += self.sect[s].nrunes;
            s += 1;
        }
        while p < p1 && s < self.sect.len() && self.sect[s].text.is_some() == text {
            let mut n = self.sect[s].nrunes - (p0 - p);
            if n > p1 - p0 {
                n = p1 - p0;
            }
            np += n;
            p += self.sect[s].nrunes;
            p0 = p;
            s += 1;
        }
        np
    }

    /// `raspc`.
    pub fn c(&self, p: i64) -> i64 {
        self.load(p, p + 1).first().map_or(0, |&c| c as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holes_fill_and_merge() {
        let mut r = Rasp::default();
        r.resize(0, 0, 10);
        assert_eq!(r.missing(0, 10), 10);
        let t: Vec<char> = "abcde".chars().collect();
        r.data(2, 7, &t);
        assert_eq!(r.contig(2, 10, true), 5);
        assert_eq!(r.load(0, 10), t);
        assert_eq!(r.c(3), 'b' as i64);
        r.resize(4, 2, 0);
        r.clean();
        assert_eq!(r.nrunes, 8);
        assert_eq!(r.load(0, 8).iter().collect::<String>(), "abe");
        r.data(0, 2, &['x', 'y']);
        r.data(5, 8, &['1', '2', '3']);
        r.clean();
        assert_eq!(r.sect.len(), 1);
        assert_eq!(r.load(0, 8).iter().collect::<String>(), "xyabe123");
    }
}
