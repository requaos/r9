//! Raspberry Pi 4B live device discovery, registration, and IRQ dispatch.
//!
//! Probes and publishes RNG200 entropy, VideoCore Mailbox HDMI framebuffer
//! (`#i` devdraw), GENET v5 + BCM54213PE Ethernet (`#l` devether), EMMC2
//! SDHCI microSD (`#S` devsd), and BCM2711 PCIe + VL805 xHCI USB 3.0. Every
//! device is tolerant on absence so headless or QEMU boots proceed cleanly.

use alloc::boxed::Box;
use alloc::vec::Vec;
#[cfg(dev_sd)]
use alloc::vec;
use core::cell::SyncUnsafeCell;

use port::Result;
use port::bcm2711_aux::{
    BCM2711_RNG_BASE, FbInfo, Rng200, build_framebuffer_request, build_notify_xhci_reset,
    parse_framebuffer_response,
};
use port::bcm2711_pcie::{OUTBOUND_CPU_BASE, PCIE_BASE};
use port::devdraw::{Framebuffer2D, Rect};
use port::fdt::DeviceTree;
use port::mcslock::{IrqSpinLock, Lock, LockNode};
use port::mem::PhysRange;
use port::smp::LockRank;
use port::usb_hid::{MouseSample, XhciHidHost};

#[cfg(dev_ether)]
use port::bcm_genet::{
    GENET_BASE, Genet, INTRL2_0_RXDMA_DONE, INTRL2_0_TXDMA_DONE, Speed as GenetSpeed,
};
#[cfg(dev_sd)]
use port::devsd::{SdData, SdDriverOps};
#[cfg(dev_ether)]
use port::devether::EtherDriverOps;
#[cfg(dev_ether)]
use port::phy_bcm54213::{LinkSpeed, PHY_ADDR_BCM54213, read_link_state};
#[cfg(dev_sd)]
use port::sdhci::{BusVoltage, BusWidth, Command, ResponseType, Sdhci};
#[cfg(dev_sd)]
use port::virtio::{VIRTIO_BLK_T_DISCARD, VIRTIO_BLK_T_FLUSH, VIRTIO_BLK_T_IN, VIRTIO_BLK_T_OUT};

#[cfg(not(test))]
use port::println;

use crate::deviceutil::map_device_register;
use crate::regblock::RegBlock;
use crate::vm::PageSize;

#[cfg(dev_ether)]
use super::drivers::{GenetMdio, init_phy};
use super::drivers::{PiDma, RegBlockMmio, map_block};
#[cfg(dev_ether)]
use super::gic;
use super::mailbox;

/// BCM2711 GENET v5 GIC SPI 157/158 -> INTID 189/190.
#[cfg(dev_ether)]
pub const GENET_IRQ_0: u32 = 32 + 157;
#[cfg(dev_ether)]
pub const GENET_IRQ_1: u32 = 32 + 158;

#[cfg(dev_sd)]
const EMMC2_FALLBACK_BASE: u64 = 0xFE34_0000;
const FB_DEFAULT_W: u32 = 1280;
const FB_DEFAULT_H: u32 = 720;
const FB_DEFAULT_DEPTH: u32 = 32;

// ---------------------------------------------------------------------------
// Hardware RNG200
// ---------------------------------------------------------------------------

struct RngState {
    #[cfg_attr(not(dev_exec), allow(dead_code))]
    mmio: &'static RegBlockMmio<'static>,
}

// SAFETY: RNG_STATE is only accessed under the RNG Lock below.
unsafe impl Send for RngState {}

static RNG_STATE: Lock<Option<RngState>> = Lock::new("raspi4b-rng", None);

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

#[cfg(dev_exec)]
pub fn rng_fill(out: &mut [u8]) -> usize {
    let node = LockNode::new();
    let guard = RNG_STATE.lock(&node);
    let Some(state) = guard.as_ref() else {
        return 0;
    };
    let mut rng = Rng200::new(*state.mmio);
    if rng.rng_fill(out).is_ok() { out.len() } else { 0 }
}

// ---------------------------------------------------------------------------
// VideoCore Mailbox HDMI Linear Framebuffer -> #i (devdraw)
// ---------------------------------------------------------------------------

struct LiveFb {
    va: usize,
    info: FbInfo,
}

static LIVE_FB: SyncUnsafeCell<Option<LiveFb>> = SyncUnsafeCell::new(None);

