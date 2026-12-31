//! DTB-driven PCI/ECAM discovery for qemu's virt machine (NETDRV-01)
//! plus the virtio-net device bring-up and IRQ handler (07-06,
//! NETDRV-02's boot half), and the virtio-blk disks' (plan 13-01,
//! STOR-14).
//!
//! Everything here is data, never constants: the ECAM window's base/size
//! come from the pci node's translated `reg`, the device is found by a
//! bus-0 config-space walk, the interrupt route is decoded from the
//! pci node's `interrupt-map` via the port::fdt helpers, and the BAR4
//! assignment window comes from the pci node's `ranges`.  Absence or
//! malformation of any piece is a loud named print and no bind — there is
//! deliberately NO hardcoded-window fallback (timer.rs's documented-
//! fallback idiom does not apply here: the moved-window perturbation
//! gate's teeth depend on a hardcoded driver failing LOUDLY).

use port::fdt::DeviceTree;
use port::mem::{PhysAddr, PhysRange};

use crate::deviceutil::map_device_register;
use crate::io::read_reg;
use crate::vm;

#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
use crate::io;
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
use crate::pagealloc;
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
use crate::param::KZERO;
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
use crate::vm::{Entry, RootPageTableType, VaMapping};
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
use core::cell::SyncUnsafeCell;
#[cfg(any(dev_ether, dev_sd, dev_gpu))]
use port::mcslock::{IrqSpinLock, LockNode};
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
use port::mem::{PAGE_SIZE_4K, VirtRange};
#[cfg(any(dev_ether, dev_sd, dev_gpu))]
use port::smp::LockRank;
#[cfg(dev_sd)]
use drivers::virtio::BlkQueue;
#[cfg(dev_gpu)]
use drivers::virtio::GpuDma;
#[cfg(dev_ether)]
use drivers::virtio::Ring;
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
use drivers::virtio::{self, CommonCfg, PciCfg, RingMem};

#[cfg(any(dev_ether, dev_sd, dev_gpu))]
use port::iprintln;
#[cfg(not(test))]
use port::println;

/// virtio's PCI vendor ID.
const VIRTIO_VENDOR: u32 = 0x1AF4;
/// The modern (non-transitional) virtio-net device ID (0x1040 + 1).
const VIRTIO_NET_MODERN: u32 = 0x1041;
/// The legacy transitional virtio-net device ID — rejected loudly (D-03).
const VIRTIO_NET_TRANSITIONAL: u32 = 0x1000;
/// The transitional virtio-blk device ID (1af4:1001) and the modern,
/// non-transitional one (1af4:1042), the 0x1040 + n family's second
/// member.  Both present the modern BARs, and the storage bind takes both
/// through them — the first default of plan 13-01.  The NIC's D-03
/// refusal is the NIC's.
const VIRTIO_BLK_TRANSITIONAL: u32 = 0x1001;
const VIRTIO_BLK_MODERN: u32 = 0x1042;
/// The transitional virtio-gpu device ID (refused: legacy port I/O) and
/// the modern one this kernel binds.
const VIRTIO_GPU_TRANSITIONAL: u32 = 0x1010;
const VIRTIO_GPU_MODERN: u32 = 0x1050;
/// The transitional virtio-console device ID (refused: legacy port I/O)
/// and the modern one this kernel binds.
const VIRTIO_CONSOLE_TRANSITIONAL: u32 = 0x1003;
const VIRTIO_CONSOLE_MODERN: u32 = 0x1043;
/// The transitional virtio-sound device ID (refused: legacy port I/O) and
/// the modern one this kernel binds (VirtIO 1.2 §5.14).
const VIRTIO_SOUND_TRANSITIONAL: u32 = 0x1005;
const VIRTIO_SOUND_MODERN: u32 = 0x1059;
const VIRTIO_INPUT_TRANSITIONAL: u32 = 0x1012;
const VIRTIO_INPUT_MODERN: u32 = 0x1052;
#[cfg(dev_gpu)]
const MAX_INPUT_DEVICES: usize = 2;
/// INTA, the pin the standard boot's NIC raises.
const INTA: u8 = 1;

/// PCI class code bytes for NVMe Express: class 01h (mass storage),
/// subclass 08h (non-volatile memory), programming interface 02h (NVMe).
const PCI_CLASS_STORAGE: u32 = 0x01;
const PCI_CLASS_STORAGE_NVME: u32 = 0x08;
const PCI_PROGIF_NVME: u32 = 0x02;

/// Whether a function's config dword at 0x08 (revision in bits 7:0,
/// programming interface 15:8, subclass 23:16, base class 31:24) is an
/// NVMe Express controller.  Pure: pinned beside the walk.
fn is_nvme_class(class_rev: u32) -> bool {
    (class_rev >> 24) & 0xff == PCI_CLASS_STORAGE
        && (class_rev >> 16) & 0xff == PCI_CLASS_STORAGE_NVME
        && (class_rev >> 8) & 0xff == PCI_PROGIF_NVME
}

/// Whether a PCI BAR's low dword names a 64-bit memory BAR (bit 0 clear,
/// type bits 2:1 == 0b10).  Pure: pinned beside the BAR sizing.
#[cfg(any(test, dev_sd))]
fn bar_is_64(bar_low: u32) -> bool {
    bar_low & 0x1 == 0 && (bar_low >> 1) & 0x3 == 0x2
}

/// Whether a virtio function at `device` is a disk this kernel binds
/// (`cfg(dev_sd)` decides whether it then does).  Pure: pinned beside
/// the walk.
fn is_blk_device(device: u32) -> bool {
    device == VIRTIO_BLK_TRANSITIONAL || device == VIRTIO_BLK_MODERN
}

/// Whether a virtio function at `device` is the GPU this kernel binds.
fn is_gpu_device(device: u32) -> bool {
    device == VIRTIO_GPU_MODERN
}

/// Whether a virtio function at `device` is the console this kernel binds.
fn is_console_device(device: u32) -> bool {
    device == VIRTIO_CONSOLE_MODERN
}

/// Whether a virtio function at `device` is the modern sound device.
fn is_sound_device(device: u32) -> bool {
    device == VIRTIO_SOUND_MODERN
}

fn is_input_device(device: u32) -> bool {
    device == VIRTIO_INPUT_MODERN
}

/// What the walk learned of the virtio-gpu device — the facts the GPU bind
/// consumes.
#[cfg(dev_gpu)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioGpuDiscovery {
    /// The slot the device occupies on bus 0.
    pub dev: u32,
    pub device: u32,
    pub rev: u8,
    /// The decoded interrupt route (recorded even though the controlq
    /// polls; the DTB line proves the device's INTx mapping).
    pub spi: u32,
    pub flags: u32,
}

/// What the walk learned of the virtio-console device — the facts the
/// console bind consumes.
#[cfg(dev_vport)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioConsoleDiscovery {
    pub dev: u32,
    pub device: u32,
    pub rev: u8,
    pub spi: u32,
    pub flags: u32,
}

/// What the walk learned of the modern virtio-sound device.
#[cfg(dev_audio)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioSoundDiscovery {
    pub dev: u32,
    pub device: u32,
    pub rev: u8,
    pub spi: u32,
    pub flags: u32,
}

#[cfg(dev_gpu)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioInputDiscovery {
    pub dev: u32,
    pub device: u32,
    pub rev: u8,
    pub spi: u32,
    pub flags: u32,
}

/// The words for an interrupt route's flags cell, as the route lines
/// print them (the DTB's GIC bindings: bit 2 level-high, bit 0
/// edge-rising).  Pure: pinned beside the walk.
fn int_trigger(flags: u32) -> &'static str {
    if flags & 0x04 != 0 {
        "level-high"
    } else if flags & 0x01 != 0 {
        "edge-rising"
    } else {
        "unknown-trigger"
    }
}

/// What the walk learned of one virtio-blk disk — the facts the storage
/// bind consumes, each the NIC's counterpart.
#[cfg(dev_sd)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtioBlkDiscovery {
    /// The slot the disk occupies on bus 0.
    pub dev: u32,
    /// Which of the two ids this disk is: 0x1001 or 0x1042.
    pub device: u32,
    /// PCI revision ID (config 0x08).
    pub rev: u8,
    /// The decoded interrupt route: GIC SPI number and its flags cell.
    pub spi: u32,
    pub flags: u32,
}

/// What the walk learned of one NVMe Express controller (class 01:08:02).
#[cfg(dev_sd)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NvmeDiscovery {
    /// The slot the controller occupies on bus 0 (function 0).
    pub dev: u32,
    pub vendor: u32,
    pub device: u32,
    pub rev: u8,
    /// The decoded INTA route from the DTB's interrupt-map: GIC SPI number
    /// and its flags cell.  The polling driver records the route but does
    /// not arm the line.
    pub spi: u32,
    pub flags: u32,
}

/// The disks this kernel binds — `#S`'s unit slots, in the walk's order.
#[cfg(any(test, dev_sd))]
pub const MAX_BLK_DEVICES: usize = port::devsd::MAX_UNITS;

/// The most NVMe controllers this kernel records (bounded by `#S`'s units).
#[cfg(any(test, dev_sd))]
pub const MAX_NVME_DEVICES: usize = port::devsd::MAX_UNITS;

/// The most virtio-net NICs this kernel binds, matching `#l`'s table.
#[cfg(any(test, dev_ether))]
pub const MAX_NET_DEVICES: usize = port::netif::MAX_ETHERS;

/// One bus's ECAM span: (bus<<20) | (dev<<15) | (fn<<12) | reg.
const BUS_SPAN: u64 = 1 << 20;

/// What DTB-driven discovery learned about the virtio-net NIC — the
/// facts the driver bind consumes.
#[cfg(dev_ether)]
#[derive(Debug, Clone, Copy)]
pub struct VirtioNetDiscovery {
    /// Coordinates of the found device (the walk probes fn 0 only —
    /// qemu virt's devices are all single-function).
    pub dev: u32,
    /// The decoded interrupt route: GIC SPI number.
    pub spi: u32,
}

/// The discovery return type: the record under dev_ether, nothing in a
/// profile that declares no NIC bind.
#[cfg(dev_ether)]
type NetDiscovery = VirtioNetDiscovery;
#[cfg(not(dev_ether))]
type NetDiscovery = ();

/// The INTA route of the function at slot `dev`: its GIC SPI number and
/// the flags cell, with the line every gate's capture carries.  `None`
/// when the DTB has no SPI route for it, the reason printed.
fn decode_inta(dt: &DeviceTree, node: port::fdt::Node, dev: u32) -> Option<(u32, u32)> {
    let Some(route) = dt.interrupt_map_lookup(node, 0, dev, 0, INTA) else {
        println!("pci: no interrupt route for 00:{dev:02x}.0 inta");
        return None;
    };
    let [itype, spi, flags] = route.parent_irq;
    if itype != 0 {
        println!("pci: irq type {itype} for 00:{dev:02x}.0 inta is not an SPI");
        return None;
    }
    // INTID = 32 + SPI (the GIC's SPI bias).
    println!("pci: inta -> spi {spi} intid {} flags {flags:#x} {}", 32 + spi, int_trigger(flags));
    Some((spi, flags))
}

/// Discover the ECAM window, the virtio-net device, the virtio-blk disks,
/// and their interrupt routes from the DTB, printing one `pci: ` line per
/// fact.  Returns the NIC's discovery on success; on its absence prints a
/// loud named line and returns None (a NIC-less boot stays legal — the
/// gates are what assert presence).  The disks are recorded for the
/// storage bind under cfg(dev_sd), whether or not a NIC was found.
pub fn discover_and_print(dt: &DeviceTree) -> Option<NetDiscovery> {
    let node = dt
        .find_device_type("pci")
        .next()
        .or_else(|| dt.find_compatible("pci-host-ecam-generic").next());
    let Some(node) = node else {
        println!("pci: no pci node in dtb");
        return None;
    };

    let window = dt
        .property_translated_reg_iter(node)
        .next()
        .and_then(|r| r.regblock())
        .and_then(|r| r.len.map(|len| (r.addr, len)));
    let Some((base, size)) = window else {
        println!("pci: no ecam window in pci node reg");
        return None;
    };
    println!("pci: ecam base {:#x} size {:#x}", base, size);

    // Map bus 0's span only (the research's no-full-window-map guidance:
    // the whole window is 256 MiB; qemu virt puts every device on bus 0).
    let span = size.min(BUS_SPAN) as usize;
    let physrange = PhysRange::with_pa_len(PhysAddr::new(base), span);
    let ecam = match map_device_register("pciecam", physrange, vm::PageSize::Page4K) {
        Ok(vr) => vr,
        Err(msg) => {
            println!("pci: can't map ecam window {:?}", msg);
            return None;
        }
    };

    // Walk bus 0, fn 0: vendor/device at config offset 0x00, revision at
    // 0x08.  Vendor 0xFFFF marks an absent device.  ECAM offsets are
    // bounded by the mapped span (T-07-04).
    let max_dev = ((span >> 15) as u32).min(32);
    #[cfg(dev_ether)]
    let mut net_devs: [Option<u32>; MAX_NET_DEVICES] = [None; MAX_NET_DEVICES];
    #[cfg(dev_sd)]
    let mut blk: [Option<VirtioBlkDiscovery>; MAX_BLK_DEVICES] = [None; MAX_BLK_DEVICES];
    #[cfg(dev_sd)]
    let mut nvme: [Option<NvmeDiscovery>; MAX_NVME_DEVICES] = [None; MAX_NVME_DEVICES];
    #[cfg(dev_gpu)]
    let mut gpu: Option<VirtioGpuDiscovery> = None;
    #[cfg(dev_vport)]
    let mut vport: Option<VirtioConsoleDiscovery> = None;
    #[cfg(dev_audio)]
    let mut sound: Option<VirtioSoundDiscovery> = None;
    #[cfg(dev_gpu)]
    let mut input: [Option<VirtioInputDiscovery>; MAX_INPUT_DEVICES] = [None; MAX_INPUT_DEVICES];
    for dev in 0..max_dev {
        let cfg_off = (dev as usize) << 15;
        let id = read_reg(&ecam, cfg_off);
        let (vendor, device) = (id & 0xffff, id >> 16);
        if vendor == 0xffff {
            continue;
        }
        let class_rev = read_reg(&ecam, cfg_off + 0x08);
        let rev = (class_rev & 0xff) as u8;
        if is_nvme_class(class_rev) {
            println!(
                "pci: nvme {vendor:04x}:{device:04x} at 00:{dev:02x}.0 class 01:08:02 rev {rev:02x}"
            );
            let Some((spi, flags)) = decode_inta(dt, node, dev) else {
                println!("pci: nvme at 00:{dev:02x}.0 is not bound without its interrupt route");
                continue;
            };
            #[cfg(dev_sd)]
            {
                let d = NvmeDiscovery { dev, vendor, device, rev, spi, flags };
                match nvme.iter_mut().find(|slot| slot.is_none()) {
                    Some(slot) => *slot = Some(d),
                    None => println!(
                        "pci: nvme at 00:{dev:02x}.0 is past the {MAX_NVME_DEVICES} controllers this kernel binds — skipped"
                    ),
                }
            }
            #[cfg(not(dev_sd))]
            {
                let _ = (spi, flags);
                println!(
                    "pci: nvme at 00:{dev:02x}.0 is not bound: this kernel's profile declares no `sd` device"
                );
            }
            continue;
        }
        if vendor != VIRTIO_VENDOR {
            continue;
        }
        if device == VIRTIO_NET_TRANSITIONAL {
            println!(
                "pci: virtio-net {:04x}:{:04x} at 00:{dev:02x}.0 rejected (transitional, modern-only)",
                vendor, device
            );
            continue;
        }
        if device == VIRTIO_NET_MODERN && rev == 0 {
            println!(
                "pci: virtio-net {:04x}:{:04x} at 00:{dev:02x}.0 rev {rev:02x} rejected (pre-1.0)",
                vendor, device
            );
            continue;
        }
        if device == VIRTIO_NET_MODERN {
            println!(
                "pci: virtio-net {:04x}:{:04x} at 00:{dev:02x}.0 rev {rev:02x}",
                vendor, device
            );
            #[cfg(dev_ether)]
            if let Some(slot) = net_devs.iter_mut().find(|slot| slot.is_none()) {
                *slot = Some(dev);
            } else {
                println!(
                    "pci: virtio-net at 00:{dev:02x}.0 is past the {MAX_NET_DEVICES} NICs this kernel binds — skipped"
                );
            }
            continue;
        }
        // A virtio-gpu device: the modern 1af4:1050 only.
        if device == VIRTIO_GPU_TRANSITIONAL {
            println!(
                "pci: virtio-gpu {:04x}:{device:04x} at 00:{dev:02x}.0 rejected (transitional, modern-only)",
                vendor
            );
            continue;
        }
        if device == VIRTIO_GPU_MODERN && rev == 0 {
            println!(
                "pci: virtio-gpu {:04x}:{device:04x} at 00:{dev:02x}.0 rev {rev:02x} rejected (pre-1.0)",
                vendor
            );
            continue;
        }
        if is_gpu_device(device) {
            println!("pci: virtio-gpu {vendor:04x}:{device:04x} at 00:{dev:02x}.0 rev {rev:02x}");
            #[cfg(dev_gpu)]
            {
                let Some((spi, flags)) = decode_inta(dt, node, dev) else {
                    println!(
                        "pci: virtio-gpu at 00:{dev:02x}.0 is not bound without its interrupt route"
                    );
                    continue;
                };
                gpu = Some(VirtioGpuDiscovery { dev, device, rev, spi, flags });
            }
            #[cfg(not(dev_gpu))]
            println!(
                "pci: virtio-gpu at 00:{dev:02x}.0 is not bound: this kernel's profile declares no `gpu` device"
            );
            continue;
        }
        // A virtio-console device: the modern 1af4:1043 only.
        if device == VIRTIO_CONSOLE_TRANSITIONAL {
            println!(
                "pci: virtio-console {:04x}:{device:04x} at 00:{dev:02x}.0 rejected (transitional, modern-only)",
                vendor
            );
            continue;
        }
        if device == VIRTIO_CONSOLE_MODERN && rev == 0 {
            println!(
                "pci: virtio-console {:04x}:{device:04x} at 00:{dev:02x}.0 rev {rev:02x} rejected (pre-1.0)",
                vendor
            );
            continue;
        }
        if is_console_device(device) {
            println!(
                "pci: virtio-console {vendor:04x}:{device:04x} at 00:{dev:02x}.0 rev {rev:02x}"
            );
            #[cfg(dev_vport)]
            {
                let Some((spi, flags)) = decode_inta(dt, node, dev) else {
                    println!(
                        "pci: virtio-console at 00:{dev:02x}.0 is not bound without its interrupt route"
                    );
                    continue;
                };
                vport = Some(VirtioConsoleDiscovery { dev, device, rev, spi, flags });
            }
            #[cfg(not(dev_vport))]
            println!(
                "pci: virtio-console at 00:{dev:02x}.0 is not bound: this kernel's profile declares no `vport` device"
            );
            continue;
        }
        if device == VIRTIO_INPUT_TRANSITIONAL {
            println!(
                "pci: virtio-input {:04x}:{device:04x} at 00:{dev:02x}.0 rejected (transitional, modern-only)",
                vendor
            );
            continue;
        }
        if is_input_device(device) {
            println!("pci: virtio-input {vendor:04x}:{device:04x} at 00:{dev:02x}.0 rev {rev:02x}");
            #[cfg(dev_gpu)]
            {
                let Some((spi, flags)) = decode_inta(dt, node, dev) else {
                    println!(
                        "pci: virtio-input at 00:{dev:02x}.0 is not bound without its interrupt route"
                    );
                    continue;
                };
                if let Some(slot) = input.iter_mut().find(|slot| slot.is_none()) {
                    *slot = Some(VirtioInputDiscovery { dev, device, rev, spi, flags });
                }
            }
            #[cfg(not(dev_gpu))]
            println!(
                "pci: virtio-input at 00:{dev:02x}.0 is not bound: this kernel's profile declares no `input` device"
            );
            continue;
        }
        // A virtio-sound device: the modern 1af4:1059 only.
        if device == VIRTIO_SOUND_TRANSITIONAL {
            println!(
                "pci: virtio-sound {:04x}:{device:04x} at 00:{dev:02x}.0 rejected (transitional, modern-only)",
                vendor
            );
            continue;
        }
        if device == VIRTIO_SOUND_MODERN && rev == 0 {
            println!(
                "pci: virtio-sound {:04x}:{device:04x} at 00:{dev:02x}.0 rev {rev:02x} rejected (pre-1.0)",
                vendor
            );
            continue;
        }
        if is_sound_device(device) {
            println!("pci: virtio-sound {vendor:04x}:{device:04x} at 00:{dev:02x}.0 rev {rev:02x}");
            #[cfg(dev_audio)]
            {
                let Some((spi, flags)) = decode_inta(dt, node, dev) else {
                    println!(
                        "pci: virtio-sound at 00:{dev:02x}.0 is not bound without its interrupt route"
                    );
                    continue;
                };
                sound = Some(VirtioSoundDiscovery { dev, device, rev, spi, flags });
            }
            #[cfg(not(dev_audio))]
            println!(
                "pci: virtio-sound at 00:{dev:02x}.0 is not bound: this kernel's profile declares no `audio` device"
            );
            continue;
        }
        // A virtio-blk disk: found, routed and
        // printed whatever the profile declares, and recorded for the
        // storage bind under cfg(dev_sd) — in the walk's order, each in
        // the first free slot.
        if is_blk_device(device) {
            println!("pci: virtio-blk {vendor:04x}:{device:04x} at 00:{dev:02x}.0 rev {rev:02x}");
            let Some((spi, flags)) = decode_inta(dt, node, dev) else {
                println!(
                    "pci: virtio-blk at 00:{dev:02x}.0 is not bound without its interrupt route"
                );
                continue;
            };
            // A profile without the `sd` device has the route's line and
            // nothing more to do with the pair.
            #[cfg(not(dev_sd))]
            let _ = (spi, flags);
            #[cfg(dev_sd)]
            match blk.iter_mut().find(|slot| slot.is_none()) {
                Some(slot) => *slot = Some(VirtioBlkDiscovery { dev, device, rev, spi, flags }),
                None => println!(
                    "pci: virtio-blk at 00:{dev:02x}.0 is past the {MAX_BLK_DEVICES} disks this kernel binds — skipped"
                ),
            }
            #[cfg(not(dev_sd))]
            println!(
                "pci: virtio-blk at 00:{dev:02x}.0 is not bound: this kernel's profile declares no `sd` device"
            );
        }
    }
    // A disk-less machine is a legal boot: `#S` then binds no unit and
    // says so (the storage bind's own line).
    #[cfg(dev_sd)]
    if blk.iter().all(Option::is_none) {
        println!("pci: no virtio-blk device found");
    }
    #[cfg(dev_sd)]
    if nvme.iter().all(Option::is_none) {
        println!("pci: no nvme device found");
    }
    // The disks' facts and the ECAM mapping go to their bind before any
    // step below can end the NIC's discovery: a NIC-less machine with
    // disks binds them.
    // SAFETY: publish-once — as the NIC's cell below.
    #[cfg(dev_sd)]
    unsafe {
        *PCI_BLK_DISCOVERY.get() = Some((blk, ecam.clone()))
    }
    // SAFETY: publish-once — discovery runs once in boot context before
    // the storage bind and IRQ unmask; the cell is never written again.
    #[cfg(dev_sd)]
    unsafe {
        *PCI_NVME_DISCOVERY.get() = Some((nvme, ecam.clone()))
    }
    #[cfg(dev_gpu)]
    if gpu.is_none() {
        println!("pci: no virtio-gpu device found");
    }
    #[cfg(dev_vport)]
    if vport.is_none() {
        println!("pci: no virtio-console device found");
    }
    // SAFETY: publish-once — as the NIC's cell below.
    #[cfg(dev_gpu)]
    unsafe {
        if gpu.is_some() {
            *PCI_GPU_DISCOVERY.get() = Some((gpu.unwrap(), ecam.clone()));
        }
    }
    #[cfg(dev_vport)]
    unsafe {
        if vport.is_some() {
            *PCI_VPORT_DISCOVERY.get() = Some((vport.unwrap(), ecam.clone()));
        }
    }
    #[cfg(dev_audio)]
    if sound.is_none() {
        println!("pci: no virtio-sound device found");
    }
    // SAFETY: publish-once — as the NIC's cell above.
    #[cfg(dev_audio)]
    unsafe {
        if sound.is_some() {
            *PCI_SOUND_DISCOVERY.get() = Some((sound.unwrap(), ecam.clone()));
        }
    }
    #[cfg(dev_gpu)]
    if input.iter().all(Option::is_none) {
        println!("pci: no virtio-input device found");
    }
    // SAFETY: publish-once — discovery runs before the input bind and IRQ unmask.
    #[cfg(dev_gpu)]
    unsafe {
        if input.iter().any(Option::is_some) {
            *PCI_INPUT_DISCOVERY.get() = Some((input, ecam.clone()));
        }
    }

    #[cfg(dev_ether)]
    {
        let mut nets: [Option<VirtioNetDiscovery>; MAX_NET_DEVICES] = [None; MAX_NET_DEVICES];
        let mut first = None;
        for (slot, dev) in net_devs.into_iter().enumerate() {
            let Some(dev) = dev else { continue };
            if let Some((spi, _flags)) = decode_inta(dt, node, dev) {
                let discovery = VirtioNetDiscovery { dev, spi };
                nets[slot] = Some(discovery);
                first = first.or(Some(discovery));
            }
        }
        let Some(discovery) = first else {
            println!("pci: no virtio-net device found");
            return None;
        };
        // Under dev_ether the bind path consumes this same probe (same ECAM
        // mapping, same facts — no second bus walk) via the publish-once cell.
        // SAFETY: publish-once — discovery runs once from print_machine_info
        // (boot context, long before trap::unmask_irq), and the bind path
        // reads it later in the same boot context; the cell is never written
        // again (the pl011 discipline).
        unsafe {
            *PCI_DISCOVERY.get() = Some((nets, ecam))
        };
        Some(discovery)
    }
    #[cfg(not(dev_ether))]
    {
        let _ = node;
        println!("pci: no virtio-net device found");
        None
    }
}

