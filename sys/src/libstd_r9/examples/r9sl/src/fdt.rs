//! Flattened device tree (DTB) builder and a small validating reader.
//!
//! [`DtbBuilder`] emits version 17 blobs: a header, an empty memory
//! reservation map, the structure block and the strings block, all in
//! big-endian wire order.  [`Fdt`] walks a blob back so loader tests can
//! assert the `/memory`, `/chosen` and VirtIO-MMIO nodes a guest sees.

use std::collections::BTreeMap;
use std::fmt;

const FDT_MAGIC: u32 = 0xd00d_feed;
const FDT_BEGIN_NODE: u32 = 1;
const FDT_END_NODE: u32 = 2;
const FDT_PROP: u32 = 3;
const FDT_NOP: u32 = 4;
const FDT_END: u32 = 9;
const HEADER_LEN: usize = 40;

/// Every malformed blob is refused with one of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FdtError {
    TooShort,
    BadMagic,
    BadVersion(u32),
    BadTotalSize { total: u32, len: usize },
    BadOffset { offset: u32, size: u32 },
    BadStructure,
    BadString,
    Unbalanced,
}

impl fmt::Display for FdtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FdtError::TooShort => f.write_str("device tree is shorter than its header"),
            FdtError::BadMagic => f.write_str("device tree magic is not d00dfeed"),
            FdtError::BadVersion(v) => write!(f, "unsupported device tree version {v}"),
            FdtError::BadTotalSize { total, len } => {
                write!(f, "device tree total size {total} exceeds {len} bytes")
            }
            FdtError::BadOffset { offset, size } => {
                write!(f, "device tree block {offset:#x}+{size:#x} is outside the blob")
            }
            FdtError::BadStructure => f.write_str("malformed device tree structure block"),
            FdtError::BadString => f.write_str("malformed device tree strings block"),
            FdtError::Unbalanced => f.write_str("unbalanced device tree nodes"),
        }
    }
}

impl std::error::Error for FdtError {}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    bytes.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn push_be_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn pad_to(out: &mut Vec<u8>, align: usize) {
    while !out.len().is_multiple_of(align) {
        out.push(0);
    }
}

/// A version-17 flattened device tree builder.
#[derive(Clone, Debug, Default)]
pub struct DtbBuilder {
    structure: Vec<u8>,
    strings: Vec<u8>,
    string_offsets: BTreeMap<Vec<u8>, u32>,
    reservations: Vec<(u64, u64)>,
    depth: usize,
}

