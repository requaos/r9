//! Certified BulkPage multipath pins (plan 06-23, DIST-21).
//!
//! Frozen named verification matrix rows exercised here:
//!   MULTIPATH_ROUND_ROBIN_AFFINITY_FAILOVER
//!   MULTIPATH_METADATA_CONTROL_SINGLE_PATH
//!
//! These tests build real certified `ExportSession`/`Session` pairs over
//! `TransportConfig::datagram(msize)` with two authenticated endpoints per
//! peer, and pin the frozen certified server offer, required-mount policy,
//! route scheduling/failover invariants, Metadata/Control single-path
//! behavior, and the shared global reliability windows.

mod common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, CrlState,
    Domain, GROUP_LIMITS, IssuerId, KeyId, ParsedCredential, Principal, RootPin, Serial, Subject,
    Uid, VerifiedCrl, directory,
};
use crypto::key::{DalekEd25519, Ed25519Signer, Key};
use crypto::lane::MeshLane;
use crypto::mac::Blake3;
use ds::idset64::IdSet64;
use port::chan::msg::{self, Msg};
use port::chan::tlv::{Exts, SackNack};
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Header, MeshRouteHeader};
use port::chan::{HEADER_LEN, MESH_ROUTE_HDR_LEN, NOTAG, VERSION_AEAD};
use port::dat::{OREAD, Qid};
use port::devcons;
use port::devmnt::{
    self, ClientBootstrapDriver, Dialect, FactotumRpcChan, Mnt, MntAuthError, MntIo, Negotiated,
};
use port::exportfs::{
    CertifiedExport, DialectDecision, ExportAuthority, ExportSession, ExportVfs, RbacPolicyHandle,
    ServerBootstrapDriver, SimpleVfs,
};
use port::features::{
    CERTIFIED_SERVER_FEATURES, FEAT_BURST_FENCED_WRITES, FEAT_DATAGRAM_WINDOW, FEAT_MULTIPATH,
    FEAT_SACK_NACK, FeatureMask, FeaturePolicyError, ServerFeaturePolicy, certified_client_policy,
    dependency_closure, negotiate, validate_certified_multipath,
};
use port::fid::VolatilityClass;
use port::mcslock::Lock;
use port::mesh_route::{
    AffinityKey, Endpoint, MeshPeer, RouteHealth, RouteId, RouteSealError, RouteInfo,
};
use port::ras::OpenFormat;
use r9_rbac::membership::{
    PolicyLimits,
    writer::{Mapping, Policy as MemberPolicy, Provider as MemberProvider, VerifiedLabels},
};
use r9_rbac::wire::scope_path_hash64;
use r9_rbac::{
    DecodedPolicy, DecodedRbacHeader, DirectoryLabels, PermMask, PrincipalRecord, ProviderRecord,
    QuotaPolicy, ScopeMode, ScopeRecord, ScopeRuleEntry,
};

const MSIZE: u32 = 8192;
const PAGE_LEN: usize = 4096;
const WIDE: u64 = 4_294_967_297;
const SEED: [u8; 32] = [3; 32];
const SECRET: [u8; 32] = [0x55; 32];
const CLIENT_NODE: [u8; 16] = [0x11; 16];

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn endpoint(local: u8, last: u8, port: u16) -> Endpoint {
    let mut addr = [0u8; 16];
    addr[0] = local;
    addr[10] = 0xff;
    addr[11] = 0xff;
    addr[12] = 10;
    addr[13] = 0;
    addr[14] = 0;
    addr[15] = last;
    Endpoint::new(addr, port)
}

fn encode(message: &Msg) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).expect("body encodes");
    out
}

fn plain_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

struct ScriptState {
    incoming: VecDeque<u8>,
    written: Vec<Vec<u8>>,
}

struct ScriptIo {
    state: Arc<Mutex<ScriptState>>,
    writer: bool,
}

impl MntIo for ScriptIo {
    fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
        if !self.writer {
            return Err("script: reader half cannot write");
        }
        self.state.lock().unwrap_or_else(|p| p.into_inner()).written.push(buf.to_vec());
        Ok(buf.len() as u64)
    }

    fn read_some(&mut self, buf: &mut [u8]) -> port::Result<u64> {
        if self.writer {
            return Ok(0);
        }
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let n = buf.len().min(state.incoming.len());
        for dst in buf[..n].iter_mut() {
            *dst = state.incoming.pop_front().expect("queued byte");
        }
        Ok(n as u64)
    }
}

fn script_pair(response: Vec<u8>) -> (Box<dyn MntIo>, Box<dyn MntIo>, Arc<Mutex<ScriptState>>) {
    let state = Arc::new(Mutex::new(ScriptState { incoming: response.into(), written: Vec::new() }));
    (
        Box::new(ScriptIo { state: Arc::clone(&state), writer: false }),
        Box::new(ScriptIo { state: Arc::clone(&state), writer: true }),
        state,
    )
}

struct MockFactotum;

impl FactotumRpcChan for MockFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(b"server exchange bytes".to_vec())
    }
    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(Key::from_bytes(SECRET))
    }
}

fn build_policy_domain(
    seq: u64,
    user_uid: u64,
    domain_hash: [u8; 16],
    scopes: &[(&str, PermMask)],
) -> RbacPolicyHandle {
    let mut list = scopes.to_vec();
    if let Some(pos) = list.iter().position(|(p, _)| *p == "/") {
        if pos != 0 {
            let root = list.remove(pos);
            list.insert(0, root);
        }
    } else {
        list.insert(0, ("/", PermMask::WALK));
    }
    let paths: Vec<&str> = list.iter().map(|(p, _)| *p).collect();
    let mut scope_records = Vec::new();
    for (i, (path, _)) in list.iter().enumerate() {
        let parent_scope_id = if i == 0 {
            0
        } else {
            let parent_path = match path.rfind('/') {
                Some(0) | None => "/",
                Some(pos) => &path[..pos],
            };
            paths.iter().position(|p| *p == parent_path).map(|idx| idx as u16).unwrap_or(0)
        };
        scope_records.push(ScopeRecord {
            scope_id: i as u16,
            parent_scope_id,
            canon_path: (*path).to_string(),
            path_hash64: scope_path_hash64(&domain_hash, path),
            scope_mode: if i == 0 { ScopeMode::PosixGroupSet } else { ScopeMode::ExplicitAcl },
            stateless_epoch: 1,
            flags: 0,
        });
    }
    let rules: Vec<ScopeRuleEntry> = list
        .iter()
        .enumerate()
        .map(|(i, (_, allow))| ScopeRuleEntry {
            scope_id: i as u16,
            role_id: 1,
            allow: *allow,
            guard_deny: PermMask::EMPTY,
        })
        .collect();
    let principals = vec![PrincipalRecord {
        provider_slot: 0,
        flags: 1,
        uid: uid(user_uid),
        mapped_uid: uid(user_uid),
        projected_groups: IdSet64::new(),
        active_roles: vec![1],
        overrides: Vec::new(),
    }];
    let providers = vec![ProviderRecord {
        provider_slot: 0,
        enabled: true,
        crl_fail_closed: true,
        provider_domain_hash: domain_hash,
        group_ceiling: IdSet64::new(),
        allowed_perm_ceiling: PermMask::ALL_V1,
        default_roles: Vec::new(),
        max_crl_staleness_sec: 0,
    }];
    let quota = QuotaPolicy::default();
    let decoded = DecodedPolicy {
        header: DecodedRbacHeader {
            issuer_kid: 1,
            flags: 0,
            policy_seq: seq,
            issued_epoch: 1,
            min_valid_epoch: 0,
            anon_perm_ceiling: PermMask::WALK.union(PermMask::READ),
            anon_flags: 0,
            anon_role_id: None,
            domain_hash,
            provider_count: 1,
            claim_count: 0,
            scope_count: scope_records.len() as u32,
            rule_count: rules.len() as u32,
            principal_count: 1,
            projection_count: 0,
            quota_profile_count: quota.profiles.len() as u32,
            quota_binding_count: quota.bindings.len() as u32,
            arena_byte_len: 0,
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            body_blake3: [0u8; 32],
            ed25519_sig: [0u8; 64],
        },
        providers,
        claims: Vec::new(),
        scopes: scope_records,
        scope_role_rules: rules,
        principals,
        projections: Vec::new(),
        quota,
        directory: DirectoryLabels {
            sequence: 1,
            digest: [0u8; 32],
            user_labels: Vec::new(),
            group_labels: Vec::new(),
            block_len: 56,
        },
    };
    Arc::new(Lock::new("certified-multipath-policy", decoded))
}

