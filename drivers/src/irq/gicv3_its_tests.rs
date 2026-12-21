use core::sync::atomic::Ordering;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::gicv3_its::{
    self, COLLECTION_TABLE_PAGES, CMD_QUEUE_ENTRIES, CMD_QUEUE_PAGES, CMD_QUEUE_SIZE,
    DEVICE_TABLE_PAGES, DRAIN_POLL_LIMIT, GITS_BASER, GITS_BASER_ADDR_MASK,
    GITS_BASER_ENTRY_SIZE_MASK, GITS_BASER_ENTRY_SIZE_SHIFT, GITS_BASER_PAGE_SIZE_SHIFT,
    GITS_BASER_SHAREABILITY_SHIFT, GITS_BASER_STRIDE, GITS_BASER_TYPE_COLLECTION,
    GITS_BASER_TYPE_DEVICE, GITS_BASER_TYPE_SHIFT, GITS_BASER_VALID, GITS_CBASER,
    GITS_CBASER_ADDR_MASK, GITS_CBASER_SIZE_MASK, GITS_CTLR, GITS_CTLR_ENABLE, GITS_CREADR,
    GITS_CWRITER, GITS_TRANSLATER, GITS_TYPER, ITS0_BASE, ITS1_BASE, ITS_CMD_SIZE, ItsDma,
    ItsRegs, msix_doorbell,
};

const CMDQ_BASE: u64 = 0x4000_0000;
const DEVICE_BASE: u64 = 0x4001_0000;
const COLLECTION_BASE: u64 = 0x4002_0000;
const LPI_BASE: u64 = 0x4003_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    RegRead32(usize),
    RegWrite32(usize, u32),
    RegRead64(usize),
    RegWrite64(usize, u64),
    DmaWrite64(u64, u64),
    SyncForDevice(u64, usize),
    Fence(Ordering),
}

type OpLog = Rc<RefCell<Vec<Op>>>;

#[derive(Clone)]
struct MockRegs {
    regs: Rc<RefCell<BTreeMap<usize, u64>>>,
    log: OpLog,
    auto_drain: Rc<Cell<bool>>,
    drain_delay: Rc<Cell<u32>>,
    pending_drain: Rc<Cell<Option<u32>>>,
    drain_remaining: Rc<Cell<u32>>,
}

impl MockRegs {
    fn new(log: &OpLog) -> Self {
        Self {
            regs: Rc::new(RefCell::new(BTreeMap::new())),
            log: log.clone(),
            auto_drain: Rc::new(Cell::new(true)),
            drain_delay: Rc::new(Cell::new(0)),
            pending_drain: Rc::new(Cell::new(None)),
            drain_remaining: Rc::new(Cell::new(0)),
        }
    }

    fn set64(&self, off: usize, val: u64) {
        self.regs.borrow_mut().insert(off, val);
    }

    fn set32(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, u64::from(val));
    }

    fn get64(&self, off: usize) -> u64 {
        *self.regs.borrow().get(&off).unwrap_or(&0)
    }

    fn get32(&self, off: usize) -> u32 {
        self.get64(off) as u32
    }

    fn set_auto_drain(&self, on: bool) {
        self.auto_drain.set(on);
    }

    fn set_drain_delay(&self, reads: u32) {
        self.drain_delay.set(reads);
    }
}

impl ItsRegs for MockRegs {
    fn read32(&self, offset: usize) -> u32 {
        self.log.borrow_mut().push(Op::RegRead32(offset));
        if offset == GITS_CREADR
            && let Some(target) = self.pending_drain.get()
        {
            let rem = self.drain_remaining.get();
            if rem <= 1 {
                self.regs
                    .borrow_mut()
                    .insert(GITS_CREADR, u64::from(target));
                self.pending_drain.set(None);
                self.drain_remaining.set(0);
            } else {
                self.drain_remaining.set(rem - 1);
            }
        }
        self.get32(offset)
    }

