//! Host tests for the Motorcomm YT6801 PCIe wrapper over DWMAC4.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::dwmac4::{
    DESC_LEN, DMA_CH0_INTR_ENA, DMA_CH0_RX_BASE_ADDR, DMA_CH0_RX_BASE_ADDR_HI, DMA_CH0_RX_CONTROL,
    DMA_CH0_RX_RING_LEN, DMA_CH0_RX_TAIL_PTR, DMA_CH0_STAT, DMA_CH0_TX_BASE_ADDR,
    DMA_CH0_TX_BASE_ADDR_HI, DMA_CH0_TX_CONTROL, DMA_CH0_TX_RING_LEN, DMA_CH0_TX_TAIL_PTR,
    DMA_CHAN_STATUS_RI, DMA_CHAN_STATUS_TI, DMA_MODE, DMA_SYS_BUS_MODE, DwmacConfig, DwmacDma,
    MAC_ADDR0_HI, MAC_ADDR0_LO, MAC_CONF, MAC_CONF_ACS, MAC_CONF_DM, MAC_CONF_FES, MAC_CONF_PS,
    MAC_CONF_RE, MAC_CONF_TE, MAC_MDIO_ADDR, MAC_MDIO_DATA, MTL_RXQ0_OP_MODE, MTL_TXQ0_OP_MODE,
    RDES3_BUF1_VALID, RDES3_ERROR_SUMMARY, RDES3_INT_ON_COMPLETION, RDES3_OWN,
    RDES3_PACKET_SIZE_MASK, RX_FRAME_LEN, TDES3_ERROR_SUMMARY, TDES3_FD, TDES3_LD, TDES3_OWN,
    TxDone,
};
use crate::phy_yt8531::{
    AUTONEG_POLL_DELAY_US, BMCR, BMCR_ANENABLE, BMCR_ANRESTART, BMCR_RESET, BMSR,
    BMSR_ANEGCOMPLETE, BMSR_LSTATUS, LinkSpeed, LinkState, MdioBus, PHY_STATUS, PHYSID1, PHYSID2,
};
use crate::yt6801::{
    DMA_AXI_BLEN_MASK, DMA_AXI_BLEN4, DMA_AXI_BLEN8, DMA_AXI_BLEN16, DMA_AXI_BLEN32,
    DMA_AXI_RD_OSR_LMT_MASK, DMA_AXI_RD_OSR_LMT_SHIFT, DMA_AXI_WR_OSR_LMT_MASK,
    DMA_AXI_WR_OSR_LMT_SHIFT, DMA_SYS_BUS_EAME, DMA_SYS_BUS_MB, EFUSE_ADDR_MACA0HR,
    EFUSE_ADDR_MACA0LR, EFUSE_LOAD_DELAY_US, EFUSE_OP_CTRL_0, EFUSE_OP_CTRL_1, EFUSE_OP_DONE,
    EFUSE_OP_MODE_MASK, EFUSE_OP_RD_DATA_SHIFT, EFUSE_OP_ROW_READ, EFUSE_OP_START,
    EFUSE_PATCH_MAX_NUM, EFUSE_PATCH_REGION_OFFSET, EPHY_CTRL, EPHY_MDIO_PHY_RESET,
    ERR_EFUSE_INDEX, ERR_EFUSE_NOT_FOUND, ERR_EFUSE_TIMEOUT, EfusePatch, GMAC_OFFSET,
    INT_MODERATION, INT_MODERATION_DEFAULT, INT_MODERATION_TX_SHIFT, MGMT_INT_CTRL0, OOB_WOL_CTRL,
    OOB_WOL_CTRL_DIS, ORANGE_PI_5_PRO_ETH_PERST_GPIO_BANK, ORANGE_PI_5_PRO_ETH_PERST_GPIO_PIN,
    ORANGE_PI_5_PRO_ETH_POWER_DELAY_US, ORANGE_PI_5_PRO_ETH_POWER_GPIO_BANK,
    ORANGE_PI_5_PRO_ETH_POWER_GPIO_PIN, ORANGE_PI_5_PRO_PCIE2X1L2_APB_BASE,
    ORANGE_PI_5_PRO_PCIE2X1L2_APB_SIZE, ORANGE_PI_5_PRO_PCIE2X1L2_BUS_END,
    ORANGE_PI_5_PRO_PCIE2X1L2_BUS_START, ORANGE_PI_5_PRO_PCIE2X1L2_CFG_BASE,
    ORANGE_PI_5_PRO_PCIE2X1L2_CFG_SIZE, ORANGE_PI_5_PRO_PCIE2X1L2_DBI_BASE,
    ORANGE_PI_5_PRO_PCIE2X1L2_DBI_SIZE, ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_ERR,
    ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_LEGACY, ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_MSG,
    ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_PMC, ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_SYS,
    ORANGE_PI_5_PRO_PCIE2X1L2_MEM32_BASE, ORANGE_PI_5_PRO_PCIE2X1L2_MEM64_BASE,
    ORANGE_PI_5_PRO_PCIE2X1L2_MSI_MAP_BASE, ORANGE_PI_5_PRO_PCIE2X1L2_MSI_MAP_SIZE,
    ORANGE_PI_5_PRO_PCIE2X1L2_PHY_BASE, ORANGE_PI_5_PRO_PCIE2X1L2_PHY_SIZE, SYS_RESET,
    SYS_RESET_RESET, YT6801_AXI_RD_OSR_LMT, YT6801_AXI_WR_OSR_LMT, YT6801_BAR0, YT6801_DEVICE_ID,
    YT6801_PCI_ID, YT6801_PHY_ADDR, YT6801_PHY_ID, YT6801_VENDOR_ID, Yt6801, Yt6801Bar,
    Yt6801Devether, mac_from_efuse_words, mac_to_efuse_words, pci_id_matches,
    pci_id_matches_packed,
};

