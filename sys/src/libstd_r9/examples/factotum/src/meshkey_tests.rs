//! Canonical keygen, credential install, beacon PoP, protected profile seal/unlock.

use super::*;
use crate::keyring::KeyRing;
use crate::rpc::{FsState, LogBuf, ctl_write, read_key_list, rpc_read, rpc_write};
use crate::vault::KdfParams;
use crate::wire::{TICKETLEN, TICKREQLEN};
use crypto::beacon::{BEACON_KEY_POP_LABEL, BeaconKeyPop};
use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, Domain,
    IssuerId, KeyId, ParsedCredential, RootPin, Serial, Subject, Uid, VerifiedCrl,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::{blake3_hash, node_id_from_pubkey};
use ds::idset64::IdSet64;

const DOM: &str = "lab.r9";
const CA_SEED: [u8; 32] = [0x11; 32];
const ISSUER: [u8; 16] = [0x44; 16];
const SUB_SEED: [u8; 32] = [0x55; 32];
const SUB_ISSUER: [u8; 16] = [0x66; 16];
const NOW: u64 = 1_800_000_000;

struct VaultEnv {
    rng: u32,
    files: std::collections::HashMap<String, Vec<u8>>,
    writable: bool,
    mtime: u64,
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
    fn now_unix(&self) -> u64 {
        NOW
    }
    fn file_mtime(&mut self, path: &str) -> Option<u64> {
        self.files.contains_key(path).then_some(self.mtime)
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

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn pin() -> RootPin {
    RootPin {
        domain: Domain::from_name(DOM),
        key: AuthorityKey {
            issuer_id: IssuerId::new(ISSUER).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&CA_SEED),
        },
    }
}

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn crl(revoked_serials: &[u64]) -> Vec<u8> {
    crl_full(1, 2, 1, &[(pin().key.issuer_id, revoked_serials)], &[])
}

fn crl_full(
    seq: u64,
    epoch: u16,
    min_valid: u16,
    issuers: &[(IssuerId, &[u64])],
    uids: &[u64],
) -> Vec<u8> {
    let sets: Vec<(IssuerId, IdSet64)> = issuers
        .iter()
        .filter(|(_, serials)| !serials.is_empty())
        .map(|(id, serials)| (*id, set(serials)))
        .collect();
    let refs: Vec<(IssuerId, &IdSet64)> = sets.iter().map(|(id, s)| (*id, s)).collect();
    CrlFields { seq, min_valid_epoch: min_valid, current_epoch: epoch }
        .sign(&pin(), &set(uids), &refs, &CA_SEED)
        .unwrap()
}

impl Core {
    fn new(writable: bool, revoked: &[u64]) -> Core {
        Core::with_crl(writable, crl(revoked), NOW - 60)
    }

    fn with_crl(writable: bool, crl_bytes: Vec<u8>, mtime: u64) -> Core {
        let mut files = std::collections::HashMap::new();
        files.insert("/n/dom/revoked.roar".to_string(), crl_bytes);
        let mut core = Core {
            ring: KeyRing::new(),
            env: VaultEnv { rng: 0x2468_ace1, files, writable, mtime },
            debug: false,
            seq: 0,
            log: LogBuf::new(),
            err: String::new(),
            vault: None,
        };
        core.ctl(&format!(
            "key proto=mesh_ca dom={DOM} issuer={} kid=1 epoch=1 pub={}",
            hex(&ISSUER),
            hex(&DalekEd25519.pubkey_from_seed(&CA_SEED))
        ))
        .expect("mesh_ca");
        core.ctl(&format!("key proto=mesh_crl dom={DOM} path=/n/dom/revoked.roar"))
            .expect("mesh_crl");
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
        let mut out = vec![0u8; 262_144];
        let n = read_key_list(&self.ring, "glenda", false, &mut fss, &mut out);
        String::from_utf8_lossy(&out[..n]).into_owned()
    }

    fn rpc_write_only(&mut self, fss: &mut FsState, line: &[u8]) -> Result<u32, String> {
        rpc_write(fss, line)
    }

