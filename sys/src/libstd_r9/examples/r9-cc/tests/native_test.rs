#![cfg(unix)]

//! Host tests for the native RON/gob minimega cc agent, using a mock
//! executor and real Unix-socket byte streams.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use r9_cc::native::{
    AGENT_OS, AGENT_VERSION, ExecPlan, NativeAgent, NativeChild, NativeConfig, NativeExecutor,
};
use r9_cc::ron::{
    Client, Command, ConnTest, File as RonFile, MESSAGE_CLIENT, MESSAGE_COMMAND, MESSAGE_FILE,
    Message, Response,
};
use r9_cc::ron_gob::{GobDecoder, GobEncoder};
use r9_cc::sha256::sha256_hex;

static NEXT: AtomicU64 = AtomicU64::new(0);

fn temp_root(tag: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("r9-cc-native-{tag}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("temp root");
    root
}

fn write_executable(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).unwrap();
}

fn test_config(_root: &Path, search_path: String) -> NativeConfig {
    NativeConfig {
        uuid: String::new(),
        arch: "aarch64".to_owned(),
        os: AGENT_OS.to_owned(),
        version: AGENT_VERSION.to_owned(),
        hostname: "cpu01".to_owned(),
        ips: vec!["10.0.0.1".to_owned()],
        macs: vec!["02:00:00:00:00:01".to_owned()],
        capabilities: vec!["exec".to_owned(), "files".to_owned()],
        tags: BTreeMap::new(),
        search_path: Some(search_path),
        heartbeat_interval: Duration::from_secs(5),
        file_idle_timeout: Duration::from_secs(2),
        poll_interval: Duration::from_millis(2),
    }
}

// ---------------------------------------------------------------------------
// Mock executor
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct MockSpec {
    code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stay_running: bool,
    kill_code: i32,
    exit_slot: Option<Arc<Mutex<Option<i32>>>>,
}

impl MockSpec {
    fn immediate(code: i32, stdout: &[u8], stderr: &[u8]) -> Self {
        Self {
            code,
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
            stay_running: false,
            kill_code: 137,
            exit_slot: None,
        }
    }

    fn running(kill_code: i32) -> Self {
        Self {
            code: 0,
            stdout: Vec::new(),
            stderr: Vec::new(),
            stay_running: true,
            kill_code,
            exit_slot: None,
        }
    }

    fn running_with_slot(kill_code: i32, slot: Arc<Mutex<Option<i32>>>) -> Self {
        Self {
            code: 0,
            stdout: Vec::new(),
            stderr: Vec::new(),
            stay_running: true,
            kill_code,
            exit_slot: Some(slot),
        }
    }
}

struct MockInner {
    plans: Mutex<Vec<ExecPlan>>,
    specs: Mutex<VecDeque<MockSpec>>,
    kills: Arc<Mutex<Vec<u32>>>,
    pids: Mutex<Vec<u32>>,
    next_pid: AtomicU32,
}

#[derive(Clone)]
struct MockExecutor {
    inner: Arc<MockInner>,
}

impl MockExecutor {
    fn new() -> Self {
        Self {
            inner: Arc::new(MockInner {
                plans: Mutex::new(Vec::new()),
                specs: Mutex::new(VecDeque::new()),
                kills: Arc::new(Mutex::new(Vec::new())),
                pids: Mutex::new(Vec::new()),
                next_pid: AtomicU32::new(1000),
            }),
        }
    }

    fn push(&self, spec: MockSpec) {
        self.inner.specs.lock().unwrap().push_back(spec);
    }

    fn plans(&self) -> Vec<ExecPlan> {
        self.inner.plans.lock().unwrap().clone()
    }

    fn kills(&self) -> Vec<u32> {
        self.inner.kills.lock().unwrap().clone()
    }

    fn pids(&self) -> Vec<u32> {
        self.inner.pids.lock().unwrap().clone()
    }
}

struct MockChild {
    pid: u32,
    exit: Arc<Mutex<Option<i32>>>,
    kill_code: i32,
    kills: Arc<Mutex<Vec<u32>>>,
    stdout: Option<Box<dyn Read + Send>>,
    stderr: Option<Box<dyn Read + Send>>,
}

impl NativeChild for MockChild {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn try_wait(&mut self) -> io::Result<Option<i32>> {
        Ok(*self.exit.lock().unwrap())
    }

    fn kill(&mut self) -> io::Result<()> {
        self.kills.lock().unwrap().push(self.pid);
        let mut exit = self.exit.lock().unwrap();
        if exit.is_none() {
            *exit = Some(self.kill_code);
        }
        Ok(())
    }

    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.stdout.take()
    }

    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        self.stderr.take()
    }
}

impl NativeExecutor for MockExecutor {
    fn spawn(&self, plan: &ExecPlan) -> io::Result<Box<dyn NativeChild>> {
        self.inner.plans.lock().unwrap().push(plan.clone());
        let spec = self
            .inner
            .specs
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| MockSpec::immediate(0, b"", b""));
        let pid = self.inner.next_pid.fetch_add(1, Ordering::SeqCst);
        self.inner.pids.lock().unwrap().push(pid);
        let exit = match spec.exit_slot {
            Some(slot) => slot,
            None => Arc::new(Mutex::new(if spec.stay_running { None } else { Some(spec.code) })),
        };
        let stdout = if plan.background {
            None
        } else {
            Some(Box::new(Cursor::new(spec.stdout)) as Box<dyn Read + Send>)
        };
        let stderr = if plan.background {
            None
        } else {
            Some(Box::new(Cursor::new(spec.stderr)) as Box<dyn Read + Send>)
        };
        Ok(Box::new(MockChild {
            pid,
            exit,
            kill_code: spec.kill_code,
            kills: self.inner.kills.clone(),
            stdout,
            stderr,
        }))
    }
}

