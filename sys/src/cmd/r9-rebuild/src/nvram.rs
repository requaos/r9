#![forbid(unsafe_code)]

//! `r9nvram` vault records: the fixed 112-byte authenticated header, the
//! unreviewed memory-hard passphrase KDF, ChaCha20 + keyed BLAKE3 sealing, and
//! strictly authenticated unsealing.
//!
//! No function in this module reads `/dev/random`, opens a disk, or writes
//! `/mnt/factotum/ctl`.  Entropy is supplied through [`EntropySource`].

use std::fmt;

use crypto::kdf::{hkdf_expand, hkdf_extract};
use crypto::key::{Key, KeyCapability, ReadWrite, derive_labelled};
use r9_nixcfg::schema::UnlockPolicy;
use zeroize::Zeroizing;

pub const SLOT_A_OFFSET: u64 = 0x0000_0000;
pub const SLOT_B_OFFSET: u64 = 0x0020_0000;
pub const OPERATOR_SUBVAULT_REL_OFFSET: u64 = 0x0010_0000;
pub const HEADER_LEN: usize = 112;
pub const AAD_LEN: usize = 80;
pub const MAX_VAULT_PAYLOAD: usize = 65_536;
/// Upper bound on the host-model KDF allocation (production is 16 MiB).
pub const MAX_KDF_BYTES: usize = 64 * 1024 * 1024;

pub const MAGIC_PRIMARY: [u8; 8] = *b"R9NVRAM1";
pub const MAGIC_OPERATOR: [u8; 8] = *b"R9NVOPR1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VaultError {
    Io(String),
    CorruptOrUninitialized,
    AuthenticationFailed,
    PayloadTooLarge(usize),
    InvalidMagic,
    InvalidPolicy(u32),
    InvalidLength { expected: usize, found: usize },
    ReservedNonZero,
    EmptySecret,
    InvalidKdfParams(&'static str),
    Crypto(crypto::Error),
    EntropyExhausted,
    SequenceOverflow,
    ReadBackMismatch,
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "r9nvram I/O error: {message}"),
            Self::CorruptOrUninitialized => {
                write!(f, "r9nvram contains no valid authenticated vault record")
            }
            Self::AuthenticationFailed => {
                write!(f, "r9nvram Keyed BLAKE3 MAC verification failed")
            }
            Self::PayloadTooLarge(length) => {
                write!(f, "r9nvram payload ({length} bytes) is outside 1..=65536")
            }
            Self::InvalidMagic => write!(f, "r9nvram header has the wrong magic"),
            Self::InvalidPolicy(code) => write!(f, "r9nvram header has unknown policy code {code}"),
            Self::InvalidLength { expected, found } => {
                write!(f, "r9nvram length mismatch: expected {expected} bytes, found {found}")
            }
            Self::ReservedNonZero => write!(f, "r9nvram reserved header bytes are non-zero"),
            Self::EmptySecret => write!(f, "r9nvram unlock secret is empty"),
            Self::InvalidKdfParams(reason) => write!(f, "invalid r9nvram KDF parameters: {reason}"),
            Self::Crypto(error) => write!(f, "r9nvram crypto error: {error:?}"),
            Self::EntropyExhausted => write!(f, "r9nvram deterministic entropy exhausted"),
            Self::SequenceOverflow => write!(f, "r9nvram transaction sequence overflow"),
            Self::ReadBackMismatch => {
                write!(f, "r9nvram read-back did not match the sealed record")
            }
        }
    }
}

impl std::error::Error for VaultError {}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum VaultKind {
    PrimaryNodeKeys,
    OperatorAuthorityKeys,
}

impl VaultKind {
    pub fn magic(self) -> [u8; 8] {
        match self {
            Self::PrimaryNodeKeys => MAGIC_PRIMARY,
            Self::OperatorAuthorityKeys => MAGIC_OPERATOR,
        }
    }

    pub fn relative_offset(self) -> u64 {
        match self {
            Self::PrimaryNodeKeys => 0,
            Self::OperatorAuthorityKeys => OPERATOR_SUBVAULT_REL_OFFSET,
        }
    }

