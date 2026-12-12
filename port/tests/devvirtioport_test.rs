//! Host pins for the `#P` (`/dev/virtio-ports`) VirtIO multiport console
//! core (Phase M.1).
//!
//! The mock transport scripts host control messages and per-port bytes, so
//! the tests exercise exactly what `/bin/r9-cc` sees: the control handshake,
//! the sanitized name table and `cc` alias, host-disconnect EOF, chunked TX,
//! ring-buffered RX and the bounded port table.

use port::dat::{Chan, ORDWR, OREAD, OWRITE};
use port::devvirtioport::{
    CC_ALIAS_NAME, CC_PORT_NAME, ConsoleConfig, ConsoleControlHdr, DMA_CHUNK_BYTES,
    MAX_PORT_NAME_LEN, MAX_VIRTIO_PORTS, MockVirtioPortBackend, PortRxRing, QID_CC_ALIAS_BIT,
    QID_PORTS_CTL, QID_PORTS_DIR, VIRTIO_CONSOLE_CONSOLE_PORT, VIRTIO_CONSOLE_DEVICE_ADD,
    VIRTIO_CONSOLE_DEVICE_READY, VIRTIO_CONSOLE_DEVICE_REMOVE, VIRTIO_CONSOLE_F_MULTIPORT,
    VIRTIO_CONSOLE_PORT_NAME, VIRTIO_CONSOLE_PORT_OPEN, VIRTIO_CONSOLE_PORT_READY,
    VIRTIO_CONSOLE_RESIZE, VIRTIO_F_VERSION_1, VirtioPortDevice, encode_control,
    negotiate_features, qid_cc_alias, qid_port, qid_port_id, queue_pair_for_port,
    sanitize_port_name,
};

fn device() -> VirtioPortDevice<MockVirtioPortBackend> {
    VirtioPortDevice::new(MockVirtioPortBackend::new()).expect("device")
}

fn add_port(dev: &mut VirtioPortDevice<MockVirtioPortBackend>, id: u32) {
    dev.backend_mut().push_control_event(id, VIRTIO_CONSOLE_DEVICE_ADD, 0);
    dev.poll();
}

fn name_port(dev: &mut VirtioPortDevice<MockVirtioPortBackend>, id: u32, name: &[u8]) -> u16 {
    let message =
        encode_control(ConsoleControlHdr { id, event: VIRTIO_CONSOLE_PORT_NAME, value: 0 }, name);
    dev.handle_control(&message).expect("port name")
}

fn host_open(dev: &mut VirtioPortDevice<MockVirtioPortBackend>, id: u32, open: bool) {
    dev.backend_mut().push_control_event(id, VIRTIO_CONSOLE_PORT_OPEN, u16::from(open));
    dev.poll();
}

fn open_port(dev: &mut VirtioPortDevice<MockVirtioPortBackend>, name: &[u8], mode: u32) -> Chan {
    let root = dev.attach();
    let port = dev.walk(&root, name).expect("walk port");
    dev.open(&port, mode).expect("open port")
}

