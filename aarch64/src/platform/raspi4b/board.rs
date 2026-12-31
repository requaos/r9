//! Raspberry Pi 4B live device discovery, registration, and IRQ dispatch.
//!
//! Probes and publishes RNG200 entropy, VideoCore Mailbox HDMI framebuffer
//! (`#i` devdraw), GENET v5 + BCM54213PE Ethernet (`#l` ether0), BCM43455
//! SDIO Wi-Fi on EMMC1 (`#l` ether1), EMMC2 SDHCI microSD (`#S` devsd), and
//! BCM2711 PCIe + VL805 xHCI USB 3.0. Every device is tolerant on absence so
//! headless or QEMU boots proceed cleanly.

#[cfg(any(
    test,
    feature = "drv-bcm2711-aux",
    feature = "drv-bcm-genet",
    feature = "drv-sdhci",
    feature = "drv-brcmfmac",
    feature = "drv-usb-hid"
))]
use alloc::boxed::Box;
#[cfg(any(test, feature = "drv-sdhci", feature = "drv-brcmfmac", feature = "drv-usb-hid"))]
use alloc::vec::Vec;
#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
use alloc::vec;
#[cfg(any(test, feature = "drv-bcm2711-aux"))]
use core::cell::SyncUnsafeCell;

use port::Result;
#[cfg(any(test, feature = "drv-bcm2711-aux"))]
use drivers::bcm2711_aux::{
    BCM2711_RNG_BASE, FbInfo, Rng200, build_framebuffer_request_virtual,
    parse_framebuffer_response,
};
#[cfg(any(
    test,
    all(
        feature = "drv-bcm2711-pcie",
        feature = "drv-bcm2711-aux",
        feature = "drv-xhci",
        feature = "drv-usb-hid"
    )
))]
use drivers::bcm2711_pcie::OUTBOUND_CPU_BASE;
#[cfg(any(test, feature = "drv-bcm2711-aux"))]
use port::devdraw::{Framebuffer2D, Rect};
use drivers::driver_registry::{
    FdtDriver, PciDevice, PciDriver, ProbePriority, probe_fdt_table_cmdline,
    probe_pci_table_cmdline,
};
use port::fdt::DeviceTree;
#[cfg(any(
    test,
    feature = "drv-bcm-genet",
    feature = "drv-usb-hid",
    feature = "drv-brcmfmac"
))]
use port::mcslock::IrqSpinLock;
#[cfg(any(
    test,
    feature = "drv-bcm2711-aux",
    feature = "drv-sdhci",
    feature = "drv-brcmfmac"
))]
use port::mcslock::Lock;
#[cfg(any(
    test,
    feature = "drv-bcm2711-aux",
    feature = "drv-sdhci",
    feature = "drv-brcmfmac",
    feature = "drv-usb-hid"
))]
use port::mcslock::LockNode;
use port::mem::PhysRange;
#[cfg(any(
    test,
    feature = "drv-bcm-genet",
    feature = "drv-usb-hid",
    feature = "drv-brcmfmac"
))]
use port::smp::LockRank;
#[cfg(any(test, feature = "drv-usb-hid"))]
use drivers::usb_hid::{MouseSample, XhciHidHost};

#[cfg(all(dev_ether, any(test, feature = "drv-bcm-genet")))]
use drivers::bcm_genet::{
    GENET_BASE, Genet, INTRL2_0_RXDMA_DONE, INTRL2_0_TXDMA_DONE, Speed as GenetSpeed,
};
#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
use port::devsd::{
    BlkReq, SdData, SdDriverOps, SdDurability, VIRTIO_BLK_T_DISCARD, VIRTIO_BLK_T_FLUSH,
    VIRTIO_BLK_T_IN, VIRTIO_BLK_T_OUT,
};
#[cfg(all(dev_ether, any(test, feature = "drv-bcm-genet")))]
use port::devether::EtherDriverOps;
#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
use port::devether::{WifiDriverOps, WifiLinkInfo, WifiScanEntry, WifiSecurity};
#[cfg(all(
    dev_ether,
    any(test, feature = "drv-bcm-genet"),
    any(test, feature = "drv-phy-bcm54213")
))]
use drivers::phy_bcm54213::{LinkSpeed, PHY_ADDR_BCM54213, read_link_state};
#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
use drivers::sdhci::{BusVoltage, BusWidth, Command, ResponseType, Sdhci};
#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
use drivers::brcmfmac::{Brcmf, BrcmfConfig};
#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
use super::drivers::{Emmc1Mmio32, WifiSdioBus};

#[cfg(not(test))]
use port::println;

#[cfg(any(test, feature = "drv-bcm2711-aux"))]
use crate::deviceutil::map_normal_nc;
#[cfg(any(
    test,
    feature = "drv-bcm2711-aux",
    feature = "drv-bcm-genet",
    feature = "drv-sdhci",
    feature = "drv-brcmfmac",
    feature = "drv-bcm2711-pcie"
))]
use crate::regblock::RegBlock;
#[cfg(any(test, feature = "drv-bcm2711-aux"))]
use crate::vm::PageSize;

#[cfg(all(dev_ether, any(test, feature = "drv-bcm-genet")))]
use super::drivers::GenetMdio;
#[cfg(all(
    dev_ether,
    any(test, feature = "drv-bcm-genet"),
    any(test, feature = "drv-phy-bcm54213")
))]
use super::drivers::init_phy;
#[cfg(any(test, feature = "drv-bcm-genet", feature = "drv-usb-hid"))]
use super::drivers::PiDma;
#[cfg(any(
    test,
    feature = "drv-bcm2711-aux",
    feature = "drv-sdhci",
    feature = "drv-bcm2711-pcie",
    feature = "drv-bcm-genet",
    feature = "drv-brcmfmac"
))]
use super::drivers::{RegBlockMmio, map_block};
#[cfg(all(
    dev_ether,
    any(
        test,
        feature = "drv-bcm-genet",
        all(
            dev_sd,
            feature = "drv-sdhci",
            feature = "drv-brcmfmac",
            feature = "drv-ap6256-bt-wpa"
        )
    )
))]
use super::gic;
#[cfg(any(
    test,
    feature = "drv-bcm2711-aux",
    all(dev_ether, feature = "drv-bcm-genet"),
    all(
        dev_ether,
        dev_sd,
        any(test, feature = "drv-sdhci"),
        any(test, feature = "drv-brcmfmac"),
        any(test, feature = "drv-ap6256-bt-wpa")
    )
))]
use super::mailbox;

/// BCM2711 GENET v5 GIC SPI 157/158 -> INTID 189/190.
#[cfg(dev_ether)]
pub const GENET_IRQ_0: u32 = 32 + 157;
#[cfg(dev_ether)]
pub const GENET_IRQ_1: u32 = 32 + 158;
/// BCM2711 EMMC1/EMMC2 shared GIC SPI 126 -> INTID 158 (SDIO Wi-Fi card IRQ).
#[cfg(dev_ether)]
pub const EMMC1_WIFI_IRQ: u32 = 32 + 126;

/// BCM2711 V3D shared hub/core GIC SPI 74 -> INTID 106.
#[cfg(any(test, feature = "drv-bcm2711-v3d"))]
pub const V3D_IRQ: u32 = super::v3d::V3D_IRQ;

#[cfg(any(test, feature = "drv-bcm2711-v3d"))]
pub fn v3d_irq() {
    super::v3d::irq();
}

#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
const EMMC2_FALLBACK_BASE: u64 = 0xFE34_0000;
#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
const EMMC1_FALLBACK_BASE: u64 = 0xFE30_0000;
#[cfg(any(test, feature = "drv-bcm2711-aux"))]
const FB_DEFAULT_W: u32 = 1920;
#[cfg(any(test, feature = "drv-bcm2711-aux"))]
const FB_DEFAULT_H: u32 = 1080;
#[cfg(any(test, feature = "drv-bcm2711-aux"))]
const FB_DEFAULT_DEPTH: u32 = 32;

#[cfg(any(all(dev_sd, any(test, feature = "drv-sdhci")), feature = "drv-usb-hid"))]
fn wait_us(us: u64) {
    let freq = super::timer::raw_counter_freq();
    let start = super::timer::raw_counter();
    let delta = freq.saturating_mul(us) / 1_000_000;
    while super::timer::raw_counter().wrapping_sub(start) < delta {
        core::hint::spin_loop();
    }
}

#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
fn sdhci_clock_divider(base_hz: u32, target_hz: u32, fallback: u16) -> u16 {
    if base_hz == 0 || target_hz == 0 {
        return fallback;
    }
    let denom = u64::from(target_hz) * 2;
    u64::from(base_hz).div_ceil(denom).clamp(1, 0x3ff) as u16
}

// ---------------------------------------------------------------------------
// Hardware RNG200
// ---------------------------------------------------------------------------

#[cfg(any(test, feature = "drv-bcm2711-aux"))]
struct RngState {
    #[cfg_attr(not(dev_exec), allow(dead_code))]
    mmio: &'static RegBlockMmio<'static>,
}

// SAFETY: RNG_STATE is only accessed under the RNG Lock below.
#[cfg(any(test, feature = "drv-bcm2711-aux"))]
unsafe impl Send for RngState {}

#[cfg(any(test, feature = "drv-bcm2711-aux"))]
static RNG_STATE: Lock<Option<RngState>> = Lock::new("raspi4b-rng", None);

