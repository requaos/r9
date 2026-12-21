use core::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use crate::bcm2711_pcie::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Read(usize, u32),
    Write(usize, u32),
}

type CfgMap = BTreeMap<(u8, u8, u8), BTreeMap<usize, u32>>;

struct MockMmio {
    regs: RefCell<BTreeMap<usize, u32>>,
    cfg: RefCell<CfgMap>,
    bar_masks: RefCell<BTreeMap<usize, u32>>,
    log: RefCell<Vec<Op>>,
    last_index: Cell<u32>,
    status_down: Cell<usize>,
    status_up: Cell<u32>,
}

impl MockMmio {
    fn new() -> Self {
        Self {
            regs: RefCell::new(BTreeMap::new()),
            cfg: RefCell::new(BTreeMap::new()),
            bar_masks: RefCell::new(BTreeMap::new()),
            log: RefCell::new(Vec::new()),
            last_index: Cell::new(0),
            status_down: Cell::new(0),
            status_up: Cell::new(PCIE_STATUS_LINK_UP),
        }
    }

    fn set(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, val);
    }

    fn get(&self, off: usize) -> Option<u32> {
        self.regs.borrow().get(&off).copied()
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

    fn add_device(&self, bus: u8, dev: u8, func: u8) {
        self.cfg.borrow_mut().insert((bus, dev, func), BTreeMap::new());
    }

    fn cfg_word(&self, bus: u8, dev: u8, func: u8, off: usize) -> u32 {
        self.cfg
            .borrow()
            .get(&(bus, dev, func))
            .map_or(0xFFFF_FFFF, |map| map.get(&(off & 0xFFC)).copied().unwrap_or(0))
    }

    fn set_cfg(&self, bus: u8, dev: u8, func: u8, off: usize, val: u32) {
        self.cfg.borrow_mut().entry((bus, dev, func)).or_default().insert(off & 0xFFC, val);
    }

    fn set_bar_mask(&self, off: usize, mask: u32) {
        self.bar_masks.borrow_mut().insert(off, mask);
    }
}

fn index_key(index: u32) -> (u8, u8, u8) {
    (((index >> 20) & 0xFF) as u8, ((index >> 15) & 0x1F) as u8, ((index >> 12) & 0x7) as u8)
}

impl Mmio32 for MockMmio {
    fn read32(&self, off: usize) -> u32 {
        let val = if off == PCIE_MISC_PCIE_STATUS {
            let down = self.status_down.get();
            if down > 0 {
                self.status_down.set(down - 1);
                0
            } else {
                self.status_up.get()
            }
        } else if (PCIE_EXT_CFG_DATA..PCIE_EXT_CFG_DATA + 0x1000).contains(&off) {
            let (bus, dev, func) = index_key(self.last_index.get());
            self.cfg_word(bus, dev, func, off - PCIE_EXT_CFG_DATA)
        } else {
            self.regs.borrow().get(&off).copied().unwrap_or(0)
        };
        self.log.borrow_mut().push(Op::Read(off, val));
        val
    }

    fn write32(&self, off: usize, val: u32) {
        self.log.borrow_mut().push(Op::Write(off, val));
        if off == PCIE_EXT_CFG_INDEX {
            self.last_index.set(val);
            return;
        }
        if (PCIE_EXT_CFG_DATA..PCIE_EXT_CFG_DATA + 0x1000).contains(&off) {
            let (bus, dev, func) = index_key(self.last_index.get());
            let word = (off - PCIE_EXT_CFG_DATA) & 0xFFC;
            let current = self.cfg_word(bus, dev, func, word);
            let stored = match self.bar_masks.borrow().get(&word).copied() {
                Some(mask) if val == 0xFFFF_FFFF => {
                    if word == PCI_BAR0_OFF {
                        mask | (current & 0xF)
                    } else {
                        mask
                    }
                }
                Some(_) if word == PCI_BAR0_OFF => (val & !0xF) | (current & 0xF),
                _ => val,
            };
            self.cfg.borrow_mut().entry((bus, dev, func)).or_default().insert(word, stored);
            return;
        }
        if off == PCIE_MSI_INTR2_CLR
            && let Some(status) = self.regs.borrow_mut().get_mut(&PCIE_MSI_INTR2_STATUS)
        {
            *status &= !val;
        }
        self.regs.borrow_mut().insert(off, val);
    }
}

