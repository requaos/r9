use core::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::bcm2711_unicam::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    Read(usize, u32),
    Write(usize, u32),
    SyncForCpu(usize, usize),
}

struct MockRegs {
    regs: RefCell<BTreeMap<usize, u32>>,
    events: Rc<RefCell<Vec<Event>>>,
}

impl MockRegs {
    fn new(events: Rc<RefCell<Vec<Event>>>) -> Self {
        Self {
            regs: RefCell::new(BTreeMap::new()),
            events,
        }
    }

    fn set(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, val);
    }

    fn get(&self, off: usize) -> u32 {
        self.regs.borrow().get(&off).copied().unwrap_or(0)
    }

    fn writes(&self) -> Vec<(usize, u32)> {
        self.events
            .borrow()
            .iter()
            .filter_map(|ev| match *ev {
                Event::Write(off, val) => Some((off, val)),
                _ => None,
            })
            .collect()
    }
}

impl UnicamRegs for MockRegs {
    fn read32(&self, off: usize) -> u32 {
        let val = self.regs.borrow().get(&off).copied().unwrap_or(0);
        self.events.borrow_mut().push(Event::Read(off, val));
        val
    }

    fn write32(&self, off: usize, val: u32) {
        self.events.borrow_mut().push(Event::Write(off, val));
        if off == UNICAM_ISTA || off == UNICAM_STA {
            let mut map = self.regs.borrow_mut();
            let cur = map.get(&off).copied().unwrap_or(0);
            map.insert(off, cur & !val);
            return;
        }
        self.regs.borrow_mut().insert(off, val);
    }
}

struct MockDma {
    phys: [u64; BUFFER_SLOTS],
    len: [usize; BUFFER_SLOTS],
    events: Rc<RefCell<Vec<Event>>>,
}

impl MockDma {
    fn new(phys: [u64; BUFFER_SLOTS], len: [usize; BUFFER_SLOTS], events: Rc<RefCell<Vec<Event>>>) -> Self {
        Self { phys, len, events }
    }

    fn syncs(&self) -> Vec<(usize, usize)> {
        self.events
            .borrow()
            .iter()
            .filter_map(|ev| match *ev {
                Event::SyncForCpu(slot, len) => Some((slot, len)),
                _ => None,
            })
            .collect()
    }
}

impl UnicamDma for MockDma {
    fn buf_phys(&self, slot: usize) -> u64 {
        self.phys[slot]
    }

    fn buf_len(&self, slot: usize) -> usize {
        self.len[slot]
    }

    fn sync_for_cpu(&self, slot: usize, len: usize) {
        self.events.borrow_mut().push(Event::SyncForCpu(slot, len));
    }
}

const BUF0_PHYS: u64 = 0x1000_0000;
const BUF1_PHYS: u64 = 0x1040_0000;
const BUF_LEN: usize = 0x0040_0000;

fn setup_harness() -> (Rc<RefCell<Vec<Event>>>, Bcm2711Unicam<MockRegs, MockDma>) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new(Rc::clone(&events));
    let dma = MockDma::new([BUF0_PHYS, BUF1_PHYS], [BUF_LEN, BUF_LEN], Rc::clone(&events));
    (events, Bcm2711Unicam::new(regs, dma))
}

