//! Host tests for the Mali-G610 Panthor CSF core and `#G/mali` backend seam.
//!
//! A shared mock implements `MaliMmio`, `MaliDma + MaliPageTables` and
//! `MaliPlatform`.  Its firmware model walks the real LPAE page tables written
//! by the driver, fills the firmware interface control block on MCU boot, and
//! executes the Valhall CS job instructions placed in ring buffers so job
//! completion updates the GPU timeline sync object.

use core::sync::atomic::Ordering;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::vec;
use std::vec::Vec;

use port::devgpu::{MaliBackend, MaliInfo, MaliStats};
use port::Result;

use super::mali::*;
use super::mali_csf::*;
use super::mali_mmu::{
    AS_COMMAND, AS_COMMAND_UPDATE, AS_FAULTADDRESS, AS_FAULTSTATUS, AS_TRANSTAB,
    MALI_MMU_PT_ENTRIES,
};

const MOCK_GPU_ID: u32 = 0xA867_0000;
const MOCK_MMU_FEATURES: u32 = 48 | (40 << 8);
const MOCK_AS_PRESENT: u32 = 0x0f;
const MOCK_CS_FEATURES: u32 = 0x0007_081f; // 32 work regs, 8 scoreboards, compute/fragment/tiler

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlatformEvent {
    Power,
    Clocks,
    Resets,
    AssertResets,
    DisableClocks,
    DisablePower,
}

struct MockState {
    regs: BTreeMap<usize, u32>,
    pages: BTreeMap<u64, Vec<u8>>,
    next_phys: u64,
    allocations: BTreeMap<u64, usize>,
    platform_events: Vec<PlatformEvent>,
    mmio_accesses: usize,
    mmio_writes: Vec<(usize, u32)>,
    dma_sync_device: usize,
    dma_sync_cpu: usize,
    page_table_syncs: usize,

    boot_ok: bool,
    handshake_stuck: bool,
    ack_stuck: bool,
    complete_jobs: bool,
    consume_without_complete: bool,
    raise_progress_timeout: bool,
    firmware_booted: bool,
    shared_pa: Option<u64>,
    glb_in_pa: u64,
    glb_out_pa: u64,
    csg_in_pa: Vec<u64>,
    csg_out_pa: Vec<u64>,
    cs_in_pa: Vec<Vec<u64>>,
    cs_out_pa: Vec<Vec<u64>>,
    last_doorbell: Option<u32>,
    executed_jobs: usize,
    last_ring_words: Vec<u64>,
}

#[derive(Clone)]
struct MockDev {
    st: Rc<RefCell<MockState>>,
}

#[derive(Clone)]
struct MockMmio {
    st: Rc<RefCell<MockState>>,
}

#[derive(Clone)]
struct MockMem {
    st: Rc<RefCell<MockState>>,
}

#[derive(Clone)]
struct MockPlatform {
    st: Rc<RefCell<MockState>>,
}

impl MockState {
    fn new() -> Self {
        let mut regs = BTreeMap::new();
        regs.insert(GPU_ID, MOCK_GPU_ID);
        regs.insert(GPU_MMU_FEATURES, MOCK_MMU_FEATURES);
        regs.insert(GPU_AS_PRESENT, MOCK_AS_PRESENT);
        regs.insert(GPU_SHADER_PRESENT, 0b1111);
        regs.insert(GPU_SHADER_PRESENT + 4, 0);
        regs.insert(GPU_TILER_PRESENT, 1);
        regs.insert(GPU_L2_PRESENT, 1);
        regs.insert(GPU_L2_FEATURES, 0x30);
        regs.insert(GPU_MEM_FEATURES, 0);
        regs.insert(GPU_CORE_FEATURES, 0);
        regs.insert(GPU_TILER_FEATURES, 0);
        regs.insert(GPU_COHERENCY_FEATURES, 0);
        regs.insert(GPU_REVID, 0);
        regs.insert(GPU_CSF_ID, 2);
        Self {
            regs,
            pages: BTreeMap::new(),
            next_phys: 0x1000_0000,
            allocations: BTreeMap::new(),
            platform_events: Vec::new(),
            mmio_accesses: 0,
            mmio_writes: Vec::new(),
            dma_sync_device: 0,
            dma_sync_cpu: 0,
            page_table_syncs: 0,
            boot_ok: true,
            handshake_stuck: false,
            ack_stuck: false,
            complete_jobs: true,
            consume_without_complete: false,
            raise_progress_timeout: false,
            firmware_booted: false,
            shared_pa: None,
            glb_in_pa: 0,
            glb_out_pa: 0,
            csg_in_pa: Vec::new(),
            csg_out_pa: Vec::new(),
            cs_in_pa: Vec::new(),
            cs_out_pa: Vec::new(),
            last_doorbell: None,
            executed_jobs: 0,
            last_ring_words: Vec::new(),
        }
    }

    fn reg32(&self, off: usize) -> u32 {
        self.regs.get(&off).copied().unwrap_or(0)
    }

    fn reg64(&self, off: usize) -> u64 {
        self.reg32(off) as u64 | ((self.reg32(off + 4) as u64) << 32)
    }

    fn set_reg32(&mut self, off: usize, val: u32) {
        self.regs.insert(off, val);
    }

    fn set_reg64(&mut self, off: usize, val: u64) {
        self.regs.insert(off, val as u32);
        self.regs.insert(off + 4, (val >> 32) as u32);
    }

    fn read_u64_mem(&self, phys: u64) -> u64 {
        let mut b = [0u8; 8];
        for (i, slot) in b.iter_mut().enumerate() {
            let addr = phys + i as u64;
            let page = addr & !0xfff;
            let off = (addr & 0xfff) as usize;
            *slot = self.pages.get(&page).expect("mock page")[off];
        }
        u64::from_le_bytes(b)
    }

