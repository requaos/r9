//! Harvey `samterm/mesg.c`: the terminal end of the protocol.

use super::io::{Halt, Io, T};
use super::{CMD, DEADMOUSE, LOCKARROW, NL, Samterm};
use crate::mesg::{
    DATASIZE, Hmesg, Out, SNARFSIZE, TBLOCKSIZE, Tmesg, inlong_term, inshort, invlong,
};
use crate::utf;

impl<I: Io> Samterm<I> {
    fn outsend(&mut self, m: Out) -> T<()> {
        let b = m.finish();
        assert!(b.len() - 3 <= DATASIZE - 3, "outcount>sizeof outdata");
        self.io.host_write(&b).map_err(|_| Halt)
    }

    pub fn out_t0(&mut self, t: Tmesg) -> T<()> {
        self.outsend(Out::start(t as u8))
    }

    pub fn out_tl(&mut self, t: Tmesg, l: i64) -> T<()> {
        self.outsend(Out::start(t as u8).long(l))
    }

    pub fn out_ts(&mut self, t: Tmesg, s: i64) -> T<()> {
        self.outsend(Out::start(t as u8).short(s))
    }

    pub fn out_tsll(&mut self, t: Tmesg, s: i64, l1: i64, l2: i64) -> T<()> {
        self.outsend(Out::start(t as u8).short(s).long(l1).long(l2))
    }

    pub fn out_tsl(&mut self, t: Tmesg, s: i64, l: i64) -> T<()> {
        self.outsend(Out::start(t as u8).short(s).long(l))
    }

    pub fn out_tsv(&mut self, t: Tmesg, s: i64, v: i64) -> T<()> {
        self.outsend(Out::start(t as u8).short(s).vlong(v))
    }

    pub fn out_tv(&mut self, t: Tmesg, v: i64) -> T<()> {
        self.outsend(Out::start(t as u8).vlong(v))
    }

    pub fn out_tsl_s(&mut self, t: Tmesg, s: i64, l: i64, r: &[char]) -> T<()> {
        let mut b: Vec<u8> = r.iter().take_while(|&&c| c != '\0').collect::<String>().into_bytes();
        b.push(0);
        self.outsend(Out::start(t as u8).short(s).long(l).bytes(&b))
    }

    pub fn out_tsls(&mut self, t: Tmesg, s1: i64, l: i64, s2: i64) -> T<()> {
        self.outsend(Out::start(t as u8).short(s1).long(l).short(s2))
    }

    /// `rcv`: handle every whole message in what the host sent.
    pub fn rcv(&mut self) -> T<()> {
        loop {
            let c = self.rcvchar();
            if c == -1 {
                return Ok(());
            }
            match self.rd.push(c as u8) {
                Ok(None) => {}
                Ok(Some(m)) => self.inmesg(m.type_, &m.data)?,
                Err(count) => {
                    self.errs += 1;
                    if self.errs < 5 {
                        eprintln!("samterm: host mesg: count {count} ...ignored");
                        continue;
                    }
                    panic!("count>DATASIZE");
                }
            }
        }
    }

    pub fn whichtext(&self, tg: i64) -> Option<usize> {
        match self.whichmenu(tg) {
            Some(i) => self.text[i],
            None => panic!("whichtext"),
        }
    }

