//! `cargo xtask symbolize <elf> <pc>…` (plan 09-18): the names of the
//! addresses a fault printed, read from an r9 program's own ELF.
//!
//! A shipped r9 program keeps its symbol table and carries no DWARF — the
//! owner's decision of 2026-12-06, and what the examples' profiles say
//! (`debug = 0`, `strip = "none"`).  So this reads `.symtab` and its string
//! table by hand: two fixed records and a linked pair of section headers
//! are all the format asks, and the kernel's own reader
//! (`port/src/elf.rs`) reads none of it — a process image needs no
//! symbols.  The names are demangled with `rustc-demangle`, the crate the
//! pinned toolchain's own `std` pins.
//!
//! What a symbol states: the bytes from its address to its address plus its
//! size.  An address inside no symbol's is named by nothing, and the report
//! says so — never the nearest symbol guessed at.  Symbols, not DWARF: a
//! function inlined into another is the other's name.

use std::{fs, io::Write, path::Path};

use crate::Result;

/// The ELF64 magic, as the kernel's reader has it.
const MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
/// `ELFCLASS64` and `ELFDATA2LSB`: the one kind of file r9 loads.
const CLASS_64: u8 = 2;
const DATA_LSB: u8 = 1;
/// A section header is 64 bytes; `SHT_SYMTAB` is a full symbol table.
const SHDR_SIZE: usize = 64;
const SHT_SYMTAB: u32 = 2;
/// An `Elf64_Sym` is 24 bytes; `STT_FUNC` a function; `STT_FILE` a source
/// file's name, which stands at no address (rustc leaves one per object
/// in the table, at address 0); `SHN_UNDEF` the index of a symbol defined
/// elsewhere, which a static link leaves none of but the first.
const SYM_SIZE: u64 = 24;
const STT_FUNC: u8 = 2;
const STT_FILE: u8 = 4;
const SHN_UNDEF: u16 = 0;

/// One defined symbol, as its entry states it.
#[derive(Debug)]
struct Symbol {
    addr: u64,
    size: u64,
    is_func: bool,
    name: String,
}

/// An r9 program's symbols: the defined entries of its ELF's `.symtab`.
#[derive(Debug)]
pub struct Symbols {
    syms: Vec<Symbol>,
}

/// `N` little-endian bytes at `at`, as a number.  Past the end of the
/// file is a file cut short, refused by name.
fn le<const N: usize>(bytes: &[u8], at: usize) -> Result<u64> {
    let mut raw = [0u8; N];
    raw.copy_from_slice(bytes.get(at..at + N).ok_or("symbolize: the file is cut short")?);
    let mut n = 0u64;
    for (i, byte) in raw.iter().enumerate() {
        n |= (*byte as u64) << (8 * i);
    }
    Ok(n)
}

/// The bytes of a section's data, and the string a table names at `at`.
fn section(elf: &[u8], shdr: usize) -> Result<&[u8]> {
    let (at, len) = (le::<8>(elf, shdr + 24)?, le::<8>(elf, shdr + 32)?);
    let at = usize::try_from(at).map_err(|_| "symbolize: a section lies outside memory")?;
    let len = usize::try_from(len).map_err(|_| "symbolize: a section lies outside memory")?;
    let end = at.checked_add(len).ok_or("symbolize: a section's end overflows")?;
    elf.get(at..end).ok_or_else(|| "symbolize: a section lies outside the file".into())
}

fn string_at(table: &[u8], at: usize) -> Result<String> {
    let from = table.get(at..).ok_or("symbolize: a string lies outside its table")?;
    let to = from.iter().position(|&b| b == 0).ok_or("symbolize: a string does not end")?;
    Ok(String::from_utf8_lossy(&from[..to]).into_owned())
}