const TX_RING: u64 = 0x1000_0000;
const RX_RING: u64 = 0x2000_0000;
const REG_WORDS: usize = 0x4000 / 4;
const BAR_MAC_CONF: usize = GMAC_OFFSET + MAC_CONF;
const BAR_MAC_ADDR0_HI: usize = GMAC_OFFSET + MAC_ADDR0_HI;
const BAR_MAC_ADDR0_LO: usize = GMAC_OFFSET + MAC_ADDR0_LO;
const BAR_MDIO_ADDR: usize = GMAC_OFFSET + MAC_MDIO_ADDR;
const BAR_MDIO_DATA: usize = GMAC_OFFSET + MAC_MDIO_DATA;
const BAR_MTL_TXQ0: usize = GMAC_OFFSET + MTL_TXQ0_OP_MODE;
const BAR_MTL_RXQ0: usize = GMAC_OFFSET + MTL_RXQ0_OP_MODE;
const BAR_DMA_MODE: usize = GMAC_OFFSET + DMA_MODE;
const BAR_DMA_SYS_BUS_MODE: usize = GMAC_OFFSET + DMA_SYS_BUS_MODE;
const BAR_TX_CONTROL: usize = GMAC_OFFSET + DMA_CH0_TX_CONTROL;
const BAR_RX_CONTROL: usize = GMAC_OFFSET + DMA_CH0_RX_CONTROL;
const BAR_TX_BASE_HI: usize = GMAC_OFFSET + DMA_CH0_TX_BASE_ADDR_HI;
const BAR_TX_BASE: usize = GMAC_OFFSET + DMA_CH0_TX_BASE_ADDR;
const BAR_RX_BASE_HI: usize = GMAC_OFFSET + DMA_CH0_RX_BASE_ADDR_HI;
const BAR_RX_BASE: usize = GMAC_OFFSET + DMA_CH0_RX_BASE_ADDR;
const BAR_TX_TAIL: usize = GMAC_OFFSET + DMA_CH0_TX_TAIL_PTR;
const BAR_RX_TAIL: usize = GMAC_OFFSET + DMA_CH0_RX_TAIL_PTR;
const BAR_TX_RING_LEN: usize = GMAC_OFFSET + DMA_CH0_TX_RING_LEN;
const BAR_RX_RING_LEN: usize = GMAC_OFFSET + DMA_CH0_RX_RING_LEN;
const BAR_INTR_ENA: usize = GMAC_OFFSET + DMA_CH0_INTR_ENA;
const BAR_STAT: usize = GMAC_OFFSET + DMA_CH0_STAT;
const INTR_DEFAULT: u32 =
    (1 << 0) | (1 << 6) | (1 << 7) | (1 << 8) | (1 << 12) | (1 << 14) | (1 << 15);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    BarRead(usize),
    BarWrite(usize, u32),
    Delay(u32),
    DescRead(u64),
    DescWrite(u64, [u32; 4]),
    FrameAlloc(u64, usize),
    FrameFree(u64),
    FrameRead(u64, usize),
    FrameWrite(u64, usize),
    SyncDevice(u64, usize),
    SyncCpu(u64, usize),
}

fn mdio_key(phy: u8, reg: u8) -> u32 {
    (u32::from(phy) << 5) | u32::from(reg)
}

struct BarState {
    regs: Vec<u32>,
    log: Rc<RefCell<Vec<Event>>>,
    clear_swr: bool,
    mdio_regs: BTreeMap<u32, u16>,
    mdio_post_busy: u32,
    mdio_busy: u32,
    mdio_stuck: bool,
    mdio_pending: Option<u32>,
    efuse: Vec<u8>,
    efuse_pending: Option<u8>,
    efuse_busy: u32,
    efuse_post_busy: u32,
    efuse_stuck: bool,
}

#[derive(Clone)]
struct MockBar {
    state: Rc<RefCell<BarState>>,
}

impl MockBar {
    fn new(log: &Rc<RefCell<Vec<Event>>>) -> Self {
        Self {
            state: Rc::new(RefCell::new(BarState {
                regs: vec![0; REG_WORDS],
                log: log.clone(),
                clear_swr: true,
                mdio_regs: BTreeMap::new(),
                mdio_post_busy: 0,
                mdio_busy: 0,
                mdio_stuck: false,
                mdio_pending: None,
                efuse: vec![0; 256],
                efuse_pending: None,
                efuse_busy: 0,
                efuse_post_busy: 0,
                efuse_stuck: false,
            })),
        }
    }

    fn set(&self, off: usize, val: u32) {
        self.state.borrow_mut().regs[off / 4] = val;
    }

    fn get(&self, off: usize) -> u32 {
        self.state.borrow().regs[off / 4]
    }

    fn clear_log(&self) {
        self.state.borrow().log.borrow_mut().clear();
    }

    fn events(&self) -> Vec<Event> {
        self.state.borrow().log.borrow().clone()
    }

    fn set_clear_swr(&self, clear: bool) {
        self.state.borrow_mut().clear_swr = clear;
    }

    fn set_mdio_reg(&self, phy: u8, reg: u8, val: u16) {
        self.state.borrow_mut().mdio_regs.insert(mdio_key(phy, reg), val);
    }

    fn mdio_reg(&self, phy: u8, reg: u8) -> Option<u16> {
        self.state.borrow().mdio_regs.get(&mdio_key(phy, reg)).copied()
    }

    fn set_mdio_post_busy(&self, busy: u32) {
        self.state.borrow_mut().mdio_post_busy = busy;
    }

    fn set_mdio_stuck(&self, stuck: bool) {
        self.state.borrow_mut().mdio_stuck = stuck;
    }

    fn set_efuse_byte(&self, offset: u8, val: u8) {
        self.state.borrow_mut().efuse[usize::from(offset)] = val;
    }

    fn set_efuse_patch(&self, index: u8, addr: u16, data: u32) {
        let patch = EfusePatch { addr, data };
        let base = usize::from(EFUSE_PATCH_REGION_OFFSET)
            + usize::from(index) * crate::yt6801::EFUSE_PATCH_LEN;
        let bytes = patch.to_bytes();
        let mut s = self.state.borrow_mut();
        for (i, b) in bytes.iter().enumerate() {
            s.efuse[base + i] = *b;
        }
    }

    fn set_efuse_post_busy(&self, busy: u32) {
        self.state.borrow_mut().efuse_post_busy = busy;
    }

    fn set_efuse_stuck(&self, stuck: bool) {
        self.state.borrow_mut().efuse_stuck = stuck;
    }
}

