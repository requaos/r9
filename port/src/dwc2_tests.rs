use core::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};

use crate::dwc2::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Read(usize, u32),
    Write(usize, u32),
}

struct MockMmio {
    regs: RefCell<BTreeMap<usize, u32>>,
    queues: RefCell<BTreeMap<usize, VecDeque<u32>>>,
    log: RefCell<Vec<Op>>,
    auto_enable_port: Cell<bool>,
}

impl MockMmio {
    fn new() -> Self {
        Self {
            regs: RefCell::new(BTreeMap::new()),
            queues: RefCell::new(BTreeMap::new()),
            log: RefCell::new(Vec::new()),
            auto_enable_port: Cell::new(false),
        }
    }

    fn set(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, val);
    }

    fn get(&self, off: usize) -> Option<u32> {
        self.regs.borrow().get(&off).copied()
    }

    fn queue_read(&self, off: usize, val: u32) {
        self.queues.borrow_mut().entry(off).or_default().push_back(val);
    }

    fn ops(&self) -> Vec<Op> {
        self.log.borrow().clone()
    }

    fn writes(&self) -> Vec<(usize, u32)> {
        self.log
            .borrow()
            .iter()
            .filter_map(|op| match *op {
                Op::Write(off, val) => Some((off, val)),
                Op::Read(..) => None,
            })
            .collect()
    }

    fn clear_log(&self) {
        self.log.borrow_mut().clear();
    }

    fn set_auto_enable_port(&self, enable: bool) {
        self.auto_enable_port.set(enable);
    }
}

impl Mmio32 for MockMmio {
    fn read32(&self, off: usize) -> u32 {
        let val = self
            .queues
            .borrow_mut()
            .get_mut(&off)
            .and_then(VecDeque::pop_front)
            .unwrap_or_else(|| self.regs.borrow().get(&off).copied().unwrap_or(0));
        self.log.borrow_mut().push(Op::Read(off, val));
        val
    }

    fn write32(&self, off: usize, val: u32) {
        self.log.borrow_mut().push(Op::Write(off, val));
        let mut stored = val;
        if off == HPRT0 && self.auto_enable_port.get() {
            let prev = self.regs.borrow().get(&HPRT0).copied().unwrap_or(0);
            if prev & HPRT0_PRST != 0 && val & HPRT0_PRST == 0 {
                stored |= HPRT0_PENA;
            }
        }
        self.regs.borrow_mut().insert(off, stored);
    }
}

#[test]
fn core_soft_reset_success_and_timeout() {
    let mmio = MockMmio::new();
    let dwc = Dwc2::new(&mmio);

    mmio.queue_read(GRSTCTL, GRSTCTL_CSFTRST);
    mmio.queue_read(GRSTCTL, GRSTCTL_AHBIDLE);
    assert_eq!(dwc.core_soft_reset(4), Ok(()));
    assert_eq!(mmio.writes().first().copied(), Some((GRSTCTL, GRSTCTL_CSFTRST)));
    assert!(mmio
        .ops()
        .iter()
        .any(|op| matches!(op, Op::Read(GRSTCTL, v) if *v == GRSTCTL_AHBIDLE)));

    mmio.clear_log();
    mmio.queue_read(GRSTCTL, GRSTCTL_CSFTRST);
    assert_eq!(dwc.core_soft_reset(2), Err("dwc2: core soft reset timeout"));
    assert_eq!(mmio.writes(), vec![(GRSTCTL, GRSTCTL_CSFTRST)]);
}