    fn write32(&self, offset: usize, value: u32) {
        self.log.borrow_mut().push(Op::RegWrite32(offset, value));
        self.regs.borrow_mut().insert(offset, u64::from(value));
        if offset == GITS_CWRITER && self.auto_drain.get() {
            let delay = self.drain_delay.get();
            if delay == 0 {
                self.regs
                    .borrow_mut()
                    .insert(GITS_CREADR, u64::from(value));
            } else {
                self.pending_drain.set(Some(value));
                self.drain_remaining.set(delay);
            }
        }
    }

    fn read64(&self, offset: usize) -> u64 {
        self.log.borrow_mut().push(Op::RegRead64(offset));
        self.get64(offset)
    }

    fn write64(&self, offset: usize, value: u64) {
        self.log.borrow_mut().push(Op::RegWrite64(offset, value));
        self.regs.borrow_mut().insert(offset, value);
    }
}

#[derive(Clone)]
struct MockDma {
    cmdq_base: u64,
    device_base: u64,
    collection_base: u64,
    lpi_base: u64,
    log: OpLog,
    words: Rc<RefCell<BTreeMap<u64, u64>>>,
}

impl MockDma {
    fn new(
        log: &OpLog,
        cmdq_base: u64,
        device_base: u64,
        collection_base: u64,
        lpi_base: u64,
    ) -> Self {
        Self {
            cmdq_base,
            device_base,
            collection_base,
            lpi_base,
            log: log.clone(),
            words: Rc::new(RefCell::new(BTreeMap::new())),
        }
    }

    fn word(&self, phys: u64) -> Option<u64> {
        self.words.borrow().get(&phys).copied()
    }

    fn sync_count(&self) -> usize {
        self.log
            .borrow()
            .iter()
            .filter(|op| matches!(op, Op::SyncForDevice(..)))
            .count()
    }
}

impl ItsDma for MockDma {
    fn cmdq_base(&self) -> u64 {
        self.cmdq_base
    }

    fn device_table_base(&self) -> u64 {
        self.device_base
    }

    fn collection_table_base(&self) -> u64 {
        self.collection_base
    }

    fn lpi_table_base(&self) -> u64 {
        self.lpi_base
    }

    fn write64(&self, phys: u64, word: u64) {
        self.log.borrow_mut().push(Op::DmaWrite64(phys, word));
        self.words.borrow_mut().insert(phys, word);
    }

    fn sync_for_device(&self, phys: u64, len: usize) {
        self.log
            .borrow_mut()
            .push(Op::SyncForDevice(phys, len));
    }

    fn fence(&self, order: Ordering) {
        self.log.borrow_mut().push(Op::Fence(order));
    }
}

type TestIts = gicv3_its::Its<MockRegs, MockDma>;

fn baser_raw(slot_type: u8, entry_size: u32, pages: u32) -> u64 {
    (u64::from(slot_type) << GITS_BASER_TYPE_SHIFT)
        | (u64::from(entry_size - 1) << GITS_BASER_ENTRY_SIZE_SHIFT)
        | (u64::from(pages - 1) & 0xff)
}

fn new_log() -> OpLog {
    Rc::new(RefCell::new(Vec::new()))
}

fn new_mock_regs_with_tables(log: &OpLog) -> MockRegs {
    let regs = MockRegs::new(log);
    regs.set64(GITS_TYPER, 0x1234);
    regs.set64(
        GITS_BASER + GITS_BASER_STRIDE,
        baser_raw(GITS_BASER_TYPE_DEVICE, 8, 1),
    );
    regs.set64(
        GITS_BASER + 2 * GITS_BASER_STRIDE,
        baser_raw(GITS_BASER_TYPE_COLLECTION, 8, 1),
    );
    regs
}

fn new_its(noncoherent: bool) -> (TestIts, MockRegs, MockDma, OpLog) {
    let log = new_log();
    let regs = new_mock_regs_with_tables(&log);
    let dma = MockDma::new(&log, CMDQ_BASE, DEVICE_BASE, COLLECTION_BASE, LPI_BASE);
    let its = TestIts::new(regs.clone(), dma.clone(), ITS0_BASE, noncoherent).unwrap();
    (its, regs, dma, log)
}

fn pos(ops: &[Op], wanted: &Op) -> Option<usize> {
    ops.iter().position(|op| op == wanted)
}