    pub fn inmesg(&mut self, type_: u8, d: &[u8]) -> T<()> {
        let Some(h) = Hmesg::from_u8(type_) else {
            eprintln!("type {type_}");
            panic!("rcv unknown");
        };
        let count = d.len();
        let m = inshort(d, 0);
        let mut l = inlong_term(d, 2);
        let mut checkscroll = false;
        match h {
            Hmesg::Hversion => self.hversion = m,
            Hmesg::Hbindname => {
                let v = invlong(d, 2) as usize;
                let Some(i) = self.whichmenu(m) else { return Ok(()) };
                let t = match self.whichtext(m) {
                    None => v,
                    Some(t) => {
                        while self.texts.get(v).and_then(|x| x.as_ref()).is_some_and(|x| x.nwin > 0)
                        {
                            let front = self.txr(v).front;
                            self.closeup((v, front))?;
                        }
                        t
                    }
                };
                self.text[i] = Some(t);
                self.tx(t).tag = m;
            }
            Hmesg::Hcurrent => {
                if self.whichmenu(m).is_none() {
                    return Ok(());
                }
                let fromcmd = self.which.is_some_and(|w| w.0 == CMD) && m != self.txr(CMD).tag;
                let t = match self.whichtext(m) {
                    Some(t) => t,
                    None => match self.sweeptext(false, m)? {
                        Some(t) => t,
                        None => return Ok(()),
                    },
                };
                let front = self.txr(t).front;
                assert!(self.txr(t).l[front].textfn, "Hcurrent");
                let lp = (t, front);
                if fromcmd {
                    self.flupfront(lp);
                    self.flborder(lp, false);
                    self.work = Some(lp);
                } else {
                    self.current(Some(lp))?;
                }
            }
            Hmesg::Hmovname => {
                let Some(mi) = self.whichmenu(m) else { return Ok(()) };
                let t = self.text[mi];
                let tg = self.tag[mi];
                let st = self.name[mi][0];
                self.text[mi] = None;
                self.menudel(mi);
                let s: Vec<u8> =
                    d[2.min(count)..].iter().copied().take_while(|&c| c != 0).collect();
                let mut n;
                if t == Some(CMD) {
                    n = 0;
                } else {
                    n = if !self.name.is_empty() && self.text[0] == Some(CMD) { 1 } else { 0 };
                    while n < self.name.len() {
                        if s.as_slice() < &self.name[n][1..] {
                            break;
                        }
                        n += 1;
                    }
                }
                self.menuins(n, &s, t, st, tg);
            }
            Hmesg::Hgrow => {
                if self.whichmenu(m).is_some() {
                    let n = inlong_term(d, 6);
                    self.hgrow(m, l, n, true)?;
                }
            }
            Hmesg::Hnewname => self.menuins(0, b"", None, b' ', m),
            Hmesg::Hcheck0 => {
                if let Some(i) = self.whichmenu(m) {
                    if let Some(t) = self.text[i] {
                        self.tx(t).lock += 1;
                    }
                    self.out_ts(Tmesg::Tcheck, m)?;
                }
            }
            Hmesg::Hcheck => {
                if let Some(i) = self.whichmenu(m) {
                    if let Some(t) = self.text[i]
                        && self.txr(t).lock != 0
                    {
                        self.tx(t).lock -= 1;
                    }
                    self.hcheck(m)?;
                }
            }
            Hmesg::Hunlock => self.clrlock(),
            Hmesg::Hdata => {
                if self.whichmenu(m).is_some() {
                    l += self.hdata(m, l, &d[6.min(count)..]);
                }
                checkscroll = true;
            }
            Hmesg::Horigin => {
                if self.whichmenu(m).is_some() {
                    self.horigin(m, l)?;
                }
            }
            Hmesg::Hunlockfile => {
                if self.whichmenu(m).is_some()
                    && let Some(t) = self.whichtext(m)
                    && self.txr(t).lock != 0
                {
                    self.tx(t).lock -= 1;
                    l = -1;
                    checkscroll = true;
                }
            }
            Hmesg::Hsetdot => {
                if self.whichmenu(m).is_some() {
                    let p1 = inlong_term(d, 6);
                    self.hsetdot(m, l, p1)?;
                }
            }
            Hmesg::Hgrowdata => {
                if self.whichmenu(m).is_none() {
                    return Ok(());
                }
                let n = inlong_term(d, 6);
                self.hgrow(m, l, n, false)?;
                if let Some(t) = self.whichtext(m) {
                    self.tx(t).lock += 1;
                }
                l += self.hdata(m, l, &d[10.min(count)..]);
                checkscroll = true;
            }
            Hmesg::Hmoveto => {
                if self.whichmenu(m).is_some() {
                    self.hmoveto(m, l)?;
                }
            }
            Hmesg::Hclean => {
                if let Some(i) = self.whichmenu(m) {
                    self.name[i][0] = b' ';
                }
            }
            Hmesg::Hdirty => {
                if let Some(i) = self.whichmenu(m) {
                    self.name[i][0] = b'\'';
                }
            }
            Hmesg::Hdelname => {
                if let Some(i) = self.whichmenu(m) {
                    self.menudel(i);
                }
            }
            Hmesg::Hcut => {
                if self.whichmenu(m).is_some() {
                    let n = inlong_term(d, 6);
                    self.hcut(m, l, n);
                }
            }
            Hmesg::Hclose => {
                if self.whichmenu(m).is_none() {
                    return Ok(());
                }
                let Some(t) = self.whichtext(m) else { return Ok(()) };
                let mut n = self.txr(t).nwin;
                for i in 0..NL {
                    if n <= 0 || self.texts[t].is_none() {
                        break;
                    }
                    if self.txr(t).l[i].textfn {
                        self.closeup((t, i))?;
                        n -= 1;
                    }
                }
            }
            Hmesg::Hsetpat => {
                let s: Vec<u8> = d.iter().copied().take_while(|&c| c != 0).collect();
                self.setpat(&s);
            }
            Hmesg::Hsetsnarf => self.hsetsnarf(m)?,
            Hmesg::Hsnarflen => self.snarflen = inlong_term(d, 0),
            Hmesg::Hack => self.out_t0(Tmesg::Tack)?,
            Hmesg::Hexit => {
                self.exiting = true;
                self.out_t0(Tmesg::Texit)?;
                return Err(Halt);
            }
            Hmesg::Hplumb => self.hplumb(m)?,
        }
        if checkscroll && m == self.txr(CMD).tag {
            for i in 0..NL {
                if self.txr(CMD).l[i].textfn {
                    let a = if l >= 0 { l } else { self.txr(CMD).l[i].p1 };
                    self.center((CMD, i), a)?;
                }
            }
        }
        Ok(())
    }

