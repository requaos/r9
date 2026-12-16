//! Harvey `sam/cmd.c` and `parse.h`: reading and parsing commands.

use super::error::{Err, R, Warn, error, error_c};
use super::string::Str;
use super::{BLOCKSIZE, Posn, Sam};
use crate::mesg::Hmesg;
use crate::utf::{self, Rune};

#[derive(Clone, Debug, Default)]
pub struct Addr {
    /// `# l / ? " . $ ' * + - , ;`
    pub typ: u32,
    pub re: Option<Str>,
    pub left: Option<Box<Addr>>,
    pub num: Posn,
    /// The next simple address, or the right side of `,` and `;`.
    pub next: Option<Box<Addr>>,
}

#[derive(Clone, Debug, Default)]
pub struct Cmd {
    pub addr: Option<Box<Addr>>,
    pub re: Option<Str>,
    pub ccmd: Option<Box<Cmd>>,
    pub text: Option<Str>,
    pub caddr: Option<Box<Addr>>,
    pub next: Option<Box<Cmd>>,
    pub num: i64,
    pub flag: u32,
    pub cmdc: u32,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Defaddr {
    No,
    Dot,
    All,
}

pub struct Cmdtab {
    pub cmdc: u32,
    pub text: bool,
    pub regexp: bool,
    pub addr: bool,
    pub defcmd: u32,
    pub defaddr: Defaddr,
    pub count: i32,
    pub token: Option<&'static str>,
}

pub const CD: u32 = 'c' as u32 | 0x100;
const LINEX: Option<&str> = Some("\n");
const WORDX: Option<&str> = Some(" \t\n");

macro_rules! ct {
    ($c:expr, $text:expr, $re:expr, $addr:expr, $def:expr, $da:ident, $count:expr, $tok:expr) => {
        Cmdtab {
            cmdc: $c as u32,
            text: $text != 0,
            regexp: $re != 0,
            addr: $addr != 0,
            defcmd: $def as u32,
            defaddr: Defaddr::$da,
            count: $count,
            token: $tok,
        }
    };
}

pub static CMDTAB: &[Cmdtab] = &[
    ct!('\n', 0, 0, 0, 0, Dot, 0, None),
    ct!('a', 1, 0, 0, 0, Dot, 0, None),
    ct!('b', 0, 0, 0, 0, No, 0, LINEX),
    ct!('B', 0, 0, 0, 0, No, 0, LINEX),
    ct!('c', 1, 0, 0, 0, Dot, 0, None),
    ct!('d', 0, 0, 0, 0, Dot, 0, None),
    ct!('D', 0, 0, 0, 0, No, 0, LINEX),
    ct!('e', 0, 0, 0, 0, No, 0, WORDX),
    ct!('f', 0, 0, 0, 0, No, 0, WORDX),
    ct!('g', 0, 1, 0, 'p', Dot, 0, None),
    ct!('i', 1, 0, 0, 0, Dot, 0, None),
    ct!('k', 0, 0, 0, 0, Dot, 0, None),
    ct!('m', 0, 0, 1, 0, Dot, 0, None),
    ct!('n', 0, 0, 0, 0, No, 0, None),
    ct!('p', 0, 0, 0, 0, Dot, 0, None),
    ct!('q', 0, 0, 0, 0, No, 0, None),
    ct!('r', 0, 0, 0, 0, Dot, 0, WORDX),
    ct!('s', 0, 1, 0, 0, Dot, 1, None),
    ct!('t', 0, 0, 1, 0, Dot, 0, None),
    ct!('u', 0, 0, 0, 0, No, 2, None),
    ct!('v', 0, 1, 0, 'p', Dot, 0, None),
    ct!('w', 0, 0, 0, 0, All, 0, WORDX),
    ct!('x', 0, 1, 0, 'p', Dot, 0, None),
    ct!('y', 0, 1, 0, 'p', Dot, 0, None),
    ct!('X', 0, 1, 0, 'f', No, 0, None),
    ct!('Y', 0, 1, 0, 'f', No, 0, None),
    ct!('!', 0, 0, 0, 0, No, 0, LINEX),
    ct!('>', 0, 0, 0, 0, Dot, 0, LINEX),
    ct!('<', 0, 0, 0, 0, Dot, 0, LINEX),
    ct!('|', 0, 0, 0, 0, Dot, 0, LINEX),
    ct!('=', 0, 0, 0, 0, Dot, 0, LINEX),
    ct!(CD, 0, 0, 0, 0, No, 0, WORDX),
];

pub fn lookup(c: u32) -> Option<usize> {
    CMDTAB.iter().position(|t| t.cmdc == c)
}

impl Sam {
    pub fn resetcmd(&mut self) {
        self.linep = 0;
        self.line[0] = 0;
        self.terminp = 0;
        self.termoutp = 0;
    }

