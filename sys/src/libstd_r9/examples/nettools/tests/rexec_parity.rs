//! Canonical `rx`/`rexexec` parity tests over real protected profiles.

mod rexec_fixture;

use std::io::{Cursor, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpusrv::admission::{Registry, Request, Service, View};
use cpusrv::admission::listener::Profile as RexecProfile;
use crypto::identity::{GROUP_LIMITS, Gid, ParsedCredential, Principal, Uid};
use ds::idset64::IdSet64;
use crypto::key::{Dh25519, X25519};
use crypto::noise_ik::node_id_from_pubkey;
use factotum::proto::noise_ik::Resident;
use meshsession::sealed::SealedStream;
use meshsession::segmented::stream::{Options, dial_with};
use meshsession::Role;
use meshsession::segmented::{
    Body, Exchange, Kind, MAX_MSG1, MAX_MSG2, MAX_SERVER_DONE,
};
use nettools::remote::exec::{self, RexecConfig, RxConfig};
use nettools::remote::listen;
use r9_identity_store::Checkpoint;
use r9_rbac::membership::writer::Policy;
use r9_rbac::quota::QuotaPolicy;
use rexec_fixture::fake_factotum::{Counts, FakeFactotum, pattern};
use rexec_fixture::fake_os::{
    ChildBehavior, FakeChildShared, FakeOs, OsTrace, OsTraceSnapshot,
};
use rexec_fixture::*;

fn session_for_guard(f: &Fixture) -> cpusrv::admission::listener::ByteSession {
    let profile = f.profile(Service::Rexec);
    let (server, client) =
        exchange(profile, f.client().unwrap(), f.server().unwrap(), "rexec", "glenda", "glenda");
    assert!(client.is_ok(), "client handshake failed: {:?}", client.err());
    server.unwrap()
}

fn close_flag() -> (Arc<AtomicBool>, cpusrv::pump::Hangup) {
    let flag = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&flag);
    let close: cpusrv::pump::Hangup = Arc::new(move || seen.store(true, Ordering::SeqCst));
    (flag, close)
}

struct TeeWriter<W: Write> {
    inner: W,
    capture: Arc<Mutex<Vec<u8>>>,
}

