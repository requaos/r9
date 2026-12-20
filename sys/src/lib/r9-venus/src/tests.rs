use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use crate::replay::{
    BlobBinding, GpuResRemapTable, MAX_VENUS_REPLAY_BYTES, MigWireError, ReplayError,
    VentiWeightResolver, VenusCmdKind, VenusReplayHeader, VenusReplayRecordHdr, VenusShadowLog,
};
use crate::{
    BlobUsage, CloneSession, Cs, FsGpuTransport, FsOps, GpuBlob, GpuContext, GpuResId,
    GpuTransport, Handle, MAX_BLOB_SIZE, MAX_CMD_BUF, MappedBlob, Node, VenusCmdBuf, VenusError,
    VkExtent2D, VkRect2D, wire,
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
    /// Blobs whose bytes a test wrote out first; a `load` of any other
    /// answers with its offset in every byte.
    scripted: BTreeMap<u32, Vec<u8>>,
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
                        Some("load") => {
                            let resource: u32 = words.next().unwrap().parse().unwrap();
                            let at: u64 = words.next().unwrap().parse().unwrap();
                            let len: usize = words.next().unwrap().parse().unwrap();
                            let reply = match state.scripted.get(&resource) {
                                Some(bytes) => bytes[at as usize..at as usize + len].to_vec(),
                                None => {
                                    (0..len).map(|i| (at + i as u64) as u8).collect::<Vec<u8>>()
                                }
                            };
                            state.replies.entry(handle).or_default().push_back(reply);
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

#[derive(Default)]
struct RecordingResolver {
    calls: Vec<([u8; 32], u64, GpuResId)>,
}

impl VentiWeightResolver for RecordingResolver {
    fn rehydrate(
        &mut self,
        score: &[u8; 32],
        byte_size: u64,
        new_res_id: GpuResId,
    ) -> Result<(), VenusError> {
        self.calls.push((*score, byte_size, new_res_id));
        Ok(())
    }
}

fn shader_payload(object: u64, words: &[u32]) -> Vec<u8> {
    let mut cmds = VenusCmdBuf::new();
    cmds.create_shader_module(object, words).expect("shader payload");
    cmds.as_bytes().to_vec()
}

fn align8(value: usize) -> usize {
    (value + 7) & !7
}

#[test]
fn shadow_log_serializes_r9venus1_and_round_trips() {
    let spv = shader_payload(500, &[0x0723_0203, 1, 2, 3]);
    let mut pipeline = VenusCmdBuf::new();
    pipeline.create_shader_module(501, &[0x0723_0203, 9, 9]).unwrap();
    let pipeline_bytes = pipeline.as_bytes().to_vec();

    let mut log = VenusShadowLog::new();
    log.record_create(VenusCmdKind::CreateShaderModuleSpv, 100, &spv).expect("record");
    log.record_create(VenusCmdKind::CreateComputePipeline, 200, &pipeline_bytes).expect("record");
    let binding = BlobBinding {
        old_res_id: 7,
        byte_size: 32768,
        usage: BlobUsage::DeviceRenderTarget,
        wsys_surface_id: 0,
        slot_id: 2,
        venti_score: [0x5A; 32],
    };
    log.record_blob_binding(&binding).expect("binding");
    assert_eq!(log.live_object_count(), 3);
    assert_eq!((log.head_seq(), log.tail_seq()), (1, 3));

    let bytes = log.serialize().expect("serialize");
    assert_eq!(&bytes[0..8], b"R9VENUS1");
    assert_eq!(u16::from_le_bytes(bytes[8..10].try_into().unwrap()), 1);
    let hdr = VenusReplayHeader::decode(&bytes).expect("header");
    assert_eq!(hdr.record_count, 3);
    assert_eq!(hdr.head_seq, 1);
    assert_eq!(hdr.tail_seq, 3);
    assert_eq!(hdr.payload_byte_len as usize, bytes.len() - VenusReplayHeader::LEN);
    assert_eq!(hdr.payload_byte_len % 8, 0);
    assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 3);
    assert_eq!(u32::from_le_bytes(bytes[20..24].try_into().unwrap()), hdr.payload_byte_len);
    assert_eq!(u64::from_le_bytes(bytes[24..32].try_into().unwrap()), 1);
    assert_eq!(u64::from_le_bytes(bytes[32..40].try_into().unwrap()), 3);
    assert!(bytes[10..16].iter().all(|&b| b == 0));
    assert!(bytes[40..64].iter().all(|&b| b == 0));

    let mut cursor = VenusReplayHeader::LEN;
    let mut kinds = Vec::new();
    for _ in 0..hdr.record_count {
        let at = cursor;
        let rec = VenusReplayRecordHdr::decode(&bytes[at..at + 16]).expect("record hdr");
        assert!(matches!(rec.cmd_kind as u16, 1..=9));
        assert_eq!(u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()), rec.cmd_kind as u16);
        assert_eq!(&bytes[at + 2..at + 4], &[0, 0]);
        assert_eq!(
            u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()),
            rec.venus_pkt_len
        );
        assert_eq!(
            u64::from_le_bytes(bytes[at + 8..at + 16].try_into().unwrap()),
            rec.object_handle_id
        );
        kinds.push(rec.cmd_kind);
        cursor += 16 + align8(rec.venus_pkt_len as usize);
    }
    assert_eq!(
        kinds,
        vec![
            VenusCmdKind::CreateShaderModuleSpv,
            VenusCmdKind::CreateComputePipeline,
            VenusCmdKind::AllocateAndBindBlob
        ]
    );
    assert_eq!(cursor, bytes.len(), "records cover the payload exactly");

    let decoded = VenusShadowLog::decode(&bytes).expect("decode");
    assert_eq!(decoded.live_object_count(), 3);
    assert_eq!(decoded.serialize().expect("reserialize"), bytes);

    let mut pruned = VenusShadowLog::decode(&bytes).expect("decode");
    assert!(pruned.on_destroy_object(100));
    assert!(!pruned.on_destroy_object(999));
    let pruned_bytes = pruned.serialize().expect("pruned");
    assert_eq!(VenusReplayHeader::decode(&pruned_bytes).unwrap().record_count, 2);
    assert!(pruned_bytes.len() < bytes.len());

    let mut replaced = VenusShadowLog::new();
    replaced.record_create(VenusCmdKind::CreateShaderModuleSpv, 42, &spv).unwrap();
    replaced.record_create(VenusCmdKind::CreateShaderModuleSpv, 42, &pipeline_bytes).unwrap();
    assert_eq!(replaced.live_object_count(), 1, "same handle is idempotent");
    let replaced_bytes = replaced.serialize().unwrap();
    assert!(replaced_bytes.windows(pipeline_bytes.len()).any(|w| w == pipeline_bytes));
    assert!(!replaced_bytes.windows(spv.len()).any(|w| w == spv), "stale payload pruned");
}

