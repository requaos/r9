use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use crate::{
    BlobUsage, CloneSession, FsGpuTransport, FsOps, GpuBlob, GpuContext, GpuTransport, Handle,
    MAX_BLOB_SIZE, MAX_CMD_BUF, MappedBlob, Node, VenusCmdBuf, VenusError, VkExtent2D, VkRect2D,
    wire,
};

#[derive(Clone, Debug)]
struct MockNode {
    ctx: u32,
    node: Node,
}

#[derive(Default)]
struct MockState {
    next_ctx: u32,
    next_handle: i32,
    next_res: u32,
    clone_handles: BTreeMap<Handle, u32>,
    nodes: BTreeMap<Handle, MockNode>,
    writes: BTreeMap<Handle, Vec<u8>>,
    replies: BTreeMap<Handle, VecDeque<Vec<u8>>>,
    fence_last: u64,
    fence_completed: u64,
    auto_complete: bool,
    blobs: BTreeMap<u32, (usize, u32)>,
    segments: BTreeMap<usize, Box<[u8]>>,
    seg_calls: Vec<(Vec<u8>, Handle)>,
    init_seen: bool,
}

impl MockState {
    fn new() -> Self {
        Self { next_ctx: 1, next_handle: 1000, next_res: 1, auto_complete: true, ..Self::default() }
    }

    fn complete_fences(&mut self) {
        self.fence_completed = self.fence_last;
    }

    fn node_handle(&self, ctx: u32, node: Node) -> Handle {
        self.nodes
            .iter()
            .find(|(_, entry)| entry.ctx == ctx && entry.node == node)
            .map(|(handle, _)| *handle)
            .expect("node is open")
    }
}

#[derive(Clone)]
struct MockTransport {
    state: Rc<RefCell<MockState>>,
}

impl MockTransport {
    fn new() -> Self {
        Self { state: Rc::new(RefCell::new(MockState::new())) }
    }

    fn shared(&self) -> Rc<RefCell<MockState>> {
        Rc::clone(&self.state)
    }
}

impl GpuTransport for MockTransport {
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
        state.nodes.insert(handle, MockNode { ctx: ctx_id, node });
        Ok(handle)
    }

    fn read(&mut self, handle: Handle, buf: &mut [u8]) -> Result<usize, VenusError> {
        let mut state = self.state.borrow_mut();
        if let Some(ctx) = state.clone_handles.get(&handle).copied() {
            let text = format!("{ctx}\n");
            let n = text.len().min(buf.len());
            buf[..n].copy_from_slice(&text.as_bytes()[..n]);
            return Ok(n);
        }
        let Some(entry) = state.nodes.get(&handle).cloned() else {
            return Err(VenusError::ReadFailed(-1));
        };
        match entry.node {
            Node::Fence => {
                let text = format!("{} {}\n", state.fence_completed, state.fence_last);
                let n = text.len().min(buf.len());
                buf[..n].copy_from_slice(&text.as_bytes()[..n]);
                Ok(n)
            }
            Node::Blob => {
                let Some(reply) = state.replies.get_mut(&handle).and_then(|q| q.pop_front()) else {
                    return Err(VenusError::ReadFailed(-1));
                };
                let n = reply.len().min(buf.len());
                buf[..n].copy_from_slice(&reply[..n]);
                Ok(n)
            }
            Node::Ctl | Node::Cmd => Ok(0),
        }
    }

    fn write(&mut self, handle: Handle, buf: &[u8]) -> Result<usize, VenusError> {
        let mut state = self.state.borrow_mut();
        let Some(entry) = state.nodes.get(&handle).cloned() else {
            return Err(VenusError::WriteFailed(-1));
        };
        state.writes.entry(handle).or_default().extend_from_slice(buf);
        match entry.node {
            Node::Ctl => {
                if buf.windows(17).any(|w| w == b"init capset=venus") {
                    state.init_seen = true;
                }
            }
            Node::Fence => {
                let text = std::str::from_utf8(buf).map_err(|_| VenusError::WriteFailed(-1))?;
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    match words.next() {
                        Some("emit") => {
                            state.fence_last += 1;
                            if state.auto_complete {
                                state.fence_completed = state.fence_last;
                            }
                        }
                        Some("wait") => {
                            if let Some(target) = words.next().and_then(|w| w.parse::<u64>().ok())
                                && state.auto_complete
                            {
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
                                .replies
                                .entry(handle)
                                .or_default()
                                .push_back(format!("{resource} {size} {slot}\n").into_bytes());
                        }
                        Some("free") => {
                            let resource: u32 = words.next().unwrap().parse().unwrap();
                            state.blobs.remove(&resource);
                        }
                        _ => {}
                    }
                }
            }
            Node::Cmd => {}
        }
        Ok(buf.len())
    }

    fn close(&mut self, handle: Handle) {
        let mut state = self.state.borrow_mut();
        state.nodes.remove(&handle);
        state.clone_handles.remove(&handle);
        state.replies.remove(&handle);
    }

    fn segattach(
        &mut self,
        _attr: u32,
        class: &[u8],
        _va: usize,
        len: usize,
        fd: Handle,
    ) -> Result<usize, VenusError> {
        let mut state = self.state.borrow_mut();
        if len == 0 {
            return Err(VenusError::OutOfBounds);
        }
        let memory = vec![0u8; len].into_boxed_slice();
        let base = memory.as_ptr() as usize;
        state.segments.insert(base, memory);
        state.seg_calls.push((class.to_vec(), fd));
        Ok(base)
    }

    fn segdetach(&mut self, addr: usize) -> Result<(), VenusError> {
        self.state.borrow_mut().segments.remove(&addr);
        Ok(())
    }
}