#[test]
fn discover_tables_scans_all_slots() {
    let log = new_log();
    let regs = MockRegs::new(&log);
    regs.set64(
        GITS_BASER,
        baser_raw(GITS_BASER_TYPE_COLLECTION, 8, 4) | (1 << GITS_BASER_PAGE_SIZE_SHIFT),
    );
    regs.set64(
        GITS_BASER + 2 * GITS_BASER_STRIDE,
        baser_raw(2, 8, 1),
    );
    regs.set64(
        GITS_BASER + 5 * GITS_BASER_STRIDE,
        baser_raw(GITS_BASER_TYPE_DEVICE, 8, 2),
    );
    regs.set64(
        GITS_BASER + 7 * GITS_BASER_STRIDE,
        baser_raw(GITS_BASER_TYPE_COLLECTION, 8, 99),
    );

    let slots = gicv3_its::discover_tables(&regs).unwrap();
    assert_eq!(slots.device.slot, 5);
    assert_eq!(slots.device.table_type, GITS_BASER_TYPE_DEVICE);
    assert_eq!(slots.device.entry_size, 8);
    assert_eq!(slots.device.page_size, 4096);
    assert_eq!(slots.device.pages, 2);

    assert_eq!(slots.collection.slot, 0);
    assert_eq!(slots.collection.table_type, GITS_BASER_TYPE_COLLECTION);
    assert_eq!(slots.collection.entry_size, 8);
    assert_eq!(slots.collection.page_size, 16_384);
    assert_eq!(slots.collection.pages, 4);

    let scans = log
        .borrow()
        .iter()
        .filter(|op| matches!(op, Op::RegRead64(off) if *off >= GITS_BASER && *off < GITS_BASER + 64))
        .count();
    assert_eq!(scans, 8);
}

#[test]
fn discover_tables_rejects_missing_slots() {
    let log = new_log();
    let regs = MockRegs::new(&log);
    assert_eq!(
        gicv3_its::discover_tables(&regs).unwrap_err(),
        "ITS device table slot missing"
    );

    regs.set64(
        GITS_BASER,
        baser_raw(GITS_BASER_TYPE_DEVICE, 8, 1),
    );
    assert_eq!(
        gicv3_its::discover_tables(&regs).unwrap_err(),
        "ITS collection table slot missing"
    );
}

fn assert_baser_reg(
    reg: u64,
    base: u64,
    slot_type: u8,
    pages: u32,
    noncoherent: bool,
) {
    assert_ne!(reg & GITS_BASER_VALID, 0);
    assert_eq!(reg & GITS_BASER_ADDR_MASK, base);
    assert_eq!(
        (reg >> GITS_BASER_TYPE_SHIFT) & 0x7,
        u64::from(slot_type)
    );
    assert_eq!(
        (reg >> GITS_BASER_ENTRY_SIZE_SHIFT) & GITS_BASER_ENTRY_SIZE_MASK,
        7
    );
    assert_eq_baser_size(reg, pages);
    assert_eq!((reg >> GITS_BASER_PAGE_SIZE_SHIFT) & 0x3, 0);
    let share = (reg >> GITS_BASER_SHAREABILITY_SHIFT) & 0x3;
    if noncoherent {
        assert_eq!(share, 0);
        assert_eq!((reg >> 59) & 0x7, 1);
        assert_eq!((reg >> 53) & 0x7, 1);
    } else {
        assert_eq!(share, 1);
        assert_eq!((reg >> 59) & 0x7, 7);
        assert_eq!((reg >> 53) & 0x7, 7);
    }
}

fn assert_eq_baser_size(reg: u64, pages: u32) {
    assert_eq!(reg & 0xff, u64::from(pages - 1));
}

