//! Host tests for the RK3588 DW HDMI QP + Samsung HDPTX PHY core.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use port::Result;

use super::edid::{self, Edid, Mode, StandardAspect, StandardTiming};
use super::rockchip_hdmi::*;

// Mainline dw-hdmi-qp.h register offsets.
const TIMER_BASE_CONFIG0: usize = 0x80;
const I2CM_FM_SCL_CONFIG0: usize = 0xe4;
const I2CM_CONTROL0: usize = 0xec;
const I2CM_INTERFACE_CONTROL0: usize = 0xf4;
const I2CM_INTERFACE_CONTROL1: usize = 0xf8;
const I2CM_INTERFACE_RDDATA_0_3: usize = 0x10c;
const MAINUNIT_0_INT_MASK_N: usize = 0x3014;
const MAINUNIT_1_INT_STATUS: usize = 0x3020;
const MAINUNIT_1_INT_MASK_N: usize = 0x3024;
const MAINUNIT_1_INT_CLEAR: usize = 0x3028;
const HDCP2LOGIC_CONFIG0: usize = 0x8e0;
const LINK_CONFIG0: usize = 0x968;
const SCRAMB_CONFIG0: usize = 0x960;
const PKTSCHED_PKT_CONFIG1: usize = 0xa9c;
const PKTSCHED_PKT_EN: usize = 0xaa8;
const PKT_AVI_CONTENTS0: usize = 0xbe0;

const I2CM_ADDR: u32 = 0xff000;
const I2CM_SLVADDR: u32 = 0xfe0;
const I2CM_WR_MASK: u32 = 0x1e;
const I2CM_EXT_READ: u32 = 1 << 4;
const I2CM_FM_READ: u32 = 1 << 2;
const I2CM_SEG_PTR: u32 = 0x7f80;
const I2CM_FM_EN: u32 = 1 << 0;

const I2CM_OP_DONE_IRQ: u32 = 1 << 0;
const I2CM_NACK_RCVD_IRQ: u32 = 1 << 2;

// RK3588 sys_grf / vo1_grf offsets (rk3588-base.dtsi + dw_hdmi_qp-rockchip.c).
const SYS_GRF_SOC_CON2: usize = 0x0308;
const SYS_GRF_SOC_CON7: usize = 0x031c;
const SYS_GRF_SOC_STATUS1: usize = 0x0384;
const VO1_GRF_CON3: usize = 0x000c;
const VO1_GRF_CON6: usize = 0x0018;
const VO1_GRF_CON9: usize = 0x0024;

// HDPTX PHY GRF (hdptxphy0_grf) offsets.
const GRF_HDPTX_CON0: usize = 0x00;
const GRF_HDPTX_STATUS: usize = 0x80;

const fn hdptx_off(n: usize) -> usize {
    n * 4
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DdcMode {
    Normal,
    Nack,
    Timeout,
    NackBlock(u8),
}

struct DdcMock {
    bytes: Vec<u8>,
    mode: DdcMode,
}

#[derive(Default)]
struct MmioShared {
    regs: RefCell<BTreeMap<usize, u32>>,
    log: RefCell<Vec<(bool, usize, u32)>>,
    ddc: RefCell<Option<DdcMock>>,
}

#[derive(Clone)]
struct MockMmio {
    shared: Rc<MmioShared>,
}

impl MockMmio {
    fn new() -> Self {
        Self { shared: Rc::new(MmioShared::default()) }
    }

    fn set(&self, off: usize, val: u32) {
        self.shared.regs.borrow_mut().insert(off, val);
    }

    fn reg(&self, off: usize) -> u32 {
        *self.shared.regs.borrow().get(&off).unwrap_or(&0)
    }

    fn writes(&self, off: usize) -> Vec<u32> {
        self.shared
            .log
            .borrow()
            .iter()
            .filter(|(w, o, _)| *w && *o == off)
            .map(|(_, _, v)| *v)
            .collect()
    }

    fn last_write(&self, off: usize) -> Option<u32> {
        self.writes(off).last().copied()
    }

    fn set_ddc(&self, bytes: &[u8], mode: DdcMode) {
        *self.shared.ddc.borrow_mut() =
            Some(DdcMock { bytes: bytes.to_vec(), mode });
    }
}

impl HdmiMmio for MockMmio {
    fn read32(&self, off: usize) -> u32 {
        let val = self.reg(off);
        self.shared.log.borrow_mut().push((false, off, val));
        val
    }

    fn write32(&self, off: usize, val: u32) {
        self.shared.log.borrow_mut().push((true, off, val));
        if off == MAINUNIT_1_INT_CLEAR {
            let cur = self.reg(MAINUNIT_1_INT_STATUS);
            self.shared.regs.borrow_mut().insert(MAINUNIT_1_INT_STATUS, cur & !val);
        }
        self.shared.regs.borrow_mut().insert(off, val);
        if off == I2CM_INTERFACE_CONTROL0 {
            let op = val & I2CM_WR_MASK;
            if op & (I2CM_FM_READ | I2CM_EXT_READ) != 0 {
                let block = if op & I2CM_EXT_READ != 0 {
                    ((self.reg(I2CM_INTERFACE_CONTROL1) & I2CM_SEG_PTR) >> 7) as usize
                } else {
                    0
                };
                let addr = ((val & I2CM_ADDR) >> 12) as usize;
                let ddc = self.shared.ddc.borrow();
                if let Some(ddc) = ddc.as_ref() {
                    let status = match ddc.mode {
                        DdcMode::Timeout => None,
                        DdcMode::Nack => Some(I2CM_NACK_RCVD_IRQ),
                        DdcMode::NackBlock(b) if usize::from(b) == block => {
                            Some(I2CM_NACK_RCVD_IRQ)
                        }
                        _ => {
                            let index = block * 128 + addr;
                            if let Some(&byte) = ddc.bytes.get(index) {
                                self.shared.regs.borrow_mut().insert(
                                    I2CM_INTERFACE_RDDATA_0_3,
                                    u32::from(byte),
                                );
                                Some(I2CM_OP_DONE_IRQ)
                            } else {
                                Some(I2CM_NACK_RCVD_IRQ)
                            }
                        }
                    };
                    match status {
                        Some(st) => {
                            self.shared.regs.borrow_mut().insert(MAINUNIT_1_INT_STATUS, st);
                        }
                        None => {
                            self.shared.regs.borrow_mut().insert(MAINUNIT_1_INT_STATUS, 0);
                        }
                    }
                }
            }
        }
    }
}

struct MockPhyPlatform {
    events: Rc<RefCell<Vec<String>>>,
}

fn reset_name(r: HdptxReset) -> &'static str {
    match r {
        HdptxReset::Apb => "apb",
        HdptxReset::Init => "init",
        HdptxReset::Cmn => "cmn",
        HdptxReset::Lane => "lane",
    }
}

