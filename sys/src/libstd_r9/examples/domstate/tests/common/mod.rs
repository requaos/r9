#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use crypto::identity::{AuthorityKey, Domain, IssuerId, KeyId, RootPin};
use crypto::key::{DalekEd25519, Ed25519Signer};
use domstate::machine::StateMachine;
use domstate::membership::{
    Membership, SignedBootstrapPermit, StaticConfig,
};
use domstate::raft::{RaftNode, Role};
use domstate::storage::{BlockDevice, ConsensusStore, DevError, DurableBlockDevice, DurabilityCapability};
use domstate::transport::{AuthenticatedMessage, RaftMessage, Transport};
use domstate::{Id, Result};

// ---------------------------------------------------------------------------
// Minimal JSON parser for the frozen fixture (avoids a host serde dependency)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(i64),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
}

impl Json {
    pub fn get(&self, key: &str) -> &Json {
        match self {
            Json::Obj(map) => map.get(key).unwrap_or(&Json::Null),
            _ => panic!("json: not an object"),
        }
    }
    pub fn arr(&self) -> &[Json] {
        match self {
            Json::Arr(items) => items,
            _ => panic!("json: not an array"),
        }
    }
    pub fn s(&self) -> &str {
        match self {
            Json::Str(text) => text,
            _ => panic!("json: not a string"),
        }
    }
    pub fn i(&self) -> i64 {
        match self {
            Json::Num(n) => *n,
            _ => panic!("json: not a number"),
        }
    }
    pub fn b(&self) -> bool {
        match self {
            Json::Bool(v) => *v,
            _ => panic!("json: not a bool"),
        }
    }
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.at < self.bytes.len() && self.bytes[self.at].is_ascii_whitespace() {
            self.at += 1;
        }
    }
    fn peek(&self) -> u8 {
        *self.bytes.get(self.at).unwrap_or(&0)
    }
    fn take(&mut self) -> u8 {
        let b = self.peek();
        self.at += 1;
        b
    }
    fn parse_value(&mut self) -> Result<Json> {
        self.skip_ws();
        match self.peek() {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => Ok(Json::Str(self.parse_string()?)),
            b't' => {
                self.expect(b"true")?;
                Ok(Json::Bool(true))
            }
            b'f' => {
                self.expect(b"false")?;
                Ok(Json::Bool(false))
            }
            b'n' => {
                self.expect(b"null")?;
                Ok(Json::Null)
            }
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(domstate::Error::new("json: unexpected token")),
        }
    }
    fn expect(&mut self, want: &[u8]) -> Result<()> {
        if self.bytes.get(self.at..self.at + want.len()) != Some(want) {
            return Err(domstate::Error::new("json: expected literal"));
        }
        self.at += want.len();
        Ok(())
    }
    fn parse_object(&mut self) -> Result<Json> {
        self.take();
        let mut map = BTreeMap::new();
        loop {
            self.skip_ws();
            if self.peek() == b'}' {
                self.take();
                return Ok(Json::Obj(map));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.take() != b':' {
                return Err(domstate::Error::new("json: expected colon"));
            }
            let value = self.parse_value()?;
            map.insert(key, value);
            self.skip_ws();
            match self.take() {
                b',' => continue,
                b'}' => return Ok(Json::Obj(map)),
                _ => return Err(domstate::Error::new("json: expected comma or brace")),
            }
        }
    }
    fn parse_array(&mut self) -> Result<Json> {
        self.take();
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            if self.peek() == b']' {
                self.take();
                return Ok(Json::Arr(items));
            }
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.take() {
                b',' => continue,
                b']' => return Ok(Json::Arr(items)),
                _ => return Err(domstate::Error::new("json: expected comma or bracket")),
            }
        }
    }
    fn parse_string(&mut self) -> Result<String> {
        if self.take() != b'"' {
            return Err(domstate::Error::new("json: expected string"));
        }
        let mut out = String::new();
        loop {
            let b = self.take();
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self.take();
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let mut code = 0u32;
                            for _ in 0..4 {
                                let h = self.take();
                                let digit = match h {
                                    b'0'..=b'9' => u32::from(h - b'0'),
                                    b'a'..=b'f' => u32::from(h - b'a') + 10,
                                    b'A'..=b'F' => u32::from(h - b'A') + 10,
                                    _ => return Err(domstate::Error::new("json: bad unicode escape")),
                                };
                                code = (code << 4) | digit;
                            }
                            out.push(char::from_u32(code).ok_or(domstate::Error::new("json: bad unicode"))?);
                        }
                        _ => return Err(domstate::Error::new("json: bad escape")),
                    }
                }
                0 => return Err(domstate::Error::new("json: unterminated string")),
                _ => out.push(b as char),
            }
        }
    }
    fn parse_number(&mut self) -> Result<Json> {
        let start = self.at;
        if self.peek() == b'-' {
            self.at += 1;
        }
        while self.peek().is_ascii_digit() {
            self.at += 1;
        }
        let text = core::str::from_utf8(&self.bytes[start..self.at])
            .map_err(|_| domstate::Error::new("json: bad number"))?;
        let n = text.parse::<i64>().map_err(|_| domstate::Error::new("json: number overflow"))?;
        Ok(Json::Num(n))
    }
}

