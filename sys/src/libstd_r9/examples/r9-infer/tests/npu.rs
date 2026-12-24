//! Host tests for the compute-only `#G/npu` userland transport and
//! `RknnBackend`.
//!
//! The mock below is a **CPU oracle** over the `NpuFs` seam: it executes
//! jobs with the CPU reference kernels to pin the text protocol and fallback
//! accounting.  It is not an NPU implementation and does not satisfy any
//! physical Orange Pi gate.  The cross-layer test at the end additionally
//! drives the real `port::devnpu` namespace and `drivers::npu::rocket`
//! control path with host mocks, still as host/CPU-oracle evidence only.

mod common;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use common::*;
use r9_infer::gguf::{
    GgufFile, QuantizedActivation, QuantizedMatrix, TensorKind, matvec_quantized_scalar,
};
use r9_infer::model::{
    ComputeBackend, CpuBackend, LlamaConfig, ModelWeights, NativeBackend, native_backend,
};
use r9_infer::npu::{
    FsNpuTransport, MAX_NPU_MODEL_BYTES, MAX_NPU_SUBMIT_TENSORS, MAX_NPU_TENSOR_BYTES,
    MAX_NPU_TENSOR_LOAD_BYTES, MAX_NPU_TENSOR_TOTAL_BYTES, NPU_MODEL_DESC_BYTES, NpuClient,
    NpuError, NpuFs, NpuInfo, NpuModelDesc, NpuNode, NpuOp, decode_hex, encode_ctl_drain,
    encode_fence_wait, encode_hex, encode_model_create, encode_model_free, encode_model_load,
    encode_submit, encode_tensor_alloc, encode_tensor_free, encode_tensor_map, encode_tensor_read,
    encode_tensor_unmap, encode_tensor_write, parse_info, parse_stats,
};
use r9_infer::pipeline::Pipeline;
use r9_infer::rknn::{RknnBackend, RknnStats, live_backend};

fn tiny_config() -> LlamaConfig {
    LlamaConfig {
        n_layers: 2,
        n_heads: 2,
        n_kv_heads: 1,
        hidden: 8,
        ffn: 16,
        vocab: 32,
        max_seq: 16,
        norm_eps: 1e-5,
        rope_theta: 10_000.0,
    }
}

fn bits(values: &[f32]) -> Vec<u32> {
    values.iter().map(|value| value.to_bits()).collect()
}

#[derive(Clone)]
struct MockModel {
    size: u64,
    data: Vec<u8>,
}

struct MockTensor {
    size: u64,
    data: Vec<u8>,
}

struct MockContext {
    models: BTreeMap<u32, MockModel>,
    tensors: BTreeMap<u32, MockTensor>,
    mappings: BTreeSet<u32>,
    tensor_replies: VecDeque<Vec<u8>>,
    submit_replies: VecDeque<Vec<u8>>,
    fences: BTreeMap<u64, bool>,
    next_fence: u64,
}

impl MockContext {
    fn new() -> MockContext {
        MockContext {
            models: BTreeMap::new(),
            tensors: BTreeMap::new(),
            mappings: BTreeSet::new(),
            tensor_replies: VecDeque::new(),
            submit_replies: VecDeque::new(),
            fences: BTreeMap::new(),
            next_fence: 1,
        }
    }

    fn completed_fence(&self) -> u64 {
        let mut completed = 0;
        for (&fence, &done) in &self.fences {
            if done {
                completed = fence;
            } else {
                break;
            }
        }
        completed
    }

    fn last_fence(&self) -> u64 {
        self.fences.keys().next_back().copied().unwrap_or(0)
    }
}

struct MockFd {
    clone_ctx: Option<u32>,
    node: Option<(u32, NpuNode)>,
}

struct MockState {
    info: NpuInfo,
    available: bool,
    fail_submit: bool,
    next_ctx: u32,
    contexts: BTreeMap<u32, MockContext>,
    next_fd: i32,
    fds: BTreeMap<i32, MockFd>,
    paths: Vec<String>,
    commands: Vec<(NpuNode, String)>,
    model_creates: usize,
    model_loads: usize,
    tensor_allocs: usize,
    tensor_writes: BTreeMap<(u32, u32), usize>,
    tensor_write_bytes: u64,
    jobs_submitted: u64,
    jobs_completed: u64,
    jobs_failed: u64,
    contexts_drained: u64,
    contexts_cancelled: u64,
    submit_batch_sizes: Vec<usize>,
}

impl MockState {
    fn new(info: NpuInfo) -> MockState {
        MockState {
            info,
            available: true,
            fail_submit: false,
            next_ctx: 1,
            contexts: BTreeMap::new(),
            next_fd: 10,
            fds: BTreeMap::new(),
            paths: Vec::new(),
            commands: Vec::new(),
            model_creates: 0,
            model_loads: 0,
            tensor_allocs: 0,
            tensor_writes: BTreeMap::new(),
            tensor_write_bytes: 0,
            jobs_submitted: 0,
            jobs_completed: 0,
            jobs_failed: 0,
            contexts_drained: 0,
            contexts_cancelled: 0,
            submit_batch_sizes: Vec::new(),
        }
    }
}

#[derive(Clone)]
struct MockFs {
    state: Rc<RefCell<MockState>>,
}

impl MockFs {
    fn new() -> MockFs {
        MockFs::with_info(NpuInfo {
            cores: 3,
            max_model_bytes: MAX_NPU_MODEL_BYTES,
            max_tensor_bytes: MAX_NPU_TENSOR_BYTES,
        })
    }

    fn with_info(info: NpuInfo) -> MockFs {
        MockFs { state: Rc::new(RefCell::new(MockState::new(info))) }
    }

    fn handle(&self) -> Rc<RefCell<MockState>> {
        Rc::clone(&self.state)
    }
}

fn parse_path(path: &[u8]) -> Result<Option<(u32, NpuNode)>, NpuError> {
    let text =
        core::str::from_utf8(path).map_err(|_| NpuError::Protocol("path is not UTF-8".into()))?;
    let trimmed = text.trim_end_matches('\0');
    let parts: Vec<&str> = trimmed.split('/').collect();
    let npu = parts
        .iter()
        .position(|part| *part == "npu")
        .ok_or_else(|| NpuError::Protocol("path is not under npu".into()))?;
    let rest = &parts[npu + 1..];
    if rest == ["clone"] {
        return Ok(None);
    }
    if rest.len() == 2 {
        let ctx_id: u32 =
            rest[0].parse().map_err(|_| NpuError::Protocol("bad npu context path".into()))?;
        let node = NpuNode::from_name(rest[1].as_bytes())
            .ok_or_else(|| NpuError::Protocol("unknown npu endpoint".into()))?;
        return Ok(Some((ctx_id, node)));
    }
    Err(NpuError::Protocol("bad npu path".into()))
}

impl NpuFs for MockFs {
    fn open(&mut self, path: &[u8], _mode: u32) -> Result<i32, NpuError> {
        let mut state = self.state.borrow_mut();
        let text = core::str::from_utf8(path)
            .map_err(|_| NpuError::Protocol("path is not UTF-8".into()))?
            .trim_end_matches('\0')
            .to_owned();
        state.paths.push(text);
        if !state.available {
            return Err(NpuError::Unavailable);
        }
        let parsed = parse_path(path)?;
        let fd = state.next_fd;
        state.next_fd += 1;
        match parsed {
            None => {
                let ctx_id = state.next_ctx;
                state.next_ctx += 1;
                state.contexts.insert(ctx_id, MockContext::new());
                state.fds.insert(fd, MockFd { clone_ctx: Some(ctx_id), node: None });
            }
            Some((ctx_id, node)) => {
                if !state.contexts.contains_key(&ctx_id) {
                    return Err(NpuError::Ownership("no such npu context".into()));
                }
                state.fds.insert(fd, MockFd { clone_ctx: None, node: Some((ctx_id, node)) });
            }
        }
        Ok(fd)
    }

    fn read(&mut self, fd: i32, buf: &mut [u8]) -> Result<usize, NpuError> {
        let mut state = self.state.borrow_mut();
        let entry = state.fds.get(&fd).ok_or(NpuError::Io("bad fd".into()))?;
        let (clone_ctx, node) = (entry.clone_ctx, entry.node);
        let text = if let Some(ctx_id) = clone_ctx {
            format!("{ctx_id}\n").into_bytes()
        } else {
            let (ctx_id, node) = node.ok_or(NpuError::Io("bad fd".into()))?;
            let ctx = state
                .contexts
                .get_mut(&ctx_id)
                .ok_or(NpuError::Ownership("no such npu context".into()))?;
            match node {
                NpuNode::Info => format!(
                    "npu compute-only cores {} max_model {} max_tensor {}\n",
                    state.info.cores, state.info.max_model_bytes, state.info.max_tensor_bytes
                )
                .into_bytes(),
                NpuNode::Stats => format!(
                    "jobs_submitted {} jobs_completed {} jobs_failed {} contexts_drained {} contexts_cancelled {}\n",
                    state.jobs_submitted,
                    state.jobs_completed,
                    state.jobs_failed,
                    state.contexts_drained,
                    state.contexts_cancelled
                )
                .into_bytes(),
                NpuNode::Tensor => ctx
                    .tensor_replies
                    .pop_front()
                    .ok_or(NpuError::Protocol("no tensor reply pending".into()))?,
                NpuNode::Submit => ctx
                    .submit_replies
                    .pop_front()
                    .ok_or(NpuError::Protocol("no submit reply pending".into()))?,
                NpuNode::Fence => {
                    format!("{} {}\n", ctx.completed_fence(), ctx.last_fence()).into_bytes()
                }
                NpuNode::Ctl | NpuNode::Model => Vec::new(),
            }
        };
        let n = text.len().min(buf.len());
        buf[..n].copy_from_slice(&text[..n]);
        Ok(n)
    }

