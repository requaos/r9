//! Harvey `sam/file.c` (undo log), `multi.c` (the file menu) and `rasp.c`
//! (the host's map of what the terminal holds).

use super::buffer::Buffer;
use super::error::{Err, R, Warn, error};
use super::string::{Str, strcmp, strispre};
use super::{Address, BLOCKSIZE, Posn, Range, Sam, State};
use crate::mesg::Hmesg;
use crate::utf::Rune;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct FileId(pub usize);

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum UndoType {
    Delete,
    Insert,
    Filename,
    Dot,
    Mark,
}

/// One `Undo` record with the data that precedes it in Harvey's log.
#[derive(Clone, Debug)]
pub struct Undo {
    pub typ: UndoType,
    pub mod_: bool,
    pub seq: i64,
    pub p0: Posn,
    pub n: Posn,
    pub data: Vec<Rune>,
}

pub const RBUFSIZE: usize = 16 * 1024 / 4;
const MAXMERGE: Posn = 50;
const GROWDATASIZE: Posn = 50;
const M: Posn = 0x8000_0000;

#[derive(Clone, Debug, Default)]
pub struct Merge {
    pub f: Option<FileId>,
    pub seq: i64,
    pub p0: Posn,
    pub n: Posn,
    pub buf: Vec<Rune>,
}

#[derive(Clone, Debug)]
pub struct File {
    pub b: Buffer,
    pub delta: Vec<Undo>,
    pub epsilon: Vec<Undo>,
    pub name: Str,
    pub qidpath: u64,
    pub mtime: u32,
    pub dev: u64,
    pub unread: bool,
    pub seq: i64,
    pub cleanseq: i64,
    pub mod_: bool,
    pub rescuing: bool,
    pub hiposn: Posn,
    pub dot: Address,
    pub ndot: Address,
    pub tdot: Range,
    pub mark: Range,
    pub rasp: Option<PList>,
    pub tag: i64,
    pub closeok: bool,
    pub deleted: bool,
    pub prevdot: Range,
    pub prevmark: Range,
    pub prevseq: i64,
    pub prevmod: bool,
}

impl File {
    pub fn isdirty(&self) -> bool {
        self.seq != self.cleanseq
    }
}

impl Sam {
    pub fn fileopen(&mut self) -> FileId {
        let id = FileId(self.files.len());
        let me = Address { r: Range::default(), f: Some(id) };
        self.files.push(Some(File {
            b: Buffer::new(),
            delta: Vec::new(),
            epsilon: Vec::new(),
            name: Str::new0(),
            qidpath: 0,
            mtime: 0,
            dev: 0,
            unread: true,
            seq: 0,
            cleanseq: 0,
            mod_: false,
            rescuing: false,
            hiposn: 0,
            dot: me,
            ndot: me,
            tdot: Range::default(),
            mark: Range::default(),
            rasp: None,
            tag: 0,
            closeok: false,
            deleted: false,
            prevdot: Range::default(),
            prevmark: Range::default(),
            prevseq: 0,
            prevmod: false,
        }));
        id
    }

    pub fn filereadc(&self, f: FileId, q: Posn) -> i64 {
        let ff = self.f(f);
        if q < 0 || q as usize >= ff.b.nc() {
            return -1;
        }
        ff.b.readc(q as usize) as i64
    }

    fn wrinsert(&mut self, f: FileId, seq: i64, p0: Posn, s: Vec<Rune>) {
        let n = s.len() as Posn;
        self.fm(f).epsilon.push(Undo { typ: UndoType::Insert, mod_: true, seq, p0, n, data: s });
    }

    fn wrdelete(&mut self, f: FileId, seq: i64, p0: Posn, p1: Posn) {
        self.fm(f).epsilon.push(Undo {
            typ: UndoType::Delete,
            mod_: true,
            seq,
            p0,
            n: p1 - p0,
            data: Vec::new(),
        });
    }

    pub fn flushmerge(&mut self) {
        let Some(f) = self.merge.f else { return };
        if self.files[f.0].is_none() {
            self.merge = Merge::default();
            return;
        }
        assert!(self.merge.seq == self.f(f).seq, "flushmerge seq mismatch");
        let seq = self.f(f).seq;
        let (p0, n) = (self.merge.p0, self.merge.n);
        if n != 0 {
            self.wrdelete(f, seq, p0, p0 + n);
        }
        if !self.merge.buf.is_empty() {
            let buf = std::mem::take(&mut self.merge.buf);
            self.wrinsert(f, seq, p0 + n, buf);
        }
        self.merge.f = None;
        self.merge.n = 0;
        self.merge.buf.clear();
    }