impl Yt6801Bar for MockBar {
    fn read32(&self, off: usize) -> u32 {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::BarRead(off));
        let idx = off / 4;
        if off == BAR_DMA_MODE && s.clear_swr {
            s.regs[idx] &= !1;
        }
        if off == BAR_MDIO_ADDR {
            let mut val = s.regs[idx];
            if val & 1 != 0 && !s.mdio_stuck {
                if s.mdio_busy > 0 {
                    s.mdio_busy -= 1;
                } else {
                    val &= !1;
                    s.regs[idx] = val;
                    if let Some(addr) = s.mdio_pending.take() {
                        let op = (addr >> 2) & 3;
                        let phy = ((addr >> 21) & 0x1F) as u8;
                        let reg = ((addr >> 16) & 0x1F) as u8;
                        if op == 3 {
                            let data = s.mdio_regs.get(&mdio_key(phy, reg)).copied().unwrap_or(0);
                            s.regs[BAR_MDIO_DATA / 4] = u32::from(data);
                        }
                    }
                }
            }
            return val;
        }
        if off == EFUSE_OP_CTRL_1 {
            if let Some(addr) = s.efuse_pending
                && !s.efuse_stuck
            {
                if s.efuse_busy > 0 {
                    s.efuse_busy -= 1;
                    return 0;
                }
                let data = u32::from(s.efuse[usize::from(addr)]);
                s.efuse_pending = None;
                return EFUSE_OP_DONE | (data << EFUSE_OP_RD_DATA_SHIFT);
            }
            return 0;
        }
        s.regs[idx]
    }

    fn write32(&self, off: usize, val: u32) {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::BarWrite(off, val));
        let idx = off / 4;
        if off == BAR_STAT {
            s.regs[idx] &= !val;
            return;
        }
        s.regs[idx] = val;
        if off == BAR_MDIO_ADDR && val & 1 != 0 {
            s.mdio_pending = Some(val);
            s.mdio_busy = s.mdio_post_busy;
            let op = (val >> 2) & 3;
            if op == 1 {
                let phy = ((val >> 21) & 0x1F) as u8;
                let reg = ((val >> 16) & 0x1F) as u8;
                let mut data = (s.regs[BAR_MDIO_DATA / 4] & 0xFFFF) as u16;
                if reg == BMCR && data & BMCR_RESET != 0 {
                    data &= !BMCR_RESET;
                }
                s.mdio_regs.insert(mdio_key(phy, reg), data);
            }
        }
        if off == EFUSE_OP_CTRL_0
            && val & EFUSE_OP_START != 0
            && (val & EFUSE_OP_MODE_MASK) == EFUSE_OP_ROW_READ
        {
            let addr = ((val >> crate::yt6801::EFUSE_OP_ADDR_SHIFT) & 0xFF) as u8;
            s.efuse_pending = Some(addr);
            s.efuse_busy = s.efuse_post_busy;
        }
    }

    fn delay_us(&self, us: u32) {
        self.state.borrow().log.borrow_mut().push(Event::Delay(us));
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
        desc[3] &= !TDES3_OWN;
        if error {
            desc[3] |= TDES3_ERROR_SUMMARY;
        }
    }

    fn complete_rx(&self, dphys: u64, frame_phys: u64, payload: &[u8], error: bool) {
        let mut s = self.state.borrow_mut();
        s.frames.insert(frame_phys, payload.to_vec());
        let mut status = (payload.len() as u32) & RDES3_PACKET_SIZE_MASK;
        if error {
            status |= RDES3_ERROR_SUMMARY;
        }
        s.descs.insert(dphys, [0, 0, 0, status]);
    }
}

impl DwmacDma for MockDma {
    fn read_desc(&self, phys: u64) -> [u32; 4] {
        let s = self.state.borrow();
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
        let s = self.state.borrow();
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
        self.state.borrow().log.borrow_mut().push(Event::SyncDevice(phys, len));
    }

    fn sync_for_cpu(&self, phys: u64, len: usize) {
        self.state.borrow().log.borrow_mut().push(Event::SyncCpu(phys, len));
    }
}

type TestEnv = (Yt6801<'static, MockBar, MockDma>, MockBar, MockDma, Rc<RefCell<Vec<Event>>>);

fn setup_cfg(ring_len: usize, poll_limit: usize) -> TestEnv {
    let log = Rc::new(RefCell::new(Vec::new()));
    let bar = MockBar::new(&log);
    let leaked_bar: &'static MockBar = Box::leak(Box::new(bar.clone()));
    let dma = MockDma::new(&log);
    let mut cfg = DwmacConfig::new(TX_RING, RX_RING, ring_len);
    cfg.poll_limit = poll_limit;
    let yt = Yt6801::new(leaked_bar, dma.clone(), cfg);
    (yt, bar, dma, log)
}

fn setup(ring_len: usize) -> TestEnv {
    setup_cfg(ring_len, 1000)
}

fn contains_in_order(events: &[Event], expected: &[Event]) -> bool {
    let mut pos = 0;
    for want in expected {
        match events[pos..].iter().position(|e| e == want) {
            Some(off) => pos += off + 1,
            None => return false,
        }
    }
    true
}

#[test]
fn pci_id_and_board_constants() {
    assert_eq!(YT6801_VENDOR_ID, 0x1F0A);
    assert_eq!(YT6801_DEVICE_ID, 0x6801);
    assert_eq!(YT6801_PCI_ID, 0x6801_1F0A);
    assert!(pci_id_matches(0x1F0A, 0x6801));
    assert!(!pci_id_matches(0x1F0A, 0x6800));
    assert!(!pci_id_matches(0x1F0B, 0x6801));
    assert!(pci_id_matches_packed(YT6801_PCI_ID));
    assert!(!pci_id_matches_packed(0x6801_1F0B));
    assert_eq!(YT6801_BAR0, 0);
    assert_eq!(GMAC_OFFSET, 0x2000);
    assert_eq!(SYS_RESET, 0x152C);
    assert_eq!(EPHY_CTRL, 0x1004);
    assert_eq!(OOB_WOL_CTRL, 0x1010);
    assert_eq!(MGMT_INT_CTRL0, 0x1100);
    assert_eq!(INT_MODERATION, 0x1108);
    assert_eq!(EFUSE_OP_CTRL_0, 0x1500);
    assert_eq!(EFUSE_OP_CTRL_1, 0x1504);
    assert_eq!(EFUSE_PATCH_REGION_OFFSET, 18);
    assert_eq!(YT6801_PHY_ADDR, 0);
    assert_eq!(YT6801_PHY_ID, 0x4F51_E91A);

    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_APB_BASE, 0xFE19_0000);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_APB_SIZE, 0x1_0000);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_DBI_BASE, 0xA_4100_0000);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_DBI_SIZE, 0x40_0000);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_CFG_BASE, 0xF400_0000);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_CFG_SIZE, 0x10_0000);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_PHY_BASE, 0xFEE0_0000);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_PHY_SIZE, 0x100);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_BUS_START, 0x40);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_BUS_END, 0x4F);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_MEM32_BASE, 0xF420_0000);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_MEM64_BASE, 0xA_0000_0000);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_SYS, 253);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_PMC, 252);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_MSG, 251);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_LEGACY, 250);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_ERR, 249);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_MSI_MAP_BASE, 0x4000);
    assert_eq!(ORANGE_PI_5_PRO_PCIE2X1L2_MSI_MAP_SIZE, 0x1000);
    assert_eq!(ORANGE_PI_5_PRO_ETH_POWER_GPIO_BANK, 3);
    assert_eq!(ORANGE_PI_5_PRO_ETH_POWER_GPIO_PIN, 15);
    assert_eq!(ORANGE_PI_5_PRO_ETH_POWER_DELAY_US, 50_000);
    assert_eq!(ORANGE_PI_5_PRO_ETH_PERST_GPIO_BANK, 3);
    assert_eq!(ORANGE_PI_5_PRO_ETH_PERST_GPIO_PIN, 25);
}