// ---------------------------------------------------------------------------
// virtio-net device bring-up (07-06, NETDRV-02's boot half) — BAR
// sizing/assignment, PCI_COMMAND programming, the capability walk over the
// mapped BAR4, the 07-03 negotiation + queue machinery driven against the
// live device, and the ISR read-to-ack IRQ handler.  Compiled for
// dev_ether configs (D-10's always-on is the end state; discovery above
// stays compiled everywhere); the pieces the virtio-blk disks' bind
// shares (plan 13-01, below) are compiled for dev_sd as well.
// ---------------------------------------------------------------------------

/// The 07-02 discovery results + the ECAM mapping, kept for the bind path.
#[cfg(dev_ether)]
static PCI_DISCOVERY: SyncUnsafeCell<
    Option<([Option<VirtioNetDiscovery>; MAX_NET_DEVICES], VirtRange)>,
> = SyncUnsafeCell::new(None);

/// The disks the walk found, in its order, + the same ECAM mapping — kept
/// for the storage bind path, under the NIC cell's
/// publish-once discipline.
#[cfg(dev_sd)]
static PCI_BLK_DISCOVERY: SyncUnsafeCell<
    Option<([Option<VirtioBlkDiscovery>; MAX_BLK_DEVICES], VirtRange)>,
> = SyncUnsafeCell::new(None);

/// The NVMe controllers the walk found, in its order, + the same ECAM
/// mapping — kept for the storage bind path (publish-once, as above).
#[cfg(dev_sd)]
static PCI_NVME_DISCOVERY: SyncUnsafeCell<
    Option<([Option<NvmeDiscovery>; MAX_NVME_DEVICES], VirtRange)>,
> = SyncUnsafeCell::new(None);

/// The virtio-gpu device the walk found, + the ECAM mapping.
#[cfg(dev_gpu)]
static PCI_GPU_DISCOVERY: SyncUnsafeCell<Option<(VirtioGpuDiscovery, VirtRange)>> =
    SyncUnsafeCell::new(None);

/// The virtio-console device the walk found, + the ECAM mapping (M.1).
#[cfg(dev_vport)]
static PCI_VPORT_DISCOVERY: SyncUnsafeCell<Option<(VirtioConsoleDiscovery, VirtRange)>> =
    SyncUnsafeCell::new(None);

/// The virtio-sound device the walk found, + the ECAM mapping.
#[cfg(dev_audio)]
static PCI_SOUND_DISCOVERY: SyncUnsafeCell<Option<(VirtioSoundDiscovery, VirtRange)>> =
    SyncUnsafeCell::new(None);

#[cfg(dev_gpu)]
static PCI_INPUT_DISCOVERY: SyncUnsafeCell<
    Option<([Option<VirtioInputDiscovery>; MAX_INPUT_DEVICES], VirtRange)>,
> = SyncUnsafeCell::new(None);

/// Each bound NIC's GIC INTID (0 = unbound).  trap.rs's dispatch guard
/// keys on this — zero hardcoded interrupt numbers (NETDRV-01).
#[cfg(dev_ether)]
static VIRTIO_NET_INTIDS: SyncUnsafeCell<[u32; MAX_NET_DEVICES]> =
    SyncUnsafeCell::new([0; MAX_NET_DEVICES]);

/// Publish before enabling the GIC line. Local IRQ masking prevents re-entry;
/// `LockRank::NetIrq` (90) serializes peer CPUs.
#[cfg(dev_ether)]
static VIRTIO_NET: IrqSpinLock<[Option<VirtioNetState>; MAX_NET_DEVICES]> =
    IrqSpinLock::new("virtio_net", LockRank::NetIrq, [const { None }; MAX_NET_DEVICES]);

// PCI config-space offsets beyond the discovery set.
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
const PCI_OFF_COMMAND: usize = 0x04;
/// BARn's config-space dword (BAR0 at 0x10, four bytes apart).
#[cfg(any(dev_gpu, dev_sd))]
const PCI_OFF_BAR0: usize = 0x10;
#[cfg(any(dev_ether, dev_sd, dev_vport, dev_audio))]
const PCI_OFF_BAR4: usize = 0x20;
/// PCI_COMMAND bits: Memory Space (1) and Bus Master (2) — both explicit:
/// qemu's modern virtio path never auto-enables bus-master (the legacy
/// I/O-port status-write hack does not exist on this path), and without
/// it DMA silently does nothing (Pitfall N3's silent dead zone).
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
const PCI_COMMAND_MEMORY: u16 = 1 << 1;
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
const PCI_COMMAND_MASTER: u16 = 1 << 2;
#[cfg(any(dev_gpu, dev_vport, dev_audio, dev_sd))]
const PCI_COMMAND_INTX_DISABLE: u16 = 1 << 10;

/// One 4 KiB page per RX buffer (12-byte header + 1514 max frame fits
/// trivially; the slab/packing optimization is deferred by the research).
#[cfg(dev_ether)]
const RX_PAYLOAD_CAP: u32 = PAGE_SIZE_4K as u32;
/// qsize/2 two-descriptor chains — qemu's 256-entry queue posts 128.
#[cfg(dev_ether)]
const MAX_RX_SLOTS: usize = (virtio::MAX_QSIZE / 2) as usize;
/// TX slots mirror RX (qsize/2 chains); each TX slot carries its own
/// 4 KiB frame page for the ring's lifetime (devether's write path
/// copies the frame in, posts, and the page frees when the slot's used
/// entry retires — no separate allocator, no allocation mid-IRQ).
#[cfg(dev_ether)]
const MAX_TX_SLOTS: usize = (virtio::MAX_QSIZE / 2) as usize;

/// The RX ingress stack-buffer cap: the IRQ handler copies each
/// retired frame out under the VIRTIO_NET guard and ingresses the copy
/// after the guard drops (the guard is never held across rx_ingress —
/// the NetIrq-90 rank pairing, D-26).  2048 covers every legal frame
/// (devether's mtu is 1514); an over-cap frame is a device fault
/// (counted, recycled, skipped).
#[cfg(dev_ether)]
const RX_INGRESS_CAP: usize = 2048;

/// The PciCfg seam over the mapped bus-0 ECAM window: the device's 4 KiB
/// config space sits at base = dev<<15.
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
struct EcamCfg {
    range: VirtRange,
    base: usize,
}

#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
impl PciCfg for EcamCfg {
    fn len(&self) -> usize {
        4096
    }
    fn read_u8(&self, off: usize) -> u8 {
        io::read_reg8(&self.range, self.base + off)
    }
    fn read_u32(&self, off: usize) -> u32 {
        io::read_reg(&self.range, self.base + off)
    }
}

/// CommonCfg accesses the mapped BAR with width-specific volatile operations.
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
struct Regs {
    range: VirtRange,
}

#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
impl CommonCfg for Regs {
    fn read8(&self, off: usize) -> u8 {
        io::read_reg8(&self.range, off)
    }
    fn read16(&self, off: usize) -> u16 {
        io::read_reg16(&self.range, off)
    }
    fn read32(&self, off: usize) -> u32 {
        io::read_reg(&self.range, off)
    }
    fn write8(&self, off: usize, v: u8) {
        io::write_reg8(&self.range, off, v)
    }
    fn write16(&self, off: usize, v: u16) {
        io::write_reg16(&self.range, off, v)
    }
    fn write32(&self, off: usize, v: u32) {
        io::write_reg(&self.range, off, v)
    }
}

/// The RingMem seam over a mapped region — the Normal ring pages
/// (KZERO+PA) or the BAR's notify window.  fence() keeps the trait's
/// default (core's fence: dmb ish / dmb ishld on aarch64, the
/// RESEARCH-verified codegen).
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
struct VolatileMem {
    range: VirtRange,
}

#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
impl RingMem for VolatileMem {
    fn read_u16(&self, off: usize) -> u16 {
        io::read_reg16(&self.range, off)
    }
    fn read_u32(&self, off: usize) -> u32 {
        io::read_reg(&self.range, off)
    }
    fn read_u64(&self, off: usize) -> u64 {
        io::read_reg64(&self.range, off)
    }
    fn write_u16(&self, off: usize, v: u16) {
        io::write_reg16(&self.range, off, v)
    }
    fn write_u32(&self, off: usize, v: u32) {
        io::write_reg(&self.range, off, v)
    }
    fn write_u64(&self, off: usize, v: u64) {
        io::write_reg64(&self.range, off, v)
    }
}

/// The IRQ handler, TX post and stats snapshot share the ring state. Release
/// VIRTIO_NET before entering netif or devip: their ingress and waiter locks
/// also rank NetIrq and cannot nest under this guard.
#[cfg(dev_ether)]
struct VirtioNetState {
    /// The ISR byte region (the isr cap's BAR4 window).  The handler's
    /// FIRST read is this byte — read-to-ack (§4.1.4.5).
    isr: VirtRange,
    /// The device-config region (the device cap's window): the MAC at
    /// offset 0, the link status le16 at offset 6 (§5.1.4).
    devcfg: VirtRange,
    /// The notify window (the notify cap's BAR4 region).
    notify: VolatileMem,
    rx: Ring<VolatileMem>,
    tx: Ring<VolatileMem>,
    rx_notify_off: usize,
    /// TX's notify offset — devether's data-file write path's tx_post
    /// consumes it (07-07); the retire half never notifies.
    tx_notify_off: usize,
    /// Slot → its RX buffer page's physical address (one page per chain).
    rx_buf_pa: [u64; MAX_RX_SLOTS],
    /// The free stack of RX buffer pages (popped by replenish, pushed by
    /// retire).  Ring/buffer pages are exclusively driver-owned — never
    /// aliased into user mappings (T-07-08's page hygiene).
    rx_free: [u64; MAX_RX_SLOTS],
    rx_free_len: usize,
    /// Slot → its TX frame page's physical address (one page per chain,
    /// bound at bring-up; the slot's posted flag IS the page's in-use
    /// flag — 07-07's TX path).
    tx_buf_pa: [u64; MAX_TX_SLOTS],
    counters: virtio::VirtioNetCounters,
    /// One-time latch for the config-change print (the one-time-print
    /// IRQ-context carve-out; slirp's link never actually changes).
    link_reported: bool,
    /// Device-fault count (T-07-12 surfaces) — the first is printed.
    faults: u32,
}

/// The first bound NIC's GIC INTID, or 0 when none bound.
#[cfg(dev_ether)]
pub fn virtio_irq_intid() -> u32 {
    // SAFETY: write-once at bind (boot context, before gic::enable and
    // before IRQ unmask); read lock-free thereafter.
    let ids = unsafe { *VIRTIO_NET_INTIDS.get() };
    ids.iter().copied().find(|&id| id != 0).unwrap_or(0)
}

/// Size a 64-bit BAR: write all-ones to both halves, read the mask back,
/// restore the original contents.  Returns (size_bytes, original_value).
/// The low nibble of the mask is flags (bit 3 prefetchable, bits 2:1
/// type); size = !(mask & !0xF) + 1 (T-07-09: the sizing write is always
/// restored).
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
fn size_bar64(ecam: &VirtRange, cfg: usize, bar_off: usize) -> (u64, u64) {
    let orig_lo = read_reg(ecam, cfg + bar_off);
    let orig_hi = read_reg(ecam, cfg + bar_off + 4);
    io::write_reg(ecam, cfg + bar_off, !0);
    io::write_reg(ecam, cfg + bar_off + 4, !0);
    let mask_lo = read_reg(ecam, cfg + bar_off);
    let mask_hi = read_reg(ecam, cfg + bar_off + 4);
    io::write_reg(ecam, cfg + bar_off, orig_lo);
    io::write_reg(ecam, cfg + bar_off + 4, orig_hi);
    let mask = (u64::from(mask_hi) << 32) | u64::from(mask_lo);
    let orig = (u64::from(orig_hi) << 32) | u64::from(orig_lo);
    let size = (!(mask & !0xF)).wrapping_add(1);
    (size, orig)
}

/// The DTB pci node's 64-bit-MMIO `ranges` window: (parent base, size).
/// Parsed here rather than via fdt::property_range_iter — that helper
/// caps child addresses at 2 cells and the pci node declares 3, so the
/// PCI tuple (3 child + 2 parent + 2 size cells on the committed DTBs)
/// is walked directly from the property bytes.  The 64-bit space is
/// selected by the child phys.hi space bits (bits 25:24 == 0b11).
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
fn mmio64_window(dt: &DeviceTree, node: port::fdt::Node) -> Option<(u64, u64)> {
    let cells_of = |n: &port::fdt::Node, name: &str, default: usize| {
        dt.property(n, name)
            .and_then(|p| dt.property_value_as_u32(&p))
            .map_or(default, |v| v as usize)
    };
    let child_cells = cells_of(&node, "#address-cells", 3);
    let size_cells = cells_of(&node, "#size-cells", 2);
    let parent = dt.parent(&node)?;
    let parent_cells = cells_of(&parent, "#address-cells", 2);
    if child_cells != 3 || !(1..=2).contains(&parent_cells) || !(1..=2).contains(&size_cells) {
        return None;
    }
    let stride = child_cells + parent_cells + size_cells;
    let prop = dt.property(&node, "ranges")?;
    let pack = |cells: &[u32]| cells.iter().fold(0u64, |a, c| (a << 32) | u64::from(*c));
    let mut tuple = [0u32; 7];
    let mut i = 0usize;
    for cell in dt.property_value_as_u32_iter(&prop) {
        if i < tuple.len() {
            tuple[i] = cell;
        }
        i += 1;
        if i == stride {
            i = 0;
            if (tuple[0] >> 24) & 0x3 == 0x3 {
                let base = pack(&tuple[child_cells..child_cells + parent_cells]);
                let size = pack(&tuple[child_cells + parent_cells..stride]);
                return Some((base, size));
            }
        }
    }
    None
}

/// Allocate one zeroed page with a Normal memory alias at KZERO + PA. The
/// driver retains ownership and keeps the mapping live for device access.
#[cfg(any(dev_ether, dev_sd, dev_gpu, dev_vport, dev_audio))]
fn alloc_ring_page(id: &str) -> port::Result<(u64, VirtRange)> {
    let pa = pagealloc::allocate_physpage().map_err(|_| "virtio: pagealloc exhausted")?;
    let physrange = PhysRange::with_pa_len(pa, PAGE_SIZE_4K);
    let mut physpage_allocator = vm::PhysPageAllocator {};
    let mut vmtrait_impl = vm::VmTraitImpl {};
    let vr = match vm::kernel_pagetable().map_phys_range(
        &mut physpage_allocator,
        &mut vmtrait_impl,
        id,
        &physrange,
        VaMapping::Offset(KZERO),
        Entry::rw_kernel_data(),
        vm::PageSize::Page4K,
        RootPageTableType::Kernel,
    ) {
        Ok(vr) => vr,
        Err(_) => {
            let _ = pagealloc::deallocate_physpage(pa);
            return Err("virtio: ring page map failed");
        }
    };
    // SAFETY: the page is freshly allocated (exclusively ours) and was
    // just mapped r/w at KZERO+PA above; the zero fill writes exactly the
    // one mapped page (T-07-08 hygiene: no stale data in DMA buffers).
    unsafe { core::ptr::write_bytes(vr.start() as *mut u8, 0, PAGE_SIZE_4K) };
    Ok((pa.addr(), vr))
}

/// One queue's bring-up (§4.1.5.1.3 order): select → read queue_size
/// (accepted as-offered, never downsized; the one-page-per-part bound is
/// checked honestly) → allocate + zero the ring pages → program the three
/// area physical addresses → read the notify offset → queue_enable LAST.
#[cfg(dev_ether)]
fn bring_up_queue(
    common: &Regs,
    queue: u16,
    dir: virtio::Dir,
    notify_mult: u32,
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
    if desc_bytes > PAGE_SIZE_4K || avail_bytes > PAGE_SIZE_4K || used_bytes > PAGE_SIZE_4K {
        return Err("virtio: queue size spills a page (unsupported)");
    }
    let (desc_pa, desc_vr) = alloc_ring_page("vnetdesc")?;
    let (avail_pa, avail_vr) = alloc_ring_page("vnetavail")?;
    let (used_pa, used_vr) = alloc_ring_page("vnetused")?;
    let (hdr_pa, _hdr_vr) = alloc_ring_page("vnethdr")?;
    // The RX used-len bound covers the 12-byte header + one payload page.
    let rx_cap = virtio::VIRTIO_NET_HDR_LEN as u32 + RX_PAYLOAD_CAP;
    let ring = Ring::new(
        VolatileMem { range: desc_vr },
        VolatileMem { range: avail_vr },
        VolatileMem { range: used_vr },
        qsize,
        dir,
        hdr_pa,
        rx_cap,
    )?;
    virtio::set_queue_addresses(common, queue, desc_pa, avail_pa, used_pa);
    let notify_off = usize::from(virtio::queue_notify_off(common, queue)) * notify_mult as usize;
    virtio::enable_queue(common, queue);
    Ok((ring, notify_off))
}