#[test]
fn context_open_reads_the_id_and_opens_the_nodes() {
    let mock = MockTransport::new();
    let state = mock.shared();
    let ctx = GpuContext::open(mock).expect("context");
    assert_eq!(ctx.ctx_id, 1);
    {
        let state = state.borrow();
        assert!(state.init_seen, "init capset=venus is written to ctl");
        for node in [Node::Ctl, Node::Cmd, Node::Blob, Node::Fence] {
            assert!(state.nodes.values().any(|entry| entry.ctx == 1 && entry.node == node));
        }
    }
    assert_eq!(ctx.alloc_venus_object_id(), 100);
    assert_eq!(ctx.alloc_venus_object_id(), 101);
}

#[test]
fn command_stream_submits_and_signals_a_fence() {
    let mock = MockTransport::new();
    let state = mock.shared();
    let ctx = GpuContext::open(mock).expect("context");
    let mut cmds = VenusCmdBuf::new();
    cmds.create_shader_module(7, &[0x0723_0203, 1, 2, 3]).unwrap();
    cmds.queue_submit(1, 2).unwrap();
    ctx.submit_bytes(cmds.as_bytes()).expect("queue");
    let fence = ctx.flush_and_signal_fence().expect("emit");
    assert_eq!(fence, 1);
    let state = state.borrow();
    let cmd_handle = state.node_handle(1, Node::Cmd);
    assert_eq!(state.writes[&cmd_handle], cmds.as_bytes());
    assert_eq!(state.fence_last, 1);
    assert_eq!(state.fence_completed, 1);
    assert_eq!(wire::parse_header(cmds.as_bytes()).unwrap().cmd_type, 39);
}

#[test]
fn fence_wait_polls_until_the_backend_retires_it() {
    let mock = MockTransport::new();
    let state = mock.shared();
    state.borrow_mut().auto_complete = false;
    let ctx = GpuContext::open(mock).expect("context");
    let mut cmds = VenusCmdBuf::new();
    cmds.cmd_draw(1, 3, 1, 0, 0).unwrap();
    ctx.submit_bytes(cmds.as_bytes()).unwrap();
    let fence = ctx.flush_and_signal_fence().unwrap();
    assert_eq!(fence, 1);
    assert_eq!(ctx.wait_fence(fence), Err(VenusError::FenceTimeout));
    state.borrow_mut().complete_fences();
    ctx.wait_fence(fence).expect("retired");
}

#[test]
fn blob_alloc_maps_writes_and_frees() {
    let mock = MockTransport::new();
    let state = mock.shared();
    let ctx = GpuContext::open(mock).expect("context");
    let blob = GpuBlob::alloc(&ctx, 5000, BlobUsage::HostMappableStaging).expect("blob");
    assert_eq!(blob.size_bytes, 8192);
    assert_eq!(blob.gpu_res_id, 1);
    assert_eq!(blob.blob_slot_id, 1);
    assert_eq!(blob.segment_class(), "gpu-blob-1-1");
    {
        let state = state.borrow();
        assert_eq!(state.blobs.get(&1), Some(&(8192, 1)));
    }
    let blob_fd = state.borrow().node_handle(1, Node::Blob);
    let mut mapped = MappedBlob::attach(blob).expect("map");
    assert_eq!(mapped.gpu_res_id(), Some(1));
    assert_eq!(mapped.len(), 8192);
    mapped.write_at(0, b"hello venus").unwrap();
    assert_eq!(&mapped.as_slice()[..11], b"hello venus");
    assert!(mapped.write_at(8188, b"too long").is_err());
    {
        let state = state.borrow();
        assert_eq!(state.segments.len(), 1);
        let (class, fd) = state.seg_calls.last().unwrap();
        assert_eq!(class, b"gpu-blob-1-1");
        assert_eq!(*fd, blob_fd);
    }
    drop(mapped);
    let state = state.borrow();
    assert!(state.segments.is_empty(), "drop detaches the segment");
    assert!(state.blobs.is_empty(), "drop frees the resource");
}

