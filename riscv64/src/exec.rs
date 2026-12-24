//! RISC-V ELF64 loader, exec replacement, stack/Tos seeding and initrd root
//! file reading.

use alloc::vec;
use alloc::vec::Vec;

use port::Result;

use crate::dma;
use crate::proc::{Proc, SegKind, Segments, UserSpace};
use crate::trap::TrapFrame;
use crate::vm;

pub const ELF_MACHINE_RISCV: u16 = 243;
const ET_EXEC: u16 = 2;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_TLS: u32 = 7;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

pub const USTACKTOP: usize = vm::USER_STACK_TOP as usize;
pub const USTOP: usize = vm::USTOP as usize;
const TOS_SIZE: usize = 88;
const TOS_CYCLEFREQ: usize = 40;
const STACK_EAGER_PAGES: usize = 64;
const ALIGN_PAGE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElfSegment {
    pub va: u64,
    pub mem_len: u64,
    pub file_off: u64,
    pub file_len: u64,
    pub exec: bool,
    pub write: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElfImage {
    pub entry: u64,
    pub segments: Vec<ElfSegment>,
}

fn u16_at(b: &[u8], off: usize) -> Option<u16> {
    b.get(off..off + 2).map(|s| u16::from_le_bytes(s.try_into().unwrap()))
}

fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    b.get(off..off + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()))
}

fn u64_at(b: &[u8], off: usize) -> Option<u64> {
    b.get(off..off + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap()))
}

pub fn parse_elf(elf: &[u8]) -> Result<ElfImage> {
    if elf.len() < 64 || &elf[0..4] != b"\x7fELF" {
        return Err("exec: not an ELF64 image");
    }
    if elf[4] != 2 || elf[5] != 1 || elf[6] != 1 {
        return Err("exec: unsupported ELF class/encoding/version");
    }
    if u16_at(elf, 0x10) != Some(ET_EXEC) {
        return Err("exec: not an ET_EXEC ELF");
    }
    if u16_at(elf, 0x12) != Some(ELF_MACHINE_RISCV) {
        return Err("exec: not a riscv64 ELF");
    }
    if u32_at(elf, 0x14) != Some(1) {
        return Err("exec: bad ELF version");
    }
    let entry = u64_at(elf, 0x18).ok_or("exec: short ELF header")?;
    let phoff = u64_at(elf, 0x20).ok_or("exec: short ELF header")? as usize;
    let phentsize = u16_at(elf, 0x36).ok_or("exec: short ELF header")? as usize;
    let phnum = u16_at(elf, 0x38).ok_or("exec: short ELF header")? as usize;
    if phentsize < 56 || phnum > 32 {
        return Err("exec: invalid program header table");
    }
    let table_len = phentsize.checked_mul(phnum).ok_or("exec: program header overflow")?;
    let table = elf
        .get(phoff..phoff.checked_add(table_len).ok_or("exec: program header overflow")?)
        .ok_or("exec: truncated program header table")?;

    let mut segments = Vec::new();
    for i in 0..phnum {
        let ph = &table[i * phentsize..i * phentsize + 56];
        let p_type = u32_at(ph, 0).unwrap();
        match p_type {
            PT_LOAD => {}
            PT_INTERP => return Err("exec: PT_INTERP is not supported"),
            PT_DYNAMIC => return Err("exec: PT_DYNAMIC is not supported"),
            PT_TLS => return Err("exec: PT_TLS is not supported"),
            _ => continue,
        }
        let flags = u32_at(ph, 4).unwrap();
        let off = u64_at(ph, 8).unwrap();
        let va = u64_at(ph, 16).unwrap();
        let file_len = u64_at(ph, 32).unwrap();
        let mem_len = u64_at(ph, 40).unwrap();
        if file_len > mem_len || mem_len == 0 {
            return Err("exec: invalid segment sizes");
        }
        if off.checked_add(file_len).map_or(true, |end| end > elf.len() as u64) {
            return Err("exec: segment file range out of bounds");
        }
        let exec = flags & PF_X != 0;
        let write = flags & PF_W != 0;
        if exec && write {
            return Err("exec: segment is both writable and executable");
        }
        let end = va.checked_add(mem_len).ok_or("exec: segment overflow")?;
        if va < vm::USER_BASE || end > vm::USTOP {
            return Err("exec: segment outside the user image window");
        }
        let first_page = va & !(vm::PAGE_SIZE_U64 - 1);
        let last_page = (end + vm::PAGE_SIZE_U64 - 1) & !(vm::PAGE_SIZE_U64 - 1);
        for prev in &segments {
            let p: &ElfSegment = prev;
            let prev_end = p.va + p.mem_len;
            let p_first = p.va & !(vm::PAGE_SIZE_U64 - 1);
            let p_last = (prev_end + vm::PAGE_SIZE_U64 - 1) & !(vm::PAGE_SIZE_U64 - 1);
            if first_page < p_last && p_first < last_page {
                return Err("exec: overlapping segment pages");
            }
        }
        segments.push(ElfSegment { va, mem_len, file_off: off, file_len, exec, write });
    }
    if segments.is_empty() {
        return Err("exec: no loadable segments");
    }
    if !segments.iter().any(|s| entry >= s.va && entry < s.va + s.mem_len) {
        return Err("exec: entry outside loadable segments");
    }
    Ok(ElfImage { entry, segments })
}