#[test]
fn fifo_flush_polling() {
    let mmio = MockMmio::new();
    let dwc = Dwc2::new(&mmio);

    mmio.queue_read(GRSTCTL, GRSTCTL_RXFFLSH);
    mmio.queue_read(GRSTCTL, GRSTCTL_AHBIDLE);
    assert_eq!(dwc.flush_rx_fifo(3), Ok(()));
    assert_eq!(mmio.writes(), vec![(GRSTCTL, GRSTCTL_RXFFLSH)]);

    mmio.clear_log();
    mmio.queue_read(GRSTCTL, GRSTCTL_TXFFLSH);
    mmio.queue_read(GRSTCTL, GRSTCTL_AHBIDLE);
    assert_eq!(dwc.flush_tx_fifo(TX_FIFO_FLUSH_ALL, 3), Ok(()));
    let expected = GRSTCTL_TXFFLSH | ((TX_FIFO_FLUSH_ALL as u32) << GRSTCTL_TXFNUM_SHIFT);
    assert_eq!(mmio.writes(), vec![(GRSTCTL, expected)]);

    mmio.clear_log();
    assert_eq!(dwc.flush_tx_fifo(0x11, 3), Err("dwc2: invalid tx fifo number"));
    assert!(mmio.writes().is_empty());
    assert_eq!(dwc.flush_tx_fifo(0, 2), Err("dwc2: fifo flush timeout"));
}

#[test]
fn fifo_partitioning_math_and_limits() {
    let layout = partition_fifos(128, 256, FIFO_RAM_WORDS).unwrap();
    assert_eq!(
        layout,
        FifoLayout { rx_fifo_words: 128, tx_fifo_start: 128, tx_fifo_words: 256 }
    );
    assert_eq!(layout.grxfsiz(), 128);
    assert_eq!(layout.gnptxfsiz(), (128u32 << 16) | 256);

    let mmio = MockMmio::new();
    let dwc = Dwc2::new(&mmio);

    mmio.set(GHWCFG3, 1024 << GHWCFG3_DFIFO_DEPTH_SHIFT);
    mmio.set(GHWCFG2, 3 << GHWCFG2_NUM_CHANNELS_SHIFT);
    assert_eq!(mmio.get(GHWCFG2), Some(3 << GHWCFG2_NUM_CHANNELS_SHIFT));
    assert_eq!(dwc.fifo_ram_words(), 1024);
    assert_eq!(dwc.num_channels(), 4);

    assert_eq!(dwc.configure_fifos(128, 256, FIFO_RAM_WORDS), Ok(layout));
    assert_eq!(
        mmio.writes(),
        vec![(GRXFSIZ, 128), (GNPTXFSIZ, (128u32 << 16) | 256)]
    );

    assert_eq!(partition_fifos(15, 256, FIFO_RAM_WORDS), Err("dwc2: rx fifo below minimum"));
    assert_eq!(partition_fifos(128, 15, FIFO_RAM_WORDS), Err("dwc2: tx fifo below minimum"));
    assert_eq!(partition_fifos(512, 513, FIFO_RAM_WORDS), Err("dwc2: fifo allocation exceeds ram"));
    assert_eq!(partition_fifos(128, 256, 300), Err("dwc2: fifo allocation exceeds ram"));
    assert_eq!(
        partition_fifos(0x1_0000, 16, 0x2_0000),
        Err("dwc2: fifo depth exceeds field width")
    );
    assert_eq!(
        partition_fifos(0xFFFF_FFFF, 16, 0xFFFF_FFFF),
        Err("dwc2: fifo depth exceeds field width")
    );
}

