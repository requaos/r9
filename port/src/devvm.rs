//! devvm — the synthetic `#V` (`/dev/vm`) hypervisor device core.
//! The tree is `/dev/vm/{clone, <id>/{ctl,mem,regs,wait,irq,dirty,snap}}`; `clone`
//! allocates an isolated VM container, and every control verb, register
//! record and VM-exit record is built and validated here.
//!
//! The wire formats are the `r9sl` client's, byte for byte:
//! [`CtlCommand`] is the line-oriented `<id>/ctl` language, [`VmExit`] is
//! the fixed 64-byte `<id>/wait` record, and [`VcpuRegs`] is the
//! architecture-tagged `<id>/regs` state.
//!
//! The hardware side is a safe [`VmHypervisor`] seam.  The host tests
//! drive the whole state machine through [`MockHypervisor`], so this
//! module carries no dependency on an arch crate.
//!
//! The qid path is
//! `((vm_id & 0x00FF_FFFF) << 8) | (node_type & 0xFF)`, and the kernel
//! owns the VM and slot id spaces (`clone` and `memmap` assign them).

#![forbid(unsafe_code)]
#![allow(clippy::duplicated_attributes)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::Result;
use crate::dat::{Chan, OMASK, ORDWR, OREAD, OWRITE, Qid};
use crate::mcslock::{Lock, LockNode};
use crate::migration_wire::{
    DIRTY_FLAG_CLEARED_ON_READ, DIRTY_FLAG_FROZEN_FINAL, DIRTY_FLAG_HAS_SHARED_SEG, DirtyDomain,
    DirtyMapHeader, DirtySegmentDesc, IRQCHIP_AARCH64_VGICV3, IRQCHIP_X86_LAPIC_IOAPIC,
    MAX_VM_VCPUS, MigArch, RoaringContainerHdr, RoaringContainerKind, SEG_FLAG_READ,
    SEG_FLAG_SHARED, SEG_FLAG_WRITE, VmStateHeader, VolatilityClass,
};
use ds::roaring::RoaringBitmap;

/// The device-table index this core takes in namec's `#V` arm.
pub use crate::dat::DEV_VM;

const QTDIR: u8 = 0x80;
const QTFILE: u8 = 0x00;

/// The node byte of the qid formula.
pub const NODE_ROOT: u8 = 0x00;
pub const NODE_CLONE: u8 = 0x01;
pub const NODE_VMDIR: u8 = 0x02;
pub const NODE_CTL: u8 = 0x03;
pub const NODE_MEM: u8 = 0x04;
pub const NODE_REGS: u8 = 0x05;
pub const NODE_WAIT: u8 = 0x06;
pub const NODE_IRQ: u8 = 0x07;
pub const NODE_DIRTY: u8 = 0x08;
pub const NODE_SNAP: u8 = 0x09;

const QID_ID_MASK: u32 = 0x00FF_FFFF;

/// Pack the 24-bit VM id above the node byte.
pub const fn qid_path(vm_id: u32, node_type: u8) -> u64 {
    (((vm_id & QID_ID_MASK) as u64) << 8) | ((node_type as u64) & 0xFF)
}

/// The VM id packed into a qid path.
pub const fn qid_vm(path: u64) -> u32 {
    ((path >> 8) & QID_ID_MASK as u64) as u32
}

/// The node type packed into a qid path.
pub const fn qid_node(path: u64) -> u8 {
    (path & 0xFF) as u8
}

/// The `<id>/wait` record length the r9sl client reads exactly.
pub const WAIT_RECORD_LEN: usize = 64;

/// The `#V` guest memory page size (EPT/Stage-2 and `memmap` alignment).
pub const PAGE_SIZE: u64 = 4096;

/// A `memmap` slot's default span: the four gigabytes `#V` gives a slot.
pub const MEM_SLOT_DEFAULT_SIZE: u64 = 1 << 32;

/// The most guest memory slots one VM may map.
pub const MAX_MEM_SLOTS: usize = 16;

/// The most VM containers one device serves.
pub const MAX_VMS: usize = 64;

/// The most vCPUs one VM may create (the migration header's bound).
pub const MAX_VCPUS: u32 = 64;

/// The largest interrupt id accepted on a line (GIC SPI/APIC IRQ space).
pub const MAX_GSI: u32 = 1023;

/// The slot may be read.
pub const MEM_FLAG_READ: u32 = 1;
/// The slot may be written.
pub const MEM_FLAG_WRITE: u32 = 2;
/// The slot may execute.
pub const MEM_FLAG_EXEC: u32 = 4;
/// The flags a normal guest RAM slot carries.
pub const MEM_FLAG_RWX: u32 = MEM_FLAG_READ | MEM_FLAG_WRITE | MEM_FLAG_EXEC;

/// The `segattach_fd` class the `<id>/mem` fd maps under.
pub const VM_SEGMENT_CLASS: &str = "vm";

/// A guest memory slot: the `memmap <slot> <gpa> <flags>` span the device
/// validates and the backend maps into EPT/Stage-2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemSlot {
    pub slot: u32,
    pub gpa: u64,
    pub size: u64,
    pub flags: u32,
}

impl MemSlot {
    /// The first GPA past the slot; only meaningful for a validated slot.
    pub const fn end(&self) -> u64 {
        self.gpa.saturating_add(self.size)
    }

    pub const fn contains(&self, gpa: u64) -> bool {
        gpa >= self.gpa && gpa < self.end()
    }

    pub const fn overlaps(&self, other: &MemSlot) -> bool {
        self.gpa < other.end() && other.gpa < self.end()
    }

    /// Whether the span is a whole number of pages.
    pub const fn page_aligned(&self) -> bool {
        self.size != 0 && self.gpa.is_multiple_of(PAGE_SIZE) && self.size.is_multiple_of(PAGE_SIZE)
    }
}

impl MemSlot {
    /// The backing descriptor userland hands to the five-argument
    /// `segattach(SG_SHARED, "vm", va, len, mem_fd)`.
    pub const fn segment_class(&self) -> &'static str {
        VM_SEGMENT_CLASS
    }
}

/// A slot plus its owning VM: what the device hands to the attach path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemBacking {
    pub vm_id: u32,
    pub slot: u32,
    pub gpa: u64,
    pub size: u64,
    pub flags: u32,
}

impl MemBacking {
    pub const fn end(&self) -> u64 {
        self.gpa.saturating_add(self.size)
    }

    pub const fn page_aligned(&self) -> bool {
        self.size != 0 && self.gpa.is_multiple_of(PAGE_SIZE) && self.size.is_multiple_of(PAGE_SIZE)
    }

    /// The `segattach_fd` class name ("vm"); the `mem_fd` identifies the
    /// slot and carries the VM's isolation.
    pub const fn segment_class(&self) -> &'static str {
        VM_SEGMENT_CLASS
    }
}

// ---------------------------------------------------------------------------
// The `<id>/ctl` language
// ---------------------------------------------------------------------------

/// One line of `<id>/ctl`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CtlCommand {
    Run,
    Pause,
    /// Kernel-side reset: re-arm vCPU 0 and drop pending exits.
    Reset,
    VcpuCreate {
        id: u32,
    },
    VcpuRun {
        id: u32,
    },
    VcpuPause {
        id: u32,
    },
    /// `memmap <slot> <gpa> <flags>`: the slot names a guest RAM span.
    Memmap {
        slot: u32,
        gpa: u64,
        flags: u32,
    },
    /// `irq <gsi>`: assert a virtual interrupt line.
    Irq {
        gsi: u32,
    },
    /// `irqline <vector> <level>`: the level-triggered form.
    IrqLine {
        vector: u32,
        level: u32,
    },
    /// `mmio-read <value>`: the answer to a pending MMIO read exit.
    MmioRead {
        value: u64,
    },
    /// `pio-read <value>`: the answer to a pending port read exit.
    PioRead {
        value: u32,
    },
    /// `dirtylog on|off`: arm or disarm guest-physical dirty tracking.
    DirtyLog {
        on: bool,
    },
    /// `quiesce`: stop every vCPU and latch the guest clock.
    Quiesce,
    /// `resume`: continue from the latched guest clock.
    Resume,
}

impl CtlCommand {
    /// The line without its newline (the r9sl client's encoding).
    pub fn to_line(&self) -> String {
        match self {
            CtlCommand::Run => String::from("run"),
            CtlCommand::Pause => String::from("pause"),
            CtlCommand::Reset => String::from("reset"),
            CtlCommand::VcpuCreate { id } => format!("vcpu create {id}"),
            CtlCommand::VcpuRun { id } => format!("vcpu run {id}"),
            CtlCommand::VcpuPause { id } => format!("vcpu pause {id}"),
            CtlCommand::Memmap { slot, gpa, flags } => {
                format!("memmap {slot} {gpa:#x} {flags}")
            }
            CtlCommand::Irq { gsi } => format!("irq {gsi}"),
            CtlCommand::IrqLine { vector, level } => format!("irqline {vector} {level}"),
            CtlCommand::MmioRead { value } => format!("mmio-read {value:#x}"),
            CtlCommand::PioRead { value } => format!("pio-read {value:#x}"),
            CtlCommand::DirtyLog { on } => {
                format!("dirtylog {}", if *on { "on" } else { "off" })
            }
            CtlCommand::Quiesce => String::from("quiesce"),
            CtlCommand::Resume => String::from("resume"),
        }
    }

    pub fn to_wire(&self) -> Vec<u8> {
        let mut bytes = self.to_line().into_bytes();
        bytes.push(b'\n');
        bytes
    }

