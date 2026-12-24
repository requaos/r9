use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use port::Result;
use port::dat::{Chan, ORDWR, OREAD};
use port::devnpu::{NpuBackend, NpuInfo, NpuJobRequest};
use port::fdt::{DeviceTree, FDT_HEADER_SIZE};

use super::rocket::*;

// ---------------------------------------------------------------------------
// DTB fixture builder (inventory + FDT isolation)
// ---------------------------------------------------------------------------

fn push_bytes(words: &mut Vec<u32>, bytes: &[u8]) {
    for chunk in bytes.chunks(4) {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        words.push(u32::from_be_bytes(word));
    }
}

struct DtbBuilder {
    words: Vec<u32>,
    strings: Vec<u8>,
}

impl DtbBuilder {
    fn new() -> Self {
        Self { words: Vec::new(), strings: Vec::new() }
    }

    fn intern(&mut self, name: &str) -> u32 {
        self.strings.extend_from_slice(name.as_bytes());
        self.strings.push(0);
        (self.strings.len() - name.len() - 1) as u32
    }

    fn begin_node(&mut self, name: &str) {
        self.words.push(0x1);
        let mut bytes = name.as_bytes().to_vec();
        bytes.push(0);
        push_bytes(&mut self.words, &bytes);
    }

    fn end_node(&mut self) {
        self.words.push(0x2);
    }

    fn prop_bytes(&mut self, name: &str, value: &[u8]) {
        let nameoff = self.intern(name);
        self.words.push(0x3);
        self.words.push(value.len() as u32);
        self.words.push(nameoff);
        push_bytes(&mut self.words, value);
    }

    fn prop_u32(&mut self, name: &str, value: u32) {
        self.prop_bytes(name, &value.to_be_bytes());
    }

    fn prop_u32s(&mut self, name: &str, values: &[u32]) {
        let mut bytes = Vec::with_capacity(values.len() * 4);
        for value in values {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        self.prop_bytes(name, &bytes);
    }

    fn prop_string(&mut self, name: &str, value: &str) {
        let mut bytes = value.as_bytes().to_vec();
        bytes.push(0);
        self.prop_bytes(name, &bytes);
    }

    fn prop_strings(&mut self, name: &str, values: &[&str]) {
        let mut bytes = Vec::new();
        for value in values {
            bytes.extend_from_slice(value.as_bytes());
            bytes.push(0);
        }
        self.prop_bytes(name, &bytes);
    }

    fn prop_regs(&mut self, regs: &[(u64, u64)]) {
        let mut bytes = Vec::new();
        for &(addr, size) in regs {
            bytes.extend_from_slice(&((addr >> 32) as u32).to_be_bytes());
            bytes.extend_from_slice(&(addr as u32).to_be_bytes());
            bytes.extend_from_slice(&((size >> 32) as u32).to_be_bytes());
            bytes.extend_from_slice(&(size as u32).to_be_bytes());
        }
        self.prop_bytes("reg", &bytes);
    }

    fn finish(mut self) -> Vec<u8> {
        self.words.push(0x9);
        let rsv_off = FDT_HEADER_SIZE;
        let rsv_len = 16usize;
        let struct_off = rsv_off + rsv_len;
        let struct_len = self.words.len() * 4;
        let strings_off = struct_off + struct_len;
        let total = strings_off + self.strings.len();
        let mut out = vec![0u8; total];
        let mut put = |off: usize, value: u32| {
            out[off..off + 4].copy_from_slice(&value.to_be_bytes());
        };
        put(0, 0xd00d_feed);
        put(4, total as u32);
        put(8, struct_off as u32);
        put(12, strings_off as u32);
        put(16, rsv_off as u32);
        put(20, 17);
        put(24, 16);
        put(28, 0);
        put(32, self.strings.len() as u32);
        put(36, struct_len as u32);
        for (i, &word) in self.words.iter().enumerate() {
            put(struct_off + i * 4, word);
        }
        out[strings_off..].copy_from_slice(&self.strings);
        out
    }
}

const GIC: u32 = 1;
const CRU: u32 = 2;
const POWER: u32 = 3;
const IOMMU: u32 = 4;

fn add_common_nodes(b: &mut DtbBuilder) {
    b.begin_node("interrupt-controller@fe600000");
    b.prop_strings("compatible", &["arm,gic-v3"]);
    b.prop_u32("#interrupt-cells", 3);
    b.prop_u32("phandle", GIC);
    b.end_node();

    b.begin_node("clock-controller@fd7c0000");
    b.prop_strings("compatible", &["rockchip,rk3588-cru"]);
    b.prop_u32("#clock-cells", 1);
    b.prop_u32("#reset-cells", 1);
    b.prop_u32("phandle", CRU);
    b.end_node();

    b.begin_node("power-controller@fd8c0000");
    b.prop_strings("compatible", &["rockchip,rk3588-power-controller"]);
    b.prop_u32("#power-domain-cells", 1);
    b.prop_u32("phandle", POWER);
    b.end_node();

    b.begin_node("iommu@fdab9000");
    b.prop_strings("compatible", &["rockchip,rk3588-iommu"]);
    b.prop_u32("#iommu-cells", 0);
    b.prop_u32("phandle", IOMMU);
    b.end_node();
}

fn add_display_nodes(b: &mut DtbBuilder) {
    b.begin_node("gpu@fb000000");
    b.prop_strings("compatible", &["rockchip,rk3588-mali"]);
    b.prop_regs(&[(0xfb00_0000, 0x0020_0000)]);
    b.end_node();

    b.begin_node("vop@fdd90000");
    b.prop_strings("compatible", &["rockchip,rk3588-vop"]);
    b.prop_regs(&[(0xfdd9_0000, 0x0001_0000)]);
    b.end_node();

    b.begin_node("hdmi@fde80000");
    b.prop_strings("compatible", &["rockchip,rk3588-dw-hdmi-qp"]);
    b.prop_regs(&[(0xfde8_0000, 0x0001_0000)]);
    b.end_node();

    b.begin_node("dp@fde50000");
    b.prop_strings("compatible", &["rockchip,rk3588-dp"]);
    b.prop_regs(&[(0xfde5_0000, 0x0001_0000)]);
    b.end_node();

    b.begin_node("bridge@0");
    b.prop_strings("compatible", &["lontium,lt8711uxd"]);
    b.end_node();
}

fn add_mainline_core(b: &mut DtbBuilder, index: u32, status: Option<&str>) {
    let base = RK3588_NPU_CORE_BASES[index as usize];
    let name = format!("npu@{base:x}");
    b.begin_node(&name);
    b.prop_strings("compatible", &["rockchip,rk3588-rknn-core"]);
    b.prop_regs(&[
        (base, 0x1000),
        (base + RK3588_NPU_CNA_OFFSET, 0x1000),
        (base + RK3588_NPU_CORE_OFFSET, 0x1000),
    ]);
    b.prop_u32s("interrupts", &[0, 110 + index, 4]);
    b.prop_strings("interrupt-names", &["npu"]);
    b.prop_u32s(
        "clocks",
        &[CRU, 140 + index, CRU, 150 + index, CRU, 160 + index, CRU, 170 + index],
    );
    b.prop_strings("clock-names", &["aclk", "hclk", "npu", "pclk"]);
    b.prop_u32s("resets", &[CRU, 50 + index, CRU, 60 + index]);
    b.prop_strings("reset-names", &["srst_a", "srst_h"]);
    b.prop_u32s("power-domains", &[POWER, 6 + index]);
    b.prop_strings("power-domain-names", &["npu"]);
    b.prop_u32s("iommus", &[IOMMU]);
    b.prop_strings("iommu-names", &["npu"]);
    if let Some(status) = status {
        b.prop_string("status", status);
    }
    b.end_node();
}

fn add_vendor_node(b: &mut DtbBuilder) {
    b.begin_node("npu@fdab0000");
    b.prop_strings("compatible", &["rockchip,rk3588-rknpu"]);
    b.prop_regs(&[
        (0xfdab_0000, 0x0001_0000),
        (0xfdac_0000, 0x0001_0000),
        (0xfdad_0000, 0x0001_0000),
    ]);
    b.prop_u32s("interrupts", &[0, 110, 4, 0, 111, 4, 0, 112, 4]);
    b.prop_strings("interrupt-names", &["npu0", "npu1", "npu2"]);
    b.prop_u32s("clocks", &[CRU, 140, CRU, 150, CRU, 160, CRU, 170]);
    b.prop_strings("clock-names", &["aclk", "hclk", "npu", "pclk"]);
    b.prop_u32s("resets", &[CRU, 50, CRU, 60]);
    b.prop_strings("reset-names", &["srst_a", "srst_h"]);
    b.prop_u32s("power-domains", &[POWER, 6]);
    b.prop_strings("power-domain-names", &["npu"]);
    b.prop_u32s("iommus", &[IOMMU]);
    b.prop_strings("iommu-names", &["npu"]);
    b.end_node();
}

fn mainline_dtb(with_display: bool) -> Vec<u8> {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.prop_u32("interrupt-parent", GIC);
    add_common_nodes(&mut b);
    if with_display {
        add_display_nodes(&mut b);
    }
    for index in 0..3u32 {
        add_mainline_core(&mut b, index, None);
    }
    b.end_node();
    b.finish()
}

fn vendor_dtb() -> Vec<u8> {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.prop_u32("interrupt-parent", GIC);
    add_common_nodes(&mut b);
    add_vendor_node(&mut b);
    b.end_node();
    b.finish()
}

fn disabled_mainline_dtb() -> Vec<u8> {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.prop_u32("interrupt-parent", GIC);
    add_common_nodes(&mut b);
    for index in 0..3u32 {
        add_mainline_core(&mut b, index, Some("disabled"));
    }
    b.end_node();
    b.finish()
}

fn conflicting_dtb() -> Vec<u8> {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.prop_u32("interrupt-parent", GIC);
    add_common_nodes(&mut b);
    add_mainline_core(&mut b, 0, None);
    add_vendor_node(&mut b);
    b.end_node();
    b.finish()
}

fn malformed_mainline_dtb() -> Vec<u8> {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.prop_u32("interrupt-parent", GIC);
    add_common_nodes(&mut b);
    b.begin_node("npu@fdab0000");
    b.prop_strings("compatible", &["rockchip,rk3588-rknn-core"]);
    b.prop_regs(&[(0xfdab_0000, 0x1000)]);
    b.prop_u32s("interrupts", &[0, 110, 4]);
    b.end_node();
    b.end_node();
    b.finish()
}

// ---------------------------------------------------------------------------
// Mock MMIO / DMA / IOMMU / platform
// ---------------------------------------------------------------------------

const REG_WORDS: usize = 0x100;
const REG_BLOCKS: usize = 3;

fn block_index(block: RocketBlock) -> usize {
    match block {
        RocketBlock::Pc => 0,
        RocketBlock::Cna => 1,
        RocketBlock::Core => 2,
    }
}

#[derive(Default)]
struct RegsState {
    cores: Vec<Vec<u32>>,
    writes: Vec<(usize, RocketBlock, usize, u32)>,
}

#[derive(Clone)]
struct MockRegs {
    state: Rc<RefCell<RegsState>>,
}

impl MockRegs {
    fn new(cores: usize) -> Self {
        let mut state = RegsState::default();
        for _ in 0..cores {
            state.cores.push(vec![0u32; REG_BLOCKS * REG_WORDS]);
        }
        let regs = Self { state: Rc::new(RefCell::new(state)) };
        for core in 0..cores {
            regs.set_reg(core, RocketBlock::Pc, PC_VERSION, 1);
            regs.set_reg(core, RocketBlock::Pc, PC_VERSION_NUM, 3);
        }
        regs
    }

