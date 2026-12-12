//! `roadssrv` — the `roads` authority core.
//!
//! This workspace owns the flat-leaf wire formats, the atomic ticket /
//! `PENDING_POP` / pairwise registry, the monotonic Roaring CRL publisher and
//! the single-operator signing backend. The FROST coordinator and the 9P VFS
//! are the next slices.

#![forbid(unsafe_code)]

pub mod crl_publisher;
pub mod pop_registry;
pub mod signing;
pub mod types;

pub use crl_publisher::{CrlError, CrlPublisher, PublishedCrl, VerifiedCrl};
pub use pop_registry::{
    DEFAULT_POP_WINDOW_MS, IssuedUserRecord, PopError, PopRegistry, SerialLifecycle,
    StagedInviteTicket,
};
pub use signing::{SigningError, SingleOperatorSigner};
pub use types::{
    BUNDLE_FLAG_HAS_EDGE_CERT, CLAIM_REQ_LEN, ClaimRequest, DecodedEnrollBundle, ENROLL_BUNDLE_LEN,
    ENROLL_BUNDLE_MAGIC, POP_PROOF_LEN, POP_PROOF_MAGIC, PopProofRecord, RoadsWireError,
    SERVICE_REC_LEN, SERVICE_REC_MAGIC, SignedServiceRecord, UnsignedRoadsCert,
    decode_enroll_bundle, encode_enroll_bundle,
};