    fn write(&mut self, fd: i32, buf: &[u8]) -> Result<usize, NpuError> {
        let text = core::str::from_utf8(buf)
            .map_err(|_| NpuError::Protocol("npu command is not text".into()))?;
        let mut state = self.state.borrow_mut();
        let entry = state.fds.get(&fd).ok_or(NpuError::Io("bad fd".into()))?;
        let node = match entry.node {
            Some((ctx_id, node)) => (ctx_id, node),
            None => return Ok(buf.len()),
        };
        let (ctx_id, node) = node;
        state.commands.push((node, text.to_owned()));
        for line in text.lines() {
            let mut words = line.split_ascii_whitespace();
            let Some(verb) = words.next() else { continue };
            match node {
                NpuNode::Ctl => match verb {
                    "drain" => {
                        if words.next().is_some() {
                            return Err(NpuError::Protocol("trailing drain argument".into()));
                        }
                        if !state.contexts.contains_key(&ctx_id) {
                            return Err(NpuError::Ownership("no such npu context".into()));
                        }
                        state.contexts_drained += 1;
                    }
                    "close" => {}
                    _ => return Err(NpuError::Protocol(format!("unknown ctl verb {verb}"))),
                },
                NpuNode::Info | NpuNode::Stats => {
                    return Err(NpuError::Protocol("node is read-only".into()));
                }
                NpuNode::Model => {
                    let ctx = state
                        .contexts
                        .get_mut(&ctx_id)
                        .ok_or(NpuError::Ownership("no such npu context".into()))?;
                    match verb {
                        "create" => {
                            let id: u32 = words
                                .next()
                                .and_then(|w| w.parse().ok())
                                .ok_or(NpuError::Protocol("bad model id".into()))?;
                            let size: u64 = words
                                .next()
                                .and_then(|w| w.parse().ok())
                                .ok_or(NpuError::Protocol("bad model size".into()))?;
                            if words.next().is_some() || id == 0 || size == 0 {
                                return Err(NpuError::Protocol("bad model create".into()));
                            }
                            if ctx.models.contains_key(&id) {
                                return Err(NpuError::Ownership("model already exists".into()));
                            }
                            ctx.models.insert(id, MockModel { size, data: Vec::new() });
                            state.model_creates += 1;
                        }
                        "load" => {
                            let id: u32 = words
                                .next()
                                .and_then(|w| w.parse().ok())
                                .ok_or(NpuError::Protocol("bad model id".into()))?;
                            let hex = words
                                .next()
                                .ok_or(NpuError::Protocol("model load needs hex".into()))?;
                            if words.next().is_some() {
                                return Err(NpuError::Protocol("trailing model load".into()));
                            }
                            let data = decode_hex(hex)?;
                            let model = ctx
                                .models
                                .get_mut(&id)
                                .ok_or(NpuError::Ownership("model not owned".into()))?;
                            if (model.data.len() + data.len()) as u64 > model.size {
                                return Err(NpuError::Bounds("model load exceeds size".into()));
                            }
                            model.data.extend_from_slice(&data);
                            state.model_loads += 1;
                        }
                        "free" => {
                            let id: u32 = words
                                .next()
                                .and_then(|w| w.parse().ok())
                                .ok_or(NpuError::Protocol("bad model id".into()))?;
                            if words.next().is_some() {
                                return Err(NpuError::Protocol("trailing model free".into()));
                            }
                            if ctx.models.remove(&id).is_none() {
                                return Err(NpuError::Ownership("model not owned".into()));
                            }
                        }
                        _ => return Err(NpuError::Protocol(format!("unknown model verb {verb}"))),
                    }
                }
                NpuNode::Tensor => {
                    let ctx = state
                        .contexts
                        .get_mut(&ctx_id)
                        .ok_or(NpuError::Ownership("no such npu context".into()))?;
                    match verb {
                        "alloc" => {
                            let id: u32 = words
                                .next()
                                .and_then(|w| w.parse().ok())
                                .ok_or(NpuError::Protocol("bad tensor id".into()))?;
                            let size: u64 = words
                                .next()
                                .and_then(|w| w.parse().ok())
                                .ok_or(NpuError::Protocol("bad tensor size".into()))?;
                            if words.next().is_some() || id == 0 || size == 0 {
                                return Err(NpuError::Protocol("bad tensor alloc".into()));
                            }
                            if ctx.tensors.contains_key(&id) {
                                return Err(NpuError::Ownership("tensor already exists".into()));
                            }
                            ctx.tensors.insert(id, MockTensor { size, data: Vec::new() });
                            state.tensor_allocs += 1;
                        }
                        "free" => {
                            let id: u32 = words
                                .next()
                                .and_then(|w| w.parse().ok())
                                .ok_or(NpuError::Protocol("bad tensor id".into()))?;
                            if words.next().is_some() {
                                return Err(NpuError::Protocol("trailing tensor free".into()));
                            }
                            ctx.mappings.remove(&id);
                            if ctx.tensors.remove(&id).is_none() {
                                return Err(NpuError::Ownership("tensor not owned".into()));
                            }
                        }
                        "write" => {
                            let id: u32 = words
                                .next()
                                .and_then(|w| w.parse().ok())
                                .ok_or(NpuError::Protocol("bad tensor id".into()))?;
                            let offset: u64 = words
                                .next()
                                .and_then(|w| w.parse().ok())
                                .ok_or(NpuError::Protocol("bad tensor offset".into()))?;
                            let hex = words
                                .next()
                                .ok_or(NpuError::Protocol("tensor write needs hex".into()))?;
                            if words.next().is_some() {
                                return Err(NpuError::Protocol("trailing tensor write".into()));
                            }
                            let data = decode_hex(hex)?;
                            let tensor = ctx
                                .tensors
                                .get_mut(&id)
                                .ok_or(NpuError::Ownership("tensor not owned".into()))?;
                            let start = usize::try_from(offset)
                                .map_err(|_| NpuError::Bounds("tensor offset overflow".into()))?;
                            let end = start
                                .checked_add(data.len())
                                .ok_or(NpuError::Bounds("tensor write overflow".into()))?;
                            if end as u64 > tensor.size {
                                return Err(NpuError::Bounds("tensor write outside tensor".into()));
                            }
                            if tensor.data.len() != end {
                                tensor.data.resize(end, 0);
                            }
                            tensor.data[start..end].copy_from_slice(&data);
                            *state.tensor_writes.entry((ctx_id, id)).or_insert(0) += 1;
                            state.tensor_write_bytes += data.len() as u64;
                        }
                        "read" => {
                            let id: u32 = words
                                .next()
                                .and_then(|w| w.parse().ok())
                                .ok_or(NpuError::Protocol("bad tensor id".into()))?;
                            let offset: u64 = words
                                .next()
                                .and_then(|w| w.parse().ok())
                                .ok_or(NpuError::Protocol("bad tensor offset".into()))?;
                            let len: u64 = words
                                .next()
                                .and_then(|w| w.parse().ok())
                                .ok_or(NpuError::Protocol("bad tensor length".into()))?;
                            if words.next().is_some() {
                                return Err(NpuError::Protocol("trailing tensor read".into()));
                            }
                            let tensor = ctx
                                .tensors
                                .get(&id)
                                .ok_or(NpuError::Ownership("tensor not owned".into()))?;
                            let end = offset
                                .checked_add(len)
                                .ok_or(NpuError::Bounds("tensor read overflow".into()))?;
                            if end > tensor.size {
                                return Err(NpuError::Bounds("tensor read outside tensor".into()));
                            }
                            let start = offset as usize;
                            let count = len as usize;
                            let mut out = vec![0u8; count];
                            let available = tensor.data.len().saturating_sub(start).min(count);
                            if available > 0 {
                                out[..available]
                                    .copy_from_slice(&tensor.data[start..start + available]);
                            }
                            let mut reply = encode_hex(&out).into_bytes();
                            reply.push(b'\n');
                            ctx.tensor_replies.push_back(reply);
                        }
                        "map" => {
                            let id: u32 = words
                                .next()
                                .and_then(|w| w.parse().ok())
                                .ok_or(NpuError::Protocol("bad tensor id".into()))?;
                            if words.next().is_some() {
                                return Err(NpuError::Protocol("trailing tensor map".into()));
                            }
                            if !ctx.tensors.contains_key(&id) {
                                return Err(NpuError::Ownership("tensor not owned".into()));
                            }
                            if !ctx.mappings.insert(id) {
                                return Err(NpuError::Ownership("tensor already mapped".into()));
                            }
                        }
                        "unmap" => {
                            let id: u32 = words
                                .next()
                                .and_then(|w| w.parse().ok())
                                .ok_or(NpuError::Protocol("bad tensor id".into()))?;
                            if words.next().is_some() {
                                return Err(NpuError::Protocol("trailing tensor unmap".into()));
                            }
                            if !ctx.mappings.remove(&id) {
                                return Err(NpuError::Ownership("tensor is not mapped".into()));
                            }
                        }
                        _ => return Err(NpuError::Protocol(format!("unknown tensor verb {verb}"))),
                    }
                }
                NpuNode::Submit => {
                    let model_id: u32 = match verb {
                        "submit" => words
                            .next()
                            .and_then(|w| w.parse().ok())
                            .ok_or(NpuError::Protocol("submit needs model id".into()))?,
                        _ => {
                            return Err(NpuError::Protocol(format!("unknown submit verb {verb}")));
                        }
                    };
                    let mut tensor_ids = Vec::new();
                    for word in words {
                        let id: u32 = word
                            .parse()
                            .map_err(|_| NpuError::Protocol("bad submit tensor id".into()))?;
                        if tensor_ids.len() >= MAX_NPU_SUBMIT_TENSORS {
                            return Err(NpuError::Bounds("too many tensors in submit".into()));
                        }
                        tensor_ids.push(id);
                    }
                    if state.fail_submit {
                        state.jobs_failed += 1;
                        return Err(NpuError::Device("mock NPU job failed".into()));
                    }
                    mock_submit(&mut state, ctx_id, model_id, &tensor_ids)?;
                }
                NpuNode::Fence => {
                    let target: u64 = match verb {
                        "wait" => match words.next() {
                            Some(word) => word
                                .parse()
                                .map_err(|_| NpuError::Protocol("bad fence id".into()))?,
                            None => {
                                let ctx = state
                                    .contexts
                                    .get(&ctx_id)
                                    .ok_or(NpuError::Ownership("no such npu context".into()))?;
                                ctx.last_fence()
                            }
                        },
                        _ => {
                            return Err(NpuError::Protocol(format!("unknown fence verb {verb}")));
                        }
                    };
                    if words.next().is_some() {
                        return Err(NpuError::Protocol("trailing fence wait".into()));
                    }
                    let ctx = state
                        .contexts
                        .get_mut(&ctx_id)
                        .ok_or(NpuError::Ownership("no such npu context".into()))?;
                    if target == 0 || !ctx.fences.contains_key(&target) {
                        return Err(NpuError::Protocol("fence has not been emitted".into()));
                    }
                    for (&fence, done) in ctx.fences.iter_mut() {
                        if fence <= target {
                            *done = true;
                        }
                    }
                }
            }
        }
        Ok(buf.len())
    }

