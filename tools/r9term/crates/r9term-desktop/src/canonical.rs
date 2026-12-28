//! Canonical credential verification shared by enrollment and profile loading.

use crypto::identity::{
    AuthorityKey, CertificateRef, Domain, IssuerId, KeyId, ParsedCredential, Principal,
    Revocations, RootPin, Subject, Uid,
};

/// Offline profiles carry no independently published CRL snapshot.  Chain
/// signatures, validity, principal bindings and delegated ceilings are still
/// checked; live revocation is enforced by the canonical session.
pub(crate) struct OfflineRevocations {
    pub(crate) domain: Domain,
}

impl Revocations for OfflineRevocations {
    fn domain(&self) -> Domain {
        self.domain
    }

    fn min_valid_epoch(&self) -> u16 {
        0
    }

    fn is_certificate_revoked(&self, _reference: CertificateRef) -> bool {
        false
    }

    fn is_user_revoked(&self, _domain: Domain, _uid: Uid) -> bool {
        false
    }
}

pub(crate) struct VerifiedPair {
    pub(crate) uid: u64,
    pub(crate) user_serial: u64,
    pub(crate) gateway_serial: u64,
    pub(crate) user_groups: Vec<u64>,
    pub(crate) gateway_groups: Vec<u64>,
}

pub(crate) fn root_pin(
    domain: &str,
    kid: u16,
    issuer: [u8; 16],
    ed25519_pub: [u8; 32],
) -> Result<RootPin, String> {
    if ed25519_pub == [0u8; 32] {
        return Err("root public key is all zero".to_string());
    }
    let kid = KeyId::new(kid).map_err(|_| "root key id must be nonzero".to_string())?;
    let issuer_id =
        IssuerId::new(issuer).map_err(|_| "root issuer must be nonzero".to_string())?;
    Ok(RootPin {
        domain: Domain::from_name(domain),
        key: AuthorityKey { issuer_id, kid, ed25519_pub },
    })
}

pub(crate) fn verify_pair(
    root: &RootPin,
    user_cred: &[u8],
    gateway_cred: &[u8],
    user_pub: &[u8; 32],
    gateway_pub: &[u8; 32],
    epoch: u16,
) -> Result<VerifiedPair, String> {
    if epoch == 0 {
        return Err("epoch must be nonzero".to_string());
    }
    if root.key.ed25519_pub == [0u8; 32] {
        return Err("root public key is all zero".to_string());
    }
    let user = ParsedCredential::from_bytes(user_cred)
        .map_err(|error| format!("client credential refused: {error:?}"))?;
    let gateway = ParsedCredential::from_bytes(gateway_cred)
        .map_err(|error| format!("server credential refused: {error:?}"))?;
    let revocations = OfflineRevocations { domain: root.domain };
    let user_verified = user
        .verify(root, user_pub, epoch, &revocations)
        .map_err(|error| format!("client credential refused: {error:?}"))?;
    let Subject::User(uid) = user_verified.leaf().fields.subject else {
        return Err("client credential must carry a named user".to_string());
    };
    let gateway_verified = gateway
        .verify(root, gateway_pub, epoch, &revocations)
        .map_err(|error| format!("server credential refused: {error:?}"))?;
    if !matches!(gateway_verified.principal(), Principal::Node(..)) {
        return Err("server credential must carry the node role".to_string());
    }
    if user_verified.leaf().fields.reference.serial.get() == 0
        || gateway_verified.leaf().fields.reference.serial.get() == 0
    {
        return Err("credential carries a zero serial".to_string());
    }
    Ok(VerifiedPair {
        uid: uid.get(),
        user_serial: user_verified.leaf().fields.reference.serial.get(),
        gateway_serial: gateway_verified.leaf().fields.reference.serial.get(),
        user_groups: user_verified.granted_groups().iter().collect(),
        gateway_groups: gateway_verified.granted_groups().iter().collect(),
    })
}
