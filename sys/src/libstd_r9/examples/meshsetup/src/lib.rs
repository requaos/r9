//! `meshsetup` — guided mesh domain and user provisioning for r9 nodes.
//!
//! The library core is host-testable: every persistent path is rooted under
//! an injectable `root` (tests pass a temporary directory), randomness comes
//! from [`RandomSource`], and the factotum ctl and cpusrv readiness probes are
//! traits. The CLI shell lives in `main.rs`.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

pub mod cpusrv;
pub mod directory;
pub mod fsutil;
pub mod net;
pub mod provision;
pub mod runtime;
pub mod state;

use std::fs::File;
use std::io::Read;
use std::time::{SystemTime, UNIX_EPOCH};

pub use crate::cpusrv::{CpusrvControl, CpusrvOutcome, CpusrvSpec, LiveCpusrv, ensure_cpusrv};
pub use crate::fsutil::{Ctl, FileCtl};
pub use crate::net::{DetectedEndpoint, FsView, NicChoice, RootFs, detect_endpoint};
pub use crate::provision::{
    CreateParams, CreateReport, Invitation, InviteParams, JoinParams, JoinReport,
    OfflineInviteMaterial, append_user_vault_secrets, create_domain, invite_client, join_domain,
    parse_offline_invite,
};
pub use crate::runtime::{
    ActivateReport, CtlProjectionReport, ProjectionReport, ShowReport, VerifyReport, activate,
    project_factotum, project_runtime, show, verify,
};
pub use crate::state::{
    COMPUTE_GID, CPU_ACCESS_GID, DEFAULT_DOMAIN, DEFAULT_EPOCH, DEFAULT_KID, DEFAULT_PORT,
    DEFAULT_UID, DEFAULT_USER, Groups, IMPORT_GID, StateKind, default_user_groups, format_groups,
    parse_groups, read_public_key, validate_domain, validate_endpoint_address, validate_name,
    validate_port,
};

/// Atomically publish canonical offline enrollment file bytes.
pub fn write_enrollment_bundle(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    crate::fsutil::write_atomic(path, bytes, crate::fsutil::PUBLIC_MODE)
}

/// Fills caller-provided buffers with random bytes.
pub trait RandomSource {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), String>;
}

/// The live random source: `#c/urandom` on r9, `/dev/urandom` on the host.
pub struct OsRandom;

impl RandomSource for OsRandom {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), String> {
        for path in ["#c/urandom", "/dev/urandom"] {
            if let Ok(mut file) = File::open(path)
                && file.read_exact(out).is_ok()
            {
                return Ok(());
            }
        }
        Err("no random source (#c/urandom or /dev/urandom)".to_string())
    }
}

pub(crate) fn random32(
    random: &mut dyn RandomSource,
) -> Result<zeroize::Zeroizing<[u8; 32]>, String> {
    let mut out = zeroize::Zeroizing::new([0u8; 32]);
    random.fill(&mut out[..])?;
    if out.iter().all(|&b| b == 0) {
        return Err("random source returned all zero bytes".to_string());
    }
    Ok(out)
}

/// Seconds since 1970.
pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}
