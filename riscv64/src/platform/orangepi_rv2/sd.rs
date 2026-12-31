//! K1 SDHCI0 microSD bring-up and read-only `#S` publication.
//!
//! Register clock/reset fields follow the mainline K1 CCU/reset definitions
//! (`APMU_SDH0_CLK_RES_CTRL` 0x54: mux 5..7, divider 8..10, FC bit 11, core
//! gate bit 4, AXI gate bit 3, reset bits 0/1).  Writes are intentionally
//! disabled until read-only card evidence is captured on hardware.

#![allow(dead_code)]

use alloc::vec;
use alloc::vec::Vec;

use drivers::sd_card::{CardDelay, SdCardConfig, init_sd_card};
use drivers::sdhci::{Sdhci, SdhciRegs};
use port::Result;
use port::fdt::DeviceTree;
use port::mcslock::{Lock, LockNode};

pub const SDHCI0_BASE: u64 = 0xD428_0000;
pub const SDHCI1_BASE: u64 = 0xD428_0800;
pub const EMMC_BASE: u64 = 0xD428_1000;
pub const SDHCI0_IRQ: u32 = 99;
pub const SDHCI1_IRQ: u32 = 100;
pub const EMMC_IRQ: u32 = 101;

pub const GPIO_BASE: u64 = 0xD401_9000;
pub const CARD_DETECT_GPIO: usize = 80;
pub const CARD_DETECT_ACTIVE_LOW: bool = true;

pub const APMU_BASE: u64 = 0xD428_2800;
pub const MPMU_BASE: u64 = 0xD405_0000;
pub const APBS_BASE: u64 = 0xD409_0000;
pub const APMU_SDH0_CLK_RES_CTRL: usize = 0x054;
pub const APBS_PLL1_SWCR2: usize = 0x104;
pub const APBS_PLL1_D6_GATE: u32 = 1 << 5;
pub const MPMU_ACGR: usize = 0x1024;
pub const MPMU_PLL1_D6_409P6_GATE: u32 = 1 << 0;
pub const MPMU_POSR: usize = 0x0010;
pub const MPMU_PLL1_LOCK: u32 = 1 << 27;

pub const SDH_CLK_MUX_SHIFT: u32 = 5;
pub const SDH_CLK_MUX_MASK: u32 = 0x7 << SDH_CLK_MUX_SHIFT;
pub const SDH_CLK_DIV_SHIFT: u32 = 8;
pub const SDH_CLK_DIV_MASK: u32 = 0x7 << SDH_CLK_DIV_SHIFT;
pub const SDH_CLK_FC: u32 = 1 << 11;
pub const SDH_CLK_CORE_GATE: u32 = 1 << 4;
pub const SDH_CLK_AXI_GATE: u32 = 1 << 3;
pub const SDH_RESET_AXI: u32 = 1 << 0;
pub const SDH_RESET_CORE: u32 = 1 << 1;
pub const SDH_PLL1_D6_PARENT: u32 = 0;

pub const SDHCI_SCLK_HZ: u32 = 409_600_000;

#[derive(Clone, Copy)]
pub struct K1SdhciRegs {
    base: usize,
}

impl K1SdhciRegs {
    pub const fn new(base: usize) -> Self {
        Self { base }
    }
}

impl SdhciRegs for K1SdhciRegs {
    fn read8(&self, off: usize) -> u8 {
        // SAFETY: base+off is the identity-mapped K1 SDHCI MMIO window; the
        // 8-bit volatile load matches the controller register width.
        unsafe { ((self.base + off) as *const u8).read_volatile() }
    }

    fn write8(&self, off: usize, val: u8) {
        // SAFETY: as read8; 8-bit volatile store to a controller register.
        unsafe { ((self.base + off) as *mut u8).write_volatile(val) }
    }

    fn read16(&self, off: usize) -> u16 {
        // SAFETY: base+off is the identity-mapped K1 SDHCI MMIO window; the
        // 16-bit volatile load is required for HOST_CONTROL2 and the other
        // 16-bit registers (a 32-bit access faults on RISC-V).
        unsafe { ((self.base + off) as *const u16).read_volatile() }
    }

    fn write16(&self, off: usize, val: u16) {
        // SAFETY: as read16; 16-bit volatile store to a controller register.
        unsafe { ((self.base + off) as *mut u16).write_volatile(val) }
    }