    fn pending_field(&self, prefix: &str) -> [u8; 32] {
        let line = self.listing();
        let field = line
            .lines()
            .filter(|l| l.contains("role=enroll"))
            .flat_map(str::split_whitespace)
            .find_map(|w| w.strip_prefix(prefix))
            .expect("a pending field is listed");
        hex32(Some(field)).expect("32 hex bytes")
    }

    fn pending_pub(&self) -> [u8; 32] {
        self.pending_field("pub=")
    }

    fn pending_sign(&self) -> [u8; 32] {
        self.pending_field("sign=")
    }

    fn secret_attr(&self, name: &str) -> String {
        self.ring
            .keys()
            .iter()
            .filter(|k| k.proto == ProtoKind::MeshId)
            .find_map(|k| k.privattr.find_val(name).map(str::to_string))
            .expect("secret attr present")
    }

    fn secret_values(&self) -> Vec<String> {
        self.ring
            .keys()
            .iter()
            .flat_map(|k| {
                ["!priv", "!sign"].into_iter().filter_map(move |n| {
                    k.privattr.find_val(n).map(str::to_string)
                })
            })
            .collect()
    }

    fn mesh_ids(&self) -> usize {
        self.ring.keys().iter().filter(|k| k.proto == ProtoKind::MeshId).count()
    }
}

fn leaf_fields(
    issuer_id: [u8; 16],
    kid: u16,
    serial: u64,
    subject: Subject,
    public: [u8; 32],
    beacon_public: [u8; 32],
) -> CertificateFields {
    CertificateFields {
        reference: CertificateRef {
            domain: Domain::from_name(DOM),
            issuer_id: IssuerId::new(issuer_id).unwrap(),
            serial: Serial::new(serial).unwrap(),
        },
        issuer_kid: KeyId::new(kid).unwrap(),
        valid_from: 1,
        expires: 100,
        static_x25519_pub: public,
        beacon_signing_pub: match subject {
            Subject::Authority(_) => [0; 32],
            _ => beacon_public,
        },
        subject,
    }
}

fn direct_credential(
    public: [u8; 32],
    beacon_public: [u8; 32],
    serial: u64,
    subject: Subject,
    groups: &[u64],
) -> Vec<u8> {
    let fields = leaf_fields(ISSUER, 1, serial, subject, public, beacon_public);
    let leaf = BundledCertificate::sign(fields, &set(groups), &CA_SEED).unwrap();
    ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap()
}

fn user_credential(public: [u8; 32], beacon_public: [u8; 32], serial: u64) -> Vec<u8> {
    direct_credential(
        public,
        beacon_public,
        serial,
        Subject::User(Uid::new(1001).unwrap()),
        &[0, 64, u64::MAX],
    )
}

fn node_credential(public: [u8; 32], beacon_public: [u8; 32], serial: u64) -> Vec<u8> {
    direct_credential(public, beacon_public, serial, Subject::Node, &[])
}

fn install_line(cred: &[u8]) -> String {
    format!("key proto=mesh_id dom={DOM} cred={}", hex(cred))
}

fn delegated_credential(
    public: [u8; 32],
    beacon_public: [u8; 32],
    serial: u64,
) -> (Vec<u8>, Vec<u8>) {
    let parent_key = AuthorityKey {
        issuer_id: IssuerId::new(SUB_ISSUER).unwrap(),
        kid: KeyId::new(7).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(&SUB_SEED),
    };
    let parent_fields = leaf_fields(
        ISSUER,
        1,
        502,
        Subject::Authority(parent_key),
        X25519.pubkey_from_secret(&[0x56; 32]),
        [0; 32],
    );
    let groups = set(&[0]);
    let parent = BundledCertificate::sign(parent_fields, &groups, &CA_SEED).unwrap();
    let leaf_fields = leaf_fields(
        SUB_ISSUER,
        7,
        serial,
        Subject::User(Uid::new(1002).unwrap()),
        public,
        beacon_public,
    );
    let leaf = BundledCertificate::sign(leaf_fields, &groups, &SUB_SEED).unwrap();
    let parent_bytes = parent.to_bytes().unwrap();
    let cred = ParsedCredential::new(leaf, Some(parent)).unwrap().to_bytes().unwrap();
    (cred, parent_bytes)
}

#[test]
fn keygen_holds_a_pending_key_with_distinct_masked_seeds() {
    let mut core = Core::new(false, &[]);
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let listing = core.listing();
    assert!(listing.contains("role=enroll"), "{listing}");
    assert!(listing.contains("!priv?") && listing.contains("!sign?"), "{listing}");
    let priv_hex = core.secret_attr("!priv");
    let sign_hex = core.secret_attr("!sign");
    assert_ne!(priv_hex, sign_hex);
    assert!(!listing.contains(&priv_hex), "the private secret is never listed");
    assert!(!listing.contains(&sign_hex), "the signing seed is never listed");
    let public = core.pending_pub();
    let sign_public = core.pending_sign();
    assert_eq!(X25519.pubkey_from_secret(&hex32(Some(&priv_hex)).unwrap()), public);
    assert_eq!(
        DalekEd25519.pubkey_from_seed(&hex32(Some(&sign_hex)).unwrap()),
        sign_public
    );

    let mut fss = FsState::new("glenda".into());
    let start = format!("start proto=noise_ik role=client dom={DOM}");
    assert!(core.rpc_write_only(&mut fss, start.as_bytes()).is_ok());
    let mut out = [0u8; 128];
    assert!(rpc_read(&mut fss, &mut core.ctx(), &mut out).is_err());
    let text = String::from_utf8_lossy(&out).into_owned();
    assert!(!text.contains(&priv_hex) && !text.contains(&sign_hex));
}

#[test]
fn keygen_accepts_both_queries_and_refuses_caller_material() {
    let mut core = Core::new(false, &[]);
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv? !sign?"))
        .expect("both queries keygen");
    assert_eq_keys(&core);
    for line in [
        "key proto=mesh_id !priv?".to_string(),
        format!("key proto=mesh_id dom={DOM} pub=00 !priv?"),
        format!("key proto=mesh_id dom={DOM} sign=00 !priv?"),
        format!("key proto=mesh_id dom={DOM} role=client !priv?"),
        format!("key proto=mesh_id dom={DOM} !priv? !psk=00"),
        format!("key proto=mesh_id dom={DOM} cred=00 !priv?"),
        format!("key proto=mesh_id dom={DOM} !priv? !sign=00"),
        format!("key proto=mesh_id dom={DOM} !priv? !sign={}", "00".repeat(32)),
    ] {
        assert!(core.ctl(&line).is_err(), "{line}");
    }
    assert_eq!(core.mesh_ids(), 1);
}

fn assert_eq_keys(core: &Core) {
    let listing = core.listing();
    assert!(listing.contains("pub=") && listing.contains("sign="), "{listing}");
    assert!(listing.contains("!priv?") && listing.contains("!sign?"), "{listing}");
}

#[test]
fn install_completes_the_pending_key_with_both_bindings_and_is_idempotent() {
    let mut core = Core::new(false, &[]);
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let public = core.pending_pub();
    let sign_public = core.pending_sign();
    let cred = user_credential(public, sign_public, (1u64 << 32) + 42);
    core.ctl(&format!("{} role=client", install_line(&cred))).expect("install");
    let listing = core.listing();
    assert!(!listing.contains("role=enroll"), "{listing}");
    assert!(listing.contains("role=client"), "{listing}");
    assert!(listing.contains("!priv?") && listing.contains("!sign?"), "{listing}");
    assert!(listing.contains(&format!("pub={}", hex(&public))), "{listing}");
    assert!(listing.contains(&format!("sign={}", hex(&sign_public))), "{listing}");
    assert!(listing.contains(&hex(&cred)), "{listing}");
    assert!(listing.contains("serial=4294967338"), "{listing}");
    let priv_hex = core.secret_attr("!priv");
    let sign_hex = core.secret_attr("!sign");
    assert!(!listing.contains(&priv_hex) && !listing.contains(&sign_hex));
    assert_eq!(core.mesh_ids(), 1);
    core.ctl(&format!("{} role=client", install_line(&cred))).expect("again is a no-op");
    assert_eq!(core.mesh_ids(), 1);
    let err = core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).unwrap_err();
    assert!(err.contains("already has a certified mesh_id"), "{err}");
}

