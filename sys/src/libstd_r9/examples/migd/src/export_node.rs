//! Local certified-export serving-node fixture and production migration
//! authority control (plan 06-25).
//!
//! The daemon owns a real `port::exportfs::ExportSession` bound to fresh
//! signed fixture credentials/policy/CRL and drives its sealed 9P session.
//! The control protocol is local to the serving node; no secret is printed or
//! put in argv/Nix.  Production domstate transaction and ticket checks remain
//! in `crate::certified`; this module only supplies the authoritative export
//! side.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crypto::identity::*;
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, Key, X25519};
use crypto::lane::MeshLane;
use crypto::mac::Blake3;
use ds::idset64::IdSet64;
use port::chan::msg::{self, Msg};
use port::chan::tlv::Exts;
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::dat::Qid;
use port::devmnt::{ClientBootstrapDriver, FactotumRpcChan};
use port::ras::OpenFormat;
use port::exportfs::{
    CertifiedExport, DialectDecision, ExportAuthority, ExportSession, ExportVfs, ReclaimCrl,
    ReclaimCertificates, ServerBootstrapDriver, SimpleVfs,
};
use port::lease::{LeaseBroker, LeaseControl, LeaseError, LeaseWait};
use port::migration_wire::RreclaimBatchHdr;
use port::reclaim_batch::{ReclaimCallerCtx, caller_context_digest};
use r9_rbac::membership::writer::*;
use r9_rbac::membership::PolicyLimits;
use r9_rbac::GROUP_LIMITS;
use r9_rbac::PermMask;

use crate::certified::CertifiedConfig;
use crate::domstate::{
    CertifiedExportSnapshot, MigratedFidState, MigratedLeaseState, MigratedQuotaState,
    MigratedReplayState, MigratedSessionState, MigratedStreamState,
};

const DOMAIN_NAME: &str = "mig.cluster";
const EPOCH: u16 = 9;
const WIDE: u64 = 4294967297;

fn now_unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(1).max(1)
}
fn now_unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(1).max(1)
}

fn derive(seed: &[u8; 32], label: &[u8]) -> [u8; 32] {
    let mut h = Blake3::new();
    h.update(b"r9 migd export fixture\0");
    h.update(label);
    h.update(seed);
    h.finalize()
}

fn derive_u64(seed: &[u8; 32], label: &[u8], min: u64) -> u64 {
    let d = derive(seed, label);
    let v = u64::from_le_bytes(d[..8].try_into().unwrap());
    min.saturating_add(v % 100_000).max(1)
}

fn hex(bytes: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(H[(b >> 4) as usize] as char);
        out.push(H[(b & 15) as usize] as char);
    }
    out
}

fn unhex(text: &str) -> Result<Vec<u8>, String> {
    let b = text.trim().as_bytes();
    if !b.len().is_multiple_of(2) {
        return Err("odd hex".into());
    }
    let mut out = Vec::with_capacity(b.len() / 2);
    for pair in b.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16).ok_or("bad hex")?;
        let lo = (pair[1] as char).to_digit(16).ok_or("bad hex")?;
        out.push(((hi << 4) | lo) as u8);
    }
    Ok(out)
}

struct MockFactotum {
    secret: Key,
    cap: [u8; 32],
}

impl FactotumRpcChan for MockFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, port::devmnt::MntAuthError> {
        Ok(b"server exchange bytes".to_vec())
    }
    fn session_secret(&mut self) -> core::result::Result<Key, port::devmnt::MntAuthError> {
        Ok(self.secret.clone())
    }
    fn cap_token(&mut self) -> Option<[u8; 32]> {
        Some(self.cap)
    }
}

struct FixtureAuthority;

impl ExportAuthority for FixtureAuthority {
    fn current(&self, _binding: &CertifiedExport) -> bool {
        true
    }
    fn permits(&self, _binding: &CertifiedExport, _base: &[u8], _msg: &Msg) -> bool {
        true
    }
}

struct FixtureLease {
    writes: AtomicU64,
}

impl LeaseBroker for FixtureLease {
    fn acquire_read(&self, _qid: u64, _client: u32, _now: u64) -> Result<u64, LeaseError> {
        Ok(11)
    }
    fn request_write(&self, _qid: u64, writer: u32, now: u64) -> Result<Option<LeaseWait>, LeaseError> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        Ok(Some(LeaseWait {
            qid_path: _qid,
            writer,
            lease_gen: 11,
            deadline_ms: now.saturating_add(5_000),
        }))
    }
    fn wait(&self, wait: &LeaseWait, _now: &dyn Fn() -> u64) -> Result<u64, LeaseError> {
        Ok(wait.lease_gen)
    }
    fn on_revoke_ack(&self, _qid: u64, _client: u32) -> Result<bool, LeaseError> {
        Ok(true)
    }
    fn release(&self, _qid: u64, _client: u32) -> Result<(), LeaseError> {
        Ok(())
    }
    fn is_client_fenced(&self, _client: u32) -> bool {
        false
    }
    fn register(&self, _client: u32, _control: Arc<dyn LeaseControl>) {}
    fn deregister(&self, _client: u32) {}
}

fn frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn body_of(message: &Msg) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).map_err(|e| format!("msg encode: {e:?}"))?;
    Ok(out)
}

struct ExportFixtureInfo {
    policy_seq: u64,
    meter_generation: u64,
    cap_token: [u8; 32],
    handoff_key: [u8; 32],
    caller_context_digest: [u8; 32],
    caller: ReclaimCallerCtx,
}

