//! `roadssrv` — the `roads` authority core.
//!
//! This workspace owns the flat-leaf wire formats, the atomic ticket /
//! `PENDING_POP` / pairwise registry, the monotonic Roaring CRL publisher,
//! the single-operator and RFC 9591 FROST signing backends, and the
//! synthetic `/mnt/roads` 9P namespace.

#![forbid(unsafe_code)]

pub mod crl_publisher;
pub mod frost;
pub mod pop_registry;
pub mod signing;
pub mod types;
pub mod vfs;

pub use crl_publisher::{CrlError, CrlPublisher, PublishedCrl, StagedCrl, VerifiedCrl};
pub use frost::{
    COMMITMENT_LEN, FrostError, KeyPackage, Nonce, NonceCommitment, PublicKeyPackage,
    SIGNATURE_SHARE_LEN, SignatureShare, SigningPackage,
};
pub use pop_registry::{
    DEFAULT_POP_WINDOW_MS, IssuedUserRecord, PopError, PopRegistry, SerialLifecycle,
    StagedInviteTicket,
};
pub use signing::{
    AuthoritySigner, CeremonyStatus, FrostPhase, OperatorBinding, SigningError,
    SingleOperatorSigner, ThresholdSigner,
};
pub use types::{
    BUNDLE_FLAG_HAS_EDGE_CERT, CLAIM_REQ_LEN, ClaimRequest, DecodedEnrollBundle, ENROLL_BUNDLE_LEN,
    ENROLL_BUNDLE_MAGIC, POP_PROOF_LEN, POP_PROOF_MAGIC, PopProofRecord, RoadsWireError,
    SERVICE_REC_LEN, SERVICE_REC_MAGIC, SignedServiceRecord, UnsignedRoadsCert,
    decode_enroll_bundle, encode_enroll_bundle,
};
pub use vfs::{RoadsVfs, SessionIdentity};
