//! Mock register/DMA tests for the SpacemiT K1 EMAC driver core.

use core::cell::{Cell, RefCell};
use core::sync::atomic::Ordering;
use std::collections::HashMap;

use crate::Result;
use crate::k1_emac::{
    APMU_AXI_SINGLE_ID, APMU_FUNC_CLK_SEL, APMU_PHY_INTF_RGMII, APMU_RGMII_TX_CLK_SEL,
    DEFAULT_FRAME_SIZE, DLINE_CONFIG_MASK, DLINE_RX_EN, DLINE_TX_CODE_SHIFT, DLINE_TX_EN,
    DLINE_TX_STEP_SHIFT, DMA_CONFIG_SWR, DMA_CONFIGURATION, DMA_RX_BASE, DMA_RX_POLL_DEMAND,
    DMA_TX_BASE, DMA_TX_POLL_DEMAND, DlineStep, ERR_DMA_RANGE, ERR_MDIO_TIMEOUT, ERR_RESET_TIMEOUT,
    ERR_TX_RING_FULL, EmacDma, EmacRegs, EthPort, K1Emac, MAC_ADDR_CTRL, MAC_ADDR_CTRL_ADDR1_EN,
    MAC_ADDR_CTRL_PROMISC, MAC_ADDR1_HI, MAC_ADDR1_LO, MAC_ADDR1_MED, MAC_GLOBAL_CONTROL,
    MAC_GLOBAL_FULL_DUPLEX, MAC_GLOBAL_SPEED_100M, MAC_GLOBAL_SPEED_1000M, MAC_MAX_FRAME_SIZE,
    MAC_MDIO_CONTROL, MAC_MDIO_CTRL_RW_READ, MAC_MDIO_CTRL_START, MAC_MDIO_DATA, MAC_RX_CONTROL,
    MAC_RX_EN, MAC_RX_JABBER, MAC_RX_STORE_FORWARD, MAC_RX_STRIP_FCS, MAC_TX_AUTO_RETRY,
    MAC_TX_CONTROL, MAC_TX_EN, MAC_TX_JABBER, MAX_FRAME_SIZE_LIMIT, RX_DESC0_CRC_ERR,
    RX_DESC0_FIRST, RX_DESC0_LAST, RX_DESC0_OWN, RX_DESC1_END_RING, RgmiiDelay, RxOutcome, Speed,
    TX_DESC0_OWN, TX_DESC1_END_RING, build_rx_desc, build_tx_desc, check_dma_range,
    check_ring_range, delay_ps_to_code, desc_addr, dma32, encode_dline, program_apmu_rgmii,
    read_desc_checked, rx_desc_write, tx_desc_write, write_desc_checked, write_rx_base,
    write_tx_base,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    RegRead(usize),
    RegWrite(usize, u32),
    DescRead(u32),
    DescWrite(u32, [u32; 4]),
    BufRead(u32, usize),
    BufWrite(u32, Vec<u8>),
    SyncDevice(u32, usize),
    SyncCpu(u32, usize),
    Fence(Ordering),
}

struct MockEmac {
    regs: RefCell<HashMap<usize, u32>>,
    descs: RefCell<HashMap<u32, [u32; 4]>>,
    bufs: RefCell<HashMap<u32, Vec<u8>>>,
    log: RefCell<Vec<Op>>,
    reset_stuck: Cell<bool>,
    mdio_stuck: Cell<bool>,
    mdio_read_val: Cell<u16>,
}

impl MockEmac {
    fn new() -> Self {
        Self {
            regs: RefCell::new(HashMap::new()),
            descs: RefCell::new(HashMap::new()),
            bufs: RefCell::new(HashMap::new()),
            log: RefCell::new(Vec::new()),
            reset_stuck: Cell::new(false),
            mdio_stuck: Cell::new(false),
            mdio_read_val: Cell::new(0),
        }
    }

