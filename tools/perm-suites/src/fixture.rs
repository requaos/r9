//! Cluster fixtures and wire helpers shared by the permission suites.
//!
//! Every fixture is in-process.  The authorities use the same `domctl` and
//! `roadssrv` code the daemons use, policies are compiled and signed as real
//! canonical `R9RBAC\0\0` images bound to a verified `R9US` directory, files
//! are served by `fossilsrv`, and 9P requests are encoded to bytes and decoded
//! again before they reach the handler.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::identity::directory::{self, VerifiedDirectory};
use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, Domain,
    IssuerId, KeyId, ParsedCredential, Revocations, RootPin, Serial, Subject, Uid,
};
use crypto::key::{Dh25519, X25519};
use crypto::mac::{Blake3, hash_auth_domain};
use domctl::rbac_compile::compile_nix_to_ir_with_directory;
use ds::idset64::IdSet64;
use ds::tpht::store::BoxedStore;
use fossil::fs::{Fs, FsOptions};
use fossil::rbac::{CompiledPolicy, RbacCaller};
use fossilsrv::handler::{DEFAULT_CTL, FossilHandler};
use port::chan::msg::Msg as PortMsg;
use port::fid::VolatilityClass;
use port::lease::{
    LeaseCache, LeaseControl, LeaseError, LeaseHub, LeaseState, LeaseTable, LeaseWait,
};
use r9_9p::{Handler, Msg, Server, Stat};
use r9_rbac::{DecodedPolicy, PermMask, SigningParams, decode_and_verify, encode_signed_policy};
use r9_roads::{
    CrlMirror, FederatedIdentity, FederationError, ProviderRegistry, Tier, TrustedProvider,
    classify, verify_crl_mirror, verify_federated_cert,
};
use roadssrv::frost::{
    self, KeyPackage, Nonce, PublicKeyPackage, SigningPackage, generate_with_dealer,
};
use roadssrv::signing::{OperatorBinding, ThresholdSigner};
use roadssrv::types::UnsignedRoadsCert;
use roadssrv::{CrlPublisher, PublishedCrl};
use venti::blockdev::MemDevice;
use venti::index::WORDS;

/// The local domain in every suite.
pub const LAB_DOMAIN: &str = "lab.r9";
/// The second domain in the federation suite.
pub const PARTNER_DOMAIN: &str = "partner.r9";

/// Native persona UIDs for the mesh permission tests (full-width `Uid`s).
pub const GLENDA_UID: u64 = 1000;
pub const LARRY_UID: u64 = 1001;
pub const CURLY_UID: u64 = 1002;
pub const MOE_UID: u64 = 1003;
pub const BOB_UID: u64 = 1004;
pub const EVE_UID: u64 = 1005;
pub const DAN_UID: u64 = 1006;
/// Alice's full-width UID inside `partner.r9`.
pub const ALICE_PARTNER_UID: u64 = 2001;
/// Alice's explicit serving-domain UID in the signed policy row.
pub const ALICE_MAPPED_UID: u64 = 4_294_967_301;
/// Alice's full-width origin group, projected into the serving domain.
pub const ALICE_ORIGIN_GID: u64 = 9_007_199_254_740_993;
/// An explicitly configured local guest UID; never derived or anonymous.
pub const UNREGISTERED_LOCAL_UID: u64 = 9999;
/// The fixed evaluation/publication time for partner CRL tests.
pub const PARTNER_NOW_SEC: u64 = 100;

/// Serving-domain directory GIDs (including full-width values).
pub const DEV_GID: u64 = 64;
pub const STOOGES_GID: u64 = 65;
pub const PAIR_AB_GID: u64 = 66;
pub const AUDIT_GID: u64 = 67;
pub const ARCHIVE_GID: u64 = 4_294_967_297;
pub const FEDERATED_GID: u64 = 4_294_967_298;

/// The canonical signed serving directory for `lab.r9`.  The policy binds
/// its exact sequence and digest and copies only the mapped user/group labels.
const LAB_DIRECTORY_BODY: &[u8] = b"\
1000:glenda::\n\
1001:larry::\n\
1002:curly::\n\
1003:moe::\n\
1004:bob::\n\
1005:eve::\n\
1006:dan::\n\
9999:guest::\n\
4294967301:alice::\n\
g64:dev::\n\
g65:stooges::\n\
g66:pair_ab::\n\
g67:audit::\n\
g4294967297:archive::\n\
g4294967298:federated::\n";

/// The stand-alone host filesystem budget and cache.
pub const FS_OPTIONS: FsOptions = FsOptions::new(64 * 1024 * 1024, 4 * 1024 * 1024);
const FS_BYTES: usize = 64 * 1024 * 1024;
/// The canonical pair-share payload seeded into `/usr/larry/shared_ab/spec.txt`.
pub const PAIR_SHARE_PAYLOAD: &[u8] = b"Confidential_AB_Payload_9481";
/// The smallest Venti device geometry, for a compact staged fixture image.
pub const COMPACT_FS_BYTES: usize = 2 * venti::format::MIN_DEVICE_SIZE as usize;
/// A small heap/cache budget for the compact fixture image.
pub const COMPACT_FS_OPTIONS: FsOptions = FsOptions::new(64 * 1024 * 1024, 256 * 1024);

/// A message a 9P client can send.
pub type WireResult<T> = Result<T, String>;

/// Construct a nonzero full-width UID.
pub fn uid(value: u64) -> Uid {
    Uid::new(value).expect("fixture uid is nonzero")
}

/// Construct a canonical sorted group set.
pub fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).expect("sorted unique fixture gids")
}

/// Derive a deterministic 32-byte seed for a fixture persona.
pub fn derive_seed(tag: &[u8], label: &str, uid: u64) -> [u8; 32] {
    let mut hasher = Blake3::new();
    hasher.update(b"r9 perm-suites seed v1");
    hasher.update(tag);
    hasher.update(label.as_bytes());
    hasher.update(&uid.to_le_bytes());
    hasher.finalize()
}

