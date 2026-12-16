//! The claim and proof-of-possession service that the 9P namespace drives.

#![forbid(unsafe_code)]

use crypto::cert::MeshCert;
use std::path::PathBuf;

use crate::cert_signer::EnrollmentSigner;
use crate::pop_tracker::{PopOutcome, PopTracker};
use crate::ticket_store::TicketStore;
use crate::wire_bundle::{ClaimRequest, EnrollBundle, PopProofRecord};

/// The enrollment service's state.
pub struct EnrollmentService {
    store: TicketStore,
    signer: EnrollmentSigner,
    tracker: PopTracker,
    pop_ttl_secs: u16,
    crl_path: Option<PathBuf>,
    domain_psk: Option<[u8; 32]>,
    last_bundle: Vec<u8>,
}

impl Drop for EnrollmentService {
    fn drop(&mut self) {
        if let Some(psk) = self.domain_psk.as_mut() {
            psk.fill(0);
            core::hint::black_box(psk);
        }
    }
}

impl EnrollmentService {
    /// Build the service.
    pub fn new(
        store: TicketStore,
        signer: EnrollmentSigner,
        pop_notify_key: [u8; 32],
        pop_ttl_secs: u16,
        crl_path: Option<PathBuf>,
    ) -> Self {
        Self {
            store,
            signer,
            tracker: PopTracker::new(pop_notify_key),
            pop_ttl_secs,
            crl_path,
            domain_psk: None,
            last_bundle: Vec::new(),
        }
    }

    /// Send the domain PSK in every bundle, wrapped under the claim's token.
    pub fn with_domain_psk(mut self, psk: [u8; 32]) -> Self {
        self.domain_psk = Some(psk);
        self
    }

    /// Handle a `Twrite` to `/enroll/claim`.
    pub fn claim(&mut self, request: &[u8], now_unix: u64) -> Result<(), String> {
        let req = ClaimRequest::from_bytes(request).map_err(str::to_string)?;
        let (ticket, mut pad) =
            self.store.redeem_with_psk_pad(&req, now_unix).map_err(str::to_string)?;
        let built = self.signer.build_bundle(&ticket, &req.static_x25519_pub, self.pop_ttl_secs);
        let mut bundle = match built {
            Ok(b) => b,
            Err(e) => {
                pad.fill(0);
                return Err(e.to_string());
            }
        };
        bundle.wrapped_psk = self.domain_psk.map(|psk| {
            let mut out = [0u8; 32];
            for (o, (a, b)) in out.iter_mut().zip(psk.iter().zip(pad.iter())) {
                *o = a ^ b;
            }
            out
        });
        pad.fill(0);
        core::hint::black_box(&pad);
        self.tracker.register_pending(bundle.user_cert, now_unix, u32::from(self.pop_ttl_secs));
        self.last_bundle = bundle.to_bytes();
        Ok(())
    }

    /// The bundle produced by the last successful claim.
    pub fn last_bundle(&self) -> &[u8] {
        &self.last_bundle
    }

    /// The leaf certificate in the last bundle, if any.
    pub fn last_user_cert(&self) -> Option<MeshCert> {
        EnrollBundle::from_bytes(&self.last_bundle).ok().map(|b| b.user_cert)
    }

    /// Handle a `Twrite` to `/enroll/pop`.
    pub fn pop(&mut self, record: &[u8], now_unix: u64) -> Result<PopOutcome, String> {
        let record = PopProofRecord::from_bytes(record).map_err(str::to_string)?;
        Ok(self.tracker.handle_record(&record, now_unix))
    }

    /// Reap expired pending members, returning serials for the CRL.
    pub fn reap(&mut self, now_unix: u64) -> Vec<u32> {
        self.tracker.reap_expired(now_unix)
    }

    /// Reap expired pending members and sign their serials into the CRL.
    pub fn reap_and_revoke(&mut self, now_unix: u64) -> Result<Vec<u32>, String> {
        let expired = self.tracker.expired_serials(now_unix);
        if expired.is_empty() {
            return Ok(expired);
        }
        if let Some(path) = &self.crl_path {
            self.signer.revoke_serials(path, &expired)?;
        }
        self.tracker.remove_pending(&expired);
        Ok(expired)
    }