struct CertifiedAuthority {
    alive: AtomicBool,
    allow_permits: AtomicBool,
    policy: Option<RbacPolicyHandle>,
}

impl ExportAuthority for CertifiedAuthority {
    fn current(&self, binding: &CertifiedExport) -> bool {
        binding.origin == Principal::User(binding.leaf.domain, uid(WIDE))
            && binding.leaf.serial.get() == WIDE
            && binding.user == b"ada"
            && self.alive.load(Ordering::Acquire)
    }

    fn permits(&self, _binding: &CertifiedExport, base: &[u8], _msg: &Msg) -> bool {
        self.allow_permits.load(Ordering::Acquire) && base.starts_with(b"/") && !base.contains(&0)
    }

    fn policy(&self) -> Option<RbacPolicyHandle> {
        self.policy.clone()
    }
}

fn feature_exchange_config(
    server_policy: ServerFeaturePolicy,
    client_offer: FeatureMask,
    config: TransportConfig,
) -> (ExportSession, Session, FeatureMask) {
    let mut server = ServerBootstrapDriver::with_feature_policy(7, config, server_policy);
    let mut factotum = MockFactotum;
    let mut client = ClientBootstrapDriver::new(Role::Client, config);
    let tversion = plain_frame(
        wire::TVERSION,
        NOTAG,
        &encode(&Msg::Tversion {
            msize: config.msize,
            version: VERSION_AEAD.to_vec(),
            feature_mask: Some(client_offer),
        }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) =
        server.on_plain_frame(&tversion, &mut factotum).expect("server Tversion");
    match decision {
        Some(DialectDecision::NativeAead { negotiated_msize }) => {
            assert_eq!(negotiated_msize, config.msize)
        }
        other => panic!("expected NativeAead, got {other:?}"),
    }
    client.absorb(&rversion);
    let negotiated = match msg::decode_body(wire::RVERSION, &rversion[7..])
        .expect("Rversion decodes")
    {
        Msg::Rversion { feature_mask: Some(mask), .. } => mask,
        other => panic!("expected feature-aware Rversion, got {other:?}"),
    };
    for step in [
        plain_frame(
            wire::TAUTH,
            1,
            &encode(&Msg::Tauth { afid: 7, uname: b"ada".to_vec(), aname: Vec::new() }),
        ),
        plain_frame(
            wire::TWRITE,
            2,
            &encode(&Msg::Twrite {
                fid: 7,
                offset: 0,
                data: b"client exchange bytes".to_vec(),
            }),
        ),
        plain_frame(wire::TREAD, 3, &encode(&Msg::Tread { fid: 7, offset: 0, count: 512 })),
    ] {
        client.absorb(&step);
        let (reply, mut ready, _) =
            server.on_plain_frame(&step, &mut factotum).expect("plain step");
        client.absorb(&reply);
        if let Some(session) = ready.take() {
            let secret = factotum.session_secret().expect("secret");
            let client_session = client.finish(secret);
            return (*session, client_session, negotiated);
        }
    }
    panic!("handshake did not finish");
}

fn certified_datagram_session_with_config(
    server_policy: ServerFeaturePolicy,
    client_offer: FeatureMask,
    config: TransportConfig,
) -> (ExportSession, Session, Arc<CertifiedAuthority>, [u8; 32], [u8; 16]) {
    let pin = RootPin {
        domain: Domain::from_name("test"),
        key: AuthorityKey {
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            kid: KeyId::new(5).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&SEED),
        },
    };
    let domain = pin.domain;
    let user_uid = uid(WIDE);
    let groups = IdSet64::from_sorted_unique(&[WIDE]).unwrap();
    let fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id: pin.key.issuer_id,
            serial: Serial::new(WIDE).unwrap(),
        },
        issuer_kid: pin.key.kid,
        subject: Subject::User(user_uid),
        static_x25519_pub: [15; 32],
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[9; 32]),
        valid_from: 1,
        expires: 9,
    };
    let server_node = fields.node_id().0;
    let parsed =
        ParsedCredential::new(BundledCertificate::sign(fields, &groups, &SEED).unwrap(), None)
            .unwrap();
    let list = CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: 9 }
        .sign(&pin, &IdSet64::new(), &[], &SEED)
        .unwrap();
    let state = CrlState::restore(VerifiedCrl::verify(&list, &pin, 100).unwrap());
    let peer = parsed.verify(&pin, &fields.static_x25519_pub, 9, &state.fresh(100).unwrap()).unwrap();
    let users = b"4294967297:ada::\ng4294967297:import::\n";
    let sig = directory::sign(&pin, 1, users, &SEED).unwrap();
    let labels = VerifiedLabels::verify_users(&pin, "test", &sig, users, 1).unwrap();
    let limits = PolicyLimits { image_bytes: 4096, referenced_bytes: 4096, sets: GROUP_LIMITS };
    let image = MemberPolicy {
        domain,
        sequence: WIDE,
        issued_epoch: 1,
        min_valid_epoch: 1,
        providers: vec![MemberProvider {
            slot: 0,
            origin: domain,
            enabled: true,
            ceiling: groups.clone(),
        }],
        mappings: vec![Mapping {
            slot: 0,
            uid: user_uid,
            mapped_uid: user_uid,
            projected: groups.clone(),
        }],
        projections: vec![],
    }
    .sign(&labels, &SEED, limits)
    .unwrap();
    let verified_policy = labels.verify_policy(&image, 9, 1, limits).unwrap();
    let effective = verified_policy.resolve(0, &peer).unwrap();
    let token = [7; 32];
    let mut frame = vec![0; groups.encoded_len().unwrap()];
    groups.encode_into(&mut frame).unwrap();
    let mut grant = vec![0; 144];
    grant[..8].copy_from_slice(b"R9GRANT\0");
    grant[8..12].copy_from_slice(&(144 + frame.len() as u32).to_le_bytes());
    grant[12] = 3;
    grant[14] = 9;
    grant[16..32].copy_from_slice(&domain.0);
    grant[32..48].copy_from_slice(pin.key.issuer_id.as_bytes());
    grant[48..56].copy_from_slice(&WIDE.to_le_bytes());
    grant[56..64].copy_from_slice(&WIDE.to_le_bytes());
    grant[64..80].copy_from_slice(&domain.0);
    let mut h = Blake3::new();
    h.update(b"r9 mesh groups\0");
    h.update(&domain.0);
    h.update(&frame);
    grant[80..112].copy_from_slice(&h.finalize());
    grant[112..].copy_from_slice(&token);
    grant.extend_from_slice(&frame);
    let policy = build_policy_domain(7, WIDE, domain.0, &[("/", PermMask::ALL_V1)]);
    let (mut server, client, _negotiated) =
        feature_exchange_config(server_policy, client_offer, config);
    server.set_quota_table(Arc::new(port::quota_enforcer::PrincipalMeterTable::new()));
    server.set_peer(Some(server_node), Some(token));
    let authority = Arc::new(CertifiedAuthority {
        alive: AtomicBool::new(true),
        allow_permits: AtomicBool::new(true),
        policy: Some(Arc::clone(&policy)),
    });
    server.bind_certified(&peer, &effective, &grant, authority.clone()).unwrap();
    (server, client, authority, token, server_node)
}

