//! Host tests for the Mali-G610 GPU MMU, address spaces and BO lifetime core.

use core::sync::atomic::Ordering;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use port::Result;

use super::mali::{MaliDma, MaliMmio, MaliPageTables};
use super::mali_mmu::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    DmaAlloc(u64, usize),
    DmaFree(u64, usize),
    TableAlloc(u64),
    TableFree(u64),
    PteWrite(u64, usize, u64),
    TableSync(u64, usize, usize),
    SyncDevice(u64, usize),
    SyncCpu(u64, usize),
}

struct MockMemState {
    next_phys: u64,
    pages: BTreeMap<u64, Vec<u8>>,
    allocations: BTreeMap<u64, usize>,
    tables: BTreeSet<u64>,
    fail_alloc_after: Option<usize>,
    alloc_count: usize,
    events: Vec<Event>,
}

#[derive(Clone)]
struct MockMem {
    state: Rc<RefCell<MockMemState>>,
}

impl MockMem {
    fn new() -> Self {
        Self {
            state: Rc::new(RefCell::new(MockMemState {
                next_phys: 0x1000_0000,
                pages: BTreeMap::new(),
                allocations: BTreeMap::new(),
                tables: BTreeSet::new(),
                fail_alloc_after: None,
                alloc_count: 0,
                events: Vec::new(),
            })),
        }
    }

    fn set_fail_alloc_after(&self, n: Option<usize>) {
        self.state.borrow_mut().fail_alloc_after = n;
    }

    fn alloc_count(&self) -> usize {
        self.state.borrow().alloc_count
    }

    fn events(&self) -> Vec<Event> {
        self.state.borrow().events.clone()
    }

    fn live_tables(&self) -> usize {
        self.state.borrow().tables.len()
    }

    fn live_allocations(&self) -> usize {
        self.state.borrow().allocations.len()
    }

    fn read_phys(&self, phys: u64, len: usize) -> Vec<u8> {
        let st = self.state.borrow();
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            let addr = phys + i as u64;
            let page = addr & !0xfff;
            let off = (addr & 0xfff) as usize;
            out.push(st.pages.get(&page).expect("page allocated")[off]);
        }
        out
    }

    fn write_phys(&self, phys: u64, data: &[u8]) {
        let mut st = self.state.borrow_mut();
        for (i, &b) in data.iter().enumerate() {
            let addr = phys + i as u64;
            let page = addr & !0xfff;
            let off = (addr & 0xfff) as usize;
            st.pages.get_mut(&page).expect("page allocated")[off] = b;
        }
    }
}

impl MaliDma for MockMem {
    fn alloc_pages(&mut self, pages: usize) -> Result<u64> {
        let mut st = self.state.borrow_mut();
        if let Some(limit) = st.fail_alloc_after
            && st.alloc_count >= limit
        {
            return Err("mock: out of DMA pages");
        }
        assert!(pages > 0);
        let base = st.next_phys;
        st.next_phys += (pages as u64) * 4096;
        for p in 0..pages {
            st.pages.insert(base + (p as u64) * 4096, vec![0u8; 4096]);
        }
        st.allocations.insert(base, pages);
        st.alloc_count += 1;
        st.events.push(Event::DmaAlloc(base, pages));
        Ok(base)
    }

    fn free_pages(&mut self, phys: u64, pages: usize) -> Result<()> {
        let mut st = self.state.borrow_mut();
        if st.allocations.remove(&phys) != Some(pages) {
            return Err("mock: bad free");
        }
        for p in 0..pages {
            if st.pages.remove(&(phys + (p as u64) * 4096)).is_none() {
                return Err("mock: double free");
            }
        }
        st.events.push(Event::DmaFree(phys, pages));
        Ok(())
    }

    fn write(&mut self, phys: u64, offset: usize, data: &[u8]) -> Result<()> {
        let start = phys.checked_add(offset as u64).ok_or("mock: overflow")?;
        self.write_phys(start, data);
        Ok(())
    }

