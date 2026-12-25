//! Orange Pi 5 Pro (RK3588S) live device discovery, registration and IRQ
//! dispatch support.
//!
//! Probes and publishes: RK3588 TRNG + DW watchdog + HYM8563 RTC/CLKOUT,
//! pcie2x1l1 NVMe (`#S` devsd) via DWC PCIe + Naneng CombPHY, the 128 GB
//! eMMC (`dwcmshc`), AP6256 SDIO prep (`dw-mshc`), xHCI USB 3.0/HID,
//! pcie2x1l2 YT6801 Ethernet (`#l`) and simplefb (`#i`).
//! Every init is tolerant on absence.

#![allow(dead_code)]

#[cfg(any(test, feature = "drv-usb-hid", feature = "drv-yt6801"))]
use alloc::boxed::Box;
#[cfg(any(test, feature = "drv-nvme"))]
use alloc::vec;
#[cfg(any(test, feature = "drv-nvme", feature = "drv-usb-hid", feature = "drv-yt6801"))]
use alloc::vec::Vec;
#[cfg(any(test, feature = "drv-rk3588-aux", feature = "drv-simplefb"))]
use core::cell::SyncUnsafeCell;
#[cfg(any(test, feature = "drv-rk3588-aux"))]
use core::sync::atomic::{AtomicBool, Ordering};

#[cfg(any(
    test,
    feature = "drv-rk3588-soc",
    feature = "drv-nvme",
    feature = "drv-yt6801",
    feature = "drv-simplefb"
))]
use port::Result;
#[cfg(any(test, feature = "drv-simplefb"))]
use port::devdraw::{Framebuffer2D, Rect};
#[cfg(any(test, feature = "drv-yt6801"))]
use port::devether::EtherDriverOps;
use drivers::driver_registry::{
    FdtDriver, PciDevice, PciDriver, PciMatch, ProbePriority, probe_fdt_table_cmdline,
    probe_pci_table_cmdline,
};
use port::fdt::DeviceTree;
#[cfg(any(test, feature = "drv-usb-hid", feature = "drv-yt6801"))]
use port::mcslock::IrqSpinLock;
#[cfg(any(test, feature = "drv-rk3588-aux", feature = "drv-nvme", feature = "drv-sdhci"))]
use port::mcslock::Lock;
#[cfg(any(
    test,
    feature = "drv-rk3588-aux",
    feature = "drv-nvme",
    feature = "drv-sdhci",
    feature = "drv-usb-hid",
    feature = "drv-yt6801"
))]
use port::mcslock::LockNode;
#[cfg(any(
    test,
    feature = "drv-rk3588-aux",
    feature = "drv-nvme",
    feature = "drv-yt6801",
    feature = "drv-simplefb"
))]
use port::mem::{PhysAddr, PhysRange};
#[cfg(any(test, feature = "drv-usb-hid", feature = "drv-yt6801"))]
use port::smp::LockRank;

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
use port::devsd::{
    BlkReq, SdData, SdDriverOps, VIRTIO_BLK_T_DISCARD, VIRTIO_BLK_T_FLUSH, VIRTIO_BLK_T_IN,
    VIRTIO_BLK_T_OUT,
};
#[cfg(any(
    test,
    all(
        feature = "drv-dw-mshc",
        feature = "drv-brcmfmac",
        feature = "drv-ap6256-bt-wpa",
        feature = "drv-rk3588-soc"
    )
))]
use drivers::dw_mshc::{
    BusConfig as MshcBusConfig, BusWidth as MshcBusWidth, ResponseType as MshcResponseType,
};
#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    ),
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
use drivers::dwc_pcie::{
    self, AtuType, BarAllocator, LinkSpeed, OutboundRegion, RcConfig, PCI_BAR0_OFF,
};
#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
use drivers::nvme::{DsmRange, NvmeController, NvmeDma as _};
#[cfg(any(test, feature = "drv-rk3588-aux"))]
use drivers::rk3588_aux::{DwWdt, RkTrng};
#[cfg(any(test, feature = "drv-rk3588-soc"))]
use drivers::rk3588_soc::{GpioPin, GpioV2, gpio_bank_base};
#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    ),
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
use drivers::rk3588_soc::{CombPhy, PcieApb};
#[cfg(any(test, feature = "drv-sdhci"))]
use drivers::sdhci::{BusVoltage, BusWidth, Command, ResponseType, Sdhci};
#[cfg(any(test, feature = "drv-simplefb"))]
use drivers::simplefb::SimpleFbConfig;
#[cfg(any(test, feature = "drv-usb-hid"))]
use drivers::usb_hid::{MouseSample, XhciHidHost};

#[cfg(any(
    test,
    feature = "drv-rk3588-aux",
    feature = "drv-nvme",
    feature = "drv-sdhci",
    feature = "drv-dw-mshc",
    feature = "drv-usb-hid",
    feature = "drv-yt6801"
))]
use super::drivers::{Mmio, map_block};
#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    ),
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
use super::drivers::{ContigDma, alloc_contig_dma};
#[cfg(any(test, feature = "drv-usb-hid"))]
use super::drivers::OpiDma;
#[cfg(any(
    test,
    all(
        feature = "drv-dw-mshc",
        feature = "drv-brcmfmac",
        feature = "drv-ap6256-bt-wpa",
        feature = "drv-rk3588-soc"
    )
))]
use super::drivers::WifiSdioBus;

#[cfg(not(test))]
use port::println;

// ---------------------------------------------------------------------------
// Board address map (docs/bare-metal-targets-orangepi5-rv2.md §1.2)
// ---------------------------------------------------------------------------

pub const TRNG_BASE: u64 = 0xFE37_8000;
pub const WDT_BASE: u64 = 0xFEAF_0000;
pub const EMMC_BASE: u64 = 0xFE2E_0000;
pub const SDIO_BASE: u64 = 0xFE2D_0000;
pub const XHCI_BASE: u64 = 0xFC00_0000;

pub const NVME_APB_BASE: u64 = 0xFE18_0000;
pub const NVME_DBI_BASE: u64 = 0x0000_000A_40C0_0000;
pub const NVME_CFG_BASE: u64 = 0xF300_0000;
pub const NVME_PHY_BASE: u64 = 0xFEE2_0000;
pub const NVME_IO_BASE: u64 = 0xF310_0000;
pub const NVME_MEM32_BASE: u64 = 0xF320_0000;
pub const NVME_MEM64_BASE: u64 = 0x0000_0009_C000_0000;
pub const NVME_IO_SIZE: u64 = 0x10_0000;
pub const NVME_MEM32_SIZE: u64 = 14 * 1024 * 1024;
pub const NVME_MEM64_SIZE: u64 = 1 << 30;
pub const NVME_CFG_SIZE: u64 = 0x10_0000;
pub const NVME_DBI_SIZE: usize = 0x40_0000;
pub const NVME_BUS_START: u8 = 0x30;
pub const NVME_BUS_END: u8 = 0x3F;
pub const NVME_IRQ_SYS_SPI: u32 = 248;
pub const NVME_IRQ_PMC_SPI: u32 = 247;
pub const NVME_IRQ_MSG_SPI: u32 = 246;
pub const NVME_IRQ_LEGACY_SPI: u32 = 245;
pub const NVME_IRQ_ERR_SPI: u32 = 244;
pub const NVME_LEGACY_INTID: u32 = 32 + NVME_IRQ_LEGACY_SPI;
pub const NVME_MSI_MAP_BASE: u32 = 0x3000;

pub const PIPE_PHY0_GRF_BASE: u64 = 0xFD5B_C000;
pub const GPIO4_BASE: u64 = 0xFEC5_0000;

pub const EMMC_IRQ_SPI: u32 = 205;
pub const SDIO_IRQ_SPI: u32 = 204;
pub const XHCI_IRQ_SPI: u32 = 220;

/// PERST# for pcie2x1l1 NVMe: GPIO4_A2, active high per the board DT.
#[cfg(any(test, feature = "drv-rk3588-soc"))]
pub const GPIO_NVME_PERST: GpioPin = GpioPin::new(4, 0, 2, true);
/// AP6256 WL_REG_ON: GPIO0_D0, active-low via sdio_pwrseq.
#[cfg(any(test, feature = "drv-rk3588-soc"))]
pub const GPIO_WIFI_WL_REG_ON: GpioPin = GpioPin::new(0, 3, 0, false);
/// USB3 Type-A VBUS enable: GPIO0_C4, active high.
#[cfg(any(test, feature = "drv-rk3588-soc"))]
pub const GPIO_USB_VBUS: GpioPin = GpioPin::new(0, 2, 4, true);