fn install_vl805(mmio: &MockMmio) {
    mmio.add_device(1, 0, 0);
    mmio.set_cfg(1, 0, 0, PCI_VENDOR_DEVICE_OFF, 0x3483_1106);
    mmio.set_cfg(1, 0, 0, PCI_COMMAND_OFF, 0x0000_0001);
    mmio.set_cfg(1, 0, 0, PCI_CLASS_REV_OFF, 0x0C03_3000);
    mmio.set_cfg(1, 0, 0, PCI_HEADER_TYPE_OFF, 0);
    mmio.set_cfg(1, 0, 0, PCI_BAR0_OFF, 0x0000_0004);
    mmio.set_cfg(1, 0, 0, PCI_BAR0_HI_OFF, 0);
    mmio.set_bar_mask(PCI_BAR0_OFF, 0xFFFF_F000);
    mmio.set_bar_mask(PCI_BAR0_HI_OFF, 0xFFFF_FFFF);
}

#[test]
fn rc_bar_size_table_matches_bcm2711_encoding() {
    let table = [
        (4 * 1024, 0x1C),
        (8 * 1024, 0x1D),
        (16 * 1024, 0x1E),
        (32 * 1024, 0x1F),
        (64 * 1024, 0x01),
        (128 * 1024, 0x02),
        (256 * 1024, 0x03),
        (512 * 1024, 0x04),
        (1 << 20, 0x05),
        (2 << 20, 0x06),
        (4 << 20, 0x07),
        (8 << 20, 0x08),
        (16 << 20, 0x09),
        (32 << 20, 0x0A),
        (64 << 20, 0x0B),
        (128 << 20, 0x0C),
        (256 << 20, 0x0D),
        (512 << 20, 0x0E),
        (1 << 30, 0x0F),
        (2 << 30, 0x10),
        (4 << 30, 0x11),
        (8 << 30, 0x12),
        (16 << 30, 0x13),
        (1u64 << 36, 0x15),
    ];
    for (size, code) in table {
        assert_eq!(rc_bar_size(size), Ok(code));
    }
    assert_eq!(rc_bar_size(3 << 30), Ok(0x11));
    assert_eq!(rc_bar_size(1), Ok(0x1C));
    assert_eq!(rc_bar_size(4097), Ok(0x1D));
    assert_eq!(rc_bar_size((32 << 10) + 1), Ok(0x01));
    assert_eq!(rc_bar_size((3u64 << 30) + 1), Ok(0x11));
    assert_eq!(rc_bar_size((4u64 << 30) + 1), Ok(0x12));
    assert_eq!(encode_rc_bar_size(4 << 20), Ok(0x07));
    assert_eq!(rc_bar_size(0), Err("bcm2711-pcie: zero BAR size"));
    assert_eq!(rc_bar_size((1u64 << 36) + 1), Err("bcm2711-pcie: BAR size exceeds 64 GiB"));
    assert_eq!(rc_bar_size(u64::MAX), Err("bcm2711-pcie: BAR size exceeds 64 GiB"));
}

#[test]
fn reset_sequence_preserves_unrelated_bits() {
    let mmio = MockMmio::new();
    mmio.set(PCIE_RGR1_SW_INIT_1, 0x8000_0100);
    let pcie = Bcm2711Pcie::new(&mmio);

    pcie.assert_reset();
    assert_eq!(mmio.writes(), vec![(PCIE_RGR1_SW_INIT_1, 0x8000_0103)]);
    assert_eq!(mmio.get(PCIE_RGR1_SW_INIT_1), Some(0x8000_0103));

    mmio.clear_log();
    pcie.deassert_reset();
    assert_eq!(mmio.writes(), vec![(PCIE_RGR1_SW_INIT_1, 0x8000_0100)]);
    assert_eq!(mmio.get(PCIE_RGR1_SW_INIT_1), Some(0x8000_0100));
}

