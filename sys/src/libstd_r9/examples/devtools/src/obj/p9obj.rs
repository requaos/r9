//! Plan 9 compiler objects (`.6`, `.7`): the record streams `6c` and `7c`
//! write, as opposed to the `Exec`-headed executable [`aout`](super::aout)
//! reads.  Each architecture's reader ([`obj6`](super::obj6),
//! [`obj7`](super::obj7)) turns records into [`Prog`]s; [`Table`] is
//! libmach's `obj.c`, which turns those into the symbols `nm` lists.

use crate::obj::Symbol;
use crate::obj::{obj6, obj7};

/// What a record means to the symbol table, as `obj.h`'s `Kind`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prog {
    None,
    Name { kind: char, sym: i8, id: Vec<u8>, sig: u32 },
    Text { sym: i8 },
    Data { sym: i8 },
}

/// The architectures whose objects are recognised.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    Amd64,
    Arm64,
}

impl Arch {
    /// `objtype`: which object, if any, the bytes open with.
    pub fn detect(bytes: &[u8]) -> Option<Arch> {
        if obj6::is_object(bytes) {
            Some(Arch::Amd64)
        } else if obj7::is_object(bytes) {
            Some(Arch::Arm64)
        } else {
            None
        }
    }

    fn read(self, cursor: &mut Cursor, table: &mut Table) -> Result<Option<Prog>, String> {
        match self {
            Arch::Amd64 => obj6::read(cursor, table),
            Arch::Arm64 => obj7::read(cursor, table),
        }
    }
}

/// The symbols of a compiler object, or `None` if the bytes are not one.
pub fn parse(bytes: &[u8]) -> Option<Result<Vec<Symbol>, String>> {
    Arch::detect(bytes).map(|arch| symbols(arch, bytes))
}

/// `readobj` then `objtraverse`: the symbols in libmach's hash order.
pub fn symbols(arch: Arch, bytes: &[u8]) -> Result<Vec<Symbol>, String> {
    let mut cursor = Cursor::new(bytes);
    let mut table = Table::new();
    while let Some(prog) = arch.read(&mut cursor, &mut table)? {
        table.process(prog)?;
    }
    Ok(table.traverse())
}

/// `nm`'s `psym`: whether a symbol of an object is listed.
pub fn listed(symbol: &Symbol, all: bool, globals: bool, undefined: bool) -> bool {
    let hidden = !all && (symbol.name.starts_with('.') || symbol.name.starts_with('$'));
    match symbol.kind {
        'T' | 'L' | 'D' | 'B' => !undefined && !hidden,
        'b' | 'd' | 'l' | 't' => !undefined && !globals && !hidden,
        'U' => !globals,
        'Z' => all,
        _ => all && !undefined && !globals,
    }
}

pub struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Cursor { bytes, at: 0 }
    }

    pub fn byte(&mut self) -> Result<u8, String> {
        let value = *self.bytes.get(self.at).ok_or_else(short)?;
        self.at += 1;
        Ok(value)
    }

    /// The record's opcode, or `None` at the end of the stream.
    pub fn op(&mut self) -> Option<u16> {
        let low = *self.bytes.get(self.at)?;
        let high = *self.bytes.get(self.at + 1)?;
        self.at += 2;
        Some(u16::from_le_bytes([low, high]))
    }

    pub fn le32(&mut self) -> Result<u32, String> {
        let mut value = 0u32;
        for shift in [0, 8, 16, 24] {
            value |= u32::from(self.byte()?) << shift;
        }
        Ok(value)
    }

    pub fn skip(&mut self, count: usize) -> Result<(), String> {
        let end = self.at.checked_add(count).filter(|&end| end <= self.bytes.len());
        self.at = end.ok_or_else(short)?;
        Ok(())
    }

    pub fn cstring(&mut self) -> Result<Vec<u8>, String> {
        let rest = &self.bytes[self.at..];
        let len = rest.iter().position(|&b| b == 0).ok_or_else(short)?;
        self.at += len + 1;
        Ok(rest[..len].to_vec())
    }

    /// The `ANAME`/`ASIGNAME` body every reader shares.
    pub fn name(&mut self, signed: bool, linkage: &Linkage) -> Result<Prog, String> {
        let sig = if signed { self.le32()? } else { 0 };
        let kind = linkage.letter(self.byte()?);
        let sym = self.byte()? as i8;
        let id = self.cstring()?;
        Ok(Prog::Name { kind, sym, id, sig })
    }
}