    fn set(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, val);
    }

    fn get(&self, off: usize) -> u32 {
        self.regs.borrow().get(&off).copied().unwrap_or(0)
    }

    fn log(&self) -> Vec<Op> {
        self.log.borrow().clone()
    }

    fn clear_log(&self) {
        self.log.borrow_mut().clear();
    }

    fn desc_raw(&self, dma: u32) -> [u32; 4] {
        self.descs.borrow().get(&dma).copied().unwrap_or([0; 4])
    }

    fn buf_raw(&self, dma: u32) -> Vec<u8> {
        self.bufs.borrow().get(&dma).cloned().unwrap_or_default()
    }

    fn device_complete_tx(&self, dma: u32) {
        let mut descs = self.descs.borrow_mut();
        let desc = descs.entry(dma).or_insert([0; 4]);
        desc[0] &= !TX_DESC0_OWN;
    }

    fn complete_rx(&self, desc_dma: u32, buf_dma: u32, desc0: u32, data: &[u8]) {
        let desc1 = self.desc_raw(desc_dma)[1];
        self.descs.borrow_mut().insert(desc_dma, [desc0, desc1, buf_dma, 0]);
        self.bufs.borrow_mut().insert(buf_dma, data.to_vec());
    }
}

impl EmacRegs for MockEmac {
    fn read32(&self, off: usize) -> u32 {
        self.log.borrow_mut().push(Op::RegRead(off));
        self.get(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.log.borrow_mut().push(Op::RegWrite(off, val));
        if off == DMA_CONFIGURATION && val & DMA_CONFIG_SWR != 0 {
            let stored = if self.reset_stuck.get() { val } else { 0 };
            self.regs.borrow_mut().insert(off, stored);
            return;
        }
        if off == MAC_MDIO_CONTROL && val & MAC_MDIO_CTRL_START != 0 {
            if self.mdio_stuck.get() {
                self.regs.borrow_mut().insert(off, val);
            } else {
                self.regs.borrow_mut().insert(off, val & !MAC_MDIO_CTRL_START);
                if val & MAC_MDIO_CTRL_RW_READ != 0 {
                    self.regs
                        .borrow_mut()
                        .insert(MAC_MDIO_DATA, u32::from(self.mdio_read_val.get()));
                }
            }
            return;
        }
        self.regs.borrow_mut().insert(off, val);
    }
}

impl EmacDma for MockEmac {
    fn read_desc(&self, dma: u32) -> Result<[u32; 4]> {
        self.log.borrow_mut().push(Op::DescRead(dma));
        Ok(self.desc_raw(dma))
    }

    fn write_desc(&self, dma: u32, desc: [u32; 4]) -> Result<()> {
        self.log.borrow_mut().push(Op::DescWrite(dma, desc));
        self.descs.borrow_mut().insert(dma, desc);
        Ok(())
    }

    fn read_buf(&self, dma: u32, out: &mut [u8]) -> Result<()> {
        self.log.borrow_mut().push(Op::BufRead(dma, out.len()));
        let bufs = self.bufs.borrow();
        let src = bufs.get(&dma).ok_or("mock: unknown buffer")?;
        if src.len() < out.len() {
            return Err("mock: buffer too short");
        }
        out.copy_from_slice(&src[..out.len()]);
        Ok(())
    }

    fn write_buf(&self, dma: u32, data: &[u8]) -> Result<()> {
        self.log.borrow_mut().push(Op::BufWrite(dma, data.to_vec()));
        self.bufs.borrow_mut().insert(dma, data.to_vec());
        Ok(())
    }

    fn sync_for_device(&self, dma: u32, len: usize) {
        self.log.borrow_mut().push(Op::SyncDevice(dma, len));
    }

    fn sync_for_cpu(&self, dma: u32, len: usize) {
        self.log.borrow_mut().push(Op::SyncCpu(dma, len));
    }

    fn fence(&self, order: Ordering) {
        self.log.borrow_mut().push(Op::Fence(order));
    }
}

fn new_driver(m: &MockEmac) -> K1Emac<'_, MockEmac, MockEmac> {
    K1Emac::new(m, m)
}

