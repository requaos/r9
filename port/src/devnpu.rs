//! devnpu — the compute-only `#G/npu` namespace scaffolding.
//!
//! The tree is `/npu/{clone, <ctx>/{ctl,info,model,tensor,submit,fence,stats}}`.
//! There is deliberately no drawing, rendering, presentation, scanout, blit,
//! `bind-gpu`, mode, EDID or damage node, no presenter seam and no display
//! publication hook.  Requests are text-only compute commands; every binary request and
//! every forbidden verb is rejected before it can reach a backend.
//!
//! Each cloned context owns its models, tensors, mappings, jobs, replies,
//! fences, owner metadata and open references.  The last close drains the
//! context before device-owned tensors/models are released, and cross-context
//! tensor/model access is denied.

#![forbid(unsafe_code)]
#![allow(clippy::duplicated_attributes)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::Result;
use crate::dat::{Chan, OEXEC, OMASK, ORDWR, OREAD, OWRITE, QTDIR, QTFILE, Qid};
use crate::devgpu::{
    self, append_stat_record, format_hex, parse_dec_u32, parse_dec_u64, parse_hex_bytes, push_dec,
    read_window, write_stat_record,
};
use crate::mcslock::{Lock, LockNode};

pub use crate::devgpu::{
    NODE_NPU, NODE_NPU_CLONE, NODE_NPU_CTL, NODE_NPU_CTXDIR, NODE_NPU_FENCE, NODE_NPU_INFO,
    NODE_NPU_MODEL, NODE_NPU_STATS, NODE_NPU_SUBMIT, NODE_NPU_TENSOR,
};

pub const MAX_NPU_CONTEXTS: usize = 64;
pub const MAX_NPU_MODELS_PER_CTX: usize = 32;
pub const MAX_NPU_TENSORS_PER_CTX: usize = 128;
pub const MAX_NPU_JOBS_PER_CTX: usize = 64;
pub const MAX_NPU_SUBMIT_TENSORS: usize = 32;
pub const MAX_NPU_REPLIES: usize = 64;
pub const MAX_NPU_MODEL_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_NPU_TENSOR_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_NPU_TENSOR_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_NPU_MODEL_LOAD_BYTES: usize = 64 * 1024;
pub const MAX_NPU_TENSOR_LOAD_BYTES: usize = 64 * 1024;

const NPU_BACKEND_NOT_BOUND: &str = "devnpu: NPU backend not bound";
const NPU_NOT_IMPLEMENTED: &str = "devnpu: NPU operation not implemented";
const NPU_COMPUTE_ONLY: &str = "devnpu: NPU is compute-only";
const NPU_BINARY_REQUEST: &str =
    "devnpu: binary requests are not supported by the compute-only NPU";
