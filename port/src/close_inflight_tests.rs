//! A sibling's close under an in-flight fd op (Harvey: the syscall's
//! fdtochan incref keeps the chan, and the device close runs only at the
//! last cclose).  Each pin takes the op reference first, closes the fd as
//! a sibling thread would, then runs the device op on the op chan.

use crate::dat::{Chan, ORDWR};
use crate::fdgrp::FdGroup;
use crate::{devpipe, namec};

fn pipe_pair() -> (Chan, Chan) {
    let dir = devpipe::attach();
    let w0 = devpipe::walk(&dir, b"data").expect("walk data");
    let w1 = devpipe::walk(&dir, b"data1").expect("walk data1");
    let mut e0 = devpipe::open(&w0, ORDWR).expect("open data");
    let mut e1 = devpipe::open(&w1, ORDWR).expect("open data1");
    e0.mark_open();
    e1.mark_open();
    (e0, e1)
}

/// A reader keeps its pipe end open across a sibling's close of the only
/// fd naming it: the peer's writes still land and the reader takes them
/// (Harvey pipeclose runs at the reader's own cclose).
#[test]
fn pipe_close_under_an_inflight_read_keeps_the_end_open() {
    let (e0, mut e1) = pipe_pair();
    let mut g: FdGroup = FdGroup::new();
    let fd0 = g.alloc_lowest(e0).expect("the end 0 fd");
    let mut op = g.op_ref(fd0).expect("the op ref");
    let closed = g.take(fd0).expect("the sibling's close");
    namec::close_chan(&closed);
    assert_eq!(devpipe::write(&mut e1, b"hi", u64::MAX), Ok(2), "the peer writes to a held end");
    let mut buf = [0u8; 8];
    assert_eq!(devpipe::read(&mut op, &mut buf, u64::MAX), Ok(2), "the reader takes the bytes");
    assert_eq!(&buf[..2], b"hi");
    g.op_done(fd0, op);
    assert_eq!(
        devpipe::write(&mut e1, b"x", u64::MAX),
        Err("devpipe: write on closed pipe"),
        "the op's release is the end's last close"
    );
    namec::close_chan(&e1);
}

/// A sibling's close of a draw client's only fd under an in-flight op
/// leaves the client to the op (Harvey drawclose at the last cclose); the
/// op's release frees it.
#[test]
fn draw_close_under_an_inflight_op_keeps_the_client() {
    let _draw = crate::devdraw::GLOBAL_DRAW_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let root = crate::devdraw::attach().expect("#i attach");
    let new = namec::walk_one(&root, b"new").expect("walk new");
    let opened = namec::open_chan(&new, ORDWR).expect("open new");
    let mut g: FdGroup = FdGroup::new();
    let fd = g.alloc_lowest(opened).expect("the new fd");
    let mut op = g.op_ref(fd).expect("the op ref");
    let closed = g.take(fd).expect("the sibling's close");
    namec::close_chan(&closed);
    let mut buf = [0u8; 144];
    assert_eq!(namec::pread(&mut op, &mut buf, 0), Ok(144), "the client outlives the close");
    let mut after = op.op_clone();
    g.op_done(fd, op);
    assert!(namec::pread(&mut after, &mut buf, 0).is_err(), "the op's release is the last close");
}

/// A sibling's close of a GPU context's only fd under an in-flight op
/// leaves the context to the op; the op's release destroys it.
#[test]
fn gpu_close_under_an_inflight_op_keeps_the_context() {
    crate::namec_tests::publish_mock_gpu();
    let root = crate::devgpu::attach().expect("#G attach");
    let clone = crate::devgpu::walk(&root, b"clone").expect("walk clone");
    let mut opened = crate::devgpu::open(&clone, crate::dat::OREAD).expect("open clone");
    opened.mark_open();
    let mut g: FdGroup = FdGroup::new();
    let fd = g.alloc_lowest(opened).expect("the clone fd");
    let mut op = g.op_ref(fd).expect("the op ref");
    let closed = g.take(fd).expect("the sibling's close");
    namec::close_chan(&closed);
    let mut buf = [0u8; 16];
    assert!(crate::devgpu::read(&mut op, &mut buf, 0).is_ok(), "the context outlives the close");
    let mut after = op.op_clone();
    g.op_done(fd, op);
    assert_eq!(
        crate::devgpu::read(&mut after, &mut buf, 0),
        Err("devgpu: no such context"),
        "the op's release is the last close"
    );
}