    /// Parse one line exactly as the r9sl client writes it.
    pub fn parse(line: &str) -> Result<Self> {
        let words: Vec<&str> = line.split_ascii_whitespace().collect();
        match words.as_slice() {
            ["run"] => Ok(CtlCommand::Run),
            ["pause"] => Ok(CtlCommand::Pause),
            ["reset"] => Ok(CtlCommand::Reset),
            ["vcpu", "create", id] => Ok(CtlCommand::VcpuCreate { id: parse_u32(id)? }),
            ["vcpu", "run", id] => Ok(CtlCommand::VcpuRun { id: parse_u32(id)? }),
            ["vcpu", "pause", id] => Ok(CtlCommand::VcpuPause { id: parse_u32(id)? }),
            ["memmap", slot, gpa, flags] => Ok(CtlCommand::Memmap {
                slot: parse_u32(slot)?,
                gpa: parse_u64(gpa)?,
                flags: parse_u32(flags)?,
            }),
            ["irq", gsi] => Ok(CtlCommand::Irq { gsi: parse_u32(gsi)? }),
            ["irqline", vector, level] => {
                Ok(CtlCommand::IrqLine { vector: parse_u32(vector)?, level: parse_u32(level)? })
            }
            ["mmio-read", value] => Ok(CtlCommand::MmioRead { value: parse_u64(value)? }),
            ["pio-read", value] => Ok(CtlCommand::PioRead { value: parse_u32(value)? }),
            ["dirtylog", "on"] => Ok(CtlCommand::DirtyLog { on: true }),
            ["dirtylog", "off"] => Ok(CtlCommand::DirtyLog { on: false }),
            ["quiesce"] => Ok(CtlCommand::Quiesce),
            ["resume"] => Ok(CtlCommand::Resume),
            _ => Err("devvm: malformed ctl command"),
        }
    }
}

impl core::fmt::Display for CtlCommand {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.to_line())
    }
}

fn parse_u32(text: &str) -> Result<u32> {
    let value = parse_u64(text)?;
    u32::try_from(value).map_err(|_| "devvm: ctl value out of range")
}

fn parse_u64(text: &str) -> Result<u64> {
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).map_err(|_| "devvm: malformed ctl number")
    } else {
        text.parse().map_err(|_| "devvm: malformed ctl number")
    }
}

// ---------------------------------------------------------------------------
// The 64-byte `<id>/wait` record
// ---------------------------------------------------------------------------

/// One record from `<id>/wait`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmExit {
    MmioRead { gpa: u64, size: u8 },
    MmioWrite { gpa: u64, size: u8, value: u64 },
    PioIn { port: u16, size: u8 },
    PioOut { port: u16, size: u8, value: u32 },
    Hlt,
    Shutdown,
}

const EXIT_MMIO_READ: u32 = 1;
const EXIT_MMIO_WRITE: u32 = 2;
const EXIT_PIO_IN: u32 = 3;
const EXIT_PIO_OUT: u32 = 4;
const EXIT_HLT: u32 = 5;
const EXIT_SHUTDOWN: u32 = 6;

impl VmExit {
    /// The exact little-endian 64-byte record the r9sl client decodes.
    pub fn encode(&self) -> [u8; WAIT_RECORD_LEN] {
        let mut out = [0u8; WAIT_RECORD_LEN];
        let (kind, size, addr, value) = match *self {
            VmExit::MmioRead { gpa, size } => (EXIT_MMIO_READ, size, gpa, 0),
            VmExit::MmioWrite { gpa, size, value } => (EXIT_MMIO_WRITE, size, gpa, value),
            VmExit::PioIn { port, size } => (EXIT_PIO_IN, size, u64::from(port), 0),
            VmExit::PioOut { port, size, value } => {
                (EXIT_PIO_OUT, size, u64::from(port), u64::from(value))
            }
            VmExit::Hlt => (EXIT_HLT, 0, 0, 0),
            VmExit::Shutdown => (EXIT_SHUTDOWN, 0, 0, 0),
        };
        out[0..4].copy_from_slice(&kind.to_le_bytes());
        out[4..8].copy_from_slice(&u32::from(size).to_le_bytes());
        out[8..16].copy_from_slice(&addr.to_le_bytes());
        out[16..24].copy_from_slice(&value.to_le_bytes());
        out
    }

    /// Decode a record, refusing a short buffer or a malformed size.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < WAIT_RECORD_LEN {
            return Err("devvm: short VM-exit record");
        }
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4"));
        let qword = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8"));
        let kind = word(0);
        let size = word(4);
        let addr = qword(8);
        let value = qword(16);
        let size8 = u8::try_from(size).map_err(|_| "devvm: malformed VM-exit record")?;
        match kind {
            EXIT_MMIO_READ => {
                if !matches!(size8, 1 | 2 | 4 | 8) {
                    return Err("devvm: malformed VM-exit record");
                }
                Ok(VmExit::MmioRead { gpa: addr, size: size8 })
            }
            EXIT_MMIO_WRITE => {
                if !matches!(size8, 1 | 2 | 4 | 8) {
                    return Err("devvm: malformed VM-exit record");
                }
                Ok(VmExit::MmioWrite { gpa: addr, size: size8, value })
            }
            EXIT_PIO_IN => {
                if !matches!(size8, 1 | 2 | 4) {
                    return Err("devvm: malformed VM-exit record");
                }
                Ok(VmExit::PioIn {
                    port: u16::try_from(addr).map_err(|_| "devvm: malformed VM-exit record")?,
                    size: size8,
                })
            }
            EXIT_PIO_OUT => {
                if !matches!(size8, 1 | 2 | 4) {
                    return Err("devvm: malformed VM-exit record");
                }
                Ok(VmExit::PioOut {
                    port: u16::try_from(addr).map_err(|_| "devvm: malformed VM-exit record")?,
                    size: size8,
                    value: u32::try_from(value).map_err(|_| "devvm: malformed VM-exit record")?,
                })
            }
            EXIT_HLT => Ok(VmExit::Hlt),
            EXIT_SHUTDOWN => Ok(VmExit::Shutdown),
            _ => Err("devvm: malformed VM-exit record"),
        }
    }
}

// ---------------------------------------------------------------------------
// The `<id>/regs` records
// ---------------------------------------------------------------------------

/// x86_64 register state, the layout `<id>/regs` carries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct X86Regs {
    pub rax: u64,
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rbp: u64,
    pub rsp: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    pub rip: u64,
    pub rflags: u64,
    pub cr0: u64,
    pub cr2: u64,
    pub cr3: u64,
    pub cr4: u64,
    pub efer: u64,
}

impl X86Regs {
    /// The state a 64-bit Linux kernel is entered with.
    pub fn long_mode(rip: u64, boot_params: u64, stack: u64) -> Self {
        Self {
            rip,
            rsi: boot_params,
            rsp: stack,
            rflags: 0x2,
            cr0: 0x8000_0001,
            cr4: 0x20,
            efer: 0x500,
            ..Self::default()
        }
    }

    fn words(&self) -> [u64; 23] {
        [
            self.rax,
            self.rbx,
            self.rcx,
            self.rdx,
            self.rsi,
            self.rdi,
            self.rbp,
            self.rsp,
            self.r8,
            self.r9,
            self.r10,
            self.r11,
            self.r12,
            self.r13,
            self.r14,
            self.r15,
            self.rip,
            self.rflags,
            self.cr0,
            self.cr2,
            self.cr3,
            self.cr4,
            self.efer,
        ]
    }

    fn from_words(words: &[u64]) -> Option<Self> {
        Some(Self {
            rax: *words.first()?,
            rbx: *words.get(1)?,
            rcx: *words.get(2)?,
            rdx: *words.get(3)?,
            rsi: *words.get(4)?,
            rdi: *words.get(5)?,
            rbp: *words.get(6)?,
            rsp: *words.get(7)?,
            r8: *words.get(8)?,
            r9: *words.get(9)?,
            r10: *words.get(10)?,
            r11: *words.get(11)?,
            r12: *words.get(12)?,
            r13: *words.get(13)?,
            r14: *words.get(14)?,
            r15: *words.get(15)?,
            rip: *words.get(16)?,
            rflags: *words.get(17)?,
            cr0: *words.get(18)?,
            cr2: *words.get(19)?,
            cr3: *words.get(20)?,
            cr4: *words.get(21)?,
            efer: *words.get(22)?,
        })
    }
}

/// aarch64 register state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arm64Regs {
    pub x: [u64; 31],
    pub sp: u64,
    pub pc: u64,
    pub pstate: u64,
}

impl Default for Arm64Regs {
    fn default() -> Self {
        Self { x: [0; 31], sp: 0, pc: 0, pstate: 0x3c5 }
    }
}

impl Arm64Regs {
    pub fn boot(pc: u64, dtb: u64, stack: u64) -> Self {
        let mut x = [0u64; 31];
        x[0] = dtb;
        Self { x, sp: stack, pc, pstate: 0x3c5 }
    }
}

/// The architecture-tagged register record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VcpuRegs {
    X86(X86Regs),
    Arm64(Arm64Regs),
}

pub const REGS_X86: u32 = 1;
pub const REGS_ARM64: u32 = 2;
pub const X86_WORDS: usize = 23;
pub const X86_RECORD_LEN: usize = 4 + X86_WORDS * 8 + 8;
pub const ARM64_RECORD_LEN: usize = 4 + 34 * 8;

impl VcpuRegs {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            VcpuRegs::X86(regs) => {
                let mut out = Vec::with_capacity(X86_RECORD_LEN);
                out.extend_from_slice(&REGS_X86.to_le_bytes());
                for word in regs.words() {
                    out.extend_from_slice(&word.to_le_bytes());
                }
                out.extend_from_slice(&[0u8; 8]);
                out
            }
            VcpuRegs::Arm64(regs) => {
                let mut out = Vec::with_capacity(ARM64_RECORD_LEN);
                out.extend_from_slice(&REGS_ARM64.to_le_bytes());
                for word in regs.x {
                    out.extend_from_slice(&word.to_le_bytes());
                }
                out.extend_from_slice(&regs.sp.to_le_bytes());
                out.extend_from_slice(&regs.pc.to_le_bytes());
                out.extend_from_slice(&regs.pstate.to_le_bytes());
                out
            }
        }
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let tag_bytes = bytes.get(0..4).ok_or("devvm: short register record")?;
        let tag = u32::from_le_bytes(tag_bytes.try_into().expect("4"));
        match tag {
            REGS_X86 => {
                if bytes.len() < X86_RECORD_LEN {
                    return Err("devvm: short register record");
                }
                let mut words = [0u64; X86_WORDS];
                for (i, word) in words.iter_mut().enumerate() {
                    let at = 4 + i * 8;
                    *word = u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8"));
                }
                X86Regs::from_words(&words)
                    .map(VcpuRegs::X86)
                    .ok_or("devvm: malformed register record")
            }
            REGS_ARM64 => {
                if bytes.len() < ARM64_RECORD_LEN {
                    return Err("devvm: short register record");
                }
                let mut x = [0u64; 31];
                for (i, word) in x.iter_mut().enumerate() {
                    let at = 4 + i * 8;
                    *word = u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8"));
                }
                let at = 4 + 31 * 8;
                let sp = u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8"));
                let pc = u64::from_le_bytes(bytes[at + 8..at + 16].try_into().expect("8"));
                let pstate = u64::from_le_bytes(bytes[at + 16..at + 24].try_into().expect("8"));
                Ok(VcpuRegs::Arm64(Arm64Regs { x, sp, pc, pstate }))
            }
            _ => Err("devvm: unknown register record tag"),
        }
    }
}

