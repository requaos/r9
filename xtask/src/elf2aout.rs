//! elf2aout: a static ELF linked by an r9 user linker script (`sys/src/libstd_r9/ld/`)
//! into the Plan 9 `a.out` r9's loader takes (STD-01; the loaders are
//! `x86_64/src/exec.rs` and `aarch64/src/exec.rs`, and the first Rust
//! `a.out` on r9 was the Phase 1 spike's probe).
//!
//! The header is 40 big-endian bytes (eight u32 — magic, text, data, bss,
//! syms, a vestigial entry, spsz, pcsz — and a u64 entry at 32..39), then
//! the text at file offset 40, then the data.  `text` counts the bytes
//! AFTER the header: the kernel maps the image from the text base with the
//! header included, so the entry is INITTEXT and the text ends at INITTEXT
//! plus text; data maps at the next DATA_ALIGN boundary above that, and
//! the file keeps it at offset 40 plus text.
//!
//! The ELF side, as the linker script lays it out: 40 header bytes at the
//! text base, `_start` alone at INITTEXT in its own section (the text
//! section is 16-byte aligned and the entry must be the segment's first
//! byte), the code and the read-only data after it, the data at a
//! DATA_ALIGN boundary, and the bss after that, unloaded.  The converter
//! takes the loadable segments as it finds them and refuses a layout the
//! loader would map elsewhere, by name.

use std::fmt;

/// The header's size on both architectures (`HDR_SIZE` in the loaders).
pub const HDR_SIZE: usize = 40;

const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const EM_X86_64: u16 = 62;
const EM_AARCH64: u16 = 183;

/// The two architectures r9's loader serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    Amd64,
    Arm64,
}

impl Arch {
    /// `S_MAGIC` amd64, `R_MAGIC` arm64.
    pub const fn magic(self) -> u32 {
        match self {
            Arch::Amd64 => 0x8A97,
            Arch::Arm64 => 0x8C47,
        }
    }

    /// `TEXT_MAP_BASE`: where the kernel maps the image, header included.
    pub const fn text_base(self) -> u64 {
        match self {
            Arch::Amd64 => 0x20_0000,
            Arch::Arm64 => 0x1_0000,
        }
    }

    /// `INITTEXT`: the first byte after the header.
    pub const fn entry(self) -> u64 {
        self.text_base() + HDR_SIZE as u64
    }

    /// `DATA_ALIGN`: the boundary data lands on above the text's end.
    pub const fn data_align(self) -> u64 {
        match self {
            Arch::Amd64 => 0x20_0000,
            Arch::Arm64 => 0x1_0000,
        }
    }

    /// The ELF machine type the linker emits for this architecture.
    const fn machine(self) -> u16 {
        match self {
            Arch::Amd64 => EM_X86_64,
            Arch::Arm64 => EM_AARCH64,
        }
    }

    /// The directory and target names r9 uses (`x86_64`, `aarch64`).
    pub fn from_arch(arch: crate::Arch) -> Result<Arch, Error> {
        match arch {
            crate::Arch::X86_64 => Ok(Arch::Amd64),
            crate::Arch::Aarch64 => Ok(Arch::Arm64),
            crate::Arch::Riscv64 => Err(Error::Layout(
                "riscv64 has no a.out loader on r9: elf2aout serves x86-64 and aarch64".into(),
            )),
        }
    }
}

/// Why a file is not an `a.out` this converter can write.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a little-endian ELF64 executable of this architecture.
    NotElf(String),
    /// A layout the loader would map somewhere else than the file says.
    Layout(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotElf(m) => write!(f, "elf2aout: not an ELF64 I can read: {m}"),
            Error::Layout(m) => write!(
                f,
                "elf2aout: {m} (link with the r9 user linker script, sys/src/libstd_r9/ld/)"
            ),
        }
    }
}

impl std::error::Error for Error {}

/// One loadable segment of the ELF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Segment {
    vaddr: u64,
    executable: bool,
    writable: bool,
    offset: usize,
    filesz: usize,
    memsz: usize,
}

fn u16_at(elf: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([elf[at], elf[at + 1]])
}

fn u32_at(elf: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([elf[at], elf[at + 1], elf[at + 2], elf[at + 3]])
}

