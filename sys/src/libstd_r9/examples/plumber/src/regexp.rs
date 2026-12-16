//! Harvey's libregexp (`regcomp.c`, `regexec.c`, `regaux.c`): the
//! regular expressions of the plumbing rules, with the donor's syntax,
//! limits and match semantics (leftmost, then longest; among threads at
//! one instruction the leftmost start wins).
//!
//! The text is UTF-8 bytes and a match's ends are byte offsets into it.
//! As in the donor a backslash quotes the next rune (`\n` is `n`), a
//! negated class never matches a newline, and the text ends at its first
//! zero byte. One limit is not carried: the donor's thread lists hold 250
//! threads and `regexec` answers -1 past that; the lists here grow.

/// `NSUBEXP`: subexpressions a program records.
pub const NSUBEXP: usize = 32;
const NSTACK: usize = 20;
const NCLASS: usize = 16;
const NCCRUNE: usize = 64;

const RUNE: u32 = 0o177;
const OPERATOR: u32 = 0o200;
const START: u32 = 0o200;
const RBRA: u32 = 0o201;
const LBRA: u32 = 0o202;
const OR: u32 = 0o203;
const CAT: u32 = 0o204;
const STAR: u32 = 0o205;
const PLUS: u32 = 0o206;
const QUEST: u32 = 0o207;
const ANY: u32 = 0o300;
const NOP: u32 = 0o302;
const BOL: u32 = 0o303;
const EOL: u32 = 0o304;
const CCLASS: u32 = 0o305;
const NCCLASS: u32 = 0o306;
const END: u32 = 0o377;

const NIL: usize = usize::MAX;
const RUNEERROR: u32 = 0xFFFD;
const RUNEMAX: u32 = 0x10FFFF;

/// libc's `chartorune`: the rune at the front of `s` and its length; a
/// bad sequence is `Runeerror`, one byte long. Past the end is a zero.
pub fn chartorune(s: &[u8]) -> (u32, usize) {
    let at = |i: usize| u32::from(s.get(i).copied().unwrap_or(0));
    let c0 = at(0);
    if c0 < 0x80 {
        return (c0, 1);
    }
    let t = |i: u32| ((1u32 << (7 - i + 1)) - 1) ^ 0xFF;
    let runex = |i: u32| (1u32 << ((7 - i) + (i - 1) * 6)) - 1;
    let mut l = c0;
    for i in 1..4u32 {
        let c = at(i as usize) ^ 0x80;
        if c & 0xC0 != 0 {
            break;
        }
        l = (l << 6) | c;
        if c0 < t(i + 2) {
            l &= runex(i + 1);
            if i == 1 {
                if c0 < t(2) || l <= 0x7F {
                    break;
                }
            } else if l <= runex(i) || l > RUNEMAX {
                break;
            }
            if i == 2 && (0xD800..=0xDFFF).contains(&l) {
                break;
            }
            return (l, i as usize + 1);
        }
    }
    (RUNEERROR, 1)
}

#[derive(Clone, Copy, Debug)]
struct Inst {
    typ: u32,
    r: u32,
    class: usize,
    subid: usize,
    right: usize,
    /// `left` of an `OR`, `next` of everything else (one union in the donor).
    next: usize,
}

/// A compiled expression (`Reprog`).
#[derive(Clone, Debug)]
pub struct Reprog {
    insts: Vec<Inst>,
    classes: Vec<Vec<(u32, u32)>>,
    start: usize,
}

/// One subexpression's ends (`Resub`); `None` where the donor's pointer
/// is nil.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resub {
    pub sp: Option<usize>,
    pub ep: Option<usize>,
}

struct Parser<'a> {
    insts: Vec<Inst>,
    classes: Vec<Vec<(u32, u32)>>,
    andstack: Vec<(usize, usize)>,
    atorstack: Vec<(u32, usize)>,
    cursubid: usize,
    lastwasand: bool,
    nbra: i32,
    expr: &'a [u8],
    pos: usize,
    lexdone: bool,
    yyrune: u32,
    yyclass: usize,
}

type Res<T> = Result<T, String>;

