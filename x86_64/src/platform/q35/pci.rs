//! MCFG-driven PCI/ECAM discovery for qemu's q35 machine (X64-03) — the
//! aarch64 platform/virt/pci.rs doctrine re-keyed: everything is data,
//! never constants.  The ECAM window's base and bus range come from the
//! checksummed ACPI MCFG table (acpi.rs), the kernel PROGRAMS the MCH
//! PCIEXBAR register from that base before the first ECAM access, and
//! the recursive bridge walk (the 9k pcilscan shape) finds the virtio-net
//! device wherever q35's root ports put it — and every virtio-blk disk
//! (plan 13-01), which the storage bind then takes the same way.  Absence or malformation of
//! any piece is a loud named print and no discovery — there is
//! deliberately NO hardcoded-window fallback: a compiled-in default base
//! (the SeaBIOS 0xb0000000 class) would silently pass the default boot
//! and lie under the moved-window perturbation gate (13-04 Task 3).
//!
//! The D-07 carve-out, recorded here and in the r9 commit message: the
//! ONE CF8/CFC port access in the kernel is the single helper below,
//! used solely to program the host bridge's PCIEXBAR register (bus 0/
//! dev 0/fn 0, config offset 0x60) before the ECAM window is live at
//! the MCFG base.  Port I/O is never a device-discovery or general
//! config-space path — after this one write, all config access rides
//! ECAM.  Why not write the register through the currently-live ECAM
//! window instead?  Because reaching the MCH config space through the
//! live window requires KNOWING the live window's base — SeaBIOS's
//! hardcoded 0xb0000000 — which is exactly the constant this parser
//! exists to avoid; the architectural CF8/CFC ports address the MCH
//! deterministically.  Removal path once firmware always leaves
//! PCIEXBAR where MCFG says: write config 0x60 through the live window
//! and delete the helper.

use core::cell::SyncUnsafeCell;
use core::ptr::read_volatile;
use crate::proc::kaddr;

use port::mcslock::{IrqSpinLock, LockNode};
use port::smp::LockRank;

#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
use core::ptr::write_volatile;
#[cfg(dev_ether)]
use drivers::virtio::Ring;
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
use drivers::virtio::{self, CommonCfg, PciCfg, RingMem};
#[cfg(dev_sd)]
use drivers::virtio::{BlkQueue, BlkReq, FeatureMask};

#[cfg(dev_gpu)]
use drivers::virtio::GpuDma;

use super::acpi::{Acpi, McfgEntry};

#[cfg(any(dev_ether, dev_sd, dev_gpu))]
use port::iprintln;
#[cfg(not(test))]
use port::println;

#[cfg(any(test, dev_ether, dev_gpu, dev_vport, dev_audio))]
use crate::directmap::check_device_window;
use crate::pio;

/// virtio's PCI vendor ID (1af4).
const VIRTIO_VENDOR: u32 = 0x1AF4;
/// The modern (non-transitional) virtio-net device ID (0x1040 + 1,
/// 1af4:1041).
const VIRTIO_NET_MODERN: u32 = 0x1041;
/// The legacy transitional virtio-net device ID — rejected loudly (D-03).
const VIRTIO_NET_TRANSITIONAL: u32 = 0x1000;
/// The transitional virtio-blk device ID (1af4:1001) and the modern,
/// non-transitional one (1af4:1042), the 0x1040 + n family's second
/// member.  Both present the modern BARs (measured on qemu 11.1.2: the
/// same common/ISR/device/notify capabilities, BAR4 the 16 KiB window),
/// and the storage bind takes both through them — the first default of
/// plan 13-01.  The NIC's D-03 refusal is the NIC's: virtio-blk's legacy
/// interface is port I/O, which D-07 confines to the one MCH helper.
const VIRTIO_BLK_TRANSITIONAL: u32 = 0x1001;
const VIRTIO_BLK_MODERN: u32 = 0x1042;
/// The transitional virtio-gpu device ID (1af4:1010 — rejected: its
/// interface is legacy port I/O, which D-07 confines to the one MCH
/// helper) and the modern one (1af4:1050, the 0x1040 + 0x10 member).
const VIRTIO_GPU_TRANSITIONAL: u32 = 0x1010;
const VIRTIO_GPU_MODERN: u32 = 0x1050;
/// The transitional virtio-console device ID (1af4:1003 — rejected: its
/// interface is legacy port I/O) and the modern one (1af4:1043, the
/// 0x1040 + 3 member).
const VIRTIO_CONSOLE_TRANSITIONAL: u32 = 0x1003;
const VIRTIO_CONSOLE_MODERN: u32 = 0x1043;
/// The transitional virtio-sound device ID (1af4:1005 — rejected: its
/// interface is legacy port I/O) and the modern one (1af4:1059, the
/// 0x1040 + 25 member).
const VIRTIO_SOUND_TRANSITIONAL: u32 = 0x1005;
const VIRTIO_SOUND_MODERN: u32 = 0x1059;
/// The transitional virtio-input device ID (1af4:1012 — rejected: its
/// interface is legacy port I/O) and the modern one (1af4:1052, the
/// 0x1040 + 18 member).  Input rides the `gpu` profile key, as it does
/// on the aarch64 `virt` platform.
const VIRTIO_INPUT_TRANSITIONAL: u32 = 0x1012;
const VIRTIO_INPUT_MODERN: u32 = 0x1052;

/// Whether a virtio function at `device` is the multiport console this
/// kernel binds.
fn is_console_device(device: u32) -> bool {
    device == VIRTIO_CONSOLE_MODERN
}

/// Whether a virtio function at `device` is a virtio-input device this
/// kernel binds (a keyboard or a tablet).
fn is_input_device(device: u32) -> bool {
    device == VIRTIO_INPUT_MODERN
}

/// Whether a virtio function at `device` is the modern sound device.
fn is_sound_device(device: u32) -> bool {
    device == VIRTIO_SOUND_MODERN
}

/// Whether a virtio function at `device` is the GPU this kernel binds.
fn is_gpu_device(device: u32) -> bool {
    device == VIRTIO_GPU_MODERN
}

/// Whether a virtio function at `device` is a disk this kernel binds
/// (`cfg(dev_sd)` decides whether it then does).  Pure: pinned beside
/// the walk.
fn is_blk_device(device: u32) -> bool {
    device == VIRTIO_BLK_TRANSITIONAL || device == VIRTIO_BLK_MODERN
}

/// MCH PCIEXBAR (the pciexbar register) — config offset 0x60, 64-bit:
/// bits 35:28 the 256 MiB
/// window base, bits 3:1 the length (00 = 256 MiB), bit 0 the enable
/// (qemu q35.h's MCH_HOST_BRIDGE_* vocabulary).  Written as
/// `base | LENGTH_256M | PCIEXBAREN`; under the default boot this
/// rewrites SeaBIOS's own value harmlessly, under the moved-MCFG
/// perturbation it follows the table (RESEARCH Pitfall 1).
const MCH_PCIEXBAR: u8 = 0x60;
/// PCIEXBAR length field: 256 MiB (the q35 default window).
const PCIEXBAR_LENGTH_256M: u64 = 0 << 1;
/// PCIEXBAR enable bit.
const PCIEXBAR_ENABLE: u64 = 1;

/// The architectural PCI config mechanism #1 ports — the D-07 carve-out
/// lives between exactly these two.
const PORT_CF8: u16 = 0xCF8;
const PORT_CFC: u16 = 0xCFC;

/// PCI config-space offsets the walk reads.
const CFG_ID: u8 = 0x00; // vendor lo16 / device hi16
const CFG_REV_CLASS: u8 = 0x08; // rev lo8 / prog-if / subclass / class
const CFG_SECONDARY: u8 = 0x19; // bridge secondary bus
const CFG_SUBORDINATE: u8 = 0x1A; // bridge subordinate bus
const CFG_BAR0: u8 = 0x10; // six BAR dwords through 0x24
const CFG_INTERRUPT_PIN: u8 = 0x3D; // 0 / 1-4 = INTA-D

/// Class 06:04 — a PCI-to-PCI bridge (pcilscan's ccrb/ccru pair).
const CLASS_BRIDGE: u32 = 0x0604;

/// One walked bridge: where it sits and what it claims (the pcilscan
/// facts, printed per bridge).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BridgeFact {
    pub bus: u8,
    pub dev: u8,
    pub secondary: u8,
    pub subordinate: u8,
}

/// Headroom over the root-port count a q35 boot carries.
pub const MAX_BRIDGES: usize = 16;

/// Recursion guard: deeper trees than this are malformed, loudly.
const MAX_WALK_DEPTH: usize = 8;

/// What MCFG-driven discovery learned about the virtio-net NIC — the
/// facts 13-05's bind consumes (the aarch64 VirtioNetDiscovery with the
/// x86 route derivation in place of the DTB decode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioNetDiscovery {
    /// The ECAM window MCFG named (the only source; no fallback).
    pub ecam_base: u64,
    pub bus_start: u8,
    pub bus_end: u8,
    /// Coordinates of the found device (the walk probes fn 0 — the
    /// q35 devices are single-function, the aarch64 arc's shape).
    pub bus: u8,
    pub dev: u8,
    pub fun: u8,
    /// PCI revision ID (config 0x08) — >= 1 is modern.
    pub rev: u8,
    /// The INTx pin (config 0x3D): 1-4 = INTA-D.
    pub pin: u8,
    /// The derived q35 route: PIRQ letter's GSI (16 + PIRQ), from the
    /// swizzle chain up to the root-bus slot.
    pub gsi: u32,
}

/// What the walk learned of one virtio-blk disk — the facts the storage
/// bind consumes, each the NIC's counterpart.
#[cfg(dev_sd)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioBlkDiscovery {
    /// The ECAM window MCFG named.
    pub ecam_base: u64,
    pub bus: u8,
    pub dev: u8,
    pub fun: u8,
    /// Which of the two ids this disk is: 0x1001 or 0x1042.
    pub device: u32,
    pub rev: u8,
    /// The INTx pin (config 0x3D): 1-4 = INTA-D.
    pub pin: u8,
    /// The derived q35 route, as the NIC's.
    pub gsi: u32,
}

/// The disks this kernel binds — `#S`'s unit slots, in the walk's order.
#[cfg(dev_sd)]
pub const MAX_BLK_DEVICES: usize = port::devsd::MAX_UNITS;

/// What the walk learned of the virtio-gpu device — the facts the GPU bind
/// consumes.
#[cfg(dev_gpu)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioGpuDiscovery {
    pub ecam_base: u64,
    pub bus: u8,
    pub dev: u8,
    pub fun: u8,
    pub device: u32,
    pub rev: u8,
    pub pin: u8,
    pub gsi: u32,
}

/// What the walk learned of the virtio-console device — the facts the
/// console bind consumes.
#[cfg(dev_vport)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioConsoleDiscovery {
    pub ecam_base: u64,
    pub bus: u8,
    pub dev: u8,
    pub fun: u8,
    pub device: u32,
    pub rev: u8,
    pub pin: u8,
    pub gsi: u32,
}

/// What the walk learned of the modern virtio-sound device — the facts
/// the audio bind consumes.
#[cfg(dev_audio)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioSoundDiscovery {
    pub ecam_base: u64,
    pub bus: u8,
    pub dev: u8,
    pub fun: u8,
    pub device: u32,
    pub rev: u8,
    pub pin: u8,
    pub gsi: u32,
}

/// What the walk learned of a modern virtio-input device — the facts the
/// input bind consumes.  At most two are kept: the keyboard and the
/// tablet; a third is named and skipped.
#[cfg(dev_gpu)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioInputDiscovery {
    pub ecam_base: u64,
    pub bus: u8,
    pub dev: u8,
    pub fun: u8,
    pub device: u32,
    pub rev: u8,
    pub pin: u8,
    pub gsi: u32,
}

/// The virtio-input devices the walk keeps: the keyboard and the tablet.
#[cfg(dev_gpu)]
pub const MAX_INPUT_DEVICES: usize = 2;

/// The published discovery: MCFG facts, the walked bridge topology, and
/// the device facts — written once for 13-05's bind (no second walk).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Discovery {
    pub mcfg: McfgEntry,
    pub bridges: [BridgeFact; MAX_BRIDGES],
    pub nbridges: usize,
    pub nic: Option<VirtioNetDiscovery>,
    /// The `nicbar=<address>` boot token ([`nic_bar_token`]): the address
    /// the bind assigns the NIC's BAR at instead of keeping firmware's.
    pub nic_bar: Option<u64>,
    /// The `blkbar=<address>` boot token ([`blk_bar_token`]): where the
    /// bind assigns the disks' BARs instead of keeping firmware's.
    pub blk_bar: Option<u64>,
    /// The virtio-blk disks, in the walk's order, each in the first free
    /// slot (a disk beyond the fourth is named and skipped).
    #[cfg(dev_sd)]
    pub blk: [Option<VirtioBlkDiscovery>; MAX_BLK_DEVICES],
    /// The modern virtio-gpu device.
    #[cfg(dev_gpu)]
    pub gpu: Option<VirtioGpuDiscovery>,
    /// The modern virtio-console device.
    #[cfg(dev_vport)]
    pub port: Option<VirtioConsoleDiscovery>,
    /// The modern virtio-sound device.
    #[cfg(dev_audio)]
    pub audio: Option<VirtioSoundDiscovery>,
    /// The virtio-input devices in the walk's order, each in the first
    /// free slot (one beyond the tablet is named and skipped).
    #[cfg(dev_gpu)]
    pub input: [Option<VirtioInputDiscovery>; MAX_INPUT_DEVICES],
}

/// What an `<key><address>` boot token said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddressToken {
    Absent,
    Address(u64),
    NoDigits,
    NotANumber,
}

impl AddressToken {
    /// The token as the boot takes it: the address, or the key's own
    /// words for a malformed one.
    fn or_err(
        self,
        no_digits: &'static str,
        not_a_number: &'static str,
    ) -> Result<Option<u64>, &'static str> {
        match self {
            AddressToken::Absent => Ok(None),
            AddressToken::Address(at) => Ok(Some(at)),
            AddressToken::NoDigits => Err(no_digits),
            AddressToken::NotANumber => Err(not_a_number),
        }
    }
}

/// The address of an `<key><address>` boot token (`nicbar=`, `blkbar=`):
/// decimal or `0x` hexadecimal.
fn address_token(cmdline: &[u8], key: &[u8]) -> AddressToken {
    let Some(value) =
        cmdline.split(|&b| b == b' ' || b == b'\t').find_map(|word| word.strip_prefix(key))
    else {
        return AddressToken::Absent;
    };
    let Ok(text) = core::str::from_utf8(value) else {
        return AddressToken::NotANumber;
    };
    let (digits, radix) = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(rest) => (rest, 16),
        None => (text, 10),
    };
    if digits.is_empty() {
        return AddressToken::NoDigits;
    }
    match u64::from_str_radix(digits, radix) {
        Ok(at) => AddressToken::Address(at),
        Err(_) => AddressToken::NotANumber,
    }
}

/// The `nicbar=<address>` boot token: the NIC's modern BAR is assigned at
/// `<address>` instead of kept where the firmware placed it — the leg
/// that exercises a BAR above the alias on a machine whose firmware
/// keeps every BAR low (.planning/SCALE-AUDIT.md, M8).  The address is
/// decimal or `0x` hexadecimal.  Absent: `Ok(None)`; malformed: `Err`,
/// which the boot prints before it keeps firmware's placement.
pub fn nic_bar_token(cmdline: &[u8]) -> Result<Option<u64>, &'static str> {
    address_token(cmdline, b"nicbar=").or_err("nicbar= has no digits", "nicbar= is not a number")
}

/// The `blkbar=<address>` boot token: the disks' modern BARs
/// are assigned from `<address>` instead of kept where the firmware
/// placed them — the first disk of the walk at the address, each next one
/// a BAR's size on ([`blk_bar_at`]) — the leg that exercises a disk's
/// register block above the alias.  Absent: `Ok(None)`; malformed:
/// `Err`, which the discovery prints before it keeps firmware's
/// placement.
pub fn blk_bar_token(cmdline: &[u8]) -> Result<Option<u64>, &'static str> {
    address_token(cmdline, b"blkbar=").or_err("blkbar= has no digits", "blkbar= is not a number")
}

/// The address the `blkbar=` token gives disk `n` of the walk: the
/// token's for the first, a BAR's size on for each next.  `None` when
/// that runs past a u64 (the disk is then not bound, loudly).
#[cfg(any(test, dev_sd))]
const fn blk_bar_at(first: u64, n: u64, bar_size: u64) -> Option<u64> {
    match n.checked_mul(bar_size) {
        Some(step) => first.checked_add(step),
        None => None,
    }
}

/// The part of the device range `[base, base + span)` the alias does not
/// reach: `[pa, pa + len)` to map, `None` when all of it is below the
/// alias's fourth gibibyte.  `Err` when the part is not whole 4 KiB pages
/// (no page table maps less): a firmware table nobody can follow.
pub(crate) fn above_alias(base: u64, span: u64) -> Result<Option<(u64, u64)>, &'static str> {
    let Some(end) = base.checked_add(span) else {
        return Err("a device range wraps");
    };
    let limit = crate::proc::MMIO_ALIAS_LIMIT;
    if end <= limit {
        return Ok(None);
    }
    let pa = base.max(limit);
    if !pa.is_multiple_of(4096) || !(end - pa).is_multiple_of(4096) {
        return Err("a device range above the alias is not whole 4 KiB pages");
    }
    Ok(Some((pa, end - pa)))
}
/// The publish-once cell: discovery runs once from print_machine_info
/// (boot context, long before sti — discovery is NOT IRQ-driven), and
/// 13-05's bind reads it later in the same boot context.
static DISCOVERY: SyncUnsafeCell<Option<Discovery>> = SyncUnsafeCell::new(None);

/// The IDT vector the bound virtio-net line was armed at — the trap
/// dispatch's guard (zero hardcoded vectors: the discovery cell carries
/// the GSI; the bind derives the vector, arms the IOAPIC RTE at it, and
/// publishes it here).  Written once by the bind inside the pre-sti
/// window, read lock-free from IRQ context thereafter (the aarch64
/// virtio_irq_intid analog).
#[cfg(dev_ether)]
static VIRTIO_VECTOR: SyncUnsafeCell<Option<u8>> = SyncUnsafeCell::new(None);

/// The bound virtio-net device's IDT vector, if a bind published one
/// (None until the bind ran — the dispatch arm never matches then).
#[cfg(dev_ether)]
pub fn virtio_irq_vector() -> Option<u8> {
    // SAFETY: publish-once — written by the bind in boot context (IF=0,
    // before sti), read lock-free from the trap dispatch thereafter.
    *unsafe { &*VIRTIO_VECTOR.get() }
}

// ---------------------------------------------------------------------------
// The D-07 carve-out: the kernel's ONE CF8/CFC access (see the module
// header).  Everything else in this file reaches config space via ECAM.
// ---------------------------------------------------------------------------

/// The CF8/CFC config-mechanism guard (SMP-03, T-05-22): the paired
/// address-port (0xCF8) write + data-port (0xCFC) access must never
/// interleave between two CPUs (a torn pair reads/writes the WRONG
/// config register — a BAR or DMA register corrupted under a concurrent
/// access).  `IrqSpinLock` at `LockRank::DevTop` (10) — the
/// device-subsystem rank; held across the address+data pair only.
static PCI_CFG_PORTS: IrqSpinLock<()> = IrqSpinLock::new("pci_cfg", LockRank::DevTop, ());

/// Read — and optionally write — one 32-bit config register of the MCH
/// host bridge (bus 0, device 0, function 0 — a q35 machine fact, like
/// COM1 for the console) through the architectural CF8/CFC ports,
/// returning the register's value after the operation.  This is the
/// only port-I/O config path in the kernel (host-bridge register
/// programming, never device access).
fn mch_cfg32(offset: u8, write: Option<u32>) -> u32 {
    // Mechanism #1 address: enable bit 31, the MCH's bus/dev/fn are all
    // zero, so only the register offset rides the low byte.
    let addr = 0x8000_0000u32 | ((offset & 0xFC) as u32);
    // The paired CF8 write + CFC access serialize across CPUs (SMP-03,
    // T-05-22) — a concurrent pair on a sibling CPU can never interleave
    // between the address and data halves.
    let node = LockNode::new();
    let _guard = PCI_CFG_PORTS.lock(&node);
    // SAFETY: ports 0xCF8/0xCFC are the architectural config-mechanism
    // ports, always mapped; pio's asm is a cfg(not(test)) no-op on the
    // host, so the helper is host-compilable without side effects.
    unsafe {
        pio::outl(PORT_CF8, addr);
        if let Some(v) = write {
            pio::outl(PORT_CFC, v);
        }
        pio::inl(PORT_CFC)
    }
}

// ---------------------------------------------------------------------------
// ECAM access: volatile reads over the window MCFG named, reached
// through `kaddr` wherever firmware placed it (the lapic.rs read family
// re-keyed over the ECAM span).
// ---------------------------------------------------------------------------

/// The function's config-space byte address inside the ECAM window:
/// base + (bus<<20 | dev<<15 | fn<<12) + off.  ECAM is memory-mapped
/// config space — byte granularity, NO alignment mask (the & 0xFC that
/// CF8's mechanism #1 genuinely requires lives only in mch_cfg32; an
/// ECAM-side mask silently redirects every sub-dword field read — the
/// device ID at 0x02 re-read the vendor, the pin at 0x3D read the
/// interrupt LINE — and the walk skips the device as unidentified).
fn ecam_addr(base: u64, bus: u8, dev: u8, fun: u8, off: u8) -> u64 {
    base
        + ((bus as u64) << 20)
        + ((dev as u64) << 15)
        + ((fun as u64) << 12)
        + off as u64
}

fn ecam_read32(base: u64, bus: u8, dev: u8, fun: u8, off: u8) -> u32 {
    let addr = ecam_addr(base, bus, dev, fun, off);
    // SAFETY: the walk only runs with bus inside the MCFG range, and the
    // window wherever firmware placed it is mapped (discover_and_print
    // maps the part above the alias before the walk): kaddr reaches it.
    // A 32-bit read at the computed address stays inside the function's
    // 4 KiB config page.
    unsafe { read_volatile(kaddr(addr) as *const u32) }
}

fn ecam_read16(base: u64, bus: u8, dev: u8, fun: u8, off: u8) -> u16 {
    let addr = ecam_addr(base, bus, dev, fun, off);
    // SAFETY: as ecam_read32; the 16-bit read is width-matched to the
    // vendor/device field.
    unsafe { read_volatile(kaddr(addr) as *const u16) }
}

fn ecam_read8(base: u64, bus: u8, dev: u8, fun: u8, off: u8) -> u8 {
    let addr = ecam_addr(base, bus, dev, fun, off);
    // SAFETY: as ecam_read32; the byte read is width-matched to the
    // revision/pin fields.
    unsafe { read_volatile(kaddr(addr) as *const u8) }
}

/// A plain MMIO read outside ECAM (the RCBA IRR
/// registers live in the ICH9's fixed window, not config space).
fn mmio_read16(addr: u64) -> u16 {
    // SAFETY: callers pass the RCBA's fixed window, below the alias
    // (the base is read from the LPC's config space and masked); the
    // volatile read is the MMIO floor.
    unsafe { read_volatile(kaddr(addr) as *const u16) }
}

// ---------------------------------------------------------------------------
// The q35 INTx -> GSI derivation (RESEARCH Pitfall 7, source-verified):
// qemu wires PIRQ[A-H] -> GSI 16+ unconditionally (ich9_pirq_to_gsi),
// and the root bus's default route table maps slot S raising intx i to
// PIRQ (S + i) % 4 + 4 (PIRQ E-H).  A device behind bridges swizzles
// intx = (slot + intx) % 4 per crossing (the PCI standard rotation,
// qemu's pci_swizzle_map_irq_fn), folding up to the root-bus slot.  The
// chipset wiring convention is platform DATA with this printed
// provenance — not a per-device hardcode (the NETDRV-01 doctrine's x86
// enforcement); the RCBA IRR registers cross-check it for the D25-D31
// slots where they exist.
// ---------------------------------------------------------------------------

/// The PIRQ letters, index 0-7 = PIRQ A-H.
const PIRQ_LETTERS: [char; 8] = ['A', 'B', 'C', 'D', 'E', 'F', 'G', 'H'];

/// The PIRQ->GSI bias (qemu's ich9_pirq_to_gsi: pirq + 16).
const PIRQ_GSI_BASE: u32 = 16;

/// The intx name for a 1-based pin (1-4 -> a-d).
fn intx_name(pin: u8) -> &'static str {
    match pin {
        1 => "inta",
        2 => "intb",
        3 => "intc",
        4 => "intd",
        _ => "intx",
    }
}

/// Fold the swizzle chain: `chain` lists the ancestor bridge slots from
/// the ROOT side down to the device's immediate parent; `dev_slot` is
/// the device's own slot; `pin` its 1-based INTx pin.  Returns
/// (root_slot, pirq) — the q35 root-bus formula applied at the top.
fn root_route(dev_slot: u8, pin: u8, chain: &[u8]) -> (u8, u8) {
    // 0-based intx at the device, swizzled up one crossing per bridge.
    let mut intx = (pin.saturating_sub(1).min(3)) as u32;
    let mut slot = dev_slot;
    // Innermost crossing first: the chain is root-first, so fold in
    // reverse.
    for &ancestor in chain.iter().rev() {
        intx = (slot as u32 + intx) % 4;
        slot = ancestor;
    }
    // The root-bus default table: slot S raising intx i -> PIRQ
    // (S + i) % 4 + 4 (PIRQ E-H), GSI = 16 + PIRQ.
    let pirq = ((slot as u32 + intx) % 4 + 4) as u8;
    (slot, pirq)
}

/// Cross-check the derived route against the ICH9 RCBA IRR registers,
/// which exist for root-bus slots 25-31 (0x3140-family, one 16-bit
/// register per slot): nibbles 3:0 INTA, 7:4 INTB, 11:8 INTC, 15:12
/// INTD, each naming PIRQ A-H (0-7).  Any disagreement prints LOUD
/// (this is the provenance cross-check, not a gate the kernel enforces).
fn rcba_irr_cross_check(ecam_base: u64, root_slot: u8, root_intx: u32, derived_pirq: u8) {
    let slot = root_slot as u32;
    if !(25..=31).contains(&slot) {
        return; // no IRR register exists for this slot
    }
    // The RCBA base lives in the LPC's config 0xF0 (bus 0/dev 31/fn 0),
    // bit 0 enable, bits 31:14 the base — read via ECAM (config-space
    // access through the window; only port I/O is confined by D-07).
    let rcba_reg = ecam_read32(ecam_base, 0, 31, 0, 0xF0);
    if rcba_reg & 1 == 0 {
        println!("pci: rcba disabled — irr cross-check skipped");
        return;
    }
    let irr_addr = ((rcba_reg & 0xFFFF_C000) as u64) + 0x3140 + 2 * (slot as u64 - 25);
    let irr = mmio_read16(irr_addr);
    let nib = ((irr >> (root_intx * 4)) & 0xF) as u8;
    if nib == derived_pirq {
        println!("pci: irr cross-check d{slot}ir {irr:#06x} pirq {} (agrees)", PIRQ_LETTERS[nib as usize % 8]);
    } else {
        println!(
            "pci: irr MISMATCH: derived pirq {} but rcba d{slot}ir {irr:#06x} names pirq {nib}",
            PIRQ_LETTERS[derived_pirq as usize % 8]
        );
    }
}

// ---------------------------------------------------------------------------
// The recursive bus walk (D-08, the pcilscan shape): scan a bus, print
// and record each bridge, recurse into secondary buses; find the
// virtio-net function with the aarch64 reject logic verbatim.
// ---------------------------------------------------------------------------