    fn write_u64_mem(&mut self, phys: u64, val: u64) {
        let bytes = val.to_le_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            let addr = phys + i as u64;
            let page = addr & !0xfff;
            let off = (addr & 0xfff) as usize;
            self.pages.get_mut(&page).expect("mock page")[off] = b;
        }
    }

    fn read_u32_mem(&self, phys: u64) -> u32 {
        let mut b = [0u8; 4];
        for (i, slot) in b.iter_mut().enumerate() {
            let addr = phys + i as u64;
            let page = addr & !0xfff;
            let off = (addr & 0xfff) as usize;
            *slot = self.pages.get(&page).expect("mock page")[off];
        }
        u32::from_le_bytes(b)
    }

    fn write_u32_mem(&mut self, phys: u64, val: u32) {
        let bytes = val.to_le_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            let addr = phys + i as u64;
            let page = addr & !0xfff;
            let off = (addr & 0xfff) as usize;
            self.pages.get_mut(&page).expect("mock page")[off] = b;
        }
    }

    fn alloc_pages(&mut self, pages: usize) -> Result<u64> {
        assert!(pages > 0);
        let base = self.next_phys;
        self.next_phys += (pages as u64) * 4096;
        for p in 0..pages {
            self.pages.insert(base + (p as u64) * 4096, vec![0u8; 4096]);
        }
        self.allocations.insert(base, pages);
        Ok(base)
    }

    fn free_pages(&mut self, phys: u64, pages: usize) -> Result<()> {
        if self.allocations.remove(&phys) != Some(pages) {
            return Err("mock: bad free");
        }
        for p in 0..pages {
            if self.pages.remove(&(phys + (p as u64) * 4096)).is_none() {
                return Err("mock: double free");
            }
        }
        Ok(())
    }

    /// Walk 4-level 48-bit LPAE page tables from a root physical address.
    fn translate(&self, root: u64, va: u64) -> Option<u64> {
        const ADDR: u64 = 0x0000_ffff_ffff_f000;
        let mut table = root;
        for level in 0..3usize {
            let shift = 12 + 9 * (3 - level) as u32;
            let idx = ((va >> shift) & 0x1ff) as usize;
            let pte = self.read_u64_mem(table + (idx as u64) * 8);
            if pte == 0 {
                return None;
            }
            let ty = pte & 3;
            if level == 2 {
                if ty == 1 {
                    let base = pte & ADDR;
                    return Some(base + (va & 0x1f_ffff));
                }
                if ty != 3 {
                    return None;
                }
                table = pte & ADDR;
                let idx3 = ((va >> 12) & 0x1ff) as usize;
                let pte3 = self.read_u64_mem(table + (idx3 as u64) * 8);
                if pte3 == 0 || pte3 & 3 != 3 {
                    return None;
                }
                return Some((pte3 & ADDR) | (va & 0xfff));
            }
            if ty != 3 {
                return None;
            }
            table = pte & ADDR;
        }
        None
    }

    fn firmware_boot_handshake(&mut self) {
        if !self.boot_ok || self.handshake_stuck {
            if !self.boot_ok {
                self.set_reg32(MCU_STATUS, MCU_STATUS_FATAL);
            }
            return;
        }
        let root = self.reg64(MMU_AS_CONTROL_BASE + AS_TRANSTAB);
        let Some(shared_pa) = self.translate(root, CSF_MCU_SHARED_REGION_START as u64) else {
            return;
        };
        self.shared_pa = Some(shared_pa);
        let base_va = CSF_MCU_SHARED_REGION_START;
        let group_num = 3u32;
        let stream_num = 8u32;
        let group_stride = 0x2000u32;
        let stream_stride = 0x200u32;
        // Global control interface.
        self.write_u32_mem(shared_pa, CSF_IFACE_VERSION_4_1_0);
        self.write_u32_mem(shared_pa + 0x04, 0x1);
        self.write_u32_mem(shared_pa + 0x08, base_va + 0x100);
        self.write_u32_mem(shared_pa + 0x0c, base_va + 0x200);
        self.write_u32_mem(shared_pa + 0x10, group_num);
        self.write_u32_mem(shared_pa + 0x14, group_stride);
        self.write_u32_mem(shared_pa + 0x18, 0);
        self.write_u32_mem(shared_pa + 0x1c, 0);
        self.glb_in_pa = shared_pa + 0x100;
        self.glb_out_pa = shared_pa + 0x200;
        self.csg_in_pa.clear();
        self.csg_out_pa.clear();
        self.cs_in_pa.clear();
        self.cs_out_pa.clear();
        for csg in 0..group_num {
            let csg_off = CSF_GROUP_CONTROL_OFFSET + csg * group_stride;
            let csg_ctrl_pa = shared_pa + csg_off as u64;
            let csg_in_va = base_va + csg_off + 0x100;
            let csg_out_va = base_va + csg_off + 0x160;
            self.write_u32_mem(csg_ctrl_pa, 0);
            self.write_u32_mem(csg_ctrl_pa + 0x04, csg_in_va);
            self.write_u32_mem(csg_ctrl_pa + 0x08, csg_out_va);
            self.write_u32_mem(csg_ctrl_pa + 0x0c, 0x1234);
            self.write_u32_mem(csg_ctrl_pa + 0x10, 0x800);
            self.write_u32_mem(csg_ctrl_pa + 0x14, stream_num);
            self.write_u32_mem(csg_ctrl_pa + 0x18, stream_stride);
            self.csg_in_pa.push(shared_pa + csg_off as u64 + 0x100);
            self.csg_out_pa.push(shared_pa + csg_off as u64 + 0x160);
            let mut ins = Vec::new();
            let mut outs = Vec::new();
            for cs in 0..stream_num {
                let slot_off = csg_off + CSF_STREAM_CONTROL_OFFSET + cs * stream_stride;
                let cs_ctrl_pa = shared_pa + slot_off as u64;
                let cs_in_va = base_va + slot_off + 0x10;
                let cs_out_va = base_va + slot_off + 0x70;
                self.write_u32_mem(cs_ctrl_pa, MOCK_CS_FEATURES);
                self.write_u32_mem(cs_ctrl_pa + 0x04, cs_in_va);
                self.write_u32_mem(cs_ctrl_pa + 0x08, cs_out_va);
                ins.push(shared_pa + slot_off as u64 + 0x10);
                outs.push(shared_pa + slot_off as u64 + 0x70);
            }
            self.cs_in_pa.push(ins);
            self.cs_out_pa.push(outs);
        }
        self.firmware_booted = true;
        self.set_reg32(MCU_STATUS, MCU_STATUS_ENABLED);
        let raw = self.reg32(JOB_INT_RAWSTAT) | JOB_INT_GLOBAL_IF;
        self.set_reg32(JOB_INT_RAWSTAT, raw);
    }

    fn firmware_doorbell(&mut self, id: u32) {
        self.last_doorbell = Some(id);
        if !self.firmware_booted {
            return;
        }
        // Acknowledge host->FW requests by mirroring input req/doorbell bits.
        if !self.ack_stuck {
            let glb_req = self.read_u32_mem(self.glb_in_pa + (CSF_GLB_INPUT_REQ as u64));
            let glb_db = self.read_u32_mem(self.glb_in_pa + (CSF_GLB_INPUT_DOORBELL_REQ as u64));
            self.write_u32_mem(self.glb_out_pa + (CSF_GLB_OUTPUT_ACK as u64), glb_req);
            self.write_u32_mem(self.glb_out_pa + (CSF_GLB_OUTPUT_DOORBELL_ACK as u64), glb_db);
        }
        for csg in 0..self.csg_in_pa.len() {
            let in_pa = self.csg_in_pa[csg];
            let out_pa = self.csg_out_pa[csg];
            if !self.ack_stuck {
                let req = self.read_u32_mem(in_pa + (CSF_CSG_INPUT_REQ as u64));
                let db = self.read_u32_mem(in_pa + (CSF_CSG_INPUT_DOORBELL_REQ as u64));
                self.write_u32_mem(out_pa + (CSF_CSG_OUTPUT_ACK as u64), req);
                self.write_u32_mem(out_pa + (CSF_CSG_OUTPUT_DOORBELL_ACK as u64), db);
            }
            if !self.cs_in_pa.is_empty() && !self.cs_out_pa.is_empty() {
                for cs in 0..self.cs_in_pa[csg].len() {
                    let cin = self.cs_in_pa[csg][cs];
                    let cout = self.cs_out_pa[csg][cs];
                    if !self.ack_stuck {
                        let req = self.read_u32_mem(cin + (CS_INPUT_REQ as u64));
                        self.write_u32_mem(cout + (CS_OUTPUT_ACK as u64), req & CS_REQ_MASK);
                    }
                }
            }
        }
        if id == 0 {
            return;
        }
        let csg_id = (id - 1) as usize;
        if csg_id >= self.csg_in_pa.len() {
            return;
        }
        let cin = self.cs_in_pa[csg_id][0];
        let csg_in = self.csg_in_pa[csg_id];
        let csg_out = self.csg_out_pa[csg_id];
        let ring_base = self.read_u64_mem(cin + (CS_INPUT_RINGBUF_BASE as u64));
        let ring_size = self.read_u32_mem(cin + (CS_INPUT_RINGBUF_SIZE as u64)) as u64;
        let iface_in_va = self.read_u64_mem(cin + (CS_INPUT_RINGBUF_INPUT as u64));
        let iface_out_va = self.read_u64_mem(cin + (CS_INPUT_RINGBUF_OUTPUT as u64));
        let mcu_root = self.reg64(MMU_AS_CONTROL_BASE + AS_TRANSTAB);
        let Some(iface_in_pa) = self.translate(mcu_root, iface_in_va) else {
            return;
        };
        let Some(iface_out_pa) = self.translate(mcu_root, iface_out_va) else {
            return;
        };
        let insert = self.read_u64_mem(iface_in_pa + (RINGBUF_INPUT_INSERT as u64));
        let extract = self.read_u64_mem(iface_out_pa + (RINGBUF_OUTPUT_EXTRACT as u64));
        if insert <= extract {
            return;
        }
        let as_id = self.read_u32_mem(csg_in + (CSF_CSG_INPUT_CONFIG as u64)) as usize;
        let ctx_root = self.reg64(MMU_AS_CONTROL_BASE + as_id * MMU_AS_STRIDE + AS_TRANSTAB);
        if self.consume_without_complete {
            self.write_u64_mem(iface_out_pa + (RINGBUF_OUTPUT_EXTRACT as u64), insert);
            let raw = self.reg32(JOB_INT_RAWSTAT) | (1 << csg_id);
            self.set_reg32(JOB_INT_RAWSTAT, raw);
            return;
        }
        if !self.complete_jobs {
            if self.raise_progress_timeout {
                let req = self.read_u32_mem(csg_in + (CSF_CSG_INPUT_REQ as u64));
                let ack = self.read_u32_mem(csg_out + (CSF_CSG_OUTPUT_ACK as u64));
                let bit = CSG_PROGRESS_TIMER_EVENT;
                let new_ack = if req & bit != 0 { ack & !bit } else { ack | bit };
                self.write_u32_mem(csg_out + (CSF_CSG_OUTPUT_ACK as u64), new_ack);
                let raw = self.reg32(JOB_INT_RAWSTAT) | (1 << csg_id);
                self.set_reg32(JOB_INT_RAWSTAT, raw);
            }
            return;
        }
        let mut regs = [0u64; 256];
        let mut off = extract;
        let mut count = 0usize;
        while off < insert {
            let va = ring_base + (off % ring_size);
            let Some(phys) = self.translate(ctx_root, va) else {
                return;
            };
            let instr = self.read_u64_mem(phys);
            if count < 64 {
                self.last_ring_words.push(instr);
            }
            match opcode_of(instr) {
                1 => {
                    let dest = ((instr >> 48) & 0xff) as usize;
                    regs[dest] = instr & 0x0000_ffff_ffff_ffff;
                }
                2 => {
                    let dest = ((instr >> 48) & 0xff) as usize;
                    regs[dest] = instr & 0xffff_ffff;
                }
                51 => {
                    let addr_reg = ((instr >> 40) & 0xff) as usize;
                    let data_reg = ((instr >> 32) & 0xff) as usize;
                    let addr = regs[addr_reg];
                    let add = regs[data_reg];
                    if let Some(paddr) = self.translate(ctx_root, addr) {
                        let old = self.read_u64_mem(paddr);
                        self.write_u64_mem(paddr, old.wrapping_add(add));
                    }
                }
                _ => {}
            }
            off += 8;
            count += 1;
        }
        self.write_u64_mem(iface_out_pa + (RINGBUF_OUTPUT_EXTRACT as u64), insert);
        self.executed_jobs += 1;
        let raw = self.reg32(JOB_INT_RAWSTAT) | (1 << csg_id);
        self.set_reg32(JOB_INT_RAWSTAT, raw);
    }
}