    fn read(&mut self, phys: u64, offset: usize, out: &mut [u8]) -> Result<()> {
        let start = phys.checked_add(offset as u64).ok_or("mock: overflow")?;
        let bytes = self.read_phys(start, out.len());
        out.copy_from_slice(&bytes);
        Ok(())
    }

    fn sync_for_device(&mut self, phys: u64, len: usize) {
        self.state.borrow_mut().events.push(Event::SyncDevice(phys, len));
    }

    fn sync_for_cpu(&mut self, phys: u64, len: usize) {
        self.state.borrow_mut().events.push(Event::SyncCpu(phys, len));
    }

    fn fence(&mut self, _order: Ordering) {}
}

impl MaliPageTables for MockMem {
    fn alloc_table(&mut self) -> Result<u64> {
        let phys = self.alloc_pages(1)?;
        let mut st = self.state.borrow_mut();
        st.tables.insert(phys);
        st.events.push(Event::TableAlloc(phys));
        Ok(phys)
    }

    fn free_table(&mut self, phys: u64) -> Result<()> {
        {
            let mut st = self.state.borrow_mut();
            if !st.tables.remove(&phys) {
                return Err("mock: free of unknown table");
            }
            st.events.push(Event::TableFree(phys));
        }
        self.free_pages(phys, 1)
    }

    fn read_pte(&self, table: u64, index: usize) -> Result<u64> {
        if index >= MALI_MMU_PT_ENTRIES {
            return Err("mock: pte index");
        }
        let st = self.state.borrow();
        if !st.tables.contains(&table) {
            return Err("mock: read unknown table");
        }
        let bytes = self.read_phys(table + (index as u64) * 8, 8);
        Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
    }

    fn write_pte(&mut self, table: u64, index: usize, pte: u64) -> Result<()> {
        if index >= MALI_MMU_PT_ENTRIES {
            return Err("mock: pte index");
        }
        {
            let st = self.state.borrow();
            if !st.tables.contains(&table) {
                return Err("mock: write unknown table");
            }
        }
        self.write_phys(table + (index as u64) * 8, &pte.to_le_bytes());
        self.state.borrow_mut().events.push(Event::PteWrite(table, index, pte));
        Ok(())
    }

    fn sync_table(&mut self, table: u64, first: usize, count: usize) {
        self.state.borrow_mut().events.push(Event::TableSync(table, first, count));
    }

    fn fence(&mut self, _order: Ordering) {}
}

#[derive(Default)]
struct MockRegsState {
    regs: BTreeMap<usize, u32>,
    writes: Vec<(usize, u32)>,
    as_stuck: bool,
    as_active: bool,
    rawstat: u32,
}

#[derive(Clone)]
struct MockRegs {
    state: Rc<RefCell<MockRegsState>>,
}

impl MockRegs {
    fn new() -> Self {
        Self { state: Rc::new(RefCell::new(MockRegsState::default())) }
    }

    fn write_log(&self) -> Vec<(usize, u32)> {
        self.state.borrow().writes.clone()
    }

    fn read_reg(&self, off: usize) -> u32 {
        self.state.borrow().regs.get(&off).copied().unwrap_or(0)
    }

    fn set_as_stuck(&self, stuck: bool) {
        self.state.borrow_mut().as_stuck = stuck;
    }
}

impl MaliMmio for MockRegs {
    fn read32(&self, off: usize) -> u32 {
        let mut st = self.state.borrow_mut();
        if off >= MMU_AS_CONTROL_BASE
            && (off - MMU_AS_CONTROL_BASE) % MMU_AS_STRIDE == AS_STATUS
            && st.as_active
            && !st.as_stuck
        {
            let v = st.regs.get(&off).copied().unwrap_or(0) & !AS_STATUS_AS_ACTIVE;
            st.regs.insert(off, v);
            return v;
        }
        st.regs.get(&off).copied().unwrap_or(0)
    }