#[test]
fn dma_reset_success_and_timeout() {
    let m = MockEmac::new();
    let emac = new_driver(&m).with_poll_limit(8);
    assert_eq!(emac.reset(), Ok(()));
    assert_eq!(
        m.log(),
        vec![Op::RegWrite(DMA_CONFIGURATION, DMA_CONFIG_SWR), Op::RegRead(DMA_CONFIGURATION),]
    );
    assert_eq!(m.get(DMA_CONFIGURATION), 0);

    let m2 = MockEmac::new();
    m2.reset_stuck.set(true);
    let emac2 = new_driver(&m2).with_poll_limit(5);
    assert_eq!(emac2.reset(), Err(ERR_RESET_TIMEOUT));
    let log = m2.log();
    assert_eq!(log[0], Op::RegWrite(DMA_CONFIGURATION, DMA_CONFIG_SWR));
    assert_eq!(log.len(), 1 + 5);
    assert_eq!(log.iter().filter(|op| **op == Op::RegRead(DMA_CONFIGURATION)).count(), 5);
}

#[test]
fn mac_address_frame_and_link_config() {
    let m = MockEmac::new();
    m.set(MAC_ADDR_CTRL, MAC_ADDR_CTRL_PROMISC);
    let emac = new_driver(&m);
    m.clear_log();
    emac.set_mac_addr([0x02, 0x11, 0x22, 0x33, 0x44, 0x55]);
    assert_eq!(m.get(MAC_ADDR1_HI), 0x1102);
    assert_eq!(m.get(MAC_ADDR1_MED), 0x3322);
    assert_eq!(m.get(MAC_ADDR1_LO), 0x5544);
    assert_eq!(m.get(MAC_ADDR_CTRL), MAC_ADDR_CTRL_PROMISC | MAC_ADDR_CTRL_ADDR1_EN);
    assert_eq!(
        m.log(),
        vec![
            Op::RegWrite(MAC_ADDR1_HI, 0x1102),
            Op::RegWrite(MAC_ADDR1_MED, 0x3322),
            Op::RegWrite(MAC_ADDR1_LO, 0x5544),
            Op::RegRead(MAC_ADDR_CTRL),
            Op::RegWrite(MAC_ADDR_CTRL, MAC_ADDR_CTRL_PROMISC | MAC_ADDR_CTRL_ADDR1_EN),
        ]
    );

    m.clear_log();
    assert_eq!(emac.configure_frame(DEFAULT_FRAME_SIZE), Ok(()));
    assert_eq!(m.get(MAC_MAX_FRAME_SIZE), 1518);
    assert_eq!(m.get(MAC_TX_JABBER), 1518);
    assert_eq!(m.get(MAC_RX_JABBER), 1518);
    assert_eq!(
        m.log(),
        vec![
            Op::RegWrite(MAC_MAX_FRAME_SIZE, 1518),
            Op::RegWrite(MAC_TX_JABBER, 1518),
            Op::RegWrite(MAC_RX_JABBER, 1518),
        ]
    );
    assert!(emac.configure_frame(0).is_err());
    assert!(emac.configure_frame(MAX_FRAME_SIZE_LIMIT + 1).is_err());

    m.set(MAC_GLOBAL_CONTROL, MAC_GLOBAL_SPEED_100M | (1 << 8));
    m.set(MAC_TX_CONTROL, 1 << 5);
    m.set(MAC_RX_CONTROL, 1 << 6);
    m.clear_log();
    emac.configure_link(Speed::Speed1000, true);
    assert_eq!(
        m.get(MAC_GLOBAL_CONTROL),
        (1 << 8) | MAC_GLOBAL_SPEED_1000M | MAC_GLOBAL_FULL_DUPLEX
    );
    assert_eq!(m.get(MAC_TX_CONTROL), (1 << 5) | MAC_TX_EN | MAC_TX_AUTO_RETRY);
    assert_eq!(
        m.get(MAC_RX_CONTROL),
        (1 << 6) | MAC_RX_EN | MAC_RX_STRIP_FCS | MAC_RX_STORE_FORWARD
    );

    emac.set_speed_duplex(Speed::Speed10, false);
    assert_eq!(m.get(MAC_GLOBAL_CONTROL), 1 << 8);
    emac.set_speed_duplex(Speed::Speed100, true);
    assert_eq!(m.get(MAC_GLOBAL_CONTROL), (1 << 8) | 1 | MAC_GLOBAL_FULL_DUPLEX);
}

