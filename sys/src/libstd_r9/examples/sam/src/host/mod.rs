//! The sam host: a port of Harvey `sys/src/cmd/sam`.
//!
//! Harvey keeps its state in globals and leaves a command with `longjmp`
//! from `error()`; here the globals live in [`Sam`] and `error()` returns a
//! [`Hiccough`] that unwinds with `?` to the main loop, which then does what
//! `hiccough()` did.  Each submodule ports the C file of the same name.

pub mod address;
pub mod buffer;
pub mod cmd;
pub mod error;
pub mod file;
pub mod io;
pub mod mesg;
pub mod regexp;
pub mod string;
pub mod xec;

use std::io::{Read, Write};

use crate::utf::{self, Rune};
use buffer::Buffer;
use error::{Err, Hiccough, R, Warn, error, error_s};
use file::{FileId, Merge};
use string::{Str, strcmp, strispre};

pub use file::File;

pub const BLOCKSIZE: usize = 2048;
pub const NSUBEXP: usize = 10;
pub const INFINITY: Posn = 0x7FFF_FFFF;

pub type Posn = i64;

/// Whether a terminal is attached, for the panic report (Harvey prints it twice then).
pub static DOWNLOADED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Range {
    pub p1: Posn,
    pub p2: Posn,
}

impl Range {
    pub fn new(p1: Posn, p2: Posn) -> Self {
        Self { p1, p2 }
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Address {
    pub r: Range,
    pub f: Option<FileId>,
}

pub type Rangeset = [Range; NSUBEXP];

pub const SAMNAME: &str = "~~sam~~";
pub const LEFT: [&str; 3] = ["{[(<«", "\n", "'\"`"];
pub const RIGHT: [&str; 3] = ["}])>»", "\n", "'\"`"];

pub const RSAM: &str = "sam";
pub const SAMTERM: &str = "/bin/aux/samterm";
pub const HOME: &str = "home";
pub const TMPDIR: &str = "/tmp";
pub const SAMSAVECMD: &str = "/bin/rc\n/sys/lib/samsave";

/// The shell `!`, `<`, `>` and `|` run: rc on r9, as Harvey's `SHPATH`.
#[cfg(target_os = "r9")]
pub const SHPATH: &str = "/bin/rc";
#[cfg(not(target_os = "r9"))]
pub const SHPATH: &str = "/bin/sh";

/// File state, as `enum State`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum State {
    Clean,
    Dirty,
    Unread,
}

/// All of Harvey sam's globals.
pub struct Sam {
    pub files: Vec<Option<File>>,
    /// The menu: `List file`, sorted by name with `cmd` first.
    pub file: Vec<FileId>,
    pub tempfile: Vec<FileId>,
    pub cmd: Option<FileId>,
    pub curfile: Option<FileId>,
    pub flist: Option<FileId>,
    pub menu: Option<FileId>,
    pub tag: i64,
    pub seq: i64,

    pub genstr: Str,
    pub curwd: Str,
    pub cmdstr: Str,
    pub lastpat: Str,
    pub plan9cmd: Str,
    pub genc: String,
    pub quitok: bool,
    pub downloaded: bool,
    pub bpipeok: bool,
    pub rescuing: bool,
    pub termlocked: i32,
    pub home: String,
    pub samterm: String,
    pub addr: Address,
    pub patset: bool,

    pub line: Vec<Rune>,
    pub linep: usize,
    pub termline: Vec<Rune>,
    pub terminp: usize,
    pub termoutp: usize,
    pub eof: bool,

    pub glooping: i32,
    pub nest: i32,

    pub re: regexp::Regexp,
    pub sel: Rangeset,

    pub outdata: Vec<u8>,
    pub outbuffered: bool,
    pub waitack: bool,
    pub tversion: i64,
    pub rd: crate::mesg::Reader,
    pub rcvbuf: Vec<u8>,
    pub rcvi: usize,
    pub cmdpt: Posn,
    pub cmdptadv: Posn,
    pub snarfbuf: Buffer,

    pub growpos: Posn,
    pub grown: Posn,
    pub shrinkpos: Posn,
    pub shrunk: Posn,
    pub merge: Merge,

    pub errfile: String,
    pub plan9buf: Buffer,
    pub inerror: bool,
    pub exited: bool,