    fn mergeextend(&mut self, f: FileId, p0: Posn) {
        let mp0n = self.merge.p0 + self.merge.n;
        if mp0n != p0 {
            let more = self.f(f).b.read(mp0n as usize, (p0 - mp0n) as usize);
            self.merge.buf.extend_from_slice(&more);
            self.merge.n = p0 - self.merge.p0;
        }
    }

    /// Distance past the merge's end, as a C `uint`: behind it is "far".
    fn merge_gap(&self, p0: Posn) -> Posn {
        let mp = self.merge.p0 + self.merge.n;
        if p0 < mp { Posn::MAX / 2 } else { p0 - mp }
    }

    pub fn loginsert(&mut self, f: FileId, p0: Posn, s: &[Rune]) -> R<()> {
        let ns = s.len();
        if self.f(f).rescuing || ns == 0 {
            return Ok(());
        }
        assert!(ns <= super::string::STRSIZE, "loginsert");
        if self.f(f).seq < self.seq {
            self.filemark(f);
        }
        if p0 < self.f(f).hiposn {
            return Err(error(Err::Esequence));
        }
        if self.merge.f != Some(f)
            || self.merge_gap(p0) > MAXMERGE
            || self.merge.buf.len() as Posn + self.merge_gap(p0).saturating_add(ns as Posn)
                >= RBUFSIZE as Posn
        {
            self.flushmerge();
        }
        if ns >= RBUFSIZE {
            let seq = self.f(f).seq;
            self.wrinsert(f, seq, p0, s.to_vec());
        } else {
            if self.merge.f != Some(f) {
                self.merge.f = Some(f);
                self.merge.p0 = p0;
                self.merge.seq = self.f(f).seq;
            }
            self.mergeextend(f, p0);
            self.merge.buf.extend_from_slice(s);
        }
        self.fm(f).hiposn = p0;
        if !self.f(f).unread && !self.f(f).mod_ {
            self.state(f, State::Dirty);
        }
        Ok(())
    }

    pub fn logdelete(&mut self, f: FileId, p0: Posn, p1: Posn) -> R<()> {
        if self.f(f).rescuing || p0 == p1 {
            return Ok(());
        }
        if self.f(f).seq < self.seq {
            self.filemark(f);
        }
        if p0 < self.f(f).hiposn {
            return Err(error(Err::Esequence));
        }
        if self.merge.f != Some(f)
            || self.merge_gap(p0) > MAXMERGE
            || self.merge.buf.len() as Posn + self.merge_gap(p0) >= RBUFSIZE as Posn
        {
            self.flushmerge();
            self.merge.f = Some(f);
            self.merge.p0 = p0;
            self.merge.seq = self.f(f).seq;
        }
        self.mergeextend(f, p0);
        self.merge.n = p1 - self.merge.p0;
        self.fm(f).hiposn = p1;
        if !self.f(f).unread && !self.f(f).mod_ {
            self.state(f, State::Dirty);
        }
        Ok(())
    }

    pub fn logsetname(&mut self, f: FileId, s: &Str) -> R<()> {
        if self.f(f).rescuing {
            return Ok(());
        }
        if self.f(f).unread {
            return self.filesetname(f, s);
        }
        if self.f(f).seq < self.seq {
            self.filemark(f);
        }
        let seq = self.f(f).seq;
        self.fm(f).epsilon.push(Undo {
            typ: UndoType::Filename,
            mod_: true,
            seq,
            p0: 0,
            n: s.n() as Posn,
            data: s.s.clone(),
        });
        if !self.f(f).unread && !self.f(f).mod_ {
            self.state(f, State::Dirty);
        }
        Ok(())
    }

    fn undo_rec(&self, f: FileId, typ: UndoType, p0: Posn, n: Posn, data: Vec<Rune>) -> Undo {
        let ff = self.f(f);
        Undo { typ, mod_: ff.mod_, seq: ff.seq, p0, n, data }
    }