#[test]
fn install_refuses_mismatched_pub_or_sign_and_leaves_identity_intact() {
    let mut core = Core::new(false, &[]);
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let public = core.pending_pub();
    let sign_public = core.pending_sign();

    let wrong_sign = DalekEd25519.pubkey_from_seed(&[0x99; 32]);
    let cred = user_credential(public, wrong_sign, 5);
    let err = core.ctl(&install_line(&cred)).unwrap_err();
    assert!(err.contains("sign"), "{err}");
    assert_eq!(core.mesh_ids(), 1);
    assert!(core.listing().contains("role=enroll"));

    let wrong_pub = X25519.pubkey_from_secret(&[0x77; 32]);
    let cred = user_credential(wrong_pub, sign_public, 5);
    let err = core.ctl(&install_line(&cred)).unwrap_err();
    assert!(err.contains("no pending mesh_id"), "{err}");
    assert_eq!(core.mesh_ids(), 1);
    assert!(core.listing().contains("role=enroll"));

    assert!(core.ctl(&format!("{}{} !priv={}", install_line(&cred), "", hex(&[1; 32]))).is_err());
    assert!(core.ctl(&format!("{} !sign={}", install_line(&cred), hex(&[1; 32]))).is_err());
    assert_eq!(core.mesh_ids(), 1);
    assert!(core.listing().contains("role=enroll"));

    let cred = user_credential(public, sign_public, 5);
    core.ctl(&install_line(&cred)).expect("valid install");
    let old_listing = core.listing();

    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv? force")).expect("forced keygen");
    let new_pub = core.pending_pub();
    let new_sign = core.pending_sign();
    assert_ne!(new_pub, public);
    assert_ne!(new_sign, sign_public);
    let bad = user_credential(new_pub, sign_public, 6);
    let err = core.ctl(&install_line(&bad)).unwrap_err();
    assert!(err.contains("sign"), "{err}");
    let bad = user_credential(public, new_sign, 6);
    let err = core.ctl(&install_line(&bad)).unwrap_err();
    assert!(err.contains("no pending mesh_id"), "{err}");
    assert!(core.listing().contains(&hex(&cred)), "certified identity intact");
    assert!(old_listing.contains(&hex(&cred)));
    let good = user_credential(new_pub, new_sign, 7);
    core.ctl(&install_line(&good)).expect("valid replacement");
    assert!(!core.listing().contains(&hex(&cred)));
    assert!(core.listing().contains(&hex(&good)));
}