fn opcode_of(instr: u64) -> u8 {
    (instr >> 56) as u8
}

impl MaliMmio for MockMmio {
    fn read32(&self, off: usize) -> u32 {
        let mut st = self.st.borrow_mut();
        st.mmio_accesses += 1;
        st.reg32(off)
    }

    fn write32(&self, off: usize, val: u32) {
        let mut st = self.st.borrow_mut();
        st.mmio_accesses += 1;
        st.mmio_writes.push((off, val));
        match off {
            L2_PWRON => {
                if val & 1 != 0 {
                    st.set_reg64(L2_READY, 1);
                }
                st.set_reg32(off, val);
            }
            GPU_CMD => {
                let raw = st.reg32(GPU_INT_RAWSTAT)
                    | if val == GPU_SOFT_RESET {
                        GPU_IRQ_RESET_COMPLETED
                    } else if (val & 0xff) == 4 {
                        GPU_IRQ_CLEAN_CACHES_COMPLETED
                    } else {
                        0
                    };
                st.set_reg32(GPU_INT_RAWSTAT, raw);
                st.set_reg32(off, val);
            }
            GPU_INT_CLEAR => {
                let raw = st.reg32(GPU_INT_RAWSTAT) & !val;
                st.set_reg32(GPU_INT_RAWSTAT, raw);
            }
            JOB_INT_CLEAR => {
                let raw = st.reg32(JOB_INT_RAWSTAT) & !val;
                st.set_reg32(JOB_INT_RAWSTAT, raw);
            }
            MMU_INT_CLEAR => {
                let raw = st.reg32(MMU_INT_RAWSTAT) & !val;
                st.set_reg32(MMU_INT_RAWSTAT, raw);
            }
            MCU_CONTROL => {
                st.set_reg32(off, val);
                match val {
                    MCU_CONTROL_AUTO => st.firmware_boot_handshake(),
                    MCU_CONTROL_DISABLE => {
                        st.firmware_booted = false;
                        st.set_reg32(MCU_STATUS, MCU_STATUS_DISABLED);
                    }
                    _ => {}
                }
            }
            _ if off >= CSF_DOORBELL_BASE
                && (off - CSF_DOORBELL_BASE).is_multiple_of(CSF_DOORBELL_STRIDE) =>
            {
                let id = ((off - CSF_DOORBELL_BASE) / CSF_DOORBELL_STRIDE) as u32;
                if val == 1 {
                    st.firmware_doorbell(id);
                }
            }
            _ => {
                st.set_reg32(off, val);
            }
        }
    }
}

