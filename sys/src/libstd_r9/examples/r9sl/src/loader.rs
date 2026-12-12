//! Linux kernel loaders: x86_64 `bzImage`/`boot_params` and aarch64
//! `Image` plus device tree.
//!
//! The loaders only use [`GuestMemory`], so the same code lays a kernel
//! into a host-test `Vec<u8>` and into a live `#V` memory node.  Every
//! header field and every guest write is checked; a corrupt image or a
//! hostile size is an error, never a panic.

use std::fmt;

use crate::fdt::DtbBuilder;
use crate::mem::{GuestMemory, MemError};

pub const KIB: u64 = 1024;
pub const MIB: u64 = 1024 * KIB;
pub const GIB: u64 = 1024 * MIB;

/// A guest physical range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryRange {
    pub start: u64,
    pub len: u64,
}

impl MemoryRange {
    pub fn new(start: u64, len: u64) -> Self {
        Self { start, len }
    }

    pub fn end(self) -> u64 {
        self.start.saturating_add(self.len)
    }

    pub fn overlaps(self, other: MemoryRange) -> bool {
        self.start < other.end() && other.start < self.end()
    }
}

/// Loader refusals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoaderError {
    KernelTooShort { len: usize, needed: usize },
    BadKernelMagic,
    BadBootFlag,
    BadSetupSects,
    UnsupportedBootProtocol(u16),
    BadArm64Magic,
    BadArm64Header,
    CommandLineTooLong { len: usize, max: usize },
    CommandLineOverlapsKernel,
    InvalidCommandLine,
    LoadAddressOverflow,
    LoadAddressOutsideMemory { gpa: u64, len: u64 },
    InitrdOverlapsKernel,
    InitrdOutsideMemory,
    InitrdTooLarge,
    InitrdOverlapsBootParams,
    DtbOutsideMemory,
    DtbOverlapsImage,
    DtbDoesNotFit { need: usize, have: u64 },
    TooManyE820Entries(usize),
    Guest(MemError),
}

impl fmt::Display for LoaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoaderError::KernelTooShort { len, needed } => {
                write!(f, "kernel is {len} bytes, needs at least {needed}")
            }
            LoaderError::BadKernelMagic => f.write_str("bzImage setup header magic is not HdrS"),
            LoaderError::BadBootFlag => f.write_str("bzImage boot flag is not 0xaa55"),
            LoaderError::BadSetupSects => f.write_str("bzImage setup_sects points past the image"),
            LoaderError::UnsupportedBootProtocol(v) => {
                write!(f, "boot protocol {v:#06x} is older than 2.12")
            }
            LoaderError::BadArm64Magic => f.write_str("arm64 Image magic is not ARM\\x64"),
            LoaderError::BadArm64Header => f.write_str("malformed arm64 Image header"),
            LoaderError::CommandLineTooLong { len, max } => {
                write!(f, "command line is {len} bytes, the limit is {max}")
            }
            LoaderError::CommandLineOverlapsKernel => {
                f.write_str("command line overlaps the kernel")
            }
            LoaderError::InvalidCommandLine => f.write_str("command line contains a NUL byte"),
            LoaderError::LoadAddressOverflow => f.write_str("load address or length overflows"),
            LoaderError::LoadAddressOutsideMemory { gpa, len } => {
                write!(f, "load at {gpa:#x}+{len:#x} is outside guest memory")
            }
            LoaderError::InitrdOverlapsKernel => f.write_str("initrd overlaps the kernel"),
            LoaderError::InitrdOutsideMemory => f.write_str("initrd is outside guest memory"),
            LoaderError::InitrdTooLarge => f.write_str("initrd is above initrd_addr_max"),
            LoaderError::InitrdOverlapsBootParams => {
                f.write_str("initrd overlaps boot_params or the command line")
            }
            LoaderError::DtbOutsideMemory => f.write_str("device tree is outside guest memory"),
            LoaderError::DtbOverlapsImage => f.write_str("device tree overlaps the kernel image"),
            LoaderError::DtbDoesNotFit { need, have } => {
                write!(f, "device tree needs {need} bytes, room is {have}")
            }
            LoaderError::TooManyE820Entries(n) => write!(f, "{n} E820 entries is too many"),
            LoaderError::Guest(e) => write!(f, "guest memory: {e}"),
        }
    }
}

impl std::error::Error for LoaderError {}

impl From<MemError> for LoaderError {
    fn from(value: MemError) -> Self {
        LoaderError::Guest(value)
    }
}

pub fn align_up(value: u64, align: u64) -> u64 {
    if align <= 1 {
        return value;
    }
    value.saturating_add(align - 1) & !(align - 1)
}

