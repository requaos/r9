//! Plan 9 attribute lists (`libauth/attr.c` and `factotum/util.c`):
//! parsing (`_parseattr` + `cleanattr`), formatting (`_attrfmt`, `%N`),
//! merging (`setattrs`), sorting (`sortattr`), and matching (`matchattr`).
//!
//! `factotum` calls `quotefmtinstall()` without `doquote = needsrcquote`, so
//! `%q` is plain Plan 9 quoting ([`r9_cmdlib::quote`]) rather than `quote_rc`.

use r9_cmdlib::quote;

/// Attribute entry flavour (`AttrNameval`, `AttrQuery`, `AttrDefault`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttrKind {
    /// `name=val` (or bare `name` parsed as `name=`).
    Nameval,
    /// `name?`: requires `name` to be present with any value.
    Query,
    /// `name:=val` (or an ignored attribute in `matchattr`): if `name` is
    /// present in the candidate key, its value must match `val`; if absent,
    /// the pattern still matches.
    Default,
}

/// One attribute entry in an [`AttrList`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attr {
    pub kind: AttrKind,
    pub name: String,
    pub val: String,
}

/// Attributes treated as `AttrDefault` by `matchattr` and stripped from
/// `needkey` prompts (`factotum/util.c:296-310`).
pub fn is_ignored_attr(name: &str) -> bool {
    matches!(name, "role" | "disabled")
}

/// Tokenize a string identically to Harvey's `libc/port/tokenize.c`
/// (`qsep = " \t\r\n"`, single quotes, doubled `''` inside quotes, up to
/// `max_tokens`).  Uses [`r9_cmdlib::tokenize`] on well-formed input and
/// matches C's forgiving end-of-string termination on an unclosed quote.
pub fn tokenize_donor(input: &str, max_tokens: usize) -> Vec<String> {
    if let Ok(mut words) = r9_cmdlib::tokenize(input) {
        words.truncate(max_tokens);
        return words;
    }
    let mut words = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while words.len() < max_tokens {
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let mut word = Vec::new();
        let mut quoting = false;
        while i < bytes.len() {
            let b = bytes[i];
            if !quoting && matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                break;
            }
            if b != b'\'' {
                word.push(b);
                i += 1;
                continue;
            }
            if !quoting {
                quoting = true;
                i += 1;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                word.push(b'\'');
                i += 2;
                continue;
            }
            quoting = false;
            i += 1;
        }
        words.push(String::from_utf8_lossy(&word).into_owned());
    }
    words
}

/// Ordered Plan 9 attribute list (`Attr*`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttrList(pub Vec<Attr>);

impl AttrList {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Attr> {
        self.0.iter()
    }

    pub fn push(&mut self, kind: AttrKind, name: impl Into<String>, val: impl Into<String>) {
        self.0.push(Attr { kind, name: name.into(), val: val.into() });
    }

    /// `_parseattr` + `cleanattr` (`libauth/attr.c:109-164`).
    pub fn parse(s: &str) -> Self {
        // Stop at the first NUL byte if any (C string semantics).
        let s = match s.find('\0') {
            Some(pos) => &s[..pos],
            None => s,
        };
        let tokens = tokenize_donor(s, 256);
        let mut list = Vec::with_capacity(tokens.len());
        for tok in tokens {
            if let Some((name, val)) = tok.split_once('=') {
                list.push(Attr {
                    kind: AttrKind::Nameval,
                    name: name.to_string(),
                    val: val.to_string(),
                });
            } else if let Some(name) = tok.strip_suffix('?') {
                list.push(Attr {
                    kind: AttrKind::Query,
                    name: name.to_string(),
                    val: String::new(),
                });
            } else {
                list.push(Attr { kind: AttrKind::Nameval, name: tok, val: String::new() });
            }
        }
        let mut out = Self(list);
        out.clean();
        out
    }

    /// `cleanattr`: drop any `AttrQuery` whose `name` already has a non-query
    /// attribute in the list.
    pub fn clean(&mut self) {
        let mut i = 0;
        while i < self.0.len() {
            if self.0[i].kind == AttrKind::Query && self.find(&self.0[i].name).is_some() {
                self.0.remove(i);
            } else {
                i += 1;
            }
        }
    }

