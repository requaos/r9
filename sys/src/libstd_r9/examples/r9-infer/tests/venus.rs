use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use r9_infer::model::{ComputeBackend, CpuBackend, LlamaConfig, ModelWeights, VenusBackend};
use r9_infer::pipeline::Pipeline;
use r9_venus::{CloneSession, GpuContext, GpuTransport, Handle, Node, VenusError};

#[derive(Default)]
struct MockState {
    next_handle: i32,
    next_res: u32,
    clone_handle: Option<Handle>,
    nodes: BTreeMap<Handle, Node>,
    blob_replies: VecDeque<Vec<u8>>,
    blobs: BTreeMap<u32, (usize, u32)>,
    blobs_freed: usize,
    segments: BTreeMap<usize, Box<[u8]>>,
    fence_last: u64,
    fence_completed: u64,
    cmd_bytes: Vec<u8>,
}

#[derive(Clone)]
struct MockTransport {
    state: Rc<RefCell<MockState>>,
}

impl MockTransport {
    fn new() -> MockTransport {
        MockTransport {
            state: Rc::new(RefCell::new(MockState {
                next_handle: 1000,
                next_res: 1,
                fence_completed: 0,
                ..MockState::default()
            })),
        }
    }
}

impl GpuTransport for MockTransport {
    fn open_clone(&mut self) -> Result<CloneSession, VenusError> {
        let mut state = self.state.borrow_mut();
        let handle = state.next_handle;
        state.next_handle += 1;
        state.clone_handle = Some(handle);
        Ok(CloneSession { ctx_id: 1, handle })
    }

    fn open_node(&mut self, _ctx_id: u32, node: Node) -> Result<Handle, VenusError> {
        let mut state = self.state.borrow_mut();
        let handle = state.next_handle;
        state.next_handle += 1;
        state.nodes.insert(handle, node);
        Ok(handle)
    }

    fn read(&mut self, handle: Handle, buf: &mut [u8]) -> Result<usize, VenusError> {
        let mut state = self.state.borrow_mut();
        if Some(handle) == state.clone_handle {
            let text = b"1\n";
            let n = text.len().min(buf.len());
            buf[..n].copy_from_slice(&text[..n]);
            return Ok(n);
        }
        let node = *state.nodes.get(&handle).ok_or(VenusError::ReadFailed(-1))?;
        match node {
            Node::Fence => {
                let text = format!("{} {}\n", state.fence_completed, state.fence_last);
                let n = text.len().min(buf.len());
                buf[..n].copy_from_slice(&text.as_bytes()[..n]);
                Ok(n)
            }
            Node::Blob => {
                let reply = state.blob_replies.pop_front().ok_or(VenusError::ReadFailed(-1))?;
                let n = reply.len().min(buf.len());
                buf[..n].copy_from_slice(&reply[..n]);
                Ok(n)
            }
            Node::Ctl | Node::Cmd => Ok(0),
        }
    }

