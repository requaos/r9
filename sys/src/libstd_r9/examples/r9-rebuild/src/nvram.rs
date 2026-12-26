#![forbid(unsafe_code)]

//! `r9nvram` vault records: the fixed 112-byte authenticated header, a
//! memory-hard passphrase KDF, RFC 8439 ChaCha20 + keyed BLAKE3 sealing
//! (zero Poly1305), and constant-time authenticated unsealing.
//!
//! No function in this module chooses entropy, opens a disk, or writes
//! `/mnt/factotum/ctl`.  Entropy is supplied through [`EntropySource`] and
//! storage through [`BlockStore`].

use std::collections::BTreeSet;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crypto::kdf::{hkdf_expand, hkdf_extract};
use crypto::key::{Key, KeyCapability, ReadWrite, derive_labelled};
use crypto::mac::{Blake3, blake3_hash, blake3_keyed};
use r9_nixcfg::schema::UnlockPolicy;
use zeroize::Zeroizing;

pub const SLOT_A_OFFSET: u64 = 0x0000_0000;
pub const SLOT_B_OFFSET: u64 = 0x0020_0000;
pub const OPERATOR_SUBVAULT_REL_OFFSET: u64 = 0x0010_0000;
/// The complete persistent r9nvram region: both A/B slots, the operator
/// sub-vault, and all trailing ciphertext.  Factory reset zeros every byte.
pub const NVRAM_REGION_LEN: u64 = 4 * 1024 * 1024;
pub const HEADER_LEN: usize = 112;
pub const AAD_LEN: usize = 80;
pub const MAX_VAULT_PAYLOAD: usize = 65_536;
/// Defensive ceiling on the KDF allocation (production is 16 MiB).
pub const MAX_KDF_BYTES: usize = 64 * 1024 * 1024;

pub const MAGIC_PRIMARY: [u8; 8] = *b"R9NVRAM1";
pub const MAGIC_OPERATOR: [u8; 8] = *b"R9NVOPR1";

/// The authenticated `(tx_seq, plaintext)` pair returned by an unseal.
pub type UnsealedVault = (u64, Zeroizing<Vec<u8>>);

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
    /// Production work factors: a 16 MiB arena and three mixing passes for
    /// human passphrases, an HKDF expansion for hardware seeds.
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
                    "memory-hard arena exceeds the 64 MiB ceiling",
                ))?;
            Ok(())
        } else if self.memory_blocks == 0 && self.passes == 0 && self.block_len == 0 {
            Ok(())
        } else {
            Err(VaultError::InvalidKdfParams("non-memory-hard parameters must be zero"))
        }
    }
}

/// Supplies salt and nonce bytes.  Live sealing uses [`DevRandomEntropy`];
/// host tests use [`DeterministicEntropy`] for reproducible records.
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
        Self::new(blake3_hash(label))
    }

    pub fn counter(&self) -> u64 {
        self.counter
    }
}

impl EntropySource for DeterministicEntropy {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), VaultError> {
        let mut offset = 0;
        let mut block = 0u64;
        while offset < out.len() {
            let mut hasher = Blake3::new_keyed(&self.seed);
            hasher.update(b"r9 nvram deterministic entropy v1");
            hasher.update(&self.counter.to_le_bytes());
            hasher.update(&block.to_le_bytes());
            let digest = hasher.finalize();
            let take = (out.len() - offset).min(digest.len());
            out[offset..offset + take].copy_from_slice(&digest[..take]);
            offset += take;
            block += 1;
        }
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
    let seed = derive_arena_seed(secret, salt);

    for index in 0..params.memory_blocks {
        let start = index * block_len;
        fill_block(&seed, b"r9 nvram kdf expand v1", index as u64, &mut arena[start..start + block_len]);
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

            let mut hasher = Blake3::new_keyed(&seed);
            hasher.update(b"r9 nvram kdf mix v1");
            hasher.update(&(pass as u32).to_le_bytes());
            hasher.update(&(index as u32).to_le_bytes());
            hasher.update(salt);
            hasher.update(&arena[previous_start..previous_start + block_len]);
            let peer_start = peer * block_len;
            hasher.update(&arena[peer_start..peer_start + block_len]);
            let digest = hasher.finalize();

            let start = index * block_len;
            fill_block(&digest, b"r9 nvram kdf block v1", index as u64, &mut arena[start..start + block_len]);
        }
    }

    let last = (params.memory_blocks - 1) * block_len;
    master.copy_from_slice(&blake3_keyed(&seed, &arena[last..last + block_len]));
    Ok(())
}

