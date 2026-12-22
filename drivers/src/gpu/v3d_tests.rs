//! Host tests for the BCM2711 VideoCore VI (V3D v4.2) driver core.

use core::sync::atomic::Ordering;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use port::Result;

use super::v3d::*;
use super::v3d_mmu::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    RegRead(V3dBlock, usize),
    RegWrite(V3dBlock, usize, u32),
    PteWrite(usize, u32),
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

struct MockRegsState {
    hub: BTreeMap<usize, u32>,
    core0: BTreeMap<usize, u32>,
    log: Rc<RefCell<Vec<Event>>>,
    mmu_clear_polls: u32,
    mmuc_flush_polls: u32,
    mmu_stuck: bool,
    mmuc_stuck: bool,
    mmu_clear_left: u32,
    mmuc_flush_left: u32,
}

#[derive(Clone)]
struct MockRegs {
    state: Rc<RefCell<MockRegsState>>,
}

impl MockRegs {
    fn new_v3d42(log: &Rc<RefCell<Vec<Event>>>) -> Self {
        let mut hub = BTreeMap::new();
        hub.insert(V3D_HUB_IDENT0, (4 << 24) | V3D_IDENT0_MAGIC);
        hub.insert(
            V3D_HUB_IDENT1,
            V3D_TVER_4
                | (V3D_REV_2 << V3D_HUB_IDENT1_REV_SHIFT)
                | (1 << V3D_HUB_IDENT1_NCORES_SHIFT)
                | V3D_HUB_IDENT1_WITH_TFU
                | V3D_HUB_IDENT1_WITH_L3C,
        );
        hub.insert(V3D_HUB_IDENT2, V3D_HUB_IDENT2_WITH_MMU | 32);
        hub.insert(V3D_HUB_IDENT3, 0x0000_0100);
        hub.insert(V3D_HUB_INT_MSK_STS, u32::MAX);

        let mut core0 = BTreeMap::new();
        core0.insert(V3D_CORE_IDENT0, (4 << 24) | V3D_IDENT0_MAGIC);
        core0.insert(
            V3D_CORE_IDENT1,
            V3D_REV_2
                | (2 << V3D_IDENT1_NSLC_SHIFT)
                | (8 << V3D_IDENT1_QUPS_SHIFT)
                | (2 << V3D_IDENT1_NTMU_SHIFT)
                | (4 << V3D_IDENT1_NSEM_SHIFT)
                | (1 << V3D_IDENT1_VPM_SIZE_SHIFT),
        );
        core0.insert(V3D_CORE_IDENT2, 0);
        core0.insert(V3D_CTL_INT_MSK_STS, u32::MAX);

        Self {
            state: Rc::new(RefCell::new(MockRegsState {
                hub,
                core0,
                log: log.clone(),
                mmu_clear_polls: 0,
                mmuc_flush_polls: 0,
                mmu_stuck: false,
                mmuc_stuck: false,
                mmu_clear_left: 0,
                mmuc_flush_left: 0,
            })),
        }
    }

    fn set(&self, block: V3dBlock, off: usize, val: u32) {
        let mut s = self.state.borrow_mut();
        match block {
            V3dBlock::Hub => {
                s.hub.insert(off, val);
            }
            V3dBlock::Core0 => {
                s.core0.insert(off, val);
            }
        }
    }

    fn get(&self, block: V3dBlock, off: usize) -> u32 {
        let s = self.state.borrow();
        match block {
            V3dBlock::Hub => s.hub.get(&off).copied().unwrap_or(0),
            V3dBlock::Core0 => s.core0.get(&off).copied().unwrap_or(0),
        }
    }

    fn set_mmu_flush_delay(&self, mmu_polls: u32, mmuc_polls: u32) {
        let mut s = self.state.borrow_mut();
        s.mmu_clear_polls = mmu_polls;
        s.mmuc_flush_polls = mmuc_polls;
    }

    fn set_mmu_stuck(&self, mmu_stuck: bool, mmuc_stuck: bool) {
        let mut s = self.state.borrow_mut();
        s.mmu_stuck = mmu_stuck;
        s.mmuc_stuck = mmuc_stuck;
    }
}

impl V3dRegs for MockRegs {
    fn read32(&self, block: V3dBlock, off: usize) -> u32 {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::RegRead(block, off));
        if block == V3dBlock::Hub && off == V3D_MMU_CTL {
            let mut val = s.hub.get(&off).copied().unwrap_or(0);
            if (val & V3D_MMU_CTL_TLB_CLEARING) != 0 && !s.mmu_stuck {
                if s.mmu_clear_left > 0 {
                    s.mmu_clear_left -= 1;
                } else {
                    val &= !V3D_MMU_CTL_TLB_CLEARING;
                    s.hub.insert(off, val);
                }
            }
            return val;
        }
        if block == V3dBlock::Hub && off == V3D_MMUC_CONTROL {
            let mut val = s.hub.get(&off).copied().unwrap_or(0);
            if (val & V3D_MMUC_CONTROL_FLUSHING) != 0 && !s.mmuc_stuck {
                if s.mmuc_flush_left > 0 {
                    s.mmuc_flush_left -= 1;
                } else {
                    val &= !V3D_MMUC_CONTROL_FLUSHING;
                    s.hub.insert(off, val);
                }
            }
            return val;
        }
        match block {
            V3dBlock::Hub => s.hub.get(&off).copied().unwrap_or(0),
            V3dBlock::Core0 => s.core0.get(&off).copied().unwrap_or(0),
        }
    }

    fn write32(&self, block: V3dBlock, off: usize, val: u32) {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::RegWrite(block, off, val));
        match block {
            V3dBlock::Hub => match off {
                V3D_HUB_INT_CLR => {
                    let sts = s.hub.entry(V3D_HUB_INT_STS).or_insert(0);
                    *sts &= !val;
                }
                V3D_HUB_INT_MSK_SET => {
                    let msk = s.hub.entry(V3D_HUB_INT_MSK_STS).or_insert(0);
                    *msk |= val;
                }
                V3D_HUB_INT_MSK_CLR => {
                    let msk = s.hub.entry(V3D_HUB_INT_MSK_STS).or_insert(0);
                    *msk &= !val;
                }
                V3D_MMU_CTL => {
                    let mut stored = val & !V3D_MMU_CTL_TLB_CLEAR;
                    if (val & V3D_MMU_CTL_TLB_CLEAR) != 0 {
                        stored |= V3D_MMU_CTL_TLB_CLEARING;
                        s.mmu_clear_left = s.mmu_clear_polls;
                    }
                    s.hub.insert(off, stored);
                }
                V3D_MMUC_CONTROL => {
                    let mut stored = val & !V3D_MMUC_CONTROL_FLUSH;
                    if (val & V3D_MMUC_CONTROL_FLUSH) != 0 {
                        stored |= V3D_MMUC_CONTROL_FLUSHING;
                        s.mmuc_flush_left = s.mmuc_flush_polls;
                    }
                    s.hub.insert(off, stored);
                }
                _ => {
                    s.hub.insert(off, val);
                }
            },
            V3dBlock::Core0 => match off {
                V3D_CTL_INT_CLR => {
                    let sts = s.core0.entry(V3D_CTL_INT_STS).or_insert(0);
                    *sts &= !val;
                }
                V3D_CTL_INT_MSK_SET => {
                    let msk = s.core0.entry(V3D_CTL_INT_MSK_STS).or_insert(0);
                    *msk |= val;
                }
                V3D_CTL_INT_MSK_CLR => {
                    let msk = s.core0.entry(V3D_CTL_INT_MSK_STS).or_insert(0);
                    *msk &= !val;
                }
                V3D_CLE_CT0CS | V3D_CLE_CT1CS if (val & V3D_CTNCS_CTRSTA) != 0 => {
                    s.core0.insert(off, 0);
                }
                _ => {
                    s.core0.insert(off, val);
                }
            },
        }
    }
}


struct MockDmaState {
    pt_paddr: u64,
    scratch_paddr: Option<u64>,
    ptes: BTreeMap<usize, u32>,
    buffers: BTreeMap<u64, Vec<u8>>,
    next_phys: u64,
    log: Rc<RefCell<Vec<Event>>>,
}

#[derive(Clone)]
struct MockDma {
    state: Rc<RefCell<MockDmaState>>,
}

impl MockDma {
    fn new(pt_paddr: u64, log: &Rc<RefCell<Vec<Event>>>) -> Self {
        Self {
            state: Rc::new(RefCell::new(MockDmaState {
                pt_paddr,
                scratch_paddr: None,
                ptes: BTreeMap::new(),
                buffers: BTreeMap::new(),
                next_phys: 0x2000_0000,
                log: log.clone(),
            })),
        }
    }

    fn with_scratch(self, scratch: u64) -> Self {
        self.state.borrow_mut().scratch_paddr = Some(scratch);
        self
    }