#[test]
fn hprt0_w1c_preservation_and_port_reset() {
    let mmio = MockMmio::new();
    let base = HPRT0_PCSTS | (PortSpeed::Full.bits() << HPRT0_SPEED_SHIFT);
    let status = base | HPRT0_PENA | HPRT0_PCDET | HPRT0_PENCHNG | HPRT0_POCCHNG;
    mmio.set(HPRT0, status);
    let dwc = Dwc2::new(&mmio);

    assert_eq!(dwc.hprt0(), status);
    assert_eq!(PortSpeed::from_hprt0(status), Some(PortSpeed::Full));

    let powered = dwc.set_port_power(true);
    assert_eq!(powered, base | HPRT0_PPWR);
    assert_eq!(powered & HPRT0_W1C_MASK, 0);
    assert_eq!(mmio.writes(), vec![(HPRT0, base | HPRT0_PPWR)]);
    assert_eq!(mmio.get(HPRT0), Some(base | HPRT0_PPWR));

    mmio.clear_log();
    let asserted = dwc.assert_port_reset();
    assert_eq!(asserted, base | HPRT0_PPWR | HPRT0_PRST);
    assert_eq!(asserted & HPRT0_W1C_MASK, 0);
    let deasserted = dwc.deassert_port_reset();
    assert_eq!(deasserted, base | HPRT0_PPWR);
    assert_eq!(
        mmio.writes(),
        vec![
            (HPRT0, base | HPRT0_PPWR | HPRT0_PRST),
            (HPRT0, base | HPRT0_PPWR),
        ]
    );

    mmio.clear_log();
    dwc.ack_hprt0(0xFFFF_FFFF);
    assert_eq!(mmio.writes(), vec![(HPRT0, HPRT0_W1C_MASK)]);

    mmio.set(HPRT0, base | HPRT0_PPWR);
    mmio.clear_log();
    assert_eq!(dwc.reset_port(1, 2), Err("dwc2: port enable timeout"));
    assert_eq!(
        mmio.writes(),
        vec![
            (HPRT0, base | HPRT0_PPWR | HPRT0_PRST),
            (HPRT0, base | HPRT0_PPWR),
        ]
    );
}

#[test]
fn host_bringup_forces_host_and_resets_port() {
    let mmio = MockMmio::new();
    mmio.set(GUSBCFG, GUSBCFG_FORCE_DEV | 0x1234);
    mmio.set(HPRT0, HPRT0_PCSTS | HPRT0_PCDET);
    mmio.set_auto_enable_port(true);
    mmio.queue_read(GRSTCTL, GRSTCTL_CSFTRST);
    mmio.queue_read(GRSTCTL, GRSTCTL_AHBIDLE);
    let dwc = Dwc2::new(&mmio);
    let layout = partition_fifos(128, 256, FIFO_RAM_WORDS).unwrap();

    let speed = dwc.host_init(&layout, 4).unwrap();
    assert_eq!(speed, PortSpeed::High);
    assert_eq!(mmio.get(GUSBCFG), Some(GUSBCFG_FORCE_HOST | 0x1234));
    assert_eq!(mmio.get(GAHBCFG), Some(0));
    assert_eq!(mmio.get(HCFG), Some(HCFG_FSLSPCLKSEL_30_60));
    assert_eq!(mmio.get(GRXFSIZ), Some(128));
    assert_eq!(mmio.get(GNPTXFSIZ), Some((128u32 << 16) | 256));
    assert_eq!(mmio.get(HPRT0).unwrap() & HPRT0_PENA, HPRT0_PENA);
    assert!(mmio.writes().contains(&(GUSBCFG, GUSBCFG_FORCE_HOST | 0x1234)));
    assert!(mmio.writes().contains(&(HPRT0, HPRT0_PCSTS | HPRT0_PPWR)));
    assert_eq!(dwc.force_host_mode(), GUSBCFG_FORCE_HOST | 0x1234);
}

#[test]
fn host_mode_force_gusbcfg_bits() {
    let mmio = MockMmio::new();
    mmio.set(GUSBCFG, GUSBCFG_FORCE_DEV | 0x1234);
    let dwc = Dwc2::new(&mmio);

    let written = dwc.force_host_mode();
    assert_eq!(written, GUSBCFG_FORCE_HOST | 0x1234);
    assert_eq!(mmio.writes(), vec![(GUSBCFG, GUSBCFG_FORCE_HOST | 0x1234)]);

    mmio.clear_log();
    assert_eq!(dwc.configure_ahb(true, true), GAHBCFG_DMAEN | GAHBCFG_GINTMSK);
    assert_eq!(mmio.writes(), vec![(GAHBCFG, GAHBCFG_DMAEN | GAHBCFG_GINTMSK)]);

    mmio.clear_log();
    assert_eq!(dwc.configure_hcfg(HCFG_FSLSPCLKSEL_48, true), Ok(HCFG_FSLSPCLKSEL_48 | HCFG_FSLSSUPP));
    assert_eq!(mmio.writes(), vec![(HCFG, HCFG_FSLSPCLKSEL_48 | HCFG_FSLSSUPP)]);
    assert_eq!(dwc.configure_hcfg(3, false), Err("dwc2: invalid phy clock select"));

    assert_eq!(PortSpeed::Low.bits(), 2);
    assert_eq!(PortSpeed::from_bits(3), None);
}