#[cfg(any(
    test,
    feature = "drv-bcm2711-aux",
    all(dev_ether, feature = "drv-bcm-genet"),
    all(dev_sd, feature = "drv-sdhci")
))]
fn find_reg(dt: &DeviceTree, compats: &[&str], fallback: (u64, usize)) -> (u64, usize) {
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

#[cfg(any(test, feature = "drv-bcm2711-aux"))]
fn init_rng(dt: &DeviceTree) {
    let (base, len) = find_reg(dt, &["brcm,bcm2711-rng200"], (BCM2711_RNG_BASE as u64, 4096));
    let Ok(block) = map_block("rng200", base, len) else {
        println!("raspi4b: rng200 map failed");
        return;
    };
    let leaked_block: &'static RegBlock = Box::leak(Box::new(block));
    let mmio: &'static RegBlockMmio<'static> = Box::leak(Box::new(RegBlockMmio::new(leaked_block)));
    let mut rng = Rng200::new(*mmio);
    rng.rng_init();
    let node = LockNode::new();
    *RNG_STATE.lock(&node) = Some(RngState { mmio });
    println!("raspi4b: rng200 ready @ {base:#x}");
}

#[cfg(all(dev_exec, any(test, feature = "drv-bcm2711-aux")))]
pub fn rng_fill(out: &mut [u8]) -> usize {
    let node = LockNode::new();
    let guard = RNG_STATE.lock(&node);
    let Some(state) = guard.as_ref() else {
        return 0;
    };
    let mut rng = Rng200::new(*state.mmio);
    if rng.rng_fill(out).is_ok() { out.len() } else { 0 }
}

#[cfg(all(dev_exec, not(any(test, feature = "drv-bcm2711-aux"))))]
pub fn rng_fill(_out: &mut [u8]) -> usize {
    0
}

// ---------------------------------------------------------------------------
// VideoCore Mailbox HDMI Linear Framebuffer -> #i (devdraw)
// ---------------------------------------------------------------------------

#[cfg(any(test, feature = "drv-bcm2711-aux"))]
struct LiveFb {
    va: usize,
    info: FbInfo,
}

#[cfg(any(test, feature = "drv-bcm2711-aux"))]
static LIVE_FB: SyncUnsafeCell<Option<LiveFb>> = SyncUnsafeCell::new(None);

/// Copy the complete in-bounds framebuffer into the VideoCore scanout.
///
/// Every presentation replaces the complete frame clipped only to the
/// framebuffer and display dimensions; the `_dirty` devdraw hint is a
/// scheduling/diagnostic hint only and never narrows the copy.  Pitch
/// padding and pixels beyond the source frame remain untouched, and the
/// writes stay volatile for the write-combining mapping.
#[cfg(any(test, feature = "drv-bcm2711-aux"))]
fn fb_scanout_copy(
    dst: &mut [u8],
    info: &FbInfo,
    fb: &Framebuffer2D,
    _dirty: Option<Rect>,
) -> Result<()> {
    let w = fb.width().min(info.width) as usize;
    let h = fb.height().min(info.height) as usize;
    if w == 0 || h == 0 {
        return Ok(());
    }
    let pitch = info.pitch as usize;
    let row_bytes = w.checked_mul(4).ok_or("raspi4b-fb: scanout row overflows")?;
    if pitch < row_bytes || !pitch.is_multiple_of(4) || (dst.as_ptr() as usize) & 3 != 0 {
        return Err("raspi4b-fb: invalid framebuffer pitch or alignment");
    }
    let needed = (h - 1)
        .checked_mul(pitch)
        .and_then(|start| start.checked_add(row_bytes))
        .ok_or("raspi4b-fb: scanout region overflows")?;
    if needed > dst.len() {
        return Err("raspi4b-fb: scanout region exceeds mapped framebuffer");
    }
    let src_w = fb.width() as usize;
    let pixels = fb.pixels();
    let pixel = |rgba: u32| rgba.swap_bytes() & 0x00FF_FFFF;
    for y in 0..h {
        let row_off = y * pitch;
        // SAFETY: `needed` proves `row_off + row_bytes <= dst.len()`, the
        // base and pitch are 4-byte aligned, and the slice is exclusively
        // borrowed for this copy.
        let mut dest = unsafe { dst.as_mut_ptr().add(row_off) as *mut u32 };
        let src_start = y * src_w;
        let src_row = pixels
            .get(src_start..src_start + w)
            .ok_or("raspi4b-fb: framebuffer is smaller than its geometry")?;
        let mut at = 0usize;
        if (dest as usize) & 7 != 0 && at < src_row.len() {
            // SAFETY: `dest` is 4-byte aligned and inside the row.
            unsafe { core::ptr::write_volatile(dest, pixel(src_row[at])) };
            // SAFETY: one pixel into the validated row.
            dest = unsafe { dest.add(1) };
            at += 1;
        }
        while at + 1 < src_row.len() {
            let pair = u64::from(pixel(src_row[at]))
                | (u64::from(pixel(src_row[at + 1])) << 32);
            // SAFETY: the alignment step makes `dest` 8-byte aligned and the
            // pair stays inside the validated row.
            unsafe { core::ptr::write_volatile(dest as *mut u64, pair) };
            // SAFETY: two pixels into the validated row.
            dest = unsafe { dest.add(2) };
            at += 2;
        }
        if at < src_row.len() {
            // SAFETY: the remaining pixel is 4-byte aligned and inside the row.
            unsafe { core::ptr::write_volatile(dest, pixel(src_row[at])) };
        }
    }
    Ok(())
}

#[cfg(any(test, feature = "drv-bcm2711-aux"))]
fn fb_scanout_flush(fb: &Framebuffer2D, dirty: Option<Rect>) -> Result<()> {
    // SAFETY: LIVE_FB is published once during single-CPU boot before
    // set_scanout_hook exposes this callback; read-only thereafter.
    let live = unsafe { &*LIVE_FB.get() };
    let Some(live) = live.as_ref() else {
        return Err("raspi4b-fb: not initialized");
    };
    // SAFETY: live.va maps live.info.size bytes of Normal Non-Cacheable
    // (Write-Combining) framebuffer memory for the kernel lifetime; scanout
    // is serialized by devdraw.
    let dst = unsafe {
        core::slice::from_raw_parts_mut(live.va as *mut u8, live.info.size as usize)
    };
    // Full-frame scanout contract: the devdraw dirty hint is ignored.
    fb_scanout_copy(dst, &live.info, fb, dirty)?;
    // SAFETY: flush write-combining buffers to SDRAM for VideoCore HDMI scanout.
    #[cfg(not(test))]
    unsafe {
        core::arch::asm!("dsb sy", options(nostack, preserves_flags));
    }
    Ok(())
}

#[cfg(any(test, feature = "drv-bcm2711-aux"))]
fn live_fb_info() -> Option<FbInfo> {
    // SAFETY: LIVE_FB is published once during single-CPU boot; read-only thereafter.
    let live = unsafe { &*LIVE_FB.get() };
    live.as_ref().map(|l| l.info)
}

#[cfg(any(test, feature = "drv-bcm2711-aux"))]
fn init_framebuffer() {
    let mut words = [0u32; 36];
    let Ok(nbytes) = build_framebuffer_request_virtual(
        &mut words,
        FB_DEFAULT_W,
        FB_DEFAULT_H,
        FB_DEFAULT_W,
        FB_DEFAULT_H * 2,
        FB_DEFAULT_DEPTH,
    ) else {
        return;
    };
    let nwords = nbytes / 4;
    if mailbox::raw_property_call(&mut words[..nwords]).is_err() {
        println!("raspi4b: fb mailbox request failed");
        return;
    }
    let info = match parse_framebuffer_response(&words[..nwords]) {
        Ok(info) => info,
        Err(e) => {
            println!("raspi4b: fb unavailable: {e}");
            return;
        }
    };
    if info.phys_addr == 0 || info.size == 0 {
        println!("raspi4b: fb empty (headless)");
        return;
    }
    let phys = PhysRange::with_len(u64::from(info.phys_addr), info.size as usize);
    let Ok(vr) = map_normal_nc("raspi4b-fb", phys, PageSize::Page4K) else {
        println!("raspi4b: fb map failed");
        return;
    };
    // SAFETY: single-CPU boot context before set_scanout_hook publishes fb_scanout_flush.
    unsafe {
        *LIVE_FB.get() = Some(LiveFb { va: vr.start(), info });
    }
    port::devdraw::set_scanout_hook(fb_scanout_flush);
    port::devdraw::publish_screen(info.width, info.height, None);
    println!(
        "raspi4b: fb {}x{}x{} pitch={} pa={:#x}",
        info.width, info.height, info.depth, info.pitch, info.phys_addr
    );
}

#[cfg(test)]
mod fb_scanout_tests {
    use super::*;

    #[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
    #[test]
    fn raspi4b_publishes_no_durable_barrier() {
        assert_eq!(sd_durability(0), SdDurability::Unsupported);
    }

    #[repr(align(8))]
    struct AlignedBytes([u8; 512]);

    impl AlignedBytes {
        fn sentinel() -> Self {
            Self([0xA5; 512])
        }
    }

    fn pattern_fb(width: u32, height: u32, seed: u32) -> Framebuffer2D {
        let mut fb = Framebuffer2D::new(width, height, 0);
        for y in 0..height {
            for x in 0..width {
                let r = (x * 29 + y * 13 + seed) & 0xFF;
                let g = (x * 17 + y * 31 + seed * 3) & 0xFF;
                let b = (x * 11 + y * 7 + seed * 5) & 0xFF;
                fb.put_pixel(
                    x as i32,
                    y as i32,
                    (r << 24) | (g << 16) | (b << 8) | 0xFF,
                );
            }
        }
        fb
    }

    fn info(width: u32, height: u32, pitch: u32) -> FbInfo {
        FbInfo { phys_addr: 0, size: 512, pitch, width, height, depth: 32 }
    }

    fn pixel_bytes(rgba: u32) -> [u8; 4] {
        (rgba.swap_bytes() & 0x00FF_FFFF).to_le_bytes()
    }

    fn assert_pixel(dst: &[u8], pitch: usize, x: u32, y: u32, rgba: u32) {
        let at = y as usize * pitch + x as usize * 4;
        assert_eq!(&dst[at..at + 4], &pixel_bytes(rgba), "pixel ({x},{y})");
    }

    #[test]
    fn dirty_hints_never_narrow_the_full_frame_copy() {
        let mut fb = pattern_fb(4, 3, 9);
        fb.put_pixel(0, 0, 0x1234_56FF);
        let display = info(4, 3, 20);
        let hints = [
            None,
            Some(Rect::from_coords(0, 0, 1, 1)),
            Some(Rect::from_coords(3, 2, 4, 3)),
            Some(Rect::from_coords(2, 1, 2, 1)),
            Some(Rect::from_coords(-40, -10, -1, -1)),
            Some(Rect::from_coords(100, 100, 200, 200)),
        ];
        let mut baseline = AlignedBytes::sentinel();
        fb_scanout_copy(&mut baseline.0, &display, &fb, None).expect("full frame");
        for hint in hints {
            let mut dst = AlignedBytes::sentinel();
            fb_scanout_copy(&mut dst.0, &display, &fb, hint).expect("full frame");
            assert_eq!(dst.0, baseline.0, "hint {hint:?}");
            for y in 0..3u32 {
                for x in 0..4u32 {
                    assert_pixel(&dst.0, 20, x, y, fb.pixel(x as i32, y as i32).unwrap());
                }
                let row = y as usize * 20;
                assert_eq!(&dst.0[row + 16..row + 20], &[0xA5; 4], "pitch padding row {y}");
            }
            assert_eq!(&dst.0[60..], &[0xA5; 452], "tail beyond rows untouched");
        }

        // A tiny hint still replaces sentinel pixels far outside the hint
        // and emits exact packed conversion bytes for the first pixel.
        let mut dst = AlignedBytes::sentinel();
        fb_scanout_copy(
            &mut dst.0,
            &display,
            &fb,
            Some(Rect::from_coords(0, 0, 1, 1)),
        )
        .expect("tiny hint");
        assert_eq!(&dst.0[..4], &[0x12, 0x34, 0x56, 0x00]);
        assert_eq!(&dst.0[12..16], &pixel_bytes(fb.pixel(3, 0).unwrap()));
        assert_eq!(&dst.0[52..56], &pixel_bytes(fb.pixel(3, 2).unwrap()));
    }

    #[test]
    fn size_mismatches_zero_frames_and_bad_regions_are_safe() {
        let mut dst = AlignedBytes::sentinel();

        let zero_w = Framebuffer2D::new(0, 4, 0xFFFF_FFFF);
        fb_scanout_copy(&mut dst.0, &info(4, 3, 20), &zero_w, None).expect("zero width");
        assert!(dst.0.iter().all(|&b| b == 0xA5));
        let zero_h = Framebuffer2D::new(4, 0, 0xFFFF_FFFF);
        fb_scanout_copy(&mut dst.0, &info(4, 3, 20), &zero_h, None).expect("zero height");
        assert!(dst.0.iter().all(|&b| b == 0xA5));
        let fb = pattern_fb(4, 3, 1);
        fb_scanout_copy(&mut dst.0, &info(0, 3, 20), &fb, None).expect("zero display width");
        assert!(dst.0.iter().all(|&b| b == 0xA5));
        fb_scanout_copy(&mut dst.0, &info(4, 0, 20), &fb, None).expect("zero display height");
        assert!(dst.0.iter().all(|&b| b == 0xA5));

        // Display smaller than source: only the top-left in-bounds pixels
        // are replaced, and the rest of the mapped buffer stays sentinel.
        let large = pattern_fb(6, 4, 2);
        let small_display = info(4, 2, 20);
        fb_scanout_copy(
            &mut dst.0,
            &small_display,
            &large,
            Some(Rect::from_coords(0, 0, 4, 2)),
        )
        .expect("large source");
        for y in 0..2u32 {
            for x in 0..4u32 {
                assert_pixel(&dst.0, 20, x, y, large.pixel(x as i32, y as i32).unwrap());
            }
            let row = y as usize * 20;
            assert_eq!(&dst.0[row + 16..row + 20], &[0xA5; 4]);
        }
        assert_eq!(&dst.0[40..], &[0xA5; 472], "rows beyond display untouched");

        // Source smaller than display: only the source rows/columns are
        // replaced; the rest of the scanout stays as it was.
        let mut dst = AlignedBytes::sentinel();
        let small = pattern_fb(2, 2, 3);
        fb_scanout_copy(&mut dst.0, &info(4, 3, 20), &small, None).expect("small source");
        for y in 0..2u32 {
            for x in 0..2u32 {
                assert_pixel(&dst.0, 20, x, y, small.pixel(x as i32, y as i32).unwrap());
            }
            let row = y as usize * 20;
            assert_eq!(&dst.0[row + 8..row + 20], &[0xA5; 12], "outside source row {y}");
        }
        assert_eq!(&dst.0[40..], &[0xA5; 472], "row beyond source untouched");

        // Invalid pitch/alignment/region is rejected before any write.
        let mut dst = AlignedBytes::sentinel();
        assert!(fb_scanout_copy(&mut dst.0, &info(4, 2, 12), &fb, None).is_err());
        assert!(fb_scanout_copy(&mut dst.0, &info(4, 2, 18), &fb, None).is_err());
        assert!(fb_scanout_copy(&mut dst.0[1..], &info(4, 2, 20), &fb, None).is_err());
        assert!(fb_scanout_copy(&mut dst.0[..20], &info(4, 2, 20), &fb, None).is_err());
        assert!(dst.0.iter().all(|&b| b == 0xA5));
    }
}

// ---------------------------------------------------------------------------
// GENET v5 + BCM54213PE Gigabit Ethernet -> #l (devether)
// ---------------------------------------------------------------------------

#[cfg(all(dev_ether, any(test, feature = "drv-bcm-genet")))]
struct LiveGenet {
    dev: Genet<'static, RegBlockMmio<'static>, PiDma>,
    rx_intr: u32,
    tx_intr: u32,
}

// SAFETY: LiveGenet is exclusively accessed under LIVE_GENET IrqSpinLock.
#[cfg(all(dev_ether, any(test, feature = "drv-bcm-genet")))]
unsafe impl Send for LiveGenet {}

#[cfg(all(dev_ether, any(test, feature = "drv-bcm-genet")))]
static LIVE_GENET: IrqSpinLock<Option<LiveGenet>> =
    IrqSpinLock::new("raspi4b-genet", LockRank::NetIrq, None);

#[cfg(all(dev_ether, any(test, feature = "drv-bcm-genet")))]
fn genet_tx_post(frame: &[u8]) -> Result<bool> {
    let node = LockNode::new();
    let mut guard = LIVE_GENET.lock(&node);
    let Some(g) = guard.as_mut() else {
        return Err("genet: not initialized");
    };
    let _ = g.dev.tx_retire();
    match g.dev.tx_submit(frame) {
        Ok(()) => Ok(true),
        Err(msg) if msg.contains("full") => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(all(dev_ether, any(test, feature = "drv-bcm-genet")))]
fn genet_ifstats() -> [(u16, u16, u16, u32, u32); 2] {
    let node = LockNode::new();
    let guard = LIVE_GENET.lock(&node);
    match guard.as_ref() {
        Some(g) => [(0, 0, 0, g.rx_intr, 0), (0, 0, 0, g.tx_intr, 0)],
        None => [(0, 0, 0, 0, 0); 2],
    }
}

#[cfg(all(dev_ether, any(test, feature = "drv-bcm-genet")))]
pub fn genet_irq() {
    let mut rx_frames: alloc::vec::Vec<alloc::vec::Vec<u8>> = alloc::vec::Vec::new();
    let mut tx_done = false;
    {
        let node = LockNode::new();
        let mut guard = LIVE_GENET.lock(&node);
        let Some(g) = guard.as_mut() else { return };
        let status = g.dev.irq_ack();
        if status & INTRL2_0_RXDMA_DONE != 0 {
            g.rx_intr = g.rx_intr.wrapping_add(1);
        }
        if status & INTRL2_0_TXDMA_DONE != 0 {
            g.tx_intr = g.tx_intr.wrapping_add(1);
        }
        let mut buf = [0u8; 2048];
        while let Ok(Some(len)) = g.dev.rx_harvest(&mut buf) {
            rx_frames.push(buf[..len].to_vec());
        }
        if g.dev.tx_retire().unwrap_or(0) > 0 {
            tx_done = true;
        }
    }
    for frame in rx_frames {
        port::devether::rx_ingress(&frame);
    }
    if tx_done {
        port::devether::tx_retired();
    }
}

#[cfg(all(dev_ether, not(any(test, feature = "drv-bcm-genet"))))]
pub fn genet_irq() {}

#[cfg(all(dev_ether, any(test, feature = "drv-bcm-genet")))]
fn init_genet(dt: &DeviceTree) {
    let (base, len) = find_reg(dt, &["brcm,bcm2711-genet-v5"], (GENET_BASE as u64, 0x10000));
    let Ok(block) = map_block("genet", base, len) else {
        println!("raspi4b: genet map failed");
        return;
    };
    let leaked_block: &'static RegBlock = Box::leak(Box::new(block));
    let mmio: &'static RegBlockMmio<'static> = Box::leak(Box::new(RegBlockMmio::new(leaked_block)));
    let dma: &'static PiDma = Box::leak(Box::new(PiDma::new()));

    let m = mailbox::get_board_macaddr();
    let mac = [m.a, m.b, m.c, m.d, m.e, m.f];

    #[cfg(any(test, feature = "drv-phy-bcm54213"))]
    let phy_id = init_phy(leaked_block);
    #[cfg(any(test, feature = "drv-phy-bcm54213"))]
    let _ = super::drivers::disable_eee(leaked_block);
    #[cfg(any(test, feature = "drv-phy-bcm54213"))]
    let link = {
        let mut mdio = GenetMdio::new(leaked_block);
        read_link_state(&mut mdio, PHY_ADDR_BCM54213).ok()
    };
    #[cfg(not(any(test, feature = "drv-phy-bcm54213")))]
    let phy_id: Result<u32> = Err("raspi4b: phy driver disabled");

    let mut dev = Genet::new(mmio, dma);
    if let Err(e) = dev.init_umac(mac) {
        println!("raspi4b: genet umac init failed: {e}");
        return;
    }
    dev.configure_rgmii(true);
    #[cfg(any(test, feature = "drv-phy-bcm54213"))]
    let (speed, fdx, up) = match link {
        Some(st) => {
            let sp = match st.speed {
                LinkSpeed::Speed10 => GenetSpeed::Mbps10,
                LinkSpeed::Speed100 => GenetSpeed::Mbps100,
                LinkSpeed::Speed1000 | LinkSpeed::Unknown => GenetSpeed::Mbps1000,
            };
            (sp, st.full_duplex, st.up)
        }
        None => (GenetSpeed::Mbps1000, true, true),
    };
    #[cfg(not(any(test, feature = "drv-phy-bcm54213")))]
    let (speed, fdx, up) = (GenetSpeed::Mbps1000, true, true);
    dev.configure_speed_duplex(speed, fdx);
    dev.set_rgmii_link(up);
    if let Err(e) = dev.init_tx_ring() {
        println!("raspi4b: genet tx ring failed: {e}");
        return;
    }
    if let Err(e) = dev.init_rx_ring() {
        println!("raspi4b: genet rx ring failed: {e}");
        return;
    }
    dev.set_mac_enable(true);
    dev.irq_enable(INTRL2_0_RXDMA_DONE | INTRL2_0_TXDMA_DONE);

    {
        let node = LockNode::new();
        *LIVE_GENET.lock(&node) = Some(LiveGenet { dev, rx_intr: 0, tx_intr: 0 });
    }
    gic::enable(GENET_IRQ_0, 0xA0);
    gic::enable(GENET_IRQ_1, 0xA0);
    port::devether::publish_driver(EtherDriverOps {
        mac,
        tx_post: genet_tx_post,
        ifstats: genet_ifstats,
    });
    println!(
        "raspi4b: genet @ {base:#x} mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} phy={:?}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5], phy_id
    );
}

// ---------------------------------------------------------------------------
// EMMC2 SDHCI microSD -> #S (devsd)
// ---------------------------------------------------------------------------

#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
struct LiveSd {
    mmio: &'static RegBlockMmio<'static>,
    sectors: u64,
    sdhc: bool,
    pending_ok: Option<bool>,
    drain_seq: u16,
    slot_buf: Vec<u8>,
}

// SAFETY: LiveSd is exclusively accessed under LIVE_SD Lock.
#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
unsafe impl Send for LiveSd {}

#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
static LIVE_SD: Lock<Option<LiveSd>> = Lock::new("raspi4b-sd", None);

#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
fn sd_capacity(unit: usize) -> u64 {
    if unit != 0 {
        return 0;
    }
    let node = LockNode::new();
    LIVE_SD.lock(&node).as_ref().map_or(0, |s| s.sectors)
}

#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
fn sd_post(unit: usize, req: BlkReq, data: SdData<'_>) -> Result<()> {
    if unit != 0 {
        return Err("sd: bad unit");
    }
    let node = LockNode::new();
    let mut guard = LIVE_SD.lock(&node);
    let sd = guard.as_mut().ok_or("sd: not initialized")?;
    let mut host = Sdhci::new(sd.mmio);
    host.set_poll_limit(2_000_000);
    let res = match (req.typ, data) {
        (VIRTIO_BLK_T_IN, SdData::Read { len }) => {
            sd.slot_buf.resize(len as usize, 0);
            let lba = if sd.sdhc { req.sector as u32 } else { (req.sector * 512) as u32 };
            host.read_blocks(lba, 512, &mut sd.slot_buf)
        }
        (VIRTIO_BLK_T_OUT, SdData::Write(bytes)) => {
            sd.slot_buf.clear();
            sd.slot_buf.extend_from_slice(bytes);
            // Write sector-by-sector with CMD24 so each 512-byte flash page
            // completes cleanly on BCM2711 EMMC2 PIO without multi-block races.
            let mut err = Ok(());
            for (idx, chunk) in sd.slot_buf.chunks_mut(512).enumerate() {
                let sec = req.sector + idx as u64;
                let lba = if sd.sdhc { sec as u32 } else { (sec * 512) as u32 };
                if let Err(e) = host.write_block(lba, chunk) {
                    err = Err(e);
                    break;
                }
            }
            err
        }
        (VIRTIO_BLK_T_FLUSH, _) => return Err(port::devsd::EUNSUP),
        (VIRTIO_BLK_T_DISCARD, _) => {
            return Err("sd: discard unsupported: not implemented");
        }
        _ => Err("sd: unsupported request"),
    };
    if let Err(e) = &res {
        println!("raspi4b: sd_post err typ={} sector={}: {e}", req.typ, req.sector);
    }
    sd.pending_ok = Some(res.is_ok());
    Ok(())
}

#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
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

#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
fn sd_flush_after_write(_unit: usize) -> bool {
    false
}

/// The EMMC2 path has no proven SD cache flush yet: an explicit barrier
/// fails closed instead of pretending a FLUSH completed.
#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
fn sd_durability(_unit: usize) -> SdDurability {
    SdDurability::Unsupported
}

#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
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

#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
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

#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
fn init_emmc2(dt: &DeviceTree) {
    let (base, len) = find_reg(dt, &["brcm,bcm2711-emmc2"], (EMMC2_FALLBACK_BASE, 4096));
    let Ok(block) = map_block("emmc2", base, len) else {
        println!("raspi4b: emmc2 map failed");
        return;
    };
    let leaked_block: &'static RegBlock = Box::leak(Box::new(block));
    let mmio: &'static RegBlockMmio<'static> = Box::leak(Box::new(RegBlockMmio::new(leaked_block)));
    let host = Sdhci::new(mmio);
    let base_clk = host.capabilities().base_clock_hz;
    let init_div = sdhci_clock_divider(base_clk, 400_000, 128);
    let run_div = sdhci_clock_divider(base_clk, 25_000_000, 4);
    if host.reset_all().is_err()
        || host.set_bus_power(BusVoltage::V3_3).is_err()
        || host.set_clock_divider(init_div).is_err()
    {
        println!("raspi4b: emmc2 host init failed");
        return;
    }
    if let Err(e) = host.go_idle_state() {
        println!("raspi4b: emmc2 no card ({e})");
        return;
    }
    let _ = host.send_if_cond(1, 0xAA);
    let mut sdhc = false;
    let mut ready = false;
    let mut failures = 0u32;
    for _ in 0..200 {
        match host.sd_send_op_cond(0, 0x40FF_8000) {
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
        wait_us(10_000);
    }
    if !ready {
        println!("raspi4b: emmc2 card not ready");
        return;
    }
    let Ok(_) = host.all_send_cid() else {
        println!("raspi4b: emmc2 CID failed");
        return;
    };
    let Ok(rca) = host.send_relative_addr() else {
        println!("raspi4b: emmc2 RCA failed");
        return;
    };
    // CMD9 (SEND_CSD): decode CSD v2.0 C_SIZE -> 512-byte sector count.
    // SDHCI R2 responses omit the trailing 8-bit CRC, so SD bits [69:48]
    // sit at SDHCI bits [61:40] = word(1)[29:8].
    let mut sectors: u64 = 0;
    if let Ok(csd) = host.send_command(Command::new(9, u32::from(rca) << 16, ResponseType::R2)) {
        let ver = (csd.word(3) >> 22) & 0x3;
        if ver == 1 {
            let c_size = u64::from((csd.word(1) >> 8) & 0x3F_FFFF);
            sectors = (c_size + 1) * 1024;
        }
    }
    if sectors == 0 {
        sectors = 2_097_152; // 1 GiB conservative fallback if CSD v1
    }
    if host.select_card(rca).is_err() {
        println!("raspi4b: emmc2 select card failed");
        return;
    }
    let _ = host.set_block_len(512);
    let _ = host.set_clock_divider(run_div);
    // BCM2711 EMMC2 carries Linux's SDHCI_QUIRK_NO_HISPD_BIT (setting
    // HOST_CONTROL1_HIGH_SPEED violates HS50 data hold time on writes), so run
    // at 4-bit 25 MHz Default Speed: 4x faster than 1-bit with clean write margins.
    let mut bus_width = if host.set_sd_bus_width_4bit(rca).is_ok() {
        4u8
    } else {
        let _ = host.set_bus_width(BusWidth::Bits1);
        1u8
    };
    let mut mbr = [0u8; 512];
    if host.read_blocks(0, 512, &mut mbr).is_err() && bus_width == 4 {
        let _ = host
            .app_cmd(rca)
            .and_then(|_| host.send_command(Command::new(6, 0, ResponseType::R1)));
        let _ = host.set_bus_width(BusWidth::Bits1);
        bus_width = 1;
        let _ = host.read_blocks(0, 512, &mut mbr);
    }
    {
        let node = LockNode::new();
        *LIVE_SD.lock(&node) = Some(LiveSd {
            mmio,
            sectors,
            sdhc,
            pending_ok: None,
            drain_seq: 0,
            slot_buf: vec![0u8; 4096],
        });
    }
    port::devsd::publish_driver(SdDriverOps {
        units: 1,
        capacity: sd_capacity,
        post: sd_post,
        take: sd_take,
        flush_after_write: sd_flush_after_write,
        durability: sd_durability,
        queue_state: sd_queue_state,
        poll: sd_poll,
    });
    if mbr[510] == 0x55 && mbr[511] == 0xAA {
        port::devsd::register_mbr_partitions(0, &mbr);
    }
    println!(
        "raspi4b: emmc2 sd0 ready @ {base:#x} sectors={sectors} sdhc={sdhc} width={bus_width} hs=false div={run_div}"
    );
}

// ---------------------------------------------------------------------------
// BCM43455 SDIO Wi-Fi on EMMC1 -> wireless ether1 (devether) +
// minimal FAT32 boot-media reader for the firmware blobs.
// ---------------------------------------------------------------------------

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn boot_read_sectors(lba: u64, buf: &mut [u8]) -> Result<()> {
    if buf.is_empty() || !buf.len().is_multiple_of(512) {
        return Err("boot: bad sector buffer");
    }
    let node = LockNode::new();
    let guard = LIVE_SD.lock(&node);
    let Some(sd) = guard.as_ref() else {
        return Err("boot: sd not initialized");
    };
    let card_lba = if sd.sdhc {
        u32::try_from(lba).map_err(|_| "boot: lba out of range")?
    } else {
        let byte = lba.checked_mul(512).ok_or("boot: lba overflow")?;
        u32::try_from(byte).map_err(|_| "boot: lba out of range")?
    };
    let host = Sdhci::new(sd.mmio);
    host.read_blocks(card_lba, 512, buf)
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn le16_at(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn le32_at(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
const FAT_SECTOR_SIZE: usize = 512;
#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
const FAT_CACHE_CAPACITY: usize = 8;
#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
const DIR_CACHE_MAX_DIRS: usize = 4;
#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
const DIR_CACHE_MAX_BYTES: usize = 256 * 1024;
#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
const DIR_READ_MAX_BYTES: usize = 4 * 1024 * 1024;
#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
const MAX_CHAIN_READ_BYTES: usize = 64 * 1024;

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
trait SectorSource {
    fn read_sectors(&mut self, lba: u64, buf: &mut [u8]) -> Result<()>;
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
struct SdSectorSource;

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
impl SectorSource for SdSectorSource {
    fn read_sectors(&mut self, lba: u64, buf: &mut [u8]) -> Result<()> {
        boot_read_sectors(lba, buf)
    }
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
struct FatSectorCache {
    lba: u64,
    data: [u8; FAT_SECTOR_SIZE],
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
struct DirCacheEntry {
    cluster: u32,
    chain: Vec<u32>,
    data: Vec<u8>,
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
struct Fat32<S: SectorSource> {
    source: S,
    sectors_per_cluster: u32,
    fat_lba: u64,
    data_lba: u64,
    root_cluster: u32,
    cluster_count: u32,
    fat_cache: Vec<FatSectorCache>,
    dir_cache: Vec<DirCacheEntry>,
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
impl<S: SectorSource> Fat32<S> {
    fn open(mut source: S) -> Result<Fat32<S>> {
        let mut sec0 = alloc::vec![0u8; FAT_SECTOR_SIZE];
        source.read_sectors(0, &mut sec0)?;
        let mut part_lba = 0u64;
        if sec0[510] == 0x55 && sec0[511] == 0xAA {
            let ptype = sec0[446 + 4];
            let lba = u64::from(le32_at(&sec0, 446 + 8));
            if ptype != 0 && lba != 0 {
                part_lba = lba;
            }
        }
        let mut bpb = alloc::vec![0u8; FAT_SECTOR_SIZE];
        if part_lba == 0 {
            bpb.copy_from_slice(&sec0);
        } else {
            source.read_sectors(part_lba, &mut bpb)?;
        }
        if le16_at(&bpb, 11) != 512 {
            return Err("boot: unsupported sector size");
        }
        let spc = u32::from(bpb[13]);
        if spc == 0 || !spc.is_power_of_two() || spc > 128 {
            return Err("boot: bad cluster size");
        }
        let reserved = u64::from(le16_at(&bpb, 14));
        let num_fats = u64::from(bpb[16]);
        let total = u64::from(le32_at(&bpb, 32));
        let fat_size = u64::from(le32_at(&bpb, 36));
        let root_cluster = le32_at(&bpb, 44);
        if fat_size == 0 || num_fats == 0 || root_cluster < 2 || total == 0 {
            return Err("boot: not a fat32 volume");
        }
        let fat_lba = part_lba.checked_add(reserved).ok_or("boot: fat overflow")?;
        let data_lba = fat_lba
            .checked_add(num_fats.checked_mul(fat_size).ok_or("boot: fat overflow")?)
            .ok_or("boot: data overflow")?;
        let end = part_lba.checked_add(total).ok_or("boot: volume overflow")?;
        if data_lba >= end {
            return Err("boot: bad fat layout");
        }
        let clusters = (end - data_lba) / u64::from(spc);
        if clusters == 0 || clusters > 0x0FFF_FFFF {
            return Err("boot: bad cluster count");
        }
        Ok(Fat32 {
            source,
            sectors_per_cluster: spc,
            fat_lba,
            data_lba,
            root_cluster,
            cluster_count: clusters as u32,
            fat_cache: Vec::new(),
            dir_cache: Vec::new(),
        })
    }

    fn cluster_bytes(&self) -> usize {
        self.sectors_per_cluster as usize * FAT_SECTOR_SIZE
    }

    fn fat_entry(&mut self, lba: u64, idx: usize) -> Result<u32> {
        if let Some(pos) = self.fat_cache.iter().position(|e| e.lba == lba) {
            return Ok(le32_at(&self.fat_cache[pos].data, idx));
        }
        let mut data = [0u8; FAT_SECTOR_SIZE];
        self.source.read_sectors(lba, &mut data)?;
        let val = le32_at(&data, idx);
        if self.fat_cache.len() >= FAT_CACHE_CAPACITY {
            self.fat_cache.remove(0);
        }
        self.fat_cache.push(FatSectorCache { lba, data });
        Ok(val)
    }

    fn next_cluster(&mut self, cluster: u32) -> Result<Option<u32>> {
        let off = u64::from(cluster) * 4;
        let sec = self.fat_lba + off / FAT_SECTOR_SIZE as u64;
        let idx = (off % FAT_SECTOR_SIZE as u64) as usize;
        let val = self.fat_entry(sec, idx)? & 0x0FFF_FFFF;
        if val >= 0x0FFF_FFF8 {
            return Ok(None);
        }
        if val < 2 || val >= self.cluster_count + 2 {
            return Err("boot: bad fat cluster link");
        }
        Ok(Some(val))
    }

    fn collect_chain(&mut self, start: u32, limit: Option<usize>) -> Result<Vec<u32>> {
        let cluster_bytes = self.cluster_bytes();
        let mut chain = Vec::new();
        let mut cluster = start;
        loop {
            if cluster < 2 || cluster >= self.cluster_count + 2 {
                return Err("boot: bad cluster");
            }
            if let Some(limit) = limit {
                let bytes = chain
                    .len()
                    .checked_add(1)
                    .and_then(|n| n.checked_mul(cluster_bytes))
                    .ok_or("boot: file too large")?;
                if bytes > limit {
                    return Err("boot: file too large");
                }
            }
            chain.push(cluster);
            if chain.len() > self.cluster_count as usize {
                return Err("boot: cluster loop");
            }
            match self.next_cluster(cluster)? {
                Some(next) => cluster = next,
                None => break,
            }
        }
        Ok(chain)
    }

    fn read_chain_data(&mut self, chain: &[u32], limit: usize) -> Result<Vec<u8>> {
        let cluster_bytes = self.cluster_bytes();
        let total = chain.len().checked_mul(cluster_bytes).ok_or("boot: file too large")?;
        if total > limit {
            return Err("boot: file too large");
        }
        let mut out = alloc::vec![0u8; total];
        let max_run_clusters = (MAX_CHAIN_READ_BYTES / cluster_bytes).max(1);
        let mut i = 0usize;
        while i < chain.len() {
            let first = chain[i];
            let mut run = 1usize;
            while i + run < chain.len() && run < max_run_clusters {
                let expect = first.wrapping_add(run as u32);
                if chain[i + run] != expect {
                    break;
                }
                run += 1;
            }
            let lba = self.data_lba
                + u64::from(first - 2) * u64::from(self.sectors_per_cluster);
            let byte_off = i * cluster_bytes;
            let byte_len = run * cluster_bytes;
            self.source.read_sectors(lba, &mut out[byte_off..byte_off + byte_len])?;
            i += run;
        }
        Ok(out)
    }

    fn read_chain(&mut self, start: u32, limit: usize) -> Result<Vec<u8>> {
        let chain = self.collect_chain(start, Some(limit))?;
        self.read_chain_data(&chain, limit)
    }

    fn evict_dir_cache(&mut self, incoming: usize) {
        let cluster_bytes = self.cluster_bytes();
        while !self.dir_cache.is_empty() {
            let total: usize = self
                .dir_cache
                .iter()
                .map(|e| e.chain.len().saturating_mul(cluster_bytes))
                .sum();
            if self.dir_cache.len() < DIR_CACHE_MAX_DIRS
                && total.saturating_add(incoming) <= DIR_CACHE_MAX_BYTES
            {
                break;
            }
            self.dir_cache.remove(0);
        }
    }

    fn find_in_dir(&mut self, dir_cluster: u32, target: &[u8]) -> Result<Option<(bool, u32, u32)>> {
        if let Some(pos) = self.dir_cache.iter().position(|e| e.cluster == dir_cluster) {
            let found = find_in_dir_data(&self.dir_cache[pos].data, target);
            return Ok(found);
        }
        let chain = self.collect_chain(dir_cluster, Some(DIR_READ_MAX_BYTES))?;
        let data = self.read_chain_data(&chain, DIR_READ_MAX_BYTES)?;
        let found = find_in_dir_data(&data, target);
        let bytes = data.len();
        if bytes <= DIR_CACHE_MAX_BYTES {
            self.evict_dir_cache(bytes);
            self.dir_cache.push(DirCacheEntry { cluster: dir_cluster, chain, data });
        }
        Ok(found)
    }

    fn read_named(&mut self, name: &[u8], limit: usize) -> Result<Option<Vec<u8>>> {
        let mut dirs = Vec::new();
        dirs.push(self.root_cluster);
        if let Some((true, boot_cluster, _)) = self.find_in_dir(self.root_cluster, b"boot")? {
            dirs.push(boot_cluster);
        }
        if let Some((true, brcm_cluster, _)) = self.find_in_dir(self.root_cluster, b"brcm")? {
            dirs.push(brcm_cluster);
        }
        for dir in dirs {
            if let Some((is_dir, cluster, size)) = self.find_in_dir(dir, name)? {
                if is_dir {
                    continue;
                }
                if size == 0 {
                    return Ok(Some(Vec::new()));
                }
                let mut data = self.read_chain(cluster, limit)?;
                if size as usize > data.len() {
                    return Err("boot: truncated file");
                }
                data.truncate(size as usize);
                return Ok(Some(data));
            }
        }
        Ok(None)
    }

    fn read_first(&mut self, names: &[&[u8]], limit: usize) -> Result<Option<Vec<u8>>> {
        for name in names {
            if let Some(data) = self.read_named(name, limit)? {
                return Ok(Some(data));
            }
        }
        Ok(None)
    }
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn find_in_dir_data(data: &[u8], target: &[u8]) -> Option<(bool, u32, u32)> {
    let mut lfn_chunks: Vec<[u16; 13]> = Vec::new();
    let mut pos = 0usize;
    while pos + 32 <= data.len() {
        let e = &data[pos..pos + 32];
        pos += 32;
        if e[0] == 0 {
            break;
        }
        if e[0] == 0xE5 {
            lfn_chunks.clear();
            continue;
        }
        let attr = e[11];
        if attr == 0x0F {
            let seq = usize::from(e[0] & 0x1F);
            if e[0] & 0x40 != 0 {
                lfn_chunks.clear();
                lfn_chunks.resize(seq, [0u16; 13]);
            }
            if seq >= 1 && seq <= lfn_chunks.len() {
                let mut chars = [0u16; 13];
                let mut ci = 0usize;
                for range in [1..11, 14..26, 28..32] {
                    for j in range.step_by(2) {
                        if ci < 13 {
                            chars[ci] = u16::from_le_bytes([e[j], e[j + 1]]);
                            ci += 1;
                        }
                    }
                }
                lfn_chunks[seq - 1] = chars;
            }
            continue;
        }
        if attr & 0x08 != 0 {
            lfn_chunks.clear();
            continue;
        }
        let mut lfn_name = Vec::new();
        if !lfn_chunks.is_empty() {
            'outer: for chunk in &lfn_chunks {
                for &c in chunk {
                    if c == 0 || c == 0xFFFF {
                        break 'outer;
                    }
                    lfn_name.push(if c < 128 { c as u8 } else { b'?' });
                }
            }
        }
        let mut short_name = Vec::new();
        let base = &e[0..8];
        let base_end = base.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
        if e[0] != 0 {
            short_name.extend_from_slice(&base[..base_end]);
        }
        let ext = &e[8..11];
        let ext_end = ext.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
        if ext_end > 0 {
            short_name.push(b'.');
            short_name.extend_from_slice(&ext[..ext_end]);
        }
        let is_dir = attr & 0x10 != 0;
        let cluster = (u32::from(le16_at(e, 20)) << 16) | u32::from(le16_at(e, 26));
        let size = le32_at(e, 28);
        let matches = |name: &[u8]| {
            name.len() == target.len()
                && name.iter().zip(target.iter()).all(|(a, b)| a.eq_ignore_ascii_case(b))
        };
        if matches(&lfn_name) || matches(&short_name) {
            return Some((is_dir, cluster, size));
        }
        lfn_chunks.clear();
    }
    None
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
struct LiveWifi {
    dev: Brcmf<WifiSdioBus<'static>>,
    tx_count: u32,
    rx_count: u32,
    rx_errors: u32,
}

// SAFETY: LiveWifi is exclusively accessed under the LIVE_WIFI Lock.
#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
unsafe impl Send for LiveWifi {}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
static LIVE_WIFI: Lock<Option<LiveWifi>> = Lock::new("raspi4b-wifi", None);

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
static WIFI_EMMC1_MMIO: IrqSpinLock<Option<&'static Emmc1Mmio32<'static>>> =
    IrqSpinLock::new("raspi4b-wifi-irq", LockRank::NetIrq, None);

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
static WIFI_IRQ_PENDING: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
static WIFI_CONNECTING: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

#[cfg(all(
    dev_exec,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
static WIFI_POLLER_PID: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
static WIFI_NONCE_SEQ: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(1);

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
#[allow(dead_code)]
fn wifi_nonce() -> [u8; 32] {
    let mut out = [0u8; 32];
    #[cfg(dev_exec)]
    {
        if rng_fill(&mut out) == 32 {
            return out;
        }
    }
    let mut x = WIFI_NONCE_SEQ
        .fetch_add(1, core::sync::atomic::Ordering::Relaxed)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ 0xA5A5_5A5A_1234_5678;
    for chunk in out.chunks_mut(8) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        chunk.copy_from_slice(&x.to_le_bytes());
    }
    out
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn deliver_wifi_rx(frames: &[Vec<u8>]) {
    for frame in frames {
        port::devether::rx_ingress_if(1, frame);
    }
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
#[derive(Clone, Copy, Default)]
struct WifiLinkSignal {
    lost: bool,
    change: Option<bool>,
    generation: u64,
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn collect_wifi_link_signal_locked(live: &mut LiveWifi) -> WifiLinkSignal {
    if WIFI_CONNECTING.load(core::sync::atomic::Ordering::Acquire) {
        return WifiLinkSignal::default();
    }
    WifiLinkSignal {
        lost: live.dev.take_link_lost(),
        change: live.dev.take_link_change(),
        generation: live.dev.association_generation(),
    }
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn apply_wifi_link_signal(signal: WifiLinkSignal) {
    if signal.lost {
        // WS-B hook: clears the published association (not while
        // Associating), advances link generation, notifies devip, and
        // preserves scan results.
        let handled = port::devether::on_wifi_link_lost_if(1);
        if !handled {
            port::devether::on_link_change_if(1, false);
        }
        println!(
            "raspi4b: wifi link lost (assoc_gen={} handled={handled})",
            signal.generation
        );
    } else if let Some(up) = signal.change {
        port::devether::on_link_change_if(1, up);
        println!("raspi4b: wifi link change up={up} (assoc_gen={})", signal.generation);
    }
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn wifi_wait_ms(ms: u64) {
    if port::kproc::sleep_ms(ms).is_err() {
        wait_us(ms.saturating_mul(1000));
    }
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn drain_wifi_rx_locked(live: &mut LiveWifi, frames: &mut Vec<Vec<u8>>) {
    while frames.len() < 64 {
        match live.dev.rx_next_frame() {
            Ok(Some(f)) => {
                live.rx_count = live.rx_count.wrapping_add(1);
                frames.push(f);
            }
            Ok(None) => break,
            Err(e) => {
                live.rx_errors = live.rx_errors.wrapping_add(1);
                if live.rx_errors <= 8 || live.rx_errors.is_power_of_two() {
                    println!("raspi4b: wifi rx err: {e}");
                }
                break;
            }
        }
    }
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn pump_wifi_rx() {
    let mut rx_frames = Vec::new();
    let signal = {
        let node = LockNode::new();
        let mut guard = LIVE_WIFI.lock(&node);
        let Some(live) = guard.as_mut() else { return };
        drain_wifi_rx_locked(live, &mut rx_frames);
        collect_wifi_link_signal_locked(live)
    };
    deliver_wifi_rx(&rx_frames);
    apply_wifi_link_signal(signal);
}

#[cfg(all(
    dev_exec,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
static WIFI_POLLER_STARTED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

#[cfg(all(
    dev_exec,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
const WIFI_POLL_INTERVAL_MS: u64 = 10;

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
pub fn wifi_irq() {
    let mut fired = false;
    {
        let node = LockNode::new();
        let guard = WIFI_EMMC1_MMIO.lock(&node);
        if let Some(mmio) = *guard {
            let host = Sdhci::new(mmio);
            if host.card_interrupt_pending() {
                // Mask level-sensitive CARD_INT until wifi_rx_poller drains RX.
                let _ = host.set_card_interrupt_enable(false);
                let _ = host.ack_card_interrupt();
                fired = true;
            }
        }
    }
    if fired {
        WIFI_IRQ_PENDING.store(true, core::sync::atomic::Ordering::Release);
        #[cfg(dev_exec)]
        {
            let pid = WIFI_POLLER_PID.load(core::sync::atomic::Ordering::Acquire);
            if pid != 0 {
                crate::proc::pipe_wake(&[pid]);
            }
        }
    }
}

#[cfg(all(
    dev_ether,
    not(all(
        dev_sd,
        any(test, feature = "drv-sdhci"),
        any(test, feature = "drv-brcmfmac"),
        any(test, feature = "drv-ap6256-bt-wpa")
    ))
))]
pub fn wifi_irq() {}

#[cfg(all(
    dev_exec,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn wifi_irq_rearm() {
    let node = LockNode::new();
    let guard = WIFI_EMMC1_MMIO.lock(&node);
    if let Some(mmio) = *guard {
        let _ = Sdhci::new(mmio).set_card_interrupt_enable(true);
    }
}

#[cfg(all(
    dev_exec,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn wifi_rx_poller() -> ! {
    if let Ok(pid) = port::kproc::current_pid() {
        WIFI_POLLER_PID.store(pid, core::sync::atomic::Ordering::Release);
    }
    loop {
        WIFI_IRQ_PENDING.store(false, core::sync::atomic::Ordering::Release);
        pump_wifi_rx();
        wifi_irq_rearm();
        if WIFI_IRQ_PENDING.swap(false, core::sync::atomic::Ordering::AcqRel) {
            continue;
        }
        if port::kproc::sleep_ms(WIFI_POLL_INTERVAL_MS).is_err() {
            wait_us(WIFI_POLL_INTERVAL_MS * 1000);
        }
    }
}

#[cfg(all(
    dev_exec,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn ensure_wifi_poller() {
    if WIFI_POLLER_STARTED.swap(true, core::sync::atomic::Ordering::AcqRel) {
        return;
    }
    if let Err(e) = port::kproc::kproc_create("wifi-rx", wifi_rx_poller) {
        WIFI_POLLER_STARTED.store(false, core::sync::atomic::Ordering::Release);
        println!("raspi4b: wifi rx poller unavailable ({e})");
    }
}

#[cfg(all(
    dev_ether,
    dev_sd,
    not(dev_exec),
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn ensure_wifi_poller() {}

#[cfg(all(
    dev_exec,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
pub fn start_wifi_poller() {
    let has_wifi = {
        let node = LockNode::new();
        LIVE_WIFI.lock(&node).is_some()
    };
    if has_wifi {
        ensure_wifi_poller();
    }
}

#[cfg(not(all(
    dev_exec,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
)))]
pub fn start_wifi_poller() {}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn wifi_tx_post(frame: &[u8]) -> Result<bool> {
    ensure_wifi_poller();
    let mut rx_frames = Vec::new();
    let (result, signal) = {
        let node = LockNode::new();
        let mut guard = LIVE_WIFI.lock(&node);
        let Some(live) = guard.as_mut() else {
            return Err("wifi: not initialized");
        };
        drain_wifi_rx_locked(live, &mut rx_frames);
        let signal = collect_wifi_link_signal_locked(live);
        let result = match live.dev.tx_frame(frame) {
            Ok(()) => {
                live.tx_count = live.tx_count.wrapping_add(1);
                Ok(true)
            }
            Err(e) => Err(e),
        };
        (result, signal)
    };
    deliver_wifi_rx(&rx_frames);
    apply_wifi_link_signal(signal);
    result
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn wifi_ifstats() -> [(u16, u16, u16, u32, u32); 2] {
    let node = LockNode::new();
    let guard = LIVE_WIFI.lock(&node);
    match guard.as_ref() {
        Some(live) => [(0, 0, 0, live.rx_count, 0), (0, 0, 0, live.tx_count, 0)],
        None => [(0, 0, 0, 0, 0); 2],
    }
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn wifi_scan() -> Result<Vec<WifiScanEntry>> {
    ensure_wifi_poller();
    {
        let node = LockNode::new();
        let mut guard = LIVE_WIFI.lock(&node);
        let Some(live) = guard.as_mut() else {
            return Err("wifi: not initialized");
        };
        if let Err(e) = live.dev.start_scan() {
            println!("raspi4b: wifi scan start err: {e}");
            return Err(e);
        }
    }
    let mut done = false;
    for attempt in 0..5000u32 {
        let mut step_frames = Vec::new();
        let (complete, signal) = {
            let node = LockNode::new();
            let mut guard = LIVE_WIFI.lock(&node);
            let Some(live) = guard.as_mut() else {
                return Err("wifi: not initialized");
            };
            drain_wifi_rx_locked(live, &mut step_frames);
            let signal = collect_wifi_link_signal_locked(live);
            (live.dev.scan_complete(), signal)
        };
        deliver_wifi_rx(&step_frames);
        apply_wifi_link_signal(signal);
        if complete {
            done = true;
            break;
        }
        if attempt + 1 < 5000 {
            wifi_wait_ms(1);
        }
    }
    let mut rx_frames = Vec::new();
    let result = {
        let node = LockNode::new();
        let mut guard = LIVE_WIFI.lock(&node);
        let Some(live) = guard.as_mut() else {
            return Err("wifi: not initialized");
        };
        let res = if done {
            Ok(live.dev.scan_results().to_vec())
        } else {
            Err("brcmf: scan timeout")
        };
        drain_wifi_rx_locked(live, &mut rx_frames);
        res
    };
    deliver_wifi_rx(&rx_frames);
    match &result {
        Ok(list) => println!("raspi4b: wifi scan ok ({} networks)", list.len()),
        Err(e) => println!("raspi4b: wifi scan err: {e}"),
    }
    result
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
const WIFI_CONNECT_TIMEOUT_MS: u32 = 10_000;

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn wifi_link_info_locked(live: &mut LiveWifi, essid: &[u8]) -> Result<WifiLinkInfo> {
    let mut info = live.dev.link_info().ok_or("wifi: no link info")?;
    if info.bssid == [0u8; 6]
        && let Ok(st) = live.dev.query_status()
    {
        if st.bssid != [0u8; 6] {
            info.bssid = st.bssid;
        }
        info.rssi = st.rssi;
        if st.channel != 0 {
            info.channel = st.channel;
        }
    }
    if info.bssid == [0u8; 6]
        && let Some(e) = live.dev.scan_results().iter().find(|e| e.essid == essid)
    {
        info = WifiLinkInfo {
            bssid: e.bssid,
            rssi: e.rssi,
            channel: e.channel,
        };
    }
    Ok(info)
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn wifi_connect(
    essid: &[u8],
    security: WifiSecurity,
    psk: Option<&[u8]>,
) -> Result<WifiLinkInfo> {
    ensure_wifi_poller();
    WIFI_CONNECTING.store(true, core::sync::atomic::Ordering::Release);
    let result = (|| -> Result<WifiLinkInfo> {
        {
            let node = LockNode::new();
            let mut guard = LIVE_WIFI.lock(&node);
            let Some(live) = guard.as_mut() else {
                return Err("wifi: not initialized");
            };
            match security {
                WifiSecurity::Open => live.dev.connect_open(essid)?,
                WifiSecurity::Wpa2 | WifiSecurity::Wpa3 => {
                    let psk = psk.ok_or("wifi: psk required")?;
                    live.dev.connect_wpa2_psk_fwsup(essid, psk)?;
                }
            }
        }
        let mut connected = false;
        let mut rx_errors_logged = 0u32;
        for attempt in 0..WIFI_CONNECT_TIMEOUT_MS {
            enum WaitOutcome {
                Pending,
                Connected,
                Failed(&'static str),
            }
            let mut step_frames = Vec::new();
            let outcome = {
                let node = LockNode::new();
                let mut guard = LIVE_WIFI.lock(&node);
                let Some(live) = guard.as_mut() else {
                    return Err("wifi: not initialized");
                };
                for _ in 0..64 {
                    match live.dev.rx_next_frame() {
                        Ok(Some(f)) => {
                            live.rx_count = live.rx_count.wrapping_add(1);
                            step_frames.push(f);
                        }
                        Ok(None) => break,
                        Err(e) => {
                            if rx_errors_logged < 8 {
                                println!("raspi4b: wifi connect rx err: {e}");
                                rx_errors_logged += 1;
                            }
                            break;
                        }
                    }
                }
                while let Some((ev, st, reason, flags)) = live.dev.take_last_event() {
                    println!(
                        "raspi4b: wifi ev type={ev} status={st} reason={reason} flags=0x{flags:x}"
                    );
                }
                let lost = live.dev.take_link_lost();
                let _ = live.dev.take_link_change();
                if let Some(err) = live.dev.assoc_error() {
                    if let Err(e) = live.dev.disconnect() {
                        println!("raspi4b: wifi connect cleanup err: {e}");
                    }
                    WaitOutcome::Failed(err)
                } else if lost {
                    if let Err(e) = live.dev.disconnect() {
                        println!("raspi4b: wifi connect cleanup err: {e}");
                    }
                    WaitOutcome::Failed("wifi: link lost during association")
                } else if live.dev.is_connected() && live.dev.link_up() {
                    WaitOutcome::Connected
                } else {
                    WaitOutcome::Pending
                }
            };
            deliver_wifi_rx(&step_frames);
            match outcome {
                WaitOutcome::Connected => {
                    connected = true;
                    break;
                }
                WaitOutcome::Failed(err) => {
                    println!("raspi4b: wifi connect failed: {err}");
                    return Err(err);
                }
                WaitOutcome::Pending => {}
            }
            if attempt + 1 < WIFI_CONNECT_TIMEOUT_MS {
                wifi_wait_ms(1);
            }
        }
        if !connected {
            {
                let node = LockNode::new();
                let mut guard = LIVE_WIFI.lock(&node);
                if let Some(live) = guard.as_mut()
                    && let Err(e) = live.dev.disconnect()
                {
                    println!("raspi4b: wifi connect cleanup err: {e}");
                }
            }
            println!("raspi4b: wifi connect timeout after {WIFI_CONNECT_TIMEOUT_MS} ms");
            return Err("wifi: association timeout");
        }
        let info = {
            let node = LockNode::new();
            let mut guard = LIVE_WIFI.lock(&node);
            let Some(live) = guard.as_mut() else {
                return Err("wifi: not initialized");
            };
            match wifi_link_info_locked(live, essid) {
                Ok(info) => info,
                Err(e) => {
                    println!("raspi4b: wifi connect link info err: {e}");
                    let _ = live.dev.disconnect();
                    return Err(e);
                }
            }
        };
        println!(
            "raspi4b: wifi connected bssid={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} ch={} rssi={}",
            info.bssid[0],
            info.bssid[1],
            info.bssid[2],
            info.bssid[3],
            info.bssid[4],
            info.bssid[5],
            info.channel,
            info.rssi,
        );
        Ok(info)
    })();
    if let Err(e) = &result
        && *e != "wifi: association timeout"
    {
        println!("raspi4b: wifi connect err: {e}");
    }
    WIFI_CONNECTING.store(false, core::sync::atomic::Ordering::Release);
    result
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn wifi_disconnect() -> Result<()> {
    ensure_wifi_poller();
    let node = LockNode::new();
    let mut guard = LIVE_WIFI.lock(&node);
    let Some(live) = guard.as_mut() else {
        return Err("wifi: not initialized");
    };
    let res = live.dev.disconnect();
    if let Err(e) = &res {
        println!("raspi4b: wifi disconnect err: {e}");
    }
    res
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa"),
    any(test, feature = "drv-bcm2711-aux")
))]
fn wifi_gpio_pinmux() -> Result<()> {
    use drivers::bcm2711_aux::{BCM2711_GPIO_BASE, Gpio, PinFn, PinPull};
    let block = map_block("bcm2711-gpio-wifi", BCM2711_GPIO_BASE as u64, 0x1000)?;
    let gpio = Gpio::new(RegBlockMmio::new(&block));
    gpio.set_pull(34, PinPull::None)?;
    for pin in 35..=39 {
        gpio.set_pull(pin, PinPull::PullUp)?;
    }
    for pin in 34..=39 {
        gpio.set_fn(pin, PinFn::ALT3)?;
    }
    Ok(())
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa"),
    not(any(test, feature = "drv-bcm2711-aux"))
))]
fn wifi_gpio_pinmux() -> Result<()> {
    Err("bcm2711 gpio driver unavailable")
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa"),
    any(test, feature = "drv-bcm2711-aux")
))]
fn wifi_power_reset() -> Result<()> {
    use drivers::bcm2711_aux::{
        MBOX_RESPONSE_BIT, build_set_gpio_config_request, build_set_gpio_state_request,
    };
    const WL_ON_EXPGPIO: u32 = 128 + 1;
    // Always complete both 0 -> 1 transitions so WL_ON is never left powered off.
    let mut cfg_ok = true;
    for state in [0u32, 1] {
        let mut words = [0u32; 12];
        let bytes = build_set_gpio_config_request(&mut words, WL_ON_EXPGPIO, 1, 0, 0, 0, state)?;
        let len = bytes / 4;
        if mailbox::raw_property_call(&mut words[..len]).is_err()
            || words[1] & MBOX_RESPONSE_BIT == 0
            || words[5] != 0
        {
            cfg_ok = false;
        }
        wifi_wait_ms(if state == 0 { 20 } else { 200 });
    }
    if cfg_ok {
        return Ok(());
    }
    let mut state_ok = true;
    for state in [0u32, 1] {
        let mut words = [0u32; 8];
        let bytes = build_set_gpio_state_request(&mut words, WL_ON_EXPGPIO, state)?;
        let len = bytes / 4;
        mailbox::raw_property_call(&mut words[..len])?;
        if words[1] & MBOX_RESPONSE_BIT == 0 || words[5] != 0 {
            state_ok = false;
            println!(
                "raspi4b: wifi gpio mbox state={state} resp=[{:#x},{:#x},{:#x},{:#x},{:#x}]",
                words[1], words[2], words[4], words[5], words[6]
            );
        }
        wifi_wait_ms(if state == 0 { 20 } else { 200 });
    }
    if state_ok { Ok(()) } else { Err("bcm2711 mbox: wl_on gpio failed") }
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa"),
    not(any(test, feature = "drv-bcm2711-aux"))
))]
fn wifi_power_reset() -> Result<()> {
    Err("bcm2711 mailbox driver unavailable")
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn load_wifi_blob<S: SectorSource>(fat: &mut Fat32<S>, names: &[&[u8]]) -> Option<Vec<u8>> {
    let label = names
        .first()
        .and_then(|name| core::str::from_utf8(name).ok())
        .unwrap_or("?");
    match fat.read_first(names, 8 * 1024 * 1024) {
        Ok(Some(data)) => Some(data),
        Ok(None) => {
            println!("raspi4b: wifi firmware {label} missing on boot media — ethernet only");
            None
        }
        Err(e) => {
            println!("raspi4b: wifi firmware {label} read failed: {e} — ethernet only");
            None
        }
    }
}

#[cfg(all(
    dev_exec,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
static WIFI_INIT_BASE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(all(
    dev_exec,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
static WIFI_INIT_LEN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(all(
    dev_exec,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
static WIFI_INIT_STARTED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

#[cfg(all(
    dev_exec,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn wifi_init_worker() -> ! {
    let base = WIFI_INIT_BASE.load(core::sync::atomic::Ordering::Acquire);
    let len = WIFI_INIT_LEN.load(core::sync::atomic::Ordering::Acquire) as usize;
    init_wifi_at(base, len);
    loop {
        if port::kproc::sleep_ms(60_000).is_err() {
            wait_us(60_000_000);
        }
    }
}

#[cfg(all(
    dev_exec,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
pub fn start_wifi_kproc() {
    if WIFI_INIT_STARTED.swap(true, core::sync::atomic::Ordering::AcqRel) {
        return;
    }
    if WIFI_INIT_BASE.load(core::sync::atomic::Ordering::Acquire) == 0 {
        WIFI_INIT_STARTED.store(false, core::sync::atomic::Ordering::Release);
        return;
    }
    if let Err(e) = port::kproc::kproc_create("wifi-init", wifi_init_worker) {
        WIFI_INIT_STARTED.store(false, core::sync::atomic::Ordering::Release);
        println!("raspi4b: wifi init worker unavailable ({e}) — ethernet only");
    }
}

#[cfg(not(all(
    dev_exec,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
)))]
pub fn start_wifi_kproc() {}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn init_wifi(dt: &DeviceTree) {
    let (base, len) = find_reg(dt, &["brcm,bcm2835-sdhci"], (EMMC1_FALLBACK_BASE, 0x100));
    #[cfg(dev_exec)]
    {
        WIFI_INIT_BASE.store(base, core::sync::atomic::Ordering::Release);
        WIFI_INIT_LEN.store(len as u64, core::sync::atomic::Ordering::Release);
    }
    #[cfg(not(dev_exec))]
    init_wifi_at(base, len);
}

#[cfg(all(
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
fn init_wifi_at(base: u64, len: usize) {
    let mut fat = match Fat32::open(SdSectorSource) {
        Ok(f) => f,
        Err(e) => {
            println!("raspi4b: wifi boot media unavailable ({e}) — ethernet only");
            return;
        }
    };
    let fw = match load_wifi_blob(&mut fat, &[b"brcmfmac43455-sdio.bin"]) {
        Some(v) => v,
        None => return,
    };
    let nvram = match load_wifi_blob(
        &mut fat,
        &[
            b"brcmfmac43455-sdio.txt",
            b"brcmfmac43455-sdio.raspberrypi,4-model-b.txt",
        ],
    ) {
        Some(v) => v,
        None => return,
    };
    let clm = match load_wifi_blob(&mut fat, &[b"brcmfmac43455-sdio.clm_blob"]) {
        Some(v) => v,
        None => return,
    };
    if let Err(e) = wifi_gpio_pinmux() {
        println!("raspi4b: wifi gpio pinmux failed: {e} — ethernet only");
        return;
    }
    if let Err(e) = wifi_power_reset() {
        println!("raspi4b: wifi power reset warn: {e} — probing emmc1 anyway");
    }

    let Ok(block) = map_block("emmc1-wifi", base, len.max(0x100)) else {
        println!("raspi4b: wifi emmc1 map failed — ethernet only");
        return;
    };
    let leaked_block: &'static RegBlock = Box::leak(Box::new(block));
    let mmio: &'static Emmc1Mmio32<'static> =
        Box::leak(Box::new(Emmc1Mmio32::new(leaked_block)));
    let mut host = Sdhci::new(mmio);
    host.set_poll_limit(200_000);
    let cap_clk = host.capabilities().base_clock_hz;
    // BCM2835 legacy EMMC1 often reports CAP0=0; query VideoCore GET_CLOCK_RATE (EMMC=1).
    let base_clk = if cap_clk != 0 {
        cap_clk
    } else {
        let mut msg = [8u32 * 4, 0, 0x0003_0002, 8, 0, 1, 0, 0];
        if mailbox::raw_property_call(&mut msg).is_ok() && msg[6] != 0 {
            msg[6]
        } else {
            250_000_000
        }
    };
    let init_div = sdhci_clock_divider(base_clk, 400_000, 312);
    let fast_div = sdhci_clock_divider(base_clk, 25_000_000, 5);
    let slow_div = sdhci_clock_divider(base_clk, 12_500_000, 10);
    if host.reset_all().is_err()
        || host.set_bus_power(BusVoltage::V3_3).is_err()
        || host.set_clock_divider(init_div).is_err()
    {
        println!("raspi4b: wifi emmc1 host init failed — ethernet only");
        return;
    }
    wifi_wait_ms(10);
    if host.go_idle_state().is_err() {
        let _ = host.reset_cmd();
    }
    // SDIO §3.2: initial CMD5(arg=0) queries card OCR window before powering I/O.
    if host.send_command(Command::new(5, 0, ResponseType::R4)).is_err() {
        let _ = host.reset_cmd();
    }
    let mut ready = false;
    let mut failures = 0u32;
    let mut last_err: Option<&'static str> = None;
    let mut last_ocr = 0u32;
    for _ in 0..100 {
        match host.sdio_send_op_cond(false) {
            Ok(ocr) => {
                failures = 0;
                last_ocr = ocr;
                if ocr & drivers::sdhci::OCR_BUSY != 0 {
                    ready = true;
                    break;
                }
            }
            Err(e) => {
                let _ = host.reset_cmd();
                last_err = Some(e);
                failures += 1;
                if failures >= 16 {
                    break;
                }
            }
        }
        wifi_wait_ms(5);
    }
    if !ready {
        let sts = drivers::sdhci::SdhciRegs::read32(mmio, drivers::sdhci::REG_PRESENT_STATE);
        let ctl1 = drivers::sdhci::SdhciRegs::read32(mmio, drivers::sdhci::REG_CLOCK_CONTROL);
        println!(
            "raspi4b: wifi sdio card not ready (base={base:#x} clk={base_clk} div={init_div} sts={sts:#x} ctl1={ctl1:#x} ocr={last_ocr:#x} err={last_err:?}) — ethernet only"
        );
        return;
    }
    let Ok(resp) = host.send_command(Command::new(3, 0, ResponseType::R6)) else {
        println!("raspi4b: wifi sdio RCA failed — ethernet only");
        return;
    };
    let rca = (resp.word0() >> 16) as u16;
    if host.select_card(rca).is_err() {
        println!("raspi4b: wifi sdio select card failed — ethernet only");
        return;
    }
    let _ = host.set_bus_width(BusWidth::Bits1);
    let mut run_div = fast_div;
    if host.set_clock_divider(fast_div).is_err() {
        run_div = slow_div;
        if host.set_clock_divider(slow_div).is_err() {
            println!("raspi4b: wifi sdio clock switch failed — ethernet only");
            return;
        }
    }
    let mut dev = Brcmf::with_config(
        WifiSdioBus::new(mmio),
        BrcmfConfig {
            poll_limit: 2000,
            poll_delay_us: 1000,
            ctrl_poll_limit: 512,
            ..BrcmfConfig::default()
        },
    );
    let boot_res: Result<()> = (|| {
        dev.init_sdio().map_err(|e| {
            println!("raspi4b: wifi step=init_sdio err={e}");
            e
        })?;
        let chip = dev.probe_chip().map_err(|e| {
            let sts = drivers::sdhci::SdhciRegs::read32(mmio, drivers::sdhci::REG_PRESENT_STATE);
            let irq = drivers::sdhci::SdhciRegs::read32(mmio, drivers::sdhci::REG_NORMAL_INT_STAT);
            let ctl0 = drivers::sdhci::SdhciRegs::read32(mmio, drivers::sdhci::REG_HOST_CONTROL1);
            let ctl1 = drivers::sdhci::SdhciRegs::read32(mmio, drivers::sdhci::REG_CLOCK_CONTROL);
            let blks = drivers::sdhci::SdhciRegs::read32(mmio, drivers::sdhci::REG_BLOCK_SIZE);
            let r5 = drivers::sdhci::SdhciRegs::read32(mmio, drivers::sdhci::REG_RESPONSE0);
            println!(
                "raspi4b: wifi step=probe_chip err={e} clk={base_clk} div={run_div} r5={r5:#x} sts={sts:#x} irq={irq:#x} ctl0={ctl0:#x} ctl1={ctl1:#x} blks={blks:#x}"
            );
            e
        })?;
        let wrap = dev.cr4_wrap_base();
        println!("raspi4b: wifi chip={chip:#x} cr4_wrap={wrap:#x} fw={} nvram={}", fw.len(), nvram.len());
        dev.halt_cr4().map_err(|e| {
            println!("raspi4b: wifi step=halt_cr4 err={e}");
            e
        })?;
        let rstvec = dev.upload_firmware(&fw, &nvram).map_err(|e| {
            println!("raspi4b: wifi step=upload_firmware err={e}");
            e
        })?;
        dev.release_cr4(rstvec).map_err(|e| {
            println!("raspi4b: wifi step=release_cr4 err={e} rstvec={rstvec:#x}");
            e
        })?;
        let ht = dev.enable_ht_clock();
        dev.wait_f2_ready().map_err(|e| {
            let ioex = dev.bus().host().sdio_read_byte(0, drivers::brcmfmac::CCCR_IOEX).unwrap_or(0);
            let iorx = dev.bus().host().sdio_read_byte(0, drivers::brcmfmac::CCCR_IORX).unwrap_or(0);
            let clk = dev.bus().host().sdio_read_byte(1, drivers::brcmfmac::SBSDIO_FUNC1_CHIPCLKCSR).unwrap_or(0);
            println!(
                "raspi4b: wifi step=wait_f2_ready err={e} rstvec={rstvec:#x} ht={ht:?} ioex={ioex:#x} iorx={iorx:#x} clkcsr={clk:#x}"
            );
            e
        })?;
        Ok(())
    })();
    if let Err(e) = boot_res {
        println!("raspi4b: wifi firmware boot failed: {e} — ethernet only");
        return;
    }
    let mac = match dev.get_mac() {
        Ok(mac) => mac,
        Err(e) => {
            println!("raspi4b: wifi mac query failed: {e} — ethernet only");
            return;
        }
    };
    if let Err(e) = dev.bring_up(&clm) {
        println!("raspi4b: wifi bring_up warn: {e}");
    }
    let _ = dev.enable_sdio_irq();
    {
        let node = LockNode::new();
        *LIVE_WIFI.lock(&node) = Some(LiveWifi {
            dev,
            tx_count: 0,
            rx_count: 0,
            rx_errors: 0,
        });
    }
    let ops = WifiDriverOps {
        mac,
        tx_post: wifi_tx_post,
        ifstats: wifi_ifstats,
        scan: wifi_scan,
        connect: wifi_connect,
        disconnect: wifi_disconnect,
    };
    match port::devether::publish_wireless(1, ops) {
        Ok(()) => {
            {
                let node = LockNode::new();
                *WIFI_EMMC1_MMIO.lock(&node) = Some(mmio);
            }
            let _ = Sdhci::new(mmio).set_card_interrupt_enable(true);
            gic::enable(EMMC1_WIFI_IRQ, 0xA0);
            ensure_wifi_poller();
            let width = if drivers::sdhci::SdhciRegs::read8(
                mmio,
                drivers::sdhci::REG_HOST_CONTROL1,
            ) & drivers::sdhci::HOST_CONTROL1_4BIT
                != 0
            {
                4
            } else {
                1
            };
            println!(
                "raspi4b: wifi ether1 @ {base:#x} irq={EMMC1_WIFI_IRQ} width={width} div={run_div} mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} fw={} nvram={} clm={}",
                mac[0], mac[1], mac[2], mac[3], mac[4], mac[5], fw.len(), nvram.len(), clm.len()
            );
        }
        Err(e) => {
            println!("raspi4b: wifi publish failed: {e} — ethernet only");
            let node = LockNode::new();
            *LIVE_WIFI.lock(&node) = None;
        }
    }
}

// ---------------------------------------------------------------------------
// BCM2711 PCIe + VL805 xHCI USB 3.0/2.0 + HID (Logitech K400+ / Unifying)
// ---------------------------------------------------------------------------

#[cfg(any(test, feature = "drv-usb-hid"))]
struct LiveUsbHid {
    host: XhciHidHost<'static, RegBlockMmio<'static>, PiDma>,
    /// Reused sample buffer; polling runs from the 1 ms timer tick and must
    /// not allocate on the heap for every mouse report.
    mouse_buf: Vec<MouseSample>,
}

// SAFETY: LiveUsbHid is exclusively accessed under LIVE_USB_HID IrqSpinLock.
#[cfg(any(test, feature = "drv-usb-hid"))]
unsafe impl Send for LiveUsbHid {}

#[cfg(any(test, feature = "drv-usb-hid"))]
static LIVE_USB_HID: IrqSpinLock<Option<LiveUsbHid>> =
    IrqSpinLock::new("raspi4b-usb-hid", LockRank::NetIrq, None);

#[cfg(any(test, feature = "drv-usb-hid"))]
static USB_HOTPLUG_PENDING: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

#[cfg(all(dev_exec, any(test, feature = "drv-usb-hid")))]
static USB_HOTPLUG_PID: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

#[cfg(all(dev_exec, any(test, feature = "drv-usb-hid")))]
static USB_HOTPLUG_STARTED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

#[cfg(all(dev_exec, any(test, feature = "drv-usb-hid")))]
fn usb_hotplug_worker() -> ! {
    if let Ok(pid) = port::kproc::current_pid() {
        USB_HOTPLUG_PID.store(pid, core::sync::atomic::Ordering::Release);
    }
    loop {
        if USB_HOTPLUG_PENDING.swap(false, core::sync::atomic::Ordering::AcqRel) {
            let taken = {
                let node = LockNode::new();
                LIVE_USB_HID.lock(&node).take()
            };
            if let Some(mut live) = taken {
                let (added, removed) = live.host.service_hotplug();
                let total = live.host.active_endpoint_count();
                let more = live.host.hotplug_pending();
                {
                    let node = LockNode::new();
                    *LIVE_USB_HID.lock(&node) = Some(live);
                }
                if added > 0 || removed > 0 {
                    println!(
                        "raspi4b: usb-hid hotplug +{added} -{removed} (active endpoints={total})"
                    );
                }
                if more {
                    USB_HOTPLUG_PENDING.store(true, core::sync::atomic::Ordering::Release);
                    continue;
                }
            }
        }
        if port::kproc::sleep_ms(200).is_err() {
            wait_us(200_000);
        }
    }
}

#[cfg(all(dev_exec, any(test, feature = "drv-usb-hid")))]
pub fn start_usb_hotplug_kproc() {
    let has_usb = {
        let node = LockNode::new();
        LIVE_USB_HID.lock(&node).is_some()
    };
    if !has_usb || USB_HOTPLUG_STARTED.swap(true, core::sync::atomic::Ordering::AcqRel) {
        return;
    }
    if let Err(e) = port::kproc::kproc_create("usb-hotplug", usb_hotplug_worker) {
        USB_HOTPLUG_STARTED.store(false, core::sync::atomic::Ordering::Release);
        println!("raspi4b: usb hotplug worker unavailable ({e})");
    }
}

#[cfg(not(all(dev_exec, any(test, feature = "drv-usb-hid"))))]
pub fn start_usb_hotplug_kproc() {}

#[cfg(any(test, feature = "drv-usb-hid"))]
pub fn poll_usb_hid() {
    let mut live = {
        let node = LockNode::new();
        LIVE_USB_HID.lock(&node).take()
    };
    let Some(mut live) = live.take() else { return };
    let mut mouse_samples = core::mem::take(&mut live.mouse_buf);
    mouse_samples.clear();
    let (w, h) = port::devdraw::live_screen_size();
    live.host.set_screen(w, h);
    live.host.poll(&mut mouse_samples);
    let hotplug = live.host.hotplug_pending();
    for &s in &mouse_samples {
        port::devdraw::push_mouse(s.x, s.y, s.buttons, s.mods);
    }
    mouse_samples.clear();
    live.mouse_buf = mouse_samples;
    {
        let node = LockNode::new();
        *LIVE_USB_HID.lock(&node) = Some(live);
    }
    if hotplug {
        USB_HOTPLUG_PENDING.store(true, core::sync::atomic::Ordering::Release);
        #[cfg(dev_exec)]
        {
            let pid = USB_HOTPLUG_PID.load(core::sync::atomic::Ordering::Acquire);
            if pid != 0 {
                crate::proc::pipe_wake(&[pid]);
            }
        }
    }
}

#[cfg(not(any(test, feature = "drv-usb-hid")))]
pub fn poll_usb_hid() {}

#[cfg(all(dev_exec, any(test, feature = "drv-usb-hid")))]
pub fn usb_kbd_read(out: &mut [u8]) -> usize {
    poll_usb_hid();
    let node = LockNode::new();
    let mut guard = LIVE_USB_HID.lock(&node);
    guard.as_mut().map_or(0, |live| live.host.pop_kbd_bytes(out))
}

#[cfg(all(dev_exec, not(any(test, feature = "drv-usb-hid"))))]
pub fn usb_kbd_read(_out: &mut [u8]) -> usize {
    0
}

#[cfg(all(dev_exec, any(test, feature = "drv-usb-hid")))]
pub fn usb_kbd_pending() -> bool {
    let node = LockNode::new();
    let guard = LIVE_USB_HID.lock(&node);
    guard.as_ref().is_some_and(|live| live.host.kbd_pending())
}

#[cfg(all(dev_exec, not(any(test, feature = "drv-usb-hid"))))]
pub fn usb_kbd_pending() -> bool {
    false
}

#[cfg(any(
    test,
    all(
        feature = "drv-bcm2711-pcie",
        feature = "drv-bcm2711-aux",
        feature = "drv-xhci",
        feature = "drv-usb-hid"
    )
))]
fn init_pcie_xhci_at(base: u64, len: usize) {
    let Ok(block) = map_block("bcm2711-pcie", base, len) else {
        println!("raspi4b: pcie map failed");
        return;
    };
    let mmio = RegBlockMmio::new(&block);
    let rc = drivers::bcm2711_pcie::Bcm2711Pcie::new(&mmio);
    rc.assert_reset();
    wait_us(1_000);
    rc.deassert_bridge_reset();
    wait_us(1_000);
    rc.configure_misc();
    if let Err(e) = rc.program_inbound_dma().and_then(|_| rc.program_outbound_mem()) {
        println!("raspi4b: pcie window setup failed ({e})");
        return;
    }
    rc.set_clkreq_debug(true);
    rc.deassert_perst();
    let mut linked = false;
    for _ in 0..250 {
        if rc.link_up() {
            linked = true;
            break;
        }
        wait_us(1_000);
    }
    if !linked {
        println!("raspi4b: pcie init skipped (link-up timeout)");
        return;
    }
    match rc.bring_up_vl805() {
        Ok(vl) => {
            // Notify VideoCore to load VL805 firmware on PCIe bus 1, dev 0, func 0,
            // then re-enable BAR0 + BME/MSE because the firmware reset clears them.
            let mut mbox_buf = [7 * 4, 0, 0x0003_0058, 4, 4, 0x0010_0000, 0];
            let _ = mailbox::raw_property_call(&mut mbox_buf);
            wait_us(50_000);
            let _ = rc.bring_up_vl805();
            if let Ok(xblock) = map_block("vl805-xhci", OUTBOUND_CPU_BASE, 0x4000) {
                let leaked_block: &'static RegBlock = Box::leak(Box::new(xblock));
                let xmmio: &'static RegBlockMmio<'static> =
                    Box::leak(Box::new(RegBlockMmio::new(leaked_block)));
                let caps = drivers::xhci::Caps::probe(xmmio);
                println!(
                    "raspi4b: pcie vl805 {:04x}:{:04x} xhci v{:#x} cap={:#x} slots={} ports={} scratch={}",
                    vl.vendor_id, vl.device_id, caps.hci_version, caps.caplength, caps.max_slots, caps.max_ports, caps.max_scratchpad_bufs
                );
                if caps.caplength < 0x10
                    || (caps.caplength & 3) != 0
                    || caps.hci_version == 0
                    || caps.hci_version == 0xFFFF
                    || caps.hci_version == 0xDEAD
                {
                    println!("raspi4b: xhci BAR0 invalid — skipping USB HID");
                    return;
                }
                let xdma: &'static mut PiDma = Box::leak(Box::new(PiDma::new()));
                match XhciHidHost::init(xmmio, xdma) {
                    Ok(mut host) => {
                        host.set_delay_us(|us| wait_us(u64::from(us)));
                        wait_us(150_000);
                        let hid_eps = host.enumerate_hid_devices();
                        let st = host.enum_stats();
                        println!(
                            "raspi4b: usb-hid active endpoints={hid_eps} (root={} hubs={} devs={} cc={} err={:?})",
                            st.root_connected, st.hubs_found, st.devices_probed, st.last_cc, st.last_err
                        );
                        let node = LockNode::new();
                        *LIVE_USB_HID.lock(&node) = Some(LiveUsbHid {
                            host,
                            mouse_buf: Vec::with_capacity(32),
                        });
                        port::devdraw::set_mouse_poll_hook(poll_usb_hid);
                    }
                    Err(e) => {
                    let usbsts = drivers::xhci::XhciRegs::read32(xmmio, caps.usbsts_off());
                    let usbcmd = drivers::xhci::XhciRegs::read32(xmmio, caps.usbcmd_off());
                    println!("raspi4b: xhci hid init skipped ({e}; cmd={usbcmd:#x} sts={usbsts:#x})");
                }
                }
            }
        }
        Err(e) => println!("raspi4b: pcie vl805 probe skipped ({e})"),
    }
}

#[allow(dead_code)]
struct BoardCtx {
    pcie_base: u64,
    pcie_len: usize,
}

const VL805_DEVICE: PciDevice = PciDevice {
    vendor: 0x1106,
    device: 0x3483,
    class: 0x0c,
    subclass: 0x03,
    prog_if: 0x30,
};

fn chosen_bootargs<'a>(dt: &'a DeviceTree<'_>) -> &'a str {
    let Some(chosen) = dt.find_by_path("/chosen") else { return "" };
    let Some(prop) = dt.property(&chosen, "bootargs") else { return "" };
    let Some(raw) = dt.property_value_bytes(&prop) else { return "" };
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    core::str::from_utf8(&raw[..end]).unwrap_or("")
}

#[cfg(any(test, feature = "drv-bcm2711-aux"))]
fn probe_rng(_ctx: &mut BoardCtx, dt: &DeviceTree<'_>, _node: usize) -> Result<()> {
    init_rng(dt);
    Ok(())
}

#[cfg(all(dev_ether, any(test, feature = "drv-bcm-genet")))]
fn probe_genet(_ctx: &mut BoardCtx, dt: &DeviceTree<'_>, _node: usize) -> Result<()> {
    init_genet(dt);
    Ok(())
}

#[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
fn probe_emmc2(_ctx: &mut BoardCtx, dt: &DeviceTree<'_>, _node: usize) -> Result<()> {
    init_emmc2(dt);
    Ok(())
}

#[cfg(any(
    test,
    all(
        feature = "drv-bcm2711-pcie",
        feature = "drv-bcm2711-aux",
        feature = "drv-xhci",
        feature = "drv-usb-hid"
    )
))]
fn probe_pcie_reg(ctx: &mut BoardCtx, dt: &DeviceTree<'_>, node: usize) -> Result<()> {
    if let Some(n) = dt.nodes().nth(node)
        && let Some(reg) = dt.property_translated_reg_iter(n).next().and_then(|r| r.regblock())
    {
        let range = PhysRange::from(&reg);
        ctx.pcie_base = range.start().addr();
        ctx.pcie_len = (range.size() as usize).max(4096);
    }
    Ok(())
}

const FDT_DRIVERS: &[FdtDriver<BoardCtx>] = &[
    #[cfg(any(
        test,
        all(
            feature = "drv-bcm2711-pcie",
            feature = "drv-bcm2711-aux",
            feature = "drv-xhci",
            feature = "drv-usb-hid"
        )
    ))]
    FdtDriver {
        name: "bcm2711_pcie",
        compatibles: &["brcm,bcm2711-pcie"],
        priority: ProbePriority::BusController,
        probe: probe_pcie_reg,
    },
    #[cfg(any(test, feature = "drv-bcm2711-aux"))]
    FdtDriver {
        name: "rng200",
        compatibles: &["brcm,bcm2711-rng200"],
        priority: ProbePriority::Device,
        probe: probe_rng,
    },
    #[cfg(all(dev_ether, any(test, feature = "drv-bcm-genet")))]
    FdtDriver {
        name: "bcm_genet",
        compatibles: &["brcm,bcm2711-genet-v5", "brcm,genet-v5"],
        priority: ProbePriority::Device,
        probe: probe_genet,
    },
    #[cfg(all(dev_sd, any(test, feature = "drv-sdhci")))]
    FdtDriver {
        name: "sdhci",
        compatibles: &["brcm,bcm2711-emmc2"],
        priority: ProbePriority::Device,
        probe: probe_emmc2,
    },
];

#[cfg(any(
    test,
    all(
        feature = "drv-bcm2711-pcie",
        feature = "drv-bcm2711-aux",
        feature = "drv-xhci",
        feature = "drv-usb-hid"
    )
))]
fn probe_xhci(ctx: &mut BoardCtx, _dev: &PciDevice) -> Result<()> {
    init_pcie_xhci_at(ctx.pcie_base, ctx.pcie_len);
    Ok(())
}

