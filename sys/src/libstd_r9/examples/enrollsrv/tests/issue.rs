use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::{
    AuthorityKey, CertificateRef, CredentialError, CrlFields, Domain, Gid, IssuerId, KeyId,
    ParsedCredential, Principal, RootPin, Subject, Uid,
};
use crypto::mac::{blake3_hash, blake3_keyed};
use domctl::issue::{
    Checkpoint, Error as IssueError, IdSet64, Order, SpentTickets, Target, Ticket, Witness, Writer,
    r9_issuer::{self, Binding, Issuer},
};
use enrollsrv::issue::{Claims, Error, Outcome, confirmation};
use r9_enroll::Snapshot;
use r9term_proto::enrollment::{EnrollmentQr, ParsedBundle, build_claim_request};

const DOMAIN: &str = "synthetic.test";
const ROOT: [u8; 32] = [10; 32];
const SUB: [u8; 32] = [20; 32];
const NOTIFY: [u8; 32] = [30; 32];
const UID: u64 = 9_007_199_254_740_993;
const HIGH: u64 = 4_294_967_297;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

fn authority(id: u8, kid: u16, seed: &[u8; 32]) -> AuthorityKey {
    AuthorityKey {
        issuer_id: IssuerId::new([id; 16]).unwrap(),
        kid: KeyId::new(kid).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
    }
}

