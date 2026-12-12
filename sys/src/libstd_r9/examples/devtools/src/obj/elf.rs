//! ELF reading through the `object` crate: ELF32 and ELF64, static or
//! dynamic, with `.symtab` or `.dynsym`.  The structural stripper stays
//! local and writes ELF64 images the way r9 lays them out.

use object::read::elf::{
    ElfFile, ElfFile32, ElfFile64, FileHeader, ProgramHeader, SectionHeader, Sym,
};

use crate::obj::{Sizes, Symbol};
use crate::util::{le32, le64};

/// The image's first four bytes.
pub const MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
pub const EHDR_SIZE: usize = 64;
pub const PHDR_SIZE: usize = 56;
pub const SHDR_SIZE: usize = 64;

const SHT_NULL: u32 = 0;
const SHT_SYMTAB: u32 = 2;
const SHT_STRTAB: u32 = 3;
const SHT_NOBITS: u32 = 8;
const SHT_DYNSYM: u32 = 11;

const SHF_WRITE: u64 = 0x1;
const SHF_ALLOC: u64 = 0x2;
const SHF_EXECINSTR: u64 = 0x4;

const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

const SHN_UNDEF: u32 = 0;
const SHN_ABS: u32 = 0xfff1;
const SHN_COMMON: u32 = 0xfff2;

const STB_GLOBAL: u8 = 1;
const STB_WEAK: u8 = 2;
const STT_SECTION: u8 = 3;
const STT_FILE: u8 = 4;

/// One section header, with 32- and 64-bit fields widened.
#[derive(Clone, Debug)]
pub struct Section {
    pub name: String,
    pub kind: u32,
    pub flags: u64,
    pub addr: u64,
    pub offset: u64,
    pub size: u64,
    pub link: u32,
    pub info: u32,
    pub addralign: u64,
    pub entsize: u64,
}

/// One program header, widened the same way.
#[derive(Clone, Debug)]
pub struct Segment {
    pub kind: u32,
    pub flags: u32,
    pub offset: u64,
    pub vaddr: u64,
    pub filesz: u64,
    pub memsz: u64,
}

/// A parsed ELF.
#[derive(Clone, Debug)]
pub struct Elf {
    pub bytes: Vec<u8>,
    pub machine: u16,
    pub entry: u64,
    pub is_64: bool,
    pub phoff: u64,
    pub phentsize: u16,
    pub phnum: u16,
    pub shoff: u64,
    pub shentsize: u16,
    pub shnum: u16,
    pub shstrndx: u16,
    pub sections: Vec<Section>,
    pub segments: Vec<Segment>,
}

impl Elf {
    pub fn parse(bytes: &[u8]) -> Result<Elf, String> {
        if bytes.len() < 8 || bytes[..4] != MAGIC {
            return Err("not an ELF file".to_string());
        }
        if bytes[5] != 1 {
            return Err("not a little-endian ELF".to_string());
        }
        match bytes[4] {
            2 => {
                let file: ElfFile64<'_> = ElfFile64::parse(bytes).map_err(|e| e.to_string())?;
                from_file(&file)
            }
            1 => {
                let file: ElfFile32<'_> = ElfFile32::parse(bytes).map_err(|e| e.to_string())?;
                from_file(&file)
            }
            _ => Err("not an ELF32 or ELF64".to_string()),
        }
    }

    pub fn is_static_executable(&self) -> bool {
        self.bytes.get(16..18) == Some(&[2, 0])
    }

    /// The symbol table entries: `.symtab`, and `.dynsym` when it is the
    /// only one.  A section table of zero entries has none.
    pub fn symbols(&self) -> Vec<Symbol> {
        if self.is_64 {
            let file: Result<ElfFile64<'_>, _> = ElfFile64::parse(self.bytes.as_slice());
            match file {
                Ok(file) => collect_symbols(&file, &self.sections),
                Err(_) => Vec::new(),
            }
        } else {
            let file: Result<ElfFile32<'_>, _> = ElfFile32::parse(self.bytes.as_slice());
            match file {
                Ok(file) => collect_symbols(&file, &self.sections),
                Err(_) => Vec::new(),
            }
        }
    }

    pub fn sizes(&self) -> Sizes {
        if !self.sections.is_empty() {
            let mut sizes = Sizes::default();
            for section in &self.sections {
                if section.flags & SHF_ALLOC == 0 {
                    continue;
                }
                if section.kind == SHT_NOBITS {
                    sizes.bss += section.size;
                } else if section.flags & SHF_WRITE != 0 {
                    sizes.data += section.size;
                } else {
                    sizes.text += section.size;
                }
            }
            if sizes.total() != 0 {
                return sizes;
            }
        }
        let mut sizes = Sizes::default();
        for segment in &self.segments {
            if segment.kind != PT_LOAD {
                continue;
            }
            if segment.flags & PF_W != 0 {
                sizes.data += segment.filesz;
                sizes.bss += segment.memsz.saturating_sub(segment.filesz);
            } else {
                sizes.text += segment.filesz;
                if segment.flags & PF_X == 0 && segment.memsz > segment.filesz {
                    sizes.bss += segment.memsz - segment.filesz;
                }
            }
        }
        sizes
    }