impl<W: Write> Write for TeeWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.capture.lock().unwrap().extend_from_slice(&buf[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

struct ProdRun {
    server: Result<i32, String>,
    client: Result<i32, String>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    trace: OsTraceSnapshot,
    children: Vec<Arc<FakeChildShared>>,
    raw_network: Vec<u8>,
}

fn run_unix_production(
    profile: RexecProfile,
    client: Resident,
    server: Resident,
    client_args: &[String],
    local_user: &str,
    mut os: FakeOs,
    stdin_data: Vec<u8>,
) -> ProdRun {
    let config = RxConfig::parse(client_args, local_user).unwrap();
    let trace = Arc::clone(&os.trace);
    let children = Arc::clone(&os.children);
    let capture = Arc::new(Mutex::new(Vec::new()));
    let server_capture = Arc::clone(&capture);
    let (server_io, client_io) = UnixStream::pair().unwrap();
    for stream in [&server_io, &client_io] {
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    }
    let server_task = std::thread::spawn(move || {
        let reader = server_io.try_clone().unwrap();
        let interrupt = meshsession::segmented::InterruptHandle::unix(&server_io);
        let writer = TeeWriter {
            inner: server_io.try_clone().unwrap(),
            capture: server_capture,
        };
        let options = Options::timeout(Duration::from_secs(5)).with_interrupt(interrupt.clone());
        with_agent(server, 91, |ctx| {
            let rpc = rpc_for(ctx, "glenda");
            exec::rexec_serve_profile_with_shutdown(
                &profile,
                reader,
                writer,
                rpc,
                &options,
                Some(interrupt.clone()),
                &mut os,
            )
        })
    });
    let stdin_boxed: Box<dyn Read + Send> = Box::new(Cursor::new(stdin_data));
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let client_result = with_agent(client, 37, |ctx| {
        let rpc = rpc_for(ctx, "glenda");
        exec::rx_over_unix(
            &client_io,
            rpc,
            &config,
            stdin_boxed,
            &mut stdout,
            &mut stderr,
        )
    });
    let server_result = server_task.join().unwrap();
    let trace_snapshot = {
        let trace = trace.lock().unwrap();
        OsTraceSnapshot {
            events: trace.events.clone(),
            newns: trace.newns.clone(),
            nolegacy: trace.nolegacy,
            spawns: trace.spawns.clone(),
            logs: trace.logs.clone(),
            current_user_calls: trace.current_user_calls,
        }
    };
    let children_snapshot = children.lock().unwrap().clone();
    let raw = capture.lock().unwrap().clone();
    ProdRun {
        server: server_result,
        client: client_result,
        stdout,
        stderr,
        trace: trace_snapshot,
        children: children_snapshot,
        raw_network: raw,
    }
}

struct ServerHandles {
    task: std::thread::JoinHandle<Result<i32, String>>,
    trace: Arc<Mutex<OsTrace>>,
    children: Arc<Mutex<Vec<Arc<FakeChildShared>>>>,
    capture: Arc<Mutex<Vec<u8>>>,
}

fn spawn_production_server(
    profile: RexecProfile,
    server: Resident,
    server_io: UnixStream,
    mut os: FakeOs,
) -> ServerHandles {
    let trace = Arc::clone(&os.trace);
    let children = Arc::clone(&os.children);
    let capture = Arc::new(Mutex::new(Vec::new()));
    let cap = Arc::clone(&capture);
    let task = std::thread::spawn(move || {
        let reader = server_io.try_clone().unwrap();
        let interrupt = meshsession::segmented::InterruptHandle::unix(&server_io);
        let writer = TeeWriter { inner: server_io.try_clone().unwrap(), capture: cap };
        let options = Options::timeout(Duration::from_secs(5)).with_interrupt(interrupt.clone());
        with_agent(server, 91, |ctx| {
            let rpc = rpc_for(ctx, "glenda");
            exec::rexec_serve_profile_with_shutdown(
                &profile,
                reader,
                writer,
                rpc,
                &options,
                Some(interrupt.clone()),
                &mut os,
            )
        })
    });
    ServerHandles { task, trace, children, capture }
}

fn trace_snapshot(trace: &Arc<Mutex<OsTrace>>) -> OsTraceSnapshot {
    let trace = trace.lock().unwrap();
    OsTraceSnapshot {
        events: trace.events.clone(),
        newns: trace.newns.clone(),
        nolegacy: trace.nolegacy,
        spawns: trace.spawns.clone(),
        logs: trace.logs.clone(),
        current_user_calls: trace.current_user_calls,
    }
}

fn manual_client_handshake(
    client: Resident,
    stream: &mut UnixStream,
    profile_name: &str,
    aname: &str,
    uname: &str,
) -> Result<meshsession::segmented::stream::ClientSession, String> {
    let profile_name = profile_name.to_string();
    let aname = aname.to_string();
    let uname = uname.to_string();
    with_agent(client, 37, |ctx| {
        let rpc = rpc_for(ctx, "glenda");
        dial_with(
            stream,
            rpc,
            &profile_name,
            &aname,
            &uname,
            &Options::timeout(Duration::from_secs(5)),
        )
    })
}

fn read_records_until_end(
    reader: &mut meshsession::SealedReader<UnixStream>,
) -> Vec<(u8, Vec<u8>)> {
    let mut records = Vec::new();
    loop {
        match exec::wire::get(reader) {
            Ok(Some(record)) => records.push(record),
            Ok(None) | Err(_) => break,
        }
    }
    records
}

fn run_scripted_client<F>(f: &Fixture, args: &[String], script: F) -> (Result<i32, String>, Vec<u8>, Vec<u8>)
where
    F: FnOnce(&mut meshsession::SealedWriter<UnixStream>) + Send + 'static,
{
    let config = RxConfig::parse(args, "glenda").unwrap();
    let profile = f.profile(Service::Rexec);
    let server_resident = f.server().unwrap();
    let (server_io, client_io) = UnixStream::pair().unwrap();
    for stream in [&server_io, &client_io] {
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    }
    let server_task = std::thread::spawn(move || {
        let mut io = server_io;
        with_agent(server_resident, 91, |ctx| {
            let rpc = rpc_for(ctx, "glenda");
            let options = Options::timeout(Duration::from_secs(5));
            let accepted = profile.accept_byte_session(&mut io, rpc, &options, || {
                Ok("glenda".to_string())
            })?;
            let reader = io.try_clone().unwrap();
            let writer = io.try_clone().unwrap();
            let sealed = SealedStream::new(
                Role::Server,
                &accepted.session_secret,
                &accepted.transcript,
                accepted.msize,
                reader,
                writer,
            );
            let (mut srd, mut swr) = sealed.split();
            let cmd = exec::wire::get(&mut srd).map_err(|e| e.to_string())?;
            assert!(matches!(cmd, Some((exec::wire::CMD, _))));
            script(&mut swr);
            let _ = swr.flush();
            let _ = swr.close_write();
            Ok::<(), String>(())
        })
    });
    let client_resident = f.client().unwrap();
    let stdin: Box<dyn Read + Send> = Box::new(Cursor::new(Vec::<u8>::new()));
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let result = with_agent(client_resident, 37, |ctx| {
        let rpc = rpc_for(ctx, "glenda");
        exec::rx_over_unix(&client_io, rpc, &config, stdin, &mut stdout, &mut stderr)
    });
    server_task.join().unwrap().unwrap();
    (result, stdout, stderr)
}

struct FailWriter {
    fail_after: usize,
    written: usize,
}

impl Write for FailWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.written >= self.fail_after {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        let n = buf.len().min(self.fail_after - self.written);
        self.written += n;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct SessionPair {
    server: ServerHandles,
    client: std::thread::JoinHandle<(Result<i32, String>, Vec<u8>, Vec<u8>)>,
}

fn spawn_pair_session(
    profile: RexecProfile,
    client: Resident,
    server: Resident,
    args: &[String],
    local_user: &str,
    os: FakeOs,
) -> SessionPair {
    let config = RxConfig::parse(args, local_user).unwrap();
    let (server_io, client_io) = UnixStream::pair().unwrap();
    for stream in [&server_io, &client_io] {
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    }
    let server = spawn_production_server(profile, server, server_io, os);
    let client = std::thread::spawn(move || {
        let stdin: Box<dyn Read + Send> = Box::new(Cursor::new(Vec::<u8>::new()));
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let result = with_agent(client, 37, |ctx| {
            let rpc = rpc_for(ctx, "glenda");
            exec::rx_over_unix(&client_io, rpc, &config, stdin, &mut stdout, &mut stderr)
        });
        (result, stdout, stderr)
    });
    SessionPair { server, client }
}

fn wait_for_child(handles: &ServerHandles) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if !handles.children.lock().unwrap().is_empty() {
            return;
        }
        if Instant::now() >= deadline {
            panic!(
                "server did not spawn child; trace: {:?}",
                trace_snapshot(&handles.trace)
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct ManualServerRun {
    server: Result<i32, String>,
    server_records: Vec<(u8, Vec<u8>)>,
    trace: OsTraceSnapshot,
    children: Vec<Arc<FakeChildShared>>,
}

fn manual_production_server_run(
    f: &Fixture,
    os: FakeOs,
    client_bytes: Vec<u8>,
    close_write: bool,
) -> ManualServerRun {
    let profile = f.profile(Service::Rexec);
    let server_resident = f.server().unwrap();
    let (server_io, mut client_io) = UnixStream::pair().unwrap();
    for stream in [&server_io, &client_io] {
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    }
    let handles = spawn_production_server(profile, server_resident, server_io, os);
    let session = manual_client_handshake(
        f.client().unwrap(),
        &mut client_io,
        "rexec",
        "rexec",
        "glenda",
    )
    .unwrap();
    let reader = client_io.try_clone().unwrap();
    let writer = client_io.try_clone().unwrap();
    let (mut crd, mut cwr) = session.sealed(reader, writer).split();
    cwr.write_all(&client_bytes).unwrap();
    cwr.flush().unwrap();
    if close_write {
        cwr.close_write().unwrap();
    }
    let server_records = read_records_until_end(&mut crd);
    if !close_write {
        drop(cwr);
        drop(client_io);
    }
    let server = handles.task.join().unwrap();
    let trace = trace_snapshot(&handles.trace);
    let children = handles.children.lock().unwrap().clone();
    ManualServerRun { server, server_records, trace, children }
}

fn wire_bytes(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    out
}

fn rx_command_args(local_user: &str, profile: &str, command: &[&str]) -> Vec<String> {
    let mut args = vec![
        "-l".to_string(),
        local_user.to_string(),
        "-k".to_string(),
        format!("profile={profile}"),
        "net!127.0.0.1!9".to_string(),
    ];
    args.extend(command.iter().map(|s| s.to_string()));
    args
}

fn glenda_run(f: &Fixture, os: FakeOs, args: &[String], stdin: Vec<u8>) -> ProdRun {
    run_unix_production(
        f.profile(Service::Rexec),
        f.client().unwrap(),
        f.server().unwrap(),
        args,
        "glenda",
        os,
        stdin,
    )
}

fn leaf_ref() -> crypto::identity::CertificateRef {
    credential_for(WIDE, X25519.pubkey_from_secret(&CLIENT)).leaf().fields.reference
}

fn parent_ref() -> crypto::identity::CertificateRef {
    credential_for(WIDE, X25519.pubkey_from_secret(&CLIENT))
        .authority()
        .unwrap()
        .fields
        .reference
}

fn assert_denied(
    profile: RexecProfile,
    client: Resident,
    server: Resident,
    profile_name: &str,
    aname: &str,
    uname: &str,
    account: &str,
    what: &str,
) {
    let (s, c) = exchange_named(profile, client, server, profile_name, aname, uname, account);
    assert!(s.is_err(), "{what}: server admitted the call");
    assert!(c.is_err(), "{what}: client completed the handshake");
}

#[test]
fn rexec_service_admission_and_mapped_identity_roundtrip() {
    let f = Fixture::with_quota(USERS, default_policy(), quota_policy());
    let decoded = f.decoded_policy(1, 6);
    assert_eq!(decoded.quota.profiles.len(), 3);
    assert_eq!(decoded.quota.profiles[2].max_stateful_fids, 0);
    assert_eq!(decoded.quota.bindings.len(), 1);
    assert_eq!(decoded.quota.bindings[0].principal_uid, WIDE);

    let profile = f.profile(Service::Rexec);
    profile.preflight("glenda").unwrap();
    assert!(profile.preflight("someone-else").is_err());
    let mut bad_root = profile.clone();
    bad_root.export_root = Some("/usr/glenda".into());
    assert!(bad_root.preflight("glenda").is_err());

    let (server, client) =
        exchange(profile, f.client().unwrap(), f.server().unwrap(), "rexec", "glenda", "glenda");
    let client = client.unwrap();
    let session = server.unwrap();
    let id = session.identity();
    assert_eq!(id.service, Service::Rexec);
    assert_eq!(id.user, "glenda");
    assert_eq!(id.origin, Principal::User(pin().domain, Uid::new(WIDE).unwrap()));
    assert_eq!(id.mapped, id.origin);
    assert_eq!(id.leaf.serial.get(), WIDE);
    assert_eq!(id.authority.unwrap().serial.get(), WIDE + 1);
    assert_eq!(id.required_gid, Gid(CPU));
    assert_eq!(id.effective_frame, frame(&EFFECTIVE));
    assert_eq!(session.effective_frame(), frame(&EFFECTIVE));

    let client_pub = X25519.pubkey_from_secret(&CLIENT);
    assert_eq!(session.peer(), client_pub);
    assert_eq!(session.peer_node(), node_id_from_pubkey(&client_pub));
    assert_eq!(
        client.peer,
        node_id_from_pubkey(&X25519.pubkey_from_secret(&SERVER))
    );
    assert_eq!(*session.session_secret, *client.session_secret);
    assert_eq!(*session.cap_token, *client.token);
    assert_eq!(session.epoch, 7);
    assert!(session.guards().check());
    assert!(session.guard(close_flag().1).check());
}

#[test]
fn rexec_denies_wrong_aname_user_uid_current_account_and_profile() {
    for aname in ["cpu", "/mnt/cpu", "/mnt/rexec", "/mnt/export", "rexexec", "import"] {
        let f = Fixture::new();
        assert_denied(
            f.profile(Service::Rexec),
            f.client().unwrap(),
            f.server().unwrap(),
            "rexec",
            aname,
            "glenda",
            "glenda",
            &format!("aname {aname}"),
        );
    }

    let f = Fixture::new();
    assert_denied(
        f.profile(Service::Rexec),
        f.client().unwrap(),
        f.server().unwrap(),
        "rexec",
        "rexec",
        "bob",
        "glenda",
        "wrong claimed user",
    );

    let f = Fixture::new();
    assert_denied(
        f.profile_for("glenda", BOB, Service::Rexec),
        f.client().unwrap(),
        f.server().unwrap(),
        "rexec",
        "rexec",
        "glenda",
        "glenda",
        "wrong configured uid",
    );

    let f = Fixture::new();
    assert_denied(
        f.profile_for("bob", BOB, Service::Rexec),
        f.client().unwrap(),
        f.server().unwrap(),
        "rexec",
        "rexec",
        "glenda",
        "glenda",
        "wrong configured user",
    );

    let f = Fixture::new();
    assert_denied(
        f.profile(Service::Rexec),
        f.client().unwrap(),
        f.server().unwrap(),
        "rexec",
        "rexec",
        "glenda",
        "bob",
        "wrong current process account",
    );

    let f = Fixture::new();
    assert_denied(
        f.profile(Service::Rexec),
        f.client().unwrap(),
        f.server().unwrap(),
        "cpu",
        "rexec",
        "glenda",
        "glenda",
        "wrong protected profile name",
    );

    let f = Fixture::with_policy(
        &USERS.replace("glenda", "eve"),
        default_policy(),
        QuotaPolicy::default(),
        None,
    );
    assert_denied(
        f.profile(Service::Rexec),
        f.client().unwrap(),
        f.server().unwrap(),
        "rexec",
        "rexec",
        "glenda",
        "glenda",
        "wrong directory user",
    );
}

#[test]
fn rexec_import_only_and_missing_group_denied() {
    let mut import_only = default_policy();
    import_only.mappings[0].projected = set(&[0, 63, IMPORT, u64::MAX]);
    let f = Fixture::with_quota(USERS, import_only, QuotaPolicy::default());
    assert_denied(
        f.profile(Service::Rexec),
        f.client().unwrap(),
        f.server().unwrap(),
        "rexec",
        "rexec",
        "glenda",
        "glenda",
        "import-only caller",
    );

    let missing = USERS.replace("g64:cpu_access::\n", "");
    let f = Fixture::with_quota(&missing, default_policy(), QuotaPolicy::default());
    assert_denied(
        f.profile(Service::Rexec),
        f.client().unwrap(),
        f.server().unwrap(),
        "rexec",
        "rexec",
        "glenda",
        "glenda",
        "missing cpu_access label",
    );

    let mut without_cpu = default_policy();
    without_cpu.mappings[0].projected = set(&[0, 63, IMPORT, u64::MAX]);
    let f = Fixture::with_quota(USERS, without_cpu, QuotaPolicy::default());
    assert_denied(
        f.profile(Service::Rexec),
        f.client().unwrap(),
        f.server().unwrap(),
        "rexec",
        "rexec",
        "glenda",
        "glenda",
        "missing cpu_access grant",
    );
}

#[test]
fn real_protected_profile_credentials_reject_empty_node_zero_secret_and_wrong_key() {
    let empty = Fixture::with_user_credential(&[]);
    assert!(empty.client().is_err(), "empty credential must not load");

    let node = node_credential().to_bytes().unwrap();
    let node_fixture = Fixture::with_user_credential(&node);
    assert!(node_fixture.client().is_err(), "node-only credential must not load as client");

    let f = Fixture::new();
    assert!(f.client_with_credential("empty", &CLIENT, &[]).is_err());
    assert!(f.client_with_credential("node", &SERVER, &node).is_err());
    assert!(
        f.client_with_credential(
            "wrongkey",
            &[0x55; 32],
            &credential_for(WIDE, X25519.pubkey_from_secret(&CLIENT)).to_bytes().unwrap(),
        )
        .is_err()
    );
    assert!(f.client_named("zero", &[0; 32]).is_err());
    assert!(f.client_named("zero-psk", &CLIENT).is_ok());

    let profile = f.profile(Service::Rexec);
    let server = f.server().unwrap();
    let (s, c) = exchange(
        profile.clone(),
        f.client_bob().unwrap(),
        server,
        "rexec",
        "glenda",
        "glenda",
    );
    assert!(s.is_err() && c.is_err(), "wrong uid credential must not admit");
}

#[test]
fn revocation_before_admission_denies_leaf_parent_and_uid() {
    let mut f = Fixture::new();
    let client = f.client().unwrap();
    let server = f.server().unwrap();
    f.revoke_certs(&[leaf_ref()]);
    let profile = f.profile(Service::Rexec);
    let (s, c) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    assert!(s.is_err() && c.is_err(), "leaf revocation must deny admission");
    assert!(f.client().is_err(), "revoked leaf cannot load a fresh client profile");

    let mut f = Fixture::new();
    let client = f.client().unwrap();
    let server = f.server().unwrap();
    f.revoke_certs(&[parent_ref()]);
    let profile = f.profile(Service::Rexec);
    let (s, c) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    assert!(s.is_err() && c.is_err(), "parent revocation must deny admission");

    let mut f = Fixture::new();
    let client = f.client().unwrap();
    let server = f.server().unwrap();
    f.revoke_uid(WIDE);
    let profile = f.profile(Service::Rexec);
    let (s, c) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    assert!(s.is_err() && c.is_err(), "UID revocation must deny admission");
}

#[test]
fn stale_missing_and_tampered_publication_denied_before_admission() {
    let f = Fixture::new();
    let profile = f.profile(Service::Rexec);
    let client = f.client().unwrap();
    let server = f.server().unwrap();
    f.remove_file("current.crl");
    assert!(profile.preflight("glenda").is_err());
    let (s, c) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    assert!(s.is_err() && c.is_err(), "missing CRL must deny before admission");

    let stale = Fixture::with_stale_age(crypto::crl::MAX_CRL_AGE_EPOCHS * crypto::crl::EPOCH_SECS + 3600);
    let profile = stale.profile(Service::Rexec);
    assert!(profile.preflight("glenda").is_err(), "stale CRL must refuse preflight");
    assert!(stale.client().is_err(), "stale CRL must refuse protected client load");
    assert!(stale.server().is_err(), "stale CRL must refuse protected server load");

    let f = Fixture::new();
    let profile = f.profile(Service::Rexec);
    let client = f.client().unwrap();
    let server = f.server().unwrap();
    f.tamper_file("current.ack", 20);
    assert!(profile.preflight("glenda").is_err());
    let (s, c) = exchange(profile, client, server, "rexec", "glenda", "glenda");
    assert!(s.is_err() && c.is_err(), "tampered receipt must deny before admission");

    let f = Fixture::new();
    let old_ack = f.old_publication().into_iter().find(|(n, _)| n == "current.ack").unwrap().1;
    let mut f = f;
    f.successor(USERS, 2, Policy { sequence: 2, ..default_policy() }, QuotaPolicy::default());
    std::fs::write(f.path.join("current.ack"), &old_ack).unwrap();
    assert!(
        f.profile(Service::Rexec).preflight("glenda").is_err(),
        "mixed old receipt and new publication must deny"
    );
}

#[test]
fn byte_session_guards_recheck_revocation_successor_quota_and_rollback() {
    let mut f = Fixture::new();
    let session = session_for_guard(&f);
    let (closed, close) = close_flag();
    let guard = session.guard(close);
    assert!(guard.check());
    let leaf = session.leaf();
    f.revoke_certs(&[leaf]);
    assert!(!guard.check());
    assert!(closed.load(Ordering::SeqCst));
    assert!(!session.guards().check());

    let mut f = Fixture::new();
    let session = session_for_guard(&f);
    let (closed, close) = close_flag();
    let guard = session.guard(close);
    assert!(guard.check());
    let parent = session.parent().unwrap();
    f.revoke_certs(&[parent]);
    assert!(!guard.check());
    assert!(closed.load(Ordering::SeqCst));

    let mut f = Fixture::new();
    let session = session_for_guard(&f);
    let (closed, close) = close_flag();
    let guard = session.guard(close);
    assert!(guard.check());
    f.revoke_uid(WIDE);
    assert!(!guard.check());
    assert!(closed.load(Ordering::SeqCst));

    // A unified-policy mapping/effective-set successor closes the session.
    let mut f = Fixture::new();
    let session = session_for_guard(&f);
    let guard = session.guard(close_flag().1);
    assert!(guard.check());
    let mut changed = default_policy();
    changed.sequence = 2;
    changed.mappings[0].projected = set(&[0, 63, CPU]);
    f.successor(USERS, 2, changed, QuotaPolicy::default());
    assert!(!guard.check());

    // A membership/group label successor closes the session.
    let mut f = Fixture::new();
    let session = session_for_guard(&f);
    let guard = session.guard(close_flag().1);
    assert!(guard.check());
    let changed_users = USERS.replace("g64:cpu_access::\n", "");
    f.successor(
        &changed_users,
        2,
        Policy { sequence: 2, ..default_policy() },
        QuotaPolicy::default(),
    );
    assert!(!guard.check());

    // A quota-only successor keeps the identity/membership binding; no FID
    // debt is invented for command execution (the custom quota has zero FIDs).
    let mut quota = quota_policy();
    quota.profiles[2].sustained_bps = 2_000_000;
    let mut f = Fixture::with_quota(USERS, default_policy(), quota_policy());
    let session = session_for_guard(&f);
    let guard = session.guard(close_flag().1);
    assert!(guard.check());
    f.successor(
        USERS,
        2,
        Policy { sequence: 2, ..default_policy() },
        quota,
    );
    assert!(guard.check(), "quota-only successor must preserve the admitted binding");

    // Receipt rollback and publication rollback are terminal.
    let mut f = Fixture::new();
    let session = session_for_guard(&f);
    let guard = session.guard(close_flag().1);
    assert!(guard.check());
    let old = f.old_publication();
    f.successor(USERS, 2, Policy { sequence: 2, ..default_policy() }, QuotaPolicy::default());
    assert!(guard.check(), "a valid successor with unchanged identity stays admitted");
    f.restore_publication(&old);
    assert!(!guard.check(), "restored old publication is a rollback");

    let f = Fixture::new();
    let session = session_for_guard(&f);
    let guard = session.guard(close_flag().1);
    assert!(guard.check());
    f.tamper_file("current.ack", 20);
    assert!(!guard.check());

    let f = Fixture::new();
    let session = session_for_guard(&f);
    let guard = session.guard(close_flag().1);
    assert!(guard.check());
    f.remove_file("current.crl");
    assert!(!guard.check());
}

fn rexec_request() -> Request<'static> {
    Request {
        domain: pin().domain,
        min_valid_epoch: 1,
        server_epoch: 7,
        service: Service::Rexec,
        claimed_user: "glenda",
    }
}

fn rexec_session_for_registry(f: &Fixture, now_unix: u64) -> (cpusrv::admission::Session, Checkpoint) {
    let witnessed = f.store.checkpoint().unwrap();
    let view = View { source: &f.store, witnessed, now_unix };
    let credential =
        ParsedCredential::from_bytes(&credential_for(WIDE, X25519.pubkey_from_secret(&CLIENT)).to_bytes().unwrap())
            .unwrap();
    let session = view.admit(&rexec_request(), credential, X25519.pubkey_from_secret(&CLIENT)).unwrap();
    (session, witnessed)
}

#[test]
fn rexec_registry_clock_and_publication_rollback_close_session() {
    let f = Fixture::new();
    let now = unix_now();
    let (session, witnessed) = rexec_session_for_registry(&f, now);
    let closed = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&closed);
    let hangup: cpusrv::pump::Hangup = Arc::new(move || seen.store(true, Ordering::SeqCst));
    let view = View { source: &f.store, witnessed, now_unix: now };
    let mut registry = Registry::new(1);
    let login = registry.register(session, hangup, Ok(view)).unwrap();
    assert!(!closed.load(Ordering::SeqCst));
    let rollback = View { source: &f.store, witnessed, now_unix: now - 1 };
    assert_eq!(
        registry.recheck(Ok(rollback)).err().as_deref(),
        Some("clock rollback")
    );
    assert!(closed.load(Ordering::SeqCst));
    assert!(!registry.close(login));

    let mut f = Fixture::new();
    let now = unix_now();
    let (session, old) = rexec_session_for_registry(&f, now);
    let closed = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&closed);
    let hangup: cpusrv::pump::Hangup = Arc::new(move || seen.store(true, Ordering::SeqCst));
    let view = View { source: &f.store, witnessed: old, now_unix: now };
    let mut registry = Registry::new(1);
    registry.register(session, hangup, Ok(view)).unwrap();
    f.successor(USERS, 2, Policy { sequence: 2, ..default_policy() }, QuotaPolicy::default());
    let next = f.store.checkpoint().unwrap();
    let next_view = View { source: &f.store, witnessed: next, now_unix: now + 1 };
    registry.recheck(Ok(next_view)).unwrap();
    assert!(!closed.load(Ordering::SeqCst));
    let old_view = View { source: &f.store, witnessed: old, now_unix: now + 2 };
    assert_eq!(
        registry.recheck(Ok(old_view)).err().as_deref(),
        Some("publication rollback")
    );
    assert!(closed.load(Ordering::SeqCst));
}

#[test]
fn stale_crl_during_execution_closes_session_guard() {
    let f = Fixture::with_freshness_margin(1);
    let session = session_for_guard(&f);
    let (closed, close) = close_flag();
    let guard = session.guard(close);
    let watch = guard.watch_every(Duration::from_millis(20));
    assert!(guard.check());
    std::thread::sleep(Duration::from_secs(3));
    assert!(!guard.check(), "CRL became stale during the session");
    assert!(closed.load(Ordering::SeqCst));
    assert!(watch.stop());
}

struct RawWire {
    input: Cursor<Vec<u8>>,
    output: Vec<u8>,
}

impl Read for RawWire {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for RawWire {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.output.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn raw_accept(
    profile: &RexecProfile,
    bytes: Vec<u8>,
    server: Resident,
    account: &str,
) -> (Result<cpusrv::admission::listener::ByteSession, String>, Vec<u8>, usize, usize) {
    let mut wire = RawWire { input: Cursor::new(bytes), output: Vec::new() };
    let rpc_calls = Arc::new(AtomicUsize::new(0));
    let account_calls = Arc::new(AtomicUsize::new(0));
    let rc = Arc::clone(&rpc_calls);
    let ac = Arc::clone(&account_calls);
    let account = account.to_string();
    let result = with_agent(server, 91, |_ctx| {
        let rpc = meshsession::segmented::Rpc::new(
            move |_request: &[u8]| {
                rc.fetch_add(1, Ordering::SeqCst);
                Err("unexpected factotum rpc".to_string())
            },
            4096,
        )
        .unwrap();
        let options = Options::timeout(Duration::from_secs(2));
        profile.accept_byte_session(&mut wire, rpc, &options, || {
            ac.fetch_add(1, Ordering::SeqCst);
            Ok(account.clone())
        })
    });
    (result, wire.output, rpc_calls.load(Ordering::SeqCst), account_calls.load(Ordering::SeqCst))
}

#[test]
fn raw_transport_rejects_legacy_magic_oversize_and_truncation_without_admission() {
    let f = Fixture::new();
    let profile = f.profile(Service::Rexec);

    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        ("truncated magic", b"r9me".to_vec()),
        ("legacy raw magic", b"r9mesh3\0".to_vec()),
        (
            "legacy legacy noise",
            b"r9mesh\0\0".iter().copied().chain(b"x".iter().copied()).collect(),
        ),
        ("oversize name", {
            let mut v = b"r9mesh\0\0".to_vec();
            v.extend_from_slice(&1000u16.to_le_bytes());
            v.extend_from_slice(b"rexec");
            v
        }),
        ("oversize msg1", {
            let mut v = raw_client_bytes("rexec", "glenda", &[0u8; 448]);
            let len_at = 8 + 2 + 5 + 2 + 6;
            v[len_at..len_at + 4]
                .copy_from_slice(&((meshsession::segmented::MAX_MSG1 + 1) as u32).to_le_bytes());
            v
        }),
        ("short msg1 body", raw_client_bytes("rexec", "glenda", &[0u8; 10])),
        ("truncated msg1", {
            let mut v = raw_client_bytes("rexec", "glenda", &[0u8; 448]);
            v.truncate(v.len() - 100);
            v
        }),
        ("old aname rexexec", raw_client_bytes("rexexec", "glenda", &[0u8; 448])),
        ("wrong aname import", raw_client_bytes("/mnt/export", "glenda", &[0u8; 448])),
        ("wrong user", raw_client_bytes("rexec", "bob", &[0u8; 448])),
    ];

    for (what, bytes) in cases {
        let server = f.server().unwrap();
        let (result, output, rpc_calls, account_calls) =
            raw_accept(&profile, bytes, server, "glenda");
        assert!(result.is_err(), "{what}: malformed/legacy hello was accepted");
        assert_eq!(rpc_calls, 0, "{what}: factotum RPC was called");
        assert_eq!(account_calls, 1, "{what}: local account preflight was skipped");
        if what.contains("aname") || what == "wrong user" {
            assert!(output.starts_with(&[1]), "{what}: expected canonical refusal, got {output:?}");
        }
    }

    // Incomplete state is discarded: a fresh valid exchange still succeeds.
    let (server, client) =
        exchange(profile, f.client().unwrap(), f.server().unwrap(), "rexec", "glenda", "glenda");
    assert!(server.is_ok() && client.is_ok());
}

#[test]
fn real_protected_profile_command_io_and_exit_roundtrip() {
    let f = Fixture::new();
    let input: Vec<u8> = (0..65536).map(|i| (i % 251) as u8).collect();
    let os = FakeOs::new(
        "glenda",
        vec![ChildBehavior::echo(0, b"stderr-half-close".to_vec())],
    );
    let args = rx_command_args("glenda", "rexec", &["echo", "hello", "world"]);
    let run = glenda_run(&f, os, &args, input.clone());
    assert_eq!(run.server, Ok(0), "server: {:?}", run.server);
    assert_eq!(run.client, Ok(0), "client: {:?}", run.client);
    assert_eq!(run.stdout, input, "exact 64 KiB echoed bytes must round-trip");
    assert_eq!(run.stderr, b"stderr-half-close");
    assert_eq!(run.trace.newns, ["glenda"]);
    assert_eq!(run.trace.nolegacy, 1);
    assert_eq!(run.trace.spawns.len(), 1);
    let spec = &run.trace.spawns[0];
    assert_eq!(spec.program, "/bin/rc");
    assert_eq!(spec.args, vec!["-lc".to_string(), "echo hello world".to_string()]);
    assert_eq!(spec.dir, "/usr/glenda");
    assert_eq!(spec.user, "glenda");
    assert_eq!(spec.env_value("service"), Some("rx"));
    assert_eq!(spec.env_value("user"), Some("glenda"));
    assert_eq!(spec.env_value("home"), Some("/usr/glenda"));
    let pos = |needle: &str| {
        run.trace
            .events
            .iter()
            .position(|e| e == needle)
            .unwrap_or_else(|| panic!("missing event {needle}: {:?}", run.trace.events))
    };
    assert!(pos("newns:glenda") < pos("nolegacy"));
    assert!(pos("nolegacy") < pos("spawn:-lc echo hello world"));
    assert_eq!(run.children.len(), 1);
    assert_eq!(run.children[0].stdin_bytes(), input);
    assert!(run.children[0].stdin_closed());
    assert!(!run.children[0].killed());

    // Multi-record streams: > 64 KiB stdin and stdout.
    let large: Vec<u8> = (0..150_000).map(|i| (i % 239) as u8).collect();
    let os = FakeOs::new("glenda", vec![ChildBehavior::echo(0, b"large-err".to_vec())]);
    let run = glenda_run(&f, os, &args, large.clone());
    assert_eq_ok(&run, 0);
    assert_eq!(run.stdout, large);
    assert_eq!(run.stderr, b"large-err");

    // Empty stdin, separated stdout/stderr, and exact remote exit statuses.
    for exit in [0, 1, 7, 42, 255] {
        let os = FakeOs::new(
            "glenda",
            vec![ChildBehavior::immediate(exit).with_output(
                format!("out-{exit}").into_bytes(),
                format!("err-{exit}").into_bytes(),
            )],
        );
        let run = glenda_run(&f, os, &args, Vec::new());
        assert_eq!(run.server, Ok(exit));
        assert_eq!(run.client, Ok(exit));
        assert_eq!(run.stdout, format!("out-{exit}").into_bytes());
        assert_eq!(run.stderr, format!("err-{exit}").into_bytes());
        assert_eq!(run.children.len(), 1);
        assert_eq!(run.children[0].stdin_bytes(), b"");
        assert!(run.children[0].stdin_closed());
    }
}

fn assert_eq_ok(run: &ProdRun, exit: i32) {
    assert_eq!(run.server, Ok(exit), "server: {:?}", run.server);
    assert_eq!(run.client, Ok(exit), "client: {:?}", run.client);
}

#[test]
fn oversize_multi_cmd_invalid_utf8_early_eof_fail_without_exit() {
    let f = Fixture::new();

    // Empty stream before any CMD.
    let run = manual_production_server_run(&f, FakeOs::new("glenda", vec![]), Vec::new(), true);
    assert!(run.server.is_err());
    assert!(run.server_records.iter().all(|(k, _)| *k != exec::wire::EXIT));
    assert!(run.trace.spawns.is_empty());
    assert!(run.trace.newns.is_empty());
    assert_eq!(run.trace.nolegacy, 0);

    // Oversized CMD length is rejected before the body is allocated/spawn.
    let mut oversize = Vec::new();
    oversize.push(exec::wire::CMD);
    oversize.extend_from_slice(&((exec::wire::MAX + 1) as u32).to_le_bytes());
    let run = manual_production_server_run(&f, FakeOs::new("glenda", vec![]), oversize, true);
    assert!(run.server.is_err());
    assert!(run.server_records.iter().all(|(k, _)| *k != exec::wire::EXIT));
    assert!(run.trace.spawns.is_empty());
    assert!(run.trace.newns.is_empty());

    // Invalid UTF-8 CMD is rejected before newns/spawn.
    let run = manual_production_server_run(
        &f,
        FakeOs::new("glenda", vec![]),
        wire_bytes(exec::wire::CMD, &[0xff, 0xfe, 0x80]),
        true,
    );
    assert!(run.server.is_err());
    assert!(run.server_records.iter().all(|(k, _)| *k != exec::wire::EXIT));
    assert!(run.trace.spawns.is_empty());
    assert!(run.trace.newns.is_empty());

    // Empty command and NUL command fail before effects.
    for body in [b"".as_slice(), b"echo\0hi".as_slice()] {
        let run = manual_production_server_run(
            &f,
            FakeOs::new("glenda", vec![]),
            wire_bytes(exec::wire::CMD, body),
            true,
        );
        assert!(run.server.is_err());
        assert!(run.server_records.iter().all(|(k, _)| *k != exec::wire::EXIT));
        assert!(run.trace.spawns.is_empty());
        assert!(run.trace.newns.is_empty());
    }

    // Wrong first record kind is not a command.
    let run = manual_production_server_run(
        &f,
        FakeOs::new("glenda", vec![]),
        wire_bytes(exec::wire::STDIN, b"x"),
        true,
    );
    assert!(run.server.is_err());
    assert!(run.trace.spawns.is_empty());
    assert!(run.server_records.iter().all(|(k, _)| *k != exec::wire::EXIT));

    // Multiple CMD records: second CMD aborts the exact held child and emits no EXIT.
    let run = manual_production_server_run(
        &f,
        FakeOs::new("glenda", vec![ChildBehavior::hold(0)]),
        [wire_bytes(exec::wire::CMD, b"first"), wire_bytes(exec::wire::CMD, b"second")].concat(),
        true,
    );
    assert!(run.server.is_err());
    assert!(run.server_records.iter().all(|(k, _)| *k != exec::wire::EXIT));
    assert_eq!(run.trace.spawns.len(), 1);
    assert_eq!(run.trace.newns, ["glenda"]);
    assert_eq!(run.children.len(), 1);
    assert!(run.children[0].killed());

    // STDIN after STDIN_EOF aborts and emits no EXIT.
    let run = manual_production_server_run(
        &f,
        FakeOs::new("glenda", vec![ChildBehavior::hold(0)]),
        [
            wire_bytes(exec::wire::CMD, b"cat"),
            wire_bytes(exec::wire::STDIN_EOF, b""),
            wire_bytes(exec::wire::STDIN, b"late"),
        ]
        .concat(),
        true,
    );
    assert!(run.server.is_err());
    assert!(run.server_records.iter().all(|(k, _)| *k != exec::wire::EXIT));
    assert_eq!(run.trace.spawns.len(), 1);
    assert!(run.children[0].killed());

    // Non-empty STDIN_EOF and wrong input records are protocol errors.
    for body in [
        [wire_bytes(exec::wire::CMD, b"cat"), wire_bytes(exec::wire::STDIN_EOF, b"x")].concat(),
        [wire_bytes(exec::wire::CMD, b"cat"), wire_bytes(exec::wire::STDOUT, b"x")].concat(),
    ] {
        let run = manual_production_server_run(
            &f,
            FakeOs::new("glenda", vec![ChildBehavior::hold(0)]),
            body,
            true,
        );
        assert!(run.server.is_err());
        assert!(run.server_records.iter().all(|(k, _)| *k != exec::wire::EXIT));
        assert_eq!(run.trace.spawns.len(), 1);
        assert!(run.children[0].killed());
    }

    // Early input EOF before STDIN_EOF while the command is running kills the
    // exact child and never fabricates an EXIT status.
    let run = manual_production_server_run(
        &f,
        FakeOs::new("glenda", vec![ChildBehavior::hold(0)]),
        wire_bytes(exec::wire::CMD, b"sleep 100"),
        true,
    );
    assert!(run.server.is_err());
    assert!(run.server_records.iter().all(|(k, _)| *k != exec::wire::EXIT));
    assert_eq!(run.trace.spawns.len(), 1);
    assert!(run.children[0].killed());
}

#[test]
fn malformed_exit_early_eof_and_broken_stdout_fail_without_fabricated_success() {
    let f = Fixture::new();
    let args = rx_command_args("glenda", "rexec", &["echo", "hi"]);

    let (result, out, _err) = run_scripted_client(&f, &args, |sw| {
        let _ = exec::wire::put_one(sw, exec::wire::STDOUT, b"partial");
    });
    assert!(result.is_err());
    assert_eq!(out, b"partial");
    assert!(result.err().unwrap().contains("closed before the exit status"));

    let (result, out, _err) = run_scripted_client(&f, &args, |sw| {
        let _ = exec::wire::put_one(sw, exec::wire::EXIT, &[0, 0]);
    });
    assert!(result.is_err());
    assert!(out.is_empty());
    assert!(result.err().unwrap().contains("malformed exit status"));

    let (result, _out, _err) = run_scripted_client(&f, &args, |sw| {
        let _ = exec::wire::put_one(sw, exec::wire::EXIT, &0i32.to_le_bytes());
        let _ = exec::wire::put_one(sw, exec::wire::EXIT, &0i32.to_le_bytes());
    });
    assert!(result.is_err());
    assert!(result.err().unwrap().contains("multiple exit records"));

    let (result, out, _err) = run_scripted_client(&f, &args, |sw| {
        let _ = exec::wire::put_one(sw, exec::wire::EXIT, &0i32.to_le_bytes());
        let _ = exec::wire::put_one(sw, exec::wire::STDOUT, b"after-exit");
    });
    assert!(result.is_err());
    assert!(out.is_empty());
    assert!(result.err().unwrap().contains("record after exit status"));

    let (result, _out, _err) = run_scripted_client(&f, &args, |sw| {
        let _ = sw.write_all(&[0xff, 0, 0, 0, 0]);
        let _ = sw.flush();
    });
    assert!(result.is_err());

    let (result, _out, _err) = run_scripted_client(&f, &args, |sw| {
        let _ = exec::wire::put_one(sw, exec::wire::CMD, b"unexpected");
    });
    assert!(result.is_err());
    assert!(result.err().unwrap().contains("unexpected record"));

    // Broken stdout pipe must fail instead of returning the remote status.
    let config = RxConfig::parse(&args, "glenda").unwrap();
    let profile = f.profile(Service::Rexec);
    let server_resident = f.server().unwrap();
    let (server_io, client_io) = UnixStream::pair().unwrap();
    for stream in [&server_io, &client_io] {
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    }
    let server_task = std::thread::spawn(move || {
        let mut io = server_io;
        with_agent(server_resident, 91, |ctx| {
            let rpc = rpc_for(ctx, "glenda");
            let options = Options::timeout(Duration::from_secs(5));
            let accepted = profile
                .accept_byte_session(&mut io, rpc, &options, || Ok("glenda".to_string()))
                .unwrap();
            let reader = io.try_clone().unwrap();
            let writer = io.try_clone().unwrap();
            let sealed = SealedStream::new(
                Role::Server,
                &accepted.session_secret,
                &accepted.transcript,
                accepted.msize,
                reader,
                writer,
            );
            let (mut srd, mut swr) = sealed.split();
            let _ = exec::wire::get(&mut srd).unwrap();
            let _ = exec::wire::put_one(&mut swr, exec::wire::STDOUT, &vec![b'x'; 80_000]);
            let _ = exec::wire::put_one(&mut swr, exec::wire::EXIT, &0i32.to_le_bytes());
            let _ = swr.close_write();
        })
    });
    let client_resident = f.client().unwrap();
    let stdin: Box<dyn Read + Send> = Box::new(Cursor::new(Vec::<u8>::new()));
    let mut stdout = FailWriter { fail_after: 10, written: 0 };
    let mut stderr = Vec::new();
    let result = with_agent(client_resident, 37, |ctx| {
        let rpc = rpc_for(ctx, "glenda");
        exec::rx_over_unix(&client_io, rpc, &config, stdin, &mut stdout, &mut stderr)
    });
    assert!(result.is_err());
    assert!(result.err().unwrap().contains("stdout"));
    drop(client_io);
    let _ = server_task.join();
}

#[test]
fn rexec_runs_rc_under_mapped_user_with_nolegacy_and_zero_capuse() {
    let source = include_str!("../src/remote/exec.rs");
    assert!(
        !source.contains("capuse") && !source.contains("mount_factotum"),
        "canonical rexec must not switch users with capuse or remount factotum"
    );
    let f = Fixture::new();
    let os = FakeOs::new("glenda", vec![ChildBehavior::immediate(0)]);
    let args = rx_command_args("glenda", "rexec", &["id"]);
    let cli_args: Vec<String> =
        ["-l", "glenda", "-k", "profile=rexec", "net!127.0.0.1", "id"]
            .iter()
            .map(|s| s.to_string())
            .collect();
    let config = RxConfig::parse(&cli_args, "glenda").unwrap();
    assert_eq!(config.claimed_user, "glenda");
    let run = glenda_run(&f, os, &args, Vec::new());
    assert_eq_ok(&run, 0);
    assert_eq!(run.trace.newns, ["glenda"]);
    assert_eq!(run.trace.nolegacy, 1);
    assert_eq!(run.trace.spawns.len(), 1);
    let spec = &run.trace.spawns[0];
    assert_eq!(spec.program, "/bin/rc");
    assert_eq!(spec.args[0], "-lc");
    assert_eq!(spec.args[1], "id");
    assert_eq!(spec.user, "glenda");
    assert_eq!(spec.dir, "/usr/glenda");
    assert_eq!(spec.env_value("service"), Some("rx"));
    assert_eq!(spec.env_value("user"), Some("glenda"));
    assert_eq!(spec.env_value("home"), Some("/usr/glenda"));
}

#[test]
fn newns_and_nolegacy_failures_emit_no_cleartext_on_network() {
    let f = Fixture::new();
    let args = rx_command_args("glenda", "rexec", &["echo", "hi"]);
    let os = FakeOs::new("glenda", vec![ChildBehavior::immediate(0)])
        .with_newns_failure("newns-secret-diagnostic-marker");
    let run = glenda_run(&f, os, &args, Vec::new());
    assert!(run.server.is_err());
    assert!(run.client.is_err());
    assert!(run.trace.spawns.is_empty());
    assert_eq_bytes_absent(&run.raw_network, b"newns-secret-diagnostic-marker");
    assert_eq!(run.trace.logs, Vec::<String>::new());
    assert!(run.stderr.is_empty());

    let os = FakeOs::new("glenda", vec![ChildBehavior::immediate(0)])
        .with_nolegacy_failure("nolegacy-secret-diagnostic-marker");
    let run = glenda_run(&f, os, &args, Vec::new());
    assert!(run.server.is_err());
    assert!(run.client.is_err());
    assert!(run.trace.spawns.is_empty());
    assert_eq!(run.trace.newns, ["glenda"]);
    assert_eq!(run.trace.nolegacy, 1);
    assert_eq_bytes_absent(&run.raw_network, b"nolegacy-secret-diagnostic-marker");
    assert!(run.stderr.is_empty());

    // Pre-auth raw errors also never write diagnostics to the network stream.
    let profile = f.profile(Service::Rexec);
    let server = f.server().unwrap();
    let (server_io, mut client_io) = UnixStream::pair().unwrap();
    for stream in [&server_io, &client_io] {
        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
    }
    let os = FakeOs::new("glenda", Vec::new());
    let handles = spawn_production_server(profile, server, server_io, os);
    client_io.write_all(b"r9mesh3\0preauth-secret-marker").unwrap();
    let _ = client_io.shutdown(std::net::Shutdown::Both);
    assert!(handles.task.join().unwrap().is_err());
    let trace = trace_snapshot(&handles.trace);
    assert!(trace.newns.is_empty() && trace.spawns.is_empty() && trace.logs.is_empty());
    let capture = handles.capture.lock().unwrap().clone();
    assert_eq_bytes_absent(&capture, b"preauth-secret-marker");

    // Child stderr travels only in sealed STDERR records, never as cleartext.
    let os = FakeOs::new(
        "glenda",
        vec![ChildBehavior::immediate(0).with_output(
            b"stdout-clean".to_vec(),
            b"stderr-only-in-record".to_vec(),
        )],
    );
    let run = glenda_run(&f, os, &args, Vec::new());
    assert_eq_ok(&run, 0);
    assert_eq!(run.stdout, b"stdout-clean");
    assert_eq!(run.stderr, b"stderr-only-in-record");
    assert_eq_bytes_absent(&run.raw_network, b"stderr-only-in-record");

    // The production RcRunner diagnostic sink is a separate file/sink, not the call.
    let path = f.path.join("diagnostics.log");
    let file = std::fs::File::create(&path).unwrap();
    let mut runner = exec::RcRunner::new(file);
    use nettools::remote::exec::RexecOs;
    runner.log("rexec: newns diagnostic");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "rexec: newns diagnostic\n");
    runner.log("second line");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "rexec: newns diagnostic\nsecond line\n"
    );
}

fn assert_eq_bytes_absent(haystack: &[u8], needle: &[u8]) {
    assert!(
        !haystack.windows(needle.len()).any(|w| w == needle),
        "cleartext marker leaked to network stream"
    );
}

#[test]
fn concurrent_commands_have_independent_children_and_status() {
    let f = Fixture::new();
    let profile1 = f.profile(Service::Rexec);
    let client1 = f.client().unwrap();
    let server1 = f.server().unwrap();
    let profile2 = f.profile(Service::Rexec);
    let client2 = f.client().unwrap();
    let server2 = f.server().unwrap();
    let args1 = rx_command_args("glenda", "rexec", &["echo", "one"]);
    let args2 = rx_command_args("glenda", "rexec", &["echo", "two"]);
    let os1 = FakeOs::new("glenda", vec![ChildBehavior::echo(7, b"err-one".to_vec())]);
    let os2 = FakeOs::new(
        "glenda",
        vec![ChildBehavior::immediate(3).with_output(b"out-two".to_vec(), b"err-two".to_vec())],
    );
    let one = std::thread::spawn(move || {
        run_unix_production(
            profile1,
            client1,
            server1,
            &args1,
            "glenda",
            os1,
            b"one-input".to_vec(),
        )
    });
    let two = std::thread::spawn(move || {
        run_unix_production(
            profile2,
            client2,
            server2,
            &args2,
            "glenda",
            os2,
            b"two-input".to_vec(),
        )
    });
    let one = one.join().unwrap();
    let two = two.join().unwrap();
    assert_eq_ok(&one, 7);
    assert_eq_ok(&two, 3);
    assert_eq!(one.stdout, b"one-input");
    assert_eq!(one.stderr, b"err-one");
    assert_eq!(two.stdout, b"out-two");
    assert_eq!(two.stderr, b"err-two");
    assert_eq!(one.trace.spawns.len(), 1);
    assert_eq!(two.trace.spawns.len(), 1);
    assert_eq!(one.trace.spawns[0].args[1], "echo one");
    assert_eq!(two.trace.spawns[0].args[1], "echo two");
    assert_eq!(one.children.len(), 1);
    assert_eq!(two.children.len(), 1);
    assert_ne!(one.children[0].pid, two.children[0].pid);
    assert!(!one.children[0].killed());
    assert!(!two.children[0].killed());
}

#[test]
fn live_revocation_terminates_exact_call_before_exit_and_no_cleartext_fd2() {
    let mut f = Fixture::new();
    let profile = f.profile(Service::Rexec);
    let client = f.client().unwrap();
    let server = f.server().unwrap();
    let args = rx_command_args("glenda", "rexec", &["sleep", "100"]);
    let os = FakeOs::new("glenda", vec![ChildBehavior::hold(0)]);
    let pair = spawn_pair_session(profile, client, server, &args, "glenda", os);
    wait_for_child(&pair.server);
    let child = pair.server.children.lock().unwrap()[0].clone();
    assert!(!child.killed());
    f.revoke_certs(&[leaf_ref()]);
    let (client_result, stdout, stderr) = pair.client.join().unwrap();
    let server_result = pair.server.task.join().unwrap();
    assert!(server_result.is_err(), "revoked call must fail, not return status");
    assert!(client_result.is_err(), "client must observe failure before EXIT");
    assert!(stdout.is_empty(), "no post-revocation output may be emitted");
    assert!(stderr.is_empty());
    assert!(child.killed(), "the exact child must be terminated");
    assert_eq!(pair.server.children.lock().unwrap().len(), 1);
    let trace = trace_snapshot(&pair.server.trace);
    assert_eq!(trace.newns, ["glenda"]);
    assert_eq!(trace.nolegacy, 1);
    assert_eq!(trace.spawns.len(), 1);
    assert!(trace.logs.is_empty());
    let raw = pair.server.capture.lock().unwrap().clone();
    assert_eq_bytes_absent(&raw, b"session aborted");
    assert_eq_bytes_absent(&raw, b"session revoked");
}

#[test]
fn missing_crl_during_execution_closes_call_before_exit() {
    let f = Fixture::new();
    let profile = f.profile(Service::Rexec);
    let client = f.client().unwrap();
    let server = f.server().unwrap();
    let args = rx_command_args("glenda", "rexec", &["sleep", "100"]);
    let os = FakeOs::new("glenda", vec![ChildBehavior::hold(0)]);
    let pair = spawn_pair_session(profile, client, server, &args, "glenda", os);
    wait_for_child(&pair.server);
    let child = pair.server.children.lock().unwrap()[0].clone();
    f.remove_file("current.crl");
    let (client_result, stdout, stderr) = pair.client.join().unwrap();
    let server_result = pair.server.task.join().unwrap();
    assert!(server_result.is_err());
    assert!(client_result.is_err(), "client must see channel failure before EXIT");
    assert!(stdout.is_empty() && stderr.is_empty());
    assert!(child.killed());
    let trace = trace_snapshot(&pair.server.trace);
    assert_eq!(trace.spawns.len(), 1);
    assert!(trace.logs.is_empty());
    let raw = pair.server.capture.lock().unwrap().clone();
    assert_eq_bytes_absent(&raw, b"session aborted");
}

#[test]
fn revoking_one_call_never_kills_or_writes_to_the_other() {
    let mut f1 = Fixture::new();
    let f2 = Fixture::new();
    let p1 = f1.profile(Service::Rexec);
    let c1 = f1.client().unwrap();
    let s1 = f1.server().unwrap();
    let args1 = rx_command_args("glenda", "rexec", &["sleep", "100"]);
    let one = spawn_pair_session(
        p1,
        c1,
        s1,
        &args1,
        "glenda",
        FakeOs::new("glenda", vec![ChildBehavior::hold(0)]),
    );
    let p2 = f2.profile_for("bob", BOB, Service::Rexec);
    let c2 = f2.client_bob().unwrap();
    let s2 = f2.server().unwrap();
    let args2 = rx_command_args("bob", "rexec", &["echo", "bob"]);
    let two = spawn_pair_session(
        p2,
        c2,
        s2,
        &args2,
        "bob",
        FakeOs::new("bob", vec![ChildBehavior::hold(5)]),
    );
    wait_for_child(&one.server);
    wait_for_child(&two.server);
    let child1 = one.server.children.lock().unwrap()[0].clone();
    let child2 = two.server.children.lock().unwrap()[0].clone();
    assert_ne!(child1.pid, child2.pid);
    f1.revoke_certs(&[leaf_ref()]);
    let (client1, stdout1, stderr1) = one.client.join().unwrap();
    let server1 = one.server.task.join().unwrap();
    assert!(server1.is_err());
    assert!(client1.is_err());
    assert!(stdout1.is_empty() && stderr1.is_empty());
    assert!(child1.killed());
    assert!(!child2.killed(), "revoking one call must not kill its independent peer");
    assert_eq!(two.server.children.lock().unwrap().len(), 1);
    child2.push_stdout(b"bob-ok".to_vec());
    child2.release(5);
    let (client2, stdout2, stderr2) = two.client.join().unwrap();
    let server2 = two.server.task.join().unwrap();
    assert_eq!(server2, Ok(5));
    assert_eq!(client2, Ok(5));
    assert_eq!(stdout2, b"bob-ok");
    assert_eq!(stderr2, b"");
    assert!(!child2.killed());
    assert_eq!(
        trace_snapshot(&two.server.trace).newns,
        ["bob"],
        "the surviving call keeps its own mapped account"
    );
}

#[test]
fn disconnect_before_after_cmd_never_replays() {
    // Disconnect before CMD.
    let f = Fixture::new();
    let profile = f.profile(Service::Rexec);
    let server = f.server().unwrap();
    let (server_io, mut client_io) = UnixStream::pair().unwrap();
    for stream in [&server_io, &client_io] {
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
    }
    let handles = spawn_production_server(
        profile,
        server,
        server_io,
        FakeOs::new("glenda", vec![ChildBehavior::hold(0)]),
    );
    let session =
        manual_client_handshake(f.client().unwrap(), &mut client_io, "rexec", "rexec", "glenda")
            .unwrap();
    drop(session);
    let _ = client_io.shutdown(std::net::Shutdown::Both);
    assert!(handles.task.join().unwrap().is_err());
    let trace = trace_snapshot(&handles.trace);
    assert!(trace.newns.is_empty());
    assert!(trace.spawns.is_empty());
    assert!(handles.children.lock().unwrap().is_empty());
    assert_eq!(trace.nolegacy, 0);

    // Disconnect during a running command: exact child is killed, no replay.
    let profile = f.profile(Service::Rexec);
    let server = f.server().unwrap();
    let (server_io, mut client_io) = UnixStream::pair().unwrap();
    for stream in [&server_io, &client_io] {
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
    }
    let handles = spawn_production_server(
        profile,
        server,
        server_io,
        FakeOs::new("glenda", vec![ChildBehavior::hold(0)]),
    );
    let session =
        manual_client_handshake(f.client().unwrap(), &mut client_io, "rexec", "rexec", "glenda")
            .unwrap();
    let reader = client_io.try_clone().unwrap();
    let writer = client_io.try_clone().unwrap();
    let (_crd, mut cwr) = session.sealed(reader, writer).split();
    exec::wire::put_one(&mut cwr, exec::wire::CMD, b"sleep 100").unwrap();
    cwr.flush().unwrap();
    wait_for_child(&handles);
    let child = handles.children.lock().unwrap()[0].clone();
    assert!(!child.killed());
    let _ = client_io.shutdown(std::net::Shutdown::Both);
    drop(cwr);
    assert!(handles.task.join().unwrap().is_err());
    let trace = trace_snapshot(&handles.trace);
    assert_eq!(trace.spawns.len(), 1, "disconnect must not replay the command");
    assert_eq!(trace.newns, ["glenda"]);
    assert!(child.killed());
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(handles.children.lock().unwrap().len(), 1);
    assert_eq!(trace_snapshot(&handles.trace).spawns.len(), 1);

    // Disconnect before EXIT: partial output is delivered, no EXIT/duplicate.
    let profile = f.profile(Service::Rexec);
    let server = f.server().unwrap();
    let (server_io, mut client_io) = UnixStream::pair().unwrap();
    for stream in [&server_io, &client_io] {
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
    }
    let handles = spawn_production_server(
        profile,
        server,
        server_io,
        FakeOs::new("glenda", vec![ChildBehavior::hold(0)]),
    );
    let session =
        manual_client_handshake(f.client().unwrap(), &mut client_io, "rexec", "rexec", "glenda")
            .unwrap();
    let reader = client_io.try_clone().unwrap();
    let writer = client_io.try_clone().unwrap();
    let (mut crd, mut cwr) = session.sealed(reader, writer).split();
    exec::wire::put_one(&mut cwr, exec::wire::CMD, b"sleep 100").unwrap();
    exec::wire::put_one(&mut cwr, exec::wire::STDIN_EOF, b"").unwrap();
    cwr.flush().unwrap();
    cwr.close_write().unwrap();
    wait_for_child(&handles);
    let child = handles.children.lock().unwrap()[0].clone();
    child.push_stdout(b"partial-before-exit".to_vec());
    let record = exec::wire::get(&mut crd).unwrap().unwrap();
    assert_eq!(record.0, exec::wire::STDOUT);
    assert_eq!(record.1, b"partial-before-exit");
    drop(cwr);
    drop(crd);
    let _ = client_io.shutdown(std::net::Shutdown::Both);
    drop(client_io);
    child.release(0);
    let _ = handles.task.join().unwrap();
    let trace = trace_snapshot(&handles.trace);
    assert_eq!(trace.spawns.len(), 1, "disconnect before EXIT must not replay");
    assert_eq!(handles.children.lock().unwrap().len(), 1);
    assert!(child.killed() || child.stdin_closed());
}

#[test]
fn old_noise_static_key_mask_anonymous_rejected_without_spawn() {
    let f = Fixture::new();
    let source = include_str!("../src/remote/exec.rs");
    assert!(!source.contains("r9mesh3"));
    assert!(!source.contains("dom=lab.r9"));
    // Legacy raw magic is rejected by the production server before any effect.
    let profile = f.profile(Service::Rexec);
    let server = f.server().unwrap();
    let args_ok = rx_command_args("glenda", "rexec", &["echo", "hi"]);
    let config = RxConfig::parse(&args_ok, "glenda").unwrap();
    assert_eq!(config.profile, "rexec");
    let (server_io, mut client_io) = UnixStream::pair().unwrap();
    for stream in [&server_io, &client_io] {
        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
    }
    let handles = spawn_production_server(
        profile,
        server,
        server_io,
        FakeOs::new("glenda", vec![ChildBehavior::immediate(0)]),
    );
    client_io.write_all(b"r9mesh3\0").unwrap();
    let _ = client_io.shutdown(std::net::Shutdown::Both);
    assert!(handles.task.join().unwrap().is_err());
    let trace = trace_snapshot(&handles.trace);
    assert!(trace.newns.is_empty());
    assert!(trace.spawns.is_empty());
    assert_eq!(trace.nolegacy, 0);

    // Legacy client/server selectors and anonymous credentials are rejected at
    // parse/load time before any socket or ns effect.
    let mut legacy = vec!["-k".to_string(), "dom=lab.r9".to_string()];
    legacy.push("net!127.0.0.1".into());
    legacy.push("echo".into());
    assert!(RxConfig::parse(&legacy, "glenda").is_err());
    for arg in [
        "node=peer",
        "mask=0x1",
        "key=secret",
        "profile=rexec dom=lab.r9",
        "profile=rexec user=bob",
        "profile=rexec extra",
    ] {
        let args = vec![
            "-l".to_string(),
            "glenda".to_string(),
            "-k".to_string(),
            arg.to_string(),
            "net!127.0.0.1".to_string(),
            "echo".to_string(),
        ];
        assert!(RxConfig::parse(&args, "glenda").is_err(), "legacy attr {arg}");
    }
    let server_base = vec![
        "dom=consumer.test".to_string(),
        "service=rexec".to_string(),
        "user=glenda".to_string(),
        format!("uid={WIDE}"),
        "profile=rexec".to_string(),
        "rpc=/mnt/factotum/rpc".to_string(),
        "publication=/tmp/pub".to_string(),
        "receipt=/tmp/ack".to_string(),
        format!("witness={}", "11".repeat(32)),
        format!("node_digest={}", "22".repeat(32)),
        "epoch_floor=1".to_string(),
    ];
    assert!(RexecConfig::parse(&server_base).is_ok());
    for legacy in [
        "crl=/tmp/crl",
        "required_groups=cpu_access",
        "factotum_rpc=/mnt/factotum/rpc",
        "mask=0x1",
        "$dom",
        "netdir",
    ] {
        let mut args = server_base.clone();
        args.push(legacy.to_string());
        assert!(RexecConfig::parse(&args).is_err(), "legacy server arg {legacy}");
    }
}

#[test]
fn rx_profile_client_and_rexec_server_reject_invalid_args_before_effect() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let target = format!("net!{}!{}", addr.ip(), addr.port());
    let args: Vec<String> = ["-e", "-k", "profile=rexec", target.as_str(), "echo"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut stdin = Cursor::new(Vec::new());
    let mut out = Vec::new();
    let mut err = Vec::new();
    let status = exec::cmd_rx(&args, &mut stdin, &mut out, &mut err);
    assert_eq!(status, 2);
    assert!(out.is_empty());
    assert!(!err.is_empty());
    std::thread::sleep(Duration::from_millis(30));
    assert!(listener.accept().is_err(), "invalid rx args must not dial");

    for invalid in [
        vec!["-l", "glenda", "-l", "glenda", "-k", "profile=rexec", target.as_str(), "echo"],
        vec!["-l", "glenda", "-k", "profile=rexec", "user=bob", target.as_str(), "echo"],
        vec!["-l", "glenda", "-k", "dom=lab.r9", target.as_str(), "echo"],
        vec!["-l", "glenda", target.as_str(), "echo"],
        vec!["-l"],
        vec!["-k"],
    ] {
        let args: Vec<String> = invalid.iter().map(|s| s.to_string()).collect();
        let mut err = Vec::new();
        let status = exec::cmd_rx(&args, &mut stdin, &mut out, &mut err);
        assert_eq!(status, 2, "invalid args {invalid:?}");
        assert!(out.is_empty());
    }
    // No -l: the default local claim must agree with -k user= before dialing.
    let local = meshsession::local_user();
    let other = if local == "glenda" { "bob" } else { "glenda" };
    let mismatch = vec![
        "-k".to_string(),
        format!("profile=rexec user={other}"),
        target.clone(),
        "echo".to_string(),
    ];
    let mut err = Vec::new();
    assert_eq!(exec::cmd_rx(&mismatch, &mut stdin, &mut out, &mut err), 2);
    assert!(out.is_empty());
    assert!(String::from_utf8_lossy(&err).contains("does not match"), "{err:?}");
    assert!(listener.accept().is_err());
    assert!(listener.accept().is_err());

    // Server strict config rejects legacy/missing/duplicate/unknown fields
    // before any process/file effect.
    let legacy = vec![
        "dom=consumer.test".to_string(),
        "service=rexec".to_string(),
        "user=glenda".to_string(),
        format!("uid={WIDE}"),
        "profile=rexec".to_string(),
        "rpc=/mnt/factotum/rpc".to_string(),
        "publication=/tmp/pub".to_string(),
        "receipt=/tmp/ack".to_string(),
        format!("witness={}", "11".repeat(32)),
        format!("node_digest={}", "22".repeat(32)),
        "epoch_floor=1".to_string(),
        "crl=/tmp/crl".to_string(),
    ];
    let mut err = Vec::new();
    assert_eq!(exec::cmd_rexexec(&legacy, &mut err), 2);
    assert!(err.is_empty(), "invalid server config must be silent");
    let parsed = RexecConfig::parse(&legacy[..legacy.len() - 1]).unwrap();
    assert_eq!(parsed.service, Service::Rexec);
    assert_eq!(parsed.user, "glenda");
    assert_eq!(parsed.uid, WIDE);
    assert_eq!(parsed.epoch_floor, 1);
    let profile = parsed.profile().unwrap();
    assert_eq!(profile.user, "glenda");
    assert_eq!(profile.uid, Uid::new(WIDE).unwrap());
    assert_eq!(profile.service, Service::Rexec);
}

struct MockChild {
    state: Arc<Mutex<MockChildState>>,
}

#[derive(Default)]
struct MockChildState {
    exited: bool,
    killed: bool,
    reaped: bool,
}

impl MockChild {
    fn new() -> (Self, Arc<Mutex<MockChildState>>) {
        let state = Arc::new(Mutex::new(MockChildState::default()));
        (Self { state: Arc::clone(&state) }, state)
    }
}

impl listen::ManagedChild for MockChild {
    fn reap_if_exited(&mut self) -> bool {
        let state = self.state.lock().unwrap();
        state.exited || state.reaped
    }
    fn kill(&mut self) {
        self.state.lock().unwrap().killed = true;
    }
    fn reap(&mut self) {
        self.state.lock().unwrap().reaped = true;
    }
}

#[test]
fn listener_caps_32_children_backpressures_reaps_and_policies_per_account() {
    let mut sup =
        listen::CallSupervisor::with_backpressure(listen::MAX_CALL_CHILDREN, Duration::from_millis(20));
    let now = Instant::now();
    let mut states = Vec::new();
    for _ in 0..listen::MAX_CALL_CHILDREN {
        let (child, state) = MockChild::new();
        assert!(matches!(
            sup.spawn(now, None, || Ok(child)),
            listen::SpawnResult::Spawned(_)
        ));
        states.push(state);
    }
    assert_eq!(sup.active(), 32);
    assert!(sup.at_cap());
    let mut called = false;
    assert!(matches!(
        sup.spawn(now, None, || {
            called = true;
            let (child, _) = MockChild::new();
            Ok(child)
        }),
        listen::SpawnResult::AtCapacity
    ));
    assert!(!called);
    assert!(matches!(
        sup.capacity(now),
        listen::Capacity::Backpressure(wait) if wait == Duration::from_millis(20)
    ));
    states[0].lock().unwrap().exited = true;
    assert_eq!(sup.reap(now), 1);
    assert_eq!(sup.active(), 31);
    assert!(matches!(sup.capacity(now), listen::Capacity::Ready));

    // A blocked rexec handshake child is killed, reaped, and timed out.
    let (blocked, blocked_state) = MockChild::new();
    let id = match sup.spawn(
        now,
        Some(listen::HandshakeWatch { timeout: Duration::from_millis(50), marker: None }),
        || Ok(blocked),
    ) {
        listen::SpawnResult::Spawned(id) => id,
        other => panic!("spawn failed: {other:?}"),
    };
    assert_eq!(sup.enforce_watchdog(now + Duration::from_millis(50)), vec![id]);
    assert!(blocked_state.lock().unwrap().killed && blocked_state.lock().unwrap().reaped);

    // Listener 17009 policy and distinct per-account addresses.
    assert!(listen::is_rexec_service("tcp", "tcp17009"));
    assert_eq!(
        listen::service_name("tcp", "127.0.0.1!17009\n").as_deref(),
        Some("tcp17009")
    );
    let addr_a: Vec<String> = ["tcp!127.0.0.1!17009", "rexexec"].iter().map(|s| s.to_string()).collect();
    let addr_b: Vec<String> = ["tcp!127.0.0.2!17009", "rexexec"].iter().map(|s| s.to_string()).collect();
    let a = listen::Listen1Opts::parse(&addr_a).unwrap();
    let b = listen::Listen1Opts::parse(&addr_b).unwrap();
    assert_ne!(a.address, b.address);
    let policy = listen::CallPolicy::for_service("tcp", "tcp17009", "/bin/service/tcp17009", None);
    assert!(policy.rexec);
    assert_eq!(policy.stderr, listen::CallStderr::Sink);

    let f = Fixture::new();
    let glenda = f.profile(Service::Rexec);
    let bob = f.profile_for("bob", BOB, Service::Rexec);
    assert_ne!(glenda.user, bob.user);
    assert_ne!(glenda.uid, bob.uid);
    let (accepted, client) =
        exchange(glenda, f.client().unwrap(), f.server().unwrap(), "rexec", "glenda", "glenda");
    assert!(accepted.is_ok() && client.is_ok());
    let (accepted, client) =
        exchange(bob, f.client_bob().unwrap(), f.server().unwrap(), "rexec", "bob", "bob");
    let accepted = accepted.unwrap();
    assert!(client.is_ok());
    assert_eq!(accepted.identity().user, "bob");
    assert_eq!(
        accepted.identity().mapped,
        Principal::User(pin().domain, Uid::new(BOB).unwrap())
    );
    let effective =
        IdSet64::decode_exact(&accepted.identity().effective_frame, GROUP_LIMITS).unwrap();
    assert!(effective.contains(CPU));
}

#[test]
fn listen_17009_execs_rexec_and_fd2_never_reaches_network() {
    assert!(listen::is_rexec_service("tcp", "tcp17009"));
    assert_eq!(
        listen::service_name("tcp", "127.0.0.1!17009\n").as_deref(),
        Some("tcp17009")
    );
    assert!(listen::CallPolicy::for_service("tcp", "tcp17009", "/bin/rexexec", None).rexec);
    let f = Fixture::new();
    let profile = f.profile(Service::Rexec);
    let client_resident = f.client().unwrap();
    let server_resident = f.server().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let args = rx_command_args("glenda", "rexec", &["echo", "tcp"]);
    let config = RxConfig::parse(&args, "glenda").unwrap();
    let os = FakeOs::new(
        "glenda",
        vec![ChildBehavior::immediate(9)
            .with_output(b"tcp-out".to_vec(), b"tcp-err-only-in-record".to_vec())],
    );
    let trace = Arc::clone(&os.trace);
    let children = Arc::clone(&os.children);
    let capture = Arc::new(Mutex::new(Vec::new()));
    let cap = Arc::clone(&capture);
    let mut os = os;
    let server_thread = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        let reader = stream.try_clone().unwrap();
        let interrupt = meshsession::segmented::InterruptHandle::tcp(&stream);
        let writer = TeeWriter { inner: stream.try_clone().unwrap(), capture: cap };
        let options = Options::timeout(Duration::from_secs(5)).with_interrupt(interrupt.clone());
        with_agent(server_resident, 91, |ctx| {
            let rpc = rpc_for(ctx, "glenda");
            exec::rexec_serve_profile_with_shutdown(
                &profile,
                reader,
                writer,
                rpc,
                &options,
                Some(interrupt.clone()),
                &mut os,
            )
        })
    });
    let tcp = TcpStream::connect(addr).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    tcp.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    let stdin: Box<dyn Read + Send> = Box::new(Cursor::new(b"tcp-input".to_vec()));
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let client_result = with_agent(client_resident, 37, |ctx| {
        let rpc = rpc_for(ctx, "glenda");
        let reader = tcp.try_clone().unwrap();
        exec::rx_with_profile(reader, tcp, rpc, &config, stdin, &mut stdout, &mut stderr)
    });
    let server_result = server_thread.join().unwrap();
    assert_eq!(server_result, Ok(9));
    assert_eq!(client_result, Ok(9));
    assert_eq!(stdout, b"tcp-out");
    assert_eq!(stderr, b"tcp-err-only-in-record");
    let trace = trace_snapshot(&trace);
    assert_eq!(trace.newns, ["glenda"]);
    assert_eq!(trace.spawns.len(), 1);
    let children = children.lock().unwrap().clone();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].stdin_bytes(), b"tcp-input");
    assert!(children[0].stdin_closed());
    let raw = capture.lock().unwrap().clone();
    assert_eq_bytes_absent(&raw, b"tcp-err-only-in-record");
    assert_eq_bytes_absent(&raw, b"rexec:");
}