#[test]
fn reset_pulses_sys_reset_and_releases_phy() {
    let (yt, bar, _dma, _log) = setup(4);
    bar.set(SYS_RESET, SYS_RESET_RESET | 0x15);
    bar.set(EPHY_CTRL, 0x20);
    bar.clear_log();
    yt.reset();
    assert_eq!(bar.get(SYS_RESET), SYS_RESET_RESET | 0x15);
    assert_eq!(bar.get(EPHY_CTRL), 0x21);
    assert_eq!(
        bar.events(),
        vec![
            Event::BarRead(SYS_RESET),
            Event::BarWrite(SYS_RESET, 0x15),
            Event::BarWrite(SYS_RESET, SYS_RESET_RESET | 0x15),
            Event::BarRead(EPHY_CTRL),
            Event::BarWrite(EPHY_CTRL, 0x21),
        ]
    );
}

#[test]
fn chip_init_disables_oob_wol_and_sets_moderation() {
    let (yt, bar, _dma, _log) = setup(4);
    bar.set(MGMT_INT_CTRL0, 0xDEAD_BEEF);
    bar.set(INT_MODERATION, 0xFFFF_FFFF);
    bar.set(OOB_WOL_CTRL, 0xFFFF_FFFF);
    bar.clear_log();
    yt.init_chip();
    assert_eq!(bar.get(MGMT_INT_CTRL0), 0);
    assert_eq!(
        bar.get(INT_MODERATION),
        (INT_MODERATION_DEFAULT << INT_MODERATION_TX_SHIFT) | INT_MODERATION_DEFAULT
    );
    assert_eq!(bar.get(OOB_WOL_CTRL), OOB_WOL_CTRL_DIS);
    assert_eq!(
        bar.events(),
        vec![
            Event::BarWrite(MGMT_INT_CTRL0, 0),
            Event::BarWrite(
                INT_MODERATION,
                (INT_MODERATION_DEFAULT << INT_MODERATION_TX_SHIFT) | INT_MODERATION_DEFAULT
            ),
            Event::BarWrite(OOB_WOL_CTRL, OOB_WOL_CTRL_DIS),
        ]
    );
}

#[test]
fn efuse_byte_read_polls_until_done_and_times_out() {
    let (yt, bar, _dma, _log) = setup(4);
    bar.set_efuse_post_busy(2);
    bar.set_efuse_byte(0x2A, 0xAB);
    bar.clear_log();
    assert_eq!(yt.read_efuse_byte(0x2A), Ok(0xAB));
    let expected_cmd = EFUSE_OP_ROW_READ | (0x2A << 8) | EFUSE_OP_START;
    let events = bar.events();
    assert_eq!(events[0], Event::BarWrite(EFUSE_OP_CTRL_0, expected_cmd));
    let done_reads = events.iter().filter(|e| **e == Event::BarRead(EFUSE_OP_CTRL_1)).count();
    assert_eq!(done_reads, 3);

    let (yt, bar, _dma, _log) = setup_cfg(4, 4);
    bar.set_efuse_stuck(true);
    bar.clear_log();
    assert_eq!(yt.read_efuse_byte(0x10), Err(ERR_EFUSE_TIMEOUT));
    let reads = bar.events().iter().filter(|e| **e == Event::BarRead(EFUSE_OP_CTRL_1)).count();
    assert_eq!(reads, 4);
}

#[test]
fn efuse_patch_and_mac_decoding() {
    let patch = EfusePatch { addr: EFUSE_ADDR_MACA0LR, data: 0x2233_4455 };
    assert_eq!(patch.to_bytes(), [0x20, 0x15, 0x55, 0x44, 0x33, 0x22]);
    assert_eq!(EfusePatch::from_bytes(patch.to_bytes()), patch);
    let mac = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    let (lr, hr) = mac_to_efuse_words(mac);
    assert_eq!(lr, 0x2233_4455);
    assert_eq!(hr, 0x0211);
    assert_eq!(mac_from_efuse_words(lr, hr), mac);

    let (yt, bar, _dma, _log) = setup(4);
    bar.set_efuse_patch(0, 0x1000, 0xDEAD_BEEF);
    bar.set_efuse_patch(1, EFUSE_ADDR_MACA0LR, lr);
    bar.set_efuse_patch(2, EFUSE_ADDR_MACA0HR, hr);
    bar.set_efuse_patch(3, 0, 0);
    bar.clear_log();
    assert_eq!(yt.mac_from_efuse(), Ok(mac));
    let reads = bar.events().iter().filter(|e| **e == Event::BarRead(EFUSE_OP_CTRL_1)).count();
    assert_eq!(reads, 30);

    let (yt, bar, _dma, _log) = setup(4);
    bar.set_efuse_patch(0, 0, 0);
    assert_eq!(yt.mac_from_efuse(), Err(ERR_EFUSE_NOT_FOUND));
    assert_eq!(yt.read_efuse_patch(EFUSE_PATCH_MAX_NUM as u8), Err(ERR_EFUSE_INDEX));
    assert_eq!(yt.efuse_get_patch_value(0x9999), Ok(None));
}