fn u64_at(elf: &[u8], at: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&elf[at..at + 8]);
    u64::from_le_bytes(b)
}

/// The ELF header's facts this needs, checked against `arch`.
fn header(elf: &[u8], arch: Arch) -> Result<(u64, usize, usize, usize), Error> {
    let not_elf = |m: &str| Err(Error::NotElf(m.to_string()));
    if elf.len() < 64 || &elf[..4] != b"\x7fELF" {
        return not_elf("no ELF magic");
    }
    if elf[4] != 2 || elf[5] != 1 {
        return not_elf("not a little-endian ELF64");
    }
    if u16_at(elf, 0x10) != 2 {
        return not_elf("not an executable (ET_EXEC): build without position independence");
    }
    let machine = u16_at(elf, 0x12);
    if machine != arch.machine() {
        return not_elf(&format!("machine type {machine}, wanted {}", arch.machine()));
    }
    let entry = u64_at(elf, 0x18);
    let phoff = u64_at(elf, 0x20) as usize;
    let phentsize = u16_at(elf, 0x36) as usize;
    let phnum = u16_at(elf, 0x38) as usize;
    if phnum == 0 || phentsize < 56 || phoff + phnum * phentsize > elf.len() {
        return not_elf("the program header table is missing or truncated");
    }
    Ok((entry, phoff, phentsize, phnum))
}

fn segments(elf: &[u8], phoff: usize, phentsize: usize, phnum: usize) -> Vec<Segment> {
    let mut out = Vec::new();
    for i in 0..phnum {
        let at = phoff + i * phentsize;
        if u32_at(elf, at) != PT_LOAD {
            continue;
        }
        let flags = u32_at(elf, at + 4);
        out.push(Segment {
            vaddr: u64_at(elf, at + 16),
            executable: flags & PF_X != 0,
            writable: flags & PF_W != 0,
            offset: u64_at(elf, at + 8) as usize,
            filesz: u64_at(elf, at + 32) as usize,
            memsz: u64_at(elf, at + 40) as usize,
        });
    }
    out.sort_by_key(|s| s.vaddr);
    out
}