fn pin() -> RootPin {
    RootPin { domain: Domain::from_name(DOMAIN), key: authority(1, 77, &ROOT) }
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn snapshot(seq: u64, revoked: Option<CertificateRef>, uids: &[u64], published: u64) -> Snapshot {
    signed_list(pin(), seq, revoked, uids, published)
}

fn signed_list(
    pin: RootPin,
    seq: u64,
    revoked: Option<CertificateRef>,
    uids: &[u64],
    published: u64,
) -> Snapshot {
    let fields = CrlFields { seq, min_valid_epoch: 2, current_epoch: 8 };
    let entries = revoked.map(|r| (r.issuer_id, set(&[r.serial.get()])));
    let refs: Vec<_> = entries.iter().map(|(id, ids)| (*id, ids)).collect();
    let bytes = fields.sign(&pin, &set(uids), &refs, &ROOT).unwrap();
    pinned_list(pin, &bytes, published)
}

fn pinned_list(pin: RootPin, bytes: &[u8], published: u64) -> Snapshot {
    let record = format!(
        "{DOMAIN} {} {} {} 9 {published} {}",
        pin.key.issuer_id,
        pin.key.kid,
        domctl::hex_encode(&pin.key.ed25519_pub),
        domctl::hex_encode(&blake3_hash(bytes))
    );
    Snapshot::read(record.as_bytes(), bytes).unwrap()
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("is4-issue-{name}-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

struct Registry {
    checkpoint: Checkpoint,
    reject: bool,
}

fn binding(key: AuthorityKey) -> Binding {
    Binding { kid: key.kid.get(), public_key: key.ed25519_pub }
}

impl Registry {
    fn register(path: &Path, key: AuthorityKey, last: u64) -> Self {
        let id =
            r9_issuer::IssuerId { domain: pin().domain.0, issuer_id: *key.issuer_id.as_bytes() };
        let ledger = Issuer::register(path, id, binding(key)).unwrap();
        if last != 0 {
            ledger.reserve(binding(key), last).unwrap();
        }
        Self { checkpoint: ledger.checkpoint().unwrap(), reject: false }
    }
}

impl Witness for Registry {
    fn current(&mut self, issuer: r9_issuer::IssuerId) -> Option<Checkpoint> {
        (self.checkpoint.issuer == issuer).then_some(self.checkpoint)
    }

    fn compare_and_set(&mut self, previous: Checkpoint, next: Checkpoint) -> bool {
        assert_eq!(previous, self.checkpoint);
        assert_eq!(previous.active, next.active);
        assert_eq!(previous.issuer, next.issuer);
        assert!(next.last_reserved > previous.last_reserved);
        if self.reject {
            return false;
        }
        self.checkpoint = next;
        true
    }
}

#[derive(Default)]
struct Spent(BTreeSet<(Domain, [u8; 16])>);

impl SpentTickets for Spent {
    fn consume(&mut self, domain: Domain, id: [u8; 16]) -> bool {
        self.0.insert((domain, id))
    }
}

fn key(n: u8) -> [u8; 32] {
    domctl::gen_node(&[n; 32]).0
}

fn beacon_pub(subject: Subject) -> [u8; 32] {
    match subject {
        Subject::Authority(_) => [0; 32],
        Subject::Node | Subject::User(_) => DalekEd25519.pubkey_from_seed(&[0x77; 32]),
    }
}

fn device(groups: &IdSet64, subject: Subject, n: u8) -> Order<'_> {
    Order {
        signer: pin().key,
        subject,
        beacon_signing_pub: beacon_pub(subject),
        groups,
        valid_from: 8,
        expires: 12,
        target: Target::Device(key(n)),
    }
}

fn approve(order: Order<'_>) -> [u8; 64] {
    order.approve(&pin(), &ROOT).unwrap()
}

fn gateway(writer: &mut Writer<'_>, state: &Snapshot) -> ParsedCredential {
    let groups = set(&[]);
    let order = device(&groups, Subject::Node, 41);
    writer.issue(state, order, &approve(order), None).unwrap()
}

fn online(token: u8, gateway: u8) -> EnrollmentQr {
    EnrollmentQr::online(pin(), DOMAIN, "tcp!edge!1", key(gateway), [token; 32], "tcp!claim!2")
        .unwrap()
}

fn order<'a>(qr: &'a EnrollmentQr, groups: &'a IdSet64, signer: AuthorityKey) -> Order<'a> {
    Order {
        signer,
        subject: Subject::User(Uid::new(UID).unwrap()),
        beacon_signing_pub: beacon_pub(Subject::User(Uid::new(UID).unwrap())),
        groups,
        valid_from: 8,
        expires: 12,
        target: Target::Ticket(Ticket { qr, expires_unix: now() + 600, pop_ttl_secs: 300 }),
    }
}

#[test]
fn checkpoint_refusal_fences_writer_and_burns_the_number_before_restart() {
    let Scratch(ref path) = Scratch::new("checkpoint");
    let state = snapshot(1, None, &[], now());
    let groups = set(&[0, 63, 64, HIGH]);
    let order = device(&groups, Subject::User(Uid::new(UID).unwrap()), 51);
    let signature = approve(order);
    let mut registry = Registry::register(path, pin().key, u64::MAX - 2);
    registry.reject = true;
    {
        let mut writer =
            Writer::open(path, pin().domain, pin().key, &ROOT, None, &mut registry).unwrap();
        for _ in 0..2 {
            assert!(matches!(
                writer.issue(&state, order, &signature, None),
                Err(IssueError::Witness)
            ));
        }
    }
    assert_eq!(registry.checkpoint.last_reserved, u64::MAX - 2);
    assert_eq!(
        Issuer::inspect(path, registry.checkpoint.issuer).unwrap().checkpoint().last_reserved,
        u64::MAX - 1
    );
    registry.reject = false;
    {
        let mut writer =
            Writer::open(path, pin().domain, pin().key, &ROOT, None, &mut registry).unwrap();
        let leaf = writer.issue(&state, order, &signature, None).unwrap();
        assert_eq!(leaf.leaf().fields.reference.serial.get(), u64::MAX);
        assert!(matches!(
            writer.issue(&state, order, &signature, None),
            Err(IssueError::Ledger(r9_issuer::Error::SerialExhausted))
        ));
    }
    assert_eq!(registry.checkpoint.last_reserved, u64::MAX);
}

#[test]
fn approval_role_group_and_claim_binding_precede_reservation() {
    let Scratch(ref path) = Scratch::new("approval");
    let state = snapshot(1, None, &[], now());
    let mut registry = Registry::register(path, pin().key, 0);
    let mut spent = Spent::default();
    let groups = set(&[HIGH]);
    let qr = online(61, 41);
    let approved = order(&qr, &groups, pin().key);
    let signature = approve(approved);
    let request = build_claim_request(&[61; 32], &key(51));
    {
        let mut writer =
            Writer::open(path, pin().domain, pin().key, &ROOT, None, &mut registry).unwrap();
        let mut service = Claims::new(&state, gateway(&mut writer, &state), NOTIFY, 2).unwrap();
        for index in [0, 16, 79] {
            let mut bad = request;
            bad[index] ^= 1;
            assert!(matches!(
                service.claim(&state, &mut writer, approved, &signature, &bad, &mut spent),
                Err(Error::Issuance(IssueError::BadClaim))
            ));
        }
        let alias = set(&[1]);
        let Target::Ticket(ticket) = approved.target else { unreachable!() };
        for bad in [
            Order { groups: &alias, ..approved },
            Order { subject: Subject::User(Uid::new(1).unwrap()), ..approved },
            Order { subject: Subject::Node, ..approved },
            Order { target: Target::Ticket(Ticket { pop_ttl_secs: 301, ..ticket }), ..approved },
        ] {
            assert!(
                service.claim(&state, &mut writer, bad, &signature, &request, &mut spent).is_err()
            );
        }
        let expired =
            Order { target: Target::Ticket(Ticket { expires_unix: now(), ..ticket }), ..approved };
        assert!(
            service
                .claim(&state, &mut writer, expired, &approve(expired), &request, &mut spent)
                .is_err()
        );
        let other = online(61, 42);
        let wrong_gateway = order(&other, &groups, pin().key);
        assert!(
            service
                .claim(
                    &state,
                    &mut writer,
                    wrong_gateway,
                    &approve(wrong_gateway),
                    &request,
                    &mut spent
                )
                .is_err()
        );
        for bad in [snapshot(2, None, &[UID], now()), snapshot(2, None, &[], 1)] {
            assert!(
                service
                    .claim(&bad, &mut writer, approved, &signature, &request, &mut spent)
                    .is_err()
            );
        }
        assert!(spent.0.is_empty());
        let raw =
            service.claim(&state, &mut writer, approved, &signature, &request, &mut spent).unwrap();
        let user = ParsedCredential::from_bytes(
            ParsedBundle::from_bytes(&raw)
                .unwrap()
                .verify_online(&qr, &state.trust(&key(51)).unwrap())
                .unwrap()
                .credential_bytes()
                .0,
        )
        .unwrap();
        assert!(matches!(Claims::new(&state, user, NOTIFY, 2), Err(Error::Gateway)));
        assert!(
            service.claim(&state, &mut writer, approved, &signature, &request, &mut spent).is_err()
        );
    }
    assert_eq!(registry.checkpoint.last_reserved, 2);
}

fn delegate(
    writer: &mut Writer<'_>,
    state: &Snapshot,
    signer: AuthorityKey,
    groups: &IdSet64,
) -> Vec<u8> {
    let parent = device(groups, Subject::Authority(signer), 43);
    writer.delegate(state, parent, &approve(parent)).unwrap().to_bytes().unwrap()
}

fn proof(raw: &[u8], qr: &EnrollmentQr, state: &Snapshot) -> (CertificateRef, [u8; 100]) {
    let bundle = ParsedBundle::from_bytes(raw).unwrap();
    let verified = bundle.verify_online(qr, &state.trust(&key(51)).unwrap()).unwrap();
    let user = verified.user();
    assert_eq!(verified.verified_at_epoch(), 9);
    assert_eq!(verified.pop_ttl_secs(), 300);
    assert_eq!(user.principal(), Principal::User(pin().domain, Uid::new(UID).unwrap()));
    for gid in [0, 63, 64, HIGH, u64::MAX] {
        assert!(user.grants_group(pin().domain, Gid(gid)));
    }
    assert!(!user.grants_group(pin().domain, Gid(1)));
    assert!(confirmation(verified.gateway(), 9, &NOTIFY).is_err());
    let record = confirmation(user, 9, &NOTIFY).unwrap();
    assert_eq!(&record[..8], b"R9POP\0\0\0");
    assert_eq!(&record[48..56], &UID.to_le_bytes());
    (user.leaf().fields.reference, record)
}

#[test]
fn equal_serials_confirmation_expiry_and_issuer_scoped_rechecks() {
    let Scratch(ref path) = Scratch::new("claims");
    let state = snapshot(1, None, &[], now());
    let signer = authority(2, 77, &SUB);
    let mut roots = Registry::register(path, pin().key, HIGH - 3);
    let mut delegates = Registry::register(path, signer, HIGH - 1);
    let mut root = Writer::open(path, pin().domain, pin().key, &ROOT, None, &mut roots).unwrap();
    let groups = set(&[0, 63, 64, HIGH, u64::MAX]);
    let parent = delegate(&mut root, &state, signer, &groups);
    let mut sub =
        Writer::open(path, pin().domain, signer, &SUB, Some(&parent), &mut delegates).unwrap();
    let gateway = gateway(&mut root, &state);
    let gateway_ref = gateway.leaf().fields.reference;
    let mut service = Claims::new(&state, gateway, NOTIFY, 4).unwrap();
    let mut spent = Spent::default();
    let mut claim = |token, signer, writer: &mut Writer<'_>| {
        let qr = online(token, 41);
        let request = build_claim_request(&[token; 32], &key(51));
        let order = order(&qr, &groups, signer);
        let raw =
            service.claim(&state, writer, order, &approve(order), &request, &mut spent).unwrap();
        proof(&raw, &qr, &state)
    };
    let (a, proof_a) = claim(61, pin().key, &mut root);
    let (b, proof_b) = claim(62, signer, &mut sub);
    let (c, proof_c) = claim(63, signer, &mut sub);
    assert_eq!(a.serial.get(), HIGH);
    assert_eq!(a.serial, b.serial);
    assert_ne!(a.issuer_id, b.issuer_id);
    assert!(service.active(&state, a).is_err());
    for index in [8, 24, 40, 52, 56, 58, 64, 99] {
        let mut bad = proof_a;
        bad[index] ^= 4;
        if index < 80 {
            let message = [b"r9 pop confirm\0".as_slice(), &bad[..80]].concat();
            bad[80..].copy_from_slice(&blake3_keyed(&NOTIFY, &message)[..20]);
        }
        assert!(service.confirm(&state, &bad).is_err());
    }
    assert!(service.confirm(&state, &proof_a[..99]).is_err());
    assert!(service.confirm(&state, &[0; 56]).is_err());
    assert_eq!(service.confirm(&state, &proof_a).unwrap(), Outcome::Activated(a));
    assert_eq!(service.confirm(&state, &proof_a).unwrap(), Outcome::AlreadyActive(a));
    assert!(service.active(&state, b).is_err());
    let revoked = snapshot(2, Some(a), &[1], now());
    assert!(service.active(&revoked, a).is_err());
    assert!(service.confirm(&revoked, &proof_a).is_err());
    assert_eq!(service.confirm(&revoked, &proof_b).unwrap(), Outcome::Activated(b));
    let parent_ref = service.active(&revoked, b).unwrap().authority().unwrap().fields.reference;
    for bad in [
        snapshot(3, Some(parent_ref), &[], now()),
        snapshot(3, Some(gateway_ref), &[], now()),
        snapshot(3, None, &[UID], now()),
        snapshot(3, None, &[], 1),
    ] {
        assert!(service.active(&bad, b).is_err());
        assert!(service.confirm(&bad, &proof_c).is_err());
    }
    assert_eq!(service.expired(now() + 600), [c]);
    assert!(matches!(service.confirm(&state, &proof_c), Err(Error::Expired)));
    let other = RootPin { key: authority(3, 77, &ROOT), ..pin() };
    assert!(matches!(
        service.reconcile(&signed_list(other, 3, Some(c), &[], now())),
        Err(Error::Snapshot)
    ));
    assert!(service.reconcile(&snapshot(3, Some(c), &[], 1)).is_err());
    service.reconcile(&revoked).unwrap();
    assert_eq!(service.expired(now() + 600), [c]);
    service.reconcile(&snapshot(3, Some(c), &[], now())).unwrap();
    assert!(service.expired(now() + 600).is_empty());
    assert!(matches!(service.confirm(&state, &proof_c), Err(Error::Unknown)));
}

#[test]
fn delegate_ceiling_and_renewal_across_rotation_and_restart() {
    let Scratch(ref path) = Scratch::new("rotation");
    let state = snapshot(1, None, &[], now());
    let signer = authority(2, 17, &SUB);
    let mut roots = Registry::register(path, pin().key, 0);
    let mut delegates = Registry::register(path, signer, HIGH - 1);
    let mut root = Writer::open(path, pin().domain, pin().key, &ROOT, None, &mut roots).unwrap();
    let groups = set(&[HIGH]);
    let parent = delegate(&mut root, &state, signer, &groups);
    let order = Order { signer, ..device(&groups, Subject::User(Uid::new(UID).unwrap()), 51) };
    let mut damaged = parent.clone();
    damaged[192] ^= 1;
    {
        let mut sub =
            Writer::open(path, pin().domain, signer, &SUB, Some(&damaged), &mut delegates).unwrap();
        assert!(matches!(sub.issue(&state, order, &approve(order), None), Err(IssueError::BadKey)));
    }
    let old = {
        let mut sub =
            Writer::open(path, pin().domain, signer, &SUB, Some(&parent), &mut delegates).unwrap();
        let alias = set(&[1]);
        let escalated = Order { groups: &alias, ..order };
        assert!(matches!(
            sub.issue(&state, escalated, &approve(escalated), None),
            Err(IssueError::Credential(CredentialError::GroupEscalation))
        ));
        sub.issue(&state, order, &approve(order), None).unwrap()
    };
    let old_ref = old.leaf().fields.reference;
    assert_eq!(old_ref.serial.get(), HIGH);
    let revoked = snapshot(2, Some(old_ref), &[], now());
    let next = authority(2, 5, &[21; 32]);
    {
        let ledger = Issuer::open(path, delegates.checkpoint).unwrap();
        delegates.checkpoint = ledger.rotate(binding(signer), binding(next)).unwrap();
    }
    assert!(Writer::open(path, pin().domain, signer, &SUB, Some(&parent), &mut delegates).is_err());
    let renewed = delegate(&mut root, &revoked, next, &groups);
    let mut sub =
        Writer::open(path, pin().domain, next, &[21; 32], Some(&renewed), &mut delegates).unwrap();
    let order = Order { signer: next, ..order };
    let new = sub.issue(&revoked, order, &approve(order), None).unwrap();
    assert_eq!(new.leaf().fields.reference.issuer_id, old_ref.issuer_id);
    assert_eq!(new.leaf().fields.reference.serial.get(), HIGH + 1);
    assert_eq!(new.leaf().fields.issuer_kid, next.kid);
    assert_eq!(new.authority().unwrap().fields.reference.serial.get(), 2);
    let public = key(51);
    let trust = revoked.trust(&public).unwrap();
    let list = trust.crl.fresh(trust.now_unix).unwrap();
    assert!(
        matches!(old.verify(trust.pin, &public, 9, &list), Err(CredentialError::RevokedCertificate(r)) if r == old_ref)
    );
    assert!(
        new.verify(trust.pin, &public, 9, &list).unwrap().grants_group(pin().domain, Gid(HIGH))
    );
}

#[test]
fn rejects_interim_pop_and_approval_labels() {
    let Scratch(ref path) = Scratch::new("interim-labels");
    let state = snapshot(1, None, &[], now());
    let mut registry = Registry::register(path, pin().key, 0);
    let mut spent = Spent::default();
    let groups = set(&[HIGH]);
    let qr = online(71, 41);
    let approved = order(&qr, &groups, pin().key);
    let request = build_claim_request(&[71; 32], &key(51));
    let old_signature = DalekEd25519.sign(
        &ROOT,
        b"r9 host issuance approval v2\0",
        &approved.digest(&pin()).unwrap(),
    );
    let mut writer =
        Writer::open(path, pin().domain, pin().key, &ROOT, None, &mut registry).unwrap();
    let gateway = gateway(&mut writer, &state);
    let mut service = Claims::new(&state, gateway, NOTIFY, 2).unwrap();
    assert!(matches!(
        service.claim(&state, &mut writer, approved, &old_signature, &request, &mut spent),
        Err(Error::Issuance(IssueError::Unapproved))
    ));

    let good = approve(approved);
    let raw =
        service.claim(&state, &mut writer, approved, &good, &request, &mut spent).unwrap();
    let bundle = ParsedBundle::from_bytes(&raw).unwrap();
    let device_key = key(51);
    let trust = state.trust(&device_key).unwrap();
    let verified = bundle.verify_online(&qr, &trust).unwrap();
    let proof = confirmation(verified.user(), 9, &NOTIFY).unwrap();
    assert_eq!(&proof[..8], b"R9POP\0\0\0");
    let recompute = |record: &mut [u8; 100], label: &[u8]| {
        let mut message = label.to_vec();
        message.extend_from_slice(&record[..80]);
        let mac = blake3_keyed(&NOTIFY, &message);
        record[80..].copy_from_slice(&mac[..20]);
    };
    let mut old_magic_and_label = proof;
    old_magic_and_label[..8].copy_from_slice(b"R9POP002");
    recompute(&mut old_magic_and_label, b"r9 pop confirm v2\0");
    assert!(matches!(service.confirm(&state, &old_magic_and_label), Err(Error::Confirmation)));
    let mut old_label = proof;
    recompute(&mut old_label, b"r9 pop confirm v2\0");
    assert!(matches!(service.confirm(&state, &old_label), Err(Error::Confirmation)));
    let mut old_no_nul = proof;
    recompute(&mut old_no_nul, b"r9 pop confirm");
    assert!(matches!(service.confirm(&state, &old_no_nul), Err(Error::Confirmation)));
    let mut old_magic = proof;
    old_magic[..8].copy_from_slice(b"R9POP002");
    recompute(&mut old_magic, b"r9 pop confirm\0");
    assert!(matches!(service.confirm(&state, &old_magic), Err(Error::Confirmation)));
    assert_eq!(
        service.confirm(&state, &proof).unwrap(),
        Outcome::Activated(verified.user().leaf().fields.reference)
    );
}

#[test]
fn rejects_r9eb1_r9pp_and_old_pop() {
    assert!(EnrollmentQr::from_uri("r9enroll://v1/AAAA").is_err());
    assert!(EnrollmentQr::from_uri("r9enroll://v2/AAAA").is_err());
    let mut old_qr = vec![0u8; 96];
    old_qr[..5].copy_from_slice(b"R9QR1");
    assert!(EnrollmentQr::from_bytes(&old_qr).is_err());
    let mut old_qr2 = vec![0u8; 96];
    old_qr2[..5].copy_from_slice(b"R9QR2");
    assert!(EnrollmentQr::from_bytes(&old_qr2).is_err());
    let mut old_bundle = vec![0u8; 704];
    old_bundle[..5].copy_from_slice(b"R9EB1");
    assert!(ParsedBundle::from_bytes(&old_bundle).is_err());
    let mut interim_bundle = vec![0u8; 704];
    interim_bundle[..8].copy_from_slice(b"R9ENROL2");
    assert!(ParsedBundle::from_bytes(&interim_bundle).is_err());

    let Scratch(ref path) = Scratch::new("old-pop");
    let state = snapshot(1, None, &[], now());
    let mut registry = Registry::register(path, pin().key, 0);
    let mut writer =
        Writer::open(path, pin().domain, pin().key, &ROOT, None, &mut registry).unwrap();
    let gateway = gateway(&mut writer, &state);
    let mut service = Claims::new(&state, gateway, NOTIFY, 2).unwrap();
    let mut old_pop = [0u8; 100];
    old_pop[..8].copy_from_slice(b"R9POP002");
    assert!(matches!(service.confirm(&state, &old_pop), Err(Error::Confirmation)));
    let mut old_pp = [0u8; 56];
    old_pp[..4].copy_from_slice(b"R9PP");
    assert!(matches!(service.confirm(&state, &old_pp), Err(Error::Confirmation)));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod durable {
    use super::*;
    use domctl::issue::LedgerWitness;
    use enrollsrv::issue::durable::{
        ExpiryRoute, MAX_BATCH_BYTES, Owner, RouteRole, TicketBook,
    };
    use r9_identity_store::{PolicyLimits, Publication, Store};

    #[test]
    fn competing_gateways_burn_once_and_reopen_only_in_the_same_domain() {
        let Scratch(ref root) = Scratch::new("spend");
        let path = root.join("tickets");
        let domain = pin().domain;
        let mut a = TicketBook::create(&path, domain).unwrap();
        let mut b = TicketBook::open(&path, domain).unwrap();
        let other = Domain::from_name("other.test");
        assert!(TicketBook::open(&path, other).is_err());
        assert!(!b.consume(other, [1; 16]));
        let barrier = std::sync::Barrier::new(2);
        let claim = |book: &mut TicketBook| {
            barrier.wait();
            book.consume(domain, [1; 16])
        };
        std::thread::scope(|s| {
            let first = s.spawn(|| claim(&mut a));
            assert_ne!(claim(&mut b), first.join().unwrap());
        });
        drop((a, b));
        assert!(!TicketBook::open(&path, domain).unwrap().consume(domain, [1; 16]));
        assert!(TicketBook::create(&path, domain).is_err());
    }

    #[test]
    fn witness_burns_interrupted_gap_and_fences_stale_or_retired_updates() {
        let Scratch(ref ledger) = Scratch::new("witness-local");
        let Scratch(ref independent) = Scratch::new("witness-remote");
        let start = Registry::register(independent, pin().key, HIGH).checkpoint;
        Registry::register(ledger, pin().key, HIGH + 1);
        let mut witness = LedgerWitness::open(independent, start).unwrap();
        assert!(LedgerWitness::open(independent, start).is_err());
        let next = Checkpoint { last_reserved: HIGH + 2, ..start };
        assert!(!witness.compare_and_set(start, Checkpoint { retired: true, ..next }));
        assert!(!witness.compare_and_set(
            start,
            Checkpoint { active: binding(authority(1, 88, &SUB)), ..next }
        ));
        let state = snapshot(1, None, &[], now());
        let mut writer =
            Writer::open(ledger, pin().domain, pin().key, &ROOT, None, &mut witness).unwrap();
        assert_eq!(gateway(&mut writer, &state).leaf().fields.reference.serial.get(), HIGH + 2);
        drop(writer);
        assert!(!witness.compare_and_set(start, next));
        assert!(!witness.compare_and_set(next, start));
        drop(witness);
        assert_eq!(
            LedgerWitness::open(independent, start).unwrap().current(start.issuer),
            Some(next)
        );
    }

    #[test]
    fn pending_active_outbox_and_replay_survive_restart() {
        let Scratch(ref path) = Scratch::new("durable");
        let Scratch(ref independent) = Scratch::new("durable-remote");
        let published = now();
        let state = snapshot(1, None, &[], published);
        let list = |seq, revoked: Option<CertificateRef>| {
            let entry = revoked.map(|r| (r.issuer_id, set(&[r.serial.get()])));
            let refs: Vec<_> = entry.iter().map(|(id, ids)| (*id, ids)).collect();
            CrlFields { seq, min_valid_epoch: 2, current_epoch: 8 }
                .sign(&pin(), &set(&[]), &refs, &ROOT)
                .unwrap()
        };
        let limits = PolicyLimits {
            image_bytes: 4096,
            referenced_bytes: 4096,
            sets: crypto::identity::GROUP_LIMITS,
        };
        let pub_path = path.join("publication");
        let publication = Store::create(
            &pub_path,
            pin(),
            limits,
            Publication { crl: &list(1, None), published_unix: published },
            published,
        )
        .unwrap();
        let mut pub_floor = publication.checkpoint().unwrap();
        let open_publication = |floor| Store::open(&pub_path, &[pin()], limits, floor);
        let initial = Registry::register(path, pin().key, HIGH - 2).checkpoint;
        Registry::register(independent, pin().key, HIGH - 2);
        let mut witness = LedgerWitness::open(independent, initial).unwrap();
        let mut writer =
            Writer::open(path, pin().domain, pin().key, &ROOT, None, &mut witness).unwrap();
        let gateway = gateway(&mut writer, &state).to_bytes().unwrap();
        let claims = |notify| {
            Claims::new(&state, ParsedCredential::from_bytes(&gateway).unwrap(), notify, 4).unwrap()
        };
        let tickets = path.join("spent");
        let store = path.join("claims");
        let reopen = |floor| -> Result<Owner, Error> {
            let publication = open_publication(floor).map_err(Error::Publication)?;
            Owner::open(
                &store,
                TicketBook::open(&tickets, pin().domain).unwrap(),
                claims(NOTIFY),
                publication,
            )
        };
        let mut owner = Owner::create(
            &store,
            TicketBook::create(&tickets, pin().domain).unwrap(),
            claims(NOTIFY),
            publication,
        )
        .unwrap();
        assert!(reopen(pub_floor).is_err());
        let groups = set(&[0, 63, 64, HIGH, u64::MAX]);
        let mut issue = |owner: &mut Owner, token, current: &Snapshot| {
            let qr = online(token, 41);
            let order = order(&qr, &groups, pin().key);
            let request = build_claim_request(&[token; 32], &key(51));
            owner
                .claim(current, &mut writer, order, &approve(order), &request)
                .map(|raw| proof(&raw, &qr, current))
        };
        assert!(matches!(
            issue(&mut owner, 61, &snapshot(1, None, &[], published - 1)),
            Err(Error::Snapshot)
        ));
        let (a, proof_a) = issue(&mut owner, 61, &state).unwrap();
        let (b, proof_b) = issue(&mut owner, 62, &state).unwrap();
        assert_eq!(a.serial.get(), HIGH);
        pub_floor = owner.publication().checkpoint().unwrap();
        drop(owner);
        assert!(
            Owner::open(
                &store,
                TicketBook::open(&tickets, pin().domain).unwrap(),
                claims([9; 32]),
                open_publication(pub_floor).unwrap()
            )
            .is_err()
        );
        assert!(
            Owner::open(
                &store,
                TicketBook::create(&path.join("other"), pin().domain).unwrap(),
                claims(NOTIFY),
                open_publication(pub_floor).unwrap()
            )
            .is_err()
        );
        let mut owner = reopen(pub_floor).unwrap();
        assert!(owner.active(&state, a).is_err());
        assert_eq!(owner.confirm(&state, &proof_a).unwrap(), Outcome::Activated(a));
        assert_eq!(owner.expired(now() + 601).unwrap(), [b]);
        pub_floor = owner.publication().checkpoint().unwrap();
        drop(owner);
        let mut owner = reopen(pub_floor).unwrap();
        assert_eq!(owner.confirm(&state, &proof_a).unwrap(), Outcome::AlreadyActive(a));
        assert!(owner.active(&state, a).unwrap().grants_group(pin().domain, Gid(HIGH)));
        assert!(matches!(owner.confirm(&state, &proof_b), Err(Error::Expired)));
        assert_eq!(owner.expired(now()).unwrap(), [b]);
        let revoked = snapshot(2, Some(a), &[], published);
        assert!(matches!(owner.reconcile(&revoked), Err(Error::Snapshot)));
        let predecessor = owner
            .publication()
            .publish_crl(Publication { crl: &list(2, Some(a)), published_unix: published }, now())
            .unwrap();
        assert!(matches!(owner.active(&state, a), Err(Error::Snapshot)));
        assert!(owner.active(&revoked, a).is_err());
        owner.reconcile(&revoked).unwrap();
        assert_eq!(owner.expired(now()).unwrap(), [b]);
        pub_floor = owner.publication().checkpoint().unwrap();
        drop(owner);
        let mut owner = reopen(pub_floor).unwrap();
        assert!(matches!(owner.confirm(&revoked, &proof_a), Err(Error::Unknown)));
        assert!(matches!(
            issue(&mut owner, 61, &revoked),
            Err(Error::Issuance(IssueError::BadClaim))
        ));
        let authority = Store::create(
            path.join("authority"),
            pin(),
            PolicyLimits {
                image_bytes: 4096,
                referenced_bytes: 4096,
                sets: crypto::identity::GROUP_LIMITS,
            },
            Publication { crl: &list(2, Some(a)), published_unix: published },
            now(),
        )
        .unwrap();
        let gw = ParsedCredential::from_bytes(&gateway).unwrap();
        let signing = &[58; 32];
        let witness_pin = DalekEd25519.pubkey_from_seed(signing);
        let mut witness = r9_identity_store::Witness::create(
            &independent.join("publication-witness"),
            &authority,
            signing,
        )
        .unwrap();
        let prior = authority.checkpoint().unwrap();
        let old_receipt = witness.receipt().unwrap().to_vec();
        let expected_gateway = gw.leaf().fields.reference;
        let public = key(41);
        let send_slot = path.join("gateway-route");
        let receive_slot = independent.join("authority-route");
        let record = format!(
            "{DOMAIN} {} {} {} 9 {published} {}",
            pin().key.issuer_id,
            pin().key.kid,
            domctl::hex_encode(&pin().key.ed25519_pub),
            domctl::hex_encode(&predecessor.digest)
        );
        std::fs::write(path.join("trust"), record).unwrap();
        std::fs::write(path.join("list"), list(2, Some(a))).unwrap();
        std::fs::write(path.join("receipt"), &old_receipt).unwrap();
        std::fs::write(path.join("node"), &gateway).unwrap();
        let provision = |peer: [u8; 32]| {
            std::process::Command::new(env!("CARGO_BIN_EXE_enrollsrv"))
                .current_dir(path)
                .args([
                    "provision-route",
                    "trust",
                    "list",
                    "receipt",
                    &domctl::hex_encode(&witness_pin),
                    "node",
                    &domctl::hex_encode(&peer),
                ])
                .args([&send_slot, &receive_slot])
                .output()
                .unwrap()
        };
        assert!(!provision(key(42)).status.success());
        assert!(!send_slot.exists() && !receive_slot.exists());
        let result = provision(public);
        assert!(result.status.success());
        let output = std::str::from_utf8(&result.stdout).unwrap().trim();
        let commitment = r9_enroll::hex32(output.strip_prefix("commitment=").unwrap()).unwrap();
        assert!(!provision(public).status.success());
        let route = |slot: &Path, role, pin: &[u8; 32]| {
            ExpiryRoute::open(slot, role, ParsedCredential::from_bytes(&gateway).unwrap(), pin)
        };
        assert!(route(&send_slot, RouteRole::Authority, &commitment).is_err());
        assert!(route(&receive_slot, RouteRole::Authority, &[0; 32]).is_err());
        {
            use std::os::unix::fs::PermissionsExt;
            let key = {
                let raw = std::fs::read(send_slot.join("route")).unwrap();
                let mut key = [0u8; 32];
                key.copy_from_slice(&raw[..32]);
                key
            };
            let digest = {
                let raw = std::fs::read(send_slot.join("route")).unwrap();
                let mut digest = [0u8; 32];
                digest.copy_from_slice(&raw[32..]);
                digest
            };
            let mut old_label = b"r9 expiry slot v2\0".to_vec();
            old_label.extend_from_slice(&digest);
            old_label.push(RouteRole::Gateway as u8);
            let old_slot = path.join("old-route");
            std::fs::create_dir(&old_slot).unwrap();
            std::fs::set_permissions(&old_slot, std::fs::Permissions::from_mode(0o700)).unwrap();
            let mut old = key.to_vec();
            old.extend_from_slice(&blake3_keyed(&key, &old_label));
            let route_file = old_slot.join("route");
            std::fs::write(&route_file, &old).unwrap();
            std::fs::set_permissions(&route_file, std::fs::Permissions::from_mode(0o400)).unwrap();
            assert!(route(&old_slot, RouteRole::Gateway, &commitment).is_err());
        }
        let sender = route(&send_slot, RouteRole::Gateway, &commitment).unwrap();
        let recipient = route(&receive_slot, RouteRole::Authority, &commitment).unwrap();
        assert!(owner.expiry_batch(&revoked, &recipient).is_err());
        let frame = owner.expiry_batch(&revoked, &sender).unwrap().unwrap();
        assert_eq!(frame, owner.expiry_batch(&revoked, &sender).unwrap().unwrap());
        let (tx, rx) = std::os::unix::net::UnixDatagram::pair().unwrap();
        tx.send(&frame).unwrap();
        let mut input = vec![0; MAX_BATCH_BYTES + 1];
        let size = rx.recv(&mut input).unwrap();
        let message = &input[..size];
        let allowed = |g, r| g == expected_gateway && r == b;
        assert!(sender.publish(&authority, predecessor, message, &ROOT, now(), allowed).is_err());
        assert!(
            recipient
                .publish(&authority, predecessor, message, &ROOT, now(), |_, _| false)
                .is_err()
        );
        for index in [0, 8, 40, 72, 80, 84, 100, size - 1] {
            let mut damaged = frame.clone();
            damaged[index] ^= 1;
            assert!(
                recipient
                    .publish(&authority, predecessor, &damaged, &ROOT, now(), allowed)
                    .is_err()
            );
        }
        {
            let raw = std::fs::read(send_slot.join("route")).unwrap();
            let mut wrong_key = [0u8; 32];
            wrong_key.copy_from_slice(&raw[..32]);
            let _ = wrong_key;
            let mut old_frame = frame.clone();
            old_frame[..8].copy_from_slice(b"R9EXPR02");
            let tag_at = old_frame.len() - 32;
            let _ = tag_at;
            assert!(
                recipient
                    .publish(&authority, predecessor, &old_frame, &ROOT, now(), allowed)
                    .is_err()
            );
        }
        assert!(
            recipient
                .publish(&authority, predecessor, &message[..size - 1], &ROOT, now(), allowed)
                .is_err()
        );
        assert_eq!(authority.checkpoint().unwrap().crl, predecessor);
        let (floor, bytes) =
            recipient.publish(&authority, predecessor, message, &ROOT, now(), allowed).unwrap();
        assert_eq!(floor.fields.seq, 3);
        assert!(
            recipient.publish(&authority, predecessor, message, &ROOT, now(), allowed).is_err()
        );
        assert!(recipient.publish(&authority, floor, message, &ROOT, now(), allowed).is_err());
        assert_eq!(owner.expired(now()).unwrap(), [b]);
        let current = pinned_list(pin(), &bytes, floor.published_unix);
        assert!(owner.reconcile(&current).is_err());
        assert!(matches!(
            owner.acknowledge(&current, &bytes, &old_receipt, &witness_pin),
            Err(Error::Snapshot)
        ));
        let receipt = witness.acknowledge(prior, &authority, signing).unwrap();
        assert!(owner.acknowledge(&current, &bytes, receipt, &[0; 32]).is_err());
        assert!(matches!(
            owner.acknowledge(&revoked, &bytes, receipt, &witness_pin),
            Err(Error::Snapshot)
        ));
        assert_eq!(owner.expired(now()).unwrap(), [b]);
        assert_eq!(owner.publication().checkpoint().unwrap().crl, predecessor);
        owner.acknowledge(&current, &bytes, receipt, &witness_pin).unwrap();
        owner.acknowledge(&current, &bytes, receipt, &witness_pin).unwrap();
        assert_eq!(owner.publication().checkpoint().unwrap().crl, floor);
        assert!(
            owner.acknowledge(&revoked, &list(2, Some(a)), &old_receipt, &witness_pin).is_err()
        );
        assert!(owner.expiry_batch(&current, &sender).unwrap().is_none());
        pub_floor = owner.publication().checkpoint().unwrap();
        drop(owner);
        let mut owner = reopen(pub_floor).unwrap();
        assert!(owner.expired(now() + 601).unwrap().is_empty());
        std::fs::create_dir(store.join("state.new")).unwrap();
        assert!(matches!(issue(&mut owner, 63, &current), Err(Error::Storage(_))));
        assert!(matches!(owner.expired(now()), Err(Error::Fenced)));
        pub_floor = owner.publication().checkpoint().unwrap();
        drop(owner);
        std::fs::remove_dir(store.join("state.new")).unwrap();
        let mut owner = reopen(pub_floor).unwrap();
        assert!(matches!(
            issue(&mut owner, 63, &current),
            Err(Error::Issuance(IssueError::BadClaim))
        ));
        pub_floor = owner.publication().checkpoint().unwrap();
        drop(owner);
        let mut modified = std::fs::read(store.join("state")).unwrap();
        modified[8] ^= 1;
        std::fs::write(store.join("state"), modified).unwrap();
        assert!(matches!(reopen(pub_floor), Err(Error::InvalidStore)));
        std::fs::write(store.join("state"), b"truncated").unwrap();
        assert!(matches!(reopen(pub_floor), Err(Error::InvalidStore)));
        std::fs::write(store.join("state"), [b"R9CLAIM2".as_slice(), &[0u8; 32]].concat()).unwrap();
        assert!(matches!(reopen(pub_floor), Err(Error::InvalidStore)));
    }
}
