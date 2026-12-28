//! Real protected-profile fixtures for canonical `rx`/`rexexec` parity tests.
//!
//! Every profile is loaded by the real Factotum `Resident::load` from files
//! produced by the real canonical directory, unified-policy, CRL, store and
//! witness code. No fake authentication or legacy decoder is involved.

#![allow(dead_code)]

pub mod fake_factotum;
pub mod fake_os;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::identity::directory;
use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, Domain, Gid,
    GROUP_LIMITS, IssuerId, KeyId, ParsedCredential, Principal, RootPin, Serial, Subject, Uid,
    VerifiedCrl,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::blake3_hash;
use ds::idset64::IdSet64;
use factotum::env::Env;
use factotum::keyring::KeyRing;
use factotum::proto::noise_ik::{Provider as AgentProvider, Resident};
use factotum::rpc::{CoreCtx, FsState, LogBuf, local_noise, rpc_read_with, rpc_write};
use factotum::wire::{TICKETLEN, TICKREQLEN};
use r9_identity_store::{Checkpoint, Pair, PolicyLimits, Publication, Store, Witness};
use r9_rbac::membership::writer::{Mapping, Policy, Provider, VerifiedLabels};
use r9_rbac::quota::{QuotaBinding, QuotaBindingKind, QuotaPolicy, QuotaProfile, QuotaProfileId};
use r9_rbac::wire::scope_path_hash64;
use r9_rbac::{
    PermMask, PolicyTables, PrincipalRecord, ProviderRecord, ScopeMode, ScopeRecord,
    SigningParams, encode_signed_policy,
};

use cpusrv::admission::listener::{ByteSession, Profile as RexecProfile};
use meshsession::segmented::Rpc;
use meshsession::segmented::stream::{ClientSession, Options, dial_with};

pub const DOM: &str = "consumer.test";
pub const ROOT: u8 = 1;
pub const CA: u8 = 2;
pub const WIDE: u64 = (1 << 53) + 1;
pub const BOB: u64 = 1;
pub const IMPORT: u64 = (1 << 32) + 1;
pub const CPU: u64 = 64;
pub const EFFECTIVE: &[u64] = &[0, CPU, IMPORT, u64::MAX];
pub const CLIENT: [u8; 32] = [0x21; 32];
pub const BOB_SECRET: [u8; 32] = [0x22; 32];
pub const SERVER: [u8; 32] = [0x31; 32];
pub const PSK: [u8; 32] = [0x41; 32];
pub const WITNESS_SEED: [u8; 32] = [49; 32];
pub const USERS: &str =
    "9007199254740993:glenda::\n1:bob::\ng64:cpu_access::\ng4294967297:import::\n";
pub const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 8192, referenced_bytes: 4096, sets: GROUP_LIMITS };
pub const FIELDS: CrlFields = CrlFields { seq: 1, current_epoch: 7, min_valid_epoch: 1 };

pub fn key(id: u8) -> AuthorityKey {
    AuthorityKey {
        issuer_id: IssuerId::new([id; 16]).unwrap(),
        kid: KeyId::new(1).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(&[id; 32]),
    }
}

pub fn pin() -> RootPin {
    RootPin { domain: Domain::from_name(DOM), key: key(ROOT) }
}

pub fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

pub fn frame(ids: &[u64]) -> Vec<u8> {
    let groups = set(ids);
    let mut out = vec![0; groups.encoded_len().unwrap()];
    groups.encode_into(&mut out).unwrap();
    out
}

pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

pub fn credential_for(uid: u64, public: [u8; 32]) -> ParsedCredential {
    let cert = |issuer, serial, valid_from, subject, public| {
        let beacon = match subject {
            Subject::Authority(_) => [0; 32],
            _ => DalekEd25519.pubkey_from_seed(&[issuer; 32]),
        };
        let fields = CertificateFields {
            reference: CertificateRef {
                domain: pin().domain,
                issuer_id: key(issuer).issuer_id,
                serial: Serial::new(serial).unwrap(),
            },
            issuer_kid: key(issuer).kid,
            valid_from,
            expires: 10,
            static_x25519_pub: public,
            beacon_signing_pub: beacon,
            subject,
        };
        let grants = set(&[0, 1, 63, CPU, IMPORT, u64::MAX]);
        BundledCertificate::sign(fields, &grants, &[issuer; 32]).unwrap()
    };
    let leaf = cert(CA, uid, 5, Subject::User(Uid::new(uid).unwrap()), public);
    let authority = cert(ROOT, WIDE + 1, 3, Subject::Authority(key(CA)), [8; 32]);
    ParsedCredential::new(leaf, Some(authority)).unwrap()
}

