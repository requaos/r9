//! Harvey `sam/regexp.c`: Thompson's machine, compiled once forwards and
//! once backwards, over a file's runes.

use super::buffer::Buffer;
use super::error::{Err, Hiccough, R, error, error_c};
use super::string::{Str, strcmp};
use super::{INFINITY, NSUBEXP, Posn, Range, Rangeset};

const OPERATOR: i64 = 0x1F_FFFF + 1;
const START: i64 = OPERATOR;
const RBRA: i64 = OPERATOR + 1;
const LBRA: i64 = OPERATOR + 2;
const OR: i64 = OPERATOR + 3;
const CAT: i64 = OPERATOR + 4;
const STAR: i64 = OPERATOR + 5;
const PLUS: i64 = OPERATOR + 6;
const QUEST: i64 = OPERATOR + 7;
const ANY: i64 = OPERATOR << 1;
const NOP: i64 = ANY + 1;
const BOL: i64 = ANY + 2;
const EOL: i64 = ANY + 3;
const CCLASS: i64 = ANY + 4;
const NCCLASS: i64 = ANY + 5;
const END: i64 = ANY + 6;
const ISATOR: i64 = OPERATOR;

const NPROG: usize = 1024;
const NLIST: usize = 127;
const NSTACK: usize = 20;
const NIL: usize = usize::MAX;
const RUNEMAX: u32 = 0x10FFFF;

#[derive(Copy, Clone, Debug)]
struct Inst {
    typ: i64,
    subid: i32,
    class: usize,
    right: usize,
    /// `left` and `next` share a union in Harvey, and the code relies on it.
    next: usize,
}

#[derive(Copy, Clone, Debug)]
struct Ilist {
    inst: usize,
    se: Rangeset,
}

const EMPTY_IL: Ilist = Ilist { inst: NIL, se: [Range { p1: 0, p2: 0 }; NSUBEXP] };

pub struct Regexp {
    pub lastregexp: Str,
    program: Vec<Inst>,
    startinst: usize,
    bstartinst: usize,
    list: [Vec<Ilist>; 2],
    andstack: Vec<(usize, usize)>,
    atorstack: Vec<(i64, i32)>,
    lastwasand: bool,
    cursubid: i32,
    backwards: bool,
    nbra: i32,
    expr: Vec<u32>,
    exprp: usize,
    class: Vec<Vec<u32>>,
    negateclass: bool,
}

impl Default for Regexp {
    fn default() -> Self {
        Self {
            lastregexp: Str::new0(),
            program: Vec::new(),
            startinst: 0,
            bstartinst: 0,
            list: [vec![EMPTY_IL; NLIST + 1], vec![EMPTY_IL; NLIST + 1]],
            andstack: Vec::new(),
            atorstack: Vec::new(),
            lastwasand: false,
            cursubid: 0,
            backwards: false,
            nbra: 0,
            expr: Vec::new(),
            exprp: 0,
            class: Vec::new(),
            negateclass: false,
        }
    }
}

impl Regexp {
    fn regerror(&mut self, e: Err) -> Hiccough {
        self.lastregexp.zero();
        error(e)
    }

    fn regerror_c(&mut self, e: Err, c: u32) -> Hiccough {
        self.lastregexp.zero();
        error_c(e, c)
    }

    fn newinst(&mut self, t: i64) -> R<usize> {
        if self.program.len() >= NPROG {
            return Err(self.regerror(Err::Etoolong));
        }
        self.program.push(Inst { typ: t, subid: 0, class: 0, right: NIL, next: NIL });
        Ok(self.program.len() - 1)
    }

    fn realcompile(&mut self, s: &[u32]) -> R<usize> {
        self.expr = s.to_vec();
        self.exprp = 0;
        self.nbra = 0;
        self.atorstack.clear();
        self.andstack.clear();
        self.cursubid = 0;
        self.lastwasand = false;
        self.pushator(START - 1);
        loop {
            let token = self.lex()?;
            if token == END {
                break;
            }
            if token & ISATOR == OPERATOR {
                self.operator(token)?;
            } else {
                self.operand(token)?;
            }
        }
        self.evaluntil(START)?;
        self.operand(END)?;
        self.evaluntil(START)?;
        if self.nbra != 0 {
            return Err(self.regerror(Err::Eleftpar));
        }
        let (first, _) = self.andstack.pop().expect("regexp andstack");
        Ok(first)
    }

