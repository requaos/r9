//! `enrollsrv`'s pure core: the claim wire formats, atomic ticket
//! redemption, certificate minting, the POP state machine, and the
//! synthetic 9P namespace.
//!
//! `docs/enrollsrv-claim-responder-design.md`.

#![forbid(unsafe_code)]

pub mod cert_signer;
pub mod crl;
#[cfg(feature = "issue-v2")]
pub mod issue_v2;
pub mod namespace;
pub mod pop_tracker;
pub mod service;
pub mod ticket_store;
pub mod wire_bundle;