/// Map and copy every segment into a fresh user address space.
pub fn load_into(space: &mut UserSpace, image: &ElfImage, bytes: &[u8]) -> Result<()> {
    for seg in &image.segments {
        let (flags, kind) = if seg.exec {
            (vm::Flags::user_rx(), SegKind::Text)
        } else if seg.write {
            (vm::Flags::user_rw(), SegKind::Data)
        } else {
            (vm::Flags::user_ro(), SegKind::Rodata)
        };
        let end = seg.va + seg.mem_len;
        let file_end = seg.va + seg.file_len;
        let first = seg.va & !(vm::PAGE_SIZE_U64 - 1);
        let last = (end + vm::PAGE_SIZE_U64 - 1) & !(vm::PAGE_SIZE_U64 - 1);
        let mut page = first;
        while page < last {
            let pa = space.map_new_page(page, flags, kind)?;
            let copy_start = page.max(seg.va);
            let copy_end = (page + vm::PAGE_SIZE_U64).min(file_end);
            if copy_start < copy_end {
                let len = (copy_end - copy_start) as usize;
                let file_at = (seg.file_off + (copy_start - seg.va)) as usize;
                let data = bytes
                    .get(file_at..file_at + len)
                    .ok_or("exec: truncated segment bytes")?;
                dma::write_bytes(pa, (copy_start - page) as usize, data);
            }
            page += vm::PAGE_SIZE_U64;
        }
    }
    Ok(())
}

fn write_stack_bytes(space: &UserSpace, va: u64, bytes: &[u8]) -> Result<()> {
    space.write_bytes(va, bytes)
}

fn seed_stack_and_tos(space: &mut UserSpace, args: &[&[u8]]) -> Result<(u64, u64)> {
    if args.len() > 4096 {
        return Err("exec: too many args");
    }
    let args_top = USTACKTOP - ALIGN_PAGE;
    let floor = USTACKTOP - STACK_EAGER_PAGES * ALIGN_PAGE;
    for i in 0..STACK_EAGER_PAGES - 1 {
        let va = (args_top - (i + 1) * ALIGN_PAGE) as u64;
        space.map_new_page(va, vm::Flags::user_rw(), SegKind::Stack)?;
    }
    let tos_page_va = (USTACKTOP - ALIGN_PAGE) as u64;
    let tos_pa = space.map_new_page(tos_page_va, vm::Flags::user_rw(), SegKind::Tos)?;
    let tos_va = ((USTACKTOP - TOS_SIZE) & !0xf) as u64;
    let cyclefreq = crate::timer::timebase_hz();
    let off = (tos_va + TOS_CYCLEFREQ as u64 - tos_page_va) as usize;
    dma::write_bytes(tos_pa, off, &cyclefreq.to_le_bytes());

    let mut cursor = args_top;
    let mut arg_ptrs = Vec::with_capacity(args.len());
    for arg in args {
        let next = cursor
            .checked_sub(arg.len())
            .and_then(|c| c.checked_sub(1))
            .ok_or("exec: args overflow the initial stack")?;
        if next < floor {
            return Err("exec: args overflow the initial stack");
        }
        cursor = next;
        write_stack_bytes(space, cursor as u64, arg)?;
        write_stack_bytes(space, (cursor + arg.len()) as u64, &[0])?;
        arg_ptrs.push(cursor);
    }
    cursor &= !0xf;
    let argc = args.len();
    let slots = (argc + 2)
        .checked_mul(8)
        .ok_or("exec: args overflow the initial stack")?;
    let sp = cursor
        .checked_sub(slots)
        .map(|s| s & !0xf)
        .ok_or("exec: args overflow the initial stack")?;
    if sp < floor {
        return Err("exec: args overflow the initial stack");
    }
    let mut block = Vec::with_capacity(slots);
    block.extend_from_slice(&(argc as u64).to_le_bytes());
    for p in &arg_ptrs {
        block.extend_from_slice(&(*p as u64).to_le_bytes());
    }
    block.extend_from_slice(&0u64.to_le_bytes());
    write_stack_bytes(space, sp as u64, &block)?;
    Ok((sp as u64, tos_va))
}