    pub input: Box<dyn Read>,
    pub out: Box<dyn Write>,
    pub err: Box<dyn Write>,
    pub term: Option<std::process::Child>,
}

impl Sam {
    /// A sam whose fd 0, 1 and 2 are `input`, `out` and `err`.
    pub fn new(input: Box<dyn Read>, out: Box<dyn Write>, err: Box<dyn Write>) -> Self {
        let mut s = Self {
            files: Vec::new(),
            file: Vec::new(),
            tempfile: Vec::new(),
            cmd: None,
            curfile: None,
            flist: None,
            menu: None,
            tag: 0,
            seq: 0,
            genstr: Str::new0(),
            curwd: Str::new0(),
            cmdstr: Str::new(),
            lastpat: Str::new0(),
            plan9cmd: Str::new0(),
            genc: String::new(),
            quitok: true,
            downloaded: false,
            bpipeok: false,
            rescuing: false,
            termlocked: 0,
            home: std::env::var(HOME)
                .or_else(|_| std::env::var("HOME"))
                .unwrap_or_else(|_| "/".into()),
            samterm: SAMTERM.to_string(),
            addr: Address::default(),
            patset: false,
            line: vec![0; BLOCKSIZE],
            linep: 0,
            termline: vec![0; BLOCKSIZE],
            terminp: 0,
            termoutp: 0,
            eof: false,
            glooping: 0,
            nest: 0,
            re: regexp::Regexp::default(),
            sel: [Range::default(); NSUBEXP],
            outdata: Vec::new(),
            outbuffered: false,
            waitack: false,
            tversion: 0,
            rd: Default::default(),
            rcvbuf: Vec::new(),
            rcvi: 0,
            cmdpt: 0,
            cmdptadv: 0,
            snarfbuf: Buffer::new(),
            growpos: 0,
            grown: 0,
            shrinkpos: 0,
            shrunk: 0,
            merge: Merge::default(),
            errfile: String::new(),
            plan9buf: Buffer::new(),
            inerror: false,
            exited: false,
            input,
            out,
            err,
            term: None,
        };
        if s.home.is_empty() {
            s.home = "/".into();
        }
        s
    }

    pub fn f(&self, f: FileId) -> &File {
        self.files[f.0].as_ref().expect("closed file")
    }

    pub fn fm(&mut self, f: FileId) -> &mut File {
        self.files[f.0].as_mut().expect("closed file")
    }

    pub fn nc(&self, f: FileId) -> Posn {
        self.f(f).b.nc() as Posn
    }

    /// Open the files named on the command line, as `main` does after
    /// `startup`; each name has its own `setjmp`.
    pub fn open_args(&mut self, names: &[String]) {
        self.getcurwd();
        if !names.is_empty() {
            for name in names {
                let r = (|| -> R<()> {
                    let mut t = Str::from_c(name);
                    t.addc(0)?;
                    self.genstr.duplstr(&t)?;
                    let mut g = self.genstr.clone();
                    self.fixname(&mut g)?;
                    self.genstr = g.clone();
                    let f = self.newfile();
                    self.logsetname(f, &g)
                })();
                if let Err(h) = r {
                    self.hiccough(h);
                }
            }
        } else if !self.downloaded {
            self.newfile();
        }
        self.seq += 1;
        if let Some(&f) = self.file.first() {
            self.current(Some(f));
        }
    }

    /// `cmdloop` under the main `setjmp`, then `trytoquit`.
    pub fn run(&mut self) {
        loop {
            match self.cmdloop() {
                Ok(()) => {}
                Err(h) => {
                    self.hiccough(h);
                    if self.exited {
                        return;
                    }
                    continue;
                }
            }
            if self.exited {
                return;
            }
            match self.trytoquit() {
                Ok(()) => return,
                Err(h) => self.hiccough(h),
            }
        }
    }