impl MaliDma for MockMem {
    fn alloc_pages(&mut self, pages: usize) -> Result<u64> {
        self.st.borrow_mut().alloc_pages(pages)
    }

    fn free_pages(&mut self, phys: u64, pages: usize) -> Result<()> {
        self.st.borrow_mut().free_pages(phys, pages)
    }

    fn write(&mut self, phys: u64, offset: usize, data: &[u8]) -> Result<()> {
        let mut st = self.st.borrow_mut();
        let start = phys.checked_add(offset as u64).ok_or("mock: overflow")?;
        for (i, &b) in data.iter().enumerate() {
            let addr = start + i as u64;
            let page = addr & !0xfff;
            let off = (addr & 0xfff) as usize;
            let Some(p) = st.pages.get_mut(&page) else {
                return Err("mock: write unmapped page");
            };
            p[off] = b;
        }
        Ok(())
    }

    fn read(&mut self, phys: u64, offset: usize, out: &mut [u8]) -> Result<()> {
        let st = self.st.borrow();
        let start = phys.checked_add(offset as u64).ok_or("mock: overflow")?;
        for (i, slot) in out.iter_mut().enumerate() {
            let addr = start + i as u64;
            let page = addr & !0xfff;
            let off = (addr & 0xfff) as usize;
            let Some(p) = st.pages.get(&page) else {
                return Err("mock: read unmapped page");
            };
            *slot = p[off];
        }
        Ok(())
    }

    fn sync_for_device(&mut self, _phys: u64, _len: usize) {
        self.st.borrow_mut().dma_sync_device += 1;
    }

    fn sync_for_cpu(&mut self, _phys: u64, _len: usize) {
        self.st.borrow_mut().dma_sync_cpu += 1;
    }

    fn fence(&mut self, _order: Ordering) {}
}

impl MaliPageTables for MockMem {
    fn alloc_table(&mut self) -> Result<u64> {
        let phys = self.st.borrow_mut().alloc_pages(1)?;
        Ok(phys)
    }

    fn free_table(&mut self, phys: u64) -> Result<()> {
        self.st.borrow_mut().free_pages(phys, 1)
    }

    fn read_pte(&self, table: u64, index: usize) -> Result<u64> {
        if index >= MALI_MMU_PT_ENTRIES {
            return Err("mock: pte index");
        }
        let st = self.st.borrow();
        Ok(st.read_u64_mem(table + (index as u64) * 8))
    }

    fn write_pte(&mut self, table: u64, index: usize, pte: u64) -> Result<()> {
        if index >= MALI_MMU_PT_ENTRIES {
            return Err("mock: pte index");
        }
        let mut st = self.st.borrow_mut();
        if !st.pages.contains_key(&((table + (index as u64) * 8) & !0xfff)) {
            return Err("mock: write unknown table");
        }
        st.write_u64_mem(table + (index as u64) * 8, pte);
        Ok(())
    }

    fn sync_table(&mut self, _table: u64, _first: usize, _count: usize) {
        self.st.borrow_mut().page_table_syncs += 1;
    }

    fn fence(&mut self, _order: Ordering) {}
}

impl MaliPlatform for MockPlatform {
    fn enable_power(&mut self) -> Result<()> {
        self.st.borrow_mut().platform_events.push(PlatformEvent::Power);
        Ok(())
    }
    fn enable_clocks(&mut self) -> Result<()> {
        self.st.borrow_mut().platform_events.push(PlatformEvent::Clocks);
        Ok(())
    }
    fn deassert_resets(&mut self) -> Result<()> {
        self.st.borrow_mut().platform_events.push(PlatformEvent::Resets);
        Ok(())
    }
    fn assert_resets(&mut self) -> Result<()> {
        self.st.borrow_mut().platform_events.push(PlatformEvent::AssertResets);
        Ok(())
    }
    fn disable_clocks(&mut self) -> Result<()> {
        self.st.borrow_mut().platform_events.push(PlatformEvent::DisableClocks);
        Ok(())
    }
    fn disable_power(&mut self) -> Result<()> {
        self.st.borrow_mut().platform_events.push(PlatformEvent::DisablePower);
        Ok(())
    }
}

struct Harness {
    mmio: MockMmio,
    dma: MockMem,
    platform: MockPlatform,
    dev: MockDev,
}

impl Harness {
    fn new() -> Self {
        let state = Rc::new(RefCell::new(MockState::new()));
        Self {
            mmio: MockMmio { st: Rc::clone(&state) },
            dma: MockMem { st: Rc::clone(&state) },
            platform: MockPlatform { st: Rc::clone(&state) },
            dev: MockDev { st: Rc::clone(&state) },
        }
    }
}

