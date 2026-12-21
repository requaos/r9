//! Host tests for the BCM2711 GENET v5 driver core.

use core::sync::atomic::Ordering;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::Result;
use crate::bcm_genet::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    RegRead(usize),
    RegWrite(usize, u32),
    FrameAlloc(u64, usize),
    FrameFree(u64),
    RegisterBuffer(u64, usize),
    FrameRead(u64, usize, usize),
    FrameWrite(u64, usize),
    SyncDevice(u64, usize),
    SyncCpu(u64, usize),
    Fence(Ordering),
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
    regs: BTreeMap<usize, u32>,
    log: Rc<RefCell<Vec<Event>>>,
    mdio_read_val: u16,
    mdio_post_busy: u32,
    mdio_busy_left: u32,
    mdio_stuck: bool,
    mdio_read_fail: bool,
}

#[derive(Clone)]
struct MockRegs {
    state: Rc<RefCell<RegState>>,
}

impl MockRegs {
    fn new(log: &Rc<RefCell<Vec<Event>>>) -> Self {
        Self {
            state: Rc::new(RefCell::new(RegState {
                regs: BTreeMap::new(),
                log: log.clone(),
                mdio_read_val: 0,
                mdio_post_busy: 0,
                mdio_busy_left: 0,
                mdio_stuck: false,
                mdio_read_fail: false,
            })),
        }
    }

    fn set(&self, off: usize, val: u32) {
        self.state.borrow_mut().regs.insert(off, val);
    }

    fn get(&self, off: usize) -> u32 {
        self.state.borrow().regs.get(&off).copied().unwrap_or(0)
    }

    fn set_mdio(&self, read_val: u16, post_busy: u32, stuck: bool) {
        let mut s = self.state.borrow_mut();
        s.mdio_read_val = read_val;
        s.mdio_post_busy = post_busy;
        s.mdio_stuck = stuck;
    }

    fn set_mdio_read_fail(&self, fail: bool) {
        self.state.borrow_mut().mdio_read_fail = fail;
    }

    fn seed_mdio_busy(&self, reads: u32) {
        let mut s = self.state.borrow_mut();
        s.mdio_busy_left = reads;
        s.regs.insert(UMAC_MDIO_CMD, MDIO_START_BUSY);
    }
}

impl GenetRegs for MockRegs {
    fn read32(&self, off: usize) -> u32 {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::RegRead(off));
        if off == UMAC_MDIO_CMD {
            let mut val = s.regs.get(&off).copied().unwrap_or(0);
            if val & MDIO_START_BUSY != 0 {
                if s.mdio_stuck {
                    return val;
                }
                if s.mdio_busy_left > 0 {
                    s.mdio_busy_left -= 1;
                    return val;
                }
                val &= !MDIO_START_BUSY;
                if val & MDIO_READ != 0 {
                    val = (val & !MDIO_DATA_MASK) | u32::from(s.mdio_read_val);
                    if s.mdio_read_fail {
                        val |= MDIO_READ_FAIL;
                    }
                }
                s.regs.insert(off, val);
            }
            return val;
        }
        s.regs.get(&off).copied().unwrap_or(0)
    }

    fn write32(&self, off: usize, val: u32) {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::RegWrite(off, val));
        if off == INTRL2_0_CLEAR {
            let stat = s.regs.entry(INTRL2_0_STAT).or_insert(0);
            *stat &= !val;
            return;
        }
        s.regs.insert(off, val);
        if off == UMAC_MDIO_CMD && val & MDIO_START_BUSY != 0 {
            s.mdio_busy_left = s.mdio_post_busy;
        }
    }
}

struct DmaState {
    frames: BTreeMap<u64, Vec<u8>>,
    free: Vec<u64>,
    next_phys: u64,
    override_alloc: Option<u64>,
    fail_alloc: bool,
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
                frames: BTreeMap::new(),
                free: Vec::new(),
                next_phys: 0x3000_0000,
                override_alloc: None,
                fail_alloc: false,
                log: log.clone(),
            })),
        }
    }

    fn frame(&self, phys: u64) -> Vec<u8> {
        self.state.borrow().frames.get(&phys).cloned().unwrap_or_default()
    }

    fn put_frame(&self, phys: u64, data: &[u8]) {
        self.state.borrow_mut().frames.insert(phys, data.to_vec());
    }

    fn set_override_alloc(&self, phys: Option<u64>) {
        self.state.borrow_mut().override_alloc = phys;
    }

    fn set_fail_alloc(&self, fail: bool) {
        self.state.borrow_mut().fail_alloc = fail;
    }
}

impl GenetDma for MockDma {
    fn alloc_frame(&self, len: usize) -> Result<u64> {
        let mut s = self.state.borrow_mut();
        if s.fail_alloc {
            return Err("mock: alloc failed");
        }
        if let Some(phys) = s.override_alloc {
            s.log.borrow_mut().push(Event::FrameAlloc(phys, len));
            return Ok(phys);
        }
        let phys = if let Some(phys) = s.free.pop() {
            phys
        } else {
            let phys = s.next_phys;
            s.next_phys += 0x1000;
            phys
        };
        check_dma_range(phys, len)?;
        s.frames.insert(phys, vec![0u8; len]);
        s.log.borrow_mut().push(Event::FrameAlloc(phys, len));
        Ok(phys)
    }

