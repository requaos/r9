//! Pure FDT inventory for the RK3588S GPU, display and NPU complex.
//!
//! This module only parses the device tree: it never maps MMIO and never
//! touches clocks, resets or power domains.  Later phases consume the resolved
//! node/controller/IRQ map without re-deriving phandle strides.

#![forbid(unsafe_code)]

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use port::fdt::{DeviceTree, Node, RegBlock};

pub const MAX_NODES_PER_KIND: usize = 8;
pub const MAX_REG_BLOCKS: usize = 8;
pub const MAX_INTERRUPTS: usize = 16;
pub const MAX_RAW_INTERRUPT_CELLS: usize = 64;
pub const MAX_IRQ_CELLS: usize = 8;
pub const MAX_RESOURCE_REFS: usize = 32;
pub const MAX_REF_WORDS: usize = 128;
pub const MAX_SPECIFIER_CELLS: u32 = 4;
pub const MAX_STRING_ENTRIES: usize = 32;

pub const MALI_COMPATIBLES: &[&str] =
    &["rockchip,rk3588-mali", "arm,mali-valhall-csf", "arm,mali-valhall"];
pub const VOP2_COMPATIBLES: &[&str] =
    &["rockchip,rk3588-vop", "rockchip,rk3588-vop2", "rockchip,rk3568-vop"];
pub const HDMI_COMPATIBLES: &[&str] =
    &["rockchip,rk3588-dw-hdmi-qp", "rockchip,rk3588-dw-hdmi"];
pub const DP_COMPATIBLES: &[&str] =
    &["rockchip,rk3588-dp", "rockchip,rk3568-dp", "rockchip,rk3588-dp-tx"];
pub const LT8711_COMPATIBLES: &[&str] = &["lontium,lt8711uxd", "lontium,lt8711"];
pub const RKNN_COMPATIBLES: &[&str] = &["rockchip,rk3588-rknn-core", "rockchip,rk3588-rknpu"];