impl Symbols {
    /// The symbols of a little-endian ELF64, read from its bytes.  What is
    /// not one is refused by name, as the kernel refuses what it does not
    /// load; a file with no symbol table is refused too — a stripped
    /// build has nothing to name an address with.
    pub fn read(elf: &[u8]) -> Result<Symbols> {
        if elf.get(..MAGIC.len()) != Some(&MAGIC) {
            return Err("symbolize: not an ELF".into());
        }
        if le::<1>(elf, 4)? != CLASS_64 as u64 {
            return Err("symbolize: not an ELF64".into());
        }
        if le::<1>(elf, 5)? != DATA_LSB as u64 {
            return Err("symbolize: not a little-endian ELF64".into());
        }
        let (shoff, shentsize, shnum) =
            (le::<8>(elf, 0x28)?, le::<2>(elf, 0x3a)?, le::<2>(elf, 0x3c)?);
        if shentsize != SHDR_SIZE as u64 {
            return Err(format!(
                "symbolize: a section header is {shentsize} bytes, not {SHDR_SIZE}"
            )
            .into());
        }
        let shoff = usize::try_from(shoff)
            .map_err(|_| "symbolize: the section headers lie outside memory")?;
        // The table that names the symbols, and the one that names their
        // names: `sh_link` of the first is the second's index.
        let mut symtab = None;
        for i in 0..shnum {
            let shdr = shoff + i as usize * SHDR_SIZE;
            if le::<4>(elf, shdr + 4)? == SHT_SYMTAB as u64 {
                symtab = Some((shdr, le::<4>(elf, shdr + 40)?));
                break;
            }
        }
        let Some((shdr, link)) = symtab else {
            return Err(
                "symbolize: the file has no symbol table (build it with `strip = \"none\"`)".into(),
            );
        };
        let entsize = le::<8>(elf, shdr + 56)?;
        if entsize != SYM_SIZE {
            return Err(format!(
                "symbolize: a symbol table entry is {entsize} bytes, not {SYM_SIZE}"
            )
            .into());
        }
        let strtab = section(elf, shoff + link as usize * SHDR_SIZE)?;
        let mut syms = Vec::new();
        for sym in section(elf, shdr)?.chunks_exact(SYM_SIZE as usize) {
            let ty = le::<1>(sym, 4)? as u8 & 0xf;
            if le::<2>(sym, 6)? == SHN_UNDEF as u64 || ty == STT_FILE {
                continue;
            }
            let name = string_at(strtab, le::<4>(sym, 0)? as usize)?;
            if name.is_empty() {
                continue;
            }
            syms.push(Symbol {
                addr: le::<8>(sym, 8)?,
                size: le::<8>(sym, 16)?,
                is_func: ty == STT_FUNC,
                name,
            });
        }
        if syms.is_empty() {
            return Err(
                "symbolize: the symbol table names nothing (build it with `strip = \"none\"`)"
                    .into(),
            );
        }
        Ok(Symbols { syms })
    }

    /// How many defined symbols the file holds — the report's first line
    /// says it, so a reader knows the table was read.
    #[allow(clippy::len_without_is_empty)] // the table is never empty: `read` refuses one that is
    pub fn len(&self) -> usize {
        self.syms.len()
    }

    /// The symbol `pc` is in: its name demangled, without its hash, and how
    /// far into the symbol `pc` is.  A symbol of no size names its address alone.  Where
    /// more than one covers `pc`, a function is preferred to anything
    /// else and the smaller to the larger — the innermost name.
    pub fn at(&self, pc: u64) -> Option<(String, u64)> {
        self.syms
            .iter()
            .filter_map(|sym| {
                Some((sym, pc.checked_sub(sym.addr).filter(|&off| off < sym.size.max(1))?))
            })
            .min_by_key(|(sym, _)| (!sym.is_func, sym.size))
            // Without the hashes — a legacy symbol's and a v0 crate's
            // disambiguator say which codegen unit and which build a name
            // came from, and neither helps to read a fault.
            .map(|(sym, off)| (format!("{:#}", rustc_demangle::demangle(&sym.name)), off))
    }
}

/// An address as the command line gives it: `0x…` in hexadecimal, with or
/// without the `pc=` the kernel prints a fault's in.  Anything else is
/// refused by name: a decimal number is an address in nobody's print, and
/// a guessed base is a wrong name.
pub fn parse_pc(word: &str) -> Result<u64> {
    let digits = word.strip_prefix("pc=").unwrap_or(word);
    let Some(hex) = digits
        .strip_prefix("0x")
        .filter(|hex| !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()))
    else {
        return Err(format!(
            "symbolize: `{word}` is not an address (0x…, as the kernel prints a fault's pc)"
        )
        .into());
    };
    u64::from_str_radix(hex, 16)
        .map_err(|_| format!("symbolize: `{word}` does not fit an address").into())
}

