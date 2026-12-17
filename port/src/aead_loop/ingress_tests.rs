use super::*;
use crate::chan::transport::VerifiedPage;
use crate::pager_bridge::{
    AeadBackingTable, ArchFaultCommit, IngressFrameSink, PageReceiver, PrivateFrame,
    SealedSegmentPager, ingress_meter,
};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

#[repr(align(4096))]
struct Frame([u8; PAGE_LEN]);

struct Frames {
    page: Mutex<Frame>,
    allocations: AtomicUsize,
    freed: AtomicUsize,
    direct: AtomicUsize,
    commits: AtomicUsize,
}

impl Frames {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            page: Mutex::new(Frame([0xad; PAGE_LEN])),
            allocations: AtomicUsize::new(0),
            freed: AtomicUsize::new(0),
            direct: AtomicUsize::new(0),
            commits: AtomicUsize::new(0),
        })
    }
}

impl ArchFaultCommit for Frames {
    fn supports_ingress(&self) -> bool { true }

    fn receive_private(
        &self, frame: &mut PrivateFrame<'_, Self>, fill: &mut PageReceiver<'_>,
    ) -> Result<VerifiedPage> {
        assert_eq!(frame.pfn(), 99);
        self.direct.fetch_add(1, Relaxed);
        fill(&mut self.page.lock().unwrap().0)
    }

    fn alloc_cipher_frame(&self) -> Option<u32> {
        assert_eq!(self.allocations.fetch_add(1, Relaxed), 0);
        Some(99)
    }

    fn free_cipher_frame(&self, pfn: u32) {
        assert_eq!(pfn, 99);
        assert_eq!(self.freed.fetch_add(1, Relaxed), 0);
    }

    fn read_cipher_frame(&self, _: u32, out: &mut [u8; PAGE_LEN]) {
        *out = self.page.lock().unwrap().0;
    }

    fn write_cipher_frame(&self, _: u32, page: &[u8; PAGE_LEN]) {
        ingress_meter::record(0, page.len());
        self.page.lock().unwrap().0 = *page;
    }

    fn commit_dual_path_and_scrub(&self, _: u32, page: &[u8; PAGE_LEN], _: usize) {
        self.commits.fetch_add(1, Relaxed);
        self.page.lock().unwrap().0 = *page;
    }
}

impl IngressFrameSink for Frames {
    fn write_cipher_frame(&self, pfn: u32, page: &[u8; PAGE_LEN]) {
        ArchFaultCommit::write_cipher_frame(self, pfn, page);
    }
}

type Pager = SealedSegmentPager<1, Frames>;

#[derive(Clone, Copy, PartialEq)]
enum Mode { Scalar, Vector, Cancel, ChangeKeys, Timeout, Overrun }

struct Script {
    wire: VecDeque<u8>,
    mode: Mode,
    pager: Weak<Pager>,
    client: Weak<ClientSealed>,
    calls: usize,
}

impl MntIo for Script {
    fn write_msg(&mut self, buf: &[u8]) -> Result<u64> { Ok(buf.len() as u64) }

    fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
        let n = buf.len().min(self.wire.len()).min(7);
        for dst in &mut buf[..n] { *dst = self.wire.pop_front().unwrap(); }
        Ok(n as u64)
    }

    fn supports_readv(&self) -> bool { self.mode != Mode::Scalar }

    fn readv_deadline(&mut self, bufs: &mut [&mut [u8]], timeout: u64) -> Result<u64> {
        assert!(timeout == 37 || timeout == 0);
        let pager = self.pager.upgrade().unwrap();
        assert!(pager.backing().slot_pfn(0).is_none());
        let client = self.client.upgrade().unwrap();
        self.calls += 1;
        let budget = match self.calls {
            1 => {
                assert_eq!(bufs.len(), 3);
                assert_eq!((bufs[0].len(), bufs[2].len()), (4, 32));
                assert_eq!(bufs[1].as_ptr() as usize % PAGE_LEN, 0);
                3
            }
            2 => {
                assert_eq!(bufs[0].len(), 1);
                match self.mode {
                    Mode::Timeout => return Err("script timeout"),
                    Mode::Overrun => return Ok(10000),
                    Mode::Cancel => client.cancel_sealed_read(1),
                    Mode::ChangeKeys => {
                        let keys = client.session.lock(&LockNode::new()).recv_keys_snapshot();
                        pager.install_keys(1, keys);
                    }
                    _ => {}
                }
                1 + bufs[1].len().min(17)
            }
            3 if bufs.len() == 2 => bufs[0].len() + 3,
            _ => 5,
        };
        let n = budget.min(self.wire.len());
        let mut got = 0;
        for dst in bufs.iter_mut().flat_map(|b| b.iter_mut()).take(n) {
            *dst = self.wire.pop_front().unwrap();
            got += 1;
        }
        Ok(got)
    }
}

fn session(role: Role) -> Session {
    let mut hs = Handshake::new(role, TransportConfig { msize: MSIZE, ..Default::default() });
    hs.absorb_plain(&tauth_frame().unwrap());
    hs.absorb_plain(&plain_frame(wire::RAUTH, 1, &[0; 13]));
    hs.finish(test_secret())
}

fn packet(len: usize, count: usize, lane: MeshLane, handle: u8, tlv: bool) -> Vec<u8> {
    let mut body = (count as u32).to_le_bytes().to_vec();
    body.extend((0..len).map(|i| (len - 1 - i) as u8));
    let exts = tlv::Exts { stream_prio: tlv.then_some(42), ..Default::default() };
    session(Role::Server).seal_lane(lane, wire::RREAD, 1, [handle; 8], &exts, &body, NOW).unwrap()
}

fn reply(len: usize) -> Vec<u8> {
    packet(len, len, MeshLane::BulkPage, 7, false)
}

struct Rig {
    client: Arc<ClientSealed>,
    mnt: Mnt,
    pager: Arc<Pager>,
    frames: Arc<Frames>,
}

impl Rig {
    fn new(wire: Vec<u8>, mode: Mode, image: usize) -> Self {
        let rx = session(Role::Client);
        let frames = Frames::new();
        let pager = Pager::new(0, 0, 0, Arc::new(AeadBackingTable::new()), 0,
            rx.recv_keys_snapshot(), frames.clone(), true);
        let pager = Arc::new(if image == 0 { pager } else { pager.for_image_page(image).unwrap() });
        let raw = || Arc::new(Lock::new("script", Box::new(DeadIo) as Box<dyn MntIo>));
        let (r, w) = (raw(), raw());
        let client = Arc::new(ClientSealed::new(rx, None, w.clone(), r.clone(), None));
        client.settle_self();
        client.set_handle(3, [7; 8]);
        let script = |wire| Box::new(Script {
            wire, mode, pager: Arc::downgrade(&pager), client: Arc::downgrade(&client), calls: 0,
        });
        *r.lock(&LockNode::new()) = script(wire.into());
        *w.lock(&LockNode::new()) = script(VecDeque::new());
        let mnt = Mnt::sealed_session(client.sealed_reader(r), client.sealed_writer(w), MSIZE,
            None, None, None, Some(client.clone()), Some(client.clone()));
        mnt.set_read_timeout(37);
        Self { client, mnt, pager, frames }
    }

    fn read(&self) -> Result<crate::pager_bridge::StagedBulk> {
        self.mnt.read_sealed_page(3, 0, 0, self.pager.clone())
    }

    fn refused(&self, allocations: usize) {
        assert!(self.read().is_err());
        assert_eq!(self.pager.backing().slot_pfn(0), None);
        assert_eq!(self.frames.allocations.load(Relaxed), allocations);
        assert_eq!(self.frames.freed.load(Relaxed), allocations);
        assert_eq!(self.frames.commits.load(Relaxed), 0);
        assert!(self.client.sealed_reads.lock(&LockNode::new()).is_empty());
    }
}