    /// What `hiccough` does after the `longjmp` target is reached.
    pub fn hiccough(&mut self, h: Hiccough) {
        if self.rescuing {
            self.exited = true;
            return;
        }
        if let Some(s) = h.0 {
            self.dprint(&format!("{s}\n"));
        }
        self.resetcmd();
        self.resetxec();
        self.inerror = false;
        for f in self.file.clone() {
            if Some(f) == self.cmd {
                continue;
            }
            if self.f(f).seq == self.seq {
                let seq = self.seq;
                let ff = self.fm(f);
                ff.epsilon.clear();
                ff.seq = ff.prevseq;
                ff.dot.r = ff.prevdot;
                ff.mark = ff.prevmark;
                let st = if ff.prevmod { State::Dirty } else { State::Clean };
                let _ = seq;
                self.state(f, st);
            }
        }
        if let Err(h2) = self.update() {
            let _ = h2;
        }
        if let Some(c) = self.curfile {
            if self.f(c).unread {
                self.fm(c).unread = false;
            } else if self.downloaded {
                let tag = self.f(c).tag;
                self.out_ts(crate::mesg::Hmesg::Hcurrent, tag);
            }
        }
    }

    pub fn rescue(&mut self) {
        if self.rescuing {
            return;
        }
        self.rescuing = true;
        let mut io: Option<std::fs::File> = None;
        let mut nblank = 0;
        for f in self.file.clone() {
            if Some(f) == self.cmd || self.f(f).b.nc() == 0 || !self.f(f).isdirty() {
                continue;
            }
            if io.is_none() {
                match std::fs::File::create(format!("{}/sam.save", self.home)) {
                    Ok(fd) => io = Some(fd),
                    Err(_) => return,
                }
            }
            let Some(fd) = io.as_mut() else { return };
            let buf = if self.f(f).name.at(0) != 0 {
                self.f(f).name.to_c()
            } else {
                nblank += 1;
                format!("nameless.{}", nblank - 1)
            };
            let _ = writeln!(fd, "#!{SAMSAVECMD} '{buf}' $* <<'---{buf}'");
            let text = self.f(f).b.read(0, self.f(f).b.nc());
            let _ = fd.write_all(&utf::runes_to_utf(&text));
            let _ = write!(fd, "\n---{buf}\n");
        }
    }

    pub fn trytoclose(&mut self, f: FileId) -> R<()> {
        if Some(f) == self.cmd || self.f(f).deleted {
            return Ok(());
        }
        if self.f(f).isdirty() && !self.f(f).closeok {
            self.fm(f).closeok = true;
            let buf = if self.f(f).name.at(0) != 0 {
                self.f(f).name.to_c()
            } else {
                "nameless file".into()
            };
            return Err(error_s(Err::Emodified, &buf));
        }
        self.fm(f).deleted = true;
        Ok(())
    }

    pub fn trytoquit(&mut self) -> R<()> {
        if !self.quitok {
            for f in self.file.clone() {
                if Some(f) != self.cmd && self.f(f).isdirty() {
                    self.quitok = true;
                    self.eof = false;
                    return Err(error(Err::Echanges));
                }
            }
        }
        Ok(())
    }

    pub fn load(&mut self, f: FileId) -> R<()> {
        self.genstr = self.f(f).name.clone();
        self.filename(f);
        if self.f(f).name.at(0) != 0 {
            let saveaddr = self.addr;
            self.edit(f, 'I' as u32)?;
            self.addr = saveaddr;
        } else {
            let ff = self.fm(f);
            ff.unread = false;
            ff.cleanseq = ff.seq;
        }
        self.fileupdate(f, true, true)?;
        Ok(())
    }

    pub fn cmdupdate(&mut self) -> R<()> {
        if let Some(c) = self.cmd
            && self.f(c).seq != 0
        {
            let d = self.downloaded;
            self.fileupdate(c, false, d)?;
            let nc = self.nc(c);
            self.fm(c).dot.r = Range::new(nc, nc);
            self.telldot(c);
        }
        Ok(())
    }

    pub fn delete(&mut self, f: FileId) {
        if self.downloaded && self.f(f).rasp.is_some() {
            let tag = self.f(f).tag;
            self.out_ts(crate::mesg::Hmesg::Hclose, tag);
        }
        let was_cur = Some(f) == self.curfile;
        self.delfile(f);
        if was_cur {
            self.current(None);
        }
    }

    pub fn update(&mut self) -> R<()> {
        self.settempfile();
        let mut anymod = false;
        for f in self.tempfile.clone() {
            if Some(f) == self.cmd || self.files[f.0].is_none() {
                continue;
            }
            if self.f(f).deleted {
                self.delete(f);
                continue;
            }
            if self.f(f).seq == self.seq && self.fileupdate(f, false, self.downloaded)? {
                anymod = true;
            }
            if self.f(f).rasp.is_some() {
                self.telldot(f);
            }
        }
        if anymod {
            self.seq += 1;
        }
        Ok(())
    }