    fn write32(&self, off: usize, val: u32) {
        let mut st = self.state.borrow_mut();
        st.writes.push((off, val));
        if off == GPU_CMD {
            if val == GPU_SOFT_RESET {
                st.rawstat |= GPU_IRQ_RESET_COMPLETED;
            } else if (val & 0xff) == 4 {
                st.rawstat |= GPU_IRQ_CLEAN_CACHES_COMPLETED;
            }
            let raw = st.rawstat;
            st.regs.insert(GPU_INT_RAWSTAT, raw);
        }
        if off == GPU_INT_CLEAR {
            st.rawstat &= !val;
            let raw = st.rawstat;
            st.regs.insert(GPU_INT_RAWSTAT, raw);
        }
        st.regs.insert(off, val);
        if off >= MMU_AS_CONTROL_BASE
            && (off - MMU_AS_CONTROL_BASE) % MMU_AS_STRIDE == AS_COMMAND
            && val == AS_COMMAND_UPDATE
            && st.as_stuck
        {
            let slot_base = off - AS_COMMAND;
            st.as_active = true;
            st.regs.insert(slot_base + AS_STATUS, AS_STATUS_AS_ACTIVE);
        }
    }
}

#[test]
fn pte_encoding_matches_panthor_valhall_lpae() {
    let ro = MmuPerms { write: false, exec: false, cache: true };
    let pte = encode_leaf_pte(0x1_0000, ro, false).unwrap();
    assert_eq!(pte, 0x0060_0000_0001_0fc7);
    assert_eq!(pte & MALI_MMU_PTE_TYPE_MASK, MALI_MMU_PTE_TYPE_PAGE);
    assert!(pte & MALI_MMU_PTE_XN != 0);
    assert!(pte & MALI_MMU_PTE_AP_RDONLY != 0);
    assert!(pte & MALI_MMU_PTE_AP_UNPRIV != 0);
    assert!(pte & MALI_MMU_PTE_AF != 0);
    assert!(pte & MALI_MMU_PTE_NG != 0);
    assert_eq!(pte & MALI_MMU_PTE_SH_MASK, MALI_MMU_PTE_SH_IS);
    assert_eq!((pte >> MALI_MMU_PTE_ATTRINDX_SHIFT) & 0x7, 1);
    assert_eq!(pte_address(pte), 0x1_0000);

    let rw = MmuPerms { write: true, exec: true, cache: true };
    let pte = encode_leaf_pte(0x2000, rw, false).unwrap();
    assert_eq!(pte, 0x2f47);
    assert_eq!(pte & MALI_MMU_PTE_AP_RDONLY, 0);
    assert_eq!(pte & MALI_MMU_PTE_XN, 0);

    let uncached = MmuPerms { write: true, exec: false, cache: false };
    let pte = encode_leaf_pte(0x3000, uncached, false).unwrap();
    assert_eq!(pte & MALI_MMU_PTE_SH_MASK, MALI_MMU_PTE_SH_OS);
    assert_eq!((pte >> MALI_MMU_PTE_ATTRINDX_SHIFT) & 0x7, 0);
    assert!(pte & MALI_MMU_PTE_XN != 0);

    let block = encode_leaf_pte(0x40_0000, rw, true).unwrap();
    assert_eq!(block & MALI_MMU_PTE_TYPE_MASK, MALI_MMU_PTE_TYPE_BLOCK);
    assert_eq!(pte_address(block), 0x40_0000);
    assert!(encode_leaf_pte(0x40_1000, rw, true).is_err());
    assert!(encode_leaf_pte(0x1001, rw, false).is_err());
    assert!(encode_leaf_pte(1u64 << 48, rw, false).is_err());

    let table = encode_table_pte(0x5_0000, true).unwrap();
    assert_eq!(table, 0x5_0003);
    let table_nc = encode_table_pte(0x5_0000, false).unwrap();
    assert_eq!(table_nc, 0x0080_0000_0005_0003);
    assert_eq!(table_nc & MALI_MMU_PTE_SW_SYNC, MALI_MMU_PTE_SW_SYNC);
    assert!(encode_table_pte(0x5001, true).is_err());
}

