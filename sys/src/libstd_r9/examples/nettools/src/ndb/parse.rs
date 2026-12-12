//! `ndb(6)` — multi-line attribute/value tuples, in files and chains.
//!
//! A line at the left margin starts a tuple; an indented line adds to the
//! tuple above; `#` starts a comment.  `database=` names the files that
//! make up the database, searched in order after the root.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::addr::{class_mask, Ip, Prefix};

/// One `attr=value` pair.  A bare attribute has an empty value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    pub attr: String,
    pub val: String,
    pub line: usize,
}

/// One database entry: the pairs of one unindented line and its
/// continuations, in file order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tuple {
    pub pairs: Vec<Pair>,
}

impl Tuple {
    pub fn get(&self, attr: &str) -> Option<&str> {
        self.pairs.iter().find(|p| p.attr == attr).map(|p| p.val.as_str())
    }

    pub fn values<'a>(&'a self, attr: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.pairs.iter().filter(move |p| p.attr == attr).map(|p| p.val.as_str())
    }

    pub fn has(&self, attr: &str) -> bool {
        self.pairs.iter().any(|p| p.attr == attr)
    }

    pub fn push(&mut self, attr: &str, val: &str, line: usize) {
        self.pairs.push(Pair { attr: attr.into(), val: val.into(), line });
    }

    /// Re-render the tuple with its continuations.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for (i, p) in self.pairs.iter().enumerate() {
            if i == 0 {
                out.push_str(&format!("{}={}", p.attr, p.val));
            } else {
                out.push_str(&format!("\n\t{}={}", p.attr, p.val));
            }
        }
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out
    }
}

/// A parsed database and the files it came from.
#[derive(Debug, Clone, Default)]
pub struct Database {
    pub files: Vec<PathBuf>,
    pub tuples: Vec<Tuple>,
}

/// Parse one file's text.  `first_line` offsets the line numbers a
/// continuation error names.
pub fn parse_text(text: &str, first_line: usize) -> Result<Vec<Tuple>, String> {
    let mut tuples: Vec<Tuple> = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let line = first_line + n;
        let no_cr = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = no_cr.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indented = no_cr.starts_with([' ', '\t']);
        if !indented || tuples.is_empty() {
            tuples.push(Tuple::default());
        }
        let t = tuples.last_mut().expect("a tuple was just pushed");
        for field in fields(trimmed).map_err(|e| format!("line {line}: {e}"))? {
            let (attr, val) = match field.split_once('=') {
                Some((a, v)) => (a, v),
                None => (field.as_str(), ""),
            };
            if attr.is_empty() {
                return Err(format!("line {line}: empty attribute"));
            }
            t.push(attr, val, line);
        }
    }
    Ok(tuples)
}

/// Split fields on white space, honouring single and double quotes.
fn fields(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escape = false;
    let mut any = false;
    for c in line.chars() {
        if escape {
            cur.push(c);
            escape = false;
            any = true;
            continue;
        }
        match quote {
            Some(q) if c == '\\' => {
                escape = true;
                any = true;
            }
            Some(q) if c == q => quote = None,
            Some(_) => {
                cur.push(c);
                any = true;
            }
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                any = true;
            }
            None if c.is_whitespace() => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            None => {
                cur.push(c);
                any = true;
            }
        }
    }
    if quote.is_some() {
        return Err("unterminated quote".into());
    }
    if any {
        out.push(cur);
    }
    Ok(out)
}

impl Database {
    /// A database held in memory (tests, `mkdb`).
    pub fn parse(text: &str) -> Result<Database, String> {
        Ok(Database { files: Vec::new(), tuples: parse_text(text, 1)? })
    }

    /// Open `root` and the `database=` chain it names.  Missing chain
    /// files are skipped; a missing root is an error.
    pub fn open(root: impl AsRef<Path>) -> io::Result<Database> {
        let root = root.as_ref().to_path_buf();
        let text = fs::read_to_string(&root)?;
        let mut db = Database { files: vec![root.clone()], tuples: Vec::new() };
        db.tuples = parse_text(&text, 1).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        let mut files: Vec<PathBuf> = Vec::new();
        for t in db.tuples.iter().filter(|t| t.has("database")) {
            for f in t.values("file") {
                let p = PathBuf::from(f);
                if !files.contains(&p) {
                    files.push(p);
                }
            }
        }
        for path in files {
            if path == root || db.files.contains(&path) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else { continue };
            let mut more = parse_text(&text, 1)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            db.tuples.append(&mut more);
            db.files.push(path);
        }
        Ok(db)
    }

    pub fn is_empty(&self) -> bool {
        self.tuples.is_empty()
    }