impl Parser<'_> {
    fn newinst(&mut self, typ: u32) -> usize {
        self.insts.push(Inst { typ, r: 0, class: 0, subid: 0, right: NIL, next: NIL });
        self.insts.len() - 1
    }

    fn operand(&mut self, t: u32) -> Res<()> {
        if self.lastwasand {
            self.operator(CAT)?;
        }
        let i = self.newinst(t);
        if t == CCLASS || t == NCCLASS {
            self.insts[i].class = self.yyclass;
        }
        if t == RUNE {
            self.insts[i].r = self.yyrune;
        }
        self.pushand(i, i)?;
        self.lastwasand = true;
        Ok(())
    }

    fn operator(&mut self, t: u32) -> Res<()> {
        if t == RBRA {
            self.nbra -= 1;
            if self.nbra < 0 {
                return Err("unmatched right paren".into());
            }
        }
        if t == LBRA {
            self.cursubid += 1;
            if self.cursubid >= NSUBEXP {
                return Err("too many subexpressions".into());
            }
            self.nbra += 1;
            if self.lastwasand {
                self.operator(CAT)?;
            }
        } else {
            self.evaluntil(t)?;
        }
        if t != RBRA {
            self.pushator(t)?;
        }
        self.lastwasand = matches!(t, STAR | QUEST | PLUS | RBRA);
        Ok(())
    }

    fn pushand(&mut self, first: usize, last: usize) -> Res<()> {
        if self.andstack.len() >= NSTACK {
            return Err("can't happen: operand stack overflow".into());
        }
        self.andstack.push((first, last));
        Ok(())
    }

    fn pushator(&mut self, t: u32) -> Res<()> {
        if self.atorstack.len() >= NSTACK {
            return Err("can't happen: operator stack overflow".into());
        }
        self.atorstack.push((t, self.cursubid));
        Ok(())
    }

    fn popand(&mut self, op: char) -> Res<(usize, usize)> {
        match self.andstack.pop() {
            Some(node) => Ok(node),
            None if op == '\0' => Err("missing operand for ".into()),
            None => Err(format!("missing operand for {op}")),
        }
    }

    fn popator(&mut self) -> Res<(u32, usize)> {
        self.atorstack.pop().ok_or_else(|| "can't happen: operator stack underflow".into())
    }

    fn evaluntil(&mut self, pri: u32) -> Res<()> {
        while pri == RBRA || self.atorstack.last().map_or(0, |a| a.0) >= pri {
            let (op, subid) = self.popator()?;
            match op {
                LBRA => {
                    let op1 = self.popand('(')?;
                    let inst2 = self.newinst(RBRA);
                    self.insts[inst2].subid = subid;
                    self.insts[op1.1].next = inst2;
                    let inst1 = self.newinst(LBRA);
                    self.insts[inst1].subid = subid;
                    self.insts[inst1].next = op1.0;
                    self.pushand(inst1, inst2)?;
                    return Ok(());
                }
                OR => {
                    let op2 = self.popand('|')?;
                    let op1 = self.popand('|')?;
                    let inst2 = self.newinst(NOP);
                    self.insts[op2.1].next = inst2;
                    self.insts[op1.1].next = inst2;
                    let inst1 = self.newinst(OR);
                    self.insts[inst1].right = op1.0;
                    self.insts[inst1].next = op2.0;
                    self.pushand(inst1, inst2)?;
                }
                CAT => {
                    let op2 = self.popand('\0')?;
                    let op1 = self.popand('\0')?;
                    self.insts[op1.1].next = op2.0;
                    self.pushand(op1.0, op2.1)?;
                }
                STAR => {
                    let op2 = self.popand('*')?;
                    let inst1 = self.newinst(OR);
                    self.insts[op2.1].next = inst1;
                    self.insts[inst1].right = op2.0;
                    self.pushand(inst1, inst1)?;
                }
                PLUS => {
                    let op2 = self.popand('+')?;
                    let inst1 = self.newinst(OR);
                    self.insts[op2.1].next = inst1;
                    self.insts[inst1].right = op2.0;
                    self.pushand(op2.0, inst1)?;
                }
                QUEST => {
                    let op2 = self.popand('?')?;
                    let inst1 = self.newinst(OR);
                    let inst2 = self.newinst(NOP);
                    self.insts[inst1].next = inst2;
                    self.insts[inst1].right = op2.0;
                    self.insts[op2.1].next = inst2;
                    self.pushand(inst1, inst2)?;
                }
                _ => return Err("unknown operator in evaluntil".into()),
            }
        }
        Ok(())
    }

    /// `nextc`: the next rune, and whether a backslash quoted it.
    fn nextc(&mut self) -> (u32, bool) {
        if self.lexdone {
            return (0, true);
        }
        let (mut r, n) = chartorune(self.expr.get(self.pos..).unwrap_or(&[]));
        self.pos += n;
        if r == u32::from(b'\\') {
            let (q, n) = chartorune(self.expr.get(self.pos..).unwrap_or(&[]));
            self.pos += n;
            return (q, true);
        }
        if r == 0 {
            self.lexdone = true;
            r = 0;
        }
        (r, false)
    }

    fn lex(&mut self) -> Res<u32> {
        let (r, quoted) = self.nextc();
        self.yyrune = r;
        if quoted {
            return Ok(if r == 0 { END } else { RUNE });
        }
        Ok(match char::from_u32(r).unwrap_or('\u{FFFD}') {
            '\0' => END,
            '*' => STAR,
            '?' => QUEST,
            '+' => PLUS,
            '|' => OR,
            '.' => ANY,
            '(' => LBRA,
            ')' => RBRA,
            '^' => BOL,
            '$' => EOL,
            '[' => self.bldcclass()?,
            _ => RUNE,
        })
    }

    fn bldcclass(&mut self) -> Res<u32> {
        let mut typ = CCLASS;
        if self.classes.len() >= NCLASS {
            return Err("too many character classes; increase Reprog.class size".into());
        }
        self.yyclass = self.classes.len();
        self.classes.push(Vec::new());
        let mut r: Vec<u32> = Vec::with_capacity(NCCRUNE);
        let (mut rune, mut quoted) = self.nextc();
        if !quoted && rune == u32::from(b'^') {
            typ = NCCLASS;
            (rune, quoted) = self.nextc();
            r.push(u32::from(b'\n'));
            r.push(u32::from(b'\n'));
        }
        while r.len() < NCCRUNE - 1 {
            if rune == 0 {
                return Err("malformed '[]'".into());
            }
            if !quoted && rune == u32::from(b']') {
                break;
            }
            if !quoted && rune == u32::from(b'-') {
                if r.is_empty() {
                    return Err("malformed '[]'".into());
                }
                (rune, quoted) = self.nextc();
                if (!quoted && rune == u32::from(b']')) || rune == 0 {
                    return Err("malformed '[]'".into());
                }
                let last = r.len() - 1;
                r[last] = rune;
            } else {
                r.push(rune);
                r.push(rune);
            }
            (rune, quoted) = self.nextc();
        }
        if r.len() >= NCCRUNE - 1 {
            return Err("char class too large; increase Reclass.spans size".into());
        }
        let mut p = 0;
        while p < r.len() {
            let mut np = p;
            while np < r.len() {
                if r[np] < r[p] {
                    r.swap(np, p);
                    r.swap(np + 1, p + 1);
                }
                np += 2;
            }
            p += 2;
        }
        let mut spans: Vec<(u32, u32)> = Vec::new();
        for pair in r.chunks(2) {
            let (lo, hi) = (pair[0], pair[1]);
            match spans.last_mut() {
                Some(last) if lo <= last.1.wrapping_add(1) => {
                    if hi >= last.1 {
                        last.1 = hi;
                    }
                }
                _ => spans.push((lo, hi)),
            }
        }
        self.classes[self.yyclass] = spans;
        Ok(typ)
    }
}

