//! Independently signed, fixed-width receipts. The verifier pins the witness outside the cache.

use super::*;
use crypto::cert::{DalekEd25519, Ed25519Verifier};
use crypto::identity::{AuthorityKey, Domain, IssuerId, KeyId};
#[cfg(feature = "host")]
use {crate::storage::WITNESS, crypto::cert::Ed25519Signer};

const MAGIC: &[u8; 8] = b"R9ACK002";
const LABEL: &[u8] = b"r9 publication witness v2\0";
const PAIR_LEN: usize = 66 + 16 + 96 + 4;
const BODY: usize = 8 + 34 + 1 + PAIR_LEN + 66 + 12 + 32 + 8;
pub const RECEIPT_LEN: usize = BODY + 64;

#[cfg(feature = "host")]
fn sign(checkpoint: Checkpoint, seed: &[u8; 32]) -> Result<Vec<u8>> {
    fn pin(out: &mut Vec<u8>, value: RootPin) {
        out.extend_from_slice(&value.domain.0);
        out.extend_from_slice(value.key.issuer_id.as_bytes());
        out.extend_from_slice(&value.key.kid.get().to_le_bytes());
        out.extend_from_slice(&value.key.ed25519_pub);
    }
    let mut out = Vec::with_capacity(RECEIPT_LEN);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&checkpoint.pins.count.to_le_bytes());
    out.extend_from_slice(&checkpoint.pins.digest);
    out.push(u8::from(checkpoint.pair.is_some()));
    if let Some(pair) = checkpoint.pair {
        pin(&mut out, pair.signer);
        out.extend_from_slice(&pair.directory_sequence.to_le_bytes());
        out.extend_from_slice(&pair.policy_sequence.to_le_bytes());
        out.extend_from_slice(&pair.signature_digest);
        out.extend_from_slice(&pair.users_digest);
        out.extend_from_slice(&pair.policy_digest);
        out.extend_from_slice(&pair.issued_epoch.to_le_bytes());
        out.extend_from_slice(&pair.min_valid_epoch.to_le_bytes());
    } else {
        out.extend_from_slice(&[0; PAIR_LEN]);
    }
    let crl = checkpoint.crl;
    pin(&mut out, crl.signer);
    out.extend_from_slice(&crl.fields.seq.to_le_bytes());
    out.extend_from_slice(&crl.fields.min_valid_epoch.to_le_bytes());
    out.extend_from_slice(&crl.fields.current_epoch.to_le_bytes());
    out.extend_from_slice(&crl.digest);
    out.extend_from_slice(&crl.published_unix.to_le_bytes());
    let public = DalekEd25519.pubkey_from_seed(seed);
    if *seed == [0; 32]
        || public == crl.signer.key.ed25519_pub
        || checkpoint.pair.is_some_and(|p| p.signer.key.ed25519_pub == public)
    {
        return Err(Error::Pin);
    }
    out.extend_from_slice(&DalekEd25519.sign(seed, LABEL, &blake3_hash(&out)));
    if verify_receipt(&out, &public)? != checkpoint {
        return Err(Error::Corrupt);
    }
    Ok(out)
}