    fn set_reg(&self, core: usize, block: RocketBlock, off: usize, val: u32) {
        let mut state = self.state.borrow_mut();
        state.cores[core][block_index(block) * REG_WORDS + off / 4] = val;
    }

    fn set_raw_status(&self, core: usize, val: u32) {
        self.set_reg(core, RocketBlock::Pc, PC_INTERRUPT_RAW_STATUS, val);
    }

    fn writes_for_core(&self, core: usize) -> Vec<(RocketBlock, usize, u32)> {
        self.state.borrow().writes.iter().filter(|w| w.0 == core).map(|w| (w.1, w.2, w.3)).collect()
    }

    fn raw_status(&self, core: usize) -> u32 {
        let state = self.state.borrow();
        state.cores[core][block_index(RocketBlock::Pc) * REG_WORDS + PC_INTERRUPT_RAW_STATUS / 4]
    }
}

impl RocketRegs for MockRegs {
    fn core_count(&self) -> usize {
        self.state.borrow().cores.len()
    }

    fn read32(&self, core: usize, block: RocketBlock, off: usize) -> u32 {
        assert_eq!(off % 4, 0);
        assert!(off + 4 <= RK3588_NPU_BLOCK_SIZE);
        let state = self.state.borrow();
        state.cores[core][block_index(block) * REG_WORDS + off / 4]
    }

    fn write32(&self, core: usize, block: RocketBlock, off: usize, val: u32) {
        assert_eq!(off % 4, 0);
        assert!(off + 4 <= RK3588_NPU_BLOCK_SIZE);
        let mut state = self.state.borrow_mut();
        let idx = block_index(block) * REG_WORDS + off / 4;
        if block == RocketBlock::Pc && off == PC_INTERRUPT_CLEAR {
            let raw_idx = block_index(RocketBlock::Pc) * REG_WORDS + PC_INTERRUPT_RAW_STATUS / 4;
            state.cores[core][raw_idx] &= !val;
        }
        state.cores[core][idx] = val;
        state.writes.push((core, block, off, val));
    }
}

#[derive(Default)]
struct PlatformState {
    events: Vec<String>,
    now_us: u64,
    fail_deassert_core: Option<usize>,
    fail_power_core: Option<usize>,
    fail_reset_core: Option<usize>,
}

#[derive(Clone)]
struct MockPlatform {
    state: Rc<RefCell<PlatformState>>,
}

impl MockPlatform {
    fn new() -> Self {
        Self { state: Rc::new(RefCell::new(PlatformState::default())) }
    }

    fn events(&self) -> Vec<String> {
        self.state.borrow().events.clone()
    }

    fn advance_ms(&self, ms: u64) {
        self.state.borrow_mut().now_us += ms * 1000;
    }

    fn set_fail_power_core(&self, core: Option<usize>) {
        self.state.borrow_mut().fail_power_core = core;
    }

    fn set_fail_deassert_core(&self, core: Option<usize>) {
        self.state.borrow_mut().fail_deassert_core = core;
    }

    fn push(&self, event: String) {
        self.state.borrow_mut().events.push(event);
    }
}

impl RocketPlatform for MockPlatform {
    fn enable_power(&mut self, core: usize) -> Result<()> {
        if self.state.borrow().fail_power_core == Some(core) {
            self.push(format!("power_on_fail {core}"));
            return Err("mock platform: power failure");
        }
        self.push(format!("power_on {core}"));
        Ok(())
    }

    fn disable_power(&mut self, core: usize) -> Result<()> {
        self.push(format!("power_off {core}"));
        Ok(())
    }

    fn enable_clocks(&mut self, core: usize) -> Result<()> {
        self.push(format!("clocks_on {core}"));
        Ok(())
    }

    fn disable_clocks(&mut self, core: usize) -> Result<()> {
        self.push(format!("clocks_off {core}"));
        Ok(())
    }

    fn assert_reset(&mut self, core: usize) -> Result<()> {
        if self.state.borrow().fail_reset_core == Some(core) {
            self.push(format!("reset_assert_fail {core}"));
            return Err("mock platform: reset assert failure");
        }
        self.push(format!("reset_assert {core}"));
        Ok(())
    }

    fn deassert_reset(&mut self, core: usize) -> Result<()> {
        if self.state.borrow().fail_deassert_core == Some(core) {
            self.push(format!("reset_deassert_fail {core}"));
            return Err("mock platform: reset deassert failure");
        }
        self.push(format!("reset_deassert {core}"));
        Ok(())
    }

    fn delay_us(&mut self, us: u32) {
        self.state.borrow_mut().now_us += u64::from(us);
        self.push(format!("delay_us {us}"));
    }

    fn now_ms(&mut self) -> u64 {
        self.state.borrow().now_us / 1000
    }
}

struct DmaEntry {
    base: u64,
    len: usize,
    data: Vec<u8>,
    live: bool,
}

struct DmaState {
    entries: Vec<DmaEntry>,
    next_base: u64,
    total_live: usize,
    limit: usize,
    events: Vec<String>,
}

#[derive(Clone)]
struct MockDma {
    state: Rc<RefCell<DmaState>>,
}

impl MockDma {
    fn new(limit: usize) -> Self {
        Self {
            state: Rc::new(RefCell::new(DmaState {
                entries: Vec::new(),
                next_base: 0x2000_0000,
                total_live: 0,
                limit,
                events: Vec::new(),
            })),
        }
    }

    fn events(&self) -> Vec<String> {
        self.state.borrow().events.clone()
    }

    fn live_bytes(&self) -> usize {
        self.state.borrow().total_live
    }

