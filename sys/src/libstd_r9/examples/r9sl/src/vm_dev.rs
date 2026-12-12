//! The `#V` (`/dev/vm`) client protocol and the VMM's backend seam.
//!
//! [`CtlCommand`] encodes the line-oriented `<id>/ctl` language,
//! [`VmExit`] is the fixed 64-byte `<id>/wait` record, and [`VcpuRegs`]
//! is the binary `<id>/regs` state.  [`VmBackend`] is implemented by
//! [`FsVmBackend`] over the real device tree and by [`MockVmBackend`] for
//! host tests.  `#V`'s `mem` node is reached through the same interface,
//! so a loader can run before any vCPU exists.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};

use crate::mem::{GuestMemory, MemError, VecMemory};

pub const VM_BASE: &[u8] = b"/dev/vm";
pub const WAIT_RECORD_LEN: usize = 64;

pub const OREAD: u32 = 0;
pub const OWRITE: u32 = 1;
pub const ORDWR: u32 = 2;

pub type VmId = u32;

/// Every refusal the `#V` client reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VmError {
    Fs(i32),
    Io(std::io::ErrorKind),
    NoVm,
    WrongVm { expected: VmId, got: VmId },
    AlreadyCloned,
    NoExit,
    ShortRead { got: usize, want: usize },
    ShortWrite { got: usize, want: usize },
    MalformedExit,
    MalformedControl(&'static str),
    MalformedRegs,
    PathTooLong,
    Guest(MemError),
}

impl fmt::Display for VmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VmError::Fs(e) => write!(f, "#V: syscall failed ({e})"),
            VmError::Io(kind) => write!(f, "#V: host I/O failed ({kind})"),
            VmError::NoVm => f.write_str("#V: no VM has been cloned"),
            VmError::WrongVm { expected, got } => {
                write!(f, "#V: request for VM {got}, session is VM {expected}")
            }
            VmError::AlreadyCloned => f.write_str("#V: this backend already has a VM"),
            VmError::NoExit => f.write_str("#V: no VM-exit is pending"),
            VmError::ShortRead { got, want } => {
                write!(f, "#V: short read ({got}/{want} bytes)")
            }
            VmError::ShortWrite { got, want } => {
                write!(f, "#V: short write ({got}/{want} bytes)")
            }
            VmError::MalformedExit => f.write_str("#V: malformed VM-exit record"),
            VmError::MalformedControl(what) => write!(f, "#V: malformed ctl {what}"),
            VmError::MalformedRegs => f.write_str("#V: malformed register record"),
            VmError::PathTooLong => f.write_str("#V: node path is too long"),
            VmError::Guest(e) => write!(f, "#V: guest memory: {e}"),
        }
    }
}

impl std::error::Error for VmError {}

impl From<MemError> for VmError {
    fn from(value: MemError) -> Self {
        VmError::Guest(value)
    }
}

/// One line of `<id>/ctl`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CtlCommand {
    Run,
    Pause,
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
}

impl CtlCommand {
    /// The line without its newline.
    pub fn to_line(&self) -> String {
        match self {
            CtlCommand::Run => "run".to_string(),
            CtlCommand::Pause => "pause".to_string(),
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
        }
    }

    pub fn to_wire(&self) -> Vec<u8> {
        let mut bytes = self.to_line().into_bytes();
        bytes.push(b'\n');
        bytes
    }