#[test]
fn mdio_read_write_and_poll() {
    let m = MockEmac::new();
    m.mdio_read_val.set(0xABCD);
    let emac = new_driver(&m);
    m.clear_log();
    assert_eq!(emac.mdio_read(1, 2), Ok(0xABCD));
    let read_cmd = 1 | (2 << 5) | MAC_MDIO_CTRL_RW_READ | MAC_MDIO_CTRL_START;
    assert_eq!(
        m.log(),
        vec![
            Op::RegWrite(MAC_MDIO_DATA, 0),
            Op::RegWrite(MAC_MDIO_CONTROL, read_cmd),
            Op::RegRead(MAC_MDIO_CONTROL),
            Op::RegRead(MAC_MDIO_DATA),
        ]
    );
    assert_eq!(m.get(MAC_MDIO_CONTROL) & MAC_MDIO_CTRL_START, 0);

    m.clear_log();
    assert_eq!(emac.mdio_write(1, 2, 0xBEEF), Ok(()));
    let write_cmd = 1 | (2 << 5) | MAC_MDIO_CTRL_START;
    assert_eq!(
        m.log(),
        vec![
            Op::RegWrite(MAC_MDIO_DATA, 0xBEEF),
            Op::RegWrite(MAC_MDIO_CONTROL, write_cmd),
            Op::RegRead(MAC_MDIO_CONTROL),
        ]
    );
    assert_eq!(m.get(MAC_MDIO_DATA), 0xBEEF);

    m.clear_log();
    assert!(emac.mdio_read(0x20, 0).is_err());
    assert!(emac.mdio_write(0, 0x20, 1).is_err());
    assert!(m.log().is_empty());
}

#[test]
fn mdio_poll_bounded_timeout() {
    let m = MockEmac::new();
    m.mdio_stuck.set(true);
    let emac = new_driver(&m).with_poll_limit(4);
    m.clear_log();
    assert_eq!(emac.mdio_read(1, 2), Err(ERR_MDIO_TIMEOUT));
    let log = m.log();
    assert_eq!(log.len(), 2 + 4);
    assert_eq!(log[0], Op::RegWrite(MAC_MDIO_DATA, 0));
    assert_eq!(
        log[1],
        Op::RegWrite(MAC_MDIO_CONTROL, 1 | (2 << 5) | MAC_MDIO_CTRL_RW_READ | MAC_MDIO_CTRL_START)
    );
    assert_eq!(log.iter().filter(|op| **op == Op::RegRead(MAC_MDIO_CONTROL)).count(), 4);
    assert!(!log.contains(&Op::RegRead(MAC_MDIO_DATA)));

    m.clear_log();
    assert_eq!(emac.mdio_write(1, 2, 0x1234), Err(ERR_MDIO_TIMEOUT));
    let log = m.log();
    assert_eq!(log.len(), 2 + 4);
    assert_eq!(log[0], Op::RegWrite(MAC_MDIO_DATA, 0x1234));
    assert_eq!(log.iter().filter(|op| **op == Op::RegRead(MAC_MDIO_CONTROL)).count(), 4);
}