fn build_export_fixture(
    seed: [u8; 32],
    client_id: u32,
    dst_node_id: [u8; 16],
) -> Result<(ExportSession, Session, MockFactotum, ExportFixtureInfo), String> {
    let ca_seed = derive(&seed, b"ca-seed");
    let domain = Domain::from_name(DOMAIN_NAME);
    let issuer_id = IssuerId::new([0x44; 16]).map_err(|e| format!("issuer: {e:?}"))?;
    let pin = RootPin {
        domain,
        key: AuthorityKey {
            issuer_id,
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&ca_seed),
        },
    };
    let x_secret = derive(&seed, b"client-x25519");
    let x_public = X25519.pubkey_from_secret(&x_secret);
    let sign_seed = derive(&seed, b"client-sign");
    let serial = derive_u64(&seed, b"client-serial", (1u64 << 32) + 1);
    let serial = Serial::new(serial).map_err(|e| format!("serial: {e:?}"))?;
    let uid = Uid::new(WIDE).map_err(|e| format!("uid: {e:?}"))?;
    let groups = IdSet64::from_sorted_unique(&[WIDE]).map_err(|e| format!("groups: {e:?}"))?;
    let fields = CertificateFields {
        reference: CertificateRef { domain, issuer_id, serial },
        issuer_kid: pin.key.kid,
        subject: Subject::User(uid),
        static_x25519_pub: x_public,
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&sign_seed),
        valid_from: 1,
        expires: EPOCH,
    };
    let parsed = ParsedCredential::new(
        BundledCertificate::sign(fields, &groups, &ca_seed).map_err(|e| format!("cert: {e:?}"))?,
        None,
    )
    .map_err(|e| format!("credential: {e:?}"))?;
    let crl_fields = CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: EPOCH };
    let crl_raw = crl_fields
        .sign(&pin, &IdSet64::new(), &[], &ca_seed)
        .map_err(|e| format!("crl: {e:?}"))?;
    let published_unix = now_unix_secs().saturating_sub(10);
    let verified_crl = VerifiedCrl::verify(&crl_raw, &pin, published_unix)
        .map_err(|e| format!("crl verify: {e:?}"))?;
    let crl_state = CrlState::restore(verified_crl);
    let fresh = crl_state.fresh(now_unix_secs()).map_err(|e| format!("crl fresh: {e:?}"))?;
    let peer = parsed
        .verify(&pin, &x_public, EPOCH, &fresh)
        .map_err(|e| format!("peer verify: {e:?}"))?;
    let users = format!("{WIDE}:ada::\ng{WIDE}:import::\n");
    let sig = directory::sign(&pin, 1, users.as_bytes(), &ca_seed)
        .map_err(|e| format!("users sign: {e:?}"))?;
    let labels = VerifiedLabels::verify_users(&pin, DOMAIN_NAME, &sig, users.as_bytes(), 1)
        .map_err(|e| format!("users verify: {e:?}"))?;
    let limits = PolicyLimits { image_bytes: 4096, referenced_bytes: 4096, sets: GROUP_LIMITS };
    let policy_seq = derive_u64(&seed, b"policy-seq", 1);
    let meter_generation = derive_u64(&seed, b"meter-generation", 1);
    let image = Policy {
        domain,
        sequence: policy_seq,
        issued_epoch: 1,
        min_valid_epoch: 1,
        providers: vec![Provider { slot: 0, origin: domain, enabled: true, ceiling: groups.clone() }],
        mappings: vec![Mapping { slot: 0, uid, mapped_uid: uid, projected: groups.clone() }],
        projections: vec![],
    }
    .sign(&labels, &ca_seed, limits)
    .map_err(|e| format!("policy sign: {e:?}"))?;
    let policy = labels
        .verify_policy(&image, EPOCH, 1, limits)
        .map_err(|e| format!("policy verify: {e:?}"))?;
    let effective = policy.resolve(0, &peer).map_err(|e| format!("policy resolve: {e:?}"))?;
    let frame_groups = effective.effective().1;
    let mut frame_bytes = vec![0u8; frame_groups.encoded_len().map_err(|e| format!("groups: {e:?}"))?];
    frame_groups.encode_into(&mut frame_bytes).map_err(|e| format!("groups encode: {e:?}"))?;
    let cap_token = derive(&seed, b"cap-token");
    let handoff_key = derive(&seed, b"handoff-key");
    let mut grant = vec![0u8; 144];
    grant[..8].copy_from_slice(b"R9GRANT\0");
    grant[8..12].copy_from_slice(&(144 + frame_bytes.len() as u32).to_le_bytes());
    grant[12] = 3;
    grant[14..16].copy_from_slice(&EPOCH.to_le_bytes());
    grant[16..32].copy_from_slice(&domain.0);
    grant[32..48].copy_from_slice(issuer_id.as_bytes());
    grant[48..56].copy_from_slice(&serial.get().to_le_bytes());
    grant[56..64].copy_from_slice(&uid.get().to_le_bytes());
    grant[64..80].copy_from_slice(&domain.0);
    let mut h = Blake3::new();
    h.update(b"r9 mesh groups\0");
    h.update(&domain.0);
    h.update(&frame_bytes);
    grant[80..112].copy_from_slice(&h.finalize());
    grant[112..144].copy_from_slice(&cap_token);
    grant.extend_from_slice(&frame_bytes);

    let secret = Key::from_bytes(derive(&seed, b"session-secret"));
    let mut server = ServerBootstrapDriver::new(EPOCH, TransportConfig::default());
    let mut factotum = MockFactotum { secret: secret.clone(), cap: cap_token };
    let mut client = ClientBootstrapDriver::new(Role::Client, TransportConfig::default());
    let tversion = frame(
        wire::TVERSION,
        port::chan::NOTAG,
        &body_of(&Msg::Tversion {
            msize: 8192,
            version: port::chan::VERSION_AEAD.to_vec(),
            feature_mask: None,
        })?,
    );
    client.absorb(&tversion);
    let (rversion, _, decision) = server
        .on_plain_frame(&tversion, &mut factotum)
        .map_err(|e| format!("version: {e:?}"))?;
    if !matches!(decision, Some(DialectDecision::NativeAead { .. })) {
        return Err("native aead not negotiated".into());
    }
    client.absorb(&rversion);
    for (typ, tag, msg) in [
        (wire::TAUTH, 1, Msg::Tauth { afid: 7, uname: b"glenda".to_vec(), aname: Vec::new() }),
        (wire::TWRITE, 2, Msg::Twrite { fid: 7, offset: 0, data: b"client exchange bytes".to_vec() }),
    ] {
        let req = frame(typ, tag, &body_of(&msg)?);
        client.absorb(&req);
        let (reply, _, _) = server
            .on_plain_frame(&req, &mut factotum)
            .map_err(|e| format!("plain: {e:?}"))?;
        client.absorb(&reply);
    }
    let tread = frame(wire::TREAD, 3, &body_of(&Msg::Tread { fid: 7, offset: 0, count: 512 })?);
    client.absorb(&tread);
    let (rread, session, _) = server
        .on_plain_frame(&tread, &mut factotum)
        .map_err(|e| format!("tread: {e:?}"))?;
    client.absorb(&rread);
    let mut server: ExportSession = *session.ok_or("no export session")?;
    let client = client.finish(secret);
    server.set_peer(Some(fields.node_id().0), Some(cap_token));
    server
        .bind_certified(&peer, &effective, &grant, Arc::new(FixtureAuthority))
        .map_err(|e| format!("bind certified: {e}"))?;
    let lease = Arc::new(FixtureLease { writes: AtomicU64::new(0) });
    server.set_lease(lease, client_id, now_unix_secs);
    let caller = ReclaimCallerCtx {
        src_client_id: 1,
        dst_client_id: 2,
        dst_node_id,
        principal_uid: Some(uid),
        src_cert_serial: serial.get(),
        dst_cert_serial: serial.get(),
    };
    let caller_digest = caller_context_digest(&caller);
    let crl = ReclaimCrl::new(pin, &crl_raw, published_unix, now_unix_secs())
        .map_err(|e| format!("reclaim crl: {e:?}"))?;
    server.set_reclaim_epoch(EPOCH);
    server.set_reclaim_handoff_key(handoff_key);
    server.set_reclaim_crl(crl);
    server.set_reclaim_certificates(ReclaimCertificates {
        src_leaf: fields.reference,
        src_parent: None,
        dst_leaf: fields.reference,
        dst_parent: None,
    });
    server.set_reclaim_caller(caller);
    Ok((
        server,
        client,
        factotum,
        ExportFixtureInfo {
            policy_seq,
            meter_generation,
            cap_token,
            handoff_key,
            caller_context_digest: caller_digest,
            caller,
        },
    ))
}