    pub fn setlock(&mut self) {
        self.hostlock += 1;
        self.cursor = Some(LOCKARROW);
        self.setcursor(Some(LOCKARROW));
    }

    pub fn clrlock(&mut self) {
        self.hasunlocked = true;
        if self.hostlock > 0 {
            self.hostlock -= 1;
        }
        if self.hostlock == 0 {
            self.cursor = None;
            self.setcursor(None);
        }
    }

    pub fn startfile(&mut self, t: usize) -> T<()> {
        let tag = self.txr(t).tag;
        self.out_tsv(Tmesg::Tstartfile, tag, t as i64)?;
        self.setlock();
        Ok(())
    }

    pub fn startnewfile(&mut self, type_: Tmesg, t: usize) -> T<()> {
        self.tx(t).tag = super::UNTAGGED;
        self.out_tv(type_, t as i64)
    }

    fn hsetdot(&mut self, m: i64, p0: i64, p1: i64) -> T<()> {
        let Some(t) = self.whichtext(m) else { return Ok(()) };
        let l = (t, self.txr(t).front);
        self.flushtyping(true)?;
        self.flsetselect(l, p0, p1);
        Ok(())
    }

    pub fn horigin(&mut self, m: i64, p0: i64) -> T<()> {
        let Some(t) = self.whichtext(m) else { return Ok(()) };
        let l = (t, self.txr(t).front);
        if !self.flprepare(l) {
            self.flm(l).origin = p0;
            return Ok(());
        }
        let a = p0 - self.fl(l).origin;
        let n = self.fl(l).f.nchars as i64;
        if a >= 0 && a < n {
            self.fr_delete(l, 0, a as usize);
        } else if a < 0 && -a < n {
            let o = self.fl(l).origin;
            let r = self.txr(t).rasp.load(p0, o);
            self.fr_insert(l, &r, 0);
        } else {
            self.fr_delete(l, 0, n as usize);
        }
        self.flm(l).origin = p0;
        let tot = self.txr(t).rasp.nrunes;
        self.scrdraw(l, tot);
        if self.fl(l).visible == super::flayer::Vis::Some {
            let e = self.fl(l).entire;
            self.flrefresh_pub(l, e);
        }
        self.hcheck(m)
    }

