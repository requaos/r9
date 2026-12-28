use super::*;
use ::factotum::env::Env;
use ::factotum::fs::{FactotumConfig, FactotumFs};
use ::factotum::rpc::{CoreCtx, Protocol, SegmentRole};
use ::factotum::wire::{TICKETLEN, TICKREQLEN};
use crypto::mac::Blake3;
use r9_9p::{Msg, ORDWR, serve};
use r9_identity_transport::{MAX_MSG1, MAX_MSG2, MAX_SERVER_DONE, MAX_GRANT, MAX_CRED};
use std::io::Cursor;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::Duration;

static ACTIVE: AtomicBool = AtomicBool::new(false);
const TIMEOUT: Duration = Duration::from_secs(15);
const START_SERVER: &[u8] = b"start proto=noise_ik role=server profile=synthetic";

fn exchange<S>(stream: S) -> Exchange<'static, S> {
    Exchange::new(stream, Instant::now() + TIMEOUT, &ACTIVE)
}

fn pair() -> (UnixStream, UnixStream) {
    let (a, b) = UnixStream::pair().unwrap();
    for socket in [&a, &b] {
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        socket.set_write_timeout(Some(TIMEOUT)).unwrap();
    }
    (a, b)
}

fn pattern(n: usize) -> Vec<u8> {
    let mut data: Vec<_> = (0..n).map(|i| (i % 251) as u8).collect();
    data[n - 5..].fill(0);
    data
}

fn done() -> Vec<u8> {
    let mut data = pattern(MAX_SERVER_DONE);
    let grant = &mut data[80..80 + MAX_GRANT];
    grant[..8].copy_from_slice(b"R9GRANT\0");
    grant[8..12].copy_from_slice(&(MAX_GRANT as u32).to_le_bytes());
    grant[12] = 3;
    grant[13] = 0;
    grant[14..16].copy_from_slice(&7u16.to_le_bytes());
    grant[112..144].copy_from_slice(&pattern(80)[32..64]);
    let cred = &mut data[80 + MAX_GRANT..];
    cred[..8].copy_from_slice(b"R9CRED\0\0");
    cred[8..12].copy_from_slice(&(MAX_CRED as u32).to_le_bytes());
    cred[12..16].copy_from_slice(&[2, 0, 0, 0]);
    data
}

struct Synthetic;

impl Env for Synthetic {
    fn fill_random(&mut self, _: &mut [u8]) {
        unreachable!()
    }
    fn register_caphash(&mut self, _: &[u8; 20]) -> bool {
        unreachable!()
    }
    fn get_as_tickets(
        &mut self,
        _: &str,
        _: &[u8; TICKREQLEN],
    ) -> Result<[u8; 2 * TICKETLEN], String> {
        unreachable!()
    }
}

fn start(
    _: &mut CoreCtx<'_, Synthetic>,
    user: &str,
    role: SegmentRole,
    args: &str,
) -> Result<Protocol, String> {
    assert_eq!(user, "test");
    assert_eq!(args, "profile=synthetic");
    match role {
        SegmentRole::Client => Ok(Protocol::Client {
            msg1: pattern(MAX_MSG1),
            finish: Box::new(|msg2| {
                assert_eq!(msg2, pattern(MAX_MSG2));
                Ok(pattern(80))
            }),
        }),
        SegmentRole::Server => Ok(Protocol::Server(Box::new(|msg1| {
            assert_eq!(msg1, pattern(MAX_MSG1));
            Ok((pattern(MAX_MSG2), done()))
        }))),
    }
}

fn open(client: &mut Client<UnixStream>, fid: u32) {
    client.walk(1, fid, &["factotum", "rpc"]).unwrap();
    client.open(fid, ORDWR).unwrap();
}

fn factotum(msize: u32) -> (Client<UnixStream>, thread::JoinHandle<()>) {
    let (a, mut b) = pair();
    let handle = thread::spawn(move || {
        let mut fs =
            FactotumFs::new(FactotumConfig::new("test"), Synthetic).with_segment_start(start);
        serve(&mut b, &mut fs).unwrap();
    });
    let mut client = Client::new(a);
    assert_eq!(client.version(msize, "9P2000").unwrap(), msize);
    client.attach(1, "test", "").unwrap();
    open(&mut client, 2);
    (client, handle)
}

/// Short TCP-like stream operations independent of 9P fragment sizes.
struct Short(UnixStream);

impl Read for Short {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(73);
        self.0.read(&mut buf[..n])
    }
}