const PCI_DRIVERS: &[PciDriver<BoardCtx, PciDevice>] = &[
    #[cfg(any(
        test,
        all(
            feature = "drv-bcm2711-pcie",
            feature = "drv-bcm2711-aux",
            feature = "drv-xhci",
            feature = "drv-usb-hid"
        )
    ))]
    PciDriver {
        name: "xhci",
        matcher: drivers::driver_registry::PciMatch {
            vendor: Some(0x1106),
            device: Some(0x3483),
            class: None,
            subclass: None,
            prog_if: None,
        },
        probe: probe_xhci,
    },
];

/// Reset the board through the BCM2711 PM watchdog (`#c/reboot`).
#[cfg(any(test, feature = "drv-bcm2711-aux"))]
pub fn reboot() -> Result<()> {
    let pm = map_block("pm-reboot", 0xFE10_0000, 0x1000)?;
    let mmio = RegBlockMmio::new(&pm);
    super::drivers::pm_watchdog(&mmio).pm_reboot();
    Ok(())
}

/// Probe and register all live Raspberry Pi 4B devices (pre-IRQ-unmask).
pub fn init_devices(dt: &DeviceTree) {
    let cmdline = chosen_bootargs(dt);
    let mut ctx = BoardCtx { pcie_base: 0xFD50_0000, pcie_len: 0x9310 };
    let _ = probe_fdt_table_cmdline(dt, FDT_DRIVERS, &mut ctx, cmdline);
    #[cfg(any(test, feature = "drv-bcm2711-aux"))]
    init_framebuffer();
    #[cfg(any(test, feature = "drv-bcm2711-v3d"))]
    {
        let fb = live_fb_info().map(|info| super::v3d::V3dFramebuffer {
            phys_addr: u64::from(info.phys_addr),
            size: info.size,
            width: info.width,
            height: info.height,
            pitch: info.pitch,
        });
        super::v3d::init(fb);
        if super::v3d::ready() {
            super::gic::enable(V3D_IRQ, 0xA0);
        }
    }
    #[cfg(all(
        dev_ether,
        dev_sd,
        any(test, feature = "drv-sdhci"),
        any(test, feature = "drv-brcmfmac"),
        any(test, feature = "drv-ap6256-bt-wpa")
    ))]
    init_wifi(dt);
    let _ = probe_pci_table_cmdline(&[VL805_DEVICE], PCI_DRIVERS, &mut ctx, cmdline);
}

