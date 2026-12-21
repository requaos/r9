//! Keygen, install and seal against the real ctl and rpc handlers.

use super::*;
use crate::keyring::KeyRing;
use crate::rpc::{FsState, LogBuf, ctl_write, read_key_list, rpc_read, rpc_write};
use crate::vault::{KdfParams, unlock};
use crate::wire::{TICKETLEN, TICKREQLEN};
use crypto::cert::{DalekEd25519, Ed25519Signer, MESH_CERT_VERSION, authority_binding_id};
use crypto::noise_ik::node_id_from_pubkey;

const DOM: &str = "lab.r9";
const CA_SEED: [u8; 32] = [0x11; 32];

struct VaultEnv {
    rng: u32,
    files: std::collections::HashMap<String, Vec<u8>>,
    writable: bool,
}

impl Env for VaultEnv {
    fn fill_random(&mut self, dst: &mut [u8]) {
        for b in dst {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 17;
            self.rng ^= self.rng << 5;
            *b = self.rng as u8;
        }
    }
    fn register_caphash(&mut self, _hash: &[u8; 20]) -> bool {
        false
    }
    fn get_as_tickets(
        &mut self,
        _d: &str,
        _t: &[u8; TICKREQLEN],
    ) -> Result<[u8; 2 * TICKETLEN], String> {
        Err("no auth server".into())
    }
    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
        self.files.get(path).cloned().ok_or_else(|| format!("{path}: not found"))
    }
    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        if !self.writable {
            return Err("file writes are not available in this environment".into());
        }
        self.files.insert(path.to_string(), data.to_vec());
        Ok(())
    }
    fn vault_kdf(&self) -> KdfParams {
        KdfParams { m_kib: 64, t: 1, p: 1 }
    }
}

struct Core {
    ring: KeyRing,
    env: VaultEnv,
    debug: bool,
    seq: u32,
    log: LogBuf,
    err: String,
    vault: Option<crate::vault::VaultSession>,
}

impl Core {
    fn new(writable: bool) -> Core {
        let mut core = Core {
            ring: KeyRing::new(),
            env: VaultEnv { rng: 0x2468_ace1, files: Default::default(), writable },
            debug: false,
            seq: 0,
            log: LogBuf::new(),
            err: String::new(),
            vault: None,
        };
        core.ctl(&format!(
            "key proto=mesh_ca dom={DOM} kid=1 epoch=2 pub={}",
            hex(&DalekEd25519.pubkey_from_seed(&CA_SEED))
        ))
        .expect("mesh_ca");
        core
    }

    fn ctx(&mut self) -> CoreCtx<'_, VaultEnv> {
        CoreCtx {
            ring: &mut self.ring,
            owner: "glenda",
            askforkeys: false,
            sflag: false,
            legacy: false,
            debug: &mut self.debug,
            seqnum: &mut self.seq,
            log: &mut self.log,
            last_err: &mut self.err,
            env: &mut self.env,
            vault: &mut self.vault,
        }
    }

    fn ctl(&mut self, line: &str) -> Result<(), String> {
        ctl_write(&mut self.ctx(), line, false)
    }

    fn listing(&self) -> String {
        let mut fss = FsState::new("glenda".into());
        let mut out = [0u8; 8192];
        let n = read_key_list(&self.ring, "glenda", false, &mut fss, &mut out);
        String::from_utf8_lossy(&out[..n]).into_owned()
    }

    fn rpc(&mut self, fss: &mut FsState, line: &[u8]) -> Vec<u8> {
        rpc_write(fss, line).expect("rpc write");
        let mut out = [0u8; 4096];
        let n = rpc_read(fss, &mut self.ctx(), &mut out).expect("rpc read");
        out[..n].to_vec()
    }

    fn pending_pub(&self) -> [u8; 32] {
        let line = self.listing();
        let field = line
            .lines()
            .filter(|l| l.contains("role=enroll"))
            .flat_map(str::split_whitespace)
            .find_map(|w| w.strip_prefix("pub="))
            .expect("a pending pub= is listed");
        hex32(Some(field)).expect("pub is 32 bytes")
    }

    fn secrets(&self) -> Vec<String> {
        self.ring
            .keys()
            .iter()
            .filter_map(|k| k.privattr.find_val("!priv").map(str::to_string))
            .collect()
    }

    fn mesh_ids(&self) -> usize {
        self.ring.keys().iter().filter(|k| k.proto == ProtoKind::MeshId).count()
    }
}

fn leaf(public: [u8; 32], serial: u32, flags: u8, dom: &str, seed: [u8; 32], kid: u16) -> MeshCert {
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = flags;
    cert.valid_from_epoch_le = 1u16.to_le_bytes();
    cert.expires_epoch_le = 100u16.to_le_bytes();
    cert.issuer_key_id_le = kid.to_le_bytes();
    cert.serial_id_le = serial.to_le_bytes();
    cert.principal_uid_le = 1001u32.to_le_bytes();
    cert.domain_hash = hash_auth_domain(dom);
    cert.node_id = node_id_from_pubkey(&public);
    cert.static_x25519_pub = public;
    cert.sign_in_place(&DalekEd25519, &seed);
    cert
}