    pub fn filesetname(&mut self, f: FileId, s: &Str) -> R<()> {
        if !self.f(f).unread {
            let u = self.unsetname_rec(f)?;
            self.fm(f).delta.push(u);
        }
        self.fm(f).name.duplstr(s)?;
        self.sortname(f);
        self.fm(f).unread = true;
        Ok(())
    }

    fn unsetname_rec(&self, f: FileId) -> R<Undo> {
        let mut s = self.f(f).name.clone();
        self.fullname(&mut s)?;
        Ok(self.undo_rec(f, UndoType::Filename, 0, s.n() as Posn, s.s))
    }

    pub fn fileupdate(&mut self, f: FileId, mut notrans: bool, toterm: bool) -> R<bool> {
        if self.f(f).rescuing {
            return Ok(false);
        }
        self.flushmerge();
        let mod_ = self.f(f).mod_;
        let pm = self.f(f).prevmod;
        self.fm(f).mod_ = pm;
        if Some(f) == self.cmd {
            notrans = true;
        } else {
            let (pd, pk) = (self.f(f).prevdot, self.f(f).prevmark);
            let u1 = self.undo_rec(f, UndoType::Dot, pd.p1, pd.p2 - pd.p1, Vec::new());
            let u2 = self.undo_rec(f, UndoType::Mark, pk.p1, pk.p2 - pk.p1, Vec::new());
            self.fm(f).delta.push(u1);
            self.fm(f).delta.push(u2);
        }
        let nd = self.f(f).ndot;
        self.fm(f).dot = nd;
        self.fileundo(f, false, !notrans, toterm)?;
        self.fm(f).mod_ = mod_;
        if self.f(f).delta.is_empty() {
            self.fm(f).seq = 0;
        }
        if Some(f) == self.cmd {
            return Ok(false);
        }
        if self.f(f).mod_ {
            self.fm(f).closeok = false;
            self.quitok = false;
        } else {
            self.fm(f).closeok = true;
        }
        Ok(true)
    }

    pub fn undoseq(&self, f: FileId, isundo: bool) -> i64 {
        if isundo {
            return self.f(f).seq;
        }
        self.f(f).epsilon.last().map_or(0, |u| u.seq)
    }

    pub fn fileundo(&mut self, f: FileId, isundo: bool, canredo: bool, flag: bool) -> R<()> {
        let mut stop = if isundo { self.f(f).seq } else { 0 };
        self.raspstart(f);
        loop {
            let rec = {
                let ff = self.fm(f);
                let delta = if isundo { &mut ff.delta } else { &mut ff.epsilon };
                match delta.last() {
                    None => break,
                    Some(u) => u.clone(),
                }
            };
            if self.needoutflush() {
                self.raspflush(f);
            }
            if isundo {
                if rec.seq < stop {
                    self.fm(f).seq = rec.seq;
                    self.raspdone(f, flag);
                    return Ok(());
                }
            } else {
                if stop == 0 {
                    stop = rec.seq;
                }
                if rec.seq > stop {
                    self.raspdone(f, flag);
                    return Ok(());
                }
            }
            let inverse;
            match rec.typ {
                UndoType::Delete => {
                    self.fm(f).seq = rec.seq;
                    inverse = canredo.then(|| {
                        let data = self.f(f).b.read(rec.p0 as usize, rec.n as usize);
                        self.undo_rec(f, UndoType::Insert, rec.p0, rec.n, data)
                    });
                    self.fm(f).mod_ = rec.mod_;
                    self.fm(f).b.delete(rec.p0 as usize, (rec.p0 + rec.n) as usize);
                    self.raspdelete(f, rec.p0, rec.p0 + rec.n, flag);
                }
                UndoType::Insert => {
                    self.fm(f).seq = rec.seq;
                    inverse = canredo
                        .then(|| self.undo_rec(f, UndoType::Delete, rec.p0, rec.n, Vec::new()));
                    self.fm(f).mod_ = rec.mod_;
                    let mut i = 0;
                    while i < rec.data.len() {
                        let n = (rec.data.len() - i).min(RBUFSIZE);
                        let chunk = &rec.data[i..i + n];
                        self.fm(f).b.insert(rec.p0 as usize + i, chunk);
                        self.raspinsert(f, rec.p0 + i as Posn, chunk, flag);
                        i += n;
                    }
                }
                UndoType::Filename => {
                    self.fm(f).seq = rec.seq;
                    inverse = if canredo { Some(self.unsetname_rec(f)?) } else { None };
                    self.fm(f).mod_ = rec.mod_;
                    let mut name = Str::from_runes(&rec.data);
                    self.fixname(&mut name)?;
                    self.fm(f).name = name;
                    self.sortname(f);
                }
                UndoType::Dot => {
                    self.fm(f).seq = rec.seq;
                    let d = self.f(f).dot.r;
                    inverse = canredo
                        .then(|| self.undo_rec(f, UndoType::Dot, d.p1, d.p2 - d.p1, Vec::new()));
                    let ff = self.fm(f);
                    ff.mod_ = rec.mod_;
                    ff.dot.r = Range::new(rec.p0, rec.p0 + rec.n);
                }
                UndoType::Mark => {
                    self.fm(f).seq = rec.seq;
                    let m = self.f(f).mark;
                    inverse = canredo
                        .then(|| self.undo_rec(f, UndoType::Mark, m.p1, m.p2 - m.p1, Vec::new()));
                    let ff = self.fm(f);
                    ff.mod_ = rec.mod_;
                    ff.mark = Range::new(rec.p0, rec.p0 + rec.n);
                }
            }
            let ff = self.fm(f);
            let (delta, epsilon) = if isundo {
                (&mut ff.delta, &mut ff.epsilon)
            } else {
                (&mut ff.epsilon, &mut ff.delta)
            };
            delta.pop();
            if let Some(u) = inverse {
                epsilon.push(u);
            }
        }
        if isundo {
            self.fm(f).seq = 0;
        }
        self.raspdone(f, flag);
        Ok(())
    }

