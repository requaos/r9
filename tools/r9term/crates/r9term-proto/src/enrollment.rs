//! Canonical `R9ENROL\0` public bundles and `R9QR\0` invitations.
//! Parsing is untrusted; verify the intended mode after the out-of-band comparison.

use crypto::identity::{
    AuthorityKey, CERT_LEN, CredentialError, CrlError, CrlState, Domain, IssuerId, KeyId,
    MAX_CREDENTIAL_LEN, ParsedCredential, RootPin, Subject, VerifiedCredential,
};

mod qr;
pub use qr::*;

const MAGIC: &[u8; 8] = b"R9ENROL\0";
const MIN_CREDENTIAL_LEN: usize = 16 + CERT_LEN + 32;
pub const HEADER_LEN: usize = 96;
pub const MIN_BUNDLE_LEN: usize = HEADER_LEN + 2 * MIN_CREDENTIAL_LEN;
pub const MAX_BUNDLE_LEN: usize = HEADER_LEN + 2 * MAX_CREDENTIAL_LEN + 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Unsupported,
    Length,
    Limit,
    Allocation,
    InvalidField,
    InvalidBase64,
    InvalidUtf8,
    WrongKind,
    WrongRole,
    AnchorMismatch,
    GatewayMismatch,
    FileDigest,
    FutureEpoch,
    Credential(CredentialError),
    Crl(CrlError),
}

impl From<CredentialError> for Error {
    fn from(err: CredentialError) -> Self {
        Self::Credential(err)
    }
}

/// Ciphertext only. Wrapping and private provisioning are outside the file codec.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct WrappedPsk(pub [u8; 32]);

fn authority(kid: [u8; 2], issuer: [u8; 16], key: [u8; 32]) -> Result<AuthorityKey, Error> {
    if key == [0; 32] {
        return Err(Error::InvalidField);
    }
    Ok(AuthorityKey {
        kid: KeyId::new(u16::from_le_bytes(kid)).map_err(|_| Error::InvalidField)?,
        issuer_id: IssuerId::new(issuer).map_err(|_| Error::InvalidField)?,
        ed25519_pub: key,
    })
}

fn size(bytes: [u8; 4]) -> Result<usize, Error> {
    usize::try_from(u32::from_le_bytes(bytes)).map_err(|_| Error::Limit)
}

fn total_len(user: usize, gateway: usize, wrapped: bool) -> Result<usize, Error> {
    for len in [user, gateway] {
        if len > MAX_CREDENTIAL_LEN {
            return Err(Error::Limit);
        }
        if len < MIN_CREDENTIAL_LEN {
            return Err(Error::Length);
        }
    }
    // Both operands are bounded above by MAX_CREDENTIAL_LEN.
    Ok(HEADER_LEN + user + gateway + if wrapped { 32 } else { 0 })
}

struct Header {
    root: RootPin,
    epoch: u16,
    pop_ttl_secs: u16,
    total: usize,
    user_len: usize,
    gateway_len: usize,
}

impl Header {
    fn parse(h: &[u8; HEADER_LEN]) -> Result<Self, Error> {
        if &h[..8] != MAGIC {
            return Err(Error::Unsupported);
        }
        let flags = u16::from_le_bytes([h[12], h[13]]);
        let epoch = u16::from_le_bytes([h[16], h[17]]);
        if flags > 1 || h[28..32] != [0; 4] || epoch == 0 {
            return Err(Error::InvalidField);
        }
        let total = size(h[8..12].try_into().unwrap())?;
        let user_len = size(h[20..24].try_into().unwrap())?;
        let gateway_len = size(h[24..28].try_into().unwrap())?;
        if total > MAX_BUNDLE_LEN {
            return Err(Error::Limit);
        }
        if total != total_len(user_len, gateway_len, flags == 1)? {
            return Err(Error::Length);
        }
        let root = RootPin {
            domain: Domain(h[32..48].try_into().unwrap()),
            key: authority(
                [h[14], h[15]],
                h[48..64].try_into().unwrap(),
                h[64..96].try_into().unwrap(),
            )?,
        };
        Ok(Self {
            root,
            epoch,
            pop_ttl_secs: u16::from_le_bytes([h[18], h[19]]),
            total,
            user_len,
            gateway_len,
        })
    }
}

/// Preflight the fixed header before reading either variable-length credential.
pub fn bundle_total_len(header: &[u8; HEADER_LEN]) -> Result<usize, Error> {
    Ok(Header::parse(header)?.total)
}

fn check_slots(
    root: &RootPin,
    user: &ParsedCredential,
    gateway: &ParsedCredential,
) -> Result<(), Error> {
    if !matches!(user.leaf().fields.subject, Subject::User(_))
        || gateway.leaf().fields.subject != Subject::Node
    {
        return Err(Error::WrongRole);
    }
    for credential in [user, gateway] {
        let signer = &credential.authority().unwrap_or_else(|| credential.leaf()).fields;
        if signer.reference.domain != root.domain
            || signer.reference.issuer_id != root.key.issuer_id
            || signer.issuer_kid != root.key.kid
        {
            return Err(Error::AnchorMismatch);
        }
    }
    Ok(())
}