    pub fn parse(line: &str) -> Result<Self, VmError> {
        let words: Vec<&str> = line.split_ascii_whitespace().collect();
        let bad = || VmError::MalformedControl("command");
        match words.as_slice() {
            ["run"] => Ok(CtlCommand::Run),
            ["pause"] => Ok(CtlCommand::Pause),
            ["vcpu", "create", id] => {
                Ok(CtlCommand::VcpuCreate { id: parse_u32(id).ok_or_else(bad)? })
            }
            ["vcpu", "run", id] => Ok(CtlCommand::VcpuRun { id: parse_u32(id).ok_or_else(bad)? }),
            ["vcpu", "pause", id] => {
                Ok(CtlCommand::VcpuPause { id: parse_u32(id).ok_or_else(bad)? })
            }
            ["memmap", slot, gpa, flags] => Ok(CtlCommand::Memmap {
                slot: parse_u32(slot).ok_or_else(bad)?,
                gpa: parse_u64(gpa).ok_or_else(bad)?,
                flags: parse_u32(flags).ok_or_else(bad)?,
            }),
            ["irq", gsi] => Ok(CtlCommand::Irq { gsi: parse_u32(gsi).ok_or_else(bad)? }),
            ["irqline", vector, level] => Ok(CtlCommand::IrqLine {
                vector: parse_u32(vector).ok_or_else(bad)?,
                level: parse_u32(level).ok_or_else(bad)?,
            }),
            ["mmio-read", value] => {
                Ok(CtlCommand::MmioRead { value: parse_u64(value).ok_or_else(bad)? })
            }
            ["pio-read", value] => {
                Ok(CtlCommand::PioRead { value: parse_u32(value).ok_or_else(bad)? })
            }
            _ => Err(bad()),
        }
    }
}

impl fmt::Display for CtlCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_line())
    }
}

fn parse_u32(text: &str) -> Option<u32> {
    parse_u64(text).and_then(|v| u32::try_from(v).ok())
}

fn parse_u64(text: &str) -> Option<u64> {
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        text.parse().ok()
    }
}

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

    pub fn decode(bytes: &[u8]) -> Result<Self, VmError> {
        if bytes.len() < WAIT_RECORD_LEN {
            return Err(VmError::MalformedExit);
        }
        let word = |at: usize| -> u32 {
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        let qword = |at: usize| -> u64 {
            let mut b = [0u8; 8];
            b.copy_from_slice(&bytes[at..at + 8]);
            u64::from_le_bytes(b)
        };
        let kind = word(0);
        let size = word(4);
        let addr = qword(8);
        let value = qword(16);
        let size8 = u8::try_from(size).map_err(|_| VmError::MalformedExit)?;
        match kind {
            EXIT_MMIO_READ => {
                if !matches!(size8, 1 | 2 | 4 | 8) {
                    return Err(VmError::MalformedExit);
                }
                Ok(VmExit::MmioRead { gpa: addr, size: size8 })
            }
            EXIT_MMIO_WRITE => {
                if !matches!(size8, 1 | 2 | 4 | 8) {
                    return Err(VmError::MalformedExit);
                }
                Ok(VmExit::MmioWrite { gpa: addr, size: size8, value })
            }
            EXIT_PIO_IN => {
                if !matches!(size8, 1 | 2 | 4) {
                    return Err(VmError::MalformedExit);
                }
                Ok(VmExit::PioIn {
                    port: u16::try_from(addr).map_err(|_| VmError::MalformedExit)?,
                    size: size8,
                })
            }
            EXIT_PIO_OUT => {
                if !matches!(size8, 1 | 2 | 4) {
                    return Err(VmError::MalformedExit);
                }
                Ok(VmExit::PioOut {
                    port: u16::try_from(addr).map_err(|_| VmError::MalformedExit)?,
                    size: size8,
                    value: u32::try_from(value).map_err(|_| VmError::MalformedExit)?,
                })
            }
            EXIT_HLT => Ok(VmExit::Hlt),
            EXIT_SHUTDOWN => Ok(VmExit::Shutdown),
            _ => Err(VmError::MalformedExit),
        }
    }
}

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

const REGS_X86: u32 = 1;
const REGS_ARM64: u32 = 2;
const X86_WORDS: usize = 23;
const X86_RECORD_LEN: usize = 4 + X86_WORDS * 8 + 8;
const ARM64_RECORD_LEN: usize = 4 + 34 * 8;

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

    pub fn decode(bytes: &[u8]) -> Result<Self, VmError> {
        let tag = bytes
            .get(0..4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or(VmError::MalformedRegs)?;
        match tag {
            REGS_X86 => {
                if bytes.len() < X86_RECORD_LEN {
                    return Err(VmError::MalformedRegs);
                }
                let mut words = [0u64; X86_WORDS];
                for (i, word) in words.iter_mut().enumerate() {
                    let at = 4 + i * 8;
                    *word = u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
                }
                X86Regs::from_words(&words).map(VcpuRegs::X86).ok_or(VmError::MalformedRegs)
            }
            REGS_ARM64 => {
                if bytes.len() < ARM64_RECORD_LEN {
                    return Err(VmError::MalformedRegs);
                }
                let mut x = [0u64; 31];
                for (i, word) in x.iter_mut().enumerate() {
                    let at = 4 + i * 8;
                    *word = u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
                }
                let at = 4 + 31 * 8;
                let sp = u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
                let pc = u64::from_le_bytes(bytes[at + 8..at + 16].try_into().unwrap());
                let pstate = u64::from_le_bytes(bytes[at + 16..at + 24].try_into().unwrap());
                Ok(VcpuRegs::Arm64(Arm64Regs { x, sp, pc, pstate }))
            }
            _ => Err(VmError::MalformedRegs),
        }
    }
}