#[test]
fn probe_mac_resets_delays_and_falls_back() {
    let (yt, bar, _dma, _log) = setup(4);
    bar.set_efuse_patch(0, 0, 0);
    bar.clear_log();
    let fallback = [0x02, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE];
    assert_eq!(yt.probe_mac(Some(fallback)), Ok(fallback));
    let events = bar.events();
    let delay_pos = events.iter().position(|e| *e == Event::Delay(EFUSE_LOAD_DELAY_US));
    let efuse_pos =
        events.iter().position(|e| matches!(e, Event::BarWrite(off, _) if *off == EFUSE_OP_CTRL_0));
    assert!(delay_pos.is_some());
    assert!(efuse_pos.is_some());
    assert!(delay_pos.unwrap() < efuse_pos.unwrap());
    assert!(contains_in_order(
        &events,
        &[
            Event::BarRead(SYS_RESET),
            Event::BarWrite(SYS_RESET, 0),
            Event::BarWrite(SYS_RESET, SYS_RESET_RESET),
            Event::BarRead(EPHY_CTRL),
            Event::BarWrite(EPHY_CTRL, EPHY_MDIO_PHY_RESET),
            Event::Delay(EFUSE_LOAD_DELAY_US),
        ]
    ));

    let (yt, bar, _dma, _log) = setup_cfg(4, 3);
    bar.set_efuse_patch(0, 0, 0);
    assert_eq!(yt.probe_mac(None), Err(ERR_EFUSE_NOT_FOUND));

    let (yt, bar, _dma, _log) = setup_cfg(4, 3);
    bar.set_efuse_stuck(true);
    assert_eq!(yt.probe_mac(Some(fallback)), Err(ERR_EFUSE_TIMEOUT));

    let (yt, bar, _dma, _log) = setup(4);
    let mac = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];
    let (lr, hr) = mac_to_efuse_words(mac);
    bar.set_efuse_patch(0, EFUSE_ADDR_MACA0LR, lr);
    bar.set_efuse_patch(1, EFUSE_ADDR_MACA0HR, hr);
    bar.set_efuse_patch(2, 0, 0);
    assert_eq!(yt.probe_mac(Some(fallback)), Ok(mac));
}

#[test]
fn configure_mac_programs_gmac4_registers_at_bar_offset() {
    let (mut yt, bar, _dma, log) = setup(8);
    let mac = [0x02, 0x00, 0x11, 0x22, 0x33, 0x44];
    let initial_axi =
        (1 << 31) | DMA_AXI_BLEN_MASK | DMA_AXI_WR_OSR_LMT_MASK | DMA_AXI_RD_OSR_LMT_MASK | 0x1;
    bar.set(BAR_DMA_SYS_BUS_MODE, initial_axi);
    assert_eq!(yt.mac(), [0; 6]);
    log.borrow_mut().clear();

    yt.configure_mac(mac).unwrap();

    assert_eq!(yt.mac(), mac);
    assert_eq!(bar.get(MGMT_INT_CTRL0), 0);
    assert_eq!(
        bar.get(INT_MODERATION),
        (INT_MODERATION_DEFAULT << INT_MODERATION_TX_SHIFT) | INT_MODERATION_DEFAULT
    );
    assert_eq!(bar.get(OOB_WOL_CTRL), OOB_WOL_CTRL_DIS);
    assert_eq!(bar.get(BAR_DMA_MODE) & 1, 0);
    let axi = bar.get(BAR_DMA_SYS_BUS_MODE);
    assert_ne!(axi & (1 << 31), 0);
    assert_eq!(axi & 0x1, 1);
    assert_eq!(
        axi & DMA_AXI_BLEN_MASK,
        DMA_AXI_BLEN4 | DMA_AXI_BLEN8 | DMA_AXI_BLEN16 | DMA_AXI_BLEN32
    );
    assert_eq!((axi >> DMA_AXI_WR_OSR_LMT_SHIFT) & 0xF, YT6801_AXI_WR_OSR_LMT);
    assert_eq!((axi >> DMA_AXI_RD_OSR_LMT_SHIFT) & 0xF, YT6801_AXI_RD_OSR_LMT);
    assert_ne!(axi & DMA_SYS_BUS_MB, 0);
    assert_ne!(axi & DMA_SYS_BUS_EAME, 0);
    assert_ne!(bar.get(BAR_MTL_TXQ0) & (1 << 1), 0);
    assert_ne!(bar.get(BAR_MTL_TXQ0) & (1 << 3), 0);
    assert_ne!(bar.get(BAR_MTL_RXQ0) & (1 << 5), 0);
    assert_eq!(bar.get(BAR_MAC_ADDR0_HI), (1 << 31) | 0x4433);
    assert_eq!(bar.get(BAR_MAC_ADDR0_LO), 0x2211_0002);
    assert_eq!(bar.get(BAR_TX_BASE_HI), 0);
    assert_eq!(bar.get(BAR_TX_BASE), TX_RING as u32);
    assert_eq!(bar.get(BAR_RX_BASE_HI), 0);
    assert_eq!(bar.get(BAR_RX_BASE), RX_RING as u32);
    assert_eq!(bar.get(BAR_TX_RING_LEN), 7);
    assert_eq!(bar.get(BAR_RX_RING_LEN), 7);
    assert_eq!((bar.get(BAR_RX_CONTROL) >> 1) & 0x3FFF, RX_FRAME_LEN as u32);
    assert_eq!(bar.get(BAR_INTR_ENA), INTR_DEFAULT);

    yt.start();
    assert_ne!(bar.get(BAR_TX_CONTROL) & 1, 0);
    assert_ne!(bar.get(BAR_RX_CONTROL) & 1, 0);

    let events = log.borrow().clone();
    assert!(contains_in_order(
        &events,
        &[
            Event::BarWrite(BAR_DMA_MODE, 1),
            Event::BarRead(BAR_DMA_SYS_BUS_MODE),
            Event::BarRead(BAR_MTL_TXQ0),
            Event::BarRead(BAR_MTL_RXQ0),
            Event::BarWrite(BAR_MAC_ADDR0_HI, (1 << 31) | 0x4433),
            Event::BarWrite(BAR_MAC_ADDR0_LO, 0x2211_0002),
            Event::BarWrite(BAR_TX_RING_LEN, 7),
            Event::BarWrite(BAR_RX_RING_LEN, 7),
            Event::BarWrite(BAR_INTR_ENA, INTR_DEFAULT),
        ]
    ));
}