pub fn node_credential() -> ParsedCredential {
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: pin().domain,
            issuer_id: key(ROOT).issuer_id,
            serial: Serial::new(42).unwrap(),
        },
        issuer_kid: key(ROOT).kid,
        valid_from: 1,
        expires: 10,
        static_x25519_pub: X25519.pubkey_from_secret(&SERVER),
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[ROOT; 32]),
        subject: Subject::Node,
    };
    ParsedCredential::new(
        BundledCertificate::sign(fields, &set(&[]), &[ROOT; 32]).unwrap(),
        None,
    )
    .unwrap()
}

pub fn default_policy() -> Policy {
    let domain = pin().domain;
    let mapping = |id, groups: &[u64]| {
        let uid = Uid::new(id).unwrap();
        Mapping { slot: 0, uid, mapped_uid: uid, projected: set(groups) }
    };
    Policy {
        domain,
        sequence: 1,
        issued_epoch: 6,
        min_valid_epoch: 1,
        providers: vec![Provider {
            slot: 0,
            origin: domain,
            enabled: true,
            ceiling: set(&[0, 1, CPU, IMPORT, u64::MAX]),
        }],
        mappings: vec![
            mapping(WIDE, &[0, 63, CPU, IMPORT, u64::MAX]),
            mapping(BOB, &[1, CPU]),
        ],
        projections: vec![],
    }
}

pub fn quota_policy() -> QuotaPolicy {
    let mut profiles = vec![
        QuotaProfile::unlimited(),
        QuotaProfile::default_anon(),
        QuotaProfile {
            sustained_bps: 1_000_000,
            burst_bytes: 1000,
            max_iops: 100,
            max_stateful_fids: 0,
            qos_class: 1,
            flags: 1,
        },
    ];
    profiles[2].flags |= 0x01;
    let mut bindings = vec![QuotaBinding {
        kind: QuotaBindingKind::PrincipalOverride,
        scope_present: false,
        scope_id: 0,
        provider_slot: 0,
        role_id: 0,
        principal_uid: WIDE,
        quota_id: QuotaProfileId(2),
    }];
    bindings.sort_by_key(QuotaBinding::selector_key);
    QuotaPolicy { profiles, bindings }
}