    pub fn section_named(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }

    /// The loadable segment holding `addr`, with its file offset.
    pub fn segment_for(&self, addr: u64) -> Option<(u64, u64)> {
        for segment in &self.segments {
            if segment.kind != PT_LOAD {
                continue;
            }
            if addr >= segment.vaddr && addr < segment.vaddr + segment.memsz {
                return Some((segment.offset, segment.filesz));
            }
        }
        None
    }

    /// A new image without its symbol tables; loadable bytes unchanged.
    pub fn stripped(&self) -> Result<Vec<u8>, String> {
        if self.symbols().is_empty() {
            return Ok(self.bytes.clone());
        }
        if self.is_64 { self.rewrite_without_symbols() } else { self.retag_symbol_sections() }
    }

    /// ELF32: leave the layout alone and turn the symbol sections into
    /// null sections, which every reader already skips.
    fn retag_symbol_sections(&self) -> Result<Vec<u8>, String> {
        let mut out = self.bytes.clone();
        let step = self.shentsize as usize;
        if step < 8 {
            return Err("unsupported section header size".to_string());
        }
        for (index, section) in self.sections.iter().enumerate() {
            if section.kind != SHT_SYMTAB && section.kind != SHT_DYNSYM {
                continue;
            }
            let at = self.shoff as usize + index * step;
            if at + 8 > out.len() {
                return Err("section table outside the file".to_string());
            }
            write_u32(&mut out, at + 4, SHT_NULL);
        }
        Ok(out)
    }

