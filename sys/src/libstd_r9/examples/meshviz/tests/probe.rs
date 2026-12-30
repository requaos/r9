#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crypto::lane::{Direction, MeshLane};
use crypto::mac::Blake3;
use meshviz::collector::{
    CancelReason, Collector, CollectorOutcome, PeerTarget, ProbeRequest, ProbeSubmitError,
    ProbeTransport, TelemetryBudget, TransportOutcome, WireBytes,
};
use crypto::identity::Uid;
use meshviz::probe::{
    AuthTier, BridgeError, CallbackCloser, CompoundProbeResult, FnProbeFactory, InferenceScope,
    LiveProbeTransport, MAX_LIVE_OPS, ProbeCloser, ProbeConnection, ProbeConnectionFactory,
    ProbeError, ProbeJob, ProbeWireCounters, SealedPrincipalClaims, SealedProbeClient,
    SealedProbeConnection, SealedSessionIdentity, SealedTransportBridge, connect_sealed,
    relative_deadline_ns,
};
use meshviz::wire::{
    EdgeFlags, MeshEdgeStatWire, OwnerKind, RecordFormat, SnapshotToken,
};
use r9_9p::tlv::{Exts, QidVolatility};
use r9_9p::{FID_CURRENT, Msg, NOTAG, Qid, VolatilityClass, read_message, write_message};
use r9_rbac::PermMask;
use r9term_proto::mux::{FrameFlags, SealedAeadMux};

const SECRET: [u8; 32] = [0x44; 32];
const H0: [u8; 32] = [0x55; 32];
const MSIZE: u32 = 8192;

#[derive(Clone, Debug, Eq, PartialEq)]
struct ServerCapture {
    attach_request_len: usize,
    attach_response_len: usize,
    attach_aname: Vec<u8>,
    request_packet_len: usize,
    response_packet_len: usize,
    soft_mount: bool,
    obinary: bool,
    deadline_ns: Option<u64>,
    op_types: Vec<u8>,
    path: Vec<Vec<u8>>,
    offset: i64,
    count: u32,
    client_seen_fid_current: bool,
}