#[test]
fn init_noncoherent_programs_non_shareable_non_cacheable() {
    let (its, regs, _dma, _log) = new_its(true);

    assert_eq!(its.device_slot().slot, 1);
    assert_eq!(its.collection_slot().slot, 2);
    assert_eq!(its.lpi_table_base(), LPI_BASE);
    assert!(its.dma_noncoherent());
    assert_eq!(its.cwriter_offset(), 0);
    assert_eq!(its.typer(), 0x1234);

    let cbaser = regs.get64(GITS_CBASER);
    assert_ne!(cbaser & gicv3_its::GITS_CBASER_VALID, 0);
    assert_eq!(cbaser & GITS_CBASER_ADDR_MASK, CMDQ_BASE);
    assert_eq!(cbaser & GITS_CBASER_SIZE_MASK, CMD_QUEUE_PAGES - 1);
    assert_eq!(
        (cbaser >> gicv3_its::GITS_CBASER_SHAREABILITY_SHIFT) & 0x3,
        0
    );
    assert_eq!((cbaser >> gicv3_its::GITS_CBASER_INNER_CACHE_SHIFT) & 0x7, 1);
    assert_eq!((cbaser >> gicv3_its::GITS_CBASER_OUTER_CACHE_SHIFT) & 0x7, 1);

    let device_baser = regs.get64(GITS_BASER + GITS_BASER_STRIDE);
    assert_baser_reg(
        device_baser,
        DEVICE_BASE,
        GITS_BASER_TYPE_DEVICE,
        DEVICE_TABLE_PAGES,
        true,
    );
    let collection_baser = regs.get64(GITS_BASER + 2 * GITS_BASER_STRIDE);
    assert_baser_reg(
        collection_baser,
        COLLECTION_BASE,
        GITS_BASER_TYPE_COLLECTION,
        COLLECTION_TABLE_PAGES,
        true,
    );

    assert_eq!(regs.get32(GITS_CWRITER), 0);
    assert_eq!(regs.get32(GITS_CTLR) & GITS_CTLR_ENABLE, GITS_CTLR_ENABLE);
}

#[test]
fn init_coherent_programs_inner_shareable_write_back() {
    let (its, regs, _dma, _log) = new_its(false);

    assert!(!its.dma_noncoherent());
    let cbaser = regs.get64(GITS_CBASER);
    assert_ne!(cbaser & gicv3_its::GITS_CBASER_VALID, 0);
    assert_eq!(
        (cbaser >> gicv3_its::GITS_CBASER_SHAREABILITY_SHIFT) & 0x3,
        1
    );
    assert_eq!((cbaser >> gicv3_its::GITS_CBASER_INNER_CACHE_SHIFT) & 0x7, 7);
    assert_eq!((cbaser >> gicv3_its::GITS_CBASER_OUTER_CACHE_SHIFT) & 0x7, 7);

    let device_baser = regs.get64(GITS_BASER + GITS_BASER_STRIDE);
    assert_baser_reg(
        device_baser,
        DEVICE_BASE,
        GITS_BASER_TYPE_DEVICE,
        DEVICE_TABLE_PAGES,
        false,
    );
    let collection_baser = regs.get64(GITS_BASER + 2 * GITS_BASER_STRIDE);
    assert_baser_reg(
        collection_baser,
        COLLECTION_BASE,
        GITS_BASER_TYPE_COLLECTION,
        COLLECTION_TABLE_PAGES,
        false,
    );
}

#[test]
fn init_rejects_unaligned_dma_base() {
    let log = new_log();
    let regs = new_mock_regs_with_tables(&log);
    let dma = MockDma::new(
        &log,
        CMDQ_BASE,
        DEVICE_BASE + 0x100,
        COLLECTION_BASE,
        LPI_BASE,
    );
    assert_eq!(
        TestIts::new(regs, dma, ITS0_BASE, true).err(),
        Some("ITS DMA base not 4K aligned")
    );
}

#[test]
fn encode_mapd_exact_words() {
    let cmd = gicv3_its::encode_mapd(0x1234_5678, 0x0000_1234_5678_9ABC, 7, true);
    assert_eq!(
        cmd,
        [
            0x1234_5678_0000_0008,
            7,
            0x8000_1234_5678_9A00,
            0,
        ]
    );
    let unmap = gicv3_its::encode_mapd(0x1234_5678, 0x0000_1234_5678_9ABC, 7, false);
    assert_eq!(unmap[2] & (1 << 63), 0);
    let masked = gicv3_its::encode_mapd(1, u64::MAX, 0xff, true);
    assert_eq!(masked[1], 0x1f);
    assert_eq!(masked[2], 0x800F_FFFF_FFFF_FF00);
}

