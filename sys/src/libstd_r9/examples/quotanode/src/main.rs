//! Native serving-node quota agent and witness for the live two-node gate
//! (plan 06-20).  The agent links the kernel port crate's shared transport,
//! runtime and quota state; the witness drives both agents over the private
//! guest L2 link.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ds::gcra::{ClassFeedbackScales, CongestionRegime};
use port::domain_quota::{AllowanceRequest, DomainQuotaClient, FidToken, Owner};
use port::quota_enforcer::{
    PrincipalMeterTable, QuotaVerdict, RequestKind, VerifiedIdentity, MAX_SERVER_PACE_NS,
};
use port::quota_runtime::{load_quota_config, QuotaNodeConfig, QuotaRuntime};
use port::quota_transport::{DomstateFixture, DomstateTransport, QuotaLink, QuotaLinkFactory};
use r9_domstate::client::{CheckpointStore, LocalCheckpoint};
use r9_domstate::record::{Id, ZERO_ID};
use crypto::mac::Blake3;

fn now_unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn clock_secs() -> u64 {
    now_unix_secs().max(1)
}

fn std_random_u64() -> u64 {
    use std::io::Read as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static FALLBACK: AtomicU64 = AtomicU64::new(0x9e37_79b9_7f4a_7c15);
    for path in ["/dev/urandom", "#c/urandom"] {
        if let Ok(mut file) = fs::File::open(path) {
            let mut buf = [0u8; 8];
            if file.read_exact(&mut buf).is_ok() {
                let v = u64::from_le_bytes(buf);
                if v != 0 {
                    return v;
                }
            }
        }
    }
    let mix = now_unix_ms().rotate_left(17) ^ FALLBACK.fetch_add(1, Ordering::Relaxed);
    let mut h = Blake3::new();
    h.update(b"quotanode random fallback\0");
    h.update(&mix.to_le_bytes());
    let out = h.finalize();
    u64::from_le_bytes(out[..8].try_into().unwrap())
}

struct StdLink(TcpStream);

impl QuotaLink for StdLink {
    fn write_all(&mut self, data: &[u8]) -> Result<(), &'static str> {
        self.0.write_all(data).map_err(|_| "quotanode: write")
    }
    fn read_exact(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<(), &'static str> {
        let _ = self.0.set_read_timeout(Some(Duration::from_millis(timeout_ms.max(1))));
        self.0.read_exact(buf).map_err(|_| "quotanode: read")
    }
}

#[derive(Default)]
struct StdLinkFactory {
    down: BTreeMap<(String, u16), Instant>,
}

impl QuotaLinkFactory for StdLinkFactory {
    type Link = StdLink;
    fn connect(&mut self, address: &str, port: u16, timeout_ms: u64) -> Result<Self::Link, &'static str> {
        let key = (address.to_string(), port);
        let now = Instant::now();
        if let Some(until) = self.down.get(&key) {
            if now < *until {
                return Err("quotanode: connect (endpoint down)");
            }
        }
        let target = format!("{address}:{port}");
        let timeout = Duration::from_millis(timeout_ms.max(1));
        // r9's TcpStream has only the kernel's 120 s connect deadline; run the
        // blocking dial on a helper thread and bound the wait here.  A failed
        // endpoint is cached briefly so retry loops do not spawn dials.
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let result = TcpStream::connect(target.as_str());
            let _ = tx.send(result);
        });
        match std::sync::mpsc::Receiver::recv_timeout(&rx, timeout) {
            Ok(Ok(stream)) => {
                self.down.remove(&key);
                Ok(StdLink(stream))
            }
            Ok(Err(_)) => {
                self.down.insert(key, Instant::now() + Duration::from_millis(timeout_ms.max(1) * 2));
                Err("quotanode: connect")
            }
            Err(_) => {
                self.down.insert(key, Instant::now() + Duration::from_millis(timeout_ms.max(1) * 2));
                Err("quotanode: connect timeout")
            }
        }
    }
}

struct FileCheckpointStore {
    path: String,
}

impl FileCheckpointStore {
    fn new(path: String) -> Self {
        Self { path }
    }
}

impl FileCheckpointStore {
    fn raw_device(&self) -> bool {
        self.path.starts_with("#S/") || self.path.starts_with("/dev/")
    }

    fn open_raw(&self) -> r9_domstate::Result<std::fs::File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.path)
            .map_err(|_| r9_domstate::Error::new("quotanode: checkpoint raw open"))
    }
}

impl CheckpointStore for FileCheckpointStore {
    fn load(&mut self) -> r9_domstate::Result<Option<Vec<u8>>> {
        if self.raw_device() {
            let mut file = self.open_raw()?;
            file.seek(SeekFrom::Start(0))
                .map_err(|_| r9_domstate::Error::new("quotanode: checkpoint raw seek"))?;
            let mut raw = vec![0u8; r9_domstate::client::CHECKPOINT_LEN];
            if file.read_exact(&mut raw).is_err() {
                return Ok(None);
            }
            if raw.iter().all(|&b| b == 0) {
                return Ok(None);
            }
            return Ok(Some(raw));
        }
        match fs::read(&self.path) {
            Ok(bytes) if bytes.len() == r9_domstate::client::CHECKPOINT_LEN => Ok(Some(bytes)),
            Ok(_) => Err(r9_domstate::Error::new("quotanode: checkpoint length")),
            Err(_) => Ok(None),
        }
    }
    fn store(&mut self, bytes: &[u8]) -> r9_domstate::Result<()> {
        if self.raw_device() {
            let mut file = self.open_raw()?;
            file.seek(SeekFrom::Start(0))
                .map_err(|_| r9_domstate::Error::new("quotanode: checkpoint raw seek"))?;
            file.write_all(bytes)
                .map_err(|_| r9_domstate::Error::new("quotanode: checkpoint raw write"))?;
            return Ok(());
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&self.path)
            .map_err(|_| r9_domstate::Error::new("quotanode: checkpoint open"))?;
        file.write_all(bytes).map_err(|_| r9_domstate::Error::new("quotanode: checkpoint write"))?;
        Ok(())
    }
    fn flush(&mut self) -> r9_domstate::Result<()> {
        let file = if self.raw_device() {
            self.open_raw()?
        } else {
            OpenOptions::new()
                .write(true)
                .open(&self.path)
                .map_err(|_| r9_domstate::Error::new("quotanode: checkpoint reopen"))?
        };
        file.sync_all().map_err(|_| r9_domstate::Error::new("quotanode: checkpoint flush"))?;
        Ok(())
    }
}