#[cfg(any(test, dev_ether))]
const NET_BAR_STRIDE: u64 = 64 << 10;
#[cfg(any(test, dev_ether))]
const NET_BAR_OFFSET: u64 = 4 << 20;

#[cfg(any(test, dev_ether))]
fn net_bar_at(win_base: u64, win_size: u64, unit: usize, bar_size: u64) -> Option<u64> {
    if bar_size == 0 || bar_size > NET_BAR_STRIDE {
        return None;
    }
    let at = if unit == 0 {
        win_base
    } else {
        win_base
            .checked_add(NET_BAR_OFFSET)?
            .checked_add(((unit - 1) as u64).checked_mul(NET_BAR_STRIDE)?)?
    };
    let inside = at.checked_add(bar_size)? <= win_base.checked_add(win_size)?;
    (inside && at % bar_size == 0).then_some(at)
}

/// Bind every discovered virtio-net NIC.  Called from main9's virt
/// IRQ-arming window under cfg(dev_ether) — after the GIC/timer/PL011
/// are armed, strictly before the unmask paths, so the whole ring setup
/// runs with IRQs still masked and races nothing.  Tolerant-kernel
/// posture: every failure is a loud named print and a skipped bind — the
/// boot continues (the gates are what assert presence).
#[cfg(dev_ether)]
pub fn bind_virtio_net(dt: &DeviceTree) {
    // SAFETY: discovery publishes this cell once in boot context before the
    // bind and IRQ unmask; this later boot-context read cannot race a write.
    let found = unsafe { &*PCI_DISCOVERY.get() };
    let Some((nets, ecam)) = found.as_ref() else {
        println!("virtio-net: no NIC discovered — bind skipped");
        return;
    };
    if nets.iter().all(Option::is_none) {
        println!("virtio-net: no NIC discovered — bind skipped");
        return;
    }
    let node = dt
        .find_device_type("pci")
        .next()
        .or_else(|| dt.find_compatible("pci-host-ecam-generic").next());
    let Some(node) = node else {
        println!("virtio-net: bind failed: no pci node in dtb");
        return;
    };
    let Some((win_base, win_size)) = mmio64_window(dt, node) else {
        println!("virtio-net: bind failed: no 64-bit mmio window in dtb ranges");
        return;
    };
    let total = nets.iter().flatten().count();
    for (unit, disc) in nets.iter().enumerate() {
        let Some(disc) = disc else { continue };
        if let Err(msg) = bind_virtio_net_one(disc, ecam, unit, win_base, win_size) {
            if total == 1 {
                println!("virtio-net: bind failed: {msg}");
            } else {
                println!("virtio-net: NIC {unit} at 00:{:02x}.0: bind failed: {msg}", disc.dev);
            }
        }
    }
}

/// Each typed cap's (offset, length) bounds-checked against the BAR
/// size BEFORE the region is trusted (T-07-11, T-20-41 -- a lying cap
/// aborts the bind loudly).  x86_64's check (q35/pci.rs), ported with
/// its four rules and messages: the device config cap must exist;
/// zero-length extents are rejected (a cap at offset == bar_size with
/// length 0 would pass a bare `>` check -- the empty region faults at
/// the first register touch); common must cover the register block
/// through CFG_QUEUE_DEVICE+8 (0x40; the isr cap's one byte is subsumed
/// by the zero-length reject); and the device config must cover the MAC
/// AND the link-status le16 the IRQ handler reads at devcfg+6 (the
/// config-change arm) -- 8, not 6.
///
/// End edge: an extent must fit inside [0, bar_size); offset+length >
/// bar_size is rejected.  An extent ending EXACTLY at the boundary is
/// legal and required: qemu sizes the modern BAR
/// pow2ceil(notify.offset + notify.size) with the notify cap length =
/// notify_off_multiplier * VIRTIO_QUEUE_MAX (4 * 1024 = 0x1000 at
/// offset 0x3000), so the live notify cap ends exactly at the 0x4000
/// boundary -- a >=-style edge would reject the real device.  The
/// zero-length reject is what closes the offset == bar_size hole.  The
/// sum is u64-widened: no 32-bit wrap can admit an out-of-bounds cap.
///
/// The BAR NUMBER is not checked here: aarch64 maps only bar4, and the
/// bind path enforces `bar == 4` for all four caps itself (x86_64 takes
/// the BAR from the caps, so that check has no counterpart there).
/// Pure: host-testable beside the bind path.
#[cfg(any(test, dev_ether))]
fn check_cap_extents(caps: &drivers::virtio::Caps, bar_size: u64) -> port::Result<()> {
    let device = cap_extents_hold(caps, bar_size)?;
    if device.length < 8 {
        // MAC (offsets 0..5) + the link-status le16 at +6..8 read by the
        // IRQ handler on the first config-change interrupt -- a `< 6`
        // floor would admit a config the handler then over-reads.
        return Err(
            "virtio: device config capability too small for MAC + link status (device fault)",
        );
    }
    Ok(())
}

/// What every bind on this transport holds a device to before it reads
/// the device's own bytes: the four capabilities present, none empty and
/// each inside the bar, the common register block whole.  The device
/// configuration's extent comes back for the caller's own minimum.  The
/// NIC's bind and the disks' both call it, so each of these
/// bounds is written once.  Pure: host-testable beside the bind path.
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
        // u64 -- 0x38 touched, 0x40 rounded past the highest offset the
        // transport ever uses.
        return Err("virtio: common capability smaller than the register block (device fault)");
    }
    Ok(device)
}

