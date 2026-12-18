//! Harvey `sam/mesg.c` (the host end of the terminal protocol) and
//! `moveto.c` (dot, origin and double-click).

use super::error::{Err, Hiccough, R, error};
use super::file::FileId;
use super::string::Str;
use super::{BLOCKSIZE, LEFT, Posn, RIGHT, Range, SAMNAME, Sam};
use crate::mesg::{DATASIZE, Hmesg, Out, SNARFSIZE, TBLOCKSIZE, Tmesg, inlong, inshort, invlong};
use crate::utf::{self, Rune};

const CHARSHIFT: Posn = 128;

impl Sam {
    /// `rcvchar`: one byte from the terminal, read 64 at a time.
    pub fn rcvchar(&mut self) -> i64 {
        if self.rcvi >= self.rcvbuf.len() {
            let mut buf = [0u8; 64];
            let n = loop {
                match self.input.read(&mut buf) {
                    Ok(n) => break n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break 0,
                }
            };
            if n == 0 {
                return -1;
            }
            self.rcvbuf = buf[..n].to_vec();
            self.rcvi = 0;
        }
        self.rcvi += 1;
        self.rcvbuf[self.rcvi - 1] as i64
    }

    /// `rcv`: read until one message is handled; false at end of file.
    pub fn rcv(&mut self) -> R<bool> {
        loop {
            let c = self.rcvchar();
            if c == -1 {
                return Ok(false);
            }
            match self.rd.push(c as u8) {
                Ok(None) => {}
                Ok(Some(m)) => return self.inmesg(m.type_, &m.data),
                Err(_) => panic!("count>DATASIZE"),
            }
        }
    }

    fn whichfile(&self, tag: i64) -> R<FileId> {
        self.file.iter().copied().find(|&f| self.f(f).tag == tag).ok_or(Hiccough(None))
    }