/// The architecture a register record describes.
pub const fn regs_arch(regs: &VcpuRegs) -> MigArch {
    match regs {
        VcpuRegs::X86(_) => MigArch::X86_64,
        VcpuRegs::Arm64(_) => MigArch::Aarch64,
    }
}

/// The one irqchip kind an architecture may name.
pub const fn irqchip_for(arch: MigArch) -> u16 {
    match arch {
        MigArch::X86_64 => IRQCHIP_X86_LAPIC_IOAPIC,
        MigArch::Aarch64 => IRQCHIP_AARCH64_VGICV3,
    }
}

/// The register record's wire length for a snapshot tag.
const fn snap_record_len(tag: u32) -> Option<usize> {
    match tag {
        REGS_X86 => Some(X86_RECORD_LEN),
        REGS_ARM64 => Some(ARM64_RECORD_LEN),
        _ => None,
    }
}

/// Append one 8-byte-aligned `VcpuRegs` record to a snapshot blob.
fn push_snap_record(out: &mut Vec<u8>, regs: &VcpuRegs) {
    out.extend_from_slice(&regs.encode());
    while (out.len() & 0x7) != 0 {
        out.push(0);
    }
}

/// Decode one 8-byte-aligned snapshot record and its declared architecture.
fn decode_snap_record(bytes: &[u8], arch: MigArch) -> Result<(VcpuRegs, usize)> {
    let tag_bytes = bytes.get(0..4).ok_or("devvm: short snapshot record")?;
    let tag = u32::from_le_bytes(tag_bytes.try_into().expect("4"));
    let len = snap_record_len(tag).ok_or("devvm: unknown snapshot record tag")?;
    let stride = (len + 7) & !7;
    if bytes.len() < stride {
        return Err("devvm: short snapshot record");
    }
    let regs = VcpuRegs::decode(&bytes[..len])?;
    if regs_arch(&regs) != arch {
        return Err("devvm: snapshot record does not match the header architecture");
    }
    if bytes[len..stride].iter().any(|&b| b != 0) {
        return Err("devvm: malformed snapshot padding");
    }
    Ok((regs, stride))
}

// ---------------------------------------------------------------------------
// Guest-physical dirty accumulation
// ---------------------------------------------------------------------------

/// Sorted dirty GPA pages, encoded as canonical `RoaringContainer` records.
#[derive(Default)]
struct DirtyGpaAccumulator {
    bits: RoaringBitmap,
}

impl DirtyGpaAccumulator {
    fn record_gpa(&mut self, gpa: u64) -> Result<()> {
        let page = u32::try_from(gpa / PAGE_SIZE)
            .map_err(|_| "devvm: dirty GPA exceeds 16 TiB bitmap limit")?;
        self.bits.insert(page);
        Ok(())
    }

    fn total_dirty(&self) -> u64 {
        self.bits.len()
    }

    /// Encode every container as `RoaringContainerHdr` + 8-byte-padded payload.
    fn encode_containers(&self, out: &mut Vec<u8>) -> Result<u16> {
        let mut chunks: Vec<(u32, Vec<u16>)> = Vec::new();
        for page in self.bits.iter() {
            let high = page >> 16;
            let low = (page & 0xFFFF) as u16;
            match chunks.last_mut() {
                Some((key, lows)) if *key == high => lows.push(low),
                _ => chunks.push((high, Vec::from([low]))),
            }
        }
        if chunks.len() > u16::MAX as usize {
            return Err("devvm: too many dirty containers");
        }

        for (high_key, lows) in &chunks {
            let card = lows.len();
            let card_minus_one =
                u16::try_from(card - 1).map_err(|_| "devvm: dirty container overflow")?;
            if card <= 4096 {
                let payload_len =
                    u32::try_from(card * 2).map_err(|_| "devvm: dirty container overflow")?;
                let hdr = RoaringContainerHdr {
                    high_key: *high_key,
                    kind: RoaringContainerKind::Array,
                    cardinality_minus_one: card_minus_one,
                    payload_byte_len: payload_len,
                };
                let mut hdr_bytes = [0u8; ROARING_HDR_LEN];
                hdr.encode(&mut hdr_bytes).map_err(|_| "devvm: bad dirty container")?;
                out.extend_from_slice(&hdr_bytes);
                for low in lows {
                    out.extend_from_slice(&low.to_le_bytes());
                }
                while (out.len() & 0x7) != 0 {
                    out.push(0);
                }
            } else {
                let hdr = RoaringContainerHdr {
                    high_key: *high_key,
                    kind: RoaringContainerKind::Bitmap,
                    cardinality_minus_one: card_minus_one,
                    payload_byte_len: 8192,
                };
                let mut hdr_bytes = [0u8; ROARING_HDR_LEN];
                hdr.encode(&mut hdr_bytes).map_err(|_| "devvm: bad dirty container")?;
                out.extend_from_slice(&hdr_bytes);
                let start = out.len();
                out.resize(start + 8192, 0);
                for low in lows {
                    let bit = *low as usize;
                    out[start + (bit >> 3)] |= 1u8 << (bit & 7);
                }
            }
        }
        Ok(chunks.len() as u16)
    }
}

const ROARING_HDR_LEN: usize = RoaringContainerHdr::LEN;

// ---------------------------------------------------------------------------
// The safe hypervisor seam
// ---------------------------------------------------------------------------

/// The operations a `#V` backend gives the device.  Every method is safe:
/// the arch crates keep the VMX/SVM/EL2 instructions behind these calls.
pub trait VmHypervisor {
    /// Allocate the VM's hardware context.
    fn create_vm(&mut self, vm_id: u32) -> Result<()>;
    /// Release the VM's hardware context and every mapped slot.
    fn destroy_vm(&mut self, vm_id: u32) -> Result<()>;
    /// Map one validated guest memory slot into EPT/Stage-2.
    fn map_mem_slot(&mut self, vm_id: u32, slot: &MemSlot) -> Result<()>;
    /// Read the architectural register record.
    fn read_regs(&mut self, vm_id: u32) -> Result<VcpuRegs>;
    /// Replace the architectural register record.
    fn write_regs(&mut self, vm_id: u32, regs: &VcpuRegs) -> Result<()>;
    /// Enter the guest until it exits to the host.
    fn run_vcpu_until_exit(&mut self, vm_id: u32, vcpu: u32) -> Result<VmExit>;
    /// Assert or de-assert one virtual interrupt line.
    fn inject_irq(&mut self, vm_id: u32, gsi: u32, level: bool) -> Result<()>;

    /// Arm or disarm EPT/Stage-2 dirty tracking for the VM's guest RAM.
    fn enable_dirty_log(&mut self, _vm_id: u32, _on: bool) -> Result<()> {
        Err("devvm: backend has no dirty tracking")
    }

    /// Harvest the guest-physical pages written since the last clear.  The
    /// `clear` form is the atomic test-and-clear `/dev/vm/<id>/dirty` op.
    fn harvest_dirty_gpas(&mut self, _vm_id: u32, _clear: bool) -> Result<Vec<u64>> {
        Err("devvm: backend has no dirty tracking")
    }

    /// Stop every vCPU and drain in-flight exits.
    fn quiesce_vcpus(&mut self, _vm_id: u32) -> Result<()> {
        Err("devvm: backend cannot quiesce vCPUs")
    }

    /// Continue every vCPU from the quiesced state.
    fn resume_vcpus(&mut self, _vm_id: u32) -> Result<()> {
        Err("devvm: backend cannot resume vCPUs")
    }

    /// Read one vCPU's architectural register record.  A backend with a
    /// single record keeps the `read_regs` default.
    fn read_vcpu_regs(&mut self, vm_id: u32, _vcpu: u32) -> Result<VcpuRegs> {
        self.read_regs(vm_id)
    }

    /// Replace one vCPU's architectural register record.
    fn write_vcpu_regs(&mut self, vm_id: u32, _vcpu: u32, regs: &VcpuRegs) -> Result<()> {
        self.write_regs(vm_id, regs)
    }

    /// Copy guest RAM for the `<id>/mem` node.  Backends that hand the
    /// device a frame table override these; the default refuses.
    fn read_mem(&mut self, _vm_id: u32, _gpa: u64, _out: &mut [u8]) -> Result<()> {
        Err("devvm: backend has no guest memory view")
    }

    fn write_mem(&mut self, _vm_id: u32, _gpa: u64, _data: &[u8]) -> Result<()> {
        Err("devvm: backend has no guest memory view")
    }

    /// The file-backed shared segment `<id>/mem` maps under the five-argument
    /// `segattach(SG_SHARED, "vm", va, len, mem_fd)`.  Backends that hand
    /// the device a segment override this; the default refuses.
    fn mem_segment(&mut self, _vm_id: u32) -> Option<crate::attach::SharedId> {
        None
    }
}