/// The report: the file's symbol count, then one line for each address —
/// the symbol's name and, where the address is past the symbol's first
/// byte, the offset into it as `name+0x…` (a Rust name may hold a ` + `
/// of its own, a trait object's); or that nothing names it.
/// An address nothing names is an answer, not an error; an address the
/// command line misstates is refused before a line is made.
pub fn report(elf: &Path, symbols: &Symbols, pcs: &[&str]) -> Result<String> {
    let pcs = pcs.iter().map(|word| parse_pc(word)).collect::<Result<Vec<_>>>()?;
    let mut text = format!("{}: {} symbols\n", elf.display(), symbols.len());
    for pc in pcs {
        let named = match symbols.at(pc) {
            Some((name, 0)) => name,
            Some((name, off)) => format!("{name}+{off:#x}"),
            None => "nothing names it".to_string(),
        };
        text.push_str(&format!("{pc:#x}  {named}\n"));
    }
    Ok(text)
}

/// The command: the program's ELF read, and its report printed.
pub fn run(elf: &Path, pcs: &[&str]) -> Result<()> {
    let bytes = fs::read(elf).map_err(|e| format!("{}: {e}", elf.display()))?;
    let symbols = Symbols::read(&bytes).map_err(|e| format!("{}: {e}", elf.display()))?;
    let mut out = std::io::stdout().lock();
    out.write_all(report(elf, &symbols, pcs)?.as_bytes())?;
    Ok(out.flush()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An ELF64 holding one section: a header, the section's data, and two
    /// section headers — the data's, and the null entry every table starts
    /// with.
    fn elf64(sh_type: u32, entsize: u64, data: &[u8], link: u32) -> Vec<u8> {
        let mut elf = vec![0u8; 64];
        elf[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', CLASS_64, DATA_LSB, 1]);
        elf[0x28..0x30].copy_from_slice(&(64 + data.len() as u64).to_le_bytes()); // e_shoff
        elf[0x3a..0x3c].copy_from_slice(&(SHDR_SIZE as u16).to_le_bytes());
        elf[0x3c..0x3e].copy_from_slice(&2u16.to_le_bytes());
        elf.extend_from_slice(data);
        let shdr = |ty: u32, at: u64, len: u64, link: u32, entsize: u64| {
            let mut h = [0u8; SHDR_SIZE];
            h[4..8].copy_from_slice(&ty.to_le_bytes());
            h[24..32].copy_from_slice(&at.to_le_bytes());
            h[32..40].copy_from_slice(&len.to_le_bytes());
            h[40..44].copy_from_slice(&link.to_le_bytes());
            h[56..64].copy_from_slice(&entsize.to_le_bytes());
            h
        };
        elf.extend_from_slice(&shdr(0, 0, 0, 0, 0));
        elf.extend_from_slice(&shdr(sh_type, 64, data.len() as u64, link, entsize));
        elf
    }

    /// A symbol table over one string table: `(name, type, address, size)`
    /// for each entry, the null entry first as the format has it.
    fn symbols(entries: &[(&str, u8, u64, u64)]) -> Vec<u8> {
        let mut strtab = vec![0u8];
        let mut table = vec![0u8; SYM_SIZE as usize];
        for (name, ty, addr, size) in entries {
            let mut sym = [0u8; SYM_SIZE as usize];
            sym[0..4].copy_from_slice(&(strtab.len() as u32).to_le_bytes());
            sym[4] = (1 << 4) | ty; // a global binding, and the type
            sym[6..8].copy_from_slice(&1u16.to_le_bytes());
            sym[8..16].copy_from_slice(&addr.to_le_bytes());
            sym[16..24].copy_from_slice(&size.to_le_bytes());
            table.extend_from_slice(&sym);
            strtab.extend_from_slice(name.as_bytes());
            strtab.push(0);
        }
        let mut elf = elf64(SHT_SYMTAB, SYM_SIZE, &table, 2);
        // A third section header, the string table's, and its data.
        elf[0x3c..0x3e].copy_from_slice(&3u16.to_le_bytes());
        let at = elf.len() as u64 + SHDR_SIZE as u64;
        let mut h = [0u8; SHDR_SIZE];
        h[24..32].copy_from_slice(&at.to_le_bytes());
        h[32..40].copy_from_slice(&(strtab.len() as u64).to_le_bytes());
        elf.extend_from_slice(&h);
        elf.extend_from_slice(&strtab);
        elf
    }

    /// A file of a shape the format refuses, for the refusal pins: the
    /// class, the byte order and the magic are where the reader reads them.
    fn malformed(at: usize, byte: u8) -> Vec<u8> {
        let mut elf = symbols(&[("main", STT_FUNC, 0x200000, 0x10)]);
        elf[at] = byte;
        elf
    }

    /// A symbol states the bytes from its address to its address plus its
    /// size: the first byte, a byte inside and the last are its; the byte
    /// after the end is nobody's; a symbol of no size names its address
    /// alone.  A source file's name stands at no address, wherever it is.
    #[test]
    fn a_symbol_names_the_bytes_of_its_size_and_a_sizeless_one_its_address_alone() {
        let elf = symbols(&[
            ("main", STT_FUNC, 0x200000, 0x10),
            ("_start", 0, 0x300000, 0),
            ("TABLE", 1, 0x400000, 8),
            ("03cjt056rylwtvutqsj2cjnyj", STT_FILE, 0, 0),
        ]);
        let syms = Symbols::read(&elf).expect("the table reads");
        assert_eq!(syms.len(), 3);
        assert_eq!(syms.at(0), None, "the file's name names no address");
        assert_eq!(syms.at(0x200000), Some(("main".to_string(), 0)));
        assert_eq!(syms.at(0x20000f), Some(("main".to_string(), 0xf)));
        assert_eq!(syms.at(0x200010), None, "the byte after the end");
        assert_eq!(syms.at(0x1fffff), None, "the byte before the start");
        assert_eq!(syms.at(0x300000), Some(("_start".to_string(), 0)));
        assert_eq!(syms.at(0x300001), None, "a sizeless symbol covers one address");
        assert_eq!(syms.at(0x400004), Some(("TABLE".to_string(), 4)));
        assert_eq!(syms.at(0x500000), None);
    }

    /// Rust's two manglings come out as Rust prints the names — the v0 one
    /// as the pinned rustc mangles `std::process::id` in a linked program —
    /// and a name that is not mangled, the C `main` rustc generates, stays
    /// as it is.
    #[test]
    fn rusts_names_are_demangled_and_an_unmangled_one_stays() {
        let elf = symbols(&[
            ("_ZN6rhello4main17h0123456789abcdefE", STT_FUNC, 0x200000, 0x10),
            ("_RNvNtCs8g7f7CiiBEX_3std7process2id", STT_FUNC, 0x200100, 0x10),
            ("main", STT_FUNC, 0x200200, 0x10),
        ]);
        let syms = Symbols::read(&elf).expect("the table reads");
        assert_eq!(syms.at(0x200004), Some(("rhello::main".to_string(), 4)));
        assert_eq!(syms.at(0x200104), Some(("std::process::id".to_string(), 4)));
        assert_eq!(syms.at(0x200204), Some(("main".to_string(), 4)));
    }

    /// Where more than one symbol covers an address, a function is the
    /// name whatever else covers it, and the smaller of two the inner name.
    #[test]
    fn a_function_wins_over_a_label_and_the_smaller_over_the_larger() {
        let elf = symbols(&[
            ("OUTER", STT_FUNC, 0x200000, 0x100),
            ("label", 0, 0x200040, 0x10),
            ("INNER", STT_FUNC, 0x200040, 0x10),
            ("STATIC", 1, 0x200040, 0x10),
        ]);
        let syms = Symbols::read(&elf).expect("the table reads");
        assert_eq!(syms.at(0x200044), Some(("INNER".to_string(), 4)));
        assert_eq!(syms.at(0x200010), Some(("OUTER".to_string(), 0x10)));
        // A label alone covers this address where the function does too:
        // the function is still the name.
        let elf = symbols(&[("OUTER", STT_FUNC, 0x200000, 0x100), ("label", 0, 0x200040, 0x10)]);
        let syms = Symbols::read(&elf).expect("the table reads");
        assert_eq!(syms.at(0x200044), Some(("OUTER".to_string(), 0x44)));
    }

    /// What is not a little-endian ELF64 with a symbol table is refused by
    /// name, before any address is read.
    #[test]
    fn refusals_are_by_name() {
        let err = |elf: &[u8]| Symbols::read(elf).unwrap_err().to_string();
        assert_eq!(err(&malformed(0, b'X')), "symbolize: not an ELF");
        assert_eq!(err(&malformed(4, 1)), "symbolize: not an ELF64");
        assert_eq!(err(&malformed(5, 2)), "symbolize: not a little-endian ELF64");
        assert_eq!(err(&[]), "symbolize: not an ELF");
        assert_eq!(err(&[0x7f, b'E', b'L', b'F']), "symbolize: the file is cut short");
        assert_eq!(err(&symbols(&[])[..0x28]), "symbolize: the file is cut short");
        assert_eq!(err(&malformed(0x3a, 0)), "symbolize: a section header is 0 bytes, not 64");
        let no_table = elf64(1, 0, &[0u8; 16], 0); // a PROGBITS section alone
        assert_eq!(
            err(&no_table),
            "symbolize: the file has no symbol table (build it with `strip = \"none\"`)"
        );
        assert_eq!(
            err(&elf64(SHT_SYMTAB, 16, &[0u8; 32], 2)),
            "symbolize: a symbol table entry is 16 bytes, not 24"
        );
        // A table with no symbol in it: the null entry alone.
        assert_eq!(
            err(&symbols(&[])),
            "symbolize: the symbol table names nothing (build it with `strip = \"none\"`)"
        );
        // A string table the file does not hold: the linked section is the
        // null entry, whose data is empty, and the first name is past it.
        assert_eq!(
            err(&elf64(
                SHT_SYMTAB,
                SYM_SIZE,
                &symbols(&[("main", STT_FUNC, 0, 1)])[64..64 + 48],
                0
            )),
            "symbolize: a string lies outside its table"
        );
    }

    /// An address is `0x…` in hexadecimal, with the kernel's `pc=` allowed
    /// in front; a bare number, an empty pair of digits, a decimal and
    /// anything else are refused by name, and so is one past 64 bits.
    #[test]
    fn an_address_is_hexadecimal_and_may_carry_the_kernels_pc() {
        assert_eq!(parse_pc("0x200abc").unwrap(), 0x200abc);
        assert_eq!(parse_pc("pc=0x200abc").unwrap(), 0x200abc);
        assert_eq!(parse_pc("0x0").unwrap(), 0);
        assert_eq!(parse_pc("0xFFFFFFFFFFFFFFFF").unwrap(), u64::MAX);
        for word in [
            "200abc",
            "0x",
            "pc=",
            "pc=0x",
            "2097468",
            "0x200abg",
            "",
            "-0x1",
            "0x1_0000_0000_0000_0000",
        ] {
            let err = parse_pc(word).unwrap_err().to_string();
            assert!(err.starts_with("symbolize: `"), "{word}: {err}");
        }
    }

    /// The report names each address with its offset into the symbol, says
    /// so where nothing does, and counts the table it read in its first
    /// line; an address it cannot read refuses the whole report before a
    /// line is made.
    #[test]
    fn the_report_names_each_address_or_says_that_nothing_does() {
        let elf = symbols(&[
            ("main", STT_FUNC, 0x200000, 0x10),
            ("_ZN6rhello4main17h0123456789abcdefE", STT_FUNC, 0x200100, 0x10),
        ]);
        let syms = Symbols::read(&elf).expect("the table reads");
        assert_eq!(
            report(
                Path::new("/w/target/std/x86_64/rhello.elf"),
                &syms,
                &["0x200000", "0x200004", "0x200108", "0x300000"]
            )
            .unwrap(),
            "/w/target/std/x86_64/rhello.elf: 2 symbols\n\
             0x200000  main\n\
             0x200004  main+0x4\n\
             0x200108  rhello::main+0x8\n\
             0x300000  nothing names it\n"
        );
        let err = report(Path::new("prog.elf"), &syms, &["0x200004", "two hundred"])
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            "symbolize: `two hundred` is not an address (0x…, as the kernel prints a fault's pc)"
        );
    }

    /// A file that is not there, or not an ELF with symbols, is named with
    /// what is wrong with it.
    #[test]
    fn a_file_that_is_not_a_programs_elf_is_named_with_what_is_wrong() {
        let dir = std::env::temp_dir().join(format!("r9-symbolize-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("absent.elf");
        assert!(
            super::run(&missing, &["0x0"])
                .unwrap_err()
                .to_string()
                .starts_with(&format!("{}: ", missing.display()))
        );
        let bare = dir.join("bare.elf");
        std::fs::write(&bare, b"not an elf at all").unwrap();
        assert_eq!(
            super::run(&bare, &["0x0"]).unwrap_err().to_string(),
            format!("{}: symbolize: not an ELF", bare.display())
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