/// Verify origin, not recency. Acquire over a trusted live channel or compare with an independent floor.
pub fn verify_receipt(bytes: &[u8], public: &[u8; 32]) -> Result<Checkpoint> {
    fn take<const N: usize>(src: &mut &[u8]) -> Result<[u8; N]> {
        let (v, rest) = src.split_first_chunk().ok_or(Error::Corrupt)?;
        *src = rest;
        Ok(*v)
    }
    fn pin(src: &mut &[u8]) -> Result<RootPin> {
        Ok(RootPin {
            domain: Domain(take(src)?),
            key: AuthorityKey {
                issuer_id: IssuerId::new(take(src)?).map_err(|_| Error::Pin)?,
                kid: KeyId::new(u16::from_le_bytes(take(src)?)).map_err(|_| Error::Pin)?,
                ed25519_pub: take(src)?,
            },
        })
    }
    if bytes.len() != RECEIPT_LEN
        || &bytes[..8] != MAGIC
        || *public == [0; 32]
        || !DalekEd25519.verify_strict(
            public,
            LABEL,
            &blake3_hash(&bytes[..BODY]),
            bytes[BODY..].try_into().unwrap(),
        )
    {
        return Err(Error::Unwitnessed);
    }
    let mut src = &bytes[8..BODY];
    let pins = PinHistory { count: u16::from_le_bytes(take(&mut src)?), digest: take(&mut src)? };
    let pair = match take::<1>(&mut src)? {
        [0] if take::<PAIR_LEN>(&mut src)? == [0; PAIR_LEN] => None,
        [1] => Some(PairFloor {
            signer: pin(&mut src)?,
            directory_sequence: u64::from_le_bytes(take(&mut src)?),
            policy_sequence: u64::from_le_bytes(take(&mut src)?),
            signature_digest: take(&mut src)?,
            users_digest: take(&mut src)?,
            policy_digest: take(&mut src)?,
            issued_epoch: u16::from_le_bytes(take(&mut src)?),
            min_valid_epoch: u16::from_le_bytes(take(&mut src)?),
        }),
        _ => return Err(Error::Corrupt),
    };
    let crl = CrlFloor {
        signer: pin(&mut src)?,
        fields: CrlFields {
            seq: u64::from_le_bytes(take(&mut src)?),
            min_valid_epoch: u16::from_le_bytes(take(&mut src)?),
            current_epoch: u16::from_le_bytes(take(&mut src)?),
        },
        digest: take(&mut src)?,
        published_unix: u64::from_le_bytes(take(&mut src)?),
    };
    if !src.is_empty()
        || pins.count == 0
        || crl.signer.key.ed25519_pub == *public
        || pair.is_some_and(|p| {
            p.signer.domain != crl.signer.domain || p.signer.key.ed25519_pub == *public
        })
    {
        return Err(Error::Pin);
    }
    Ok(Checkpoint { pins, pair, crl })
}

#[cfg(feature = "host")]
pub struct Witness {
    directory: Directory,
    public: [u8; 32],
    record: Digest,
    receipt: Vec<u8>,
    current: Checkpoint,
}

#[cfg(feature = "host")]
impl Witness {
    pub fn create(path: &Path, source: &Store, seed: &[u8; 32]) -> Result<Self> {
        let path = std::path::absolute(path)?;
        source.directory.separate_from(&path)?;
        let current = source.checkpoint()?;
        let receipt = sign(current, seed)?;
        let directory = Directory::acquire(&path, true)?;
        let record = directory.commit(WITNESS, None, 0, &receipt, RECEIPT_LEN)?;
        Ok(Self {
            directory,
            public: DalekEd25519.pubkey_from_seed(seed),
            record,
            receipt,
            current,
        })
    }

    pub fn open(path: &Path, public: [u8; 32], minimum: Checkpoint) -> Result<Self> {
        let directory = Directory::acquire(path, false)?;
        let record = directory.recover_receipt()?;
        let current = verify_receipt(&record.bytes, &public)?;
        current.check_successor(minimum)?;
        directory.finish(WITNESS, &record)?;
        Ok(Self { directory, public, record: record.digest, receipt: record.bytes, current })
    }

    pub fn receipt(&self) -> Result<&[u8]> {
        self.directory.check()?;
        self.directory.matches(WITNESS, self.record, RECEIPT_LEN)?;
        Ok(&self.receipt)
    }

    pub fn acknowledge(
        &mut self,
        expected: Checkpoint,
        source: &Store,
        seed: &[u8; 32],
    ) -> Result<&[u8]> {
        self.receipt()?;
        if expected != self.current || DalekEd25519.pubkey_from_seed(seed) != self.public {
            return Err(Error::Unwitnessed);
        }
        let next = source.checkpoint()?;
        next.check_successor(self.current)?;
        if next != self.current {
            let bytes = sign(next, seed)?;
            self.record =
                self.directory.commit(WITNESS, Some(self.record), 0, &bytes, RECEIPT_LEN)?;
            self.receipt = bytes;
            self.current = next;
        }
        self.receipt()
    }
}