pub fn parse_json(text: &str) -> Json {
    let mut parser = Parser { bytes: text.as_bytes(), at: 0 };
    parser.parse_value().expect("fixture JSON parses")
}

pub fn fixture() -> Json {
    parse_json(include_str!("../fixtures/d17-d31-contract-v1.json"))
}

pub fn decode_hex(text: &str) -> Vec<u8> {
    assert!(text.len().is_multiple_of(2), "hex length");
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for pair in bytes.chunks_exact(2) {
        let nibble = |b: u8| match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => panic!("bad hex digit"),
        };
        out.push((nibble(pair[0]) << 4) | nibble(pair[1]));
    }
    out
}

pub fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn id_from_hex(text: &str) -> Id {
    decode_hex(text).try_into().expect("16-byte id")
}

pub fn hash_from_hex(text: &str) -> [u8; 32] {
    decode_hex(text).try_into().expect("32-byte hash")
}

pub fn fixture_pin(f: &Json) -> RootPin {
    let m = f.get("membership");
    let domain = id_from_hex(m.get("domain_hex").s());
    let issuer = id_from_hex(m.get("issuer_id_hex").s());
    let pubkey = hash_from_hex(m.get("public_key_hex").s());
    RootPin {
        domain: Domain(domain),
        key: AuthorityKey {
            issuer_id: IssuerId::new(issuer).expect("issuer"),
            kid: KeyId::new(m.get("signer_kid").i() as u16).expect("kid"),
            ed25519_pub: pubkey,
        },
    }
}

pub fn fixture_permit(f: &Json, pin: &RootPin) -> SignedBootstrapPermit {
    let record = decode_hex(f.get("membership").get("record_hex").s());
    SignedBootstrapPermit::from_bytes(&record, pin).expect("fixture membership permit")
}

pub fn fixture_membership(f: &Json) -> Membership {
    let record = decode_hex(f.get("membership").get("record_hex").s());
    Membership::decode(&record).expect("fixture membership decodes")
}

pub fn fixture_config(f: &Json, pin: &RootPin) -> StaticConfig {
    fixture_membership(f).verify(pin).expect("fixture membership verifies")
}

pub fn sign_membership(
    pin: &RootPin,
    seed: &[u8; 32],
    seq: u64,
    cluster_id: Id,
    voters: [Id; 3],
    endpoints: [domstate::membership::Endpoint; 3],
) -> Membership {
    Membership::build_signed(
        pin.key.kid.get(),
        seq,
        pin.domain.0,
        cluster_id,
        *pin.key.issuer_id.as_bytes(),
        voters,
        endpoints,
        pin,
        seed,
    )
    .expect("test membership signs")
}

pub fn test_pin(seed: &[u8; 32]) -> RootPin {
    let domain = [0x91; 16];
    let issuer = [0x92; 16];
    let kid = KeyId::new(3).unwrap();
    RootPin {
        domain: Domain(domain),
        key: AuthorityKey {
            issuer_id: IssuerId::new(issuer).unwrap(),
            kid,
            ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
        },
    }
}

// ---------------------------------------------------------------------------
// Durable test devices
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct FastDurableDevice {
    data: Vec<u8>,
}

impl FastDurableDevice {
    pub fn new(size: usize) -> Self {
        Self { data: vec![0u8; size] }
    }
    pub fn from_bytes(data: Vec<u8>) -> Self {
        Self { data }
    }
    pub fn snapshot(&self) -> Vec<u8> {
        self.data.clone()
    }
}

