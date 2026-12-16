//! Harvey `sam/xec.c`: executing commands.

use super::cmd::{Addr, CD, CMDTAB, Cmd, Defaddr, lookup};
use super::error::{Err, R, error};
use super::file::FileId;
use super::string::Str;
use super::{Address, BLOCKSIZE, Posn, Range, Sam};
use crate::mesg::Hmesg;
use crate::utf;

impl Sam {
    pub fn resetxec(&mut self) {
        self.glooping = 0;
        self.nest = 0;
    }

    pub fn cmdexec(&mut self, mut f: Option<FileId>, cp: &Cmd) -> R<bool> {
        if let Some(ff) = f
            && self.f(ff).unread
        {
            self.load(ff)?;
        }
        if f.is_none()
            && cp.addr.as_ref().is_none_or(|a| a.typ != '"' as u32)
            && !utf::utfrune("bBnqUXY!", cp.cmdc)
            && cp.cmdc != CD
            && !(cp.cmdc == 'D' as u32 && cp.text.is_some())
        {
            return Err(error(Err::Enofile));
        }
        let i = lookup(cp.cmdc);
        if let Some(i) = i
            && CMDTAB[i].defaddr != Defaddr::No
        {
            let deftype = if CMDTAB[i].defaddr == Defaddr::All { '*' } else { '.' } as u32;
            let def = Addr { typ: deftype, ..Default::default() };
            let ap: Option<Addr> = match cp.addr.as_deref() {
                None if cp.cmdc != '\n' as u32 => Some(def),
                Some(a) if a.typ == '"' as u32 && a.next.is_none() && cp.cmdc != '\n' as u32 => {
                    let mut a = a.clone();
                    a.next = Some(Box::new(def));
                    Some(a)
                }
                other => other.cloned(),
            };
            if let Some(ap) = ap {
                let base = match f {
                    Some(ff) => self.f(ff).dot,
                    None => Address::default(),
                };
                self.addr = self.address(&ap, base, 0)?;
                f = self.addr.f;
            }
        }
        self.current(f);
        if cp.cmdc == '{' as u32 {
            let ff = f.expect("{");
            let a = match cp.addr.as_deref() {
                Some(ap) => {
                    let d = self.f(ff).dot;
                    self.address(ap, d, 0)?
                }
                None => self.f(ff).dot,
            };
            let mut c = cp.ccmd.as_deref();
            while let Some(cc) = c {
                let af = a.f.expect("{ file");
                self.fm(af).dot = a;
                self.cmdexec(Some(af), cc)?;
                c = cc.next.as_deref();
            }
            return Ok(true);
        }
        let Some(_) = i else { return Ok(true) };
        self.dispatch(f, cp)
    }