impl HdptxPlatform for MockPhyPlatform {
    fn reset_assert(&mut self, reset: HdptxReset) -> Result<()> {
        self.events.borrow_mut().push(format!("reset:assert:{}", reset_name(reset)));
        Ok(())
    }

    fn reset_deassert(&mut self, reset: HdptxReset) -> Result<()> {
        self.events.borrow_mut().push(format!("reset:deassert:{}", reset_name(reset)));
        Ok(())
    }

    fn delay_us(&mut self, _us: u32) {}
}

struct MockLink {
    events: Rc<RefCell<Vec<String>>>,
    fail_configure: bool,
}

impl HdmiLink for MockLink {
    fn configure_link(&mut self, _mode: &Mode, tmds_char_rate_hz: u64, bpc: u8) -> Result<()> {
        self.events
            .borrow_mut()
            .push(format!("link.configure:{tmds_char_rate_hz}:{bpc}"));
        if self.fail_configure {
            return Err("mock link: configure failed");
        }
        Ok(())
    }

    fn disable_link(&mut self) -> Result<()> {
        self.events.borrow_mut().push("link.disable".to_string());
        Ok(())
    }
}

type PhySetup = (
    HdptxPhy<MockMmio, MockMmio, MockPhyPlatform>,
    MockMmio,
    MockMmio,
    Rc<RefCell<Vec<String>>>,
);

fn setup_phy(status: u32) -> PhySetup {
    let phy_mmio = MockMmio::new();
    let grf = MockMmio::new();
    grf.set(GRF_HDPTX_STATUS, status);
    let events = Rc::new(RefCell::new(Vec::new()));
    let phy = HdptxPhy::new(
        phy_mmio.clone(),
        grf.clone(),
        MockPhyPlatform { events: events.clone() },
    );
    (phy, phy_mmio, grf, events)
}

fn setup_hdmi(
    port_id: u8,
) -> (HdmiQp<MockMmio, MockMmio, MockMmio>, MockMmio, MockMmio, MockMmio) {
    let mmio = MockMmio::new();
    let sys_grf = MockMmio::new();
    let vo_grf = MockMmio::new();
    let qp = HdmiQp::new(
        mmio.clone(),
        sys_grf.clone(),
        vo_grf.clone(),
        port_id,
        24_000_000,
    )
    .expect("hdmi qp");
    (qp, mmio, sys_grf, vo_grf)
}

fn checksum(block: &mut [u8]) {
    let len = block.len();
    let sum = block[..len - 1].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    block[len - 1] = 0u8.wrapping_sub(sum);
}

fn encode_dtd(mode: &Mode) -> [u8; 18] {
    let mut dtd = [0u8; 18];
    let clock = (mode.pixel_clock_khz / 10) as u16;
    dtd[0..2].copy_from_slice(&clock.to_le_bytes());
    let hblank = mode.hfp + mode.hsync + mode.hbp;
    let vblank = mode.vfp + mode.vsync + mode.vbp;
    dtd[2] = (mode.hactive & 0xff) as u8;
    dtd[3] = (hblank & 0xff) as u8;
    dtd[4] = (((mode.hactive >> 8) & 0x0f) as u8) << 4 | (((hblank >> 8) & 0x0f) as u8);
    dtd[5] = (mode.vactive & 0xff) as u8;
    dtd[6] = (vblank & 0xff) as u8;
    dtd[7] = (((mode.vactive >> 8) & 0x0f) as u8) << 4 | (((vblank >> 8) & 0x0f) as u8);
    dtd[8] = (mode.hfp & 0xff) as u8;
    dtd[9] = (mode.hsync & 0xff) as u8;
    dtd[10] = (((mode.vfp & 0x0f) as u8) << 4) | ((mode.vsync & 0x0f) as u8);
    dtd[11] = ((((mode.hfp >> 8) & 0x03) as u8) << 6)
        | ((((mode.hsync >> 8) & 0x03) as u8) << 4)
        | ((((mode.vfp >> 4) & 0x03) as u8) << 2)
        | (((mode.vsync >> 4) & 0x03) as u8);
    let mut flags = 0x18;
    if mode.hsync_pos {
        flags |= 0x02;
    }
    if mode.vsync_pos {
        flags |= 0x04;
    }
    dtd[17] = flags;
    dtd
}

fn build_edid(
    base_dtds: &[Mode],
    cta_vics: &[u8],
    ext_dtds: &[Mode],
    max_tmds_mhz: Option<u8>,
) -> Vec<u8> {
    let mut base = [0u8; 128];
    base[..8].copy_from_slice(&edid::EDID_HEADER);
    let mfg: u16 = ((4u16) << 10) | ((5u16) << 5) | 12;
    base[8..10].copy_from_slice(&mfg.to_be_bytes());
    base[10..12].copy_from_slice(&0xA0B1u16.to_le_bytes());
    base[17] = 34;
    base[18] = 1;
    base[19] = 4;
    base[20] = 0xA5;
    base[21] = 52;
    base[22] = 30;
    base[24] = 0x0A;
    for (i, mode) in base_dtds.iter().take(4).enumerate() {
        let off = 54 + i * 18;
        base[off..off + 18].copy_from_slice(&encode_dtd(mode));
    }
    base[126] = 1;
    checksum(&mut base);

    let mut ext = [0u8; 128];
    ext[0] = edid::CTA_EXTENSION_TAG;
    ext[1] = 3;
    let mut data = Vec::new();
    if !cta_vics.is_empty() {
        data.push((2 << 5) | cta_vics.len() as u8);
        data.extend_from_slice(cta_vics);
    }
    if let Some(max) = max_tmds_mhz {
        let vsdb = [0x03, 0x0C, 0x00, 0x10, 0x00, max, 0x00];
        data.push((3 << 5) | vsdb.len() as u8);
        data.extend_from_slice(&vsdb);
    }
    let dtd_offset = 4 + data.len();
    ext[2] = dtd_offset as u8;
    ext[4..4 + data.len()].copy_from_slice(&data);
    for (i, mode) in ext_dtds.iter().enumerate() {
        let off = dtd_offset + i * 18;
        if off + 18 > 127 {
            break;
        }
        let dtd = encode_dtd(mode);
        ext[off..off + 18].copy_from_slice(&dtd);
    }
    checksum(&mut ext);
    let mut out = Vec::new();
    out.extend_from_slice(&base);
    out.extend_from_slice(&ext);
    out
}

