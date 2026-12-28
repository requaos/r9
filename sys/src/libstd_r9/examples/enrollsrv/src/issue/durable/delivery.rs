//! Authenticated expiry batches between one configured gateway and its authority.

use super::*;
use crypto::identity::MAX_REVOCATIONS_PER_UPDATE;
use r9_identity_store::{CrlFloor, Publication};
#[cfg(not(target_os = "r9"))]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
#[cfg(target_os = "r9")]
use std::os::r9::fs::{MetadataExt, OpenOptionsExt};

#[cfg(not(target_os = "r9"))]
fn has_single_link(meta: &std::fs::Metadata) -> bool {
    meta.nlink() == 1
}

#[cfg(target_os = "r9")]
fn has_single_link(_meta: &std::fs::Metadata) -> bool {
    true
}

use super::wire::{
    EXPIRY_SLOT_LABEL, EXPR_ENTRY as ENTRY, EXPR_HEADER as HEADER, EXPR_MAGIC as MAGIC,
    EXPR_TAG as TAG,
};

pub const MAX_BATCH_BYTES: usize = HEADER + MAX_REVOCATIONS_PER_UPDATE * ENTRY + TAG;

/// Provision the exact gateway certificate and a dedicated route key at both ends.
pub struct ExpiryRoute {
    gateway: ParsedCredential,
    digest: [u8; 32],
    key: Zeroizing<[u8; 32]>,
    role: RouteRole,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum RouteRole {
    Gateway = 1,
    Authority = 2,
}

fn slot_label(digest: &[u8; 32], role: RouteRole) -> Vec<u8> {
    let mut label = EXPIRY_SLOT_LABEL.to_vec();
    label.extend_from_slice(digest);
    label.push(role as u8);
    label
}

impl ExpiryRoute {
    /// First provision only. Distribute the returned commitment independently of the slots.
    pub fn provision(
        gateway: &VerifiedCredential<'_>,
        sender: &Path,
        receiver: &Path,
    ) -> Result<[u8; 32], Error> {
        if !matches!(gateway.principal(), Principal::Node(..)) {
            return Err(Error::Gateway);
        }
        let digest = blake3_hash(&gateway.parsed().to_bytes()?);
        let mut key = Zeroizing::new([0; 32]);
        File::open("/dev/urandom")?.read_exact(key.as_mut())?;
        if *key == [0; 32] {
            return Err(Error::Delivery);
        }
        let mut labels = Vec::new();
        for (path, role) in [(sender, RouteRole::Gateway), (receiver, RouteRole::Authority)] {
            let dir = Directory::create(path)?;
            let label = slot_label(&digest, role);
            let mut file = File::options()
                .write(true)
                .create_new(true)
                .mode(0o400)
                .open(dir.path.join("route"))?;
            file.write_all(&*key)?;
            file.write_all(&blake3_keyed(&key, &label))?;
            file.sync_all()?;
            dir.handle.sync_all()?;
            labels.extend_from_slice(&label);
        }
        Ok(blake3_keyed(&key, &labels))
    }

    pub fn open(
        path: &Path,
        role: RouteRole,
        gateway: ParsedCredential,
        commitment: &[u8; 32],
    ) -> Result<Self, Error> {
        if gateway.leaf().fields.subject != Subject::Node {
            return Err(Error::Gateway);
        }
        let digest = blake3_hash(&gateway.to_bytes()?);
        let dir = Directory::open(path)?;
        let path = dir.path.join("route");
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || meta.len() != 64 || meta.mode() & 0o777 != 0o400 || !has_single_link(&meta)
        {
            return Err(Error::InvalidStore);
        }
        let mut file = File::open(&path)?;
        let found = file.metadata()?;
        if file_identity(&meta) != file_identity(&found) {
            return Err(Error::InvalidStore);
        }
        let mut key = Zeroizing::new([0; 32]);
        let mut tag = [0; 32];
        file.read_exact(key.as_mut())?;
        file.read_exact(&mut tag)?;
        if *key == [0; 32] || file.read(&mut [0])? != 0 {
            return Err(Error::InvalidStore);
        }
        verify_keyed(&key, &slot_label(&digest, role), &tag).map_err(|_| Error::Delivery)?;
        let labels =
            [slot_label(&digest, RouteRole::Gateway), slot_label(&digest, RouteRole::Authority)]
                .concat();
        verify_keyed(&key, &labels, commitment).map_err(|_| Error::Delivery)?;
        Ok(Self { gateway, digest, key, role })
    }