/// Scan one bus (fn 0 of each device), recursing through bridges.
/// `chain` carries the ancestor bridge slots from the root side (for
/// the INTx swizzle fold).
fn scan_bus(d: &mut Discovery, bus: u8, chain: &[u8], depth: usize) {
    let base = d.mcfg.base;
    for dev in 0..32u8 {
        let vendor = ecam_read16(base, bus, dev, 0, CFG_ID);
        if vendor as u32 == 0xFFFF {
            continue; // absent function
        }
        let device = ecam_read16(base, bus, dev, 0, CFG_ID + 2) as u32;
        let rev_class = ecam_read32(base, bus, dev, 0, CFG_REV_CLASS);
        let class = rev_class >> 16; // prog-if lo8, subclass, class hi8
        if class == CLASS_BRIDGE {
            // The bridge header: secondary at 0x19, subordinate at 0x1A.
            let secondary = ecam_read8(base, bus, dev, 0, CFG_SECONDARY);
            let subordinate = ecam_read8(base, bus, dev, 0, CFG_SUBORDINATE);
            println!(
                "pci: bridge {bus:02x}:{dev:02x}.0 secondary {secondary:#04x} subordinate {subordinate:#04x}"
            );
            if d.nbridges < MAX_BRIDGES {
                d.bridges[d.nbridges] =
                    BridgeFact { bus, dev, secondary, subordinate };
                d.nbridges += 1;
            }
            let in_range = secondary >= d.mcfg.start_bus
                && secondary <= d.mcfg.end_bus
                && secondary != bus;
            if in_range && depth < MAX_WALK_DEPTH {
                let mut deeper = [0u8; MAX_BRIDGES];
                deeper[..chain.len()].copy_from_slice(chain);
                deeper[chain.len()] = dev;
                scan_bus(d, secondary, &deeper[..chain.len() + 1], depth + 1);
            }
        } else if vendor as u32 == VIRTIO_VENDOR {
            let rev = (rev_class & 0xFF) as u8;
            if device == VIRTIO_NET_TRANSITIONAL {
                println!(
                    "pci: virtio-net {:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rejected (transitional, modern-only)",
                    vendor
                );
                continue;
            }
            if device == VIRTIO_NET_MODERN && rev == 0 {
                println!(
                    "pci: virtio-net {:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rev {rev:02x} rejected (pre-1.0)",
                    vendor
                );
                continue;
            }
            if device == VIRTIO_NET_MODERN {
                let pin = ecam_read8(base, bus, dev, 0, CFG_INTERRUPT_PIN);
                let mut nbars = 0;
                for bar in 0..6u8 {
                    if ecam_read32(base, bus, dev, 0, CFG_BAR0 + bar * 4) != 0 {
                        nbars += 1;
                    }
                }
                println!(
                    "pci: virtio-net {vendor:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rev {rev:02x} pin {pin} ({}) bars {nbars}",
                    intx_name(pin)
                );
                // The route derivation: swizzle up the chain, then the
                // q35 root-bus formula; the provenance print names every
                // hop (the aarch64 `inta -> spi N` analog).
                let (root_slot, pirq) = root_route(dev, pin, chain);
                let gsi = PIRQ_GSI_BASE + pirq as u32;
                println!(
                    "pci: {} -> gsi {gsi} (q35 root slot {root_slot}, pirq {}: 16+{pirq})",
                    intx_name(pin),
                    PIRQ_LETTERS[pirq as usize % 8]
                );
                rcba_irr_cross_check(base, root_slot, (pin.saturating_sub(1).min(3)) as u32, pirq);
                d.nic = Some(VirtioNetDiscovery {
                    ecam_base: base,
                    bus_start: d.mcfg.start_bus,
                    bus_end: d.mcfg.end_bus,
                    bus,
                    dev,
                    fun: 0,
                    rev,
                    pin,
                    gsi,
                });
            }
            // A virtio-gpu device: the modern
            // 1af4:1050 only.  The transitional 1af4:1010 is refused by
            // its own id (its legacy interface is port I/O, D-07's
            // confine), and a rev-0 modern id is pre-1.0.
            if device == VIRTIO_GPU_TRANSITIONAL {
                println!(
                    "pci: virtio-gpu {:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rejected (transitional, modern-only)",
                    vendor
                );
                continue;
            }
            if device == VIRTIO_GPU_MODERN && rev == 0 {
                println!(
                    "pci: virtio-gpu {:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rev {rev:02x} rejected (pre-1.0)",
                    vendor
                );
                continue;
            }
            if is_gpu_device(device) {
                let pin = ecam_read8(base, bus, dev, 0, CFG_INTERRUPT_PIN);
                let mut nbars = 0;
                for bar in 0..6u8 {
                    if ecam_read32(base, bus, dev, 0, CFG_BAR0 + bar * 4) != 0 {
                        nbars += 1;
                    }
                }
                let (root_slot, pirq) = root_route(dev, pin, chain);
                let gsi = PIRQ_GSI_BASE + pirq as u32;
                println!(
                    "pci: virtio-gpu {vendor:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rev {rev:02x} pin {pin} ({}) bars {nbars}",
                    intx_name(pin)
                );
                println!(
                    "pci: {} -> gsi {gsi} (q35 root slot {root_slot}, pirq {}: 16+{pirq})",
                    intx_name(pin),
                    PIRQ_LETTERS[pirq as usize % 8]
                );
                #[cfg(dev_gpu)]
                {
                    d.gpu = Some(VirtioGpuDiscovery {
                        ecam_base: base,
                        bus,
                        dev,
                        fun: 0,
                        device,
                        rev,
                        pin,
                        gsi,
                    });
                }
                #[cfg(not(dev_gpu))]
                println!(
                    "pci: virtio-gpu at {bus:02x}:{dev:02x}.0 is not bound: this kernel's profile declares no `gpu` device"
                );
                continue;
            }
            // A virtio-console device: the modern 1af4:1043
            // only (the gate boots it with disable-legacy=on).
            if device == VIRTIO_CONSOLE_TRANSITIONAL {
                println!(
                    "pci: virtio-console {:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rejected (transitional, modern-only)",
                    vendor
                );
                continue;
            }
            if device == VIRTIO_CONSOLE_MODERN && rev == 0 {
                println!(
                    "pci: virtio-console {:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rev {rev:02x} rejected (pre-1.0)",
                    vendor
                );
                continue;
            }
            if is_console_device(device) {
                let pin = ecam_read8(base, bus, dev, 0, CFG_INTERRUPT_PIN);
                let mut nbars = 0;
                for bar in 0..6u8 {
                    if ecam_read32(base, bus, dev, 0, CFG_BAR0 + bar * 4) != 0 {
                        nbars += 1;
                    }
                }
                let (root_slot, pirq) = root_route(dev, pin, chain);
                let gsi = PIRQ_GSI_BASE + pirq as u32;
                println!(
                    "pci: virtio-console {vendor:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rev {rev:02x} pin {pin} ({}) bars {nbars}",
                    intx_name(pin)
                );
                println!(
                    "pci: {} -> gsi {gsi} (q35 root slot {root_slot}, pirq {}: 16+{pirq})",
                    intx_name(pin),
                    PIRQ_LETTERS[pirq as usize % 8]
                );
                #[cfg(dev_vport)]
                {
                    d.port = Some(VirtioConsoleDiscovery {
                        ecam_base: base,
                        bus,
                        dev,
                        fun: 0,
                        device,
                        rev,
                        pin,
                        gsi,
                    });
                }
                #[cfg(not(dev_vport))]
                println!(
                    "pci: virtio-console at {bus:02x}:{dev:02x}.0 is not bound: this kernel's profile declares no `vport` device"
                );
                continue;
            }
            // A virtio-input device: the modern 1af4:1052 only (the
            // desktop gate boots it with disable-legacy=on).  At most two
            // are kept — the keyboard and the tablet.
            if device == VIRTIO_INPUT_TRANSITIONAL {
                println!(
                    "pci: virtio-input {:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rejected (transitional, modern-only)",
                    vendor
                );
                continue;
            }
            if device == VIRTIO_INPUT_MODERN && rev == 0 {
                println!(
                    "pci: virtio-input {:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rev {rev:02x} rejected (pre-1.0)",
                    vendor
                );
                continue;
            }
            if is_input_device(device) {
                let pin = ecam_read8(base, bus, dev, 0, CFG_INTERRUPT_PIN);
                let mut nbars = 0;
                for bar in 0..6u8 {
                    if ecam_read32(base, bus, dev, 0, CFG_BAR0 + bar * 4) != 0 {
                        nbars += 1;
                    }
                }
                let (root_slot, pirq) = root_route(dev, pin, chain);
                let gsi = PIRQ_GSI_BASE + pirq as u32;
                println!(
                    "pci: virtio-input {vendor:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rev {rev:02x} pin {pin} ({}) bars {nbars}",
                    intx_name(pin)
                );
                println!(
                    "pci: {} -> gsi {gsi} (q35 root slot {root_slot}, pirq {}: 16+{pirq})",
                    intx_name(pin),
                    PIRQ_LETTERS[pirq as usize % 8]
                );
                #[cfg(dev_gpu)]
                match d.input.iter_mut().find(|slot| slot.is_none()) {
                    Some(slot) => {
                        *slot = Some(VirtioInputDiscovery {
                            ecam_base: base,
                            bus,
                            dev,
                            fun: 0,
                            device,
                            rev,
                            pin,
                            gsi,
                        });
                    }
                    None => println!(
                        "pci: virtio-input at {bus:02x}:{dev:02x}.0 is named and skipped (beyond the keyboard and the tablet)"
                    ),
                }
                #[cfg(not(dev_gpu))]
                println!(
                    "pci: virtio-input at {bus:02x}:{dev:02x}.0 is not bound: this kernel's profile declares no `gpu` device (input rides the `gpu` key)"
                );
                continue;
            }
            // A virtio-sound device: the modern 1af4:1059 only (the gate
            // boots it with disable-legacy=on).
            if device == VIRTIO_SOUND_TRANSITIONAL {
                println!(
                    "pci: virtio-sound {:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rejected (transitional, modern-only)",
                    vendor
                );
                continue;
            }
            if device == VIRTIO_SOUND_MODERN && rev == 0 {
                println!(
                    "pci: virtio-sound {:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rev {rev:02x} rejected (pre-1.0)",
                    vendor
                );
                continue;
            }
            if is_sound_device(device) {
                let pin = ecam_read8(base, bus, dev, 0, CFG_INTERRUPT_PIN);
                let mut nbars = 0;
                for bar in 0..6u8 {
                    if ecam_read32(base, bus, dev, 0, CFG_BAR0 + bar * 4) != 0 {
                        nbars += 1;
                    }
                }
                let (root_slot, pirq) = root_route(dev, pin, chain);
                let gsi = PIRQ_GSI_BASE + pirq as u32;
                println!(
                    "pci: virtio-sound {vendor:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rev {rev:02x} pin {pin} ({}) bars {nbars}",
                    intx_name(pin)
                );
                println!(
                    "pci: {} -> gsi {gsi} (q35 root slot {root_slot}, pirq {}: 16+{pirq})",
                    intx_name(pin),
                    PIRQ_LETTERS[pirq as usize % 8]
                );
                #[cfg(dev_audio)]
                {
                    d.audio = Some(VirtioSoundDiscovery {
                        ecam_base: base,
                        bus,
                        dev,
                        fun: 0,
                        device,
                        rev,
                        pin,
                        gsi,
                    });
                }
                #[cfg(not(dev_audio))]
                println!(
                    "pci: virtio-sound at {bus:02x}:{dev:02x}.0 is not bound: this kernel's profile declares no `audio` device"
                );
                continue;
            }
            // A virtio-blk disk: found, routed and
            // printed whatever the profile declares, and recorded for the
            // storage bind under cfg(dev_sd) — in the walk's order, each
            // in the first free slot.
            if is_blk_device(device) {
                let pin = ecam_read8(base, bus, dev, 0, CFG_INTERRUPT_PIN);
                let mut nbars = 0;
                for bar in 0..6u8 {
                    if ecam_read32(base, bus, dev, 0, CFG_BAR0 + bar * 4) != 0 {
                        nbars += 1;
                    }
                }
                let (root_slot, pirq) = root_route(dev, pin, chain);
                let gsi = PIRQ_GSI_BASE + pirq as u32;
                println!(
                    "pci: virtio-blk {vendor:04x}:{device:04x} at {bus:02x}:{dev:02x}.0 rev {rev:02x} pin {pin} ({}) bars {nbars}",
                    intx_name(pin)
                );
                println!(
                    "pci: {} -> gsi {gsi} (q35 root slot {root_slot}, pirq {}: 16+{pirq})",
                    intx_name(pin),
                    PIRQ_LETTERS[pirq as usize % 8]
                );
                rcba_irr_cross_check(base, root_slot, (pin.saturating_sub(1).min(3)) as u32, pirq);
                #[cfg(dev_sd)]
                match d.blk.iter_mut().find(|slot| slot.is_none()) {
                    Some(slot) => {
                        *slot = Some(VirtioBlkDiscovery {
                            ecam_base: base,
                            bus,
                            dev,
                            fun: 0,
                            device,
                            rev,
                            pin,
                            gsi,
                        })
                    }
                    None => println!(
                        "pci: virtio-blk at {bus:02x}:{dev:02x}.0 is past the {MAX_BLK_DEVICES} disks this kernel binds — skipped"
                    ),
                }
                #[cfg(not(dev_sd))]
                println!(
                    "pci: virtio-blk at {bus:02x}:{dev:02x}.0 is not bound: this kernel's profile declares no `sd` device"
                );
            }
        }
    }
}

/// Discover the ECAM window, the bridge topology, and the virtio-net
/// device from the ACPI MCFG facts, printing one `pci: ` line per fact
/// (the aarch64 discover_and_print arc): map the window's part above the
/// alias (firmware may place it anywhere), program PCIEXBAR from the
/// parsed base with the old->new audit print, walk recursively from bus
/// 0, derive the INTx->GSI route with its provenance print, and publish
/// the discovery once for 13-05's bind — with `nic_bar` and `blk_bar`,
/// the `nicbar=` and `blkbar=` boot tokens' addresses.  Absence is loud
/// and means no discovery (the gates assert presence).
pub fn discover_and_print(acpi: &Acpi, nic_bar: Option<u64>, blk_bar: Option<u64>) {
    let Some(mcfg) = acpi.mcfg else {
        println!("pci: no MCFG table — no ecam window (no fallback)");
        return;
    };
    if mcfg.end_bus < mcfg.start_bus {
        println!("pci: MCFG bus range {:#04x}-{:#04x} inverted", mcfg.start_bus, mcfg.end_bus);
        return;
    }
    let span = ((mcfg.end_bus - mcfg.start_bus) as u64 + 1) << 20;
    // Map any portion of the firmware window above the low MMIO alias.
    match above_alias(mcfg.base, span) {
        Ok(None) => {}
        Ok(Some((pa, len))) => match crate::directmap::map_device(pa, len) {
            Ok(pages) => println!(
                "pci: MCFG window {:#x}+{span:#x}: {pa:#x}+{len:#x} above the 4 GiB alias, mapped ({pages} table pages)",
                mcfg.base
            ),
            Err(why) => {
                println!("pci: MCFG window {:#x}+{span:#x} cannot be mapped: {why}", mcfg.base);
                return;
            }
        },
        Err(why) => {
            println!("pci: MCFG window {:#x}+{span:#x}: {why}", mcfg.base);
            return;
        }
    }

    // Program the MCH PCIEXBAR from the parsed base — the SeaBIOS
    // hazard step (RESEARCH Pitfall 1): under the default boot this
    // rewrites SeaBIOS's own value harmlessly; under the moved-MCFG
    // perturbation it MOVES the window to where the table says.  The
    // pciexbar old->new print is the audit line every gate log carries.
    let old_lo = mch_cfg32(MCH_PCIEXBAR, None);
    let old_hi = mch_cfg32(MCH_PCIEXBAR + 4, None);
    let old = (old_hi as u64) << 32 | old_lo as u64;
    let new = mcfg.base | PCIEXBAR_LENGTH_256M | PCIEXBAR_ENABLE;
    mch_cfg32(MCH_PCIEXBAR, Some(new as u32));
    mch_cfg32(MCH_PCIEXBAR + 4, Some((new >> 32) as u32));
    println!("pciexbar: {old:#x} -> {new:#x}");

    let mut d = Discovery {
        mcfg,
        bridges: [BridgeFact { bus: 0, dev: 0, secondary: 0, subordinate: 0 }; MAX_BRIDGES],
        nbridges: 0,
        nic: None,
        nic_bar,
        blk_bar,
        #[cfg(dev_sd)]
        blk: [None; MAX_BLK_DEVICES],
        #[cfg(dev_gpu)]
        gpu: None,
        #[cfg(dev_vport)]
        port: None,
        #[cfg(dev_audio)]
        audio: None,
        #[cfg(dev_gpu)]
        input: [None; MAX_INPUT_DEVICES],
    };
    scan_bus(&mut d, mcfg.start_bus, &[], 0);
    if d.nic.is_none() {
        println!("pci: no virtio-net device found");
    }
    #[cfg(dev_gpu)]
    if d.gpu.is_none() {
        println!("pci: no virtio-gpu device found");
    }
    #[cfg(dev_vport)]
    if d.port.is_none() {
        println!("pci: no virtio-console device found");
    }
    #[cfg(dev_audio)]
    if d.audio.is_none() {
        println!("pci: no virtio-sound device found");
    }
    // A GPU profile names its input devices: none found is worth a line
    // (the gpu gate boots without them; the desktop does not).
    #[cfg(dev_gpu)]
    if d.input.iter().all(Option::is_none) {
        println!("pci: no virtio-input device found");
    }
    // A disk-less machine is a legal boot: `#S` then binds no unit and
    // says so (the storage bind's own line).
    #[cfg(dev_sd)]
    if d.blk.iter().all(Option::is_none) {
        println!("pci: no virtio-blk device found");
    }
    // SAFETY: publish-once — discovery runs once from
    // print_machine_info (boot context, long before sti — discovery is
    // not IRQ-driven), and 13-05's bind reads it later in the same boot
    // context; the cell is never written again (the gic registry
    // discipline).
    unsafe {
        *DISCOVERY.get() = Some(d);
    }
}

// ---------------------------------------------------------------------------
// The virtio-net bind (13-05 Task 2, X64-04) — the aarch64 platform/virt
// bind arc re-keyed over `kaddr`: the four port seams (PciCfg
// over ECAM, CommonCfg over the assigned BAR, RingMem over the ring
// pages, Uart already done at devcons), BAR sizing + assignment from the
// q35 MMIO window derived from live config, the modern-only negotiation
// with its audit print, the §4.1.5.1.3 queue bring-up, RX pre-post +
// DRIVER_OK, the ISR-read-first IRQ handler, and the driver-ops surface
// devether publishes as /net/ether0.  cfg(dev_ether) per D-01a's
// idle-unbound-then-bound staging; everything the idle build needs stays
// ungated above.
//
// Virtqueue publication uses RingMem's release/acquire fences on x86 TSO.
// EVENT_IDX is not negotiated; a store-to-load notification suppression
// check would require stronger ordering. MMIO registers use the shared
// kernel alias, not a process's low address space.
// ---------------------------------------------------------------------------

/// The IDT vector the NIC's line is armed at — the bind's own arming
/// decision, the first spare past the timer in the 0x20..=0x3F IRQ span
/// trap.rs documents.  The dispatch guards on the PUBLISHED value (the
/// VIRTIO_VECTOR cell), never on this constant — zero hardcoded vectors
/// at the dispatch; moving the arming choice is a one-line change with
/// no dispatch edit.
#[cfg(dev_ether)]
const VIRTIO_NET_VECTOR: u8 = 0x21;

/// PCI config-space offsets the bind touches beyond the discovery set.
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
const PCI_OFF_COMMAND: u8 = 0x04;
/// PCI_COMMAND bits: Memory Space (1) and Bus Master (2) — both
/// explicit: qemu's modern virtio path never auto-enables bus-master,
/// and without it DMA silently does nothing.
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
const PCI_COMMAND_MEMORY: u16 = 1 << 1;
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
const PCI_COMMAND_MASTER: u16 = 1 << 2;
/// The first BAR register's config offset (BAR i at 0x10 + 4i — the
/// caps' own bar field picks WHICH one; no hardcoded BAR index).
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
const PCI_OFF_BAR0: u8 = 0x10;

/// One 4 KiB page per RX buffer (12-byte header + 1514 max frame fits
/// trivially).
#[cfg(dev_ether)]
const RX_PAYLOAD_CAP: u32 = 4096;
/// qsize/2 two-descriptor chains — qemu's 256-entry queue posts 128.
#[cfg(dev_ether)]
const MAX_RX_SLOTS: usize = (virtio::MAX_QSIZE / 2) as usize;
/// TX slots mirror RX; each carries its own 4 KiB frame page for the
/// ring's lifetime (devether's write path copies the frame in; the page
/// frees when the slot's used entry retires — no allocation mid-IRQ).
#[cfg(dev_ether)]
const MAX_TX_SLOTS: usize = (virtio::MAX_QSIZE / 2) as usize;

/// Bounded used-ring retire per queue per invocation (T-07-13): at most
/// qsize/2 chains are outstanding, so a quiet queue always drains
/// inside the cap; under a storm the completions arriving mid-drain
/// re-assert the level line after EOI, so the leftover is picked up by
/// the next invocation — a wedge manifests as a gate timeout, never
/// silence.
#[cfg(dev_ether)]
const DRAIN_CAP: u32 = virtio::MAX_QSIZE as u32;

/// The per-frame RX extraction buffer's capacity: the IRQ
/// handler copies each retired frame into this MTU-cap stack buffer
/// UNDER the VIRTIO_NET guard, then ingresses the copy AFTER the guard
/// drops (rx_ingress takes netif's own NetIrq-90 port locks — equal-rank
/// nesting is a D-26 panic).  2048 covers the 1514-byte MTU class with
/// headroom; an over-cap frame is a device/protocol fault (T-07-12) —
/// counted, recycled, never ingressed.
#[cfg(dev_ether)]
const RX_INGRESS_CAP: usize = 2048;

/// Ring state shared by the IRQ handler, TX post and stats snapshot.
#[cfg(dev_ether)]
struct VirtioNetState {
    /// The ISR byte's physical address (the isr cap's BAR window) — the
    /// handler's FIRST read (read-to-ack, §4.1.4.5).
    isr: u64,
    /// The device-config region's physical address: the MAC at offset 0,
    /// the link status le16 at offset 6 (§5.1.4).
    devcfg: u64,
    /// The notify window.
    notify: VolatileMem,
    rx: Ring<VolatileMem>,
    tx: Ring<VolatileMem>,
    rx_notify_off: usize,
    /// TX's notify offset — the netgate/tx_post consumers use it; the
    /// retire half never notifies.
    tx_notify_off: usize,
    /// Slot → its RX buffer page's physical address (one page per chain;
    /// reached through `kaddr`, wherever the allocator took it).
    rx_buf_pa: [u64; MAX_RX_SLOTS],
    /// The free stack of RX buffer pages (popped by replenish, pushed by
    /// retire).  Ring/buffer pages are exclusively driver-owned.
    rx_free: [u64; MAX_RX_SLOTS],
    rx_free_len: usize,
    /// Slot → its TX frame page's physical address (one page per chain,
    /// bound at bring-up; the slot's posted flag IS the page's in-use
    /// flag).
    tx_buf_pa: [u64; MAX_TX_SLOTS],
    counters: virtio::VirtioNetCounters,
    /// One-time latch for the config-change print (the one-time-print
    /// IRQ-context carve-out; slirp's link never actually changes).
    link_reported: bool,
    /// Device-fault count (T-07-12 surfaces) — the first is printed.
    faults: u32,
}

/// Publish before enabling the IOAPIC line. Local IRQ masking prevents
/// re-entry; `LockRank::NetIrq` (90) serializes peer CPUs. Drop this guard
/// before netif ingress or devip wakeups: their locks also rank NetIrq.
#[cfg(dev_ether)]
static VIRTIO_NET: IrqSpinLock<Option<VirtioNetState>> =
    IrqSpinLock::new("virtio_net", LockRank::NetIrq, None);

// ---------------------------------------------------------------------------
// The seams.  Every device register and every DMA buffer is a physical
// address the seams hand to `kaddr` (proc.rs): the alias below the
// fourth gibibyte, the direct map's linear address above it — a BAR or
// an ECAM window there is mapped by the bind or by discover_and_print
// first (directmap.rs's device windows).  The aarch64 VirtRange plumbing
// collapses to that one function and the volatile floor.
// ---------------------------------------------------------------------------

/// Width-matched MMIO reads/writes (the lapic.rs family, pci.rs edition).
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
fn mmio_read8(addr: u64) -> u8 {
    // SAFETY: callers pass BAR-derived addresses bounds-checked against
    // the BAR extent, which is mapped wherever firmware placed it (the
    // bind maps the part above the alias before the first access);
    // volatile is the MMIO floor.
    unsafe { read_volatile(kaddr(addr) as *const u8) }
}

#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
fn mmio_read32(addr: u64) -> u32 {
    // SAFETY: as mmio_read8; width-matched.
    unsafe { read_volatile(kaddr(addr) as *const u32) }
}

#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
fn mmio_write8(addr: u64, v: u8) {
    // SAFETY: as mmio_read8; the volatile write is the MMIO floor.
    unsafe { write_volatile(kaddr(addr) as *mut u8, v) }
}

#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
fn mmio_write16(addr: u64, v: u16) {
    // SAFETY: as mmio_read8; width-matched.
    unsafe { write_volatile(kaddr(addr) as *mut u16, v) }
}

#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
fn mmio_write32(addr: u64, v: u32) {
    // SAFETY: as mmio_read8; width-matched.
    unsafe { write_volatile(kaddr(addr) as *mut u32, v) }
}

/// ECAM config-space writes (BAR sizing/assignment, PCI_COMMAND) — the
/// write complements of the ecam_read* family.
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
fn ecam_write32(base: u64, bus: u8, dev: u8, fun: u8, off: u8, v: u32) {
    let addr = ecam_addr(base, bus, dev, fun, off);
    // SAFETY: as ecam_read32 — bus inside the MCFG range, the window
    // mapped wherever firmware placed it (discover_and_print).
    unsafe { write_volatile(kaddr(addr) as *mut u32, v) }
}

#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
fn ecam_write16(base: u64, bus: u8, dev: u8, fun: u8, off: u8, v: u16) {
    let addr = ecam_addr(base, bus, dev, fun, off);
    // SAFETY: as ecam_write32; width-matched to the COMMAND field.
    unsafe { write_volatile(kaddr(addr) as *mut u16, v) }
}

/// The PciCfg seam over the device's ECAM config page (the aarch64
/// EcamCfg re-keyed: the function's 4 KiB config space at the ecam
/// address arithmetic, byte-granular).
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
struct EcamDev {
    base: u64,
    bus: u8,
    dev: u8,
    fun: u8,
}

#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
impl PciCfg for EcamDev {
    fn len(&self) -> usize {
        4096
    }
    fn read_u8(&self, off: usize) -> u8 {
        ecam_read8(self.base, self.bus, self.dev, self.fun, off as u8)
    }
    fn read_u32(&self, off: usize) -> u32 {
        ecam_read32(self.base, self.bus, self.dev, self.fun, off as u8)
    }
}

/// The CommonCfg seam over the assigned BAR — the
/// §4.1.3.1 width-matched access discipline (64-bit fields as two
/// 32-bit halves live inside drivers::virtio).
#[derive(Clone, Copy)]
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
struct Regs {
    base: u64,
}

#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
impl CommonCfg for Regs {
    fn read8(&self, off: usize) -> u8 {
        mmio_read8(self.base + off as u64)
    }
    fn read16(&self, off: usize) -> u16 {
        mmio_read16(self.base + off as u64)
    }
    fn read32(&self, off: usize) -> u32 {
        mmio_read32(self.base + off as u64)
    }
    fn write8(&self, off: usize, v: u8) {
        mmio_write8(self.base + off as u64, v)
    }
    fn write16(&self, off: usize, v: u16) {
        mmio_write16(self.base + off as u64, v)
    }
    fn write32(&self, off: usize, v: u32) {
        mmio_write32(self.base + off as u64, v)
    }
}