#[test]
fn encode_mapc_exact_words() {
    let cmd = gicv3_its::encode_mapc(0x1234, 0x0000_1234_5678_0000, true);
    assert_eq!(
        cmd,
        [0x09, 0, 0x8000_1234_5678_1234, 0]
    );
    let unmap = gicv3_its::encode_mapc(0x1234, 0x0000_1234_5678_0000, false);
    assert_eq!(unmap[2], 0x0000_1234_5678_1234);
}

#[test]
fn encode_mapti_exact_words() {
    let cmd = gicv3_its::encode_mapti(0xCAFE_BABE, 0x0012_3456, 0x0000_0215, 0x0042);
    assert_eq!(
        cmd,
        [
            0xCAFE_BABE_0000_000A,
            0x0000_0215_0012_3456,
            0x42,
            0,
        ]
    );
}

#[test]
fn encode_inv_exact_words() {
    let cmd = gicv3_its::encode_inv(0xCAFE_BABE, 0x0012_3456);
    assert_eq!(
        cmd,
        [0xCAFE_BABE_0000_000C, 0x0012_3456, 0, 0]
    );
}

#[test]
fn encode_invall_exact_words() {
    let cmd = gicv3_its::encode_invall(0x1234);
    assert_eq!(cmd, [0x0D, 0, 0x1234, 0]);
}

#[test]
fn encode_sync_exact_words() {
    let cmd = gicv3_its::encode_sync(0x0000_1234_5678_FFFF);
    assert_eq!(cmd, [0x05, 0, 0x0000_1234_5678_0000, 0]);
}

#[test]
fn submit_orders_writes_sync_fence_before_cwriter() {
    let (mut its, regs, dma, log) = new_its(true);
    let cmd = gicv3_its::encode_mapd(0x1234, 0x4000_1000, 7, true);
    its.mapd(0x1234, 0x4000_1000, 7, true).unwrap();

    let ops = log.borrow();
    let w_pos: Vec<usize> = (0..4)
        .map(|i| {
            let phys = CMDQ_BASE + (i as u64) * 8;
            pos(&ops, &Op::DmaWrite64(phys, cmd[i])).unwrap()
        })
        .collect();
    let sync_pos = pos(&ops, &Op::SyncForDevice(CMDQ_BASE, ITS_CMD_SIZE)).unwrap();
    let fence_pos = pos(&ops, &Op::Fence(Ordering::Release)).unwrap();
    let kick_pos = pos(&ops, &Op::RegWrite32(GITS_CWRITER, 32)).unwrap();
    for wp in w_pos {
        assert!(wp < sync_pos);
    }
    assert!(sync_pos < fence_pos);
    assert!(fence_pos < kick_pos);

    for (i, word) in cmd.iter().enumerate() {
        assert_eq!(dma.word(CMDQ_BASE + (i as u64) * 8), Some(*word));
    }
    assert_eq!(dma.sync_count(), 1);
    assert_eq!(regs.get32(GITS_CWRITER), 32);
    assert_eq!(regs.get32(GITS_CREADR), 32);
    assert_eq!(its.cwriter_offset(), 32);
}