pub fn sign_policy(
    users: &str,
    dir_seq: u64,
    policy: Policy,
    quota: QuotaPolicy,
    limits: PolicyLimits,
) -> (Vec<u8>, [u8; directory::HEADER_LEN], String) {
    let root = pin();
    let signature = directory::sign(&root, dir_seq, users.as_bytes(), &[ROOT; 32]).unwrap();
    let labels = VerifiedLabels::verify_users(&root, DOM, &signature, users.as_bytes(), 1).unwrap();
    let directory = crypto::identity::directory::VerifiedDirectory::verify(
        &signature,
        users.as_bytes(),
        &root,
        1,
    )
    .unwrap();
    let providers = {
        let mut p = policy
            .providers
            .iter()
            .map(|provider| ProviderRecord {
                provider_slot: provider.slot,
                enabled: provider.enabled,
                crl_fail_closed: true,
                provider_domain_hash: provider.origin.0,
                group_ceiling: provider.ceiling.clone(),
                allowed_perm_ceiling: PermMask::EMPTY,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 0,
            })
            .collect::<Vec<_>>();
        p.sort_unstable_by_key(|p| p.provider_slot);
        p
    };
    let principals = {
        let mut p = policy
            .mappings
            .iter()
            .map(|mapping| PrincipalRecord {
                provider_slot: mapping.slot,
                flags: 0,
                uid: mapping.uid,
                mapped_uid: mapping.mapped_uid,
                projected_groups: mapping.projected.clone(),
                active_roles: Vec::new(),
                overrides: Vec::new(),
            })
            .collect::<Vec<_>>();
        p.sort_unstable_by_key(|m| (m.provider_slot, m.uid.get()));
        p
    };
    let projections = {
        let mut p = policy
            .projections
            .iter()
            .map(|projection| r9_rbac::ProjectionRecord {
                provider_slot: projection.slot,
                origin_gid: projection.origin,
                serving_gid: projection.serving,
            })
            .collect::<Vec<_>>();
        p.sort_unstable_by_key(|p| (p.provider_slot, p.origin_gid.0));
        p
    };
    let scopes = vec![ScopeRecord {
        scope_id: 0,
        parent_scope_id: 0,
        canon_path: "/".to_string(),
        path_hash64: scope_path_hash64(&root.domain.0, "/"),
        scope_mode: ScopeMode::PosixGroupSet,
        stateless_epoch: 1,
        flags: 0,
    }];
    let tables = PolicyTables {
        domain_hash: root.domain.0,
        anon_perm_ceiling: PermMask::EMPTY,
        anon_role: None,
        providers,
        claims: Vec::new(),
        scopes,
        scope_role_rules: Vec::new(),
        principals,
        projections,
        quota,
    };
    let params = SigningParams {
        issuer_kid: root.key.kid.get(),
        flags: 0,
        policy_seq: policy.sequence,
        issued_epoch: policy.issued_epoch,
        min_valid_epoch: policy.min_valid_epoch,
    };
    let image = encode_signed_policy(&DalekEd25519, &[ROOT; 32], &tables, &directory, &params)
        .map_err(|e| format!("encode policy: {e:?}"));
    let image = match image {
        Ok(image) => image,
        Err(e) => {
            // Keep the fixture's helper total for callers that expect a policy
            // image; invalid policy inputs are reported by the panic text.
            panic!("{e}");
        }
    };
    let check = labels
        .verify_policy(&image, policy.issued_epoch, policy.sequence, limits)
        .unwrap();
    let _ = check;
    (image, signature, users.to_string())
}

#[derive(Clone)]
pub struct Image {
    pub signature: [u8; directory::HEADER_LEN],
    pub users: String,
    pub policy: Vec<u8>,
}

impl Image {
    pub fn sign(users: &str, seq: u64, policy: Policy, quota: QuotaPolicy, limits: PolicyLimits) -> Self {
        let (policy, signature, users) = sign_policy(users, seq, policy, quota, limits);
        Self { signature, users, policy }
    }

    pub fn pair(&self) -> Pair<'_> {
        Pair { signature: &self.signature, users: self.users.as_bytes(), policy: &self.policy }
    }
}

pub fn crl_list(fields: CrlFields, uids: &[u64], refs: &[(u8, u64)]) -> Vec<u8> {
    let mut entries: Vec<(IssuerId, IdSet64)> = refs
        .iter()
        .map(|(id, n)| (key(*id).issuer_id, set(&[*n])))
        .collect();
    entries.sort_unstable_by_key(|(id, _)| *id);
    let refs: Vec<_> = entries.iter().map(|(id, s)| (*id, s)).collect();
    fields.sign(&pin(), &set(uids), refs.as_slice(), &[ROOT; 32]).unwrap()
}

pub struct Fixture {
    pub path: PathBuf,
    pub store: Store,
    pub image: Image,
    pub crl: Vec<u8>,
    pub witness: Witness,
    pub witness_key: [u8; 32],
    pub now: u64,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

impl Fixture {
    pub fn new() -> Self {
        Self::with_policy(USERS, default_policy(), QuotaPolicy::default(), None)
    }

    pub fn with_quota(users: &str, policy: Policy, quota: QuotaPolicy) -> Self {
        Self::with_policy(users, policy, quota, None)
    }

    pub fn with_user_credential(user_credential: &[u8]) -> Self {
        Self::with_policy(USERS, default_policy(), QuotaPolicy::default(), Some(user_credential))
    }