#[test]
fn canonical_handshake_uses_max_33_17_1_50_fragments() {
    let msg1 = Body::new(Kind::Msg1, pattern(MAX_MSG1)).unwrap();
    let msg2 = Body::new(Kind::Msg2, pattern(MAX_MSG2)).unwrap();
    let done_data = [&[0x33u8; 32][..], &[0x44; 32], &[0x99; 16]].concat();
    let done = Body::new(Kind::ClientDone, done_data.clone()).unwrap();

    let (mut a, mut b) = UnixStream::pair().unwrap();
    for s in [&a, &b] {
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    }
    let expected_msg1 = pattern(MAX_MSG1);
    let server = std::thread::spawn(move || {
        let stop = AtomicBool::new(false);
        Exchange::new(&mut b, Instant::now() + Duration::from_secs(5), &stop)
            .raw_server(|aname, uname, msg1_seen| {
                assert_eq!((aname, uname), ("rexec", "glenda"));
                assert_eq!(&**msg1_seen, &expected_msg1[..]);
                Ok((Body::new(Kind::Msg2, pattern(MAX_MSG2)).unwrap(), ()))
            })
            .map(|(_, h0)| h0)
            .unwrap()
    });
    let counts = Arc::new(Mutex::new(Counts::default()));
    let rpc = FakeFactotum::client(
        "profile=rexec",
        msg1,
        msg2,
        done,
        Arc::clone(&counts),
    )
    .into_rpc();
    let client = dial_with(
        &mut a,
        rpc,
        "rexec",
        "rexec",
        "glenda",
        &Options::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    assert_eq!(&client.session_secret[..], &done_data[..32]);
    assert_eq!(&client.token[..], &done_data[32..64]);
    assert_eq!(client.peer, [0x99; 16]);
    let _h0 = server.join().unwrap();
    {
        let counts = counts.lock().unwrap();
        assert_eq!(counts.starts, 1);
        assert_eq!(counts.msg1_sent, 33);
        assert_eq!(counts.msg2_recv, 17);
        assert_eq!(counts.done_sent, 1);
    }

    let server_counts = Arc::new(Mutex::new(Counts::default()));
    let max_grant = meshsession::segmented::MAX_GRANT;
    let max_cred = MAX_SERVER_DONE - 80 - max_grant;
    let mut max_done_bytes = pattern(MAX_SERVER_DONE);
    {
        let grant = &mut max_done_bytes[80..80 + max_grant];
        grant[..8].copy_from_slice(b"R9GRANT\0");
        grant[8..12].copy_from_slice(&(max_grant as u32).to_le_bytes());
        grant[12] = 3;
        grant[13] = 0;
        grant[14..16].copy_from_slice(&7u16.to_le_bytes());
        grant[112..144].copy_from_slice(&pattern(80)[32..64]);
        let cred = &mut max_done_bytes[80 + max_grant..];
        cred[..8].copy_from_slice(b"R9CRED\0\0");
        cred[8..12].copy_from_slice(&(max_cred as u32).to_le_bytes());
        cred[12..16].copy_from_slice(&[2, 0, 0, 0]);
    }
    let max_server_done = Body::new(Kind::ServerDone, max_done_bytes).unwrap();
    let rpc = FakeFactotum::server(
        "profile=rexec",
        Body::new(Kind::Msg1, pattern(MAX_MSG1)).unwrap(),
        Body::new(Kind::Msg2, pattern(MAX_MSG2)).unwrap(),
        max_server_done,
        Arc::clone(&server_counts),
    )
    .into_rpc();
    let (reply, server_done) = rpc
        .server(
            "profile=rexec",
            &Body::new(Kind::Msg1, pattern(MAX_MSG1)).unwrap(),
        )
        .unwrap();
    assert_eq!(reply.len(), MAX_MSG2);
    assert_eq!(server_done.len(), MAX_SERVER_DONE);
    let counts = server_counts.lock().unwrap();
    assert_eq!(counts.msg1_recv, 33);
    assert_eq!(counts.msg2_sent, 17);
    assert_eq!(counts.done_sent, 50);
}

#[test]
fn blocked_io_watchdog_cleans_incomplete_state() {
    let f = Fixture::new();
    let profile = f.profile(Service::Rexec);

    // Blocked handshake read is interrupted by the deadline watchdog.
    let server = f.server().unwrap();
    let (server_io, client_io) = UnixStream::pair().unwrap();
    let mut client_io = client_io;
    client_io.write_all(b"r9mesh\0\0\x05\0re").unwrap();
    let profile_copy = profile.clone();
    let task = std::thread::spawn(move || {
        let mut io = server_io;
        with_agent(server, 91, |ctx| {
            let rpc = rpc_for(ctx, "glenda");
            let options = Options::new(
                Instant::now() + Duration::from_millis(120),
                meshsession::segmented::CancelToken::new(),
            )
            .with_interrupt(meshsession::segmented::InterruptHandle::unix(&io));
            profile_copy.accept_byte_session(&mut io, rpc, &options, || Ok("glenda".into()))
        })
    });
    let start = Instant::now();
    let result = task.join().unwrap();
    assert!(result.is_err(), "blocked handshake must time out");
    assert!(start.elapsed() < Duration::from_secs(2), "watchdog waited too long");
    let mut buf = [0u8; 1];
    assert!(matches!(client_io.read(&mut buf), Ok(0) | Err(_)));
    drop(client_io);

    // Cancellation before the exchange refuses promptly and calls no RPC.
    let rpc_calls = Arc::new(AtomicUsize::new(0));
    let rc = Arc::clone(&rpc_calls);
    let server = f.server().unwrap();
    let (mut server_io, _client_io) = UnixStream::pair().unwrap();
    let profile_copy = profile.clone();
    let result = with_agent(server, 91, |_ctx| {
        let rpc = meshsession::segmented::Rpc::new(
            move |_request: &[u8]| {
                rc.fetch_add(1, Ordering::SeqCst);
                Err("unexpected factotum rpc".to_string())
            },
            4096,
        )
        .unwrap();
        let cancel = meshsession::segmented::CancelToken::new();
        cancel.cancel();
        let options = Options::new(Instant::now() + Duration::from_secs(5), cancel);
        profile_copy.accept_byte_session(&mut server_io, rpc, &options, || Ok("glenda".into()))
    });
    assert!(result.is_err());
    assert_eq!(rpc_calls.load(Ordering::SeqCst), 0);

    // A fresh valid session works after timeouts/aborts: no incomplete state leaked.
    let (server, client) =
        exchange(profile, f.client().unwrap(), f.server().unwrap(), "rexec", "glenda", "glenda");
    assert!(server.is_ok() && client.is_ok());
}

