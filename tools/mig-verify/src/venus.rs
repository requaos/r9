//! The in-process `r9-venus` transport and Venti weight resolver.
//!
//! [`VenusShadowLog`] replay needs a `GpuTransport` for the destination
//! context and a `VentiWeightResolver` for immutable weight blobs.  The
//! transport below implements the `/dev/gpu/<ctx>/{ctl,cmd,blob,fence}`
//! contract deterministically; the resolver reads the destination's local
//! `venti01` store, which is exactly what makes the weight bytes skip the
//! migration wire.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use r9_venus::{
    BlobBinding, CloneSession, GpuContext, GpuResId, GpuResRemapTable, GpuTransport, Handle,
    Node, VenusError, VenusShadowLog, VentiWeightResolver,
};

use crate::cluster::Venti01;

#[derive(Default)]
pub struct VenusMockState {
    pub next_ctx: u32,
    pub next_handle: i32,
    pub next_res: u32,
    pub clone_handles: BTreeMap<Handle, u32>,
    pub nodes: BTreeMap<Handle, (u32, Node)>,
    pub blob_replies: VecDeque<Vec<u8>>,
    pub blobs: BTreeMap<u32, (usize, u32)>,
    pub blobs_freed: usize,
    pub segments: BTreeMap<usize, Box<[u8]>>,
    pub fence_last: u64,
    pub fence_completed: u64,
    pub cmd_bytes: Vec<u8>,
    pub ctl_lines: Vec<String>,
    pub remaps: BTreeMap<u32, u32>,
}

impl VenusMockState {
    fn new() -> Self {
        Self {
            next_ctx: 1,
            next_handle: 1000,
            next_res: 1,
            fence_last: 0,
            fence_completed: 0,
            ..Self::default()
        }
    }
}

/// The transport handle; clones share one state.
#[derive(Clone)]
pub struct MockVenusTransport {
    state: Rc<RefCell<VenusMockState>>,
}

impl MockVenusTransport {
    pub fn new() -> Self {
        Self { state: Rc::new(RefCell::new(VenusMockState::new())) }
    }

    pub fn shared(&self) -> Rc<RefCell<VenusMockState>> {
        Rc::clone(&self.state)
    }
}

impl Default for MockVenusTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl GpuTransport for MockVenusTransport {
    fn open_clone(&mut self) -> Result<CloneSession, VenusError> {
        let mut state = self.state.borrow_mut();
        let ctx_id = state.next_ctx;
        state.next_ctx += 1;
        let handle = state.next_handle;
        state.next_handle += 1;
        state.clone_handles.insert(handle, ctx_id);
        Ok(CloneSession { ctx_id, handle })
    }

    fn open_node(&mut self, ctx_id: u32, node: Node) -> Result<Handle, VenusError> {
        let mut state = self.state.borrow_mut();
        let handle = state.next_handle;
        state.next_handle += 1;
        state.nodes.insert(handle, (ctx_id, node));
        Ok(handle)
    }

    fn read(&mut self, handle: Handle, buf: &mut [u8]) -> Result<usize, VenusError> {
        let mut state = self.state.borrow_mut();
        if let Some(ctx_id) = state.clone_handles.get(&handle).copied() {
            let text = format!("{ctx_id}\n");
            let n = text.len().min(buf.len());
            buf[..n].copy_from_slice(&text.as_bytes()[..n]);
            return Ok(n);
        }
        let Some((_, node)) = state.nodes.get(&handle).copied() else {
            return Err(VenusError::ReadFailed(-1));
        };
        match node {
            Node::Fence => {
                let text = format!("{} {}\n", state.fence_completed, state.fence_last);
                let n = text.len().min(buf.len());
                buf[..n].copy_from_slice(&text.as_bytes()[..n]);
                Ok(n)
            }
            Node::Blob => {
                let reply =
                    state.blob_replies.pop_front().ok_or(VenusError::ReadFailed(-1))?;
                let n = reply.len().min(buf.len());
                buf[..n].copy_from_slice(&reply[..n]);
                Ok(n)
            }
            Node::Ctl | Node::Cmd => Ok(0),
        }
    }