#[test]
fn init_sequence_programs_windows_and_waits_for_link() {
    let mmio = MockMmio::new();
    mmio.status_down.set(2);
    let pcie = Bcm2711Pcie::new(&mmio);

    pcie.init_with_timeout(10).unwrap();

    assert_eq!(
        mmio.writes(),
        vec![
            (PCIE_RGR1_SW_INIT_1, SW_INIT_1_RESET_MASK),
            (PCIE_RGR1_SW_INIT_1, 0),
            (PCIE_MISC_MISC_CTRL, 0x8800_3480),
            (PCIE_MISC_RC_BAR1_CONFIG_LO, 0),
            (PCIE_MISC_RC_BAR2_CONFIG_LO, 0x11),
            (PCIE_MISC_RC_BAR2_CONFIG_HI, 0),
            (PCIE_MISC_RC_BAR3_CONFIG_LO, 0),
            (PCIE_MISC_UBUS_BAR2_CONFIG_REMAP, UBUS_BAR2_ACCESS_EN),
            (PCIE_MISC_CPU_2_PCIE_MEM_WIN0_LO, 0xF800_0000),
            (PCIE_MISC_CPU_2_PCIE_MEM_WIN0_HI, 0),
            (PCIE_MISC_CPU_2_PCIE_MEM_WIN0_BASE_LIMIT, 0x03F0_0000),
            (PCIE_MISC_CPU_2_PCIE_MEM_WIN0_BASE_HI, 6),
            (PCIE_MISC_CPU_2_PCIE_MEM_WIN0_LIMIT_HI, 6),
            (PCIE_MISC_HARD_PCIE_HARD_DEBUG, HARD_DEBUG_CLKREQ_DEBUG_ENABLE),
        ]
    );
    let status_reads = mmio
        .ops()
        .iter()
        .filter(|op| matches!(op, Op::Read(off, _) if *off == PCIE_MISC_PCIE_STATUS))
        .count();
    assert_eq!(status_reads, 3);
}

#[test]
fn link_up_timeout_and_partial_status() {
    let mmio = MockMmio::new();
    mmio.status_down.set(10);
    let pcie = Bcm2711Pcie::new(&mmio);

    assert_eq!(pcie.wait_link_up(4), Err("bcm2711-pcie: link-up timeout"));
    let reads: Vec<u32> = mmio
        .ops()
        .iter()
        .filter_map(|op| match *op {
            Op::Read(off, val) if off == PCIE_MISC_PCIE_STATUS => Some(val),
            _ => None,
        })
        .collect();
    assert_eq!(reads, vec![0, 0, 0, 0]);
    assert_eq!(pcie.wait_link_up(0), Err("bcm2711-pcie: link-up timeout"));

    mmio.clear_log();
    mmio.status_down.set(0);
    mmio.status_up.set(PCIE_STATUS_PHYLINKUP);
    assert_eq!(pcie.wait_link_up(3), Err("bcm2711-pcie: link-up timeout"));
    assert_eq!(mmio.ops().len(), 3);

    mmio.clear_log();
    mmio.status_up.set(PCIE_STATUS_DL_ACTIVE);
    assert_eq!(pcie.wait_link_up(2), Err("bcm2711-pcie: link-up timeout"));

    mmio.clear_log();
    mmio.status_up.set(PCIE_STATUS_LINK_UP);
    assert_eq!(pcie.wait_link_up(1), Ok(()));

    let mmio_timeout = MockMmio::new();
    mmio_timeout.status_down.set(100);
    let pcie_timeout = Bcm2711Pcie::new(&mmio_timeout);
    assert_eq!(pcie_timeout.init_with_timeout(2), Err("bcm2711-pcie: link-up timeout"));
}

#[test]
fn misc_ctrl_and_inbound_dma_window() {
    let mmio = MockMmio::new();
    mmio.set(PCIE_MISC_MISC_CTRL, 0x0000_0080);
    let pcie = Bcm2711Pcie::new(&mmio);

    pcie.configure_misc();
    assert_eq!(mmio.get(PCIE_MISC_MISC_CTRL), Some(0x8800_3480));

    mmio.clear_log();
    assert_eq!(rc_bar_size(INBOUND_DMA_SIZE), Ok(0x11));
    pcie.program_inbound_dma().unwrap();
    assert_eq!(
        mmio.writes(),
        vec![
            (PCIE_MISC_RC_BAR1_CONFIG_LO, 0),
            (PCIE_MISC_RC_BAR2_CONFIG_LO, 0x11),
            (PCIE_MISC_RC_BAR2_CONFIG_HI, 0),
            (PCIE_MISC_RC_BAR3_CONFIG_LO, 0),
            (PCIE_MISC_UBUS_BAR2_CONFIG_REMAP, UBUS_BAR2_ACCESS_EN),
        ]
    );

    mmio.clear_log();
    pcie.program_inbound_window(0x1_0000_0000, 128 << 20).unwrap();
    assert_eq!(
        mmio.writes(),
        vec![
            (PCIE_MISC_RC_BAR1_CONFIG_LO, 0),
            (PCIE_MISC_RC_BAR2_CONFIG_LO, 0x0C),
            (PCIE_MISC_RC_BAR2_CONFIG_HI, 0x1),
            (PCIE_MISC_RC_BAR3_CONFIG_LO, 0),
            (PCIE_MISC_UBUS_BAR2_CONFIG_REMAP, UBUS_BAR2_ACCESS_EN),
        ]
    );
}