impl BlockDevice for FastDurableDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::result::Result<(), DevError> {
        let start = offset as usize;
        let end = start.checked_add(buf.len()).ok_or(DevError::OutOfRange)?;
        if end > self.data.len() {
            return Err(DevError::OutOfRange);
        }
        buf.copy_from_slice(&self.data[start..end]);
        Ok(())
    }
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> std::result::Result<(), DevError> {
        let start = offset as usize;
        let end = start.checked_add(buf.len()).ok_or(DevError::OutOfRange)?;
        if end > self.data.len() {
            return Err(DevError::OutOfRange);
        }
        self.data[start..end].copy_from_slice(buf);
        Ok(())
    }
    fn flush(&mut self) -> std::result::Result<(), DevError> {
        Ok(())
    }
    fn size(&self) -> u64 {
        self.data.len() as u64
    }
}

impl DurableBlockDevice for FastDurableDevice {
    fn capability(&self) -> DurabilityCapability {
        DurabilityCapability::WriteThrough
    }
    fn flush(&mut self) -> std::result::Result<(), DevError> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevOp {
    Write { offset: u64, len: usize },
    Flush,
}

#[derive(Clone)]
pub struct CrashDevice {
    inner: Arc<Mutex<CrashInner>>,
}

#[derive(Clone)]
pub struct CrashInner {
    pub size: usize,
    pub volatile: Vec<u8>,
    pub durable: Vec<u8>,
    pub ops: Vec<DevOp>,
    pub flush_snapshots: Vec<Vec<u8>>,
    pub flush_count: usize,
    pub fail_next_write: bool,
    pub fail_next_flush: bool,
    pub fail_flush_at: Option<usize>,
    pub fail_write_at: Option<usize>,
    pub write_count: usize,
}

impl CrashDevice {
    pub fn new(size: usize) -> Self {
        Self::from_durable(size, vec![0u8; size])
    }
    pub fn from_durable(size: usize, durable: Vec<u8>) -> Self {
        assert_eq!(durable.len(), size);
        Self {
            inner: Arc::new(Mutex::new(CrashInner {
                size,
                volatile: durable.clone(),
                durable,
                ops: Vec::new(),
                flush_snapshots: Vec::new(),
                flush_count: 0,
                fail_next_write: false,
                fail_next_flush: false,
                fail_flush_at: None,
                fail_write_at: None,
                write_count: 0,
            })),
        }
    }
    pub fn durable_copy(&self) -> Vec<u8> {
        self.inner.lock().unwrap().durable.clone()
    }
    pub fn crash_copy(&self) -> Self {
        let inner = self.inner.lock().unwrap();
        let size = inner.size;
        let durable = inner.durable.clone();
        drop(inner);
        Self::from_durable(size, durable)
    }
    pub fn ops(&self) -> Vec<DevOp> {
        self.inner.lock().unwrap().ops.clone()
    }
    pub fn clear_ops(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.ops.clear();
        inner.flush_snapshots.clear();
    }
    pub fn flush_snapshots(&self) -> Vec<Vec<u8>> {
        self.inner.lock().unwrap().flush_snapshots.clone()
    }
    pub fn flush_count(&self) -> usize {
        self.inner.lock().unwrap().flush_count
    }
    pub fn fail_next_write(&self) {
        self.inner.lock().unwrap().fail_next_write = true;
    }
    pub fn fail_next_flush(&self) {
        self.inner.lock().unwrap().fail_next_flush = true;
    }
    pub fn fail_flush_at(&self, count: usize) {
        self.inner.lock().unwrap().fail_flush_at = Some(count);
    }
    pub fn fail_write_at(&self, count: usize) {
        self.inner.lock().unwrap().fail_write_at = Some(count);
    }
    pub fn clear_failures(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.fail_next_write = false;
        inner.fail_next_flush = false;
        inner.fail_flush_at = None;
        inner.fail_write_at = None;
    }
}

impl BlockDevice for CrashDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::result::Result<(), DevError> {
        let inner = self.inner.lock().unwrap();
        let start = offset as usize;
        let end = start.checked_add(buf.len()).ok_or(DevError::OutOfRange)?;
        if end > inner.size {
            return Err(DevError::OutOfRange);
        }
        buf.copy_from_slice(&inner.volatile[start..end]);
        Ok(())
    }
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> std::result::Result<(), DevError> {
        let mut inner = self.inner.lock().unwrap();
        let start = offset as usize;
        let end = start.checked_add(buf.len()).ok_or(DevError::OutOfRange)?;
        if end > inner.size {
            return Err(DevError::OutOfRange);
        }
        inner.write_count += 1;
        if inner.fail_next_write || inner.fail_write_at == Some(inner.write_count) {
            inner.fail_next_write = false;
            return Err(DevError::Io);
        }
        inner.volatile[start..end].copy_from_slice(buf);
        inner.ops.push(DevOp::Write { offset, len: buf.len() });
        Ok(())
    }
    fn flush(&mut self) -> std::result::Result<(), DevError> {
        Ok(())
    }
    fn size(&self) -> u64 {
        self.inner.lock().unwrap().size as u64
    }
}