/// The operations a `#V` backend gives the VMM.
pub trait VmBackend {
    fn clone_vm(&mut self) -> Result<VmId, VmError>;

    fn ctl(&mut self, id: VmId, command: &CtlCommand) -> Result<(), VmError>;

    fn run(&mut self, id: VmId) -> Result<(), VmError> {
        self.ctl(id, &CtlCommand::Run)
    }

    fn pause(&mut self, id: VmId) -> Result<(), VmError> {
        self.ctl(id, &CtlCommand::Pause)
    }

    fn mem_read(&mut self, id: VmId, gpa: u64, out: &mut [u8]) -> Result<(), VmError>;
    fn mem_write(&mut self, id: VmId, gpa: u64, data: &[u8]) -> Result<(), VmError>;

    fn get_regs(&mut self, id: VmId) -> Result<VcpuRegs, VmError>;
    fn set_regs(&mut self, id: VmId, regs: &VcpuRegs) -> Result<(), VmError>;

    fn wait_exit(&mut self, id: VmId) -> Result<VmExit, VmError>;

    fn irq(&mut self, id: VmId, gsi: u32) -> Result<(), VmError>;

    /// Answer a pending `MmioRead`; the default writes the r9SL
    /// `mmio-read <value>` ctl line.
    fn complete_mmio_read(&mut self, id: VmId, value: u64) -> Result<(), VmError> {
        self.ctl(id, &CtlCommand::MmioRead { value })
    }

    /// Answer a pending `PioIn`; the default writes the r9SL
    /// `pio-read <value>` ctl line.
    fn complete_pio_read(&mut self, id: VmId, value: u32) -> Result<(), VmError> {
        self.ctl(id, &CtlCommand::PioRead { value })
    }
}

/// [`GuestMemory`] over a [`VmBackend`]'s `mem` node.
///
/// The borrow is walked through a `RefCell` because [`GuestMemory`] reads
/// through `&self`; the VMM is single-threaded and never re-enters.
pub struct BackendMemory<'a> {
    backend: RefCell<&'a mut dyn VmBackend>,
    id: VmId,
    size: u64,
}

impl<'a> BackendMemory<'a> {
    pub fn new(backend: &'a mut dyn VmBackend, id: VmId, size: u64) -> Self {
        Self { backend: RefCell::new(backend), id, size }
    }
}

impl GuestMemory for BackendMemory<'_> {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_bytes(&self, gpa: u64, out: &mut [u8]) -> Result<(), MemError> {
        if gpa.checked_add(out.len() as u64).is_none_or(|end| end > self.size) {
            return Err(MemError::OutOfBounds { gpa, len: out.len() as u64 });
        }
        self.backend.borrow_mut().mem_read(self.id, gpa, out).map_err(|e| {
            let kind = match e {
                VmError::Io(kind) => kind,
                _ => std::io::ErrorKind::Other,
            };
            MemError::Io(kind)
        })
    }

    fn write_bytes(&mut self, gpa: u64, data: &[u8]) -> Result<(), MemError> {
        if gpa.checked_add(data.len() as u64).is_none_or(|end| end > self.size) {
            return Err(MemError::OutOfBounds { gpa, len: data.len() as u64 });
        }
        self.backend.borrow_mut().mem_write(self.id, gpa, data).map_err(|e| {
            let kind = match e {
                VmError::Io(kind) => kind,
                _ => std::io::ErrorKind::Other,
            };
            MemError::Io(kind)
        })
    }
}