#[test]
fn blob_bounds_and_usage_are_checked() {
    let mock = MockTransport::new();
    let ctx = GpuContext::open(mock).expect("context");
    assert!(GpuBlob::alloc(&ctx, 0, BlobUsage::HostMappableStaging).is_err());
    assert!(GpuBlob::alloc(&ctx, MAX_BLOB_SIZE + 1, BlobUsage::HostMappableStaging).is_err());
    let target = GpuBlob::alloc(&ctx, 4096, BlobUsage::DeviceRenderTarget).expect("target");
    assert_eq!(MappedBlob::attach(target).err(), Some(VenusError::SegmentMapFailed));
    let blob = GpuBlob::alloc(&ctx, 4096, BlobUsage::HostMappableStaging).expect("staging");
    assert!(blob.write_at(4095, b"xy").is_err());
}

#[test]
fn wire_builder_and_validator_refuse_bad_headers_and_oob() {
    assert_eq!(wire::parse_header(&[]).err(), Some(VenusError::OutOfBounds));
    assert_eq!(wire::parse_header(&[0; 4]).err(), Some(VenusError::OutOfBounds));
    let bad = [0xFFu8, 0xFF, 0, 0, 0, 0, 0, 0];
    assert_eq!(wire::parse_header(&bad).err(), Some(VenusError::InvalidHeader));
    assert_eq!(wire::validate_stream(&[]).err(), Some(VenusError::OutOfBounds));

    let mut cmds = VenusCmdBuf::new();
    cmds.cmd_set_scissor(1, VkRect2D { x: -1, y: 2, width: 3, height: 4 }).unwrap();
    cmds.cmd_copy_buffer_to_image(1, 2, 3, VkExtent2D { width: 64, height: 32 }).unwrap();
    assert_eq!(cmds.command_count(), 2);
    assert_eq!(cmds.finish().unwrap(), cmds.as_bytes());
    assert_eq!(wire::parse_header(cmds.as_bytes()).unwrap().cmd_type, wire::VN_CMD_CMD_SET_SCISSOR);

    let mut push = VenusCmdBuf::new();
    assert_eq!(
        push.cmd_push_constants(1, 2, 0, 0, &[1, 2, 3]).err(),
        Some(VenusError::OutOfBounds)
    );
    let mut huge = VenusCmdBuf::new();
    let words = vec![0u32; MAX_CMD_BUF / 4];
    assert_eq!(huge.create_shader_module(1, &words).err(), Some(VenusError::OutOfBounds));
    assert_eq!(VenusCmdBuf::new().finish().err(), Some(VenusError::OutOfBounds));
}

#[test]
fn fs_transport_formats_paths_and_segattach_fd() {
    let fs = MockFs { expected_ctx: 7, ..Default::default() };
    let mut transport = FsGpuTransport::new(fs);
    let session = transport.open_clone().expect("clone");
    assert_eq!(session.ctx_id, 7);
    let cmd = transport.open_node(7, Node::Cmd).expect("cmd");
    assert!(cmd > 0);
    let base = transport.segattach(0, b"gpu-blob-7-3", 0, 8192, cmd).expect("mapped");
    assert_eq!(base, 0x20_0000);
    transport.segdetach(base).unwrap();
    let fs = transport.ops();
    assert!(fs.paths.iter().any(|p| p == b"/dev/gpu/clone\0"));
    assert!(fs.paths.iter().any(|p| p == b"/dev/gpu/7/cmd\0"));
    assert_eq_bytes(&fs.last_seg_class, b"gpu-blob-7-3\0");
    assert_eq!(fs.last_seg_fd, cmd);
}

fn assert_eq_bytes(left: &[u8], right: &[u8]) {
    assert_eq!(left, right);
}

#[derive(Default)]
struct MockFs {
    paths: Vec<Vec<u8>>,
    next_fd: Handle,
    clone_fd: Handle,
    expected_ctx: u32,
    last_seg_class: Vec<u8>,
    last_seg_fd: Handle,
}

impl FsOps for MockFs {
    fn open(&mut self, path: &[u8], _mode: u32) -> Result<Handle, i32> {
        self.paths.push(path.to_vec());
        self.next_fd += 1;
        if path.ends_with(b"/clone\0") {
            self.clone_fd = self.next_fd;
        }
        Ok(self.next_fd)
    }

    fn read(&mut self, fd: Handle, buf: &mut [u8]) -> Result<usize, i32> {
        if fd == self.clone_fd {
            let text = format!("{}\n", self.expected_ctx);
            let n = text.len().min(buf.len());
            buf[..n].copy_from_slice(&text.as_bytes()[..n]);
            return Ok(n);
        }
        Ok(0)
    }

    fn write(&mut self, _fd: Handle, buf: &[u8]) -> Result<usize, i32> {
        Ok(buf.len())
    }

    fn close(&mut self, _fd: Handle) {}

    fn segattach_fd(
        &mut self,
        _attr: u32,
        class: &[u8],
        _va: usize,
        len: usize,
        fd: Handle,
    ) -> Result<usize, i32> {
        if len == 0 {
            return Err(-1);
        }
        self.last_seg_class = class.to_vec();
        self.last_seg_fd = fd;
        Ok(0x20_0000)
    }

    fn segdetach(&mut self, _addr: usize) -> Result<(), i32> {
        Ok(())
    }
}