#[test]
fn tx_post_sync_fence_and_retire() {
    let m = MockEmac::new();
    let mut emac = new_driver(&m);
    emac.init_tx_ring(0x1000, 4).unwrap();
    assert_eq!(m.get(DMA_TX_BASE), 0x1000);
    m.clear_log();

    let payload = b"hello";
    assert_eq!(emac.post_tx(0x2000, payload), Ok(()));
    let want_desc = build_tx_desc(0x2000, payload.len() as u16, false).unwrap();
    assert_eq!(want_desc[0], TX_DESC0_OWN);
    assert_eq!(want_desc[3], 0);
    assert_eq!(m.desc_raw(0x1000), want_desc);
    assert_eq!(m.buf_raw(0x2000), payload);
    assert_eq!(
        m.log(),
        vec![
            Op::BufWrite(0x2000, payload.to_vec()),
            Op::SyncDevice(0x2000, payload.len()),
            Op::DescWrite(0x1000, want_desc),
            Op::Fence(Ordering::Release),
            Op::RegWrite(DMA_TX_POLL_DEMAND, 1),
        ]
    );

    m.clear_log();
    assert_eq!(emac.retire_tx(), Ok(0));
    assert_eq!(m.log(), vec![Op::Fence(Ordering::Acquire), Op::DescRead(0x1000)]);

    m.device_complete_tx(0x1000);
    m.clear_log();
    assert_eq!(emac.retire_tx(), Ok(1));
    assert_eq!(
        m.log(),
        vec![Op::Fence(Ordering::Acquire), Op::DescRead(0x1000), Op::DescWrite(0x1000, [0; 4]),]
    );
    m.clear_log();
    assert_eq!(emac.retire_tx(), Ok(0));
    assert!(m.log().is_empty());
}

#[test]
fn rx_harvest_refill_and_poll_demand() {
    let m = MockEmac::new();
    let mut emac = new_driver(&m);
    emac.init_rx_ring(0x2000, 2, 64, &[0x3000, 0x3100]).unwrap();
    assert_eq!(m.get(DMA_RX_BASE), 0x2000);
    assert_eq!(m.desc_raw(0x2000), [RX_DESC0_OWN, 64, 0x3000, 0]);
    assert_eq!(m.desc_raw(0x2010), [RX_DESC0_OWN, 64 | RX_DESC1_END_RING, 0x3100, 0]);

    let frame = b"frame-data";
    m.complete_rx(0x2000, 0x3000, (frame.len() as u32) | RX_DESC0_FIRST | RX_DESC0_LAST, frame);
    m.clear_log();
    let mut out = [0u8; 64];
    assert_eq!(emac.harvest_rx(&mut out), Ok(RxOutcome::Frame(frame.len())));
    assert_eq!(&out[..frame.len()], frame);
    let refill = build_rx_desc(0x3000, 64, false).unwrap();
    assert_eq!(m.desc_raw(0x2000), refill);
    assert_eq!(
        m.log(),
        vec![
            Op::Fence(Ordering::Acquire),
            Op::DescRead(0x2000),
            Op::SyncCpu(0x3000, 64),
            Op::BufRead(0x3000, frame.len()),
            Op::DescWrite(0x2000, refill),
            Op::SyncDevice(0x2000, 16),
            Op::Fence(Ordering::Release),
            Op::RegWrite(DMA_RX_POLL_DEMAND, 1),
        ]
    );

    m.clear_log();
    assert_eq!(emac.harvest_rx(&mut out), Ok(RxOutcome::NoFrame));
    assert_eq!(m.log(), vec![Op::Fence(Ordering::Acquire), Op::DescRead(0x2010)]);
}

fn rx_drop_case(desc0: u32, data: &[u8], want: &'static str) {
    let m = MockEmac::new();
    let mut emac = new_driver(&m);
    emac.init_rx_ring(0x2000, 2, 64, &[0x3000, 0x3100]).unwrap();
    m.complete_rx(0x2000, 0x3000, desc0, data);
    m.clear_log();
    let mut out = [0u8; 64];
    assert_eq!(emac.harvest_rx(&mut out), Ok(RxOutcome::Dropped(want)));
    let log = m.log();
    assert!(
        !log.iter().any(|op| matches!(op, Op::BufRead(..))),
        "dropped frame read buffer: {log:?}"
    );
    assert!(log.contains(&Op::SyncCpu(0x3000, 64)));
    let refill = build_rx_desc(0x3000, 64, false).unwrap();
    assert!(log.contains(&Op::DescWrite(0x2000, refill)));
    assert!(log.contains(&Op::SyncDevice(0x2000, 16)));
    assert!(log.contains(&Op::RegWrite(DMA_RX_POLL_DEMAND, 1)));
    assert_eq!(m.desc_raw(0x2000), refill);
}

