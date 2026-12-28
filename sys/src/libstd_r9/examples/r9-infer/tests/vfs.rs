use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use crypto::identity::Uid;
use r9_9p::{Msg, NOFID, ORDWR, OREAD, OWRITE, Qid, Stat, VERSION, read_message, stat_check};
use r9_infer::guardrail::{
    AuthTier, InferenceLimits, InferenceScope, PrincipalCapability, SealedPrincipalClaims,
    SealedTransportBridge,
};
use r9_infer::vfs::{DEFAULT_MAX_TOKENS, LlmServer};
use r9_rbac::PermMask;

const BRIDGE_KEY: [u8; 32] = [0x77; 32];

struct PipeState {
    data: VecDeque<u8>,
    closed: bool,
}

struct Pipe {
    state: Mutex<PipeState>,
    ready: Condvar,
}

impl Pipe {
    fn new() -> Arc<Pipe> {
        Arc::new(Pipe {
            state: Mutex::new(PipeState { data: VecDeque::new(), closed: false }),
            ready: Condvar::new(),
        })
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        self.ready.notify_all();
    }

    fn read_into(&self, buf: &mut [u8]) -> io::Result<usize> {
        let mut state = self.state.lock().unwrap();
        loop {
            if !state.data.is_empty() {
                let len = state.data.len().min(buf.len());
                for slot in &mut buf[..len] {
                    *slot = state.data.pop_front().unwrap();
                }
                return Ok(len);
            }
            if state.closed {
                return Ok(0);
            }
            state = self.ready.wait(state).unwrap();
        }
    }

    fn write_from(&self, buf: &[u8]) -> io::Result<usize> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"));
        }
        state.data.extend(buf.iter().copied());
        self.ready.notify_all();
        Ok(buf.len())
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_into(buf)
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_from(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct End {
    incoming: Arc<Pipe>,
    outgoing: Arc<Pipe>,
}

impl Read for End {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.incoming.read_into(buf)
    }
}

