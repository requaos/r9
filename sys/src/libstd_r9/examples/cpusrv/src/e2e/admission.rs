use super::{Core, CoreCtx, TestEnv};
use crate::admission::*;
use crypto::crl::{EPOCH_SECS, MAX_CRL_AGE_EPOCHS};
use crypto::identity::*;
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::mac::Blake3;
use factotum::rpc::{Protocol, SegmentRole, local_segments};
use meshsession::segmented::{Body, Exchange, Kind};
use r9_identity_store::{Authorized, Checkpoint, Pair, Publication, Store};
use r9_rbac::membership::PolicyLimits;
use r9_rbac::membership::writer::{IdSet64, Mapping, Policy, Provider, VerifiedLabels};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

mod public;

const DOM: &str = "consumer.test";
const NOW: u64 = 1_800_000_000;
const ROOT: u8 = 1;
const CA: u8 = 2;
const PEER: [u8; 32] = [7; 32];
const WIDE: u64 = (1 << 53) + 1;
const IMPORT: u64 = (1 << 32) + 1;
const CPU: u64 = 64;
const USERS: &str = "9007199254740993:ada::\n1:bob::\ng64:cpu_access::\ng4294967297:import::\n";
const EFFECTIVE: &[u64] = &[0, CPU, IMPORT, u64::MAX];
const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 8192, referenced_bytes: 4096, sets: GROUP_LIMITS };
const FIELDS: CrlFields = CrlFields { seq: 1, current_epoch: 7, min_valid_epoch: 1 };

fn key(id: u8) -> AuthorityKey {
    AuthorityKey {
        issuer_id: IssuerId::new([id; 16]).unwrap(),
        kid: KeyId::new(1).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(&[id; 32]),
    }
}

fn pin() -> RootPin {
    RootPin { domain: Domain::from_name(DOM), key: key(ROOT) }
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn frame(ids: &[u64]) -> Vec<u8> {
    let groups = set(ids);
    let mut out = vec![0; groups.encoded_len().unwrap()];
    groups.encode_into(&mut out).unwrap();
    out
}

fn credential(uid: u64) -> ParsedCredential {
    credential_for(uid, PEER)
}

fn credential_for(uid: u64, public: [u8; 32]) -> ParsedCredential {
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

fn policy() -> Policy {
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
        mappings: vec![mapping(WIDE, &[0, 63, CPU, IMPORT, u64::MAX]), mapping(1, &[1, CPU])],
        projections: vec![],
    }
}

struct Image {
    signature: [u8; 160],
    users: String,
    policy: Vec<u8>,
}

impl Image {
    fn sign(users: &str, seq: u64, policy: Policy) -> Self {
        Self::sign_with(users, seq, policy, LIMITS)
    }

    fn sign_with(users: &str, seq: u64, policy: Policy, limits: PolicyLimits) -> Self {
        let signature = directory::sign(&pin(), seq, users.as_bytes(), &[ROOT; 32]).unwrap();
        let labels =
            VerifiedLabels::verify_users(&pin(), DOM, &signature, users.as_bytes(), 1).unwrap();
        let policy = policy.sign(&labels, &[ROOT; 32], limits).unwrap();
        Self { signature, users: users.into(), policy }
    }

    fn pair(&self) -> Pair<'_> {
        Pair { signature: &self.signature, users: self.users.as_bytes(), policy: &self.policy }
    }
}

fn list(fields: CrlFields, uids: &[u64], cert: Option<(u8, u64)>) -> Vec<u8> {
    let entries = cert.map(|(id, n)| (key(id).issuer_id, set(&[n])));
    let refs = entries.as_ref().map(|(id, set)| (*id, set));
    fields.sign(&pin(), &set(uids), refs.as_slice(), &[ROOT; 32]).unwrap()
}

fn publication(crl: &[u8]) -> Publication<'_> {
    Publication { crl, published_unix: NOW }
}

struct Fixture {
    store: Store,
    path: PathBuf,
    image: Image,
    crl: Vec<u8>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.path).unwrap();
    }
}

impl Fixture {
    fn new() -> Self {
        Self::with_image(USERS, policy())
    }

    fn with_image(users: &str, policy: Policy) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let id = N.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("target/e2e-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        let crl = list(FIELDS, &[], None);
        let store =
            Store::create(path.join("cache"), pin(), LIMITS, publication(&crl), NOW).unwrap();
        let image = Image::sign(users, 1, policy);
        store.publish_pair(image.pair(), NOW).unwrap();
        Self { store, path, image, crl }
    }