#[test]
fn dphy_power_up_and_two_lane_config() {
    let (events, mut unicam) = setup_harness();
    let cfg = CaptureConfig::new(Lanes::Two, PixelFormat::Raw10, 1920, 1080);

    unicam.start(&cfg).unwrap();
    assert!(unicam.is_streaming());
    assert_eq!(unicam.active_slot(), 0);
    assert_eq!(unicam.stride(), 2400);
    assert_eq!(unicam.frame_bytes(), 2400 * 1080);

    let writes = unicam.regs().writes();
    let pos = |off: usize, val: u32| {
        writes
            .iter()
            .position(|&(o, v)| o == off && v == val)
            .unwrap_or_else(|| panic!("missing write ({off:#x}, {val:#x})"))
    };

    // D-PHY analog power-up: hold analog reset while powering up bandgap/analog, then release reset.
    let idx_mem = pos(UNICAM_CTRL, CTRL_MEM);
    let idx_ana_rst = pos(UNICAM_ANA, ANA_AR | ANA_BIAS_DEFAULT);
    let idx_ana_run = pos(UNICAM_ANA, ANA_BIAS_DEFAULT);
    let idx_clk = pos(UNICAM_CLK, CLK_ENABLE_MASK);
    let idx_dat0 = pos(UNICAM_DAT0, DAT_ENABLE_MASK);
    let idx_dat1 = pos(UNICAM_DAT1, DAT_ENABLE_MASK);
    let idx_dat2 = pos(UNICAM_DAT2, DAT_DLPD);
    let idx_dat3 = pos(UNICAM_DAT3, DAT_DLPD);
    let idx_ictl = pos(UNICAM_ICTL, ICTL_FSIE | ICTL_FEIE | ICTL_IBOB);
    let idx_cpe = writes
        .iter()
        .position(|&(o, v)| o == UNICAM_CTRL && (v & (CTRL_CPE | CTRL_MEM | CTRL_SOE)) == (CTRL_CPE | CTRL_MEM | CTRL_SOE))
        .expect("missing final CTRL enable");

    assert!(idx_mem < idx_ana_rst);
    assert!(idx_ana_rst < idx_ana_run);
    assert!(idx_ana_run < idx_clk);
    assert!(idx_clk < idx_dat0);
    assert!(idx_dat0 < idx_dat1);
    assert!(idx_dat1 < idx_dat2);
    assert!(idx_dat2 < idx_dat3);
    assert!(idx_dat3 < idx_ictl);
    assert!(idx_ictl < idx_cpe);

    assert_eq!(unicam.regs().get(UNICAM_ANA), ANA_BIAS_DEFAULT);
    assert_eq!(unicam.regs().get(UNICAM_PRI), PRI_DEFAULT);
    assert_eq!(unicam.regs().get(UNICAM_CLT), CLT_DEFAULT);
    assert_eq!(unicam.regs().get(UNICAM_CLK), CLK_ENABLE_MASK);
    assert_eq!(unicam.regs().get(UNICAM_DAT0), DAT_ENABLE_MASK);
    assert_eq!(unicam.regs().get(UNICAM_DAT1), DAT_ENABLE_MASK);
    assert_eq!(unicam.regs().get(UNICAM_DAT2), DAT_DLPD);
    assert_eq!(unicam.regs().get(UNICAM_DAT3), DAT_DLPD);
    assert_eq!(unicam.regs().get(UNICAM_IDI0), u32::from(CSI2_DT_RAW10));
    assert_eq!(unicam.regs().get(UNICAM_IPIPE), IPIPE_PASSTHROUGH);
    assert_eq!(unicam.regs().get(UNICAM_IBLS), 2400);
    assert_eq!(unicam.regs().get(UNICAM_IBSA0), BUF0_PHYS as u32);
    assert_eq!(unicam.regs().get(UNICAM_IBEA0), (BUF0_PHYS + BUF_LEN as u64) as u32);
    assert!(unicam.dma().syncs().is_empty());
    assert!(!events.borrow().is_empty());
}

#[test]
fn one_lane_and_four_lane_config_with_non_continuous_clock() {
    let (_events, mut unicam) = setup_harness();
    let mut cfg = CaptureConfig::new(Lanes::Four, PixelFormat::Raw12, 1280, 720);
    cfg.non_continuous_clock = true;
    cfg.stop_on_error = false;
    cfg.line_int_count = 64;

    unicam.start(&cfg).unwrap();
    assert_eq!(unicam.regs().get(UNICAM_CLK), CLK_ENABLE_MASK | CLK_CLSTE);
    for &reg in &UNICAM_DAT_REGS {
        assert_eq!(unicam.regs().get(reg), DAT_ENABLE_MASK | DAT_DLSTE);
    }
    assert_eq!(unicam.regs().get(UNICAM_CTRL) & CTRL_SOE, 0);
    assert_eq!(
        unicam.regs().get(UNICAM_ICTL),
        ICTL_FSIE | ICTL_FEIE | ICTL_IBOB | (64 << ICTL_LCIE_SHIFT)
    );

    unicam.stop();

    let cfg1 = CaptureConfig::new(Lanes::One, PixelFormat::Raw8, 640, 480);
    unicam.start(&cfg1).unwrap();
    assert_eq!(unicam.regs().get(UNICAM_DAT0), DAT_ENABLE_MASK);
    assert_eq!(unicam.regs().get(UNICAM_DAT1), DAT_DLPD);
    assert_eq!(unicam.regs().get(UNICAM_DAT2), DAT_DLPD);
    assert_eq!(unicam.regs().get(UNICAM_DAT3), DAT_DLPD);

    assert_eq!(Lanes::from_count(1), Ok(Lanes::One));
    assert_eq!(Lanes::from_count(2), Ok(Lanes::Two));
    assert_eq!(Lanes::from_count(4), Ok(Lanes::Four));
    assert!(Lanes::from_count(0).is_err());
    assert!(Lanes::from_count(3).is_err());
    assert!(Lanes::from_count(8).is_err());
}

