//! Host issuer. The domain owner signs an exact grant, not a caller-supplied serial.

use std::path::Path;

use crypto::identity::{
    AuthorityKey, BundledCertificate, CERT_LEN, CertificateFields, CertificateRef, CredentialError,
    Domain, GROUP_LIMITS, ParsedCredential, Revocations, RootPin, Subject,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, Ed25519Verifier, X25519};
use crypto::mac::{Blake3, verify_keyed};
use r9_enroll::Snapshot;
pub use r9_issuer::{self, Checkpoint};
pub use r9_rbac::membership::writer::IdSet64;
use r9term_proto::enrollment::{EnrollmentQr, QrKind};

pub mod wire;

const CERT_LABEL: &[u8] = b"r9 mesh cert\0";

#[derive(Debug)]
pub enum Error {
    Unapproved,
    BadClaim,
    BadKey,
    BadRole,
    BadValidity,
    Witness,
    Ledger(r9_issuer::Error),
    Credential(CredentialError),
    Snapshot,
}

impl From<CredentialError> for Error {
    fn from(e: CredentialError) -> Self {
        Self::Credential(e)
    }
}

/// Independent, authenticated, non-rollbackable registry. CAS must durably burn every
/// intervening serial and reject stale writers, retired issuers and binding changes.
pub trait Witness {
    fn current(&mut self, issuer: r9_issuer::IssuerId) -> Option<Checkpoint>;
    fn compare_and_set(&mut self, previous: Checkpoint, next: Checkpoint) -> bool;
}

/// A second, independently provisioned ledger on trusted non-rollback storage.
/// Its exclusive directory lock fences other owners until this handle is dropped.
pub struct LedgerWitness(r9_issuer::Issuer);

impl LedgerWitness {
    pub fn open(root: &Path, expected: Checkpoint) -> Result<Self, Error> {
        r9_issuer::Issuer::open(root, expected).map(Self).map_err(Error::Ledger)
    }
}

impl Witness for LedgerWitness {
    fn current(&mut self, issuer: r9_issuer::IssuerId) -> Option<Checkpoint> {
        self.0.checkpoint().ok().filter(|c| c.issuer == issuer && !c.retired)
    }

    fn compare_and_set(&mut self, previous: Checkpoint, next: Checkpoint) -> bool {
        if self.current(previous.issuer) != Some(previous)
            || next.issuer != previous.issuer
            || next.active != previous.active
            || next.retired
            || next.last_reserved <= previous.last_reserved
        {
            return false;
        }
        self.0
            .reserve(previous.active, next.last_reserved - previous.last_reserved)
            .is_ok_and(|r| r.checkpoint == next)
    }
}

/// Atomically and durably consume this authenticated ticket ID once, across restarts.
pub trait SpentTickets {
    fn consume(&mut self, domain: Domain, id: [u8; 16]) -> bool;
}

#[derive(Clone, Copy)]
pub struct Ticket<'a> {
    pub qr: &'a EnrollmentQr,
    pub expires_unix: u64,
    pub pop_ttl_secs: u16,
}

#[derive(Clone, Copy)]
pub enum Target<'a> {
    Device([u8; 32]),
    Ticket(Ticket<'a>),
}

#[derive(Clone, Copy)]
pub struct Order<'a> {
    pub signer: AuthorityKey,
    pub subject: Subject,
    /// Issuer-signed Ed25519 beacon key; zero for an AUTHORITY parent.
    pub beacon_signing_pub: [u8; 32],
    pub groups: &'a IdSet64,
    pub valid_from: u16,
    pub expires: u16,
    pub target: Target<'a>,
}

fn bind(hash: &mut Blake3, key: AuthorityKey) {
    hash.update(key.issuer_id.as_bytes());
    hash.update(&key.kid.get().to_le_bytes());
    hash.update(&key.ed25519_pub);
}