    pub fn filemark(&mut self, f: FileId) {
        if self.f(f).unread {
            return;
        }
        let is_cmd = Some(f) == self.cmd;
        let seq = self.seq;
        let ff = self.fm(f);
        ff.epsilon.clear();
        if !is_cmd {
            ff.prevdot = ff.dot.r;
            ff.prevmark = ff.mark;
            ff.prevseq = ff.seq;
            ff.prevmod = ff.mod_;
        }
        ff.ndot = ff.dot;
        ff.seq = seq;
        ff.hiposn = 0;
    }

    // multi.c

    pub fn newfile(&mut self) -> FileId {
        let f = self.fileopen();
        self.file.insert(0, f);
        let tag = self.tag;
        self.tag = (self.tag + 1) & 0xFFFF;
        self.fm(f).tag = tag;
        if self.downloaded {
            self.out_ts(Hmesg::Hnewname, tag);
        }
        f
    }

    pub fn whichmenu(&self, f: FileId) -> Option<usize> {
        self.file.iter().position(|&g| g == f)
    }

    pub fn delfile(&mut self, f: FileId) {
        let Some(w) = self.whichmenu(f) else { return };
        if self.downloaded {
            let tag = self.f(f).tag;
            self.out_ts(Hmesg::Hdelname, tag);
        }
        self.file.remove(w);
        if self.merge.f == Some(f) {
            self.merge = Merge::default();
        }
        self.files[f.0] = None;
    }

    pub fn fullname(&self, name: &mut Str) -> R<()> {
        if name.n() > 0 && name.s[0] != '/' as u32 && name.s[0] != 0 {
            name.insert(&self.curwd.s, 0)?;
        }
        Ok(())
    }

    pub fn fixname(&self, name: &mut Str) -> R<()> {
        self.fullname(name)?;
        let mut s = name.to_c();
        if !s.is_empty() {
            s = cleanname(&s);
        }
        *name = Str::from_c(&s);
        if strispre(&self.curwd, name) {
            name.delete(0, self.curwd.n().min(name.n()));
        }
        Ok(())
    }

    pub fn sortname(&mut self, f: FileId) {
        if let Some(w) = self.whichmenu(f) {
            self.file.remove(w);
        }
        let mut dupwarned = false;
        let mut i = 0;
        if Some(f) != self.cmd {
            while i < self.file.len() {
                let cmp = strcmp(&self.f(f).name, &self.f(self.file[i]).name);
                if cmp == 0 && !dupwarned {
                    dupwarned = true;
                    let n = self.f(f).name.clone();
                    self.warn_s_str(Warn::Wdupname, &n);
                } else if cmp < 0 && (i > 0 || self.cmd.is_none()) {
                    break;
                }
                i += 1;
            }
        }
        self.file.insert(i, f);
        if self.downloaded {
            let (tag, name) = (self.f(f).tag, self.f(f).name.clone());
            self.out_ts_s(Hmesg::Hmovname, tag, &name);
        }
    }

