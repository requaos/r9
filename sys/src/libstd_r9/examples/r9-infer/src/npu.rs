//! Safe userland transport for the compute-only NPU namespace.
//!
//! The transport speaks the text protocol on `clone`, `ctl`, `info`, `model`,
//! `tensor`, `submit`, `fence` and `stats` only.  `NpuFs` is the file
//! operation seam for host tests, `FsNpuTransport` adapts it to
//! `NpuTransport`, and on r9 `StdNpuFs` opens `/dev/gpu/npu` or `#G/npu`
//! when available.  Model descriptors are small bounded compute records.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::gguf::TensorKind;

/// Largest model a context may create.
pub const MAX_NPU_MODEL_BYTES: u64 = 64 * 1024 * 1024;
/// Largest tensor a context may allocate.
pub const MAX_NPU_TENSOR_BYTES: u64 = 64 * 1024 * 1024;
/// Total tensor bytes one context may own.
pub const MAX_NPU_TENSOR_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
/// Largest payload in one `model load` request line.
pub const MAX_NPU_MODEL_LOAD_BYTES: usize = 64 * 1024;
/// Largest payload in one `tensor write` or `tensor read` request.
pub const MAX_NPU_TENSOR_LOAD_BYTES: usize = 64 * 1024;
/// Largest tensor list one submit request may name.
pub const MAX_NPU_SUBMIT_TENSORS: usize = 32;
/// Tenants per context allowed by the protocol.
pub const MAX_NPU_TENSORS_PER_CTX: usize = 128;
/// Models per context allowed by the protocol.
pub const MAX_NPU_MODELS_PER_CTX: usize = 32;
/// Read buffer bound for one node read.
pub const MAX_NPU_REPLY_BYTES: usize = 2 * MAX_NPU_TENSOR_LOAD_BYTES + 64;
/// Info node read bound.
pub const NPU_INFO_MAX: usize = 256;
/// Stats node read bound.
pub const NPU_STATS_MAX: usize = 512;
/// Fence node read bound.
pub const NPU_FENCE_MAX: usize = 64;

/// The model descriptor magic.
pub const NPU_MODEL_MAGIC: [u8; 8] = *b"R9NPUOP1";
/// Encoded model descriptor length.
pub const NPU_MODEL_DESC_BYTES: usize = 24;

/// Open mode values for the `NpuFs` seam.
pub const OREAD: u32 = 0;
pub const OWRITE: u32 = 1;
pub const ORDWR: u32 = 2;

/// A Plan 9 style file handle.
pub type NpuHandle = i32;

/// Every refusal the NPU transport reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NpuError {
    /// No live NPU device is available.
    Unavailable,
    /// The device or file operation failed.
    Io(String),
    /// The text protocol reply was malformed.
    Protocol(String),
    /// A request exceeded a local or device bound.
    Bounds(String),
    /// A model or tensor id is not owned by this context.
    Ownership(String),
    /// The device refused a compute job.
    Device(String),
    /// The operation cannot be offloaded.
    Unsupported(String),
}

impl fmt::Display for NpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NpuError::Unavailable => f.write_str("npu: unavailable"),
            NpuError::Io(why) => write!(f, "npu: io: {why}"),
            NpuError::Protocol(why) => write!(f, "npu: protocol: {why}"),
            NpuError::Bounds(why) => write!(f, "npu: bounds: {why}"),
            NpuError::Ownership(why) => write!(f, "npu: ownership: {why}"),
            NpuError::Device(why) => write!(f, "npu: device: {why}"),
            NpuError::Unsupported(why) => write!(f, "npu: unsupported: {why}"),
        }
    }
}

impl std::error::Error for NpuError {}

/// The compute-only endpoints under one context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NpuNode {
    Ctl,
    Info,
    Model,
    Tensor,
    Submit,
    Fence,
    Stats,
}

impl NpuNode {
    /// Every compute endpoint; there is no other endpoint by construction.
    pub const ALL: [NpuNode; 7] = [
        NpuNode::Ctl,
        NpuNode::Info,
        NpuNode::Model,
        NpuNode::Tensor,
        NpuNode::Submit,
        NpuNode::Fence,
        NpuNode::Stats,
    ];