    fn dispatch(&mut self, f: Option<FileId>, cp: &Cmd) -> R<bool> {
        let c = cp.cmdc;
        if c == CD {
            self.cd(cp.text.as_ref().expect("cd"))?;
            return Ok(true);
        }
        let ff = || f.expect("command needs a file");
        match char::from_u32(c).unwrap_or('\0') {
            '\n' => self.nl_cmd(ff(), cp),
            'a' => self.append(ff(), cp, self.addr.r.p2),
            'b' | 'B' => {
                let t = cp.text.as_ref().expect("b");
                let g = if c == 'b' as u32 { self.tofile(t)? } else { self.getfile(t)? };
                if self.f(g).unread {
                    self.load(g)?;
                } else if self.nest == 0 {
                    self.filename(g);
                }
                Ok(true)
            }
            'c' => {
                let f = ff();
                self.logdelete(f, self.addr.r.p1, self.addr.r.p2)?;
                let p2 = self.addr.r.p2;
                self.fm(f).ndot.r = Range::new(p2, p2);
                self.append(f, cp, p2)
            }
            'd' => {
                let f = ff();
                self.logdelete(f, self.addr.r.p1, self.addr.r.p2)?;
                let p1 = self.addr.r.p1;
                self.fm(f).ndot.r = Range::new(p1, p1);
                Ok(true)
            }
            'D' => {
                self.closefiles(f, cp.text.as_ref().expect("D"))?;
                Ok(true)
            }
            'e' | 'r' => {
                let f = ff();
                if self.getname(Some(f), cp.text.as_ref(), c == 'e' as u32)? == 0 {
                    return Err(error(Err::Enoname));
                }
                self.edit(f, c)?;
                Ok(true)
            }
            'f' => {
                let f = ff();
                self.getname(Some(f), cp.text.as_ref(), true)?;
                self.filename(f);
                Ok(true)
            }
            'g' | 'v' => {
                let f = ff();
                assert!(Some(f) == self.addr.f, "g_cmd f!=addr.f");
                self.compile(cp.re.as_ref().expect("g"))?;
                if self.execute(f, self.addr.r.p1, self.addr.r.p2)? ^ (c == 'v' as u32) {
                    self.fm(f).dot = self.addr;
                    return self.cmdexec(Some(f), cp.ccmd.as_deref().expect("g cmd"));
                }
                Ok(true)
            }
            'i' => self.append(ff(), cp, self.addr.r.p1),
            'k' => {
                let f = ff();
                self.fm(f).mark = self.addr.r;
                Ok(true)
            }
            'm' | 't' => {
                let f = ff();
                let d = self.f(f).dot;
                let addr2 = self.address(cp.caddr.as_deref().expect("m"), d, 0)?;
                if c == 'm' as u32 {
                    self.move_(f, addr2)?;
                } else {
                    self.copy(f, addr2)?;
                }
                Ok(true)
            }
            'n' => {
                for g in self.file.clone() {
                    if Some(g) == self.cmd {
                        continue;
                    }
                    self.genstr = self.f(g).name.clone();
                    self.filename(g);
                }
                Ok(true)
            }
            'p' => self.display(ff()),
            'q' => {
                self.trytoquit()?;
                if self.downloaded {
                    self.out_t0(Hmesg::Hexit);
                    return Ok(true);
                }
                Ok(false)
            }
            's' => self.s_cmd(ff(), cp),
            'u' => {
                let mut n = cp.num;
                if n >= 0 {
                    while n > 0 && self.undo(true)? {
                        n -= 1;
                    }
                } else {
                    while n < 0 && self.undo(false)? {
                        n += 1;
                    }
                }
                Ok(true)
            }
            'w' => {
                let f = ff();
                let fseq = self.f(f).seq;
                if self.getname(Some(f), cp.text.as_ref(), false)? == 0 {
                    return Err(error(Err::Enoname));
                }
                if fseq == self.seq {
                    return Err(super::error::error_s(Err::Ewseq, &self.genc.clone()));
                }
                self.writef(f)?;
                Ok(true)
            }
            'x' | 'y' => {
                let f = ff();
                if cp.re.is_some() {
                    self.looper(f, cp, c == 'x' as u32)?;
                } else {
                    self.linelooper(f, cp)?;
                }
                Ok(true)
            }
            'X' | 'Y' => {
                self.filelooper(cp, c == 'X' as u32)?;
                Ok(true)
            }
            '!' | '>' | '<' | '|' => {
                let nest = self.nest != 0;
                let f = if c == '!' as u32 { f } else { Some(ff()) };
                self.plan9(f, c, cp.text.as_ref().expect("!"), nest)?;
                Ok(true)
            }
            '=' => {
                let t = cp.text.as_ref().expect("=");
                let charsonly = match t.n() {
                    1 => false,
                    2 if t.s[0] == '#' as u32 => true,
                    _ => return Err(error(Err::Enewline)),
                };
                self.printposn(ff(), charsonly);
                Ok(true)
            }
            _ => Ok(true),
        }
    }

