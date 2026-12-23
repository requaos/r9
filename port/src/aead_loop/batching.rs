use super::*;
use crate::devmnt::{self, ClientBootstrapDriver, MntAuthError};
use crate::exportfs::{ExportSession, ServerBootstrapDriver, SimpleVfs};
use crate::pager_bridge::{
    AeadBackingTable, ArchFaultCommit, IngressFrameSink, SealedSegmentPager,
};
use std::sync::Mutex;

mod sparse;

struct Exchange;

impl FactotumRpcChan for Exchange {
    fn rpc(&mut self, _: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Err(MntAuthError::Protocol)
    }

    fn begin(&mut self, _: Role) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(CLIENT_EXCHANGE.to_vec())
    }

    fn exchange(&mut self, _: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(SERVER_EXCHANGE.to_vec())
    }

    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(test_secret())
    }
}

struct File {
    tree: SimpleVfs,
    calls: Vec<(u64, usize)>,
    write_limit: usize,
    volatile: bool,
}

impl ExportVfs for File {
    fn root_qid(&self) -> Qid {
        self.tree.root_qid()
    }

    fn walk(&mut self, from: &Qid, name: &[u8]) -> Result<Qid> {
        self.tree.walk(from, name)
    }

    fn volatility(&self, _: &Qid) -> VolatilityClass {
        if self.volatile { VolatilityClass::Volatile } else { VolatilityClass::Immutable }
    }

    fn read(&mut self, qid: &Qid, offset: u64, count: u32) -> Result<Vec<u8>> {
        self.calls.push((offset, count as usize));
        self.tree.read(qid, offset, count)
    }

    fn write(&mut self, qid: &Qid, offset: u64, data: &[u8]) -> Result<u32> {
        self.calls.push((offset, data.len()));
        self.tree.write(qid, offset, &data[..data.len().min(self.write_limit)])
    }
}

struct Peer {
    session: Box<ExportSession>,
    file: File,
    rx: VecDeque<u8>,
    requests: Vec<usize>,
    replies: Vec<usize>,
    windows: Vec<u32>,
    direct_lengths: Vec<usize>,
    fault: Option<sparse::Fault>,
}

struct Link(Arc<Mutex<Peer>>);

impl MntIo for Link {
    fn supports_readv(&self) -> bool { true }

    fn readv_deadline(&mut self, bufs: &mut [&mut [u8]], _: u64) -> Result<u64> {
        assert_eq!(bufs.len(), 3);
        let mut peer = self.0.lock().unwrap();
        peer.direct_lengths.push(bufs[1].len());
        let mut used = 0;
        for dst in bufs.iter_mut().flat_map(|b| b.iter_mut()) {
            *dst = peer.rx.pop_front().expect("complete exported response");
            used += 1;
        }
        Ok(used)
    }

    fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
        let mut peer = self.0.lock().unwrap();
        let n = buf.len().min(peer.rx.len());
        for (dst, byte) in buf.iter_mut().zip(peer.rx.drain(..n)) {
            *dst = byte;
        }
        Ok(n as u64)
    }

    fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
        let mut peer = self.0.lock().unwrap();
        if let Some(fault) = peer.fault.take() {
            return fault.deliver(&mut peer, buf);
        }
        let Peer { session, file, rx, requests, replies, windows, .. } = &mut *peer;
        assert!(buf.len() <= session.msize() as usize);
        if buf[4] == wire::TSTREAM {
            requests.push(buf.len());
        }
        for reply in session.handle_packet(&mut buf.to_vec(), file, NOW, &mut Exchange).unwrap() {
            assert!(reply.len() <= session.msize() as usize);
            if reply[4] == wire::RSTREAM {
                replies.push(reply.len());
                let h = wire::Header::decode(reply[..28].try_into().unwrap());
                let exts = tlv::parse(h.ext_mask, &reply[28..28 + h.ext_len as usize]).unwrap();
                windows.push(tlv::stream_prio_parts(exts.stream_prio.unwrap()).1);
            }
            rx.extend(reply);
        }
        Ok(buf.len() as u64)
    }
}

