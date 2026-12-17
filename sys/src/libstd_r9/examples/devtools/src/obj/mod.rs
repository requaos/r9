//! Object files: ELF32/ELF64 and classic Plan 9 `a.out` behind one view
//! of symbols and sizes.

pub mod aout;
pub mod ar;
pub mod elf;
pub mod nm;
pub mod obj6;
pub mod obj7;
pub mod p9obj;
pub mod size;
pub mod strip;

use std::fmt;

/// One symbol as `nm`, `size` and the symbolic debuggers see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub value: u64,
    pub size: u64,
    /// The letter `nm` prints: `T`, `D`, `B`, `R`, `U`, `A` — lower case
    /// for a local, upper for a global.
    pub kind: char,
    pub global: bool,
}

impl Symbol {
    pub fn letter(&self) -> char {
        self.kind
    }
}

/// The segment sizes `size` prints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sizes {
    pub text: u64,
    pub data: u64,
    pub bss: u64,
}

impl Sizes {
    pub fn total(&self) -> u64 {
        self.text + self.data + self.bss
    }
}

/// What a binary is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Elf32,
    Elf64,
    Aout,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Elf32 => "ELF32",
            Format::Elf64 => "ELF64",
            Format::Aout => "Plan 9 a.out",
        }
    }
}

/// An object file parsed well enough by every tool.
#[derive(Clone, Debug)]
pub enum Object {
    Elf(elf::Elf),
    Aout(aout::Aout),
}

impl Object {
    /// Parse from bytes: the first four bytes decide.
    pub fn parse(bytes: &[u8]) -> Result<Object, String> {
        if bytes.len() >= 4 && bytes[..4] == elf::MAGIC {
            Ok(Object::Elf(elf::Elf::parse(bytes)?))
        } else if aout::is_aout(bytes) {
            Ok(Object::Aout(aout::Aout::parse(bytes)?))
        } else {
            Err("not an ELF or Plan 9 a.out".to_string())
        }
    }

    pub fn format(&self) -> Format {
        match self {
            Object::Elf(e) if e.is_64 => Format::Elf64,
            Object::Elf(_) => Format::Elf32,
            Object::Aout(_) => Format::Aout,
        }
    }

    pub fn symbols(&self) -> Vec<Symbol> {
        match self {
            Object::Elf(e) => e.symbols(),
            Object::Aout(a) => a.symbols(),
        }
    }

    pub fn sizes(&self) -> Sizes {
        match self {
            Object::Elf(e) => e.sizes(),
            Object::Aout(a) => a.sizes(),
        }
    }

    pub fn entry(&self) -> u64 {
        match self {
            Object::Elf(e) => e.entry,
            Object::Aout(a) => a.entry,
        }
    }

    /// A stripped image: no symbol table, same loadable bytes.
    pub fn stripped(&self) -> Result<Vec<u8>, String> {
        match self {
            Object::Elf(e) => e.stripped(),
            Object::Aout(a) => a.stripped(),
        }
    }

    pub fn is_stripped(&self) -> bool {
        self.symbols().is_empty()
    }

    /// The symbol whose address range holds `addr`, if any: the
    /// innermost function or object.
    pub fn symbol_at(&self, addr: u64) -> Option<Symbol> {
        let mut best: Option<Symbol> = None;
        for sym in self.symbols() {
            if sym.value == 0 || sym.kind == 'U' {
                continue;
            }
            let end = if sym.size != 0 { sym.value + sym.size } else { u64::MAX };
            if addr >= sym.value && addr < end {
                let better = match &best {
                    None => true,
                    Some(b) => sym.value >= b.value && sym.size != 0,
                };
                if better {
                    best = Some(sym);
                }
            }
        }
        best
    }
}

impl fmt::Display for Object {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.format().name())
    }
}

/// Format an address the way Plan 9 tools do.
pub fn addr(value: u64) -> String {
    format!("{value:x}")
}
