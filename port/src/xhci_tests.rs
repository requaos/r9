//! Mock MMIO/DMA tests for the generic xHCI host core and USB parsers.

use core::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::Result;
use crate::xhci::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Ev {
    RegRead(u8, usize, u64),
    RegWrite(u8, usize, u64),
    DmaAlloc(usize, usize, usize, u64),
    DmaWrite(usize, usize, usize, u64),
    DmaRead(usize, usize, usize, u64),
    SyncDev(u64, usize),
    SyncCpu(u64, usize),
}

type Log = Rc<RefCell<Vec<Ev>>>;

fn reg_writes(log: &[Ev], off: usize) -> Vec<u64> {
    log.iter()
        .filter_map(|e| match e {
            Ev::RegWrite(_, o, v) if *o == off => Some(*v),
            _ => None,
        })
        .collect()
}

fn reg_reads(log: &[Ev], off: usize) -> Vec<u64> {
    log.iter()
        .filter_map(|e| match e {
            Ev::RegRead(_, o, v) if *o == off => Some(*v),
            _ => None,
        })
        .collect()
}

fn dma_writes(log: &[Ev], id: usize, off: usize, len: usize) -> Vec<u64> {
    log.iter()
        .filter_map(|e| match e {
            Ev::DmaWrite(i, o, l, v) if *i == id && *o == off && *l == len => Some(*v),
            _ => None,
        })
        .collect()
}

fn find_reg_write(log: &[Ev], off: usize) -> Option<usize> {
    log.iter()
        .position(|e| matches!(e, Ev::RegWrite(_, o, _) if *o == off))
}

fn find_sync_dev(log: &[Ev], phys: u64, len: usize) -> Option<usize> {
    log.iter()
        .position(|e| matches!(e, Ev::SyncDev(p, l) if *p == phys && *l == len))
}

fn dma_allocs(log: &[Ev]) -> Vec<(usize, usize, usize, u64)> {
    log.iter()
        .filter_map(|e| match e {
            Ev::DmaAlloc(id, size, align, phys) => Some((*id, *size, *align, *phys)),
            _ => None,
        })
        .collect()
}

type Hook = Box<dyn Fn(usize, u32, &mut BTreeMap<usize, u32>)>;

struct MockRegs {
    words: RefCell<BTreeMap<usize, u32>>,
    log: Log,
    hooks: RefCell<Vec<Hook>>,
    ro_masks: RefCell<BTreeMap<usize, u32>>,
    w1c_masks: RefCell<BTreeMap<usize, u32>>,
}

impl MockRegs {
    fn new(log: Log) -> Self {
        Self {
            words: RefCell::new(BTreeMap::new()),
            log,
            hooks: RefCell::new(Vec::new()),
            ro_masks: RefCell::new(BTreeMap::new()),
            w1c_masks: RefCell::new(BTreeMap::new()),
        }
    }

    fn set_ro_mask(&self, off: usize, mask: u32) {
        self.ro_masks.borrow_mut().insert(off & !3, mask);
    }

    fn set_w1c_mask(&self, off: usize, mask: u32) {
        self.w1c_masks.borrow_mut().insert(off & !3, mask);
    }

    fn set8(&self, off: usize, val: u8) {
        let word_off = off & !3;
        let shift = (off & 3) * 8;
        let mut words = self.words.borrow_mut();
        let entry = words.entry(word_off).or_insert(0);
        *entry = (*entry & !(0xFFu32 << shift)) | ((val as u32) << shift);
    }

    fn set16(&self, off: usize, val: u16) {
        self.set8(off, val as u8);
        self.set8(off + 1, (val >> 8) as u8);
    }

    fn set32(&self, off: usize, val: u32) {
        self.words.borrow_mut().insert(off & !3, val);
    }

    fn get32(&self, off: usize) -> u32 {
        *self.words.borrow().get(&(off & !3)).unwrap_or(&0)
    }

    fn add_hook(
        &self,
        hook: impl Fn(usize, u32, &mut BTreeMap<usize, u32>) + 'static,
    ) {
        self.hooks.borrow_mut().push(Box::new(hook));
    }

    fn word(&self, off: usize) -> u32 {
        *self.words.borrow().get(&(off & !3)).unwrap_or(&0)
    }
}

impl XhciRegs for MockRegs {
    fn read8(&self, off: usize) -> u8 {
        let val = ((self.word(off) >> ((off & 3) * 8)) & 0xFF) as u8;
        self.log.borrow_mut().push(Ev::RegRead(1, off, val as u64));
        val
    }

    fn read16(&self, off: usize) -> u16 {
        let val = ((self.word(off) >> ((off & 3) * 8)) & 0xFFFF) as u16;
        self.log.borrow_mut().push(Ev::RegRead(2, off, val as u64));
        val
    }

    fn read32(&self, off: usize) -> u32 {
        let val = self.word(off);
        self.log.borrow_mut().push(Ev::RegRead(4, off, val as u64));
        val
    }

    fn read64(&self, off: usize) -> u64 {
        let val = (self.word(off) as u64) | ((self.word(off + 4) as u64) << 32);
        self.log.borrow_mut().push(Ev::RegRead(8, off, val));
        val
    }

    fn write32(&self, off: usize, val: u32) {
        self.log.borrow_mut().push(Ev::RegWrite(4, off, val as u64));
        let key = off & !3;
        let ro = *self.ro_masks.borrow().get(&key).unwrap_or(&0);
        let w1c = *self.w1c_masks.borrow().get(&key).unwrap_or(&0);
        {
            let mut words = self.words.borrow_mut();
            let old = *words.get(&key).unwrap_or(&0);
            // Read-only bits hold their old value; W1C bits clear on 1 and hold on 0.
            let new = (val & !w1c) | (old & w1c & !val) | (old & ro);
            words.insert(key, new);
        }
        let hooks = self.hooks.borrow();
        let mut words = self.words.borrow_mut();
        for hook in hooks.iter() {
            hook(off, val, &mut words);
        }
    }

    fn write64(&self, off: usize, val: u64) {
        self.log.borrow_mut().push(Ev::RegWrite(8, off, val));
        self.words.borrow_mut().insert(off & !3, val as u32);
        self.words.borrow_mut().insert((off + 4) & !3, (val >> 32) as u32);
    }
}

struct DmaBacking {
    data: Vec<u8>,
    phys: u64,
}

struct MockDma {
    bufs: RefCell<Vec<DmaBacking>>,
    log: Log,
    next_phys: Cell<u64>,
    fail_alloc: Cell<bool>,
}

impl MockDma {
    fn new(log: Log) -> Self {
        Self {
            bufs: RefCell::new(Vec::new()),
            log,
            next_phys: Cell::new(0x8000_0000),
            fail_alloc: Cell::new(false),
        }
    }

    fn fail_next_alloc(&self) {
        self.fail_alloc.set(true);
    }

    fn backing(bufs: &[DmaBacking], id: usize) -> &DmaBacking {
        &bufs[id]
    }
}

fn align_up(value: u64, align: u64) -> u64 {
    (value + align - 1) & !(align - 1)
}

impl XhciDma for MockDma {
    fn alloc(&mut self, size: usize, align: usize) -> Result<DmaBuf> {
        assert!(align.is_power_of_two());
        if self.fail_alloc.replace(false) {
            return Err("mock: alloc failure");
        }
        let phys = align_up(self.next_phys.get(), align as u64);
        self.next_phys.set(phys + size as u64);
        let id = self.bufs.borrow().len();
        self.bufs.borrow_mut().push(DmaBacking { data: vec![0; size], phys });
        self.log.borrow_mut().push(Ev::DmaAlloc(id, size, align, phys));
        Ok(DmaBuf { phys, id, len: size })
    }

    fn write32(&mut self, id: usize, offset: usize, val: u32) {
        let mut bufs = self.bufs.borrow_mut();
        let backing = &mut bufs[id];
        assert!(offset + 4 <= backing.data.len(), "dma write32 out of bounds");
        backing.data[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
        drop(bufs);
        self.log.borrow_mut().push(Ev::DmaWrite(id, offset, 4, val as u64));
    }

    fn read32(&self, id: usize, offset: usize) -> u32 {
        let bufs = self.bufs.borrow();
        let backing = Self::backing(&bufs, id);
        assert!(offset + 4 <= backing.data.len(), "dma read32 out of bounds");
        let val = u32::from_le_bytes([
            backing.data[offset],
            backing.data[offset + 1],
            backing.data[offset + 2],
            backing.data[offset + 3],
        ]);
        drop(bufs);
        self.log.borrow_mut().push(Ev::DmaRead(id, offset, 4, val as u64));
        val
    }

    fn write64(&mut self, id: usize, offset: usize, val: u64) {
        let mut bufs = self.bufs.borrow_mut();
        let backing = &mut bufs[id];
        assert!(offset + 8 <= backing.data.len(), "dma write64 out of bounds");
        backing.data[offset..offset + 8].copy_from_slice(&val.to_le_bytes());
        drop(bufs);
        self.log.borrow_mut().push(Ev::DmaWrite(id, offset, 8, val));
    }

    fn read64(&self, id: usize, offset: usize) -> u64 {
        let bufs = self.bufs.borrow();
        let backing = Self::backing(&bufs, id);
        assert!(offset + 8 <= backing.data.len(), "dma read64 out of bounds");
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&backing.data[offset..offset + 8]);
        let val = u64::from_le_bytes(bytes);
        drop(bufs);
        self.log.borrow_mut().push(Ev::DmaRead(id, offset, 8, val));
        val
    }

    fn write_bytes(&mut self, id: usize, offset: usize, data: &[u8]) {
        let mut bufs = self.bufs.borrow_mut();
        let backing = &mut bufs[id];
        assert!(offset + data.len() <= backing.data.len(), "dma write_bytes out of bounds");
        backing.data[offset..offset + data.len()].copy_from_slice(data);
        drop(bufs);
        self.log.borrow_mut().push(Ev::DmaWrite(id, offset, data.len(), 0));
    }

    fn read_bytes(&self, id: usize, offset: usize, out: &mut [u8]) {
        let bufs = self.bufs.borrow();
        let backing = Self::backing(&bufs, id);
        assert!(offset + out.len() <= backing.data.len(), "dma read_bytes out of bounds");
        out.copy_from_slice(&backing.data[offset..offset + out.len()]);
        drop(bufs);
        self.log.borrow_mut().push(Ev::DmaRead(id, offset, out.len(), 0));
    }

    fn phys(&self, id: usize) -> u64 {
        self.bufs.borrow()[id].phys
    }

    fn sync_for_device(&mut self, phys: u64, len: usize) {
        self.log.borrow_mut().push(Ev::SyncDev(phys, len));
    }

    fn sync_for_cpu(&mut self, phys: u64, len: usize) {
        self.log.borrow_mut().push(Ev::SyncCpu(phys, len));
    }
}

// ---------------------------------------------------------------------------
// Shared fixtures
// ---------------------------------------------------------------------------

const OP: usize = 0x40;
const RTS: usize = 0x1000;
const DB: usize = 0x2000;
const MAX_SLOTS: u8 = 8;
const MAX_PORTS: u8 = 2;

fn setup_caps(regs: &MockRegs) {
    regs.set8(CAP_CAPLENGTH, OP as u8);
    regs.set16(CAP_HCIVERSION, 0x0110);
    let hcsparams1 = (MAX_SLOTS as u32) | (2u32 << 8) | ((MAX_PORTS as u32) << 24);
    regs.set32(CAP_HCSPARAMS1, hcsparams1);
    regs.set32(CAP_HCSPARAMS2, 3 << 4);
    regs.set32(CAP_HCSPARAMS3, 0x0100_0200);
    regs.set32(CAP_HCCPARAMS1, HCC1_AC64 | HCC1_CSZ);
    regs.set32(CAP_DBOFF, DB as u32);
    regs.set32(CAP_RTSOFF, RTS as u32);
    regs.set32(CAP_HCCPARAMS2, 0x0000_00F0);
}

fn new_fixture() -> (Log, MockRegs, MockDma) {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new(log.clone());
    setup_caps(&regs);
    for port in 1..=MAX_PORTS {
        let off = portsc_off(port);
        regs.set_ro_mask(off, PORTSC_RO_MASK);
        regs.set_w1c_mask(off, PORTSC_W1C_MASK);
    }
    let dma = MockDma::new(log.clone());
    (log, regs, dma)
}

/// Emulate HCH/HCRST/CNR handshakes on USBCMD writes.
fn install_basic_hooks(regs: &MockRegs) {
    regs.add_hook(move |off, val, words| {
        if off == OP + OP_USBCMD {
            if val & USBCMD_HCRST != 0 {
                let entry = words.entry(OP + OP_USBCMD).or_insert(0);
                *entry &= !USBCMD_HCRST;
            }
            let sts = words.entry(OP + OP_USBSTS).or_insert(0);
            if val & USBCMD_RS != 0 {
                *sts &= !USBSTS_HCH;
            } else {
                *sts |= USBSTS_HCH;
            }
        }
    });
}