    /// The endpoint's protocol name.
    pub const fn name(self) -> &'static str {
        match self {
            NpuNode::Ctl => "ctl",
            NpuNode::Info => "info",
            NpuNode::Model => "model",
            NpuNode::Tensor => "tensor",
            NpuNode::Submit => "submit",
            NpuNode::Fence => "fence",
            NpuNode::Stats => "stats",
        }
    }

    /// Parse one of the compute endpoint names.
    pub fn from_name(name: &[u8]) -> Option<NpuNode> {
        match name {
            b"ctl" => Some(NpuNode::Ctl),
            b"info" => Some(NpuNode::Info),
            b"model" => Some(NpuNode::Model),
            b"tensor" => Some(NpuNode::Tensor),
            b"submit" => Some(NpuNode::Submit),
            b"fence" => Some(NpuNode::Fence),
            b"stats" => Some(NpuNode::Stats),
            _ => None,
        }
    }
}

/// The device's compute capabilities and bounds.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Eq, Ord)]
pub struct NpuInfo {
    pub cores: u32,
    pub max_model_bytes: u64,
    pub max_tensor_bytes: u64,
}

/// Device job counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NpuStats {
    pub jobs_submitted: u64,
    pub jobs_completed: u64,
    pub jobs_failed: u64,
    pub contexts_drained: u64,
    pub contexts_cancelled: u64,
}

/// The compute operation a model descriptor names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum NpuOp {
    RmsNorm = 1,
    MatVec = 2,
    Rope = 3,
    Softmax = 4,
    SiluMul = 5,
    QuantizedDot = 6,
    MatVecQuantized = 7,
}

impl NpuOp {
    pub const fn byte(self) -> u8 {
        self as u8
    }

    pub fn from_byte(byte: u8) -> Option<NpuOp> {
        match byte {
            1 => Some(NpuOp::RmsNorm),
            2 => Some(NpuOp::MatVec),
            3 => Some(NpuOp::Rope),
            4 => Some(NpuOp::Softmax),
            5 => Some(NpuOp::SiluMul),
            6 => Some(NpuOp::QuantizedDot),
            7 => Some(NpuOp::MatVecQuantized),
            _ => None,
        }
    }
}

/// A bounded compute model descriptor: one operation and its static shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NpuModelDesc {
    pub op: NpuOp,
    pub rows: u32,
    pub cols: u32,
    pub kind: u8,
}

impl NpuModelDesc {
    /// A dense `f32` operation descriptor.
    pub fn f32(op: NpuOp, rows: u32, cols: u32) -> Result<NpuModelDesc, NpuError> {
        if matches!(op, NpuOp::QuantizedDot | NpuOp::MatVecQuantized) {
            return Err(NpuError::Bounds("quantized op needs a quantized kind".into()));
        }
        if op == NpuOp::MatVec {
            if rows == 0 || cols == 0 {
                return Err(NpuError::Bounds("matvec needs positive dimensions".into()));
            }
        } else if rows != 0 || cols != 0 {
            return Err(NpuError::Bounds("shape-less op must have zero dimensions".into()));
        }
        Ok(NpuModelDesc { op, rows, cols, kind: 0 })
    }

    /// A block-quantized operation descriptor.
    pub fn quantized(
        op: NpuOp,
        kind: TensorKind,
        rows: u32,
        cols: u32,
    ) -> Result<NpuModelDesc, NpuError> {
        if !matches!(op, NpuOp::QuantizedDot | NpuOp::MatVecQuantized) {
            return Err(NpuError::Bounds("quantized descriptor names a dense op".into()));
        }
        if !kind.is_quantized() {
            return Err(NpuError::Bounds("quantized descriptor needs a quantized kind".into()));
        }
        if rows == 0 || cols == 0 {
            return Err(NpuError::Bounds("quantized op needs positive dimensions".into()));
        }
        if u64::from(cols) % kind.block_elements() != 0 {
            return Err(NpuError::Bounds("quantized columns are not block aligned".into()));
        }
        let kind = u8::try_from(kind.type_id())
            .map_err(|_| NpuError::Bounds("quantized kind does not fit".into()))?;
        Ok(NpuModelDesc { op, rows, cols, kind })
    }

    /// Encode the descriptor into its fixed byte form.
    pub fn encode(&self) -> [u8; NPU_MODEL_DESC_BYTES] {
        let mut out = [0u8; NPU_MODEL_DESC_BYTES];
        out[..8].copy_from_slice(&NPU_MODEL_MAGIC);
        out[8] = self.op.byte();
        out[9] = self.kind;
        out[12..16].copy_from_slice(&self.rows.to_le_bytes());
        out[16..20].copy_from_slice(&self.cols.to_le_bytes());
        out
    }