    pub fn state(&mut self, f: FileId, cleandirty: State) {
        if Some(f) == self.cmd {
            return;
        }
        self.fm(f).unread = false;
        if self.downloaded && self.whichmenu(f).is_some() {
            let (m, tag) = (self.f(f).mod_, self.f(f).tag);
            if m && cleandirty != State::Dirty {
                self.out_ts(Hmesg::Hclean, tag);
            } else if !m && cleandirty == State::Dirty {
                self.out_ts(Hmesg::Hdirty, tag);
            }
        }
        self.fm(f).mod_ = cleandirty != State::Clean;
    }

    pub fn lookfile(&self, s: &Str) -> Option<FileId> {
        self.file.iter().copied().find(|&f| strcmp(&self.f(f).name, s) == 0)
    }

    // rasp.c

    pub fn raspload(&mut self, f: FileId) {
        if self.f(f).rasp.is_none() {
            return;
        }
        self.grown = self.nc(f);
        self.growpos = 0;
        if self.nc(f) != 0 {
            let n = self.nc(f);
            rgrow(self.fm(f).rasp.as_mut().unwrap(), 0, n);
        }
        self.raspdone(f, true);
    }

    pub fn raspstart(&mut self, f: FileId) {
        if self.f(f).rasp.is_none() {
            return;
        }
        self.grown = 0;
        self.shrunk = 0;
        self.outbuffered = true;
    }

    pub fn raspdone(&mut self, f: FileId, toterm: bool) {
        let nc = self.nc(f);
        let ff = self.fm(f);
        ff.dot.r.p1 = ff.dot.r.p1.min(nc);
        ff.dot.r.p2 = ff.dot.r.p2.min(nc);
        ff.mark.p1 = ff.mark.p1.min(nc);
        ff.mark.p2 = ff.mark.p2.min(nc);
        if ff.rasp.is_none() {
            return;
        }
        let tag = ff.tag;
        if self.grown != 0 {
            self.out_tsll(Hmesg::Hgrow, tag, self.growpos, self.grown);
        } else if self.shrunk != 0 {
            self.out_tsll(Hmesg::Hcut, tag, self.shrinkpos, self.shrunk);
        }
        if toterm {
            self.out_ts(Hmesg::Hcheck0, tag);
        }
        self.outflush();
        self.outbuffered = false;
        if Some(f) == self.cmd {
            self.cmdpt += self.cmdptadv;
            self.cmdptadv = 0;
        }
    }

    pub fn raspflush(&mut self, f: FileId) {
        let tag = self.f(f).tag;
        if self.grown != 0 {
            self.out_tsll(Hmesg::Hgrow, tag, self.growpos, self.grown);
            self.grown = 0;
        } else if self.shrunk != 0 {
            self.out_tsll(Hmesg::Hcut, tag, self.shrinkpos, self.shrunk);
            self.shrunk = 0;
        }
        self.outflush();
    }

    pub fn raspdelete(&mut self, f: FileId, p1: Posn, p2: Posn, toterm: bool) {
        let n = p2 - p1;
        if n == 0 {
            return;
        }
        let ff = self.fm(f);
        if p2 <= ff.dot.r.p1 {
            ff.dot.r.p1 -= n;
            ff.dot.r.p2 -= n;
        }
        if p2 <= ff.mark.p1 {
            ff.mark.p1 -= n;
            ff.mark.p2 -= n;
        }
        if ff.rasp.is_none() {
            return;
        }
        let tag = ff.tag;
        if Some(f) == self.cmd && p1 < self.cmdpt {
            if p2 <= self.cmdpt {
                self.cmdpt -= n;
            } else {
                self.cmdpt = p1;
            }
        }
        if toterm {
            if self.grown != 0 {
                self.out_tsll(Hmesg::Hgrow, tag, self.growpos, self.grown);
                self.grown = 0;
            } else if self.shrunk != 0 && self.shrinkpos != p1 && self.shrinkpos != p2 {
                self.out_tsll(Hmesg::Hcut, tag, self.shrinkpos, self.shrunk);
                self.shrunk = 0;
            }
            if self.shrunk == 0 || self.shrinkpos == p2 {
                self.shrinkpos = p1;
            }
            self.shrunk += n;
        }
        rcut(self.fm(f).rasp.as_mut().unwrap(), p1, p2);
    }