fn mount(msize: u32, rekey_after_packets: u64, volatile: bool) -> (Chan, Arc<Mutex<Peer>>) {
    mount_with_codec(msize, rekey_after_packets, volatile, |_| {})
}

fn mount_with_codec(
    msize: u32, rekey_after_packets: u64, volatile: bool, configure: impl Fn(&mut Session),
) -> (Chan, Arc<Mutex<Peer>>) {
    let config = TransportConfig { msize, rekey_after_packets, ..TransportConfig::default() };
    let mut server = ServerBootstrapDriver::new(1, config);
    let mut client = ClientBootstrapDriver::new(Role::Client, config);
    let version = Msg::Tversion { msize, version: chan::VERSION_AEAD.to_vec(), feature_mask: None };
    let mut session = None;
    for frame in [
        plain_frame(wire::TVERSION, chan::NOTAG, &encoded_body(&version).unwrap()),
        tauth_frame().unwrap(),
        twrite_frame(CLIENT_EXCHANGE).unwrap(),
        tread_frame().unwrap(),
    ] {
        client.absorb(&frame);
        let (reply, ready, _) = server.on_plain_frame(&frame, &mut Exchange).unwrap();
        client.absorb(&reply);
        session = ready;
    }
    let mut tree = SimpleVfs::new();
    tree.add_file(b"file", &[]);
    let mut session = session.unwrap();
    let mut client = client.finish(test_secret());
    configure(session.session_mut());
    configure(&mut client);
    let peer = Arc::new(Mutex::new(Peer {
        session,
        file: File { tree, calls: Vec::new(), write_limit: usize::MAX, volatile },
        rx: VecDeque::new(),
        requests: Vec::new(),
        replies: Vec::new(),
        windows: Vec::new(),
        direct_lengths: Vec::new(),
        fault: None,
    }));
    let mnt = wrap_sealed(
        client,
        Some(Box::new(Exchange)),
        None,
        Box::new(Link(peer.clone())),
        Box::new(Link(peer.clone())),
        msize,
    );
    let root = devmnt::attach(&mnt, b"").unwrap();
    (devmnt::walk(&root, b"file").unwrap(), peer)
}

#[test]
fn measured_stream_round_trips() {
    for (msize, len) in [
        (8192, 1 << 20),
        (65536, 1 << 20),
        (512, 1 << 20),
        (256, 1),
        (512, 4097),
        (8192, 4096),
        (8192, 4097),
        (65536, 0),
    ] {
        let (file, peer) = mount(msize, 1 << 48, false);
        let mnt = file.mnt.as_ref().unwrap();
        let fid = **file.mnt_fid.as_ref().unwrap();
        let bytes: Vec<_> = (0..len).map(|i| (i % 251) as u8).collect();
        for flags in [msg::STREAM_OPEN_WRITE, msg::STREAM_OPEN_READ] {
            mnt.stream_open(fid, 1, flags).unwrap();
            if flags == msg::STREAM_OPEN_WRITE {
                assert_eq!(mnt.stream_write(fid, 1, 0, &bytes).unwrap(), len);
            } else {
                let mut offset = 0;
                while offset < len {
                    let data = mnt.stream_read(fid, 1, offset as u64, len - offset).unwrap();
                    assert!(!data.is_empty());
                    assert_eq!(data, bytes[offset as usize..][..data.len()]);
                    offset += data.len() as u32;
                }
            }
            mnt.stream_fin(fid, 1).unwrap();
            let mut p = peer.lock().unwrap();
            let data = p.file.calls.len();
            let credit = p.requests.len() - data - 2;
            let prefix = if flags == msg::STREAM_OPEN_WRITE { 104 } else { 100 };
            let capacity = (msize - prefix).min(32768);
            assert_eq!(data, len.div_ceil(capacity) as usize);
            assert_eq!(credit, 0);
            assert_eq!(p.replies.len(), p.requests.len());
            assert_eq!(
                p.requests.iter().chain(&p.replies).sum::<usize>(),
                len as usize + 204 * (data + 2)
            );
            std::println!(
                "msize={msize} bytes={len} flags={flags} data={data} credit={credit} T={} R={} wire={}",
                p.requests.len(),
                p.replies.len(),
                p.requests.iter().chain(&p.replies).sum::<usize>()
            );
            p.file.calls.clear();
            p.requests.clear();
            p.replies.clear();
        }
    }
}