    /// Decode and validate a model descriptor.
    pub fn decode(bytes: &[u8]) -> Result<NpuModelDesc, NpuError> {
        if bytes.len() != NPU_MODEL_DESC_BYTES {
            return Err(NpuError::Protocol("model descriptor has the wrong length".into()));
        }
        if bytes[..8] != NPU_MODEL_MAGIC {
            return Err(NpuError::Protocol("model descriptor has the wrong magic".into()));
        }
        if bytes[10] != 0 || bytes[11] != 0 || bytes[20..24] != [0u8; 4] {
            return Err(NpuError::Protocol("model descriptor has reserved bits set".into()));
        }
        let op = NpuOp::from_byte(bytes[8])
            .ok_or_else(|| NpuError::Protocol("model descriptor has an unknown op".into()))?;
        let rows = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        let cols = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        if matches!(op, NpuOp::QuantizedDot | NpuOp::MatVecQuantized) {
            let kind = TensorKind::from_type_id(u32::from(bytes[9]))
                .ok_or_else(|| NpuError::Protocol("model descriptor has an unknown kind".into()))?;
            NpuModelDesc::quantized(op, kind, rows, cols)
                .map_err(|error| NpuError::Protocol(error.to_string()))
        } else {
            if bytes[9] != 0 {
                return Err(NpuError::Protocol("dense model descriptor has a kind".into()));
            }
            NpuModelDesc::f32(op, rows, cols).map_err(|error| NpuError::Protocol(error.to_string()))
        }
    }
}

/// Lowercase hex for one protocol payload.
pub fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Decode a protocol hex payload, ignoring surrounding whitespace.
pub fn decode_hex(text: &str) -> Result<Vec<u8>, NpuError> {
    let text = text.trim();
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(NpuError::Protocol("hex payload has odd length".into()));
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_digit(pair[0])
            .ok_or_else(|| NpuError::Protocol("hex payload has a bad digit".into()))?;
        let lo = hex_digit(pair[1])
            .ok_or_else(|| NpuError::Protocol("hex payload has a bad digit".into()))?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub fn encode_model_create(id: u32, size: u64) -> String {
    format!("create {id} {size}\n")
}

pub fn encode_model_load(id: u32, data: &[u8]) -> String {
    format!("load {id} {}\n", encode_hex(data))
}

pub fn encode_model_free(id: u32) -> String {
    format!("free {id}\n")
}

pub fn encode_tensor_alloc(id: u32, bytes: u64) -> String {
    format!("alloc {id} {bytes}\n")
}

pub fn encode_tensor_free(id: u32) -> String {
    format!("free {id}\n")
}

pub fn encode_tensor_write(id: u32, offset: u64, data: &[u8]) -> String {
    format!("write {id} {offset} {}\n", encode_hex(data))
}

pub fn encode_tensor_read(id: u32, offset: u64, len: u64) -> String {
    format!("read {id} {offset} {len}\n")
}

pub fn encode_tensor_map(id: u32) -> String {
    format!("map {id}\n")
}

pub fn encode_tensor_unmap(id: u32) -> String {
    format!("unmap {id}\n")
}

pub fn encode_submit(model_id: u32, tensors: &[u32]) -> Result<String, NpuError> {
    if model_id == 0 {
        return Err(NpuError::Bounds("submit needs a model id".into()));
    }
    if tensors.len() > MAX_NPU_SUBMIT_TENSORS {
        return Err(NpuError::Bounds("submit names too many tensors".into()));
    }
    let mut line = format!("submit {model_id}");
    for &tensor in tensors {
        if tensor == 0 {
            return Err(NpuError::Bounds("submit names a zero tensor id".into()));
        }
        line.push(' ');
        line.push_str(&tensor.to_string());
    }
    line.push('\n');
    Ok(line)
}

pub fn encode_fence_wait(fence: u64) -> Result<String, NpuError> {
    if fence == 0 {
        return Err(NpuError::Bounds("fence id must be positive".into()));
    }
    Ok(format!("wait {fence}\n"))
}

pub fn encode_ctl_drain() -> &'static str {
    "drain\n"
}

/// Parse the info node reply.
pub fn parse_info(text: &str) -> Result<NpuInfo, NpuError> {
    let mut words = text.split_ascii_whitespace();
    if words.next() != Some("npu") || words.next() != Some("compute-only") {
        return Err(NpuError::Protocol("bad info header".into()));
    }
    if words.next() != Some("cores") {
        return Err(NpuError::Protocol("info lacks cores".into()));
    }
    let cores = parse_value::<u32>(words.next())?;
    if words.next() != Some("max_model") {
        return Err(NpuError::Protocol("info lacks max_model".into()));
    }
    let max_model_bytes = parse_value::<u64>(words.next())?;
    if words.next() != Some("max_tensor") {
        return Err(NpuError::Protocol("info lacks max_tensor".into()));
    }
    let max_tensor_bytes = parse_value::<u64>(words.next())?;
    if words.next().is_some() {
        return Err(NpuError::Protocol("trailing info tokens".into()));
    }
    if cores == 0 || max_model_bytes == 0 || max_tensor_bytes == 0 {
        return Err(NpuError::Protocol("info capabilities must be positive".into()));
    }
    Ok(NpuInfo { cores, max_model_bytes, max_tensor_bytes })
}