fn running_controller(regs: &MockRegs) {
    regs.set32(OP + OP_USBCMD, USBCMD_RS);
    regs.set32(OP + OP_USBSTS, 0);
    install_basic_hooks(regs);
}

fn portsc_off(port: u8) -> usize {
    OP + OP_PORTSC_BASE + (port as usize - 1) * OP_PORTSC_STRIDE
}

fn rd32(regs: &MockRegs, off: usize) -> u32 {
    regs.get32(off)
}

// ---------------------------------------------------------------------------
// Capabilities
// ---------------------------------------------------------------------------

#[test]
fn caps_offsets_and_64_byte_contexts() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new(log.clone());
    let scratch_lo = 3u32;
    let scratch_hi = 2u32;
    let hcsparams2 = (5u32 << 4) | (scratch_lo << 21) | (1 << 26) | (scratch_hi << 27);
    regs.set8(CAP_CAPLENGTH, 0x40);
    regs.set16(CAP_HCIVERSION, 0x0110);
    regs.set32(CAP_HCSPARAMS1, 16 | (260u32 << 8) | (7u32 << 24));
    regs.set32(CAP_HCSPARAMS2, hcsparams2);
    regs.set32(CAP_HCSPARAMS3, 0x0102_0304);
    regs.set32(CAP_HCCPARAMS1, HCC1_AC64 | HCC1_CSZ | (4 << 12));
    // Low reserved bits of DBOFF/RTSOFF are masked off.
    regs.set32(CAP_DBOFF, 0x2003);
    regs.set32(CAP_RTSOFF, 0x101F);
    regs.set32(CAP_HCCPARAMS2, 0xDEAD_BEEF);

    let mut dma = MockDma::new(log.clone());
    let x = Xhci::new(&regs, &mut dma);
    let caps = x.caps();
    assert_eq!(caps.caplength, 0x40);
    assert_eq!(caps.hci_version, 0x0110);
    assert_eq!(caps.max_slots, 16);
    assert_eq!(caps.max_intrs, 260);
    assert_eq!(caps.max_ports, 7);
    assert_eq!(caps.erst_max, 5);
    assert_eq!(caps.max_scratchpad_bufs, (scratch_lo as u16) | ((scratch_hi as u16) << 5));
    assert!(caps.scratchpad_restore);
    assert!(caps.ac64);
    assert_eq!(caps.context_size, 64);
    assert_eq!(caps.max_psa_size, 4);
    assert_eq!(caps.dboff, 0x2000);
    assert_eq!(caps.rtsoff, 0x1000);
    assert_eq!(caps.hcsparams3, 0x0102_0304);
    assert_eq!(caps.hccparams2, 0xDEAD_BEEF);
    assert_eq!(caps.op_base(), 0x40);
    assert_eq!(caps.runtime_base(), 0x1000);
    assert_eq!(caps.doorbell_base(), 0x2000);
    assert_eq!(caps.intr0_base(), 0x1020);
    assert_eq!(caps.iman_off(), 0x1020);
    assert_eq!(caps.imod_off(), 0x1024);
    assert_eq!(caps.erstsz_off(), 0x1028);
    assert_eq!(caps.erstba_off(), 0x1030);
    assert_eq!(caps.erdp_off(), 0x1038);
    assert_eq!(caps.usbcmd_off(), 0x40);
    assert_eq!(caps.usbsts_off(), 0x44);
    assert_eq!(caps.crcr_off(), 0x58);
    assert_eq!(caps.dcbaap_off(), 0x70);
    assert_eq!(caps.config_off(), 0x78);
    assert_eq!(caps.max_erst_segments(), 1 << 5);
    assert_eq!(caps.portsc_off(1).unwrap(), 0x440);
    assert_eq!(caps.portsc_off(7).unwrap(), 0x4A0);
    assert_eq!(caps.portsc_off(0), Err("xhci: invalid port"));
    assert_eq!(caps.portsc_off(8), Err("xhci: invalid port"));
}

#[test]
fn caps_32_byte_contexts_and_default_erst() {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new(log.clone());
    regs.set8(CAP_CAPLENGTH, 0x20);
    regs.set16(CAP_HCIVERSION, 0x0100);
    regs.set32(CAP_HCSPARAMS1, 4 | (1u32 << 8) | (2u32 << 24));
    regs.set32(CAP_HCSPARAMS2, 0);
    regs.set32(CAP_HCCPARAMS1, 0);
    regs.set32(CAP_DBOFF, 0x1000);
    regs.set32(CAP_RTSOFF, 0x2000);
    let mut dma = MockDma::new(log);
    let x = Xhci::new(&regs, &mut dma);
    let caps = x.caps();
    assert_eq!(caps.context_size, 32);
    assert!(!caps.ac64);
    assert!(!caps.scratchpad_restore);
    assert_eq!(caps.max_scratchpad_bufs, 0);
    assert_eq!(caps.erst_max, 0);
    assert_eq!(caps.max_erst_segments(), 1);
    assert_eq!(caps.max_slots, 4);
    assert_eq!(caps.max_intrs, 1);
    assert_eq!(caps.max_ports, 2);
    assert_eq!(caps.op_base(), 0x20);
    assert_eq!(caps.runtime_base(), 0x2000);
    assert_eq!(caps.doorbell_base(), 0x1000);
    assert_eq!(caps.portsc_off(2).unwrap(), 0x20 + 0x400 + 0x10);
}

// ---------------------------------------------------------------------------
// Halt / reset / init
// ---------------------------------------------------------------------------

#[test]
fn halt_and_reset_poll_and_clear_bits() {
    let (log, regs, mut dma) = new_fixture();
    running_controller(&regs);
    {
        let mut x = Xhci::new(&regs, &mut dma);
        x.set_poll_limit(4);
        x.halt().unwrap();
        assert_eq!(regs.get32(OP + OP_USBCMD) & USBCMD_RS, 0);
        let halt_cmd_write = *reg_writes(&log.borrow(), OP + OP_USBCMD).last().unwrap();
        assert_eq!(halt_cmd_write as u32 & USBCMD_RS, 0);
        // Halt polled USBSTS.HCH and observed it set.
        let sts_reads = reg_reads(&log.borrow(), OP + OP_USBSTS);
        assert!(!sts_reads.is_empty());
        assert_ne!(sts_reads[0] & USBSTS_HCH as u64, 0);

        // Running the controller again then resetting.
        regs.set32(OP + OP_USBCMD, USBCMD_RS);
        regs.set32(OP + OP_USBSTS, 0);
        log.borrow_mut().clear();
        x.reset().unwrap();
        let cmd_writes = reg_writes(&log.borrow(), OP + OP_USBCMD);
        assert_eq!(cmd_writes.len(), 1);
        assert_ne!(cmd_writes[0] & USBCMD_HCRST as u64, 0);
        assert_eq!(cmd_writes[0] & USBCMD_RS as u64, 0);
        assert!(!reg_reads(&log.borrow(), OP + OP_USBCMD).is_empty());
        assert!(!reg_reads(&log.borrow(), OP + OP_USBSTS).is_empty());
        assert_eq!(regs.get32(OP + OP_USBCMD) & USBCMD_HCRST, 0);
    }
}

#[test]
fn halt_timeout_is_bounded() {
    let (log, regs, mut dma) = new_fixture();
    // HCH never asserts.
    regs.set32(OP + OP_USBCMD, USBCMD_RS);
    regs.set32(OP + OP_USBSTS, 0);
    {
        let mut x = Xhci::new(&regs, &mut dma).with_poll_limit(3);
        assert_eq!(x.poll_limit(), 3);
        assert_eq!(x.halt(), Err("xhci: halt timeout"));
    }
    let sts_reads = reg_reads(&log.borrow(), OP + OP_USBSTS);
    assert_eq!(sts_reads.len(), 3);
    assert!(sts_reads.iter().all(|v| v & USBSTS_HCH as u64 == 0));
}

#[test]
fn reset_timeout_on_hcrst_or_cnr_is_bounded() {
    let (log, regs, mut dma) = new_fixture();
    // HCRST stays set forever.
    {
        let mut x = Xhci::new(&regs, &mut dma).with_poll_limit(2);
        assert_eq!(x.reset(), Err("xhci: reset timeout"));
    }
    assert_eq!(reg_reads(&log.borrow(), OP + OP_USBCMD).len(), 2 + 1); // 1 pre-read + 2 polls
    assert_eq!(reg_reads(&log.borrow(), OP + OP_USBSTS).len(), 2);

    // HCRST self-clears, but CNR stays set.
    let (log2, regs2, mut dma2) = new_fixture();
    regs2.set32(OP + OP_USBSTS, USBSTS_CNR);
    regs2.add_hook(move |off, val, words| {
        if off == OP + OP_USBCMD && val & USBCMD_HCRST != 0 {
            let entry = words.entry(OP + OP_USBCMD).or_insert(0);
            *entry &= !USBCMD_HCRST;
        }
    });
    {
        let mut x = Xhci::new(&regs2, &mut dma2).with_poll_limit(4);
        assert_eq!(x.reset(), Err("xhci: reset timeout"));
    }
    assert_eq!(reg_reads(&log2.borrow(), OP + OP_USBSTS).len(), 4);
    assert!(reg_reads(&log2.borrow(), OP + OP_USBSTS)
        .iter()
        .all(|v| v & USBSTS_CNR as u64 != 0));
}