impl<T: VmHypervisor + ?Sized> VmHypervisor for Box<T> {
    fn create_vm(&mut self, vm_id: u32) -> Result<()> {
        (**self).create_vm(vm_id)
    }
    fn destroy_vm(&mut self, vm_id: u32) -> Result<()> {
        (**self).destroy_vm(vm_id)
    }
    fn map_mem_slot(&mut self, vm_id: u32, slot: &MemSlot) -> Result<()> {
        (**self).map_mem_slot(vm_id, slot)
    }
    fn read_regs(&mut self, vm_id: u32) -> Result<VcpuRegs> {
        (**self).read_regs(vm_id)
    }
    fn write_regs(&mut self, vm_id: u32, regs: &VcpuRegs) -> Result<()> {
        (**self).write_regs(vm_id, regs)
    }
    fn run_vcpu_until_exit(&mut self, vm_id: u32, vcpu: u32) -> Result<VmExit> {
        (**self).run_vcpu_until_exit(vm_id, vcpu)
    }
    fn inject_irq(&mut self, vm_id: u32, gsi: u32, level: bool) -> Result<()> {
        (**self).inject_irq(vm_id, gsi, level)
    }
    fn enable_dirty_log(&mut self, vm_id: u32, on: bool) -> Result<()> {
        (**self).enable_dirty_log(vm_id, on)
    }
    fn harvest_dirty_gpas(&mut self, vm_id: u32, clear: bool) -> Result<Vec<u64>> {
        (**self).harvest_dirty_gpas(vm_id, clear)
    }
    fn quiesce_vcpus(&mut self, vm_id: u32) -> Result<()> {
        (**self).quiesce_vcpus(vm_id)
    }
    fn resume_vcpus(&mut self, vm_id: u32) -> Result<()> {
        (**self).resume_vcpus(vm_id)
    }
    fn read_vcpu_regs(&mut self, vm_id: u32, vcpu: u32) -> Result<VcpuRegs> {
        (**self).read_vcpu_regs(vm_id, vcpu)
    }
    fn write_vcpu_regs(&mut self, vm_id: u32, vcpu: u32, regs: &VcpuRegs) -> Result<()> {
        (**self).write_vcpu_regs(vm_id, vcpu, regs)
    }
    fn read_mem(&mut self, vm_id: u32, gpa: u64, out: &mut [u8]) -> Result<()> {
        (**self).read_mem(vm_id, gpa, out)
    }
    fn write_mem(&mut self, vm_id: u32, gpa: u64, data: &[u8]) -> Result<()> {
        (**self).write_mem(vm_id, gpa, data)
    }
    fn mem_segment(&mut self, vm_id: u32) -> Option<crate::attach::SharedId> {
        (**self).mem_segment(vm_id)
    }
}

const MOCK_PAGE_BYTES: usize = PAGE_SIZE as usize;

struct MockVm {
    slots: BTreeMap<u32, MemSlot>,
    pages: BTreeMap<u64, Box<[u8; MOCK_PAGE_BYTES]>>,
    exits: VecDeque<VmExit>,
    regs: BTreeMap<u32, VcpuRegs>,
    irqs: Vec<(u32, bool)>,
    dirty_log: bool,
    dirty_gpas: BTreeSet<u64>,
    quiesced: bool,
}

impl MockVm {
    fn new() -> Self {
        Self {
            slots: BTreeMap::new(),
            pages: BTreeMap::new(),
            exits: VecDeque::new(),
            regs: BTreeMap::new(),
            irqs: Vec::new(),
            dirty_log: false,
            dirty_gpas: BTreeSet::new(),
            quiesced: false,
        }
    }

    /// Record the 4 KiB pages a guest write touched.
    fn mark_dirty(&mut self, gpa: u64, len: usize) {
        if !self.dirty_log || len == 0 {
            return;
        }
        let Some(last) = (len as u64 - 1).checked_add(gpa) else {
            return;
        };
        let mut page = gpa / PAGE_SIZE * PAGE_SIZE;
        loop {
            self.dirty_gpas.insert(page);
            if page >= last / PAGE_SIZE * PAGE_SIZE {
                break;
            }
            page += PAGE_SIZE;
        }
    }
}

/// A deterministic in-memory hypervisor for host tests.  Guest RAM is
/// sparse (a page appears on first write), so a four-gigabyte `memmap`
/// costs nothing until touched.
#[derive(Default)]
pub struct MockHypervisor {
    vms: BTreeMap<u32, MockVm>,
    created: usize,
    destroyed: usize,
}

impl MockHypervisor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue the next exit a `run` returns.
    pub fn push_exit(&mut self, vm_id: u32, exit: VmExit) -> Result<()> {
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        vm.exits.push_back(exit);
        Ok(())
    }

    pub fn is_live(&self, vm_id: u32) -> bool {
        self.vms.contains_key(&vm_id)
    }

    pub fn created_count(&self) -> usize {
        self.created
    }

    pub fn destroyed_count(&self) -> usize {
        self.destroyed
    }

    pub fn slots(&self, vm_id: u32) -> Option<&BTreeMap<u32, MemSlot>> {
        self.vms.get(&vm_id).map(|vm| &vm.slots)
    }

    pub fn regs(&self, vm_id: u32) -> Option<VcpuRegs> {
        self.vcpu_regs(vm_id, 0)
    }

    /// One vCPU's register record, if the test set it.
    pub fn vcpu_regs(&self, vm_id: u32, vcpu: u32) -> Option<VcpuRegs> {
        self.vms.get(&vm_id).and_then(|vm| vm.regs.get(&vcpu).copied())
    }

    /// Set one vCPU's register record (the test-side seam).
    pub fn set_vcpu_regs(&mut self, vm_id: u32, vcpu: u32, regs: &VcpuRegs) -> Result<()> {
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        vm.regs.insert(vcpu, *regs);
        Ok(())
    }

    pub fn is_quiesced(&self, vm_id: u32) -> Option<bool> {
        self.vms.get(&vm_id).map(|vm| vm.quiesced)
    }

    pub fn dirty_gpas(&self, vm_id: u32) -> Option<&BTreeSet<u64>> {
        self.vms.get(&vm_id).map(|vm| &vm.dirty_gpas)
    }

    pub fn irqs(&self, vm_id: u32) -> Option<&[(u32, bool)]> {
        self.vms.get(&vm_id).map(|vm| vm.irqs.as_slice())
    }

    pub fn take_irqs(&mut self, vm_id: u32) -> Vec<(u32, bool)> {
        self.vms.get_mut(&vm_id).map(|vm| core::mem::take(&mut vm.irqs)).unwrap_or_default()
    }

    /// A test-side guest RAM read (the `<id>/mem` contract without a Chan).
    pub fn mem_read(&mut self, vm_id: u32, gpa: u64, out: &mut [u8]) -> Result<()> {
        let vm = self.vms.get(&vm_id).ok_or("devvm: no such VM")?;
        validate_access(&vm.slots, gpa, out.len(), MEM_FLAG_READ)?;
        copy_out(&vm.pages, gpa, out);
        Ok(())
    }

    /// A test-side guest RAM write.
    pub fn mem_write(&mut self, vm_id: u32, gpa: u64, data: &[u8]) -> Result<()> {
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        validate_access(&vm.slots, gpa, data.len(), MEM_FLAG_WRITE)?;
        copy_in(&mut vm.pages, gpa, data);
        vm.mark_dirty(gpa, data.len());
        Ok(())
    }
}

impl VmHypervisor for MockHypervisor {
    fn create_vm(&mut self, vm_id: u32) -> Result<()> {
        if self.vms.contains_key(&vm_id) {
            return Err("devvm: VM already exists");
        }
        self.vms.insert(vm_id, MockVm::new());
        self.created += 1;
        Ok(())
    }

    fn destroy_vm(&mut self, vm_id: u32) -> Result<()> {
        if self.vms.remove(&vm_id).is_none() {
            return Err("devvm: no such VM");
        }
        self.destroyed += 1;
        Ok(())
    }

    fn map_mem_slot(&mut self, vm_id: u32, slot: &MemSlot) -> Result<()> {
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        validate_mem_slot(slot)?;
        if vm.slots.contains_key(&slot.slot) {
            return Err("devvm: memory slot already mapped");
        }
        if vm.slots.values().any(|other| other.overlaps(slot)) {
            return Err("devvm: overlapping guest memory slot");
        }
        vm.slots.insert(slot.slot, *slot);
        Ok(())
    }

    fn read_regs(&mut self, vm_id: u32) -> Result<VcpuRegs> {
        let vm = self.vms.get(&vm_id).ok_or("devvm: no such VM")?;
        vm.regs.get(&0).copied().ok_or("devvm: no register state")
    }

    fn write_regs(&mut self, vm_id: u32, regs: &VcpuRegs) -> Result<()> {
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        vm.regs.insert(0, *regs);
        Ok(())
    }

    fn read_vcpu_regs(&mut self, vm_id: u32, vcpu: u32) -> Result<VcpuRegs> {
        let vm = self.vms.get(&vm_id).ok_or("devvm: no such VM")?;
        vm.regs.get(&vcpu).copied().ok_or("devvm: no register state for that vCPU")
    }

    fn write_vcpu_regs(&mut self, vm_id: u32, vcpu: u32, regs: &VcpuRegs) -> Result<()> {
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        vm.regs.insert(vcpu, *regs);
        Ok(())
    }

    fn run_vcpu_until_exit(&mut self, vm_id: u32, _vcpu: u32) -> Result<VmExit> {
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        if vm.quiesced {
            return Err("devvm: vCPUs are quiesced");
        }
        vm.exits.pop_front().ok_or("devvm: no scripted VM-exit")
    }

    fn inject_irq(&mut self, vm_id: u32, gsi: u32, level: bool) -> Result<()> {
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        vm.irqs.push((gsi, level));
        Ok(())
    }

    fn enable_dirty_log(&mut self, vm_id: u32, on: bool) -> Result<()> {
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        vm.dirty_log = on;
        vm.dirty_gpas.clear();
        Ok(())
    }

    fn harvest_dirty_gpas(&mut self, vm_id: u32, clear: bool) -> Result<Vec<u64>> {
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        let gpas: Vec<u64> = vm.dirty_gpas.iter().copied().collect();
        if clear {
            vm.dirty_gpas.clear();
        }
        Ok(gpas)
    }

    fn quiesce_vcpus(&mut self, vm_id: u32) -> Result<()> {
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        if vm.quiesced {
            return Err("devvm: vCPUs are already quiesced");
        }
        vm.quiesced = true;
        Ok(())
    }

    fn resume_vcpus(&mut self, vm_id: u32) -> Result<()> {
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        if !vm.quiesced {
            return Err("devvm: vCPUs are not quiesced");
        }
        vm.quiesced = false;
        Ok(())
    }

    fn read_mem(&mut self, vm_id: u32, gpa: u64, out: &mut [u8]) -> Result<()> {
        self.mem_read(vm_id, gpa, out)
    }

    fn write_mem(&mut self, vm_id: u32, gpa: u64, data: &[u8]) -> Result<()> {
        self.mem_write(vm_id, gpa, data)
    }
}

// ---------------------------------------------------------------------------
// Guest memory helpers
// ---------------------------------------------------------------------------