    /// Whether a serial is active.
    pub fn is_active(&self, serial_id: u32) -> bool {
        self.tracker.is_active(serial_id)
    }

    /// The signer's domain.
    pub fn domain(&self) -> &str {
        &self.signer.domain_name
    }

    /// The signer's root authority key id.
    pub fn root_ca_kid(&self) -> u16 {
        self.signer.root_ca_kid
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::{
        CertFlags, DalekEd25519, Ed25519Signer, MESH_CERT_VERSION, NoRevocations, hash_auth_domain,
    };
    use crypto::mac::{Blake3, blake3_keyed};
    use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
    use std::fs;
    use std::path::{Path, PathBuf};

    const TOKEN: [u8; 32] = [0xA5; 32];
    const PEER: [u8; 32] = [0x42; 32];

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("r9-enrollsrv-service-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ticket_id(token: &[u8; 32]) -> [u8; 16] {
        let mut hasher = Blake3::new();
        hasher.update(b"r9 invite id");
        hasher.update(token);
        let digest = hasher.finalize();
        let mut out = [0u8; 16];
        out.copy_from_slice(&digest[..16]);
        out
    }

    fn stage(dir: &Path, token: &[u8; 32]) {
        let id = crate::ticket_store::hex_encode(&ticket_id(token));
        let record = format!(
            "domain=lab.r9\nuser=alice\nuid=1001\ngroups=0x0000000000000005\nexpires_unix=1000\ntoken_blake3_key={}\nstate=PENDING_POP\n",
            crate::ticket_store::hex_encode(token),
        );
        fs::write(dir.join(format!("{id}.ticket")), record).unwrap();
    }

    fn edge_cert() -> MeshCert {
        let public = X25519.pubkey_from_secret(&[0x31; 32]);
        let mut cert = MeshCert::empty();
        cert.version = MESH_CERT_VERSION;
        cert.cert_flags = CertFlags::NODE;
        cert.valid_from_epoch_le = 1u16.to_le_bytes();
        cert.expires_epoch_le = 100u16.to_le_bytes();
        cert.issuer_key_id_le = 1u16.to_le_bytes();
        cert.serial_id_le = 7u32.to_le_bytes();
        cert.principal_uid_le = 0u32.to_le_bytes();
        cert.domain_hash = hash_auth_domain("lab.r9");
        cert.node_id = node_id_from_pubkey(&public);
        cert.static_x25519_pub = public;
        cert.sign_in_place(&DalekEd25519, &[0x11; 32]);
        cert
    }

    fn request(peer: &[u8; 32]) -> [u8; 80] {
        let mac = blake3_keyed(&TOKEN, peer);
        ClaimRequest { ticket_id: ticket_id(&TOKEN), static_x25519_pub: *peer, claim_mac: mac }
            .to_bytes()
    }

    fn record(notify_key: &[u8; 32], cert: &MeshCert) -> [u8; 56] {
        let mut record = PopProofRecord {
            serial_id: cert.serial_id(),
            principal_uid: cert.principal_uid(),
            verified_at_epoch: 2,
            reserved: 0,
            node_id: cert.node_id,
            gateway_pop_mac: [0u8; 20],
        };
        let encoded = record.to_bytes();
        let mut first = [0u8; 32];
        first.copy_from_slice(&encoded[..32]);
        record.gateway_pop_mac = PopProofRecord::compute_mac(notify_key, &first);
        record.to_bytes()
    }

    fn service(dir: &Path) -> (EnrollmentService, [u8; 32]) {
        let seed = [0x11; 32];
        let root_pub = DalekEd25519.pubkey_from_seed(&seed);
        let signer = EnrollmentSigner::new(
            "lab.r9",
            1,
            root_pub,
            1,
            seed,
            None,
            edge_cert(),
            1,
            100,
            1,
            10,
            dir.join("serial"),
        )
        .expect("signer");
        let notify_key = [0x55; 32];
        (
            EnrollmentService::new(
                TicketStore::new(dir.join("invites")),
                signer,
                notify_key,
                120,
                Some(dir.join("revoked.roar")),
            ),
            notify_key,
        )
    }

    #[test]
    fn claim_mints_a_bundle_and_pop_activates_it() {
        let dir = scratch("e2e");
        fs::create_dir_all(dir.join("invites")).unwrap();
        stage(&dir.join("invites"), &TOKEN);
        let (mut service, notify_key) = service(&dir);
        let peer = X25519.pubkey_from_secret(&PEER);
        service.claim(&request(&peer), 500).expect("claim");
        let bundle = EnrollBundle::from_bytes(service.last_bundle()).expect("bundle");
        assert_eq!(bundle.ca_kid, 1);
        assert_eq!(bundle.pop_ttl_secs, 120);
        assert_eq!(bundle.user_cert.principal_uid(), 1001);
        assert_eq!(bundle.user_cert.groups_mask(), 0x05);
        bundle
            .user_cert
            .verify(
                &DalekEd25519,
                &NoRevocations,
                &hash_auth_domain("lab.r9"),
                &DalekEd25519.pubkey_from_seed(&[0x11; 32]),
                CertFlags::NODE,
                2,
                Some(&peer),
            )
            .expect("leaf verifies");

        let serial = bundle.user_cert.serial_id();
        assert!(!service.is_active(serial));
        let rec = record(&notify_key, &bundle.user_cert);
        assert_eq!(
            service.pop(&rec, 510).expect("pop"),
            PopOutcome::Activated { serial_id: serial, principal_uid: 1001 }
        );
        assert!(service.is_active(serial));

        assert_eq!(
            service.claim(&request(&peer), 500),
            Err("ticket unknown, expired, or already claimed".to_string())
        );
    }

    #[test]
    fn a_bundle_carries_the_domain_psk_wrapped_for_the_claim() {
        let dir = scratch("psk");
        fs::create_dir_all(dir.join("invites")).unwrap();
        stage(&dir.join("invites"), &TOKEN);
        let (service, _) = service(&dir);
        let mut service = service.with_domain_psk([0x41; 32]);
        let peer = X25519.pubkey_from_secret(&PEER);
        service.claim(&request(&peer), 500).expect("claim");
        let bundle = EnrollBundle::from_bytes(service.last_bundle()).expect("bundle");
        let wrapped = bundle.wrapped_psk.expect("the PSK rides along");
        assert_ne!(wrapped, [0x41; 32], "never in the clear");
        assert_eq!(crate::wire_bundle::wrap_psk(&wrapped, &TOKEN, &peer), [0x41; 32]);
    }

    #[test]
    fn unclaimed_bundle_is_reaped_and_revoked() {
        let dir = scratch("reap");
        fs::create_dir_all(dir.join("invites")).unwrap();
        stage(&dir.join("invites"), &TOKEN);
        let (mut service, _) = service(&dir);
        let peer = X25519.pubkey_from_secret(&PEER);
        service.claim(&request(&peer), 500).expect("claim");
        let serial = service.last_user_cert().expect("cert").serial_id();
        assert!(service.reap_and_revoke(619).expect("reap").is_empty());
        assert_eq!(service.reap_and_revoke(621).expect("reap"), vec![serial]);

        let raw = fs::read(dir.join("revoked.roar")).expect("crl");
        let root_pub = DalekEd25519.pubkey_from_seed(&[0x11; 32]);
        let (_, serials, _) = crypto::cert::SignedCrlHeader::decode_and_verify(
            &DalekEd25519,
            &raw,
            &hash_auth_domain("lab.r9"),
            0,
            |_| Some(root_pub),
        )
        .expect("crl verifies");
        let set = crypto::cert::RoaringSet::from_bytes(serials).expect("serials");
        assert!(set.contains(serial));
    }
}