#[test]
fn outbound_window_register_values() {
    let mmio = MockMmio::new();
    let pcie = Bcm2711Pcie::new(&mmio);

    pcie.program_outbound_mem().unwrap();
    assert_eq!(
        mmio.writes(),
        vec![
            (PCIE_MISC_CPU_2_PCIE_MEM_WIN0_LO, 0xF800_0000),
            (PCIE_MISC_CPU_2_PCIE_MEM_WIN0_HI, 0),
            (PCIE_MISC_CPU_2_PCIE_MEM_WIN0_BASE_LIMIT, 0x03F0_0000),
            (PCIE_MISC_CPU_2_PCIE_MEM_WIN0_BASE_HI, 0x6),
            (PCIE_MISC_CPU_2_PCIE_MEM_WIN0_LIMIT_HI, 0x6),
        ]
    );
    let regs = outbound_win_regs(OUTBOUND_CPU_BASE, OUTBOUND_PCIE_BASE, OUTBOUND_SIZE).unwrap();
    assert_eq!(
        regs,
        OutboundWinRegs {
            win_lo: 0xF800_0000,
            win_hi: 0,
            base_limit: 0x03F0_0000,
            base_hi: 6,
            limit_hi: 6,
        }
    );
    assert!(outbound_win_regs(0, 0, 0).is_err());
    assert!(outbound_win_regs(0x1000, 0, 0x1000).is_err());
}

#[test]
fn config_bus0_uses_direct_offsets() {
    let mmio = MockMmio::new();
    mmio.set(0x0008, 0x1234_5678);
    let pcie = Bcm2711Pcie::new(&mmio);

    assert_eq!(pcie.cfg_read32(0, 0, 0, 0x0008), 0x1234_5678);
    assert_eq!(mmio.ops(), vec![Op::Read(0x0008, 0x1234_5678)]);

    mmio.clear_log();
    pcie.cfg_write32(0, 0, 0, 0x0008, 0xDEAD_BEEF);
    assert_eq!(mmio.ops(), vec![Op::Write(0x0008, 0xDEAD_BEEF)]);
    assert_eq!(mmio.get(0x0008), Some(0xDEAD_BEEF));

    assert_eq!(pcie.cfg_read16(0, 0, 0, 0x000A), 0xDEAD);
    assert_eq!(pcie.cfg_read8(0, 0, 0, 0x0009), 0xBE);

    pcie.cfg_write16(0, 0, 0, 0x000A, 0x1234);
    assert_eq!(mmio.get(0x0008), Some(0x1234_BEEF));
    pcie.cfg_write8(0, 0, 0, 0x0009, 0xAA);
    assert_eq!(mmio.get(0x0008), Some(0x1234_AAEF));

    mmio.clear_log();
    assert_eq!(pcie.cfg_read32(0, 1, 0, 0x0000), 0xFFFF_FFFF);
    assert!(mmio.ops().is_empty());
}