    fn witness(&self) -> Checkpoint {
        self.store.checkpoint().unwrap()
    }

    fn view(&self) -> View<'_, Store> {
        self.using(&self.store)
    }

    fn using<'a, S>(&self, source: &'a S) -> View<'a, S> {
        View { source, witnessed: self.witness(), now_unix: NOW }
    }

    fn import(&self) -> Result<Session, String> {
        self.view().admit(&request(), credential(WIDE), PEER)
    }
}

fn request() -> Request<'static> {
    Request {
        domain: pin().domain,
        min_valid_epoch: 1,
        server_epoch: 7,
        service: Service::from_aname("/mnt/export").unwrap(),
        claimed_user: "ada",
    }
}

#[test]
fn live_owner_remembers_a_new_receipt_even_before_the_list_arrives() {
    use r9_identity_store::{RECEIPT_LEN, Witness};
    struct Feed(std::vec::IntoIter<Vec<u8>>);
    impl Watch for Feed {
        fn read(&mut self) -> Result<([u8; RECEIPT_LEN], u64), String> {
            Ok((self.0.next().ok_or("no receipt")?.try_into().map_err(|_| "bad length")?, NOW))
        }
    }
    let f = Fixture::new();
    let pins = [pin()];
    let seed = &[61; 32];
    let key = DalekEd25519.pubkey_from_seed(seed);
    let mut independent = Witness::create(&f.path.join("witness"), &f.store, seed).unwrap();
    let first = f.witness();
    let old = independent.receipt().unwrap().to_vec();
    let next = list(CrlFields { seq: 2, ..FIELDS }, &[WIDE], None);
    f.store.publish_crl(publication(&next), NOW).unwrap();
    let updated = independent.acknowledge(first, &f.store, seed).unwrap().to_vec();
    let mut bad = updated.clone();
    bad[50] ^= 1;
    let source = Feed(vec![old.clone()].into_iter());
    assert!(Live::start(source, key, &pins, LIMITS, f.image.pair(), &next, 1).is_err());
    let feed =
        Feed(vec![old.clone(), updated.clone(), old, bad, updated.clone(), updated].into_iter());
    let mut live = Live::start(feed, key, &pins, LIMITS, f.image.pair(), &f.crl, 1).unwrap();
    assert!(live.tick(None).is_err());
    assert!(live.tick(Some(&f.crl)).is_err());
    assert!(live.tick(Some(&next)).is_err());
    assert_eq!(live.tick(Some(&next)).unwrap(), 0);
    assert_eq!(live.tick(None).unwrap(), 0);
    assert!(live.tick(None).is_err());
}

fn transport() -> (crate::pump::Hangup, UnixStream, std::sync::Arc<AtomicUsize>) {
    let (server, client) = UnixStream::pair().unwrap();
    client.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let count = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let hangup = std::sync::Arc::new(move || {
        seen.fetch_add(1, Ordering::SeqCst);
        server.shutdown(std::net::Shutdown::Both).unwrap();
    });
    (hangup, client, count)
}