#[test]
fn shadow_log_enforces_the_16_mib_ring_cap() {
    let payload_len =
        MAX_VENUS_REPLAY_BYTES as usize - VenusReplayHeader::LEN - VenusReplayRecordHdr::LEN;
    let payload = vec![0xABu8; payload_len];
    let mut log = VenusShadowLog::new();
    log.record_create(VenusCmdKind::CreateShaderModuleSpv, 1, &payload).expect("fills the ring");
    assert_eq!(log.serialized_len(), MAX_VENUS_REPLAY_BYTES as usize);
    assert_eq!(
        log.record_create(VenusCmdKind::CreateSamplerOrView, 2, &[0u8; 8]),
        Err(MigWireError::CountExceedsCeiling {
            count: log.live_payload_bytes() as u32 + 24,
            max: MAX_VENUS_REPLAY_BYTES,
        })
    );
    assert_eq!(log.live_object_count(), 1, "a refused record leaves the ring untouched");
    assert!(matches!(
        log.record_create(VenusCmdKind::CreateInstance, 3, &payload),
        Err(MigWireError::CountExceedsCeiling { .. })
    ));
    assert_eq!(log.live_object_count(), 1);

    let before = log.live_payload_bytes();
    let bigger = vec![0xCDu8; payload_len + 8];
    assert!(matches!(
        log.record_create(VenusCmdKind::CreateShaderModuleSpv, 1, &bigger),
        Err(MigWireError::CountExceedsCeiling { .. })
    ));
    assert_eq!(log.live_object_count(), 1, "a refused replacement keeps the live entry");
    assert_eq!(log.live_payload_bytes(), before);
}

