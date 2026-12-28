//! One local user per protected vault. The protected profile holds the canonical
//! `key proto=mesh_id` line, never a legacy certificate-grammar `mesh_id` or `mesh_id_v2`.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Weak};

use crypto::crl::current_epoch;
use crypto::identity::directory::{self, VerifiedDirectory};
use crypto::identity::{
    CERT_LEN, CertificateRef, CredentialError, CrlError, CrlState, Domain, MAX_CREDENTIAL_LEN,
    MAX_DIRECT_LEN, ParsedCredential, Principal, RootPin, Uid, VerifiedCredential, VerifiedCrl,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::blake3_hash;
use crypto::noise_ik as noise;

use super::{HEADER_LEN, MAX_PLAINTEXT, TAG_LEN, VaultError, open, zeroize_bytes};

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod provision;

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    Io(std::io::ErrorKind),
    Allocation,
    Vault(VaultError),
    Entry,
    Domain,
    Companion,
    Digest,
    Credential(CredentialError),
    IdentityMismatch,
    Crl(CrlError),
    Directory(directory::Error),
    DirectoryConflict,
    Name,
    Host(String),
    Locked,
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.kind())
    }
}

/// `users` and its detached signature are checked under the configured local root.
pub struct Unlock<'a> {
    pub path: &'a Path,
    pub passphrase: &'a [u8],
    pub user: &'a str,
    pub users: &'a [u8],
    pub signature: &'a [u8],
    pub now_unix: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirectoryStamp {
    pub sequence: u64,
    pub digest: [u8; 32],
}

/// Login receipt, not a live authorization decision.
#[derive(Debug, Eq, PartialEq)]
pub struct Identity {
    pub user: String,
    pub uid: Uid,
    pub leaf: CertificateRef,
    pub authority: Option<CertificateRef>,
    pub epoch: u16,
    pub crl_sequence: u64,
    pub directory: DirectoryStamp,
}

struct Secret {
    private: Box<[u8; 32]>,
    sign: Box<[u8; 32]>,
}

impl Secret {
    fn new() -> Self {
        Self { private: Box::new([0; 32]), sign: Box::new([0; 32]) }
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        zeroize_bytes(self.private.as_mut());
        zeroize_bytes(self.sign.as_mut());
    }
}

struct Entry<'a> {
    uid: Uid,
    leaf: CertificateRef,
    digest: &'a str,
    secret: Secret,
}

fn lower_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn parse_seed(secret: &mut [u8; 32], text: &str) -> Result<(), Error> {
    if !lower_hex(text) {
        return Err(Error::Entry);
    }
    for (i, byte) in secret.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).map_err(|_| Error::Entry)?;
    }
    if *secret == [0; 32] {
        return Err(Error::Entry);
    }
    Ok(())
}

impl<'a> Entry<'a> {
    fn parse(bytes: &'a [u8], domain: &str) -> Result<Self, Error> {
        let line = std::str::from_utf8(bytes).map_err(|_| Error::Entry)?;
        let mut fields = line
            .strip_prefix("key proto=mesh_id dom=")
            .and_then(|s| s.strip_suffix('\n'))
            .ok_or(Error::Entry)?
            .split(' ');
        if fields.next() != Some(domain) {
            return Err(Error::Domain);
        }
        let mut field =
            |prefix: &str| fields.next().and_then(|s| s.strip_prefix(prefix)).ok_or(Error::Entry);
        let uid = field("uid=")?.parse().map_err(|_| Error::Entry)?;
        let leaf = CertificateRef {
            domain: Domain::from_name(domain),
            issuer_id: field("issuer=")?.parse().map_err(|_| Error::Entry)?,
            serial: field("serial=")?.parse().map_err(|_| Error::Entry)?,
        };
        let digest = field("cred=")?;
        let seed = field("!priv=")?;
        let sign = field("!sign=")?;
        if fields.next().is_some() || !lower_hex(digest) {
            return Err(Error::Entry);
        }
        let mut secret = Secret::new();
        parse_seed(secret.private.as_mut(), seed)?;
        parse_seed(secret.sign.as_mut(), sign)?;
        if secret.private == secret.sign {
            return Err(Error::Entry);
        }
        Ok(Self { uid, leaf, digest, secret })
    }
}

