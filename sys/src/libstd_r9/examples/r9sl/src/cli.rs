//! The `r9sl` command line: plan a guest, then either stop after
//! `--dry-run` or drive the real `#V` device.

use std::fmt;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use crate::loader::arm64::{
    ARM64_IMAGE_MAGIC, Arm64BootConfig, MemoryRegion, VirtioMmioDevice, load_image,
};
use crate::loader::x86::{X86BootConfig, load_bzimage};
use crate::loader::{MIB, MemoryRange, align_up};
use crate::mem::VecMemory;
use crate::mmio::{MmioBus, MmioRegion};
use crate::p9fs::HostFsHandler;
use crate::virtio::console::{ConsoleBackend, FileConsole, VecConsole};
use crate::virtio::{
    Blk, Console, FileBlock, Gpu, Input, NullForwarder, P9, ServeP9Backend, VirtioError,
};
use crate::vm_dev::{
    Arm64Regs, BackendMemory, CtlCommand, FsVmBackend, StdVmFsOps, VcpuRegs, VmBackend, VmExit,
    X86Regs,
};

pub const DEFAULT_MEM_MIB: u64 = 256;
pub const DEFAULT_CMDLINE: &str = "console=hvc0 root=/dev/ram0 rw init=/init";
pub const X86_MMIO_BASE: u64 = 0xe000_0000;
pub const ARM64_MMIO_BASE: u64 = 0x0a00_0000;
pub const MMIO_STRIDE: u64 = 0x1000;
pub const ARM64_RAM_BASE: u64 = 0x4000_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Arm64,
}

impl Arch {
    pub fn name(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86-64",
            Arch::Arm64 => "aarch64",
        }
    }

    fn mmio_base(self) -> u64 {
        match self {
            Arch::X86_64 => X86_MMIO_BASE,
            Arch::Arm64 => ARM64_MMIO_BASE,
        }
    }
}

impl fmt::Display for Arch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArchChoice {
    #[default]
    Auto,
    X86_64,
    Arm64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub kernel: Option<PathBuf>,
    pub initrd: Option<PathBuf>,
    pub cmdline: String,
    pub mem_mib: u64,
    pub disks: Vec<PathBuf>,
    pub shares: Vec<(String, PathBuf)>,
    pub dry_run: bool,
    pub arch: ArchChoice,
    pub help: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            kernel: None,
            initrd: None,
            cmdline: DEFAULT_CMDLINE.to_string(),
            mem_mib: DEFAULT_MEM_MIB,
            disks: Vec::new(),
            shares: Vec::new(),
            dry_run: false,
            arch: ArchChoice::Auto,
            help: false,
        }
    }
}

pub fn usage() -> &'static str {
    "usage: r9sl --kernel <bzImage|Image> [--initrd <path>] [--cmdline <text>]\n\
     \x20            [--mem-mib <n>] [--disk <path>]... [--share <tag=path>]...\n\
     \x20            [--arch auto|x86-64|aarch64] [--dry-run]\n\
     \x20\n\
     \x20  --kernel   Linux bzImage (x86-64) or Image (aarch64)\n\
     \x20  --initrd   initramfs loaded beside the kernel\n\
     \x20  --cmdline  kernel command line (default: console=hvc0 root=/dev/ram0 rw init=/init)\n\
     \x20  --mem-mib  guest RAM in MiB (default: 256)\n\
     \x20  --disk     host file backing a virtio-blk device (repeatable)\n\
     \x20  --share    host directory as a virtio-9p mount tag (repeatable)\n\
     \x20  --dry-run  load and validate the guest image, then stop"
}

pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(argument) = args.next() {
        let (flag, inline) = match argument.split_once('=') {
            Some((flag, value)) => (flag.to_string(), Some(value.to_string())),
            None => (argument, None),
        };
        let mut value = |what: &str| -> Result<String, String> {
            inline.clone().or_else(|| args.next()).ok_or_else(|| format!("{what} needs a value"))
        };
        match flag.as_str() {
            "--kernel" => options.kernel = Some(PathBuf::from(value("--kernel")?)),
            "--initrd" => options.initrd = Some(PathBuf::from(value("--initrd")?)),
            "--cmdline" => options.cmdline = value("--cmdline")?,
            "--mem-mib" => {
                let text = value("--mem-mib")?;
                let mib: u64 =
                    text.parse().map_err(|_| format!("--mem-mib: {text:?} is not a number"))?;
                if mib == 0 {
                    return Err("--mem-mib must be positive".to_string());
                }
                options.mem_mib = mib;
            }
            "--disk" => options.disks.push(PathBuf::from(value("--disk")?)),
            "--share" => {
                let spec = value("--share")?;
                let (tag, path) = spec
                    .split_once('=')
                    .ok_or_else(|| format!("--share needs tag=path, not {spec:?}"))?;
                if tag.is_empty() || tag.as_bytes().contains(&0) {
                    return Err(format!("--share tag {tag:?} is empty or has a NUL"));
                }
                options.shares.push((tag.to_string(), PathBuf::from(path)));
            }
            "--arch" => {
                options.arch = match value("--arch")?.as_str() {
                    "auto" => ArchChoice::Auto,
                    "x86-64" | "x86_64" | "amd64" => ArchChoice::X86_64,
                    "aarch64" | "arm64" => ArchChoice::Arm64,
                    other => return Err(format!("--arch: unknown architecture {other:?}")),
                };
            }
            "--dry-run" => options.dry_run = true,
            "--help" | "-h" => options.help = true,
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    if !options.help && options.kernel.is_none() {
        return Err("--kernel is required".to_string());
    }
    Ok(options)
}

/// One planned or loaded boot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootPlan {
    pub arch: Arch,
    pub entry: u64,
    pub mem_bytes: u64,
    pub cmdline: String,
    pub devices: Vec<MmioRegion>,
    pub initrd: Option<MemoryRange>,
    pub boot_params: Option<u64>,
    pub dtb: Option<(u64, usize)>,
}

impl BootPlan {
    pub fn print(&self) {
        println!(
            "r9sl: arch={} mem={} MiB entry={:#x}",
            self.arch,
            self.mem_bytes / MIB,
            self.entry
        );
        println!("r9sl: cmdline: {}", self.cmdline);
        for device in &self.devices {
            println!("r9sl: {} @ {:#x} irq {}", device.name, device.base, device.irq);
        }
        if let Some(range) = self.initrd {
            println!("r9sl: initrd @ {:#x} ({} bytes)", range.start, range.len);
        }
        if let Some(boot_params) = self.boot_params {
            println!("r9sl: boot_params @ {boot_params:#x}");
        }
        if let Some((dtb, len)) = self.dtb {
            println!("r9sl: dtb @ {dtb:#x} ({len} bytes)");
        }
    }
}

enum CliConsole {
    File(FileConsole),
    Buffer(VecConsole),
}

impl ConsoleBackend for CliConsole {
    fn write(&mut self, bytes: &[u8]) -> Result<(), VirtioError> {
        match self {
            CliConsole::File(console) => console.write(bytes),
            CliConsole::Buffer(console) => console.write(bytes),
        }
    }
}

fn build_bus(options: &Options, arch: Arch) -> Result<(MmioBus, String), String> {
    let mut bus = MmioBus::new();
    let mut base = arch.mmio_base();
    let mut irq = 1u32;

    let console = if options.dry_run {
        CliConsole::Buffer(VecConsole::new())
    } else {
        FileConsole::open("/dev/cons")
            .map(CliConsole::File)
            .unwrap_or_else(|_| CliConsole::Buffer(VecConsole::new()))
    };
    bus.add(base, Console::new(console), irq).map_err(virtio_error)?;
    base += MMIO_STRIDE;
    irq += 1;

    bus.add(base, Input::new(), irq).map_err(virtio_error)?;
    base += MMIO_STRIDE;
    irq += 1;

    bus.add(base, Gpu::new(NullForwarder), irq).map_err(virtio_error)?;
    base += MMIO_STRIDE;
    irq += 1;

    for disk in &options.disks {
        let file = FileBlock::open(disk).map_err(|e| format!("disk {}: {e}", disk.display()))?;
        bus.add(base, Blk::new(file), irq).map_err(virtio_error)?;
        base += MMIO_STRIDE;
        irq += 1;
    }

    for (tag, path) in &options.shares {
        let handler = HostFsHandler::new(path)?;
        let device = P9::new(tag.as_bytes(), ServeP9Backend::new(handler));
        bus.add(base, device, irq).map_err(virtio_error)?;
        base += MMIO_STRIDE;
        irq += 1;
    }

    let mut cmdline = options.cmdline.clone();
    if arch == Arch::X86_64 {
        for device in bus.regions() {
            cmdline
                .push_str(&format!(" virtio_mmio.device=512@0x{:x}:{}", device.base, device.irq));
        }
    }
    Ok((bus, cmdline))
}