    fn hmoveto(&mut self, m: i64, p0: i64) -> T<()> {
        let Some(t) = self.whichtext(m) else { return Ok(()) };
        let l = (t, self.txr(t).front);
        let (o, n) = (self.fl(l).origin, self.fl(l).f.nchars as i64);
        if p0 < o || p0 - o > n * 9 / 10 {
            self.out_tsll(Tmesg::Torigin, m, p0, 2)?;
        }
        Ok(())
    }

    pub fn hcheck(&mut self, m: i64) -> T<()> {
        if m == super::UNTAGGED {
            return Ok(());
        }
        let Some(t) = self.whichtext(m) else { return Ok(()) };
        let mut reqd = false;
        for i in 0..NL {
            let l = (t, i);
            if !self.txr(t).l[i].textfn || !self.flprepare(l) {
                continue;
            }
            let mut a = self.fl(l).origin;
            let nch = self.fl(l).f.nchars as i64;
            let n = self.txr(t).rasp.contig(a, a + nch, true);
            let mut request = true;
            if n < nch {
                a += n;
            } else {
                loop {
                    if self.fl(l).f.lastlinefull {
                        request = false;
                        break;
                    }
                    a = self.fl(l).origin + self.fl(l).f.nchars as i64;
                    let mut n = self.txr(t).rasp.nrunes - a;
                    if n == 0 {
                        request = false;
                        break;
                    }
                    n = n.min(TBLOCKSIZE as i64);
                    let n = self.txr(t).rasp.contig(a, a + n, true);
                    if n > 0 {
                        let r = self.txr(t).rasp.load(a, a + n);
                        let nl = self.fl(l).f.nchars;
                        let o = self.fl(l).origin;
                        self.flinsert(l, &r, o + nl as i64);
                        if nl == self.fl(l).f.nchars {
                            request = false;
                            break;
                        }
                        continue;
                    }
                    break;
                }
            }
            if request && !reqd {
                let n = self.txr(t).rasp.contig(a, a + TBLOCKSIZE as i64, false);
                assert!(n > 0, "hcheck request==0");
                self.out_tsls(Tmesg::Trequest, m, a, n)?;
                self.out_ts(Tmesg::Tcheck, m)?;
                self.tx(t).lock += 2;
                reqd = true;
            }
            let (p0, p1) = (self.fl(l).p0, self.fl(l).p1);
            self.flsetselect(l, p0, p1);
        }
        Ok(())
    }

    fn hsetsnarf(&mut self, nc: i64) -> T<()> {
        self.setcursor(Some(DEADMOUSE));
        let mut s2 = Vec::with_capacity(nc as usize);
        for _ in 0..nc {
            s2.push(self.getch()? as u8);
        }
        let ss = if self.hversion < 2 { 4096 } else { SNARFSIZE };
        match self.io.snarf_swap(&s2, ss) {
            Some(mut s1) => {
                let mut n = s1.len();
                if n > SNARFSIZE {
                    s1 = b"<snarf too long>".to_vec();
                    n = s1.len();
                }
                self.snarflen = n as i64;
                self.out_ts(Tmesg::Tsetsnarf, n as i64)?;
                if n > 0 {
                    self.io.host_write(&s1[..n]).map_err(|_| Halt)?;
                }
            }
            None => self.out_ts(Tmesg::Tsetsnarf, 0)?,
        }
        let c = self.cursor;
        self.setcursor(c);
        Ok(())
    }

    fn hplumb(&mut self, nc: i64) -> T<()> {
        let mut s = Vec::with_capacity(nc as usize);
        for _ in 0..nc {
            s.push(self.getch()? as u8);
        }
        if self.io.can_plumb() && crate::plumb::unpack(&s).is_some() {
            self.io.plumb_send(&s);
        }
        Ok(())
    }