    fn pte(&self, index: usize) -> u32 {
        self.state.borrow().ptes.get(&index).copied().unwrap_or(0)
    }
}

impl V3dDma for MockDma {
    fn page_table_paddr(&self) -> u64 {
        self.state.borrow().pt_paddr
    }

    fn write_pte(&self, pte_index: usize, pte: u32) -> Result<()> {
        if pte_index >= V3D_MMU_PT_ENTRIES {
            return Err(ERR_VA_RANGE);
        }
        let mut s = self.state.borrow_mut();
        s.ptes.insert(pte_index, pte);
        s.log.borrow_mut().push(Event::PteWrite(pte_index, pte));
        Ok(())
    }

    fn read_pte(&self, pte_index: usize) -> Result<u32> {
        if pte_index >= V3D_MMU_PT_ENTRIES {
            return Err(ERR_VA_RANGE);
        }
        Ok(self.state.borrow().ptes.get(&pte_index).copied().unwrap_or(0))
    }

    fn alloc_buffer(&self, len: usize, align: usize) -> Result<u64> {
        let align = align.max(1) as u64;
        let mut s = self.state.borrow_mut();
        let aligned = (s.next_phys + align - 1) & !(align - 1);
        s.next_phys = aligned + len as u64;
        s.buffers.insert(aligned, vec![0u8; len]);
        Ok(aligned)
    }

    fn free_buffer(&self, phys: u64) {
        self.state.borrow_mut().buffers.remove(&phys);
    }

    fn write_buffer(&self, phys: u64, offset: usize, src: &[u8]) -> Result<()> {
        let mut s = self.state.borrow_mut();
        let buf = s.buffers.get_mut(&phys).ok_or("mock: unknown buffer")?;
        let end = offset.checked_add(src.len()).ok_or("mock: range overflow")?;
        if end > buf.len() {
            return Err("mock: write out of bounds");
        }
        buf[offset..end].copy_from_slice(src);
        Ok(())
    }

    fn read_buffer(&self, phys: u64, offset: usize, dst: &mut [u8]) -> Result<()> {
        let s = self.state.borrow();
        let buf = s.buffers.get(&phys).ok_or("mock: unknown buffer")?;
        let end = offset.checked_add(dst.len()).ok_or("mock: range overflow")?;
        if end > buf.len() {
            return Err("mock: read out of bounds");
        }
        dst.copy_from_slice(&buf[offset..end]);
        Ok(())
    }

    fn sync_for_device(&self, phys: u64, len: usize) {
        self.state
            .borrow()
            .log
            .borrow_mut()
            .push(Event::SyncDevice(phys, len));
    }

    fn sync_for_cpu(&self, phys: u64, len: usize) {
        self.state
            .borrow()
            .log
            .borrow_mut()
            .push(Event::SyncCpu(phys, len));
    }

    fn fence(&self, order: Ordering) {
        self.state.borrow().log.borrow_mut().push(Event::Fence(order));
    }

    fn mmu_scratch_paddr(&self) -> Option<u64> {
        self.state.borrow().scratch_paddr
    }
}

#[test]
fn probe_and_init_v3d42_succeeds() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new_v3d42(&log);
    let dma = MockDma::new(0x1000_0000, &log).with_scratch(0x1800_0000);
    let v3d = V3d::new(&regs, &dma);

    assert_eq!(V3dBlock::Hub.base_addr(), 0xFEC0_0000);
    assert_eq!(V3dBlock::Core0.base_addr(), 0xFEC0_4000);

    let ident = v3d.init().expect("v3d 4.2 init");
    assert_eq!(ident.version, V3D_VERSION_42);
    assert_eq!(ident.tech_ver(), 4);
    assert_eq!(ident.tech_rev(), 2);
    assert_eq!(ident.core_major, 4);
    assert_eq!(ident.ncores, 1);
    assert!(ident.with_mmu);
    assert!(ident.with_tfu);
    assert!(ident.with_l3c);
    assert_eq!(ident.l3c_kb, 32);
    assert_eq!(ident.nslc, 2);
    assert_eq!(ident.qups, 8);
    assert_eq!(ident.qpu_count, 16);
    assert_eq!(ident.ntmu, 2);
    assert_eq!(ident.nsem, 4);
    assert_eq!(ident.vpm_size, 8192);

    assert_eq!(regs.get(V3dBlock::Hub, V3D_MMU_PT_PA_BASE), 0x1000_0000 >> 12);
    assert_eq!(
        regs.get(V3dBlock::Hub, V3D_MMU_ILLEGAL_ADDR),
        (0x1800_0000 >> 12) | V3D_MMU_ILLEGAL_ADDR_ENABLE
    );
    assert_eq!(regs.get(V3dBlock::Hub, V3D_HUB_INT_MSK_STS) & V3D_HUB_IRQS, 0);
    assert_eq!(regs.get(V3dBlock::Core0, V3D_CTL_INT_MSK_STS) & V3D_CORE_IRQS, 0);
    assert_eq!(regs.get(V3dBlock::Core0, V3D_CTL_L2TFLSTA), 0);
    assert_eq!(regs.get(V3dBlock::Core0, V3D_CTL_L2TFLEND), u32::MAX);

    let events = log.borrow();
    assert_subsequence(
        &events,
        &[
            Event::RegRead(V3dBlock::Hub, V3D_HUB_IDENT0),
            Event::RegRead(V3dBlock::Hub, V3D_HUB_IDENT1),
            Event::RegRead(V3dBlock::Hub, V3D_HUB_IDENT2),
            Event::RegRead(V3dBlock::Hub, V3D_HUB_IDENT3),
            Event::RegRead(V3dBlock::Core0, V3D_CORE_IDENT0),
            Event::RegRead(V3dBlock::Core0, V3D_CORE_IDENT1),
            Event::RegRead(V3dBlock::Core0, V3D_CORE_IDENT2),
            Event::RegWrite(V3dBlock::Core0, V3D_CTL_L2TFLSTA, 0),
            Event::RegWrite(V3dBlock::Core0, V3D_CTL_L2TFLEND, u32::MAX),
            Event::SyncDevice(0x1000_0000, V3D_MMU_PT_BYTES),
            Event::Fence(Ordering::Release),
            Event::RegWrite(V3dBlock::Hub, V3D_MMU_PT_PA_BASE, 0x1000_0000 >> 12),
            Event::RegWrite(V3dBlock::Hub, V3D_MMU_ILLEGAL_ADDR,
                (0x1800_0000 >> 12) | V3D_MMU_ILLEGAL_ADDR_ENABLE),
            Event::RegWrite(V3dBlock::Core0, V3D_CTL_INT_MSK_CLR, V3D_CORE_IRQS),
            Event::RegWrite(V3dBlock::Hub, V3D_HUB_INT_MSK_CLR, V3D_HUB_IRQS),
        ],
    );
}


#[test]
fn probe_rejects_mismatched_ident() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let dma = MockDma::new(0x1000_0000, &log);

    let regs = MockRegs::new_v3d42(&log);
    regs.set(V3dBlock::Hub, V3D_HUB_IDENT0, 0xDEAD_BEEF);
    assert_eq_err(V3d::new(&regs, &dma).probe(), ERR_BAD_MAGIC);

    let regs = MockRegs::new_v3d42(&log);
    regs.set(
        V3dBlock::Hub,
        V3D_HUB_IDENT1,
        3 | (3 << V3D_HUB_IDENT1_REV_SHIFT) | (1 << V3D_HUB_IDENT1_NCORES_SHIFT),
    );
    assert_eq!(V3d::new(&regs, &dma).probe(), Err(ERR_UNSUPPORTED_VER));

    let regs = MockRegs::new_v3d42(&log);
    regs.set(V3dBlock::Hub, V3D_HUB_IDENT1, V3D_TVER_4 | (V3D_REV_2 << V3D_HUB_IDENT1_REV_SHIFT));
    assert_eq!(V3d::new(&regs, &dma).probe(), Err(ERR_NO_CORES));

    let regs = MockRegs::new_v3d42(&log);
    regs.set(V3dBlock::Hub, V3D_HUB_IDENT2, 32);
    assert_eq!(V3d::new(&regs, &dma).probe(), Err(ERR_NO_MMU));

    let regs = MockRegs::new_v3d42(&log);
    regs.set(V3dBlock::Core0, V3D_CORE_IDENT0, 0x0012_3456);
    assert_eq!(V3d::new(&regs, &dma).probe(), Err(ERR_BAD_MAGIC));

    let regs = MockRegs::new_v3d42(&log);
    regs.set(V3dBlock::Core0, V3D_CORE_IDENT1, 1);
    assert_eq!(V3d::new(&regs, &dma).probe(), Err(ERR_UNSUPPORTED_VER));

    let regs = MockRegs::new_v3d42(&log);
    regs.set(V3dBlock::Core0, V3D_CORE_IDENT0, (3 << 24) | V3D_IDENT0_MAGIC);
    assert_eq!(V3d::new(&regs, &dma).probe(), Err(ERR_UNSUPPORTED_VER));

    let regs = MockRegs::new_v3d42(&log);
    regs.set(V3dBlock::Core0, V3D_CORE_IDENT1, V3D_REV_2);
    assert_eq!(V3d::new(&regs, &dma).probe(), Err(ERR_NO_QPU));
}