/// Map a 9P `uname` to a native persona UID.  Anonymous names return `None`.
pub fn persona_uid(uname: &[u8]) -> Option<Uid> {
    let text = std::str::from_utf8(uname).ok()?.trim();
    if text.is_empty() || matches!(text, "anon" | "none" | "anonymous") {
        return None;
    }
    let raw = match text {
        "glenda" => GLENDA_UID,
        "larry" => LARRY_UID,
        "curly" => CURLY_UID,
        "moe" => MOE_UID,
        "bob" => BOB_UID,
        "eve" => EVE_UID,
        "dan" => DAN_UID,
        other => {
            let rest = other
                .strip_prefix("native:")
                .or_else(|| other.strip_prefix("uid:"))
                .unwrap_or(other);
            rest.parse::<u64>().ok()?
        }
    };
    Uid::new(raw).ok()
}

/// A canonical domain authority, signed `R9US` directory, and native leaf
/// credentials (`R9MC` inside `R9CRED\0\0`).
pub struct DomainAuthority {
    pub domain: &'static str,
    pub kid: u16,
    pub seed: [u8; 32],
    pub public: [u8; 32],
    pub issuer_id: IssuerId,
    pub initial_crl: Vec<u8>,
    directory_body: &'static [u8],
    directory_signature: [u8; directory::HEADER_LEN],
    directory_sequence: u64,
    identities: BTreeMap<&'static str, ParsedCredential>,
}

impl DomainAuthority {
    pub fn new(domain: &'static str, kid: u16, seed: [u8; 32]) -> Self {
        let domain_hash = hash_auth_domain(domain);
        let issuer_id = IssuerId::new(domain_hash).expect("domain hash is nonzero");
        let public = DalekEd25519.pubkey_from_seed(&seed);
        let pin = RootPin {
            domain: Domain(domain_hash),
            key: AuthorityKey {
                issuer_id,
                kid: KeyId::new(kid).expect("nonzero fixture kid"),
                ed25519_pub: public,
            },
        };
        let sequence = 1;
        let directory_signature = directory::sign(&pin, sequence, LAB_DIRECTORY_BODY, &seed)
            .expect("sign R9US directory");
        let initial_crl = CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: 1 }
            .sign(&pin, &IdSet64::new(), &[], &seed)
            .expect("sign canonical initial CRL");
        Self {
            domain,
            kid,
            seed,
            public,
            issuer_id,
            initial_crl,
            directory_body: LAB_DIRECTORY_BODY,
            directory_signature,
            directory_sequence: sequence,
            identities: BTreeMap::new(),
        }
    }

    /// The `lab.r9` authority and its native personas.
    pub fn lab() -> Self {
        let mut authority = Self::new(LAB_DOMAIN, 1, derive_seed(b"domain ca", LAB_DOMAIN, 0));
        authority.issue("larry", uid(LARRY_UID), &set(&[DEV_GID, PAIR_AB_GID]), 101);
        authority.issue("curly", uid(CURLY_UID), &set(&[DEV_GID, PAIR_AB_GID]), 102);
        authority.issue("moe", uid(MOE_UID), &set(&[DEV_GID, STOOGES_GID]), 103);
        authority.issue("bob", uid(BOB_UID), &set(&[AUDIT_GID]), 104);
        authority.issue("eve", uid(EVE_UID), &set(&[]), 105);
        authority.issue(
            "dan",
            uid(DAN_UID),
            &set(&[DEV_GID, STOOGES_GID, PAIR_AB_GID, AUDIT_GID]),
            106,
        );
        authority
    }

    pub fn root_pin(&self) -> RootPin {
        RootPin {
            domain: Domain::from_name(self.domain),
            key: AuthorityKey {
                issuer_id: self.issuer_id,
                kid: KeyId::new(self.kid).expect("nonzero fixture kid"),
                ed25519_pub: self.public,
            },
        }
    }

    /// The verified serving directory bound into policy images.
    pub fn verified_directory(&self) -> VerifiedDirectory<'_> {
        VerifiedDirectory::verify(
            &self.directory_signature,
            self.directory_body,
            &self.root_pin(),
            self.directory_sequence,
        )
        .expect("fixture R9US directory verifies")
    }

    pub fn directory_body(&self) -> &[u8] {
        self.directory_body
    }

    pub fn directory_signature(&self) -> &[u8; directory::HEADER_LEN] {
        &self.directory_signature
    }

    pub fn directory_sequence(&self) -> u64 {
        self.directory_sequence
    }

    /// Issue one canonical `R9MC` certificate and `R9CRED\0\0` credential.
    pub fn issue(
        &mut self,
        name: &'static str,
        uid: Uid,
        groups: &IdSet64,
        serial: u64,
    ) -> &ParsedCredential {
        let node_seed = derive_seed(b"domain node", name, uid.get());
        let beacon_seed = derive_seed(b"domain beacon", name, uid.get());
        let fields = CertificateFields {
            reference: CertificateRef {
                domain: Domain::from_name(self.domain),
                issuer_id: self.issuer_id,
                serial: Serial::new(serial).expect("nonzero fixture serial"),
            },
            issuer_kid: KeyId::new(self.kid).expect("nonzero fixture kid"),
            valid_from: 1,
            expires: 100,
            static_x25519_pub: X25519.pubkey_from_secret(&node_seed),
            beacon_signing_pub: DalekEd25519.pubkey_from_seed(&beacon_seed),
            subject: Subject::User(uid),
        };
        let leaf =
            BundledCertificate::sign(fields, groups, &self.seed).expect("sign canonical R9MC");
        let credential = ParsedCredential::new(leaf, None).expect("wrap canonical R9CRED");
        self.identities.insert(name, credential);
        self.identities.get(name).expect("fixture identity")
    }

    pub fn credential(&self, name: &str) -> &ParsedCredential {
        self.identities.get(name).expect("fixture identity")
    }
}

fn sign_policy(authority: &DomainAuthority, source: &str, seq: u64) -> Vec<u8> {
    let directory = authority.verified_directory();
    let ir = compile_nix_to_ir_with_directory(authority.domain, source, None, Some(&directory))
        .unwrap_or_else(|error| panic!("compile {} policy: {error}", authority.domain));
    encode_signed_policy(
        &DalekEd25519,
        &authority.seed,
        &ir.policy_tables(),
        &directory,
        &SigningParams {
            issuer_kid: authority.kid,
            flags: 0,
            policy_seq: seq,
            issued_epoch: 1,
            min_valid_epoch: 1,
        },
    )
    .expect("serialize signed canonical policy")
}

fn verify_policy(authority: &DomainAuthority, bytes: &[u8], seq: u64) -> CompiledPolicy {
    let directory = authority.verified_directory();
    let pin = authority.root_pin();
    decode_and_verify(&DalekEd25519, bytes, &pin.domain.0, seq, 1, &pin, &directory)
        .expect("verify signed canonical policy")
}