/// File name relative to the vault's parent: lowercase hex BLAKE3 of the exact
/// canonical `R9CRED\0\0` credential bytes.
pub fn companion_basename(bytes: &[u8]) -> String {
    blake3_hash(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn read_exact_file(mut file: impl Read, head: &[u8], total: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(total).map_err(|_| Error::Allocation)?;
    bytes.extend_from_slice(head);
    bytes.resize(total, 0);
    file.read_exact(&mut bytes[head.len()..])?;
    if file.read(&mut [0])? != 0 {
        return Err(Error::Io(std::io::ErrorKind::InvalidData));
    }
    Ok(bytes)
}

fn read_vault(path: &Path) -> Result<Vec<u8>, Error> {
    let mut file = File::open(path)?;
    let mut head = [0; HEADER_LEN];
    file.read_exact(&mut head)?;
    let len = super::u32_at(&head, HEADER_LEN - 4) as usize;
    if len > MAX_PLAINTEXT {
        return Err(Error::Vault(VaultError::Format("ciphertext too large".into())));
    }
    read_exact_file(file, &head, HEADER_LEN + len + TAG_LEN)
}

fn read_companion(mut file: impl Read, digest: &str) -> Result<Vec<u8>, Error> {
    let mut head = [0; 16];
    file.read_exact(&mut head)?;
    let total = super::u32_at(&head, 8) as usize;
    let max = match head[12] {
        1 => MAX_DIRECT_LEN,
        2 => MAX_CREDENTIAL_LEN,
        _ => return Err(Error::Companion),
    };
    let min = head.len() + usize::from(head[12]) * (CERT_LEN + 32);
    if &head[..8] != b"R9CRED\0\0" || head[13..] != [0; 3] || !(min..=max).contains(&total) {
        return Err(Error::Companion);
    }
    let bytes = read_exact_file(file, &head, total)?;
    if companion_basename(&bytes) != digest {
        return Err(Error::Digest);
    }
    Ok(bytes)
}

struct Active {
    activation: Arc<()>,
    identity: Identity,
    secret: Secret,
    bytes: Vec<u8>,
    credential: ParsedCredential,
}

/// Pins one vault activation and gateway for a single outgoing exchange.
pub struct PendingDial {
    activation: Weak<()>,
    exchange: noise::Pending,
    gateway: ParsedCredential,
}

impl PendingDial {
    pub fn finish(
        self,
        vault: &LoginVault,
        psk: &[u8; 32],
        now: u64,
        reply: &[u8],
    ) -> Result<noise::Outcome, noise::Error> {
        let active = vault.active.as_ref().ok_or(noise::Error::Denied)?;
        if !self.activation.ptr_eq(&Arc::downgrade(&active.activation)) {
            return Err(noise::Error::Denied);
        }
        let client = vault.dial_client(active, &self.gateway, psk, now)?;
        self.exchange.finish(&client, now, reply)
    }
}

/// A single trusted local domain. Keep its floors across lock and replacement.
pub struct LoginVault {
    domain: String,
    root: RootPin,
    epoch_floor: u16,
    crl: CrlState,
    directory: Option<DirectoryStamp>,
    active: Option<Active>,
}

impl LoginVault {
    /// First CRL admission only. Supply the independently trusted pin and directory floor.
    pub fn new(
        domain: &str,
        root: RootPin,
        epoch_floor: u16,
        directory: Option<DirectoryStamp>,
    ) -> Result<Self, Error> {
        if domain.is_empty()
            || domain.len() > 255
            || !domain.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
            || Domain::from_name(domain) != root.domain
        {
            return Err(Error::Domain);
        }
        Ok(Self {
            domain: domain.into(),
            root,
            epoch_floor,
            crl: CrlState::default(),
            directory,
            active: None,
        })
    }

    /// Reverify the trusted last-accepted list on restart. Its floors apply even when stale.
    pub fn restore(
        domain: &str,
        root: RootPin,
        epoch_floor: u16,
        directory: Option<DirectoryStamp>,
        accepted_crl: &[u8],
        published_unix: u64,
    ) -> Result<Self, Error> {
        let mut vault = Self::new(domain, root, epoch_floor, directory)?;
        let list = VerifiedCrl::verify(accepted_crl, &root, published_unix).map_err(Error::Crl)?;
        vault.crl = CrlState::restore(list);
        Ok(vault)
    }

    /// Verify under this pin; use the original publication time, not cache read time.
    pub fn publish_crl(
        &mut self,
        bytes: &[u8],
        published_unix: u64,
        now_unix: u64,
    ) -> Result<(), Error> {
        let list = VerifiedCrl::verify(bytes, &self.root, published_unix).map_err(Error::Crl)?;
        self.crl.publish(list, now_unix).map_err(Error::Crl)?;
        Ok(())
    }

    fn verify<'a>(
        &self,
        credential: &'a ParsedCredential,
        secret: &Secret,
        now_unix: u64,
    ) -> Result<(VerifiedCredential<'a>, u16, u64), Error> {
        let crl = self.crl.fresh(now_unix).map_err(Error::Crl)?;
        let epoch = current_epoch(crl.fields().current_epoch, self.epoch_floor);
        let public = X25519.pubkey_from_secret(&secret.private);
        let verified =
            credential.verify(&self.root, &public, epoch, &crl).map_err(Error::Credential)?;
        let expected_sign = DalekEd25519.pubkey_from_seed(&secret.sign);
        if verified.leaf().fields.beacon_signing_pub() != Some(&expected_sign) {
            return Err(Error::Credential(CredentialError::KeyBinding));
        }
        Ok((verified, epoch, crl.fields().seq))
    }

    fn prepare(&self, request: Unlock<'_>) -> Result<Active, Error> {
        let sealed = read_vault(request.path)?;
        let plain = open(request.passphrase, &sealed).map_err(Error::Vault)?;
        let Entry { uid, leaf, digest, secret } = Entry::parse(plain.bytes(), &self.domain)?;
        let file = File::open(request.path.with_file_name(digest))?;
        let bytes = read_companion(file, digest)?;
        drop(plain);
        let credential = ParsedCredential::from_bytes(&bytes).map_err(Error::Credential)?;
        let (verified, epoch, crl_sequence) =
            self.verify(&credential, &secret, request.now_unix)?;
        if verified.principal() != Principal::User(self.root.domain, uid)
            || verified.leaf().fields.reference != leaf
        {
            return Err(Error::IdentityMismatch);
        }
        let dir = VerifiedDirectory::verify(
            request.signature,
            request.users,
            &self.root,
            self.directory.map_or(0, |d| d.sequence),
        )
        .map_err(Error::Directory)?;
        let directory = DirectoryStamp { sequence: dir.sequence(), digest: *dir.digest() };
        if self.directory.is_some_and(|d| d.sequence == directory.sequence && d != directory) {
            return Err(Error::DirectoryConflict);
        }
        if dir.user_name(uid) != Some(request.user) {
            return Err(Error::Name);
        }
        let identity = Identity {
            user: request.user.into(),
            uid,
            leaf,
            authority: verified.authority().map(|a| a.fields.reference),
            epoch,
            crl_sequence,
            directory,
        };
        Ok(Active { activation: Arc::new(()), identity, secret, bytes, credential })
    }

    /// Authenticate the vault and companion together, replacing the slot only on success.
    pub fn unlock(&mut self, request: Unlock<'_>) -> Result<&Identity, Error> {
        self.unlock_with(request, |_| Ok(()))
    }

    pub(crate) fn unlock_with(
        &mut self,
        request: Unlock<'_>,
        accept: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<&Identity, Error> {
        let next = self.prepare(request)?;
        accept(&next.identity.user).map_err(Error::Host)?;
        self.directory = Some(next.identity.directory);
        Ok(&self.active.insert(next).identity)
    }

    /// Recheck the resident key and complete chain against current revocations before use.
    pub fn verified(&self, now_unix: u64) -> Result<(&[u8], VerifiedCredential<'_>), Error> {
        let active = self.active.as_ref().ok_or(Error::Locked)?;
        let (verified, _, _) = self.verify(&active.credential, &active.secret, now_unix)?;
        Ok((&active.bytes, verified))
    }

    fn dial_client<'a>(
        &'a self,
        active: &'a Active,
        gateway: &ParsedCredential,
        psk: &'a [u8; 32],
        now: u64,
    ) -> Result<noise::Client<'a>, noise::Error> {
        let fresh = self.crl.fresh(now).map_err(noise::Error::Crl)?;
        let epoch = current_epoch(fresh.fields().current_epoch, self.epoch_floor);
        let server_pin = gateway.leaf().fields.static_x25519_pub;
        let node = gateway.verify(&self.root, &server_pin, epoch, &fresh)?;
        if !matches!(node.principal(), crypto::identity::Principal::Node(..)) {
            return Err(noise::Error::Denied);
        }
        Ok(noise::Client {
            local: noise::Local {
                secret: &active.secret.private,
                credential: &active.bytes,
                psk,
                trust: noise::Trust {
                    pin: &self.root,
                    crl: &self.crl,
                    epoch_floor: self.epoch_floor,
                },
            },
            server_pin,
            policy_domain: self.root.domain,
        })
    }

    /// Supply the gateway retained from trusted enrollment and fresh per-attempt randomness.
    pub fn begin_dial(
        &self,
        gateway: ParsedCredential,
        psk: &[u8; 32],
        now: u64,
        ephemeral: noise::Secret,
        salt: noise::Salt,
    ) -> Result<(PendingDial, Vec<u8>), noise::Error> {
        let active = self.active.as_ref().ok_or(noise::Error::Denied)?;
        let client = self.dial_client(active, &gateway, psk, now)?;
        let (exchange, message) = client.start(now, ephemeral, salt)?;
        let activation = Arc::downgrade(&active.activation);
        Ok((PendingDial { activation, exchange, gateway }, message))
    }

    pub fn lock(&mut self) {
        self.active = None;
    }
}

#[cfg(test)]
mod tests;
