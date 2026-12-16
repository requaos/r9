//! Harvey `sam/io.c` (files and starting the terminal), `shell.c` (`! < > |`)
//! and the stat half of `plan9.c`.

use std::fs;
use std::io::{Read, Write};
use std::process::{Command, Stdio};

use super::error::{Err, R, Warn, error, error_r, errstr};
use super::file::FileId;
use super::string::{Str, strcmp};
use super::{BLOCKSIZE, Posn, SHPATH, Sam, State, TMPDIR};
use crate::mesg::{Hmesg, VERSION};
use crate::utf;

/// What `statfile`/`statfd` report.
#[derive(Copy, Clone, Debug)]
pub struct Stat {
    pub dev: u64,
    pub qid: u64,
    pub mtime: u32,
    pub length: u64,
    pub appendonly: bool,
}

#[cfg(target_os = "r9")]
fn tostat(m: &fs::Metadata) -> Stat {
    use std::os::r9::fs::MetadataExt;
    Stat {
        dev: m.type_() as u64 | ((m.dev() as u64) << 16),
        qid: m.qid().path,
        mtime: m.mtime(),
        length: m.length(),
        appendonly: m.mode() & 0x4000_0000 != 0,
    }
}

#[cfg(all(unix, not(target_os = "r9")))]
fn tostat(m: &fs::Metadata) -> Stat {
    use std::os::unix::fs::MetadataExt;
    Stat { dev: m.dev(), qid: m.ino(), mtime: m.mtime() as u32, length: m.len(), appendonly: false }
}

#[cfg(not(any(unix, target_os = "r9")))]
fn tostat(m: &fs::Metadata) -> Stat {
    Stat { dev: 0, qid: 0, mtime: 0, length: m.len(), appendonly: false }
}

pub fn statfile(name: &str) -> Option<Stat> {
    fs::metadata(name).ok().map(|m| tostat(&m))
}

pub fn statfd(f: &fs::File) -> Option<Stat> {
    f.metadata().ok().map(|m| tostat(&m))
}

impl Sam {
    pub fn checkqid(&mut self, f: FileId) {
        let w = self.whichmenu(f);
        for i in 1..self.file.len() {
            let g = self.file[i];
            if w == Some(i) {
                continue;
            }
            if self.f(f).dev == self.f(g).dev && self.f(f).qidpath == self.f(g).qidpath {
                let (a, b) = (self.f(f).name.clone(), self.f(g).name.clone());
                self.warn_ss(Warn::Wdupfile, &a, &b);
            }
        }
    }

    pub fn writef(&mut self, f: FileId) -> R<()> {
        let samename = strcmp(&self.genstr, &self.f(f).name) == 0;
        let name = self.f(f).name.to_c();
        let mut newfile = false;
        match statfile(&name) {
            None => newfile = true,
            Some(st) => {
                let ff = self.f(f);
                if samename && (ff.dev != st.dev || ff.qidpath != st.qid || ff.mtime < st.mtime) {
                    let ff = self.fm(f);
                    ff.dev = st.dev;
                    ff.qidpath = st.qid;
                    ff.mtime = st.mtime;
                    let g = self.genstr.clone();
                    self.warn_s_str(Warn::Wdate, &g);
                    return Ok(());
                }
            }
        }
        self.genc = self.genstr.to_c();
        let genc = self.genc.clone();
        let mut io = match fs::File::create(&genc) {
            Ok(io) => io,
            Err(e) => return Err(error_r(Err::Ecreate, &genc, &errstr(&e))),
        };
        self.dprint(&format!("{genc}: "));
        if let Some(st) = statfd(&io)
            && st.appendonly
            && st.length > 0
        {
            return Err(error(Err::Eappend));
        }
        let n = self.writeio(f, &mut io)?;
        if self.f(f).name.at(0) == 0 || samename {
            if self.addr.r.p1 == 0 && self.addr.r.p2 == self.nc(f) {
                let ff = self.fm(f);
                ff.cleanseq = ff.seq;
            }
            let st = if self.f(f).cleanseq == self.f(f).seq { State::Clean } else { State::Dirty };
            self.state(f, st);
        }
        if newfile {
            self.dprint("(new file) ");
        }
        if self.addr.r.p2 > 0 && self.filereadc(f, self.addr.r.p2 - 1) != '\n' as i64 {
            self.warn(Warn::Wnotnewline);
        }
        drop(io);
        self.closeio(n);
        if (self.f(f).name.at(0) == 0 || samename)
            && let Some(st) = statfile(&genc)
        {
            let ff = self.fm(f);
            ff.dev = st.dev;
            ff.qidpath = st.qid;
            ff.mtime = st.mtime;
            self.checkqid(f);
        }
        Ok(())
    }