fn sign_and_verify(authority: &DomainAuthority, source: &str, seq: u64) -> CompiledPolicy {
    verify_policy(authority, &sign_policy(authority, source, seq), seq)
}

const LAB_POLICY: &str = r#"
{ mesh.rbac = {
    roles = {
      owner_larry = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/usr" = { grant = [ "walk" ]; };
          "/usr/larry" = { grant = [ "walk" "read" "write" "append" "create" "remove" "stat" "wstat" "lease_read" "lease_write" ]; };
          "/usr/larry/shared_ab" = { grant = [ "walk" "read" "write" "append" "create" "remove" "stat" "wstat" "lease_read" "lease_write" ]; };
          "/usr/larry/private" = { grant = [ "walk" "read" "write" "append" "create" "remove" "stat" "wstat" "lease_read" "lease_write" ]; };
        };
      };
      pair_ab = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/usr" = { grant = [ "walk" ]; };
          "/usr/larry" = { grant = [ "walk" ]; };
          "/usr/larry/shared_ab" = { grant = [ "walk" "read" "stat" "lease_read" ]; };
        };
      };
      owner_moe = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/usr" = { grant = [ "walk" ]; };
          "/usr/moe" = { grant = [ "walk" "read" "write" "append" "create" "remove" "stat" "wstat" "lease_read" "lease_write" ]; };
          "/usr/moe/collab" = { grant = [ "walk" "read" "write" "append" "create" "remove" "stat" "wstat" "lease_read" "lease_write" ]; };
        };
      };
      stooges = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/usr" = { grant = [ "walk" ]; };
          "/usr/moe" = { grant = [ "walk" ]; };
          "/usr/moe/collab" = { grant = [ "walk" "read" "write" "append" "create" "stat" "lease_read" "lease_write" ]; };
        };
      };
      guest_public = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/usr" = { guardrailDeny = [ "walk" ]; };
          "/usr/larry/shared_ab" = { guardrailDeny = [ "walk" ]; };
          "/pub" = { grant = [ "walk" "read" "stat" ]; };
        };
      };
      rbac_admin = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/adm" = { grant = [ "walk" ]; };
          "/adm/ctl" = { grant = [ "walk" "read" "write" "stat" ]; };
        };
      };
    };
    anonymous = {
      enable = true;
      permCeiling = [ "walk" "read" "stat" ];
      acls = {
        "/" = { grant = [ "walk" ]; };
        "/usr" = { guardrailDeny = [ "walk" ]; };
        "/usr/larry/shared_ab" = { guardrailDeny = [ "walk" ]; };
        "/pub" = { grant = [ "walk" "read" "stat" ]; };
      };
    };
    memberships = {
      owner_larry = [ "local:1001" ];
      pair_ab = [ "local:1001" "local:1002" ];
      owner_moe = [ "local:1003" ];
      stooges = [ __STOOGES__ ];
      guest_public = [ "local:1005" ];
      rbac_admin = [ "local:1001" ];
    };
    principalOverrides = {
      "local:1002" = {
        acls."/usr/moe/collab" = { deny = [ "write" "append" "create" "remove" "wstat" ]; };
      };
      "local:1003" = {
        acls."/usr/larry/shared_ab" = { deny = [ "walk" ]; };
      };
    };
}; }
"#;

/// Compile the Suite 1 policy at `seq`.  `larry_in_stooges` is the group
/// leadership switch the hot-reload test flips.
pub fn compile_lab_policy(
    authority: &DomainAuthority,
    seq: u64,
    larry_in_stooges: bool,
) -> CompiledPolicy {
    verify_policy(authority, &lab_policy_bytes(authority, seq, larry_in_stooges), seq)
}

/// The signed Suite 1 policy image, for the real `/adm/ctl` `rbac-reload`.
pub fn lab_policy_bytes(authority: &DomainAuthority, seq: u64, larry_in_stooges: bool) -> Vec<u8> {
    let members = if larry_in_stooges {
        r#""local:1001" "local:1002" "local:1003""#
    } else {
        r#""local:1002" "local:1003""#
    };
    sign_policy(authority, &LAB_POLICY.replace("__STOOGES__", members), seq)
}

const FEDERATED_POLICY: &str = r#"
{ mesh.rbac = {
    roles = {
      owner_larry = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/usr" = { grant = [ "walk" ]; };
          "/usr/larry" = { grant = [ "walk" "read" "write" "append" "create" "remove" "stat" "wstat" "lease_read" "lease_write" ]; };
          "/usr/larry/private" = { grant = [ "walk" "read" "write" "append" "create" "remove" "stat" "wstat" "lease_read" "lease_write" ]; };
        };
      };
      federated_guest = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/usr" = { guardrailDeny = [ "walk" ]; };
          "/pub" = { grant = [ "walk" "read" "stat" ]; };
          "/federated" = { grant = [ "walk" ]; };
          "/federated/public" = { grant = [ "walk" "read" "stat" ]; };
        };
      };
      federated_member = {
        includes = [ "federated_guest" ];
        acls = {
          "/federated" = { grant = [ "walk" ]; };
          "/federated/alice" = { grant = [ "walk" "read" "write" "append" "create" "stat" "lease_read" "lease_write" ]; };
        };
      };
      unregistered_guest = {
        acls = {
          "/" = { grant = [ "walk" ]; };
          "/usr" = { guardrailDeny = [ "walk" ]; };
          "/pub" = { grant = [ "walk" "read" "stat" ]; };
          "/federated" = { grant = [ "walk" ]; };
          "/federated/public" = { grant = [ "walk" "read" "stat" ]; };
        };
      };
    };
    anonymous = {
      enable = true;
      permCeiling = [ "walk" "read" "stat" ];
      acls = {
        "/" = { grant = [ "walk" ]; };
        "/usr" = { guardrailDeny = [ "walk" ]; };
        "/pub" = { grant = [ "walk" "read" "stat" ]; };
        "/federated" = { grant = [ "walk" ]; };
        "/federated/public" = { grant = [ "walk" "read" "stat" ]; };
      };
    };
    roadsProviders."partner.r9" = {
      slot = 1;
      enabled = true;
      groupCeiling = [ "archive" "federated" ];
      allowedPermCeiling = [ "walk" "read" "write" "append" "create" "stat" "lease_read" "lease_write" ];
      defaultRoles = [ "federated_guest" ];
      groupClaims = { "archive" = { role = "federated_member"; required = []; }; };
      projections = { "9007199254740993" = "archive"; };
      mappings = { "2001" = "4294967301"; };
      maxCrlStalenessSec = 300;
    };
    memberships = {
      owner_larry = [ "local:1001" ];
      federated_member = [ "partner.r9:2001" ];
      unregistered_guest = [ "local:9999" ];
    };
}; }
"#;