#[derive(Clone)]
struct Thread {
    inst: usize,
    se: [Resub; NSUBEXP],
}

/// `_renewthread`: add `ip` to `list` (searching from `from`), or give an
/// existing thread at it the earlier start.
fn renewthread(list: &mut Vec<Thread>, from: usize, ip: usize, ms: usize, sep: &[Resub; NSUBEXP]) {
    for p in list.iter_mut().skip(from) {
        if p.inst == ip {
            if sep[0].sp.unwrap_or(0) < p.se[0].sp.unwrap_or(0) {
                if ms > 1 {
                    p.se = *sep;
                } else {
                    p.se[0] = sep[0];
                }
            }
            return;
        }
    }
    let mut se = [Resub::default(); NSUBEXP];
    if ms > 1 {
        se = *sep;
    } else {
        se[0] = sep[0];
    }
    list.push(Thread { inst: ip, se });
}

/// `_renewemptythread`: a new thread at `ip` starting at `sp`.
fn renewemptythread(list: &mut Vec<Thread>, ip: usize, ms: usize, sp: usize) {
    for p in list.iter_mut() {
        if p.inst == ip {
            if Some(sp) < p.se[0].sp {
                if ms > 1 {
                    p.se = [Resub::default(); NSUBEXP];
                }
                p.se[0].sp = Some(sp);
            }
            return;
        }
    }
    let mut se = [Resub::default(); NSUBEXP];
    se[0].sp = Some(sp);
    list.push(Thread { inst: ip, se });
}