fn parse_value<T: std::str::FromStr>(word: Option<&str>) -> Result<T, NpuError> {
    word.and_then(|word| word.parse().ok())
        .ok_or_else(|| NpuError::Protocol("bad info value".into()))
}

/// Parse the stats node reply.
pub fn parse_stats(text: &str) -> Result<NpuStats, NpuError> {
    let mut stats = NpuStats::default();
    let mut seen = [false; 5];
    let mut words = text.split_ascii_whitespace();
    while let Some(key) = words.next() {
        let value = parse_value::<u64>(words.next())?;
        let (slot, index) = match key {
            "jobs_submitted" => (&mut stats.jobs_submitted, 0usize),
            "jobs_completed" => (&mut stats.jobs_completed, 1),
            "jobs_failed" => (&mut stats.jobs_failed, 2),
            "contexts_drained" => (&mut stats.contexts_drained, 3),
            "contexts_cancelled" => (&mut stats.contexts_cancelled, 4),
            _ => return Err(NpuError::Protocol("unknown stats field".into())),
        };
        if seen[index] {
            return Err(NpuError::Protocol("duplicate stats field".into()));
        }
        seen[index] = true;
        *slot = value;
    }
    if !seen.iter().all(|seen| *seen) {
        return Err(NpuError::Protocol("incomplete stats line".into()));
    }
    Ok(stats)
}

fn parse_fence_status(text: &str) -> Result<(u64, u64), NpuError> {
    let mut words = text.split_ascii_whitespace();
    let completed = parse_value::<u64>(words.next())?;
    let last = parse_value::<u64>(words.next())?;
    if words.next().is_some() {
        return Err(NpuError::Protocol("trailing fence status".into()));
    }
    Ok((completed, last))
}

/// The file operations the namespace transport needs.
pub trait NpuFs {
    fn open(&mut self, path: &[u8], mode: u32) -> Result<NpuHandle, NpuError>;
    fn read(&mut self, fd: NpuHandle, buf: &mut [u8]) -> Result<usize, NpuError>;
    fn write(&mut self, fd: NpuHandle, buf: &[u8]) -> Result<usize, NpuError>;
    fn close(&mut self, fd: NpuHandle);
}

/// The device session seam host tests substitute.
pub trait NpuTransport {
    /// Open a fresh context and return its id.
    fn clone_context(&mut self) -> Result<u32, NpuError>;
    /// Write one command payload to a compute endpoint.
    fn write_node(&mut self, ctx_id: u32, node: NpuNode, data: &[u8]) -> Result<(), NpuError>;
    /// Read one reply from a compute endpoint.
    fn read_node(
        &mut self,
        ctx_id: u32,
        node: NpuNode,
        max_bytes: usize,
    ) -> Result<Vec<u8>, NpuError>;
    /// Release a context; the device drains and frees its resources.
    fn close_context(&mut self, ctx_id: u32);
}

/// The namespace path transport over an `NpuFs` implementation.
pub struct FsNpuTransport<F: NpuFs> {
    ops: F,
    base: Vec<u8>,
    contexts: BTreeMap<u32, NpuHandle>,
}

impl<F: NpuFs> FsNpuTransport<F> {
    /// Open the default `/dev/gpu/npu` namespace base.
    pub fn new(ops: F) -> FsNpuTransport<F> {
        FsNpuTransport::with_base(ops, b"/dev/gpu/npu")
    }

    /// Open another namespace base such as a mesh mount.
    pub fn with_base(ops: F, base: &[u8]) -> FsNpuTransport<F> {
        let mut base = base.to_vec();
        while base.last() == Some(&b'/') {
            base.pop();
        }
        FsNpuTransport { ops, base, contexts: BTreeMap::new() }
    }

    pub fn ops(&self) -> &F {
        &self.ops
    }

    pub fn ops_mut(&mut self) -> &mut F {
        &mut self.ops
    }