fn build_csf_firmware() -> Vec<u8> {
    let mut buf = vec![0u8; MALI_CSF_FIRMWARE_SIZE];
    let mut header = Vec::new();
    header.extend_from_slice(&CSF_FW_BINARY_HEADER_MAGIC.to_le_bytes());
    header.push(2);
    header.push(0);
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&0xdead_beefu32.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&(buf.len() as u32).to_le_bytes());
    assert_eq!(header.len(), CSF_FW_HEADER_SIZE);
    let mut body = Vec::new();
    let code_offset = 0x100u32;
    let code_len = 0x1000u32;
    let code_entry_size = 32u32;
    body.extend_from_slice(
        &(CSF_FW_BINARY_ENTRY_TYPE_IFACE | (code_entry_size << 8)).to_le_bytes(),
    );
    body.extend_from_slice(&(CSF_FW_BINARY_IFACE_ENTRY_RD | CSF_FW_BINARY_IFACE_ENTRY_EX).to_le_bytes());
    body.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&code_len.to_le_bytes());
    body.extend_from_slice(&code_offset.to_le_bytes());
    body.extend_from_slice(&(code_offset + code_len).to_le_bytes());
    body.extend_from_slice(b"code");
    body.resize(code_entry_size as usize, 0);

    let shared_va = CSF_MCU_SHARED_REGION_START;
    let shared_len = 0x10000u32;
    let shared_data_offset = 0x2000u32;
    let shared_data_len = 0x100u32;
    let shared_entry_start = body.len();
    let shared_entry_size = 32u32;
    body.extend_from_slice(
        &(CSF_FW_BINARY_ENTRY_TYPE_IFACE | (shared_entry_size << 8)).to_le_bytes(),
    );
    body.extend_from_slice(
        &(CSF_FW_BINARY_IFACE_ENTRY_RD
            | CSF_FW_BINARY_IFACE_ENTRY_WR
            | CSF_FW_BINARY_IFACE_ENTRY_SHARED
            | CSF_FW_BINARY_IFACE_ENTRY_ZERO)
            .to_le_bytes(),
    );
    body.extend_from_slice(&shared_va.to_le_bytes());
    body.extend_from_slice(&(shared_va + shared_len).to_le_bytes());
    body.extend_from_slice(&shared_data_offset.to_le_bytes());
    body.extend_from_slice(&(shared_data_offset + shared_data_len).to_le_bytes());
    body.extend_from_slice(b"shared");
    body.resize(shared_entry_start + shared_entry_size as usize, 0);

    let total = header.len() + body.len();
    header[16..20].copy_from_slice(&(total as u32).to_le_bytes());
    buf[..header.len()].copy_from_slice(&header);
    buf[header.len()..header.len() + body.len()].copy_from_slice(&body);
    buf
}

fn make_csf(h: &Harness) -> MaliCsf<MockMmio, MockMem, MockPlatform> {
    MaliCsf::new(h.mmio.clone(), h.dma.clone(), h.platform.clone())
}

fn boot(_h: &Harness, csf: &mut MaliCsf<MockMmio, MockMem, MockPlatform>) {
    let fw = build_csf_firmware();
    let digest = sha256(&fw);
    csf.boot_with_digest(&fw, &digest).expect("boot");
}

#[test]
fn bad_or_missing_firmware_fails_before_touching_hardware() {
    let h = Harness::new();
    let mut csf = make_csf(&h);
    assert_eq!(csf.boot(&[]).unwrap_err(), ERR_FW_MISSING);
    assert_eq!(csf.boot(&build_csf_firmware()).unwrap_err(), ERR_FW_HASH_MISMATCH);
    let mut truncated = build_csf_firmware();
    truncated.truncate(MALI_CSF_FIRMWARE_SIZE - 1);
    let digest = sha256(&build_csf_firmware());
    assert_eq!(csf.boot_with_digest(&truncated, &digest).unwrap_err(), ERR_FW_TRUNCATED);
    assert!(!csf.booted());
    let st = h.dev.st.borrow();
    assert!(st.platform_events.is_empty());
    assert_eq!(st.mmio_accesses, 0);
    drop(st);
    let backend: &mut dyn MaliBackend = &mut csf;
    assert_eq!(backend.info().unwrap_err(), ERR_NOT_BOOTED);
    assert_eq!(backend.stats(), MaliStats::default());
    assert_eq!(backend.alloc_blob(1, 1, 4096).unwrap_err(), ERR_NOT_BOOTED);
    assert_eq!(backend.submit(1, 1, &[0x11, 0, 0, 0]).unwrap_err(), ERR_NOT_BOOTED);
}

#[test]
fn boot_handshake_programs_platform_mmu_and_interfaces() {
    let h = Harness::new();
    let mut csf = make_csf(&h);
    boot(&h, &mut csf);
    assert!(csf.booted());
    assert_eq!(csf.group_count(), 3);
    assert_eq!(csf.streams_per_group(), 8);
    assert_eq!(csf.interface_version(), CSF_IFACE_VERSION_4_1_0);
    {
        let st = h.dev.st.borrow();
        assert_eq!(
            st.platform_events,
            vec![PlatformEvent::Power, PlatformEvent::Clocks, PlatformEvent::Resets]
        );
        assert!(st.mmio_writes.iter().any(|&(o, v)| o == MCU_CONTROL && v == MCU_CONTROL_AUTO));
        assert!(st.mmio_writes.iter().any(|&(o, v)| o == L2_PWRON && v == 1));
        assert!(st.mmio_writes.iter().any(|&(o, v)| o == MMU_AS_CONTROL_BASE + AS_TRANSTAB && v != 0));
        assert!(st.mmio_writes.iter().any(|&(o, v)| o == MMU_AS_CONTROL_BASE + AS_COMMAND && v == AS_COMMAND_UPDATE));
        assert!(st.mmio_writes.iter().any(|&(o, v)| o == CSF_DOORBELL_BASE && v == 1));
        assert!(st.mmio_writes.iter().any(|&(o, v)| o == MMU_INT_MASK && v & 1 != 0));
        let core_mask_lo = st.read_u32_mem(st.glb_in_pa + (CSF_GLB_INPUT_CORE_EN_MASK as u64));
        let core_mask_hi = st.read_u32_mem(st.glb_in_pa + (CSF_GLB_INPUT_CORE_EN_MASK as u64) + 4);
        assert_eq!(core_mask_lo as u64 | ((core_mask_hi as u64) << 32), 0b1111);
        let ack_mask = st.read_u32_mem(st.glb_in_pa + (CSF_GLB_INPUT_ACK_IRQ_MASK as u64));
        assert!(ack_mask & GLB_CFG_ALLOC_EN != 0);
        assert!(ack_mask & GLB_IDLE_EN != 0);
        assert!(ack_mask & GLB_STATE_MASK != 0);
        assert!(st.dma_sync_device > 0);
        assert!(st.dma_sync_cpu > 0, "firmware-written shared memory must be invalidated before reads");
        assert!(st.page_table_syncs > 0);
    }
    assert_eq!(csf.info().unwrap(), MaliInfo { gpu_id: 0xa867, cores: 4, csf_version: 2 });
    assert_eq!(csf.stats(), MaliStats::default());
}

#[test]
fn mcu_handshake_timeout_fails_cleanly() {
    let h = Harness::new();
    h.dev.st.borrow_mut().handshake_stuck = true;
    let mut csf = make_csf(&h);
    let fw = build_csf_firmware();
    let digest = sha256(&fw);
    assert_eq!(csf.boot_with_digest(&fw, &digest).unwrap_err(), ERR_FW_BOOT_TIMEOUT);
    assert!(!csf.booted());
    let h2 = Harness::new();
    h2.dev.st.borrow_mut().boot_ok = false;
    let mut csf2 = make_csf(&h2);
    assert_eq!(csf2.boot_with_digest(&fw, &digest).unwrap_err(), ERR_FW_BOOT_FAILED);
}

