#![forbid(unsafe_code)]

mod support;

use r9sl::mem::GuestMemory;
use r9sl::virtio::net::NET_HEADER_LEN;
use r9sl::virtio::queue::VIRTQ_DESC_F_WRITE;
use r9sl::virtio::{Net, VecNet};
use support::{BASE, Harness};

const MAC: [u8; 6] = [0x02, 0x72, 0x39, 0x00, 0x00, 0x01];

#[test]
fn guest_frames_transmit_and_host_frames_receive() {
    let mut h = Harness::new(1 << 20);
    let net = VecNet::new();
    let sent = net.clone();
    h.add(BASE, Net::new(MAC, net), 4);
    let (features, layouts) = h.handshake(BASE, &[8, 8]);
    assert_ne!(features & (1 << 5), 0, "VIRTIO_NET_F_MAC is offered");
    let rxq = layouts[0];
    let txq = layouts[1];

    assert_eq!(h.read_bytes(BASE + 0x100, 4).to_le_bytes()[..4], MAC[..4]);
    assert_eq!(h.read_bytes(BASE + 0x104, 2) as u16, u16::from_le_bytes([MAC[4], MAC[5]]));

    let frame = b"r9-net-frame";
    let tx = h.buffer(NET_HEADER_LEN + frame.len());
    h.vm.memory_mut().write_bytes(tx, &[0u8; NET_HEADER_LEN]).unwrap();
    h.vm.memory_mut().write_bytes(tx + NET_HEADER_LEN as u64, frame).unwrap();
    h.set_desc(&txq, 0, tx, (NET_HEADER_LEN + frame.len()) as u32, 0, 0);
    h.push_avail(&txq, 0);
    h.notify(BASE, 1);
    assert_eq!(sent.frames(), vec![frame.to_vec()]);
    assert_eq!(h.used(&txq), (1, 0, (NET_HEADER_LEN + frame.len()) as u32));

    let rx = h.buffer(256);
    h.set_desc(&rxq, 0, rx, 256, VIRTQ_DESC_F_WRITE, 0);
    h.push_avail(&rxq, 0);
    h.inject(0, frame);
    let (_, _, used) = h.used(&rxq);
    assert_eq!(used as usize, NET_HEADER_LEN + frame.len());
    let mut header = [0u8; NET_HEADER_LEN];
    h.vm.memory().read_bytes(rx, &mut header).unwrap();
    assert_eq!(header, [0u8; NET_HEADER_LEN]);
    let mut got = vec![0u8; frame.len()];
    h.vm.memory().read_bytes(rx + NET_HEADER_LEN as u64, &mut got).unwrap();
    assert_eq!(got, frame);
}