    fn write(&mut self, handle: Handle, buf: &[u8]) -> Result<usize, VenusError> {
        let mut state = self.state.borrow_mut();
        let node = *state.nodes.get(&handle).ok_or(VenusError::WriteFailed(-1))?;
        match node {
            Node::Ctl => {}
            Node::Cmd => state.cmd_bytes.extend_from_slice(buf),
            Node::Fence => {
                let text = std::str::from_utf8(buf).map_err(|_| VenusError::WriteFailed(-1))?;
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    match words.next() {
                        Some("emit") => {
                            state.fence_last += 1;
                            state.fence_completed = state.fence_last;
                        }
                        Some("wait") => {
                            if let Some(target) = words.next().and_then(|word| word.parse().ok()) {
                                state.fence_completed = target;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Node::Blob => {
                let text = std::str::from_utf8(buf).map_err(|_| VenusError::WriteFailed(-1))?;
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    match words.next() {
                        Some("alloc") => {
                            let slot: u32 = words.next().unwrap().parse().unwrap();
                            let size: usize = words.next().unwrap().parse().unwrap();
                            let resource = state.next_res;
                            state.next_res += 1;
                            state.blobs.insert(resource, (size, slot));
                            state
                                .blob_replies
                                .push_back(format!("{resource} {size} {slot}\n").into_bytes());
                        }
                        Some("free") => {
                            let resource: u32 = words.next().unwrap().parse().unwrap();
                            state.blobs.remove(&resource);
                            state.blobs_freed += 1;
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(buf.len())
    }

    fn close(&mut self, handle: Handle) {
        let mut state = self.state.borrow_mut();
        state.nodes.remove(&handle);
        if Some(handle) == state.clone_handle {
            state.clone_handle = None;
        }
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

#[test]
fn venus_backend_dispatches_primitives_and_matches_the_cpu() {
    let mock = MockTransport::new();
    let state = Rc::clone(&mock.state);
    let ctx = GpuContext::open(mock).unwrap();
    let mut venus = VenusBackend::new(ctx, CpuBackend);
    let mut cpu = CpuBackend;

    let x = vec![0.5f32, -1.0, 2.0, 0.25];
    let gain = vec![1.0f32, 0.5, 2.0, -1.0];
    let left = venus.rms_norm(&x, &gain, 1e-5).unwrap();
    let right = cpu.rms_norm(&x, &gain, 1e-5).unwrap();
    assert_eq!(bits(&left), bits(&right));

    let weight = vec![1.0f32, 2.0, -1.0, 0.5, 0.25, -2.0];
    let input = vec![3.0f32, -4.0];
    let left = venus.matvec(&weight, 3, 2, &input).unwrap();
    let right = cpu.matvec(&weight, 3, 2, &input).unwrap();
    assert_eq!(bits(&left), bits(&right));

    let mut left = vec![0.5f32, 1.5, -2.0, 0.25];
    let mut right = left.clone();
    venus.rope(&mut left, 2, 5, 10_000.0).unwrap();
    cpu.rope(&mut right, 2, 5, 10_000.0).unwrap();
    assert_eq!(bits(&left), bits(&right));

    let mut left = vec![1.0f32, 2.0, 3.0, -1.0];
    let mut right = left.clone();
    venus.softmax(&mut left).unwrap();
    cpu.softmax(&mut right).unwrap();
    assert_eq!(bits(&left), bits(&right));

    let gate = vec![0.5f32, -1.5, 2.0];
    let up = vec![1.0f32, 2.0, -3.0];
    let left = venus.silu_mul(&gate, &up).unwrap();
    let right = cpu.silu_mul(&gate, &up).unwrap();
    assert_eq!(bits(&left), bits(&right));

    assert_eq!(venus.name(), "venus");
    assert_eq!(venus.dispatches(), 5);
    assert!(venus.staged_bytes() > 0);
    assert_eq!(venus.context().ctx_id, 1);

    let state = state.borrow();
    assert!(!state.cmd_bytes.is_empty());
    assert_eq!(state.fence_last, 5);
    assert!(state.blobs.is_empty(), "every staging blob was freed");
    assert_eq!(state.blobs_freed, 5);
    assert!(state.segments.is_empty(), "every mapping was detached");
}

#[test]
fn a_whole_stage_runs_through_venus_command_buffers() {
    let config = LlamaConfig {
        n_layers: 2,
        n_heads: 2,
        n_kv_heads: 1,
        hidden: 8,
        ffn: 16,
        vocab: 32,
        max_seq: 16,
        norm_eps: 1e-5,
        rope_theta: 10_000.0,
    };
    let model = Arc::new(ModelWeights::synthetic(config, 0xabc).unwrap());
    let prompt = vec![1u32, 2, 3];

    let mut cpu = Pipeline::single(Arc::clone(&model), Box::new(CpuBackend)).unwrap();
    let expected = cpu.logits_for(&prompt).unwrap();

    let mock = MockTransport::new();
    let state = Rc::clone(&mock.state);
    let ctx = GpuContext::open(mock).unwrap();
    let venus = VenusBackend::new(ctx, CpuBackend);
    let mut pipeline = Pipeline::single(Arc::clone(&model), Box::new(venus)).unwrap();
    let actual = pipeline.logits_for(&prompt).unwrap();
    assert_eq!(bits(&actual), bits(&expected));

    let state = state.borrow();
    assert!(!state.cmd_bytes.is_empty());
    assert!(state.fence_last > 10);
    assert!(state.blobs.is_empty());
    assert!(state.segments.is_empty());
}

fn bits(values: &[f32]) -> Vec<u32> {
    values.iter().map(|value| value.to_bits()).collect()
}
