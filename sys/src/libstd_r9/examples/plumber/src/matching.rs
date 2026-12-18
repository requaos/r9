//! `match.c`: a message against a rule set, and the command a `plumb
//! start` or `plumb client` action runs.
//!
//! The message is changed as the patterns run, as the donor changes it:
//! `data set`, `attr add` and the rest stay done when a later pattern of
//! the set fails.

use r9_plumb::{Plumbmsg, addattr, delattr, lookup, unpackattr};

use crate::regexp::{Resub, chartorune};
use crate::rules::{Obj, Rule, Rules, Ruleset, Scope, Verb, cleanname};

/// `DMDIR`.
pub const DMDIR: u32 = 0x8000_0000;

/// What a match found (`Exec`): `$0`..`$9`, the click's match, and the
/// files `arg isfile` and `arg isdir` named.
#[derive(Clone, Debug)]
pub struct Exec {
    pub matched: [Option<Vec<u8>>; 10],
    pub p0: i64,
    pub p1: i64,
    pub clearclick: bool,
    pub setdata: bool,
    pub holdforclient: bool,
    pub file: Option<Vec<u8>>,
    pub dir: Option<Vec<u8>>,
}

impl Default for Exec {
    fn default() -> Exec {
        Exec {
            matched: Default::default(),
            p0: -1,
            p1: -1,
            clearclick: false,
            setdata: false,
            holdforclient: false,
            file: None,
            dir: None,
        }
    }
}

fn cstr(s: &[u8]) -> &[u8] {
    match s.iter().position(|&b| b == 0) {
        Some(n) => &s[..n],
        None => s,
    }
}

/// The mode word of `file` as `dirstat` gives it, or `None`.
pub fn dirmode(path: &std::path::Path) -> Option<u32> {
    let md = std::fs::metadata(path).ok()?;
    #[cfg(target_os = "r9")]
    {
        use std::os::r9::fs::PermissionsExt;
        Some(md.permissions().mode())
    }
    #[cfg(not(target_os = "r9"))]
    {
        #[cfg(unix)]
        let perm = {
            use std::os::unix::fs::PermissionsExt;
            md.permissions().mode() & 0o777
        };
        #[cfg(not(unix))]
        let perm = 0o644;
        Some(perm | if md.is_dir() { DMDIR } else { 0 })
    }
}

/// `absolute`: `file`, rooted in `dir` and cleaned unless rooted.
fn absolute(dir: &[u8], file: &[u8]) -> Vec<u8> {
    if file.first() == Some(&b'/') {
        return file.to_vec();
    }
    let mut p = cstr(dir).to_vec();
    p.push(b'/');
    p.extend_from_slice(file);
    cleanname(&p)
}

/// `setvar`: `$0`.. from the subexpressions, up to the first unset one.
fn setvar(rs: &[Resub], text: &[u8], matched: &mut [Option<Vec<u8>>; 10]) {
    *matched = Default::default();
    for (i, m) in rs.iter().enumerate().take(10) {
        let Some(sp) = m.sp else { break };
        let ep = m.ep.unwrap_or(sp).max(sp);
        matched[i] = Some(text[sp.min(text.len())..ep.min(text.len())].to_vec());
    }
}

/// `clickmatch`: a match covering the click, tried from each byte up to
/// the click's.
fn clickmatch(rule: &Rule, text: &[u8], click: i32) -> Option<Vec<Resub>> {
    let re = rule.regex.as_ref()?;
    let text = cstr(text);
    let mut clickp = 0;
    let mut chars = 0;
    while chars < click && clickp < text.len() {
        clickp += chartorune(&text[clickp..]).1;
        chars += 1;
    }
    let mut i = 0usize;
    while (i as i64) <= i64::from(click) && i <= text.len() {
        if let Some(rs) = re.exec(text, i, 10)
            && rs[0].sp.is_some_and(|sp| sp <= clickp)
            && rs[0].ep.is_some_and(|ep| clickp <= ep)
        {
            return Some(rs);
        }
        i += 1;
    }
    None
}

impl Rules {
    fn scope_expand(&self, m: &Plumbmsg, e: &Exec, s: &[u8]) -> Vec<u8> {
        self.expand(Some(&Scope { msg: m, exec: e }), s).0
    }

    fn verbis(&self, m: &Plumbmsg, r: &Rule) -> bool {
        let field = match r.obj {
            Obj::Data => &m.data,
            Obj::Dst => &m.dst,
            Obj::Type => &m.r#type,
            Obj::Wdir => &m.wdir,
            Obj::Src => &m.src,
            _ => {
                eprintln!("unimplemented 'is' object {}", r.obj.number());
                return false;
            }
        };
        cstr(field) == cstr(&r.qarg)
    }