    pub fn raspinsert(&mut self, f: FileId, p1: Posn, buf: &[Rune], toterm: bool) {
        let n = buf.len() as Posn;
        if n == 0 {
            return;
        }
        let ff = self.fm(f);
        if p1 < ff.dot.r.p1 {
            ff.dot.r.p1 += n;
            ff.dot.r.p2 += n;
        }
        if p1 < ff.mark.p1 {
            ff.mark.p1 += n;
            ff.mark.p2 += n;
        }
        if ff.rasp.is_none() {
            return;
        }
        let tag = ff.tag;
        if Some(f) == self.cmd && p1 < self.cmdpt {
            self.cmdpt += n;
        }
        if toterm {
            if self.shrunk != 0 {
                self.out_tsll(Hmesg::Hcut, tag, self.shrinkpos, self.shrunk);
                self.shrunk = 0;
            }
            if n > GROWDATASIZE || !rterm(self.f(f).rasp.as_ref().unwrap(), p1) {
                rgrow(self.fm(f).rasp.as_mut().unwrap(), p1, n);
                if self.grown != 0 && self.growpos + self.grown != p1 && self.growpos != p1 {
                    self.out_tsll(Hmesg::Hgrow, tag, self.growpos, self.grown);
                    self.grown = 0;
                }
                if self.grown == 0 {
                    self.growpos = p1;
                }
                self.grown += n;
            } else {
                if self.grown != 0 {
                    self.out_tsll(Hmesg::Hgrow, tag, self.growpos, self.grown);
                    self.grown = 0;
                }
                let r = self.fm(f).rasp.as_mut().unwrap();
                rgrow(r, p1, n);
                let rg = rdata(r, p1, n);
                assert!(rg.p1 == p1 && rg.p2 == p1 + n, "rdata in toterminal");
                self.out_tsll_s(Hmesg::Hgrowdata, tag, p1, n, &Str::from_runes(buf));
            }
        } else {
            let r = self.fm(f).rasp.as_mut().unwrap();
            rgrow(r, p1, n);
            let rg = rdata(r, p1, n);
            assert!(rg.p1 == p1 && rg.p2 == p1 + n, "rdata in toterminal");
        }
    }

    /// Snarf `p1..p2` of `f` into `buf`.
    pub fn snarf_into(&self, f: FileId, p1: Posn, mut p2: Posn, emptyok: bool) -> Option<Buffer> {
        if !emptyok && p1 == p2 {
            return None;
        }
        let mut buf = Buffer::new();
        p2 = p2.min(self.nc(f));
        if p1 < p2 {
            buf.insert(0, &self.f(f).b.read(p1 as usize, (p2 - p1) as usize));
        }
        Some(buf)
    }

    pub fn snarf(&mut self, f: FileId, p1: Posn, p2: Posn) {
        if let Some(b) = self.snarf_into(f, p1, p2, false) {
            self.snarfbuf = b;
        }
    }
}

fn t(r: &PList, i: usize) -> bool {
    r[i] & M != 0
}

fn l(r: &PList, i: usize) -> Posn {
    r[i] & !M
}

fn set(r: &mut PList, i: usize, term: bool, x: Posn) {
    r[i] = if term { x | M } else { x };
}

pub fn rcut(r: &mut PList, p1: Posn, p2: Posn) {
    assert!(p1 != p2, "rcut 0");
    let (mut p, mut i) = (0, 0);
    while i < r.len() && p + l(r, i) <= p1 {
        p += l(r, i);
        i += 1;
    }
    assert!(i != r.len(), "rcut 1");
    if p < p1 {
        let x;
        if p + l(r, i) < p2 {
            x = p1 - p;
            p += l(r, i);
        } else {
            x = l(r, i) - (p2 - p1);
            p = p2;
        }
        let tt = t(r, i);
        set(r, i, tt, x);
        i += 1;
    }
    while i < r.len() && p + l(r, i) <= p2 {
        p += l(r, i);
        r.remove(i);
    }
    if p < p2 {
        assert!(i != r.len(), "rcut 2");
        let x = l(r, i) - (p2 - p);
        let tt = t(r, i);
        set(r, i, tt, x);
    }
    if i > 0 && i < r.len() && t(r, i - 1) == t(r, i) {
        let x = l(r, i - 1) + l(r, i);
        r.remove(i);
        i -= 1;
        let tt = t(r, i);
        set(r, i, tt, x);
    }
}

