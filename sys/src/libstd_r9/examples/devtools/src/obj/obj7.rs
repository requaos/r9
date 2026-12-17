//! The arm64 `7c` object record stream, as `sys/src/libmach/7obj.c` reads
//! it with `7c/7.out.h`'s encodings.

use crate::obj::p9obj::{Cursor, Linkage, Prog, Table};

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
const D_SPR: u8 = 0x12;
const D_FILE: u8 = 0x13;
const D_SHIFT: u8 = 0x16;
const D_EXTREG: u8 = 0x1b;
const D_ROFF: u8 = 0x1c;
const NSNAME: usize = 8;
const LINKAGE: Linkage =
    Linkage { external: D_EXTERN, static_: D_STATIC, auto: D_AUTO, param: D_PARAM };

/// `_is7`: the stream opens with the `ANAME` of a file name.
pub fn is_object(bytes: &[u8]) -> bool {
    bytes.len() >= 5
        && u16::from_le_bytes([bytes[0], bytes[1]]) == ANAME
        && bytes[2] == D_FILE
        && bytes[3] == 1
        && bytes[4] == b'<'
}

/// `_read7`: the next record, or `None` at the end of the stream.
pub fn read(cursor: &mut Cursor, table: &mut Table) -> Result<Option<Prog>, String> {
    let op = cursor.op().unwrap_or(0xffff);
    if op == 0 || op >= ALAST {
        return Ok(None);
    }
    if op == ANAME || op == ASIGNAME {
        return cursor.name(op == ASIGNAME, &LINKAGE).map(Some);
    }
    let flag = cursor.byte()?;
    cursor.skip(4)?;
    let target = addr(cursor, table)?;
    if flag & 0x40 != 0 {
        addr(cursor, table)?;
    }
    addr(cursor, table)?;
    if target.kind != D_OREG || (target.name != D_STATIC && target.name != D_EXTERN) {
        return Ok(Some(Prog::None));
    }
    Ok(Some(match op {
        ATEXT => Prog::Text { sym: target.sym },
        AGLOBL => Prog::Data { sym: target.sym },
        _ => Prog::None,
    }))
}

struct Addr {
    kind: u8,
    sym: i8,
    name: u8,
}

fn addr(cursor: &mut Cursor, table: &mut Table) -> Result<Addr, String> {
    let kind = cursor.byte()?;
    cursor.skip(1)?;
    let sym = cursor.byte()? as i8;
    let name = cursor.byte()?;
    match kind {
        D_OREG | D_XPRE | D_XPOST | D_CONST | D_BRANCH | D_SHIFT | D_EXTREG | D_ROFF | D_SPR => {
            let off = u64::from((cursor.le32()? as i32).unsigned_abs());
            if sym != 0 && (name == D_PARAM || name == D_AUTO) {
                table.offset(sym, off);
            }
        }
        D_DCONST | D_FCONST => cursor.skip(8)?,
        D_SCONST => cursor.skip(NSNAME)?,
        _ => {}
    }
    Ok(Addr { kind, sym, name })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::obj::p9obj::{self, Arch};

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
        assert_eq!(Arch::detect(&bytes), Some(Arch::Arm64));
        let symbols = p9obj::symbols(Arch::Arm64, &bytes).unwrap();
        let main = symbols.iter().find(|s| s.name == "main").expect("main");
        assert_eq!(main.kind, 'T');
        let string = symbols.iter().find(|s| s.name == ".string").expect(".string");
        assert_eq!(string.kind, 'd');
    }

    #[test]
    fn a_truncated_object_is_reported() {
        let Some(bytes) = nm_input() else {
            eprintln!("a_truncated_object_is_reported: nm-input.7 absent; skipped");
            return;
        };
        for cut in [3, 6, 12, 40] {
            let _ = p9obj::symbols(Arch::Arm64, &bytes[..cut]);
        }
        assert!(p9obj::symbols(Arch::Arm64, &bytes[..3]).is_err());
    }

    #[test]
    fn shifted_and_extended_operands_carry_an_offset() {
        let mut bytes = vec![0x39, 0x01, D_FILE, 1, b'<', b'f', 0];
        bytes.extend([0x39, 0x01, D_EXTERN, 2, b'g', 0]);
        for kind in [D_SHIFT, D_EXTREG, D_ROFF] {
            bytes.extend([0x01, 0x00, 0, 0, 0, 0, 0]);
            bytes.extend([kind, 0, 0, 0, 1, 2, 3, 4]);
            bytes.extend([0x0e, 0, 0, 0]);
        }
        bytes.extend([0x35, 0x01, 0, 0, 0, 0, 0]);
        bytes.extend([D_OREG, 0, 2, D_EXTERN, 0, 0, 0, 0]);
        bytes.extend([D_CONST, 0, 0, 0, 0, 0, 0, 0]);
        let symbols = p9obj::symbols(Arch::Arm64, &bytes).unwrap();
        let g = symbols.iter().find(|s| s.name == "g").unwrap();
        assert_eq!(g.kind, 'T');
    }
}
