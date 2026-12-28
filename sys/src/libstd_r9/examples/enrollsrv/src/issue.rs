//! Host claim boundary for one independently configured gateway. No shared last reply.

use std::collections::BTreeMap;

use crypto::identity::{
    CertificateRef, CredentialError, Domain, IssuerId, NodeId, ParsedCredential, Principal,
    Revocations, RootPin, Serial, Subject, Uid, VerifiedCredential,
};
use crypto::mac::{blake3_keyed, verify_keyed};
use domctl::issue::{self, Order, SpentTickets, Target, Writer};
use r9_enroll::Snapshot;
use r9term_proto::enrollment::{self, ParsedBundle, QrKind, encode_bundle};
use zeroize::Zeroizing;

pub mod durable;

pub mod wire;
pub use wire::POP_LEN;

#[derive(Debug)]
pub enum Error {
    Issuance(issue::Error),
    Bundle(enrollment::Error),
    Credential(CredentialError),
    Snapshot,
    Gateway,
    Claim,
    Capacity,
    Confirmation,
    Unknown,
    Mismatch,
    Expired,
    Storage(std::io::Error),
    InvalidStore,
    Fenced,
    Delivery,
    Publication(r9_identity_store::Error),
}

impl From<CredentialError> for Error {
    fn from(e: CredentialError) -> Self {
        Self::Credential(e)
    }
}

impl From<enrollment::Error> for Error {
    fn from(e: enrollment::Error) -> Self {
        Self::Bundle(e)
    }
}

fn message(prefix: &[u8]) -> [u8; wire::POP_CONFIRM_LABEL.len() + 80] {
    let mut msg = [0; wire::POP_CONFIRM_LABEL.len() + 80];
    msg[..wire::POP_CONFIRM_LABEL.len()].copy_from_slice(wire::POP_CONFIRM_LABEL);
    msg[wire::POP_CONFIRM_LABEL.len()..].copy_from_slice(prefix);
    msg
}

/// Gateway only, after authenticating the peer's static key and verifying its chain.
pub fn confirmation(
    peer: &VerifiedCredential<'_>,
    epoch: u16,
    notify: &[u8; 32],
) -> Result<[u8; POP_LEN], Error> {
    let Principal::User(domain, uid) = peer.principal() else { return Err(Error::Mismatch) };
    let leaf = peer.leaf().fields;
    if epoch == 0 || !(leaf.valid_from..=leaf.expires).contains(&epoch) || *notify == [0; 32] {
        return Err(Error::Confirmation);
    }
    let mut out = [0; POP_LEN];
    out[..8].copy_from_slice(wire::POP_MAGIC);
    out[8..24].copy_from_slice(&domain.0);
    out[24..40].copy_from_slice(leaf.reference.issuer_id.as_bytes());
    out[40..48].copy_from_slice(&leaf.reference.serial.get().to_le_bytes());
    out[48..56].copy_from_slice(&uid.get().to_le_bytes());
    out[56..58].copy_from_slice(&epoch.to_le_bytes());
    out[64..80].copy_from_slice(&leaf.node_id().0);
    let mac = blake3_keyed(notify, &message(&out[..80]));
    out[80..].copy_from_slice(&mac[..20]);
    Ok(out)
}

struct Proof {
    reference: CertificateRef,
    uid: Uid,
    epoch: u16,
    node: NodeId,
}