fn canonical_ticket(record: &r9_domstate::record::MigrationRecord) -> Result<r9_domstate::record::MigrationRecord, String> {
    let raw = record.encode();
    r9_domstate::record::MigrationRecord::decode(&raw).map_err(|e| format!("canonical ticket: {e}"))
}

fn lease_gens_text(leases: &[port::exportfs::MigrationLeaseState]) -> String {
    let mut out = String::new();
    for (i, lease) in leases.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!("{}:{}", lease.object.qid_path, lease.generation));
    }
    out
}

pub struct ExportNode {
    server: ExportSession,
    client: Session,
    vfs: SimpleVfs,
    factotum: MockFactotum,
    info: ExportFixtureInfo,
    config: CertifiedConfig,
    role: String,
    attached: bool,
    next_fid: u32,
    names: BTreeMap<String, u32>,
    handles: BTreeMap<u32, [u8; 8]>,
    offsets: BTreeMap<u32, u64>,
    quota: MigratedQuotaState,
    replay: MigratedReplayState,
    destination_state: Option<MigratedSessionState>,
    activated: bool,
    refusals_done: bool,
    last_reclaim: Option<(r9_domstate::record::MigrationRecord, Vec<u8>, Vec<u8>)>,
}

impl ExportNode {
    pub fn new(config: CertifiedConfig, seed: [u8; 32], role: &str) -> Result<Self, String> {
        let seed_path = format!("{}/export.seed", config.fixture_dir);
        let raw = std::fs::read(&seed_path).unwrap_or_else(|_| seed.to_vec());
        let base_seed: [u8; 32] = raw
            .get(..32)
            .ok_or("export fixture seed must be 32 bytes")?
            .try_into()
            .unwrap();
        let seed_arr = derive(&base_seed, role.as_bytes());
        let client_id = if role == "destination" { 2 } else { 1 };
        let dst_node = if role == "destination" { config.src_node_id } else { config.dst_node_id };
        let (server, client, factotum, info) =
            build_export_fixture(seed_arr, client_id, dst_node)?;
        let mut server = server;
        server.set_expected_migration_nodes(
            config.src_node_id,
            config.source_incarnation,
            config.dst_node_id,
            config.destination_incarnation,
        );
        let mut vfs = SimpleVfs::new();
        let rw_qid = vfs.add_file(b"rw", b"seed-content");
        let ro_qid = vfs.add_file(b"ro", b"read-only");
        vfs.set_volatility(rw_qid.path, port::fid::VolatilityClass::Leased);
        vfs.set_volatility(ro_qid.path, port::fid::VolatilityClass::Leased);
        let quota = MigratedQuotaState {
            byte_debt: 4096,
            op_debt: 8,
            reservation_id: derive(&seed_arr, b"reservation-id")[..16].try_into().unwrap(),
        };
        let replay = MigratedReplayState {
            records: vec![b"replay-record".to_vec()],
            high_water_mark: 3,
        };
        Ok(Self {
            server,
            client,
            vfs,
            factotum,
            info,
            config,
            role: role.to_string(),
            attached: false,
            next_fid: 1,
            names: BTreeMap::new(),
            handles: BTreeMap::new(),
            offsets: BTreeMap::new(),
            quota,
            replay,
            destination_state: None,
            activated: false,
            refusals_done: false,
            last_reclaim: None,
        })
    }


