//! Host tests for the DWMAC 4.20a driver. The MMIO and DMA mocks share one
//! event log so ordering checks span both seams.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::dwmac4::{Dwmac, DwmacConfig, DwmacDma, DwmacRegs, Speed, TxDone};

const MAC_CONF: usize = 0x0000;
const MAC_MDIO_ADDR: usize = 0x0200;
const MAC_MDIO_DATA: usize = 0x0204;
const MAC_ADDR0_HI: usize = 0x0300;
const MAC_ADDR0_LO: usize = 0x0304;
const MTL_TXQ0_OP_MODE: usize = 0x0d00;
const MTL_RXQ0_OP_MODE: usize = 0x0d30;
const DMA_MODE: usize = 0x1000;
const DMA_SYS_BUS_MODE: usize = 0x1004;
const DMA_CH0_TX_CONTROL: usize = 0x1104;
const DMA_CH0_RX_CONTROL: usize = 0x1108;
const DMA_CH0_TX_BASE_ADDR_HI: usize = 0x1110;
const DMA_CH0_TX_BASE_ADDR: usize = 0x1114;
const DMA_CH0_RX_BASE_ADDR_HI: usize = 0x1118;
const DMA_CH0_RX_BASE_ADDR: usize = 0x111c;
const DMA_CH0_TX_TAIL_PTR: usize = 0x1120;
const DMA_CH0_RX_TAIL_PTR: usize = 0x1128;
const DMA_CH0_TX_RING_LEN: usize = 0x112c;
const DMA_CH0_RX_RING_LEN: usize = 0x1130;
const DMA_CH0_INTR_ENA: usize = 0x1134;
const DMA_CH0_STAT: usize = 0x1160;

const TX_RING: u64 = 0x1000_0000;
const RX_RING: u64 = 0x2000_0000;
const DESC_LEN: usize = 16;
const RX_FRAME_LEN: usize = 2048;

const OWN: u32 = 1 << 31;
const TX_FD: u32 = 1 << 29;
const TX_LD: u32 = 1 << 28;
const ERR_SUMMARY: u32 = 1 << 15;
const PACKET_SIZE: u32 = 0x7fff;
const RX_IOC: u32 = 1 << 30;
const RX_FD: u32 = 1 << 29;
const RX_LD: u32 = 1 << 28;
const RX_BUF1_VALID: u32 = 1 << 24;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    RegRead(usize),
    RegWrite(usize, u32),
    DescRead(u64),
    DescWrite(u64, [u32; 4]),
    FrameAlloc(u64, usize),
    FrameFree(u64),
    FrameRead(u64, usize),
    FrameWrite(u64, usize),
    SyncDevice(u64, usize),
    SyncCpu(u64, usize),
}

fn assert_subsequence(log: &[Event], expected: &[Event]) {
    let mut rest = log.iter();
    for want in expected {
        assert!(
            rest.any(|got| got == want),
            "missing or out-of-order event: {want:?}\nlog: {log:#?}"
        );
    }
}

struct RegState {
    regs: Vec<u32>,
    log: Rc<RefCell<Vec<Event>>>,
    clear_swr: bool,
    mdio_read_val: u16,
    mdio_post_busy: u32,
    mdio_busy: u32,
    mdio_stuck: bool,
    mdio_pending: Option<u32>,
}

#[derive(Clone)]
struct MockRegs {
    state: Rc<RefCell<RegState>>,
}

impl MockRegs {
    fn new(log: &Rc<RefCell<Vec<Event>>>) -> Self {
        Self {
            state: Rc::new(RefCell::new(RegState {
                regs: vec![0; 0x1200 / 4],
                log: log.clone(),
                clear_swr: true,
                mdio_read_val: 0,
                mdio_post_busy: 0,
                mdio_busy: 0,
                mdio_stuck: false,
                mdio_pending: None,
            })),
        }
    }

    fn set(&self, off: usize, val: u32) {
        self.state.borrow_mut().regs[off / 4] = val;
    }

    fn get(&self, off: usize) -> u32 {
        self.state.borrow().regs[off / 4]
    }

    fn set_clear_swr(&self, clear: bool) {
        self.state.borrow_mut().clear_swr = clear;
    }

    fn set_mdio(&self, read_val: u16, post_busy: u32, stuck: bool) {
        let mut s = self.state.borrow_mut();
        s.mdio_read_val = read_val;
        s.mdio_post_busy = post_busy;
        s.mdio_stuck = stuck;
    }

