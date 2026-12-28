//! Atomic ticket burn, `PENDING_POP` activation and the pairwise vault.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crypto::identity::{IssuerId, Uid};
use crypto::mac::verify_keyed;
use ds::idset64::IdSet64;
use zeroize::Zeroizing;

use crate::types::{ClaimRequest, PopProofRecord};

pub const DEFAULT_POP_WINDOW_MS: u64 = 15 * 60 * 1_000;

#[derive(Clone)]
pub struct StagedInviteTicket {
    pub ticket_id: [u8; 16],
    pub ticket_secret: Zeroizing<[u8; 32]>,
    pub assigned_roads_uid: Uid,
    pub granted_groups: IdSet64,
    pub expires_ms: u64,
}

impl fmt::Debug for StagedInviteTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StagedInviteTicket")
            .field("ticket_id", &self.ticket_id)
            .field("assigned_roads_uid", &self.assigned_roads_uid)
            .field("granted_groups_len", &self.granted_groups.len())
            .field("expires_ms", &self.expires_ms)
            .finish()
    }
}

fn set_eq(a: &IdSet64, b: &IdSet64) -> bool {
    a.len() == b.len() && a.iter().eq(b.iter())
}

impl PartialEq for StagedInviteTicket {
    fn eq(&self, other: &Self) -> bool {
        self.ticket_id == other.ticket_id
            && *self.ticket_secret == *other.ticket_secret
            && self.assigned_roads_uid == other.assigned_roads_uid
            && set_eq(&self.granted_groups, &other.granted_groups)
            && self.expires_ms == other.expires_ms
    }
}
impl Eq for StagedInviteTicket {}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SerialLifecycle {
    PendingPop,
    Active,
    ExpiredSquatted,
    Revoked,
}

#[derive(Clone)]
pub struct IssuedUserRecord {
    pub serial_id: u64,
    pub master_roads_uid: Uid,
    pub is_pairwise: bool,
    pub expected_x25519_pub: [u8; 32],
    pub groups: IdSet64,
    pub domain_hash: [u8; 16],
    pub issuer_id: IssuerId,
    pub signed_credential_bytes: Vec<u8>,
    pub pop_deadline_ms: u64,
    pub state: SerialLifecycle,
}

impl fmt::Debug for IssuedUserRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedUserRecord")
            .field("serial_id", &self.serial_id)
            .field("master_roads_uid", &self.master_roads_uid)
            .field("is_pairwise", &self.is_pairwise)
            .field("groups_len", &self.groups.len())
            .field("domain_hash", &self.domain_hash)
            .field("issuer_id", &self.issuer_id)
            .field("pop_deadline_ms", &self.pop_deadline_ms)
            .field("state", &self.state)
            .finish()
    }
}

impl PartialEq for IssuedUserRecord {
    fn eq(&self, other: &Self) -> bool {
        self.serial_id == other.serial_id
            && self.master_roads_uid == other.master_roads_uid
            && self.is_pairwise == other.is_pairwise
            && self.expected_x25519_pub == other.expected_x25519_pub
            && set_eq(&self.groups, &other.groups)
            && self.domain_hash == other.domain_hash
            && self.issuer_id == other.issuer_id
            && self.signed_credential_bytes == other.signed_credential_bytes
            && self.pop_deadline_ms == other.pop_deadline_ms
            && self.state == other.state
    }
}
impl Eq for IssuedUserRecord {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PopError {
    TicketNotFoundOrBurned,
    TicketExpired,
    TicketMacMismatch,
    DuplicateTicket,
    DuplicateSerial(u64),
    InvalidPrincipalUid,
    SerialNotFound(u64),
    SerialSpaceExhausted,
    NotPendingPop { serial_id: u64 },
    PopExpired { serial_id: u64 },
    IdentityMismatch { serial_id: u64 },
    PairwiseRequesterNotActive { master_roads_uid: Uid },
}

impl fmt::Display for PopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TicketNotFoundOrBurned => write!(f, "enrollment ticket is missing or burned"),
            Self::TicketExpired => write!(f, "enrollment ticket has expired"),
            Self::TicketMacMismatch => write!(f, "enrollment ticket claim MAC is invalid"),
            Self::DuplicateTicket => write!(f, "enrollment ticket is already staged"),
            Self::DuplicateSerial(serial) => write!(f, "roads serial {serial} is already staged"),
            Self::InvalidPrincipalUid => write!(f, "invalid roads principal UID"),
            Self::SerialNotFound(serial) => write!(f, "roads serial {serial} is not staged"),
            Self::SerialSpaceExhausted => write!(f, "the roads serial space is exhausted"),
            Self::NotPendingPop { serial_id } => {
                write!(f, "roads serial {serial_id} is not PENDING_POP")
            }
            Self::PopExpired { serial_id } => {
                write!(f, "roads serial {serial_id} missed its PoP deadline")
            }
            Self::IdentityMismatch { serial_id } => {
                write!(f, "Proof-of-Possession key does not match serial {serial_id}")
            }
            Self::PairwiseRequesterNotActive { master_roads_uid } => {
                write!(f, "pairwise requester {master_roads_uid} is not an active master identity")
            }
        }
    }
}