#[test]
fn scatter_cost_and_lazy_fault() {
    for len in [1, 4095, 4096] {
        for mode in [Mode::Scalar, Mode::Vector] {
            let wire = reply(len);
            let rig = Rig::new(wire.clone(), mode, 0);
            ingress_meter::SCRATCH.set((0, 0, 0));
            assert_eq!(rig.read().unwrap().data_len() as usize, len);
            let stats = ingress_meter::SCRATCH.get();
            let direct = mode == Mode::Vector;
            std::println!("len={len} direct={direct} scratch_allocs={} scratch_bytes={} staging_copy_bytes={}",
                stats.0, stats.1, stats.2);
            assert_eq!(stats, if direct { (0, 0, 0) } else if len == PAGE_LEN {
                (2, wire.len() + 4, PAGE_LEN)
            } else { (3, wire.len() + 4 + PAGE_LEN, len + PAGE_LEN) });
            assert_eq!(rig.frames.direct.load(Relaxed), usize::from(direct));
            assert_eq!(rig.frames.commits.load(Relaxed), 0);
            assert_eq!(rig.frames.allocations.load(Relaxed), 1);
            assert_eq!(rig.frames.freed.load(Relaxed), 0);
            assert_eq!(rig.pager.backing().sealed_ticket(0).unwrap().valid_len as usize, len);
            {
                let frame = rig.frames.page.lock().unwrap();
                assert_eq!(frame.0[..len], wire[48..48 + len]);
                if direct { assert!(frame.0[len..].iter().all(|&v| v == 0xad)); }
            }
            rig.pager.resolve(0, 0).unwrap();
            let frame = rig.frames.page.lock().unwrap();
            assert!(frame.0[..len].iter().enumerate().all(|(i, &v)| v == (len - 1 - i) as u8));
            assert!(frame.0[len..].iter().all(|&v| v == 0));
        }
    }
}

#[test]
fn scatter_bounds_mac_and_cleanup() {
    for at in [0, 26, 28, 43, 44, 48, 66, 67, 98] {
        let mut bad = reply(19);
        bad[at] ^= 1;
        let rig = Rig::new(bad, Mode::Vector, 0);
        rig.refused(usize::from(at >= 44));
        assert!(rig.client.session.lock(&LockNode::new()).keys_zeroized());
    }
    for cut in [3, 27, 43, 44, 47, 48, 66, 67, 98] {
        Rig::new(reply(19)[..cut].to_vec(), Mode::Vector, 0).refused(usize::from(cut >= 44));
    }
    for mode in [Mode::Cancel, Mode::ChangeKeys, Mode::Timeout, Mode::Overrun] {
        Rig::new(reply(19), mode, 0).refused(1);
    }
    for count in [0, 18, 20] {
        let wire = packet(19, count, MeshLane::BulkPage, 7, true);
        Rig::new(wire, Mode::Vector, 0).refused(1);
    }
    Rig::new(reply(4097), Mode::Vector, 0).refused(0);
    Rig::new(reply(19), Mode::Vector, 20).refused(1);
    Rig::new(packet(0, 0, MeshLane::Control, 7, false), Mode::Vector, 0).refused(0);
    Rig::new(packet(19, 19, MeshLane::Control, 7, false), Mode::Vector, 0).refused(0);
    Rig::new(packet(19, 19, MeshLane::BulkPage, 8, false), Mode::Vector, 0).refused(0);
}

#[test]
fn scatter_tlv_retiring_drain_and_replay() {
    let wire = packet(73, 73, MeshLane::BulkPage, 7, true);
    let rig = Rig::new([wire.as_slice(), &wire].concat(), Mode::Vector, 21);
    assert_eq!(rig.read().unwrap().data_len(), 73);
    let keys = rig.client.session.lock(&LockNode::new()).recv_keys_snapshot();
    assert_eq!(rig.pager.drain_generation(0, &keys), Ok(1));
    assert_eq!(&rig.frames.page.lock().unwrap().0[..3], &[72, 71, 70]);
    assert!(rig.frames.page.lock().unwrap().0[21..].iter().all(|&b| b == 0));
    assert!(rig.read().is_err());
    assert!(rig.client.session.lock(&LockNode::new()).keys_zeroized());
    assert_eq!(rig.frames.allocations.load(Relaxed), 1);
}

