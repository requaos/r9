//! ELF64: what a static executable's program headers state, as the image
//! table takes it (plan 09-18).
//!
//! The reader is the kernel's whole knowledge of the format: the 64-byte
//! header, the program header table, and the loadable segments they name.
//! It reads no section table, no symbols and no relocations — a process
//! image needs none, and a shipped binary keeps its symbols for other
//! readers.  Every other program header type is skipped, except the three
//! r9 cannot run, which are refused by name.
//!
//! A load is one segment: the bytes the image holds for it, and zeros to
//! its end in memory.  No break ever moves in one, because an ELF's heap
//! begins at the page after the whole image ([`Image::heap_floor`]), as
//! Linux places it, whatever segment reaches highest.  An a.out's bss is
//! its heap, which a break may cut: that format's own rule, in the builder
//! that reads its header.

use alloc::vec::Vec;

use crate::Result;
use crate::image::{Image, ImageSeg};

/// The image's first four bytes.
pub const MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
/// The ELF64 header's size.
pub const HEADER_SIZE: usize = 64;
/// One program header's size.
pub const PHDR_SIZE: usize = 56;
/// The most program headers one image lists; more is refused.
pub const MAX_PHDRS: usize = 64;

const ET_EXEC: u16 = 2;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_TLS: u32 = 7;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

/// The machine an ELF64 was linked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Machine {
    /// x86-64 (`EM_X86_64`, 62).
    X86_64,
    /// AArch64 (`EM_AARCH64`, 183).
    Aarch64,
}

impl Machine {
    const fn code(self) -> u16 {
        match self {
            Machine::X86_64 => 62,
            Machine::Aarch64 => 183,
        }
    }
}

/// The ELF header's facts an exec reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// `e_entry`: where the process starts.
    pub entry: usize,
    /// `e_phoff`: the program header table's first byte in the image.
    pub table_at: usize,
    /// `e_phentsize`: one program header's bytes.
    pub phdr_size: usize,
    /// `e_phnum`: how many program headers the table holds.
    pub phdrs: usize,
}