fn realistic_edid() -> Vec<u8> {
    build_edid(
        &[Mode::MODE_1080P60],
        &[0x80 | 16, 95, 97],
        &[Mode::MODE_1440P60],
        Some(120), // 600 MHz max TMDS
    )
}

fn test_edid(modes: &[Mode], max_tmds_mhz: Option<u16>) -> Edid {
    Edid {
        manufacturer: *b"TST",
        product_code: 0x1234,
        serial_number: 0,
        version: 1,
        revision: 4,
        video_input: 0x80,
        extensions: 0,
        established: Vec::new(),
        standard_timings: Vec::<StandardTiming>::new(),
        modes: modes.to_vec(),
        preferred_mode: modes.first().copied(),
        max_tmds_clock_mhz: max_tmds_mhz,
        supports_ycbcr420: false,
        has_hdmi_vsdb: max_tmds_mhz.is_some(),
        has_hdmi_forum_vsdb: false,
    }
}

fn connect(qp: &mut HdmiQp<MockMmio, MockMmio, MockMmio>, start_ns: u64) {
    assert_eq!(qp.update_hotplug(true, start_ns), None);
    assert_eq!(qp.update_hotplug(true, start_ns + HOTPLUG_DEBOUNCE_NS), Some(true));
}

#[test]
fn avi_infoframe_encoding_and_validation() {
    let avi = AviInfoFrame::for_mode(&Mode::MODE_1080P60);
    let pkt = avi.encode();
    assert_eq!(pkt[0], 0x82);
    assert_eq!(pkt[1], 0x02);
    assert_eq!(pkt[2], 13);
    assert_eq!(pkt[3], 0x9F);
    assert_eq!(pkt[4], 0x10);
    assert_eq!(pkt[5], 0xA8);
    assert_eq!(pkt[6], 0x08);
    assert_eq!(pkt[7], 16);
    assert_eq!(pkt[8], 0x00);
    assert_eq!(pkt[9..], [0u8; 8]);
    assert_eq_cksum(&pkt);
    assert!(avi_checksum_valid(&pkt));
    let mut bad = pkt;
    bad[3] ^= 0x01;
    assert!(!avi_checksum_valid(&bad));

    let k4 = AviInfoFrame::for_mode(&Mode::MODE_4K60).encode();
    assert_eq!(k4[7], 97);
    assert_eq!(k4[0], 0x82);
    assert!(avi_checksum_valid(&k4));
}

fn assert_eq_cksum(pkt: &[u8; 17]) {
    assert_eq!(pkt.iter().fold(0u8, |a, &b| a.wrapping_add(b)), 0);
}

#[test]
fn hpd_debounce_timing_bouncing_unplug_replug() {
    let (mut qp, _mmio, _sys, _vo) = setup_hdmi(0);
    qp.init().unwrap();
    _mmio.set_ddc(&realistic_edid(), DdcMode::Normal);

    assert!(!qp.stable_hpd());
    assert_eq!(qp.state(), HdmiState::Disconnected);
    assert!(qp.read_edid().is_err());

    // Bouncing high: short low pulses reset the candidate timer.
    assert_eq!(qp.update_hotplug(true, 0), None);
    assert_eq!(qp.update_hotplug(false, 50_000_000), None);
    assert_eq!(qp.update_hotplug(true, 100_000_000), None);
    assert_eq!(qp.update_hotplug(true, 249_999_999), None);
    assert_eq!(qp.update_hotplug(true, 250_000_000), Some(true));
    assert!(qp.stable_hpd());
    assert_eq!(qp.state(), HdmiState::Connected);

    // Valid EDID after hotplug; then a short low bounce must not unplug.
    assert!(qp.read_edid().is_ok());
    assert_eq!(qp.state(), HdmiState::EdidReady);
    assert_eq!(qp.update_hotplug(false, 1_000_000_000), None);
    assert_eq!(qp.update_hotplug(true, 1_100_000_000), None);
    assert_eq!(qp.update_hotplug(true, 1_249_999_999), None);
    assert_eq!(qp.update_hotplug(true, 1_250_000_000), None);
    assert_eq!(qp.state(), HdmiState::EdidReady);
    assert!(qp.stable_hpd());

    // Stable low for 150 ms -> unplug; EDID reads fail while absent.
    assert_eq!(qp.update_hotplug(false, 2_000_000_000), None);
    assert_eq!(qp.update_hotplug(false, 2_149_999_999), None);
    assert_eq!(qp.update_hotplug(false, 2_150_000_000), Some(false));
    assert!(!qp.stable_hpd());
    assert_eq!(qp.state(), HdmiState::Disconnected);
    assert!(qp.read_edid().is_err());

    // Replug after debounce -> EDID readable again.
    assert_eq!(qp.update_hotplug(true, 3_000_000_000), None);
    assert_eq!(qp.update_hotplug(true, 3_149_999_999), None);
    assert_eq!(qp.update_hotplug(true, 3_150_000_000), Some(true));
    let edid = qp.read_edid().expect("EDID after replug");
    assert!(edid.supports_mode(&Mode::MODE_1080P60));
    assert_eq!(qp.state(), HdmiState::EdidReady);
}