    fn s_cmd(&mut self, f: FileId, cp: &Cmd) -> R<bool> {
        let mut n = cp.num;
        let mut op: Posn = -1;
        let mut didsub = false;
        let mut delta: Posn = 0;
        let text = cp.text.as_ref().expect("s rhs");
        self.compile(cp.re.as_ref().expect("s re"))?;
        let mut p1 = self.addr.r.p1;
        while p1 <= self.addr.r.p2 && self.execute(f, p1, self.addr.r.p2)? {
            let sel0 = self.sel[0];
            if sel0.p1 == sel0.p2 {
                if sel0.p1 == op {
                    p1 += 1;
                    continue;
                }
                p1 = sel0.p2 + 1;
            } else {
                p1 = sel0.p2;
            }
            op = sel0.p2;
            n -= 1;
            if n > 0 {
                continue;
            }
            self.genstr.zero();
            let mut i = 0;
            while i < text.n() {
                let mut c = text.s[i];
                if c == '\\' as u32 && i < text.n() - 1 {
                    i += 1;
                    c = text.s[i];
                    if ('1' as u32..='9' as u32).contains(&c) {
                        let j = (c - '0' as u32) as usize;
                        let s = self.sel[j];
                        if s.p2 - s.p1 > BLOCKSIZE as Posn {
                            return Err(error(Err::Elongtag));
                        }
                        let buf = self.f(f).b.read(s.p1 as usize, (s.p2 - s.p1) as usize);
                        let gn = self.genstr.n();
                        self.genstr.insert(&buf, gn)?;
                    } else {
                        self.genstr.addc(c)?;
                    }
                } else if c != '&' as u32 {
                    self.genstr.addc(c)?;
                } else {
                    let s = self.sel[0];
                    if s.p2 - s.p1 > BLOCKSIZE as Posn {
                        return Err(error(Err::Elongrhs));
                    }
                    let buf = self.f(f).b.read(s.p1 as usize, (s.p2 - s.p1) as usize);
                    let gn = self.genstr.n();
                    self.genstr.insert(&buf, gn)?;
                }
                i += 1;
            }
            let s = self.sel[0];
            if s.p1 != s.p2 {
                self.logdelete(f, s.p1, s.p2)?;
                delta -= s.p2 - s.p1;
            }
            if self.genstr.n() > 0 {
                let g = self.genstr.s.clone();
                self.loginsert(f, s.p2, &g)?;
                delta += g.len() as Posn;
            }
            didsub = true;
            if cp.flag == 0 {
                break;
            }
        }
        if !didsub && self.nest == 0 {
            return Err(error(Err::Enosub));
        }
        let a = self.addr.r;
        self.fm(f).ndot.r = Range::new(a.p1, a.p2 + delta);
        Ok(true)
    }

    fn nl_cmd(&mut self, f: FileId, cp: &Cmd) -> R<bool> {
        if cp.addr.is_none() {
            let d = self.f(f).dot;
            self.addr = self.lineaddr(0, d, -1)?;
            let a = self.lineaddr(0, d, 1)?;
            self.addr.r.p2 = a.r.p2;
            if self.addr.r == d.r {
                self.addr = self.lineaddr(1, d, 1)?;
            }
            self.display(f)
        } else if self.downloaded {
            let r = self.addr.r;
            self.moveto(f, r);
            Ok(true)
        } else {
            self.display(f)
        }
    }

    fn append(&mut self, f: FileId, cp: &Cmd, p: Posn) -> R<bool> {
        let t = cp.text.as_ref().expect("text");
        let mut s: &[u32] = &t.s;
        if let Some((&0, rest)) = s.split_last() {
            s = rest;
        }
        let s = s.to_vec();
        if !s.is_empty() {
            self.loginsert(f, p, &s)?;
        }
        self.fm(f).ndot.r = Range::new(p, p + s.len() as Posn);
        Ok(true)
    }

