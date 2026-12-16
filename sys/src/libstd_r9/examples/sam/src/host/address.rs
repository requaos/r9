//! Harvey `sam/address.c`: evaluating addresses.

use super::cmd::Addr;
use super::error::{Err, R, error};
use super::file::FileId;
use super::string::Str;
use super::{Address, INFINITY, Posn, Range, Sam};

impl Sam {
    pub fn compile(&mut self, s: &Str) -> R<()> {
        self.re.compile(s)
    }

    pub fn execute(&mut self, f: FileId, startp: Posn, eof: Posn) -> R<bool> {
        let Sam { re, files, sel, .. } = self;
        let b = &files[f.0].as_ref().expect("execute").b;
        re.execute(b, sel, startp, eof)
    }

    pub fn bexecute(&mut self, f: FileId, startp: Posn) -> R<bool> {
        let Sam { re, files, sel, .. } = self;
        let b = &files[f.0].as_ref().expect("bexecute").b;
        re.bexecute(b, sel, startp)
    }

    pub fn address(&mut self, ap: &Addr, mut a: Address, mut sign: i32) -> R<Address> {
        let mut f = a.f;
        let mut ap = ap;
        loop {
            match char::from_u32(ap.typ).unwrap_or('\0') {
                'l' => a = self.lineaddr(ap.num, a, sign)?,
                '#' => a = self.charaddr(ap.num, a, sign)?,
                '.' => a = self.f(f.expect("address .")).dot,
                '$' => {
                    let nc = self.nc(f.expect("address $"));
                    a.r = Range::new(nc, nc);
                }
                '\'' => a.r = self.f(f.expect("address '")).mark,
                c @ ('?' | '/') => {
                    if c == '?' {
                        sign = -sign;
                        if sign == 0 {
                            sign = -1;
                        }
                    }
                    let ff = f.expect("address /");
                    let p = if sign >= 0 { a.r.p2 } else { a.r.p1 };
                    self.nextmatch(ff, ap.re.as_ref().expect("re"), p, sign)?;
                    a.r = self.sel[0];
                }
                '"' => {
                    let m = self.matchfile(ap.re.as_ref().expect("re"))?;
                    a = self.f(m).dot;
                    f = a.f;
                    if self.f(m).unread {
                        self.load(m)?;
                    }
                }
                '*' => {
                    a.r = Range::new(0, self.nc(f.expect("address *")));
                    return Ok(a);
                }
                c @ (',' | ';') => {
                    let a1 = match ap.left.as_deref() {
                        Some(l) => self.address(l, a, 0)?,
                        None => Address { f: a.f, r: Range::new(0, 0) },
                    };
                    if c == ';' {
                        f = a1.f;
                        a = a1;
                        if let Some(ff) = f {
                            self.fm(ff).dot = a1;
                        }
                    }
                    let a2 = match ap.next.as_deref() {
                        Some(n) => self.address(n, a, 0)?,
                        None => {
                            let nc = self.nc(f.expect("address ,"));
                            Address { f: a.f, r: Range::new(nc, nc) }
                        }
                    };
                    if a1.f != a2.f {
                        return Err(error(Err::Eorder));
                    }
                    a = Address { f: a1.f, r: Range::new(a1.r.p1, a2.r.p2) };
                    if a.r.p2 < a.r.p1 {
                        return Err(error(Err::Eorder));
                    }
                    return Ok(a);
                }
                c @ ('+' | '-') => {
                    sign = if c == '-' { -1 } else { 1 };
                    let n = ap.next.as_deref();
                    if n.is_none_or(|n| n.typ == '+' as u32 || n.typ == '-' as u32) {
                        a = self.lineaddr(1, a, sign)?;
                    }
                }
                _ => panic!("address"),
            }
            match ap.next.as_deref() {
                Some(n) => ap = n,
                None => return Ok(a),
            }
        }
    }