/// The RingMem seam over the ring pages and the buffers (frames the page
/// allocator gave, wherever in the machine) or over the BAR's notify
/// window — both reached through `kaddr`.  fence() KEEPS the
/// trait's default: the Pitfall-6 verdict — core's fences lower to
/// compiler-only barriers on x86 TSO, correct because EVENT_IDX is never
/// negotiated and the notify-skip decision never rides the sandwich's
/// store→load adjacency (see the module header; the objdump check at
/// Task 2's verify records the lowering — no mfence at the notify site).
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
struct VolatileMem {
    base: usize,
}

#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
impl RingMem for VolatileMem {
    fn read_u16(&self, off: usize) -> u16 {
        let addr = self.base + off;
        // SAFETY: ring pages and buffers are pagealloc pages the driver
        // owns, and the notify window is bounds-checked against the BAR;
        // kaddr reaches all three; volatile is the DMA-memory floor.
        unsafe { read_volatile(kaddr(addr as u64) as *const u16) }
    }
    fn read_u32(&self, off: usize) -> u32 {
        let addr = self.base + off;
        // SAFETY: as read_u16; width-matched.
        unsafe { read_volatile(kaddr(addr as u64) as *const u32) }
    }
    fn read_u64(&self, off: usize) -> u64 {
        let addr = self.base + off;
        // SAFETY: as read_u16; width-matched.
        unsafe { read_volatile(kaddr(addr as u64) as *const u64) }
    }
    fn write_u16(&self, off: usize, v: u16) {
        let addr = self.base + off;
        // SAFETY: as read_u16; the volatile write is the DMA floor.
        unsafe { write_volatile(kaddr(addr as u64) as *mut u16, v) }
    }
    fn write_u32(&self, off: usize, v: u32) {
        let addr = self.base + off;
        // SAFETY: as read_u16; width-matched.
        unsafe { write_volatile(kaddr(addr as u64) as *mut u32, v) }
    }
    fn write_u64(&self, off: usize, v: u64) {
        let addr = self.base + off;
        // SAFETY: as read_u16; width-matched.
        unsafe { write_volatile(kaddr(addr as u64) as *mut u64, v) }
    }
}

/// One zeroed 4 KiB pagealloc page for a queue — the boot tables or the
/// direct map already reach every frame (no vm mapping of its own; the
/// aarch64 alloc_ring_page's shape).  Returns the physical address.
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
fn alloc_ring_page() -> port::Result<u64> {
    let pa = crate::pagealloc::allocate_physpage().map_err(|_| "virtio: pagealloc exhausted")?;
    let va = pa.addr() as usize;
    // SAFETY: the page is freshly allocated (exclusively ours) and
    // kaddr reaches it wherever the allocator took it; the zero fill
    // writes exactly the one page (T-07-08 hygiene: no stale data in
    // DMA buffers).
    unsafe { core::ptr::write_bytes(kaddr(va as u64) as *mut u8, 0, 4096) };
    Ok(pa.addr())
}

/// The q35 MMIO window for BAR assignment, derived from live config
/// (never a constant): [ECAM-window end, IOAPIC base) — both endpoints
/// from parsed firmware tables (MCFG's base+bus span, the MADT IOAPIC
/// entry).  This is the aarch64 DTB `ranges` window's x86 analog.
#[cfg(any(test, dev_ether, dev_gpu, dev_vport, dev_audio))]
fn mmio_window(mcfg: &McfgEntry, ioapic_base: u64) -> Option<(u64, u64)> {
    let span = ((mcfg.end_bus - mcfg.start_bus) as u64 + 1) << 20;
    let start = mcfg.base.checked_add(span)?;
    if start >= ioapic_base {
        return None;
    }
    Some((start, ioapic_base))
}

/// An explicit placement must fit the device map and satisfy natural BAR
/// alignment. Otherwise preserve a usable firmware address to avoid
/// collisions, mapping high BARs instead of moving them. Use the derived
/// window for an unassigned BAR. `checked_rem` rejects a zero size.
#[cfg(any(test, dev_ether, dev_gpu, dev_vport, dev_audio))]
fn bar_assignment(orig: u64, size: u64, win: Option<(u64, u64)>, placed: Option<u64>) -> Option<(u64, bool)> {
    if let Some(at) = placed {
        let takes = at != 0 && at.checked_rem(size) == Some(0) && check_device_window(at, size).is_ok();
        return takes.then_some((at, false));
    }
    let fw = orig & !0xF;
    if fw != 0 && check_device_window(fw, size).is_ok() {
        return Some((fw, true));
    }
    let (lo, hi) = win?;
    let base = lo & !0xFFF;
    if base != 0
        && base.checked_rem(size) == Some(0)
        && base.checked_add(size).is_some_and(|end| end <= hi)
    {
        return Some((base, false));
    }
    None
}

/// The BAR type nibble a 64-bit sizing probe may trust (WR-03, 17-04):
/// bit 0 clear (a memory BAR, not I/O) and bits 2:1 == 0b10 (64-bit,
/// relocatable anywhere) — otherwise the high-dword all-ones write lands
/// in the NEXT BAR's register (or meaningless I/O space) and the
/// computed size is garbage.  Pure: pinned beside the probe.
#[cfg(any(test, dev_ether, dev_gpu, dev_vport, dev_audio))]
fn is_64bit_mem_bar_nibble(lo: u32) -> bool {
    lo & 0x1 == 0 && (lo >> 1) & 0b11 == 0b10
}

/// Size a 64-bit BAR: write all-ones to both halves, read the mask back,
/// restore the original contents (T-07-09: the sizing write is always
/// restored).  Returns (size_bytes, original_value); None when the BAR's
/// type nibble is not a 64-bit memory BAR — the probe is never trusted
/// on a BAR it cannot size (WR-03, 17-04).
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
fn size_bar64(base: u64, bus: u8, dev: u8, fun: u8, bar_off: u8) -> Option<(u64, u64)> {
    let orig_lo = ecam_read32(base, bus, dev, fun, bar_off);
    if !is_64bit_mem_bar_nibble(orig_lo) {
        return None;
    }
    let orig_hi = ecam_read32(base, bus, dev, fun, bar_off + 4);
    ecam_write32(base, bus, dev, fun, bar_off, !0);
    ecam_write32(base, bus, dev, fun, bar_off + 4, !0);
    let mask_lo = ecam_read32(base, bus, dev, fun, bar_off);
    let mask_hi = ecam_read32(base, bus, dev, fun, bar_off + 4);
    ecam_write32(base, bus, dev, fun, bar_off, orig_lo);
    ecam_write32(base, bus, dev, fun, bar_off + 4, orig_hi);
    let mask = (u64::from(mask_hi) << 32) | u64::from(mask_lo);
    let orig = (u64::from(orig_hi) << 32) | u64::from(orig_lo);
    let size = (!(mask & !0xF)).wrapping_add(1);
    Some((size, orig))
}

/// WR-01 (17-04): the queue's notify write (a u16 at notify_off within
/// the notify cap) must land inside the cap's declared length — a device
/// advertising a short notify region faults at the first notify.  Pure:
/// pinned beside the bring-up.
#[cfg(any(test, dev_ether, dev_gpu, dev_vport, dev_audio))]
fn notify_reachable(notify_off: usize, notify_len: u32) -> bool {
    notify_off + 2 <= notify_len as usize
}

/// One queue's bring-up (§4.1.5.1.3 order): select → read queue_size
/// (accepted as-offered, never downsized; the one-page-per-part bound is
/// checked honestly) → allocate + zero the ring pages → program the
/// three area physical addresses → read the notify offset → queue_enable
/// LAST.
#[cfg(dev_ether)]
fn bring_up_queue(
    common: &Regs,
    queue: u16,
    dir: virtio::Dir,
    notify_mult: u32,
    notify_len: u32,
) -> port::Result<(Ring<VolatileMem>, usize)> {
    let qsize = virtio::queue_size(common, queue);
    if qsize == 0 {
        return Err("virtio: queue absent (queue_size 0)");
    }
    // One 4 KiB page per part: desc 16×qsize, avail 6+2×qsize, used
    // 6+8×qsize (qsize ≤ MAX_QSIZE=256 keeps each within a page — desc
    // fills it exactly at 256).
    let desc_bytes = 16 * qsize as usize;
    let avail_bytes = 6 + 2 * qsize as usize;
    let used_bytes = 6 + 8 * qsize as usize;
    if desc_bytes > 4096 || avail_bytes > 4096 || used_bytes > 4096 {
        return Err("virtio: queue size spills a page (unsupported)");
    }
    let desc_pa = alloc_ring_page()?;
    let avail_pa = alloc_ring_page()?;
    let used_pa = alloc_ring_page()?;
    let hdr_pa = alloc_ring_page()?;
    // The RX used-len bound covers the 12-byte header + one payload page.
    let rx_cap = virtio::VIRTIO_NET_HDR_LEN as u32 + RX_PAYLOAD_CAP;
    let ring = Ring::new(
        VolatileMem { base: desc_pa as usize },
        VolatileMem { base: avail_pa as usize },
        VolatileMem { base: used_pa as usize },
        qsize,
        dir,
        hdr_pa,
        rx_cap,
    )?;
    virtio::set_queue_addresses(common, queue, desc_pa, avail_pa, used_pa);
    let notify_off = usize::from(virtio::queue_notify_off(common, queue)) * notify_mult as usize;
    // WR-01 (17-04): queue_notify_off × multiplier must address a u16
    // INSIDE the notify cap's declared length (bind-time reject, the
    // '(device fault)' family — never a faulting notify write).
    if !notify_reachable(notify_off, notify_len) {
        return Err("virtio: notify offset beyond the notify capability (device fault)");
    }
    virtio::enable_queue(common, queue);
    Ok((ring, notify_off))
}

/// Bind the discovered virtio-net NIC.  Called from main9's pre-sti
/// window under cfg(dev_ether) — after ioapic::init, strictly before
/// sti, so the whole ring setup runs with IRQs still masked and races
/// nothing.  Tolerant-kernel posture: every failure is a loud named
/// print and a skipped bind — the boot continues (the gates are what
/// assert presence).  Zero arguments: everything consumed is published
/// (the discovery cell, the ACPI facts cell).
#[cfg(dev_ether)]
pub fn bind_virtio_net() {
    if let Err(msg) = bind_inner() {
        println!("virtio-net: bind failed: {msg}");
    }
}

/// Each typed cap's (bar, offset, length) bounds-checked against the BAR
/// size BEFORE the region is trusted (T-07-11 — a lying cap aborts the
/// bind loudly).  The 17-04 admission holes (WR-01/WR-02) closed:
/// zero-length extents rejected (a cap at offset == bar_size with
/// length 0 previously passed the `>` check — the empty region faults at
/// the first register touch), minimum extents enforced (common covers
/// the register block through CFG_QUEUE_DEVICE+8; the isr cap's one byte
/// is subsumed by the zero-length reject), and the device config must
/// cover the MAC AND the link-status le16 the IRQ handler reads at
/// devcfg+6 (the config-change arm) — 8, not 6.
///
/// End edge: an extent must fit inside [0, bar_size); offset+length >
/// bar_size is rejected.  An extent ending EXACTLY at the boundary is
/// legal and required: qemu sizes the modern BAR
/// pow2ceil(notify.offset + notify.size) with the notify cap length =
/// notify_off_multiplier * VIRTIO_QUEUE_MAX (4 * 1024 = 0x1000 at
/// offset 0x3000), so the live notify cap ends exactly at the 0x4000
/// boundary — a >=-style edge would reject the real device.  The
/// zero-length reject is what closes the offset == bar_size hole.  The
/// sum is u64-widened: no 32-bit wrap can admit an out-of-bounds cap.
/// Pure: host-testable beside the bind path (17-04).
#[cfg(any(test, dev_ether))]
fn check_cap_extents(caps: &drivers::virtio::Caps, bar_size: u64) -> port::Result<()> {
    let device = cap_extents_hold(caps, bar_size)?;
    if device.length < 8 {
        // MAC (offsets 0..5) + the link-status le16 at +6..8 read by the
        // IRQ handler on the first config-change interrupt
        // (mmio_read16(state.devcfg + 6)) — the old `< 6` admitted a
        // config the handler then over-read (WR-02).
        return Err(
            "virtio: device config capability too small for MAC + link status (device fault)",
        );
    }
    Ok(())
}

/// What every bind on this transport holds a device to before it reads
/// the device's own bytes: the four capabilities present, none empty and
/// each inside the bar, the common register block whole.  The device
/// configuration's extent comes back for the caller's own minimum.  Both
/// binds call it, so each of these bounds is written once.
#[cfg(any(test, dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
fn cap_extents_hold(
    caps: &drivers::virtio::Caps,
    bar_size: u64,
) -> port::Result<drivers::virtio::CapTriple> {
    let device = caps.device.ok_or("virtio: no device config capability")?;
    for t in [caps.common, caps.notify, caps.isr, device] {
        if t.length == 0 {
            return Err("virtio: zero-length capability extent (device fault)");
        }
        if u64::from(t.offset) + u64::from(t.length) > bar_size {
            return Err("virtio: capability extent beyond the bar (device fault)");
        }
    }
    if caps.common.length < 0x40 {
        // The register block runs through CFG_QUEUE_DEVICE (0x30) + its
        // u64 — 0x38 touched, 0x40 rounded past the highest offset the
        // transport ever uses (WR-01's prescribed minimum).
        return Err("virtio: common capability smaller than the register block (device fault)");
    }
    Ok(device)
}