    fn read_raw(&self, addr: u64, len: usize) -> Vec<u8> {
        let state = self.state.borrow();
        let entry = state
            .entries
            .iter()
            .find(|e| e.live && addr >= e.base && addr + len as u64 <= e.base + e.len as u64)
            .expect("mock dma: read_raw range");
        let off = (addr - entry.base) as usize;
        entry.data[off..off + len].to_vec()
    }

    fn write_raw(&self, addr: u64, data: &[u8]) {
        let mut state = self.state.borrow_mut();
        let entry = state
            .entries
            .iter_mut()
            .find(|e| e.live && addr >= e.base && addr + data.len() as u64 <= e.base + e.len as u64)
            .expect("mock dma: write_raw range");
        let off = (addr - entry.base) as usize;
        entry.data[off..off + data.len()].copy_from_slice(data);
    }
}

impl RocketDma for MockDma {
    fn alloc(&mut self, len: usize, align: usize) -> Result<u64> {
        if len == 0 || len % ROCKET_PAGE_SIZE != 0 {
            return Err("mock dma: allocation must be page aligned");
        }
        let mut state = self.state.borrow_mut();
        if state.total_live.checked_add(len).is_none_or(|total| total > state.limit) {
            return Err("mock dma: out of DMA memory");
        }
        let align = align.max(1) as u64;
        let base = (state.next_base + align - 1) & !(align - 1);
        if base + len as u64 > 0xffff_ffff {
            return Err("mock dma: address exceeds 32-bit Rocket PC range");
        }
        state.next_base = base + len as u64 + ROCKET_PAGE_SIZE as u64;
        state.total_live += len;
        state.entries.push(DmaEntry { base, len, data: vec![0u8; len], live: true });
        state.events.push(format!("alloc {base:x} {len}"));
        Ok(base)
    }

    fn free(&mut self, addr: u64, len: usize) {
        let mut state = self.state.borrow_mut();
        if let Some(entry) =
            state.entries.iter_mut().find(|e| e.live && e.base == addr && e.len == len)
        {
            entry.live = false;
            entry.data.clear();
            state.total_live -= len;
            state.events.push(format!("free {addr:x} {len}"));
        } else {
            state.events.push(format!("free_invalid {addr:x} {len}"));
        }
    }

    fn write(&mut self, addr: u64, offset: usize, data: &[u8]) -> Result<()> {
        let mut state = self.state.borrow_mut();
        let entry = state
            .entries
            .iter_mut()
            .find(|e| {
                e.live
                    && addr >= e.base
                    && addr + (offset + data.len()) as u64 <= e.base + e.len as u64
            })
            .ok_or("mock dma: write range")?;
        let start = (addr - entry.base) as usize + offset;
        entry.data[start..start + data.len()].copy_from_slice(data);
        Ok(())
    }

    fn read(&mut self, addr: u64, offset: usize, out: &mut [u8]) -> Result<()> {
        let state = self.state.borrow();
        let entry = state
            .entries
            .iter()
            .find(|e| {
                e.live
                    && addr >= e.base
                    && addr + (offset + out.len()) as u64 <= e.base + e.len as u64
            })
            .ok_or("mock dma: read range")?;
        let start = (addr - entry.base) as usize + offset;
        out.copy_from_slice(&entry.data[start..start + out.len()]);
        Ok(())
    }

    fn zero(&mut self, addr: u64, len: usize) -> Result<()> {
        let mut state = self.state.borrow_mut();
        let entry = state
            .entries
            .iter_mut()
            .find(|e| e.live && addr >= e.base && addr + len as u64 <= e.base + e.len as u64)
            .ok_or("mock dma: zero range")?;
        let start = (addr - entry.base) as usize;
        entry.data[start..start + len].fill(0);
        state.events.push(format!("zero {addr:x} {len}"));
        Ok(())
    }

    fn sync_for_device(&mut self, addr: u64, len: usize) {
        self.state.borrow_mut().events.push(format!("sync_dev {addr:x} {len}"));
    }

    fn sync_for_cpu(&mut self, addr: u64, len: usize) {
        self.state.borrow_mut().events.push(format!("sync_cpu {addr:x} {len}"));
    }
}

struct MapEntry {
    iova: u64,
    pa: u64,
    len: usize,
}

struct Domain {
    space: IovaSpace,
    maps: Vec<MapEntry>,
}

struct IommuState {
    domains: BTreeMap<u32, Domain>,
    next_domain: u32,
    max_domains: usize,
    attached: Vec<Option<u32>>,
    events: Vec<String>,
}

#[derive(Clone)]
struct MockIommu {
    state: Rc<RefCell<IommuState>>,
}

impl MockIommu {
    fn new(cores: usize, max_domains: usize) -> Self {
        Self {
            state: Rc::new(RefCell::new(IommuState {
                domains: BTreeMap::new(),
                next_domain: 1,
                max_domains,
                attached: vec![None; cores],
                events: Vec::new(),
            })),
        }
    }

    fn events(&self) -> Vec<String> {
        self.state.borrow().events.clone()
    }

    fn domain_count(&self) -> usize {
        self.state.borrow().domains.len()
    }

    fn domain_ids(&self) -> Vec<u32> {
        self.state.borrow().domains.keys().copied().collect()
    }

    fn maps(&self, domain: u32) -> Vec<(u64, u64, usize)> {
        self.state
            .borrow()
            .domains
            .get(&domain)
            .map(|d| d.maps.iter().map(|m| (m.iova, m.pa, m.len)).collect())
            .unwrap_or_default()
    }

    fn attached(&self, core: usize) -> Option<u32> {
        self.state.borrow().attached.get(core).copied().flatten()
    }
}

impl RocketIommu for MockIommu {
    fn create_domain(&mut self) -> Result<u32> {
        let mut state = self.state.borrow_mut();
        if state.domains.len() >= state.max_domains {
            return Err("mock iommu: too many domains");
        }
        let id = state.next_domain;
        state.next_domain += 1;
        state.domains.insert(id, Domain { space: IovaSpace::new(1024), maps: Vec::new() });
        state.events.push(format!("create_domain {id}"));
        Ok(id)
    }

    fn destroy_domain(&mut self, domain: u32) -> Result<()> {
        let mut state = self.state.borrow_mut();
        let Some(existing) = state.domains.get(&domain) else {
            return Err("mock iommu: unknown domain");
        };
        if !existing.maps.is_empty() {
            return Err("mock iommu: domain still has mappings");
        }
        state.domains.remove(&domain);
        state.events.push(format!("destroy_domain {domain}"));
        Ok(())
    }

    fn map(&mut self, domain: u32, pa: u64, len: usize, _writable: bool) -> Result<u64> {
        if len == 0 || len % ROCKET_PAGE_SIZE != 0 || pa % ROCKET_PAGE_SIZE as u64 != 0 {
            return Err("mock iommu: unaligned mapping");
        }
        let mut state = self.state.borrow_mut();
        let entry = state.domains.get_mut(&domain).ok_or("mock iommu: unknown domain")?;
        let pages = (len / ROCKET_PAGE_SIZE) as u64;
        let iova = entry.space.alloc(pages)?;
        entry.maps.push(MapEntry { iova, pa, len });
        state.events.push(format!("map {domain} {pa:x} {len} -> {iova:x}"));
        Ok(iova)
    }

    fn unmap(&mut self, domain: u32, iova: u64, len: usize) -> Result<()> {
        let mut state = self.state.borrow_mut();
        let entry = state.domains.get_mut(&domain).ok_or("mock iommu: unknown domain")?;
        let Some(pos) = entry.maps.iter().position(|m| m.iova == iova && m.len == len) else {
            return Err("mock iommu: unmap unknown mapping");
        };
        entry.maps.remove(pos);
        entry.space.free(iova, (len / ROCKET_PAGE_SIZE) as u64);
        state.events.push(format!("unmap {domain} {iova:x} {len}"));
        Ok(())
    }

    fn attach(&mut self, core: usize, domain: u32) -> Result<()> {
        let mut state = self.state.borrow_mut();
        if !state.domains.contains_key(&domain) {
            return Err("mock iommu: attach unknown domain");
        }
        if core >= state.attached.len() {
            return Err("mock iommu: unknown core");
        }
        if state.attached[core].is_some() {
            return Err("mock iommu: core already attached");
        }
        state.attached[core] = Some(domain);
        state.events.push(format!("attach {core} {domain}"));
        Ok(())
    }