    fn seed_mdio_busy(&self, reads: u32) {
        let mut s = self.state.borrow_mut();
        s.mdio_busy = reads;
        s.regs[MAC_MDIO_ADDR / 4] |= 1;
    }
}

impl DwmacRegs for MockRegs {
    fn read32(&self, off: usize) -> u32 {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::RegRead(off));
        let idx = off / 4;
        if off == DMA_MODE && s.clear_swr {
            s.regs[idx] &= !1;
        }
        if off == MAC_MDIO_ADDR {
            let mut val = s.regs[idx];
            if val & 1 != 0 && !s.mdio_stuck {
                if s.mdio_busy > 0 {
                    s.mdio_busy -= 1;
                } else {
                    val &= !1;
                    s.regs[idx] = val;
                    if let Some(addr) = s.mdio_pending.take()
                        && (addr >> 2) & 3 == 3
                    {
                        s.regs[MAC_MDIO_DATA / 4] = s.mdio_read_val as u32;
                    }
                }
            }
            return val;
        }
        s.regs[idx]
    }

    fn write32(&self, off: usize, val: u32) {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::RegWrite(off, val));
        let idx = off / 4;
        if off == DMA_CH0_STAT {
            s.regs[idx] &= !val;
            return;
        }
        s.regs[idx] = val;
        if off == MAC_MDIO_ADDR && val & 1 != 0 {
            s.mdio_pending = Some(val);
            s.mdio_busy = s.mdio_post_busy;
        }
    }
}

struct DmaState {
    descs: BTreeMap<u64, [u32; 4]>,
    frames: BTreeMap<u64, Vec<u8>>,
    free: Vec<u64>,
    next_phys: u64,
    log: Rc<RefCell<Vec<Event>>>,
}

#[derive(Clone)]
struct MockDma {
    state: Rc<RefCell<DmaState>>,
}

impl MockDma {
    fn new(log: &Rc<RefCell<Vec<Event>>>) -> Self {
        Self {
            state: Rc::new(RefCell::new(DmaState {
                descs: BTreeMap::new(),
                frames: BTreeMap::new(),
                free: Vec::new(),
                next_phys: 0x3000_0000,
                log: log.clone(),
            })),
        }
    }

    fn desc(&self, phys: u64) -> [u32; 4] {
        self.state.borrow().descs.get(&phys).copied().unwrap_or([0; 4])
    }

    fn data(&self, phys: u64) -> Vec<u8> {
        self.state.borrow().frames.get(&phys).cloned().unwrap_or_default()
    }

    fn complete_tx(&self, phys: u64, error: bool) {
        let mut s = self.state.borrow_mut();
        let desc = s.descs.get_mut(&phys).expect("tx descriptor");
        desc[3] &= !OWN;
        if error {
            desc[3] |= ERR_SUMMARY;
        }
    }

    fn complete_rx(&self, dphys: u64, frame_phys: u64, payload: &[u8], error: bool) {
        let mut s = self.state.borrow_mut();
        s.frames.insert(frame_phys, payload.to_vec());
        let mut status = (payload.len() as u32) & PACKET_SIZE;
        status |= RX_FD | RX_LD;
        if error {
            status |= ERR_SUMMARY;
        }
        s.descs.insert(dphys, [0, 0, 0, status]);
    }
}

impl DwmacDma for MockDma {
    fn read_desc(&self, phys: u64) -> [u32; 4] {
        let s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::DescRead(phys));
        s.descs.get(&phys).copied().unwrap_or([0; 4])
    }

    fn write_desc(&mut self, phys: u64, desc: [u32; 4]) {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::DescWrite(phys, desc));
        s.descs.insert(phys, desc);
    }

    fn alloc_frame(&mut self, len: usize) -> Option<u64> {
        let mut s = self.state.borrow_mut();
        let phys = if let Some(phys) = s.free.pop() {
            phys
        } else {
            let phys = s.next_phys;
            s.next_phys += 0x1000;
            phys
        };
        s.frames.insert(phys, vec![0u8; len]);
        s.log.borrow_mut().push(Event::FrameAlloc(phys, len));
        Some(phys)
    }

    fn free_frame(&mut self, phys: u64) {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::FrameFree(phys));
        s.free.push(phys);
    }

    fn read_frame(&self, phys: u64, dst: &mut [u8]) -> usize {
        let s = self.state.borrow_mut();
        let n = match s.frames.get(&phys) {
            Some(data) => {
                let n = data.len().min(dst.len());
                dst[..n].copy_from_slice(&data[..n]);
                n
            }
            None => 0,
        };
        s.log.borrow_mut().push(Event::FrameRead(phys, n));
        n
    }

    fn write_frame(&mut self, phys: u64, src: &[u8]) -> usize {
        let mut s = self.state.borrow_mut();
        s.frames.insert(phys, src.to_vec());
        s.log.borrow_mut().push(Event::FrameWrite(phys, src.len()));
        src.len()
    }

    fn sync_for_device(&self, phys: u64, len: usize) {
        let s = self.state.borrow();
        s.log.borrow_mut().push(Event::SyncDevice(phys, len));
    }

    fn sync_for_cpu(&self, phys: u64, len: usize) {
        let s = self.state.borrow();
        s.log.borrow_mut().push(Event::SyncCpu(phys, len));
    }
}