fn fb_scanout_flush(fb: &Framebuffer2D, dirty: Option<Rect>) -> Result<()> {
    // SAFETY: LIVE_FB is published once during single-CPU boot before
    // set_scanout_hook exposes this callback; read-only thereafter.
    let live = unsafe { &*LIVE_FB.get() };
    let Some(live) = live.as_ref() else {
        return Err("raspi4b-fb: not initialized");
    };
    let w = fb.width().min(live.info.width) as i32;
    let h = fb.height().min(live.info.height) as i32;
    let (x0, y0, x1, y1) = match dirty {
        Some(r) => (r.min.x.max(0), r.min.y.max(0), r.max.x.min(w), r.max.y.min(h)),
        None => (0, 0, w, h),
    };
    if x0 >= x1 || y0 >= y1 {
        return Ok(());
    }
    let src_w = fb.width() as usize;
    let pixels = fb.pixels();
    let pitch = live.info.pitch as usize;
    for y in y0..y1 {
        let row_va = live.va + (y as usize) * pitch;
        let src_row = (y as usize) * src_w;
        for x in x0..x1 {
            let rgba = pixels[src_row + x as usize];
            let r = (rgba >> 24) & 0xFF;
            let g = (rgba >> 16) & 0xFF;
            let b = (rgba >> 8) & 0xFF;
            let rgbx = r | (g << 8) | (b << 16);
            let dst = (row_va + (x as usize) * 4) as *mut u32;
            // SAFETY: x < live.info.width, y < live.info.height, and live.va
            // maps live.info.size bytes of VideoCore framebuffer memory.
            unsafe { core::ptr::write_volatile(dst, rgbx) };
        }
    }
    Ok(())
}