// pcie2x1l2 / YT6801 wiring.
pub const YT6801_APB_BASE: u64 = 0xFE19_0000;
pub const YT6801_DBI_BASE: u64 = 0x0000_000A_4100_0000;
pub const YT6801_CFG_BASE: u64 = 0xF400_0000;
pub const YT6801_PHY_BASE: u64 = 0xFEE0_0000;
pub const YT6801_BUS_START: u8 = 0x40;
pub const YT6801_BUS_END: u8 = 0x4F;
pub const YT6801_MEM32_BASE: u64 = 0xF420_0000;
pub const YT6801_MEM64_BASE: u64 = 0x0000_000A_0000_0000;
pub const YT6801_LEGACY_INTID: u32 = 32 + 250;
#[cfg(any(test, feature = "drv-rk3588-soc"))]
pub const GPIO_ETH_POWER: GpioPin = GpioPin::new(3, 1, 7, true);
#[cfg(any(test, feature = "drv-rk3588-soc"))]
pub const GPIO_ETH_PERST: GpioPin = GpioPin::new(3, 3, 1, true);

fn delay_us(us: u64) {
    let hz = super::timer::raw_counter_freq();
    if hz > 0 {
        let delta = hz.saturating_mul(us) / 1_000_000;
        let start = super::timer::raw_counter();
        while super::timer::raw_counter().wrapping_sub(start) < delta {
            core::hint::spin_loop();
        }
    } else {
        crate::io::delay(us.min(u64::from(u32::MAX)) as u32);
    }
}

fn delay_ms(ms: u64) {
    delay_us(ms.saturating_mul(1000));
}

#[cfg(any(test, feature = "drv-rk3588-soc"))]
fn drive_gpio(pin: GpioPin, asserted: bool) -> Result<()> {
    let base = gpio_bank_base(pin.bank)?;
    let mmio = map_block("gpio", base, 0x100)?;
    let gpio = GpioV2::new(&mmio);
    gpio.drive(pin, asserted)
}

// ---------------------------------------------------------------------------
// RK3588 TRNG (entropy)
// ---------------------------------------------------------------------------

#[cfg(any(test, feature = "drv-rk3588-aux"))]
struct RngState {
    mmio: Mmio,
}

// SAFETY: RngState only contains a mapped MMIO range and is accessed under
// the RNG_STATE Lock.
#[cfg(any(test, feature = "drv-rk3588-aux"))]
unsafe impl Send for RngState {}

#[cfg(any(test, feature = "drv-rk3588-aux"))]
static RNG_STATE: Lock<Option<RngState>> = Lock::new("orangepi5pro-rng", None);

#[cfg(any(test, feature = "drv-rk3588-aux"))]
fn find_reg_or(dt: &DeviceTree, compats: &[&str], fallback: (u64, usize)) -> (u64, usize) {
    for compat in compats {
        if let Some(node) = dt.find_compatible(compat).next()
            && let Some(reg) = dt
                .property_translated_reg_iter(node)
                .next()
                .and_then(|r| r.regblock())
        {
            let range = PhysRange::from(&reg);
            return (range.start().addr(), range.size().max(4096));
        }
    }
    fallback
}

#[cfg(any(test, feature = "drv-rk3588-aux"))]
fn init_rng(dt: &DeviceTree) {
    let (base, len) = find_reg_or(dt, &["rockchip,rk3588-rng", "rockchip,crypto-rng"], (TRNG_BASE, 4096));
    let Ok(mmio) = map_block("rk3588-trng", base, len) else {
        println!("orangepi5pro: trng map failed");
        return;
    };
    let mut probe = [0u8; 32];
    let ready = RkTrng::new(mmio.clone()).harvest(&mut probe).is_ok();
    let node = LockNode::new();
    *RNG_STATE.lock(&node) = Some(RngState { mmio });
    println!("orangepi5pro: trng ready @ {base:#x} (harvest_ok={ready})");
}

/// Fill `out` from the RK3588 hardware TRNG; returns bytes written.
#[cfg(any(test, feature = "drv-rk3588-aux"))]
pub fn rng_fill(out: &mut [u8]) -> usize {
    if out.is_empty() {
        return 0;
    }
    let node = LockNode::new();
    let guard = RNG_STATE.lock(&node);
    let Some(state) = guard.as_ref() else {
        return 0;
    };
    let rng = RkTrng::new(state.mmio.clone());
    let mut done = 0usize;
    while done < out.len() {
        let mut block = [0u8; 32];
        if rng.harvest(&mut block).is_err() {
            break;
        }
        let n = (out.len() - done).min(block.len());
        out[done..done + n].copy_from_slice(&block[..n]);
        done += n;
    }
    done
}

#[cfg(not(any(test, feature = "drv-rk3588-aux")))]
pub fn rng_fill(_out: &mut [u8]) -> usize {
    0
}

// ---------------------------------------------------------------------------
// Synopsys DW watchdog (heartbeat)
// ---------------------------------------------------------------------------

#[cfg(any(test, feature = "drv-rk3588-aux"))]
static WDT_MMIO: SyncUnsafeCell<Option<Mmio>> = SyncUnsafeCell::new(None);
#[cfg(any(test, feature = "drv-rk3588-aux"))]
static WDT_ENABLED: AtomicBool = AtomicBool::new(false);

#[cfg(any(test, feature = "drv-rk3588-aux"))]
fn init_watchdog(dt: &DeviceTree) {
    let (base, len) = find_reg_or(dt, &["snps,dw-wdt", "rockchip,rk3588-wdt"], (WDT_BASE, 4096));
    let Ok(mmio) = map_block("rk3588-wdt", base, len) else {
        println!("orangepi5pro: wdt map failed");
        return;
    };
    let wdt = DwWdt::new(mmio.clone());
    // Max period (~89 s at 24 MHz): board init runs with IRQs masked on the
    // dev_exec path, so the CPU0-tick kick does not start until the first
    // process returns to EL0.  A short period resets mid-boot.
    if let Err(e) = wdt.set_period(0x0F) {
        println!("orangepi5pro: wdt period failed: {e}");
        return;
    }
    wdt.enable();
    wdt.kick();
    // SAFETY: publish-once at boot before IRQs unmask; read-only thereafter.
    unsafe { *WDT_MMIO.get() = Some(mmio) };
    WDT_ENABLED.store(true, Ordering::Release);
    println!("orangepi5pro: watchdog @ {base:#x} armed (kicked from CPU0 tick)");
}

/// Kick the DW watchdog from the 1 kHz timer tick.
#[cfg(any(test, feature = "drv-rk3588-aux"))]
pub fn heartbeat() {
    if !WDT_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: WDT_MMIO is write-once at boot before any IRQ; reads are lock-free.
    let guard = unsafe { &*WDT_MMIO.get() };
    if let Some(mmio) = guard.as_ref() {
        DwWdt::new(mmio.clone()).kick();
    }
}

#[cfg(not(any(test, feature = "drv-rk3588-aux")))]
pub fn heartbeat() {}

// ---------------------------------------------------------------------------
// NVMe on pcie2x1l1 -> #S (devsd)
// ---------------------------------------------------------------------------

const NVME_ADMIN_SQ_OFF: u64 = 0x0000;
const NVME_ADMIN_CQ_OFF: u64 = 0x1000;
const NVME_IO_SQ_OFF: u64 = 0x2000;
const NVME_IO_CQ_OFF: u64 = 0x3000;
const NVME_IDENTIFY_OFF: u64 = 0x4000;
const NVME_PRP_LIST_OFF: u64 = 0x5000;
const NVME_DATA_OFF: u64 = 0x6000;
const NVME_DMA_MAP_LEN: usize = 0x16000;

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
struct OpiNvmeDma {
    dma: ContigDma,
}

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
impl OpiNvmeDma {
    fn phys(&self, off: u64) -> u64 {
        self.dma.base_pa + off
    }
}

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
impl drivers::nvme::NvmeDma for OpiNvmeDma {
    fn admin_sq_phys(&self) -> u64 {
        self.phys(NVME_ADMIN_SQ_OFF)
    }
    fn admin_cq_phys(&self) -> u64 {
        self.phys(NVME_ADMIN_CQ_OFF)
    }
    fn io_sq_phys(&self) -> u64 {
        self.phys(NVME_IO_SQ_OFF)
    }
    fn io_cq_phys(&self) -> u64 {
        self.phys(NVME_IO_CQ_OFF)
    }
    fn identify_phys(&self) -> u64 {
        self.phys(NVME_IDENTIFY_OFF)
    }
    fn prp_list_phys(&self) -> u64 {
        self.phys(NVME_PRP_LIST_OFF)
    }
    fn data_phys(&self) -> u64 {
        self.phys(NVME_DATA_OFF)
    }
    fn read_u8(&self, phys: u64, off: usize) -> u8 {
        self.dma.read_u8(phys + off as u64)
    }
    fn write_u8(&self, phys: u64, off: usize, val: u8) {
        self.dma.write_u8(phys + off as u64, val);
    }
    fn sync_for_device(&self, phys: u64, len: usize) {
        self.dma.sync_for_device(phys, len);
    }
    fn sync_for_cpu(&self, phys: u64, len: usize) {
        self.dma.sync_for_cpu(phys, len);
    }
}

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
struct LiveNvme {
    ctrl: NvmeController<Mmio, OpiNvmeDma>,
    sectors: u64,
    slot_buf: Vec<u8>,
    pending_ok: Option<bool>,
    drain_seq: u16,
}