#[test]
fn csi2_data_types_and_stride_calculation() {
    let cases = [
        (PixelFormat::Raw8, 0x2A),
        (PixelFormat::Raw10, 0x2B),
        (PixelFormat::Raw12, 0x2C),
        (PixelFormat::Yuv422, 0x1E),
        (PixelFormat::Rgb888, 0x24),
    ];
    for (fmt, dt) in cases {
        assert_eq!(fmt.csi2_data_type(), dt);
        assert_eq!(PixelFormat::from_csi2_data_type(dt), Ok(fmt));
        assert_eq!(idi0_encode(0, fmt), Ok(u32::from(dt)));
        assert_eq!(idi0_encode(3, fmt), Ok((3 << 6) | u32::from(dt)));
    }
    assert!(PixelFormat::from_csi2_data_type(0x3F).is_err());
    assert!(idi0_encode(4, PixelFormat::Raw10).is_err());

    // RAW10 packs 4 pixels into 5 bytes.
    assert_eq!(PixelFormat::Raw10.packed_line_bytes(4), Ok(5));
    assert_eq!(PixelFormat::Raw10.packed_line_bytes(5), Ok(10));
    assert_eq!(PixelFormat::Raw10.packed_line_bytes(8), Ok(10));
    assert_eq!(PixelFormat::Raw10.packed_line_bytes(1920), Ok(2400));
    assert_eq!(PixelFormat::Raw10.packed_line_bytes(3280), Ok(4100));

    // Aligned line strides (16-byte DMA burst alignment and unaligned 1-byte check).
    assert_eq!(PixelFormat::Raw10.line_stride(4, 1), Ok(5));
    assert_eq!(PixelFormat::Raw10.line_stride(4, UNICAM_STRIDE_ALIGN), Ok(16));
    assert_eq!(PixelFormat::Raw10.line_stride(1920, UNICAM_STRIDE_ALIGN), Ok(2400));
    assert_eq!(PixelFormat::Raw10.line_stride(3280, UNICAM_STRIDE_ALIGN), Ok(4112));
    assert_eq!(PixelFormat::Raw10.frame_size(1920, 1080, UNICAM_STRIDE_ALIGN), Ok(2_592_000));

    // Other CSI-2 formats.
    assert_eq!(PixelFormat::Raw8.packed_line_bytes(640), Ok(640));
    assert_eq!(PixelFormat::Raw12.packed_line_bytes(2), Ok(3));
    assert_eq!(PixelFormat::Raw12.packed_line_bytes(1920), Ok(2880));
    assert_eq!(PixelFormat::Yuv422.packed_line_bytes(1280), Ok(2560));
    assert_eq!(PixelFormat::Rgb888.packed_line_bytes(640), Ok(1920));

    assert!(PixelFormat::Raw10.packed_line_bytes(0).is_err());
    assert!(PixelFormat::Raw10.line_stride(1920, 0).is_err());
    assert!(PixelFormat::Raw10.line_stride(1920, 12).is_err());
    assert!(PixelFormat::Raw10.frame_size(1920, 0, UNICAM_STRIDE_ALIGN).is_err());

    // Custom stride programming and validation.
    let (_events, mut unicam) = setup_harness();
    let mut cfg = CaptureConfig::new(Lanes::Two, PixelFormat::Raw10, 640, 480);
    cfg.virtual_channel = 2;
    cfg.stride = Some(799);
    assert!(unicam.start(&cfg).is_err());
    cfg.stride = Some(804);
    assert!(unicam.start(&cfg).is_err());
    cfg.stride = Some(832);
    unicam.start(&cfg).unwrap();
    assert_eq!(unicam.regs().get(UNICAM_IDI0), (2 << 6) | u32::from(CSI2_DT_RAW10));
    assert_eq!(unicam.regs().get(UNICAM_IBLS), 832);
    assert_eq!(unicam.frame_bytes(), 832 * 480);
}