fn derive_arena_seed(secret: &[u8], salt: &[u8; 32]) -> [u8; 32] {
    let mut hasher = Blake3::new();
    hasher.update(b"r9 nvram arena seed v1");
    hasher.update(salt);
    hasher.update(&(secret.len() as u64).to_le_bytes());
    hasher.update(secret);
    hasher.finalize()
}

fn fill_block(key: &[u8; 32], label: &[u8], index: u64, block: &mut [u8]) {
    for (chunk_index, chunk) in block.chunks_mut(32).enumerate() {
        let mut hasher = Blake3::new_keyed(key);
        hasher.update(label);
        hasher.update(&index.to_le_bytes());
        hasher.update(&(chunk_index as u64).to_le_bytes());
        let digest = hasher.finalize();
        chunk.copy_from_slice(&digest[..chunk.len()]);
    }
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
) -> Result<UnsealedVault, VaultError> {
    unseal_impl(kind, raw_record, unlock_secret, None)
}

/// Unseals a record with explicit KDF parameters (the deterministic test path).
pub fn unseal_vault_record_with_params(
    kind: VaultKind,
    raw_record: &[u8],
    unlock_secret: &[u8],
    params: &KdfParams,
) -> Result<UnsealedVault, VaultError> {
    unseal_impl(kind, raw_record, unlock_secret, Some(params))
}

fn unseal_impl(
    kind: VaultKind,
    raw_record: &[u8],
    unlock_secret: &[u8],
    params: Option<&KdfParams>,
) -> Result<UnsealedVault, VaultError> {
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
    let digest = blake3_hash(seed);
    let mut salt = [0u8; 32];
    salt.copy_from_slice(&digest);
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&digest[..12]);
    (salt, nonce)
}