#[test]
fn rx_harvest_drops_bad_frames_and_refills() {
    let len = 8u32;
    rx_drop_case(len | RX_DESC0_LAST, b"12345678", "k1_emac: RX missing FIRST");
    rx_drop_case(len | RX_DESC0_FIRST, b"12345678", "k1_emac: RX missing LAST");
    rx_drop_case(
        len | RX_DESC0_FIRST | RX_DESC0_LAST | RX_DESC0_CRC_ERR,
        b"12345678",
        "k1_emac: RX CRC error",
    );
    rx_drop_case(RX_DESC0_FIRST | RX_DESC0_LAST, b"", "k1_emac: RX bad length");
    rx_drop_case(65 | RX_DESC0_FIRST | RX_DESC0_LAST, &[0u8; 64], "k1_emac: RX bad length");
}

#[test]
fn tx_and_rx_ring_wrap_sets_end_ring() {
    let m = MockEmac::new();
    let mut emac = new_driver(&m);
    emac.init_tx_ring(0x1000, 2).unwrap();
    emac.post_tx(0x2000, b"one").unwrap();
    assert_eq!(m.desc_raw(0x1000)[1] & TX_DESC1_END_RING, 0);

    m.clear_log();
    assert_eq!(emac.post_tx(0x2100, b"two"), Err(ERR_TX_RING_FULL));
    assert!(m.log().is_empty());
    m.device_complete_tx(0x1000);
    emac.retire_tx().unwrap();

    m.clear_log();
    emac.post_tx(0x2100, b"two").unwrap();
    assert_eq!(m.desc_raw(0x1010)[1] & TX_DESC1_END_RING, TX_DESC1_END_RING);
    assert_eq!(m.log().last(), Some(&Op::RegWrite(DMA_TX_POLL_DEMAND, 1)));
    m.device_complete_tx(0x1010);
    emac.retire_tx().unwrap();

    emac.post_tx(0x2000, b"three").unwrap();
    assert_eq!(m.desc_raw(0x1000)[1] & TX_DESC1_END_RING, 0);

    let m2 = MockEmac::new();
    let mut rx = new_driver(&m2);
    rx.init_rx_ring(0x2000, 2, 64, &[0x3000, 0x3100]).unwrap();
    assert_eq!(m2.desc_raw(0x2000)[1] & RX_DESC1_END_RING, 0);
    assert_eq!(m2.desc_raw(0x2010)[1] & RX_DESC1_END_RING, RX_DESC1_END_RING);
    let mut out = [0u8; 64];
    m2.complete_rx(0x2000, 0x3000, 4 | RX_DESC0_FIRST | RX_DESC0_LAST, b"aaaa");
    assert_eq!(rx.harvest_rx(&mut out), Ok(RxOutcome::Frame(4)));
    assert_eq!(m2.desc_raw(0x2000)[1] & RX_DESC1_END_RING, 0);
    m2.complete_rx(0x2010, 0x3100, 4 | RX_DESC0_FIRST | RX_DESC0_LAST, b"bbbb");
    assert_eq!(rx.harvest_rx(&mut out), Ok(RxOutcome::Frame(4)));
    assert_eq!(&out[..4], b"bbbb");
    assert_eq!(m2.desc_raw(0x2010)[1] & RX_DESC1_END_RING, RX_DESC1_END_RING);
    m2.complete_rx(0x2000, 0x3000, 4 | RX_DESC0_FIRST | RX_DESC0_LAST, b"cccc");
    assert_eq!(rx.harvest_rx(&mut out), Ok(RxOutcome::Frame(4)));
    assert_eq!(&out[..4], b"cccc");
    assert_eq!(m2.desc_raw(0x2000)[1] & RX_DESC1_END_RING, 0);
}