#[test]
fn init_programs_registers_rings_and_orders_dma_before_mmio() {
    let (log, regs, mut dma) = new_fixture();
    running_controller(&regs);
    let cfg = InitConfig { max_slots_en: 4, cmd_ring_slots: 8, event_ring_slots: 8 };
    let info = {
        let mut x = Xhci::new(&regs, &mut dma).with_poll_limit(4);
        x.init(&cfg).unwrap()
    };
    let log = log.borrow();
    assert_eq!(info.max_slots_en, 4);
    assert_eq!(info.dcbaa_entries, 5);
    assert_eq!(info.dcbaa.len, 5 * 8);
    assert_eq!(info.cmd_ring.slots, 8);
    assert!(info.cmd_ring.cycle);
    assert_eq!(info.cmd_ring.enqueue, 0);
    assert_eq!(info.event_ring.slots, 8);
    assert!(info.event_ring.cycle);
    assert_eq!(info.event_ring.dequeue, 0);
    assert_eq!(info.event_ring.buf.len, 8 * TRB_SIZE);
    assert_eq!(info.event_ring.erst.len, ERST_ENTRY_SIZE);

    let allocs = dma_allocs(&log);
    assert_eq!(allocs.len(), 4);
    assert_eq!((allocs[0].0, allocs[0].1, allocs[0].2), (0, 40, 64)); // DCBAA
    assert_eq!((allocs[1].0, allocs[1].1, allocs[1].2), (1, 8 * 16, 64)); // cmd ring
    assert_eq!((allocs[2].0, allocs[2].1, allocs[2].2), (2, 8 * 16, 64)); // event ring
    assert_eq!((allocs[3].0, allocs[3].1, allocs[3].2), (3, ERST_ENTRY_SIZE, 64));
    assert_eq!(info.dcbaa.phys, allocs[0].3);
    assert_eq!(info.cmd_ring.buf.phys, allocs[1].3);
    assert_eq!(info.event_ring.buf.phys, allocs[2].3);
    assert_eq!(info.event_ring.erst.phys, allocs[3].3);

    // Initial Link TRB at the last command-ring slot: CYCLE | TC | type 6.
    let link_d3 = dma_writes(&log, info.cmd_ring.buf.id, 7 * 16 + 12, 4);
    assert_eq!(link_d3, vec![0x1803]);
    assert_eq!(
        dma_writes(&log, info.cmd_ring.buf.id, 7 * 16, 4),
        vec![info.cmd_ring.buf.phys as u32 as u64]
    );

    // ERST entry: segment base, 8 TRBs, reserved zero.
    assert_eq!(
        dma_writes(&log, info.event_ring.erst.id, 0, 8),
        vec![info.event_ring.buf.phys]
    );
    assert_eq!(dma_writes(&log, info.event_ring.erst.id, 8, 4), vec![8]);
    assert_eq!(dma_writes(&log, info.event_ring.erst.id, 12, 4), vec![0]);

    // CONFIG.MaxSlotsEn = 4.
    assert_eq!(reg_writes(&log, OP + OP_CONFIG), vec![4]);
    // DCBAAP lo/hi.
    let dcbaap_lo = reg_writes(&log, OP + OP_DCBAAP);
    let dcbaap_hi = reg_writes(&log, OP + OP_DCBAAP + 4);
    assert_eq!(dcbaap_lo, vec![info.dcbaa.phys as u32 as u64]);
    assert_eq!(dcbaap_hi, vec![(info.dcbaa.phys >> 32)]);
    // CRCR lo/hi with RCS bit 0 set.
    let crcr_lo = reg_writes(&log, OP + OP_CRCR);
    let crcr_hi = reg_writes(&log, OP + OP_CRCR + 4);
    assert_eq!(crcr_lo.len(), 1);
    assert_eq!(crcr_lo[0] as u32, (info.cmd_ring.buf.phys as u32) | CRCR_RCS as u32);
    assert_eq!(crcr_hi, vec![(info.cmd_ring.buf.phys >> 32)]);
    // Interrupter 0 registers.
    assert_eq!(reg_writes(&log, RTS + 0x28), vec![1]); // ERSTSZ
    let erstba_lo = reg_writes(&log, RTS + 0x30);
    let erstba_hi = reg_writes(&log, RTS + 0x34);
    assert_eq!(erstba_lo, vec![info.event_ring.erst.phys as u32 as u64]);
    assert_eq!(erstba_hi, vec![(info.event_ring.erst.phys >> 32)]);
    let erdp_lo = reg_writes(&log, RTS + 0x38);
    let erdp_hi = reg_writes(&log, RTS + 0x3C);
    assert_eq!(erdp_lo, vec![info.event_ring.buf.phys as u32 as u64]);
    assert_eq!(erdp_hi, vec![(info.event_ring.buf.phys >> 32)]);
    assert_eq!(reg_writes(&log, RTS + 0x20), vec![(IMAN_IE | IMAN_IP) as u64]);
    // Start: RS | INTE.
    let cmd_writes = reg_writes(&log, OP + OP_USBCMD);
    let last_cmd = *cmd_writes.last().unwrap() as u32;
    assert_eq!(last_cmd, USBCMD_RS | USBCMD_INTE);
    // Reset was written before any DMA allocation.
    let reset_pos = log
        .iter()
        .position(|e| matches!(e, Ev::RegWrite(_, o, v) if *o == OP + OP_USBCMD && *v as u32 & USBCMD_HCRST != 0))
        .unwrap();
    let first_alloc = log.iter().position(|e| matches!(e, Ev::DmaAlloc(..))).unwrap();
    assert!(reset_pos < first_alloc);

    // DMA sync ordering: every buffer is synced for device before its
    // programming register write (the release-fence publish point).
    for (phys, len, reg_off) in [
        (info.dcbaa.phys, info.dcbaa.len, OP + OP_DCBAAP),
        (info.cmd_ring.buf.phys, info.cmd_ring.buf.len, OP + OP_CRCR),
        (info.event_ring.buf.phys, info.event_ring.buf.len, RTS + 0x38),
        (info.event_ring.erst.phys, info.event_ring.erst.len, RTS + 0x30),
    ] {
        let sync_pos = find_sync_dev(&log, phys, len).unwrap();
        let reg_pos = find_reg_write(&log, reg_off).unwrap();
        assert!(sync_pos < reg_pos, "sync {phys:#x} must precede write {reg_off:#x}");
    }
    // ERST and event ring are synced before ERSTSZ/ERSTBA/ERDP programming.
    let erstsz_pos = find_reg_write(&log, RTS + 0x28).unwrap();
    assert!(find_sync_dev(&log, info.event_ring.erst.phys, info.event_ring.erst.len).unwrap() < erstsz_pos);

    // State observed through the mock.
    assert_eq!(rd32(&regs, OP + OP_CONFIG), 4);
    assert_eq!(rd32(&regs, OP + OP_USBSTS) & USBSTS_HCH, 0);
    assert_eq!(rd32(&regs, OP + OP_USBCMD) & (USBCMD_RS | USBCMD_INTE), USBCMD_RS | USBCMD_INTE);
}

#[test]
fn init_default_config_uses_all_slots_and_default_ring_sizes() {
    let (log, regs, mut dma) = new_fixture();
    running_controller(&regs);
    let info = {
        let mut x = Xhci::new(&regs, &mut dma).with_poll_limit(4);
        x.init(&InitConfig::default()).unwrap()
    };
    assert_eq!(info.max_slots_en, MAX_SLOTS);
    assert_eq!(info.dcbaa_entries, MAX_SLOTS as usize + 1);
    assert_eq!(info.cmd_ring.slots, DEFAULT_CMD_RING_SLOTS);
    assert_eq!(info.event_ring.slots, DEFAULT_EVENT_RING_SLOTS);
    assert_eq!(reg_writes(&log.borrow(), OP + OP_CONFIG), vec![MAX_SLOTS as u64]);
    assert_eq!(info.cmd_ring.buf.len, DEFAULT_CMD_RING_SLOTS * TRB_SIZE);
    assert_eq!(info.event_ring.buf.len, DEFAULT_EVENT_RING_SLOTS * TRB_SIZE);
}

#[test]
fn init_rejects_bad_config_and_propagates_alloc_failure() {
    let (log, regs, mut dma) = new_fixture();
    running_controller(&regs);
    {
        let mut x = Xhci::new(&regs, &mut dma).with_poll_limit(4);
        log.borrow_mut().clear();
        let bad_slots = InitConfig { max_slots_en: MAX_SLOTS + 1, ..InitConfig::default() };
        assert_eq!(x.init(&bad_slots), Err("xhci: max_slots_en exceeds capability"));
        let bad_cmd = InitConfig { cmd_ring_slots: 3, ..InitConfig::default() };
        assert_eq!(x.init(&bad_cmd), Err("xhci: invalid ring slots"));
        let bad_zero_cmd = InitConfig { cmd_ring_slots: 0, ..InitConfig::default() };
        assert_eq!(x.init(&bad_zero_cmd), Err("xhci: invalid ring slots"));
        let bad_event = InitConfig { event_ring_slots: 1, ..InitConfig::default() };
        assert_eq!(x.init(&bad_event), Err("xhci: invalid event ring slots"));
    }
    // No MMIO or DMA occurred for rejected configs.
    assert!(log.borrow().is_empty());

    // Reset counts, then fail the DCBAA allocation after halt/reset.
    let (log2, regs2, mut dma2) = new_fixture();
    running_controller(&regs2);
    dma2.fail_next_alloc();
    let cfg = InitConfig { max_slots_en: 2, cmd_ring_slots: 4, event_ring_slots: 4 };
    {
        let mut x = Xhci::new(&regs2, &mut dma2).with_poll_limit(2);
        assert_eq!(x.init(&cfg), Err("mock: alloc failure"));
    }
    let log2 = log2.borrow();
    assert!(dma_allocs(&log2).is_empty());
    assert_eq!(find_reg_write(&log2, OP + OP_CONFIG), None);
    // Slow path: DMA alloc failure left controller halted + reset, not started.
    assert_eq!(rd32(&regs2, OP + OP_USBCMD) & (USBCMD_RS | USBCMD_INTE), 0);
    let _ = log;
}

#[test]
fn init_start_timeout_and_register_programming_errors() {
    let (log, regs, mut dma) = new_fixture();
    regs.set32(OP + OP_USBCMD, USBCMD_RS);
    regs.set32(OP + OP_USBSTS, 0);
    // HCH clears on halt, HCRST self-clears, but HCH stays set after start.
    regs.add_hook(move |off, val, words| {
        if off == OP + OP_USBCMD {
            if val & USBCMD_HCRST != 0 {
                let entry = words.entry(OP + OP_USBCMD).or_insert(0);
                *entry &= !USBCMD_HCRST;
            }
            if val & USBCMD_RS == 0 {
                let sts = words.entry(OP + OP_USBSTS).or_insert(0);
                *sts |= USBSTS_HCH;
            }
        }
    });
    let cfg = InitConfig { max_slots_en: 2, cmd_ring_slots: 4, event_ring_slots: 4 };
    {
        let mut x = Xhci::new(&regs, &mut dma).with_poll_limit(3);
        assert_eq!(x.init(&cfg), Err("xhci: start timeout"));
        // Direct register helpers reject misaligned/out-of-range arguments.
        assert_eq!(x.program_config(0), Err("xhci: invalid max_slots_en"));
        assert_eq!(x.program_config(MAX_SLOTS + 1), Err("xhci: invalid max_slots_en"));
        assert_eq!(x.program_dcbaa(0x1004), Err("xhci: dcbaa not 64-byte aligned"));
        assert_eq!(x.program_command_ring(0x1008, true), Err("xhci: command ring not 64-byte aligned"));
        assert_eq!(x.program_event_ring(0, 0x2000, 0x3000), Err("xhci: invalid erst size"));
        // caps.erst_max is 3 -> at most 8 segments.
        assert_eq!(x.program_event_ring(9, 0x2000, 0x3000), Err("xhci: invalid erst size"));
        assert_eq!(x.program_event_ring(1, 0x2010, 0x3000), Err("xhci: erst not 64-byte aligned"));
        assert_eq!(x.program_event_ring(1, 0x2000, 0x3008), Err("xhci: erdp not 16-byte aligned"));
    }
    let log = log.borrow();
    let sts_reads = reg_reads(&log, OP + OP_USBSTS);
    // 1 (halt) + 1 (reset) + 3 (start timeout polls).
    assert_eq!(sts_reads.len(), 5);
    assert_eq!(reg_writes(&log, OP + OP_USBCMD).last().copied().unwrap() as u32, USBCMD_RS | USBCMD_INTE);
    assert_eq!(reg_writes(&log, OP + OP_CONFIG), vec![2]);
}

// ---------------------------------------------------------------------------
// Rings, doorbells, events
// ---------------------------------------------------------------------------

fn noop() -> Trb {
    Trb::NoOpCommand(NoOpCommandTrb { flags: TrbFlags::NONE })
}

#[test]
fn command_ring_wrap_cycle_toggle_link_trb_sync_and_doorbell_order() {
    let (log, regs, mut dma) = new_fixture();
    let mut ring;
    {
        let mut x = Xhci::new(&regs, &mut dma);
        ring = x.alloc_trb_ring(4).unwrap();
        assert_eq!(ring.slots, 4);
        assert_eq!(ring.enqueue, 0);
        assert!(ring.cycle);
        let phys = ring.buf.phys;
        let id = ring.buf.id;

        // Helper: submit and verify DMA write -> sync_for_device -> doorbell.
        let submit_and_check = |x: &mut Xhci<'_, MockRegs, MockDma>,
                                    ring: &mut TrbRing,
                                    expect_idx: usize,
                                    expect_cycle: u32| {
            log.borrow_mut().clear();
            x.submit_command(ring, &noop()).unwrap();
            let logb = log.borrow();
            // Command TRB written at expect_idx with forced cycle bit.
            assert_eq!(dma_writes(&logb, id, expect_idx * 16 + 12, 4), vec![0x5C00 | expect_cycle as u64]);
            let sync_pos = logb
                .iter()
                .position(|e| matches!(e, Ev::SyncDev(p, l) if *p == phys && *l == 64))
                .unwrap();
            let doorbell_pos = logb
                .iter()
                .position(|e| matches!(e, Ev::RegWrite(_, o, v) if *o == DB && *v == 0))
                .unwrap();
            let last_dma_pos = logb
                .iter()
                .rposition(|e| matches!(e, Ev::DmaWrite(..)))
                .unwrap();
            assert!(last_dma_pos < sync_pos, "TRB writes precede sync");
            assert!(sync_pos < doorbell_pos, "sync precedes doorbell");
        };

        // Slots 0, 1, 2 with cycle 1; third submit wraps and writes link TRB.
        submit_and_check(&mut x, &mut ring, 0, 1);
        assert_eq!((ring.enqueue, ring.cycle), (1, true));
        submit_and_check(&mut x, &mut ring, 1, 1);
        assert_eq!((ring.enqueue, ring.cycle), (2, true));
        submit_and_check(&mut x, &mut ring, 2, 1);
        assert_eq!((ring.enqueue, ring.cycle), (0, false));
        assert_eq!(dma_writes(&log.borrow(), id, 3 * 16 + 12, 4), vec![0x1803]);
        assert_eq!(dma_writes(&log.borrow(), id, 3 * 16, 4), vec![phys as u32 as u64]);
        assert_eq!(dma_writes(&log.borrow(), id, 3 * 16 + 8, 4), vec![0]);

        // Next round uses cycle 0 at index 0, then wraps with a cycle-0 link.
        submit_and_check(&mut x, &mut ring, 0, 0);
        assert_eq!((ring.enqueue, ring.cycle), (1, false));
        submit_and_check(&mut x, &mut ring, 1, 0);
        submit_and_check(&mut x, &mut ring, 2, 0);
        assert_eq!((ring.enqueue, ring.cycle), (0, true));
        assert_eq!(dma_writes(&log.borrow(), id, 3 * 16 + 12, 4), vec![0x1802]);

        // Wrapping again restores cycle 1.
        submit_and_check(&mut x, &mut ring, 0, 1);
        assert_eq!((ring.enqueue, ring.cycle), (1, true));

        // Caller-provided cycle bit is overridden (0x5C00 without CYCLE).
        submit_and_check(&mut x, &mut ring, 1, 1);
        assert_eq!(ring.enqueue, 2);
        // Invalid slot counts.
        assert_eq!(x.alloc_trb_ring(1).err(), Some("xhci: invalid ring slots"));
        assert_eq!(x.alloc_trb_ring(6).err(), Some("xhci: invalid ring slots"));
    }
}