#[test]
fn hpd_debouncer_standalone_edge_cases() {
    let mut deb = HpdDebouncer::new(HOTPLUG_DEBOUNCE_NS);
    assert!(!deb.stable());
    assert_eq!(deb.update(false, 0), None);
    assert_eq!(deb.update(true, 10), None);
    assert!(deb.candidate());
    assert_eq!(deb.update(true, 10 + HOTPLUG_DEBOUNCE_NS - 1), None);
    assert_eq!(deb.update(true, 10 + HOTPLUG_DEBOUNCE_NS), Some(true));
    assert_eq!(deb.update(true, u64::MAX), None);
    deb.reset(false, 100);
    assert!(!deb.stable());
    assert_eq!(deb.update(true, 100), None);
    assert_eq!(deb.update(true, 100 + HOTPLUG_DEBOUNCE_NS), Some(true));
}

#[test]
fn qp_init_io_init_grf_and_hpd_status() {
    let (mut qp, mmio, sys, vo) = setup_hdmi(0);
    qp.init().expect("init");
    assert_eq!(mmio.reg(TIMER_BASE_CONFIG0), 24_000_000);
    assert_eq!(mmio.reg(I2CM_CONTROL0), 0x01);
    assert_eq!(mmio.reg(I2CM_FM_SCL_CONFIG0), 0x085c_085c);
    assert_eq!(mmio.reg(MAINUNIT_0_INT_MASK_N), 0);
    assert_eq!(mmio.reg(MAINUNIT_1_INT_MASK_N), 0);
    assert_eq!(mmio.reg(MAINUNIT_1_INT_CLEAR), (1 << 2) | (1 << 0));
    assert_eq!(mmio.reg(I2CM_INTERFACE_CONTROL0) & I2CM_FM_EN, 0);

    qp.io_init().expect("io init");
    assert_eq!(vo.reg(VO1_GRF_CON3), 0x2E00_2E00);
    assert_eq!(sys.reg(SYS_GRF_SOC_CON7), 0x3000_3000);
    assert_eq!(vo.reg(VO1_GRF_CON9), 0x0400_0400);
    assert_eq!(sys.last_write(SYS_GRF_SOC_CON2), Some(0x2000_2000));

    qp.unmask_hpd().expect("unmask");
    assert_eq!(sys.last_write(SYS_GRF_SOC_CON2), Some(0x3000_1000));
    qp.mask_hpd().expect("mask");
    assert_eq!(sys.last_write(SYS_GRF_SOC_CON2), Some(0x2000_2000));

    // HPD level read from GRF_SOC_STATUS1 (HDMI0 bit16, HDMI1 bit24).
    sys.set(SYS_GRF_SOC_STATUS1, 1 << 16);
    assert!(qp.read_hpd());
    sys.set(SYS_GRF_SOC_STATUS1, 1 << 24);
    assert!(!qp.read_hpd());
    sys.set(SYS_GRF_SOC_STATUS1, (1 << 16) | (1 << 17));
    assert!(qp.hpd_irq_pending());

    // Port1 GRF offsets/masks.
    let (mut qp1, _mmio1, sys1, vo1) = setup_hdmi(1);
    qp1.io_init().expect("io init port1");
    assert_eq!(vo1.reg(VO1_GRF_CON6), 0x2E00_2E00);
    assert_eq!(vo1.reg(VO1_GRF_CON9), 0x1000_1000);
    assert_eq!(sys1.last_write(SYS_GRF_SOC_CON2), Some(0x8000_8000));
    qp1.unmask_hpd().expect("unmask port1");
    assert_eq!(sys1.last_write(SYS_GRF_SOC_CON2), Some(0xC000_4000));
    sys1.set(SYS_GRF_SOC_STATUS1, 1 << 24);
    assert!(qp1.read_hpd());

    // Invalid port id rejected.
    assert!(HdmiQp::new(MockMmio::new(), MockMmio::new(), MockMmio::new(), 2, 1).is_err());
}

#[test]
fn ddc_reads_edid_blocks_and_rejects_bad_edid_nack_timeout() {
    let (mut qp, mmio, _sys, _vo) = setup_hdmi(0);
    qp.init().unwrap();
    let edid_bytes = realistic_edid();
    mmio.set_ddc(&edid_bytes, DdcMode::Normal);

    let block0 = qp.read_edid_block(0).expect("block0");
    assert_eq!(&block0[..], &edid_bytes[..128]);
    let block1 = qp.read_edid_block(1).expect("block1");
    assert_eq!(&block1[..], &edid_bytes[128..]);

    // I2CM interface sequence invariants.
    let c0_writes = mmio.writes(I2CM_INTERFACE_CONTROL0);
    assert!(c0_writes.iter().any(|v| (v & I2CM_SLVADDR) == (0x50 << 5)));
    assert!(c0_writes.iter().any(|v| (v & I2CM_WR_MASK) & I2CM_FM_READ != 0));
    assert!(c0_writes.iter().any(|v| (v & I2CM_WR_MASK) & I2CM_EXT_READ != 0));
    let addrs: Vec<u32> = c0_writes
        .iter()
        .filter(|v| (*v & I2CM_WR_MASK) & (I2CM_FM_READ | I2CM_EXT_READ) != 0)
        .map(|v| (v & I2CM_ADDR) >> 12)
        .collect();
    assert!(addrs.contains(&0));
    assert!(addrs.contains(&127));
    let c1 = mmio.reg(I2CM_INTERFACE_CONTROL1);
    assert_eq!(c1 & 0x7f, 0x30);
    assert_eq!((c1 & I2CM_SEG_PTR) >> 7, 1);
    // Interrupt masks were unmuted during the transfer and muted after.
    assert!(mmio.writes(MAINUNIT_1_INT_MASK_N).contains(&0x5));
    assert_eq!(mmio.last_write(MAINUNIT_1_INT_MASK_N), Some(0));

    // EDID parsing over DDC.
    connect(&mut qp, 0);
    let edid = qp.read_edid().expect("valid EDID");
    assert_eq!(edid.manufacturer, *b"DEL");
    assert_eq!(edid.max_tmds_clock_mhz, Some(600));
    assert!(edid.supports_mode(&Mode::MODE_1080P60));
    assert!(edid.modes.iter().any(|m| m.hactive == 2560 && m.vactive == 1440));
    assert!(edid.modes.iter().any(|m| m.vic == 97));
    assert_eq!(qp.state(), HdmiState::EdidReady);
    assert!(edid.standard_timings.is_empty());
    let _ = StandardAspect::Ratio16x9;

    // Bad base checksum propagates the parser error and does not mark ready.
    let (mut qp_bad, mmio_bad, _s, _v) = setup_hdmi(0);
    qp_bad.init().unwrap();
    let mut bad = realistic_edid();
    bad[10] ^= 0x01;
    mmio_bad.set_ddc(&bad, DdcMode::Normal);
    connect(&mut qp_bad, 0);
    let err = qp_bad.read_edid().unwrap_err();
    assert!(err.contains("checksum"), "unexpected error: {err}");
    assert_eq!(qp_bad.state(), HdmiState::Connected);

    // Truncated extension: base advertises block1 but block1 NACKs on DDC.
    let (mut qp_trunc, mmio_trunc, _s, _v) = setup_hdmi(0);
    qp_trunc.init().unwrap();
    mmio_trunc.set_ddc(&realistic_edid(), DdcMode::NackBlock(1));
    connect(&mut qp_trunc, 0);
    let err = qp_trunc.read_edid().unwrap_err();
    assert!(err.contains("NACK"), "unexpected truncated error: {err}");
    assert_eq!(qp_trunc.state(), HdmiState::Connected);

    // NACK.
    let (mut qp_nack, mmio_nack, _s, _v) = setup_hdmi(0);
    qp_nack.init().unwrap();
    mmio_nack.set_ddc(&realistic_edid(), DdcMode::Nack);
    connect(&mut qp_nack, 0);
    let err = qp_nack.read_edid().unwrap_err();
    assert!(err.contains("NACK"), "unexpected error: {err}");
    assert_eq!(mmio_nack.reg(I2CM_CONTROL0), 0x01, "I2CM reset on NACK");

    // Timeout (no completion interrupt).
    let (mut qp_to, mmio_to, _s, _v) = setup_hdmi(0);
    qp_to.init().unwrap();
    mmio_to.set_ddc(&realistic_edid(), DdcMode::Timeout);
    connect(&mut qp_to, 0);
    let err = qp_to.read_edid().unwrap_err();
    assert!(err.contains("timeout"), "unexpected error: {err}");
    assert_eq!(mmio_to.reg(I2CM_CONTROL0), 0x01, "I2CM reset on timeout");
}

