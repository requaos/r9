//! The amd64 `6c` object record stream, as `sys/src/libmach/6obj.c` reads
//! it with `6c/6.out.h`'s encodings.

use crate::obj::p9obj::{Cursor, Linkage, Prog, Table};

const ANAME: u16 = 132;
const ASIGNAME: u16 = 338;
const ATEXT: u16 = 226;
const AGLOBL: u16 = 54;

const D_AUTO: u8 = 115;
const D_PARAM: u8 = 116;
const D_FILE: u8 = 121;
const LINKAGE: Linkage = Linkage { external: 113, static_: 114, auto: D_AUTO, param: D_PARAM };

const T_TYPE: u8 = 1 << 0;
const T_INDEX: u8 = 1 << 1;
const T_OFFSET: u8 = 1 << 2;
const T_FCONST: u8 = 1 << 3;
const T_SYM: u8 = 1 << 4;
const T_SCONST: u8 = 1 << 5;
const T_64: u8 = 1 << 6;
const NSNAME: usize = 8;

/// `_is6`: the stream opens with the `ANAME` of a file name.
pub fn is_object(bytes: &[u8]) -> bool {
    bytes.len() >= 5
        && u16::from_le_bytes([bytes[0], bytes[1]]) == ANAME
        && bytes[2] == D_FILE
        && bytes[3] == 1
        && bytes[4] == b'<'
}

/// `_read6`: the next record, or `None` at the end of the stream.
pub fn read(cursor: &mut Cursor, table: &mut Table) -> Result<Option<Prog>, String> {
    let Some(op) = cursor.op() else {
        return Ok(None);
    };
    if op == ANAME || op == ASIGNAME {
        return cursor.name(op == ASIGNAME, &LINKAGE).map(Some);
    }
    cursor.skip(4)?;
    let (flags, sym) = addr(cursor, table)?;
    addr(cursor, table)?;
    if flags & T_SYM == 0 {
        return Ok(Some(Prog::None));
    }
    Ok(Some(match op {
        ATEXT => Prog::Text { sym },
        AGLOBL => Prog::Data { sym },
        _ => Prog::None,
    }))
}

/// One operand: its flags and the symbol it names (-1 for none).
fn addr(cursor: &mut Cursor, table: &mut Table) -> Result<(u8, i8), String> {
    let flags = cursor.byte()?;
    if flags & T_INDEX != 0 {
        cursor.skip(2)?;
    }
    let mut off: i64 = 0;
    if flags & T_OFFSET != 0 {
        off = i64::from(cursor.le32()? as i32);
        if flags & T_64 != 0 {
            off = (i64::from(cursor.le32()?) << 32) | (off & 0xffff_ffff);
        }
    }
    let sym = if flags & T_SYM != 0 { cursor.byte()? as i8 } else { -1 };
    if flags & T_FCONST != 0 {
        cursor.skip(8)?;
    } else if flags & T_SCONST != 0 {
        cursor.skip(NSNAME)?;
    }
    if flags & T_TYPE != 0 {
        let kind = cursor.byte()?;
        if sym > 0 && (kind == D_PARAM || kind == D_AUTO) {
            table.offset(sym, off.unsigned_abs());
        }
    }
    Ok((flags, sym))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::obj::p9obj::{self, Arch};

    /// The tier-1 sweep's committed `nm-input.6`: `6c`'s object for
    /// `build/x86_64/hello.c`.
    fn nm_input() -> Option<Vec<u8>> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../../xtask/fixtures/root/build/x86_64/nm-input.6");
        std::fs::read(path).ok()
    }

    fn named(bytes: &[u8]) -> Vec<(String, char, u64)> {
        let mut out: Vec<_> = p9obj::symbols(Arch::Amd64, bytes)
            .unwrap()
            .into_iter()
            .map(|s| (s.name, s.kind, s.value))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    #[test]
    fn the_compilers_object_names_main_and_its_callees() {
        let Some(bytes) = nm_input() else {
            eprintln!("nm-input.6 absent; skipped");
            return;
        };
        assert_eq!(Arch::detect(&bytes), Some(Arch::Amd64));
        let symbols: Vec<_> = named(&bytes).into_iter().filter(|s| s.1 != '?').collect();
        assert_eq!(
            symbols,
            [
                (".string".into(), 'd', 0),
                ("exits".into(), 'U', 0),
                ("main".into(), 'T', 0),
                ("print".into(), 'U', 0),
            ]
        );
        assert!(named(&bytes).iter().any(|s| s.0 == "<hello.c" && s.1 == '?'));
    }

    #[test]
    fn a_truncated_object_is_reported() {
        let Some(bytes) = nm_input() else {
            eprintln!("nm-input.6 absent; skipped");
            return;
        };
        for cut in [3, 6, 12, 40, 0x150] {
            assert!(p9obj::symbols(Arch::Amd64, &bytes[..cut]).is_err(), "cut {cut}");
        }
        assert!(p9obj::symbols(Arch::Amd64, &bytes[..1]).unwrap().is_empty());
    }

    fn record(op: u16, operands: &[&[u8]]) -> Vec<u8> {
        let mut out = op.to_le_bytes().to_vec();
        out.extend([0; 4]);
        for operand in operands {
            out.extend(*operand);
        }
        out
    }

    #[test]
    fn operands_skip_index_offset_constants_and_take_local_offsets() {
        let mut bytes = vec![0x84, 0, D_FILE, 1, b'<', b'f', 0];
        bytes.extend([0x84, 0, D_AUTO, 2, b'x', 0]);
        bytes.extend([0x84, 0, 113, 3, b'v', 0]);
        // MOVQ x+-24(SP)(index), f: index, 64-bit offset, sym, type; then an fconst.
        let from = [
            T_INDEX | T_OFFSET | T_64 | T_SYM | T_TYPE,
            9,
            9,
            0xe8,
            0xff,
            0xff,
            0xff,
            0xff,
            0xff,
            0xff,
            0xff,
            2,
            D_AUTO,
        ];
        let to = [T_FCONST, 1, 2, 3, 4, 5, 6, 7, 8];
        bytes.extend(record(0x10, &[&from, &to]));
        let sconst = [T_SCONST | T_TYPE, b's', b't', b'r', 0, 0, 0, 0, 0, 119];
        bytes.extend(record(AGLOBL, &[&[T_SYM | T_TYPE, 3, 113], &sconst]));
        assert_eq!(
            named(&bytes),
            [("<f".into(), '?', 0), ("v".into(), 'D', 0), ("x".into(), 'a', 24),]
        );
    }

    #[test]
    fn a_text_record_without_a_symbol_is_ignored() {
        let mut bytes = vec![0x84, 0, D_FILE, 1, b'<', b'f', 0];
        bytes.extend([0x84, 0, 113, 2, b'g', 0]);
        bytes.extend(record(ATEXT, &[&[0], &[0]]));
        assert_eq!(named(&bytes), [("<f".into(), '?', 0), ("g".into(), 'U', 0)]);
    }
}