    fn free_frame(&self, phys: u64) {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::FrameFree(phys));
        s.frames.remove(&phys);
        s.free.push(phys);
    }

    fn register_buffer(&self, phys: u64, len: usize) -> Result<()> {
        check_dma_range(phys, len)?;
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::RegisterBuffer(phys, len));
        s.frames.entry(phys).or_insert_with(|| vec![0u8; len]);
        Ok(())
    }

    fn read_frame(&self, phys: u64, offset: usize, dst: &mut [u8]) -> Result<()> {
        let s = self.state.borrow();
        s.log.borrow_mut().push(Event::FrameRead(phys, offset, dst.len()));
        let frame = s.frames.get(&phys).ok_or("mock: unknown frame")?;
        let end = offset.checked_add(dst.len()).ok_or("mock: frame range")?;
        if end > frame.len() {
            return Err("mock: frame read out of range");
        }
        dst.copy_from_slice(&frame[offset..end]);
        Ok(())
    }

    fn write_frame(&self, phys: u64, src: &[u8]) -> Result<()> {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::FrameWrite(phys, src.len()));
        s.frames.insert(phys, src.to_vec());
        Ok(())
    }

    fn sync_for_device(&self, phys: u64, len: usize) {
        let s = self.state.borrow();
        s.log.borrow_mut().push(Event::SyncDevice(phys, len));
    }

    fn sync_for_cpu(&self, phys: u64, len: usize) {
        let s = self.state.borrow();
        s.log.borrow_mut().push(Event::SyncCpu(phys, len));
    }

    fn fence(&self, order: Ordering) {
        let s = self.state.borrow();
        s.log.borrow_mut().push(Event::Fence(order));
    }
}

fn setup() -> (MockRegs, MockDma, Rc<RefCell<Vec<Event>>>) {
    let log = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new(&log);
    let dma = MockDma::new(&log);
    (regs, dma, log)
}

fn test_cfg(ring_len: usize, poll_limit: usize) -> GenetConfig {
    GenetConfig { ring_len, rx_buf_len: RX_BUF_LEN, poll_limit }
}

#[test]
fn umac_reset_flushes_rbuf_and_tbuf() {
    let (regs, dma, log) = setup();
    regs.set(UMAC_CMD, 0x1234);
    let mut drv = Genet::new(&regs, &dma);
    drv.reset();
    assert_subsequence(
        &log.borrow(),
        &[
            Event::RegWrite(SYS_RBUF_FLUSH_CTRL, 0),
            Event::RegWrite(UMAC_CMD, 0),
            Event::RegWrite(UMAC_CMD, UMAC_SW_RESET | UMAC_LCL_LOOP_EN),
            Event::RegWrite(UMAC_CMD, 0),
            Event::RegWrite(SYS_RBUF_FLUSH_CTRL, SYS_RBUF_FLUSH),
            Event::RegWrite(SYS_TBUF_FLUSH_CTRL, SYS_TBUF_FLUSH),
            Event::RegWrite(SYS_RBUF_FLUSH_CTRL, 0),
            Event::RegWrite(SYS_TBUF_FLUSH_CTRL, 0),
        ],
    );
    assert_eq!(regs.get(UMAC_CMD), 0);
    assert_eq!(regs.get(SYS_RBUF_FLUSH_CTRL), 0);
    assert_eq!(regs.get(SYS_TBUF_FLUSH_CTRL), 0);
}

#[test]
fn init_umac_programs_mac_and_rbuf() {
    let (regs, dma, log) = setup();
    let mut drv = Genet::new(&regs, &dma);
    drv.init_umac([0x02, 0x00, 0x11, 0x22, 0x33, 0x44]).unwrap();
    assert_eq!(regs.get(UMAC_MAC0), 0x0200_1122);
    assert_eq!(regs.get(UMAC_MAC1), 0x3344);
    assert_eq!(regs.get(UMAC_MAX_FRAME_LEN), MAX_FRAME_LEN as u32);
    assert_ne!(regs.get(RBUF_CTRL) & RBUF_ALIGN_2B, 0);
    assert_eq!(regs.get(RBUF_TBUF_SIZE_CTRL), 1);
    let mib_reset = UMAC_MIB_RESET_RX | UMAC_MIB_RESET_RUNT | UMAC_MIB_RESET_TX;
    assert_subsequence(
        &log.borrow(),
        &[
            Event::RegWrite(UMAC_CMD, UMAC_SW_RESET | UMAC_LCL_LOOP_EN),
            Event::RegWrite(UMAC_MIB_CTRL, mib_reset),
            Event::RegWrite(UMAC_MIB_CTRL, 0),
            Event::RegWrite(UMAC_MAC0, 0x0200_1122),
            Event::RegWrite(UMAC_MAC1, 0x3344),
        ],
    );
    assert_eq!(drv.set_max_frame_len(0), Err(ERR_MAX_FRAME));
    assert_eq!(drv.set_max_frame_len(MAX_FRAME_LEN_LIMIT + 1), Err(ERR_MAX_FRAME));
}