impl Header {
    /// The table's place in the image: its first byte and its length —
    /// what an exec reads through its byte source's window.
    pub fn table(&self) -> (usize, usize) {
        (self.table_at, self.phdrs.saturating_mul(self.phdr_size))
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut w = [0u8; 8];
    w.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(w)
}

/// Parse the image's first [`HEADER_SIZE`] bytes, for `machine`: a static
/// executable of that machine and no other kind.  The bytes past the
/// magic are this function's to judge — an exec sniffs the magic to know
/// which reader to call.
pub fn parse_header(head: &[u8], machine: Machine) -> Result<Header> {
    if head.len() < HEADER_SIZE {
        return Err("exec: short ELF64 header");
    }
    // EI_CLASS is 2 (64-bit) and EI_VERSION is 1; the magic is the caller's.
    if head[..4] != MAGIC || head[4] != 2 || head[6] != 1 {
        return Err("exec: not an ELF64 image");
    }
    // EI_DATA: 1 is two's-complement little-endian.
    if head[5] != 1 {
        return Err("exec: not a little-endian ELF64");
    }
    match u16_at(head, 0x10) {
        ET_EXEC => {}
        // A position-independent executable relocates itself on entry;
        // r9 links its programs where they run.
        3 => return Err("exec: a position-independent executable (ET_DYN)"),
        _ => return Err("exec: not an executable"),
    }
    if u16_at(head, 0x12) != machine.code() {
        return Err("exec: an ELF64 for another machine");
    }
    // e_version.
    if u32_at(head, 0x14) != 1 {
        return Err("exec: not an ELF64 image");
    }
    let phdr_size = u16_at(head, 0x36) as usize;
    let phdrs = u16_at(head, 0x38) as usize;
    if phdrs > MAX_PHDRS {
        return Err("exec: too many program headers");
    }
    if phdr_size < PHDR_SIZE {
        return Err("exec: a program header shorter than 56 bytes");
    }
    Ok(Header {
        entry: u64_at(head, 0x18) as usize,
        table_at: u64_at(head, 0x20) as usize,
        phdr_size,
        phdrs,
    })
}

/// One program header's load, as an exec reads the table one header at a
/// time: `None` for a type an image may carry and r9 skips (notes, the
/// stack's and the relay's permissions, the table itself), a segment for
/// a load, and a refusal by name for the three r9 cannot run — wherever
/// in the table they stand.  `phdr` is the header's first
/// [`PHDR_SIZE`] bytes; a longer stride is the caller's to step.
pub fn load(phdr: &[u8]) -> Result<Option<ImageSeg>> {
    if phdr.len() < PHDR_SIZE {
        return Err("exec: a program header shorter than 56 bytes");
    }
    match u32_at(phdr, 0) {
        PT_LOAD => {}
        PT_INTERP => return Err("exec: the image asks for a program interpreter (PT_INTERP)"),
        PT_DYNAMIC => return Err("exec: the image has a dynamic section (PT_DYNAMIC)"),
        PT_TLS => return Err("exec: the image has thread-local storage (PT_TLS)"),
        _ => return Ok(None),
    }
    let (exec, write) = (u32_at(phdr, 4) & PF_X != 0, u32_at(phdr, 4) & PF_W != 0);
    let va = u64_at(phdr, 16) as usize;
    let file_off = u64_at(phdr, 8) as usize;
    let file_len = u64_at(phdr, 32) as usize;
    let mem_len = u64_at(phdr, 40) as usize;
    // The format's own rules for a load, in the table's words.
    if file_len > mem_len {
        return Err("exec: segment holds more file bytes than it has room for");
    }
    if mem_len == 0 {
        return Err("exec: empty segment");
    }
    Ok(Some(ImageSeg { va, mem_len, file_off, file_len, exec, write }))
}

impl Header {
    /// Where the `i`th program header begins in the image (`None` past
    /// every address): what an exec reads through its byte source's
    /// window, one header at a time.
    pub fn phdr_at(&self, i: usize) -> Option<usize> {
        let off = (i as u64).checked_mul(self.phdr_size as u64)?;
        (self.table_at as u64).checked_add(off)?.try_into().ok()
    }
}

/// The loads a program header table names, as it lists them — `table` is
/// the image's bytes from the header's `table_at`, at least
/// [`Header::table`]'s length: one segment a load, its file bytes and
/// the room they zero-fill to.  [`image`] makes them one image.
pub fn segments(table: &[u8], header: &Header) -> Result<Vec<ImageSeg>> {
    let (_, len) = header.table();
    if table.len() < len {
        return Err("exec: truncated binary");
    }
    let mut segs = Vec::new();
    for i in 0..header.phdrs {
        if let Some(seg) = load(&table[i * header.phdr_size..])? {
            segs.push(seg);
        }
    }
    Ok(segs)
}

/// The loads of one program header table as one validated image: in
/// ascending order of address — the format lists them so, and a table's
/// own order is not trusted for it — and under [`Image::new`]'s rules
/// (each under `limit`, its file bytes inside the image, its entry in
/// its text).  An exec that reads the headers one at a time through a
/// window gathers them with [`load`] and calls this.
pub fn image(mut segs: Vec<ImageSeg>, entry: usize, file_len: u64, limit: usize) -> Result<Image> {
    segs.sort_by_key(|seg| seg.va);
    Image::new(&segs, entry, file_len, limit)
}

/// The image a whole ELF64 states, read from its bytes at once.
pub fn read(elf: &[u8], machine: Machine, limit: usize) -> Result<Image> {
    let header = parse_header(elf, machine)?;
    let (at, len) = header.table();
    let end = at.checked_add(len).ok_or("exec: truncated binary")?;
    let table = elf.get(at..end).ok_or("exec: truncated binary")?;
    image(segments(table, &header)?, header.entry, elf.len() as u64, limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::{ImageKind, MAX_IMAGE_SEGS};

    const LIMIT: usize = 0x7fff_efff_f000;
    const PF_R: u32 = 4;

    /// One program header, as a test states it.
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

    fn other(ty: u32) -> Phdr {
        Phdr { ty, flags: PF_R, offset: 0, vaddr: 0, filesz: 0, memsz: 0 }
    }

    /// An ELF64 of `machine` and `etype`, `file_len` bytes whole: the
    /// header, the program header table at 0x40, and the loads' bytes where
    /// their offsets say (zeros here: the reader looks at no byte of them).
    fn elf(machine: u16, etype: u16, entry: u64, phdrs: &[Phdr], file_len: usize) -> Vec<u8> {
        let mut out = vec![0u8; file_len.max(0x40 + phdrs.len() * PHDR_SIZE)];
        out[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1]);
        out[0x10..0x12].copy_from_slice(&etype.to_le_bytes());
        out[0x12..0x14].copy_from_slice(&machine.to_le_bytes());
        out[0x14..0x18].copy_from_slice(&1u32.to_le_bytes());
        out[0x18..0x20].copy_from_slice(&entry.to_le_bytes());
        out[0x20..0x28].copy_from_slice(&0x40u64.to_le_bytes());
        out[0x36..0x38].copy_from_slice(&(PHDR_SIZE as u16).to_le_bytes());
        out[0x38..0x3a].copy_from_slice(&(phdrs.len() as u16).to_le_bytes());
        for (i, ph) in phdrs.iter().enumerate() {
            let at = 0x40 + i * PHDR_SIZE;
            out[at..at + 4].copy_from_slice(&ph.ty.to_le_bytes());
            out[at + 4..at + 8].copy_from_slice(&ph.flags.to_le_bytes());
            out[at + 8..at + 16].copy_from_slice(&ph.offset.to_le_bytes());
            out[at + 16..at + 24].copy_from_slice(&ph.vaddr.to_le_bytes());
            out[at + 32..at + 40].copy_from_slice(&ph.filesz.to_le_bytes());
            out[at + 40..at + 48].copy_from_slice(&ph.memsz.to_le_bytes());
        }
        out
    }

    fn seg(
        va: usize,
        mem_len: usize,
        file_off: usize,
        file_len: usize,
        exec: bool,
        write: bool,
    ) -> ImageSeg {
        ImageSeg { va, mem_len, file_off, file_len, exec, write }
    }

    /// A static executable as lld links one: the text executable, the
    /// read-only data after it on its own page, the data with its zero
    /// tail, and the notes r9 skips.  A load is a segment, its tail
    /// included; the heap follows the whole image.
    #[test]
    fn a_static_executable_reads_as_the_table_takes_it() {
        let file = elf(
            62,
            2,
            0x20_0040,
            &[
                other(4), // PT_NOTE
                load(PF_R | PF_X, 0x1000, 0x20_0000, 0x2000, 0x2000),
                other(6), // PT_PHDR
                load(PF_R, 0x3000, 0x30_0000, 0x800, 0x800),
                other(0x6474_e550), // PT_GNU_EH_FRAME
                load(PF_R | PF_W, 0x4000, 0x40_0000, 0x1800, 0x2800),
                other(0x6474_e551), // PT_GNU_STACK
                other(0x6474_e552), // PT_GNU_RELRO
            ],
            0x5800,
        );
        let image = read(&file, Machine::X86_64, LIMIT).unwrap();
        assert_eq!(image.entry(), 0x20_0040);
        assert_eq!(
            image.segs(),
            &[
                seg(0x20_0000, 0x2000, 0x1000, 0x2000, true, false),
                seg(0x30_0000, 0x800, 0x3000, 0x800, false, false),
                seg(0x40_0000, 0x2800, 0x4000, 0x1800, false, true),
            ]
        );
        assert_eq!(image.page(0x20_0000).unwrap().kind, ImageKind::Exec);
        assert_eq!(image.page(0x30_0000).unwrap().kind, ImageKind::Rodata);
        assert_eq!(image.page(0x40_1000).unwrap().kind, ImageKind::Data);
        assert_eq!(
            image.page(0x40_2000).unwrap(),
            crate::image::PageInfo { kind: ImageKind::Bss, read: crate::image::PageRead::ZERO }
        );
        // The heap begins at the page after the image, whatever segment
        // reaches highest.
        assert_eq!(image.heap_floor(), 0x40_3000);
        assert!(image.is_exec(0x20_0040));
        assert!(!image.is_exec(0x30_0000));
        // The same file does not run on the other machine.
        assert_eq!(
            read(&file, Machine::Aarch64, LIMIT).unwrap_err(),
            "exec: an ELF64 for another machine"
        );
    }

    /// The zero tails and the heap.  A load of zeros alone is a segment
    /// at its load's address, holding no byte of the image; a tail is the
    /// tail of its own segment, a zero page of its leaf; nothing writable
    /// puts the heap after the image all the same.
    #[test]
    fn zero_tails_are_segments_and_the_heap_follows_the_image() {
        // Writable, with a tail that is not page-aligned, and a writable
        // load of zeros alone above it.
        let file = elf(
            62,
            2,
            0x2000,
            &[
                load(PF_R | PF_X, 0x1000, 0x2000, 0x1000, 0x1000),
                load(PF_R | PF_W, 0x2000, 0x10_0000, 0, 0x2000),
                load(PF_R | PF_W, 0x2000, 0x2000_0000, 0x800, 0x1000),
            ],
            0x2800,
        );
        let image = read(&file, Machine::X86_64, LIMIT).unwrap();
        assert_eq!(
            image.segs(),
            &[
                seg(0x2000, 0x1000, 0x1000, 0x1000, true, false),
                seg(0x10_0000, 0x2000, 0x2000, 0, false, true),
                seg(0x2000_0000, 0x1000, 0x2000, 0x800, false, true),
            ]
        );
        assert_eq!(image.heap_floor(), 0x2000_1000);

        // Read-only with a zero tail: its tail is zeros of its own leaf.
        let file = elf(
            183,
            2,
            0x1000,
            &[
                load(PF_R | PF_X, 0x1000, 0x1000, 0x1000, 0x1000),
                load(PF_R, 0x2000, 0x4000, 0x800, 0x1800),
            ],
            0x2800,
        );
        let image = read(&file, Machine::Aarch64, LIMIT).unwrap();
        assert_eq!(
            image.segs(),
            &[
                seg(0x1000, 0x1000, 0x1000, 0x1000, true, false),
                seg(0x4000, 0x1800, 0x2000, 0x800, false, false)
            ]
        );
        assert_eq!(image.page(0x4000).unwrap().read.len, 0x800);
        assert_eq!(
            image.page(0x5000).unwrap(),
            crate::image::PageInfo { kind: ImageKind::Rodata, read: crate::image::PageRead::ZERO }
        );
        assert_eq!(image.cache_key(1, 1, 1, 0x5000), None, "and no page the cache holds");
        // Nothing writable: the heap follows the image all the same.
        assert_eq!(image.heap_floor(), 0x6000);
    }

    /// The program headers may be listed out of address order, and longer
    /// than 56 bytes: the segments come out ascending, by their own
    /// fields.
    #[test]
    fn the_table_is_read_by_address_whatever_order_it_lists() {
        let mut file = elf(
            62,
            2,
            0x20_0000,
            &[
                load(PF_R | PF_W, 0x3000, 0x40_0000, 0x1000, 0x1000),
                load(PF_R, 0x2000, 0x30_0000, 0x1000, 0x1000),
                load(PF_R | PF_X, 0x1000, 0x20_0000, 0x1000, 0x1000),
            ],
            0x3f00,
        );
        // e_phentsize 64: each header padded by eight bytes, the table 24
        // bytes longer (shift the body; the table is read by its fields).
        file[0x36..0x38].copy_from_slice(&64u16.to_le_bytes());
        let mut padded = file[..0x40].to_vec();
        for ph in file[0x40..].chunks(PHDR_SIZE) {
            padded.extend_from_slice(ph);
            padded.extend_from_slice(&[0u8; 8]);
        }
        let image = read(&padded, Machine::X86_64, LIMIT).unwrap();
        assert_eq!(
            image.segs().iter().map(|seg| seg.va).collect::<Vec<_>>(),
            vec![0x20_0000, 0x30_0000, 0x40_0000]
        );
    }

    /// Every refusal is by name: the kinds r9 does not run, a header or a
    /// table the image does not whole hold, and what the table then
    /// refuses for any image.
    #[test]
    fn refusals_are_by_name() {
        let good = [load(PF_R | PF_X, 0x1000, 0x2000, 0x1000, 0x1000)];
        let err = |file: &[u8]| read(file, Machine::X86_64, LIMIT).map(|_| ()).unwrap_err();
        // The class, the byte order, the version.
        let mut file = elf(62, 2, 0x2000, &good, 0x2000);
        file[4] = 1;
        assert_eq!(err(&file), "exec: not an ELF64 image");
        let mut file = elf(62, 2, 0x2000, &good, 0x2000);
        file[5] = 2;
        assert_eq!(err(&file), "exec: not a little-endian ELF64");
        let mut file = elf(62, 2, 0x2000, &good, 0x2000);
        file[6] = 0;
        assert_eq!(err(&file), "exec: not an ELF64 image");
        let mut file = elf(62, 2, 0x2000, &good, 0x2000);
        file[0x14..0x18].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(err(&file), "exec: not an ELF64 image");
        let mut file = elf(62, 2, 0x2000, &good, 0x2000);
        file[0] = 0;
        assert_eq!(err(&file), "exec: not an ELF64 image");
        // The kinds: a shared object, a relocatable, a core file.
        for etype in [3u16, 1, 4] {
            let file = elf(62, etype, 0x2000, &good, 0x2000);
            if etype == 3 {
                assert_eq!(err(&file), "exec: a position-independent executable (ET_DYN)");
            } else {
                assert_eq!(err(&file), "exec: not an executable");
            }
        }
        // The machine.
        assert_eq!(err(&elf(183, 2, 0x2000, &good, 0x2000)), "exec: an ELF64 for another machine");
        assert_eq!(err(&elf(243, 2, 0x2000, &good, 0x2000)), "exec: an ELF64 for another machine");
        // A short header, a short program header, a table too long to list,
        // and one the image does not hold.
        let file = elf(62, 2, 0x2000, &good, 0x2000);
        assert_eq!(err(&file[..63]), "exec: short ELF64 header");
        let mut file = elf(62, 2, 0x2000, &good, 0x2000);
        file[0x36..0x38].copy_from_slice(&55u16.to_le_bytes());
        assert_eq!(err(&file), "exec: a program header shorter than 56 bytes");
        let mut file = elf(62, 2, 0x2000, &good, 0x2000);
        file[0x38..0x3a].copy_from_slice(&(MAX_PHDRS as u16 + 1).to_le_bytes());
        assert_eq!(err(&file), "exec: too many program headers");
        let file = elf(62, 2, 0x2000, &good, 0x2000);
        assert_eq!(err(&file[..0x40 + PHDR_SIZE - 1]), "exec: truncated binary");
        let mut file = elf(62, 2, 0x2000, &good, 0x2000);
        file[0x20..0x28].copy_from_slice(&0xffff_ffff_ffff_f000u64.to_le_bytes());
        assert_eq!(err(&file), "exec: truncated binary");
        // The three program headers r9 cannot run, wherever they stand.
        for (ty, want) in [
            (PT_INTERP, "exec: the image asks for a program interpreter (PT_INTERP)"),
            (PT_DYNAMIC, "exec: the image has a dynamic section (PT_DYNAMIC)"),
            (PT_TLS, "exec: the image has thread-local storage (PT_TLS)"),
        ] {
            assert_eq!(err(&elf(62, 2, 0x2000, &[other(ty), good[0]], 0x2000)), want);
            assert_eq!(err(&elf(62, 2, 0x2000, &[good[0], other(ty)], 0x2000)), want);
        }
        // What the table refuses, for an ELF as for any image: more file
        // bytes than room, a page writable and executable, a load past the
        // limit, no load at all, an entry outside the text, a file that
        // ends before a load's bytes do, more loads than a table holds.
        assert_eq!(
            err(&elf(62, 2, 0x2000, &[load(PF_R, 0x1000, 0x4000, 0x1000, 0x800), good[0]], 0x2000)),
            "exec: segment holds more file bytes than it has room for"
        );
        assert_eq!(
            err(&elf(
                62,
                2,
                0x2000,
                &[load(PF_R | PF_W | PF_X, 0x1000, 0x2000, 0x1000, 0x1000)],
                0x2000
            )),
            "exec: segment is writable and executable"
        );
        assert_eq!(
            err(&elf(
                62,
                2,
                0x2000,
                &[good[0], load(PF_R, 0x1000, LIMIT as u64, 0x1000, 0x2000)],
                0x2000
            )),
            "exec: image exceeds USTOP"
        );
        assert_eq!(err(&elf(62, 2, 0x2000, &[], 0)), "exec: image has no segments");
        assert_eq!(err(&elf(62, 2, 0x2000, &[other(4)], 0)), "exec: image has no segments");
        assert_eq!(
            err(&elf(62, 2, 0x3000, &good, 0x2000)),
            "exec: entry outside an executable segment"
        );
        assert_eq!(
            err(&elf(62, 2, 0x2000, &[load(PF_R | PF_W, 0x1000, 0x2000, 0x1000, 0x1000)], 0x2000)),
            "exec: entry outside an executable segment"
        );
        assert_eq!(err(&elf(62, 2, 0x2000, &good, 0)), "exec: truncated binary");
        let many = [load(PF_R | PF_X, 0x1000, 0x2000, 0x1000, 0x1000); MAX_IMAGE_SEGS + 1];
        assert_eq!(err(&elf(62, 2, 0x2000, &many, 0x2000)), "exec: too many loadable segments");
        // An empty load is no segment an image can hold.
        assert_eq!(
            err(&elf(62, 2, 0x2000, &[good[0], load(PF_R | PF_W, 0x1000, 0x4000, 0, 0)], 0x2000)),
            "exec: empty segment"
        );
    }

    /// The two-step read an exec does through its byte source's window:
    /// the header, then the table by the place the header names, then the
    /// same image.
    #[test]
    fn a_header_and_its_table_read_in_two_steps() {
        let file = elf(
            62,
            2,
            0x20_0000,
            &[
                other(4),
                load(PF_R | PF_X, 0x1000, 0x20_0000, 0x1000, 0x1000),
                other(0x6474_e551),
                load(PF_R | PF_W, 0x2000, 0x30_0000, 0x800, 0x1800),
            ],
            0x2800,
        );
        let header = parse_header(&file[..HEADER_SIZE], Machine::X86_64).unwrap();
        assert_eq!(header.table(), (0x40, 4 * PHDR_SIZE));
        let (at, len) = header.table();
        let segs = segments(&file[at..at + len], &header).unwrap();
        let image = Image::new(&segs, header.entry, file.len() as u64, LIMIT).unwrap();
        assert_eq!(image.segs(), read(&file, Machine::X86_64, LIMIT).unwrap().segs());
        // The table slice shorter than the header says.
        assert_eq!(
            segments(&file[at..at + len - 1], &header).unwrap_err(),
            "exec: truncated binary"
        );
        assert_eq!(
            parse_header(&file[..HEADER_SIZE], Machine::Aarch64).unwrap_err(),
            "exec: an ELF64 for another machine"
        );
    }
}