fn validate_mem_slot(slot: &MemSlot) -> Result<()> {
    if slot.size == 0 {
        return Err("devvm: empty guest memory slot");
    }
    if !slot.page_aligned() {
        return Err("devvm: guest memory slot is not page aligned");
    }
    if slot.flags == 0 || slot.flags & !MEM_FLAG_RWX != 0 {
        return Err("devvm: bad guest memory flags");
    }
    if slot.gpa.checked_add(slot.size).is_none() {
        return Err("devvm: guest memory slot overflows the GPA space");
    }
    Ok(())
}

fn validate_access(
    slots: &BTreeMap<u32, MemSlot>,
    gpa: u64,
    len: usize,
    required: u32,
) -> Result<()> {
    let len64 = u64::try_from(len).map_err(|_| "devvm: guest memory access too large")?;
    let end = gpa.checked_add(len64).ok_or("devvm: guest memory access overflows")?;
    for slot in slots.values() {
        let fits = if len64 == 0 {
            gpa >= slot.gpa && gpa <= slot.end()
        } else {
            gpa >= slot.gpa && end <= slot.end()
        };
        if fits {
            if slot.flags & required == 0 {
                return Err("devvm: guest memory permission denied");
            }
            return Ok(());
        }
    }
    Err("devvm: guest memory access out of bounds")
}

fn copy_out(pages: &BTreeMap<u64, Box<[u8; MOCK_PAGE_BYTES]>>, gpa: u64, out: &mut [u8]) {
    let mut done = 0;
    while done < out.len() {
        let at = gpa + done as u64;
        let page = at / PAGE_SIZE;
        let offset = (at % PAGE_SIZE) as usize;
        let n = core::cmp::min(MOCK_PAGE_BYTES - offset, out.len() - done);
        match pages.get(&page) {
            Some(bytes) => out[done..done + n].copy_from_slice(&bytes[offset..offset + n]),
            None => out[done..done + n].fill(0),
        }
        done += n;
    }
}

fn copy_in(pages: &mut BTreeMap<u64, Box<[u8; MOCK_PAGE_BYTES]>>, gpa: u64, data: &[u8]) {
    let mut done = 0;
    while done < data.len() {
        let at = gpa + done as u64;
        let page = at / PAGE_SIZE;
        let offset = (at % PAGE_SIZE) as usize;
        let n = core::cmp::min(MOCK_PAGE_BYTES - offset, data.len() - done);
        let bytes = pages.entry(page).or_insert_with(|| Box::new([0u8; MOCK_PAGE_BYTES]));
        bytes[offset..offset + n].copy_from_slice(&data[done..done + n]);
        done += n;
    }
}

// ---------------------------------------------------------------------------
// The VM state machine
// ---------------------------------------------------------------------------

struct VmContext {
    id: u32,
    refs: usize,
    node_opens: usize,
    had_nodes: bool,
    armed: bool,
    paused: bool,
    quiesced: bool,
    dirty_log: bool,
    dirty_generation: u32,
    guest_clock: u64,
    paused_guest_clock: u64,
    arch: MigArch,
    vcpus: BTreeSet<u32>,
    slots: BTreeMap<u32, MemBacking>,
    pending: Option<VmExit>,
    delivered: Option<VmExit>,
    dirty_stream: Option<Vec<u8>>,
    snap_stream: Option<Vec<u8>>,
}

impl VmContext {
    fn new(id: u32) -> Self {
        Self {
            id,
            refs: 1,
            node_opens: 0,
            had_nodes: false,
            armed: false,
            paused: false,
            quiesced: false,
            dirty_log: false,
            dirty_generation: 0,
            guest_clock: 0,
            paused_guest_clock: 0,
            arch: host_mig_arch(),
            vcpus: BTreeSet::new(),
            slots: BTreeMap::new(),
            pending: None,
            delivered: None,
            dirty_stream: None,
            snap_stream: None,
        }
    }

    fn status_line(&self) -> Vec<u8> {
        let mut s = String::new();
        s.push_str("vm ");
        push_dec(&mut s, self.id as u64);
        s.push_str(" vcpus ");
        push_dec(&mut s, self.vcpus.len() as u64);
        s.push_str(" slots ");
        push_dec(&mut s, self.slots.len() as u64);
        s.push_str(if self.paused || self.quiesced { " paused" } else { " running" });
        if self.quiesced {
            s.push_str(" quiesced");
        }
        if self.dirty_log {
            s.push_str(" dirtylog");
        }
        s.push('\n');
        s.into_bytes()
    }
}

/// The architecture this host build reports when a VM has no registers yet.
const fn host_mig_arch() -> MigArch {
    #[cfg(target_arch = "aarch64")]
    {
        MigArch::Aarch64
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        MigArch::X86_64
    }
}

/// The synthetic `#V` device.
pub struct VmDevice<H: VmHypervisor> {
    backend: H,
    vms: BTreeMap<u32, VmContext>,
    next_vm_id: u32,
}

impl<H: VmHypervisor> VmDevice<H> {
    /// A device with no VM allocated.
    pub fn new(backend: H) -> Self {
        Self { backend, vms: BTreeMap::new(), next_vm_id: 1 }
    }

