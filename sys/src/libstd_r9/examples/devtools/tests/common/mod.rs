//! Fixtures shared by the host tests: synthetic ELF64 and Plan 9 a.out
//! images, a temporary directory, and a recipe recorder for `mk`.

#![allow(dead_code)]

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

pub struct TempDir {
    pub path: PathBuf,
}

impl TempDir {
    pub fn new(name: &str) -> TempDir {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("devtools-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TempDir { path }
    }

    pub fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, bytes).unwrap();
        path
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn put_u16(out: &mut [u8], at: usize, value: u16) {
    out[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(out: &mut [u8], at: usize, value: u32) {
    out[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut [u8], at: usize, value: u64) {
    out[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

type SectionSpec = (u32, u32, u64, u64, u64, u64, u32, u64);
type Section32Spec = (u32, u32, u32, u32, u32, u32, u32, u32, u32, u32);

/// A static ELF64 for x86-64 with `.text`, `.data`, `.bss`, `.symtab`
/// and `.strtab`: `main`, `helper`, `counter`, `local`, and `undef`.
pub fn elf64() -> Vec<u8> {
    let text_off = 0x1000usize;
    let data_off = 0x1100usize;
    let symtab_off = 0x1120usize;
    let names: &[(&str, u32, u8, u16, u64, u64)] = &[
        ("main", 1, 0x12, 1, 0x401000, 0x40),
        ("helper", 6, 0x12, 1, 0x401040, 0x20),
        ("counter", 13, 0x11, 2, 0x402000, 8),
        ("local", 21, 0x02, 1, 0x401060, 4),
        ("undef", 27, 0x12, 0, 0, 0),
    ];
    let strtab = b"\0main\0helper\0counter\0local\0undef\0";
    let symtab_size = (names.len() + 1) * 24;
    let strtab_off = symtab_off + symtab_size;
    let shstr = b"\0.text\0.data\0.bss\0.symtab\0.strtab\0.shstrtab\0";
    let shstr_off = strtab_off + strtab.len();
    let shoff = (shstr_off + shstr.len() + 7) & !7;
    let mut out = vec![0u8; shoff + 7 * 64];
    out[..4].copy_from_slice(b"\x7fELF");
    out[4] = 2;
    out[5] = 1;
    out[6] = 1;
    put_u16(&mut out, 16, 2); // ET_EXEC
    put_u16(&mut out, 18, 62); // x86-64
    put_u32(&mut out, 20, 1);
    put_u64(&mut out, 24, 0x401000);
    put_u64(&mut out, 32, 64);
    put_u64(&mut out, 40, shoff as u64);
    put_u16(&mut out, 52, 64);
    put_u16(&mut out, 54, 56);
    put_u16(&mut out, 56, 2);
    put_u16(&mut out, 58, 64);
    put_u16(&mut out, 60, 7);
    put_u16(&mut out, 62, 6);
    // Program headers.
    put_u32(&mut out, 64, 1);
    put_u32(&mut out, 68, 5);
    put_u64(&mut out, 72, text_off as u64);
    put_u64(&mut out, 80, 0x401000);
    put_u64(&mut out, 96, 0x100);
    put_u64(&mut out, 104, 0x100);
    put_u64(&mut out, 112, 0x1000);
    put_u32(&mut out, 120, 1);
    put_u32(&mut out, 124, 6);
    put_u64(&mut out, 128, data_off as u64);
    put_u64(&mut out, 136, 0x402000);
    put_u64(&mut out, 152, 0x20);
    put_u64(&mut out, 160, 0x60);
    put_u64(&mut out, 168, 0x1000);
    for i in 0..0x100 {
        out[text_off + i] = (i as u8).wrapping_mul(3).wrapping_add(0x40);
    }
    out[text_off] = 0x55;
    for i in 0..0x20 {
        out[data_off + i] = i as u8;
    }
    // Symbol table: the null symbol then the five named ones.
    for (index, (name, name_at, info, shndx, value, size)) in names.iter().enumerate() {
        let at = symtab_off + (index + 1) * 24;
        put_u32(&mut out, at, *name_at);
        out[at + 4] = *info;
        put_u16(&mut out, at + 6, *shndx);
        put_u64(&mut out, at + 8, *value);
        put_u64(&mut out, at + 16, *size);
        let _ = name;
    }
    out[strtab_off..strtab_off + strtab.len()].copy_from_slice(strtab);
    out[shstr_off..shstr_off + shstr.len()].copy_from_slice(shstr);
    let sections: &[SectionSpec] = &[
        (0, 0, 0, 0, 0, 0, 0, 0),
        (1, 1, 6, 0x401000, text_off as u64, 0x100, 0, 16),
        (7, 1, 3, 0x402000, data_off as u64, 0x20, 0, 16),
        (13, 8, 3, 0x402020, 0, 0x40, 0, 16),
        (18, 2, 0, 0, symtab_off as u64, symtab_size as u64, 5, 8),
        (26, 3, 0, 0, strtab_off as u64, strtab.len() as u64, 0, 1),
        (34, 3, 0, 0, shstr_off as u64, shstr.len() as u64, 0, 1),
    ];
    for (index, (name, kind, flags, addr, offset, size, link, align)) in sections.iter().enumerate()
    {
        let at = shoff + index * 64;
        put_u32(&mut out, at, *name);
        put_u32(&mut out, at + 4, *kind);
        put_u64(&mut out, at + 8, *flags);
        put_u64(&mut out, at + 16, *addr);
        put_u64(&mut out, at + 24, *offset);
        put_u64(&mut out, at + 32, *size);
        put_u32(&mut out, at + 40, *link);
        put_u64(&mut out, at + 48, *align);
        if *kind == 2 {
            put_u64(&mut out, at + 56, 24);
        }
    }
    out
}

/// A 32-bit ELF for i386 with `.text`, `.data`, `.bss`, `.symtab` and
/// `.strtab`: `main`, `helper`, `counter`, `local`, and `undef`.
pub fn elf32() -> Vec<u8> {
    let text_off = 0x100usize;
    let data_off = 0x160usize;
    let symtab_off = 0x180usize;
    let names: &[(&str, u32, u8, u16, u32, u32)] = &[
        ("main", 1, 0x12, 1, 0x8048000, 0x10),
        ("helper", 6, 0x12, 1, 0x8048010, 8),
        ("counter", 13, 0x11, 2, 0x8049000, 4),
        ("local", 21, 0x02, 1, 0x8048018, 4),
        ("undef", 27, 0x12, 0, 0, 0),
    ];
    let strtab = b"\0main\0helper\0counter\0local\0undef\0";
    let symtab_size = (names.len() + 1) * 16;
    let strtab_off = symtab_off + symtab_size;
    let shstr = b"\0.text\0.data\0.bss\0.symtab\0.strtab\0.shstrtab\0";
    let shstr_off = strtab_off + strtab.len();
    let shoff = (shstr_off + shstr.len() + 3) & !3;
    let mut out = vec![0u8; shoff + 7 * 40];
    out[..4].copy_from_slice(b"\x7fELF");
    out[4] = 1;
    out[5] = 1;
    out[6] = 1;
    put_u16(&mut out, 16, 2); // ET_EXEC
    put_u16(&mut out, 18, 3); // i386
    put_u32(&mut out, 20, 1);
    put_u32(&mut out, 24, 0x8048000);
    put_u32(&mut out, 32, shoff as u32);
    put_u16(&mut out, 40, 52);
    put_u16(&mut out, 46, 40);
    put_u16(&mut out, 48, 7);
    put_u16(&mut out, 50, 6);
    for i in 0..0x40 {
        out[text_off + i] = (i as u8).wrapping_mul(5).wrapping_add(0x20);
    }
    for i in 0..8 {
        out[data_off + i] = i as u8;
    }
    for (index, (_, name_at, info, shndx, value, size)) in names.iter().enumerate() {
        let at = symtab_off + (index + 1) * 16;
        put_u32(&mut out, at, *name_at);
        put_u32(&mut out, at + 4, *value);
        put_u32(&mut out, at + 8, *size);
        out[at + 12] = *info;
        put_u16(&mut out, at + 14, *shndx);
    }
    out[strtab_off..strtab_off + strtab.len()].copy_from_slice(strtab);
    out[shstr_off..shstr_off + shstr.len()].copy_from_slice(shstr);
    let sections: &[Section32Spec] = &[
        (0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
        (1, 1, 6, 0x8048000, text_off as u32, 0x40, 0, 0, 16, 0),
        (7, 1, 3, 0x8049000, data_off as u32, 8, 0, 0, 16, 0),
        (13, 8, 3, 0x8049008, 0, 0x10, 0, 0, 4, 0),
        (18, 2, 0, 0, symtab_off as u32, symtab_size as u32, 5, 1, 4, 16),
        (26, 3, 0, 0, strtab_off as u32, strtab.len() as u32, 0, 0, 1, 0),
        (34, 3, 0, 0, shstr_off as u32, shstr.len() as u32, 0, 0, 1, 0),
    ];
    for (index, section) in sections.iter().enumerate() {
        let (name, kind, flags, addr, offset, size, link, info, align, entsize) = *section;
        let at = shoff + index * 40;
        put_u32(&mut out, at, name);
        put_u32(&mut out, at + 4, kind);
        put_u32(&mut out, at + 8, flags);
        put_u32(&mut out, at + 12, addr);
        put_u32(&mut out, at + 16, offset);
        put_u32(&mut out, at + 20, size);
        put_u32(&mut out, at + 24, link);
        put_u32(&mut out, at + 28, info);
        put_u32(&mut out, at + 32, align);
        put_u32(&mut out, at + 36, entsize);
    }
    out
}

/// The ELF64 fixture with `.symtab` retagged as `.dynsym`.
pub fn elf64_dynsym() -> Vec<u8> {
    let mut bytes = elf64();
    let shoff = u64::from_le_bytes(bytes[40..48].try_into().unwrap()) as usize;
    put_u32(&mut bytes, shoff + 4 * 64 + 4, 11);
    bytes
}

/// A synthetic 64-bit Plan 9 `a.out` with `main`, `local`, `counter`
/// and `undef`.
pub fn aout64() -> Vec<u8> {
    let text = [0x4c, 0x8d, 0x15, 0, 0, 0, 0, 0xc3, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90];
    let data = [1u8, 2, 3, 4, 5, 6, 7, 8];
    let symbols: &[(&str, u64, u8)] = &[
        ("main", 0x200000, b'T'),
        ("local", 0x200004, b't'),
        ("counter", 0x201000, b'D'),
        ("undef", 0, b'U'),
    ];
    let mut syms = Vec::new();
    for (name, value, kind) in symbols {
        syms.extend_from_slice(&value.to_be_bytes());
        syms.push(*kind);
        syms.extend_from_slice(name.as_bytes());
        syms.push(0);
    }
    let mut out = Vec::new();
    let magic: u32 = 0x8000 | (4 * 26 * 26 + 7);
    out.extend_from_slice(&magic.to_be_bytes());
    out.extend_from_slice(&(text.len() as u32).to_be_bytes());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&8u32.to_be_bytes());
    out.extend_from_slice(&(syms.len() as u32).to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0x200000u64.to_be_bytes());
    out.extend_from_slice(&text);
    out.extend_from_slice(&data);
    out.extend_from_slice(&syms);
    out
}

type EnvLists = std::collections::BTreeMap<String, Vec<String>>;

/// A fake shell: records what mk prints, the verbatim script, the exact
/// process (with lists NUL-encoded as on r9), and creates the targets so
/// the next build can see them.
pub struct Recorder {
    pub root: PathBuf,
    pub actions: Rc<RefCell<Vec<String>>>,
    pub scripts: Rc<RefCell<Vec<String>>>,
    pub envs: Rc<RefCell<Vec<EnvLists>>>,
    pub plans: Rc<RefCell<Vec<devtools::build::mk::ShellPlan>>>,
}

impl Recorder {
    pub fn new(root: impl AsRef<Path>) -> Recorder {
        Recorder {
            root: root.as_ref().to_path_buf(),
            actions: Rc::new(RefCell::new(Vec::new())),
            scripts: Rc::new(RefCell::new(Vec::new())),
            envs: Rc::new(RefCell::new(Vec::new())),
            plans: Rc::new(RefCell::new(Vec::new())),
        }
    }
}

impl devtools::build::mk::ShellRunner for Recorder {
    fn run(&mut self, job: &devtools::build::mk::RecipeJob) -> Result<(), String> {
        self.actions.borrow_mut().push(job.display.trim_end().to_string());
        self.scripts.borrow_mut().push(job.recipe.clone());
        self.envs.borrow_mut().push(job.env.clone());
        self.plans.borrow_mut().push(job.shell_plan_with(devtools::build::mk::EnvEncoding::Nul));
        if job.virtual_target {
            return Ok(());
        }
        for target in &job.targets {
            let path = self.root.join(target);
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(path, b"made").map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