fn serve_sealed(
    mut stream: UnixStream,
    mode: &'static str,
) -> (ServerCapture, Vec<u8>, Vec<u8>) {
    let mut mux = SealedAeadMux::bootstrap(
        &SECRET,
        &H0,
        Direction::ServerToClient,
        Direction::ClientToServer,
        MSIZE,
        false,
    );
    let mut capture = ServerCapture {
        attach_request_len: 0,
        attach_response_len: 0,
        attach_aname: Vec::new(),
        request_packet_len: 0,
        response_packet_len: 0,
        soft_mount: false,
        obinary: false,
        deadline_ns: None,
        op_types: Vec::new(),
        path: Vec::new(),
        offset: 0,
        count: 0,
        client_seen_fid_current: false,
    };
    let mut response_bytes = Vec::new();
    loop {
        let mut prefix = [0u8; 4];
        if stream.read_exact(&mut prefix).is_err() {
            break;
        }
        let size = u32::from_le_bytes(prefix) as usize;
        let mut packet = vec![0u8; size];
        packet[..4].copy_from_slice(&prefix);
        stream.read_exact(&mut packet[4..]).unwrap();
        let lane = match packet[4] {
            130 => MeshLane::Metadata,
            _ => MeshLane::Control,
        };
        let frame = mux.open(lane, &mut packet).unwrap();
        let typ = frame.header.typ;
        let tag = frame.header.tag;
        let body = frame.body.to_vec();
        let exts_deadline = frame.extensions.deadline;
        let exts_obinary = frame.extensions.obinary;
        let soft = frame.header.flags & FrameFlags::SOFT_MOUNT != 0;
        drop(frame);
        if typ == 104 {
            capture.attach_request_len = size;
            let Msg::Tattach { aname, .. } = Msg::decode_body(typ, tag, &body).unwrap() else {
                panic!("malformed Tattach");
            };
            capture.attach_aname = aname;
            let reply = Msg::Rattach { tag, qid: Qid::new(Qid::QTDIR, 0, 1) };
            let reply_body = reply.encode_body_vec().unwrap();
            let mut out = vec![0u8; MSIZE as usize];
            let n = mux
                .seal(MeshLane::Control, 105, tag, [0u8; 8], 0, &[], &reply_body, &mut out)
                .unwrap();
            stream.write_all(&out[..n]).unwrap();
            stream.flush().unwrap();
            capture.attach_response_len = n;
            continue;
        }
        if typ != 130 {
            panic!("expected Tcompound, got {typ}");
        }
        capture.request_packet_len = size;
        capture.soft_mount = soft;
        capture.obinary = exts_obinary;
        capture.deadline_ns = exts_deadline;
        let request = Msg::decode_body(130, tag, &body).expect("Tcompound body");
        let Msg::Tcompound { num_ops, op_stream, .. } = request else {
            panic!("Tcompound decode");
        };
        assert_eq!(num_ops, 4);
        let mut ops = Vec::new();
        let mut rest = op_stream.as_slice();
        while !rest.is_empty() {
            let (message, took) = Msg::decode(rest).expect("inner op");
            ops.push(message);
            rest = &rest[took..];
        }
        capture.op_types = ops.iter().map(|op| op.kind().number()).collect();
        let Msg::Twalk { fid, newfid, wname, tag: walk_tag } = &ops[0] else {
            panic!("Twalk");
        };
        assert_eq!(*fid, 1);
        assert_eq!(*newfid, FID_CURRENT);
        capture.path = wname.clone();
        capture.client_seen_fid_current = true;
        let Msg::Topen { fid, tag: open_tag, .. } = &ops[1] else {
            panic!("Topen");
        };
        assert_eq!(*fid, FID_CURRENT);
        let Msg::Tread { fid, offset, count, tag: read_tag } = &ops[2] else {
            panic!("Tread");
        };
        assert_eq!(*fid, FID_CURRENT);
        capture.offset = *offset;
        capture.count = *count;
        let Msg::Tclunk { fid, tag: clunk_tag } = &ops[3] else {
            panic!("Tclunk");
        };
        assert_eq!(*fid, FID_CURRENT);

        let data = match mode {
            "deny" => {
                let reply = Msg::Rerror { tag, ename: b"permission denied".to_vec() };
                let reply_body = reply.encode_body_vec().unwrap();
                let mut out = vec![0u8; MSIZE as usize];
                let n = mux.seal(MeshLane::Control, 107, tag, [0u8; 8], 0, &[], &reply_body, &mut out).unwrap();
                stream.write_all(&out[..n]).unwrap();
                stream.flush().unwrap();
                capture.response_packet_len = n;
                break;
            }
            "rbac-deny" => {
                let reply = Msg::Rcompound {
                    tag,
                    num_completed: 0,
                    status: 5,
                    result_stream: Vec::new(),
                };
                let reply_body = reply.encode_body_vec().unwrap();
                let mut out = vec![0u8; MSIZE as usize];
                let n = mux
                    .seal(MeshLane::Metadata, 131, tag, [0u8; 8], 0, &[], &reply_body, &mut out)
                    .unwrap();
                stream.write_all(&out[..n]).unwrap();
                stream.flush().unwrap();
                capture.response_packet_len = n;
                break;
            }
            "short" => {
                let reply = Msg::Rcompound {
                    tag,
                    num_completed: 2,
                    status: 5,
                    result_stream: Vec::new(),
                };
                let reply_body = reply.encode_body_vec().unwrap();
                let mut out = vec![0u8; MSIZE as usize];
                let n = mux
                    .seal(MeshLane::Metadata, 131, tag, [0u8; 8], 0, &[], &reply_body, &mut out)
                    .unwrap();
                stream.write_all(&out[..n]).unwrap();
                stream.flush().unwrap();
                capture.response_packet_len = n;
                break;
            }
            "r9ms" => {
                if *offset == 0 {
                    row(1)
                } else {
                    Vec::new()
                }
            }
            _ => {
                if exts_obinary {
                    (0..(*count).max(1) as usize)
                        .map(|index| (index % 251) as u8)
                        .collect::<Vec<u8>>()
                } else {
                    b"version 1\nwindow_ms 16\n".to_vec()
                }
            }
        };
        let mut result_stream = Vec::new();
        let mut push = |msg: Msg| {
            result_stream.extend_from_slice(&msg.to_vec().expect("inner reply encodes"));
        };
        push(Msg::Rwalk {
            tag: *walk_tag,
            wqid: wname.iter().map(|_| Qid::new(Qid::QTFILE, 0, 5)).collect(),
        });
        push(Msg::Ropen { tag: *open_tag, qid: Qid::new(Qid::QTFILE, 0, 5), iounit: MSIZE });
        push(Msg::Rread { tag: *read_tag, data: data.clone() });
        push(Msg::Rclunk { tag: *clunk_tag });
        let reply = Msg::Rcompound {
            tag,
            num_completed: 4,
            status: 0,
            result_stream,
        };
        let reply_body = reply.encode_body_vec().unwrap();
        let reply_exts = Exts {
            qid_volatility: Some(QidVolatility {
                class: VolatilityClass::Volatile.as_byte(),
                lease_gen: 0,
                granted_mode: 0,
            }),
            ..Exts::default()
        };
        let mut tlv = Vec::new();
        r9_9p::tlv::encode(&reply_exts, &mut tlv);
        let mut out = vec![0u8; MSIZE as usize];
        let n = mux
            .seal(MeshLane::Metadata, 131, tag, [0u8; 8], reply_exts.mask(), &tlv, &reply_body, &mut out)
            .unwrap();
        stream.write_all(&out[..n]).unwrap();
        stream.flush().unwrap();
        capture.response_packet_len = n;
        response_bytes = reply_body.clone();
        break;
    }
    (capture, response_bytes, Vec::new())
}

fn sealed_pair(
    mode: &'static str,
) -> (SealedProbeClient<UnixStream>, thread::JoinHandle<(ServerCapture, Vec<u8>, Vec<u8>)>) {
    let (client, server) = UnixStream::pair().expect("socketpair");
    let server_thread = thread::spawn(move || serve_sealed(server, mode));
    let client = SealedProbeClient::from_secrets(client, &SECRET, &H0, MSIZE).expect("probe client");
    (client, server_thread)
}