#[cfg(dev_ether)]
fn bind_inner() -> port::Result<()> {
    // SAFETY: the discovery cell's publish-once discipline (written once
    // by discover_and_print, earlier in this same boot context).
    let discovery = unsafe { &*DISCOVERY.get() };
    let Some(disc) = discovery.as_ref() else {
        println!("virtio-net: no discovery — bind skipped");
        return Ok(());
    };
    let Some(nic) = disc.nic else {
        println!("virtio-net: no NIC in discovery — bind skipped");
        return Ok(());
    };
    let Some(acpi) = super::acpi_facts() else {
        return Err("no acpi facts for the bind");
    };
    let ioapic_base = acpi
        .madt
        .as_ref()
        .and_then(|m| m.ioapic)
        .map(|io| io.addr)
        .ok_or("no ioapic base for the mmio window")?;

    // The capabilities NAME the BAR they ride (data, never a constant
    // BAR index — the aarch64 code asserted bar==4; q35 takes whatever
    // bar the caps say, requiring only that all four agree).
    let ecam_cfg = EcamDev { base: nic.ecam_base, bus: nic.bus, dev: nic.dev, fun: nic.fun };
    let caps = virtio::Caps::parse(&ecam_cfg)?;
    let bar = caps.common.bar;
    for t in [caps.common, caps.notify, caps.isr] {
        if t.bar != bar {
            return Err("virtio: capabilities split across bars (unsupported)");
        }
    }
    let device = caps.device.ok_or("virtio: no device config capability")?;
    if device.bar != bar {
        return Err("virtio: device capability outside the caps' bar");
    }
    let bar_off = PCI_OFF_BAR0 + 4 * bar;

    // BAR sizing (all-ones mask/restore, T-07-09), then assignment: keep
    // SeaBIOS's assignment when it made one, else the derived window.
    // WR-03 (17-04): the type nibble is validated inside the probe — a
    // 32-bit or I/O BAR can never have its high-dword sizing write
    // trusted.
    let Some((bar_size, orig)) = size_bar64(nic.ecam_base, nic.bus, nic.dev, nic.fun, bar_off)
    else {
        return Err("bar not a 64-bit memory BAR (device fault)");
    };
    if bar_size == 0 || bar_size > (16 << 20) {
        return Err("bar size implausible (device fault)");
    }
    let win = mmio_window(&disc.mcfg, ioapic_base);
    let placed = disc.nic_bar;
    let Some((bar_pa, fw_assigned)) = bar_assignment(orig, bar_size, win, placed) else {
        return Err(if placed.is_some() {
            "nicbar= names an address the BAR cannot take (its alignment, RAM, or the map's reach)"
        } else {
            "bar assignment outside the mmio window"
        });
    };
    if !fw_assigned {
        ecam_write32(nic.ecam_base, nic.bus, nic.dev, nic.fun, bar_off, bar_pa as u32);
        ecam_write32(nic.ecam_base, nic.bus, nic.dev, nic.fun, bar_off + 4, (bar_pa >> 32) as u32);
    }
    // PCI_COMMAND Memory|Master explicit (qemu's modern path never
    // auto-enables bus-master), with the readback check.
    let cmd = ecam_read16(nic.ecam_base, nic.bus, nic.dev, nic.fun, PCI_OFF_COMMAND);
    ecam_write16(
        nic.ecam_base,
        nic.bus,
        nic.dev,
        nic.fun,
        PCI_OFF_COMMAND,
        cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER,
    );
    if ecam_read16(nic.ecam_base, nic.bus, nic.dev, nic.fun, PCI_OFF_COMMAND)
        & (PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER)
        != (PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER)
    {
        return Err("pci command readback mismatch");
    }
    let rb = (u64::from(ecam_read32(nic.ecam_base, nic.bus, nic.dev, nic.fun, bar_off + 4)) << 32)
        | (u64::from(ecam_read32(nic.ecam_base, nic.bus, nic.dev, nic.fun, bar_off)) & !0xF);
    println!(
        "pci: bar{bar} pa {bar_pa:#x} size {bar_size:#x}{} readback {rb:#x}",
        if fw_assigned { " (firmware)" } else { " (kernel-assigned)" }
    );
    if rb != bar_pa {
        return Err("bar readback mismatch");
    }
    // A BAR above the alias is mapped before its first access: its
    // registers are then reached at the linear address like any device's.
    if let Ok(Some((pa, len))) = above_alias(bar_pa, bar_size) {
        match crate::directmap::map_device(pa, len) {
            Ok(pages) => println!(
                "pci: bar{bar} {pa:#x}+{len:#x} above the 4 GiB alias: mapped ({pages} table pages)"
            ),
            Err(why) => {
                println!("virtio-net: bar{bar} at {bar_pa:#x} cannot be mapped: {why}");
                return Err("bar above the 4 GiB alias cannot be mapped");
            }
        }
    }
    // Each cap's (bar, offset, length) bounds-checked against the BAR
    // size BEFORE the region is trusted (T-07-11 — a lying cap aborts
    // the bind loudly).
    check_cap_extents(&caps, bar_size)?;
    println!(
        "pci: caps common@{:#x}+{:#x} notify@{:#x} isr@{:#x} device@{:#x} mult {}",
        caps.common.offset,
        caps.common.length,
        caps.notify.offset,
        caps.isr.offset,
        device.offset,
        caps.notify_off_multiplier
    );

    let common = Regs { base: bar_pa + u64::from(caps.common.offset) };
    let isr_pa = bar_pa + u64::from(caps.isr.offset);
    let devcfg_pa = bar_pa + u64::from(device.offset);
    let notify = VolatileMem { base: (bar_pa + u64::from(caps.notify.offset)) as usize };

    // The §3.1.1 machine: reset+read-back wait, ACKNOWLEDGE, DRIVER,
    // two-window feature read, exactly MAC|STATUS|VERSION_1 accepted
    // (the locked D-03 mask), FEATURES_OK with the re-read — a rejecting
    // device is left FAILED and the Err propagates to the loud bind-fail
    // print (a legacy/transitional fallback path is forbidden).
    let negotiated = virtio::negotiate(&common)?;
    // The audit pair: offered AND negotiated (the device_feature
    // registers are RO — the post-negotiation re-read returns the
    // offered windows).
    common.write32(virtio::CFG_DEVICE_FEATURE_SELECT, 0);
    let offered_lo = common.read32(virtio::CFG_DEVICE_FEATURE);
    common.write32(virtio::CFG_DEVICE_FEATURE_SELECT, 1);
    let offered_hi = common.read32(virtio::CFG_DEVICE_FEATURE);
    let offered = (u64::from(offered_hi) << 32) | u64::from(offered_lo);
    let neg = (u64::from(negotiated.hi) << 32) | u64::from(negotiated.lo);
    println!("virtio-net: features offered {offered:#x} negotiated {neg:#x}");
    if !negotiated.has_mac() {
        return Err("virtio: MAC feature not negotiated");
    }

    // The device config's MAC (§5.1.4: 6 bytes at the DEVICE cap's
    // bar+offset+0, valid under the negotiated MAC feature).
    let mut mac = [0u8; 6];
    for (i, b) in mac.iter_mut().enumerate() {
        *b = mmio_read8(devcfg_pa + i as u64);
    }

    // Queues: 0 = RX, 1 = TX (§5.1.2; queue 2 needs CTRL_VQ, never
    // negotiated).  queue_enable is written LAST per queue; DRIVER_OK
    // comes after both, before any notify.
    let (mut rx, rx_notify_off) = bring_up_queue(
        &common,
        virtio::VIRTIO_NET_QUEUE_RX,
        virtio::Dir::Rx,
        caps.notify_off_multiplier,
        caps.notify.length,
    )?;
    let (tx, tx_notify_off) = bring_up_queue(
        &common,
        virtio::VIRTIO_NET_QUEUE_TX,
        virtio::Dir::Tx,
        caps.notify_off_multiplier,
        caps.notify.length,
    )?;
    virtio::set_driver_ok(&common);

    // RX pre-post: every chain gets one zeroed 4 KiB buffer page, then
    // ONE notify — the first notify, after DRIVER_OK (§3.1.1).
    let nslots = (rx.qsize() / 2) as usize;
    let mut rx_free = [0u64; MAX_RX_SLOTS];
    let mut rx_free_len = 0usize;
    for _ in 0..nslots {
        let pa = alloc_ring_page()?;
        rx_free[rx_free_len] = pa;
        rx_free_len += 1;
    }
    let mut rx_buf_pa = [0u64; MAX_RX_SLOTS];
    let outcome = rx.rx_replenish(
        |slot| {
            if rx_free_len == 0 {
                return None;
            }
            rx_free_len -= 1;
            let pa = rx_free[rx_free_len];
            rx_buf_pa[slot as usize] = pa;
            Some((pa, RX_PAYLOAD_CAP))
        },
        &notify,
        rx_notify_off,
        virtio::VIRTIO_NET_QUEUE_RX,
    )?;
    if outcome.offered as usize != nslots {
        return Err("virtio: rx pre-post short");
    }
    println!("virtio-net: rx pre-posted {} buffers qsize {}", outcome.offered, rx.qsize());

    // TX frame pages: one zeroed page per slot, bound for the ring's
    // lifetime (the write path copies a frame into the slot's page and
    // posts; the page is reusable when the slot's used entry retires).
    let ntx = (tx.qsize() / 2) as usize;
    let mut tx_buf_pa = [0u64; MAX_TX_SLOTS];
    for slot in tx_buf_pa.iter_mut().take(ntx) {
        *slot = alloc_ring_page()?;
    }

    let state = VirtioNetState {
        isr: isr_pa,
        devcfg: devcfg_pa,
        notify,
        rx,
        tx,
        rx_notify_off,
        tx_notify_off,
        rx_buf_pa,
        rx_free,
        rx_free_len,
        tx_buf_pa,
        counters: virtio::VirtioNetCounters::default(),
        link_reported: false,
        faults: 0,
    };
    // SAFETY: publish-once — VIRTIO_VECTOR's write runs at bind (boot
    // context, IF=0, before ioapic::enable and before sti), so no IRQ
    // reader can observe a torn write; the cell is never written again
    // (the gic registry discipline).
    unsafe {
        *VIRTIO_VECTOR.get() = Some(VIRTIO_NET_VECTOR);
    }
    // VIRTIO_NET publishes under its ranked lock: the write
    // runs at bind, every later access serializes through the same
    // guard.
    {
        let node = LockNode::new();
        *VIRTIO_NET.lock(&node) = Some(state);
    }
    // Publish devether's driver seam: #l attaches resolve from here on.
    // Before the IOAPIC arm so no interrupt can precede it.
    port::devether::publish_driver(port::devether::EtherDriverOps {
        mac,
        tx_post: virtnet_tx_post,
        ifstats: virtnet_ifstats,
    });
    super::ioapic::enable(nic.gsi, VIRTIO_NET_VECTOR, true);
    println!(
        "#l0: virtio: 1000Mbps: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// The driver-ops surface (the netgate's and devether's syscall/boot-
// context half) + the IRQ handler.  Registered via
// port::devether::publish_driver at bind.
// ---------------------------------------------------------------------------

/// The TX-post op: copy the frame into the next slot's page and run the
/// §2.7.13 publication sequence.  Ok(false) = the ring is full (the
/// caller waits for a retire — the netgate's bounded backpressure shape;
/// a stalled retire wedges the writer and the gate's deadline catches
/// it, never a silent drop).  SMP-03: the op takes VIRTIO_NET's
/// IrqSpinLock (NetIrq 90), serializing against the IRQ handler's retire
/// on any CPU.
#[cfg(dev_ether)]
fn virtnet_tx_post(frame: &[u8]) -> port::Result<bool> {
    let node = LockNode::new();
    let mut guard = VIRTIO_NET.lock(&node);
    let Some(state) = guard.as_mut() else { return Err("devether: virtio-net not bound") };
    let Some(slot) = state.tx.tx_next_slot() else { return Ok(false) };
    let pa = state.tx_buf_pa[slot as usize];
    // SAFETY: the page was allocated at bind (kaddr reaches it) and
    // stays driver-owned; frame.len() ≤ 1514 < 4096 (the write path
    // bounds-checked it); the slot is free (tx_next_slot), so the page
    // carries no live frame.
    unsafe {
        core::ptr::copy_nonoverlapping(frame.as_ptr(), kaddr(pa) as *mut u8, frame.len())
    };
    let posted = state.tx.tx_post(
        pa,
        frame.len() as u32,
        &state.notify,
        state.tx_notify_off,
        virtio::VIRTIO_NET_QUEUE_TX,
    )?;
    if posted.notified {
        state.counters.nnote[virtio::VIRTIO_NET_QUEUE_TX as usize] += 1;
    }
    Ok(true)
}

/// The ifstats op: the per-queue accounting snapshot (avail, used,
/// lastused, nintr, nnote) for vq0 (RX) and vq1 (TX) — ethervirtio.c's
/// ifstat fields, the X64-02 reconciliation surface.  SMP-03: the
/// snapshot runs under VIRTIO_NET's IrqSpinLock (NetIrq 90).
#[cfg(dev_ether)]
fn virtnet_ifstats() -> [(u16, u16, u16, u32, u32); 2] {
    let node = LockNode::new();
    let guard = VIRTIO_NET.lock(&node);
    let Some(state) = guard.as_ref() else { return [(0, 0, 0, 0, 0); 2] };
    [
        (
            state.rx.avail_idx(),
            state.rx.used_idx(),
            state.rx.last_used(),
            state.counters.nintr[virtio::VIRTIO_NET_QUEUE_RX as usize],
            state.counters.nnote[virtio::VIRTIO_NET_QUEUE_RX as usize],
        ),
        (
            state.tx.avail_idx(),
            state.tx.used_idx(),
            state.tx.last_used(),
            state.counters.nintr[virtio::VIRTIO_NET_QUEUE_TX as usize],
            state.counters.nnote[virtio::VIRTIO_NET_QUEUE_TX as usize],
        ),
    ]
}

/// The trap.rs dispatch entry for the published vector.  IRQ-context
/// discipline (the aarch64 header, re-keyed for the IOAPIC/LAPIC chain):
///
/// - ISR byte read FIRST (§4.1.4.5): the read resets the ISR to 0 and
///   deasserts the level-triggered line at the source (qemu:
///   qatomic_xchg(&isr,0) + pci_irq_deassert) — the dispatcher's LAPIC
///   EOI then completes the handshake.  An EOI written before this read
///   re-delivers the still-asserted line immediately: the interrupt
///   storm class Pitfall 5 exists to catch (nintr racing past the frame
///   counts is its signature).
/// - Bounded drain with re-check: DRAIN_CAP entries per queue per
///   invocation, the ring's used-idx re-read each iteration (§2.7.14's
///   re-check shape); mid-drain completions re-assert the line after
///   EOI, so a storm spreads across invocations instead of pinning the
///   handler (T-07-13).
/// - Hold VIRTIO_NET for ISR acknowledgement and TX retirement, then
/// separately for each RX copy. Drop it before ingress and wake callbacks to
/// avoid nesting locks of equal rank.
/// - A NIC interrupt arriving with no bind cannot match the dispatch
///   guard (the vector cell is empty) and prints `unhandled IRQ` — the
///   negative scan trips on that line, so a bind-ordering bug reds the
///   gate loudly.
#[cfg(dev_ether)]
pub fn virtio_net_irq() {
    let node = LockNode::new();

    // Phase 0 + TX retire (locked): ISR read-to-ack, then the bounded TX
    // used-drain.  No port callbacks under the guard.
    let (isr, tx_retired) = {
        let mut guard = VIRTIO_NET.lock(&node);
        let Some(state) = guard.as_mut() else { return };
        // FIRST device touch: the ISR byte (read-to-ack).
        let isr = mmio_read8(state.isr);
        let mut retired_tx = 0u32;
        if isr & virtio::VIRTIO_ISR_QUEUE != 0 {
            for _ in 0..DRAIN_CAP {
                match state.tx.next_used() {
                    None => break,
                    Some(Ok(_used)) => {
                        // The slot freed itself inside next_used — its frame
                        // page is bound to the slot and reusable from now.
                        retired_tx += 1;
                    }
                    Some(Err(msg)) => {
                        state.faults += 1;
                        if state.faults == 1 {
                            iprintln!("virtio-net: device fault: {msg}");
                        }
                        break;
                    }
                }
            }
            if retired_tx > 0 {
                state.counters.nintr[virtio::VIRTIO_NET_QUEUE_TX as usize] += 1;
            }
        }
        (isr, retired_tx)
    };
    // A TX retire freed slots — wake any writer blocked on a full ring
    // (the netgate's bounded wait).  The wake rides the port-side entry
    // AFTER the VIRTIO_NET guard dropped (the NetIrq-90 rank pairing,
    // D-26).
    if tx_retired > 0 {
        port::devether::tx_retired();
    }

    // RX retire (per-frame locked extraction, unlocked ingress): copy
    // each retired frame to the stack buffer and return its page to the
    // free stack under the guard, then demux the copy AFTER the guard
    // drops (rx_ingress takes netif's NetIrq-90 locks).
    let mut rx_retired = 0u32;
    if isr & virtio::VIRTIO_ISR_QUEUE != 0 {
        /// The per-frame extraction step's result: `Copied(n)` ingresses
        /// the stack buffer's n bytes after the guard drops; `Skip` = an
        /// over-cap frame was faulted and recycled without an ingress;
        /// `Stop` = the used ring is empty or a ring fault stopped the
        /// drain.
        enum RxStep {
            Copied(usize),
            Skip,
            Stop,
        }
        let mut frame_buf = [0u8; RX_INGRESS_CAP];
        for _ in 0..DRAIN_CAP {
            let step = {
                let mut guard = VIRTIO_NET.lock(&node);
                let Some(state) = guard.as_mut() else { break };
                match state.rx.next_used() {
                    None => RxStep::Stop,
                    Some(Ok(used)) => {
                        rx_retired += 1;
                        // Demux the frame (devether's etheriq): the
                        // 12-byte header is not "stripped" from this
                        // buffer — it was never in it: the device wrote it
                        // into the shared header-page descriptor
                        // (§5.1.6.3.2) and the frame occupies the payload
                        // page from offset 0; only used.len includes the
                        // 12 bytes.
                        let frame_len = virtio::virtio_net_frame_len(used.len) as usize;
                        let pa = state.rx_buf_pa[used.slot as usize];
                        let over_cap = frame_len > frame_buf.len();
                        if over_cap {
                            // A frame beyond the MTU-sized buffer is a
                            // device/protocol fault (T-07-12): count it,
                            // recycle the page below, skip the ingress.
                            state.faults += 1;
                            if state.faults == 1 {
                                iprintln!(
                                    "virtio-net: device fault: rx frame {frame_len} over cap"
                                );
                            }
                        } else {
                            // SAFETY: the page is driver-owned (kaddr
                            // reaches it), and the device finished with it
                            // (the acquire fence inside next_used orders the
                            // read); the base is the page's offset 0 and
                            // frame_len ≤ RX_INGRESS_CAP ≤ 4096 (next_used's
                            // used-len validation), so the slice stays
                            // within the page by construction.
                            let frame = unsafe {
                                core::slice::from_raw_parts(
                                    (kaddr(pa) + virtio::virtio_net_frame_offset()) as *const u8,
                                    frame_len,
                                )
                            };
                            frame_buf[..frame_len].copy_from_slice(frame);
                        }
                        // The page returns to the free stack either way
                        // (the ingress works from the stack copy).
                        if state.rx_free_len < MAX_RX_SLOTS {
                            state.rx_free[state.rx_free_len] = pa;
                            state.rx_free_len += 1;
                        }
                        if over_cap { RxStep::Skip } else { RxStep::Copied(frame_len) }
                    }
                    Some(Err(msg)) => {
                        state.faults += 1;
                        if state.faults == 1 {
                            iprintln!("virtio-net: device fault: {msg}");
                        }
                        RxStep::Stop
                    }
                }
            };
            match step {
                // The frame lands in every matching conversation's queue,
                // blocked readers wake; the bytes come from the stack copy
                // (the page already returned to the free stack).
                RxStep::Copied(len) => port::devether::rx_ingress(&frame_buf[..len]),
                RxStep::Skip => {}
                RxStep::Stop => break,
            }
        }
        // nintr: one per queue with observed work (ethervirtio.c's shape).
        if rx_retired > 0 {
            {
                let mut guard = VIRTIO_NET.lock(&node);
                if let Some(state) = guard.as_mut() {
                    state.counters.nintr[virtio::VIRTIO_NET_QUEUE_RX as usize] += 1;
                }
            }
            // Wake dev_ip waiters after dropping NetIrq. The woken process polls the
            // stack; IRQ context only signals pending RX.
            #[cfg(dev_ip)]
            port::devip::note_rx_pending();
        }
        // Replenish RX (reposting the retired pages), then ONE notify —
        // locked (the closure pops the free stack).
        {
            let mut guard = VIRTIO_NET.lock(&node);
            if let Some(state) = guard.as_mut() {
                match state.rx.rx_replenish(
                    |slot| {
                        if state.rx_free_len == 0 {
                            return None;
                        }
                        state.rx_free_len -= 1;
                        let pa = state.rx_free[state.rx_free_len];
                        state.rx_buf_pa[slot as usize] = pa;
                        Some((pa, RX_PAYLOAD_CAP))
                    },
                    &state.notify,
                    state.rx_notify_off,
                    virtio::VIRTIO_NET_QUEUE_RX,
                ) {
                    Ok(r) => {
                        if r.notified {
                            state.counters.nnote[virtio::VIRTIO_NET_QUEUE_RX as usize] += 1;
                        }
                    }
                    Err(_) => {} // the direction guard — unreachable for an RX ring
                }
            }
        }
    }

    if isr & virtio::VIRTIO_ISR_CONFIG == 0 {
        return;
    }
    let status = {
        let mut guard = VIRTIO_NET.lock(&node);
        let Some(state) = guard.as_mut() else { return };
        if !state.link_reported {
            // One-time print (the plan's IRQ-context carve-out): STATUS bit
            // 0 is LINK_UP (§5.1.4).
            state.link_reported = true;
            let status = mmio_read16(state.devcfg + 6);
            iprintln!("virtio-net: link {}", if status & 1 != 0 { "up" } else { "down" });
        }
        mmio_read16(state.devcfg + 6)
    };
    port::devether::on_link_change(status & virtio::VIRTIO_NET_S_LINK_UP != 0);
}

// ---------------------------------------------------------------------------
// The virtio-blk bind — the net's bind arc over the
// one-request transport (drivers::virtio::BlkQueue).  The capabilities name
// the BAR; it is sized and kept where the firmware placed it (or takes the
// derived window); the §3.1.1 machine runs with virtio-blk's mask
// (FLUSH|CONFIG_WCE|RO, and VERSION_1); the configuration is read under its
// bits; the queue comes up in §4.1.5.1.3's order, and DRIVER_OK precedes
// the first notify — which nothing sends until a process asks `#S`.  A
// disk's requests are one at a time: the header and the status byte live
// in a page of their own and the data in one page (eight sectors, the
// device's one request), and the driver owns the data page exactly while
// no request is outstanding.  Every disk's line shares the second spare
// IDT vector; the handler reads each disk's ISR byte FIRST, retires what
// the device used, and reports to #S after the guard drops (#S's transfer
// lock is this lock's own rank).  cfg(dev_sd); the walk, and everything
// the idle build needs, stay ungated above.
// ---------------------------------------------------------------------------

/// What a bound disk tells `#S`: its size in 512-byte sectors, whether a
/// FLUSH must follow every write on it, whether it took writes at all, and
/// its explicit-barrier capability.
#[cfg(dev_sd)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlkFacts {
    pub sectors: u64,
    pub flush_after_write: bool,
    pub durability: port::devsd::SdDurability,
    pub read_only: bool,
    pub discard: bool,
}

/// A disk's cache, decided by what it negotiated.  With CONFIG_WCE the
/// write-back byte is the driver's to clear, and cleared it is
/// write-through: a completed write is on the medium.  Without CONFIG_WCE
/// the cache's state is unknown, and a FLUSH after every write is what
/// makes a completed write so — which needs FLUSH.  A disk with neither is
/// refused: nothing could promise that its writes persist, and `#S` is
/// where this kernel keeps what must survive a kill.  Pure: pinned beside
/// the bind.
#[cfg(any(test, dev_sd))]
fn blk_cache_policy(negotiated: &drivers::virtio::FeatureMask) -> port::Result<bool> {
    if negotiated.has(drivers::virtio::VIRTIO_BLK_F_CONFIG_WCE) {
        Ok(false)
    } else if negotiated.has(drivers::virtio::VIRTIO_BLK_F_FLUSH) {
        Ok(true)
    } else {
        Err(
            "the device offers neither CONFIG_WCE nor FLUSH: its writes could not be promised on the medium",
        )
    }
}

/// The unit's explicit-barrier capability from the negotiated bits and the
/// write-back byte read back after the bind cleared it: only a negotiated
/// CONFIG_WCE that read back 0 is write-through; otherwise a negotiated
/// FLUSH is the barrier; anything else is unsupported.  Pure: pinned
/// beside the cache policy.
#[cfg(any(test, dev_sd))]
fn blk_durability_policy(
    negotiated: &drivers::virtio::FeatureMask,
    writeback: Option<u8>,
) -> port::devsd::SdDurability {
    use port::devsd::SdDurability;
    if negotiated.has(drivers::virtio::VIRTIO_BLK_F_CONFIG_WCE) && writeback == Some(0) {
        SdDurability::WriteThrough
    } else if negotiated.has(drivers::virtio::VIRTIO_BLK_F_FLUSH) {
        SdDurability::Flush
    } else {
        SdDurability::Unsupported
    }
}

/// The disk's capability extents ([`cap_extents_hold`]'s bounds), with
/// the device configuration held to `need` bytes: virtio_blk.h's capacity
/// is a le64 (8), and the write-back byte the bind clears sits at offset
/// 32 (33 with CONFIG_WCE).  Pure: pinned beside the NIC's.
#[cfg(any(test, dev_sd))]
fn check_blk_cap_extents(caps: &drivers::virtio::Caps, bar_size: u64, need: u32) -> port::Result<()> {
    let device = cap_extents_hold(caps, bar_size)?;
    if device.length < need {
        return Err(
            "virtio: device configuration capability too small for what the bind reads (device fault)",
        );
    }
    Ok(())
}

/// The disks' IDT vector — the second spare past the timer in the
/// 0x20..=0x3F IRQ span (the NIC's is the first).  One vector for every
/// disk, each GSI routed here: one more dispatch arm, not one a disk.
#[cfg(dev_sd)]
const VIRTIO_BLK_VECTOR: u8 = 0x22;

/// The published vector cell, the `VIRTIO_VECTOR` discipline: written once
/// by the bind inside the pre-sti window, before the first
/// `ioapic::enable`, and read lock-free from the trap dispatch thereafter.
#[cfg(dev_sd)]
static VIRTIO_BLK_VECTOR_CELL: SyncUnsafeCell<Option<u8>> = SyncUnsafeCell::new(None);

/// The disks' IDT vector, if a bind published one (None until then: the
/// dispatch arm never matches).
#[cfg(dev_sd)]
pub fn virtio_blk_irq_vector() -> Option<u8> {
    // SAFETY: publish-once — written by the bind in boot context (IF=0,
    // before sti), read lock-free from the trap dispatch thereafter.
    *unsafe { &*VIRTIO_BLK_VECTOR_CELL.get() }
}

/// Which handlers a virtio PCI vector dispatching must run: `None` when
/// the vector is neither the NIC's nor the disks', else `(net, blk)` with
/// each bound handler flagged true.  q35 routes INTx by slot: the NIC in
/// slot 2 (GSI 22) and a disk in slot 6 (also GSI 22) share one line, and
/// the last IOAPIC arm decides which vector it lands on — so a match on
/// either vector must service every bound virtio handler or the shared
/// level line stays asserted and re-fires forever.
#[cfg(any(test, dev_ether, dev_sd))]
fn virtio_irq_dispatch(net: Option<u8>, blk: Option<u8>, vector: u8) -> Option<(bool, bool)> {
    let matched = net == Some(vector) || blk == Some(vector);
    matched.then_some((net.is_some(), blk.is_some()))
}

/// Whether `vector` belongs to the bound NIC, a bound disk, or both.
#[cfg(any(dev_ether, dev_sd))]
pub fn is_virtio_irq_vector(vector: u8) -> bool {
    #[cfg(dev_ether)]
    let net = virtio_irq_vector();
    #[cfg(not(dev_ether))]
    let net = None;
    #[cfg(dev_sd)]
    let blk = virtio_blk_irq_vector();
    #[cfg(not(dev_sd))]
    let blk = None;
    virtio_irq_dispatch(net, blk, vector).is_some()
}

/// Run every bound virtio handler a matching vector may stand for.  A
/// device with no work reads its ISR byte (zero) and returns; one sharing
/// the line reads-to-ack and retires its completion, dropping the line
/// before the LAPIC EOI.
#[cfg(any(dev_ether, dev_sd))]
pub fn dispatch_virtio_irq(vector: u8) {
    #[cfg(dev_ether)]
    let net = virtio_irq_vector();
    #[cfg(not(dev_ether))]
    let net = None;
    #[cfg(dev_sd)]
    let blk = virtio_blk_irq_vector();
    #[cfg(not(dev_sd))]
    let blk = None;
    let Some((run_net, run_blk)) = virtio_irq_dispatch(net, blk, vector) else { return };
    #[cfg(dev_ether)]
    if run_net {
        virtio_net_irq();
    }
    #[cfg(dev_sd)]
    if run_blk {
        virtio_blk_irq();
    }
    let _ = (run_net, run_blk);
}

/// The data page's size: the device's one request is eight sectors.
#[cfg(dev_sd)]
const BLK_DATA_PAGE: usize = virtio::BLK_MAX_SECTORS as usize * virtio::BLK_SECTOR as usize;

/// Where a bound disk's memory lies, counted by the bind itself: the
/// storage gate's high-frames leg requires the line these feed, so they
/// say what was measured and nothing inferred.
#[cfg(dev_sd)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BlkPlacement {
    /// The BAR's part above the alias was mapped: its registers are there.
    bar_above_alias: bool,
    /// All five of the disk's pages are above the alias.
    pages_above_alias: bool,
}

/// One bound disk.
#[cfg(dev_sd)]
struct BlkUnit {
    /// The request slot — None until the bind fills it.
    queue: Option<BlkQueue<VolatileMem>>,
    /// The ISR byte's physical address: the handler's FIRST read.
    isr: u64,
    /// The notify window.
    notify: VolatileMem,
    notify_off: usize,
    /// The data page, physical: the driver's while no request is
    /// outstanding, the device's in between.
    data_pa: u64,
    /// Device faults seen (T-07-12): the first is printed.
    faults: u32,
}

#[cfg(dev_sd)]
impl BlkUnit {
    const fn empty() -> BlkUnit {
        BlkUnit {
            queue: None,
            isr: 0,
            notify: VolatileMem { base: 0 },
            notify_off: 0,
            data_pa: 0,
            faults: 0,
        }
    }
}

/// Serialize queue access under BlkIrq (91). Release it before allocating
/// pages (PageAlloc, 70) or reporting completions to #S (also BlkIrq).
#[cfg(dev_sd)]
static VIRTIO_BLK: IrqSpinLock<[BlkUnit; MAX_BLK_DEVICES]> =
    IrqSpinLock::new("virtio_blk", LockRank::BlkIrq, [const { BlkUnit::empty() }; MAX_BLK_DEVICES]);

/// Each unit's facts, published by the bind before `#S`'s publication and
/// read by its two ops.
#[cfg(dev_sd)]
static BLK_FACTS: SyncUnsafeCell<[BlkFacts; MAX_BLK_DEVICES]> = SyncUnsafeCell::new(
    [BlkFacts {
        sectors: 0,
        flush_after_write: false,
        durability: port::devsd::SdDurability::Unsupported,
        read_only: false,
        discard: false,
    }; MAX_BLK_DEVICES],
);

/// Bind every virtio-blk disk the walk found.  Called from main9's pre-sti
/// window under cfg(dev_sd), after the NIC's bind: each disk's whole
/// bring-up runs with interrupts masked, and its `ioapic::enable` — the
/// unmask — lands inside the window too.  Tolerant-kernel posture, a disk
/// at a time: one that fails is a loud line and no unit; the others bind.
#[cfg(dev_sd)]
pub fn bind_virtio_blk() {
    if let Err(msg) = bind_blk_inner() {
        println!("virtio-blk: bind failed: {msg}");
    }
}

#[cfg(dev_sd)]
fn bind_blk_inner() -> port::Result<()> {
    // SAFETY: the discovery cell's publish-once discipline (written once
    // by discover_and_print, earlier in this same boot context).
    let discovery = unsafe { &*DISCOVERY.get() };
    let Some(disc) = discovery.as_ref() else {
        println!("virtio-blk: no discovery — bind skipped");
        return Ok(());
    };
    if disc.blk.iter().all(Option::is_none) {
        println!("#S: virtio-blk: no disk in discovery — no unit");
        return Ok(());
    }
    let Some(acpi) = super::acpi_facts() else {
        return Err("no acpi facts for the bind");
    };
    let ioapic_base = acpi
        .madt
        .as_ref()
        .and_then(|m| m.ioapic)
        .map(|io| io.addr)
        .ok_or("no ioapic base for the mmio window")?;

    let mut facts = [BlkFacts {
        sectors: 0,
        flush_after_write: false,
        durability: port::devsd::SdDurability::Unsupported,
        read_only: false,
        discard: false,
    }; MAX_BLK_DEVICES];
    let mut gsis = [0u32; MAX_BLK_DEVICES];
    let mut units = 0usize;
    let (mut bars_high, mut pages_high) = (0usize, 0usize);
    for (n, b) in disc.blk.iter().flatten().enumerate() {
        match bind_one(disc, ioapic_base, b, n) {
            Ok((state, f, where_)) => {
                bars_high += usize::from(where_.bar_above_alias);
                pages_high += usize::from(where_.pages_above_alias);
                {
                    // The one write under the lock: the state was built
                    // outside it, as its page allocations take PageAlloc —
                    // a rank below this lock's.
                    let node = LockNode::new();
                    VIRTIO_BLK.lock(&node)[units] = state;
                }
                println!(
                    "#S/sdF{units}: virtio-blk: {} sectors ({} MiB){}, {}",
                    f.sectors,
                    (f.sectors * u64::from(virtio::BLK_SECTOR)) >> 20,
                    if f.read_only { ", read-only" } else { "" },
                    if f.flush_after_write { "a flush after every write" } else { "write-through" }
                );
                facts[units] = f;
                gsis[units] = b.gsi;
                units += 1;
            }
            Err(msg) => println!(
                "virtio-blk: disk {:04x} at {:02x}:{:02x}.{}: not bound: {msg}",
                b.device, b.bus, b.dev, b.fun
            ),
        }
    }
    if units == 0 {
        return Ok(());
    }
    // What the bind measured, for the record and for a gate to require:
    // the high-frames leg's line is this one.
    println!(
        "virtio-blk: {units} {} bound; pages above the 4 GiB alias: {pages_high} of {units}; BARs above it, mapped: {bars_high} of {units}",
        if units == 1 { "disk" } else { "disks" }
    );
    // SAFETY: publish-once — IF=0, before #S's publication reads it and
    // long before sti.
    unsafe { *BLK_FACTS.get() = facts };
    // #S's publication first: no interrupt can precede the state it
    // reports into.
    port::devsd::publish_driver(port::devsd::SdDriverOps {
        units,
        capacity: blk_capacity,
        post: blk_post,
        take: blk_take,
        flush_after_write: blk_flush_after_write,
        durability: blk_durability,
        queue_state: blk_queue_state,
        poll: blk_poll,
    });
    // SAFETY: publish-once — IF=0, before the first ioapic::enable and
    // before sti, so no IRQ reader can observe a torn write; the cell is
    // never written again.
    unsafe {
        *VIRTIO_BLK_VECTOR_CELL.get() = Some(VIRTIO_BLK_VECTOR);
    }
    for gsi in &gsis[..units] {
        super::ioapic::enable(*gsi, VIRTIO_BLK_VECTOR, true);
    }
    Ok(())
}

/// One disk's bind: the NIC's arc (`bind_inner`) without its RX/TX
/// bring-up.  Everything runs before the lock is taken — the five pages
/// it allocates take PageAlloc, a rank below the state's lock — and the
/// state the lock then stores is whole.  Every failure is a named error,
/// which the caller prints and goes on to the next disk.
#[cfg(dev_sd)]
fn bind_one(
    disc: &Discovery,
    ioapic_base: u64,
    b: &VirtioBlkDiscovery,
    n: usize,
) -> port::Result<(BlkUnit, BlkFacts, BlkPlacement)> {
    // The capabilities NAME the BAR they ride (data, never a constant BAR
    // index), and must agree on it.
    let ecam_cfg = EcamDev { base: b.ecam_base, bus: b.bus, dev: b.dev, fun: b.fun };
    let caps = virtio::Caps::parse(&ecam_cfg)?;
    let bar = caps.common.bar;
    for t in [caps.common, caps.notify, caps.isr] {
        if t.bar != bar {
            return Err("virtio: capabilities split across bars (unsupported)");
        }
    }
    let device = caps.device.ok_or("virtio: no device config capability")?;
    if device.bar != bar {
        return Err("virtio: device capability outside the caps' bar");
    }
    let bar_off = PCI_OFF_BAR0 + 4 * bar;

    // BAR sizing (the all-ones mask, restored), then the assignment: the
    // `blkbar=` token's address when there is one (the first disk of the
    // walk at it, each next a BAR's size on), else the firmware's when it
    // made one, else the derived window.  An address the BAR cannot take
    // leaves nothing to assign: the disk is not bound, and says so.
    let Some((bar_size, orig)) = size_bar64(b.ecam_base, b.bus, b.dev, b.fun, bar_off) else {
        return Err("bar not a 64-bit memory BAR (device fault)");
    };
    if bar_size == 0 || bar_size > (16 << 20) {
        return Err("bar size implausible (device fault)");
    }
    let win = mmio_window(&disc.mcfg, ioapic_base);
    let placed = disc.blk_bar.and_then(|first| blk_bar_at(first, n as u64, bar_size));
    let Some((bar_pa, fw_assigned)) = bar_assignment(orig, bar_size, win, placed) else {
        return Err("bar assignment outside the mmio window");
    };
    // PCI_COMMAND Memory|Master explicit, with the readback check (qemu's
    // modern path never auto-enables bus-master; without it DMA does
    // nothing).
    let cmd = ecam_read16(b.ecam_base, b.bus, b.dev, b.fun, PCI_OFF_COMMAND);
    if !fw_assigned {
        // The memory decode is off across the move.  A 64-bit BAR takes its
        // address in two writes, and between them it answers at the old
        // high half over the new low one.  With the decode on that middle
        // address is mapped for a moment: in an 8 GiB q35 guest the
        // firmware puts the disks one BAR size above the NIC, in its 4 GiB,
        // and a target on a 4 GiB boundary made the middle address the
        // NIC's own BAR — qemu registered the disk's notify ioeventfd on the
        // NIC's and left (`kvm_mem_ioeventfd_add: File exists`).  With the
        // decode off no address but the last is ever mapped.
        ecam_write16(b.ecam_base, b.bus, b.dev, b.fun, PCI_OFF_COMMAND, cmd & !PCI_COMMAND_MEMORY);
        ecam_write32(b.ecam_base, b.bus, b.dev, b.fun, bar_off, bar_pa as u32);
        ecam_write32(b.ecam_base, b.bus, b.dev, b.fun, bar_off + 4, (bar_pa >> 32) as u32);
    }
    ecam_write16(
        b.ecam_base,
        b.bus,
        b.dev,
        b.fun,
        PCI_OFF_COMMAND,
        cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER,
    );
    if ecam_read16(b.ecam_base, b.bus, b.dev, b.fun, PCI_OFF_COMMAND)
        & (PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER)
        != (PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER)
    {
        return Err("pci command readback mismatch");
    }
    let rb = (u64::from(ecam_read32(b.ecam_base, b.bus, b.dev, b.fun, bar_off + 4)) << 32)
        | (u64::from(ecam_read32(b.ecam_base, b.bus, b.dev, b.fun, bar_off)) & !0xF);
    println!(
        "pci: bar{bar} pa {bar_pa:#x} size {bar_size:#x}{} readback {rb:#x}",
        if fw_assigned { " (firmware)" } else { " (kernel-assigned)" }
    );
    if rb != bar_pa {
        return Err("bar readback mismatch");
    }
    // A BAR above the alias is mapped before its first access.
    let bar_above_alias = match above_alias(bar_pa, bar_size) {
        Ok(Some((pa, len))) => match crate::directmap::map_device(pa, len) {
            Ok(pages) => {
                println!(
                    "pci: bar{bar} {pa:#x}+{len:#x} above the 4 GiB alias: mapped ({pages} table pages)"
                );
                true
            }
            Err(why) => {
                println!("virtio-blk: bar{bar} at {bar_pa:#x} cannot be mapped: {why}");
                return Err("bar above the 4 GiB alias cannot be mapped");
            }
        },
        Ok(None) => false,
        Err(why) => {
            println!("virtio-blk: bar{bar} at {bar_pa:#x}: {why}");
            return Err("bar above the 4 GiB alias is not whole pages");
        }
    };
    // Each cap's bounds against the BAR, before any region is trusted: the
    // device configuration must reach its capacity.
    check_blk_cap_extents(&caps, bar_size, 8)?;
    println!(
        "pci: caps common@{:#x}+{:#x} notify@{:#x} isr@{:#x} device@{:#x}+{:#x} mult {}",
        caps.common.offset,
        caps.common.length,
        caps.notify.offset,
        caps.isr.offset,
        device.offset,
        device.length,
        caps.notify_off_multiplier
    );

    let common = Regs { base: bar_pa + u64::from(caps.common.offset) };
    let devcfg = Regs { base: bar_pa + u64::from(device.offset) };

    // The §3.1.1 machine with virtio-blk's mask: FLUSH|CONFIG_WCE|RO when
    // offered, and nothing else (no BLK_SIZE, TOPOLOGY, MQ, DISCARD).
    let negotiated =
        virtio::negotiate_with(&common, FeatureMask { lo: virtio::BLK_ACCEPT_LO, hi: 0 })?;
    // The audit pair: offered AND negotiated (the device_feature registers
    // are RO — the re-read after negotiation returns the offered windows).
    // This line is the first reading of a host's virtio-blk features:
    // qemu 11.1.2's QMP status query aborts the machine (13-01's probe).
    common.write32(virtio::CFG_DEVICE_FEATURE_SELECT, 0);
    let offered_lo = common.read32(virtio::CFG_DEVICE_FEATURE);
    common.write32(virtio::CFG_DEVICE_FEATURE_SELECT, 1);
    let offered_hi = common.read32(virtio::CFG_DEVICE_FEATURE);
    let offered = (u64::from(offered_hi) << 32) | u64::from(offered_lo);
    let neg = (u64::from(negotiated.hi) << 32) | u64::from(negotiated.lo);
    println!(
        "virtio-blk: features offered {offered:#x} negotiated {neg:#x} CONFIG_WCE {} FLUSH {}",
        negotiated.has(virtio::VIRTIO_BLK_F_CONFIG_WCE),
        negotiated.has(virtio::VIRTIO_BLK_F_FLUSH)
    );

    let flush_after_write = blk_cache_policy(&negotiated)?;
    if negotiated.has(virtio::VIRTIO_BLK_F_CONFIG_WCE) && device.length < 33 {
        return Err(
            "the device configuration is too short for the write-back byte it offered (device fault)",
        );
    }
    let config = virtio::blk_read_config(&devcfg, &negotiated);
    if config.capacity == 0 {
        return Err("no medium: the device reports 0 sectors");
    }
    let writeback = if negotiated.has(virtio::VIRTIO_BLK_F_CONFIG_WCE) {
        // Write-through: the byte is the driver's while the bit is
        // negotiated, and a device that will not take it is refused.
        virtio::blk_set_writeback(&devcfg, 0);
        let readback = virtio::blk_read_config(&devcfg, &negotiated).writeback;
        if readback != Some(0) {
            return Err("the device keeps its write-back cache on (device fault)");
        }
        readback
    } else {
        None
    };
    let durability = blk_durability_policy(&negotiated, writeback);
    match config.size_max {
        Some(max) => {
            println!("virtio-blk: {} sectors, a request at most {max} bytes", config.capacity)
        }
        None => println!("virtio-blk: {} sectors", config.capacity),
    }

    // The queue (§4.1.5.1.3): its size as offered (the one page a part
    // bounds it), five pages — the ring's three, the header and status,
    // the data — then the addresses, the notify offset's reach, and
    // queue_enable LAST.
    let qsize = virtio::queue_size(&common, virtio::VIRTIO_BLK_QUEUE);
    if qsize == 0 {
        return Err("virtio: queue absent (queue_size 0)");
    }
    let desc_pa = alloc_ring_page()?;
    let avail_pa = alloc_ring_page()?;
    let used_pa = alloc_ring_page()?;
    let hdr_pa = alloc_ring_page()?;
    let data_pa = alloc_ring_page()?;
    let queue = BlkQueue::new(
        VolatileMem { base: desc_pa as usize },
        VolatileMem { base: avail_pa as usize },
        VolatileMem { base: used_pa as usize },
        VolatileMem { base: hdr_pa as usize },
        qsize,
        hdr_pa,
        data_pa,
    )?;
    virtio::set_queue_addresses(&common, virtio::VIRTIO_BLK_QUEUE, desc_pa, avail_pa, used_pa);
    let notify_off = usize::from(virtio::queue_notify_off(&common, virtio::VIRTIO_BLK_QUEUE))
        * caps.notify_off_multiplier as usize;
    // WR-01 (17-04): the notify must land inside the notify cap.
    if !notify_reachable(notify_off, caps.notify.length) {
        return Err("virtio: notify offset beyond the notify capability (device fault)");
    }
    virtio::enable_queue(&common, virtio::VIRTIO_BLK_QUEUE);
    virtio::set_driver_ok(&common);
    println!(
        "virtio-blk: queue {} of {} entries up, its pages at {desc_pa:#x} {avail_pa:#x} {used_pa:#x} {hdr_pa:#x} {data_pa:#x}",
        virtio::VIRTIO_BLK_QUEUE,
        queue.qsize()
    );

    let pages_above_alias = [desc_pa, avail_pa, used_pa, hdr_pa, data_pa]
        .iter()
        .all(|&pa| pa >= crate::proc::MMIO_ALIAS_LIMIT);
    let state = BlkUnit {
        queue: Some(queue),
        isr: bar_pa + u64::from(caps.isr.offset),
        notify: VolatileMem { base: (bar_pa + u64::from(caps.notify.offset)) as usize },
        notify_off,
        data_pa,
        faults: 0,
    };
    Ok((
        state,
        BlkFacts {
            sectors: config.capacity,
            flush_after_write,
            durability,
            read_only: negotiated.has(virtio::VIRTIO_BLK_F_RO),
            discard: negotiated.has(virtio::VIRTIO_BLK_F_DISCARD),
        },
        BlkPlacement { bar_above_alias, pages_above_alias },
    ))
}