#[test]
fn host_channel_setup_control_bulk_interrupt() {
    let mmio = MockMmio::new();
    let dwc = Dwc2::new(&mmio);

    let ctrl = ChannelConfig {
        dev_addr: 3,
        ep_num: 0,
        ep_type: EndpointType::Control,
        direction_in: false,
        mps: 64,
        mult: 0,
        odd_frame: false,
    };
    let ctrl_xfer = TransferSpec { pid: Pid::Setup, xfer_size: 8, pkt_count: 1 };
    dwc.setup_channel(
        0,
        &ctrl,
        &ctrl_xfer,
        0x1234_5000,
        HCINT_XFERCOMPL | HCINT_CHHLTD | HCINT_STALL,
    )
    .unwrap();

    let hcchar0 = mmio.get(channel_offset(0, CH_HCCHAR).unwrap()).unwrap();
    assert_eq!(hcchar0 & HCCHAR_MPS_MASK, 64);
    assert_eq!(hcchar0 & HCCHAR_EPDIR_IN, 0);
    assert_eq!((hcchar0 & HCCHAR_EPNUM_MASK) >> HCCHAR_EPNUM_SHIFT, 0);
    assert_eq!((hcchar0 & HCCHAR_EPTYPE_MASK) >> HCCHAR_EPTYPE_SHIFT, 0);
    assert_eq!((hcchar0 & HCCHAR_DEVADDR_MASK) >> HCCHAR_DEVADDR_SHIFT, 3);
    assert_eq!(hcchar0 & HCCHAR_ODDFRM, 0);
    assert_eq!(hcchar0 & (HCCHAR_CHENA | HCCHAR_CHDIS), 0);

    let tsiz0 = mmio.get(channel_offset(0, CH_HCTSIZ).unwrap()).unwrap();
    assert_eq!((tsiz0 & HCTSIZ_PID_MASK) >> HCTSIZ_PID_SHIFT, Pid::Setup as u32);
    assert_eq!(tsiz0 & HCTSIZ_XFERSIZE_MASK, 8);
    assert_eq!((tsiz0 & HCTSIZ_PKTCNT_MASK) >> HCTSIZ_PKTCNT_SHIFT, 1);
    assert_eq!(mmio.get(channel_offset(0, CH_HCDMA).unwrap()), Some(0x1234_5000));
    assert_eq!(
        mmio.get(channel_offset(0, CH_HCINTMSK).unwrap()),
        Some(HCINT_XFERCOMPL | HCINT_CHHLTD | HCINT_STALL)
    );
    assert_eq!(mmio.get(channel_offset(0, CH_HCSPLT).unwrap()), Some(0));

    let bulk = ChannelConfig {
        dev_addr: 5,
        ep_num: 1,
        ep_type: EndpointType::Bulk,
        direction_in: true,
        mps: 512,
        mult: 2,
        odd_frame: true,
    };
    let bulk_xfer = TransferSpec { pid: Pid::Data1, xfer_size: 0x1234, pkt_count: 10 };
    dwc.setup_channel(2, &bulk, &bulk_xfer, 0x2000_0000, HCINT_XFERCOMPL | HCINT_NAK)
        .unwrap();
    let hcchar2 = mmio.get(channel_offset(2, CH_HCCHAR).unwrap()).unwrap();
    assert_eq!(hcchar2 & HCCHAR_MPS_MASK, 512);
    assert_eq!(hcchar2 & HCCHAR_EPDIR_IN, HCCHAR_EPDIR_IN);
    assert_eq!((hcchar2 & HCCHAR_EPNUM_MASK) >> HCCHAR_EPNUM_SHIFT, 1);
    assert_eq!(
        (hcchar2 & HCCHAR_EPTYPE_MASK) >> HCCHAR_EPTYPE_SHIFT,
        EndpointType::Bulk as u32
    );
    assert_eq!((hcchar2 & HCCHAR_MULT_MASK) >> HCCHAR_MULT_SHIFT, 2);
    assert_eq!((hcchar2 & HCCHAR_DEVADDR_MASK) >> HCCHAR_DEVADDR_SHIFT, 5);
    assert_ne!(hcchar2 & HCCHAR_ODDFRM, 0);
    let tsiz2 = mmio.get(channel_offset(2, CH_HCTSIZ).unwrap()).unwrap();
    assert_eq!((tsiz2 & HCTSIZ_PID_MASK) >> HCTSIZ_PID_SHIFT, Pid::Data1 as u32);
    assert_eq!(tsiz2 & HCTSIZ_XFERSIZE_MASK, 0x1234);
    assert_eq!((tsiz2 & HCTSIZ_PKTCNT_MASK) >> HCTSIZ_PKTCNT_SHIFT, 10);
    assert_eq!(mmio.get(channel_offset(2, CH_HCDMA).unwrap()), Some(0x2000_0000));

    let intr = ChannelConfig {
        dev_addr: 1,
        ep_num: 2,
        ep_type: EndpointType::Interrupt,
        direction_in: true,
        mps: 16,
        mult: 1,
        odd_frame: false,
    };
    let intr_xfer = TransferSpec { pid: Pid::Data0, xfer_size: 16, pkt_count: 1 };
    dwc.setup_channel(1, &intr, &intr_xfer, 0x3000_0000, HCINT_XFERCOMPL).unwrap();
    let hcchar1 = mmio.get(channel_offset(1, CH_HCCHAR).unwrap()).unwrap();
    assert_eq!(
        (hcchar1 & HCCHAR_EPTYPE_MASK) >> HCCHAR_EPTYPE_SHIFT,
        EndpointType::Interrupt as u32
    );
    assert_eq!(hcchar1 & HCCHAR_EPDIR_IN, HCCHAR_EPDIR_IN);
    assert_eq!((hcchar1 & HCCHAR_MULT_MASK) >> HCCHAR_MULT_SHIFT, 1);

    assert_eq!(Pid::Data0.toggle_data(), Pid::Data1);
    assert_eq!(Pid::Data1.toggle_data(), Pid::Data0);
    assert_eq!(Pid::Setup.toggle_data(), Pid::Setup);
    assert_eq!(encode_hcdma(0xDEAD_BEE0), 0xDEAD_BEE0);
    assert_eq!(encode_hctsiz(Pid::Mdata, 0x7FFFF, 0x3FF), Ok(0x7FFFF | (0x3FF << 19) | (1 << 29)));

    assert_eq!(
        ChannelConfig { mps: 0x800, ..ctrl }.encode(),
        Err("dwc2: mps out of range")
    );
    assert_eq!(
        ChannelConfig { ep_num: 8, ..ctrl }.encode(),
        Err("dwc2: endpoint number out of range")
    );
    assert_eq!(
        ChannelConfig { dev_addr: 128, ..ctrl }.encode(),
        Err("dwc2: device address out of range")
    );
    assert_eq!(
        ChannelConfig { mult: 4, ..ctrl }.encode(),
        Err("dwc2: mult out of range")
    );
    assert_eq!(
        TransferSpec { pid: Pid::Data0, xfer_size: 0x8_0000, pkt_count: 1 }.encode_hctsiz(),
        Err("dwc2: transfer size out of range")
    );
    assert_eq!(
        TransferSpec { pid: Pid::Data0, xfer_size: 1, pkt_count: 1024 }.encode_hctsiz(),
        Err("dwc2: packet count out of range")
    );
    assert_eq!(
        dwc.setup_channel(MAX_CHANNELS, &ctrl, &ctrl_xfer, 0, 0),
        Err("dwc2: channel out of range")
    );
    assert_eq!(channel_offset(7, CH_HCCHAR), Ok(0x500 + 7 * 0x20));
}

