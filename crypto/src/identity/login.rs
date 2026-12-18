//! R9LOGIN3 is a transport envelope. Its claims need current target-side verification.
use super::{
    CertificateRef, CredentialError as Error, Domain, GROUP_LIMITS, MAX_CREDENTIAL_LEN,
    ParsedCredential, Subject, Uid, credential::digest_frame,
};
use alloc::vec::Vec;
use ds::idset64::IdSet64;

pub const HEADER: usize = 128;
pub const MAX_BYTES: usize = HEADER + MAX_CREDENTIAL_LEN + GROUP_LIMITS.bytes;
const MAGIC: &[u8; 8] = b"R9LOGIN3";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(pub [u8; 16]);

impl core::str::FromStr for SessionId {
    type Err = super::IdError;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let value = super::hex_id(text)?;
        if value == [0; 16] { Err(super::IdError::Zero) } else { Ok(Self(value)) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Login {
    pub sid: SessionId,
    pub uid: Uid,
    pub leaf: CertificateRef,
    pub parent: Option<CertificateRef>,
    pub policy_domain: Domain,
    pub effective_digest: [u8; 32],
}

impl Login {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.sid.0 == [0; 16]
            || self.leaf.domain.0 == [0; 16]
            || self.policy_domain.0 == [0; 16]
            || self.parent.is_some_and(|p| p.domain != self.leaf.domain || p == self.leaf)
        {
            return Err("invalid login identity");
        }
        Ok(())
    }

    pub fn to_text(&self) -> Vec<u8> {
        let mut text = alloc::format!(
            "dom={} uid={} issuer={} serial={} policy={} effective=",
            self.leaf.domain,
            self.uid,
            self.leaf.issuer_id,
            self.leaf.serial,
            self.policy_domain
        );
        use core::fmt::Write;
        for b in self.effective_digest {
            write!(text, "{b:02x}").unwrap();
        }
        if let Some(ca) = self.parent {
            write!(text, " parent={}:{}", ca.issuer_id, ca.serial).unwrap();
        }
        text.push_str(" sid=");
        for b in self.sid.0 {
            write!(text, "{b:02x}").unwrap();
        }
        text.into_bytes()
    }
}

pub struct ParsedLogin {
    pub login: Login,
    pub credential: ParsedCredential,
    pub effective: IdSet64,
}

impl ParsedLogin {
    fn claims(
        credential: &ParsedCredential,
        sid: SessionId,
        policy_domain: Domain,
        frame: &[u8],
    ) -> Result<Login, Error> {
        let fields = credential.leaf().fields;
        let Subject::User(uid) = fields.subject else { return Err(Error::InvalidField) };
        let login = Login {
            sid,
            uid,
            leaf: fields.reference,
            parent: credential.authority().map(|ca| ca.fields.reference),
            policy_domain,
            effective_digest: digest_frame(policy_domain, frame),
        };
        login.validate().map_err(|_| Error::InvalidField)?;
        Ok(login)
    }

    pub fn encode(
        credential: &ParsedCredential,
        sid: SessionId,
        policy_domain: Domain,
        effective: &IdSet64,
    ) -> Result<Vec<u8>, Error> {
        let cred = credential.to_bytes()?;
        let count = effective.encoded_len()?;
        if count > GROUP_LIMITS.bytes || effective.len() > GROUP_LIMITS.members as u128 {
            return Err(Error::Limit);
        }
        let total = HEADER + cred.len() + count;
        let mut out = Vec::new();
        out.try_reserve_exact(total).map_err(|_| Error::Allocation)?;
        out.resize(total, 0);
        let frame = &mut out[HEADER + cred.len()..];
        effective.encode_into(frame)?;
        IdSet64::decode_exact(frame, GROUP_LIMITS)?;
        let login = Self::claims(credential, sid, policy_domain, frame)?;
        out[..8].copy_from_slice(MAGIC);
        out[8..12].copy_from_slice(&(total as u32).to_le_bytes());
        out[12..16].copy_from_slice(&(cred.len() as u32).to_le_bytes());
        out[16..32].copy_from_slice(&login.leaf.domain.0);
        out[32..48].copy_from_slice(login.leaf.issuer_id.as_bytes());
        out[48..56].copy_from_slice(&login.leaf.serial.get().to_le_bytes());
        out[56..64].copy_from_slice(&login.uid.get().to_le_bytes());
        out[64..80].copy_from_slice(&sid.0);
        out[80..112].copy_from_slice(&login.effective_digest);
        out[112..128].copy_from_slice(&policy_domain.0);
        out[HEADER..HEADER + cred.len()].copy_from_slice(&cred);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if !(HEADER..=MAX_BYTES).contains(&bytes.len())
            || &bytes[..8] != MAGIC
            || bytes[8..12] != (bytes.len() as u32).to_le_bytes()
        {
            return Err(Error::Length);
        }
        let n = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let (cred, frame) = bytes[HEADER..].split_at_checked(n).ok_or(Error::Length)?;
        if n > MAX_CREDENTIAL_LEN || frame.len() > GROUP_LIMITS.bytes {
            return Err(Error::Limit);
        }
        let credential = ParsedCredential::from_bytes(cred)?;
        let sid = SessionId(bytes[64..80].try_into().unwrap());
        let policy = Domain(bytes[112..128].try_into().unwrap());
        let login = Self::claims(&credential, sid, policy, frame)?;
        if bytes[16..32] != login.leaf.domain.0
            || &bytes[32..48] != login.leaf.issuer_id.as_bytes()
            || bytes[48..56] != login.leaf.serial.get().to_le_bytes()
            || bytes[56..64] != login.uid.get().to_le_bytes()
            || bytes[80..112] != login.effective_digest
        {
            return Err(Error::InvalidField);
        }
        let effective = IdSet64::decode_exact(frame, GROUP_LIMITS)?;
        Ok(Self { login, credential, effective })
    }
}