/// Utility for tests and host orchestration: tracks offsets touched during a
/// commit without owning storage.
pub fn slot_offsets(kind: VaultKind) -> [u64; 2] {
    [SLOT_A_OFFSET + kind.relative_offset(), SLOT_B_OFFSET + kind.relative_offset()]
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum VaultSlot {
    A,
    B,
}

impl VaultSlot {
    pub fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

pub fn slot_offset(kind: VaultKind, slot: VaultSlot) -> u64 {
    let base = match slot {
        VaultSlot::A => SLOT_A_OFFSET,
        VaultSlot::B => SLOT_B_OFFSET,
    };
    base + kind.relative_offset()
}

/// Minimal block-storage surface used by the A/B transaction model.  Real
/// disks, `#S`, and Plan 9 files are deliberately absent.
pub trait BlockStore {
    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> Result<(), VaultError>;
    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), VaultError>;
    fn sync(&mut self) -> Result<(), VaultError>;
}

/// Fault-injecting in-memory block store.
#[derive(Clone, Debug)]
pub struct MemoryBlockStore {
    data: Vec<u8>,
    fail_reads: BTreeSet<u64>,
    fail_writes: BTreeSet<u64>,
    corrupt_writes: BTreeSet<u64>,
    fail_next_sync: bool,
}

impl MemoryBlockStore {
    pub fn new(size: usize) -> Self {
        Self {
            data: vec![0u8; size],
            fail_reads: BTreeSet::new(),
            fail_writes: BTreeSet::new(),
            corrupt_writes: BTreeSet::new(),
            fail_next_sync: false,
        }
    }

    pub fn from_bytes(data: Vec<u8>) -> Self {
        Self {
            data,
            fail_reads: BTreeSet::new(),
            fail_writes: BTreeSet::new(),
            corrupt_writes: BTreeSet::new(),
            fail_next_sync: false,
        }
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn inject_read_failure(&mut self, offset: u64) {
        self.fail_reads.insert(offset);
    }

    pub fn inject_write_failure(&mut self, offset: u64) {
        self.fail_writes.insert(offset);
    }

    pub fn inject_sync_failure(&mut self) {
        self.fail_next_sync = true;
    }

    pub fn inject_readback_corruption(&mut self, offset: u64) {
        self.corrupt_writes.insert(offset);
    }

    fn bounds(&self, offset: u64, length: usize) -> Result<usize, VaultError> {
        let start = usize::try_from(offset)
            .map_err(|_| VaultError::Io("offset does not fit usize".to_owned()))?;
        let end = start
            .checked_add(length)
            .ok_or_else(|| VaultError::Io("offset + length overflow".to_owned()))?;
        if end > self.data.len() {
            return Err(VaultError::Io(format!(
                "block store access [{start}..{end}) exceeds {} bytes",
                self.data.len()
            )));
        }
        Ok(start)
    }
}

impl Default for MemoryBlockStore {
    fn default() -> Self {
        Self::new(4 * 1024 * 1024)
    }
}

impl BlockStore for MemoryBlockStore {
    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> Result<(), VaultError> {
        if self.fail_reads.remove(&offset) {
            return Err(VaultError::Io(format!("injected read failure at {offset}")));
        }
        let start = self.bounds(offset, out.len())?;
        out.copy_from_slice(&self.data[start..start + out.len()]);
        Ok(())
    }

    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), VaultError> {
        if self.fail_writes.remove(&offset) {
            return Err(VaultError::Io(format!("injected write failure at {offset}")));
        }
        let start = self.bounds(offset, data.len())?;
        self.data[start..start + data.len()].copy_from_slice(data);
        if data.is_empty() {
            return Ok(());
        }
        if self.corrupt_writes.remove(&offset) {
            self.data[start] ^= 0xff;
        }
        Ok(())
    }

    fn sync(&mut self) -> Result<(), VaultError> {
        if self.fail_next_sync {
            self.fail_next_sync = false;
            return Err(VaultError::Io("injected sync failure".to_owned()));
        }
        Ok(())
    }
}

fn read_slot_record(
    store: &mut dyn BlockStore,
    kind: VaultKind,
    slot: VaultSlot,
) -> Result<Option<(VaultHeader, Vec<u8>)>, VaultError> {
    let offset = slot_offset(kind, slot);
    let mut raw_header = [0u8; HEADER_LEN];
    store.read_at(offset, &mut raw_header)?;
    if raw_header.iter().all(|byte| *byte == 0) {
        return Ok(None);
    }
    let header = match VaultHeader::decode(&raw_header, kind.magic()) {
        Ok(header) => header,
        Err(_) => return Ok(None),
    };
    let total = HEADER_LEN + header.ciphertext_len as usize;
    let mut record = vec![0u8; total];
    record[..HEADER_LEN].copy_from_slice(&raw_header);
    store.read_at(offset + HEADER_LEN as u64, &mut record[HEADER_LEN..])?;
    Ok(Some((header, record)))
}

/// Reports the structurally valid sequence stored in one slot without
/// authenticating it.  Useful for deterministic commit-order assertions.
pub fn slot_sequence(
    store: &mut dyn BlockStore,
    kind: VaultKind,
    slot: VaultSlot,
) -> Result<Option<u64>, VaultError> {
    Ok(read_slot_record(store, kind, slot)?.map(|(header, _)| header.tx_seq))
}

struct SelectedVault {
    slot: VaultSlot,
    seq: u64,
    plaintext: Zeroizing<Vec<u8>>,
}

fn try_slot(
    store: &mut dyn BlockStore,
    kind: VaultKind,
    slot: VaultSlot,
    secret: &[u8],
    params: Option<&KdfParams>,
) -> Result<Option<UnsealedVault>, VaultError> {
    let Some((header, record)) = read_slot_record(store, kind, slot)? else {
        return Ok(None);
    };
    let policy = header.policy()?;
    let production;
    let params = match params {
        Some(params) => params,
        None => {
            production = KdfParams::production_for(policy);
            &production
        }
    };
    match unseal_impl(kind, &record, secret, Some(params)) {
        Ok(result) => Ok(Some(result)),
        Err(VaultError::AuthenticationFailed) => Err(VaultError::AuthenticationFailed),
        Err(VaultError::InvalidMagic)
        | Err(VaultError::InvalidPolicy(_))
        | Err(VaultError::InvalidLength { .. })
        | Err(VaultError::ReservedNonZero)
        | Err(VaultError::CorruptOrUninitialized) => Ok(None),
        Err(error) => Err(error),
    }
}

fn select_latest(
    store: &mut dyn BlockStore,
    kind: VaultKind,
    secret: &[u8],
    params: Option<&KdfParams>,
) -> Result<Option<SelectedVault>, VaultError> {
    let mut candidates = Vec::new();
    let mut first_error: Option<VaultError> = None;
    let mut authentication_failed = false;

    for slot in [VaultSlot::A, VaultSlot::B] {
        match try_slot(store, kind, slot, secret, params) {
            Ok(Some((seq, plaintext))) => {
                candidates.push(SelectedVault { slot, seq, plaintext });
            }
            Ok(None) => {}
            Err(VaultError::AuthenticationFailed) => authentication_failed = true,
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }

    if candidates.is_empty() {
        if authentication_failed {
            return Err(VaultError::AuthenticationFailed);
        }
        if let Some(error) = first_error {
            return Err(error);
        }
        return Ok(None);
    }

    // Highest sequence wins; on a tie the later slot (B) is preferred,
    // matching the documented newest-slot ordering.
    candidates
        .sort_by(|left, right| left.seq.cmp(&right.seq).then_with(|| left.slot.cmp(&right.slot)));
    Ok(candidates.pop())
}

/// Reads and authenticates the newest valid record.  Production parameters
/// are selected from the header policy.
pub fn read_latest_vault_record(
    store: &mut dyn BlockStore,
    kind: VaultKind,
    secret: &[u8],
) -> Result<UnsealedVault, VaultError> {
    match select_latest(store, kind, secret, None)? {
        Some(selected) => Ok((selected.seq, selected.plaintext)),
        None => Err(VaultError::CorruptOrUninitialized),
    }
}

/// Reads and authenticates the newest valid record with explicit test KDF
/// parameters.
pub fn read_latest_vault_record_with_params(
    store: &mut dyn BlockStore,
    kind: VaultKind,
    secret: &[u8],
    params: &KdfParams,
) -> Result<UnsealedVault, VaultError> {
    match select_latest(store, kind, secret, Some(params))? {
        Some(selected) => Ok((selected.seq, selected.plaintext)),
        None => Err(VaultError::CorruptOrUninitialized),
    }
}

fn store_is_pristine(store: &mut dyn BlockStore, kind: VaultKind) -> Result<bool, VaultError> {
    for slot in [VaultSlot::A, VaultSlot::B] {
        let mut raw = [0u8; HEADER_LEN];
        store.read_at(slot_offset(kind, slot), &mut raw)?;
        if raw.iter().any(|byte| *byte != 0) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Commits a new record to the inactive/older slot, syncs, and verifies the
/// read-back.  On a post-write failure the target slot is restored where
/// possible; the newest valid record always remains in the other slot.
#[allow(clippy::too_many_arguments)]
pub fn commit_vault_record(
    store: &mut dyn BlockStore,
    kind: VaultKind,
    policy: UnlockPolicy,
    secret: &[u8],
    plaintext: &[u8],
    entropy: &mut dyn EntropySource,
    params: &KdfParams,
) -> Result<u64, VaultError> {
    if plaintext.is_empty() || plaintext.len() > MAX_VAULT_PAYLOAD {
        return Err(VaultError::PayloadTooLarge(plaintext.len()));
    }

    let latest = select_latest(store, kind, secret, Some(params))?;
    let (target_slot, next_seq) = match latest {
        Some(selected) => (
            selected.slot.other(),
            selected.seq.checked_add(1).ok_or(VaultError::SequenceOverflow)?,
        ),
        None => {
            if !store_is_pristine(store, kind)? {
                return Err(VaultError::CorruptOrUninitialized);
            }
            (VaultSlot::A, 1)
        }
    };

    let mut material = Zeroizing::new([0u8; 44]);
    entropy.fill(&mut material[..])?;
    let mut salt = [0u8; 32];
    salt.copy_from_slice(&material[..32]);
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&material[32..]);

    let sealed = seal_vault_record_with_params(
        kind, next_seq, policy, secret, salt, nonce, plaintext, params,
    )?;
    let offset = slot_offset(kind, target_slot);

    let mut backup = vec![0u8; sealed.len()];
    let had_backup = store.read_at(offset, &mut backup).is_ok();

    let result = (|| {
        store.write_at(offset, &sealed)?;
        store.sync()?;
        let mut readback = vec![0u8; sealed.len()];
        store.read_at(offset, &mut readback)?;
        if readback != sealed {
            return Err(VaultError::ReadBackMismatch);
        }
        Ok(())
    })();

    if let Err(error) = result {
        if had_backup {
            let _ = store.write_at(offset, &backup);
            let _ = store.sync();
        }
        return Err(error);
    }
    Ok(next_seq)
}

/// Zeros a byte region of a block store, syncs it, and verifies the
/// read-back is all zero.  Used for the complete NVRAM erasure before any
/// factory-reset state is seeded.
pub fn erase_region(
    store: &mut dyn BlockStore,
    offset: u64,
    len: u64,
) -> Result<(), VaultError> {
    const CHUNK: usize = 64 * 1024;
    let zeros = vec![0u8; CHUNK];
    let mut done = 0u64;
    while done < len {
        let want = usize::try_from((len - done).min(CHUNK as u64))
            .map_err(|_| VaultError::Io("erase length does not fit usize".to_owned()))?;
        store.write_at(offset + done, &zeros[..want])?;
        done += want as u64;
    }
    store.sync()?;
    let mut verify = vec![0u8; CHUNK];
    let mut checked = 0u64;
    while checked < len {
        let want = usize::try_from((len - checked).min(CHUNK as u64))
            .map_err(|_| VaultError::Io("erase length does not fit usize".to_owned()))?;
        store.read_at(offset + checked, &mut verify[..want])?;
        if verify[..want].iter().any(|byte| *byte != 0) {
            return Err(VaultError::ReadBackMismatch);
        }
        checked += want as u64;
    }
    Ok(())
}

/// Erases the entire 4 MiB r9nvram region: primary A/B slots, operator
/// sub-vault A/B slots, and every trailing ciphertext byte.
pub fn erase_nvram(store: &mut dyn BlockStore) -> Result<(), VaultError> {
    erase_region(store, 0, NVRAM_REGION_LEN)
}

/// Erases the complete r9nvram region of a file or device path.
pub fn erase_nvram_file(path: &str) -> Result<(), VaultError> {
    let mut store = FileBlockStore::open(path)?;
    let len = store.file_len()?;
    if len < NVRAM_REGION_LEN {
        return Err(VaultError::InvalidLength {
            expected: NVRAM_REGION_LEN as usize,
            found: len as usize,
        });
    }
    erase_nvram(&mut store)
}

/// `/dev/random`-backed entropy for live sealing.  Tests use
/// [`DeterministicEntropy`] so every byte is reproducible.
#[derive(Copy, Clone, Debug, Default)]
pub struct DevRandomEntropy;

impl EntropySource for DevRandomEntropy {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), VaultError> {
        // Before init binds #c on /dev (the bootstrap's install), /dev/random
        // is absent; the kernel device name is reachable directly.
        let path = if std::path::Path::new("/dev/random").exists() {
            "/dev/random"
        } else {
            "#c/random"
        };
        let mut file = File::open(path).map_err(|e| VaultError::Io(format!("{path}: {e}")))?;
        file.read_exact(out).map_err(|e| VaultError::Io(format!("{path}: {e}")))
    }
}

/// The 4 MiB `r9nvram` partition as an ordinary read/write file or device.
#[derive(Debug)]
pub struct FileBlockStore {
    file: File,
}

impl FileBlockStore {
    pub fn open(path: &str) -> Result<Self, VaultError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| VaultError::Io(format!("{path}: {e}")))?;
        Ok(Self { file })
    }

    pub fn file_len(&self) -> Result<u64, VaultError> {
        self.file.metadata().map(|meta| meta.len()).map_err(|e| VaultError::Io(e.to_string()))
    }
}