    /// `compile`: a no-op when `s` is the last expression compiled.
    pub fn compile(&mut self, s: &Str) -> R<()> {
        if strcmp(s, &self.lastregexp) == 0 {
            return Ok(());
        }
        self.class.clear();
        self.program.clear();
        self.backwards = false;
        self.startinst = self.realcompile(&s.s)?;
        self.optimize(0);
        let oprogp = self.program.len();
        self.backwards = true;
        self.bstartinst = self.realcompile(&s.s)?;
        self.optimize(oprogp);
        self.lastregexp = s.clone();
        Ok(())
    }

    fn operand(&mut self, t: i64) -> R<()> {
        if self.lastwasand {
            self.operator(CAT)?;
        }
        let i = self.newinst(t)?;
        if t == CCLASS {
            if self.negateclass {
                self.program[i].typ = NCCLASS;
            }
            self.program[i].class = self.class.len() - 1;
        }
        self.pushand(i, i);
        self.lastwasand = true;
        Ok(())
    }

    fn operator(&mut self, t: i64) -> R<()> {
        if t == RBRA {
            self.nbra -= 1;
            if self.nbra < 0 {
                return Err(self.regerror(Err::Erightpar));
            }
        }
        if t == LBRA {
            self.cursubid += 1;
            self.nbra += 1;
            if self.lastwasand {
                self.operator(CAT)?;
            }
        } else {
            self.evaluntil(t)?;
        }
        if t != RBRA {
            self.pushator(t);
        }
        self.lastwasand = matches!(t, STAR | QUEST | PLUS | RBRA);
        Ok(())
    }

    fn pushand(&mut self, f: usize, l: usize) {
        assert!(self.andstack.len() < NSTACK, "regexp: can't happen: operand stack overflow");
        self.andstack.push((f, l));
    }

    fn pushator(&mut self, t: i64) {
        assert!(self.atorstack.len() < NSTACK, "regexp: can't happen: operator stack overflow");
        let sub = if self.cursubid >= NSUBEXP as i32 { -1 } else { self.cursubid };
        self.atorstack.push((t, sub));
    }

    fn popand(&mut self, op: u32) -> R<(usize, usize)> {
        match self.andstack.pop() {
            Some(n) => Ok(n),
            None if op != 0 => Err(self.regerror_c(Err::Emissop, op)),
            None => Err(self.regerror(Err::Ebadregexp)),
        }
    }

    fn popator(&mut self) -> (i64, i32) {
        self.atorstack.pop().expect("regexp: can't happen: operator stack underflow")
    }

    fn evaluntil(&mut self, pri: i64) -> R<()> {
        while pri == RBRA || self.atorstack.last().is_some_and(|&(t, _)| t >= pri) {
            let (op, subid) = self.popator();
            match op {
                LBRA => {
                    let op1 = self.popand('(' as u32)?;
                    let inst2 = self.newinst(RBRA)?;
                    self.program[inst2].subid = subid;
                    self.program[op1.1].next = inst2;
                    let inst1 = self.newinst(LBRA)?;
                    self.program[inst1].subid = subid;
                    self.program[inst1].next = op1.0;
                    self.pushand(inst1, inst2);
                    return Ok(());
                }
                OR => {
                    let op2 = self.popand('|' as u32)?;
                    let op1 = self.popand('|' as u32)?;
                    let inst2 = self.newinst(NOP)?;
                    self.program[op2.1].next = inst2;
                    self.program[op1.1].next = inst2;
                    let inst1 = self.newinst(OR)?;
                    self.program[inst1].right = op1.0;
                    self.program[inst1].next = op2.0;
                    self.pushand(inst1, inst2);
                }
                CAT => {
                    let mut op2 = self.popand(0)?;
                    let mut op1 = self.popand(0)?;
                    if self.backwards && self.program[op2.0].typ != END {
                        std::mem::swap(&mut op1, &mut op2);
                    }
                    self.program[op1.1].next = op2.0;
                    self.pushand(op1.0, op2.1);
                }
                STAR => {
                    let op2 = self.popand('*' as u32)?;
                    let inst1 = self.newinst(OR)?;
                    self.program[op2.1].next = inst1;
                    self.program[inst1].right = op2.0;
                    self.pushand(inst1, inst1);
                }
                PLUS => {
                    let op2 = self.popand('+' as u32)?;
                    let inst1 = self.newinst(OR)?;
                    self.program[op2.1].next = inst1;
                    self.program[inst1].right = op2.0;
                    self.pushand(op2.0, inst1);
                }
                QUEST => {
                    let op2 = self.popand('?' as u32)?;
                    let inst1 = self.newinst(OR)?;
                    let inst2 = self.newinst(NOP)?;
                    self.program[inst1].next = inst2;
                    self.program[inst1].right = op2.0;
                    self.program[op2.1].next = inst2;
                    self.pushand(inst1, inst2);
                }
                _ => panic!("unknown regexp operator"),
            }
        }
        Ok(())
    }