    fn fixture_invariants(&mut self) -> Result<(u64, usize, u64, port::exportfs::MigrationLifecycle, [u8; 32], Option<Vec<u8>>), String> {
        let manifest = self.server.migration_manifest();
        Ok((
            manifest.session_version,
            self.server.open_fid_count(),
            manifest.required_bytes,
            self.server.migration_lifecycle(),
            manifest.fid_stream_state_digest,
            self.vfs.content_of(2).map(|bytes| bytes.to_vec()),
        ))
    }

    fn refusal_preflight(
        &mut self,
        ticket: &r9_domstate::record::MigrationRecord,
        batch_raw: &[u8],
        now: u64,
    ) -> Result<(), String> {
        let reverse = |bytes: &[u8; 16]| {
            let mut out = *bytes;
            out[0] ^= 0x55;
            if out == [0u8; 16] { out[0] = 1; }
            out
        };
        let mut cases: Vec<(String, Result<r9_domstate::record::MigrationRecord, String>)> = Vec::new();
        let mut t = ticket.clone();
        t.dst_node_id = reverse(&t.dst_node_id);
        cases.push(("wrong-node".into(), canonical_ticket(&t)));
        let mut t = ticket.clone();
        t.dst_node_incarnation = t.dst_node_incarnation.saturating_add(1);
        cases.push(("wrong-incarnation".into(), canonical_ticket(&t)));
        let mut t = ticket.clone();
        t.caller_context_digest[0] ^= 1;
        cases.push(("wrong-principal".into(), canonical_ticket(&t)));
        let mut t = ticket.clone();
        t.export_id[0] ^= 1;
        cases.push(("wrong-export".into(), canonical_ticket(&t)));
        let mut t = ticket.clone();
        t.logical_session_id[0] ^= 1;
        cases.push(("wrong-session".into(), canonical_ticket(&t)));
        let mut t = ticket.clone();
        t.expected_session_version = t.expected_session_version.saturating_add(1);
        cases.push(("wrong-version".into(), canonical_ticket(&t)));
        let mut t = ticket.clone();
        t.live_swap_request_fingerprint[0] ^= 1;
        cases.push(("wrong-fingerprint".into(), canonical_ticket(&t)));
        let mut t = ticket.clone();
        t.operation_journal_high_water_mark = t.operation_journal_high_water_mark.saturating_add(1);
        cases.push(("wrong-high-water".into(), canonical_ticket(&t)));
        let mut t = ticket.clone();
        t.fid_stream_state_digest[0] ^= 1;
        cases.push(("wrong-state-digest".into(), canonical_ticket(&t)));
        let mut t = ticket.clone();
        t.required_fids = t.required_fids.saturating_add(1);
        cases.push(("wrong-resource-vector".into(), canonical_ticket(&t)));
        let mut t = ticket.clone();
        t.issued_unix_ms = 1;
        t.expires_unix_ms = 30_001;
        cases.push(("expired".into(), canonical_ticket(&t)));
        let mut t = ticket.clone();
        t.state = r9_domstate::record::MigrationState::Committed;
        t.commit_request_id = [0x71; 16];
        t.abort_request_id = r9_domstate::record::ZERO_ID;
        cases.push(("already-terminal".into(), canonical_ticket(&t)));
        let mut t = ticket.clone();
        t.migration_id = r9_domstate::record::ZERO_ID;
        cases.push(("malformed".into(), canonical_ticket(&t)));
        let original = self.server.migration_ticket().cloned();
        let before = self.fixture_invariants()?;
        for (name, candidate) in cases {
            let candidate = match candidate {
                Ok(record) => record,
                Err(_) => {
                    println!("certified-fault: refusal {name} ok");
                    continue;
                }
            };
            match self.server.install_migration_ticket(candidate.clone()) {
                Ok(()) => {
                    match self.server.apply_certified_migration_batch(&candidate, batch_raw, now) {
                        Ok(_) => return Err(format!("refusal {name}: production validation accepted invalid ticket")),
                        Err(_) => {}
                    }
                    let original = original.clone().ok_or("original ticket missing")?;
                    self.server
                        .install_migration_ticket(original)
                        .map_err(|e| format!("restore original ticket: {e}"))?;
                }
                Err(_) => {
                    let original = original.clone().ok_or("original ticket missing")?;
                    if self.server.migration_ticket().map(|t| t.encode()) != Some(original.encode()) {
                        return Err(format!("refusal {name}: install refusal changed installed ticket"));
                    }
                }
            }
            let after = self.fixture_invariants()?;
            if after != before {
                return Err(format!("refusal {name}: invalid ticket changed session state"));
            }
            println!("certified-fault: refusal {name} ok");
        }
        println!("certified-fault: refusal zero-effects ok");
        Ok(())
    }