#[cfg(all(
    test,
    dev_ether,
    dev_sd,
    any(test, feature = "drv-sdhci"),
    any(test, feature = "drv-brcmfmac"),
    any(test, feature = "drv-ap6256-bt-wpa")
))]
mod wifi_fat_tests {
    use super::*;

    struct MockDisk {
        data: Vec<u8>,
        reads: Vec<(u64, usize)>,
    }

    impl MockDisk {
        fn new(data: Vec<u8>) -> Self {
            Self { data, reads: Vec::new() }
        }
    }

    impl SectorSource for MockDisk {
        fn read_sectors(&mut self, lba: u64, buf: &mut [u8]) -> Result<()> {
            if buf.is_empty() || !buf.len().is_multiple_of(FAT_SECTOR_SIZE) {
                return Err("mock disk: bad sector buffer");
            }
            let start = usize::try_from(lba)
                .ok()
                .and_then(|l| l.checked_mul(FAT_SECTOR_SIZE))
                .ok_or("mock disk: lba overflow")?;
            let end = start.checked_add(buf.len()).ok_or("mock disk: range overflow")?;
            if end > self.data.len() {
                return Err("mock disk: out of range");
            }
            buf.copy_from_slice(&self.data[start..end]);
            self.reads.push((lba, buf.len()));
            Ok(())
        }
    }

