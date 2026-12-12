//! Static ELF64 conformance for r9's kernel loader (STD-K06).
//!
//! The rules are `port/src/elf.rs` and `port/src/image.rs` read back as a
//! separate checker: a little-endian ELF64 `ET_EXEC` for x86_64 or aarch64,
//! no interpreter, dynamic section or TLS, and one permission per load.
//! It reads no relocations and executes nothing.
#![forbid(unsafe_code)]

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

const EHDR_SIZE: usize = 64;
const PHDR_SIZE: usize = 56;
const SHDR_SIZE: usize = 64;
const MAX_PHDRS: usize = 64;
const MAX_LOADS: usize = 16;
const PAGE: u64 = 4096;
const PRIVATE_KEY_LIMIT: u64 = 1 << 44;

const ET_EXEC: u16 = 2;
const EM_X86_64: u16 = 62;
const EM_AARCH64: u16 = 183;

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_TLS: u32 = 7;

const PF_X: u32 = 1;
const PF_W: u32 = 2;

const SHT_SYMTAB: u32 = 2;
const SHT_STRTAB: u32 = 3;
const SHT_DYNSYM: u32 = 11;

/// Marker symbols that identify a binary linked with `vendor/apex/`.  The
/// `r9_*` wrappers are APEX's generated r9 seam; classic APE has no r9 seam.
pub const APEX_MARKERS: &[&str] = &["r9_bind", "r9_seek", "r9_segattach"];

/// Marker symbols that identify a binary linked with classic Harvey APE.
/// `_main` is the startup symbol the Plan 9 loader asks every APE binary for.
pub const APE_MARKERS: &[&str] = &["_main", "_argc", "_argv", "_envp", "_systrap"];

/// One thing a check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    pub rule: &'static str,
    pub message: String,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let severity = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, "{severity}[{}]: {}", self.rule, self.message)
    }
}

/// How strongly a finding counts against a binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// The machine an ELF64 was linked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Machine {
    X86_64,
    Aarch64,
}

impl Machine {
    pub const fn name(self) -> &'static str {
        match self {
            Machine::X86_64 => "x86_64",
            Machine::Aarch64 => "aarch64",
        }
    }

    /// The machine code in `e_machine`.
    pub const fn code(self) -> u16 {
        match self {
            Machine::X86_64 => EM_X86_64,
            Machine::Aarch64 => EM_AARCH64,
        }
    }

    /// `USTACKTOP - USTKSIZE`, the first address no load may reach.
    pub const fn ustop(self) -> u64 {
        match self {
            Machine::X86_64 => 0x0000_7fff_feff_f000,
            Machine::Aarch64 => 0x0000_7fff_ff00_0000,
        }
    }
}

/// What a check learned about one binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub machine: Option<Machine>,
    pub entry: Option<u64>,
    pub loads: usize,
    pub findings: Vec<Finding>,
}

impl Report {
    pub fn is_ok(&self) -> bool {
        self.error_count() == 0
    }

    pub fn has_warnings(&self) -> bool {
        self.warning_count() != 0
    }

    pub fn error_count(&self) -> usize {
        self.findings.iter().filter(|finding| finding.severity == Severity::Error).count()
    }

    pub fn warning_count(&self) -> usize {
        self.findings.iter().filter(|finding| finding.severity == Severity::Warning).count()
    }

    pub fn has_rule(&self, rule: &str) -> bool {
        self.findings.iter().any(|finding| finding.rule == rule)
    }

    pub fn errors(&self) -> impl Iterator<Item = &Finding> {
        self.findings.iter().filter(|finding| finding.severity == Severity::Error)
    }

    pub fn warnings(&self) -> impl Iterator<Item = &Finding> {
        self.findings.iter().filter(|finding| finding.severity == Severity::Warning)
    }
}

/// Read and check one ELF64 file.
pub fn check_file(path: &Path) -> io::Result<Report> {
    fs::read(path).map(|bytes| check(&bytes))
}