fn init_framebuffer() {
    let mut words = [0u32; 36];
    let Ok(nwords) = build_framebuffer_request(&mut words, FB_DEFAULT_W, FB_DEFAULT_H, FB_DEFAULT_DEPTH)
    else {
        return;
    };
    if mailbox::raw_property_call(&mut words[..nwords]).is_err() {
        println!("raspi4b: fb mailbox request failed");
        return;
    }
    let Ok(info) = parse_framebuffer_response(&words[..nwords]) else {
        println!("raspi4b: fb unavailable (headless)");
        return;
    };
    if info.phys_addr == 0 || info.size == 0 {
        println!("raspi4b: fb empty (headless)");
        return;
    }
    let phys = PhysRange::with_len(u64::from(info.phys_addr), info.size as usize);
    let Ok(vr) = map_device_register("raspi4b-fb", phys, PageSize::Page4K) else {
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

// ---------------------------------------------------------------------------
// GENET v5 + BCM54213PE Gigabit Ethernet -> #l (devether)
// ---------------------------------------------------------------------------

#[cfg(dev_ether)]
struct LiveGenet {
    dev: Genet<'static, RegBlockMmio<'static>, PiDma>,
    rx_intr: u32,
    tx_intr: u32,
}

// SAFETY: LiveGenet is exclusively accessed under LIVE_GENET IrqSpinLock.
#[cfg(dev_ether)]
unsafe impl Send for LiveGenet {}

#[cfg(dev_ether)]
static LIVE_GENET: IrqSpinLock<Option<LiveGenet>> =
    IrqSpinLock::new("raspi4b-genet", LockRank::NetIrq, None);

#[cfg(dev_ether)]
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

#[cfg(dev_ether)]
fn genet_ifstats() -> [(u16, u16, u16, u32, u32); 2] {
    let node = LockNode::new();
    let guard = LIVE_GENET.lock(&node);
    match guard.as_ref() {
        Some(g) => [(0, 0, 0, g.rx_intr, 0), (0, 0, 0, g.tx_intr, 0)],
        None => [(0, 0, 0, 0, 0); 2],
    }
}

#[cfg(dev_ether)]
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

#[cfg(dev_ether)]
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

    let phy_id = init_phy(leaked_block);
    let _ = super::drivers::disable_eee(leaked_block);
    let mut mdio = GenetMdio::new(leaked_block);
    let link = read_link_state(&mut mdio, PHY_ADDR_BCM54213).ok();

    let mut dev = Genet::new(mmio, dma);
    if let Err(e) = dev.init_umac(mac) {
        println!("raspi4b: genet umac init failed: {e}");
        return;
    }
    dev.configure_rgmii(true);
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

#[cfg(dev_sd)]
struct LiveSd {
    mmio: &'static RegBlockMmio<'static>,
    sectors: u64,
    sdhc: bool,
    pending_ok: Option<bool>,
    drain_seq: u16,
    slot_buf: Vec<u8>,
}

// SAFETY: LiveSd is exclusively accessed under LIVE_SD Lock.
#[cfg(dev_sd)]
unsafe impl Send for LiveSd {}

#[cfg(dev_sd)]
static LIVE_SD: Lock<Option<LiveSd>> = Lock::new("raspi4b-sd", None);

#[cfg(dev_sd)]
fn sd_capacity(unit: usize) -> u64 {
    if unit != 0 {
        return 0;
    }
    let node = LockNode::new();
    LIVE_SD.lock(&node).as_ref().map_or(0, |s| s.sectors)
}

#[cfg(dev_sd)]
fn sd_post(unit: usize, req: port::virtio::BlkReq, data: SdData<'_>) -> Result<()> {
    if unit != 0 {
        return Err("sd: bad unit");
    }
    let node = LockNode::new();
    let mut guard = LIVE_SD.lock(&node);
    let sd = guard.as_mut().ok_or("sd: not initialized")?;
    let host = Sdhci::new(sd.mmio);
    let lba = if sd.sdhc { req.sector as u32 } else { (req.sector * 512) as u32 };
    let res = match (req.typ, data) {
        (VIRTIO_BLK_T_IN, SdData::Read { len }) => {
            sd.slot_buf.resize(len as usize, 0);
            host.read_blocks(lba, 512, &mut sd.slot_buf)
        }
        (VIRTIO_BLK_T_OUT, SdData::Write(bytes)) => {
            sd.slot_buf.clear();
            sd.slot_buf.extend_from_slice(bytes);
            host.write_blocks(lba, 512, &mut sd.slot_buf)
        }
        (VIRTIO_BLK_T_FLUSH, _) | (VIRTIO_BLK_T_DISCARD, _) => Ok(()),
        _ => Err("sd: unsupported request"),
    };
    sd.pending_ok = Some(res.is_ok());
    Ok(())
}

#[cfg(dev_sd)]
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

#[cfg(dev_sd)]
fn sd_flush_after_write(_unit: usize) -> bool {
    false
}

#[cfg(dev_sd)]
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

#[cfg(dev_sd)]
fn sd_poll(unit: usize) -> Option<bool> {
    if unit != 0 {
        return None;
    }
    let node = LockNode::new();
    let mut guard = LIVE_SD.lock(&node);
    let sd = guard.as_mut()?;
    let ok = sd.pending_ok.take()?;
    sd.drain_seq = sd.drain_seq.wrapping_add(1);
    Some(ok)
}

#[cfg(dev_sd)]
fn init_emmc2(dt: &DeviceTree) {
    let (base, len) = find_reg(dt, &["brcm,bcm2711-emmc2"], (EMMC2_FALLBACK_BASE, 4096));
    let Ok(block) = map_block("emmc2", base, len) else {
        println!("raspi4b: emmc2 map failed");
        return;
    };
    let leaked_block: &'static RegBlock = Box::leak(Box::new(block));
    let mmio: &'static RegBlockMmio<'static> = Box::leak(Box::new(RegBlockMmio::new(leaked_block)));
    let host = Sdhci::new(mmio);
    if host.reset_all().is_err()
        || host.set_bus_power(BusVoltage::V3_3).is_err()
        || host.set_clock_divider(128).is_err()
    {
        println!("raspi4b: emmc2 host init failed");
        return;
    }
    if host.go_idle_state().is_err() {
        println!("raspi4b: emmc2 no card");
        return;
    }
    let _ = host.send_if_cond(1, 0xAA);
    let mut sdhc = false;
    let mut ready = false;
    for _ in 0..1000 {
        if let Ok(resp) = host.sd_send_op_cond(0, 0x40FF_8000) {
            let ocr = resp.word0();
            if ocr & (1 << 31) != 0 {
                sdhc = ocr & (1 << 30) != 0;
                ready = true;
                break;
            }
        }
        crate::io::delay(5000);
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
    let mut sectors: u64 = 0;
    if let Ok(csd) = host.send_command(Command::new(9, u32::from(rca) << 16, ResponseType::R2)) {
        let ver = (csd.word(3) >> 22) & 0x3;
        if ver == 1 {
            let c_size = u64::from(((csd.word(2) & 0x3F) << 16) | ((csd.word(1) >> 16) & 0xFFFF));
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
    let _ = host.set_bus_width(BusWidth::Bits1);
    let _ = host.set_clock_divider(2);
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
        queue_state: sd_queue_state,
        poll: sd_poll,
    });
    println!("raspi4b: emmc2 sd0 ready @ {base:#x} sectors={sectors} sdhc={sdhc}");
}

// ---------------------------------------------------------------------------
// BCM2711 PCIe + VL805 xHCI USB 3.0/2.0 + HID (Logitech K400+ / Unifying)
// ---------------------------------------------------------------------------

struct LiveUsbHid {
    host: XhciHidHost<'static, RegBlockMmio<'static>, PiDma>,
}

// SAFETY: LiveUsbHid is exclusively accessed under LIVE_USB_HID IrqSpinLock.
unsafe impl Send for LiveUsbHid {}

static LIVE_USB_HID: IrqSpinLock<Option<LiveUsbHid>> =
    IrqSpinLock::new("raspi4b-usb-hid", LockRank::NetIrq, None);

pub fn poll_usb_hid() {
    let mut mouse_samples: Vec<MouseSample> = Vec::new();
    {
        let node = LockNode::new();
        let mut guard = LIVE_USB_HID.lock(&node);
        let Some(live) = guard.as_mut() else { return };
        let (w, h) = port::devdraw::live_screen_size();
        live.host.set_screen(w, h);
        live.host.poll(&mut mouse_samples);
    }
    for s in mouse_samples {
        port::devdraw::push_mouse(s.x, s.y, s.buttons, s.mods);
    }
}

#[cfg(dev_exec)]
pub fn usb_kbd_read(out: &mut [u8]) -> usize {
    poll_usb_hid();
    let node = LockNode::new();
    let mut guard = LIVE_USB_HID.lock(&node);
    guard.as_mut().map_or(0, |live| live.host.pop_kbd_bytes(out))
}

#[cfg(dev_exec)]
pub fn usb_kbd_pending() -> bool {
    let node = LockNode::new();
    let guard = LIVE_USB_HID.lock(&node);
    guard.as_ref().is_some_and(|live| live.host.kbd_pending())
}

fn init_pcie_xhci(dt: &DeviceTree) {
    let (base, len) = find_reg(dt, &["brcm,bcm2711-pcie"], (PCIE_BASE, 0x9310));
    let Ok(block) = map_block("bcm2711-pcie", base, len) else {
        println!("raspi4b: pcie map failed");
        return;
    };
    let mmio = RegBlockMmio::new(&block);
    let rc = port::bcm2711_pcie::Bcm2711Pcie::new(&mmio);
    let mut mbox_buf = [0u32; 8];
    if let Ok(n) = build_notify_xhci_reset(&mut mbox_buf) {
        let _ = mailbox::raw_property_call(&mut mbox_buf[..n]);
    }
    match rc.bring_up_vl805() {
        Ok(vl) => {
            if let Ok(xblock) = map_block("vl805-xhci", OUTBOUND_CPU_BASE, 0x4000) {
                let leaked_block: &'static RegBlock = Box::leak(Box::new(xblock));
                let xmmio: &'static RegBlockMmio<'static> =
                    Box::leak(Box::new(RegBlockMmio::new(leaked_block)));
                let caps = port::xhci::Caps::probe(xmmio);
                println!(
                    "raspi4b: pcie vl805 {:04x}:{:04x} xhci v{:#x} slots={} ports={}",
                    vl.vendor_id, vl.device_id, caps.hci_version, caps.max_slots, caps.max_ports
                );
                let xdma: &'static mut PiDma = Box::leak(Box::new(PiDma::new()));
                match XhciHidHost::init(xmmio, xdma) {
                    Ok(mut host) => {
                        let hid_eps = host.enumerate_hid_devices();
                        println!("raspi4b: usb-hid active endpoints={hid_eps}");
                        let node = LockNode::new();
                        *LIVE_USB_HID.lock(&node) = Some(LiveUsbHid { host });
                        port::devdraw::set_mouse_poll_hook(poll_usb_hid);
                    }
                    Err(e) => println!("raspi4b: xhci hid init skipped ({e})"),
                }
            }
        }
        Err(e) => println!("raspi4b: pcie vl805 probe skipped ({e})"),
    }
}

/// Probe and register all live Raspberry Pi 4B devices (pre-IRQ-unmask).
pub fn init_devices(dt: &DeviceTree) {
    init_rng(dt);
    init_framebuffer();
    #[cfg(dev_ether)]
    init_genet(dt);
    #[cfg(dev_sd)]
    init_emmc2(dt);
    init_pcie_xhci(dt);
}