// ---------------------------------------------------------------------------
// The driver-ops surface (#S publishes it at bind) + the IRQ handler.
// ---------------------------------------------------------------------------

/// The capacity op: a unit's sectors as the bind read them.
#[cfg(dev_sd)]
fn blk_capacity(unit: usize) -> u64 {
    // SAFETY: publish-once — written by the bind in boot context before
    // #S's publication and sti, read-only thereafter.
    let facts = unsafe { &*BLK_FACTS.get() };
    facts[unit].sectors
}

/// The flush op: whether this unit's writes end in a FLUSH.
#[cfg(dev_sd)]
fn blk_flush_after_write(unit: usize) -> bool {
    // SAFETY: as blk_capacity.
    let facts = unsafe { &*BLK_FACTS.get() };
    facts[unit].flush_after_write
}

/// The durability op: the unit's negotiated explicit-barrier capability.
#[cfg(dev_sd)]
fn blk_durability(unit: usize) -> port::devsd::SdDurability {
    // SAFETY: as blk_capacity.
    let facts = unsafe { &*BLK_FACTS.get() };
    facts[unit].durability
}

/// The queue's state: whether a request is outstanding, and the used-ring
/// drain position `#S` uses to prove a completion belongs to its request.
#[cfg(dev_sd)]
fn blk_queue_state(unit: usize) -> (bool, u16) {
    let node = LockNode::new();
    let guard = VIRTIO_BLK.lock(&node);
    guard
        .get(unit)
        .and_then(|disk| disk.queue.as_ref())
        .map_or((false, 0), |queue| (queue.is_outstanding(), queue.last_used()))
}

/// Retire a used entry the IRQ did not deliver.
#[cfg(dev_sd)]
fn blk_poll(unit: usize) -> Option<port::Result<()>> {
    let node = LockNode::new();
    let mut guard = VIRTIO_BLK.lock(&node);
    let queue = guard.get_mut(unit)?.queue.as_mut()?;
    queue.reap().map(|status| status.and_then(virtio::blk_status_result))
}

/// The post op (syscall context; #S guarantees one request at a time a
/// unit): an OUT's bytes into the data page, then the §2.7.13 publication
/// under the disk's lock — against the handler's retire on any CPU.
#[cfg(dev_sd)]
fn blk_post(unit: usize, req: BlkReq, data: port::devsd::SdData<'_>) -> port::Result<()> {
    let node = LockNode::new();
    let mut guard = VIRTIO_BLK.lock(&node);
    let Some(disk) = guard.get_mut(unit) else { return Err("virtio-blk: no such unit") };
    let Some(queue) = disk.queue.as_mut() else {
        return Err("virtio-blk: no disk bound at this unit");
    };
    let len = match data {
        port::devsd::SdData::None => 0,
        port::devsd::SdData::Read { len } => len,
        port::devsd::SdData::Write(bytes) => {
            if bytes.len() > BLK_DATA_PAGE {
                return Err("virtio-blk: a request past the data page");
            }
            // SAFETY: the data page is pagealloc's, allocated at the bind
            // and the driver's for the boot; #S posts one request at a time
            // a unit, so none is outstanding and the page is the CPU's
            // alone; bytes.len() is checked against the page above.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    kaddr(disk.data_pa) as *mut u8,
                    bytes.len(),
                )
            };
            bytes.len() as u32
        }
        port::devsd::SdData::Discard { sectors } => {
            // SAFETY: publish-once, read-only after the bind.
            let facts = unsafe { &*BLK_FACTS.get() };
            if !facts[unit].discard {
                return Err("virtio-blk: discard not negotiated");
            }
            let mut raw = [0u8; 16];
            raw[..8].copy_from_slice(&req.sector.to_le_bytes());
            raw[8..12].copy_from_slice(&sectors.to_le_bytes());
            // SAFETY: as the Write arm: the data page is free and 16 bytes
            // fit inside BLK_DATA_PAGE.
            unsafe {
                core::ptr::copy_nonoverlapping(raw.as_ptr(), kaddr(disk.data_pa) as *mut u8, raw.len())
            };
            raw.len() as u32
        }
    };
    queue.post(req, len, &disk.notify, disk.notify_off)?;
    Ok(())
}

/// The take op (syscall context, AFTER the completion, which the handler
/// reported past its acquire fence): a finished IN's bytes out of the data
/// page.  `data.len()` is the request's own byte count.
#[cfg(dev_sd)]
fn blk_take(unit: usize, data: &mut [u8]) -> port::Result<()> {
    let node = LockNode::new();
    let guard = VIRTIO_BLK.lock(&node);
    let Some(disk) = guard.get(unit) else { return Err("virtio-blk: no such unit") };
    let Some(data_pa) = disk.queue.as_ref().map(|_| disk.data_pa) else {
        return Err("virtio-blk: no disk bound at this unit");
    };
    drop(guard);
    if data.len() > BLK_DATA_PAGE {
        return Err("virtio-blk: a read past the data page");
    }
    // SAFETY: the page is the driver's again — the device finished with
    // it before the completion, which the handler reaped and reported;
    // data.len() is checked against the page above, and the two ranges
    // never overlap (the caller's buffer is user memory).
    unsafe {
        core::ptr::copy_nonoverlapping(kaddr(data_pa) as *const u8, data.as_mut_ptr(), data.len())
    };
    Ok(())
}

/// The trap.rs dispatch entry for the disks' vector.  IRQ-context
/// discipline, the NIC handler's (`virtio_net_irq`):
///
/// - The ISR byte of each bound disk is read FIRST (§4.1.4.5): the read
///   resets it and deasserts the level-triggered line at the source, and
///   the dispatcher's LAPIC EOI then completes the handshake.  A
///   completion the device raises after that read sets the ISR again and
///   the line with it: it is delivered again after the EOI, so nothing is
///   lost by reading one disk's byte before another's request is retired.
/// - One entry a disk at the most (a request at a time a disk): the retire
///   is `BlkQueue::reap`'s — the acquire fence, the used entry, the chain
///   head and length validated, the status byte.
/// - The report to #S (`devsd::completed`) runs AFTER the guard drops:
///   #S's transfer lock is this lock's own rank (BlkIrq), and an
///   equal-rank nesting is a D-26 violation.
/// - The one-time prints (the first device fault, the first bad status)
///   are the explicit carve-out, under the guard as the NIC's are.
#[cfg(dev_sd)]
pub fn virtio_blk_irq() {
    let node = LockNode::new();
    // What the disks owe #S: (unit, the device's verdict).
    let mut done: [(usize, port::Result<()>); MAX_BLK_DEVICES] = [(0, Ok(())); MAX_BLK_DEVICES];
    let mut ndone = 0;
    {
        let mut guard = VIRTIO_BLK.lock(&node);
        for (unit, disk) in guard.iter_mut().enumerate() {
            let Some(queue) = disk.queue.as_mut() else { continue };
            // FIRST device touch: the ISR byte (read-to-ack).
            let isr = mmio_read8(disk.isr);
            if isr & virtio::VIRTIO_ISR_QUEUE == 0 {
                continue;
            }
            let verdict = match queue.reap() {
                None => None,
                Some(Ok(virtio::VIRTIO_BLK_S_OK)) => Some(Ok(())),
                Some(Ok(status)) => {
                    disk.faults += 1;
                    if disk.faults == 1 {
                        iprintln!(
                            "virtio-blk: sdF{unit}: the device answered a request with status {status}"
                        );
                    }
                    Some(virtio::blk_status_result(status))
                }
                Some(Err(msg)) => {
                    disk.faults += 1;
                    if disk.faults == 1 {
                        iprintln!("virtio-blk: sdF{unit}: device fault: {msg}");
                    }
                    Some(Err(msg))
                }
            };
            if let Some(result) = verdict {
                done[ndone] = (unit, result);
                ndone += 1;
            }
        }
    }
    for &(unit, result) in &done[..ndone] {
        port::devsd::completed_status(unit, result);
    }
}


// ---------------------------------------------------------------------------
// The virtio-gpu bind — the blk bind's arc
// without an interrupt: one synchronous controlq (the queue asks the
// device for NO_INTERRUPT and the issue path polls), the modern
// 1af4:1050 device, the Venus feature bits when the host offers them,
// and the scanout resource devdraw's `#i` flushes — the desktop
// backend's (the aarch64 `virt` bind's twin): sized to the host's mode
// and re-sized on the device's display events.
// ---------------------------------------------------------------------------

/// The scanout's dimensions when the boot string names none and the
/// device reports no mode.
#[cfg(dev_gpu)]
const GPU_SCANOUT_WIDTH: u32 = port::devgpu::DEFAULT_SCANOUT_WIDTH;
#[cfg(dev_gpu)]
const GPU_SCANOUT_HEIGHT: u32 = port::devgpu::DEFAULT_SCANOUT_HEIGHT;
/// `VIRTIO_GPU_FORMAT_B8G8R8A8_UNORM`: the scanout resource's format
/// (virglrenderer's GLES table has no A8B8G8R8).
#[cfg(dev_gpu)]
const VIRTIO_GPU_FORMAT_B8G8R8A8_UNORM: u32 = 1;
/// The request buffer: [`port::devgpu::MAX_SUBMIT_BYTES`] plus the
/// SUBMIT_3D header's 32 bytes, in pages.
#[cfg(dev_gpu)]
const GPU_REQUEST_PAGES: usize = (port::devgpu::MAX_SUBMIT_BYTES + 32).div_ceil(4096);

/// The GPU's host memory aperture as the arch reaches it: the BAR the
/// shared-memory capability names, at the kernel address the bind gave
/// it.  The device's memory, copied as [`GpuDmaPages`] copies the
/// scanout's.
#[cfg(dev_gpu)]
struct GpuAperture {
    base: usize,
    len: usize,
}

#[cfg(dev_gpu)]
impl drivers::virtio::Aperture for GpuAperture {
    fn store(&self, offset: usize, bytes: &[u8]) {
        debug_assert!(offset + bytes.len() <= self.len);
        // SAFETY: the bind mapped the whole aperture and the backend
        // proved the range inside it (the assert above restates that);
        // the copy writes exactly `bytes.len()` bytes of device memory.
        unsafe {
            core::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                (self.base + offset) as *mut u8,
                bytes.len(),
            )
        };
    }

    fn load(&self, offset: usize, out: &mut [u8]) {
        debug_assert!(offset + out.len() <= self.len);
        // SAFETY: as `store`; the copy reads the aperture.
        unsafe {
            core::ptr::copy_nonoverlapping(
                (self.base + offset) as *const u8,
                out.as_mut_ptr(),
                out.len(),
            )
        };
    }
}

/// The scanout's DMA-visible pages and their attach-backing entries.
#[cfg(dev_gpu)]
struct GpuDmaPages {
    pages: alloc::vec::Vec<(u64, usize)>,
    entries: alloc::vec::Vec<(u64, u32)>,
    len: usize,
}

#[cfg(dev_gpu)]
impl GpuDmaPages {
    fn new(pages: alloc::vec::Vec<(u64, usize)>) -> GpuDmaPages {
        let entries = pages.iter().map(|&(pa, _)| (pa, 4096u32)).collect();
        GpuDmaPages { len: pages.len() * 4096, pages, entries }
    }

    /// The pages back to the allocator: a scanout the device no longer
    /// references (its resource retired), or one whose bind failed.
    fn free(self) {
        for (pa, _) in self.pages {
            if let Err(error) = crate::pagealloc::deallocate_physpage(port::mem::PhysAddr::new(pa))
            {
                println!("virtio-gpu: can't free scanout frame {pa:#x}: {error:?}");
            }
        }
    }
}

#[cfg(dev_gpu)]
impl drivers::virtio::GpuDma for GpuDmaPages {
    fn len(&self) -> usize {
        self.len
    }

    fn write_bytes(&self, offset: usize, bytes: &[u8]) {
        let mut at = 0usize;
        while at < bytes.len() {
            let o = offset + at;
            let page = o / 4096;
            let within = o % 4096;
            let n = core::cmp::min(4096 - within, bytes.len() - at);
            let (pa, va) = self.pages[page];
            let _ = pa;
            // SAFETY: the page is one of the bind's pagealloc frames, the
            // direct map reaches it at `va`, and `within + n` stays inside
            // the 4 KiB page (the split above).
            unsafe {
                core::ptr::copy_nonoverlapping(
                    bytes[at..at + n].as_ptr(),
                    kaddr(va as u64 + within as u64) as *mut u8,
                    n,
                )
            };
            at += n;
        }
    }

    fn read_bytes(&self, offset: usize, out: &mut [u8]) {
        let mut at = 0usize;
        while at < out.len() {
            let o = offset + at;
            let page = o / 4096;
            let within = o % 4096;
            let n = core::cmp::min(4096 - within, out.len() - at);
            let (_, va) = self.pages[page];
            // SAFETY: as write_bytes; the copy reads the bind's frame.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    kaddr(va as u64 + within as u64) as *const u8,
                    out[at..at + n].as_mut_ptr(),
                    n,
                )
            };
            at += n;
        }
    }

    fn entries(&self) -> &[(u64, u32)] {
        &self.entries
    }
}

/// Allocate `n` zeroed pagealloc pages, each reached through `kaddr`; a
/// short allocation frees what it took.
#[cfg(dev_gpu)]
fn alloc_gpu_pages(n: usize) -> port::Result<alloc::vec::Vec<(u64, usize)>> {
    let mut pages = alloc::vec::Vec::with_capacity(n);
    for _ in 0..n {
        let pa = match crate::pagealloc::allocate_physpage() {
            Ok(pa) => pa,
            Err(_) => {
                GpuDmaPages::new(pages).free();
                return Err("virtio-gpu: pagealloc exhausted");
            }
        };
        let va = pa.addr() as usize;
        // SAFETY: the page is freshly allocated and exclusively ours; the
        // zero fill writes exactly one page of it.
        unsafe { core::ptr::write_bytes(kaddr(va as u64) as *mut u8, 0, 4096) };
        pages.push((pa.addr(), va));
    }
    Ok(pages)
}

/// The boot string's `gpu_res=WxH`: the launcher's resolution, when it
/// named one (the aarch64 `virt` bind reads the same pair from the DTB's
/// bootargs).
#[cfg(all(dev_gpu, dev_exec))]
fn gpu_resolution_override(cmdline: &[u8]) -> Option<(u32, u32)> {
    let conf = super::mb2::parse_bootconf_pairs(cmdline).ok()?;
    let mut size = None;
    for (key, value) in conf.pairs() {
        if key == b"gpu_res" {
            size = core::str::from_utf8(value).ok().and_then(port::devgpu::parse_scanout_size);
        }
    }
    size
}

#[cfg(all(dev_gpu, not(dev_exec)))]
fn gpu_resolution_override(_cmdline: &[u8]) -> Option<(u32, u32)> {
    None
}

/// The desktop GPU backend: the portable controlq plus a scanout the
/// gl device can serve.  The portable 2D seam is shaped for the software
/// device and cannot carry the gl device, so this wrapper owns it: the
/// 2D resource is B8G8R8A8 (virglrenderer's GLES table has no
/// A8B8G8R8) and each word is written B, G, R, A.  The capset query,
/// features, control packets, fences and the readback are the portable
/// backend's.
#[cfg(dev_gpu)]
struct DesktopGpu {
    inner: drivers::virtio::VirtioGpuBackend<VolatileMem, GpuDmaPages, GpuAperture>,
    device: Option<Regs>,
    scanout: GpuDmaPages,
    width: u32,
    height: u32,
    resource: Option<u32>,
    next_resource: u32,
}

#[cfg(any(test, dev_gpu))]
const GPU_EVENT_LOCK_RANK: port::smp::LockRank = port::smp::LockRank::InputIrq;

/// The device's config registers (events_read/events_clear), published
/// once at the bind for the tick's display-event test.
#[cfg(dev_gpu)]
static GPU_EVENT_REGS: IrqSpinLock<Option<Regs>> =
    IrqSpinLock::new("virtio_gpu_events", GPU_EVENT_LOCK_RANK, None);

/// Whether the device has a display event the readers have not taken:
/// the tick's test, beside the input queues' own.
#[cfg(all(dev_gpu, dev_exec))]
fn gpu_display_event_pending() -> bool {
    let node = LockNode::new();
    let guard = GPU_EVENT_REGS.lock(&node);
    guard.as_ref().is_some_and(virtio::display_event_pending)
}

/// The complete-frame desktop scanout flush: the devdraw dirty rectangle is
/// a scheduling/diagnostic hint only and never narrows the write.
#[cfg(any(test, dev_gpu))]
fn flush_desktop_scanout_frame(
    scanout_width: u32,
    scanout_height: u32,
    backing_len: usize,
    fb: &port::devdraw::Framebuffer2D,
    dirty: Option<port::devdraw::Rect>,
    write_row: impl FnMut(usize, &[u8]),
) -> port::Result<Option<port::devgpu::ScanoutFrame>> {
    port::devgpu::flush_scanout_frame(
        scanout_width,
        scanout_height,
        backing_len,
        fb,
        dirty,
        write_row,
    )
}

/// The transfer/flush packets for one presented scanout rectangle,
/// starting at the rectangle's first backing byte.
#[cfg(any(test, dev_gpu))]
fn scanout_present_packets(
    resource: u32,
    rect: port::devgpu::GpuRect,
    bytes: &core::ops::Range<usize>,
) -> (alloc::vec::Vec<u8>, alloc::vec::Vec<u8>) {
    (
        port::devgpu::encode_transfer_to_host_2d(0, resource, bytes.start as u64, rect),
        port::devgpu::encode_resource_flush(0, resource, rect),
    )
}

#[cfg(dev_gpu)]
impl DesktopGpu {
    fn new(
        inner: drivers::virtio::VirtioGpuBackend<VolatileMem, GpuDmaPages, GpuAperture>,
        device: Option<Regs>,
        width: u32,
        height: u32,
    ) -> port::Result<DesktopGpu> {
        let pages = alloc_gpu_pages((width as usize * height as usize * 4).div_ceil(4096))?;
        Ok(DesktopGpu {
            inner,
            device,
            scanout: GpuDmaPages::new(pages),
            width,
            height,
            resource: None,
            next_resource: 1,
        })
    }

    fn bind_scanout(&mut self) -> port::Result<()> {
        if self.resource.is_some() {
            return Ok(());
        }
        // The scanouts' ODD ids, against the device core's even ones: the
        // device holds one resource table (`GpuDevice`'s `next_resource_id`).
        let res = self.next_resource;
        self.next_resource =
            res.checked_add(2).ok_or("virtio-gpu: scanout resource ids exhausted")?;
        let entries = self.scanout.entries().to_vec();
        drivers::virtio::bind_scanout_resource(
            &mut self.inner,
            res,
            VIRTIO_GPU_FORMAT_B8G8R8A8_UNORM,
            self.width,
            self.height,
            &entries,
        )?;
        self.resource = Some(res);
        Ok(())
    }

    /// Take a pending display event (or `force`) as a query: the host's
    /// first mode, clamped, becomes the scanout when it differs; the old
    /// resource is retired before its pages go.
    fn resize(&mut self, force: bool) -> port::Result<Option<(u32, u32, u32)>> {
        let query = match self.device.as_ref() {
            Some(device) => virtio::take_display_event(device, force),
            None => force,
        };
        if !query {
            return Ok(None);
        }
        let modes = port::devgpu::GpuBackend::display_info(&mut self.inner)?;
        let Some(mode) = modes.first() else {
            return Err("virtio-gpu: empty display info response");
        };
        if mode.rect.width == 0 || mode.rect.height == 0 {
            return Ok(None);
        }
        let (width, height) = port::devgpu::clamp_scanout_size(mode.rect.width, mode.rect.height);
        if (width, height) == (self.width, self.height) && self.resource.is_some() {
            return Ok(None);
        }
        let pages = alloc_gpu_pages((width as usize * height as usize * 4).div_ceil(4096))?;
        let scanout = GpuDmaPages::new(pages);
        if let Some(old) = self.resource
            && let Err(error) = drivers::virtio::retire_scanout(&mut self.inner, old)
        {
            scanout.free();
            return Err(error);
        }
        self.resource = None;
        let old = core::mem::replace(&mut self.scanout, scanout);
        self.width = width;
        self.height = height;
        old.free();
        self.bind_scanout()?;
        Ok(self.resource.map(|res| (width, height, res)))
    }

    /// Hand a rectangle of the scanout to the device.  `bytes` is what
    /// the rectangle covers in the backing, from the first byte of its top
    /// row to the last of its bottom.
    fn show_rect(
        &mut self,
        rect: port::devgpu::GpuRect,
        bytes: core::ops::Range<usize>,
    ) -> port::Result<()> {
        let res = self.resource.ok_or("virtio-gpu: no scanout resource")?;
        let (transfer, flush) = scanout_present_packets(res, rect, &bytes);
        port::devgpu::GpuBackend::submit_control(&mut self.inner, &transfer)?;
        port::devgpu::GpuBackend::submit_control(&mut self.inner, &flush)?;
        Ok(())
    }
}

#[cfg(dev_gpu)]
impl port::devgpu::GpuBackend for DesktopGpu {
    fn features(&self) -> u64 {
        port::devgpu::GpuBackend::features(&self.inner)
    }

    fn capset_info(&mut self, index: u32) -> port::Result<Option<port::devgpu::CapsetInfo>> {
        port::devgpu::GpuBackend::capset_info(&mut self.inner, index)
    }

    fn submit_control(&mut self, packet: &[u8]) -> port::Result<alloc::vec::Vec<u8>> {
        port::devgpu::GpuBackend::submit_control(&mut self.inner, packet)
    }

    fn fence_completed(&mut self, ctx_id: u32, fence_id: u64) -> port::Result<bool> {
        port::devgpu::GpuBackend::fence_completed(&mut self.inner, ctx_id, fence_id)
    }

    fn hostmem_size(&self) -> Option<u64> {
        port::devgpu::GpuBackend::hostmem_size(&self.inner)
    }

    fn map_blob(
        &mut self,
        resource_id: u32,
        offset: u64,
        len: u64,
    ) -> port::Result<port::devgpu::BlobMap> {
        port::devgpu::GpuBackend::map_blob(&mut self.inner, resource_id, offset, len)
    }

    fn unmap_blob(&mut self, resource_id: u32) -> port::Result<()> {
        port::devgpu::GpuBackend::unmap_blob(&mut self.inner, resource_id)
    }

    fn blob_write(&mut self, resource_id: u32, at: u64, bytes: &[u8]) -> port::Result<()> {
        port::devgpu::GpuBackend::blob_write(&mut self.inner, resource_id, at, bytes)
    }

    fn blob_read(&mut self, resource_id: u32, at: u64, out: &mut [u8]) -> port::Result<()> {
        port::devgpu::GpuBackend::blob_read(&mut self.inner, resource_id, at, out)
    }

    fn supports_host_blit(&self) -> bool {
        port::devgpu::GpuBackend::hostmem_size(&self.inner).is_some()
            && self.width != 0
            && self.height != 0
    }

    fn submissions_answered(&mut self) -> port::Result<()> {
        port::devgpu::GpuBackend::submissions_answered(&mut self.inner)
    }

    fn scanout_store(&mut self, x: u32, y: u32, bytes: &[u8]) -> port::Result<()> {
        let offset =
            port::devgpu::scanout_row_offset(self.width, self.scanout.len(), x, y, bytes.len())?;
        self.scanout.write_bytes(offset, bytes);
        Ok(())
    }

    fn scanout_load(&mut self, x: u32, y: u32, out: &mut [u8]) -> port::Result<()> {
        let offset =
            port::devgpu::scanout_row_offset(self.width, self.scanout.len(), x, y, out.len())?;
        self.scanout.read_bytes(offset, out);
        Ok(())
    }

    fn scanout_show(&mut self, rect: port::devgpu::GpuRect) -> port::Result<()> {
        self.bind_scanout()?;
        let first =
            port::devgpu::scanout_rect_offset(self.width, self.height, self.scanout.len(), rect)?
                as usize;
        // The bytes the rectangle covers: its top row's first to its last row's end.
        let last = first
            + (rect.height as usize - 1) * (self.width as usize * 4)
            + rect.width as usize * 4;
        self.show_rect(rect, first..last)
    }