/// Check one complete ELF64 image against the loader contract.
pub fn check(bytes: &[u8]) -> Report {
    Checker { bytes, findings: Vec::new() }.run()
}

struct Checker<'a> {
    bytes: &'a [u8],
    findings: Vec<Finding>,
}

#[derive(Clone, Copy, Debug)]
struct Header {
    machine: Machine,
    entry: u64,
    phoff: u64,
    phentsize: u16,
    phnum: u16,
    shoff: u64,
    shentsize: u16,
    shnum: u16,
}

#[derive(Clone, Copy, Debug)]
struct Load {
    flags: u32,
    offset: u64,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
}

impl Load {
    fn executable(self) -> bool {
        self.flags & PF_X != 0
    }

    fn writable(self) -> bool {
        self.flags & PF_W != 0
    }

    fn end(self) -> Option<u64> {
        self.vaddr.checked_add(self.memsz)
    }

    fn file_end(self) -> Option<u64> {
        self.offset.checked_add(self.filesz)
    }

    fn file_in_page(self, page: u64) -> bool {
        let Some(file_end) = self.file_end() else {
            return false;
        };
        self.filesz != 0 && self.vaddr < page.saturating_add(PAGE) && page < file_end
    }
}

impl Checker<'_> {
    fn run(mut self) -> Report {
        let header = match self.header() {
            Some(header) => header,
            None => {
                return Report { machine: None, entry: None, loads: 0, findings: self.findings };
            }
        };
        let loads = self.program_headers(&header);
        let mut report = Report {
            machine: Some(header.machine),
            entry: Some(header.entry),
            loads: loads.len(),
            findings: Vec::new(),
        };
        self.check_image(&header, &loads);
        self.audit_symbols(&header);
        report.findings = self.findings;
        report
    }

    fn error(&mut self, rule: &'static str, message: impl Into<String>) {
        self.findings.push(Finding { severity: Severity::Error, rule, message: message.into() });
    }

    fn warning(&mut self, rule: &'static str, message: impl Into<String>) {
        self.findings.push(Finding { severity: Severity::Warning, rule, message: message.into() });
    }

    fn header(&mut self) -> Option<Header> {
        if self.bytes.len() < EHDR_SIZE {
            self.error("ELF-TRUNCATED", format!("short ELF64 header: {} bytes", self.bytes.len()));
            return None;
        }
        if self.bytes[..4] != [0x7f, b'E', b'L', b'F'] {
            self.error("ELF-MAGIC", "not an ELF image");
            return None;
        }
        if self.bytes[4] != 2 {
            self.error("ELF-CLASS", format!("EI_CLASS is {}, not ELFCLASS64 (2)", self.bytes[4]));
            return None;
        }
        if self.bytes[5] != 1 {
            self.error("ELF-DATA", format!("EI_DATA is {}, not little-endian (1)", self.bytes[5]));
            return None;
        }
        if self.bytes[6] != 1 {
            self.error("ELF-VERSION", format!("EI_VERSION is {}, not 1", self.bytes[6]));
        }
        let etype = u16_at(self.bytes, 0x10)?;
        match etype {
            ET_EXEC => {}
            3 => self.error("ELF-TYPE", "a position-independent executable (ET_DYN)"),
            other => self.error("ELF-TYPE", format!("e_type is {other}, not ET_EXEC (2)")),
        }
        if u32_at(self.bytes, 0x14)? != 1 {
            self.error("ELF-VERSION", "e_version is not 1");
        }
        let machine = match u16_at(self.bytes, 0x12)? {
            EM_X86_64 => Machine::X86_64,
            EM_AARCH64 => Machine::Aarch64,
            other => {
                self.error(
                    "ELF-MACHINE",
                    format!("e_machine is {other}, not EM_X86_64 (62) or EM_AARCH64 (183)"),
                );
                return None;
            }
        };
        let entry = u64_at(self.bytes, 0x18)?;
        let phoff = u64_at(self.bytes, 0x20)?;
        let shoff = u64_at(self.bytes, 0x28)?;
        let phentsize = u16_at(self.bytes, 0x36)?;
        let phnum = u16_at(self.bytes, 0x38)?;
        let shentsize = u16_at(self.bytes, 0x3a)?;
        let shnum = u16_at(self.bytes, 0x3c)?;
        if phentsize < PHDR_SIZE as u16 {
            self.error(
                "PHDR-SIZE",
                format!("e_phentsize is {phentsize}, shorter than the 56-byte program header"),
            );
            return None;
        }
        if usize::from(phnum) > MAX_PHDRS {
            self.error(
                "PHDR-LIMIT",
                format!("{phnum} program headers; r9 lists at most {MAX_PHDRS}"),
            );
            return None;
        }
        let table_end = phoff.checked_add(u64::from(phnum) * u64::from(phentsize));
        if table_end.is_none_or(|end| end > self.bytes.len() as u64) {
            self.error("PHDR-TABLE", "the program header table runs past the end of the image");
            return None;
        }
        Some(Header { machine, entry, phoff, phentsize, phnum, shoff, shentsize, shnum })
    }

    fn program_headers(&mut self, header: &Header) -> Vec<Load> {
        let mut loads = Vec::new();
        for index in 0..usize::from(header.phnum) {
            let at = header.phoff as usize + index * usize::from(header.phentsize);
            let Some(ph) = self.bytes.get(at..at + PHDR_SIZE) else {
                self.error("PHDR-TABLE", format!("program header {index} is truncated"));
                continue;
            };
            let ty = u32_at(ph, 0).unwrap_or(0);
            match ty {
                PT_LOAD => {}
                PT_INTERP => {
                    self.error(
                        "ELF-INTERP",
                        format!("program header {index} asks for an interpreter (PT_INTERP)"),
                    );
                    continue;
                }
                PT_DYNAMIC => {
                    self.error(
                        "ELF-DYNAMIC",
                        format!("program header {index} has a dynamic section (PT_DYNAMIC)"),
                    );
                    continue;
                }
                PT_TLS => {
                    self.error(
                        "ELF-TLS",
                        format!("program header {index} has thread-local storage (PT_TLS)"),
                    );
                    continue;
                }
                _ => continue,
            }
            let flags = u32_at(ph, 4).unwrap_or(0);
            let offset = u64_at(ph, 8).unwrap_or(0);
            let vaddr = u64_at(ph, 16).unwrap_or(0);
            let filesz = u64_at(ph, 32).unwrap_or(0);
            let memsz = u64_at(ph, 40).unwrap_or(0);
            let load = Load { flags, offset, vaddr, filesz, memsz };
            self.check_load(index, load, header.machine.ustop());
            loads.push(load);
        }
        loads
    }

    fn check_load(&mut self, index: usize, load: Load, ustop: u64) {
        if load.memsz == 0 {
            self.error("SEG-EMPTY", format!("load {index} at {:#x} is empty", load.vaddr));
            return;
        }
        if load.filesz > load.memsz {
            self.error(
                "SEG-FILESZ",
                format!(
                    "load {index} at {:#x} holds {:#x} file bytes in {:#x} bytes",
                    load.vaddr, load.filesz, load.memsz
                ),
            );
        }
        if load.executable() && load.writable() {
            self.error(
                "SEG-WX",
                format!("load {index} at {:#x} is writable and executable", load.vaddr),
            );
        }
        if load.vaddr % PAGE != load.offset % PAGE {
            self.error(
                "SEG-ALIGN",
                format!(
                    "load {index} at {:#x} has file offset {:#x}: address and offset disagree modulo {PAGE}",
                    load.vaddr, load.offset
                ),
            );
        }
        let end = match load.end() {
            Some(end) => end,
            None => {
                self.error(
                    "SEG-USTOP",
                    format!("load {index} at {:#x} overflows the address space", load.vaddr),
                );
                return;
            }
        };
        if end > ustop {
            self.error(
                "SEG-USTOP",
                format!(
                    "load {index} at {:#x} ends at {end:#x}, above USTOP {ustop:#x}",
                    load.vaddr
                ),
            );
        }
        if load.file_end().is_none_or(|file_end| file_end > self.bytes.len() as u64) {
            self.error(
                "SEG-FILE-BOUNDS",
                format!(
                    "load {index} at {:#x} names file bytes past the end of the image",
                    load.vaddr
                ),
            );
        }
        if (load.writable() || !load.vaddr.is_multiple_of(PAGE)) && end > PRIVATE_KEY_LIMIT {
            self.error(
                "SEG-KEY-LIMIT",
                format!(
                    "load {index} at {:#x} has a private page above 16 TiB (ends {end:#x})",
                    load.vaddr
                ),
            );
        }
    }

    fn check_image(&mut self, header: &Header, loads: &[Load]) {
        if loads.is_empty() {
            self.error("NO-LOADS", "the image has no loadable segments");
            return;
        }
        if loads.len() > MAX_LOADS {
            self.error(
                "SEG-COUNT",
                format!("{} loadable segments; r9 holds at most {MAX_LOADS}", loads.len()),
            );
        }
        for (i, a) in loads.iter().enumerate() {
            for b in &loads[i + 1..] {
                self.check_pair(*a, *b);
            }
        }
        let entry = header.entry;
        let in_exec = loads.iter().any(|load| {
            load.executable() && load.end().is_some_and(|end| load.vaddr <= entry && entry < end)
        });
        if !in_exec {
            self.error(
                "ENTRY-EXEC",
                format!("e_entry {entry:#x} is not inside an executable PT_LOAD"),
            );
        }
    }

    fn check_pair(&mut self, a: Load, b: Load) {
        let (Some(a_end), Some(b_end), Some(a_file_end), Some(b_file_end)) =
            (a.end(), b.end(), a.file_end(), b.file_end())
        else {
            return;
        };
        if a.vaddr < b_end && b.vaddr < a_end {
            self.error(
                "SEG-OVERLAP",
                format!("loads at {:#x} and {:#x} overlap", a.vaddr, b.vaddr),
            );
            return;
        }
        let (lo, hi) = if a.vaddr < b.vaddr { (a, b) } else { (b, a) };
        let shared = round_down(hi.vaddr);
        let lo_end = round_up(lo.end().unwrap_or(lo.vaddr));
        if shared < lo_end {
            let lo_file_end = lo.file_end().unwrap_or(lo.vaddr);
            let skew_agrees = lo_file_end == hi.vaddr
                && (lo.offset as i128 - lo.vaddr as i128) == (hi.offset as i128 - hi.vaddr as i128);
            if lo.file_in_page(shared) && hi.file_in_page(shared) && !skew_agrees {
                self.error(
                    "SEG-SHARED-PAGE",
                    format!(
                        "loads at {:#x} and {:#x} share a page and disagree",
                        lo.vaddr, hi.vaddr
                    ),
                );
            }
            return;
        }
        if !a.writable() && !b.writable() && a.filesz != 0 && b.filesz != 0 {
            let a_from = round_down(a.offset);
            let a_to = round_up(a_file_end);
            let b_from = round_down(b.offset);
            let b_to = round_up(b_file_end);
            if a_from < b_to && b_from < a_to {
                self.error(
                    "SEG-FILE-PAGE",
                    format!(
                        "read-only loads at {:#x} and {:#x} map one page of the image twice",
                        a.vaddr, b.vaddr
                    ),
                );
            }
        }
    }

    fn audit_symbols(&mut self, header: &Header) {
        if header.shoff == 0 || header.shnum == 0 {
            self.warning(
                "SYMS-ABSENT",
                "no section table: the APEX/classic-APE runtime-mixing check is skipped",
            );
            return;
        }
        if header.shentsize < SHDR_SIZE as u16 {
            self.warning(
                "SYMS-UNREADABLE",
                format!("e_shentsize is {}, shorter than 64 bytes", header.shentsize),
            );
            return;
        }
        let table_end =
            header.shoff.checked_add(u64::from(header.shnum) * u64::from(header.shentsize));
        if table_end.is_none_or(|end| end > self.bytes.len() as u64) {
            self.warning("SYMS-UNREADABLE", "the section table runs past the end of the image");
            return;
        }

        let mut found_table = false;
        let mut unreadable = false;
        let mut apex: Vec<&'static str> = Vec::new();
        let mut ape: Vec<&'static str> = Vec::new();
        for index in 0..usize::from(header.shnum) {
            let at = header.shoff as usize + index * usize::from(header.shentsize);
            let Some(sh) = self.bytes.get(at..at + SHDR_SIZE) else {
                unreadable = true;
                continue;
            };
            let ty = u32_at(sh, 4).unwrap_or(0);
            if ty != SHT_SYMTAB && ty != SHT_DYNSYM {
                continue;
            }
            found_table = true;
            let link = u32_at(sh, 40).unwrap_or(u32::MAX);
            if link as usize >= usize::from(header.shnum) {
                unreadable = true;
                continue;
            }
            let str_at = header.shoff as usize + link as usize * usize::from(header.shentsize);
            let Some(str_sh) = self.bytes.get(str_at..str_at + SHDR_SIZE) else {
                unreadable = true;
                continue;
            };
            if u32_at(str_sh, 4) != Some(SHT_STRTAB) {
                unreadable = true;
                continue;
            }
            let sym_off = u64_at(sh, 24).unwrap_or(0);
            let sym_size = u64_at(sh, 32).unwrap_or(0);
            let str_off = u64_at(str_sh, 24).unwrap_or(0);
            let str_size = u64_at(str_sh, 32).unwrap_or(0);
            let entsize = u64_at(sh, 56).unwrap_or(0);
            if entsize < 24
                || sym_off.checked_add(sym_size).is_none_or(|end| end > self.bytes.len() as u64)
                || str_off.checked_add(str_size).is_none_or(|end| end > self.bytes.len() as u64)
            {
                unreadable = true;
                continue;
            }
            let count = sym_size / entsize;
            for symbol in 0..count {
                let symbol_at = sym_off as usize + symbol as usize * entsize as usize;
                let Some(name_at) = u32_at(self.bytes, symbol_at) else {
                    unreadable = true;
                    continue;
                };
                if name_at == 0 || u64::from(name_at) >= str_size {
                    continue;
                }
                let start = str_off as usize + name_at as usize;
                let stop = str_off as usize + str_size as usize;
                let Some(name) = self.bytes.get(start..stop) else {
                    unreadable = true;
                    continue;
                };
                let Some(nul) = name.iter().position(|&byte| byte == 0) else {
                    unreadable = true;
                    continue;
                };
                let name = String::from_utf8_lossy(&name[..nul]);
                for marker in APEX_MARKERS {
                    let marker = *marker;
                    if name == marker && !apex.contains(&marker) {
                        apex.push(marker);
                    }
                }
                for marker in APE_MARKERS {
                    let marker = *marker;
                    if name == marker && !ape.contains(&marker) {
                        ape.push(marker);
                    }
                }
            }
        }
        if unreadable {
            self.warning(
                "SYMS-UNREADABLE",
                "a symbol table could not be read: the runtime-mixing check may be incomplete",
            );
        } else if !found_table {
            self.warning(
                "SYMS-ABSENT",
                "no symbol table: the APEX/classic-APE runtime-mixing check is skipped",
            );
        }
        if !apex.is_empty() && !ape.is_empty() {
            apex.sort_unstable();
            ape.sort_unstable();
            self.error(
                "RUNTIME-MIX",
                format!(
                    "the binary carries APEX markers {} and classic-APE markers {}; the two C runtimes are never linked into one binary",
                    apex.join(", "),
                    ape.join(", ")
                ),
            );
        }
    }
}

fn round_down(value: u64) -> u64 {
    value & !(PAGE - 1)
}

fn round_up(value: u64) -> u64 {
    value.saturating_add(PAGE - 1) & !(PAGE - 1)
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}