fn virtio_error(error: VirtioError) -> String {
    error.to_string()
}

fn read_images(options: &Options) -> Result<(Vec<u8>, Option<Vec<u8>>), String> {
    let kernel_path = options.kernel.as_ref().ok_or("--kernel is required")?;
    let kernel =
        fs::read(kernel_path).map_err(|e| format!("kernel {}: {e}", kernel_path.display()))?;
    let initrd = match &options.initrd {
        Some(path) => Some(fs::read(path).map_err(|e| format!("initrd {}: {e}", path.display()))?),
        None => None,
    };
    Ok((kernel, initrd))
}

fn detect_arch(options: &Options, kernel: &[u8]) -> Result<Arch, String> {
    match options.arch {
        ArchChoice::X86_64 => return Ok(Arch::X86_64),
        ArchChoice::Arm64 => return Ok(Arch::Arm64),
        ArchChoice::Auto => {}
    }
    if kernel.len() >= 64 {
        let magic = u32::from_le_bytes([kernel[56], kernel[57], kernel[58], kernel[59]]);
        if magic == ARM64_IMAGE_MAGIC {
            return Ok(Arch::Arm64);
        }
    }
    if kernel.len() >= 0x206 {
        let magic =
            u32::from_le_bytes([kernel[0x202], kernel[0x203], kernel[0x204], kernel[0x205]]);
        if magic == 0x5372_6448 {
            return Ok(Arch::X86_64);
        }
    }
    Err("cannot tell a bzImage from an arm64 Image; pass --arch".to_string())
}

fn mem_bytes(options: &Options) -> Result<u64, String> {
    options
        .mem_mib
        .checked_mul(MIB)
        .ok_or_else(|| "--mem-mib overflows the guest address space".to_string())
}

fn arm64_devices(bus: &MmioBus) -> Vec<VirtioMmioDevice> {
    bus.regions()
        .into_iter()
        .map(|device| VirtioMmioDevice {
            base: device.base,
            size: device.size,
            irq: Some(device.irq),
        })
        .collect()
}

/// Load and validate the guest, without starting a vCPU.
pub fn dry_run(options: &Options) -> Result<BootPlan, String> {
    let (kernel, initrd) = read_images(options)?;
    let arch = detect_arch(options, &kernel)?;
    let mem_size = mem_bytes(options)?;
    let (bus, cmdline) = build_bus(options, arch)?;
    let mut memory = VecMemory::new(mem_size).map_err(|e| e.to_string())?;
    let plan = match arch {
        Arch::X86_64 => {
            let info = load_bzimage(
                &mut memory,
                &kernel,
                initrd.as_deref(),
                &cmdline,
                &X86BootConfig::default(),
            )
            .map_err(|e| e.to_string())?;
            BootPlan {
                arch,
                entry: info.entry,
                mem_bytes: mem_size,
                cmdline,
                devices: bus.regions(),
                initrd: info.initrd,
                boot_params: Some(info.boot_params_gpa),
                dtb: None,
            }
        }
        Arch::Arm64 => {
            let devices = arm64_devices(&bus);
            let info = load_image(
                &mut memory,
                &kernel,
                initrd.as_deref(),
                &cmdline,
                MemoryRegion { base: ARM64_RAM_BASE, size: mem_size },
                &devices,
                &Arm64BootConfig::default(),
            )
            .map_err(|e| e.to_string())?;
            BootPlan {
                arch,
                entry: info.entry,
                mem_bytes: mem_size,
                cmdline,
                devices: bus.regions(),
                initrd: info.initrd,
                boot_params: None,
                dtb: Some((info.dtb_gpa, info.dtb_len)),
            }
        }
    };
    Ok(plan)
}

/// Parse arguments and run; `--dry-run` stops after the plan.
pub fn run<I: IntoIterator<Item = String>>(args: I) -> Result<(), String> {
    let options = parse_args(args)?;
    if options.help {
        println!("{}", usage());
        return Ok(());
    }
    let (kernel, initrd) = read_images(&options)?;
    let arch = detect_arch(&options, &kernel)?;
    let mem_size = mem_bytes(&options)?;
    if options.dry_run {
        let plan = dry_run(&options)?;
        plan.print();
        println!("r9sl: dry run: guest memory and devices are ready; no vCPU started");
        return Ok(());
    }
    live(&options, arch, mem_size, &kernel, initrd.as_deref())
}