#[test]
fn install_refuses_credentials_for_another_key_domain_authority_or_old_format() {
    let mut core = Core::new(false, &[]);
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let public = core.pending_pub();
    let sign_public = core.pending_sign();

    let foreign_fields = CertificateFields {
        reference: CertificateRef {
            domain: Domain::from_name("other.r9"),
            issuer_id: IssuerId::new(ISSUER).unwrap(),
            serial: Serial::new(5).unwrap(),
        },
        issuer_kid: KeyId::new(1).unwrap(),
        valid_from: 1,
        expires: 100,
        static_x25519_pub: public,
        beacon_signing_pub: sign_public,
        subject: Subject::Node,
    };
    let foreign_leaf =
        BundledCertificate::sign(foreign_fields, &set(&[]), &CA_SEED).unwrap();
    let foreign = ParsedCredential::new(foreign_leaf, None).unwrap().to_bytes().unwrap();
    let err = core.ctl(&install_line(&foreign)).unwrap_err();
    assert!(err.contains("not for dom"), "{err}");

    let forged_fields = leaf_fields(ISSUER, 1, 5, Subject::Node, public, sign_public);
    let forged_leaf =
        BundledCertificate::sign(forged_fields, &set(&[]), &[0x99; 32]).unwrap();
    let forged = ParsedCredential::new(forged_leaf, None).unwrap().to_bytes().unwrap();
    let err = core.ctl(&install_line(&forged)).unwrap_err();
    assert!(err.contains("Signature"), "{err}");

    let mut old_magic = user_credential(public, sign_public, 5);
    old_magic[..8].copy_from_slice(b"R9CRED02");
    let err = core.ctl(&install_line(&old_magic)).unwrap_err();
    assert!(err.contains("canonical R9CRED"), "{err}");

    let mut legacy_cert = vec![0u8; 152];
    legacy_cert[0] = 1;
    let err = core
        .ctl(&format!("key proto=mesh_id dom={DOM} cert={}", hex(&legacy_cert)))
        .unwrap_err();
    assert!(err.contains("canonical R9CRED"), "{err}");

    let authority_fields = leaf_fields(
        ISSUER,
        1,
        5,
        Subject::Authority(AuthorityKey {
            issuer_id: IssuerId::new(SUB_ISSUER).unwrap(),
            kid: KeyId::new(2).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&SUB_SEED),
        }),
        public,
        [0; 32],
    );
    let authority_leaf =
        BundledCertificate::sign(authority_fields, &set(&[]), &CA_SEED).unwrap();
    assert!(matches!(
        ParsedCredential::new(authority_leaf, None),
        Err(crypto::identity::CredentialError::InvalidField)
    ));

    let mut revoked = Core::new(false, &[5]);
    revoked.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let cred = user_credential(revoked.pending_pub(), revoked.pending_sign(), 5);
    let err = revoked.ctl(&install_line(&cred)).unwrap_err();
    assert!(err.contains("RevokedCertificate"), "{err}");
    assert!(revoked.listing().contains("role=enroll"), "the pending key survives every refusal");

    let mut stale = Core::with_crl(false, crl(&[]), NOW - 3 * 86_400);
    stale.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let cred = user_credential(stale.pending_pub(), stale.pending_sign(), 9);
    let err = stale.ctl(&install_line(&cred)).unwrap_err();
    assert!(err.contains("72 hours old") || err.contains("CRL refused"), "{err}");
    assert!(stale.listing().contains("role=enroll"));

    let mut old_crl = crl(&[]);
    old_crl[..8].copy_from_slice(b"R9CRL002");
    let mut rejected_crl = Core::with_crl(false, old_crl, NOW - 60);
    rejected_crl.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let cred = user_credential(rejected_crl.pending_pub(), rejected_crl.pending_sign(), 9);
    assert!(rejected_crl.ctl(&install_line(&cred)).is_err());
    assert!(rejected_crl.listing().contains("role=enroll"));
}