    fn read32(&self, off: usize) -> u32 {
        // SAFETY: base+off is the identity-mapped K1 SDHCI MMIO window; the
        // 32-bit volatile load matches the controller register width.
        unsafe { ((self.base + off) as *const u32).read_volatile() }
    }

    fn write32(&self, off: usize, val: u32) {
        // SAFETY: as read32; 32-bit volatile store to a controller register.
        unsafe { ((self.base + off) as *mut u32).write_volatile(val) }
    }
}

fn mmio_read32(addr: usize) -> u32 {
    // SAFETY: addr is a K1 APMU/MPMU/APBS/GPIO register in the identity map.
    unsafe { (addr as *const u32).read_volatile() }
}

fn mmio_write32(addr: usize, val: u32) {
    // SAFETY: as mmio_read32; 32-bit volatile store to a K1 syscon register.
    unsafe { (addr as *mut u32).write_volatile(val) }
}

fn rmw32(addr: usize, clear: u32, set: u32) -> u32 {
    let old = mmio_read32(addr);
    mmio_write32(addr, (old & !clear) | set);
    old
}

pub fn sdhci_clock_divider(base_hz: u32, target_hz: u32, fallback: u16) -> u16 {
    if base_hz == 0 || target_hz == 0 {
        return fallback;
    }
    let denom = u64::from(target_hz) * 2;
    u64::from(base_hz).div_ceil(denom).clamp(1, 0x3ff) as u16
}

pub const fn card_present_from_level(level: bool) -> bool {
    if CARD_DETECT_ACTIVE_LOW { !level } else { level }
}

fn card_present() -> bool {
    let bank = CARD_DETECT_GPIO / 32;
    let bit = CARD_DETECT_GPIO % 32;
    let off = drivers::k1_soc::GPIO_BANK_OFFSETS.get(bank).copied();
    let Some(off) = off else { return true };
    let level =
        mmio_read32(GPIO_BASE as usize + off + drivers::k1_soc::GPIO_GPLR) & (1 << bit) != 0;
    card_present_from_level(level)
}

pub fn enable_sdh0_clocks() -> Result<()> {
    let apmu = APMU_BASE as usize;
    let mpmu = MPMU_BASE as usize;
    let apbs = APBS_BASE as usize;
    rmw32(apbs + APBS_PLL1_SWCR2, 0, APBS_PLL1_D6_GATE);
    rmw32(mpmu + MPMU_ACGR, 0, MPMU_PLL1_D6_409P6_GATE);
    for _ in 0..10_000 {
        if mmio_read32(mpmu + MPMU_POSR) & MPMU_PLL1_LOCK != 0 {
            break;
        }
    }
    if mmio_read32(mpmu + MPMU_POSR) & MPMU_PLL1_LOCK == 0 {
        return Err("sd: PLL1 lock timeout");
    }
    let ctrl = apmu + APMU_SDH0_CLK_RES_CTRL;
    let mut cur = mmio_read32(ctrl);
    let target = (SDH_PLL1_D6_PARENT << SDH_CLK_MUX_SHIFT)
        | (0u32 << SDH_CLK_DIV_SHIFT)
        | (cur
            & !(SDH_CLK_MUX_MASK
                | SDH_CLK_DIV_MASK
                | SDH_CLK_CORE_GATE
                | SDH_CLK_AXI_GATE
                | SDH_RESET_AXI
                | SDH_RESET_CORE
                | SDH_CLK_FC));
    if cur & (SDH_CLK_MUX_MASK | SDH_CLK_DIV_MASK) != (SDH_PLL1_D6_PARENT << SDH_CLK_MUX_SHIFT) {
        mmio_write32(ctrl, target | SDH_CLK_FC);
        let mut fced = false;
        for _ in 0..10_000 {
            cur = mmio_read32(ctrl);
            if cur & SDH_CLK_FC == 0 {
                fced = true;
                break;
            }
        }
        if !fced {
            return Err("sd: clock FC timeout");
        }
        cur = mmio_read32(ctrl);
    }
    cur = (cur & !(SDH_CLK_CORE_GATE | SDH_CLK_AXI_GATE | SDH_RESET_AXI | SDH_RESET_CORE))
        | SDH_CLK_CORE_GATE
        | SDH_CLK_AXI_GATE
        | SDH_RESET_AXI
        | SDH_RESET_CORE;
    mmio_write32(ctrl, cur);
    Ok(())
}

struct TimerDelay;