#[test]
fn csf_register_and_interface_layout_matches_panthor() {
    assert_eq!(CSF_GLB_CONTROL_INPUT_VA, 0x08);
    assert_eq!(CSF_GLB_CONTROL_GROUP_STRIDE, 0x14);
    assert_eq!(CSF_GLB_INPUT_REQ, 0x00);
    assert_eq!(CSF_GLB_INPUT_CORE_EN_MASK, 0x18);
    assert_eq!(CSF_GLB_INPUT_IDLE_TIMER, 0x80);
    assert_eq!(CSF_GLB_OUTPUT_DOORBELL_ACK, 0x08);
    assert_eq!(CSF_CSG_CONTROL_STREAM_NUM, 0x14);
    assert_eq!(CSF_CSG_CONTROL_STREAM_STRIDE, 0x18);
    assert_eq!(CSF_CSG_INPUT_CS_IRQ_ACK, 0x0c);
    assert_eq!(CSF_CSG_INPUT_CONFIG, 0x50);
    assert_eq!(CSF_CSG_OUTPUT_CS_IRQ_REQ, 0x0c);
    assert_eq!(CSF_CS_OUTPUT_FAULT, 0x80);
    assert_eq!(CSF_CS_OUTPUT_FATAL, 0x84);
    assert_eq!(CSF_CS_INPUT_RINGBUF_BASE, 0x10);
    assert_eq!(CSF_CS_INPUT_RINGBUF_SIZE, 0x18);
    assert_eq!(CSF_CS_INPUT_RINGBUF_INPUT, 0x30);
    assert_eq!(CSF_CS_INPUT_RINGBUF_OUTPUT, 0x38);
    assert_eq!(RINGBUF_INPUT_INSERT, 0x0);
    assert_eq!(RINGBUF_INPUT_EXTRACT, 0x8);
    assert_eq!(RINGBUF_OUTPUT_EXTRACT, 0x0);
    assert_eq!(cs_features_work_regs(MOCK_CS_FEATURES), 32);
    assert_eq!(cs_features_scoreboards(MOCK_CS_FEATURES), 8);
    assert_eq!(cs_config_priority(3), 3);
    assert_eq!(cs_config_doorbell(1), 0x100);
    assert_eq!(csg_ep_req_compute(4), 4);
    assert_eq!(csg_ep_req_fragment(4), 0x400);
    assert_eq!(csg_ep_req_tiler(1), 0x1_0000);
    assert_eq!(csg_ep_req_priority(2), 0x2000_0000);
    assert_eq!(csf_doorbell(0), 0x80000);
    assert_eq!(csf_doorbell(1), 0x90000);
    assert_eq!(mmu_int_as_fault(2), 1 << 2);
}

#[test]
fn ring_job_encoding_matches_valhall_v10_cs_isa() {
    let addr_reg = 28u8;
    let val_reg = 30u8;
    let words = encode_ring_job(addr_reg, val_reg, 0x1234_5600, 0x200, 0xABC0_0000, 0x77, 0xff);
    assert_eq!(words.len(), JOB_RING_INSTRS);
    assert_eq!(JOB_RING_INSTRS, 16);
    assert_eq!(words[0], cs_move32(val_reg, 0x77));
    assert_eq!(words[1], cs_flush_cache2(3, 3, 2, 0, val_reg, 0));
    assert_eq!(words[1] & 0xfff, 0x233);
    assert_eq!(words[2], cs_move48(addr_reg, 0x1234_5600));
    assert_eq!(words[3], cs_move32(val_reg, 0x200));
    assert_eq!(words[4], cs_wait(1, false));
    assert_eq!(words[5], cs_call(addr_reg, val_reg));
    assert_eq!(words[6], cs_move48(addr_reg, 0xABC0_0000));
    assert_eq!(words[7], cs_move48(val_reg, 1));
    assert_eq!(words[8], cs_wait(0xff, false));
    assert_eq!(words[9], cs_sync_add64(0, true, 0, val_reg, addr_reg, 0));
    assert_eq!(words[9], (51u64 << 56) | ((addr_reg as u64) << 40) | ((val_reg as u64) << 32) | 1);
    assert_eq!(words[10], cs_error_barrier());
    assert_eq!(words[10], 47u64 << 56);
    for w in &words[11..] {
        assert_eq!(*w, 0);
    }
    assert_eq!(words[2] >> 56, 1);
    assert_eq!(words[0] >> 56, 2);
    assert_eq!(words[5] >> 56, 32);
    assert_eq!(words[1] >> 56, 36);
}

#[test]
fn backend_blob_ownership_bounds_and_drain() {
    let h = Harness::new();
    let mut csf = make_csf(&h);
    boot(&h, &mut csf);
    csf.alloc_blob(1, 3, 8192).unwrap();
    csf.write_blob(1, 3, 0, &[0xde, 0xad, 0xbe, 0xef]).unwrap();
    let mut out = [0u8; 4];
    csf.read_blob(1, 3, 0, &mut out).unwrap();
    assert_eq!(out, [0xde, 0xad, 0xbe, 0xef]);
    assert_eq!(csf.alloc_blob(1, 3, 4096).unwrap_err(), ERR_BLOB_SLOT);
    assert_eq!(csf.alloc_blob(1, 0, 0).unwrap_err(), ERR_BLOB_SLOT);
    assert_eq!(csf.alloc_blob(1, 4, 0).unwrap_err(), ERR_BLOB_SIZE);
    assert_eq!(csf.alloc_blob(1, 4, 100).unwrap_err(), ERR_BLOB_SIZE);
    assert_eq!(csf.alloc_blob(1, 4, MAX_BLOB_BYTES + 4096).unwrap_err(), ERR_BLOB_SIZE);
    assert_eq!(csf.write_blob(1, 3, 8190, &[0; 4]).unwrap_err(), ERR_BLOB_SIZE);
    assert_eq!(csf.read_blob(1, 3, u64::MAX, &mut out).unwrap_err(), ERR_BLOB_SIZE);

    // A second context cannot touch context 1's slots.
    csf.alloc_blob(2, 3, 4096).unwrap();
    csf.write_blob(2, 3, 0, &[1, 2]).unwrap();
    assert_eq!(csf.read_blob(3, 3, 0, &mut out).unwrap_err(), ERR_NO_BLOB);
    assert_eq!(csf.free_blob(3, 3).unwrap_err(), ERR_NO_BLOB);
    csf.free_blob(2, 3).unwrap();
    csf.free_blob(1, 3).unwrap();
    assert_eq!(csf.read_blob(1, 3, 0, &mut out).unwrap_err(), ERR_NO_BLOB);

    // Drain marks context drained, preserves blobs for close-time free_blob.
    csf.alloc_blob(4, 1, 4096).unwrap();
    csf.write_blob(4, 1, 0, b"abcd").unwrap();
    csf.drain_context(4).unwrap();
    assert_eq!(csf.alloc_blob(4, 2, 4096).unwrap_err(), ERR_CTX_DRAINED);
    let mut buf = [0u8; 4];
    csf.read_blob(4, 1, 0, &mut buf).unwrap();
    assert_eq!(&buf, b"abcd");
    csf.free_blob(4, 1).unwrap();
    assert_eq!(csf.read_blob(4, 1, 0, &mut buf).unwrap_err(), ERR_NO_BLOB);
    csf.drain_context(4).unwrap();
    assert_eq!(csf.stats_snapshot().drains, 1);
}