#[test]
fn short_write_resumes_at_its_exact_cursor_and_keeps_the_suffix() {
    let (file, peer) = mount(65536, 1 << 48, false);
    let mnt = file.mnt.as_ref().unwrap();
    let fid = **file.mnt_fid.as_ref().unwrap();
    let bytes = [vec![7; 8193], vec![0; 3]].concat();
    mnt.stream_open(fid, 1, msg::STREAM_OPEN_WRITE).unwrap();
    mnt.stream_write(fid, 1, 0, &vec![9; bytes.len() + 1]).unwrap();
    mnt.stream_fin(fid, 1).unwrap();
    assert_eq!(mnt.read(fid, 0, 4096).unwrap(), vec![9; 4096]);
    peer.lock().unwrap().file.write_limit = 4097;
    mnt.stream_open(fid, 1, msg::STREAM_OPEN_WRITE | msg::STREAM_OPEN_READ).unwrap();
    assert_eq!(mnt.stream_write(fid, 1, 0, &bytes).unwrap(), 4097);
    assert_eq!(mnt.read(fid, 0, 4096).unwrap(), bytes[..4096]);
    assert_eq!(mnt.stream_read(fid, 1, 4096, 2).unwrap(), [7, 9]);
    assert_eq!(mnt.stream_committed(fid, 1), 4097);
    peer.lock().unwrap().file.write_limit = 0;
    assert!(mnt.stream_write(fid, 1, 4097, &bytes[4097..]).is_err());
    assert_eq!(mnt.stream_committed(fid, 1), 4097);
    assert_eq!(mnt.reopen_streams().unwrap(), 1);
    peer.lock().unwrap().file.write_limit = usize::MAX;
    assert_eq!(mnt.stream_write(fid, 1, 0, &bytes).unwrap(), bytes.len() as u32 - 4097);
    assert_eq!(mnt.stream_write(fid, 1, 0, &bytes).unwrap(), 0);
    assert_eq!(mnt.stream_read(fid, 1, 0, 32768).unwrap(), [bytes, vec![9]].concat());
    assert_eq!(mnt.stream_committed(fid, 1), 8196);
}

#[test]
fn volatile_batches_fit_both_tlvs_and_stop_after_a_short_read() {
    let (file, peer) = mount(8192, 1 << 48, true);
    let mnt = file.mnt.as_ref().unwrap();
    let fid = **file.mnt_fid.as_ref().unwrap();
    let bytes = [vec![4; 8076], vec![0; 3]].concat();
    mnt.stream_open(fid, 1, msg::STREAM_OPEN_WRITE).unwrap();
    assert_eq!(mnt.stream_write(fid, 1, 0, &bytes).unwrap(), 8079);
    assert_eq!(mnt.stream_write(fid, 1, 8079, &[0]).unwrap(), 1);
    mnt.stream_fin(fid, 1).unwrap();
    mnt.stream_open(fid, 2, msg::STREAM_OPEN_READ).unwrap();
    assert!(mnt.stream_read(fid, 2, 0, 0).unwrap().is_empty());
    assert_eq!(mnt.stream_read(fid, 2, 0, u32::MAX).unwrap(), bytes[..8076]);
    assert_eq!(mnt.stream_read(fid, 2, 8076, 8192).unwrap(), [0; 4]);
    assert_eq!(mnt.stream_committed(fid, 2), 8080);
    assert!(mnt.stream_read(fid, 2, 8080, 8192).unwrap().is_empty());
    assert_eq!(mnt.stream_committed(fid, 2), 8080);
    let p = peer.lock().unwrap();
    assert_eq!(
        p.file.calls,
        [(0, 8072), (8072, 7), (8079, 1), (0, 8076), (8076, 8076), (8080, 8076)]
    );
    assert_eq!(p.requests[1], 8192);
    assert_eq!(&p.replies[6..], &[8192, 120, 116]);
}