fn build_frame(entry: u64, sp: u64, tos_va: u64) -> TrapFrame {
    let mut frame = TrapFrame::zero();
    frame.set_pc(entry);
    frame.set_sp(sp);
    frame.set_a0(tos_va);
    frame.sstatus = TrapFrame::seed_user_sstatus(crate::fpu::fp_present());
    frame
}

/// Load `bytes` into a fresh address space, seed stack/Tos and build the
/// initial user trap frame.
pub fn load_program(
    bytes: &[u8],
    argv: &[&[u8]],
    _preserve: Option<&Proc>,
) -> Result<(UserSpace, Segments, TrapFrame)> {
    let image = parse_elf(bytes)?;
    let mut space = UserSpace::new()?;
    load_into(&mut space, &image, bytes)?;
    let infos: Vec<port::image::ImageSeg> = image
        .segments
        .iter()
        .map(|s| port::image::ImageSeg {
            va: s.va as usize,
            mem_len: s.mem_len as usize,
            file_off: s.file_off as usize,
            file_len: s.file_len as usize,
            exec: s.exec,
            write: s.write,
        })
        .collect();
    let img = port::image::Image::new(&infos, image.entry as usize, bytes.len() as u64, USTOP)?;
    let heap_base = img.heap_floor();
    let heap = port::mem::VirtRange::with_end(heap_base, heap_base);
    let stack = port::mem::VirtRange::with_end(USTOP, USTACKTOP - ALIGN_PAGE);
    let tos = port::mem::VirtRange::with_end(USTACKTOP - ALIGN_PAGE, USTACKTOP);
    let (sp, tos_va) = seed_stack_and_tos(&mut space, argv)?;
    let segments = Segments { image: img, heap, stack, tos, attached: Vec::new() };
    let frame = build_frame(image.entry, sp, tos_va);
    Ok((space, segments, frame))
}

/// Replace the current process image in place.  The new image is fully
/// loaded before the old mappings are released, so an error leaves the old
/// process intact.
pub fn exec_replace(proc: &mut Proc, bytes: &[u8], argv: &[&[u8]]) -> Result<()> {
    let (new_space, new_segments, new_frame) = load_program(bytes, argv, Some(proc))?;
    // Close-on-exec fd sweep before the old namespace goes away.
    let ce = {
        let node = port::mcslock::LockNode::new();
        let mut g = proc.fd_group.lock(&node);
        g.take_cexec()
    };
    for c in ce {
        port::namec::close_chan(&c);
    }
    // Free old mappings, then install and activate the new address space.
    // The current proc keeps running after the syscall without a scheduler
    // switch, so satp must be reloaded here or the next instruction fetch
    // runs against the freed pre-exec page table.
    proc.free_user_mappings();
    let new_root = new_space.root();
    proc.space = new_space;
    crate::vm::activate(new_root);
    proc.segments = Some(new_segments);
    proc.record_argv(argv);
    proc.note_queue.clear();
    proc.notify_handler = None;
    let frame_ptr = proc.frame_ptr();
    if !frame_ptr.is_null() {
        // SAFETY: frame_ptr is the TrapFrame slot on this proc's kernel stack.
        unsafe { *frame_ptr = new_frame };
    }
    Ok(())
}

/// Read a regular file from the mounted devroot tree into memory.
pub fn read_root_file(path: &[u8]) -> Result<Vec<u8>> {
    let root = port::devroot::root().ok_or("exec: devroot not mounted")?;
    let mut cur = root.attach_root()?;
    for comp in path.split(|&b| b == b'/').filter(|c| !c.is_empty()) {
        cur = root.walk(&cur, comp)?;
    }
    let mut opened = root.open(&cur, port::dat::OEXEC)?;
    let mut out = Vec::new();
    let mut off = 0u64;
    loop {
        let mut buf = [0u8; 4096];
        let n = root.read(&mut opened, &mut buf, off)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n as usize]);
        off += n;
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Generated user self-test ELF (hand-encoded RV64IM instructions).
// ---------------------------------------------------------------------------

fn i_type(opcode: u32, rd: u32, funct3: u32, rs1: u32, imm: i32) -> u32 {
    ((imm as u32 & 0xfff) << 20)
        | (rs1 << 15)
        | (funct3 << 12)
        | (rd << 7)
        | opcode
}