#[test]
fn mmu_pte_encoding_and_validation() {
    let rw = encode_pte(0x2345_6000, true).expect("rw pte");
    assert_eq!(rw, V3D_PTE_VALID | V3D_PTE_WRITEABLE | (0x2345_6000 >> 12));
    assert_eq!(rw & V3D_PTE_VALID, 1 << 28);
    assert_eq!(rw & V3D_PTE_WRITEABLE, 1 << 29);
    assert_eq!(decode_pte(rw), Some((0x2345_6000, true)));

    let ro = encode_pte(0x000A_B000, false).expect("ro pte");
    assert_eq!(ro, V3D_PTE_VALID | (0x000A_B000 >> 12));
    assert_eq!(decode_pte(ro), Some((0x000A_B000, false)));
    assert_eq!(decode_pte(0), None);

    assert_eq!(encode_pte(0x1004, true), Err(ERR_PTE_ALIGN));
    assert_eq!(encode_pte(1u64 << 40, true), Err(ERR_PTE_RANGE));
}

#[test]
fn mmu_map_unmap_and_tlb_flush_poll() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new_v3d42(&log);
    regs.set_mmu_flush_delay(3, 2);
    let dma = MockDma::new(0x1000_0000, &log);
    let v3d = V3d::new(&regs, &dma);

    v3d.configure_mmu().expect("configure mmu");
    assert!(v3d.is_mmu_flush_done());
    log.borrow_mut().clear();

    let gpu_va: u32 = 0x0010_0000;
    let phys_base: u64 = 0x3000_0000;
    v3d.map_range(gpu_va, phys_base, 3 * V3D_MMU_PAGE_SIZE, true)
        .expect("map 3 pages");

    let start_idx = (gpu_va as usize) >> V3D_MMU_PAGE_SHIFT;
    for i in 0..3 {
        let want = encode_pte(phys_base + (i as u64) * 4096, true).unwrap();
        assert_eq!(dma.pte(start_idx + i), want);
    }

    {
        let events = log.borrow();
        let mmu_ctl_reads = events
            .iter()
            .filter(|e| **e == Event::RegRead(V3dBlock::Hub, V3D_MMU_CTL))
            .count();
        assert!(mmu_ctl_reads >= 4, "expected multiple TLB clear polls, got {mmu_ctl_reads}");
        let mmuc_reads = events
            .iter()
            .filter(|e| **e == Event::RegRead(V3dBlock::Hub, V3D_MMUC_CONTROL))
            .count();
        assert!(mmuc_reads >= 2, "expected multiple MMUC flush polls, got {mmuc_reads}");

        assert_subsequence(
            &events,
            &[
                Event::PteWrite(start_idx, encode_pte(phys_base, true).unwrap()),
                Event::PteWrite(start_idx + 2, encode_pte(phys_base + 0x2000, true).unwrap()),
                Event::SyncDevice(0x1000_0000 + (start_idx as u64) * 4, 12),
                Event::Fence(Ordering::Release),
                Event::RegWrite(
                    V3dBlock::Hub,
                    V3D_MMUC_CONTROL,
                    V3D_MMUC_CONTROL_FLUSH | V3D_MMUC_CONTROL_ENABLE,
                ),
                Event::RegWrite(
                    V3dBlock::Hub,
                    V3D_MMU_CTL,
                    V3D_MMU_CTL_INIT | V3D_MMU_CTL_TLB_CLEAR,
                ),
            ],
        );
    }

    assert_eq!(v3d.translate(gpu_va + 0x1234).unwrap(), Some((phys_base + 0x1234, true)));

    v3d.unmap_range(gpu_va, 3 * V3D_MMU_PAGE_SIZE)
        .expect("unmap 3 pages");
    for i in 0..3 {
        assert_eq!(dma.pte(start_idx + i), 0);
    }

    assert_eq!(
        v3d.map_range(0x1004, phys_base, 4096, true),
        Err(ERR_VA_ALIGN)
    );
    assert_eq!(
        v3d.map_pages(0xFFFF_F000, &[0x1000, 0x2000], true),
        Err(ERR_VA_RANGE)
    );

    regs.set_mmu_stuck(true, false);
    let fast_timeout = V3d::with_poll_limit(&regs, &dma, 16);
    assert_eq!(fast_timeout.flush_mmu_tlb(), Err(ERR_MMU_FLUSH_TIMEOUT));
}


#[test]
fn va_allocator_reuses_and_coalesces() {
    let mut space = MmuAddressSpace::new();
    let a = space.alloc(4, 1).unwrap();
    let b = space.alloc(4, 1).unwrap();
    let c = space.alloc(8, 4).unwrap();
    assert_eq!(a, 1);
    assert_eq!(b, 5);
    assert_eq!(c, 12);
    space.free(b, 4);
    assert_eq!(space.alloc(4, 1).unwrap(), 5);
    space.free(1, 4);
    space.free(5, 4);
    assert_eq!(space.alloc(4, 4).unwrap(), 4);
    space.free(12, 8);
    space.free(4, 4);
    assert_eq!(space.alloc(8, 4).unwrap(), 12);
    space.free(12, 8);
    assert_eq!(space.alloc(1, 1).unwrap(), 1);
    assert!(space.alloc(u32::MAX, 1).is_err());
}

fn assert_eq_err<T: core::fmt::Debug + PartialEq>(got: Result<T>, want: &'static str) {
    assert_eq!(got, Err(want));
}

#[test]
fn bcl_and_rcl_submission_order_and_error_handling() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new_v3d42(&log);
    let dma = MockDma::new(0x1000_0000, &log);
    let v3d = V3d::new(&regs, &dma);

    let bcl = BclJob {
        qba: 0x0020_0000,
        qea: 0x0020_0400,
        dma_phys: 0x2100_0000,
        dma_len: 0x400,
        qma: Some(0x0040_0000),
        qms: 0x0004_0000,
        enable_qts: true,
        qts: 0x0000_0100,
    };
    v3d.submit_bcl(&bcl).expect("submit bcl");

    assert_subsequence(
        &log.borrow(),
        &[
            Event::SyncDevice(0x2100_0000, 0x400),
            Event::Fence(Ordering::Release),
            Event::RegWrite(V3dBlock::Core0, V3D_CLE_CT0QMA, 0x0040_0000),
            Event::RegWrite(V3dBlock::Core0, V3D_CLE_CT0QMS, 0x0004_0000),
            Event::RegWrite(V3dBlock::Core0, V3D_CLE_CT0QTS,
                V3D_CLE_CT0QTS_ENABLE | 0x0000_0100),
            Event::RegWrite(V3dBlock::Core0, V3D_CLE_CT0QBA, 0x0020_0000),
            Event::RegWrite(V3dBlock::Core0, V3D_CLE_CT0QEA, 0x0020_0400),
        ],
    );

    log.borrow_mut().clear();
    let rcl = RclJob {
        qba: 0x0030_0000,
        qea: 0x0030_0800,
        dma_phys: 0x2200_0000,
        dma_len: 0x800,
    };
    v3d.submit_rcl(&rcl).expect("submit rcl");

    assert_subsequence(
        &log.borrow(),
        &[
            Event::SyncDevice(0x2200_0000, 0x800),
            Event::Fence(Ordering::Release),
            Event::RegWrite(V3dBlock::Core0, V3D_CLE_CT1QBA, 0x0030_0000),
            Event::RegWrite(V3dBlock::Core0, V3D_CLE_CT1QEA, 0x0030_0800),
        ],
    );

    assert_eq!(
        v3d.submit_rcl(&RclJob {
            qba: 0x1000,
            qea: 0x1000,
            dma_phys: 0x2200_0000,
            dma_len: 64,
        }),
        Err(ERR_CLE_RANGE)
    );

    regs.set(V3dBlock::Core0, V3D_CLE_CT0CS, V3D_CTNCS_CTERR);
    assert_eq!(v3d.submit_bcl(&bcl), Err(ERR_CLE_ERROR));
    v3d.reset_cle();
    v3d.submit_bcl(&bcl).expect("submit bcl after reset");
}