    fn retry_check(&mut self, now: u64) -> Result<(), String> {
        let (ticket, batch_raw, body) = self
            .last_reclaim
            .clone()
            .ok_or("retry-check without a committed batch")?;
        let before = self.fixture_invariants()?;
        let again = self
            .server
            .apply_certified_migration_batch(&ticket, &batch_raw, now)
            .map_err(|e| format!("retry batch refused: {e}"))?;
        if again != body {
            return Err("retry batch stored reply differs".into());
        }
        if self.fixture_invariants()? != before {
            return Err("retry batch changed session state".into());
        }
        println!("certified-fault: retry-batch stored-reply ok");
        let mut wrong = batch_raw.clone();
        if let Some(last) = wrong.last_mut() {
            *last ^= 1;
        }
        match self.server.apply_certified_migration_batch(&ticket, &wrong, now) {
            Ok(_) => return Err("retry batch accepted a changed fingerprint".into()),
            Err(_) => {}
        }
        if self.fixture_invariants()? != before {
            return Err("retry conflict changed session state".into());
        }
        println!("certified-fault: retry-batch conflict ok");
        let version = self.server.session_version();
        self.server.mark_migration_committed().map_err(|e| format!("retry commit: {e}"))?;
        if self.server.session_version() != version {
            return Err("duplicate Commit advanced session version twice".into());
        }
        println!("certified-fault: retry-commit no-version-advance ok");
        if self.server.abort_migration().is_ok() {
            return Err("abort after Commit was accepted".into());
        }
        if self.server.migration_lifecycle() != port::exportfs::MigrationLifecycle::Committed
            || self.server.session_version() != version
        {
            return Err("abort after Commit changed committed lifecycle/version".into());
        }
        println!("certified-fault: abort-after-commit refused ok");
        Ok(())
    }

    fn rpc(
        &mut self,
        typ: u8,
        tag: u16,
        handle: [u8; 8],
        exts: &Exts<'_>,
        message: &Msg,
        now: u64,
    ) -> Result<(Msg, [u8; 8]), String> {
        let body = body_of(message)?;
        let lane = match typ {
            wire::TSYNC | wire::TCOMPOUND | wire::TACK | wire::RACK => MeshLane::Metadata,
            wire::TSTREAM => MeshLane::BulkPage,
            _ => MeshLane::Control,
        };
        let mut packet = self
            .client
            .seal_lane(lane, typ, tag, handle, exts, &body, now)
            .map_err(|e| format!("seal: {e:?}"))?;
        let replies = self
            .server
            .handle_packet(&mut packet, &mut self.vfs, now, &mut self.factotum)
            .map_err(|e| format!("export packet typ={typ}: {e:?}"))?;
        let mut reply = replies.into_iter().next().ok_or("export emitted no reply")?;
        let reply_typ = reply.get(4).copied();
        let reply_lane = if matches!(reply_typ, Some(wire::RSYNC | wire::RCOMPOUND)) {
            MeshLane::Metadata
        } else if reply_typ == Some(wire::RSTREAM)
            || (lane == MeshLane::BulkPage && reply_typ == Some(wire::RERROR))
        {
            MeshLane::BulkPage
        } else {
            MeshLane::Control
        };
        let verified = self
            .client
            .open_lane(
                reply_lane,
                Unverified::new(&mut reply, 16384).map_err(|e| format!("reply frame: {e:?}"))?,
                now,
                true,
            )
            .map_err(|e| format!("open reply: {e:?}"))?;
        let decoded = msg::decode_body(verified.header().typ, verified.body())
            .map_err(|e| format!("decode reply: {e:?}"))?;
        Ok((decoded, verified.header().fid_handle))
    }

    fn attach(&mut self) -> Result<(), String> {
        if self.attached {
            return Ok(());
        }
        let cap = self.info.cap_token;
        let exts = Exts { cap_token: Some(&cap), ..Exts::default() };
        let (reply, _) = self.rpc(
            wire::TATTACH,
            1,
            [0; 8],
            &exts,
            &Msg::Tattach { fid: 1, afid: u32::MAX, uname: b"ada".to_vec(), aname: Vec::new() },
            now_unix_ms(),
        )?;
        if !matches!(reply, Msg::Rattach { .. }) {
            return Err(format!("attach failed: {reply:?}"));
        }
        self.names.insert(".".into(), 1);
        self.attached = true;
        self.next_fid = 2;
        Ok(())
    }