    /// `_findattr`: first non-query entry matching `name`.
    pub fn find(&self, name: &str) -> Option<&Attr> {
        self.0.iter().find(|a| a.name == name && a.kind != AttrKind::Query)
    }

    /// `_strfindattr`: value of the first non-query entry matching `name`.
    pub fn find_val(&self, name: &str) -> Option<&str> {
        self.find(name).map(|a| a.val.as_str())
    }

    /// `_delattr`: remove all entries matching `name` (any kind).
    pub fn del(&mut self, name: &str) {
        self.0.retain(|a| a.name != name);
    }

    /// `setattrs` (`factotum/util.c:847-884`): merge entries from `other` into
    /// `self`.  A `Nameval` replaces the first existing entry of the same name
    /// (and removes any duplicate entries of that name) or appends if absent;
    /// a `Query` is ignored if any entry with that name already exists, else
    /// appended.
    pub fn set_attrs(&mut self, other: &AttrList) {
        for b in &other.0 {
            let mut found = false;
            let mut skip_append = false;
            let mut i = 0;
            while i < self.0.len() {
                if self.0[i].name == b.name {
                    match b.kind {
                        AttrKind::Nameval => {
                            if !found {
                                found = true;
                                self.0[i].val.clone_from(&b.val);
                                self.0[i].kind = AttrKind::Nameval;
                                i += 1;
                            } else {
                                self.0.remove(i);
                            }
                        }
                        AttrKind::Query => {
                            skip_append = true;
                            break;
                        }
                        AttrKind::Default => {
                            i += 1;
                        }
                    }
                } else {
                    i += 1;
                }
            }
            if !skip_append && !found {
                self.0.push(b.clone());
            }
        }
    }

    /// `setattr`: parse `spec` and merge via [`Self::set_attrs`].
    pub fn set_str(&mut self, spec: &str) {
        let parsed = AttrList::parse(spec);
        self.set_attrs(&parsed);
    }

    /// `hasqueries` (`factotum/util.c:288-294`).
    pub fn has_queries(&self) -> bool {
        self.0.iter().any(|a| a.kind == AttrKind::Query)
    }

    /// `sortattr` (`factotum/util.c:893-941`): exact recursive alternating
    /// split-merge sort on `name`, matching the donor's tie order on duplicate
    /// attribute names.
    pub fn sort(&mut self) {
        let items = std::mem::take(&mut self.0);
        self.0 = sort_donor(items);
    }

    /// `_attrfmt` (`%A`, `libauth/attr.c:6-30`).
    pub fn fmt_attrs(&self) -> String {
        let mut out = String::new();
        for a in &self.0 {
            if !out.is_empty() {
                out.push(' ');
            }
            match a.kind {
                AttrKind::Query => {
                    out.push_str(&quote(&a.name));
                    out.push('?');
                }
                AttrKind::Nameval => {
                    out.push_str(&quote(&a.name));
                    out.push('=');
                    out.push_str(&quote(&a.val));
                }
                AttrKind::Default => {
                    out.push_str(&quote(&a.name));
                    out.push_str(":=");
                    out.push_str(&quote(&a.val));
                }
            }
        }
        out
    }

    /// `attrnamefmt` (`%N`, `factotum/util.c:970-984`): space-separated
    /// `<quoted-name>?` list for private attributes in `/mnt/factotum/ctl`.
    pub fn fmt_names(&self) -> String {
        let mut out = String::new();
        for a in &self.0 {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&quote(&a.name));
            out.push('?');
        }
        out
    }
}

fn sort_donor(list: Vec<Attr>) -> Vec<Attr> {
    if list.len() <= 1 {
        return list;
    }
    let mut a0 = Vec::with_capacity(list.len() / 2);
    let mut a1 = Vec::with_capacity(list.len().div_ceil(2));
    for (i, item) in list.into_iter().enumerate() {
        if i % 2 == 1 {
            a0.push(item);
        } else {
            a1.push(item);
        }
    }
    // C prepends to the head of each half as it splits, reversing both halves.
    a0.reverse();
    a1.reverse();

    let a0 = sort_donor(a0);
    let a1 = sort_donor(a1);

    let mut out = Vec::with_capacity(a0.len() + a1.len());
    let mut it0 = a0.into_iter().peekable();
    let mut it1 = a1.into_iter().peekable();
    loop {
        match (it0.peek(), it1.peek()) {
            (None, None) => break,
            (Some(_), None) => out.push(it0.next().unwrap()),
            (None, Some(_)) => out.push(it1.next().unwrap()),
            (Some(x0), Some(x1)) => {
                if x0.name.as_bytes() < x1.name.as_bytes() {
                    out.push(it0.next().unwrap());
                } else {
                    out.push(it1.next().unwrap());
                }
            }
        }
    }
    out
}