#[test]
fn link_validation_checks_tmds_clock_hpd_edid_mode_and_phy_lock() {
    let edid = test_edid(&[Mode::MODE_1080P60, Mode::MODE_4K60, Mode::MODE_1440P60], Some(600));
    let ok = validate_link(&Mode::MODE_1080P60, &edid, true, true, 8).unwrap();
    assert_eq!(ok.tmds_char_rate_hz, 148_500_000);
    assert_eq!(ok.bpc, 8);
    assert!(!ok.scrambler_required);
    assert_eq!(validate_link_preflight(&Mode::MODE_1080P60, &edid, true, 8), Ok(ok));
    assert!(validate_link_preflight(&Mode::MODE_1080P60, &edid, false, 8).is_err());

    let k4 = validate_link(&Mode::MODE_4K60, &edid, true, true, 8).unwrap();
    assert_eq!(k4.tmds_char_rate_hz, 594_000_000);
    assert!(k4.scrambler_required);

    assert_eq!(compute_tmds_rate(&Mode::MODE_1080P60, 8).unwrap(), 148_500_000);
    assert_eq!(compute_tmds_rate(&Mode::MODE_1440P60, 8).unwrap(), 241_500_000);
    assert_eq!(compute_tmds_rate(&Mode::MODE_4K30, 8).unwrap(), 297_000_000);
    assert_eq_ok(&compute_tmds_rate(&Mode::MODE_4K60, 8), 594_000_000);

    // HPD absent.
    let err = validate_link(&Mode::MODE_1080P60, &edid, false, true, 8).unwrap_err();
    assert!(err.contains("hotplug"));
    // PHY not locked.
    let err = validate_link(&Mode::MODE_1080P60, &edid, true, false, 8).unwrap_err();
    assert!(err.contains("PHY"));
    // Mode absent from EDID.
    let only_1440 = test_edid(&[Mode::MODE_1440P60], Some(600));
    let err = validate_link(&Mode::MODE_1080P60, &only_1440, true, true, 8).unwrap_err();
    assert!(err.contains("not supported"));
    // Empty EDID modes.
    let empty = test_edid(&[], None);
    let err = validate_link(&Mode::MODE_1080P60, &empty, true, true, 8).unwrap_err();
    assert!(err.contains("edid"));
    // Sink max TMDS 300 MHz: 1080p60 fits, 4K60 doesn't.
    let limited = test_edid(&[Mode::MODE_1080P60, Mode::MODE_4K60], Some(300));
    assert!(validate_link(&Mode::MODE_1080P60, &limited, true, true, 8).is_ok());
    let err = validate_link(&Mode::MODE_4K60, &limited, true, true, 8).unwrap_err();
    assert!(err.contains("sink"));
    // Invalid bpc.
    let err = validate_link(&Mode::MODE_1080P60, &edid, true, true, 9).unwrap_err();
    assert!(err.contains("bpc"));
    // 8K / FRL-only modes are rejected explicitly.
    let eight_k = Mode {
        pixel_clock_khz: 1_188_000,
        hactive: 7680,
        hfp: 176,
        hsync: 88,
        hbp: 296,
        vactive: 4320,
        vfp: 8,
        vsync: 10,
        vbp: 72,
        hsync_pos: true,
        vsync_pos: true,
        interlaced: false,
        vic: 0,
    };
    let err = validate_link(&eight_k, &edid, true, true, 8).unwrap_err();
    assert!(err.contains("8K") || err.contains("FRL") || err.contains("600"));
    // Interlaced.
    let mut interlaced = Mode::MODE_1080P60;
    interlaced.interlaced = true;
    assert!(validate_link(&interlaced, &edid, true, true, 8).is_err());
}

fn assert_eq_ok(result: &Result<u64>, expected: u64) {
    assert_eq!(*result.as_ref().unwrap(), expected);
}