// ---------------------------------------------------------------------------
// Mock server peer
// ---------------------------------------------------------------------------

struct Peer {
    reader: UnixStream,
    writer: UnixStream,
    enc: Option<GobEncoder<UnixStream>>,
    dec: Option<GobDecoder<UnixStream>>,
}

impl Peer {
    fn new(stream: UnixStream) -> Self {
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
        let reader = stream.try_clone().unwrap();
        let writer = stream.try_clone().unwrap();
        reader.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        writer.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
        Self { reader, writer, enc: None, dec: None }
    }

    fn accept_ron(&mut self) {
        let mut magic = [0u8; 3];
        self.reader.read_exact(&mut magic).unwrap();
        assert_eq!(&magic, b"RON");
        self.writer.write_all(b"RON").unwrap();
        self.writer.flush().unwrap();
        let reader = self.reader.try_clone().unwrap();
        let writer = self.writer.try_clone().unwrap();
        reader.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        writer.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
        self.dec = Some(GobDecoder::new(reader));
        self.enc = Some(GobEncoder::new(writer));
    }

    fn send(&mut self, msg: &Message) {
        self.enc.as_mut().unwrap().encode_message(msg).expect("peer encode");
    }

    fn recv(&mut self) -> Message {
        self.dec.as_mut().unwrap().decode_message().expect("peer decode")
    }

    fn send_raw(&mut self, bytes: &[u8]) {
        self.writer.write_all(bytes).unwrap();
        self.writer.flush().unwrap();
    }
}

fn spawn_guest(
    agent: Arc<NativeAgent<MockExecutor>>,
    stream: UnixStream,
) -> thread::JoinHandle<io::Result<()>> {
    let reader = stream.try_clone().unwrap();
    let writer = stream.try_clone().unwrap();
    thread::spawn(move || agent.run_connection(reader, writer))
}

fn guest_handshake(peer: &mut Peer, ack_uuid: &str, ack_version: &str) -> Message {
    peer.accept_ron();
    let handshake = peer.recv();
    assert_eq!(handshake.msg_type, MESSAGE_CLIENT);
    assert_eq!(handshake.version, "v1");
    let client = handshake.client.as_ref().expect("handshake client");
    assert!(client.responses.is_empty(), "handshake carries no responses");
    let mut ack = handshake.clone();
    ack.uuid = ack_uuid.to_owned();
    if let Some(client) = ack.client.as_mut() {
        client.uuid = ack_uuid.to_owned();
    }
    ack.version = ack_version.to_owned();
    peer.send(&ack);
    handshake
}

fn command_message(commands: Vec<Command>) -> Message {
    let mut map = BTreeMap::new();
    for command in commands {
        map.insert(command.id, command);
    }
    Message { msg_type: MESSAGE_COMMAND, commands: map, ..Message::default() }
}

fn expect_heartbeat(peer: &mut Peer) -> Client {
    let msg = peer.recv();
    assert_eq!(msg.msg_type, MESSAGE_CLIENT, "expected heartbeat, got type {}", msg.msg_type);
    msg.client.expect("heartbeat client")
}

fn collect_responses(peer: &mut Peer, expected: usize) -> Vec<Response> {
    let mut responses = Vec::new();
    while responses.len() < expected {
        let client = expect_heartbeat(peer);
        responses.extend(client.responses);
    }
    responses
}

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        thread::sleep(Duration::from_millis(5));
    }
    predicate()
}