    fn path(&self, ctx_id: Option<u32>, name: &str) -> Vec<u8> {
        let mut path = self.base.clone();
        if let Some(ctx_id) = ctx_id {
            path.push(b'/');
            path.extend_from_slice(ctx_id.to_string().as_bytes());
        }
        path.push(b'/');
        path.extend_from_slice(name.as_bytes());
        path.push(0);
        path
    }
}

impl<F: NpuFs> NpuTransport for FsNpuTransport<F> {
    fn clone_context(&mut self) -> Result<u32, NpuError> {
        let path = self.path(None, "clone");
        let fd = self.ops.open(&path, ORDWR)?;
        let mut buf = [0u8; 32];
        let n = match self.ops.read(fd, &mut buf) {
            Ok(n) => n,
            Err(error) => {
                self.ops.close(fd);
                return Err(error);
            }
        };
        let text = core::str::from_utf8(&buf[..n])
            .map_err(|_| NpuError::Protocol("context id is not text".into()));
        let text = match text {
            Ok(text) => text,
            Err(error) => {
                self.ops.close(fd);
                return Err(error);
            }
        };
        let ctx_id: u32 = match text.trim().parse() {
            Ok(ctx_id) if ctx_id != 0 => ctx_id,
            _ => {
                self.ops.close(fd);
                return Err(NpuError::Protocol("malformed context id".into()));
            }
        };
        if self.contexts.contains_key(&ctx_id) {
            self.ops.close(fd);
            return Err(NpuError::Protocol("duplicate context id".into()));
        }
        self.contexts.insert(ctx_id, fd);
        Ok(ctx_id)
    }

    fn write_node(&mut self, ctx_id: u32, node: NpuNode, data: &[u8]) -> Result<(), NpuError> {
        if !self.contexts.contains_key(&ctx_id) {
            return Err(NpuError::Ownership("no such context".into()));
        }
        let path = self.path(Some(ctx_id), node.name());
        let fd = self.ops.open(&path, ORDWR)?;
        let mut_result = write_all(&mut self.ops, fd, data);
        self.ops.close(fd);
        mut_result
    }

    fn read_node(
        &mut self,
        ctx_id: u32,
        node: NpuNode,
        max_bytes: usize,
    ) -> Result<Vec<u8>, NpuError> {
        if !self.contexts.contains_key(&ctx_id) {
            return Err(NpuError::Ownership("no such context".into()));
        }
        if max_bytes == 0 || max_bytes > MAX_NPU_REPLY_BYTES {
            return Err(NpuError::Bounds("reply bound out of range".into()));
        }
        let path = self.path(Some(ctx_id), node.name());
        let fd = self.ops.open(&path, ORDWR)?;
        let mut buf = vec![0u8; max_bytes];
        let read_result = self.ops.read(fd, &mut buf);
        self.ops.close(fd);
        let n = read_result?;
        if n > max_bytes {
            return Err(NpuError::Protocol("node read overran its buffer".into()));
        }
        buf.truncate(n);
        Ok(buf)
    }

    fn close_context(&mut self, ctx_id: u32) {
        if let Some(fd) = self.contexts.remove(&ctx_id) {
            self.ops.close(fd);
        }
    }
}

impl<F: NpuFs> Drop for FsNpuTransport<F> {
    fn drop(&mut self) {
        let handles: Vec<NpuHandle> = self.contexts.values().copied().collect();
        for handle in handles {
            self.ops.close(handle);
        }
        self.contexts.clear();
    }
}

fn write_all<F: NpuFs>(ops: &mut F, fd: NpuHandle, mut data: &[u8]) -> Result<(), NpuError> {
    while !data.is_empty() {
        let n = ops.write(fd, data)?;
        if n == 0 {
            return Err(NpuError::Io("short NPU write".into()));
        }
        data = &data[n.min(data.len())..];
    }
    Ok(())
}

/// The real r9 file-backed NPU namespace I/O.
#[cfg(target_os = "r9")]
pub struct StdNpuFs {
    next: NpuHandle,
    files: BTreeMap<NpuHandle, std::fs::File>,
}

#[cfg(target_os = "r9")]
impl StdNpuFs {
    pub fn new() -> StdNpuFs {
        StdNpuFs { next: 1, files: BTreeMap::new() }
    }
}