/// The operations a Plan 9 file descriptor floor provides to
/// [`FsVmBackend`].  `seek` is absolute.
pub trait VmFsOps {
    fn open(&mut self, path: &[u8], mode: u32) -> Result<i32, i32>;
    fn read(&mut self, fd: i32, buf: &mut [u8]) -> Result<usize, i32>;
    fn write(&mut self, fd: i32, buf: &[u8]) -> Result<usize, i32>;
    fn seek(&mut self, fd: i32, offset: u64) -> Result<(), i32>;
    fn close(&mut self, fd: i32);
}

/// The real Plan 9 file system, backed by `std::fs`.
#[derive(Default)]
pub struct StdVmFsOps {
    files: Vec<Option<File>>,
}

impl StdVmFsOps {
    pub fn new() -> Self {
        Self::default()
    }

    fn file(&mut self, fd: i32) -> Result<&mut File, i32> {
        let index = usize::try_from(fd).map_err(|_| -1)?;
        self.files.get_mut(index).and_then(Option::as_mut).ok_or(-1)
    }
}

impl VmFsOps for StdVmFsOps {
    fn open(&mut self, path: &[u8], mode: u32) -> Result<i32, i32> {
        let path = String::from_utf8_lossy(path);
        let path = path.trim_end_matches('\0');
        let mut options = OpenOptions::new();
        match mode {
            OREAD => {
                options.read(true);
            }
            OWRITE => {
                options.write(true);
            }
            ORDWR => {
                options.read(true).write(true);
            }
            _ => return Err(-1),
        }
        let file = options.open(path).map_err(|_| -1)?;
        let fd = i32::try_from(self.files.len()).map_err(|_| -1)?;
        self.files.push(Some(file));
        Ok(fd)
    }

    fn read(&mut self, fd: i32, buf: &mut [u8]) -> Result<usize, i32> {
        self.file(fd)?.read(buf).map_err(|_| -1)
    }

    fn write(&mut self, fd: i32, buf: &[u8]) -> Result<usize, i32> {
        self.file(fd)?.write(buf).map_err(|_| -1)
    }

    fn seek(&mut self, fd: i32, offset: u64) -> Result<(), i32> {
        let file = self.file(fd)?;
        let offset = i64::try_from(offset).map_err(|_| -1)?;
        file.seek(SeekFrom::Start(offset as u64)).map(|_| ()).map_err(|_| -1)
    }

    fn close(&mut self, fd: i32) {
        if let Ok(index) = usize::try_from(fd)
            && let Some(slot) = self.files.get_mut(index)
        {
            *slot = None;
        }
    }
}

struct Session {
    id: VmId,
    ctl: i32,
    mem: i32,
    regs: i32,
    wait: i32,
    irq: i32,
}

/// The file-backed `#V` backend.
pub struct FsVmBackend<O: VmFsOps> {
    ops: O,
    base: Vec<u8>,
    session: Option<Session>,
}

impl<O: VmFsOps> FsVmBackend<O> {
    pub fn new(ops: O) -> Self {
        Self { ops, base: VM_BASE.to_vec(), session: None }
    }

    pub fn with_base(ops: O, base: &[u8]) -> Self {
        let mut base = base.to_vec();
        while base.last() == Some(&b'/') {
            base.pop();
        }
        Self { ops, base, session: None }
    }

    pub fn ops(&self) -> &O {
        &self.ops
    }

    pub fn ops_mut(&mut self) -> &mut O {
        &mut self.ops
    }

    pub fn id(&self) -> Option<VmId> {
        self.session.as_ref().map(|s| s.id)
    }

    fn node_path(&self, id: VmId, node: &str) -> Vec<u8> {
        let mut path = self.base.clone();
        path.extend_from_slice(format!("/{id}/{node}").as_bytes());
        path.push(0);
        path
    }

    fn open_node(&mut self, id: VmId, node: &str, mode: u32) -> Result<i32, VmError> {
        let path = self.node_path(id, node);
        self.ops.open(&path, mode).map_err(VmError::Fs)
    }

    fn session(&self, id: VmId) -> Result<&Session, VmError> {
        let session = self.session.as_ref().ok_or(VmError::NoVm)?;
        if session.id != id {
            return Err(VmError::WrongVm { expected: session.id, got: id });
        }
        Ok(session)
    }