    /// Apply one complete frame. The caller checks each reference against its own issuance records.
    pub fn publish(
        &self,
        store: &Store,
        expected: CrlFloor,
        frame: &[u8],
        seed: &[u8; 32],
        now: u64,
        mut authorized: impl FnMut(CertificateRef, CertificateRef) -> bool,
    ) -> Result<(CrlFloor, Vec<u8>), Error> {
        if self.role != RouteRole::Authority
            || !(HEADER + ENTRY + TAG..=MAX_BATCH_BYTES).contains(&frame.len())
        {
            return Err(Error::Delivery);
        }
        let (data, tag) = frame.split_at(frame.len() - TAG);
        verify_keyed(&self.key, data, tag).map_err(|_| Error::Delivery)?;
        let (header, body) = data.split_at(HEADER);
        let count = u32::from_le_bytes(header[80..84].try_into().unwrap()) as usize;
        if &header[..8] != MAGIC
            || header[8..40] != self.digest
            || header[40..72] != expected.digest
            || header[72..80] != expected.published_unix.to_le_bytes()
            || count > MAX_REVOCATIONS_PER_UPDATE
            || count * ENTRY != body.len()
        {
            return Err(Error::Delivery);
        }
        let gateway = self.gateway.leaf().fields;
        store
            .with_crl(now, |crl, floor| {
                if floor != expected {
                    return Err(Error::Snapshot);
                }
                self.gateway.verify(
                    &floor.signer,
                    &gateway.static_x25519_pub,
                    floor.fields.current_epoch,
                    &crl,
                )?;
                Ok(())
            })
            .map_err(Error::Publication)??;

        let mut refs = Vec::with_capacity(count);
        for row in body.chunks_exact(ENTRY) {
            let issuer_id =
                IssuerId::new(row[..16].try_into().unwrap()).map_err(|_| Error::Delivery)?;
            let serial = Serial::new(u64::from_le_bytes(row[16..].try_into().unwrap()))
                .map_err(|_| Error::Delivery)?;
            let reference = CertificateRef { domain: expected.signer.domain, issuer_id, serial };
            if refs.last().is_some_and(|prev| *prev >= reference) {
                return Err(Error::Delivery);
            }
            refs.push(reference);
        }
        if !refs.iter().all(|&r| authorized(gateway.reference, r)) {
            return Err(Error::Delivery);
        }
        store.revoke_certificates(expected, &refs, seed, now).map_err(Error::Publication)
    }
}

impl Owner {
    /// Install only the independently acknowledged publication, then retire exact matches.
    pub fn acknowledge(
        &mut self,
        witnessed: &Snapshot,
        bytes: &[u8],
        receipt: &[u8],
        witness_pin: &[u8; 32],
    ) -> Result<(), Error> {
        self.ready()?;
        let floor = r9_identity_store::verify_receipt(receipt, witness_pin)
            .map_err(Error::Publication)?
            .crl;
        if (floor.signer, floor.digest, floor.published_unix) != witnessed.publication() {
            return Err(Error::Snapshot);
        }
        let gateway = &self.claims.gateway.leaf().fields.static_x25519_pub;
        let trust = pinned(witnessed, &self.claims.pin, gateway)?;
        let (_, digest, published_unix) = witnessed.publication();
        if bytes.len() > crypto::identity::MAX_CRL_LEN || blake3_hash(bytes) != digest {
            return Err(Error::Snapshot);
        }
        let installed = self
            .publication
            .publish_crl(Publication { crl: bytes, published_unix }, trust.now_unix)
            .map_err(Error::Publication)?;
        if installed != floor {
            return Err(Error::Snapshot);
        }
        self.reconcile(witnessed)
    }

    /// Retain the batch until a fresh witnessed list acknowledges the exact leaves.
    pub fn expiry_batch(
        &mut self,
        snapshot: &Snapshot,
        route: &ExpiryRoute,
    ) -> Result<Option<Vec<u8>>, Error> {
        let now = self.current(snapshot)?;
        if route.role != RouteRole::Gateway
            || route.digest != blake3_hash(&self.claims.gateway.to_bytes()?)
        {
            return Err(Error::Gateway);
        }
        let pending = self.expired(now)?;
        let count = pending.len().min(MAX_REVOCATIONS_PER_UPDATE);
        if count == 0 {
            return Ok(None);
        }
        let (_, digest, published) = snapshot.publication();
        let mut frame = Vec::with_capacity(HEADER + count * ENTRY + TAG);
        frame.extend_from_slice(MAGIC);
        frame.extend_from_slice(&route.digest);
        frame.extend_from_slice(&digest);
        frame.extend_from_slice(&published.to_le_bytes());
        frame.extend_from_slice(&(count as u32).to_le_bytes());
        for r in &pending[..count] {
            frame.extend_from_slice(r.issuer_id.as_bytes());
            frame.extend_from_slice(&r.serial.get().to_le_bytes());
        }
        frame.extend_from_slice(&blake3_keyed(&route.key, &frame));
        self.current(snapshot)?;
        Ok(Some(frame))
    }
}