    fn venus(&self) -> bool {
        port::devgpu::GpuBackend::venus(&self.inner)
    }

    fn scanout_size(&self) -> Option<(u32, u32)> {
        (self.width != 0 && self.height != 0).then_some((self.width, self.height))
    }

    fn scanout_resource(&self) -> Option<u32> {
        self.resource
    }

    fn resize_scanout(&mut self, force: bool) -> port::Result<Option<(u32, u32, u32)>> {
        self.resize(force)
    }

    fn scanout_flush(&mut self, fb: &port::devdraw::Framebuffer2D) -> port::Result<()> {
        self.scanout_flush_rect(fb, None)
    }

    fn scanout_flush_rect(
        &mut self,
        fb: &port::devdraw::Framebuffer2D,
        dirty: Option<port::devdraw::Rect>,
    ) -> port::Result<()> {
        self.bind_scanout()?;
        // Full-frame scanout contract: `dirty` is a scheduling/diagnostic
        // hint only; every presentation writes and shows the complete frame.
        let Some(frame) = flush_desktop_scanout_frame(
            self.width,
            self.height,
            self.scanout.len(),
            fb,
            dirty,
            |offset, row| self.scanout.write_bytes(offset, row),
        )?
        else {
            return Ok(());
        };
        self.show_rect(frame.rect, frame.bytes)
    }
}

/// Bind the walk's virtio-gpu device.  Called from main9's pre-sti window
/// under cfg(dev_gpu): the whole bring-up runs with interrupts masked,
/// and the queue asks for no used-ring interrupt, so no vector is armed.
/// `cmdline` is the boot string, for `gpu_res=`.
#[cfg(dev_gpu)]
pub fn bind_virtio_gpu(cmdline: &[u8]) {
    if let Err(msg) = bind_gpu_inner(cmdline) {
        println!("virtio-gpu: bind failed: {msg}");
    }
}

#[cfg(dev_gpu)]
fn bind_gpu_inner(cmdline: &[u8]) -> port::Result<()> {
    // SAFETY: the discovery cell's publish-once discipline (written once
    // by discover_and_print, earlier in this same boot context).
    let discovery = unsafe { &*DISCOVERY.get() };
    let Some(disc) = discovery.as_ref() else {
        println!("virtio-gpu: no discovery — bind skipped");
        return Ok(());
    };
    let Some(g) = disc.gpu else {
        println!("virtio-gpu: no device in discovery — not bound");
        return Ok(());
    };
    let Some(acpi) = super::acpi_facts() else {
        return Err("no acpi facts for the bind");
    };
    let ioapic_base = acpi
        .madt
        .as_ref()
        .and_then(|m| m.ioapic)
        .map(|io| io.addr)
        .ok_or("no ioapic base for the mmio window")?;

    let ecam_cfg = EcamDev { base: g.ecam_base, bus: g.bus, dev: g.dev, fun: g.fun };
    let caps = virtio::Caps::parse(&ecam_cfg)?;
    let bar = caps.common.bar;
    for t in [caps.common, caps.notify, caps.isr] {
        if t.bar != bar {
            return Err("virtio: capabilities split across bars (unsupported)");
        }
    }
    let bar_off = PCI_OFF_BAR0 + 4 * bar;
    let Some((bar_size, orig)) = size_bar64(g.ecam_base, g.bus, g.dev, g.fun, bar_off) else {
        return Err("bar not a 64-bit memory BAR (device fault)");
    };
    if bar_size == 0 || bar_size > (16 << 20) {
        return Err("bar size implausible (device fault)");
    }
    let win = mmio_window(&disc.mcfg, ioapic_base);
    let Some((bar_pa, fw_assigned)) = bar_assignment(orig, bar_size, win, None) else {
        return Err("bar assignment outside the mmio window");
    };
    let cmd = ecam_read16(g.ecam_base, g.bus, g.dev, g.fun, PCI_OFF_COMMAND);
    if !fw_assigned {
        ecam_write16(g.ecam_base, g.bus, g.dev, g.fun, PCI_OFF_COMMAND, cmd & !PCI_COMMAND_MEMORY);
        ecam_write32(g.ecam_base, g.bus, g.dev, g.fun, bar_off, bar_pa as u32);
        ecam_write32(g.ecam_base, g.bus, g.dev, g.fun, bar_off + 4, (bar_pa >> 32) as u32);
    }
    // The host memory aperture's BAR (a virtio-gpu with `hostmem`) is
    // sized and placed by the registers' rules, with memory decoding OFF
    // around it: the aperture's region is host RAM, and a sizing probe's
    // all-ones address decoded for an instant is a 256 MiB RAM slot at
    // 0xffffffff_e0000000, which KVM refuses and QEMU aborts on (measured
    // 2026-12-18).  The command write below restores decoding.  A device
    // without host memory has none; one whose BAR cannot be placed says
    // so, and the GPU binds without an aperture.
    let shm_placed = match caps.shared_memory.filter(|shm| shm.length != 0) {
        None => None,
        Some(shm) => {
            ecam_write16(
                g.ecam_base,
                g.bus,
                g.dev,
                g.fun,
                PCI_OFF_COMMAND,
                cmd & !PCI_COMMAND_MEMORY,
            );
            let shm_off = PCI_OFF_BAR0 + 4 * shm.bar;
            match size_bar64(g.ecam_base, g.bus, g.dev, g.fun, shm_off) {
                None => {
                    println!(
                        "virtio-gpu: bar{} is not a 64-bit memory BAR — no host memory aperture",
                        shm.bar
                    );
                    None
                }
                Some((size, orig)) => match bar_assignment(orig, size, win, None) {
                    None => {
                        println!(
                            "virtio-gpu: the host memory bar{} ({size:#x}) has no placement in the mmio window — no aperture",
                            shm.bar
                        );
                        None
                    }
                    Some((pa, fw_assigned)) => {
                        if !fw_assigned {
                            ecam_write32(g.ecam_base, g.bus, g.dev, g.fun, shm_off, pa as u32);
                            ecam_write32(
                                g.ecam_base,
                                g.bus,
                                g.dev,
                                g.fun,
                                shm_off + 4,
                                (pa >> 32) as u32,
                            );
                        }
                        Some((shm, size, pa, fw_assigned))
                    }
                },
            }
        }
    };
    ecam_write16(
        g.ecam_base,
        g.bus,
        g.dev,
        g.fun,
        PCI_OFF_COMMAND,
        cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER,
    );
    if ecam_read16(g.ecam_base, g.bus, g.dev, g.fun, PCI_OFF_COMMAND)
        & (PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER)
        != (PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER)
    {
        return Err("pci command readback mismatch");
    }
    let rb = (u64::from(ecam_read32(g.ecam_base, g.bus, g.dev, g.fun, bar_off + 4)) << 32)
        | (u64::from(ecam_read32(g.ecam_base, g.bus, g.dev, g.fun, bar_off)) & !0xF);
    println!(
        "pci: gpu bar{bar} pa {bar_pa:#x} size {bar_size:#x}{} readback {rb:#x}",
        if fw_assigned { " (firmware)" } else { " (kernel-assigned)" }
    );
    if rb != bar_pa {
        return Err("bar readback mismatch");
    }
    match above_alias(bar_pa, bar_size) {
        Ok(Some((pa, len))) => {
            let pages = crate::directmap::map_device(pa, len)
                .map_err(|_| "bar above the 4 GiB alias cannot be mapped")?;
            println!(
                "pci: gpu bar{bar} {pa:#x}+{len:#x} above the 4 GiB alias: mapped ({pages} table pages)"
            );
        }
        Ok(None) => {}
        Err(why) => {
            println!("virtio-gpu: bar{bar} at {bar_pa:#x}: {why}");
            return Err("bar above the 4 GiB alias is not whole pages");
        }
    }
    // The aperture: its address read back, the part the alias does not
    // reach mapped, and the range the capability names inside the BAR as
    // the arch's reach into it (through `kaddr`).  Its length is the
    // capability's; a BAR that cannot be used leaves no aperture.
    let aperture = shm_placed.and_then(|(shm, size, pa, fw_assigned)| {
        let bar_off = PCI_OFF_BAR0 + 4 * shm.bar;
        let rb = (u64::from(ecam_read32(g.ecam_base, g.bus, g.dev, g.fun, bar_off + 4)) << 32)
            | (u64::from(ecam_read32(g.ecam_base, g.bus, g.dev, g.fun, bar_off)) & !0xF);
        println!(
            "pci: gpu bar{} pa {pa:#x} size {size:#x}{} readback {rb:#x}",
            shm.bar,
            if fw_assigned { " (firmware)" } else { " (kernel-assigned)" }
        );
        if rb != pa {
            println!("virtio-gpu: host memory bar readback mismatch — no aperture");
            return None;
        }
        match above_alias(pa, size) {
            Ok(Some((high, len))) => match crate::directmap::map_device(high, len) {
                Ok(pages) => println!(
                    "pci: gpu bar{} {high:#x}+{len:#x} above the 4 GiB alias: mapped ({pages} table pages)",
                    shm.bar
                ),
                Err(why) => {
                    println!("virtio-gpu: host memory bar above the 4 GiB alias: {why} — no aperture");
                    return None;
                }
            },
            Ok(None) => {}
            Err(why) => {
                println!("virtio-gpu: host memory bar{} at {pa:#x}: {why} — no aperture", shm.bar);
                return None;
            }
        }
        let len = shm
            .length
            .min(size.saturating_sub(shm.offset))
            .min(virtio::HOSTMEM_MAP_MAX);
        let at = pa + shm.offset;
        if len == 0 || !at.is_multiple_of(4096) {
            println!("virtio-gpu: the host memory aperture is not a whole page — none");
            return None;
        }
        println!(
            "virtio-gpu: host memory aperture {len:#x} bytes at pa {at:#x} (bar{}+{:#x})",
            shm.bar, shm.offset
        );
        if len < shm.length {
            println!(
                "virtio-gpu: {:#x} of the {:#x}-byte aperture past that is not mapped",
                shm.length - len, shm.length
            );
        }
        Some((GpuAperture { base: crate::proc::kaddr(at), len: len as usize }, len))
    });
    cap_extents_hold(&caps, bar_size)?;
    let device = caps.device.ok_or("virtio: no device config capability")?;
    if device.length < 8 {
        return Err("virtio-gpu: device config is shorter than events_read/events_clear");
    }
    println!(
        "pci: gpu caps common@{:#x}+{:#x} notify@{:#x} isr@{:#x} device@{:#x}+{:#x} mult {}",
        caps.common.offset,
        caps.common.length,
        caps.notify.offset,
        caps.isr.offset,
        device.offset,
        device.length,
        caps.notify_off_multiplier
    );

    let common = Regs { base: bar_pa + u64::from(caps.common.offset) };
    // The §3.1.1 machine with the GPU mask: VIRGL|BLOB|CONTEXT_INIT when
    // offered, and nothing else.  A software virtio-gpu-pci accepts none
    // of them, and the device core runs the 2D scanout path.
    let negotiated = virtio::negotiate_gpu(&common)?;
    common.write32(virtio::CFG_DEVICE_FEATURE_SELECT, 0);
    let offered_lo = common.read32(virtio::CFG_DEVICE_FEATURE);
    common.write32(virtio::CFG_DEVICE_FEATURE_SELECT, 1);
    let offered_hi = common.read32(virtio::CFG_DEVICE_FEATURE);
    let offered = (u64::from(offered_hi) << 32) | u64::from(offered_lo);
    let neg = (u64::from(negotiated.hi) << 32) | u64::from(negotiated.lo);
    println!(
        "virtio-gpu: 1af4:{:04x} features offered {offered:#x} negotiated {neg:#x} venus {}",
        g.device,
        if negotiated.venus() { "on" } else { "off (2D scanout)" }
    );

    // The one controlq (§5.7.2): its size as offered, the ring's three
    // pages, the request buffer (17 pages: one MAX_SUBMIT_3D plus its
    // header), the response page, then the addresses, the notify offset's
    // reach and queue_enable LAST.
    let qsize = virtio::queue_size(&common, virtio::VIRTIO_GPU_QUEUE_CONTROL);
    if qsize == 0 {
        return Err("virtio: controlq absent (queue_size 0)");
    }
    let needed = GPU_REQUEST_PAGES as u16 + 1;
    if needed > qsize {
        return Err("virtio: controlq too small for the request buffer");
    }
    let desc_pa = alloc_ring_page()?;
    let avail_pa = alloc_ring_page()?;
    let used_pa = alloc_ring_page()?;
    let rsp_pa = alloc_ring_page()?;
    let mut request = alloc::vec::Vec::with_capacity(GPU_REQUEST_PAGES);
    for _ in 0..GPU_REQUEST_PAGES {
        let pa = alloc_ring_page()?;
        request.push((VolatileMem { base: pa as usize }, pa));
    }
    let queue = drivers::virtio::GpuQueue::new(
        VolatileMem { base: desc_pa as usize },
        VolatileMem { base: avail_pa as usize },
        VolatileMem { base: used_pa as usize },
        request,
        VolatileMem { base: rsp_pa as usize },
        rsp_pa,
        drivers::virtio::GPU_RESPONSE_CAP,
        qsize,
    )?;
    virtio::set_queue_addresses(&common, virtio::VIRTIO_GPU_QUEUE_CONTROL, desc_pa, avail_pa, used_pa);
    let notify_off = usize::from(virtio::queue_notify_off(&common, virtio::VIRTIO_GPU_QUEUE_CONTROL))
        * caps.notify_off_multiplier as usize;
    if !notify_reachable(notify_off, caps.notify.length) {
        return Err("virtio: notify offset beyond the notify capability (device fault)");
    }
    virtio::enable_queue(&common, virtio::VIRTIO_GPU_QUEUE_CONTROL);
    virtio::set_driver_ok(&common);
    println!(
        "virtio-gpu: controlq 0 of {} entries up, ring at {desc_pa:#x} {avail_pa:#x} {used_pa:#x}",
        queue.qsize()
    );

    // The scanout's size: the boot string's `gpu_res=`, else the host's
    // first mode, else the default — queried before the publish so the
    // first flush already lands in a resource the host can show.
    let event_regs = Regs { base: bar_pa + u64::from(device.offset) };
    let event_device = Some(event_regs);
    {
        let node = LockNode::new();
        *GPU_EVENT_REGS.lock(&node) = Some(event_regs);
    }
    let mut backend = drivers::virtio::VirtioGpuBackend::<VolatileMem, GpuDmaPages, GpuAperture>::new(
        queue,
        VolatileMem { base: (bar_pa + u64::from(caps.notify.offset)) as usize },
        notify_off,
        neg,
        // The portable backend's 2D path is unused: DesktopGpu owns
        // the scanout resource and its pages.
        GpuDmaPages::new(alloc::vec::Vec::new()),
        GPU_SCANOUT_WIDTH,
        GPU_SCANOUT_HEIGHT,
    );
    if let Some((mem, len)) = aperture {
        backend.set_hostmem(mem, len);
    }
    let requested = gpu_resolution_override(cmdline);
    let modes = match port::devgpu::GpuBackend::display_info(&mut backend) {
        Ok(modes) => modes,
        Err(error) => {
            println!("virtio-gpu: initial display info unavailable: {error}");
            alloc::vec::Vec::new()
        }
    };
    let (width, height) = port::devgpu::initial_scanout_size(&modes, requested);
    println!(
        "virtio-gpu: initial scanout {width}x{height} ({})",
        if requested.is_some() { "bootargs" } else { "host/default" }
    );
    let mut desktop = DesktopGpu::new(backend, event_device, width, height)?;
    match desktop.bind_scanout() {
        Ok(()) => println!(
            "virtio-gpu: 2D scanout {}x{} bound (resource {})",
            width,
            height,
            port::devgpu::GpuBackend::scanout_resource(&desktop).unwrap_or(0)
        ),
        Err(msg) => println!("virtio-gpu: 2D scanout not bound: {msg}"),
    }
    port::devgpu::publish_live(alloc::boxed::Box::new(desktop))?;
    println!(
        "virtio-gpu: live backend published (#G {}, #i scanout)",
        if negotiated.venus() { "venus" } else { "2d" }
    );
    Ok(())
}

// The virtio-console bind — the GPU bind's arc with the
// multiport control queues and the per-port data queues (the gate boots
// `virtio-serial-pci,disable-legacy=on`, so 1af4:1043).
// ---------------------------------------------------------------------------

/// One console queue's bring-up: size as offered, three ring pages, one
/// page per slot buffer, addresses, notify reach, queue_enable LAST.
#[cfg(dev_vport)]
fn bring_up_console_queue(
    common: &Regs,
    queue: u16,
    dir: virtio::Dir,
    notify_mult: u32,
    notify_len: u32,
    nbuf: usize,
    cap: u32,
) -> port::Result<(drivers::virtio::ConsoleQueue<VolatileMem>, usize)> {
    let qsize = virtio::queue_size(common, queue);
    if qsize == 0 {
        return Err("virtio-console: queue absent (queue_size 0)");
    }
    let nbuf = nbuf.min(qsize as usize);
    let desc_pa = alloc_ring_page()?;
    let avail_pa = alloc_ring_page()?;
    let used_pa = alloc_ring_page()?;
    let mut buffers = alloc::vec::Vec::with_capacity(nbuf);
    for _ in 0..nbuf {
        let pa = alloc_ring_page()?;
        buffers.push((VolatileMem { base: pa as usize }, pa));
    }
    let notify_off = usize::from(virtio::queue_notify_off(common, queue)) * notify_mult as usize;
    if !notify_reachable(notify_off, notify_len) {
        return Err("virtio: notify offset beyond the notify capability (device fault)");
    }
    let queue_obj = drivers::virtio::ConsoleQueue::new(
        VolatileMem { base: desc_pa as usize },
        VolatileMem { base: avail_pa as usize },
        VolatileMem { base: used_pa as usize },
        queue,
        notify_off,
        dir,
        qsize,
        buffers,
        cap,
    )?;
    virtio::set_queue_addresses(common, queue, desc_pa, avail_pa, used_pa);
    virtio::enable_queue(common, queue);
    Ok((queue_obj, notify_off))
}

/// Bind the walk's virtio-console device.  Called from main9's pre-sti
/// window under cfg(dev_vport); the queues poll (no vector is armed).
#[cfg(dev_vport)]
pub fn bind_virtio_console() {
    if let Err(msg) = bind_console_inner() {
        println!("virtio-console: bind failed: {msg}");
    }
}

#[cfg(dev_vport)]
fn bind_console_inner() -> port::Result<()> {
    // SAFETY: the discovery cell's publish-once discipline (written once
    // by discover_and_print, earlier in this same boot context).
    let discovery = unsafe { &*DISCOVERY.get() };
    let Some(disc) = discovery.as_ref() else {
        println!("virtio-console: no discovery — bind skipped");
        return Ok(());
    };
    let Some(g) = disc.port else {
        println!("virtio-console: no device in discovery — not bound");
        return Ok(());
    };
    let Some(acpi) = super::acpi_facts() else {
        return Err("no acpi facts for the bind");
    };
    let ioapic_base = acpi
        .madt
        .as_ref()
        .and_then(|m| m.ioapic)
        .map(|io| io.addr)
        .ok_or("no ioapic base for the mmio window")?;

    let ecam_cfg = EcamDev { base: g.ecam_base, bus: g.bus, dev: g.dev, fun: g.fun };
    let caps = virtio::Caps::parse(&ecam_cfg)?;
    let bar = caps.common.bar;
    for t in [caps.common, caps.notify, caps.isr] {
        if t.bar != bar {
            return Err("virtio: capabilities split across bars (unsupported)");
        }
    }
    let bar_off = PCI_OFF_BAR0 + 4 * bar;
    let Some((bar_size, orig)) = size_bar64(g.ecam_base, g.bus, g.dev, g.fun, bar_off) else {
        return Err("bar not a 64-bit memory BAR (device fault)");
    };
    if bar_size == 0 || bar_size > (16 << 20) {
        return Err("bar size implausible (device fault)");
    }
    let win = mmio_window(&disc.mcfg, ioapic_base);
    let Some((bar_pa, fw_assigned)) = bar_assignment(orig, bar_size, win, None) else {
        return Err("bar assignment outside the mmio window");
    };
    let cmd = ecam_read16(g.ecam_base, g.bus, g.dev, g.fun, PCI_OFF_COMMAND);
    if !fw_assigned {
        ecam_write16(g.ecam_base, g.bus, g.dev, g.fun, PCI_OFF_COMMAND, cmd & !PCI_COMMAND_MEMORY);
        ecam_write32(g.ecam_base, g.bus, g.dev, g.fun, bar_off, bar_pa as u32);
        ecam_write32(g.ecam_base, g.bus, g.dev, g.fun, bar_off + 4, (bar_pa >> 32) as u32);
    }
    ecam_write16(
        g.ecam_base,
        g.bus,
        g.dev,
        g.fun,
        PCI_OFF_COMMAND,
        cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER,
    );
    let rb = (u64::from(ecam_read32(g.ecam_base, g.bus, g.dev, g.fun, bar_off + 4)) << 32)
        | (u64::from(ecam_read32(g.ecam_base, g.bus, g.dev, g.fun, bar_off)) & !0xF);
    println!(
        "pci: vport bar{bar} pa {bar_pa:#x} size {bar_size:#x}{} readback {rb:#x}",
        if fw_assigned { " (firmware)" } else { " (kernel-assigned)" }
    );
    if rb != bar_pa {
        return Err("bar readback mismatch");
    }
    match above_alias(bar_pa, bar_size) {
        Ok(Some((pa, len))) => {
            let pages = crate::directmap::map_device(pa, len)
                .map_err(|_| "bar above the 4 GiB alias cannot be mapped")?;
            println!(
                "pci: vport bar{bar} {pa:#x}+{len:#x} above the 4 GiB alias: mapped ({pages} table pages)"
            );
        }
        Ok(None) => {}
        Err(why) => {
            println!("virtio-console: bar{bar} at {bar_pa:#x}: {why}");
            return Err("bar above the 4 GiB alias is not whole pages");
        }
    }
    cap_extents_hold(&caps, bar_size)?;
    let device = caps.device.ok_or("virtio: no device config capability")?;
    println!(
        "pci: vport caps common@{:#x}+{:#x} notify@{:#x} isr@{:#x} device@{:#x}+{:#x} mult {}",
        caps.common.offset,
        caps.common.length,
        caps.notify.offset,
        caps.isr.offset,
        device.offset,
        device.length,
        caps.notify_off_multiplier
    );

    let common = Regs { base: bar_pa + u64::from(caps.common.offset) };
    let negotiated = virtio::negotiate_console(&common)?;
    common.write32(virtio::CFG_DEVICE_FEATURE_SELECT, 0);
    let offered_lo = common.read32(virtio::CFG_DEVICE_FEATURE);
    common.write32(virtio::CFG_DEVICE_FEATURE_SELECT, 1);
    let offered_hi = common.read32(virtio::CFG_DEVICE_FEATURE);
    let offered = (u64::from(offered_hi) << 32) | u64::from(offered_lo);
    let neg = (u64::from(negotiated.hi) << 32) | u64::from(negotiated.lo);
    let multiport = negotiated.multiport();
    println!(
        "virtio-console: 1af4:{:04x} features offered {offered:#x} negotiated {neg:#x} multiport {}",
        g.device,
        if multiport { "on" } else { "off (single port)" }
    );
    let devcfg = Regs { base: bar_pa + u64::from(device.offset) };
    let (cols, rows, raw_max) = virtio::console_read_config(&devcfg);
    let max_ports = if multiport {
        raw_max.clamp(1, port::devvirtioport::MAX_VIRTIO_PORTS as u32)
    } else {
        1
    };

    let (control_rx, control_tx) = if multiport {
        let (rx, _) = bring_up_console_queue(
            &common,
            virtio::VIRTIO_CONSOLE_CONTROL_RX,
            virtio::Dir::Rx,
            caps.notify_off_multiplier,
            caps.notify.length,
            drivers::virtio::CONSOLE_CONTROL_BUFFERS,
            drivers::virtio::CONSOLE_CONTROL_BUF,
        )?;
        let (tx, _) = bring_up_console_queue(
            &common,
            virtio::VIRTIO_CONSOLE_CONTROL_TX,
            virtio::Dir::Tx,
            caps.notify_off_multiplier,
            caps.notify.length,
            drivers::virtio::CONSOLE_CONTROL_BUFFERS,
            drivers::virtio::CONSOLE_CONTROL_BUF,
        )?;
        (Some(rx), Some(tx))
    } else {
        (None, None)
    };
    let mut port_rx = alloc::vec::Vec::with_capacity(max_ports as usize);
    let mut port_tx = alloc::vec::Vec::with_capacity(max_ports as usize);
    for port_id in 0..max_ports {
        let (rx_idx, tx_idx) = port::devvirtioport::queue_pair_for_port(port_id);
        let (rx, _) = bring_up_console_queue(
            &common,
            rx_idx,
            virtio::Dir::Rx,
            caps.notify_off_multiplier,
            caps.notify.length,
            drivers::virtio::CONSOLE_PORT_RX_BUFFERS,
            drivers::virtio::CONSOLE_PORT_BUF,
        )?;
        let (tx, _) = bring_up_console_queue(
            &common,
            tx_idx,
            virtio::Dir::Tx,
            caps.notify_off_multiplier,
            caps.notify.length,
            drivers::virtio::CONSOLE_PORT_TX_BUFFERS,
            drivers::virtio::CONSOLE_PORT_BUF,
        )?;
        port_rx.push(rx);
        port_tx.push(tx);
    }
    virtio::set_driver_ok(&common);

    let mut queues =
        drivers::virtio::ConsoleQueues::new(control_rx, control_tx, port_rx, port_tx, multiport, cols, rows)?;
    let notify = VolatileMem { base: (bar_pa + u64::from(caps.notify.offset)) as usize };
    queues.post_initial(&notify)?;
    let backend = drivers::virtio::VirtioConsoleBackend::new(queues, notify, neg);
    port::devvirtioport::publish_live(alloc::boxed::Box::new(backend), max_ports)?;
    println!(
        "virtio-console: live backend published (#P, {max_ports} ports, multiport {})",
        if multiport { "on" } else { "off" }
    );
    let _ = port::devvirtioport::poll();
    Ok(())
}

// ---------------------------------------------------------------------------
// VirtIO-input (plan 14-02's T5 — the aarch64 `virt` bind's arc): two
// polled event queues behind one pump, keyboard runes to #c/cons and
// tablet samples to #i/mouse and #i/mousex.  The queues are polled from
// CPU 0's tick and from the console's read; no vector is armed.  Lock
// order: consin -> virtio_input (92) -> devmouse, then devmousex (93,
// never nested); under the ranked lock nothing allocates or frees (D-26).
// ---------------------------------------------------------------------------

/// The pump's slots: the keyboard's and the tablet's.
#[cfg(dev_gpu)]
const INPUT_KEYBOARD: usize = 0;
#[cfg(dev_gpu)]
const INPUT_TABLET: usize = 1;

#[cfg(dev_gpu)]
struct VirtioInputState {
    queues: drivers::virtio::InputQueues<VolatileMem>,
}

#[cfg(dev_gpu)]
struct VirtioInput {
    devices: [Option<VirtioInputState>; MAX_INPUT_DEVICES],
    pump: drivers::virtio::InputPump,
}

#[cfg(dev_gpu)]
static VIRTIO_INPUT: IrqSpinLock<VirtioInput> = IrqSpinLock::new(
    "virtio_input",
    LockRank::InputIrq,
    VirtioInput {
        devices: [const { None }; MAX_INPUT_DEVICES],
        pump: drivers::virtio::InputPump::new(),
    },
);