#[test]
fn mac_address_speed_duplex_and_controls() {
    let (regs, dma, _log) = setup();
    let drv = Genet::new(&regs, &dma);
    drv.set_mac_address([0x02, 0x00, 0x11, 0x22, 0x33, 0x44]);
    assert_eq!(regs.get(UMAC_MAC0), 0x0200_1122);
    assert_eq!(regs.get(UMAC_MAC1), 0x3344);

    regs.set(UMAC_CMD, 1 << 20);
    for (speed, full, hd) in [
        (Speed::Mbps10, true, false),
        (Speed::Mbps10, false, true),
        (Speed::Mbps100, true, false),
        (Speed::Mbps100, false, true),
        (Speed::Mbps1000, true, false),
        (Speed::Mbps1000, false, true),
    ] {
        drv.configure_speed_duplex(speed, full);
        let val = regs.get(UMAC_CMD);
        assert_eq!((val >> UMAC_SPEED_SHIFT) & 0x3, speed.bits());
        assert_eq!(val & UMAC_HD_ENA != 0, hd);
        assert_ne!(val & (1 << 20), 0);
    }

    drv.set_mac_enable(true);
    assert_eq!(regs.get(UMAC_CMD) & (UMAC_TX_EN | UMAC_RX_EN), UMAC_TX_EN | UMAC_RX_EN);
    drv.set_mac_enable(false);
    assert_eq!(regs.get(UMAC_CMD) & (UMAC_TX_EN | UMAC_RX_EN), 0);
    drv.set_promiscuous(true);
    assert_ne!(regs.get(UMAC_CMD) & UMAC_PROMISC, 0);
    drv.set_promiscuous(false);
    assert_eq!(regs.get(UMAC_CMD) & UMAC_PROMISC, 0);
}

#[test]
fn rgmii_oob_control() {
    let (regs, dma, _log) = setup();
    let drv = Genet::new(&regs, &dma);
    regs.set(EXT_RGMII_OOB_CTRL, OOB_DISABLE | RGMII_LINK);
    drv.configure_rgmii(true);
    assert_eq!(regs.get(SYS_PORT_CTRL), SYS_PORT_CTRL_EXT_GPHY);
    let val = regs.get(EXT_RGMII_OOB_CTRL);
    assert_ne!(val & RGMII_MODE_EN, 0);
    assert_eq!(val & OOB_DISABLE, 0);
    assert_eq!(val & ID_MODE_DIS, 0);
    assert_eq!(val & RGMII_LINK, 0);

    drv.configure_rgmii(false);
    assert_ne!(regs.get(EXT_RGMII_OOB_CTRL) & ID_MODE_DIS, 0);

    drv.set_rgmii_link(true);
    let val = regs.get(EXT_RGMII_OOB_CTRL);
    assert_ne!(val & RGMII_LINK, 0);
    assert_eq!(val & OOB_DISABLE, 0);
    drv.set_rgmii_link(false);
    assert_eq!(regs.get(EXT_RGMII_OOB_CTRL) & RGMII_LINK, 0);
}

#[test]
fn mdio_read_write_poll() {
    let (regs, dma, log) = setup();
    let drv = Genet::new(&regs, &dma);
    regs.set_mdio(0xABCD, 2, false);
    regs.seed_mdio_busy(1);
    assert_eq!(drv.mdio_read(PHY_ADDR, 2), Ok(0xABCD));
    let read_cmd =
        (1 << MDIO_PMD_SHIFT) | (2 << MDIO_REG_SHIFT) | MDIO_READ | MDIO_START_BUSY;
    let events = log.borrow().clone();
    assert_eq!(events.len(), 7);
    assert_eq!(events[0], Event::RegRead(UMAC_MDIO_CMD));
    assert_eq!(events[1], Event::RegRead(UMAC_MDIO_CMD));
    assert_eq!(events[2], Event::RegWrite(UMAC_MDIO_CMD, read_cmd));
    assert_eq!(events[3..7], [Event::RegRead(UMAC_MDIO_CMD); 4]);

    log.borrow_mut().clear();
    regs.set_mdio(0, 2, false);
    assert_eq!(drv.mdio_write(PHY_ADDR, 4, 0xBEEF), Ok(()));
    let write_cmd = (1 << MDIO_PMD_SHIFT)
        | (4 << MDIO_REG_SHIFT)
        | MDIO_WRITE
        | 0xBEEFu32
        | MDIO_START_BUSY;
    let events = log.borrow().clone();
    assert_eq!(events.len(), 5);
    assert_eq!(events[0], Event::RegRead(UMAC_MDIO_CMD));
    assert_eq!(events[1], Event::RegWrite(UMAC_MDIO_CMD, write_cmd));
    assert_eq!(events[2..5], [Event::RegRead(UMAC_MDIO_CMD); 3]);
    assert_eq!(regs.get(UMAC_MDIO_CMD) & MDIO_DATA_MASK, 0xBEEF);
}