impl DtbBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reserve a guest physical range (a memory reservation entry).
    pub fn reserve(&mut self, addr: u64, size: u64) {
        self.reservations.push((addr, size));
    }

    pub fn begin_node(&mut self, name: &str) {
        push_be_u32(&mut self.structure, FDT_BEGIN_NODE);
        self.structure.extend_from_slice(name.as_bytes());
        self.structure.push(0);
        pad_to(&mut self.structure, 4);
        self.depth += 1;
    }

    pub fn end_node(&mut self) {
        push_be_u32(&mut self.structure, FDT_END_NODE);
        self.depth = self.depth.saturating_sub(1);
    }

    fn name_offset(&mut self, name: &str) -> u32 {
        if let Some(offset) = self.string_offsets.get(name.as_bytes()) {
            return *offset;
        }
        let offset = self.strings.len() as u32;
        self.strings.extend_from_slice(name.as_bytes());
        self.strings.push(0);
        self.string_offsets.insert(name.as_bytes().to_vec(), offset);
        offset
    }

    pub fn property(&mut self, name: &str, value: &[u8]) {
        let nameoff = self.name_offset(name);
        push_be_u32(&mut self.structure, FDT_PROP);
        push_be_u32(&mut self.structure, value.len() as u32);
        push_be_u32(&mut self.structure, nameoff);
        self.structure.extend_from_slice(value);
        pad_to(&mut self.structure, 4);
    }

    pub fn prop_u32(&mut self, name: &str, value: u32) {
        self.property(name, &value.to_be_bytes());
    }

    pub fn prop_u64(&mut self, name: &str, value: u64) {
        self.property(name, &value.to_be_bytes());
    }

    pub fn prop_u32_list(&mut self, name: &str, values: &[u32]) {
        let mut bytes = Vec::with_capacity(values.len() * 4);
        for value in values {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        self.property(name, &bytes);
    }

    pub fn prop_u64_list(&mut self, name: &str, values: &[u64]) {
        let mut bytes = Vec::with_capacity(values.len() * 8);
        for value in values {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        self.property(name, &bytes);
    }

    pub fn prop_string(&mut self, name: &str, value: &str) {
        let mut bytes = Vec::with_capacity(value.len() + 1);
        bytes.extend_from_slice(value.as_bytes());
        bytes.push(0);
        self.property(name, &bytes);
    }

    pub fn prop_string_list(&mut self, name: &str, values: &[&str]) {
        let mut bytes = Vec::new();
        for value in values {
            bytes.extend_from_slice(value.as_bytes());
            bytes.push(0);
        }
        self.property(name, &bytes);
    }

    /// Finish the blob.  A tree with open nodes is refused.
    pub fn finish(&self) -> Result<Vec<u8>, FdtError> {
        if self.depth != 0 {
            return Err(FdtError::Unbalanced);
        }
        let mut structure = self.structure.clone();
        push_be_u32(&mut structure, FDT_END);

        let mut rsv = Vec::with_capacity((self.reservations.len() + 1) * 16);
        for &(addr, size) in &self.reservations {
            rsv.extend_from_slice(&addr.to_be_bytes());
            rsv.extend_from_slice(&size.to_be_bytes());
        }
        rsv.extend_from_slice(&[0u8; 16]);

        let off_rsv = HEADER_LEN;
        let off_struct = off_rsv + rsv.len();
        let off_strings = off_struct + structure.len();
        let total = off_strings + self.strings.len();
        let total = total.div_ceil(8) * 8;

        let mut out = vec![0u8; total];
        out[0..4].copy_from_slice(&FDT_MAGIC.to_be_bytes());
        out[4..8].copy_from_slice(&(total as u32).to_be_bytes());
        out[8..12].copy_from_slice(&(off_struct as u32).to_be_bytes());
        out[12..16].copy_from_slice(&(off_strings as u32).to_be_bytes());
        out[16..20].copy_from_slice(&(off_rsv as u32).to_be_bytes());
        out[20..24].copy_from_slice(&17u32.to_be_bytes());
        out[24..28].copy_from_slice(&16u32.to_be_bytes());
        out[28..32].copy_from_slice(&0u32.to_be_bytes());
        out[32..36].copy_from_slice(&(self.strings.len() as u32).to_be_bytes());
        out[36..40].copy_from_slice(&(structure.len() as u32).to_be_bytes());
        out[off_rsv..off_rsv + rsv.len()].copy_from_slice(&rsv);
        out[off_struct..off_struct + structure.len()].copy_from_slice(&structure);
        out[off_strings..off_strings + self.strings.len()].copy_from_slice(&self.strings);
        Ok(out)
    }
}

/// One node as the reader found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FdtNode<'a> {
    pub path: String,
    pub properties: Vec<(&'a str, &'a [u8])>,
}

impl<'a> FdtNode<'a> {
    pub fn property(&self, name: &str) -> Option<&'a [u8]> {
        self.properties.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
    }
}

/// A read-only, validating view of a flattened device tree.
pub struct Fdt<'a> {
    bytes: &'a [u8],
    struct_off: usize,
    struct_size: usize,
    strings_off: usize,
    strings_size: usize,
}

