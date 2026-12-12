#![forbid(unsafe_code)]

mod support;

use std::cell::RefCell;
use std::rc::Rc;

use r9_venus::VenusCmdBuf;
use r9sl::mem::GuestMemory;
use r9sl::virtio::gpu::{VIRTIO_GPU_CMD_SUBMIT_3D, VIRTIO_GPU_RESP_OK_NODATA};
use r9sl::virtio::queue::{VIRTQ_DESC_F_NEXT, VIRTQ_DESC_F_WRITE};
use r9sl::virtio::{Gpu, VenusForwarder, VirtioError};
use support::{BASE, Harness};

type Seen = Rc<RefCell<Vec<(u32, Vec<u8>)>>>;

#[derive(Clone, Default)]
struct RecordingForwarder {
    seen: Seen,
}

impl VenusForwarder for RecordingForwarder {
    fn submit(&mut self, ctx_id: u32, commands: &[u8]) -> Result<(), VirtioError> {
        self.seen.borrow_mut().push((ctx_id, commands.to_vec()));
        Ok(())
    }
}

#[test]
fn submit_3d_is_forwarded_to_the_venus_seam() {
    let mut h = Harness::new(1 << 20);
    let forwarder = RecordingForwarder::default();
    let seen = forwarder.seen.clone();
    h.add(BASE, Gpu::new(forwarder), 16);
    let (_, layouts) = h.handshake(BASE, &[8, 8]);
    let q = layouts[0];

    let mut commands = VenusCmdBuf::new();
    commands.destroy_shader_module(7).unwrap();
    let stream = commands.finish().unwrap().to_vec();

    let mut request = vec![0u8; 24];
    request[0..4].copy_from_slice(&VIRTIO_GPU_CMD_SUBMIT_3D.to_le_bytes());
    request[8..16].copy_from_slice(&9u64.to_le_bytes());
    request[16..20].copy_from_slice(&4u32.to_le_bytes());
    request.extend_from_slice(&stream);

    let request_gpa = h.buffer(request.len());
    h.vm.memory_mut().write_bytes(request_gpa, &request).unwrap();
    let response_gpa = h.buffer(64);
    h.set_desc(&q, 0, request_gpa, request.len() as u32, VIRTQ_DESC_F_NEXT, 1);
    h.set_desc(&q, 1, response_gpa, 24, VIRTQ_DESC_F_WRITE, 0);
    h.push_avail(&q, 0);
    h.notify(BASE, 0);

    assert_eq!(seen.borrow().len(), 1);
    assert_eq!(seen.borrow()[0].0, 4);
    assert_eq!(seen.borrow()[0].1, stream);
    assert_eq!(h.used(&q), (1, 0, 24));
    assert_eq!(h.vm.memory().read_u32(response_gpa).unwrap(), VIRTIO_GPU_RESP_OK_NODATA);
    assert_eq!(h.vm.memory().read_u64(response_gpa + 8).unwrap(), 9);
}
