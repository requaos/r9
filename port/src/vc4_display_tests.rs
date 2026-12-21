//! Mock Mmio32 tests for the BCM2711 VC4 display pipeline.

use core::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

use crate::vc4_display::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Read(usize),
    Write(usize, u32),
}

struct MockMmio {
    regs: RefCell<BTreeMap<usize, u32>>,
    w1c_regs: Vec<usize>,
    log: RefCell<Vec<Op>>,
}

impl MockMmio {
    fn new() -> Self {
        Self {
            regs: RefCell::new(BTreeMap::new()),
            w1c_regs: Vec::new(),
            log: RefCell::new(Vec::new()),
        }
    }

    fn with_w1c(w1c_regs: &[usize]) -> Self {
        Self {
            regs: RefCell::new(BTreeMap::new()),
            w1c_regs: w1c_regs.to_vec(),
            log: RefCell::new(Vec::new()),
        }
    }

    fn set_reg(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, val);
    }

    fn reg(&self, off: usize) -> u32 {
        *self.regs.borrow().get(&off).unwrap_or(&0)
    }

    fn log(&self) -> Vec<Op> {
        self.log.borrow().clone()
    }

    fn clear_log(&self) {
        self.log.borrow_mut().clear();
    }
}

impl Mmio32 for MockMmio {
    fn read32(&self, off: usize) -> u32 {
        self.log.borrow_mut().push(Op::Read(off));
        self.reg(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.log.borrow_mut().push(Op::Write(off, val));
        let mut regs = self.regs.borrow_mut();
        if self.w1c_regs.contains(&off) {
            let cur = *regs.get(&off).unwrap_or(&0);
            regs.insert(off, cur & !val);
        } else {
            regs.insert(off, val);
        }
    }
}

struct MockDdc {
    regs: RefCell<BTreeMap<usize, u32>>,
    rx_fifo: RefCell<VecDeque<u8>>,
    nack: bool,
    log: RefCell<Vec<Op>>,
}

impl MockDdc {
    fn new(edid: &[u8]) -> Self {
        Self {
            regs: RefCell::new(BTreeMap::new()),
            rx_fifo: RefCell::new(edid.iter().copied().collect()),
            nack: false,
            log: RefCell::new(Vec::new()),
        }
    }

    fn with_nack() -> Self {
        Self {
            regs: RefCell::new(BTreeMap::new()),
            rx_fifo: RefCell::new(VecDeque::new()),
            nack: true,
            log: RefCell::new(Vec::new()),
        }
    }
}

impl Mmio32 for MockDdc {
    fn read32(&self, off: usize) -> u32 {
        self.log.borrow_mut().push(Op::Read(off));
        match off {
            BSC_S => {
                if self.nack {
                    return BSC_S_ERR;
                }
                let mut st = *self.regs.borrow().get(&BSC_S).unwrap_or(&0);
                if !self.rx_fifo.borrow().is_empty() {
                    st |= BSC_S_RXD;
                }
                st
            }
            BSC_FIFO => u32::from(self.rx_fifo.borrow_mut().pop_front().unwrap_or(0)),
            _ => *self.regs.borrow().get(&off).unwrap_or(&0),
        }
    }