    fn close(&mut self, fd: i32) {
        let mut state = self.state.borrow_mut();
        let Some(entry) = state.fds.remove(&fd) else { return };
        if let Some(ctx_id) = entry.clone_ctx {
            let still_open =
                state.fds.values().any(|other| other.node.is_some_and(|(id, _)| id == ctx_id));
            if !still_open && state.contexts.remove(&ctx_id).is_some() {
                state.contexts_drained += 1;
            }
        }
    }
}

fn mock_submit(
    state: &mut MockState,
    ctx_id: u32,
    model_id: u32,
    tensor_ids: &[u32],
) -> Result<(), NpuError> {
    let ctx =
        state.contexts.get(&ctx_id).ok_or(NpuError::Ownership("no such npu context".into()))?;
    let model = ctx.models.get(&model_id).ok_or(NpuError::Ownership("model not owned".into()))?;
    if model.data.len() as u64 != model.size {
        return Err(NpuError::Device("model is not fully loaded".into()));
    }
    let desc = NpuModelDesc::decode(&model.data)?;
    let mut inputs = Vec::with_capacity(tensor_ids.len());
    for &id in tensor_ids {
        if !ctx.mappings.contains(&id) {
            return Err(NpuError::Device("CPU-oracle mock: tensor is not mapped".into()));
        }
        let tensor = ctx.tensors.get(&id).ok_or(NpuError::Ownership("tensor not owned".into()))?;
        inputs.push((id, tensor.data.clone(), tensor.size));
    }
    let tensor_data = |index: usize| -> Result<Vec<u8>, NpuError> {
        inputs
            .get(index)
            .map(|entry| entry.1.clone())
            .ok_or_else(|| NpuError::Protocol("missing job tensor".into()))
    };
    let write_output = |state: &mut MockState, id: u32, bytes: &[u8]| -> Result<(), NpuError> {
        let ctx = state
            .contexts
            .get_mut(&ctx_id)
            .ok_or(NpuError::Ownership("no such npu context".into()))?;
        let tensor =
            ctx.tensors.get_mut(&id).ok_or(NpuError::Ownership("tensor not owned".into()))?;
        if bytes.len() as u64 > tensor.size {
            return Err(NpuError::Bounds("job output exceeds tensor".into()));
        }
        tensor.data = bytes.to_vec();
        Ok(())
    };
    let f32_vec = |bytes: &[u8]| -> Result<Vec<f32>, NpuError> {
        if !bytes.len().is_multiple_of(4) {
            return Err(NpuError::Protocol("f32 tensor has a partial element".into()));
        }
        Ok(bytes
            .chunks_exact(4)
            .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect())
    };
    let f32_bytes = |values: &[f32]| -> Vec<u8> {
        let mut out = Vec::with_capacity(values.len() * 4);
        for value in values {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out
    };
    let invalid = |error: String| NpuError::Device(error);
    match desc.op {
        NpuOp::RmsNorm => {
            if inputs.len() != 4 {
                return Err(NpuError::Protocol("rms_norm job needs 4 tensors".into()));
            }
            let input = f32_vec(&tensor_data(0)?)?;
            let weight = f32_vec(&tensor_data(1)?)?;
            let params = tensor_data(2)?;
            if params.len() < 4 {
                return Err(NpuError::Protocol("rms_norm params are short".into()));
            }
            let eps = f32::from_le_bytes([params[0], params[1], params[2], params[3]]);
            let out = CpuBackend
                .rms_norm(&input, &weight, eps)
                .map_err(|error| invalid(error.to_string()))?;
            write_output(state, inputs[3].0, &f32_bytes(&out))?;
        }
        NpuOp::MatVec => {
            if inputs.len() != 3 {
                return Err(NpuError::Protocol("matvec job needs 3 tensors".into()));
            }
            let weight = f32_vec(&tensor_data(0)?)?;
            let x = f32_vec(&tensor_data(1)?)?;
            let out = CpuBackend
                .matvec(&weight, desc.rows as usize, desc.cols as usize, &x)
                .map_err(|error| invalid(error.to_string()))?;
            write_output(state, inputs[2].0, &f32_bytes(&out))?;
        }
        NpuOp::Rope => {
            if inputs.len() != 2 {
                return Err(NpuError::Protocol("rope job needs 2 tensors".into()));
            }
            let mut x = f32_vec(&tensor_data(0)?)?;
            let params = tensor_data(1)?;
            if params.len() < 12 {
                return Err(NpuError::Protocol("rope params are short".into()));
            }
            let n_heads = u32::from_le_bytes([params[0], params[1], params[2], params[3]]) as usize;
            let pos = u32::from_le_bytes([params[4], params[5], params[6], params[7]]) as usize;
            let theta = f32::from_le_bytes([params[8], params[9], params[10], params[11]]);
            CpuBackend
                .rope(&mut x, n_heads, pos, theta)
                .map_err(|error| invalid(error.to_string()))?;
            write_output(state, inputs[0].0, &f32_bytes(&x))?;
        }
        NpuOp::Softmax => {
            if inputs.len() != 1 {
                return Err(NpuError::Protocol("softmax job needs 1 tensor".into()));
            }
            let mut x = f32_vec(&tensor_data(0)?)?;
            CpuBackend.softmax(&mut x).map_err(|error| invalid(error.to_string()))?;
            write_output(state, inputs[0].0, &f32_bytes(&x))?;
        }
        NpuOp::SiluMul => {
            if inputs.len() != 3 {
                return Err(NpuError::Protocol("silu_mul job needs 3 tensors".into()));
            }
            let gate = f32_vec(&tensor_data(0)?)?;
            let up = f32_vec(&tensor_data(1)?)?;
            let out =
                CpuBackend.silu_mul(&gate, &up).map_err(|error| invalid(error.to_string()))?;
            write_output(state, inputs[2].0, &f32_bytes(&out))?;
        }
        NpuOp::QuantizedDot => {
            if inputs.len() != 4 {
                return Err(NpuError::Protocol("quantized_dot job needs 4 tensors".into()));
            }
            let kind = TensorKind::from_type_id(u32::from(desc.kind))
                .ok_or_else(|| invalid("bad quantized kind".into()))?;
            let weight = tensor_data(0)?;
            let x = f32_vec(&tensor_data(1)?)?;
            let params = tensor_data(2)?;
            if params.len() < 4 {
                return Err(NpuError::Protocol("quantized_dot params are short".into()));
            }
            let row = u32::from_le_bytes([params[0], params[1], params[2], params[3]]) as usize;
            let matrix = QuantizedMatrix::new(kind, desc.rows as usize, desc.cols as usize, weight)
                .map_err(|error| invalid(error.to_string()))?;
            let act =
                QuantizedActivation::quantize(&x).map_err(|error| invalid(error.to_string()))?;
            let value =
                matrix.dot_row_activation(row, &act).map_err(|error| invalid(error.to_string()))?;
            write_output(state, inputs[3].0, &value.to_le_bytes())?;
        }
        NpuOp::MatVecQuantized => {
            if inputs.len() != 3 {
                return Err(NpuError::Protocol("matvec_quantized job needs 3 tensors".into()));
            }
            let kind = TensorKind::from_type_id(u32::from(desc.kind))
                .ok_or_else(|| invalid("bad quantized kind".into()))?;
            let weight = tensor_data(0)?;
            let x = f32_vec(&tensor_data(1)?)?;
            let matrix = QuantizedMatrix::new(kind, desc.rows as usize, desc.cols as usize, weight)
                .map_err(|error| invalid(error.to_string()))?;
            let out =
                matvec_quantized_scalar(&matrix, &x).map_err(|error| invalid(error.to_string()))?;
            write_output(state, inputs[2].0, &f32_bytes(&out))?;
        }
    }
    let ctx =
        state.contexts.get_mut(&ctx_id).ok_or(NpuError::Ownership("no such npu context".into()))?;
    let fence = ctx.next_fence;
    ctx.next_fence += 1;
    ctx.fences.insert(fence, false);
    ctx.submit_replies.push_back(format!("{fence}\n").into_bytes());
    state.jobs_submitted += 1;
    state.jobs_completed += 1;
    state.submit_batch_sizes.push(tensor_ids.len());
    Ok(())
}

fn client_with_mock() -> (NpuClient<FsNpuTransport<MockFs>>, Rc<RefCell<MockState>>) {
    let mock = MockFs::new();
    let state = mock.handle();
    let client = NpuClient::open(FsNpuTransport::new(mock)).expect("open mock NPU");
    (client, state)
}

#[test]
fn transport_protocol_encodes_and_decodes_compute_commands() {
    assert_eq!(encode_model_create(7, 24), "create 7 24\n");
    assert_eq!(encode_model_load(7, &[0xde, 0xad]), "load 7 dead\n");
    assert_eq!(encode_model_free(7), "free 7\n");
    assert_eq!(encode_tensor_alloc(3, 64), "alloc 3 64\n");
    assert_eq!(encode_tensor_free(3), "free 3\n");
    assert_eq!(encode_tensor_write(3, 12, &[1, 2, 255]), "write 3 12 0102ff\n");
    assert_eq!(encode_tensor_read(3, 4, 8), "read 3 4 8\n");
    assert_eq!(encode_tensor_map(3), "map 3\n");
    assert_eq!(encode_tensor_unmap(3), "unmap 3\n");
    assert_eq!(encode_submit(2, &[4, 5, 6]).unwrap(), "submit 2 4 5 6\n");
    assert_eq!(encode_submit(2, &[]).unwrap(), "submit 2\n");
    assert_eq!(encode_fence_wait(9).unwrap(), "wait 9\n");
    assert!(encode_fence_wait(0).is_err());
    assert_eq!(encode_ctl_drain(), "drain\n");
    let many = vec![1u32; MAX_NPU_SUBMIT_TENSORS + 1];
    assert!(encode_submit(2, &many).is_err());

    assert_eq!(encode_hex(&[0x00, 0xab, 0xff]), "00abff");
    assert_eq!(decode_hex("00ABff\n").unwrap(), vec![0x00, 0xab, 0xff]);
    assert!(decode_hex("abc").is_err());
    assert!(decode_hex("zz").is_err());

    assert_eq!(
        parse_info("npu compute-only cores 3 max_model 67108864 max_tensor 100\n").unwrap(),
        NpuInfo { cores: 3, max_model_bytes: 67_108_864, max_tensor_bytes: 100 }
    );
    assert!(parse_info("gpu").is_err());
    assert!(parse_info("npu compute-only cores x max_model 1 max_tensor 1").is_err());

    let stats = parse_stats(
        "jobs_submitted 9 jobs_completed 8 jobs_failed 1 contexts_drained 2 contexts_cancelled 3\n",
    )
    .unwrap();
    assert_eq!(stats.jobs_submitted, 9);
    assert_eq!(stats.jobs_completed, 8);
    assert_eq!(stats.jobs_failed, 1);
    assert_eq!(stats.contexts_drained, 2);
    assert_eq!(stats.contexts_cancelled, 3);
    assert!(parse_stats("jobs_submitted 1").is_err());
    assert!(parse_stats("unknown 1 jobs_submitted 1 jobs_completed 1 jobs_failed 1 contexts_drained 1 contexts_cancelled 1").is_err());

    let desc = NpuModelDesc::f32(NpuOp::MatVec, 4, 8).unwrap();
    let bytes = desc.encode();
    assert_eq!(bytes.len(), NPU_MODEL_DESC_BYTES);
    assert_eq!(NpuModelDesc::decode(&bytes).unwrap(), desc);
    let mut bad = bytes;
    bad[0] ^= 0xff;
    assert!(NpuModelDesc::decode(&bad).is_err());
    let quant = NpuModelDesc::quantized(NpuOp::MatVecQuantized, TensorKind::Q8_0, 2, 64).unwrap();
    assert_eq!(NpuModelDesc::decode(&quant.encode()).unwrap(), quant);
    assert!(NpuModelDesc::quantized(NpuOp::MatVecQuantized, TensorKind::F32, 2, 64).is_err());
    assert!(NpuModelDesc::f32(NpuOp::MatVec, 0, 8).is_err());

    let names: Vec<&str> = NpuNode::ALL.iter().map(|node| node.name()).collect();
    assert_eq!(names, vec!["ctl", "info", "model", "tensor", "submit", "fence", "stats"]);
    for forbidden in [
        "draw", "render", "present", "scanout", "blit", "bind-gpu", "mode", "edid", "damage",
        "display", "venus",
    ] {
        assert!(NpuNode::from_name(forbidden.as_bytes()).is_none(), "{forbidden}");
    }
}

#[test]
fn transport_client_round_trips_models_tensors_fences_and_bounds() {
    let (mut client, state) = client_with_mock();
    assert_eq!(client.ctx_id(), 1);
    assert_eq!(
        client.info(),
        NpuInfo {
            cores: 3,
            max_model_bytes: MAX_NPU_MODEL_BYTES,
            max_tensor_bytes: MAX_NPU_TENSOR_BYTES,
        }
    );

    // Models and tensors are owned by id and bounded.
    assert!(client.create_model(0, 24).is_err());
    assert!(client.create_model(1, 0).is_err());
    assert!(client.create_model(1, MAX_NPU_MODEL_BYTES + 1).is_err());
    client.create_model(1, 24).unwrap();
    assert!(client.create_model(1, 24).is_err());
    let desc = NpuModelDesc::f32(NpuOp::RmsNorm, 0, 0).unwrap();
    assert!(client.load_model(1, &desc.encode()[..10]).is_ok());
    assert!(client.load_model(1, &desc.encode()).is_err(), "model load exceeds size");
    assert!(client.load_model(99, &desc.encode()).is_err());
    client.unload_model(1).unwrap();
    assert!(client.unload_model(1).is_err());
    client.create_model(1, desc.encode().len() as u64).unwrap();
    client.load_model(1, &desc.encode()).unwrap();

    assert!(client.alloc_tensor(0, 4).is_err());
    assert!(client.alloc_tensor(1, 0).is_err());
    assert!(client.alloc_tensor(1, MAX_NPU_TENSOR_BYTES + 1).is_err());
    client.alloc_tensor(1, 16).unwrap();
    assert!(client.alloc_tensor(1, 16).is_err());
    assert!(client.write_tensor(1, u64::MAX - 2, &[1, 2, 3, 4]).is_err());
    assert!(client.write_tensor(1, 13, &[1, 2, 3, 4]).is_err());
    assert!(client.write_tensor(99, 0, &[1]).is_err());
    client.write_tensor(1, 0, &[1, 2, 3, 4]).unwrap();
    client.write_tensor(1, 4, &[5, 6, 7, 8]).unwrap();
    assert_eq!(client.read_tensor(1, 0, 8).unwrap(), vec![1, 2, 3, 4, 5, 6, 7, 8]);
    assert!(client.read_tensor(1, 0, 0).is_err());
    assert!(client.read_tensor(1, 12, 8).is_err());
    assert!(client.read_tensor(1, 0, MAX_NPU_TENSOR_LOAD_BYTES as u64 + 1).is_err());
    client.map_tensor(1).unwrap();
    assert!(client.map_tensor(1).is_err());
    client.unmap_tensor(1).unwrap();
    assert!(client.unmap_tensor(1).is_err());

    // Tensor total is bounded to 256 MiB even if the per-tensor limit allows 64 MiB.
    for id in 2..=4 {
        client.alloc_tensor(id, MAX_NPU_TENSOR_BYTES).unwrap();
    }
    assert!(client.alloc_tensor(5, MAX_NPU_TENSOR_BYTES).is_err());
    let _ = MAX_NPU_TENSOR_TOTAL_BYTES;

    // Submit requires a fully loaded model and owned tensors.
    assert!(client.submit(1, &[99]).is_err());
    assert!(client.submit(99, &[1]).is_err());
    assert!(client.submit(1, &[1u32; MAX_NPU_SUBMIT_TENSORS + 1]).is_err());
    client.alloc_tensor(20, 16).unwrap();
    client.write_tensor(20, 0, &[0u8; 16]).unwrap();
    client.alloc_tensor(21, 16).unwrap();
    client.write_tensor(21, 0, &[0u8; 16]).unwrap();
    client.alloc_tensor(22, 16).unwrap();
    client.alloc_tensor(23, 4).unwrap();
    client.write_tensor(23, 0, &1e-5f32.to_le_bytes()).unwrap();
    // RmsNorm model metadata expects 4 tensors: input, weight, params, output.
    for id in [20, 21, 22, 23] {
        client.map_tensor(id).unwrap();
    }
    let fence = client.submit(1, &[20, 21, 23, 22]).unwrap();
    assert!(fence > 0);
    client.wait_fence(fence).unwrap();
    let bytes = client.read_tensor(22, 0, 16).unwrap();
    assert_eq!(bytes, vec![0u8; 16]);
    assert!(client.wait_fence(999).is_err());
    let stats = client.stats().unwrap();
    assert_eq!(stats.jobs_submitted, 1);
    assert_eq!(stats.jobs_completed, 1);
    client.drain().unwrap();
    assert!(state.borrow().contexts_drained >= 1);

    let stats: RknnStats = RknnStats::default();
    assert_eq!(stats.dispatches, 0);
}

#[test]
fn transport_rejects_unavailable_and_only_opens_compute_paths() {
    let mock = MockFs::new();
    let handle = mock.handle();
    let transport = FsNpuTransport::new(mock);
    let mut client = NpuClient::open(transport).unwrap();
    client.create_model(1, 24).unwrap();
    client.alloc_tensor(2, 8).unwrap();
    client.write_tensor(2, 0, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
    let state = handle.borrow();
    assert!(state.paths.iter().any(|path| path.ends_with("/clone")));
    assert!(state.paths.iter().any(|path| path.ends_with("/info")));
    assert!(state.paths.iter().all(|path| {
        let rest = path.split("/npu/").nth(1).unwrap_or("");
        rest == "clone"
            || rest.split('/').count() == 2
                && rest
                    .split('/')
                    .nth(1)
                    .is_some_and(|name| NpuNode::from_name(name.as_bytes()).is_some())
    }));
    for path in &state.paths {
        assert!(!path.contains("gpu/") || path.contains("/dev/gpu/npu"), "{path}");
    }

    let unavailable = MockFs::new();
    unavailable.handle().borrow_mut().available = false;
    let error = NpuClient::open(FsNpuTransport::new(unavailable)).err().expect("unavailable");
    assert!(matches!(error, NpuError::Unavailable), "{error:?}");
    let unavailable = MockFs::new();
    unavailable.handle().borrow_mut().available = false;
    assert!(RknnBackend::new(FsNpuTransport::new(unavailable)).is_err());
}

#[test]
fn rknn_backend_keeps_stage_models_and_weights_resident_across_tokens() {
    let config = tiny_config();
    let model = Arc::new(ModelWeights::synthetic(config, 0x1234).unwrap());
    let mock = MockFs::new();
    let state = mock.handle();
    let backend = RknnBackend::new(FsNpuTransport::new(mock)).unwrap();
    let mut pipeline = Pipeline::single(Arc::clone(&model), Box::new(backend)).unwrap();

    let after_prepare = {
        let state = state.borrow();
        assert!(state.model_creates > 0, "stage model descriptors are loaded");
        assert!(state.tensor_allocs >= 4, "weights and scratch tensors are allocated");
        let weight_writes: BTreeMap<u32, usize> = state
            .tensor_writes
            .iter()
            .filter(|((_, _), count)| **count > 0)
            .map(|((_, id), count)| (*id, *count))
            .collect();
        assert!(!weight_writes.is_empty(), "stage weights were uploaded once");
        assert!(weight_writes.values().all(|count| *count == 1));
        (state.model_creates, state.model_loads, state.tensor_allocs, weight_writes)
    };

    let prompt = vec![1u32, 2, 3];
    let expected = {
        let mut cpu = Pipeline::single(Arc::clone(&model), Box::new(CpuBackend)).unwrap();
        cpu.logits_for(&prompt).unwrap()
    };
    let actual = pipeline.logits_for(&prompt).unwrap();
    assert_eq!(bits(&actual), bits(&expected));

    // More token steps must not create/load models, allocate tensors, or
    // rewrite the resident weight tensors.
    let mut next = 4u32;
    for _ in 0..3 {
        let logits = pipeline.forward(next).unwrap();
        assert_eq!(logits.len(), config.vocab);
        assert!(logits.iter().all(|value| value.is_finite()));
        next += 1;
    }

    let state = state.borrow();
    assert_eq!(state.model_creates, after_prepare.0);
    assert_eq!(state.model_loads, after_prepare.1);
    assert_eq!(state.tensor_allocs, after_prepare.2);
    for (id, count) in &after_prepare.3 {
        let entries = state
            .tensor_writes
            .iter()
            .filter(|((_, tensor_id), _)| tensor_id == id)
            .map(|(_, count)| *count)
            .sum::<usize>();
        assert_eq!(entries, *count, "weight tensor {id} was rewritten");
    }
}

#[test]
fn rknn_backend_submits_bounded_stage_jobs_far_fewer_than_rows() {
    let config = tiny_config();
    let model = Arc::new(ModelWeights::synthetic(config, 0xbeef).unwrap());
    let mock = MockFs::new();
    let state = mock.handle();
    let backend = RknnBackend::new(FsNpuTransport::new(mock)).unwrap();
    let mut pipeline = Pipeline::single(model, Box::new(backend)).unwrap();

    let tokens = vec![1u32, 2, 3, 4];
    let logits = pipeline.logits_for(&tokens).unwrap();
    assert_eq!(logits.len(), config.vocab);

    let kv_dim = config.n_kv_heads * (config.hidden / config.n_heads);
    let rows_per_layer =
        config.hidden + kv_dim + kv_dim + config.hidden + config.ffn + config.ffn + config.hidden;
    let rows = tokens.len() * (config.n_layers * rows_per_layer + config.vocab);

    let per_layer = 2 + 7 + 2 + config.n_heads + 1;
    let expected_ops = tokens.len() as u64 * (config.n_layers as u64 * per_layer as u64 + 2);
    let state = state.borrow();
    assert_eq!(state.jobs_failed, 0);
    assert_eq!(state.jobs_submitted, expected_ops, "every stage op uses one bounded job");
    assert!(state.jobs_submitted > 0);
    assert!(
        state.jobs_submitted * 4 < rows as u64,
        "jobs {} should be far fewer than rows {}",
        state.jobs_submitted,
        rows
    );
    let max_batch = state.submit_batch_sizes.iter().copied().max().unwrap_or(0);
    assert!(max_batch <= MAX_NPU_SUBMIT_TENSORS);
    assert!(state.submit_batch_sizes.iter().all(|size| *size >= 1));
}

#[test]
fn rknn_backend_matches_cpu_for_dense_and_quantized_models() {
    for kind in [None, Some(TensorKind::Q8_0), Some(TensorKind::Q4_0)] {
        let config = TinyLlama {
            layers: 2,
            heads: 2,
            kv_heads: 1,
            hidden: 32,
            ffn: 64,
            vocab: 8,
            max_seq: 8,
        };
        let bytes = llama_builder(config, 0x7777, kind).build();
        let weights = Arc::new(ModelWeights::from_gguf(&GgufFile::parse(&bytes).unwrap()).unwrap());
        let mut cpu = Pipeline::single(Arc::clone(&weights), Box::new(CpuBackend)).unwrap();
        let mock = MockFs::new();
        let state = mock.handle();
        let backend = RknnBackend::new(FsNpuTransport::new(mock)).unwrap();
        let mut rknn = Pipeline::single(weights, Box::new(backend)).unwrap();
        let prompt = vec![1u32, 3, 5];
        let expected = cpu.logits_for(&prompt).unwrap();
        let actual = rknn.logits_for(&prompt).unwrap();
        assert_eq!(bits(&actual), bits(&expected), "kind {kind:?}");
        let state = state.borrow();
        assert_eq!(state.jobs_failed, 0);
        assert!(state.jobs_submitted > 0);
    }
}

#[test]
fn rknn_backend_matches_cpu_for_q4_k_models() {
    let config =
        TinyLlama { layers: 1, heads: 2, kv_heads: 1, hidden: 256, ffn: 256, vocab: 8, max_seq: 8 };
    let bytes = quantized_llama(config, 0x4b4b, TensorKind::Q4_K).build();
    let weights = Arc::new(ModelWeights::from_gguf(&GgufFile::parse(&bytes).unwrap()).unwrap());
    let mut cpu = Pipeline::single(Arc::clone(&weights), Box::new(CpuBackend)).unwrap();
    let mock = MockFs::new();
    let state = mock.handle();
    let backend = RknnBackend::new(FsNpuTransport::new(mock)).unwrap();
    let mut rknn = Pipeline::single(weights, Box::new(backend)).unwrap();
    let prompt = vec![1u32, 2];
    let expected = cpu.logits_for(&prompt).unwrap();
    let actual = rknn.logits_for(&prompt).unwrap();
    assert_eq!(bits(&actual), bits(&expected));
    let state = state.borrow();
    assert_eq!(state.jobs_failed, 0);
    assert!(state.jobs_submitted > 0);
}

#[test]
fn rknn_backend_methods_match_the_reference_and_count_fallbacks() {
    let config = tiny_config();
    let model = Arc::new(ModelWeights::synthetic(config, 0x55aa).unwrap());
    let view = model.stage_view(r9_infer::pipeline::StageRange::whole(config.n_layers)).unwrap();
    let mock = MockFs::new();
    let state = mock.handle();
    let mut backend = RknnBackend::with_fallback(FsNpuTransport::new(mock), CpuBackend).unwrap();
    backend.prepare_stage(&view).unwrap();
    let mut cpu = CpuBackend;

    let layer = &model.layers[0];
    let x: Vec<f32> = (0..config.hidden).map(|index| (index as f32 - 3.0) * 0.125).collect();
    let gain = &layer.attn_norm;
    assert_eq!(
        bits(&backend.rms_norm(&x, gain, config.norm_eps).unwrap()),
        bits(&cpu.rms_norm(&x, gain, config.norm_eps).unwrap())
    );

    let weight = &layer.attn_q;
    assert_eq!(
        bits(&backend.matvec(weight, config.hidden, config.hidden, &x).unwrap()),
        bits(&cpu.matvec(weight, config.hidden, config.hidden, &x).unwrap())
    );

    let mut left = x.clone();
    let mut right = x.clone();
    backend.rope(&mut left, config.n_heads, 7, config.rope_theta).unwrap();
    cpu.rope(&mut right, config.n_heads, 7, config.rope_theta).unwrap();
    assert_eq!(bits(&left), bits(&right));

    let mut left = vec![0.5f32, -1.0, 2.0, 0.25];
    let mut right = left.clone();
    backend.softmax(&mut left).unwrap();
    cpu.softmax(&mut right).unwrap();
    assert_eq!(bits(&left), bits(&right));

    let gate: Vec<f32> = (0..config.ffn).map(|index| (index as f32 - 7.0) * 0.1).collect();
    let up: Vec<f32> = (0..config.ffn).map(|index| (index as f32 - 2.0) * 0.2).collect();
    assert_eq!(
        bits(&backend.silu_mul(&gate, &up).unwrap()),
        bits(&cpu.silu_mul(&gate, &up).unwrap())
    );

    let before = backend.stats();
    assert!(before.stage_prepared);
    assert!(before.models_loaded > 0);
    assert!(before.resident_weights > 0);
    assert!(before.resident_weight_bytes > 0);
    assert_eq!(before.fallbacks, 0);
    assert_eq!(before.npu_errors, 0);
    assert!(before.dispatches >= 5);
    assert!(before.staged_bytes > 0);
    assert_eq!(backend.name(), "rknn");
    assert_eq!(backend.kernel(), r9_infer::BackendKernel::RknnRocket);
    assert_eq!(backend.dispatches(), backend.stats().dispatches);
    assert_eq!(backend.fallbacks(), 0);
    assert_eq!(backend.staged_bytes(), backend.stats().staged_bytes);
    assert_eq!(
        state.borrow().commands.iter().filter(|(node, _)| *node == NpuNode::Submit).count() as u64,
        backend.stats().dispatches
    );

    // Quantized weights resident in a quantized model can be offloaded too.
    let qconfig =
        TinyLlama { layers: 2, heads: 2, kv_heads: 1, hidden: 32, ffn: 64, vocab: 8, max_seq: 8 };
    let qbytes = quantized_llama(qconfig, 0x51ee, TensorKind::Q8_0).build();
    let qmodel = Arc::new(ModelWeights::from_gguf(&GgufFile::parse(&qbytes).unwrap()).unwrap());
    let qview = qmodel.stage_view(r9_infer::pipeline::StageRange::whole(qconfig.layers)).unwrap();
    let mock = MockFs::new();
    let mut qbackend = RknnBackend::with_fallback(FsNpuTransport::new(mock), CpuBackend).unwrap();
    qbackend.prepare_stage(&qview).unwrap();
    let qmatrix = qmodel.quantized.as_ref().unwrap().layers[0].attn_q.as_ref().unwrap();
    let xq: Vec<f32> =
        (0..qmatrix.cols()).map(|index| ((index * 13 % 23) as f32 - 11.0) * 0.05).collect();
    let expected = cpu.matvec_quantized(qmatrix, &xq).unwrap();
    let actual = qbackend.matvec_quantized(qmatrix, &xq).unwrap();
    assert_eq!(bits(&actual), bits(&expected));
    let row = qmatrix.rows() - 1;
    let expected_dot = cpu.quantized_dot(qmatrix, row, &xq).unwrap();
    let actual_dot = qbackend.quantized_dot(qmatrix, row, &xq).unwrap();
    assert_eq!(actual_dot.to_bits(), expected_dot.to_bits());
    assert_eq!(qbackend.stats().fallbacks, 0);
    assert!(qbackend.stats().dispatches >= 2);

    // An unprepared weight slice cannot be offloaded and counts a fallback.
    let loose = vec![1.0f32, 2.0, 3.0, 4.0];
    let input = vec![0.5f32, -0.5];
    assert_eq!(
        bits(&backend.matvec(&loose, 2, 2, &input).unwrap()),
        bits(&cpu.matvec(&loose, 2, 2, &input).unwrap())
    );
    assert_eq!(backend.stats().fallbacks, 1);
}

#[test]
fn rknn_backend_falls_back_on_npu_errors_and_recovers() {
    let config = tiny_config();
    let model = Arc::new(ModelWeights::synthetic(config, 0x2468).unwrap());
    let view = model.stage_view(r9_infer::pipeline::StageRange::whole(config.n_layers)).unwrap();
    let mock = MockFs::new();
    let state = mock.handle();
    let mut backend = RknnBackend::with_fallback(FsNpuTransport::new(mock), CpuBackend).unwrap();
    backend.prepare_stage(&view).unwrap();
    let mut cpu = CpuBackend;

    let weight = &model.layers[0].attn_q;
    let x: Vec<f32> = (0..config.hidden).map(|index| (index as f32 - 3.0) * 0.125).collect();
    state.borrow_mut().fail_submit = true;
    let expected = cpu.matvec(weight, config.hidden, config.hidden, &x).unwrap();
    let actual = backend.matvec(weight, config.hidden, config.hidden, &x).unwrap();
    assert_eq!(bits(&actual), bits(&expected));
    let stats = backend.stats();
    assert_eq!(stats.fallbacks, 1);
    assert!(stats.npu_errors >= 1);
    assert_eq!(stats.dispatches, 0);

    state.borrow_mut().fail_submit = false;
    let actual = backend.matvec(weight, config.hidden, config.hidden, &x).unwrap();
    assert_eq!(bits(&actual), bits(&expected));
    assert_eq!(backend.stats().dispatches, 1);
    assert_eq!(backend.stats().fallbacks, 1);
    let _ = &state;

    // A whole pipeline also stays numerically correct when every job errors.
    state.borrow_mut().fail_submit = true;
    let mock = MockFs::new();
    let pipeline_state = mock.handle();
    let backend = RknnBackend::with_fallback(FsNpuTransport::new(mock), CpuBackend).unwrap();
    let mut pipeline = Pipeline::single(Arc::clone(&model), Box::new(backend)).unwrap();
    pipeline_state.borrow_mut().fail_submit = true;
    let expected_pipeline = {
        let mut reference = Pipeline::single(Arc::clone(&model), Box::new(CpuBackend)).unwrap();
        reference.logits_for(&[1, 2]).unwrap()
    };
    let actual_pipeline = pipeline.logits_for(&[1, 2]).unwrap();
    assert_eq!(bits(&actual_pipeline), bits(&expected_pipeline));
    assert!(pipeline_state.borrow().jobs_failed > 0);
}

#[test]
fn rknn_backend_respects_bounded_tensor_limits_with_fallback() {
    let config = tiny_config();
    let model = Arc::new(ModelWeights::synthetic(config, 0x1357).unwrap());
    let mock = MockFs::with_info(NpuInfo {
        cores: 3,
        max_model_bytes: MAX_NPU_MODEL_BYTES,
        max_tensor_bytes: 64,
    });
    let state = mock.handle();
    let backend = RknnBackend::with_fallback(FsNpuTransport::new(mock), CpuBackend).unwrap();
    let mut pipeline = Pipeline::single(Arc::clone(&model), Box::new(backend)).unwrap();
    let mut cpu = Pipeline::single(model, Box::new(CpuBackend)).unwrap();
    let expected = cpu.logits_for(&[1, 2]).unwrap();
    let actual = pipeline.logits_for(&[1, 2]).unwrap();
    assert_eq!(bits(&actual), bits(&expected));
    let state = state.borrow();
    assert!(state.jobs_submitted > 0);
    // Every resident tensor stays within the 64-byte bound reported by the device.
    assert!(
        state
            .contexts
            .values()
            .flat_map(|ctx| ctx.tensors.values())
            .all(|tensor| tensor.size <= 64)
    );
}

#[test]
fn npu_contexts_keep_models_and_tensors_owned_per_context() {
    let mock = MockFs::new();
    let state = mock.handle();
    let mut first = NpuClient::open(FsNpuTransport::new(mock.clone())).unwrap();
    let mut second = NpuClient::open(FsNpuTransport::new(mock)).unwrap();
    assert_eq!(first.ctx_id(), 1);
    assert_eq!(second.ctx_id(), 2);
    first.create_model(1, 24).unwrap();
    second.create_model(1, 24).unwrap();
    first.alloc_tensor(1, 4).unwrap();
    second.alloc_tensor(1, 4).unwrap();
    first.write_tensor(1, 0, &[1, 2, 3, 4]).unwrap();
    second.write_tensor(1, 0, &[9, 8, 7, 6]).unwrap();
    assert_eq!(first.read_tensor(1, 0, 4).unwrap(), vec![1, 2, 3, 4]);
    assert_eq!(second.read_tensor(1, 0, 4).unwrap(), vec![9, 8, 7, 6]);
    first.free_tensor(1).unwrap();
    assert!(first.free_tensor(1).is_err());
    assert_eq!(second.read_tensor(1, 0, 4).unwrap(), vec![9, 8, 7, 6]);
    drop(first);
    drop(second);
    let state = state.borrow();
    assert!(state.contexts.is_empty());
    assert!(state.contexts_drained >= 2);
}

#[test]
fn rknn_fallback_selects_neon_on_aarch64_and_scalar_elsewhere() {
    let fallback = r9_infer::rknn::RknnFallback::default();
    #[cfg(target_arch = "aarch64")]
    assert_eq!(fallback.name(), "neon");
    #[cfg(not(target_arch = "aarch64"))]
    assert_eq!(fallback.name(), "cpu");
}

#[test]
fn native_backend_stays_on_the_host_fallback_without_a_live_npu() {
    let backend = native_backend();
    assert_ne!(backend.name(), "rknn");
    assert_eq!(backend.name(), NativeBackend::default().name());
    assert!(live_backend().is_none());
}

#[test]
fn rknn_code_has_no_display_presenter_or_venus_references() {
    for source in [include_str!("../src/npu.rs"), include_str!("../src/rknn.rs")] {
        let lower = source.to_ascii_lowercase();
        for token in [
            "scenepresenter",
            "devdraw",
            "hostblit",
            "framebuffer2d",
            "venus",
            "scanout",
            "damage",
            "edid",
            "bind-gpu",
            "bind_gpu",
            "blit",
            "present",
            "render",
        ] {
            assert!(!lower.contains(token), "found forbidden token {token}");
        }
        for word in source.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            if word == "Display" {
                continue;
            }
            let lower = word.to_ascii_lowercase();
            assert!(!matches!(lower.as_str(), "rio" | "draw" | "display"), "found {word}");
        }
    }
}

#[test]
fn rknn_pipeline_mock_issues_only_compute_operations() {
    let config = tiny_config();
    let model = Arc::new(ModelWeights::synthetic(config, 0x0bad_f0ad).unwrap());
    let mock = MockFs::new();
    let state = mock.handle();
    let backend = RknnBackend::new(FsNpuTransport::new(mock)).unwrap();
    let mut pipeline = Pipeline::single(model, Box::new(backend)).unwrap();
    let logits = pipeline.logits_for(&[1, 2, 3]).unwrap();
    assert!(logits.iter().all(|value| value.is_finite()));
    let state = state.borrow();
    for (node, command) in &state.commands {
        assert!(NpuNode::ALL.contains(node));
        let verb = command.split_ascii_whitespace().next().unwrap_or("");
        for forbidden in [
            "draw", "render", "present", "scanout", "blit", "bind-gpu", "bind_gpu", "mode", "edid",
            "damage", "display", "venus",
        ] {
            assert!(!verb.eq_ignore_ascii_case(forbidden), "forbidden verb {verb}");
        }
    }
    let nodes: BTreeSet<&str> = state.commands.iter().map(|(node, _)| node.name()).collect();
    assert!(nodes.is_subset(&NpuNode::ALL.iter().map(|node| node.name()).collect()));
    assert!(state.paths.iter().all(|path| {
        let rest = path.split("/npu/").nth(1).unwrap_or("");
        rest == "clone"
            || (rest.split('/').count() == 2
                && rest
                    .split('/')
                    .nth(1)
                    .is_some_and(|name| NpuNode::from_name(name.as_bytes()).is_some()))
    }));
}

// ---------------------------------------------------------------------------
// N0 cross-layer integration test: RknnBackend -> devnpu -> RocketNpu.
// Host mocks only; this is CPU/host evidence, never physical NPU evidence.
// ---------------------------------------------------------------------------

use drivers::npu::rocket::{
    PC_INTERRUPT_DPU_0, PC_INTERRUPT_RAW_STATUS, PC_OPERATION_ENABLE, PC_VERSION, PC_VERSION_NUM,
    ROCKET_IMAGE_FIXUP_BYTES, ROCKET_IMAGE_HEADER_BYTES, RocketBlock, RocketConfig, RocketDma,
    RocketIommu, RocketNpu, RocketPlatform, RocketRegisterImage, RocketRegs, RocketTensorFixup,
};
use r9_infer::npu::NpuHandle;
use r9_infer::pipeline::StageRange;

#[derive(Clone)]
struct RocketMockRegs {
    enabled: Rc<RefCell<Vec<bool>>>,
}

impl RocketMockRegs {
    fn new(cores: usize) -> Self {
        Self { enabled: Rc::new(RefCell::new(vec![false; cores])) }
    }
}

impl RocketRegs for RocketMockRegs {
    fn core_count(&self) -> usize {
        self.enabled.borrow().len()
    }

    fn read32(&self, core: usize, block: RocketBlock, off: usize) -> u32 {
        match (block, off) {
            (RocketBlock::Pc, PC_VERSION) => 1,
            (RocketBlock::Pc, PC_VERSION_NUM) => 0,
            (RocketBlock::Pc, PC_INTERRUPT_RAW_STATUS) => {
                if self.enabled.borrow()[core] {
                    PC_INTERRUPT_DPU_0
                } else {
                    0
                }
            }
            _ => 0,
        }
    }

    fn write32(&self, core: usize, block: RocketBlock, off: usize, val: u32) {
        if block == RocketBlock::Pc && off == PC_OPERATION_ENABLE {
            self.enabled.borrow_mut()[core] = val & 1 != 0;
        }
    }
}

#[derive(Clone)]
struct RocketMockDma {
    state: Rc<RefCell<RocketMockDmaState>>,
}

struct RocketMockDmaState {
    base: u64,
    data: Vec<u8>,
    next: usize,
}

impl RocketMockDma {
    fn new(len: usize) -> Self {
        Self {
            state: Rc::new(RefCell::new(RocketMockDmaState {
                base: 0x2000_0000,
                data: vec![0u8; len],
                next: 0,
            })),
        }
    }

    fn read_u64(&self, addr: u64) -> u64 {
        let state = self.state.borrow();
        let off = (addr - state.base) as usize;
        u64::from_le_bytes(state.data[off..off + 8].try_into().unwrap())
    }
}

impl RocketDma for RocketMockDma {
    fn alloc(&mut self, len: usize, align: usize) -> Result<u64, &'static str> {
        if len == 0 || len % 4096 != 0 {
            return Err("mock dma: bad alloc");
        }
        let mut state = self.state.borrow_mut();
        let align = align.max(1);
        let start = (state.next + align - 1) & !(align - 1);
        let end = start.checked_add(len).ok_or("mock dma: overflow")?;
        if end > state.data.len() {
            return Err("mock dma: out of memory");
        }
        state.next = end;
        Ok(state.base + start as u64)
    }

    fn free(&mut self, _addr: u64, _len: usize) {}

    fn write(&mut self, addr: u64, offset: usize, data: &[u8]) -> Result<(), &'static str> {
        let mut state = self.state.borrow_mut();
        let start = (addr - state.base) as usize + offset;
        let end = start.checked_add(data.len()).ok_or("mock dma: overflow")?;
        if end > state.data.len() {
            return Err("mock dma: write range");
        }
        state.data[start..end].copy_from_slice(data);
        Ok(())
    }

    fn read(&mut self, addr: u64, offset: usize, out: &mut [u8]) -> Result<(), &'static str> {
        let state = self.state.borrow();
        let start = (addr - state.base) as usize + offset;
        let end = start.checked_add(out.len()).ok_or("mock dma: overflow")?;
        if end > state.data.len() {
            return Err("mock dma: read range");
        }
        out.copy_from_slice(&state.data[start..end]);
        Ok(())
    }

    fn zero(&mut self, addr: u64, len: usize) -> Result<(), &'static str> {
        let mut state = self.state.borrow_mut();
        let start = (addr - state.base) as usize;
        let end = start.checked_add(len).ok_or("mock dma: overflow")?;
        if end > state.data.len() {
            return Err("mock dma: zero range");
        }
        state.data[start..end].fill(0);
        Ok(())
    }

    fn sync_for_device(&mut self, _addr: u64, _len: usize) {}
    fn sync_for_cpu(&mut self, _addr: u64, _len: usize) {}
}