#[cfg(dev_ether)]
fn bind_virtio_net_one(
    disc: &VirtioNetDiscovery,
    ecam: &VirtRange,
    unit: usize,
    win_base: u64,
    win_size: u64,
) -> port::Result<()> {
    if unit >= MAX_NET_DEVICES {
        return Err("interface index past the driver table");
    }
    let cfg = (disc.dev as usize) << 15;

    let (bar_size, _bar_orig) = size_bar64(ecam, cfg, PCI_OFF_BAR4);
    if bar_size == 0 || bar_size > (16 << 20) {
        return Err("bar4 size implausible (device fault)");
    }
    let bar_pa = net_bar_at(win_base, win_size, unit, bar_size)
        .ok_or("no address for the NIC's bar4 in the 64-bit mmio window at its size")?;
    io::write_reg(ecam, cfg + PCI_OFF_BAR4, bar_pa as u32);
    io::write_reg(ecam, cfg + PCI_OFF_BAR4 + 4, (bar_pa >> 32) as u32);
    let cmd = io::read_reg16(ecam, cfg + PCI_OFF_COMMAND);
    io::write_reg16(ecam, cfg + PCI_OFF_COMMAND, cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER);
    let rb = (u64::from(read_reg(ecam, cfg + PCI_OFF_BAR4 + 4)) << 32)
        | (u64::from(read_reg(ecam, cfg + PCI_OFF_BAR4)) & !0xF);
    println!("pci: bar4 pa {bar_pa:#x} size {bar_size:#x} readback {rb:#x}");
    if rb != bar_pa {
        return Err("bar4 readback mismatch");
    }

    let bar_phys = PhysRange::with_pa_len(PhysAddr::new(bar_pa), bar_size as usize);
    let bar4 = match map_device_register("virtnetbar4", bar_phys, vm::PageSize::Page4K) {
        Ok(vr) => vr,
        Err(msg) => {
            println!("virtio-net: can't map bar4 {msg:?}");
            return Err("bar4 map failed");
        }
    };
    let ecam_cfg = EcamCfg { range: ecam.clone(), base: cfg };
    let caps = virtio::Caps::parse(&ecam_cfg)?;
    check_cap_extents(&caps, bar_size)?;
    for t in [caps.common, caps.notify, caps.isr] {
        if t.bar != 4 {
            return Err("virtio: capability outside bar4 (unsupported)");
        }
    }
    let device = match caps.device {
        Some(d) if d.bar == 4 && d.length >= 8 => d,
        _ => return Err("virtio: no usable device config capability"),
    };
    println!(
        "pci: caps common@{:#x}+{:#x} notify@{:#x} isr@{:#x} device@{:#x} mult {}",
        caps.common.offset,
        caps.common.length,
        caps.notify.offset,
        caps.isr.offset,
        device.offset,
        caps.notify_off_multiplier
    );

    let at = |off: u32, len: u32| VirtRange::with_len(bar4.start() + off as usize, len as usize);
    let common = Regs { range: at(caps.common.offset, caps.common.length) };
    let isr = at(caps.isr.offset, caps.isr.length);
    let devcfg = at(device.offset, device.length);
    let notify = VolatileMem { range: at(caps.notify.offset, caps.notify.length) };

    let negotiated = virtio::negotiate(&common)?;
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

    let mut mac = [0u8; 6];
    for (i, b) in mac.iter_mut().enumerate() {
        *b = io::read_reg8(&devcfg, i);
    }

    let (mut rx, rx_notify_off) = bring_up_queue(
        &common,
        virtio::VIRTIO_NET_QUEUE_RX,
        virtio::Dir::Rx,
        caps.notify_off_multiplier,
    )?;
    let (tx, tx_notify_off) = bring_up_queue(
        &common,
        virtio::VIRTIO_NET_QUEUE_TX,
        virtio::Dir::Tx,
        caps.notify_off_multiplier,
    )?;
    virtio::set_driver_ok(&common);

    let nslots = (rx.qsize() / 2) as usize;
    let mut rx_free = [0u64; MAX_RX_SLOTS];
    let mut rx_free_len = 0usize;
    for _ in 0..nslots {
        let (pa, _vr) = alloc_ring_page("vnetrxbuf")?;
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

    let ntx = (tx.qsize() / 2) as usize;
    let mut tx_buf_pa = [0u64; MAX_TX_SLOTS];
    for slot in tx_buf_pa.iter_mut().take(ntx) {
        let (pa, _vr) = alloc_ring_page("vnettxbuf")?;
        *slot = pa;
    }

    let state = VirtioNetState {
        isr,
        devcfg,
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
    let intid = 32 + disc.spi;
    {
        let node = LockNode::new();
        let mut guard = VIRTIO_NET.lock(&node);
        guard[unit] = Some(state);
    }
    // SAFETY: each slot is written once during boot with IRQs masked, before
    // this NIC's gic::enable and the later IRQ unmask; readers see it only
    // after publication, and the slot is never written again.
    unsafe {
        (*VIRTIO_NET_INTIDS.get())[unit] = intid;
    }
    let (tx_post, ifstats): (
        fn(&[u8]) -> port::Result<bool>,
        fn() -> [(u16, u16, u16, u32, u32); 2],
    ) = match unit {
        0 => (virtnet_tx_post_0, virtnet_ifstats_0),
        1 => (virtnet_tx_post_1, virtnet_ifstats_1),
        2 => (virtnet_tx_post_2, virtnet_ifstats_2),
        _ => (virtnet_tx_post_3, virtnet_ifstats_3),
    };
    let ops = port::devether::EtherDriverOps { mac, tx_post, ifstats };
    if unit == 0 {
        port::devether::publish_driver(ops);
    } else {
        port::devether::publish_wired(unit, ops).map_err(|_| "devether publish failed")?;
    }
    super::gic::enable(intid, 0xA0);
    println!(
        "#l{unit}: virtio: 1000Mbps: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    );
    Ok(())
}

/// Bounded used-ring retire per queue per invocation (T-07-13): at most
/// qsize/2 chains are outstanding, so a quiet queue always drains inside
/// the cap; under a storm the completions arriving mid-drain re-assert
/// the level line after EOI, so the leftover is picked up by the next
/// invocation — a wedge manifests as a gate timeout, never silence.
#[cfg(dev_ether)]
const DRAIN_CAP: u32 = virtio::MAX_QSIZE as u32;

// Local IRQ masking alone cannot exclude a simultaneous retire on a peer
// CPU. All driver operations use the same VIRTIO_NET guard.

/// Publish one TX descriptor (§2.7.13). A full ring returns Ok(false) so the
/// caller can register a waiter and retry after retirement.
#[cfg(dev_ether)]
fn virtnet_tx_post_unit(unit: usize, frame: &[u8]) -> port::Result<bool> {
    let node = LockNode::new();
    let mut guard = VIRTIO_NET.lock(&node);
    let Some(state) = guard[unit].as_mut() else { return Err("devether: virtio-net not bound") };
    let Some(slot) = state.tx.tx_next_slot() else { return Ok(false) };
    let pa = state.tx_buf_pa[slot as usize];
    // SAFETY: the page was allocated and mapped at KZERO+PA at bind and
    // stays driver-owned; frame.len() ≤ 1514 < 4096 (devether's write
    // path bounds-checked it); the slot is free (tx_next_slot), so the
    // page carries no live frame.
    unsafe {
        core::ptr::copy_nonoverlapping(
            frame.as_ptr(),
            (KZERO as usize + pa as usize) as *mut u8,
            frame.len(),
        )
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

/// devether's ifstats op: the per-queue accounting snapshot (avail,
/// used, lastused, nintr, nnote) for vq0 (RX) and vq1 (TX).
#[cfg(dev_ether)]
fn virtnet_ifstats_unit(unit: usize) -> [(u16, u16, u16, u32, u32); 2] {
    let node = LockNode::new();
    let guard = VIRTIO_NET.lock(&node);
    let Some(state) = guard[unit].as_ref() else { return [(0, 0, 0, 0, 0); 2] };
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

#[cfg(dev_ether)]
macro_rules! virtnet_ops {
    ($tx:ident, $stats:ident, $unit:expr) => {
        fn $tx(frame: &[u8]) -> port::Result<bool> {
            virtnet_tx_post_unit($unit, frame)
        }
        fn $stats() -> [(u16, u16, u16, u32, u32); 2] {
            virtnet_ifstats_unit($unit)
        }
    };
}

#[cfg(dev_ether)]
virtnet_ops!(virtnet_tx_post_0, virtnet_ifstats_0, 0);
#[cfg(dev_ether)]
virtnet_ops!(virtnet_tx_post_1, virtnet_ifstats_1, 1);
#[cfg(dev_ether)]
virtnet_ops!(virtnet_tx_post_2, virtnet_ifstats_2, 2);
#[cfg(dev_ether)]
virtnet_ops!(virtnet_tx_post_3, virtnet_ifstats_3, 3);

/// The trap.rs dispatch entry for one published NIC INTID.  IRQ-context
/// discipline: ISR read FIRST (read-to-ack), bounded queue drain with
/// re-check, and the VIRTIO_NET guard dropped before ingress or wake
/// callbacks (the NetIrq-90 rank pairing).
#[cfg(dev_ether)]
pub fn virtio_net_irq(unit: usize) {
    if unit >= MAX_NET_DEVICES {
        return;
    }
    let node = LockNode::new();

    let (isr, tx_retired) = {
        let mut guard = VIRTIO_NET.lock(&node);
        let Some(state) = guard[unit].as_mut() else { return };
        let isr = io::read_reg8(&state.isr, 0);
        let mut retired_tx = 0u32;
        if isr & virtio::VIRTIO_ISR_QUEUE != 0 {
            for _ in 0..DRAIN_CAP {
                match state.tx.next_used() {
                    None => break,
                    Some(Ok(_used)) => {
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
    if tx_retired > 0 {
        port::devether::tx_retired();
    }

    let mut rx_retired = 0u32;
    if isr & virtio::VIRTIO_ISR_QUEUE != 0 {
        enum RxStep {
            Copied(usize),
            Skip,
            Stop,
        }
        let mut frame_buf = [0u8; RX_INGRESS_CAP];
        for _ in 0..DRAIN_CAP {
            let step = {
                let mut guard = VIRTIO_NET.lock(&node);
                let Some(state) = guard[unit].as_mut() else { break };
                match state.rx.next_used() {
                    None => RxStep::Stop,
                    Some(Ok(used)) => {
                        rx_retired += 1;
                        let frame_len = virtio::virtio_net_frame_len(used.len) as usize;
                        let pa = state.rx_buf_pa[used.slot as usize];
                        let over_cap = frame_len > frame_buf.len();
                        if over_cap {
                            state.faults += 1;
                            if state.faults == 1 {
                                iprintln!(
                                    "virtio-net: device fault: rx frame {frame_len} over cap"
                                );
                            }
                        } else {
                            // SAFETY: the page is mapped at KZERO+PA,
                            // driver-owned, and the device finished with it
                            // (the acquire fence inside next_used orders the
                            // read); frame_len is bounded by the buffer.
                            let frame = unsafe {
                                core::slice::from_raw_parts(
                                    (KZERO as usize
                                        + pa as usize
                                        + virtio::virtio_net_frame_offset())
                                        as *const u8,
                                    frame_len,
                                )
                            };
                            frame_buf[..frame_len].copy_from_slice(frame);
                        }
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
                RxStep::Copied(len) => port::devether::rx_ingress_if(unit, &frame_buf[..len]),
                RxStep::Skip => {}
                RxStep::Stop => break,
            }
        }
        if rx_retired > 0 {
            {
                let mut guard = VIRTIO_NET.lock(&node);
                if let Some(state) = guard[unit].as_mut() {
                    state.counters.nintr[virtio::VIRTIO_NET_QUEUE_RX as usize] += 1;
                }
            }
            #[cfg(dev_ip)]
            port::devip::note_rx_pending();
        }
        {
            let mut guard = VIRTIO_NET.lock(&node);
            if let Some(state) = guard[unit].as_mut() {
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
                    Err(_) => {}
                }
            }
        }
    }

    if isr & virtio::VIRTIO_ISR_CONFIG == 0 {
        return;
    }
    let status = {
        let mut guard = VIRTIO_NET.lock(&node);
        let Some(state) = guard[unit].as_mut() else { return };
        if !state.link_reported {
            state.link_reported = true;
            let status = io::read_reg16(&state.devcfg, 6);
            iprintln!("virtio-net: link {}", if status & 1 != 0 { "up" } else { "down" });
        }
        io::read_reg16(&state.devcfg, 6)
    };
    port::devether::on_link_change_if(unit, status & virtio::VIRTIO_NET_S_LINK_UP != 0);
}

// Each virtio-blk unit uses the DTB's 64-bit MMIO window for BAR4. Bound
// capabilities to that BAR and arm the discovered INTID only after
// publishing the queue and driver operations.
// ---------------------------------------------------------------------------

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

/// WR-01 (17-04), x86_64's rule: the queue's notify write (a u16 at
/// notify_off within the notify cap) must land inside the cap's declared
/// length — a device advertising a short notify region faults at the
/// first notify.  Pure: pinned beside the bind.
#[cfg(any(test, dev_sd, dev_gpu, dev_vport, dev_audio, dev_gpu))]
fn notify_reachable(notify_off: usize, notify_len: u32) -> bool {
    notify_off + 2 <= notify_len as usize
}

/// How far apart the disks' BAR4s sit in the DTB's 64-bit MMIO window,
/// and how far the first sits past the NIC's own (the window's base): one
/// 64 KiB step a disk, the first free one.
#[cfg(any(test, dev_sd))]
const BLK_BAR_STRIDE: u64 = 64 << 10;

/// The BAR4 the bind gives disk `n` of the walk: the window's base plus
/// `n + 1` strides.  `None` when the disk cannot have one there — a BAR
/// larger than the stride (two disks' would overlap), one the base is not
/// aligned to, a BAR that runs past the window's end, or a step past a
/// u64.  The disk is then not bound, loudly.  Pure: pinned beside the
/// bind.
#[cfg(any(test, dev_sd))]
fn blk_bar_at(win_base: u64, win_size: u64, n: u64, bar_size: u64) -> Option<u64> {
    if bar_size == 0 || bar_size > BLK_BAR_STRIDE {
        return None;
    }
    let at = win_base.checked_add((n.checked_add(1)?).checked_mul(BLK_BAR_STRIDE)?)?;
    let inside = at.checked_add(bar_size)? <= win_base.checked_add(win_size)?;
    (inside && at % bar_size == 0).then_some(at)
}

/// Which virtio handlers an interrupt on `intid` must run: whether the
/// NIC sits on the line and the bitmask of bound disk units that do.
/// PCI INTx lines are shared — qemu virt's slot-mod-4 routing puts the
/// NIC (slot 1) and a disk in slot 5 on one GIC INTID — and a level line
/// stays asserted until every device on it is acked.  Pure: pinned beside
/// the handler.
#[cfg(any(test, dev_ether, dev_sd))]
fn virtio_irq_mask(intids: &[u32], intid: u32) -> u32 {
    if intid == 0 {
        return 0;
    }
    let mut units = 0u32;
    for (unit, &bound) in intids.iter().enumerate() {
        if bound != 0 && bound == intid {
            units |= 1 << unit;
        }
    }
    units
}

#[cfg(test)]
fn virtio_irq_targets(net_intid: u32, blk_intids: &[u32], intid: u32) -> (bool, u32) {
    (
        virtio_irq_mask(&[net_intid], intid) != 0,
        virtio_irq_mask(blk_intids, intid),
    )
}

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
    /// True when the unit is served by the NVMe backend instead of
    /// virtio-blk; the shared `#S` ops dispatch on it.
    pub nvme: bool,
}

/// The data page's size: the device's one request is eight sectors.
#[cfg(dev_sd)]
const BLK_DATA_PAGE: usize = virtio::BLK_MAX_SECTORS as usize * virtio::BLK_SECTOR as usize;

/// One bound disk.
#[cfg(dev_sd)]
struct BlkDisk {
    queue: BlkQueue<VolatileMem>,
    /// The ISR byte's window: the handler's FIRST read.
    isr: VirtRange,
    /// The notify window.
    notify: VolatileMem,
    notify_off: usize,
    /// The data page, physical: the driver's while no request is
    /// outstanding, the device's in between.
    data_pa: u64,
    /// Device faults seen (T-07-12): the first is printed.
    faults: u32,
}

/// Serialize queue access under BlkIrq (91). Release it before allocating
/// pages (PageAlloc, 70) or reporting completions to #S (also BlkIrq).
#[cfg(dev_sd)]
static VIRTIO_BLK: IrqSpinLock<[Option<BlkDisk>; MAX_BLK_DEVICES]> =
    IrqSpinLock::new("virtio_blk", LockRank::BlkIrq, [const { None }; MAX_BLK_DEVICES]);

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
        nvme: false,
    }; MAX_BLK_DEVICES],
);

/// Each bound disk's GIC INTID (0 = no disk at that unit), one cell a
/// disk's route in the NIC's `VIRTIO_NET_INTID` discipline: written once
/// at bind, read lock-free from the trap dispatch thereafter.
#[cfg(dev_sd)]
static VIRTIO_BLK_INTIDS: SyncUnsafeCell<[u32; MAX_BLK_DEVICES]> =
    SyncUnsafeCell::new([0; MAX_BLK_DEVICES]);

/// Each bound NVMe unit's interrupt-map INTID (0 = none), recorded at bind
/// for the polled driver's evidence surface.  The controller's INTx is
/// masked at the PCI command register; completions are polled.
#[cfg(dev_sd)]
static NVME_INTIDS: SyncUnsafeCell<[u32; MAX_BLK_DEVICES]> =
    SyncUnsafeCell::new([0; MAX_BLK_DEVICES]);

/// Whether `intid` belongs to the bound NIC, a bound disk, or both:
/// trap.rs's dispatch asks this of every INTID it has not placed.
#[cfg(any(dev_ether, dev_sd))]
pub fn is_virtio_irq_intid(intid: u32) -> bool {
    if intid == 0 {
        return false;
    }
    #[cfg(dev_ether)]
    let net_ids = {
        // SAFETY: write-once at bind, before the first gic::enable; read
        // lock-free from IRQ context.
        unsafe { *VIRTIO_NET_INTIDS.get() }
    };
    #[cfg(dev_ether)]
    let nets = virtio_irq_mask(&net_ids, intid);
    #[cfg(not(dev_ether))]
    let nets = 0;
    #[cfg(dev_sd)]
    let intids = {
        // SAFETY: write-once at bind (boot context, in the arming window,
        // before the IRQ unmask paths); read lock-free thereafter.
        unsafe { *VIRTIO_BLK_INTIDS.get() }
    };
    #[cfg(dev_sd)]
    let blk: &[u32] = &intids;
    #[cfg(not(dev_sd))]
    let blk: &[u32] = &[];
    let disks = virtio_irq_mask(blk, intid);
    nets != 0 || disks != 0
}

/// Run every virtio handler whose device sits on `intid` — the NIC and
/// each bound disk sharing the line.  A shared level-triggered line needs
/// every device's ISR read-to-ack; handling only the first leaves the
/// line asserted and re-fires the interrupt forever.
#[cfg(any(dev_ether, dev_sd))]
pub fn dispatch_virtio_irq(intid: u32) {
    #[cfg(dev_ether)]
    let net_ids = {
        // SAFETY: write-once at bind, before the first gic::enable; read
        // lock-free from IRQ context.
        unsafe { *VIRTIO_NET_INTIDS.get() }
    };
    #[cfg(dev_ether)]
    let mut nets = virtio_irq_mask(&net_ids, intid);
    #[cfg(not(dev_ether))]
    let mut nets = 0u32;
    #[cfg(dev_sd)]
    let intids = {
        // SAFETY: write-once at bind, before the first gic::enable; read
        // lock-free from IRQ context.
        unsafe { *VIRTIO_BLK_INTIDS.get() }
    };
    #[cfg(dev_sd)]
    let blk: &[u32] = &intids;
    #[cfg(not(dev_sd))]
    let blk: &[u32] = &[];
    let mut disks = virtio_irq_mask(blk, intid);
    #[cfg(dev_ether)]
    while nets != 0 {
        let unit = nets.trailing_zeros() as usize;
        nets &= nets - 1;
        virtio_net_irq(unit);
    }
    #[cfg(not(dev_ether))]
    let _ = &mut nets;
    #[cfg(dev_sd)]
    while disks != 0 {
        let unit = disks.trailing_zeros() as usize;
        disks &= disks - 1;
        virtio_blk_irq_one(unit);
    }
    #[cfg(not(dev_sd))]
    let _ = &mut disks;
}

/// Bind every virtio-blk disk the walk found.  Called from main9's virt
/// IRQ-arming window under cfg(dev_sd), after the NIC's bind: each disk's
/// whole bring-up runs with interrupts masked, and its `gic::enable` —
/// the unmask — lands inside the window too.  Tolerant-kernel posture, a
/// disk at a time: one that fails is a loud line and no unit; the others
/// bind.
#[cfg(dev_sd)]
pub fn bind_virtio_blk(dt: &DeviceTree) {
    if let Err(msg) = bind_blk_inner(dt) {
        println!("virtio-blk: bind failed: {msg}");
    }
}

#[cfg(dev_sd)]
fn bind_blk_inner(dt: &DeviceTree) -> port::Result<()> {
    // SAFETY: the discovery cell's publish-once discipline (written once
    // by discover_and_print, earlier in this same boot context).
    let found = unsafe { &*PCI_BLK_DISCOVERY.get() };
    let Some((disc, ecam)) = found.as_ref() else {
        println!("virtio-blk: no discovery — bind skipped");
        return Ok(());
    };
    // SAFETY: as PCI_BLK_DISCOVERY — written once by discover_and_print
    // before the storage bind in this boot context.
    let nvme_found = unsafe { &*PCI_NVME_DISCOVERY.get() };
    let empty_nvme = [None; MAX_NVME_DEVICES];
    let nvme_disc: &[Option<NvmeDiscovery>; MAX_NVME_DEVICES] = match nvme_found.as_ref() {
        Some((nvme, _)) => nvme,
        None => &empty_nvme,
    };
    if disc.iter().all(Option::is_none) && nvme_disc.iter().all(Option::is_none) {
        println!("#S: virtio-blk: no disk in discovery — no unit");
        return Ok(());
    }
    // The window every BAR is assigned from: read from the DTB, never a
    // constant (the NIC's rule).
    let node = dt
        .find_device_type("pci")
        .next()
        .or_else(|| dt.find_compatible("pci-host-ecam-generic").next())
        .ok_or("no pci node in dtb")?;
    let (win_base, win_size) =
        mmio64_window(dt, node).ok_or("no 64-bit mmio window in dtb ranges")?;

    let mut facts = [BlkFacts {
        sectors: 0,
        flush_after_write: false,
        durability: port::devsd::SdDurability::Unsupported,
        read_only: false,
        discard: false,
        nvme: false,
    }; MAX_BLK_DEVICES];
    let mut intids = [0u32; MAX_BLK_DEVICES];
    let mut nvme_intids = [0u32; MAX_BLK_DEVICES];
    let mut units = 0usize;
    let mut virtio_units = 0usize;
    for (n, d) in disc.iter().flatten().enumerate() {
        if units >= MAX_BLK_DEVICES {
            println!(
                "virtio-blk: disk {:04x} at 00:{:02x}.0 is past the {MAX_BLK_DEVICES} units this kernel binds — skipped",
                d.device, d.dev
            );
            continue;
        }
        match bind_one(ecam, d, n, win_base, win_size) {
            Ok((state, f, intid)) => {
                {
                    // The one write under the lock: the state was built
                    // outside it, as its page allocations take PageAlloc —
                    // a rank below this lock's.
                    let lock = LockNode::new();
                    VIRTIO_BLK.lock(&lock)[units] = Some(state);
                }
                println!(
                    "#S/sdF{units}: virtio-blk: {} sectors ({} MiB){}, {}",
                    f.sectors,
                    (f.sectors * u64::from(virtio::BLK_SECTOR)) >> 20,
                    if f.read_only { ", read-only" } else { "" },
                    if f.flush_after_write { "a flush after every write" } else { "write-through" }
                );
                facts[units] = f;
                intids[units] = intid;
                units += 1;
                virtio_units += 1;
            }
            Err(msg) => println!(
                "virtio-blk: disk {:04x} at 00:{:02x}.0: not bound: {msg}",
                d.device, d.dev
            ),
        }
    }
    if virtio_units > 0 {
        println!(
            "virtio-blk: {virtio_units} {} bound",
            if virtio_units == 1 { "disk" } else { "disks" }
        );
    }
    let mut nvme_units = 0usize;
    for (n, d) in nvme_disc.iter().flatten().enumerate() {
        if units >= MAX_BLK_DEVICES {
            println!(
                "nvme: controller {:04x}:{:04x} at 00:{:02x}.0 is past the {MAX_BLK_DEVICES} units this kernel binds — skipped",
                d.vendor, d.device, d.dev
            );
            continue;
        }
        match bind_nvme_one(ecam, d, n, win_base, win_size) {
            Ok((state, f, intid)) => {
                {
                    let lock = LockNode::new();
                    NVME.lock(&lock)[units] = Some(state);
                }
                println!(
                    "#S/sdF{units}: nvme: {} sectors ({} MiB){}, {}",
                    f.sectors,
                    (f.sectors * u64::from(virtio::BLK_SECTOR)) >> 20,
                    if f.read_only { ", read-only" } else { "" },
                    if f.flush_after_write { "a flush after every write" } else { "write-through" }
                );
                facts[units] = f;
                nvme_intids[units] = intid;
                units += 1;
                nvme_units += 1;
            }
            Err(msg) => println!(
                "nvme: controller {:04x}:{:04x} at 00:{:02x}.0: not bound: {msg}",
                d.vendor, d.device, d.dev
            ),
        }
    }
    if nvme_units > 0 {
        println!("nvme: {nvme_units} {} bound", if nvme_units == 1 { "disk" } else { "disks" });
    }
    if units == 0 {
        return Ok(());
    }
    // SAFETY: publish-once — IRQs are masked here, before #S's publication
    // reads it and long before the unmask paths.
    unsafe {
        *BLK_FACTS.get() = facts;
        *NVME_INTIDS.get() = nvme_intids;
    }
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
    // SAFETY: publish-once — IRQs are masked, before the first
    // gic::enable and before the unmask paths, so no IRQ reader can
    // observe a torn write; the cell is never written again.
    unsafe {
        *VIRTIO_BLK_INTIDS.get() = intids;
    }
    for (unit, &intid) in intids[..units].iter().enumerate() {
        if intid == 0 {
            continue;
        }
        super::gic::enable(intid, 0xA0);
        println!("virtio-blk: sdF{unit}: interrupt intid {intid} armed");
    }
    for (unit, &intid) in nvme_intids[..units].iter().enumerate() {
        if intid != 0 {
            println!("nvme: sdF{unit}: interrupt intid {intid} wired from interrupt-map (polled)");
        }
    }
    Ok(())
}

/// One disk's bind: x86_64's `bind_one` in this arch's shape.  Everything
/// runs before the lock is taken — the five pages it allocates take
/// PageAlloc, a rank below the state's lock — and the state the lock then
/// stores is whole.  Every failure is a named error, which the caller
/// prints and goes on to the next disk.  Returns the state, `#S`'s facts
/// of the disk, and its INTID.
#[cfg(dev_sd)]
fn bind_one(
    ecam: &VirtRange,
    d: &VirtioBlkDiscovery,
    n: usize,
    win_base: u64,
    win_size: u64,
) -> port::Result<(BlkDisk, BlkFacts, u32)> {
    let cfg = (d.dev as usize) << 15;

    // BAR4: size it (the all-ones mask/restore, T-07-09), then its slot in
    // the DTB's 64-bit window, then enable Memory Space + Bus Master
    // explicitly (Pitfall N3: qemu's modern path never auto-enables
    // bus-master).  An address the disk cannot have there leaves nothing
    // to assign: the disk is not bound, and says so.
    let (bar_size, _bar_orig) = size_bar64(ecam, cfg, PCI_OFF_BAR4);
    if bar_size == 0 || bar_size > (16 << 20) {
        return Err("bar4 size implausible (device fault)");
    }
    let bar_pa = blk_bar_at(win_base, win_size, n as u64, bar_size)
        .ok_or("no address for the disk's bar4 in the 64-bit mmio window at its size")?;
    let cmd = io::read_reg16(ecam, cfg + PCI_OFF_COMMAND);
    // The memory decode is off across the assignment.  A 64-bit BAR takes
    // its address in two writes, and between them it answers at the old
    // high half over the new low one; with the decode on that middle
    // address is mapped for a moment, on whatever device sits there
    // (x86_64 measured qemu leaving over it).  With the decode off no
    // address but the last is ever mapped.
    io::write_reg16(ecam, cfg + PCI_OFF_COMMAND, cmd & !PCI_COMMAND_MEMORY);
    io::write_reg(ecam, cfg + PCI_OFF_BAR4, bar_pa as u32);
    io::write_reg(ecam, cfg + PCI_OFF_BAR4 + 4, (bar_pa >> 32) as u32);
    io::write_reg16(ecam, cfg + PCI_OFF_COMMAND, cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER);
    // Pitfall N3 sanity: the BAR readback — a silent mismatch here is the
    // DMA dead zone's first symptom.
    let rb = (u64::from(read_reg(ecam, cfg + PCI_OFF_BAR4 + 4)) << 32)
        | (u64::from(read_reg(ecam, cfg + PCI_OFF_BAR4)) & !0xF);
    println!("pci: bar4 pa {bar_pa:#x} size {bar_size:#x} readback {rb:#x}");
    if rb != bar_pa {
        return Err("bar4 readback mismatch");
    }

    // Map the assigned BAR as device memory; the capability walk then
    // runs over the config space and each cap's (bar, offset, length) is
    // bounds-checked against the BAR size BEFORE the region is trusted
    // (T-07-11 — a lying cap aborts the bind loudly).
    let bar_phys = PhysRange::with_pa_len(PhysAddr::new(bar_pa), bar_size as usize);
    let bar4 = match map_device_register("virtblkbar4", bar_phys, vm::PageSize::Page4K) {
        Ok(vr) => vr,
        Err(msg) => {
            println!("virtio-blk: can't map bar4 {msg:?}");
            return Err("bar4 map failed");
        }
    };
    let ecam_cfg = EcamCfg { range: ecam.clone(), base: cfg };
    let caps = virtio::Caps::parse(&ecam_cfg)?;
    // The disk's extents with the capacity in reach (8), then this arch's
    // own bar4-only rule for the caps.
    check_blk_cap_extents(&caps, bar_size, 8)?;
    for t in [caps.common, caps.notify, caps.isr] {
        if t.bar != 4 {
            return Err("virtio: capability outside bar4 (unsupported)");
        }
    }
    let device = match caps.device {
        Some(d) if d.bar == 4 => d,
        _ => return Err("virtio: no usable device config capability"),
    };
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

    let at = |off: u32, len: u32| VirtRange::with_len(bar4.start() + off as usize, len as usize);
    let common = Regs { range: at(caps.common.offset, caps.common.length) };
    let isr = at(caps.isr.offset, caps.isr.length);
    let devcfg = Regs { range: at(device.offset, device.length) };
    let notify = VolatileMem { range: at(caps.notify.offset, caps.notify.length) };

    // The §3.1.1 machine with virtio-blk's mask: FLUSH|CONFIG_WCE|RO when
    // offered, and nothing else (no BLK_SIZE, TOPOLOGY, MQ, DISCARD).  A
    // rejecting device is left FAILED and the Err propagates to the loud
    // not-bound line.
    let negotiated = virtio::negotiate_with(
        &common,
        drivers::virtio::FeatureMask { lo: virtio::BLK_ACCEPT_LO, hi: 0 },
    )?;
    // The audit pair: offered AND negotiated (the device_feature registers
    // are RO — the re-read after negotiation returns the offered windows).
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

    // The queue (§4.1.5.1.3): its size as offered (accepted, never
    // downsized; the one-page-a-part bound is checked honestly), five
    // pages — the ring's three, the header and status, the data — then the
    // addresses, the notify offset's reach, and queue_enable LAST.
    let qsize = virtio::queue_size(&common, virtio::VIRTIO_BLK_QUEUE);
    if qsize == 0 {
        return Err("virtio: queue absent (queue_size 0)");
    }
    // One 4 KiB page per part: desc 16×qsize, avail 6+2×qsize, used
    // 6+8×qsize (qsize ≤ MAX_QSIZE=256 keeps each within a page — desc
    // fills it exactly at 256).
    let desc_bytes = 16 * qsize as usize;
    let avail_bytes = 6 + 2 * qsize as usize;
    let used_bytes = 6 + 8 * qsize as usize;
    if desc_bytes > PAGE_SIZE_4K || avail_bytes > PAGE_SIZE_4K || used_bytes > PAGE_SIZE_4K {
        return Err("virtio: queue size spills a page (unsupported)");
    }
    let (desc_pa, desc_vr) = alloc_ring_page("virtblkdesc")?;
    let (avail_pa, avail_vr) = alloc_ring_page("virtblkavail")?;
    let (used_pa, used_vr) = alloc_ring_page("virtblkused")?;
    let (hdr_pa, hdr_vr) = alloc_ring_page("virtblkhdr")?;
    let (data_pa, _data_vr) = alloc_ring_page("virtblkdata")?;
    let queue = BlkQueue::new(
        VolatileMem { range: desc_vr },
        VolatileMem { range: avail_vr },
        VolatileMem { range: used_vr },
        VolatileMem { range: hdr_vr },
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

    let state = BlkDisk { queue, isr, notify, notify_off, data_pa, faults: 0 };
    Ok((
        state,
        BlkFacts {
            sectors: config.capacity,
            flush_after_write,
            durability,
            read_only: negotiated.has(virtio::VIRTIO_BLK_F_RO),
            discard: negotiated.has(virtio::VIRTIO_BLK_F_DISCARD),
            nvme: false,
        },
        32 + d.spi,
    ))
}

// ---------------------------------------------------------------------------
// NVMe Express bind (class 01:08:02) — the DTB ECAM walk's second disk
// transport, sized/assigned from the same `ranges` 64-bit window and
// routed through the same `interrupt-map`, with `drivers::nvme` polled
// behind `#S`.
// ---------------------------------------------------------------------------

/// The NVMe controllers' BAR0 slot past the 64-bit window's base: clear of
/// the NIC, the virtio-blk disks' 64 KiB steps, the GPU (16 MiB), the
/// console (32 MiB), the sound device (48 MiB) and the input devices
/// (64/80 MiB).
#[cfg(any(test, dev_sd))]
const NVME_BAR_OFFSET: u64 = 8 << 20;
/// One controller's BAR0 stride in the window (covers the 16 KiB qemu BAR
/// and larger controller windows up to 256 KiB).
#[cfg(any(test, dev_sd))]
const NVME_BAR_STRIDE: u64 = 256 << 10;
/// NVMe INTMS: write 1 bits to mask the corresponding interrupt vectors.
#[cfg(dev_sd)]
const NVME_REG_INTMS: usize = 0x0c;

/// Place controller `index`'s BAR0 in the DTB's 64-bit MMIO window: its
/// own stride past the window base, size-aligned and inside the window.
/// `None` when the BAR is zero, not a power of two, larger than a stride,
/// or does not fit.  Pure: pinned beside the bind.
#[cfg(any(test, dev_sd))]
fn nvme_bar_at(win_base: u64, win_size: u64, index: usize, bar_size: u64) -> Option<u64> {
    if bar_size == 0 || !bar_size.is_power_of_two() || bar_size > NVME_BAR_STRIDE {
        return None;
    }
    let start = win_base
        .checked_add(NVME_BAR_OFFSET)?
        .checked_add((index as u64).checked_mul(NVME_BAR_STRIDE)?)?;
    let at = start.checked_add(bar_size - 1)? & !(bar_size - 1);
    let inside = at.checked_add(bar_size)? <= win_base.checked_add(win_size)?;
    (inside && at.is_multiple_of(bar_size)).then_some(at)
}

/// Size BAR0 from ECAM config space, supporting both 32-bit and 64-bit
/// memory BARs (all-ones mask/restore, T-07-09).  Returns
/// `(size_bytes, original_value, is_64_bit)`.
#[cfg(dev_sd)]
fn size_nvme_bar(ecam: &VirtRange, cfg: usize) -> port::Result<(u64, u64, bool)> {
    let orig_lo = read_reg(ecam, cfg + PCI_OFF_BAR0);
    if orig_lo & 0x1 != 0 {
        return Err("bar0 is not a memory bar");
    }
    if bar_is_64(orig_lo) {
        let (size, orig) = size_bar64(ecam, cfg, PCI_OFF_BAR0);
        Ok((size, orig, true))
    } else {
        io::write_reg(ecam, cfg + PCI_OFF_BAR0, !0);
        let mask = read_reg(ecam, cfg + PCI_OFF_BAR0);
        io::write_reg(ecam, cfg + PCI_OFF_BAR0, orig_lo);
        let size = u64::from((!(mask & !0xF)).wrapping_add(1));
        Ok((size, u64::from(orig_lo), false))
    }
}

/// The mapped BAR0 MMIO window: `drivers::nvme::NvmeRegs` over the MMIO
/// helpers (volatile 32/64-bit accesses).
#[cfg(dev_sd)]
struct NvmeBar {
    range: VirtRange,
}

#[cfg(dev_sd)]
impl drivers::nvme::NvmeRegs for NvmeBar {
    fn read32(&self, off: usize) -> u32 {
        io::read_reg(&self.range, off)
    }
    fn write32(&self, off: usize, val: u32) {
        io::write_reg(&self.range, off, val)
    }
    fn read64(&self, off: usize) -> u64 {
        io::read_reg64(&self.range, off)
    }
    fn write64(&self, off: usize, val: u64) {
        io::write_reg64(&self.range, off, val)
    }
}

/// The NVMe driver's DMA seam over pages mapped at KZERO + PA.  Every
/// queue, identify, PRP-list and data buffer this driver hands the
/// controller is owned here; accesses are bounds-checked against those
/// buffers before touching the alias.
#[cfg(dev_sd)]
#[derive(Clone, Copy)]
struct VirtNvmeDma {
    admin_sq: u64,
    admin_cq: u64,
    io_sq: u64,
    io_cq: u64,
    identify: u64,
    prp_list: u64,
    data: u64,
}

#[cfg(dev_sd)]
impl VirtNvmeDma {
    /// Translate a DMA physical address/len to its KZERO alias, asserting
    /// the whole range lies in one of the driver-owned DMA buffers.
    fn resolve(&self, phys: u64, len: usize) -> *mut u8 {
        let end = phys.checked_add(len as u64).expect("nvme: dma address overflow");
        let owned = [
            (self.admin_sq, drivers::nvme::ADMIN_SQ_BYTES),
            (self.admin_cq, drivers::nvme::ADMIN_CQ_BYTES),
            (self.io_sq, drivers::nvme::IO_SQ_BYTES),
            (self.io_cq, drivers::nvme::IO_CQ_BYTES),
            (self.identify, drivers::nvme::IDENTIFY_BYTES),
            (self.prp_list, drivers::nvme::PRP_LIST_BYTES),
            (self.data, drivers::nvme::DATA_BUFFER_SIZE),
        ];
        let in_range = owned
            .iter()
            .any(|&(base, size)| phys >= base && end <= base.saturating_add(size as u64));
        assert!(in_range, "nvme: dma access outside owned buffers ({phys:#x} + {len:#x})");
        (KZERO + phys as usize) as *mut u8
    }
}

#[cfg(dev_sd)]
impl drivers::nvme::NvmeDma for VirtNvmeDma {
    fn admin_sq_phys(&self) -> u64 {
        self.admin_sq
    }
    fn admin_cq_phys(&self) -> u64 {
        self.admin_cq
    }
    fn io_sq_phys(&self) -> u64 {
        self.io_sq
    }
    fn io_cq_phys(&self) -> u64 {
        self.io_cq
    }
    fn identify_phys(&self) -> u64 {
        self.identify
    }
    fn prp_list_phys(&self) -> u64 {
        self.prp_list
    }
    fn data_phys(&self) -> u64 {
        self.data
    }

    fn read_u8(&self, phys: u64, off: usize) -> u8 {
        let ptr = self.resolve(phys + off as u64, 1);
        // SAFETY: resolve checked the byte lies in a mapped driver-owned
        // DMA buffer at KZERO + PA; volatile reads observe device writes.
        unsafe { core::ptr::read_volatile(ptr) }
    }

    fn write_u8(&self, phys: u64, off: usize, val: u8) {
        let ptr = self.resolve(phys + off as u64, 1);
        // SAFETY: resolve checked the byte lies in a mapped driver-owned
        // DMA buffer at KZERO + PA; volatile writes are ordered by the
        // driver's device/cpu sync and fences.
        unsafe { core::ptr::write_volatile(ptr, val) }
    }

    fn read_bytes(&self, phys: u64, off: usize, out: &mut [u8]) {
        if out.is_empty() {
            return;
        }
        let ptr = self.resolve(phys + off as u64, out.len());
        // SAFETY: resolve checked the whole range lies in a mapped
        // driver-owned DMA buffer; the destination is a live slice and
        // the two ranges do not overlap.
        unsafe { core::ptr::copy_nonoverlapping(ptr, out.as_mut_ptr(), out.len()) };
    }

    fn write_bytes(&self, phys: u64, off: usize, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let addr = phys + off as u64;
        let ptr = self.resolve(addr, data.len());
        // drivers::nvme's CREATE_IO_CQ/CREATE_IO_SQ SQEs place QID/QSIZE in
        // the opposite CDW10 halves from NVMe 1.4 §5.3/§5.4; translate the
        // two admin commands at this platform seam until the portable
        // driver's layout is fixed (follow-up; port/ is outside this
        // track's owned files).
        if data.len() == drivers::nvme::SQE_SIZE
            && addr >= self.admin_sq
            && addr + drivers::nvme::SQE_SIZE as u64
                <= self.admin_sq + drivers::nvme::ADMIN_SQ_BYTES as u64
            && matches!(
                data[0],
                drivers::nvme::ADMIN_OP_CREATE_CQ | drivers::nvme::ADMIN_OP_CREATE_SQ
            )
            && u32::from_le_bytes([data[40], data[41], data[42], data[43]])
                == ((u32::from(drivers::nvme::IO_QUEUE_ID) << 16)
                    | u32::from(drivers::nvme::IO_QUEUE_DEPTH - 1))
        {
            let mut fixed = [0u8; drivers::nvme::SQE_SIZE];
            fixed.copy_from_slice(data);
            for i in 0..2 {
                fixed.swap(40 + i, 42 + i);
            }
            // SAFETY: resolve checked the 64-byte range lies in the
            // driver-owned admin SQ buffer; fixed is a live 64-byte array.
            unsafe {
                core::ptr::copy_nonoverlapping(fixed.as_ptr(), ptr, drivers::nvme::SQE_SIZE)
            };
            return;
        }
        // SAFETY: resolve checked the whole range lies in a mapped
        // driver-owned DMA buffer; the source is a live slice and the
        // two ranges do not overlap.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len()) };
    }

    fn sync_for_device(&self, phys: u64, len: usize) {
        let _ = self.resolve(phys, len);
        #[cfg(any(dev_exec, dev_gpu, platform = "raspi4b"))]
        crate::cache::clean_invalidate_range(KZERO + phys as usize, len);
        #[cfg(not(any(dev_exec, dev_gpu, platform = "raspi4b")))]
        let _ = (phys, len);
    }

    fn sync_for_cpu(&self, phys: u64, len: usize) {
        let _ = self.resolve(phys, len);
        #[cfg(any(dev_exec, dev_gpu, platform = "raspi4b"))]
        crate::cache::clean_invalidate_range(KZERO + phys as usize, len);
        #[cfg(not(any(dev_exec, dev_gpu, platform = "raspi4b")))]
        let _ = (phys, len);
    }
}

/// Allocate the NVMe driver's DMA memory: one zeroed page per queue,
/// identify and PRP-list buffer, plus a physically contiguous 16-page
/// data buffer (drivers::nvme's PRP builder assumes the data buffer's pages
/// are contiguous).  All are mapped Normal at KZERO + PA for the boot.
#[cfg(dev_sd)]
fn alloc_nvme_dma() -> port::Result<VirtNvmeDma> {
    let (admin_sq, _) = alloc_ring_page("nvmesq")?;
    let (admin_cq, _) = alloc_ring_page("nvmecq")?;
    let (io_sq, _) = alloc_ring_page("nvmeiosq")?;
    let (io_cq, _) = alloc_ring_page("nvmeiocq")?;
    let (identify, _) = alloc_ring_page("nvmeident")?;
    let (prp_list, _) = alloc_ring_page("nvmeprp")?;
    let data_va = crate::pagealloc::heap_extent(drivers::nvme::DATA_BUFFER_SIZE)
        .ok_or("nvme: contiguous data buffer allocation failed")?;
    let data = (data_va - KZERO) as u64;
    Ok(VirtNvmeDma { admin_sq, admin_cq, io_sq, io_cq, identify, prp_list, data })
}

/// One bound NVMe controller.  The polled post completes synchronously and
/// leaves the outcome for `#S`'s `poll` op to retire (the raspi4b SD
/// driver's shape): `pending_ok` is the one-shot completion slot and
/// `drain_seq` advances so `#S` can prove its completion belongs to its
/// request.
#[cfg(dev_sd)]
struct NvmeUnit {
    controller: drivers::nvme::NvmeController<NvmeBar, VirtNvmeDma>,
    pending_ok: Option<bool>,
    drain_seq: u16,
    faults: u32,
}

/// Serialize NVMe controller access under BlkIrq (91), the virtio-blk
/// disks' lock.  No allocation happens under it: drivers::nvme's read,
/// write and flush paths allocate nothing.
#[cfg(dev_sd)]
static NVME: IrqSpinLock<[Option<NvmeUnit>; MAX_BLK_DEVICES]> =
    IrqSpinLock::new("nvme", LockRank::BlkIrq, [const { None }; MAX_BLK_DEVICES]);

/// One NVMe controller's bind: BAR0 sizing/assignment from the DTB window
/// (never a constant), config-space decode + bus-master enable (INTx
/// masked: the driver polls), BAR0 mapping, DMA allocation, controller
/// bring-up through `drivers::nvme::NvmeController::init`, and the `#S`
/// facts.  Returns the state, `#S`'s facts and the interrupt-map INTID.
#[cfg(dev_sd)]
fn bind_nvme_one(
    ecam: &VirtRange,
    d: &NvmeDiscovery,
    n: usize,
    win_base: u64,
    win_size: u64,
) -> port::Result<(NvmeUnit, BlkFacts, u32)> {
    let cfg = (d.dev as usize) << 15;
    let (bar_size, _bar_orig, is_64) = size_nvme_bar(ecam, cfg)?;
    if bar_size == 0 || bar_size > NVME_BAR_STRIDE {
        return Err("bar0 size implausible (device fault)");
    }
    let bar_pa = nvme_bar_at(win_base, win_size, n, bar_size)
        .ok_or("no address for the controller's bar0 in the 64-bit mmio window at its size")?;
    if !is_64 && bar_pa > u64::from(u32::MAX) {
        return Err("bar0 is 32-bit but the assigned address exceeds 32 bits");
    }
    let cmd = io::read_reg16(ecam, cfg + PCI_OFF_COMMAND);
    // Disable memory decode across the BAR assignment (the virtio-blk
    // rule: a 64-bit BAR answers at an intermediate address while its two
    // halves are written).
    io::write_reg16(ecam, cfg + PCI_OFF_COMMAND, cmd & !PCI_COMMAND_MEMORY);
    io::write_reg(ecam, cfg + PCI_OFF_BAR0, bar_pa as u32);
    if is_64 {
        io::write_reg(ecam, cfg + PCI_OFF_BAR0 + 4, (bar_pa >> 32) as u32);
    }
    io::write_reg16(
        ecam,
        cfg + PCI_OFF_COMMAND,
        cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER | PCI_COMMAND_INTX_DISABLE,
    );
    let rb = if is_64 {
        (u64::from(read_reg(ecam, cfg + PCI_OFF_BAR0 + 4)) << 32)
            | u64::from(read_reg(ecam, cfg + PCI_OFF_BAR0) & !0xF)
    } else {
        u64::from(read_reg(ecam, cfg + PCI_OFF_BAR0) & !0xF)
    };
    println!(
        "pci: nvme bar0 pa {bar_pa:#x} size {bar_size:#x} readback {rb:#x}{}",
        if is_64 { " (64-bit)" } else { " (32-bit)" }
    );
    if rb != bar_pa {
        return Err("bar0 readback mismatch");
    }
    let bar_phys = PhysRange::with_pa_len(PhysAddr::new(bar_pa), bar_size as usize);
    let bar0 = match map_device_register("nvmebar0", bar_phys, vm::PageSize::Page4K) {
        Ok(vr) => vr,
        Err(msg) => {
            println!("nvme: can't map bar0 {msg:?}");
            return Err("bar0 map failed");
        }
    };
    let bar = NvmeBar { range: bar0 };
    let dma = alloc_nvme_dma()?;
    let mut controller = drivers::nvme::NvmeController::new(bar, dma)?;
    let version = controller.version();
    println!(
        "nvme: controller {:04x}:{:04x} at 00:{:02x}.0 version {}.{} page size {}",
        d.vendor,
        d.device,
        d.dev,
        (version >> 16) & 0xffff,
        (version >> 8) & 0xff,
        controller.page_size()
    );
    // Mask every controller interrupt vector; the polled driver never
    // unmasks them, and the PCI command also holds INTx disabled.
    drivers::nvme::NvmeRegs::write32(controller.regs(), NVME_REG_INTMS, u32::MAX);
    controller.reset_and_enable()?;
    println!("nvme: controller enabled");
    let info = controller.identify_controller()?;
    println!(
        "nvme: {} serial {} firmware {} mdts {} oncs {:#x}",
        info.model, info.serial, info.firmware, info.mdts, info.oncs
    );
    let ns = controller.identify_namespace(1)?;
    println!("nvme: namespace 1 identified");
    let queues = controller.set_num_queues(1, 1)?;
    println!("nvme: io queues requested -> {queues:#x}");
    controller.create_io_cq()?;
    controller.create_io_sq()?;
    drivers::nvme::NvmeRegs::write32(controller.regs(), NVME_REG_INTMS, u32::MAX);
    println!("nvme: io queues ready");
    if ns.block_size != virtio::BLK_SECTOR {
        println!("nvme: namespace 1 block size {} bytes (only 512 supported)", ns.block_size);
        return Err("nvme: namespace block size unsupported (only 512-byte blocks)");
    }
    println!(
        "nvme: namespace 1 nsze {} block size {} sectors_512 {}",
        ns.nsze, ns.block_size, ns.sectors_512
    );
    let state = NvmeUnit { controller, pending_ok: None, drain_seq: 0, faults: 0 };
    Ok((
        state,
        BlkFacts {
            sectors: ns.sectors_512,
            flush_after_write: true,
            durability: port::devsd::SdDurability::Flush,
            read_only: false,
            discard: false,
            nvme: true,
        },
        32 + d.spi,
    ))
}

// ---------------------------------------------------------------------------
// The driver-ops surface (#S publishes it at bind) + the IRQ handler.
// ---------------------------------------------------------------------------

/// The capacity op: a unit's sectors as the bind read them.
#[cfg(dev_sd)]
fn blk_capacity(unit: usize) -> u64 {
    // SAFETY: publish-once — written by the bind in boot context before
    // #S's publication and the unmask, read-only thereafter.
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

/// Whether a bound unit is served by the NVMe backend.
#[cfg(dev_sd)]
fn unit_is_nvme(unit: usize) -> bool {
    // SAFETY: publish-once — written by the bind before #S's publication
    // and the unmask, read-only thereafter.
    unsafe { (*BLK_FACTS.get()).get(unit).is_some_and(|facts| facts.nvme) }
}

/// The queue's state: whether a request is outstanding, and the used-ring
/// drain position `#S` uses to prove a completion belongs to its request.
#[cfg(dev_sd)]
fn blk_queue_state(unit: usize) -> (bool, u16) {
    if unit_is_nvme(unit) {
        let node = LockNode::new();
        let guard = NVME.lock(&node);
        return guard
            .get(unit)
            .and_then(Option::as_ref)
            .map_or((false, 0), |disk| (disk.pending_ok.is_some(), disk.drain_seq));
    }
    let node = LockNode::new();
    let guard = VIRTIO_BLK.lock(&node);
    guard
        .get(unit)
        .and_then(Option::as_ref)
        .map_or((false, 0), |disk| (disk.queue.is_outstanding(), disk.queue.last_used()))
}

/// Retire a used entry the IRQ did not deliver.
#[cfg(dev_sd)]
fn blk_poll(unit: usize) -> Option<port::Result<()>> {
    if unit_is_nvme(unit) {
        let node = LockNode::new();
        let mut guard = NVME.lock(&node);
        let disk = guard.get_mut(unit).and_then(Option::as_mut)?;
        let ok = disk.pending_ok.take()?;
        disk.drain_seq = disk.drain_seq.wrapping_add(1);
        return Some(if ok { Ok(()) } else { Err(port::devsd::EIO) });
    }
    let node = LockNode::new();
    let mut guard = VIRTIO_BLK.lock(&node);
    let disk = guard.get_mut(unit).and_then(Option::as_mut)?;
    disk.queue.reap().map(|status| status.and_then(virtio::blk_status_result))
}

/// The post op (syscall context; #S guarantees one request at a time a
/// unit): an OUT's bytes into the data page, then the §2.7.13 publication
/// under the disk's lock — against the handler's retire on any CPU.
#[cfg(dev_sd)]
fn blk_post(unit: usize, req: virtio::BlkReq, data: port::devsd::SdData<'_>) -> port::Result<()> {
    if unit_is_nvme(unit) {
        return nvme_post(unit, req, data);
    }
    let node = LockNode::new();
    let mut guard = VIRTIO_BLK.lock(&node);
    let Some(disk) = guard.get_mut(unit).and_then(Option::as_mut) else {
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
            // and mapped Normal at KZERO+PA; it is the driver's for the
            // boot, #S posts one request at a time a unit, so none is
            // outstanding and the page is the CPU's alone; bytes.len() is
            // checked against the page above.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    (KZERO as usize + disk.data_pa as usize) as *mut u8,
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
                core::ptr::copy_nonoverlapping(
                    raw.as_ptr(),
                    (KZERO as usize + disk.data_pa as usize) as *mut u8,
                    raw.len(),
                )
            };
            raw.len() as u32
        }
    };
    disk.queue.post(req, len, &disk.notify, disk.notify_off)?;
    Ok(())
}

/// NVMe's post op: run the synchronous `drivers::nvme` command and leave its
/// outcome for `#S`'s poll op to retire.  `#S` serializes requests per
/// unit, so the controller's one request slot is free here.
#[cfg(dev_sd)]
fn nvme_post(
    unit: usize,
    req: virtio::BlkReq,
    data: port::devsd::SdData<'_>,
) -> port::Result<()> {
    let node = LockNode::new();
    let mut guard = NVME.lock(&node);
    let Some(disk) = guard.get_mut(unit).and_then(Option::as_mut) else {
        return Err("nvme: no disk bound at this unit");
    };
    let outcome = match (req.typ, data) {
        (virtio::VIRTIO_BLK_T_IN, port::devsd::SdData::Read { len }) => {
            if len == 0 || !(len as usize).is_multiple_of(virtio::BLK_SECTOR as usize) {
                Err("nvme: read length is not a whole number of sectors")
            } else {
                let nlb = len / virtio::BLK_SECTOR;
                disk.controller.read(1, req.sector, nlb)
            }
        }
        (virtio::VIRTIO_BLK_T_OUT, port::devsd::SdData::Write(bytes)) => {
            if bytes.is_empty() || !bytes.len().is_multiple_of(virtio::BLK_SECTOR as usize) {
                Err("nvme: write length is not a whole number of sectors")
            } else {
                let nlb = (bytes.len() / virtio::BLK_SECTOR as usize) as u32;
                disk.controller.write(1, req.sector, nlb, bytes)
            }
        }
        (virtio::VIRTIO_BLK_T_FLUSH, port::devsd::SdData::None) => disk.controller.flush(1),
        (virtio::VIRTIO_BLK_T_DISCARD, port::devsd::SdData::Discard { .. }) => {
            Err("nvme: discard not wired")
        }
        _ => Err("nvme: unsupported request"),
    };
    if let Err(msg) = outcome {
        disk.faults = disk.faults.saturating_add(1);
        if disk.faults == 1 {
            iprintln!("nvme: sdF{unit}: device fault: {msg}");
        }
    }
    disk.pending_ok = Some(outcome.is_ok());
    Ok(())
}

/// NVMe's take op: copy a completed IN request's bytes out of the
/// controller's data buffer.
#[cfg(dev_sd)]
fn nvme_take(unit: usize, data: &mut [u8]) -> port::Result<()> {
    if data.len() > drivers::nvme::DATA_BUFFER_SIZE {
        return Err("nvme: a read past the data buffer");
    }
    let node = LockNode::new();
    let guard = NVME.lock(&node);
    let Some(disk) = guard.get(unit).and_then(Option::as_ref) else {
        return Err("nvme: no disk bound at this unit");
    };
    let dma = disk.controller.dma();
    let phys = drivers::nvme::NvmeDma::data_phys(dma);
    drivers::nvme::NvmeDma::read_bytes(dma, phys, 0, data);
    Ok(())
}

/// The take op (syscall context, AFTER the completion, which the handler
/// reported past its acquire fence): a finished IN's bytes out of the data
/// page.  `data.len()` is the request's own byte count.
#[cfg(dev_sd)]
fn blk_take(unit: usize, data: &mut [u8]) -> port::Result<()> {
    if unit_is_nvme(unit) {
        return nvme_take(unit, data);
    }
    let node = LockNode::new();
    let guard = VIRTIO_BLK.lock(&node);
    let Some(data_pa) = guard.get(unit).and_then(Option::as_ref).map(|disk| disk.data_pa) else {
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
        core::ptr::copy_nonoverlapping(
            (KZERO as usize + data_pa as usize) as *const u8,
            data.as_mut_ptr(),
            data.len(),
        )
    };
    Ok(())
}

/// One bound disk's IRQ entry, called by [`dispatch_virtio_irq`] for each
/// unit whose INTID is on the line.  IRQ-context discipline, the NIC
/// handler's:
///
/// - The disk's ISR byte is read FIRST (§4.1.4.5): the read resets it and
///   deasserts the level line at the source, and the dispatcher's EOI then
///   completes the GIC handshake.  A completion the device raises after
///   that read sets the ISR again and the line with it: it is delivered
///   again after the EOI.
/// - One entry at the most (a request at a time a disk): the retire is
///   `BlkQueue::reap`'s — the acquire fence, the used entry, the chain
///   head and length validated, the status byte.
/// - The report to #S (`devsd::completed`) runs AFTER the guard drops:
///   #S's transfer lock is this lock's own rank (BlkIrq), and an
///   equal-rank nesting is a D-26 violation.
/// - The one-time prints (the first device fault, the first bad status)
///   are the explicit carve-out, under the guard as the NIC's are.
#[cfg(dev_sd)]
fn virtio_blk_irq_one(unit: usize) {
    let node = LockNode::new();
    let verdict = {
        let mut guard = VIRTIO_BLK.lock(&node);
        let Some(disk) = guard.get_mut(unit).and_then(Option::as_mut) else { return };
        // FIRST device touch: the ISR byte (read-to-ack).
        let isr = io::read_reg8(&disk.isr, 0);
        if isr & virtio::VIRTIO_ISR_QUEUE == 0 {
            return;
        }
        match disk.queue.reap() {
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
        }
    };
    if let Some(result) = verdict {
        port::devsd::completed_status(unit, result);
    }
}

// ---------------------------------------------------------------------------
// The virtio-gpu bind — the blk bind's arc
// without an interrupt: one synchronous controlq (NO_INTERRUPT; the issue
// path polls), the modern 1af4:1050 device, the Venus bits when the host
// offers them, and the 2D scanout resource devdraw's `#i` flushes.
// ---------------------------------------------------------------------------

#[cfg(dev_gpu)]
const GPU_SCANOUT_WIDTH: u32 = port::devgpu::DEFAULT_SCANOUT_WIDTH;
#[cfg(dev_gpu)]
const GPU_SCANOUT_HEIGHT: u32 = port::devgpu::DEFAULT_SCANOUT_HEIGHT;

#[cfg(all(dev_gpu, dev_exec))]
fn gpu_resolution_override(dt: &DeviceTree) -> Option<(u32, u32)> {
    let args = crate::platform::bootconf::read_bootargs(dt);
    let conf = crate::platform::bootconf::parse_bootconf_pairs(args.as_bytes()).ok()?;
    let mut size = None;
    for (key, value) in conf.pairs() {
        if key == b"gpu_res" {
            size = core::str::from_utf8(value).ok().and_then(port::devgpu::parse_scanout_size);
        }
    }
    size
}

#[cfg(all(dev_gpu, not(dev_exec)))]
fn gpu_resolution_override(_dt: &DeviceTree) -> Option<(u32, u32)> {
    None
}
#[cfg(dev_gpu)]
const GPU_REQUEST_PAGES: usize = (port::devgpu::MAX_SUBMIT_BYTES + 32).div_ceil(4096);
/// The GPU's registers-BAR slot past the 64-bit window's base: clear of
/// the NIC and of the four disks' 64 KiB steps.  The slot holds whichever
/// BAR the virtio caps name (BAR4 on the software device, BAR2 on the gl
/// device whose BAR4 is the hostmem region).
#[cfg(any(test, dev_gpu))]
const GPU_BAR_OFFSET: u64 = 16 << 20;

/// The GPU's registers-BAR address in the DTB's 64-bit window.
#[cfg(any(test, dev_gpu))]
fn gpu_bar_at(win_base: u64, win_size: u64, bar_size: u64) -> Option<u64> {
    if bar_size == 0 {
        return None;
    }
    let at = win_base.checked_add(GPU_BAR_OFFSET)?;
    let inside = at.checked_add(bar_size)? <= win_base.checked_add(win_size)?;
    (inside && at % bar_size == 0).then_some(at)
}

/// The GPU's host memory aperture-BAR address in the DTB's 64-bit window:
/// the first `bar_size`-aligned address at or past `past` (the end of the
/// registers' BAR), inside the window.  The input devices' slots (64 MiB
/// and 16 MiB steps on) are placed independently: a BAR larger than
/// theirs lies above them.  A size that is not a power of two is no BAR
/// size.  Pure: host-testable beside the bind path.
#[cfg(any(test, dev_gpu))]
fn gpu_hostmem_bar_at(win_base: u64, win_size: u64, past: u64, bar_size: u64) -> Option<u64> {
    if !bar_size.is_power_of_two() {
        return None;
    }
    let at = past.checked_add(bar_size - 1)? & !(bar_size - 1);
    let inside = at.checked_add(bar_size)? <= win_base.checked_add(win_size)?;
    (inside && at.is_multiple_of(bar_size)).then_some(at)
}

#[cfg(dev_gpu)]
struct GpuDmaPages {
    pages: alloc::vec::Vec<(u64, VirtRange)>,
    entries: alloc::vec::Vec<(u64, u32)>,
    len: usize,
}

#[cfg(dev_gpu)]
impl GpuDmaPages {
    fn new(pages: alloc::vec::Vec<(u64, VirtRange)>) -> GpuDmaPages {
        let entries = pages.iter().map(|&(pa, _)| (pa, PAGE_SIZE_4K as u32)).collect();
        GpuDmaPages { len: pages.len() * PAGE_SIZE_4K, pages, entries }
    }

    fn free(self) {
        for (pa, _) in self.pages {
            if let Err(error) = pagealloc::deallocate_physpage(PhysAddr::new(pa)) {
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
            let page = o / PAGE_SIZE_4K;
            let within = o % PAGE_SIZE_4K;
            let n = core::cmp::min(PAGE_SIZE_4K - within, bytes.len() - at);
            let va = self.pages[page].1.start() + within;
            // SAFETY: the page is one of the bind's mapped pagealloc
            // frames; `within + n` stays inside its 4 KiB span.
            unsafe { core::ptr::copy_nonoverlapping(bytes[at..at + n].as_ptr(), va as *mut u8, n) };
            at += n;
        }
    }

    fn read_bytes(&self, offset: usize, out: &mut [u8]) {
        let mut at = 0usize;
        while at < out.len() {
            let o = offset + at;
            let page = o / PAGE_SIZE_4K;
            let within = o % PAGE_SIZE_4K;
            let n = core::cmp::min(PAGE_SIZE_4K - within, out.len() - at);
            let va = self.pages[page].1.start() + within;
            // SAFETY: as write_bytes; the copy reads the bind's frame.
            unsafe {
                core::ptr::copy_nonoverlapping(va as *const u8, out[at..at + n].as_mut_ptr(), n)
            };
            at += n;
        }
    }

    fn entries(&self) -> &[(u64, u32)] {
        &self.entries
    }
}

/// The GPU's host memory aperture as the arch reaches it: the BAR the
/// shared-memory capability names, mapped by the bind in device pages.
#[cfg(dev_gpu)]
struct GpuAperture {
    range: VirtRange,
}

#[cfg(dev_gpu)]
impl drivers::virtio::Aperture for GpuAperture {
    fn store(&self, offset: usize, bytes: &[u8]) {
        // The aperture is Device memory (the bind's attributes), where
        // only naturally aligned accesses are allowed: a byte at a time,
        // volatile.
        for (i, &byte) in bytes.iter().enumerate() {
            io::write_reg8(&self.range, offset + i, byte);
        }
    }

    fn load(&self, offset: usize, out: &mut [u8]) {
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = io::read_reg8(&self.range, offset + i);
        }
    }
}

/// The 2D scanout format the desktop backend serves.  The portable
/// backend binds A8B8G8R8 (121), which qemu's software 2D device takes
/// but virglrenderer's GLES format table refuses; B8G8R8A8 is in both.
#[cfg(dev_gpu)]
const VIRTIO_GPU_FORMAT_B8G8R8A8_UNORM: u32 = 1;

/// The desktop GPU backend: the portable controlq plus a scanout the
/// gl device can serve.  The portable 2D seam is shaped for the software
/// device and cannot carry the gl device, so this wrapper owns it: the
/// 2D resource is B8G8R8A8 (virglrenderer's GLES table has no
/// A8B8G8R8) and each word is written B, G, R, A.  The capset query,
/// features, control packets, fences and the readback are the portable
/// backend's.
#[cfg(dev_gpu)]
struct DesktopGpu<M: RingMem> {
    inner: drivers::virtio::VirtioGpuBackend<M, GpuDmaPages, GpuAperture>,
    device: Option<Regs>,
    scanout: GpuDmaPages,
    width: u32,
    height: u32,
    resource: Option<u32>,
    next_resource: u32,
}

#[cfg(any(test, dev_gpu))]
const GPU_EVENT_LOCK_RANK: port::smp::LockRank = port::smp::LockRank::InputIrq;

#[cfg(dev_gpu)]
static GPU_EVENT_REGS: IrqSpinLock<Option<Regs>> =
    IrqSpinLock::new("virtio_gpu_events", GPU_EVENT_LOCK_RANK, None);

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
impl<M: RingMem> DesktopGpu<M> {
    fn new(
        inner: drivers::virtio::VirtioGpuBackend<M, GpuDmaPages, GpuAperture>,
        device: Option<Regs>,
        width: u32,
        height: u32,
    ) -> port::Result<DesktopGpu<M>> {
        let pages = alloc_gpu_pages(
            (width as usize * height as usize * 4).div_ceil(PAGE_SIZE_4K),
            "virtgpufb",
        )?;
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
        let pages = alloc_gpu_pages(
            (width as usize * height as usize * 4).div_ceil(PAGE_SIZE_4K),
            "virtgpufb",
        )?;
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
    /// row: those pages leave the cache first, as the device reads them by
    /// DMA.
    fn show_rect(
        &mut self,
        rect: port::devgpu::GpuRect,
        bytes: core::ops::Range<usize>,
    ) -> port::Result<()> {
        let first_page = bytes.start / PAGE_SIZE_4K;
        let last_page = bytes.end.saturating_sub(1) / PAGE_SIZE_4K;
        let last_page = last_page.min(self.scanout.pages.len().saturating_sub(1));
        for page in &self.scanout.pages[first_page..=last_page] {
            crate::cache::clean_invalidate_range(page.1.start(), PAGE_SIZE_4K);
        }
        let res = self.resource.ok_or("virtio-gpu: no scanout resource")?;
        let (transfer, flush) = scanout_present_packets(res, rect, &bytes);
        port::devgpu::GpuBackend::submit_control(&mut self.inner, &transfer)?;
        port::devgpu::GpuBackend::submit_control(&mut self.inner, &flush)?;
        Ok(())
    }
}

#[cfg(dev_gpu)]
impl<M: RingMem> port::devgpu::GpuBackend for DesktopGpu<M> {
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

#[cfg(dev_gpu)]
fn alloc_gpu_pages(n: usize, id: &str) -> port::Result<alloc::vec::Vec<(u64, VirtRange)>> {
    let mut pages = alloc::vec::Vec::with_capacity(n);
    for _ in 0..n {
        match alloc_ring_page(id) {
            Ok(page) => pages.push(page),
            Err(error) => {
                GpuDmaPages::new(pages).free();
                return Err(error);
            }
        }
    }
    Ok(pages)
}

/// Bind the walk's virtio-gpu device (main9's pre-unmask window).
#[cfg(dev_gpu)]
pub fn bind_virtio_gpu(dt: &DeviceTree) {
    if let Err(msg) = bind_gpu_inner(dt) {
        println!("virtio-gpu: bind failed: {msg}");
    }
}

#[cfg(dev_gpu)]
fn bind_gpu_inner(dt: &DeviceTree) -> port::Result<()> {
    // SAFETY: the discovery cell's publish-once discipline (written once
    // by discover_and_print, earlier in this same boot context).
    let found = unsafe { &*PCI_GPU_DISCOVERY.get() };
    let Some((g, ecam)) = found.as_ref() else {
        println!("virtio-gpu: no device in discovery — not bound");
        return Ok(());
    };
    let node = dt
        .find_device_type("pci")
        .next()
        .or_else(|| dt.find_compatible("pci-host-ecam-generic").next())
        .ok_or("no pci node in dtb")?;
    let (win_base, win_size) =
        mmio64_window(dt, node).ok_or("no 64-bit mmio window in dtb ranges")?;

    let cfg = (g.dev as usize) << 15;
    // The modern virtio registers live in the capability's own BAR: the
    // software virtio-gpu-pci puts them in BAR4, the gl device (with its
    // 256 MiB hostmem region in BAR4) in BAR2.  Read the caps first, size
    // and place the BAR they name.
    let ecam_cfg = EcamCfg { range: ecam.clone(), base: cfg };
    let caps = virtio::Caps::parse(&ecam_cfg)?;
    let bar = caps.common.bar as usize;
    if bar == 0 || bar >= 6 {
        return Err("virtio: capability names no usable BAR");
    }
    for t in [caps.common, caps.notify, caps.isr] {
        if t.bar as usize != bar {
            return Err("virtio: capabilities span more than one BAR (unsupported)");
        }
    }
    if let Some(device) = caps.device
        && device.bar as usize != bar
    {
        return Err("virtio: device capability outside the registers' BAR (unsupported)");
    }
    let bar_off = PCI_OFF_BAR0 + 4 * bar;
    let (bar_size, _bar_orig) = size_bar64(ecam, cfg, bar_off);
    if bar_size == 0 || bar_size > (16 << 20) {
        return Err("virtio-gpu: registers' BAR size implausible (device fault)");
    }
    let bar_pa = gpu_bar_at(win_base, win_size, bar_size)
        .ok_or("no address for the gpu's BAR in the 64-bit mmio window")?;
    let cmd = io::read_reg16(ecam, cfg + PCI_OFF_COMMAND);
    io::write_reg16(ecam, cfg + PCI_OFF_COMMAND, cmd & !PCI_COMMAND_MEMORY);
    io::write_reg(ecam, cfg + bar_off, bar_pa as u32);
    io::write_reg(ecam, cfg + bar_off + 4, (bar_pa >> 32) as u32);
    // The host memory aperture's BAR (a virtio-gpu with `hostmem`): sized,
    // placed size-aligned past the registers' BAR and written while
    // memory decoding is off — necessarily so: the aperture's region is
    // host RAM, and a sizing probe's all-ones address decoded for an
    // instant is a RAM slot KVM refuses (QEMU aborts; measured on the
    // x86_64 venue 2026-12-18).  A device without
    // host memory has none; a BAR that is not 64-bit memory or does not
    // fit leaves the GPU bound without an aperture.
    let shm_placed = match caps.shared_memory.filter(|shm| shm.length != 0) {
        None => None,
        Some(shm) => {
            let shm_bar = shm.bar as usize;
            if shm_bar == 0 || shm_bar >= 6 {
                println!(
                    "virtio-gpu: the shared memory capability names no usable BAR — no aperture"
                );
                None
            } else {
                let shm_off = PCI_OFF_BAR0 + 4 * shm_bar;
                let orig_lo = read_reg(ecam, cfg + shm_off);
                if orig_lo & 0x1 != 0 || (orig_lo >> 1) & 0b11 != 0b10 {
                    println!(
                        "virtio-gpu: bar{shm_bar} is not a 64-bit memory BAR — no host memory aperture"
                    );
                    None
                } else {
                    let (hsize, _) = size_bar64(ecam, cfg, shm_off);
                    match gpu_hostmem_bar_at(win_base, win_size, bar_pa + bar_size, hsize) {
                        None => {
                            println!(
                                "virtio-gpu: the host memory bar{shm_bar} ({hsize:#x}) has no address in the 64-bit mmio window — no aperture"
                            );
                            None
                        }
                        Some(pa) => {
                            io::write_reg(ecam, cfg + shm_off, pa as u32);
                            io::write_reg(ecam, cfg + shm_off + 4, (pa >> 32) as u32);
                            Some((shm, hsize, pa))
                        }
                    }
                }
            }
        }
    };
    io::write_reg16(
        ecam,
        cfg + PCI_OFF_COMMAND,
        cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER | PCI_COMMAND_INTX_DISABLE,
    );
    let rb = (u64::from(read_reg(ecam, cfg + bar_off + 4)) << 32)
        | (u64::from(read_reg(ecam, cfg + bar_off)) & !0xF);
    println!("pci: gpu bar{bar} pa {bar_pa:#x} size {bar_size:#x} readback {rb:#x}");
    if rb != bar_pa {
        return Err("virtio-gpu: BAR readback mismatch");
    }
    let bar_phys = PhysRange::with_pa_len(PhysAddr::new(bar_pa), bar_size as usize);
    let regs_bar = match map_device_register("virtgpubar", bar_phys, vm::PageSize::Page4K) {
        Ok(vr) => vr,
        Err(msg) => {
            println!("virtio-gpu: can't map bar{bar} {msg:?}");
            return Err("virtio-gpu: registers' BAR map failed");
        }
    };
    // The aperture: its address read back, and the range the capability
    // names inside the BAR mapped in device pages as far as either arch
    // maps an aperture — that mapping is the arch's reach into it.
    let aperture = shm_placed.and_then(|(shm, hsize, pa)| {
        let shm_off = PCI_OFF_BAR0 + 4 * shm.bar as usize;
        let rb = (u64::from(read_reg(ecam, cfg + shm_off + 4)) << 32)
            | (u64::from(read_reg(ecam, cfg + shm_off)) & !0xF);
        println!("pci: gpu bar{} pa {pa:#x} size {hsize:#x} readback {rb:#x}", shm.bar);
        if rb != pa {
            println!("virtio-gpu: host memory BAR readback mismatch — no aperture");
            return None;
        }
        let page = PAGE_SIZE_4K as u64;
        let len = shm.length.min(hsize.saturating_sub(shm.offset)).min(virtio::HOSTMEM_MAP_MAX);
        let at = pa + shm.offset;
        if len == 0 || !at.is_multiple_of(page) || !len.is_multiple_of(page) {
            println!("virtio-gpu: the host memory aperture is not whole pages — none");
            return None;
        }
        let phys = PhysRange::with_pa_len(PhysAddr::new(at), len as usize);
        match map_device_register("virtgpuhostmem", phys, vm::PageSize::Page4K) {
            Ok(range) => {
                println!(
                    "virtio-gpu: host memory aperture {len:#x} bytes at pa {at:#x} (bar{}+{:#x})",
                    shm.bar, shm.offset
                );
                if len < shm.length {
                    println!(
                        "virtio-gpu: {:#x} of the {:#x}-byte aperture past that is not mapped",
                        shm.length - len,
                        shm.length
                    );
                }
                Some((GpuAperture { range }, len))
            }
            Err(msg) => {
                println!("virtio-gpu: can't map the host memory bar: {msg:?} — no aperture");
                None
            }
        }
    });
    let device_cap = cap_extents_hold(&caps, bar_size)?;
    if device_cap.length < 8 {
        return Err("virtio-gpu: device config is shorter than events_read/events_clear");
    }
    println!(
        "pci: gpu caps common@{:#x}+{:#x} notify@{:#x} isr@{:#x} mult {}",
        caps.common.offset,
        caps.common.length,
        caps.notify.offset,
        caps.isr.offset,
        caps.notify_off_multiplier
    );

    let at =
        |off: u32, len: u32| VirtRange::with_len(regs_bar.start() + off as usize, len as usize);
    let common = Regs { range: at(caps.common.offset, caps.common.length) };
    let notify = VolatileMem { range: at(caps.notify.offset, caps.notify.length) };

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

    let qsize = virtio::queue_size(&common, virtio::VIRTIO_GPU_QUEUE_CONTROL);
    if qsize == 0 {
        return Err("virtio: controlq absent (queue_size 0)");
    }
    if GPU_REQUEST_PAGES as u16 + 1 > qsize {
        return Err("virtio: controlq too small for the request buffer");
    }
    let (desc_pa, desc_vr) = alloc_ring_page("virtgpudesc")?;
    let (avail_pa, avail_vr) = alloc_ring_page("virtgpuavail")?;
    let (used_pa, used_vr) = alloc_ring_page("virtgpuused")?;
    let (rsp_pa, rsp_vr) = alloc_ring_page("virtgpursp")?;
    let mut request = alloc::vec::Vec::with_capacity(GPU_REQUEST_PAGES);
    for _ in 0..GPU_REQUEST_PAGES {
        let (pa, vr) = alloc_ring_page("virtgpureq")?;
        request.push((VolatileMem { range: vr }, pa));
    }
    let queue = drivers::virtio::GpuQueue::new(
        VolatileMem { range: desc_vr },
        VolatileMem { range: avail_vr },
        VolatileMem { range: used_vr },
        request,
        VolatileMem { range: rsp_vr },
        rsp_pa,
        drivers::virtio::GPU_RESPONSE_CAP,
        qsize,
    )?;
    virtio::set_queue_addresses(
        &common,
        virtio::VIRTIO_GPU_QUEUE_CONTROL,
        desc_pa,
        avail_pa,
        used_pa,
    );
    let notify_off =
        usize::from(virtio::queue_notify_off(&common, virtio::VIRTIO_GPU_QUEUE_CONTROL))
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

    let event_regs = Regs { range: at(device_cap.offset, device_cap.length) };
    let device = Some(Regs { range: event_regs.range.clone() });
    *GPU_EVENT_REGS.lock(&LockNode::new()) = Some(event_regs);
    let mut inner = drivers::virtio::VirtioGpuBackend::<_, GpuDmaPages, GpuAperture>::new(
        queue,
        notify,
        notify_off,
        neg,
        // The portable backend's 2D path is unused: DesktopGpu owns
        // the scanout resource and its pages.
        GpuDmaPages::new(alloc::vec::Vec::new()),
        GPU_SCANOUT_WIDTH,
        GPU_SCANOUT_HEIGHT,
    );
    if let Some((mem, len)) = aperture {
        inner.set_hostmem(mem, len);
    }
    let requested = gpu_resolution_override(dt);
    let modes = match port::devgpu::GpuBackend::display_info(&mut inner) {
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
    let mut backend = DesktopGpu::new(inner, device, width, height)?;
    match backend.bind_scanout() {
        Ok(()) => println!(
            "virtio-gpu: 2D scanout {}x{} bound (resource {})",
            width,
            height,
            port::devgpu::GpuBackend::scanout_resource(&backend).unwrap_or(0)
        ),
        Err(msg) => println!("virtio-gpu: 2D scanout not bound: {msg}"),
    }
    port::devgpu::publish_live(alloc::boxed::Box::new(backend))?;
    println!(
        "virtio-gpu: live backend published (#G {}, #i scanout)",
        if negotiated.venus() { "venus" } else { "2d" }
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// VirtIO-input: two polled event queues behind one pump, keyboard runes to
// #c/cons and tablet samples to #i/mouse and #i/mousex.  Lock order:
// consin -> virtio_input (92) -> devmouse, then devmousex (93, never nested).
// ---------------------------------------------------------------------------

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
    VirtioInput { devices: [None, None], pump: drivers::virtio::InputPump::new() },
);

#[cfg(dev_gpu)]
fn input_bar_at(index: usize, win_base: u64, win_size: u64, bar_size: u64) -> Option<u64> {
    if bar_size == 0 {
        return None;
    }
    let at = win_base.checked_add(((64 + 16 * index) as u64) << 20)?;
    let inside = at.checked_add(bar_size)? <= win_base.checked_add(win_size)?;
    (inside && at % bar_size == 0).then_some(at)
}

#[cfg(dev_gpu)]
pub fn bind_virtio_input(dt: &DeviceTree) {
    // SAFETY: discovery publishes this cell once before this boot-context bind.
    let found = unsafe { &*PCI_INPUT_DISCOVERY.get() };
    let Some((devices, ecam)) = found.as_ref() else {
        return;
    };
    for (index, device) in devices.iter().enumerate() {
        let Some(device) = device else { continue };
        if let Err(error) = bind_input_inner(dt, device, ecam, index) {
            println!("virtio-input: device {index} bind failed: {error}");
        }
    }
}

#[cfg(dev_gpu)]
fn bind_input_inner(
    dt: &DeviceTree,
    found: &VirtioInputDiscovery,
    ecam: &VirtRange,
    index: usize,
) -> port::Result<()> {
    let node = dt
        .find_device_type("pci")
        .next()
        .or_else(|| dt.find_compatible("pci-host-ecam-generic").next())
        .ok_or("no pci node in dtb")?;
    let (win_base, win_size) = mmio64_window(dt, node).ok_or("no 64-bit mmio window")?;
    let cfg = (found.dev as usize) << 15;
    let ecam_cfg = EcamCfg { range: ecam.clone(), base: cfg };
    let caps = virtio::Caps::parse(&ecam_cfg)?;
    let bar = caps.common.bar as usize;
    if bar == 0 || bar >= 6 {
        return Err("virtio-input: capability names no usable BAR");
    }
    for triple in [caps.common, caps.notify, caps.isr] {
        if triple.bar as usize != bar {
            return Err("virtio-input: capabilities span more than one BAR");
        }
    }
    if let Some(device) = caps.device
        && device.bar as usize != bar
    {
        return Err("virtio-input: device capability outside the registers' BAR");
    }
    let bar_off = PCI_OFF_BAR0 + 4 * bar;
    let (bar_size, _) = size_bar64(ecam, cfg, bar_off);
    if bar_size == 0 || bar_size > (16 << 20) {
        return Err("virtio-input: implausible BAR size");
    }
    let bar_pa = input_bar_at(index, win_base, win_size, bar_size)
        .ok_or("virtio-input: no address for BAR")?;
    let cmd = io::read_reg16(ecam, cfg + PCI_OFF_COMMAND);
    io::write_reg16(ecam, cfg + PCI_OFF_COMMAND, cmd & !PCI_COMMAND_MEMORY);
    io::write_reg(ecam, cfg + bar_off, bar_pa as u32);
    io::write_reg(ecam, cfg + bar_off + 4, (bar_pa >> 32) as u32);
    io::write_reg16(
        ecam,
        cfg + PCI_OFF_COMMAND,
        cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER | PCI_COMMAND_INTX_DISABLE,
    );
    let bar_phys = PhysRange::with_pa_len(PhysAddr::new(bar_pa), bar_size as usize);
    let regs_bar = map_device_register("virtinputbar", bar_phys, vm::PageSize::Page4K)
        .map_err(|_| "virtio-input: BAR map failed")?;
    let _device = cap_extents_hold(&caps, bar_size)?;
    let at =
        |off: u32, len: u32| VirtRange::with_len(regs_bar.start() + off as usize, len as usize);
    let common = Regs { range: at(caps.common.offset, caps.common.length) };
    let notify = VolatileMem { range: at(caps.notify.offset, caps.notify.length) };
    let negotiated = virtio::negotiate_input(&common)?;
    let neg = (u64::from(negotiated.hi) << 32) | u64::from(negotiated.lo);
    let role = caps.device.map_or(drivers::virtio::InputRole::Unknown, |device| {
        drivers::virtio::input_role(&Regs { range: at(device.offset, device.length) })
    });
    let slot = match role {
        drivers::virtio::InputRole::Keyboard => INPUT_KEYBOARD,
        drivers::virtio::InputRole::Pointer => INPUT_TABLET,
        drivers::virtio::InputRole::Unknown => index,
    };
    if VIRTIO_INPUT.lock(&LockNode::new()).devices[slot].is_some() {
        return Err("virtio-input: a device already serves this role");
    }
    let qsize = virtio::queue_size(&common, virtio::VIRTIO_INPUT_QUEUE_EVENT);
    if qsize == 0 {
        return Err("virtio-input: event queue absent");
    }
    let (desc_pa, desc_vr) = alloc_ring_page("virtinputdesc")?;
    let (avail_pa, avail_vr) = alloc_ring_page("virtinputavail")?;
    let (used_pa, used_vr) = alloc_ring_page("virtinputused")?;
    let event = drivers::virtio::InputQueue::new(
        VolatileMem { range: desc_vr },
        VolatileMem { range: avail_vr },
        VolatileMem { range: used_vr },
        qsize,
    )?;
    let mut buffers = alloc::vec::Vec::with_capacity(usize::from(qsize));
    for _ in 0..qsize {
        let (pa, vr) = alloc_ring_page("virtinputevent")?;
        buffers.push((VolatileMem { range: vr }, pa));
    }
    virtio::set_queue_addresses(
        &common,
        virtio::VIRTIO_INPUT_QUEUE_EVENT,
        desc_pa,
        avail_pa,
        used_pa,
    );
    let notify_off =
        usize::from(virtio::queue_notify_off(&common, virtio::VIRTIO_INPUT_QUEUE_EVENT))
            * caps.notify_off_multiplier as usize;
    if !notify_reachable(notify_off, caps.notify.length) {
        return Err("virtio-input: notify offset beyond capability");
    }
    virtio::enable_queue(&common, virtio::VIRTIO_INPUT_QUEUE_EVENT);
    virtio::set_driver_ok(&common);
    let mut queues = drivers::virtio::InputQueues::new(event, buffers, notify, notify_off)?;
    queues.post_all()?;
    let node = LockNode::new();
    VIRTIO_INPUT.lock(&node).devices[slot] = Some(VirtioInputState { queues });
    println!(
        "virtio-input: {} ({role:?}) at 00:{:02x}.0 eventq {} entries up features {neg:#x}",
        if slot == INPUT_KEYBOARD { "keyboard" } else { "tablet" },
        found.dev,
        qsize
    );
    if slot == INPUT_TABLET {
        port::devdraw::set_mouse_poll_hook(pump_virtio_input);
    }
    Ok(())
}

/// One bounded pump round (keyboard first); safe from the CPU0 tick.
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

#[cfg(all(dev_gpu, dev_exec))]
pub fn virtio_input_read_cons(out: &mut [u8]) -> usize {
    let node = LockNode::new();
    let mut input = VIRTIO_INPUT.lock(&node);
    pump_locked(&mut input);
    input.pump.pop_utf8(out)
}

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
// The virtio-console bind — the GPU bind's arc with the
// multiport control queues and the per-port data queues (the gate boots
// `virtio-serial-pci,disable-legacy=on`, so 1af4:1043).
// ---------------------------------------------------------------------------

/// The console's BAR4 slot past the 64-bit window's base: clear of the
/// NIC, the disks' steps and the GPU's 16 MiB slot.
#[cfg(dev_vport)]
const VPORT_BAR_OFFSET: u64 = 32 << 20;

#[cfg(dev_vport)]
fn vport_bar_at(win_base: u64, win_size: u64, bar_size: u64) -> Option<u64> {
    if bar_size == 0 {
        return None;
    }
    let at = win_base.checked_add(VPORT_BAR_OFFSET)?;
    let inside = at.checked_add(bar_size)? <= win_base.checked_add(win_size)?;
    (inside && at % bar_size == 0).then_some(at)
}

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
    let (desc_pa, desc_vr) = alloc_ring_page("vportdesc")?;
    let (avail_pa, avail_vr) = alloc_ring_page("vportavail")?;
    let (used_pa, used_vr) = alloc_ring_page("vportused")?;
    let mut buffers = alloc::vec::Vec::with_capacity(nbuf);
    for _ in 0..nbuf {
        let (pa, vr) = alloc_ring_page("vportbuf")?;
        buffers.push((VolatileMem { range: vr }, pa));
    }
    let notify_off = usize::from(virtio::queue_notify_off(common, queue)) * notify_mult as usize;
    if !notify_reachable(notify_off, notify_len) {
        return Err("virtio: notify offset beyond the notify capability (device fault)");
    }
    let queue_obj = drivers::virtio::ConsoleQueue::new(
        VolatileMem { range: desc_vr },
        VolatileMem { range: avail_vr },
        VolatileMem { range: used_vr },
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

/// Bind the walk's virtio-console device (main9's pre-unmask window).
#[cfg(dev_vport)]
pub fn bind_virtio_console(dt: &DeviceTree) {
    if let Err(msg) = bind_console_inner(dt) {
        println!("virtio-console: bind failed: {msg}");
    }
}

#[cfg(dev_vport)]
fn bind_console_inner(dt: &DeviceTree) -> port::Result<()> {
    // SAFETY: the discovery cell's publish-once discipline (written once
    // by discover_and_print, earlier in this same boot context).
    let found = unsafe { &*PCI_VPORT_DISCOVERY.get() };
    let Some((g, ecam)) = found.as_ref() else {
        println!("virtio-console: no device in discovery — not bound");
        return Ok(());
    };
    let node = dt
        .find_device_type("pci")
        .next()
        .or_else(|| dt.find_compatible("pci-host-ecam-generic").next())
        .ok_or("no pci node in dtb")?;
    let (win_base, win_size) =
        mmio64_window(dt, node).ok_or("no 64-bit mmio window in dtb ranges")?;

    let cfg = (g.dev as usize) << 15;
    let (bar_size, _bar_orig) = size_bar64(ecam, cfg, PCI_OFF_BAR4);
    if bar_size == 0 || bar_size > (16 << 20) {
        return Err("bar4 size implausible (device fault)");
    }
    let bar_pa = vport_bar_at(win_base, win_size, bar_size)
        .ok_or("no address for the console's bar4 in the 64-bit mmio window")?;
    let cmd = io::read_reg16(ecam, cfg + PCI_OFF_COMMAND);
    io::write_reg16(ecam, cfg + PCI_OFF_COMMAND, cmd & !PCI_COMMAND_MEMORY);
    io::write_reg(ecam, cfg + PCI_OFF_BAR4, bar_pa as u32);
    io::write_reg(ecam, cfg + PCI_OFF_BAR4 + 4, (bar_pa >> 32) as u32);
    io::write_reg16(
        ecam,
        cfg + PCI_OFF_COMMAND,
        cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER | PCI_COMMAND_INTX_DISABLE,
    );
    let rb = (u64::from(read_reg(ecam, cfg + PCI_OFF_BAR4 + 4)) << 32)
        | (u64::from(read_reg(ecam, cfg + PCI_OFF_BAR4)) & !0xF);
    println!("pci: vport bar4 pa {bar_pa:#x} size {bar_size:#x} readback {rb:#x}");
    if rb != bar_pa {
        return Err("bar4 readback mismatch");
    }
    let bar_phys = PhysRange::with_pa_len(PhysAddr::new(bar_pa), bar_size as usize);
    let bar4 = match map_device_register("vportbar4", bar_phys, vm::PageSize::Page4K) {
        Ok(vr) => vr,
        Err(msg) => {
            println!("virtio-console: can't map bar4 {msg:?}");
            return Err("bar4 map failed");
        }
    };
    let ecam_cfg = EcamCfg { range: ecam.clone(), base: cfg };
    let caps = virtio::Caps::parse(&ecam_cfg)?;
    let device = cap_extents_hold(&caps, bar_size)?;
    for t in [caps.common, caps.notify, caps.isr] {
        if t.bar != 4 {
            return Err("virtio: capability outside bar4 (unsupported)");
        }
    }
    println!(
        "pci: vport caps common@{:#x}+{:#x} notify@{:#x} isr@{:#x} mult {}",
        caps.common.offset,
        caps.common.length,
        caps.notify.offset,
        caps.isr.offset,
        caps.notify_off_multiplier
    );

    let at = |off: u32, len: u32| VirtRange::with_len(bar4.start() + off as usize, len as usize);
    let common = Regs { range: at(caps.common.offset, caps.common.length) };
    let notify = VolatileMem { range: at(caps.notify.offset, caps.notify.length) };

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
    let devcfg = Regs { range: at(device.offset, device.length) };
    let (cols, rows, raw_max) = virtio::console_read_config(&devcfg);
    let max_ports =
        if multiport { raw_max.clamp(1, port::devvirtioport::MAX_VIRTIO_PORTS as u32) } else { 1 };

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

    let mut queues = drivers::virtio::ConsoleQueues::new(
        control_rx, control_tx, port_rx, port_tx, multiport, cols, rows,
    )?;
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
// The virtio-sound bind (VirtIO 1.2 §5.14) — four polled queues
// (control 0, event 1, TX 2, RX 3), the PCM control sequence and `#A`.
// ---------------------------------------------------------------------------

/// The sound device's BAR4 slot past the 64-bit window's base: clear of
/// the NIC, the disks, the GPU and the console.
#[cfg(dev_audio)]
const SOUND_BAR_OFFSET: u64 = 48 << 20;

#[cfg(dev_audio)]
fn sound_bar_at(win_base: u64, win_size: u64, bar_size: u64) -> Option<u64> {
    if bar_size == 0 {
        return None;
    }
    let at = win_base.checked_add(SOUND_BAR_OFFSET)?;
    let inside = at.checked_add(bar_size)? <= win_base.checked_add(win_size)?;
    (inside && at % bar_size == 0).then_some(at)
}

/// The monotonic nanosecond stamp `#A/audiostat` reports.
#[cfg(dev_audio)]
fn sound_now_ns() -> u64 {
    let freq = crate::platform::virt::timer::raw_counter_freq();
    if freq == 0 {
        return 0;
    }
    crate::platform::virt::timer::raw_counter().saturating_mul(1_000_000_000) / freq
}

#[cfg(dev_audio)]
fn bring_up_sound_queue_rings(
    common: &Regs,
    queue: u16,
) -> port::Result<(u64, VirtRange, u64, VirtRange, u64, VirtRange, u16, usize)> {
    let qsize = virtio::queue_size(common, queue);
    if qsize == 0 {
        return Err("virtio-sound: queue absent (queue_size 0)");
    }
    let (desc_pa, desc_vr) = alloc_ring_page("sounddesc")?;
    let (avail_pa, avail_vr) = alloc_ring_page("soundavail")?;
    let (used_pa, used_vr) = alloc_ring_page("soundused")?;
    let notify_off = usize::from(virtio::queue_notify_off(common, queue));
    Ok((desc_pa, desc_vr, avail_pa, avail_vr, used_pa, used_vr, qsize, notify_off))
}

#[cfg(dev_audio)]
fn bring_up_sound_control(
    common: &Regs,
    caps: &virtio::Caps,
) -> port::Result<(drivers::virtio::SoundControlQueue<VolatileMem>, usize)> {
    let (desc_pa, desc_vr, avail_pa, avail_vr, used_pa, used_vr, qsize, off) =
        bring_up_sound_queue_rings(common, virtio::VIRTIO_SND_QUEUE_CONTROL)?;
    let notify_off = off * caps.notify_off_multiplier as usize;
    if !notify_reachable(notify_off, caps.notify.length) {
        return Err("virtio-sound: control notify offset beyond the notify capability");
    }
    let (req_pa, req_vr) = alloc_ring_page("soundctlreq")?;
    let (rsp_pa, rsp_vr) = alloc_ring_page("soundctlrs")?;
    let queue = drivers::virtio::SoundControlQueue::new(
        VolatileMem { range: desc_vr },
        VolatileMem { range: avail_vr },
        VolatileMem { range: used_vr },
        VolatileMem { range: req_vr },
        req_pa,
        drivers::virtio::SOUND_CONTROL_BUF,
        VolatileMem { range: rsp_vr },
        rsp_pa,
        drivers::virtio::SOUND_CONTROL_BUF,
        qsize,
    )?;
    virtio::set_queue_addresses(
        common,
        virtio::VIRTIO_SND_QUEUE_CONTROL,
        desc_pa,
        avail_pa,
        used_pa,
    );
    virtio::enable_queue(common, virtio::VIRTIO_SND_QUEUE_CONTROL);
    Ok((queue, notify_off))
}

#[cfg(dev_audio)]
fn bring_up_sound_events(
    common: &Regs,
    caps: &virtio::Caps,
) -> port::Result<drivers::virtio::SoundEventQueue<VolatileMem>> {
    let (desc_pa, desc_vr, avail_pa, avail_vr, used_pa, used_vr, qsize, off) =
        bring_up_sound_queue_rings(common, virtio::VIRTIO_SND_QUEUE_EVENT)?;
    let notify_off = off * caps.notify_off_multiplier as usize;
    if !notify_reachable(notify_off, caps.notify.length) {
        return Err("virtio-sound: event notify offset beyond the notify capability");
    }
    let nbuf = drivers::virtio::SOUND_EVENT_BUFFERS.min(qsize as usize);
    let mut buffers = alloc::vec::Vec::with_capacity(nbuf);
    for _ in 0..nbuf {
        let (pa, vr) = alloc_ring_page("soundevt")?;
        buffers.push((VolatileMem { range: vr }, pa));
    }
    let queue = drivers::virtio::SoundEventQueue::new(
        VolatileMem { range: desc_vr },
        VolatileMem { range: avail_vr },
        VolatileMem { range: used_vr },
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
    let (desc_pa, desc_vr, avail_pa, avail_vr, used_pa, used_vr, qsize, off) =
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
        let (xfer_pa, xfer_vr) = alloc_ring_page("soundxfer")?;
        let (data_pa, data_vr) = alloc_ring_page("soundpcm")?;
        let (status_pa, status_vr) = alloc_ring_page("soundstat")?;
        slots.push(drivers::virtio::SoundPcmSlot {
            xfer: VolatileMem { range: xfer_vr },
            xfer_pa,
            data: VolatileMem { range: data_vr },
            data_pa,
            data_cap: drivers::virtio::SOUND_PCM_BUF,
            status: VolatileMem { range: status_vr },
            status_pa,
        });
    }
    let queue = drivers::virtio::SoundPcmQueue::new(
        VolatileMem { range: desc_vr },
        VolatileMem { range: avail_vr },
        VolatileMem { range: used_vr },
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

/// Bind the walk's modern virtio-sound device (main9's pre-unmask
/// window); every queue polls, so no GIC line is armed.
#[cfg(dev_audio)]
pub fn bind_virtio_sound(dt: &DeviceTree) {
    if let Err(msg) = bind_sound_inner(dt) {
        println!("virtio-sound: bind failed: {msg}");
    }
}

#[cfg(dev_audio)]
fn bind_sound_inner(dt: &DeviceTree) -> port::Result<()> {
    // SAFETY: the discovery cell's publish-once discipline (written once
    // by discover_and_print, earlier in this same boot context).
    let found = unsafe { &*PCI_SOUND_DISCOVERY.get() };
    let Some((s, ecam)) = found.as_ref() else {
        println!("virtio-sound: no device in discovery — not bound");
        return Ok(());
    };
    let node = dt
        .find_device_type("pci")
        .next()
        .or_else(|| dt.find_compatible("pci-host-ecam-generic").next())
        .ok_or("no pci node in dtb")?;
    let (win_base, win_size) =
        mmio64_window(dt, node).ok_or("no 64-bit mmio window in dtb ranges")?;

    let cfg = (s.dev as usize) << 15;
    let (bar_size, _bar_orig) = size_bar64(ecam, cfg, PCI_OFF_BAR4);
    if bar_size == 0 || bar_size > (16 << 20) {
        return Err("bar4 size implausible (device fault)");
    }
    let bar_pa = sound_bar_at(win_base, win_size, bar_size)
        .ok_or("no address for the sound bar4 in the 64-bit mmio window")?;
    let cmd = io::read_reg16(ecam, cfg + PCI_OFF_COMMAND);
    io::write_reg16(ecam, cfg + PCI_OFF_COMMAND, cmd & !PCI_COMMAND_MEMORY);
    io::write_reg(ecam, cfg + PCI_OFF_BAR4, bar_pa as u32);
    io::write_reg(ecam, cfg + PCI_OFF_BAR4 + 4, (bar_pa >> 32) as u32);
    io::write_reg16(
        ecam,
        cfg + PCI_OFF_COMMAND,
        cmd | PCI_COMMAND_MEMORY | PCI_COMMAND_MASTER | PCI_COMMAND_INTX_DISABLE,
    );
    let rb = (u64::from(read_reg(ecam, cfg + PCI_OFF_BAR4 + 4)) << 32)
        | (u64::from(read_reg(ecam, cfg + PCI_OFF_BAR4)) & !0xF);
    println!("pci: audio bar4 pa {bar_pa:#x} size {bar_size:#x} readback {rb:#x}");
    if rb != bar_pa {
        return Err("bar4 readback mismatch");
    }
    let bar_phys = PhysRange::with_pa_len(PhysAddr::new(bar_pa), bar_size as usize);
    let bar4 = match map_device_register("soundbar4", bar_phys, vm::PageSize::Page4K) {
        Ok(vr) => vr,
        Err(msg) => {
            println!("virtio-sound: can't map bar4 {msg:?}");
            return Err("bar4 map failed");
        }
    };
    let ecam_cfg = EcamCfg { range: ecam.clone(), base: cfg };
    let caps = virtio::Caps::parse(&ecam_cfg)?;
    let device = cap_extents_hold(&caps, bar_size)?;
    for t in [caps.common, caps.notify, caps.isr] {
        if t.bar != 4 {
            return Err("virtio: capability outside bar4 (unsupported)");
        }
    }
    println!(
        "pci: audio caps common@{:#x}+{:#x} notify@{:#x} isr@{:#x} mult {}",
        caps.common.offset,
        caps.common.length,
        caps.notify.offset,
        caps.isr.offset,
        caps.notify_off_multiplier
    );

    let at = |off: u32, len: u32| VirtRange::with_len(bar4.start() + off as usize, len as usize);
    let common = Regs { range: at(caps.common.offset, caps.common.length) };
    let notify = VolatileMem { range: at(caps.notify.offset, caps.notify.length) };

    let negotiated = virtio::negotiate_sound(&common)?;
    common.write32(virtio::CFG_DEVICE_FEATURE_SELECT, 0);
    let offered_lo = common.read32(virtio::CFG_DEVICE_FEATURE);
    common.write32(virtio::CFG_DEVICE_FEATURE_SELECT, 1);
    let offered_hi = common.read32(virtio::CFG_DEVICE_FEATURE);
    let offered = (u64::from(offered_hi) << 32) | u64::from(offered_lo);
    let neg = (u64::from(negotiated.hi) << 32) | u64::from(negotiated.lo);
    let devcfg = Regs { range: at(device.offset, device.length) };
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
        notify,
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
mod cap_extents_tests {
    use super::{check_cap_extents, gpu_hostmem_bar_at};
    use drivers::virtio::{CapTriple, Caps};

    /// The live qemu virt virtio-net layout (every arm64 net boot prints
    /// `pci: bar4 ... size 0x4000` and `pci: caps common@0x0+0x1000
    /// notify@0x3000 isr@0x1000 device@0x2000 mult 4`): the notify cap
    /// ends exactly at the 0x4000 BAR boundary.
    fn live_caps() -> Caps {
        let t = |offset: u32, length: u32| CapTriple { bar: 4, offset, length };
        Caps {
            common: t(0x0000, 0x1000),
            notify: t(0x3000, 0x1000),
            isr: t(0x1000, 0x1000),
            device: Some(t(0x2000, 0x1000)),
            notify_off_multiplier: 4,
            shared_memory: None,
        }
    }

    #[test]
    fn cap_extents_admit_the_live_virt_shape() {
        check_cap_extents(&live_caps(), 0x4000).expect("the live cap layout binds");
    }

    #[test]
    fn cap_extents_reject_zero_length_caps() {
        let mut caps = live_caps();
        caps.common.length = 0;
        assert_eq!(
            check_cap_extents(&caps, 0x4000),
            Err("virtio: zero-length capability extent (device fault)")
        );
        // The offset == bar_size hole a bare `>` edge would admit.
        let mut caps = live_caps();
        caps.isr = CapTriple { bar: 4, offset: 0x4000, length: 0 };
        assert_eq!(
            check_cap_extents(&caps, 0x4000),
            Err("virtio: zero-length capability extent (device fault)")
        );
    }

    #[test]
    fn cap_extents_reject_extents_past_the_bar_end() {
        // One byte past the BAR.
        let mut caps = live_caps();
        caps.notify.length = 0x1001;
        assert_eq!(
            check_cap_extents(&caps, 0x4000),
            Err("virtio: capability extent beyond the bar (device fault)")
        );
        let mut caps = live_caps();
        caps.device = Some(CapTriple { bar: 4, offset: 0x3ff0, length: 0x1000 });
        assert_eq!(
            check_cap_extents(&caps, 0x4000),
            Err("virtio: capability extent beyond the bar (device fault)")
        );
        // A u32-wrapping offset + length is widened, never admitted.
        let mut caps = live_caps();
        caps.notify = CapTriple { bar: 4, offset: u32::MAX, length: u32::MAX };
        assert_eq!(
            check_cap_extents(&caps, 0x4000),
            Err("virtio: capability extent beyond the bar (device fault)")
        );
    }

    #[test]
    fn cap_extents_reject_undersized_common_and_device_configs() {
        let mut caps = live_caps();
        caps.common.length = 0x3f;
        assert_eq!(
            check_cap_extents(&caps, 0x4000),
            Err("virtio: common capability smaller than the register block (device fault)")
        );
        caps.common.length = 0x40;
        check_cap_extents(&caps, 0x4000).expect("a 0x40 common cap binds");
        for len in [6u32, 7] {
            caps.device = Some(CapTriple { bar: 4, offset: 0x2000, length: len });
            assert_eq!(
                check_cap_extents(&caps, 0x4000),
                Err(
                    "virtio: device config capability too small for MAC + link status (device fault)"
                ),
                "device length {len}"
            );
        }
        caps.device = Some(CapTriple { bar: 4, offset: 0x2000, length: 8 });
        check_cap_extents(&caps, 0x4000).expect("an 8-byte device config binds");
    }

    #[test]
    fn cap_extents_reject_an_absent_device_capability() {
        let mut caps = live_caps();
        caps.device = None;
        assert_eq!(check_cap_extents(&caps, 0x4000), Err("virtio: no device config capability"));
    }

    #[test]
    fn gpu_event_regs_lock_rank_is_irq_safe_above_heap_alloc() {
        // `virtio_input_pending` -> `gpu_display_event_pending` runs from the
        // EL1 timer IRQ handler (`timer::handle_irq`), so `GPU_EVENT_REGS` must
        // sit in the IRQ-rank band above process/heap locks rather than `DevTop`.
        assert!(super::GPU_EVENT_LOCK_RANK > port::smp::LockRank::HeapAlloc);
    }

    /// The aperture's BAR goes size-aligned past the registers' BAR and
    /// inside the 64-bit window; above the input devices' slots (64 MiB
    /// and 16 MiB steps on, placed independently).
    #[test]
    fn the_host_memory_bar_takes_the_first_aligned_address_past_the_registers() {
        // qemu virt: the window is 512 GiB from 0x8000_0000_00; the
        // registers sit at +16 MiB and are 16 KiB on the gl device.
        let base = 0x8000_0000_00u64;
        let window = 512 << 30;
        let regs_end = base + (16 << 20) + 0x4000;
        let mib = |n: u64| base + (n << 20);
        // The gate's 256 MiB (hostmem=256M).
        assert_eq!(gpu_hostmem_bar_at(base, window, regs_end, 256 << 20), Some(mib(256)));
        assert!(mib(256) > mib(64 + 16), "clear of the input devices' slots");
        assert_eq!(gpu_hostmem_bar_at(base, window, regs_end, 4 << 30), Some(base + (4 << 30)));
        // A small aperture rounds up to its own size past the registers.
        assert_eq!(gpu_hostmem_bar_at(base, window, regs_end, 4 << 20), Some(mib(20)));
        assert_eq!(
            gpu_hostmem_bar_at(base, window, regs_end, 64 << 10),
            Some(mib(16) + (64 << 10))
        );
        // No size, a size that is no BAR size, a BAR the window cannot hold.
        assert_eq!(gpu_hostmem_bar_at(base, window, regs_end, 0), None);
        assert_eq!(gpu_hostmem_bar_at(base, window, regs_end, 3 << 20), None);
        assert_eq!(gpu_hostmem_bar_at(base, 256 << 20, regs_end, 256 << 20), None);
    }
}

// The storage bind's pure decisions, pinned on the host: x86_64's
// q35/pci.rs pins ported, and this arch's own three.  The MMIO path
// around them (ECAM, BAR sizing, the window, the GIC arm) is covered by
// the storage gate's own lines.
#[cfg(test)]
mod blk_tests {
    use super::{
        BLK_BAR_STRIDE, MAX_BLK_DEVICES, blk_bar_at, blk_cache_policy, blk_durability_policy,
        check_blk_cap_extents, int_trigger, is_blk_device, notify_reachable, virtio_irq_targets,
    };
    use drivers::virtio::{CapTriple, Caps, FeatureMask};

    fn live_caps() -> Caps {
        let t = |offset: u32, length: u32| CapTriple { bar: 4, offset, length };
        Caps {
            common: t(0x0000, 0x1000),
            notify: t(0x3000, 0x1000),
            isr: t(0x1000, 0x1000),
            device: Some(t(0x2000, 0x1000)),
            notify_off_multiplier: 4,
            shared_memory: None,
        }
    }

    fn intids(list: &[u32]) -> [u32; MAX_BLK_DEVICES] {
        core::array::from_fn(|i| list.get(i).copied().unwrap_or(0))
    }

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
        let wce = FeatureMask {
            lo: (1 << drivers::virtio::VIRTIO_BLK_F_CONFIG_WCE)
                | (1 << drivers::virtio::VIRTIO_BLK_F_FLUSH),
            hi: 1,
        };
        assert_eq!(blk_cache_policy(&wce), Ok(false));
        let flush = FeatureMask { lo: 1 << drivers::virtio::VIRTIO_BLK_F_FLUSH, hi: 1 };
        assert_eq!(blk_cache_policy(&flush), Ok(true));
        let bare = FeatureMask {
            lo: (1 << drivers::virtio::VIRTIO_BLK_F_RO) | (1 << drivers::virtio::VIRTIO_BLK_F_SIZE_MAX),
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
        let wce = FeatureMask {
            lo: (1 << drivers::virtio::VIRTIO_BLK_F_CONFIG_WCE)
                | (1 << drivers::virtio::VIRTIO_BLK_F_FLUSH),
            hi: 1,
        };
        assert_eq!(blk_durability_policy(&wce, Some(0)), SdDurability::WriteThrough);
        assert_eq!(blk_durability_policy(&wce, Some(1)), SdDurability::Flush);
        assert_eq!(blk_durability_policy(&wce, None), SdDurability::Flush);
        let flush = FeatureMask { lo: 1 << drivers::virtio::VIRTIO_BLK_F_FLUSH, hi: 1 };
        assert_eq!(blk_durability_policy(&flush, None), SdDurability::Flush);
        let bare = FeatureMask {
            lo: (1 << drivers::virtio::VIRTIO_BLK_F_RO) | (1 << drivers::virtio::VIRTIO_BLK_F_SIZE_MAX),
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
        caps.device = Some(CapTriple { bar: 4, offset: 0x2000, length: 8 });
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
        caps.isr = CapTriple { bar: 4, offset: 0x4000, length: 0 };
        assert_eq!(
            check_blk_cap_extents(&caps, 0x4000, 8).unwrap_err(),
            "virtio: zero-length capability extent (device fault)"
        );
        let mut caps = live_caps();
        caps.device = Some(CapTriple { bar: 4, offset: 0x3ff0, length: 0x1000 });
        assert!(check_blk_cap_extents(&caps, 0x4000, 8).unwrap_err().contains("beyond the bar"));
        let mut caps = live_caps();
        caps.common.length = 0x3f;
        assert!(check_blk_cap_extents(&caps, 0x4000, 8).unwrap_err().contains("register block"));
    }

    // Each disk's BAR4 sits one 64 KiB stride further into the window
    // than the last, the first a stride past the NIC's own (the window's
    // base) — and a disk whose BAR cannot live there has none.
    #[test]
    fn each_disks_bar_is_a_stride_past_the_nics_inside_the_window() {
        // qemu virt's 64-bit window, as every arm64 boot prints it: the
        // NIC's BAR4 at 0x8000000000.
        const WIN: u64 = 0x80_0000_0000;
        const SIZE: u64 = 0x80_0000_0000;
        assert_eq!(BLK_BAR_STRIDE, 0x1_0000);
        // The first two, as the storage gate's capture carries them
        // (`pci: bar4 pa 0x8000010000`, then `0x8000020000`): written as
        // the kernel prints them — a hand-grouped literal named another
        // address twice.
        assert_eq!(blk_bar_at(WIN, SIZE, 0, 0x4000), Some(0x8000010000));
        assert_eq!(blk_bar_at(WIN, SIZE, 1, 0x4000), Some(0x8000020000));
        // The last slot the walk records.
        assert_eq!(
            blk_bar_at(WIN, SIZE, (MAX_BLK_DEVICES - 1) as u64, 0x4000),
            Some(WIN + MAX_BLK_DEVICES as u64 * BLK_BAR_STRIDE)
        );
        // A BAR as large as the stride still fits its own step, aligned.
        assert_eq!(blk_bar_at(WIN, SIZE, 2, BLK_BAR_STRIDE), Some(WIN + 3 * BLK_BAR_STRIDE));
        // A larger one has no slot: the next disk's would overlap it.
        assert_eq!(blk_bar_at(WIN, SIZE, 0, BLK_BAR_STRIDE + 0x1000), None);
        assert_eq!(blk_bar_at(WIN, SIZE, 0, 0), None, "no BAR");
        // The window has to hold it: room for exactly one stride does.
        assert_eq!(blk_bar_at(WIN, BLK_BAR_STRIDE, 0, 0x4000), None, "the NIC's stride alone");
        assert_eq!(
            blk_bar_at(WIN, 2 * BLK_BAR_STRIDE, 0, 0x4000),
            Some(WIN + BLK_BAR_STRIDE),
            "the NIC's and the disk's"
        );
        // A base the BAR is not aligned to.
        assert_eq!(blk_bar_at(0x1000, SIZE, 0, 0x4000), None);
        // Past a u64, either end.
        assert_eq!(blk_bar_at(u64::MAX, u64::MAX, 0, 0x4000), None);
        assert_eq!(blk_bar_at(0, u64::MAX, u64::MAX, 0x4000), None);
        assert_eq!(blk_bar_at(0, u64::MAX, 0, u64::MAX), None);
    }

    // A disk's interrupt finds its own unit and nothing else.  The
    // values are the machine's, read from a boot: qemu virt's DTB gives
    // INTA the SPI 3 + slot mod 4, so the NIC in slot 1 is INTID 36 and
    // the gate's disks in slots 3 and 4 are 38 and 35 — a later slot's
    // line is not a higher number.
    #[test]
    fn an_interrupt_finds_its_disk_and_no_other() {
        let bound = intids(&[38, 35]);
        assert_eq!(virtio_irq_targets(0, &bound, 38), (false, 0b0001));
        assert_eq!(virtio_irq_targets(0, &bound, 35), (false, 0b0010));
        assert_eq!(virtio_irq_targets(0, &bound, 37), (false, 0), "no disk there");
        assert_eq!(virtio_irq_targets(36, &bound, 36), (true, 0), "the NIC's is not a disk's");
        assert_eq!(virtio_irq_targets(0, &bound, 0), (false, 0), "0 is no disk's");
        assert_eq!(virtio_irq_targets(0, &intids(&[]), 38), (false, 0), "nothing bound");
    }

    // Shared PCI INTx: qemu virt routes INTA of slot 1 (the NIC) and
    // slot 5 (a gate disk) to the same GIC INTID.  A level line stays
    // asserted until every device on it is acked: the dispatch must run
    // the NIC and every disk whose INTID matches, not just the first.
    #[test]
    fn a_shared_intx_line_targets_every_device_on_it() {
        let bound = intids(&[35, 36, 38, 36]);
        assert_eq!(virtio_irq_targets(36, &bound, 36), (true, 0b1010));
        assert_eq!(virtio_irq_targets(36, &bound, 35), (false, 0b0001));
        assert_eq!(virtio_irq_targets(36, &bound, 37), (false, 0));
        assert_eq!(virtio_irq_targets(36, &intids(&[]), 36), (true, 0));
        assert_eq!(virtio_irq_targets(0, &bound, 0), (false, 0));
    }

    // The route line's trigger words, from the flags cell.
    #[test]
    fn an_interrupts_trigger_has_its_name() {
        assert_eq!(int_trigger(0x04), "level-high", "the committed DTBs");
        assert_eq!(int_trigger(0x01), "edge-rising");
        assert_eq!(int_trigger(0x05), "level-high", "level wins when both are set");
        assert_eq!(int_trigger(0x00), "unknown-trigger");
        assert_eq!(int_trigger(0x08), "unknown-trigger", "a bit that is neither");
    }

    // WR-01: the notify's u16 must land inside the notify cap.
    #[test]
    fn a_notify_must_land_inside_its_capability() {
        assert!(notify_reachable(0, 0x1000), "the live queue-0 shape");
        assert!(notify_reachable(4, 0x1000), "the live queue-1 shape");
        assert!(notify_reachable(0xFFE, 0x1000), "the last u16 that fits");
        assert!(!notify_reachable(0x1000, 0x1000), "a u16 write past the cap end");
        assert!(!notify_reachable(0xFFF, 0x1000), "a straddling write");
    }
}

#[cfg(test)]
mod nvme_tests {
    use super::{NVME_BAR_OFFSET, NVME_BAR_STRIDE, bar_is_64, is_nvme_class, nvme_bar_at};

    fn class_rev(base: u32, subclass: u32, progif: u32, rev: u32) -> u32 {
        (base << 24) | (subclass << 16) | (progif << 8) | rev
    }

    // NVMe Express is class 01h, subclass 08h, prog-if 02h; the revision
    // byte is not part of the match, and neighbouring storage classes do
    // not match.
    #[test]
    fn an_nvme_controller_is_class_01_08_02() {
        assert!(is_nvme_class(class_rev(0x01, 0x08, 0x02, 0x00)));
        assert!(is_nvme_class(class_rev(0x01, 0x08, 0x02, 0xff)));
        for (base, subclass, progif) in [
            (0x01, 0x08, 0x01),
            (0x01, 0x08, 0x00),
            (0x01, 0x06, 0x02),
            (0x02, 0x08, 0x02),
            (0x01, 0x04, 0x02),
        ] {
            assert!(
                !is_nvme_class(class_rev(base, subclass, progif, 0x00)),
                "{base:02x}:{subclass:02x}:{progif:02x} is not NVMe Express"
            );
        }
    }

    // BAR type bits: bit 0 clear and bits 2:1 == 0b10 is a 64-bit memory
    // BAR; 32-bit memory and I/O BARs are not.
    #[test]
    fn a_bar0_low_dword_names_64_bit_memory() {
        assert!(bar_is_64(0x0000_0004), "64-bit memory");
        assert!(bar_is_64(0x0000_000c), "64-bit prefetchable memory");
        assert!(!bar_is_64(0x0000_0000), "32-bit memory");
        assert!(!bar_is_64(0x0000_0001), "I/O");
        assert!(!bar_is_64(0x0000_0006), "reserved type");
    }

    // The controller's BAR0 comes from the DTB's 64-bit window at its
    // own 256 KiB stride past the window base, size-aligned and inside
    // the window — never a hardcoded absolute address.
    #[test]
    fn nvme_bar0_is_placed_in_the_dtb_window() {
        const WIN: u64 = 0x80_0000_0000;
        const SIZE: u64 = 0x80_0000_0000;
        assert_eq!(NVME_BAR_OFFSET, 8 << 20);
        assert_eq!(NVME_BAR_STRIDE, 256 << 10);
        assert_eq!(nvme_bar_at(WIN, SIZE, 0, 0x4000), Some(WIN + NVME_BAR_OFFSET));
        assert_eq!(
            nvme_bar_at(WIN, SIZE, 1, 0x4000),
            Some(WIN + NVME_BAR_OFFSET + NVME_BAR_STRIDE)
        );
        assert_eq!(
            nvme_bar_at(WIN, SIZE, 2, 0x10000),
            Some(WIN + NVME_BAR_OFFSET + 2 * NVME_BAR_STRIDE)
        );
        assert_eq!(nvme_bar_at(WIN, SIZE, 0, NVME_BAR_STRIDE), Some(WIN + NVME_BAR_OFFSET));
        assert_eq!(nvme_bar_at(WIN, SIZE, 0, 0), None, "no BAR");
        assert_eq!(nvme_bar_at(WIN, SIZE, 0, 3 << 20), None, "not a power of two");
        assert_eq!(
            nvme_bar_at(WIN, SIZE, 0, NVME_BAR_STRIDE + 0x1000),
            None,
            "larger than a stride"
        );
        assert_eq!(
            nvme_bar_at(WIN, NVME_BAR_OFFSET + 0x4000, 0, 0x4000),
            Some(WIN + NVME_BAR_OFFSET),
            "the BAR ends exactly at the window's end"
        );
        assert_eq!(
            nvme_bar_at(WIN, NVME_BAR_OFFSET + 0x3fff, 0, 0x4000),
            None,
            "window too small"
        );
        assert_eq!(nvme_bar_at(u64::MAX, u64::MAX, 0, 0x4000), None);
        assert_eq!(nvme_bar_at(0, u64::MAX, usize::MAX, 0x4000), None);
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
    fn dirty_hints_never_narrow_virt_scanout() {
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
            assert_eq!(run.0, baseline.0, "virt hint {hint:?} changed pixels");
            assert_eq!(run.1, baseline.1, "virt hint {hint:?} changed frame");
            assert_eq!(run.2, baseline.2, "virt hint {hint:?} changed writes");
            assert!(run.0.iter().all(|&b| b != 0xA5), "virt hint {hint:?} left sentinels");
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