const NPU_TEXT_REQUEST: &str = "devnpu: NPU commands are text";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NpuInfo {
    pub cores: u32,
    pub max_model_bytes: u64,
    pub max_tensor_bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NpuStats {
    pub jobs_submitted: u64,
    pub jobs_completed: u64,
    pub jobs_failed: u64,
    pub contexts_drained: u64,
    pub contexts_cancelled: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NpuJobRequest {
    pub job_id: u32,
    pub model_id: u32,
    pub tensors: Vec<u32>,
}

/// Compute-only backend seam for `#G/npu`.  It has no display or presenter
/// operation by construction; P5 publishes one implementation once.
pub trait NpuBackend {
    fn info(&mut self) -> Result<NpuInfo> {
        Err(NPU_NOT_IMPLEMENTED)
    }
    fn stats(&mut self) -> NpuStats {
        NpuStats::default()
    }
    fn create_model(&mut self, _ctx_id: u32, _model_id: u32, _size: u64) -> Result<()> {
        Err(NPU_NOT_IMPLEMENTED)
    }
    fn load_model(&mut self, _ctx_id: u32, _model_id: u32, _data: &[u8]) -> Result<()> {
        Err(NPU_NOT_IMPLEMENTED)
    }
    fn unload_model(&mut self, _ctx_id: u32, _model_id: u32) -> Result<()> {
        Err(NPU_NOT_IMPLEMENTED)
    }
    fn alloc_tensor(&mut self, _ctx_id: u32, _tensor_id: u32, _bytes: u64) -> Result<()> {
        Err(NPU_NOT_IMPLEMENTED)
    }
    fn free_tensor(&mut self, _ctx_id: u32, _tensor_id: u32) -> Result<()> {
        Err(NPU_NOT_IMPLEMENTED)
    }
    fn write_tensor(
        &mut self,
        _ctx_id: u32,
        _tensor_id: u32,
        _offset: u64,
        _data: &[u8],
    ) -> Result<()> {
        Err(NPU_NOT_IMPLEMENTED)
    }
    fn read_tensor(
        &mut self,
        _ctx_id: u32,
        _tensor_id: u32,
        _offset: u64,
        _out: &mut [u8],
    ) -> Result<()> {
        Err(NPU_NOT_IMPLEMENTED)
    }
    fn map_tensor(&mut self, _ctx_id: u32, _tensor_id: u32) -> Result<()> {
        Ok(())
    }
    fn unmap_tensor(&mut self, _ctx_id: u32, _tensor_id: u32) -> Result<()> {
        Ok(())
    }
    fn submit(&mut self, _ctx_id: u32, _job: &NpuJobRequest) -> Result<u64> {
        Err(NPU_NOT_IMPLEMENTED)
    }
    fn fence_completed(&mut self, _ctx_id: u32, _fence: u64) -> Result<bool> {
        Err(NPU_NOT_IMPLEMENTED)
    }
    fn wait_fence(&mut self, _ctx_id: u32, _fence: u64) -> Result<()> {
        Err(NPU_NOT_IMPLEMENTED)
    }
    /// Last-close cleanup seam: drain/cancel jobs before device resources go.
    fn drain_context(&mut self, _ctx_id: u32) -> Result<()> {
        Ok(())
    }
}

struct NpuModel {
    size: u64,
    loaded: u64,
}

struct NpuTensor {
    size: u64,
}

#[allow(dead_code)]
struct NpuJob {
    model_id: u32,
    tensors: Vec<u32>,
    fence: u64,
}

struct NpuContext {
    id: u32,
    refs: usize,
    owner: crate::devperm::OwnerMeta,
    models: BTreeMap<u32, NpuModel>,
    tensors: BTreeMap<u32, NpuTensor>,
    mappings: BTreeMap<u32, u64>,
    jobs: BTreeMap<u32, NpuJob>,
    tensor_replies: VecDeque<Vec<u8>>,
    submit_replies: VecDeque<Vec<u8>>,
    fences: BTreeMap<u64, bool>,
    next_job_id: u32,
}

impl NpuContext {
    fn new(id: u32, owner: crate::devperm::OwnerMeta) -> Self {
        Self {
            id,
            refs: 1,
            owner,
            models: BTreeMap::new(),
            tensors: BTreeMap::new(),
            mappings: BTreeMap::new(),
            jobs: BTreeMap::new(),
            tensor_replies: VecDeque::new(),
            submit_replies: VecDeque::new(),
            fences: BTreeMap::new(),
            next_job_id: 1,
        }
    }

    fn reply_count(&self) -> usize {
        self.tensor_replies.len() + self.submit_replies.len()
    }

    fn last_fence(&self) -> u64 {
        self.fences.keys().next_back().copied().unwrap_or(0)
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
}

fn npu_ctx_node(node: u8) -> bool {
    matches!(
        node,
        NODE_NPU_CLONE
            | NODE_NPU_CTL
            | NODE_NPU_INFO
            | NODE_NPU_MODEL
            | NODE_NPU_TENSOR
            | NODE_NPU_SUBMIT
            | NODE_NPU_FENCE
            | NODE_NPU_STATS
    )
}

fn forbidden_endpoint(name: &[u8]) -> bool {
    matches!(
        name,
        b"draw"
            | b"render"
            | b"present"
            | b"scanout"
            | b"blit"
            | b"bind-gpu"
            | b"bind_gpu"
            | b"mode"
            | b"edid"
            | b"damage"
            | b"display"
            | b"gpu"
            | b"venus"
    )
}

fn forbidden_verb(word: &str) -> bool {
    let token = word.trim_matches(|c: char| matches!(c, ',' | ';' | ':' | '=' | '(' | ')'));
    const FORBIDDEN: [&str; 12] = [
        "draw", "render", "present", "scanout", "blit", "bind-gpu", "bind_gpu", "mode", "edid",
        "damage", "display", "venus",
    ];
    FORBIDDEN.iter().any(|verb| token.eq_ignore_ascii_case(verb))
}

/// Reject binary request bytes and any drawing/display verb before parsing a
/// compute command.  Every NPU write endpoint funnels through this check.
fn validate_request(buf: &[u8]) -> Result<&str> {
    if buf.is_empty() {
        return Err("devnpu: empty NPU request");
    }
    for &b in buf {
        if b == 0x7f || (b < 0x20 && !matches!(b, b'\n' | b'\r' | b'\t')) {
            return Err(NPU_BINARY_REQUEST);
        }
    }
    let text = core::str::from_utf8(buf).map_err(|_| NPU_TEXT_REQUEST)?;
    for word in text.split_ascii_whitespace() {
        if forbidden_verb(word) {
            return Err(NPU_COMPUTE_ONLY);
        }
    }
    Ok(text)
}

fn child_chan(c: &Chan, name: &[u8], path: u64, typ: u8) -> Chan {
    let mut nc = Chan::new(devgpu::DEV_GPU, Qid { path, vers: 0, typ }, 0);
    nc.path = c.path.clone();
    nc.path.push(b'/');
    nc.path.extend_from_slice(name);
    nc
}

fn copy_window_bytes(c: &mut Chan, buf: &mut [u8], eff_offset: u64, bytes: &[u8]) -> Result<u64> {
    let Ok(start) = usize::try_from(eff_offset) else {
        return Ok(0);
    };
    if start >= bytes.len() {
        return Ok(0);
    }
    let n = core::cmp::min(buf.len(), bytes.len() - start);
    buf[..n].copy_from_slice(&bytes[start..start + n]);
    c.offset = eff_offset.saturating_add(n as u64);
    Ok(n as u64)
}

fn copy_reply(
    c: &mut Chan,
    replies: &mut VecDeque<Vec<u8>>,
    buf: &mut [u8],
    eff_offset: u64,
    missing: &'static str,
) -> Result<u64> {
    let Some(reply) = replies.front() else {
        return Err(missing);
    };
    let start = usize::try_from(eff_offset).unwrap_or(usize::MAX);
    if start >= reply.len() {
        replies.pop_front();
        c.offset = 0;
        return Ok(0);
    }
    let n = core::cmp::min(buf.len(), reply.len() - start);
    buf[..n].copy_from_slice(&reply[start..start + n]);
    if start + n == reply.len() {
        replies.pop_front();
        c.offset = 0;
    } else {
        c.offset = eff_offset.saturating_add(n as u64);
    }
    Ok(n as u64)
}

fn npu_backend<'a>(backend: &'a mut Option<Box<dyn NpuBackend>>) -> Result<&'a mut dyn NpuBackend> {
    match backend.as_mut() {
        Some(backend) => Ok(&mut **backend),
        None => Err(NPU_BACKEND_NOT_BOUND),
    }
}

fn dec_name(value: u32) -> Vec<u8> {
    format!("{value}").into_bytes()
}

/// The NPU namespace state: per-open owner-checked compute contexts plus a
/// publish-once compute backend seam.
pub struct NpuDevice {
    backend: Option<Box<dyn NpuBackend>>,
    contexts: BTreeMap<u32, NpuContext>,
    next_ctx_id: u32,
}

impl NpuDevice {
    pub const fn new() -> Self {
        Self { backend: None, contexts: BTreeMap::new(), next_ctx_id: 1 }
    }

    pub fn publish_backend(&mut self, backend: Box<dyn NpuBackend>) -> Result<()> {
        if self.backend.is_some() {
            return Err("devnpu: NPU backend published twice");
        }
        self.backend = Some(backend);
        Ok(())
    }

    pub fn bound(&self) -> bool {
        self.backend.is_some()
    }

    pub fn context_ids(&self) -> Vec<u32> {
        self.contexts.keys().copied().collect()
    }

    pub fn context_count(&self) -> usize {
        self.contexts.len()
    }

    fn check_ctx(&self, ctx_id: u32, mode: u32) -> Result<&NpuContext> {
        let ctx = self.contexts.get(&ctx_id).ok_or("devnpu: no such context")?;
        let caller = crate::devperm::Caller::current();
        crate::devperm::check_open(&caller, &ctx.owner, mode, false)?;
        Ok(ctx)
    }

    fn alloc_context(&mut self, owner: crate::devperm::OwnerMeta) -> Result<u32> {
        if self.contexts.len() >= MAX_NPU_CONTEXTS {
            return Err("devnpu: too many NPU contexts");
        }
        let id = self.next_ctx_id;
        if id > 0x00FF_FFFF {
            return Err("devnpu: NPU context id space exhausted");
        }
        self.next_ctx_id += 1;
        self.contexts.insert(id, NpuContext::new(id, owner));
        Ok(id)
    }

    fn listing(&self, node: u8, ctx_id: u32) -> Result<Vec<u8>> {
        let mut listing = Vec::new();
        match node {
            NODE_NPU => {
                append_stat_record(
                    &mut listing,
                    b"clone",
                    devgpu::qid_path(0, NODE_NPU_CLONE),
                    QTFILE,
                )?;
                for id in self.context_ids() {
                    append_stat_record(
                        &mut listing,
                        &dec_name(id),
                        devgpu::qid_path(id, NODE_NPU_CTXDIR),
                        QTDIR,
                    )?;
                }
            }
            NODE_NPU_CTXDIR => {
                self.check_ctx(ctx_id, OREAD)?;
                for (name, child) in [
                    (b"ctl".as_slice(), NODE_NPU_CTL),
                    (b"info".as_slice(), NODE_NPU_INFO),
                    (b"model".as_slice(), NODE_NPU_MODEL),
                    (b"tensor".as_slice(), NODE_NPU_TENSOR),
                    (b"submit".as_slice(), NODE_NPU_SUBMIT),
                    (b"fence".as_slice(), NODE_NPU_FENCE),
                    (b"stats".as_slice(), NODE_NPU_STATS),
                ] {
                    append_stat_record(
                        &mut listing,
                        name,
                        devgpu::qid_path(ctx_id, child),
                        QTFILE,
                    )?;
                }
            }
            _ => return Err("devnpu: file is not readable"),
        }
        Ok(listing)
    }

    pub(crate) fn walk(&self, c: &Chan, name: &[u8]) -> Result<Chan> {
        if c.qid.typ != QTDIR {
            return Err("devnpu: not a directory");
        }
        if name.is_empty() || name.contains(&b'/') {
            return Err("devnpu: walk takes a single name component");
        }
        if forbidden_endpoint(name) {
            return Err(NPU_COMPUTE_ONLY);
        }
        let node = devgpu::qid_node(c.qid.path);
        let (path, typ) = match node {
            NODE_NPU => {
                if name == b"clone" {
                    (devgpu::qid_path(0, NODE_NPU_CLONE), QTFILE)
                } else {
                    let Some(ctx_id) = parse_dec_u32(name) else {
                        return Err("devnpu: no such file");
                    };
                    if !self.contexts.contains_key(&ctx_id) {
                        return Err("devnpu: no such context");
                    }
                    self.check_ctx(ctx_id, OREAD)?;
                    (devgpu::qid_path(ctx_id, NODE_NPU_CTXDIR), QTDIR)
                }
            }
            NODE_NPU_CTXDIR => {
                let ctx_id = devgpu::qid_ctx(c.qid.path);
                self.check_ctx(ctx_id, OREAD)?;
                let child = match name {
                    b"ctl" => NODE_NPU_CTL,
                    b"info" => NODE_NPU_INFO,
                    b"model" => NODE_NPU_MODEL,
                    b"tensor" => NODE_NPU_TENSOR,
                    b"submit" => NODE_NPU_SUBMIT,
                    b"fence" => NODE_NPU_FENCE,
                    b"stats" => NODE_NPU_STATS,
                    _ => return Err("devnpu: no such file"),
                };
                (devgpu::qid_path(ctx_id, child), QTFILE)
            }
            _ => return Err("devnpu: not a directory"),
        };
        Ok(child_chan(c, name, path, typ))
    }

    pub(crate) fn open(&mut self, c: &Chan, mode: u32) -> Result<Chan> {
        let node = devgpu::qid_node(c.qid.path);
        let access = mode & OMASK;
        if c.qid.typ == QTDIR {
            match node {
                NODE_NPU => {}
                NODE_NPU_CTXDIR => {
                    self.check_ctx(devgpu::qid_ctx(c.qid.path), OREAD)?;
                }
                _ => return Err("devnpu: not a directory"),
            }
            return if access == OREAD {
                Ok(c.dup())
            } else {
                Err("devnpu: directory is read-only")
            };
        }
        let caller = crate::devperm::Caller::current();
        if node == NODE_NPU_CLONE {
            if access != OREAD && access != ORDWR {
                return Err("devnpu: NPU clone opens OREAD or ORDWR");
            }
            crate::devperm::require_capability_when_bound(&caller, "npu")?;
            let owner = crate::devperm::OwnerMeta::from_caller(&caller, 0o660);
            let id = self.alloc_context(owner)?;
            let mut nc = c.dup();
            nc.qid = Qid { path: devgpu::qid_path(id, NODE_NPU_CLONE), vers: 0, typ: QTFILE };
            nc.mode = mode;
            return Ok(nc);
        }
        if npu_ctx_node(node) {
            let ctx_id = devgpu::qid_ctx(c.qid.path);
            self.check_ctx(ctx_id, mode)?;
            match node {
                NODE_NPU_CTL | NODE_NPU_INFO | NODE_NPU_FENCE | NODE_NPU_STATS => {
                    if access != OREAD && access != ORDWR {
                        return Err("devnpu: NPU node opens OREAD or ORDWR");
                    }
                }
                NODE_NPU_MODEL | NODE_NPU_TENSOR | NODE_NPU_SUBMIT => {
                    if access == OEXEC {
                        return Err("devnpu: bad NPU open mode");
                    }
                }
                _ => return Err("devnpu: not a file"),
            }
            if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
                ctx.refs += 1;
            }
            let mut nc = c.dup();
            nc.mode = mode;
            return Ok(nc);
        }
        Err("devnpu: not a file")
    }

    pub(crate) fn read(&mut self, c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
        let eff_offset = if offset == u64::MAX { c.offset } else { offset };
        let node = devgpu::qid_node(c.qid.path);
        let ctx_id = devgpu::qid_ctx(c.qid.path);
        if c.qid.typ == QTDIR {
            let listing = self.listing(node, ctx_id)?;
            let n = read_window(&listing, buf, eff_offset);
            c.offset = eff_offset.saturating_add(n);
            return Ok(n);
        }
        if node == NODE_NPU_CLONE {
            self.check_ctx(ctx_id, OREAD)?;
            let bytes = format!("{ctx_id}\n").into_bytes();
            return copy_window_bytes(c, buf, eff_offset, &bytes);
        }
        match node {
            NODE_NPU_CTL => {
                self.check_ctx(ctx_id, OREAD)?;
                let ctx = self.contexts.get(&ctx_id).ok_or("devnpu: no such context")?;
                let mut s = String::new();
                s.push_str("ctx ");
                push_dec(&mut s, ctx.id as u64);
                s.push_str(" models ");
                push_dec(&mut s, ctx.models.len() as u64);
                s.push_str(" tensors ");
                push_dec(&mut s, ctx.tensors.len() as u64);
                s.push_str(" mappings ");
                push_dec(&mut s, ctx.mappings.len() as u64);
                s.push_str(" jobs ");
                push_dec(&mut s, ctx.jobs.len() as u64);
                s.push_str(" replies ");
                push_dec(&mut s, ctx.reply_count() as u64);
                s.push_str(" last ");
                push_dec(&mut s, ctx.last_fence());
                s.push_str(" completed ");
                push_dec(&mut s, ctx.completed_fence());
                s.push_str(if self.backend.is_some() { " bound 1" } else { " bound 0" });
                s.push('\n');
                return copy_window_bytes(c, buf, eff_offset, s.as_bytes());
            }
            NODE_NPU_INFO => {
                self.check_ctx(ctx_id, OREAD)?;
                let backend = npu_backend(&mut self.backend)?;
                let info = backend.info()?;
                let bytes = format!(
                    "npu compute-only cores {} max_model {} max_tensor {}\n",
                    info.cores, info.max_model_bytes, info.max_tensor_bytes
                )
                .into_bytes();
                return copy_window_bytes(c, buf, eff_offset, &bytes);
            }
            NODE_NPU_STATS => {
                self.check_ctx(ctx_id, OREAD)?;
                let backend = npu_backend(&mut self.backend)?;
                let st = backend.stats();
                let bytes = format!(
                    "jobs_submitted {} jobs_completed {} jobs_failed {} contexts_drained {} contexts_cancelled {}\n",
                    st.jobs_submitted,
                    st.jobs_completed,
                    st.jobs_failed,
                    st.contexts_drained,
                    st.contexts_cancelled
                )
                .into_bytes();
                return copy_window_bytes(c, buf, eff_offset, &bytes);
            }
            NODE_NPU_MODEL => {
                self.check_ctx(ctx_id, OREAD)?;
                if self.backend.is_none() {
                    return Err(NPU_BACKEND_NOT_BOUND);
                }
                let ctx = self.contexts.get(&ctx_id).ok_or("devnpu: no such context")?;
                let mut s = String::new();
                for (&id, model) in &ctx.models {
                    s.push_str("model ");
                    push_dec(&mut s, id as u64);
                    s.push(' ');
                    push_dec(&mut s, model.size);
                    s.push_str(if model.loaded == model.size { " loaded\n" } else { " empty\n" });
                }
                return copy_window_bytes(c, buf, eff_offset, s.as_bytes());
            }
            NODE_NPU_TENSOR => {
                self.check_ctx(ctx_id, OREAD)?;
                if self.backend.is_none() {
                    return Err(NPU_BACKEND_NOT_BOUND);
                }
                let ctx = self.contexts.get_mut(&ctx_id).ok_or("devnpu: no such context")?;
                return copy_reply(
                    c,
                    &mut ctx.tensor_replies,
                    buf,
                    eff_offset,
                    "devnpu: no tensor reply pending",
                );
            }
            NODE_NPU_SUBMIT => {
                self.check_ctx(ctx_id, OREAD)?;
                if self.backend.is_none() {
                    return Err(NPU_BACKEND_NOT_BOUND);
                }
                let ctx = self.contexts.get_mut(&ctx_id).ok_or("devnpu: no such context")?;
                return copy_reply(
                    c,
                    &mut ctx.submit_replies,
                    buf,
                    eff_offset,
                    "devnpu: no submit reply pending",
                );
            }
            NODE_NPU_FENCE => {
                self.check_ctx(ctx_id, OREAD)?;
                let NpuDevice { backend, contexts, .. } = self;
                let ctx = contexts.get_mut(&ctx_id).ok_or("devnpu: no such context")?;
                let backend = npu_backend(backend)?;
                for (&fence, done) in ctx.fences.iter_mut() {
                    if !*done && backend.fence_completed(ctx_id, fence)? {
                        *done = true;
                    }
                }
                let bytes =
                    format!("{} {}\n", ctx.completed_fence(), ctx.last_fence()).into_bytes();
                return copy_window_bytes(c, buf, eff_offset, &bytes);
            }
            _ => return Err("devnpu: file is not readable"),
        }
    }

    pub(crate) fn write(&mut self, c: &mut Chan, buf: &[u8], _offset: u64) -> Result<u64> {
        let node = devgpu::qid_node(c.qid.path);
        let ctx_id = devgpu::qid_ctx(c.qid.path);
        if !npu_ctx_node(node) {
            return Err("devnpu: file is not writable");
        }
        self.check_ctx(ctx_id, OWRITE)?;
        let text = validate_request(buf)?;
        if matches!(node, NODE_NPU_INFO | NODE_NPU_STATS) {
            return Err("devnpu: file is not writable");
        }
        let NpuDevice { backend, contexts, .. } = self;
        let ctx = contexts.get_mut(&ctx_id).ok_or("devnpu: no such context")?;
        match node {
            NODE_NPU_CTL => {
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    let Some(verb) = words.next() else { continue };
                    match verb {
                        "close" => {
                            if words.next().is_some() {
                                return Err("devnpu: trailing NPU close argument");
                            }
                        }
                        "drain" => {
                            if words.next().is_some() {
                                return Err("devnpu: trailing NPU drain argument");
                            }
                            npu_backend(backend)?.drain_context(ctx_id)?;
                        }
                        _ => return Err("devnpu: unknown NPU ctl verb"),
                    }
                }
            }
            NODE_NPU_MODEL => {
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    let Some(verb) = words.next() else { continue };
                    match verb {
                        "create" => {
                            let id = words
                                .next()
                                .and_then(|w| parse_dec_u32(w.as_bytes()))
                                .ok_or("devnpu: model create takes an id and size")?;
                            let size = words
                                .next()
                                .and_then(|w| parse_dec_u64(w.as_bytes()))
                                .ok_or("devnpu: model create takes an id and size")?;
                            if id == 0 || words.next().is_some() {
                                return Err("devnpu: model create takes an id and size");
                            }
                            if size == 0 || size > MAX_NPU_MODEL_BYTES {
                                return Err("devnpu: model size out of range");
                            }
                            if ctx.models.contains_key(&id) {
                                return Err("devnpu: model already exists");
                            }
                            if ctx.models.len() >= MAX_NPU_MODELS_PER_CTX {
                                return Err("devnpu: too many NPU models");
                            }
                            npu_backend(backend)?.create_model(ctx_id, id, size)?;
                            ctx.models.insert(id, NpuModel { size, loaded: 0 });
                        }
                        "load" => {
                            let id = words
                                .next()
                                .and_then(|w| parse_dec_u32(w.as_bytes()))
                                .ok_or("devnpu: model load takes an id and hex data")?;
                            let hex = words
                                .next()
                                .ok_or("devnpu: model load takes an id and hex data")?;
                            if words.next().is_some() {
                                return Err("devnpu: trailing NPU model load argument");
                            }
                            let data = parse_hex_bytes(hex)?;
                            if data.is_empty() || data.len() > MAX_NPU_MODEL_LOAD_BYTES {
                                return Err("devnpu: model load size out of range");
                            }
                            let Some(model) = ctx.models.get(&id) else {
                                return Err("devnpu: model is not owned by this context");
                            };
                            let new_loaded = model
                                .loaded
                                .checked_add(data.len() as u64)
                                .ok_or("devnpu: model load overflows")?;
                            if new_loaded > model.size {
                                return Err("devnpu: model load exceeds model size");
                            }
                            npu_backend(backend)?.load_model(ctx_id, id, &data)?;
                            if let Some(model) = ctx.models.get_mut(&id) {
                                model.loaded = new_loaded;
                            }
                        }
                        "free" => {
                            let id = words
                                .next()
                                .and_then(|w| parse_dec_u32(w.as_bytes()))
                                .ok_or("devnpu: model free takes an id")?;
                            if words.next().is_some() {
                                return Err("devnpu: trailing NPU model free argument");
                            }
                            if !ctx.models.contains_key(&id) {
                                return Err("devnpu: model is not owned by this context");
                            }
                            npu_backend(backend)?.unload_model(ctx_id, id)?;
                            ctx.models.remove(&id);
                        }
                        _ => return Err("devnpu: unknown NPU model verb"),
                    }
                }
            }
            NODE_NPU_TENSOR => {
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    let Some(verb) = words.next() else { continue };
                    match verb {
                        "alloc" => {
                            let id = words
                                .next()
                                .and_then(|w| parse_dec_u32(w.as_bytes()))
                                .ok_or("devnpu: tensor alloc takes an id and size")?;
                            let size = words
                                .next()
                                .and_then(|w| parse_dec_u64(w.as_bytes()))
                                .ok_or("devnpu: tensor alloc takes an id and size")?;
                            if id == 0 || words.next().is_some() {
                                return Err("devnpu: tensor alloc takes an id and size");
                            }
                            if size == 0 || size > MAX_NPU_TENSOR_BYTES {
                                return Err("devnpu: tensor size out of range");
                            }
                            if ctx.tensors.contains_key(&id) {
                                return Err("devnpu: tensor already exists");
                            }
                            if ctx.tensors.len() >= MAX_NPU_TENSORS_PER_CTX {
                                return Err("devnpu: too many NPU tensors");
                            }
                            let total = ctx
                                .tensors
                                .values()
                                .try_fold(0u64, |acc, t| acc.checked_add(t.size))
                                .and_then(|sum| sum.checked_add(size))
                                .ok_or("devnpu: tensor size overflow")?;
                            if total > MAX_NPU_TENSOR_TOTAL_BYTES {
                                return Err("devnpu: NPU tensor memory limit exceeded");
                            }
                            npu_backend(backend)?.alloc_tensor(ctx_id, id, size)?;
                            ctx.tensors.insert(id, NpuTensor { size });
                        }
                        "free" => {
                            let id = words
                                .next()
                                .and_then(|w| parse_dec_u32(w.as_bytes()))
                                .ok_or("devnpu: tensor free takes an id")?;
                            if words.next().is_some() {
                                return Err("devnpu: trailing NPU tensor free argument");
                            }
                            if !ctx.tensors.contains_key(&id) {
                                return Err("devnpu: tensor is not owned by this context");
                            }
                            if ctx.mappings.remove(&id).is_some() {
                                npu_backend(backend)?.unmap_tensor(ctx_id, id)?;
                            }
                            npu_backend(backend)?.free_tensor(ctx_id, id)?;
                            ctx.tensors.remove(&id);
                        }
                        "write" => {
                            let id = words
                                .next()
                                .and_then(|w| parse_dec_u32(w.as_bytes()))
                                .ok_or("devnpu: tensor write takes id, offset and hex")?;
                            let offset = words
                                .next()
                                .and_then(|w| parse_dec_u64(w.as_bytes()))
                                .ok_or("devnpu: tensor write takes id, offset and hex")?;
                            let hex = words
                                .next()
                                .ok_or("devnpu: tensor write takes id, offset and hex")?;
                            if words.next().is_some() {
                                return Err("devnpu: trailing NPU tensor write argument");
                            }
                            let data = parse_hex_bytes(hex)?;
                            let Some(tensor) = ctx.tensors.get(&id) else {
                                return Err("devnpu: tensor is not owned by this context");
                            };
                            let end = offset
                                .checked_add(data.len() as u64)
                                .ok_or("devnpu: tensor write outside tensor")?;
                            if end > tensor.size {
                                return Err("devnpu: tensor write outside tensor");
                            }
                            npu_backend(backend)?.write_tensor(ctx_id, id, offset, &data)?;
                        }
                        "read" => {
                            let id = words
                                .next()
                                .and_then(|w| parse_dec_u32(w.as_bytes()))
                                .ok_or("devnpu: tensor read takes id, offset and length")?;
                            let offset = words
                                .next()
                                .and_then(|w| parse_dec_u64(w.as_bytes()))
                                .ok_or("devnpu: tensor read takes id, offset and length")?;
                            let len = words
                                .next()
                                .and_then(|w| parse_dec_u64(w.as_bytes()))
                                .ok_or("devnpu: tensor read takes id, offset and length")?;
                            if words.next().is_some() {
                                return Err("devnpu: trailing NPU tensor read argument");
                            }
                            if len == 0 || len > MAX_NPU_TENSOR_LOAD_BYTES as u64 {
                                return Err("devnpu: tensor read length out of range");
                            }
                            let Some(tensor) = ctx.tensors.get(&id) else {
                                return Err("devnpu: tensor is not owned by this context");
                            };
                            let end = offset
                                .checked_add(len)
                                .ok_or("devnpu: tensor read outside tensor")?;
                            if end > tensor.size {
                                return Err("devnpu: tensor read outside tensor");
                            }
                            if ctx.reply_count() >= MAX_NPU_REPLIES {
                                return Err("devnpu: NPU reply queue full");
                            }
                            let mut out = vec![0u8; len as usize];
                            npu_backend(backend)?.read_tensor(ctx_id, id, offset, &mut out)?;
                            ctx.tensor_replies.push_back(format_hex(&out).into_bytes());
                        }
                        "map" => {
                            let id = words
                                .next()
                                .and_then(|w| parse_dec_u32(w.as_bytes()))
                                .ok_or("devnpu: tensor map takes an id")?;
                            if words.next().is_some() {
                                return Err("devnpu: trailing NPU tensor map argument");
                            }
                            let Some(tensor) = ctx.tensors.get(&id) else {
                                return Err("devnpu: tensor is not owned by this context");
                            };
                            if ctx.mappings.contains_key(&id) {
                                return Err("devnpu: tensor is already mapped");
                            }
                            npu_backend(backend)?.map_tensor(ctx_id, id)?;
                            ctx.mappings.insert(id, tensor.size);
                        }
                        "unmap" => {
                            let id = words
                                .next()
                                .and_then(|w| parse_dec_u32(w.as_bytes()))
                                .ok_or("devnpu: tensor unmap takes an id")?;
                            if words.next().is_some() {
                                return Err("devnpu: trailing NPU tensor unmap argument");
                            }
                            if !ctx.tensors.contains_key(&id) {
                                return Err("devnpu: tensor is not owned by this context");
                            }
                            if ctx.mappings.remove(&id).is_none() {
                                return Err("devnpu: tensor is not mapped");
                            }
                            npu_backend(backend)?.unmap_tensor(ctx_id, id)?;
                        }
                        _ => return Err("devnpu: unknown NPU tensor verb"),
                    }
                }
            }
            NODE_NPU_SUBMIT => {
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    let Some(verb) = words.next() else { continue };
                    match verb {
                        "submit" => {
                            let model_id =
                                words.next().and_then(|w| parse_dec_u32(w.as_bytes())).ok_or(
                                    "devnpu: submit takes a model id and optional tensors",
                                )?;
                            let mut tensors = Vec::new();
                            for word in words {
                                let id = parse_dec_u32(word.as_bytes())
                                    .ok_or("devnpu: bad NPU tensor id")?;
                                if tensors.len() >= MAX_NPU_SUBMIT_TENSORS {
                                    return Err("devnpu: too many tensors in NPU submit");
                                }
                                tensors.push(id);
                            }
                            if !ctx.models.contains_key(&model_id) {
                                return Err("devnpu: model is not owned by this context");
                            }
                            for &tensor in &tensors {
                                if !ctx.tensors.contains_key(&tensor) {
                                    return Err("devnpu: tensor is not owned by this context");
                                }
                                if !ctx.mappings.contains_key(&tensor) {
                                    return Err("devnpu: tensor is not mapped");
                                }
                            }
                            if ctx.jobs.len() >= MAX_NPU_JOBS_PER_CTX {
                                return Err("devnpu: too many NPU jobs");
                            }
                            if ctx.reply_count() >= MAX_NPU_REPLIES {
                                return Err("devnpu: NPU reply queue full");
                            }
                            let job_id = ctx.next_job_id;
                            let next_job_id = job_id
                                .checked_add(1)
                                .ok_or("devnpu: NPU job id space exhausted")?;
                            let request = NpuJobRequest { job_id, model_id, tensors };
                            let fence = npu_backend(backend)?.submit(ctx_id, &request)?;
                            ctx.next_job_id = next_job_id;
                            ctx.jobs.insert(
                                job_id,
                                NpuJob {
                                    model_id: request.model_id,
                                    tensors: request.tensors,
                                    fence,
                                },
                            );
                            ctx.fences.insert(fence, false);
                            ctx.submit_replies.push_back(format!("{fence}\n").into_bytes());
                        }
                        _ => return Err("devnpu: unknown NPU submit verb"),
                    }
                }
            }
            NODE_NPU_FENCE => {
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    let Some(verb) = words.next() else { continue };
                    match verb {
                        "wait" => {
                            let target = match words.next() {
                                Some(w) => {
                                    parse_dec_u64(w.as_bytes()).ok_or("devnpu: bad NPU fence id")?
                                }
                                None => ctx.last_fence(),
                            };
                            if words.next().is_some() {
                                return Err("devnpu: trailing NPU fence wait argument");
                            }
                            if target == 0 || !ctx.fences.contains_key(&target) {
                                return Err("devnpu: fence has not been emitted");
                            }
                            npu_backend(backend)?.wait_fence(ctx_id, target)?;
                            for (&fence, done) in ctx.fences.iter_mut() {
                                if fence <= target {
                                    *done = true;
                                }
                            }
                        }
                        _ => return Err("devnpu: unknown NPU fence verb"),
                    }
                }
            }
            _ => return Err("devnpu: file is not writable"),
        }
        Ok(buf.len() as u64)
    }

    pub(crate) fn close(&mut self, c: &Chan) {
        let node = devgpu::qid_node(c.qid.path);
        if !npu_ctx_node(node) {
            return;
        }
        let ctx_id = devgpu::qid_ctx(c.qid.path);
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return;
        };
        ctx.refs = ctx.refs.saturating_sub(1);
        if ctx.refs != 0 {
            return;
        }
        let Some(ctx) = self.contexts.remove(&ctx_id) else {
            return;
        };
        if let Some(backend) = self.backend.as_mut() {
            let backend: &mut dyn NpuBackend = &mut **backend;
            let _ = backend.drain_context(ctx_id);
            for (&tensor_id, _) in &ctx.tensors {
                if ctx.mappings.contains_key(&tensor_id) {
                    let _ = backend.unmap_tensor(ctx_id, tensor_id);
                }
                let _ = backend.free_tensor(ctx_id, tensor_id);
            }
            for &model_id in ctx.models.keys() {
                let _ = backend.unload_model(ctx_id, model_id);
            }
        }
    }

    pub(crate) fn ref_open(&mut self, path: u64) {
        let node = devgpu::qid_node(path);
        if npu_ctx_node(node)
            && let Some(ctx) = self.contexts.get_mut(&devgpu::qid_ctx(path))
        {
            ctx.refs += 1;
        }
    }

    pub(crate) fn stat(&self, c: &Chan, sb: &mut [u8]) -> Result<u64> {
        let node = devgpu::qid_node(c.qid.path);
        let dir = c.qid.typ == QTDIR;
        let name: &[u8] = match node {
            NODE_NPU => b"npu",
            NODE_NPU_CLONE => b"clone",
            NODE_NPU_CTXDIR => b".",
            NODE_NPU_CTL => b"ctl",
            NODE_NPU_INFO => b"info",
            NODE_NPU_MODEL => b"model",
            NODE_NPU_TENSOR => b"tensor",
            NODE_NPU_SUBMIT => b"submit",
            NODE_NPU_FENCE => b"fence",
            NODE_NPU_STATS => b"stats",
            _ => return Err("devnpu: stat of unknown file"),
        };
        if npu_ctx_node(node) || node == NODE_NPU_CTXDIR {
            self.check_ctx(devgpu::qid_ctx(c.qid.path), OREAD)?;
        }
        let mode = if dir { 0x8000_0000 | 0o555 } else { 0o666 };
        let typ = if dir { QTDIR } else { QTFILE };
        write_stat_record(sb, name, c.qid.path, typ, mode, c.qid.vers)
    }
}