#[test]
fn doorbell_offsets_and_targets() {
    let (log, regs, mut dma) = new_fixture();
    {
        let mut x = Xhci::new(&regs, &mut dma);
        assert_eq!(x.host_doorbell_off(), DB);
        assert_eq!(x.device_doorbell_off(1).unwrap(), DB + 8);
        assert_eq!(x.device_doorbell_off(2).unwrap(), DB + 12);
        assert_eq!(x.device_doorbell_off(8).unwrap(), DB + 4 * 9);
        assert_eq!(x.device_doorbell_off(0), Err("xhci: invalid slot id"));
        assert_eq!(x.device_doorbell_off(9), Err("xhci: invalid slot id"));
        log.borrow_mut().clear();
        x.ring_host_doorbell();
        x.ring_device_doorbell(1, 1).unwrap();
        x.ring_device_doorbell(2, 3).unwrap();
        assert_eq!(x.ring_device_doorbell(0, 1), Err("xhci: invalid slot id"));
        let logb = log.borrow();
        assert_eq!(reg_writes(&logb, DB), vec![0]);
        assert_eq!(reg_writes(&logb, DB + 8), vec![1]);
        assert_eq!(reg_writes(&logb, DB + 12), vec![3]);
    }
}

fn write_trbs(x: &mut Xhci<'_, MockRegs, MockDma>, ring: &EventRing, slot: usize, trb: Trb) {
    let words = trb.to_trb();
    let id = ring.buf.id;
    for (i, w) in words.iter().enumerate() {
        x.dma_mut().write32(id, slot * TRB_SIZE + i * 4, *w);
    }
}

#[test]
fn event_ring_cycle_wrap_erdp_and_sync_order() {
    let (log, regs, mut dma) = new_fixture();
    {
        let mut x = Xhci::new(&regs, &mut dma).with_poll_limit(2);
        let mut ev = x.alloc_event_ring(4).unwrap();
        let buf_phys = ev.buf.phys;
        let buf_id = ev.buf.id;
        assert_eq_bytes(&ev);

        let psc = |port: u8, cycle: bool| {
            Trb::PortStatusChangeEvent(PortStatusChangeEventTrb {
                port_id: port,
                flags: if cycle { TrbFlags::CYCLE } else { TrbFlags::NONE },
            })
        };
        // Producer (HC) writes a cycle-1 event into slot 0.
        write_trbs(&mut x, &ev, 0, psc(1, true));
        log.borrow_mut().clear();
        // Consume slot 0: sync_for_cpu -> DMA reads -> ERDP write (acquire order).
        let e0 = x.next_event(&mut ev).unwrap().unwrap();
        assert_eq!(e0, psc(1, true));
        assert_eq!((ev.dequeue, ev.cycle), (1, true));
        {
            let logb = log.borrow();
            let sync_pos = logb
                .iter()
                .position(|e| matches!(e, Ev::SyncCpu(p, l) if *p == buf_phys && *l == 64))
                .unwrap();
            let first_dma_read = logb.iter().position(|e| matches!(e, Ev::DmaRead(..))).unwrap();
            let last_dma_read = logb.iter().rposition(|e| matches!(e, Ev::DmaRead(..))).unwrap();
            let erdp_lo_pos = find_reg_write(&logb, RTS + 0x38).unwrap();
            let erdp_hi_pos = find_reg_write(&logb, RTS + 0x3C).unwrap();
            assert!(sync_pos < first_dma_read, "sync_for_cpu precedes reads");
            assert!(last_dma_read < erdp_lo_pos, "reads precede ERDP update");
            assert!(erdp_lo_pos < erdp_hi_pos);
            let expected = (buf_phys + 16) | ERDP_EHB;
            assert_eq!(reg_writes(&logb, RTS + 0x38), vec![expected as u32 as u64]);
            assert_eq!(reg_writes(&logb, RTS + 0x3C), vec![(expected >> 32)]);
        }
        // Read count: one sync and four dword reads per event.
        {
            let logb = log.borrow();
            let reads = logb.iter().filter(|e| matches!(e, Ev::DmaRead(..))).count();
            assert_eq!(reads, 4);
            let first_read = logb.iter().find_map(|e| match e {
                Ev::DmaRead(id, 0, 4, v) if *id == buf_id => Some(*v),
                _ => None,
            });
            assert_eq!(first_read, Some(0x0100_0000));
        }

        // Empty next slot (zeroed, cycle 0) does not match consumer cycle 1.
        log.borrow_mut().clear();
        assert_eq!(x.next_event(&mut ev), Ok(None));
        assert_eq!((ev.dequeue, ev.cycle), (1, true));
        assert!(reg_writes(&log.borrow(), RTS + 0x38).is_empty());

        // Producer fills slots 1..4; consuming them wraps to slot 0 and flips cycle.
        for slot in 1..4 {
            write_trbs(&mut x, &ev, slot, psc(slot as u8 + 1, true));
        }
        for slot in 1..4 {
            let e = x.next_event(&mut ev).unwrap().unwrap();
            assert_eq!(e, psc(slot as u8 + 1, true));
        }
        assert_eq!((ev.dequeue, ev.cycle), (0, false));
        let wrap_erdp = reg_writes(&log.borrow(), RTS + 0x38);
        let last = *wrap_erdp.last().unwrap();
        assert_eq!(last as u32 as u64, (buf_phys | ERDP_EHB) as u32 as u64);

        // Slot 0 now expects cycle 0.
        let te = Trb::TransferEvent(TransferEventTrb {
            trb_pointer: 0x9000_1010,
            length: 0x12,
            completion_code: COMPLETION_SHORT_PACKET,
            slot_id: 3,
            event_data: true,
            flags: TrbFlags::NONE,
        });
        write_trbs(&mut x, &ev, 0, te);
        let got = x.next_event(&mut ev).unwrap().unwrap();
        assert_eq!(got, te);
        assert_eq!((ev.dequeue, ev.cycle), (1, false));

        // wait_event: a stale cycle-1 event at slot 1 is invisible to cycle 0.
        write_trbs(&mut x, &ev, 1, psc(9, true));
        log.borrow_mut().clear();
        assert_eq!(x.wait_event(&mut ev), Err("xhci: event timeout"));
        let logb = log.borrow();
        assert_eq!(logb.iter().filter(|e| matches!(e, Ev::SyncCpu(..))).count(), 2);
        assert_eq!(logb.iter().filter(|e| matches!(e, Ev::DmaRead(..))).count(), 8);
    }
}

fn assert_eq_bytes(ev: &EventRing) {
    assert_eq!(ev.buf.len, 4 * TRB_SIZE);
    assert_eq!(ev.erst.len, ERST_ENTRY_SIZE);
    assert_eq!(ev.buf.phys % 64, 0);
    assert_eq!(ev.erst.phys % 64, 0);
}

// ---------------------------------------------------------------------------
// TRB layout
// ---------------------------------------------------------------------------

#[test]
fn trb_encoding_layout_all_types() {
    // Normal TRB.
    let normal = NormalTrb {
        buffer: 0x0000_0001_2345_6780,
        length: 0x100,
        td_size: 1,
        flags: TrbFlags::CYCLE | TrbFlags::IOC | TrbFlags::CH,
    };
    assert_eq!(normal.to_trb(), [0x2345_6780, 0x0000_0001, 0x0002_0100, 0x0000_0431]);
    assert_eq!(NormalTrb::from_trb(normal.to_trb()).unwrap(), normal);

    // SetupStage TRB: GET_DESCRIPTOR(Device), wLength 18, TRT=IN, IDT, cycle.
    let setup = SetupStageTrb {
        bm_request_type: 0x80,
        b_request: USB_REQ_GET_DESCRIPTOR,
        w_value: 0x0100,
        w_index: 0,
        w_length: 18,
        transfer_length: 8,
        trt: SetupDataStage::In,
        flags: TrbFlags::IDT | TrbFlags::CYCLE,
    };
    assert_eq!(setup.to_trb(), [0x0100_0680, 0x0012_0000, 8, 0x0003_0841]);
    assert_eq!(SetupStageTrb::from_trb(setup.to_trb()).unwrap(), setup);
    let mut setup_out = setup;
    setup_out.trt = SetupDataStage::Out;
    assert_eq!(setup_out.to_trb()[3] & (3 << 16), TRT_OUT << 16);
    let mut setup_nodata = setup;
    setup_nodata.trt = SetupDataStage::NoData;
    assert_eq!(setup_nodata.to_trb()[3] & (3 << 16), TRT_NO_DATA << 16);
    // TRT=1 is reserved.
    assert_eq!(SetupStageTrb::from_trb([0, 0, 8, 0x0001_0800]).err(), Some("xhci: invalid setup trt"));

    // DataStage TRB: IN direction bit 16, IOC, cycle.
    let data = DataStageTrb {
        buffer: 0x9000_1000,
        length: 18,
        td_size: 0,
        direction_in: true,
        flags: TrbFlags::CYCLE | TrbFlags::IOC,
    };
    assert_eq!(data.to_trb(), [0x9000_1000, 0, 18, 0x0001_0C21]);
    assert_eq!(DataStageTrb::from_trb(data.to_trb()).unwrap(), data);
    let mut data_out = data;
    data_out.direction_in = false;
    assert_eq!(data_out.to_trb()[3] & TRB_DIR_IN, 0);
    assert_eq!(DataStageTrb::from_trb(data_out.to_trb()).unwrap(), data_out);

    // StatusStage TRB: DIR bit 16, IOC, cycle.
    let status = StatusStageTrb { direction_in: true, flags: TrbFlags::CYCLE | TrbFlags::IOC };
    assert_eq!(status.to_trb(), [0, 0, 0, 0x0001_1021]);
    assert_eq!(StatusStageTrb::from_trb(status.to_trb()).unwrap(), status);
    let status_out = StatusStageTrb { direction_in: false, flags: TrbFlags::CYCLE | TrbFlags::IOC };
    assert_eq!(status_out.to_trb(), [0, 0, 0, 0x0000_1021]);

    // Link TRB: segment ptr, TC bit 1, CYCLE bit 0, type 6.
    let link = LinkTrb {
        segment: 0x9000_2000,
        toggle_cycle: true,
        flags: TrbFlags::CYCLE,
    };
    assert_eq!(link.to_trb(), [0x9000_2000, 0, 0, 0x0000_1803]);
    assert_eq!(LinkTrb::from_trb(link.to_trb()).unwrap(), link);
    let link_no_tc = LinkTrb { toggle_cycle: false, ..link };
    assert_eq!(link_no_tc.to_trb()[3], 0x0000_1801);

    // Command TRBs.
    let enable = EnableSlotCommandTrb { flags: TrbFlags::CYCLE };
    assert_eq!(enable.to_trb(), [0, 0, 0, 0x0000_2401]);
    assert_eq!(EnableSlotCommandTrb::from_trb(enable.to_trb()).unwrap(), enable);

    let addr = AddressDeviceCommandTrb {
        input_context: 0x0000_0001_0000_4000,
        bsr: true,
        flags: TrbFlags::CYCLE,
    };
    assert_eq!(addr.to_trb(), [0x0000_4000, 1, 0, 0x0000_2E01]);
    assert_eq!(AddressDeviceCommandTrb::from_trb(addr.to_trb()).unwrap(), addr);
    let addr_no_bsr = AddressDeviceCommandTrb { bsr: false, ..addr };
    assert_eq!(addr_no_bsr.to_trb()[3], 0x0000_2C01);

    let cfg = ConfigureEndpointCommandTrb {
        input_context: 0x2000,
        deconfigure: true,
        flags: TrbFlags::CYCLE,
    };
    assert_eq!(cfg.to_trb(), [0x2000, 0, 0, 0x0000_3201]);
    assert_eq!(ConfigureEndpointCommandTrb::from_trb(cfg.to_trb()).unwrap(), cfg);
    let cfg_add = ConfigureEndpointCommandTrb { deconfigure: false, ..cfg };
    assert_eq!(cfg_add.to_trb()[3], 0x0000_3001);

    let eval = EvaluateContextCommandTrb {
        input_context: 0x4000,
        flags: TrbFlags::CYCLE,
    };
    assert_eq!(eval.to_trb(), [0x4000, 0, 0, 0x0000_3401]);
    assert_eq!(EvaluateContextCommandTrb::from_trb(eval.to_trb()).unwrap(), eval);

    let noop = NoOpCommandTrb { flags: TrbFlags::CYCLE };
    assert_eq!(noop.to_trb(), [0, 0, 0, 0x0000_5C01]);
    assert_eq!(NoOpCommandTrb::from_trb(noop.to_trb()).unwrap(), noop);

    // Event TRBs.
    let te = TransferEventTrb {
        trb_pointer: 0x9000_1010,
        length: 0x12,
        completion_code: COMPLETION_SHORT_PACKET,
        slot_id: 3,
        event_data: true,
        flags: TrbFlags::CYCLE,
    };
    assert_eq!(te.to_trb(), [0x9000_1010, 0, 0x0D00_0012, 0x0300_8005]);
    assert_eq!(TransferEventTrb::from_trb(te.to_trb()).unwrap(), te);
    let te_no_ed = TransferEventTrb { event_data: false, ..te };
    assert_eq!(te_no_ed.to_trb()[3] & TRB_ISP, 0);

    let cce = CommandCompletionEventTrb {
        command_trb_pointer: 0x9000_2000,
        completion_code: COMPLETION_SUCCESS,
        slot_id: 2,
        flags: TrbFlags::CYCLE,
    };
    assert_eq!(cce.to_trb(), [0x9000_2000, 0, 0x0100_0000, 0x0200_8401]);
    assert_eq!(CommandCompletionEventTrb::from_trb(cce.to_trb()).unwrap(), cce);

    let psc = PortStatusChangeEventTrb { port_id: 2, flags: TrbFlags::CYCLE };
    assert_eq!(psc.to_trb(), [0x0200_0000, 0, 0, 0x0000_8801]);
    assert_eq!(PortStatusChangeEventTrb::from_trb(psc.to_trb()).unwrap(), psc);

    // Type dispatch, bytes round trip and unknown/invalid inputs.
    let trb = Trb::SetupStage(setup);
    assert_eq!(trb.trb_type(), TRB_TYPE_SETUP_STAGE);
    let bytes = trb.to_bytes();
    assert_eq!(&bytes[0..4], &0x0100_0680u32.to_le_bytes());
    assert_eq!(&bytes[12..16], &0x0003_0841u32.to_le_bytes());
    assert_eq!(Trb::from_bytes(&bytes).unwrap(), trb);
    assert_eq!(NormalTrb::from_bytes(&normal.to_bytes()).unwrap(), normal);
    assert_eq!(
        Trb::from_trb([0, 0, 0, 0]).unwrap(),
        Trb::Unknown { trb_type: 0, dwords: [0, 0, 0, 0] }
    );
    assert_eq!(Trb::from_bytes(&[0u8; 15]).err(), Some("xhci: short trb"));
    assert_eq!(NormalTrb::from_trb(Trb::NoOpCommand(noop).to_trb()).err(), Some("xhci: unexpected trb type"));
    let unknown = Trb::from_trb([1, 2, 3, (37 << 10) | 1]).unwrap();
    assert_eq!(unknown, Trb::Unknown { trb_type: 37, dwords: [1, 2, 3, (37 << 10) | 1] });
    assert_eq!(unknown.trb_type(), 37);
    assert_eq!(unknown.to_trb(), [1, 2, 3, (37 << 10) | 1]);
}