#[test]
fn sealed_compound_probe_carries_soft_deadline_obin_volatile_and_exact_wire_bytes() {
    let (mut client, server) = sealed_pair("ok");
    let deadline_ns = relative_deadline_ns_for_test(1500);
    let result = client
        .probe_read("/net/mesh/stats", 104, 960, deadline_ns)
        .expect("sealed probe succeeds");
    assert_eq!(result.completed, 4);
    assert_eq!(result.status, 0);
    assert_eq!(result.data.len(), 960);
    assert_eq!(result.data[0], 0);
    let volatility = result.volatility.expect("volatile reply");
    assert_eq!(volatility.class, 0x80);
    assert_eq!(volatility.granted_mode, 0);
    assert!(result.request_wire_bytes > 0);
    assert!(result.response_wire_bytes > 0);
    drop(client);
    let (capture, _, _) = server.join().expect("server thread");
    assert!(capture.soft_mount, "SOFT_MOUNT header flag");
    assert!(capture.obinary, "outer EXT_OBINARY");
    assert_eq!(capture.deadline_ns, Some(deadline_ns));
    assert_eq!(capture.op_types, vec![110, 112, 116, 120]);
    assert_eq!(
        capture.path,
        vec![b"net".to_vec(), b"mesh".to_vec(), b"stats".to_vec()]
    );
    assert_eq!(capture.offset, 104);
    assert_eq!(capture.count, 960);
    assert!(capture.client_seen_fid_current);
    assert!(capture.attach_aname.is_empty(), "certified export requires empty Tattach aname");
    assert_eq!(result.request_wire_bytes as usize, capture.request_packet_len);
    assert_eq!(result.response_wire_bytes as usize, capture.response_packet_len);
}

fn relative_deadline_ns_for_test(ms: u64) -> u64 {
    relative_deadline_ns(ms).expect("deadline")
}

#[test]
fn sealed_ascii_control_and_denied_or_short_compound_fail_closed() {
    let (mut client, server) = sealed_pair("ok");
    let ascii = client
        .compound_read_ascii("/net/mesh/stats", 0, 64, None)
        .expect("ASCII control compound");
    assert!(ascii.data.starts_with(b"version 1"));
    assert_eq_deadline_zero();
    drop(client);
    let (capture, _, _) = server.join().unwrap();
    assert!(!capture.obinary, "ASCII control leaves EXT_OBINARY off");
    assert!(!capture.soft_mount, "ASCII control is not a soft probe");
    assert_eq!(capture.deadline_ns, None);

    let (mut denied, server) = sealed_pair("deny");
    assert_eq!(
        denied.probe_read("/net/mesh/stats", 0, 104, 1_000_000).err(),
        Some(ProbeError::PermissionDenied)
    );
    drop(denied);
    let (capture, _, _) = server.join().unwrap();
    assert!(capture.obinary);
    assert_eq!(relative_deadline_ns(0), Err(ProbeError::DeadlineExpired));
    assert_eq!(relative_deadline_ns(u64::MAX), Err(ProbeError::DeadlineExpired));

    let (mut short, server) = sealed_pair("short");
    assert!(matches!(
        short.probe_read("/net/mesh/stats", 0, 104, 1_000_000),
        Err(ProbeError::Refused(_))
    ));
    drop(short);
    let _ = server.join().unwrap();

    // The export compound folds RBAC denial into status EIO with zero
    // completed operations; that maps to the cacheable denied class.
    let (mut denied_compound, server) = sealed_pair("rbac-deny");
    assert_eq!(
        denied_compound
            .probe_read("/net/mesh/stats", 0, 104, 1_000_000)
            .err(),
        Some(ProbeError::PermissionDenied)
    );
    drop(denied_compound);
    let _ = server.join().unwrap();
}

fn assert_eq_deadline_zero() {
    assert_eq!(relative_deadline_ns(0), Err(ProbeError::DeadlineExpired));
    assert_eq!(relative_deadline_ns(1), Ok(1_000_000));
}