    pub fn current(&mut self, f: Option<FileId>) -> Option<FileId> {
        self.curfile = f;
        f
    }

    /// `edit`: `e`, `r` and the initial load `I`, reading `genc`.
    pub fn edit(&mut self, f: FileId, cmd: u32) -> R<()> {
        let mut empty = true;
        if cmd == 'r' as u32 {
            self.logdelete(f, self.addr.r.p1, self.addr.r.p2)?;
        }
        if cmd == 'e' as u32 || cmd == 'I' as u32 {
            let nc = self.nc(f);
            self.logdelete(f, 0, nc)?;
            self.addr.r.p2 = nc;
        } else if self.f(f).b.nc() != 0
            || (self.f(f).name.at(0) != 0 && strcmp(&self.genstr, &self.f(f).name) != 0)
        {
            empty = false;
        }
        let mut io = match std::fs::File::open(&self.genc) {
            Ok(io) => io,
            Err(e) => {
                if let Some(c) = self.curfile
                    && self.f(c).unread
                {
                    self.fm(c).unread = false;
                }
                return Err(error::error_r(Err::Eopen, &self.genc.clone(), &error::errstr(&e)));
            }
        };
        let mut nulls = false;
        let p = self.readio(f, &mut io, &mut nulls, empty, true)?;
        let stat = io::statfd(&io);
        drop(io);
        if empty && let Some(st) = stat {
            let ff = self.fm(f);
            ff.dev = st.dev;
            ff.qidpath = st.qid;
            ff.mtime = st.mtime;
            self.checkqid(f);
        }
        self.closeio(if cmd == 'e' as u32 || cmd == 'I' as u32 { -1 } else { p });
        if cmd == 'r' as u32 {
            let p2 = self.addr.r.p2;
            self.fm(f).ndot.r = Range::new(p2, p2 + p);
        } else {
            self.fm(f).ndot.r = Range::new(0, 0);
        }
        self.fm(f).closeok = empty;
        if self.quitok {
            self.quitok = empty;
        } else {
            self.quitok = false;
        }
        self.state(f, if empty && !nulls { State::Clean } else { State::Dirty });
        if empty && !nulls {
            let ff = self.fm(f);
            ff.cleanseq = ff.seq;
        }
        if cmd == 'e' as u32 {
            self.filename(f);
        }
        Ok(())
    }

    /// `getname`: the file name argument into `genstr`/`genc`; its length.
    pub fn getname(&mut self, f: Option<FileId>, s: Option<&Str>, save: bool) -> R<usize> {
        self.genstr.zero();
        self.genc.clear();
        match s {
            Some(s) if s.at(0) != 0 => {
                let c = s.at(0);
                if c != ' ' as u32 && c != '\t' as u32 {
                    return Err(error(Err::Eblank));
                }
                let mut i = 0;
                while s.at(i) == ' ' as u32 || s.at(i) == '\t' as u32 {
                    i += 1;
                }
                while s.at(i) > ' ' as u32 {
                    self.genstr.addc(s.at(i))?;
                    i += 1;
                }
                if s.at(i) != 0 {
                    return Err(error(Err::Enewline));
                }
                let mut g = self.genstr.clone();
                self.fixname(&mut g)?;
                self.genstr = g.clone();
                if let Some(f) = f
                    && (save || self.f(f).name.at(0) == 0)
                {
                    self.logsetname(f, &g)?;
                    if strcmp(&self.f(f).name, &g) != 0 {
                        self.quitok = false;
                        let ff = self.fm(f);
                        ff.closeok = false;
                        ff.qidpath = 0;
                        ff.mtime = 0;
                        self.state(f, State::Dirty);
                    }
                }
            }
            _ => {
                if let Some(f) = f {
                    self.genstr = self.f(f).name.clone();
                }
            }
        }
        self.genc = self.genstr.to_c();
        let mut i = self.genstr.n();
        if i > 0 && self.genstr.s[i - 1] == 0 {
            i -= 1;
        }
        Ok(i)
    }

    pub fn filename(&mut self, f: FileId) {
        self.genc = self.genstr.to_c();
        let line = format!(
            "{}{}{} {}\n",
            self.menuflags(f).0,
            self.menuflags(f).1,
            self.menuflags(f).2,
            self.genc
        );
        self.dprint(&line);
    }