static LIVE_NPU: Lock<NpuDevice> = Lock::new("devnpu", NpuDevice::new());
static DEFERRED_NPU_REFS: crate::fdgrp::RefQueue = crate::fdgrp::RefQueue::new("npurefs");

/// Publish the compute-only NPU backend once.
pub fn publish_npu(backend: Box<dyn NpuBackend>) -> Result<()> {
    let node = LockNode::new();
    let mut guard = LIVE_NPU.lock(&node);
    guard.publish_backend(backend)
}

/// Whether a compute-only NPU backend is published.
pub fn npu_bound() -> bool {
    let node = LockNode::new();
    LIVE_NPU.lock(&node).bound()
}

fn npu_device<R>(f: impl FnOnce(&mut NpuDevice) -> Result<R>) -> Result<R> {
    let node = LockNode::new();
    let mut guard = LIVE_NPU.lock(&node);
    DEFERRED_NPU_REFS.apply(|path| guard.ref_open(path));
    f(&mut guard)
}

pub(crate) fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    npu_device(|device| device.walk(c, name))
}

pub(crate) fn open(c: &Chan, mode: u32) -> Result<Chan> {
    npu_device(|device| device.open(c, mode))
}

pub(crate) fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    npu_device(|device| device.read(c, buf, offset))
}

pub(crate) fn write(c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64> {
    npu_device(|device| device.write(c, buf, offset))
}

pub(crate) fn close(c: &Chan) {
    let _ = npu_device(|device| {
        device.close(c);
        Ok(())
    });
}

pub(crate) fn ref_open(path: u64) {
    DEFERRED_NPU_REFS.push(path);
}

pub(crate) fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    npu_device(|device| device.stat(c, sb))
}
