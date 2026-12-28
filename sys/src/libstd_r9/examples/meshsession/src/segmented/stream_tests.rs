use super::*;
use crate::tests::good_server_done;
use crypto::identity::Principal;
use r9_identity_transport::{MAX_CRED, MAX_GRANT, MAX_RPC, Part, Parts};
use std::io::{Cursor, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(5);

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

fn parts_for(n: usize) -> usize {
    n.div_ceil(MAX_PART)
}

const MAX_PART: usize = 4000;

fn max_server_done() -> Body {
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
    Body::new(Kind::ServerDone, data).unwrap()
}

fn raw_client_bytes(aname: &str, uname: &str, msg1: &Body) -> Vec<u8> {
    let mut out = crate::raw::MAGIC.to_vec();
    crate::raw::put_str(&mut out, aname).unwrap();
    crate::raw::put_str(&mut out, uname).unwrap();
    out.extend_from_slice(&(msg1.len() as u32).to_le_bytes());
    out.extend_from_slice(msg1);
    out
}

#[derive(Default, Debug)]
struct Counts {
    starts: usize,
    msg1_sent: usize,
    msg1_recv: usize,
    msg2_sent: usize,
    msg2_recv: usize,
    done_sent: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FakeRole {
    Client,
    Server,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Start,
    SendMsg1,
    WaitMsg2,
    SendClientDone,
    WaitMsg1,
    SendMsg2,
    SendServerDone,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutKind {
    None,
    Msg1,
    Msg2,
    Done,
}

struct FakeFactotum {
    role: FakeRole,
    expected_start: String,
    msg1: Body,
    msg2: Body,
    done: Body,
    phase: Phase,
    outgoing: OutKind,
    offset: usize,
    incoming: Option<Parts>,
    counts: Arc<Mutex<Counts>>,
}

impl FakeFactotum {
    fn client(
        params: &str,
        msg1: Body,
        msg2: Body,
        done: Body,
        counts: Arc<Mutex<Counts>>,
    ) -> Self {
        Self {
            role: FakeRole::Client,
            expected_start: format!("start proto=noise_ik role=client {params}"),
            msg1,
            msg2,
            done,
            phase: Phase::Start,
            outgoing: OutKind::None,
            offset: 0,
            incoming: None,
            counts,
        }
    }

    fn server(
        params: &str,
        msg1: Body,
        msg2: Body,
        done: Body,
        counts: Arc<Mutex<Counts>>,
    ) -> Self {
        Self {
            role: FakeRole::Server,
            expected_start: format!("start proto=noise_ik role=server {params}"),
            msg1,
            msg2,
            done,
            phase: Phase::Start,
            outgoing: OutKind::None,
            offset: 0,
            incoming: None,
            counts,
        }
    }

    fn into_rpc(self) -> Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>> {
        let mut state = self;
        Rpc::new(move |line| state.call(line), MAX_RPC).unwrap()
    }

    fn call(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
        if self.phase == Phase::Start && line == self.expected_start.as_bytes() {
            self.counts.lock().unwrap().starts += 1;
            match self.role {
                FakeRole::Client => {
                    self.phase = Phase::SendMsg1;
                    self.outgoing = OutKind::Msg1;
                    self.offset = 0;
                }
                FakeRole::Server => {
                    self.phase = Phase::WaitMsg1;
                    self.incoming = Some(Parts::new(Part::Request, Kind::Msg1));
                }
            }
            return Ok(b"ok".to_vec());
        }
        if line == b"read" {
            return self.read_reply();
        }
        if line.starts_with(b"part ") {
            return self.receive_part(line);
        }
        Err("unexpected factotum RPC request".into())
    }

    fn read_reply(&mut self) -> Result<Vec<u8>, String> {
        let kind = self.outgoing;
        let body = match kind {
            OutKind::Msg1 => &self.msg1,
            OutKind::Msg2 => &self.msg2,
            OutKind::Done => &self.done,
            OutKind::None => return Err("unexpected factotum read".into()),
        };
        let mut out = vec![0u8; MAX_RPC];
        let (len, n) = Part::Reply.encode(body, self.offset, &mut out).map_err(str::to_string)?;
        out.truncate(len);
        self.offset += n;
        let finished = self.offset == body.len();
        {
            let mut counts = self.counts.lock().unwrap();
            match kind {
                OutKind::Msg1 => counts.msg1_sent += 1,
                OutKind::Msg2 => counts.msg2_sent += 1,
                OutKind::Done => counts.done_sent += 1,
                OutKind::None => {}
            }
        }
        if finished {
            match (self.role, kind) {
                (FakeRole::Client, OutKind::Msg1) => {
                    self.phase = Phase::WaitMsg2;
                    self.outgoing = OutKind::None;
                    self.offset = 0;
                    self.incoming = Some(Parts::new(Part::Request, Kind::Msg2));
                }
                (FakeRole::Client, OutKind::Done) => {
                    self.phase = Phase::Done;
                    self.outgoing = OutKind::None;
                }
                (FakeRole::Server, OutKind::Msg2) => {
                    self.phase = Phase::SendServerDone;
                    self.outgoing = OutKind::Done;
                    self.offset = 0;
                }
                (FakeRole::Server, OutKind::Done) => {
                    self.phase = Phase::Done;
                    self.outgoing = OutKind::None;
                }
                _ => return Err("invalid factotum send state".into()),
            }
        }
        Ok(out)
    }

    fn receive_part(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
        let phase = self.phase;
        if !matches!(phase, Phase::WaitMsg1 | Phase::WaitMsg2) {
            return Err("unexpected factotum part".into());
        }
        let body = {
            let parts = self.incoming.as_mut().ok_or("missing factotum frame")?;
            parts.push(line).map_err(str::to_string)?
        };
        {
            let mut counts = self.counts.lock().unwrap();
            if phase == Phase::WaitMsg1 {
                counts.msg1_recv += 1;
            } else {
                counts.msg2_recv += 1;
            }
        }
        if let Some(body) = body {
            let expected = if phase == Phase::WaitMsg1 { &self.msg1 } else { &self.msg2 };
            if &*body != &**expected {
                return Err("unexpected factotum message body".into());
            }
            self.incoming = None;
            match phase {
                Phase::WaitMsg1 => {
                    self.phase = Phase::SendMsg2;
                    self.outgoing = OutKind::Msg2;
                    self.offset = 0;
                }
                Phase::WaitMsg2 => {
                    self.phase = Phase::SendClientDone;
                    self.outgoing = OutKind::Done;
                    self.offset = 0;
                }
                _ => unreachable!(),
            }
        }
        Ok(b"ok".to_vec())
    }
}

struct Wire {
    input: Cursor<Vec<u8>>,
    output: Vec<u8>,
}

impl Wire {
    fn default() -> Self {
        Self { input: Cursor::new(Vec::new()), output: Vec::new() }
    }

    fn with_input(input: Vec<u8>) -> Self {
        Self { input: Cursor::new(input), output: Vec::new() }
    }
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.output.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn never_rpc(calls: Arc<AtomicUsize>) -> Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>> {
    Rpc::new(
        move |_| -> Result<Vec<u8>, String> {
            calls.fetch_add(1, Ordering::SeqCst);
            Err("unexpected RPC".into())
        },
        MAX_RPC,
    )
    .unwrap()
}

struct ServerReport {
    secret: Vec<u8>,
    token: Vec<u8>,
    h0: [u8; 32],
    msize: u32,
    peer: [u8; 16],
    serial: u64,
}

#[test]
fn generic_rexec_handoff_returns_material_and_seals() {
    let (done_body, _credential) = good_server_done();
    let expected_identity = server_done_identity(&done_body).unwrap();
    let frame_len = expected_identity.effective_frame.len();
    let msg1_data = pattern(MAX_MSG1);
    let msg2_data = pattern(64 + 144 + frame_len);
    let msg1_server = Body::new(Kind::Msg1, msg1_data.clone()).unwrap();
    let msg1_client = Body::new(Kind::Msg1, msg1_data).unwrap();
    let msg2_server = Body::new(Kind::Msg2, msg2_data.clone()).unwrap();
    let msg2_client = Body::new(Kind::Msg2, msg2_data).unwrap();
    let msg2_len = msg2_server.len();
    let done_len = done_body.len();
    let client_done = Body::new(
        Kind::ClientDone,
        [
            &[0x33u8; 32][..],
            &[0x44u8; 32],
            &expected_identity.peer_node_id.0,
        ]
        .concat(),
    )
    .unwrap();

    let (mut a, mut b) = pair();
    let counts_server = Arc::new(Mutex::new(Counts::default()));
    let server_counts = Arc::clone(&counts_server);
    let expected_server_id = expected_identity.clone();
    let server = thread::spawn(move || {
        let rpc = FakeFactotum::server(
            "profile=rexec",
            msg1_server,
            msg2_server,
            done_body,
            server_counts,
        )
        .into_rpc();
        let opts = Options::timeout(Duration::from_secs(10));
        let accepted = accept_with(
            &mut b,
            rpc,
            "rexec",
            "rexec",
            "alice",
            &opts,
            |identity, credential| {
                assert_eq!(identity.uid.unwrap().get(), 1001);
                assert_eq!(
                    identity.principal,
                    Principal::User(identity.domain, identity.uid.unwrap())
                );
                assert_eq!(credential.leaf().fields.reference.serial.get(), 9);
                Ok(credential.leaf().fields.reference.serial.get())
            },
        )
        .unwrap();
        assert_eq!(accepted.session.identity, expected_server_id);
        assert_eq!(accepted.session.service, REXEC_SERVICE);
        assert_eq!(accepted.session.user, "alice");
        assert_eq!(accepted.session.msize, MSIZE);
        assert_eq!(accepted.session.peer, expected_identity.peer_node_id.0);
        assert_eq!(accepted.session.effective_frame(), expected_identity.effective_frame);
        let reader = b.try_clone().unwrap();
        let (mut sr, mut sw) = accepted.session.sealed(reader, b).split();
        let mut req = [0u8; 4];
        sr.read_exact(&mut req).unwrap();
        assert_eq!(&req, b"ping");
        sw.write_all(b"pong").unwrap();
        sw.flush().unwrap();
        sw.close_write().unwrap();
        ServerReport {
            secret: accepted.session.session_secret.to_vec(),
            token: accepted.session.token.to_vec(),
            h0: accepted.session.h0,
            msize: accepted.session.msize,
            peer: accepted.session.peer,
            serial: accepted.admission,
        }
    });

    let counts_client = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::client(
        "profile=rexec",
        msg1_client,
        msg2_client,
        client_done,
        Arc::clone(&counts_client),
    )
    .into_rpc();
    let opts = Options::timeout(Duration::from_secs(10));
    let client = dial_with(&mut a, rpc, "rexec", "rexec", "alice", &opts).unwrap();
    assert_eq!(client.msize, MSIZE);
    assert_eq!(client.peer, expected_identity.peer_node_id.0);
    let (mut cr, mut cw) = client.sealed(a.try_clone().unwrap(), a).split();
    cw.write_all(b"ping").unwrap();
    cw.flush().unwrap();
    let mut resp = [0u8; 4];
    cr.read_exact(&mut resp).unwrap();
    assert_eq!(&resp, b"pong");

    let report = server.join().unwrap();
    assert_eq!(&client.session_secret[..], &report.secret[..]);
    assert_eq!(&client.token[..], &report.token[..]);
    assert_eq!(client.h0, report.h0);
    assert_eq!(report.msize, MSIZE);
    assert_eq!(report.peer, client.peer);
    assert_eq!(report.serial, 9);

    let cc = counts_client.lock().unwrap();
    assert_eq!(cc.starts, 1);
    assert_eq!(cc.msg1_sent, parts_for(MAX_MSG1));
    assert_eq!(cc.msg1_sent, 33);
    assert_eq!(cc.msg2_recv, parts_for(msg2_len));
    assert_eq!(cc.done_sent, 1);
    let cs = counts_server.lock().unwrap();
    assert_eq!(cs.starts, 1);
    assert_eq!(cs.msg1_recv, 33);
    assert_eq!(cs.msg2_sent, parts_for(msg2_len));
    assert_eq!(cs.done_sent, parts_for(done_len));
}

#[test]
fn generic_handoff_uses_maximum_33_17_1_50_fragments() {
    let msg1_data = pattern(MAX_MSG1);
    let msg2_data = pattern(MAX_MSG2);
    let done_data = [
        &[0x77u8; 32][..],
        &[0x88u8; 32],
        &[0x99u8; 16],
    ]
    .concat();
    let msg1 = Body::new(Kind::Msg1, msg1_data.clone()).unwrap();
    let msg2 = Body::new(Kind::Msg2, msg2_data.clone()).unwrap();
    let client_done = Body::new(Kind::ClientDone, done_data).unwrap();

    let (mut a, mut b) = pair();
    let server = thread::spawn(move || {
        let stop = AtomicBool::new(false);
        let expected_msg1 = msg1_data;
        let expected_msg2 = msg2_data;
        let ((), h0) = Exchange::new(&mut b, Instant::now() + TIMEOUT, &stop)
            .raw_server(|aname, uname, msg1| {
                assert_eq!((aname, uname), (REXEC_SERVICE, "alice"));
                assert_eq!(&**msg1, &expected_msg1[..]);
                Ok((Body::new(Kind::Msg2, expected_msg2.clone()).unwrap(), ()))
            })
            .unwrap();
        h0
    });
    let counts = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::client(
        "profile=rexec",
        msg1,
        msg2,
        client_done,
        Arc::clone(&counts),
    )
    .into_rpc();
    let client =
        dial_with(&mut a, rpc, "rexec", REXEC_SERVICE, "alice", &Options::timeout(TIMEOUT))
            .unwrap();
    assert_eq!(&client.session_secret[..], &[0x77; 32]);
    assert_eq!(&client.token[..], &[0x88; 32]);
    assert_eq!(client.peer, [0x99; 16]);
    assert_eq!(client.h0, server.join().unwrap());
    let counts = counts.lock().unwrap();
    assert_eq!(counts.msg1_sent, 33);
    assert_eq!(counts.msg2_recv, 17);
    assert_eq!(counts.done_sent, 1);

    let rpc_counts = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::server(
        "profile=rexec",
        Body::new(Kind::Msg1, pattern(MAX_MSG1)).unwrap(),
        Body::new(Kind::Msg2, pattern(MAX_MSG2)).unwrap(),
        max_server_done(),
        Arc::clone(&rpc_counts),
    )
    .into_rpc();
    let (reply, done) = rpc
        .server("profile=rexec", &Body::new(Kind::Msg1, pattern(MAX_MSG1)).unwrap())
        .unwrap();
    assert_eq!(&*reply, &pattern(MAX_MSG2)[..]);
    assert_eq!(&*done, &*max_server_done());
    let counts = rpc_counts.lock().unwrap();
    assert_eq!(counts.msg1_recv, 33);
    assert_eq!(counts.msg2_sent, 17);
    assert_eq!(counts.done_sent, 50);
    assert_eq!(counts.done_sent, MAX_SERVER_DONE.div_ceil(MAX_PART));
}

#[test]
fn invalid_names_rejected_before_rpc_or_wire() {
    let bad_profiles = ["", "bad name", "a/b", &"a".repeat(65)];
    for profile_name in bad_profiles {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut wire = Wire::default();
        let result = dial_with(
            &mut wire,
            never_rpc(Arc::clone(&calls)),
            profile_name,
            "rexec",
            "alice",
            &Options::timeout(TIMEOUT),
        );
        assert!(result.is_err(), "profile {profile_name:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(wire.output.is_empty());
    }
    for service in ["", "rex ec", "rex\0", "réxec", &"a".repeat(257)] {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut wire = Wire::default();
        let result = dial_with(
            &mut wire,
            never_rpc(Arc::clone(&calls)),
            "rexec",
            service,
            "alice",
            &Options::timeout(TIMEOUT),
        );
        assert!(result.is_err(), "service {service:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(wire.output.is_empty());
    }
    for user in ["", "a\nb", "a\0b", &"a".repeat(257)] {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut wire = Wire::default();
        let result = dial_with(
            &mut wire,
            never_rpc(Arc::clone(&calls)),
            "rexec",
            "rexec",
            user,
            &Options::timeout(TIMEOUT),
        );
        assert!(result.is_err(), "user {user:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(wire.output.is_empty());
    }
    for service in ["", "rex ec", "réxec"] {
        let rpc_calls = Arc::new(AtomicUsize::new(0));
        let admit_calls = Arc::new(AtomicUsize::new(0));
        let mut wire = Wire::default();
        let admit = Arc::clone(&admit_calls);
        let result = accept_with(
            &mut wire,
            never_rpc(Arc::clone(&rpc_calls)),
            "rexec",
            service,
            "alice",
            &Options::timeout(TIMEOUT),
            move |_, _| {
                admit.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(rpc_calls.load(Ordering::SeqCst), 0);
        assert_eq!(admit_calls.load(Ordering::SeqCst), 0);
        assert!(wire.output.is_empty());
    }
}

fn run_client_handshake(
    done: Vec<u8>,
    expected_peer: Option<[u8; 16]>,
) -> Result<ClientSession, String> {
    let (mut a, mut b) = pair();
    let server = thread::spawn(move || {
        let stop = AtomicBool::new(false);
        let result = Exchange::new(&mut b, Instant::now() + TIMEOUT, &stop).raw_server(
            |_, _, msg1| {
                assert_eq!(msg1.len(), 448);
                Ok((Body::new(Kind::Msg2, pattern(256)).unwrap(), ()))
            },
        );
        result.is_ok()
    });
    let counts = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::client(
        "profile=rexec",
        Body::new(Kind::Msg1, pattern(448)).unwrap(),
        Body::new(Kind::Msg2, pattern(256)).unwrap(),
        Body::new(Kind::ClientDone, done).unwrap(),
        counts,
    )
    .into_rpc();
    let mut opts = Options::timeout(TIMEOUT);
    if let Some(peer) = expected_peer {
        opts = opts.expect_peer(peer);
    }
    let result = dial_with(&mut a, rpc, "rexec", REXEC_SERVICE, "alice", &opts);
    assert!(server.join().unwrap());
    result
}

#[test]
fn client_rejects_zero_material_wrong_peer_and_truncation() {
    let valid_peer = [0xAA; 16];
    let valid_done = |secret: [u8; 32], token: [u8; 32], peer: [u8; 16]| {
        [&secret[..], &token, &peer].concat()
    };
    for (secret, token, peer) in [
        ([0u8; 32], [0x44u8; 32], valid_peer),
        ([0x33u8; 32], [0u8; 32], valid_peer),
        ([0x33u8; 32], [0x44u8; 32], [0u8; 16]),
    ] {
        let result = run_client_handshake(valid_done(secret, token, peer), None);
        assert!(result.is_err());
        let err = result.err().unwrap();
        assert!(err.contains("invalid protected client result"), "{err}");
    }
    let result = run_client_handshake(
        valid_done([0x33; 32], [0x44; 32], valid_peer),
        Some([0xEE; 16]),
    );
    assert!(result.is_err());
    assert!(result.err().unwrap().contains("wrong protected peer"));

    let (mut a, mut b) = pair();
    let server = thread::spawn(move || {
        let stop = AtomicBool::new(false);
        Exchange::new(&mut b, Instant::now() + TIMEOUT, &stop)
            .raw_server::<()>(|_, _, _| Err("private".into()))
            .is_err()
    });
    let counts = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::client(
        "profile=rexec",
        Body::new(Kind::Msg1, pattern(448)).unwrap(),
        Body::new(Kind::Msg2, pattern(256)).unwrap(),
        Body::new(
            Kind::ClientDone,
            valid_done([0x33; 32], [0x44; 32], valid_peer),
        )
        .unwrap(),
        counts,
    )
    .into_rpc();
    let result = dial_with(
        &mut a,
        rpc,
        "rexec",
        REXEC_SERVICE,
        "alice",
        &Options::timeout(TIMEOUT),
    );
    assert!(server.join().unwrap());
    assert!(result.is_err());
    assert!(result.err().unwrap().contains("server refused"));

    let (mut a, b) = pair();
    let server = thread::spawn(move || {
        let mut b = b;
        let mut out = vec![0u8];
        out.extend_from_slice(&800u32.to_le_bytes());
        out.extend_from_slice(&[0u8; 10]);
        b.write_all(&out).unwrap();
        let _ = b.shutdown(std::net::Shutdown::Both);
    });
    let counts = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::client(
        "profile=rexec",
        Body::new(Kind::Msg1, pattern(448)).unwrap(),
        Body::new(Kind::Msg2, pattern(256)).unwrap(),
        Body::new(
            Kind::ClientDone,
            valid_done([0x33; 32], [0x44; 32], valid_peer),
        )
        .unwrap(),
        counts,
    )
    .into_rpc();
    let result = dial_with(
        &mut a,
        rpc,
        "rexec",
        REXEC_SERVICE,
        "alice",
        &Options::timeout(TIMEOUT),
    );
    server.join().unwrap();
    assert!(result.is_err());
}

#[test]
fn server_handoff_rejects_wrong_service_user_zero_material_and_denial() {
    let (mut a, mut b) = pair();
    let rpc_calls = Arc::new(AtomicUsize::new(0));
    let admit_calls = Arc::new(AtomicUsize::new(0));
    let counts = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::server(
        "profile=rexec",
        Body::new(Kind::Msg1, pattern(448)).unwrap(),
        Body::new(Kind::Msg2, pattern(256)).unwrap(),
        good_server_done().0,
        Arc::clone(&counts),
    )
    .into_rpc();
    let admit = Arc::clone(&admit_calls);
    let server = thread::spawn(move || {
        let opts = Options::timeout(Duration::from_secs(10));
        accept_with(
            &mut b,
            rpc,
            "rexec",
            REXEC_SERVICE,
            "alice",
            &opts,
            move |_, _| {
                admit.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        )
        .is_err()
    });
    let stop = AtomicBool::new(false);
    let wrong = Exchange::new(&mut a, Instant::now() + TIMEOUT, &stop).raw_client(
        "import",
        "alice",
        &Body::new(Kind::Msg1, pattern(448)).unwrap(),
    );
    assert!(wrong.is_err());
    assert!(server.join().unwrap());
    assert_eq!(counts.lock().unwrap().starts, 0);
    assert_eq!(admit_calls.load(Ordering::SeqCst), 0);
    let _ = rpc_calls;

    let msg1 = Body::new(Kind::Msg1, pattern(448)).unwrap();
    let frame = crate::tests::frame(&[0, 1, 63, u64::MAX]);
    let msg2_len = 64 + 144 + frame.len();
    let build = |done: Body| {
        let counts = Arc::new(Mutex::new(Counts::default()));
        let rpc = FakeFactotum::server(
            "profile=rexec",
            Body::new(Kind::Msg1, pattern(448)).unwrap(),
            Body::new(Kind::Msg2, pattern(msg2_len)).unwrap(),
            done,
            Arc::clone(&counts),
        )
        .into_rpc();
        (rpc, counts)
    };

    let (done, credential) = good_server_done();
    let mut bad_peer = done.to_vec();
    bad_peer[64..80].fill(0);
    let bad_peer = Body::new(Kind::ServerDone, bad_peer).unwrap();
    let cases = [
        (
            "rexec",
            "alice",
            crate::tests::server_done_for(&credential, &[0, 1, 63, u64::MAX], [0x44; 32], [0; 32], 7),
            1,
        ),
        (
            "rexec",
            "alice",
            crate::tests::server_done_for(&credential, &[0, 1, 63, u64::MAX], [0; 32], [0x33; 32], 7),
            1,
        ),
        ("rexec", "alice", bad_peer, 1),
        ("rexec", "bob", done, 0),
    ];
    for (service, user, done, expected_starts) in cases {
        let mut wire = Wire::with_input(raw_client_bytes(service, user, &msg1));
        let (rpc, counts) = build(done);
        let admit_calls = Arc::new(AtomicUsize::new(0));
        let admit = Arc::clone(&admit_calls);
        let result = accept_with(
            &mut wire,
            rpc,
            "rexec",
            REXEC_SERVICE,
            "alice",
            &Options::timeout(TIMEOUT),
            move |_, _| {
                admit.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(counts.lock().unwrap().starts, expected_starts);
        assert_eq!(admit_calls.load(Ordering::SeqCst), 0);
        assert_eq!(wire.output, b"\x01\x07\x00refused");
    }

    let (done, credential) = good_server_done();
    let denied = crate::tests::server_done_for(
        &credential,
        &[0, 1, 63, u64::MAX],
        [0x44; 32],
        [0x33; 32],
        7,
    );
    let _ = done;
    let mut wire = Wire::with_input(raw_client_bytes(REXEC_SERVICE, "alice", &msg1));
    let (rpc, counts) = build(denied);
    let admit_calls = Arc::new(AtomicUsize::new(0));
    let admit = Arc::clone(&admit_calls);
    let result = accept_with(
        &mut wire,
        rpc,
        "rexec",
        REXEC_SERVICE,
        "alice",
        &Options::timeout(TIMEOUT),
        move |_, _| -> Result<(), String> {
            admit.fetch_add(1, Ordering::SeqCst);
            Err("denied".into())
        },
    );
    assert!(result.is_err());
    assert_eq!(admit_calls.load(Ordering::SeqCst), 1);
    assert_eq!(counts.lock().unwrap().starts, 1);
    assert_eq!(wire.output, b"\x01\x07\x00refused");

    let (done, _credential) = good_server_done();
    let cancel = CancelToken::new();
    let opts = Options::new(Instant::now() + TIMEOUT, cancel.clone());
    let mut wire = Wire::with_input(raw_client_bytes(REXEC_SERVICE, "alice", &msg1));
    let (rpc, _counts) = build(done);
    let cancel_admit = cancel.clone();
    let result = accept_with(
        &mut wire,
        rpc,
        "rexec",
        REXEC_SERVICE,
        "alice",
        &opts,
        move |_, _| {
            cancel_admit.cancel();
            Ok(())
        },
    );
    assert!(result.is_err());
    assert!(opts.cancel.is_cancelled());
    assert!(wire.output.is_empty());

    let mut wire = Wire::with_input(b"r9mesh\0\0".to_vec());
    let (rpc, counts) = build(good_server_done().0);
    let admit_calls = Arc::new(AtomicUsize::new(0));
    let admit = Arc::clone(&admit_calls);
    let result = accept_with(
        &mut wire,
        rpc,
        "rexec",
        REXEC_SERVICE,
        "alice",
        &Options::timeout(TIMEOUT),
        move |_, _| {
            admit.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    );
    assert!(result.is_err());
    assert_eq!(counts.lock().unwrap().starts, 0);
    assert_eq!(admit_calls.load(Ordering::SeqCst), 0);
    assert!(wire.output.is_empty());
}

fn small_done(peer: [u8; 16]) -> Body {
    Body::new(
        Kind::ClientDone,
        [&[0x33u8; 32][..], &[0x44u8; 32], &peer].concat(),
    )
    .unwrap()
}

#[test]
fn blocked_handshake_io_cancels_on_timeout_and_token() {
    let (mut a, b) = pair();
    let counts = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::client(
        "profile=rexec",
        Body::new(Kind::Msg1, pattern(448)).unwrap(),
        Body::new(Kind::Msg2, pattern(256)).unwrap(),
        small_done([0xAA; 16]),
        counts,
    )
    .into_rpc();
    let cancel = CancelToken::new();
    let opts = Options::new(Instant::now() + Duration::from_millis(80), cancel)
        .with_interrupt(InterruptHandle::unix(&a));
    let start = Instant::now();
    let result = dial_with(&mut a, rpc, "rexec", REXEC_SERVICE, "alice", &opts);
    assert!(result.is_err());
    assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    drop(b);

    let (mut a, b) = pair();
    let counts = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::client(
        "profile=rexec",
        Body::new(Kind::Msg1, pattern(448)).unwrap(),
        Body::new(Kind::Msg2, pattern(256)).unwrap(),
        small_done([0xAA; 16]),
        counts,
    )
    .into_rpc();
    let cancel = CancelToken::new();
    let opts = Options::new(Instant::now() + Duration::from_secs(10), cancel.clone())
        .with_interrupt(InterruptHandle::unix(&a));
    let cancel_thread = cancel.clone();
    let trigger = thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        cancel_thread.cancel();
    });
    let start = Instant::now();
    let result = dial_with(&mut a, rpc, "rexec", REXEC_SERVICE, "alice", &opts);
    trigger.join().unwrap();
    assert!(result.is_err());
    let err = result.err().unwrap();
    assert!(err.contains("cancelled"), "{err}");
    assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    drop(b);

    let (mut a, b) = pair();
    let counts = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::server(
        "profile=rexec",
        Body::new(Kind::Msg1, pattern(448)).unwrap(),
        Body::new(Kind::Msg2, pattern(256)).unwrap(),
        good_server_done().0,
        Arc::clone(&counts),
    )
    .into_rpc();
    let opts = Options::new(Instant::now() + Duration::from_millis(80), CancelToken::new())
        .with_interrupt(InterruptHandle::unix(&a));
    let start = Instant::now();
    let result = accept_with(
        &mut a,
        rpc,
        "rexec",
        REXEC_SERVICE,
        "alice",
        &opts,
        |_, _| Ok(()),
    );
    assert!(result.is_err());
    assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    assert_eq!(counts.lock().unwrap().starts, 0);
    drop(b);

    let (mut a, b) = pair();
    a.set_read_timeout(Some(Duration::from_millis(40))).unwrap();
    let counts = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::client(
        "profile=rexec",
        Body::new(Kind::Msg1, pattern(448)).unwrap(),
        Body::new(Kind::Msg2, pattern(256)).unwrap(),
        small_done([0xAA; 16]),
        counts,
    )
    .into_rpc();
    let start = Instant::now();
    let result = dial_with(
        &mut a,
        rpc,
        "rexec",
        REXEC_SERVICE,
        "alice",
        &Options::timeout(Duration::from_secs(10)),
    );
    assert!(result.is_err());
    assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    drop(b);
}

struct ShortCancelRead {
    inner: Cursor<Vec<u8>>,
    cancel: CancelToken,
    reads: usize,
}

impl Read for ShortCancelRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(1);
        let n = self.inner.read(&mut buf[..n])?;
        self.reads += 1;
        if self.reads == 1 {
            self.cancel.cancel();
        }
        Ok(n)
    }
}

impl Write for ShortCancelRead {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct ShortCancelWrite {
    output: Vec<u8>,
    cancel: CancelToken,
}

impl Read for ShortCancelWrite {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        Ok(0)
    }
}

impl Write for ShortCancelWrite {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.output.push(buf[0]);
        self.cancel.cancel();
        Ok(1)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn cancellation_between_short_reads_and_writes_prevents_publish() {
    let msg1 = Body::new(Kind::Msg1, pattern(448)).unwrap();
    let cancel = CancelToken::new();
    let mut stream = ShortCancelRead {
        inner: Cursor::new(raw_client_bytes(REXEC_SERVICE, "alice", &msg1)),
        cancel: cancel.clone(),
        reads: 0,
    };
    let counts = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::server(
        "profile=rexec",
        Body::new(Kind::Msg1, pattern(448)).unwrap(),
        Body::new(Kind::Msg2, pattern(256)).unwrap(),
        good_server_done().0,
        Arc::clone(&counts),
    )
    .into_rpc();
    let admit_calls = Arc::new(AtomicUsize::new(0));
    let admit = Arc::clone(&admit_calls);
    let result = accept_with(
        &mut stream,
        rpc,
        "rexec",
        REXEC_SERVICE,
        "alice",
        &Options::new(Instant::now() + TIMEOUT, cancel),
        move |_, _| {
            admit.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    );
    assert!(result.is_err());
    assert_eq!(counts.lock().unwrap().starts, 0);
    assert_eq!(admit_calls.load(Ordering::SeqCst), 0);

    let cancel = CancelToken::new();
    let mut stream = ShortCancelWrite { output: Vec::new(), cancel: cancel.clone() };
    let counts = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::client(
        "profile=rexec",
        Body::new(Kind::Msg1, pattern(448)).unwrap(),
        Body::new(Kind::Msg2, pattern(256)).unwrap(),
        small_done([0xAA; 16]),
        counts,
    )
    .into_rpc();
    let result = dial_with(
        &mut stream,
        rpc,
        "rexec",
        REXEC_SERVICE,
        "alice",
        &Options::new(Instant::now() + TIMEOUT, cancel),
    );
    assert!(result.is_err());
    assert_eq!(stream.output.len(), 1);
}

struct Tracked(Arc<AtomicBool>);

impl Drop for Tracked {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

struct FailWrite {
    input: Cursor<Vec<u8>>,
    written: usize,
    limit: usize,
}

impl Read for FailWrite {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for FailWrite {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.written >= self.limit {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        let n = buf.len().min(self.limit - self.written).min(1);
        self.written += n;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn server_handoff_drops_admission_when_msg2_write_fails() {
    let msg1 = Body::new(Kind::Msg1, pattern(448)).unwrap();
    let frame = crate::tests::frame(&[0, 1, 63, u64::MAX]);
    let msg2_len = 64 + 144 + frame.len();
    let counts = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::server(
        "profile=rexec",
        Body::new(Kind::Msg1, pattern(448)).unwrap(),
        Body::new(Kind::Msg2, pattern(msg2_len)).unwrap(),
        good_server_done().0,
        counts,
    )
    .into_rpc();
    let mut stream = FailWrite {
        input: Cursor::new(raw_client_bytes(REXEC_SERVICE, "alice", &msg1)),
        written: 0,
        limit: 1,
    };
    let dropped = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&dropped);
    let result = accept_with(
        &mut stream,
        rpc,
        "rexec",
        REXEC_SERVICE,
        "alice",
        &Options::timeout(TIMEOUT),
        move |_, _| Ok(Tracked(flag)),
    );
    assert!(result.is_err());
    assert!(dropped.load(Ordering::Acquire));
    assert_eq!(stream.written, 1);
}

#[test]
fn guard_and_watch_and_close_handle_cover_sealed_controls() {
    let (a, b) = pair();
    assert!(interrupt_stream(&a));
    let mut b = b;
    let mut buf = [0u8; 1];
    assert!(matches!(b.read(&mut buf), Ok(0) | Err(_)));
    let _ = a;
    let admitted = Arc::new(AtomicBool::new(true));
    let closed = Arc::new(AtomicBool::new(false));
    let a = Arc::clone(&admitted);
    let c = Arc::clone(&closed);
    let (guard, watch) = guard_and_watch(
        move || if a.load(Ordering::Acquire) { Ok(()) } else { Err("revoked".into()) },
        Duration::from_millis(10),
        move || c.store(true, Ordering::Release),
    );
    assert!(guard().is_ok());
    admitted.store(false, Ordering::Release);
    assert!(guard().is_err());
    let deadline = Instant::now() + Duration::from_secs(2);
    while !closed.load(Ordering::Acquire) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(closed.load(Ordering::Acquire));
    drop(watch);

    let cancel = CancelToken::new();
    let fired = Arc::new(AtomicBool::new(false));
    let f = Arc::clone(&fired);
    let handle = CloseHandle::new(
        cancel.clone(),
        Some(InterruptHandle::new(move || f.store(true, Ordering::Release))),
    );
    assert!(!handle.is_closed());
    handle.close();
    assert!(handle.is_closed());
    assert!(cancel.is_cancelled());
    assert!(fired.load(Ordering::Acquire));
}