#[test]
fn control_transfer_trb_sequence_with_ring_wrap() {
    let (log, regs, mut dma) = new_fixture();
    {
        let mut x = Xhci::new(&regs, &mut dma);
        let mut ring = x.alloc_trb_ring(4).unwrap(); // 3 usable slots + link
        let id = ring.buf.id;
        let phys = ring.buf.phys;

        let setup = SetupStageTrb::control(0x0100, 0, 18, SetupDataStage::In);
        let data = DataStageTrb {
            buffer: 0x9000_1000,
            length: 18,
            td_size: 0,
            direction_in: true,
            flags: TrbFlags::IOC,
        };
        let status = StatusStageTrb { direction_in: false, flags: TrbFlags::IOC };

        // Transfer 1: setup, data, status -> fills slots 0, 1, 2 and wraps.
        log.borrow_mut().clear();
        x.submit_control_transfer(&mut ring, &setup, Some(&data), &status, 1, 1).unwrap();
        assert_eq!((ring.enqueue, ring.cycle), (0, false));
        {
            let logb = log.borrow();
            // Setup at slot 0: GET_DESCRIPTOR, IDT, TRT=IN, cycle 1.
            assert_eq!(dma_writes(&logb, id, 0, 4), vec![0x0100_0680]);
            assert_eq!(dma_writes(&logb, id, 4, 4), vec![0x0012_0000]);
            assert_eq!(dma_writes(&logb, id, 8, 4), vec![8]);
            assert_eq!(dma_writes(&logb, id, 12, 4), vec![0x0003_0841]);
            // Data at slot 1: buffer, len 18, DIR_IN | IOC | cycle.
            assert_eq!(dma_writes(&logb, id, 16, 4), vec![0x9000_1000]);
            assert_eq!(dma_writes(&logb, id, 24, 4), vec![18]);
            assert_eq!(dma_writes(&logb, id, 28, 4), vec![0x0001_0C21]);
            // Status at slot 2: DIR=OUT (0), IOC | cycle, type 4.
            assert_eq!(dma_writes(&logb, id, 32 + 12, 4), vec![0x0000_1021]);
            // Link TRB at slot 3: TC, cycle 1, points to ring base.
            assert_eq!(dma_writes(&logb, id, 48, 4), vec![phys as u32 as u64]);
            assert_eq!(dma_writes(&logb, id, 48 + 12, 4), vec![0x1803]);
            // Single release-fenced sync then device doorbell for slot 1.
            let sync_pos = logb
                .iter()
                .position(|e| matches!(e, Ev::SyncDev(p, l) if *p == phys && *l == 64))
                .unwrap();
            let doorbell_pos = logb
                .iter()
                .position(|e| matches!(e, Ev::RegWrite(_, o, v) if *o == DB + 8 && *v == 1))
                .unwrap();
            let last_dma = logb.iter().rposition(|e| matches!(e, Ev::DmaWrite(..))).unwrap();
            assert!(last_dma < sync_pos && sync_pos < doorbell_pos);
            assert_eq!(logb.iter().filter(|e| matches!(e, Ev::SyncDev(..))).count(), 1);
            assert_eq!(logb.iter().filter(|e| matches!(e, Ev::RegWrite(..))).count(), 1);
        }

        // Transfer 2: no data stage -> 2 TRBs at slots 0, 1 with cycle 0.
        let setup2 = SetupStageTrb::control(0x0200, 0, 0, SetupDataStage::NoData);
        let status2 = StatusStageTrb { direction_in: true, flags: TrbFlags::IOC };
        log.borrow_mut().clear();
        x.submit_control_transfer(&mut ring, &setup2, None, &status2, 2, 1).unwrap();
        assert_eq!((ring.enqueue, ring.cycle), (2, false));
        {
            let logb = log.borrow();
            assert_eq!(dma_writes(&logb, id, 12, 4), vec![0x0000_0840]); // TRT=no data, cycle 0
            assert_eq!(dma_writes(&logb, id, 16 + 12, 4), vec![0x0001_1020]);
            assert_eq!(reg_writes(&logb, DB + 12), vec![1]); // slot 2 doorbell
        }

        // Transfer 3: wraps mid-transfer: setup at slot 2 (cycle 0), then
        // link TRB rewritten with cycle 0, data at slot 0 (cycle 1), status
        // at slot 1 (cycle 1).
        log.borrow_mut().clear();
        x.submit_control_transfer(&mut ring, &setup, Some(&data), &status, 1, 2).unwrap();
        assert_eq!((ring.enqueue, ring.cycle), (2, true));
        {
            let logb = log.borrow();
            assert_eq!(dma_writes(&logb, id, 32 + 12, 4), vec![0x0003_0840]); // cycle 0
            assert_eq!(dma_writes(&logb, id, 48 + 12, 4), vec![0x1802]); // cycle-0 link
            assert_eq!(dma_writes(&logb, id, 12, 4), vec![0x0001_0C21]); // data, cycle 1
            assert_eq!(dma_writes(&logb, id, 16 + 12, 4), vec![0x0000_1021]); // cycle 1
            // Ordering across the wrap: slot2 setup, link, slot0 data, slot1 status,
            // then sync and doorbell target 2.
            let order: Vec<usize> = logb
                .iter()
                .filter_map(|e| match e {
                    Ev::DmaWrite(_, o, 4, _) if o % 16 == 12 => Some(*o / 16),
                    _ => None,
                })
                .collect();
            assert_eq!(order, vec![2, 3, 0, 1]);
            let sync_pos = logb.iter().rposition(|e| matches!(e, Ev::SyncDev(..))).unwrap();
            let doorbell_pos = logb
                .iter()
                .rposition(|e| matches!(e, Ev::RegWrite(_, o, v) if *o == DB + 8 && *v == 2))
                .unwrap();
            assert!(sync_pos < doorbell_pos);
        }

        // submit_transfer batches Normal TRBs with forced cycle bits.
        let normal = Trb::Normal(normal_default(0xA000_0000, 64));
        log.borrow_mut().clear();
        x.submit_transfer(&mut ring, &[normal], 1, 3).unwrap();
        assert_eq!((ring.enqueue, ring.cycle), (0, false));
        {
            let logb = log.borrow();
            // slot 2 was next; pushing it wraps the ring: link cycle 1, then enqueue 0 cycle 0.
            assert_eq!(dma_writes(&logb, id, 32 + 12, 4), vec![0x0000_0421]);
            assert_eq!(dma_writes(&logb, id, 48 + 12, 4), vec![0x1803]);
            assert_eq!(reg_writes(&logb, DB + 8), vec![3]);
        }
        assert_eq!(x.submit_transfer(&mut ring, &[], 1, 1), Err("xhci: empty transfer"));
        assert_eq!(x.submit_transfer(&mut ring, &[normal], 0, 1), Err("xhci: invalid slot id"));
    }
}

fn normal_default(buffer: u64, length: u32) -> NormalTrb {
    NormalTrb { buffer, length, td_size: 0, flags: TrbFlags::IOC }
}

// ---------------------------------------------------------------------------
// Root-hub ports
// ---------------------------------------------------------------------------

#[test]
fn portsc_reset_preserves_rws_and_masks_w1c_and_ro_bits() {
    let (log, regs, mut dma) = new_fixture();
    let off = portsc_off(1);
    let initial = PORTSC_CCS
        | PORTSC_PED
        | PORTSC_OCA
        | (4 << PORTSC_SPEED_SHIFT)
        | PORTSC_PP
        | (2 << PORTSC_PIC_SHIFT)
        | PORTSC_CSC
        | PORTSC_PEC
        | PORTSC_CAS
        | PORTSC_WCE
        | PORTSC_WDE
        | PORTSC_WOE
        | PORTSC_WAKE;
    regs.set32(off, initial);
    // Hardware: PR self-clears, PED asserts, PRC sets.
    regs.add_hook(move |h_off, val, words| {
        if h_off == off && val & PORTSC_PR != 0 {
            let entry = words.entry(off).or_insert(0);
            *entry &= !PORTSC_PR;
            *entry |= PORTSC_PED | PORTSC_PRC;
        }
    });
    let status = {
        let x = Xhci::new(&regs, &mut dma).with_poll_limit(4);
        x.reset_port(1).unwrap()
    };
    assert_eq!(status & PORTSC_PED, PORTSC_PED);
    assert_eq!(status & PORTSC_PRC, PORTSC_PRC);
    assert_eq!(status & PORTSC_PR, 0);

    let logb = log.borrow();
    let writes = reg_writes(&logb, off);
    assert_eq!(writes.len(), 2, "one reset write + one PRC W1C write");
    let reset_w = writes[0] as u32;
    assert_ne!(reset_w & PORTSC_PR, 0, "PR asserted");
    assert_ne!(reset_w & PORTSC_PP, 0, "PP preserved");
    assert_ne!(reset_w & PORTSC_WCE, 0);
    assert_ne!(reset_w & PORTSC_WDE, 0);
    assert_ne!(reset_w & PORTSC_WOE, 0);
    assert_ne!(reset_w & PORTSC_WAKE, 0);
    assert_ne!(reset_w & PORTSC_PIC_MASK, 0);
    // W1C status bits read as 1 must not be written back as 1.
    assert_eq!(reset_w & PORTSC_CSC, 0);
    assert_eq!(reset_w & PORTSC_PEC, 0);
    assert_eq!(reset_w & PORTSC_PRC, 0);
    // PED is RW1C (write-1 disables) and must not be echoed back.
    assert_eq!(reset_w & PORTSC_PED, 0);
    // Read-only bits are not written back.
    assert_eq!(reset_w & PORTSC_RO_MASK, 0);

    // Final write clears PRC via W1C only (no other W1C/RO/trigger bits).
    let clear_w = writes[1] as u32;
    assert_ne!(clear_w & PORTSC_PRC, 0);
    assert_eq!(clear_w & PORTSC_W1C_MASK & !PORTSC_PRC, 0);
    assert_eq!(clear_w & PORTSC_RO_MASK, 0);
    assert_eq!(clear_w & PORTSC_PR, 0);
    assert_ne!(clear_w & PORTSC_PP, 0);
    // Memory ends with PED set and PR/PRC cleared.
    let final_portsc = regs.get32(off);
    assert_ne!(final_portsc & PORTSC_PED, 0);
    assert_eq!(final_portsc & PORTSC_PRC, 0);
    assert_ne!(final_portsc & PORTSC_CSC, 0, "CSC untouched by reset");
}