/// Encode the two complete public chains. This does not authenticate them.
pub fn encode_bundle(
    root: &RootPin,
    epoch: u16,
    pop_ttl_secs: u16,
    user: &ParsedCredential,
    gateway: &ParsedCredential,
    wrapped: Option<WrappedPsk>,
) -> Result<Vec<u8>, Error> {
    if root.key.ed25519_pub == [0; 32] || epoch == 0 {
        return Err(Error::InvalidField);
    }
    check_slots(root, user, gateway)?;
    let user = user.to_bytes()?;
    let gateway = gateway.to_bytes()?;
    let total = total_len(user.len(), gateway.len(), wrapped.is_some())?;
    let mut out = Vec::new();
    out.try_reserve_exact(total).map_err(|_| Error::Allocation)?;
    out.extend(MAGIC);
    out.extend(u32::try_from(total).map_err(|_| Error::Limit)?.to_le_bytes());
    out.extend(u16::from(wrapped.is_some()).to_le_bytes());
    out.extend(root.key.kid.get().to_le_bytes());
    out.extend(epoch.to_le_bytes());
    out.extend(pop_ttl_secs.to_le_bytes());
    for len in [user.len(), gateway.len()] {
        out.extend(u32::try_from(len).map_err(|_| Error::Limit)?.to_le_bytes());
    }
    out.extend([0; 4]);
    out.extend(root.domain.0);
    out.extend(root.key.issuer_id.as_bytes());
    out.extend(root.key.ed25519_pub);
    out.extend_from_slice(&user);
    out.extend_from_slice(&gateway);
    if let Some(psk) = wrapped {
        out.extend(psk.0);
    }
    Ok(out)
}

/// Structural checks only, including canonical group frames. Borrows the exact input.
pub struct ParsedBundle<'a> {
    bytes: &'a [u8],
    header: Header,
    user: ParsedCredential,
    gateway: ParsedCredential,
    wrapped: Option<WrappedPsk>,
}

/// Supply the independently trusted pin and its published IS-2 state on every attempt.
pub struct EnrollmentTrust<'a> {
    pub pin: &'a RootPin,
    pub crl: &'a CrlState,
    pub now_unix: u64,
    pub epoch_floor: u16,
    /// Public half of the device's locally provisioned key.
    pub user_x25519_pub: &'a [u8; 32],
}

impl<'a> ParsedBundle<'a> {
    pub fn from_bytes(bytes: &'a [u8]) -> Result<Self, Error> {
        let (h, body) = bytes.split_first_chunk().ok_or(Error::Length)?;
        let header = Header::parse(h)?;
        if bytes.len() != header.total {
            return Err(Error::Length);
        }
        let (user, rest) = body.split_at(header.user_len);
        let (gateway, tail) = rest.split_at(header.gateway_len);
        let wrapped =
            if tail.is_empty() { None } else { Some(WrappedPsk(tail.try_into().unwrap())) };
        let user = ParsedCredential::from_bytes(user)?;
        let gateway = ParsedCredential::from_bytes(gateway)?;
        check_slots(&header.root, &user, &gateway)?;
        Ok(Self { bytes, header, user, gateway, wrapped })
    }

    pub fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }

    pub fn root(&self) -> &RootPin {
        &self.header.root
    }

    pub fn epoch(&self) -> u16 {
        self.header.epoch
    }

    /// Parsed but unauthenticated user credential.
    pub fn user_credential(&self) -> &ParsedCredential {
        &self.user
    }

    /// Parsed but unauthenticated gateway credential.
    pub fn gateway_credential(&self) -> &ParsedCredential {
        &self.gateway
    }

    /// Exact canonical `R9CRED\0\0` slices for the user and gateway.
    pub fn credential_bytes(&self) -> (&'a [u8], &'a [u8]) {
        let (user, rest) = self.bytes[HEADER_LEN..].split_at(self.header.user_len);
        (user, &rest[..self.header.gateway_len])
    }

    /// The ticket pins the gateway key; the response must arrive over an authenticated channel.
    pub fn verify_online(
        &self,
        ticket: &EnrollmentQr,
        trust: &EnrollmentTrust<'_>,
    ) -> Result<VerifiedEnrollment<'_>, Error> {
        let QrKind::OnlineTicket { gateway_x25519_pub, .. } = ticket.kind() else {
            return Err(Error::WrongKind);
        };
        self.verify(ticket, trust, gateway_x25519_pub)
    }

    /// The trusted offline QR pins the entire file, including the gateway public key.
    pub fn verify_offline(
        &self,
        qr: &EnrollmentQr,
        trust: &EnrollmentTrust<'_>,
    ) -> Result<VerifiedEnrollment<'_>, Error> {
        qr.check_file_commitment(self.bytes)?;
        self.verify(qr, trust, &self.gateway.leaf().fields.static_x25519_pub)
    }

    fn verify(
        &self,
        qr: &EnrollmentQr,
        trust: &EnrollmentTrust<'_>,
        gateway_key: &[u8; 32],
    ) -> Result<VerifiedEnrollment<'_>, Error> {
        if qr.anchor() != trust.pin || self.header.root != *trust.pin {
            return Err(Error::AnchorMismatch);
        }
        let crl = trust.crl.fresh(trust.now_unix).map_err(Error::Crl)?;
        let epoch = crypto::crl::current_epoch(crl.fields().current_epoch, trust.epoch_floor);
        if self.header.epoch > epoch {
            return Err(Error::FutureEpoch);
        }
        let user = self.user.verify(trust.pin, trust.user_x25519_pub, epoch, &crl)?;
        let gateway = self.gateway.verify(trust.pin, gateway_key, epoch, &crl)?;
        Ok(VerifiedEnrollment { bundle: self, user, gateway, epoch })
    }
}