impl Proof {
    fn verify(bytes: &[u8], notify: &[u8; 32]) -> Result<Self, Error> {
        if bytes.len() != POP_LEN
            || &bytes[..8] != wire::POP_MAGIC
            || bytes[58..64] != [0; 6]
            || verify_keyed(notify, &message(&bytes[..80]), &bytes[80..]).is_err()
        {
            return Err(Error::Confirmation);
        }
        let id = |_| Error::Confirmation;
        Ok(Self {
            reference: CertificateRef {
                domain: Domain(bytes[8..24].try_into().unwrap()),
                issuer_id: IssuerId::new(bytes[24..40].try_into().unwrap()).map_err(id)?,
                serial: Serial::new(u64::from_le_bytes(bytes[40..48].try_into().unwrap()))
                    .map_err(id)?,
            },
            uid: Uid::new(u64::from_le_bytes(bytes[48..56].try_into().unwrap())).map_err(id)?,
            epoch: u16::from_le_bytes(bytes[56..58].try_into().unwrap()),
            node: NodeId(bytes[64..80].try_into().unwrap()),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Activated(CertificateRef),
    AlreadyActive(CertificateRef),
}

enum State {
    Pending { deadline: u64 },
    Active,
    AwaitingRevocation,
}

struct Member {
    credential: ParsedCredential,
    state: State,
}

impl Member {
    fn expire(&mut self, now: u64) {
        if matches!(self.state, State::Pending { deadline } if now >= deadline) {
            self.state = State::AwaitingRevocation;
        }
    }
}

struct PreparedClaim {
    bytes: Vec<u8>,
    checked_at: u64,
    valid_until: u64,
}

/// Bounded in-memory tracking. Use `durable::Owner` for restart-safe delivery.
pub struct Claims {
    pin: RootPin,
    gateway: ParsedCredential,
    notify: Zeroizing<[u8; 32]>,
    domain_psk: Option<[u8; 32]>,
    members: BTreeMap<CertificateRef, Member>,
    capacity: usize,
}

impl Drop for Claims {
    fn drop(&mut self) {
        if let Some(psk) = self.domain_psk.as_mut() {
            psk.fill(0);
            core::hint::black_box(psk);
        }
    }
}

impl Claims {
    pub fn new(
        snapshot: &Snapshot,
        gateway: ParsedCredential,
        notify: [u8; 32],
        capacity: usize,
    ) -> Result<Self, Error> {
        let notify = Zeroizing::new(notify);
        if *notify == [0; 32] || gateway.leaf().fields.subject != Subject::Node {
            return Err(Error::Gateway);
        }
        let public = &gateway.leaf().fields.static_x25519_pub;
        let trust = snapshot.trust(public).map_err(|_| Error::Snapshot)?;
        let list = trust.crl.fresh(trust.now_unix).map_err(|_| Error::Snapshot)?;
        let epoch = crypto::crl::current_epoch(list.fields().current_epoch, trust.epoch_floor);
        gateway.verify(trust.pin, public, epoch, &list)?;
        Ok(Self {
            pin: *trust.pin,
            gateway,
            notify,
            domain_psk: None,
            members: BTreeMap::new(),
            capacity,
        })
    }

    /// Wrap the configured domain PSK into each online bundle for the claim key.
    pub fn with_domain_psk(mut self, psk: [u8; 32]) -> Self {
        self.domain_psk = Some(psk);
        self
    }

    pub fn claim(
        &mut self,
        snapshot: &Snapshot,
        writer: &mut Writer<'_>,
        order: Order<'_>,
        approval: &[u8; 64],
        request: &[u8],
        spent: &mut dyn SpentTickets,
    ) -> Result<Vec<u8>, Error> {
        Ok(self.prepare(snapshot, writer, order, approval, request, spent)?.bytes)
    }

    fn prepare(
        &mut self,
        snapshot: &Snapshot,
        writer: &mut Writer<'_>,
        order: Order<'_>,
        approval: &[u8; 64],
        request: &[u8],
        spent: &mut dyn SpentTickets,
    ) -> Result<PreparedClaim, Error> {
        let Target::Ticket(ticket) = order.target else { return Err(Error::Claim) };
        let QrKind::OnlineTicket { gateway_x25519_pub, one_time_token, .. } = ticket.qr.kind()
        else {
            return Err(Error::Claim);
        };
        let request: &[u8; 80] = request.try_into().map_err(|_| Error::Claim)?;
        if self.members.len() >= self.capacity {
            return Err(Error::Capacity);
        }
        let public = request[16..48].try_into().unwrap();
        let trust = pinned(snapshot, &self.pin, &public)?;
        let list = trust.crl.fresh(trust.now_unix).map_err(|_| Error::Snapshot)?;
        let epoch = crypto::crl::current_epoch(list.fields().current_epoch, trust.epoch_floor);
        self.gateway.verify(trust.pin, gateway_x25519_pub, epoch, &list)?;
        let deadline =
            trust.now_unix.checked_add(u64::from(ticket.pop_ttl_secs)).ok_or(Error::Claim)?;
        let credential = writer
            .issue(snapshot, order, approval, Some((request, spent)))
            .map_err(Error::Issuance)?;
        let wrapped = self.domain_psk.map(|psk| {
            enrollment::WrappedPsk(enrollment::wrap_psk(&psk, one_time_token, &public))
        });
        let bytes = encode_bundle(
            trust.pin,
            epoch,
            ticket.pop_ttl_secs,
            &credential,
            &self.gateway,
            wrapped,
        )?;
        let bundle = ParsedBundle::from_bytes(&bytes)?;
        let current = snapshot.trust(&public).map_err(|_| Error::Snapshot)?;
        let verified = bundle.verify_online(ticket.qr, &current)?;
        if current.now_unix < trust.now_unix
            || current.now_unix >= deadline
            || current.now_unix >= ticket.expires_unix
        {
            return Err(Error::Expired);
        }
        let reference = verified.user().leaf().fields.reference;
        let std::collections::btree_map::Entry::Vacant(slot) = self.members.entry(reference) else {
            return Err(Error::Claim);
        };
        slot.insert(Member { credential, state: State::Pending { deadline } });
        Ok(PreparedClaim {
            bytes,
            checked_at: current.now_unix,
            valid_until: deadline.min(ticket.expires_unix),
        })
    }

    pub fn confirm(&mut self, snapshot: &Snapshot, record: &[u8]) -> Result<Outcome, Error> {
        let proof = Proof::verify(record, &self.notify)?;
        let member = self.members.get_mut(&proof.reference).ok_or(Error::Unknown)?;
        let leaf = member.credential.leaf().fields;
        let trust = pinned(snapshot, &self.pin, &leaf.static_x25519_pub)?;
        member.expire(trust.now_unix);
        if matches!(member.state, State::AwaitingRevocation) {
            return Err(Error::Expired);
        }
        let (epoch, _) = recheck(&self.gateway, &member.credential, &trust)?;
        if leaf.subject != Subject::User(proof.uid)
            || leaf.node_id() != proof.node
            || proof.epoch != epoch
        {
            return Err(Error::Mismatch);
        }
        if matches!(member.state, State::Active) {
            return Ok(Outcome::AlreadyActive(proof.reference));
        }
        member.state = State::Active;
        Ok(Outcome::Activated(proof.reference))
    }

    pub fn active(
        &self,
        snapshot: &Snapshot,
        reference: CertificateRef,
    ) -> Result<VerifiedCredential<'_>, Error> {
        let member = self.members.get(&reference).ok_or(Error::Unknown)?;
        if !matches!(member.state, State::Active) {
            return Err(Error::Unknown);
        }
        let key = &member.credential.leaf().fields.static_x25519_pub;
        let trust = pinned(snapshot, &self.pin, key)?;
        let (_, verified) = recheck(&self.gateway, &member.credential, &trust)?;
        Ok(verified)
    }

    /// Repeat outstanding requests until the exact serial appears on a fresh signed list.
    pub fn expired(&mut self, now_unix: u64) -> Vec<CertificateRef> {
        self.members
            .iter_mut()
            .filter_map(|(reference, member)| {
                member.expire(now_unix);
                matches!(member.state, State::AwaitingRevocation).then_some(*reference)
            })
            .collect()
    }

    pub fn reconcile(&mut self, snapshot: &Snapshot) -> Result<(), Error> {
        let gateway = self.gateway.leaf().fields;
        let trust = pinned(snapshot, &self.pin, &gateway.static_x25519_pub)?;
        let list = trust.crl.fresh(trust.now_unix).map_err(|_| Error::Snapshot)?;
        self.members.retain(|reference, _| !list.is_certificate_revoked(*reference));
        Ok(())
    }
}

fn pinned<'a>(
    snapshot: &'a Snapshot,
    pin: &RootPin,
    public: &'a [u8; 32],
) -> Result<enrollment::EnrollmentTrust<'a>, Error> {
    let trust = snapshot.trust(public).map_err(|_| Error::Snapshot)?;
    if trust.pin != pin {
        return Err(Error::Snapshot);
    }
    Ok(trust)
}

fn recheck<'a>(
    gateway: &ParsedCredential,
    user: &'a ParsedCredential,
    trust: &enrollment::EnrollmentTrust<'_>,
) -> Result<(u16, VerifiedCredential<'a>), Error> {
    let list = trust.crl.fresh(trust.now_unix).map_err(|_| Error::Snapshot)?;
    let epoch = crypto::crl::current_epoch(list.fields().current_epoch, trust.epoch_floor);
    gateway.verify(trust.pin, &gateway.leaf().fields.static_x25519_pub, epoch, &list)?;
    let verified = user.verify(trust.pin, trust.user_x25519_pub, epoch, &list)?;
    Ok((epoch, verified))
}