fn has_name(a0: &AttrList, a1: Option<&AttrList>, name: &str) -> bool {
    a0.find(name).is_some() || a1.is_some_and(|b| b.find(name).is_some())
}

fn has_name_val(a0: &AttrList, a1: Option<&AttrList>, name: &str, val: &str) -> bool {
    let in_list = |list: &AttrList| {
        list.0.iter().any(|a| a.kind != AttrKind::Query && a.name == name && a.val == val)
    };
    in_list(a0) || a1.is_some_and(in_list)
}

/// `matchattr` (`factotum/util.c:540-564`): test whether every entry in `pat`
/// is satisfied by the combined public (`a0`) and optional private (`a1`)
/// attribute lists.  `role` and `disabled` in `pat` behave as `AttrDefault`.
pub fn match_attr(pat: &AttrList, a0: &AttrList, a1: Option<&AttrList>) -> bool {
    for p in &pat.0 {
        let kind = if is_ignored_attr(&p.name) { AttrKind::Default } else { p.kind };
        match kind {
            AttrKind::Query => {
                if !has_name(a0, a1, &p.name) {
                    return false;
                }
            }
            AttrKind::Nameval => {
                if !has_name_val(a0, a1, &p.name, &p.val) {
                    return false;
                }
            }
            AttrKind::Default => {
                if has_name(a0, a1, &p.name) && !has_name_val(a0, a1, &p.name, &p.val) {
                    return false;
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_clean_and_format_match_plan9_rules() {
        let a = AttrList::parse("proto=p9sk1 user? user=bootes dom='DEMO harvey' !password='s''p'");
        assert_eq!(a.find_val("proto"), Some("p9sk1"));
        assert_eq!(a.find_val("user"), Some("bootes"));
        assert_eq!(a.find_val("dom"), Some("DEMO harvey"));
        assert_eq!(a.find_val("!password"), Some("s'p"));
        // `user?` was dropped by `cleanattr` because `user=bootes` is present.
        assert!(!a.has_queries());
        assert_eq!(a.fmt_attrs(), "proto=p9sk1 user=bootes dom='DEMO harvey' !password='s''p'");
        // An unclosed quote runs the word on to its end, as libc's `tokenize` reads it.
        assert_eq!(AttrList::parse("!password=s'p").find_val("!password"), Some("sp"));
    }

    #[test]
    fn match_attr_treats_role_and_disabled_as_default() {
        let key_pub = AttrList::parse("proto=p9sk1 dom=DEMO-harvey user=bootes");
        let key_priv = AttrList::parse("!password=secret");

        // A key with no `role=` matches `role=server`, `role=client`, `role=speakfor`.
        assert!(match_attr(
            &AttrList::parse("proto=p9sk1 role=server dom=DEMO-harvey user?"),
            &key_pub,
            Some(&key_priv),
        ));
        assert!(match_attr(
            &AttrList::parse("proto=p9sk1 role=client !password?"),
            &key_pub,
            Some(&key_priv),
        ));

        // A key with explicit `role=client` refuses `role=server`.
        let client_only = AttrList::parse("proto=p9sk1 dom=DEMO-harvey user=bootes role=client");
        assert!(!match_attr(
            &AttrList::parse("proto=p9sk1 role=server dom=DEMO-harvey"),
            &client_only,
            Some(&key_priv),
        ));
        assert!(match_attr(
            &AttrList::parse("proto=p9sk1 role=client dom=DEMO-harvey"),
            &client_only,
            Some(&key_priv),
        ));
    }

    #[test]
    fn set_attrs_replaces_duplicates_and_preserves_existing_over_query() {
        let mut a = AttrList::parse("proto=p9any user=alice user=bob dom=old");
        a.set_str("proto=p9sk1 user=carol dom? service?");
        assert_eq!(a.fmt_attrs(), "proto=p9sk1 user=carol dom=old service?");
    }
}