#[test]
fn mmu_config_memattr_and_transcfg_follow_panthor() {
    let cfg = MmuConfig::new(48, 40, false).expect("config");
    assert_eq!(cfg.levels(), 4);
    assert_eq!(cfg.top_level_bits(), 9);
    assert_eq!(cfg.va_limit(), 1u64 << 48);
    assert_eq!(cfg.pa_limit(), 1u64 << 40);
    let memattr = cfg.memattr();
    assert_eq!(memattr & 0xff, 0x4c);
    assert_eq!((memattr >> 8) & 0xff, 0x8f);
    assert_eq!((memattr >> 16) & 0xff, 0x4c);
    assert_eq!((memattr >> 24) & 0xff, 0x8c);
    assert_eq!(
        cfg.transcfg(),
        AS_TRANSCFG_PTW_MEMATTR_WB
            | AS_TRANSCFG_PTW_RA
            | AS_TRANSCFG_ADRMODE_AARCH64_4K
            | as_transcfg_ina_bits(55 - 48)
    );

    let coherent = MmuConfig::new(39, 40, true).expect("config");
    assert_eq!(coherent.levels(), 3);
    assert_eq!(coherent.top_level_bits(), 9);
    assert_eq!((coherent.memattr() >> 8) & 0xff, 0x9f);
    assert_eq!((coherent.memattr() >> 24) & 0xff, 0x9c);
    assert_eq!(coherent.transcfg() & AS_TRANSCFG_PTW_SH_OS, AS_TRANSCFG_PTW_SH_OS);
    assert!(MmuConfig::new(4, 40, false).is_err());
    assert!(MmuConfig::new(49, 40, false).is_err());
    assert!(MmuConfig::new(40, 4, false).is_err());
}

#[test]
fn va_allocator_first_fit_alignment_and_bounds() {
    let mut va = VaAllocator::new(1 << 36);
    let a = va.alloc(MALI_MMU_PAGE_SIZE_U64, MALI_MMU_PAGE_SIZE_U64).unwrap();
    assert_eq!(a, 0);
    let b = va.alloc(3 * MALI_MMU_PAGE_SIZE_U64, MALI_MMU_PAGE_SIZE_U64).unwrap();
    assert_eq!(b, MALI_MMU_PAGE_SIZE_U64);
    let aligned = va.alloc(MALI_MMU_PAGE_SIZE_U64, MALI_MMU_BLOCK_2M_SIZE).unwrap();
    assert_eq!(aligned, MALI_MMU_BLOCK_2M_SIZE);
    va.free(a, MALI_MMU_PAGE_SIZE_U64).unwrap();
    let c = va.alloc(MALI_MMU_PAGE_SIZE_U64, MALI_MMU_PAGE_SIZE_U64).unwrap();
    assert_eq!(c, 0);
    assert_eq!(va.alloc(0, MALI_MMU_PAGE_SIZE_U64).unwrap_err(), ERR_MMU_ALIGN);
    assert_eq!(va.alloc(MALI_MMU_PAGE_SIZE_U64, 1234).unwrap_err(), ERR_MMU_ALIGN);
    assert_eq!(va.alloc(1, MALI_MMU_PAGE_SIZE_U64).unwrap_err(), ERR_MMU_ALIGN);
    assert_eq!(va.alloc(1 << 36, MALI_MMU_PAGE_SIZE_U64).unwrap_err(), ERR_MMU_RANGE);
    assert_eq!(va.alloc(1 << 36, 1 << 36).unwrap_err(), ERR_MMU_RANGE);
    assert_eq!(va.free(0, 1).unwrap_err(), ERR_MMU_ALIGN);
    assert_eq!(va.free(1234 * 4096, 4096).unwrap_err(), ERR_MMU_RANGE);
}