    #[allow(unused_assignments)]
    pub fn inmesg(&mut self, type_: u8, d: &[u8]) -> R<bool> {
        let Some(t) = Tmesg::from_u8(type_) else {
            let _ = writeln!(self.err, "unknown type {type_}");
            panic!("rcv unknown");
        };
        let mut inp = 0usize;
        macro_rules! short {
            () => {{
                let v = inshort(d, inp);
                inp += 2;
                v
            }};
        }
        macro_rules! long {
            () => {{
                let v = inlong(d, inp);
                inp += 4;
                v
            }};
        }
        macro_rules! vlong {
            () => {{
                let v = invlong(d, inp);
                inp += 8;
                v
            }};
        }
        match t {
            Tmesg::Tversion => self.tversion = short!(),
            Tmesg::Tstartcmdfile => {
                let v = vlong!();
                self.genstr.dupl(&utf::runes(SAMNAME))?;
                let cmd = self.newfile();
                self.cmd = Some(cmd);
                self.fm(cmd).unread = false;
                let tag = self.f(cmd).tag;
                self.out_tsv(Hmesg::Hbindname, tag, v);
                self.out_ts(Hmesg::Hcurrent, tag);
                let g = self.genstr.clone();
                self.logsetname(cmd, &g)?;
                self.fm(cmd).rasp = Some(super::file::PList::default());
                self.fm(cmd).mod_ = false;
                if self.cmdstr.n() > 0 {
                    let s = self.cmdstr.s.clone();
                    self.loginsert(cmd, 0, &s)?;
                    self.cmdstr.zero();
                }
                self.fileupdate(cmd, false, true)?;
                self.out_t0(Hmesg::Hunlock);
            }
            Tmesg::Tcheck => {
                let f = self.whichfile(short!())?;
                let tag = self.f(f).tag;
                self.out_ts(Hmesg::Hcheck, tag);
            }
            Tmesg::Trequest => {
                let f = self.whichfile(short!())?;
                let mut p0 = long!();
                let mut p1 = p0 + short!();
                assert!(!self.f(f).unread, "Trequest: unread");
                let nc = self.nc(f);
                p1 = p1.min(nc);
                p0 = p0.min(nc);
                let (r, buf) = if p0 == p1 {
                    (Range::new(p0, p0), Vec::new())
                } else {
                    let r =
                        super::file::rdata(self.fm(f).rasp.as_mut().expect("rasp"), p0, p1 - p0);
                    (r, self.f(f).b.read(r.p1 as usize, (r.p2 - r.p1) as usize))
                };
                let tag = self.f(f).tag;
                let mut s = Str::from_runes(&buf);
                s.s.push(0);
                self.out_tsl_s(Hmesg::Hdata, tag, r.p1, &s);
            }
            Tmesg::Torigin => {
                let s = short!();
                let l = long!();
                let l1 = long!();
                let f = self.whichfile(s)?;
                self.lookorigin(f, l, l1);
            }
            Tmesg::Tstartfile => {
                self.termlocked += 1;
                let f = self.whichfile(short!())?;
                if self.f(f).rasp.is_none() {
                    self.fm(f).rasp = Some(super::file::PList::default());
                }
                self.current(Some(f));
                let tag = self.f(f).tag;
                let v = vlong!();
                self.out_tsv(Hmesg::Hbindname, tag, v);
                self.out_ts(Hmesg::Hcurrent, tag);
                if self.f(f).unread {
                    self.load(f)?;
                } else {
                    let nc = self.nc(f);
                    if nc > 0 {
                        super::file::rgrow(self.fm(f).rasp.as_mut().unwrap(), 0, nc);
                        self.out_tsll(Hmesg::Hgrow, tag, 0, nc);
                    }
                    self.out_ts(Hmesg::Hcheck0, tag);
                    let d = self.f(f).dot.r;
                    self.moveto(f, d);
                }
            }
            Tmesg::Tworkfile => {
                let f = self.whichfile(short!())?;
                self.current(Some(f));
                let p1 = long!();
                let p2 = long!();
                let ff = self.fm(f);
                ff.dot.r = Range::new(p1, p2);
                ff.tdot = ff.dot.r;
            }
            Tmesg::Ttype => {
                let f = self.whichfile(short!())?;
                let p0 = long!();
                let s = utf::utf_to_runes(&d[inp.min(d.len())..]);
                let i = s.len() as Posn;
                self.loginsert(f, p0, &s)?;
                if self.fileupdate(f, false, false)? {
                    self.seq += 1;
                }
                if Some(f) == self.cmd
                    && p0 == self.nc(f) - i
                    && i > 0
                    && s[s.len() - 1] == '\n' as u32
                {
                    self.termlocked += 1;
                    self.termcommand()?;
                }
                let ff = self.fm(f);
                ff.dot.r = Range::new(p0 + i, p0 + i);
                ff.tdot = ff.dot.r;
            }
            Tmesg::Tcut => {
                let f = self.whichfile(short!())?;
                let p0 = long!();
                let p1 = long!();
                self.logdelete(f, p0, p1)?;
                if self.fileupdate(f, false, false)? {
                    self.seq += 1;
                }
                let ff = self.fm(f);
                ff.dot.r = Range::new(p0, p0);
                ff.tdot = ff.dot.r;
            }
            Tmesg::Tpaste => {
                let f = self.whichfile(short!())?;
                let p0 = long!();
                let n = self.snarfbuf.nc();
                let mut l = 0;
                while l < n {
                    let m = (n - l).min(BLOCKSIZE);
                    let buf = self.snarfbuf.read(l, m);
                    self.loginsert(f, p0, &buf)?;
                    l += m;
                }
                if self.fileupdate(f, false, true)? {
                    self.seq += 1;
                }
                let ff = self.fm(f);
                ff.dot.r = Range::new(p0, p0 + n as Posn);
                ff.tdot.p1 = -1;
                self.telldot(f);
                let tag = self.f(f).tag;
                self.out_ts(Hmesg::Hunlockfile, tag);
            }
            Tmesg::Tsnarf => {
                let i = short!();
                let p0 = long!();
                let p1 = long!();
                let f = self.whichfile(i)?;
                self.snarf(f, p0, p1);
            }
            Tmesg::Tstartnewfile => {
                let v = vlong!();
                self.genstr.dupl(&[0])?;
                let f = self.newfile();
                self.fm(f).rasp = Some(super::file::PList::default());
                let tag = self.f(f).tag;
                self.out_tsv(Hmesg::Hbindname, tag, v);
                let g = self.genstr.clone();
                self.logsetname(f, &g)?;
                self.out_ts(Hmesg::Hcurrent, tag);
                self.current(Some(f));
                self.load(f)?;
            }
            Tmesg::Twrite => {
                self.termlocked += 1;
                let f = self.whichfile(short!())?;
                self.addr.r = Range::new(0, self.nc(f));
                self.addr.f = Some(f);
                if self.f(f).name.at(0) == 0 {
                    return Err(error(Err::Enoname));
                }
                self.genstr = self.f(f).name.clone();
                self.writef(f)?;
            }
            Tmesg::Tclose => {
                self.termlocked += 1;
                let f = self.whichfile(short!())?;
                self.current(Some(f));
                self.trytoclose(f)?;
                self.delete(f);
            }
            Tmesg::Tlook => {
                let f = self.whichfile(short!())?;
                self.termlocked += 1;
                let p0 = long!();
                let p1 = long!();
                self.setgenstr(f, p0, p1)?;
                let mut l = 0;
                while l < self.genstr.n() {
                    let c = self.genstr.s[l];
                    if utf::utfrune(".*+?(|)\\[]^$", c) {
                        self.genstr.insert(&['\\' as u32], l)?;
                        l += 1;
                    }
                    l += 1;
                }
                self.genstr.addc(0)?;
                let g = self.genstr.clone();
                self.nextmatch(f, &g, p1, 1)?;
                let s = self.sel[0];
                self.moveto(f, s);
            }
            Tmesg::Tsearch => {
                self.termlocked += 1;
                let Some(c) = self.curfile else { return Err(error(Err::Enofile)) };
                assert!(self.lastpat.at(0) != 0, "Tsearch");
                let lp = self.lastpat.clone();
                let p = self.f(c).dot.r.p2;
                self.nextmatch(c, &lp, p, 1)?;
                let s = self.sel[0];
                self.moveto(c, s);
            }
            Tmesg::Tsend => {
                self.termlocked += 1;
                let _ = short!();
                let p0 = long!();
                let p1 = long!();
                let cmd = self.cmd.expect("Tsend");
                self.setgenstr(cmd, p0, p1)?;
                self.snarfbuf.reset();
                let g = self.genstr.s.clone();
                self.snarfbuf.insert(0, &g);
                self.out_tl(Hmesg::Hsnarflen, g.len() as Posn);
                if self.genstr.s.last() != Some(&('\n' as u32)) {
                    self.genstr.addc('\n' as u32)?;
                }
                let g = self.genstr.s.clone();
                let nc = self.nc(cmd);
                self.loginsert(cmd, nc, &g)?;
                self.fileupdate(cmd, false, true)?;
                let nc = self.nc(cmd);
                self.fm(cmd).dot.r = Range::new(nc, nc);
                self.telldot(cmd);
                self.termcommand()?;
            }
            Tmesg::Tdclick => {
                let f = self.whichfile(short!())?;
                let p1 = long!();
                self.doubleclick(f, p1);
                self.fm(f).tdot = Range::new(p1, p1);
                self.telldot(f);
                let tag = self.f(f).tag;
                self.out_ts(Hmesg::Hunlockfile, tag);
            }
            Tmesg::Tstartsnarf => {
                if self.snarfbuf.nc() == 0 {
                    self.out_ts(Hmesg::Hsetsnarf, 0);
                    return Ok(true);
                }
                let mut m = self.snarfbuf.nc();
                if m > SNARFSIZE {
                    m = SNARFSIZE;
                    self.dprint("?warning: snarf buffer truncated\n");
                }
                let c = Str::from_runes(&self.snarfbuf.read(0, m)).to_c().into_bytes();
                self.out_ts(Hmesg::Hsetsnarf, c.len() as Posn);
                self.write1(&c)?;
            }
            Tmesg::Tsetsnarf => {
                let m = short!() as usize;
                if m > SNARFSIZE {
                    return Err(error(Err::Etoolong));
                }
                let mut c = Vec::with_capacity(m);
                for _ in 0..m {
                    c.push(self.rcvchar() as u8);
                }
                let s = utf::utf_to_runes(&c);
                self.snarfbuf.reset();
                self.snarfbuf.insert(0, &s);
                self.out_t0(Hmesg::Hunlock);
            }
            Tmesg::Tack => self.waitack = false,
            Tmesg::Tplumb => {
                let f = self.whichfile(short!())?;
                let mut p0 = long!();
                let mut p1 = long!();
                let name = self.f(f).name.to_c();
                let mut wdir = if name.starts_with('/') {
                    name
                } else {
                    let cwd = std::env::current_dir()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    super::file::cleanname(&format!("{cwd}/{name}"))
                };
                if let Some(i) = wdir.rfind('/') {
                    wdir.truncate(i);
                }
                let mut attr = Vec::new();
                if p1 <= p0 {
                    let p = p0;
                    let nc = self.nc(f);
                    let sep = |c: i64| c == ' ' as i64 || c == '\t' as i64 || c == '\n' as i64;
                    while p0 > 0 && !sep(self.filereadc(f, p0 - 1)) {
                        p0 -= 1;
                    }
                    while p1 < nc && !sep(self.filereadc(f, p1)) {
                        p1 += 1;
                    }
                    attr = crate::plumb::unpackattr(&format!("click={}", p - p0));
                }
                if p0 == p1 || p1 - p0 >= BLOCKSIZE as Posn {
                    return Ok(true);
                }
                self.setgenstr(f, p0, p1)?;
                let m = crate::plumb::Plumbmsg {
                    src: "sam".into(),
                    dst: String::new(),
                    wdir,
                    typ: "text".into(),
                    attr,
                    data: self.genstr.to_c().into_bytes(),
                };
                let c = crate::plumb::pack(&m);
                self.out_ts(Hmesg::Hplumb, c.len() as Posn);
                self.write1(&c)?;
            }
            Tmesg::Texit => {
                self.exited = true;
            }
        }
        Ok(true)
    }