#[test]
fn double_buffer_swap_on_fsi_fei_with_dma_sync_ordering() {
    let (events, mut unicam) = setup_harness();
    let cfg = CaptureConfig::new(Lanes::Two, PixelFormat::Raw10, 1920, 1080);
    let expected_bytes = 2400 * 1080;

    unicam.start(&cfg).unwrap();
    events.borrow_mut().clear();

    // Frame 0 FSI: shadow registers reprogrammed to slot 1, no CPU sync yet.
    unicam.regs().set(UNICAM_ISTA, ISTA_FSI);
    let ev0_fsi = unicam.handle_irq().unwrap();
    assert!(ev0_fsi.frame_started);
    assert_eq!(ev0_fsi.completed, None);
    assert_eq!(unicam.active_slot(), 0);
    assert_eq!(unicam.regs().get(UNICAM_ISTA), 0);
    assert_eq!(unicam.regs().get(UNICAM_IBSA0), BUF1_PHYS as u32);
    assert_eq!(unicam.regs().get(UNICAM_IBEA0), (BUF1_PHYS + BUF_LEN as u64) as u32);
    assert!(unicam.dma().syncs().is_empty());

    // Frame 0 FEI: read IBWP -> ack ISTA -> sync_for_cpu(slot 0, IBWP - IBSA0) -> swap active slot to 1.
    events.borrow_mut().clear();
    let wp0 = BUF0_PHYS as u32 + expected_bytes as u32;
    unicam.regs().set(UNICAM_IBWP, wp0);
    unicam.regs().set(UNICAM_ISTA, ISTA_FEI);
    unicam.regs().set(UNICAM_STA, STA_IS | STA_PI0);

    let ev0_fei = unicam.handle_irq().unwrap();
    assert!(!ev0_fei.frame_started);
    assert_eq!(
        ev0_fei.completed,
        Some(CompletedFrame {
            slot: 0,
            phys: BUF0_PHYS,
            bytes: expected_bytes,
            sequence: 0,
            errors: 0,
        })
    );
    assert_eq!(unicam.active_slot(), 1);
    assert_eq!(unicam.regs().get(UNICAM_ISTA), 0);
    assert_eq!(unicam.regs().get(UNICAM_STA), 0);

    // Verify exact ordering: Read(ISTA) -> Read(STA) -> Read(IBWP) -> Write(ISTA) -> Write(STA) -> SyncForCpu.
    let trace = events.borrow().clone();
    let idx_read_ista = trace.iter().position(|e| *e == Event::Read(UNICAM_ISTA, ISTA_FEI)).unwrap();
    let idx_read_ibwp = trace.iter().position(|e| *e == Event::Read(UNICAM_IBWP, wp0)).unwrap();
    let idx_ack_ista = trace.iter().position(|e| *e == Event::Write(UNICAM_ISTA, ISTA_FEI)).unwrap();
    let idx_sync = trace
        .iter()
        .position(|e| *e == Event::SyncForCpu(0, expected_bytes))
        .unwrap();
    assert!(idx_read_ista < idx_read_ibwp);
    assert!(idx_read_ibwp < idx_ack_ista);
    assert!(idx_ack_ista < idx_sync);

    // Frame 1 FSI: shadow registers reprogrammed back to slot 0.
    unicam.regs().set(UNICAM_ISTA, ISTA_FSI);
    let ev1_fsi = unicam.handle_irq().unwrap();
    assert!(ev1_fsi.frame_started);
    assert_eq!(unicam.regs().get(UNICAM_IBSA0), BUF0_PHYS as u32);
    assert_eq!(unicam.regs().get(UNICAM_IBEA0), (BUF0_PHYS + BUF_LEN as u64) as u32);

    // Frame 1 FEI + Frame 2 FSI coalesced in one IRQ.
    let partial_bytes = 2400 * 540;
    unicam.regs().set(UNICAM_IBWP, BUF1_PHYS as u32 + partial_bytes as u32);
    unicam.regs().set(UNICAM_ISTA, ISTA_FEI | ISTA_FSI | ISTA_LCI);
    let ev1_both = unicam.handle_irq().unwrap();
    assert!(ev1_both.frame_started);
    assert!(ev1_both.line_count);
    assert_eq!(
        ev1_both.completed,
        Some(CompletedFrame {
            slot: 1,
            phys: BUF1_PHYS,
            bytes: partial_bytes,
            sequence: 1,
            errors: 0,
        })
    );
    // Active slot promoted to 0 and FSI scheduled slot 1 into shadow registers.
    assert_eq!(unicam.active_slot(), 0);
    assert_eq!(unicam.regs().get(UNICAM_IBSA0), BUF1_PHYS as u32);

    // Frame 2 FEI completes slot 0.
    unicam.regs().set(UNICAM_IBWP, BUF0_PHYS as u32 + expected_bytes as u32);
    unicam.regs().set(UNICAM_ISTA, ISTA_FEI);
    let ev2_fei = unicam.handle_irq().unwrap();
    assert_eq!(ev2_fei.completed.unwrap().slot, 0);
    assert_eq!(ev2_fei.completed.unwrap().sequence, 2);
    assert_eq!(unicam.active_slot(), 1);

    assert_eq!(
        unicam.stats(),
        UnicamStats {
            frames_started: 3,
            frames_completed: 3,
            line_interrupts: 1,
            error_count: 0,
            last_errors: 0,
        }
    );
}