#[cfg(target_os = "r9")]
impl NpuFs for StdNpuFs {
    fn open(&mut self, path: &[u8], _mode: u32) -> Result<NpuHandle, NpuError> {
        use std::fs::OpenOptions;
        let text = core::str::from_utf8(path)
            .map_err(|_| NpuError::Protocol("NPU path is not UTF-8".into()))?
            .trim_end_matches('\0');
        let file = OpenOptions::new().read(true).write(true).open(text).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                NpuError::Unavailable
            } else {
                NpuError::Io(error.to_string())
            }
        })?;
        let handle = self.next;
        self.next += 1;
        self.files.insert(handle, file);
        Ok(handle)
    }

    fn read(&mut self, fd: NpuHandle, buf: &mut [u8]) -> Result<usize, NpuError> {
        use std::io::Read;
        let file = self.files.get_mut(&fd).ok_or_else(|| NpuError::Io("bad handle".into()))?;
        file.read(buf).map_err(|error| NpuError::Io(error.to_string()))
    }

    fn write(&mut self, fd: NpuHandle, buf: &[u8]) -> Result<usize, NpuError> {
        use std::io::Write;
        let file = self.files.get_mut(&fd).ok_or_else(|| NpuError::Io("bad handle".into()))?;
        file.write(buf).map_err(|error| NpuError::Io(error.to_string()))
    }

    fn close(&mut self, fd: NpuHandle) {
        self.files.remove(&fd);
    }
}

/// A live compute context with bounded model and tensor ownership.
pub struct NpuClient<T: NpuTransport> {
    transport: T,
    ctx_id: u32,
    info: NpuInfo,
    models: BTreeMap<u32, ModelState>,
    tensors: BTreeMap<u32, TensorState>,
    tensor_total: u64,
    mapped: BTreeSet<u32>,
}

#[derive(Clone, Copy)]
struct ModelState {
    size: u64,
    loaded: u64,
}

#[derive(Clone, Copy)]
struct TensorState {
    size: u64,
}

impl<T: NpuTransport> NpuClient<T> {
    /// Open a context and read its info node.
    pub fn open(mut transport: T) -> Result<NpuClient<T>, NpuError> {
        let ctx_id = transport.clone_context()?;
        let bytes = match transport.read_node(ctx_id, NpuNode::Info, NPU_INFO_MAX) {
            Ok(bytes) => bytes,
            Err(error) => {
                transport.close_context(ctx_id);
                return Err(error);
            }
        };
        let info = match core::str::from_utf8(&bytes)
            .map_err(|_| NpuError::Protocol("info is not text".into()))
            .and_then(parse_info)
        {
            Ok(info) => info,
            Err(error) => {
                transport.close_context(ctx_id);
                return Err(error);
            }
        };
        Ok(NpuClient {
            transport,
            ctx_id,
            info,
            models: BTreeMap::new(),
            tensors: BTreeMap::new(),
            tensor_total: 0,
            mapped: BTreeSet::new(),
        })
    }

    pub fn ctx_id(&self) -> u32 {
        self.ctx_id
    }