    /// `" '"[f->mod]`, `"-+"[f->rasp!=0]`, `" ."[f==curfile]`.
    pub fn menuflags(&self, f: FileId) -> (char, char, char) {
        let ff = self.f(f);
        (
            if ff.mod_ { '\'' } else { ' ' },
            if ff.rasp.is_some() { '+' } else { '-' },
            if Some(f) == self.curfile { '.' } else { ' ' },
        )
    }

    pub fn undostep(&mut self, f: FileId, isundo: bool) -> R<()> {
        let mod_ = self.f(f).mod_;
        self.fileundo(f, isundo, true, true)?;
        let ff = self.fm(f);
        ff.ndot = ff.dot;
        if ff.mod_ {
            ff.closeok = false;
            self.quitok = false;
        } else {
            ff.closeok = true;
        }
        if self.f(f).mod_ != mod_ {
            self.fm(f).mod_ = mod_;
            self.state(f, if mod_ { State::Clean } else { State::Dirty });
        }
        Ok(())
    }

    pub fn undo(&mut self, isundo: bool) -> R<bool> {
        let Some(c) = self.curfile else { return Ok(false) };
        let max = self.undoseq(c, isundo);
        if max == 0 {
            return Ok(false);
        }
        self.settempfile();
        for f in self.tempfile.clone() {
            if Some(f) != self.cmd && self.files[f.0].is_some() && self.undoseq(f, isundo) == max {
                self.undostep(f, isundo)?;
            }
        }
        Ok(true)
    }

    /// `readcmd`: run `s` through `<` into a scratch file, then genstr.
    pub fn readcmd(&mut self, s: &Str) -> R<i32> {
        if let Some(fl) = self.flist.take() {
            self.files[fl.0] = None;
        }
        let fl = self.fileopen();
        self.flist = Some(fl);
        self.addr.r = Range::new(0, self.nc(fl));
        self.addr.f = Some(fl);
        let retcode = self.plan9(Some(fl), '<' as u32, s, false)?;
        self.fileupdate(fl, false, false)?;
        self.fm(fl).seq = 0;
        if self.f(fl).b.nc() > BLOCKSIZE {
            return Err(error(Err::Etoolong));
        }
        self.genstr.zero();
        let text = self.f(fl).b.read(0, self.f(fl).b.nc());
        self.genstr.s = text;
        self.genstr.addc(0)?;
        Ok(retcode)
    }

    pub fn getcurwd(&mut self) {
        let buf =
            std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        self.curwd = Str::from_c(&buf);
        if self.curwd.n() == 0 {
            self.warn(Warn::Wpwd);
        } else if self.curwd.s[self.curwd.n() - 1] != '/' as u32 {
            self.curwd.s.push('/' as u32);
        }
    }

    pub fn cd(&mut self, s: &Str) -> R<()> {
        self.getcurwd();
        let dir = if self.getname(None, Some(s), false)? > 0 {
            self.genc.clone()
        } else {
            self.home.clone()
        };
        if let Err(e) = std::env::set_current_dir(&dir) {
            return Err(self.syserror("chdir", &e));
        }
        if let Ok(mut fd) = std::fs::OpenOptions::new().write(true).open("/dev/wdir") {
            let _ = fd.write_all(dir.as_bytes());
        }
        self.dprint("!\n");
        let owd = self.curwd.clone();
        self.getcurwd();
        self.settempfile();
        for f in self.tempfile.clone() {
            if Some(f) == self.cmd {
                continue;
            }
            let n0 = self.f(f).name.at(0);
            if n0 != '/' as u32 && n0 != 0 {
                let mut name = self.f(f).name.clone();
                name.insert(&owd.s, 0)?;
                self.fixname(&mut name)?;
                self.fm(f).name = name;
                self.sortname(f);
            } else if strispre(&self.curwd, &self.f(f).name) {
                let mut name = self.f(f).name.clone();
                self.fixname(&mut name)?;
                self.fm(f).name = name;
                self.sortname(f);
            }
        }
        Ok(())
    }