    pub fn with_policy(
        users: &str,
        policy: Policy,
        quota: QuotaPolicy,
        user_credential: Option<&[u8]>,
    ) -> Self {
        Self::with_policy_at(users, policy, quota, user_credential, unix_now())
    }

    pub fn with_stale_age(age_secs: u64) -> Self {
        let now = unix_now().saturating_sub(age_secs);
        Self::with_policy_at(USERS, default_policy(), QuotaPolicy::default(), None, now)
    }

    /// A fresh fixture whose CRL becomes stale after about `margin_secs`.
    pub fn with_freshness_margin(margin_secs: u64) -> Self {
        let now = unix_now()
            .saturating_sub(crypto::crl::MAX_CRL_AGE_EPOCHS * crypto::crl::EPOCH_SECS)
            .saturating_add(margin_secs);
        Self::with_policy_at(USERS, default_policy(), QuotaPolicy::default(), None, now)
    }

    pub fn decoded_policy(&self, min_seq: u64, epoch: u16) -> r9_rbac::DecodedPolicy {
        let dir = crypto::identity::directory::VerifiedDirectory::verify(
            &self.image.signature,
            self.image.users.as_bytes(),
            &pin(),
            1,
        )
        .unwrap();
        r9_rbac::decode_and_verify(
            &DalekEd25519,
            &self.image.policy,
            &pin().domain.0,
            min_seq,
            epoch,
            &pin(),
            &dir,
        )
        .unwrap()
    }

    pub fn with_policy_at(
        users: &str,
        policy: Policy,
        quota: QuotaPolicy,
        user_credential: Option<&[u8]>,
        now: u64,
    ) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let id = N.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("target/rexec-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        let crl = crl_list(FIELDS, &[], &[]);
        let store =
            Store::create(path.join("published"), pin(), LIMITS, Publication { crl: &crl, published_unix: now }, now)
                .unwrap();
        let image = Image::sign(users, 1, policy, quota, LIMITS);
        store.publish_pair(image.pair(), now).unwrap();
        let witness = Witness::create(&path.join("authority"), &store, &WITNESS_SEED).unwrap();
        let witness_key = DalekEd25519.pubkey_from_seed(&WITNESS_SEED);
        let receipt = path.join("current.ack");
        fs::write(&receipt, witness.receipt().unwrap()).unwrap();

        let node = node_credential().to_bytes().unwrap();
        let default_user;
        let user = match user_credential {
            Some(bytes) => bytes,
            None => {
                default_user = credential_for(WIDE, X25519.pubkey_from_secret(&CLIENT))
                    .to_bytes()
                    .unwrap();
                &default_user
            }
        };
        let node_digest = blake3_hash(&node);
        for (name, bytes) in [
            ("node.cred", node.as_slice()),
            ("node.digest", &node_digest),
            ("user.cred", user),
            ("witness.pub", &witness_key),
            ("current.crl", &crl),
            ("users.sig", &image.signature),
            ("users", image.users.as_bytes()),
            ("policy", &image.policy),
        ] {
            fs::write(path.join(name), bytes).unwrap();
        }
        Self { path, store, image, crl, witness, witness_key, now }
    }

    pub fn node_digest(&self) -> [u8; 32] {
        <[u8; 32]>::try_from(fs::read(self.path.join("node.digest")).unwrap()).unwrap()
    }

    pub fn profile(&self, service: cpusrv::admission::Service) -> cpusrv::admission::listener::Profile {
        cpusrv::admission::listener::Profile {
            publication: self.path.clone(),
            receipt: self.path.join("current.ack"),
            witness_key: self.witness_key,
            node_digest: self.node_digest(),
            domain: pin().domain,
            user: "glenda".into(),
            uid: Uid::new(WIDE).unwrap(),
            name: "rexec".into(),
            service,
            export_root: None,
            epoch_floor: 1,
        }
    }

    pub fn profile_for(
        &self,
        user: &str,
        uid: u64,
        service: cpusrv::admission::Service,
    ) -> cpusrv::admission::listener::Profile {
        let mut profile = self.profile(service);
        profile.user = user.into();
        profile.uid = Uid::new(uid).unwrap();
        profile
    }