#[test]
fn vm_maps_unmaps_reads_back_and_frees_tables() {
    let mut mem = MockMem::new();
    let cfg = MmuConfig::new(48, 40, false).expect("config");
    let mut vm = MaliVm::new(&mut mem, cfg).expect("vm");
    let root = vm.root();
    assert_eq!(root & 0xfff, 0);
    assert_eq!(mem.live_tables(), 1);

    let perms = MmuPerms { write: true, exec: false, cache: true };
    let phys = mem.alloc_pages(3).unwrap();
    let va = vm.map_auto(&mut mem, phys, 3 * 4096, perms).unwrap();
    assert_eq!(va, 0);
    assert_eq!(mem.live_tables(), 4);
    assert!(mem.events().iter().any(|e| matches!(e, Event::TableSync(..))));
    assert!(mem.events().iter().any(|e| matches!(e, Event::PteWrite(..))));
    assert_eq!(vm.mapped_bytes(), 3 * 4096);
    for i in 0..3u64 {
        let t = vm.translate(&mem, va + i * 4096).unwrap().expect("mapped");
        assert_eq!(t.phys, phys + i * 4096);
        assert_eq!(t.perms, perms);
        assert!(!t.block);
        let t_off = vm.translate(&mem, va + i * 4096 + 0x123).unwrap().expect("mapped off");
        assert_eq!(t_off.phys, phys + i * 4096 + 0x123);
    }
    assert!(vm.translate(&mem, va + 0x10000).unwrap().is_none());
    assert_eq!(
        vm.map_pages(&mut mem, va, phys, 4096, perms).unwrap_err(),
        ERR_MMU_MAPPED
    );
    assert_eq!(
        vm.map_pages(&mut mem, 0x100, phys + 0x1000, 4096, perms).unwrap_err(),
        ERR_MMU_ALIGN
    );
    assert_eq!(vm.map_pages(&mut mem, 0, phys + 0x100, 4096, perms).unwrap_err(), ERR_MMU_ALIGN);
    assert_eq!(vm.map_pages(&mut mem, 0, phys, 0, perms).unwrap_err(), ERR_MMU_ALIGN);
    assert_eq!(
        vm.map_pages(&mut mem, cfg.va_limit() - 4096, phys, 8192, perms).unwrap_err(),
        ERR_MMU_RANGE
    );
    assert_eq!(
        vm.map_pages(&mut mem, 0x10000, cfg.pa_limit(), 4096, perms).unwrap_err(),
        ERR_MMU_RANGE
    );

    let block_phys = 0x200_0000u64;
    let block_va = vm.map_2m_block(&mut mem, block_phys, perms).unwrap();
    assert_eq!(block_va, MALI_MMU_BLOCK_2M_SIZE);
    let t = vm.translate(&mem, block_va + 0x1_2345).unwrap().expect("block");
    assert_eq!(t.phys, block_phys + 0x1_2345);
    assert_eq!(t.perms, perms);
    assert!(t.block);
    assert_eq!(
        vm.unmap(&mut mem, block_va + 0x1000, 4096).unwrap_err(),
        ERR_MMU_RANGE
    );
    vm.unmap(&mut mem, block_va, MALI_MMU_BLOCK_2M_SIZE).unwrap();
    assert!(vm.translate(&mem, block_va).unwrap().is_none());

    vm.unmap(&mut mem, va, 3 * 4096).unwrap();
    assert!(vm.translate(&mem, va).unwrap().is_none());
    assert_eq!(vm.mapped_bytes(), 0);
    assert_eq!(mem.live_tables(), 1);
    assert_eq!(vm.unmap(&mut mem, va, 4096).unwrap_err(), ERR_MMU_RANGE);
    assert_eq!(vm.unmap(&mut mem, va + 0x100, 4096).unwrap_err(), ERR_MMU_ALIGN);
    assert_eq!(vm.unmap(&mut mem, va, 0).unwrap_err(), ERR_MMU_ALIGN);

    vm.destroy(&mut mem).unwrap();
    assert_eq!(mem.live_tables(), 0);
    mem.free_pages(phys, 3).unwrap();
}