    fn write(&mut self, handle: Handle, buf: &[u8]) -> Result<usize, VenusError> {
        let mut state = self.state.borrow_mut();
        let Some((_, node)) = state.nodes.get(&handle).copied() else {
            return Err(VenusError::WriteFailed(-1));
        };
        match node {
            Node::Ctl => {
                let text =
                    std::str::from_utf8(buf).map_err(|_| VenusError::WriteFailed(-1))?;
                for line in text.lines() {
                    state.ctl_lines.push(line.to_string());
                    let mut words = line.split_ascii_whitespace();
                    match words.next() {
                        Some("remap") => {
                            if let (Some(old), Some(new)) = (
                                words.next().and_then(|word| word.parse().ok()),
                                words.next().and_then(|word| word.parse().ok()),
                            ) {
                                state.remaps.insert(old, new);
                            }
                        }
                        Some("setfence") => {
                            if let Some(next) =
                                words.next().and_then(|word| word.parse::<u64>().ok())
                            {
                                state.fence_last = state.fence_last.max(next);
                                state.fence_completed = state.fence_last;
                            }
                        }
                        _ => {}
                    }
                }
                Ok(buf.len())
            }
            Node::Cmd => {
                state.cmd_bytes.extend_from_slice(buf);
                Ok(buf.len())
            }
            Node::Fence => {
                let text =
                    std::str::from_utf8(buf).map_err(|_| VenusError::WriteFailed(-1))?;
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    match words.next() {
                        Some("emit") => {
                            state.fence_last += 1;
                            state.fence_completed = state.fence_last;
                        }
                        Some("wait") => {
                            if let Some(target) =
                                words.next().and_then(|word| word.parse().ok())
                            {
                                state.fence_completed = target;
                            }
                        }
                        _ => {}
                    }
                }
                Ok(buf.len())
            }
            Node::Blob => {
                let text =
                    std::str::from_utf8(buf).map_err(|_| VenusError::WriteFailed(-1))?;
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    match words.next() {
                        Some("alloc") => {
                            let slot: u32 = words
                                .next()
                                .and_then(|word| word.parse().ok())
                                .ok_or(VenusError::BlobAllocFailed)?;
                            let size: usize = words
                                .next()
                                .and_then(|word| word.parse().ok())
                                .ok_or(VenusError::BlobAllocFailed)?;
                            let resource = state.next_res;
                            state.next_res += 1;
                            state.blobs.insert(resource, (size, slot));
                            state
                                .blob_replies
                                .push_back(format!("{resource} {size} {slot}\n").into_bytes());
                        }
                        Some("free") => {
                            if let Some(resource) =
                                words.next().and_then(|word| word.parse().ok())
                            {
                                state.blobs.remove(&resource);
                                state.blobs_freed += 1;
                            }
                        }
                        _ => {}
                    }
                }
                Ok(buf.len())
            }
        }
    }

    fn close(&mut self, handle: Handle) {
        let mut state = self.state.borrow_mut();
        state.nodes.remove(&handle);
        state.clone_handles.remove(&handle);
    }

    fn segattach(
        &mut self,
        _attr: u32,
        _class: &[u8],
        _va: usize,
        len: usize,
        _fd: Handle,
    ) -> Result<usize, VenusError> {
        let mut state = self.state.borrow_mut();
        let memory = vec![0u8; len].into_boxed_slice();
        let base = memory.as_ptr() as usize;
        state.segments.insert(base, memory);
        Ok(base)
    }

    fn segdetach(&mut self, addr: usize) -> Result<(), VenusError> {
        self.state.borrow_mut().segments.remove(&addr);
        Ok(())
    }
}

/// A destination `GpuContext` and the state its transport recorded.
pub struct VenusNode {
    pub context: Arc<GpuContext<MockVenusTransport>>,
    pub state: Rc<RefCell<VenusMockState>>,
}

impl VenusNode {
    pub fn new() -> Self {
        let transport = MockVenusTransport::new();
        let state = transport.shared();
        let context = GpuContext::open(transport).expect("open Venus context");
        Self { context, state }
    }

    pub fn ctx_id(&self) -> u32 {
        self.context.ctx_id
    }
}

impl Default for VenusNode {
    fn default() -> Self {
        Self::new()
    }
}

/// The destination-side Venti/DRAM CAS reader for the replay ring.
pub struct VentiResolver<'a> {
    pub venti: &'a Venti01,
    pub blocks_rehydrated: usize,
    pub bytes_rehydrated: u64,
}

impl<'a> VentiResolver<'a> {
    pub fn new(venti: &'a Venti01) -> Self {
        Self { venti, blocks_rehydrated: 0, bytes_rehydrated: 0 }
    }
}

impl VentiWeightResolver for VentiResolver<'_> {
    fn rehydrate(
        &mut self,
        score: &[u8; 32],
        byte_size: u64,
        _new_res_id: GpuResId,
    ) -> Result<(), VenusError> {
        let bytes = self.venti.get(&r9_infer::venti_weights::Score(*score));
        if bytes.len() as u64 > byte_size {
            return Err(VenusError::Unsupported);
        }
        self.blocks_rehydrated += 1;
        self.bytes_rehydrated = self.bytes_rehydrated.saturating_add(byte_size);
        Ok(())
    }
}

/// The canonical 64-hex score spelling the ctl lines and tests use.
pub fn hex_score(score: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in score {
        out.push(char::from_digit((byte >> 4) as u32, 16).unwrap());
        out.push(char::from_digit((byte & 0xF) as u32, 16).unwrap());
    }
    out
}

/// Record the creation traffic one `#G` stage performs: an instance, a
/// device and one compute pipeline, followed by the weight/blob bindings.
///
/// Replay packets are 4-byte aligned, as the kernel's `SUBMIT_3D` bound
/// requires; the text after the `R9V1` tag is diagnostic only.
pub fn build_shadow_log(
    log: &mut VenusShadowLog,
    blob_bindings: &[BlobBinding],
) -> Result<(), String> {
    let instance = venus_packet(b"instance: tiny-llama stage 0");
    let device = venus_packet(b"device: venus capset 4");
    let pipeline = venus_packet(b"pipeline: rms_norm -> matvec -> rope -> softmax -> silu_mul");
    log.record_create(r9_venus::VenusCmdKind::CreateInstance, 0x1000, &instance)
        .map_err(|e| format!("{e:?}"))?;
    log.record_create(r9_venus::VenusCmdKind::CreateDevice, 0x1001, &device)
        .map_err(|e| format!("{e:?}"))?;
    log.record_create(r9_venus::VenusCmdKind::CreateComputePipeline, 0x1002, &pipeline)
        .map_err(|e| format!("{e:?}"))?;
    for binding in blob_bindings {
        log.record_blob_binding(binding).map_err(|e| format!("{e:?}"))?;
    }
    Ok(())
}

fn venus_packet(text: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(4 + text.len() + 3);
    bytes.extend_from_slice(b"R9V1");
    bytes.extend_from_slice(text);
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
    bytes
}

/// Install the destination remap table entries the replay needs.
pub fn remap_from_state(
    remap: &mut GpuResRemapTable,
    pairs: &[(u32, u32)],
) -> Result<(), String> {
    for (old, new) in pairs {
        remap.insert(*old, *new).map_err(|e| format!("{e:?}"))?;
    }
    Ok(())
}