#[test]
fn csd_compute_dispatch_config_words() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new_v3d42(&log);
    let dma = MockDma::new(0x1000_0000, &log);
    let v3d = V3d::new(&regs, &dma);

    let cfg3 = encode_csd_cfg3(64, 4, 3, 33, true);
    assert_eq!(cfg3 & (0x3F << 20), 33 << 20);
    let job = CsdJob {
        wg_x: 16,
        wg_y: 8,
        wg_z: 2,
        wg_x_offset: 1,
        wg_y_offset: 2,
        wg_z_offset: 3,
        cfg3,
        cfg4: 255,
        shader_addr: 0x0080_1000,
        shader_flags: 0x5,
        uniform_addr: 0x0090_0000,
        shader_dma: Some((0x2300_0000, 0x200)),
        uniform_dma: Some((0x2400_0000, 0x100)),
    };

    let cfgs = job.encode_cfgs().expect("encode csd cfgs");
    assert_eq!(cfgs[0], (16 << 16) | 1);
    assert_eq!(cfgs[1], (8 << 16) | 2);
    assert_eq!(cfgs[2], (2 << 16) | 3);
    assert_eq!(cfgs[3], cfg3);
    assert_eq!(cfgs[4], 255);
    assert_eq!(cfgs[5], 0x0080_1005);
    assert_eq!(cfgs[6], 0x0090_0000);

    v3d.submit_csd(&job).expect("submit csd");

    assert_subsequence(
        &log.borrow(),
        &[
            Event::SyncDevice(0x2300_0000, 0x200),
            Event::SyncDevice(0x2400_0000, 0x100),
            Event::Fence(Ordering::Release),
            Event::RegWrite(V3dBlock::Core0, V3D_CSD_QUEUED_CFG1, cfgs[1]),
            Event::RegWrite(V3dBlock::Core0, V3D_CSD_QUEUED_CFG2, cfgs[2]),
            Event::RegWrite(V3dBlock::Core0, V3D_CSD_QUEUED_CFG3, cfgs[3]),
            Event::RegWrite(V3dBlock::Core0, V3D_CSD_QUEUED_CFG4, cfgs[4]),
            Event::RegWrite(V3dBlock::Core0, V3D_CSD_QUEUED_CFG5, cfgs[5]),
            Event::RegWrite(V3dBlock::Core0, V3D_CSD_QUEUED_CFG6, cfgs[6]),
            Event::RegWrite(V3dBlock::Core0, V3D_CSD_QUEUED_CFG0, cfgs[0]),
        ],
    );

    regs.set(
        V3dBlock::Core0,
        V3D_CSD_STATUS,
        V3D_CSD_STATUS_HAVE_QUEUED_DISPATCH,
    );
    assert_eq!(v3d.submit_csd(&job), Err(ERR_CSD_BUSY));

    let bad_align = CsdJob {
        shader_addr: 0x0080_1004,
        ..job
    };
    assert_eq!(bad_align.encode_cfgs(), Err(ERR_CSD_SHADER_ADDR));

    let bad_wg = CsdJob { wg_y: 0, ..job };
    assert_eq!(bad_wg.encode_cfgs(), Err(ERR_CSD_WORKGROUP));

    let bad_flags = CsdJob {
        shader_flags: 8,
        ..job
    };
    assert_eq!(bad_flags.encode_cfgs(), Err(ERR_CSD_FLAGS));
}

#[test]
fn tfu_submit_with_and_without_coefficients() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new_v3d42(&log);
    let dma = MockDma::new(0x1000_0000, &log);
    let v3d = V3d::new(&regs, &dma);

    let job = TfuJob {
        iia: 0x0100_0000,
        iis: 0x0000_0400,
        ica: 0x0101_0000,
        iua: 0x0102_0000,
        ioa: 0x0200_0000,
        ios: 0x0000_0400,
        icfg: 0x0000_0010,
        coef: [V3D_TFU_COEF0_USECOEF | 0x11, 0x22, 0x33, 0x44],
        src_dma: Some((0x2500_0000, 0x1000)),
    };
    v3d.submit_tfu(&job).expect("submit tfu");

    assert_subsequence(
        &log.borrow(),
        &[
            Event::SyncDevice(0x2500_0000, 0x1000),
            Event::Fence(Ordering::Release),
            Event::RegWrite(V3dBlock::Hub, V3D_TFU_IIA, 0x0100_0000),
            Event::RegWrite(V3dBlock::Hub, V3D_TFU_IIS, 0x0000_0400),
            Event::RegWrite(V3dBlock::Hub, V3D_TFU_ICA, 0x0101_0000),
            Event::RegWrite(V3dBlock::Hub, V3D_TFU_IUA, 0x0102_0000),
            Event::RegWrite(V3dBlock::Hub, V3D_TFU_IOA, 0x0200_0000),
            Event::RegWrite(V3dBlock::Hub, V3D_TFU_IOS, 0x0000_0400),
            Event::RegWrite(V3dBlock::Hub, V3D_TFU_COEF0, V3D_TFU_COEF0_USECOEF | 0x11),
            Event::RegWrite(V3dBlock::Hub, V3D_TFU_COEF1, 0x22),
            Event::RegWrite(V3dBlock::Hub, V3D_TFU_COEF2, 0x33),
            Event::RegWrite(V3dBlock::Hub, V3D_TFU_COEF3, 0x44),
            Event::RegWrite(V3dBlock::Hub, V3D_TFU_ICFG, 0x0000_0010 | V3D_TFU_ICFG_IOC),
        ],
    );

    regs.set(V3dBlock::Hub, V3D_TFU_CS, V3D_TFU_CS_BUSY);
    assert_eq!(v3d.submit_tfu(&job), Err(ERR_TFU_BUSY));

    regs.set(
        V3dBlock::Hub,
        V3D_TFU_CS,
        V3D_TFU_CS_BUSY | (1 << V3D_TFU_CS_NFREE_SHIFT),
    );
    let simple = TfuJob {
        coef: [0; 4],
        src_dma: None,
        ..job
    };
    log.borrow_mut().clear();
    v3d.submit_tfu(&simple).expect("submit tfu with free slot");
    assert!(
        !log.borrow()
            .iter()
            .any(|e| matches!(e, Event::RegWrite(V3dBlock::Hub, V3D_TFU_COEF1, _)))
    );

    let bad_addr = TfuJob { iia: 0, ..simple };
    assert_eq!(v3d.submit_tfu(&bad_addr), Err(ERR_TFU_ADDR));
}

#[test]
fn irq_status_ack_including_outomem_and_mmu_faults() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new_v3d42(&log);
    let dma = MockDma::new(0x1000_0000, &log);
    let v3d = V3d::new(&regs, &dma);

    let core_bits = V3D_INT_FLDONE | V3D_INT_FRDONE | V3D_INT_OUTOMEM | V3D_INT_CSDDONE;
    regs.set(V3dBlock::Core0, V3D_CTL_INT_STS, core_bits);

    let core_irq = v3d.handle_core_irq();
    assert_eq!(core_irq.raw, core_bits);
    assert!(core_irq.bcl_done);
    assert!(core_irq.rcl_done);
    assert!(core_irq.out_of_mem);
    assert!(core_irq.csd_done);
    assert!(!core_irq.gmp_violation);
    assert_eq!(regs.get(V3dBlock::Core0, V3D_CTL_INT_STS), 0);

    v3d.supply_binner_overflow(0x0500_0000, 0x0010_0000)
        .expect("supply overflow");
    assert_eq!(regs.get(V3dBlock::Core0, V3D_PTB_BPOA), 0x0500_0000);
    assert_eq!(regs.get(V3dBlock::Core0, V3D_PTB_BPOS), 0x0010_0000);
    assert_eq!(v3d.supply_binner_overflow(0x0500_0000, 0), Err(ERR_OVERFLOW_SIZE));

    let hub_bits = V3D_HUB_INT_TFUC | V3D_HUB_INT_MMU_WRV;
    regs.set(V3dBlock::Hub, V3D_HUB_INT_STS, hub_bits);
    regs.set(V3dBlock::Hub, V3D_MMU_VIO_ADDR, 0x00AB_C000);
    regs.set(V3dBlock::Hub, V3D_MMU_VIO_ID, 0x0000_0007);

    let hub_irq = v3d.handle_hub_irq();
    assert_eq!(hub_irq.raw, hub_bits);
    assert!(hub_irq.tfu_done);
    assert!(hub_irq.mmu_wrv);
    assert!(!hub_irq.mmu_pti);
    assert!(!hub_irq.mmu_cap);
    assert_eq!(
        hub_irq.mmu_violation,
        Some(MmuViolation {
            addr: 0x00AB_C000,
            id: 7,
        })
    );
    assert_eq!(regs.get(V3dBlock::Hub, V3D_HUB_INT_STS), 0);

    log.borrow_mut().clear();
    v3d.sync_output_for_cpu(0x2600_0000, 0x2000);
    assert_eq!(
        *log.borrow(),
        vec![
            Event::Fence(Ordering::Acquire),
            Event::SyncCpu(0x2600_0000, 0x2000),
        ]
    );
}