#[test]
fn stream_rekeys_between_batches() {
    let (file, peer) = mount(16384, 8, false);
    let mnt = file.mnt.as_ref().unwrap();
    let fid = **file.mnt_fid.as_ref().unwrap();
    let bytes: Vec<_> = (0..150_003).map(|n| (n % 251) as u8).collect();
    mnt.stream_open(fid, 1, msg::STREAM_OPEN_WRITE).unwrap();
    assert_eq!(mnt.stream_write(fid, 1, 0, &bytes).unwrap(), bytes.len() as u32);
    assert_eq!(mnt.stream_committed(fid, 1), bytes.len() as u64);
    assert_eq!(peer.lock().unwrap().session.session_mut().generation(), 1);
    mnt.stream_fin(fid, 1).unwrap();
    mnt.stream_open(fid, 2, msg::STREAM_OPEN_READ).unwrap();
    let mut got = Vec::new();
    while got.len() < bytes.len() {
        let chunk = mnt.stream_read(fid, 2, got.len() as u64, 32768).unwrap();
        assert!(!chunk.is_empty());
        got.extend(chunk);
    }
    assert_eq!(got, bytes);
    assert!(peer.lock().unwrap().session.session_mut().generation() >= 2);
}

#[derive(Default)]
struct Frames(Mutex<Vec<[u8; PAGE_LEN]>>);

impl IngressFrameSink for Frames {
    fn write_cipher_frame(&self, pfn: u32, page: &[u8; PAGE_LEN]) {
        self.0.lock().unwrap()[pfn as usize] = *page;
    }
}

impl ArchFaultCommit for Frames {
    fn supports_ingress(&self) -> bool { true }

    fn receive_private(
        &self,
        frame: &mut crate::pager_bridge::PrivateFrame<'_, Self>,
        fill: &mut crate::pager_bridge::PageReceiver<'_>,
    ) -> Result<crate::chan::transport::VerifiedPage> {
        fill(&mut self.0.lock().unwrap()[frame.pfn() as usize])
    }

    fn alloc_cipher_frame(&self) -> Option<u32> {
        let mut frames = self.0.lock().unwrap();
        frames.push([0; PAGE_LEN]);
        Some(frames.len() as u32 - 1)
    }

    fn read_cipher_frame(&self, pfn: u32, page: &mut [u8; PAGE_LEN]) {
        *page = self.0.lock().unwrap()[pfn as usize];
    }

    fn write_cipher_frame(&self, pfn: u32, page: &[u8; PAGE_LEN]) {
        IngressFrameSink::write_cipher_frame(self, pfn, page);
    }

    fn commit_dual_path_and_scrub(&self, pfn: u32, page: &[u8; PAGE_LEN], _: usize) {
        IngressFrameSink::write_cipher_frame(self, pfn, page);
    }
}