#[test]
fn dma_reset_goes_through_bar_window_and_times_out() {
    let (mut yt, bar, _dma, _log) = setup(4);
    bar.clear_log();
    assert_eq!(yt.reset_dma(), Ok(()));
    let events = bar.events();
    assert_eq!(
        events,
        vec![
            Event::BarRead(BAR_DMA_MODE),
            Event::BarWrite(BAR_DMA_MODE, 1),
            Event::BarRead(BAR_DMA_MODE),
        ]
    );

    let (mut yt, bar, _dma, _log) = setup_cfg(4, 3);
    bar.set_clear_swr(false);
    bar.clear_log();
    assert_eq!(yt.reset_dma(), Err("dwmac4: DMA reset timeout"));
    let reads = bar.events().iter().filter(|e| **e == Event::BarRead(BAR_DMA_MODE)).count();
    assert_eq!(reads, 4);
}

#[test]
fn mdio_and_integrated_phy_glue_use_gmac_bars() {
    let (mut yt, bar, _dma, log) = setup(4);
    bar.set_mdio_reg(YT6801_PHY_ADDR, PHYSID1, 0x4F51);
    bar.set_mdio_reg(YT6801_PHY_ADDR, PHYSID2, 0xE91A);
    bar.set_mdio_reg(YT6801_PHY_ADDR, BMCR, BMCR_ANENABLE);
    bar.set_mdio_post_busy(1);
    bar.clear_log();
    assert_eq!(yt.phy_id(), Ok(0x4F51_E91A));
    let events = log.borrow().clone();
    let id_read_addr = (u32::from(PHYSID1) << 16) | (2 << 8) | (3 << 2) | 1;
    assert!(events.contains(&Event::BarWrite(BAR_MDIO_ADDR, id_read_addr)));
    assert!(events.iter().all(|e| match e {
        Event::BarRead(off) | Event::BarWrite(off, _) =>
            *off != MAC_MDIO_ADDR && *off != MAC_MDIO_DATA,
        _ => true,
    }));

    bar.set_mdio_post_busy(0);
    bar.clear_log();
    yt.mdio_write(YT6801_PHY_ADDR, 0x04, 0xBEEF).unwrap();
    assert_eq!(bar.mdio_reg(YT6801_PHY_ADDR, 0x04), Some(0xBEEF));
    let write_addr = (1 << 2) | (2 << 8) | (0x04 << 16) | 1;
    assert!(bar.events().contains(&Event::BarWrite(BAR_MDIO_ADDR, write_addr)));
    assert_eq!(yt.mdio_read(YT6801_PHY_ADDR, 0x04), Ok(0xBEEF));

    bar.clear_log();
    assert_eq!(yt.soft_reset_phy(), Ok(()));
    assert_eq!(bar.mdio_reg(YT6801_PHY_ADDR, BMCR), Some(0));
    assert!(bar.events().iter().any(|e| matches!(e, Event::BarWrite(off, val) if *off == BAR_MDIO_DATA && *val == u32::from(BMCR_RESET))));
    yt.restart_autoneg().unwrap();
    assert_eq!(bar.mdio_reg(YT6801_PHY_ADDR, BMCR), Some(BMCR_ANENABLE | BMCR_ANRESTART));

    assert_eq!(MdioBus::read(&mut yt, YT6801_PHY_ADDR, PHYSID1), Ok(0x4F51));
    MdioBus::delay_us(&mut yt, 123);
    assert!(bar.events().contains(&Event::Delay(123)));

    let (mut yt, bar, _dma, _log) = setup(4);
    bar.set_mdio_reg(YT6801_PHY_ADDR, PHYSID1, 0x1234);
    bar.set_mdio_reg(YT6801_PHY_ADDR, PHYSID2, 0x5678);
    assert_eq!(yt.phy_id(), Err("YT8531: PHY id mismatch"));
    bar.set_mdio_stuck(true);
    assert_eq!(yt.mdio_read(YT6801_PHY_ADDR, PHYSID1), Err("dwmac4: MDIO timeout"));
}