    pub fn info(&self) -> NpuInfo {
        self.info
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Read the device's job counters.
    pub fn stats(&mut self) -> Result<NpuStats, NpuError> {
        let bytes = self.transport.read_node(self.ctx_id, NpuNode::Stats, NPU_STATS_MAX)?;
        let text = core::str::from_utf8(&bytes)
            .map_err(|_| NpuError::Protocol("stats is not text".into()))?;
        parse_stats(text)
    }

    fn max_model_bytes(&self) -> u64 {
        self.info.max_model_bytes.min(MAX_NPU_MODEL_BYTES)
    }

    fn max_tensor_bytes(&self) -> u64 {
        self.info.max_tensor_bytes.min(MAX_NPU_TENSOR_BYTES)
    }

    /// Create a model owned by this context.
    pub fn create_model(&mut self, id: u32, size: u64) -> Result<(), NpuError> {
        if id == 0 {
            return Err(NpuError::Bounds("model id must be positive".into()));
        }
        if size == 0 || size > self.max_model_bytes() {
            return Err(NpuError::Bounds("model size out of range".into()));
        }
        if self.models.contains_key(&id) {
            return Err(NpuError::Ownership("model already exists".into()));
        }
        if self.models.len() >= MAX_NPU_MODELS_PER_CTX {
            return Err(NpuError::Bounds("too many models in context".into()));
        }
        let line = encode_model_create(id, size);
        self.transport.write_node(self.ctx_id, NpuNode::Model, line.as_bytes())?;
        self.models.insert(id, ModelState { size, loaded: 0 });
        Ok(())
    }

    /// Append model descriptor bytes, splitting into bounded protocol lines.
    pub fn load_model(&mut self, id: u32, data: &[u8]) -> Result<(), NpuError> {
        if data.is_empty() {
            return Err(NpuError::Bounds("empty model load".into()));
        }
        let Some(model) = self.models.get(&id).copied() else {
            return Err(NpuError::Ownership("model is not owned by this context".into()));
        };
        let end = model
            .loaded
            .checked_add(data.len() as u64)
            .ok_or_else(|| NpuError::Bounds("model load overflows".into()))?;
        if end > model.size {
            return Err(NpuError::Bounds("model load exceeds model size".into()));
        }
        for chunk in data.chunks(MAX_NPU_MODEL_LOAD_BYTES) {
            let line = encode_model_load(id, chunk);
            self.transport.write_node(self.ctx_id, NpuNode::Model, line.as_bytes())?;
            if let Some(state) = self.models.get_mut(&id) {
                state.loaded += chunk.len() as u64;
            }
        }
        Ok(())
    }

    /// Unload a model owned by this context.
    pub fn unload_model(&mut self, id: u32) -> Result<(), NpuError> {
        if !self.models.contains_key(&id) {
            return Err(NpuError::Ownership("model is not owned by this context".into()));
        }
        let line = encode_model_free(id);
        self.transport.write_node(self.ctx_id, NpuNode::Model, line.as_bytes())?;
        self.models.remove(&id);
        Ok(())
    }

    /// Allocate a tensor owned by this context.
    pub fn alloc_tensor(&mut self, id: u32, bytes: u64) -> Result<(), NpuError> {
        if id == 0 {
            return Err(NpuError::Bounds("tensor id must be positive".into()));
        }
        if bytes == 0 || bytes > self.max_tensor_bytes() {
            return Err(NpuError::Bounds("tensor size out of range".into()));
        }
        if self.tensors.contains_key(&id) {
            return Err(NpuError::Ownership("tensor already exists".into()));
        }
        if self.tensors.len() >= MAX_NPU_TENSORS_PER_CTX {
            return Err(NpuError::Bounds("too many tensors in context".into()));
        }
        let total = self
            .tensor_total
            .checked_add(bytes)
            .ok_or_else(|| NpuError::Bounds("tensor size overflows".into()))?;
        if total > MAX_NPU_TENSOR_TOTAL_BYTES {
            return Err(NpuError::Bounds("NPU tensor memory limit exceeded".into()));
        }
        let line = encode_tensor_alloc(id, bytes);
        self.transport.write_node(self.ctx_id, NpuNode::Tensor, line.as_bytes())?;
        self.tensors.insert(id, TensorState { size: bytes });
        self.tensor_total = total;
        Ok(())
    }

    /// Free a tensor owned by this context.
    pub fn free_tensor(&mut self, id: u32) -> Result<(), NpuError> {
        let Some(state) = self.tensors.get(&id).copied() else {
            return Err(NpuError::Ownership("tensor is not owned by this context".into()));
        };
        let line = encode_tensor_free(id);
        self.transport.write_node(self.ctx_id, NpuNode::Tensor, line.as_bytes())?;
        self.tensors.remove(&id);
        self.mapped.remove(&id);
        self.tensor_total = self.tensor_total.saturating_sub(state.size);
        Ok(())
    }

    /// Write bytes into a bounded tensor region, splitting large payloads.
    pub fn write_tensor(&mut self, id: u32, offset: u64, data: &[u8]) -> Result<(), NpuError> {
        let Some(tensor) = self.tensors.get(&id).copied() else {
            return Err(NpuError::Ownership("tensor is not owned by this context".into()));
        };
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or_else(|| NpuError::Bounds("tensor write overflows".into()))?;
        if end > tensor.size {
            return Err(NpuError::Bounds("tensor write outside tensor".into()));
        }
        if data.is_empty() {
            return Ok(());
        }
        let mut at = offset;
        for chunk in data.chunks(MAX_NPU_TENSOR_LOAD_BYTES) {
            let line = encode_tensor_write(id, at, chunk);
            self.transport.write_node(self.ctx_id, NpuNode::Tensor, line.as_bytes())?;
            at += chunk.len() as u64;
        }
        Ok(())
    }

    /// Read a bounded tensor region back through the tensor reply queue.
    pub fn read_tensor(&mut self, id: u32, offset: u64, len: u64) -> Result<Vec<u8>, NpuError> {
        let Some(tensor) = self.tensors.get(&id).copied() else {
            return Err(NpuError::Ownership("tensor is not owned by this context".into()));
        };
        if len == 0 || len > MAX_NPU_TENSOR_LOAD_BYTES as u64 {
            return Err(NpuError::Bounds("tensor read length out of range".into()));
        }
        let end = offset
            .checked_add(len)
            .ok_or_else(|| NpuError::Bounds("tensor read overflows".into()))?;
        if end > tensor.size {
            return Err(NpuError::Bounds("tensor read outside tensor".into()));
        }
        let line = encode_tensor_read(id, offset, len);
        self.transport.write_node(self.ctx_id, NpuNode::Tensor, line.as_bytes())?;
        let max_reply = (len as usize)
            .checked_mul(2)
            .and_then(|value| value.checked_add(2))
            .ok_or_else(|| NpuError::Bounds("tensor reply overflows".into()))?;
        let reply = self.transport.read_node(self.ctx_id, NpuNode::Tensor, max_reply)?;
        let text = core::str::from_utf8(&reply)
            .map_err(|_| NpuError::Protocol("tensor reply is not text".into()))?;
        let out = decode_hex(text)?;
        if out.len() as u64 != len {
            return Err(NpuError::Protocol("tensor reply has the wrong length".into()));
        }
        Ok(out)
    }

    pub fn map_tensor(&mut self, id: u32) -> Result<(), NpuError> {
        if !self.tensors.contains_key(&id) {
            return Err(NpuError::Ownership("tensor is not owned by this context".into()));
        }
        if self.mapped.contains(&id) {
            return Err(NpuError::Ownership("tensor is already mapped".into()));
        }
        let line = encode_tensor_map(id);
        self.transport.write_node(self.ctx_id, NpuNode::Tensor, line.as_bytes())?;
        self.mapped.insert(id);
        Ok(())
    }

    pub fn unmap_tensor(&mut self, id: u32) -> Result<(), NpuError> {
        if !self.tensors.contains_key(&id) {
            return Err(NpuError::Ownership("tensor is not owned by this context".into()));
        }
        if !self.mapped.contains(&id) {
            return Err(NpuError::Ownership("tensor is not mapped".into()));
        }
        let line = encode_tensor_unmap(id);
        self.transport.write_node(self.ctx_id, NpuNode::Tensor, line.as_bytes())?;
        self.mapped.remove(&id);
        Ok(())
    }

    /// Submit one bounded compute job and return its fence.
    pub fn submit(&mut self, model_id: u32, tensors: &[u32]) -> Result<u64, NpuError> {
        let Some(model) = self.models.get(&model_id).copied() else {
            return Err(NpuError::Ownership("model is not owned by this context".into()));
        };
        if model.loaded != model.size {
            return Err(NpuError::Device("model is not fully loaded".into()));
        }
        for &tensor in tensors {
            if !self.tensors.contains_key(&tensor) {
                return Err(NpuError::Ownership("tensor is not owned by this context".into()));
            }
            if !self.mapped.contains(&tensor) {
                return Err(NpuError::Ownership("tensor is not mapped".into()));
            }
        }
        let line = encode_submit(model_id, tensors)?;
        self.transport.write_node(self.ctx_id, NpuNode::Submit, line.as_bytes())?;
        let reply = self.transport.read_node(self.ctx_id, NpuNode::Submit, 32)?;
        let text = core::str::from_utf8(&reply)
            .map_err(|_| NpuError::Protocol("submit reply is not text".into()))?;
        let fence: u64 =
            text.trim().parse().map_err(|_| NpuError::Protocol("bad submit fence reply".into()))?;
        if fence == 0 {
            return Err(NpuError::Protocol("submit returned a zero fence".into()));
        }
        Ok(fence)
    }

    /// Wait for a fence and verify the device reports it complete.
    pub fn wait_fence(&mut self, fence: u64) -> Result<(), NpuError> {
        let line = encode_fence_wait(fence)?;
        self.transport.write_node(self.ctx_id, NpuNode::Fence, line.as_bytes())?;
        let reply = self.transport.read_node(self.ctx_id, NpuNode::Fence, NPU_FENCE_MAX)?;
        let text = core::str::from_utf8(&reply)
            .map_err(|_| NpuError::Protocol("fence reply is not text".into()))?;
        let (completed, last) = parse_fence_status(text)?;
        if completed < fence || last < fence {
            return Err(NpuError::Protocol("fence did not complete".into()));
        }
        Ok(())
    }

    /// Ask the context to drain pending jobs.
    pub fn drain(&mut self) -> Result<(), NpuError> {
        self.transport.write_node(self.ctx_id, NpuNode::Ctl, encode_ctl_drain().as_bytes())
    }
}

impl<T: NpuTransport> Drop for NpuClient<T> {
    fn drop(&mut self) {
        self.transport.close_context(self.ctx_id);
    }
}