    fn load_resident(
        &self,
        tag: &str,
        name: &str,
        role: &str,
        kind: &str,
        secret: &[u8; 32],
        base: Option<&Path>,
    ) -> Result<Resident, String> {
        let file = self.path.join(format!("{tag}.config"));
        let base = base.unwrap_or(&self.path);
        let p = base.display();
        fs::write(
            &file,
            format!(
                "{name} {role} {kind} {DOM} 1 {p} {}/current.ack {}/witness.pub {}/node.digest",
                self.path.display(),
                self.path.display(),
                self.path.display(),
            ),
        )
        .map_err(|e| e.to_string())?;
        Resident::load(&file, [secret.as_slice(), &PSK].concat().as_slice())
    }

    pub fn client(&self) -> Result<Resident, String> {
        self.load_resident("client", "rexec", "client", "cpu", &CLIENT, None)
    }

    pub fn client_named(&self, tag: &str, secret: &[u8; 32]) -> Result<Resident, String> {
        self.load_resident(&format!("client-{tag}"), "rexec", "client", "cpu", secret, None)
    }

    pub fn client_with_credential(
        &self,
        tag: &str,
        secret: &[u8; 32],
        user_cred: &[u8],
    ) -> Result<Resident, String> {
        let base = self.path.join(format!("client-base-{tag}"));
        fs::create_dir_all(&base).map_err(|e| e.to_string())?;
        for name in ["current.crl", "node.cred", "node.digest", "users", "users.sig", "policy"] {
            fs::copy(self.path.join(name), base.join(name)).map_err(|e| e.to_string())?;
        }
        fs::write(base.join("user.cred"), user_cred).map_err(|e| e.to_string())?;
        self.load_resident(
            &format!("client-cred-{tag}"),
            "rexec",
            "client",
            "cpu",
            secret,
            Some(&base),
        )
    }

    pub fn client_bob(&self) -> Result<Resident, String> {
        let cred = credential_for(BOB, X25519.pubkey_from_secret(&BOB_SECRET)).to_bytes().unwrap();
        self.client_with_credential("bob", &BOB_SECRET, &cred)
    }

    pub fn server(&self) -> Result<Resident, String> {
        self.load_resident("server", "rexec", "server", "cpu", &SERVER, None)
    }

    pub fn refresh_client_base(&self, resident_tag: &str) {
        let _ = resident_tag;
    }

    pub fn publish_pair(&mut self, image: &Image) -> Checkpoint {
        let now = unix_now();
        let before = self.store.checkpoint().unwrap();
        self.store.publish_pair(image.pair(), now).unwrap();
        fs::write(self.path.join("users.sig"), image.signature).unwrap();
        fs::write(self.path.join("users"), image.users.as_bytes()).unwrap();
        fs::write(self.path.join("policy"), &image.policy).unwrap();
        self.image = image.clone();
        self.write_receipt(before);
        before
    }

    pub fn publish_crl_raw(&mut self, crl: &[u8], published_unix: u64) {
        let before = self.store.checkpoint().unwrap();
        self.store
            .publish_crl(Publication { crl, published_unix }, unix_now())
            .unwrap();
        fs::write(self.path.join("current.crl"), crl).unwrap();
        self.crl = crl.to_vec();
        self.write_receipt(before);
    }

    pub fn write_receipt(&mut self, before: Checkpoint) {
        let ack = self.witness.acknowledge(before, &self.store, &WITNESS_SEED).unwrap().to_vec();
        fs::write(self.path.join("current.ack"), ack).unwrap();
    }

    pub fn revoke_certs(&mut self, refs: &[CertificateRef]) {
        let before = self.store.checkpoint().unwrap();
        let now = unix_now();
        let (_, bytes) = self
            .store
            .revoke_certificates(before.crl, refs, &[ROOT; 32], now)
            .unwrap();
        fs::write(self.path.join("current.crl"), &bytes).unwrap();
        self.crl = bytes;
        self.write_receipt(before);
    }