// SAFETY: LiveNvme is exclusively accessed under the LIVE_NVME Lock.
#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
unsafe impl Send for LiveNvme {}

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
static LIVE_NVME: Lock<Option<LiveNvme>> = Lock::new("orangepi5pro-nvme", None);

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn nvme_capacity(unit: usize) -> u64 {
    if unit != 0 {
        return 0;
    }
    let node = LockNode::new();
    LIVE_NVME.lock(&node).as_ref().map_or(0, |n| n.sectors)
}

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn nvme_flush_after_write(unit: usize) -> bool {
    unit == 0
}

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn nvme_queue_state(unit: usize) -> (bool, u16) {
    if unit != 0 {
        return (false, 0);
    }
    let node = LockNode::new();
    match LIVE_NVME.lock(&node).as_ref() {
        Some(n) => (n.pending_ok.is_some(), n.drain_seq),
        None => (false, 0),
    }
}

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn nvme_poll(unit: usize) -> Option<bool> {
    if unit != 0 {
        return None;
    }
    let node = LockNode::new();
    let mut guard = LIVE_NVME.lock(&node);
    let n = guard.as_mut()?;
    let ok = n.pending_ok.take()?;
    n.drain_seq = n.drain_seq.wrapping_add(1);
    Some(ok)
}

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn nvme_take(unit: usize, dst: &mut [u8]) -> Result<()> {
    if unit != 0 {
        return Err("nvme: bad unit");
    }
    let node = LockNode::new();
    let guard = LIVE_NVME.lock(&node);
    let n = guard.as_ref().ok_or("nvme: not initialized")?;
    if dst.len() > n.slot_buf.len() {
        return Err("nvme: read length exceeds slot");
    }
    dst.copy_from_slice(&n.slot_buf[..dst.len()]);
    Ok(())
}

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn nvme_read_sectors(
    ctrl: &mut NvmeController<Mmio, OpiNvmeDma>,
    sector512: u64,
    out: &mut [u8],
) -> Result<()> {
    if out.is_empty() || !out.len().is_multiple_of(512) {
        return Err("nvme: read length not 512-aligned");
    }
    let block_size = u64::from(ctrl.block_size());
    if block_size == 512 {
        let nlb = (out.len() / 512) as u32;
        ctrl.read(1, sector512, nlb)?;
        let data_phys = ctrl.dma().data_phys();
        ctrl.dma().read_bytes(data_phys, 0, out);
        return Ok(());
    }
    if block_size == 4096 {
        let mut block = vec![0u8; 4096];
        let mut done = 0usize;
        while done < out.len() {
            let sector = sector512 + (done / 512) as u64;
            let lba = sector / 8;
            let off = ((sector % 8) * 512) as usize;
            ctrl.read(1, lba, 1)?;
            let data_phys = ctrl.dma().data_phys();
            ctrl.dma().read_bytes(data_phys, 0, &mut block);
            let n = (out.len() - done).min(512);
            out[done..done + n].copy_from_slice(&block[off..off + n]);
            done += n;
        }
        return Ok(());
    }
    Err("nvme: unsupported LBA size")
}

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn nvme_write_sectors(
    ctrl: &mut NvmeController<Mmio, OpiNvmeDma>,
    sector512: u64,
    data: &[u8],
) -> Result<()> {
    if data.is_empty() || !data.len().is_multiple_of(512) {
        return Err("nvme: write length not 512-aligned");
    }
    let block_size = u64::from(ctrl.block_size());
    if block_size == 512 {
        let nlb = (data.len() / 512) as u32;
        ctrl.write(1, sector512, nlb, data)?;
        return Ok(());
    }
    if block_size == 4096 {
        let mut block = vec![0u8; 4096];
        let mut done = 0usize;
        while done < data.len() {
            let sector = sector512 + (done / 512) as u64;
            let lba = sector / 8;
            let off = ((sector % 8) * 512) as usize;
            // 4Kn drive: read-modify-write the containing 4096-byte LBA.
            ctrl.read(1, lba, 1)?;
            let data_phys = ctrl.dma().data_phys();
            ctrl.dma().read_bytes(data_phys, 0, &mut block);
            let n = (data.len() - done).min(512);
            block[off..off + n].copy_from_slice(&data[done..done + n]);
            ctrl.write(1, lba, 1, &block)?;
            done += n;
        }
        return Ok(());
    }
    Err("nvme: unsupported LBA size")
}

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn nvme_post(unit: usize, req: BlkReq, data: SdData<'_>) -> Result<()> {
    if unit != 0 {
        return Err("nvme: bad unit");
    }
    let node = LockNode::new();
    let mut guard = LIVE_NVME.lock(&node);
    let nvme = guard.as_mut().ok_or("nvme: not initialized")?;
    let res: Result<()> = match (req.typ, data) {
        (VIRTIO_BLK_T_IN, SdData::Read { len }) => {
            let len = len as usize;
            if len == 0 || len > nvme.slot_buf.capacity() {
                Err("nvme: read length out of range")
            } else {
                nvme.slot_buf.resize(len, 0);
                nvme_read_sectors(&mut nvme.ctrl, req.sector, &mut nvme.slot_buf[..len])
            }
        }
        (VIRTIO_BLK_T_OUT, SdData::Write(bytes)) => {
            nvme_write_sectors(&mut nvme.ctrl, req.sector, bytes)
        }
        (VIRTIO_BLK_T_FLUSH, _) => nvme.ctrl.flush(1),
        (VIRTIO_BLK_T_DISCARD, SdData::Discard { sectors }) => {
            if nvme.ctrl.controller_info().is_some_and(|info| info.dsm) {
                let ranges = [DsmRange { cattr: 0, nlb: sectors, slba: req.sector }];
                nvme.ctrl.trim(1, &ranges)
            } else {
                Ok(())
            }
        }
        _ => Err("nvme: unsupported request"),
    };
    nvme.pending_ok = Some(res.is_ok());
    Ok(())
}

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn program_cfg_target(dbi: &Mmio, bus: u8, dev: u8, func: u8) -> Result<()> {
    let target = (u64::from(bus) << 24) | (u64::from(dev & 0x1F) << 19) | (u64::from(func & 7) << 16);
    dwc_pcie::program_outbound_atu(
        dbi,
        &OutboundRegion {
            region: 0,
            kind: AtuType::Cfg1,
            cpu_base: NVME_CFG_BASE,
            pci_target: target,
            size: NVME_CFG_SIZE,
        },
    )
}