/// Bind the walk's virtio-input devices.  Called from main9's pre-sti
/// window under cfg(dev_gpu), right after the GPU bind.
#[cfg(dev_gpu)]
pub fn bind_virtio_input() {
    // SAFETY: the discovery cell's publish-once discipline (written once
    // by discover_and_print, earlier in this same boot context).
    let discovery = unsafe { &*DISCOVERY.get() };
    let Some(disc) = discovery.as_ref() else {
        println!("virtio-input: no discovery — bind skipped");
        return;
    };
    for (index, found) in disc.input.iter().enumerate() {
        let Some(found) = found else { continue };
        if let Err(msg) = bind_input_inner(disc, *found, index) {
            println!("virtio-input: device {index} bind failed: {msg}");
        }
    }
}

#[cfg(dev_gpu)]
fn bind_input_inner(disc: &Discovery, g: VirtioInputDiscovery, index: usize) -> port::Result<()> {
    let Some(acpi) = super::acpi_facts() else {
        return Err("no acpi facts for the bind");
    };
    let ioapic_base = acpi
        .madt
        .as_ref()
        .and_then(|m| m.ioapic)
        .map(|io| io.addr)
        .ok_or("no ioapic base for the mmio window")?;

    let ecam_cfg = EcamDev { base: g.ecam_base, bus: g.bus, dev: g.dev, fun: g.fun };
    let caps = virtio::Caps::parse(&ecam_cfg)?;
    let bar = caps.common.bar;
    for t in [caps.common, caps.notify, caps.isr] {
        if t.bar != bar {
            return Err("virtio: capabilities split across bars (unsupported)");
        }
    }
    if let Some(device) = caps.device
        && device.bar != bar
    {
        return Err("virtio-input: the device config lies outside the registers' BAR");
    }
    let bar_off = PCI_OFF_BAR0 + 4 * bar;
    let Some((bar_size, orig)) = size_bar64(g.ecam_base, g.bus, g.dev, g.fun, bar_off) else {
        return Err("virtio-input: bar not a 64-bit memory BAR (device fault)");
    };
    if bar_size == 0 || bar_size > (16 << 20) {
        return Err("virtio-input: bar size implausible (device fault)");
    }
    let win = mmio_window(&disc.mcfg, ioapic_base);
    let Some((bar_pa, fw_assigned)) = bar_assignment(orig, bar_size, win, None) else {
        return Err("virtio-input: bar assignment outside the mmio window");
    };
    let cmd = ecam_read16(g.ecam_base, g.bus, g.dev, g.fun, PCI_OFF_COMMAND);
    if !fw_assigned {
        ecam_write16(g.ecam_base, g.bus, g.dev, g.fun, PCI_OFF_COMMAND, cmd & !PCI_COMMAND_MEMORY);
        ecam_write32(g.ecam_base, g.bus, g.dev, g.fun, bar_off, bar_pa as u32);
        ecam_write32(g.ecam_base, g.bus, g.dev, g.fun, bar_off + 4, (bar_pa >> 32) as u32);
    }
    ecam_write16(
        g.ecam_base,
        g.bus,
        g.dev,
        g.fun,
        PCI_OFF_COMMAND,
        cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER,
    );
    let rb = (u64::from(ecam_read32(g.ecam_base, g.bus, g.dev, g.fun, bar_off + 4)) << 32)
        | (u64::from(ecam_read32(g.ecam_base, g.bus, g.dev, g.fun, bar_off)) & !0xF);
    println!(
        "pci: virtio-input bar{bar} pa {bar_pa:#x} size {bar_size:#x}{} readback {rb:#x}",
        if fw_assigned { " (firmware)" } else { " (kernel-assigned)" }
    );
    if rb != bar_pa {
        return Err("bar readback mismatch");
    }
    match above_alias(bar_pa, bar_size) {
        Ok(Some((pa, len))) => {
            let pages = crate::directmap::map_device(pa, len)
                .map_err(|_| "bar above the 4 GiB alias cannot be mapped")?;
            println!(
                "pci: virtio-input bar{bar} {pa:#x}+{len:#x} above the 4 GiB alias: mapped ({pages} table pages)"
            );
        }
        Ok(None) => {}
        Err(why) => {
            println!("virtio-input: bar{bar} at {bar_pa:#x}: {why}");
            return Err("bar above the 4 GiB alias is not whole pages");
        }
    }
    cap_extents_hold(&caps, bar_size)?;
    let common = Regs { base: bar_pa + u64::from(caps.common.offset) };
    let negotiated = virtio::negotiate_input(&common)?;
    let neg = (u64::from(negotiated.hi) << 32) | u64::from(negotiated.lo);
    // The role comes from the device's own config space (its EV_BITS):
    // a keyboard or a pointer.
    let role = caps.device.map_or(drivers::virtio::InputRole::Unknown, |device| {
        virtio::input_role(&Regs { base: bar_pa + u64::from(device.offset) })
    });
    let slot = match role {
        drivers::virtio::InputRole::Keyboard => INPUT_KEYBOARD,
        drivers::virtio::InputRole::Pointer => INPUT_TABLET,
        drivers::virtio::InputRole::Unknown => index,
    };
    if slot >= MAX_INPUT_DEVICES {
        return Err("virtio-input: no slot for the device's role");
    }
    {
        let node = LockNode::new();
        if VIRTIO_INPUT.lock(&node).devices[slot].is_some() {
            return Err("virtio-input: a device already serves this role");
        }
    }
    let qsize = virtio::queue_size(&common, virtio::VIRTIO_INPUT_QUEUE_EVENT);
    if qsize == 0 {
        return Err("virtio-input: event queue absent (queue_size 0)");
    }
    let desc_pa = alloc_ring_page()?;
    let avail_pa = alloc_ring_page()?;
    let used_pa = alloc_ring_page()?;
    let mut buffers = alloc::vec::Vec::with_capacity(usize::from(qsize));
    for _ in 0..qsize {
        let pa = alloc_ring_page()?;
        buffers.push((VolatileMem { base: pa as usize }, pa));
    }
    let notify_off =
        usize::from(virtio::queue_notify_off(&common, virtio::VIRTIO_INPUT_QUEUE_EVENT))
            * caps.notify_off_multiplier as usize;
    if !notify_reachable(notify_off, caps.notify.length) {
        return Err("virtio: notify offset beyond the notify capability (device fault)");
    }
    let event = drivers::virtio::InputQueue::new(
        VolatileMem { base: desc_pa as usize },
        VolatileMem { base: avail_pa as usize },
        VolatileMem { base: used_pa as usize },
        qsize,
    )?;
    virtio::set_queue_addresses(
        &common,
        virtio::VIRTIO_INPUT_QUEUE_EVENT,
        desc_pa,
        avail_pa,
        used_pa,
    );
    virtio::enable_queue(&common, virtio::VIRTIO_INPUT_QUEUE_EVENT);
    virtio::set_driver_ok(&common);
    let notify = VolatileMem { base: (bar_pa + u64::from(caps.notify.offset)) as usize };
    let mut queues = drivers::virtio::InputQueues::new(event, buffers, notify, notify_off)?;
    queues.post_all()?;
    let node = LockNode::new();
    VIRTIO_INPUT.lock(&node).devices[slot] = Some(VirtioInputState { queues });
    println!(
        "virtio-input: {} ({role:?}) 1af4:{:04x} at {:02x}:{:02x}.0 eventq {qsize} entries up features {neg:#x}",
        if slot == INPUT_KEYBOARD { "keyboard" } else { "tablet" },
        g.device,
        g.bus,
        g.dev
    );
    if slot == INPUT_TABLET {
        port::devdraw::set_mouse_poll_hook(pump_virtio_input);
    }
    Ok(())
}

/// One bounded pump round (keyboard first); safe from CPU 0's tick.
#[cfg(dev_gpu)]
pub fn pump_virtio_input() {
    let node = LockNode::new();
    pump_locked(&mut VIRTIO_INPUT.lock(&node));
}

#[cfg(dev_gpu)]
fn pump_locked(input: &mut VirtioInput) {
    let (width, height) = port::devdraw::live_screen_size();
    input.pump.set_screen(width, height);
    let [keyboard, tablet] = &mut input.devices;
    let result = input.pump.round(
        keyboard.as_mut().map(|device| &mut device.queues),
        tablet.as_mut().map(|device| &mut device.queues),
        &mut |sample| port::devdraw::push_mouse(sample.x, sample.y, sample.buttons, sample.mods),
    );
    if let Err(error) = result {
        iprintln!("virtio-input: poll failed: {error}");
    }
}

/// The keyboard's runes into `out`, after a pump round: what the console's
/// read path takes through its `drain_rx` hook once the serial ring is
/// empty.  Zero when there are none; devcons handles the blocking.
#[cfg(all(dev_gpu, dev_exec))]
pub fn virtio_input_read_cons(out: &mut [u8]) -> usize {
    let node = LockNode::new();
    let mut input = VIRTIO_INPUT.lock(&node);
    pump_locked(&mut input);
    input.pump.pop_utf8(out)
}

/// Whether CPU 0's tick should wake the console's readers: runes waiting,
/// an event the queues have not fetched yet, or the GPU's display event
/// (a reader of `#i` then finds the resize).
#[cfg(all(dev_gpu, dev_exec))]
pub fn virtio_input_pending() -> bool {
    let input_pending = {
        let node = LockNode::new();
        let input = VIRTIO_INPUT.lock(&node);
        input.pump.runes_pending()
            || input.devices.iter().flatten().any(|device| device.queues.pending())
    };
    input_pending || gpu_display_event_pending()
}

// ---------------------------------------------------------------------------
// The virtio-sound bind (VirtIO 1.2 §5.14) — the GPU bind's BAR/caps arc
// with four queues (control 0, event 1, TX 2, RX 3), the PCM control
// sequence and `#A`'s publish.
// ---------------------------------------------------------------------------

/// The monotonic nanosecond stamp `#A/audiostat` reports.
#[cfg(dev_audio)]
fn sound_now_ns() -> u64 {
    match crate::platform::q35::rtc::nsec_epoch() {
        Some(ns) => ns,
        None => crate::cpu::rdtsc(),
    }
}

#[cfg(dev_audio)]
fn bring_up_sound_queue_rings(
    common: &Regs,
    queue: u16,
) -> port::Result<(u64, u64, u64, u16, usize)> {
    let qsize = virtio::queue_size(common, queue);
    if qsize == 0 {
        return Err("virtio-sound: queue absent (queue_size 0)");
    }
    let desc_pa = alloc_ring_page()?;
    let avail_pa = alloc_ring_page()?;
    let used_pa = alloc_ring_page()?;
    let notify_off = usize::from(virtio::queue_notify_off(common, queue));
    Ok((desc_pa, avail_pa, used_pa, qsize, notify_off))
}

#[cfg(dev_audio)]
fn bring_up_sound_control(
    common: &Regs,
    caps: &virtio::Caps,
) -> port::Result<(drivers::virtio::SoundControlQueue<VolatileMem>, usize)> {
    let (desc_pa, avail_pa, used_pa, qsize, off) =
        bring_up_sound_queue_rings(common, virtio::VIRTIO_SND_QUEUE_CONTROL)?;
    let notify_off = off * caps.notify_off_multiplier as usize;
    if !notify_reachable(notify_off, caps.notify.length) {
        return Err("virtio-sound: control notify offset beyond the notify capability");
    }
    let req_pa = alloc_ring_page()?;
    let rsp_pa = alloc_ring_page()?;
    let queue = drivers::virtio::SoundControlQueue::new(
        VolatileMem { base: desc_pa as usize },
        VolatileMem { base: avail_pa as usize },
        VolatileMem { base: used_pa as usize },
        VolatileMem { base: req_pa as usize },
        req_pa,
        drivers::virtio::SOUND_CONTROL_BUF,
        VolatileMem { base: rsp_pa as usize },
        rsp_pa,
        drivers::virtio::SOUND_CONTROL_BUF,
        qsize,
    )?;
    virtio::set_queue_addresses(common, virtio::VIRTIO_SND_QUEUE_CONTROL, desc_pa, avail_pa, used_pa);
    virtio::enable_queue(common, virtio::VIRTIO_SND_QUEUE_CONTROL);
    Ok((queue, notify_off))
}

#[cfg(dev_audio)]
fn bring_up_sound_events(
    common: &Regs,
    caps: &virtio::Caps,
) -> port::Result<drivers::virtio::SoundEventQueue<VolatileMem>> {
    let (desc_pa, avail_pa, used_pa, qsize, off) =
        bring_up_sound_queue_rings(common, virtio::VIRTIO_SND_QUEUE_EVENT)?;
    let notify_off = off * caps.notify_off_multiplier as usize;
    if !notify_reachable(notify_off, caps.notify.length) {
        return Err("virtio-sound: event notify offset beyond the notify capability");
    }
    let nbuf = drivers::virtio::SOUND_EVENT_BUFFERS.min(qsize as usize);
    let mut buffers = alloc::vec::Vec::with_capacity(nbuf);
    for _ in 0..nbuf {
        let pa = alloc_ring_page()?;
        buffers.push((VolatileMem { base: pa as usize }, pa));
    }
    let queue = drivers::virtio::SoundEventQueue::new(
        VolatileMem { base: desc_pa as usize },
        VolatileMem { base: avail_pa as usize },
        VolatileMem { base: used_pa as usize },
        virtio::VIRTIO_SND_QUEUE_EVENT,
        notify_off,
        qsize,
        buffers,
    )?;
    virtio::set_queue_addresses(common, virtio::VIRTIO_SND_QUEUE_EVENT, desc_pa, avail_pa, used_pa);
    virtio::enable_queue(common, virtio::VIRTIO_SND_QUEUE_EVENT);
    Ok(queue)
}

#[cfg(dev_audio)]
fn bring_up_sound_pcm(
    common: &Regs,
    caps: &virtio::Caps,
    queue_index: u16,
    dir: virtio::Dir,
) -> port::Result<(drivers::virtio::SoundPcmQueue<VolatileMem>, usize)> {
    let (desc_pa, avail_pa, used_pa, qsize, off) =
        bring_up_sound_queue_rings(common, queue_index)?;
    let notify_off = off * caps.notify_off_multiplier as usize;
    if !notify_reachable(notify_off, caps.notify.length) {
        return Err("virtio-sound: PCM notify offset beyond the notify capability");
    }
    let nslots = drivers::virtio::SOUND_PCM_BUFFERS.min(qsize as usize / 3);
    if nslots == 0 {
        return Err("virtio-sound: PCM queue too small for a three-descriptor slot");
    }
    let mut slots = alloc::vec::Vec::with_capacity(nslots);
    for _ in 0..nslots {
        let xfer_pa = alloc_ring_page()?;
        let data_pa = alloc_ring_page()?;
        let status_pa = alloc_ring_page()?;
        slots.push(drivers::virtio::SoundPcmSlot {
            xfer: VolatileMem { base: xfer_pa as usize },
            xfer_pa,
            data: VolatileMem { base: data_pa as usize },
            data_pa,
            data_cap: drivers::virtio::SOUND_PCM_BUF,
            status: VolatileMem { base: status_pa as usize },
            status_pa,
        });
    }
    let queue = drivers::virtio::SoundPcmQueue::new(
        VolatileMem { base: desc_pa as usize },
        VolatileMem { base: avail_pa as usize },
        VolatileMem { base: used_pa as usize },
        queue_index,
        notify_off,
        dir,
        qsize,
        slots,
    )?;
    virtio::set_queue_addresses(common, queue_index, desc_pa, avail_pa, used_pa);
    virtio::enable_queue(common, queue_index);
    Ok((queue, notify_off))
}

/// Bind the walk's modern virtio-sound device.  Called from main9's
/// pre-sti window under cfg(dev_audio); every queue polls, so no vector
/// is armed.
#[cfg(dev_audio)]
pub fn bind_virtio_sound() {
    if let Err(msg) = bind_sound_inner() {
        println!("virtio-sound: bind failed: {msg}");
    }
}