impl CardDelay for TimerDelay {
    fn delay_us(&self, us: u32) {
        let freq = crate::timer::timebase_hz();
        if freq == 0 {
            return;
        }
        let start = crate::timer::read_time();
        let delta = freq.saturating_mul(u64::from(us)) / 1_000_000;
        while crate::timer::read_time().wrapping_sub(start) < delta {
            core::hint::spin_loop();
        }
    }
}

struct LiveSd {
    base: usize,
    sectors: u64,
    high_capacity: bool,
    pending_ok: Option<bool>,
    drain_seq: u16,
    slot_buf: Vec<u8>,
}

static LIVE_SD: Lock<Option<LiveSd>> = Lock::new("rv2-sd", None);

fn sd_capacity(unit: usize) -> u64 {
    if unit != 0 {
        return 0;
    }
    let node = LockNode::new();
    LIVE_SD.lock(&node).as_ref().map_or(0, |sd| sd.sectors)
}

pub fn request_policy(typ: u32) -> Result<()> {
    match typ {
        port::devsd::VIRTIO_BLK_T_IN => Ok(()),
        port::devsd::VIRTIO_BLK_T_OUT => Err("sd: writes disabled during RV2 bring-up"),
        port::devsd::VIRTIO_BLK_T_FLUSH => Err("sd: flush unsupported: not implemented"),
        port::devsd::VIRTIO_BLK_T_DISCARD => Err("sd: discard unsupported: not implemented"),
        _ => Err("sd: unsupported request"),
    }
}

fn sd_post(unit: usize, req: port::devsd::BlkReq, data: port::devsd::SdData<'_>) -> Result<()> {
    if unit != 0 {
        return Err("sd: bad unit");
    }
    if let Err(err) = request_policy(req.typ) {
        return Err(err);
    }
    let node = LockNode::new();
    let mut guard = LIVE_SD.lock(&node);
    let sd = guard.as_mut().ok_or("sd: not initialized")?;
    let regs = K1SdhciRegs::new(sd.base);
    let host = Sdhci::new(&regs);
    let res = match data {
        port::devsd::SdData::Read { len } => {
            sd.slot_buf.resize(len as usize, 0);
            let lba = if sd.high_capacity {
                u32::try_from(req.sector).map_err(|_| "sd: lba out of range")?
            } else {
                let byte = req.sector.checked_mul(512).ok_or("sd: lba overflow")?;
                u32::try_from(byte).map_err(|_| "sd: lba out of range")?
            };
            host.read_blocks(lba, 512, &mut sd.slot_buf)
        }
        _ => Err("sd: unsupported request"),
    };
    if let Err(err) = &res {
        port::println!("orangepi_rv2: sd read error sector={}: {err}", req.sector);
    }
    sd.pending_ok = Some(res.is_ok());
    Ok(())
}

fn sd_take(unit: usize, dst: &mut [u8]) -> Result<()> {
    if unit != 0 {
        return Err("sd: bad unit");
    }
    let node = LockNode::new();
    let guard = LIVE_SD.lock(&node);
    let sd = guard.as_ref().ok_or("sd: not initialized")?;
    if dst.len() > sd.slot_buf.len() {
        return Err("sd: read length exceeds slot");
    }
    dst.copy_from_slice(&sd.slot_buf[..dst.len()]);
    Ok(())
}

fn sd_flush_after_write(_unit: usize) -> bool {
    false
}

fn sd_durability(_unit: usize) -> port::devsd::SdDurability {
    port::devsd::SdDurability::Unsupported
}

fn sd_queue_state(unit: usize) -> (bool, u16) {
    if unit != 0 {
        return (false, 0);
    }
    let node = LockNode::new();
    match LIVE_SD.lock(&node).as_ref() {
        Some(sd) => (sd.pending_ok.is_some(), sd.drain_seq),
        None => (false, 0),
    }
}

fn sd_poll(unit: usize) -> Option<port::Result<()>> {
    if unit != 0 {
        return None;
    }
    let node = LockNode::new();
    let mut guard = LIVE_SD.lock(&node);
    let sd = guard.as_mut()?;
    let ok = sd.pending_ok.take()?;
    sd.drain_seq = sd.drain_seq.wrapping_add(1);
    Some(if ok { Ok(()) } else { Err(port::devsd::EIO) })
}

fn sdhci0_base(dt: &DeviceTree) -> u64 {
    for node in dt.find_compatible("spacemit,k1-sdhci") {
        if let Some(reg) =
            dt.property_translated_reg_iter(node).next().and_then(|reg| reg.regblock())
            && reg.addr == SDHCI0_BASE
        {
            return reg.addr;
        }
    }
    SDHCI0_BASE
}