fn user_cert(public: [u8; 32], serial: u32) -> MeshCert {
    leaf(public, serial, CertFlags::NODE | CertFlags::USER, DOM, CA_SEED, 1)
}

fn install_line(cert: &MeshCert) -> String {
    format!("key proto=mesh_id dom={DOM} cert={}", hex(&cert.to_bytes()))
}

#[test]
fn keygen_holds_a_pending_key_that_noise_ik_cannot_use() {
    let mut core = Core::new(false);
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let listing = core.listing();
    assert!(listing.contains("role=enroll"), "{listing}");
    assert!(listing.contains("!priv?"), "{listing}");
    let secret = core.secrets().pop().expect("a secret");
    assert!(!listing.contains(&secret), "the secret is never listed");
    let public = core.pending_pub();
    assert_eq!(X25519.pubkey_from_secret(&hex32(Some(&secret)).unwrap()), public);

    let mut fss = FsState::new("glenda".into());
    let start = format!("start proto=noise_ik role=client dom={DOM}");
    let reply = core.rpc(&mut fss, start.as_bytes());
    let text = String::from_utf8_lossy(&reply).into_owned();
    assert!(text.starts_with("error noise_ik: no mesh_id"), "{text}");
    assert!(!text.contains(&secret));
}

#[test]
fn keygen_refuses_what_factotum_sets_itself() {
    let mut core = Core::new(false);
    for line in [
        "key proto=mesh_id !priv?".to_string(),
        format!("key proto=mesh_id dom={DOM} pub=00 !priv?"),
        format!("key proto=mesh_id dom={DOM} role=client !priv?"),
        format!("key proto=mesh_id dom={DOM} !priv? !psk=00"),
    ] {
        assert!(core.ctl(&line).is_err(), "{line}");
    }
    assert_eq!(core.mesh_ids(), 0);
}

#[test]
fn install_completes_the_pending_key_and_is_idempotent() {
    let mut core = Core::new(false);
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let cert = user_cert(core.pending_pub(), 100_001);
    core.ctl(&format!("{} role=client", install_line(&cert))).expect("install");
    let listing = core.listing();
    assert!(!listing.contains("role=enroll"), "{listing}");
    assert!(listing.contains("role=client"), "{listing}");
    assert!(listing.contains(&hex(&cert.to_bytes())), "{listing}");
    assert!(listing.contains("epoch=2"), "{listing}");
    assert_eq!(core.mesh_ids(), 1);
    core.ctl(&format!("{} role=client", install_line(&cert))).expect("again is a no-op");
    assert_eq!(core.mesh_ids(), 1);
    let err = core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).unwrap_err();
    assert!(err.contains("already has a certified mesh_id"), "{err}");
}

#[test]
fn install_refuses_a_certificate_for_another_key_domain_or_authority() {
    let mut core = Core::new(false);
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let public = core.pending_pub();

    let other = user_cert(X25519.pubkey_from_secret(&[0x77; 32]), 5);
    let err = core.ctl(&install_line(&other)).unwrap_err();
    assert!(err.contains("no pending mesh_id"), "{err}");

    let foreign = leaf(public, 5, CertFlags::NODE, "other.r9", CA_SEED, 1);
    let err = core.ctl(&install_line(&foreign)).unwrap_err();
    assert!(err.contains("not for dom"), "{err}");

    let forged = leaf(public, 5, CertFlags::NODE, DOM, [0x99; 32], 1);
    let err = core.ctl(&install_line(&forged)).unwrap_err();
    assert!(err.contains("SignatureInvalid"), "{err}");

    let authority = leaf(public, 5, CertFlags::NODE | CertFlags::AUTHORITY, DOM, CA_SEED, 1);
    assert!(core.ctl(&install_line(&authority)).is_err());

    core.ctl(&format!("key proto=mesh_crl dom={DOM} serials=5")).expect("crl");
    let revoked = user_cert(public, 5);
    let err = core.ctl(&install_line(&revoked)).unwrap_err();
    assert!(err.contains("RevokedSerial(5)"), "{err}");
    assert!(core.listing().contains("role=enroll"), "the pending key survives every refusal");
}

#[test]
fn forced_reenroll_replaces_the_old_identity() {
    let mut core = Core::new(false);
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let first = user_cert(core.pending_pub(), 1);
    core.ctl(&install_line(&first)).expect("install");
    let old_secret = core.secrets().pop().unwrap();

    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv? force")).expect("forced keygen");
    assert_eq!(core.mesh_ids(), 2, "the old key stays until the new certificate arrives");
    assert!(!core.listing().contains("force"));
    let second = user_cert(core.pending_pub(), 2);
    core.ctl(&install_line(&second)).expect("install");
    assert_eq!(core.mesh_ids(), 1);
    assert!(core.listing().contains(&hex(&second.to_bytes())));
    assert!(!core.secrets().contains(&old_secret));
}