#[test]
fn split_transaction_encoding_and_apply() {
    let split = SplitSpec::new(2, 3, SplitXactPos::Begin, false);
    let expected = 3u32 | (2u32 << 7) | (1u32 << 14) | HCSPLT_SPLITEN;
    assert_eq!(split.encode(), Ok(expected));
    assert_eq!(encode_split(&split), Ok(expected));

    let complete = SplitSpec::new(1, 5, SplitXactPos::End, true);
    assert_eq!(
        complete.encode(),
        Ok(5u32 | (1u32 << 7) | (3u32 << 14) | HCSPLT_COMPLSPLT | HCSPLT_SPLITEN)
    );
    let all = SplitSpec::new(0x7F, 0x7F, SplitXactPos::Mid, false);
    assert_eq!(
        all.encode(),
        Ok(0x7Fu32 | (0x7Fu32 << 7) | (2u32 << 14) | HCSPLT_SPLITEN)
    );

    assert_eq!(
        SplitSpec::new(0x80, 0, SplitXactPos::All, false).encode(),
        Err("dwc2: split hub address out of range")
    );
    assert_eq!(
        SplitSpec::new(0, 0x80, SplitXactPos::All, false).encode(),
        Err("dwc2: split port address out of range")
    );

    let mmio = MockMmio::new();
    let dwc = Dwc2::new(&mmio);
    dwc.set_split(1, split).unwrap();
    let off = channel_offset(1, CH_HCSPLT).unwrap();
    assert_eq!(mmio.get(off), Some(expected));
    dwc.clear_split(1).unwrap();
    assert_eq!(mmio.get(off), Some(0));
    assert_eq!(dwc.set_split(MAX_CHANNELS, split), Err("dwc2: channel out of range"));
}