fn read_fixture_file(dir: &str, name: &str, limit: usize) -> Result<Vec<u8>, &'static str> {
    let path = format!("{dir}/{name}");
    let raw = fs::read(&path).map_err(|_| "quotanode: fixture read")?;
    if raw.len() > limit {
        return Err("quotanode: fixture limit");
    }
    Ok(raw)
}


// load_quota_config passes full paths to read_file; read them directly instead.
fn load_config_file(path: &str) -> Result<QuotaNodeConfig, String> {
    load_quota_config(path, &mut |full, limit| {
        let raw = fs::read(full).map_err(|_| "quotanode: config/fixture read")?;
        if raw.len() > limit {
            return Err("quotanode: fixture limit");
        }
        Ok(raw)
    })
    .map_err(|e| e.to_string())
}

fn parse_hex_id(text: &str) -> Result<Id, String> {
    let text = text.trim();
    if text.len() != 32 {
        return Err("quotanode: expected 32 hex".to_string());
    }
    let b = text.as_bytes();
    let mut out = [0u8; 16];
    for i in 0..16 {
        let hi = (b[2 * i] as char).to_digit(16).ok_or("hex")? as u8;
        let lo = (b[2 * i + 1] as char).to_digit(16).ok_or("hex")? as u8;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_id(id: &Id) -> String {
    let mut s = String::new();
    for b in id {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

struct AgentState {
    client: Arc<DomainQuotaClient>,
    fixture_dir: String,
    serving_slot: u8,
    incarnation: u64,
    node_id: Id,
    checkpoint_path: Option<String>,
    tokens: Mutex<BTreeMap<u64, FidToken>>,
    table: PrincipalMeterTable,
}

fn owner_of(uid: u64) -> Owner {
    Owner { kind: 1, provider_slot: 0, uid }
}

fn anon_owner() -> Owner {
    Owner { kind: 0, provider_slot: 0, uid: 0 }
}

fn parse_u64(s: &str) -> Result<u64, String> {
    s.parse().map_err(|_| "quotanode: integer".to_string())
}

fn handle_command(state: &Arc<AgentState>, stop: &Arc<AtomicBool>, line: &str) -> String {
    let mut parts = line.split_whitespace();
    let Some(cmd) = parts.next() else { return "ERR empty\n".to_string() };
    let now_ms = now_unix_ms().max(1);
    match cmd {
        "PING" => "OK quotanode\n".to_string(),
        "INFO" => format!("OK node={} incarnation={}\n", hex_id(&state.node_id), state.incarnation),
        "LEASE" => {
            let uid = match parts.next().map(parse_u64) { Some(Ok(v)) => v, _ => return "ERR uid\n".into() };
            let owner = owner_of(uid);
            match state.client.lease_runtime(owner, now_ms) {
                Some(view) => format!(
                    "OK lease={} bytes={} ops={} fids={} expiry={} open_fids={} state={:?}\n",
                    hex_id(&view.lease_id),
                    view.byte_remaining,
                    view.op_remaining,
                    view.fid_headroom,
                    view.expiry_unix_ms,
                    state.client.open_fids(owner),
                    view.state
                ),
                None => "ERR none\n".to_string(),
            }
        }
        "LEASE_COUNT" => format!("OK count={}\n", state.client.active_lease_views(now_ms).len()),
        "SPEND" => {
            let mut it = parts;
            let (Ok(uid), Ok(bytes), Ok(ops)) = (
                it.next().map(parse_u64).unwrap_or(Err("".into())),
                it.next().map(parse_u64).unwrap_or(Err("".into())),
                it.next().map(parse_u64).unwrap_or(Err("".into())),
            ) else { return "ERR args\n".into() };
            let owner = owner_of(uid);
            match state.client.reserve_allowance(
                owner,
                AllowanceRequest::Data { bytes, ops },
                now_ms,
            ) {
                Ok(res) => match state.client.commit_reservation(res) {
                    Ok(()) => match state.client.lease_runtime(owner, now_ms) {
                        Some(view) => format!("OK bytes={} ops={}\n", view.byte_remaining, view.op_remaining),
                        None => "OK\n".into(),
                    },
                    Err(e) => format!("ERR {}\n", e),
                },
                Err(e) => format!("ERR {}\n", e),
            }
        }
        "CONTROL" => {
            let uid = match parts.next().map(parse_u64) { Some(Ok(v)) => v, _ => return "ERR uid\n".into() };
            match state.client.admit_allowance(owner_of(uid), AllowanceRequest::Control, now_ms) {
                Ok(()) => "OK\n".to_string(),
                Err(e) => format!("ERR {}\n", e),
            }
        }
        "MINT" => {
            let mut it = parts;
            let Some(Ok(uid)) = it.next().map(parse_u64) else {
                return "ERR args\n".into();
            };
            let max = match it.next() {
                None => u64::MAX,
                Some(tok) => match parse_u64(tok) {
                    Ok(v) => v,
                    Err(_) => return "ERR args\n".into(),
                },
            };
            match state.client.mint_fid(owner_of(uid), now_ms, Some(max)) {
                Ok(token) => {
                    state.tokens.lock().unwrap().insert(token.raw(), token);
                    format!("OK token={}\n", token.raw())
                }
                Err(e) => format!("ERR {}\n", e),
            }
        }
        "CLUNK" => {
            let _uid = match parts.next().map(parse_u64) { Some(Ok(v)) => v, _ => return "ERR uid\n".into() };
            let token = match parts.next().map(parse_u64) { Some(Ok(v)) => v, _ => return "ERR token\n".into() };
            let Some(token) = state.tokens.lock().unwrap().get(&token).copied() else {
                return "ERR unknown\n".into();
            };
            match state.client.clunk_fid(token) {
                Ok(()) => "OK\n".to_string(),
                Err(e) => format!("ERR {}\n", e),
            }
        }
        "FIDS" => {
            let uid = match parts.next().map(parse_u64) { Some(Ok(v)) => v, _ => return "ERR uid\n".into() };
            let owner = owner_of(uid);
            let open = state.client.open_fids(owner);
            let headroom = state.client.lease_runtime(owner, now_ms).map(|v| v.fid_headroom).unwrap_or(0);
            format!("OK open={} headroom={}\n", open, headroom)
        }
        "DETACH" => {
            let uid = match parts.next().map(parse_u64) { Some(Ok(v)) => v, _ => return "ERR uid\n".into() };
            match state.client.detach_owner(owner_of(uid)) {
                Ok(()) => "OK\n".to_string(),
                Err(e) => format!("ERR {}\n", e),
            }
        }
        "SESSION_EXPIRY" => {
            let uid = match parts.next().map(parse_u64) { Some(Ok(v)) => v, _ => return "ERR uid\n".into() };
            let owner = owner_of(uid);
            let released = state.client.session_expiry_fids(owner);
            format!("OK released={} open={}\n", released, state.client.open_fids(owner))
        }
        "ANON_BIND" => {
            let id = match parts.next().map(parse_hex_id) { Some(Ok(v)) => v, _ => return "ERR id\n".into() };
            match state.client.bind_anonymous_session(id) {
                Ok(child) => format!("OK child={}\n", child),
                Err(e) => format!("ERR {}\n", e),
            }
        }
        "ANON_RELEASE" => {
            let id = match parts.next().map(parse_hex_id) { Some(Ok(v)) => v, _ => return "ERR id\n".into() };
            match state.client.release_anonymous_session(id) {
                Ok(()) => "OK\n".to_string(),
                Err(e) => format!("ERR {}\n", e),
            }
        }
        "ANON_ALLOC" => match state.client.allocate_anonymous_child() {
            Ok(child) => format!("OK child={}\n", child),
            Err(e) => format!("ERR {}\n", e),
        },
        "ANON_FREE" => {
            let child = match parts.next().map(parse_u64) { Some(Ok(v)) if v < 32 => v as u8, _ => return "ERR child\n".into() };
            match state.client.release_anonymous_child(child) {
                Ok(()) => "OK\n".to_string(),
                Err(e) => format!("ERR {}\n", e),
            }
        }
        "ANON_PARENT" => {
            let mut it = parts;
            let (Some(Ok(bytes)), Some(Ok(ops))) = (it.next().map(parse_u64), it.next().map(parse_u64)) else {
                return "ERR args\n".into();
            };
            state.client.set_anonymous_parent_budget(bytes, ops);
            "OK\n".to_string()
        }
        "ANON_CHARGE" => {
            let mut it = parts;
            let (Some(Ok(bytes)), Some(Ok(ops))) = (it.next().map(parse_u64), it.next().map(parse_u64)) else {
                return "ERR args\n".into();
            };
            match state.client.charge_anonymous(anon_owner(), bytes, ops, now_ms) {
                Ok(()) => "OK\n".to_string(),
                Err(e) => format!("ERR {}\n", e),
            }
        }
        "BULK" => {
            let mode = parts.next().unwrap_or("held");
            let deadline = match mode {
                "held" => Some(2_000_000_000u64),
                "expired" | "soft" => Some(0u64),
                _ => None,
            };
            let heavy = ClassFeedbackScales {
                base_fp10: [1024, 665, 256, 51],
                elastic_fp10: [1024, 665, 256, 51],
                heavy_congestion: true,
                regime: CongestionRegime::HeavyCongestion,
            };
            let anon = VerifiedIdentity::anonymous(0, 1);
            let profile = r9_rbac::QuotaProfile::default_anon();
            let verdict = state.table.charge_request(
                &anon,
                &profile,
                None,
                &heavy,
                RequestKind::Data { bytes: 4096, is_bulk_stream_open: true },
                now_ms.saturating_mul(1_000_000),
                now_ms,
                mode == "soft",
                deadline,
            );
            match verdict {
                QuotaVerdict::Pace { wait_ns, .. } => format!("PACE wait_ns={}\n", wait_ns),
                QuotaVerdict::Allow { .. } => "ALLOW\n".to_string(),
                QuotaVerdict::Reject { reason } => format!("REJECT reason={:?}\n", reason),
            }
        }
        "CONTROL_CONGESTION" => {
            let heavy = ClassFeedbackScales {
                base_fp10: [1024, 665, 256, 51],
                elastic_fp10: [1024, 665, 256, 51],
                heavy_congestion: true,
                regime: CongestionRegime::HeavyCongestion,
            };
            let anon = VerifiedIdentity::anonymous(0, 1);
            let verdict = state.table.charge_request(
                &anon,
                &r9_rbac::QuotaProfile::default_anon(),
                None,
                &heavy,
                RequestKind::ExemptControl,
                now_ms.saturating_mul(1_000_000),
                now_ms,
                false,
                Some(0),
            );
            match verdict {
                QuotaVerdict::Allow { .. } => "ALLOW\n".to_string(),
                other => format!("ERR {other:?}\n"),
            }
        }
        "CHECKPOINT_STATUS" => {
            let Some(path) = &state.checkpoint_path else { return "ERR no checkpoint\n".into() };
            let mut store = FileCheckpointStore::new(path.clone());
            match store.load() {
                Ok(Some(bytes)) => {
                    let generation = LocalCheckpoint::decode(&bytes).map(|cp| cp.generation).unwrap_or(0);
                    format!("OK present=1 len={} gen={generation}\n", bytes.len())
                }
                _ => "OK present=0 len=0 gen=0\n".to_string(),
            }
        }
        "RESTORE_CHECKPOINT" => {
            let Some(path) = &state.checkpoint_path else { return "ERR no checkpoint\n".into() };
            let owner = owner_of(1001);
            let mut store = FileCheckpointStore::new(path.clone());
            let Some(snapshot) = (match store.load() { Ok(v) => v, Err(_) => None }) else {
                return "ERR missing\n".into();
            };
            let Ok(cp) = LocalCheckpoint::decode(&snapshot) else {
                return "ERR decode\n".into();
            };
            let before = state.client.lease_runtime(owner, now_ms);
            let first = state.client.restore_checkpoint_shared(&mut store, &snapshot, now_ms);
            let after = state.client.lease_runtime(owner, now_ms);
            let replay = state.client.restore_checkpoint_shared(&mut store, &snapshot, now_ms);
            let (bb, bo) = before.map(|v| (v.byte_remaining, v.op_remaining)).unwrap_or((0, 0));
            let (ab, ao) = after.map(|v| (v.byte_remaining, v.op_remaining)).unwrap_or((0, 0));
            format!(
                "first={} replay={} gen={} liability_bytes={} liability_ops={} before_bytes={bb} before_ops={bo} after_bytes={ab} after_ops={ao}\n",
                if first.is_ok() { "ok" } else { "err" },
                if replay.is_err() { "err" } else { "ok" },
                cp.generation,
                cp.max_further_bytes,
                cp.max_further_ops,
            )
        }
        "PROBE_ACQUIRE" => {
            let mut it = parts;
            let (Some(Ok(uid)), Some(Ok(bytes)), Some(Ok(ops)), Some(Ok(fids))) = (
                it.next().map(parse_u64),
                it.next().map(parse_u64),
                it.next().map(parse_u64),
                it.next().map(parse_u64),
            ) else { return "ERR args\n".into() };
            let dir = state.fixture_dir.clone();
            let mut read = |name: &str, limit: usize| read_fixture_file(&dir, name, limit);
            let Ok(fixture) = DomstateFixture::load(state.serving_slot, &mut read) else {
                return "ERR fixture\n".into();
            };
            let client = DomainQuotaClient::with_node(fixture.domain, fixture.serving_node_id, state.incarnation);
            let mut transport = DomstateTransport::new_with_clock(fixture, StdLinkFactory::default(), clock_secs).with_random(std_random_u64);
            let mut h = Blake3::new();
            h.update(b"quotanode probe\0");
            h.update(&state.node_id);
            h.update(&uid.to_le_bytes());
            h.update(&bytes.to_le_bytes());
            h.update(&ops.to_le_bytes());
            h.update(&fids.to_le_bytes());
            h.update(&now_ms.to_le_bytes());
            let digest = h.finalize();
            let mut req_id = [0u8; 16];
            req_id.copy_from_slice(&digest[..16]);
            let mut lease_id = [0u8; 16];
            lease_id.copy_from_slice(&digest[16..32]);
            if req_id == ZERO_ID { req_id[0] = 1; }
            if lease_id == ZERO_ID { lease_id[0] = 2; }
            match client.acquire_from_service(
                &mut transport,
                req_id,
                lease_id,
                owner_of(uid),
                bytes,
                ops,
                fids,
                now_ms,
                now_ms,
            ) {
                Ok(_) => "OK allowed\n".to_string(),
                Err(err) => format!("OK refused reason={}\n", err.0),
            }
        }
        "SHUTDOWN" => {
            stop.store(true, Ordering::Release);
            "OK\n".to_string()
        }
        _ => "ERR unknown\n".to_string(),
    }
}

fn run_serve(args: &[String]) -> Result<(), String> {
    let config_path = args.windows(2).find(|p| p[0] == "--config").map(|p| p[1].clone())
        .ok_or("serve: --config required")?;
    let listen = args.windows(2).find(|p| p[0] == "--listen").map(|p| p[1].clone())
        .ok_or("serve: --listen required")?;
    let config = load_config_file(&config_path)?;
    let QuotaNodeConfig {
        fixture,
        fixture_dir,
        serving_slot,
        incarnation,
        grant,
        checkpoint_path,
        restore_owner: _,
    } = config;
    let node_id = fixture.serving_node_id;
    let checkpoint = checkpoint_path.clone().map(FileCheckpointStore::new);
    let client = Arc::new(DomainQuotaClient::with_node(
        fixture.domain,
        fixture.serving_node_id,
        incarnation,
    ));
    let transport = DomstateTransport::new_with_clock(fixture, StdLinkFactory::default(), clock_secs).with_random(std_random_u64);
    let mut runtime = QuotaRuntime::new(Arc::clone(&client), transport, grant, checkpoint)
        .with_clock(now_unix_ms, |ms| thread::sleep(Duration::from_millis(ms)));
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let worker = thread::spawn(move || {
        loop {
            runtime.step(now_unix_ms().max(1));
            for event in runtime.drain_events() {
                println!("{event}");
            }
            let _ = std::io::stdout().flush();
            if worker_stop.load(Ordering::Acquire) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        runtime.shutdown(now_unix_ms().max(1));
        for event in runtime.drain_events() {
            println!("{event}");
        }
        let _ = std::io::stdout().flush();
    });
    let state = Arc::new(AgentState {
        client,
        fixture_dir,
        serving_slot,
        incarnation,
        node_id,
        checkpoint_path,
        tokens: Mutex::new(BTreeMap::new()),
        table: PrincipalMeterTable::new(),
    });
    let listener = TcpListener::bind(listen.as_str()).map_err(|e| format!("bind {listen}: {e}"))?;
    println!("quota-node: serving node={} endpoint={listen}", hex_id(&state.node_id));
    let _ = std::io::stdout().flush();
    for stream in listener.incoming() {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let Ok(mut stream) = stream else { break };
        let reader = match stream.try_clone() {
            Ok(clone) => clone,
            Err(_) => continue,
        };
        let mut reader = std::io::BufReader::new(reader);
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let reply = handle_command(&state, &stop, line.trim());
                    if stream.write_all(reply.as_bytes()).is_err() {
                        break;
                    }
                    let _ = stream.flush();
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        if stop.load(Ordering::Acquire) {
            break;
        }
    }
    let _ = worker.join();
    println!("quota-node: shutdown complete node={}", hex_id(&state.node_id));
    Ok(())
}

fn witness_send(addr: &str, line: &str) -> Result<String, String> {
    let mut stream = TcpStream::connect(addr).map_err(|e| format!("connect {addr}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    stream.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    stream.write_all(b"\n").map_err(|e| e.to_string())?;
    let mut reply = String::new();
    let mut reader = std::io::BufReader::new(stream);
    reader.read_line(&mut reply).map_err(|e| e.to_string())?;
    Ok(reply)
}

fn wait_ok(addr: &str, line: &str, timeout: Duration) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    let mut last;
    loop {
        match witness_send(addr, line) {
            Ok(reply) if reply.starts_with("OK") || reply.starts_with("first=") || reply.starts_with("PACE") || reply.starts_with("ALLOW") || reply.starts_with("REJECT") => return Ok(reply),
            Ok(reply) => last = reply,
            Err(e) => last = e,
        }
        if Instant::now() >= deadline {
            return Err(format!("timeout waiting {line}: {last}"));
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn wait_kv(addr: &str, line: &str, key: &str, value: &str, timeout: Duration) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(reply) = witness_send(addr, line) {
            if reply.contains(&format!("{key}={value}")) {
                return Ok(reply);
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("timeout waiting {key}={value} for {line}"));
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn parse_kv(reply: &str, key: &str) -> Option<String> {
    reply.split_whitespace().find_map(|part| {
        part.strip_prefix(&format!("{key}=")).map(String::from)
    })
}

fn load_state(path: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Ok(text) = fs::read_to_string(path) {
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                out.insert(k.to_string(), v.to_string());
            }
        }
    }
    out
}

fn save_state(path: &str, state: &BTreeMap<String, String>) {
    let mut text = String::new();
    for (k, v) in state {
        text.push_str(&format!("{k}={v}\n"));
    }
    let _ = fs::write(path, text);
}

fn read_limits(fixture_dir: &str) -> BTreeMap<String, u64> {
    let mut limits = BTreeMap::new();
    if let Ok(text) = fs::read_to_string(format!("{fixture_dir}/limits.txt")) {
        for line in text.lines() {
            if let Some((k, v)) = line.trim().split_once('=') {
                if let Ok(n) = v.trim().parse::<u64>() {
                    limits.insert(k.trim().to_string(), n);
                }
            }
        }
    }
    limits
}

fn kv_u64(reply: &str, key: &str) -> u64 {
    parse_kv(reply, key).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
}

fn wait_lease_value(addr: &str, uid: u64, min_bytes: u64, timeout: Duration) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let last = match witness_send(addr, &format!("LEASE {uid}")) {
            Ok(reply) if reply.starts_with("OK") && kv_u64(&reply, "bytes") >= min_bytes => return Ok(reply),
            Ok(reply) => reply,
            Err(err) => err,
        };
        if Instant::now() >= deadline {
            return Err(format!("timeout waiting for lease on {addr}: {}", last.trim()));
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn run_witness(args: &[String]) -> Result<(), String> {
    let step = args.first().filter(|a| !a.starts_with("--")).ok_or("witness: step required")?.clone();
    let a = args.windows(2).find(|p| p[0] == "--a").map(|p| p[1].clone()).ok_or("witness: --a")?;
    let b = args.windows(2).find(|p| p[0] == "--b").map(|p| p[1].clone()).ok_or("witness: --b")?;
    let fixture_dir = args.windows(2).find(|p| p[0] == "--fixture").map(|p| p[1].clone()).ok_or("witness: --fixture")?;
    let state_path = args.windows(2).find(|p| p[0] == "--state").map(|p| p[1].clone()).unwrap_or("/tmp/quotanode-witness.state".to_string());
    let mut state = load_state(&state_path);
    match step.as_str() {
        "preflight" => {
            let info_a = wait_ok(&a, "INFO", Duration::from_secs(30))?;
            let info_b = wait_ok(&b, "INFO", Duration::from_secs(30))?;
            let node_a = parse_kv(&info_a, "node").ok_or("node A id missing")?;
            let node_b = parse_kv(&info_b, "node").ok_or("node B id missing")?;
            if node_a == node_b {
                return Err("serving nodes share a node id".into());
            }
            let _ = witness_send(&a, "SPEND 1001 1 1");
            let _ = witness_send(&b, "SPEND 1001 1 1");
            let lease_a = wait_lease_value(&a, 1001, 1, Duration::from_secs(30))?;
            let lease_b = wait_lease_value(&b, 1001, 1, Duration::from_secs(30))?;
            let limits = read_limits(&fixture_dir);
            let total_bytes = kv_u64(&lease_a, "bytes") + kv_u64(&lease_b, "bytes");
            let total_ops = kv_u64(&lease_a, "ops") + kv_u64(&lease_b, "ops");
            let total_fids = kv_u64(&lease_a, "fids") + kv_u64(&lease_b, "fids");
            let limit_bytes = *limits.get("bytes").unwrap_or(&0);
            let limit_ops = *limits.get("ops").unwrap_or(&0);
            let limit_fids = *limits.get("fids").unwrap_or(&0);
            if limit_bytes == 0 || limit_ops == 0 || limit_fids == 0 {
                return Err("limits.txt missing aggregate limits".into());
            }
            if total_bytes > limit_bytes || total_ops > limit_ops || total_fids > limit_fids {
                return Err(format!("aggregate grants {total_bytes}/{total_ops}/{total_fids} exceed limits {limit_bytes}/{limit_ops}/{limit_fids}"));
            }
            if total_bytes != limit_bytes || total_ops != limit_ops || total_fids != limit_fids {
                return Err(format!("two serving-node grants do not saturate aggregate: {total_bytes}/{total_ops}/{total_fids} vs {limit_bytes}/{limit_ops}/{limit_fids}"));
            }
            let count_a = witness_send(&a, "LEASE_COUNT")?;
            let count_b = witness_send(&b, "LEASE_COUNT")?;
            if !count_a.contains("count=1") || !count_b.contains("count=1") {
                return Err(format!("expected one lease per serving node: {count_a} {count_b}"));
            }
            let probe_a = witness_send(&a, "PROBE_ACQUIRE 2000 1 1 1")?;
            let probe_b = witness_send(&b, "PROBE_ACQUIRE 2000 1 1 1")?;
            if !probe_a.contains("refused") || !probe_b.contains("refused") {
                return Err(format!("aggregate ceiling not enforced: {probe_a} | {probe_b}"));
            }
            state.insert("expiry_a".into(), parse_kv(&lease_a, "expiry").unwrap_or("0".into()));
            state.insert("expiry_b".into(), parse_kv(&lease_b, "expiry").unwrap_or("0".into()));
            save_state(&state_path, &state);
            println!(
                "quota-witness: preflight-pass node-a={node_a} node-b={node_b} grants={total_bytes}/{total_ops}/{total_fids} limits={limit_bytes}/{limit_ops}/{limit_fids}"
            );
            println!("quota-witness: aggregate-ceiling ok");
        }
        "fid" => {
            let lease_a = wait_ok(&a, "LEASE 1001", Duration::from_secs(15))?;
            let lease_b = wait_ok(&b, "LEASE 1001", Duration::from_secs(15))?;
            let fids_a = kv_u64(&lease_a, "fids");
            let fids_b = kv_u64(&lease_b, "fids");
            if fids_a < 3 || fids_b < 1 {
                return Err(format!("fid grants too small: A={fids_a} B={fids_b}"));
            }
            let mut tokens_a = Vec::new();
            for _ in 0..fids_a {
                let reply = witness_send(&a, "MINT 1001 32")?;
                let tok = parse_kv(&reply, "token").ok_or_else(|| format!("mint A failed: {reply}"))?;
                tokens_a.push(tok);
            }
            let extra_a = witness_send(&a, "MINT 1001 32")?;
            if !extra_a.starts_with("ERR") {
                return Err(format!("extra FID mint unexpectedly allowed: {extra_a}"));
            }
            let fids_reply = witness_send(&a, "FIDS 1001")?;
            if !fids_reply.contains(&format!("open={fids_a}")) || !fids_reply.contains("headroom=0") {
                return Err(format!("FID headroom/open mismatch after mint: {fids_reply}"));
            }
            let mut tokens_b = Vec::new();
            for _ in 0..fids_b {
                let reply = witness_send(&b, "MINT 1001 32")?;
                let tok = parse_kv(&reply, "token").ok_or_else(|| format!("mint B failed: {reply}"))?;
                tokens_b.push(tok);
            }
            let extra_b = witness_send(&b, "MINT 1001 32")?;
            if !extra_b.starts_with("ERR") {
                return Err(format!("extra FID mint on B unexpectedly allowed: {extra_b}"));
            }
            // Clunk frees open slots but not lease headroom.
            let clunk1 = witness_send(&a, &format!("CLUNK 1001 {}", tokens_a[1]))?;
            let clunk2 = witness_send(&a, &format!("CLUNK 1001 {}", tokens_a[2]))?;
            if !clunk1.starts_with("OK") || !clunk2.starts_with("OK") {
                return Err(format!("clunk failed: {clunk1} {clunk2}"));
            }
            let after_clunk = witness_send(&a, "FIDS 1001")?;
            if !after_clunk.contains(&format!("open={}", fids_a - 2)) || !after_clunk.contains("headroom=0") {
                return Err(format!("clunk did not release open count exactly once: {after_clunk}"));
            }
            let double = witness_send(&a, &format!("CLUNK 1001 {}", tokens_a[1]))?;
            if !double.starts_with("ERR") {
                return Err(format!("double clunk allowed: {double}"));
            }
            let after_double = witness_send(&a, "FIDS 1001")?;
            if !after_double.contains(&format!("open={}", fids_a - 2)) {
                return Err(format!("double clunk changed open count: {after_double}"));
            }
            // Policy narrowing refuses new opens without touching existing FIDs.
            let narrow0 = witness_send(&a, "MINT 1001 0")?;
            let narrow_cur = witness_send(&a, &format!("MINT 1001 {}", fids_a - 2))?;
            if !narrow0.starts_with("ERR") || !narrow_cur.starts_with("ERR") {
                return Err(format!("policy narrowing admitted new FID: {narrow0} {narrow_cur}"));
            }
            let after_narrow = witness_send(&a, "FIDS 1001")?;
            if !after_narrow.contains(&format!("open={}", fids_a - 2)) {
                return Err(format!("policy narrowing changed open count: {after_narrow}"));
            }
            // Detach preserves used FIDs; clunk keeps working after detach.
            let detach = witness_send(&a, "DETACH 1001")?;
            if !detach.starts_with("OK") {
                return Err(format!("detach failed: {detach}"));
            }
            let after_detach = witness_send(&a, "FIDS 1001")?;
            if !after_detach.contains(&format!("open={}", fids_a - 2)) {
                return Err(format!("detach released used FIDs: {after_detach}"));
            }
            let keep_a = tokens_a.first().cloned().ok_or("no A token")?;
            let keep_b = tokens_b.first().cloned().ok_or("no B token")?;
            for tok in tokens_a.iter().skip(1) {
                if tok != &tokens_a[1] {
                    let _ = witness_send(&a, &format!("CLUNK 1001 {tok}"))?;
                }
            }
            for tok in tokens_b.iter().skip(1) {
                let _ = witness_send(&b, &format!("CLUNK 1001 {tok}"))?;
            }
            let open_a = witness_send(&a, "FIDS 1001")?;
            let open_b = witness_send(&b, "FIDS 1001")?;
            if !open_a.contains("open=1") || !open_b.contains("open=1") {
                return Err(format!("expected one surviving open FID per node: {open_a} | {open_b}"));
            }
            state.insert("fid_a".into(), keep_a);
            state.insert("fid_b".into(), keep_b);
            save_state(&state_path, &state);
            println!("quota-witness: fid-headroom ok {open_a}");
        }
        "outage_spend" => {
            let lease_a = wait_ok(&a, "LEASE 1001", Duration::from_secs(10))?;
            let lease_b = wait_ok(&b, "LEASE 1001", Duration::from_secs(10))?;
            state.insert("expiry_a".into(), parse_kv(&lease_a, "expiry").unwrap_or("0".into()));
            state.insert("expiry_b".into(), parse_kv(&lease_b, "expiry").unwrap_or("0".into()));
            save_state(&state_path, &state);
            let mut spent_a = 0u64;
            for _ in 0..80 {
                let reply = witness_send(&a, "SPEND 1001 100 10")?;
                if reply.starts_with("OK") {
                    spent_a += 1;
                } else {
                    break;
                }
            }
            if spent_a == 0 {
                return Err("no local allowance available before outage exhaustion on A".into());
            }
            let refused_a = witness_send(&a, "SPEND 1001 1 0")?;
            if !refused_a.starts_with("ERR") {
                return Err(format!("exhausted lease admitted data on A: {refused_a}"));
            }
            let control_a = witness_send(&a, "CONTROL 1001")?;
            if !control_a.starts_with("OK") {
                return Err(format!("control blocked during exhaustion on A: {control_a}"));
            }
            let mut spent_b = 0u64;
            for _ in 0..80 {
                let reply = witness_send(&b, "SPEND 1001 100 10")?;
                if reply.starts_with("OK") {
                    spent_b += 1;
                } else {
                    break;
                }
            }
            if spent_b == 0 {
                return Err("no local allowance available before outage exhaustion on B".into());
            }
            let refused_b = witness_send(&b, "SPEND 1001 1 0")?;
            if !refused_b.starts_with("ERR") {
                return Err(format!("exhausted lease admitted data on B: {refused_b}"));
            }
            let control_b = witness_send(&b, "CONTROL 1001")?;
            if !control_b.starts_with("OK") {
                return Err(format!("control blocked during exhaustion on B: {control_b}"));
            }
            println!("quota-witness: outage-local-spend ok spent-a={spent_a} spent-b={spent_b}");
        }
        "outage_expire" => {
            let expiry_a = state.get("expiry_a").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let expiry_b = state.get("expiry_b").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let latest = expiry_a.max(expiry_b);
            if latest == 0 {
                return Err("missing saved lease expiry".into());
            }
            let now = now_unix_ms();
            if latest > now {
                thread::sleep(Duration::from_millis(latest - now + 500));
            }
            let expired_a = witness_send(&a, "SPEND 1001 1 0")?;
            let expired_b = witness_send(&b, "SPEND 1001 1 0")?;
            if !expired_a.starts_with("ERR") || !expired_b.starts_with("ERR") {
                return Err(format!("expired lease admitted data: A={expired_a} B={expired_b}"));
            }
            let control_a = witness_send(&a, "CONTROL 1001")?;
            let control_b = witness_send(&b, "CONTROL 1001")?;
            if !control_a.starts_with("OK") || !control_b.starts_with("OK") {
                return Err(format!("control blocked at expiry: A={control_a} B={control_b}"));
            }
            let fids = witness_send(&a, "FIDS 1001")?;
            if !fids.contains("open=1") || !fids.contains("headroom=0") {
                return Err(format!("used FID did not survive expiry: {fids}"));
            }
            let detach = witness_send(&a, "DETACH 1001")?;
            if !detach.starts_with("OK") {
                return Err(format!("detach at expiry failed: {detach}"));
            }
            let after_detach = witness_send(&a, "FIDS 1001")?;
            if !after_detach.contains("open=1") {
                return Err(format!("used FID did not survive expiry/detach: {after_detach}"));
            }
            if let Some(tok) = state.get("fid_a") {
                let clunk = witness_send(&a, &format!("CLUNK 1001 {tok}"))?;
                if !clunk.starts_with("OK") {
                    return Err(format!("clunk after expiry failed: {clunk}"));
                }
                let double = witness_send(&a, &format!("CLUNK 1001 {tok}"))?;
                if !double.starts_with("ERR") {
                    return Err(format!("double clunk after expiry allowed: {double}"));
                }
                let zero = witness_send(&a, "FIDS 1001")?;
                if !zero.contains("open=0") {
                    return Err(format!("clunk after expiry did not release used FID: {zero}"));
                }
            }
            let exp_b = witness_send(&b, "FIDS 1001")?;
            if !exp_b.contains("open=1") {
                return Err(format!("used FID did not survive expiry on B: {exp_b}"));
            }
            let expiry = witness_send(&b, "SESSION_EXPIRY 1001")?;
            if !expiry.contains("released=1") || !expiry.contains("open=0") {
                return Err(format!("session expiry did not release used FID once: {expiry}"));
            }
            let again = witness_send(&b, "SESSION_EXPIRY 1001")?;
            if !again.contains("released=0") {
                return Err(format!("session expiry released same FID twice: {again}"));
            }
            println!("quota-witness: outage-expiry-and-control ok");
        }
        "recover" => {
            let deadline = Instant::now() + Duration::from_secs(45);
            let mut resumed_a = false;
            let mut resumed_b = false;
            loop {
                if !resumed_a {
                    let spend = witness_send(&a, "SPEND 1001 1 0")?;
                    if spend.starts_with("OK") {
                        resumed_a = true;
                    } else {
                        let control = witness_send(&a, "CONTROL 1001")?;
                        if !control.starts_with("OK") {
                            return Err(format!("control blocked during recovery on A: {control}"));
                        }
                    }
                }
                if !resumed_b {
                    let spend = witness_send(&b, "SPEND 1001 1 0")?;
                    if spend.starts_with("OK") {
                        resumed_b = true;
                    } else {
                        let control = witness_send(&b, "CONTROL 1001")?;
                        if !control.starts_with("OK") {
                            return Err(format!("control blocked during recovery on B: {control}"));
                        }
                    }
                }
                if resumed_a && resumed_b {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(format!("quorum renewal did not resume data: A={resumed_a} B={resumed_b}"));
                }
                thread::sleep(Duration::from_millis(300));
            }
            println!("quota-witness: quorum-renewal-recovery ok");
        }
        "anon" => {
            let mut children = BTreeMap::new();
            for i in 0..32u8 {
                let id = [0x40 + (i % 32); 16];
                let reply = witness_send(&a, &format!("ANON_BIND {}", hex_id(&id)))?;
                let child = parse_kv(&reply, "child").ok_or_else(|| format!("bind {i}: {reply}"))?;
                if child != i.to_string() {
                    return Err(format!("unexpected child {child} for slot {i}"));
                }
                let expected = child.clone();
                children.insert(i, child);
                let rebind = witness_send(&a, &format!("ANON_BIND {}", hex_id(&id)))?;
                if parse_kv(&rebind, "child") != Some(expected) {
                    return Err(format!("rebind changed child: {rebind}"));
                }
            }
            let existing = witness_send(&a, "ANON_BIND 41414141414141414141414141414141")?;
            if parse_kv(&existing, "child") != Some("1".into()) {
                return Err(format!("existing child changed at exhaustion: {existing}"));
            }
            let full = witness_send(&a, "ANON_BIND 7f7f7f7f7f7f7f7f7f7f7f7f7f7f7f7f")?;
            if !full.starts_with("ERR") {
                return Err(format!("33rd anonymous child unexpectedly allocated: {full}"));
            }
            let release = witness_send(&a, "ANON_RELEASE 40404040404040404040404040404040")?;
            if !release.starts_with("OK") {
                return Err(format!("release failed: {release}"));
            }
            let reuse = witness_send(&a, "ANON_BIND 7f7f7f7f7f7f7f7f7f7f7f7f7f7f7f7f")?;
            if parse_kv(&reuse, "child") != Some("0".into()) {
                return Err(format!("released child not reused: {reuse}"));
            }
            let existing = witness_send(&a, "ANON_BIND 42424242424242424242424242424242")?;
            if parse_kv(&existing, "child") != Some("2".into()) {
                return Err(format!("existing child changed after rebind: {existing}"));
            }
            println!("quota-witness: anon-children-rebind-exhaust ok");
        }
        "congestion" => {
            let held = witness_send(&a, "BULK held")?;
            let wait = kv_u64(&held, "wait_ns");
            if !held.starts_with("PACE") || wait == 0 || wait > MAX_SERVER_PACE_NS {
                return Err(format!("heavy bulk not bounded-deferred: {held}"));
            }
            let expired = witness_send(&a, "BULK expired")?;
            if !expired.starts_with("REJECT") || !expired.contains("BulkDeniedOnCongestion") {
                return Err(format!("expired congestion did not refuse with quota status: {expired}"));
            }
            let soft = witness_send(&a, "BULK soft")?;
            if !soft.starts_with("REJECT") || !soft.contains("BulkDeniedOnCongestion") {
                return Err(format!("soft-mount congestion did not refuse: {soft}"));
            }
            let control = witness_send(&a, "CONTROL_CONGESTION")?;
            if !control.starts_with("ALLOW") {
                return Err(format!("control shaped under congestion: {control}"));
            }
            println!("quota-witness: congestion-defer-refuse-control ok wait_ns={wait}");
        }
        "checkpoint" => {
            let initial = wait_kv(&a, "CHECKPOINT_STATUS", "present", "1", Duration::from_secs(20))?;
            let gen0 = kv_u64(&initial, "gen");
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let status = witness_send(&a, "CHECKPOINT_STATUS")?;
                if status.contains("present=1") && kv_u64(&status, "gen") != gen0 {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(format!("no fresh checkpoint after recovery (gen0={gen0})"));
                }
                thread::sleep(Duration::from_millis(100));
            }
            let restore = witness_send(&a, "RESTORE_CHECKPOINT")?;
            if !restore.contains("first=ok") || !restore.contains("replay=err") {
                return Err(format!("stale checkpoint replay/liability failed: {restore}"));
            }
            let before_bytes = kv_u64(&restore, "before_bytes");
            let before_ops = kv_u64(&restore, "before_ops");
            let after_bytes = kv_u64(&restore, "after_bytes");
            let after_ops = kv_u64(&restore, "after_ops");
            let liab_bytes = kv_u64(&restore, "liability_bytes");
            let liab_ops = kv_u64(&restore, "liability_ops");
            if liab_bytes == 0 || liab_bytes > 4096 || liab_ops > 64 {
                return Err(format!("bad checkpoint liability window: {restore}"));
            }
            if after_bytes != before_bytes.saturating_sub(liab_bytes)
                || after_ops != before_ops.saturating_sub(liab_ops)
            {
                return Err(format!("liability window not fully charged: {restore}"));
            }
            let over = witness_send(&a, &format!("SPEND 1001 {} 0", after_bytes.saturating_add(1)))?;
            if !over.starts_with("ERR") {
                return Err(format!("admission beyond post-liability headroom allowed: {over}"));
            }
            let control = witness_send(&a, "CONTROL 1001")?;
            if !control.starts_with("OK") {
                return Err(format!("control blocked after liability charge: {control}"));
            }
            println!("quota-witness: stale-checkpoint-liability ok liability={liab_bytes}/{liab_ops} before={before_bytes}/{before_ops} after={after_bytes}/{after_ops}");
        }
        "shutdown" => {
            let ra = witness_send(&a, "SHUTDOWN")?;
            let rb = witness_send(&b, "SHUTDOWN")?;
            if !ra.starts_with("OK") || !rb.starts_with("OK") {
                return Err(format!("shutdown refused: {ra} {rb}"));
            }
            println!("quota-witness: shutdown-requested ok");
            println!("quota-witness: PASS");
        }
        _ => return Err(format!("witness: unknown step {step}")),
    }
    let _ = std::io::stdout().flush();
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("serve") => run_serve(&args[1..]),
        Some("witness") => run_witness(&args[1..]),
        Some("--version") => {
            println!("quotanode 0.1.0");
            Ok(())
        }
        _ => Err("usage: quotanode serve --config PATH --listen ADDR:PORT | witness STEP ...".to_string()),
    };
    if let Err(e) = result {
        eprintln!("quotanode: ERROR {e}");
        std::process::exit(1);
    }
}