#[test]
fn vm_table_allocation_failure_rolls_back_and_fixed_va_reservations_work() {
    let mut mem = MockMem::new();
    let cfg = MmuConfig::new(48, 40, false).expect("config");
    let mut vm = MaliVm::new(&mut mem, cfg).expect("vm");
    assert_eq!(mem.live_tables(), 1);
    let phys = mem.alloc_pages(1).unwrap();
    let perms = MmuPerms { write: true, exec: false, cache: true };
    let fail_at = mem.alloc_count() + 2;
    mem.set_fail_alloc_after(Some(fail_at));
    let err = vm.map_auto(&mut mem, phys, 4096, perms).unwrap_err();
    assert_eq!(err, "mock: out of DMA pages");
    mem.set_fail_alloc_after(None);
    assert_eq!(mem.live_tables(), 1);
    assert_eq!(vm.mapped_bytes(), 0);
    let va = vm.map_auto(&mut mem, phys, 4096, perms).unwrap();
    assert_eq!(va, 0);
    vm.unmap(&mut mem, va, 4096).unwrap();

    vm.map_pages(&mut mem, 0x4000_0000, phys, 4096, perms).unwrap();
    assert!(vm.translate(&mem, 0x4000_0000 + 0x55).unwrap().is_some());
    let auto = vm.alloc_va(MALI_MMU_PAGE_SIZE_U64, MALI_MMU_PAGE_SIZE_U64).unwrap();
    assert_eq!(auto, 0);
    vm.free_va(auto, MALI_MMU_PAGE_SIZE_U64).unwrap();
    assert_eq!(
        vm.map_pages(&mut mem, 0x4000_0000, phys, 4096, perms).unwrap_err(),
        ERR_MMU_MAPPED
    );
    vm.unmap(&mut mem, 0x4000_0000, 4096).unwrap();
    vm.destroy(&mut mem).unwrap();
    assert_eq!(mem.live_tables(), 0);
    mem.free_pages(phys, 1).unwrap();
}