#[derive(Clone)]
struct RocketMockIommu {
    state: Rc<RefCell<RocketMockIommuState>>,
}

struct RocketMockIommuState {
    domains: BTreeMap<u32, Vec<(u64, u64)>>,
    next_domain: u32,
    next_iova: u64,
    attached: Vec<Option<u32>>,
}

impl RocketMockIommu {
    fn new(cores: usize) -> Self {
        Self {
            state: Rc::new(RefCell::new(RocketMockIommuState {
                domains: BTreeMap::new(),
                next_domain: 1,
                next_iova: 0x4000_0000,
                attached: vec![None; cores],
            })),
        }
    }

    fn active_maps(&self) -> Vec<(u64, u64)> {
        self.state.borrow().domains.values().flat_map(|maps| maps.iter().copied()).collect()
    }

    fn domain_count(&self) -> usize {
        self.state.borrow().domains.len()
    }
}

impl RocketIommu for RocketMockIommu {
    fn create_domain(&mut self) -> Result<u32, &'static str> {
        let mut state = self.state.borrow_mut();
        let id = state.next_domain;
        state.next_domain += 1;
        state.domains.insert(id, Vec::new());
        Ok(id)
    }

    fn destroy_domain(&mut self, domain: u32) -> Result<(), &'static str> {
        let mut state = self.state.borrow_mut();
        let maps = state.domains.get(&domain).ok_or("mock iommu: unknown domain")?;
        if !maps.is_empty() {
            return Err("mock iommu: domain still mapped");
        }
        state.domains.remove(&domain);
        Ok(())
    }

    fn map(
        &mut self,
        domain: u32,
        pa: u64,
        len: usize,
        _writable: bool,
    ) -> Result<u64, &'static str> {
        let mut state = self.state.borrow_mut();
        let iova = state.next_iova;
        state.next_iova += len as u64;
        if iova > u32::MAX as u64 {
            return Err("mock iommu: iova range");
        }
        state.domains.get_mut(&domain).ok_or("mock iommu: unknown domain")?.push((iova, pa));
        Ok(iova)
    }

    fn unmap(&mut self, domain: u32, iova: u64, _len: usize) -> Result<(), &'static str> {
        let mut state = self.state.borrow_mut();
        let maps = state.domains.get_mut(&domain).ok_or("mock iommu: unknown domain")?;
        let index =
            maps.iter().position(|&(addr, _)| addr == iova).ok_or("mock iommu: unknown map")?;
        maps.remove(index);
        Ok(())
    }

    fn attach(&mut self, core: usize, domain: u32) -> Result<(), &'static str> {
        let mut state = self.state.borrow_mut();
        let slot = state.attached.get_mut(core).ok_or("mock iommu: bad core")?;
        if slot.is_some() {
            return Err("mock iommu: core attached");
        }
        *slot = Some(domain);
        Ok(())
    }

    fn detach(&mut self, core: usize) -> Result<(), &'static str> {
        let mut state = self.state.borrow_mut();
        let slot = state.attached.get_mut(core).ok_or("mock iommu: bad core")?;
        if slot.take().is_none() {
            return Err("mock iommu: core not attached");
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct RocketMockPlatform;

impl RocketPlatform for RocketMockPlatform {
    fn enable_power(&mut self, _core: usize) -> Result<(), &'static str> {
        Ok(())
    }
    fn disable_power(&mut self, _core: usize) -> Result<(), &'static str> {
        Ok(())
    }
    fn enable_clocks(&mut self, _core: usize) -> Result<(), &'static str> {
        Ok(())
    }
    fn disable_clocks(&mut self, _core: usize) -> Result<(), &'static str> {
        Ok(())
    }
    fn assert_reset(&mut self, _core: usize) -> Result<(), &'static str> {
        Ok(())
    }
    fn deassert_reset(&mut self, _core: usize) -> Result<(), &'static str> {
        Ok(())
    }
    fn delay_us(&mut self, _us: u32) {}
    fn now_ms(&mut self) -> u64 {
        0
    }
}