fn certified_datagram_session(
    server_policy: ServerFeaturePolicy,
    client_offer: FeatureMask,
) -> (ExportSession, Session, Arc<CertifiedAuthority>, [u8; 32], [u8; 16]) {
    certified_datagram_session_with_config(
        server_policy,
        client_offer,
        TransportConfig::datagram(MSIZE),
    )
}

struct CountingVfs {
    inner: SimpleVfs,
    reads: usize,
    writes: usize,
}

impl CountingVfs {
    fn new(inner: SimpleVfs) -> CountingVfs {
        CountingVfs { inner, reads: 0, writes: 0 }
    }
}

impl ExportVfs for CountingVfs {
    fn root_qid(&self) -> Qid {
        self.inner.root_qid()
    }
    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        self.inner.walk(from, name)
    }
    fn open(
        &mut self,
        qid: &Qid,
        mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        self.inner.open(qid, mode, format)
    }
    fn read(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.reads += 1;
        self.inner.read(qid, offset, count)
    }
    fn write(
        &mut self,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        self.writes += 1;
        self.inner.write(qid, offset, data)
    }
    fn stat(&self, qid: &Qid) -> core::result::Result<Vec<u8>, &'static str> {
        self.inner.stat(qid)
    }
    fn clunk(&mut self, qid: &Qid) {
        self.inner.clunk(qid)
    }
    fn volatility(&self, qid: &Qid) -> VolatilityClass {
        self.inner.volatility(qid)
    }
}

fn file_pattern(seed: usize, len: usize) -> Vec<u8> {
    (0..len).map(|i| ((seed * 37 + i * 11) & 0xff) as u8).collect()
}

fn server_route(server: &ExportSession, id: RouteId) -> RouteInfo {
    server
        .route_infos()
        .into_iter()
        .find(|route| route.id == id)
        .unwrap_or_else(|| panic!("server route {id} missing"))
}

fn outer_of(datagram: &[u8]) -> MeshRouteHeader {
    MeshRouteHeader::from_bytes(datagram).expect("route header")
}

fn inner_of(datagram: &[u8]) -> &[u8] {
    &datagram[MESH_ROUTE_HDR_LEN..]
}

fn header_of_datagram(datagram: &[u8]) -> Header {
    let inner = inner_of(datagram);
    let bytes: &[u8; HEADER_LEN] = inner[..HEADER_LEN].try_into().expect("sealed header");
    Header::decode(bytes)
}

struct OpenedReply {
    route_id: RouteId,
    typ: u8,
    tag: u16,
    handle: [u8; 8],
    body: Vec<u8>,
}