impl Write for Short {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(&buf[..buf.len().min(211)])
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[test]
fn maximum_rpc_and_auth_fid_roundtrip_over_three_socket_pairs() {
    for msize in [128, 257, 8192] {
        let (a, b) = pair();
        let server = thread::spawn(move || {
            let (mut rpc, fs) = factotum(msize);
            let mut t = Blake3::new();
            let result = exchange(Short(b))
                .auth_server(9, msize, &mut t, |msg1| {
                    fid_rpc(&mut rpc, 2, msize, 0)?.server("profile=synthetic", msg1)
                })
                .unwrap();
            assert_eq!(&*result, done());
            let view = server_done(&result).unwrap();
            assert_eq!((view.grant.len(), view.credential.len()), (MAX_GRANT, MAX_CRED));
            rpc.clunk(2).unwrap();
            drop(rpc);
            fs.join().unwrap();
            t.finalize()
        });
        let (mut rpc, fs) = factotum(msize);
        let (pending, msg1) =
            fid_rpc(&mut rpc, 2, msize, 0).unwrap().client("profile=synthetic").unwrap();
        let mut t = Blake3::new();
        let msg2 = exchange(Short(a)).auth_client(9, msize, &mut t, &msg1).unwrap();
        assert_eq!(&*pending.finish(&msg2).unwrap(), pattern(80));
        rpc.clunk(2).unwrap();
        drop(rpc);
        fs.join().unwrap();
        assert_eq!(server.join().unwrap(), t.finalize());
    }
}

#[test]
fn malformed_or_clunked_rpc_cannot_resume_or_change_another_fid() {
    let (mut rpc, fs) = factotum(512);
    let part = [b"part ".as_slice(), &(MAX_MSG1 as u32).to_le_bytes(), &[0; 4], &[1]].concat();
    let legacy = b"start2 proto=noise_ik role=server profile=synthetic";
    open(&mut rpc, 3);
    assert!(rpc.write(3, 0, legacy).is_err());
    rpc.clunk(3).unwrap();
    for bad in [&part[..], b"read", b"write obsolete", b"start proto=noise_ik", b"abort"] {
        open(&mut rpc, 3);
        for req in [START_SERVER, &part] {
            rpc.write(3, 0, req).unwrap();
            assert_eq!(rpc.read(3, 0, 256).unwrap(), b"ok");
        }
        let wrote = rpc.write(3, 0, bad);
        assert!(wrote.is_err() || rpc.read(3, 0, 256).is_err());
        assert!(rpc.write(3, 0, START_SERVER).is_err());
        rpc.clunk(3).unwrap();
    }
    rpc.write(2, 0, START_SERVER).unwrap();
    assert_eq!(rpc.read(2, 0, 256).unwrap(), b"ok");
    rpc.write(2, 0, &part).unwrap();
    assert_eq!(rpc.read(2, 0, 256).unwrap(), b"ok");
    rpc.clunk(2).unwrap();
    open(&mut rpc, 2);
    rpc.write(2, 0, START_SERVER).unwrap();
    assert_eq!(rpc.read(2, 0, 256).unwrap(), b"ok");
    let mut gap = part;
    gap[9] = 1;
    rpc.write(2, 0, &gap).unwrap();
    assert!(rpc.read(2, 0, 256).is_err());
    drop(rpc);
    fs.join().unwrap();
}

#[test]
fn raw_maximum_transcript_includes_names_lengths_and_status() {
    let (a, b) = pair();
    let server = thread::spawn(move || {
        exchange(Short(b))
            .raw_server(|aname, uname, msg1| {
                assert_eq!((aname, uname), ("abc", "x"));
                assert_eq!(&**msg1, pattern(MAX_MSG1));
                Ok((Body::new(Kind::Msg2, pattern(MAX_MSG2))?, ()))
            })
            .unwrap()
            .1
    });
    let msg1 = Body::new(Kind::Msg1, pattern(MAX_MSG1)).unwrap();
    let (msg2, hash) = exchange(Short(a)).raw_client("abc", "x", &msg1).unwrap();
    assert_eq!(&*msg2, pattern(MAX_MSG2));
    let mut t = Blake3::new();
    t.update(b"r9mesh\0\0\x03\0abc\x01\0x");
    t.update(&131_744u32.to_le_bytes());
    t.update(&msg1);
    t.update(&[0]);
    t.update(&65_744u32.to_le_bytes());
    t.update(&msg2);
    assert_eq!(hash, t.finalize());
    assert_eq!(server.join().unwrap(), hash);
}

#[derive(Default)]
struct Wire {
    input: Cursor<Vec<u8>>,
    output: Vec<u8>,
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.input.read(buf)
    }
}
impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.output.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Wire {
    fn add(&mut self, msg: Msg) {
        self.input.get_mut().extend(msg.to_vec().unwrap());
    }
}