    fn write_all(&mut self, fd: i32, bytes: &[u8]) -> Result<(), VmError> {
        let mut done = 0;
        while done < bytes.len() {
            let n = self.ops.write(fd, &bytes[done..]).map_err(VmError::Fs)?;
            if n == 0 {
                return Err(VmError::ShortWrite { got: done, want: bytes.len() });
            }
            done += n;
        }
        Ok(())
    }

    fn read_exact(&mut self, fd: i32, out: &mut [u8]) -> Result<(), VmError> {
        let mut done = 0;
        while done < out.len() {
            let n = self.ops.read(fd, &mut out[done..]).map_err(VmError::Fs)?;
            if n == 0 {
                return Err(VmError::ShortRead { got: done, want: out.len() });
            }
            done += n;
        }
        Ok(())
    }

    fn read_available(&mut self, fd: i32, out: &mut [u8]) -> Result<usize, VmError> {
        let mut done = 0;
        while done < out.len() {
            let n = self.ops.read(fd, &mut out[done..]).map_err(VmError::Fs)?;
            if n == 0 {
                break;
            }
            done += n;
        }
        Ok(done)
    }
}

impl<O: VmFsOps> VmBackend for FsVmBackend<O> {
    fn clone_vm(&mut self) -> Result<VmId, VmError> {
        if self.session.is_some() {
            return Err(VmError::AlreadyCloned);
        }
        let mut path = self.base.clone();
        path.extend_from_slice(b"/clone\0");
        let clone = self.ops.open(&path, ORDWR).map_err(VmError::Fs)?;
        let mut text = [0u8; 32];
        let n = match self.read_available(clone, &mut text) {
            Ok(n) => n,
            Err(e) => {
                self.ops.close(clone);
                return Err(e);
            }
        };
        self.ops.close(clone);
        let id = std::str::from_utf8(&text[..n])
            .ok()
            .and_then(|s| s.split_ascii_whitespace().next())
            .and_then(parse_u32)
            .ok_or(VmError::MalformedControl("clone id"))?;
        let ctl = self.open_node(id, "ctl", ORDWR)?;
        let mem = self.open_node(id, "mem", ORDWR)?;
        let regs = self.open_node(id, "regs", ORDWR)?;
        let wait = self.open_node(id, "wait", OREAD)?;
        let irq = self.open_node(id, "irq", OWRITE)?;
        self.session = Some(Session { id, ctl, mem, regs, wait, irq });
        Ok(id)
    }

    fn ctl(&mut self, id: VmId, command: &CtlCommand) -> Result<(), VmError> {
        let ctl = self.session(id)?.ctl;
        let bytes = command.to_wire();
        self.write_all(ctl, &bytes)
    }

    fn mem_read(&mut self, id: VmId, gpa: u64, out: &mut [u8]) -> Result<(), VmError> {
        let mem = self.session(id)?.mem;
        self.ops.seek(mem, gpa).map_err(VmError::Fs)?;
        self.read_exact(mem, out)
    }

    fn mem_write(&mut self, id: VmId, gpa: u64, data: &[u8]) -> Result<(), VmError> {
        let mem = self.session(id)?.mem;
        self.ops.seek(mem, gpa).map_err(VmError::Fs)?;
        self.write_all(mem, data)
    }

    fn get_regs(&mut self, id: VmId) -> Result<VcpuRegs, VmError> {
        let regs = self.session(id)?.regs;
        self.ops.seek(regs, 0).map_err(VmError::Fs)?;
        let mut bytes = [0u8; 320];
        let n = self.read_available(regs, &mut bytes)?;
        VcpuRegs::decode(&bytes[..n])
    }

    fn set_regs(&mut self, id: VmId, regs: &VcpuRegs) -> Result<(), VmError> {
        let fd = self.session(id)?.regs;
        self.ops.seek(fd, 0).map_err(VmError::Fs)?;
        let bytes = regs.encode();
        self.write_all(fd, &bytes)
    }

    fn wait_exit(&mut self, id: VmId) -> Result<VmExit, VmError> {
        let wait = self.session(id)?.wait;
        let mut bytes = [0u8; WAIT_RECORD_LEN];
        self.read_exact(wait, &mut bytes)?;
        VmExit::decode(&bytes)
    }