#[test]
fn registry_revokes_active_and_detached_imports_without_closing_other_cpu_users() {
    use std::io::Read;
    let f = Fixture::new();
    let mut live = Registry::new(3);
    let (a, mut first, n1) = transport();
    let (b, mut second, n2) = transport();
    let (c, mut third, n3) = transport();
    let one = live.register(f.import().unwrap(), a, Ok(f.view())).unwrap();
    let two = live.register(f.import().unwrap(), b, Ok(f.view())).unwrap();
    assert_ne!(one, two);
    live.detach(two).unwrap();
    let bob = Request { service: Service::Cpu, claimed_user: "bob", ..request() };
    let session = f.view().admit(&bob, credential(1), PEER).unwrap();
    let three = live.register(session, c, Ok(f.view())).unwrap();
    for (id, service, user) in
        [(one, Service::Cpu, "ada"), (one, Service::Import, "bob"), (two, Service::Import, "ada")]
    {
        assert!(
            live.dispatch(id, service, user, Ok(f.view()), |_| -> Result<(), String> {
                panic!("denied effect")
            })
            .is_err()
        );
    }
    let leaf = live
        .dispatch(one, Service::Import, "ada", Ok(f.view()), |identity| Ok(identity.leaf))
        .unwrap();
    let wrong = CertificateRef { issuer_id: key(ROOT).issuer_id, ..leaf };
    f.store.revoke_certificates(f.witness().crl, &[wrong], &[ROOT; 32], NOW).unwrap();
    assert_eq!(live.recheck(Ok(f.view())).unwrap(), 0);
    f.store.revoke_certificates(f.witness().crl, &[leaf], &[ROOT; 32], NOW).unwrap();
    assert_eq!(live.recheck(Ok(f.view())).unwrap(), 2);
    assert_eq!(first.read(&mut [0]).unwrap(), 0);
    assert_eq!(second.read(&mut [0]).unwrap(), 0);
    assert!(!live.close(one));
    assert!(!live.close(two));
    assert_eq!(n3.load(Ordering::SeqCst), 0);
    live.dispatch(three, Service::Cpu, "bob", Ok(f.view()), |_| Ok(())).unwrap();
    assert!(live.recheck(Err::<View<'_, Store>, _>("witness unavailable".into())).is_err());
    assert_eq!(third.read(&mut [0]).unwrap(), 0);
    assert!(!live.close(three));
    drop(live);
    for n in [n1, n2, n3] {
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn registry_fences_failed_registration_stale_clocks_and_owner_drop() {
    let f = Fixture::new();
    let mut live = Registry::new(1);
    let (a, _first, n1) = transport();
    let (b, _second, n2) = transport();
    let id = live.register(f.import().unwrap(), a, Ok(f.view())).unwrap();
    assert!(live.register(f.import().unwrap(), b, Ok(f.view())).is_err());
    assert_eq!(n2.load(Ordering::SeqCst), 1);
    assert!(live.recheck(Ok(View { now_unix: NOW - 1, ..f.view() })).is_err());
    assert_eq!(n1.load(Ordering::SeqCst), 1);
    assert!(!live.close(id));
    let (c, _third, n3) = transport();
    let next = live.register(f.import().unwrap(), c, Ok(f.view())).unwrap();
    assert_ne!(id, next);
    live.detach(next).unwrap();
    let stale = NOW + EPOCH_SECS * MAX_CRL_AGE_EPOCHS + 1;
    assert!(live.recheck(Ok(View { now_unix: stale, ..f.view() })).is_err());
    assert_eq!(n3.load(Ordering::SeqCst), 1);
    let (d, _fourth, n4) = transport();
    let mut other = Registry::new(1);
    let fourth = other.register(f.import().unwrap(), d, Ok(f.view())).unwrap();
    assert!(!other.close(id));
    other.detach(fourth).unwrap();
    drop(other);
    assert_eq!(n4.load(Ordering::SeqCst), 1);
}

#[test]
fn wide_principals_are_isolated_across_services_and_uid_revocation() {
    let f = Fixture::new();
    let mut ada = f.import().unwrap();
    let id = ada.identity();
    assert_eq!(id.origin, Principal::User(pin().domain, Uid::new(WIDE).unwrap()));
    assert_eq!(id.origin, id.mapped);
    assert_eq!(id.leaf.serial.get(), WIDE);
    assert_eq!(id.authority.unwrap().serial.get(), WIDE + 1);
    assert_eq!(id.required_gid, Gid(IMPORT));
    assert_eq!(id.effective_frame, frame(EFFECTIVE));
    assert_eq!(ada.import_tree(f.view(), "ada", "/mnt/export/usr/ada").unwrap(), "/usr/ada");
    assert!(ada.import_tree(f.view(), "bob", "/mnt/export").is_err());
    assert!(ada.import_tree(f.view(), "ada", "/mnt/export/../bob").is_err());
    assert!(ada.authorize(f.view(), Service::Cpu, "ada").is_err());
    assert!(Service::from_aname("/mnt/export/usr").is_err());
    let mut req = Request { claimed_user: "bob", ..request() };
    assert!(f.view().admit(&req, credential(WIDE), PEER).is_err());
    assert!(f.view().admit(&req, credential(1), PEER).is_err());
    req.service = Service::from_aname("/mnt/cpu").unwrap();
    let mut bob = f.view().admit(&req, credential(1), PEER).unwrap();
    assert!(bob.import_tree(f.view(), "bob", "/mnt/export").is_err());
    ada.detach();
    assert!(ada.import_tree(f.view(), "ada", "/mnt/export").is_err());
    let crl = list(CrlFields { seq: 2, ..FIELDS }, &[WIDE], None);
    f.store.publish_crl(publication(&crl), NOW).unwrap();
    assert!(ada.recheck(f.view()).is_err());
    assert_eq!(ada.state(), State::Closed);
    assert!(f.import().is_err());
    bob.authorize(f.view(), Service::Cpu, "bob").unwrap();
}

#[test]
fn a_serving_uid_is_independently_revocable_even_when_the_user_name_is_unchanged() {
    let f = Fixture::new();
    let mut session = f.import().unwrap();
    let unchanged = f.import().unwrap().identity().user.clone();
    assert_eq!(unchanged, "ada");
    let crl = list(CrlFields { seq: 2, ..FIELDS }, &[WIDE], None);
    f.store.publish_crl(publication(&crl), NOW).unwrap();
    assert!(session.recheck(f.view()).is_err());
    assert!(f.import().is_err());
    // Another named user with its own UID is unaffected.
    let mut bob = f
        .view()
        .admit(
            &Request { service: Service::Cpu, claimed_user: "bob", ..request() },
            credential(1),
            PEER,
        )
        .unwrap();
    bob.authorize(f.view(), Service::Cpu, "bob").unwrap();
}

#[test]
fn memory_cache_rechecks_both_issuers_emergency_floor_and_expiry_while_detached() {
    for (revoked, floor, epoch) in [
        (Some((CA, WIDE)), 1, 7),
        (Some((ROOT, WIDE + 1)), 1, 7),
        (None, 4, 7), // only the parent predates this floor
        (None, 1, 11),
    ] {
        let f = Fixture::new();
        let pins = [pin()];
        let mut cache = Authorized::verify(
            &pins,
            LIMITS,
            f.witness(),
            f.image.pair(),
            publication(&f.crl),
            NOW,
        )
        .unwrap();
        let mut session = f.using(&cache).admit(&request(), credential(WIDE), PEER).unwrap();
        session.detach();
        let wrong_issuer = list(CrlFields { seq: 2, ..FIELDS }, &[], Some((ROOT, WIDE)));
        f.store.publish_crl(publication(&wrong_issuer), NOW).unwrap();
        assert!(f.using(&cache).admit(&request(), credential(WIDE), PEER).is_err());
        cache.refresh_crl(f.witness(), publication(&wrong_issuer), NOW).unwrap();
        session.recheck(f.using(&cache)).unwrap();
        assert_eq!(session.state(), State::Detached);
        let fields = CrlFields { seq: 3, current_epoch: epoch, min_valid_epoch: floor };
        let crl = list(fields, &[], revoked);
        f.store.publish_crl(publication(&crl), NOW).unwrap();
        assert!(cache.refresh_crl(f.witness(), publication(&wrong_issuer), NOW).is_err());
        cache.refresh_crl(f.witness(), publication(&crl), NOW).unwrap();
        assert!(session.recheck(f.using(&cache)).is_err());
        assert_eq!(session.state(), State::Closed);
    }
}

#[test]
fn unwitnessed_mixed_stale_and_rolled_back_views_fail_closed() {
    let f = Fixture::new();
    let pins = [pin()];
    let old = f.witness();
    let cached =
        Authorized::verify(&pins, LIMITS, old, f.image.pair(), publication(&f.crl), NOW).unwrap();
    let mut session = f.import().unwrap();
    let late = NOW + EPOCH_SECS * MAX_CRL_AGE_EPOCHS + 1;
    assert!(
        View { source: &cached, witnessed: old, now_unix: late }
            .admit(&request(), credential(WIDE), PEER)
            .is_err()
    );
    let mut stale = f.import().unwrap();
    assert!(stale.recheck(View { now_unix: late, ..f.view() }).is_err());
    assert!(stale.recheck(f.view()).is_err());
    let changed = Image::sign(&USERS.replace("bob", "ben"), 2, Policy { sequence: 2, ..policy() });
    f.store.publish_pair(changed.pair(), NOW).unwrap();
    assert!(View { witnessed: old, ..f.view() }.admit(&request(), credential(WIDE), PEER).is_err());
    let current = f.witness();
    let mixed = Pair { policy: &changed.policy, ..f.image.pair() };
    let twin = Image::sign(USERS, 2, Policy { sequence: 2, ..policy() });
    for input in [mixed, f.image.pair(), twin.pair()] {
        assert!(
            Authorized::verify(&pins, LIMITS, current, input, publication(&f.crl), NOW).is_err()
        );
    }
    let replay = Publication { published_unix: NOW + 1, crl: &f.crl };
    assert!(Authorized::verify(&pins, LIMITS, current, changed.pair(), replay, NOW).is_err());
    assert!(
        Authorized::verify(
            &[RootPin { key: key(CA), ..pin() }],
            LIMITS,
            current,
            changed.pair(),
            publication(&f.crl),
            NOW
        )
        .is_err()
    );
    session.recheck(f.view()).unwrap(); // an unrelated rename is harmless
    assert!(session.recheck(View { source: &cached, witnessed: old, now_unix: NOW }).is_err());
    assert_eq!(session.state(), State::Closed);
}

#[test]
fn a_new_policy_cannot_silently_rebind_a_session_or_its_import_label() {
    for (users, allow_new) in [
        (USERS.replace("ada", "eve"), false),
        (USERS.replace("import", "old"), false),
        (USERS.replace("import", "old") + "g1:import::\n", false),
        (USERS.replace("import", "old") + "g0:import::\n", true),
        (USERS.replace("import", "old").replace("bob", "import"), false),
    ] {
        let f = Fixture::new();
        let mut old = f.import().unwrap();
        let image = Image::sign(&users, 2, Policy { sequence: 2, ..policy() });
        f.store.publish_pair(image.pair(), NOW).unwrap();
        assert!(old.recheck(f.view()).is_err());
        assert_eq!(f.import().is_ok(), allow_new);
    }
    for change in 0..3 {
        let f = Fixture::new();
        let mut old = f.import().unwrap();
        old.detach();
        let mut next = Policy { sequence: 2, ..policy() };
        match change {
            0 => next.mappings[0].projected = set(&[CPU]),
            1 => next.min_valid_epoch = 4,
            _ => next.providers[0].ceiling = set(&[IMPORT]),
        }
        f.store.publish_pair(Image::sign(USERS, 1, next).pair(), NOW).unwrap();
        assert!(old.recheck(f.view()).is_err());
        assert_eq!(f.import().is_ok(), change == 2);
    }
}

fn responder(
    _: &mut CoreCtx<'_, TestEnv>,
    _: &str,
    role: SegmentRole,
    params: &str,
) -> Result<Protocol, String> {
    assert!(matches!(role, SegmentRole::Server));
    let fault = params.strip_prefix("profile=").ok_or("profile required")?.to_owned();
    Ok(Protocol::Server(Box::new(move |msg1| {
        let credential = credential(WIDE);
        let wire = credential.to_bytes().unwrap();
        assert_eq!(msg1, [vec![7; 144], wire.clone()].concat());
        let leaf = credential.leaf().fields;
        let secret = if fault == "zero_secret" { [0; 32] } else { [3; 32] };
        let token = if fault == "zero_token" { [0; 32] } else { [4; 32] };
        let mut done = [secret.to_vec(), token.to_vec(), leaf.node_id().0.to_vec()].concat();
        if fault == "zero_peer_node" {
            done[64..80].fill(0);
        }
        let groups = frame(if fault == "subset" { &[IMPORT] } else { EFFECTIVE });
        let mut grant = vec![0; 144];
        grant[..8].copy_from_slice(b"R9GRANT\0");
        grant[8..12].copy_from_slice(&(144 + groups.len() as u32).to_le_bytes());
        grant[12] = 3;
        grant[14..16].copy_from_slice(&7u16.to_le_bytes());
        grant[16..32].copy_from_slice(&pin().domain.0);
        grant[32..48].copy_from_slice(leaf.reference.issuer_id.as_bytes());
        grant[48..56].copy_from_slice(&WIDE.to_le_bytes());
        grant[56..64].copy_from_slice(&WIDE.to_le_bytes());
        grant[64..80].copy_from_slice(&pin().domain.0);
        if fault == "domain" {
            grant[64] ^= 1;
        }
        let mut hash = Blake3::new();
        hash.update(b"r9 mesh groups\0");
        hash.update(&grant[64..80]);
        hash.update(&groups);
        grant[80..112].copy_from_slice(&hash.finalize());
        grant[112..144].copy_from_slice(&token);
        grant.extend_from_slice(&groups);
        done.extend_from_slice(&grant);
        done.extend_from_slice(&wire);
        if let Ok(offset) = fault.parse::<usize>() {
            done[offset] ^= 1;
        }
        let prefix = if fault == "length" { 65 } else { 64 };
        Ok(([vec![8; prefix], grant].concat(), done))
    })))
}

fn msg1() -> Body {
    let wire = credential(WIDE).to_bytes().unwrap();
    Body::new(Kind::Msg1, [vec![7; 144], wire].concat()).unwrap()
}

fn answer(f: &Fixture, first: &Body, params: &str) -> Result<(Body, Accepted), String> {
    let mut core = Core::new(1, &[]);
    let mut ctx = ctx!(core);
    let rpc = local_segments(&mut ctx, "server".into(), responder);
    respond(first, rpc, params, &request(), || Ok(f.view()))
}

#[test]
fn segmented_factotum_and_auth_fid_release_only_the_checked_grant() {
    let f = Fixture::new();
    for fault in ["correct", "subset"] {
        let params = format!("profile={fault}");
        let (a, b) = UnixStream::pair().unwrap();
        let timeout = Duration::from_secs(5);
        let deadline = Instant::now() + timeout;
        let cancelled = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let client = scope.spawn(|| {
                let mut hash = Blake3::new();
                let reply =
                    Exchange::new(a, deadline, &cancelled).auth_client(9, 128, &mut hash, &msg1());
                (reply, hash.finalize())
            });
            let mut hash = Blake3::new();
            let server =
                Exchange::new(b, deadline, &cancelled)
                    .auth_server(9, 128, &mut hash, |first| answer(&f, first, &params));
            let (reply, transcript) = client.join().unwrap();
            if fault == "subset" {
                assert!(server.is_err() && reply.is_err());
                return;
            }
            let mut accepted = server.unwrap();
            assert_eq!(hash.finalize(), transcript);
            assert_eq!(&reply.unwrap()[64 + 144..], frame(EFFECTIVE));
            assert_eq!(*accepted.session_secret, [3; 32]);
            assert_eq!(*accepted.cap_token, [4; 32]);
            assert_eq!(accepted.session.import_tree(f.view(), "ada", "/mnt/export").unwrap(), "/");
        });
    }
}

#[test]
fn noise_grant_and_cpu_admission_use_the_same_witnessed_snapshot() {
    use super::{CLIENT, PSK, SERVER};
    use crypto::noise_ik::{self as noise, Dh25519, X25519};
    use factotum::proto::noise_ik as agent;
    use factotum::rpc::local_noise;
    use std::sync::{Arc, Mutex, Weak};

    struct Profile {
        fixture: Arc<Fixture>,
        pin: RootPin,
        crl: CrlState,
        server: Vec<u8>,
    }
    impl agent::Profile for Profile {
        fn now_unix(&self) -> u64 {
            NOW
        }
        fn local_node_id(&self) -> Result<[u8; 16], String> {
            let credential = ParsedCredential::from_bytes(&self.server)
                .map_err(|_| "bad credential".to_string())?;
            Ok(credential.leaf().fields.node_id().0)
        }
        fn client(&self) -> Option<noise::Client<'_>> {
            None
        }
        fn server(&self) -> Option<noise::Server<'_>> {
            Some(noise::Server {
                local: noise::Local {
                    secret: &SERVER,
                    psk: &PSK,
                    credential: &self.server,
                    trust: noise::Trust { pin: &self.pin, crl: &self.crl, epoch_floor: 1 },
                },
                foreign: None,
                policy: noise::Policy { domain: self.pin.domain, sequence: 1, provider_slot: 0 },
            })
        }
        fn authorize<'a>(
            &self,
            proof: noise::Request<'a>,
        ) -> Result<noise::Decision<'a>, noise::Error> {
            self.fixture.view().authorize_noise(&request(), proof)
        }
    }
    struct Env(Arc<Mutex<Profile>>, TestEnv);
    impl factotum::env::Env for Env {
        fn fill_random(&mut self, bytes: &mut [u8]) {
            self.1.fill_random(bytes);
        }
        fn register_caphash(&mut self, _: &[u8; 20]) -> bool {
            unreachable!()
        }
        fn get_as_tickets(
            &mut self,
            _: &str,
            _: &[u8; factotum::wire::TICKREQLEN],
        ) -> Result<[u8; 2 * factotum::wire::TICKETLEN], String> {
            unreachable!()
        }
    }
    impl agent::Provider for Env {
        type Profile = Profile;
        fn select(
            &self,
            user: &str,
            role: SegmentRole,
            name: &str,
        ) -> Option<Weak<Mutex<Profile>>> {
            (user == "glenda" && matches!(role, SegmentRole::Server) && name == "import")
                .then(|| Arc::downgrade(&self.0))
        }
        fn random(&mut self, bytes: &mut [u8]) -> Result<(), String> {
            factotum::env::Env::fill_random(self, bytes);
            Ok(())
        }
    }
    let fixture = Arc::new(Fixture::new());
    let pin = pin();
    let restore = || CrlState::restore(VerifiedCrl::verify(&fixture.crl, &pin, NOW).unwrap());
    let client_crl = restore();
    let server_crl = restore();
    let public = X25519.pubkey_from_secret(&SERVER);
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: pin.domain,
            issuer_id: pin.key.issuer_id,
            serial: Serial::new(42).unwrap(),
        },
        issuer_kid: pin.key.kid,
        valid_from: 1,
        expires: 10,
        static_x25519_pub: public,
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[ROOT; 32]),
        subject: Subject::Node,
    };
    let node = BundledCertificate::sign(fields, &set(&[]), &[ROOT; 32]).unwrap();
    let server = ParsedCredential::new(node, None).unwrap().to_bytes().unwrap();
    let state =
        Arc::new(Mutex::new(Profile { fixture: fixture.clone(), pin, crl: server_crl, server }));
    let user = credential_for(WIDE, X25519.pubkey_from_secret(&CLIENT)).to_bytes().unwrap();
    let client = noise::Client {
        local: noise::Local {
            secret: &CLIENT,
            psk: &PSK,
            credential: &user,
            trust: noise::Trust { pin: &pin, crl: &client_crl, epoch_floor: 1 },
        },
        server_pin: public,
        policy_domain: pin.domain,
    };
    let mut env = Env(state.clone(), TestEnv(42));
    let mut core = Core::new(3, &[]);
    let mut vault = None;
    let mut ctx = CoreCtx {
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
    };
    let first =
        |x| client.start(NOW, noise::Secret::new([x; 32]), noise::Salt::new([x; 8])).unwrap();
    let (pending, msg) = first(11);
    let msg = Body::new(Kind::Msg1, msg).unwrap();
    let rpc = local_noise(&mut ctx, "glenda".into());
    let (reply, accepted) =
        respond(&msg, rpc, "profile=import", &request(), || Ok(fixture.view())).unwrap();
    let outcome = pending.finish(&client, NOW, &reply).unwrap();
    assert_eq!(*outcome.session_secret, *accepted.session_secret);
    assert_eq!(outcome.token(), &*accepted.cap_token);
    assert_eq!(accepted.session.identity().effective_frame, frame(EFFECTIVE));
    let (hangup, mut peer, calls) = transport();
    let mut registry = Registry::new(1);
    let login = registry.register(accepted.session, hangup, Ok(fixture.view())).unwrap();
    let changed = list(CrlFields { seq: 2, ..FIELDS }, &[], Some((CA, WIDE)));
    {
        let live = state.lock().unwrap();
        live.fixture.store.publish_crl(publication(&changed), NOW).unwrap();
        assert_eq!(registry.recheck(Ok(live.fixture.view())).unwrap(), 1);
        assert_eq!(std::io::Read::read(&mut peer, &mut [0]).unwrap(), 0);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!registry.close(login));
    }
    // The server profile still holds the old CRL, but the grant callback sees the new one.
    let (_, msg) = first(12);
    let rpc = local_noise(&mut ctx, "glenda".into());
    assert!(rpc.server("profile=import", &Body::new(Kind::Msg1, msg).unwrap()).is_err());
}