    fn rewrite_without_symbols(&self) -> Result<Vec<u8>, String> {
        let remove: Vec<bool> =
            self.sections.iter().map(|s| s.kind == SHT_SYMTAB || s.kind == SHT_DYNSYM).collect();
        // A symbol table's string table goes with it when nothing else
        // links to it.
        let mut remove = remove;
        for (i, section) in self.sections.iter().enumerate() {
            if remove[i] {
                let link = section.link as usize;
                if link < self.sections.len()
                    && self.sections[link].kind == SHT_STRTAB
                    && !self
                        .sections
                        .iter()
                        .enumerate()
                        .any(|(j, s)| j != i && !remove[j] && s.link as usize == link)
                {
                    remove[link] = true;
                }
            }
        }
        let keep = |i: usize| i == 0 || !remove.get(i).copied().unwrap_or(true);

        let phnum = self.phnum as usize;
        let head = EHDR_SIZE + phnum * PHDR_SIZE;
        let mut out = vec![0u8; head];
        out[..EHDR_SIZE].copy_from_slice(&self.bytes[..EHDR_SIZE]);
        if phnum > 0 {
            let src = self.phoff as usize;
            if src + phnum * PHDR_SIZE <= self.bytes.len() {
                out[EHDR_SIZE..head].copy_from_slice(&self.bytes[src..src + phnum * PHDR_SIZE]);
            }
        }

        let mut segments: Vec<(u64, u64, u64)> = Vec::new();
        for i in 0..phnum {
            let src_at = self.phoff as usize + i * PHDR_SIZE;
            let dst_at = EHDR_SIZE + i * PHDR_SIZE;
            if src_at + PHDR_SIZE > self.bytes.len() {
                break;
            }
            let typ = le32(&self.bytes, src_at);
            let old_off = le64(&self.bytes, src_at + 8);
            let filesz = le64(&self.bytes, src_at + 32);
            let new_off = if filesz == 0 || typ == SHT_NULL {
                0
            } else if old_off == 0 {
                // The first segment includes the headers; keep it at 0 and
                // preserve whatever lies beyond the new header area.
                let end = filesz as usize;
                if end > out.len() {
                    out.resize(end, 0);
                }
                let old_head = self.phoff as usize + phnum * PHDR_SIZE;
                let old_head = old_head.max(EHDR_SIZE);
                if end > head && old_head < end {
                    let take = end - old_head.max(head);
                    if old_head + take <= self.bytes.len() {
                        out[head..head + take]
                            .copy_from_slice(&self.bytes[old_head..old_head + take]);
                    }
                }
                0
            } else {
                let start = align8(out.len() as u64);
                out.resize(start as usize, 0);
                let end = old_off.saturating_add(filesz) as usize;
                if end > self.bytes.len() {
                    return Err("program segment outside the file".to_string());
                }
                out.extend_from_slice(&self.bytes[old_off as usize..end]);
                start
            };
            segments.push((old_off, filesz, new_off));
            write_u64(&mut out, dst_at + 8, new_off);
            write_u64(&mut out, dst_at + 16, le64(&self.bytes, src_at + 16));
        }

        // Rebuild the section-name table from the kept sections.
        let mut shstrtab = vec![0u8];
        let mut name_at = vec![0u32; self.sections.len()];
        for (i, section) in self.sections.iter().enumerate() {
            if keep(i) && !section.name.is_empty() {
                name_at[i] = shstrtab.len() as u32;
                shstrtab.extend_from_slice(section.name.as_bytes());
                shstrtab.push(0);
            }
        }
        let shstr_name = shstrtab.len() as u32;
        shstrtab.extend_from_slice(b".shstrtab\0");

        let mut new_sections: Vec<Section> = self.sections.clone();
        let mut shstr_off = 0u64;
        for (i, section) in self.sections.iter().enumerate() {
            let dst = &mut new_sections[i];
            if !keep(i) {
                *dst = Section {
                    name: String::new(),
                    kind: SHT_NULL,
                    flags: 0,
                    addr: 0,
                    offset: 0,
                    size: 0,
                    link: 0,
                    info: 0,
                    addralign: 0,
                    entsize: 0,
                };
                continue;
            }
            if section.name == ".shstrtab" {
                shstr_off = align8(out.len() as u64);
                out.resize(shstr_off as usize, 0);
                out.extend_from_slice(&shstrtab);
                dst.offset = shstr_off;
                dst.size = shstrtab.len() as u64;
                continue;
            }
            dst.offset = 0;
            if section.kind != SHT_NOBITS && section.size != 0 {
                if section.flags & SHF_ALLOC != 0
                    && let Some((old_base, _filesz, new_base)) =
                        segments.iter().copied().find(|&(o, z, _)| {
                            section.offset >= o && section.offset + section.size <= o + z && z != 0
                        })
                {
                    dst.offset = new_base + (section.offset - old_base);
                }
                if dst.offset == 0 && section.offset != 0 {
                    let start = align8(out.len() as u64);
                    let end = section.offset as usize + section.size as usize;
                    if end > self.bytes.len() {
                        return Err("section outside the file".to_string());
                    }
                    out.resize(start as usize, 0);
                    out.extend_from_slice(&self.bytes[section.offset as usize..end]);
                    dst.offset = start;
                } else if dst.offset == 0 && section.offset == 0 {
                    // A section at file offset 0 (the header itself).
                    dst.offset = 0;
                }
            }
        }
        // Make sure a shstrtab section exists; a file without one still
        // gets one so `nm` can read names.
        let shstr_index = if let Some(i) = new_sections.iter().position(|s| s.name == ".shstrtab") {
            i
        } else {
            if shstr_off == 0 {
                shstr_off = align8(out.len() as u64);
                out.resize(shstr_off as usize, 0);
                out.extend_from_slice(&shstrtab);
            }
            new_sections.push(Section {
                name: ".shstrtab".to_string(),
                kind: SHT_STRTAB,
                flags: 0,
                addr: 0,
                offset: shstr_off,
                size: shstrtab.len() as u64,
                link: 0,
                info: 0,
                addralign: 1,
                entsize: 0,
            });
            new_sections.len() - 1
        };

        let shoff = align8(out.len() as u64);
        out.resize(shoff as usize, 0);
        for (i, section) in new_sections.iter().enumerate() {
            let mut sh = vec![0u8; SHDR_SIZE];
            write_u32(&mut sh, 0, name_at.get(i).copied().unwrap_or(0));
            write_u32(&mut sh, 4, section.kind);
            write_u64(&mut sh, 8, section.flags);
            write_u64(&mut sh, 16, section.addr);
            write_u64(&mut sh, 24, section.offset);
            write_u64(&mut sh, 32, section.size);
            write_u32(&mut sh, 40, section.link);
            write_u32(&mut sh, 44, section.info);
            write_u64(&mut sh, 48, section.addralign.max(1));
            write_u64(&mut sh, 56, section.entsize);
            out.extend_from_slice(&sh);
        }
        // The new shstrtab's own entry name.
        let shstr_entry = shoff as usize + shstr_index * SHDR_SIZE;
        if shstr_entry + SHDR_SIZE <= out.len() {
            write_u32(&mut out, shstr_entry, shstr_name);
        }
        write_u64(&mut out, 32, EHDR_SIZE as u64);
        write_u64(&mut out, 40, shoff);
        write_u16(&mut out, 54, PHDR_SIZE as u16);
        write_u16(&mut out, 58, SHDR_SIZE as u16);
        write_u16(&mut out, 60, new_sections.len() as u16);
        write_u16(&mut out, 62, shstr_index as u16);
        Ok(out)
    }
}