    pub fn loadflist(&mut self, s: &mut Str) -> R<Rune> {
        let c = s.at(0);
        let mut i = 0;
        while s.at(i) == ' ' as u32 || s.at(i) == '\t' as u32 {
            i += 1;
        }
        if (c == ' ' as u32 || c == '\t' as u32) && s.at(i) != '\n' as u32 {
            if s.at(i) == '<' as u32 {
                s.delete(0, i + 1);
                self.readcmd(s)?;
            } else {
                self.genstr.zero();
                loop {
                    let c = s.at(i);
                    i += 1;
                    if c == 0 || c == '\n' as u32 {
                        break;
                    }
                    self.genstr.addc(c)?;
                }
                self.genstr.addc(0)?;
            }
        } else {
            if c != '\n' as u32 {
                return Err(error(Err::Eblank));
            }
            self.genstr.dupl(&[0])?;
        }
        self.genc = self.genstr.to_c();
        Ok(self.genstr.at(0))
    }

    pub fn readflist(&mut self, readall: bool, delete: bool) -> R<Option<FileId>> {
        let mut f: Option<FileId> = None;
        let mut i = 0usize;
        loop {
            if !(f.is_none() || readall || delete) {
                break;
            }
            let n = i.min(self.genstr.n());
            self.genstr.delete(0, n);
            i = 0;
            while matches!(char::from_u32(self.genstr.at(i)), Some(' ' | '\t' | '\n')) {
                i += 1;
            }
            if i >= self.genstr.n() {
                break;
            }
            self.genstr.delete(0, i);
            i = 0;
            loop {
                let c = self.genstr.at(i);
                if c == 0 || c == ' ' as u32 || c == '\t' as u32 || c == '\n' as u32 {
                    break;
                }
                i += 1;
            }
            if i == 0 {
                break;
            }
            if i < self.genstr.n() {
                self.genstr.s[i] = 0;
            }
            let mut t = Str::from_runes(&self.genstr.s[..(i + 1).min(self.genstr.n())]);
            self.fixname(&mut t)?;
            f = self.lookfile(&t);
            if delete {
                match f {
                    None => self.warn_s_str(Warn::Wfile, &t),
                    Some(ff) => self.trytoclose(ff)?,
                }
            } else if f.is_none() && readall {
                let nf = self.newfile();
                self.logsetname(nf, &t)?;
                f = Some(nf);
            }
            i += 1;
        }
        Ok(f)
    }

    pub fn tofile(&mut self, s: &Str) -> R<FileId> {
        if s.at(0) != ' ' as u32 {
            return Err(error(Err::Eblank));
        }
        let mut s = s.clone();
        let f = if self.loadflist(&mut s)? == 0 {
            let g = self.genstr.clone();
            match self.lookfile(&g) {
                Some(f) => f,
                None => return Err(error_s(Err::Emenu, &self.genc.clone())),
            }
        } else {
            match self.readflist(false, false)? {
                Some(f) => f,
                None => return Err(error_s(Err::Emenu, &self.genc.clone())),
            }
        };
        self.current(Some(f));
        Ok(f)
    }

    pub fn getfile(&mut self, s: &Str) -> R<FileId> {
        let mut s = s.clone();
        let f = if self.loadflist(&mut s)? == 0 {
            let f = self.newfile();
            let g = self.genstr.clone();
            self.logsetname(f, &g)?;
            f
        } else {
            match self.readflist(true, false)? {
                Some(f) => f,
                None => return Err(error(Err::Eblank)),
            }
        };
        self.current(Some(f));
        Ok(f)
    }

    pub fn closefiles(&mut self, f: Option<FileId>, s: &Str) -> R<()> {
        if s.at(0) == 0 {
            match f {
                None => return Err(error(Err::Enofile)),
                Some(f) => return self.trytoclose(f),
            }
        }
        if s.at(0) != ' ' as u32 {
            return Err(error(Err::Eblank));
        }
        let mut s = s.clone();
        if self.loadflist(&mut s)? == 0 {
            return Err(error(Err::Enewline));
        }
        self.readflist(false, true)?;
        Ok(())
    }

    pub fn copy(&mut self, f: FileId, addr2: Address) -> R<()> {
        let a2f = addr2.f.expect("copy");
        let mut p = self.addr.r.p1;
        while p < self.addr.r.p2 {
            let ni = (self.addr.r.p2 - p).min(BLOCKSIZE as Posn);
            let buf = self.f(f).b.read(p as usize, ni as usize);
            self.loginsert(a2f, addr2.r.p2, &buf)?;
            p += ni;
        }
        let dot = self.f(f).dot.r;
        let ff = self.fm(a2f);
        ff.ndot.r.p2 = addr2.r.p2 + (dot.p2 - dot.p1);
        ff.ndot.r.p1 = addr2.r.p2;
        Ok(())
    }

