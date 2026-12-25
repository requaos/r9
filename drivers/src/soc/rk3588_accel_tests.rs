use port::fdt::{DeviceTree, FDT_HEADER_SIZE, RegBlock};

use super::rk3588_accel::*;

const GIC: u32 = 1;
const CRU: u32 = 2;
const EXTCLK: u32 = 3;
const PLL: u32 = 4;
const POWER1: u32 = 5;
const POWER0: u32 = 6;
const IOMMU: u32 = 7;
const GPU_OPP: u32 = 8;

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

    fn prop_regs(&mut self, regs: &[(u64, u64)], addr_cells: usize, size_cells: usize) {
        let mut bytes = Vec::new();
        let push_cells = |bytes: &mut Vec<u8>, value: u64, cells: usize| {
            if cells == 2 {
                bytes.extend_from_slice(&((value >> 32) as u32).to_be_bytes());
            }
            bytes.extend_from_slice(&(value as u32).to_be_bytes());
        };
        for &(addr, size) in regs {
            push_cells(&mut bytes, addr, addr_cells);
            push_cells(&mut bytes, size, size_cells);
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

fn strs(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| String::from(*item)).collect()
}

fn assert_ref(reference: &PhandleRef, phandle: u32, path: &str, cells: &[u32]) {
    assert_eq!(reference.phandle, phandle);
    assert_eq!(reference.controller_path.as_deref(), Some(path));
    assert_eq!(reference.cells.as_slice(), cells);
}

fn full_rk3588_dtb() -> Vec<u8> {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.prop_u32("interrupt-parent", GIC);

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

    b.begin_node("extclk");
    b.prop_strings("compatible", &["fixed-clock"]);
    b.prop_u32("#clock-cells", 0);
    b.prop_u32("phandle", EXTCLK);
    b.end_node();

    b.begin_node("pll");
    b.prop_strings("compatible", &["fixed-clock"]);
    b.prop_u32("#clock-cells", 2);
    b.prop_u32("phandle", PLL);
    b.end_node();

    b.begin_node("power-controller@fd8c0000");
    b.prop_strings("compatible", &["rockchip,rk3588-power-controller"]);
    b.prop_u32("#power-domain-cells", 1);
    b.prop_u32("phandle", POWER1);
    b.end_node();

    b.begin_node("power-controller@fd8d0000");
    b.prop_strings("compatible", &["rockchip,rk3588-power-controller"]);
    b.prop_u32("#power-domain-cells", 0);
    b.prop_u32("phandle", POWER0);
    b.end_node();

    b.begin_node("iommu@fdab9000");
    b.prop_strings("compatible", &["rockchip,rk3588-iommu"]);
    b.prop_u32("#iommu-cells", 1);
    b.prop_u32("phandle", IOMMU);
    b.end_node();

    b.begin_node("gpu-opp-table");
    b.prop_strings("compatible", &["operating-points-v2"]);
    b.prop_u32("phandle", GPU_OPP);
    b.end_node();

    b.begin_node("gpu@fb000000");
    b.prop_strings("compatible", &["rockchip,rk3588-mali", "arm,mali-valhall-csf"]);
    b.prop_regs(&[(0xfb00_0000, 0x0020_0000)], 2, 2);
    b.prop_u32s("interrupts", &[0, 150, 4, 0, 151, 4]);
    b.prop_strings("interrupt-names", &["job", "mmu"]);
    b.prop_u32s("clocks", &[CRU, 100, CRU, 101, EXTCLK, PLL, 5, 6]);
    b.prop_strings("clock-names", &["core", "bus", "ext", "pll"]);
    b.prop_u32s("resets", &[CRU, 10]);
    b.prop_strings("reset-names", &["gpu"]);
    b.prop_u32s("power-domains", &[POWER1, 1]);
    b.prop_u32s("iommus", &[IOMMU, 0]);
    b.prop_strings("iommu-names", &["gpu"]);
    b.prop_u32s("assigned-clocks", &[CRU, 200]);
    b.prop_u32s("operating-points-v2", &[GPU_OPP]);
    b.prop_string("status", "okay");
    b.end_node();

    b.begin_node("vop@fdd90000");
    b.prop_strings("compatible", &["rockchip,rk3588-vop"]);
    b.prop_regs(&[(0xfdd9_0000, 0x0001_0000), (0xfddc_0000, 0x0001_0000)], 2, 2);
    b.prop_u32("interrupt-parent", GIC);
    b.prop_u32s("interrupts", &[0, 160, 4]);
    b.prop_strings("interrupt-names", &["vblank"]);
    b.prop_u32s("clocks", &[CRU, 110, CRU, 111]);
    b.prop_strings("clock-names", &["aclk", "hclk"]);
    b.prop_u32s("resets", &[CRU, 20]);
    b.prop_strings("reset-names", &["vop"]);
    b.prop_u32s("power-domains", &[POWER1, 2, POWER0]);
    b.prop_u32s("iommus", &[IOMMU, 1]);
    b.prop_strings("iommu-names", &["vop"]);
    b.end_node();

    b.begin_node("hdmi@fde80000");
    b.prop_strings("compatible", &["rockchip,rk3588-dw-hdmi-qp"]);
    b.prop_regs(&[(0xfde8_0000, 0x0001_0000)], 2, 2);
    b.prop_u32s("interrupts", &[0, 170, 4]);
    b.prop_strings("interrupt-names", &["hpd"]);
    b.prop_u32s("clocks", &[CRU, 120, CRU, 121]);
    b.prop_strings("clock-names", &["iahb", "cec"]);
    b.prop_u32s("resets", &[CRU, 30]);
    b.prop_strings("reset-names", &["hdmi"]);
    b.prop_u32s("power-domains", &[POWER1, 3]);
    b.end_node();

    b.begin_node("dp@fde50000");
    b.prop_strings("compatible", &["rockchip,rk3588-dp"]);
    b.prop_regs(&[(0xfde5_0000, 0x0001_0000)], 2, 2);
    b.prop_u32s("interrupts", &[0, 180, 4]);
    b.prop_strings("interrupt-names", &["hotplug"]);
    b.prop_u32s("clocks", &[CRU, 130]);
    b.prop_strings("clock-names", &["dp"]);
    b.prop_u32s("resets", &[CRU, 40]);
    b.prop_strings("reset-names", &["dp"]);
    b.prop_u32s("power-domains", &[POWER1, 4]);
    b.end_node();

    b.begin_node("bridge@0");
    b.prop_strings("compatible", &["lontium,lt8711uxd"]);
    b.end_node();

    let npu_names = ["npu@fdab0000", "npu@fdac0000", "npu@fdad0000"];
    let npu_bases = [0xfdab_0000u64, 0xfdac_0000, 0xfdad_0000];
    for index in 0..3u32 {
        b.begin_node(npu_names[index as usize]);
        b.prop_strings("compatible", &["rockchip,rk3588-rknn-core"]);
        b.prop_regs(&[(npu_bases[index as usize], 0x0001_0000)], 2, 2);
        b.prop_u32s("interrupts", &[0, 190 + index, 4]);
        b.prop_strings("interrupt-names", &["npu"]);
        b.prop_u32s("clocks", &[CRU, 140 + index]);
        b.prop_strings("clock-names", &["aclk"]);
        b.prop_u32s("resets", &[CRU, 50 + index]);
        b.prop_strings("reset-names", &["npu"]);
        b.prop_u32s("power-domains", &[POWER1, 6 + index]);
        b.prop_u32s("iommus", &[IOMMU, 2 + index]);
        b.prop_strings("iommu-names", &["npu"]);
        b.end_node();
    }

    b.end_node();
    b.finish()
}

#[test]
fn full_rk3588_tree_resolves_all_nodes_and_resources() {
    let blob = full_rk3588_dtb();
    let dt = DeviceTree::new(&blob).expect("dt");
    let inv = inventory(&dt);

    assert_eq!(inv.mali.len(), 1);
    assert_eq!(inv.vop2.len(), 1);
    assert_eq!(inv.hdmi.len(), 1);
    assert_eq!(inv.dp.len(), 1);
    assert_eq!(inv.lt8711.len(), 1);
    assert_eq!(inv.rknn_cores().len(), 3);

    let mali = &inv.mali[0];
    assert_eq!(mali.kind, AccelKind::Mali);
    assert_eq!(mali.name, "gpu@fb000000");
    assert_eq!(mali.path, "/gpu@fb000000");
    assert_eq!(mali.compatible, strs(&["rockchip,rk3588-mali", "arm,mali-valhall-csf"]));
    assert_eq!(mali.matched_compatible, "rockchip,rk3588-mali");
    assert_eq!(mali.status.as_deref(), Some("okay"));
    assert_eq!(mali.regs, vec![RegBlock { addr: 0xfb00_0000, len: Some(0x0020_0000) }]);

    // Inherited interrupt-parent from root, GIC 3-cell decode, SPI INTID.
    assert_eq!(mali.interrupt_parent_phandle, Some(GIC));
    assert_eq!(mali.interrupt_parent_path.as_deref(), Some("/interrupt-controller@fe600000"));
    assert_eq!(mali.interrupt_cells, Some(3));
    assert_eq!(mali.raw_interrupts, vec![0, 150, 4, 0, 151, 4]);
    assert_eq!(mali.interrupt_names, strs(&["job", "mmu"]));
    assert_eq!(mali.interrupts.len(), 2);
    assert_eq!(mali.interrupts[0].raw, vec![0, 150, 4]);
    assert_eq!(mali.interrupts[0].parent_phandle, Some(GIC));
    assert_eq!(mali.interrupts[0].parent_path.as_deref(), Some("/interrupt-controller@fe600000"));
    assert_eq!(mali.interrupts[0].name.as_deref(), Some("job"));
    assert_eq!(
        mali.interrupts[0].decoded,
        Some(DecodedGicInterrupt { kind: GicIrqKind::Spi, number: 150, flags: 4, irq: 182 })
    );
    assert_eq!(
        mali.interrupts[1].decoded,
        Some(DecodedGicInterrupt { kind: GicIrqKind::Spi, number: 151, flags: 4, irq: 183 })
    );

    // Mixed #clock-cells 1, 0 and 2 in one clocks property.
    assert_eq!(mali.clock_names, strs(&["core", "bus", "ext", "pll"]));
    assert_eq!(mali.clocks.len(), 4);
    assert_ref(&mali.clocks[0], CRU, "/clock-controller@fd7c0000", &[100]);
    assert_ref(&mali.clocks[1], CRU, "/clock-controller@fd7c0000", &[101]);
    assert_ref(&mali.clocks[2], EXTCLK, "/extclk", &[]);
    assert_ref(&mali.clocks[3], PLL, "/pll", &[5, 6]);

    assert_eq!(mali.reset_names, strs(&["gpu"]));
    assert_ref(&mali.resets[0], CRU, "/clock-controller@fd7c0000", &[10]);
    assert_ref(&mali.power_domains[0], POWER1, "/power-controller@fd8c0000", &[1]);
    assert_eq!(mali.iommu_names, strs(&["gpu"]));
    assert_ref(&mali.iommus[0], IOMMU, "/iommu@fdab9000", &[0]);
    assert_ref(&mali.assigned_clocks[0], CRU, "/clock-controller@fd7c0000", &[200]);
    assert!(mali.has_operating_points_v2);
    assert_eq!(mali.operating_points_v2, vec![GPU_OPP]);

    // VOP2: multiple reg blocks, direct interrupt-parent, mixed power-domain cells.
    let vop2 = &inv.vop2[0];
    assert_eq!(vop2.kind, AccelKind::Vop2);
    assert_eq!(vop2.name, "vop@fdd90000");
    assert_eq!(vop2.matched_compatible, "rockchip,rk3588-vop");
    assert_eq!(
        vop2.regs,
        vec![
            RegBlock { addr: 0xfdd9_0000, len: Some(0x0001_0000) },
            RegBlock { addr: 0xfddc_0000, len: Some(0x0001_0000) },
        ]
    );
    assert_eq!(vop2.interrupt_parent_phandle, Some(GIC));
    assert_eq!(
        vop2.interrupts[0].decoded,
        Some(DecodedGicInterrupt { kind: GicIrqKind::Spi, number: 160, flags: 4, irq: 192 })
    );
    assert_eq!(vop2.clocks.len(), 2);
    assert_ref(&vop2.clocks[0], CRU, "/clock-controller@fd7c0000", &[110]);
    assert_ref(&vop2.clocks[1], CRU, "/clock-controller@fd7c0000", &[111]);
    assert_ref(&vop2.resets[0], CRU, "/clock-controller@fd7c0000", &[20]);
    assert_eq!(vop2.power_domains.len(), 2);
    assert_ref(&vop2.power_domains[0], POWER1, "/power-controller@fd8c0000", &[2]);
    assert_ref(&vop2.power_domains[1], POWER0, "/power-controller@fd8d0000", &[]);
    assert_ref(&vop2.iommus[0], IOMMU, "/iommu@fdab9000", &[1]);

    let hdmi = &inv.hdmi[0];
    assert_eq!(hdmi.kind, AccelKind::Hdmi);
    assert_eq!(hdmi.name, "hdmi@fde80000");
    assert_eq!(hdmi.matched_compatible, "rockchip,rk3588-dw-hdmi-qp");
    assert_eq!(hdmi.interrupt_names, strs(&["hpd"]));
    assert_eq!(
        hdmi.interrupts[0].decoded,
        Some(DecodedGicInterrupt { kind: GicIrqKind::Spi, number: 170, flags: 4, irq: 202 })
    );
    assert_ref(&hdmi.clocks[0], CRU, "/clock-controller@fd7c0000", &[120]);
    assert_ref(&hdmi.clocks[1], CRU, "/clock-controller@fd7c0000", &[121]);
    assert_ref(&hdmi.resets[0], CRU, "/clock-controller@fd7c0000", &[30]);
    assert_ref(&hdmi.power_domains[0], POWER1, "/power-controller@fd8c0000", &[3]);

    let dp = &inv.dp[0];
    assert_eq!(dp.kind, AccelKind::Dp);
    assert_eq!(dp.name, "dp@fde50000");
    assert_eq!(dp.matched_compatible, "rockchip,rk3588-dp");
    assert_eq!(
        dp.interrupts[0].decoded,
        Some(DecodedGicInterrupt { kind: GicIrqKind::Spi, number: 180, flags: 4, irq: 212 })
    );
    assert_ref(&dp.clocks[0], CRU, "/clock-controller@fd7c0000", &[130]);
    assert_ref(&dp.resets[0], CRU, "/clock-controller@fd7c0000", &[40]);
    assert_ref(&dp.power_domains[0], POWER1, "/power-controller@fd8c0000", &[4]);

    let bridge = &inv.lt8711[0];
    assert_eq!(bridge.kind, AccelKind::Lt8711);
    assert_eq!(bridge.name, "bridge@0");
    assert_eq!(bridge.matched_compatible, "lontium,lt8711uxd");

    let npu_names = ["npu@fdab0000", "npu@fdac0000", "npu@fdad0000"];
    let npu_bases = [0xfdab_0000u64, 0xfdac_0000, 0xfdad_0000];
    for (index, core) in inv.rknn_cores().iter().enumerate() {
        assert_eq!(core.kind, AccelKind::Rknn);
        assert_eq!(core.name, npu_names[index]);
        assert_eq!(core.path, alloc::format!("/{}", npu_names[index]));
        assert_eq!(core.matched_compatible, "rockchip,rk3588-rknn-core");
        assert_eq!(core.regs, vec![RegBlock { addr: npu_bases[index], len: Some(0x0001_0000) }]);
        assert_eq!(core.interrupt_names, strs(&["npu"]));
        assert_eq!(
            core.interrupts[0].decoded,
            Some(DecodedGicInterrupt {
                kind: GicIrqKind::Spi,
                number: 190 + index as u32,
                flags: 4,
                irq: 222 + index as u32,
            })
        );
        assert_ref(&core.clocks[0], CRU, "/clock-controller@fd7c0000", &[140 + index as u32]);
        assert_ref(&core.resets[0], CRU, "/clock-controller@fd7c0000", &[50 + index as u32]);
        assert_ref(
            &core.power_domains[0],
            POWER1,
            "/power-controller@fd8c0000",
            &[6 + index as u32],
        );
        assert_ref(&core.iommus[0], IOMMU, "/iommu@fdab9000", &[2 + index as u32]);
    }

    assert!(inv.has_mali());
    assert!(inv.has_vop2());
    assert!(inv.has_hdmi());
    assert!(inv.has_dp());
    assert!(inv.has_lt8711());
    assert!(inv.has_rknn());
    assert_eq!(inv.mali().map(|node| node.name.as_str()), Some("gpu@fb000000"));
    assert_eq!(inv.vop2().map(|node| node.name.as_str()), Some("vop@fdd90000"));
    assert_eq!(inv.hdmi().map(|node| node.name.as_str()), Some("hdmi@fde80000"));
    assert_eq!(inv.dp().map(|node| node.name.as_str()), Some("dp@fde50000"));
    assert_eq!(inv.lt8711().map(|node| node.name.as_str()), Some("bridge@0"));
    assert_eq!(inv.summary(), "mali=1 vop2=1 hdmi=1 dp=1 lt8711=1 rknn=3");
    assert_eq!(alloc::format!("{inv}"), inv.summary());
}

#[test]
fn inventory_is_pure_and_idempotent() {
    let blob = full_rk3588_dtb();
    let before = blob.clone();
    let dt = DeviceTree::new(&blob).expect("dt");
    let first = inventory(&dt);
    let second = inventory(&dt);
    assert_eq!(first, second);
    assert_eq!(blob, before);
}

#[test]
fn missing_lt8711uxd_bridge_is_reported_absent() {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.begin_node("gpu@fb000000");
    b.prop_strings("compatible", &["rockchip,rk3588-mali"]);
    b.end_node();
    b.end_node();
    let blob = b.finish();
    let dt = DeviceTree::new(&blob).expect("dt");
    let inv = inventory(&dt);
    assert!(inv.has_mali());
    assert!(!inv.has_lt8711());
    assert!(inv.lt8711.is_empty());
    assert_eq!(inv.summary(), "mali=1 vop2=0 hdmi=0 dp=0 lt8711=absent rknn=0");
}

fn rknn_dtb(compatible: &str, count: usize) -> Vec<u8> {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    for index in 0..count {
        let name = alloc::format!("npu@{:x}", 0xfdab_0000u64 + index as u64 * 0x1_0000);
        b.begin_node(&name);
        b.prop_strings("compatible", &[compatible]);
        b.prop_regs(&[(0xfdab_0000 + index as u64 * 0x1_0000, 0x0001_0000)], 2, 2);
        b.end_node();
    }
    b.end_node();
    b.finish()
}

#[test]
fn mainline_three_core_and_vendor_single_node_rknn_both_work() {
    let mainline_blob = rknn_dtb("rockchip,rk3588-rknn-core", 3);
    let dt = DeviceTree::new(&mainline_blob).expect("dt");
    let inv = inventory(&dt);
    assert_eq!(inv.rknn_cores().len(), 3);
    assert!(inv.has_rknn());
    assert!(
        inv.rknn_cores().iter().all(|core| core.matched_compatible == "rockchip,rk3588-rknn-core")
    );

    let vendor_blob = rknn_dtb("rockchip,rk3588-rknpu", 1);
    let dt = DeviceTree::new(&vendor_blob).expect("dt");
    let inv = inventory(&dt);
    assert_eq!(inv.rknn_cores().len(), 1);
    assert!(inv.has_rknn());
    assert_eq!(inv.rknn_cores()[0].matched_compatible, "rockchip,rk3588-rknpu");
    assert_eq!(inv.summary(), "mali=0 vop2=0 hdmi=0 dp=0 lt8711=absent rknn=1");
}

#[test]
fn gic_decode_handles_spi_ppi_and_unknown_types() {
    assert_eq!(
        decode_gic_interrupt(0, 150, 4),
        Some(DecodedGicInterrupt { kind: GicIrqKind::Spi, number: 150, flags: 4, irq: 182 })
    );
    assert_eq!(
        decode_gic_interrupt(1, 5, 0xA0),
        Some(DecodedGicInterrupt { kind: GicIrqKind::Ppi, number: 5, flags: 0xA0, irq: 21 })
    );
    assert_eq!(decode_gic_interrupt(2, 3, 4), None);
    assert_eq!(decode_gic_interrupt(0, u32::MAX, 4), None);

    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.begin_node("intc");
    b.prop_u32("#interrupt-cells", 3);
    b.prop_u32("phandle", GIC);
    b.end_node();
    b.begin_node("gpu");
    b.prop_strings("compatible", &["arm,mali-valhall"]);
    b.prop_u32("interrupt-parent", GIC);
    b.prop_u32s("interrupts", &[1, 7, 0xA0]);
    b.end_node();
    b.end_node();
    let blob = b.finish();
    let dt = DeviceTree::new(&blob).expect("dt");
    let inv = inventory(&dt);
    let irq = &inv.mali[0].interrupts[0];
    assert_eq!(
        irq.decoded,
        Some(DecodedGicInterrupt { kind: GicIrqKind::Ppi, number: 7, flags: 0xA0, irq: 23 })
    );
}

#[test]
fn malformed_and_truncated_properties_do_not_panic() {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.begin_node("intc");
    b.prop_u32("#interrupt-cells", 3);
    b.prop_u32("phandle", 1);
    b.end_node();
    b.begin_node("cru");
    b.prop_u32("#clock-cells", 1);
    b.prop_u32("#reset-cells", 1);
    b.prop_u32("phandle", 2);
    b.end_node();
    b.begin_node("badclk");
    b.prop_u32("#clock-cells", 9);
    b.prop_u32("phandle", 4);
    b.end_node();
    b.begin_node("bad");
    b.prop_string("compatible", "rockchip,rk3588-mali");
    b.prop_bytes("reg", &[0, 0]);
    b.prop_u32("interrupt-parent", 1);
    b.prop_u32s("interrupts", &[0, 5, 4, 0]);
    b.prop_u32s("clocks", &[0xDEAD, 7, 2, 9]);
    b.prop_u32s("resets", &[2]);
    b.prop_bytes("power-domains", &[0x00, 0x01]);
    b.prop_u32s("iommus", &[2, 5]);
    b.prop_u32s("assigned-clocks", &[4, 1]);
    b.end_node();
    b.begin_node("danglingirq");
    b.prop_string("compatible", "rockchip,rk3588-vop");
    b.prop_u32("interrupt-parent", 0xBEEF);
    b.prop_u32s("interrupts", &[0, 10, 4]);
    b.end_node();
    b.begin_node("noirqparent");
    b.prop_string("compatible", "rockchip,rk3588-dw-hdmi-qp");
    b.prop_u32s("interrupts", &[0, 11, 4]);
    b.end_node();
    b.end_node();
    let blob = b.finish();
    let dt = DeviceTree::new(&blob).expect("dt");
    let inv = inventory(&dt);

    let bad = &inv.mali[0];
    assert!(bad.regs.is_empty());
    assert_eq!(bad.raw_interrupts, vec![0, 5, 4, 0]);
    assert_eq!(bad.interrupts.len(), 1);
    assert_eq!(
        bad.interrupts[0].decoded,
        Some(DecodedGicInterrupt { kind: GicIrqKind::Spi, number: 5, flags: 4, irq: 37 })
    );
    assert_eq!(bad.clocks.len(), 1);
    assert_eq!(bad.clocks[0].phandle, 0xDEAD);
    assert!(bad.clocks[0].controller_path.is_none());
    assert!(bad.clocks[0].cells.is_empty());
    assert_eq!(bad.resets.len(), 1);
    assert_eq!(bad.resets[0].controller_path.as_deref(), Some("/cru"));
    assert!(bad.resets[0].cells.is_empty());
    assert!(bad.power_domains.is_empty());
    assert_eq!(bad.iommus.len(), 1);
    assert_eq!(bad.iommus[0].controller_path.as_deref(), Some("/cru"));
    assert!(bad.iommus[0].cells.is_empty());
    assert_eq!(bad.assigned_clocks.len(), 1);
    assert_eq!(bad.assigned_clocks[0].controller_path.as_deref(), Some("/badclk"));
    assert!(bad.assigned_clocks[0].cells.is_empty());

    let dangling = &inv.vop2[0];
    assert_eq!(dangling.interrupt_parent_phandle, Some(0xBEEF));
    assert!(dangling.interrupt_parent_path.is_none());
    assert_eq!(dangling.interrupt_cells, None);
    assert_eq!(dangling.raw_interrupts, vec![0, 10, 4]);
    assert!(dangling.interrupts.is_empty());

    let orphan = &inv.hdmi[0];
    assert_eq!(orphan.interrupt_parent_phandle, None);
    assert_eq!(orphan.interrupt_cells, None);
    assert_eq!(orphan.raw_interrupts, vec![0, 11, 4]);
    assert!(orphan.interrupts.is_empty());
}

#[test]
fn wrong_compatible_prefixes_do_not_match() {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    for (name, compatible) in [
        ("gpu", "rockchip,rk3588-mali-x"),
        ("gpu2", "arm,mali-valhall-csf-extra"),
        ("gpu3", "arm,mali-valhall-v2"),
        ("vop", "rockchip,rk3588-vop2-extra"),
        ("hdmi", "rockchip,rk3588-dw-hdmi-qpx"),
        ("dp", "rockchip,rk3588-dp-txx"),
        ("bridge", "lontium,lt8711uxd-extra"),
        ("npu", "rockchip,rk3588-rknn-corex"),
    ] {
        b.begin_node(name);
        b.prop_string("compatible", compatible);
        b.end_node();
    }
    b.end_node();
    let blob = b.finish();
    let dt = DeviceTree::new(&blob).expect("dt");
    let inv = inventory(&dt);
    assert!(inv.mali.is_empty());
    assert!(inv.vop2.is_empty());
    assert!(inv.hdmi.is_empty());
    assert!(inv.dp.is_empty());
    assert!(inv.lt8711.is_empty());
    assert!(inv.rknn_cores().is_empty());
    assert_eq!(inv.summary(), "mali=0 vop2=0 hdmi=0 dp=0 lt8711=absent rknn=0");
}

#[test]
fn every_supported_compatible_alias_matches_exactly() {
    let nodes = [
        ("g1", "rockchip,rk3588-mali", AccelKind::Mali),
        ("g2", "arm,mali-valhall-csf", AccelKind::Mali),
        ("g3", "arm,mali-valhall", AccelKind::Mali),
        ("v1", "rockchip,rk3588-vop", AccelKind::Vop2),
        ("v2", "rockchip,rk3588-vop2", AccelKind::Vop2),
        ("v3", "rockchip,rk3568-vop", AccelKind::Vop2),
        ("h1", "rockchip,rk3588-dw-hdmi-qp", AccelKind::Hdmi),
        ("h2", "rockchip,rk3588-dw-hdmi", AccelKind::Hdmi),
        ("d1", "rockchip,rk3588-dp", AccelKind::Dp),
        ("d2", "rockchip,rk3568-dp", AccelKind::Dp),
        ("d3", "rockchip,rk3588-dp-tx", AccelKind::Dp),
        ("l1", "lontium,lt8711uxd", AccelKind::Lt8711),
        ("l2", "lontium,lt8711", AccelKind::Lt8711),
        ("n1", "rockchip,rk3588-rknn-core", AccelKind::Rknn),
        ("n2", "rockchip,rk3588-rknpu", AccelKind::Rknn),
    ];
    let mut b = DtbBuilder::new();
    b.begin_node("");
    for (name, compatible, _) in nodes {
        b.begin_node(name);
        b.prop_strings("compatible", &["vendor,unrelated", compatible]);
        b.end_node();
    }
    b.end_node();
    let blob = b.finish();
    let dt = DeviceTree::new(&blob).expect("dt");
    let inv = inventory(&dt);
    assert_eq!(inv.mali.len(), 3);
    assert_eq!(inv.vop2.len(), 3);
    assert_eq!(inv.hdmi.len(), 2);
    assert_eq!(inv.dp.len(), 3);
    assert_eq!(inv.lt8711.len(), 2);
    assert_eq!(inv.rknn_cores().len(), 2);
    for (name, compatible, kind) in nodes {
        let bucket = match kind {
            AccelKind::Mali => &inv.mali,
            AccelKind::Vop2 => &inv.vop2,
            AccelKind::Hdmi => &inv.hdmi,
            AccelKind::Dp => &inv.dp,
            AccelKind::Lt8711 => &inv.lt8711,
            AccelKind::Rknn => &inv.rknn,
        };
        let node = bucket.iter().find(|node| node.name == name).expect("node");
        assert_eq!(node.kind, kind);
        assert_eq!(node.matched_compatible, compatible);
        assert_eq!(node.compatible, strs(&["vendor,unrelated", compatible]));
    }
}

#[test]
fn inventory_counts_are_bounded() {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.begin_node("intc");
    b.prop_u32("#interrupt-cells", 3);
    b.prop_u32("phandle", 1);
    b.end_node();
    b.begin_node("cru");
    b.prop_u32("#clock-cells", 1);
    b.prop_u32("phandle", 2);
    b.end_node();
    for index in 0..MAX_NODES_PER_KIND + 4 {
        let name = alloc::format!("gpu@{index}");
        b.begin_node(&name);
        b.prop_string("compatible", "rockchip,rk3588-mali");
        if index == 0 {
            let regs: Vec<(u64, u64)> =
                (0..MAX_REG_BLOCKS + 4).map(|i| (0xfb00_0000 + i as u64 * 0x1000, 0x1000)).collect();
            b.prop_regs(&regs, 2, 2);
            let mut clocks = Vec::new();
            for i in 0..(MAX_RESOURCE_REFS as u32 + 5) {
                clocks.push(2);
                clocks.push(i);
            }
            b.prop_u32s("clocks", &clocks);
            let mut interrupts = Vec::new();
            for i in 0..(MAX_RAW_INTERRUPT_CELLS as u32 + 6) {
                interrupts.push(i);
            }
            b.prop_u32s("interrupts", &interrupts);
        }
        b.end_node();
    }
    b.end_node();
    let blob = b.finish();
    let dt = DeviceTree::new(&blob).expect("dt");
    let inv = inventory(&dt);
    assert_eq!(inv.mali.len(), MAX_NODES_PER_KIND);
    let first = &inv.mali[0];
    assert_eq!(first.regs.len(), MAX_REG_BLOCKS);
    assert_eq!(first.clocks.len(), MAX_RESOURCE_REFS);
    assert_eq!(first.raw_interrupts.len(), MAX_RAW_INTERRUPT_CELLS);
    // The node has no interrupt-parent, so the raw cells stay un-chunked.
    assert!(first.interrupts.is_empty());
}


#[test]
fn gic_four_cell_vendor_spec_decodes() {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.begin_node("intc");
    b.prop_u32("#interrupt-cells", 4);
    b.prop_u32("phandle", GIC);
    b.end_node();
    b.begin_node("gpu");
    b.prop_strings("compatible", &["arm,mali-valhall"]);
    b.prop_u32("interrupt-parent", GIC);
    b.prop_u32s("interrupts", &[0, 0x9c, 4, 0]);
    b.end_node();
    b.end_node();
    let blob = b.finish();
    let dt = DeviceTree::new(&blob).expect("dt");
    let inv = inventory(&dt);
    let irq = &inv.mali[0].interrupts[0];
    assert_eq!(
        irq.decoded,
        Some(DecodedGicInterrupt { kind: GicIrqKind::Spi, number: 0x9c, flags: 4, irq: 188 })
    );
}
