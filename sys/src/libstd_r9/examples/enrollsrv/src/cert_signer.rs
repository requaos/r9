//! Leaf certificate minting with group-mask attenuation and a crash-safe
//! delegated serial partition.
//!
//! `docs/enrollsrv-claim-responder-design.md` §5.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, MESH_CERT_VERSION, MeshCert, NoRevocations,
    authority_binding_id, hash_auth_domain,
};
use crypto::noise_ik::node_id_from_pubkey;

use crate::ticket_store::{StagedTicket, TicketRole};
use crate::wire_bundle::EnrollBundle;

/// The authority that signs member certificates.
pub struct EnrollmentSigner {
    /// The auth domain.
    pub domain_name: String,
    /// The precomputed domain hash.
    pub domain_hash: [u8; 16],
    /// The root authority key id.
    pub root_ca_kid: u16,
    /// The root authority Ed25519 public key.
    pub root_ca_pub: [u8; 32],
    /// The key id this signer uses.
    pub issuer_kid: u16,
    /// The entry gateway's NODE certificate.
    pub edge_cert: MeshCert,
    /// The delegated authority certificate, or `None` for root signing.
    pub subca_cert: Option<MeshCert>,
    /// The groups this authority may grant.
    pub allowed_groups_mask: u64,
    /// The current domain epoch.
    pub current_epoch: u16,
    /// The leaf lifetime in epochs.
    pub cert_lifetime_epochs: u16,
    signing_seed: [u8; 32],
    next_serial: AtomicU64,
    serial_ceiling: u32,
    serial_ledger_path: PathBuf,
}

impl Drop for EnrollmentSigner {
    fn drop(&mut self) {
        self.signing_seed.fill(0);
        core::hint::black_box(&self.signing_seed);
    }
}