/// Compile the Suite 3 policy: native ownership, public/federated scopes,
/// and a trusted `partner.r9` provider.
pub fn compile_federated_policy(authority: &DomainAuthority, seq: u64) -> CompiledPolicy {
    sign_and_verify(authority, FEDERATED_POLICY, seq)
}

const MAIL_POLICY: &str = r#"
{ mesh.rbac = {
    roles = {
      mail_curly = {
        acls = {
          "/" = { grant = [ "walk" "read" "stat" ]; };
          "/mail" = { grant = [ "walk" "read" "stat" ]; };
          "/mail/box" = { grant = [ "walk" "read" "stat" ]; };
          "/mail/box/curly" = { grant = [ "walk" "read" "stat" "lease_read" "lease_write" ]; };
          "/mail/box/curly/mbox" = { grant = [ "walk" "read" "stat" ]; };
          "/mail/fs" = { grant = [ "walk" "read" "stat" ]; };
          "/mail/fs/mbox" = { __CURLY_MAILBOX__ };
        };
      };
      mail_guest = {
        acls = {
          "/" = { grant = [ "walk" "read" "stat" ]; };
          "/mail" = { grant = [ "walk" "read" "stat" ]; };
          "/mail/box" = { grant = [ "walk" "read" "stat" ]; };
          "/mail/box/curly" = { guardrailDeny = [ "walk" "read" "stat" ]; };
          "/mail/fs" = { grant = [ "walk" "read" "stat" ]; };
          "/mail/fs/mbox" = { guardrailDeny = [ "walk" "read" "stat" ]; };
        };
      };
    };
    anonymous = {
      enable = true;
      permCeiling = [ "walk" "read" "stat" ];
      acls = {
        "/" = { grant = [ "walk" "read" "stat" ]; };
        "/mail" = { grant = [ "walk" "read" "stat" ]; };
        "/mail/box" = { grant = [ "walk" "read" "stat" ]; };
        "/mail/box/curly" = { guardrailDeny = [ "walk" "read" "stat" ]; };
        "/mail/fs" = { grant = [ "walk" "read" "stat" ]; };
        "/mail/fs/mbox" = { guardrailDeny = [ "walk" "read" "stat" ]; };
      };
    };
    memberships = {
      mail_curly = [ "local:1002" ];
      mail_guest = [ "local:1003" "local:1005" ];
    };
}; }
"#;

/// Compile the Suite 5 policy used by both the Fossil storage tree and the
/// native `upas` server.  `curly_mailbox_read` is the live-demotion switch.
pub fn compile_mail_policy(
    authority: &DomainAuthority,
    seq: u64,
    curly_mailbox_read: bool,
) -> CompiledPolicy {
    verify_policy(authority, &mail_policy_bytes(authority, seq, curly_mailbox_read), seq)
}

/// The signed Suite 5 policy image.
pub fn mail_policy_bytes(
    authority: &DomainAuthority,
    seq: u64,
    curly_mailbox_read: bool,
) -> Vec<u8> {
    let mailbox = if curly_mailbox_read {
        r#"grant = [ "walk" "read" "stat" "lease_read" ];"#
    } else {
        r#"grant = [ "walk" ]; narrow = [ "read" "stat" "lease_read" ];"#
    };
    sign_policy(authority, &MAIL_POLICY.replace("__CURLY_MAILBOX__", mailbox), seq)
}

/// The in-process `partner.r9` threshold authority.  Its group key signs
/// canonical `R9MC` credentials and `R9CRL\0\0\0` lists with a real 2-of-3
/// FROST ceremony.
pub struct PartnerAuthority {
    pub domain: &'static str,
    pub kid: u16,
    pub roads_hash: [u8; 16],
    seed: [u8; 32],
    public: PublicKeyPackage,
    key_packages: Vec<KeyPackage>,
    signer: ThresholdSigner,
    next_request: u64,
    next_nonce: u64,
}

impl PartnerAuthority {
    pub fn new(domain: &'static str, kid: u16, seed: [u8; 32]) -> Self {
        let (mut key_packages, public) = generate_with_dealer(2, 3, &seed).expect("FROST dealer");
        key_packages.sort_by_key(|package| package.identifier);
        let operators: Vec<(Uid, OperatorBinding)> = key_packages
            .iter()
            .map(|package| {
                (operator_uid(package.identifier), OperatorBinding::new(package.identifier, domain))
            })
            .collect();
        let signer =
            ThresholdSigner::new(kid, domain, public.clone(), operators).expect("threshold signer");
        Self {
            domain,
            kid,
            roads_hash: hash_auth_domain(domain),
            seed,
            public,
            key_packages,
            signer,
            next_request: 1,
            next_nonce: 1,
        }
    }

    pub fn ca_pub(&self) -> [u8; 32] {
        self.public.ca_pub()
    }

    pub fn root_pin(&self) -> RootPin {
        self.signer.root_pin()
    }

    pub fn trusted_provider(&self) -> TrustedProvider {
        TrustedProvider::new(
            1,
            self.domain,
            self.kid,
            self.ca_pub(),
            set(&[ALICE_ORIGIN_GID]),
            PermMask::ALL_V1,
        )
        .expect("trusted provider")
    }

    pub fn registry(&self) -> ProviderRegistry {
        let mut registry = ProviderRegistry::new();
        registry.add(self.trusted_provider()).expect("provider registry");
        registry
    }

    fn node_seed(&self, roads_uid: Uid) -> [u8; 32] {
        derive_seed(b"partner node", self.domain, roads_uid.get())
    }

    /// The deterministic X25519 peer key an authenticated channel presents.
    pub fn peer_pub(&self, roads_uid: Uid) -> [u8; 32] {
        X25519.pubkey_from_secret(&self.node_seed(roads_uid))
    }