fn r_type(opcode: u32, rd: u32, funct3: u32, rs1: u32, rs2: u32, funct7: u32) -> u32 {
    (funct7 << 25) | (rs2 << 20) | (rs1 << 15) | (funct3 << 12) | (rd << 7) | opcode
}

fn add(rd: u32, rs1: u32, rs2: u32) -> u32 {
    r_type(0x33, rd, 0, rs1, rs2, 0)
}

fn u_type(opcode: u32, rd: u32, imm20: u32) -> u32 {
    ((imm20 & 0xfffff) << 12) | (rd << 7) | opcode
}

fn b_type(opcode: u32, funct3: u32, rs1: u32, rs2: u32, offset: i32) -> u32 {
    let u = offset as u32;
    let b12 = (u >> 12) & 1;
    let b10_5 = (u >> 5) & 0x3f;
    let b4_1 = (u >> 1) & 0xf;
    let b11 = (u >> 11) & 1;
    (b12 << 31)
        | (b10_5 << 25)
        | (rs2 << 20)
        | (rs1 << 15)
        | (funct3 << 12)
        | (b4_1 << 8)
        | (b11 << 7)
        | opcode
}

fn addi(rd: u32, rs1: u32, imm: i32) -> u32 {
    i_type(0x13, rd, 0, rs1, imm)
}

fn slli(rd: u32, rs1: u32, shamt: u32) -> u32 {
    i_type(0x13, rd, 1, rs1, shamt as i32)
}

#[allow(dead_code)]
fn lw(rd: u32, rs1: u32, imm: i32) -> u32 {
    i_type(0x03, rd, 2, rs1, imm)
}

fn lb(rd: u32, rs1: u32, imm: i32) -> u32 {
    i_type(0x03, rd, 0, rs1, imm)
}

fn lui(rd: u32, imm20: u32) -> u32 {
    u_type(0x37, rd, imm20)
}

fn jal_zero_loop() -> u32 {
    0x0000_006f
}

const ECALL: u32 = 0x0000_0073;

const REG_A0: u32 = 10;
const REG_A1: u32 = 11;
const REG_A7: u32 = 17;
const REG_T0: u32 = 5;
const REG_T1: u32 = 6;
const REG_ZERO: u32 = 0;

const RFPROC: i32 = 1 << 4;
const SYS_EXITS: i32 = 8;
const SYS_RFORK: i32 = 19;
const SYS_AWAIT: i32 = 47;