/// `_renewmatch`: keep `sp` when it starts earlier, or as early and ends later.
fn renewmatch(mp: &mut [Resub], ms: usize, sp: &[Resub; NSUBEXP]) {
    if ms == 0 {
        return;
    }
    let better =
        mp[0].sp.is_none() || sp[0].sp < mp[0].sp || (sp[0].sp == mp[0].sp && sp[0].ep > mp[0].ep);
    if better {
        for (i, m) in mp.iter_mut().enumerate().take(ms) {
            *m = if i < NSUBEXP { sp[i] } else { Resub::default() };
        }
    }
}

impl Reprog {
    /// `regcomp`: the program, or the words of the donor's `regerror`.
    pub fn compile(s: &str) -> Result<Reprog, String> {
        Reprog::compile_bytes(s.as_bytes())
    }

    pub fn compile_bytes(s: &[u8]) -> Result<Reprog, String> {
        let s = match s.iter().position(|&b| b == 0) {
            Some(n) => &s[..n],
            None => s,
        };
        let mut p = Parser {
            insts: Vec::new(),
            classes: Vec::new(),
            andstack: Vec::new(),
            atorstack: Vec::new(),
            cursubid: 0,
            lastwasand: false,
            nbra: 0,
            expr: s,
            pos: 0,
            lexdone: false,
            yyrune: 0,
            yyclass: 0,
        };
        p.pushator(START - 1)?;
        loop {
            let token = p.lex()?;
            if token == END {
                break;
            }
            if token & 0o300 == OPERATOR {
                p.operator(token)?;
            } else {
                p.operand(token)?;
            }
        }
        p.evaluntil(START)?;
        p.operand(END)?;
        p.evaluntil(START)?;
        if p.nbra != 0 {
            return Err("unmatched left paren".into());
        }
        let start = p.andstack.last().map(|a| a.0).ok_or("can't happen: no program")?;
        let mut insts = p.insts;
        for i in 0..insts.len() {
            if insts[i].typ == END {
                break;
            }
            let mut target = insts[i].next;
            while target != NIL && insts[target].typ == NOP {
                target = insts[target].next;
            }
            insts[i].next = target;
        }
        Ok(Reprog { insts, classes: p.classes, start })
    }