type TestEnv = (Dwmac<MockRegs, MockDma>, MockRegs, MockDma, Rc<RefCell<Vec<Event>>>);

fn setup_cfg(ring_len: usize, poll_limit: usize) -> TestEnv {
    let log = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new(&log);
    let dma = MockDma::new(&log);
    let mut cfg = DwmacConfig::new(TX_RING, RX_RING, ring_len);
    cfg.poll_limit = poll_limit;
    let dw = Dwmac::new(regs.clone(), dma.clone(), cfg);
    (dw, regs, dma, log)
}

fn setup(ring_len: usize) -> TestEnv {
    setup_cfg(ring_len, 1000)
}

#[test]
fn dma_reset_and_timeout() {
    let (mut dw, regs, _dma, log) = setup(4);
    assert_eq!(dw.reset_dma(), Ok(()));
    let events = log.borrow().to_vec();
    assert_subsequence(
        &events,
        &[
            Event::RegRead(DMA_MODE),
            Event::RegWrite(DMA_MODE, 1),
            Event::RegRead(DMA_MODE),
        ],
    );
    assert_eq!(regs.get(DMA_MODE) & 1, 0);

    let (mut dw, regs, _dma, log) = setup_cfg(4, 4);
    regs.set_clear_swr(false);
    assert_eq!(dw.reset_dma(), Err("dwmac4: DMA reset timeout"));
    let reads = log
        .borrow()
        .iter()
        .filter(|e| matches!(e, Event::RegRead(off) if *off == DMA_MODE))
        .count();
    assert_eq!(reads, 5);
    assert_ne!(regs.get(DMA_MODE) & 1, 0);
}

#[test]
fn axi_burst_config() {
    let (mut dw, regs, _dma, _log) = setup(4);
    regs.set(DMA_SYS_BUS_MODE, 1 << 31);
    dw.configure_axi();
    let val = regs.get(DMA_SYS_BUS_MODE);
    assert_eq!(val & 0xfe, (1 << 1) | (1 << 2) | (1 << 3));
    assert_eq!((val >> 24) & 0xf, 4);
    assert_eq!((val >> 16) & 0xf, 8);
    assert_ne!(val & (1 << 31), 0);
}

#[test]
fn mtl_store_and_forward_queue0() {
    let (mut dw, regs, _dma, _log) = setup(4);
    regs.set(MTL_TXQ0_OP_MODE, 1 << 16);
    regs.set(MTL_RXQ0_OP_MODE, 1 << 20);
    dw.configure_mtl();
    let tx = regs.get(MTL_TXQ0_OP_MODE);
    assert_ne!(tx & (1 << 1), 0);
    assert_ne!(tx & (1 << 3), 0);
    assert_ne!(tx & (1 << 16), 0);
    let rx = regs.get(MTL_RXQ0_OP_MODE);
    assert_ne!(rx & (1 << 5), 0);
    assert_ne!(rx & (1 << 20), 0);
}

#[test]
fn mac_address_programming() {
    let (mut dw, regs, _dma, _log) = setup(4);
    dw.set_mac_address([0x02, 0x00, 0x11, 0x22, 0x33, 0x44]);
    assert_eq!(regs.get(MAC_ADDR0_HI), (1 << 31) | 0x4433);
    assert_eq!(regs.get(MAC_ADDR0_LO), 0x2211_0002);
}