#[test]
fn coalesced_first_frame_fsi_fei_does_not_overwrite_next_slot() {
    let (_events, mut unicam) = setup_harness();
    let cfg = CaptureConfig::new(Lanes::Two, PixelFormat::Raw8, 640, 480);
    let frame_bytes = 640 * 480;

    unicam.start(&cfg).unwrap();
    unicam.regs().set(UNICAM_IBWP, BUF0_PHYS as u32 + frame_bytes as u32);
    unicam.regs().set(UNICAM_ISTA, ISTA_FSI | ISTA_FEI);

    let ev = unicam.handle_irq().unwrap();
    assert_eq!(ev.completed.unwrap().slot, 0);
    assert_eq!(ev.completed.unwrap().bytes, frame_bytes);
    // Next frame should capture into slot 1, with IBSA0 holding BUF1_PHYS.
    assert_eq!(unicam.active_slot(), 1);
    assert_eq!(unicam.regs().get(UNICAM_IBSA0), BUF1_PHYS as u32);
}

#[test]
fn clean_shutdown_and_restart() {
    let (events, mut unicam) = setup_harness();
    let cfg = CaptureConfig::new(Lanes::Two, PixelFormat::Yuv422, 1280, 720);

    unicam.start(&cfg).unwrap();
    assert!(unicam.start(&cfg).is_err());

    events.borrow_mut().clear();
    unicam.regs().set(UNICAM_ISTA, ISTA_FSI);
    unicam.regs().set(UNICAM_STA, STA_IS | STA_CRCE);

    unicam.stop();
    assert!(!unicam.is_streaming());
    assert_eq!(unicam.active_slot(), 0);

    let writes = unicam.regs().writes();
    let pos = |off: usize, val: u32| {
        writes
            .iter()
            .position(|&(o, v)| o == off && v == val)
            .unwrap_or_else(|| panic!("missing shutdown write ({off:#x}, {val:#x})"))
    };

    let idx_ictl = pos(UNICAM_ICTL, 0);
    let idx_ctrl = pos(UNICAM_CTRL, 0);
    let idx_dat0 = pos(UNICAM_DAT0, DAT_DLPD);
    let idx_clk = pos(UNICAM_CLK, CLK_CLPD);
    let idx_ana = pos(UNICAM_ANA, ANA_POWER_DOWN);
    let idx_ista = pos(UNICAM_ISTA, ISTA_ALL);
    let idx_sta = pos(UNICAM_STA, STA_ALL);

    assert!(idx_ictl < idx_ctrl);
    assert!(idx_ctrl < idx_dat0);
    assert!(idx_dat0 < idx_clk);
    assert!(idx_clk < idx_ana);
    assert!(idx_ana < idx_ista);
    assert!(idx_ista < idx_sta);

    assert_eq!(unicam.regs().get(UNICAM_ICTL), 0);
    assert_eq!(unicam.regs().get(UNICAM_CTRL), 0);
    assert_eq!(unicam.regs().get(UNICAM_CLK), CLK_CLPD);
    for &reg in &UNICAM_DAT_REGS {
        assert_eq!(unicam.regs().get(reg), DAT_DLPD);
    }
    assert_eq!(unicam.regs().get(UNICAM_ANA), ANA_APD | ANA_BPD | ANA_AR);
    assert_eq!(unicam.regs().get(UNICAM_ISTA), 0);
    assert_eq!(unicam.regs().get(UNICAM_STA), 0);

    // Spurious IRQ while stopped clears status without touching DMA.
    unicam.regs().set(UNICAM_ISTA, ISTA_FEI);
    let ev = unicam.handle_irq().unwrap();
    assert!(ev.is_empty());
    assert_eq!(unicam.regs().get(UNICAM_ISTA), 0);
    assert!(unicam.dma().syncs().is_empty());

    // Idempotent stop and clean restart.
    unicam.stop();
    unicam.start(&cfg).unwrap();
    assert!(unicam.is_streaming());
}

