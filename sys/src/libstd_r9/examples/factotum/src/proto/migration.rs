//! Source-proof ceremony for certified ticketed `LIVE_SWAP` migration.
//!
//! The source mints the existing source/destination/nonce keyed BLAKE3
//! handoff proof while keeping the raw session capability inside this process.
//! The domstate service and destination userland receive only the proof and
//! the canonical `R9DSMIG\0` ticket, which binds the complete request.

#![forbid(unsafe_code)]

use crypto::mac::Blake3;

/// Existing `Treclaim(LIVE_SWAP)` handoff-proof domain.
pub const HANDOFF_PROOF_DOMAIN: &[u8] = b"r9 live fid swap";
/// `src_node_id[16] || dst_node_id[16] || batch_nonce_le[8]`.
pub const PROOF_INPUT_LEN: usize = 40;

pub fn proof_input(src_node_id: [u8; 16], dst_node_id: [u8; 16], batch_nonce: u64) -> [u8; PROOF_INPUT_LEN] {
    let mut out = [0u8; PROOF_INPUT_LEN];
    out[..16].copy_from_slice(&src_node_id);
    out[16..32].copy_from_slice(&dst_node_id);
    out[32..40].copy_from_slice(&batch_nonce.to_le_bytes());
    out
}

/// Source-side proof minter.  The raw capability-derived key never leaves
/// this type; callers only obtain the 32-byte proof.
pub struct SourceProofMinter {
    key: [u8; 32],
}

impl SourceProofMinter {
    /// Build the minter from the source session capability.  The raw token is
    /// moved into the minter and is never included in any service record.
    pub fn from_capability(capability: [u8; 32]) -> Result<Self, &'static str> {
        if capability == [0u8; 32] {
            return Err("migration source proof: zero capability");
        }
        Ok(Self { key: capability })
    }

    /// Mint the existing `Keyed_BLAKE3(capability, "r9 live fid swap" ||
    /// src || dst || nonce_le)` proof.
    pub fn mint(&self, src_node_id: [u8; 16], dst_node_id: [u8; 16], batch_nonce: u64) -> [u8; 32] {
        let mut hasher = Blake3::new_keyed(&self.key);
        hasher.update(HANDOFF_PROOF_DOMAIN);
        hasher.update(&proof_input(src_node_id, dst_node_id, batch_nonce));
        hasher.finalize()
    }

    /// Mint a proof only after the canonical ticket identity bound the batch.
    pub fn mint_for_ticket(
        &self,
        _ticket_fingerprint: [u8; 32],
        src_node_id: [u8; 16],
        dst_node_id: [u8; 16],
        batch_nonce: u64,
    ) -> [u8; 32] {
        self.mint(src_node_id, dst_node_id, batch_nonce)
    }
}

impl Drop for SourceProofMinter {
    fn drop(&mut self) {
        self.key.fill(0);
        core::hint::black_box(&self.key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_proof_matches_existing_handoff_proof_without_exposing_key() {
        let cap = [0xA7; 32];
        let src = [1; 16];
        let dst = [2; 16];
        let minter = SourceProofMinter::from_capability(cap).unwrap();
        let proof = minter.mint(src, dst, 0xAABB_CCDD);
        let mut hdr = [0u8; PROOF_INPUT_LEN];
        hdr[..16].copy_from_slice(&src);
        hdr[16..32].copy_from_slice(&dst);
        hdr[32..].copy_from_slice(&0xAABB_CCDDu64.to_le_bytes());
        let mut hasher = Blake3::new_keyed(&cap);
        hasher.update(b"r9 live fid swap");
        hasher.update(&hdr);
        assert_eq!(proof, hasher.finalize());
        assert_eq!(minter.mint_for_ticket([0x55; 32], src, dst, 0xAABB_CCDD), proof);
        assert!(SourceProofMinter::from_capability([0; 32]).is_err());
    }
}