    /// Issue a flat canonical user credential with a 2-of-3 FROST signature.
    pub fn issue_user_cert(
        &mut self,
        serial: u64,
        roads_uid: Uid,
        groups: IdSet64,
    ) -> ParsedCredential {
        let static_x25519_pub = X25519.pubkey_from_secret(&self.node_seed(roads_uid));
        let beacon_signing_pub = DalekEd25519.pubkey_from_seed(&derive_seed(
            b"partner beacon",
            self.domain,
            roads_uid.get(),
        ));
        let unsigned = UnsignedRoadsCert::new_user(
            self.kid,
            1,
            100,
            serial,
            roads_uid,
            groups,
            self.roads_hash,
            static_x25519_pub,
            beacon_signing_pub,
        )
        .expect("unsigned canonical roads credential");
        self.sign_mesh_cert(unsigned)
    }

    fn sign_mesh_cert(&mut self, unsigned: UnsignedRoadsCert) -> ParsedCredential {
        let request = self.next_request();
        self.signer.begin_mesh_cert(request, unsigned).expect("begin FROST certificate");
        let nonces = self.commit_round1(request);
        let package_bytes =
            self.signer.export_round2_package(request).expect("round2 package").to_vec();
        let package = SigningPackage::from_bytes(&package_bytes).expect("signing package");
        for (identifier, nonce) in nonces {
            let key_package = self
                .key_packages
                .iter()
                .find(|package| package.identifier == identifier)
                .expect("key package")
                .clone();
            let share = frost::sign(&package, &nonce, &key_package).expect("FROST share");
            let _ = self
                .signer
                .submit_frost_round2(operator_uid(identifier), request, &share.to_bytes())
                .expect("submit FROST share");
        }
        self.signer.finish_mesh_cert(request).expect("finish FROST credential")
    }

    /// Publish the next canonical CRL with a 2-of-3 FROST signature.
    pub fn publish_crl(&mut self, publisher: &mut CrlPublisher) -> PublishedCrl {
        let request = self.next_request();
        self.signer.begin_crl(request, publisher).expect("begin FROST CRL");
        let nonces = self.commit_round1(request);
        let package_bytes =
            self.signer.export_round2_package(request).expect("round2 package").to_vec();
        let package = SigningPackage::from_bytes(&package_bytes).expect("signing package");
        for (identifier, nonce) in nonces {
            let key_package = self
                .key_packages
                .iter()
                .find(|package| package.identifier == identifier)
                .expect("key package")
                .clone();
            let share = frost::sign(&package, &nonce, &key_package).expect("FROST share");
            let _ = self
                .signer
                .submit_frost_round2(operator_uid(identifier), request, &share.to_bytes())
                .expect("submit FROST share");
        }
        self.signer.finish_crl(request, publisher).expect("finish FROST CRL")
    }

    fn commit_round1(&mut self, request: [u8; 16]) -> Vec<(u16, Nonce)> {
        let threshold = self.public.threshold() as usize;
        let chosen: Vec<KeyPackage> = self.key_packages.iter().take(threshold).cloned().collect();
        let mut nonces = Vec::with_capacity(chosen.len());
        for key_package in chosen {
            let randomness = self.next_randomness(key_package.identifier);
            let (nonce, commitment) =
                frost::commit(&key_package, &randomness).expect("FROST commitment");
            self.signer
                .submit_frost_round1(
                    operator_uid(key_package.identifier),
                    request,
                    &commitment.to_bytes(),
                )
                .expect("submit FROST commitment");
            nonces.push((key_package.identifier, nonce));
        }
        nonces
    }

    fn next_request(&mut self) -> [u8; 16] {
        let mut request = [0u8; 16];
        request[0..8].copy_from_slice(&self.next_request.to_le_bytes());
        request[8..16].copy_from_slice(&self.roads_hash[..8]);
        self.next_request = self.next_request.saturating_add(1);
        request
    }

    fn next_randomness(&mut self, identifier: u16) -> [u8; 64] {
        let counter = self.next_nonce;
        self.next_nonce = self.next_nonce.saturating_add(1);
        let mut hasher = Blake3::new();
        hasher.update(b"r9 perm-suites frost nonce v1");
        hasher.update(&self.seed);
        hasher.update(&self.roads_hash);
        hasher.update(&counter.to_le_bytes());
        hasher.update(&identifier.to_le_bytes());
        let first = hasher.finalize();
        let mut hasher = Blake3::new();
        hasher.update(b"r9 perm-suites frost nonce v1 second");
        hasher.update(&self.seed);
        hasher.update(&counter.to_le_bytes());
        hasher.update(&identifier.to_le_bytes());
        let second = hasher.finalize();
        let mut out = [0u8; 64];
        out[0..32].copy_from_slice(&first);
        out[32..64].copy_from_slice(&second);
        out
    }
}

fn operator_uid(identifier: u16) -> Uid {
    Uid::new(3000 + u64::from(identifier)).expect("nonzero operator uid")
}

/// Verify a `partner.r9` credential and report the tier it is cryptographically
/// entitled to.
pub fn classify_partner(registry: &ProviderRegistry, cert: &ParsedCredential) -> Tier {
    classify(Some(cert.leaf()), &hash_auth_domain(LAB_DOMAIN), registry)
}

/// The explicit local caller a verified federated identity enters as.
///
/// The signed policy's `PrincipalTable` row must exist for the exact
/// `(provider_slot, origin uid)` tuple; the caller carries that slot, the
/// full-width origin UID, and the full-width granted origin groups.  An absent
/// row is denied outright (no derived UID and no anonymous downgrade).
pub fn ingress_caller(policy: &DecodedPolicy, identity: &FederatedIdentity) -> Option<RbacCaller> {
    policy.principal(identity.provider_slot, identity.roads_uid).map(|_| {
        RbacCaller::federated(
            identity.provider_slot,
            identity.roads_uid,
            identity.granted_groups.clone(),
        )
    })
}

/// The explicit mapped UID carried by the signed policy's principal row.
pub fn policy_mapped_uid(policy: &DecodedPolicy, identity: &FederatedIdentity) -> Option<Uid> {
    policy
        .principal(identity.provider_slot, identity.roads_uid)
        .map(|principal| principal.mapped_uid)
}

/// Whether the identity has an explicit policy row.
pub fn is_registered(policy: &DecodedPolicy, identity: &FederatedIdentity) -> bool {
    policy.principal(identity.provider_slot, identity.roads_uid).is_some()
}

struct PartnerEmptyRevocations {
    domain: Domain,
}