impl DurableBlockDevice for CrashDevice {
    fn capability(&self) -> DurabilityCapability {
        DurabilityCapability::FlushFua
    }
    fn flush(&mut self) -> std::result::Result<(), DevError> {
        let mut inner = self.inner.lock().unwrap();
        inner.flush_count += 1;
        if inner.fail_next_flush || inner.fail_flush_at == Some(inner.flush_count) {
            inner.fail_next_flush = false;
            return Err(DevError::Io);
        }
        inner.durable = inner.volatile.clone();
        let snapshot = inner.durable.clone();
        inner.flush_snapshots.push(snapshot);
        inner.ops.push(DevOp::Flush);
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct WriteThroughDevice {
    inner: Arc<Mutex<Vec<u8>>>,
}

impl WriteThroughDevice {
    pub fn new(size: usize) -> Self {
        Self { inner: Arc::new(Mutex::new(vec![0u8; size])) }
    }
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self { inner: Arc::new(Mutex::new(bytes)) }
    }
    pub fn bytes(&self) -> Vec<u8> {
        self.inner.lock().unwrap().clone()
    }
}

impl BlockDevice for WriteThroughDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::result::Result<(), DevError> {
        let inner = self.inner.lock().unwrap();
        let start = offset as usize;
        let end = start.checked_add(buf.len()).ok_or(DevError::OutOfRange)?;
        if end > inner.len() {
            return Err(DevError::OutOfRange);
        }
        buf.copy_from_slice(&inner[start..end]);
        Ok(())
    }
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> std::result::Result<(), DevError> {
        let mut inner = self.inner.lock().unwrap();
        let start = offset as usize;
        let end = start.checked_add(buf.len()).ok_or(DevError::OutOfRange)?;
        if end > inner.len() {
            return Err(DevError::OutOfRange);
        }
        inner[start..end].copy_from_slice(buf);
        Ok(())
    }
    fn flush(&mut self) -> std::result::Result<(), DevError> {
        Ok(())
    }
    fn size(&self) -> u64 {
        self.inner.lock().unwrap().len() as u64
    }
}

impl DurableBlockDevice for WriteThroughDevice {
    fn capability(&self) -> DurabilityCapability {
        DurabilityCapability::WriteThrough
    }
    fn flush(&mut self) -> std::result::Result<(), DevError> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Test state machine and deterministic transport bus
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TestMachine {
    pub counter: u64,
    pub commands_applied: u64,
    pub apply_log: Vec<u64>,
    pub effects: BTreeMap<Id, u64>,
}

impl StateMachine for TestMachine {
    fn apply(&mut self, index: u64, _term: u64, request_id: Id, payload: &[u8]) -> Vec<u8> {
        self.apply_log.push(index);
        if request_id == [0u8; 16] {
            return Vec::new();
        }
        *self.effects.entry(request_id).or_insert(0) += 1;
        self.counter = self.counter.saturating_add(1);
        self.commands_applied = self.commands_applied.saturating_add(1);
        let mut reply = Vec::with_capacity(8 + payload.len());
        reply.extend_from_slice(&self.counter.to_le_bytes());
        reply.extend_from_slice(payload);
        reply
    }
    fn snapshot(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16);
        out.extend_from_slice(&self.counter.to_le_bytes());
        out.extend_from_slice(&self.commands_applied.to_le_bytes());
        out
    }
    fn restore(&mut self, state: &[u8]) -> Result<()> {
        if state.len() != 16 {
            return Err(domstate::Error::new("test machine: bad snapshot"));
        }
        self.counter = u64::from_le_bytes(state[0..8].try_into().unwrap());
        self.commands_applied = u64::from_le_bytes(state[8..16].try_into().unwrap());
        self.apply_log.clear();
        self.effects.clear();
        Ok(())
    }
}

#[derive(Default)]
pub struct TestBus {
    pub queues: BTreeMap<Id, VecDeque<AuthenticatedMessage>>,
}