fn read_ctl(dev: &mut VirtioPortDevice<MockVirtioPortBackend>) -> String {
    let root = dev.attach();
    let ctl = dev.walk(&root, b"ctl").expect("walk ctl");
    let mut ctl = dev.open(&ctl, OREAD).expect("open ctl");
    let mut buf = vec![0u8; 4096];
    let n = dev.read(&mut ctl, &mut buf, 0).expect("read ctl");
    String::from_utf8_lossy(&buf[..n as usize]).into_owned()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

#[test]
fn control_handshake_announces_port_and_publishes_cc_alias() {
    let mut dev = device();
    let first = dev.backend().sent_controls().first().expect("device ready");
    assert_eq!(
        first.header,
        ConsoleControlHdr { id: 0, event: VIRTIO_CONSOLE_DEVICE_READY, value: 1 }
    );
    assert!(dev.is_ready());

    add_port(&mut dev, 1);
    assert_eq!(dev.port_count(), 1);
    assert_eq!(
        dev.backend().last_control().expect("port ready").header,
        ConsoleControlHdr { id: 1, event: VIRTIO_CONSOLE_PORT_READY, value: 1 }
    );

    assert_eq!(name_port(&mut dev, 1, CC_PORT_NAME.as_bytes()), VIRTIO_CONSOLE_PORT_NAME);
    let root = dev.attach();
    let alias = dev.walk(&root, CC_ALIAS_NAME.as_bytes()).expect("cc alias");
    assert_eq!(alias.qid.path, qid_cc_alias(1));
    assert_eq!(qid_port_id(alias.qid.path), Some(1));
    assert_eq!(alias.qid.path & QID_CC_ALIAS_BIT, QID_CC_ALIAS_BIT);

    let named = dev.walk(&root, CC_PORT_NAME.as_bytes()).expect("named port");
    assert_eq!(named.qid.path, qid_port(1));
    assert!(dev.walk(&root, b"missing").is_err());
    assert_eq!(dev.port(1).expect("port 1").published_name(), "org.sandia.minimega.cc");
}

#[test]
fn queue_mapping_matches_virtio_1_2_spec() {
    assert_eq!(queue_pair_for_port(0), (0, 1));
    assert_eq!(queue_pair_for_port(1), (4, 5));
    assert_eq!(queue_pair_for_port(2), (6, 7));
    assert_eq!(queue_pair_for_port(3), (8, 9));
    assert_eq!(queue_pair_for_port(7), (16, 17));
    assert_eq!(MAX_VIRTIO_PORTS, 8);
}

#[test]
fn control_header_and_console_config_are_little_endian() {
    let hdr = ConsoleControlHdr { id: 7, event: VIRTIO_CONSOLE_PORT_NAME, value: 0x1234 };
    let bytes = hdr.encode();
    assert_eq!(bytes, [7, 0, 0, 0, 7, 0, 0x34, 0x12]);
    assert_eq!(ConsoleControlHdr::decode(&bytes), Some(hdr));
    assert_eq!(ConsoleControlHdr::decode(&bytes[..7]), None);

    let config = ConsoleConfig { cols: 132, rows: 43, max_nr_ports: 8, emerg_wr: 0 };
    let encoded = config.encode();
    assert_eq!(encoded.len(), ConsoleConfig::LEN);
    assert_eq!(encoded[0..2], 132u16.to_le_bytes());
    assert_eq!(encoded[2..4], 43u16.to_le_bytes());
    assert_eq!(encoded[4..8], 8u32.to_le_bytes());
    assert_eq!(ConsoleConfig::decode(&encoded), Some(config));
}

#[test]
fn feature_negotiation_requires_multiport_and_version_1() {
    let both = VIRTIO_F_VERSION_1 | VIRTIO_CONSOLE_F_MULTIPORT;
    assert_eq!(negotiate_features(both).expect("features"), both);
    assert_eq!(negotiate_features(both | 1).expect("f_size accepted"), both | 1);
    assert!(negotiate_features(VIRTIO_F_VERSION_1).is_err());
    assert!(negotiate_features(VIRTIO_CONSOLE_F_MULTIPORT).is_err());
}

#[test]
fn port_name_sanitizer_rejects_traversal_nul_and_control_bytes() {
    assert_eq!(sanitize_port_name(CC_PORT_NAME.as_bytes()).as_deref(), Some(CC_PORT_NAME));
    assert_eq!(sanitize_port_name(b"port.2_x-y").as_deref(), Some("port.2_x-y"));
    assert_eq!(sanitize_port_name(b"trailing\0").as_deref(), Some("trailing"));

    for bad in [
        b"".as_slice(),
        b".".as_slice(),
        b"..".as_slice(),
        b"../etc/passwd".as_slice(),
        b"a/../b".as_slice(),
        b"/bin/rc".as_slice(),
        b"a\0b".as_slice(),
        b"a\nb".as_slice(),
        b"a\rb".as_slice(),
        b"\x1b[31m".as_slice(),
    ] {
        assert_eq_none(bad);
    }
    assert_eq!(sanitize_port_name(b"name with space").as_deref(), Some("name_with_space"));
    assert_eq!(sanitize_port_name(b"caf\xc3\xa9").as_deref(), Some("caf__"));
    let long = [b'a'; MAX_PORT_NAME_LEN + 1];
    assert_eq!(sanitize_port_name(&long), None);
    assert!(sanitize_port_name(&[b'a'; MAX_PORT_NAME_LEN]).is_some());
}

fn assert_eq_none(raw: &[u8]) {
    assert_eq!(sanitize_port_name(raw), None, "{:?}", raw);
}

#[test]
fn host_port_name_messages_cannot_escape_the_namespace() {
    let mut dev = device();
    add_port(&mut dev, 2);
    for bad in [b"../etc/passwd".as_slice(), b"/bin/rc".as_slice(), b"x\0y".as_slice()] {
        let message = encode_control(
            ConsoleControlHdr { id: 2, event: VIRTIO_CONSOLE_PORT_NAME, value: 0 },
            bad,
        );
        // The handler must refuse without panicking and without binding.
        assert!(dev.handle_control(&message).is_err());
    }
    assert_eq!(dev.port(2).expect("port 2").published_name(), "port2");
    let root = dev.attach();
    assert!(dev.walk(&root, b"../../../etc/passwd").is_err());
    assert!(dev.walk(&root, b"/bin/rc").is_err());
    assert!(dev.walk(&root, b"x\0y").is_err());
}

#[test]
fn ctl_lists_announced_ports_and_open_state() {
    let mut dev = device();
    add_port(&mut dev, 1);
    name_port(&mut dev, 1, CC_PORT_NAME.as_bytes());
    add_port(&mut dev, 2);
    name_port(&mut dev, 2, b"stream");

    let text = read_ctl(&mut dev);
    assert!(
        text.contains("port 1 name=org.sandia.minimega.cc guest_open=0 host_open=0 rx_queued=0\n")
    );
    assert!(text.contains("port 2 name=stream guest_open=0 host_open=0 rx_queued=0\n"));

    let port = open_port(&mut dev, CC_ALIAS_NAME.as_bytes(), ORDWR);
    host_open(&mut dev, 1, true);
    dev.backend_mut().push_port_input(1, b"queued");
    dev.poll();
    let text = read_ctl(&mut dev);
    assert!(
        text.contains("port 1 name=org.sandia.minimega.cc guest_open=1 host_open=1 rx_queued=6\n")
    );
    dev.close(&port);

    let after = dev.backend().last_control().expect("port close");
    assert_eq!(
        after.header,
        ConsoleControlHdr { id: 1, event: VIRTIO_CONSOLE_PORT_OPEN, value: 0 }
    );
}

#[test]
fn resize_updates_the_ctl_metadata() {
    let mut dev = device();
    add_port(&mut dev, 1);
    dev.backend_mut().push_control(
        ConsoleControlHdr { id: 0, event: VIRTIO_CONSOLE_RESIZE, value: 0 },
        &[100, 0, 40, 0],
    );
    dev.poll();
    assert_eq!(dev.cols(), 100);
    assert_eq!(dev.rows(), 40);
    assert!(read_ctl(&mut dev).contains("resize 100 40\n"));
}

#[test]
fn console_port_event_tags_the_port() {
    let mut dev = device();
    add_port(&mut dev, 1);
    dev.backend_mut().push_control_event(1, VIRTIO_CONSOLE_CONSOLE_PORT, 1);
    dev.poll();
    assert!(dev.port(1).expect("port 1").is_console);
}

#[test]
fn host_disconnect_returns_eof_on_the_open_port() {
    let mut dev = device();
    add_port(&mut dev, 1);
    name_port(&mut dev, 1, b"cc");
    assert_eq!(dev.walk(&dev.attach(), b"cc").expect("cc direct").qid.path, qid_port(1));

    let mut port = open_port(&mut dev, b"cc", ORDWR);
    host_open(&mut dev, 1, true);
    assert!(matches!(dev.read(&mut port, &mut [0u8; 16], 0), Err("devvirtioport: would block")));

    dev.backend_mut().push_port_input(1, b"hello");
    dev.poll();
    let mut buf = [0u8; 16];
    let n = dev.read(&mut port, &mut buf, 0).expect("read hello");
    assert_eq!(&buf[..n as usize], b"hello");

    host_open(&mut dev, 1, false);
    assert_eq!(dev.read(&mut port, &mut buf, 0).expect("eof"), 0);
    assert!(dev.write(&mut port, b"after-close", 0).is_err());

    dev.close(&port);
    assert!(!dev.port(1).expect("port 1").guest_open());
}

#[test]
fn tx_rx_stream_across_dma_chunks_preserves_bytes() {
    let mut dev = device();
    add_port(&mut dev, 1);
    name_port(&mut dev, 1, b"stream");
    let mut port = open_port(&mut dev, b"stream", ORDWR);
    host_open(&mut dev, 1, true);

    let incoming: Vec<u8> = (0..10_000).map(|i| (i % 251) as u8).collect();
    dev.backend_mut().push_port_input(1, &incoming);
    dev.poll();
    let mut received = Vec::new();
    let mut buf = [0u8; 1000];
    while received.len() < incoming.len() {
        let n = dev.read(&mut port, &mut buf, 0).expect("stream read");
        assert!(n > 0, "short RX stream");
        received.extend_from_slice(&buf[..n as usize]);
    }
    assert_eq!(received, incoming);

    let outgoing: Vec<u8> = (0..10_000).map(|i| (i % 239) as u8).collect();
    let written = dev.write(&mut port, &outgoing, 0).expect("stream write");
    assert_eq!(written, outgoing.len() as u64);
    let backend = dev.backend();
    assert_eq!(backend.port_output(1), outgoing.as_slice());
    assert_eq!(backend.write_chunks().len(), 3);
    assert!(backend.write_chunks().iter().all(|&n| n <= DMA_CHUNK_BYTES));
    assert_eq!(backend.write_chunks()[0], DMA_CHUNK_BYTES);
}

#[test]
fn max_virtio_ports_bounds_the_table() {
    let mut dev = device();
    for id in 0..MAX_VIRTIO_PORTS as u32 {
        add_port(&mut dev, id);
    }
    assert_eq!(dev.port_count(), MAX_VIRTIO_PORTS);
    assert_eq!(dev.max_ports() as usize, MAX_VIRTIO_PORTS);

    let over = encode_control(
        ConsoleControlHdr {
            id: MAX_VIRTIO_PORTS as u32,
            event: VIRTIO_CONSOLE_DEVICE_ADD,
            value: 0,
        },
        &[],
    );
    assert!(dev.handle_control(&over).is_err());
    assert_eq!(dev.port_count(), MAX_VIRTIO_PORTS);

    let mut small =
        VirtioPortDevice::with_max_ports(MockVirtioPortBackend::new(), 3).expect("small device");
    assert_eq!(small.max_ports(), 3);
    for id in 0..3 {
        add_port(&mut small, id);
    }
    let over = encode_control(
        ConsoleControlHdr { id: 3, event: VIRTIO_CONSOLE_DEVICE_ADD, value: 0 },
        &[],
    );
    assert!(small.handle_control(&over).is_err());
    assert_eq!(small.port_count(), 3);
    assert_eq!(small.console_config().max_nr_ports, 3);
}

#[test]
fn remove_unpublishes_the_port_and_alias() {
    let mut dev = device();
    add_port(&mut dev, 1);
    name_port(&mut dev, 1, CC_PORT_NAME.as_bytes());
    let mut port = open_port(&mut dev, CC_ALIAS_NAME.as_bytes(), ORDWR);
    host_open(&mut dev, 1, true);
    dev.backend_mut().push_port_input(1, b"pending");
    dev.poll();

    dev.backend_mut().push_control_event(1, VIRTIO_CONSOLE_DEVICE_REMOVE, 0);
    dev.poll();
    assert_eq!(dev.port_count(), 0);
    let root = dev.attach();
    assert!(dev.walk(&root, CC_ALIAS_NAME.as_bytes()).is_err());
    assert!(dev.walk(&root, CC_PORT_NAME.as_bytes()).is_err());
    assert_eq!(dev.read(&mut port, &mut [0u8; 8], 0).expect("removed eof"), 0);
    dev.close(&port);
}

#[test]
fn rx_ring_wraparound_preserves_byte_order() {
    let mut ring = PortRxRing::with_capacity(16);
    assert_eq!(ring.push_slice(b"0123456789"), 10);
    let mut first = [0u8; 7];
    assert_eq!(ring.pop_slice(&mut first), 7);
    assert_eq!(&first, b"0123456");
    assert_eq!(ring.push_slice(b"abcdefghijklm"), 13);
    let mut all = [0u8; 16];
    assert_eq!(ring.pop_slice(&mut all), 16);
    assert_eq!(&all, b"789abcdefghijklm");
    assert!(ring.is_empty());
    assert_eq!(ring.free_space(), 16);
}

#[test]
fn attach_and_directory_listing_publish_every_entry() {
    let mut dev = device();
    assert_eq!(dev.attach().qid.path, QID_PORTS_DIR);
    add_port(&mut dev, 1);
    name_port(&mut dev, 1, CC_PORT_NAME.as_bytes());
    add_port(&mut dev, 2);
    name_port(&mut dev, 2, b"worker");

    let mut root = dev.attach();
    let mut buf = vec![0u8; 4096];
    let n = dev.read(&mut root, &mut buf, 0).expect("read dir");
    assert!(contains(&buf[..n as usize], b"ctl"));
    assert!(contains(&buf[..n as usize], CC_PORT_NAME.as_bytes()));
    assert!(contains(&buf[..n as usize], b"worker"));
    assert!(contains(&buf[..n as usize], b"cc"));

    let ctl = dev.walk(&root, b"ctl").expect("ctl");
    assert_eq!(ctl.qid.path, QID_PORTS_CTL);
    let mut stat_buf = [0u8; 128];
    assert!(dev.stat(&root, &mut stat_buf).expect("stat root") > 0);
    assert!(dev.stat(&ctl, &mut stat_buf).expect("stat ctl") > 0);
    assert!(dev.open(&ctl, OWRITE).is_err());
}