impl BlockStore for FileBlockStore {
    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> Result<(), VaultError> {
        self.file
            .seek(SeekFrom::Start(offset))
            .map_err(|e| VaultError::Io(e.to_string()))?;
        self.file.read_exact(out).map_err(|e| VaultError::Io(e.to_string()))
    }

    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), VaultError> {
        self.file
            .seek(SeekFrom::Start(offset))
            .map_err(|e| VaultError::Io(e.to_string()))?;
        self.file.write_all(data).map_err(|e| VaultError::Io(e.to_string()))
    }

    fn sync(&mut self) -> Result<(), VaultError> {
        self.file.sync_all().map_err(|e| VaultError::Io(e.to_string()))
    }
}

// ---- live boot hardening, console passphrase, platform seed, factotum ----

/// Pins this process's pages against swap and blocks `/proc/<pid>/mem`
/// reads.  The kernel takes one ctl verb per write.
pub fn harden_process_memory() -> io::Result<()> {
    let path = format!("/proc/{}/ctl", std::process::id());
    match harden_process_memory_at(&path) {
        Ok(()) => Ok(()),
        // Host tests and non-r9 builds have no procfs; hardening is a
        // no-op there.  On r9 the write itself must succeed.
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// [`harden_process_memory`] against an explicit ctl path (host tests).
pub fn harden_process_memory_at(ctl_path: &str) -> io::Result<()> {
    let mut ctl = OpenOptions::new().write(true).open(ctl_path)?;
    ctl.write_all(b"noswap\n")?;
    ctl.flush()?;
    ctl.write_all(b"private\n")?;
    ctl.flush()
}

/// Reads a passphrase from the console with `rawon` on `/dev/consctl`:
/// characters are not echoed; Backspace/DEL edits; newline ends the line.
pub fn prompt_console_passphrase(prompt: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    // Before init's newns binds #c on /dev (the bootstrap's `install`), the
    // console is reached through the kernel device name directly.
    let (cons_path, ctl_path) = if std::path::Path::new("/dev/cons").exists() {
        ("/dev/cons", "/dev/consctl")
    } else {
        ("#c/cons", "#c/consctl")
    };
    let cons = OpenOptions::new()
        .read(true)
        .write(true)
        .open(cons_path)
        .map_err(|e| format!("open {cons_path}: {e}"))?;
    let mut input = &cons;
    let mut output = cons
        .try_clone()
        .map_err(|e| format!("clone {cons_path}: {e}"))?;
    let mut ctl = OpenOptions::new().write(true).open(ctl_path).ok();
    prompt_console_passphrase_io(
        prompt,
        &mut input,
        &mut output,
        ctl.as_mut().map(|c| c as &mut dyn Write),
    )
}

/// The console read loop with explicit streams (tests drive it in memory).
pub fn prompt_console_passphrase_io<R: Read + ?Sized, W: Write + ?Sized>(
    prompt: &str,
    cons_in: &mut R,
    cons_out: &mut W,
    ctl: Option<&mut dyn Write>,
) -> Result<Zeroizing<Vec<u8>>, String> {
    let mut ctl = ctl;
    if let Some(ref mut c) = ctl {
        let _ = c.write_all(b"rawon");
        let _ = c.flush();
    }
    let _ = cons_out.write_all(prompt.as_bytes());
    let _ = cons_out.flush();
    let mut pass = Zeroizing::new(Vec::new());
    let mut byte = [0u8; 1];
    loop {
        match cons_in.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => match byte[0] {
                b'\n' | b'\r' => break,
                0x08 | 0x7f => {
                    pass.pop();
                }
                c if c >= 0x20 => pass.push(c),
                _ => {}
            },
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                if let Some(ref mut c) = ctl {
                    let _ = c.write_all(b"rawoff");
                    let _ = c.flush();
                }
                return Err(format!("read /dev/cons: {e}"));
            }
        }
    }
    let _ = cons_out.write_all(b"\n");
    let _ = cons_out.flush();
    if let Some(ref mut c) = ctl {
        let _ = c.write_all(b"rawoff");
        let _ = c.flush();
    }
    Ok(pass)
}