/// Probe and bind the M.2 NVMe drive on pcie2x1l1 into `#S`.
#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn init_nvme(dt: &DeviceTree) {
    let _ = dt;
    // Hold PERST# (active-high line per the board DT) while power is stable.
    if drive_gpio(GPIO_NVME_PERST, true).is_err() {
        println!("orangepi5pro: nvme: PERST# GPIO4_A2 setup failed");
    }
    delay_ms(20);

    let apb = match map_block("pcie2x1l1-apb", NVME_APB_BASE, 0x10000) {
        Ok(m) => m,
        Err(e) => {
            println!("orangepi5pro: nvme: apb map failed: {e}");
            return;
        }
    };
    let pcie_apb = PcieApb::new(&apb);
    pcie_apb.disable_ltssm();
    pcie_apb.init_rc();

    let phy = match map_block("combphy2_psu", NVME_PHY_BASE, 0x100) {
        Ok(m) => m,
        Err(e) => {
            println!("orangepi5pro: nvme: combphy2_psu map failed: {e}");
            return;
        }
    };
    let pipe_grf = match map_block("pipe_phy0_grf", PIPE_PHY0_GRF_BASE, 0x1000) {
        Ok(m) => m,
        Err(e) => {
            println!("orangepi5pro: nvme: pipe_phy0_grf map failed: {e}");
            return;
        }
    };
    CombPhy::new(&phy, &pipe_grf).init_pcie_100mhz();
    delay_ms(20);
    let _ = drive_gpio(GPIO_NVME_PERST, false);
    delay_ms(20);
    pcie_apb.enable_ltssm();

    let mut link_up = false;
    for _ in 0..2000 {
        if pcie_apb.link_up() {
            link_up = true;
            break;
        }
        delay_ms(1);
    }
    if !link_up {
        println!("orangepi5pro: nvme: pcie2x1l1 link down");
        return;
    }
    let _ = pcie_apb.mask_intx(0);

    let dbi = match map_block("pcie2x1l1-dbi", NVME_DBI_BASE, NVME_DBI_SIZE) {
        Ok(m) => m,
        Err(e) => {
            println!("orangepi5pro: nvme: dbi map failed: {e}");
            return;
        }
    };
    let cfg = match map_block("pcie2x1l1-cfg", NVME_CFG_BASE, NVME_CFG_SIZE as usize) {
        Ok(m) => m,
        Err(e) => {
            println!("orangepi5pro: nvme: cfg map failed: {e}");
            return;
        }
    };

    let rc_cfg = RcConfig {
        lanes: 1,
        max_speed: LinkSpeed::Gen2,
        primary_bus: NVME_BUS_START,
        secondary_bus: NVME_BUS_START,
        subordinate_bus: NVME_BUS_END,
        mem_base: NVME_MEM32_BASE as u32,
        mem_limit: (NVME_MEM32_BASE + NVME_MEM32_SIZE - 1) as u32,
        io_base: NVME_IO_BASE as u32,
        io_limit: (NVME_IO_BASE + NVME_IO_SIZE - 1) as u32,
    };
    if let Err(e) = dwc_pcie::setup_root_complex(&dbi, &rc_cfg) {
        println!("orangepi5pro: nvme: root complex setup failed: {e}");
        return;
    }
    if let Err(e) = dwc_pcie::set_n_fts(&dbi) {
        println!("orangepi5pro: nvme: n_fts quirk failed: {e}");
    }
    // RK3588 quirk: clear the bogus RC BAR0/BAR1 via DBI while RO writes are open.
    let _ = dwc_pcie::with_dbi_ro(&dbi, || -> Result<()> {
        dbi.write32(PCI_BAR0_OFF, 0);
        dbi.write32(PCI_BAR0_OFF + 4, 0);
        Ok(())
    });

    if let Err(e) = dwc_pcie::program_outbound_atu(
        &dbi,
        &OutboundRegion::io(1, NVME_IO_BASE, NVME_IO_BASE, NVME_IO_SIZE),
    ) {
        println!("orangepi5pro: nvme: io iATU failed: {e}");
    }
    if let Err(e) = dwc_pcie::program_outbound_atu(
        &dbi,
        &OutboundRegion::mem(2, NVME_MEM32_BASE, NVME_MEM32_BASE, NVME_MEM32_SIZE),
    ) {
        println!("orangepi5pro: nvme: mem32 iATU failed: {e}");
    }
    if let Err(e) = dwc_pcie::program_outbound_atu(
        &dbi,
        &OutboundRegion::mem(3, NVME_MEM64_BASE, NVME_MEM64_BASE, NVME_MEM64_SIZE),
    ) {
        println!("orangepi5pro: nvme: mem64 iATU failed: {e}");
    }

    // Find the endpoint on the root bus range; the iATU CFG target carries
    // the bus/dev numbers while the cfg window offset is the register.
    let mut found: Option<(u8, u8)> = None;
    'scan: for bus in NVME_BUS_START..=NVME_BUS_END {
        for dev in 0..4u8 {
            if program_cfg_target(&dbi, bus, dev, 0).is_err() {
                continue;
            }
            let id = dwc_pcie::cfg_read32(&cfg, 0, 0, 0, 0);
            if id & 0xFFFF != 0xFFFF {
                found = Some((bus, dev));
                break 'scan;
            }
        }
    }
    let Some((bus, dev)) = found else {
        println!("orangepi5pro: nvme: no PCIe endpoint on buses {NVME_BUS_START:#x}..{NVME_BUS_END:#x}");
        return;
    };
    let _ = program_cfg_target(&dbi, bus, dev, 0);
    let mut alloc = match BarAllocator::new(NVME_MEM32_BASE, NVME_MEM32_SIZE) {
        Ok(a) => a,
        Err(e) => {
            println!("orangepi5pro: nvme: BAR allocator failed: {e}");
            return;
        }
    };
    let ep = match dwc_pcie::probe_endpoint(&cfg, 0, 0, 0, &mut alloc) {
        Ok(e) => e,
        Err(e) => {
            println!("orangepi5pro: nvme: endpoint probe failed: {e}");
            return;
        }
    };
    let Some(bar) = ep.bars.iter().find(|b| b.index == 0) else {
        println!("orangepi5pro: nvme: endpoint has no BAR0");
        return;
    };
    let bar_phys = PhysRange::with_pa_len(PhysAddr::new(bar.address), bar.size as usize);
    let bar_virt = match crate::deviceutil::map_device_register(
        "nvme-bar0",
        bar_phys,
        crate::vm::PageSize::Page4K,
    ) {
        Ok(v) => v,
        Err(e) => {
            println!("orangepi5pro: nvme: BAR0 map failed: {e}");
            return;
        }
    };
    let nvme_regs = Mmio::new(bar_virt);
    // Mask NVMe interrupts: the bring-up path polls completions.
    nvme_regs.write32(0x0c, 0xFFFF_FFFF);

    let dma_block = match alloc_contig_dma("nvme-dma", NVME_DMA_MAP_LEN) {
        Ok(d) => d,
        Err(e) => {
            println!("orangepi5pro: nvme: DMA block failed: {e}");
            return;
        }
    };
    let dma = OpiNvmeDma { dma: dma_block };
    let mut ctrl = match NvmeController::new(nvme_regs, dma) {
        Ok(c) => c,
        Err(e) => {
            println!("orangepi5pro: nvme: controller reject: {e}");
            return;
        }
    };
    if let Err(e) = ctrl.init() {
        println!("orangepi5pro: nvme: controller init failed: {e}");
        return;
    }
    let Some(ns) = ctrl.namespace_info().copied() else {
        println!("orangepi5pro: nvme: no namespace 1");
        return;
    };
    let model = ctrl.controller_info().map(|i| i.model.clone()).unwrap_or_default();
    let serial = ctrl.controller_info().map(|i| i.serial.clone()).unwrap_or_default();
    let dsm = ctrl.controller_info().is_some_and(|i| i.dsm);
    let sectors = if ns.sectors_512 > 0 {
        ns.sectors_512
    } else {
        ns.nsze.saturating_mul(u64::from(ns.block_size / 512))
    };
    let block_size = ctrl.block_size();
    {
        let node = LockNode::new();
        *LIVE_NVME.lock(&node) = Some(LiveNvme {
            ctrl,
            sectors,
            slot_buf: vec![0u8; 4096],
            pending_ok: None,
            drain_seq: 0,
        });
    }
    port::devsd::publish_driver(SdDriverOps {
        units: 1,
        capacity: nvme_capacity,
        post: nvme_post,
        take: nvme_take,
        flush_after_write: nvme_flush_after_write,
        queue_state: nvme_queue_state,
        poll: nvme_poll,
    });
    println!(
        "orangepi5pro: nvme pcie {:04x}:{:04x} bus={bus:#x} dev={dev} bar0={:#x} sectors={sectors} block={block_size} dsm={dsm} model=\"{model}\" serial=\"{serial}\" (legacy INTx INTID {NVME_LEGACY_INTID}, polling)",
        ep.vendor_id, ep.device_id, bar.address
    );
}

/// Legacy INTx handler entry (polling path completes synchronously; kept for
/// the future trap dispatch / MSI-X upgrade).
#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
pub fn nvme_irq() {}

// ---------------------------------------------------------------------------
// 128 GB eMMC (dwcmshc SDHCI @ 0xFE2E_0000)
// ---------------------------------------------------------------------------

#[cfg(any(test, feature = "drv-sdhci"))]
struct LiveEmmc {
    mmio: Mmio,
    sectors: u64,
}

#[cfg(any(test, feature = "drv-sdhci"))]
static LIVE_EMMC: Lock<Option<LiveEmmc>> = Lock::new("orangepi5pro-emmc", None);

#[cfg(any(test, feature = "drv-sdhci"))]
fn init_emmc(dt: &DeviceTree) {
    let _ = dt;
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("emmc: enter\n");
    let mmio = match map_block("emmc", EMMC_BASE, 0x10000) {
        Ok(m) => m,
        Err(e) => {
            println!("orangepi5pro: emmc map failed: {e}");
            return;
        }
    };
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("emmc: mapped\n");
    let host = Sdhci::new(&mmio);
    if host.reset_all().is_err()
        || host.set_bus_power(BusVoltage::V3_3).is_err()
        || host.set_clock_divider(128).is_err()
    {
        println!("orangepi5pro: emmc host init failed");
        return;
    }
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("emmc: host init\n");
    if host.go_idle_state().is_err() {
        println!("orangepi5pro: emmc no card");
        return;
    }
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("emmc: idle\n");
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("emmc: opcond\n");
    let mut sdhc = false;
    let mut ready = false;
    let mut failures = 0u32;
    // eMMC answers CMD1 (SEND_OP_COND), not the SD ACMD41 pair.
    for _ in 0..1000 {
        match host.send_op_cond(0x40FF_8000) {
            Ok(resp) => {
                failures = 0;
                let ocr = resp.word0();
                if ocr & (1 << 31) != 0 {
                    sdhc = ocr & (1 << 30) != 0;
                    ready = true;
                    break;
                }
            }
            Err(_) => {
                failures += 1;
                if failures >= 8 {
                    break;
                }
            }
        }
        delay_ms(1);
    }
    if !ready {
        println!("orangepi5pro: emmc card not ready");
        return;
    }
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("emmc: opcond ready\n");
    let Ok(_) = host.all_send_cid() else {
        println!("orangepi5pro: emmc CID failed");
        return;
    };
    let Ok(rca) = host.send_relative_addr() else {
        println!("orangepi5pro: emmc RCA failed");
        return;
    };
    let mut sectors: u64 = 0;
    if let Ok(csd) = host.send_command(Command::new(9, u32::from(rca) << 16, ResponseType::R2)) {
        let ver = (csd.word(3) >> 22) & 0x3;
        if ver == 1 {
            let c_size = u64::from(((csd.word(2) & 0x3F) << 16) | ((csd.word(1) >> 16) & 0xFFFF));
            sectors = (c_size + 1) * 1024;
        }
    }
    if sectors == 0 {
        sectors = 268_435_456; // 128 GiB conservative fallback
    }
    if host.select_card(rca).is_err() {
        println!("orangepi5pro: emmc select card failed");
        return;
    }
    let _ = host.set_block_len(512);
    let _ = host.set_bus_width(BusWidth::Bits8);
    let _ = host.set_clock_divider(4);
    {
        let node = LockNode::new();
        *LIVE_EMMC.lock(&node) = Some(LiveEmmc { mmio, sectors });
    }
    println!(
        "orangepi5pro: emmc sd0 ready @ {EMMC_BASE:#x} sectors={sectors} sdhc={sdhc} ({} GiB, boot/recovery media)",
        (sectors * 512) >> 30
    );
}