impl Revocations for PartnerEmptyRevocations {
    fn domain(&self) -> Domain {
        self.domain
    }

    fn min_valid_epoch(&self) -> u16 {
        1
    }

    fn is_certificate_revoked(&self, _: CertificateRef) -> bool {
        false
    }

    fn is_user_revoked(&self, _: Domain, _: Uid) -> bool {
        false
    }
}

/// Verify a partner canonical CRL image and return its mirror.
pub fn verify_partner_crl(
    partner: &PartnerAuthority,
    bytes: &[u8],
    min_seq: u64,
) -> Result<CrlMirror, FederationError> {
    verify_crl_mirror(&partner.trusted_provider(), bytes, min_seq, PARTNER_NOW_SEC, PARTNER_NOW_SEC)
}

/// Verify a partner leaf credential through `r9-roads`.
pub fn verify_partner_leaf(
    partner: &PartnerAuthority,
    cert: &ParsedCredential,
    crl: Option<&CrlMirror>,
) -> Result<FederatedIdentity, FederationError> {
    let Subject::User(roads_uid) = cert.leaf().fields.subject else {
        return Err(FederationError::MissingUserRole);
    };
    let peer_pub = partner.peer_pub(roads_uid);
    let registry = partner.registry();
    match crl {
        Some(mirror) => {
            let fresh = mirror.fresh(PARTNER_NOW_SEC)?;
            verify_federated_cert(cert, &registry, &peer_pub, 10, &fresh)
        }
        None => {
            let empty = PartnerEmptyRevocations { domain: Domain(partner.roads_hash) };
            verify_federated_cert(cert, &registry, &peer_pub, 10, &empty)
        }
    }
}

/// The in-memory Fossil filesystem served by `fossilsrv`.
pub type MemFs = Fs<MemDevice, BoxedStore<WORDS>>;
/// The Suite 1/3 handler type.
pub type LabHandler = FossilHandler<MemDevice, BoxedStore<WORDS>>;

/// A serialized Fossil image.  Opening it for another principal is another
/// 9P connection to the same bytes, and committing it writes the changes
/// back for the next connection.
#[derive(Clone)]
pub struct FossilImage {
    bytes: Vec<u8>,
}

impl FossilImage {
    /// A freshly formatted image with the fixture tree.
    pub fn seeded() -> Self {
        let mut fs =
            MemFs::format(MemDevice::new(FS_BYTES), FS_OPTIONS).expect("format fossil image");
        seed_tree(&mut fs);
        Self::from_fs(fs)
    }

    /// A freshly formatted image with the fixture tree on the smallest Venti
    /// geometry, small enough to stage through a guest backchannel per run.
    pub fn seeded_compact() -> Self {
        let mut fs = MemFs::format(MemDevice::new(COMPACT_FS_BYTES), COMPACT_FS_OPTIONS)
            .expect("format compact fossil image");
        seed_tree(&mut fs);
        Self::from_fs(fs)
    }

    /// The serialized image bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn from_fs(fs: MemFs) -> Self {
        let device = fs.into_store().into_device();
        Self { bytes: device.bytes().to_vec() }
    }

    /// Open a 9P session over a copy of the image, with `policy` attached.
    pub fn open(&self, policy: &CompiledPolicy) -> P9Session<LabHandler> {
        self.open_with_trust(policy, None)
    }

    /// Open the raw filesystem over a copy of the image, with `policy`
    /// attached, for callers that present an explicit verified `RbacCaller`.
    pub fn open_fs(&self, policy: &CompiledPolicy) -> MemFs {
        let device = MemDevice::from_bytes(&self.bytes);
        let mut fs = MemFs::open(device, FS_OPTIONS).expect("open fossil image");
        fs.attach_rbac(policy.clone());
        fs
    }

    /// Open a session whose `/adm/ctl` `rbac-reload` trusts `trust_key`.
    pub fn open_with_trust(
        &self,
        policy: &CompiledPolicy,
        trust_key: Option<[u8; 32]>,
    ) -> P9Session<LabHandler> {
        let fs = self.open_fs(policy);
        let handler = LabHandler::new(fs, FS_OPTIONS, DEFAULT_CTL.to_vec(), trust_key);
        P9Session::new(handler)
    }

    /// Persist a session's filesystem changes back into an image.
    pub fn persist(session: P9Session<LabHandler>) -> Self {
        let handler = session.into_handler();
        let fs = handler.into_fs().expect("filesystem present");
        Self::from_fs(fs)
    }
}

fn seed_tree(fs: &mut MemFs) {
    for dir in [
        b"usr".as_slice(),
        b"usr/larry".as_slice(),
        b"usr/larry/shared_ab".as_slice(),
        b"usr/larry/private".as_slice(),
        b"usr/moe".as_slice(),
        b"usr/moe/collab".as_slice(),
        b"pub".as_slice(),
        b"federated".as_slice(),
        b"federated/public".as_slice(),
        b"federated/alice".as_slice(),
        b"mail".as_slice(),
        b"mail/box".as_slice(),
        b"mail/box/curly".as_slice(),
        b"mail/box/larry".as_slice(),
        b"mail/box/moe".as_slice(),
    ] {
        fs.mkdir(dir).expect("fixture directory");
    }
    write_file(fs, b"usr/larry/shared_ab/spec.txt", PAIR_SHARE_PAYLOAD);
    write_file(fs, b"usr/larry/private/notes.txt", b"larry private notes");
    write_file(fs, b"usr/moe/collab/plan.txt", b"Plan_Alpha");
    write_file(fs, b"pub/readme.txt", b"lab public readme");
    write_file(fs, b"federated/public/notice.txt", b"federated public notice");
    write_file(fs, b"federated/alice/secret.txt", b"alice federated payload");
    write_file(fs, b"mail/box/curly/mbox", PRIVATE_MBOX);
}

fn write_file(fs: &mut MemFs, path: &[u8], data: &[u8]) {
    fs.create(path).expect("fixture file");
    fs.write(path, 0, data).expect("fixture write");
}

/// A 9P client over an in-process [`Server`].  Every request is encoded and
/// decoded through the shared wire codec before the handler sees it.
pub struct P9Session<H: Handler> {
    server: Server<H>,
    handler: H,
    next_fid: u32,
    next_tag: u16,
}

impl<H: Handler> P9Session<H> {
    pub fn new(handler: H) -> Self {
        Self { server: Server::new(), handler, next_fid: 1, next_tag: 1 }
    }