    fn setgenstr(&mut self, f: FileId, p0: Posn, p1: Posn) -> R<()> {
        if p0 != p1 {
            if p1 - p0 >= TBLOCKSIZE as Posn {
                return Err(error(Err::Etoolong));
            }
            self.genstr.s = self.f(f).b.read(p0 as usize, (p1 - p0) as usize);
        } else {
            if self.snarfbuf.nc() == 0 {
                return Err(error(Err::Eempty));
            }
            if self.snarfbuf.nc() > TBLOCKSIZE {
                return Err(error(Err::Etoolong));
            }
            self.genstr.s = self.snarfbuf.read(0, self.snarfbuf.nc());
        }
        Ok(())
    }

    fn outsend(&mut self, m: Out) {
        let msg = m.finish();
        assert!(self.outdata.len() + msg.len() <= 2 * DATASIZE + 3 + DATASIZE, "outsend");
        self.outdata.extend_from_slice(&msg);
        if !self.outbuffered {
            let data = std::mem::take(&mut self.outdata);
            if self.out.write_all(&data).and_then(|_| self.out.flush()).is_err() {
                self.rescue();
            }
        }
    }

    pub fn out_t0(&mut self, t: Hmesg) {
        self.outsend(Out::start(t as u8));
    }

    pub fn out_tl(&mut self, t: Hmesg, l: Posn) {
        self.outsend(Out::start(t as u8).long(l));
    }

