//! The `PENDING_POP` to `ACTIVE` state machine.
//!
//! A freshly minted certificate waits for a gateway to prove the invitee
//! completed Noise Message 1.  Unclaimed entries are reaped and their
//! serials returned to the CRL owner.

#![forbid(unsafe_code)]

use std::collections::HashMap;

use crypto::cert::MeshCert;

use crate::wire_bundle::PopProofRecord;

/// A certificate waiting for its first authenticated mount.
#[derive(Clone, Debug)]
pub struct PendingMember {
    /// The leaf serial.
    pub serial_id: u32,
    /// The leaf principal UID.
    pub principal_uid: u32,
    /// The transport NodeId.
    pub node_id: [u8; 16],
    /// The leaf certificate.
    pub cert: MeshCert,
    /// The Unix deadline.
    pub pop_deadline_unix: u64,
}

/// A certificate whose gateway proved possession.
#[derive(Clone, Debug)]
pub struct ActiveMember {
    /// The leaf serial.
    pub serial_id: u32,
    /// The leaf principal UID.
    pub principal_uid: u32,
    /// The transport NodeId.
    pub node_id: [u8; 16],
    /// The leaf certificate.
    pub cert: MeshCert,
    /// When the proof arrived.
    pub activated_unix: u64,
}

/// What a POP record did.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PopOutcome {
    /// The pending member is now active.
    Activated { serial_id: u32, principal_uid: u32 },
    /// The member was already active.
    AlreadyActive { serial_id: u32 },
    /// No pending or active member has this serial.
    UnknownSerial { serial_id: u32 },
    /// The serial exists but the UID or NodeId differs.
    IdentityMismatch { serial_id: u32 },
    /// The record's MAC did not verify.
    MacInvalid,
}

/// Pending and active member state keyed by leaf serial.
pub struct PopTracker {
    notify_key: [u8; 32],
    pending: HashMap<u32, PendingMember>,
    active: HashMap<u32, ActiveMember>,
}

impl Drop for PopTracker {
    fn drop(&mut self) {
        self.notify_key.fill(0);
        core::hint::black_box(&self.notify_key);
    }
}

impl PopTracker {
    /// A tracker authenticating records under `notify_key`.
    pub fn new(notify_key: [u8; 32]) -> Self {
        Self { notify_key, pending: HashMap::new(), active: HashMap::new() }
    }

    /// Stage a freshly minted certificate as pending.
    pub fn register_pending(&mut self, cert: MeshCert, now_unix: u64, ttl_secs: u32) {
        let serial_id = cert.serial_id();
        self.pending.insert(
            serial_id,
            PendingMember {
                serial_id,
                principal_uid: cert.principal_uid(),
                node_id: cert.node_id,
                cert,
                pop_deadline_unix: now_unix.saturating_add(u64::from(ttl_secs)),
            },
        );
    }

    /// Apply a gateway proof record.
    pub fn handle_record(&mut self, record: &PopProofRecord, now_unix: u64) -> PopOutcome {
        if !record.verify_mac(&self.notify_key) {
            return PopOutcome::MacInvalid;
        }
        if let Some(active) = self.active.get(&record.serial_id) {
            if active.principal_uid == record.principal_uid && active.node_id == record.node_id {
                return PopOutcome::AlreadyActive { serial_id: record.serial_id };
            }
            return PopOutcome::IdentityMismatch { serial_id: record.serial_id };
        }
        let Some(pending) = self.pending.get(&record.serial_id) else {
            return PopOutcome::UnknownSerial { serial_id: record.serial_id };
        };
        if now_unix > pending.pop_deadline_unix {
            return PopOutcome::UnknownSerial { serial_id: record.serial_id };
        }
        if pending.principal_uid != record.principal_uid || pending.node_id != record.node_id {
            return PopOutcome::IdentityMismatch { serial_id: record.serial_id };
        }
        let Some(member) = self.pending.remove(&record.serial_id) else {
            return PopOutcome::UnknownSerial { serial_id: record.serial_id };
        };
        self.active.insert(
            record.serial_id,
            ActiveMember {
                serial_id: member.serial_id,
                principal_uid: member.principal_uid,
                node_id: member.node_id,
                cert: member.cert,
                activated_unix: now_unix,
            },
        );
        PopOutcome::Activated { serial_id: record.serial_id, principal_uid: record.principal_uid }
    }

    pub(crate) fn expired_serials(&self, now_unix: u64) -> Vec<u32> {
        let mut expired: Vec<u32> = self
            .pending
            .values()
            .filter(|p| now_unix > p.pop_deadline_unix)
            .map(|p| p.serial_id)
            .collect();
        expired.sort_unstable();
        expired
    }

    pub(crate) fn remove_pending(&mut self, serials: &[u32]) {
        for serial in serials {
            self.pending.remove(serial);
        }
    }

    /// Drop pending entries past their deadline and return their serials.
    pub fn reap_expired(&mut self, now_unix: u64) -> Vec<u32> {
        let expired = self.expired_serials(now_unix);
        self.remove_pending(&expired);
        expired
    }