#[test]
fn wait_core_irq_detects_mmu_fault_and_timeout() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new_v3d42(&log);
    let dma = MockDma::new(0x1000_0000, &log);
    let _v3d = V3d::new(&regs, &dma);

    regs.set(V3dBlock::Hub, V3D_HUB_INT_STS, V3D_HUB_INT_MMU_PTI);
    regs.set(V3dBlock::Hub, V3D_MMU_VIO_ADDR, 0x1000);
    let fast = V3d::with_poll_limit(&regs, &dma, 4);
    assert_eq!(fast.wait_core_irq(V3D_INT_FRDONE, 4), Err(ERR_GPU_FAULT));
    assert_eq!(regs.get(V3dBlock::Hub, V3D_HUB_INT_STS), 0);

    assert_eq!(fast.wait_core_irq(V3D_INT_FRDONE, 4), Err(ERR_WAIT_TIMEOUT));

    regs.set(V3dBlock::Core0, V3D_CTL_INT_STS, V3D_INT_FRDONE);
    let done = fast.wait_core_irq(V3D_INT_FRDONE, 4).expect("rcl done");
    assert!(done.rcl_done);
}

// ---------------------------------------------------------------------------
// Phase 2: CL packet encodings verified against Mesa's generated V3D 4.2 packer.
// ---------------------------------------------------------------------------

fn hex(b: &[u8]) -> alloc::vec::Vec<u8> {
    b.to_vec()
}