    pub fn backend(&self) -> &H {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut H {
        &mut self.backend
    }

    pub fn vm_count(&self) -> usize {
        self.vms.len()
    }

    pub fn mem_backing(&self, vm_id: u32, slot: u32) -> Option<MemBacking> {
        self.vms.get(&vm_id).and_then(|vm| vm.slots.get(&slot).copied())
    }

    pub fn mem_backings(&self, vm_id: u32) -> Option<Vec<MemBacking>> {
        self.vms.get(&vm_id).map(|vm| vm.slots.values().copied().collect())
    }

    // -- tree ---------------------------------------------------------------

    /// The `#V` root.
    pub fn attach(&self) -> Chan {
        let mut c = Chan::new(DEV_VM, Qid { path: qid_path(0, NODE_ROOT), vers: 0, typ: QTDIR }, 0);
        c.path = Vec::from(&b"#V"[..]);
        c
    }

    /// Walk one component.  Numeric names at the root open an existing
    /// VM directory; each VM exposes ctl/mem/regs/wait/irq/dirty/snap.
    pub fn walk(&self, c: &Chan, name: &[u8]) -> Result<Chan> {
        if c.qid.typ != QTDIR {
            return Err("devvm: not a directory");
        }
        if name.is_empty() || name.contains(&b'/') {
            return Err("devvm: walk takes a single name component");
        }
        let (path, typ) = match qid_node(c.qid.path) {
            NODE_ROOT => {
                if name == b"clone" {
                    (qid_path(0, NODE_CLONE), QTFILE)
                } else {
                    let Some(vm_id) = parse_dec_u32(name) else {
                        return Err("devvm: no such file");
                    };
                    if !self.vms.contains_key(&vm_id) {
                        return Err("devvm: no such VM");
                    }
                    (qid_path(vm_id, NODE_VMDIR), QTDIR)
                }
            }
            NODE_VMDIR => {
                let vm_id = qid_vm(c.qid.path);
                if !self.vms.contains_key(&vm_id) {
                    return Err("devvm: no such VM");
                }
                let node = match name {
                    b"ctl" => NODE_CTL,
                    b"mem" => NODE_MEM,
                    b"regs" => NODE_REGS,
                    b"wait" => NODE_WAIT,
                    b"irq" => NODE_IRQ,
                    b"dirty" => NODE_DIRTY,
                    b"snap" => NODE_SNAP,
                    _ => return Err("devvm: no such file"),
                };
                (qid_path(vm_id, node), QTFILE)
            }
            _ => return Err("devvm: not a directory"),
        };
        let mut nc = c.dup();
        nc.qid = Qid { path, vers: 0, typ };
        nc.path = c.path.clone();
        nc.path.push(b'/');
        nc.path.extend_from_slice(name);
        Ok(nc)
    }

    /// Open a walked chan.  Opening `clone` allocates the VM here, so
    /// every later qid in the tree carries its id.
    pub fn open(&mut self, c: &Chan, mode: u32) -> Result<Chan> {
        let node = qid_node(c.qid.path);
        let access = mode & OMASK;
        if c.qid.typ == QTDIR {
            return if access == OREAD {
                Ok(c.dup())
            } else {
                Err("devvm: directory is read-only")
            };
        }
        if node == NODE_CLONE {
            if access != OREAD && access != ORDWR {
                return Err("devvm: clone opens OREAD or ORDWR");
            }
            let vm_id = self.alloc_vm()?;
            let mut nc = c.dup();
            nc.qid = Qid { path: qid_path(vm_id, NODE_CLONE), vers: 0, typ: QTFILE };
            nc.mode = mode;
            return Ok(nc);
        }
        let vm_id = qid_vm(c.qid.path);
        let Some(vm) = self.vms.get_mut(&vm_id) else {
            return Err("devvm: no such VM");
        };
        match node {
            NODE_CTL | NODE_MEM | NODE_REGS | NODE_SNAP if access == OREAD || access == ORDWR => {}
            NODE_WAIT | NODE_DIRTY if access == OREAD => {}
            NODE_IRQ if access == OWRITE || access == ORDWR => {}
            NODE_CTL | NODE_MEM | NODE_REGS | NODE_SNAP => {
                return Err("devvm: file opens OREAD or ORDWR");
            }
            NODE_WAIT | NODE_DIRTY => return Err("devvm: file opens OREAD"),
            NODE_IRQ => return Err("devvm: irq opens OWRITE"),
            _ => return Err("devvm: not a file"),
        }
        vm.refs += 1;
        vm.node_opens += 1;
        vm.had_nodes = true;
        let mut nc = c.dup();
        nc.mode = mode;
        if node == NODE_MEM {
            nc.ring = self.backend.mem_segment(vm_id);
        }
        Ok(nc)
    }

    fn alloc_vm(&mut self) -> Result<u32> {
        if self.vms.len() >= MAX_VMS {
            return Err("devvm: too many VMs");
        }
        let vm_id = self.next_vm_id;
        if vm_id > QID_ID_MASK {
            return Err("devvm: VM id space exhausted");
        }
        self.next_vm_id += 1;
        self.backend.create_vm(vm_id)?;
        self.vms.insert(vm_id, VmContext::new(vm_id));
        Ok(vm_id)
    }

    fn teardown(&mut self, vm_id: u32) {
        if self.vms.remove(&vm_id).is_some() {
            let _ = self.backend.destroy_vm(vm_id);
        }
    }

    // -- reads --------------------------------------------------------------

    pub fn read(&mut self, c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
        let eff_offset = if offset == u64::MAX { c.offset } else { offset };
        let node = qid_node(c.qid.path);
        let vm_id = qid_vm(c.qid.path);
        match node {
            NODE_CLONE => {
                let Some(vm) = self.vms.get_mut(&vm_id) else {
                    return Err("devvm: no such VM");
                };
                let bytes = text_id(vm_id);
                let n = copy_bytes(buf, eff_offset, &bytes);
                if n > 0 || eff_offset == 0 {
                    vm.armed = true;
                }
                c.offset = eff_offset.saturating_add(n as u64);
                Ok(n as u64)
            }
            NODE_CTL => {
                let Some(vm) = self.vms.get(&vm_id) else {
                    return Err("devvm: no such VM");
                };
                let bytes = vm.status_line();
                let n = copy_bytes(buf, eff_offset, &bytes);
                c.offset = eff_offset.saturating_add(n as u64);
                Ok(n as u64)
            }
            NODE_MEM => {
                self.mem_read(vm_id, eff_offset, buf)?;
                c.offset = eff_offset.saturating_add(buf.len() as u64);
                Ok(buf.len() as u64)
            }
            NODE_REGS => {
                let bytes = self.backend.read_regs(vm_id)?.encode();
                let n = copy_bytes(buf, eff_offset, &bytes);
                c.offset = eff_offset.saturating_add(n as u64);
                Ok(n as u64)
            }
            NODE_WAIT => self.wait_read(vm_id, buf, eff_offset),
            NODE_DIRTY => {
                let n = self.dirty_read(vm_id, buf, eff_offset)?;
                c.offset = eff_offset.saturating_add(n);
                Ok(n)
            }
            NODE_SNAP => {
                let n = self.snap_read(vm_id, buf, eff_offset)?;
                c.offset = eff_offset.saturating_add(n);
                Ok(n)
            }
            _ => Err("devvm: file is not readable"),
        }
    }

    fn dirty_read(&mut self, vm_id: u32, buf: &mut [u8], offset: u64) -> Result<u64> {
        let cached = if offset == 0 {
            None
        } else {
            self.vms.get_mut(&vm_id).and_then(|vm| vm.dirty_stream.take())
        };
        let bytes = match cached {
            Some(bytes) => bytes,
            None => self.build_dirty_stream(vm_id)?,
        };
        let n = copy_bytes(buf, offset, &bytes);
        if let Some(vm) = self.vms.get_mut(&vm_id) {
            vm.dirty_stream = Some(bytes);
        }
        Ok(n as u64)
    }

    /// Build the canonical `R9DIRTY1` stream and atomically clear the log.
    fn build_dirty_stream(&mut self, vm_id: u32) -> Result<Vec<u8>> {
        let (arch, generation, slots) = {
            let vm = self.vms.get(&vm_id).ok_or("devvm: no such VM")?;
            if !vm.dirty_log {
                return Err("devvm: dirty logging is not enabled");
            }
            let slots: Vec<MemBacking> = vm.slots.values().copied().collect();
            let generation = vm.dirty_generation.wrapping_add(1);
            (vm.arch, generation, slots)
        };

        let mut slots = slots;
        slots.sort_by_key(|slot| slot.gpa);
        let mut segs = Vec::with_capacity(slots.len());
        for slot in &slots {
            if slot.size > 0 && (slot.end() - 1) / PAGE_SIZE > u64::from(u32::MAX) {
                return Err("devvm: dirty GPA slot exceeds 16 TiB bitmap limit");
            }
            let mut seg_flags = SEG_FLAG_READ | SEG_FLAG_SHARED;
            if slot.flags & MEM_FLAG_WRITE != 0 {
                seg_flags |= SEG_FLAG_WRITE;
            }
            segs.push(DirtySegmentDesc {
                base_page: slot.gpa / PAGE_SIZE,
                page_count: slot.size / PAGE_SIZE,
                seg_flags,
                volatility: VolatilityClass::Volatile,
                backing_score: [0u8; 32],
            });
        }
        DirtySegmentDesc::validate_set(&segs).map_err(|_| "devvm: bad dirty segment table")?;

        let mut acc = DirtyGpaAccumulator::default();
        for gpa in self.backend.harvest_dirty_gpas(vm_id, true)? {
            if slots.iter().any(|slot| slot.gpa <= gpa && gpa < slot.end()) {
                acc.record_gpa(gpa)?;
            }
        }
        if let Some(vm) = self.vms.get_mut(&vm_id) {
            vm.dirty_generation = generation;
        }

        let mut roaring = Vec::new();
        let container_count = acc.encode_containers(&mut roaring)?;

        let mut flags = DIRTY_FLAG_CLEARED_ON_READ | DIRTY_FLAG_HAS_SHARED_SEG;
        if self.vms.get(&vm_id).is_some_and(|vm| vm.quiesced) {
            flags |= DIRTY_FLAG_FROZEN_FINAL;
        }
        let hdr = DirtyMapHeader {
            arch,
            domain: DirtyDomain::VmGuestPhys,
            flags,
            generation,
            dirty_page_count: acc.total_dirty(),
            roaring_byte_len: roaring.len() as u32,
            proc_sec_flags: 0,
            mm_epoch: 1,
            segment_count: segs.len() as u16,
            container_count,
        };

        let mut out = Vec::with_capacity(
            DirtyMapHeader::LEN + segs.len() * DirtySegmentDesc::LEN + roaring.len(),
        );
        out.resize(DirtyMapHeader::LEN + segs.len() * DirtySegmentDesc::LEN, 0);
        hdr.encode(&mut out[..DirtyMapHeader::LEN]).map_err(|_| "devvm: bad dirty header")?;
        for (i, seg) in segs.iter().enumerate() {
            let at = DirtyMapHeader::LEN + i * DirtySegmentDesc::LEN;
            seg.encode(&mut out[at..at + DirtySegmentDesc::LEN])
                .map_err(|_| "devvm: bad dirty segment")?;
        }
        out.extend_from_slice(&roaring);
        Ok(out)
    }

    fn snap_read(&mut self, vm_id: u32, buf: &mut [u8], offset: u64) -> Result<u64> {
        let cached = if offset == 0 {
            None
        } else {
            self.vms.get_mut(&vm_id).and_then(|vm| vm.snap_stream.take())
        };
        let bytes = match cached {
            Some(bytes) => bytes,
            None => self.build_snap_stream(vm_id)?,
        };
        let n = copy_bytes(buf, offset, &bytes);
        if let Some(vm) = self.vms.get_mut(&vm_id) {
            vm.snap_stream = Some(bytes);
        }
        Ok(n as u64)
    }

    /// Build the `R9VMSNP1` snapshot; only a quiesced VM may be read.
    fn build_snap_stream(&mut self, vm_id: u32) -> Result<Vec<u8>> {
        let (arch, clock, guest_ram_pages, vcpus) = {
            let vm = self.vms.get(&vm_id).ok_or("devvm: no such VM")?;
            if !vm.quiesced {
                return Err("devvm: VM is not quiesced");
            }
            if vm.vcpus.is_empty() || vm.vcpus.len() > MAX_VM_VCPUS as usize {
                return Err("devvm: bad vCPU count for a snapshot");
            }
            let pages = vm.slots.values().fold(0u64, |acc, slot| acc + slot.size / PAGE_SIZE);
            (vm.arch, vm.paused_guest_clock, pages, vm.vcpus.clone())
        };
        let mut vcpu_blob = Vec::new();
        for vcpu in &vcpus {
            let regs = self.backend.read_vcpu_regs(vm_id, *vcpu)?;
            if regs_arch(&regs) != arch {
                return Err("devvm: vCPU register architecture does not match the VM");
            }
            push_snap_record(&mut vcpu_blob, &regs);
        }

        let hdr = VmStateHeader {
            arch,
            vcpu_count: vcpus.len() as u16,
            irqchip_kind: irqchip_for(arch),
            guest_ram_pages,
            tsc_or_cntvoff: clock,
            vcpu_blob_bytes: vcpu_blob.len() as u32,
            irqchip_blob_bytes: 0,
        };
        let mut out = Vec::with_capacity(VmStateHeader::LEN + vcpu_blob.len());
        out.resize(VmStateHeader::LEN, 0);
        hdr.encode(&mut out[..VmStateHeader::LEN]).map_err(|_| "devvm: bad snapshot header")?;
        out.extend_from_slice(&vcpu_blob);
        Ok(out)
    }

    /// Validate and apply a `R9VMSNP1` snapshot to a stopped or fresh VM.
    fn snap_write(&mut self, vm_id: u32, buf: &[u8]) -> Result<()> {
        {
            let vm = self.vms.get(&vm_id).ok_or("devvm: no such VM")?;
            if !vm.quiesced && !vm.vcpus.is_empty() {
                return Err("devvm: refuse to restore over running vCPUs");
            }
        }
        if buf.len() < VmStateHeader::LEN {
            return Err("devvm: short snapshot header");
        }
        let hdr = VmStateHeader::decode(&buf[..VmStateHeader::LEN])
            .map_err(|_| "devvm: malformed snapshot header")?;
        if hdr.irqchip_blob_bytes != 0 {
            return Err("devvm: unsupported irqchip snapshot");
        }
        let total = VmStateHeader::LEN
            .checked_add(hdr.vcpu_blob_bytes as usize)
            .and_then(|n| n.checked_add(hdr.irqchip_blob_bytes as usize))
            .ok_or("devvm: snapshot length overflows")?;
        if buf.len() != total {
            return Err("devvm: snapshot length mismatch");
        }

        let mut regs = Vec::with_capacity(hdr.vcpu_count as usize);
        let mut at = VmStateHeader::LEN;
        for _ in 0..hdr.vcpu_count {
            let (record, stride) = decode_snap_record(&buf[at..], hdr.arch)?;
            regs.push(record);
            at += stride;
        }
        if at != total {
            return Err("devvm: snapshot blob length mismatch");
        }

        let was_quiesced = self.vms.get(&vm_id).is_some_and(|vm| vm.quiesced);
        if !was_quiesced {
            self.backend.quiesce_vcpus(vm_id)?;
        }
        for (vcpu, record) in regs.iter().enumerate() {
            if let Err(e) = self.backend.write_vcpu_regs(vm_id, vcpu as u32, record) {
                if !was_quiesced {
                    let _ = self.backend.resume_vcpus(vm_id);
                }
                return Err(e);
            }
        }
        let Some(vm) = self.vms.get_mut(&vm_id) else {
            if !was_quiesced {
                let _ = self.backend.resume_vcpus(vm_id);
            }
            return Err("devvm: no such VM");
        };
        vm.vcpus = (0..hdr.vcpu_count as u32).collect();
        vm.arch = hdr.arch;
        vm.guest_clock = hdr.tsc_or_cntvoff;
        vm.paused_guest_clock = hdr.tsc_or_cntvoff;
        vm.quiesced = true;
        vm.paused = true;
        vm.pending = None;
        vm.delivered = None;
        vm.snap_stream = None;
        Ok(())
    }

    fn wait_read(&mut self, vm_id: u32, buf: &mut [u8], _offset: u64) -> Result<u64> {
        if buf.len() < WAIT_RECORD_LEN {
            return Err("devvm: short wait buffer");
        }
        let Some(vm) = self.vms.get_mut(&vm_id) else {
            return Err("devvm: no such VM");
        };
        let Some(exit) = vm.pending.take() else {
            return Err("devvm: no VM-exit is pending");
        };
        let bytes = exit.encode();
        buf[..WAIT_RECORD_LEN].copy_from_slice(&bytes);
        vm.delivered = Some(exit);
        Ok(WAIT_RECORD_LEN as u64)
    }

    // -- writes -------------------------------------------------------------

    pub fn write(&mut self, c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64> {
        if c.mode & OMASK == OREAD {
            return Err("devvm: file is not open for writing");
        }
        let eff_offset = if offset == u64::MAX { c.offset } else { offset };
        let node = qid_node(c.qid.path);
        let vm_id = qid_vm(c.qid.path);
        match node {
            NODE_CTL => {
                self.ctl_write(vm_id, buf)?;
                Ok(buf.len() as u64)
            }
            NODE_MEM => {
                self.mem_write(vm_id, eff_offset, buf)?;
                c.offset = eff_offset.saturating_add(buf.len() as u64);
                Ok(buf.len() as u64)
            }
            NODE_REGS => {
                if buf.len() != X86_RECORD_LEN && buf.len() != ARM64_RECORD_LEN {
                    return Err("devvm: malformed register record length");
                }
                let regs = VcpuRegs::decode(buf)?;
                self.backend.write_regs(vm_id, &regs)?;
                let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
                vm.arch = regs_arch(&regs);
                vm.snap_stream = None;
                Ok(buf.len() as u64)
            }
            NODE_SNAP => {
                self.snap_write(vm_id, buf)?;
                c.offset = eff_offset.saturating_add(buf.len() as u64);
                Ok(buf.len() as u64)
            }
            NODE_IRQ => {
                self.irq_write(vm_id, buf)?;
                Ok(buf.len() as u64)
            }
            NODE_CLONE => Err("devvm: clone is not writable"),
            NODE_WAIT => Err("devvm: wait is not writable"),
            NODE_DIRTY => Err("devvm: dirty is not writable"),
            _ => Err("devvm: file is not writable"),
        }
    }

    fn ctl_write(&mut self, vm_id: u32, buf: &[u8]) -> Result<()> {
        if !self.vms.contains_key(&vm_id) {
            return Err("devvm: no such VM");
        }
        let text = core::str::from_utf8(buf).map_err(|_| "devvm: ctl is not UTF-8 text")?;
        let mut commands = Vec::new();
        for line in text.lines() {
            if line.split_ascii_whitespace().next().is_none() {
                continue;
            }
            commands.push(CtlCommand::parse(line)?);
        }
        for command in &commands {
            self.apply_ctl(vm_id, command)?;
        }
        Ok(())
    }

    fn apply_ctl(&mut self, vm_id: u32, command: &CtlCommand) -> Result<()> {
        match *command {
            CtlCommand::Run => self.run_vm(vm_id, 0),
            CtlCommand::Pause => {
                let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
                vm.paused = true;
                Ok(())
            }
            CtlCommand::Reset => {
                if self.vms.get(&vm_id).is_some_and(|vm| vm.quiesced) {
                    self.backend.resume_vcpus(vm_id)?;
                }
                let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
                vm.vcpus.clear();
                vm.vcpus.insert(0);
                vm.paused = false;
                vm.quiesced = false;
                vm.pending = None;
                vm.delivered = None;
                vm.snap_stream = None;
                Ok(())
            }
            CtlCommand::VcpuCreate { id } => {
                if id >= MAX_VCPUS {
                    return Err("devvm: vCPU id out of range");
                }
                let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
                if !vm.vcpus.insert(id) {
                    return Err("devvm: vCPU already exists");
                }
                Ok(())
            }
            CtlCommand::VcpuRun { id } => self.run_vm(vm_id, id),
            CtlCommand::VcpuPause { id } => {
                let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
                if !vm.vcpus.contains(&id) {
                    return Err("devvm: no such vCPU");
                }
                vm.paused = true;
                Ok(())
            }
            CtlCommand::Memmap { slot, gpa, flags } => {
                self.map_mem(vm_id, slot, gpa, MEM_SLOT_DEFAULT_SIZE, flags)?;
                Ok(())
            }
            CtlCommand::Irq { gsi } => self.inject_irq(vm_id, gsi, true),
            CtlCommand::IrqLine { vector, level } => {
                if level > 1 {
                    return Err("devvm: irqline level is 0 or 1");
                }
                self.inject_irq(vm_id, vector, level == 1)
            }
            CtlCommand::MmioRead { .. } => self.complete_read(vm_id, Completion::Mmio),
            CtlCommand::PioRead { .. } => self.complete_read(vm_id, Completion::Pio),
            CtlCommand::DirtyLog { on } => self.set_dirty_log(vm_id, on),
            CtlCommand::Quiesce => self.quiesce(vm_id),
            CtlCommand::Resume => self.resume(vm_id),
        }
    }

    fn set_dirty_log(&mut self, vm_id: u32, on: bool) -> Result<()> {
        if !self.vms.contains_key(&vm_id) {
            return Err("devvm: no such VM");
        }
        self.backend.enable_dirty_log(vm_id, on)?;
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        vm.dirty_log = on;
        vm.dirty_stream = None;
        Ok(())
    }

    fn quiesce(&mut self, vm_id: u32) -> Result<()> {
        let (quiesced, have_vcpus) = {
            let vm = self.vms.get(&vm_id).ok_or("devvm: no such VM")?;
            (vm.quiesced, !vm.vcpus.is_empty())
        };
        if quiesced {
            return Err("devvm: VM is already quiesced");
        }
        if !have_vcpus {
            return Err("devvm: no vCPUs to quiesce");
        }
        self.backend.quiesce_vcpus(vm_id)?;
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        vm.quiesced = true;
        vm.paused = true;
        vm.paused_guest_clock = vm.guest_clock;
        vm.snap_stream = None;
        Ok(())
    }

    fn resume(&mut self, vm_id: u32) -> Result<()> {
        {
            let vm = self.vms.get(&vm_id).ok_or("devvm: no such VM")?;
            if !vm.quiesced {
                return Err("devvm: VM is not quiesced");
            }
        }
        self.backend.resume_vcpus(vm_id)?;
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        vm.quiesced = false;
        vm.paused = false;
        vm.guest_clock = vm.paused_guest_clock;
        vm.snap_stream = None;
        Ok(())
    }

    fn run_vm(&mut self, vm_id: u32, vcpu: u32) -> Result<()> {
        {
            let vm = self.vms.get(&vm_id).ok_or("devvm: no such VM")?;
            if !vm.vcpus.contains(&vcpu) {
                return Err("devvm: no such vCPU");
            }
            if vm.pending.is_some() {
                return Err("devvm: a VM-exit is already pending");
            }
            match vm.delivered {
                Some(VmExit::MmioRead { .. }) => {
                    return Err("devvm: complete the pending MMIO read first");
                }
                Some(VmExit::PioIn { .. }) => {
                    return Err("devvm: complete the pending port read first");
                }
                _ => {}
            }
        }
        if self.vms.get(&vm_id).is_some_and(|vm| vm.quiesced) {
            return Err("devvm: VM is quiesced");
        }
        let exit = self.backend.run_vcpu_until_exit(vm_id, vcpu)?;
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        vm.paused = false;
        vm.delivered = None;
        vm.pending = Some(exit);
        vm.guest_clock = vm.guest_clock.wrapping_add(1);
        Ok(())
    }

    fn inject_irq(&mut self, vm_id: u32, gsi: u32, level: bool) -> Result<()> {
        if gsi > MAX_GSI {
            return Err("devvm: interrupt id out of range");
        }
        if !self.vms.contains_key(&vm_id) {
            return Err("devvm: no such VM");
        }
        self.backend.inject_irq(vm_id, gsi, level)
    }

    fn complete_read(&mut self, vm_id: u32, completion: Completion) -> Result<()> {
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        let matches = matches!(
            (completion, vm.delivered),
            (Completion::Mmio, Some(VmExit::MmioRead { .. }))
                | (Completion::Pio, Some(VmExit::PioIn { .. }))
        );
        if !matches {
            return Err("devvm: no matching read exit is pending");
        }
        vm.delivered = None;
        Ok(())
    }

    fn irq_write(&mut self, vm_id: u32, buf: &[u8]) -> Result<()> {
        if !self.vms.contains_key(&vm_id) {
            return Err("devvm: no such VM");
        }
        let text = core::str::from_utf8(buf).map_err(|_| "devvm: irq is not UTF-8 text")?;
        let mut lines: Vec<(u32, bool)> = Vec::new();
        for line in text.lines() {
            let words: Vec<&str> = line.split_ascii_whitespace().collect();
            match words.as_slice() {
                [gsi] => lines.push((parse_u32(gsi)?, true)),
                ["irq", gsi] => lines.push((parse_u32(gsi)?, true)),
                ["irqline", vector, level] => {
                    let vector = parse_u32(vector)?;
                    let level = parse_u32(level)?;
                    if level > 1 {
                        return Err("devvm: irqline level is 0 or 1");
                    }
                    lines.push((vector, level == 1));
                }
                _ => return Err("devvm: malformed irq line"),
            }
        }
        for (gsi, level) in lines {
            self.inject_irq(vm_id, gsi, level)?;
        }
        Ok(())
    }

    // -- guest memory -------------------------------------------------------

    /// Register one non-empty, page-aligned, non-overlapping slot.
    pub fn map_mem(
        &mut self,
        vm_id: u32,
        slot: u32,
        gpa: u64,
        size: u64,
        flags: u32,
    ) -> Result<MemBacking> {
        if slot as usize >= MAX_MEM_SLOTS {
            return Err("devvm: memory slot id out of range");
        }
        let description = MemSlot { slot, gpa, size, flags };
        validate_mem_slot(&description)?;
        let Some(vm) = self.vms.get(&vm_id) else {
            return Err("devvm: no such VM");
        };
        if vm.slots.contains_key(&slot) {
            return Err("devvm: memory slot already mapped");
        }
        if vm
            .slots
            .values()
            .any(|other| other.gpa < description.end() && description.gpa < other.end())
        {
            return Err("devvm: overlapping guest memory slot");
        }
        self.backend.map_mem_slot(vm_id, &description)?;
        let backing = MemBacking { vm_id, slot, gpa, size, flags };
        let vm = self.vms.get_mut(&vm_id).ok_or("devvm: no such VM")?;
        vm.slots.insert(slot, backing);
        Ok(backing)
    }

    pub fn mem_read(&mut self, vm_id: u32, gpa: u64, out: &mut [u8]) -> Result<()> {
        let Some(vm) = self.vms.get(&vm_id) else {
            return Err("devvm: no such VM");
        };
        let mut slots = BTreeMap::new();
        for slot in vm.slots.values() {
            slots.insert(
                slot.slot,
                MemSlot { slot: slot.slot, gpa: slot.gpa, size: slot.size, flags: slot.flags },
            );
        }
        validate_access(&slots, gpa, out.len(), MEM_FLAG_READ)?;
        self.backend.read_mem(vm_id, gpa, out)
    }

    pub fn mem_write(&mut self, vm_id: u32, gpa: u64, data: &[u8]) -> Result<()> {
        let Some(vm) = self.vms.get(&vm_id) else {
            return Err("devvm: no such VM");
        };
        let mut slots = BTreeMap::new();
        for slot in vm.slots.values() {
            slots.insert(
                slot.slot,
                MemSlot { slot: slot.slot, gpa: slot.gpa, size: slot.size, flags: slot.flags },
            );
        }
        validate_access(&slots, gpa, data.len(), MEM_FLAG_WRITE)?;
        self.backend.write_mem(vm_id, gpa, data)
    }

    // -- close --------------------------------------------------------------

    /// The stat(5) record for one node.
    pub fn stat(&self, c: &Chan, sb: &mut [u8]) -> Result<u64> {
        let node = qid_node(c.qid.path);
        let dir = c.qid.typ == QTDIR;
        let name: &[u8] = match node {
            NODE_ROOT => b"#V",
            NODE_CLONE => b"clone",
            NODE_VMDIR => b".",
            NODE_CTL => b"ctl",
            NODE_MEM => b"mem",
            NODE_REGS => b"regs",
            NODE_WAIT => b"wait",
            NODE_IRQ => b"irq",
            NODE_DIRTY => b"dirty",
            NODE_SNAP => b"snap",
            _ => return Err("devvm: stat of unknown file"),
        };
        let need = 41 + (2 + name.len()) + 3 * (2 + 6);
        if sb.len() < need {
            return Err("devvm: stat buffer too small");
        }
        let mode = if dir { 0x8000_0000 | 0o555 } else { 0o660 };
        let mut w = crate::dat::StatWriter::new(sb);
        w.u16(0);
        w.u32(DEV_VM as u32);
        w.u8(if dir { QTDIR } else { QTFILE });
        w.u32(c.qid.vers);
        w.u64(c.qid.path);
        w.u32(mode);
        w.u32(0);
        w.u32(0);
        w.u64(0);
        w.string(name);
        w.string(b"glenda");
        w.string(b"glenda");
        w.string(b"glenda");
        Ok(w.finish())
    }

    /// Close one open reference.  The VM survives a `clone` close that
    /// has already handed out its id (userland opens the nodes lazily);
    /// the last node close destroys the backend VM.
    pub fn close(&mut self, c: &Chan) {
        let node = qid_node(c.qid.path);
        let vm_id = qid_vm(c.qid.path);
        if node == NODE_CLONE {
            let destroy = match self.vms.get_mut(&vm_id) {
                Some(vm) => {
                    vm.refs = vm.refs.saturating_sub(1);
                    vm.refs == 0 && (!vm.armed || vm.had_nodes)
                }
                None => return,
            };
            if destroy {
                self.teardown(vm_id);
            }
            return;
        }
        if !matches!(
            node,
            NODE_CTL | NODE_MEM | NODE_REGS | NODE_WAIT | NODE_IRQ | NODE_DIRTY | NODE_SNAP
        ) {
            return;
        }
        let destroy = match self.vms.get_mut(&vm_id) {
            Some(vm) => {
                vm.refs = vm.refs.saturating_sub(1);
                vm.node_opens = vm.node_opens.saturating_sub(1);
                vm.refs == 0
            }
            None => return,
        };
        if destroy {
            self.teardown(vm_id);
        }
    }

    /// Bump a VM's open reference count when an open file channel is dup'd.
    pub fn ref_open(&mut self, path: u64) {
        let node = qid_node(path);
        if !matches!(
            node,
            NODE_CLONE
                | NODE_CTL
                | NODE_MEM
                | NODE_REGS
                | NODE_WAIT
                | NODE_IRQ
                | NODE_DIRTY
                | NODE_SNAP
        ) {
            return;
        }
        if let Some(vm) = self.vms.get_mut(&qid_vm(path)) {
            vm.refs += 1;
            if node != NODE_CLONE {
                vm.node_opens += 1;
                vm.had_nodes = true;
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Completion {
    Mmio,
    Pio,
}

fn copy_bytes(buf: &mut [u8], offset: u64, bytes: &[u8]) -> usize {
    let start = usize::try_from(offset).unwrap_or(usize::MAX);
    if start >= bytes.len() {
        return 0;
    }
    let n = core::cmp::min(buf.len(), bytes.len() - start);
    buf[..n].copy_from_slice(&bytes[start..start + n]);
    n
}

fn text_id(vm_id: u32) -> Vec<u8> {
    let mut s = String::new();
    push_dec(&mut s, vm_id as u64);
    s.push('\n');
    s.into_bytes()
}

fn push_dec(s: &mut String, mut value: u64) {
    let mut digits = [0u8; 20];
    let mut n = 0;
    loop {
        digits[n] = b'0' + (value % 10) as u8;
        n += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    while n > 0 {
        n -= 1;
        s.push(digits[n] as char);
    }
}

fn parse_dec_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() {
        return None;
    }
    let mut value = 0u64;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add((b - b'0') as u64)?;
    }
    u32::try_from(value).ok()
}

// ---------------------------------------------------------------------------
// The live device: namec's `#V` arms and the arch's backend publication.
// ---------------------------------------------------------------------------

/// The live backend object, type-erased so the portable state machine owns
/// it while the arch's VMX/SVM/EL2 code stays behind [`VmHypervisor`].
type LiveBackend = Box<dyn VmHypervisor>;

static LIVE_VM: Lock<Option<VmDevice<LiveBackend>>> = Lock::new("devvm", None);
/// VM bumps from under the fd-group lock: LIVE_VM is held across a vcpu
/// run, so they are queued, not taken under it.
static DEFERRED_REFS: crate::fdgrp::RefQueue = crate::fdgrp::RefQueue::new("vmrefs");

/// Publish the arch's hypervisor backend as the live `#V` device.  Boot
/// context, once; a second publication is a boot bug.
pub fn publish_live(backend: LiveBackend) -> Result<()> {
    let device = VmDevice::new(backend);
    let node = LockNode::new();
    let mut guard = LIVE_VM.lock(&node);
    if guard.is_some() {
        return Err("devvm: live backend published twice");
    }
    *guard = Some(device);
    Ok(())
}

/// Whether a live backend is published.
pub fn live_bound() -> bool {
    let node = LockNode::new();
    LIVE_VM.lock(&node).is_some()
}

fn live_device<R>(f: impl FnOnce(&mut VmDevice<LiveBackend>) -> Result<R>) -> Result<R> {
    let node = LockNode::new();
    let mut guard = LIVE_VM.lock(&node);
    let Some(device) = guard.as_mut() else {
        return Err("devvm: no hypervisor bound (#V)");
    };
    DEFERRED_REFS.apply(|path| device.ref_open(path));
    f(device)
}

/// `#V`'s attach (namec's registry arm).
pub fn attach() -> Result<Chan> {
    live_device(|device| Ok(device.attach()))
}

/// One walk component.
pub fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    live_device(|device| device.walk(c, name))
}

/// Open a walked node.
pub fn open(c: &Chan, mode: u32) -> Result<Chan> {
    live_device(|device| device.open(c, mode))
}

/// Read a node at an offset.
pub fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    live_device(|device| device.read(c, buf, offset))
}

/// Write a node at an offset.
pub fn write(c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64> {
    live_device(|device| device.write(c, buf, offset))
}

/// Stat a node.
pub fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    live_device(|device| device.stat(c, sb))
}

/// Close one open reference.
pub fn close(c: &Chan) {
    let _ = live_device(|device| {
        device.close(c);
        Ok(())
    });
}

/// Bump a VM context's open count for a dup'd chan or an fd op's hold
/// (queued: both run under the fd-group spin lock).
pub fn ref_open(path: u64) {
    DEFERRED_REFS.push(path);
}

/// The boot self-check the VM gate asserts: `#V/clone` allocates a VM.
pub fn boot_check() -> Result<()> {
    let vm_id = live_device(|device| {
        let root = device.attach();
        let clone = device.walk(&root, b"clone")?;
        let mut clone = device.open(&clone, ORDWR)?;
        let mut buf = [0u8; 32];
        let n = device.read(&mut clone, &mut buf, 0)? as usize;
        let text = core::str::from_utf8(&buf[..n])
            .map_err(|_| "devvm: clone text is not UTF-8")?
            .trim();
        let vm_id: u32 = text.parse().map_err(|_| "devvm: clone text is not a VM id")?;
        device.close(&clone);
        Ok(vm_id)
    })?;
    crate::println!("devvm: #V clone vm {vm_id}");
    Ok(())
}