    pub fn move_(&mut self, f: FileId, addr2: Address) -> R<()> {
        if self.addr.r.p2 <= addr2.r.p2 {
            self.logdelete(f, self.addr.r.p1, self.addr.r.p2)?;
            self.copy(f, addr2)
        } else if self.addr.r.p1 >= addr2.r.p2 {
            self.copy(f, addr2)?;
            self.logdelete(f, self.addr.r.p1, self.addr.r.p2)
        } else {
            Err(error(Err::Eoverlap))
        }
    }

    pub fn nlcount(&self, f: FileId, mut p0: Posn, p1: Posn) -> Posn {
        let mut nl = 0;
        while p0 < p1 {
            if self.filereadc(f, p0) == '\n' as i64 {
                nl += 1;
            }
            p0 += 1;
        }
        nl
    }

    pub fn printposn(&mut self, f: FileId, charsonly: bool) {
        let a = self.addr.r;
        let mut s = String::new();
        if !charsonly {
            let l1 = 1 + self.nlcount(f, 0, a.p1);
            let mut l2 = l1 + self.nlcount(f, a.p1, a.p2);
            if a.p2 > 0 && a.p2 > a.p1 && self.filereadc(f, a.p2 - 1) == '\n' as i64 {
                l2 -= 1;
            }
            s.push_str(&l1.to_string());
            if l2 != l1 {
                s.push_str(&format!(",{l2}"));
            }
            s.push_str("; ");
        }
        s.push_str(&format!("#{}", a.p1));
        if a.p2 != a.p1 {
            s.push_str(&format!(",#{}", a.p2));
        }
        s.push('\n');
        self.dprint(&s);
    }

    pub fn settempfile(&mut self) {
        self.tempfile.clone_from(&self.file);
    }

    /// `dprint`: everything sam says goes through `termwrite`.
    pub fn dprint(&mut self, s: &str) {
        self.termwrite(s);
    }

    pub fn warn(&mut self, w: Warn) {
        self.dprint(&format!("?warning: {}\n", error::wmsg(w)));
    }

    pub fn warn_s(&mut self, w: Warn, a: &str) {
        self.dprint(&format!("?warning: {} `{}'\n", error::wmsg(w), a));
    }

    /// `warn_S`, `print_s`: the counted string, NULs and all.
    pub fn warn_s_str(&mut self, w: Warn, a: &Str) {
        let s = utf::to_string(&a.s[..a.s.iter().position(|&c| c == 0).unwrap_or(a.n())]);
        self.dprint(&format!("?warning: {} `{}'\n", error::wmsg(w), s));
    }

    pub fn warn_ss(&mut self, w: Warn, a: &Str, b: &Str) {
        let msg = format!("?warning: {}: `{}' and `{}'\n", error::wmsg(w), a.to_c(), b.to_c());
        self.dprint(&msg);
    }

    pub fn termwrite(&mut self, s: &str) {
        if self.downloaded {
            let p = utf::runes(s);
            if let Some(c) = self.cmd {
                let _ = self.loginsert(c, self.cmdpt, &p);
            } else {
                let _ = self.cmdstr.insert(&p, self.cmdstr.n());
            }
            self.cmdptadv += p.len() as Posn;
        } else {
            let _ = self.err.write_all(s.as_bytes());
            let _ = self.err.flush();
        }
    }

    /// `syserror`: report a failed system call once per command.
    pub fn syserror(&mut self, a: &str, e: &std::io::Error) -> Hiccough {
        if !self.inerror {
            self.inerror = true;
            self.dprint(&format!("{a}: "));
            return error_s(Err::Eio, &error::errstr(e));
        }
        Hiccough(None)
    }

    /// `Write(1, ...)`.
    pub fn write1(&mut self, b: &[u8]) -> R<()> {
        match self.out.write_all(b).and_then(|_| self.out.flush()) {
            Ok(()) => Ok(()),
            Err(e) => Err(self.syserror("write", &e)),
        }
    }
}