pub fn rgrow(r: &mut PList, p1: Posn, n: Posn) {
    assert!(n != 0, "rgrow 0");
    let (mut p, mut i) = (0, 0);
    while i < r.len() && p + l(r, i) <= p1 {
        p += l(r, i);
        i += 1;
    }
    if i == r.len() {
        assert!(p == p1, "rgrow 1");
        if i > 0 && !t(r, i - 1) {
            r[i - 1] += n;
        } else {
            r.insert(i, n);
        }
    } else if !t(r, i) {
        r[i] += n;
    } else if p == p1 && i > 0 && !t(r, i - 1) {
        r[i - 1] += n;
    } else if p == p1 {
        r.insert(i, n);
    } else {
        let li = l(r, i);
        r.insert(i + 1, (li - (p1 - p)) | M);
        r.insert(i + 1, n);
        r[i] = (p1 - p) | M;
    }
}

pub fn rterm(r: &PList, p1: Posn) -> bool {
    let (mut p, mut i) = (0, 0);
    while i < r.len() && p + l(r, i) <= p1 {
        p += l(r, i);
        i += 1;
    }
    if i == r.len() && (i == 0 || !t(r, i - 1)) {
        return false;
    }
    // When the last piece is known Harvey reads the slot past the end, which
    // still holds whatever dellist left there.
    r.slot(i) & M != 0
}

/// Harvey's `List` of type 'P': `nused` live entries in `nalloc` slots,
/// grown 25 at a time; `dellist` leaves a stale copy in the last slot.
#[derive(Clone, Debug, Default)]
pub struct PList {
    v: Vec<Posn>,
    nused: usize,
}

impl PList {
    pub fn len(&self) -> usize {
        self.nused
    }
    pub fn is_empty(&self) -> bool {
        self.nused == 0
    }
    pub fn insert(&mut self, i: usize, x: Posn) {
        if self.nused == self.v.len() {
            self.v.resize(self.v.len() + 25, 0);
        }
        self.v.copy_within(i..self.nused, i + 1);
        self.v[i] = x;
        self.nused += 1;
    }
    pub fn remove(&mut self, i: usize) {
        self.nused -= 1;
        self.v.copy_within(i + 1..self.nused + 1, i);
    }
    fn slot(&self, i: usize) -> Posn {
        self.v.get(i).copied().unwrap_or(0)
    }
    pub fn live(&self) -> &[Posn] {
        &self.v[..self.nused]
    }
}

impl std::ops::Index<usize> for PList {
    type Output = Posn;
    fn index(&self, i: usize) -> &Posn {
        assert!(i < self.nused);
        &self.v[i]
    }
}

impl std::ops::IndexMut<usize> for PList {
    fn index_mut(&mut self, i: usize) -> &mut Posn {
        assert!(i < self.nused);
        &mut self.v[i]
    }
}

pub fn rdata(r: &mut PList, mut p1: Posn, mut n: Posn) -> Range {
    assert!(n != 0, "rdata 0");
    let (mut p, mut i) = (0, 0);
    while i < r.len() && p + l(r, i) <= p1 {
        p += l(r, i);
        i += 1;
    }
    assert!(i != r.len(), "rdata 1");
    if t(r, i) {
        n -= l(r, i) - (p1 - p);
        if n <= 0 {
            return Range::new(p1, p1);
        }
        p += l(r, i);
        i += 1;
        p1 = p;
    }
    assert!(i != r.len() && !t(r, i), "rdata 2");
    if p + l(r, i) < p1 + n {
        n = l(r, i) - (p1 - p);
    }
    let rg = Range::new(p1, p1 + n);
    if p != p1 {
        let li = l(r, i);
        r.insert(i + 1, li - (p1 - p));
        r[i] = p1 - p;
        i += 1;
    }
    if l(r, i) != n {
        let li = l(r, i);
        r.insert(i + 1, li - n);
        r[i] = n;
    }
    r[i] |= M;
    if i + 1 < r.len() && t(r, i + 1) {
        n += l(r, i + 1);
        r[i] = n | M;
        r.remove(i + 1);
    }
    if i > 0 && t(r, i - 1) {
        r[i] = (n + l(r, i - 1)) | M;
        r.remove(i - 1);
    }
    rg
}