#[cfg(dev_audio)]
fn bind_sound_inner() -> port::Result<()> {
    // SAFETY: the discovery cell's publish-once discipline (written once
    // by discover_and_print, earlier in this same boot context).
    let discovery = unsafe { &*DISCOVERY.get() };
    let Some(disc) = discovery.as_ref() else {
        println!("virtio-sound: no discovery — bind skipped");
        return Ok(());
    };
    let Some(s) = disc.audio else {
        println!("virtio-sound: no device in discovery — not bound");
        return Ok(());
    };
    let Some(acpi) = super::acpi_facts() else {
        return Err("no acpi facts for the bind");
    };
    let ioapic_base = acpi
        .madt
        .as_ref()
        .and_then(|m| m.ioapic)
        .map(|io| io.addr)
        .ok_or("no ioapic base for the mmio window")?;

    let ecam_cfg = EcamDev { base: s.ecam_base, bus: s.bus, dev: s.dev, fun: s.fun };
    let caps = virtio::Caps::parse(&ecam_cfg)?;
    let bar = caps.common.bar;
    for t in [caps.common, caps.notify, caps.isr] {
        if t.bar != bar {
            return Err("virtio: capabilities split across bars (unsupported)");
        }
    }
    let bar_off = PCI_OFF_BAR0 + 4 * bar;
    let Some((bar_size, orig)) = size_bar64(s.ecam_base, s.bus, s.dev, s.fun, bar_off) else {
        return Err("bar not a 64-bit memory BAR (device fault)");
    };
    if bar_size == 0 || bar_size > (16 << 20) {
        return Err("bar size implausible (device fault)");
    }
    let win = mmio_window(&disc.mcfg, ioapic_base);
    let Some((bar_pa, fw_assigned)) = bar_assignment(orig, bar_size, win, None) else {
        return Err("bar assignment outside the mmio window");
    };
    let cmd = ecam_read16(s.ecam_base, s.bus, s.dev, s.fun, PCI_OFF_COMMAND);
    if !fw_assigned {
        ecam_write16(s.ecam_base, s.bus, s.dev, s.fun, PCI_OFF_COMMAND, cmd & !PCI_COMMAND_MEMORY);
        ecam_write32(s.ecam_base, s.bus, s.dev, s.fun, bar_off, bar_pa as u32);
        ecam_write32(s.ecam_base, s.bus, s.dev, s.fun, bar_off + 4, (bar_pa >> 32) as u32);
    }
    ecam_write16(
        s.ecam_base,
        s.bus,
        s.dev,
        s.fun,
        PCI_OFF_COMMAND,
        cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER,
    );
    let rb = (u64::from(ecam_read32(s.ecam_base, s.bus, s.dev, s.fun, bar_off + 4)) << 32)
        | (u64::from(ecam_read32(s.ecam_base, s.bus, s.dev, s.fun, bar_off)) & !0xF);
    println!(
        "pci: audio bar{bar} pa {bar_pa:#x} size {bar_size:#x}{} readback {rb:#x}",
        if fw_assigned { " (firmware)" } else { " (kernel-assigned)" }
    );
    if rb != bar_pa {
        return Err("bar readback mismatch");
    }
    match above_alias(bar_pa, bar_size) {
        Ok(Some((pa, len))) => {
            let pages = crate::directmap::map_device(pa, len)
                .map_err(|_| "bar above the 4 GiB alias cannot be mapped")?;
            println!(
                "pci: audio bar{bar} {pa:#x}+{len:#x} above the 4 GiB alias: mapped ({pages} table pages)"
            );
        }
        Ok(None) => {}
        Err(why) => {
            println!("virtio-sound: bar{bar} at {bar_pa:#x}: {why}");
            return Err("bar above the 4 GiB alias is not whole pages");
        }
    }
    cap_extents_hold(&caps, bar_size)?;
    let device = caps.device.ok_or("virtio: no device config capability")?;
    println!(
        "pci: audio caps common@{:#x}+{:#x} notify@{:#x} isr@{:#x} device@{:#x}+{:#x} mult {}",
        caps.common.offset,
        caps.common.length,
        caps.notify.offset,
        caps.isr.offset,
        device.offset,
        device.length,
        caps.notify_off_multiplier
    );

    let common = Regs { base: bar_pa + u64::from(caps.common.offset) };
    let negotiated = virtio::negotiate_sound(&common)?;
    common.write32(virtio::CFG_DEVICE_FEATURE_SELECT, 0);
    let offered_lo = common.read32(virtio::CFG_DEVICE_FEATURE);
    common.write32(virtio::CFG_DEVICE_FEATURE_SELECT, 1);
    let offered_hi = common.read32(virtio::CFG_DEVICE_FEATURE);
    let offered = (u64::from(offered_hi) << 32) | u64::from(offered_lo);
    let neg = (u64::from(negotiated.hi) << 32) | u64::from(negotiated.lo);
    let devcfg = Regs { base: bar_pa + u64::from(device.offset) };
    let config = virtio::sound_read_config(&devcfg);
    println!(
        "virtio-sound: 1af4:{:04x} features offered {offered:#x} negotiated {neg:#x} streams {}",
        s.device, config.streams
    );
    if config.streams == 0 {
        return Err("virtio-sound: device offers no PCM stream");
    }

    let (control, control_notify_off) = bring_up_sound_control(&common, &caps)?;
    let events = bring_up_sound_events(&common, &caps)?;
    let (tx, _) = bring_up_sound_pcm(&common, &caps, virtio::VIRTIO_SND_QUEUE_TX, virtio::Dir::Tx)?;
    let (rx, _) = bring_up_sound_pcm(&common, &caps, virtio::VIRTIO_SND_QUEUE_RX, virtio::Dir::Rx)?;
    virtio::set_driver_ok(&common);

    let mut queues = drivers::virtio::SoundQueues::new(
        control,
        events,
        tx,
        rx,
        VolatileMem { base: (bar_pa + u64::from(caps.notify.offset)) as usize },
        control_notify_off,
        neg,
        config.streams,
    )?;
    queues.post_initial()?;
    match queues.configure(port::devaudio::PcmFormat::default()) {
        Ok(()) => println!("virtio-sound: PCM stream 0 configured 48000/2/16"),
        Err(msg) => println!("virtio-sound: PCM stream not configured: {msg}"),
    }
    let backend = drivers::virtio::VirtioSoundBackend::new(queues, sound_now_ns);
    port::devaudio::publish_live(alloc::boxed::Box::new(backend))?;
    println!("virtio-sound: live backend published (#A)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    // The storage decisions below are pinned in the idle build too, where
    // the module's own `virtio` import is not compiled in.
    use drivers::virtio;

    // Shared q35 INTx: qemu puts the NIC in slot 2 and a gate disk in slot
    // 6 — both GSI 22.  Whichever vector the IOAPIC arm leaves on GSI 22,
    // the dispatch must run both bound handlers so both ISR bytes are read.
    #[test]
    fn a_shared_virtio_vector_runs_both_handlers() {
        assert_eq!(virtio_irq_dispatch(Some(0x21), Some(0x22), 0x21), Some((true, true)));
        assert_eq!(virtio_irq_dispatch(Some(0x21), Some(0x22), 0x22), Some((true, true)));
        assert_eq!(virtio_irq_dispatch(Some(0x21), Some(0x22), 0x20), None);
        assert_eq!(virtio_irq_dispatch(Some(0x21), None, 0x21), Some((true, false)));
        assert_eq!(virtio_irq_dispatch(None, Some(0x22), 0x22), Some((false, true)));
        assert_eq!(virtio_irq_dispatch(None, None, 0x21), None);
    }

    // The swizzle fold, pinned against the standard rotation tables:
    // a device directly on the root bus at slot S raising INTA routes
    // to PIRQ (S+0)%4+4; behind one bridge the device's slot joins the
    // rotation first (the qemu pci_swizzle_map_irq_fn shape).
    #[test]
    fn root_route_matches_the_rotation_tables() {
        // Direct root-bus devices: slot 0 INTA -> PIRQ E (gsi 20),
        // slot 1 INTA -> PIRQ F (21), slot 3 INTA -> PIRQ H (23),
        // slot 4 INTA wraps to PIRQ E again.
        assert_eq!(root_route(0, 1, &[]), (0, 4));
        assert_eq!(root_route(1, 1, &[]), (1, 5));
        assert_eq!(root_route(3, 1, &[]), (3, 7));
        assert_eq!(root_route(4, 1, &[]), (4, 4));
        // The pin rotates too: slot 2 INTB -> PIRQ (2+1)%4+4 = G.
        assert_eq!(root_route(2, 2, &[]), (2, 7));

        // Behind one bridge at root slot 6, a device at secondary slot 3
        // raising INTA: the crossing swizzles intx to (3+0)%4 = 3, then
        // the root-bus fold gives PIRQ (6+3)%4+4 = 1+4 = F.
        assert_eq!(root_route(3, 1, &[6]), (6, 5));
        // The classic identity: slot 0 INTA behind a slot-0 bridge stays
        // INTA at PIRQ E.
        assert_eq!(root_route(0, 1, &[0]), (0, 4));
        // Two bridges (chain root-first [5, 9]: root port at slot 5,
        // inner bridge at slot 9): dev slot 1 INTB (intx 1) crosses the
        // inner bridge to (1+1)%4 = 2, the root port to (9+2)%4 = 3,
        // and the root fold lands on PIRQ (5+3)%4+4 = E.
        assert_eq!(root_route(1, 2, &[5, 9]), (5, 4));
    }

    // An out-of-range pin clamps into the table rather than indexing
    // out (a device reporting pin 0 or 5 must not panic the walk).
    #[test]
    fn root_route_clamps_bogus_pins() {
        assert_eq!(root_route(2, 0, &[]), root_route(2, 1, &[]));
        assert_eq!(root_route(2, 9, &[]), root_route(2, 4, &[]));
    }

    // The q35 MMIO window, derived from live config only: the gap
    // between the MCFG ECAM window's end and the MADT IOAPIC base —
    // both endpoints from parsed firmware tables, never a constant
    // (the live values: 0xb0000000 + the 256-bus 256 MiB span =
    // 0xc0000000, up to the IOAPIC at 0xfec00000).
    #[test]
    fn mmio_window_spans_ecam_end_to_ioapic() {
        let mcfg = McfgEntry { base: 0xb000_0000, seg: 0, start_bus: 0, end_bus: 255 };
        assert_eq!(mmio_window(&mcfg, 0xFEC0_0000), Some((0xC000_0000, 0xFEC0_0000)));
        // A moved ECAM window moves the BAR window with it — the same
        // data-following the perturbation gate proves for discovery.
        let moved = McfgEntry { base: 0xe000_0000, seg: 0, start_bus: 0, end_bus: 255 };
        assert_eq!(mmio_window(&moved, 0xFEC0_0000), Some((0xF000_0000, 0xFEC0_0000)));
        // A narrow bus range shrinks the span to its actual size.
        let narrow = McfgEntry { base: 0xb000_0000, seg: 0, start_bus: 0, end_bus: 0 };
        assert_eq!(mmio_window(&narrow, 0xFEC0_0000), Some((0xB010_0000, 0xFEC0_0000)));
        // No room between the ECAM window's end and the IOAPIC: None —
        // a loud bind failure, never a silent overlap.
        let tight = McfgEntry { base: 0xFE00_0000, seg: 0, start_bus: 0, end_bus: 255 };
        assert_eq!(mmio_window(&tight, 0xFEC0_0000), None);
    }

    // The BAR assignment decision: a firmware-assigned (nonzero,
    // identity-mappable) address is kept verbatim (SeaBIOS already ran
    // PCI resource allocation on this channel — rewriting its choice
    // could collide with another device's); an unassigned or unmappable
    // BAR falls back to the derived window's base; a size that fits
    // nowhere is a loud None.
    #[test]
    fn bar_assignment_keeps_firmware_and_falls_back_to_the_window() {
        let win = Some((0xC000_0000, 0xFEC0_0000));
        // firmware assignments kept (the flags nibble masked off)
        assert_eq!(bar_assignment(0xFD00_0000 | 0x4, 0x4000, win, None), Some((0xFD00_0000, true)));
        assert_eq!(bar_assignment(0xC000_0000, 0x4000, win, None), Some((0xC000_0000, true)));
        // unassigned (zero BAR) -> the window base, kernel-assigned
        assert_eq!(bar_assignment(0x0, 0x4000, win, None), Some((0xC000_0000, false)));
        // a firmware address beyond the kernel's map (127 TiB) -> the window
        assert_eq!(
            bar_assignment(0xFFF0_0000_0000_0000 | 0x4, 0x4000, win, None),
            Some((0xC000_0000, false))
        );
        // a size that fits neither branch -> None (the loud bind error)
        assert_eq!(bar_assignment(0x0, 0x1000_0000, Some((0xF000_0000, 0xFEC0_0000)), None), None);
        // No window at all (an ECAM window above the alias leaves none
        // below): a firmware BAR still binds, an unassigned one cannot.
        assert_eq!(bar_assignment(0xFD00_0000, 0x4000, None, None), Some((0xFD00_0000, true)));
        assert_eq!(bar_assignment(0x0, 0x4000, None, None), None);
    }

    // A BAR firmware placed above the alias is kept where it is — the
    // bind maps it — wherever the kernel's map reaches; the token's
    // address comes first, and only when the BAR can take it.
    #[test]
    fn a_firmware_bar_above_the_alias_is_kept_and_the_token_places_the_bar() {
        let win = Some((0xC000_0000, 0xFEC0_0000));
        for fw in [0x1_8000_0000u64, 0x10_0000_0000, 0x40_0000_0000] {
            assert_eq!(bar_assignment(fw | 0x4, 0x4000, win, None), Some((fw, true)), "{fw:#x}");
        }
        // 0x10_0000_0000 + 0x4000 is inside the map's reach; the last
        // 4 KiB page is DIRECT_LIMIT - 0x1000.
        let top = crate::directmap::DIRECT_LIMIT - 0x4000;
        assert_eq!(bar_assignment(top, 0x4000, win, None), Some((top, true)));
        assert_eq!(bar_assignment(0, 0x4000, win, Some(top)), Some((top, false)));
        // Beyond the reach, not aligned to the BAR's size, or zero: the
        // token is refused whole — never a silent fallback.
        assert_eq!(bar_assignment(0xFD00_0000, 0x4000, win, Some(crate::directmap::DIRECT_LIMIT)), None);
        assert_eq!(bar_assignment(0xFD00_0000, 0x4000, win, Some(0x1_8000_1000)), None);
        assert_eq!(bar_assignment(0, 0, win, Some(0)), None);
    }

    #[test]
    fn the_nicbar_token_is_a_number_in_decimal_or_hexadecimal() {
        assert_eq!(nic_bar_token(b""), Ok(None));
        assert_eq!(nic_bar_token(b"faulttrace palloc_max_frames=16"), Ok(None));
        assert_eq!(nic_bar_token(b"nicbar=0x180000000"), Ok(Some(0x1_8000_0000)));
        assert_eq!(nic_bar_token(b"nicbar=0X180000000"), Ok(Some(0x1_8000_0000)));
        assert_eq!(nic_bar_token(b"a=1 nicbar=6442450944 b=2"), Ok(Some(0x1_8000_0000)));
        assert_eq!(nic_bar_token(b"nicbar=0"), Ok(Some(0)));
        assert_eq!(nic_bar_token(b"nicbar="), Err("nicbar= has no digits"));
        assert_eq!(nic_bar_token(b"nicbar=0x"), Err("nicbar= has no digits"));
        assert_eq!(nic_bar_token(b"nicbar=abc"), Err("nicbar= is not a number"));
        assert_eq!(nic_bar_token(b"nicbar=99999999999999999999"), Err("nicbar= is not a number"));
    }

    // 13-01: the disks' token, the NIC's shape with its own key and its
    // own words — and neither token reading the other.
    #[test]
    fn the_disks_bar_token_is_the_nics_shape_under_its_own_key() {
        assert_eq!(blk_bar_token(b""), Ok(None));
        assert_eq!(blk_bar_token(b"nicbar=0x180000000 palloc_high_first=1"), Ok(None));
        assert_eq!(blk_bar_token(b"blkbar=0x180000000"), Ok(Some(0x1_8000_0000)));
        assert_eq!(blk_bar_token(b"blkbar=0X180000000"), Ok(Some(0x1_8000_0000)));
        assert_eq!(blk_bar_token(b"a=1 blkbar=6442450944 b=2"), Ok(Some(0x1_8000_0000)));
        assert_eq!(blk_bar_token(b"blkbar="), Err("blkbar= has no digits"));
        assert_eq!(blk_bar_token(b"blkbar=0x"), Err("blkbar= has no digits"));
        assert_eq!(blk_bar_token(b"blkbar=abc"), Err("blkbar= is not a number"));
        assert_eq!(
            nic_bar_token(b"blkbar=abc"),
            Ok(None),
            "the NIC's token does not read the disks'"
        );
        assert_eq!(blk_bar_token(b"nicbar=abc"), Ok(None), "nor the disks' the NIC's");
    }

    // The token's address is the FIRST disk's; each next disk of the walk
    // takes a BAR's size on, and a walk that runs past a u64 is refused
    // (None), never wrapped.
    #[test]
    fn the_disks_bars_follow_the_token_a_bar_size_apart() {
        const K16: u64 = 0x4000;
        assert_eq!(blk_bar_at(0x1_8000_0000, 0, K16), Some(0x1_8000_0000));
        assert_eq!(blk_bar_at(0x1_8000_0000, 1, K16), Some(0x1_8000_4000));
        assert_eq!(blk_bar_at(0x1_8000_0000, 3, K16), Some(0x1_8000_C000));
        assert_eq!(blk_bar_at(0x1_8000_0000, 2, 1 << 20), Some(0x1_8020_0000));
        assert_eq!(blk_bar_at(u64::MAX, 0, K16), Some(u64::MAX));
        assert_eq!(blk_bar_at(u64::MAX - 0x3FFF, 1, K16), None, "one BAR past the top");
        assert_eq!(blk_bar_at(0x1_8000_0000, u64::MAX, K16), None, "a walk past a u64 of steps");
    }

    // The part of a device range the alias does not reach: none below
    // the fourth gibibyte, the whole of it above, and the tail of one
    // that straddles — always whole 4 KiB pages, or refused.
    #[test]
    fn the_part_of_a_range_above_the_alias_is_whole_pages() {
        let gib = 1 << 30;
        assert_eq!(above_alias(0xB000_0000, 256 << 20), Ok(None));
        assert_eq!(above_alias(0, 4 * gib), Ok(None));
        assert_eq!(above_alias(8 * gib, 256 << 20), Ok(Some((8 * gib, 256 << 20))));
        assert_eq!(above_alias(0x1_8000_1000, 0x4000), Ok(Some((0x1_8000_1000, 0x4000))));
        // Straddling: only the tail, from the alias's end.
        assert_eq!(above_alias(3 * gib + (1 << 20), 2 * gib), Ok(Some((4 * gib, gib + (1 << 20)))));
        // Not whole pages, or wrapping.
        assert!(above_alias(8 * gib + 1, 0x4000).is_err());
        assert!(above_alias(8 * gib, 0x4001).is_err());
        assert!(above_alias(u64::MAX - 0xfff, 0x4000).is_err());
    }

    // ------------------------------------------------------------------
    // 17-04: the cap-walk admission holes (WR-01/WR-02/WR-03)
    // ------------------------------------------------------------------

    // The live q35 virtio-net cap shape, mirrored from caps_fixture and
    // the live bind print: a 0x4000 BAR4 carrying common@0x0+0x1000,
    // isr@0x1000, device@0x2000, notify@0x3000+0x1000 (qemu sizes the
    // modern BAR pow2ceil(notify.offset + notify.size) with
    // notify.size = notify_off_multiplier * VIRTIO_QUEUE_MAX =
    // 4 * 1024 = 0x1000 — the notify cap ends EXACTLY at the bar
    // boundary; see cap_extents_admit_the_live_q35_shape).
    fn live_caps() -> drivers::virtio::Caps {
        let t = |offset: u32, length: u32| drivers::virtio::CapTriple { bar: 4, offset, length };
        drivers::virtio::Caps {
            common: t(0x0000, 0x1000),
            notify: t(0x3000, 0x1000),
            isr: t(0x1000, 0x1000),
            device: Some(t(0x2000, 0x1000)),
            notify_off_multiplier: 4,
            shared_memory: None,
        }
    }

    // The live shape binds — the guard against over-tightening the end
    // edge: qemu's notify cap ends exactly AT the bar boundary
    // (0x3000 + 0x1000 == 0x4000), which is legal (its last byte,
    // 0x3FFF, is inside the BAR).  A >=-style end edge would reject the
    // real device and redden every net gate — the edge was re-derived
    // against the live caps per the plan's own over-rejection
    // fails_when.
    #[test]
    fn cap_extents_admit_the_live_q35_shape() {
        check_cap_extents(&live_caps(), 0x4000).expect("the live cap layout binds");
    }

    // WR-01: a zero-length extent is an empty region — the first
    // register touch faults instead of binding.  The exact hole shape
    // (offset == bar_size, length == 0) previously passed the `>` check.
    #[test]
    fn cap_extents_reject_zero_length_caps() {
        let mut caps = live_caps();
        caps.common.length = 0; // at offset 0, inside the bar
        assert_eq!(
            check_cap_extents(&caps, 0x4000).unwrap_err(),
            "virtio: zero-length capability extent (device fault)"
        );
        let mut caps = live_caps();
        caps.isr = drivers::virtio::CapTriple { bar: 4, offset: 0x4000, length: 0 };
        let err = check_cap_extents(&caps, 0x4000).unwrap_err();
        assert!(err.contains("zero-length"), "the error names the empty extent: {err}");
    }

    // The end edge: an extent hanging past the BAR's last byte is a
    // device fault (the pre-existing check, pinned), and the u64-widened
    // sum means a u32-wrapped offset+length pair can never be admitted.
    #[test]
    fn cap_extents_reject_extents_past_the_bar_end() {
        let mut caps = live_caps();
        caps.device = Some(drivers::virtio::CapTriple { bar: 4, offset: 0x3ff0, length: 0x1000 });
        let err = check_cap_extents(&caps, 0x4000).unwrap_err();
        assert!(err.contains("beyond the bar"), "the error names the overrun: {err}");
        // offset + length would wrap as u32 (0xffff_ffff + 0xffff_ffff):
        // widened, the sum is ~8.6e9 and must be rejected, never wrapped
        // into admission.
        let mut caps = live_caps();
        caps.notify = drivers::virtio::CapTriple { bar: 4, offset: u32::MAX, length: u32::MAX };
        let err = check_cap_extents(&caps, 0x4000).unwrap_err();
        assert!(err.contains("beyond the bar"), "no 32-bit wrap admits an OOB cap: {err}");
    }

    // WR-01's minimum extents: the common cap must cover the register
    // block (0x40 — CFG_QUEUE_DEVICE at 0x30 + its u64, rounded); WR-02:
    // the device config must cover the MAC (0..5) AND the link-status
    // le16 at +6..8 the IRQ handler reads on the config-change
    // interrupt — 6 and 7 used to pass the `< 6` check.
    #[test]
    fn cap_extents_reject_undersized_common_and_device_configs() {
        let mut caps = live_caps();
        caps.common.length = 0x3f; // just under the register block
        let err = check_cap_extents(&caps, 0x4000).unwrap_err();
        assert!(err.contains("register block"), "the error names the common minimum: {err}");
        caps.common.length = 0x40; // the minimum itself is legal
        check_cap_extents(&caps, 0x4000).expect("a 0x40 common cap binds");

        for len in [6u32, 7] {
            caps.device = Some(drivers::virtio::CapTriple { bar: 4, offset: 0x2000, length: len });
            let err = check_cap_extents(&caps, 0x4000).unwrap_err();
            assert!(
                err.contains("MAC + link status"),
                "length {len} admits a config the handler over-reads: {err}"
            );
        }
        caps.device = Some(drivers::virtio::CapTriple { bar: 4, offset: 0x2000, length: 8 });
        check_cap_extents(&caps, 0x4000).expect("an 8-byte device config binds");
    }

    #[test]
    fn gpu_event_regs_lock_rank_is_irq_safe_above_heap_alloc() {
        // `virtio_input_pending` -> `gpu_display_event_pending` runs from
        // CPU 0's timer IRQ handler, so `GPU_EVENT_REGS` must sit in the
        // IRQ-rank band above process/heap locks rather than `DevTop`.
        assert!(super::GPU_EVENT_LOCK_RANK > port::smp::LockRank::HeapAlloc);
    }

    // WR-03(b): the derived window base must be naturally aligned to the
    // BAR size — a base the device's decoded mask cannot address is a
    // loud None, never a silent dead zone.  The window END check stays
    // (a size that runs past win.1 is still None), and a zero size can
    // never divide (checked_rem, not %).
    #[test]
    fn bar_assignment_rejects_naturally_misaligned_window_bases() {
        // window base 0xC000_1000 against a 0x4000 BAR: fits the window
        // END but is not 0x4000-aligned — the device decodes only
        // 0x4000-aligned addresses inside its BAR.
        assert_eq!(bar_assignment(0x0, 0x4000, Some((0xC000_1000, 0xFEC0_0000)), None), None);
        // aligned base still assigned (kernel-assigned arm)
        assert_eq!(
            bar_assignment(0x0, 0x4000, Some((0xC000_0000, 0xFEC0_0000)), None),
            Some((0xC000_0000, false))
        );
        // size 0: no modulo, a loud None — never a divide-by-zero panic
        assert_eq!(bar_assignment(0x0, 0, Some((0xC000_0000, 0xFEC0_0000)), None), None);
    }

    // WR-03(a): only a 64-bit MEMORY BAR's type nibble may be trusted
    // for the all-ones sizing probe — the live device presents 0b10<<1
    // (bit 0 clear, 64-bit), everything else (I/O bit set, 32-bit, or
    // the reserved/expansable ROM types) makes the high-dword write
    // garbage.
    #[test]
    fn only_64bit_memory_nibbles_are_sizing_trusted() {
        // The type field is bits 2:1 (0b10 = 64-bit) with bit 0 the
        // memory/I/O flag — the live device presents nibble 0b100.
        assert!(is_64bit_mem_bar_nibble(0b100), "the live 64-bit memory nibble");
        assert!(!is_64bit_mem_bar_nibble(0b000), "32-bit memory");
        assert!(!is_64bit_mem_bar_nibble(0b110), "reserved below-ROM type");
        assert!(!is_64bit_mem_bar_nibble(0b101), "I/O BAR (bit 0 set)");
        assert!(!is_64bit_mem_bar_nibble(0), "unprogrammed BAR");
    }

    // WR-01's notify minimum: queue_notify_off × multiplier must address
    // a u16 inside the notify cap's declared length (the live shape:
    // mult 4, queue 0/1 notify_off 0/4 against a 0x1000 cap).
    #[test]
    fn notify_offsets_must_reach_inside_the_notify_cap() {
        assert!(notify_reachable(0, 0x1000), "the live queue-0 shape");
        assert!(notify_reachable(4, 0x1000), "the live queue-1 shape");
        assert!(notify_reachable(0xFFE, 0x1000), "the last u16 that fits");
        assert!(!notify_reachable(0x1000, 0x1000), "a u16 write past the cap end");
        assert!(!notify_reachable(0xFFF, 0x1000), "a straddling write");
    }

    // ------------------------------------------------------------------
    // 13-01 (STOR-14): the storage bind's pure decisions
    // ------------------------------------------------------------------

    // The two ids the walk takes for a disk — the transitional 0x1001 and
    // the modern-only 0x1042, both through the modern BARs — and nothing
    // else: the NIC's ids are the NIC's, and the family's other members
    // (0x1040 + n) are not disks.
    #[test]
    fn a_disk_is_the_transitional_or_the_modern_virtio_blk_id() {
        assert!(is_blk_device(0x1001), "virtio-blk-pci");
        assert!(is_blk_device(0x1042), "virtio-blk-pci-non-transitional");
        for other in [0x1000u32, 0x1041, 0x1040, 0x1043, 0x1045, 0x1002, 0x1050, 0] {
            assert!(!is_blk_device(other), "{other:#06x} is not a disk");
        }
    }

    // The cache decision (§5.2.6.3): CONFIG_WCE taken is write-through (the
    // driver clears the byte); FLUSH alone is a flush after every write;
    // neither is a disk this kernel refuses to promise.
    #[test]
    fn a_disk_with_config_wce_is_write_through_with_flush_alone_it_flushes_and_with_neither_it_is_refused()
     {
        let wce = drivers::virtio::FeatureMask {
            lo: (1 << virtio::VIRTIO_BLK_F_CONFIG_WCE) | (1 << virtio::VIRTIO_BLK_F_FLUSH),
            hi: 1,
        };
        assert_eq!(blk_cache_policy(&wce), Ok(false));
        let flush = drivers::virtio::FeatureMask { lo: 1 << virtio::VIRTIO_BLK_F_FLUSH, hi: 1 };
        assert_eq!(blk_cache_policy(&flush), Ok(true));
        let bare = drivers::virtio::FeatureMask {
            lo: (1 << virtio::VIRTIO_BLK_F_RO) | (1 << virtio::VIRTIO_BLK_F_SIZE_MAX),
            hi: 1,
        };
        let err = blk_cache_policy(&bare).unwrap_err();
        assert!(err.contains("neither CONFIG_WCE nor FLUSH"), "{err}");
    }

    // The explicit-barrier capability follows the negotiated bits and the
    // read-back write-back byte, never a write's return: only a cleared
    // CONFIG_WCE is WriteThrough; FLUSH alone (or an uncleared cache with
    // FLUSH) is Flush; an unknown cache without FLUSH is Unsupported.
    #[test]
    fn blk_durability_requires_cleared_wce_for_write_through_and_flush_for_the_rest() {
        use port::devsd::SdDurability;
        let wce = drivers::virtio::FeatureMask {
            lo: (1 << virtio::VIRTIO_BLK_F_CONFIG_WCE) | (1 << virtio::VIRTIO_BLK_F_FLUSH),
            hi: 1,
        };
        assert_eq!(blk_durability_policy(&wce, Some(0)), SdDurability::WriteThrough);
        assert_eq!(blk_durability_policy(&wce, Some(1)), SdDurability::Flush);
        assert_eq!(blk_durability_policy(&wce, None), SdDurability::Flush);
        let flush = drivers::virtio::FeatureMask { lo: 1 << virtio::VIRTIO_BLK_F_FLUSH, hi: 1 };
        assert_eq!(blk_durability_policy(&flush, None), SdDurability::Flush);
        let bare = drivers::virtio::FeatureMask {
            lo: (1 << virtio::VIRTIO_BLK_F_RO) | (1 << virtio::VIRTIO_BLK_F_SIZE_MAX),
            hi: 1,
        };
        assert_eq!(blk_durability_policy(&bare, None), SdDurability::Unsupported);
        assert_eq!(blk_durability_policy(&bare, Some(0)), SdDurability::Unsupported);
    }

    // The disk's cap extents: the live shape binds with the capacity
    // reachable (8) and with the write-back byte reachable (33); a device
    // configuration that stops short of what the bind reads is a device
    // fault, as are the NIC's zero-length and overrun cases.
    #[test]
    fn blk_cap_extents_admit_the_live_shape_and_refuse_a_short_device_configuration() {
        check_blk_cap_extents(&live_caps(), 0x4000, 8).expect("the live cap layout binds");
        check_blk_cap_extents(&live_caps(), 0x4000, 33)
            .expect("…with the write-back byte in reach");
        let mut caps = live_caps();
        caps.device = Some(drivers::virtio::CapTriple { bar: 4, offset: 0x2000, length: 8 });
        check_blk_cap_extents(&caps, 0x4000, 8)
            .expect("a capacity-only configuration binds for the capacity");
        let err = check_blk_cap_extents(&caps, 0x4000, 33).unwrap_err();
        assert!(err.contains("too small"), "the error names the short configuration: {err}");
        caps.device = None;
        assert_eq!(
            check_blk_cap_extents(&caps, 0x4000, 8).unwrap_err(),
            "virtio: no device config capability"
        );
        let mut caps = live_caps();
        caps.isr = drivers::virtio::CapTriple { bar: 4, offset: 0x4000, length: 0 };
        assert_eq!(
            check_blk_cap_extents(&caps, 0x4000, 8).unwrap_err(),
            "virtio: zero-length capability extent (device fault)"
        );
        let mut caps = live_caps();
        caps.device = Some(drivers::virtio::CapTriple { bar: 4, offset: 0x3ff0, length: 0x1000 });
        assert!(check_blk_cap_extents(&caps, 0x4000, 8).unwrap_err().contains("beyond the bar"));
        let mut caps = live_caps();
        caps.common.length = 0x3f;
        assert!(check_blk_cap_extents(&caps, 0x4000, 8).unwrap_err().contains("register block"));
    }
}

#[cfg(test)]
mod gpu_scanout_tests {
    use super::{flush_desktop_scanout_frame, scanout_present_packets};
    use alloc::vec;
    use alloc::vec::Vec;
    use port::devdraw::{Framebuffer2D, Rect};
    use port::devgpu::{
        decode_resource_flush, decode_transfer_to_host_2d, GpuRect, ScanoutFrame,
    };

    fn pattern_fb(width: u32, height: u32, seed: u32) -> Framebuffer2D {
        let mut fb = Framebuffer2D::new(width, height, 0);
        for y in 0..height {
            for x in 0..width {
                let r = (x * 31 + y * 17 + seed) & 0xFF;
                let g = (x * 13 + y * 29 + seed * 3) & 0xFF;
                let b = (x * 7 + y * 11 + seed * 5) & 0xFF;
                fb.put_pixel(x as i32, y as i32, (r << 24) | (g << 16) | (b << 8) | 0xFF);
            }
        }
        fb
    }

    fn expected_row(fb: &Framebuffer2D, y: u32, width: u32) -> Vec<u8> {
        let mut row = Vec::new();
        for x in 0..width {
            let pixel = fb.pixel(x as i32, y as i32).expect("pixel");
            row.extend_from_slice(&pixel.rotate_right(8).to_le_bytes());
        }
        row
    }

    fn run_flush(
        width: u32,
        height: u32,
        fb: &Framebuffer2D,
        dirty: Option<Rect>,
    ) -> (Vec<u8>, Option<ScanoutFrame>, Vec<(usize, Vec<u8>)>) {
        let len = width as usize * height as usize * 4;
        let mut backing = vec![0xA5u8; len];
        let mut writes = Vec::new();
        let frame = flush_desktop_scanout_frame(width, height, len, fb, dirty, |offset, row| {
            writes.push((offset, row.to_vec()));
            backing[offset..offset + row.len()].copy_from_slice(row);
        })
        .expect("flush");
        (backing, frame, writes)
    }

    #[test]
    fn dirty_hints_never_narrow_q35_scanout() {
        let fb = pattern_fb(8, 4, 5);
        let hints = [
            None,
            Some(Rect::from_coords(0, 0, 1, 1)),
            Some(Rect::from_coords(7, 3, 8, 4)),
            Some(Rect::from_coords(0, 0, 4, 4)),
            Some(Rect::from_coords(4, 0, 8, 4)),
            Some(Rect::from_coords(3, 2, 3, 2)),
            Some(Rect::from_coords(-10, -10, -1, -1)),
            Some(Rect::from_coords(99, 99, 150, 150)),
        ];
        let baseline = run_flush(8, 4, &fb, None);
        let baseline_frame = baseline.1.as_ref().expect("frame");
        assert_eq!(baseline_frame.rect, GpuRect::new(0, 0, 8, 4));
        assert_eq!(baseline_frame.bytes, 0..128);
        for y in 0..4u32 {
            let at = y as usize * 32;
            assert_eq!(&baseline.0[at..at + 32], &expected_row(&fb, y, 8)[..]);
        }
        for hint in hints {
            let run = run_flush(8, 4, &fb, hint);
            assert_eq!(run.0, baseline.0, "q35 hint {hint:?} changed pixels");
            assert_eq!(run.1, baseline.1, "q35 hint {hint:?} changed frame");
            assert_eq!(run.2, baseline.2, "q35 hint {hint:?} changed writes");
            assert!(run.0.iter().all(|&b| b != 0xA5), "q35 hint {hint:?} left sentinels");
        }
    }

    #[test]
    fn stride_padding_conversion_and_presented_packets_cover_the_full_frame() {
        let mut fb = pattern_fb(4, 2, 7);
        fb.put_pixel(0, 0, 0x1122_33FF);
        let (backing, frame, writes) =
            run_flush(6, 3, &fb, Some(Rect::from_coords(1, 0, 2, 1)));
        let frame = frame.expect("frame");
        assert_eq!(frame.rect, GpuRect::new(0, 0, 4, 2));
        assert_eq!(frame.bytes, 0..40);
        assert_eq!(writes.len(), 2);
        assert_eq!(writes[0], (0, expected_row(&fb, 0, 4)));
        assert_eq!(writes[1], (24, expected_row(&fb, 1, 4)));
        assert_eq!(&backing[..4], &[0x33, 0x22, 0x11, 0xFF]);
        assert_eq!(&backing[16..24], &[0xA5; 8]);
        assert_eq!(&backing[40..48], &[0xA5; 8]);
        assert_eq!(&backing[48..], &[0xA5; 24]);

        let (transfer, flush) = scanout_present_packets(3, frame.rect, &frame.bytes);
        let (_, offset, resource, rect) =
            decode_transfer_to_host_2d(&transfer).expect("transfer");
        assert_eq!(offset, frame.bytes.start as u64);
        assert_eq!(resource, 3);
        assert_eq!(rect, GpuRect::new(0, 0, 4, 2));
        let (_, flush_resource, flush_rect) = decode_resource_flush(&flush).expect("flush");
        assert_eq!(flush_resource, 3);
        assert_eq!(flush_rect, GpuRect::new(0, 0, 4, 2));
    }

    #[test]
    fn size_mismatches_zero_frames_and_bad_backing_are_safe() {
        let small = pattern_fb(3, 2, 1);
        let (backing, frame, _) = run_flush(5, 4, &small, None);
        assert_eq!(frame.expect("clipped").rect, GpuRect::new(0, 0, 3, 2));
        let mut expected = vec![0xA5u8; 5 * 4 * 4];
        expected[0..12].copy_from_slice(&expected_row(&small, 0, 3));
        expected[20..32].copy_from_slice(&expected_row(&small, 1, 3));
        assert_eq!(backing, expected);

        let large = pattern_fb(7, 5, 2);
        let (backing, frame, _) = run_flush(4, 3, &large, None);
        let frame = frame.expect("clipped");
        assert_eq!(frame.rect, GpuRect::new(0, 0, 4, 3));
        assert_eq!(frame.bytes, 0..48);
        for y in 0..3u32 {
            let at = y as usize * 16;
            assert_eq!(&backing[at..at + 16], &expected_row(&large, y, 4)[..]);
        }

        let zero_w = Framebuffer2D::new(0, 5, 0xFFFF_FFFF);
        assert_eq!(run_flush(4, 3, &zero_w, None).1, None);
        let zero_h = Framebuffer2D::new(5, 0, 0xFFFF_FFFF);
        assert_eq!(run_flush(4, 3, &zero_h, None).1, None);
        let mut writes = 0usize;
        let err = flush_desktop_scanout_frame(4, 3, 47, &large, None, |_, _| writes += 1)
            .unwrap_err();
        assert_eq!(err, "devgpu: the row is outside the scanout");
        assert_eq!(writes, 0);
    }

    #[test]
    fn resize_then_complete_frame_on_the_new_mode() {
        let old_fb = pattern_fb(4, 2, 4);
        let (_, old_frame, _) =
            run_flush(4, 2, &old_fb, Some(Rect::from_coords(0, 0, 1, 1)));
        assert_eq!(old_frame.expect("old").rect, GpuRect::new(0, 0, 4, 2));

        let new_fb = pattern_fb(6, 3, 8);
        let (backing, new_frame, _) =
            run_flush(6, 3, &new_fb, Some(Rect::from_coords(5, 2, 6, 3)));
        let frame = new_frame.expect("new");
        assert_eq!(frame.rect, GpuRect::new(0, 0, 6, 3));
        assert_eq!(frame.bytes, 0..72);
        for y in 0..3u32 {
            let at = y as usize * 24;
            assert_eq!(&backing[at..at + 24], &expected_row(&new_fb, y, 6)[..]);
        }
        let (transfer, _) = scanout_present_packets(5, frame.rect, &frame.bytes);
        let (_, offset, resource, rect) = decode_transfer_to_host_2d(&transfer).unwrap();
        assert_eq!((offset, resource, rect), (0, 5, GpuRect::new(0, 0, 6, 3)));
    }
}