impl Order<'_> {
    /// Approval digest bound beneath the canonical issuance-approval label.
    pub fn digest(&self, pin: &RootPin) -> Result<[u8; 32], Error> {
        let mut hash = Blake3::new();
        hash.update(&pin.domain.0);
        bind(&mut hash, pin.key);
        bind(&mut hash, self.signer);
        hash.update(&self.valid_from.to_le_bytes());
        hash.update(&self.expires.to_le_bytes());
        match self.subject {
            Subject::User(uid) => {
                hash.update(&[3]);
                hash.update(&uid.get().to_le_bytes());
            }
            Subject::Node => hash.update(&[1]),
            Subject::Authority(key) => {
                hash.update(&[4]);
                bind(&mut hash, key);
            }
        }
        hash.update(&self.beacon_signing_pub);
        let len = self.groups.encoded_len().map_err(CredentialError::from)?;
        if len > GROUP_LIMITS.bytes {
            return Err(Error::Credential(CredentialError::Limit));
        }
        let mut frame = vec![0; len];
        self.groups.encode_into(&mut frame).map_err(CredentialError::from)?;
        IdSet64::decode_exact(&frame, GROUP_LIMITS).map_err(CredentialError::from)?;
        hash.update(&frame);
        match self.target {
            Target::Device(key) => {
                hash.update(&[0]);
                hash.update(&key);
            }
            Target::Ticket(ticket) => {
                if !matches!(self.subject, Subject::User(_)) {
                    return Err(Error::BadRole);
                }
                let QrKind::OnlineTicket { one_time_token, .. } = ticket.qr.kind() else {
                    return Err(Error::BadClaim);
                };
                if ticket.qr.anchor() != pin
                    || **one_time_token == [0; 32]
                    || ticket.pop_ttl_secs == 0
                {
                    return Err(Error::BadClaim);
                }
                hash.update(&[1]);
                hash.update(&ticket.expires_unix.to_le_bytes());
                hash.update(&ticket.pop_ttl_secs.to_le_bytes());
                hash.update(&ticket.qr.to_bytes());
            }
        }
        Ok(hash.finalize())
    }

    /// Administrative operation on trusted policy input. Never approve a claim body as policy.
    pub fn approve(&self, pin: &RootPin, root_seed: &[u8; 32]) -> Result<[u8; 64], Error> {
        if DalekEd25519.pubkey_from_seed(root_seed) != pin.key.ed25519_pub {
            return Err(Error::BadKey);
        }
        Ok(DalekEd25519.sign(root_seed, wire::APPROVAL_LABEL, &self.digest(pin)?))
    }
}

/// The seed and optional exact root-signed R9MC + R9IDSET\0 are borrowed from the owner.
pub struct Writer<'a> {
    ledger: r9_issuer::Issuer,
    witness: &'a mut dyn Witness,
    expected: Option<Checkpoint>,
    seed: &'a [u8; 32],
    parent: Option<&'a [u8]>,
}

impl<'a> Writer<'a> {
    pub fn open(
        root: &Path,
        domain: Domain,
        key: AuthorityKey,
        seed: &'a [u8; 32],
        parent: Option<&'a [u8]>,
        witness: &'a mut dyn Witness,
    ) -> Result<Self, Error> {
        let id = r9_issuer::IssuerId { domain: domain.0, issuer_id: *key.issuer_id.as_bytes() };
        let current = witness.current(id).ok_or(Error::Witness)?;
        if current.issuer != id
            || current.active.kid != key.kid.get()
            || current.active.public_key != key.ed25519_pub
            || DalekEd25519.pubkey_from_seed(seed) != key.ed25519_pub
        {
            return Err(Error::BadKey);
        }
        let ledger = r9_issuer::Issuer::open(root, current).map_err(Error::Ledger)?;
        Ok(Self { ledger, witness, expected: Some(current), seed, parent })
    }