/// An architecture's `D_EXTERN`, `D_STATIC`, `D_AUTO` and `D_PARAM`.
pub struct Linkage {
    pub external: u8,
    pub static_: u8,
    pub auto: u8,
    pub param: u8,
}

impl Linkage {
    /// `type2char`
    fn letter(&self, raw: u8) -> char {
        match raw {
            r if r == self.external => 'U',
            r if r == self.static_ => 'b',
            r if r == self.auto => 'a',
            r if r == self.param => 'p',
            _ => '?',
        }
    }
}

fn short() -> String {
    "short Plan 9 object".to_string()
}

const NNAMES: usize = 50;
const NHASH: usize = 1024;
const MAXOFF: u64 = 0x7fff_ffff;

struct Entry {
    name: Vec<u8>,
    kind: char,
    value: u64,
}

fn islocal(kind: char) -> bool {
    kind == 'a' || kind == 'p'
}

/// libmach's object symbol table: the hash of every name seen and the
/// working set the records' small symbol indices refer to.
pub struct Table {
    entries: Vec<Entry>,
    hash: Vec<Vec<usize>>,
    names: [Option<usize>; NNAMES],
}

impl Default for Table {
    fn default() -> Self {
        Self::new()
    }
}

impl Table {
    pub fn new() -> Self {
        Table { entries: Vec::new(), hash: vec![Vec::new(); NHASH], names: [None; NNAMES] }
    }

    fn slot(&self, id: i8) -> Option<usize> {
        usize::try_from(id).ok().filter(|&id| id < NNAMES)
    }

    /// `processprog`
    pub fn process(&mut self, prog: Prog) -> Result<(), String> {
        let sym = match &prog {
            Prog::None => return Ok(()),
            Prog::Name { sym, .. } | Prog::Text { sym } | Prog::Data { sym } => *sym,
        };
        let id = self.slot(sym).ok_or_else(|| "invalid symbol reference".to_string())?;
        match prog {
            Prog::Name { kind, id: name, .. } => self.lookup(id, name, kind),
            Prog::Text { .. } => self.update(id, 'T'),
            Prog::Data { .. } => self.update(id, 'D'),
            Prog::None => {}
        }
        Ok(())
    }

    /// `objlookup`
    fn lookup(&mut self, id: usize, name: Vec<u8>, kind: char) {
        if let Some(at) = self.names[id]
            && self.entries[at].name == name
        {
            self.entries[at].kind = kind;
            return;
        }
        let h = hash(&name);
        if kind == 'U' || kind == 'b' || islocal(kind) {
            for &at in self.hash[h].iter().rev() {
                let entry = &self.entries[at];
                if entry.name != name {
                    continue;
                }
                let reuse = match entry.kind {
                    'T' | 'D' | 'U' => kind == 'U',
                    't' | 'd' | 'b' => kind == 'b',
                    'a' | 'p' => islocal(kind),
                    _ => false,
                };
                if reuse {
                    self.names[id] = Some(at);
                    return;
                }
            }
        }
        let value = if islocal(kind) { MAXOFF } else { 0 };
        self.entries.push(Entry { name, kind, value });
        let at = self.entries.len() - 1;
        self.names[id] = Some(at);
        self.hash[h].push(at);
    }

    /// `_offset`: a local's value is the least offset it is used at.
    pub fn offset(&mut self, id: i8, off: u64) {
        let Some(at) = self.slot(id).and_then(|id| self.names[id]) else {
            return;
        };
        let entry = &mut self.entries[at];
        if !entry.name.is_empty() && islocal(entry.kind) && entry.value > off {
            entry.value = off;
        }
    }

    /// `objupdate`
    fn update(&mut self, id: usize, kind: char) {
        let Some(at) = self.names[id] else {
            return;
        };
        let entry = &mut self.entries[at];
        if entry.name.is_empty() {
            return;
        }
        if entry.kind == 'U' {
            entry.kind = kind;
        } else if entry.kind == 'b' {
            entry.kind = kind.to_ascii_lowercase();
        }
    }