impl EnrollmentSigner {
    /// Build a signer; `signing_seed` is the root or delegated authority key.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        domain_name: impl Into<String>,
        root_ca_kid: u16,
        root_ca_pub: [u8; 32],
        issuer_kid: u16,
        signing_seed: [u8; 32],
        subca_cert: Option<MeshCert>,
        edge_cert: MeshCert,
        current_epoch: u16,
        cert_lifetime_epochs: u16,
        serial_start: u32,
        serial_ceiling: u32,
        serial_ledger_path: impl Into<PathBuf>,
    ) -> Result<Self, &'static str> {
        let domain_name = domain_name.into();
        let domain_hash = hash_auth_domain(&domain_name);
        if (edge_cert.cert_flags & CertFlags::NODE) == 0 {
            return Err("edge_cert must assert CertFlags::NODE (0x01)");
        }
        if edge_cert.domain_hash != domain_hash {
            return Err("edge_cert domain_hash mismatch");
        }
        if serial_start == 0 || serial_start > serial_ceiling {
            return Err("invalid delegated serial partition");
        }

        let allowed_groups_mask = match subca_cert {
            Some(sub) => {
                if (sub.cert_flags & CertFlags::AUTHORITY) == 0 {
                    return Err("subca_cert lacks CertFlags::AUTHORITY (0x04)");
                }
                if sub.domain_hash != domain_hash {
                    return Err("subca_cert domain_hash mismatch");
                }
                if sub.serial_id() != u32::from(issuer_kid) {
                    return Err("subca_cert serial does not match issuer_kid");
                }
                let sign_pub = DalekEd25519.pubkey_from_seed(&signing_seed);
                if authority_binding_id(&sub.static_x25519_pub, &sign_pub) != sub.node_id {
                    return Err("subca_cert does not bind this signing key");
                }
                if sub
                    .verify(
                        &DalekEd25519,
                        &NoRevocations,
                        &domain_hash,
                        &root_ca_pub,
                        CertFlags::AUTHORITY,
                        current_epoch,
                        None,
                    )
                    .is_err()
                {
                    return Err("subca_cert failed root verification");
                }
                sub.groups_mask()
            }
            None => u64::MAX,
        };

        let ledger_path = serial_ledger_path.into();
        let start = if ledger_path.exists() {
            let wm = read_watermark(&ledger_path).ok_or("corrupt serial ledger watermark")?;
            if wm < u64::from(serial_start) {
                return Err("serial ledger watermark below delegated partition");
            }
            wm
        } else {
            u64::from(serial_start)
        };
        if start > u64::from(serial_ceiling) {
            return Err("delegated certificate serial partition exhausted");
        }

        Ok(Self {
            domain_name,
            domain_hash,
            root_ca_kid,
            root_ca_pub,
            issuer_kid,
            edge_cert,
            subca_cert,
            allowed_groups_mask,
            current_epoch,
            cert_lifetime_epochs,
            signing_seed,
            next_serial: AtomicU64::new(start),
            serial_ceiling,
            serial_ledger_path: ledger_path,
        })
    }

    /// Mint a leaf for a redeemed ticket and peer key: `NODE | USER` for a
    /// user ticket, `NODE` alone (uid 0 allowed) for a node ticket.
    pub fn mint_member_cert(
        &self,
        ticket: &StagedTicket,
        peer_x25519_pub: &[u8; 32],
    ) -> Result<MeshCert, &'static str> {
        if ticket.domain != self.domain_name {
            return Err("ticket domain does not match enrollsrv authority domain");
        }
        if (ticket.groups_mask & !self.allowed_groups_mask) != 0 {
            return Err("privilege escalation blocked: ticket groups exceed authority mask");
        }
        let cert_flags = match ticket.role {
            TicketRole::User => CertFlags::NODE | CertFlags::USER,
            TicketRole::Node => CertFlags::NODE,
        };
        if ticket.role == TicketRole::User && ticket.principal_uid == 0 {
            return Err("enrollsrv refuses to mint UID 0 root certificates");
        }
        if ticket.principal_uid == u32::MAX {
            return Err("enrollsrv refuses to mint ANON_UID certificates");
        }
        if *peer_x25519_pub == [0u8; 32] {
            return Err("all-zero X25519 public key rejected");
        }

        let serial = self.allocate_serial()?;
        let mut expires_epoch = self.current_epoch.saturating_add(self.cert_lifetime_epochs);
        if let Some(sub) = self.subca_cert {
            if self.current_epoch > sub.expires_epoch() {
                return Err("subca_cert expired");
            }
            expires_epoch = expires_epoch.min(sub.expires_epoch());
        }
        let static_x25519_pub = *peer_x25519_pub;
        let mut cert = MeshCert::empty();
        cert.version = MESH_CERT_VERSION;
        cert.cert_flags = cert_flags;
        cert.valid_from_epoch_le = self.current_epoch.to_le_bytes();
        cert.expires_epoch_le = expires_epoch.to_le_bytes();
        cert.issuer_key_id_le = self.issuer_kid.to_le_bytes();
        cert.serial_id_le = serial.to_le_bytes();
        cert.principal_uid_le = ticket.principal_uid.to_le_bytes();
        cert.groups_mask_le = ticket.groups_mask.to_le_bytes();
        cert.domain_hash = self.domain_hash;
        cert.node_id = node_id_from_pubkey(&static_x25519_pub);
        cert.static_x25519_pub = static_x25519_pub;
        cert.sign_in_place(&DalekEd25519, &self.signing_seed);
        Ok(cert)
    }

    /// Mint the leaf and assemble the response bundle.
    pub fn build_bundle(
        &self,
        ticket: &StagedTicket,
        peer_x25519_pub: &[u8; 32],
        pop_ttl_secs: u16,
    ) -> Result<EnrollBundle, &'static str> {
        let user_cert = self.mint_member_cert(ticket, peer_x25519_pub)?;
        let (subca_cert, subca_ed25519_pub) = match self.subca_cert {
            Some(sub) => (sub, DalekEd25519.pubkey_from_seed(&self.signing_seed)),
            None => (MeshCert::empty(), [0u8; 32]),
        };
        Ok(EnrollBundle {
            has_subca: subca_cert.version != 0,
            ca_kid: self.root_ca_kid,
            current_epoch: self.current_epoch,
            pop_ttl_secs,
            ca_ed25519_pub: self.root_ca_pub,
            user_cert,
            subca_cert,
            subca_ed25519_pub,
            edge_cert: self.edge_cert,
            wrapped_psk: None,
        })
    }

    fn allocate_serial(&self) -> Result<u32, &'static str> {
        let ceiling = u64::from(self.serial_ceiling);
        let serial = self
            .next_serial
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |cur| {
                if cur == 0 || cur > ceiling {
                    None
                } else {
                    Some(cur + 1)
                }
            })
            .map_err(|_| "delegated certificate serial partition exhausted")?;
        let next = serial + 1;
        let tmp = self.serial_ledger_path.with_extension("tmp");
        fs::write(&tmp, next.to_string()).map_err(|_| "failed persisting serial watermark")?;
        fs::rename(&tmp, &self.serial_ledger_path)
            .map_err(|_| "failed persisting serial watermark")?;
        Ok(serial as u32)
    }

    /// Merge `serials` into the authority's `revoked.roar` and re-sign it.
    pub fn revoke_serials(&self, path: &std::path::Path, serials: &[u32]) -> Result<u64, String> {
        crate::crl::revoke_serials(
            &self.signing_seed,
            &self.domain_name,
            self.issuer_kid,
            self.current_epoch,
            path,
            serials,
        )
    }
}