#[test]
fn apmu_rgmii_and_delayline_encoding() {
    assert_eq!(EthPort::Eth0.apmu_base(), 0x3E4);
    assert_eq!(EthPort::Eth1.apmu_base(), 0x3EC);
    assert_eq!(EthPort::Eth0.apmu_ctrl_offset(), 0x3E4);
    assert_eq!(EthPort::Eth0.apmu_dline_offset(), 0x3E8);
    assert_eq!(EthPort::Eth1.apmu_ctrl_offset(), 0x3EC);
    assert_eq!(EthPort::Eth1.apmu_dline_offset(), 0x3F0);

    assert_eq!(DlineStep::Ps15_6.tenths_ps(), 156);
    assert_eq!(DlineStep::Ps24_4.tenths_ps(), 244);
    assert_eq!(DlineStep::Ps29_7.tenths_ps(), 297);
    assert_eq!(DlineStep::Ps35_1.tenths_ps(), 351);
    assert_eq!(DlineStep::Ps15_6.code(), 0);
    assert_eq!(DlineStep::Ps24_4.code(), 1);
    assert_eq!(DlineStep::Ps29_7.code(), 2);
    assert_eq!(DlineStep::Ps35_1.code(), 3);

    assert_eq!(delay_ps_to_code(0, DlineStep::Ps15_6), Ok(0));
    assert_eq!(delay_ps_to_code(250, DlineStep::Ps15_6), Ok(16));
    assert_eq!(delay_ps_to_code(250, DlineStep::Ps24_4), Ok(10));
    assert_eq!(delay_ps_to_code(250, DlineStep::Ps29_7), Ok(8));
    assert_eq!(delay_ps_to_code(250, DlineStep::Ps35_1), Ok(7));
    assert!(delay_ps_to_code(4000, DlineStep::Ps15_6).is_err());

    assert_eq!(RgmiiDelay::none().encode(), Ok(DLINE_RX_EN | DLINE_TX_EN));
    let eth1 = RgmiiDelay::orange_pi_rv2_eth1();
    assert_eq!(eth1.tx_ps, 250);
    let enc = eth1.encode().unwrap();
    assert_eq!(enc, DLINE_RX_EN | DLINE_TX_EN | (16 << DLINE_TX_CODE_SHIFT));
    assert_eq!(enc, 0x1001_0001);
    let stepped = encode_dline(0, 250, DlineStep::Ps15_6, DlineStep::Ps24_4).unwrap();
    assert_eq!(
        stepped,
        DLINE_RX_EN | DLINE_TX_EN | (1 << DLINE_TX_STEP_SHIFT) | (10 << DLINE_TX_CODE_SHIFT)
    );

    let m = MockEmac::new();
    m.set(EthPort::Eth1.apmu_ctrl_offset(), APMU_FUNC_CLK_SEL | APMU_RGMII_TX_CLK_SEL | (1 << 20));
    m.set(EthPort::Eth1.apmu_dline_offset(), u32::MAX);
    m.clear_log();
    assert_eq!(program_apmu_rgmii(&m, EthPort::Eth1, eth1), Ok(()));
    let ctrl_want = (1 << 20) | APMU_PHY_INTF_RGMII | APMU_AXI_SINGLE_ID;
    assert_eq!(m.get(EthPort::Eth1.apmu_ctrl_offset()), ctrl_want);
    let dline_want = (!DLINE_CONFIG_MASK) | enc;
    assert_eq!(m.get(EthPort::Eth1.apmu_dline_offset()), dline_want);
    assert_eq!(
        m.log(),
        vec![
            Op::RegRead(0x3EC),
            Op::RegWrite(0x3EC, ctrl_want),
            Op::RegRead(0x3F0),
            Op::RegWrite(0x3F0, dline_want),
        ]
    );

    m.clear_log();
    let bad = RgmiiDelay { rx_ps: 0, tx_ps: 5000 };
    assert!(program_apmu_rgmii(&m, EthPort::Eth0, bad).is_err());
    assert!(m.log().is_empty());
}