/// eMMC capacity in 512-byte sectors (0 when absent).
#[cfg(any(test, feature = "drv-sdhci"))]
pub fn emmc_sectors() -> u64 {
    let node = LockNode::new();
    LIVE_EMMC.lock(&node).as_ref().map_or(0, |e| e.sectors)
}

// ---------------------------------------------------------------------------
// AP6256 SDIO Wi-Fi prep (dw-mshc @ 0xFE2D_0000 + HYM8563 32 kHz LPO)
// ---------------------------------------------------------------------------

#[cfg(any(
    test,
    all(
        feature = "drv-dw-mshc",
        feature = "drv-brcmfmac",
        feature = "drv-ap6256-bt-wpa",
        feature = "drv-rk3588-soc"
    )
))]
pub fn init_sdio_wifi_prep(dt: &DeviceTree) {
    let _ = dt;
    // WL_REG_ON = GPIO0_D0 active-low; 200 ms post-power-on delay.
    if let Err(e) = drive_gpio(GPIO_WIFI_WL_REG_ON, true) {
        println!("orangepi5pro: ap6256: WL_REG_ON GPIO0_D0 failed: {e}");
    }
    delay_ms(200);

    let mmio = match map_block("sdio", SDIO_BASE, 0x4000) {
        Ok(m) => m,
        Err(e) => {
            println!("orangepi5pro: ap6256: sdio controller map failed: {e}");
            return;
        }
    };
    let mut bus = WifiSdioBus::new(mmio);
    let host = bus.host_mut();
    if let Err(e) = host.init(MshcBusConfig::new(MshcBusWidth::Bit1, false, 0x40)) {
        println!("orangepi5pro: ap6256: dw-mshc init failed: {e}");
        return;
    }
    let _ = host.sd_cmd0();
    let mut ocr_ok = false;
    for _ in 0..100 {
        if let Ok(resp) = host.sdio_cmd5(0x00FF_8000, false)
            && resp[0] & (1 << 31) != 0
        {
            ocr_ok = true;
            break;
        }
        delay_ms(1);
    }
    if !ocr_ok {
        println!("orangepi5pro: ap6256: no SDIO card response on 0xFE2D_0000 (Wi-Fi deferred)");
        return;
    }
    let rca = match host.send_command(3, 0, MshcResponseType::Short, true, None) {
        Ok(resp) => ((resp[0] >> 16) & 0xFFFF) as u16,
        Err(e) => {
            println!("orangepi5pro: ap6256: CMD3 failed: {e}");
            return;
        }
    };
    if let Err(e) = host.sd_cmd7(rca) {
        println!("orangepi5pro: ap6256: CMD7 failed: {e}");
        return;
    }
    let cccr = drivers::brcmfmac::SdioBus::cmd52_read(&mut bus, drivers::brcmfmac::SDIO_FUNC0, 0x00)
        .unwrap_or(0);
    let _ = drivers::brcmfmac::SdioBus::cmd52_write(
        &mut bus,
        drivers::brcmfmac::SDIO_FUNC0,
        drivers::brcmfmac::CCCR_IOEX,
        drivers::brcmfmac::IOEX_FUNC1,
    );
    let _ = drivers::brcmfmac::SdioBus::cmd52_write(
        &mut bus,
        drivers::brcmfmac::SDIO_FUNC0,
        drivers::brcmfmac::CCCR_BUS_IF_CTRL,
        drivers::brcmfmac::BUS_IF_CTRL_4BIT,
    );
    println!(
        "orangepi5pro: ap6256: SDIO host ready rca={rca:#x} cccr_rev={cccr:#x} (brcmfmac firmware boot is Tier 2; LPO from HYM8563 CLKOUT)"
    );
}

// ---------------------------------------------------------------------------
// xHCI USB 3.0/2.0 + HID (0xFC00_0000)
// ---------------------------------------------------------------------------

#[cfg(any(test, feature = "drv-usb-hid"))]
struct LiveUsbHid {
    host: XhciHidHost<'static, Mmio, OpiDma>,
}

// SAFETY: LiveUsbHid is exclusively accessed under the LIVE_USB_HID IrqSpinLock.
#[cfg(any(test, feature = "drv-usb-hid"))]
unsafe impl Send for LiveUsbHid {}

#[cfg(any(test, feature = "drv-usb-hid"))]
static LIVE_USB_HID: IrqSpinLock<Option<LiveUsbHid>> =
    IrqSpinLock::new("orangepi5pro-usb-hid", LockRank::NetIrq, None);

#[cfg(any(test, feature = "drv-usb-hid"))]
pub fn poll_usb_hid() {
    let mut live = {
        let node = LockNode::new();
        LIVE_USB_HID.lock(&node).take()
    };
    let Some(mut live) = live.take() else { return };
    let mut mouse_samples: Vec<MouseSample> = Vec::new();
    let (w, h) = port::devdraw::live_screen_size();
    live.host.set_screen(w, h);
    live.host.poll(&mut mouse_samples);
    {
        let node = LockNode::new();
        *LIVE_USB_HID.lock(&node) = Some(live);
    }
    for s in mouse_samples {
        port::devdraw::push_mouse(s.x, s.y, s.buttons, s.mods);
    }
}

#[cfg(any(test, feature = "drv-usb-hid"))]
pub fn usb_kbd_read(out: &mut [u8]) -> usize {
    poll_usb_hid();
    let node = LockNode::new();
    let mut guard = LIVE_USB_HID.lock(&node);
    guard.as_mut().map_or(0, |live| live.host.pop_kbd_bytes(out))
}

#[cfg(any(test, feature = "drv-usb-hid"))]
pub fn usb_kbd_pending() -> bool {
    let node = LockNode::new();
    let guard = LIVE_USB_HID.lock(&node);
    guard.as_ref().is_some_and(|live| live.host.kbd_pending())
}

#[cfg(not(any(test, feature = "drv-usb-hid")))]
pub fn poll_usb_hid() {}

#[cfg(not(any(test, feature = "drv-usb-hid")))]
pub fn usb_kbd_read(_out: &mut [u8]) -> usize {
    0
}

#[cfg(not(any(test, feature = "drv-usb-hid")))]
pub fn usb_kbd_pending() -> bool {
    false
}

#[cfg(any(
    test,
    all(
        feature = "drv-xhci",
        feature = "drv-usb-hid",
        feature = "drv-rk3588-soc"
    )
))]
fn init_xhci(dt: &DeviceTree) {
    let _ = dt;
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("xhci: enter\n");
    let _ = drive_gpio(GPIO_USB_VBUS, true);
    let mmio = match map_block("xhci0", XHCI_BASE, 0x10000) {
        Ok(m) => m,
        Err(e) => {
            println!("orangepi5pro: xhci map failed: {e}");
            return;
        }
    };
    let caps = drivers::xhci::Caps::probe(&mmio);
    println!(
        "orangepi5pro: xhci @ {XHCI_BASE:#x} v{:#x} slots={} ports={}",
        caps.hci_version, caps.max_slots, caps.max_ports
    );
    if caps.max_slots == 0 || caps.max_ports == 0 {
        println!("orangepi5pro: xhci caps invalid; skipping");
        return;
    }
    let xmmio: &'static Mmio = Box::leak(Box::new(mmio));
    let xdma: &'static mut OpiDma = Box::leak(Box::new(OpiDma::new()));
    match XhciHidHost::init(xmmio, xdma) {
        Ok(mut host) => {
            let hid_eps = host.enumerate_hid_devices();
            println!("orangepi5pro: usb-hid active endpoints={hid_eps}");
            let node = LockNode::new();
            *LIVE_USB_HID.lock(&node) = Some(LiveUsbHid { host });
            port::devdraw::set_mouse_poll_hook(poll_usb_hid);
        }
        Err(e) => println!("orangepi5pro: xhci hid init skipped ({e})"),
    }
}

// ---------------------------------------------------------------------------
// Motorcomm YT6801 PCIe GbE on pcie2x1l2 -> #l (devether)
// ---------------------------------------------------------------------------