    /// `readio`: read `io` into `f` at `addr.r.p2`; returns the runes read.
    pub fn readio(
        &mut self,
        f: FileId,
        io: &mut dyn Read,
        nulls: &mut bool,
        _setdate: bool,
        toterm: bool,
    ) -> R<Posn> {
        *nulls = false;
        let nt;
        if self.f(f).unread {
            let n = match self.fm(f).b.load(0, io, nulls) {
                Ok(n) => n,
                Err(_) => return Err(error(Err::Ebufload)),
            };
            nt = n as Posn;
            if toterm {
                self.raspload(f);
            }
        } else {
            let p = self.addr.r.p2;
            let mut total: Posn = 0;
            let mut pend: Vec<u8> = Vec::new();
            let mut buf = vec![0u8; BLOCKSIZE];
            loop {
                let want = BLOCKSIZE - pend.len();
                let n = match io.read(&mut buf[..want]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let mut data = std::mem::take(&mut pend);
                data.extend_from_slice(&buf[..n]);
                let mut r = Vec::with_capacity(data.len());
                let mut s = 0;
                while s < data.len() {
                    if data[s] < 0x80 {
                        if data[s] != 0 {
                            r.push(data[s] as u32);
                        } else {
                            *nulls = true;
                        }
                        s += 1;
                        continue;
                    }
                    if utf::fullrune(&data[s..]) {
                        let (c, w) = utf::chartorune(&data[s..]);
                        if c != 0 {
                            r.push(c);
                        } else {
                            *nulls = true;
                        }
                        s += w;
                        continue;
                    }
                    pend = data[s..].to_vec();
                    break;
                }
                self.loginsert(f, p, &r)?;
                total += r.len() as Posn;
            }
            if !pend.is_empty() {
                *nulls = true;
            }
            nt = total;
        }
        if *nulls {
            self.warn(Warn::Wnulls);
        }
        Ok(nt)
    }

    pub fn writeio(&mut self, f: FileId, io: &mut dyn Write) -> R<Posn> {
        let mut p = self.addr.r.p1;
        while p < self.addr.r.p2 {
            let n = (self.addr.r.p2 - p).min(BLOCKSIZE as Posn);
            let buf = self.f(f).b.read(p as usize, n as usize);
            let c = utf::runes_to_utf(&buf);
            if let Err(e) = io.write_all(&c) {
                if !self.inerror {
                    return Err(self.syserror("write", &e));
                }
                if p > 0 {
                    p += n;
                }
                break;
            }
            p += n;
        }
        Ok(p - self.addr.r.p1)
    }

    pub fn closeio(&mut self, p: Posn) {
        if p >= 0 {
            self.dprint(&format!("#{p}\n"));
        }
    }

    /// `plan9`: run a shell command; `!` alone, `<` replaces dot with its
    /// output, `>` feeds it dot and `|` does both.
    pub fn plan9(&mut self, f: Option<FileId>, type_: u32, s: &Str, nest: bool) -> R<i32> {
        if s.at(0) == 0 && self.plan9cmd.at(0) == 0 {
            return Err(error(Err::Enocmd));
        } else if s.at(0) != 0 {
            self.plan9cmd.duplstr(s)?;
        }
        if self.downloaded {
            self.errfile = format!("{TMPDIR}/sam.err");
            let _ = fs::remove_file(&self.errfile);
        }
        let t = char::from_u32(type_).unwrap_or('!');
        if t == '|' {
            let ff = f.expect("|");
            self.plan9buf =
                self.snarf_into(ff, self.addr.r.p1, self.addr.r.p2, true).unwrap_or_default();
        }
        let mut cmd = Command::new(SHPATH);
        cmd.arg("-c").arg(self.plan9cmd.to_c());
        let errfd = if self.downloaded {
            Some(fs::File::create(&self.errfile).or_else(|_| fs::File::create("/dev/null")))
        } else {
            None
        };
        let errfd = match errfd {
            Some(Ok(fd)) => Some(fd),
            Some(Err(_)) => None,
            None => None,
        };
        let err_stdio = || -> Stdio {
            match errfd.as_ref().and_then(|e| e.try_clone().ok()) {
                Some(e) => Stdio::from(e),
                None => Stdio::inherit(),
            }
        };
        cmd.stderr(err_stdio());
        match t {
            '!' => {
                if self.downloaded {
                    cmd.stdout(err_stdio()).stdin(Stdio::null());
                }
            }
            '>' => {
                cmd.stdin(Stdio::piped());
                if self.downloaded {
                    cmd.stdout(err_stdio());
                }
            }
            '<' => {
                cmd.stdout(Stdio::piped()).stdin(Stdio::null());
            }
            _ => {
                cmd.stdout(Stdio::piped()).stdin(Stdio::piped());
            }
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(_) => return Err(error(Err::Efork)),
        };
        if t == '<' || t == '|' {
            let ff = f.expect("<");
            if t == '|' {
                let text = utf::runes_to_utf(&self.plan9buf.read(0, self.plan9buf.nc()));
                if let Some(mut stdin) = child.stdin.take() {
                    std::thread::spawn(move || {
                        let _ = stdin.write_all(&text);
                    });
                }
            }
            if self.downloaded && self.addr.r.p1 != self.addr.r.p2 {
                self.out_tl(Hmesg::Hsnarflen, self.addr.r.p2 - self.addr.r.p1);
            }
            self.snarf(ff, self.addr.r.p1, self.addr.r.p2);
            self.logdelete(ff, self.addr.r.p1, self.addr.r.p2)?;
            let mut out = child.stdout.take().expect("pipe");
            self.fm(ff).tdot.p1 = -1;
            let mut nulls = false;
            let n = self.readio(ff, &mut out, &mut nulls, false, false)?;
            let p2 = self.addr.r.p2;
            self.fm(ff).ndot.r = super::Range::new(p2, p2 + n);
            self.closeio(-1);
        } else if t == '>' {
            let ff = f.expect(">");
            let mut stdin = child.stdin.take().expect("pipe");
            self.bpipeok = true;
            let r = self.writeio(ff, &mut stdin);
            self.bpipeok = false;
            drop(stdin);
            r?;
            self.closeio(-1);
        }
        let retmsg = match child.wait() {
            Ok(st) if st.success() => String::new(),
            Ok(st) => match st.code() {
                Some(c) => format!("exit {c}"),
                None => st.to_string(),
            },
            Err(e) => errstr(&e),
        };
        if (t == '|' || t == '<') && !retmsg.is_empty() {
            self.warn_s(Warn::Wbadstatus, &retmsg);
        }
        if self.downloaded {
            self.checkerrs();
        }
        if !nest {
            self.dprint("!\n");
        }
        Ok(if retmsg.is_empty() { 0 } else { -1 })
    }

    fn checkerrs(&mut self) {
        let errfile = self.errfile.clone();
        match statfile(&errfile) {
            Some(st) if st.length != 0 => {
                if let Ok(mut f) = fs::File::open(&errfile) {
                    let mut buf = vec![0u8; 255];
                    if let Ok(n) = f.read(&mut buf)
                        && n > 0
                    {
                        let mut nl = 0;
                        let mut p = 0;
                        while nl < 3 && p < n {
                            if buf[p] == b'\n' {
                                nl += 1;
                            }
                            p += 1;
                        }
                        let s = String::from_utf8_lossy(&buf[..p]).into_owned();
                        self.dprint(&s);
                        if (p as u64) < st.length - 1 {
                            self.dprint(&format!("(sam: more in {errfile})\n"));
                        }
                    }
                }
            }
            _ => {
                let _ = fs::remove_file(&errfile);
            }
        }
    }

    /// `startup` with `-R`: the terminal is already on the other end of fd 0/1.
    pub fn startup_remote(&mut self) {
        self.downloaded = true;
        super::DOWNLOADED.store(true, std::sync::atomic::Ordering::Relaxed);
        self.out_ts(Hmesg::Hversion, VERSION as i64);
    }

    /// `startup` and `bootterm`: run samterm on a pipe and talk to it.
    pub fn startup(&mut self, termargs: &[String]) -> Result<(), String> {
        let mut child = Command::new(&self.samterm)
            .args(termargs)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("can't exec: {}: {e}", self.samterm))?;
        let from = child.stdout.take().ok_or("no pipe")?;
        let to = child.stdin.take().ok_or("no pipe")?;
        self.input = Box::new(from);
        self.out = Box::new(to);
        self.term = Some(child);
        self.downloaded = true;
        super::DOWNLOADED.store(true, std::sync::atomic::Ordering::Relaxed);
        self.out_ts(Hmesg::Hversion, VERSION as i64);
        Ok(())
    }
}
