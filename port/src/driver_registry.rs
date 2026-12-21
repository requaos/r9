//! Table-driven FDT and PCIe driver probe registry.
//!
//! Descriptor tables are static slices; probing is zero-allocation and
//! `no_std` compatible.  The node handle passed to FDT probes is the
//! flattened traversal index (`dt.nodes().nth(index)`), as the FDT parser
//! does not expose raw struct offsets.

use crate::Result;
use crate::fdt::{DeviceTree, Node};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbePriority {
    IrqController = 0,
    ClockReset = 1,
    BusController = 2,
    Device = 3,
}

pub struct FdtDriver<Ctx> {
    pub name: &'static str,
    pub compatibles: &'static [&'static str],
    pub priority: ProbePriority,
    pub probe: fn(&mut Ctx, &DeviceTree, usize) -> Result<()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PciMatch {
    pub vendor: Option<u16>,
    pub device: Option<u16>,
    pub class: Option<u8>,
    pub subclass: Option<u8>,
    pub prog_if: Option<u8>,
}

impl PciMatch {
    /// Every `Some` field must equal the device's field; `None` is a wildcard.
    pub fn matches<D: PciId + ?Sized>(&self, dev: &D) -> bool {
        self.vendor.is_none_or(|v| v == dev.vendor())
            && self.device.is_none_or(|v| v == dev.device())
            && self.class.is_none_or(|v| v == dev.class())
            && self.subclass.is_none_or(|v| v == dev.subclass())
            && self.prog_if.is_none_or(|v| v == dev.prog_if())
    }
}

/// Device identity fields consumed by [`probe_pci_table`].
pub trait PciId {
    fn vendor(&self) -> u16;
    fn device(&self) -> u16;
    fn class(&self) -> u8;
    fn subclass(&self) -> u8;
    fn prog_if(&self) -> u8;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciDevice {
    pub vendor: u16,
    pub device: u16,
    pub class: u8,
    pub subclass: u8,
    pub prog_if: u8,
}

impl PciId for PciDevice {
    fn vendor(&self) -> u16 {
        self.vendor
    }

    fn device(&self) -> u16 {
        self.device
    }

    fn class(&self) -> u8 {
        self.class
    }

    fn subclass(&self) -> u8 {
        self.subclass
    }

    fn prog_if(&self) -> u8 {
        self.prog_if
    }
}

pub struct PciDriver<Ctx, Dev> {
    pub name: &'static str,
    pub matcher: PciMatch,
    pub probe: fn(&mut Ctx, &Dev) -> Result<()>,
}

/// Tally of probe activity.
///
/// `matched` counts driver/node (FDT) or driver/device (PCI) pairs selected
/// for probing; `probed` counts Ok returns and `failed` counts Err returns.
/// `skipped` counts non-excluded drivers that matched no node/device;
/// `excluded` counts drivers filtered out by `nodrv=`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProbeSummary {
    pub matched: usize,
    pub probed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub excluded: usize,
    pub last_error: Option<&'static str>,
    pub last_failed_driver: Option<&'static str>,
}

const PRIORITY_ORDER: [ProbePriority; 4] = [
    ProbePriority::IrqController,
    ProbePriority::ClockReset,
    ProbePriority::BusController,
    ProbePriority::Device,
];

/// True when a `nodrv=<name1>,<name2>` token on the boot cmdline names
/// `name` exactly.  Whitespace around entries is ignored; parsing allocates
/// nothing.
pub fn nodrv_excludes(cmdline: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let bytes = cmdline.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }
        if !cmdline[i..].starts_with("nodrv=") {
            while i < len && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            continue;
        }
        i += "nodrv=".len();
        loop {
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let start = i;
            while i < len && bytes[i] != b',' && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if &bytes[start..i] == name.as_bytes() {
                return true;
            }
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < len && bytes[i] == b',' {
                i += 1;
                continue;
            }
            break;
        }
    }
    false
}

fn node_matches_compatibles(dt: &DeviceTree<'_>, node: &Node, compatibles: &[&str]) -> bool {
    let Some(prop) = dt.property(node, "compatible") else {
        return false;
    };
    let Some(value) = dt.property_value_bytes(&prop) else {
        return false;
    };
    compatibles.iter().any(|compatible| {
        !compatible.is_empty()
            && value.split(|byte| *byte == 0).any(|entry| entry == compatible.as_bytes())
    })
}

fn record_result(summary: &mut ProbeSummary, driver: &'static str, result: Result<()>) {
    match result {
        Ok(()) => summary.probed += 1,
        Err(err) => {
            summary.failed += 1;
            summary.last_error = Some(err);
            summary.last_failed_driver = Some(driver);
        }
    }
}

/// Probe FDT drivers in priority order with no cmdline exclusions.
pub fn probe_fdt_table<Ctx>(
    dt: &DeviceTree<'_>,
    drivers: &[FdtDriver<Ctx>],
    ctx: &mut Ctx,
) -> ProbeSummary {
    probe_fdt_table_cmdline(dt, drivers, ctx, "")
}

/// Probe FDT drivers in priority order, preserving table order within each
/// priority.  Every node matching any of a driver's compatible strings is
/// probed once, in flattened node order; probe errors are recorded and
/// probing continues.
pub fn probe_fdt_table_cmdline<Ctx>(
    dt: &DeviceTree<'_>,
    drivers: &[FdtDriver<Ctx>],
    ctx: &mut Ctx,
    cmdline: &str,
) -> ProbeSummary {
    let mut summary = ProbeSummary::default();
    for priority in PRIORITY_ORDER {
        for driver in drivers.iter().filter(|driver| driver.priority == priority) {
            if nodrv_excludes(cmdline, driver.name) {
                summary.excluded += 1;
                continue;
            }
            let mut matched_any = false;
            for (index, node) in dt.nodes().enumerate() {
                if !node_matches_compatibles(dt, &node, driver.compatibles) {
                    continue;
                }
                matched_any = true;
                summary.matched += 1;
                let result = (driver.probe)(ctx, dt, index);
                record_result(&mut summary, driver.name, result);
            }
            if !matched_any {
                summary.skipped += 1;
            }
        }
    }
    summary
}

/// Probe PCI drivers in device-slice order with no cmdline exclusions.
pub fn probe_pci_table<Ctx, Dev: PciId>(
    devices: &[Dev],
    drivers: &[PciDriver<Ctx, Dev>],
    ctx: &mut Ctx,
) -> ProbeSummary {
    probe_pci_table_cmdline(devices, drivers, ctx, "")
}

/// Probe every matching driver for each device, walking devices in slice
/// order then drivers in table order.  Probe errors are recorded and
/// probing continues.
pub fn probe_pci_table_cmdline<Ctx, Dev: PciId>(
    devices: &[Dev],
    drivers: &[PciDriver<Ctx, Dev>],
    ctx: &mut Ctx,
    cmdline: &str,
) -> ProbeSummary {
    let mut summary = ProbeSummary::default();
    for driver in drivers {
        if nodrv_excludes(cmdline, driver.name) {
            summary.excluded += 1;
        } else if !devices.iter().any(|device| driver.matcher.matches(device)) {
            summary.skipped += 1;
        }
    }
    for device in devices {
        for driver in drivers {
            if nodrv_excludes(cmdline, driver.name) || !driver.matcher.matches(device) {
                continue;
            }
            summary.matched += 1;
            let result = (driver.probe)(ctx, device);
            record_result(&mut summary, driver.name, result);
        }
    }
    summary
}