fn publish_mock_vm() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let backend = alloc::boxed::Box::new(crate::devvm::MockHypervisor::new());
        crate::devvm::publish_live(backend).expect("publish the mock hypervisor");
    });
}

/// A sibling's close of a VM's last node fd under an in-flight op leaves
/// the VM to the op; the op's release destroys it.
#[test]
fn vm_close_under_an_inflight_op_keeps_the_vm() {
    publish_mock_vm();
    let root = crate::devvm::attach().expect("#V attach");
    let clone = crate::devvm::walk(&root, b"clone").expect("walk clone");
    let mut clone = crate::devvm::open(&clone, ORDWR).expect("open clone");
    clone.mark_open();
    let mut id = [0u8; 16];
    let n = crate::devvm::read(&mut clone, &mut id, 0).expect("read the VM id") as usize;
    let vmdir = crate::devvm::walk(&root, id[..n].trim_ascii()).expect("walk the VM dir");
    let ctl = crate::devvm::walk(&vmdir, b"ctl").expect("walk ctl");
    let mut ctl = crate::devvm::open(&ctl, ORDWR).expect("open ctl");
    ctl.mark_open();
    namec::close_chan(&clone);
    let mut g: FdGroup = FdGroup::new();
    let fd = g.alloc_lowest(ctl).expect("the ctl fd");
    let mut op = g.op_ref(fd).expect("the op ref");
    let closed = g.take(fd).expect("the sibling's close");
    namec::close_chan(&closed);
    let mut buf = [0u8; 256];
    assert!(crate::devvm::read(&mut op, &mut buf, 0).is_ok(), "the VM outlives the close");
    let mut after = op.op_clone();
    g.op_done(fd, op);
    assert_eq!(
        crate::devvm::read(&mut after, &mut buf, 0),
        Err("devvm: no such VM"),
        "the op's release is the last close"
    );
}

fn publish_mock_ports() {
    use crate::devvirtioport::{self as vport, ConsoleControlHdr, MockVirtioPortBackend};
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut mock = MockVirtioPortBackend::new();
        mock.push_control_event(1, vport::VIRTIO_CONSOLE_DEVICE_ADD, 0);
        mock.push_control(
            ConsoleControlHdr { id: 1, event: vport::VIRTIO_CONSOLE_PORT_NAME, value: 0 },
            b"inflight",
        );
        vport::publish_live(alloc::boxed::Box::new(mock), 2).expect("publish the mock ports");
        vport::poll().expect("the handshake");
    });
}

fn vport_ctl() -> String {
    let root = crate::devvirtioport::attach().expect("#P attach");
    let ctl = crate::devvirtioport::walk(&root, b"ctl").expect("walk ctl");
    let mut ctl = crate::devvirtioport::open(&ctl, crate::dat::OREAD).expect("open ctl");
    let mut buf = [0u8; 256];
    let n = crate::devvirtioport::read(&mut ctl, &mut buf, 0).expect("read ctl") as usize;
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

/// A sibling's close of a port's only fd under an in-flight op leaves the
/// guest open (no PORT_OPEN(0) to the host); the op's release closes it.
#[test]
fn vport_close_under_an_inflight_op_keeps_the_guest_open() {
    publish_mock_ports();
    let root = crate::devvirtioport::attach().expect("#P attach");
    let port = crate::devvirtioport::walk(&root, b"inflight").expect("walk the port");
    let opened = crate::devvirtioport::open(&port, ORDWR).expect("open the port");
    let mut g: FdGroup = FdGroup::new();
    let fd = g.alloc_lowest(opened).expect("the port fd");
    let op = g.op_ref(fd).expect("the op ref");
    let closed = g.take(fd).expect("the sibling's close");
    namec::close_chan(&closed);
    assert!(vport_ctl().contains("guest_open=1"), "the port stays open under the op");
    g.op_done(fd, op);
    assert!(vport_ctl().contains("guest_open=0"), "the op's release is the last close");
}