#[test]
fn ring_submission_doorbell_timeline_and_fence_completion() {
    let h = Harness::new();
    let mut csf = make_csf(&h);
    boot(&h, &mut csf);
    csf.submit(1, 1, &[0x11, 0, 0, 0]).unwrap();
    {
        let st = h.dev.st.borrow();
        let csg_in = st.csg_in_pa[0];
        let suspend = st.read_u64_mem(csg_in + (CSF_CSG_INPUT_SUSPEND_BUF as u64));
        let protm = st.read_u64_mem(csg_in + (CSF_CSG_INPUT_PROTM_SUSPEND_BUF as u64));
        assert_ne!(suspend, 0);
        assert_ne!(protm, 0);
        assert_ne!(suspend, protm);
        let mcu_root = st.reg64(MMU_AS_CONTROL_BASE + AS_TRANSTAB);
        assert!(st.translate(mcu_root, suspend).is_some());
        assert!(st.translate(mcu_root, protm).is_some());
    }
    assert_eq!(csf.stats().submitted, 1);
    assert_eq!(h.dev.st.borrow().last_doorbell, Some(1));
    assert_eq!(h.dev.st.borrow().executed_jobs, 1);
    assert!(csf.fence_completed(1, 1).unwrap());
    assert_eq!(csf.stats().completed, 1);
    csf.wait_fence(1, 1).unwrap();

    // Completion IRQ path clears status and retires the fence.
    csf.submit(1, 2, &[0x22, 0, 0, 0]).unwrap();
    let raw_before = h.dev.st.borrow().reg32(JOB_INT_RAWSTAT);
    assert!(raw_before & 1 != 0);
    let handled = csf.handle_job_irq().unwrap();
    assert!(handled & 1 != 0);
    assert_eq!(h.dev.st.borrow().reg32(JOB_INT_RAWSTAT) & 1, 0);
    assert!(csf.fence_completed(1, 2).unwrap());
    assert_eq!(csf.stats().completed, 2);
    // Reading an unsubmitted fence is still cleanly false.
    assert!(!csf.fence_completed(1, 99).unwrap());
    assert_eq!(csf.wait_fence(1, 99).unwrap_err(), ERR_FENCE_NOT_EMITTED);
    assert_eq!(csf.wait_fence(1, 0).unwrap_err(), ERR_FENCE_INVALID);
}

#[test]
fn fence_ordering_bounds_ring_full_and_timeout_reset() {
    let h = Harness::new();
    let mut csf = make_csf(&h);
    boot(&h, &mut csf);
    assert_eq!(csf.submit(1, 1, &[]).unwrap_err(), ERR_CMD_SIZE);
    assert_eq!(csf.submit(1, 1, &[1, 2, 3]).unwrap_err(), ERR_CMD_SIZE);
    assert_eq!(csf.submit(0, 1, &[0; 4]).unwrap_err(), ERR_CTX_ID);
    h.dev.st.borrow_mut().complete_jobs = false;
    csf.submit(1, 2, &[0; 4]).unwrap();
    assert_eq!(csf.submit(1, 1, &[0; 4]).unwrap_err(), ERR_FENCE_ORDER);

    // Ring full: 4096-byte ring holds 32 jobs of 128 bytes when firmware stalls.
    let mut fence = 3u64;
    for _ in 0..31 {
        csf.submit(1, fence, &[0; 4]).unwrap();
        fence += 1;
    }
    assert_eq!(csf.submit(1, fence, &[0; 4]).unwrap_err(), ERR_RING_FULL);

    // Pending-fence bound: fresh device where firmware consumes the ring but
    // does not update the timeline sync object.
    let h2 = Harness::new();
    let mut csf2 = make_csf(&h2);
    boot(&h2, &mut csf2);
    h2.dev.st.borrow_mut().complete_jobs = false;
    h2.dev.st.borrow_mut().consume_without_complete = true;
    let mut fence = 1u64;
    for _ in 0..MAX_PENDING_JOBS {
        csf2.submit(1, fence, &[0; 4]).unwrap();
        csf2.handle_job_irq().unwrap();
        fence += 1;
    }
    assert_eq!(csf2.submit(1, fence, &[0; 4]).unwrap_err(), ERR_FENCE_LIMIT);

    // Timeout: firmware stops completing jobs; wait_fence reports timeout.
    let h3 = Harness::new();
    let mut csf3 = make_csf(&h3);
    boot(&h3, &mut csf3);
    h3.dev.st.borrow_mut().complete_jobs = false;
    csf3.submit(1, 1, &[0; 4]).unwrap();
    assert_eq!(csf3.wait_fence(1, 1).unwrap_err(), ERR_FENCE_TIMEOUT);
    assert!(!csf3.fence_completed(1, 1).unwrap());
    csf3.reset_device(ResetReason::Timeout).unwrap();
    let s = csf3.stats();
    assert_eq!(s.resets, 1);
    assert_eq!(s.failed, 1);
    assert!(csf3.context_needs_recreate(1));
    assert_eq!(csf3.submit(1, 2, &[0; 4]).unwrap_err(), ERR_CTX_RECREATE);
    csf3.recreate_context(1).unwrap();
    assert!(!csf3.context_needs_recreate(1));
    h3.dev.st.borrow_mut().complete_jobs = true;
    csf3.submit(1, 2, &[0; 4]).unwrap();
    csf3.wait_fence(1, 2).unwrap();
    assert_eq!(csf3.stats().completed, 1);
}

