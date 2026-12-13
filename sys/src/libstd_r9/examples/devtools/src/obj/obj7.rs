//! Plan 9 *object* files: the `7c` record stream (`ANAME`, `ATEXT`,
//! `AGLOBL`), which is what the compiler's `.7` output is — as opposed to
//! the `Exec`-headed executable [`aout`](super::aout) reads.
//!
//! Only the symbol-bearing records are decoded: an `ANAME` names a symbol
//! and its linkage, and the `ATEXT`/`AGLOBL` that refer to it give it its
//! letter and value.  The encodings are those of `sys/src/cmd/7c/7.out.h`
//! and `sys/src/libmach/7obj.c`.

use crate::obj::Symbol;

const ANAME: u16 = 0x0139;
const ASIGNAME: u16 = 0x0140;
const ATEXT: u16 = 0x0135;
const AGLOBL: u16 = 0x0137;
const ALAST: u16 = 0x0178;

const D_EXTERN: u8 = 0x02;
const D_STATIC: u8 = 0x03;
const D_AUTO: u8 = 0x04;
const D_PARAM: u8 = 0x05;
const D_BRANCH: u8 = 0x06;
const D_OREG: u8 = 0x07;
const D_XPRE: u8 = 0x08;
const D_XPOST: u8 = 0x09;
const D_CONST: u8 = 0x0a;
const D_DCONST: u8 = 0x0b;
const D_FCONST: u8 = 0x0c;
const D_SCONST: u8 = 0x0d;
const D_REG: u8 = 0x0e;
const D_SP: u8 = 0x0f;
const D_FREG: u8 = 0x10;
const D_VREG: u8 = 0x11;
const D_SPR: u8 = 0x12;
const D_FILE: u8 = 0x13;
const D_COND: u8 = 0x20;
const NSNAME: usize = 8;

/// Whether the bytes open with the arm64 object stream's first record: an
/// `ANAME` of a file name.
pub fn is_object(bytes: &[u8]) -> bool {
    bytes.len() >= 5
        && u16::from_le_bytes([bytes[0], bytes[1]]) == ANAME
        && bytes[2] == D_FILE
        && bytes[4] == b'<'
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn byte(&mut self) -> Option<u8> {
        let value = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(value)
    }

    fn le16(&mut self) -> Option<u16> {
        Some(u16::from(self.byte()?) | u16::from(self.byte()?) << 8)
    }

    fn le32(&mut self) -> Option<u32> {
        let mut value = 0u32;
        for shift in [0, 8, 16, 24] {
            value |= u32::from(self.byte()?) << shift;
        }
        Some(value)
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        self.at = self.at.checked_add(count)?;
        (self.at <= self.bytes.len()).then_some(())
    }

    fn cstring(&mut self) -> Option<String> {
        let start = self.at;
        while *self.bytes.get(self.at)? != 0 {
            self.at += 1;
        }
        let text = String::from_utf8_lossy(&self.bytes[start..self.at]).into_owned();
        self.at += 1;
        Some(text)
    }
}

/// One operand: its addressing type and the symbol it names.
struct Addr {
    kind: u8,
    sym: u8,
    name: u8,
    offset: u64,
}

fn addr(cursor: &mut Cursor) -> Option<Addr> {
    let kind = cursor.byte()?;
    cursor.skip(1)?;
    let sym = cursor.byte()?;
    let name = cursor.byte()?;
    let offset = match kind {
        D_OREG | D_XPRE | D_XPOST | D_CONST | D_BRANCH | D_SPR => {
            let raw = cursor.le32()? as i32;
            u64::from(raw.unsigned_abs())
        }
        D_DCONST | D_FCONST => {
            cursor.skip(8)?;
            0
        }
        D_SCONST => {
            cursor.skip(NSNAME)?;
            0
        }
        D_REG | D_SP | D_FREG | D_VREG | D_COND => 0,
        _ => 0,
    };
    Some(Addr { kind, sym, name, offset })
}

/// The symbol `nm` prints for a linkage: `U` for extern, `b` for static,
/// `a`/`p` for an auto or a parameter.
fn letter(linkage: u8) -> char {
    match linkage {
        D_EXTERN => 'U',
        D_STATIC => 'b',
        D_AUTO => 'a',
        D_PARAM => 'p',
        _ => '?',
    }
}