    /// `objtraverse`: bucket by bucket, newest first within a bucket.
    pub fn traverse(&self) -> Vec<Symbol> {
        self.hash
            .iter()
            .flat_map(|bucket| bucket.iter().rev())
            .map(|&at| {
                let entry = &self.entries[at];
                Symbol {
                    name: String::from_utf8_lossy(&entry.name).into_owned(),
                    value: entry.value,
                    size: 0,
                    kind: entry.kind,
                    global: entry.kind.is_ascii_uppercase(),
                }
            })
            .collect()
    }
}

/// `objlookup`'s hash, in Plan 9's signed 32-bit `long` and `char`.
fn hash(name: &[u8]) -> usize {
    let mut h: i32 = name.first().map_or(0, |&c| i32::from(c as i8));
    for &c in name.iter().skip(1) {
        h = h.wrapping_mul(79).wrapping_add(i32::from(c as i8));
    }
    if h < 0 {
        h = !h;
    }
    h as usize & (NHASH - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(kind: char, sym: i8, id: &str) -> Prog {
        Prog::Name { kind, sym, id: id.as_bytes().to_vec(), sig: 0 }
    }

    fn kinds(table: &Table) -> Vec<(String, char, u64)> {
        let mut out: Vec<_> =
            table.traverse().into_iter().map(|s| (s.name, s.kind, s.value)).collect();
        out.sort();
        out
    }

    #[test]
    fn text_and_data_upgrade_extern_and_static_names() {
        let mut table = Table::new();
        for prog in [
            name('U', 1, "main"),
            Prog::Text { sym: 1 },
            name('b', 2, ".string"),
            Prog::Data { sym: 2 },
            name('U', 3, "print"),
        ] {
            table.process(prog).unwrap();
        }
        assert_eq!(
            kinds(&table),
            [(".string".into(), 'd', 0), ("main".into(), 'T', 0), ("print".into(), 'U', 0)]
        );
    }

    #[test]
    fn a_renamed_extern_reuses_the_defined_symbol() {
        let mut table = Table::new();
        table.process(name('U', 1, "f")).unwrap();
        table.process(Prog::Text { sym: 1 }).unwrap();
        table.process(name('U', 2, "g")).unwrap();
        table.process(name('U', 1, "g")).unwrap();
        table.process(name('U', 3, "f")).unwrap();
        assert_eq!(kinds(&table), [("f".into(), 'T', 0), ("g".into(), 'U', 0)]);
    }

    #[test]
    fn a_local_takes_its_least_offset() {
        let mut table = Table::new();
        table.process(name('a', 5, "x")).unwrap();
        assert_eq!(kinds(&table), [("x".into(), 'a', MAXOFF)]);
        table.offset(5, 16);
        table.offset(5, 24);
        table.offset(5, 8);
        assert_eq!(kinds(&table), [("x".into(), 'a', 8)]);
    }

    #[test]
    fn out_of_range_symbol_indices_are_invalid() {
        let mut table = Table::new();
        assert!(table.process(name('U', 50, "x")).is_err());
        assert!(table.process(Prog::Text { sym: -1 }).is_err());
        assert!(table.process(Prog::None).is_ok());
    }

    #[test]
    fn the_hash_matches_libmach() {
        // h = 'm'; h = h*79 + 'a'; ... over "main", as 32-bit long.
        let mut h: i32 = 'm' as i32;
        for c in "ain".bytes() {
            h = h * 79 + c as i32;
        }
        assert_eq!(hash(b"main"), h as usize & 1023);
        assert_eq!(hash(b""), 0);
    }

    #[test]
    fn psym_hides_locals_and_dot_names_without_a() {
        let sym =
            |kind, name: &str| Symbol { name: name.into(), value: 0, size: 0, kind, global: false };
        assert!(listed(&sym('T', "main"), false, false, false));
        assert!(!listed(&sym('d', ".string"), false, false, false));
        assert!(listed(&sym('d', ".string"), true, false, false));
        assert!(!listed(&sym('?', "<x"), false, false, false));
        assert!(!listed(&sym('U', "print"), false, true, false));
        assert!(listed(&sym('U', "print"), false, false, true));
        assert!(!listed(&sym('T', "main"), false, false, true));
        assert!(!listed(&sym('a', "x"), false, false, false));
    }
}