    pub fn nextmatch(&mut self, f: FileId, r: &Str, mut p: Posn, sign: i32) -> R<()> {
        self.compile(r)?;
        if sign >= 0 {
            if !self.execute(f, p, INFINITY)? {
                return Err(error(Err::Esearch));
            }
            if self.sel[0].p1 == self.sel[0].p2 && self.sel[0].p1 == p {
                p += 1;
                if p > self.nc(f) {
                    p = 0;
                }
                assert!(self.execute(f, p, INFINITY)?, "address");
            }
        } else {
            if !self.bexecute(f, p)? {
                return Err(error(Err::Esearch));
            }
            if self.sel[0].p1 == self.sel[0].p2 && self.sel[0].p2 == p {
                p -= 1;
                if p < 0 {
                    p = self.nc(f);
                }
                assert!(self.bexecute(f, p)?, "address");
            }
        }
        Ok(())
    }

    pub fn matchfile(&mut self, r: &Str) -> R<FileId> {
        let mut found = None;
        for f in self.file.clone() {
            if Some(f) == self.cmd {
                continue;
            }
            if self.filematch(f, r)? {
                if found.is_some() {
                    return Err(error(Err::Emanyfiles));
                }
                found = Some(f);
            }
        }
        found.ok_or_else(|| error(Err::Efsearch))
    }

    /// Match `r` against the file's menu line, `" '"[mod] "-+"[rasp] " ."[cur] name`.
    pub fn filematch(&mut self, f: FileId, r: &Str) -> R<bool> {
        let (a, b, c) = self.menuflags(f);
        let line = format!("{a}{b}{c} {}\n", self.f(f).name.to_c());
        let t = Str::from_c(&line);
        self.genstr.duplstr(&t)?;
        let menu = match self.menu {
            Some(m) => m,
            None => {
                let m = self.fileopen();
                self.menu = Some(m);
                m
            }
        };
        let g = self.genstr.s.clone();
        let mf = self.fm(menu);
        mf.b.reset();
        mf.b.insert(0, &g);
        self.compile(r)?;
        let nc = self.nc(menu);
        self.execute(menu, 0, nc)
    }

    pub fn charaddr(&self, l: Posn, mut addr: Address, sign: i32) -> R<Address> {
        if sign == 0 {
            addr.r = Range::new(l, l);
        } else if sign < 0 {
            addr.r.p1 -= l;
            addr.r.p2 = addr.r.p1;
        } else {
            addr.r.p2 += l;
            addr.r.p1 = addr.r.p2;
        }
        if addr.r.p1 < 0 || addr.r.p2 > self.nc(addr.f.expect("charaddr")) {
            return Err(error(Err::Erange));
        }
        Ok(addr)
    }

    pub fn lineaddr(&self, l: Posn, addr: Address, sign: i32) -> R<Address> {
        let f = addr.f.expect("lineaddr");
        let nc = self.nc(f);
        let rd = |p: Posn| self.filereadc(f, p);
        let mut a = Address { f: Some(f), r: Range::default() };
        let mut p;
        if sign >= 0 {
            if l == 0 {
                if sign == 0 || addr.r.p2 == 0 {
                    a.r = Range::new(0, 0);
                    return Ok(a);
                }
                a.r.p1 = addr.r.p2;
                p = addr.r.p2 - 1;
            } else {
                let mut n;
                if sign == 0 || addr.r.p2 == 0 {
                    p = 0;
                    n = 1;
                } else {
                    p = addr.r.p2 - 1;
                    n = (rd(p) == '\n' as i64) as Posn;
                    p += 1;
                }
                while n < l {
                    if p >= nc {
                        return Err(error(Err::Erange));
                    }
                    let c = rd(p);
                    p += 1;
                    if c == '\n' as i64 {
                        n += 1;
                    }
                }
                a.r.p1 = p;
            }
            while p < nc {
                let c = rd(p);
                p += 1;
                if c == '\n' as i64 {
                    break;
                }
            }
            a.r.p2 = p;
        } else {
            p = addr.r.p1;
            if l == 0 {
                a.r.p2 = addr.r.p1;
            } else {
                let mut n = 0;
                while n < l {
                    if p == 0 {
                        n += 1;
                        if n != l {
                            return Err(error(Err::Erange));
                        }
                    } else {
                        let c = rd(p - 1);
                        if c != '\n' as i64 {
                            p -= 1;
                        } else {
                            n += 1;
                            if n != l {
                                p -= 1;
                            }
                        }
                    }
                }
                a.r.p2 = p;
                if p > 0 {
                    p -= 1;
                }
            }
            while p > 0 && rd(p - 1) != '\n' as i64 {
                p -= 1;
            }
            a.r.p1 = p;
        }
        Ok(a)
    }
}