#[test]
fn mdio_timeout_range_and_read_fail() {
    let (regs, dma, _log) = setup();
    let drv = Genet::with_config(&regs, &dma, test_cfg(4, 3));
    regs.set_mdio(0, 0, true);
    assert_eq!(drv.mdio_read(PHY_ADDR, 2), Err(ERR_MDIO_TIMEOUT));
    assert_eq!(drv.mdio_write(PHY_ADDR, 2, 0x1234), Err(ERR_MDIO_TIMEOUT));
    assert_eq!(drv.mdio_read(0x20, 0), Err(ERR_MDIO_RANGE));
    assert_eq!(drv.mdio_write(0, 0x20, 0), Err(ERR_MDIO_RANGE));

    regs.set_mdio(0, 0, false);
    regs.set(UMAC_MDIO_CMD, 0);
    regs.set_mdio_read_fail(true);
    assert_eq!(drv.mdio_read(PHY_ADDR, 2), Err(ERR_MDIO_READ_FAIL));
}

#[test]
fn ring_descriptor_and_ring_offset_math() {
    assert_eq!(rdma_desc_offset(0), Ok(0x2000));
    assert_eq!(rdma_desc_offset(1), Ok(0x200C));
    assert_eq!(rdma_desc_offset(2), Ok(0x2018));
    assert_eq!(rdma_desc_offset(255), Ok(0x2000 + 255 * 12));
    assert_eq!(rdma_desc_offset(256), Err(ERR_DESC_INDEX));
    assert_eq!(tdma_desc_offset(0), Ok(0x4000));
    assert_eq!(tdma_desc_offset(1), Ok(0x400C));
    assert_eq!(tdma_desc_offset(255), Ok(0x4000 + 255 * 12));
    assert_eq!(tdma_desc_offset(256), Err(ERR_DESC_INDEX));

    assert_eq!(RDMA_RING_REGS_BASE, 0x2C00);
    assert_eq!(TDMA_RING_REGS_BASE, 0x4C00);
    assert_eq!(RDMA_DEFAULT_RING_BASE, 0x2C00 + 16 * 0x40);
    assert_eq!(RDMA_DEFAULT_RING_BASE, 0x3000);
    assert_eq!(TDMA_DEFAULT_RING_BASE, 0x4C00 + 16 * 0x40);
    assert_eq!(TDMA_DEFAULT_RING_BASE, 0x5000);
    assert_eq!(RDMA_GLOBAL_BASE, RDMA_REG_BASE + 0x1040);
    assert_eq!(RDMA_GLOBAL_BASE, 0x3040);
    assert_eq!(TDMA_GLOBAL_BASE, TDMA_REG_BASE + 0x1040);
    assert_eq!(TDMA_GLOBAL_BASE, 0x5040);
    assert_eq!(rdma_ring_reg(16, DMA_RING_PROD_INDEX), Ok(0x3004));
    assert_eq!(tdma_ring_reg(16, DMA_RING_CONS_INDEX), Ok(0x5008));
    assert_eq!(rdma_ring_reg(17, 0), Err("genet: ring index out of range"));
}