fn row(conv: u32) -> Vec<u8> {
    let row = MeshEdgeStatWire {
        conv_id: conv,
        peer_node_id: [0x22; 16],
        owner: OwnerKind::DomainMemberUid { uid: Uid::new(1000).unwrap() },
        active_lanes: 0x07,
        state_flags: EdgeFlags::RBAC_SHAPING,
        window_ms: 960,
        hop_count_est: 1,
        feedback_scale_q8: 255,
        rx_bps: 1000,
        tx_bps: 1000,
        total_rx_bytes: 100,
        total_tx_bytes: 100,
        srtt_us: 400,
        rttvar_us: 20,
        min_rtt_us: 390,
        inflight_bytes: 0,
        drop_count: 0,
        policy_seq: 1,
    };
    meshviz::wire::encode_r9ms(&row).unwrap()
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum MockMode {
    Success,
    Pending,
    Denied,
}

struct MockState {
    mode: MockMode,
    started: bool,
    closed: bool,
    emissions: u64,
}

struct MockConnection {
    state: Arc<(Mutex<MockState>, Condvar)>,
    wire: Arc<ProbeWireCounters>,
    closer: Arc<dyn ProbeCloser>,
}

impl ProbeConnection for MockConnection {
    fn execute(&mut self, job: &ProbeJob) -> Result<CompoundProbeResult, ProbeError> {
        let (lock, condvar) = &*self.state;
        let mut state = lock.lock().unwrap();
        state.started = true;
        condvar.notify_all();
        match state.mode {
            MockMode::Success => {
                let (data, tx, rx) = if job.offset == 0 {
                    (row(1), 100, 200)
                } else {
                    (Vec::new(), 50, 20)
                };
                self.wire.record_tx_bytes(tx);
                self.wire.record_rx_bytes(rx);
                state.emissions += 1;
                Ok(CompoundProbeResult {
                    data,
                    completed: 4,
                    status: 0,
                    volatility: Some(QidVolatility {
                        class: VolatilityClass::Volatile.as_byte(),
                        lease_gen: 0,
                        granted_mode: 0,
                    }),
                    request_wire_bytes: tx as u64,
                    response_wire_bytes: rx as u64,
                })
            }
            MockMode::Pending => {
                self.wire.record_tx_bytes(100);
                state.emissions += 1;
                while !state.closed {
                    state = condvar.wait(state).unwrap();
                }
                Err(ProbeError::Closed)
            }
            MockMode::Denied => {
                self.wire.record_tx_bytes(100);
                self.wire.record_rx_bytes(20);
                state.emissions += 1;
                Err(ProbeError::PermissionDenied)
            }
        }
    }

    fn closer(&self) -> Arc<dyn ProbeCloser> {
        Arc::clone(&self.closer)
    }

    fn wire_counters(&self) -> Arc<ProbeWireCounters> {
        Arc::clone(&self.wire)
    }
}

struct MockFactory {
    state: Arc<(Mutex<MockState>, Condvar)>,
}

impl ProbeConnectionFactory for MockFactory {
    fn connect(
        &mut self,
        _target: &PeerTarget,
        _now_ms: u64,
    ) -> Result<Box<dyn ProbeConnection>, ProbeError> {
        let state = Arc::clone(&self.state);
        let closer_state = Arc::clone(&self.state);
        let closer = Arc::new(CallbackCloser::new(
            move || {
                let (lock, condvar) = &*closer_state;
                if let Ok(mut state) = lock.lock() {
                    state.closed = true;
                    condvar.notify_all();
                }
            },
            42,
        ));
        Ok(Box::new(MockConnection {
            state,
            wire: Arc::new(ProbeWireCounters::new()),
            closer,
        }))
    }
}

fn mock_factory(mode: MockMode) -> (Arc<(Mutex<MockState>, Condvar)>, Box<MockFactory>) {
    let state = Arc::new((
        Mutex::new(MockState { mode, started: false, closed: false, emissions: 0 }),
        Condvar::new(),
    ));
    (Arc::clone(&state), Box::new(MockFactory { state }))
}

fn peer_target(conv: u32) -> PeerTarget {
    PeerTarget::new(
        7,
        conv,
        (7, 8),
        format!("/net/mesh/{conv}/stats"),
        "tcp!node7!564",
    )
    .with_identity(1, 1000, 1)
}

#[test]
fn live_transport_reconciles_actual_bytes_and_parses_r9ms_for_collector() {
    let (_state, factory) = mock_factory(MockMode::Success);
    let mut transport = LiveProbeTransport::new(factory);
    let mut collector = Collector::with_budget(TelemetryBudget::with_active_rate(100_000_000));
    let target = peer_target(1);
    collector.add_peer(target, 0).expect("add peer");
    collector.step(&mut transport, 0);
    assert_eq!(collector.stats.probes_submitted, 1);
    assert_eq!(transport.active_ops(), 1);
    for _ in 0..1000 {
        collector.step(&mut transport, 1);
        if collector.stats.snapshots_completed > 0 {
            break;
        }
        thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(collector.stats.snapshots_completed, 1);
    assert_eq!(collector.samples_len(), 1);
    assert_eq!(collector.stats.actual_wire_bytes, 370, "page + EOF probe actual wire bytes");
    assert_eq!(collector.budget().reserved_outstanding_bytes(), 0);
}

#[test]
fn live_transport_denial_is_cached_and_cancellation_closes_without_later_emissions() {
    let (_state, factory) = mock_factory(MockMode::Denied);
    let mut transport = LiveProbeTransport::new(factory);
    let mut collector = Collector::with_budget(TelemetryBudget::with_active_rate(100_000_000));
    let target = peer_target(2);
    let key = target.key();
    collector.add_peer(target, 0).expect("add peer");
    collector.step(&mut transport, 0);
    for _ in 0..1000 {
        collector.step(&mut transport, 1);
        if collector.stats.denied_responses > 0 {
            break;
        }
        thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(collector.stats.denied_responses, 1);
    assert!(collector.is_denied(&key));
    let submitted = collector.stats.probes_submitted;
    collector.step(&mut transport, 1000);
    assert_eq!(collector.stats.probes_submitted, submitted, "denied cache suppresses");

    let (state, factory) = mock_factory(MockMode::Pending);
    let mut transport = LiveProbeTransport::new(factory);
    let mut collector = Collector::with_budget(TelemetryBudget::with_active_rate(100_000_000));
    let target = peer_target(3);
    let key = target.key();
    collector.add_peer(target, 0).expect("add peer");
    collector.step(&mut transport, 0);
    {
        let (lock, condvar) = &*state;
        let mut guard = lock.lock().unwrap();
        while !guard.started {
            guard = condvar.wait(guard).unwrap();
        }
    }
    assert_eq!(transport.active_ops(), 1);
    collector.set_quiesced(&mut transport, 10, true);
    assert_eq!(transport.active_ops(), 0);
    assert_eq!(collector.stats.cancellations, 1);
    let log = collector.cancellation_log().back().expect("cancel log").clone();
    assert_eq!(log.reason, CancelReason::Quiesce);
    assert!(log.acknowledged_at_ms <= 10 + 250);
    assert_eq!(log.pre_ack_wire_bytes, 100);
    assert_eq!(log.teardown_close_bytes, 42);
    assert_eq!(log.emissions_after_ack, 0);
    let emissions_at_ack = {
        let (lock, _) = &*state;
        lock.lock().unwrap().emissions
    };
    collector.step(&mut transport, 1000);
    collector.step(&mut transport, 5000);
    let emissions_later = {
        let (lock, _) = &*state;
        lock.lock().unwrap().emissions
    };
    assert_eq!(emissions_later, emissions_at_ack, "no emissions after cancellation ack");
    assert!(!collector.in_flight(&key));
    assert!(matches!(
        collector.pop_completion().map(|m| m.result),
        Some(CollectorOutcome::Cancelled(CancelReason::Quiesce))
    ));
}

#[test]
fn live_transport_poll_and_submit_fail_closed_on_bad_deadline() {
    let (_state, factory) = mock_factory(MockMode::Success);
    let mut transport = LiveProbeTransport::new(factory);
    let target = peer_target(4);
    let request = ProbeRequest {
        target,
        generation: 1,
        offset: 0,
        count: 104,
        format: RecordFormat::R9ms,
        deadline_ms: 0,
    };
    assert_eq!(transport.submit(request, 5), Err(ProbeSubmitError::Rejected));
    assert_eq!(transport.poll(999, 5), TransportOutcome::Failed {
        op_id: 999,
        wire: WireBytes::default(),
    });
    let ack = transport.cancel(999, 5);
    assert_eq!(ack.pre_ack_wire_bytes, 0);
}

fn shutdown_closer(stream: &UnixStream, close_bytes: u64) -> Arc<dyn ProbeCloser> {
    let handle = stream.try_clone().expect("clone socket");
    Arc::new(CallbackCloser::new(
        move || {
            let _ = handle.shutdown(std::net::Shutdown::Both);
        },
        close_bytes,
    ))
}

#[test]
fn live_transport_probes_sealed_socket_and_reconciles_actual_wire_bytes() {
    let handles: Arc<Mutex<Vec<thread::JoinHandle<(ServerCapture, Vec<u8>, Vec<u8>)>>>> =
        Arc::new(Mutex::new(Vec::new()));
    let handles_for_factory = Arc::clone(&handles);
    let factory = FnProbeFactory(move |_target: &PeerTarget, _now_ms: u64| {
        let (client, server) = UnixStream::pair().map_err(|error| ProbeError::Io(error.to_string()))?;
        let server_thread = thread::spawn(move || serve_sealed(server, "r9ms"));
        handles_for_factory.lock().unwrap().push(server_thread);
        let closer = shutdown_closer(&client, 0);
        let connection = SealedProbeConnection::from_secrets(
            client,
            &SECRET,
            &H0,
            MSIZE,
            closer,
        )?;
        Ok(Box::new(connection) as Box<dyn ProbeConnection>)
    });
    let mut transport = LiveProbeTransport::new(Box::new(factory));
    let mut collector = Collector::with_budget(TelemetryBudget::with_active_rate(100_000_000));
    let target = peer_target(1);
    collector.add_peer(target, 0).expect("add peer");
    let mut now_ms = 0u64;
    for _ in 0..2000 {
        collector.step(&mut transport, now_ms);
        if collector.stats.snapshots_completed > 0 {
            break;
        }
        now_ms += 1;
        thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(collector.stats.snapshots_completed, 1);
    assert_eq!(collector.stats.pages_read, 1);
    assert_eq!(collector.samples_len(), 1);
    assert_eq!(collector.budget().reserved_outstanding_bytes(), 0);
    drop(transport);

    let joined: Vec<_> = handles
        .lock()
        .unwrap()
        .drain(..)
        .map(|handle| handle.join().expect("server thread"))
        .collect();
    assert_eq!(joined.len(), 2, "record page then empty EOF page");
    let mut expected_bytes = 0u64;
    for (capture, _, _) in &joined {
        assert!(capture.soft_mount);
        assert!(capture.obinary);
        assert_eq!(capture.op_types, vec![110, 112, 116, 120]);
        expected_bytes += (capture.attach_request_len
            + capture.attach_response_len
            + capture.request_packet_len
            + capture.response_packet_len) as u64;
    }
    assert_eq!(collector.stats.actual_wire_bytes, expected_bytes);
}

#[test]
fn live_transport_cancellation_closes_blocked_sealed_probe_within_250ms() {
    let (started_tx, started_rx) = mpsc::channel::<(usize, usize, usize)>();
    let extra_bytes = Arc::new(Mutex::new(0usize));
    let extra_for_server = Arc::clone(&extra_bytes);
    let factory = FnProbeFactory(move |_target: &PeerTarget, _now_ms: u64| {
        let (client, mut server) =
            UnixStream::pair().map_err(|error| ProbeError::Io(error.to_string()))?;
        let started_tx = started_tx.clone();
        let extra_for_server = Arc::clone(&extra_for_server);
        thread::spawn(move || {
            let mut mux = SealedAeadMux::bootstrap(
                &SECRET,
                &H0,
                Direction::ServerToClient,
                Direction::ClientToServer,
                MSIZE,
                false,
            );
            let read_packet = |stream: &mut UnixStream| -> Option<(usize, u8)> {
                let mut prefix = [0u8; 4];
                stream.read_exact(&mut prefix).ok()?;
                let size = u32::from_le_bytes(prefix) as usize;
                let mut packet = vec![0u8; size];
                packet[..4].copy_from_slice(&prefix);
                stream.read_exact(&mut packet[4..]).ok()?;
                let typ = packet[4];
                Some((size, typ))
            };
            let (attach_len, attach_typ) = read_packet(&mut server).expect("attach");
            assert_eq!(attach_typ, 104);
            let attach_frame = {
                let reply = Msg::Rattach { tag: 1, qid: Qid::new(Qid::QTDIR, 0, 1) };
                let body = reply.encode_body_vec().unwrap();
                let mut out = vec![0u8; MSIZE as usize];
                let n = mux
                    .seal(MeshLane::Control, 105, 1, [0u8; 8], 0, &[], &body, &mut out)
                    .unwrap();
                server.write_all(&out[..n]).unwrap();
                server.flush().unwrap();
                n
            };
            let (compound_len, compound_typ) = read_packet(&mut server).expect("compound");
            assert_eq!(compound_typ, 130);
            started_tx
                .send((attach_len, attach_frame, compound_len))
                .unwrap();
            server
                .set_read_timeout(Some(std::time::Duration::from_millis(20)))
                .unwrap();
            let mut extra = 0usize;
            loop {
                let mut buf = [0u8; 64];
                match server.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => extra += n,
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => break,
                }
            }
            *extra_for_server.lock().unwrap() += extra;
        });
        let closer = shutdown_closer(&client, 55);
        let connection = SealedProbeConnection::from_secrets(
            client,
            &SECRET,
            &H0,
            MSIZE,
            closer,
        )?;
        Ok(Box::new(connection) as Box<dyn ProbeConnection>)
    });
    let mut transport = LiveProbeTransport::new(Box::new(factory));
    let mut collector = Collector::with_budget(TelemetryBudget::with_active_rate(100_000_000));
    let target = peer_target(2);
    collector.add_peer(target, 0).expect("add peer");
    collector.step(&mut transport, 0);
    let (attach_tx, attach_rx, compound_tx) = started_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("server saw compound");
    assert_eq!(transport.active_ops(), 1);
    collector.set_quiesced(&mut transport, 10, true);
    assert_eq!(transport.active_ops(), 0);
    assert_eq!(collector.stats.cancellations, 1);
    let log = collector.cancellation_log().back().expect("cancel log").clone();
    assert!(log.acknowledged_at_ms <= 10 + 250);
    assert_eq!(
        log.pre_ack_wire_bytes,
        (attach_tx + attach_rx + compound_tx) as u64
    );
    assert_eq!(log.teardown_close_bytes, 55);
    assert_eq!(log.emissions_after_ack, 0);
    transport.cancel(log.op_id, 20);
    collector.step(&mut transport, 1000);
    thread::sleep(std::time::Duration::from_millis(80));
    assert_eq!(*extra_bytes.lock().unwrap(), 0, "no wire bytes after ack");
}

#[test]
fn live_transport_bounds_active_ops() {
    let (_state, factory) = mock_factory(MockMode::Pending);
    let mut pending = LiveProbeTransport::new(factory);
    let target = peer_target(5);
    for _ in 0..MAX_LIVE_OPS {
        let request = ProbeRequest {
            target: target.clone(),
            generation: 1,
            offset: 0,
            count: 152,
            format: RecordFormat::R9ms,
            deadline_ms: 10_000,
        };
        pending.submit(request, 0).expect("within bound");
    }
    let request = ProbeRequest {
        target,
        generation: 1,
        offset: 0,
        count: 152,
        format: RecordFormat::R9ms,
        deadline_ms: 10_000,
    };
    assert_eq!(pending.submit(request, 0), Err(ProbeSubmitError::Rejected));
    assert_eq!(pending.active_ops(), MAX_LIVE_OPS);
}

#[test]
fn inference_bridge_fixture_and_full_u64_identity_conformance() {
    let fixture = include_str!(
        "../../../../../../docs/mesh-telemetry/fixtures/inference-bridge-v1.json"
    );
    assert!(fixture.contains("\"capability_fields\""));
    for field in [
        "provider_slot",
        "principal_uid",
        "mapped_uid",
        "auth_tier",
        "policy_seq",
        "scope_id",
        "perm_mask",
    ] {
        assert!(fixture.contains(&format!("\"{field}\"")), "fixture names {field}");
    }
    assert!(fixture.contains("anonymous_denied_model_control"));
    assert!(fixture.contains("member_owns_session"));
    assert!(fixture.contains("federated_identity_preserved"));
    assert!(fixture.contains("system_pool_no_implicit_permission"));
    assert!(fixture.contains("missing_bridge_fails_closed"));
    assert!(fixture.contains("uname_spoof_rejected"));

    let uid = |value: u64| Uid::new(value).unwrap();
    let bridge = SealedTransportBridge::new([0x77; 32]);
    let perms = PermMask::READ.union(PermMask::STREAM);
    let anon = bridge
        .issue_from_sealed_session(
            Some(&SealedSessionIdentity::anonymous([1; 16])),
            1,
            InferenceScope::RemoteLlm,
            1,
            perms,
        )
        .expect("anonymous capability");
    assert!(anon.is_anonymous());
    assert_eq!(anon.principal_uid(), None);
    assert_eq!(anon.auth_tier(), 0);
    assert!(!(anon.perm_mask().contains(PermMask::DELEGATE) && !anon.is_anonymous()));

    let member = bridge
        .issue_from_sealed_session(
            Some(&SealedSessionIdentity::domain_member(uid(1000), uid(1000), [2; 16], [9; 32])),
            4_294_967_297,
            InferenceScope::RemoteLlm,
            7,
            perms,
        )
        .expect("member capability");
    assert_eq!(member.provider_slot(), 0);
    assert_eq!(member.principal_uid(), Some(uid(1000)));
    assert_eq!(member.mapped_uid(), Some(uid(1000)));
    assert_eq!(member.auth_tier(), 2);
    assert_eq!(member.policy_seq(), 4_294_967_297);
    assert!(!(member.perm_mask().contains(PermMask::DELEGATE) && !member.is_anonymous()));
    bridge.verify(&member).expect("issued capability verifies");
    let bytes = member.to_bytes();
    let decoded = bridge.decode(&bytes).expect("wire capability decodes");
    assert_eq!(decoded, member);
    let mut tampered = bytes;
    tampered[47] ^= 1;
    assert_eq!(bridge.decode(&tampered), Err(BridgeError::InvalidCapability));

    let federated_uid = uid(2_147_549_184);
    let federated = bridge
        .issue_from_sealed_session(
            Some(&SealedSessionIdentity::federated(
                3,
                federated_uid,
                federated_uid,
                [3; 16],
                [7; 32],
            )),
            4_294_967_296,
            InferenceScope::ExportedGpu,
            4,
            perms.union(PermMask::EXEC),
        )
        .expect("federated capability");
    assert_eq!(federated.provider_slot(), 3);
    assert_eq!(federated.principal_uid(), Some(federated_uid));
    assert_eq!(federated.auth_tier(), 1);
    assert_eq!(federated.policy_seq(), 4_294_967_296);

    let system = bridge
        .issue_from_sealed_session(
            Some(&SealedSessionIdentity::system_pool([4; 16])),
            1,
            InferenceScope::RemoteLlm,
            1,
            PermMask::WALK,
        )
        .expect("system works only with explicit permissions");
    assert_eq!(system.auth_tier(), 0xFF);
    assert_eq!(system.provider_slot(), 0);
    assert_eq!(system.principal_uid(), None);
    assert!(!(system.perm_mask().contains(PermMask::DELEGATE) && !system.is_anonymous()));
    assert_eq!(
        bridge.issue_from_sealed_session(
            Some(&SealedSessionIdentity::system_pool([4; 16])),
            1,
            InferenceScope::RemoteLlm,
            1,
            PermMask::READ.union(PermMask::DELEGATE),
        )
        .is_ok(),
        true,
        "explicit DELEGATE capability can be issued; presence alone is not implicit"
    );

    // Missing bridge fails closed; mismatched identity claims fail validation.
    assert_eq!(
        bridge.issue_from_sealed_session(None, 1, InferenceScope::RemoteLlm, 1, perms),
        Err(BridgeError::MissingCapability)
    );
    let spoof = SealedPrincipalClaims {
        provider_slot: 0,
        auth_tier: AuthTier::DomainMember,
        principal_uid: Some(uid(1000)),
        mapped_uid: Some(uid(1000)),
        policy_seq: 1,
        scope_id: 1,
        perm_mask: perms.0,
        scope: InferenceScope::RemoteLlm,
    };
    assert_eq!(bridge.issue(spoof).is_ok(), true);
    let invalid = SealedPrincipalClaims {
        provider_slot: 0,
        auth_tier: AuthTier::Anonymous,
        principal_uid: Some(uid(1000)),
        mapped_uid: None,
        policy_seq: 1,
        scope_id: 1,
        perm_mask: perms.0,
        scope: InferenceScope::RemoteLlm,
    };
    assert_eq!(bridge.issue(invalid), Err(BridgeError::InvalidIdentity));

    // Independent keyed-BLAKE3 check pins the domain and canonical claims layout.
    let claims = member.claims();
    let mut canonical = [0u8; 32];
    canonical[0..2].copy_from_slice(&claims.provider_slot.to_le_bytes());
    canonical[2] = claims.auth_tier.as_u8();
    canonical[3] = claims.scope as u8;
    canonical[4..12].copy_from_slice(&claims.principal_uid.unwrap().get().to_le_bytes());
    canonical[12..20].copy_from_slice(&claims.mapped_uid.unwrap().get().to_le_bytes());
    canonical[20..22].copy_from_slice(&claims.scope_id.to_le_bytes());
    canonical[22..24].copy_from_slice(&claims.perm_mask.to_le_bytes());
    canonical[24..32].copy_from_slice(&claims.policy_seq.to_le_bytes());
    let mut hasher = crypto::mac::Blake3::new_keyed(&[0x77; 32]);
    hasher.update(b"r9 infer principal capability bridge\0");
    hasher.update(&canonical);
    let digest = hasher.finalize();
    assert_eq!(member.mac(), digest[..16]);
}

#[test]
fn probe_wire_counter_and_snapshot_token_fixture_api() {
    let counters = ProbeWireCounters::new();
    counters.record_tx_bytes(12);
    counters.record_rx_bytes(30);
    assert_eq!(counters.tx_bytes(), 12);
    assert_eq!(counters.rx_bytes(), 30);
    assert_eq!(counters.total_bytes(), 42);
    let token = SnapshotToken::new(4_294_967_296, 3);
    assert_eq!(token.policy_generation, 4_294_967_296);

}

#[derive(Clone, Copy)]
enum FakeRead {
    Msg1,
    ClientDone,
}

struct FakeRpc {
    next: FakeRead,
}

impl meshsession::RpcLine for FakeRpc {
    fn rpc(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
        if line.starts_with(b"start proto=noise_ik role=client profile=mesh") {
            self.next = FakeRead::Msg1;
            return Ok(b"ok".to_vec());
        }
        if line.starts_with(b"part ") {
            self.next = FakeRead::ClientDone;
            return Ok(b"ok".to_vec());
        }
        if line != b"read" {
            return Err("unexpected fake RPC".into());
        }
        let body = match self.next {
            FakeRead::Msg1 => vec![0x11; 448],
            FakeRead::ClientDone => {
                let mut done = vec![0u8; 80];
                done[..32].fill(0x44);
                done[32..64].fill(0x66);
                done[64..80].fill(0x77);
                done
            }
        };
        let mut reply = b"ok part ".to_vec();
        reply.extend_from_slice(&(body.len() as u32).to_le_bytes());
        reply.extend_from_slice(&0u32.to_le_bytes());
        reply.extend_from_slice(&body);
        Ok(reply)
    }
}

fn recv_bootstrap(stream: &mut UnixStream, transcript: &mut Blake3) -> Msg {
    let bytes = read_message(stream, MSIZE as usize).unwrap().unwrap();
    transcript.update(&bytes);
    let (message, used) = Msg::decode(&bytes).unwrap();
    assert_eq!(used, bytes.len());
    message
}

fn send_bootstrap(stream: &mut UnixStream, transcript: &mut Blake3, message: Msg) {
    let bytes = message.to_vec().unwrap();
    write_message(stream, &bytes).unwrap();
    transcript.update(&bytes);
}

#[test]
fn connect_sealed_uses_kernel_bootstrap_transcript_and_capability() {
    const AFID: u32 = 7;
    let (client, mut server) = UnixStream::pair().unwrap();
    let server_thread = thread::spawn(move || {
        let mut transcript = Blake3::new();
        let version = recv_bootstrap(&mut server, &mut transcript);
        assert!(matches!(version, Msg::Tversion { tag: NOTAG, .. }));
        send_bootstrap(
            &mut server,
            &mut transcript,
            Msg::RversionEpoch {
                tag: NOTAG,
                msize: MSIZE,
                version: b"9P2000.aead".to_vec(),
                epoch: 1,
            },
        );
        let auth = recv_bootstrap(&mut server, &mut transcript);
        assert!(matches!(
            auth,
            Msg::Tauth { tag: 1, afid: AFID, ref uname, ref aname }
                if uname == b"glenda" && aname.is_empty()
        ));
        send_bootstrap(
            &mut server,
            &mut transcript,
            Msg::Rauth { tag: 1, aqid: Qid::new(0, 0, 1) },
        );
        let stop = AtomicBool::new(false);
        meshsession::segmented::Exchange::new(
            &mut server,
            Instant::now() + Duration::from_secs(5),
            &stop,
        )
        .auth_server(AFID, MSIZE, &mut transcript, |msg1| {
            assert_eq!(msg1.len(), 448);
            Ok((
                meshsession::segmented::Body::new(
                    meshsession::segmented::Kind::Msg2,
                    vec![0x22; 240],
                )?,
                (),
            ))
        })
        .unwrap();
        let h0 = transcript.finalize();
        let mut mux = SealedAeadMux::bootstrap(
            &SECRET,
            &h0,
            Direction::ServerToClient,
            Direction::ClientToServer,
            MSIZE,
            false,
        );
        let mut prefix = [0u8; 4];
        server.read_exact(&mut prefix).unwrap();
        let size = u32::from_le_bytes(prefix) as usize;
        let mut packet = vec![0u8; size];
        packet[..4].copy_from_slice(&prefix);
        server.read_exact(&mut packet[4..]).unwrap();
        let frame = mux.open(MeshLane::Control, &mut packet).unwrap();
        assert_eq!(frame.header.typ, 104);
        assert_eq!(frame.extensions.cap_token.copied(), Some([0x66; 32]));
        let reply = Msg::Rattach { tag: frame.header.tag, qid: Qid::new(Qid::QTDIR, 0, 1) };
        let body = reply.encode_body_vec().unwrap();
        let mut out = vec![0u8; MSIZE as usize];
        let n = mux
            .seal(MeshLane::Control, 105, frame.header.tag, [0u8; 8], 0, &[], &body, &mut out)
            .unwrap();
        server.write_all(&out[..n]).unwrap();
    });
    let mut client =
        connect_sealed(client, FakeRpc { next: FakeRead::Msg1 }, "mesh", "/mnt/export", "glenda")
            .expect("canonical kernel bootstrap");
    client.attach("glenda", "").expect("capability-bearing attach");
    server_thread.join().unwrap();
}