    fn reserve(&mut self, domain: Domain, signer: AuthorityKey) -> Result<CertificateRef, Error> {
        let previous = self.expected.take().ok_or(Error::Witness)?;
        let (reference, next) =
            self.ledger.reserve_certificate(domain, signer).map_err(Error::Ledger)?;
        if !self.witness.compare_and_set(previous, next)
            || self.witness.current(next.issuer) != Some(next)
        {
            return Err(Error::Witness);
        }
        self.expected = Some(next);
        Ok(reference)
    }

    /// Issue a device credential or redeem an online order. A ticket requires the
    /// exact 80-byte claim and a durable one-use transaction; devices require neither.
    pub fn issue(
        &mut self,
        snapshot: &Snapshot,
        order: Order<'_>,
        approval: &[u8; 64],
        claim: Option<(&[u8; 80], &mut dyn SpentTickets)>,
    ) -> Result<ParsedCredential, Error> {
        if matches!(order.subject, Subject::Authority(_)) {
            return Err(Error::BadRole);
        }
        let (leaf, parent) = self.sign(snapshot, order, approval, claim)?;
        let credential = ParsedCredential::new(leaf, parent)?;
        let key = &credential.leaf().fields.static_x25519_pub;
        let trust = snapshot.trust(key).map_err(|_| Error::Snapshot)?;
        let list = trust.crl.fresh(trust.now_unix).map_err(|_| Error::Snapshot)?;
        let epoch = crypto::crl::current_epoch(list.fields().current_epoch, trust.epoch_floor);
        credential.verify(trust.pin, key, epoch, &list)?;
        Ok(credential)
    }

    /// The parent reference belongs to the root ledger, never to the subject issuer.
    pub fn delegate(
        &mut self,
        snapshot: &Snapshot,
        order: Order<'_>,
        approval: &[u8; 64],
    ) -> Result<BundledCertificate, Error> {
        let Subject::Authority(key) = order.subject else { return Err(Error::BadRole) };
        if self.parent.is_some()
            || key.ed25519_pub == order.signer.ed25519_pub
            || key.issuer_id == order.signer.issuer_id
            || key.ed25519_pub == [0; 32]
        {
            return Err(Error::BadKey);
        }
        Ok(self.sign(snapshot, order, approval, None)?.0)
    }

