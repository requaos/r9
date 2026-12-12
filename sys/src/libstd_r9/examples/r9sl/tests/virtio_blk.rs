#![forbid(unsafe_code)]

mod support;

use r9sl::mem::GuestMemory;
use r9sl::virtio::queue::{VIRTQ_DESC_F_NEXT, VIRTQ_DESC_F_WRITE};
use r9sl::virtio::{Blk, MemBlock};
use support::{BASE, Harness};

const SECTOR: usize = 512;

fn request_header(kind: u32, sector: u64) -> Vec<u8> {
    let mut header = vec![0u8; 16];
    header[0..4].copy_from_slice(&kind.to_le_bytes());
    header[8..16].copy_from_slice(&sector.to_le_bytes());
    header
}

#[test]
fn block_write_read_and_flush() {
    let mut h = Harness::new(1 << 20);
    let disk = MemBlock::new(8 * SECTOR);
    let disk_handle = disk.clone();
    h.add(BASE, Blk::new(disk), 2);
    let (_, layouts) = h.handshake(BASE, &[8]);
    assert_eq!(h.read_bytes(BASE + 0x100, 8), 8, "capacity is eight 512-byte sectors");

    let q = layouts[0];
    let mut pattern = vec![0u8; SECTOR];
    for (i, byte) in pattern.iter_mut().enumerate() {
        *byte = (i % 251) as u8;
    }

    let header = h.buffer(16);
    h.vm.memory_mut().write_bytes(header, &request_header(1, 1)).unwrap();
    let data = h.buffer(SECTOR);
    h.vm.memory_mut().write_bytes(data, &pattern).unwrap();
    let status = h.buffer(1);
    h.set_desc(&q, 0, header, 16, VIRTQ_DESC_F_NEXT, 1);
    h.set_desc(&q, 1, data, SECTOR as u32, VIRTQ_DESC_F_NEXT, 2);
    h.set_desc(&q, 2, status, 1, VIRTQ_DESC_F_WRITE, 0);
    h.push_avail(&q, 0);
    h.notify(BASE, 0);

    assert_eq!(h.vm.memory().read_u8(status).unwrap(), 0, "OUT succeeded");
    assert_eq!(h.used(&q), (1, 0, 1));
    assert_eq!(&disk_handle.bytes()[SECTOR..2 * SECTOR], &pattern[..]);
    assert_eq!(disk_handle.flush_count(), 0);

    let read_header = h.buffer(16);
    h.vm.memory_mut().write_bytes(read_header, &request_header(0, 1)).unwrap();
    let read_data = h.buffer(SECTOR);
    let read_status = h.buffer(1);
    h.set_desc(&q, 0, read_header, 16, VIRTQ_DESC_F_NEXT, 1);
    h.set_desc(&q, 1, read_data, SECTOR as u32, VIRTQ_DESC_F_WRITE | VIRTQ_DESC_F_NEXT, 2);
    h.set_desc(&q, 2, read_status, 1, VIRTQ_DESC_F_WRITE, 0);
    h.push_avail(&q, 0);
    h.notify(BASE, 0);

    assert_eq!(h.vm.memory().read_u8(read_status).unwrap(), 0, "IN succeeded");
    let mut got = vec![0u8; SECTOR];
    h.vm.memory().read_bytes(read_data, &mut got).unwrap();
    assert_eq!(got, pattern);
    assert_eq!(h.used(&q), (2, 0, 1));

    let flush_header = h.buffer(16);
    h.vm.memory_mut().write_bytes(flush_header, &request_header(4, 0)).unwrap();
    let flush_status = h.buffer(1);
    h.set_desc(&q, 0, flush_header, 16, VIRTQ_DESC_F_NEXT, 1);
    h.set_desc(&q, 1, flush_status, 1, VIRTQ_DESC_F_WRITE, 0);
    h.push_avail(&q, 0);
    h.notify(BASE, 0);
    assert_eq!(h.vm.memory().read_u8(flush_status).unwrap(), 0, "FLUSH succeeded");
    assert_eq!(disk_handle.flush_count(), 1);
    assert_eq!(h.used(&q), (3, 0, 1));
}