impl<'a> Fdt<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, FdtError> {
        if bytes.len() < HEADER_LEN {
            return Err(FdtError::TooShort);
        }
        if be_u32(bytes, 0) != Some(FDT_MAGIC) {
            return Err(FdtError::BadMagic);
        }
        let total = be_u32(bytes, 4).ok_or(FdtError::TooShort)? as usize;
        if total > bytes.len() {
            return Err(FdtError::BadTotalSize { total: total as u32, len: bytes.len() });
        }
        let version = be_u32(bytes, 20).ok_or(FdtError::TooShort)?;
        if !(16..=17).contains(&version) {
            return Err(FdtError::BadVersion(version));
        }
        let struct_off = be_u32(bytes, 8).ok_or(FdtError::TooShort)? as usize;
        let strings_off = be_u32(bytes, 12).ok_or(FdtError::TooShort)? as usize;
        let struct_size = be_u32(bytes, 36).ok_or(FdtError::TooShort)? as usize;
        let strings_size = be_u32(bytes, 32).ok_or(FdtError::TooShort)? as usize;
        if struct_off.checked_add(struct_size).is_none_or(|end| end > total) {
            return Err(FdtError::BadOffset {
                offset: struct_off as u32,
                size: struct_size as u32,
            });
        }
        if strings_off.checked_add(strings_size).is_none_or(|end| end > total) {
            return Err(FdtError::BadOffset {
                offset: strings_off as u32,
                size: strings_size as u32,
            });
        }
        let fdt = Self { bytes, struct_off, struct_size, strings_off, strings_size };
        fdt.nodes()?;
        Ok(fdt)
    }

    pub fn total_size(&self) -> usize {
        be_u32(self.bytes, 4).unwrap_or(0) as usize
    }

    /// Walk the structure block into a flat node list.
    pub fn nodes(&self) -> Result<Vec<FdtNode<'a>>, FdtError> {
        let end = self.struct_off + self.struct_size;
        let mut pos = self.struct_off;
        let mut stack: Vec<String> = Vec::new();
        let mut nodes: Vec<FdtNode<'a>> = Vec::new();
        loop {
            let tag = be_u32(self.bytes, pos).ok_or(FdtError::BadStructure)?;
            pos += 4;
            match tag {
                FDT_BEGIN_NODE => {
                    let start = pos;
                    while *self.bytes.get(pos).ok_or(FdtError::BadStructure)? != 0 {
                        pos += 1;
                        if pos >= end {
                            return Err(FdtError::BadStructure);
                        }
                    }
                    let name = std::str::from_utf8(&self.bytes[start..pos])
                        .map_err(|_| FdtError::BadStructure)?;
                    pos += 1;
                    while !pos.is_multiple_of(4) {
                        pos += 1;
                    }
                    let path = match stack.last().map(String::as_str) {
                        None => "/".to_string(),
                        Some("/") => format!("/{name}"),
                        Some(parent) => format!("{parent}/{name}"),
                    };
                    stack.push(path.clone());
                    nodes.push(FdtNode { path, properties: Vec::new() });
                }
                FDT_END_NODE => {
                    stack.pop().ok_or(FdtError::Unbalanced)?;
                }
                FDT_PROP => {
                    let len = be_u32(self.bytes, pos).ok_or(FdtError::BadStructure)? as usize;
                    let nameoff =
                        be_u32(self.bytes, pos + 4).ok_or(FdtError::BadStructure)? as usize;
                    pos += 8;
                    let value = self.bytes.get(pos..pos + len).ok_or(FdtError::BadStructure)?;
                    pos += len;
                    while !pos.is_multiple_of(4) {
                        pos += 1;
                    }
                    if nameoff >= self.strings_size {
                        return Err(FdtError::BadString);
                    }
                    let name_start = self.strings_off + nameoff;
                    let rest = self
                        .bytes
                        .get(name_start..self.strings_off + self.strings_size)
                        .ok_or(FdtError::BadString)?;
                    let nul = rest.iter().position(|b| *b == 0).ok_or(FdtError::BadString)?;
                    let name =
                        std::str::from_utf8(&rest[..nul]).map_err(|_| FdtError::BadString)?;
                    nodes.last_mut().ok_or(FdtError::Unbalanced)?.properties.push((name, value));
                }
                FDT_NOP => {}
                FDT_END => break,
                _ => return Err(FdtError::BadStructure),
            }
        }
        if !stack.is_empty() {
            return Err(FdtError::Unbalanced);
        }
        Ok(nodes)
    }

    /// The node at `path`, or `None`.
    pub fn node(&self, path: &str) -> Option<FdtNode<'a>> {
        self.nodes().ok()?.into_iter().find(|n| n.path == path)
    }

    pub fn has_node(&self, path: &str) -> bool {
        self.node(path).is_some()
    }

    /// A property of the node at `path`, or `None`.
    pub fn property(&self, path: &str, name: &str) -> Option<&'a [u8]> {
        self.node(path)?.property(name)
    }

    pub fn node_paths(&self) -> Vec<String> {
        self.nodes().map(|n| n.into_iter().map(|n| n.path).collect()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_and_reader_round_trip() {
        let mut dtb = DtbBuilder::new();
        dtb.begin_node("");
        dtb.prop_string("compatible", "linux,dummy-virt");
        dtb.prop_u32("#address-cells", 2);
        dtb.begin_node("chosen");
        dtb.prop_string("bootargs", "console=hvc0");
        dtb.end_node();
        dtb.end_node();
        let bytes = dtb.finish().unwrap();
        let fdt = Fdt::parse(&bytes).unwrap();
        assert_eq!(fdt.property("/chosen", "bootargs"), Some(&b"console=hvc0\0"[..]));
        assert!(fdt.has_node("/"));
        assert!(!fdt.has_node("/nope"));
    }

    #[test]
    fn unterminated_nodes_are_refused() {
        let mut dtb = DtbBuilder::new();
        dtb.begin_node("");
        assert_eq!(dtb.finish(), Err(FdtError::Unbalanced));
    }
}