    fn domain_label(self) -> &'static [u8] {
        match self {
            Self::PrimaryNodeKeys => b"primary",
            Self::OperatorAuthorityKeys => b"operator",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VaultHeader {
    pub magic: [u8; 8],
    pub tx_seq: u64,
    pub policy_code: u32,
    pub ciphertext_len: u32,
    pub kdf_salt: [u8; 32],
    pub chacha_nonce: [u8; 12],
    pub reserved: [u8; 12],
    pub blake3_mac: [u8; 32],
}

impl VaultHeader {
    pub fn encode_aad(&self) -> [u8; AAD_LEN] {
        let mut aad = [0u8; AAD_LEN];
        aad[0..8].copy_from_slice(&self.magic);
        aad[8..16].copy_from_slice(&self.tx_seq.to_le_bytes());
        aad[16..20].copy_from_slice(&self.policy_code.to_le_bytes());
        aad[20..24].copy_from_slice(&self.ciphertext_len.to_le_bytes());
        aad[24..56].copy_from_slice(&self.kdf_salt);
        aad[56..68].copy_from_slice(&self.chacha_nonce);
        aad[68..80].copy_from_slice(&self.reserved);
        aad
    }

    pub fn encode_full(&self) -> [u8; HEADER_LEN] {
        let mut encoded = [0u8; HEADER_LEN];
        encoded[..AAD_LEN].copy_from_slice(&self.encode_aad());
        encoded[AAD_LEN..].copy_from_slice(&self.blake3_mac);
        encoded
    }

    pub fn decode(raw: &[u8; HEADER_LEN], expected_magic: [u8; 8]) -> Result<Self, VaultError> {
        if raw[0..8] != expected_magic {
            return Err(VaultError::InvalidMagic);
        }
        let tx_seq = u64_from(&raw[8..16]);
        let policy_code = u32_from(&raw[16..20]);
        policy_from_code(policy_code)?;
        let ciphertext_len = u32_from(&raw[20..24]);
        if ciphertext_len == 0 || ciphertext_len as usize > MAX_VAULT_PAYLOAD {
            return Err(VaultError::InvalidLength {
                expected: MAX_VAULT_PAYLOAD,
                found: ciphertext_len as usize,
            });
        }
        let mut kdf_salt = [0u8; 32];
        kdf_salt.copy_from_slice(&raw[24..56]);
        let mut chacha_nonce = [0u8; 12];
        chacha_nonce.copy_from_slice(&raw[56..68]);
        let mut reserved = [0u8; 12];
        reserved.copy_from_slice(&raw[68..80]);
        if reserved != [0u8; 12] {
            return Err(VaultError::ReservedNonZero);
        }
        let mut blake3_mac = [0u8; 32];
        blake3_mac.copy_from_slice(&raw[80..112]);
        Ok(Self {
            magic: expected_magic,
            tx_seq,
            policy_code,
            ciphertext_len,
            kdf_salt,
            chacha_nonce,
            reserved,
            blake3_mac,
        })
    }

    pub fn policy(&self) -> Result<UnlockPolicy, VaultError> {
        policy_from_code(self.policy_code)
    }
}

fn u32_from(bytes: &[u8]) -> u32 {
    let mut out = [0u8; 4];
    out.copy_from_slice(bytes);
    u32::from_le_bytes(out)
}

fn u64_from(bytes: &[u8]) -> u64 {
    let mut out = [0u8; 8];
    out.copy_from_slice(bytes);
    u64::from_le_bytes(out)
}

pub fn policy_to_code(policy: UnlockPolicy) -> u32 {
    match policy {
        UnlockPolicy::Passphrase => 1,
        UnlockPolicy::PlatformSeed => 2,
        UnlockPolicy::Ephemeral => 3,
        UnlockPolicy::DualOperator => 4,
    }
}

pub fn policy_from_code(code: u32) -> Result<UnlockPolicy, VaultError> {
    match code {
        1 => Ok(UnlockPolicy::Passphrase),
        2 => Ok(UnlockPolicy::PlatformSeed),
        3 => Ok(UnlockPolicy::Ephemeral),
        4 => Ok(UnlockPolicy::DualOperator),
        other => Err(VaultError::InvalidPolicy(other)),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KdfParams {
    pub memory_blocks: usize,
    pub passes: usize,
    pub block_len: usize,
    pub memory_hard: bool,
}

impl KdfParams {
    /// Production-shaped parameters.  The passphrase sponge is deliberately
    /// unreviewed for live-key use; see the module documentation.
    pub const fn production_for(policy: UnlockPolicy) -> Self {
        match policy {
            UnlockPolicy::Passphrase | UnlockPolicy::DualOperator => {
                Self { memory_blocks: 4096, passes: 3, block_len: 4096, memory_hard: true }
            }
            UnlockPolicy::PlatformSeed | UnlockPolicy::Ephemeral => {
                Self { memory_blocks: 0, passes: 0, block_len: 0, memory_hard: false }
            }
        }
    }

    /// Explicitly reduced work factor for deterministic host tests.
    pub const fn reduced_for_tests(policy: UnlockPolicy) -> Self {
        match policy {
            UnlockPolicy::Passphrase | UnlockPolicy::DualOperator => {
                Self { memory_blocks: 8, passes: 1, block_len: 4096, memory_hard: true }
            }
            UnlockPolicy::PlatformSeed | UnlockPolicy::Ephemeral => {
                Self { memory_blocks: 0, passes: 0, block_len: 0, memory_hard: false }
            }
        }
    }

    pub fn validate(&self) -> Result<(), VaultError> {
        if self.memory_hard {
            if self.memory_blocks == 0 || self.passes == 0 || self.block_len == 0 {
                return Err(VaultError::InvalidKdfParams(
                    "memory-hard parameters must be non-zero",
                ));
            }
            if self.passes > u32::MAX as usize || self.memory_blocks > u32::MAX as usize {
                return Err(VaultError::InvalidKdfParams(
                    "memory-hard parameters exceed 32-bit counters",
                ));
            }
            let _total = self
                .memory_blocks
                .checked_mul(self.block_len)
                .filter(|total| *total > 0 && *total <= MAX_KDF_BYTES)
                .ok_or(VaultError::InvalidKdfParams(
                    "memory-hard arena exceeds the 64 MiB host-model ceiling",
                ))?;
            Ok(())
        } else if self.memory_blocks == 0 && self.passes == 0 && self.block_len == 0 {
            Ok(())
        } else {
            Err(VaultError::InvalidKdfParams("non-memory-hard parameters must be zero"))
        }
    }
}

/// Supplies salt and nonce bytes.  The host-only crate has only deterministic
/// test entropy; no `/dev/random` or `#S` implementation exists here.
pub trait EntropySource {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), VaultError>;
}

#[derive(Clone, Debug)]
pub struct DeterministicEntropy {
    seed: Zeroizing<[u8; 32]>,
    counter: u64,
}

impl DeterministicEntropy {
    pub fn new(seed: [u8; 32]) -> Self {
        Self { seed: Zeroizing::new(seed), counter: 0 }
    }

    pub fn from_label(label: &[u8]) -> Self {
        Self::new(*blake3::hash(label).as_bytes())
    }

    pub fn counter(&self) -> u64 {
        self.counter
    }
}

impl EntropySource for DeterministicEntropy {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), VaultError> {
        let mut hasher = blake3::Hasher::new_keyed(&self.seed);
        hasher.update(b"r9 nvram deterministic entropy v1");
        hasher.update(&self.counter.to_le_bytes());
        hasher.finalize_xof().fill(out);
        self.counter = self.counter.checked_add(1).ok_or(VaultError::EntropyExhausted)?;
        Ok(())
    }
}

/// Derives the ChaCha20 and keyed-BLAKE3 capability without exposing key
/// bytes.  Domain separation covers the vault kind and unlock policy.
pub fn derive_vault_capability(
    kind: VaultKind,
    policy: UnlockPolicy,
    secret: &[u8],
    salt: &[u8; 32],
    params: &KdfParams,
) -> Result<KeyCapability<ReadWrite>, VaultError> {
    if secret.is_empty() {
        return Err(VaultError::EmptySecret);
    }
    params.validate()?;

    let mut master = Zeroizing::new([0u8; 32]);
    if params.memory_hard {
        derive_memory_hard(secret, salt, params, &mut master)?;
    } else {
        let prk = Zeroizing::new(hkdf_extract(salt, secret));
        hkdf_expand(&prk, b"r9 nvram platform-seed v1", &mut master[..])
            .map_err(VaultError::Crypto)?;
    }

    let root = Key::from_bytes(*master);
    let mut context = Zeroizing::new([0u8; 32]);
    let kind_label = kind.domain_label();
    let policy_label = policy.as_str().as_bytes();
    context[..kind_label.len()].copy_from_slice(kind_label);
    context[16..16 + policy_label.len()].copy_from_slice(policy_label);
    let cipher_key = derive_labelled(&root, b"r9 nvram chacha20 key v1", &context[..]);
    let mac_key = derive_labelled(&root, b"r9 nvram blake3 mac key v1", &context[..]);
    Ok(KeyCapability::new(cipher_key, mac_key))
}

fn derive_memory_hard(
    secret: &[u8],
    salt: &[u8; 32],
    params: &KdfParams,
    master: &mut [u8; 32],
) -> Result<(), VaultError> {
    let total = params
        .memory_blocks
        .checked_mul(params.block_len)
        .ok_or(VaultError::InvalidKdfParams("memory-hard arena size overflow"))?;
    let mut arena = Zeroizing::new(vec![0u8; total]);
    let arena = arena.as_mut_slice();
    let block_len = params.block_len;

    let mut init = blake3::Hasher::new_derive_key("r9 nvram kdf v1 expand");
    init.update(salt);
    init.update(&(params.memory_blocks as u64).to_le_bytes());
    init.update(&(params.passes as u64).to_le_bytes());
    init.update(&(params.block_len as u64).to_le_bytes());
    init.update(&(secret.len() as u64).to_le_bytes());
    init.update(secret);
    let mut xof = init.finalize_xof();
    for index in 0..params.memory_blocks {
        let start = index * block_len;
        xof.fill(&mut arena[start..start + block_len]);
    }

    for pass in 0..params.passes {
        for index in 0..params.memory_blocks {
            let previous = if index == 0 { params.memory_blocks - 1 } else { index - 1 };
            let previous_start = previous * block_len;
            let mut dependency = [0u8; 8];
            dependency.copy_from_slice(&arena[previous_start..previous_start + 8]);
            let peer = ((u64::from_le_bytes(dependency) as usize)
                ^ pass.wrapping_mul(1337).wrapping_add(index))
                % params.memory_blocks;

            let mut hasher = blake3::Hasher::new();
            hasher.update(&(pass as u32).to_le_bytes());
            hasher.update(&(index as u32).to_le_bytes());
            hasher.update(salt);
            hasher.update(&arena[previous_start..previous_start + block_len]);
            let peer_start = peer * block_len;
            hasher.update(&arena[peer_start..peer_start + block_len]);
            let start = index * block_len;
            hasher.finalize_xof().fill(&mut arena[start..start + block_len]);
        }
    }

    let last = (params.memory_blocks - 1) * block_len;
    let digest = blake3::hash(&arena[last..last + block_len]);
    master.copy_from_slice(digest.as_bytes());
    Ok(())
}

/// Seals a record with the production-shaped KDF parameters for `policy`.
pub fn seal_vault_record(
    kind: VaultKind,
    tx_seq: u64,
    policy: UnlockPolicy,
    secret: &[u8],
    salt: [u8; 32],
    nonce: [u8; 12],
    plaintext_ctl_lines: &[u8],
) -> Result<Vec<u8>, VaultError> {
    let params = KdfParams::production_for(policy);
    seal_vault_record_with_params(
        kind,
        tx_seq,
        policy,
        secret,
        salt,
        nonce,
        plaintext_ctl_lines,
        &params,
    )
}

/// Seals a record with explicit KDF parameters (the deterministic test path).
#[allow(clippy::too_many_arguments)]
pub fn seal_vault_record_with_params(
    kind: VaultKind,
    tx_seq: u64,
    policy: UnlockPolicy,
    secret: &[u8],
    salt: [u8; 32],
    nonce: [u8; 12],
    plaintext_ctl_lines: &[u8],
    params: &KdfParams,
) -> Result<Vec<u8>, VaultError> {
    if plaintext_ctl_lines.is_empty() || plaintext_ctl_lines.len() > MAX_VAULT_PAYLOAD {
        return Err(VaultError::PayloadTooLarge(plaintext_ctl_lines.len()));
    }
    let capability = derive_vault_capability(kind, policy, secret, &salt, params)?;

    let mut ciphertext = Zeroizing::new(plaintext_ctl_lines.to_vec());
    capability.apply_keystream(&nonce, 1, ciphertext.as_mut_slice()).map_err(VaultError::Crypto)?;

    let mut header = VaultHeader {
        magic: kind.magic(),
        tx_seq,
        policy_code: policy_to_code(policy),
        ciphertext_len: ciphertext.len() as u32,
        kdf_salt: salt,
        chacha_nonce: nonce,
        reserved: [0u8; 12],
        blake3_mac: [0u8; 32],
    };
    let aad = header.encode_aad();
    let mut mac_input = Zeroizing::new(Vec::with_capacity(AAD_LEN + ciphertext.len()));
    mac_input.extend_from_slice(&aad);
    mac_input.extend_from_slice(&ciphertext);
    header.blake3_mac = capability.seal(&mac_input);

    let mut record = Vec::with_capacity(HEADER_LEN + ciphertext.len());
    record.extend_from_slice(&header.encode_full());
    record.extend_from_slice(&ciphertext);
    Ok(record)
}

/// Unseals a record using production parameters selected by the header
/// policy.  Authentication happens before any plaintext is returned.
pub fn unseal_vault_record(
    kind: VaultKind,
    raw_record: &[u8],
    unlock_secret: &[u8],
) -> Result<(u64, Zeroizing<Vec<u8>>), VaultError> {
    unseal_impl(kind, raw_record, unlock_secret, None)
}

/// Unseals a record with explicit KDF parameters (the deterministic test path).
pub fn unseal_vault_record_with_params(
    kind: VaultKind,
    raw_record: &[u8],
    unlock_secret: &[u8],
    params: &KdfParams,
) -> Result<(u64, Zeroizing<Vec<u8>>), VaultError> {
    unseal_impl(kind, raw_record, unlock_secret, Some(params))
}

fn unseal_impl(
    kind: VaultKind,
    raw_record: &[u8],
    unlock_secret: &[u8],
    params: Option<&KdfParams>,
) -> Result<(u64, Zeroizing<Vec<u8>>), VaultError> {
    if raw_record.len() < HEADER_LEN {
        return Err(VaultError::InvalidLength { expected: HEADER_LEN, found: raw_record.len() });
    }
    let header_bytes: [u8; HEADER_LEN] =
        raw_record[..HEADER_LEN].try_into().expect("length checked");
    let header = VaultHeader::decode(&header_bytes, kind.magic())?;
    let total = HEADER_LEN
        .checked_add(header.ciphertext_len as usize)
        .ok_or(VaultError::InvalidLength { expected: HEADER_LEN, found: raw_record.len() })?;
    if raw_record.len() != total {
        return Err(VaultError::InvalidLength { expected: total, found: raw_record.len() });
    }
    let policy = header.policy()?;
    let production;
    let params = match params {
        Some(params) => params,
        None => {
            production = KdfParams::production_for(policy);
            &production
        }
    };
    let capability =
        derive_vault_capability(kind, policy, unlock_secret, &header.kdf_salt, params)?;

    let aad = header.encode_aad();
    let ciphertext = &raw_record[HEADER_LEN..];
    let mut mac_input = Zeroizing::new(Vec::with_capacity(AAD_LEN + ciphertext.len()));
    mac_input.extend_from_slice(&aad);
    mac_input.extend_from_slice(ciphertext);
    capability
        .verify(&mac_input, &header.blake3_mac)
        .map_err(|_| VaultError::AuthenticationFailed)?;

    let mut plaintext = Zeroizing::new(ciphertext.to_vec());
    capability
        .apply_keystream(&header.chacha_nonce, 1, plaintext.as_mut_slice())
        .map_err(VaultError::Crypto)?;
    Ok((header.tx_seq, plaintext))
}

/// A deterministic set of bytes for tests that need salt/nonce material.
pub fn deterministic_salt_nonce(seed: &[u8]) -> ([u8; 32], [u8; 12]) {
    let digest = blake3::hash(seed);
    let mut salt = [0u8; 32];
    salt.copy_from_slice(digest.as_bytes());
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&digest.as_bytes()[..12]);
    (salt, nonce)
}

/// Utility for tests and host orchestration: tracks offsets touched during a
/// commit without owning storage.
pub fn slot_offsets(kind: VaultKind) -> [u64; 2] {
    [SLOT_A_OFFSET + kind.relative_offset(), SLOT_B_OFFSET + kind.relative_offset()]
}