#[test]
fn sealed_mebibyte_uses_only_whole_page_requests() {
    for (msize, pairs) in [(512, 0), (4175, 0), (4176, 256), (8192, 256), (65536, 32)] {
        let (file, peer) = mount(msize, 1 << 48, false);
        let mnt = file.mnt.as_ref().unwrap();
        let fid = **file.mnt_fid.as_ref().unwrap();
        if pairs != 0 {
            mnt.stream_open(fid, 1, msg::STREAM_OPEN_WRITE).unwrap();
            mnt.stream_write(fid, 1, 0, &vec![1; 1 << 20]).unwrap();
        }
        let (id, gen_id, keys) = mnt.sealed_transport().unwrap().bulkpage_mount().unwrap();
        let frames = Arc::new(Frames::default());
        let pager = Arc::new(SealedSegmentPager::new(
            id,
            0,
            0,
            Arc::new(AeadBackingTable::<256>::new()),
            gen_id,
            keys,
            frames.clone(),
            true,
        ));
        peer.lock().unwrap().file.calls.clear();
        let staged = devmnt::read_sealed_pages(&file, 0, 256, pager.clone());
        assert_eq!(staged.is_ok(), pairs != 0);
        let p = peer.lock().unwrap();
        assert_eq!(p.file.calls.len(), pairs);
        assert_eq!(p.direct_lengths.len(), if pairs == 256 { 256 } else { 0 });
        for (i, &(off, len)) in p.file.calls.iter().enumerate() {
            assert_eq!(len, (1 << 20) / pairs);
            assert_eq!(off as usize, i * len);
        }
        assert_eq!(frames.0.lock().unwrap().len(), if pairs == 0 { 0 } else { 256 });
    }
}

#[test]
fn sealed_run_bounds_the_last_destination_and_restarts_packet_counters() {
    for (msize, run) in [(8192, 1), (16384, 3), (65536, 8)] {
        let (file, peer) = mount(msize, 1 << 48, false);
        let mnt = file.mnt.as_ref().unwrap();
        let fid = **file.mnt_fid.as_ref().unwrap();
        let bytes: Vec<_> = (0..9 * PAGE_LEN + 7).map(|n| (n % 251) as u8).collect();
        mnt.stream_open(fid, 1, msg::STREAM_OPEN_WRITE).unwrap();
        mnt.stream_write(fid, 1, 0, &bytes).unwrap();
        let (id, gen_id, keys) = mnt.sealed_transport().unwrap().bulkpage_mount().unwrap();
        let frames = Arc::new(Frames::default());
        let pager = Arc::new(SealedSegmentPager::new(
            id,
            0,
            0,
            Arc::new(AeadBackingTable::<11>::new()),
            gen_id,
            keys,
            frames.clone(),
            true,
        ));
        peer.lock().unwrap().file.calls.clear();
        let staged = devmnt::read_sealed_pages(&file, 0, 10, pager.clone()).unwrap();
        assert_eq!(staged.data_len() as usize, (9 % run) * PAGE_LEN + 7);
        assert_eq!(peer.lock().unwrap().file.calls.len(), 10usize.div_ceil(run));
        let direct = peer.lock().unwrap().direct_lengths.clone();
        match run {
            1 => assert_eq!(direct, [vec![PAGE_LEN; 9], vec![7]].concat()),
            3 => assert_eq!(direct, [7]),
            8 => assert!(direct.is_empty()),
            _ => unreachable!(),
        }
        assert!(pager.backing().sealed_ticket(10).is_none());
        for i in 0..10 {
            let ticket = pager.backing().sealed_ticket(i).unwrap();
            assert_eq!(ticket.pkt_page_idx as usize, i % run);
            let valid = if i == 9 { 7 } else { PAGE_LEN };
            assert_eq!(ticket.valid_len as usize, valid);
            pager.resolve(i * PAGE_LEN, 0).unwrap();
            let page = frames.0.lock().unwrap()[ticket.cipher_pfn as usize];
            assert_eq!(page[..valid], bytes[i * PAGE_LEN..][..valid]);
            assert!(page[valid..].iter().all(|b| *b == 0));
        }
        assert!(devmnt::read_sealed_pages(&file, 9 * PAGE_LEN as u64, 2, pager.clone()).is_err());
        assert_eq!(frames.0.lock().unwrap().len(), 10);
    }
}