#[test]
fn bo_manager_ownership_lifetime_and_readback() {
    let mut mem = MockMem::new();
    let cfg = MmuConfig::new(48, 40, false).expect("config");
    let mut vm = MaliVm::new(&mut mem, cfg).expect("vm");
    let mut bos = BoManager::new();
    let perms = MmuPerms { write: true, exec: false, cache: true };

    let h = bos.alloc(&mut mem, 7, 8192, 4096).unwrap();
    assert_eq!(h.ctx_id, 7);
    assert_eq!(bos.info(7, h).unwrap().size, 8192);
    assert_eq!(bos.live_bos(), 1);
    assert_eq!(bos.context_bos(7), 1);
    assert_eq!(bos.alloc(&mut mem, 0, 4096, 4096).unwrap_err(), ERR_BO_CTX);
    assert_eq!(bos.alloc(&mut mem, 7, 0, 4096).unwrap_err(), ERR_BO_SIZE);
    assert_eq!(bos.alloc(&mut mem, 7, 4096, 0).unwrap_err(), ERR_BO_ALIGN);
    assert_eq!(bos.alloc(&mut mem, 7, 4096, 512).unwrap_err(), ERR_BO_ALIGN);
    assert_eq!(bos.alloc(&mut mem, 7, 100, 4096).unwrap_err(), ERR_BO_SIZE);
    assert_eq!(bos.alloc(&mut mem, 7, MAX_BO_BYTES + 4096, 4096).unwrap_err(), ERR_BO_SIZE);
    assert_eq!(bos.info(8, h).unwrap_err(), ERR_BO_OWNER);

    let data = [0xde, 0xad, 0xbe, 0xef];
    bos.write(&mut mem, 7, h, 0, &data).unwrap();
    let mut out = [0u8; 4];
    bos.read(&mut mem, 7, h, 0, &mut out).unwrap();
    assert_eq!(out, data);
    assert_eq!(bos.write(&mut mem, 7, h, 8189, &data).unwrap_err(), ERR_BO_SIZE);
    assert_eq!(bos.write(&mut mem, 7, h, u64::MAX - 1, &data).unwrap_err(), ERR_BO_SIZE);
    assert_eq!(bos.write(&mut mem, 8, h, 0, &data).unwrap_err(), ERR_BO_OWNER);

    let va = bos.map(&mut vm, &mut mem, 7, h, perms).unwrap();
    assert_eq!(bos.info(7, h).unwrap().gpu_va, Some(va));
    let t = vm.translate(&mem, va + 4).unwrap().unwrap();
    assert_eq!(t.phys & 0xfff, 4);
    assert_eq!(bos.map(&mut vm, &mut mem, 7, h, perms).unwrap_err(), ERR_BO_MAPPED);
    bos.unmap(&mut vm, &mut mem, 7, h).unwrap();
    assert_eq!(bos.unmap(&mut vm, &mut mem, 7, h).unwrap_err(), ERR_BO_UNMAPPED);
    assert!(vm.translate(&mem, va).unwrap().is_none());
    assert_eq!(bos.info(7, h).unwrap().gpu_va, None);

    let h2 = bos.retain(7, h).unwrap();
    assert_eq!(h2, h);
    assert_eq!(bos.info(7, h).unwrap().refs, 2);
    bos.release(&mut vm, &mut mem, 7, h).unwrap();
    assert_eq!(bos.info(7, h).unwrap().refs, 1);
    assert_eq!(bos.live_bos(), 1);
    bos.release(&mut vm, &mut mem, 7, h).unwrap();
    assert_eq!(bos.live_bos(), 0);
    assert_eq!(bos.info(7, h).unwrap_err(), ERR_BO_STALE);
    assert_eq!(bos.release(&mut vm, &mut mem, 7, h).unwrap_err(), ERR_BO_STALE);
    assert_eq!(bos.write(&mut mem, 7, h, 0, &data).unwrap_err(), ERR_BO_STALE);
    vm.destroy(&mut mem).unwrap();
    assert_eq!(mem.live_tables(), 0);
    assert_eq!(mem.live_allocations(), 0);
}

#[test]
fn bo_manager_alignment_bounds_and_context_teardown() {
    let mut mem = MockMem::new();
    let cfg = MmuConfig::new(48, 40, false).expect("config");
    let mut vm = MaliVm::new(&mut mem, cfg).expect("vm");
    let mut bos = BoManager::new();
    let perms = MmuPerms { write: true, exec: false, cache: true };

    let aligned = bos.alloc(&mut mem, 1, 4096, 8192).unwrap();
    let info = bos.info(1, aligned).unwrap();
    assert_eq!(info.align, 8192);
    let phys = bos.physical(1, aligned).unwrap();
    assert_eq!(phys % 8192, 0);
    let va = bos.map(&mut vm, &mut mem, 1, aligned, perms).unwrap();
    assert!(vm.translate(&mem, va).unwrap().is_some());
    let b = bos.alloc(&mut mem, 2, 4096, 4096).unwrap();
    bos.write(&mut mem, 2, b, 0, &[1, 2, 3, 4]).unwrap();

    let before_allocs = mem.live_allocations();
    bos.teardown_context(&mut vm, &mut mem, 1).unwrap();
    assert_eq!(bos.context_bos(1), 0);
    assert_eq!(bos.live_bos(), 1);
    assert!(vm.translate(&mem, va).unwrap().is_none());
    assert!(mem.live_allocations() < before_allocs);
    assert_eq!(bos.info(1, aligned).unwrap_err(), ERR_BO_STALE);
    assert_eq!(bos.info(2, b).unwrap().size, 4096);
    let new_h = bos.alloc(&mut mem, 1, 4096, 4096).unwrap();
    assert_ne!(new_h.generation, aligned.generation);
    assert_eq!(bos.info(1, aligned).unwrap_err(), ERR_BO_STALE);
    assert_eq!(bos.info(1, new_h).unwrap().size, 4096);
    bos.teardown_context(&mut vm, &mut mem, 2).unwrap();
    vm.destroy(&mut mem).unwrap();
    bos.teardown_context(&mut vm, &mut mem, 1).unwrap();
    assert_eq!(mem.live_allocations(), 0);
    assert_eq!(mem.live_tables(), 0);
}