    pub fn revoke_uid(&mut self, uid: u64) {
        let before = self.store.checkpoint().unwrap();
        let fields = CrlFields {
            seq: before.crl.fields.seq + 1,
            current_epoch: before.crl.fields.current_epoch,
            min_valid_epoch: before.crl.fields.min_valid_epoch,
        };
        let crl = crl_list(fields, &[uid], &[]);
        let now = unix_now();
        self.store
            .publish_crl(Publication { crl: &crl, published_unix: now }, now)
            .unwrap();
        fs::write(self.path.join("current.crl"), &crl).unwrap();
        self.crl = crl;
        self.write_receipt(before);
    }

    pub fn successor(&mut self, users: &str, seq: u64, policy: Policy, quota: QuotaPolicy) {
        let image = Image::sign(users, seq, policy, quota, LIMITS);
        self.publish_pair(&image);
    }

    pub fn remove_file(&self, name: &str) {
        let _ = fs::remove_file(self.path.join(name));
    }

    pub fn tamper_file(&self, name: &str, offset: usize) {
        let mut bytes = fs::read(self.path.join(name)).unwrap();
        bytes[offset] ^= 1;
        fs::write(self.path.join(name), bytes).unwrap();
    }

    pub fn old_publication(&self) -> Vec<(String, Vec<u8>)> {
        ["current.ack", "current.crl", "users", "users.sig", "policy"]
            .iter()
            .map(|name| ((*name).to_string(), fs::read(self.path.join(name)).unwrap()))
            .collect()
    }

    pub fn restore_publication(&self, old: &[(String, Vec<u8>)]) {
        for (name, bytes) in old {
            fs::write(self.path.join(name), bytes).unwrap();
        }
    }
}

// Real Factotum in-process agent, matching cpusrv's e2e fixture.
struct TestEnv(u32);

impl Env for TestEnv {
    fn fill_random(&mut self, dst: &mut [u8]) {
        for b in dst {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            *b = self.0 as u8;
        }
    }
    fn register_caphash(&mut self, _: &[u8; 20]) -> bool {
        true
    }
    fn get_as_tickets(
        &mut self,
        _: &str,
        _: &[u8; TICKREQLEN],
    ) -> Result<[u8; 2 * TICKETLEN], String> {
        Err("no auth server".into())
    }
}

pub struct Agent(Arc<Mutex<Resident>>, TestEnv);

impl Env for Agent {
    fn fill_random(&mut self, b: &mut [u8]) {
        self.1.fill_random(b);
    }
    fn register_caphash(&mut self, _: &[u8; 20]) -> bool {
        true
    }
    fn get_as_tickets(
        &mut self,
        _: &str,
        _: &[u8; TICKREQLEN],
    ) -> Result<[u8; 2 * TICKETLEN], String> {
        Err("no auth server".into())
    }
}

impl AgentProvider for Agent {
    type Profile = Resident;
    fn select(&self, _: &str, role: factotum::rpc::SegmentRole, name: &str) -> Option<Weak<Mutex<Resident>>> {
        self.0.lock().unwrap().matches(role, name).then(|| Arc::downgrade(&self.0))
    }
    fn random(&mut self, b: &mut [u8]) -> Result<(), String> {
        self.fill_random(b);
        Ok(())
    }
}

pub fn with_agent<T>(
    resident: Resident,
    seed: u32,
    run: impl FnOnce(&mut CoreCtx<'_, Agent>) -> T,
) -> T {
    let mut core = Core::new(seed);
    let mut env = Agent(Arc::new(Mutex::new(resident)), TestEnv(seed));
    let mut vault = None;
    run(&mut CoreCtx {
        ring: &mut core.ring,
        owner: "glenda",
        askforkeys: false,
        sflag: false,
        legacy: false,
        debug: &mut core.debug,
        seqnum: &mut core.seq,
        log: &mut core.log,
        last_err: &mut core.err,
        env: &mut env,
        vault: &mut vault,
    })
}

struct Core {
    ring: KeyRing,
    env: TestEnv,
    debug: bool,
    seq: u32,
    log: LogBuf,
    err: String,
}

impl Core {
    fn new(seed: u32) -> Core {
        Core {
            ring: KeyRing::new(),
            env: TestEnv(seed),
            debug: false,
            seq: 0,
            log: LogBuf::new(),
            err: String::new(),
        }
    }
}

pub fn rpc_for<'a>(
    ctx: &'a mut CoreCtx<'_, Agent>,
    user: &str,
) -> Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String> + 'a> {
    local_noise(ctx, user.to_string())
}