    /// `regexec(prog, text+bol, rs, ms)` with `rs` zeroed: the first `ms`
    /// subexpressions of the leftmost-longest match at or after `bol`,
    /// where `^` also holds; offsets are into `text`.
    pub fn exec(&self, text: &[u8], bol: usize, ms: usize) -> Option<Vec<Resub>> {
        let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
        let mut mp = vec![Resub::default(); ms];
        let mut matched = false;
        let mut tl: Vec<Thread> = Vec::new();
        let mut s = bol;
        loop {
            let (r, n) = if s >= end { (0, 1) } else { chartorune(&text[s..end]) };
            let mut nl: Vec<Thread> = Vec::new();
            if !matched {
                renewemptythread(&mut tl, self.start, ms, s);
            }
            let mut i = 0;
            while i < tl.len() {
                let mut inst = tl[i].inst;
                loop {
                    let ins = self.insts[inst];
                    match ins.typ {
                        RUNE => {
                            if ins.r == r {
                                let se = tl[i].se;
                                renewthread(&mut nl, 0, ins.next, ms, &se);
                            }
                        }
                        LBRA => {
                            tl[i].se[ins.subid].sp = Some(s);
                            inst = ins.next;
                            continue;
                        }
                        RBRA => {
                            tl[i].se[ins.subid].ep = Some(s);
                            inst = ins.next;
                            continue;
                        }
                        ANY => {
                            if r != u32::from(b'\n') {
                                let se = tl[i].se;
                                renewthread(&mut nl, 0, ins.next, ms, &se);
                            }
                        }
                        BOL => {
                            if s == bol || (s > 0 && text[s - 1] == b'\n') {
                                inst = ins.next;
                                continue;
                            }
                        }
                        EOL => {
                            if r == 0 || r == u32::from(b'\n') {
                                inst = ins.next;
                                continue;
                            }
                        }
                        CCLASS | NCCLASS => {
                            let found =
                                self.classes[ins.class].iter().any(|&(lo, hi)| lo <= r && r <= hi);
                            if found == (ins.typ == CCLASS) {
                                let se = tl[i].se;
                                renewthread(&mut nl, 0, ins.next, ms, &se);
                            }
                        }
                        OR => {
                            let se = tl[i].se;
                            renewthread(&mut tl, i, ins.right, ms, &se);
                            inst = ins.next;
                            continue;
                        }
                        END => {
                            matched = true;
                            tl[i].se[0].ep = Some(s);
                            let se = tl[i].se;
                            renewmatch(&mut mp, ms, &se);
                        }
                        _ => {}
                    }
                    break;
                }
                i += 1;
            }
            if r == 0 {
                break;
            }
            s += n;
            tl = nl;
        }
        matched.then_some(mp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(re: &str, text: &str) -> Option<Vec<Option<String>>> {
        let prog = Reprog::compile(re).unwrap();
        let rs = prog.exec(text.as_bytes(), 0, 10)?;
        Some(
            rs.iter()
                .map(|m| match (m.sp, m.ep) {
                    (Some(sp), Some(ep)) => Some(text[sp..ep].to_string()),
                    _ => None,
                })
                .collect(),
        )
    }

    #[test]
    fn the_match_is_leftmost_then_longest() {
        assert_eq!(find("a+", "baaab").unwrap()[0].as_deref(), Some("aaa"));
        assert_eq!(find("ab|abcd", "xabcd").unwrap()[0].as_deref(), Some("abcd"));
        assert_eq!(find("x*", "abc").unwrap()[0].as_deref(), Some(""));
        assert!(find("q", "abc").is_none());
    }

    #[test]
    fn subexpressions_and_anchors() {
        let m = find("([a-z]+):([0-9]+)", "see foo.c:12 now").unwrap();
        assert_eq!(m[0].as_deref(), Some("c:12"));
        assert_eq!(m[1].as_deref(), Some("c"));
        assert_eq!(m[2].as_deref(), Some("12"));
        assert!(find("^b", "ab").is_none());
        assert_eq!(find("b$", "ab\nc").unwrap()[0].as_deref(), Some("b"));
        assert!(find("[^a]", "\n").is_none());
        assert_eq!(find("a\\.b", "a.b").unwrap()[0].as_deref(), Some("a.b"));
        assert_eq!(find("[¡-￿]+", "xÿé").unwrap()[0].as_deref(), Some("ÿé"));
    }

    #[test]
    fn malformed_expressions_say_what_the_donor_says() {
        assert_eq!(Reprog::compile("(a").unwrap_err(), "unmatched left paren");
        assert_eq!(Reprog::compile("a)").unwrap_err(), "unmatched right paren");
        assert_eq!(Reprog::compile("[a").unwrap_err(), "malformed '[]'");
        assert_eq!(Reprog::compile("*a").unwrap_err(), "missing operand for *");
    }

    #[test]
    fn chartorune_is_the_donors() {
        assert_eq!(chartorune("é".as_bytes()), (0xE9, 2));
        assert_eq!(chartorune(&[0xC0, 0x80]), (RUNEERROR, 1));
        assert_eq!(chartorune(&[0xED, 0xA0, 0x80]), (RUNEERROR, 1));
        assert_eq!(chartorune("𝄞".as_bytes()), (0x1D11E, 4));
        assert_eq!(chartorune(&[]), (0, 1));
    }
}