#[test]
fn channel_irq_decode_and_poll() {
    assert_eq!(decode_channel_irq(HCINT_XFERCOMPL), ChannelResult::Complete);
    assert_eq!(decode_channel_irq(HCINT_XFERCOMPL | HCINT_CHHLTD), ChannelResult::Complete);
    assert_eq!(decode_channel_irq(HCINT_NAK | HCINT_CHHLTD), ChannelResult::Nak);
    assert_eq!(decode_channel_irq(HCINT_NYET), ChannelResult::Nak);
    assert_eq!(decode_channel_irq(HCINT_STALL | HCINT_CHHLTD), ChannelResult::Stall);
    assert_eq!(decode_channel_irq(HCINT_AHBERR), ChannelResult::Error);
    assert_eq!(decode_channel_irq(HCINT_TXERR), ChannelResult::Error);
    assert_eq!(decode_channel_irq(HCINT_BBERR), ChannelResult::Error);
    assert_eq!(decode_channel_irq(HCINT_FRMOVR), ChannelResult::Error);
    assert_eq!(decode_channel_irq(HCINT_DTERR), ChannelResult::Error);
    assert_eq!(decode_channel_irq(HCINT_BNA), ChannelResult::Error);
    assert_eq!(decode_channel_irq(HCINT_XCS_XACT), ChannelResult::Error);
    assert_eq!(decode_channel_irq(HCINT_ACK), ChannelResult::Pending);
    assert_eq!(ChannelIrq::from_bits(HCINT_STALL | HCINT_CHHLTD).decode(), ChannelResult::Stall);
    assert!(ChannelIrq::from_bits(HCINT_NAK).has(HCINT_NAK));
    assert_eq!(ChannelIrq::from_bits(HCINT_BNA | HCINT_TXERR).error_bits(), HCINT_BNA | HCINT_TXERR);
    assert_eq!(ChannelIrq::from_bits(HCINT_CHHLTD).bits(), HCINT_CHHLTD);

    let mmio = MockMmio::new();
    let dwc = Dwc2::new(&mmio);
    let ch = 1;
    let irq_off = channel_offset(ch, CH_HCINT).unwrap();
    mmio.set(irq_off, HCINT_NAK);
    assert_eq!(dwc.channel_irq(ch), Ok(HCINT_NAK));
    assert_eq!(dwc.channel_irq(MAX_CHANNELS), Err("dwc2: channel out of range"));

    mmio.clear_log();
    mmio.queue_read(irq_off, HCINT_ACK);
    mmio.queue_read(irq_off, HCINT_XFERCOMPL | HCINT_CHHLTD);
    assert_eq!(dwc.poll_channel(ch, 4), Ok(ChannelResult::Complete));
    assert_eq!(
        mmio.writes(),
        vec![
            (irq_off, HCINT_ACK),
            (irq_off, HCINT_XFERCOMPL | HCINT_CHHLTD),
        ]
    );

    assert_eq!(dwc.poll_channel(2, 2), Err("dwc2: channel transfer timeout"));
    mmio.clear_log();
    dwc.ack_channel_irq(2, 0xFFFF_FFFF).unwrap();
    assert_eq!(
        mmio.writes(),
        vec![(channel_offset(2, CH_HCINT).unwrap(), HCINT_ALL_MASK)]
    );
}