    pub fn out_ts(&mut self, t: Hmesg, s: i64) {
        self.outsend(Out::start(t as u8).short(s));
    }

    fn s_bytes(s: &Str) -> Vec<u8> {
        s.to_c().into_bytes()
    }

    pub fn out_ts_s(&mut self, t: Hmesg, s1: i64, s: &Str) {
        self.outsend(Out::start(t as u8).short(s1).bytes(&Self::s_bytes(s)));
    }

    pub fn out_tsl_s(&mut self, t: Hmesg, s1: i64, l1: Posn, s: &Str) {
        self.outsend(Out::start(t as u8).short(s1).long(l1).bytes(&Self::s_bytes(s)));
    }

    pub fn out_t_s(&mut self, t: Hmesg, s: &Str) {
        self.outsend(Out::start(t as u8).bytes(&Self::s_bytes(s)));
    }

    pub fn out_tsll_s(&mut self, t: Hmesg, s1: i64, l1: Posn, l2: Posn, s: &Str) {
        self.outsend(Out::start(t as u8).short(s1).long(l1).long(l2).bytes(&Self::s_bytes(s)));
    }

    pub fn out_tsll(&mut self, t: Hmesg, s: i64, l1: Posn, l2: Posn) {
        self.outsend(Out::start(t as u8).short(s).long(l1).long(l2));
    }

    pub fn out_tsl(&mut self, t: Hmesg, s: i64, l: Posn) {
        self.outsend(Out::start(t as u8).short(s).long(l));
    }

    pub fn out_tsv(&mut self, t: Hmesg, s: i64, v: i64) {
        self.outsend(Out::start(t as u8).short(s).vlong(v));
    }

    pub fn needoutflush(&self) -> bool {
        self.outdata.len() >= DATASIZE
    }

    /// `outflush`: send what is buffered and wait for the terminal's Tack.
    pub fn outflush(&mut self) {
        if self.outdata.is_empty() {
            return;
        }
        self.outbuffered = false;
        self.out_t0(Hmesg::Hack);
        self.waitack = true;
        while self.waitack {
            match self.rcv() {
                Ok(true) => {}
                Ok(false) => {
                    self.rescue();
                    self.exited = true;
                    self.waitack = false;
                }
                Err(_) => {}
            }
            if self.exited {
                break;
            }
        }
        self.outdata.clear();
        self.outbuffered = true;
    }

    // moveto.c

    pub fn moveto(&mut self, f: FileId, r: Range) {
        self.fm(f).dot.r = r;
        if self.f(f).rasp.is_some() {
            self.telldot(f);
            let (tag, p1) = (self.f(f).tag, self.f(f).dot.r.p1);
            self.out_tsl(Hmesg::Hmoveto, tag, p1);
        }
    }