    fn write32(&self, off: usize, val: u32) {
        self.log.borrow_mut().push(Op::Write(off, val));
        let mut regs = self.regs.borrow_mut();
        if off == BSC_S {
            let cur = *regs.get(&BSC_S).unwrap_or(&0);
            regs.insert(BSC_S, cur & !val);
            return;
        }
        regs.insert(off, val);
        if off == BSC_C && (val & BSC_C_ST != 0) {
            let cur = *regs.get(&BSC_S).unwrap_or(&0);
            regs.insert(BSC_S, cur | BSC_S_DONE);
        }
    }
}

fn build_edid_with_dtd(mode: &VideoMode) -> [u8; EDID_BLOCK_LEN] {
    let mut block = [0u8; EDID_BLOCK_LEN];
    block[..8].copy_from_slice(&EDID_HEADER);
    // Manufacturer "RPI": R=18, P=16, I=9 -> (18<<10)|(16<<5)|9 = 0x4A09.
    let mfg: u16 = (18 << 10) | (16 << 5) | 9;
    block[8..10].copy_from_slice(&mfg.to_be_bytes());
    block[10..12].copy_from_slice(&0x1234u16.to_le_bytes());
    block[18] = 1;
    block[19] = 4;
    block[126] = 1;

    let hblank = mode.hfp + mode.hsync + mode.hbp;
    let vblank = mode.vfp + mode.vsync + mode.vbp;
    let pclk_10khz = (mode.pixel_clock_khz / 10) as u16;
    let dtd = &mut block[54..72];
    dtd[0..2].copy_from_slice(&pclk_10khz.to_le_bytes());
    dtd[2] = (mode.hactive & 0xFF) as u8;
    dtd[3] = (hblank & 0xFF) as u8;
    dtd[4] = (((mode.hactive >> 8) as u8) << 4) | ((hblank >> 8) as u8 & 0x0F);
    dtd[5] = (mode.vactive & 0xFF) as u8;
    dtd[6] = (vblank & 0xFF) as u8;
    dtd[7] = (((mode.vactive >> 8) as u8) << 4) | ((vblank >> 8) as u8 & 0x0F);
    dtd[8] = (mode.hfp & 0xFF) as u8;
    dtd[9] = (mode.hsync & 0xFF) as u8;
    dtd[10] = (((mode.vfp & 0x0F) as u8) << 4) | ((mode.vsync & 0x0F) as u8);
    dtd[11] = ((((mode.hfp >> 8) & 0x03) as u8) << 6)
        | ((((mode.hsync >> 8) & 0x03) as u8) << 4)
        | ((((mode.vfp >> 4) & 0x03) as u8) << 2)
        | (((mode.vsync >> 4) & 0x03) as u8);
    let mut flags = 0x18u8;
    if mode.vsync_pos {
        flags |= 0x04;
    }
    if mode.hsync_pos {
        flags |= 0x02;
    }
    dtd[17] = flags;

    let sum = block[..127].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    block[127] = 0u8.wrapping_sub(sum);
    block
}

// ---------------------------------------------------------------------------
// HVS Display List & Channel Tests
// ---------------------------------------------------------------------------

#[test]
fn hvs_dlist_single_plane_formats_and_commit() {
    let plane = HvsPlane::new(100, 50, 1920, 1080, PixelFormat::Xrgb8888, 0x3E40_0000, 1920 * 4);
    let mut builder = DlistBuilder::new();
    builder.push_plane(&plane).unwrap();
    assert_eq!(builder.plane_count(), 1);
    let words = builder.finish();

    assert_eq!(words.len(), HVS_PLANE_WORDS + 1);
    let expected_ctl0 = SCALER_CTL0_VALID
        | (6 << SCALER_CTL0_SIZE_SHIFT)
        | (AlphaMode::Fixed.bits() << SCALER_CTL0_ALPHA_MODE_SHIFT)
        | (SCALER_CTL0_ORDER_ABGR << SCALER_CTL0_ORDER_SHIFT)
        | SCALER_CTL0_UNITY
        | SCALER_CTL0_FORMAT_RGBA8888;
    let expected_pos0 = (0xFF << SCALER_POS0_FIXED_ALPHA_SHIFT)
        | (50 << SCALER_POS0_START_Y_SHIFT)
        | 100;
    let expected_pos2 = (AlphaMode::Fixed.bits() << SCALER_POS2_ALPHA_MODE_SHIFT)
        | (1080 << SCALER_POS2_HEIGHT_SHIFT)
        | 1920;

    assert_eq!(words[0], expected_ctl0);
    assert_eq!(words[1], expected_pos0);
    assert_eq!(words[2], expected_pos2);
    assert_eq!(words[3], 0);
    assert_eq!(words[4], 0x3E40_0000);
    assert_eq!(words[5], 1920 * 4);
    assert_eq!(words[6], SCALER_CTL0_END);

    // Commit to HVS SRAM at word offset 16 and bind channel 1.
    let mock = MockMmio::new();
    let hvs = Hvs::new(&mock);
    hvs.commit_dlist(1, 16, &words).unwrap();

    for (i, &w) in words.iter().enumerate() {
        assert_eq!(mock.reg(HVS_DLIST_OFFSET + (16 + i) * 4), w);
    }
    assert_eq!(mock.reg(SCALER_DISPLIST1), 16);
    assert_eq!(mock.log().last(), Some(&Op::Write(SCALER_DISPLIST1, 16)));
}

#[test]
fn hvs_dlist_multi_plane_rio_scene_and_alpha_modes() {
    let bg = HvsPlane::new(0, 0, 1920, 1080, PixelFormat::Xrgb8888, 0x1000_0000, 1920 * 4);
    let mut win = HvsPlane::new(120, 80, 640, 480, PixelFormat::Argb8888, 0x1100_0000, 640 * 4);
    win.premult = true;
    let status = HvsPlane::new(0, 1040, 1920, 40, PixelFormat::Rgb565, 0x1200_0000, 1920 * 2);

    let mut builder = DlistBuilder::new();
    builder
        .push_plane(&bg)
        .unwrap()
        .push_plane(&win)
        .unwrap()
        .push_plane(&status)
        .unwrap();
    assert_eq!(builder.plane_count(), 3);
    let dlist = builder.finish();

    assert_eq!(dlist.len(), 3 * HVS_PLANE_WORDS + 1);
    assert_eq!(*dlist.last().unwrap(), SCALER_CTL0_END);

    // Plane 1 (ARGB8888 with pipeline alpha + premult).
    let win_words = &dlist[HVS_PLANE_WORDS..2 * HVS_PLANE_WORDS];
    assert_eq!(
        (win_words[0] >> SCALER_CTL0_ALPHA_MODE_SHIFT) & 0x3,
        AlphaMode::Pipeline.bits()
    );
    assert_ne!(win_words[2] & SCALER_POS2_ALPHA_PREMULT, 0);
    assert_eq!(win_words[4], 0x1100_0000);
    assert_eq!(win_words[5], 640 * 4);

    // Plane 2 (RGB565).
    let st_words = &dlist[2 * HVS_PLANE_WORDS..3 * HVS_PLANE_WORDS];
    assert_eq!(st_words[0] & 0xF, SCALER_CTL0_FORMAT_RGB565);
    assert_eq!((st_words[0] >> SCALER_CTL0_ORDER_SHIFT) & 0x3, SCALER_CTL0_ORDER_RGBA);
    assert_eq!(st_words[4], 0x1200_0000);
    assert_eq!(st_words[5], 1920 * 2);

    let mock = MockMmio::new();
    let hvs = Hvs::new(&mock);
    hvs.commit_dlist(0, 0, &dlist).unwrap();
    assert_eq!(mock.reg(SCALER_DISPLIST0), 0);
    assert_eq!(mock.reg(HVS_DLIST_OFFSET + 3 * HVS_PLANE_WORDS * 4), SCALER_CTL0_END);
}

#[test]
fn hvs_channel_config_status_eof_irq_and_errors() {
    let mock = MockMmio::with_w1c(&[SCALER_DISPSTAT]);
    let hvs = Hvs::new(&mock);

    hvs.enable();
    assert_ne!(mock.reg(SCALER_DISPCTRL) & SCALER_DISPCTRL_ENABLE, 0);

    hvs.configure_channel(2, 3840, 2160, 0x0011_2233, true).unwrap();
    assert_eq!(mock.reg(SCALER_DISPBKGND2), SCALER_DISPBKGND_FILL | 0x0011_2233);
    assert_eq!(
        mock.reg(SCALER_DISPCTRL2),
        SCALER_DISPCTRLX_ENABLE | (3840 << SCALER_DISPCTRLX_WIDTH_SHIFT) | 2160
    );

    // Status decode on channel 2.
    mock.set_reg(
        SCALER_DISPSTAT2,
        (2 << SCALER_DISPSTATX_MODE_SHIFT)
            | SCALER_DISPSTATX_EMPTY
            | (17 << SCALER_DISPSTATX_FRAME_COUNT_SHIFT)
            | 512,
    );
    let st = hvs.channel_status(2).unwrap();
    assert_eq!(
        st,
        HvsChannelStatus { mode: 2, full: false, empty: true, frame_count: 17, line: 512 }
    );

    // EOF IRQ enable / pending / W1C ack.
    hvs.enable_eof_irq(2, true).unwrap();
    assert_ne!(mock.reg(SCALER_DISPCTRL) & scaler_eof_irq_bit(2), 0);
    mock.set_reg(SCALER_DISPSTAT, scaler_eof_irq_bit(2) | scaler_eof_irq_bit(0));
    assert!(hvs.eof_irq_pending(2).unwrap());
    hvs.ack_eof_irq(2).unwrap();
    assert!(!hvs.eof_irq_pending(2).unwrap());
    assert!(hvs.eof_irq_pending(0).unwrap());

    hvs.disable_channel(2).unwrap();
    assert_eq!(mock.reg(SCALER_DISPCTRL2), SCALER_DISPCTRLX_RESET);

    // Validation errors.
    assert!(hvs.configure_channel(3, 1920, 1080, 0, false).is_err());
    assert!(hvs.configure_channel(0, 0, 1080, 0, false).is_err());
    assert!(hvs.commit_dlist(0, 0, &[SCALER_CTL0_VALID]).is_err());
    assert!(hvs.commit_dlist(0, HVS_DLIST_WORDS as u32, &[SCALER_CTL0_END]).is_err());

    let bad_pitch = HvsPlane::new(0, 0, 100, 100, PixelFormat::Xrgb8888, 0x1000, 100);
    assert!(bad_pitch.encode().is_err());
    let zero_dim = HvsPlane::new(0, 0, 0, 100, PixelFormat::Rgb565, 0x1000, 200);
    assert!(zero_dim.encode().is_err());
}

// ---------------------------------------------------------------------------
// PixelValve Timing & VSYNC IRQ Tests
// ---------------------------------------------------------------------------

#[test]
fn pixelvalve_timings_1080p60_720p60_4k30() {
    assert_eq!(VideoMode::MODE_1080P60.htotal(), 2200);
    assert_eq!(VideoMode::MODE_1080P60.vtotal(), 1125);
    assert_eq!(VideoMode::MODE_1080P60.refresh_hz(), 60);
    let t1080 = VideoMode::MODE_1080P60.pv_timings().unwrap();
    assert_eq!(t1080.horza, (148 << 16) | 44);
    assert_eq!(t1080.horzb, (88 << 16) | 1920);
    assert_eq!(t1080.verta, (36 << 16) | 5);
    assert_eq!(t1080.vertb, (4 << 16) | 1080);
    assert_eq!(t1080.hact_act, 1920);

    assert_eq!(VideoMode::MODE_720P60.htotal(), 1650);
    assert_eq!(VideoMode::MODE_720P60.vtotal(), 750);
    assert_eq!(VideoMode::MODE_720P60.refresh_hz(), 60);
    let t720 = VideoMode::MODE_720P60.pv_timings().unwrap();
    assert_eq!(t720.horza, (220 << 16) | 40);
    assert_eq!(t720.horzb, (110 << 16) | 1280);
    assert_eq!(t720.verta, (20 << 16) | 5);
    assert_eq!(t720.vertb, (5 << 16) | 720);
    assert_eq!(t720.hact_act, 1280);

    assert_eq!(VideoMode::MODE_4K30.htotal(), 4400);
    assert_eq!(VideoMode::MODE_4K30.vtotal(), 2250);
    assert_eq!(VideoMode::MODE_4K30.refresh_hz(), 30);
    let t4k = VideoMode::MODE_4K30.pv_timings().unwrap();
    assert_eq!(t4k.horza, (296 << 16) | 88);
    assert_eq!(t4k.horzb, (176 << 16) | 3840);
    assert_eq!(t4k.verta, (72 << 16) | 10);
    assert_eq!(t4k.vertb, (8 << 16) | 2160);
    assert_eq!(t4k.hact_act, 3840);

    let mock = MockMmio::new();
    let pv = PixelValve::new(&mock);
    let programmed = pv.configure(&VideoMode::MODE_1080P60, 1).unwrap();
    assert_eq!(programmed, t1080);
    assert_eq!(mock.reg(PV_HORZA), t1080.horza);
    assert_eq!(mock.reg(PV_HORZB), t1080.horzb);
    assert_eq!(mock.reg(PV_VERTA), t1080.verta);
    assert_eq!(mock.reg(PV_VERTB), t1080.vertb);
    assert_eq!(mock.reg(PV_HACT_ACT), 1920);
    assert_eq!(
        mock.reg(PV_CONTROL),
        PV_CONTROL_EN | PV_CONTROL_CLK_MUX_EN | PV_CONTROL_WAIT_HSTART | (1 << PV_CONTROL_CLK_SELECT_SHIFT)
    );
    assert_eq!(mock.reg(PV_V_CONTROL), PV_VCONTROL_VIDEN | PV_VCONTROL_CONTINUOUS);

    assert!(pv.configure(&VideoMode::MODE_720P60, 4).is_err());

    pv.disable();
    assert_eq!(mock.reg(PV_V_CONTROL), 0);
    assert_eq!(mock.reg(PV_CONTROL) & PV_CONTROL_EN, 0);
}

#[test]
fn pixelvalve_vsync_irq_enable_and_ack() {
    let mock = MockMmio::with_w1c(&[PV_INTSTAT]);
    let pv = PixelValve::new(&mock);

    pv.enable_vsync_irq(true);
    assert_eq!(mock.reg(PV_INTEN), PV_INT_VFP_START);

    assert!(!pv.vsync_irq_pending());
    assert_eq!(pv.ack_vsync_irq(), 0);

    // Raise VFP_START alongside IDLE; ack must clear only VFP_START.
    mock.set_reg(PV_INTSTAT, PV_INT_VFP_START | PV_INT_IDLE);
    mock.clear_log();
    assert!(pv.vsync_irq_pending());
    let acked = pv.ack_vsync_irq();
    assert_eq!(acked, PV_INT_VFP_START);
    assert_eq!(mock.reg(PV_INTSTAT), PV_INT_IDLE);
    assert!(!pv.vsync_irq_pending());
    assert_eq!(
        mock.log(),
        vec![
            Op::Read(PV_INTSTAT),
            Op::Read(PV_INTSTAT),
            Op::Write(PV_INTSTAT, PV_INT_VFP_START),
            Op::Read(PV_INTSTAT),
        ]
    );

    pv.enable_vsync_irq(false);
    assert_eq!(mock.reg(PV_INTEN), 0);
}

// ---------------------------------------------------------------------------
// HDMI Core, DDC/EDID, and AVI InfoFrame Tests
// ---------------------------------------------------------------------------

#[test]
fn hdmi_reset_hpd_and_timings() {
    let mock = MockMmio::new();
    mock.set_reg(HDMI_CORE_REV, 0x0002_0100);
    let hdmi = Hdmi::new(&mock);

    assert_eq!(hdmi.core_rev(), 0x0002_0100);
    assert!(!hdmi.is_connected());

    mock.set_reg(HDMI_HOTPLUG, HDMI_HOTPLUG_CONNECTED);
    assert!(hdmi.is_connected());

    mock.clear_log();
    hdmi.reset();
    assert_eq!(
        mock.log(),
        vec![
            Op::Write(
                HDMI_SW_RESET_CONTROL,
                HDMI_SW_RESET_HDMI | HDMI_SW_RESET_FORMAT_DETECT
            ),
            Op::Write(HDMI_SW_RESET_CONTROL, 0),
            Op::Write(HDMI_FIFO_CTL, HDMI_FIFO_CTL_MASTER_SLAVE_N),
        ]
    );

    hdmi.set_hdmi_mode(true);
    assert_ne!(mock.reg(HDMI_SCHEDULER_CONTROL) & HDMI_SCHEDULER_CONTROL_MODE_HDMI, 0);
    hdmi.configure_timings(&VideoMode::MODE_1080P60).unwrap();
    assert_eq!(
        mock.reg(HDMI_HORZA),
        1920 | HDMI_HORZA_HPOS | HDMI_HORZA_VPOS
    );
    assert_eq!(mock.reg(HDMI_HORZB), (148 << 20) | (44 << 10) | 88);
    assert_eq!(mock.reg(HDMI_VERTA0), (5 << 20) | (4 << 13) | 1080);
    assert_eq!(mock.reg(HDMI_VERTB0), 36);
}

#[test]
fn edid_checksum_dtd_parsing_and_ddc_read() {
    let edid_1080 = build_edid_with_dtd(&VideoMode::MODE_1080P60);
    assert!(edid_checksum_valid(&edid_1080));
    let info = parse_edid_base(&edid_1080).unwrap();
    assert_eq!(info.manufacturer, *b"RPI");
    assert_eq!(info.product_code, 0x1234);
    assert_eq!(info.version, 1);
    assert_eq!(info.revision, 4);
    assert_eq!(info.extensions, 1);

    let mut expected_1080 = VideoMode::MODE_1080P60;
    expected_1080.vic = 0;
    assert_eq!(info.preferred_mode, Some(expected_1080));

    // 4K30 exercises upper bits of active/blanking/porches.
    let edid_4k = build_edid_with_dtd(&VideoMode::MODE_4K30);
    let info_4k = parse_edid_base(&edid_4k).unwrap();
    let mut expected_4k = VideoMode::MODE_4K30;
    expected_4k.vic = 0;
    assert_eq!(info_4k.preferred_mode, Some(expected_4k));

    // Corrupted checksum fails.
    let mut bad_cksum = edid_1080;
    bad_cksum[50] ^= 0x01;
    assert!(!edid_checksum_valid(&bad_cksum));
    assert!(parse_edid_base(&bad_cksum).is_err());

    // Corrupted header fails.
    let mut bad_hdr = edid_1080;
    bad_hdr[0] = 0xAA;
    let sum = bad_hdr[..127].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    bad_hdr[127] = 0u8.wrapping_sub(sum);
    assert!(parse_edid_base(&bad_hdr).is_err());

    // Non-timing descriptor (pixel_clock == 0) yields None.
    assert_eq!(parse_edid_dtd(&[0u8; 18]), None);

    // Read 128-byte EDID over mock BSC DDC controller.
    let mock_ddc = MockDdc::new(&edid_1080);
    let ddc = DdcI2c::new(&mock_ddc);
    let read_back = ddc.read_edid_block0().unwrap();
    assert_eq!(read_back, edid_1080);
    assert_eq!(*mock_ddc.regs.borrow().get(&BSC_A).unwrap(), u32::from(EDID_I2C_ADDR));

    let nack_ddc = MockDdc::with_nack();
    assert!(DdcI2c::new(&nack_ddc).read_edid_block0().is_err());
}

#[test]
fn avi_infoframe_checksum_and_ram_write() {
    for mode in [VideoMode::MODE_1080P60, VideoMode::MODE_720P60, VideoMode::MODE_4K30] {
        let avi = AviInfoFrame::for_cea_mode(&mode);
        let pkt = avi.encode();
        assert_eq!(pkt[0], AVI_INFOFRAME_TYPE);
        assert_eq!(pkt[1], AVI_INFOFRAME_VERSION);
        assert_eq!(pkt[2], AVI_INFOFRAME_LENGTH);
        assert_eq!(pkt[7], mode.vic);
        assert!(avi_checksum_valid(&pkt));
        assert_eq!(pkt.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)), 0);

        let mut corrupted = pkt;
        corrupted[7] ^= 0x04;
        assert!(!avi_checksum_valid(&corrupted));
    }

    let hdmi_mmio = MockMmio::new();
    let ram_mmio = MockMmio::new();
    let hdmi = Hdmi::new(&hdmi_mmio);
    let avi = AviInfoFrame::for_cea_mode(&VideoMode::MODE_1080P60);
    let expected_words = avi.to_vc4_ram_words();

    hdmi.write_avi_infoframe(&ram_mmio, &avi);

    let slot_base = HDMI_PACKET_SLOT_AVI * HDMI_PACKET_SLOT_STRIDE;
    for (i, &w) in expected_words.iter().enumerate() {
        assert_eq!(ram_mmio.reg(slot_base + i * 4), w);
    }
    assert_eq!(
        hdmi_mmio.reg(HDMI_RAM_PACKET_CONFIG),
        HDMI_RAM_PACKET_ENABLE | HDMI_RAM_PACKET_AVI_BIT
    );
}