struct DevnpuFs {
    next: NpuHandle,
    chans: BTreeMap<NpuHandle, port::dat::Chan>,
}

impl DevnpuFs {
    fn new() -> Self {
        Self { next: 1, chans: BTreeMap::new() }
    }
}

impl NpuFs for DevnpuFs {
    fn open(&mut self, path: &[u8], _mode: u32) -> Result<NpuHandle, NpuError> {
        let text = core::str::from_utf8(path)
            .map_err(|_| NpuError::Protocol("npu path is not UTF-8".into()))?;
        let trimmed = text.trim_end_matches('\0');
        let rest = trimmed
            .strip_prefix("/npu/")
            .ok_or_else(|| NpuError::Protocol("path is not under /npu".into()))?;
        let root = port::devgpu::attach().map_err(|e| NpuError::Io(e.to_string()))?;
        let mut chan =
            port::devgpu::walk(&root, b"npu").map_err(|e| NpuError::Io(e.to_string()))?;
        for component in rest.split('/') {
            chan = port::devgpu::walk(&chan, component.as_bytes())
                .map_err(|e| NpuError::Io(e.to_string()))?;
        }
        let opened =
            port::devgpu::open(&chan, port::dat::ORDWR).map_err(|e| NpuError::Io(e.to_string()))?;
        let handle = self.next;
        self.next += 1;
        self.chans.insert(handle, opened);
        Ok(handle)
    }