#[test]
fn loopback_pages_are_private_until_fault_and_byte_reads_stay_inline() {
    let service = start("aeadloop=1").unwrap();
    let root = service.attach_root(b"").unwrap();
    let file = crate::namec::walk_one(&root, b"data0").unwrap();
    let mnt = file.mnt.as_ref().unwrap();
    let fid = **file.mnt_fid.as_ref().unwrap();
    let (id, generation, keys) = mnt.sealed_transport().unwrap().bulkpage_mount().unwrap();
    let frames = Frames::new();
    let pager = Arc::new(Pager::new(id, 0, 0, Arc::new(AeadBackingTable::new()), generation,
        keys, frames.clone(), true));
    let bytes = mnt.read_quiet(fid, 0, PAGE_LEN as u32).unwrap();
    assert_eq!(bytes.len(), PAGE_LEN);
    let staged = crate::devmnt::read_sealed_pages(&file, 0, 1, pager.clone()).unwrap();
    assert_eq!(staged.data_len(), PAGE_LEN as u32);
    assert_eq!(frames.direct.load(Relaxed), 1);
    assert_eq!(frames.commits.load(Relaxed), 0);
    assert!(mnt.read_sealed_page(fid, PAGE_LEN as u64, 0, pager.clone()).is_err());
    assert_eq!(mnt.read_quiet(fid, 1, 5).unwrap(), bytes[1..6]);
    pager.resolve(12, 0).unwrap();
    assert_eq!(frames.page.lock().unwrap().0[..], bytes);
    crate::namec::close_chan(&file);
    crate::namec::close_chan(&root);
}

#[test]
fn pump_authenticates_cancelled_page_and_keeps_next_frame_intact() {
    for mode in [Mode::Vector, Mode::Cancel] {
        let mut wire = reply(71);
        let exchange = encoded_body(&Msg::Rread { data: vec![1, 7, 0] }).unwrap();
        wire.extend(session(Role::Server).seal(wire::RREAD, chan::NOTAG, [0; 8],
            &tlv::Exts::default(), &exchange, NOW).unwrap());
        let rig = Rig::new(wire, mode, 0);
        let client = &rig.client;
        let done = client.begin_sealed_read(1, 0, rig.pager.clone()).unwrap();
        let req = encoded_body(&Msg::Tread { fid: 3, offset: 0, count: PAGE_LEN as u32 }).unwrap();
        let w = client.raw_w.lock(&LockNode::new()).clone();
        client.sealed_writer(w).write_msg(&plain_frame(wire::TREAD, 1, &req)).unwrap();
        let r = client.raw_r.lock(&LockNode::new()).clone();
        let mut routed = Vec::new();
        let (tag, msg) = client.read_rekey_message(&mut **r.lock(&LockNode::new()),
            &mut client.session.lock(&LockNode::new()), &mut |frame| routed.push(frame)).unwrap();
        assert_eq!(tag, chan::NOTAG);
        assert_eq!(encoded_body(&msg).unwrap(), exchange);
        if mode == Mode::Cancel {
            assert!(routed.is_empty() && done.take().is_none());
            assert_eq!(rig.pager.backing().slot_pfn(0), None);
            assert_eq!(rig.frames.freed.load(Relaxed), 1);
        } else {
            assert_eq!(routed, [plain_frame(wire::RREAD, 1, &[0; 4])]);
            assert_eq!(done.take().unwrap().unwrap().data_len(), 71);
            assert_eq!(rig.pager.backing().sealed_ticket(0).unwrap().valid_len, 71);
        }
    }
}