const KIND_TABLE: &[(AccelKind, &[&str])] = &[
    (AccelKind::Mali, MALI_COMPATIBLES),
    (AccelKind::Vop2, VOP2_COMPATIBLES),
    (AccelKind::Hdmi, HDMI_COMPATIBLES),
    (AccelKind::Dp, DP_COMPATIBLES),
    (AccelKind::Lt8711, LT8711_COMPATIBLES),
    (AccelKind::Rknn, RKNN_COMPATIBLES),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccelKind {
    Mali,
    Vop2,
    Hdmi,
    Dp,
    Lt8711,
    Rknn,
}

impl AccelKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mali => "mali",
            Self::Vop2 => "vop2",
            Self::Hdmi => "hdmi",
            Self::Dp => "dp",
            Self::Lt8711 => "lt8711",
            Self::Rknn => "rknn",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GicIrqKind {
    Spi,
    Ppi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodedGicInterrupt {
    pub kind: GicIrqKind,
    pub number: u32,
    pub flags: u32,
    pub irq: u32,
}

/// Decode the common 3-cell GIC interrupt format (type, number, flags).
pub fn decode_gic_interrupt(
    type_cell: u32,
    number: u32,
    flags: u32,
) -> Option<DecodedGicInterrupt> {
    let (kind, base): (GicIrqKind, u32) = match type_cell {
        0 => (GicIrqKind::Spi, 32u32),
        1 => (GicIrqKind::Ppi, 16u32),
        _ => return None,
    };
    Some(DecodedGicInterrupt { kind, number, flags, irq: base.checked_add(number)? })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhandleRef {
    pub phandle: u32,
    pub controller_path: Option<String>,
    pub cells: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterruptSpec {
    pub raw: Vec<u32>,
    pub parent_phandle: Option<u32>,
    pub parent_path: Option<String>,
    pub name: Option<String>,
    pub decoded: Option<DecodedGicInterrupt>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AccelNode {
    pub kind: AccelKind,
    pub name: String,
    pub path: String,
    pub compatible: Vec<String>,
    pub matched_compatible: String,
    pub status: Option<String>,
    pub regs: Vec<RegBlock>,
    pub interrupt_parent_phandle: Option<u32>,
    pub interrupt_parent_path: Option<String>,
    pub interrupt_cells: Option<u8>,
    pub raw_interrupts: Vec<u32>,
    pub interrupts: Vec<InterruptSpec>,
    pub interrupt_names: Vec<String>,
    pub clocks: Vec<PhandleRef>,
    pub clock_names: Vec<String>,
    pub resets: Vec<PhandleRef>,
    pub reset_names: Vec<String>,
    pub power_domains: Vec<PhandleRef>,
    pub power_domain_names: Vec<String>,
    pub iommus: Vec<PhandleRef>,
    pub iommu_names: Vec<String>,
    pub assigned_clocks: Vec<PhandleRef>,
    pub assigned_clock_parents: Vec<PhandleRef>,
    pub assigned_clock_rates: Vec<u32>,
    pub has_operating_points_v2: bool,
    pub operating_points_v2: Vec<u32>,
}

impl AccelNode {
    pub fn is_disabled(&self) -> bool {
        self.status.as_deref().is_some_and(|status| status.eq_ignore_ascii_case("disabled"))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AcceleratorInventory {
    pub mali: Vec<AccelNode>,
    pub vop2: Vec<AccelNode>,
    pub hdmi: Vec<AccelNode>,
    pub dp: Vec<AccelNode>,
    pub lt8711: Vec<AccelNode>,
    pub rknn: Vec<AccelNode>,
}

impl AcceleratorInventory {
    pub fn has_mali(&self) -> bool {
        !self.mali.is_empty()
    }

    pub fn has_vop2(&self) -> bool {
        !self.vop2.is_empty()
    }

    pub fn has_hdmi(&self) -> bool {
        !self.hdmi.is_empty()
    }

    pub fn has_dp(&self) -> bool {
        !self.dp.is_empty()
    }

    pub fn has_lt8711(&self) -> bool {
        !self.lt8711.is_empty()
    }

    pub fn has_rknn(&self) -> bool {
        !self.rknn.is_empty()
    }

    pub fn mali(&self) -> Option<&AccelNode> {
        self.mali.first()
    }

    pub fn vop2(&self) -> Option<&AccelNode> {
        self.vop2.first()
    }

    pub fn hdmi(&self) -> Option<&AccelNode> {
        self.hdmi.first()
    }

    pub fn dp(&self) -> Option<&AccelNode> {
        self.dp.first()
    }

    pub fn lt8711(&self) -> Option<&AccelNode> {
        self.lt8711.first()
    }

    pub fn rknn_cores(&self) -> &[AccelNode] {
        &self.rknn
    }

    pub fn summary(&self) -> String {
        let lt8711 = if self.lt8711.is_empty() {
            String::from("absent")
        } else {
            alloc::format!("{}", self.lt8711.len())
        };
        alloc::format!(
            "mali={} vop2={} hdmi={} dp={} lt8711={} rknn={}",
            self.mali.len(),
            self.vop2.len(),
            self.hdmi.len(),
            self.dp.len(),
            lt8711,
            self.rknn.len()
        )
    }
}

impl fmt::Display for AcceleratorInventory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.summary())
    }
}

pub fn inventory(dt: &DeviceTree<'_>) -> AcceleratorInventory {
    let mut inventory = AcceleratorInventory::default();
    // One pass over the FDT builds the node, phandle, path and parent
    // indexes.  The board's DTB lives in uncached memory; resolving each
    // phandle or parent by rescanning the whole tree (as `find_phandle` /
    // `parent` do) took long enough to trip the boot watchdog.
    let mut nodes: Vec<Node> = Vec::new();
    let mut phandles: BTreeMap<u32, Node> = BTreeMap::new();
    let mut paths: BTreeMap<usize, String> = BTreeMap::new();
    let mut parents: BTreeMap<usize, Node> = BTreeMap::new();
    let mut stack: Vec<Node> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for node in dt.nodes() {
        let depth = node.depth();
        while stack.len() > depth {
            stack.pop();
            names.pop();
        }
        if let Some(parent) = stack.last().copied() {
            parents.insert(node.start(), parent);
        }
        let name = dt.node_name(&node).unwrap_or("");
        if depth == 0 {
            paths.insert(node.start(), String::from("/"));
            stack.push(node);
            names.push(String::new());
        } else {
            let mut path = String::new();
            for part in names.iter().skip(1) {
                path.push('/');
                path.push_str(part);
            }
            path.push('/');
            path.push_str(name);
            paths.insert(node.start(), path);
            stack.push(node);
            names.push(String::from(name));
        }
        if let Some(phandle) = dt
            .property(&node, "phandle")
            .and_then(|p| dt.property_value_as_u32(&p))
        {
            phandles.insert(phandle, node);
        }
        nodes.push(node);
    }
    for node in nodes {
        let Some((kind, matched_compatible)) = classify_node(dt, &node) else {
            continue;
        };
        let bucket = match kind {
            AccelKind::Mali => &mut inventory.mali,
            AccelKind::Vop2 => &mut inventory.vop2,
            AccelKind::Hdmi => &mut inventory.hdmi,
            AccelKind::Dp => &mut inventory.dp,
            AccelKind::Lt8711 => &mut inventory.lt8711,
            AccelKind::Rknn => &mut inventory.rknn,
        };
        if bucket.len() >= MAX_NODES_PER_KIND {
            continue;
        }
        bucket.push(parse_node(
            dt,
            node,
            kind,
            matched_compatible,
            &phandles,
            &paths,
            &parents,
        ));
    }
    inventory
}

fn classify_node(dt: &DeviceTree<'_>, node: &Node) -> Option<(AccelKind, String)> {
    let prop = dt.property(node, "compatible")?;
    let bytes = dt.property_value_bytes(&prop)?;
    for entry in bytes.split(|byte| *byte == 0) {
        if entry.is_empty() {
            continue;
        }
        for &(kind, candidates) in KIND_TABLE {
            for candidate in candidates {
                if entry == candidate.as_bytes() {
                    return Some((kind, String::from(*candidate)));
                }
            }
        }
    }
    None
}

fn parse_node(
    dt: &DeviceTree<'_>,
    node: Node,
    kind: AccelKind,
    matched_compatible: String,
    phandles: &BTreeMap<u32, Node>,
    paths: &BTreeMap<usize, String>,
    parents: &BTreeMap<usize, Node>,
) -> AccelNode {
    let name = String::from(dt.node_name(&node).unwrap_or(""));
    let path = paths.get(&node.start()).cloned().unwrap_or_default();
    let compatible = parse_string_list(dt, &node, "compatible", MAX_STRING_ENTRIES);
    let status = parse_string_list(dt, &node, "status", 1).into_iter().next();
    let regs = parse_regs(dt, &node, parents);

    let interrupt_parent_phandle = resolve_interrupt_parent(dt, &node, parents);
    let parent_node = interrupt_parent_phandle.and_then(|phandle| phandles.get(&phandle).copied());
    let interrupt_parent_path =
        parent_node.as_ref().and_then(|parent| paths.get(&parent.start()).cloned());
    let interrupt_cells = parent_node
        .as_ref()
        .and_then(|parent| dt.node_interrupt_cells(parent))
        .and_then(|cells| u8::try_from(cells).ok());
    let interrupt_names = parse_string_list(dt, &node, "interrupt-names", MAX_STRING_ENTRIES);
    let raw_interrupts = property_u32_list(dt, &node, "interrupts", MAX_RAW_INTERRUPT_CELLS);
    let mut interrupts = Vec::new();
    if let Some(cells) = interrupt_cells {
        let stride = cells as usize;
        if (1..=MAX_IRQ_CELLS).contains(&stride) {
            for (index, chunk) in
                raw_interrupts.chunks(stride).take(MAX_INTERRUPTS).enumerate()
            {
                if chunk.len() != stride {
                    break;
                }
                // RK3588 vendor DTBs describe the GIC with four cells
                // (`type number flags extra`); mainline uses three.  The
                // first three carry the GIC interrupt spec in both shapes.
                let decoded = if stride == 3 || stride == 4 {
                    decode_gic_interrupt(chunk[0], chunk[1], chunk[2])
                } else {
                    None
                };
                interrupts.push(InterruptSpec {
                    raw: chunk.to_vec(),
                    parent_phandle: interrupt_parent_phandle,
                    parent_path: interrupt_parent_path.clone(),
                    name: interrupt_names.get(index).cloned(),
                    decoded,
                });
            }
        }
    }

    let clocks =
        parse_phandle_refs(dt, &node, "clocks", "#clock-cells", MAX_RESOURCE_REFS, phandles, paths);
    let clock_names = parse_string_list(dt, &node, "clock-names", MAX_STRING_ENTRIES);
    let resets =
        parse_phandle_refs(dt, &node, "resets", "#reset-cells", MAX_RESOURCE_REFS, phandles, paths);
    let reset_names = parse_string_list(dt, &node, "reset-names", MAX_STRING_ENTRIES);
    let power_domains = parse_phandle_refs(
        dt,
        &node,
        "power-domains",
        "#power-domain-cells",
        MAX_RESOURCE_REFS,
        phandles,
        paths,
    );
    let power_domain_names =
        parse_string_list(dt, &node, "power-domain-names", MAX_STRING_ENTRIES);
    let iommus =
        parse_phandle_refs(dt, &node, "iommus", "#iommu-cells", MAX_RESOURCE_REFS, phandles, paths);
    let iommu_names = parse_string_list(dt, &node, "iommu-names", MAX_STRING_ENTRIES);
    let assigned_clocks = parse_phandle_refs(
        dt,
        &node,
        "assigned-clocks",
        "#clock-cells",
        MAX_RESOURCE_REFS,
        phandles,
        paths,
    );
    let assigned_clock_parents = parse_phandle_refs(
        dt,
        &node,
        "assigned-clock-parents",
        "#clock-cells",
        MAX_RESOURCE_REFS,
        phandles,
        paths,
    );
    let assigned_clock_rates =
        property_u32_list(dt, &node, "assigned-clock-rates", MAX_RESOURCE_REFS);
    let has_operating_points_v2 = dt.property(&node, "operating-points-v2").is_some();
    let operating_points_v2 =
        property_u32_list(dt, &node, "operating-points-v2", MAX_RESOURCE_REFS);

    AccelNode {
        kind,
        name,
        path,
        compatible,
        matched_compatible,
        status,
        regs,
        interrupt_parent_phandle,
        interrupt_parent_path,
        interrupt_cells,
        raw_interrupts,
        interrupts,
        interrupt_names,
        clocks,
        clock_names,
        resets,
        reset_names,
        power_domains,
        power_domain_names,
        iommus,
        iommu_names,
        assigned_clocks,
        assigned_clock_parents,
        assigned_clock_rates,
        has_operating_points_v2,
        operating_points_v2,
    }
}

fn parse_regs(
    dt: &DeviceTree<'_>,
    node: &Node,
    parents: &BTreeMap<usize, Node>,
) -> Vec<RegBlock> {
    let parent = parents.get(&node.start()).copied();
    let (address_cells, size_cells) = dt.node_address_size_cells(parent);
    if address_cells == 0 || address_cells > 2 || size_cells > 2 {
        return Vec::new();
    }
    let Some(prop) = dt.property(node, "reg") else {
        return Vec::new();
    };
    let Some(value) = dt.property_value_bytes(&prop) else {
        return Vec::new();
    };
    let address_size = address_cells * 4;
    let len_size = size_cells * 4;
    let stride = address_size + len_size;
    let mut regs = Vec::new();
    let mut offset = 0usize;
    while regs.len() < MAX_REG_BLOCKS && offset + stride <= value.len() {
        let Some(addr) = be_cells(&value[offset..offset + address_size]) else {
            break;
        };
        let len = if size_cells > 0 {
            be_cells(&value[offset + address_size..offset + stride])
        } else {
            None
        };
        regs.push(RegBlock { addr, len });
        offset += stride;
    }
    regs
}

fn be_cells(bytes: &[u8]) -> Option<u64> {
    match bytes.len() {
        4 => Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64),
        8 => Some(u64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ])),
        _ => None,
    }
}

fn resolve_interrupt_parent(
    dt: &DeviceTree<'_>,
    node: &Node,
    parents: &BTreeMap<usize, Node>,
) -> Option<u32> {
    let mut current = Some(*node);
    let mut steps = 0usize;
    while let Some(candidate) = current {
        if steps >= 64 {
            break;
        }
        steps += 1;
        if let Some(phandle) = property_u32(dt, &candidate, "interrupt-parent") {
            return Some(phandle);
        }
        current = parents.get(&candidate.start()).copied();
    }
    None
}

fn parse_phandle_refs(
    dt: &DeviceTree<'_>,
    node: &Node,
    prop_name: &str,
    cells_prop_name: &str,
    max_refs: usize,
    phandles: &BTreeMap<u32, Node>,
    paths: &BTreeMap<usize, String>,
) -> Vec<PhandleRef> {
    let words = property_cells(dt, node, prop_name, MAX_REF_WORDS);
    let mut refs = Vec::new();
    let mut index = 0usize;
    while index < words.len() && refs.len() < max_refs {
        let phandle = words[index];
        index += 1;
        let Some(provider) = phandles.get(&phandle).copied() else {
            refs.push(PhandleRef { phandle, controller_path: None, cells: Vec::new() });
            break;
        };
        let controller_path = paths.get(&provider.start()).cloned();
        let Some(spec_cells) = property_u32(dt, &provider, cells_prop_name) else {
            refs.push(PhandleRef { phandle, controller_path, cells: Vec::new() });
            break;
        };
        if spec_cells > MAX_SPECIFIER_CELLS {
            refs.push(PhandleRef { phandle, controller_path, cells: Vec::new() });
            break;
        }
        let count = spec_cells as usize;
        let Some(end) = index.checked_add(count) else {
            refs.push(PhandleRef { phandle, controller_path, cells: Vec::new() });
            break;
        };
        if end > words.len() {
            refs.push(PhandleRef { phandle, controller_path, cells: Vec::new() });
            break;
        }
        let cells = words[index..end].to_vec();
        index = end;
        refs.push(PhandleRef { phandle, controller_path, cells });
    }
    refs
}

fn property_u32(dt: &DeviceTree<'_>, node: &Node, name: &str) -> Option<u32> {
    let prop = dt.property(node, name)?;
    let bytes = dt.property_value_bytes(&prop)?;
    let word = bytes.get(..4)?;
    Some(u32::from_be_bytes([word[0], word[1], word[2], word[3]]))
}

fn property_cells(
    dt: &DeviceTree<'_>,
    node: &Node,
    name: &str,
    max: usize,
) -> Vec<u32> {
    let Some(prop) = dt.property(node, name) else {
        return Vec::new();
    };
    let Some(bytes) = dt.property_value_bytes(&prop) else {
        return Vec::new();
    };
    bytes
        .chunks_exact(4)
        .take(max)
        .map(|chunk| u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect()
}

fn property_u32_list(
    dt: &DeviceTree<'_>,
    node: &Node,
    name: &str,
    max: usize,
) -> Vec<u32> {
    property_cells(dt, node, name, max)
}

fn parse_string_list(
    dt: &DeviceTree<'_>,
    node: &Node,
    name: &str,
    max: usize,
) -> Vec<String> {
    let Some(prop) = dt.property(node, name) else {
        return Vec::new();
    };
    let Some(bytes) = dt.property_value_bytes(&prop) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in bytes.split(|byte| *byte == 0) {
        if out.len() >= max {
            break;
        }
        if entry.is_empty() {
            continue;
        }
        if let Ok(text) = core::str::from_utf8(entry) {
            out.push(String::from(text));
        }
    }
    out
}