fn receive_replies(
    client: &mut MeshPeer,
    server_eps: &[Endpoint; 2],
    replies: Vec<port::mesh_route::RoutedDatagram>,
    now: u64,
) -> Vec<OpenedReply> {
    let mut out = Vec::new();
    for reply in replies {
        let header = header_of_datagram(&reply.datagram);
        let route_id = reply.route_id;
        let mut datagram = reply.datagram;
        let (accepted, body) = client
            .receive_routed_detailed(server_eps[route_id as usize], &mut datagram, now)
            .expect("client opens routed reply");
        assert_eq!(accepted, Some(route_id), "reply admitted on its declared route");
        out.push(OpenedReply {
            route_id,
            typ: header.typ,
            tag: header.tag,
            handle: header.fid_handle,
            body,
        });
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn seal_routed(
    client: &mut MeshPeer,
    lane: MeshLane,
    typ: u8,
    tag: u16,
    handle: [u8; 8],
    exts: &Exts<'_>,
    body: &[u8],
    now: u64,
) -> (Vec<u8>, RouteId) {
    let key = (lane == MeshLane::BulkPage).then(|| AffinityKey::for_frame(typ, tag, body));
    let before: Vec<u64> = client.route_infos().iter().map(|r| r.counters.sent).collect();
    let datagram = client
        .try_seal_lane(lane, typ, tag, handle, exts, body, now)
        .unwrap_or_else(|err| panic!("client seals {lane:?} {typ:#x}: {err:?}"));
    let route = match key {
        Some(key) => client.affinity_route(key).expect("BulkPage affinity route"),
        None => 0,
    };
    if key.is_some() {
        let infos = client.route_infos();
        let changed: Vec<RouteId> = infos
            .iter()
            .zip(before.iter())
            .filter(|(info, sent)| info.counters.sent > **sent)
            .map(|(info, _)| info.id)
            .collect();
        assert_eq!(changed, vec![route], "exactly the selected route recorded the BulkPage send");
    }
    (datagram, route)
}

#[allow(clippy::too_many_arguments)]
fn routed_rpc(
    client: &mut MeshPeer,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    factotum: &mut dyn FactotumRpcChan,
    lane: MeshLane,
    typ: u8,
    tag: u16,
    handle: [u8; 8],
    exts: &Exts<'_>,
    message: &Msg,
    now: &mut u64,
    client_eps: &[Endpoint; 2],
    server_eps: &[Endpoint; 2],
) -> (RouteId, OpenedReply) {
    let body = encode(message);
    let (mut datagram, route) = seal_routed(client, lane, typ, tag, handle, exts, &body, *now);
    let replies = server
        .handle_routed_packet(client_eps[route as usize], &mut datagram, vfs, *now, factotum)
        .expect("server handles routed request");
    let opened = receive_replies(client, server_eps, replies, *now);
    *now += 1;
    let reply = opened
        .into_iter()
        .find(|reply| reply.tag == tag)
        .unwrap_or_else(|| panic!("routed {typ:#x} tag {tag} reply missing"));
    (route, reply)
}

#[allow(clippy::too_many_arguments)]
fn open_read_stream(
    client: &mut MeshPeer,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    factotum: &mut dyn FactotumRpcChan,
    handle: [u8; 8],
    stream_id: u32,
    tag: u16,
    now: &mut u64,
    client_eps: &[Endpoint; 2],
    server_eps: &[Endpoint; 2],
) -> RouteId {
    let message = Msg::Tstream {
        fid_handle: handle,
        stream_id,
        flags: msg::STREAM_OPEN_READ,
        offset: 0,
        count: 0,
        data: Vec::new(),
    };
    let (route, reply) = routed_rpc(
        client,
        server,
        vfs,
        factotum,
        MeshLane::BulkPage,
        wire::TSTREAM,
        tag,
        handle,
        &Exts::default(),
        &message,
        now,
        client_eps,
        server_eps,
    );
    assert_eq!(reply.typ, wire::RSTREAM, "stream open replies Rstream");
    assert!(reply.route_id < 2, "stream open reply stays on an active route");
    assert_eq!(client.affinity_route(AffinityKey::Stream(stream_id)), Some(route));
    route
}

#[allow(clippy::too_many_arguments)]
fn read_stream_page(
    client: &mut MeshPeer,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    factotum: &mut dyn FactotumRpcChan,
    handle: [u8; 8],
    stream_id: u32,
    tag: u16,
    offset: u64,
    count: u32,
    expected: &[u8],
    now: &mut u64,
    client_eps: &[Endpoint; 2],
    server_eps: &[Endpoint; 2],
) -> RouteId {
    let message = Msg::Tstream {
        fid_handle: handle,
        stream_id,
        flags: msg::STREAM_DATA,
        offset,
        count,
        data: Vec::new(),
    };
    let (route, reply) = routed_rpc(
        client,
        server,
        vfs,
        factotum,
        MeshLane::BulkPage,
        wire::TSTREAM,
        tag,
        handle,
        &Exts::default(),
        &message,
        now,
        client_eps,
        server_eps,
    );
    assert_eq!(reply.typ, wire::RSTREAM, "stream data replies Rstream");
    assert!(reply.route_id < 2, "stream data reply stays on an active route");
    match msg::decode_body(reply.typ, &reply.body).expect("Rstream decodes") {
        Msg::Rstream { stream_id: sid, data, .. } => {
            assert_eq!(sid, stream_id);
            assert_eq!(data, expected, "application bytes unchanged on stream {stream_id}");
        }
        other => panic!("expected Rstream, got {other:?}"),
    }
    route
}

struct Harness {
    client: MeshPeer,
    server: ExportSession,
    vfs: CountingVfs,
    factotum: MockFactotum,
    client_eps: [Endpoint; 2],
    server_eps: [Endpoint; 2],
    now: u64,
    file0_handle: [u8; 8],
    file1_handle: [u8; 8],
}

fn setup_harness() -> Harness {
    let (mut server, client_session, _authority, token, server_node) =
        certified_datagram_session(
            ServerFeaturePolicy { supported: CERTIFIED_SERVER_FEATURES },
            CERTIFIED_SERVER_FEATURES,
        );
    assert_eq!(client_session.features(), CERTIFIED_SERVER_FEATURES);
    assert_eq!(server.negotiated_features(), CERTIFIED_SERVER_FEATURES);
    let client_eps = [endpoint(1, 1, 4001), endpoint(1, 2, 4002)];
    let server_eps = [endpoint(2, 1, 5001), endpoint(2, 2, 5002)];
    assert!(server.enable_multipath_routes(server_node, CLIENT_NODE, &client_eps));
    assert!(server.multipath_enabled());
    assert_eq!(server.route_infos().len(), 2);
    let mut client = MeshPeer::with_routes(CLIENT_NODE, server_node, &server_eps, client_session);
    assert_eq!(client.route_count(), 2);
    let mut inner = SimpleVfs::new();
    inner.add_file(b"file0", &file_pattern(0, 3 * PAGE_LEN));
    inner.add_file(b"file1", &file_pattern(1, 3 * PAGE_LEN));
    let mut vfs = CountingVfs::new(inner);
    let mut factotum = MockFactotum;
    let mut now = 10u64;
    let cap = Exts { cap_token: Some(&token), ..Exts::default() };
    let attach =
        Msg::Tattach { fid: 1, afid: 0, uname: b"ada".to_vec(), aname: Vec::new() };
    let (route, reply) = routed_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        &mut factotum,
        MeshLane::Control,
        wire::TATTACH,
        1,
        [0; 8],
        &cap,
        &attach,
        &mut now,
        &client_eps,
        &server_eps,
    );
    assert_eq!(route, 0, "Control uses the primary route");
    assert_eq!(reply.route_id, 0);
    assert_eq!(reply.typ, wire::RATTACH);
    let root_handle = reply.handle;
    assert!(client.affinity_route(AffinityKey::Rpc(1)).is_none());

    let walk0 = Msg::Twalk { fid: 1, newfid: 2, wname: vec![b"file0".to_vec()] };
    let (_, w0) = routed_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        &mut factotum,
        MeshLane::Control,
        wire::TWALK,
        2,
        root_handle,
        &Exts::default(),
        &walk0,
        &mut now,
        &client_eps,
        &server_eps,
    );
    assert_eq!(w0.typ, wire::RWALK);
    let open0 = Msg::Topen { fid: 2, mode: OREAD as u8 };
    let (_, o0) = routed_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        &mut factotum,
        MeshLane::Control,
        wire::TOPEN,
        3,
        w0.handle,
        &Exts::default(),
        &open0,
        &mut now,
        &client_eps,
        &server_eps,
    );
    assert_eq!(o0.typ, wire::ROPEN);
    let file0_handle = o0.handle;

    let walk1 = Msg::Twalk { fid: 1, newfid: 3, wname: vec![b"file1".to_vec()] };
    let (_, w1) = routed_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        &mut factotum,
        MeshLane::Control,
        wire::TWALK,
        4,
        root_handle,
        &Exts::default(),
        &walk1,
        &mut now,
        &client_eps,
        &server_eps,
    );
    assert_eq!(w1.typ, wire::RWALK);
    let open1 = Msg::Topen { fid: 3, mode: OREAD as u8 };
    let (_, o1) = routed_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        &mut factotum,
        MeshLane::Control,
        wire::TOPEN,
        5,
        w1.handle,
        &Exts::default(),
        &open1,
        &mut now,
        &client_eps,
        &server_eps,
    );
    assert_eq!(o1.typ, wire::ROPEN);
    let file1_handle = o1.handle;
    Harness {
        client,
        server,
        vfs,
        factotum,
        client_eps,
        server_eps,
        now,
        file0_handle,
        file1_handle,
    }
}

fn server_rversion_for(
    config: TransportConfig,
    policy: ServerFeaturePolicy,
    client_offer: FeatureMask,
) -> Vec<u8> {
    let mut server = ServerBootstrapDriver::with_feature_policy(7, config, policy);
    let mut factotum = MockFactotum;
    let tversion = plain_frame(
        wire::TVERSION,
        NOTAG,
        &encode(&Msg::Tversion {
            msize: config.msize,
            version: VERSION_AEAD.to_vec(),
            feature_mask: Some(client_offer),
        }),
    );
    let (rversion, _, decision) =
        server.on_plain_frame(&tversion, &mut factotum).expect("server Tversion");
    assert!(matches!(decision, Some(DialectDecision::NativeAead { .. })));
    rversion
}

// ---------------------------------------------------------------------------
// Frozen certified offer and negotiation pins
// ---------------------------------------------------------------------------

#[test]
fn certified_server_offer_is_frozen_0x27_without_early_operation_id() {
    assert_eq!(CERTIFIED_SERVER_FEATURES, 0x27);
    assert_eq!(
        CERTIFIED_SERVER_FEATURES,
        FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH
    );
    assert_eq!(
        CERTIFIED_SERVER_FEATURES & 0x40,
        0,
        "FEAT_OPERATION_ID is not offered early"
    );
    assert_eq!(
        port::features::IMPLEMENTED_FEATURES,
        0,
        "the conservative default registry stays zero"
    );
    assert_eq!(dependency_closure(CERTIFIED_SERVER_FEATURES), CERTIFIED_SERVER_FEATURES);
    assert_eq!(negotiate(CERTIFIED_SERVER_FEATURES, CERTIFIED_SERVER_FEATURES), 0x27);
    let unknown = (1u32 << 20) | (1u32 << 31);
    assert_eq!(
        negotiate(CERTIFIED_SERVER_FEATURES | unknown, CERTIFIED_SERVER_FEATURES | unknown),
        CERTIFIED_SERVER_FEATURES,
        "unknown bits are eliminated"
    );
    assert_eq!(
        negotiate(FEAT_SACK_NACK | FEAT_MULTIPATH, CERTIFIED_SERVER_FEATURES),
        0,
        "missing bit 0 clears SACK and MULTIPATH"
    );
    assert_eq!(
        negotiate(FEAT_DATAGRAM_WINDOW | FEAT_MULTIPATH, CERTIFIED_SERVER_FEATURES),
        FEAT_DATAGRAM_WINDOW,
        "missing bit 1 clears MULTIPATH"
    );

    let config = TransportConfig::datagram(MSIZE);
    let (mut server, client, negotiated) = feature_exchange_config(
        ServerFeaturePolicy { supported: CERTIFIED_SERVER_FEATURES },
        CERTIFIED_SERVER_FEATURES,
        config,
    );
    assert_eq!(negotiated, CERTIFIED_SERVER_FEATURES);
    assert_eq!(client.features(), CERTIFIED_SERVER_FEATURES);
    assert_eq!(server.session_mut().features(), CERTIFIED_SERVER_FEATURES);
}