/// Harvey `libc/port/cleanname.c`.
pub fn cleanname(name: &str) -> String {
    let b: Vec<u8> = name.bytes().collect();
    if b.is_empty() {
        return ".".into();
    }
    let sep = |b: &[u8], i: usize| -> bool { i >= b.len() || b[i] == b'/' };
    let mut rooted = false;
    let mut d0 = 0usize;
    let mut out: Vec<u8>;
    if b[0] == b'#' {
        if b.len() == 1 {
            return name.into();
        }
        let (_, w) = crate::utf::chartorune(&b[1..]);
        d0 = 1 + w;
        while !sep(&b, d0) {
            d0 += crate::utf::chartorune(&b[d0..]).1;
        }
        d0 += 1;
        rooted = true;
    } else if b[0] == b'/' {
        rooted = true;
        d0 = 1;
    }
    d0 = d0.min(b.len());
    out = b[..d0].to_vec();
    let mut s = d0;
    if rooted {
        while s < b.len() && b[s] == b'/' {
            s += 1;
        }
    }
    // remove dup slashes
    while s < b.len() {
        out.push(b[s]);
        if b[s] == b'/' {
            while s + 1 < b.len() && b[s + 1] == b'/' {
                s += 1;
            }
        }
        s += 1;
    }
    let src = out.clone();
    let mut dst: Vec<u8> = src[..d0].to_vec();
    let mut s = d0;
    let sepd = |i: usize| -> bool { i >= src.len() || src[i] == b'/' };
    while s < src.len() {
        if src[s] == b'.' && sepd(s + 1) {
            if s + 1 >= src.len() {
                break;
            }
            s += 2;
            continue;
        }
        if src[s] == b'.' && s + 1 < src.len() && src[s + 1] == b'.' && sepd(s + 2) {
            if dst.len() == d0 {
                if rooted {
                    if s + 2 >= src.len() {
                        break;
                    }
                    s += 3;
                    continue;
                } else {
                    d0 += 3;
                }
            }
            if dst.len() > d0 {
                let mut d = dst.len() - 2;
                while d > d0 && dst[d - 1] != b'/' {
                    d -= 1;
                }
                dst.truncate(d);
                if s + 2 >= src.len() {
                    break;
                }
                s += 3;
                continue;
            }
        }
        while !sepd(s) {
            dst.push(src[s]);
            s += 1;
        }
        if s >= src.len() {
            break;
        }
        dst.push(src[s]);
        s += 1;
    }
    if dst.len() > 1 && dst[dst.len() - 1] == b'/' {
        dst.pop();
    }
    if dst.is_empty() {
        return ".".into();
    }
    String::from_utf8_lossy(&dst).into_owned()
}

#[allow(dead_code)]
const _BLOCK: usize = BLOCKSIZE;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanname_matches_harvey() {
        for (a, b) in [
            ("a//b/./c/", "a/b/c"),
            ("/../x", "/x"),
            ("../x", "../x"),
            ("a/../b", "b"),
            ("a/..", "."),
            ("./", "."),
            ("/", "/"),
            ("//a", "/a"),
            ("a/b/../../..", ".."),
            ("#c/./x", "#c/x"),
        ] {
            assert_eq!(cleanname(a), b, "{a}");
        }
    }

    #[test]
    fn rasp_pieces_track_the_terminal() {
        let mut r = PList::default();
        rgrow(&mut r, 0, 10);
        assert_eq!(r.live(), &[10]);
        assert_eq!(rdata(&mut r, 0, 4), Range::new(0, 4));
        assert_eq!(r.live(), &[4 | M, 6]);
        assert!(rterm(&r, 2));
        assert!(!rterm(&r, 5));
        rgrow(&mut r, 2, 3);
        assert_eq!(r.live(), &[2 | M, 3, 2 | M, 6]);
        rcut(&mut r, 1, 6);
        assert_eq!(r.live(), &[2 | M, 6]);
    }
}