#[test]
fn config_bus1_uses_index_data_window() {
    let mmio = MockMmio::new();
    mmio.add_device(1, 0, 0);
    mmio.set_cfg(1, 0, 0, PCI_BAR0_OFF, 0xCAFE_F00C);
    let pcie = Bcm2711Pcie::new(&mmio);

    assert_eq!(pcie.cfg_read32(1, 0, 0, PCI_BAR0_OFF), 0xCAFE_F00C);
    assert_eq!(
        mmio.ops(),
        vec![
            Op::Write(PCIE_EXT_CFG_INDEX, 0x0010_0000),
            Op::Read(PCIE_EXT_CFG_DATA + PCI_BAR0_OFF, 0xCAFE_F00C),
        ]
    );

    mmio.clear_log();
    pcie.cfg_write32(1, 0, 0, PCI_BAR0_OFF, 0x1111_2222);
    assert_eq!(
        mmio.ops(),
        vec![
            Op::Write(PCIE_EXT_CFG_INDEX, 0x0010_0000),
            Op::Write(PCIE_EXT_CFG_DATA + PCI_BAR0_OFF, 0x1111_2222),
        ]
    );
    assert_eq!(mmio.cfg_word(1, 0, 0, PCI_BAR0_OFF), 0x1111_2222);

    mmio.clear_log();
    assert_eq!(pcie.cfg_read32(2, 3, 5, 0x124), 0xFFFF_FFFF);
    assert_eq!(
        mmio.ops(),
        vec![
            Op::Write(PCIE_EXT_CFG_INDEX, 0x0021_D000),
            Op::Read(PCIE_EXT_CFG_DATA + 0x124, 0xFFFF_FFFF),
        ]
    );
    assert_eq!(ext_cfg_index(1, 0, 0), 0x0010_0000);
    assert_eq!(ext_cfg_index(2, 3, 5), 0x0021_D000);
    assert_eq!(ext_cfg_index(2, 3, 5) & 0xFFF, 0);

    mmio.add_device(1, 1, 0);
    mmio.set_cfg(1, 1, 0, PCI_COMMAND_OFF, 0x1234_0001);
    assert_eq!(pcie.cfg_read16(1, 1, 0, PCI_COMMAND_OFF), 0x0001);
    pcie.cfg_write16(1, 1, 0, PCI_COMMAND_OFF, 0x0006);
    assert_eq!(mmio.cfg_word(1, 1, 0, PCI_COMMAND_OFF), 0x1234_0006);
}

#[test]
fn vl805_scan_and_probe() {
    let mmio = MockMmio::new();
    install_vl805(&mmio);
    let pcie = Bcm2711Pcie::new(&mmio);

    let info = pcie.find_vl805().unwrap();
    assert_eq!(
        info,
        Vl805Info {
            bus: 1,
            dev: 0,
            func: 0,
            vendor_id: 0x1106,
            device_id: 0x3483,
            class_code: 0x0C_03_30,
            bar0: 0,
        }
    );
    assert_eq!(pcie.probe_vl805(1, 0, 0), Ok(info));
    assert_eq!(pcie.probe_vl805(1, 1, 0), Err("bcm2711-pcie: VL805 not present"));

    mmio.set_cfg(1, 0, 0, PCI_CLASS_REV_OFF, 0x0108_0200);
    assert_eq!(pcie.probe_vl805(1, 0, 0), Err("bcm2711-pcie: VL805 class mismatch"));

    let empty = MockMmio::new();
    let pcie_empty = Bcm2711Pcie::new(&empty);
    assert_eq!(pcie_empty.find_vl805(), Err("bcm2711-pcie: VL805 not found"));
}

#[test]
fn vl805_bar0_assignment_and_bme_mse_enable() {
    let mmio = MockMmio::new();
    install_vl805(&mmio);
    let pcie = Bcm2711Pcie::new(&mmio);

    let assignment = pcie.assign_bar0(1, 0, 0, VL805_BAR0_BASE).unwrap();
    assert_eq!(
        assignment,
        Bar0Assignment { address: VL805_BAR0_BASE, size: 0x1000, is_64bit: true }
    );
    assert_eq!(mmio.cfg_word(1, 0, 0, PCI_BAR0_OFF), 0xF800_0004);
    assert_eq!(mmio.cfg_word(1, 0, 0, PCI_BAR0_HI_OFF), 0);

    mmio.clear_log();
    pcie.enable_bme_mse(1, 0, 0);
    assert_eq!(mmio.cfg_word(1, 0, 0, PCI_COMMAND_OFF), 0x0007);
    assert!(
        mmio.writes().contains(&(PCIE_EXT_CFG_DATA + PCI_COMMAND_OFF, 0x0007)),
        "BME/MSE command write missing: {:?}",
        mmio.writes()
    );

    mmio.clear_log();
    let info = pcie.setup_vl805(VL805_BAR0_BASE).unwrap();
    assert_eq!(info.bar0, VL805_BAR0_BASE);
    assert_eq!(info.vendor_id, VL805_VENDOR_ID);
    assert_eq!(info.device_id, VL805_DEVICE_ID);
    assert_eq!(info.class_code, VL805_CLASS_CODE);
    assert_eq!(mmio.cfg_word(1, 0, 0, PCI_BAR0_OFF), 0xF800_0004);
    assert_eq!(mmio.cfg_word(1, 0, 0, PCI_BAR0_HI_OFF), 0);
    assert_eq!(mmio.cfg_word(1, 0, 0, PCI_COMMAND_OFF) & 0xFFFF, 0x0007);
}