#[test]
fn hdptx_ropll_configs_cover_1080p_1440p_and_4k() {
    let c = tmds_ropll_config(148_500_000).expect("1080p60");
    assert_eq!(
        c,
        RoplConfig {
            pms_mdiv: 123,
            pms_mdiv_afc: 123,
            pms_pdiv: 1,
            pms_refdiv: 1,
            pms_sdiv: 3,
            sdm_en: 1,
            sdm_deno: 4,
            sdm_num_sign: 0,
            sdm_num: 3,
            sdc_n: 5,
            sdc_num: 5,
            sdc_deno: 16,
        }
    );
    let c = tmds_ropll_config(241_500_000).expect("1440p60 calc");
    assert_eq!(
        c,
        RoplConfig {
            pms_mdiv: 101,
            pms_mdiv_afc: 101,
            pms_pdiv: 1,
            pms_refdiv: 1,
            pms_sdiv: 1,
            sdm_en: 1,
            sdm_deno: 13,
            sdm_num_sign: 1,
            sdm_num: 6,
            sdc_n: 5,
            sdc_num: 3,
            sdc_deno: 13,
        }
    );
    let c = tmds_ropll_config(297_000_000).expect("4k30");
    assert_eq!((c.pms_mdiv, c.pms_sdiv, c.sdm_deno, c.sdm_num, c.sdc_deno), (124, 1, 62, 16, 1));
    let c = tmds_ropll_config(594_000_000).expect("4k60");
    assert_eq!(
        (c.pms_mdiv, c.pms_sdiv, c.sdm_en, c.sdm_deno, c.sdm_num_sign, c.sdm_num, c.sdc_n, c.sdc_num, c.sdc_deno),
        (124, 0, 1, 62, 1, 16, 5, 0, 1)
    );
    assert!(tmds_ropll_config(0).is_err());
    assert!(tmds_ropll_config(601_000_000).is_err());
    assert!(tmds_ropll_config(1_188_000_000).is_err());
}

#[test]
fn hdptx_1080p60_enable_sequence_and_register_values() {
    let (mut phy, mmio, grf, events) = setup_phy(0x0F);
    assert!(phy.clock_ready());
    assert!(phy.link_locked());
    phy.enable_tmds(148_500_000, 8).expect("enable PHY");
    assert_eq!(phy.status(), 0x0F);

    // ROPLL programming from the mainline 148.5 MHz row.
    assert_eq!(mmio.reg(hdptx_off(0x51)), 123);
    assert_eq!(mmio.reg(hdptx_off(0x55)), 123);
    assert_eq!(mmio.reg(hdptx_off(0x59)), 0x11);
    assert_eq!(mmio.reg(hdptx_off(0x5a)), 0x30);
    assert_eq!(mmio.reg(hdptx_off(0x5e)) & 0xC0, 0x40);
    assert_eq!(mmio.reg(hdptx_off(0x60)), 4);
    assert_eq!(mmio.reg(hdptx_off(0x64)) & 0x08, 0);
    assert_eq!(mmio.reg(hdptx_off(0x65)), 3);
    assert_eq!(mmio.reg(hdptx_off(0x69)) & 0x07, 5);
    assert_eq!(mmio.reg(hdptx_off(0x6c)) & 0x3f, 5);
    assert_eq!(mmio.reg(hdptx_off(0x70)) & 0x3f, 16);
    assert_eq!(mmio.reg(hdptx_off(0x86)) & 0xf0, 0x30);
    assert_eq!(mmio.reg(hdptx_off(0x86)) & 0x0e, 0);
    assert_eq!(mmio.reg(hdptx_off(0x86)) & 0x01, 1);

    // TMDS init sequences (spot checks across common/TMDS/lane tables).
    assert_eq!(mmio.reg(hdptx_off(0x0009)), 0x0c);
    assert_eq!(mmio.reg(hdptx_off(0x000a)), 0x83);
    assert_eq!(mmio.reg(hdptx_off(0x0086)) & 0xf0, 0x30);
    assert_eq!(mmio.reg(hdptx_off(0x009b)), 0x00);
    assert_eq!(mmio.reg(hdptx_off(0x0114)), 0x00);
    assert_eq!(mmio.reg(hdptx_off(0x0200)), 0x06);
    assert_eq!(mmio.reg(hdptx_off(0x0201)), 0x07, "148.5 MHz uses low-rate LNTOP seq");
    assert_eq!(mmio.reg(hdptx_off(0x0202)), 0xc1);
    assert_eq!(mmio.reg(hdptx_off(0x0206)), 0x07);
    assert_eq!(mmio.reg(hdptx_off(0x0207)), 0x0f);
    assert_eq!(mmio.reg(hdptx_off(0x0303)), 0x2f);
    assert_eq!(mmio.reg(hdptx_off(0x0306)), 0x1c);
    assert_eq!(mmio.reg(hdptx_off(0x031e)), 0x02);
    assert_eq!(mmio.reg(hdptx_off(0x041e)), 0x02);
    assert_eq!(mmio.reg(hdptx_off(0x061e)), 0x0a);

    // HDPTX GRF write-mask sequence.
    let grf_writes = grf.writes(GRF_HDPTX_CON0);
    assert!(grf_writes.contains(&0x00E0_0000), "pll/bias/bgr off");
    assert!(grf_writes.contains(&0x0800_0000), "LC_REF_CLK_SEL=0");
    assert!(grf_writes.contains(&0x0060_0060), "bias+bgr on");
    assert!(grf_writes.contains(&0x0080_0080), "pll enable");
    assert_eq!(grf_writes.last().copied(), Some(0x0060_0060));

    let reset_events: Vec<String> = events
        .borrow()
        .iter()
        .filter(|e| e.starts_with("reset:"))
        .cloned()
        .collect();
    assert_eq!(reset_events, vec![
        "reset:assert:apb".to_string(),
        "reset:deassert:apb".to_string(),
        "reset:assert:lane".to_string(),
        "reset:assert:cmn".to_string(),
        "reset:assert:init".to_string(),
        "reset:deassert:init".to_string(),
        "reset:deassert:cmn".to_string(),
        "reset:deassert:lane".to_string(),
    ]);
}