    pub fn telldot(&mut self, f: FileId) {
        assert!(self.f(f).rasp.is_some(), "telldot");
        let ff = self.f(f);
        if ff.dot.r == ff.tdot {
            return;
        }
        let (tag, d) = (ff.tag, ff.dot.r);
        self.out_tsll(Hmesg::Hsetdot, tag, d.p1, d.p2);
        self.fm(f).tdot = d;
    }

    pub fn tellpat(&mut self) {
        let lp = self.lastpat.clone();
        self.out_t_s(Hmesg::Hsetpat, &lp);
        self.patset = false;
    }

    pub fn lookorigin(&mut self, f: FileId, mut p0: Posn, ls: Posn) {
        let nc = self.nc(f);
        if p0 > nc {
            p0 = nc;
        }
        let mut oldp0 = p0;
        let mut p = p0;
        let (mut nl, mut ncount, mut c) = (0, 0, 0i64);
        while c != -1 && nl < ls && ncount < ls * CHARSHIFT {
            p -= 1;
            c = self.filereadc(f, p);
            if c == '\n' as i64 {
                nl += 1;
                oldp0 = p0 - ncount;
            }
            ncount += 1;
        }
        if c == -1 {
            p0 = 0;
        } else if nl == 0 {
            p0 = if p0 >= CHARSHIFT / 2 { p0 - CHARSHIFT / 2 } else { 0 };
        } else {
            p0 = oldp0;
        }
        let tag = self.f(f).tag;
        self.out_tsl(Hmesg::Horigin, tag, p0);
    }

    fn clickmatch(&self, f: FileId, cl: i64, cr: i64, dir: i32, p: &mut Posn) -> bool {
        let mut nest = 1;
        let nc = self.nc(f);
        loop {
            let c;
            if dir > 0 {
                if *p >= nc {
                    break;
                }
                c = self.filereadc(f, *p);
                *p += 1;
            } else {
                if *p == 0 {
                    break;
                }
                *p -= 1;
                c = self.filereadc(f, *p);
            }
            if c == cr {
                nest -= 1;
                if nest == 0 {
                    return true;
                }
            } else if c == cl {
                nest += 1;
            }
        }
        cl == '\n' as i64 && nest == 1
    }

    pub fn doubleclick(&mut self, f: FileId, p1: Posn) {
        let nc = self.nc(f);
        if p1 > nc {
            return;
        }
        self.fm(f).dot.r = Range::new(p1, p1);
        for i in 0..LEFT.len() {
            let l: Vec<Rune> = utf::runes(LEFT[i]);
            let r: Vec<Rune> = utf::runes(RIGHT[i]);
            let mut p = p1;
            let c = if p1 == 0 { '\n' as i64 } else { self.filereadc(f, p - 1) };
            if let Some(k) = l.iter().position(|&x| x as i64 == c) {
                if self.clickmatch(f, c, r[k] as i64, 1, &mut p) {
                    let ff = self.fm(f);
                    ff.dot.r.p1 = p1;
                    ff.dot.r.p2 = p - (c != '\n' as i64) as Posn;
                }
                return;
            }
            let mut p = p1;
            let c = if p1 == nc { '\n' as i64 } else { self.filereadc(f, p) };
            if let Some(k) = r.iter().position(|&x| x as i64 == c) {
                if self.clickmatch(f, c, l[k] as i64, -1, &mut p) {
                    let first_nl = self.filereadc(f, 0) == '\n' as i64;
                    let ff = self.fm(f);
                    ff.dot.r.p1 = p;
                    if c != '\n' as i64 || p != 0 || first_nl {
                        ff.dot.r.p1 += 1;
                    }
                    ff.dot.r.p2 = p1 + (p1 < nc && c == '\n' as i64) as Posn;
                }
                return;
            }
        }
        let mut p = p1;
        while p < nc && alnum(self.filereadc(f, p)) {
            p += 1;
            self.fm(f).dot.r.p2 += 1;
        }
        let mut p = p1;
        loop {
            p -= 1;
            if p < 0 || !alnum(self.filereadc(f, p)) {
                break;
            }
            self.fm(f).dot.r.p1 -= 1;
        }
    }
}

pub fn alnum(c: i64) -> bool {
    if c <= ' ' as i64 {
        return false;
    }
    if (0x7F..=0xA0).contains(&c) {
        return false;
    }
    !utf::utfrune("!\"#$%&'()*+,-./:;<=>?@[\\]^`{|}~", c as u32)
}

use std::io::Write;