#[test]
fn link_speed_and_duplex() {
    let (mut dw, regs, _dma, _log) = setup(4);
    regs.set(MAC_CONF, 1 << 16);
    for (speed, full, ps, fes) in [
        (Speed::Mbps10, true, true, false),
        (Speed::Mbps100, false, true, true),
        (Speed::Mbps1000, true, false, false),
        (Speed::Mbps1000, false, false, false),
    ] {
        dw.set_link(speed, full);
        let val = regs.get(MAC_CONF);
        assert_eq!(val & (1 << 15) != 0, ps);
        assert_eq!(val & (1 << 14) != 0, fes);
        assert_eq!(val & (1 << 13) != 0, full);
        assert_ne!(val & (1 << 0), 0);
        assert_ne!(val & (1 << 1), 0);
        assert_ne!(val & (1 << 20), 0);
        assert_ne!(val & (1 << 16), 0);
    }
}

#[test]
fn mdio_read_write_with_polling() {
    let (mut dw, regs, _dma, log) = setup(4);
    regs.set_mdio(0xabcd, 2, false);
    regs.seed_mdio_busy(1);
    assert_eq!(dw.mdio_read(1, 2), Ok(0xabcd));
    let read_addr = (1 << 21) | (2 << 16) | (2 << 8) | (3 << 2) | 1;
    let events = log.borrow().to_vec();
    assert_subsequence(
        &events,
        &[
            Event::RegRead(MAC_MDIO_ADDR),
            Event::RegRead(MAC_MDIO_ADDR),
            Event::RegWrite(MAC_MDIO_DATA, 0),
            Event::RegWrite(MAC_MDIO_ADDR, read_addr),
            Event::RegRead(MAC_MDIO_ADDR),
            Event::RegRead(MAC_MDIO_ADDR),
            Event::RegRead(MAC_MDIO_ADDR),
            Event::RegRead(MAC_MDIO_DATA),
        ],
    );

    log.borrow_mut().clear();
    assert_eq!(dw.mdio_write(1, 4, 0xbeef), Ok(()));
    let write_addr = (1 << 21) | (4 << 16) | (2 << 8) | (1 << 2) | 1;
    let events = log.borrow().to_vec();
    assert_subsequence(
        &events,
        &[
            Event::RegRead(MAC_MDIO_ADDR),
            Event::RegWrite(MAC_MDIO_DATA, 0xbeef),
            Event::RegWrite(MAC_MDIO_ADDR, write_addr),
            Event::RegRead(MAC_MDIO_ADDR),
            Event::RegRead(MAC_MDIO_ADDR),
            Event::RegRead(MAC_MDIO_ADDR),
        ],
    );
    assert_eq!(regs.get(MAC_MDIO_DATA), 0xbeef);
}

#[test]
fn mdio_timeout() {
    let (mut dw, regs, _dma, _log) = setup_cfg(4, 3);
    regs.set_mdio(0, 0, true);
    assert_eq!(dw.mdio_read(1, 2), Err("dwmac4: MDIO timeout"));
    assert_eq!(dw.mdio_write(1, 2, 0x1234), Err("dwmac4: MDIO timeout"));
}

#[test]
fn tx_post_sync_fence_and_retire() {
    let (mut dw, _regs, dma, log) = setup(4);
    assert_eq!(dw.tx_post(&[]), Err("dwmac4: tx frame length"));
    dw.tx_post(b"hello").unwrap();
    let desc = dma.desc(TX_RING);
    let phys = (desc[0] as u64) | ((desc[1] as u64) << 32);
    let expected = [
        phys as u32,
        (phys >> 32) as u32,
        5,
        OWN | TX_FD | TX_LD | 5,
    ];
    assert_eq!(desc, expected);
    assert_eq!(dma.data(phys), b"hello");
    let events = log.borrow().to_vec();
    assert_subsequence(
        &events,
        &[
            Event::FrameAlloc(phys, 5),
            Event::FrameWrite(phys, 5),
            Event::SyncDevice(phys, 5),
            Event::DescWrite(TX_RING, expected),
            Event::SyncDevice(TX_RING, DESC_LEN),
            Event::RegWrite(DMA_CH0_TX_TAIL_PTR, TX_RING as u32),
        ],
    );
    assert!(!events.contains(&Event::FrameFree(phys)));

    log.borrow_mut().clear();
    assert_eq!(dw.tx_retire(), Ok(None));
    assert_eq!(
        *log.borrow(),
        vec![
            Event::SyncCpu(TX_RING, DESC_LEN),
            Event::DescRead(TX_RING),
        ]
    );

    dma.complete_tx(TX_RING, false);
    log.borrow_mut().clear();
    assert_eq!(
        dw.tx_retire(),
        Ok(Some(TxDone {
            index: 0,
            error: false
        }))
    );
    assert_subsequence(
        &log.borrow().to_vec(),
        &[
            Event::SyncCpu(TX_RING, DESC_LEN),
            Event::DescRead(TX_RING),
            Event::FrameFree(phys),
        ],
    );
    assert_eq!(dw.tx_retire(), Ok(None));

    log.borrow_mut().clear();
    dw.tx_post(b"bad").unwrap();
    let dphys = TX_RING + DESC_LEN as u64;
    let desc1 = dma.desc(dphys);
    let phys1 = (desc1[0] as u64) | ((desc1[1] as u64) << 32);
    assert!(log.borrow().contains(&Event::RegWrite(DMA_CH0_TX_TAIL_PTR, dphys as u32)));
    dma.complete_tx(dphys, true);
    assert_eq!(
        dw.tx_retire(),
        Ok(Some(TxDone {
            index: 1,
            error: true
        }))
    );
    assert!(log.borrow().contains(&Event::FrameFree(phys1)));
}