#[test]
fn certified_required_mount_policy_refuses_missing_closure_datagram_routes_and_downgrade() {
    let required = certified_client_policy(true, true).expect("required certified policy");
    assert_eq!(required.validate(), Ok(required));
    assert_ne!(required.offer & FEAT_MULTIPATH, 0);
    assert_ne!(required.required & FEAT_MULTIPATH, 0);
    assert_eq!(required.accept(CERTIFIED_SERVER_FEATURES), Ok(CERTIFIED_SERVER_FEATURES));
    assert!(matches!(
        required.accept(CERTIFIED_SERVER_FEATURES & !FEAT_MULTIPATH),
        Err(FeaturePolicyError::RequiredMissing(_))
    ));
    assert!(matches!(
        required.accept(FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK),
        Err(FeaturePolicyError::RequiredMissing(_))
    ));
    assert!(matches!(
        required.accept(FEAT_DATAGRAM_WINDOW | FEAT_MULTIPATH),
        Err(FeaturePolicyError::RequiredMissing(_))
    ));
    assert!(matches!(
        required.accept(FEAT_SACK_NACK | FEAT_MULTIPATH),
        Err(FeaturePolicyError::RequiredMissing(_))
    ));

    let optional = certified_client_policy(false, true).expect("optional certified policy");
    assert_eq!(optional.validate(), Ok(optional));
    assert_eq!(optional.required & FEAT_MULTIPATH, 0);
    assert_eq!(optional.accept(0), Ok(0));
    assert_eq!(optional.accept(FEAT_BURST_FENCED_WRITES), Ok(FEAT_BURST_FENCED_WRITES));

    assert_eq!(
        validate_certified_multipath(CERTIFIED_SERVER_FEATURES, true, true, true),
        Ok(CERTIFIED_SERVER_FEATURES)
    );
    assert_eq!(
        validate_certified_multipath(CERTIFIED_SERVER_FEATURES, true, true, true),
        Ok(CERTIFIED_SERVER_FEATURES)
    );
    assert!(
        validate_certified_multipath(
            CERTIFIED_SERVER_FEATURES & !FEAT_MULTIPATH,
            true,
            true,
            true
        )
        .is_err(),
        "server omitting multipath fails required mount"
    );
    assert!(
        validate_certified_multipath(
            CERTIFIED_SERVER_FEATURES & !FEAT_DATAGRAM_WINDOW,
            true,
            true,
            true
        )
        .is_err(),
        "missing bit 0 prerequisite fails required mount"
    );
    assert!(
        validate_certified_multipath(
            CERTIFIED_SERVER_FEATURES & !FEAT_SACK_NACK,
            true,
            true,
            true
        )
        .is_err(),
        "missing bit 1 prerequisite fails required mount"
    );
    assert!(
        validate_certified_multipath(CERTIFIED_SERVER_FEATURES, false, true, true)
            .is_err(),
        "datagram_mesh == false is never a multipath venue"
    );
    assert!(
        validate_certified_multipath(CERTIFIED_SERVER_FEATURES, false, true, false).is_err(),
        "negotiated multipath without datagram semantics fails session construction"
    );
    assert!(
        validate_certified_multipath(CERTIFIED_SERVER_FEATURES, true, false, true)
            .is_err(),
        "no authenticated route table installed fails required mount"
    );

    let config = TransportConfig::datagram(MSIZE);
    for (label, supported) in [
        ("omits multipath", CERTIFIED_SERVER_FEATURES & !FEAT_MULTIPATH),
        ("missing datagram prerequisite", CERTIFIED_SERVER_FEATURES & !FEAT_DATAGRAM_WINDOW),
        ("missing sack prerequisite", CERTIFIED_SERVER_FEATURES & !FEAT_SACK_NACK),
    ] {
        let rversion = server_rversion_for(
            config,
            ServerFeaturePolicy { supported },
            required.offer,
        );
        let (r, w, state) = script_pair(rversion);
        let result = Mnt::negotiate_dialect_with_policy(r, w, MSIZE, Dialect::Aead, required);
        assert!(result.is_err(), "required multipath mount refuses server that {label}");
        let state = state.lock().unwrap_or_else(|p| p.into_inner());
        assert_eq!(state.written.len(), 1, "only Tversion is sent before refusal ({label})");
        assert_eq!(state.written[0][4], wire::TVERSION);
        let Msg::Tversion { feature_mask, .. } =
            msg::decode_body(wire::TVERSION, &state.written[0][7..]).expect("Tversion decodes")
        else {
            panic!("expected Tversion");
        };
        assert_eq!(feature_mask, Some(required.offer));
    }

    let rversion = server_rversion_for(
        config,
        ServerFeaturePolicy { supported: CERTIFIED_SERVER_FEATURES },
        required.offer,
    );
    let (r, w, state) = script_pair(rversion);
    let negotiated = Mnt::negotiate_dialect_with_policy(r, w, MSIZE, Dialect::Aead, required)
        .expect("complete required closure accepts the mount");
    let Negotiated::Aead(handoff) = negotiated else {
        panic!("required certified session must hand off to the sealed engine");
    };
    assert_eq!(handoff.negotiated_features(), CERTIFIED_SERVER_FEATURES);
    assert_eq!(handoff.msize, MSIZE);
    assert_eq!(state.lock().unwrap_or_else(|p| p.into_inner()).written.len(), 1);

    let downgrade = server_rversion_for(
        config,
        ServerFeaturePolicy { supported: CERTIFIED_SERVER_FEATURES & !FEAT_MULTIPATH },
        required.offer,
    );
    let (r, w, _) = script_pair(downgrade);
    assert!(
        Mnt::negotiate_dialect_with_policy(r, w, MSIZE, Dialect::Aead, required).is_err(),
        "rebind returning fewer required features fails closed with no active downgrade"
    );
}

#[test]
fn tcp_multipath_venue_is_refused_and_plain_mnt_keeps_no_routes() {
    let legacy = TransportConfig::legacy(MSIZE);
    assert!(!legacy.datagram_mesh);
    assert_eq!(legacy.features, 0);
    assert!(
        validate_certified_multipath(
            CERTIFIED_SERVER_FEATURES,
            legacy.datagram_mesh,
            true,
            true
        )
        .is_err(),
        "reliable ordered TCP is never reported as a multipath venue"
    );

    let (mut srv, cli, negotiated) = feature_exchange_config(
        ServerFeaturePolicy { supported: CERTIFIED_SERVER_FEATURES },
        FEAT_BURST_FENCED_WRITES,
        legacy,
    );
    assert_eq!(negotiated, FEAT_BURST_FENCED_WRITES);
    assert_eq!(cli.features(), FEAT_BURST_FENCED_WRITES);
    assert_eq!(srv.session_mut().features(), FEAT_BURST_FENCED_WRITES);
    assert_eq!(
        validate_certified_multipath(negotiated, legacy.datagram_mesh, false, false),
        Ok(FEAT_BURST_FENCED_WRITES),
        "optional non-multipath certified mounts retain their existing behavior"
    );

    let rversion = plain_frame(
        wire::RVERSION,
        NOTAG,
        &encode(&Msg::Rversion {
            msize: MSIZE,
            version: port::devmnt::VERSION9P.to_vec(),
            epoch: None,
            feature_mask: None,
        }),
    );
    let (r, w, _) = script_pair(rversion);
    let mnt = Mnt::negotiate(r, w, MSIZE).expect("plain mount negotiates");
    let eps = [endpoint(2, 1, 5001), endpoint(2, 2, 5002)];
    assert!(!mnt.enable_multipath_routes(CLIENT_NODE, [0x22; 16], &eps));
    assert!(!mnt.multipath_enabled());
    assert!(mnt.route_infos().is_empty());
    assert_eq!(mnt.route_epoch(), 0);
}