    /// Every tuple with `attr=val`, in search order.
    pub fn search<'a>(&'a self, attr: &'a str, val: &'a str) -> impl Iterator<Item = &'a Tuple> + 'a {
        self.tuples
            .iter()
            .filter(move |t| t.pairs.iter().any(|p| p.attr == attr && p.val == val))
    }

    /// The first tuple with `attr=val`.
    pub fn find<'a>(&'a self, attr: &'a str, val: &'a str) -> Option<&'a Tuple> {
        self.tuples.iter().find(|t| t.pairs.iter().any(|p| p.attr == attr && p.val == val))
    }

    /// The first value of `rattr` on the first tuple matching `attr=val`.
    pub fn get_value<'a>(&'a self, attr: &str, val: &str, rattr: &str) -> Option<&'a str> {
        self.tuples
            .iter()
            .find(|t| t.pairs.iter().any(|p| p.attr == attr && p.val == val))
            .and_then(|t| t.get(rattr))
    }

    /// All values of `rattr` on every tuple matching `attr=val`.
    pub fn get_values<'a>(&'a self, attr: &str, val: &str, rattr: &'a str) -> Vec<&'a str> {
        self.tuples
            .iter()
            .filter(|t| t.pairs.iter().any(|p| p.attr == attr && p.val == val))
            .flat_map(|t| t.values(rattr))
            .collect()
    }

    /// `ndbipinfo`: the requested attributes for a host, from its own
    /// tuple and then from the most specific enclosing `ipnet`.
    pub fn ipinfo(&self, attr: &str, val: &str, rattrs: &[String]) -> Vec<(String, String)> {
        let wanted: Vec<(String, bool)> =
            rattrs.iter().map(|r| (r.trim_start_matches('@').to_string(), r.starts_with('@'))).collect();
        let mut out: Vec<(String, String)> = Vec::new();
        let mut found = vec![false; wanted.len()];

        let matches: Vec<&Tuple> = self.search(attr, val).collect();
        for t in &matches {
            for (i, (name, resolve)) in wanted.iter().enumerate() {
                if found[i] {
                    continue;
                }
                if let Some(v) = t.get(name) {
                    out.push((name.clone(), if *resolve { self.resolve(v) } else { v.to_string() }));
                    found[i] = true;
                }
            }
        }
        if found.iter().all(|f| *f) {
            return out;
        }

        let addr = self.host_address(attr, val, &matches);
        let Some(addr) = addr else { return out };
        let bits: u8 = if addr.is_v4() { 32 } else { 128 };
        let mut tried: Vec<Ip> = Vec::new();
        for prefix in (0..bits).rev() {
            let net = Prefix { addr, len: prefix }.network();
            if tried.contains(&net) {
                continue;
            }
            tried.push(net);
            for t in self.tuples.iter().filter(|t| t.has("ipnet")) {
                let Some(ip) = t.get("ip").and_then(|s| s.parse::<Ip>().ok()) else { continue };
                let plen = t
                    .get("ipmask")
                    .and_then(|m| m.parse::<Ip>().ok())
                    .map(mask_len)
                    .unwrap_or_else(|| class_mask(ip).len);
                let mask = Prefix { addr: ip, len: plen };
                if !mask.contains(addr) {
                    continue;
                }
                for (i, (name, resolve)) in wanted.iter().enumerate() {
                    if found[i] {
                        continue;
                    }
                    if let Some(v) = t.get(name) {
                        out.push((name.clone(), if *resolve { self.resolve(v) } else { v.to_string() }));
                        found[i] = true;
                    }
                }
            }
        }
        out
    }

    fn host_address(&self, attr: &str, val: &str, matches: &[&Tuple]) -> Option<Ip> {
        for t in matches {
            if let Some(ip) = t.get("ip").and_then(|s| s.parse::<Ip>().ok()) {
                return Some(ip);
            }
        }
        if attr == "ip" {
            return val.parse().ok();
        }
        None
    }

    /// Resolve an NDB value to an address: an address is itself, a name
    /// is looked up through `ip=` or `sys=`/`dom=`.
    pub fn resolve(&self, val: &str) -> String {
        if let Ok(ip) = val.parse::<Ip>() {
            return ip.to_string();
        }
        for t in &self.tuples {
            if (t.values("sys").any(|s| s == val) || t.values("dom").any(|d| d == val))
                && let Some(ip) = t.get("ip") {
                    return ip.to_string();
                }
        }
        val.to_string()
    }
}

fn mask_len(mask: Ip) -> u8 {
    let mut n = 0;
    for b in mask.to_bytes() {
        n += b.count_ones() as u8;
    }
    n
}

/// The `database=` files a root names, in order.
pub fn database_files(db: &Database) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for t in db.tuples.iter().filter(|t| t.has("database")) {
        for f in t.values("file") {
            out.push(PathBuf::from(f));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
# the local database
ipnet=lab ip=10.1.0.0 ipmask=255.255.0.0
\tdns=10.1.0.53 ntp=time.lab
ip=10.1.2.7 sys=ada dom=ada.lab
\tsmtp=mail.lab
database=
\tfile=/lib/ndb/common
";

    #[test]
    fn tuples_join_their_continuations() {
        let db = Database::parse(SAMPLE).unwrap();
        assert_eq!(db.tuples.len(), 3);
        let ada = db.find("sys", "ada").unwrap();
        assert_eq!(ada.get("ip"), Some("10.1.2.7"));
        assert_eq!(ada.get("smtp"), Some("mail.lab"));
        assert_eq!(ada.values("dom").collect::<Vec<_>>(), vec!["ada.lab"]);
        assert_eq!(database_files(&db), vec![PathBuf::from("/lib/ndb/common")]);
    }

    #[test]
    fn ipinfo_inherits_from_the_net() {
        let db = Database::parse(SAMPLE).unwrap();
        let out = db.ipinfo("sys", "ada", &["smtp".into(), "dns".into(), "ntp".into()]);
        assert!(out.contains(&("smtp".into(), "mail.lab".into())));
        assert!(out.contains(&("dns".into(), "10.1.0.53".into())));
        assert!(out.contains(&("ntp".into(), "time.lab".into())));
    }

    #[test]
    fn quotes_keep_spaces() {
        let db = Database::parse("sys=host dom=\"two words\"\n").unwrap();
        assert_eq!(db.tuples[0].get("dom"), Some("two words"));
    }

    #[test]
    fn an_unterminated_quote_is_refused() {
        assert!(Database::parse("sys=\"host\n").is_err());
    }
}