/// The object's symbols: its `ANAME`s, each upgraded to `T` or `D` by the
/// `ATEXT`/`AGLOBL` that refers to it, with that record's offset as value.
/// File-name records carry no symbol and are left out, as the donor does.
pub fn symbols(bytes: &[u8]) -> Result<Vec<Symbol>, String> {
    let mut cursor = Cursor { bytes, at: 0 };
    let mut symbols: Vec<Symbol> = Vec::new();
    let mut index_of: Vec<(u8, usize)> = Vec::new();
    while let Some(op) = cursor.le16() {
        if op == 0 || op >= ALAST {
            break;
        }
        match op {
            ANAME | ASIGNAME => {
                if op == ASIGNAME {
                    cursor.skip(4).ok_or_else(short)?;
                }
                let linkage = cursor.byte().ok_or_else(short)?;
                let sym = cursor.byte().ok_or_else(short)?;
                let name = cursor.cstring().ok_or_else(short)?;
                if matches!(linkage, D_EXTERN | D_STATIC | D_AUTO | D_PARAM) {
                    symbols.push(Symbol {
                        name,
                        value: 0,
                        size: 0,
                        kind: letter(linkage),
                        global: linkage == D_EXTERN,
                    });
                    index_of.push((sym, symbols.len() - 1));
                }
            }
            ATEXT | AGLOBL => {
                let flag = cursor.byte().ok_or_else(short)?;
                cursor.skip(4).ok_or_else(short)?;
                let target = addr(&mut cursor).ok_or_else(short)?;
                if flag & 0x40 != 0 {
                    addr(&mut cursor).ok_or_else(short)?;
                }
                addr(&mut cursor).ok_or_else(short)?;
                if target.kind == D_OREG && matches!(target.name, D_STATIC | D_EXTERN) {
                    let kind = if op == ATEXT { 'T' } else { 'D' };
                    if let Some((_, at)) = index_of.iter().find(|(sym, _)| *sym == target.sym) {
                        if let Some(symbol) = symbols.get_mut(*at) {
                            symbol.kind = kind;
                            symbol.value = target.offset;
                        }
                    }
                }
            }
            // Every other record is an instruction: `AHISTORY` and the
            // opcodes' own operands.  The donor walks them the same way
            // and only ever reads the ANAME and ATEXT/AGLOBL ones.
            _ => {
                let flag = cursor.byte().ok_or_else(short)?;
                cursor.skip(4).ok_or_else(short)?;
                addr(&mut cursor).ok_or_else(short)?;
                if flag & 0x40 != 0 {
                    addr(&mut cursor).ok_or_else(short)?;
                }
                addr(&mut cursor).ok_or_else(short)?;
            }
        }
    }
    Ok(symbols)
}

fn short() -> String {
    "short Plan 9 object".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tier-1 sweep's committed `nm-input.7`: `7c`'s object for
    /// `build/aarch64/hello.c`, whose `main` must be named.
    fn nm_input() -> Option<Vec<u8>> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../../xtask/fixtures/root/build/aarch64/nm-input.7");
        std::fs::read(path).ok()
    }

    #[test]
    fn the_compilers_object_names_main() {
        let Some(bytes) = nm_input() else {
            eprintln!("the_compilers_object_names_main: nm-input.7 absent; skipped");
            return;
        };
        assert!(is_object(&bytes));
        let symbols = symbols(&bytes).unwrap();
        let main = symbols.iter().find(|s| s.name == "main").expect("main");
        assert_eq!(main.kind, 'T');
        assert!(symbols.iter().any(|s| s.name == ".string"));
    }

    #[test]
    fn a_truncated_object_is_reported() {
        let Some(bytes) = nm_input() else {
            eprintln!("a_truncated_object_is_reported: nm-input.7 absent; skipped");
            return;
        };
        for cut in [3, 6, 12, 40] {
            let _ = symbols(&bytes[..cut]);
        }
        assert!(symbols(&bytes[..3]).is_err());
    }
}