    /// Whether a serial is active.
    pub fn is_active(&self, serial_id: u32) -> bool {
        self.active.contains_key(&serial_id)
    }

    /// Whether a serial is pending.
    pub fn is_pending(&self, serial_id: u32) -> bool {
        self.pending.contains_key(&serial_id)
    }

    /// The active member for a serial.
    pub fn active(&self, serial_id: u32) -> Option<&ActiveMember> {
        self.active.get(&serial_id)
    }

    /// The pending member for a serial.
    pub fn pending(&self, serial_id: u32) -> Option<&PendingMember> {
        self.pending.get(&serial_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::{CertFlags, DalekEd25519, MESH_CERT_VERSION, hash_auth_domain};
    use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};

    fn cert(serial: u32, uid: u32, seed: u8) -> MeshCert {
        let public = X25519.pubkey_from_secret(&[seed; 32]);
        let mut cert = MeshCert::empty();
        cert.version = MESH_CERT_VERSION;
        cert.cert_flags = CertFlags::NODE | CertFlags::USER;
        cert.valid_from_epoch_le = 1u16.to_le_bytes();
        cert.expires_epoch_le = 100u16.to_le_bytes();
        cert.issuer_key_id_le = 1u16.to_le_bytes();
        cert.serial_id_le = serial.to_le_bytes();
        cert.principal_uid_le = uid.to_le_bytes();
        cert.domain_hash = hash_auth_domain("lab.r9");
        cert.node_id = node_id_from_pubkey(&public);
        cert.static_x25519_pub = public;
        cert.sign_in_place(&DalekEd25519, &[0x11; 32]);
        cert
    }

    fn record(key: &[u8; 32], cert: &MeshCert) -> PopProofRecord {
        let mut record = PopProofRecord {
            serial_id: cert.serial_id(),
            principal_uid: cert.principal_uid(),
            verified_at_epoch: 2,
            reserved: 0,
            node_id: cert.node_id,
            gateway_pop_mac: [0u8; 20],
        };
        resign(key, &mut record);
        record
    }

    fn resign(key: &[u8; 32], record: &mut PopProofRecord) {
        let encoded = record.to_bytes();
        let mut first = [0u8; 32];
        first.copy_from_slice(&encoded[..32]);
        record.gateway_pop_mac = PopProofRecord::compute_mac(key, &first);
    }

    #[test]
    fn pending_promotes_once_and_replays_are_idempotent() {
        let key = [0x55; 32];
        let mut tracker = PopTracker::new(key);
        let leaf = cert(1001, 42, 0x41);
        tracker.register_pending(leaf, 100, 120);
        assert!(tracker.is_pending(1001));
        let rec = record(&key, &leaf);
        assert_eq!(
            tracker.handle_record(&rec, 110),
            PopOutcome::Activated { serial_id: 1001, principal_uid: 42 }
        );
        assert!(tracker.is_active(1001));
        assert!(!tracker.is_pending(1001));
        assert_eq!(tracker.handle_record(&rec, 111), PopOutcome::AlreadyActive { serial_id: 1001 });
    }

    #[test]
    fn mac_uid_and_node_mismatches_are_refused() {
        let key = [0x55; 32];
        let mut tracker = PopTracker::new(key);
        let leaf = cert(1001, 42, 0x41);
        tracker.register_pending(leaf, 100, 120);
        let mut rec = record(&key, &leaf);
        rec.gateway_pop_mac[0] ^= 1;
        assert_eq!(tracker.handle_record(&rec, 110), PopOutcome::MacInvalid);

        let mut rec = record(&key, &leaf);
        rec.principal_uid = 43;
        resign(&key, &mut rec);
        assert_eq!(
            tracker.handle_record(&rec, 110),
            PopOutcome::IdentityMismatch { serial_id: 1001 }
        );

        let mut rec = record(&key, &leaf);
        rec.serial_id = 999;
        resign(&key, &mut rec);
        assert_eq!(tracker.handle_record(&rec, 110), PopOutcome::UnknownSerial { serial_id: 999 });
        assert!(tracker.is_pending(1001));
    }

    #[test]
    fn expired_pending_entries_are_reaped() {
        let mut tracker = PopTracker::new([0x55; 32]);
        tracker.register_pending(cert(1001, 42, 0x41), 100, 120);
        tracker.register_pending(cert(1002, 43, 0x42), 300, 120);
        assert_eq!(tracker.reap_expired(220), Vec::<u32>::new());
        assert_eq!(tracker.reap_expired(221), vec![1001]);
        assert!(!tracker.is_pending(1001));
        assert!(tracker.is_pending(1002));
    }

    #[test]
    fn late_pop_after_deadline_is_refused_and_still_reaped() {
        let key = [0x55; 32];
        let mut tracker = PopTracker::new(key);
        let leaf = cert(1001, 42, 0x41);
        tracker.register_pending(leaf, 100, 120);
        let rec = record(&key, &leaf);
        assert_eq!(
            tracker.handle_record(&rec, 221),
            PopOutcome::UnknownSerial { serial_id: 1001 }
        );
        assert!(!tracker.is_active(1001));
        assert_eq!(tracker.reap_expired(221), vec![1001]);
    }
}