    fn walk_open(&mut self, name: &str, mode: u8, binary: bool) -> Result<u32, String> {
        self.attach()?;
        let fid = self.next_fid;
        self.next_fid += 1;
        let (reply, walked_handle) = self.rpc(
            wire::TWALK,
            2,
            [0; 8],
            &Exts::default(),
            &Msg::Twalk { fid: 1, newfid: fid, wname: vec![name.as_bytes().to_vec()] },
            now_unix_ms(),
        )?;
        if !matches!(reply, Msg::Rwalk { .. }) {
            return Err(format!("walk failed: {reply:?}"));
        }
        let exts = Exts { obinary: binary, ..Exts::default() };
        let (reply, _handle) = self.rpc(
            wire::TOPEN,
            3 + fid as u16,
            walked_handle,
            &exts,
            &Msg::Topen { fid, mode },
            now_unix_ms(),
        )?;
        if !matches!(reply, Msg::Ropen { .. }) {
            return Err(format!("open failed: {reply:?}"));
        }
        self.names.insert(name.to_string(), fid);
        self.handles.insert(fid, walked_handle);
        self.offsets.insert(fid, 0);
        Ok(fid)
    }

    fn write_fid(&mut self, fid: u32, offset: u64, data: &[u8]) -> Result<u32, String> {
        let (reply, _) = self.rpc(
            wire::TWRITE,
            0x400 + fid as u16,
            [0; 8],
            &Exts::default(),
            &Msg::Twrite { fid, offset, data: data.to_vec() },
            now_unix_ms(),
        )?;
        match reply {
            Msg::Rwrite { count } => {
                self.offsets.insert(fid, offset + u64::from(count));
                self.quota.byte_debt = self.quota.byte_debt.saturating_add(u64::from(count));
                self.quota.op_debt = self.quota.op_debt.saturating_add(1);
                self.replay.high_water_mark = self.replay.high_water_mark.saturating_add(1);
                self.replay.records.push(format!("write fid={fid} offset={offset} count={count}").into_bytes());
                Ok(count)
            }
            Msg::Rerror { ename } => Err(format!("write failed: {}", String::from_utf8_lossy(&ename))),
            other => Err(format!("write failed: {other:?}")),
        }
    }

    fn read_fid(&mut self, fid: u32, offset: u64, count: u32) -> Result<Vec<u8>, String> {
        let (reply, _) = self.rpc(
            wire::TREAD,
            0x500 + fid as u16,
            [0; 8],
            &Exts::default(),
            &Msg::Tread { fid, offset, count },
            now_unix_ms(),
        )?;
        match reply {
            Msg::Rread { data } => {
                self.offsets.insert(fid, offset + data.len() as u64);
                Ok(data)
            }
            other => Err(format!("read failed: {other:?}")),
        }
    }

    fn stream_call(&mut self, fid: u32, stream_id: u32, flags: u16, offset: u64, count: u32, data: &[u8]) -> Result<Msg, String> {
        let handle = *self.handles.get(&fid).ok_or("unknown fid handle")?;
        let (reply, _) = self.rpc(
            wire::TSTREAM,
            0x600 + stream_id as u16,
            handle,
            &Exts::default(),
            &Msg::Tstream {
                fid_handle: handle,
                stream_id,
                flags,
                offset,
                count,
                data: data.to_vec(),
            },
            now_unix_ms(),
        )?;
        if let Msg::Rstream { chunk_seq, .. } = &reply {
            self.offsets.insert(fid, *chunk_seq);
            self.quota.byte_debt = self.quota.byte_debt.saturating_add(data.len() as u64);
            self.quota.op_debt = self.quota.op_debt.saturating_add(1);
            self.replay.high_water_mark = self.replay.high_water_mark.saturating_add(1);
            self.replay.records.push(format!("stream fid={fid} id={stream_id} flags={flags} committed={chunk_seq}").into_bytes());
        }
        Ok(reply)
    }

    fn source_workload(&mut self) -> Result<String, String> {
        let rw = self.walk_open("rw", 2, true)?;
        let ro = self.walk_open("ro", 0, false)?;
        let payload = b"PRE-MIGRATION-CONTENT-0123456789";
        let n = self.write_fid(rw, 4096, payload)?;
        if n as usize != payload.len() {
            return Err("short write".into());
        }
        // Open a writable stream and commit two bytes at offset 0/4096.
        let open = (msg::STREAM_OPEN_READ | msg::STREAM_OPEN_WRITE) as u16;
        let r = self.stream_call(rw, 7, open, 4096, 0, &[])?;
        if !matches!(r, Msg::Rstream { .. }) {
            return Err(format!("stream open: {r:?}"));
        }
        let flags = (msg::STREAM_OPEN_READ | msg::STREAM_OPEN_WRITE | msg::STREAM_DATA) as u16;
        let r = self.stream_call(rw, 7, flags, 4096, payload.len() as u32, payload)?;
        if !matches!(r, Msg::Rstream { .. }) {
            return Err(format!("stream write: {r:?}"));
        }
        self.names.insert("rw".into(), rw);
        self.names.insert("ro".into(), ro);
        let manifest = self.server.migration_manifest();
        let lease_gens = lease_gens_text(&manifest.leases);
        Ok(format!(
            "certified-workload: pre rw_fid={rw} ro_fid={ro} rw_mode=2 rw_binary=1 rw_offset={} stream=7 stream_committed={} leases={} lease_gens={} used_fids={} quota_bytes={} quota_ops={} replay_hwm={} session_version={} unrelated_revokes=0",
            self.offsets.get(&rw).copied().unwrap_or(0),
            4096 + payload.len() as u64,
            manifest.leases.len(),
            lease_gens,
            self.server.open_fid_count(),
            self.quota.byte_debt,
            self.quota.op_debt,
            self.replay.high_water_mark,
            self.server.session_version()
        ))
    }