#[test]
fn forced_reenroll_replaces_the_old_identity() {
    let mut core = Core::new(false, &[]);
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let first = user_credential(core.pending_pub(), core.pending_sign(), 1);
    core.ctl(&install_line(&first)).expect("install");
    let old_priv = core.secret_attr("!priv");
    let old_sign = core.secret_attr("!sign");

    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv? force")).expect("forced keygen");
    assert_eq!(core.mesh_ids(), 2, "the old key stays until the new credential arrives");
    assert!(!core.listing().contains("force"));
    let second = user_credential(core.pending_pub(), core.pending_sign(), 2);
    core.ctl(&install_line(&second)).expect("install");
    assert_eq!(core.mesh_ids(), 1);
    let listing = core.listing();
    assert!(listing.contains(&hex(&second)));
    assert!(!listing.contains(&old_priv) && !listing.contains(&old_sign));
    let values = core.secret_values();
    assert!(!values.contains(&old_priv) && !values.contains(&old_sign));
}

#[test]
fn install_verifies_a_delegated_issuer_from_a_canonical_credential() {
    let mut core = Core::new(false, &[]);
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let public = core.pending_pub();
    let sign_public = core.pending_sign();
    let (cred, _parent) = delegated_credential(public, sign_public, 100_002);
    core.ctl(&install_line(&cred)).expect("install via delegate");
    let listing = core.listing();
    assert!(listing.contains("parent_issuer="), "{listing}");
    assert!(listing.contains(&format!("parent_issuer={}", hex(&ISSUER))), "{listing}");
}