#[test]
fn hdptx_1440p_and_4k_tmds_register_values() {
    // 1440p60 via calculated ROPLL (241.5 MHz).
    let (mut phy, mmio, _grf, _events) = setup_phy(0x0F);
    phy.enable_tmds(241_500_000, 8).expect("1440p60 PHY");
    assert_eq!(mmio.reg(hdptx_off(0x51)), 101);
    assert_eq!(mmio.reg(hdptx_off(0x5a)), 0x10);
    assert_eq!(mmio.reg(hdptx_off(0x60)), 13);
    assert_eq!(mmio.reg(hdptx_off(0x64)) & 0x08, 0x08);
    assert_eq!(mmio.reg(hdptx_off(0x65)), 6);
    assert_eq!(mmio.reg(hdptx_off(0x6c)) & 0x3f, 3);
    assert_eq!(mmio.reg(hdptx_off(0x70)) & 0x3f, 13);
    assert_eq!(mmio.reg(hdptx_off(0x86)) & 0xf0, 0x10);
    assert_eq!(mmio.reg(hdptx_off(0x201)), 0x07, "241.5 MHz still low-rate LNTOP");

    // 4K30 (297 MHz) and 4K60 (594 MHz > 340 MHz uses high-rate LNTOP).
    for (rate, sdiv, high) in [(297_000_000u64, 0x10u32, false), (594_000_000, 0x00, true)] {
        let (mut phy, mmio, _grf, _events) = setup_phy(0x0F);
        phy.enable_tmds(rate, 8).expect("4K PHY");
        assert_eq!(mmio.reg(hdptx_off(0x51)), 124);
        assert_eq!(mmio.reg(hdptx_off(0x55)), 124);
        assert_eq!(mmio.reg(hdptx_off(0x5a)), sdiv);
        assert_eq!(mmio.reg(hdptx_off(0x60)), 62);
        assert_eq!(mmio.reg(hdptx_off(0x64)) & 0x08, 0x08);
        assert_eq!(mmio.reg(hdptx_off(0x65)), 16);
        assert_eq!(mmio.reg(hdptx_off(0x69)) & 0x07, 5);
        assert_eq!(mmio.reg(hdptx_off(0x6c)) & 0x3f, 0);
        assert_eq!(mmio.reg(hdptx_off(0x70)) & 0x3f, 1);
        assert_eq!(mmio.reg(hdptx_off(0x86)) & 0xf0, sdiv);
        assert_eq!(mmio.reg(hdptx_off(0x86)) & 0x01, 1);
        if high {
            assert_eq!(mmio.reg(hdptx_off(0x201)), 0x00);
            assert_eq!(mmio.reg(hdptx_off(0x203)), 0x0f);
            assert_eq!(mmio.reg(hdptx_off(0x204)), 0xff);
            assert_eq!(mmio.reg(hdptx_off(0x205)), 0xff);
        } else {
            assert_eq!(mmio.reg(hdptx_off(0x201)), 0x07);
        }
        assert_eq!(mmio.reg(hdptx_off(0x207)), 0x0f);
    }
}

#[test]
fn hdptx_lock_timeouts_and_disable_sequence() {
    // No PHY clock ready / lane lock bits -> clk-ready timeout.
    let (mut phy, _mmio, _grf, events) = setup_phy(0x00);
    let err = phy.enable_tmds(148_500_000, 8).unwrap_err();
    assert!(err.contains("timeout"), "unexpected: {err}");
    assert!(!events.borrow().is_empty());

    // Clock ready but lane not locked -> lane lock timeout.
    let (mut phy, _mmio, _grf, _events) = setup_phy(0x04);
    let err = phy.enable_tmds(148_500_000, 8).unwrap_err();
    assert!(err.contains("lane") || err.contains("timeout"), "unexpected: {err}");

    // Bad rate/bpc rejected before any reset/register programming.
    let (mut phy, mmio, _grf, events) = setup_phy(0x0F);
    assert!(phy.enable_tmds(0, 8).is_err());
    assert!(phy.enable_tmds(601_000_000, 8).is_err());
    assert!(phy.enable_tmds(148_500_000, 9).is_err());
    assert!(events.borrow().is_empty());
    assert!(mmio.writes(hdptx_off(0x51)).is_empty());

    // Disable sequence after a successful enable.
    phy.enable_tmds(148_500_000, 8).expect("enable");
    let events_after_enable = events.borrow().len();
    phy.disable().expect("disable");
    assert_eq!(mmio.reg(hdptx_off(0x207)), 0);
    assert_eq!(mmio.reg(hdptx_off(0x0300)), 0x82);
    assert_eq!(mmio.reg(hdptx_off(0x010f)), 0xc1);
    assert_eq!(mmio.reg(hdptx_off(0x0110)), 0x01);
    for base in [0x0301usize, 0x0401, 0x0501, 0x0601] {
        assert_eq!(mmio.reg(hdptx_off(base)), 0x80);
    }
    let grf_writes = _grf.writes(GRF_HDPTX_CON0);
    assert_eq!(grf_writes.last().copied(), Some(0x00E0_0000));
    let tail: Vec<String> = events.borrow()[events_after_enable..]
        .iter()
        .filter(|e| e.starts_with("reset:assert"))
        .cloned()
        .collect();
    assert_eq!(tail, vec![
        "reset:assert:apb".to_string(),
        "reset:assert:lane".to_string(),
        "reset:assert:cmn".to_string(),
        "reset:assert:init".to_string(),
    ]);
}