#[test]
fn ring16_tx_and_rx_init_registers() {
    let (regs, dma, log) = setup();
    let mut drv = Genet::with_config(&regs, &dma, test_cfg(4, 10));
    drv.init_tx_ring().unwrap();
    let base = TDMA_DEFAULT_RING_BASE;
    assert_eq!(base, 0x5000);
    assert_eq!(regs.get(base + DMA_RING_WRITE_PTR), 0);
    assert_eq!(regs.get(base + DMA_RING_PROD_INDEX), 0);
    assert_eq!(regs.get(base + DMA_RING_CONS_INDEX), 0);
    assert_eq!(regs.get(base + DMA_RING_BUF_SIZE), (4 << 16) | RX_BUF_LEN as u32);
    assert_eq!(regs.get(base + DMA_RING_START_ADDR), 0);
    assert_eq!(regs.get(base + DMA_RING_END_ADDR), 4 * 3 - 1);
    assert_eq!(regs.get(base + DMA_RING_MBUF_DONE_THRESH), MBUF_DONE_THRESHOLD);
    assert_eq!(regs.get(TDMA_SCB_BURST_SIZE), DMA_MAX_BURST_LENGTH);
    assert_eq!(regs.get(TDMA_RING_CFG), DMA_RING_CFG_RING16);
    assert_eq!(regs.get(TDMA_CTRL), DMA_CTRL_ENABLE_RING16);
    let events = log.borrow().clone();
    assert!(events.contains(&Event::RegWrite(0x500C, (4 << 16) | RX_BUF_LEN as u32)));
    assert!(events.contains(&Event::RegWrite(0x5040, DMA_RING_CFG_RING16)));

    log.borrow_mut().clear();
    let bufs = [0x1000_0000u64, 0x1000_1000, 0x1000_2000, 0x1000_3000];
    drv.init_rx_ring_buffers(&bufs).unwrap();
    let base = RDMA_DEFAULT_RING_BASE;
    assert_eq!(base, 0x3000);
    assert_eq!(regs.get(base + DMA_RING_PROD_INDEX), 0);
    assert_eq!(regs.get(base + DMA_RING_CONS_INDEX), 0);
    assert_eq!(regs.get(base + DMA_RING_BUF_SIZE), (4 << 16) | RX_BUF_LEN as u32);
    assert_eq!(regs.get(base + DMA_RING_START_ADDR), 0);
    assert_eq!(regs.get(base + DMA_RING_END_ADDR), 4 * 3 - 1);
    assert_eq!(regs.get(base + DMA_RING_XON_XOFF_THRESH), DMA_FC_THRESH_VALUE);
    assert_eq!(regs.get(RDMA_SCB_BURST_SIZE), DMA_MAX_BURST_LENGTH);
    assert_eq!(regs.get(RDMA_RING_CFG), DMA_RING_CFG_RING16);
    assert_eq!(regs.get(RDMA_CTRL), DMA_CTRL_ENABLE_RING16);
    for (i, phys) in bufs.iter().enumerate() {
        let off = rdma_desc_offset(i).unwrap();
        assert_eq!(regs.get(off + DMA_DESC_LENGTH_STATUS), 0);
        assert_eq!(regs.get(off + DMA_DESC_ADDRESS_LO), *phys as u32);
        assert_eq!(regs.get(off + DMA_DESC_ADDRESS_HI), (*phys >> 32) as u32);
    }
    let events = log.borrow().clone();
    assert_subsequence(
        &events,
        &[
            Event::RegisterBuffer(bufs[0], RX_BUF_LEN),
            Event::SyncDevice(bufs[0], RX_BUF_LEN),
            Event::RegWrite(0x2000 + DMA_DESC_ADDRESS_LO, 0x1000_0000),
            Event::RegWrite(0x2000 + DMA_DESC_ADDRESS_HI, 0),
            Event::RegWrite(0x2000 + DMA_DESC_LENGTH_STATUS, 0),
            Event::RegWrite(0x200C + DMA_DESC_ADDRESS_LO, 0x1000_1000),
            Event::Fence(Ordering::Release),
            Event::RegWrite(0x304C, DMA_MAX_BURST_LENGTH),
            Event::RegWrite(0x3040, DMA_RING_CFG_RING16),
            Event::RegWrite(0x3044, DMA_CTRL_ENABLE_RING16),
        ],
    );
}

#[test]
fn rx_ring_auto_alloc() {
    let (regs, dma, _log) = setup();
    let mut drv = Genet::with_config(&regs, &dma, test_cfg(2, 10));
    drv.init_rx_ring().unwrap();
    assert_eq!(regs.get(0x2000 + DMA_DESC_ADDRESS_LO), 0x3000_0000);
    assert_eq!(regs.get(0x2000 + DMA_DESC_ADDRESS_HI), 0);
    assert_eq!(regs.get(0x200C + DMA_DESC_ADDRESS_LO), 0x3000_1000);
    assert_eq!(dma.frame(0x3000_0000).len(), RX_BUF_LEN);
    assert_eq!(dma.frame(0x3000_1000).len(), RX_BUF_LEN);
}