pub fn init(dt: &DeviceTree) {
    let base = sdhci0_base(dt);
    if !card_present() {
        port::println!("orangepi_rv2: sdhci0 no card detected (GPIO 80 active-low)");
        return;
    }
    if let Err(err) = enable_sdh0_clocks() {
        port::println!("orangepi_rv2: sdhci0 clock init failed: {err}");
        return;
    }
    let regs = K1SdhciRegs::new(base as usize);
    let host = Sdhci::new(&regs);
    let caps = host.capabilities();
    let init_div = sdhci_clock_divider(caps.base_clock_hz, 400_000, 512);
    let run_div = sdhci_clock_divider(caps.base_clock_hz, 25_000_000, 8);
    let cfg =
        SdCardConfig { init_divider: init_div, run_divider: run_div, ..SdCardConfig::default() };
    let info = match init_sd_card(&host, cfg, &TimerDelay) {
        Ok(info) => info,
        Err(err) => {
            port::println!("orangepi_rv2: sdhci0 card init failed: {err}");
            return;
        }
    };
    let mbr_valid = info.mbr[510] == 0x55 && info.mbr[511] == 0xAA;
    let mut gpt = vec![0u8; 512 + 32 * 512];
    let gpt_ok = info.sectors > 34 && host.read_blocks(1, 512, &mut gpt).is_ok();
    {
        let node = LockNode::new();
        *LIVE_SD.lock(&node) = Some(LiveSd {
            base: base as usize,
            sectors: info.sectors,
            high_capacity: info.high_capacity,
            pending_ok: None,
            drain_seq: 0,
            slot_buf: vec![0u8; 4096],
        });
    }
    port::devsd::publish_driver(port::devsd::SdDriverOps {
        units: 1,
        capacity: sd_capacity,
        post: sd_post,
        take: sd_take,
        flush_after_write: sd_flush_after_write,
        durability: sd_durability,
        queue_state: sd_queue_state,
        poll: sd_poll,
    });
    if mbr_valid {
        port::devsd::register_mbr_partitions(0, &info.mbr);
    }
    if gpt_ok {
        port::devsd::register_gpt_partitions(0, &gpt);
    }
    port::println!(
        "orangepi_rv2: sdhci0 ready @ {:#x} sectors={} sdhc={} width={} mbr={} read_only=yes",
        base,
        info.sectors,
        if info.high_capacity { "yes" } else { "no" },
        info.bus_width,
        if mbr_valid { "yes" } else { "no" }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_clock_constants_match_k1_bindings() {
        assert_eq!(SDHCI0_BASE, 0xD428_0000);
        assert_eq!(SDHCI1_BASE, 0xD428_0800);
        assert_eq!(EMMC_BASE, 0xD428_1000);
        assert_eq!(SDHCI0_IRQ, 99);
        assert_eq!(APMU_SDH0_CLK_RES_CTRL, 0x54);
        assert_eq!(CARD_DETECT_GPIO, 80);
    }

    #[test]
    fn card_detect_is_active_low() {
        assert!(card_present_from_level(false));
        assert!(!card_present_from_level(true));
    }

    #[test]
    fn divider_math_targets_init_and_run_rates() {
        let init = sdhci_clock_divider(SDHCI_SCLK_HZ, 400_000, 512);
        assert_eq!(init, 512);
        let run = sdhci_clock_divider(SDHCI_SCLK_HZ, 25_000_000, 8);
        assert_eq!(run, 9);
        assert_eq!(sdhci_clock_divider(0, 25_000_000, 8), 8);
        assert_eq!(sdhci_clock_divider(SDHCI_SCLK_HZ, 0, 8), 8);
    }

    #[test]
    fn read_only_policy_refuses_writes_flush_and_discard() {
        assert!(request_policy(port::devsd::VIRTIO_BLK_T_IN).is_ok());
        assert_eq!(
            request_policy(port::devsd::VIRTIO_BLK_T_OUT),
            Err("sd: writes disabled during RV2 bring-up")
        );
        assert!(request_policy(port::devsd::VIRTIO_BLK_T_FLUSH).is_err());
        assert!(request_policy(port::devsd::VIRTIO_BLK_T_DISCARD).is_err());
        assert!(request_policy(1234).is_err());
        assert_eq!(
            sd_durability(0),
            port::devsd::SdDurability::Unsupported,
            "the read-only RV2 SD path publishes no durability barrier"
        );
    }
}