#[test]
fn bring_up_tmds_1080p60_sequence_and_avi_registers() {
    let (mut qp, mmio, _sys, _vo) = setup_hdmi(0);
    qp.init().unwrap();
    connect(&mut qp, 0);
    let edid = edid::parse(&realistic_edid()).expect("edid");
    let (mut phy, phy_mmio, _grf, events) = setup_phy(0x0F);
    let mut link = MockLink { events: events.clone(), fail_configure: false };

    let validated = qp
        .bring_up(&Mode::MODE_1080P60, &edid, 8, &mut phy, &mut link)
        .expect("bring up 1080p60");
    assert_eq!(validated.tmds_char_rate_hz, 148_500_000);
    assert!(!validated.scrambler_required);
    assert_eq!(qp.state(), HdmiState::Active);

    // Ordering invariant: VOP2 link configured before HDPTX PHY resets/regs.
    let ev = events.borrow().clone();
    assert_eq!(ev[0], "link.configure:148500000:8");
    assert!(ev[1].starts_with("reset:assert:apb"));
    assert!(ev.iter().any(|e| e == "reset:deassert:lane"));

    // PHY actually programmed at 148.5 MHz.
    assert_eq!(phy_mmio.reg(hdptx_off(0x51)), 123);
    assert_eq!(phy_mmio.reg(hdptx_off(0x207)), 0x0f);

    // HDMI QP native HDMI/TMDS setup.
    assert_eq!(mmio.reg(HDCP2LOGIC_CONFIG0) & 1, 1, "HDCP2 bypass");
    assert_eq!(mmio.reg(LINK_CONFIG0) & 0x11, 0, "HDMI TMDS, not DVI/FRL");
    assert_eq!(mmio.reg(PKT_AVI_CONTENTS0), 0x000D_0200);
    assert_eq!(mmio.reg(PKT_AVI_CONTENTS0 + 4), 0x08A8_109F);
    assert_eq!(mmio.reg(PKT_AVI_CONTENTS0 + 8), 0x0000_0010);
    assert_eq!(mmio.reg(PKT_AVI_CONTENTS0 + 12), 0);
    assert_eq!(mmio.reg(PKT_AVI_CONTENTS0 + 16), 0);
    assert_eq!(mmio.reg(PKTSCHED_PKT_CONFIG1) & (1 << 12), 0);
    assert_eq!(mmio.reg(PKTSCHED_PKT_EN) & ((1 << 13) | (1 << 3)), (1 << 13) | (1 << 3));
    assert_eq!(mmio.reg(SCRAMB_CONFIG0), 0, "no scrambling below 340 MHz");
}

#[test]
fn bring_up_4k60_uses_scrambling_and_vic97() {
    let (mut qp, mmio, _sys, _vo) = setup_hdmi(0);
    qp.init().unwrap();
    connect(&mut qp, 0);
    let edid = test_edid(&[Mode::MODE_1080P60, Mode::MODE_4K60], Some(600));
    let (mut phy, _phy_mmio, _grf, events) = setup_phy(0x0F);
    let mut link = MockLink { events: events.clone(), fail_configure: false };
    let validated = qp
        .bring_up(&Mode::MODE_4K60, &edid, 8, &mut phy, &mut link)
        .expect("bring up 4K60");
    assert_eq!(validated.tmds_char_rate_hz, 594_000_000);
    assert!(validated.scrambler_required);
    assert_eq!(mmio.reg(SCRAMB_CONFIG0), 1);
    let avi_pkt = AviInfoFrame::for_mode(&Mode::MODE_4K60).encode();
    assert_eq!(avi_pkt[7], 97);
    assert_eq!(
        mmio.reg(PKT_AVI_CONTENTS0 + 4),
        u32::from_le_bytes([avi_pkt[3], avi_pkt[4], avi_pkt[5], avi_pkt[6]])
    );
    assert!(events.borrow().iter().any(|e| e == "link.configure:594000000:8"));

    qp.disable(&mut phy, &mut link).expect("disable");
    assert_eq!(mmio.reg(SCRAMB_CONFIG0), 0);
    assert_eq!(mmio.reg(PKTSCHED_PKT_EN) & ((1 << 13) | (1 << 3)), 0);
    assert_eq!(qp.state(), HdmiState::Connected);
}

#[test]
fn bring_up_failure_paths_fail_closed() {
    // PHY lock timeout aborts link and never enables AVI infoframe.
    let (mut qp, mmio, _sys, _vo) = setup_hdmi(0);
    qp.init().unwrap();
    connect(&mut qp, 0);
    let edid = test_edid(&[Mode::MODE_1080P60], Some(600));
    let (mut phy, _phy_mmio, _grf, events) = setup_phy(0x00);
    let mut link = MockLink { events: events.clone(), fail_configure: false };
    let err = qp.bring_up(&Mode::MODE_1080P60, &edid, 8, &mut phy, &mut link).unwrap_err();
    assert!(err.contains("timeout"), "unexpected: {err}");
    assert_ne!(qp.state(), HdmiState::Active);
    assert!(events.borrow().iter().any(|e| e == "link.disable"));
    assert_eq!(mmio.reg(PKTSCHED_PKT_EN) & ((1 << 13) | (1 << 3)), 0);
    assert!(mmio.writes(PKT_AVI_CONTENTS0).is_empty());

    // Link configure failure aborts before touching the PHY.
    let (mut qp, _mmio, _sys, _vo) = setup_hdmi(0);
    qp.init().unwrap();
    connect(&mut qp, 0);
    let (mut phy, phy_mmio, _grf, events) = setup_phy(0x0F);
    let mut link = MockLink { events: events.clone(), fail_configure: true };
    assert!(qp.bring_up(&Mode::MODE_1080P60, &edid, 8, &mut phy, &mut link).is_err());
    assert!(phy_mmio.writes(hdptx_off(0x51)).is_empty());
    assert!(events.borrow().iter().any(|e| e == "link.disable"));

    // Validation failure (8K) fails before link or PHY programming.
    let (mut qp, mmio, _sys, _vo) = setup_hdmi(0);
    qp.init().unwrap();
    connect(&mut qp, 0);
    let (mut phy, phy_mmio, _grf, events) = setup_phy(0x0F);
    let mut link = MockLink { events: events.clone(), fail_configure: false };
    let eight_k = Mode {
        pixel_clock_khz: 1_188_000,
        hactive: 7680,
        hfp: 176,
        hsync: 88,
        hbp: 296,
        vactive: 4320,
        vfp: 8,
        vsync: 10,
        vbp: 72,
        hsync_pos: true,
        vsync_pos: true,
        interlaced: false,
        vic: 0,
    };
    assert!(qp.bring_up(&eight_k, &edid, 8, &mut phy, &mut link).is_err());
    assert!(!events.borrow().iter().any(|e| e.starts_with("link.configure")));
    assert!(phy_mmio.writes(hdptx_off(0x51)).is_empty());
    assert!(mmio.writes(PKT_AVI_CONTENTS0).is_empty());
}