    fn read(&mut self, fd: NpuHandle, buf: &mut [u8]) -> Result<usize, NpuError> {
        let chan = self.chans.get_mut(&fd).ok_or_else(|| NpuError::Io("bad fd".into()))?;
        let n = port::devgpu::read(chan, buf, u64::MAX).map_err(|e| NpuError::Io(e.to_string()))?;
        Ok(n as usize)
    }

    fn write(&mut self, fd: NpuHandle, buf: &[u8]) -> Result<usize, NpuError> {
        let chan = self.chans.get_mut(&fd).ok_or_else(|| NpuError::Io("bad fd".into()))?;
        let n = port::devgpu::write(chan, buf, 0).map_err(|e| NpuError::Io(e.to_string()))?;
        Ok(n as usize)
    }

    fn close(&mut self, fd: NpuHandle) {
        if let Some(chan) = self.chans.remove(&fd) {
            port::devgpu::close(&chan);
        }
    }
}

#[test]
fn integration_rknn_devnpu_rocket_enforces_mapping_and_rejects_operation_descriptors() {
    let regs = RocketMockRegs::new(1);
    let dma = RocketMockDma::new(2 * 1024 * 1024);
    let iommu = RocketMockIommu::new(1);
    let rocket = RocketNpu::new(
        regs,
        dma.clone(),
        iommu.clone(),
        RocketMockPlatform,
        RocketConfig::default(),
    )
    .expect("rocket init");
    port::devnpu::publish_npu(Box::new(rocket)).expect("publish rocket backend");
    assert!(port::devnpu::npu_bound());

    // RknnBackend still speaks high-level R9NPUOP1 descriptors.  Rocket must
    // reject those as register images; the backend falls back to its CPU
    // oracle and counts the refusal instead of silently dispatching.
    let config = tiny_config();
    let model = Arc::new(ModelWeights::synthetic(config, 0x9a9a).unwrap());
    let view = model.stage_view(StageRange::whole(config.n_layers)).unwrap();
    let mut backend =
        RknnBackend::with_fallback(FsNpuTransport::with_base(DevnpuFs::new(), b"/npu"), CpuBackend)
            .unwrap();
    backend.prepare_stage(&view).unwrap();
    let x: Vec<f32> = (0..config.hidden).map(|index| (index as f32 - 2.0) * 0.1).collect();
    let weight = &model.layers[0].attn_q;
    let actual = backend.matvec(weight, config.hidden, config.hidden, &x).unwrap();
    let expected = CpuBackend.matvec(weight, config.hidden, config.hidden, &x).unwrap();
    assert_eq!(bits(&actual), bits(&expected));
    let stats = backend.stats();
    assert_eq!(stats.dispatches, 0, "R9NPUOP1 must never reach Rocket dispatch");
    assert_eq!(stats.models_loaded, 0);
    assert!(stats.fallbacks >= 1);
    assert!(stats.npu_errors > 0);
    drop(backend);
    assert_eq!(iommu.domain_count(), 0, "last close retires the context domain");

    // A compiled register image is accepted cumulatively across protocol
    // chunks, mapped tensors link into the register command value field, and
    // the job reaches completion through the real devnpu -> Rocket path.
    let mut words = vec![0x0001u64; 8200];
    words[0] = (0x0011u64 << 48) | (0xbeefu64 << 16) | 0x0044;
    let image = RocketRegisterImage {
        words,
        fixups: vec![RocketTensorFixup { word_index: 0, tensor_id: 7 }],
    }
    .encode()
    .expect("encode Rocket register image");
    assert!(image.len() > MAX_NPU_TENSOR_LOAD_BYTES, "load must span chunks");
    let mut client = NpuClient::open(FsNpuTransport::with_base(DevnpuFs::new(), b"/npu")).unwrap();
    client.create_model(1, image.len() as u64).unwrap();
    client.load_model(1, &image).unwrap();
    client.alloc_tensor(7, 64).unwrap();
    client.write_tensor(7, 0, &[0u8; 64]).unwrap();
    client.map_tensor(7).unwrap();
    let fence = client.submit(1, &[7]).unwrap();
    client.wait_fence(fence).unwrap();

    let maps = iommu.active_maps();
    assert_eq!(maps.len(), 2);
    let model_pa = maps[0].1;
    let tensor_iova = maps[1].0;
    let cmd_offset = (ROCKET_IMAGE_HEADER_BYTES + ROCKET_IMAGE_FIXUP_BYTES) as u64;
    let linked = dma.read_u64(model_pa + cmd_offset);
    assert_eq!(linked >> 48, 0x0011);
    assert_eq!(linked & 0xffff, 0x0044);
    assert_eq!((linked >> 16) & 0xffff_ffff, tensor_iova);
}