#[test]
fn link_state_reads_and_programs_mac_speed_duplex() {
    let (mut yt, bar, _dma, _log) = setup(4);
    bar.set_mdio_reg(YT6801_PHY_ADDR, BMSR, BMSR_LSTATUS | BMSR_ANEGCOMPLETE);
    bar.set_mdio_reg(YT6801_PHY_ADDR, PHY_STATUS, (2 << 14) | (1 << 13));
    assert_eq!(
        yt.update_link(),
        Ok(LinkState { up: true, speed: LinkSpeed::Speed1000, full_duplex: true })
    );
    let conf = bar.get(BAR_MAC_CONF);
    assert_eq!(conf & MAC_CONF_PS, 0);
    assert_eq!(conf & MAC_CONF_FES, 0);
    assert_ne!(conf & MAC_CONF_DM, 0);
    assert_ne!(conf & MAC_CONF_ACS, 0);
    assert_ne!(conf & MAC_CONF_TE, 0);
    assert_ne!(conf & MAC_CONF_RE, 0);

    bar.set_mdio_reg(YT6801_PHY_ADDR, PHY_STATUS, 1 << 14);
    assert_eq!(
        yt.update_link(),
        Ok(LinkState { up: true, speed: LinkSpeed::Speed100, full_duplex: false })
    );
    let conf = bar.get(BAR_MAC_CONF);
    assert_ne!(conf & MAC_CONF_PS, 0);
    assert_ne!(conf & MAC_CONF_FES, 0);
    assert_eq!(conf & MAC_CONF_DM, 0);

    bar.set_mdio_reg(YT6801_PHY_ADDR, PHY_STATUS, 1 << 13);
    assert_eq!(
        yt.update_link(),
        Ok(LinkState { up: true, speed: LinkSpeed::Speed10, full_duplex: true })
    );
    let conf = bar.get(BAR_MAC_CONF);
    assert_ne!(conf & MAC_CONF_PS, 0);
    assert_eq!(conf & MAC_CONF_FES, 0);
    assert_ne!(conf & MAC_CONF_DM, 0);

    bar.set_mdio_reg(YT6801_PHY_ADDR, BMSR, 0);
    let before = bar.get(BAR_MAC_CONF);
    bar.clear_log();
    assert_eq!(
        yt.update_link(),
        Ok(LinkState { up: false, speed: LinkSpeed::Unknown, full_duplex: false })
    );
    assert_eq!(bar.get(BAR_MAC_CONF), before);
    assert!(
        !bar.events().iter().any(|e| matches!(e, Event::BarWrite(off, _) if *off == BAR_MAC_CONF))
    );

    bar.set_mdio_reg(YT6801_PHY_ADDR, BMSR, BMSR_LSTATUS | BMSR_ANEGCOMPLETE);
    bar.set_mdio_reg(YT6801_PHY_ADDR, PHY_STATUS, (2 << 14) | (1 << 13));
    bar.clear_log();
    assert_eq!(
        yt.wait_link(3),
        Ok(LinkState { up: true, speed: LinkSpeed::Speed1000, full_duplex: true })
    );

    bar.set_mdio_reg(YT6801_PHY_ADDR, BMSR, 0);
    bar.clear_log();
    assert_eq!(yt.wait_link(2), Err("YT8531: autonegotiation timed out"));
    let delays = bar.events().iter().filter(|e| **e == Event::Delay(AUTONEG_POLL_DELAY_US)).count();
    assert_eq!(delays, 2);
}

#[test]
fn tx_post_and_retire_use_gmac_window_and_descriptors() {
    let (mut yt, _bar, dma, log) = setup(4);
    yt.configure_rings().unwrap();
    log.borrow_mut().clear();

    yt.tx_post(b"hello").unwrap();
    let desc = dma.desc(TX_RING);
    let phys = (desc[0] as u64) | ((desc[1] as u64) << 32);
    assert_eq!(desc, [phys as u32, (phys >> 32) as u32, 5, TDES3_OWN | TDES3_FD | TDES3_LD | 5]);
    assert_eq!(dma.data(phys), b"hello");
    let events = log.borrow().clone();
    assert!(events.contains(&Event::FrameAlloc(phys, 5)));
    assert!(events.contains(&Event::FrameWrite(phys, 5)));
    assert!(events.contains(&Event::BarWrite(BAR_TX_TAIL, TX_RING as u32)));
    assert!(
        !events.iter().any(|e| matches!(e, Event::BarWrite(off, _) if *off == DMA_CH0_TX_TAIL_PTR))
    );

    assert_eq!(yt.tx_retire(), Ok(None));
    dma.complete_tx(TX_RING, false);
    assert_eq!(yt.tx_retire(), Ok(Some(TxDone { index: 0, error: false })));
    assert!(log.borrow().contains(&Event::FrameFree(phys)));

    yt.tx_post(b"bad").unwrap();
    let desc1 = dma.desc(TX_RING + DESC_LEN as u64);
    let phys1 = (desc1[0] as u64) | ((desc1[1] as u64) << 32);
    dma.complete_tx(TX_RING + DESC_LEN as u64, true);
    assert_eq!(yt.tx_retire(), Ok(Some(TxDone { index: 1, error: true })));
    assert!(log.borrow().contains(&Event::FrameFree(phys1)));
}

#[test]
fn rx_refill_harvest_and_irq_use_gmac_window() {
    let (mut yt, bar, dma, log) = setup(4);
    yt.configure_rings().unwrap();
    log.borrow_mut().clear();

    assert_eq!(yt.rx_refill(), Ok(4));
    let mut bufs = [0u64; 4];
    for (i, slot) in bufs.iter_mut().enumerate() {
        let dphys = RX_RING + i as u64 * DESC_LEN as u64;
        let desc = dma.desc(dphys);
        assert_eq!(desc[2], 0);
        assert_eq!(desc[3], RDES3_OWN | RDES3_BUF1_VALID | RDES3_INT_ON_COMPLETION);
        *slot = (desc[0] as u64) | ((desc[1] as u64) << 32);
        assert_eq!(dma.data(*slot).len(), RX_FRAME_LEN);
    }
    let events = log.borrow().clone();
    assert!(events.contains(&Event::BarWrite(BAR_RX_TAIL, (RX_RING + 3 * DESC_LEN as u64) as u32)));
    assert!(
        !events.iter().any(|e| matches!(e, Event::BarWrite(off, _) if *off == DMA_CH0_RX_TAIL_PTR))
    );

    let mut out = [0u8; 64];
    assert_eq!(yt.rx_harvest(&mut out), Ok(None));

    let payload = b"frame-data";
    dma.complete_rx(RX_RING, bufs[0], payload, false);
    log.borrow_mut().clear();
    assert_eq!(yt.rx_harvest(&mut out), Ok(Some(payload.len())));
    assert_eq!(&out[..payload.len()], payload);
    let new_desc = dma.desc(RX_RING);
    let new_phys = (new_desc[0] as u64) | ((new_desc[1] as u64) << 32);
    assert_eq!(new_desc[3], RDES3_OWN | RDES3_BUF1_VALID | RDES3_INT_ON_COMPLETION);
    assert_eq!(dma.data(new_phys).len(), RX_FRAME_LEN);
    let events = log.borrow().clone();
    assert!(events.contains(&Event::BarWrite(BAR_RX_TAIL, RX_RING as u32)));
    assert!(events.contains(&Event::FrameFree(bufs[0])));
    assert!(events.contains(&Event::FrameAlloc(new_phys, RX_FRAME_LEN)));

    let d1 = RX_RING + DESC_LEN as u64;
    dma.complete_rx(d1, bufs[1], b"bad", true);
    log.borrow_mut().clear();
    assert_eq!(yt.rx_harvest(&mut out), Err("dwmac4: rx frame error"));
    assert!(log.borrow().contains(&Event::FrameFree(bufs[1])));

    let d2 = RX_RING + 2 * DESC_LEN as u64;
    let payload2 = b"ten-bytes!";
    dma.complete_rx(d2, bufs[2], payload2, false);
    let mut tiny = [0u8; 4];
    assert_eq!(yt.rx_harvest(&mut tiny), Err("dwmac4: rx buffer too small"));
    out.fill(0);
    assert_eq!(yt.rx_harvest(&mut out), Ok(Some(payload2.len())));
    assert_eq!(&out[..payload2.len()], payload2);

    bar.set(BAR_STAT, DMA_CHAN_STATUS_RI | DMA_CHAN_STATUS_TI);
    assert_eq!(yt.irq_status(), DMA_CHAN_STATUS_RI | DMA_CHAN_STATUS_TI);
    log.borrow_mut().clear();
    assert_eq!(yt.irq_ack(), DMA_CHAN_STATUS_RI | DMA_CHAN_STATUS_TI);
    assert_eq!(bar.get(BAR_STAT), 0);
    assert_eq!(
        *log.borrow(),
        vec![
            Event::BarRead(BAR_STAT),
            Event::BarWrite(BAR_STAT, DMA_CHAN_STATUS_RI | DMA_CHAN_STATUS_TI),
        ]
    );
}