pub fn counting_rpc<'a>(
    ctx: &'a mut CoreCtx<'_, Agent>,
    user: &str,
    sent: Arc<AtomicUsize>,
    replies: Arc<Mutex<BTreeMap<usize, usize>>>,
) -> Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String> + 'a> {
    let mut state = FsState::new(user.to_string());
    Rpc::new(
        move |request: &[u8]| {
            if request.starts_with(b"part ") {
                sent.fetch_add(1, Ordering::SeqCst);
            }
            rpc_write(&mut state, request)?;
            let mut reply = vec![0u8; 4096];
            let n = rpc_read_with(
                &mut state,
                ctx,
                &mut reply,
                Some(factotum::proto::noise_ik::start),
            )?;
            reply.truncate(n);
            if let Some(rest) = reply.strip_prefix(b"ok part ")
                && rest.len() >= 8
            {
                let total = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
                *replies.lock().unwrap().entry(total).or_insert(0) += 1;
            }
            Ok(reply)
        },
        4096,
    )
    .unwrap()
}

pub fn verify_crl(crl: &[u8], published_unix: u64) -> VerifiedCrl {
    VerifiedCrl::verify(crl, &pin(), published_unix).unwrap()
}

pub fn exchange_named(
    profile: RexecProfile,
    client: Resident,
    server: Resident,
    profile_name: &str,
    aname: &str,
    uname: &str,
    account: &str,
) -> (Result<ByteSession, String>, Result<ClientSession, String>) {
    let profile_name = profile_name.to_string();
    let aname = aname.to_string();
    let uname = uname.to_string();
    let account = account.to_string();
    let (server_io, client_io) = std::os::unix::net::UnixStream::pair().unwrap();
    let task = std::thread::spawn(move || {
        let mut io = server_io;
        io.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        io.set_write_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        with_agent(server, 91, |ctx| {
            let rpc = rpc_for(ctx, "glenda");
            let options = Options::timeout(std::time::Duration::from_secs(5));
            profile.accept_byte_session(&mut io, rpc, &options, || Ok(account))
        })
    });
    let mut io = client_io;
    io.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
    io.set_write_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
    let client_result = with_agent(client, 37, |ctx| {
        let rpc = rpc_for(ctx, "glenda");
        let options = Options::timeout(std::time::Duration::from_secs(5));
        dial_with(&mut io, rpc, &profile_name, &aname, &uname, &options)
    });
    let _ = io.shutdown(std::net::Shutdown::Both);
    let server_result = task.join().unwrap();
    (server_result, client_result)
}

pub fn exchange(
    profile: RexecProfile,
    client: Resident,
    server: Resident,
    aname: &str,
    uname: &str,
    account: &str,
) -> (Result<ByteSession, String>, Result<ClientSession, String>) {
    exchange_named(profile, client, server, "rexec", aname, uname, account)
}

pub fn raw_client_bytes(aname: &str, uname: &str, msg1: &[u8]) -> Vec<u8> {
    let mut out = b"r9mesh\0\0".to_vec();
    out.extend_from_slice(&(aname.len() as u16).to_le_bytes());
    out.extend_from_slice(aname.as_bytes());
    out.extend_from_slice(&(uname.len() as u16).to_le_bytes());
    out.extend_from_slice(uname.as_bytes());
    out.extend_from_slice(&(msg1.len() as u32).to_le_bytes());
    out.extend_from_slice(msg1);
    out
}

pub fn expect_effective_for_glenda() -> Vec<u8> {
    frame(EFFECTIVE)
}

pub fn gid_cpu() -> Gid {
    Gid(CPU)
}

pub fn principal_glenda() -> Principal {
    Principal::User(pin().domain, Uid::new(WIDE).unwrap())
}