#[test]
fn execute_channel_programs_starts_and_polls() {
    let mmio = MockMmio::new();
    let dwc = Dwc2::new(&mmio);
    let cfg = ChannelConfig {
        dev_addr: 2,
        ep_num: 1,
        ep_type: EndpointType::Bulk,
        direction_in: true,
        mps: 512,
        mult: 0,
        odd_frame: false,
    };
    let xfer = TransferSpec { pid: Pid::Data0, xfer_size: 64, pkt_count: 1 };
    let mask = HCINT_XFERCOMPL | HCINT_CHHLTD | HCINT_STALL | HCINT_NAK;
    let ch = 0;
    let char_off = channel_offset(ch, CH_HCCHAR).unwrap();
    let irq_off = channel_offset(ch, CH_HCINT).unwrap();
    mmio.queue_read(irq_off, HCINT_ACK);
    mmio.queue_read(irq_off, HCINT_XFERCOMPL | HCINT_CHHLTD);

    let res = dwc.execute_channel(ch, &cfg, &xfer, 0x4000_0000, mask, 4).unwrap();
    assert_eq!(res, ChannelResult::Complete);
    assert!(mmio
        .writes()
        .iter()
        .any(|(off, val)| *off == char_off && (*val & HCCHAR_CHENA) != 0));
    assert_eq!(mmio.get(char_off).unwrap() & HCCHAR_CHENA, HCCHAR_CHENA);
    assert_eq!(
        mmio.writes().last().copied(),
        Some((irq_off, HCINT_XFERCOMPL | HCINT_CHHLTD))
    );

    dwc.halt_channel(ch).unwrap();
    let stopped = mmio.get(char_off).unwrap();
    assert_eq!(stopped & HCCHAR_CHENA, 0);
    assert_ne!(stopped & HCCHAR_CHDIS, 0);
    assert_eq!(dwc.start_channel(MAX_CHANNELS), Err("dwc2: channel out of range"));
    assert_eq!(dwc.halt_channel(MAX_CHANNELS), Err("dwc2: channel out of range"));
    assert_eq!(dwc.poll_channel(MAX_CHANNELS, 1), Err("dwc2: channel out of range"));
    assert_eq!(dwc.ack_channel_irq(MAX_CHANNELS, 1), Err("dwc2: channel out of range"));
}