#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
const YT_IO_BASE: u64 = 0xF410_0000;
#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
const YT_IO_SIZE: u64 = 0x10_0000;
#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
const YT_MEM32_SIZE: u64 = 14 * 1024 * 1024;
#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
const YT_MEM64_SIZE: u64 = 1 << 30;
#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
const YT_CFG_SIZE: u64 = 0x10_0000;
#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
const YT_DBI_SIZE: usize = 0x40_0000;

#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
const YT_RING_LEN: usize = 16;
#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
const YT_TX_RING_OFF: u64 = 0x0000;
#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
const YT_RX_RING_OFF: u64 = 0x1000;
#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
const YT_FRAME_OFF: u64 = 0x2000;
#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
const YT_FRAME_SIZE: usize = 2048;
#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
const YT_FRAME_COUNT: usize = 32;
#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
const YT_DMA_MAP_LEN: usize = 0x12000;

#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
struct YtBar {
    mmio: Mmio,
}

#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
impl drivers::yt6801::Yt6801Bar for YtBar {
    fn read32(&self, off: usize) -> u32 {
        self.mmio.read32(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.mmio.write32(off, val);
    }

    fn delay_us(&self, us: u32) {
        delay_us(u64::from(us));
    }
}

#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
struct YtDma {
    dma: ContigDma,
    used: [bool; YT_FRAME_COUNT],
}

#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
impl YtDma {
    fn new(dma: ContigDma) -> Self {
        Self { dma, used: [false; YT_FRAME_COUNT] }
    }

    fn frame_phys(&self, index: usize) -> u64 {
        self.dma.base_pa + YT_FRAME_OFF + (index * YT_FRAME_SIZE) as u64
    }

    fn frame_index(&self, phys: u64) -> Option<usize> {
        let start = self.dma.base_pa + YT_FRAME_OFF;
        let end = start + (YT_FRAME_COUNT * YT_FRAME_SIZE) as u64;
        if phys < start || phys >= end {
            return None;
        }
        let rel = (phys - start) as usize;
        rel.is_multiple_of(YT_FRAME_SIZE).then_some(rel / YT_FRAME_SIZE)
    }
}

#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
impl drivers::dwmac4::DwmacDma for YtDma {
    fn read_desc(&self, phys: u64) -> [u32; 4] {
        let mut bytes = [0u8; 16];
        if self.dma.read_bytes(phys, &mut bytes).is_err() {
            return [0; 4];
        }
        let mut words = [0u32; 4];
        for (i, word) in words.iter_mut().enumerate() {
            let off = i * 4;
            *word = u32::from_le_bytes([
                bytes[off],
                bytes[off + 1],
                bytes[off + 2],
                bytes[off + 3],
            ]);
        }
        words
    }

    fn write_desc(&mut self, phys: u64, desc: [u32; 4]) {
        let mut bytes = [0u8; 16];
        for (i, word) in desc.iter().enumerate() {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        let _ = self.dma.write_bytes(phys, &bytes);
    }

    fn alloc_frame(&mut self, len: usize) -> Option<u64> {
        if len == 0 || len > YT_FRAME_SIZE {
            return None;
        }
        let idx = self.used.iter().position(|used| !*used)?;
        self.used[idx] = true;
        Some(self.frame_phys(idx))
    }

    fn free_frame(&mut self, phys: u64) {
        if let Some(idx) = self.frame_index(phys) {
            self.used[idx] = false;
        }
    }

    fn read_frame(&self, phys: u64, dst: &mut [u8]) -> usize {
        let n = dst.len().min(YT_FRAME_SIZE);
        if n == 0 || self.dma.read_bytes(phys, &mut dst[..n]).is_err() {
            return 0;
        }
        n
    }

    fn write_frame(&mut self, phys: u64, src: &[u8]) -> usize {
        let n = src.len().min(YT_FRAME_SIZE);
        if n == 0 || self.dma.write_bytes(phys, &src[..n]).is_err() {
            return 0;
        }
        n
    }

    fn sync_for_device(&self, phys: u64, len: usize) {
        self.dma.sync_for_device(phys, len);
    }

    fn sync_for_cpu(&self, phys: u64, len: usize) {
        self.dma.sync_for_cpu(phys, len);
    }
}

#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
struct LiveYt6801 {
    dev: drivers::yt6801::Yt6801Devether<'static, YtBar, YtDma>,
    link_up: bool,
    link_polls: u32,
}

// SAFETY: LiveYt6801 is exclusively accessed under the LIVE_YT6801 IrqSpinLock.
#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
unsafe impl Send for LiveYt6801 {}

#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
static LIVE_YT6801: IrqSpinLock<Option<LiveYt6801>> =
    IrqSpinLock::new("orangepi5pro-yt6801", LockRank::NetIrq, None);

#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn yt6801_tx_post(frame: &[u8]) -> Result<bool> {
    let node = LockNode::new();
    let mut guard = LIVE_YT6801.lock(&node);
    let Some(live) = guard.as_mut() else {
        return Err("yt6801: not initialized");
    };
    live.dev.tx_post(frame)
}

#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn yt6801_ifstats() -> [(u16, u16, u16, u32, u32); 2] {
    let node = LockNode::new();
    let guard = LIVE_YT6801.lock(&node);
    guard.as_ref().map_or([(0, 0, 0, 0, 0); 2], |live| live.dev.ifstats())
}

/// Poll YT6801 RX/TX rings and link state from the CPU0 timer tick.
#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
pub fn poll_yt6801() {
    let mut frames: Vec<Vec<u8>> = Vec::new();
    let tx_done;
    let mut link_change = None;
    {
        let node = LockNode::new();
        let mut guard = LIVE_YT6801.lock(&node);
        let Some(live) = guard.as_mut() else { return };
        tx_done = live.dev.service_irq(&mut frames).unwrap_or(false);
        live.link_polls = live.link_polls.wrapping_add(1);
        if live.link_polls.is_multiple_of(1024)
            && let Ok(state) = live.dev.update_link()
            && state.up != live.link_up
        {
            live.link_up = state.up;
            link_change = Some(state.up);
        }
    }
    for frame in frames {
        port::devether::rx_ingress(&frame);
    }
    if tx_done {
        port::devether::tx_retired();
    }
    if let Some(up) = link_change {
        port::devether::on_link_change(up);
    }
}

#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn program_eth_cfg_target(dbi: &Mmio, bus: u8, dev: u8, func: u8) -> Result<()> {
    let target = (u64::from(bus) << 24)
        | (u64::from(dev & 0x1F) << 19)
        | (u64::from(func & 7) << 16);
    dwc_pcie::program_outbound_atu(
        dbi,
        &OutboundRegion {
            region: 0,
            kind: AtuType::Cfg1,
            cpu_base: YT6801_CFG_BASE,
            pci_target: target,
            size: YT_CFG_SIZE,
        },
    )
}