pub fn align_down(value: u64, align: u64) -> u64 {
    if align <= 1 { value } else { value & !(align - 1) }
}

fn le_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn le_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn le_u64(bytes: &[u8], at: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(b)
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

/// x86_64 loading.
pub mod x86 {
    use super::*;

    pub const BOOT_PARAMS_GPA: u64 = 0x0009_0000;
    pub const BOOT_PARAMS_SIZE: usize = 4096;
    pub const CMDLINE_GPA: u64 = 0x0002_0000;
    pub const DEFAULT_CMDLINE_MAX: usize = 4096;
    pub const DEFAULT_LOAD_ADDR: u64 = 0x0010_0000;
    pub const SECOND_STAGE_ENTRY: u64 = 0x200;
    pub const E820_RAM: u32 = 1;
    pub const E820_RESERVED: u32 = 2;
    pub const E820_ACPI: u32 = 3;
    pub const E820_NVS: u32 = 4;

    const SETUP_HEADER_START: usize = 0x1f1;
    const SETUP_HEADER_END: usize = 0x270;
    const E820_TABLE: usize = 0x2d0;
    const E820_MAX: usize = 128;

    /// One `struct boot_e820_entry`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct E820Entry {
        pub addr: u64,
        pub size: u64,
        pub kind: u32,
    }

    /// What the VMM chooses before loading a `bzImage`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct X86BootConfig {
        /// The protected-mode load address; `None` uses the header's
        /// `code32_start` (0x100000 when the header says zero).
        pub load_addr: Option<u64>,
        pub boot_params_gpa: u64,
        pub cmdline_gpa: u64,
        pub cmdline_max: usize,
        /// An explicit initrd address; `None` places it after the kernel.
        pub initrd_gpa: Option<u64>,
    }

    impl Default for X86BootConfig {
        fn default() -> Self {
            Self {
                load_addr: None,
                boot_params_gpa: BOOT_PARAMS_GPA,
                cmdline_gpa: CMDLINE_GPA,
                cmdline_max: DEFAULT_CMDLINE_MAX,
                initrd_gpa: None,
            }
        }
    }

    /// What the loader placed.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct X86BootInfo {
        pub entry: u64,
        pub load_addr: u64,
        pub kernel_end: u64,
        pub boot_params_gpa: u64,
        pub cmdline_gpa: u64,
        pub initrd: Option<MemoryRange>,
        pub e820: Vec<E820Entry>,
    }

    /// A parsed `bzImage` header and its protected-mode payload.
    pub struct BzImage<'a> {
        data: &'a [u8],
        setup_sects: u8,
        payload_offset: usize,
        boot_protocol: u16,
        load_addr: u64,
        entry_offset: u64,
        initrd_addr_max: u64,
        xloadflags: u16,
    }

    impl<'a> BzImage<'a> {
        pub fn parse(data: &'a [u8]) -> Result<Self, LoaderError> {
            if data.len() < SETUP_HEADER_END {
                return Err(LoaderError::KernelTooShort {
                    len: data.len(),
                    needed: SETUP_HEADER_END,
                });
            }
            if le_u16(data, 0x1fe) != 0xaa55 {
                return Err(LoaderError::BadBootFlag);
            }
            if le_u32(data, 0x202) != 0x5372_6448 {
                return Err(LoaderError::BadKernelMagic);
            }
            let boot_protocol = le_u16(data, 0x206);
            if boot_protocol < 0x020c {
                return Err(LoaderError::UnsupportedBootProtocol(boot_protocol));
            }
            let raw_sects = data[0x1f1];
            let setup_sects = if raw_sects == 0 { 4 } else { raw_sects };
            let payload_offset = (usize::from(setup_sects) + 1) * 512;
            if payload_offset >= data.len() {
                return Err(LoaderError::BadSetupSects);
            }
            let code32_start = le_u32(data, 0x214);
            let load_addr =
                if code32_start == 0 { DEFAULT_LOAD_ADDR } else { u64::from(code32_start) };
            let xloadflags = le_u16(data, 0x236);
            let entry_offset = if xloadflags & 1 != 0 { SECOND_STAGE_ENTRY } else { 0 };
            Ok(Self {
                data,
                setup_sects,
                payload_offset,
                boot_protocol,
                load_addr,
                entry_offset,
                initrd_addr_max: u64::from(le_u32(data, 0x22c)),
                xloadflags,
            })
        }

        pub fn setup_sects(&self) -> u8 {
            self.setup_sects
        }

        pub fn boot_protocol(&self) -> u16 {
            self.boot_protocol
        }

        pub fn header_load_addr(&self) -> u64 {
            self.load_addr
        }

        pub fn entry_offset(&self) -> u64 {
            self.entry_offset
        }

        pub fn xloadflags(&self) -> u16 {
            self.xloadflags
        }

        pub fn payload(&self) -> &'a [u8] {
            &self.data[self.payload_offset..]
        }
    }

    fn e820_for(size: u64) -> Vec<E820Entry> {
        let mut entries = Vec::new();
        let mut push = |addr: u64, len: u64, kind: u32| {
            if len > 0 {
                entries.push(E820Entry { addr, size: len, kind });
            }
        };
        push(0, size.min(0x9fc00), E820_RAM);
        if size > 0x9fc00 {
            push(0x9fc00, size.min(0xa0000) - 0x9fc00, E820_RESERVED);
        }
        if size > 0xf0000 {
            push(0xf0000, size.min(0x10_0000) - 0xf0000, E820_RESERVED);
        }
        if size > 0x10_0000 {
            push(0x10_0000, size - 0x10_0000, E820_RAM);
        }
        entries
    }

    /// Parse `image`, place boot_params, the command line, the initrd and
    /// the protected-mode payload in `mem`, and return the entry state.
    pub fn load_bzimage<M: GuestMemory + ?Sized>(
        mem: &mut M,
        image: &[u8],
        initrd: Option<&[u8]>,
        cmdline: &str,
        config: &X86BootConfig,
    ) -> Result<X86BootInfo, LoaderError> {
        let bz = BzImage::parse(image)?;
        if config.boot_params_gpa > u64::from(u32::MAX) || config.cmdline_gpa > u64::from(u32::MAX)
        {
            return Err(LoaderError::LoadAddressOverflow);
        }
        let load_addr = config.load_addr.unwrap_or(bz.load_addr);
        let payload = bz.payload();
        let kernel_end =
            load_addr.checked_add(payload.len() as u64).ok_or(LoaderError::LoadAddressOverflow)?;
        if kernel_end > mem.size() {
            return Err(LoaderError::LoadAddressOutsideMemory {
                gpa: load_addr,
                len: payload.len() as u64,
            });
        }
        if load_addr > u64::from(u32::MAX) {
            return Err(LoaderError::LoadAddressOverflow);
        }
        mem.write_bytes(load_addr, payload)?;

        if cmdline.as_bytes().contains(&0) {
            return Err(LoaderError::InvalidCommandLine);
        }
        let cmdline_len = cmdline.len() + 1;
        if cmdline_len > config.cmdline_max {
            return Err(LoaderError::CommandLineTooLong {
                len: cmdline_len,
                max: config.cmdline_max,
            });
        }
        let cmdline_range = MemoryRange::new(config.cmdline_gpa, cmdline_len as u64);
        let boot_params_range = MemoryRange::new(config.boot_params_gpa, BOOT_PARAMS_SIZE as u64);
        if cmdline_range.overlaps(MemoryRange::new(load_addr, payload.len() as u64)) {
            return Err(LoaderError::CommandLineOverlapsKernel);
        }

        let mut initrd_range = None;
        if let Some(initrd) = initrd {
            let gpa = config.initrd_gpa.unwrap_or_else(|| align_up(kernel_end, 2 * MIB));
            let range = MemoryRange::new(gpa, initrd.len() as u64);
            let range_end =
                gpa.checked_add(initrd.len() as u64).ok_or(LoaderError::LoadAddressOverflow)?;
            if range_end > mem.size() {
                return Err(LoaderError::InitrdOutsideMemory);
            }
            if bz.initrd_addr_max != 0 && range_end > bz.initrd_addr_max {
                return Err(LoaderError::InitrdTooLarge);
            }
            if range.overlaps(MemoryRange::new(load_addr, payload.len() as u64)) {
                return Err(LoaderError::InitrdOverlapsKernel);
            }
            if range.overlaps(cmdline_range) || range.overlaps(boot_params_range) {
                return Err(LoaderError::InitrdOverlapsBootParams);
            }
            mem.write_bytes(gpa, initrd)?;
            initrd_range = Some(range);
        }

        mem.write_bytes(config.cmdline_gpa, cmdline.as_bytes())?;
        mem.write_u8(config.cmdline_gpa + cmdline.len() as u64, 0)?;

        let e820 = e820_for(mem.size());
        if e820.len() > E820_MAX {
            return Err(LoaderError::TooManyE820Entries(e820.len()));
        }

        let mut bp = vec![0u8; BOOT_PARAMS_SIZE];
        bp[SETUP_HEADER_START..SETUP_HEADER_END]
            .copy_from_slice(&image[SETUP_HEADER_START..SETUP_HEADER_END]);
        put_u16(&mut bp, 0x1fe, 0xaa55);
        put_u32(&mut bp, 0x202, 0x5372_6448);
        put_u16(&mut bp, 0x206, bz.boot_protocol);
        bp[0x210] = 0xff;
        bp[0x211] |= 1;
        put_u32(&mut bp, 0x214, load_addr as u32);
        if let Some(range) = initrd_range {
            put_u32(&mut bp, 0x218, range.start as u32);
            put_u32(&mut bp, 0x21c, range.len as u32);
            put_u32(&mut bp, 0x0c0, (range.start >> 32) as u32);
            put_u32(&mut bp, 0x0c4, (range.len >> 32) as u32);
        }
        put_u32(&mut bp, 0x228, config.cmdline_gpa as u32);
        put_u32(&mut bp, 0x0c8, (config.cmdline_gpa >> 32) as u32);
        put_u32(&mut bp, 0x22c, bz.initrd_addr_max as u32);
        put_u32(&mut bp, 0x230, 0x0020_0000);
        bp[0x234] = 1;
        put_u16(&mut bp, 0x236, bz.xloadflags);
        put_u32(&mut bp, 0x238, config.cmdline_max as u32);
        put_u64(&mut bp, 0x258, load_addr);
        let init_size = u64::from(le_u32(image, 0x260));
        put_u32(
            &mut bp,
            0x260,
            if init_size == 0 {
                align_up(payload.len() as u64, 4096).min(u64::from(u32::MAX)) as u32
            } else {
                init_size as u32
            },
        );
        bp[0x1e8] = e820.len() as u8;
        for (i, entry) in e820.iter().enumerate() {
            let at = E820_TABLE + i * 20;
            put_u64(&mut bp, at, entry.addr);
            put_u64(&mut bp, at + 8, entry.size);
            put_u32(&mut bp, at + 16, entry.kind);
        }
        mem.write_bytes(config.boot_params_gpa, &bp)?;

        Ok(X86BootInfo {
            entry: load_addr + bz.entry_offset,
            load_addr,
            kernel_end,
            boot_params_gpa: config.boot_params_gpa,
            cmdline_gpa: config.cmdline_gpa,
            initrd: initrd_range,
            e820,
        })
    }
}