#[test]
fn vl805_32bit_bar0_assignment() {
    let mmio = MockMmio::new();
    mmio.add_device(1, 0, 0);
    mmio.set_cfg(1, 0, 0, PCI_VENDOR_DEVICE_OFF, 0x3483_1106);
    mmio.set_cfg(1, 0, 0, PCI_CLASS_REV_OFF, 0x0C03_3000);
    mmio.set_cfg(1, 0, 0, PCI_BAR0_OFF, 0x0000_0000);
    mmio.set_bar_mask(PCI_BAR0_OFF, 0xFFFF_F000);
    let pcie = Bcm2711Pcie::new(&mmio);

    let assignment = pcie.assign_bar0(1, 0, 0, 0x1000_0000).unwrap();
    assert_eq!(assignment, Bar0Assignment { address: 0x1000_0000, size: 0x1000, is_64bit: false });
    assert_eq!(mmio.cfg_word(1, 0, 0, PCI_BAR0_OFF), 0x1000_0000);
    assert_eq!(
        pcie.assign_bar0(1, 0, 0, 0x1_0000_0000),
        Err("bcm2711-pcie: 32-bit BAR0 outside 32-bit space")
    );
}

#[test]
fn msi_enable_status_ack_and_mask() {
    let mmio = MockMmio::new();
    let pcie = Bcm2711Pcie::new(&mmio);

    pcie.enable_msi();
    assert_eq!(
        mmio.writes(),
        vec![
            (PCIE_MSI_INTR2_MASK_CLR, MSI_ALL_INTERRUPTS),
            (PCIE_MSI_INTR2_CLR, MSI_ALL_INTERRUPTS),
            (PCIE_MSI_BAR_CONFIG_LO, 0xFFFF_FFFD),
            (PCIE_MSI_BAR_CONFIG_HI, 0x0000_000F),
            (PCIE_MSI_DATA_CONFIG, MSI_DATA_CONFIG_VAL_32),
        ]
    );

    mmio.clear_log();
    pcie.msi_mask_set(0x0000_00F0);
    pcie.msi_mask_clear(0x0000_000F);
    assert_eq!(
        mmio.writes(),
        vec![(PCIE_MSI_INTR2_MASK_SET, 0xF0), (PCIE_MSI_INTR2_MASK_CLR, 0x0F)]
    );

    mmio.set(PCIE_MSI_INTR2_STATUS, 0xA5A5_0003);
    assert_eq!(pcie.msi_status(), 0xA5A5_0003);
    mmio.clear_log();
    pcie.msi_ack(0xA5A5_0003);
    assert_eq!(mmio.ops(), vec![Op::Write(PCIE_MSI_INTR2_CLR, 0xA5A5_0003)]);
    assert_eq!(pcie.msi_status(), 0);

    mmio.clear_log();
    pcie.program_msi(MSI_TARGET_ADDR_LT_4GB, MSI_DATA_CONFIG_VAL_8);
    assert_eq!(
        mmio.writes(),
        vec![
            (PCIE_MSI_INTR2_MASK_CLR, MSI_ALL_INTERRUPTS),
            (PCIE_MSI_INTR2_CLR, MSI_ALL_INTERRUPTS),
            (PCIE_MSI_BAR_CONFIG_LO, 0xFFFF_FFFD),
            (PCIE_MSI_BAR_CONFIG_HI, 0),
            (PCIE_MSI_DATA_CONFIG, MSI_DATA_CONFIG_VAL_8),
        ]
    );
}