    const SECTORS: usize = 256;
    const FAT_LBA: u64 = 1;
    const FAT_SIZE_SECTORS: u32 = 2;
    const RESERVED_SECTORS: u16 = 1;
    const ROOT_CLUSTER: u32 = 2;
    const FILE_CLUSTER: u32 = 3;
    const DATA_LBA: u64 = FAT_LBA + FAT_SIZE_SECTORS as u64;

    fn lba_of_cluster(cluster: u32) -> u64 {
        DATA_LBA + u64::from(cluster - 2)
    }

    fn set_fat_entry(disk: &mut [u8], cluster: u32, value: u32) {
        let off = u64::from(cluster) * 4;
        let sector = FAT_LBA + off / FAT_SECTOR_SIZE as u64;
        let idx = (off % FAT_SECTOR_SIZE as u64) as usize;
        let start = sector as usize * FAT_SECTOR_SIZE + idx;
        disk[start..start + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn fat32_disk(payload: u8) -> Vec<u8> {
        let mut disk = alloc::vec![0u8; SECTORS * FAT_SECTOR_SIZE];
        let bpb = &mut disk[..FAT_SECTOR_SIZE];
        bpb[11..13].copy_from_slice(&512u16.to_le_bytes());
        bpb[13] = 1;
        bpb[14..16].copy_from_slice(&RESERVED_SECTORS.to_le_bytes());
        bpb[16] = 1;
        bpb[32..36].copy_from_slice(&(SECTORS as u32).to_le_bytes());
        bpb[36..40].copy_from_slice(&FAT_SIZE_SECTORS.to_le_bytes());
        bpb[44..48].copy_from_slice(&ROOT_CLUSTER.to_le_bytes());
        set_fat_entry(&mut disk, 0, 0x0FFF_FFF8);
        set_fat_entry(&mut disk, 1, 0x0FFF_FFFF);
        set_fat_entry(&mut disk, ROOT_CLUSTER, 0x0FFF_FFFF);
        set_fat_entry(&mut disk, FILE_CLUSTER, FILE_CLUSTER + 1);
        set_fat_entry(&mut disk, FILE_CLUSTER + 1, 0x0FFF_FFFF);
        set_fat_entry(&mut disk, 130, 0x0FFF_FFFF);

        let root = lba_of_cluster(ROOT_CLUSTER) as usize * FAT_SECTOR_SIZE;
        let e = &mut disk[root..root + 32];
        e[0..8].copy_from_slice(b"FW      ");
        e[8..11].copy_from_slice(b"BIN");
        e[11] = 0x20;
        e[26..28].copy_from_slice(&(FILE_CLUSTER as u16).to_le_bytes());
        e[28..32].copy_from_slice(&1024u32.to_le_bytes());

        let c3 = lba_of_cluster(FILE_CLUSTER) as usize * FAT_SECTOR_SIZE;
        disk[c3..c3 + FAT_SECTOR_SIZE].fill(payload);
        let c4 = lba_of_cluster(FILE_CLUSTER + 1) as usize * FAT_SECTOR_SIZE;
        disk[c4..c4 + FAT_SECTOR_SIZE].fill(payload.wrapping_add(1));
        disk
    }

    #[test]
    fn fat32_caches_directory_and_fat_sectors() {
        let mut fat = Fat32::open(MockDisk::new(fat32_disk(0xA5))).unwrap();
        assert_eq!(fat.source.reads, [(0, FAT_SECTOR_SIZE)]);

        let found = fat.find_in_dir(ROOT_CLUSTER, b"FW.BIN").unwrap().unwrap();
        assert_eq!(found, (false, FILE_CLUSTER, 1024));
        assert!(fat.source.reads.iter().any(|&(lba, len)| lba == FAT_LBA && len == 512));
        assert!(
            fat.source
                .reads
                .iter()
                .any(|&(lba, len)| lba == lba_of_cluster(ROOT_CLUSTER) && len == 512)
        );
        assert_eq!(fat.dir_cache.len(), 1);
        assert_eq!(fat.dir_cache[0].cluster, ROOT_CLUSTER);
        assert_eq!(fat.dir_cache[0].chain, vec![ROOT_CLUSTER]);

        let after_first = fat.source.reads.len();
        let again = fat.find_in_dir(ROOT_CLUSTER, b"FW.BIN").unwrap().unwrap();
        assert_eq!(again, found);
        assert_eq!(fat.find_in_dir(ROOT_CLUSTER, b"MISSING.BIN").unwrap(), None);
        assert_eq!(
            fat.source.reads.len(),
            after_first,
            "cached directory lookups must not issue disk reads"
        );

        let before_chain = fat.source.reads.len();
        let data = fat.read_chain(FILE_CLUSTER, 4096).unwrap();
        assert_eq!(data.len(), 1024);
        assert!(data[..512].iter().all(|&b| b == 0xA5));
        assert!(data[512..].iter().all(|&b| b == 0xA6));
        assert_eq!(
            &fat.source.reads[before_chain..],
            &[(lba_of_cluster(FILE_CLUSTER), 1024)],
            "contiguous clusters are read as one run and FAT entries hit the cache"
        );

        let before_repeat = fat.source.reads.len();
        let data2 = fat.read_chain(FILE_CLUSTER, 4096).unwrap();
        assert_eq!(data, data2);
        assert_eq!(
            &fat.source.reads[before_repeat..],
            &[(lba_of_cluster(FILE_CLUSTER), 1024)]
        );

        // Same FAT sector hits; a different FAT sector misses once then hits.
        let before_fat = fat.source.reads.len();
        assert_eq!(fat.next_cluster(FILE_CLUSTER).unwrap(), Some(FILE_CLUSTER + 1));
        assert_eq!(fat.next_cluster(FILE_CLUSTER).unwrap(), Some(FILE_CLUSTER + 1));
        assert_eq!(fat.source.reads.len(), before_fat);

        let before_other = fat.source.reads.len();
        assert_eq!(fat.next_cluster(130).unwrap(), None);
        assert_eq!(fat.source.reads.len(), before_other + 1);
        assert_eq!(fat.source.reads.last().copied(), Some((FAT_LBA + 1, 512)));
        assert_eq!(fat.next_cluster(130).unwrap(), None);
        assert_eq!(fat.source.reads.len(), before_other + 1);
    }

    #[test]
    fn fat32_fat_cache_is_bounded() {
        let mut fat = Fat32 {
            source: MockDisk::new(alloc::vec![0u8; 32 * FAT_SECTOR_SIZE]),
            sectors_per_cluster: 1,
            fat_lba: FAT_LBA,
            data_lba: DATA_LBA,
            root_cluster: ROOT_CLUSTER,
            cluster_count: 64,
            fat_cache: Vec::new(),
            dir_cache: Vec::new(),
        };
        for i in 0..(FAT_CACHE_CAPACITY + 4) as u64 {
            fat.fat_entry(FAT_LBA + i, 0).unwrap();
        }
        assert_eq!(fat.fat_cache.len(), FAT_CACHE_CAPACITY);
        assert_eq!(fat.fat_cache[0].lba, FAT_LBA + 4);
        assert_eq!(
            fat.fat_cache.last().unwrap().lba,
            FAT_LBA + (FAT_CACHE_CAPACITY + 3) as u64
        );
    }

    #[test]
    fn fat32_cache_is_per_instance() {
        let mut a = Fat32::open(MockDisk::new(fat32_disk(0x11))).unwrap();
        let mut b = Fat32::open(MockDisk::new(fat32_disk(0x22))).unwrap();
        let da = a.read_chain(FILE_CLUSTER, 4096).unwrap();
        let db = b.read_chain(FILE_CLUSTER, 4096).unwrap();
        assert!(da[..512].iter().all(|&x| x == 0x11));
        assert!(db[..512].iter().all(|&x| x == 0x22));
        assert!(b.source.reads.iter().any(|&(lba, _)| lba == FAT_LBA));
        assert!(b.source.reads.iter().any(|&(lba, _)| lba == lba_of_cluster(FILE_CLUSTER)));
    }
}