    pub fn display(&mut self, f: FileId) -> R<bool> {
        let mut p1 = self.addr.r.p1;
        let mut p2 = self.addr.r.p2;
        let nc = self.nc(f);
        if p2 > nc {
            let _ = writeln!(self.err, "bad display addr p1={p1} p2={p2} f->nc={nc}");
            p2 = nc;
        }
        while p1 < p2 {
            let np = (p2 - p1).min(BLOCKSIZE as Posn - 1);
            let buf = self.f(f).b.read(p1 as usize, np as usize);
            let c = Str::from_runes(&buf).to_c();
            if self.downloaded {
                self.termwrite(&c);
            } else {
                self.write1(c.as_bytes())?;
            }
            p1 += np;
        }
        self.fm(f).dot = self.addr;
        Ok(true)
    }

    fn looper(&mut self, f: FileId, cp: &Cmd, xy: bool) -> R<()> {
        let r = self.addr.r;
        let mut op = if xy { -1 } else { r.p1 };
        self.nest += 1;
        let re = cp.re.as_ref().expect("x re");
        self.compile(re)?;
        let mut p = r.p1;
        while p <= r.p2 {
            if !self.execute(f, p, r.p2)? {
                if xy || op > r.p2 {
                    break;
                }
                self.fm(f).dot.r = Range::new(op, r.p2);
                p = r.p2 + 1;
            } else {
                let s = self.sel[0];
                if s.p1 == s.p2 {
                    if s.p1 == op {
                        p += 1;
                        continue;
                    }
                    p = s.p2 + 1;
                } else {
                    p = s.p2;
                }
                if xy {
                    self.fm(f).dot.r = s;
                } else {
                    self.fm(f).dot.r = Range::new(op, s.p1);
                }
            }
            op = self.sel[0].p2;
            self.cmdexec(Some(f), cp.ccmd.as_deref().expect("x cmd"))?;
            self.compile(re)?;
        }
        self.nest -= 1;
        Ok(())
    }

    fn linelooper(&mut self, f: FileId, cp: &Cmd) -> R<()> {
        self.nest += 1;
        let r = self.addr.r;
        let mut a3 = Address { f: Some(f), r: Range::new(r.p1, r.p1) };
        let mut p = r.p1;
        while p < r.p2 {
            a3.r.p1 = a3.r.p2;
            let mut linesel;
            let first = if p != r.p1 {
                true
            } else {
                linesel = self.lineaddr(0, a3, 1)?.r;
                linesel.p2 == p
            };
            if first {
                linesel = self.lineaddr(1, a3, 1)?.r;
            } else {
                linesel = self.lineaddr(0, a3, 1)?.r;
            }
            if linesel.p1 >= r.p2 {
                break;
            }
            if linesel.p2 >= r.p2 {
                linesel.p2 = r.p2;
            }
            if linesel.p2 > linesel.p1 && linesel.p1 >= a3.r.p2 && linesel.p2 > a3.r.p2 {
                self.fm(f).dot.r = linesel;
                self.cmdexec(Some(f), cp.ccmd.as_deref().expect("x cmd"))?;
                a3.r = linesel;
                p = a3.r.p2;
                continue;
            }
            break;
        }
        self.nest -= 1;
        Ok(())
    }

    fn filelooper(&mut self, cp: &Cmd, xy: bool) -> R<()> {
        if self.glooping > 0 {
            self.glooping += 1;
            return Err(error(Err::EnestXY));
        }
        self.glooping += 1;
        self.nest += 1;
        self.settempfile();
        let cur = self.curfile;
        for f in self.tempfile.clone() {
            if Some(f) == self.cmd || self.files[f.0].is_none() {
                continue;
            }
            let hit = match cp.re.as_ref() {
                None => true,
                Some(re) => self.filematch(f, re)? == xy,
            };
            if hit {
                self.cmdexec(Some(f), cp.ccmd.as_deref().expect("X cmd"))?;
            }
        }
        if let Some(c) = cur
            && self.files[c.0].is_some()
            && self.whichmenu(c).is_some()
        {
            self.current(Some(c));
        }
        self.glooping -= 1;
        self.nest -= 1;
        Ok(())
    }
}

use std::io::Write;