fn from_file<'data, H>(file: &ElfFile<'data, H>) -> Result<Elf, String>
where
    H: FileHeader,
{
    let header = file.elf_header();
    let endian = header.endian().map_err(|e| e.to_string())?;
    let table = file.elf_section_table();
    let mut sections = Vec::with_capacity(table.len());
    for (_index, section) in table.enumerate() {
        let name = table
            .section_name(endian, section)
            .map(|name| String::from_utf8_lossy(name).into_owned())
            .unwrap_or_default();
        sections.push(Section {
            name,
            kind: section.sh_type(endian),
            flags: section.sh_flags(endian).into(),
            addr: section.sh_addr(endian).into(),
            offset: section.sh_offset(endian).into(),
            size: section.sh_size(endian).into(),
            link: section.sh_link(endian),
            info: section.sh_info(endian),
            addralign: section.sh_addralign(endian).into(),
            entsize: section.sh_entsize(endian).into(),
        });
    }
    let mut segments = Vec::with_capacity(file.elf_program_headers().len());
    for segment in file.elf_program_headers() {
        segments.push(Segment {
            kind: segment.p_type(endian),
            flags: segment.p_flags(endian),
            offset: segment.p_offset(endian).into(),
            vaddr: segment.p_vaddr(endian).into(),
            filesz: segment.p_filesz(endian).into(),
            memsz: segment.p_memsz(endian).into(),
        });
    }
    Ok(Elf {
        bytes: file.data().to_vec(),
        machine: header.e_machine(endian),
        entry: header.e_entry(endian).into(),
        is_64: header.is_type_64(),
        phoff: header.e_phoff(endian).into(),
        phentsize: header.e_phentsize(endian),
        phnum: header.e_phnum(endian),
        shoff: header.e_shoff(endian).into(),
        shentsize: header.e_shentsize(endian),
        shnum: header.e_shnum(endian),
        shstrndx: header.e_shstrndx(endian),
        sections,
        segments,
    })
}

fn collect_symbols<'data, H>(file: &ElfFile<'data, H>, sections: &[Section]) -> Vec<Symbol>
where
    H: FileHeader,
{
    let Ok(endian) = file.elf_header().endian() else {
        return Vec::new();
    };
    let table = file.elf_symbol_table();
    let table = if table.is_empty() { file.elf_dynamic_symbol_table() } else { table };
    let strings = table.strings();
    let mut out = Vec::with_capacity(table.len());
    for (index, symbol) in table.enumerate() {
        if index.0 == 0 {
            continue;
        }
        let name = match symbol.name(endian, strings) {
            Ok(name) => String::from_utf8_lossy(name).into_owned(),
            Err(_) => continue,
        };
        if name.is_empty() {
            continue;
        }
        let typ = symbol.st_type();
        if typ == STT_SECTION || typ == STT_FILE {
            continue;
        }
        let bind = symbol.st_bind();
        let global = bind == STB_GLOBAL || bind == STB_WEAK;
        let shndx = if symbol.st_shndx(endian) == object::elf::SHN_XINDEX {
            table.shndx(endian, index).unwrap_or(0)
        } else {
            symbol.st_shndx(endian) as u32
        };
        out.push(Symbol {
            name,
            value: symbol.st_value(endian).into(),
            size: symbol.st_size(endian).into(),
            kind: letter(sections, shndx, global),
            global,
        });
    }
    out
}

fn letter(sections: &[Section], shndx: u32, global: bool) -> char {
    let base = if shndx == SHN_UNDEF {
        'U'
    } else if shndx == SHN_ABS {
        'A'
    } else if shndx == SHN_COMMON {
        'C'
    } else if let Some(section) = sections.get(shndx as usize) {
        if section.kind == SHT_NOBITS && section.flags & SHF_WRITE != 0 {
            'B'
        } else if section.flags & SHF_EXECINSTR != 0 {
            'T'
        } else if section.flags & SHF_WRITE != 0 {
            'D'
        } else if section.flags & SHF_ALLOC != 0 {
            'R'
        } else {
            'N'
        }
    } else {
        '?'
    };
    if global { base } else { base.to_ascii_lowercase() }
}

fn align8(value: u64) -> u64 {
    (value + 7) & !7
}

fn write_u16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn write_u32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn write_u64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_identity_of_the_host_itself() {
        let exe = std::env::current_exe().unwrap();
        let bytes = std::fs::read(exe).unwrap();
        if bytes.len() < 4 || bytes[..4] != MAGIC {
            // A Mach-O or PE host has no ELF to read; the synthetic ELF64
            // fixtures in the integration tests cover the reader.
            return;
        }
        let elf = Elf::parse(&bytes).unwrap();
        assert_eq!(&elf.bytes[..4], &MAGIC);
    }
}