#[test]
fn error_flag_handling_and_out_of_bounds_ibwp() {
    let (_events, mut unicam) = setup_harness();
    let cfg = CaptureConfig::new(Lanes::Two, PixelFormat::Rgb888, 640, 480);
    let expected_bytes = 640 * 3 * 480;

    unicam.start(&cfg).unwrap();

    // Error-only IRQ (no FSI/FEI): clears W1C error bits and increments error counter.
    unicam.regs().set(UNICAM_STA, STA_IFO | STA_HOE);
    let ev_err = unicam.handle_irq().unwrap();
    assert!(ev_err.has_error());
    assert_eq!(ev_err.errors, STA_IFO | STA_HOE);
    assert_eq!(ev_err.completed, None);
    assert_eq!(unicam.regs().get(UNICAM_STA), 0);
    assert_eq!(unicam.stats().error_count, 1);
    assert_eq!(unicam.stats().last_errors, STA_IFO | STA_HOE);

    // Frame completes with CRC error: frame is reported with error flag so caller can discard it.
    unicam.regs().set(UNICAM_ISTA, ISTA_FSI);
    unicam.handle_irq().unwrap();

    unicam.regs().set(UNICAM_IBWP, BUF0_PHYS as u32 + expected_bytes as u32);
    unicam.regs().set(UNICAM_ISTA, ISTA_FEI);
    unicam.regs().set(UNICAM_STA, STA_CRCE);
    let ev_crc = unicam.handle_irq().unwrap();
    let frame = ev_crc.completed.unwrap();
    assert!(frame.has_error());
    assert_eq!(frame.errors, STA_CRCE);
    assert_eq!(frame.bytes, expected_bytes);
    assert_eq!(unicam.regs().get(UNICAM_STA), 0);
    assert_eq!(unicam.stats().error_count, 2);

    // Out-of-bounds IBWP on slot 1 returns Err without calling sync_for_cpu and still clears ISTA.
    let syncs_before = unicam.dma().syncs().len();
    unicam.regs().set(UNICAM_IBWP, BUF1_PHYS as u32 - 16);
    unicam.regs().set(UNICAM_ISTA, ISTA_FEI);
    assert!(unicam.handle_irq().is_err());
    assert_eq!(unicam.regs().get(UNICAM_ISTA), 0);
    assert_eq!(unicam.dma().syncs().len(), syncs_before);
    assert_eq!(unicam.stats().error_count, 3);
    assert_ne!(unicam.stats().last_errors & STA_BFO, 0);
}

#[test]
fn dma_ring_validation_rejects_bad_buffers() {
    let cfg = CaptureConfig::new(Lanes::Two, PixelFormat::Raw10, 1920, 1080);

    // Buffer too small.
    let ev = Rc::new(RefCell::new(Vec::new()));
    let mut small = Bcm2711Unicam::new(
        MockRegs::new(Rc::clone(&ev)),
        MockDma::new([BUF0_PHYS, BUF1_PHYS], [1024, BUF_LEN], Rc::clone(&ev)),
    );
    assert!(small.start(&cfg).is_err());

    // Unaligned physical address.
    let ev = Rc::new(RefCell::new(Vec::new()));
    let mut unaligned = Bcm2711Unicam::new(
        MockRegs::new(Rc::clone(&ev)),
        MockDma::new([BUF0_PHYS + 4, BUF1_PHYS], [BUF_LEN, BUF_LEN], Rc::clone(&ev)),
    );
    assert!(unaligned.start(&cfg).is_err());

    // Exceeds 32-bit DMA space.
    let ev = Rc::new(RefCell::new(Vec::new()));
    let mut high = Bcm2711Unicam::new(
        MockRegs::new(Rc::clone(&ev)),
        MockDma::new([0x1_0000_0000, BUF1_PHYS], [BUF_LEN, BUF_LEN], Rc::clone(&ev)),
    );
    assert!(high.start(&cfg).is_err());

    // Overlapping double-buffer slots.
    let ev = Rc::new(RefCell::new(Vec::new()));
    let mut overlap = Bcm2711Unicam::new(
        MockRegs::new(Rc::clone(&ev)),
        MockDma::new([BUF0_PHYS, BUF0_PHYS + 0x10_0000], [BUF_LEN, BUF_LEN], Rc::clone(&ev)),
    );
    assert!(overlap.start(&cfg).is_err());
}