/// Both chains at one fresh snapshot. Reverify on retry; grants are not local policy.
pub struct VerifiedEnrollment<'a> {
    bundle: &'a ParsedBundle<'a>,
    user: VerifiedCredential<'a>,
    gateway: VerifiedCredential<'a>,
    epoch: u16,
}

impl<'a> VerifiedEnrollment<'a> {
    pub fn user(&self) -> &VerifiedCredential<'a> {
        &self.user
    }

    pub fn gateway(&self) -> &VerifiedCredential<'a> {
        &self.gateway
    }

    /// Install from this slice, never from a reopened path.
    pub fn as_bytes(&self) -> &'a [u8] {
        self.bundle.bytes
    }

    /// Exact canonical `R9CRED\0\0` slices for the user and gateway, excluding any wrapped tail.
    pub fn credential_bytes(&self) -> (&'a [u8], &'a [u8]) {
        let h = &self.bundle.header;
        let (user, rest) = self.bundle.bytes[HEADER_LEN..].split_at(h.user_len);
        (user, &rest[..h.gateway_len])
    }

    /// Trusted verification epoch, which may be later than the file's epoch.
    pub fn verified_at_epoch(&self) -> u16 {
        self.epoch
    }

    pub fn pop_ttl_secs(&self) -> u16 {
        self.bundle.header.pop_ttl_secs
    }

    pub fn wrapped_psk(&self) -> Option<WrappedPsk> {
        self.bundle.wrapped
    }
}

/// The 64-byte `(pub || Keyed_BLAKE3(token, pub))` claim body.
pub fn build_ticket_claim_body(
    one_time_token: &[u8; 32],
    static_x25519_pub: &[u8; 32],
) -> [u8; 64] {
    let mac = crypto::mac::blake3_keyed(one_time_token, static_x25519_pub);
    let mut out = [0u8; 64];
    out[..32].copy_from_slice(static_x25519_pub);
    out[32..].copy_from_slice(&mac);
    out
}

/// The 80-byte canonical claim request: ticket id, static public key, and keyed tag.
pub fn build_claim_request(one_time_token: &[u8; 32], static_x25519_pub: &[u8; 32]) -> [u8; 80] {
    let mut id = crypto::mac::Blake3::new();
    id.update(b"r9 invite id");
    id.update(one_time_token);
    let digest = id.finalize();
    let mut out = [0u8; 80];
    out[..16].copy_from_slice(&digest[..16]);
    out[16..].copy_from_slice(&build_ticket_claim_body(one_time_token, static_x25519_pub));
    out
}

/// The pad a bundle's domain PSK is XORed with:
/// `Keyed_BLAKE3(one_time_token, "r9 enroll psk" || static_x25519_pub)`.
pub fn psk_wrap_pad(one_time_token: &[u8; 32], static_x25519_pub: &[u8; 32]) -> [u8; 32] {
    let label = b"r9 enroll psk";
    let mut msg = [0u8; 13 + 32];
    msg[..label.len()].copy_from_slice(label);
    msg[label.len()..].copy_from_slice(static_x25519_pub);
    crypto::mac::blake3_keyed(one_time_token, &msg)
}

/// XOR a domain PSK with [`psk_wrap_pad`]; it both wraps and unwraps.
pub fn wrap_psk(psk: &[u8; 32], one_time_token: &[u8; 32], pub_key: &[u8; 32]) -> [u8; 32] {
    let pad = psk_wrap_pad(one_time_token, pub_key);
    let mut out = [0u8; 32];
    for (o, (a, b)) in out.iter_mut().zip(psk.iter().zip(pad.iter())) {
        *o = a ^ b;
    }
    out
}