/// Reads the 32-byte platform seed from `path` (normally `/dev/platformseed`).
pub fn read_platform_seed_from(path: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    let seed = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    if seed.len() != 32 {
        return Err(format!("{path}: expected 32 bytes, got {}", seed.len()));
    }
    Ok(Zeroizing::new(seed))
}

/// Candidate paths for the hardware platform seed under `root`: host test
/// roots read `<root>/dev/platformseed`; the live root first tries the root
/// image's staged file through the `/root` mount (still visible after init
/// newns binds `#c` on `/dev`), then `/dev/platformseed`, then the kernel's
/// `#c/platformseed` (visible before init newns when a root-disk `/dev`
/// shadows the boot device bind).
pub fn platform_seed_candidates(root: &Path) -> Vec<String> {
    if root == Path::new("/") {
        vec![
            "/root/dev/platformseed".to_owned(),
            "/dev/platformseed".to_owned(),
            "#c/platformseed".to_owned(),
        ]
    } else {
        vec![root.join("dev/platformseed").to_string_lossy().into_owned()]
    }
}

/// Reads a 32-byte platform seed from the first candidate that yields exactly
/// 32 bytes.
pub fn read_platform_seed_from_candidates(candidates: &[String]) -> Option<[u8; 32]> {
    for candidate in candidates {
        let Ok(seed) = std::fs::read(candidate) else { continue };
        if seed.len() != 32 {
            continue;
        }
        let mut out = [0u8; 32];
        out.copy_from_slice(&seed);
        return Some(out);
    }
    None
}