#[test]
fn devether_adapter_tx_full_retire_and_error_mapping() {
    let (mut yt, _bar, dma, log) = setup(2);

    let mac = [0x02, 0x12, 0x34, 0x56, 0x78, 0x9A];
    yt.set_mac_address(mac);
    yt.configure_rings().unwrap();
    let mut ad = Yt6801Devether::new(yt);
    assert_eq!(ad.mac(), mac);
    assert_eq!(ad.ifstats(), [(0, 0, 0, 0, 0); 2]);

    assert_eq!(ad.tx_post(b"frame-a"), Ok(true));
    assert_eq!(ad.tx_post(b"frame-b"), Ok(true));
    assert_eq!(ad.tx_post(b"frame-c"), Ok(false));
    assert_eq!(ad.tx_post(&[]), Err("dwmac4: tx frame length"));

    let desc_a = dma.desc(TX_RING);
    let phys_a = (desc_a[0] as u64) | ((desc_a[1] as u64) << 32);
    let desc_b = dma.desc(TX_RING + DESC_LEN as u64);
    let phys_b = (desc_b[0] as u64) | ((desc_b[1] as u64) << 32);
    assert_ne!(phys_a, phys_b);

    dma.complete_tx(TX_RING, false);
    log.borrow_mut().clear();
    assert_eq!(ad.tx_post(b"frame-c"), Ok(true));
    let events = log.borrow().clone();
    assert!(events.contains(&Event::FrameFree(phys_a)));
    assert!(events.contains(&Event::FrameAlloc(phys_a, 7)));
    assert_eq!(dma.data(phys_a), b"frame-c");
    let desc_c = dma.desc(TX_RING);
    assert_eq!(desc_c[3], TDES3_OWN | TDES3_FD | TDES3_LD | 7);

    dma.complete_tx(TX_RING + DESC_LEN as u64, true);
    dma.complete_tx(TX_RING, false);
    assert_eq!(ad.tx_post(b"x"), Ok(true));

    let mut out = [0u8; 64];
    assert_eq!(ad.rx_harvest(&mut out), Ok(None));
    let mac_after = ad.into_driver().mac();
    assert_eq!(mac_after, mac);
}

#[test]
fn devether_adapter_service_irq_collects_rx_and_retires_tx() {
    let (mut yt, bar, dma, _log) = setup(4);
    let mac = [0x02, 0x20, 0x30, 0x40, 0x50, 0x60];
    yt.set_mac_address(mac);
    yt.configure_rings().unwrap();
    assert_eq!(yt.rx_refill(), Ok(4));
    yt.tx_post(b"tx-frame").unwrap();
    let mut ad = Yt6801Devether::new(yt);

    let rx0 = RX_RING;
    let rx1 = RX_RING + DESC_LEN as u64;
    let d0 = dma.desc(rx0);
    let buf0 = (d0[0] as u64) | ((d0[1] as u64) << 32);
    let d1 = dma.desc(rx1);
    let buf1 = (d1[0] as u64) | ((d1[1] as u64) << 32);
    dma.complete_rx(rx0, buf0, b"first-frame", false);
    dma.complete_rx(rx1, buf1, b"second-frame", false);
    dma.complete_tx(TX_RING, false);
    bar.set(BAR_STAT, DMA_CHAN_STATUS_RI | DMA_CHAN_STATUS_TI);

    let mut frames = Vec::new();
    assert_eq!(ad.service_irq(&mut frames), Ok(true));
    assert_eq!(frames, vec![b"first-frame".to_vec(), b"second-frame".to_vec()]);
    assert_eq!(ad.ifstats(), [(0, 0, 0, 1, 0), (0, 0, 0, 1, 0)]);
    assert_eq!(bar.get(BAR_STAT), 0);

    frames.clear();
    assert_eq!(ad.service_irq(&mut frames), Ok(false));
    assert!(frames.is_empty());
    assert_eq!(ad.ifstats(), [(0, 0, 0, 1, 0), (0, 0, 0, 1, 0)]);

    bar.set_mdio_reg(YT6801_PHY_ADDR, BMSR, BMSR_LSTATUS | BMSR_ANEGCOMPLETE);
    bar.set_mdio_reg(YT6801_PHY_ADDR, PHY_STATUS, (2 << 14) | (1 << 13));
    assert_eq!(
        ad.update_link(),
        Ok(LinkState { up: true, speed: LinkSpeed::Speed1000, full_duplex: true })
    );
}
