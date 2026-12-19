#![forbid(unsafe_code)]

//! The `QTLEASED` fleet pull agent (`system.autoUpgrade.enable = true`).
//!
//! The agent watches `/n/dom/<dom>/nodes/<sysname>.nix`.  On a content
//! change it evaluates and stages the generation, activates it through the
//! resident supervisor's `TEST <gen> 60` watchdog (never an unconditional
//! `SWITCH`), waits for the network/mount transitions to settle, probes the
//! domain CRL over `/n/dom/<dom>/revoked.roar`, and only then sends
//! `CONFIRM`.  A failed probe sends nothing: the 60-second watchdog reverts
//! to the previous working generation.

use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

use crypto::mac::blake3_hash;
use r9_nixcfg::{StdFsLoader, evaluate_node_config};

use crate::generation::GenerationRoot;
use crate::supervisor::{Posted, SupervisorLink};

/// How often the agent re-reads its watched node configuration.
pub const POLL_LEASE_INTERVAL: Duration = Duration::from_secs(10);
/// How long the agent waits after `TEST` before the health probe.
pub const POST_SWITCH_SETTLE: Duration = Duration::from_secs(5);
/// The watchdog the agent always arms on `TEST`; never an unconditional switch.
pub const WATCHDOG_REVERT_SECS: u64 = 60;

fn rooted(root_prefix: &str, path: &str) -> String {
    if root_prefix.is_empty() || root_prefix == "/" {
        path.to_owned()
    } else {
        format!("{}/{}", root_prefix.trim_end_matches('/'), path.trim_start_matches('/'))
    }
}

fn read_active_digest(root_prefix: &str) -> Option<String> {
    let current = rooted(root_prefix, "/cfg/r9/current");
    let gen_id = fs::read_to_string(current).ok()?;
    let gen_id = gen_id.trim();
    if gen_id.is_empty() {
        return None;
    }
    let digest_path =
        rooted(root_prefix, &format!("/cfg/r9/generations/{gen_id}/digest.blake3"));
    let digest = fs::read_to_string(digest_path).ok()?;
    Some(digest.trim().to_owned())
}

fn file_digest(bytes: &[u8]) -> String {
    blake3_hash(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The fleet agent loop: watches `remote_nix_path`, staging and verifying
/// changes as they appear.  Never returns.
pub fn run_fleet_pull_agent(remote_nix_path: &str, default_arch: &str) -> ! {
    let mut last_seen = String::new();
    loop {
        if let Ok(bytes) = fs::read(remote_nix_path) {
            let digest = file_digest(&bytes);
            if digest != last_seen {
                match try_stage_and_verify(remote_nix_path, default_arch) {
                    Ok(Some(gen_id)) => {
                        eprintln!("r9-cfg-agent: promoted {gen_id} (digest {digest})");
                        last_seen = digest;
                    }
                    Ok(None) => {
                        last_seen = digest;
                    }
                    Err(error) => {
                        eprintln!("r9-cfg-agent: fleet update rejected ({error})");
                    }
                }
            }
        }
        thread::sleep(POLL_LEASE_INTERVAL);
    }
}

/// Evaluates, stages and verifies one fleet update through the posted
/// supervisor.  Returns the tested generation id when confirmed, `None` when
/// the canonical digest already matches the active generation.
pub fn try_stage_and_verify(
    remote_nix_path: &str,
    default_arch: &str,
) -> Result<Option<String>, String> {
    try_stage_and_verify_with(
        remote_nix_path,
        default_arch,
        "/",
        &Posted,
        POST_SWITCH_SETTLE,
    )
}

/// [`try_stage_and_verify`] with explicit root, supervisor link and settle
/// delay (host tests use a temporary root and a recording link).
pub fn try_stage_and_verify_with(
    remote_nix_path: &str,
    default_arch: &str,
    root_prefix: &str,
    link: &dyn SupervisorLink,
    settle: Duration,
) -> Result<Option<String>, String> {
    let evaluated = evaluate_node_config(&StdFsLoader, remote_nix_path, default_arch)
        .map_err(|e| format!("nixcfg eval error: {e}"))?;
    if read_active_digest(root_prefix).as_deref() == Some(evaluated.generation_blake3.as_str()) {
        return Ok(None);
    }
    let root_path = if root_prefix.is_empty() { "/" } else { root_prefix };
    let root = GenerationRoot::new(root_path);
    let compiled =
        root.write_generation(&evaluated, true, 10).map_err(|e| e.to_string())?;
    // The lockout rule: always a watchdogged TEST, never an unconditional SWITCH.
    let _ = link.rpc(&format!(
        "TEST {} {}",
        compiled.gen_id, WATCHDOG_REVERT_SECS
    ))?;
    if !settle.is_zero() {
        thread::sleep(settle);
    }
    let crl_probe = rooted(
        root_prefix,
        &format!("/n/dom/{}/revoked.roar", evaluated.spec.domain),
    );
    match fs::metadata(&crl_probe) {
        Ok(_) => {
            let _ = link.rpc("CONFIRM")?;
            Ok(Some(compiled.gen_id))
        }
        Err(error) => Err(format!(
            "post-switch health probe failed on {crl_probe} ({error}); waiting for watchdog auto-rollback"
        )),
    }
}

/// Whether `path` names a fleet node configuration under `/n/dom`.
pub fn is_fleet_node_path(path: &str) -> bool {
    let path = Path::new(path);
    path.starts_with("/n/dom") && path.extension().is_some_and(|ext| ext == "nix")
}