/// Reads the 32-byte platform seed for `root`, applying the live-root
/// `/dev/platformseed` -> `#c/platformseed` fallback.
pub fn read_platform_seed_for_root(root: &Path) -> Option<[u8; 32]> {
    read_platform_seed_from_candidates(&platform_seed_candidates(root))
}

/// The boot unlock secret under `policy`: the hardware platform seed for
/// `platform-seed`, the console passphrase otherwise.
pub fn read_boot_unlock_secret(policy: UnlockPolicy) -> Result<Zeroizing<Vec<u8>>, String> {
    if policy == UnlockPolicy::PlatformSeed {
        let candidates = platform_seed_candidates(Path::new("/"));
        return read_platform_seed_from_candidates(&candidates)
            .map(|seed| Zeroizing::new(seed.to_vec()))
            .ok_or_else(|| format!("{}: expected a 32-byte platform seed", candidates.join(" or ")));
    }
    read_boot_unlock_secret_from(policy, "/dev/platformseed", || {
        prompt_console_passphrase("r9nvram Boot Passphrase: ").map(|p| p.to_vec())
    })
}

/// [`read_boot_unlock_secret`] with the seed path and prompt made explicit.
pub fn read_boot_unlock_secret_from(
    policy: UnlockPolicy,
    platform_seed_path: &str,
    prompt: impl FnOnce() -> Result<Vec<u8>, String>,
) -> Result<Zeroizing<Vec<u8>>, String> {
    match policy {
        UnlockPolicy::PlatformSeed => read_platform_seed_from(platform_seed_path),
        UnlockPolicy::Passphrase | UnlockPolicy::DualOperator | UnlockPolicy::Ephemeral => {
            prompt().map(Zeroizing::new)
        }
    }
}