    fn optimize(&mut self, start: usize) {
        let mut i = start;
        while i < self.program.len() && self.program[i].typ != END {
            let mut target = self.program[i].next;
            while target != NIL && self.program[target].typ == NOP {
                target = self.program[target].next;
            }
            self.program[i].next = target;
            i += 1;
        }
    }

    fn ex(&self, i: usize) -> u32 {
        self.expr.get(i).copied().unwrap_or(0)
    }

    fn lex(&mut self) -> R<i64> {
        let mut c = self.ex(self.exprp) as i64;
        self.exprp += 1;
        match c as u32 {
            0x5C => {
                if self.ex(self.exprp) != 0 {
                    c = self.ex(self.exprp) as i64;
                    self.exprp += 1;
                    if c == 'n' as i64 {
                        c = '\n' as i64;
                    }
                }
            }
            0 => {
                c = END;
                self.exprp -= 1;
            }
            0x2A => c = STAR,
            0x3F => c = QUEST,
            0x2B => c = PLUS,
            0x7C => c = OR,
            0x2E => c = ANY,
            0x28 => c = LBRA,
            0x29 => c = RBRA,
            0x5E => c = BOL,
            0x24 => c = EOL,
            0x5B => {
                c = CCLASS;
                self.bldcclass()?;
            }
            _ => {}
        }
        Ok(c)
    }

    fn nextrec(&mut self) -> R<u32> {
        let e0 = self.ex(self.exprp);
        if e0 == 0 || (e0 == '\\' as u32 && self.ex(self.exprp + 1) == 0) {
            return Err(self.regerror(Err::Ebadclass));
        }
        if e0 == '\\' as u32 {
            self.exprp += 1;
            if self.ex(self.exprp) == 'n' as u32 {
                self.exprp += 1;
                return Ok('\n' as u32);
            }
            let c = self.ex(self.exprp);
            self.exprp += 1;
            // Harvey's 32-bit Rune keeps the bit, so an escaped class member never matches.
            return Ok(c | (RUNEMAX + 1));
        }
        self.exprp += 1;
        Ok(e0)
    }

    fn bldcclass(&mut self) -> R<()> {
        let mut classp = Vec::new();
        if self.ex(self.exprp) == '^' as u32 {
            classp.push('\n' as u32);
            self.negateclass = true;
            self.exprp += 1;
        } else {
            self.negateclass = false;
        }
        loop {
            let c1 = self.nextrec()?;
            if c1 == ']' as u32 {
                break;
            }
            if c1 == '-' as u32 {
                return Err(self.regerror(Err::Ebadclass));
            }
            if self.ex(self.exprp) == '-' as u32 {
                self.exprp += 1;
                let c2 = self.nextrec()?;
                if c2 == ']' as u32 {
                    return Err(self.regerror(Err::Ebadclass));
                }
                classp.extend_from_slice(&[RUNEMAX, c1, c2]);
            } else {
                classp.push(c1);
            }
        }
        self.class.push(classp);
        Ok(())
    }

    fn classmatch(&self, classno: usize, c: i64, negate: bool) -> bool {
        let p = &self.class[classno];
        let mut i = 0;
        while i < p.len() {
            if p[i] == RUNEMAX {
                if p[i + 1] as i64 <= c && c <= p[i + 2] as i64 {
                    return !negate;
                }
                i += 3;
            } else {
                if p[i] as i64 == c {
                    return !negate;
                }
                i += 1;
            }
        }
        negate
    }

    fn addinst(&mut self, which: usize, from: usize, inst: usize, sep: &Rangeset) -> bool {
        let l = &mut self.list[which];
        let mut p = from;
        while l[p].inst != NIL {
            if l[p].inst == inst {
                if sep[0].p1 < l[p].se[0].p1 {
                    l[p].se = *sep;
                }
                return false;
            }
            p += 1;
        }
        l[p].inst = inst;
        l[p].se = *sep;
        l[p + 1].inst = NIL;
        true
    }