// ---------------------------------------------------------------------------
// MULTIPATH_ROUND_ROBIN_AFFINITY_FAILOVER — certified end-to-end
// ---------------------------------------------------------------------------

#[test]
fn certified_multipath_round_robin_affinity_failover() {
    let mut h = setup_harness();
    let pattern0 = file_pattern(0, 3 * PAGE_LEN);
    let pattern1 = file_pattern(1, 3 * PAGE_LEN);

    let route10 = open_read_stream(
        &mut h.client,
        &mut h.server,
        &mut h.vfs,
        &mut h.factotum,
        h.file0_handle,
        10,
        10,
        &mut h.now,
        &h.client_eps,
        &h.server_eps,
    );
    assert_eq!(route10, 0, "first independent stream takes route 0");
    let route11 = open_read_stream(
        &mut h.client,
        &mut h.server,
        &mut h.vfs,
        &mut h.factotum,
        h.file1_handle,
        11,
        11,
        &mut h.now,
        &h.client_eps,
        &h.server_eps,
    );
    assert_eq!(route11, 1, "second independent stream takes route 1 round-robin");
    assert_eq!(h.client.route_count(), 2);
    assert_eq!(h.server.route_infos().len(), 2);
    assert!(h.client.route_info(0).unwrap().counters.sent > 0);
    assert!(h.client.route_info(1).unwrap().counters.sent > 0);

    assert_eq!(
        read_stream_page(
            &mut h.client,
            &mut h.server,
            &mut h.vfs,
            &mut h.factotum,
            h.file0_handle,
            10,
            12,
            0,
            PAGE_LEN as u32,
            &pattern0[..PAGE_LEN],
            &mut h.now,
            &h.client_eps,
            &h.server_eps,
        ),
        0,
        "healthy stream affinity stays on route 0"
    );
    assert_eq!(
        read_stream_page(
            &mut h.client,
            &mut h.server,
            &mut h.vfs,
            &mut h.factotum,
            h.file1_handle,
            11,
            13,
            0,
            PAGE_LEN as u32,
            &pattern1[..PAGE_LEN],
            &mut h.now,
            &h.client_eps,
            &h.server_eps,
        ),
        1,
        "healthy stream affinity stays on route 1"
    );
    assert_eq!(h.client.affinity_route(AffinityKey::Stream(10)), Some(0));
    assert_eq!(h.client.affinity_route(AffinityKey::Stream(11)), Some(1));

    let dropped_message = Msg::Tstream {
        fid_handle: h.file0_handle,
        stream_id: 10,
        flags: msg::STREAM_DATA,
        offset: PAGE_LEN as u64,
        count: PAGE_LEN as u32,
        data: Vec::new(),
    };
    let dropped_body = encode(&dropped_message);
    let (dropped, dropped_route) = seal_routed(
        &mut h.client,
        MeshLane::BulkPage,
        wire::TSTREAM,
        14,
        h.file0_handle,
        &Exts::default(),
        &dropped_body,
        h.now,
    );
    assert_eq!(dropped_route, 0, "page 1 of stream 10 uses its healthy affinity");
    let dropped_inner = inner_of(&dropped).to_vec();
    let dropped_outer = outer_of(&dropped);
    let retained_before = h.client.session().retained_len();
    let sent_before = h.client.route_info(0).unwrap().counters.sent;
    let busy_message = Msg::Tstream {
        fid_handle: h.file0_handle,
        stream_id: 10,
        flags: msg::STREAM_DATA,
        offset: 2 * PAGE_LEN as u64,
        count: PAGE_LEN as u32,
        data: Vec::new(),
    };
    let busy = h
        .client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::TSTREAM,
            15,
            h.file0_handle,
            &Exts::default(),
            &encode(&busy_message),
            h.now,
        )
        .expect_err("a second outstanding stream frame is refused");
    assert_eq!(busy, RouteSealError::StreamBusy);
    assert_eq!(h.client.session().retained_len(), retained_before, "no sequence consumed");
    assert_eq!(h.client.route_info(0).unwrap().counters.sent, sent_before);

    let path_epoch_before = h.client.path_epoch();
    let route_epoch_before = h.client.route_epoch();
    h.now += 100;
    let timers = h.client.poll_routed_timers(h.now).expect("client reliability timers");
    let mut failover = None;
    for routed in timers {
        if outer_of(&routed.datagram).lane == MeshLane::BulkPage as u8 {
            if inner_of(&routed.datagram) == dropped_inner.as_slice() {
                failover = Some(routed);
            }
        } else {
            assert_eq!(routed.route_id, 0, "standalone Metadata ACK stays on the primary route");
        }
    }
    let failover = failover.expect("dropped frame timeout rebinds to a healthy alternate");
    assert_eq!(failover.route_id, 1);
    assert_eq!(
        inner_of(&failover.datagram),
        dropped_inner.as_slice(),
        "failover replays byte-identical sealed inner bytes with a fresh outer shim"
    );
    let failover_outer = outer_of(&failover.datagram);
    assert_eq!(failover_outer.lane, MeshLane::BulkPage as u8);
    assert_eq!(failover_outer.path_epoch_le, dropped_outer.path_epoch_le);
    assert_eq!(failover_outer.payload_len_le, dropped_outer.payload_len_le);
    assert_eq!(h.client.path_epoch(), path_epoch_before, "failover is not a rekey");
    assert!(h.client.route_epoch() > route_epoch_before, "failover bumps local route_epoch");
    assert_eq!(h.client.route_info(0).unwrap().health, RouteHealth::Degraded);
    assert_eq!(h.client.route_info(0).unwrap().counters.timeout_failures, 1);
    assert_eq!(h.client.route_info(1).unwrap().counters.retransmits, 1);
    assert_eq!(h.client.affinity_route(AffinityKey::Stream(10)), Some(1));

    let reads_before_failover = h.vfs.reads;
    let mut failover_datagram = failover.datagram.clone();
    let replies = h
        .server
        .handle_routed_packet(
            h.client_eps[1],
            &mut failover_datagram,
            &mut h.vfs,
            h.now,
            &mut h.factotum,
        )
        .expect("server handles failover frame on the healthy route");
    let opened = receive_replies(&mut h.client, &h.server_eps, replies, h.now);
    let page1_reply = opened.iter().find(|reply| reply.tag == 14).expect("stream 10 page 1 reply");
    assert!(page1_reply.route_id < 2);
    assert_eq!(page1_reply.typ, wire::RSTREAM);
    match msg::decode_body(page1_reply.typ, &page1_reply.body).expect("Rstream decodes") {
        Msg::Rstream { stream_id: sid, data, .. } => {
            assert_eq!(sid, 10);
            assert_eq!(data, &pattern0[PAGE_LEN..2 * PAGE_LEN]);
        }
        other => panic!("expected Rstream, got {other:?}"),
    }
    assert_eq!(h.vfs.reads, reads_before_failover + 1, "VFS served the failed-over page once");
    h.now += 1;

    assert_eq!(
        read_stream_page(
            &mut h.client,
            &mut h.server,
            &mut h.vfs,
            &mut h.factotum,
            h.file0_handle,
            10,
            16,
            2 * PAGE_LEN as u64,
            PAGE_LEN as u32,
            &pattern0[2 * PAGE_LEN..3 * PAGE_LEN],
            &mut h.now,
            &h.client_eps,
            &h.server_eps,
        ),
        1,
        "stream 10 keeps its new healthy affinity after failover"
    );

    let page11_message = Msg::Tstream {
        fid_handle: h.file1_handle,
        stream_id: 11,
        flags: msg::STREAM_DATA,
        offset: PAGE_LEN as u64,
        count: PAGE_LEN as u32,
        data: Vec::new(),
    };
    let page11_body = encode(&page11_message);
    let (mut page11, page11_route) = seal_routed(
        &mut h.client,
        MeshLane::BulkPage,
        wire::TSTREAM,
        17,
        h.file1_handle,
        &Exts::default(),
        &page11_body,
        h.now,
    );
    assert_eq!(page11_route, 1);
    let replay_inner = inner_of(&page11).to_vec();
    let reads_before_page11 = h.vfs.reads;
    let replies = h
        .server
        .handle_routed_packet(
            h.client_eps[1],
            &mut page11,
            &mut h.vfs,
            h.now,
            &mut h.factotum,
        )
        .expect("server handles stream 11 page 1");
    let opened = receive_replies(&mut h.client, &h.server_eps, replies, h.now);
    let page11_reply = opened.iter().find(|reply| reply.tag == 17).expect("stream 11 page 1 reply");
    assert!(page11_reply.route_id < 2);
    match msg::decode_body(page11_reply.typ, &page11_reply.body).expect("Rstream decodes") {
        Msg::Rstream { stream_id: sid, data, .. } => {
            assert_eq!(sid, 11);
            assert_eq!(data, &pattern1[PAGE_LEN..2 * PAGE_LEN]);
        }
        other => panic!("expected Rstream, got {other:?}"),
    }
    assert_eq!(h.vfs.reads, reads_before_page11 + 1);

    let reads_after_replay_check = h.vfs.reads;
    let server_received0 = server_route(&h.server, 0).counters.received;
    let server_routes = h.server.route_infos().len();
    let duplicate = h
        .client
        .route_table()
        .wrap(0, MeshLane::BulkPage, h.client.path_epoch(), &replay_inner)
        .expect("fresh outer shim for duplicate replay");
    let mut duplicate = duplicate;
    let duplicate_replies = h
        .server
        .handle_routed_packet(
            h.client_eps[0],
            &mut duplicate,
            &mut h.vfs,
            h.now,
            &mut h.factotum,
        )
        .expect("duplicate inner sequence on another route is dropped");
    assert!(duplicate_replies.is_empty(), "duplicate replay produces no VFS reply");
    assert_eq!(h.vfs.reads, reads_after_replay_check, "duplicate replay never reaches VFS");
    assert_eq!(
        server_route(&h.server, 0).counters.received,
        server_received0,
        "a replay never admits or moves an endpoint"
    );
    assert_eq!(h.server.route_infos().len(), server_routes);
    assert!(!h.server.session_mut().is_closed(), "replay drop keeps the certified session open");
}

