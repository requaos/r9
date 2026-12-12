//! Signing the authority's `revoked.roar` after reaping an unclaimed
//! certificate.
//!
//! The file is `[144-byte header][serials][uids]`; a rewrite merges the
//! existing bodies with the newly expired serials and raises the sequence.

#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;

use crypto::cert::{
    DalekEd25519, Ed25519Signer, RoaringSet, SIGNED_CRL_HDR_LEN, SignedCrlHeader, hash_auth_domain,
};

/// Merge `new_serials` into `path` and sign a fresh CRL.
///
/// Returns the new sequence number.
pub fn revoke_serials(
    ca_seed: &[u8; 32],
    domain: &str,
    kid: u16,
    current_epoch: u16,
    path: &Path,
    new_serials: &[u32],
) -> Result<u64, String> {
    let domain_hash = hash_auth_domain(domain);
    let authority_pub = DalekEd25519.pubkey_from_seed(ca_seed);

    let (old_seq, old_floor, mut serials, uids) = if path.exists() {
        let raw = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (header, serials_raw, uids_raw) =
            SignedCrlHeader::decode_and_verify(&DalekEd25519, &raw, &domain_hash, 0, |_| {
                Some(authority_pub)
            })
            .map_err(|e| format!("{}: {e:?}", path.display()))?;
        let serials = RoaringSet::from_bytes(serials_raw)
            .map_err(|e| format!("{}: {e:?}", path.display()))?;
        let uids =
            RoaringSet::from_bytes(uids_raw).map_err(|e| format!("{}: {e:?}", path.display()))?;
        (header.crl_seq(), header.min_valid_epoch(), serials.values().to_vec(), uids)
    } else {
        (0, current_epoch, Vec::new(), RoaringSet::new())
    };

    serials.extend_from_slice(new_serials);
    serials.sort_unstable();
    serials.dedup();

    let serials_bytes = RoaringSet::from_values(serials.iter().copied()).to_bytes();
    let uids_bytes = uids.to_bytes();
    let seq = old_seq.saturating_add(1);
    let header = SignedCrlHeader::sign(
        &DalekEd25519,
        ca_seed,
        kid,
        seq,
        old_floor.max(current_epoch),
        &domain_hash,
        &serials_bytes,
        &uids_bytes,
    );
    let mut out = Vec::with_capacity(SIGNED_CRL_HDR_LEN + serials_bytes.len() + uids_bytes.len());
    out.extend_from_slice(&header.to_bytes());
    out.extend_from_slice(&serials_bytes);
    out.extend_from_slice(&uids_bytes);

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, &out).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(seq)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("r9-enrollsrv-crl-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn empty_crl_is_created_and_merged_with_existing_serials() {
        let dir = scratch("merge");
        let path = dir.join("revoked.roar");
        let seed = [0x11; 32];
        assert_eq!(revoke_serials(&seed, "lab.r9", 1, 1, &path, &[7]).expect("first crl"), 1);
        assert_eq!(revoke_serials(&seed, "lab.r9", 1, 1, &path, &[9, 7]).expect("second crl"), 2);
        let raw = fs::read(&path).unwrap();
        let pubkey = DalekEd25519.pubkey_from_seed(&seed);
        let (header, serials, _uids) = SignedCrlHeader::decode_and_verify(
            &DalekEd25519,
            &raw,
            &hash_auth_domain("lab.r9"),
            0,
            |_| Some(pubkey),
        )
        .expect("verify");
        assert_eq!(header.crl_seq(), 2);
        let set = RoaringSet::from_bytes(serials).unwrap();
        assert_eq!(set.values(), &[7, 9]);
        assert!(set.contains(7));
    }
}