#[test]
fn tx_submit_sync_fence_and_retire() {
    let (regs, dma, log) = setup();
    let mut drv = Genet::with_config(&regs, &dma, test_cfg(4, 10));
    drv.init_tx_ring().unwrap();
    log.borrow_mut().clear();

    assert_eq!(drv.tx_submit(&[]), Err(ERR_TX_FRAME_LEN));
    let oversize = vec![0u8; MAX_FRAME_LEN + 1];
    assert_eq!(drv.tx_submit(&oversize), Err(ERR_TX_FRAME_LEN));

    let frame = b"hello";
    drv.tx_submit(frame).unwrap();
    let phys = 0x3000_0000u64;
    let desc = tdma_desc_offset(0).unwrap();
    let len_stat = (5u32 << DMA_BUFLENGTH_SHIFT)
        | DMA_SOP
        | DMA_EOP
        | DMA_TX_APPEND_CRC
        | DMA_TX_QTAG;
    assert_eq!(regs.get(desc + DMA_DESC_LENGTH_STATUS), len_stat);
    assert_eq!(regs.get(desc + DMA_DESC_ADDRESS_LO), phys as u32);
    assert_eq!(regs.get(desc + DMA_DESC_ADDRESS_HI), 0);
    assert_eq!(dma.frame(phys), frame);
    assert_eq!(regs.get(TDMA_DEFAULT_RING_BASE + DMA_RING_PROD_INDEX), 1);

    let events = log.borrow().clone();
    let prod_write = Event::RegWrite(TDMA_DEFAULT_RING_BASE + DMA_RING_PROD_INDEX, 1);
    assert_subsequence(
        &events,
        &[
            Event::FrameAlloc(phys, 5),
            Event::FrameWrite(phys, 5),
            Event::SyncDevice(phys, 5),
            Event::RegWrite(desc + DMA_DESC_ADDRESS_LO, phys as u32),
            Event::RegWrite(desc + DMA_DESC_ADDRESS_HI, 0),
            Event::RegWrite(desc + DMA_DESC_LENGTH_STATUS, len_stat),
            Event::Fence(Ordering::Release),
            prod_write,
        ],
    );
    let sync_pos = events.iter().position(|e| *e == Event::SyncDevice(phys, 5)).unwrap();
    let fence_pos = events
        .iter()
        .position(|e| *e == Event::Fence(Ordering::Release))
        .unwrap();
    let prod_pos = events.iter().position(|e| *e == prod_write).unwrap();
    assert!(sync_pos < fence_pos);
    assert!(fence_pos < prod_pos);

    log.borrow_mut().clear();
    assert_eq!(drv.tx_retire(), Ok(0));
    let events = log.borrow().clone();
    assert_eq!(events[0], Event::RegRead(TDMA_DEFAULT_RING_BASE + DMA_RING_CONS_INDEX));
    assert!(!events.contains(&Event::FrameFree(phys)));

    regs.set(TDMA_DEFAULT_RING_BASE + DMA_RING_CONS_INDEX, 1);
    log.borrow_mut().clear();
    assert_eq!(drv.tx_retire(), Ok(1));
    assert_subsequence(
        &log.borrow(),
        &[Event::RegRead(TDMA_DEFAULT_RING_BASE + DMA_RING_CONS_INDEX), Event::FrameFree(phys)],
    );
    assert_eq!(drv.tx_retire(), Ok(0));
}

#[test]
fn tx_ring_full_and_wrap() {
    let (regs, dma, _log) = setup();
    let mut drv = Genet::with_config(&regs, &dma, test_cfg(2, 10));
    drv.init_tx_ring().unwrap();
    drv.tx_submit(b"aa").unwrap();
    drv.tx_submit(b"bbb").unwrap();
    assert_eq!(drv.tx_submit(b"cccc"), Err(ERR_TX_RING_FULL));
    assert_eq!(regs.get(TDMA_DEFAULT_RING_BASE + DMA_RING_PROD_INDEX), 2);
    let desc0 = tdma_desc_offset(0).unwrap();
    let desc1 = tdma_desc_offset(1).unwrap();
    assert_eq!(regs.get(desc0 + DMA_DESC_ADDRESS_LO), 0x3000_0000);
    assert_eq!(regs.get(desc1 + DMA_DESC_ADDRESS_LO), 0x3000_1000);

    regs.set(TDMA_DEFAULT_RING_BASE + DMA_RING_CONS_INDEX, 2);
    assert_eq!(drv.tx_retire(), Ok(2));
    assert!(dma.frame(0x3000_0000).is_empty());
    drv.tx_submit(b"wrap").unwrap();
    assert_eq!(regs.get(TDMA_DEFAULT_RING_BASE + DMA_RING_PROD_INDEX), 3);
    let new_phys = regs.get(desc0 + DMA_DESC_ADDRESS_LO) as u64;
    assert_ne!(new_phys, 0x3000_0000);
    assert_eq!(dma.frame(new_phys), b"wrap");
}

#[test]
fn rx_harvest_align_strip_and_refill() {
    let (regs, dma, log) = setup();
    let mut drv = Genet::with_config(&regs, &dma, test_cfg(4, 10));
    drv.init_umac([0x02, 0x00, 0x11, 0x22, 0x33, 0x44]).unwrap();
    let bufs = [0x1000_0000u64, 0x1000_1000, 0x1000_2000, 0x1000_3000];
    drv.init_rx_ring_buffers(&bufs).unwrap();

    let raw = b"\x00\x00hello world";
    dma.put_frame(bufs[0], raw);
    let desc = rdma_desc_offset(0).unwrap();
    let len_stat = ((raw.len() as u32) << DMA_BUFLENGTH_SHIFT) | DMA_SOP | DMA_EOP;
    regs.set(desc + DMA_DESC_LENGTH_STATUS, len_stat);
    regs.set(RDMA_DEFAULT_RING_BASE + DMA_RING_PROD_INDEX, 1);
    log.borrow_mut().clear();

    let new_phys = 0x3000_0000u64;
    let mut out = [0u8; 64];
    assert_eq!(drv.rx_harvest(&mut out), Ok(Some(11)));
    assert_eq!(&out[..11], b"hello world");
    assert_subsequence(
        &log.borrow(),
        &[
            Event::RegRead(RDMA_DEFAULT_RING_BASE + DMA_RING_PROD_INDEX),
            Event::RegRead(desc + DMA_DESC_LENGTH_STATUS),
            Event::SyncCpu(bufs[0], raw.len()),
            Event::FrameRead(bufs[0], 2, 11),
            Event::FrameAlloc(new_phys, RX_BUF_LEN),
            Event::SyncDevice(new_phys, RX_BUF_LEN),
            Event::RegWrite(desc + DMA_DESC_ADDRESS_LO, new_phys as u32),
            Event::RegWrite(desc + DMA_DESC_ADDRESS_HI, 0),
            Event::RegWrite(desc + DMA_DESC_LENGTH_STATUS, 0),
            Event::Fence(Ordering::Release),
            Event::FrameFree(bufs[0]),
            Event::RegWrite(RDMA_DEFAULT_RING_BASE + DMA_RING_CONS_INDEX, 1),
        ],
    );
    assert_eq!(regs.get(desc + DMA_DESC_ADDRESS_LO), new_phys as u32);
    assert_eq!(regs.get(desc + DMA_DESC_LENGTH_STATUS), 0);
    assert_eq!(regs.get(RDMA_DEFAULT_RING_BASE + DMA_RING_CONS_INDEX), 1);
    assert_eq!(drv.rx_harvest(&mut out), Ok(None));
}

