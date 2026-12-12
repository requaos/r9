#![forbid(unsafe_code)]

mod support;

use std::cell::RefCell;
use std::rc::Rc;

use r9_9p::{Msg, VERSION};
use r9sl::mem::GuestMemory;
use r9sl::virtio::queue::{VIRTQ_DESC_F_NEXT, VIRTQ_DESC_F_WRITE};
use r9sl::virtio::{P9, P9Backend};
use support::{BASE, Harness};

#[derive(Clone, Default)]
struct MockP9 {
    seen: Rc<RefCell<Vec<Vec<u8>>>>,
}

impl P9Backend for MockP9 {
    fn handle(&mut self, request: &[u8], reply: &mut Vec<u8>) -> Result<(), String> {
        self.seen.borrow_mut().push(request.to_vec());
        let (message, _) = Msg::decode(request).ok_or("malformed Tversion")?;
        match message {
            Msg::Tversion { tag, msize, .. } => {
                let answer =
                    Msg::Rversion { tag, msize: msize.min(8192), version: VERSION.to_vec() };
                reply.extend_from_slice(&answer.to_vec().ok_or("cannot encode Rversion")?);
                Ok(())
            }
            _ => Err("mock only answers Tversion".to_string()),
        }
    }
}

#[test]
fn tversion_and_rversion_cross_the_virtqueue() {
    let mut h = Harness::new(1 << 20);
    let backend = MockP9::default();
    let seen = backend.seen.clone();
    h.add(BASE, P9::new(b"r9host", backend), 9);
    let (_, layouts) = h.handshake(BASE, &[8]);
    let q = layouts[0];

    let config = h.read_bytes(BASE + 0x100, 8).to_le_bytes();
    assert_eq!(u16::from_le_bytes([config[0], config[1]]), 6);
    assert_eq!(&config[2..8], b"r9host");

    let request =
        Msg::Tversion { tag: 0xffff, msize: 8192, version: b"9P2000.L".to_vec() }.to_vec().unwrap();
    let request_gpa = h.buffer(request.len());
    h.vm.memory_mut().write_bytes(request_gpa, &request).unwrap();
    let reply_gpa = h.buffer(8192);
    h.set_desc(&q, 0, request_gpa, request.len() as u32, VIRTQ_DESC_F_NEXT, 1);
    h.set_desc(&q, 1, reply_gpa, 8192, VIRTQ_DESC_F_WRITE, 0);
    h.push_avail(&q, 0);
    h.notify(BASE, 0);

    assert_eq!(seen.borrow().len(), 1);
    assert_eq!(seen.borrow()[0], request);
    let (_, _, used_len) = h.used(&q);
    assert!(used_len > 7);
    let mut reply = vec![0u8; used_len as usize];
    h.vm.memory().read_bytes(reply_gpa, &mut reply).unwrap();
    let (message, _) = Msg::decode(&reply).expect("a decodable 9P reply");
    match message {
        Msg::Rversion { tag, msize, version } => {
            assert_eq!(tag, 0xffff);
            assert_eq!(msize, 8192);
            assert_eq!(version, VERSION);
        }
        other => panic!("unexpected 9P reply {other:?}"),
    }
}

#[test]
fn a_serve_backend_keeps_fids_across_descriptor_chains() {
    let root = std::env::temp_dir().join(format!("r9sl-v9fs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("hello"), b"hello from the host\n").unwrap();

    let mut h = Harness::new(1 << 20);
    let handler = r9sl::p9fs::HostFsHandler::new(&root).unwrap();
    h.add(BASE, P9::new(b"r9host", r9sl::virtio::ServeP9Backend::new(handler)), 9);
    let (_, layouts) = h.handshake(BASE, &[8]);
    let q = layouts[0];
    let request_gpa = h.buffer(1024);
    let reply_gpa = h.buffer(8192);
    h.set_desc(&q, 0, request_gpa, 0, VIRTQ_DESC_F_NEXT, 1);
    h.set_desc(&q, 1, reply_gpa, 8192, VIRTQ_DESC_F_WRITE, 0);

    let mut exchange = |message: Msg| -> Msg {
        let request = message.to_vec().unwrap();
        h.vm.memory_mut().write_bytes(request_gpa, &request).unwrap();
        let at = q.desc;
        h.vm.memory_mut().write_u32(at + 8, request.len() as u32).unwrap();
        h.push_avail(&q, 0);
        h.notify(BASE, 0);
        let (_, _, used) = h.used(&q);
        assert!(used >= 7, "a 9P reply was written");
        let mut reply = vec![0u8; used as usize];
        h.vm.memory().read_bytes(reply_gpa, &mut reply).unwrap();
        Msg::decode(&reply).unwrap().0
    };

    assert!(matches!(
        exchange(Msg::Tversion { tag: 0xffff, msize: 8192, version: b"9P2000.L".to_vec() }),
        Msg::Rversion { .. }
    ));
    assert!(matches!(
        exchange(Msg::Tattach {
            tag: 1,
            fid: 1,
            afid: r9_9p::NOFID,
            uname: b"none".to_vec(),
            aname: b"/".to_vec(),
        }),
        Msg::Rattach { .. }
    ));
    assert!(matches!(
        exchange(Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"hello".to_vec()] }),
        Msg::Rwalk { .. }
    ));
    assert!(matches!(
        exchange(Msg::Topen { tag: 3, fid: 2, mode: r9_9p::OREAD }),
        Msg::Ropen { .. }
    ));
    match exchange(Msg::Tread { tag: 4, fid: 2, offset: 0, count: 64 }) {
        Msg::Rread { data, .. } => assert_eq!(data, b"hello from the host\n"),
        other => panic!("unexpected read reply {other:?}"),
    }
    assert!(matches!(exchange(Msg::Tclunk { tag: 5, fid: 2 }), Msg::Rclunk { .. }));
    let _ = std::fs::remove_dir_all(&root);
}