#[test]
fn cs_fault_mmu_fault_reset_and_context_recreate_preserve_blobs() {
    let h = Harness::new();
    let mut csf = make_csf(&h);
    boot(&h, &mut csf);
    csf.alloc_blob(1, 1, 4096).unwrap();
    csf.write_blob(1, 1, 0, b"blob-data").unwrap();
    csf.submit(1, 1, &[0x11, 0, 0, 0]).unwrap();
    let csg0 = 0usize;
    {
        let mut st = h.dev.st.borrow_mut();
        let cs_out = st.cs_out_pa[csg0][0];
        st.write_u32_mem(cs_out + (CSF_CS_OUTPUT_FAULT as u64), 0x10);
        let csg_out = st.csg_out_pa[csg0];
        let req = st.read_u32_mem(csg_out + (CSF_CSG_OUTPUT_CS_IRQ_REQ as u64)) | 1;
        st.write_u32_mem(csg_out + (CSF_CSG_OUTPUT_CS_IRQ_REQ as u64), req);
        let raw = st.reg32(JOB_INT_RAWSTAT) | 1;
        st.set_reg32(JOB_INT_RAWSTAT, raw);
    }
    let handled = csf.handle_job_irq().unwrap();
    assert!(handled & 1 != 0);
    let s = csf.stats();
    assert_eq!(s.faults, 1);
    assert_eq!(s.failed, 1);
    assert!(csf.context_needs_recreate(1));
    assert_eq!(csf.wait_fence(1, 1).unwrap_err(), ERR_CTX_FAULTED);
    assert_eq!(csf.submit(1, 2, &[0; 4]).unwrap_err(), ERR_CTX_RECREATE);
    csf.reset_device(ResetReason::Fault).unwrap();
    assert_eq!(csf.stats().resets, 1);
    csf.recreate_context(1).unwrap();
    let mut blob = [0u8; 9];
    csf.read_blob(1, 1, 0, &mut blob).unwrap();
    assert_eq!(&blob, b"blob-data");
    csf.submit(1, 2, &[0; 4]).unwrap();
    csf.wait_fence(1, 2).unwrap();
    assert_eq!(csf.stats().completed, 1);

    // MMU fault on the context's address space.
    let as_id = {
        let st = h.dev.st.borrow();
        (1..4u32)
            .find(|&as_id| {
                st.reg32(MMU_AS_CONTROL_BASE + as_id as usize * MMU_AS_STRIDE + AS_TRANSTAB) != 0
            })
            .expect("context AS enabled")
    };
    {
        let mut st = h.dev.st.borrow_mut();
        let base = MMU_AS_CONTROL_BASE + as_id as usize * MMU_AS_STRIDE;
        let raw_status = 0x0003_023c; // write access, exception 0x3c
        st.set_reg32(base + AS_FAULTSTATUS, raw_status);
        st.set_reg64(base + AS_FAULTADDRESS, 0xfeed_0000);
        st.set_reg32(MMU_INT_RAWSTAT, 1 << as_id);
    }
    let handled = csf.handle_mmu_irq().unwrap();
    assert_eq!(handled, 1 << as_id);
    assert_eq!(csf.stats().faults, 2);
    assert!(csf.context_needs_recreate(1));
    assert_eq!(csf.wait_fence(1, 2).unwrap_err(), ERR_CTX_FAULTED);
}

#[test]
fn hold_mmu_irq_without_fault_is_noop() {
    let h = Harness::new();
    let mut csf = make_csf(&h);
    boot(&h, &mut csf);
    assert_eq!(csf.handle_mmu_irq().unwrap(), 0);
    assert_eq!(csf.handle_job_irq().unwrap(), 0);
    assert_eq!(csf.stats_snapshot(), MaliStats::default());
}

#[test]
fn progress_timer_event_marks_context_faulted() {
    let h = Harness::new();
    let mut csf = make_csf(&h);
    boot(&h, &mut csf);
    h.dev.st.borrow_mut().complete_jobs = false;
    h.dev.st.borrow_mut().raise_progress_timeout = true;
    csf.submit(1, 1, &[0; 4]).unwrap();
    let handled = csf.handle_job_irq().unwrap();
    assert!(handled & 1 != 0);
    assert_eq!(csf.stats().faults, 1);
    assert_eq!(csf.stats().failed, 1);
    assert!(csf.context_needs_recreate(1));
    assert_eq!(csf.wait_fence(1, 1).unwrap_err(), ERR_CTX_FAULTED);
    csf.reset_device(ResetReason::Fault).unwrap();
    assert_eq!(csf.stats().resets, 1);
    csf.recreate_context(1).unwrap();
    h.dev.st.borrow_mut().raise_progress_timeout = false;
    h.dev.st.borrow_mut().complete_jobs = true;
    csf.submit(1, 2, &[0; 4]).unwrap();
    csf.wait_fence(1, 2).unwrap();
}


#[test]
fn mali_backend_trait_object_publishes_core() {
    let h = Harness::new();
    let mut csf = make_csf(&h);
    boot(&h, &mut csf);
    let backend: &mut dyn MaliBackend = &mut csf;
    backend.alloc_blob(11, 1, 4096).unwrap();
    backend.write_blob(11, 1, 0, &[7, 8, 9]).unwrap();
    let mut out = [0u8; 3];
    backend.read_blob(11, 1, 0, &mut out).unwrap();
    assert_eq!(out, [7, 8, 9]);
    backend.submit(11, 1, &[1, 0, 0, 0]).unwrap();
    backend.wait_fence(11, 1).unwrap();
    backend.drain_context(11).unwrap();
    backend.free_blob(11, 1).unwrap();
    assert_eq_publish(backend.info().unwrap(), backend.stats());
    assert!(csf.active_contexts() == 0);
    let st = h.dev.st.borrow();
    let csg_in = st.csg_in_pa[0];
    let cs_in = st.cs_in_pa[0][0];
    assert_eq!(
        st.read_u32_mem(csg_in + (CSF_CSG_INPUT_REQ as u64)) & CSG_STATE_MASK,
        CSG_STATE_TERMINATE
    );
    assert_eq!(
        st.read_u32_mem(cs_in + (CSF_CS_INPUT_REQ as u64)) & CS_STATE_MASK,
        CS_STATE_STOP
    );
}

#[test]
fn csf_backend_path_has_no_display_or_simplefb_calls() {
    let csf = include_str!("mali_csf.rs").to_ascii_lowercase();
    let mali = include_str!("mali.rs").to_ascii_lowercase();
    let mmu = include_str!("mali_mmu.rs").to_ascii_lowercase();
    for forbidden in ["simplefb", "framebuffer2d", "malidisplaybackend", "devdraw"] {
        assert!(!csf.contains(forbidden), "mali_csf.rs references {forbidden}");
        assert!(!mali.contains(forbidden), "mali.rs references {forbidden}");
        assert!(!mmu.contains(forbidden), "mali_mmu.rs references {forbidden}");
    }
}

fn assert_eq_publish(info: MaliInfo, stats: MaliStats) {
    assert_eq!(info.gpu_id, 0xa867);
    assert_eq!(stats.submitted, 1);
    assert_eq!(stats.completed, 1);
    assert_eq!(stats.drains, 1);
}