    pub fn handler(&self) -> &H {
        &self.handler
    }

    pub fn handler_mut(&mut self) -> &mut H {
        &mut self.handler
    }

    pub fn into_handler(self) -> H {
        self.handler
    }

    fn next_fid(&mut self) -> u32 {
        let fid = self.next_fid;
        self.next_fid = self.next_fid.saturating_add(1);
        fid
    }

    fn rpc(&mut self, mut message: Msg) -> WireResult<Msg> {
        let tag = self.next_tag;
        self.next_tag = self.next_tag.wrapping_add(1).max(1);
        message.set_tag(tag);
        let bytes = message.to_vec().ok_or_else(|| "9P encode failed".to_string())?;
        let (request, used) =
            Msg::decode(&bytes).ok_or_else(|| "9P request decode failed".to_string())?;
        if used != bytes.len() {
            return Err("9P request had trailing bytes".to_string());
        }
        let reply = self.server.handle(request, &mut self.handler);
        let reply_bytes = reply.to_vec().ok_or_else(|| "9P reply encode failed".to_string())?;
        let (reply, used) =
            Msg::decode(&reply_bytes).ok_or_else(|| "9P reply decode failed".to_string())?;
        if used != reply_bytes.len() {
            return Err("9P reply had trailing bytes".to_string());
        }
        match reply {
            Msg::Rerror { ename, .. } => Err(String::from_utf8_lossy(&ename).into_owned()),
            other => Ok(other),
        }
    }

    pub fn attach(&mut self, uname: &str, aname: &str) -> WireResult<u32> {
        let fid = self.next_fid();
        let reply = self.rpc(Msg::Tattach {
            tag: 0,
            fid,
            afid: r9_9p::NOFID,
            uname: uname.as_bytes().to_vec(),
            aname: aname.as_bytes().to_vec(),
        })?;
        match reply {
            Msg::Rattach { .. } => Ok(fid),
            other => Err(format!("unexpected attach reply: {other:?}")),
        }
    }

    pub fn walk(&mut self, fid: u32, names: &[&str]) -> WireResult<u32> {
        let newfid = self.next_fid();
        let reply = self.rpc(Msg::Twalk {
            tag: 0,
            fid,
            newfid,
            wname: names.iter().map(|name| name.as_bytes().to_vec()).collect(),
        })?;
        match reply {
            Msg::Rwalk { wqid, .. } if wqid.len() == names.len() => Ok(newfid),
            Msg::Rwalk { wqid, .. } => {
                Err(format!("walk truncated after {} of {} names", wqid.len(), names.len()))
            }
            other => Err(format!("unexpected walk reply: {other:?}")),
        }
    }

    pub fn walk_path(&mut self, start: u32, names: &[&str]) -> WireResult<u32> {
        let mut fid = start;
        for name in names {
            fid = self.walk(fid, &[*name])?;
        }
        Ok(fid)
    }

    pub fn open(&mut self, fid: u32, mode: u8) -> WireResult<()> {
        let reply = self.rpc(Msg::Topen { tag: 0, fid, mode })?;
        match reply {
            Msg::Ropen { .. } => Ok(()),
            other => Err(format!("unexpected open reply: {other:?}")),
        }
    }

    pub fn create(&mut self, fid: u32, name: &str, perm: u32, mode: u8) -> WireResult<()> {
        let reply =
            self.rpc(Msg::Tcreate { tag: 0, fid, name: name.as_bytes().to_vec(), perm, mode })?;
        match reply {
            Msg::Rcreate { .. } => Ok(()),
            other => Err(format!("unexpected create reply: {other:?}")),
        }
    }

    pub fn read(&mut self, fid: u32, offset: i64, count: u32) -> WireResult<Vec<u8>> {
        let reply = self.rpc(Msg::Tread { tag: 0, fid, offset, count })?;
        match reply {
            Msg::Rread { data, .. } => Ok(data),
            other => Err(format!("unexpected read reply: {other:?}")),
        }
    }

    pub fn read_all(&mut self, fid: u32) -> WireResult<Vec<u8>> {
        let mut out = Vec::new();
        let mut offset = 0i64;
        loop {
            let chunk = self.read(fid, offset, 8192)?;
            if chunk.is_empty() {
                return Ok(out);
            }
            offset = offset.saturating_add(chunk.len() as i64);
            out.extend_from_slice(&chunk);
        }
    }

    pub fn write(&mut self, fid: u32, offset: i64, data: &[u8]) -> WireResult<u32> {
        let reply = self.rpc(Msg::Twrite { tag: 0, fid, offset, data: data.to_vec() })?;
        match reply {
            Msg::Rwrite { count, .. } => Ok(count),
            other => Err(format!("unexpected write reply: {other:?}")),
        }
    }

    pub fn stat(&mut self, fid: u32) -> WireResult<Stat> {
        let reply = self.rpc(Msg::Tstat { tag: 0, fid })?;
        match reply {
            Msg::Rstat { stat, .. } => {
                Stat::decode(&stat).map(|(stat, _)| stat).ok_or_else(|| "bad stat".to_string())
            }
            other => Err(format!("unexpected stat reply: {other:?}")),
        }
    }

    pub fn remove(&mut self, fid: u32) -> WireResult<()> {
        let reply = self.rpc(Msg::Tremove { tag: 0, fid })?;
        match reply {
            Msg::Rremove { .. } => Ok(()),
            other => Err(format!("unexpected remove reply: {other:?}")),
        }
    }

    pub fn clunk(&mut self, fid: u32) -> WireResult<()> {
        let reply = self.rpc(Msg::Tclunk { tag: 0, fid })?;
        match reply {
            Msg::Rclunk { .. } => Ok(()),
            other => Err(format!("unexpected clunk reply: {other:?}")),
        }
    }
}

/// A lease table over the heap TPHT store, with a controllable clock.
pub type LeaseStore = BoxedStore<8>;
pub const LEASE_BLOCKS: usize = 256;

pub struct LeaseLab {
    pub hub: LeaseHub<LeaseStore>,
    clock: Arc<AtomicU64>,
}

impl LeaseLab {
    pub fn new(now_ms: u64) -> Self {
        let table = LeaseTable::new(LEASE_BLOCKS).expect("lease table");
        Self { hub: LeaseHub::new(table), clock: Arc::new(AtomicU64::new(now_ms)) }
    }

    pub fn now_ms(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }

    pub fn advance(&self, delta_ms: u64) {
        self.clock.fetch_add(delta_ms, Ordering::SeqCst);
    }

    pub fn wait(&self, wait: &LeaseWait) -> Result<u64, LeaseError> {
        let clock = self.clock.clone();
        self.hub.wait(wait, &move || clock.load(Ordering::SeqCst))
    }

    pub fn table(&self) -> &LeaseTable<LeaseStore> {
        self.hub.table()
    }
}

/// A pooled connection's Control sink; it records every `Tlease_revoke`.
pub struct CapturingControl {
    calls: Mutex<Vec<(u16, PortMsg)>>,
}

impl CapturingControl {
    pub fn new() -> Self {
        Self { calls: Mutex::new(Vec::new()) }
    }

    pub fn calls(&self) -> Vec<(u16, PortMsg)> {
        self.calls.lock().map(|calls| calls.clone()).unwrap_or_default()
    }

    pub fn take(&self) -> Vec<(u16, PortMsg)> {
        self.calls.lock().map(|mut calls| std::mem::take(&mut *calls)).unwrap_or_default()
    }
}

impl Default for CapturingControl {
    fn default() -> Self {
        Self::new()
    }
}

impl LeaseControl for CapturingControl {
    fn send_revoke(&self, tag: u16, message: &PortMsg) -> Result<(), LeaseError> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push((tag, message.clone()));
        }
        Ok(())
    }
}

/// A per-client leased page cache that counts the reads that crossed the
/// wire.
pub struct ClientCache {
    pub uid: u32,
    pub cache: LeaseCache,
    pub wire_reads: u64,
}

impl ClientCache {
    pub fn new(uid: u32) -> Self {
        Self { uid, cache: LeaseCache::new(), wire_reads: 0 }
    }

    pub fn attach_lease(&mut self, qid: u64, lease_gen: u64) {
        self.cache.set_class(qid, VolatilityClass::Leased, lease_gen);
    }

    /// A cached read, or one wire fetch that fills the cache.
    pub fn read(&mut self, qid: u64, server: &[u8]) -> Vec<u8> {
        if let Some(data) = self.cache.lookup(qid, 0, server.len() as u32) {
            return data;
        }
        self.wire_reads = self.wire_reads.saturating_add(1);
        if !server.is_empty() {
            let page_len = 4096usize;
            let padded_len = server.len().div_ceil(page_len) * page_len;
            let mut page = vec![0u8; padded_len];
            page[..server.len()].copy_from_slice(server);
            self.cache.store(qid, 0, &page);
        }
        server.to_vec()
    }

    /// Apply the revoked block range and count the reads that must miss.
    pub fn revoke(&mut self, qid: u64, start_block: u32, end_block: u32) -> usize {
        self.cache.revoke(qid, start_block, end_block)
    }
}

/// A write capability that names the lease generation it was minted under.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct LeaseCapability {
    pub qid_path: u64,
    pub client_id: u32,
    pub lease_gen: u64,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum LeaseRefusal {
    StaleGeneration { held: u64, current: u64 },
    ForgedClient { client_id: u32, qid_path: u64 },
    Lease(LeaseError),
}

impl LeaseCapability {
    /// Validate a write capability against the authoritative lease record.
    /// Generation mismatch and client splicing both fail closed.
    pub fn check_write(&self, table: &LeaseTable<LeaseStore>) -> Result<(), LeaseRefusal> {
        let record =
            table.record(self.qid_path).ok_or(LeaseRefusal::Lease(LeaseError::NotFound))?;
        if record.state() != LeaseState::Exclusive {
            return Err(LeaseRefusal::Lease(LeaseError::Conflict));
        }
        if record.lease_gen() != self.lease_gen {
            return Err(LeaseRefusal::StaleGeneration {
                held: self.lease_gen,
                current: record.lease_gen(),
            });
        }
        let readers =
            table.readers(self.qid_path).ok_or(LeaseRefusal::Lease(LeaseError::NotFound))?;
        if !readers.contains(self.client_id) {
            return Err(LeaseRefusal::ForgedClient {
                client_id: self.client_id,
                qid_path: self.qid_path,
            });
        }
        Ok(())
    }
}

/// The Suite 5 `mbox` bytes: one private message from Larry to Curly.
pub const PRIVATE_MBOX: &[u8] = b"From larry@lab.r9 Sat Dec 12 00:00:00 2026\n\
From: larry@lab.r9\n\
To: curly@lab.r9\n\
Subject: Suite 5 private mail\n\
Date: Sat, 12 Dec 2026 00:00:00 +0000\n\
Message-ID: <suite5-private@lab.r9>\n\
\n\
Larry private mailbox body.\n";

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::OREAD;

    #[test]
    fn compact_seeded_image_carries_the_canonical_pair_share_tree() {
        let image = FossilImage::seeded_compact();
        assert_eq!(image.bytes().len(), COMPACT_FS_BYTES);
        assert_eq!(&image.bytes()[..8], b"R9VENTI1");
        let authority = DomainAuthority::lab();
        let policy = compile_lab_policy(&authority, 1, true);

        let mut larry = image.open(&policy);
        let root = larry.attach("native:1001", "/").expect("larry attach");
        let spec = larry
            .walk_path(root, &["usr", "larry", "shared_ab", "spec.txt"])
            .expect("canonical spec.txt");
        larry.open(spec, OREAD).expect("spec open");
        assert_eq!(larry.read_all(spec).expect("spec read"), PAIR_SHARE_PAYLOAD);
        let private = larry
            .walk_path(root, &["usr", "larry", "private", "notes.txt"])
            .expect("canonical private/notes.txt");
        larry.open(private, OREAD).expect("notes open");
        assert_eq!(larry.read_all(private).expect("notes read"), b"larry private notes");

        let mut curly = image.open(&policy);
        let root = curly.attach("native:1002", "/").expect("curly attach");
        let spec = curly
            .walk_path(root, &["usr", "larry", "shared_ab", "spec.txt"])
            .expect("curly pair read");
        curly.open(spec, OREAD).expect("curly spec open");
        assert_eq!(curly.read_all(spec).expect("curly read"), PAIR_SHARE_PAYLOAD);

        let mut moe = image.open(&policy);
        let root = moe.attach("native:1003", "/").expect("moe attach");
        assert!(moe.walk(root, &["usr", "larry", "shared_ab"]).is_err());
    }
}