impl Write for End {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.outgoing.write_from(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Client {
    conn: End,
    msize: usize,
    tag: u16,
}

impl Client {
    fn new(conn: End) -> Client {
        Client { conn, msize: 64 * 1024, tag: 0 }
    }

    fn call(&mut self, message: Msg) -> Msg {
        self.tag = self.tag.wrapping_add(1);
        let bytes = message.to_vec().expect("message encodes");
        self.conn.write_all(&bytes).expect("write request");
        self.conn.flush().expect("flush");
        let reply = read_message(&mut self.conn, self.msize).expect("read reply").expect("a reply");
        let (message, used) = Msg::decode(&reply).expect("reply decodes");
        assert_eq!(used, reply.len());
        message
    }

    fn close(&mut self) {
        self.conn.outgoing.close();
    }

    fn version(&mut self) {
        match self.call(Msg::Tversion { tag: 0, msize: 64 * 1024, version: VERSION.to_vec() }) {
            Msg::Rversion { msize, version, .. } => {
                assert_eq!(version, VERSION);
                self.msize = msize as usize;
            }
            other => panic!("expected Rversion, got {other:?}"),
        }
    }

    fn attach_reply(&mut self, fid: u32, uname: &str) -> Msg {
        self.call(Msg::Tattach {
            tag: 0,
            fid,
            afid: NOFID,
            uname: uname.as_bytes().to_vec(),
            aname: Vec::new(),
        })
    }

    fn attach(&mut self, fid: u32) {
        match self.attach_reply(fid, "glenda") {
            Msg::Rattach { .. } => {}
            other => panic!("expected Rattach, got {other:?}"),
        }
    }

    fn walk(&mut self, fid: u32, newfid: u32, names: &[&str]) -> Vec<Qid> {
        let wname = names.iter().map(|name| name.as_bytes().to_vec()).collect();
        match self.call(Msg::Twalk { tag: 0, fid, newfid, wname }) {
            Msg::Rwalk { wqid, .. } => wqid,
            other => panic!("expected Rwalk, got {other:?}"),
        }
    }

    fn open(&mut self, fid: u32, mode: u8) -> Qid {
        match self.call(Msg::Topen { tag: 0, fid, mode }) {
            Msg::Ropen { qid, .. } => qid,
            other => panic!("expected Ropen, got {other:?}"),
        }
    }

    fn write(&mut self, fid: u32, data: &[u8]) -> u32 {
        match self.call(Msg::Twrite { tag: 0, fid, offset: 0, data: data.to_vec() }) {
            Msg::Rwrite { count, .. } => count,
            other => panic!("expected Rwrite, got {other:?}"),
        }
    }

    fn read(&mut self, fid: u32, offset: i64, count: u32) -> Vec<u8> {
        match self.call(Msg::Tread { tag: 0, fid, offset, count }) {
            Msg::Rread { data, .. } => data,
            other => panic!("expected Rread, got {other:?}"),
        }
    }

    fn stat(&mut self, fid: u32) -> Stat {
        match self.call(Msg::Tstat { tag: 0, fid }) {
            Msg::Rstat { stat, .. } => {
                assert!(stat_check(&stat));
                Stat::decode(&stat).expect("stat decodes").0
            }
            other => panic!("expected Rstat, got {other:?}"),
        }
    }

    fn clunk(&mut self, fid: u32) {
        match self.call(Msg::Tclunk { tag: 0, fid }) {
            Msg::Rclunk { .. } => {}
            other => panic!("expected Rclunk, got {other:?}"),
        }
    }

    fn write_error(&mut self, fid: u32) -> String {
        match self.call(Msg::Twrite { tag: 0xffff, fid, offset: 0, data: b"x".to_vec() }) {
            Msg::Rwrite { .. } => panic!("write on a clunked fid must fail"),
            Msg::Rerror { ename, .. } => String::from_utf8_lossy(&ename).into_owned(),
            other => panic!("unexpected {other:?}"),
        }
    }
}

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn claims(
    auth_tier: AuthTier,
    provider_slot: u16,
    principal_uid: Option<Uid>,
    mapped_uid: Option<Uid>,
    policy_seq: u64,
    perms: PermMask,
    scope: InferenceScope,
) -> SealedPrincipalClaims {
    SealedPrincipalClaims {
        provider_slot,
        auth_tier,
        principal_uid,
        mapped_uid,
        policy_seq,
        scope_id: 7,
        perm_mask: perms.0,
        scope,
    }
}

fn member_claims(
    uid_value: u64,
    policy_seq: u64,
    perms: PermMask,
    scope: InferenceScope,
) -> SealedPrincipalClaims {
    claims(
        AuthTier::DomainMember,
        0,
        Some(uid(uid_value)),
        Some(uid(uid_value)),
        policy_seq,
        perms,
        scope,
    )
}

fn admin_perms() -> PermMask {
    PermMask::READ
        .union(PermMask::WALK)
        .union(PermMask::STREAM)
        .union(PermMask::DELEGATE)
}

fn member_cap(bridge: &SealedTransportBridge, uid_value: u64, policy_seq: u64) -> PrincipalCapability {
    bridge
        .issue(member_claims(uid_value, policy_seq, admin_perms(), InferenceScope::RemoteLlm))
        .expect("valid member capability")
}

fn anon_cap(bridge: &SealedTransportBridge) -> PrincipalCapability {
    bridge
        .issue(claims(
            AuthTier::Anonymous,
            0,
            None,
            None,
            1,
            PermMask::READ.union(PermMask::STREAM),
            InferenceScope::RemoteLlm,
        ))
        .expect("valid anonymous capability")
}

fn root_names(client: &mut Client) -> Vec<String> {
    client.walk(0, 20, &[]);
    client.open(20, OREAD);
    let listing = client.read(20, 0, 8192);
    let mut at = 0usize;
    let mut names = Vec::new();
    while at < listing.len() {
        let (stat, used) = Stat::decode(&listing[at..]).expect("directory stat");
        names.push(String::from_utf8_lossy(&stat.name).into_owned());
        at += used;
    }
    client.clunk(20);
    names
}

#[test]
fn llm_namespace_serves_a_conversation() {
    let bridge = SealedTransportBridge::new(BRIDGE_KEY);
    let admin = member_cap(&bridge, 1000, 1);
    let solo = {
        let mut server = LlmServer::demo()
            .unwrap()
            .with_guardrails(BRIDGE_KEY, InferenceLimits::default());
        server
            .submit_prompt(Some(&admin), "chat", b"hello", DEFAULT_MAX_TOKENS)
            .unwrap();
        server.session_output(Some(&admin), "chat").unwrap().to_vec()
    };
    assert!(!solo.is_empty());

    let client_to_server = Pipe::new();
    let server_to_client = Pipe::new();
    let server_side =
        End { incoming: Arc::clone(&client_to_server), outgoing: Arc::clone(&server_to_client) };
    let client_side =
        End { incoming: Arc::clone(&server_to_client), outgoing: Arc::clone(&client_to_server) };
    let server_thread = thread::spawn(move || {
        let mut server = LlmServer::demo()
            .unwrap()
            .with_guardrails(BRIDGE_KEY, InferenceLimits::default());
        server.bind_capability(admin);
        let mut side = server_side;
        let result = r9_9p::serve(&mut side, &mut server);
        (result, server.session_count())
    });

    let mut client = Client::new(client_side);
    client.version();
    client.attach(0);

    // The root lists the control files.
    client.walk(0, 20, &[]);
    client.open(20, OREAD);
    let listing = client.read(20, 0, 8192);
    let mut at = 0usize;
    let mut names = Vec::new();
    while at < listing.len() {
        let (stat, used) = Stat::decode(&listing[at..]).expect("directory stat");
        names.push(String::from_utf8_lossy(&stat.name).into_owned());
        at += used;
    }
    assert_eq!(names, vec!["ctl", "status", "models"]);
    client.clunk(20);

    // A walk to an unknown root name creates a session directory.
    let session_qid = client.walk(0, 1, &["chat"]);
    assert_eq!(session_qid.len(), 1);
    assert!(session_qid[0].is_dir());
    client.walk(1, 2, &["prompt"]);
    client.open(2, ORDWR);
    assert_eq!(client.write(2, b"hello"), 5);
    assert_eq!(client.read(2, 0, 16), b"hello");
    assert_eq!(client.stat(2).length, 5);

    client.walk(1, 3, &["output"]);
    let output_qid = client.open(3, OREAD);
    let output = client.read(3, 0, 8192);
    assert_eq!(output, solo);
    assert_eq!(output_qid.vers as usize, output.len());
    assert_eq!(client.stat(3).length, output.len() as i64);
    assert_eq!(client.read(3, 0, 2), output[..2]);
    assert_eq!(client.read(3, 2, 8192), output[2..]);
    client.clunk(3);

    // The session ctl narrows the next turn to two tokens.
    client.walk(1, 4, &["ctl"]);
    client.open(4, ORDWR);
    assert_eq!(client.write(4, b"max_tokens 2\n"), 13);
    let ctl = client.read(4, 0, 4096);
    assert!(String::from_utf8_lossy(&ctl).contains("max_tokens 2"));
    client.clunk(4);
    client.clunk(2);

    client.walk(1, 11, &["prompt"]);
    client.open(11, OWRITE);
    assert_eq!(client.write(11, b"hello"), 5);
    client.clunk(11);
    client.walk(1, 12, &["output"]);
    client.open(12, OREAD);
    assert_eq!(client.read(12, 0, 8192).len(), 2);
    client.clunk(12);

    // The root ctl reports the loaded model, changes defaults, and status
    // reflects both.
    client.walk(0, 5, &["ctl"]);
    client.open(5, ORDWR);
    let usage = client.read(5, 0, 4096);
    assert!(String::from_utf8_lossy(&usage).contains("stages"));
    assert_eq!(client.write(5, b"stages 2\ntemperature 0\nmax_tokens 4\n"), 36);
    client.clunk(5);

    client.walk(0, 6, &["models"]);
    client.open(6, OREAD);
    let models = client.read(6, 0, 4096);
    assert!(String::from_utf8_lossy(&models).starts_with("demo"));
    client.clunk(6);

    client.walk(0, 7, &["status"]);
    client.open(7, OREAD);
    let status = client.read(7, 0, 8192);
    let status = String::from_utf8_lossy(&status);
    assert!(status.contains("layers=2"));
    assert!(status.contains("stages: 2"));
    assert!(status.contains("sessions: 1"));
    client.clunk(7);

    // A second session is independent.
    client.walk(0, 8, &["other"]);
    client.walk(8, 9, &["prompt"]);
    client.open(9, OWRITE);
    client.write(9, b"bye");
    client.walk(8, 10, &["output"]);
    client.open(10, OREAD);
    let other = client.read(10, 0, 8192);
    assert!(!other.is_empty());
    assert_ne!(other, solo);
    client.clunk(9);
    client.clunk(10);
    client.clunk(8);

    assert!(client.write_error(2).contains("unknown fid"));

    client.clunk(1);
    client.clunk(0);
    client_to_server.close();
    let (result, sessions) = server_thread.join().expect("server thread");
    assert!(result.is_ok());
    assert_eq!(sessions, 2);
}


fn spawn_guarded_server<F>(configure: F) -> (Client, thread::JoinHandle<(std::io::Result<()>, LlmServer)>)
where
    F: FnOnce(&mut LlmServer) + Send + 'static,
{
    let client_to_server = Pipe::new();
    let server_to_client = Pipe::new();
    let server_side =
        End { incoming: Arc::clone(&client_to_server), outgoing: Arc::clone(&server_to_client) };
    let client_side =
        End { incoming: Arc::clone(&server_to_client), outgoing: Arc::clone(&client_to_server) };
    let server_thread = thread::spawn(move || {
        let mut server = LlmServer::demo()
            .unwrap()
            .with_guardrails(BRIDGE_KEY, InferenceLimits::default());
        configure(&mut server);
        let mut side = server_side;
        let result = r9_9p::serve(&mut side, &mut server);
        (result, server)
    });
    let client = Client::new(client_side);
    (client, server_thread)
}

#[test]
fn llm_vfs_fails_closed_without_bridge_or_verified_capability() {
    // No bridge configured: attach fails closed, even with a synthetic uname.
    let client_to_server = Pipe::new();
    let server_to_client = Pipe::new();
    let server_side =
        End { incoming: Arc::clone(&client_to_server), outgoing: Arc::clone(&server_to_client) };
    let client_side =
        End { incoming: Arc::clone(&server_to_client), outgoing: Arc::clone(&client_to_server) };
    let no_bridge = thread::spawn(move || {
        let mut server = LlmServer::demo().unwrap();
        let mut side = server_side;
        let _ = r9_9p::serve(&mut side, &mut server);
        server
    });
    let mut client = Client::new(client_side);
    client.version();
    match client.attach_reply(0, "root") {
        Msg::Rerror { ename, .. } => {
            let text = String::from_utf8_lossy(&ename);
            assert!(text.contains("permission denied"), "{text}");
        }
        other => panic!("attach without bridge must fail closed, got {other:?}"),
    }
    client.close();
    client_to_server.close();
    let server = no_bridge.join().unwrap();
    assert_eq!(server.session_count(), 0);

    // Bridge configured but no capability bound: same fail-closed result.
    let (mut client, server_thread) = spawn_guarded_server(|_server| {});
    client.version();
    match client.attach_reply(0, "glenda") {
        Msg::Rerror { ename, .. } => {
            let text = String::from_utf8_lossy(&ename);
            assert!(text.contains("permission denied"), "{text}");
        }
        other => panic!("attach without capability must fail closed, got {other:?}"),
    }
    client.close();
    let (result, server) = server_thread.join().unwrap();
    assert!(result.is_ok());
    assert_eq!(server.session_count(), 0);

    // A capability minted under another bridge key is rejected.
    let other_bridge = SealedTransportBridge::new([0x11; 32]);
    let foreign = member_cap(&other_bridge, 1000, 1);
    let (mut client, server_thread) = spawn_guarded_server(move |server| {
        server.bind_capability(foreign);
    });
    client.version();
    match client.attach_reply(0, "root") {
        Msg::Rerror { ename, .. } => {
            let text = String::from_utf8_lossy(&ename);
            assert!(text.contains("permission denied"), "{text}");
        }
        other => panic!("foreign bridge capability must fail closed, got {other:?}"),
    }
    client.close();
    let (result, server) = server_thread.join().unwrap();
    assert!(result.is_ok());
    assert_eq!(server.session_count(), 0);

    // ExportedGpu capability is outside the remote /mnt/llm scope.
    let bridge = SealedTransportBridge::new(BRIDGE_KEY);
    let gpu = bridge
        .issue(member_claims(1000, 1, admin_perms(), InferenceScope::ExportedGpu))
        .unwrap();
    let mut server = LlmServer::demo()
        .unwrap()
        .with_guardrails(BRIDGE_KEY, InferenceLimits::default());
    server.bind_capability(gpu);
    assert_eq!(
        server.create_session(Some(&gpu), "gpu"),
        Err("permission denied: scope".to_owned())
    );
    assert_eq!(
        server.submit_prompt(Some(&gpu), "gpu", b"hi", 1),
        Err("permission denied: scope".to_owned())
    );
    assert_eq!(server.session_output(Some(&gpu), "gpu"), None);
}

#[test]
fn llm_vfs_ignores_uname_and_isolates_foreign_sessions() {
    let bridge = SealedTransportBridge::new(BRIDGE_KEY);
    let admin = member_cap(&bridge, 1000, 1);
    let anon = anon_cap(&bridge);
    let secret_output = {
        let mut prepare = LlmServer::demo()
            .unwrap()
            .with_guardrails(BRIDGE_KEY, InferenceLimits::default());
        prepare
            .submit_prompt(Some(&admin), "secret", b"private", DEFAULT_MAX_TOKENS)
            .unwrap();
        prepare.session_output(Some(&admin), "secret").unwrap().to_vec()
    };
    assert!(!secret_output.is_empty());

    let (mut client, server_thread) = spawn_guarded_server(move |server| {
        // Seed an admin-owned session, then bind the anonymous principal.
        server
            .submit_prompt(Some(&admin), "secret", b"private", DEFAULT_MAX_TOKENS)
            .unwrap();
        server.bind_capability(anon);
    });
    client.version();
    // `uname=root` is ignored; identity and permissions come from the bound
    // anonymous capability.
    match client.attach_reply(0, "root") {
        Msg::Rattach { .. } => {}
        other => panic!("anonymous capability can attach with READ, got {other:?}"),
    }
    assert_eq!(root_names(&mut client), vec!["ctl", "status", "models"]);

    // Anonymous session output does not expose the admin session of the same
    // name; walking creates an isolated anonymous session.
    let session_qid = client.walk(0, 1, &["secret"]);
    assert_eq!(session_qid.len(), 1);
    assert!(session_qid[0].is_dir());
    client.walk(1, 2, &["output"]);
    client.open(2, OREAD);
    assert!(client.read(2, 0, 8192).is_empty());
    client.clunk(2);
    client.clunk(1);

    // `uname=root` cannot load or reset the model without DELEGATE capability.
    client.walk(0, 3, &["ctl"]);
    client.open(3, ORDWR);
    match client.call(Msg::Twrite {
        tag: 0,
        fid: 3,
        offset: 0,
        data: b"demo\n".to_vec(),
    }) {
        Msg::Rerror { ename, .. } => {
            let text = String::from_utf8_lossy(&ename);
            assert!(text.contains("permission denied"), "{text}");
        }
        other => panic!("anonymous model control must fail, got {other:?}"),
    }
    client.close();
    let (result, server) = server_thread.join().unwrap();
    assert!(result.is_ok());
    assert_eq!(server.session_count(), 2, "admin + isolated anonymous session");
}

#[test]
fn llm_vfs_bounds_sessions_and_fences_stale_policy() {
    let bridge = SealedTransportBridge::new(BRIDGE_KEY);
    let admin = member_cap(&bridge, 1000, 1);
    let limits = InferenceLimits {
        max_sessions_total: 1,
        max_sessions_per_principal: 1,
        max_principals: 2,
        ..InferenceLimits::default()
    };
    let mut server = LlmServer::demo()
        .unwrap()
        .with_guardrails(BRIDGE_KEY, limits);
    server.create_session(Some(&admin), "one").unwrap();
    assert_eq!(
        server.create_session(Some(&admin), "two"),
        Err("session limit exceeded".to_owned())
    );
    server
        .submit_prompt(Some(&admin), "one", b"hi", 1)
        .unwrap();
    assert_eq!(server.session_count(), 1);

    let newer = member_cap(&bridge, 1000, 2);
    server
        .submit_prompt(Some(&newer), "one", b"hi", 1)
        .unwrap();
    assert_eq!(
        server.submit_prompt(Some(&admin), "one", b"hi", 1),
        Err("stale policy sequence".to_owned())
    );
    assert_eq!(server.session_output(Some(&admin), "one"), None);
    assert!(server.session_output(Some(&newer), "one").is_some());
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[test]
fn serve_cli_accepts_remote_capability_wire_and_rejects_exported_gpu_scope() {
    let bridge = SealedTransportBridge::new(BRIDGE_KEY);
    let remote = member_cap(&bridge, 1000, 1);
    let gpu = bridge
        .issue(member_claims(4000, 1, admin_perms(), InferenceScope::ExportedGpu))
        .expect("exported gpu capability");
    for (capability, allowed) in [(remote, true), (gpu, false)] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_r9-infer"))
            .args([
                "--serve",
                "--demo",
                "--bridge-key",
                &hex_bytes(&BRIDGE_KEY),
                "--capability",
                &hex_bytes(&capability.to_bytes()),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn r9-infer --serve");
        let mut stdin = child.stdin.take().expect("child stdin");
        let mut stdout = child.stdout.take().expect("child stdout");
        let send = |stdin: &mut std::process::ChildStdin, message: Msg| {
            let bytes = message.to_vec().expect("request encodes");
            stdin.write_all(&bytes).expect("write request");
            stdin.flush().expect("flush request");
        };
        let receive = |stdout: &mut std::process::ChildStdout| {
            let bytes = read_message(stdout, 64 * 1024)
                .expect("read reply frame")
                .expect("reply frame");
            Msg::decode(&bytes).expect("reply decodes").0
        };
        send(
            &mut stdin,
            Msg::Tversion { tag: 0, msize: 64 * 1024, version: VERSION.to_vec() },
        );
        assert!(matches!(receive(&mut stdout), Msg::Rversion { .. }));
        send(
            &mut stdin,
            Msg::Tattach {
                tag: 0,
                fid: 0,
                afid: NOFID,
                uname: b"root".to_vec(),
                aname: Vec::new(),
            },
        );
        let reply = receive(&mut stdout);
        if allowed {
            assert!(matches!(reply, Msg::Rattach { .. }), "remote capability attaches");
            send(
                &mut stdin,
                Msg::Twalk {
                    tag: 0,
                    fid: 0,
                    newfid: 1,
                    wname: vec![b"cli-session".to_vec()],
                },
            );
            match receive(&mut stdout) {
                Msg::Rwalk { wqid, .. } => {
                    assert_eq!(wqid.len(), 1, "the session directory walks to one qid");
                }
                other => panic!("remote capability creates a session: {other:?}"),
            }
            send(&mut stdin, Msg::Tclunk { tag: 0, fid: 1 });
            let _ = receive(&mut stdout);
            send(&mut stdin, Msg::Tclunk { tag: 0, fid: 0 });
            let _ = receive(&mut stdout);
        } else {
            match reply {
                Msg::Rerror { ename, .. } => {
                    let text = String::from_utf8_lossy(&ename);
                    assert!(text.contains("permission denied") && text.contains("scope"), "{text}");
                }
                other => panic!("exported gpu scope must fail closed, got {other:?}"),
            }
        }
        drop(stdin);
        let _ = child.kill();
        let _ = child.wait();
    }
}


#[test]
fn serve_cli_fails_closed_without_an_authentic_capability() {
    let bridge = SealedTransportBridge::new(BRIDGE_KEY);
    let remote = member_cap(&bridge, 1000, 1);
    let key = hex_bytes(&BRIDGE_KEY);
    let mut tampered = remote.to_bytes();
    tampered[47] ^= 0x80;
    let wrong_key = hex_bytes(&[0x11; 32]);
    for (args, expected) in [
        (
            vec![
                "--serve".to_string(),
                "--demo".to_string(),
                "--bridge-key".to_string(),
                key.clone(),
            ],
            "requires --bridge-key and --capability",
        ),
        (
            vec![
                "--serve".to_string(),
                "--demo".to_string(),
                "--bridge-key".to_string(),
                key.clone(),
                "--capability".to_string(),
                hex_bytes(&tampered),
            ],
            "invalid capability",
        ),
        (
            vec![
                "--serve".to_string(),
                "--demo".to_string(),
                "--bridge-key".to_string(),
                wrong_key,
                "--capability".to_string(),
                hex_bytes(&remote.to_bytes()),
            ],
            "invalid capability",
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_r9-infer"))
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .expect("spawn r9-infer --serve");
        assert!(!output.status.success(), "invalid serve arguments must fail closed");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "stderr did not contain {expected:?}: {stderr}");
    }
}