fn read_watermark(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::{InlineAuthorityDir, NoRevocations};
    use crypto::noise_ik::{Dh25519, X25519};

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("r9-enrollsrv-signer-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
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
        cert.domain_hash = hash_auth_domain("lab.r9");
        cert.node_id = node_id_from_pubkey(&public);
        cert.static_x25519_pub = public;
        cert.sign_in_place(&DalekEd25519, &[0x11; 32]);
        cert
    }

    fn ticket() -> StagedTicket {
        StagedTicket {
            domain: "lab.r9".to_string(),
            user: "alice".to_string(),
            principal_uid: 1001,
            groups_mask: 0x05,
            expires_unix: 1_000,
            role: TicketRole::User,
        }
    }

    #[test]
    fn root_signer_mints_a_verifiable_leaf() {
        let dir = scratch("root");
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
        let peer = X25519.pubkey_from_secret(&[0x42; 32]);
        let cert = signer.mint_member_cert(&ticket(), &peer).expect("mint");
        assert_eq!(cert.cert_flags, CertFlags::NODE | CertFlags::USER);
        assert_eq!(cert.serial_id(), 1);
        assert_eq!(cert.principal_uid(), 1001);
        assert_eq!(cert.groups_mask(), 0x05);
        cert.verify(
            &DalekEd25519,
            &NoRevocations,
            &hash_auth_domain("lab.r9"),
            &root_pub,
            CertFlags::NODE,
            2,
            Some(&peer),
        )
        .expect("leaf verifies");
        assert_eq!(fs::read_to_string(dir.join("serial")).unwrap(), "2");
    }

    #[test]
    fn a_node_ticket_mints_a_node_only_leaf() {
        let dir = scratch("node-role");
        let seed = [0x11; 32];
        let signer = EnrollmentSigner::new(
            "lab.r9",
            1,
            DalekEd25519.pubkey_from_seed(&seed),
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
        let peer = X25519.pubkey_from_secret(&[0x42; 32]);
        let node = StagedTicket { principal_uid: 0, role: TicketRole::Node, ..ticket() };
        let cert = signer.mint_member_cert(&node, &peer).expect("mint");
        assert_eq!(cert.cert_flags, CertFlags::NODE);
        assert_eq!(cert.principal_uid(), 0);
        let user0 = StagedTicket { principal_uid: 0, ..ticket() };
        assert!(signer.mint_member_cert(&user0, &peer).is_err(), "a user ticket needs a uid");
        let anon = StagedTicket { principal_uid: u32::MAX, ..node };
        assert!(signer.mint_member_cert(&anon, &peer).is_err(), "ANON_UID is never minted");
    }

    #[test]
    fn delegated_signer_binds_the_subca_and_attenuates_groups() {
        let dir = scratch("delegated");
        let root_seed = [0x11; 32];
        let sub_seed = [0x51; 32];
        let root_pub = DalekEd25519.pubkey_from_seed(&root_seed);
        let sub_pub = DalekEd25519.pubkey_from_seed(&sub_seed);
        let sub_x = X25519.pubkey_from_secret(&[0x52; 32]);
        let mut subca = MeshCert::empty();
        subca.version = MESH_CERT_VERSION;
        subca.cert_flags = CertFlags::USER | CertFlags::AUTHORITY;
        subca.valid_from_epoch_le = 1u16.to_le_bytes();
        subca.expires_epoch_le = 100u16.to_le_bytes();
        subca.issuer_key_id_le = 1u16.to_le_bytes();
        subca.serial_id_le = 502u32.to_le_bytes();
        subca.principal_uid_le = 502u32.to_le_bytes();
        subca.groups_mask_le = 0x0010u64.to_le_bytes();
        subca.domain_hash = hash_auth_domain("lab.r9");
        subca.node_id = authority_binding_id(&sub_x, &sub_pub);
        subca.static_x25519_pub = sub_x;
        subca.sign_in_place(&DalekEd25519, &root_seed);

        let signer = EnrollmentSigner::new(
            "lab.r9",
            1,
            root_pub,
            502,
            sub_seed,
            Some(subca),
            edge_cert(),
            1,
            100,
            100_000,
            199_999,
            dir.join("serial"),
        )
        .expect("signer");
        let mut t = ticket();
        t.groups_mask = 0x0020;
        assert_eq!(
            signer.mint_member_cert(&t, &X25519.pubkey_from_secret(&[0x42; 32])),
            Err("privilege escalation blocked: ticket groups exceed authority mask")
        );
        t.groups_mask = 0x0010;
        let peer = X25519.pubkey_from_secret(&[0x42; 32]);
        let leaf = signer.mint_member_cert(&t, &peer).expect("mint");
        let dir = InlineAuthorityDir {
            root_kid: 1,
            root_ed25519_pub: root_pub,
            delegated: Some((502, subca, sub_pub)),
        };
        let outcome = leaf
            .verify_chain(
                &DalekEd25519,
                &NoRevocations,
                &dir,
                &hash_auth_domain("lab.r9"),
                CertFlags::NODE,
                2,
                Some(&peer),
            )
            .expect("delegated leaf verifies");
        assert_eq!(outcome.delegated_parent_serial, 502);
        assert_eq!(outcome.effective_groups_mask, 0x0010);
        assert_eq!(outcome.chain_depth, 2);
    }

    #[test]
    fn serial_ledger_resumes_after_restart() {
        let dir = scratch("resume");
        let seed = [0x11; 32];
        let root_pub = DalekEd25519.pubkey_from_seed(&seed);
        let make = || {
            EnrollmentSigner::new(
                "lab.r9",
                1,
                root_pub,
                1,
                seed,
                None,
                edge_cert(),
                1,
                100,
                5,
                7,
                dir.join("serial"),
            )
            .expect("signer")
        };
        let peer = X25519.pubkey_from_secret(&[0x42; 32]);
        let first = make();
        assert_eq!(first.mint_member_cert(&ticket(), &peer).unwrap().serial_id(), 5);
        drop(first);
        let second = make();
        assert_eq!(second.mint_member_cert(&ticket(), &peer).unwrap().serial_id(), 6);
        second.mint_member_cert(&ticket(), &peer).unwrap();
        assert_eq!(
            second.mint_member_cert(&ticket(), &peer),
            Err("delegated certificate serial partition exhausted")
        );
    }

    #[test]
    fn corrupt_ledger_fails_closed_and_u32_max_ceiling_does_not_wrap() {
        let dir = scratch("corrupt");
        let seed = [0x11; 32];
        let root_pub = DalekEd25519.pubkey_from_seed(&seed);
        let ledger = dir.join("serial");
        fs::write(&ledger, "not-a-number\n").unwrap();
        assert!(
            EnrollmentSigner::new(
                "lab.r9",
                1,
                root_pub,
                1,
                seed,
                None,
                edge_cert(),
                1,
                100,
                5,
                10,
                &ledger,
            )
            .is_err(),
            "corrupt serial ledger must fail closed"
        );

        let max_ledger = dir.join("max-serial");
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
            u32::MAX,
            u32::MAX,
            &max_ledger,
        )
        .expect("u32::MAX partition");
        let peer = X25519.pubkey_from_secret(&[0x42; 32]);
        assert_eq!(signer.mint_member_cert(&ticket(), &peer).unwrap().serial_id(), u32::MAX);
        assert_eq!(
            signer.mint_member_cert(&ticket(), &peer),
            Err("delegated certificate serial partition exhausted")
        );
        // Restarting after u32::MAX must remain exhausted rather than wrapping to 0 or serial_start.
        assert!(
            EnrollmentSigner::new(
                "lab.r9",
                1,
                root_pub,
                1,
                seed,
                None,
                edge_cert(),
                1,
                100,
                u32::MAX,
                u32::MAX,
                &max_ledger,
            )
            .is_err()
        );
    }
}