#[test]
fn tx_ring_full_and_wrap() {
    let (mut dw, _regs, dma, log) = setup(4);
    for i in 0u8..4 {
        dw.tx_post(&[i; 8]).unwrap();
    }
    let last_doorbell = log.borrow().iter().rev().find_map(|e| match e {
        Event::RegWrite(off, val) if *off == DMA_CH0_TX_TAIL_PTR => Some(*val),
        _ => None,
    });
    assert_eq!(last_doorbell, Some((TX_RING + 3 * DESC_LEN as u64) as u32));
    assert_eq!(dw.tx_post(b"overflow"), Err("dwmac4: tx ring full"));
    for i in 0..4 {
        let dphys = TX_RING + i as u64 * DESC_LEN as u64;
        dma.complete_tx(dphys, false);
        assert_eq!(dw.tx_retire(), Ok(Some(TxDone { index: i, error: false })));
    }
    log.borrow_mut().clear();
    dw.tx_post(b"wrap").unwrap();
    assert!(log.borrow().contains(&Event::RegWrite(DMA_CH0_TX_TAIL_PTR, TX_RING as u32)));
    dma.complete_tx(TX_RING, false);
    assert_eq!(dw.tx_retire(), Ok(Some(TxDone { index: 0, error: false })));
}

#[test]
fn rx_refill_harvest_and_refill() {
    let (mut dw, _regs, dma, log) = setup(4);
    assert_eq!(dw.rx_refill(), Ok(4));
    let mut bufs = [0u64; 4];
    for (i, slot) in bufs.iter_mut().enumerate() {
        let dphys = RX_RING + i as u64 * DESC_LEN as u64;
        let desc = dma.desc(dphys);
        assert_eq!(desc[2], 0);
        assert_eq!(desc[3], OWN | RX_BUF1_VALID | RX_IOC);
        let phys = (desc[0] as u64) | ((desc[1] as u64) << 32);
        *slot = phys;
        assert_eq!(dma.data(phys).len(), RX_FRAME_LEN);
    }
    let events = log.borrow().to_vec();
    let first = [bufs[0] as u32, (bufs[0] >> 32) as u32, 0, OWN | RX_BUF1_VALID | RX_IOC];
    assert_subsequence(
        &events,
        &[
            Event::FrameAlloc(bufs[0], RX_FRAME_LEN),
            Event::SyncDevice(bufs[0], RX_FRAME_LEN),
            Event::DescWrite(RX_RING, first),
            Event::SyncDevice(RX_RING, DESC_LEN),
            Event::SyncDevice(RX_RING + 3 * DESC_LEN as u64, DESC_LEN),
            Event::RegWrite(DMA_CH0_RX_TAIL_PTR, (RX_RING + 3 * DESC_LEN as u64) as u32),
        ],
    );

    log.borrow_mut().clear();
    let mut out = [0u8; 64];
    assert_eq!(dw.rx_harvest(&mut out), Ok(None));
    assert_eq!(
        *log.borrow(),
        vec![
            Event::SyncCpu(RX_RING, DESC_LEN),
            Event::DescRead(RX_RING),
        ]
    );

    let payload = b"frame-data";
    dma.complete_rx(RX_RING, bufs[0], payload, false);
    log.borrow_mut().clear();
    out.fill(0);
    assert_eq!(dw.rx_harvest(&mut out), Ok(Some(payload.len())));
    assert_eq!(&out[..payload.len()], payload);
    let new_desc = dma.desc(RX_RING);
    let new_phys = (new_desc[0] as u64) | ((new_desc[1] as u64) << 32);
    assert_eq!(
        new_desc,
        [
            new_phys as u32,
            (new_phys >> 32) as u32,
            0,
            OWN | RX_BUF1_VALID | RX_IOC
        ]
    );
    assert_eq!(dma.data(new_phys).len(), RX_FRAME_LEN);
    assert!(dma.data(new_phys).iter().all(|&b| b == 0));
    assert_subsequence(
        &log.borrow().to_vec(),
        &[
            Event::SyncCpu(RX_RING, DESC_LEN),
            Event::DescRead(RX_RING),
            Event::SyncCpu(bufs[0], payload.len()),
            Event::FrameRead(bufs[0], payload.len()),
            Event::FrameFree(bufs[0]),
            Event::FrameAlloc(new_phys, RX_FRAME_LEN),
            Event::SyncDevice(new_phys, RX_FRAME_LEN),
            Event::DescWrite(RX_RING, new_desc),
            Event::SyncDevice(RX_RING, DESC_LEN),
            Event::RegWrite(DMA_CH0_RX_TAIL_PTR, RX_RING as u32),
        ],
    );
    assert_eq!(dw.rx_harvest(&mut out), Ok(None));

    let d1 = RX_RING + DESC_LEN as u64;
    dma.complete_rx(d1, bufs[1], b"bad", true);
    log.borrow_mut().clear();
    assert_eq!(dw.rx_harvest(&mut out), Err("dwmac4: rx frame error"));
    assert_ne!(dma.desc(d1)[3] & OWN, 0);
    assert!(log.borrow().contains(&Event::FrameFree(bufs[1])));

    let d2 = RX_RING + 2 * DESC_LEN as u64;
    let payload2 = b"ten-bytes!";
    dma.complete_rx(d2, bufs[2], payload2, false);
    let mut tiny = [0u8; 4];
    assert_eq!(dw.rx_harvest(&mut tiny), Err("dwmac4: rx buffer too small"));
    assert_eq!(dma.desc(d2)[3] & OWN, 0);
    out.fill(0);
    assert_eq!(dw.rx_harvest(&mut out), Ok(Some(payload2.len())));
    assert_eq!(&out[..payload2.len()], payload2);
}