#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn init_yt6801() {
    let _ = drive_gpio(GPIO_ETH_POWER, true);
    delay_ms(50);
    let _ = drive_gpio(GPIO_ETH_PERST, true);
    delay_ms(20);

    let apb = match map_block("pcie2x1l2-apb", YT6801_APB_BASE, 0x10000) {
        Ok(m) => m,
        Err(e) => {
            println!("orangepi5pro: yt6801: apb map failed: {e}");
            return;
        }
    };
    let pcie_apb = PcieApb::new(&apb);
    pcie_apb.disable_ltssm();
    pcie_apb.init_rc();

    let phy = match map_block("combphy0_ps", YT6801_PHY_BASE, 0x100) {
        Ok(m) => m,
        Err(e) => {
            println!("orangepi5pro: yt6801: combphy0_ps map failed: {e}");
            return;
        }
    };
    let pipe_grf = match map_block("pipe_phy0_grf_eth", PIPE_PHY0_GRF_BASE, 0x1000) {
        Ok(m) => m,
        Err(e) => {
            println!("orangepi5pro: yt6801: pipe_phy0_grf map failed: {e}");
            return;
        }
    };
    CombPhy::new(&phy, &pipe_grf).init_pcie_100mhz();
    delay_ms(20);
    let _ = drive_gpio(GPIO_ETH_PERST, false);
    delay_ms(20);
    pcie_apb.enable_ltssm();

    let mut link_up = false;
    for _ in 0..2000 {
        if pcie_apb.link_up() {
            link_up = true;
            break;
        }
        delay_ms(1);
    }
    if !link_up {
        println!("orangepi5pro: yt6801: pcie2x1l2 link down");
        return;
    }
    let _ = pcie_apb.mask_intx(0);

    let dbi = match map_block("pcie2x1l2-dbi", YT6801_DBI_BASE, YT_DBI_SIZE) {
        Ok(m) => m,
        Err(e) => {
            println!("orangepi5pro: yt6801: dbi map failed: {e}");
            return;
        }
    };
    let cfg = match map_block("pcie2x1l2-cfg", YT6801_CFG_BASE, YT_CFG_SIZE as usize) {
        Ok(m) => m,
        Err(e) => {
            println!("orangepi5pro: yt6801: cfg map failed: {e}");
            return;
        }
    };

    let rc_cfg = RcConfig {
        lanes: 1,
        max_speed: LinkSpeed::Gen2,
        primary_bus: YT6801_BUS_START,
        secondary_bus: YT6801_BUS_START,
        subordinate_bus: YT6801_BUS_END,
        mem_base: YT6801_MEM32_BASE as u32,
        mem_limit: (YT6801_MEM32_BASE + YT_MEM32_SIZE - 1) as u32,
        io_base: YT_IO_BASE as u32,
        io_limit: (YT_IO_BASE + YT_IO_SIZE - 1) as u32,
    };
    if let Err(e) = dwc_pcie::setup_root_complex(&dbi, &rc_cfg) {
        println!("orangepi5pro: yt6801: root complex setup failed: {e}");
        return;
    }
    if let Err(e) = dwc_pcie::set_n_fts(&dbi) {
        println!("orangepi5pro: yt6801: n_fts quirk failed: {e}");
    }
    let _ = dwc_pcie::with_dbi_ro(&dbi, || -> Result<()> {
        dbi.write32(PCI_BAR0_OFF, 0);
        dbi.write32(PCI_BAR0_OFF + 4, 0);
        Ok(())
    });
    if let Err(e) =
        dwc_pcie::program_outbound_atu(&dbi, &OutboundRegion::io(1, YT_IO_BASE, YT_IO_BASE, YT_IO_SIZE))
    {
        println!("orangepi5pro: yt6801: io iATU failed: {e}");
    }
    if let Err(e) = dwc_pcie::program_outbound_atu(
        &dbi,
        &OutboundRegion::mem(2, YT6801_MEM32_BASE, YT6801_MEM32_BASE, YT_MEM32_SIZE),
    ) {
        println!("orangepi5pro: yt6801: mem32 iATU failed: {e}");
    }
    if let Err(e) = dwc_pcie::program_outbound_atu(
        &dbi,
        &OutboundRegion::mem(3, YT6801_MEM64_BASE, YT6801_MEM64_BASE, YT_MEM64_SIZE),
    ) {
        println!("orangepi5pro: yt6801: mem64 iATU failed: {e}");
    }

    let mut found: Option<(u8, u8)> = None;
    'scan: for bus in YT6801_BUS_START..=YT6801_BUS_END {
        for dev in 0..4u8 {
            if program_eth_cfg_target(&dbi, bus, dev, 0).is_err() {
                continue;
            }
            let id = dwc_pcie::cfg_read32(&cfg, 0, 0, 0, 0);
            if id & 0xFFFF != 0xFFFF {
                found = Some((bus, dev));
                break 'scan;
            }
        }
    }
    let Some((bus, dev)) = found else {
        println!(
            "orangepi5pro: yt6801: no PCIe endpoint on buses {YT6801_BUS_START:#x}..{YT6801_BUS_END:#x}"
        );
        return;
    };
    let _ = program_eth_cfg_target(&dbi, bus, dev, 0);
    let mut alloc = match BarAllocator::new(YT6801_MEM32_BASE, YT_MEM32_SIZE) {
        Ok(a) => a,
        Err(e) => {
            println!("orangepi5pro: yt6801: BAR allocator failed: {e}");
            return;
        }
    };
    let ep = match dwc_pcie::probe_endpoint(&cfg, 0, 0, 0, &mut alloc) {
        Ok(e) => e,
        Err(e) => {
            println!("orangepi5pro: yt6801: endpoint probe failed: {e}");
            return;
        }
    };
    if !drivers::yt6801::pci_id_matches(ep.vendor_id, ep.device_id) {
        println!(
            "orangepi5pro: yt6801: unexpected endpoint {:04x}:{:04x}",
            ep.vendor_id, ep.device_id
        );
        return;
    }
    let Some(bar) = ep.bars.iter().find(|b| b.index == 0) else {
        println!("orangepi5pro: yt6801: endpoint has no BAR0");
        return;
    };
    let bar_phys = PhysRange::with_pa_len(PhysAddr::new(bar.address), bar.size as usize);
    let bar_virt = match crate::deviceutil::map_device_register(
        "yt6801-bar0",
        bar_phys,
        crate::vm::PageSize::Page4K,
    ) {
        Ok(v) => v,
        Err(e) => {
            println!("orangepi5pro: yt6801: BAR0 map failed: {e}");
            return;
        }
    };
    let dma_block = match alloc_contig_dma("yt6801-dma", YT_DMA_MAP_LEN) {
        Ok(d) => d,
        Err(e) => {
            println!("orangepi5pro: yt6801: DMA block failed: {e}");
            return;
        }
    };
    let tx_ring = dma_block.base_pa + YT_TX_RING_OFF;
    let rx_ring = dma_block.base_pa + YT_RX_RING_OFF;
    let mut cfg = drivers::dwmac4::DwmacConfig::new(tx_ring, rx_ring, YT_RING_LEN);
    cfg.poll_limit = 5000;
    let yt_bar: &'static YtBar = Box::leak(Box::new(YtBar { mmio: Mmio::new(bar_virt) }));
    let mut driver = drivers::yt6801::Yt6801::new(yt_bar, YtDma::new(dma_block), cfg);
    let m = super::mailbox::get_board_macaddr();
    let fallback = [m.a, m.b, m.c, m.d, m.e, m.f];
    if let Err(e) = driver.bringup(Some(fallback)) {
        println!("orangepi5pro: yt6801: bring-up failed: {e}");
        return;
    }
    let phy_id = driver.phy_id().unwrap_or(0);
    let _ = driver.soft_reset_phy();
    let _ = driver.restart_autoneg();
    let link_up = match driver.update_link() {
        Ok(state) => state.up,
        Err(e) => {
            println!("orangepi5pro: yt6801: link poll failed: {e}");
            false
        }
    };
    if !link_up {
        driver.program_link(&drivers::phy_yt8531::LinkState {
            up: false,
            speed: drivers::phy_yt8531::LinkSpeed::Speed1000,
            full_duplex: true,
        });
    }
    if let Err(e) = driver.rx_refill() {
        println!("orangepi5pro: yt6801: rx ring fill failed: {e}");
        return;
    }
    driver.start();
    let eth_dev = drivers::yt6801::Yt6801Devether::new(driver);
    let eth_mac = eth_dev.mac();
    {
        let node = LockNode::new();
        *LIVE_YT6801.lock(&node) = Some(LiveYt6801 { dev: eth_dev, link_up, link_polls: 0 });
    }
    port::devether::publish_driver(EtherDriverOps {
        mac: eth_mac,
        tx_post: yt6801_tx_post,
        ifstats: yt6801_ifstats,
    });
    println!(
        "orangepi5pro: yt6801 pcie {:04x}:{:04x} bus={bus:#x} dev={dev} bar0={:#x} mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} phy={phy_id:#x} link_up={link_up} (polling)",
        ep.vendor_id,
        ep.device_id,
        bar.address,
        eth_mac[0],
        eth_mac[1],
        eth_mac[2],
        eth_mac[3],
        eth_mac[4],
        eth_mac[5]
    );
}

#[cfg(not(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
)))]
pub fn poll_yt6801() {}

// ---------------------------------------------------------------------------
// SimpleFB / GOP 2D framebuffer -> #i (devdraw)
// ---------------------------------------------------------------------------

#[cfg(any(test, feature = "drv-simplefb"))]
struct LiveSimpleFb {
    config: SimpleFbConfig,
    va: usize,
}

#[cfg(any(test, feature = "drv-simplefb"))]
static LIVE_SIMPLEFB: SyncUnsafeCell<Option<LiveSimpleFb>> = SyncUnsafeCell::new(None);

#[cfg(any(test, feature = "drv-simplefb"))]
fn simplefb_scanout(fb: &Framebuffer2D, _dirty: Option<Rect>) -> Result<()> {
    // SAFETY: LIVE_SIMPLEFB is published once during single-CPU boot before
    // set_scanout_hook exposes this callback; read-only thereafter.
    let live = unsafe { &*LIVE_SIMPLEFB.get() };
    let Some(live) = live.as_ref() else {
        return Err("orangepi5pro-simplefb: not initialized");
    };
    let len = live.config.size as usize;
    // SAFETY: va maps live.config.size bytes of the simple-framebuffer MMIO
    // region for the kernel lifetime; scanout is serialized by devdraw.
    let dst = unsafe { core::slice::from_raw_parts_mut(live.va as *mut u8, len) };
    // Full-frame scanout contract: the devdraw dirty hint is ignored.
    live.config.scanout_flush(dst, fb)
}

#[cfg(any(test, feature = "drv-simplefb"))]
fn init_simplefb(dt: &DeviceTree) {
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("simplefb: enter\n");
    let config = match SimpleFbConfig::from_fdt(dt) {
        Ok(config) => config,
        Err(e) => {
            println!("orangepi5pro: simplefb unavailable: {e}");
            return;
        }
    };
    let phys = PhysRange::with_len(config.phys_addr, config.size as usize);
    let va = match crate::deviceutil::map_device_register(
        "simple-framebuffer",
        phys,
        crate::vm::PageSize::Page4K,
    ) {
        Ok(range) => range.start(),
        Err(e) => {
            println!("orangepi5pro: simplefb map failed: {e}");
            return;
        }
    };
    // SAFETY: single-CPU boot context before set_scanout_hook publishes simplefb_scanout.
    unsafe { *LIVE_SIMPLEFB.get() = Some(LiveSimpleFb { config, va }) };
    port::devdraw::set_scanout_hook(simplefb_scanout);
    port::devdraw::publish_screen(config.width, config.height, None);
    println!(
        "orangepi5pro: simplefb #i {}x{} {:?} stride={} pa={:#x}",
        config.width, config.height, config.format, config.stride, config.phys_addr
    );
}