    pub fn hgrow(&mut self, m: i64, a: i64, mut new: i64, mut req: bool) -> T<()> {
        let Some(t) = self.whichtext(m) else { return Ok(()) };
        assert!(new > 0, "hgrow");
        self.tx(t).rasp.resize(a, 0, new);
        for i in 0..NL {
            if !self.txr(t).l[i].textfn {
                continue;
            }
            let o = self.txr(t).l[i].origin;
            let b = a - o - self.txr(t).rasp.missing(o, a);
            let fl = &mut self.tx(t).l[i];
            if a < o {
                fl.origin += new;
            }
            if a < fl.p0 {
                fl.p0 += new;
            }
            if a < fl.p1 {
                fl.p1 += new;
            }
            let nch = fl.f.nchars as i64;
            if !req || a < o || (b > 0 && b > nch) || (nch == 0 && a - o > 0) {
                continue;
            }
            new = new.min(TBLOCKSIZE as i64);
            self.out_tsls(Tmesg::Trequest, m, a, new)?;
            self.tx(t).lock += 1;
            req = false;
        }
        Ok(())
    }

    fn hdata1(&mut self, t: usize, a: i64, r: &[char]) -> i64 {
        for i in 0..NL {
            if !self.txr(t).l[i].textfn {
                continue;
            }
            let o = self.txr(t).l[i].origin;
            let b = a - o - self.txr(t).rasp.missing(o, a);
            let nch = self.txr(t).l[i].f.nchars as i64;
            if a < o || (b > 0 && b > nch) {
                continue;
            }
            self.flinsert((t, i), r, o + b);
        }
        let rasp = &mut self.tx(t).rasp;
        rasp.data(a, a + r.len() as i64, r);
        rasp.clean();
        r.len() as i64
    }

    pub fn hdata(&mut self, m: i64, a: i64, s: &[u8]) -> i64 {
        let Some(t) = self.whichtext(m) else { return 0 };
        if self.txr(t).lock != 0 {
            self.tx(t).lock -= 1;
        }
        if s.is_empty() {
            return 0;
        }
        let mut r = Vec::new();
        let mut i = 0;
        while i < s.len() {
            let (c, w) = utf::chartorune(&s[i..]);
            r.push(char::from_u32(c).unwrap_or('\u{FFFD}'));
            i += w;
        }
        self.hdata1(t, a, &r)
    }

    pub fn hdatarune(&mut self, m: i64, a: i64, r: &[char]) -> i64 {
        let Some(t) = self.whichtext(m) else { return 0 };
        if self.txr(t).lock != 0 {
            self.tx(t).lock -= 1;
        }
        if r.is_empty() {
            return 0;
        }
        self.hdata1(t, a, r)
    }

    pub fn hcut(&mut self, m: i64, a: i64, old: i64) {
        let Some(t) = self.whichtext(m) else { return };
        if self.txr(t).lock != 0 {
            self.tx(t).lock -= 1;
        }
        for i in 0..NL {
            if !self.txr(t).l[i].textfn {
                continue;
            }
            let o = self.txr(t).l[i].origin;
            let b = a - o - self.txr(t).rasp.missing(o, a);
            let nch = self.txr(t).l[i].f.nchars as i64;
            if (b < 0 || b < nch) && a + old >= o {
                let p0 = if b < 0 { o } else { o + b };
                let p1 = a + old - self.txr(t).rasp.missing(o, a + old);
                self.fldelete((t, i), p0, p1);
            }
            let fl = &mut self.tx(t).l[i];
            if a + old < o {
                fl.origin -= old;
            } else if a <= o {
                fl.origin = a;
            }
            if a + old < fl.p0 {
                fl.p0 -= old;
            } else if a <= fl.p0 {
                fl.p0 = a;
            }
            if a + old < fl.p1 {
                fl.p1 -= old;
            } else if a <= fl.p1 {
                fl.p1 = a;
            }
        }
        let rasp = &mut self.tx(t).rasp;
        rasp.resize(a, old, 0);
        rasp.clean();
    }
}