    fn sign(
        &mut self,
        snapshot: &Snapshot,
        order: Order<'_>,
        approval: &[u8; 64],
        claim: Option<(&[u8; 80], &mut dyn SpentTickets)>,
    ) -> Result<(BundledCertificate, Option<BundledCertificate>), Error> {
        let mut spend = None;
        let public = match (order.target, claim) {
            (Target::Device(key), None) => key,
            (Target::Ticket(ticket), Some((request, spent))) => {
                let QrKind::OnlineTicket { one_time_token, .. } = ticket.qr.kind() else {
                    return Err(Error::BadClaim);
                };
                let mut hash = Blake3::new();
                hash.update(b"r9 invite id");
                hash.update(one_time_token.as_ref());
                if hash.finalize()[..16] != request[..16]
                    || verify_keyed(one_time_token, &request[16..48], &request[48..]).is_err()
                {
                    return Err(Error::BadClaim);
                }
                spend = Some((spent, request[..16].try_into().unwrap(), ticket.expires_unix));
                request[16..48].try_into().unwrap()
            }
            _ => return Err(Error::BadClaim),
        };
        let trust = snapshot.trust(&public).map_err(|_| Error::Snapshot)?;
        let pin = trust.pin;
        let expected = self.expected.ok_or(Error::Witness)?;
        if expected.issuer.domain != pin.domain.0
            || expected.issuer.issuer_id != *order.signer.issuer_id.as_bytes()
            || expected.active.kid != order.signer.kid.get()
            || expected.active.public_key != order.signer.ed25519_pub
        {
            return Err(Error::BadKey);
        }
        if !DalekEd25519.verify_strict(
            &pin.key.ed25519_pub,
            wire::APPROVAL_LABEL,
            &order.digest(pin)?,
            approval,
        ) {
            return Err(Error::Unapproved);
        }
        // A public probe rejects non-contributory X25519 inputs; it is not proof of possession.
        if X25519.dh(&[1; 32], &public).is_none() {
            return Err(Error::BadKey);
        }
        let list = trust.crl.fresh(trust.now_unix).map_err(|_| Error::Snapshot)?;
        let epoch = crypto::crl::current_epoch(list.fields().current_epoch, trust.epoch_floor);
        if !(order.valid_from..=order.expires).contains(&epoch)
            || order.valid_from < list.min_valid_epoch()
        {
            return Err(Error::BadValidity);
        }
        if let Subject::User(uid) = order.subject
            && list.is_user_revoked(pin.domain, uid)
        {
            return Err(CredentialError::RevokedUser(pin.domain, uid).into());
        }
        let parent = match self.parent {
            None if order.signer == pin.key => None,
            None => return Err(Error::BadKey),
            Some(bytes) => Some(verify_parent(bytes, pin, &order, &list)?),
        };
        if let Some((spent, id, expiry)) = spend
            && (trust.now_unix >= expiry || !spent.consume(pin.domain, id))
        {
            return Err(Error::BadClaim);
        }
        let reference = self.reserve(pin.domain, order.signer)?;
        // The independent transactions can block. Recheck time before signing, even for parents.
        let current = snapshot.trust(&public).map_err(|_| Error::Snapshot)?;
        let list = current.crl.fresh(current.now_unix).map_err(|_| Error::Snapshot)?;
        if current.now_unix < trust.now_unix
            || matches!(order.target, Target::Ticket(t) if current.now_unix >= t.expires_unix)
        {
            return Err(Error::BadValidity);
        }
        if list.is_certificate_revoked(reference) {
            return Err(CredentialError::RevokedCertificate(reference).into());
        }
        let fields = CertificateFields {
            reference,
            issuer_kid: order.signer.kid,
            subject: order.subject,
            static_x25519_pub: public,
            beacon_signing_pub: match order.subject {
                Subject::Authority(_) => [0; 32],
                Subject::Node | Subject::User(_) => order.beacon_signing_pub,
            },
            valid_from: order.valid_from,
            expires: order.expires,
        };
        Ok((BundledCertificate::sign(fields, order.groups, self.seed)?, parent))
    }
}

// IS-1 verifies complete credentials. Check the standalone parent before signing a child.
fn verify_parent(
    bytes: &[u8],
    pin: &RootPin,
    order: &Order<'_>,
    list: &impl Revocations,
) -> Result<BundledCertificate, Error> {
    let parent = BundledCertificate::from_bytes(bytes)?;
    let cert = parent.certificate();
    let f = cert.fields;
    if f.reference.domain != pin.domain
        || f.reference.issuer_id != pin.key.issuer_id
        || f.issuer_kid != pin.key.kid
        || f.subject != Subject::Authority(order.signer)
        || order.signer.ed25519_pub == pin.key.ed25519_pub
        || !DalekEd25519.verify_strict(
            &pin.key.ed25519_pub,
            CERT_LABEL,
            &bytes[..192],
            &cert.signature,
        )
    {
        return Err(Error::BadKey);
    }
    if f.valid_from < list.min_valid_epoch()
        || f.valid_from > order.valid_from
        || f.expires < order.expires
    {
        return Err(Error::BadValidity);
    }
    if list.is_certificate_revoked(f.reference) {
        return Err(CredentialError::RevokedCertificate(f.reference).into());
    }
    let ceiling =
        IdSet64::decode_exact(&bytes[CERT_LEN..], GROUP_LIMITS).map_err(CredentialError::from)?;
    if !order.groups.difference(&ceiling).is_empty() {
        return Err(CredentialError::GroupEscalation.into());
    }
    Ok(parent)
}