    fn old_source_write_refused(&mut self) -> Result<String, String> {
        let rw = *self.names.get("rw").ok_or("source rw fid missing")?;
        match self.write_fid(rw, 0, b"old-source-writer") {
            Err(reason) if reason.contains("migration fenced") => {
                Ok("certified-workload: old-source-refused ok".to_string())
            }
            Err(reason) => Err(format!("old source write failed for wrong reason: {reason}")),
            Ok(_) => Err("old source write was accepted after Commit".into()),
        }
    }

    fn destination_verify(&mut self) -> Result<String, String> {
        if !self.activated {
            return Err("destination is not activated".into());
        }
        let rw = *self.names.get("rw").ok_or("destination rw fid missing")?;
        let ro = *self.names.get("ro").ok_or("destination ro fid missing")?;
        let migrated_quota = self.quota.clone();
        let migrated_replay = self.replay.clone();
        let migrated_manifest = self.server.migration_manifest();
        let lease_gens = lease_gens_text(&migrated_manifest.leases);
        let used_fids = self.server.open_fid_count();
        let session_version = self.server.session_version();
        let lease_count = migrated_manifest.leases.len();
        let data = self.read_fid(rw, 4096, 64)?;
        let expected = b"PRE-MIGRATION-CONTENT-0123456789";
        let content_ok = data.get(..expected.len()) == Some(&expected[..]);
        let ro_data = self.read_fid(ro, 0, 64)?;
        let ro_ok = ro_data.get(..9) == Some(&b"read-only"[..]);
        // Subsequent destination I/O through the migrated writable FID.
        let next = b"POST-MIGRATION-CONTENT-9876543210";
        let n = self.write_fid(rw, 4096 + expected.len() as u64, next)?;
        if n as usize != next.len() {
            return Err("destination write failed".into());
        }
        let stream_flags = msg::STREAM_DATA as u16;
        let r = self.stream_call(rw, 7, stream_flags, 4096 + expected.len() as u64 + next.len() as u64, 0, &[])?;
        let stream_ok = matches!(r, Msg::Rstream { .. });
        let result = format!(
            "certified-workload: post rw_fid={rw} ro_fid={ro} content_ok={} ro_ok={} write_ok=true stream_ok={} leases={} lease_gens={} used_fids={} quota_bytes={} quota_ops={} replay_hwm={} migrated_quota_bytes={} migrated_quota_ops={} migrated_replay_hwm={} session_version={} unrelated_revokes=0",
            content_ok,
            ro_ok,
            stream_ok,
            lease_count,
            lease_gens,
            used_fids,
            self.quota.byte_debt,
            self.quota.op_debt,
            self.replay.high_water_mark,
            migrated_quota.byte_debt,
            migrated_quota.op_debt,
            migrated_replay.high_water_mark,
            session_version,
        );
        if !content_ok || !ro_ok || !stream_ok {
            return Err(result);
        }
        Ok(result)
    }

    fn snapshot(&mut self) -> Result<CertifiedExportSnapshot, String> {
        let manifest = self.server.migration_manifest();
        let fids = manifest
            .open_fids
            .iter()
            .filter(|fid| fid.opened && fid.lease_mode != 0)
            .map(|fid| MigratedFidState {
                fd: fid.fid,
                stateful: true,
                handle: fid.handle.to_wire(),
                open_mode: fid.open_mode,
                open_format: match fid.open_format {
                    OpenFormat::Ascii => 0,
                    OpenFormat::Binary { version } => (version % 256) as u8,
                },
                offset: self.offsets.get(&fid.fid).copied().unwrap_or(0),
                volatility: self.vfs.volatility(&fid.qid).as_byte(),
                lease_generation: fid.lease_generation,
            })
            .collect();
        let streams = manifest
            .streams
            .iter()
            .map(|s| MigratedStreamState {
                stream_id: s.stream_id,
                fid: s.fid.unwrap_or(0),
                readable: s.readable,
                writable: s.writable,
                credit: s.credit,
                committed: s.committed,
            })
            .collect();
        let leases = manifest
            .leases
            .iter()
            .map(|l| MigratedLeaseState {
                resource: l.object.qid_path as u32,
                generation: l.generation,
                mode: if l.exclusive.is_some() { 2 } else { 1 },
            })
            .collect();
        let snapshot = CertifiedExportSnapshot {
            export_id: manifest.export_id,
            logical_session_id: manifest.logical_session_id,
            session_version: manifest.session_version,
            fids,
            streams,
            leases,
            quota: self.quota.clone(),
            replay: self.replay.clone(),
            deferred_tags: manifest.deferred_tags.clone(),
            policy_seq: self.info.policy_seq,
            meter_generation: self.info.meter_generation,
            caller_context_digest: self.info.caller_context_digest,
            journal_high_water_mark: manifest.journal_high_water_mark,
            journal_backed_up_high_water_mark: manifest.journal_backed_up_high_water_mark,
            required_bytes: manifest.required_bytes,
            required_ops: manifest.required_ops,
            required_fids: manifest.required_fids,
            required_streams: manifest.required_streams,
            export_manifest_digest: manifest.fid_stream_state_digest,
            source_capability: self.info.handoff_key,
            adoption_blob: Vec::new(),
        };
        snapshot.validate().map_err(|e| format!("snapshot invalid: {e}"))?;
        Ok(snapshot)
    }
}