    fn overflow(&self) -> Hiccough {
        error(Err::Eoverflow)
    }

    /// `execute`: search forwards from `startp`, wrapping when `eof` is INFINITY.
    pub fn execute(&mut self, b: &Buffer, sel: &mut Rangeset, startp: Posn, eof: Posn) -> R<bool> {
        let nc = b.nc() as Posn;
        let readc =
            |p: Posn| -> i64 { if p < 0 || p >= nc { -1 } else { b.readc(p as usize) as i64 } };
        let mut flag = 0usize;
        let mut p = startp;
        let mut nnl = 0usize;
        let mut wrapped = 0;
        let st = self.program[self.startinst].typ;
        let startchar = if st < OPERATOR { st } else { 0 };
        self.list[0][0].inst = NIL;
        self.list[1][0].inst = NIL;
        sel[0].p1 = -1;
        let mut sempty: Rangeset = [Range::default(); NSUBEXP];
        'outer: loop {
            let c = readc(p);
            if p >= eof || c < 0 {
                let w = wrapped;
                wrapped += 1;
                match w {
                    0 | 2 => {}
                    1 => {
                        if sel[0].p1 >= 0 || eof != INFINITY {
                            break 'outer;
                        }
                        self.list[0][0].inst = NIL;
                        self.list[1][0].inst = NIL;
                        p = 0;
                        continue 'outer;
                    }
                    _ => break 'outer,
                }
            } else if ((wrapped != 0 && p >= startp) || sel[0].p1 > 0) && nnl == 0 {
                break;
            }
            if startchar != 0 && nnl == 0 && c != startchar {
                p += 1;
                continue;
            }
            let tl = flag;
            flag ^= 1;
            let nl = flag;
            self.list[nl][0].inst = NIL;
            let mut ntl = nnl;
            nnl = 0;
            if sel[0].p1 < 0 && (wrapped == 0 || p < startp || startp == eof) {
                sempty[0].p1 = p;
                if self.addinst(tl, 0, self.startinst, &sempty) {
                    ntl += 1;
                    if ntl >= NLIST {
                        return Err(self.overflow());
                    }
                }
            }
            let mut tlp = 0;
            while self.list[tl][tlp].inst != NIL {
                let mut inst = self.list[tl][tlp].inst;
                loop {
                    let ins = self.program[inst];
                    let mut add = false;
                    match ins.typ {
                        LBRA => {
                            if ins.subid >= 0 {
                                self.list[tl][tlp].se[ins.subid as usize].p1 = p;
                            }
                            inst = ins.next;
                            continue;
                        }
                        RBRA => {
                            if ins.subid >= 0 {
                                self.list[tl][tlp].se[ins.subid as usize].p2 = p;
                            }
                            inst = ins.next;
                            continue;
                        }
                        ANY => add = c != '\n' as i64,
                        BOL => {
                            if p == 0 || readc(p - 1) == '\n' as i64 {
                                inst = ins.next;
                                continue;
                            }
                        }
                        EOL => {
                            if c == '\n' as i64 {
                                inst = ins.next;
                                continue;
                            }
                        }
                        CCLASS => add = c >= 0 && self.classmatch(ins.class, c, false),
                        NCCLASS => add = c >= 0 && self.classmatch(ins.class, c, true),
                        OR => {
                            let se = self.list[tl][tlp].se;
                            if self.addinst(tl, tlp, ins.right, &se) {
                                ntl += 1;
                                if ntl >= NLIST {
                                    return Err(self.overflow());
                                }
                            }
                            inst = ins.next;
                            continue;
                        }
                        END => {
                            self.list[tl][tlp].se[0].p2 = p;
                            let se = self.list[tl][tlp].se;
                            newmatch(sel, &se);
                        }
                        t => add = t == c,
                    }
                    if add {
                        let se = self.list[tl][tlp].se;
                        if self.addinst(nl, 0, ins.next, &se) {
                            nnl += 1;
                            if nnl >= NLIST {
                                return Err(self.overflow());
                            }
                        }
                    }
                    break;
                }
                tlp += 1;
            }
            p += 1;
        }
        Ok(sel[0].p1 >= 0)
    }

    /// `bexecute`: search backwards from `startp`, wrapping at the start.
    pub fn bexecute(&mut self, b: &Buffer, sel: &mut Rangeset, startp: Posn) -> R<bool> {
        let nc = b.nc() as Posn;
        let readc =
            |p: Posn| -> i64 { if p < 0 || p >= nc { -1 } else { b.readc(p as usize) as i64 } };
        let mut flag = 0usize;
        let mut p = startp;
        let mut nnl = 0usize;
        let mut wrapped = 0;
        let st = self.program[self.bstartinst].typ;
        let startchar = if st < OPERATOR { st } else { 0 };
        self.list[0][0].inst = NIL;
        self.list[1][0].inst = NIL;
        sel[0].p1 = -1;
        let mut sempty: Rangeset = [Range::default(); NSUBEXP];
        'outer: loop {
            let c = readc(p - 1);
            if c == -1 {
                let w = wrapped;
                wrapped += 1;
                match w {
                    0 | 2 => {}
                    1 => {
                        if sel[0].p1 >= 0 {
                            break 'outer;
                        }
                        self.list[0][0].inst = NIL;
                        self.list[1][0].inst = NIL;
                        p = nc;
                        continue 'outer;
                    }
                    _ => break 'outer,
                }
            } else if ((wrapped != 0 && p <= startp) || sel[0].p1 > 0) && nnl == 0 {
                break;
            }
            if startchar != 0 && nnl == 0 && c != startchar {
                p -= 1;
                continue;
            }
            let tl = flag;
            flag ^= 1;
            let nl = flag;
            self.list[nl][0].inst = NIL;
            let mut ntl = nnl;
            nnl = 0;
            if sel[0].p1 < 0 && (wrapped == 0 || p > startp) {
                sempty[0].p1 = -p;
                if self.addinst(tl, 0, self.bstartinst, &sempty) {
                    ntl += 1;
                    if ntl >= NLIST {
                        return Err(self.overflow());
                    }
                }
            }
            let mut tlp = 0;
            while self.list[tl][tlp].inst != NIL {
                let mut inst = self.list[tl][tlp].inst;
                loop {
                    let ins = self.program[inst];
                    let mut add = false;
                    match ins.typ {
                        LBRA => {
                            if ins.subid >= 0 {
                                self.list[tl][tlp].se[ins.subid as usize].p1 = p;
                            }
                            inst = ins.next;
                            continue;
                        }
                        RBRA => {
                            if ins.subid >= 0 {
                                self.list[tl][tlp].se[ins.subid as usize].p2 = p;
                            }
                            inst = ins.next;
                            continue;
                        }
                        ANY => add = c != '\n' as i64,
                        BOL => {
                            if c == '\n' as i64 || p == 0 {
                                inst = ins.next;
                                continue;
                            }
                        }
                        EOL => {
                            if p == nc || readc(p) == '\n' as i64 {
                                inst = ins.next;
                                continue;
                            }
                        }
                        CCLASS => add = c >= 0 && self.classmatch(ins.class, c, false),
                        NCCLASS => add = c >= 0 && self.classmatch(ins.class, c, true),
                        OR => {
                            let se = self.list[tl][tlp].se;
                            if self.addinst(tl, 0, ins.right, &se) {
                                ntl += 1;
                                if ntl >= NLIST {
                                    return Err(self.overflow());
                                }
                            }
                            inst = ins.next;
                            continue;
                        }
                        END => {
                            let e = &mut self.list[tl][tlp].se;
                            e[0].p1 = -e[0].p1;
                            e[0].p2 = p;
                            let se = *e;
                            bnewmatch(sel, &se);
                        }
                        t => add = t == c,
                    }
                    if add {
                        let se = self.list[tl][tlp].se;
                        if self.addinst(nl, 0, ins.next, &se) {
                            nnl += 1;
                            if nnl >= NLIST {
                                return Err(self.overflow());
                            }
                        }
                    }
                    break;
                }
                tlp += 1;
            }
            p -= 1;
        }
        Ok(sel[0].p1 >= 0)
    }
}

fn newmatch(sel: &mut Rangeset, sp: &Rangeset) {
    if sel[0].p1 < 0 || sp[0].p1 < sel[0].p1 || (sp[0].p1 == sel[0].p1 && sp[0].p2 > sel[0].p2) {
        *sel = *sp;
    }
}

fn bnewmatch(sel: &mut Rangeset, sp: &Rangeset) {
    if sel[0].p1 < 0 || sp[0].p1 > sel[0].p2 || (sp[0].p1 == sel[0].p2 && sp[0].p2 < sel[0].p1) {
        for i in 0..NSUBEXP {
            sel[i].p1 = sp[i].p2;
            sel[i].p2 = sp[i].p1;
        }
    }
}