#[test]
fn cl_packets_match_mesa_v42_vectors() {
    use super::v3d_cl::*;

    let mut w = ClWriter::new();
    w.tile_rendering_mode_cfg_common(1280, 720, 1, INTERNAL_BPP_32, false, false, true, 0, false, 0, 0);
    assert_eq!(w.as_slice(), &hex(&[0x79, 0x00, 0x00, 0x05, 0xd0, 0x02, 0x40, 0x00, 0x00]));

    let mut w = ClWriter::new();
    w.tile_rendering_mode_cfg_color(
        &[
            RenderTargetFormat::RGBA8,
            RenderTargetFormat::NONE,
            RenderTargetFormat::NONE,
            RenderTargetFormat::NONE,
        ],
        0,
    );
    assert_eq!(w.as_slice(), &hex(&[0x79, 0x81, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]));

    let mut w = ClWriter::new();
    w.tile_rendering_mode_cfg_clear_colors_part1(0, 0x4433_2211, 0x00AA_BBCC);
    assert_eq!(w.as_slice(), &hex(&[0x79, 0x03, 0x11, 0x22, 0x33, 0x44, 0xcc, 0xbb, 0xaa]));

    let mut w = ClWriter::new();
    w.tile_rendering_mode_cfg_zs_clear_values(1.0, 0, 0);
    assert_eq!(w.as_slice(), &hex(&[0x79, 0x02, 0x00, 0x00, 0x00, 0x80, 0x3f, 0x00, 0x00]));

    let mut w = ClWriter::new();
    w.tile_binning_mode_cfg(1280, 720, 1, INTERNAL_BPP_32, false, false, 0, 0);
    assert_eq!(w.as_slice(), &hex(&[0x78, 0x00, 0x00, 0x00, 0x00, 0xff, 0x04, 0xcf, 0x02]));

    let mut w = ClWriter::new();
    w.store_tile_buffer_general(&StoreTileBufferGeneral {
        buffer_to_store: 0,
        address: 0x1234_5000,
        height: 0,
        height_in_ub_or_stride: 5120,
        r_b_swap: false,
        channel_reverse: false,
        clear_buffer_being_stored: false,
        output_image_format: OUTPUT_IMAGE_FORMAT_RGBA8,
        decimate_mode: DECIMATE_SAMPLE_0,
        dither_mode: DITHER_NONE,
        flip_y: false,
        memory_format: MEMORY_FORMAT_RASTER,
    });
    assert_eq!(
        w.as_slice(),
        &hex(&[0x1d, 0x00, 0xb0, 0x01, 0x00, 0x40, 0x01, 0x00, 0x00, 0x00, 0x50, 0x34, 0x12])
    );

    let mut w = ClWriter::new();
    w.multicore_rendering_supertile_cfg(1, false, false, 20, 12, 20, 12, 1, 1);
    assert_eq!(w.as_slice(), &hex(&[0x7a, 0x00, 0x00, 0x14, 0x0c, 0x14, 0xc0, 0x00, 0x00]));

    let mut w = ClWriter::new();
    w.multicore_rendering_tile_list_set_base(0x1234_4000, 0);
    assert_eq!(w.as_slice(), &hex(&[0x7b, 0x00, 0x40, 0x34, 0x12]));

    let mut w = ClWriter::new();
    w.clip_window(3, 5, 100, 50);
    assert_eq!(w.as_slice(), &hex(&[0x6b, 0x03, 0x00, 0x05, 0x00, 0x64, 0x00, 0x32, 0x00]));

    let mut w = ClWriter::new();
    w.viewport_offset(-2, 1.5, 3, 0.25);
    assert_eq!(w.as_slice(), &hex(&[0x6c, 0x80, 0x01, 0x80, 0xff, 0x40, 0x00, 0xc0, 0x00]));

    let mut w = ClWriter::new();
    w.gl_shader_state(0x1234_5000, 1);
    assert_eq!(w.as_slice(), &hex(&[0x40, 0x01, 0x50, 0x34, 0x12]));

    let attr = AttributeRecord {
        address: 0x1122_3344,
        vec_size: 3,
        kind: ATTRIBUTE_FLOAT,
        signed_int_type: false,
        normalized_int_type: false,
        read_as_int_uint: false,
        values_read_by_coordinate_shader: 3,
        values_read_by_vertex_shader: 4,
        instance_divisor: 0,
        stride: 16,
        maximum_index: 0x00FF_FFFF,
    };
    assert_eq!(
        attr.pack(),
        [0x44, 0x33, 0x22, 0x11, 0x0b, 0x43, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0x00]
    );

    let mut record = ShaderStateRecord::new();
    record.number_of_varyings_in_fragment_shader = 2;
    record.coordinate_shader_output_vpm_segment_size = 1;
    record.vertex_shader_output_vpm_segment_size = 2;
    record.address_of_default_attribute_values = 0x7000;
    record.fragment_shader_code_address = 0x1000;
    record.vertex_shader_code_address = 0x2000;
    record.coordinate_shader_code_address = 0x3000;
    record.fragment_shader_uniforms_address = 0x4000;
    record.vertex_shader_uniforms_address = 0x5000;
    record.coordinate_shader_uniforms_address = 0x6000;
    assert_eq!(
        record.pack(),
        [
            0x02, 0x00, 0x04, 0x02, 0x01, 0x00, 0x02, 0x00, 0x00, 0x70, 0x00, 0x00, 0x06, 0x10,
            0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x06, 0x20, 0x00, 0x00, 0x00, 0x50, 0x00, 0x00,
            0x06, 0x30, 0x00, 0x00, 0x00, 0x60, 0x00, 0x00
        ]
    );

    let mut w = ClWriter::new();
    w.vertex_array_prims(PRIM_TRIANGLES, 0, 6);
    assert_eq!(
        w.as_slice(),
        &hex(&[0x24, 0x04, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00])
    );

    let mut w = ClWriter::new();
    w.cfg_bits(true, true, true, false, 0, 0, false, COMPARE_ALWAYS, false, false, false, false, true, false, false);
    assert_eq!(w.as_slice(), &hex(&[0x60, 0x07, 0x70, 0x08]));

    assert_eq!(tmu_config_parameter_0(0x1234_5000, 4), [0x04, 0x50, 0x34, 0x12]);
    assert_eq!(tmu_config_parameter_1(0x1234_5000, true, false, true), [0x05, 0x50, 0x34, 0x12]);
    assert_eq!(
        tmu_config_parameter_2(15, -2, 3, 0, true, 0, false, 0, true, false, false),
        [0x82, 0x3e, 0xf0, 0x00]
    );
    assert_eq!(
        sampler_state(true, true, false, 1, 1, 1, 0.5, 0.0),
        [0x83, 0x00, 0x00, 0x08, 0x00, 0x00, 0x49, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
    );
    assert_eq!(
        texture_shader_state(
            0x1234_5000, 256, 128, 1, TEXTURE_DATA_FORMAT_RGBA8, 2, 3, 4, 5, 0, false, true, false,
            false, false, false, false
        ),
        [0x02, 0x50, 0x34, 0x12, 0x00, 0x00, 0x00, 0x00, 0x04, 0x80, 0x40, 0x00, 0x40, 0xa8, 0xb1, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
    );
}

#[test]
fn rcl_clear_program_layout() {
    use super::v3d_cl::*;

    let cfg = RclClearConfig {
        width: 1280,
        height: 720,
        clear_color: 0x4433_2211,
        output_gpu_va: 0x2000_0000,
        output_stride: 5120,
        tile_alloc_gpu_va: 0x1000_0000,
        rcl_gpu_va: 0x3000_0000,
    };
    let program = build_rcl_clear(&cfg).expect("rcl clear");
    assert_eq!(program.tile_width, 64);
    assert_eq!(program.tile_height, 64);
    assert_eq!(program.tiles_x, 20);
    assert_eq!(program.tiles_y, 12);
    assert_eq!(program.bytes[0], OP_TILE_RENDERING_MODE_CFG);
    assert_eq!(program.bytes[program.rcl_end - 1], OP_END_OF_RENDERING);
    assert_eq!(program.bytes[program.generic_start], OP_TILE_COORDINATES_IMPLICIT);
    assert_eq!(program.bytes[program.generic_end - 1], OP_RETURN_FROM_SUB_LIST);
    assert!(program.generic_start >= program.rcl_end);
    assert_eq!(program.generic_end - program.generic_start, 28);
    let start_pos = program.rcl_end - 1 - 240 * 3 - 9;
    assert_eq!(program.bytes[start_pos], OP_START_ADDRESS_OF_GENERIC_TILE_LIST);
    let start = u32::from_le_bytes(program.bytes[start_pos + 1..start_pos + 5].try_into().unwrap());
    let end = u32::from_le_bytes(program.bytes[start_pos + 5..start_pos + 9].try_into().unwrap());
    assert_eq!(start, 0x3000_0000 + program.generic_start as u32);
    assert_eq!(end, 0x3000_0000 + program.generic_end as u32);

    assert!(build_rcl_clear(&RclClearConfig { width: 0, ..cfg }).is_err());
    assert!(build_rcl_clear(&RclClearConfig { tile_alloc_gpu_va: 0x1000_0001, ..cfg }).is_err());
}

// ---------------------------------------------------------------------------
// Phase 3: QPU instruction encodings verified against Mesa's 4.2 packer.
// ---------------------------------------------------------------------------

#[test]
fn qpu_instruction_pack_matches_mesa_v42_vectors() {
    use super::v3d_qpu::*;

    let mut b = QpuBuilder::new();
    b.nop();
    b.thrsw();
    b.wrtmuc();
    assert_eq!(b.instrs()[0], 0x3c00_3186_bb80_0000);
    assert_eq!(b.instrs()[1], 0x3c20_3186_bb80_0000);
    assert_eq!(b.instrs()[2], 0x3e40_3186_bb80_0000);

    let mut b = QpuBuilder::new();
    b.ldunifrf(7);
    b.ldtmu(10);
    b.ldvary(11);
    assert_eq!(b.instrs()[0], 0x3d81_f186_bb80_0000);
    assert_eq!(b.instrs()[1], 0x3c82_b186_bb80_0000);
    assert_eq!(b.instrs()[2], 0x3d02_f186_bb80_0000);

    let mut b = QpuBuilder::new();
    b.ldvpmv_in_imm(8, 0);
    b.stvpmv_imm(4, 8);
    assert_eq!(b.instrs()[0], 0x3de0_2188_bc80_7000);
    assert_eq!(b.instrs()[1], 0x3de0_2180_f883_7204);

    let mut b = QpuBuilder::new();
    b.mov_rf(9, 8);
    b.mov_magic_rf(WADDR_TLBU, 3);
    b.mov_magic_rf(WADDR_TLB, 4);
    b.mov_magic_rf(WADDR_TMUS, 8);
    b.mov_magic_rf(WADDR_TMUT, 8);
    b.mov_magic_rf(WADDR_TMUR, 8);
    assert_eq!(b.instrs()[0], 0x3c00_1246_bbf8_0200);
    assert_eq!(b.instrs()[1], 0x3c00_3206_bbf8_00c0);
    assert_eq!(b.instrs()[2], 0x3c00_31c6_bbf8_0100);
    assert_eq!(b.instrs()[3], 0x3c00_3846_bbf8_0200);
    assert_eq!(b.instrs()[4], 0x3c00_3886_bbf8_0200);
    assert_eq!(b.instrs()[5], 0x3c00_38c6_bbf8_0200);

    let mut b = QpuBuilder::new();
    b.vfpack_magic_rf(WADDR_TLBU, 3, 4);
    b.vfpack_magic_rf(WADDR_TLB, 5, 6);
    assert_eq!(b.instrs()[0], 0x3c00_3188_3583_e0c4);
    assert_eq!(b.instrs()[1], 0x3c00_3187_3583_e146);

    let mut b = QpuBuilder::new();
    b.fxcd(7);
    b.fycd(8);
    b.ffloor(9, 7);
    b.ftoin(10, 7);
    assert_eq!(b.instrs()[0], 0x3c00_2187_bb80_8000);
    assert_eq!(b.instrs()[1], 0x3c00_2188_bb80_c000);
    assert_eq!(b.instrs()[2], 0x3c00_2189_f680_61c0);
    assert_eq!(b.instrs()[3], 0x3c00_218a_f581_e1c0);

    let mut b = QpuBuilder::new();
    b.vpmwt();
    b.tmuwt();
    assert_eq!(b.instrs()[0], 0x3c00_3186_bb81_6000);
    assert_eq!(b.instrs()[1], 0x3c00_3186_bb81_5000);

    let mut b = QpuBuilder::new();
    b.add_rf(AddOp::Fadd, 9, 8, 2);
    b.add_rf(AddOp::Fsub, 9, 8, 2);
    b.add_rf(AddOp::Fmin, 9, 8, 2);
    b.add_rf(AddOp::Fmax, 9, 8, 2);
    b.add_rf(AddOp::Fcmp, 9, 8, 2);
    b.add_rf(AddOp::Add, 9, 8, 2);
    b.add_rf(AddOp::And, 9, 8, 2);
    b.add_rf(AddOp::Or, 9, 8, 2);
    b.add_rf(AddOp::Xor, 9, 8, 2);
    assert_eq!(b.instrs()[0], 0x3c00_2189_0583_e202);
    assert_eq!(b.instrs()[1], 0x3c00_2189_4583_e202);
    assert_eq!(b.instrs()[2], 0x3c00_2189_8583_e202);
    assert_eq!(b.instrs()[3], 0x3c00_2189_8583_7202);
    assert_eq!(b.instrs()[4], 0x3c00_2189_c583_e202);
    assert_eq!(b.instrs()[5], 0x3c00_2189_3883_e202);
    assert_eq!(b.instrs()[6], 0x3c00_2189_b583_e202);
    assert_eq!(b.instrs()[7], 0x3c00_2189_b683_e202);
    assert_eq!(b.instrs()[8], 0x3c00_2189_b783_e202);

    let mut b = QpuBuilder::new();
    assert!(b.add_rf_small(AddOp::Add, 9, 8, 3));
    assert!(b.fmul_rf_small(9, 8, 0x3f80_0000));
    b.fmul_rf(9, 8, 2);
    assert_eq!(b.instrs()[0], 0x3de0_2189_3883_e203);
    assert_eq!(b.instrs()[1], 0x55e0_1246_bbf8_0228);
    assert_eq!(b.instrs()[2], 0x5400_1246_bbf8_0202);
}

// ---------------------------------------------------------------------------
// BCL assembly and pre-assembled shader program verification.
// ---------------------------------------------------------------------------

fn bcl_packet_len(op: u8) -> Option<usize> {
    use super::v3d_cl::*;
    Some(match op {
        OP_FLUSH
        | OP_FLUSH_ALL_STATE
        | OP_START_TILE_BINNING
        | OP_FLUSH_VCD_CACHE
        | OP_END_OF_RENDERING
        | OP_RETURN_FROM_SUB_LIST
        | OP_BRANCH_TO_IMPLICIT_TILE_LIST
        | OP_CLEAR_TILE_BUFFERS
        | OP_END_OF_LOADS
        | OP_END_OF_TILE_MARKER
        | OP_PRIM_LIST_FORMAT
        | OP_ZERO_ALL_FLAT_SHADE_FLAGS
        | OP_ZERO_ALL_NON_PERSPECTIVE_FLAGS => 1,
        OP_TILE_BINNING_MODE_CFG
        | OP_VIEWPORT_OFFSET
        | OP_CLIPPER_XY_SCALING
        | OP_CLIPPER_Z_SCALE_AND_OFFSET
        | OP_CLIPPER_Z_MIN_MAX_CLIPPING_PLANES
        | OP_CLIP_WINDOW => 9,
        OP_OCCLUSION_QUERY_COUNTER
        | OP_GL_SHADER_STATE
        | OP_BLEND_CFG
        | OP_COLOR_WRITE_MASKS => 5,
        OP_VCM_CACHE_SIZE | OP_BLEND_ENABLES => 2,
        OP_CFG_BITS => 4,
        OP_VERTEX_ARRAY_PRIMS => 10,
        _ => return None,
    })
}

#[test]
fn build_bcl_emits_viewport_clipper_and_draw_packets() {
    use super::v3d_cl::*;

    let draws = alloc::vec![
        BclDraw {
            clip_left: 10,
            clip_bottom: 20,
            clip_width: 300,
            clip_height: 160,
            shader_state_gpu_va: 0x2000_0400,
            attribute_count: 2,
            primitive_mode: PRIM_TRIANGLES,
            vertex_first: 0,
            vertex_count: 6,
            blending: false,
        },
        BclDraw {
            clip_left: 0,
            clip_bottom: 0,
            clip_width: 64,
            clip_height: 64,
            shader_state_gpu_va: 0x2000_0800,
            attribute_count: 2,
            primitive_mode: PRIM_TRIANGLES,
            vertex_first: 6,
            vertex_count: 12,
            blending: true,
        },
    ];
    let bcl = build_bcl(&BclConfig { width: 1280, height: 720, vcm_batches: 2, draws })
        .expect("bcl");
    let mut off = 0usize;
    let mut ops = alloc::vec::Vec::new();
    while off < bcl.len() {
        let op = bcl[off];
        ops.push(op);
        let len = bcl_packet_len(op).unwrap_or_else(|| panic!("unexpected opcode {op}"));
        off += len;
    }
    assert_eq!(off, bcl.len());
    assert_eq!(
        ops,
        alloc::vec![
            OP_TILE_BINNING_MODE_CFG,
            OP_FLUSH_VCD_CACHE,
            OP_OCCLUSION_QUERY_COUNTER,
            OP_START_TILE_BINNING,
            OP_VCM_CACHE_SIZE,
            OP_VIEWPORT_OFFSET,
            OP_CLIPPER_XY_SCALING,
            OP_CLIPPER_Z_SCALE_AND_OFFSET,
            OP_CLIPPER_Z_MIN_MAX_CLIPPING_PLANES,
            OP_CLIP_WINDOW,
            OP_CFG_BITS,
            OP_COLOR_WRITE_MASKS,
            OP_GL_SHADER_STATE,
            OP_VERTEX_ARRAY_PRIMS,
            OP_CLIP_WINDOW,
            OP_CFG_BITS,
            OP_BLEND_ENABLES,
            OP_BLEND_CFG,
            OP_COLOR_WRITE_MASKS,
            OP_GL_SHADER_STATE,
            OP_VERTEX_ARRAY_PRIMS,
            OP_FLUSH,
        ]
    );

    let mut cursor = 0usize;
    while bcl[cursor] != OP_VIEWPORT_OFFSET {
        cursor += bcl_packet_len(bcl[cursor]).unwrap();
    }
    let vp = cursor;
    let fine_x = u32::from_le_bytes(bcl[vp + 1..vp + 5].try_into().unwrap());
    let fine_y = u32::from_le_bytes(bcl[vp + 5..vp + 9].try_into().unwrap());
    assert_eq!(fine_x, 640 << 8);
    assert_eq!(fine_y, 360 << 8);
    assert_eq!(bcl[vp + 9], OP_CLIPPER_XY_SCALING);
    assert_eq!(f32::from_le_bytes(bcl[vp + 10..vp + 14].try_into().unwrap()), 640.0 * 256.0);
    assert_eq!(f32::from_le_bytes(bcl[vp + 14..vp + 18].try_into().unwrap()), 360.0 * 256.0);
    assert_eq!(bcl[vp + 18], OP_CLIPPER_Z_SCALE_AND_OFFSET);
    assert_eq!(f32::from_le_bytes(bcl[vp + 19..vp + 23].try_into().unwrap()), 1.0);
    assert_eq!(f32::from_le_bytes(bcl[vp + 23..vp + 27].try_into().unwrap()), 0.0);
    assert_eq!(bcl[vp + 27], OP_CLIPPER_Z_MIN_MAX_CLIPPING_PLANES);
    assert_eq!(f32::from_le_bytes(bcl[vp + 28..vp + 32].try_into().unwrap()), 0.0);
    assert_eq!(f32::from_le_bytes(bcl[vp + 32..vp + 36].try_into().unwrap()), 1.0);

    let draw_off = vp + 36;
    let mut p = draw_off;
    assert_eq!(bcl[p], OP_CLIP_WINDOW);
    assert_eq!(&bcl[p + 1..p + 9], &[10, 0, 20, 0, 44, 1, 160, 0]);
    p += 9;
    assert_eq!(bcl[p], OP_CFG_BITS);
    assert_eq!(bcl[p + 3] & 0x08, 0, "first draw has blending off");
    p += 4;
    assert_eq!(bcl[p], OP_COLOR_WRITE_MASKS);
    p += 5;
    assert_eq!(bcl[p], OP_GL_SHADER_STATE);
    let state_bytes = &bcl[p + 1..p + 5];
    let shifted = (((state_bytes[0] as u32) >> 5) & 0x07)
        | ((state_bytes[1] as u32) << 3)
        | ((state_bytes[2] as u32) << 11)
        | ((state_bytes[3] as u32) << 19);
    assert_eq!(shifted << 5, 0x2000_0400);
    assert_eq!(state_bytes[0] & 0x1f, 2);
    p += 5;
    assert_eq!(bcl[p], OP_VERTEX_ARRAY_PRIMS);
    let prim = &bcl[p + 1..p + 10];
    assert_eq!(prim[0], PRIM_TRIANGLES);
    assert_eq!(u32::from_le_bytes(prim[1..5].try_into().unwrap()), 6);
    assert_eq!(u32::from_le_bytes(prim[5..9].try_into().unwrap()), 0);
    p += 10;

    let second = p;
    assert_eq!(bcl[p], OP_CLIP_WINDOW);
    p += 9;
    assert_eq!(bcl[p], OP_CFG_BITS);
    assert_ne!(bcl[p + 3] & 0x08, 0, "second draw blends");
    p += 4;
    assert_eq!(bcl[p], OP_BLEND_ENABLES);
    assert_eq!(bcl[p + 1], 1);
    p += 2;
    assert_eq!(bcl[p], OP_BLEND_CFG);
    assert_eq!(bcl[p + 4] & 0x0f, 1);
    p += 5;
    assert_eq!(bcl[p], OP_COLOR_WRITE_MASKS);
    p += 5;
    assert_eq!(bcl[p], OP_GL_SHADER_STATE);
    p += 5;
    assert_eq!(bcl[p], OP_VERTEX_ARRAY_PRIMS);
    let prim = &bcl[p + 1..p + 10];
    assert_eq!(u32::from_le_bytes(prim[1..5].try_into().unwrap()), 12);
    assert_eq!(u32::from_le_bytes(prim[5..9].try_into().unwrap()), 6);
    p += 10;
    assert_eq!(bcl[p], OP_FLUSH);
    assert_eq!(second, draw_off + 33);
    assert_eq!(p + 1, bcl.len());
    assert!(build_bcl(&BclConfig {
        width: 0,
        height: 1,
        vcm_batches: 2,
        draws: alloc::vec![],
    })
    .is_err());
}

#[test]
fn shader_programs_match_expected_signals_and_uniform_streams() {
    use super::v3d_qpu::*;

    fn sig(word: u64) -> u32 {
        ((word >> 53) & 0x1f) as u32
    }
    fn add_op(word: u64) -> u8 {
        ((word >> 24) & 0xff) as u8
    }
    fn add_waddr(word: u64) -> u8 {
        ((word >> 32) & 0x3f) as u8
    }
    fn mul_op(word: u64) -> u8 {
        ((word >> 58) & 0x3f) as u8
    }
    fn mul_waddr(word: u64) -> u8 {
        ((word >> 38) & 0x3f) as u8
    }
    fn mul_magic(word: u64) -> bool {
        (word >> 45) & 1 != 0
    }
    fn add_magic(word: u64) -> bool {
        (word >> 44) & 1 != 0
    }
    fn sig_addr(word: u64) -> u8 {
        ((word >> 46) & 0x3f) as u8
    }
    fn uniform_reads(code: &[u64]) -> usize {
        code.iter()
            .filter(|&&w| {
                let s = sig(w);
                s == 12 || s == 18 || (add_magic(w) && add_waddr(w) == WADDR_TLBU)
            })
            .count()
    }
    fn thrsw_count(code: &[u64]) -> usize {
        code.iter().filter(|&&w| sig(w) == 1).count()
    }
    fn assert_ends_with_thread_end(code: &[u64]) {
        assert_eq!(sig(code[code.len() - 3]), 1, "trailing thrsw");
        assert_eq!(sig(code[code.len() - 2]), 0, "delay slot 1");
        assert_eq!(sig(code[code.len() - 1]), 0, "delay slot 2");
    }

    let cs = assemble_coordinate_shader();
    assert_ends_with_thread_end(&cs);
    assert_eq!(thrsw_count(&cs), 1);
    let loads: alloc::vec::Vec<_> =
        cs.iter().filter(|&&w| add_op(w) == 188).map(|&w| add_waddr(w)).collect();
    assert_eq!(loads, alloc::vec![0, 1, 2, 3, 4, 5]);
    let stores: alloc::vec::Vec<_> = cs
        .iter()
        .filter(|&&w| add_op(w) == 248)
        .map(|&w| (w & 0x3f) as u8)
        .collect();
    assert_eq!(stores, alloc::vec![0, 1, 2, 3, 4, 5]);
    assert!(cs.iter().any(|&w| add_op(w) == 187 && add_waddr(w) == WADDR_NOP));
    assert_eq!(uniform_reads(&cs), 0);

    let vs = assemble_vertex_shader();
    assert_ends_with_thread_end(&vs);
    assert_eq!(thrsw_count(&vs), 1);
    assert_eq!(vs.iter().filter(|&&w| add_op(w) == 188).count(), 6);
    assert_eq!(
        vs.iter()
            .filter(|&&w| add_op(w) == 248)
            .map(|&w| (w & 0x3f) as u8)
            .collect::<alloc::vec::Vec<_>>(),
        alloc::vec![0, 1, 2, 3]
    );

    let solid = assemble_solid_fragment_shader();
    assert_ends_with_thread_end(&solid);
    assert_eq!(uniform_reads(&solid), SOLID_FS_UNIFORM_WORDS);
    assert_eq!(thrsw_count(&solid), 3);
    assert_eq!(
        solid
            .iter()
            .filter(|&&w| sig(w) == 12)
            .map(|&w| sig_addr(w))
            .collect::<alloc::vec::Vec<_>>(),
        alloc::vec![0, 1, 2, 3]
    );
    let vfpack: alloc::vec::Vec<_> = solid
        .iter()
        .copied()
        .filter(|&w| add_op(w) == 53 && add_magic(w))
        .map(add_waddr)
        .collect();
    assert_eq!(vfpack, alloc::vec![WADDR_TLBU, WADDR_TLB]);

    for (mono, expected_reads) in [(true, 1), (false, 4)] {
        let fs = assemble_textured_fragment_shader(mono);
        assert_ends_with_thread_end(&fs);
        assert_eq!(uniform_reads(&fs), TEXTURED_FS_UNIFORM_WORDS);
        assert_eq!(thrsw_count(&fs), 4);
        assert_eq!(
            fs.iter()
                .filter(|&&w| sig(w) == 12)
                .map(|&w| sig_addr(w))
                .collect::<alloc::vec::Vec<_>>(),
            alloc::vec![0, 1, 2, 3, 4, 5, 6, 7]
        );
        assert_eq!(fs.iter().filter(|&&w| sig(w) == 18).count(), 3);
        let tmuc_moves: alloc::vec::Vec<_> = fs
            .iter()
            .copied()
            .filter(|&w| mul_op(w) == 15 && mul_magic(w) && mul_waddr(w) != WADDR_NOP)
            .map(mul_waddr)
            .collect();
        assert_eq!(tmuc_moves, alloc::vec![WADDR_TMUT, WADDR_TMUS]);
        let tmu_loads: alloc::vec::Vec<_> = fs
            .iter()
            .copied()
            .filter(|&w| sig(w) == 4)
            .map(sig_addr)
            .collect();
        assert_eq!(tmu_loads.len(), expected_reads);
        assert_eq!(tmu_loads[0], 12);
        let vfpack: alloc::vec::Vec<_> = fs
            .iter()
            .copied()
            .filter(|&w| add_op(w) == 53 && add_magic(w))
            .map(add_waddr)
            .collect();
        assert_eq!(vfpack, alloc::vec![WADDR_TLBU, WADDR_TLB]);
    }
    assert!(
        assemble_textured_fragment_shader(true).len()
            < assemble_textured_fragment_shader(false).len()
    );
}

#[test]
fn progress_watchdog_extends_only_while_control_list_advances() {
    let initial = ControlListProgress {
        ct0cs: 1,
        ct0ca: 0x1000,
        ct0ea: 0x2000,
        ..ControlListProgress::default()
    };
    let mut watchdog = ProgressWatchdog::new(100, 4, initial);
    assert_eq!(watchdog.max_elapsed(), 400);
    assert_eq!(watchdog.check(99, initial), ProgressWatchdogAction::Continue);
    assert_eq!(watchdog.check(100, initial), ProgressWatchdogAction::TimedOut);

    // Address changes at the base deadline extend once per interval.
    let mut watchdog = ProgressWatchdog::new(100, 4, initial);
    let step1 = ControlListProgress { ct0ca: 0x1100, ..initial };
    let step2 = ControlListProgress { ct0ca: 0x1200, ..initial };
    let step3 = ControlListProgress { ct0ca: 0x1300, ..initial };
    let step4 = ControlListProgress { ct0ca: 0x1400, ..initial };
    assert_eq!(watchdog.deadline(), 100);
    assert_eq!(watchdog.check(100, step1), ProgressWatchdogAction::Continue);
    assert_eq!(watchdog.deadline(), 200);
    assert_eq!(watchdog.check(199, step1), ProgressWatchdogAction::Continue);
    // Unchanged addresses stall at the next deadline.
    assert_eq!(watchdog.check(200, step1), ProgressWatchdogAction::TimedOut);

    // Continuous progress still hits the bounded total cap.
    let mut watchdog = ProgressWatchdog::new(100, 4, initial);
    assert_eq!(watchdog.check(100, step1), ProgressWatchdogAction::Continue);
    assert_eq!(watchdog.check(200, step2), ProgressWatchdogAction::Continue);
    assert_eq!(watchdog.check(300, step3), ProgressWatchdogAction::Continue);
    assert_eq!(watchdog.deadline(), 400);
    assert_eq!(watchdog.check(400, step4), ProgressWatchdogAction::TimedOut);
}

#[test]
fn textured_selftest_program_and_pixel_verifier() {
    use super::v3d_qpu::{assemble_coordinate_shader, assemble_textured_fragment_shader};
    use super::v3d_selftest::*;

    let code_va = 0x1000_0000u32;
    let data_va = 0x1000_1000u32;
    let texture_va = 0x1000_2000u32;
    let output_va = 0x1000_3000u32;
    let tile_alloc_va = 0x1000_4000u32;
    let rcl_va = 0x1000_5000u32;
    let program = build_program(
        code_va,
        data_va,
        texture_va,
        output_va,
        STRIDE,
        tile_alloc_va,
        rcl_va,
    )
    .expect("selftest program");
    assert_eq!(program.width, WIDTH);
    assert_eq!(program.height, HEIGHT);
    assert_eq!(program.stride, STRIDE);
    assert_eq!(program.clear_color, CLEAR_COLOR);
    let cs_word = assemble_coordinate_shader()[0].to_le_bytes();
    assert_eq!(&program.code[0..8], &cs_word);
    let poly_off = 1024usize;
    let poly_word = assemble_textured_fragment_shader(false)[0].to_le_bytes();
    assert_eq!(&program.code[poly_off..poly_off + 8], &poly_word);
    let tex_state = u32::from_le_bytes(program.data[192..196].try_into().unwrap()) & !0x3f;
    assert_eq!(tex_state, texture_va);
    assert_eq!(program.texture.len(), 4096);
    let blend_enables = super::v3d_cl::OP_BLEND_ENABLES;
    let blend_cfg = super::v3d_cl::OP_BLEND_CFG;
    let gl_shader = super::v3d_cl::OP_GL_SHADER_STATE;
    assert!(program.bcl.contains(&blend_enables));
    assert!(program.bcl.contains(&blend_cfg));
    assert!(program.bcl.contains(&gl_shader));
    assert_eq!(program.rcl.bytes[0], super::v3d_cl::OP_TILE_RENDERING_MODE_CFG);
    let _ = (output_va, tile_alloc_va, rcl_va, code_va, data_va);

    assert_eq!(
        expected_blend([32, 64, 96, 255], COLOR_RED, TINT_ALPHA),
        [144, 32, 48, 255]
    );
    assert_eq!(expected_blend([32, 64, 96, 255], COLOR_RED, 0), [32, 64, 96, 255]);
    assert_eq!(expected_blend([32, 64, 96, 255], COLOR_RED, 255), COLOR_RED);

    let expected = expected_output();
    verify_output(&expected, STRIDE).expect("expected output verifies");
    let mut bad_border = expected.clone();
    bad_border[4 * STRIDE as usize + 4 * 4] ^= 0xff;
    assert!(verify_output(&bad_border, STRIDE).is_err());
    let mut bad_sample = expected.clone();
    let sample_off = (16 + 24) as usize * STRIDE as usize + (16 + 24) as usize * 4;
    bad_sample[sample_off] ^= 0x80;
    assert!(verify_output(&bad_sample, STRIDE).is_err());
    assert!(verify_output(&expected[..STRIDE as usize], STRIDE).is_err());
}