fn write(offset: i64, data: Vec<u8>) -> Msg {
    Msg::Twrite { tag: 7, fid: 9, offset, data }
}

#[test]
fn auth_rejects_before_callback_and_discards_incomplete_output() {
    let early = Msg::Tread { tag: 8, fid: 9, offset: 0, count: 3 };
    for bad in [
        write(0, vec![1]),
        write(3, vec![1]),
        write(4, vec![]),
        write(5, vec![2]),
        write(-1, vec![1]),
        write(4, vec![0; 449]),
        early.clone(),
        Msg::Tclunk { tag: 8, fid: 9 },
        Msg::Tflush { tag: 8, oldtag: 7 },
        Msg::Twrite { tag: 8, fid: 10, offset: 4, data: vec![1] },
    ] {
        let mut wire = Wire::default();
        wire.add(write(0, 448u32.to_le_bytes().to_vec()));
        wire.add(bad);
        assert!(
            exchange(wire).auth_server::<()>(9, 512, &mut Blake3::new(), |_| panic!()).is_err()
        );
    }
    for msize in [23, 474, 475] {
        let mut wire = Wire::default();
        wire.add(write(0, [&448u32.to_le_bytes()[..], &[1; 448]].concat()));
        wire.add(early.clone());
        wire.add(early.clone());
        let mut calls = 0;
        let result = exchange(&mut wire).auth_server(9, msize, &mut Blake3::new(), |_| {
            calls += 1;
            Ok((Body::new(Kind::Msg2, pattern(240))?, ()))
        });
        assert!(result.is_err());
        assert_eq!(calls, usize::from(msize == 475));
    }
}

#[test]
fn auth_phase_change_clunk_and_timeout_discard_state() {
    let full_msg1 = [&448u32.to_le_bytes()[..], &[1; 448]].concat();
    // A clunk mid-write is refused and never delivers a callback.
    let mut wire = Wire::default();
    wire.add(write(0, full_msg1[..100].to_vec()));
    wire.add(Msg::Tclunk { tag: 8, fid: 9 });
    let mut calls = 0;
    assert!(
        exchange(&mut wire)
            .auth_server::<()>(9, 512, &mut Blake3::new(), |_| {
                calls += 1;
                Ok((Body::new(Kind::Msg2, pattern(240))?, ()))
            })
            .is_err()
    );
    assert_eq!(calls, 0, "a clunked auth stream never invokes the callback");

    // A restart at offset zero after a partial write is refused.
    let mut wire = Wire::default();
    wire.add(write(0, full_msg1[..100].to_vec()));
    wire.add(write(0, full_msg1.clone()));
    assert!(
        exchange(&mut wire)
            .auth_server::<()>(9, 512, &mut Blake3::new(), |_| {
                Ok((Body::new(Kind::Msg2, pattern(240))?, ()))
            })
            .is_err()
    );

    // A timeout before the complete writer message discards the partial state.
    let mut wire = Wire::default();
    wire.add(write(0, full_msg1[..100].to_vec()));
    let expired = Instant::now() - Duration::from_millis(1);
    assert!(
        Exchange::new(&mut wire, expired, &ACTIVE)
            .auth_server::<()>(9, 512, &mut Blake3::new(), |_| {
                panic!("callback must not run before the complete message")
            })
            .is_err()
    );
    assert_eq!(wire.output, b"");
}

#[test]
fn cancellation_deadline_and_truncation_never_publish() {
    let cancel = AtomicBool::new(false);
    let mut wire = Wire::default();
    wire.add(write(0, [&448u32.to_le_bytes()[..], &[1; 448]].concat()));
    assert!(
        Exchange::new(&mut wire, Instant::now(), &cancel)
            .auth_server::<()>(9, 512, &mut Blake3::new(), |_| panic!())
            .is_err()
    );
    assert_eq!(wire.input.position(), 0);
    assert!(
        Exchange::new(&mut wire, Instant::now() + TIMEOUT, &cancel)
            .auth_server(9, 512, &mut Blake3::new(), |_| {
                cancel.store(true, Ordering::Release);
                Ok((Body::new(Kind::Msg2, pattern(240))?, ()))
            })
            .is_err()
    );
    assert!(wire.output.is_empty());
    for raw in [
        b"r9mesh1\0".as_slice(),
        b"r9mesh2\0",
        b"r9mesh3\0",
        b"r9mesh\0\0\0\0\0\xff\xff\xff\xff",
        b"r9mesh\0\0\0\0\0\xc0\x01\0\0short",
    ] {
        let wire = Wire { input: Cursor::new(raw.to_vec()), ..Wire::default() };
        assert!(exchange(wire).raw_server::<()>(|_, _, _| panic!()).is_err());
    }
}

