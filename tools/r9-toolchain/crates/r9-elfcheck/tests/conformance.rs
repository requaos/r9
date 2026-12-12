//! Synthetic ELF64 fixtures for the STD-K06 contract.

use r9_elfcheck::{Machine, check};

const EHDR: usize = 64;
const PHDR: usize = 56;
const PHOFF: usize = 0x40;
const SHDR: usize = 64;

const ET_EXEC: u16 = 2;
const EM_X86_64: u16 = 62;
const EM_AARCH64: u16 = 183;
const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;

#[derive(Clone, Copy)]
struct Phdr {
    ty: u32,
    flags: u32,
    offset: u64,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
}

fn load(flags: u32, offset: u64, vaddr: u64, filesz: u64, memsz: u64) -> Phdr {
    Phdr { ty: PT_LOAD, flags, offset, vaddr, filesz, memsz }
}

fn align_up(value: usize, align: usize) -> usize {
    value.div_ceil(align) * align
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

fn set_u16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn set_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn set_u64(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn phdr_at(index: usize, field: usize) -> usize {
    PHOFF + index * PHDR + field
}

/// A static ELF64: header, program headers, load bytes, and a section table
/// with `.symtab` and `.strtab` holding `symbols`.
fn build_elf(machine: u16, etype: u16, entry: u64, phdrs: &[Phdr], symbols: &[&str]) -> Vec<u8> {
    let data_end =
        phdrs.iter().map(|ph| (ph.offset + ph.filesz) as usize).chain([0x4000]).max().unwrap();
    let sym_off = align_up(data_end, 8);
    let sym_size = (symbols.len() + 1) * 24;
    let str_off = sym_off + sym_size;
    let mut names = vec![0u8];
    let mut name_offsets = Vec::new();
    for symbol in symbols {
        name_offsets.push(names.len() as u32);
        names.extend_from_slice(symbol.as_bytes());
        names.push(0);
    }
    let str_size = names.len();
    let shoff = align_up(str_off + str_size, 8);
    let mut bytes = vec![0u8; shoff + 3 * SHDR];

    bytes[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1]);
    set_u16(&mut bytes, 0x10, etype);
    set_u16(&mut bytes, 0x12, machine);
    set_u32(&mut bytes, 0x14, 1);
    set_u64(&mut bytes, 0x18, entry);
    set_u64(&mut bytes, 0x20, PHOFF as u64);
    set_u64(&mut bytes, 0x28, shoff as u64);
    set_u16(&mut bytes, 0x34, EHDR as u16);
    set_u16(&mut bytes, 0x36, PHDR as u16);
    set_u16(&mut bytes, 0x38, phdrs.len() as u16);
    set_u16(&mut bytes, 0x3a, SHDR as u16);
    set_u16(&mut bytes, 0x3c, 3);
    set_u16(&mut bytes, 0x3e, 0);

    for (index, ph) in phdrs.iter().enumerate() {
        let at = PHOFF + index * PHDR;
        set_u32(&mut bytes, at, ph.ty);
        set_u32(&mut bytes, at + 4, ph.flags);
        set_u64(&mut bytes, at + 8, ph.offset);
        set_u64(&mut bytes, at + 16, ph.vaddr);
        set_u64(&mut bytes, at + 24, ph.vaddr);
        set_u64(&mut bytes, at + 32, ph.filesz);
        set_u64(&mut bytes, at + 40, ph.memsz);
        set_u64(&mut bytes, at + 48, 0x1000);
    }

    for (index, _symbol) in symbols.iter().enumerate() {
        let at = sym_off + (index + 1) * 24;
        set_u32(&mut bytes, at, name_offsets[index]);
        bytes[at + 4] = 0x12;
        set_u16(&mut bytes, at + 6, 1);
        set_u64(&mut bytes, at + 8, entry);
    }
    bytes[str_off..str_off + str_size].copy_from_slice(&names);

    let symtab = shoff + SHDR;
    set_u32(&mut bytes, symtab + 4, 2);
    set_u64(&mut bytes, symtab + 24, sym_off as u64);
    set_u64(&mut bytes, symtab + 32, sym_size as u64);
    set_u32(&mut bytes, symtab + 40, 2);
    set_u32(&mut bytes, symtab + 44, 1);
    set_u64(&mut bytes, symtab + 48, 8);
    set_u64(&mut bytes, symtab + 56, 24);

    let strtab = shoff + 2 * SHDR;
    set_u32(&mut bytes, strtab + 4, 3);
    set_u64(&mut bytes, strtab + 24, str_off as u64);
    set_u64(&mut bytes, strtab + 32, str_size as u64);
    set_u64(&mut bytes, strtab + 48, 1);

    bytes
}

fn valid_loads() -> [Phdr; 3] {
    [
        load(PF_R | PF_X, 0x1000, 0x20_0000, 0x100, 0x100),
        load(PF_R, 0x2000, 0x20_1000, 0x100, 0x100),
        load(PF_R | PF_W, 0x3000, 0x20_2000, 0x100, 0x180),
    ]
}

fn valid() -> Vec<u8> {
    build_elf(EM_X86_64, ET_EXEC, 0x20_0000, &valid_loads(), &["_start", "r9_segattach"])
}

#[test]
fn a_valid_apex_static_elf64_passes() {
    let report = check(&valid());
    assert!(report.is_ok(), "{:?}", report.findings);
    assert!(!report.has_warnings(), "{:?}", report.findings);
    assert_eq!(report.machine, Some(Machine::X86_64));
    assert_eq!(report.entry, Some(0x20_0000));
    assert_eq!(report.loads, 3);
}

#[test]
fn a_valid_aarch64_static_elf64_passes() {
    let bytes = build_elf(EM_AARCH64, ET_EXEC, 0x20_0000, &valid_loads(), &["_start"]);
    let report = check(&bytes);
    assert!(report.is_ok(), "{:?}", report.findings);
    assert!(!report.has_warnings(), "{:?}", report.findings);
    assert_eq!(report.machine, Some(Machine::Aarch64));
}

#[test]
fn a_writable_and_executable_load_is_refused() {
    let mut bytes = valid();
    set_u32(&mut bytes, phdr_at(0, 4), PF_R | PF_W | PF_X);
    let report = check(&bytes);
    assert!(report.has_rule("SEG-WX"), "{:?}", report.findings);
}

#[test]
fn a_program_interpreter_is_refused() {
    let mut bytes = valid();
    set_u32(&mut bytes, phdr_at(1, 0), 3);
    let report = check(&bytes);
    assert!(report.has_rule("ELF-INTERP"), "{:?}", report.findings);
}

#[test]
fn a_dynamic_section_is_refused() {
    let mut bytes = valid();
    set_u32(&mut bytes, phdr_at(1, 0), 2);
    let report = check(&bytes);
    assert!(report.has_rule("ELF-DYNAMIC"), "{:?}", report.findings);
}

#[test]
fn thread_local_storage_is_refused() {
    let mut bytes = valid();
    set_u32(&mut bytes, phdr_at(1, 0), 7);
    let report = check(&bytes);
    assert!(report.has_rule("ELF-TLS"), "{:?}", report.findings);
}

#[test]
fn a_position_independent_executable_is_refused() {
    let mut bytes = valid();
    set_u16(&mut bytes, 0x10, 3);
    let report = check(&bytes);
    assert!(report.has_rule("ELF-TYPE"), "{:?}", report.findings);
}

#[test]
fn an_entry_outside_the_executable_load_is_refused() {
    let mut bytes = valid();
    set_u64(&mut bytes, 0x18, 0x20_1000);
    let report = check(&bytes);
    assert!(report.has_rule("ENTRY-EXEC"), "{:?}", report.findings);
}

#[test]
fn overlapping_loads_are_refused() {
    let mut bytes = valid();
    set_u64(&mut bytes, phdr_at(1, 8), 0x1080);
    set_u64(&mut bytes, phdr_at(1, 16), 0x20_0080);
    let report = check(&bytes);
    assert!(report.has_rule("SEG-OVERLAP"), "{:?}", report.findings);
}

#[test]
fn a_filesz_larger_than_memsz_is_refused() {
    let mut bytes = valid();
    set_u64(&mut bytes, phdr_at(0, 32), 0x200);
    let report = check(&bytes);
    assert!(report.has_rule("SEG-FILESZ"), "{:?}", report.findings);
}

#[test]
fn a_file_offset_that_disagrees_with_its_address_is_refused() {
    let mut bytes = valid();
    set_u64(&mut bytes, phdr_at(1, 8), 0x2100);
    let report = check(&bytes);
    assert!(report.has_rule("SEG-ALIGN"), "{:?}", report.findings);
}

#[test]
fn a_writable_load_must_also_agree_modulo_the_page() {
    let mut bytes = valid();
    set_u64(&mut bytes, phdr_at(2, 8), 0x3100);
    let report = check(&bytes);
    assert!(report.has_rule("SEG-ALIGN"), "{:?}", report.findings);
}

#[test]
fn two_read_only_loads_may_not_map_one_file_page() {
    let mut bytes = valid();
    set_u64(&mut bytes, phdr_at(1, 8), 0x1000);
    let report = check(&bytes);
    assert!(report.has_rule("SEG-FILE-PAGE"), "{:?}", report.findings);
}

#[test]
fn a_load_at_or_above_ustop_is_refused() {
    let mut bytes = valid();
    let vaddr = Machine::X86_64.ustop() - 0x1000;
    set_u64(&mut bytes, phdr_at(2, 16), vaddr);
    set_u64(&mut bytes, phdr_at(2, 40), 0x2000);
    let report = check(&bytes);
    assert!(report.has_rule("SEG-USTOP"), "{:?}", report.findings);
}

#[test]
fn a_load_past_the_file_is_refused() {
    let mut bytes = valid();
    set_u64(&mut bytes, phdr_at(2, 8), 0x3f000);
    set_u64(&mut bytes, phdr_at(2, 16), 0x20_3000);
    let report = check(&bytes);
    assert!(report.has_rule("SEG-FILE-BOUNDS"), "{:?}", report.findings);
}

#[test]
fn a_writable_private_page_above_sixteen_tib_is_refused() {
    let mut bytes = valid();
    set_u64(&mut bytes, phdr_at(2, 16), 1 << 44);
    let report = check(&bytes);
    assert!(report.has_rule("SEG-KEY-LIMIT"), "{:?}", report.findings);
}

#[test]
fn an_image_without_an_executable_load_is_refused() {
    let mut bytes = valid();
    set_u32(&mut bytes, phdr_at(0, 4), PF_R);
    let report = check(&bytes);
    assert!(report.has_rule("ENTRY-EXEC"), "{:?}", report.findings);
}

#[test]
fn more_than_sixteen_loads_are_refused() {
    let mut loads = Vec::new();
    for index in 0..17u64 {
        loads.push(load(PF_R, 0x1000 + index * 0x1000, 0x20_0000 + index * 0x1000, 0x100, 0x100));
    }
    loads[0].flags = PF_R | PF_X;
    let bytes = build_elf(EM_X86_64, ET_EXEC, 0x20_0000, &loads, &["_start"]);
    let report = check(&bytes);
    assert!(report.has_rule("SEG-COUNT"), "{:?}", report.findings);
}

#[test]
fn a_short_header_is_refused() {
    let report = check(&valid()[..EHDR - 1]);
    assert!(report.has_rule("ELF-TRUNCATED"), "{:?}", report.findings);
}

#[test]
fn a_non_elf64_class_is_refused() {
    let mut bytes = valid();
    bytes[4] = 1;
    let report = check(&bytes);
    assert!(report.has_rule("ELF-CLASS"), "{:?}", report.findings);
}

#[test]
fn big_endian_data_is_refused() {
    let mut bytes = valid();
    bytes[5] = 2;
    let report = check(&bytes);
    assert!(report.has_rule("ELF-DATA"), "{:?}", report.findings);
}

#[test]
fn an_unknown_machine_is_refused() {
    let mut bytes = valid();
    set_u16(&mut bytes, 0x12, 243);
    let report = check(&bytes);
    assert!(report.has_rule("ELF-MACHINE"), "{:?}", report.findings);
}

#[test]
fn apex_and_classic_ape_symbols_together_are_refused() {
    let bytes =
        build_elf(EM_X86_64, ET_EXEC, 0x20_0000, &valid_loads(), &["r9_segattach", "_main"]);
    let report = check(&bytes);
    assert!(report.has_rule("RUNTIME-MIX"), "{:?}", report.findings);
}

#[test]
fn an_apex_only_binary_is_not_mixed() {
    let bytes = build_elf(EM_X86_64, ET_EXEC, 0x20_0000, &valid_loads(), &["r9_segattach"]);
    let report = check(&bytes);
    assert!(!report.has_rule("RUNTIME-MIX"), "{:?}", report.findings);
    assert!(report.is_ok(), "{:?}", report.findings);
}

#[test]
fn a_classic_ape_only_binary_is_not_mixed() {
    let bytes = build_elf(EM_X86_64, ET_EXEC, 0x20_0000, &valid_loads(), &["_main"]);
    let report = check(&bytes);
    assert!(!report.has_rule("RUNTIME-MIX"), "{:?}", report.findings);
    assert!(report.is_ok(), "{:?}", report.findings);
}

#[test]
fn a_missing_symbol_table_warns_that_mixing_cannot_be_checked() {
    let mut bytes = valid();
    set_u64(&mut bytes, 0x28, 0);
    set_u16(&mut bytes, 0x3c, 0);
    let report = check(&bytes);
    assert!(report.is_ok(), "{:?}", report.findings);
    assert!(report.has_rule("SYMS-ABSENT"), "{:?}", report.findings);
    assert_eq!(report.warning_count(), 1);
}

#[test]
fn truncation_never_panics() {
    let bytes = valid();
    for length in (0..bytes.len()).step_by(7) {
        let _ = check(&bytes[..length]);
    }
}

#[test]
fn header_fields_are_read_from_the_little_endian_header() {
    let bytes = valid();
    assert_eq!(u16_at(&bytes, 0x12), EM_X86_64);
    assert_eq!(u64_at(&bytes, 0x18), 0x20_0000);
    assert_eq!(u16_at(&bytes, 0x38), 3);
}