// ---------------------------------------------------------------------------
// MULTIPATH_METADATA_CONTROL_SINGLE_PATH
// ---------------------------------------------------------------------------

#[test]
fn certified_multipath_metadata_control_single_path() {
    let mut h = setup_harness();
    h.client.mark_route_failed(0);
    assert_eq!(h.client.route_info(0).unwrap().health, RouteHealth::Failed);
    assert_eq!(h.client.route_info(1).unwrap().health, RouteHealth::Healthy);
    assert_eq!(h.client.route_table().primary_route(), Some(0), "primary route never moves");
    let path_epoch = h.client.path_epoch();

    let server_received0 = server_route(&h.server, 0).counters.received;
    let server_received1 = server_route(&h.server, 1).counters.received;
    let tstat = Msg::Tstat { fid: 2 };
    let (route, reply) = routed_rpc(
        &mut h.client,
        &mut h.server,
        &mut h.vfs,
        &mut h.factotum,
        MeshLane::Control,
        wire::TSTAT,
        500,
        h.file0_handle,
        &Exts::default(),
        &tstat,
        &mut h.now,
        &h.client_eps,
        &h.server_eps,
    );
    assert_eq!(route, 0, "Control never fails over away from the primary route");
    assert_eq!(reply.route_id, 0, "Control reply stays on the primary route");
    assert_eq!(reply.typ, wire::RSTAT);
    assert!(
        h.client.affinity_route(AffinityKey::Rpc(500)).is_none(),
        "Control never acquires multipath affinity"
    );

    let ack_body = encode(&Msg::Tack);
    let ack_exts = Exts { sack_nack: Some(SackNack::default()), ..Exts::default() };
    let (mut ack, ack_route) = seal_routed(
        &mut h.client,
        MeshLane::Metadata,
        wire::TACK,
        NOTAG,
        [0; 8],
        &ack_exts,
        &ack_body,
        h.now,
    );
    assert_eq!(ack_route, 0, "Metadata never migrates away from the primary route");
    assert_eq!(outer_of(&ack).lane, MeshLane::Metadata as u8);
    assert!(
        h.client.affinity_route(AffinityKey::Rpc(501)).is_none(),
        "Metadata never acquires multipath affinity"
    );
    let replies = h
        .server
        .handle_routed_packet(
            h.client_eps[0],
            &mut ack,
            &mut h.vfs,
            h.now,
            &mut h.factotum,
        )
        .expect("server handles Metadata TACK on primary route");
    assert!(replies.is_empty(), "standalone TACK produces no reply");
    assert_eq!(server_route(&h.server, 0).counters.received, server_received0 + 2);
    assert_eq!(server_route(&h.server, 1).counters.received, server_received1);
    assert_eq!(h.client.path_epoch(), path_epoch, "route health change is not a rekey");
}

// ---------------------------------------------------------------------------
// RPC affinity, one-outstanding RPC key, and certified reliability windows
// ---------------------------------------------------------------------------