    fn read_byte(&mut self) -> Option<u8> {
        let mut b = [0u8; 1];
        loop {
            match self.input.read(&mut b) {
                Ok(0) => return None,
                Ok(_) => return Some(b[0]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
    }

    pub fn inputc(&mut self) -> R<i64> {
        loop {
            let r;
            if self.downloaded {
                while self.termoutp == self.terminp {
                    self.cmdupdate()?;
                    if self.patset {
                        self.tellpat();
                    }
                    while self.termlocked > 0 {
                        self.out_t0(Hmesg::Hunlock);
                        self.termlocked -= 1;
                    }
                    if !self.rcv()? {
                        return Ok(-1);
                    }
                    if self.exited {
                        return Ok(-1);
                    }
                }
                r = self.termline[self.termoutp];
                self.termoutp += 1;
                if self.termoutp == self.terminp {
                    self.terminp = 0;
                    self.termoutp = 0;
                }
            } else {
                let mut buf = Vec::new();
                loop {
                    match self.read_byte() {
                        None => return Ok(-1),
                        Some(b) => buf.push(b),
                    }
                    if utf::fullrune(&buf) {
                        break;
                    }
                }
                r = utf::chartorune(&buf).0;
            }
            if r == 0 {
                self.warn(Warn::Wnulls);
                continue;
            }
            return Ok(r as i64);
        }
    }

    pub fn inputline(&mut self) -> R<bool> {
        let mut i = self.linep;
        loop {
            let c = self.inputc()?;
            if c <= 0 {
                return Ok(false);
            }
            if i == self.line.len() - 1 {
                if self.linep == 0 {
                    return Err(error(Err::Etoolong));
                }
                let start = self.linep;
                self.line.copy_within(start..i, 0);
                i -= start;
                self.linep = 0;
            }
            self.line[i] = c as Rune;
            i += 1;
            if c == '\n' as i64 {
                break;
            }
        }
        self.line[i] = 0;
        Ok(true)
    }

    pub fn getch(&mut self) -> R<i64> {
        if self.eof {
            return Ok(-1);
        }
        if self.line[self.linep] == 0 && !self.inputline()? {
            self.eof = true;
            return Ok(-1);
        }
        let c = self.line[self.linep];
        self.linep += 1;
        Ok(c as i64)
    }

    pub fn nextc(&self) -> i64 {
        let c = self.line[self.linep];
        if c == 0 { -1 } else { c as i64 }
    }

    pub fn ungetch(&mut self) {
        assert!(self.linep > 0, "ungetch");
        self.linep -= 1;
    }

    pub fn getnum(&mut self, signok: i32) -> R<Posn> {
        let mut n: Posn = 0;
        let mut sign = 1;
        if signok > 1 && self.nextc() == '-' as i64 {
            sign = -1;
            self.getch()?;
        }
        let c = self.nextc();
        if !(('0' as i64)..=('9' as i64)).contains(&c) {
            return Ok(sign);
        }
        loop {
            let c = self.getch()?;
            if !(('0' as i64)..=('9' as i64)).contains(&c) {
                break;
            }
            n = n.wrapping_mul(10).wrapping_add(c - '0' as i64);
        }
        self.ungetch();
        Ok(sign * n)
    }

    pub fn skipbl(&mut self) -> R<i64> {
        let mut c;
        loop {
            c = self.getch()?;
            if c != ' ' as i64 && c != '\t' as i64 {
                break;
            }
        }
        if c >= 0 {
            self.ungetch();
        }
        Ok(c)
    }

    pub fn termcommand(&mut self) -> R<()> {
        let cmd = self.cmd.expect("termcommand");
        let nc = self.nc(cmd);
        let mut p = self.cmdpt;
        while p < nc {
            if self.terminp >= self.termline.len() {
                self.cmdpt = nc;
                return Err(error(Err::Etoolong));
            }
            self.termline[self.terminp] = self.filereadc(cmd, p) as Rune;
            self.terminp += 1;
            p += 1;
        }
        self.cmdpt = nc;
        Ok(())
    }

    pub fn cmdloop(&mut self) -> R<()> {
        loop {
            if !self.downloaded
                && let Some(c) = self.curfile
                && self.f(c).unread
            {
                self.load(c)?;
            }
            let Some(cmdp) = self.parsecmd(0)? else {
                if self.downloaded && !self.exited {
                    self.rescue();
                    self.exited = true;
                }
                break;
            };
            if self.exited {
                break;
            }
            let ocurfile = self.curfile;
            let loaded = self.curfile.is_some_and(|c| !self.f(c).unread);
            if !self.cmdexec(self.curfile, &cmdp)? {
                break;
            }
            self.cmdupdate()?;
            self.update()?;
            if self.downloaded
                && let Some(c) = self.curfile
                && (ocurfile != self.curfile || (!loaded && !self.f(c).unread))
            {
                let tag = self.f(c).tag;
                self.out_ts(Hmesg::Hcurrent, tag);
            }
            if self.downloaded
                && let Some(c) = self.curfile
                && self.f(c).rasp.is_none()
            {
                self.terminp = self.termoutp;
            }
            if self.exited {
                break;
            }
        }
        Ok(())
    }

    fn okdelim(&self, c: i64) -> R<()> {
        let ch = c as u32;
        if c == '\\' as i64
            || (('a' as u32)..=('z' as u32)).contains(&ch)
            || (('A' as u32)..=('Z' as u32)).contains(&ch)
            || (('0' as u32)..=('9' as u32)).contains(&ch)
        {
            return Err(error_c(Err::Edelim, ch));
        }
        Ok(())
    }

    fn atnl(&mut self) -> R<()> {
        self.skipbl()?;
        if self.getch()? != '\n' as i64 {
            return Err(error(Err::Enewline));
        }
        Ok(())
    }

    fn getrhs(&mut self, s: &mut Str, delim: i64, cmd: u32) -> R<()> {
        loop {
            let mut c = self.getch()?;
            if c <= 0 || c == delim || c == '\n' as i64 {
                break;
            }
            if c == '\\' as i64 {
                c = self.getch()?;
                if c <= 0 {
                    return Err(error(Err::Ebadrhs));
                }
                if c == '\n' as i64 {
                    self.ungetch();
                    c = '\\' as i64;
                } else if c == 'n' as i64 {
                    c = '\n' as i64;
                } else if c != delim && (cmd == 's' as u32 || c != '\\' as i64) {
                    s.addc('\\' as u32)?;
                }
            }
            s.addc(c as u32)?;
        }
        self.ungetch();
        Ok(())
    }

    fn collecttoken(&mut self, end: &str) -> R<Str> {
        let mut s = Str::new();
        while self.nextc() == ' ' as i64 || self.nextc() == '\t' as i64 {
            let c = self.getch()?;
            s.addc(c as u32)?;
        }
        let mut c;
        loop {
            c = self.getch()?;
            if c <= 0 || utf::utfrune(end, c as u32) {
                break;
            }
            s.addc(c as u32)?;
        }
        s.addc(0)?;
        if c != '\n' as i64 {
            self.atnl()?;
        }
        Ok(s)
    }

    fn collecttext(&mut self) -> R<Str> {
        let mut s = Str::new();
        if self.skipbl()? == '\n' as i64 {
            self.getch()?;
            let mut i = 0;
            loop {
                let begline = i;
                let mut c;
                loop {
                    c = self.getch()?;
                    if c <= 0 || c == '\n' as i64 {
                        break;
                    }
                    i += 1;
                    s.addc(c as u32)?;
                }
                i += 1;
                s.addc('\n' as u32)?;
                if c < 0 {
                    s.addc(0)?;
                    return Ok(s);
                }
                if s.at(begline) == '.' as u32 && s.at(begline + 1) == '\n' as u32 {
                    break;
                }
            }
            let n = s.n();
            s.delete(n - 2, n);
        } else {
            let delim = self.getch()?;
            self.okdelim(delim)?;
            self.getrhs(&mut s, delim, 'a' as u32)?;
            if self.nextc() == delim {
                self.getch()?;
            }
            self.atnl()?;
        }
        s.addc(0)?;
        Ok(s)
    }

    pub fn parsecmd(&mut self, nest: i32) -> R<Option<Box<Cmd>>> {
        let mut cmd = Cmd { addr: self.compoundaddr()?, ..Default::default() };
        if self.skipbl()? == -1 {
            return Ok(None);
        }
        let c = self.getch()?;
        if c == -1 {
            return Ok(None);
        }
        cmd.cmdc = c as u32;
        if cmd.cmdc == 'c' as u32 && self.nextc() == 'd' as i64 {
            self.getch()?;
            cmd.cmdc = CD;
        }
        if let Some(i) = lookup(cmd.cmdc) {
            if cmd.cmdc == '\n' as u32 {
                return Ok(Some(Box::new(cmd)));
            }
            let ct = &CMDTAB[i];
            if ct.defaddr == Defaddr::No && cmd.addr.is_some() {
                return Err(error(Err::Enoaddr));
            }
            if ct.count != 0 {
                cmd.num = self.getnum(ct.count)?;
            }
            if ct.regexp {
                let nc = self.nextc();
                if (ct.cmdc != 'x' as u32 && ct.cmdc != 'X' as u32)
                    || (nc != ' ' as i64 && nc != '\t' as i64 && nc != '\n' as i64)
                {
                    self.skipbl()?;
                    let c = self.getch()?;
                    if c == '\n' as i64 || c < 0 {
                        return Err(error(Err::Enopattern));
                    }
                    self.okdelim(c)?;
                    cmd.re = Some(self.getregexp(c)?);
                    if ct.cmdc == 's' as u32 {
                        let mut t = Str::new();
                        self.getrhs(&mut t, c, 's' as u32)?;
                        cmd.text = Some(t);
                        if self.nextc() == c {
                            self.getch()?;
                            if self.nextc() == 'g' as i64 {
                                cmd.flag = self.getch()? as u32;
                            }
                        }
                    }
                }
            }
            if ct.addr {
                cmd.caddr = self.simpleaddr()?;
                if cmd.caddr.is_none() {
                    return Err(error(Err::Eaddress));
                }
            }
            if ct.defcmd != 0 {
                if self.skipbl()? == '\n' as i64 {
                    self.getch()?;
                    cmd.ccmd = Some(Box::new(Cmd { cmdc: ct.defcmd, ..Default::default() }));
                } else {
                    match self.parsecmd(nest)? {
                        Some(c) => cmd.ccmd = Some(c),
                        None => panic!("defcmd"),
                    }
                }
            } else if ct.text {
                cmd.text = Some(self.collecttext()?);
            } else if let Some(tok) = ct.token {
                cmd.text = Some(self.collecttoken(tok)?);
            } else {
                self.atnl()?;
            }
        } else {
            match char::from_u32(cmd.cmdc) {
                Some('{') => {
                    let mut list: Vec<Box<Cmd>> = Vec::new();
                    loop {
                        if self.skipbl()? == '\n' as i64 {
                            self.getch()?;
                        }
                        match self.parsecmd(nest + 1)? {
                            Some(c) => list.push(c),
                            None => break,
                        }
                    }
                    let mut head: Option<Box<Cmd>> = None;
                    while let Some(mut c) = list.pop() {
                        c.next = head;
                        head = Some(c);
                    }
                    cmd.ccmd = head;
                }
                Some('}') => {
                    self.atnl()?;
                    if nest == 0 {
                        return Err(error(Err::Enolbrace));
                    }
                    return Ok(None);
                }
                _ => return Err(error_c(Err::Eunk, cmd.cmdc)),
            }
        }
        Ok(Some(Box::new(cmd)))
    }

    pub fn getregexp(&mut self, delim: i64) -> R<Str> {
        self.genstr.zero();
        let mut c;
        loop {
            c = self.getch()?;
            if c == '\\' as i64 {
                if self.nextc() == delim {
                    c = self.getch()?;
                } else if self.nextc() == '\\' as i64 {
                    self.genstr.addc(c as u32)?;
                    c = self.getch()?;
                }
            } else if c == delim || c == '\n' as i64 {
                break;
            }
            self.genstr.addc(c as u32)?;
        }
        if c != delim && c != 0 {
            self.ungetch();
        }
        if self.genstr.n() > 0 {
            self.patset = true;
            self.lastpat.duplstr(&self.genstr.clone())?;
            self.lastpat.addc(0)?;
        }
        if self.lastpat.n() <= 1 {
            return Err(error(Err::Epattern));
        }
        Ok(self.lastpat.clone())
    }

    pub fn simpleaddr(&mut self) -> R<Option<Box<Addr>>> {
        let mut addr = Addr::default();
        let c = self.skipbl()?;
        match char::from_u32(c as u32).filter(|_| c >= 0) {
            Some('#') => {
                addr.typ = self.getch()? as u32;
                addr.num = self.getnum(1)?;
            }
            Some('0'..='9') => {
                addr.num = self.getnum(1)?;
                addr.typ = 'l' as u32;
            }
            Some('/' | '?' | '"') => {
                let d = self.getch()?;
                addr.typ = d as u32;
                addr.re = Some(self.getregexp(d)?);
            }
            Some('.' | '$' | '+' | '-' | '\'') => {
                addr.typ = self.getch()? as u32;
            }
            _ => return Ok(None),
        }
        addr.next = self.simpleaddr()?;
        if let Some(next) = addr.next.as_ref() {
            match char::from_u32(next.typ) {
                Some('.' | '$' | '\'') => {
                    if addr.typ != '"' as u32 {
                        return Err(error(Err::Eaddress));
                    }
                }
                Some('"') => return Err(error(Err::Eaddress)),
                Some('l' | '#') | Some('/' | '?') => {
                    let is_num = matches!(char::from_u32(next.typ), Some('l' | '#'));
                    if !(is_num && addr.typ == '"' as u32)
                        && addr.typ != '+' as u32
                        && addr.typ != '-' as u32
                    {
                        let nap =
                            Addr { typ: '+' as u32, next: addr.next.take(), ..Default::default() };
                        addr.next = Some(Box::new(nap));
                    }
                }
                Some('+' | '-') => {}
                _ => panic!("simpleaddr"),
            }
        }
        Ok(Some(Box::new(addr)))
    }

    pub fn compoundaddr(&mut self) -> R<Option<Box<Addr>>> {
        let left = self.simpleaddr()?;
        let t = self.skipbl()?;
        if t != ',' as i64 && t != ';' as i64 {
            return Ok(left);
        }
        self.getch()?;
        let next = self.compoundaddr()?;
        if let Some(n) = next.as_ref()
            && (n.typ == ',' as u32 || n.typ == ';' as u32)
            && n.left.is_none()
        {
            return Err(error(Err::Eaddress));
        }
        Ok(Some(Box::new(Addr { typ: t as u32, left, next, ..Default::default() })))
    }
}

#[allow(dead_code)]
const _B: usize = BLOCKSIZE;