#[test]
fn command_queue_wraps_around() {
    let log = new_log();
    let regs = new_mock_regs_with_tables(&log);
    let dma = MockDma::new(&log, CMDQ_BASE, DEVICE_BASE, COLLECTION_BASE, LPI_BASE);
    let mut its = TestIts::new(regs.clone(), dma.clone(), ITS0_BASE, true).unwrap();

    for i in 0..u64::from(CMD_QUEUE_ENTRIES as u32 - 1) {
        its.submit([i, 0, 0, 0]).unwrap();
    }
    assert_eq!(
        its.cwriter_offset(),
        CMD_QUEUE_SIZE as u32 - ITS_CMD_SIZE as u32
    );

    let last = [0xA1, 0xA2, 0xA3, 0xA4];
    its.submit(last).unwrap();
    assert_eq!(its.cwriter_offset(), 0);
    assert_eq!(regs.get32(GITS_CWRITER), 0);
    let last_phys = CMDQ_BASE + (CMD_QUEUE_SIZE as u64 - ITS_CMD_SIZE as u64);
    for (i, word) in last.iter().enumerate() {
        assert_eq!(dma.word(last_phys + (i as u64) * 8), Some(*word));
    }

    let wrapped = [0xB1, 0xB2, 0xB3, 0xB4];
    its.submit(wrapped).unwrap();
    assert_eq!(its.cwriter_offset(), 32);
    assert_eq!(regs.get32(GITS_CWRITER), 32);
    for (i, word) in wrapped.iter().enumerate() {
        assert_eq!(dma.word(CMDQ_BASE + (i as u64) * 8), Some(*word));
    }
    assert_eq!(dma.word(CMDQ_BASE + CMD_QUEUE_SIZE as u64), None);

    let kicks: Vec<u32> = log
        .borrow()
        .iter()
        .filter_map(|op| match op {
            Op::RegWrite32(GITS_CWRITER, value) => Some(*value),
            _ => None,
        })
        .collect();
    assert_eq!(&kicks[kicks.len() - 2..], &[0, 32]);
}

#[test]
fn drain_polls_until_creadr_advances() {
    let log = new_log();
    let regs = new_mock_regs_with_tables(&log);
    regs.set_drain_delay(3);
    let dma = MockDma::new(&log, CMDQ_BASE, DEVICE_BASE, COLLECTION_BASE, LPI_BASE);
    let mut its = TestIts::new(regs.clone(), dma, ITS0_BASE, true).unwrap();

    its.submit([1, 2, 3, 4]).unwrap();
    assert_eq!(its.cwriter_offset(), 32);
    assert_eq!(regs.get32(GITS_CREADR), 32);

    let ops = log.borrow();
    let kick_pos = pos(&ops, &Op::RegWrite32(GITS_CWRITER, 32)).unwrap();
    let polls = ops[kick_pos + 1..]
        .iter()
        .filter(|op| **op == Op::RegRead32(GITS_CREADR))
        .count();
    assert_eq!(polls, 3);
}

#[test]
fn drain_timeout_is_bounded() {
    let log = new_log();
    let regs = new_mock_regs_with_tables(&log);
    regs.set_auto_drain(false);
    let dma = MockDma::new(&log, CMDQ_BASE, DEVICE_BASE, COLLECTION_BASE, LPI_BASE);
    let mut its = TestIts::new(regs.clone(), dma, ITS0_BASE, true).unwrap();

    let err = its.submit([1, 2, 3, 4]).unwrap_err();
    assert_eq!(err, "ITS command queue drain timeout");
    assert_eq!(its.cwriter_offset(), 32);
    let reads = log
        .borrow()
        .iter()
        .filter(|op| **op == Op::RegRead32(GITS_CREADR))
        .count();
    assert_eq!(reads, 1 + DRAIN_POLL_LIMIT);
}

#[test]
fn stalled_creadr_errors() {
    let log = new_log();
    let regs = new_mock_regs_with_tables(&log);
    regs.set_auto_drain(false);
    regs.set32(GITS_CREADR, 1);
    let dma = MockDma::new(&log, CMDQ_BASE, DEVICE_BASE, COLLECTION_BASE, LPI_BASE);
    let mut its = TestIts::new(regs, dma, ITS0_BASE, true).unwrap();

    assert_eq!(
        its.submit([1, 0, 0, 0]).unwrap_err(),
        "ITS command queue stalled"
    );
    assert_eq!(its.cwriter_offset(), 0);
}

#[test]
fn msix_doorbell_math() {
    assert_eq!(GITS_TRANSLATER, 0x10040);
    assert_eq!(
        msix_doorbell(ITS0_BASE, 0x1234),
        (0xFE64_0000 + 0x10040, 0x1234)
    );
    assert_eq!(
        msix_doorbell(ITS1_BASE, 0x7FF),
        (0xFE66_0000 + 0x10040, 0x7FF)
    );

    let (its, _regs, _dma, _log) = new_its(true);
    assert_eq!(its.msix_doorbell(0x42), (ITS0_BASE + GITS_TRANSLATER, 0x42));
}