#[test]
fn as_register_programming_and_fault_decode() {
    let regs = MockRegs::new();
    let cfg = MmuConfig::new(48, 40, false).unwrap();
    let mut mmu = MaliMmu::new(cfg, 0x0f).unwrap();
    let as_id = mmu.alloc_as().unwrap();
    assert_eq!(as_id, 1);
    assert_eq!(mmu.free_as_count(), 2);
    let root = 0x5000_0000u64;
    mmu.enable_as(&regs, as_id, root).unwrap();
    let base = MMU_AS_CONTROL_BASE + as_id as usize * MMU_AS_STRIDE;
    assert_eq!(regs.read_reg(base + AS_TRANSTAB), root as u32);
    assert_eq!(regs.read_reg(base + AS_TRANSTAB + 4), (root >> 32) as u32);
    assert_eq!(regs.read_reg(base + AS_TRANSCFG), cfg.transcfg() as u32);
    assert_eq!(regs.read_reg(base + AS_MEMATTR), cfg.memattr() as u32);
    assert!(regs.write_log().iter().any(|&(o, v)| o == base + AS_COMMAND && v == AS_COMMAND_UPDATE));
    assert!(regs.write_log().iter().any(|&(o, v)| o == MMU_INT_MASK && v & (1 << as_id) != 0));
    mmu.disable_as(&regs, as_id).unwrap();
    assert_eq!(regs.read_reg(base + AS_TRANSTAB), 0);
    assert_eq!(regs.read_reg(base + AS_TRANSCFG) as u64, AS_TRANSCFG_ADRMODE_UNMAPPED);
    assert!(regs.write_log().iter().any(|&(o, v)| o == GPU_CMD && (v & 0xff) == 4));
    mmu.free_as(as_id);
    assert_eq!(mmu.alloc_as().unwrap(), 1);

    regs.set_as_stuck(true);
    assert_eq!(mmu.enable_as(&regs, 1, root).unwrap_err(), crate::gpu::mali::ERR_GPU_TIMEOUT);
    regs.set_as_stuck(false);
    let raw = 0x0005_033c;
    assert_eq!(decode_as_fault_status(raw), Some(MmuFaultAccess::Write));
    let fault = decode_mmu_fault(2, raw, 0xdead_0000).unwrap();
    assert_eq!(fault.as_id, 2);
    assert_eq!(fault.exception, 0x3c);
    assert_eq!(fault.access, MmuFaultAccess::Write);
    assert_eq!(fault.source_id, 5);
    assert_eq!(fault.address, 0xdead_0000);
    let base2 = MMU_AS_CONTROL_BASE + 2 * MMU_AS_STRIDE;
    regs.write32(base2 + AS_FAULTSTATUS, raw);
    regs.write32(base2 + AS_FAULTADDRESS, 0xdead_0000);
    regs.write32(base2 + AS_FAULTADDRESS + 4, 0);
    let as_mmu = MaliMmu::new(cfg, 0x0f).unwrap();
    let f = as_mmu.read_as_fault(&regs, 2).unwrap().unwrap();
    assert_eq!(f, fault);
    assert!(as_mmu.read_as_fault(&regs, 3).unwrap().is_none());
}