// ---------------------------------------------------------------------------
// Device bring-up entry
// ---------------------------------------------------------------------------

const YT6801_DEVICE: PciDevice = PciDevice {
    vendor: 0x1F0A,
    device: 0x6801,
    class: 0x02,
    subclass: 0x00,
    prog_if: 0x00,
};

fn chosen_bootargs<'a>(dt: &'a DeviceTree<'_>) -> &'a str {
    let Some(chosen) = dt.find_by_path("/chosen") else { return "" };
    let Some(prop) = dt.property(&chosen, "bootargs") else { return "" };
    let Some(raw) = dt.property_value_bytes(&prop) else { return "" };
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    core::str::from_utf8(&raw[..end]).unwrap_or("")
}

#[cfg(any(test, feature = "drv-rk3588-aux"))]
fn probe_rng(_ctx: &mut (), dt: &DeviceTree<'_>, _node: usize) -> port::Result<()> {
    init_rng(dt);
    Ok(())
}

#[cfg(any(test, feature = "drv-rk3588-aux"))]
fn probe_watchdog(_ctx: &mut (), dt: &DeviceTree<'_>, _node: usize) -> port::Result<()> {
    init_watchdog(dt);
    Ok(())
}

#[cfg(any(
    test,
    all(
        feature = "drv-nvme",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn probe_nvme(_ctx: &mut (), dt: &DeviceTree<'_>, _node: usize) -> port::Result<()> {
    init_nvme(dt);
    Ok(())
}

#[cfg(any(test, feature = "drv-sdhci"))]
fn probe_emmc(_ctx: &mut (), dt: &DeviceTree<'_>, _node: usize) -> port::Result<()> {
    init_emmc(dt);
    Ok(())
}

#[cfg(any(
    test,
    all(
        feature = "drv-dw-mshc",
        feature = "drv-brcmfmac",
        feature = "drv-ap6256-bt-wpa",
        feature = "drv-rk3588-soc"
    )
))]
fn probe_sdio_wifi_prep(_ctx: &mut (), dt: &DeviceTree<'_>, _node: usize) -> port::Result<()> {
    init_sdio_wifi_prep(dt);
    Ok(())
}

#[cfg(any(
    test,
    all(
        feature = "drv-xhci",
        feature = "drv-usb-hid",
        feature = "drv-rk3588-soc"
    )
))]
fn probe_xhci(_ctx: &mut (), dt: &DeviceTree<'_>, _node: usize) -> port::Result<()> {
    init_xhci(dt);
    Ok(())
}

#[cfg(any(test, feature = "drv-simplefb"))]
fn probe_simplefb(_ctx: &mut (), dt: &DeviceTree<'_>, _node: usize) -> port::Result<()> {
    init_simplefb(dt);
    Ok(())
}

#[cfg(any(
    test,
    all(
        feature = "drv-yt6801",
        feature = "drv-dwc-pcie",
        feature = "drv-rk3588-soc"
    )
))]
fn probe_yt6801(_ctx: &mut (), _dev: &PciDevice) -> port::Result<()> {
    init_yt6801();
    Ok(())
}

const FDT_DRIVERS: &[FdtDriver<()>] = &[
    #[cfg(any(
        test,
        all(
            feature = "drv-nvme",
            feature = "drv-dwc-pcie",
            feature = "drv-rk3588-soc"
        )
    ))]
    FdtDriver {
        name: "dwc_pcie",
        compatibles: &["rockchip,rk3588-pcie", "rockchip,rk3568-pcie", "snps,dwc-pcie"],
        priority: ProbePriority::BusController,
        probe: probe_nvme,
    },
    #[cfg(any(
        test,
        all(
            feature = "drv-dw-mshc",
            feature = "drv-brcmfmac",
            feature = "drv-ap6256-bt-wpa",
            feature = "drv-rk3588-soc"
        )
    ))]
    FdtDriver {
        name: "dw_mshc",
        compatibles: &["rockchip,rk3588-dw-mshc", "rockchip,rk3288-dw-mshc"],
        priority: ProbePriority::BusController,
        probe: probe_sdio_wifi_prep,
    },
    #[cfg(any(test, feature = "drv-rk3588-aux"))]
    FdtDriver {
        name: "rk3588_aux",
        compatibles: &["rockchip,rk3588-rng", "rockchip,crypto-rng"],
        priority: ProbePriority::Device,
        probe: probe_rng,
    },
    #[cfg(any(test, feature = "drv-rk3588-aux"))]
    FdtDriver {
        name: "rk3588_wdt",
        compatibles: &["snps,dw-wdt", "rockchip,rk3588-wdt"],
        priority: ProbePriority::Device,
        probe: probe_watchdog,
    },
    #[cfg(any(test, feature = "drv-sdhci"))]
    FdtDriver {
        name: "sdhci",
        compatibles: &[
            "rockchip,rk3588-dwcmshc",
            "rockchip,rk3568-dwcmshc",
            "snps,dwcmshc-sdhci",
        ],
        priority: ProbePriority::Device,
        probe: probe_emmc,
    },
    #[cfg(any(
        test,
        all(
            feature = "drv-xhci",
            feature = "drv-usb-hid",
            feature = "drv-rk3588-soc"
        )
    ))]
    FdtDriver {
        name: "xhci",
        compatibles: &[
            "rockchip,rk3588-dwc3",
            "rockchip,rk3568-dwc3",
            "snps,dwc3",
            "generic-xhci",
        ],
        priority: ProbePriority::Device,
        probe: probe_xhci,
    },
    #[cfg(any(test, feature = "drv-simplefb"))]
    FdtDriver {
        name: "simplefb",
        compatibles: &[
            "simple-framebuffer",
            "allwinner,simple-framebuffer",
            "amlogic,simple-framebuffer",
        ],
        priority: ProbePriority::Device,
        probe: probe_simplefb,
    },
];

const PCI_DRIVERS: &[PciDriver<(), PciDevice>] = &[
    #[cfg(any(
        test,
        all(
            feature = "drv-yt6801",
            feature = "drv-dwc-pcie",
            feature = "drv-rk3588-soc"
        )
    ))]
    PciDriver {
        name: "yt6801",
        matcher: PciMatch {
            vendor: Some(0x1F0A),
            device: Some(0x6801),
            class: None,
            subclass: None,
            prog_if: None,
        },
        probe: probe_yt6801,
    },
];

/// Probe and register all live Orange Pi 5 Pro devices (pre-IRQ-unmask).
pub fn init_devices(dt: &DeviceTree) {
    let cmdline = chosen_bootargs(dt);
    let mut ctx = ();
    #[cfg(feature = "drv-lt8711uxd")]
    super::lt8711uxd::init_boot_power();
    super::rtc::init(dt);
    let _ = probe_fdt_table_cmdline(dt, FDT_DRIVERS, &mut ctx, cmdline);
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("devices: fdt done\n");
    let _ = probe_pci_table_cmdline(&[YT6801_DEVICE], PCI_DRIVERS, &mut ctx, cmdline);
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("devices: pci done\n");
    #[cfg(any(
        feature = "drv-mali",
        feature = "drv-vop2",
        feature = "drv-rockchip-hdmi",
        feature = "drv-rockchip-dp",
        feature = "drv-lt8711uxd",
        feature = "drv-rknn"
    ))]
    {
        crate::pre_mmu::util::putstr_post_mmu("devices: accel\n");
        let inventory = drivers::soc::rk3588_accel::inventory(dt);
        crate::pre_mmu::util::putstr_post_mmu("devices: accel inv done\n");
        let summary = inventory.summary();
        crate::pre_mmu::util::putstr_post_mmu("devices: accel summary ");
        crate::pre_mmu::util::putstr_post_mmu(summary.as_str());
        crate::pre_mmu::util::putstr_post_mmu("\n");
    }
    #[cfg(feature = "drv-rknn")]
    super::npu::init(dt);
    #[cfg(feature = "drv-mali")]
    {
        crate::pre_mmu::util::putstr_post_mmu("devices: mali\n");
        super::mali::init(dt);
        crate::pre_mmu::util::putstr_post_mmu("devices: mali done\n");
    }
    #[cfg(all(feature = "drv-vop2", feature = "drv-rockchip-hdmi"))]
    {
        crate::pre_mmu::util::putstr_post_mmu("devices: hdmi\n");
        super::hdmi::init(dt);
        crate::pre_mmu::util::putstr_post_mmu("devices: hdmi done\n");
    }
    // Console RX is SPI 333 -> INTID 365; arm it for the future trap dispatch.
    super::gic::enable(super::uart::CONSOLE_INTID, 0xA0);
}