#[test]
fn port_reset_timeout_disconnected_and_failed() {
    // Timeout: PR never clears.
    let (log, regs, mut dma) = new_fixture();
    let off = portsc_off(1);
    regs.set32(off, PORTSC_CCS | PORTSC_PP);
    {
        let x = Xhci::new(&regs, &mut dma).with_poll_limit(3);
        assert_eq!(x.reset_port(1), Err("xhci: port reset timeout"));
        assert_eq!(x.portsc_off(0), Err("xhci: invalid port"));
        assert_eq!(x.portsc_off(MAX_PORTS + 1), Err("xhci: invalid port"));
        assert_eq!(x.read_portsc(0), Err("xhci: invalid port"));
    }
    {
        let logb = log.borrow();
        assert_eq!(reg_writes(&logb, off).len(), 1);
        // 1 initial CCS check read + 3 PR polls.
        assert_eq!(reg_reads(&logb, off).len(), 4);
    }

    // Not connected: error before any write.
    let (log2, regs2, mut dma2) = new_fixture();
    let off2 = portsc_off(2);
    regs2.set32(off2, PORTSC_PP);
    {
        let x = Xhci::new(&regs2, &mut dma2).with_poll_limit(3);
        assert_eq!(x.reset_port(2), Err("xhci: port not connected"));
    }
    assert!(reg_writes(&log2.borrow(), off2).is_empty());

    // PR clears with PRC set but PED never asserts -> error, PRC cleared.
    let (log3, regs3, mut dma3) = new_fixture();
    let off3 = portsc_off(1);
    regs3.set32(off3, PORTSC_CCS | PORTSC_PP);
    regs3.add_hook(move |h_off, val, words| {
        if h_off == off3 && val & PORTSC_PR != 0 {
            let entry = words.entry(off3).or_insert(0);
            *entry &= !PORTSC_PR;
            *entry |= PORTSC_PRC;
        }
    });
    {
        let x = Xhci::new(&regs3, &mut dma3).with_poll_limit(3);
        assert_eq!(x.reset_port(1), Err("xhci: port reset failed"));
    }
    let log3 = log3.borrow();
    let writes = reg_writes(&log3, off3);
    assert_eq!(writes.len(), 2);
    assert_ne!(writes[1] as u32 & PORTSC_PRC, 0);
    assert_eq!(writes[1] as u32 & PORTSC_PED, 0);
}

#[test]
fn port_helpers_w1c_power_disable_link_state_and_decode() {
    let (log, regs, mut dma) = new_fixture();
    let off = portsc_off(1);
    let initial = PORTSC_CCS | PORTSC_PED | PORTSC_PP | PORTSC_CSC | PORTSC_PRC | (4 << PORTSC_SPEED_SHIFT);
    regs.set32(off, initial);
    {
        let x = Xhci::new(&regs, &mut dma);

        // Pure next-value helper: never carries W1C/RO bits, preserves RWS.
        let cur = initial | PORTSC_PR | PORTSC_OCA | (3 << PORTSC_PLS_SHIFT);
        assert_eq!(portsc_next_value(cur, PORTSC_PP, 0), PORTSC_PP | (3 << PORTSC_PLS_SHIFT));
        assert_eq!(portsc_next_value(cur, 0, PORTSC_PP | PORTSC_CSC), PORTSC_CSC | (3 << PORTSC_PLS_SHIFT));
        assert_eq!(
            portsc_next_value(cur, PORTSC_PR | PORTSC_CSC, 0),
            PORTSC_PP | PORTSC_PR | (3 << PORTSC_PLS_SHIFT)
        );
        assert_eq!(
            portsc_next_value(cur, 0, PORTSC_PED),
            PORTSC_PP | PORTSC_PED | (3 << PORTSC_PLS_SHIFT)
        );

        // power off clears PP without echoing W1C bits or PED.
        let w = x.port_power(1, false).unwrap();
        assert_eq!(w, 0);
        // power on sets PP.
        let w = x.port_power(1, true).unwrap();
        assert_eq!(w, PORTSC_PP);
        // disable writes 1 to PED (W1C), preserves PP, drops CSC/PRC.
        let w = x.port_disable(1).unwrap();
        assert_eq!(w, PORTSC_PP | PORTSC_PED);
        assert_eq!(w & PORTSC_CSC, 0);
        // clear change bits writes only the requested W1C bits + preserved state.
        regs.set32(off, initial);
        let w = x.clear_port_change_bits(1, PORTSC_CSC | PORTSC_PRC | PORTSC_PED).unwrap();
        assert_eq!(w, PORTSC_PP | PORTSC_CSC | PORTSC_PRC);
        // link state write strobes LWS with the PLS field and clears old PLS.
        regs.set32(off, initial | (3 << PORTSC_PLS_SHIFT));
        let w = x.set_port_link_state(1, PortLinkState::Disabled).unwrap();
        assert_eq!(w, PORTSC_PP | ((PortLinkState::Disabled.code() as u32) << PORTSC_PLS_SHIFT) | PORTSC_LWS);
        assert_eq!(
            w & PORTSC_PLS_MASK,
            (PortLinkState::Disabled.code() as u32) << PORTSC_PLS_SHIFT
        );

        // Decoders.
        let sc = |code: u32| (code << PORTSC_SPEED_SHIFT) | PORTSC_CCS | PORTSC_PED | PORTSC_CSC;
        assert_eq!(PortSpeed::from_portsc(sc(0)), PortSpeed::Undefined);
        assert_eq!(PortSpeed::from_portsc(sc(1)), PortSpeed::Full);
        assert_eq!(PortSpeed::from_portsc(sc(2)), PortSpeed::Low);
        assert_eq!(PortSpeed::from_portsc(sc(3)), PortSpeed::High);
        assert_eq!(PortSpeed::from_portsc(sc(4)), PortSpeed::Super);
        assert_eq!(PortSpeed::from_portsc(sc(5)), PortSpeed::SuperPlus);
        assert_eq!(PortSpeed::from_portsc(sc(6)), PortSpeed::Undefined);
        assert_eq!(PortSpeed::Super.mbps(), 5000);
        assert_eq!(PortSpeed::SuperPlus.mbps(), 10000);
        assert_eq!(PortSpeed::High.code(), 3);
        assert!(port_connected(sc(4)));
        assert!(port_enabled(sc(4)));
        assert_eq!(port_change_bits(sc(4)), PORTSC_CSC);

        let states = [
            PortLinkState::U0,
            PortLinkState::U1,
            PortLinkState::U2,
            PortLinkState::U3,
            PortLinkState::Disabled,
            PortLinkState::RxDetect,
            PortLinkState::Inactive,
            PortLinkState::Polling,
            PortLinkState::Recovery,
            PortLinkState::HotReset,
            PortLinkState::Compliance,
            PortLinkState::TestMode,
        ];
        for (code, state) in states.iter().enumerate() {
            let ps = (code as u32) << PORTSC_PLS_SHIFT;
            assert_eq!(PortLinkState::from_portsc(ps), *state);
            assert_eq!(state.code() as usize, code);
        }
        assert_eq!(PortLinkState::from_portsc(15 << PORTSC_PLS_SHIFT), PortLinkState::Resume);
        assert_eq!(PortLinkState::Resume.code(), 15);
        assert_eq!(PortLinkState::from_portsc(12 << PORTSC_PLS_SHIFT), PortLinkState::Unknown(12));
        assert_eq!(PortLinkState::Unknown(14).code(), 14);
    }
    let logb = log.borrow();
    assert!(!reg_writes(&logb, off).is_empty());
}

#[test]
fn port_enable_powers_then_resets_and_reports_errors() {
    let (log, regs, mut dma) = new_fixture();
    let off = portsc_off(1);
    // Connected but unpowered, unenabled.
    regs.set32(off, PORTSC_CCS | PORTSC_CSC);
    regs.add_hook(move |h_off, val, words| {
        if h_off == off && val & PORTSC_PR != 0 {
            let entry = words.entry(off).or_insert(0);
            *entry &= !PORTSC_PR;
            *entry |= PORTSC_PED | PORTSC_PRC;
        }
    });
    {
        let x = Xhci::new(&regs, &mut dma).with_poll_limit(2);
        let status = x.port_enable(1).unwrap();
        assert_ne!(status & PORTSC_PED, 0);
        let status2 = x.port_enable(1).unwrap();
        assert_ne!(status2 & PORTSC_PED, 0);
    }
    {
        let logb = log.borrow();
        let writes = reg_writes(&logb, off);
        // write 0: power on (PP, no CSC); write 1: PR set; write 2: PRC clear.
        assert_eq!(writes[0] as u32, PORTSC_PP);
        assert_ne!(writes[1] as u32 & PORTSC_PR, 0);
        assert_ne!(writes[2] as u32 & PORTSC_PRC, 0);
        assert_eq!(writes[2] as u32 & PORTSC_CSC, 0);
    }

    // Unconnected port cannot be enabled.
    regs.set32(off, PORTSC_PP);
    let x = Xhci::new(&regs, &mut dma);
    assert_eq!(x.port_enable(2), Err("xhci: port not connected"));
}


// ---------------------------------------------------------------------------
// HID boot protocol
// ---------------------------------------------------------------------------

