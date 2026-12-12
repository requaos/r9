//! Phase 3: generation-1 key cutover and live capability checks.

#![forbid(unsafe_code)]

use crypto::cert::CrlChecker;
use crypto::mac::{Blake3, blake3_keyed};

/// The live capability a reversed session carries.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ActiveCapEntry {
    pub cap_token: [u8; 32],
    pub principal_uid: u32,
    pub cert_serial: u32,
    pub delegated_parent_serial: u32,
    pub delegated_parent_uid: u32,
    pub groups_mask: u64,
}

/// The O(1) leaf + ancestral revocation check run on every frame.
pub fn verify_active_cap_entry<R: CrlChecker>(
    crl: &R,
    entry: &ActiveCapEntry,
) -> Option<(u32, u64)> {
    if entry.cert_serial != 0 && crl.is_serial_revoked(entry.cert_serial) {
        return None;
    }
    if entry.principal_uid != 0 && crl.is_principal_revoked(entry.principal_uid) {
        return None;
    }
    if entry.delegated_parent_serial != 0 && crl.is_serial_revoked(entry.delegated_parent_serial) {
        return None;
    }
    if entry.delegated_parent_uid != 0 && crl.is_principal_revoked(entry.delegated_parent_uid) {
        return None;
    }
    Some((entry.principal_uid, entry.groups_mask))
}

/// The generation-1 key material.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Gen1Cutover {
    pub h_rev: [u8; 32],
    pub s_role_flip: [u8; 32],
}

impl Drop for Gen1Cutover {
    fn drop(&mut self) {
        self.s_role_flip.fill(0);
    }
}

/// Derive the generation-1 keys from Phase 1's secret and transcript.
pub fn derive_cutover(
    session_secret: &[u8; 32],
    h0: &[u8; 32],
    session_id: u64,
    epoch: u16,
) -> Gen1Cutover {
    let mut h = Blake3::new();
    h.update(b"r9cpu reverse cutover");
    h.update(h0);
    h.update(&session_id.to_le_bytes());
    h.update(&epoch.to_le_bytes());
    let h_rev = h.finalize();

    let ctx = b"r9cpu role flip";
    let mut msg = Vec::with_capacity(ctx.len() + 32 + 8 + 2);
    msg.extend_from_slice(ctx);
    msg.extend_from_slice(h0);
    msg.extend_from_slice(&session_id.to_le_bytes());
    msg.extend_from_slice(&epoch.to_le_bytes());
    Gen1Cutover { h_rev, s_role_flip: blake3_keyed(session_secret, &msg) }
}

/// A reversed session's frame counters and live capability.
pub struct Gen1TermBridge {
    cutover: Gen1Cutover,
    cap: ActiveCapEntry,
    expected_term_cap: [u8; 32],
    tx_seq: u64,
    rx_seq: u64,
    generation: u32,
}

impl Gen1TermBridge {
    /// Start at generation 1 with the negotiated capability.
    pub fn new(cutover: Gen1Cutover, cap: ActiveCapEntry, expected_term_cap: [u8; 32]) -> Self {
        Self { cutover, cap, expected_term_cap, tx_seq: 0, rx_seq: 0, generation: 1 }
    }

    /// The cutover keys.
    pub fn cutover(&self) -> &Gen1Cutover {
        &self.cutover
    }

    /// The active capability.
    pub fn cap(&self) -> &ActiveCapEntry {
        &self.cap
    }

    /// The expected terminal capability.
    pub fn expected_term_cap(&self) -> &[u8; 32] {
        &self.expected_term_cap
    }

    /// The current generation.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// The next outbound sequence number.
    pub fn next_tx_seq(&mut self) -> u64 {
        let seq = self.tx_seq;
        self.tx_seq = self.tx_seq.wrapping_add(1);
        seq
    }

    /// The next inbound sequence number.
    pub fn next_rx_seq(&mut self) -> u64 {
        let seq = self.rx_seq;
        self.rx_seq = self.rx_seq.wrapping_add(1);
        seq
    }

    /// Whether `1 << 48` frames have been sent on this generation.
    pub fn needs_rekey(&self) -> bool {
        self.tx_seq >= 1 << 48
    }

    /// Move to the next generation after an in-band rekey.
    pub fn advance_rekey(&mut self, cutover: Gen1Cutover) {
        self.cutover = cutover;
        self.tx_seq = 0;
        self.rx_seq = 0;
        self.generation = self.generation.wrapping_add(1);
    }

    /// Check the live CRL before acting on a frame.
    pub fn admit<R: CrlChecker>(&self, crl: &R) -> bool {
        verify_active_cap_entry(crl, &self.cap).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::{NoRevocations, RoaringCrl, RoaringSet};

    fn crl(serials: &[u32], uids: &[u32]) -> RoaringCrl {
        RoaringCrl {
            serials: RoaringSet::from_values(serials.iter().copied()),
            uids: RoaringSet::from_values(uids.iter().copied()),
            min_valid_epoch: 1,
        }
    }

    fn entry(leaf: u32, uid: u32, parent: u32, parent_uid: u32) -> ActiveCapEntry {
        ActiveCapEntry {
            cap_token: [0x33; 32],
            principal_uid: uid,
            cert_serial: leaf,
            delegated_parent_serial: parent,
            delegated_parent_uid: parent_uid,
            groups_mask: 0x05,
        }
    }

    #[test]
    fn cutover_matches_the_terminal_formula() {
        let secret = [0x44; 32];
        let h0 = [0x55; 32];
        let a = derive_cutover(&secret, &h0, 7, 4);
        let b = derive_cutover(&secret, &h0, 7, 4);
        assert_eq!(a, b);
        let c = derive_cutover(&secret, &h0, 8, 4);
        assert_ne!(a.h_rev, c.h_rev);
        assert_ne!(a.s_role_flip, c.s_role_flip);
        assert_ne!(a.s_role_flip, secret);
    }

    #[test]
    fn ancestral_revocation_cuts_the_live_capability() {
        let cap = entry(701, 1001, 501, 1006);
        assert_eq!(verify_active_cap_entry(&NoRevocations, &cap), Some((1001, 0x05)));
        assert_eq!(verify_active_cap_entry(&crl(&[701], &[]), &cap), None);
        assert_eq!(verify_active_cap_entry(&crl(&[501], &[]), &cap), None);
        assert_eq!(verify_active_cap_entry(&crl(&[], &[1006]), &cap), None);
        assert_eq!(verify_active_cap_entry(&crl(&[999], &[]), &cap), Some((1001, 0x05)));
    }

    #[test]
    fn frame_counters_and_rekey_threshold() {
        let cutover = derive_cutover(&[0x44; 32], &[0x55; 32], 1, 1);
        let mut bridge = Gen1TermBridge::new(cutover, entry(701, 1001, 501, 1006), [0x66; 32]);
        assert_eq!(bridge.generation(), 1);
        assert_eq!(bridge.next_tx_seq(), 0);
        assert_eq!(bridge.next_tx_seq(), 1);
        assert_eq!(bridge.next_rx_seq(), 0);
        assert!(!bridge.needs_rekey());
        bridge.tx_seq = 1 << 48;
        assert!(bridge.needs_rekey());
        bridge.advance_rekey(derive_cutover(&[0x77; 32], &[0x55; 32], 1, 1));
        assert_eq!(bridge.generation(), 2);
        assert_eq!(bridge.next_tx_seq(), 0);
        assert!(bridge.admit(&NoRevocations));
        assert!(!bridge.admit(&crl(&[501], &[])));
    }
}