#[test]
fn seal_writes_both_seeds_in_a_canonical_protected_profile_and_companion() {
    let mut bare = Core::new(false, &[]);
    bare.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let cred = user_credential(bare.pending_pub(), bare.pending_sign(), 9);
    bare.ctl(&install_line(&cred)).expect("install");
    let err = bare.ctl(&format!("seal dom={DOM} vault=/v !passphrase=pw")).unwrap_err();
    assert!(err.contains("file writes are not available"), "{err}");

    let mut core = Core::new(true, &[]);
    let err = core.ctl(&format!("seal dom={DOM} vault=/v !passphrase=pw")).unwrap_err();
    assert!(err.contains("no certified mesh_id"), "{err}");
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let sign_public = core.pending_sign();
    let cred = user_credential(core.pending_pub(), sign_public, 10);
    core.ctl(&install_line(&cred)).expect("install");
    let secret = core.secret_attr("!priv");
    let sign_seed = core.secret_attr("!sign");
    let seal = format!("seal dom={DOM} vault=/adm/keys/user.vault !passphrase=machine");
    core.ctl(&seal).expect("seal");
    let raw = core.env.files.get("/adm/keys/user.vault").unwrap().clone();
    assert_eq!(&raw[..8], b"R9VAULT\0");
    assert!(!raw.windows(secret.len()).any(|w| w == secret.as_bytes()), "sealed, not plain");
    assert!(!raw.windows(sign_seed.len()).any(|w| w == sign_seed.as_bytes()));
    let digest = hex(&blake3_hash(&cred));
    let companion = format!("/adm/keys/{digest}");
    assert_eq!(core.env.files.get(&companion).unwrap(), &cred);

    let plain = crate::vault::open(b"machine", &raw).unwrap();
    let text = std::str::from_utf8(plain.bytes()).unwrap();
    assert!(text.contains(&format!("!priv={secret} !sign={sign_seed}\n")), "{text}");

    let mut fresh = Core::new(true, &[]);
    fresh.env.files.extend(core.env.files.clone());
    fresh.ctl("unlock vault=/adm/keys/user.vault !passphrase=machine").expect("unlock");
    let listing = fresh.listing();
    assert!(listing.contains("proto=mesh_id") && listing.contains("role=client"), "{listing}");
    assert!(listing.contains("uid=1001"), "{listing}");
    assert!(listing.contains("!priv?") && listing.contains("!sign?"), "{listing}");
    assert!(listing.contains(&format!("sign={}", hex(&sign_public))), "{listing}");
    assert!(!listing.contains(&secret) && !listing.contains(&sign_seed));
    assert!(fresh.ctl("unlock vault=/adm/keys/user.vault !passphrase=wrong").is_err());
}

#[test]
fn unlock_rejects_missing_or_mismatched_sign_profile_field() {
    let mut core = Core::new(true, &[]);
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let public = core.pending_pub();
    let sign_public = core.pending_sign();
    let cred = user_credential(public, sign_public, 10);
    let priv_hex = core.secret_attr("!priv");
    let sign_hex = core.secret_attr("!sign");
    let digest = hex(&blake3_hash(&cred));
    let base = format!(
        "key proto=mesh_id dom={DOM} uid=1001 issuer={} serial=10 cred={digest} !priv={priv_hex}",
        hex(&ISSUER)
    );
    let wrong_sign = hex(&DalekEd25519.pubkey_from_seed(&[0xaa; 32]));
    let cases = [
        format!("{base}\n"),
        format!("{base} !sign={sign_hex}00\n"),
        format!("{base} !sign={}\n", wrong_sign),
        format!("{base} !sign={}\n", hex(&[0u8; 32])),
        format!("{base} !sign={sign_hex} extra\n"),
    ];
    for (i, line) in cases.iter().enumerate() {
        let mut c = Core::new(true, &[]);
        c.env.files.insert(format!("/v/{digest}"), cred.clone());
        let sealed = crate::vault::seal(
            b"pw",
            line.as_bytes(),
            KdfParams { m_kib: 64, t: 1, p: 1 },
            [1; 16],
            [2; 12],
        )
        .unwrap();
        c.env.files.insert("/v/user.vault".into(), sealed);
        assert!(c.ctl("unlock vault=/v/user.vault !passphrase=pw").is_err(), "case {i}");
        assert_eq!(c.mesh_ids(), 0, "case {i} left no key");
    }
}