/// Writes each `key proto=...` line individually into the factotum ctl at
/// `ctl_path` (`/mnt/factotum/ctl` live); blank lines and `#` comments are
/// skipped.  Each line is its own write because ctl refuses multiline writes.
pub fn inject_into_factotum(ctl_path: &str, ctl_lines: &[u8]) -> Result<(), VaultError> {
    let mut ctl = OpenOptions::new()
        .write(true)
        .open(ctl_path)
        .map_err(|e| VaultError::Io(format!("{ctl_path}: {e}")))?;
    for line in ctl_lines.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        let mut single = Zeroizing::new(Vec::with_capacity(line.len() + 1));
        single.extend_from_slice(line);
        single.push(b'\n');
        ctl.write_all(&single)
            .map_err(|e| VaultError::Io(format!("factotum ctl write: {e}")))?;
    }
    ctl.flush().map_err(|e| VaultError::Io(format!("factotum ctl flush: {e}")))
}

/// Unseals the newest authenticated record from `partition_path` with the
/// production KDF parameters named by its header policy, and feeds its
/// `key` lines into `/mnt/factotum/ctl`.
pub fn unlock_nvram_into_factotum(
    partition_path: &str,
    kind: VaultKind,
    unlock_secret: &[u8],
) -> Result<u64, VaultError> {
    let mut store = FileBlockStore::open(partition_path)?;
    let (seq, plaintext) = read_latest_vault_record(&mut store, kind, unlock_secret)?;
    inject_into_factotum("/mnt/factotum/ctl", &plaintext)?;
    Ok(seq)
}

/// [`unlock_nvram_into_factotum`] with an explicit ctl path and KDF
/// parameters (host tests with the reduced work factor).
pub fn unlock_nvram_into_factotum_at(
    partition_path: &str,
    kind: VaultKind,
    unlock_secret: &[u8],
    ctl_path: &str,
    params: &KdfParams,
) -> Result<u64, VaultError> {
    let mut store = FileBlockStore::open(partition_path)?;
    let (seq, plaintext) =
        read_latest_vault_record_with_params(&mut store, kind, unlock_secret, params)?;
    inject_into_factotum(ctl_path, &plaintext)?;
    Ok(seq)
}