    fn irq(&mut self, id: VmId, gsi: u32) -> Result<(), VmError> {
        let irq = self.session(id)?.irq;
        self.write_all(irq, format!("{gsi}\n").as_bytes())
    }
}

impl<O: VmFsOps> Drop for FsVmBackend<O> {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            for fd in [session.ctl, session.mem, session.regs, session.wait, session.irq] {
                self.ops.close(fd);
            }
        }
    }
}

/// A scripted in-memory `#V` backend.
pub struct MockVmBackend {
    id: VmId,
    mem: VecMemory,
    exits: VecDeque<VmExit>,
    irqs: Vec<u32>,
    regs: Option<VcpuRegs>,
    ctl_log: Vec<String>,
    clone_count: usize,
}

impl MockVmBackend {
    pub fn new(size: u64) -> Result<Self, VmError> {
        Ok(Self {
            id: 0,
            mem: VecMemory::new(size)?,
            exits: VecDeque::new(),
            irqs: Vec::new(),
            regs: None,
            ctl_log: Vec::new(),
            clone_count: 0,
        })
    }

    pub fn with_memory(mem: VecMemory) -> Self {
        Self {
            id: 0,
            mem,
            exits: VecDeque::new(),
            irqs: Vec::new(),
            regs: None,
            ctl_log: Vec::new(),
            clone_count: 0,
        }
    }

    pub fn push_exit(&mut self, exit: VmExit) {
        self.exits.push_back(exit);
    }

    pub fn pop_exit(&mut self) -> Option<VmExit> {
        self.exits.pop_front()
    }

    pub fn irqs(&self) -> &[u32] {
        &self.irqs
    }

    pub fn take_irqs(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.irqs)
    }

    pub fn note_irq(&mut self, gsi: u32) {
        self.irqs.push(gsi);
    }

    pub fn ctl_log(&self) -> &[String] {
        &self.ctl_log
    }

    pub fn memory(&self) -> &VecMemory {
        &self.mem
    }

    pub fn memory_mut(&mut self) -> &mut VecMemory {
        &mut self.mem
    }

    pub fn clone_count(&self) -> usize {
        self.clone_count
    }
}

impl VmBackend for MockVmBackend {
    fn clone_vm(&mut self) -> Result<VmId, VmError> {
        self.clone_count += 1;
        Ok(self.id)
    }

    fn ctl(&mut self, id: VmId, command: &CtlCommand) -> Result<(), VmError> {
        if id != self.id {
            return Err(VmError::WrongVm { expected: self.id, got: id });
        }
        self.ctl_log.push(command.to_line());
        Ok(())
    }

    fn mem_read(&mut self, id: VmId, gpa: u64, out: &mut [u8]) -> Result<(), VmError> {
        if id != self.id {
            return Err(VmError::WrongVm { expected: self.id, got: id });
        }
        self.mem.read_bytes(gpa, out).map_err(VmError::Guest)
    }

    fn mem_write(&mut self, id: VmId, gpa: u64, data: &[u8]) -> Result<(), VmError> {
        if id != self.id {
            return Err(VmError::WrongVm { expected: self.id, got: id });
        }
        self.mem.write_bytes(gpa, data).map_err(VmError::Guest)
    }

    fn get_regs(&mut self, id: VmId) -> Result<VcpuRegs, VmError> {
        if id != self.id {
            return Err(VmError::WrongVm { expected: self.id, got: id });
        }
        self.regs.ok_or(VmError::MalformedRegs)
    }

    fn set_regs(&mut self, id: VmId, regs: &VcpuRegs) -> Result<(), VmError> {
        if id != self.id {
            return Err(VmError::WrongVm { expected: self.id, got: id });
        }
        self.regs = Some(*regs);
        Ok(())
    }

    fn wait_exit(&mut self, id: VmId) -> Result<VmExit, VmError> {
        if id != self.id {
            return Err(VmError::WrongVm { expected: self.id, got: id });
        }
        self.exits.pop_front().ok_or(VmError::NoExit)
    }

    fn irq(&mut self, id: VmId, gsi: u32) -> Result<(), VmError> {
        if id != self.id {
            return Err(VmError::WrongVm { expected: self.id, got: id });
        }
        self.irqs.push(gsi);
        Ok(())
    }
}