#[test]
fn beacon_key_pop_helper_signs_and_rejects_wrong_fields_or_replay() {
    let mut core = Core::new(false, &[]);
    core.ctl(&format!("key proto=mesh_id dom={DOM} !priv?")).expect("keygen");
    let public = core.pending_pub();
    let sign_public = core.pending_sign();
    let key = core
        .ring
        .keys()
        .iter()
        .find(|k| k.proto == ProtoKind::MeshId)
        .cloned()
        .unwrap();
    let pop = BeaconKeyPop {
        domain: Domain::from_name(DOM).0,
        node_id: node_id_from_pubkey(&public),
        static_x25519_pub: public,
        beacon_ed25519_pub: sign_public,
        issuer_id: ISSUER,
        issuer_kid: 1,
        challenge_nonce: [0x5a; 32],
    };
    let signature = sign_beacon_key_pop(&key, &pop).expect("pop signed");
    assert_eq!(
        signature,
        DalekEd25519
            .try_sign(&hex32(Some(&core.secret_attr("!sign"))).unwrap(), BEACON_KEY_POP_LABEL, &pop.encode_tbs().unwrap())
            .unwrap()
    );
    assert!(pop.verify(&signature));

    let mut wrong = pop;
    wrong.beacon_ed25519_pub = DalekEd25519.pubkey_from_seed(&[0xbb; 32]);
    assert!(sign_beacon_key_pop(&key, &wrong).is_err());
    wrong = pop;
    wrong.static_x25519_pub = X25519.pubkey_from_secret(&[0xcc; 32]);
    wrong.node_id = node_id_from_pubkey(&wrong.static_x25519_pub);
    assert!(sign_beacon_key_pop(&key, &wrong).is_err());
    wrong = pop;
    wrong.challenge_nonce = [0x01; 32];
    let other_sig = sign_beacon_key_pop(&key, &wrong).unwrap();
    assert!(wrong.verify(&other_sig));
    assert!(!pop.verify(&other_sig));

    let mut replay = BeaconKeyPopReplay::default();
    let expect_kid = KeyId::new(1).unwrap();
    replay
        .verify(
            &pop,
            &signature,
            Domain::from_name(DOM),
            IssuerId::new(ISSUER).unwrap(),
            expect_kid,
            &[0x5a; 32],
        )
        .expect("fresh challenge");
    assert!(replay
        .verify(
            &pop,
            &signature,
            Domain::from_name(DOM),
            IssuerId::new(ISSUER).unwrap(),
            expect_kid,
            &[0x5a; 32],
        )
        .is_err());
    let mut other = BeaconKeyPopReplay::default();
    for bad in [
        (Domain::from_name("other.r9"), IssuerId::new(ISSUER).unwrap(), expect_kid, [0x5a; 32]),
        (Domain::from_name(DOM), IssuerId::new([0x77; 16]).unwrap(), expect_kid, [0x5a; 32]),
        (Domain::from_name(DOM), IssuerId::new(ISSUER).unwrap(), KeyId::new(2).unwrap(), [0x5a; 32]),
        (Domain::from_name(DOM), IssuerId::new(ISSUER).unwrap(), expect_kid, [0x5b; 32]),
    ] {
        assert!(other.verify(&pop, &signature, bad.0, bad.1, bad.2, &bad.3).is_err());
    }
    let mut bad_sig = signature;
    bad_sig[0] ^= 1;
    assert!(other.verify(&pop, &bad_sig, Domain::from_name(DOM), IssuerId::new(ISSUER).unwrap(), expect_kid, &[0x5a; 32]).is_err());
}

#[test]
fn mesh_ca_and_mesh_crl_require_canonical_grammar() {
    let mut core = Core::new(false, &[]);
    let ca_pub = hex(&DalekEd25519.pubkey_from_seed(&CA_SEED));
    let bad_ca = format!("key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={ca_pub}");
    let err = core.ctl(&bad_ca).unwrap_err();
    assert!(err.contains("issuer="), "{err}");
    let bad_ca = format!("key proto=mesh_ca dom={DOM} issuer={} kid=1 pub={}", "0".repeat(32), ca_pub);
    assert!(core.ctl(&bad_ca).is_err());
    let bad_ca = format!("key proto=mesh_ca dom={DOM} issuer={} kid=1 pub={}", hex(&ISSUER), "0".repeat(64));
    assert!(core.ctl(&bad_ca).is_err());
    let old_crl = format!("key proto=mesh_crl dom={DOM} serials=9");
    let err = core.ctl(&old_crl).unwrap_err();
    assert!(err.contains("legacy inline") || err.contains("path="), "{err}");
    let old_users = format!("key proto=mesh_users dom={DOM}");
    assert!(core.ctl(&old_users).is_err());
    let _ = node_credential;
    let _ = VerifiedCrl::verify;
}