#[test]
fn hid_keyboard_report_decoding_and_transitions() {
    let mut kb = BootKeyboard::new();
    let d1 = kb.update(&[0x02, 0, 0x04, 0x05, 0, 0, 0, 0]).unwrap();
    assert_eq!(d1.modifiers, 0x02);
    assert_eq!(d1.modifier_pressed, 0x02);
    assert_eq!(d1.modifier_released, 0);
    assert_eq!(d1.currently_pressed.as_slice(), &[0x04, 0x05]);
    assert_eq!(d1.pressed.as_slice(), &[0x04, 0x05]);
    assert_eq!(d1.released.as_slice(), &[] as &[u8]);
    assert!(!d1.rollover);
    assert_eq!(d1.pressed.len(), 2);
    assert!(!d1.pressed.is_empty());
    assert!(d1.pressed.contains(0x05));
    assert!(!d1.pressed.contains(0x06));
    assert_eq!(d1.report.reserved, 0);
    assert!(d1.report.is_modifier_pressed(1));
    assert!(!d1.report.is_modifier_pressed(8));
    assert!(d1.report.is_pressed(0x04));
    assert!(!d1.report.is_pressed(0x06));
    assert!(!d1.report.is_pressed(0));
    assert!(!d1.report.rollover());

    let d2 = kb.update(&[0x01, 0, 0x05, 0x06, 0x06, 0, 0, 0]).unwrap();
    assert_eq!(d2.modifiers, 0x01);
    assert_eq!(d2.modifier_pressed, 0x01);
    assert_eq!(d2.modifier_released, 0x02);
    assert_eq!(d2.currently_pressed.as_slice(), &[0x05, 0x06]);
    assert_eq!(d2.pressed.as_slice(), &[0x06]);
    assert_eq!(d2.released.as_slice(), &[0x04]);
    assert_eq!(kb.previous().keys, [0x05, 0x06, 0x06, 0, 0, 0]);

    let d3 = kb.update(&[0x01, 0, 0x05, 0x06, 0x06, 0, 0, 0]).unwrap();
    assert!(d3.pressed.is_empty());
    assert!(d3.released.is_empty());
    assert_eq!(d3.modifier_pressed, 0);
    assert_eq!(d3.modifier_released, 0);

    // ErrorRollOver: flag set, no transitions, previous valid report kept.
    let d4 = kb.update(&[0x01, 0, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01]).unwrap();
    assert!(d4.rollover);
    assert!(d4.currently_pressed.is_empty());
    assert!(d4.pressed.is_empty());
    assert!(d4.released.is_empty());
    assert_eq!(d4.modifier_pressed, 0);
    assert_eq!(d4.modifier_released, 0);
    assert_eq!(d4.modifiers, 0x01);
    assert_eq!(kb.previous().keys, [0x05, 0x06, 0x06, 0, 0, 0]);

    let d5 = kb.update(&[0x00, 0, 0x05, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(d5.pressed.as_slice(), &[] as &[u8]);
    assert_eq!(d5.released.as_slice(), &[0x06]);
    assert_eq!(d5.modifier_released, 0x01);

    // Short buffer: error, state unchanged.
    assert_eq!(kb.update(&[0; 7]), Err("hid: short keyboard report"));
    assert_eq!(kb.previous().keys, [0x05, 0, 0, 0, 0, 0]);
    assert_eq!(KeyboardReport::parse(&[0; 7]), Err("hid: short keyboard report"));

    kb.reset();
    assert_eq!(kb.previous(), KeyboardReport::default());
}

#[test]
fn hid_mouse_report_decoding() {
    let m = MouseReport::parse(&[0x05, 0xFB, 0x07, 0xFD]).unwrap();
    assert_eq!(m.buttons, 0x05);
    assert_eq!(m.dx, -5);
    assert_eq!(m.dy, 7);
    assert_eq!(m.wheel, -3);
    assert!(m.left());
    assert!(!m.right());
    assert!(m.middle());

    let m3 = MouseReport::parse(&[0x02, 0x80, 0x7F]).unwrap();
    assert_eq!(m3.dx, -128);
    assert_eq!(m3.dy, 127);
    assert_eq!(m3.wheel, 0);
    assert!(!m3.left());
    assert!(m3.right());
    assert!(!m3.middle());

    let m8 = MouseReport::parse(&[0x01, 0x00, 0xFF, 0x7F, 0xAA, 0xBB, 0xCC, 0xDD]).unwrap();
    assert_eq!((m8.dx, m8.dy, m8.wheel), (0, -1, 127));
    assert!(m8.left());

    assert_eq!(MouseReport::parse(&[0; 2]), Err("hid: short mouse report"));
    assert_eq!(MouseReport::parse(&[]), Err("hid: short mouse report"));
}

// ---------------------------------------------------------------------------
// USB descriptors
// ---------------------------------------------------------------------------

#[test]
fn usb_descriptor_parsers_roundtrip_and_errors() {
    let dev = DeviceDescriptor {
        b_length: 18,
        b_descriptor_type: USB_DESC_DEVICE,
        bcd_usb: 0x0200,
        b_device_class: 0x00,
        b_device_subclass: 0,
        b_device_protocol: 0,
        b_max_packet_size0: 64,
        id_vendor: 0x1D6B,
        id_product: 0x0002,
        bcd_device: 0x0100,
        i_manufacturer: 1,
        i_product: 2,
        i_serial_number: 3,
        b_num_configurations: 1,
    };
    let bytes = dev.to_bytes();
    assert_eq!(&bytes[0..4], &[18, 1, 0x00, 0x02]);
    assert_eq!(&bytes[8..12], &[0x6B, 0x1D, 0x02, 0x00]);
    assert_eq!(DeviceDescriptor::parse(&bytes).unwrap(), dev);
    assert_eq!(DeviceDescriptor::parse(&bytes[..17]), Err("usb: short device descriptor"));
    let mut wrong = bytes;
    wrong[1] = USB_DESC_CONFIGURATION;
    assert_eq!(DeviceDescriptor::parse(&wrong), Err("usb: wrong device descriptor type"));
    let mut bad_len = bytes;
    bad_len[0] = 16;
    assert_eq!(DeviceDescriptor::parse(&bad_len), Err("usb: invalid device descriptor length"));

    let cfg = ConfigDescriptor {
        b_length: 9,
        b_descriptor_type: USB_DESC_CONFIGURATION,
        w_total_length: 37,
        b_num_interfaces: 1,
        b_configuration_value: 1,
        i_configuration: 0,
        bm_attributes: 0x80,
        b_max_power: 50,
    };
    let cb = cfg.to_bytes();
    assert_eq!(&cb[2..4], &[37, 0]);
    assert_eq!(&cb[4..9], &[1, 1, 0, 0x80, 50]);
    assert_eq!(ConfigDescriptor::parse(&cb).unwrap(), cfg);
    assert_eq!(ConfigDescriptor::parse(&cb[..8]), Err("usb: short configuration descriptor"));
    let mut wrong = cb;
    wrong[1] = USB_DESC_INTERFACE;
    assert_eq!(ConfigDescriptor::parse(&wrong), Err("usb: wrong configuration descriptor type"));
    let mut bad_len = cb;
    bad_len[0] = 8;
    assert_eq!(ConfigDescriptor::parse(&bad_len), Err("usb: invalid configuration descriptor length"));

    let intf = InterfaceDescriptor {
        b_length: 9,
        b_descriptor_type: USB_DESC_INTERFACE,
        b_interface_number: 1,
        b_alternate_setting: 0,
        b_num_endpoints: 2,
        b_interface_class: 0x03,
        b_interface_subclass: 0x01,
        b_interface_protocol: 0x01,
        i_interface: 4,
    };
    let ib = intf.to_bytes();
    assert_eq!(&ib[0..9], &[9, 4, 1, 0, 2, 3, 1, 1, 4]);
    assert_eq!(InterfaceDescriptor::parse(&ib).unwrap(), intf);
    assert_eq!(InterfaceDescriptor::parse(&ib[..8]), Err("usb: short interface descriptor"));
    let mut wrong = ib;
    wrong[1] = USB_DESC_ENDPOINT;
    assert_eq!(InterfaceDescriptor::parse(&wrong), Err("usb: wrong interface descriptor type"));
    let mut bad_len = ib;
    bad_len[0] = 8;
    assert_eq!(InterfaceDescriptor::parse(&bad_len), Err("usb: invalid interface descriptor length"));

    let ep_in = EndpointDescriptor {
        b_length: 7,
        b_descriptor_type: USB_DESC_ENDPOINT,
        b_endpoint_address: 0x81,
        bm_attributes: 0x02,
        w_max_packet_size: 512,
        b_interval: 0,
    };
    let eb = ep_in.to_bytes();
    assert_eq!(&eb, &[7, 5, 0x81, 0x02, 0x00, 0x02, 0]);
    assert_eq_endpoint_in(&ep_in);
    assert_eq!(EndpointDescriptor::parse(&eb).unwrap(), ep_in);
    assert_eq!(EndpointDescriptor::parse(&eb[..6]), Err("usb: short endpoint descriptor"));
    let mut wrong = eb;
    wrong[1] = USB_DESC_DEVICE;
    assert_eq!(EndpointDescriptor::parse(&wrong), Err("usb: wrong endpoint descriptor type"));
    let mut bad_len = eb;
    bad_len[0] = 6;
    assert_eq!(EndpointDescriptor::parse(&bad_len), Err("usb: invalid endpoint descriptor length"));

    let ep_out = EndpointDescriptor {
        b_length: 7,
        b_descriptor_type: USB_DESC_ENDPOINT,
        b_endpoint_address: 0x02,
        bm_attributes: 0x03,
        w_max_packet_size: 0x0840,
        b_interval: 10,
    };
    assert!(!ep_out.direction_in());
    assert_eq!(ep_out.endpoint_number(), 2);
    assert_eq!(ep_out.transfer_type(), EndpointTransferType::Interrupt);
    assert_eq!(ep_out.max_packet_size(), 64);
    assert_eq!(ep_out.transactions_per_microframe(), 1);
    assert_eq!(EndpointDescriptor::parse(&ep_out.to_bytes()).unwrap(), ep_out);

    let mut iso = ep_out;
    iso.bm_attributes = 0x01;
    assert_eq!(iso.transfer_type(), EndpointTransferType::Isochronous);
    let mut ctrl = ep_out;
    ctrl.bm_attributes = 0x00;
    assert_eq!(ctrl.transfer_type(), EndpointTransferType::Control);
}

fn assert_eq_endpoint_in(ep: &EndpointDescriptor) {
    assert!(ep.direction_in());
    assert_eq!(ep.endpoint_number(), 1);
    assert_eq!(ep.transfer_type(), EndpointTransferType::Bulk);
    assert_eq!(ep.max_packet_size(), 512);
    assert_eq!(ep.transactions_per_microframe(), 0);
}

#[test]
fn usb_descriptor_walker_blob_and_malformed_inputs() {
    let cfg = ConfigDescriptor {
        b_length: 9,
        b_descriptor_type: USB_DESC_CONFIGURATION,
        w_total_length: 37,
        b_num_interfaces: 1,
        b_configuration_value: 1,
        i_configuration: 0,
        bm_attributes: 0x80,
        b_max_power: 50,
    };
    let intf = InterfaceDescriptor {
        b_length: 9,
        b_descriptor_type: USB_DESC_INTERFACE,
        b_interface_number: 0,
        b_alternate_setting: 0,
        b_num_endpoints: 2,
        b_interface_class: 0x03,
        b_interface_subclass: 0x01,
        b_interface_protocol: 0x01,
        i_interface: 0,
    };
    let ep_in = EndpointDescriptor {
        b_length: 7,
        b_descriptor_type: USB_DESC_ENDPOINT,
        b_endpoint_address: 0x81,
        bm_attributes: 0x02,
        w_max_packet_size: 512,
        b_interval: 0,
    };
    let ep_out = EndpointDescriptor {
        b_length: 7,
        b_descriptor_type: USB_DESC_ENDPOINT,
        b_endpoint_address: 0x02,
        bm_attributes: 0x03,
        w_max_packet_size: 64,
        b_interval: 10,
    };
    let other = [5u8, USB_DESC_CS_INTERFACE, 0x00, 0x01, 0x02];
    let mut blob = Vec::new();
    blob.extend_from_slice(&cfg.to_bytes());
    blob.extend_from_slice(&intf.to_bytes());
    blob.extend_from_slice(&ep_in.to_bytes());
    blob.extend_from_slice(&ep_out.to_bytes());
    blob.extend_from_slice(&other);
    assert_eq!(blob.len(), usize::from(cfg.w_total_length));

    let found: Vec<Descriptor<'_>> = walk_descriptors(&blob)
        .map(|item| item.unwrap())
        .collect();
    assert_eq!(found.len(), 5);
    assert_eq!(found[0], Descriptor::Configuration(cfg));
    assert_eq!(found[1], Descriptor::Interface(intf));
    assert_eq!(found[2], Descriptor::Endpoint(ep_in));
    assert_eq!(found[3], Descriptor::Endpoint(ep_out));
    assert_eq!(found[4], Descriptor::Other { descriptor_type: USB_DESC_CS_INTERFACE, bytes: &other });

    // Empty slice yields no descriptors.
    assert_eq!(walk_descriptors(&[]).count(), 0);

    let mut bad_len = walk_descriptors(&[0x01, 0x00]);
    assert_eq!(bad_len.next(), Some(Err("usb: invalid descriptor length")));
    assert_eq!(bad_len.next(), None);
    let mut too_long = walk_descriptors(&[0x09, 0x02, 0x00]);
    assert_eq!(too_long.next(), Some(Err("usb: descriptor exceeds buffer")));
    assert_eq!(too_long.next(), None);
    let mut trunc = walk_descriptors(&[0x00]);
    assert_eq!(trunc.next(), Some(Err("usb: truncated descriptor header")));
    assert_eq!(trunc.next(), None);
    let mut short_dev = walk_descriptors(&[0x03, 0x01, 0x00]);
    assert_eq!(short_dev.next(), Some(Err("usb: short device descriptor")));
    assert_eq!(short_dev.next(), None);

    // Valid descriptors followed by a trailing half header.
    let mut tail = blob.clone();
    tail.push(0xFF);
    let mut it = walk_descriptors(&tail);
    for _ in 0..5 {
        assert!(it.next().unwrap().is_ok());
    }
    assert_eq!(it.next(), Some(Err("usb: truncated descriptor header")));
    assert_eq!(it.next(), None);

    // Device descriptor inside a walker blob.
    let dev = DeviceDescriptor {
        b_length: 18,
        b_descriptor_type: USB_DESC_DEVICE,
        bcd_usb: 0x0200,
        b_device_class: 0,
        b_device_subclass: 0,
        b_device_protocol: 0,
        b_max_packet_size0: 8,
        id_vendor: 1,
        id_product: 2,
        bcd_device: 0x0100,
        i_manufacturer: 0,
        i_product: 0,
        i_serial_number: 0,
        b_num_configurations: 1,
    };
    let dev_bytes = dev.to_bytes();
    let mut items = walk_descriptors(&dev_bytes);
    assert_eq!(items.next(), Some(Ok(Descriptor::Device(dev))));
    assert_eq!(items.next(), None);
}

// ---------------------------------------------------------------------------
// Mass storage BOT + SCSI
// ---------------------------------------------------------------------------

#[test]
fn bot_cbw_roundtrip_layout_and_validation() {
    let inq = InquiryCdb::new(36).to_cdb();
    let cbw = Cbw::new(0x1122_3344, 36, true, 2, &inq).unwrap();
    assert_eq!(cbw.signature, BOT_CBW_SIGNATURE);
    assert_eq!(cbw.cb_length, 6);
    assert!(cbw.direction_in());
    let bytes = cbw.to_bytes().unwrap();
    assert_eq!(bytes.len(), BOT_CBW_LEN);
    assert_eq!(&bytes[0..4], b"USBC");
    assert_eq!(u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]), 0x1122_3344);
    assert_eq!(u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]), 36);
    assert_eq!(bytes[12], 0x80);
    assert_eq!(bytes[13], 2);
    assert_eq!(bytes[14], 6);
    assert_eq!(&bytes[15..21], &inq);
    assert_eq!(&bytes[21..31], &[0u8; 10]);

    let parsed = Cbw::parse(&bytes).unwrap();
    assert_eq!(parsed, cbw);
    assert_eq!(parsed.cdb_slice(), &inq);
    let fallback = Cbw::parse(&bytes[..30]);
    assert_eq!(fallback, Err("bot: short cbw"));

    // OUT CBW: direction flag clear.
    let out_cbw = Cbw::new(7, 512, false, 0, &[0x2A, 0, 0, 0, 0, 0, 0, 0, 1, 0]).unwrap();
    assert!(!out_cbw.direction_in());
    let out_bytes = out_cbw.to_bytes().unwrap();
    assert_eq!(out_bytes[12], 0);
    assert_eq!(out_bytes[14], 10);
    assert_eq!(Cbw::parse(&out_bytes).unwrap(), out_cbw);

    // Constructor validation.
    assert_eq!(Cbw::new(1, 0, true, 0, &[]).err(), Some("bot: invalid cdb length"));
    assert_eq!(Cbw::new(1, 0, true, 0, &[0u8; 17]).err(), Some("bot: invalid cdb length"));
    assert_eq!(Cbw::new(1, 0, true, 0x20, &[0u8; 6]).err(), Some("bot: invalid lun"));

    // Parse validation: signature, reserved bits, cb length.
    let mut bad = bytes;
    bad[0] = b'X';
    assert_eq!(Cbw::parse(&bad), Err("bot: bad cbw signature"));
    let mut bad = bytes;
    bad[12] = 0x01;
    assert_eq!(Cbw::parse(&bad), Err("bot: invalid cbw flags"));
    let mut bad = bytes;
    bad[13] = 0x20;
    assert_eq!(Cbw::parse(&bad), Err("bot: invalid lun"));
    let mut bad = bytes;
    bad[14] = 0x20;
    assert_eq!(Cbw::parse(&bad), Err("bot: invalid cdb length"));
    let mut bad = bytes;
    bad[14] = 17;
    assert_eq!(Cbw::parse(&bad), Err("bot: invalid cdb length"));
    let mut bad = bytes;
    bad[14] = 0;
    assert_eq!(Cbw::parse(&bad), Err("bot: invalid cdb length"));

    // to_bytes validation on hand-built structs.
    let mut bad = cbw;
    bad.signature = 0;
    assert_eq!(bad.to_bytes(), Err("bot: bad cbw signature"));
    let mut bad = cbw;
    bad.flags = 0x01;
    assert_eq!(bad.to_bytes(), Err("bot: invalid cbw flags"));
    let mut bad = cbw;
    bad.lun = 0x20;
    assert_eq!(bad.to_bytes(), Err("bot: invalid lun"));
    let mut bad = cbw;
    bad.cb_length = 0;
    assert_eq!(bad.to_bytes(), Err("bot: invalid cdb length"));
    let mut bad = cbw;
    bad.cb_length = 17;
    assert_eq!(bad.to_bytes(), Err("bot: invalid cdb length"));
}