/// Build a two-segment ELF: RX code at USER_BASE and RW scratch at
/// USER_BASE + 0x1000.  The child exits 7; the parent AWAITs, reads the
/// status into the scratch page, adds 42 and exits 49.
pub fn test_program_elf() -> Vec<u8> {
    let mut code: Vec<u32> = Vec::new();
    code.push(addi(REG_A7, REG_ZERO, SYS_RFORK)); // 0
    code.push(addi(REG_A0, REG_ZERO, RFPROC)); // 1
    code.push(ECALL); // 2
    code.push(b_type(0x63, 1, REG_A0, REG_ZERO, 20)); // 3: bnez a0, parent (+5 insns)
    code.push(addi(REG_A7, REG_ZERO, SYS_EXITS)); // 4 child
    code.push(addi(REG_A0, REG_ZERO, 7)); // 5
    code.push(ECALL); // 6
    code.push(jal_zero_loop()); // 7
    // parent (+5 instructions from branch at index 3)
    code.push(lui(REG_T0, 0x20000)); // 8 -> 0x20000000
    code.push(slli(REG_T0, REG_T0, 8)); // 9 -> 0x20_0000_0000
    code.push(lui(REG_T1, 1)); // 10 -> 0x1000 (scratch page offset)
    code.push(add(REG_T0, REG_T0, REG_T1)); // 11 -> USER_BASE+0x1000
    code.push(addi(REG_A0, REG_T0, 0)); // 12: scratch VA
    code.push(addi(REG_A1, REG_ZERO, 64)); // 13
    code.push(addi(REG_A7, REG_ZERO, SYS_AWAIT)); // 14
    code.push(ECALL); // 15
    code.push(lui(REG_T0, 0x20000)); // 16
    code.push(slli(REG_T0, REG_T0, 8)); // 17
    code.push(lui(REG_T1, 1)); // 18
    code.push(add(REG_T0, REG_T0, REG_T1)); // 19
    code.push(lb(REG_A0, REG_T0, 8)); // 20: status digit in "2 0 0 0 7"
    code.push(addi(REG_A0, REG_A0, -6)); // 21 -> 49
    code.push(addi(REG_A7, REG_ZERO, SYS_EXITS)); // 22
    code.push(ECALL); // 23
    code.push(jal_zero_loop()); // 24
    let mut code_bytes = Vec::new();
    for insn in code {
        code_bytes.extend_from_slice(&insn.to_le_bytes());
    }

    let ehdr_size = 64usize;
    let phdr_size = 56usize;
    let code_off = 0x1000usize;
    let scratch_off = (code_off + code_bytes.len() + 0x3f) & !0x3f;
    let total = scratch_off + 64;
    let mut elf = vec![0u8; total];
    elf[0..4].copy_from_slice(b"\x7fELF");
    elf[4] = 2; // ELFCLASS64
    elf[5] = 1; // ELFDATA2LSB
    elf[6] = 1; // EV_CURRENT
    elf[0x10..0x12].copy_from_slice(&ET_EXEC.to_le_bytes());
    elf[0x12..0x14].copy_from_slice(&ELF_MACHINE_RISCV.to_le_bytes());
    elf[0x14..0x18].copy_from_slice(&1u32.to_le_bytes());
    elf[0x18..0x20].copy_from_slice(&vm::USER_BASE.to_le_bytes());
    elf[0x20..0x28].copy_from_slice(&(ehdr_size as u64).to_le_bytes());
    elf[0x34..0x36].copy_from_slice(&(ehdr_size as u16).to_le_bytes());
    elf[0x36..0x38].copy_from_slice(&(phdr_size as u16).to_le_bytes());
    elf[0x38..0x3a].copy_from_slice(&2u16.to_le_bytes());

    let write_ph = |elf: &mut [u8], idx: usize, flags: u32, off: u64, va: u64, sz: u64| {
        let at = ehdr_size + idx * phdr_size;
        elf[at..at + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
        elf[at + 4..at + 8].copy_from_slice(&flags.to_le_bytes());
        elf[at + 8..at + 16].copy_from_slice(&off.to_le_bytes());
        elf[at + 16..at + 24].copy_from_slice(&va.to_le_bytes());
        elf[at + 24..at + 32].copy_from_slice(&va.to_le_bytes());
        elf[at + 32..at + 40].copy_from_slice(&sz.to_le_bytes());
        elf[at + 40..at + 48].copy_from_slice(&sz.to_le_bytes());
        elf[at + 48..at + 56].copy_from_slice(&0x1000u64.to_le_bytes());
    };
    write_ph(&mut elf, 0, PF_X, code_off as u64, vm::USER_BASE, code_bytes.len() as u64);
    write_ph(
        &mut elf,
        1,
        PF_W,
        scratch_off as u64,
        vm::USER_BASE + 0x1000,
        64,
    );
    elf[code_off..code_off + code_bytes.len()].copy_from_slice(&code_bytes);
    elf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_program_parses_with_rx_and_rw_segments() {
        let elf = test_program_elf();
        let img = parse_elf(&elf).unwrap();
        assert_eq!(img.entry, vm::USER_BASE);
        assert_eq!(img.segments.len(), 2);
        assert!(img.segments[0].exec && !img.segments[0].write);
        assert!(img.segments[1].write && !img.segments[1].exec);
        assert_eq!(img.segments[1].va, vm::USER_BASE + 0x1000);
    }

    #[test]
    fn rejects_bad_machine_and_wx_segment() {
        let mut elf = test_program_elf();
        elf[0x12..0x14].copy_from_slice(&62u16.to_le_bytes());
        assert!(parse_elf(&elf).is_err());

        let mut elf = test_program_elf();
        // Set PF_W on the RX segment.
        elf[64 + 4..64 + 8].copy_from_slice(&(PF_X | PF_W).to_le_bytes());
        assert!(parse_elf(&elf).is_err());

        let mut elf = test_program_elf();
        elf[0..4].copy_from_slice(b"NOPE");
        assert!(parse_elf(&elf).is_err());
    }

    #[test]
    fn instruction_encoders_match_known_words() {
        assert_eq!(addi(17, 0, 19), 0x0130_0893);
        assert_eq!(ECALL, 0x0000_0073);
        assert_eq!(jal_zero_loop(), 0x0000_006f);
        // bnez a0, +20: opcode|funct3|rs1 plus imm[4:1]=0b1010 at bits 11:8.
        assert_eq!(b_type(0x63, 1, 10, 0, 20), 0x63 | (1 << 12) | (10 << 15) | (10 << 8));
        assert_eq!(lui(5, 0x20000), 0x2000_02b7);
        assert_eq!(add(5, 5, 6), 0x0062_82b3);
    }
}