#[test]
fn install_verifies_a_delegated_issuer() {
    let mut core = Core::new(false);
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let public = core.pending_pub();
    let sub_seed = [0x55; 32];
    let sub_sign = DalekEd25519.pubkey_from_seed(&sub_seed);
    let sub_x = X25519.pubkey_from_secret(&[0x56; 32]);
    let mut sub = leaf(sub_x, 502, CertFlags::NODE | CertFlags::AUTHORITY, DOM, CA_SEED, 1);
    sub.groups_mask_le = u64::MAX.to_le_bytes();
    sub.node_id = authority_binding_id(&sub_x, &sub_sign);
    sub.sign_in_place(&DalekEd25519, &CA_SEED);
    let cert = leaf(public, 100_002, CertFlags::NODE, DOM, sub_seed, 502);
    let err = core.ctl(&install_line(&cert)).unwrap_err();
    assert!(err.contains("SignatureInvalid"), "without the delegate it does not verify: {err}");
    let line = format!(
        "{} subca={} subca_pub={}",
        install_line(&cert),
        hex(&sub.to_bytes()),
        hex(&sub_sign)
    );
    core.ctl(&line).expect("install via the delegate");
    let listing = core.listing();
    assert!(
        listing.contains(&format!("subca={}", hex(&sub.to_bytes())))
            && listing.contains(&format!("subca_pub={}", hex(&sub_sign))),
        "the delegate is kept for noise_ik to present: {listing}"
    );

    core.env.writable = true;
    core.ctl(&format!("key proto=mesh_peer dom={DOM} !psk={}", hex(&[0x41; 32]))).unwrap();
    core.ctl(&format!("seal dom={DOM} vault=/v !passphrase=pw")).expect("seal");
    let raw = core.env.files.get("/v").unwrap().clone();
    let mut fresh = Core::new(true);
    fresh.env.files.insert("/v".into(), raw.clone());
    unlock(&mut fresh.ctx(), "/v", b"pw", None).expect("a delegated identity unlocks");
    assert!(fresh.listing().contains(&format!("subca={}", hex(&sub.to_bytes()))));

    let mut revoked = Core::new(true);
    revoked.ctl(&format!("key proto=mesh_crl dom={DOM} serials=502 floor=0")).unwrap();
    revoked.env.files.insert("/v".into(), raw);
    let err = unlock(&mut revoked.ctx(), "/v", b"pw", None).unwrap_err();
    assert!(err.contains("RevokedSerial(502)"), "a revoked delegate does not unlock: {err}");
}

#[test]
fn seal_writes_a_vault_unlock_reopens_and_the_psk_is_required() {
    let mut bare = Core::new(false);
    bare.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let cert = user_cert(bare.pending_pub(), 9);
    bare.ctl(&install_line(&cert)).expect("install");
    bare.ctl(&format!("key proto=mesh_peer dom={DOM} !psk={}", hex(&[0x41; 32]))).unwrap();
    let err = bare.ctl(&format!("seal dom={DOM} vault=/v !passphrase=pw")).unwrap_err();
    assert!(err.contains("file writes are not available"), "{err}");

    let mut core = Core::new(true);
    let err = core.ctl(&format!("seal dom={DOM} vault=/v !passphrase=pw")).unwrap_err();
    assert!(err.contains("no certified mesh_id"), "{err}");
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let node = leaf(core.pending_pub(), 10, CertFlags::NODE, DOM, CA_SEED, 1);
    core.ctl(&install_line(&node)).expect("install");
    let seal = format!("seal dom={DOM} vault=/adm/keys/node.vault !passphrase=machine");
    let err = core.ctl(&seal).unwrap_err();
    assert!(err.contains("no domain PSK"), "a vault never lacks the PSK: {err}");
    assert!(core.env.files.is_empty());
    core.ctl(&format!("key proto=mesh_peer dom={DOM} !psk={}", hex(&[0x41; 32]))).unwrap();
    core.ctl(&seal).expect("seal");
    let raw = core.env.files.get("/adm/keys/node.vault").unwrap().clone();
    let secret = core.secrets()[0].clone();
    assert!(!raw.windows(secret.len()).any(|w| w == secret.as_bytes()), "sealed, not plain");
    assert!(!raw.windows(32).any(|w| w == [0x41; 32]));

    let mut fresh = Core::new(true);
    fresh.env.files.insert("/adm/keys/node.vault".into(), raw);
    let report =
        unlock(&mut fresh.ctx(), "/adm/keys/node.vault", b"machine", None).expect("unlock");
    assert_eq!(report.keys, 3, "mesh_ca, mesh_id and the PSK");
    assert_eq!(fresh.secrets(), vec![secret]);
    assert!(fresh.listing().contains(&hex(&node.to_bytes())));
    assert!(fresh.listing().contains("proto=mesh_peer"));
    assert!(unlock(&mut fresh.ctx(), "/adm/keys/node.vault", b"wrong", None).is_err());
}