#[test]
fn bot_csw_roundtrip_status_and_residue_checks() {
    let ok = Csw::new(0x1122_3344, 4, CswStatus::Passed);
    let bytes = ok.to_bytes();
    assert_eq!(bytes.len(), BOT_CSW_LEN);
    assert_eq!(&bytes[0..4], b"USBS");
    assert_eq!(u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]), 0x1122_3344);
    assert_eq!(u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]), 4);
    assert_eq!(bytes[12], 0);
    assert_eq!(Csw::parse(&bytes).unwrap(), ok);
    assert!(ok.is_ok());
    assert_eq!(ok.validate(0x1122_3344), Ok(()));
    assert_eq!(ok.bytes_transferred(36), Ok(32));
    assert_eq!(ok.validate(0x1122_3345), Err("bot: csw tag mismatch"));
    assert_eq!(ok.bytes_transferred(3), Err("bot: residue exceeds transfer length"));
    assert_eq!(ok.bytes_transferred(4), Ok(0));

    let failed = Csw::new(9, 0, CswStatus::Failed);
    assert!(!failed.is_ok());
    assert_eq!(failed.to_bytes()[12], 1);
    assert_eq!(Csw::parse(&failed.to_bytes()).unwrap(), failed);
    assert_eq!(failed.validate(9), Err("bot: command failed"));

    let phase = Csw::new(9, 512, CswStatus::PhaseError);
    assert_eq!(phase.to_bytes()[12], 2);
    assert_eq!(phase.validate(9), Err("bot: phase error"));
    assert_eq!(CswStatus::from_byte(0), Ok(CswStatus::Passed));
    assert_eq!(CswStatus::from_byte(1), Ok(CswStatus::Failed));
    assert_eq!(CswStatus::from_byte(2), Ok(CswStatus::PhaseError));
    assert_eq!(CswStatus::from_byte(3), Err("bot: invalid csw status"));

    // Parse validation.
    assert_eq!(Csw::parse(&bytes[..12]), Err("bot: short csw"));
    let mut bad = bytes;
    bad[0] = 0;
    assert_eq!(Csw::parse(&bad), Err("bot: bad csw signature"));
    let mut bad = bytes;
    bad[12] = 3;
    assert_eq!(Csw::parse(&bad), Err("bot: invalid csw status"));
    // Hand-built CSW with a broken signature fails validate().
    let mut bad = ok;
    bad.signature = 0;
    assert_eq!(bad.validate(0x1122_3344), Err("bot: bad csw signature"));
}

#[test]
fn scsi_cdb_encoders_decoders_and_cbw_direction() {
    let inq = InquiryCdb::new(36);
    assert_eq!(inq.to_cdb(), [0x12, 0, 0, 0x00, 0x24, 0]);
    assert_eq!(InquiryCdb::parse(&inq.to_cdb()).unwrap(), inq);
    let evpd = InquiryCdb { evpd: true, page_code: 0x80, allocation_length: 0x0102 };
    assert_eq!(evpd.to_cdb(), [0x12, 0x01, 0x80, 0x01, 0x02, 0]);
    assert_eq!(InquiryCdb::parse(&evpd.to_cdb()).unwrap(), evpd);
    assert_eq!(InquiryCdb::parse(&[0x12, 0, 0, 0, 36]), Err("scsi: short inquiry cdb"));
    assert_eq!(InquiryCdb::parse(&[0x25, 0, 0, 0, 0, 0]), Err("scsi: not an inquiry cdb"));

    let cap = ReadCapacity10Cdb::new(0, false);
    assert_eq!(cap.to_cdb(), [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(ReadCapacity10Cdb::parse(&cap.to_cdb()).unwrap(), cap);
    let cap2 = ReadCapacity10Cdb::new(0x1234_5678, true);
    assert_eq!(cap2.to_cdb(), [0x25, 0, 0x12, 0x34, 0x56, 0x78, 0, 0, 1, 0]);
    assert_eq!(ReadCapacity10Cdb::parse(&cap2.to_cdb()).unwrap(), cap2);
    assert_eq!(ReadCapacity10Cdb::parse(&[0x25; 9]), Err("scsi: short read capacity cdb"));
    assert_eq!(ReadCapacity10Cdb::parse(&[0x28; 10]), Err("scsi: not a read capacity cdb"));

    let read = Rw10Cdb::read(0x0012_3456, 8);
    assert_eq!(read.to_cdb_read(), [0x28, 0, 0x00, 0x12, 0x34, 0x56, 0, 0, 8, 0]);
    assert_eq!(Rw10Cdb::parse_read(&read.to_cdb_read()).unwrap(), read);
    assert_eq!(Rw10Cdb::parse_write(&read.to_cdb_read()), Err("scsi: wrong rw10 opcode"));
    assert_eq!(Rw10Cdb::parse_read(&read.to_cdb_read()[..9]), Err("scsi: short rw10 cdb"));

    let write = Rw10Cdb { lba: 0xFFFF_FFFF, transfer_length: 0x0100, flags: 0x08 };
    assert_eq!(write.to_cdb_write(), [0x2A, 0x08, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0x01, 0x00, 0]);
    assert_eq!(Rw10Cdb::parse_write(&write.to_cdb_write()).unwrap(), write);
    assert_eq!(Rw10Cdb::parse_read(&write.to_cdb_write()), Err("scsi: wrong rw10 opcode"));

    // ScsiCdb dispatch, padding and direction.
    assert_eq!(ScsiCdb::parse(&inq.to_cdb()).unwrap(), ScsiCdb::Inquiry(inq));
    assert_eq!(ScsiCdb::parse(&cap.to_cdb()).unwrap(), ScsiCdb::ReadCapacity10(cap));
    assert_eq!(ScsiCdb::parse(&read.to_cdb_read()).unwrap(), ScsiCdb::Read10(read));
    assert_eq!(ScsiCdb::parse(&write.to_cdb_write()).unwrap(), ScsiCdb::Write10(write));
    assert_eq!(ScsiCdb::parse(&[]), Err("scsi: empty cdb"));
    assert_eq!(ScsiCdb::parse(&[0x00, 0, 0, 0, 0, 0]), Err("scsi: unsupported opcode"));

    let all = [
        (ScsiCdb::Inquiry(inq), 6usize, 0x12u8, true),
        (ScsiCdb::ReadCapacity10(cap), 10, 0x25, true),
        (ScsiCdb::Read10(read), 10, 0x28, true),
        (ScsiCdb::Write10(write), 10, 0x2A, false),
    ];
    for (cdb, len, opcode, dir_in) in all {
        assert_eq!(cdb.opcode(), opcode);
        assert_eq!(cdb.direction_in(), dir_in);
        let (bytes16, l) = cdb.to_cdb16();
        assert_eq!(l, len);
        assert_eq!(bytes16[0], opcode);
        assert!(bytes16[len..].iter().all(|&b| b == 0));
        assert_eq!(ScsiCdb::parse(&bytes16[..len]).unwrap(), cdb);
    }

    // CBW construction from parsed SCSI commands picks direction and CDB bytes.
    let cbw_inq = Cbw::from_scsi(10, 0, 36, &ScsiCdb::Inquiry(inq)).unwrap();
    assert!(cbw_inq.direction_in());
    assert_eq!(cbw_inq.cb_length, 6);
    assert_eq!(cbw_inq.cdb_slice(), &inq.to_cdb());
    let cbw_read = Cbw::from_scsi(11, 1, 4096, &ScsiCdb::Read10(read)).unwrap();
    assert!(cbw_read.direction_in());
    assert_eq!(cbw_read.transfer_length, 4096);
    assert_eq!(cbw_read.lun, 1);
    assert_eq!(cbw_read.cdb_slice(), &read.to_cdb_read());
    let cbw_write = Cbw::from_scsi(12, 2, 4096, &ScsiCdb::Write10(write)).unwrap();
    assert!(!cbw_write.direction_in());
    assert_eq!(cbw_write.cdb_slice(), &write.to_cdb_write());
    let cbw_cap = Cbw::from_scsi(13, 0, 8, &ScsiCdb::ReadCapacity10(cap)).unwrap();
    assert!(cbw_cap.direction_in());
    assert_eq!(cbw_cap.cb_length, 10);
    let round = Csw::new(12, 128, CswStatus::Passed);
    assert_eq!(round.validate(12), Ok(()));
    assert_eq!(round.bytes_transferred(4096), Ok(3968));
}