#[test]
fn mismatched_peer_epoch_principal_commitment_or_grant_never_admits() {
    let f = Fixture::new();
    let first = msg1();
    assert!(answer(&f, &first, "domain").is_err());
    assert!(answer(&f, &first, "length").is_err());
    for offset in [32, 64, 80 + 12, 80 + 14, 80 + 16, 80 + 32, 80 + 52, 80 + 60, 80 + 80, 80 + 144]
    {
        assert!(answer(&f, &first, &offset.to_string()).is_err(), "offset {offset}");
    }
    assert!(f.view().admit(&request(), credential(WIDE), [17; 32]).is_err());
    for req in [
        Request { server_epoch: 6, ..request() },
        Request { min_valid_epoch: 4, ..request() },
        Request { domain: Domain::from_name("other.test"), ..request() },
    ] {
        assert!(f.view().admit(&req, credential(WIDE), PEER).is_err());
    }
}

fn rexec_request() -> Request<'static> {
    Request {
        domain: pin().domain,
        min_valid_epoch: 1,
        server_epoch: 7,
        service: Service::Rexec,
        claimed_user: "ada",
    }
}

#[test]
fn rexec_aname_is_exact_and_requires_cpu_access_not_import() {
    assert_eq!(Service::from_aname("rexec").unwrap(), Service::Rexec);
    for bad in ["/mnt/rexec", "rexec/", "REXEC", "cpu", "/mnt/cpu", "/mnt/export"] {
        assert_ne!(Service::from_aname(bad).ok(), Some(Service::Rexec), "{bad}");
    }
    let f = Fixture::new();
    let mut session = f.view().admit(&rexec_request(), credential(WIDE), PEER).unwrap();
    let id = session.identity();
    assert_eq!(id.service, Service::Rexec);
    assert_eq!(id.required_gid, Gid(CPU));
    assert_eq!(id.user, "ada");
    assert_eq!(id.origin, Principal::User(pin().domain, Uid::new(WIDE).unwrap()));
    assert_eq!(id.mapped, id.origin);
    assert_eq!(id.leaf.serial.get(), WIDE);
    assert_eq!(id.authority.unwrap().serial.get(), WIDE + 1);
    assert_eq!(id.effective_frame, frame(EFFECTIVE));
    assert!(session.authorize(f.view(), Service::Rexec, "ada").is_ok());
    assert!(session.authorize(f.view(), Service::Cpu, "ada").is_err());
    assert!(session.authorize(f.view(), Service::Rexec, "bob").is_err());
    assert!(f.view().admit(&rexec_request(), credential(1), PEER).is_err());

    // Effective groups contain import but not cpu_access: rexec is denied.
    let mut import_only = policy();
    import_only.mappings[0].projected = set(&[0, 63, IMPORT, u64::MAX]);
    let import_only = Fixture::with_image(USERS, import_only);
    assert!(import_only.view().admit(&rexec_request(), credential(WIDE), PEER).is_err());
    assert!(
        import_only
            .view()
            .admit(
                &Request { service: Service::Import, claimed_user: "ada", ..request() },
                credential(WIDE),
                PEER,
            )
            .is_ok()
    );

    // The cpu_access label is missing from the verified directory entirely.
    let missing = Fixture::with_image(&USERS.replace("g64:cpu_access::\n", ""), policy());
    assert!(missing.view().admit(&rexec_request(), credential(WIDE), PEER).is_err());
    assert!(
        missing
            .view()
            .admit(
                &Request { service: Service::Import, claimed_user: "ada", ..request() },
                credential(WIDE),
                PEER,
            )
            .is_ok()
    );
}