#[test]
fn rx_harvest_without_align() {
    let (regs, dma, log) = setup();
    let mut drv = Genet::with_config(&regs, &dma, test_cfg(2, 10));
    drv.configure_rbuf(false);
    let bufs = [0x1000_0000u64, 0x1000_1000];
    drv.init_rx_ring_buffers(&bufs).unwrap();
    let raw = b"frame";
    dma.put_frame(bufs[0], raw);
    let desc = rdma_desc_offset(0).unwrap();
    let len_stat = ((raw.len() as u32) << DMA_BUFLENGTH_SHIFT) | DMA_SOP | DMA_EOP;
    regs.set(desc + DMA_DESC_LENGTH_STATUS, len_stat);
    regs.set(RDMA_DEFAULT_RING_BASE + DMA_RING_PROD_INDEX, 1);
    log.borrow_mut().clear();
    let mut out = [0u8; 32];
    assert_eq!(drv.rx_harvest(&mut out), Ok(Some(5)));
    assert_eq!(&out[..5], b"frame");
    assert!(log.borrow().contains(&Event::FrameRead(bufs[0], 0, 5)));
}

#[test]
fn rx_harvest_error_still_refills() {
    let (regs, dma, _log) = setup();
    let mut drv = Genet::with_config(&regs, &dma, test_cfg(2, 10));
    drv.configure_rbuf(true);
    let bufs = [0x1000_0000u64, 0x1000_1000];
    drv.init_rx_ring_buffers(&bufs).unwrap();
    dma.put_frame(bufs[0], b"\x00\x00bad");
    let desc = rdma_desc_offset(0).unwrap();
    let len_stat = (5u32 << DMA_BUFLENGTH_SHIFT) | DMA_SOP | DMA_EOP | DMA_RX_CRC_ERROR;
    regs.set(desc + DMA_DESC_LENGTH_STATUS, len_stat);
    regs.set(RDMA_DEFAULT_RING_BASE + DMA_RING_PROD_INDEX, 1);
    let mut out = [0u8; 32];
    assert_eq!(drv.rx_harvest(&mut out), Err(ERR_RX_FRAME));
    assert_eq!(regs.get(desc + DMA_DESC_ADDRESS_LO), 0x3000_0000);
    assert_eq!(regs.get(RDMA_DEFAULT_RING_BASE + DMA_RING_CONS_INDEX), 1);

    dma.put_frame(bufs[1], b"\x00\x00data");
    let len_stat = (6u32 << DMA_BUFLENGTH_SHIFT) | DMA_SOP | DMA_EOP;
    regs.set(rdma_desc_offset(1).unwrap() + DMA_DESC_LENGTH_STATUS, len_stat);
    regs.set(RDMA_DEFAULT_RING_BASE + DMA_RING_PROD_INDEX, 2);
    let mut tiny = [0u8; 2];
    assert_eq!(drv.rx_harvest(&mut tiny), Err(ERR_RX_BUF_SMALL));
    assert_eq!(regs.get(RDMA_DEFAULT_RING_BASE + DMA_RING_CONS_INDEX), 2);
}