fn basic_agent(
    root: &Path,
    config: NativeConfig,
) -> (Arc<NativeAgent<MockExecutor>>, MockExecutor) {
    let executor = MockExecutor::new();
    let agent = Arc::new(NativeAgent::with_config(root.to_path_buf(), executor.clone(), config));
    (agent, executor)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn handshake_ack_adopts_uuid_and_reports_metadata() {
    let root = temp_root("handshake");
    let bin = root.join("bin");
    write_executable(&bin.join("echo"), b"#!/bin/sh\n");
    let config = test_config(&root, bin.to_string_lossy().into_owned());
    let (agent, executor) = basic_agent(&root, config);
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);

    let handshake = guest_handshake(&mut peer, "11111111-2222-3333-4444-555555555555", "v1");
    let meta = handshake.client.as_ref().unwrap();
    assert_eq!(meta.uuid, "");
    assert_eq!(meta.arch, "aarch64");
    assert_eq!(meta.os, "plan9");
    assert_eq!(meta.version, AGENT_VERSION);
    assert_eq!(meta.hostname, "cpu01");
    assert_eq!(meta.ips, vec!["10.0.0.1"]);
    assert_eq!(meta.macs, vec!["02:00:00:00:00:01"]);
    assert_eq!(meta.capabilities, vec!["exec", "files"]);
    assert!(meta.processes.is_empty());
    assert!(meta.responses.is_empty());

    executor.push(MockSpec::immediate(0, b"hi\n", b""));
    peer.send(&command_message(vec![Command {
        id: 1,
        command: vec!["echo".into(), "hello".into()],
        ..Command::default()
    }]));
    let client = expect_heartbeat(&mut peer);
    assert_eq!(client.uuid, "11111111-2222-3333-4444-555555555555");
    assert_eq!(client.responses.len(), 1);
    assert_eq!(client.responses[0].id, 1);
    assert_eq!(client.responses[0].stdout, b"hi\n");
    assert_eq_uuid(agent.uuid(), "11111111-2222-3333-4444-555555555555");
    assert_eq!(agent.last_command_id(), 1);

    drop(peer);
    assert!(handle.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

fn assert_eq_uuid(got: String, want: &str) {
    assert_eq!(got, want);
}

#[test]
fn configured_uuid_and_host_config_defaults() {
    let defaults = NativeConfig::for_this_host();
    assert_eq!(defaults.os, "plan9");
    assert_eq!(defaults.version, AGENT_VERSION);
    assert!(!defaults.hostname.is_empty());
    match std::env::consts::ARCH {
        "x86_64" => assert_eq!(defaults.arch, "x86_64"),
        "aarch64" => assert_eq!(defaults.arch, "aarch64"),
        _ => {}
    }

    let root = temp_root("preset");
    let bin = root.join("bin");
    write_executable(&bin.join("echo"), b"#!/bin/sh\n");
    let mut config = test_config(&root, bin.to_string_lossy().into_owned());
    config.uuid = "preset-uuid".to_owned();
    let (agent, executor) = basic_agent(&root, config);
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    let handshake = guest_handshake(&mut peer, "server-uuid", "v1");
    assert_eq!(handshake.client.as_ref().unwrap().uuid, "preset-uuid");
    executor.push(MockSpec::immediate(0, b"x", b""));
    peer.send(&command_message(vec![Command {
        id: 1,
        command: vec!["echo".into()],
        ..Command::default()
    }]));
    let client = expect_heartbeat(&mut peer);
    assert_eq!(client.uuid, "preset-uuid");
    assert_eq!(agent.uuid(), "preset-uuid");
    drop(peer);
    assert!(handle.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn foreground_exec_captures_argv_stdout_stderr_and_exit() {
    let root = temp_root("foreground");
    let bin = root.join("bin");
    write_executable(&bin.join("echo"), b"#!/bin/sh\n");
    let config = test_config(&root, bin.to_string_lossy().into_owned());
    let (agent, executor) = basic_agent(&root, config);
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    guest_handshake(&mut peer, "fg-uuid", "v1");

    executor.push(MockSpec::immediate(7, b"out\x00bin", b"err\n"));
    peer.send(&command_message(vec![Command {
        id: 5,
        command: vec!["echo".into(), "hi".into(), "there".into()],
        ..Command::default()
    }]));
    let responses = collect_responses(&mut peer, 1);
    assert_eq!(responses[0].id, 5);
    assert_eq!(responses[0].exit_code, 7);
    assert!(responses[0].record_exit_code);
    assert_eq!(responses[0].stdout, b"out\x00bin");
    assert_eq!(responses[0].stderr, b"err\n");
    let plans = executor.plans();
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].program, bin.join("echo"));
    assert_eq!(plans[0].argv, vec!["echo", "hi", "there"]);
    assert!(!plans[0].background);

    drop(peer);
    assert!(handle.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn program_lookup_falls_back_to_stage_files() {
    let root = temp_root("lookpath");
    let config = test_config(&root, String::new());
    let (agent, executor) = basic_agent(&root, config);
    let fallback = root.join("files").join("mytool");
    write_executable(&fallback, b"#!/bin/sh\n");
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    guest_handshake(&mut peer, "look-uuid", "v1");
    executor.push(MockSpec::immediate(0, b"ok", b""));
    peer.send(&command_message(vec![Command {
        id: 1,
        command: vec!["mytool".into(), "arg".into()],
        ..Command::default()
    }]));
    let responses = collect_responses(&mut peer, 1);
    assert_eq!(responses[0].exit_code, 0);
    assert_eq!(responses[0].stdout, b"ok");
    let plans = executor.plans();
    assert_eq!(plans[0].program, fallback);
    assert_eq!(plans[0].argv, vec!["mytool", "arg"]);
    drop(peer);
    assert!(handle.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn background_process_table_kill_and_killall() {
    let root = temp_root("background");
    let bin = root.join("bin");
    write_executable(&bin.join("svc"), b"#!/bin/sh\n");
    write_executable(&bin.join("worker"), b"#!/bin/sh\n");
    write_executable(&bin.join("temp"), b"#!/bin/sh\n");
    let config = test_config(&root, bin.to_string_lossy().into_owned());
    let (agent, executor) = basic_agent(&root, config);
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    guest_handshake(&mut peer, "bg-uuid", "v1");

    executor.push(MockSpec::running(137));
    executor.push(MockSpec::running(137));
    peer.send(&command_message(vec![
        Command {
            id: 1,
            background: true,
            command: vec!["svc".into(), "serve".into()],
            ..Command::default()
        },
        Command {
            id: 2,
            background: true,
            command: vec!["worker".into(), "job".into()],
            ..Command::default()
        },
    ]));
    let responses = collect_responses(&mut peer, 2);
    assert_eq!(responses.len(), 2);
    for response in &responses {
        assert_eq!(response.exit_code, 0);
        assert!(!response.record_exit_code);
        assert!(response.stdout.is_empty());
        assert!(response.stderr.is_empty());
    }
    let pids = executor.pids();
    assert_eq!(pids.len(), 2);
    let processes = agent.processes();
    assert_eq!(processes.len(), 2);
    let pid1 = pids[0] as i64;
    let pid2 = pids[1] as i64;

    // A kill-only command runs immediately and responds with no exit code.
    peer.send(&command_message(vec![Command { id: 3, pid: pid1, ..Command::default() }]));
    let response = collect_responses(&mut peer, 1).remove(0);
    assert_eq!(response.id, 3);
    assert_eq!(response.exit_code, 0);
    assert!(!response.record_exit_code);
    assert!(wait_until(Duration::from_secs(1), || {
        agent.processes().iter().all(|process| process.pid != pid1)
    }));
    assert_eq!(executor.kills(), vec![pid1 as u32]);

    // KillAll matches the joined command argv.
    executor.push(MockSpec::running(137));
    peer.send(&command_message(vec![Command {
        id: 6,
        background: true,
        command: vec!["temp".into(), "x".into()],
        ..Command::default()
    }]));
    let _ = collect_responses(&mut peer, 1);
    let pid3 = executor.pids()[2] as i64;
    peer.send(&command_message(vec![Command {
        id: 7,
        kill_all: "temp".into(),
        ..Command::default()
    }]));
    let response = collect_responses(&mut peer, 1).remove(0);
    assert_eq!(response.id, 7);
    assert!(wait_until(Duration::from_secs(1), || {
        agent.processes().iter().all(|process| process.pid != pid3)
    }));
    assert!(executor.kills().contains(&(pid3 as u32)));

    // PID -1 kills every tracked process.
    peer.send(&command_message(vec![Command { id: 8, pid: -1, ..Command::default() }]));
    let response = collect_responses(&mut peer, 1).remove(0);
    assert_eq!(response.id, 8);
    assert!(wait_until(Duration::from_secs(1), || agent.processes().is_empty()));
    assert!(executor.kills().contains(&(pid2 as u32)));

    drop(peer);
    assert!(handle.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn timeout_kills_command_and_sets_exit_minus_one() {
    let root = temp_root("timeout");
    let bin = root.join("bin");
    write_executable(&bin.join("sleep"), b"#!/bin/sh\n");
    let config = test_config(&root, bin.to_string_lossy().into_owned());
    let (agent, executor) = basic_agent(&root, config);
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    guest_handshake(&mut peer, "timeout-uuid", "v1");

    executor.push(MockSpec::running(137));
    peer.send(&command_message(vec![Command {
        id: 9,
        command: vec!["sleep".into(), "10".into()],
        timeout: 50_000_000,
        ..Command::default()
    }]));
    let responses = collect_responses(&mut peer, 1);
    let response = &responses[0];
    assert_eq!(response.id, 9);
    assert_eq!(response.exit_code, -1);
    assert!(response.record_exit_code);
    assert!(response.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&response.stderr);
    assert!(stderr.contains("command timed out"), "{stderr:?}");
    assert_eq!(executor.kills().len(), 1);
    assert!(agent.processes().is_empty());

    drop(peer);
    assert!(handle.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn files_send_receives_chunks_mode_unchanged_and_rejects_traversal() {
    let root = temp_root("filessend");
    let bin = root.join("bin");
    write_executable(&bin.join("echo"), b"#!/bin/sh\n");
    let config = test_config(&root, bin.to_string_lossy().into_owned());
    let (agent, executor) = basic_agent(&root, config);
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    guest_handshake(&mut peer, "file-uuid", "v1");

    // Binary/large receive split across two chunks with executable mode.
    executor.push(MockSpec::immediate(0, b"done", b""));
    peer.send(&command_message(vec![Command {
        id: 10,
        command: vec!["echo".into(), "done".into()],
        files_send: vec!["payload.bin".into()],
        ..Command::default()
    }]));
    let request = peer.recv();
    assert_eq!(request.msg_type, MESSAGE_FILE);
    let file = request.file.as_ref().expect("file request");
    assert_eq!(file.name, "payload.bin");
    assert_eq!(file.data, None);
    assert_eq!(file.offset, 0);
    assert_eq!(file.size, 0);
    assert_eq!(file.hash, "");
    assert_eq!(request.uuid, "file-uuid");

    let mut payload = Vec::with_capacity(250_000);
    for i in 0..250_000usize {
        payload.push((i % 251) as u8);
    }
    let split = 150_000;
    let chunk1 = Message {
        msg_type: MESSAGE_FILE,
        file: Some(RonFile {
            id: 10,
            name: "payload.bin".into(),
            perm: 0o751,
            data: Some(payload[..split].to_vec()),
            offset: 0,
            eof: false,
            ..RonFile::default()
        }),
        ..Message::default()
    };
    let chunk2 = Message {
        msg_type: MESSAGE_FILE,
        file: Some(RonFile {
            id: 10,
            name: "payload.bin".into(),
            perm: 0o751,
            data: Some(payload[split..].to_vec()),
            offset: split as i64,
            eof: true,
            ..RonFile::default()
        }),
        ..Message::default()
    };
    peer.send(&chunk1);
    peer.send(&chunk2);
    let responses = collect_responses(&mut peer, 1);
    assert_eq!(responses[0].id, 10);
    assert_eq!(responses[0].exit_code, 0);
    assert!(responses[0].record_exit_code);
    assert_eq!(responses[0].stdout, b"done");
    let dest = root.join("files").join("payload.bin");
    assert_eq!(fs::read(&dest).unwrap(), payload);
    assert_eq!(fs::metadata(&dest).unwrap().permissions().mode() & 0o777, 0o751);

    // Unchanged reply keeps the staged copy; request carries size + sha256.
    let unchanged_path = root.join("files").join("same.txt");
    fs::write(&unchanged_path, b"hello").unwrap();
    executor.push(MockSpec::immediate(0, b"ok", b""));
    peer.send(&command_message(vec![Command {
        id: 11,
        command: vec!["echo".into(), "ok".into()],
        files_send: vec!["same.txt".into()],
        ..Command::default()
    }]));
    let request = peer.recv();
    let file = request.file.as_ref().unwrap();
    assert_eq!(file.name, "same.txt");
    assert_eq!(file.size, 5);
    assert_eq!(file.hash, sha256_hex(b"hello"));
    peer.send(&Message {
        msg_type: MESSAGE_FILE,
        file: Some(RonFile {
            name: "same.txt".into(),
            unchanged: true,
            eof: true,
            ..RonFile::default()
        }),
        ..Message::default()
    });
    let response = collect_responses(&mut peer, 1).remove(0);
    assert_eq!(response.id, 11);
    assert_eq!(response.exit_code, 0);
    assert_eq!(response.stdout, b"ok");
    assert_eq!(fs::read(&unchanged_path).unwrap(), b"hello");

    // Traversal and absolute names fail before any request is sent.
    let escape = root.join("escape.txt");
    let parent_escape = root.parent().unwrap().join("escape.txt");
    for (id, bad) in [(12u64, "../escape.txt"), (13, "/etc/evil")] {
        executor.push(MockSpec::immediate(0, b"no", b""));
        peer.send(&command_message(vec![Command {
            id: id as i64,
            command: vec!["echo".into(), "no".into()],
            files_send: vec![bad.into()],
            ..Command::default()
        }]));
        let next = peer.recv();
        assert_ne!(next.msg_type, MESSAGE_FILE, "unsafe request must not be sent");
        let client = if next.msg_type == MESSAGE_CLIENT {
            next.client.unwrap()
        } else {
            panic!("unexpected message type {}", next.msg_type);
        };
        assert_eq!(client.responses.len(), 1);
        let response = &client.responses[0];
        assert_eq!(response.id, id as i64);
        assert_eq!(response.exit_code, -1);
        assert!(response.record_exit_code);
        assert!(String::from_utf8_lossy(&response.stderr).contains("unsafe"));
    }
    assert!(!escape.exists());
    assert!(!parent_escape.exists());

    drop(peer);
    assert!(handle.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn files_recv_sends_binary_large_chunks_empty_file_and_errors() {
    let root = temp_root("filesrecv");
    let bin = root.join("bin");
    write_executable(&bin.join("echo"), b"#!/bin/sh\n");
    let config = test_config(&root, bin.to_string_lossy().into_owned());
    let (agent, executor) = basic_agent(&root, config);
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    guest_handshake(&mut peer, "send-uuid", "v1");

    let big = root.join("big.bin");
    let mut payload = Vec::with_capacity(250_000);
    for i in 0..250_000usize {
        payload.push((i * 7 % 256) as u8);
    }
    fs::write(&big, &payload).unwrap();
    fs::set_permissions(&big, fs::Permissions::from_mode(0o640)).unwrap();
    let empty = root.join("empty.bin");
    fs::write(&empty, b"").unwrap();
    fs::set_permissions(&empty, fs::Permissions::from_mode(0o600)).unwrap();
    let missing = root.join("missing.bin");
    let big_s = big.to_string_lossy().into_owned();
    let empty_s = empty.to_string_lossy().into_owned();
    let missing_s = missing.to_string_lossy().into_owned();
    let big_wire = big_s.trim_start_matches('/').to_owned();
    let empty_wire = empty_s.trim_start_matches('/').to_owned();
    let missing_wire = missing_s.trim_start_matches('/').to_owned();

    executor.push(MockSpec::immediate(0, b"ok", b""));
    peer.send(&command_message(vec![Command {
        id: 20,
        command: vec!["echo".into(), "ok".into()],
        files_recv: vec![big_s, empty_s],
        ..Command::default()
    }]));

    let mut big_data = Vec::new();
    let mut big_offsets = Vec::new();
    let mut saw_empty = false;
    let mut response = None;
    while response.is_none() {
        let msg = peer.recv();
        match msg.msg_type {
            MESSAGE_FILE => {
                let file = msg.file.expect("file");
                if file.name == big_wire {
                    assert_eq!(file.id, 20);
                    assert_eq!(file.perm, 0o640);
                    assert_eq!(file.offset as usize, big_data.len());
                    assert!(file.data.is_some());
                    let data = file.data.unwrap();
                    assert!(data.len() <= 102_400);
                    big_offsets.push((file.offset, data.len(), file.eof));
                    big_data.extend_from_slice(&data);
                } else if file.name == empty_wire {
                    assert_eq!(file.id, 20);
                    assert_eq!(file.perm, 0o600);
                    assert_eq!(file.offset, 0);
                    assert!(file.eof);
                    assert_eq!(
                        file.data,
                        Some(Vec::new()),
                        "empty file sends a present empty chunk"
                    );
                    saw_empty = true;
                } else {
                    panic!("unexpected file {}", file.name);
                }
            }
            MESSAGE_CLIENT => {
                let client = msg.client.unwrap();
                if !client.responses.is_empty() {
                    response = Some(client.responses[0].clone());
                }
            }
            other => panic!("unexpected message type {other}"),
        }
    }
    let response = response.unwrap();
    assert_eq!(response.id, 20);
    assert_eq!(response.exit_code, 0);
    assert!(response.record_exit_code);
    assert_eq!(response.stdout, b"ok");
    assert_eq!(big_data, payload);
    assert_eq!(big_offsets.len(), 3);
    assert_eq!(big_offsets[0], (0, 102_400, false));
    assert_eq!(big_offsets[1], (102_400, 102_400, false));
    assert_eq!(big_offsets[2].0, 204_800);
    assert_eq!(big_offsets[2].1, 250_000 - 204_800);
    assert!(big_offsets[2].2);
    assert!(saw_empty);

    // Missing file sends an explicit MESSAGE_FILE error plus failed response.
    executor.push(MockSpec::immediate(0, b"ok", b""));
    peer.send(&command_message(vec![Command {
        id: 21,
        command: vec!["echo".into(), "ok".into()],
        files_recv: vec![missing_s],
        ..Command::default()
    }]));
    let mut saw_file_error = false;
    let mut response = None;
    while response.is_none() {
        let msg = peer.recv();
        match msg.msg_type {
            MESSAGE_FILE => {
                assert!(!msg.error.is_empty());
                let file = msg.file.expect("file error message");
                assert_eq!(file.id, 21);
                assert_eq!(file.name, missing_wire);
                saw_file_error = true;
            }
            MESSAGE_CLIENT => {
                let client = msg.client.unwrap();
                if !client.responses.is_empty() {
                    response = Some(client.responses[0].clone());
                }
            }
            other => panic!("unexpected message type {other}"),
        }
    }
    assert!(saw_file_error);
    let response = response.unwrap();
    assert_eq!(response.id, 21);
    assert_eq!(response.exit_code, -1);
    assert!(response.record_exit_code);
    assert!(!response.stderr.is_empty());

    drop(peer);
    assert!(handle.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn response_correlation_ids_follow_sorted_command_order() {
    let root = temp_root("ids");
    let bin = root.join("bin");
    write_executable(&bin.join("echo"), b"#!/bin/sh\n");
    let config = test_config(&root, bin.to_string_lossy().into_owned());
    let (agent, executor) = basic_agent(&root, config);
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    guest_handshake(&mut peer, "id-uuid", "v1");

    executor.push(MockSpec::immediate(0, b"three", b""));
    executor.push(MockSpec::immediate(0, b"seven", b""));
    peer.send(&command_message(vec![
        Command { id: 7, command: vec!["echo".into(), "7".into()], ..Command::default() },
        Command { id: 3, command: vec!["echo".into(), "3".into()], ..Command::default() },
    ]));
    let responses = collect_responses(&mut peer, 2);
    assert_eq!(responses[0].id, 3);
    assert_eq!(responses[0].stdout, b"three");
    assert_eq!(responses[1].id, 7);
    assert_eq!(responses[1].stdout, b"seven");
    assert_eq!(executor.plans()[0].argv, vec!["echo", "3"]);
    assert_eq!(executor.plans()[1].argv, vec!["echo", "7"]);
    assert_eq!(agent.last_command_id(), 7);
    drop(peer);
    assert!(handle.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn heartbeat_clears_responses_and_tags_after_send() {
    let root = temp_root("heartbeat");
    let bin = root.join("bin");
    write_executable(&bin.join("echo"), b"#!/bin/sh\n");
    let config = test_config(&root, bin.to_string_lossy().into_owned());
    let (agent, executor) = basic_agent(&root, config);
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    guest_handshake(&mut peer, "hb-uuid", "v1");

    executor.push(MockSpec::immediate(0, b"one", b""));
    peer.send(&command_message(vec![Command {
        id: 1,
        command: vec!["echo".into()],
        ..Command::default()
    }]));
    let hb1 = expect_heartbeat(&mut peer);
    assert_eq!(hb1.responses.len(), 1);
    assert_eq!(hb1.responses[0].id, 1);
    assert!(hb1.tags.is_empty());
    assert_eq!(hb1.last_command_id, 1);

    agent.add_tag("role", "cpu");
    let hb2 = expect_heartbeat(&mut peer);
    assert!(hb2.responses.is_empty(), "responses cleared after send");
    assert_eq!(hb2.tags.get("role").map(String::as_str), Some("cpu"));

    executor.push(MockSpec::immediate(0, b"two", b""));
    peer.send(&command_message(vec![Command {
        id: 2,
        command: vec!["echo".into()],
        ..Command::default()
    }]));
    let hb3 = expect_heartbeat(&mut peer);
    assert_eq!(hb3.responses.len(), 1);
    assert_eq!(hb3.responses[0].id, 2);
    assert!(hb3.tags.is_empty(), "tags cleared after send");
    assert_eq!(hb3.last_command_id, 2);

    drop(peer);
    assert!(handle.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn reconnect_handshake_sequence_preserves_background_processes() {
    let root = temp_root("reconnect");
    let bin = root.join("bin");
    write_executable(&bin.join("svc"), b"#!/bin/sh\n");
    let config = test_config(&root, bin.to_string_lossy().into_owned());
    let (agent, executor) = basic_agent(&root, config);

    let (guest1, server1) = UnixStream::pair().unwrap();
    let handle1 = spawn_guest(agent.clone(), guest1);
    let mut peer1 = Peer::new(server1);
    guest_handshake(&mut peer1, "reconnect-uuid", "v1");
    executor.push(MockSpec::running(137));
    peer1.send(&command_message(vec![Command {
        id: 1,
        background: true,
        command: vec!["svc".into(), "serve".into()],
        ..Command::default()
    }]));
    let client = expect_heartbeat(&mut peer1);
    assert_eq!(client.responses.len(), 1);
    let pid = executor.pids()[0] as i64;
    assert_eq!(client.processes.get(&pid).unwrap().command, vec!["svc", "serve"]);
    drop(peer1);
    assert!(handle1.join().unwrap().is_ok());
    assert_eq_process_present(&agent, pid);

    let (guest2, server2) = UnixStream::pair().unwrap();
    let handle2 = spawn_guest(agent.clone(), guest2);
    let mut peer2 = Peer::new(server2);
    let hs2 = guest_handshake(&mut peer2, "reconnect-uuid", "v1");
    let meta2 = hs2.client.as_ref().unwrap();
    assert_eq!(meta2.uuid, "reconnect-uuid");
    assert!(meta2.responses.is_empty(), "new handshake carries no responses");
    assert_eq!(meta2.processes.get(&pid).unwrap().command, vec!["svc", "serve"]);

    peer2.send(&command_message(vec![Command { id: 2, pid, ..Command::default() }]));
    let responses = collect_responses(&mut peer2, 1);
    assert_eq!(responses[0].id, 2);
    assert!(responses[0].stderr.is_empty());
    assert!(wait_until(Duration::from_secs(1), || agent.processes().is_empty()));
    drop(peer2);
    assert!(handle2.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

fn assert_eq_process_present(agent: &Arc<NativeAgent<MockExecutor>>, pid: i64) {
    assert!(agent.processes().iter().any(|process| process.pid == pid));
}

struct GateWriter {
    inner: UnixStream,
    fail: Arc<AtomicBool>,
}

impl Write for GateWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "gated failure"));
        }
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "gated failure"));
        }
        self.inner.flush()
    }
}

#[test]
fn failed_heartbeat_send_requeues_across_reconnect() {
    let root = temp_root("requeue");
    let bin = root.join("bin");
    write_executable(&bin.join("echo"), b"#!/bin/sh\n");
    let config = test_config(&root, bin.to_string_lossy().into_owned());
    let (agent, executor) = basic_agent(&root, config);

    let (guest1, server1) = UnixStream::pair().unwrap();
    let fail = Arc::new(AtomicBool::new(false));
    let reader = guest1.try_clone().unwrap();
    let writer = GateWriter { inner: guest1.try_clone().unwrap(), fail: fail.clone() };
    let agent_clone = agent.clone();
    let handle1 = thread::spawn(move || agent_clone.run_connection(reader, writer));
    let mut peer1 = Peer::new(server1);
    guest_handshake(&mut peer1, "requeue-uuid", "v1");
    fail.store(true, Ordering::SeqCst);
    executor.push(MockSpec::immediate(0, b"queued", b""));
    peer1.send(&command_message(vec![Command {
        id: 4,
        command: vec!["echo".into()],
        ..Command::default()
    }]));
    assert!(wait_until(Duration::from_secs(1), || {
        agent.responses().iter().any(|response| response.id == 4)
    }));
    drop(peer1);
    assert!(handle1.join().unwrap().is_ok());
    assert_eq!(agent.responses().len(), 1);

    let (guest2, server2) = UnixStream::pair().unwrap();
    let handle2 = spawn_guest(agent.clone(), guest2);
    let mut peer2 = Peer::new(server2);
    let hs2 = guest_handshake(&mut peer2, "requeue-uuid", "v1");
    assert!(hs2.client.as_ref().unwrap().responses.is_empty());
    let client = expect_heartbeat(&mut peer2);
    assert_eq!(client.responses.len(), 1);
    assert_eq!(client.responses[0].id, 4);
    assert_eq!(client.responses[0].stdout, b"queued");
    drop(peer2);
    assert!(handle2.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn malformed_frame_bad_version_and_bad_magic_fail_closed() {
    let root = temp_root("malformed");
    let bin = root.join("bin");
    write_executable(&bin.join("echo"), b"#!/bin/sh\n");
    let config = test_config(&root, bin.to_string_lossy().into_owned());
    let (agent, _executor) = basic_agent(&root, config);

    // Bad server handshake version.
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    let _ = guest_handshake(&mut peer, "badver-uuid", "v2");
    assert!(handle.join().unwrap().is_err());
    drop(peer);

    // Malformed gob frame after a valid ack (type id zero).
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    guest_handshake(&mut peer, "badframe-uuid", "v1");
    peer.send_raw(&[0x01, 0x00]);
    assert!(handle.join().unwrap().is_err());
    drop(peer);

    // Wrong RON magic from the host.
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    let mut magic = [0u8; 3];
    peer.reader.read_exact(&mut magic).unwrap();
    assert_eq!(&magic, b"RON");
    peer.writer.write_all(b"NO!").unwrap();
    peer.writer.flush().unwrap();
    assert!(handle.join().unwrap().is_err());
    drop(peer);

    let _ = fs::remove_dir_all(root);
}

#[test]
fn conn_test_tcp_and_udp() {
    let root = temp_root("conntest");
    let bin = root.join("bin");
    write_executable(&bin.join("echo"), b"#!/bin/sh\n");
    let config = test_config(&root, bin.to_string_lossy().into_owned());
    let (agent, _executor) = basic_agent(&root, config);
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    guest_handshake(&mut peer, "conn-uuid", "v1");

    let tcp_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let tcp_addr = tcp_listener.local_addr().unwrap();
    let tcp_thread = thread::spawn(move || {
        if let Ok((stream, _)) = tcp_listener.accept() {
            drop(stream);
        }
    });
    peer.send(&command_message(vec![Command {
        id: 30,
        conn_test: Some(ConnTest {
            endpoint: format!("tcp://{tcp_addr}"),
            wait: 500_000_000,
            packet: Vec::new(),
        }),
        ..Command::default()
    }]));
    let response = collect_responses(&mut peer, 1).remove(0);
    assert_eq!(response.id, 30);
    assert_eq!(response.stdout, format!("{tcp_addr} | pass").into_bytes());
    assert!(response.stderr.is_empty());
    let _ = tcp_thread.join();

    let udp_socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let udp_addr = udp_socket.local_addr().unwrap();
    let udp_thread = thread::spawn(move || {
        let mut buf = [0u8; 128];
        if let Ok((n, peer_addr)) = udp_socket.recv_from(&mut buf) {
            if &buf[..n] == b"ping" {
                let _ = udp_socket.send_to(b"pong", peer_addr);
            }
        }
    });
    peer.send(&command_message(vec![Command {
        id: 31,
        conn_test: Some(ConnTest {
            endpoint: format!("udp://{udp_addr}"),
            wait: 500_000_000,
            packet: b"ping".to_vec(),
        }),
        ..Command::default()
    }]));
    let response = collect_responses(&mut peer, 1).remove(0);
    assert_eq!(response.id, 31);
    assert_eq!(response.stdout, format!("{udp_addr} | pass").into_bytes());
    assert!(response.stderr.is_empty());
    let _ = udp_thread.join();

    drop(peer);
    assert!(handle.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn pending_once_and_resent_copies_survive_reconnect() {
    let root = temp_root("pending");
    let bin = root.join("bin");
    write_executable(&bin.join("echo"), b"#!/bin/sh\n");
    write_executable(&bin.join("block"), b"#!/bin/sh\n");
    let config = test_config(&root, bin.to_string_lossy().into_owned());
    let (agent, executor) = basic_agent(&root, config);

    let block_exit = Arc::new(Mutex::new(None));
    let (guest1, server1) = UnixStream::pair().unwrap();
    let handle1 = spawn_guest(agent.clone(), guest1);
    let mut peer1 = Peer::new(server1);
    guest_handshake(&mut peer1, "pending-uuid", "v1");
    executor.push(MockSpec::running_with_slot(137, block_exit.clone()));
    executor.push(MockSpec::immediate(0, b"once", b""));
    executor.push(MockSpec::immediate(0, b"plain", b""));
    peer1.send(&command_message(vec![
        Command { id: 1, command: vec!["block".into()], ..Command::default() },
        Command {
            id: 2,
            once: true,
            command: vec!["echo".into(), "once".into()],
            ..Command::default()
        },
        Command { id: 3, command: vec!["echo".into(), "plain".into()], ..Command::default() },
    ]));
    assert!(wait_until(Duration::from_secs(1), || !executor.plans().is_empty()));
    drop(peer1);
    assert!(handle1.join().unwrap().is_ok());

    let (guest2, server2) = UnixStream::pair().unwrap();
    let handle2 = spawn_guest(agent.clone(), guest2);
    let mut peer2 = Peer::new(server2);
    guest_handshake(&mut peer2, "pending-uuid", "v1");
    // Server resends the non-Once pending command (id 3) on the new
    // connection; the agent must drop the duplicate copy.  It does not
    // resend Once command 2, which was carried across the reconnect.
    peer2.send(&command_message(vec![Command {
        id: 3,
        command: vec!["echo".into(), "plain".into()],
        ..Command::default()
    }]));
    *block_exit.lock().unwrap() = Some(0);
    let responses = collect_responses(&mut peer2, 3);
    let mut outputs: BTreeMap<i64, Vec<u8>> = BTreeMap::new();
    for response in responses {
        outputs.insert(response.id, response.stdout);
    }
    assert_eq!(outputs.get(&1).map(Vec::as_slice), Some(b"".as_slice()));
    assert_eq!(outputs.get(&2).map(Vec::as_slice), Some(b"once".as_slice()));
    assert_eq!(outputs.get(&3).map(Vec::as_slice), Some(b"plain".as_slice()));
    let plans = executor.plans();
    assert_eq!(plans.len(), 3, "resent copy and Once command run exactly once each");
    drop(peer2);
    assert!(handle2.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn sha256_matches_known_vectors() {
    assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"hello"),
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
}

#[test]
fn auto_probe_classifies_private_leads() {
    use r9_cc::proto::{WireFormat, classify_initial};
    assert_eq!(classify_initial(b"{\"id\":1}"), Some(WireFormat::Ndjson));
    assert_eq!(classify_initial(b"\r\n \tM"), Some(WireFormat::BinaryMmcc));
    assert_eq!(classify_initial(b"RON"), None);
    assert_eq!(classify_initial(b"  \n\t"), None);
    assert_eq!(classify_initial(b""), None);
}

#[test]
fn kill_only_executes_immediately_while_foreground_runs() {
    let root = temp_root("killfg");
    let bin = root.join("bin");
    write_executable(&bin.join("svc"), b"#!/bin/sh\n");
    let mut config = test_config(&root, bin.to_string_lossy().into_owned());
    config.poll_interval = Duration::from_millis(200);
    let (agent, executor) = basic_agent(&root, config);
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    guest_handshake(&mut peer, "killfg-uuid", "v1");

    let slot = Arc::new(Mutex::new(None));
    executor.push(MockSpec::running_with_slot(137, slot));
    peer.send(&command_message(vec![Command {
        id: 1,
        command: vec!["svc".into(), "long".into()],
        ..Command::default()
    }]));
    assert!(wait_until(Duration::from_secs(1), || !executor.pids().is_empty()));
    let pid = executor.pids()[0] as i64;
    assert!(wait_until(Duration::from_secs(1), || {
        agent.processes().iter().any(|process| process.pid == pid)
    }));
    peer.send(&command_message(vec![Command { id: 2, pid, ..Command::default() }]));
    let first = collect_responses(&mut peer, 1).remove(0);
    assert_eq!(first.id, 2);
    assert_eq!(first.exit_code, 0);
    assert!(!first.record_exit_code);
    assert!(first.stderr.is_empty());
    // The foreground worker is still polling, so the immediate kill-only
    // response arrived while the command is still in the process table.
    assert!(agent.processes().iter().any(|process| process.pid == pid));
    let second = collect_responses(&mut peer, 1).remove(0);
    assert_eq!(second.id, 1);
    assert_eq!(second.exit_code, 137);
    assert!(second.record_exit_code);
    assert!(wait_until(Duration::from_secs(1), || agent.processes().is_empty()));
    drop(peer);
    assert!(handle.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn output_truncation_caps_at_four_mib_each_stream() {
    use r9_cc::native::MAX_OUTPUT_BYTES;
    let root = temp_root("truncate");
    let bin = root.join("bin");
    write_executable(&bin.join("echo"), b"#!/bin/sh\n");
    let config = test_config(&root, bin.to_string_lossy().into_owned());
    let (agent, executor) = basic_agent(&root, config);
    let (guest, server) = UnixStream::pair().unwrap();
    let handle = spawn_guest(agent.clone(), guest);
    let mut peer = Peer::new(server);
    guest_handshake(&mut peer, "trunc-uuid", "v1");
    let mut big = vec![b'a'; MAX_OUTPUT_BYTES + 16];
    big.extend_from_slice(b"tail");
    let mut big_err = vec![b'b'; MAX_OUTPUT_BYTES + 8];
    big_err.push(b'z');
    executor.push(MockSpec::immediate(0, &big, &big_err));
    peer.send(&command_message(vec![Command {
        id: 1,
        command: vec!["echo".into()],
        ..Command::default()
    }]));
    let response = collect_responses(&mut peer, 1).remove(0);
    assert_eq!(response.exit_code, 0);
    let note = b"\n[output truncated after 4194304 bytes]\n";
    assert_eq_truncated(&response.stdout, MAX_OUTPUT_BYTES, note);
    assert_eq_truncated(&response.stderr, MAX_OUTPUT_BYTES, note);
    drop(peer);
    assert!(handle.join().unwrap().is_ok());
    let _ = fs::remove_dir_all(root);
}

fn assert_eq_truncated(bytes: &[u8], cap: usize, note: &[u8]) {
    assert_eq!(bytes.len(), cap + note.len());
    assert_eq!(&bytes[cap..], note);
}