#[test]
fn blob_binding_is_a_fixed_64_byte_metadata_record() {
    let binding = BlobBinding {
        old_res_id: 0x1122_3344,
        byte_size: 1 << 20,
        usage: BlobUsage::HostMappableStaging,
        wsys_surface_id: 77,
        slot_id: 9,
        venti_score: [0x42; 32],
    };
    let wire = binding.encode().expect("encode");
    assert_eq!(wire.len(), 64);
    assert_eq!(&wire[0..4], b"R9BB");
    assert_eq!(u32::from_le_bytes(wire[4..8].try_into().unwrap()), 0x1122_3344);
    assert_eq!(u64::from_le_bytes(wire[8..16].try_into().unwrap()), 1 << 20);
    assert_eq!(wire[17], 0x03, "Venti and rio flags");
    assert_eq!(u32::from_le_bytes(wire[20..24].try_into().unwrap()), 77);
    assert_eq!(&wire[32..64], &[0x42; 32]);
    assert_eq!(BlobBinding::decode(&wire).unwrap(), binding);

    let mut zero_score = binding;
    zero_score.venti_score = [0u8; 32];
    zero_score.wsys_surface_id = 0;
    let wire = zero_score.encode().unwrap();
    assert_eq!(wire[17], 0);
    assert_eq!(BlobBinding::decode(&wire).unwrap(), zero_score);

    let mut bad = binding.encode().unwrap();
    bad[0] = b'X';
    assert_eq!(BlobBinding::decode(&bad), Err(MigWireError::BadMagic));
    let mut bad = binding.encode().unwrap();
    bad[18] = 1;
    assert_eq!(BlobBinding::decode(&bad), Err(MigWireError::NonZeroReserved));
    let mut bad = binding.encode().unwrap();
    bad[17] |= 0x80;
    assert_eq!(BlobBinding::decode(&bad), Err(MigWireError::UnknownFlags(0x83)));
}

#[test]
fn replay_rehydrates_venti_weights_with_zero_wire_bytes() {
    let mock = MockTransport::new();
    let state = mock.shared();
    let ctx = GpuContext::open(mock).expect("context");
    let (new_weight, _) =
        ctx.alloc_blob_reply(1, 1 << 20, BlobUsage::DeviceRenderTarget).expect("weight target");
    let (new_kv, _) =
        ctx.alloc_blob_reply(2, 8192, BlobUsage::HostMappableStaging).expect("kv target");
    let (new_surface, _) =
        ctx.alloc_blob_reply(3, 4096, BlobUsage::DeviceRenderTarget).expect("surface target");
    let mut remap = GpuResRemapTable::new();
    remap.insert(7, new_weight).unwrap();
    remap.insert(8, new_kv).unwrap();
    remap.insert(9, new_surface).unwrap();

    let spv = shader_payload(500, &[0x0723_0203, 4, 5, 6]);
    let mut log = VenusShadowLog::new();
    log.record_create(VenusCmdKind::CreateShaderModuleSpv, 100, &spv).unwrap();
    log.record_blob_binding(&BlobBinding {
        old_res_id: 7,
        byte_size: 1 << 20,
        usage: BlobUsage::DeviceRenderTarget,
        wsys_surface_id: 0,
        slot_id: 1,
        venti_score: [0x5A; 32],
    })
    .unwrap();
    log.record_blob_binding(&BlobBinding {
        old_res_id: 8,
        byte_size: 8192,
        usage: BlobUsage::HostMappableStaging,
        wsys_surface_id: 0,
        slot_id: 2,
        venti_score: [0u8; 32],
    })
    .unwrap();
    log.record_blob_binding(&BlobBinding {
        old_res_id: 9,
        byte_size: 4096,
        usage: BlobUsage::DeviceRenderTarget,
        wsys_surface_id: 77,
        slot_id: 3,
        venti_score: [0u8; 32],
    })
    .unwrap();

    let ring = log.serialize().unwrap();
    assert!(ring.len() < 1 << 20, "the ring never carries weight payload bytes");

    let mut resolver = RecordingResolver::default();
    let stats = log.replay_into(&ctx, &mut remap, &mut resolver).expect("replay");
    assert_eq!(stats.records_replayed, 1);
    assert_eq!(stats.blob_bindings, 3);
    assert_eq!(stats.venti_weights, 1);
    assert_eq!(stats.weight_bytes_skipped, 1 << 20);
    assert_eq!(stats.mutable_blob_bytes, 8192 + 4096);
    assert_eq!(stats.wsys_bindings, 1);
    assert_eq!(stats.last_fence, Some(1));
    assert_eq!(resolver.calls, vec![([0x5A; 32], 1 << 20, new_weight)]);
    assert_eq!(remap.wsys_for(9), Some(77));

    let state = state.borrow();
    let cmd_handle = state.node_handle(1, Node::Cmd);
    assert_eq!(state.writes[&cmd_handle], spv);
    let ctl_handle = state.node_handle(1, Node::Ctl);
    let ctl = String::from_utf8_lossy(&state.writes[&ctl_handle]);
    assert!(ctl.contains(&format!("bindwsys {new_surface} 77\n")));
    assert_eq!(state.fence_last, 1);

    let mut no_remap = GpuResRemapTable::new();
    assert_eq!(
        log.replay_into(&ctx, &mut no_remap, &mut resolver),
        Err(ReplayError::MissingRemap { old_res_id: 7 })
    );
}