/// Convert `elf` to the `a.out` `arch`'s loader takes.
pub fn convert(elf: &[u8], arch: Arch) -> Result<Vec<u8>, Error> {
    let layout = |m: String| Err(Error::Layout(m));
    let lay = Error::Layout;
    let (entry, phoff, phentsize, phnum) = header(elf, arch)?;
    let segs = segments(elf, phoff, phentsize, phnum);
    if segs.is_empty() {
        return layout("no loadable segments".into());
    }

    // The image starts at the text base with the header's 40 placeholder
    // bytes; the entry is INITTEXT.
    let first = &segs[0];
    if first.vaddr != arch.text_base() {
        return layout(format!(
            "the first segment is at {:#x}, wanted the text base {:#x}",
            first.vaddr, arch.text_base()
        ));
    }
    if first.writable || first.executable || first.filesz != HDR_SIZE {
        return layout(format!(
            "the header's placeholder at {:#x} is not the linker script's 40 read-only bytes",
            first.vaddr
        ));
    }
    if entry != arch.entry() {
        return layout(format!(
            "the entry is {entry:#x}, wanted INITTEXT {:#x} (_start alone, first in the text)",
            arch.entry()
        ));
    }

    // The data: the first writable segment, on its boundary — or none,
    // for a program with no writable static (plan 09-05's raw `segtest`):
    // its data and bss are then empty, at the address the loader maps
    // data anyway.
    let data = segs.iter().find(|s| s.writable);
    if let Some(data) = data {
        if data.memsz < data.filesz {
            return layout("the data segment's memory size is below its file size".into());
        }
        if segs.iter().any(|s| s.vaddr > data.vaddr) {
            return layout(format!(
                "a segment lies after the data at {:#x}: the a.out has text and data only",
                segs.iter().filter(|s| s.vaddr > data.vaddr).map(|s| s.vaddr).min().unwrap()
            ));
        }
    }

    // The text payload: every non-writable segment from INITTEXT up to
    // the data, when there is one (the code and the read-only data), in
    // address order.  The header's 40 bytes at the text base are
    // skipped: the header replaces them.
    let mut text: Vec<u8> = Vec::new();
    let mut next = arch.entry();
    for seg in &segs {
        if seg.writable
            || data.is_some_and(|data| seg.vaddr >= data.vaddr)
            || seg.vaddr < arch.entry()
        {
            continue;
        }
        if seg.vaddr > next {
            text.resize(text.len() + (seg.vaddr - next) as usize, 0);
        } else if seg.vaddr < next {
            return layout(format!(
                "the segment at {:#x} overlaps the one before it",
                seg.vaddr
            ));
        }
        let end = seg.offset.checked_add(seg.filesz).filter(|e| *e <= elf.len());
        let Some(end) = end else {
            return layout(format!(
                "the segment at {:#x} runs past the end of the file",
                seg.vaddr
            ));
        };
        text.extend_from_slice(&elf[seg.offset..end]);
        next = seg.vaddr + seg.filesz as u64;
    }
    if text.is_empty() {
        return layout("empty text".into());
    }
    let text_len = u32::try_from(text.len()).map_err(|_| lay("the text is past 4 GiB".into()))?;
    // The loader maps data at the next boundary above INITTEXT + text:
    // the file must say the same address.  (With no data segment, every
    // segment is in the text, so nothing can lie at that boundary.)
    let want_data = (arch.entry() + text.len() as u64).div_ceil(arch.data_align()) * arch.data_align();
    let (data_vaddr, data_filesz, data_memsz, data_offset) = match data {
        Some(data) => (data.vaddr, data.filesz, data.memsz, data.offset),
        None => (want_data, 0, 0, elf.len()),
    };
    if data_vaddr != want_data {
        return layout(format!(
            "the data is at {data_vaddr:#x}, and the loader would map it at {want_data:#x}",
        ));
    }
    let data_len =
        u32::try_from(data_filesz).map_err(|_| lay("the data is past 4 GiB".into()))?;
    let bss = u32::try_from(data_memsz - data_filesz)
        .map_err(|_| lay("the bss is past 4 GiB".into()))?;
    let data_end = data_offset.checked_add(data_filesz).filter(|e| *e <= elf.len());
    let Some(data_end) = data_end else {
        return layout("the data segment runs past the end of the file".into());
    };

    let mut out = Vec::with_capacity(HDR_SIZE + text.len() + data_filesz);
    out.extend_from_slice(&arch.magic().to_be_bytes());
    out.extend_from_slice(&text_len.to_be_bytes());
    out.extend_from_slice(&data_len.to_be_bytes());
    out.extend_from_slice(&bss.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes()); // syms: exec never pages them in
    out.extend_from_slice(&(entry as u32).to_be_bytes()); // vestigial on HDR_MAGIC arches
    out.extend_from_slice(&0u32.to_be_bytes()); // spsz
    out.extend_from_slice(&0u32.to_be_bytes()); // pcsz
    out.extend_from_slice(&entry.to_be_bytes());
    debug_assert_eq!(out.len(), HDR_SIZE);
    out.extend_from_slice(&text);
    out.extend_from_slice(&elf[data_offset..data_end]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A little ELF built from loadable segments `(vaddr, flags, bytes)`
    /// and a bss tail, laid out so file offsets track addresses minus the
    /// text base — the way the linker lays a static image out.
    fn elf(arch: Arch, entry: u64, segs: &[(u64, u32, &[u8])], bss: usize) -> Vec<u8> {
        let mut out = vec![0u8; 64 + 56 * segs.len()];
        out[..6].copy_from_slice(b"\x7fELF\x02\x01");
        out[16..18].copy_from_slice(&2u16.to_le_bytes());
        out[18..20].copy_from_slice(&arch.machine().to_le_bytes());
        out[0x18..0x20].copy_from_slice(&entry.to_le_bytes());
        out[0x20..0x28].copy_from_slice(&64u64.to_le_bytes());
        out[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
        out[0x38..0x3a].copy_from_slice(&(segs.len() as u16).to_le_bytes());
        let mut offset = out.len();
        for (i, (vaddr, flags, bytes)) in segs.iter().enumerate() {
            let at = 64 + 56 * i;
            out[at..at + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
            out[at + 4..at + 8].copy_from_slice(&flags.to_le_bytes());
            out[at + 8..at + 16].copy_from_slice(&(offset as u64).to_le_bytes());
            out[at + 16..at + 24].copy_from_slice(&vaddr.to_le_bytes());
            out[at + 24..at + 32].copy_from_slice(&vaddr.to_le_bytes());
            out[at + 32..at + 40].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
            let memsz = if i == segs.len() - 1 { bytes.len() + bss } else { bytes.len() };
            out[at + 40..at + 48].copy_from_slice(&(memsz as u64).to_le_bytes());
            out.extend_from_slice(bytes);
            offset += bytes.len();
        }
        out
    }

    const R: u32 = 4;
    const RX: u32 = 5;
    const RW: u32 = 6;

    fn be32(out: &[u8], at: usize) -> u32 {
        u32::from_be_bytes([out[at], out[at + 1], out[at + 2], out[at + 3]])
    }

    #[test]
    fn amd64_text_and_data_land_where_the_loader_maps_them() {
        let entry = Arch::Amd64.entry();
        let data_va = (Arch::Amd64.entry() + 0x100).div_ceil(0x20_0000) * 0x20_0000;
        let e = elf(
            Arch::Amd64,
            entry,
            &[
                (0x20_0000, R, &[0u8; 40]),   // the header placeholder
                (entry, RX, &[0x48, 0x8b, 0x3c]), // _start: mov (%rsp),%rd…
                (entry + 0x80, R, &[0xAB; 0x80]), // rodata
                (data_va, RW, &[0x11; 0x100]),
            ],
            0x40,
        );
        let out = convert(&e, Arch::Amd64).unwrap();
        assert_eq!(be32(&out, 0), 0x8A97);
        assert_eq!(be32(&out, 4), 0x100); // text: from INITTEXT to the data's boundary
        assert_eq!(be32(&out, 8), 0x100); // data
        assert_eq!(be32(&out, 12), 0x40); // bss
        assert_eq!(u64::from_be_bytes(out[32..40].try_into().unwrap()), entry);
        assert_eq!(out.len(), HDR_SIZE + 0x100 + 0x100);
        // The first byte after the header is the entry's first instruction.
        assert_eq!(&out[HDR_SIZE..HDR_SIZE + 3], &[0x48, 0x8b, 0x3c]);
        // rodata follows the code where its address says, zero-filled between.
        assert_eq!(&out[HDR_SIZE + 0x80..HDR_SIZE + 0x88], &[0xAB; 8]);
        assert_eq!(out[HDR_SIZE + 0x10], 0);
        // Then the data, at 40 + text.
        assert_eq!(&out[HDR_SIZE + 0x100..HDR_SIZE + 0x104], &[0x11; 4]);
    }

    /// A program with no writable static (plan 09-05's raw `segtest`) has
    /// no writable segment: its data and bss are empty, the text is what
    /// it holds, and the file carries no data after it.
    #[test]
    fn a_program_with_no_writable_segment_has_empty_data_and_bss() {
        let entry = Arch::Amd64.entry();
        let e = elf(
            Arch::Amd64,
            entry,
            &[
                (0x20_0000, R, &[0u8; 40]),
                (entry, RX, &[0x48, 0x8b, 0x3c]),
                (entry + 0x80, R, &[0xAB; 0x80]),
            ],
            0,
        );
        let out = convert(&e, Arch::Amd64).unwrap();
        assert_eq!(be32(&out, 4), 0x100); // text: the code and the read-only data
        assert_eq!(be32(&out, 8), 0, "no data");
        assert_eq!(be32(&out, 12), 0, "no bss");
        assert_eq!(out.len(), HDR_SIZE + 0x100, "and nothing after it");
        assert_eq!(&out[HDR_SIZE..HDR_SIZE + 3], &[0x48, 0x8b, 0x3c]);
        assert_eq!(&out[HDR_SIZE + 0x80..HDR_SIZE + 0x88], &[0xAB; 8]);
    }

    #[test]
    fn arm64_has_its_own_magic_entry_and_data_boundary() {
        let entry = Arch::Arm64.entry();
        let data_va = 0x2_0000;
        let e = elf(
            Arch::Arm64,
            entry,
            &[(0x1_0000, R, &[0u8; 40]), (entry, RX, &[0xE1; 0x20]), (data_va, RW, &[0x7; 8])],
            16,
        );
        let out = convert(&e, Arch::Arm64).unwrap();
        assert_eq!(be32(&out, 0), 0x8C47);
        assert_eq!(be32(&out, 4), 0x20);
        assert_eq!(be32(&out, 8), 8);
        assert_eq!(be32(&out, 12), 16);
        assert_eq!(u64::from_be_bytes(out[32..40].try_into().unwrap()), 0x1_0028);
    }

    #[test]
    fn an_entry_that_is_not_inittext_is_refused() {
        let entry = Arch::Amd64.entry();
        let e = elf(Arch::Amd64, entry + 0x10, &[(0x20_0000, R, &[0; 40]), (entry, RX, &[0x90; 8])], 0);
        assert_eq!(convert(&e, Arch::Amd64), Err(Error::Layout("the entry is 0x200038, wanted INITTEXT 0x200028 (_start alone, first in the text)".into())));
    }

    #[test]
    fn an_image_not_at_the_text_base_is_refused() {
        let e = elf(Arch::Amd64, Arch::Amd64.entry(), &[(0x10_0000, RX, &[0x90; 8])], 0);
        assert!(matches!(convert(&e, Arch::Amd64), Err(Error::Layout(m)) if m.starts_with("the first segment is at 0x100000")));
    }

    #[test]
    fn data_off_its_boundary_is_refused_by_both_addresses() {
        let entry = Arch::Amd64.entry();
        let e = elf(
            Arch::Amd64,
            entry,
            &[(0x20_0000, R, &[0; 40]), (entry, RX, &[0x90; 0x10]), (0x40_0004, RW, &[1; 4])],
            0,
        );
        assert_eq!(
            convert(&e, Arch::Amd64),
            Err(Error::Layout("the data is at 0x400004, and the loader would map it at 0x400000".into()))
        );
    }

    #[test]
    fn a_segment_after_the_data_is_refused() {
        let entry = Arch::Amd64.entry();
        let e = elf(
            Arch::Amd64,
            entry,
            &[
                (0x20_0000, R, &[0; 40]),
                (entry, RX, &[0x90; 0x10]),
                (0x40_0000, RW, &[1; 4]),
                (0x40_1000, R, &[2; 4]),
            ],
            0,
        );
        assert_eq!(
            convert(&e, Arch::Amd64),
            Err(Error::Layout("a segment lies after the data at 0x401000: the a.out has text and data only".into()))
        );
    }

    #[test]
    fn a_file_that_is_not_this_architectures_elf_is_refused() {
        assert_eq!(convert(b"MZ not an elf", Arch::Amd64), Err(Error::NotElf("no ELF magic".into())));
        let mut big_endian = elf(Arch::Amd64, Arch::Amd64.entry(), &[(0x20_0000, RX, &[0x90; 8])], 0);
        big_endian[5] = 2;
        assert_eq!(convert(&big_endian, Arch::Amd64), Err(Error::NotElf("not a little-endian ELF64".into())));
        let x86 = elf(Arch::Amd64, Arch::Amd64.entry(), &[(0x20_0000, RX, &[0x90; 8])], 0);
        assert_eq!(convert(&x86, Arch::Arm64), Err(Error::NotElf("machine type 62, wanted 183".into())));
        let e = elf(Arch::Amd64, Arch::Amd64.entry(), &[(0x20_0000, RX, &[0x90; 8])], 0);
        let mut pie = e.clone();
        pie[16..18].copy_from_slice(&3u16.to_le_bytes());
        assert_eq!(convert(&pie, Arch::Amd64), Err(Error::NotElf("not an executable (ET_EXEC): build without position independence".into())));
    }

    #[test]
    fn every_riscv64_is_refused_by_name() {
        assert!(crate::elf2aout::Arch::from_arch(crate::Arch::Riscv64).is_err());
        assert_eq!(crate::elf2aout::Arch::from_arch(crate::Arch::X86_64), Ok(Arch::Amd64));
        assert_eq!(crate::elf2aout::Arch::from_arch(crate::Arch::Aarch64), Ok(Arch::Arm64));
    }
}