#[test]
fn ring_configuration_and_start() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new(&log);
    let dma = MockDma::new(&log);
    let cfg = DwmacConfig::new(0x1_1000_0000, 0x1_2000_0000, 8);
    let mut dw = Dwmac::new(regs.clone(), dma, cfg);
    dw.configure_rings().unwrap();
    assert_eq!(regs.get(DMA_CH0_TX_BASE_ADDR_HI), 1);
    assert_eq!(regs.get(DMA_CH0_TX_BASE_ADDR), 0x1000_0000);
    assert_eq!(regs.get(DMA_CH0_RX_BASE_ADDR_HI), 1);
    assert_eq!(regs.get(DMA_CH0_RX_BASE_ADDR), 0x2000_0000);
    assert_eq!(regs.get(DMA_CH0_TX_RING_LEN), 7);
    assert_eq!(regs.get(DMA_CH0_RX_RING_LEN), 7);
    let rx_ctrl = regs.get(DMA_CH0_RX_CONTROL);
    assert_eq!((rx_ctrl >> 1) & 0x3fff, RX_FRAME_LEN as u32);
    let intr = regs.get(DMA_CH0_INTR_ENA);
    assert_eq!(
        intr,
        (1 << 0) | (1 << 6) | (1 << 7) | (1 << 8) | (1 << 12) | (1 << 14) | (1 << 15)
    );
    dw.start_rx();
    assert_ne!(regs.get(DMA_CH0_RX_CONTROL) & 1, 0);
    dw.start_tx();
    assert_ne!(regs.get(DMA_CH0_TX_CONTROL) & 1, 0);
}

#[test]
fn irq_status_and_ack() {
    let (mut dw, regs, _dma, log) = setup(4);
    let status = (1 << 0) | (1 << 6) | (1 << 15);
    regs.set(DMA_CH0_STAT, status);
    assert_eq!(dw.irq_status(), status);
    log.borrow_mut().clear();
    assert_eq!(dw.irq_ack(), status);
    assert_eq!(
        *log.borrow(),
        vec![
            Event::RegRead(DMA_CH0_STAT),
            Event::RegWrite(DMA_CH0_STAT, status),
        ]
    );
    assert_eq!(regs.get(DMA_CH0_STAT), 0);
    assert_eq!(dw.irq_ack(), 0);
}