fn live(
    options: &Options,
    arch: Arch,
    mem_size: u64,
    kernel: &[u8],
    initrd: Option<&[u8]>,
) -> Result<(), String> {
    let (mut bus, cmdline) = build_bus(options, arch)?;
    let mut backend = FsVmBackend::new(StdVmFsOps::new());
    let id = backend.clone_vm().map_err(|e| e.to_string())?;
    backend
        .ctl(id, &CtlCommand::Memmap { slot: 0, gpa: 0, flags: 7 })
        .map_err(|e| e.to_string())?;

    let (plan, regs) = {
        let mut memory = BackendMemory::new(&mut backend, id, mem_size);
        match arch {
            Arch::X86_64 => {
                let info =
                    load_bzimage(&mut memory, kernel, initrd, &cmdline, &X86BootConfig::default())
                        .map_err(|e| e.to_string())?;
                let plan = BootPlan {
                    arch,
                    entry: info.entry,
                    mem_bytes: mem_size,
                    cmdline,
                    devices: bus.regions(),
                    initrd: info.initrd,
                    boot_params: Some(info.boot_params_gpa),
                    dtb: None,
                };
                let regs = VcpuRegs::X86(X86Regs::long_mode(
                    info.entry,
                    info.boot_params_gpa,
                    0x0008_f000,
                ));
                (plan, regs)
            }
            Arch::Arm64 => {
                let devices = arm64_devices(&bus);
                let info = load_image(
                    &mut memory,
                    kernel,
                    initrd,
                    &cmdline,
                    MemoryRegion { base: ARM64_RAM_BASE, size: mem_size },
                    &devices,
                    &Arm64BootConfig::default(),
                )
                .map_err(|e| e.to_string())?;
                let plan = BootPlan {
                    arch,
                    entry: info.entry,
                    mem_bytes: mem_size,
                    cmdline,
                    devices: bus.regions(),
                    initrd: info.initrd,
                    boot_params: None,
                    dtb: Some((info.dtb_gpa, info.dtb_len)),
                };
                let stack = ARM64_RAM_BASE + mem_size - 0x1000;
                let regs = VcpuRegs::Arm64(Arm64Regs::boot(info.entry, info.dtb_gpa, stack));
                (plan, regs)
            }
        }
    };
    plan.print();

    backend.ctl(id, &CtlCommand::VcpuCreate { id: 0 }).map_err(|e| e.to_string())?;
    backend.set_regs(id, &regs).map_err(|e| e.to_string())?;
    backend.run(id).map_err(|e| e.to_string())?;

    loop {
        let exit = backend.wait_exit(id).map_err(|e| e.to_string())?;
        match exit {
            VmExit::MmioWrite { gpa, size, value } => {
                {
                    let mut memory = BackendMemory::new(&mut backend, id, mem_size);
                    bus.write(gpa, size, value, &mut memory).map_err(virtio_error)?;
                }
                for irq in bus.take_irqs() {
                    backend.irq(id, irq).map_err(|e| e.to_string())?;
                }
            }
            VmExit::MmioRead { gpa, size } => {
                let value = {
                    let mut memory = BackendMemory::new(&mut backend, id, mem_size);
                    bus.read(gpa, size, &mut memory).map_err(virtio_error)?
                };
                backend.complete_mmio_read(id, value).map_err(|e| e.to_string())?;
            }
            VmExit::PioOut { port, size, value } => {
                if port == 0x3f8 && size == 1 {
                    let byte = [value as u8];
                    let _ = std::io::stdout().write_all(&byte);
                    let _ = std::io::stdout().flush();
                }
            }
            VmExit::PioIn { port, .. } => {
                let value = if port == 0x3f8 { 0x60 } else { 0xff };
                backend.complete_pio_read(id, value).map_err(|e| e.to_string())?;
            }
            VmExit::Hlt => {
                println!("r9sl: guest halted");
                break;
            }
            VmExit::Shutdown => {
                println!("r9sl: guest shutdown");
                break;
            }
        }
        backend.run(id).map_err(|e| e.to_string())?;
    }
    let _ = backend.pause(id);
    Ok(())
}

/// The RAM top for an arm64 guest.
pub fn arm64_ram_top(mem_size: u64) -> u64 {
    align_up(ARM64_RAM_BASE + mem_size, 0x1000)
}