#[test]
fn certified_multipath_rpc_affinity_and_one_outstanding_key() {
    let mut config = TransportConfig::datagram(MSIZE);
    config.features = CERTIFIED_SERVER_FEATURES;
    let secret = Key::from_bytes([0x33; 32]);
    let (client_session, server_session) = (
        common::aead_link::session_with_config(Role::Client, secret.clone(), config),
        common::aead_link::session_with_config(Role::Server, secret, config),
    );
    assert_eq!(client_session.features(), CERTIFIED_SERVER_FEATURES);
    assert_eq!(server_session.features(), CERTIFIED_SERVER_FEATURES);
    let server_node = [0x22; 16];
    let client_eps = [endpoint(1, 1, 4001), endpoint(1, 2, 4002)];
    let server_eps = [endpoint(2, 1, 5001), endpoint(2, 2, 5002)];
    let mut client = MeshPeer::with_routes(CLIENT_NODE, server_node, &server_eps, client_session);
    let mut server = MeshPeer::with_routes(server_node, CLIENT_NODE, &client_eps, server_session);
    let body_a = encode(&Msg::Twrite { fid: 1, offset: 0, data: vec![0xaa; 32] });
    let body_b = encode(&Msg::Twrite { fid: 1, offset: 0, data: vec![0xbb; 32] });
    let mut first = client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::TWRITE,
            0x101,
            [0; 8],
            &Exts::default(),
            &body_a,
            0,
        )
        .expect("RPC key A seals");
    assert_eq!(client.affinity_route(AffinityKey::Rpc(0x101)), Some(0));
    let _second = client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::TWRITE,
            0x102,
            [0; 8],
            &Exts::default(),
            &body_b,
            0,
        )
        .expect("RPC key B seals");
    assert_eq!(client.affinity_route(AffinityKey::Rpc(0x102)), Some(1));
    let retained_before = client.session().retained_len();
    let busy = client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::TWRITE,
            0x101,
            [0; 8],
            &Exts::default(),
            &body_a,
            0,
        )
        .expect_err("a second outstanding frame for one RPC tag is refused");
    assert_eq!(busy, RouteSealError::StreamBusy);
    assert_eq!(client.session().retained_len(), retained_before, "no sequence consumed");

    let mut first_buf = first.clone();
    let (accepted, body) = server
        .receive_routed_detailed(client_eps[0], &mut first_buf, 0)
        .expect("server opens RPC key A datagram");
    assert_eq!(accepted, Some(0));
    assert_eq!(body, body_a);
    let ack_timers = server.poll_routed_timers(10).expect("server emits standalone ACK");
    assert_eq!(ack_timers.len(), 1);
    assert_eq!(ack_timers[0].route_id, 0, "Metadata standalone ACK stays primary");
    assert_eq!(outer_of(&ack_timers[0].datagram).lane, MeshLane::Metadata as u8);
    let mut ack = ack_timers[0].datagram.clone();
    let _ = client
        .receive_routed_detailed(server_eps[0], &mut ack, 10)
        .expect("client admits server ACK on primary route");
    first.clear();
    let _retransmit = client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::TWRITE,
            0x101,
            [0; 8],
            &Exts::default(),
            &body_a,
            11,
        )
        .expect("retired RPC key A seals again");
    assert_eq!(
        client.affinity_route(AffinityKey::Rpc(0x101)),
        Some(0),
        "existing healthy RPC affinity is stable"
    );
}

#[test]
fn certified_multipath_global_sequence_and_retained_byte_windows() {
    let (server, client_session, _authority, _token, server_node) =
        certified_datagram_session(
            ServerFeaturePolicy { supported: CERTIFIED_SERVER_FEATURES },
            CERTIFIED_SERVER_FEATURES,
        );
    drop(server);
    let server_eps = [endpoint(2, 1, 5001), endpoint(2, 2, 5002)];
    let mut client =
        MeshPeer::with_routes(CLIENT_NODE, server_node, &server_eps, client_session);
    for stream_id in 0..48u32 {
        let message = Msg::Tstream {
            fid_handle: [0; 8],
            stream_id,
            flags: msg::STREAM_DATA,
            offset: 0,
            count: 0,
            data: Vec::new(),
        };
        let _ = client
            .try_seal_lane(
                MeshLane::BulkPage,
                wire::TSTREAM,
                stream_id as u16 + 1,
                [0; 8],
                &Exts::default(),
                &encode(&message),
                0,
            )
            .expect("within the global 48-frame sequence window");
    }
    let infos = client.route_infos();
    assert_eq!(infos.iter().map(|r| r.counters.sent).sum::<u64>(), 48);
    assert!(infos[0].counters.sent > 0 && infos[1].counters.sent > 0, "both routes carried frames");
    assert_eq!(client.session().retained_len(), 48);
    let beyond = Msg::Tstream {
        fid_handle: [0; 8],
        stream_id: 48,
        flags: msg::STREAM_DATA,
        offset: 0,
        count: 0,
        data: Vec::new(),
    };
    let err = client
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::TSTREAM,
            49,
            [0; 8],
            &Exts::default(),
            &encode(&beyond),
            0,
        )
        .expect_err("the 49th unacknowledged frame exceeds the global sequence window");
    assert_eq!(err, RouteSealError::Backpressure);
    assert_eq!(client.session().retained_len(), 48);

    let mut byte_config = TransportConfig::datagram(MSIZE);
    byte_config.max_retained_bytes = 10_000;
    let (_server2, client_session2, _authority2, _token2, server_node2) =
        certified_datagram_session_with_config(
            ServerFeaturePolicy { supported: CERTIFIED_SERVER_FEATURES },
            CERTIFIED_SERVER_FEATURES,
            byte_config,
        );
    let server_eps2 = [endpoint(2, 1, 5001), endpoint(2, 2, 5002)];
    let mut client2 =
        MeshPeer::with_routes(CLIENT_NODE, server_node2, &server_eps2, client_session2);
    for stream_id in 0..2u32 {
        let data = file_pattern(stream_id as usize, 3500);
        let message = Msg::Tstream {
            fid_handle: [0; 8],
            stream_id,
            flags: msg::STREAM_DATA,
            offset: 0,
            count: data.len() as u32,
            data,
        };
        let _ = client2
            .try_seal_lane(
                MeshLane::BulkPage,
                wire::TSTREAM,
                stream_id as u16 + 1,
                [0; 8],
                &Exts::default(),
                &encode(&message),
                0,
            )
            .expect("within the global retained-byte budget");
    }
    assert_eq!(client2.session().retained_len(), 2);
    assert!(client2.session().retained_bytes() <= 10_000);
    assert_eq!(client2.affinity_route(AffinityKey::Stream(0)), Some(0));
    assert_eq!(client2.affinity_route(AffinityKey::Stream(1)), Some(1));
    let third_data = file_pattern(2, 3500);
    let third = Msg::Tstream {
        fid_handle: [0; 8],
        stream_id: 2,
        flags: msg::STREAM_DATA,
        offset: 0,
        count: third_data.len() as u32,
        data: third_data,
    };
    let err = client2
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::TSTREAM,
            3,
            [0; 8],
            &Exts::default(),
            &encode(&third),
            0,
        )
        .expect_err("third retained frame exceeds the global byte ceiling");
    assert_eq!(err, RouteSealError::Backpressure);
    let _ = client2.mark_route_failed(0);
    let err = client2
        .try_seal_lane(
            MeshLane::BulkPage,
            wire::TSTREAM,
            4,
            [0; 8],
            &Exts::default(),
            &encode(&third),
            0,
        )
        .expect_err("failover does not reset the global retained-byte window");
    assert_eq!(err, RouteSealError::Backpressure);
}

// ---------------------------------------------------------------------------
// Client `Mnt::enable_multipath_routes` route installation
// ---------------------------------------------------------------------------

#[test]
fn mnt_enable_multipath_routes_installs_authenticated_client_routes() {
    static HOOKS: std::sync::Once = std::sync::Once::new();
    HOOKS.call_once(|| {
        devcons::set_user_hooks(devcons::UserHooks {
            current: || b"glenda".to_vec(),
            set: |_| {},
        });
    });
    let loopback = port::aead_loop::start("aeadloop=1").expect("loopback starts");
    let root = loopback.attach_root(b"").expect("loopback root");
    let mnt = devmnt::mnt_of(&root).expect("sealed loopback mnt");
    assert!(!mnt.multipath_enabled());
    let eps = [endpoint(2, 1, 5001), endpoint(2, 2, 5002)];
    assert!(mnt.enable_multipath_routes(CLIENT_NODE, [0x22; 16], &eps));
    assert!(mnt.multipath_enabled());
    let infos = mnt.route_infos();
    assert_eq!(infos.len(), 2);
    assert_eq!(infos[0].endpoint, eps[0]);
    assert_eq!(infos[1].endpoint, eps[1]);
    assert!(infos.iter().all(|route| route.health == RouteHealth::Healthy));
    assert!(mnt.route_epoch() > 0);
}