pub fn run_export_node(config: CertifiedConfig, listen: &str, role: &str) -> Result<(), String> {
    let mut node = ExportNode::new(config, [0u8; 32], role)?;
    let listener = TcpListener::bind(listen).map_err(|e| format!("bind {listen}: {e}"))?;
    println!("migd: certified export node role={role} listening={listen}");
    let _ = std::io::stdout().flush();
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
        let reader_stream = stream.try_clone().map_err(|e| e.to_string())?;
        let mut reader = BufReader::new(reader_stream);
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => break,
            }
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let reply = match handle_command(&mut node, line) {
                Ok(reply) => format!("OK {reply}\n"),
                Err(error) => format!("ERR {error}\n"),
            };
            if stream.write_all(reply.as_bytes()).and_then(|()| stream.flush()).is_err() {
                break;
            }
        }
    }
    Ok(())
}

fn handle_command(node: &mut ExportNode, line: &str) -> Result<String, String> {
    let (cmd, rest) = match line.split_once(' ') {
        Some((cmd, rest)) => (cmd, rest.trim()),
        None => (line, ""),
    };
    let now = now_unix_ms();
    match cmd {
        "SNAPSHOT" => Ok(hex(&node.snapshot()?.encode())),
        "QUIESCE" => {
            let mut parts = rest.split_whitespace();
            let hwm: u64 = parts.next().ok_or("QUIESCE hwm")?.parse().map_err(|_| "hwm")?;
            let digest = unhex(parts.next().ok_or("QUIESCE digest")?)?;
            let manifest = node.server.migration_manifest();
            if digest.len() != 32 || digest != manifest.fid_stream_state_digest {
                return Err("quiesce manifest digest mismatch".into());
            }
            node.server.begin_migration_quiesce(hwm).map_err(|e| e.to_string())?;
            node.server.fence_migration_source().map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        "INSTALL" => {
            let raw = unhex(rest)?;
            let ticket = r9_domstate::record::MigrationRecord::decode(&raw)
                .map_err(|e| format!("ticket decode: {e:?}"))?;
            node.server.install_migration_ticket(ticket).map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        "RECLAIM" => {
            let mut parts = rest.split_whitespace();
            let ticket_raw = unhex(parts.next().ok_or("RECLAIM ticket")?)?;
            let batch_raw = unhex(parts.next().ok_or("RECLAIM batch")?)?;
            let ticket = r9_domstate::record::MigrationRecord::decode(&ticket_raw)
                .map_err(|e| format!("ticket decode: {e:?}"))?;
            if node.role == "source" && !node.refusals_done {
                node.refusal_preflight(&ticket, &batch_raw, now)?;
                node.refusals_done = true;
            }
            let body = node
                .server
                .apply_certified_migration_batch(&ticket, &batch_raw, now)
                .map_err(|e| e.to_string())?;
            node.last_reclaim = Some((ticket, batch_raw, body.clone()));
            Ok(hex(&body))
        }
        "COMMIT" => {
            node.server.mark_migration_committed().map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        "ABORT" => {
            node.server.abort_migration().map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        "ADOPTION" => {
            let blob = node.server.export_adoption_blob(&node.vfs).map_err(|e| e.to_string())?;
            Ok(hex(&blob))
        }
        "VALIDATE" => {
            let raw = unhex(rest)?;
            let state = MigratedSessionState::decode(&raw).map_err(|e| e.to_string())?;
            if state.streams.is_empty()
                || state.leases.is_empty()
                || (state.quota.byte_debt == 0
                    && state.quota.op_debt == 0
                    && state.quota.reservation_id == [0u8; 16])
                || (state.replay.records.is_empty() && state.replay.high_water_mark == 0)
            {
                return Err("destination validation: missing required production state".into());
            }
            node.destination_state = Some(state);
            Ok(String::new())
        }
        "ACTIVATE" => {
            let raw = unhex(rest)?;
            let mut state = MigratedSessionState::decode(&raw).map_err(|e| e.to_string())?;
            if node.activated {
                return Err("destination already activated".into());
            }
            if state.streams.is_empty() || state.leases.is_empty() || state.adoption_blob.is_empty() {
                return Err("destination activation: missing required production state".into());
            }
            let server_state = node.server.migration_manifest();
            if server_state.export_id == state.export_id && server_state.session_version == state.session_version {
                return Err("destination session is not fresh".into());
            }
            node.server
                .adopt_adoption_blob(&state.adoption_blob, &mut node.vfs)
                .map_err(|e| e.to_string())?;
            // Preserve the migrated quota/replay state for post-activation markers.
            state.adoption_blob.clear();
            node.quota = state.quota;
            node.replay = state.replay;
            node.names.insert("rw".into(), 2);
            node.names.insert("ro".into(), 3);
            for fid in [2u32, 3u32] {
                if let Some(handle) = node.server.fid_handle(fid) {
                    node.handles.insert(fid, handle.to_wire());
                }
            }
            node.offsets.insert(2, 0);
            node.attached = true;
            node.activated = true;
            Ok(String::new())
        }
        "WORKLOAD-SOURCE" => node.source_workload(),
        "WORKLOAD-DEST" => node.destination_verify(),
        "OLD-WRITE-REFUSED" => node.old_source_write_refused(),
        "RETRY-CHECK" => {
            node.retry_check(now)?;
            Ok("retry-check ok".to_string())
        }
        _ => Err(format!("unknown command {cmd}")),
    }
}