    fn verbmatches(&self, m: &Plumbmsg, r: &Rule, e: &mut Exec) -> bool {
        let (text, whole): (&[u8], usize) = match r.obj {
            Obj::Data => {
                if let Some(click) = lookup(&m.attr, "click") {
                    let Some(rs) = clickmatch(r, &m.data, r9_plumb::atoi(click)) else {
                        return false;
                    };
                    let p0 = rs[0].sp.unwrap_or(0) as i64;
                    let p1 = rs[0].ep.unwrap_or(0) as i64;
                    if e.p0 >= 0 && !(p0 == e.p0 && p1 == e.p1) {
                        return false;
                    }
                    e.clearclick = true;
                    e.setdata = true;
                    e.p0 = p0;
                    e.p1 = p1;
                    setvar(&rs, &m.data, &mut e.matched);
                    return true;
                }
                (&m.data, m.data.len())
            }
            Obj::Dst => (&m.dst, cstr(&m.dst).len()),
            Obj::Type => (&m.r#type, cstr(&m.r#type).len()),
            Obj::Wdir => (&m.wdir, cstr(&m.wdir).len()),
            Obj::Src => (&m.src, cstr(&m.src).len()),
            _ => {
                eprintln!("unimplemented 'matches' object {}", r.obj.number());
                return false;
            }
        };
        let Some(re) = r.regex.as_ref() else { return false };
        let Some(rs) = re.exec(text, 0, 10) else { return false };
        if rs[0].sp != Some(0) || rs[0].ep != Some(whole) {
            return false;
        }
        setvar(&rs, text, &mut e.matched);
        true
    }

    fn verbisfile(&self, m: &Plumbmsg, r: &Rule, e: &mut Exec, dir: bool) -> bool {
        let (maskon, maskoff) = if dir { (DMDIR, 0) } else { (!DMDIR, DMDIR) };
        let file = match r.obj {
            Obj::Arg => absolute(&m.wdir, &self.scope_expand(m, e, &r.arg)),
            Obj::Data => absolute(&m.wdir, cstr(&m.data)),
            Obj::Wdir => absolute(&m.wdir, cstr(&m.wdir)),
            _ => {
                eprintln!("unimplemented 'isfile' object {}", r.obj.number());
                return false;
            }
        };
        let isfile =
            dirmode(&self.fs_path(&file)).is_some_and(|m| m & maskon != 0 && m & maskoff == 0);
        if !isfile {
            return false;
        }
        if dir {
            e.dir = Some(file);
        } else {
            e.file = Some(file);
        }
        true
    }

    fn verbset(&self, m: &mut Plumbmsg, r: &Rule, e: &mut Exec) {
        let new = self.scope_expand(m, e, &r.arg);
        match r.obj {
            Obj::Data => {
                m.data = new;
                e.p0 = -1;
                e.p1 = -1;
                e.setdata = false;
            }
            Obj::Dst => m.dst = new,
            Obj::Type => m.r#type = new,
            Obj::Wdir => m.wdir = new,
            Obj::Src => m.src = new,
            _ => eprintln!("unimplemented 'is' object {}", r.obj.number()),
        }
    }

    fn matchpat(&self, m: &mut Plumbmsg, e: &mut Exec, r: &Rule) -> bool {
        match r.verb {
            Verb::Add => {
                if r.obj != Obj::Attr {
                    eprintln!("unimplemented 'add' object {}", r.obj.number());
                    return false;
                }
                let new = unpackattr(&self.scope_expand(m, e, &r.arg));
                addattr(&mut m.attr, new);
                true
            }
            Verb::Delete => {
                if r.obj != Obj::Attr {
                    eprintln!("unimplemented 'delete' object {}", r.obj.number());
                    return false;
                }
                let a = String::from_utf8_lossy(&self.scope_expand(m, e, &r.arg)).into_owned();
                if lookup(&m.attr, &a).is_none() {
                    return false;
                }
                delattr(&mut m.attr, &a);
                true
            }
            Verb::Is => self.verbis(m, r),
            Verb::Isdir => self.verbisfile(m, r, e, true),
            Verb::Isfile => self.verbisfile(m, r, e, false),
            Verb::Matches => self.verbmatches(m, r, e),
            Verb::Set => {
                self.verbset(m, r, e);
                true
            }
            _ => {
                eprintln!("unimplemented verb {}", r.verb.number());
                false
            }
        }
    }

    /// `rewrite`: a click expanded loses its attribute, and the data
    /// becomes `$0`.
    fn rewrite(&self, m: &mut Plumbmsg, e: &Exec) {
        if e.clearclick {
            if let Some(i) = m.attr.iter().position(|a| a.name == b"click") {
                m.attr.remove(i);
            }
            if e.setdata {
                m.data = self.scope_expand(m, e, b"$0");
            }
        }
    }

    /// `matchruleset`: the match, with the message given the set's port
    /// when it had no destination.
    pub fn matchruleset(&self, m: &mut Plumbmsg, rs: &Ruleset) -> Option<Exec> {
        if !m.dst.is_empty()
            && let Some(port) = &rs.port
            && cstr(&m.dst) != cstr(port)
        {
            return None;
        }
        let mut exec = Exec::default();
        for r in &rs.pat {
            if !self.matchpat(m, &mut exec, r) {
                return None;
            }
        }
        if let Some(port) = &rs.port
            && m.dst.is_empty()
        {
            m.dst = port.clone();
        }
        self.rewrite(m, &exec);
        Some(exec)
    }

    /// `buildargv`: the action's words, each expanded.
    pub fn buildargv(&self, m: &Plumbmsg, e: &Exec, s: &[u8]) -> Vec<Vec<u8>> {
        let mut av = Vec::new();
        let mut i = 0;
        loop {
            while matches!(s.get(i), Some(b' ' | b'\t')) {
                i += 1;
            }
            if i >= s.len() || s[i] == 0 {
                break;
            }
            let (word, used) = self.expand(Some(&Scope { msg: m, exec: e }), &s[i..]);
            av.push(word);
            i += used.max(1);
        }
        av
    }

    /// `startup`: the argument vector of the set's `start` or `client`
    /// action (a client holds the message for its port), or the donor's
    /// words for why there is none.
    pub fn startup(
        &self,
        rs: Option<&Ruleset>,
        m: &Plumbmsg,
        e: Option<&mut Exec>,
    ) -> Result<Vec<Vec<u8>>, &'static str> {
        let (Some(rs), Some(e)) = (rs, e) else {
            return Err("no start action for plumb message");
        };
        let Some(act) = rs.act.iter().find(|a| matches!(a.verb, Verb::Start | Verb::Client)) else {
            return Err("no start action for plumb message");
        };
        if act.verb == Verb::Client {
            if m.dst.is_empty() {
                return Err("no port for \"client\" rule");
            }
            e.holdforclient = true;
        }
        let argv = self.buildargv(m, e, &act.arg);
        if argv.is_empty() {
            return Err("empty argument list");
        }
        Ok(argv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(text: &str) -> Rules {
        let mut r = Rules::new();
        r.readrules("test", text.as_bytes().to_vec()).unwrap();
        r.makeports();
        r
    }

    fn msg(data: &str) -> Plumbmsg {
        Plumbmsg::text("test", "", "/tmp", data.as_bytes())
    }

    #[test]
    fn data_must_match_whole_and_sets_dollar_numbers() {
        let r = rules(
            "type is text\ndata matches '([a-z]+)\\.c:([0-9]+)'\nplumb to edit\nplumb start echo $1 $2 $data\n",
        );
        let mut m = msg("foo.c:12");
        let mut e = r.matchruleset(&mut m, &r.rules[0]).unwrap();
        assert_eq!(m.dst, b"edit");
        assert_eq!(e.matched[1].as_deref(), Some(&b"foo"[..]));
        let argv = r.startup(Some(&r.rules[0]), &m, Some(&mut e)).unwrap();
        assert_eq!(argv, [b"echo".to_vec(), b"foo".to_vec(), b"12".to_vec(), b"foo.c:12".to_vec()]);
        assert!(r.matchruleset(&mut msg("xfoo.c:12 "), &r.rules[0]).is_none());
    }

    #[test]
    fn a_click_expands_to_the_match_around_it() {
        let r = rules("data matches '[a-z]+\\.c'\nplumb to edit\n");
        let mut m = msg("see foo.c now");
        m.attr.push(r9_plumb::Plumbattr::new("click", "6"));
        assert!(r.matchruleset(&mut m, &r.rules[0]).is_some());
        assert_eq!(m.data, b"foo.c");
        assert!(m.attr.is_empty());
    }

    #[test]
    fn a_destination_that_is_another_port_does_not_match() {
        let r = rules("type is text\nplumb to edit\n");
        let mut m = msg("x");
        m.dst = b"web".to_vec();
        assert!(r.matchruleset(&mut m, &r.rules[0]).is_none());
    }

    #[test]
    fn a_client_rule_holds_for_its_port() {
        let r = rules("type is text\nplumb to edit\nplumb client window acme\n");
        let mut m = msg("x");
        let mut e = r.matchruleset(&mut m, &r.rules[0]).unwrap();
        let argv = r.startup(Some(&r.rules[0]), &m, Some(&mut e)).unwrap();
        assert_eq!(argv, [b"window".to_vec(), b"acme".to_vec()]);
        assert!(e.holdforclient);
        assert_eq!(r.startup(None, &m, None), Err("no start action for plumb message"));
    }
}