impl TestBus {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn take_for(&mut self, id: Id) -> Vec<AuthenticatedMessage> {
        self.queues.remove(&id).map(|q| q.into_iter().collect()).unwrap_or_default()
    }
    pub fn push(&mut self, to: Id, message: AuthenticatedMessage) {
        self.queues.entry(to).or_default().push_back(message);
    }
    pub fn pending(&self) -> usize {
        self.queues.values().map(VecDeque::len).sum()
    }
}

impl Transport for TestBus {
    fn send(&mut self, _from: Id, to: Id, message: RaftMessage) {
        let header = message.header();
        self.push(
            to,
            AuthenticatedMessage {
                from: header.sender,
                from_incarnation: header.sender_incarnation,
                authenticated: true,
                message,
            },
        );
    }
    fn recv(&mut self, to: Id) -> Vec<AuthenticatedMessage> {
        self.take_for(to)
    }
}

pub type FastNode = RaftNode<WriteThroughDevice, TestMachine>;

pub struct Cluster {
    pub nodes: Vec<FastNode>,
    pub bus: TestBus,
    pub now_ns: u64,
    pub pin: RootPin,
    pub config: StaticConfig,
    pub permit: SignedBootstrapPermit,
}

impl Cluster {
    pub fn new(seeds: [u64; 3]) -> Self {
        let f = fixture();
        let pin = fixture_pin(&f);
        let permit = fixture_permit(&f, &pin);
        let config = permit.config().clone();
        let mut nodes = Vec::new();
        for (i, seed) in seeds.into_iter().enumerate() {
            let dev = WriteThroughDevice::new(2 * 1024 * 1024);
            let store = ConsensusStore::initialize(
                dev,
                &pin,
                &permit,
                config.voters[i],
                1,
            )
            .expect("initialize replica");
            let node = RaftNode::open(store, TestMachine::default(), seed, 0)
                .expect("open replica");
            nodes.push(node);
        }
        Self { nodes, bus: TestBus::new(), now_ns: 0, pin, config, permit }
    }

    pub fn tick_all(&mut self) -> Result<()> {
        for node in &mut self.nodes {
            node.tick(self.now_ns, &mut self.bus).map_err(domstate::Error::from)?;
        }
        Ok(())
    }

    pub fn deliver_all(&mut self) -> Result<usize> {
        let mut delivered = 0usize;
        for _ in 0..10_000 {
            let mut any = false;
            for node in &mut self.nodes {
                let id = node.local_id();
                let messages = self.bus.take_for(id);
                for message in messages {
                    node.handle_message(self.now_ns, &message, &mut self.bus).map_err(domstate::Error::from)?;
                    delivered += 1;
                    any = true;
                }
            }
            if !any && self.bus.pending() == 0 {
                break;
            }
        }
        Ok(delivered)
    }

    pub fn step(&mut self) -> Result<()> {
        self.tick_all()?;
        self.deliver_all()?;
        Ok(())
    }

    pub fn advance(&mut self, ns: u64) {
        self.now_ns = self.now_ns.saturating_add(ns);
    }

    pub fn leaders_by_term(&self) -> BTreeMap<u64, Vec<usize>> {
        let mut out: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
        for (i, node) in self.nodes.iter().enumerate() {
            if node.role() == Role::Leader {
                out.entry(node.current_term()).or_default().push(i);
            }
        }
        out
    }

    pub fn elect_leader(&mut self) -> Result<usize> {
        for _ in 0..20_000 {
            self.step()?;
            for (i, node) in self.nodes.iter().enumerate() {
                if node.role() == Role::Leader && node.is_leader_ready() {
                    self.deliver_all()?;
                    return Ok(i);
                }
            }
            self.advance(1_000_000);
        }
        Err(domstate::Error::new("cluster: no leader elected"))
    }

    pub fn commit_command(
        &mut self,
        leader: usize,
        request_id: Id,
        payload: Vec<u8>,
    ) -> Result<domstate::raft::ProposalOutcome> {
        let outcome = self.nodes[leader]
            .propose(self.now_ns, request_id, payload, &mut self.bus)
            .map_err(domstate::Error::from)?;
        for _ in 0..20_000 {
            self.step()?;
            if let Some(reply) = self.nodes[leader].reply(&request_id).map(|r| r.to_vec()) {
                return Ok(domstate::raft::ProposalOutcome::Applied {
                    index: self.nodes[leader].hard_state().last_applied_index,
                    reply,
                });
            }
            self.advance(1_000_000);
        }
        let _ = outcome;
        Err(domstate::Error::new("cluster: command not committed"))
    }
}