/// aarch64 loading and device-tree generation.
pub mod arm64 {
    use super::*;

    pub const ARM64_IMAGE_MAGIC: u32 = 0x644d_5241;
    pub const ARM64_HEADER_LEN: usize = 64;
    pub const DEFAULT_TEXT_OFFSET: u64 = 0x0008_0000;
    pub const DEFAULT_DTB_MARGIN: u64 = 0x2_0000;

    /// A guest RAM region described to the guest.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct MemoryRegion {
        pub base: u64,
        pub size: u64,
    }

    /// One VirtIO-MMIO transport in `/soc`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct VirtioMmioDevice {
        pub base: u64,
        pub size: u64,
        pub irq: Option<u32>,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Arm64BootConfig {
        pub load_addr: Option<u64>,
        pub dtb_gpa: Option<u64>,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Arm64BootInfo {
        pub entry: u64,
        pub image_end: u64,
        pub dtb_gpa: u64,
        pub dtb_len: usize,
        pub initrd: Option<MemoryRange>,
    }

    pub struct Arm64Image<'a> {
        data: &'a [u8],
        pub image_size: u64,
        pub text_offset: u64,
        pub flags: u64,
    }

    impl<'a> Arm64Image<'a> {
        pub fn parse(data: &'a [u8]) -> Result<Self, LoaderError> {
            if data.len() < ARM64_HEADER_LEN {
                return Err(LoaderError::KernelTooShort {
                    len: data.len(),
                    needed: ARM64_HEADER_LEN,
                });
            }
            if le_u32(data, 56) != ARM64_IMAGE_MAGIC {
                return Err(LoaderError::BadArm64Magic);
            }
            let image_size = le_u64(data, 16);
            if image_size != 0 && image_size < ARM64_HEADER_LEN as u64 {
                return Err(LoaderError::BadArm64Header);
            }
            Ok(Self { data, image_size, text_offset: le_u64(data, 8), flags: le_u64(data, 24) })
        }

        pub fn bytes(&self) -> &'a [u8] {
            self.data
        }
    }

    /// Load an arm64 `Image`, place the initrd and emit a complete DTB.
    pub fn load_image<M: GuestMemory + ?Sized>(
        mem: &mut M,
        image: &[u8],
        initrd: Option<&[u8]>,
        cmdline: &str,
        memory: MemoryRegion,
        devices: &[VirtioMmioDevice],
        config: &Arm64BootConfig,
    ) -> Result<Arm64BootInfo, LoaderError> {
        let parsed = Arm64Image::parse(image)?;
        if memory.size == 0 {
            return Err(LoaderError::BadArm64Header);
        }
        let memory_end =
            memory.base.checked_add(memory.size).ok_or(LoaderError::LoadAddressOverflow)?;
        let load_addr = match config.load_addr {
            Some(addr) => addr,
            None => memory
                .base
                .checked_add(DEFAULT_TEXT_OFFSET)
                .ok_or(LoaderError::LoadAddressOverflow)?,
        };
        if load_addr < memory.base || load_addr >= memory_end {
            return Err(LoaderError::LoadAddressOutsideMemory {
                gpa: load_addr,
                len: image.len() as u64,
            });
        }
        let copy_len = image.len() as u64;
        let image_end = load_addr
            .checked_add(copy_len.max(parsed.image_size))
            .ok_or(LoaderError::LoadAddressOverflow)?;
        if image_end > memory_end {
            return Err(LoaderError::LoadAddressOutsideMemory { gpa: load_addr, len: copy_len });
        }
        mem.write_bytes(load_addr, image)?;

        let mut initrd_range = None;
        if let Some(initrd) = initrd {
            let start = align_up(image_end, 2 * MIB);
            let end =
                start.checked_add(initrd.len() as u64).ok_or(LoaderError::LoadAddressOverflow)?;
            if end > memory_end {
                return Err(LoaderError::InitrdOutsideMemory);
            }
            mem.write_bytes(start, initrd)?;
            initrd_range = Some(MemoryRange::new(start, initrd.len() as u64));
        }

        let dtb_gpa = config
            .dtb_gpa
            .unwrap_or_else(|| align_down(memory_end.saturating_sub(DEFAULT_DTB_MARGIN), 8));
        if dtb_gpa < memory.base || dtb_gpa >= memory_end {
            return Err(LoaderError::DtbOutsideMemory);
        }
        if let Some(range) = initrd_range
            && range.end() > dtb_gpa
        {
            return Err(LoaderError::DtbOverlapsImage);
        }
        if image_end > dtb_gpa {
            return Err(LoaderError::DtbOverlapsImage);
        }

        let mut dtb = DtbBuilder::new();
        dtb.begin_node("");
        dtb.prop_u32("#address-cells", 2);
        dtb.prop_u32("#size-cells", 2);
        dtb.prop_string("compatible", "linux,dummy-virt");
        dtb.prop_string("model", "r9sl");

        let memory_name = format!("memory@{:x}", memory.base);
        dtb.begin_node(&memory_name);
        dtb.prop_string("device_type", "memory");
        dtb.prop_u64_list("reg", &[memory.base, memory.size]);
        dtb.end_node();

        dtb.begin_node("chosen");
        dtb.prop_string("bootargs", cmdline);
        if let Some(range) = initrd_range {
            dtb.prop_u64("linux,initrd-start", range.start);
            dtb.prop_u64("linux,initrd-end", range.end());
        }
        dtb.end_node();

        dtb.begin_node("soc");
        dtb.prop_string("compatible", "simple-bus");
        dtb.prop_u32("#address-cells", 2);
        dtb.prop_u32("#size-cells", 2);
        dtb.property("ranges", &[]);
        for device in devices {
            let node = format!("virtio_mmio@{:x}", device.base);
            dtb.begin_node(&node);
            dtb.prop_string("compatible", "virtio,mmio");
            dtb.prop_u64_list("reg", &[device.base, device.size]);
            if let Some(irq) = device.irq {
                dtb.prop_u32_list("interrupts", &[irq]);
            }
            dtb.property("dma-coherent", &[]);
            dtb.end_node();
        }
        dtb.end_node();
        dtb.end_node();

        let dtb = dtb.finish().map_err(|_| LoaderError::BadArm64Header)?;
        let room = memory_end - dtb_gpa;
        if dtb.len() as u64 > room {
            return Err(LoaderError::DtbDoesNotFit { need: dtb.len(), have: room });
        }
        mem.write_bytes(dtb_gpa, &dtb)?;
        Ok(Arm64BootInfo {
            entry: load_addr,
            image_end,
            dtb_gpa,
            dtb_len: dtb.len(),
            initrd: initrd_range,
        })
    }
}