impl std::error::Error for PopError {}

/// The atomic ticket and issued-serial state machine.
#[derive(Clone, Debug)]
pub struct PopRegistry {
    next_serial: u64,
    tickets: BTreeMap<[u8; 16], StagedInviteTicket>,
    records: BTreeMap<u64, IssuedUserRecord>,
    pairwise_by_master: BTreeMap<Uid, BTreeSet<u64>>,
}

impl Default for PopRegistry {
    fn default() -> Self {
        Self {
            next_serial: 1000,
            tickets: BTreeMap::new(),
            records: BTreeMap::new(),
            pairwise_by_master: BTreeMap::new(),
        }
    }
}

impl PopRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocates a dense full-width serial not already staged.
    pub fn alloc_serial(&mut self) -> Result<u64, PopError> {
        loop {
            let serial = self.next_serial;
            self.next_serial =
                self.next_serial.checked_add(1).ok_or(PopError::SerialSpaceExhausted)?;
            if serial != 0 && !self.records.contains_key(&serial) {
                return Ok(serial);
            }
        }
    }

    /// Verifies the keyed-BLAKE3 claim authenticator before burning the
    /// ticket, so a bad MAC cannot consume another applicant's invitation.
    pub fn claim_authenticated(
        &mut self,
        claim: &ClaimRequest,
        now_ms: u64,
    ) -> Result<StagedInviteTicket, PopError> {
        let ticket = self.tickets.get(&claim.ticket_id).ok_or(PopError::TicketNotFoundOrBurned)?;
        if ticket.expires_ms <= now_ms {
            self.tickets.remove(&claim.ticket_id);
            return Err(PopError::TicketExpired);
        }
        let raw = claim.to_bytes();
        if verify_keyed(&ticket.ticket_secret, &raw[0..64], &raw[64..80]).is_err() {
            return Err(PopError::TicketMacMismatch);
        }
        self.tickets.remove(&claim.ticket_id).ok_or(PopError::TicketNotFoundOrBurned)
    }

    /// The master credential must be this UID's own active, non-pairwise
    /// serial before a pairwise sub-certificate may be minted.
    pub fn validate_pairwise_requester(
        &self,
        master_roads_uid: Uid,
        caller_serial: u64,
    ) -> Result<IdSet64, PopError> {
        let record = self
            .records
            .get(&caller_serial)
            .ok_or(PopError::PairwiseRequesterNotActive { master_roads_uid })?;
        if record.master_roads_uid != master_roads_uid
            || record.is_pairwise
            || record.state != SerialLifecycle::Active
        {
            return Err(PopError::PairwiseRequesterNotActive { master_roads_uid });
        }
        Ok(record.groups.clone())
    }

    pub fn stage_ticket(
        &mut self,
        ticket: StagedInviteTicket,
        now_ms: u64,
    ) -> Result<(), PopError> {
        if ticket.expires_ms <= now_ms {
            return Err(PopError::TicketExpired);
        }
        if self.tickets.contains_key(&ticket.ticket_id) {
            return Err(PopError::DuplicateTicket);
        }
        self.tickets.insert(ticket.ticket_id, ticket);
        Ok(())
    }

    /// Single-shot burn: the ticket is removed exactly once.
    pub fn claim_ticket(
        &mut self,
        ticket_id: &[u8; 16],
        now_ms: u64,
    ) -> Result<StagedInviteTicket, PopError> {
        let ticket = self.tickets.remove(ticket_id).ok_or(PopError::TicketNotFoundOrBurned)?;
        if ticket.expires_ms <= now_ms {
            return Err(PopError::TicketExpired);
        }
        Ok(ticket)
    }

    pub fn stage_issued(&mut self, record: IssuedUserRecord) -> Result<(), PopError> {
        if record.serial_id == 0 || record.domain_hash == [0u8; 16] {
            return Err(PopError::InvalidPrincipalUid);
        }
        if self.records.contains_key(&record.serial_id) {
            return Err(PopError::DuplicateSerial(record.serial_id));
        }
        if record.is_pairwise {
            if !self.has_active_master_uid(record.master_roads_uid) {
                return Err(PopError::PairwiseRequesterNotActive {
                    master_roads_uid: record.master_roads_uid,
                });
            }
            self.pairwise_by_master
                .entry(record.master_roads_uid)
                .or_default()
                .insert(record.serial_id);
        }
        self.records.insert(record.serial_id, record);
        Ok(())
    }

    pub fn record(&self, serial_id: u64) -> Option<&IssuedUserRecord> {
        self.records.get(&serial_id)
    }

    /// Every staged serial, in ascending order.
    pub fn serials(&self) -> impl Iterator<Item = u64> + '_ {
        self.records.keys().copied()
    }

    pub fn has_active_master_uid(&self, master_roads_uid: Uid) -> bool {
        self.records.values().any(|record| {
            !record.is_pairwise
                && record.master_roads_uid == master_roads_uid
                && record.state == SerialLifecycle::Active
        })
    }

    pub fn pending_count(&self) -> usize {
        self.records.values().filter(|record| record.state == SerialLifecycle::PendingPop).count()
    }

    pub fn ticket_count(&self) -> usize {
        self.tickets.len()
    }

    /// Activates a PENDING_POP serial only when the canonical proof matches
    /// the staged domain, issuer, serial, principal, epoch and X25519 key.
    pub fn verify_and_activate_pop(
        &mut self,
        proof: &PopProofRecord,
        now_ms: u64,
    ) -> Result<IssuedUserRecord, PopError> {
        let record = self
            .records
            .get_mut(&proof.serial_id)
            .ok_or(PopError::SerialNotFound(proof.serial_id))?;
        if record.state != SerialLifecycle::PendingPop {
            return Err(PopError::NotPendingPop { serial_id: proof.serial_id });
        }
        if now_ms > record.pop_deadline_ms {
            return Err(PopError::PopExpired { serial_id: proof.serial_id });
        }
        if proof.domain_hash != record.domain_hash
            || proof.issuer_id != record.issuer_id
            || proof.principal_uid != record.master_roads_uid
            || !proof.proves_key(&record.expected_x25519_pub)
        {
            return Err(PopError::IdentityMismatch { serial_id: proof.serial_id });
        }
        record.state = SerialLifecycle::Active;
        Ok(record.clone())
    }

    /// Reaps unclaimed serials without burning the applicant's `roads_uid`.
    pub fn sweep_expired_pending_pop(&mut self, now_ms: u64) -> Vec<u64> {
        let mut expired = Vec::new();
        for record in self.records.values_mut() {
            if record.state == SerialLifecycle::PendingPop && now_ms > record.pop_deadline_ms {
                record.state = SerialLifecycle::ExpiredSquatted;
                expired.push(record.serial_id);
            }
        }
        expired.sort_unstable();
        expired
    }

    /// The master serial plus every pairwise sub-serial the user holds.
    pub fn collect_all_serials_for_uid_revocation(&self, master_roads_uid: Uid) -> Vec<u64> {
        let mut serials = BTreeSet::new();
        for record in self.records.values() {
            if record.master_roads_uid == master_roads_uid {
                serials.insert(record.serial_id);
            }
        }
        if let Some(pairwise) = self.pairwise_by_master.get(&master_roads_uid) {
            serials.extend(pairwise.iter().copied());
        }
        serials.into_iter().collect()
    }

    /// Revokes a master identity and every unlinkable sub-certificate it owns.
    pub fn revoke_master_uid(&mut self, master_roads_uid: Uid) -> Vec<u64> {
        let serials = self.collect_all_serials_for_uid_revocation(master_roads_uid);
        for serial in &serials {
            if let Some(record) = self.records.get_mut(serial) {
                record.state = SerialLifecycle::Revoked;
            }
        }
        serials
    }

    pub fn pairwise_serials(&self, master_roads_uid: Uid) -> impl Iterator<Item = u64> + '_ {
        self.pairwise_by_master.get(&master_roads_uid).into_iter().flatten().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::PopProofRecord;
    use crypto::key::Dh25519;

    fn uid(value: u64) -> Uid {
        Uid::new(value).unwrap()
    }

    fn set(ids: &[u64]) -> IdSet64 {
        IdSet64::from_sorted_unique(ids).unwrap()
    }

    fn domain_hash() -> [u8; 16] {
        crypto::mac::hash_auth_domain("litho-jv.roads")
    }

    fn issuer_id() -> IssuerId {
        r9_roads::issuer_id_for_domain_hash(&domain_hash()).unwrap()
    }

    fn ticket(id: u8, uid_value: u64, expires_ms: u64) -> StagedInviteTicket {
        StagedInviteTicket {
            ticket_id: [id; 16],
            ticket_secret: Zeroizing::new([id; 32]),
            assigned_roads_uid: uid(uid_value),
            granted_groups: set(&[0, 1]),
            expires_ms,
        }
    }

    fn record(serial: u64, uid_value: u64, pubkey: [u8; 32], pairwise: bool, deadline: u64) -> IssuedUserRecord {
        IssuedUserRecord {
            serial_id: serial,
            master_roads_uid: uid(uid_value),
            is_pairwise: pairwise,
            expected_x25519_pub: pubkey,
            groups: set(&[0, 1]),
            domain_hash: domain_hash(),
            issuer_id: issuer_id(),
            signed_credential_bytes: Vec::new(),
            pop_deadline_ms: deadline,
            state: SerialLifecycle::PendingPop,
        }
    }

    #[test]
    fn ticket_burns_once_and_pop_activates_exactly() {
        let mut registry = PopRegistry::new();
        registry.stage_ticket(ticket(1, 500, 10_000), 0).unwrap();
        let claimed = registry.claim_ticket(&[1u8; 16], 100).unwrap();
        assert_eq!(claimed.assigned_roads_uid, uid(500));
        assert_eq!(registry.claim_ticket(&[1u8; 16], 100), Err(PopError::TicketNotFoundOrBurned));

        let pubkey = crypto::key::X25519.pubkey_from_secret(&[0x11u8; 32]);
        registry.stage_issued(record(77, 500, pubkey, false, 5_000)).unwrap();
        let wrong_pub = crypto::key::X25519.pubkey_from_secret(&[0x22u8; 32]);
        let bad = PopProofRecord::new(
            domain_hash(),
            issuer_id(),
            77,
            uid(500),
            1,
            wrong_pub,
        )
        .unwrap();
        assert_eq!(
            registry.verify_and_activate_pop(&bad, 200),
            Err(PopError::IdentityMismatch { serial_id: 77 })
        );
        let good = PopProofRecord::new(domain_hash(), issuer_id(), 77, uid(500), 1, pubkey).unwrap();
        let active = registry.verify_and_activate_pop(&good, 200).unwrap();
        assert_eq!(active.state, SerialLifecycle::Active);
        assert_eq!(registry.pending_count(), 0);
    }

    #[test]
    fn expiry_revokes_only_the_serial_and_pairwise_sweeps() {
        let mut registry = PopRegistry::new();
        registry.stage_issued(record(77, 500, [0x11u8; 32], false, 1_000)).unwrap();
        assert_eq!(registry.sweep_expired_pending_pop(1_001), vec![77]);
        assert_eq!(registry.record(77).unwrap().state, SerialLifecycle::ExpiredSquatted);

        assert_eq!(
            registry.stage_issued(record(71, 500, [0x14u8; 32], true, 10_000)),
            Err(PopError::PairwiseRequesterNotActive { master_roads_uid: uid(500) })
        );
        let mut master = record(70, 500, [0x10u8; 32], false, 10_000);
        master.state = SerialLifecycle::Active;
        registry.stage_issued(master).unwrap();
        registry.stage_issued(record(78, 500, [0x12u8; 32], true, 10_000)).unwrap();
        registry.stage_issued(record(79, 500, [0x13u8; 32], true, 10_000)).unwrap();
        assert_eq!(registry.collect_all_serials_for_uid_revocation(uid(500)), vec![70, 77, 78, 79]);
        assert_eq!(registry.revoke_master_uid(uid(500)), vec![70, 77, 78, 79]);
        assert_eq!(registry.record(78).unwrap().state, SerialLifecycle::Revoked);
    }
}