#[test]
fn short_ack_resumes_inside_prefix_and_short_reads_keep_exact_offsets() {
    let msg1 = Body::new(Kind::Msg1, pattern(448)).unwrap();
    let mut wire = Wire::default();
    wire.add(Msg::Rwrite { tag: 2, count: 1 });
    wire.add(Msg::Rwrite { tag: 3, count: 451 });
    wire.add(Msg::Rread { tag: 4, data: vec![240, 0] });
    wire.add(Msg::Rread { tag: 5, data: [&[0, 0][..], &pattern(240)].concat() });
    let mut t = Blake3::new();
    let msg2 = exchange(&mut wire).auth_client(9, 475, &mut t, &msg1).unwrap();
    assert_eq!(&*msg2, pattern(240));
    let (first, n) = Msg::decode(&wire.output).unwrap();
    assert_eq!(n, 475);
    let Msg::Twrite { data, .. } = first else { panic!() };
    assert_eq!(&data[..4], &448u32.to_le_bytes());
    let (second, m) = Msg::decode(&wire.output[n..]).unwrap();
    assert_eq!(second, Msg::Twrite { tag: 3, fid: 9, offset: 1, data: data[1..].to_vec() });
    let (read, l) = Msg::decode(&wire.output[n + m..]).unwrap();
    assert_eq!(read, Msg::Tread { tag: 4, fid: 9, offset: 0, count: 464 });
    let (read, _) = Msg::decode(&wire.output[n + m + l..]).unwrap();
    assert_eq!(read, Msg::Tread { tag: 5, fid: 9, offset: 2, count: 464 });
    for (tag, count) in [(2, 0), (2, 453), (1, 452)] {
        let mut wire = Wire::default();
        wire.add(Msg::Rwrite { tag, count });
        assert!(exchange(&mut wire).auth_client(9, 475, &mut t, &msg1).is_err());
        assert_eq!(wire.output.len(), 475);
    }
}

#[test]
fn raw_refusal_and_wrong_message_kinds_do_not_publish() {
    let mut wire = Wire::default();
    wire.input.get_mut().extend(b"r9mesh\0\0\0\0\0\0\xc0\x01\0\0");
    wire.input.get_mut().extend(pattern(448));
    assert!(exchange(&mut wire).raw_server::<()>(|_, _, _| Err("private".into())).is_err());
    assert_eq!(&wire.output, b"\x01\x07\x00refused");
    let wrong = Body::new(Kind::Msg2, pattern(448)).unwrap();
    let mut wire = Wire::default();
    assert!(exchange(&mut wire).raw_client("", "", &wrong).is_err());
    assert!(wire.output.is_empty());
}

#[test]
fn rejects_r9grant2_r9cred02_old_done_frames() {
    let mut old_grant = done();
    old_grant[80..88].copy_from_slice(b"R9GRANT2");
    assert!(Body::new(Kind::ServerDone, old_grant).is_err());
    let mut old_cred = done();
    old_cred[80 + MAX_GRANT..80 + MAX_GRANT + 8].copy_from_slice(b"R9CRED02");
    assert!(Body::new(Kind::ServerDone, old_cred).is_err());
    let mut mismatch = done();
    mismatch[32] ^= 1;
    assert!(Body::new(Kind::ServerDone, mismatch).is_err());
}

#[test]
fn atomic_file_rpc_never_retries_a_short_command_or_falls_back() {
    let mut file = Cursor::new([0; 8]);
    assert!(file_rpc(&mut file, 4096).unwrap().client("profile=test").is_err());
    assert_eq!(file.into_inner(), *b"start pr");
    let mut wire = Wire::default();
    wire.input.get_mut().extend(b"error unknown verb");
    assert!(file_rpc(&mut wire, 64).unwrap().client("profile=test").is_err());
    assert_eq!(wire.output, b"start proto=noise_ik role=client profile=test");
}