#[test]
fn respond_rejects_zero_session_secret_token_and_peer_material() {
    let f = Fixture::new();
    for fault in ["zero_secret", "zero_token"] {
        let err = answer(&f, &msg1(), &format!("profile={fault}")).err().unwrap();
        assert_eq!(err, "invalid Factotum session material", "{fault}");
    }
    assert!(answer(&f, &msg1(), "profile=zero_peer_node").is_err());

    let peer_node = crypto::noise_ik::node_id_from_pubkey(&PEER);
    let check = crate::admission::validate_session_material;
    assert_eq!(
        check(&[0; 32], &[4; 32], &PEER, &peer_node).unwrap_err(),
        "invalid Factotum session material"
    );
    assert!(check(&[3; 32], &[0; 32], &PEER, &peer_node).is_err());
    assert!(check(&[3; 32], &[4; 32], &[0; 32], &peer_node).is_err());
    assert!(check(&[3; 32], &[4; 32], &PEER, &[0; 16]).is_err());
    assert!(check(&[3; 32], &[4; 32], &PEER, &[9; 16]).is_err());
    assert!(check(&[3; 32], &[4; 32], &PEER, &peer_node).is_ok());
}

#[test]
fn rexec_handshake_requires_the_exact_factotum_effective_frame() {
    let f = Fixture::new();
    for (fault, accepted) in [("correct", true), ("subset", false)] {
        let mut core = Core::new(1, &[]);
        let mut ctx = ctx!(core);
        let rpc = local_segments(&mut ctx, "server".into(), responder);
        let result =
            respond(&msg1(), rpc, &format!("profile={fault}"), &rexec_request(), || Ok(f.view()));
        if accepted {
            let (_, accepted) = result.unwrap();
            assert_eq!(accepted.session.identity().effective_frame, frame(EFFECTIVE));
            assert_eq!(accepted.session.identity().service, Service::Rexec);
        } else {
            assert!(result.is_err());
        }
    }
}