#[test]
fn dma_bounds_reject_high_addresses() {
    assert_eq!(dma32(0xFFFF_FFFF), Ok(u32::MAX));
    assert_eq!(dma32(0x1_0000_0000), Err(ERR_DMA_RANGE));
    assert_eq!(check_dma_range(0xFFFF_FFFF, 1), Ok(0xFFFF_FFFF));
    assert_eq!(check_dma_range(0xFFFF_FFFF, 2), Err(ERR_DMA_RANGE));
    assert_eq!(check_ring_range(0xFFFF_FFF0, 1), Ok(0xFFFF_FFF0));
    assert_eq!(check_ring_range(0xFFFF_FFF0, 2), Err(ERR_DMA_RANGE));
    assert!(check_ring_range(0x1000, 0).is_err());
    assert_eq!(desc_addr(0xFFFF_FFF0, 0), Ok(0xFFFF_FFF0));
    assert_eq!(desc_addr(0xFFFF_FFF0, 1), Err(ERR_DMA_RANGE));
    assert!(desc_addr(0, usize::MAX).is_err());
    assert!(build_rx_desc(0x1_0000_0000, 64, false).is_err());
    assert!(build_rx_desc(0xFFFF_FFF0, 32, false).is_err());
    assert!(build_rx_desc(0x1000, 0, false).is_err());
    assert!(build_rx_desc(0x1000, 0x1000, false).is_err());
    assert!(build_tx_desc(0x1_0000_0000, 64, false).is_err());
    assert!(build_tx_desc(0xFFFF_FFF0, 32, false).is_err());
    assert!(build_tx_desc(0x1000, 0, false).is_err());
    assert!(build_tx_desc(0x1000, 0x1000, false).is_err());

    let m = MockEmac::new();
    let mut emac = new_driver(&m);
    assert!(emac.init_tx_ring(0x1_0000_0000, 4).is_err());
    assert!(emac.init_tx_ring(0xFFFF_FFF8, 2).is_err());
    assert!(emac.init_rx_ring(0x2000, 2, 64, &[0x3000]).is_err());
    assert!(emac.init_rx_ring(0x2000, 2, 0, &[0x3000, 0x3100]).is_err());
    assert!(emac.init_rx_ring(0x2000, 2, 0x1000, &[0x3000, 0x3100]).is_err());
    assert!(emac.init_rx_ring(0x2000, 2, 64, &[0x1_0000_0000, 0x3100]).is_err());
    assert!(m.log().is_empty());

    emac.init_tx_ring(0x1000, 4).unwrap();
    m.clear_log();
    assert_eq!(emac.post_tx(0x1_0000_0000, b"x"), Err(ERR_DMA_RANGE));
    assert!(m.log().is_empty());
    assert_eq!(emac.post_tx(0x2000, &[0u8; 0x1000]), Err("k1_emac: invalid TX buffer size"));
    assert!(m.log().is_empty());

    assert_eq!(tx_desc_write(&m, 0x1_0000_0000, [0; 4]), Err(ERR_DMA_RANGE));
    assert_eq!(rx_desc_write(&m, 0x1_0000_0000, [0; 4]), Err(ERR_DMA_RANGE));
    assert!(read_desc_checked(&m, 0x1_0000_0000).is_err());
    assert!(write_desc_checked(&m, 0x1_0000_0000, [0; 4]).is_err());
    assert!(write_tx_base(&m, 0x1_0000_0000).is_err());
    assert!(write_rx_base(&m, 0x1_0000_0000).is_err());
    assert!(m.log().is_empty());
}

#[test]
fn uninitialized_rings_and_small_rx_output_error() {
    let m = MockEmac::new();
    let mut emac = new_driver(&m);
    assert!(emac.post_tx(0x2000, b"x").is_err());
    assert!(emac.retire_tx().is_err());
    let mut out = [0u8; 64];
    assert!(emac.harvest_rx(&mut out).is_err());

    emac.init_rx_ring(0x2000, 1, 64, &[0x3000]).unwrap();
    m.complete_rx(0x2000, 0x3000, 4 | RX_DESC0_FIRST | RX_DESC0_LAST, b"data");
    m.clear_log();
    let mut tiny = [0u8; 8];
    assert!(emac.harvest_rx(&mut tiny).is_err());
    assert!(m.log().is_empty());
}