#[test]
fn res_remap_table_translates_and_keeps_wsys_bindings() {
    let mut table = GpuResRemapTable::new();
    assert_eq!(table.resolve(7), 7);
    assert!(table.insert(0, 1).is_err());
    assert!(table.insert(1, 0).is_err());
    table.insert(7, 70).unwrap();
    table.insert(7, 70).unwrap();
    assert_eq!(table.len(), 1);
    assert_eq!(table.resolve(7), 70);
    assert_eq!(table.resolve(8), 8);
    table.bind_wsys(7, 4242);
    assert_eq!(table.wsys_for(7), Some(4242));
    table.clear();
    assert!(table.is_empty());
    assert_eq!(table.wsys_for(7), None);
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

#[test]
fn cmd_buf_enforces_max_cmd_buf_including_header_and_payload_atomically() {
    // The payload alone fits, but its eight-byte header does not.
    let mut shader_buf = VenusCmdBuf::new();
    let words = vec![0u32; (MAX_CMD_BUF - 12) / 4];
    assert_eq!(
        shader_buf.create_shader_module(1, &words),
        Err(VenusError::OutOfBounds),
        "shader header + payload exceeding MAX_CMD_BUF must fail"
    );
    assert!(shader_buf.is_empty());
    assert_eq!(shader_buf.command_count(), 0);

    let mut push_buf = VenusCmdBuf::new();
    let big_data = vec![0u8; MAX_CMD_BUF];
    assert_eq!(
        push_buf.cmd_push_constants(1, 2, 0, 0, &big_data),
        Err(VenusError::OutOfBounds),
        "oversized push constants must fail before appending"
    );
    assert!(push_buf.is_empty());
    assert_eq!(push_buf.command_count(), 0);

    // Leave room for just the header to catch a partial command append.
    let mut near_full = VenusCmdBuf::new();
    let fill_words = vec![0u32; (MAX_CMD_BUF - 8 - 12 - 8) / 4];
    near_full.create_shader_module(1, &fill_words).expect("fits leaving 8 bytes");
    assert_eq!(near_full.len(), MAX_CMD_BUF - 8);
    assert_eq!(near_full.cmd_draw(1, 3, 1, 0, 0), Err(VenusError::OutOfBounds));
    assert_eq!(near_full.len(), MAX_CMD_BUF - 8, "failed cmd_draw must not mutate buffer");
    assert_eq!(near_full.command_count(), 1, "failed cmd_draw must not bump command_count");
}

#[test]
fn shadow_log_decode_rejects_overflowing_seq_and_blob_binding_trailing_bytes() {
    // The second record would wrap the sequence number.
    let mut raw = vec![0u8; VenusReplayHeader::LEN + 2 * VenusReplayRecordHdr::LEN];
    raw[0..8].copy_from_slice(b"R9VENUS1");
    raw[8..10].copy_from_slice(&1u16.to_le_bytes());
    raw[16..20].copy_from_slice(&2u32.to_le_bytes());
    raw[20..24].copy_from_slice(&(2 * VenusReplayRecordHdr::LEN as u32).to_le_bytes());
    raw[24..32].copy_from_slice(&u64::MAX.to_le_bytes());
    raw[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
    for i in 0..2 {
        let off = VenusReplayHeader::LEN + i * VenusReplayRecordHdr::LEN;
        raw[off..off + 2].copy_from_slice(&(VenusCmdKind::CreateInstance as u16).to_le_bytes());
        raw[off + 8..off + 16].copy_from_slice(&((i + 1) as u64).to_le_bytes());
    }
    assert!(
        VenusShadowLog::decode(&raw).is_err(),
        "head_seq=u64::MAX with 2 records must return Err instead of panicking on overflow"
    );

    let binding = BlobBinding {
        old_res_id: 1,
        byte_size: 4096,
        usage: BlobUsage::HostMappableStaging,
        wsys_surface_id: 0,
        slot_id: 1,
        venti_score: [0u8; 32],
    };
    let mut with_trailing = binding.encode().unwrap().to_vec();
    with_trailing.extend_from_slice(&[0u8; 8]);
    assert_eq!(BlobBinding::decode(&with_trailing), Err(MigWireError::TrailingBytes(8)));
}

#[test]
fn blob_alloc_frees_kernel_resource_when_reply_size_is_short() {
    let mock = MockTransport::new();
    let state = mock.shared();
    let ctx = GpuContext::open(mock).expect("context");
    let blob_handle = state.borrow().node_handle(1, Node::Blob);

    // A short allocation still gives the caller a resource to release.
    state.borrow_mut().blobs.insert(99, (4096, 1));
    state.borrow_mut().replies.entry(blob_handle).or_default().push_back(b"99 4096 1\n".to_vec());

    assert_eq!(
        GpuBlob::alloc(&ctx, 8192, BlobUsage::HostMappableStaging).err(),
        Some(VenusError::BlobAllocFailed)
    );
    assert!(
        !state.borrow().blobs.contains_key(&99),
        "short-size blob alloc failure must free the allocated resource id"
    );
}

/// What the host writes back when every command of `cs` succeeds, made
/// from the commands' reply shapes alone: every id 1, one physical device,
/// one memory type that is everything.
fn fake_replies(cs: &Cs) -> Vec<u8> {
    use crate::protocol::{MAX_MEMORY_HEAPS, MAX_MEMORY_TYPES, Shape};
    let mut bytes = Vec::new();
    let u32 = |bytes: &mut Vec<u8>, value: u32| bytes.extend_from_slice(&value.to_le_bytes());
    let u64 = |bytes: &mut Vec<u8>, value: u64| bytes.extend_from_slice(&value.to_le_bytes());
    for (cmd_type, shape, _) in cs.commands() {
        if shape == Shape::None {
            continue;
        }
        u32(&mut bytes, cmd_type);
        match shape {
            Shape::None | Shape::Unit => {}
            Shape::Result => u32(&mut bytes, 0),
            Shape::Create => {
                u32(&mut bytes, 0);
                u64(&mut bytes, 1);
                u64(&mut bytes, 1);
            }
            Shape::Queue => {
                u64(&mut bytes, 1);
                u64(&mut bytes, 1);
            }
            Shape::Ids => {
                u32(&mut bytes, 0);
                u64(&mut bytes, 1);
                u64(&mut bytes, 1);
            }
            Shape::Enumerate => {
                u32(&mut bytes, 0);
                u64(&mut bytes, 1);
                u32(&mut bytes, 1);
                u64(&mut bytes, 1);
                u64(&mut bytes, 1);
            }
            Shape::Requirements => {
                u64(&mut bytes, 1);
                u64(&mut bytes, 65536);
                u64(&mut bytes, 4096);
                u32(&mut bytes, 7);
            }
            Shape::MemoryProperties => {
                u64(&mut bytes, 1);
                u32(&mut bytes, 1);
                u64(&mut bytes, MAX_MEMORY_TYPES as u64);
                for _ in 0..MAX_MEMORY_TYPES {
                    u32(&mut bytes, 7);
                    u32(&mut bytes, 0);
                }
                u32(&mut bytes, 1);
                u64(&mut bytes, MAX_MEMORY_HEAPS as u64);
                for _ in 0..MAX_MEMORY_HEAPS {
                    u64(&mut bytes, 1 << 33);
                    u32(&mut bytes, 1);
                }
            }
        }
    }
    bytes
}

#[test]
fn the_ringless_client_submits_loads_and_exports() {
    use crate::Node;
    use crate::protocol::cmd;
    let transport = MockTransport::new();
    let shared = transport.shared();
    let client = crate::Ringless::open(transport).expect("the client opens");
    assert!(shared.borrow().init_seen, "the context says capset=venus");
    let reply_resource = client.reply_resource;
    assert_eq!(shared.borrow().blobs[&reply_resource], (crate::REPLY_BYTES, 1));

    // A batch: the host's answers are scripted into the reply blob.
    let device = client.new_object();
    let physical = client.new_object();
    let instance = client.new_object();
    assert_eq!((instance, physical, device), (3, 2, 1));
    let mut cs = client.batch();
    cs.create_instance("gfx05", 1 << 22, instance);
    cs.enumerate_physical_devices(instance, &[physical]).expect("writes");
    cs.get_physical_device_memory_properties(physical);
    cs.create_device(physical, device, &["VK_KHR_dynamic_rendering"], true).expect("writes");
    cs.get_device_queue2(device, 0, 1, client.new_object());
    cs.get_buffer_memory_requirements(device, client.new_object());
    cs.get_image_memory_requirements(device, client.new_object());
    shared.borrow_mut().scripted.insert(reply_resource, fake_replies(&cs));
    let replies = client.submit(&cs).expect("the batch's replies");
    // The reply stream's command answers first, then the seven of the batch.
    assert_eq!(replies.len(), 8);
    assert!(replies.iter().all(crate::Reply::is_ok));
    assert_eq!((replies[0].cmd_type, replies[0].ret), (cmd::SET_REPLY_COMMAND_STREAM_MESA, None));
    // The scripted host answers the id 1 to everything it is asked.
    assert_eq!(replies[1].id, Some(1));
    assert_eq!(replies[2].ids, vec![1]);
    let memory = replies[3].memory.clone().expect("the properties");
    assert_eq!(memory.find_type(crate::protocol::vk::MEMORY_PROPERTY_HOST_VISIBLE), Some(0));
    assert_eq!(replies[4].id, Some(1));
    assert_eq!(replies[5].ret, None, "vkGetDeviceQueue2 returns nothing");
    let wants = replies[6].requirements.expect("the buffer's requirements");
    assert_eq!((wants.size, wants.alignment, wants.memory_type_bits), (65536, 4096, 7));
    assert!(wants.allows(1) && !wants.allows(3));
    assert_eq!(replies[7].cmd_type, cmd::GET_IMAGE_MEMORY_REQUIREMENTS);
    assert_eq!(
        replies[7].requirements,
        Some(crate::protocol::Requirements { size: 65536, alignment: 4096, memory_type_bits: 7 })
    );
    {
        let state = shared.borrow();
        let cmd = state.node_handle(1, Node::Cmd);
        assert_eq!(state.writes[&cmd], cs.as_bytes().expect("the stream"));
        let fence = state.node_handle(1, Node::Fence);
        assert_eq!(state.writes[&fence], b"emit\n", "one emission per batch");
    }

    // An exported memory, and its bytes.
    let exported = client.export_memory(6, 65536).expect("exported");
    assert_eq!(shared.borrow().blobs[&exported], (65536, 6), "named by the memory's id");
    assert_eq!(client.export_memory(1 << 33, 4096).err(), Some(VenusError::OutOfBounds));
    let mut bytes = vec![0u8; 100_000];
    client.load(exported, 100, &mut bytes).expect("loaded");
    assert_eq!(&bytes[..4], &[100, 101, 102, 103]);
    assert_eq!(bytes[65435], (65435 + 100) as u8);
    assert_eq!(bytes[99_999], (99_999 + 100) as u8);
    {
        let state = shared.borrow();
        let blob = state.node_handle(1, Node::Blob);
        let writes = String::from_utf8_lossy(&state.writes[&blob]).into_owned();
        assert!(writes.contains("alloc 6 65536 export\n"), "{writes}");
        assert!(
            writes.contains(&format!("load {exported} 100 65536\n"))
                && writes.contains(&format!("load {exported} 65636 34464\n")),
            "a load over the cap is two: {writes}"
        );
    }
    client.free(exported).expect("freed");
    assert!(!shared.borrow().blobs.contains_key(&exported));

    // The readback, in the kernel's eight arguments.
    client.blit(exported, (0, 0, 128, 128), (16, 16), 512).expect("blit");
    let ctl = {
        let state = shared.borrow();
        String::from_utf8_lossy(&state.writes[&state.node_handle(1, Node::Ctl)]).into_owned()
    };
    assert!(ctl.ends_with("blit 2 0 0 128 128 16 16 512\n"), "{ctl}");
}