#[test]
fn dma_ceiling_helpers_and_descriptors() {
    assert_eq!(check_dma_addr(0xBFFF_FFFF), Ok(()));
    assert_eq!(check_dma_addr(DMA_CEILING), Err(ERR_DMA_CEILING));
    assert_eq!(check_dma_addr(0x1_0000_0000), Err(ERR_DMA_CEILING));
    assert_eq!(check_dma_range(0xBFFF_F000, 0x1000), Ok(()));
    assert_eq!(check_dma_range(0xBFFF_F000, 0x1001), Err(ERR_DMA_CEILING));
    assert_eq!(check_dma_range(DMA_CEILING, 1), Err(ERR_DMA_CEILING));
    assert_eq!(check_dma_range(0xFFFF_FFF0, 0x20), Err(ERR_DMA_CEILING));
    assert_eq!(ERR_DMA_CEILING, "genet: DMA address above 3GiB ceiling");

    let desc = build_tx_desc(0x1234_5678, 64).unwrap();
    assert_eq!(
        desc,
        [
            (64u32 << DMA_BUFLENGTH_SHIFT) | DMA_SOP | DMA_EOP | DMA_TX_APPEND_CRC | DMA_TX_QTAG,
            0x1234_5678,
            0,
        ]
    );
    assert!(build_tx_desc(0xBFFF_F000, 64).is_ok());
    assert_eq!(build_tx_desc(DMA_CEILING, 64), Err(ERR_DMA_CEILING));
    assert_eq!(build_tx_desc(0x1000_0000, 0), Err(ERR_TX_FRAME_LEN));
    assert_eq!(build_rx_desc(DMA_CEILING, RX_BUF_LEN), Err(ERR_DMA_CEILING));
    assert_eq!(build_rx_desc(0x1000_0000, 0), Err(ERR_RX_BUF_LEN));
    assert_eq!(build_rx_desc(0xBFFF_0000, RX_BUF_LEN), Ok([0, 0xBFFF_0000, 0]));

    assert_eq!(decode_rx_len_stat((10u32 << 16) | DMA_SOP | DMA_EOP, true), Ok(8));
    assert_eq!(decode_rx_len_stat((10u32 << 16) | DMA_SOP | DMA_EOP, false), Ok(10));
    assert_eq!(decode_rx_len_stat((2u32 << 16) | DMA_SOP | DMA_EOP, true), Err(ERR_RX_FRAME));
    assert_eq!(
        decode_rx_len_stat((10u32 << 16) | DMA_SOP | DMA_EOP | DMA_RX_OV, false),
        Err(ERR_RX_FRAME)
    );
}

#[test]
fn driver_rejects_bad_dma_buffers_and_alloc() {
    let (regs, dma, log) = setup();
    let mut drv = Genet::with_config(&regs, &dma, test_cfg(2, 10));
    let bad = [0x1000_0000u64, DMA_CEILING];
    assert_eq!(drv.init_rx_ring_buffers(&bad), Err(ERR_DMA_CEILING));
    assert!(log.borrow().is_empty());
    assert_eq!(dma.register_buffer(DMA_CEILING, 64), Err(ERR_DMA_CEILING));

    let good = [0xBFFF_F000u64, 0xBFFF_F800];
    drv.init_rx_ring_buffers(&good).unwrap();
    assert_eq!(regs.get(0x2000 + DMA_DESC_ADDRESS_LO), 0xBFFF_F000);

    let (regs, dma, log) = setup();
    let mut drv = Genet::with_config(&regs, &dma, test_cfg(2, 10));
    drv.init_tx_ring().unwrap();
    dma.set_override_alloc(Some(DMA_CEILING));
    log.borrow_mut().clear();
    assert_eq!(drv.tx_submit(b"data"), Err(ERR_DMA_CEILING));
    let events = log.borrow().clone();
    assert!(events.contains(&Event::FrameAlloc(DMA_CEILING, 4)));
    assert!(!events.contains(&Event::RegWrite(TDMA_DEFAULT_RING_BASE + DMA_RING_PROD_INDEX, 1)));
    assert_eq!(regs.get(TDMA_DEFAULT_RING_BASE + DMA_RING_PROD_INDEX), 0);
    assert_eq!(regs.get(TDMA_DESC_BASE + DMA_DESC_LENGTH_STATUS), 0);

    dma.set_override_alloc(None);
    dma.set_fail_alloc(true);
    assert_eq!(drv.tx_submit(b"data"), Err("mock: alloc failed"));
}

#[test]
fn irq_status_ack_and_masks() {
    let (regs, dma, log) = setup();
    let drv = Genet::new(&regs, &dma);
    let both = INTRL2_0_RXDMA_DONE | INTRL2_0_TXDMA_DONE;
    regs.set(INTRL2_0_STAT, both);
    assert_eq!(drv.irq_status(), both);
    log.borrow_mut().clear();
    assert_eq!(drv.irq_ack(), both);
    assert_eq!(
        &log.borrow()[..],
        &[
            Event::RegRead(INTRL2_0_STAT),
            Event::RegWrite(INTRL2_0_CLEAR, both),
        ]
    );
    assert_eq!(drv.irq_status(), 0);
    drv.irq_enable(INTRL2_0_RXDMA_DONE);
    assert_eq!(regs.get(INTRL2_0_MASK_CLEAR), INTRL2_0_RXDMA_DONE);
    drv.irq_disable(INTRL2_0_TXDMA_DONE);
    assert_eq!(regs.get(INTRL2_0_MASK_SET), INTRL2_0_TXDMA_DONE);
}