    fn detach(&mut self, core: usize) -> Result<()> {
        let mut state = self.state.borrow_mut();
        if core >= state.attached.len() || state.attached[core].take().is_none() {
            return Err("mock iommu: core not attached");
        }
        state.events.push(format!("detach {core}"));
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn build_npu(
    config: RocketConfig,
) -> (
    RocketNpu<MockRegs, MockDma, MockIommu, MockPlatform>,
    MockRegs,
    MockDma,
    MockIommu,
    MockPlatform,
) {
    let regs = MockRegs::new(3);
    let dma = MockDma::new(16 * 1024 * 1024);
    let iommu = MockIommu::new(3, 16);
    let platform = MockPlatform::new();
    let npu = RocketNpu::new(regs.clone(), dma.clone(), iommu.clone(), platform.clone(), config)
        .expect("rocket npu init");
    (npu, regs, dma, iommu, platform)
}

fn small_model() -> Vec<u8> {
    RocketRegisterImage {
        words: vec![0x0001_0000_0000_0001, 0x0001_0000_0000_0002],
        fixups: Vec::new(),
    }
    .encode()
    .expect("encode small register image")
}

fn job(tensors: &[u32]) -> NpuJobRequest {
    NpuJobRequest { job_id: 1, model_id: 1, tensors: tensors.to_vec() }
}

fn prepare_ctx(npu: &mut impl NpuBackend, ctx: u32) {
    npu.create_model(ctx, 1, 32).expect("create model");
    npu.load_model(ctx, 1, &small_model()).expect("load model");
    npu.alloc_tensor(ctx, 7, 16).expect("alloc tensor");
    npu.write_tensor(ctx, 7, 0, &[0u8; 16]).expect("write tensor");
    npu.map_tensor(ctx, 7).expect("map tensor");
}

fn encode_image_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn read_text(chan: &mut Chan) -> String {
    let mut buf = [0u8; 4096];
    let n = port::devgpu::read(chan, &mut buf, u64::MAX).expect("read") as usize;
    String::from_utf8(buf[..n].to_vec()).expect("utf8")
}

// ---------------------------------------------------------------------------
// Inventory tests
// ---------------------------------------------------------------------------

#[test]
fn rocket_inventory_three_mainline_cores_and_no_display_endpoints() {
    let blob = mainline_dtb(true);
    let dt = DeviceTree::new(&blob).expect("dt");
    let accel = crate::soc::rk3588_accel::inventory(&dt);
    assert_eq!(accel.rknn.len(), 3);
    assert_eq!(accel.vop2.len(), 1);
    assert_eq!(accel.hdmi.len(), 1);
    assert_eq!(accel.dp.len(), 1);

    let inv = RocketInventory::from_accel(&accel).expect("rocket inventory");
    assert_eq!(inv.source, RocketInventorySource::MainlineCores);
    assert_eq!(inv.cores.len(), 3);
    for (index, core) in inv.cores.iter().enumerate() {
        let base = RK3588_NPU_CORE_BASES[index];
        assert_eq!(core.pc_base, base);
        assert_eq!(core.pc_len, RK3588_NPU_BLOCK_SIZE);
        assert_eq!(core.cna_base, base + RK3588_NPU_CNA_OFFSET);
        assert_eq!(core.cna_len, RK3588_NPU_BLOCK_SIZE);
        assert_eq!(core.core_base, base + RK3588_NPU_CORE_OFFSET);
        assert_eq!(core.core_len, RK3588_NPU_BLOCK_SIZE);
        assert_eq!(core.irq, Some(32 + 110 + index as u32));
        assert_eq!(core.clocks.len(), 4);
        assert_eq!(core.clock_names[0], "aclk");
        assert_eq!(core.resets.len(), 2);
        assert_eq!(core.reset_names[0], "srst_a");
        assert_eq!(core.power_domains.len(), 1);
        assert_eq!(core.iommus.len(), 1);
        assert!(core.path.starts_with("/npu@"));
        assert!(!core.path.contains("display"));
        for reference in core.clocks.iter().chain(core.iommus.iter()) {
            let path = reference.controller_path.as_deref().unwrap_or("");
            assert!(!path.contains("vop") && !path.contains("hdmi") && !path.contains("dp@"));
        }
    }
}

#[test]
fn rocket_inventory_vendor_single_node_fallback() {
    let blob = vendor_dtb();
    let dt = DeviceTree::new(&blob).expect("dt");
    let accel = crate::soc::rk3588_accel::inventory(&dt);
    assert_eq!(accel.rknn.len(), 1);
    let inv = RocketInventory::from_accel(&accel).expect("vendor rocket inventory");
    assert_eq!(inv.source, RocketInventorySource::VendorSingleNode);
    assert_eq!(inv.cores.len(), 3);
    for (index, core) in inv.cores.iter().enumerate() {
        let base = RK3588_NPU_CORE_BASES[index];
        assert_eq!(core.pc_base, base);
        assert_eq!(core.cna_base, base + RK3588_NPU_CNA_OFFSET);
        assert_eq!(core.core_base, base + RK3588_NPU_CORE_OFFSET);
        assert_eq!(core.irq, Some(32 + 110 + index as u32));
        assert_eq!(core.clocks.len(), 4);
        assert_eq!(core.resets.len(), 2);
    }
}

#[test]
fn rocket_inventory_rejects_disabled_conflicting_and_malformed_nodes() {
    let disabled_blob = disabled_mainline_dtb();
    let dt = DeviceTree::new(&disabled_blob).expect("dt");
    let accel = crate::soc::rk3588_accel::inventory(&dt);
    let err = RocketInventory::from_accel(&accel).unwrap_err();
    assert!(err.contains("no available"), "{err}");

    let conflict_blob = conflicting_dtb();
    let dt = DeviceTree::new(&conflict_blob).expect("dt");
    let accel = crate::soc::rk3588_accel::inventory(&dt);
    let err = RocketInventory::from_accel(&accel).unwrap_err();
    assert!(err.contains("conflicting"), "{err}");

    let malformed_blob = malformed_mainline_dtb();
    let dt = DeviceTree::new(&malformed_blob).expect("dt");
    let accel = crate::soc::rk3588_accel::inventory(&dt);
    let err = RocketInventory::from_accel(&accel).unwrap_err();
    assert!(err.contains("pc/cna/core"), "{err}");
}

// ---------------------------------------------------------------------------
// Descriptor / register layout tests
// ---------------------------------------------------------------------------

#[test]
fn rocket_registers_and_job_descriptor_match_mainline_rocket() {
    assert_eq!(ROCKET_REGCMD_ALIGN, 16);
    assert_eq!(ROCKET_MAX_REGCMDS, 0x20000);
    assert_eq!(ROCKET_JOB_TIMEOUT_MS, 500);
    assert_eq!(PC_BASE_ADDRESS_PC_SEL, 1);
    assert_eq!(PC_TASK_CON_JOB_START, 0x7001);
    assert_eq!(PC_INTERRUPT_DPU, 0x300);
    assert_eq!(ROCKET_PC_INTERRUPT_ALL, 0x1ffff);
    assert_eq!(CNA_S_POINTER, 0x4);
    assert_eq!(CORE_S_POINTER, 0x4);
    assert_eq!(PC_BASE_ADDRESS, 0x10);
    assert_eq!(ROCKET_S_POINTER_JOB_START, 0x0e);

    let good = RocketTask::new(0x2000_0000, 4);
    good.validate().expect("valid task");
    assert!(RocketTask::new(0x2000_0000, 0).validate().is_err());
    assert!(RocketTask::new(0x2000_0000, ROCKET_MAX_REGCMDS + 1).validate().is_err());
    assert!(RocketTask::new(0x2000_0001, 4).validate().is_err());
    assert!(RocketTask::new(0, 4).validate().is_err());

    let desc = RocketJobDesc { tasks: vec![good], tensors: vec![0x1000] };
    desc.validate(64, 32).expect("valid desc");
    assert!(RocketJobDesc { tasks: Vec::new(), tensors: Vec::new() }.validate(64, 32).is_err());
    assert!(RocketJobDesc { tasks: vec![good; 65], tensors: Vec::new() }.validate(64, 32).is_err());
    assert!(RocketJobDesc { tasks: vec![good], tensors: vec![0; 33] }.validate(64, 32).is_err());
}

fn register_image(words: Vec<u64>, fixups: Vec<RocketTensorFixup>) -> Vec<u8> {
    RocketRegisterImage { words, fixups }.encode().expect("encode register image")
}

#[test]
fn rocket_rejects_high_level_operation_descriptor_and_malformed_images() {
    let (mut npu, _regs, _dma, _iommu, _platform) = build_npu(RocketConfig::default());
    npu.create_model(1, 1, 48).expect("create model");

    let mut high_level = b"R9NPUOP1".to_vec();
    high_level.extend_from_slice(&[0u8; 16]);
    let err = npu.load_model(1, 1, &high_level).unwrap_err();
    assert!(err.contains("R9NPUOP1"), "{err}");
    assert!(RocketRegisterImage::decode(&high_level).unwrap_err().contains("R9NPUOP1"));

    let wrong_magic = [0u8; 24];
    let err = npu.load_model(1, 1, &wrong_magic).unwrap_err();
    assert!(err.contains("compiled Rocket register image"), "{err}");
    assert!(RocketRegisterImage::decode(&[0u8; 8]).is_err());
    assert!(RocketRegisterImage::decode(&[0u8; 12]).is_err());

    let valid = register_image(
        vec![0x1111, 0x2222],
        vec![RocketTensorFixup { word_index: 0, tensor_id: 7 }],
    );
    assert_eq!(valid.len(), ROCKET_IMAGE_HEADER_BYTES + ROCKET_IMAGE_FIXUP_BYTES + 16);
    assert_eq!(valid.len() % 16, 0);
    let decoded = RocketRegisterImage::decode(&valid).expect("decode valid image");
    assert_eq!(decoded.words, vec![0x1111, 0x2222]);
    assert_eq!(decoded.fixups, vec![RocketTensorFixup { word_index: 0, tensor_id: 7 }]);

    let mut bad_version = valid.clone();
    bad_version[8..12].copy_from_slice(&(ROCKET_IMAGE_VERSION + 1).to_le_bytes());
    assert!(RocketRegisterImage::decode(&bad_version).unwrap_err().contains("version"));

    let mut short_words = valid.clone();
    short_words.push(0);
    assert!(RocketRegisterImage::decode(&short_words).is_err());

    let mut zero_tensor = valid.clone();
    zero_tensor[20..24].copy_from_slice(&0u32.to_le_bytes());
    assert!(RocketRegisterImage::decode(&zero_tensor).unwrap_err().contains("zero tensor"));

    let mut out_of_range = valid.clone();
    out_of_range[16..20].copy_from_slice(&2u32.to_le_bytes());
    assert!(RocketRegisterImage::decode(&out_of_range).unwrap_err().contains("word index"));

    let mut reserved = valid.clone();
    reserved[24] = 1;
    assert!(RocketRegisterImage::decode(&reserved).unwrap_err().contains("reserved"));

    let duplicate = RocketRegisterImage {
        words: vec![0x1111],
        fixups: vec![
            RocketTensorFixup { word_index: 0, tensor_id: 7 },
            RocketTensorFixup { word_index: 0, tensor_id: 8 },
        ],
    };
    assert!(duplicate.encode().unwrap_err().contains("duplicate"));

    let empty = RocketRegisterImage { words: Vec::new(), fixups: Vec::new() };
    assert!(empty.encode().unwrap_err().contains("no register commands"));

    let err = npu.load_model(1, 1, &high_level).unwrap_err();
    assert!(err.contains("R9NPUOP1"), "{err}");
    npu.load_model(1, 1, &valid).expect("valid image loads");
}

#[test]
fn rocket_cumulative_model_load_appends_chunks_and_fails_closed() {
    let (mut npu, regs, _dma, _iommu, _platform) = build_npu(RocketConfig::default());
    let image = register_image(vec![0x1111, 0x2222, 0x3333], vec![]);
    npu.create_model(1, 1, image.len() as u64).expect("create model");
    npu.alloc_tensor(1, 7, 16).expect("alloc tensor");
    npu.map_tensor(1, 7).expect("map tensor");

    npu.load_model(1, 1, &image[..8]).expect("first partial chunk");
    assert!(npu.submit(1, &job(&[])).unwrap_err().contains("not loaded"));
    npu.load_model(1, 1, &image[8..24]).expect("second partial chunk");
    assert!(npu.submit(1, &job(&[])).unwrap_err().contains("not loaded"));
    npu.load_model(1, 1, &image[24..]).expect("final chunk completes image");
    assert!(npu.load_model(1, 1, &[0u8; 8]).unwrap_err().contains("exceeds"));

    let fence = npu.submit(1, &job(&[])).expect("submit after complete load");
    regs.set_raw_status(0, PC_INTERRUPT_DPU_0);
    assert!(npu.fence_completed(1, fence).expect("fence"));

    let (mut rollback, _regs, _dma, _iommu, _platform2) = build_npu(RocketConfig::default());
    rollback.create_model(1, 1, image.len() as u64).expect("create rollback model");
    let mut bad = image.clone();
    bad[0] = b'X';
    assert!(rollback.load_model(1, 1, &bad).is_err());
    rollback.load_model(1, 1, &image).expect("valid image after rollback");
}

#[test]
fn rocket_links_logical_tensor_ids_to_mapped_iovas() {
    let (mut npu, regs, dma, iommu, _platform) = build_npu(RocketConfig::default());
    let word0 = (0x0011u64 << 48) | (0xdead_beefu64 << 16) | 0x0044;
    let word1 = (0x0022u64 << 48) | (0x0123_4567u64 << 16) | 0x0088;
    let image = register_image(
        vec![word0, word1],
        vec![
            RocketTensorFixup { word_index: 0, tensor_id: 7 },
            RocketTensorFixup { word_index: 1, tensor_id: 8 },
        ],
    );
    npu.create_model(1, 1, image.len() as u64).expect("create model");
    npu.load_model(1, 1, &image).expect("load model");
    npu.alloc_tensor(1, 7, 16).expect("alloc tensor 7");
    npu.alloc_tensor(1, 8, 16).expect("alloc tensor 8");
    npu.write_tensor(1, 7, 0, &[0u8; 16]).expect("write tensor 7");
    npu.write_tensor(1, 8, 0, &[0u8; 16]).expect("write tensor 8");
    npu.map_tensor(1, 7).expect("map tensor 7");
    npu.map_tensor(1, 8).expect("map tensor 8");

    let domain = iommu.domain_ids()[0];
    let maps = iommu.maps(domain);
    assert_eq!(maps.len(), 3);
    let model_pa = maps[0].1;
    let iova7 = maps[1].0;
    let iova8 = maps[2].0;

    let err = npu.submit(1, &job(&[7])).unwrap_err();
    assert!(err.contains("not in submit"), "{err}");
    let fence = npu.submit(1, &job(&[7, 8])).expect("submit linked job");
    let cmd_offset = (ROCKET_IMAGE_HEADER_BYTES + 2 * ROCKET_IMAGE_FIXUP_BYTES) as u64;
    let raw = dma.read_raw(model_pa + cmd_offset, 16);
    let linked0 = u64::from_le_bytes(raw[0..8].try_into().unwrap());
    let linked1 = u64::from_le_bytes(raw[8..16].try_into().unwrap());
    assert_eq!(linked0 >> 48, 0x0011);
    assert_eq!(linked0 & 0xffff, 0x0044);
    assert_eq!((linked0 >> 16) & 0xffff_ffff, iova7);
    assert_eq!(linked1 >> 48, 0x0022);
    assert_eq!(linked1 & 0xffff, 0x0088);
    assert_eq!((linked1 >> 16) & 0xffff_ffff, iova8);

    regs.set_raw_status(0, PC_INTERRUPT_DPU_0);
    assert!(npu.fence_completed(1, fence).expect("complete linked job"));
    npu.unmap_tensor(1, 8).expect("unmap tensor 8");
    assert_eq!(npu.submit(1, &job(&[7, 8])).unwrap_err(), "rocket: tensor is not mapped");
}

// ---------------------------------------------------------------------------
// Backend lifecycle tests
// ---------------------------------------------------------------------------

#[test]
fn rocket_init_probe_sequences_power_clocks_reset_and_skips_failed_core() {
    let regs = MockRegs::new(3);
    let dma = MockDma::new(16 * 1024 * 1024);
    let iommu = MockIommu::new(3, 16);
    let platform = MockPlatform::new();
    platform.set_fail_deassert_core(Some(1));
    let mut npu = RocketNpu::new(regs, dma, iommu, platform.clone(), RocketConfig::default())
        .expect("npu init");
    assert_eq!(npu.live_core_count(), 2);
    assert_eq!(npu.info().unwrap().cores, 2);
    let events = platform.events();
    let core0 = events
        .windows(5)
        .position(|w| {
            w == [
                "power_on 0".to_string(),
                "clocks_on 0".to_string(),
                "reset_assert 0".to_string(),
                "delay_us 10".to_string(),
                "reset_deassert 0".to_string(),
            ]
        })
        .expect("core 0 init sequence");
    assert!(core0 < events.len());
    assert!(events.iter().any(|e| e == "reset_deassert_fail 1"));
    assert!(events.iter().any(|e| e == "clocks_off 1"));
    assert!(events.iter().any(|e| e == "power_off 1"));
    assert!(events.iter().any(|e| e == "reset_deassert 2"));

    let regs = MockRegs::new(1);
    let dma = MockDma::new(16 * 1024 * 1024);
    let iommu = MockIommu::new(1, 16);
    let platform = MockPlatform::new();
    platform.set_fail_power_core(Some(0));
    let err = RocketNpu::new(regs, dma, iommu, platform, RocketConfig::default())
        .err()
        .expect("all cores failed");
    assert!(err.contains("no NPU core"), "{err}");
}

#[test]
fn rocket_model_tensor_submit_completion_and_readback() {
    let config = RocketConfig::default();
    let max_model_bytes = config.max_model_bytes;
    let max_tensor_bytes = config.max_tensor_bytes;
    let (mut npu, regs, dma, iommu, platform) = build_npu(config);
    assert_eq!(npu.info().unwrap(), NpuInfo { cores: 3, max_model_bytes, max_tensor_bytes });
    npu.create_model(1, 1, 32).expect("create model");
    npu.load_model(1, 1, &small_model()).expect("load model");
    npu.alloc_tensor(1, 7, 16).expect("alloc tensor");
    npu.write_tensor(1, 7, 4, &[1, 2, 3, 4]).expect("write tensor");
    let mut out = [0u8; 4];
    npu.read_tensor(1, 7, 4, &mut out).expect("read tensor");
    assert_eq!(out, [1, 2, 3, 4]);
    assert!(dma.events().iter().any(|e| e.starts_with("sync_dev")));
    npu.map_tensor(1, 7).expect("map tensor");

    let domain = iommu.domain_ids()[0];
    let maps = iommu.maps(domain);
    assert_eq!(maps.len(), 2);
    let model_iova = maps[0].0;
    let model_pa = maps[0].1;
    let tensor_pa = maps[1].1;
    assert_eq!(dma.read_raw(model_pa, 8), ROCKET_IMAGE_MAGIC.to_vec());
    assert_eq!(dma.read_raw(tensor_pa + 4, 4), vec![1, 2, 3, 4]);
    assert!(iommu.events().iter().any(|e| e.starts_with("map")));

    let fence = npu.submit(1, &job(&[7])).expect("submit");
    assert_eq!(fence, 1);
    assert_eq!(npu.stats().jobs_submitted, 1);
    let writes = regs.writes_for_core(0);
    let start = writes
        .iter()
        .position(|w| *w == (RocketBlock::Pc, PC_BASE_ADDRESS, 1))
        .expect("PC start sequence");
    assert_eq!(writes[start + 1], (RocketBlock::Cna, CNA_S_POINTER, ROCKET_S_POINTER_JOB_START));
    assert_eq!(writes[start + 2], (RocketBlock::Core, CORE_S_POINTER, ROCKET_S_POINTER_JOB_START));
    assert_eq!(
        writes[start + 3],
        (RocketBlock::Pc, PC_BASE_ADDRESS, (model_iova + ROCKET_IMAGE_HEADER_BYTES as u64) as u32)
    );
    assert_eq!(writes[start + 4], (RocketBlock::Pc, PC_REGISTER_AMOUNTS, 0));
    assert_eq!(writes[start + 5], (RocketBlock::Pc, PC_INTERRUPT_MASK, PC_INTERRUPT_DPU));
    assert_eq!(writes[start + 6], (RocketBlock::Pc, PC_INTERRUPT_CLEAR, PC_INTERRUPT_DPU));
    assert_eq!(writes[start + 7], (RocketBlock::Pc, PC_TASK_CON, PC_TASK_CON_JOB_START));
    assert_eq!(writes[start + 8], (RocketBlock::Pc, PC_TASK_DMA_BASE_ADDR, 0));
    assert_eq!(writes[start + 9], (RocketBlock::Pc, PC_OPERATION_ENABLE, 1));
    assert_eq!(iommu.attached(0), Some(domain));
    assert_eq!(npu.fence_completed(1, 1).unwrap(), false);
    assert_eq!(npu.handle_irq(0), RocketIrqStatus::NotMine);

    dma.write_raw(tensor_pa, &[9, 8, 7, 6]);
    regs.set_raw_status(0, PC_INTERRUPT_DPU_0 | PC_INTERRUPT_DPU_1);
    assert_eq!(npu.fence_completed(1, 1).expect("complete"), true);
    assert_eq!(regs.raw_status(0), 0);
    assert_eq!(iommu.attached(0), None);
    let st = npu.stats();
    assert_eq!(st.jobs_completed, 1);
    assert_eq!(st.jobs_failed, 0);
    let writes = regs.writes_for_core(0);
    assert!(writes.contains(&(RocketBlock::Pc, PC_OPERATION_ENABLE, 0)));
    assert!(writes.contains(&(RocketBlock::Pc, PC_INTERRUPT_CLEAR, ROCKET_PC_INTERRUPT_ALL)));

    let mut out = [0u8; 4];
    npu.read_tensor(1, 7, 0, &mut out).expect("readback");
    assert_eq!(out, [9, 8, 7, 6]);
    assert!(dma.events().iter().any(|e| e.starts_with("sync_cpu")));

    npu.unmap_tensor(1, 7).expect("unmap");
    npu.free_tensor(1, 7).expect("free tensor");
    npu.unload_model(1, 1).expect("unload model");
    npu.drain_context(1).expect("drain");
    assert_eq!(npu.stats().contexts_drained, 1);
    assert_eq!(iommu.domain_count(), 0);
    assert_eq!(dma.live_bytes(), 0);
    assert!(!platform.events().is_empty());
}

#[test]
fn rocket_multi_task_job_advances_on_each_completion_irq() {
    let (mut npu, regs, dma, iommu, _platform) = build_npu(RocketConfig::default());
    let desc = RocketJobDesc {
        tasks: vec![RocketTask::new(0x2000_0000, 4), RocketTask::new(0x2000_1000, 2)],
        tensors: Vec::new(),
    };
    let fence = npu.submit_job_desc(1, desc).expect("submit desc");
    assert_eq!(fence, 1);
    let writes = regs.writes_for_core(0);
    assert!(writes.iter().any(|w| *w == (RocketBlock::Pc, PC_REGISTER_AMOUNTS, 1)));
    assert!(writes.iter().any(|w| *w == (RocketBlock::Pc, PC_BASE_ADDRESS, 0x2000_0000)));

    regs.set_raw_status(0, PC_INTERRUPT_DPU_0);
    assert_eq!(npu.handle_irq(0), RocketIrqStatus::Handled);
    assert_eq!(npu.fence_completed(1, 1).unwrap(), false);
    let writes = regs.writes_for_core(0);
    assert!(writes.iter().any(|w| *w == (RocketBlock::Pc, PC_BASE_ADDRESS, 0x2000_1000)));
    assert!(writes.iter().any(|w| *w == (RocketBlock::Pc, PC_REGISTER_AMOUNTS, 0)));
    assert_eq!(npu.stats().jobs_completed, 0);

    regs.set_raw_status(0, PC_INTERRUPT_DPU_1);
    assert_eq!(npu.handle_irq(0), RocketIrqStatus::Handled);
    assert_eq!(npu.fence_completed(1, 1).unwrap(), true);
    assert_eq!(npu.stats().jobs_completed, 1);
    assert_eq!(iommu.attached(0), None);
    npu.drain_context(1).expect("drain");
    assert_eq!(iommu.domain_count(), 0);
    assert_eq!(dma.live_bytes(), 0);
}

#[test]
fn rocket_timeout_resets_core_fails_fence_and_recovers() {
    let config = RocketConfig { job_timeout_ms: 10, ..RocketConfig::default() };
    let (mut npu, regs, _dma, iommu, platform) = build_npu(config);
    prepare_ctx(&mut npu, 1);
    let fence = npu.submit(1, &job(&[7])).expect("submit");
    let before = platform.events().len();
    platform.advance_ms(10);
    let err = npu.fence_completed(1, fence).unwrap_err();
    assert!(err.contains("timed out"), "{err}");
    let events = platform.events();
    let tail = &events[before..];
    let reset = tail
        .windows(3)
        .position(|w| {
            w == [
                "reset_assert 0".to_string(),
                "delay_us 10".to_string(),
                "reset_deassert 0".to_string(),
            ]
        })
        .expect("timeout reset sequence");
    assert!(reset < tail.len());
    assert_eq!(npu.stats().jobs_failed, 1);
    assert_eq!(npu.stats().jobs_completed, 0);
    assert_eq!(iommu.attached(0), None);

    let fence2 = npu.submit(1, &job(&[7])).expect("resubmit");
    assert_eq!(fence2, 2);
    regs.set_raw_status(0, PC_INTERRUPT_DPU_0);
    assert_eq!(npu.fence_completed(1, fence2).unwrap(), true);
    assert_eq!(npu.stats().jobs_completed, 1);
}

#[test]
fn rocket_wait_fence_times_out_and_cleans_core() {
    let config = RocketConfig { job_timeout_ms: 2, ..RocketConfig::default() };
    let (mut npu, _regs, _dma, iommu, platform) = build_npu(config);
    prepare_ctx(&mut npu, 1);
    let fence = npu.submit(1, &job(&[7])).expect("submit");
    let err = npu.wait_fence(1, fence).unwrap_err();
    assert!(err.contains("timed out"), "{err}");
    assert_eq!(npu.stats().jobs_failed, 1);
    assert_eq!(iommu.attached(0), None);
    assert!(platform.events().iter().any(|e| e == "reset_assert 0"));
}

#[test]
fn rocket_dma_error_irq_fails_job_resets_core_and_recovers() {
    let (mut npu, regs, _dma, iommu, platform) = build_npu(RocketConfig::default());
    prepare_ctx(&mut npu, 1);
    let fence = npu.submit(1, &job(&[7])).expect("submit");
    let before = platform.events().len();
    regs.set_raw_status(0, PC_INTERRUPT_DMA_READ_ERROR);
    let err = npu.fence_completed(1, fence).unwrap_err();
    assert!(err.contains("DMA read"), "{err}");
    assert!(platform.events()[before..].iter().any(|e| e == "reset_assert 0"));
    assert_eq!(iommu.attached(0), None);
    assert_eq!(npu.stats().jobs_failed, 1);
    assert_eq!(npu.handle_irq(0), RocketIrqStatus::NotMine);

    let fence2 = npu.submit(1, &job(&[7])).expect("resubmit");
    regs.set_raw_status(0, PC_INTERRUPT_DPU_0);
    assert_eq!(npu.fence_completed(1, fence2).unwrap(), true);
    assert_eq!(npu.stats().jobs_completed, 1);
}

#[test]
fn rocket_bounded_ownership_memory_contexts_and_in_use_checks() {
    let config = RocketConfig {
        max_contexts: 2,
        max_models_per_context: 1,
        max_tensors_per_context: 2,
        max_model_bytes: 64,
        max_tensor_bytes: 48,
        max_context_tensor_bytes: 48,
        max_device_model_bytes: 64,
        max_device_tensor_bytes: 64,
        ..RocketConfig::default()
    };
    let (mut npu, regs, dma, iommu, _platform) = build_npu(config);
    npu.create_model(1, 1, 32).expect("model");
    assert!(npu.create_model(1, 1, 32).is_err());
    assert!(npu.create_model(1, 2, 65).is_err());
    assert!(npu.create_model(1, 2, 40).is_err());
    assert!(npu.load_model(1, 1, &[0u8; 7]).is_err());
    assert!(npu.load_model(1, 1, &[0u8; 12]).is_err());
    assert!(npu.load_model(1, 1, &[0u8; 40]).is_err());
    npu.load_model(1, 1, &small_model()).expect("load model");
    assert!(npu.submit(1, &job(&[10])).is_err());

    npu.alloc_tensor(1, 10, 32).expect("tensor 10");
    assert!(npu.alloc_tensor(1, 10, 8).is_err());
    assert!(npu.alloc_tensor(1, 11, 49).is_err());
    assert!(npu.alloc_tensor(1, 11, 17).is_err());
    npu.alloc_tensor(1, 11, 16).expect("tensor 11");
    assert!(npu.alloc_tensor(1, 12, 8).is_err());
    assert!(npu.alloc_tensor(2, 10, 17).is_err());

    assert_eq!(
        npu.write_tensor(2, 10, 0, &[1]).unwrap_err(),
        "rocket: tensor is not owned by context"
    );
    let mut out = [0u8; 1];
    assert_eq!(
        npu.read_tensor(2, 10, 0, &mut out).unwrap_err(),
        "rocket: tensor is not owned by context"
    );
    assert!(npu.map_tensor(2, 10).is_err());
    assert!(npu.free_tensor(2, 10).is_err());
    assert!(npu.load_model(2, 1, &small_model()).is_err());
    assert!(npu.unload_model(2, 1).is_err());

    assert_eq!(npu.submit(1, &job(&[10])).unwrap_err(), "rocket: tensor is not mapped");
    npu.map_tensor(1, 10).expect("map");
    assert_eq!(npu.map_tensor(1, 10).unwrap_err(), "rocket: tensor is mapped");
    assert_eq!(npu.free_tensor(1, 10).unwrap_err(), "rocket: tensor is mapped");
    let fence = npu.submit(1, &job(&[10])).expect("submit");
    assert!(npu.unmap_tensor(1, 10).unwrap_err().contains("in use"));
    assert!(npu.write_tensor(1, 10, 0, &[1]).unwrap_err().contains("in use"));
    assert!(npu.unload_model(1, 1).unwrap_err().contains("in use"));
    assert!(npu.create_model(3, 1, 8).unwrap_err().contains("too many contexts"));

    regs.set_raw_status(0, PC_INTERRUPT_DPU_0);
    assert_eq!(npu.fence_completed(1, fence).expect("complete"), true);
    npu.unmap_tensor(1, 10).expect("unmap 10");
    npu.free_tensor(1, 10).expect("free 10");
    npu.free_tensor(1, 11).expect("free 11");
    npu.unload_model(1, 1).expect("unload model");
    npu.drain_context(1).expect("drain ctx1");
    npu.drain_context(2).expect("drain ctx2");
    assert_eq!(iommu.domain_count(), 0);
    assert_eq!(dma.live_bytes(), 0);
}

// ---------------------------------------------------------------------------
// Queue, fence ordering, drain and port integration tests
// ---------------------------------------------------------------------------

#[test]
fn rocket_bounded_queue_and_fence_ordering_per_context() {
    let config = RocketConfig { max_pending_jobs: 1, max_contexts: 8, ..RocketConfig::default() };
    let (mut npu, regs, _dma, iommu, _platform) = build_npu(config);
    for ctx in 1..=4u32 {
        prepare_ctx(&mut npu, ctx);
        let fence = npu.submit(ctx, &job(&[7])).expect("submit");
        assert_eq!(fence, u64::from(ctx));
    }
    prepare_ctx(&mut npu, 5);
    assert_eq!(npu.submit(5, &job(&[7])).unwrap_err(), "rocket: job queue full");
    assert_eq!(npu.stats().jobs_submitted, 4);

    // Same-context second job waits behind the first even when a core is free.
    let (mut npu2, regs2, _dma2, iommu2, _platform2) = build_npu(RocketConfig::default());
    npu2.create_model(1, 1, 32).expect("model ctx1");
    npu2.load_model(1, 1, &small_model()).unwrap();
    npu2.alloc_tensor(1, 7, 16).unwrap();
    npu2.map_tensor(1, 7).unwrap();
    let f1 = npu2.submit(1, &job(&[7])).unwrap();
    let f2 = npu2.submit(1, &job(&[7])).unwrap();
    assert_eq!((f1, f2), (1, 2));
    assert!(regs2.writes_for_core(1).is_empty());
    assert_eq!(npu2.fence_completed(1, 1).unwrap(), false);
    assert_eq!(npu2.fence_completed(1, 2).unwrap(), false);

    prepare_ctx(&mut npu2, 2);
    let f3 = npu2.submit(2, &job(&[7])).unwrap();
    assert_eq!(f3, 3);
    assert_eq!(iommu2.attached(1), Some(2));
    regs2.set_raw_status(1, PC_INTERRUPT_DPU_0);
    assert_eq!(npu2.fence_completed(2, 3).unwrap(), true);
    assert_eq!(npu2.fence_completed(1, 1).unwrap(), false);

    regs2.set_raw_status(0, PC_INTERRUPT_DPU_0);
    assert_eq!(npu2.fence_completed(1, 1).unwrap(), true);
    assert!(!regs2.writes_for_core(0).is_empty());
    regs2.set_raw_status(0, PC_INTERRUPT_DPU_0);
    assert_eq!(npu2.fence_completed(1, 2).unwrap(), true);
    assert_eq!(npu2.stats().jobs_completed, 3);

    // Finish the first backend's queued/running jobs to prove bounded cleanup.
    for core in 0..3 {
        regs.set_raw_status(core, PC_INTERRUPT_DPU_0);
    }
    npu.poll().expect("complete cores 0-2");
    regs.set_raw_status(0, PC_INTERRUPT_DPU_0);
    npu.poll().expect("complete queued job");
    for ctx in 1..=4u32 {
        assert_eq!(npu.fence_completed(ctx, u64::from(ctx)).expect("fence done"), true);
    }
    assert_eq!(iommu.attached(0), None);
    assert_eq!(iommu.attached(1), None);
    assert_eq!(iommu.attached(2), None);
}

#[test]
fn rocket_drain_context_cancels_jobs_before_releasing_resources() {
    let (mut npu, regs, dma, iommu, platform) = build_npu(RocketConfig::default());
    prepare_ctx(&mut npu, 1);
    prepare_ctx(&mut npu, 2);
    let f1 = npu.submit(1, &job(&[7])).expect("ctx1 job");
    let f2 = npu.submit(2, &job(&[7])).expect("ctx2 job");
    let f3 = npu.submit(1, &job(&[7])).expect("ctx1 queued job");
    assert_eq!((f1, f2, f3), (1, 2, 3));
    let before = platform.events().len();
    npu.drain_context(1).expect("drain ctx1");
    let st = npu.stats();
    assert_eq!(st.contexts_drained, 1);
    assert_eq!(st.contexts_cancelled, 1);
    assert_eq!(st.jobs_failed, 2);
    assert!(platform.events()[before..].iter().any(|e| e == "reset_assert 0"));
    assert!(npu.fence_completed(1, 1).unwrap_err().contains("cancelled"));
    assert!(npu.fence_completed(1, 3).unwrap_err().contains("cancelled"));
    assert_eq!(iommu.attached(0), None);
    assert_eq!(iommu.attached(1), Some(2));

    npu.unmap_tensor(1, 7).expect("unmap ctx1 tensor");
    npu.free_tensor(1, 7).expect("free ctx1 tensor");
    npu.unload_model(1, 1).expect("unload ctx1 model");
    assert_eq!(iommu.domain_count(), 1);

    regs.set_raw_status(1, PC_INTERRUPT_DPU_0);
    assert_eq!(npu.fence_completed(2, 2).expect("ctx2 completes"), true);
    let mut out = [0u8; 4];
    npu.read_tensor(2, 7, 0, &mut out).expect("ctx2 tensor intact");

    npu.drain_context(2).expect("drain ctx2");
    npu.unmap_tensor(2, 7).expect("unmap ctx2");
    npu.free_tensor(2, 7).expect("free ctx2 tensor");
    npu.unload_model(2, 1).expect("unload ctx2 model");
    assert_eq!(iommu.domain_count(), 0);
    assert_eq!(dma.live_bytes(), 0);
}

#[test]
fn rocket_compute_only_has_no_display_surface_or_capability() {
    let sources = [
        ("mod.rs", include_str!("mod.rs")),
        ("rocket.rs", include_str!("rocket.rs")),
        ("orangepi5pro/npu.rs", include_str!("../../../aarch64/src/platform/orangepi5pro/npu.rs")),
    ];
    const FORBIDDEN: &[&str] = &[
        "fn draw(",
        "fn render(",
        "fn present(",
        "fn scanout(",
        "fn blit(",
        "fn bind_gpu(",
        "fn mode(",
        "fn edid(",
        "fn damage(",
        "ScenePresenter",
        "HostBlit",
        "devdraw",
        "Framebuffer2D",
        "set_scanout_hook",
        "publish_screen",
        "venus",
        "Venus",
        "virtio",
        "VirtIO",
        "libmali",
        "librknnrt",
    ];
    for (name, source) in sources {
        for needle in FORBIDDEN {
            assert!(!source.contains(needle), "{name} contains forbidden surface {needle}");
        }
    }
    let caps = crate::registry::capabilities_of(crate::registry::AcceleratorKind::Rknn);
    assert_eq!(caps, crate::registry::AcceleratorCapabilities::NPU);
    for forbidden in [
        crate::registry::AcceleratorCapabilities::RENDER,
        crate::registry::AcceleratorCapabilities::DISPLAY,
        crate::registry::AcceleratorCapabilities::PRESENT,
        crate::registry::AcceleratorCapabilities::TEXTURE,
    ] {
        assert!(!caps.intersects(forbidden));
    }
}

#[test]
fn port_devnpu_publishes_compute_only_rocket_backend() {
    let (npu, regs, dma, iommu, _platform) = build_npu(RocketConfig::default());
    port::devnpu::publish_npu(Box::new(npu)).expect("publish rocket backend");
    assert!(port::devnpu::npu_bound());
    let root = port::devgpu::attach().expect("attach #G");
    let npu_dir = port::devgpu::walk(&root, b"npu").expect("walk npu");
    let clone = port::devgpu::walk(&npu_dir, b"clone").expect("walk clone");
    let mut clone = port::devgpu::open(&clone, ORDWR).expect("open clone");
    let ctx_id: u32 = read_text(&mut clone).trim().parse().expect("ctx id");
    let ctx = port::devgpu::walk(&npu_dir, ctx_id.to_string().as_bytes()).expect("ctx dir");

    for name in [
        b"draw".as_slice(),
        b"render",
        b"present",
        b"scanout",
        b"blit",
        b"bind-gpu",
        b"mode",
        b"edid",
        b"damage",
        b"display",
    ] {
        assert_eq!(
            port::devgpu::walk(&ctx, name).err().expect("forbidden walk"),
            "devnpu: NPU is compute-only"
        );
    }

    let info = port::devgpu::walk(&ctx, b"info").expect("walk info");
    let mut info = port::devgpu::open(&info, OREAD).expect("open info");
    let info_text = read_text(&mut info);
    assert!(info_text.contains("compute-only cores 3"), "{info_text}");

    let ctl = port::devgpu::walk(&ctx, b"ctl").expect("walk ctl");
    let mut ctl = port::devgpu::open(&ctl, ORDWR).expect("open ctl");
    assert_eq!(
        port::devgpu::write(&mut ctl, b"present 1\n", 0).unwrap_err(),
        "devnpu: NPU is compute-only"
    );

    let model = port::devgpu::walk(&ctx, b"model").expect("walk model");
    let mut model = port::devgpu::open(&model, ORDWR).expect("open model");
    port::devgpu::write(&mut model, b"create 1 32\n", 0).expect("create model");
    let load_line = format!("load 1 {}\n", encode_image_hex(&small_model()));
    port::devgpu::write(&mut model, load_line.as_bytes(), 0).expect("load model");

    let tensor = port::devgpu::walk(&ctx, b"tensor").expect("walk tensor");
    let mut tensor = port::devgpu::open(&tensor, ORDWR).expect("open tensor");
    port::devgpu::write(&mut tensor, b"alloc 7 16\n", 0).expect("alloc tensor");
    port::devgpu::write(&mut tensor, b"write 7 0 000102030405060708090a0b0c0d0e0f\n", 0)
        .expect("write tensor");
    port::devgpu::write(&mut tensor, b"map 7\n", 0).expect("map tensor");

    let submit = port::devgpu::walk(&ctx, b"submit").expect("walk submit");
    let mut submit = port::devgpu::open(&submit, ORDWR).expect("open submit");
    port::devgpu::write(&mut submit, b"submit 1 7\n", 0).expect("submit");
    assert_eq!(read_text(&mut submit), "1\n");

    let fence = port::devgpu::walk(&ctx, b"fence").expect("walk fence");
    let mut fence = port::devgpu::open(&fence, ORDWR).expect("open fence");
    let mut buf = [0u8; 64];
    let n = port::devgpu::read(&mut fence, &mut buf, 0).expect("fence status") as usize;
    assert_eq!(&buf[..n], b"0 1\n");

    let domain = iommu.domain_ids()[0];
    let maps = iommu.maps(domain);
    assert_eq!(maps.len(), 2);
    let tensor_pa = maps[1].1;
    dma.write_raw(tensor_pa, &[0xaa; 16]);
    regs.set_raw_status(0, PC_INTERRUPT_DPU_0);
    let n = port::devgpu::read(&mut fence, &mut buf, 0).expect("fence completion") as usize;
    assert_eq!(&buf[..n], b"1 1\n");

    let stats = port::devgpu::walk(&ctx, b"stats").expect("walk stats");
    let mut stats = port::devgpu::open(&stats, OREAD).expect("open stats");
    let stats_text = read_text(&mut stats);
    assert!(
        stats_text.contains("jobs_submitted 1 jobs_completed 1 jobs_failed 0 contexts_drained 0"),
        "{stats_text}"
    );

    port::devgpu::write(&mut tensor, b"read 7 0 16\n", 0).expect("read tensor");
    assert_eq!(read_text(&mut tensor), "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n");

    for chan in [&mut info, &mut ctl, &mut model, &mut tensor, &mut submit, &mut fence, &mut stats]
    {
        port::devgpu::close(chan);
    }
    port::devgpu::close(&clone);
    assert_eq!(iommu.domain_count(), 0);
    assert_eq!(dma.live_bytes(), 0);
}
