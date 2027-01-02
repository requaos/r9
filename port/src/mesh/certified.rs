//! Canonical certified export control parsing, root validation, persistent
//! listener state, successor publication handling, detached-session registry,
//! namespace coordination, and per-connection certified server exchange.
use super::*;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};

use crate::callback::CallbackKind;
use crate::chan::msg::Msg;
pub use crate::chan::EXT_RESUME_SELECTOR;
use crate::clock;
use crate::devcons::{random_u64, unix_seconds};
use crate::devmnt::{FactotumRpcChan, MntAuthError, MntIo};
use crate::exportfs::{
    CertifiedExport, ExportAuthority, ExportObjectId, ExportSession, ExportVfs,
    FidMetadataHook, FidMetadataSnapshot, RbacPolicyHandle, RenameCoordinator, RenameRequest,
    RenameTransaction, ResumeAdopter, ResumedExport, ServerBootstrapDriver,
    SuccessorDisposition, is_root_lost_error,
};
use crate::lease::LeaseBroker;
use crate::mcslock::{Lock, LockNode};
use crate::mesh_stats::OwnerKind;
use crate::quota_enforcer::{
    PrincipalMeterTable, ServingAuthorityKey, SYSTEM_AUTH_TIER, VerifiedIdentity,
};
use crate::ras::OpenFormat;
use crypto::identity::{
    GROUP_LIMITS, ParsedCredential, Principal, Revocations, RootPin, Uid, VerifiedCredential,
    directory,
};
use crypto::key::DalekEd25519;
use ds::idset64::IdSet64;
use r9_identity_store::{
    Authorized, Checkpoint, Current, Pair, PolicyLimits, Publication, RECEIPT_LEN, Source,
    verify_receipt,
};
use r9_identity_transport::{Body, Kind, Rpc, server_done};
use r9_rbac::membership::EffectiveGroups;
use r9_rbac::{DecodedPolicy, PermMask, ResolvedPrincipalCtx, decode_and_verify};

const DENIED: &str = "mesh: certified export refused";
const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 1 << 20, referenced_bytes: 4 << 20, sets: GROUP_LIMITS };

/// Maximum concurrent active export connections per listener.
pub const MAX_ACTIVE_CONNECTIONS: usize = 32;
/// Maximum tracked FIDs across one listener (32 connections x 1024 FIDs).
pub const MAX_NAMESPACE_ENTRIES: usize = MAX_ACTIVE_CONNECTIONS * 1024;
/// Detached certified sessions retained per listener.
pub const MAX_DETACHED_SESSIONS: usize = 32;
/// Detached-session retention (5 minutes of monotonic time).
pub const DETACHED_TTL_MS: u64 = 300_000;
/// Resume selector wire value length.
pub const LEN_RESUME_SELECTOR: usize = 32;
/// Bounded wait for a rename exclusive gate acquisition.
pub const RENAME_GATE_TIMEOUT_MS: u64 = 50;
/// Bounded wait for admitted operations to drain before a successor install.
pub const RELOAD_DRAIN_TIMEOUT_MS: u64 = 5_000;
/// Bounded write-to-read lease downgrade acknowledgement window.
pub const LEASE_DOWNGRADE_TIMEOUT_MS: u64 = 5_000;
/// Periodic receipt recheck interval in wall-clock seconds.
fn export_now() -> u64 {
    clock::now_ms()
}

fn wait_once() {
    #[cfg(test)]
    {
        std::thread::yield_now();
    }
    #[cfg(not(test))]
    {
        // A kproc cannot be preempted: a bare spin holds its cpu with IRQs
        // masked, and on the timebase cpu that freezes every deadline and
        // device interrupt (06-15 b018).  Park one tick instead.
        let _ = crate::kproc::sleep_ms(1);
    }
}

/// Serializes publication polls.  A token, not a spin lock: a poller holds
/// it across the publication file reads (blocking mount RPCs), so a
/// contender must park and retry, never spin — a spinning kproc on cpu 0
/// masks its timer IRQ and freezes the timebase (06-15 b018).
struct PollGate {
    held: crate::mcslock::BusyCell<()>,
    #[cfg(test)]
    parks: core::sync::atomic::AtomicUsize,
}

struct PollGuard<'a> {
    _gate: &'a PollGate,
    _held: crate::mcslock::BusyGuard<'a, ()>,
}

impl PollGate {
    const fn new() -> PollGate {
        PollGate {
            held: crate::mcslock::BusyCell::new(()),
            #[cfg(test)]
            parks: core::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn acquire(&self) -> PollGuard<'_> {
        loop {
            if let Some(held) = self.held.enter() {
                return PollGuard { _gate: self, _held: held };
            }
            #[cfg(test)]
            self.parks.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            #[cfg(test)]
            std::thread::yield_now();
            #[cfg(not(test))]
            {
                if crate::kproc::sleep_ms(1).is_err() {
                    let _ = crate::devmnt::contention_park("mesh: publication poll in progress");
                }
            }
        }
    }

    #[cfg(test)]
    fn parks(&self) -> usize {
        self.parks.load(core::sync::atomic::Ordering::Relaxed)
    }
}

fn admission_wait_pause() {
    #[cfg(test)]
    {
        std::thread::yield_now();
    }
    #[cfg(not(test))]
    {
        let _ = crate::kproc::sleep_ms(1);
    }
}

fn take_holder<T>(holder: &Arc<Lock<Option<T>>>) -> Option<T> {
    let node = LockNode::new();
    let mut guard = holder.lock(&node);
    guard.take()
}

fn put_holder<T>(holder: &Arc<Lock<Option<T>>>, value: T) {
    let node = LockNode::new();
    let mut guard = holder.lock(&node);
    *guard = Some(value);
}

/// Frozen export `mode=` operand. Defaults to read-only.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportMode {
    ReadOnly,
    ReadWrite,
}

impl ExportMode {
    pub const fn is_writable(self) -> bool {
        matches!(self, ExportMode::ReadWrite)
    }
}

/// Frozen export `telemetry=` operand. Defaults to none.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TelemetryMode {
    None,
    Mesh,
}

impl TelemetryMode {
    pub const fn is_enabled(self) -> bool {
        matches!(self, TelemetryMode::Mesh)
    }
}

/// Validated canonical `export` control configuration. Parsing is pure and has
/// no listener, namespace, or filesystem side effects.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportConfig {
    pub port: u16,
    pub profile: String,
    pub rpc_path: String,
    pub user: String,
    pub uid: Uid,
    pub epoch_floor: u16,
    pub publication_dir: String,
    pub receipt: String,
    pub witness_pubkey_file: String,
    pub root: String,
    pub mode: ExportMode,
    pub telemetry: TelemetryMode,
    pub quota: Option<String>,
}

impl ExportConfig {
    pub fn user_bytes(&self) -> &[u8] {
        self.user.as_bytes()
    }

    /// Export root components below `/`; empty for the explicit `root=/` case.
    pub fn root_components(&self) -> Vec<&str> {
        root_components(&self.root).expect("validated export root")
    }
}

fn root_components(root: &str) -> Result<Vec<&str>> {
    validate_export_root(root)?;
    if root == "/" {
        return Ok(Vec::new());
    }
    Ok(root[1..].split('/').collect())
}

/// Validate the frozen `root=` operand: nonempty, absolute, NUL-free, and no
/// empty, `.`, or `..` path component. `root=/` is explicitly allowed.
pub fn validate_export_root(root: &str) -> Result<()> {
    if root.is_empty() || !root.starts_with('/') || root.as_bytes().contains(&0) {
        return Err(DENIED);
    }
    if root == "/" {
        return Ok(());
    }
    for part in root[1..].split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(DENIED);
        }
    }
    Ok(())
}

fn validate_common_fields(
    port: u16,
    profile: &str,
    rpc_path: &str,
    user: &str,
) -> Result<()> {
    if port == 0
        || !(1..=64).contains(&profile.len())
        || !profile.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        || !rpc_path.starts_with('/')
        || !component(user.as_bytes())
        || matches!(user, "none" | "root")
    {
        return Err(DENIED);
    }
    Ok(())
}

/// Parse the frozen export grammar after the `export` verb:
/// `<port> <profile> <rpc-path> <user> <uid> <epoch-floor> <publication-dir>
/// <receipt> <witness-pubkey-file> root=<absolute-path> [mode=ro|rw]
/// [telemetry=none|mesh]`.
pub fn parse_export_fields<'a>(
    mut words: impl Iterator<Item = &'a str>,
) -> Result<ExportConfig> {
    let port = parse_u16(words.next().ok_or(DENIED)?)?;
    let profile = words.next().ok_or(DENIED)?;
    let rpc_path = words.next().ok_or(DENIED)?;
    let user = words.next().ok_or(DENIED)?;
    validate_common_fields(port, profile, rpc_path, user)?;
    let uid = words.next().ok_or(DENIED)?.parse::<Uid>().map_err(|_| DENIED)?;
    let epoch_floor = parse_u16(words.next().ok_or(DENIED)?)?;
    let publication_dir = words.next().ok_or(DENIED)?;
    let receipt = words.next().ok_or(DENIED)?;
    let witness_pubkey_file = words.next().ok_or(DENIED)?;
    if epoch_floor == 0
        || ![publication_dir, receipt, witness_pubkey_file]
            .iter()
            .all(|path| path.starts_with('/'))
    {
        return Err(DENIED);
    }
    let root = words.next().ok_or(DENIED)?.strip_prefix("root=").ok_or(DENIED)?;
    validate_export_root(root)?;
    let mut mode = ExportMode::ReadOnly;
    let mut telemetry = TelemetryMode::None;
    let mut quota: Option<String> = None;
    // 0: mode or telemetry or quota or end; 1: telemetry or quota or end;
    // 2: quota or end; 3: end only.
    let mut stage = 0u8;
    while let Some(token) = words.next() {
        if let Some(value) = token.strip_prefix("quota=") {
            if stage > 2 || !value.starts_with('/') || value.as_bytes().contains(&0) {
                return Err(DENIED);
            }
            quota = Some(String::from(value));
            stage = 3;
            continue;
        }
        match stage {
            0 => {
                if let Some(value) = token.strip_prefix("mode=") {
                    mode = match value {
                        "ro" => ExportMode::ReadOnly,
                        "rw" => ExportMode::ReadWrite,
                        _ => return Err(DENIED),
                    };
                    stage = 1;
                } else if let Some(value) = token.strip_prefix("telemetry=") {
                    telemetry = match value {
                        "none" => TelemetryMode::None,
                        "mesh" => TelemetryMode::Mesh,
                        _ => return Err(DENIED),
                    };
                    stage = 2;
                } else {
                    return Err(DENIED);
                }
            }
            1 => {
                let Some(value) = token.strip_prefix("telemetry=") else {
                    return Err(DENIED);
                };
                telemetry = match value {
                    "none" => TelemetryMode::None,
                    "mesh" => TelemetryMode::Mesh,
                    _ => return Err(DENIED),
                };
                stage = 2;
            }
            _ => return Err(DENIED),
        }
    }
    Ok(ExportConfig {
        port,
        profile: String::from(profile),
        rpc_path: String::from(rpc_path),
        user: String::from(user),
        uid,
        epoch_floor,
        publication_dir: String::from(publication_dir),
        receipt: String::from(receipt),
        witness_pubkey_file: String::from(witness_pubkey_file),
        root: String::from(root),
        mode,
        telemetry,
        quota,
    })
}

/// Parse one complete canonical `export ...` control line. Pure: rejects
/// legacy/no-root/versioned/extra/misplaced operands before any side effect.
pub fn parse_export_control(line: &str) -> Result<ExportConfig> {
    let mut words = line.split_whitespace();
    if words.next() != Some("export") {
        return Err(DENIED);
    }
    parse_export_fields(words)
}

/// One mount table entry's replayable provenance. Contains metadata only, never
/// a backend `Mnt`, `FID`, or copied `Chan`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NamespaceMount {
    pub mount_id: u64,
    pub mount_point: Vec<u8>,
    pub flags: u16,
    pub kind: crate::pgrp::MountRecordKind,
    pub spec: Vec<u8>,
    pub aname: Vec<u8>,
}

/// Immutable snapshot of the caller-visible mount topology and each mount's
/// reattachment provenance, captured before worker dispatch under `iseve`.
/// The mapped-user worker reconstructs a fresh namespace from this blueprint;
/// backend FIDs and mount `Chan`s are never copied into it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NamespaceBlueprint {
    pub slash: Vec<u8>,
    pub dot: Vec<u8>,
    pub mounts: Vec<NamespaceMount>,
}

impl NamespaceBlueprint {
    pub fn capture() -> Result<NamespaceBlueprint> {
        let hooks = ns_hooks()?;
        let pgrp = (hooks.pgrp)().ok_or(DENIED)?;
        let slash = ChanGuard::new((hooks.slash)().ok_or(DENIED)?);
        let dot = ChanGuard::new((hooks.dot)().ok_or(DENIED)?);
        let slash_path = if slash.get().path.is_empty() {
            b"/".to_vec()
        } else {
            slash.get().path.clone()
        };
        let dot_path = if dot.get().path.is_empty() {
            b"/".to_vec()
        } else {
            dot.get().path.clone()
        };
        let mounts = {
            let node = LockNode::new();
            let guard = pgrp.lock(&node);
            // Replay only export storage, not caller control devices or services:
            // chan_vfs::admit_mounts is that rule. The reconstructed root supplies
            // the boot slash.
            chan_vfs::admit_mounts(guard.detailed_mount_snapshot(), &slash_path)
        };
        Ok(NamespaceBlueprint { slash: slash_path, dot: dot_path, mounts })
    }
}

fn read_bounded(chan: &mut Chan, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        let offset = bytes.len();
        let n = (limit + 1 - offset).min(4096);
        bytes.try_reserve(n).map_err(|_| DENIED)?;
        bytes.resize(offset + n, 0);
        let got = crate::namec::pread(chan, &mut bytes[offset..], offset as u64)? as usize;
        if got > n || offset + got > limit {
            return Err(DENIED);
        }
        bytes.truncate(offset + got);
        if got == 0 {
            return Ok(bytes);
        }
    }
}

fn file(path: &str, limit: usize) -> Result<Vec<u8>> {
    let mut chan = ChanGuard::new(open_ns(path.as_bytes(), OREAD)?);
    read_bounded(chan.get_mut(), limit)
}

fn file_in_namespace(
    namespace: &chan_vfs::ReconstructedNamespace,
    path: &str,
    limit: usize,
) -> Result<Vec<u8>> {
    let resolved = crate::namec::namec(
        path.as_bytes(),
        namespace.slash(),
        namespace.dot(),
        namespace.pgrp(),
        NamecMode::Open,
    )
    .map_err(|_| DENIED)?;
    let opened = match crate::namec::open_chan_mount_aware(&resolved, OREAD, namespace.pgrp()) {
        Ok(chan) => chan,
        Err(_) => {
            crate::namec::close_chan(&resolved);
            return Err(DENIED);
        }
    };
    crate::namec::close_chan(&resolved);
    let mut chan = ChanGuard::new(opened);
    read_bounded(chan.get_mut(), limit)
}

fn component(name: &[u8]) -> bool {
    !matches!(name, b"" | b"." | b"..") && !name.contains(&b'/') && !name.contains(&0)
}

fn valid_export_path(path: &[u8]) -> bool {
    if path.is_empty() || path[0] != b'/' || path.contains(&0) || path.ends_with(b"/") && path != b"/" {
        return false;
    }
    if path == b"/" {
        return true;
    }
    path[1..].split(|&b| b == b'/').all(|part| {
        component(part) && core::str::from_utf8(part).is_ok()
    })
}

fn validate_rename_paths(old_path: &[u8], new_path: &[u8]) -> Result<()> {
    if old_path == b"/" || !valid_export_path(old_path) || !valid_export_path(new_path) {
        return Err(DENIED);
    }
    if old_path == new_path {
        return Err(DENIED);
    }
    // A rename into its own descendant would form a cycle.
    if new_path.len() > old_path.len()
        && new_path.starts_with(old_path)
        && new_path.get(old_path.len()) == Some(&b'/')
    {
        return Err(DENIED);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Resume selectors and the detached-session registry (OD-12)
// ---------------------------------------------------------------------------

/// Opaque server-generated 32-byte detached-session selector. It is never
/// derived from the session capability token.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ResumeSelector([u8; LEN_RESUME_SELECTOR]);

impl ResumeSelector {
    pub fn from_bytes(bytes: [u8; LEN_RESUME_SELECTOR]) -> ResumeSelector {
        ResumeSelector(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; LEN_RESUME_SELECTOR] {
        &self.0
    }

    /// Generate a fresh nonzero selector distinct from `cap_token` and every
    /// selector for which `used` returns true.
    pub fn generate(
        cap_token: &[u8; 32],
        mut used: impl FnMut(&[u8; LEN_RESUME_SELECTOR]) -> bool,
    ) -> core::result::Result<ResumeSelector, &'static str> {
        for _ in 0..64 {
            let mut bytes = [0u8; LEN_RESUME_SELECTOR];
            for chunk in bytes.chunks_mut(8) {
                chunk.copy_from_slice(&random_u64().to_le_bytes());
            }
            if bytes == [0u8; LEN_RESUME_SELECTOR]
                || &bytes == cap_token
                || bytes.iter().all(|&b| b == bytes[0])
            {
                continue;
            }
            if !used(&bytes) {
                return Ok(ResumeSelector(bytes));
            }
        }
        Err("mesh: resume selector generation failed")
    }
}

/// Encode the exact `EXT_RESUME_SELECTOR` record (`type[1] reserved[1]
/// len[2] value[32] padding[4]`).
pub fn encode_resume_selector_record(selector: &ResumeSelector) -> Vec<u8> {
    let mut out = Vec::with_capacity(40);
    out.push(crate::chan::EXT_RESUME_SELECTOR.trailing_zeros() as u8);
    out.push(0);
    out.extend_from_slice(&(LEN_RESUME_SELECTOR as u16).to_le_bytes());
    out.extend_from_slice(selector.as_bytes());
    out.extend_from_slice(&[0u8; 4]);
    out
}

/// Extract a resume selector from a parsed TLV area. Only advisory bit 10 is
/// accepted, its length must be exactly 32, and a set mask bit must match a
/// present record.
pub fn decode_resume_selector_tlv(
    mask: u16,
    area: &[u8],
) -> core::result::Result<Option<ResumeSelector>, &'static str> {
    let has_bit = mask & EXT_RESUME_SELECTOR != 0;
    let mut pos = 0usize;
    let mut found = None;
    while pos < area.len() {
        let header = area.get(pos..pos + 4).ok_or("mesh: malformed extension area")?;
        if header[1] != 0 {
            return Err("mesh: malformed extension area");
        }
        let rec_type = header[0];
        if rec_type >= 16 {
            return Err("mesh: malformed extension area");
        }
        let len = u16::from_le_bytes([header[2], header[3]]) as usize;
        let padded = (4 + len).checked_add(7).ok_or("mesh: malformed extension area")? & !7;
        let end = pos.checked_add(padded).ok_or("mesh: malformed extension area")?;
        let record = area.get(pos..end).ok_or("mesh: malformed extension area")?;
        if len < record.len() - 4 && record[4 + len..].iter().any(|&b| b != 0) {
            return Err("mesh: malformed extension area");
        }
        if rec_type == EXT_RESUME_SELECTOR.trailing_zeros() as u8 {
            if !has_bit || len != LEN_RESUME_SELECTOR || found.is_some() {
                return Err("mesh: malformed resume selector");
            }
            let value: [u8; LEN_RESUME_SELECTOR] =
                record[4..4 + len].try_into().map_err(|_| "mesh: malformed resume selector")?;
            if value == [0u8; LEN_RESUME_SELECTOR] {
                return Err("mesh: malformed resume selector");
            }
            found = Some(ResumeSelector::from_bytes(value));
        }
        pos = end;
    }
    if pos != area.len() {
        return Err("mesh: malformed extension area");
    }
    if has_bit && found.is_none() {
        return Err("mesh: malformed resume selector");
    }
    Ok(found)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SelectorRejection {
    Unknown,
    Active,
    Ambiguous,
    WrongExport,
    WrongIdentity,
    WrongLeaf,
    WrongParent,
    WrongPeer,
    WrongEpoch,
    Expired,
    Full,
    Invalid,
}

impl SelectorRejection {
    pub const fn ename(self) -> &'static str {
        match self {
            SelectorRejection::Unknown => "mesh: unknown resume selector",
            SelectorRejection::Active => "mesh: session already active",
            SelectorRejection::Ambiguous => "mesh: ambiguous resume selector",
            SelectorRejection::WrongExport => "mesh: resume export mismatch",
            SelectorRejection::WrongIdentity => "mesh: resume identity mismatch",
            SelectorRejection::WrongLeaf => "mesh: resume leaf mismatch",
            SelectorRejection::WrongParent => "mesh: resume parent mismatch",
            SelectorRejection::WrongPeer => "mesh: resume peer mismatch",
            SelectorRejection::WrongEpoch => "mesh: resume epoch rollback",
            SelectorRejection::Expired => "mesh: resume session expired",
            SelectorRejection::Full => "mesh: detached session table full",
            SelectorRejection::Invalid => "mesh: invalid resume selector",
        }
    }
}

/// One detached session descriptor held by the bounded listener registry.
pub struct DetachedEntry<T> {
    pub selector: ResumeSelector,
    pub export_id: u64,
    pub connection_id: u32,
    pub binding: CertifiedExport,
    pub cap_token: [u8; 32],
    pub detached_at_ms: u64,
    pub expires_at_ms: u64,
    pub payload: T,
}

/// Bounded detached-session registry keyed by opaque selector.
pub struct DetachedRegistry<T> {
    entries: BTreeMap<[u8; LEN_RESUME_SELECTOR], DetachedEntry<T>>,
    active: BTreeSet<[u8; LEN_RESUME_SELECTOR]>,
    max_entries: usize,
    ttl_ms: u64,
}

impl<T> Default for DetachedRegistry<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> DetachedRegistry<T> {
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            active: BTreeSet::new(),
            max_entries: MAX_DETACHED_SESSIONS,
            ttl_ms: DETACHED_TTL_MS,
        }
    }

    pub fn with_limits(max_entries: usize, ttl_ms: u64) -> Self {
        Self { entries: BTreeMap::new(), active: BTreeSet::new(), max_entries, ttl_ms }
    }

    pub fn detached_len(&self) -> usize {
        self.entries.len()
    }

    pub fn active_len(&self) -> usize {
        self.active.len()
    }

    pub fn uses(&self, selector: &[u8; LEN_RESUME_SELECTOR]) -> bool {
        self.active.contains(selector) || self.entries.contains_key(selector)
    }

    pub fn active_contains(&self, selector: &[u8; LEN_RESUME_SELECTOR]) -> bool {
        self.active.contains(selector)
    }

    pub fn mark_active(&mut self, selector: ResumeSelector) -> core::result::Result<(), SelectorRejection> {
        let bytes = *selector.as_bytes();
        if bytes == [0u8; LEN_RESUME_SELECTOR] {
            return Err(SelectorRejection::Invalid);
        }
        if self.active.contains(&bytes) || self.entries.contains_key(&bytes) {
            return Err(SelectorRejection::Ambiguous);
        }
        self.active.insert(bytes);
        Ok(())
    }

    pub fn clear_active(&mut self, selector: &ResumeSelector) {
        self.active.remove(selector.as_bytes());
    }

    pub fn detach(
        &mut self,
        selector: ResumeSelector,
        export_id: u64,
        connection_id: u32,
        binding: CertifiedExport,
        cap_token: [u8; 32],
        now_ms: u64,
        payload: T,
    ) -> core::result::Result<(), SelectorRejection> {
        let bytes = *selector.as_bytes();
        if bytes == [0u8; LEN_RESUME_SELECTOR] || bytes == cap_token {
            return Err(SelectorRejection::Invalid);
        }
        if self.entries.contains_key(&bytes) || self.active.contains(&bytes) {
            return Err(SelectorRejection::Ambiguous);
        }
        if self.entries.len() >= self.max_entries {
            return Err(SelectorRejection::Full);
        }
        let expires_at_ms = now_ms.saturating_add(self.ttl_ms);
        self.entries.insert(
            bytes,
            DetachedEntry {
                selector,
                export_id,
                connection_id,
                binding,
                cap_token,
                detached_at_ms: now_ms,
                expires_at_ms,
                payload,
            },
        );
        Ok(())
    }

    pub fn get(&self, selector: &ResumeSelector) -> Option<&DetachedEntry<T>> {
        self.entries.get(selector.as_bytes())
    }

    /// Remove expired entries, returning their payloads for resource cleanup.
    pub fn expire(&mut self, now_ms: u64) -> Vec<DetachedEntry<T>> {
        let due: Vec<[u8; LEN_RESUME_SELECTOR]> = self
            .entries
            .iter()
            .filter(|(_, entry)| now_ms >= entry.expires_at_ms)
            .map(|(key, _)| *key)
            .collect();
        let mut removed = Vec::with_capacity(due.len());
        for key in due {
            if let Some(entry) = self.entries.remove(&key) {
                removed.push(entry);
            }
        }
        removed
    }

    /// Remove one selector's entry regardless of validation (cleanup path).
    pub fn remove(&mut self, selector: &ResumeSelector) -> Option<DetachedEntry<T>> {
        self.entries.remove(selector.as_bytes())
    }

    pub fn drain_all(&mut self) -> Vec<DetachedEntry<T>> {
        core::mem::take(&mut self.entries).into_values().collect()
    }

    /// Snapshot of entry metadata and cloned payloads (for successor checks).
    pub fn snapshot(&self) -> Vec<DetachedEntry<T>>
    where
        T: Clone,
    {
        self.entries
            .values()
            .map(|entry| DetachedEntry {
                selector: entry.selector,
                export_id: entry.export_id,
                connection_id: entry.connection_id,
                binding: entry.binding.clone(),
                cap_token: entry.cap_token,
                detached_at_ms: entry.detached_at_ms,
                expires_at_ms: entry.expires_at_ms,
                payload: entry.payload.clone(),
            })
            .collect()
    }

    /// Validate and remove one detached entry for adoption. Validation precedes
    /// removal, so a wrong-identity attempt does not consume a valid selector.
    pub fn take_for_adoption(
        &mut self,
        selector: &[u8; LEN_RESUME_SELECTOR],
        export_id: u64,
        fresh_binding: &CertifiedExport,
        now_ms: u64,
    ) -> core::result::Result<DetachedEntry<T>, SelectorRejection> {
        if self.active.contains(selector) {
            return Err(SelectorRejection::Active);
        }
        let Some(entry) = self.entries.get(selector) else {
            return Err(SelectorRejection::Unknown);
        };
        if *selector == entry.cap_token {
            return Err(SelectorRejection::Invalid);
        }
        if now_ms >= entry.expires_at_ms {
            return Err(SelectorRejection::Expired);
        }
        if entry.export_id != export_id {
            return Err(SelectorRejection::WrongExport);
        }
        if entry.binding.origin != fresh_binding.origin
            || entry.binding.mapped != fresh_binding.mapped
            || entry.binding.user != fresh_binding.user
            || entry.binding.effective_digest != fresh_binding.effective_digest
        {
            return Err(SelectorRejection::WrongIdentity);
        }
        if entry.binding.leaf != fresh_binding.leaf {
            return Err(SelectorRejection::WrongLeaf);
        }
        if entry.binding.parent != fresh_binding.parent {
            return Err(SelectorRejection::WrongParent);
        }
        if entry.binding.peer != fresh_binding.peer {
            return Err(SelectorRejection::WrongPeer);
        }
        if fresh_binding.epoch == 0
            || fresh_binding.epoch < entry.binding.epoch
            || fresh_binding.sequence < entry.binding.sequence
        {
            return Err(SelectorRejection::WrongEpoch);
        }
        self.entries.remove(selector).ok_or(SelectorRejection::Unknown)
    }

    /// Advance one detached entry's diagnostic handshake generation after a
    /// verified successor policy install. Identity fields are unchanged.
    pub fn update_generation(
        &mut self,
        selector: &ResumeSelector,
        epoch: u16,
        sequence: u64,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(selector.as_bytes()) else {
            return false;
        };
        if epoch != 0 {
            entry.binding.epoch = epoch;
        }
        if sequence >= entry.binding.sequence {
            entry.binding.sequence = sequence;
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Listener-wide namespace index, rename gate, and admission/reloading gate
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NamespaceEntry {
    pub connection_id: u32,
    pub fid: u32,
    pub path: Vec<u8>,
    pub scope_id: u16,
    pub object: ExportObjectId,
    pub lease_mode: u8,
    pub lease_generation: u64,
    pub opened: bool,
    pub mode: u32,
    pub format: OpenFormat,
    pub effective_perms: PermMask,
}

impl NamespaceEntry {
    fn key(&self) -> (u32, u32) {
        (self.connection_id, self.fid)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenameUpdate {
    pub connection_id: u32,
    pub fid: u32,
    pub old_path: Vec<u8>,
    pub old_scope: u16,
    pub new_path: Vec<u8>,
    pub new_scope: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenamePlan {
    pub old_path: Vec<u8>,
    pub new_path: Vec<u8>,
    pub updates: Vec<RenameUpdate>,
}

/// Bounded listener-wide FID metadata index keyed `(connection_id, fid)`.
#[derive(Default)]
pub struct NamespaceIndex {
    entries: BTreeMap<(u32, u32), NamespaceEntry>,
}

impl NamespaceIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn insert(&mut self, entry: NamespaceEntry) -> core::result::Result<(), &'static str> {
        if !valid_export_path(&entry.path) {
            return Err("mesh: bad export path");
        }
        let key = entry.key();
        if !self.entries.contains_key(&key) && self.entries.len() >= MAX_NAMESPACE_ENTRIES {
            return Err("mesh: namespace index full");
        }
        self.entries.insert(key, entry);
        Ok(())
    }

    pub fn update(&mut self, entry: NamespaceEntry) -> core::result::Result<(), &'static str> {
        if !valid_export_path(&entry.path) {
            return Err("mesh: bad export path");
        }
        let key = entry.key();
        let slot = self.entries.get_mut(&key).ok_or("mesh: unknown namespace fid")?;
        *slot = entry;
        Ok(())
    }

    pub fn get(&self, connection_id: u32, fid: u32) -> Option<&NamespaceEntry> {
        self.entries.get(&(connection_id, fid))
    }

    pub fn get_mut(&mut self, connection_id: u32, fid: u32) -> Option<&mut NamespaceEntry> {
        self.entries.get_mut(&(connection_id, fid))
    }

    pub fn remove(&mut self, connection_id: u32, fid: u32) -> Option<NamespaceEntry> {
        self.entries.remove(&(connection_id, fid))
    }

    pub fn clear_connection(&mut self, connection_id: u32) -> Vec<NamespaceEntry> {
        let keys: Vec<(u32, u32)> = self
            .entries
            .keys()
            .filter(|(conn, _)| *conn == connection_id)
            .copied()
            .collect();
        keys.into_iter().filter_map(|key| self.entries.remove(&key)).collect()
    }

    pub fn entries_for_connection(&self, connection_id: u32) -> Vec<&NamespaceEntry> {
        self.entries
            .values()
            .filter(|entry| entry.connection_id == connection_id)
            .collect()
    }

    pub fn all_entries(&self) -> impl Iterator<Item = &NamespaceEntry> {
        self.entries.values()
    }

    /// Precompute every affected FID path/scope update for a rename without
    /// mutating the index. The caller holds the rename gate exclusively.
    pub fn precompute_rename(
        &self,
        old_path: &[u8],
        new_path: &[u8],
        scope_for_path: impl Fn(&[u8]) -> u16,
    ) -> core::result::Result<RenamePlan, &'static str> {
        validate_rename_paths(old_path, new_path)?;
        let source_objects: BTreeSet<ExportObjectId> = self
            .entries
            .values()
            .filter(|entry| entry.path == old_path)
            .map(|entry| entry.object)
            .collect();
        // Reject an indexed destination collision with a different object.
        for entry in self.entries.values() {
            if entry.path == new_path
                && !source_objects.contains(&entry.object)
            {
                return Err("mesh: rename destination exists");
            }
        }
        let mut updates = Vec::new();
        for entry in self.entries.values() {
            let new_entry_path = if entry.path == old_path {
                Some(new_path.to_vec())
            } else if entry.path.starts_with(old_path)
                && entry.path.get(old_path.len()) == Some(&b'/')
            {
                let mut v = new_path.to_vec();
                v.extend_from_slice(&entry.path[old_path.len()..]);
                Some(v)
            } else {
                None
            };
            let Some(new_entry_path) = new_entry_path else { continue };
            if !valid_export_path(&new_entry_path) {
                return Err("mesh: rename escape");
            }
            let new_scope = scope_for_path(&new_entry_path);
            updates.push(RenameUpdate {
                connection_id: entry.connection_id,
                fid: entry.fid,
                old_path: entry.path.clone(),
                old_scope: entry.scope_id,
                new_path: new_entry_path,
                new_scope,
            });
        }
        Ok(RenamePlan {
            old_path: old_path.to_vec(),
            new_path: new_path.to_vec(),
            updates,
        })
    }

    /// Atomically install a precomputed rename plan. Every affected entry is
    /// validated before any entry changes; a mismatch after backend mutation is
    /// reported as a fatal consistency error.
    pub fn install_rename(&mut self, plan: &RenamePlan) -> core::result::Result<(), &'static str> {
        for update in &plan.updates {
            let key = (update.connection_id, update.fid);
            let entry = self.entries.get(&key).ok_or("mesh: rename fid vanished")?;
            if entry.path != update.old_path || entry.scope_id != update.old_scope {
                return Err("mesh: rename metadata mismatch");
            }
        }
        for update in &plan.updates {
            let key = (update.connection_id, update.fid);
            let entry = self.entries.get_mut(&key).ok_or("mesh: rename fid vanished")?;
            entry.path = update.new_path.clone();
            entry.scope_id = update.new_scope;
            entry.effective_perms = PermMask::EMPTY;
        }
        Ok(())
    }

    pub fn clear_effective_perms(&mut self, connection_id: u32) {
        for entry in self.entries.values_mut() {
            if entry.connection_id == connection_id {
                entry.effective_perms = PermMask::EMPTY;
            }
        }
    }

    pub fn set_effective_perms(
        &mut self,
        connection_id: u32,
        fid: u32,
        perms: PermMask,
    ) -> bool {
        if let Some(entry) = self.entries.get_mut(&(connection_id, fid)) {
            entry.effective_perms = perms;
            true
        } else {
            false
        }
    }

    /// Move every indexed FID from `old` to `new` connection id. Returns the
    /// number of entries moved. Used when a detached session is adopted into a
    /// fresh connection.
    pub fn rekey_connection(&mut self, old: u32, new: u32) -> usize {
        if old == new {
            return 0;
        }
        let keys: Vec<(u32, u32)> = self
            .entries
            .keys()
            .filter(|(conn, _)| *conn == old)
            .copied()
            .collect();
        let mut moved = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(mut entry) = self.entries.remove(&key) {
                entry.connection_id = new;
                moved.push(entry);
            }
        }
        let mut count = 0;
        for entry in moved {
            let key = entry.key();
            if !self.entries.contains_key(&key) && self.entries.len() < MAX_NAMESPACE_ENTRIES {
                self.entries.insert(key, entry);
                count += 1;
            }
        }
        count
    }

    pub fn upsert(&mut self, entry: NamespaceEntry) {
        if !valid_export_path(&entry.path) {
            return;
        }
        let key = entry.key();
        if let Some(slot) = self.entries.get_mut(&key) {
            slot.path = entry.path;
            slot.scope_id = entry.scope_id;
            slot.object = entry.object;
            slot.lease_mode = entry.lease_mode;
            slot.lease_generation = entry.lease_generation;
            if entry.opened {
                slot.opened = true;
                slot.mode = entry.mode;
                slot.format = entry.format;
            }
        } else if self.entries.len() < MAX_NAMESPACE_ENTRIES {
            self.entries.insert(key, entry);
        }
    }

    /// Reconcile one connection's indexed FID set against the exact live
    /// session snapshot (adds missing entries, updates opened/metadata, and
    /// drops stale retired FIDs). Keeps the index bounded and exhaustive.
    pub fn reconcile_connection(
        &mut self,
        connection_id: u32,
        snapshots: &[FidMetadataSnapshot],
    ) {
        let mut keep: BTreeSet<u32> = BTreeSet::new();
        for snapshot in snapshots {
            keep.insert(snapshot.fid);
            if !valid_export_path(&snapshot.path) {
                continue;
            }
            let key = (connection_id, snapshot.fid);
            if let Some(slot) = self.entries.get_mut(&key) {
                slot.path = snapshot.path.clone();
                slot.scope_id = snapshot.scope_id;
                slot.object = snapshot.object;
                slot.lease_generation = snapshot.lease_generation;
                slot.lease_mode = snapshot.lease_mode;
                slot.opened = snapshot.opened;
            } else if self.entries.len() < MAX_NAMESPACE_ENTRIES {
                self.entries.insert(
                    key,
                    NamespaceEntry {
                        connection_id,
                        fid: snapshot.fid,
                        path: snapshot.path.clone(),
                        scope_id: snapshot.scope_id,
                        object: snapshot.object,
                        lease_mode: snapshot.lease_mode,
                        lease_generation: snapshot.lease_generation,
                        opened: snapshot.opened,
                        mode: 0,
                        format: OpenFormat::Ascii,
                        effective_perms: PermMask::EMPTY,
                    },
                );
            }
        }
        let stale: Vec<(u32, u32)> = self
            .entries
            .keys()
            .filter(|(conn, fid)| *conn == connection_id && !keep.contains(fid))
            .copied()
            .collect();
        for key in stale {
            self.entries.remove(&key);
        }
    }
}

#[derive(Default)]
struct RenameGateState {
    readers: u32,
    writer: bool,
    writers_waiting: u32,
}

/// Listener-wide shared/exclusive rename coordination gate. Ordinary
/// operations hold the shared side; a rename or successor transition holds the
/// exclusive side, acquired with a bounded wait.
#[derive(Clone)]
pub struct RenameGate {
    state: Arc<Lock<RenameGateState>>,
}

impl Default for RenameGate {
    fn default() -> Self {
        Self::new()
    }
}

impl RenameGate {
    pub fn new() -> Self {
        Self { state: Arc::new(Lock::new("mesh-rename-gate", RenameGateState::default())) }
    }

    pub fn readers(&self) -> u32 {
        let node = LockNode::new();
        self.state.lock(&node).readers
    }

    pub fn is_writing(&self) -> bool {
        let node = LockNode::new();
        self.state.lock(&node).writer
    }

    pub fn try_shared(&self) -> Option<RenameReadGuard> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        if state.writer || state.writers_waiting > 0 {
            return None;
        }
        state.readers = state.readers.saturating_add(1);
        drop(state);
        Some(RenameReadGuard { gate: self.clone() })
    }

    pub fn try_exclusive(&self) -> Option<RenameWriteGuard> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        if state.writer || state.readers > 0 {
            return None;
        }
        state.writer = true;
        drop(state);
        Some(RenameWriteGuard { gate: self.clone() })
    }

    pub fn acquire_shared(&self, timeout_ms: u64) -> core::result::Result<RenameReadGuard, &'static str> {
        let start = clock::now_ms();
        let deadline = start.saturating_add(timeout_ms);
        let max_spins = timeout_ms.saturating_mul(1024).max(1);
        let mut spins = 0u64;
        loop {
            if let Some(guard) = self.try_shared() {
                return Ok(guard);
            }
            if clock::now_ms() >= deadline || spins >= max_spins {
                return Err("mesh: rename gate busy");
            }
            spins = spins.saturating_add(1);
            wait_once();
        }
    }

    pub fn acquire_exclusive(&self, timeout_ms: u64) -> core::result::Result<RenameWriteGuard, &'static str> {
        let start = clock::now_ms();
        let deadline = start.saturating_add(timeout_ms);
        let max_spins = timeout_ms.saturating_mul(1024).max(1);
        let mut spins = 0u64;
        let mut waiting = false;
        loop {
            {
                let node = LockNode::new();
                let mut state = self.state.lock(&node);
                if !state.writer && state.readers == 0 {
                    if waiting {
                        state.writers_waiting = state.writers_waiting.saturating_sub(1);
                    }
                    state.writer = true;
                    drop(state);
                    return Ok(RenameWriteGuard { gate: self.clone() });
                }
                if !waiting {
                    state.writers_waiting = state.writers_waiting.saturating_add(1);
                    waiting = true;
                }
            }
            if clock::now_ms() >= deadline || spins >= max_spins {
                if waiting {
                    let node = LockNode::new();
                    let mut state = self.state.lock(&node);
                    state.writers_waiting = state.writers_waiting.saturating_sub(1);
                }
                return Err("mesh: rename gate busy");
            }
            spins = spins.saturating_add(1);
            wait_once();
        }
    }
}

pub struct RenameReadGuard {
    gate: RenameGate,
}

impl Drop for RenameReadGuard {
    fn drop(&mut self) {
        let node = LockNode::new();
        let mut state = self.gate.state.lock(&node);
        state.readers = state.readers.saturating_sub(1);
    }
}

pub struct RenameWriteGuard {
    gate: RenameGate,
}

impl Drop for RenameWriteGuard {
    fn drop(&mut self) {
        let node = LockNode::new();
        let mut state = self.gate.state.lock(&node);
        state.writer = false;
    }
}

#[derive(Default)]
struct AdmissionState {
    reloading: bool,
    admitted: u32,
}

/// Reloading admission gate: stops new operation admission and drains
/// already-admitted operations at the successor linearization point.
pub struct AdmissionGate {
    state: Lock<AdmissionState>,
}

impl Default for AdmissionGate {
    fn default() -> Self {
        Self::new()
    }
}

impl AdmissionGate {
    pub fn new() -> Self {
        Self { state: Lock::new("mesh-admission-gate", AdmissionState::default()) }
    }

    pub fn try_admit(&self) -> Option<AdmittedGuard<'_>> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        if state.reloading {
            return None;
        }
        state.admitted = state.admitted.saturating_add(1);
        drop(state);
        Some(AdmittedGuard { gate: self })
    }

    pub fn begin_reloading(&self) -> bool {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        if state.reloading {
            return false;
        }
        state.reloading = true;
        true
    }

    pub fn end_reloading(&self) {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        state.reloading = false;
    }

    pub fn is_reloading(&self) -> bool {
        let node = LockNode::new();
        self.state.lock(&node).reloading
    }

    pub fn admitted(&self) -> u32 {
        let node = LockNode::new();
        self.state.lock(&node).admitted
    }

    pub fn drain_within(&self, timeout_ms: u64) -> bool {
        let start = clock::now_ms();
        let deadline = start.saturating_add(timeout_ms);
        let max_spins = timeout_ms.saturating_mul(1024).max(1);
        let mut spins = 0u64;
        loop {
            if self.admitted() == 0 {
                return true;
            }
            if clock::now_ms() >= deadline || spins >= max_spins {
                return false;
            }
            spins = spins.saturating_add(1);
            wait_once();
        }
    }
}

pub struct AdmittedGuard<'a> {
    gate: &'a AdmissionGate,
}

impl Drop for AdmittedGuard<'_> {
    fn drop(&mut self) {
        let node = LockNode::new();
        let mut state = self.gate.state.lock(&node);
        state.admitted = state.admitted.saturating_sub(1);
    }
}

// ---------------------------------------------------------------------------
// Publication state, successor verification, and per-connection authority
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct PublicationSnapshot {
    ack: Checkpoint,
    pin: RootPin,
    receipt: Vec<u8>,
    witness_key: [u8; 32],
    users: Vec<u8>,
    signature: Vec<u8>,
    policy_bytes: Vec<u8>,
    crl_bytes: Vec<u8>,
}

impl PublicationSnapshot {
    pub fn checkpoint(&self) -> Checkpoint {
        self.ack
    }

    pub fn pin(&self) -> RootPin {
        self.pin
    }

    pub fn epoch(&self) -> u16 {
        self.ack.crl.fields.current_epoch
    }
}

struct PublicationInner {
    current: Option<Arc<PublicationSnapshot>>,
    generation: u64,
    fatal: Option<&'static str>,
}

pub struct PublicationPaths {
    pub dir: String,
    pub receipt: String,
}

/// One verified, immutable publication snapshot plus the stable shared RBAC
/// policy handle whose contents are swapped atomically on successor install.
pub struct PublicationState {
    paths: PublicationPaths,
    epoch_floor: u16,
    inner: Lock<PublicationInner>,
    policy: RbacPolicyHandle,
    last_now: AtomicU64,
    namespace: Option<chan_vfs::ReconstructedNamespace>,
}

pub struct StagedPublication {
    pub snapshot: PublicationSnapshot,
    pub decoded: DecodedPolicy,
    base_generation: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PublicationUpdate {
    Unchanged,
    Staged,
}

fn verify_publication_artifacts(
    pin: &RootPin,
    ack: Checkpoint,
    users: &[u8],
    signature: &[u8],
    policy_bytes: &[u8],
    crl_bytes: &[u8],
    now: u64,
) -> Result<DecodedPolicy> {
    let pair_floor = ack.pair.ok_or(DENIED)?;
    let directory = directory::VerifiedDirectory::verify(
        signature,
        users,
        pin,
        pair_floor.directory_sequence,
    )
    .map_err(|_| DENIED)?;
    let decoded = decode_and_verify(
        &DalekEd25519,
        policy_bytes,
        &pin.domain.0,
        pair_floor.policy_sequence,
        ack.crl.fields.current_epoch,
        pin,
        &directory,
    )
    .map_err(|_| DENIED)?;
    let pins = [*pin];
    let _ = Authorized::verify(
        &pins,
        LIMITS,
        ack,
        Pair { users, signature, policy: policy_bytes },
        Publication { crl: crl_bytes, published_unix: ack.crl.published_unix },
        now,
    )
    .map_err(|_| DENIED)?;
    Ok(decoded)
}

fn verify_successor_artifacts(
    prev: &PublicationSnapshot,
    receipt: &[u8],
    users: &[u8],
    signature: &[u8],
    policy_bytes: &[u8],
    crl_bytes: &[u8],
    epoch_floor: u16,
    now: u64,
    base_generation: u64,
) -> core::result::Result<StagedPublication, &'static str> {
    if receipt.len() != RECEIPT_LEN {
        return Err(DENIED);
    }
    let ack = verify_receipt(receipt, &prev.witness_key).map_err(|_| DENIED)?;
    if ack.crl.signer != prev.pin {
        return Err(DENIED);
    }
    if ack.crl.fields.current_epoch < epoch_floor || ack.pair.is_none() {
        return Err(DENIED);
    }
    ack.check_successor(prev.ack).map_err(|_| DENIED)?;
    let decoded = verify_publication_artifacts(
        &prev.pin,
        ack,
        users,
        signature,
        policy_bytes,
        crl_bytes,
        now,
    )?;
    let snapshot = PublicationSnapshot {
        ack,
        pin: prev.pin,
        receipt: receipt.to_vec(),
        witness_key: prev.witness_key,
        users: users.to_vec(),
        signature: signature.to_vec(),
        policy_bytes: policy_bytes.to_vec(),
        crl_bytes: crl_bytes.to_vec(),
    };
    if with_snapshot_view(&snapshot, now, |_| Ok(())).map_err(|_| DENIED)?.is_err() {
        return Err(DENIED);
    }
    Ok(StagedPublication { snapshot, decoded, base_generation })
}

fn with_snapshot_view<T>(
    snapshot: &PublicationSnapshot,
    now: u64,
    decide: impl FnOnce(&Current<'_>) -> core::result::Result<T, &'static str>,
) -> core::result::Result<core::result::Result<T, &'static str>, &'static str> {
    let pins = [snapshot.pin];
    let authorized = Authorized::verify(
        &pins,
        LIMITS,
        snapshot.ack,
        Pair {
            users: &snapshot.users,
            signature: &snapshot.signature,
            policy: &snapshot.policy_bytes,
        },
        Publication {
            crl: &snapshot.crl_bytes,
            published_unix: snapshot.ack.crl.published_unix,
        },
        now,
    )
    .map_err(|_| DENIED)?;
    authorized
        .with_current(snapshot.ack, now, |cur| decide(&cur))
        .map_err(|_| DENIED)
}

impl PublicationState {
    /// Production load: read bounded receipt/witness/artifacts and verify the
    /// initial snapshot through the export's reconstructed namespace.
    pub fn load(
        config: &ExportConfig,
        blueprint: &NamespaceBlueprint,
    ) -> Result<Arc<PublicationState>> {
        let namespace = chan_vfs::reconstruct_namespace(config.user_bytes(), blueprint)?;
        let witness_key: [u8; 32] = file_in_namespace(&namespace, &config.witness_pubkey_file, 32)?
            .try_into()
            .map_err(|_| DENIED)?;
        let receipt = file_in_namespace(&namespace, &config.receipt, RECEIPT_LEN)?;
        let now = unix_seconds()?;
        let mut state = PublicationState::from_artifacts(
            config.publication_dir.clone(),
            config.receipt.clone(),
            config.epoch_floor,
            witness_key,
            &receipt,
            &file_in_namespace(
                &namespace,
                &format!("{}/users", config.publication_dir),
                directory::MAX_BODY,
            )?,
            &file_in_namespace(
                &namespace,
                &format!("{}/users.sig", config.publication_dir),
                directory::HEADER_LEN,
            )?,
            &file_in_namespace(
                &namespace,
                &format!("{}/policy", config.publication_dir),
                LIMITS.image_bytes,
            )?,
            &file_in_namespace(
                &namespace,
                &format!("{}/current.crl", config.publication_dir),
                1 << 20,
            )?,
            now,
        )?;
        Arc::get_mut(&mut state).ok_or(DENIED)?.namespace = Some(namespace);
        Ok(state)
    }

    /// Host/test construction from already-loaded (but not yet trusted)
    /// artifact bytes. Performs the same witness, directory, unified-policy,
    /// CRL, and `Authorized::verify` validation as [`Self::load`].
    #[allow(clippy::too_many_arguments)]
    pub fn from_artifacts(
        dir: String,
        receipt_path: String,
        epoch_floor: u16,
        witness_key: [u8; 32],
        receipt: &[u8],
        users: &[u8],
        signature: &[u8],
        policy_bytes: &[u8],
        crl_bytes: &[u8],
        now: u64,
    ) -> Result<Arc<PublicationState>> {
        if receipt.len() != RECEIPT_LEN {
            return Err(DENIED);
        }
        let ack = verify_receipt(receipt, &witness_key).map_err(|_| DENIED)?;
        if ack.crl.fields.current_epoch < epoch_floor || ack.pair.is_none() {
            return Err(DENIED);
        }
        let pin = ack.crl.signer;
        let decoded = verify_publication_artifacts(
            &pin,
            ack,
            users,
            signature,
            policy_bytes,
            crl_bytes,
            now,
        )?;
        let snapshot = Arc::new(PublicationSnapshot {
            ack,
            pin,
            receipt: receipt.to_vec(),
            witness_key,
            users: users.to_vec(),
            signature: signature.to_vec(),
            policy_bytes: policy_bytes.to_vec(),
            crl_bytes: crl_bytes.to_vec(),
        });
        let policy = Arc::new(Lock::new("mesh-certified-rbac", decoded));
        Ok(Arc::new(PublicationState {
            paths: PublicationPaths { dir, receipt: receipt_path },
            epoch_floor,
            inner: Lock::new(
                "mesh-certified-publication",
                PublicationInner { current: Some(snapshot), generation: 1, fatal: None },
            ),
            policy,
            last_now: AtomicU64::new(now),
            namespace: None,
        }))
    }

    pub fn policy_handle(&self) -> RbacPolicyHandle {
        Arc::clone(&self.policy)
    }

    fn read_file(&self, path: &str, limit: usize) -> Result<Vec<u8>> {
        #[cfg(test)]
        {
            let hook = {
                let node = LockNode::new();
                *TEST_READ_HOOK.lock(&node)
            };
            if let Some(hook) = hook {
                hook(path);
            }
        }
        match &self.namespace {
            Some(namespace) => file_in_namespace(namespace, path, limit),
            None => file(path, limit),
        }
    }

    fn open_rw(&self, path: &str) -> Result<Chan> {
        match &self.namespace {
            Some(namespace) => {
                let resolved = crate::namec::namec(
                    path.as_bytes(),
                    namespace.slash(),
                    namespace.dot(),
                    namespace.pgrp(),
                    NamecMode::Open,
                )
                .map_err(|_| DENIED)?;
                let opened = crate::namec::open_chan_mount_aware(&resolved, ORDWR, namespace.pgrp());
                crate::namec::close_chan(&resolved);
                opened.map_err(|_| DENIED)
            }
            None => open_ns(path.as_bytes(), ORDWR),
        }
    }

    pub fn current_snapshot(&self) -> Option<Arc<PublicationSnapshot>> {
        let node = LockNode::new();
        self.inner.lock(&node).current.clone()
    }

    pub fn pin(&self) -> Result<RootPin> {
        self.current_snapshot().map(|s| s.pin).ok_or(DENIED)
    }

    pub fn serving_authority_key(&self) -> Result<ServingAuthorityKey> {
        Ok(ServingAuthorityKey::from_pin(&self.pin()?))
    }

    pub fn epoch(&self) -> Result<u16> {
        self.current_snapshot().map(|s| s.ack.crl.fields.current_epoch).ok_or(DENIED)
    }

    pub fn generation(&self) -> u64 {
        let node = LockNode::new();
        self.inner.lock(&node).generation
    }

    pub fn fatal_reason(&self) -> Option<&'static str> {
        let node = LockNode::new();
        self.inner.lock(&node).fatal
    }

    pub fn fail(&self, reason: &'static str) {
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        if inner.fatal.is_none() {
            inner.fatal = Some(reason);
        }
    }

    fn check_clock(&self, now: u64) -> core::result::Result<(), &'static str> {
        let mut last = self.last_now.load(AtomicOrdering::Acquire);
        loop {
            if now < last {
                self.fail("mesh: clock rollback");
                return Err("mesh: clock rollback");
            }
            match self.last_now.compare_exchange_weak(
                last,
                now,
                AtomicOrdering::AcqRel,
                AtomicOrdering::Acquire,
            ) {
                Ok(_) => return Ok(()),
                Err(actual) => last = actual,
            }
        }
    }

    fn with_current_view<T>(
        &self,
        now: u64,
        decide: impl FnOnce(&Current<'_>) -> core::result::Result<T, &'static str>,
    ) -> core::result::Result<T, &'static str> {
        if let Some(reason) = self.fatal_reason() {
            return Err(reason);
        }
        self.check_clock(now)?;
        let snapshot = match self.current_snapshot() {
            Some(snapshot) => snapshot,
            None => {
                self.fail(DENIED);
                return Err(DENIED);
            }
        };
        match with_snapshot_view(&snapshot, now, decide) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(denied)) => Err(denied),
            Err(view_failure) => {
                self.fail(view_failure);
                Err(view_failure)
            }
        }
    }

    fn ensure_fresh_unchanged(&self, now: u64) -> core::result::Result<(), &'static str> {
        self.with_current_view(now, |_| Ok(())).map_err(|_| DENIED)
    }

    /// Read the receipt and either revalidate the current publication or stage
    /// a fully verified successor. Any invalid/rollback/stale/missing
    /// publication marks the listener fatal.
    pub fn stage_reload(
        &self,
        now: u64,
    ) -> core::result::Result<Option<StagedPublication>, &'static str> {
        if let Some(reason) = self.fatal_reason() {
            return Err(reason);
        }
        let prev = match self.current_snapshot() {
            Some(snapshot) => snapshot,
            None => {
                self.fail(DENIED);
                return Err(DENIED);
            }
        };
        let receipt_now = match self.read_file(&self.paths.receipt, RECEIPT_LEN) {
            Ok(bytes) => bytes,
            Err(_) => {
                self.fail(DENIED);
                return Err(DENIED);
            }
        };
        if receipt_now == prev.receipt {
            if self.ensure_fresh_unchanged(now).is_err() {
                self.fail(DENIED);
                return Err(DENIED);
            }
            return Ok(None);
        }
        let result = (|| -> core::result::Result<StagedPublication, &'static str> {
            self.check_clock(now)?;
            let users =
                self.read_file(&format!("{}/users", self.paths.dir), directory::MAX_BODY)?;
            let signature =
                self.read_file(&format!("{}/users.sig", self.paths.dir), directory::HEADER_LEN)?;
            let policy_bytes =
                self.read_file(&format!("{}/policy", self.paths.dir), LIMITS.image_bytes)?;
            let crl_bytes = self.read_file(&format!("{}/current.crl", self.paths.dir), 1 << 20)?;
            let staged = verify_successor_artifacts(
                &prev,
                &receipt_now,
                &users,
                &signature,
                &policy_bytes,
                &crl_bytes,
                self.epoch_floor,
                now,
                self.generation(),
            )?;
            // Recheck that the receipt did not advance while artifacts loaded.
            if self.read_file(&self.paths.receipt, RECEIPT_LEN)? != staged.snapshot.receipt {
                return Err(DENIED);
            }
            Ok(staged)
        })();
        match result {
            Ok(staged) => Ok(Some(staged)),
            Err(reason) => {
                self.fail(reason);
                Err(reason)
            }
        }
    }

    /// Stage a verified successor from caller-supplied artifact bytes. Host
    /// tests use this to drive successor semantics without devroot files.
    #[allow(clippy::too_many_arguments)]
    pub fn stage_successor_artifacts(
        &self,
        receipt: &[u8],
        users: &[u8],
        signature: &[u8],
        policy_bytes: &[u8],
        crl_bytes: &[u8],
        now: u64,
    ) -> core::result::Result<StagedPublication, &'static str> {
        if let Some(reason) = self.fatal_reason() {
            return Err(reason);
        }
        let prev = match self.current_snapshot() {
            Some(snapshot) => snapshot,
            None => {
                self.fail(DENIED);
                return Err(DENIED);
            }
        };
        if self.check_clock(now).is_err() {
            return Err("mesh: clock rollback");
        }
        match verify_successor_artifacts(
            &prev,
            receipt,
            users,
            signature,
            policy_bytes,
            crl_bytes,
            self.epoch_floor,
            now,
            self.generation(),
        ) {
            Ok(staged) => Ok(staged),
            Err(reason) => {
                self.fail(reason);
                Err(reason)
            }
        }
    }

    /// Atomically install a staged successor: checkpoint, CRL, directory/policy
    /// artifacts, the existing shared policy handle contents, and generation.
    pub fn install_staged(
        &self,
        staged: StagedPublication,
    ) -> core::result::Result<u64, &'static str> {
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        if let Some(reason) = inner.fatal {
            return Err(reason);
        }
        if inner.generation != staged.base_generation {
            drop(inner);
            self.fail(DENIED);
            return Err(DENIED);
        }
        let policy_node = LockNode::new();
        let mut policy = self.policy.lock(&policy_node);
        *policy = staged.decoded;
        inner.current = Some(Arc::new(staged.snapshot));
        inner.generation = inner.generation.wrapping_add(1).max(1);
        Ok(inner.generation)
    }

}

#[derive(Clone)]
pub struct SessionIdentitySnapshot {
    pub binding: CertifiedExport,
    pub verified_identity: VerifiedIdentity,
    pub granted_groups: Vec<u64>,
    pub effective_groups: Vec<u64>,
    pub initial_epoch: u16,
    pub initial_policy_sequence: u64,
}

impl SessionIdentitySnapshot {
    fn from_parts(
        binding: CertifiedExport,
        verified_identity: VerifiedIdentity,
        granted_groups: &IdSet64,
        effective_groups: &IdSet64,
        initial_epoch: u16,
        initial_policy_sequence: u64,
    ) -> Self {
        Self {
            binding,
            verified_identity,
            granted_groups: granted_groups.iter().collect(),
            effective_groups: effective_groups.iter().collect(),
            initial_epoch,
            initial_policy_sequence,
        }
    }

    fn same_granted(&self, granted: &IdSet64) -> bool {
        granted.iter().count() == self.granted_groups.len()
            && granted.iter().eq(self.granted_groups.iter().copied())
    }

    fn same_effective(&self, effective: &IdSet64) -> bool {
        effective.iter().count() == self.effective_groups.len()
            && effective.iter().eq(self.effective_groups.iter().copied())
    }
}

fn check_credential_binding(
    cur: &Current<'_>,
    parsed: &ParsedCredential,
    verified: &VerifiedCredential<'_>,
    groups: &EffectiveGroups<'_>,
    binding: &CertifiedExport,
    snapshot: Option<&SessionIdentitySnapshot>,
    configured_uid: Uid,
    configured_user: &[u8],
) -> core::result::Result<(), &'static str> {
    let domain = cur.credential_root().domain;
    if verified.principal() != binding.origin
        || groups.origin() != binding.origin
        || groups.mapped() != binding.mapped
    {
        return Err(DENIED);
    }
    if binding.user != configured_user || groups.user_name().as_bytes() != binding.user {
        return Err(DENIED);
    }
    if binding.mapped != Principal::User(domain, configured_uid) {
        return Err(DENIED);
    }
    let (leaf, parent) = groups.certificates();
    if leaf != binding.leaf
        || parent != binding.parent
        || verified.leaf().fields.reference != binding.leaf
        || verified.authority().map(|ca| ca.fields.reference) != binding.parent
        || verified.leaf().fields.node_id().0 != binding.peer
        || parsed.leaf().fields.node_id().0 != binding.peer
    {
        return Err(DENIED);
    }
    if !groups.allows_import(domain) {
        return Err(DENIED);
    }
    match snapshot {
        None => {
            if binding.epoch != cur.crl().fields().current_epoch
                || binding.sequence != groups.policy_sequence()
            {
                return Err(DENIED);
            }
        }
        Some(snapshot) => {
            if snapshot.binding != *binding
                || snapshot.verified_identity.provider_slot != groups.provider_slot()
                || snapshot.verified_identity.principal_uid
                    != Some(match binding.origin {
                        Principal::User(_, uid) => uid,
                        _ => return Err(DENIED),
                    })
                || snapshot.verified_identity.mapped_uid
                    != Some(match binding.mapped {
                        Principal::User(_, uid) => uid,
                        _ => return Err(DENIED),
                    })
            {
                return Err(DENIED);
            }
            if !snapshot.same_granted(verified.granted_groups())
                || !snapshot.same_effective(groups.effective().1)
            {
                return Err(DENIED);
            }
        }
    }
    Ok(())
}

pub struct Authority {
    shared: Arc<PublicationState>,
    key: ServingAuthorityKey,
    uid: Uid,
    user: Vec<u8>,
    floor: u16,
    issued: u64,
    last_now: core::sync::atomic::AtomicU64,
    generation: AtomicU64,
    credential: Lock<Option<Vec<u8>>>,
    identity: Lock<Option<SessionIdentitySnapshot>>,
}

impl Authority {
    fn new(
        shared: Arc<PublicationState>,
        pin: RootPin,
        uid: Uid,
        user: Vec<u8>,
        floor: u16,
        issued: u64,
    ) -> Arc<Authority> {
        let generation = shared.generation();
        Arc::new(Authority {
            shared,
            key: ServingAuthorityKey::from_pin(&pin),
            uid,
            user,
            floor,
            issued,
            last_now: core::sync::atomic::AtomicU64::new(issued),
            generation: AtomicU64::new(generation),
            credential: Lock::new("mesh-cert-credential", None),
            identity: Lock::new("mesh-cert-identity", None),
        })
    }

    pub fn publication_generation(&self) -> u64 {
        self.generation.load(AtomicOrdering::Acquire)
    }

    fn note_publication_generation(&self, generation: u64) {
        let mut current = self.generation.load(AtomicOrdering::Acquire);
        while generation > current {
            match self.generation.compare_exchange_weak(
                current,
                generation,
                AtomicOrdering::AcqRel,
                AtomicOrdering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
    }

    fn arm(&self, credential: &[u8]) {
        let node = LockNode::new();
        *self.credential.lock(&node) = Some(credential.to_vec());
    }

    /// Host/test hook: arm this connection's authenticated credential bytes
    /// before binding a freshly authenticated session to the authority.
    #[doc(hidden)]
    pub fn arm_credential(&self, credential: &[u8]) {
        self.arm(credential);
    }

    /// Host/test hook: capture the bound session's identity and effective
    /// groups into this authority's successor-check snapshot.
    #[doc(hidden)]
    pub fn capture_session_identity(
        &self,
        session: &ExportSession,
    ) -> core::result::Result<(), &'static str> {
        let binding = session.certified_binding().ok_or(DENIED)?;
        let identity = session.verified_identity().ok_or(DENIED)?;
        let policy_handle = self.shared.policy_handle();
        let node = LockNode::new();
        let policy = policy_handle.lock(&node);
        let ctx = resolve_identity_ctx(&policy, &identity).ok_or(DENIED)?;
        let initial_epoch = binding.epoch;
        let snapshot = SessionIdentitySnapshot::from_parts(
            binding,
            identity.clone(),
            &identity.granted_groups,
            &ctx.effective_groups,
            initial_epoch,
            policy.sequence(),
        );
        drop(policy);
        drop(node);
        self.set_identity(snapshot);
        Ok(())
    }

    fn set_identity(&self, snapshot: SessionIdentitySnapshot) {
        let node = LockNode::new();
        *self.identity.lock(&node) = Some(snapshot);
    }

    fn snapshot(&self) -> Option<SessionIdentitySnapshot> {
        let node = LockNode::new();
        self.identity.lock(&node).clone()
    }

    fn credential_bytes(&self) -> Option<Vec<u8>> {
        let node = LockNode::new();
        self.credential.lock(&node).clone()
    }

    fn verify_under_snapshot(
        &self,
        snapshot: &PublicationSnapshot,
        now: u64,
        binding: &CertifiedExport,
        expected: Option<&SessionIdentitySnapshot>,
    ) -> core::result::Result<(), &'static str> {
        let credential = self.credential_bytes().ok_or(DENIED)?;
        let parsed = ParsedCredential::from_bytes(&credential).map_err(|_| DENIED)?;
        let key = parsed.leaf().fields.static_x25519_pub;
        match with_snapshot_view(snapshot, now, |cur| {
            let groups = cur.resolve_local(&parsed, &key, self.floor).map_err(|_| DENIED)?;
            let verified = parsed
                .verify(
                    cur.credential_root(),
                    &key,
                    cur.crl().fields().current_epoch,
                    cur.crl(),
                )
                .map_err(|_| DENIED)?;
            check_credential_binding(
                cur,
                &parsed,
                &verified,
                &groups,
                binding,
                expected,
                self.uid,
                &self.user,
            )
        }) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(denied)) => Err(denied),
            Err(view) => Err(view),
        }
    }

    fn survives_staged(
        &self,
        staged: &StagedPublication,
        now: u64,
    ) -> core::result::Result<(), &'static str> {
        let snapshot = self.snapshot().ok_or(DENIED)?;
        self.verify_under_snapshot(&staged.snapshot, now, &snapshot.binding, Some(&snapshot))
    }
}

impl ExportAuthority for Authority {
    fn current(&self, binding: &CertifiedExport) -> bool {
        let Ok(now) = unix_seconds() else { return false };
        if now < self.issued {
            self.shared.fail("mesh: clock rollback");
            return false;
        }
        let mut last = self.last_now.load(AtomicOrdering::Acquire);
        loop {
            if now < last {
                self.shared.fail("mesh: clock rollback");
                return false;
            }
            match self.last_now.compare_exchange_weak(
                last,
                now,
                AtomicOrdering::AcqRel,
                AtomicOrdering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => last = actual,
            }
        }
        let credential = match self.credential_bytes() {
            Some(credential) => credential,
            None => return false,
        };
        let identity = self.snapshot();
        let Ok(_) = self.shared.with_current_view(now, |cur| {
            let parsed = ParsedCredential::from_bytes(&credential).map_err(|_| DENIED)?;
            let key = parsed.leaf().fields.static_x25519_pub;
            let groups = cur.resolve_local(&parsed, &key, self.floor).map_err(|_| DENIED)?;
            let verified = parsed
                .verify(
                    cur.credential_root(),
                    &key,
                    cur.crl().fields().current_epoch,
                    cur.crl(),
                )
                .map_err(|_| DENIED)?;
            if binding.mapped != Principal::User(cur.credential_root().domain, self.uid) {
                return Err(DENIED);
            }
            check_credential_binding(
                cur,
                &parsed,
                &verified,
                &groups,
                binding,
                identity.as_ref(),
                self.uid,
                &self.user,
            )
        }) else {
            return false;
        };
        true
    }

    fn permits(&self, binding: &CertifiedExport, base: &[u8], msg: &Msg) -> bool {
        if !valid_export_path(base) {
            return false;
        }
        match msg {
            Msg::Tattach { uname, aname, afid, .. } => {
                base == b"/" && uname == &binding.user && aname.is_empty() && *afid == u32::MAX
            }
            Msg::Twalk { wname, .. } => base == b"/"
                || (valid_export_path(base)
                    && wname.iter().all(|name| component(name))),
            Msg::Tcreate { name, .. } => valid_export_path(base) && component(name),
            Msg::Topen { .. }
            | Msg::Tread { .. }
            | Msg::Twrite { .. }
            | Msg::Tstat { .. }
            | Msg::Twstat { .. }
            | Msg::Tclunk { .. }
            | Msg::Tflush { .. }
            | Msg::Tsync { .. }
            | Msg::Tstream { .. } => valid_export_path(base),
            Msg::Tremove { .. } => base != b"/" && valid_export_path(base),
            _ => false,
        }
    }

    fn policy(&self) -> Option<RbacPolicyHandle> {
        Some(self.shared.policy_handle())
    }

    fn serving_authority_key(&self) -> Option<ServingAuthorityKey> {
        Some(self.key)
    }

    fn successor_current(&self, binding: &CertifiedExport, staged: &DecodedPolicy) -> bool {
        let snapshot = match self.shared.current_snapshot() {
            Some(snapshot) => snapshot,
            None => return false,
        };
        self.successor_current_against(binding, staged, &snapshot)
    }

    fn successor_current_with_snapshot(
        &self,
        binding: &CertifiedExport,
        staged: &DecodedPolicy,
        snapshot: Option<&PublicationSnapshot>,
    ) -> bool {
        match snapshot {
            Some(snapshot) => self.successor_current_against(binding, staged, snapshot),
            None => self.successor_current(binding, staged),
        }
    }
}

impl Authority {
    fn successor_current_against(
        &self,
        binding: &CertifiedExport,
        staged: &DecodedPolicy,
        snapshot: &PublicationSnapshot,
    ) -> bool {
        let Ok(now) = unix_seconds() else { return false };
        let credential = match self.credential_bytes() {
            Some(credential) => credential,
            None => return false,
        };
        let identity = match self.snapshot() {
            Some(identity) => identity,
            None => return false,
        };
        if identity.binding != *binding {
            return false;
        }
        let parsed = match ParsedCredential::from_bytes(&credential) {
            Ok(parsed) => parsed,
            Err(_) => return false,
        };
        let key = parsed.leaf().fields.static_x25519_pub;
        let decision = with_snapshot_view(snapshot, now, |cur| {
            let verified = parsed
                .verify(
                    cur.credential_root(),
                    &key,
                    cur.crl().fields().current_epoch,
                    cur.crl(),
                )
                .map_err(|_| DENIED)?;
            let provider_slot = identity.verified_identity.provider_slot;
            let (mapped_uid, effective) = staged
                .resolve_credential(provider_slot, &verified)
                .map_err(|_| DENIED)?;
            let user_name = staged.user_name(mapped_uid).ok_or(DENIED)?;
            if verified.principal() != binding.origin
                || binding.mapped != Principal::User(staged.domain(), mapped_uid)
                || binding.user.as_slice() != user_name.as_bytes()
                || binding.user != self.user
                || binding.mapped != Principal::User(cur.credential_root().domain, self.uid)
                || verified.leaf().fields.reference != binding.leaf
                || verified.authority().map(|ca| ca.fields.reference) != binding.parent
                || verified.leaf().fields.node_id().0 != binding.peer
                || verified.leaf().fields.valid_from < staged.header.min_valid_epoch
                || !identity.same_granted(verified.granted_groups())
                || !identity.same_effective(&effective)
            {
                return Err(DENIED);
            }
            if cur.crl().is_user_revoked(staged.domain(), mapped_uid) {
                return Err(DENIED);
            }
            Ok(())
        });
        matches!(decision, Ok(Ok(())))
    }
}

fn resolve_identity_ctx(
    policy: &DecodedPolicy,
    identity: &VerifiedIdentity,
) -> Option<ResolvedPrincipalCtx> {
    if identity.validate().is_err() {
        return None;
    }
    if identity.is_anonymous() {
        return Some(policy.resolve_anonymous());
    }
    let principal_uid = identity.principal_uid?;
    let ctx =
        policy.resolve_principal(identity.provider_slot, principal_uid, &identity.granted_groups)?;
    if identity.mapped_uid.is_some_and(|mapped| Some(mapped) != ctx.mapped_uid) {
        return None;
    }
    Some(ctx)
}

fn effective_perms_for_scope(
    policy: &DecodedPolicy,
    identity: &VerifiedIdentity,
    scope_id: u16,
) -> Option<PermMask> {
    let ctx = resolve_identity_ctx(policy, identity)?;
    policy.effective_permission(&ctx, scope_id).ok().map(|eff| eff.perm_mask)
}

fn policy_widens_for_identity(
    old_policy: &DecodedPolicy,
    new_policy: &DecodedPolicy,
    identity: &VerifiedIdentity,
) -> bool {
    let Some(old_ctx) = resolve_identity_ctx(old_policy, identity) else {
        return false;
    };
    let Some(new_ctx) = resolve_identity_ctx(new_policy, identity) else {
        return true;
    };
    let scope_count = old_policy.scopes.len().max(new_policy.scopes.len());
    for scope_id in 0..scope_count {
        let scope_id = scope_id as u16;
        let old_perms = old_policy
            .effective_permission(&old_ctx, scope_id)
            .ok()
            .map(|e| e.perm_mask)
            .unwrap_or(PermMask::EMPTY);
        let new_perms = new_policy
            .effective_permission(&new_ctx, scope_id)
            .ok()
            .map(|e| e.perm_mask)
            .unwrap_or(PermMask::EMPTY);
        if !new_perms.difference(old_perms).is_empty() {
            return true;
        }
    }
    false
}

struct Agent<F: FactotumRpcChan> {
    rpc: F,
    rekey_factory: Option<Arc<FactotumRpcFactory>>,
    rekey_rpc: Option<DynFactotum>,
    profile: String,
    owner: Arc<Authority>,
    floor: u16,
    done: Option<Body>,
    secret: Option<Key>,
    policy: RbacPolicyHandle,
    quota_table: Arc<PrincipalMeterTable>,
    quota_domain: Option<Arc<crate::domain_quota::DomainQuotaClient>>,
}

impl<F: FactotumRpcChan> Agent<F> {
    fn transport(&mut self) -> &mut dyn FactotumRpcChan {
        if let Some(rpc) = &mut self.rekey_rpc { rpc } else { &mut self.rpc }
    }

    fn local_node(&mut self) -> Option<[u8; 16]> {
        let factory = self.rekey_factory.as_ref()?;
        let name = self.profile.strip_prefix("profile=")?;
        factory.local_node("server", name).ok()
    }
}

impl<F: FactotumRpcChan> FactotumRpcChan for Agent<F> {
    fn rpc(&mut self, line: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        self.transport().rpc(line)
    }

    fn begin(&mut self, role: Role) -> core::result::Result<Vec<u8>, MntAuthError> {
        if role != Role::Server {
            return Err(MntAuthError::Protocol);
        }
        let factory = self.rekey_factory.clone().ok_or(MntAuthError::Protocol)?;
        let rpc = factory.open().map_err(|_| MntAuthError::Protocol)?;
        self.rekey_rpc = Some(DynFactotum(Box::new(rpc)));
        self.done = None;
        self.secret = None;
        Ok(Vec::new())
    }

    fn exchange(&mut self, inbound: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        use MntAuthError::Protocol;
        if self.done.is_some() {
            return Err(Protocol);
        }
        let first = Body::new(Kind::Msg1, inbound.to_vec()).map_err(|_| Protocol)?;
        let profile = self.profile.clone();
        let rpc = Rpc::new(
            |line: &[u8]| {
                self.transport()
                    .rpc(line)
                    .map_err(|_| alloc::string::String::from("factotum rpc refused"))
            },
            4096,
        )
        .map_err(|_| Protocol)?;
        let (reply, done) = rpc.server(&profile, &first).map_err(|_| Protocol)?;
        let shared = server_done(&done).map_err(|_| Protocol)?.shared;
        if shared[..32] == [0; 32] || shared[32..64] == [0; 32] || shared[64..] == [0; 16] {
            return Err(Protocol);
        }
        self.secret = Some(Key::from_bytes(shared[..32].try_into().unwrap()));
        self.done = Some(done);
        Ok(reply.to_vec())
    }

    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        self.secret.take().ok_or(MntAuthError::Protocol)
    }

    fn peer_node(&mut self) -> Option<[u8; 16]> {
        self.done.as_ref()?[64..80].try_into().ok()
    }

    fn cap_token(&mut self) -> Option<[u8; 32]> {
        self.done.as_ref()?[32..64].try_into().ok()
    }

    fn certify_export(
        &mut self,
        export: &mut ExportSession,
    ) -> core::result::Result<(), MntAuthError> {
        use MntAuthError::Protocol;
        let done = self.done.take().ok_or(Protocol)?;
        let grant = server_done(&done).map_err(|_| Protocol)?;
        let peer = ParsedCredential::from_bytes(grant.credential).map_err(|_| Protocol)?;
        let key = peer.leaf().fields.static_x25519_pub;
        let now = unix_seconds().map_err(|_| Protocol)?;
        let snapshot = self.owner.shared.current_snapshot().ok_or(Protocol)?;
        let pins = [snapshot.pin];
        let authorized = Authorized::verify(
            &pins,
            LIMITS,
            snapshot.ack,
            Pair {
                users: &snapshot.users,
                signature: &snapshot.signature,
                policy: &snapshot.policy_bytes,
            },
            Publication {
                crl: &snapshot.crl_bytes,
                published_unix: snapshot.ack.crl.published_unix,
            },
            now,
        )
        .map_err(|_| Protocol)?;
        let mut result: core::result::Result<(), MntAuthError> = Err(Protocol);
        let _ = authorized.with_current(snapshot.ack, now, |cur| -> core::result::Result<(), MntAuthError> {
            let groups = cur
                .resolve_local(&peer, &key, self.floor)
                .map_err(|_| Protocol)?;
            let verified = peer
                .verify(
                    cur.credential_root(),
                    &key,
                    cur.crl().fields().current_epoch,
                    cur.crl(),
                )
                .map_err(|_| Protocol)?;
            self.owner.arm(grant.credential);
            export.set_rbac_policy(Arc::clone(&self.policy));
            export.set_quota_table(Arc::clone(&self.quota_table));
            if let Some(domain) = &self.quota_domain {
                export.set_quota_domain(Arc::clone(domain));
            }
            export
                .bind_certified(&verified, &groups, grant.grant, self.owner.clone())
                .map_err(|_| Protocol)?;
            let binding = export.certified_binding().ok_or(Protocol)?;
            let identity = export.verified_identity().ok_or(Protocol)?;
            let snapshot_id = SessionIdentitySnapshot::from_parts(
                binding,
                identity,
                verified.granted_groups(),
                groups.effective().1,
                cur.crl().fields().current_epoch,
                groups.policy_sequence(),
            );
            self.owner.set_identity(snapshot_id);
            result = Ok(());
            Ok(())
        });
        result
    }
}

struct DynFactotum(Box<dyn FactotumRpcChan>);

impl FactotumRpcChan for DynFactotum {
    fn rpc(&mut self, request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        self.0.rpc(request)
    }

    fn begin(&mut self, role: Role) -> core::result::Result<Vec<u8>, MntAuthError> {
        self.0.begin(role)
    }

    fn exchange(&mut self, inbound: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        self.0.exchange(inbound)
    }

    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        self.0.session_secret()
    }

    fn peer_node(&mut self) -> Option<[u8; 16]> {
        self.0.peer_node()
    }

    fn cap_token(&mut self) -> Option<[u8; 32]> {
        self.0.cap_token()
    }

    fn certify_export(
        &mut self,
        export: &mut ExportSession,
    ) -> core::result::Result<(), MntAuthError> {
        self.0.certify_export(export)
    }
}

// ---------------------------------------------------------------------------
// Per-connection state, listener instance, and worker-facing step methods
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct SuccessorOutcome {
    pub installed: bool,
    pub generation: u64,
    pub epoch: u16,
    pub closed_sessions: Vec<u32>,
    pub downgraded: Vec<(u32, ExportObjectId)>,
    pub fenced: Vec<u32>,
}

pub struct VfsContext {
    pub binding: CertifiedExport,
    pub identity: VerifiedIdentity,
    pub writable: bool,
}

pub type VfsBuilder =
    Box<dyn Fn(&VfsContext) -> core::result::Result<Box<dyn ExportVfs>, &'static str>>;

struct ConnectionPio {
    vfs: Option<Box<dyn ExportVfs>>,
    agent: Option<Box<dyn FactotumRpcChan>>,
}

struct ConnectionRecord {
    connection_id: u32,
    client_id: u32,
    cap_token: [u8; 32],
    authority: Arc<Authority>,
    session: Arc<Lock<Option<ExportSession>>>,
    pio: Arc<Lock<Option<ConnectionPio>>>,
    binding: CertifiedExport,
    selector: Option<ResumeSelector>,
    telemetry_row: Option<u32>,
    lease_client_id: Option<u32>,
    io_r: Option<Arc<Lock<Box<dyn MntIo + Send>>>>,
    io_w: Option<Arc<Lock<Box<dyn MntIo + Send>>>>,
    datagram: bool,
    publication_generation: u64,
    closed: bool,
    fenced: bool,
}

type ConnectionSlot = Arc<Lock<Option<ConnectionRecord>>>;

struct ConnectionLeaseControl {
    session: Arc<Lock<Option<ExportSession>>>,
    io_w: Option<Arc<Lock<Box<dyn MntIo + Send>>>>,
}

impl crate::lease::LeaseControl for ConnectionLeaseControl {
    fn send_revoke(
        &self,
        tag: u16,
        message: &Msg,
    ) -> core::result::Result<(), crate::lease::LeaseError> {
        let Some(io_w) = self.io_w.as_ref() else {
            return Err(crate::lease::LeaseError::Conflict);
        };
        let now = export_now();
        let packet = {
            let node = LockNode::new();
            let mut guard = self.session.lock(&node);
            let Some(session) = guard.as_mut() else {
                return Err(crate::lease::LeaseError::Conflict);
            };
            let (_, packet) = session
                .seal_callback_auto_tag(CallbackKind::LeaseRevoke, tag, message, now)
                .map_err(|_| crate::lease::LeaseError::Conflict)?;
            packet
        };
        let wnode = LockNode::new();
        let mut writer = io_w.lock(&wnode);
        let written = writer
            .write_msg(&packet)
            .map_err(|_| crate::lease::LeaseError::Conflict)?;
        if written as usize != packet.len() {
            return Err(crate::lease::LeaseError::Conflict);
        }
        Ok(())
    }
}

struct DetachedSession {
    connection_id: u32,
    client_id: u32,
    authority: Arc<Authority>,
    session: Option<ExportSession>,
    vfs: Option<Box<dyn ExportVfs>>,
    _agent: Option<Box<dyn FactotumRpcChan>>,
    _binding: CertifiedExport,
    telemetry_row: Option<u32>,
    _publication_generation: u64,
}

struct ActiveConnections {
    map: BTreeMap<u32, ConnectionSlot>,
    reserved: u32,
}

struct InstanceResumeAdopter {
    instance: Weak<ExportInstance>,
}

impl ResumeAdopter for InstanceResumeAdopter {
    fn adopt_resume(
        &self,
        session: &mut ExportSession,
        binding: &CertifiedExport,
        selector: [u8; 32],
        now: u64,
    ) -> core::result::Result<ResumedExport, &'static str> {
        let Some(instance) = self.instance.upgrade() else {
            return Err("mesh: listener gone");
        };
        instance.adopt_resume_session(session, binding, selector, now)
    }
}

struct InstanceFidMetadataHook {
    instance: Weak<ExportInstance>,
}

impl FidMetadataHook for InstanceFidMetadataHook {
    fn fid_metadata_changed(
        &self,
        client_id: u32,
        fid: u32,
        path: &[u8],
        scope_id: u16,
        object: ExportObjectId,
        lease_generation: u64,
        lease_mode: u8,
    ) {
        if let Some(instance) = self.instance.upgrade() {
            if path.is_empty() {
                instance.note_fid_removed(client_id, fid);
            } else {
                instance.note_fid_metadata(
                    client_id,
                    fid,
                    path,
                    scope_id,
                    object,
                    lease_generation,
                    lease_mode,
                );
            }
        }
    }

    fn fid_metadata_removed(&self, client_id: u32, fid: u32) {
        if let Some(instance) = self.instance.upgrade() {
            instance.note_fid_removed(client_id, fid);
        }
    }
}

struct InstanceRenameCoordinator {
    instance: Weak<ExportInstance>,
}

struct InstanceRenameTransaction {
    instance: Weak<ExportInstance>,
    _guard: Option<RenameWriteGuard>,
    plan: RenamePlan,
    request_client_id: u32,
    new_parent_scope: Vec<u8>,
    new_parent_scope_id: u16,
}

impl RenameTransaction for InstanceRenameTransaction {
    fn commit(mut self: Box<Self>) -> crate::Result<()> {
        let Some(instance) = self.instance.upgrade() else {
            if let Some(guard) = self._guard.take() {
                drop(guard);
            }
            return Err("mesh: listener gone");
        };
        // The calling session already applied its own metadata before commit;
        // install the listener index atomically, then update every other live
        // session. A mismatch after backend rename is fatal.
        let result = (|| -> core::result::Result<(), &'static str> {
            {
                let node = LockNode::new();
                let mut index = instance.index.lock(&node);
                index.install_rename(&self.plan)?;
            }
            instance.apply_rename_to_other_sessions(
                self.request_client_id,
                &self.plan.old_path,
                &self.plan.new_path,
                &self.new_parent_scope,
                self.new_parent_scope_id,
            )?;
            Ok(())
        })();
        if let Some(guard) = self._guard.take() {
            drop(guard);
        }
        if let Err(reason) = result {
            instance.signal_fatal(reason);
            return Err(reason);
        }
        Ok(())
    }

    fn abort(mut self: Box<Self>) {
        if let Some(guard) = self._guard.take() {
            drop(guard);
        }
    }
}

impl RenameCoordinator for InstanceRenameCoordinator {
    fn shared_op_guard(&self) -> crate::Result<Option<Box<dyn core::any::Any>>> {
        let Some(instance) = self.instance.upgrade() else {
            return Err("mesh: listener gone");
        };
        let guard = instance
            .rename_gate
            .acquire_shared(RENAME_GATE_TIMEOUT_MS)
            .map_err(|_| "rename gate busy")?;
        Ok(Some(Box::new(guard)))
    }

    fn prepare_rename<'a>(
        &'a self,
        request: &RenameRequest<'_>,
    ) -> crate::Result<Box<dyn RenameTransaction + 'a>> {
        let Some(instance) = self.instance.upgrade() else {
            return Err("mesh: listener gone");
        };
        validate_rename_paths(request.old_path, request.new_path)
            .map_err(|_| "bad rename destination")?;
        let guard = instance
            .rename_gate
            .acquire_exclusive(RENAME_GATE_TIMEOUT_MS)
            .map_err(|_| "rename gate busy")?;
        let policy = instance.publication.policy_handle();
        let plan = {
            let pnode = LockNode::new();
            let policy = policy.lock(&pnode);
            let scope_for = |path: &[u8]| {
                core::str::from_utf8(path)
                    .ok()
                    .and_then(|text| policy.scope_by_path(text).map(|scope| scope.scope_id))
                    .unwrap_or(request.new_parent_scope_id)
            };
            let node = LockNode::new();
            let index = instance.index.lock(&node);
            index.precompute_rename(request.old_path, request.new_path, scope_for)?
        };
        Ok(Box::new(InstanceRenameTransaction {
            instance: Arc::downgrade(&instance),
            _guard: Some(guard),
            plan,
            request_client_id: request.client_id,
            new_parent_scope: {
                let parent = request.new_path;
                match parent.iter().rposition(|&b| b == b'/') {
                    Some(0) | None => b"/".to_vec(),
                    Some(pos) => parent[..pos].to_vec(),
                }
            },
            new_parent_scope_id: request.new_parent_scope_id,
        }))
    }
}

pub struct ExportInstance {
    id: u64,
    config: ExportConfig,
    blueprint: NamespaceBlueprint,
    factotum: Lock<Option<Arc<FactotumRpcFactory>>>,
    publication: Arc<PublicationState>,
    quota_table: Arc<PrincipalMeterTable>,
    quota_domain: Option<Arc<crate::domain_quota::DomainQuotaClient>>,
    quota_runtime: Lock<Option<alloc::boxed::Box<dyn crate::quota_runtime::QuotaLifecycle>>>,
    quota_stop: AtomicBool,
    quota_done: AtomicBool,
    quota_started: AtomicBool,
    feedback_publisher: Arc<ServingFeedbackPublisher>,
    lease: Option<Arc<dyn LeaseBroker>>,
    index: Lock<NamespaceIndex>,
    rename_gate: RenameGate,
    admission: AdmissionGate,
    active: Lock<ActiveConnections>,
    detached: Lock<DetachedRegistry<Arc<Lock<Option<DetachedSession>>>>>,
    client_map: Lock<BTreeMap<u32, u32>>,
    poll_gate: PollGate,
    listener_stop: Lock<Option<Chan>>,
    shutdown_generation: AtomicU64,
    listening: AtomicBool,
    fatal: Lock<Option<&'static str>>,
    status_accepts: AtomicU64,
    vfs_builder: Lock<Option<VfsBuilder>>,
}

static NEXT_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_CONNECTION_ID: AtomicU64 = AtomicU64::new(1);

impl ExportInstance {
    pub fn from_components(
        config: ExportConfig,
        blueprint: NamespaceBlueprint,
        publication: Arc<PublicationState>,
        quota_table: Arc<PrincipalMeterTable>,
        lease: Option<Arc<dyn LeaseBroker>>,
    ) -> Result<Arc<ExportInstance>> {
        Self::from_components_with_domain(config, blueprint, publication, quota_table, None, lease)
    }

    fn from_components_with_domain(
        config: ExportConfig,
        blueprint: NamespaceBlueprint,
        publication: Arc<PublicationState>,
        quota_table: Arc<PrincipalMeterTable>,
        quota_domain: Option<Arc<crate::domain_quota::DomainQuotaClient>>,
        lease: Option<Arc<dyn LeaseBroker>>,
    ) -> Result<Arc<ExportInstance>> {
        chan_vfs::validate_blueprint(&blueprint)?;
        validate_export_root(&config.root)?;
        Ok(Arc::new(ExportInstance {
            id: NEXT_INSTANCE_ID.fetch_add(1, AtomicOrdering::AcqRel),
            config,
            blueprint,
            factotum: Lock::new("mesh-cert-factotum-rpc", None),
            publication,
            quota_table,
            quota_domain,
            quota_runtime: Lock::new("mesh-cert-quota-runtime", None),
            quota_stop: AtomicBool::new(false),
            quota_done: AtomicBool::new(false),
            quota_started: AtomicBool::new(false),
            feedback_publisher: Arc::new(ServingFeedbackPublisher::new(Arc::new(
                ds::rate_ring::RateAccumulatorRing::new(),
            ))),
            lease,
            index: Lock::new("mesh-cert-index", NamespaceIndex::new()),
            rename_gate: RenameGate::new(),
            admission: AdmissionGate::new(),
            active: Lock::new(
                "mesh-cert-active",
                ActiveConnections { map: BTreeMap::new(), reserved: 0 },
            ),
            detached: Lock::new("mesh-cert-detached", DetachedRegistry::new()),
            client_map: Lock::new("mesh-cert-client-map", BTreeMap::new()),
            poll_gate: PollGate::new(),
            listener_stop: Lock::new("mesh-cert-listener-stop", None),
            shutdown_generation: AtomicU64::new(0),
            listening: AtomicBool::new(false),
            fatal: Lock::new("mesh-cert-fatal", None),
            status_accepts: AtomicU64::new(0),
            vfs_builder: Lock::new("mesh-cert-vfs-builder", None),
        }))
    }

    /// Production listener construction under mapped-user custody: validate
    /// root via a fresh reconstruction, load/verify publication, and acquire
    /// the OD-13 shared quota table and retained lease hub.
    pub fn load(config: ExportConfig, blueprint: NamespaceBlueprint) -> Result<Arc<ExportInstance>> {
        chan_vfs::enter_mapped_user(config.user_bytes())?;
        chan_vfs::validate_blueprint(&blueprint)?;
        validate_export_root(&config.root)?;
        let probe = chan_vfs::reconstruct_chan_vfs(&config, &blueprint)?;
        drop(probe);
        let publication = PublicationState::load(&config, &blueprint)?;
        let key = publication.serving_authority_key()?;
        let config_path = config.quota.as_deref().ok_or(DENIED)?;
        let mut read_file = |path: &str, limit: usize| publication.read_file(path, limit);
        let node_cfg = crate::quota_runtime::load_quota_config(config_path, &mut read_file)?;
        let node_domain = crate::quota_enforcer::try_registry_domain_for_node_key(
            key,
            node_cfg.fixture.serving_node_id,
            node_cfg.incarnation,
        )
        .ok_or(DENIED)?;
        let quota_table = crate::quota_enforcer::try_registry_table_for_key(key).ok_or(DENIED)?;
        let transport = crate::quota_transport::DomstateTransport::new(
            node_cfg.fixture,
            crate::quota_transport::KernelQuotaLinkFactory,
        );
        let mut checkpoint = match node_cfg.checkpoint_path.as_deref() {
            Some(path) => {
                let chan = publication.open_rw(path)?;
                let swap = crate::devsd::open_swap_device(&chan)
                    .map_err(|_| DENIED)?;
                let dev = crate::domain_quota::SwapCheckpointDev::new(swap);
                Some(crate::domain_quota::BlockCheckpointStore::new(dev).map_err(|_| DENIED)?)
            }
            None => None,
        };
        if let Some(store) = checkpoint.as_mut() {
            let snapshot = <crate::domain_quota::BlockCheckpointStore<
                crate::domain_quota::SwapCheckpointDev,
            > as r9_domstate::client::CheckpointStore>::load(store)
                .map_err(|_| DENIED)?;
            if let Some(snapshot) = snapshot {
                let owner = node_cfg.restore_owner.ok_or(DENIED)?;
                node_domain
                    .restore_checkpoint_recovery(store, owner, &snapshot)
                    .map_err(|_| DENIED)?;
            }
        }
        let runtime = crate::quota_runtime::QuotaRuntime::new(
            Arc::clone(&node_domain),
            transport,
            node_cfg.grant,
            checkpoint,
        )
        .with_clock(
            || unix_seconds().unwrap_or(0).saturating_mul(1000),
            |ms| {
                let _ = crate::kproc::sleep_ms(ms);
            },
        );
        let quota_domain = Some(node_domain);
        let quota_runtime = Some(
            alloc::boxed::Box::new(runtime) as alloc::boxed::Box<dyn crate::quota_runtime::QuotaLifecycle>,
        );
        let lease = crate::lease::retain_domain_hub(key, || super::lease_hub())?;
        let instance = ExportInstance::from_components_with_domain(
            config,
            blueprint,
            publication,
            quota_table,
            quota_domain,
            Some(lease),
        )?;
        *instance.quota_runtime.lock(&LockNode::new()) = quota_runtime;
        Ok(instance)
    }

    pub fn set_vfs_builder(&self, builder: VfsBuilder) {
        let node = LockNode::new();
        *self.vfs_builder.lock(&node) = Some(builder);
    }

    pub fn config(&self) -> &ExportConfig {
                &self.config
    }

    pub fn blueprint(&self) -> &NamespaceBlueprint {
        &self.blueprint
    }

    fn set_factotum(&self, factotum: Arc<FactotumRpcFactory>) {
        let node = LockNode::new();
        let mut guard = self.factotum.lock(&node);
        *guard = Some(factotum);
    }

    fn factotum(&self) -> Option<Arc<FactotumRpcFactory>> {
        let node = LockNode::new();
        self.factotum.lock(&node).clone()
    }

    pub fn publication(&self) -> &Arc<PublicationState> {
        &self.publication
    }

    pub fn lease(&self) -> Option<Arc<dyn LeaseBroker>> {
        self.lease.clone()
    }

    pub fn quota_table(&self) -> Arc<PrincipalMeterTable> {
        Arc::clone(&self.quota_table)
    }

    pub fn quota_domain(&self) -> Option<Arc<crate::domain_quota::DomainQuotaClient>> {
        self.quota_domain.clone()
    }

    fn take_quota_runtime(
        &self,
    ) -> Option<alloc::boxed::Box<dyn crate::quota_runtime::QuotaLifecycle>> {
        let node = LockNode::new();
        self.quota_runtime.lock(&node).take()
    }

    pub fn feedback_publisher(&self) -> Arc<ServingFeedbackPublisher> {
        Arc::clone(&self.feedback_publisher)
    }

    pub fn rename_gate(&self) -> &RenameGate {
        &self.rename_gate
    }

    pub fn admission_gate(&self) -> &AdmissionGate {
        &self.admission
    }

    pub fn with_index<T>(&self, f: impl FnOnce(&NamespaceIndex) -> T) -> T {
        let node = LockNode::new();
        let index = self.index.lock(&node);
        f(&index)
    }

    pub fn with_index_mut<T>(&self, f: impl FnOnce(&mut NamespaceIndex) -> T) -> T {
        let node = LockNode::new();
        let mut index = self.index.lock(&node);
        f(&mut index)
    }

    pub fn fatal_reason(&self) -> Option<&'static str> {
        let node = LockNode::new();
        let reason = *self.fatal.lock(&node);
        reason.or_else(|| self.publication.fatal_reason())
    }

    pub fn shutdown_generation(&self) -> u64 {
        self.shutdown_generation.load(AtomicOrdering::Acquire)
    }

    pub fn active_count(&self) -> usize {
        let node = LockNode::new();
        let active = self.active.lock(&node);
        active.map.len() + active.reserved as usize
    }

    pub fn detached_count(&self) -> usize {
        let node = LockNode::new();
        self.detached.lock(&node).detached_len()
    }

    pub fn accepted_count(&self) -> u64 {
        self.status_accepts.load(AtomicOrdering::Acquire)
    }

    pub fn active_connection_ids(&self) -> Vec<u32> {
        let node = LockNode::new();
        let active = self.active.lock(&node);
        active.map.keys().copied().collect()
    }

    pub fn new_authority(&self, connection_id: u32, now_unix: u64) -> Result<Arc<Authority>> {
        let _ = connection_id;
        let pin = self.publication.pin()?;
        Ok(Authority::new(
            Arc::clone(&self.publication),
            pin,
            self.config.uid,
            self.config.user_bytes().to_vec(),
            self.config.epoch_floor,
            now_unix,
        ))
    }

    /// Reserve one active connection slot before accepting more work. Returns
    /// `Err` at the 32-connection cap (backpressure).
    pub fn begin_accept(&self) -> core::result::Result<u32, &'static str> {
        let node = LockNode::new();
        let mut active = self.active.lock(&node);
        if active.map.len() + active.reserved as usize >= MAX_ACTIVE_CONNECTIONS {
            return Err("mesh: export listener busy");
        }
        active.reserved = active.reserved.saturating_add(1);
        drop(active);
        let id = NEXT_CONNECTION_ID.fetch_add(1, AtomicOrdering::AcqRel) as u32;
        self.status_accepts.fetch_add(1, AtomicOrdering::AcqRel);
        Ok(id)
    }

    fn note_status_accept(&self) {
        let node = LockNode::new();
        let mut st = super::STATUS.lock(&node);
        st.accepts = st.accepts.wrapping_add(1);
    }

    pub fn abort_accept(&self, _connection_id: u32) {
        let node = LockNode::new();
        let mut active = self.active.lock(&node);
        active.reserved = active.reserved.saturating_sub(1);
    }

    fn build_vfs(
        self: &Arc<Self>,
        ctx: &VfsContext,
    ) -> core::result::Result<Box<dyn ExportVfs>, &'static str> {
        let node = LockNode::new();
        let builder = self.vfs_builder.lock(&node);
        if let Some(builder) = builder.as_ref() {
            let inner = builder(ctx)?;
            return Ok(Box::new(RootWatchVfs {
                inner,
                instance: Arc::downgrade(self),
            }));
        }
        drop(builder);
        let (caller, policy) = match self.config.telemetry {
            TelemetryMode::None => (None, None),
            TelemetryMode::Mesh => (
                Some(MeshStatsCaller::verified(ctx.identity.clone())),
                Some(self.publication.policy_handle()),
            ),
        };
        let inner = chan_vfs::reconstruct_mapped_export_vfs_with(
            &self.config,
            &self.blueprint,
            caller,
            policy,
        )?;
        Ok(Box::new(RootWatchVfs {
            inner,
            instance: Arc::downgrade(self),
        }))
    }

    fn register_telemetry(
        &self,
        connection_id: u32,
        binding: &CertifiedExport,
        identity: &VerifiedIdentity,
    ) -> core::result::Result<Option<u32>, &'static str> {
        if !self.config.telemetry.is_enabled() {
            return Ok(None);
        }
        let owner = match identity.auth_tier {
            0 => OwnerKind::Anonymous,
            1 => OwnerKind::FederatedUid {
                uid: identity.principal_uid.ok_or(DENIED)?,
            },
            2 => OwnerKind::DomainMemberUid {
                uid: identity.principal_uid.ok_or(DENIED)?,
            },
            SYSTEM_AUTH_TIER => OwnerKind::SystemPool,
            _ => return Err(DENIED),
        };
        let mut reg = MeshStatsRegistration::new(
            connection_id,
            binding.peer,
            owner,
            identity.provider_slot,
            identity.principal_uid,
        );
        reg.meter_table = Some(Arc::clone(&self.quota_table));
        reg.identity = Some(identity.clone());
        reg.active_lanes = 0x07;
        reg.hop_count_est = 1;
        super::register_stats_connection(reg).map_err(|_| DENIED)?;
        Ok(Some(connection_id))
    }

    fn unregister_telemetry(&self, row: Option<u32>) {
        if let Some(conv_id) = row {
            let _ = super::unregister_stats_connection(conv_id);
        }
    }

    fn allocate_selector(&self, cap_token: &[u8; 32]) -> core::result::Result<ResumeSelector, &'static str> {
        self.allocate_selector_avoiding(cap_token, None)
    }

    fn allocate_selector_avoiding(
        &self,
        cap_token: &[u8; 32],
        avoid: Option<&[u8; LEN_RESUME_SELECTOR]>,
    ) -> core::result::Result<ResumeSelector, &'static str> {
        let node = LockNode::new();
        let detached = self.detached.lock(&node);
        ResumeSelector::generate(cap_token, |bytes| {
            Some(bytes) == avoid || detached.uses(bytes)
        })
    }

    fn register_selector(&self, selector: ResumeSelector) -> core::result::Result<(), &'static str> {
        let node = LockNode::new();
        let mut detached = self.detached.lock(&node);
        if detached.get(&selector).is_some() || detached.active_contains(selector.as_bytes()) {
            return Err(DENIED);
        }
        detached.mark_active(selector).map_err(|_| DENIED)
    }

    fn unregister_selector(&self, selector: &ResumeSelector) {
        let node = LockNode::new();
        let mut detached = self.detached.lock(&node);
        detached.clear_active(selector);
    }

    fn note_fid_metadata(
        &self,
        client_id: u32,
        fid: u32,
        path: &[u8],
        scope_id: u16,
        object: ExportObjectId,
        lease_generation: u64,
        lease_mode: u8,
    ) {
        let connection_id = {
            let node = LockNode::new();
            self.client_map.lock(&node).get(&client_id).copied().unwrap_or(client_id)
        };
        let entry = NamespaceEntry {
            connection_id,
            fid,
            path: path.to_vec(),
            scope_id,
            object,
            lease_mode,
            lease_generation,
            opened: false,
            mode: 0,
            format: OpenFormat::Ascii,
            effective_perms: PermMask::EMPTY,
        };
        let node = LockNode::new();
        let mut index = self.index.lock(&node);
        index.upsert(entry);
    }

    fn note_fid_removed(&self, client_id: u32, fid: u32) {
        let connection_id = {
            let node = LockNode::new();
            self.client_map.lock(&node).get(&client_id).copied().unwrap_or(client_id)
        };
        let node = LockNode::new();
        let mut index = self.index.lock(&node);
        let _ = index.remove(connection_id, fid);
    }

    fn reconcile_session_index(&self, connection_id: u32, snapshots: &[FidMetadataSnapshot]) {
        let node = LockNode::new();
        let mut index = self.index.lock(&node);
        index.reconcile_connection(connection_id, snapshots);
    }

    fn apply_rename_to_other_sessions(
        &self,
        calling_client_id: u32,
        old_prefix: &[u8],
        new_prefix: &[u8],
        new_parent_scope: &[u8],
        new_parent_scope_id: u16,
    ) -> core::result::Result<(), &'static str> {
        let slots: Vec<ConnectionSlot> = {
            let node = LockNode::new();
            let active = self.active.lock(&node);
            active.map.values().cloned().collect()
        };
        for slot in slots {
            let (client_id, session_slot) = {
                let node = LockNode::new();
                let guard = slot.lock(&node);
                match guard.as_ref() {
                    Some(record) => (record.client_id, Arc::clone(&record.session)),
                    None => continue,
                }
            };
            if client_id == calling_client_id {
                continue;
            }
            let node = LockNode::new();
            let mut guard = session_slot.lock(&node);
            if let Some(session) = guard.as_mut() {
                session.apply_rename_metadata(
                    old_prefix,
                    new_prefix,
                    new_parent_scope,
                    new_parent_scope_id,
                )?;
            }
        }
        let detached = {
            let node = LockNode::new();
            let registry = self.detached.lock(&node);
            registry.snapshot()
        };
        for entry in detached {
            let node = LockNode::new();
            let mut guard = entry.payload.lock(&node);
            if let Some(detached) = guard.as_mut()
                && detached.client_id != calling_client_id
                && let Some(session) = detached.session.as_mut()
            {
                session.apply_rename_metadata(
                    old_prefix,
                    new_prefix,
                    new_parent_scope,
                    new_parent_scope_id,
                )?;
            }
        }
        Ok(())
    }

    fn adopt_resume_session(
        &self,
        session: &mut ExportSession,
        binding: &CertifiedExport,
        selector: [u8; 32],
        now: u64,
    ) -> core::result::Result<ResumedExport, &'static str> {
        if selector == session.cap_token() || selector == [0u8; 32] {
            return Err(SelectorRejection::Invalid.ename());
        }
        let resume_selector = ResumeSelector::from_bytes(selector);
        let entry = {
            let node = LockNode::new();
            let mut registry = self.detached.lock(&node);
            match registry.take_for_adoption(&selector, self.id, binding, now) {
                Ok(entry) => entry,
                Err(SelectorRejection::Expired) => {
                    let expired = registry.remove(&resume_selector);
                    drop(registry);
                    drop(node);
                    if let Some(entry) = expired {
                        self.cleanup_detached_payload(&entry.payload, now);
                    }
                    return Err(SelectorRejection::Expired.ename());
                }
                Err(e) => return Err(e.ename()),
            }
        };
        let payload = entry.payload;
        let Some(mut detached) = ({
            let node = LockNode::new();
            payload.lock(&node).take()
        }) else {
            return Err(SelectorRejection::Unknown.ename());
        };
        let Some(old_session) = detached.session.take() else {
            return Err(SelectorRejection::Unknown.ename());
        };
        let Some(vfs) = detached.vfs.take() else {
            return Err(SelectorRejection::Unknown.ename());
        };
        let fresh_cap = session.cap_token();
        let rotated = self
            .allocate_selector_avoiding(&fresh_cap, Some(&selector))
            .map_err(|e| e)?;
        if let Err(e) = self.register_selector(rotated) {
            return Err(e);
        }
        if session.adopt_certified_export_state(old_session).is_err() {
            self.unregister_selector(&rotated);
            return Err("mesh: resume identity mismatch");
        }
        self.feedback_publisher.register_session(session);
        // C2 unconditionally preserves the detached lease/client id. Attach
        // the listener lease only when the detached session had none.
        if session.lease.is_none()
            && let Some(lease) = &self.lease
        {
            session.set_lease(Arc::clone(lease), detached.client_id, export_now);
        }
        if session.client_id() != detached.client_id && session.client_id() != 0 {
            self.unregister_selector(&rotated);
            return Err(SelectorRejection::WrongIdentity.ename());
        }
        let adopted_lease = session.lease.clone();
        if let Err(e) = self.remap_adopted_connection(
            fresh_cap,
            entry.connection_id,
            detached.client_id,
            detached.telemetry_row,
            detached._publication_generation,
            rotated,
            adopted_lease,
        ) {
            self.unregister_selector(&rotated);
            return Err(e);
        }
        Ok(ResumedExport { vfs, selector: *rotated.as_bytes() })
    }

    fn remap_adopted_connection(
        &self,
        fresh_cap: [u8; 32],
        old_connection_id: u32,
        old_client_id: u32,
        old_telemetry_row: Option<u32>,
        old_publication_generation: u64,
        rotated: ResumeSelector,
        adopted_lease: Option<Arc<dyn LeaseBroker>>,
    ) -> core::result::Result<(), &'static str> {
        let slots: Vec<(u32, ConnectionSlot)> = {
            let node = LockNode::new();
            let active = self.active.lock(&node);
            active.map.iter().map(|(id, slot)| (*id, Arc::clone(slot))).collect()
        };
        let mut found = None;
        for (key, slot) in slots {
            let node = LockNode::new();
            let guard = slot.lock(&node);
            if let Some(record) = guard.as_ref()
                && record.cap_token == fresh_cap
            {
                found = Some((
                    key,
                    Arc::clone(&slot),
                    record.selector,
                    record.telemetry_row,
                    record.client_id,
                    record.lease_client_id,
                ));
                break;
            }
        }
        let Some((
            active_key,
            slot,
            fresh_selector,
            fresh_telemetry,
            fresh_client_id,
            fresh_lease_client,
        )) = found
        else {
            return Err(DENIED);
        };
        if let Some(fresh_selector) = fresh_selector {
            self.unregister_selector(&fresh_selector);
        }
        let keep_row = if old_telemetry_row.is_some() {
            old_telemetry_row
        } else {
            fresh_telemetry
        };
        if fresh_telemetry != keep_row {
            self.unregister_telemetry(fresh_telemetry);
        }
        {
            let node = LockNode::new();
            let mut guard = slot.lock(&node);
            let Some(record) = guard.as_mut() else { return Err(DENIED) };
            let lease_broker = adopted_lease.or_else(|| self.lease.clone());
            if let Some(lease) = &lease_broker {
                if let Some(old) = fresh_lease_client
                    && old != old_client_id
                {
                    lease.deregister(old);
                }
                if fresh_client_id != old_client_id {
                    lease.deregister(fresh_client_id);
                }
                if active_key != old_client_id && active_key != fresh_client_id {
                    lease.deregister(active_key);
                }
                let control: Arc<dyn crate::lease::LeaseControl> =
                    Arc::new(ConnectionLeaseControl {
                        session: Arc::clone(&record.session),
                        io_w: record.io_w.clone(),
                    });
                lease.register(old_client_id, control);
                record.lease_client_id = Some(old_client_id);
            } else {
                record.lease_client_id = None;
            }
            record.client_id = old_client_id;
            record.selector = Some(rotated);
            record.telemetry_row = keep_row;
            record.publication_generation =
                record.publication_generation.max(old_publication_generation);
            record
                .authority
                .note_publication_generation(record.publication_generation);
        }
        {
            let node = LockNode::new();
            let mut index = self.index.lock(&node);
            index.rekey_connection(old_connection_id, active_key);
        }
        {
            let node = LockNode::new();
            let mut map = self.client_map.lock(&node);
            if fresh_client_id != old_client_id {
                map.remove(&fresh_client_id);
            }
            if active_key != old_client_id {
                map.remove(&active_key);
            }
            map.insert(old_client_id, active_key);
        }
        Ok(())
    }

    /// Perform the certified handshake on accepted streams and register the
    /// connection's fresh per-connection state. The listener slot must have
    /// been reserved with [`Self::begin_accept`].
    pub fn accept_with_id(
        self: &Arc<Self>,
        connection_id: u32,
        r: Box<dyn MntIo + Send>,
        w: Box<dyn MntIo + Send>,
        factotum: Box<dyn FactotumRpcChan>,
        now_unix: u64,
    ) -> core::result::Result<u32, &'static str> {
        let result = self.accept_with_id_inner(connection_id, r, w, factotum, now_unix);
        if result.is_err() {
            self.abort_accept(connection_id);
        }
        result
    }

    fn accept_with_id_inner(
        self: &Arc<Self>,
        connection_id: u32,
        mut r: Box<dyn MntIo + Send>,
        mut w: Box<dyn MntIo + Send>,
        factotum: Box<dyn FactotumRpcChan>,
        now_unix: u64,
    ) -> core::result::Result<u32, &'static str> {
        if self.admission.is_reloading() {
            return Err("mesh: export reloading");
        }
        let datagram_peer = r.primary_peer();
        let epoch = self.publication.epoch()?;
        let authority = self.new_authority(connection_id, now_unix)?;
        let policy = self.publication.policy_handle();
        let quota_table = Arc::clone(&self.quota_table);
        let profile = format!("profile={}", self.config.profile);
        let mut agent = Agent {
            rpc: DynFactotum(factotum),
            rekey_factory: self.factotum(),
            rekey_rpc: None,
            profile,
            owner: Arc::clone(&authority),
            floor: self.config.epoch_floor,
            done: None,
            secret: None,
            policy,
            quota_table,
            quota_domain: self.quota_domain.clone(),
        };
        let mut driver = ServerBootstrapDriver::segmented_with_feature_policy(
            epoch,
            crate::chan::transport::TransportConfig::datagram(crate::devmnt::DEFAULT_MSIZE),
            self.config.user_bytes(),
            crate::features::ServerFeaturePolicy {
                supported: crate::features::CERTIFIED_SERVER_FEATURES,
            },
        );
        let deadline = unix_seconds()?.saturating_add(60);
        let session = loop {
            let request = match read_frame_timeout(&mut *r, crate::devmnt::DEFAULT_MSIZE, 1000) {
                Ok(frame) => frame,
                Err("mesh: read timeout") => {
                    let now = unix_seconds()?;
                    if now >= deadline {
                        return Err(DENIED);
                    }
                    self.poll_publication(now, clock::now_ms())?;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let (response, session, _) =
                driver.on_plain_frame(&request, &mut agent).map_err(|_| DENIED)?;
            write_frame_checked(&mut *w, &response)?;
            if let Some(session) = session {
                break session;
            }
            let now = unix_seconds()?;
            if now >= deadline {
                return Err(DENIED);
            }
        };
        drop(driver);
        let mut session = session;
        let binding = session.certified_binding().ok_or(DENIED)?;
        if let Some(peer_endpoint) = datagram_peer {
            if !session.multipath_negotiated() {
                return Err(DENIED);
            }
            let local_node = agent.local_node().ok_or(DENIED)?;
            if !session.enable_multipath_routes(local_node, binding.peer, &[peer_endpoint]) {
                return Err(DENIED);
            }
        }
        let identity = session.verified_identity().ok_or(DENIED)?;
        let caller = VfsContext {
            binding: binding.clone(),
            identity: identity.clone(),
            writable: self.config.mode.is_writable(),
        };
        let vfs = match self.build_vfs(&caller) {
            Ok(vfs) => vfs,
            Err(e) => {
                if is_root_lost_error(e) || e == DENIED {
                    self.shutdown("mesh: export root lost", clock::now_ms());
                }
                return Err(e);
            }
        };
        let telemetry_row = self.register_telemetry(connection_id, &binding, &identity)?;
        let selector = match self.allocate_selector(&session.cap_token()) {
            Ok(selector) => selector,
            Err(e) => {
                self.unregister_telemetry(telemetry_row);
                return Err(e);
            }
        };
        let io_r = Arc::new(Lock::new("mesh-cert-io-r", r));
        let io_w = Arc::new(Lock::new("mesh-cert-io-w", w));
        if let Err(e) = self.insert_active(
            connection_id,
            connection_id,
            authority,
            *session,
            ConnectionPio { vfs: Some(vfs), agent: Some(Box::new(agent)) },
            binding,
            selector,
            telemetry_row,
            Some(io_r),
            Some(io_w),
        ) {
            self.unregister_telemetry(telemetry_row);
            return Err(e);
        }
        Ok(connection_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_active(
        self: &Arc<Self>,
        connection_id: u32,
        client_id: u32,
        authority: Arc<Authority>,
        mut session: ExportSession,
        pio: ConnectionPio,
        binding: CertifiedExport,
        selector: ResumeSelector,
        telemetry_row: Option<u32>,
        io_r: Option<Arc<Lock<Box<dyn MntIo + Send>>>>,
        io_w: Option<Arc<Lock<Box<dyn MntIo + Send>>>>,
    ) -> core::result::Result<(), &'static str> {
        if self.admission.is_reloading() {
            return Err("mesh: export reloading");
        }
        self.register_selector(selector)?;
        let cap_token = session.cap_token();
        // Assign the client id before attach creates any owner metadata.
        if session.lease.is_none()
            && let Some(lease) = &self.lease
        {
            session.set_lease(Arc::clone(lease), client_id, export_now);
        }
        let control_broker = session.lease.clone().or_else(|| self.lease.clone());
        let lease_client = session.lease.is_some().then_some(client_id);
        session.set_resume_selector(Some(*selector.as_bytes()));
        session.set_resume_adopter(Arc::new(InstanceResumeAdopter {
            instance: Arc::downgrade(self),
        }));
        session.set_fid_metadata_hook(Arc::new(InstanceFidMetadataHook {
            instance: Arc::downgrade(self),
        }));
        session.set_rename_coordinator(Arc::new(InstanceRenameCoordinator {
            instance: Arc::downgrade(self),
        }));
        self.feedback_publisher.register_session(&mut session);
        let datagram = io_r.as_ref().is_some_and(|io| {
            let node = LockNode::new();
            io.lock(&node).is_datagram()
        });
        let session_slot = Arc::new(Lock::new("mesh-cert-session", Some(session)));
        let pio_slot = Arc::new(Lock::new("mesh-cert-pio", Some(pio)));
        let io_r_for_close = io_r.clone();
        let io_w_for_close = io_w.clone();
        let io_w_for_control = io_w.clone();
        let record = ConnectionRecord {
            connection_id,
            client_id,
            cap_token,
            authority,
            session: Arc::clone(&session_slot),
            pio: Arc::clone(&pio_slot),
            binding,
            selector: Some(selector),
            telemetry_row,
            lease_client_id: lease_client,
            io_r,
            io_w,
            datagram,
            publication_generation: self.publication.generation(),
            closed: false,
            fenced: false,
        };
        let slot: ConnectionSlot = Arc::new(Lock::new("mesh-cert-connection", Some(record)));
        {
            let node = LockNode::new();
            let mut active = self.active.lock(&node);
            let reserved_after = active.reserved.saturating_sub(1);
            if active.map.len() + reserved_after as usize >= MAX_ACTIVE_CONNECTIONS {
                drop(active);
                self.unregister_selector(&selector);
                drop(slot);
                close_io_half(io_r_for_close.as_ref());
                close_io_half(io_w_for_close.as_ref());
                return Err("mesh: export listener busy");
            }
            active.reserved = reserved_after;
            active.map.insert(connection_id, Arc::clone(&slot));
        }
        {
            let node = LockNode::new();
            self.client_map.lock(&node).insert(client_id, connection_id);
        }
        if let (Some(client_id), Some(lease)) = (lease_client, &control_broker) {
            let control: Arc<dyn crate::lease::LeaseControl> =
                Arc::new(ConnectionLeaseControl {
                    session: Arc::clone(&session_slot),
                    io_w: io_w_for_control,
                });
            lease.register(client_id, control);
        }
        Ok(())
    }

    /// Admit an already-authenticated session in host/test environments. The
    /// caller supplies a fresh `ExportSession` and its VFS/agent; no kproc hook
    /// is required.
    #[allow(clippy::too_many_arguments)]
    pub fn step_admit(
        self: &Arc<Self>,
        connection_id: u32,
        authority: Arc<Authority>,
        session: ExportSession,
        vfs: Box<dyn ExportVfs>,
        agent: Box<dyn FactotumRpcChan>,
        now_ms: u64,
        now_unix: u64,
    ) -> core::result::Result<u32, &'static str> {
        if self.admission.is_reloading() {
            return Err("mesh: export reloading");
        }
        let binding = session.certified_binding().ok_or(DENIED)?;
        let identity = session.verified_identity().ok_or(DENIED)?;
        let _ = now_unix;
        let _ = now_ms;
        if authority.snapshot().is_none() {
            let _ = authority.capture_session_identity(&session);
        }
        let telemetry_row = self.register_telemetry(connection_id, &binding, &identity)?;
        let selector = match self.allocate_selector(&session.cap_token()) {
            Ok(selector) => selector,
            Err(e) => {
                self.unregister_telemetry(telemetry_row);
                return Err(e);
            }
        };
        if let Err(e) = self.insert_active(
            connection_id,
            connection_id,
            authority,
            session,
            ConnectionPio { vfs: Some(vfs), agent: Some(agent) },
            binding,
            selector,
            telemetry_row,
            None,
            None,
        ) {
            self.unregister_telemetry(telemetry_row);
            return Err(e);
        }
        Ok(connection_id)
    }

    pub fn step_packet(
        &self,
        connection_id: u32,
        packet: &mut [u8],
        now_ms: u64,
    ) -> core::result::Result<Vec<Vec<u8>>, &'static str> {
        let mut _admitted = None;
        loop {
            if let Some(admitted) = self.admission.try_admit() {
                _admitted = Some(admitted);
                break;
            }
            if let Some(reason) = self.fatal_reason() {
                return Err(reason);
            }
            if self.admission.is_reloading() {
                let awaiting_ack = {
                    let active_node = LockNode::new();
                    let active = self.active.lock(&active_node);
                    match active.map.get(&connection_id) {
                        Some(slot) => {
                            let slot_node = LockNode::new();
                            let guard = slot.lock(&slot_node);
                            match guard.as_ref() {
                                Some(record) => {
                                    let session_node = LockNode::new();
                                    let session = record.session.lock(&session_node);
                                    session
                                        .as_ref()
                                        .is_some_and(|session| session.is_reloading_ack_only())
                                }
                                None => false,
                            }
                        }
                        None => false,
                    }
                };
                if awaiting_ack {
                    break;
                }
            }
            admission_wait_pause();
        }
        let (slot, session_slot, pio_slot) = {
            let node = LockNode::new();
            let active = self.active.lock(&node);
            let slot = active.map.get(&connection_id).cloned().ok_or(DENIED)?;
            let guard = slot.lock(&node);
            let record = guard.as_ref().ok_or(DENIED)?;
            if record.closed || record.fenced {
                return Err(DENIED);
            }
            (
                Arc::clone(&slot),
                Arc::clone(&record.session),
                Arc::clone(&record.pio),
            )
        };
        let node = LockNode::new();
        let mut session_guard = session_slot.lock(&node);
        let session = session_guard.as_mut().ok_or(DENIED)?;
        let pnode = LockNode::new();
        let mut pio_guard = pio_slot.lock(&pnode);
        let pio = pio_guard.as_mut().ok_or(DENIED)?;
        if session.multipath_negotiated()
            && !session.multipath_enabled()
            && packet.get(4) == Some(&crate::chan::wire::TSTREAM)
        {
            return Err(DENIED);
        }
        let replies = {
            let vfs = pio.vfs.as_mut().ok_or(DENIED)?;
            let agent = pio.agent.as_mut().ok_or(DENIED)?;
            session
                .handle_packet(packet, &mut **vfs, now_ms, &mut **agent)
                .map_err(|_| DENIED)?
        };
        if let Some(adopted) = session.take_adopted_vfs() {
            pio.vfs = Some(adopted);
        }
        let mut client_id = session.client_id();
        if client_id == 0
            && let Some(lease) = &self.lease
        {
            session.set_lease(Arc::clone(lease), connection_id, export_now);
            client_id = session.client_id();
        }
        let snapshots = session.fid_metadata_snapshot();
        let session_lease = session.lease.clone();
        drop(pio_guard);
        drop(session_guard);
        self.reconcile_session_index(connection_id, &snapshots);
        if let Some(reason) = self.fatal_reason() {
            self.shutdown(reason, now_ms);
            return Err(reason);
        }
        if client_id != 0 {
            let node = LockNode::new();
            let mut guard = slot.lock(&node);
            if let Some(record) = guard.as_mut() {
                record.client_id = client_id;
                {
                    let cnode = LockNode::new();
                    let mut map = self.client_map.lock(&cnode);
                    map.insert(client_id, record.connection_id);
                }
                if let Some(lease) = session_lease.as_ref().or(self.lease.as_ref())
                    && record.lease_client_id != Some(client_id)
                {
                    if let Some(old) = record.lease_client_id {
                        lease.deregister(old);
                    }
                    let control: Arc<dyn crate::lease::LeaseControl> =
                        Arc::new(ConnectionLeaseControl {
                            session: Arc::clone(&session_slot),
                            io_w: record.io_w.clone(),
                        });
                    lease.register(client_id, control);
                    record.lease_client_id = Some(client_id);
                }
            }
        }
        Ok(replies)
    }

    /// Install authenticated multipath peer endpoints on one active
    /// certified connection before the first BulkPage request or reply.
    pub fn enable_multipath_routes(
        &self,
        connection_id: u32,
        local_node: [u8; 16],
        peer_node: [u8; 16],
        endpoints: &[crate::mesh_route::Endpoint],
    ) -> core::result::Result<bool, &'static str> {
        let session_slot = {
            let node = LockNode::new();
            let active = self.active.lock(&node);
            let slot = active.map.get(&connection_id).cloned().ok_or(DENIED)?;
            let guard = slot.lock(&node);
            let record = guard.as_ref().ok_or(DENIED)?;
            if record.closed || record.fenced {
                return Err(DENIED);
            }
            Arc::clone(&record.session)
        };
        let node = LockNode::new();
        let mut session_guard = session_slot.lock(&node);
        let session = session_guard.as_mut().ok_or(DENIED)?;
        Ok(session.enable_multipath_routes(local_node, peer_node, endpoints))
    }

    /// Handle one routed datagram on an active certified connection.
    pub fn step_routed_packet(
        &self,
        connection_id: u32,
        src: crate::mesh_route::Endpoint,
        datagram: &mut [u8],
        now_ms: u64,
    ) -> core::result::Result<Vec<crate::mesh_route::RoutedDatagram>, &'static str> {
        let mut _admitted = None;
        loop {
            if let Some(admitted) = self.admission.try_admit() {
                _admitted = Some(admitted);
                break;
            }
            if let Some(reason) = self.fatal_reason() {
                return Err(reason);
            }
            if self.admission.is_reloading() {
                let awaiting_ack = {
                    let active_node = LockNode::new();
                    let active = self.active.lock(&active_node);
                    match active.map.get(&connection_id) {
                        Some(slot) => {
                            let slot_node = LockNode::new();
                            let guard = slot.lock(&slot_node);
                            match guard.as_ref() {
                                Some(record) => {
                                    let session_node = LockNode::new();
                                    let session = record.session.lock(&session_node);
                                    session
                                        .as_ref()
                                        .is_some_and(|session| session.is_reloading_ack_only())
                                }
                                None => false,
                            }
                        }
                        None => false,
                    }
                };
                if awaiting_ack {
                    break;
                }
            }
            admission_wait_pause();
        }
        let (slot, session_slot, pio_slot) = {
            let node = LockNode::new();
            let active = self.active.lock(&node);
            let slot = active.map.get(&connection_id).cloned().ok_or(DENIED)?;
            let guard = slot.lock(&node);
            let record = guard.as_ref().ok_or(DENIED)?;
            if record.closed || record.fenced {
                return Err(DENIED);
            }
            (
                Arc::clone(&slot),
                Arc::clone(&record.session),
                Arc::clone(&record.pio),
            )
        };
        let node = LockNode::new();
        let mut session_guard = session_slot.lock(&node);
        let session = session_guard.as_mut().ok_or(DENIED)?;
        let pnode = LockNode::new();
        let mut pio_guard = pio_slot.lock(&pnode);
        let pio = pio_guard.as_mut().ok_or(DENIED)?;
        let replies = {
            let vfs = pio.vfs.as_mut().ok_or(DENIED)?;
            let agent = pio.agent.as_mut().ok_or(DENIED)?;
            session
                .handle_routed_packet(src, datagram, &mut **vfs, now_ms, &mut **agent)
                .map_err(|_| DENIED)?
        };
        if let Some(adopted) = session.take_adopted_vfs() {
            pio.vfs = Some(adopted);
        }
        let mut client_id = session.client_id();
        if client_id == 0
            && let Some(lease) = &self.lease
        {
            session.set_lease(Arc::clone(lease), connection_id, export_now);
            client_id = session.client_id();
        }
        let snapshots = session.fid_metadata_snapshot();
        let session_lease = session.lease.clone();
        drop(pio_guard);
        drop(session_guard);
        self.reconcile_session_index(connection_id, &snapshots);
        if let Some(reason) = self.fatal_reason() {
            self.shutdown(reason, now_ms);
            return Err(reason);
        }
        if client_id != 0 {
            let node = LockNode::new();
            let mut guard = slot.lock(&node);
            if let Some(record) = guard.as_mut() {
                record.client_id = client_id;
                {
                    let cnode = LockNode::new();
                    let mut map = self.client_map.lock(&cnode);
                    map.insert(client_id, record.connection_id);
                }
                if let Some(lease) = session_lease.as_ref().or(self.lease.as_ref())
                    && record.lease_client_id != Some(client_id)
                {
                    if let Some(old) = record.lease_client_id {
                        lease.deregister(old);
                    }
                    let control: Arc<dyn crate::lease::LeaseControl> =
                        Arc::new(ConnectionLeaseControl {
                            session: Arc::clone(&session_slot),
                            io_w: record.io_w.clone(),
                        });
                    lease.register(client_id, control);
                    record.lease_client_id = Some(client_id);
                }
            }
        }
        Ok(replies)
    }

    /// Drive route-aware reliability timers for an active certified
    /// connection, returning exact-inner datagrams wrapped with fresh shims.
    pub fn poll_routed_reliability(
        &self,
        connection_id: u32,
        now_ms: u64,
    ) -> core::result::Result<Vec<crate::mesh_route::RoutedDatagram>, &'static str> {
        let session_slot = {
            let node = LockNode::new();
            let active = self.active.lock(&node);
            let slot = active.map.get(&connection_id).cloned().ok_or(DENIED)?;
            let guard = slot.lock(&node);
            let record = guard.as_ref().ok_or(DENIED)?;
            if record.closed || record.fenced {
                return Err(DENIED);
            }
            Arc::clone(&record.session)
        };
        let node = LockNode::new();
        let mut session_guard = session_slot.lock(&node);
        let session = session_guard.as_mut().ok_or(DENIED)?;
        if !session.multipath_negotiated() {
            return Ok(Vec::new());
        }
        session.poll_routed_reliability(now_ms).map_err(|_| DENIED)
    }

    /// Whole milliseconds until the connection's earliest held reply is
    /// ready, counted from `now_ms`: the wait its loop gives its read.  A
    /// reply is answered at a whole millisecond, so the count rounds up to
    /// the next one.  `None` when nothing is held or the connection is gone.
    #[doc(hidden)]
    pub fn deferred_wait_ms(&self, connection_id: u32, now_ms: u64) -> Option<u64> {
        let session = {
            let node = LockNode::new();
            let active = self.active.lock(&node);
            let slot = active.map.get(&connection_id).cloned()?;
            let guard = slot.lock(&node);
            let record = guard.as_ref()?;
            if record.closed || record.fenced {
                return None;
            }
            Arc::clone(&record.session)
        };
        let node = LockNode::new();
        let guard = session.lock(&node);
        let ready_ns = guard.as_ref()?.next_ready_ns()?;
        let now_ns = crate::clock::ms_to_ns_checked(now_ms).unwrap_or(u64::MAX);
        Some(ready_ns.saturating_sub(now_ns).div_ceil(1_000_000))
    }

    /// Drive paced deferred replies for one connection without requiring a
    /// new inbound packet (read-timeout/idle emission).
    pub fn step_deferred(
        &self,
        connection_id: u32,
        now_ms: u64,
    ) -> core::result::Result<Vec<Vec<u8>>, &'static str> {
        let _admitted = loop {
            if let Some(admitted) = self.admission.try_admit() {
                break admitted;
            }
            if let Some(reason) = self.fatal_reason() {
                return Err(reason);
            }
            admission_wait_pause();
        };
        let (slot, session_slot, pio_slot) = {
            let node = LockNode::new();
            let active = self.active.lock(&node);
            let slot = active.map.get(&connection_id).cloned().ok_or(DENIED)?;
            let guard = slot.lock(&node);
            let record = guard.as_ref().ok_or(DENIED)?;
            if record.closed || record.fenced {
                return Err(DENIED);
            }
            (
                Arc::clone(&slot),
                Arc::clone(&record.session),
                Arc::clone(&record.pio),
            )
        };
        let node = LockNode::new();
        let mut session_guard = session_slot.lock(&node);
        let session = session_guard.as_mut().ok_or(DENIED)?;
        let pnode = LockNode::new();
        let mut pio_guard = pio_slot.lock(&pnode);
        let pio = pio_guard.as_mut().ok_or(DENIED)?;
        let frames = {
            let vfs = pio.vfs.as_mut().ok_or(DENIED)?;
            session.poll_deferred(&mut **vfs, now_ms).map_err(|_| DENIED)?
        };
        let snapshots = session.fid_metadata_snapshot();
        let session_lease = session.lease.clone();
        let client_id = session.client_id();
        drop(pio_guard);
        drop(session_guard);
        self.reconcile_session_index(connection_id, &snapshots);
        if let Some(reason) = self.fatal_reason() {
            self.shutdown(reason, now_ms);
            return Err(reason);
        }
        if client_id != 0 {
            let node = LockNode::new();
            let mut guard = slot.lock(&node);
            if let Some(record) = guard.as_mut() {
                record.client_id = client_id;
                {
                    let cnode = LockNode::new();
                    let mut map = self.client_map.lock(&cnode);
                    map.insert(client_id, record.connection_id);
                }
                if let Some(lease) = session_lease.as_ref().or(self.lease.as_ref())
                    && record.lease_client_id != Some(client_id)
                {
                    if let Some(old) = record.lease_client_id {
                        lease.deregister(old);
                    }
                    let control: Arc<dyn crate::lease::LeaseControl> =
                        Arc::new(ConnectionLeaseControl {
                            session: Arc::clone(&session_slot),
                            io_w: record.io_w.clone(),
                        });
                    lease.register(client_id, control);
                    record.lease_client_id = Some(client_id);
                }
            }
        }
        Ok(frames)
    }

    fn with_active_session<T>(
        &self,
        connection_id: u32,
        f: impl FnOnce(&mut ExportSession) -> core::result::Result<T, &'static str>,
    ) -> core::result::Result<T, &'static str> {
        let session_slot = {
            let node = LockNode::new();
            let active = self.active.lock(&node);
            let slot = active.map.get(&connection_id).cloned().ok_or(DENIED)?;
            let guard = slot.lock(&node);
            let record = guard.as_ref().ok_or(DENIED)?;
            if record.closed || record.fenced {
                return Err(DENIED);
            }
            Arc::clone(&record.session)
        };
        let node = LockNode::new();
        let mut session = session_slot.lock(&node);
        let session = session.as_mut().ok_or(DENIED)?;
        f(session)
    }

    /// Quiesce a certified connection for an authorized migration transaction.
    /// Service I/O happens outside this call and outside every session lock.
    pub fn step_migration_quiesce(
        &self,
        connection_id: u32,
        required_high_water_mark: u64,
    ) -> core::result::Result<crate::exportfs::MigrationManifest, &'static str> {
        self.with_active_session(connection_id, |session| {
            session.begin_migration_quiesce(required_high_water_mark)?;
            Ok(session.migration_manifest())
        })
    }

    /// Install the explicit source fence before any destination effect.
    pub fn step_migration_fence(&self, connection_id: u32) -> core::result::Result<(), &'static str> {
        self.with_active_session(connection_id, |session| session.fence_migration_source())
    }

    /// Install a quorum-prepared ticket for the next certified LIVE_SWAP batch.
    pub fn step_migration_install_ticket(
        &self,
        connection_id: u32,
        ticket: r9_domstate::record::MigrationRecord,
    ) -> core::result::Result<(), &'static str> {
        self.with_active_session(connection_id, |session| session.install_migration_ticket(ticket))
    }

    /// Observe quorum Commit and advance the logical session version once.
    pub fn step_migration_commit(&self, connection_id: u32) -> core::result::Result<(), &'static str> {
        self.with_active_session(connection_id, |session| session.mark_migration_committed())
    }

    /// Abort an uncommitted migration and restore the source rollback state.
    pub fn step_migration_abort(&self, connection_id: u32) -> core::result::Result<(), &'static str> {
        self.with_active_session(connection_id, |session| session.abort_migration())
    }

    /// Canonical manifest of an active certified connection for Prepare.
    pub fn step_migration_manifest(
        &self,
        connection_id: u32,
    ) -> core::result::Result<crate::exportfs::MigrationManifest, &'static str> {
        self.with_active_session(connection_id, |session| Ok(session.migration_manifest()))
    }

    /// Detach an active connection into the bounded resume registry, keeping
    /// its ExportSession/VFS state alive for rebind.
    pub fn step_detach(
        self: &Arc<Self>,
        connection_id: u32,
        now_ms: u64,
    ) -> core::result::Result<ResumeSelector, &'static str> {
        let slot = {
            let node = LockNode::new();
            let mut active = self.active.lock(&node);
            active.map.remove(&connection_id).ok_or(DENIED)?
        };
        let record = {
            let node = LockNode::new();
            let mut guard = slot.lock(&node);
            guard.take().ok_or(DENIED)?
        };
        let selector = record.selector.ok_or(DENIED)?;
        self.unregister_selector(&selector);
        let record = record;
        let session = {
            let node = LockNode::new();
            let mut guard = record.session.lock(&node);
            guard.take().ok_or(DENIED)?
        };
        if let Some(lease) = session.lease.clone().or_else(|| self.lease.clone()) {
            lease.deregister(record.lease_client_id.unwrap_or(record.client_id));
        }
        let pio = {
            let node = LockNode::new();
            let mut guard = record.pio.lock(&node);
            guard.take().ok_or(DENIED)?
        };
        let cap_token = session.cap_token();
        let detached = Arc::new(Lock::new(
            "mesh-cert-detached-session",
            Some(DetachedSession {
                connection_id: record.connection_id,
                client_id: record.client_id,
                authority: Arc::clone(&record.authority),
                session: Some(session),
                vfs: pio.vfs,
                _agent: pio.agent,
                _binding: record.binding.clone(),
                telemetry_row: record.telemetry_row,
                _publication_generation: record.publication_generation,
            }),
        ));
        close_io_half(record.io_r.as_ref());
        close_io_half(record.io_w.as_ref());
        let result = {
            let node = LockNode::new();
            let mut registry = self.detached.lock(&node);
            registry.detach(
                selector,
                self.id,
                record.connection_id,
                record.binding,
                cap_token,
                now_ms,
                Arc::clone(&detached),
            )
        };
        if result.is_err() {
            self.cleanup_detached_payload(&detached, now_ms);
            return Err(DENIED);
        }
        Ok(selector)
    }

    /// Expire detached sessions past the 300,000 ms TTL, clunking their FIDs
    /// and releasing quota/lease/telemetry/VFS state.
    pub fn step_expire_detached(&self, now_ms: u64) -> usize {
        let expired = {
            let node = LockNode::new();
            let mut registry = self.detached.lock(&node);
            registry.expire(now_ms)
        };
        let count = expired.len();
        for entry in expired {
            self.cleanup_detached_payload(&entry.payload, now_ms);
        }
        count
    }

    fn cleanup_detached_payload(
        &self,
        payload: &Arc<Lock<Option<DetachedSession>>>,
        now_ms: u64,
    ) {
        let detached = {
            let node = LockNode::new();
            payload.lock(&node).take()
        };
        let Some(mut detached) = detached else { return };
        if let (Some(session), Some(vfs)) = (detached.session.as_mut(), detached.vfs.as_mut()) {
            session.clunk_all_fids(&mut **vfs, now_ms);
            if let Some(lease) = &session.lease {
                lease.deregister(detached.client_id);
            }
        }
        self.unregister_telemetry(detached.telemetry_row);
        {
            let node = LockNode::new();
            let mut index = self.index.lock(&node);
            index.clear_connection(detached.connection_id);
        }
        {
            let node = LockNode::new();
            self.client_map.lock(&node).remove(&detached.client_id);
        }
    }

    /// Validate and adopt a detached session's persistent VFS/session state
    /// into a fresh authenticated connection, rotating the resume selector.
    #[allow(clippy::too_many_arguments)]
    pub fn step_adopt(
        self: &Arc<Self>,
        selector: &[u8; LEN_RESUME_SELECTOR],
        mut fresh_session: ExportSession,
        fresh_authority: Arc<Authority>,
        fresh_agent: Box<dyn FactotumRpcChan>,
        now_ms: u64,
    ) -> core::result::Result<(u32, ResumeSelector), SelectorRejection> {
        let fresh_binding =
            fresh_session.certified_binding().ok_or(SelectorRejection::Invalid)?;
        let resume_selector = ResumeSelector::from_bytes(*selector);
        let entry = {
            let node = LockNode::new();
            let mut registry = self.detached.lock(&node);
            match registry.take_for_adoption(selector, self.id, &fresh_binding, now_ms) {
                Ok(entry) => entry,
                Err(SelectorRejection::Expired) => {
                    let expired = registry.remove(&resume_selector);
                    drop(registry);
                    drop(node);
                    if let Some(entry) = expired {
                        self.cleanup_detached_payload(&entry.payload, now_ms);
                    }
                    return Err(SelectorRejection::Expired);
                }
                Err(e) => return Err(e),
            }
        };
        let payload = entry.payload;
        let detached = {
            let node = LockNode::new();
            payload.lock(&node).take()
        };
        let Some(mut detached) = detached else {
            return Err(SelectorRejection::Unknown);
        };
        let Some(old_session) = detached.session.take() else {
            return Err(SelectorRejection::Unknown);
        };
        if fresh_session.adopt_certified_export_state(old_session).is_err() {
            self.cleanup_detached_payload(&payload, now_ms);
            return Err(SelectorRejection::WrongIdentity);
        }
        self.feedback_publisher.register_session(&mut fresh_session);
        if fresh_session.lease.is_none()
            && let Some(lease) = &self.lease
        {
            fresh_session.set_lease(Arc::clone(lease), detached.client_id, export_now);
        }
        if fresh_session.client_id() != detached.client_id
            && fresh_session.client_id() != 0
        {
            return Err(SelectorRejection::WrongIdentity);
        }
        let Some(vfs) = detached.vfs.take() else {
            return Err(SelectorRejection::Unknown);
        };
        let rotated = match self.allocate_selector_avoiding(&fresh_session.cap_token(), Some(selector)) {
            Ok(selector) => selector,
            Err(_) => {
                return Err(SelectorRejection::Full);
            }
        };
        let old_connection_id = detached.connection_id;
        let old_client_id = detached.client_id;
        let _ = fresh_authority.capture_session_identity(&fresh_session);
        if let Err(_) = self.insert_active(
            old_connection_id,
            old_client_id,
            fresh_authority,
            fresh_session,
            ConnectionPio { vfs: Some(vfs), agent: Some(fresh_agent) },
            fresh_binding,
            rotated,
            detached.telemetry_row,
            None,
            None,
        ) {
            return Err(SelectorRejection::Full);
        }
        Ok((old_connection_id, rotated))
    }

    fn close_active_slot(&self, slot: &ConnectionSlot, now_ms: u64, _fatal: bool) {
        let record = {
            let node = LockNode::new();
            let mut guard = slot.lock(&node);
            guard.take()
        };
        let Some(record) = record else { return };
        if let Some(selector) = record.selector.as_ref() {
            self.unregister_selector(selector);
        }
        let session = {
            let node = LockNode::new();
            let mut guard = record.session.lock(&node);
            guard.take()
        };
        let pio = {
            let node = LockNode::new();
            let mut guard = record.pio.lock(&node);
            guard.take()
        };
        if let (Some(mut session), Some(mut pio)) = (session, pio) {
            if let Some(vfs) = pio.vfs.as_mut() {
                session.clunk_all_fids(&mut **vfs, now_ms);
            }
            if let Some(lease) = &session.lease {
                lease.deregister(record.lease_client_id.unwrap_or(record.client_id));
            }
        } else if let Some(lease) = &self.lease {
            lease.deregister(record.lease_client_id.unwrap_or(record.client_id));
        }
        self.unregister_telemetry(record.telemetry_row);
        {
            let node = LockNode::new();
            let mut index = self.index.lock(&node);
            index.clear_connection(record.connection_id);
        }
        {
            let node = LockNode::new();
            let mut map = self.client_map.lock(&node);
            map.remove(&record.client_id);
            if let Some(id) = record.lease_client_id {
                map.remove(&id);
            }
        }
        close_io_half(record.io_r.as_ref());
        close_io_half(record.io_w.as_ref());
    }

    /// Attach a duplicate listener ctl channel so fatal shutdown can wake a
    /// listener parked in `MeshListener::accept()` with `hangup`.
    fn attach_listener_stop(&self, chan: Chan) {
        let node = LockNode::new();
        *self.listener_stop.lock(&node) = Some(chan);
    }

    fn wake_listener(&self) {
        let node = LockNode::new();
        let mut guard = self.listener_stop.lock(&node);
        if let Some(mut chan) = guard.take() {
            let _ = crate::devip::write(&mut chan, b"hangup\n", u64::MAX);
            crate::namec::close_chan(&chan);
        }
    }

    /// Fatal listener shutdown: bump the shutdown generation, mark failed, and
    /// close every active and detached session.
    pub fn shutdown(&self, reason: &'static str, now_ms: u64) {
        self.quota_stop.store(true, AtomicOrdering::Release);
        if self.quota_started.load(AtomicOrdering::Acquire) {
            for _ in 0..50 {
                if self.quota_done.load(AtomicOrdering::Acquire) {
                    break;
                }
                let _ = crate::kproc::sleep_ms(10);
            }
        }
        self.wake_listener();
        self.shutdown_generation.fetch_add(1, AtomicOrdering::AcqRel);
        {
            let node = LockNode::new();
            let mut fatal = self.fatal.lock(&node);
            if fatal.is_none() {
                *fatal = Some(reason);
            }
        }
        self.publication.fail(reason);
        if self.listening.load(AtomicOrdering::Acquire) {
            super::note("failed", reason);
        }
        let slots: Vec<ConnectionSlot> = {
            let node = LockNode::new();
            let mut active = self.active.lock(&node);
            active.reserved = 0;
            core::mem::take(&mut active.map).into_values().collect()
        };
        for slot in slots {
            self.close_active_slot(&slot, now_ms, true);
        }
        let detached = {
            let node = LockNode::new();
            let mut registry = self.detached.lock(&node);
            registry.drain_all()
        };
        for entry in detached {
            self.cleanup_detached_payload(&entry.payload, now_ms);
        }
    }

    pub fn fail_root_loss(&self, now_ms: u64) {
        self.shutdown("mesh: export root lost", now_ms);
    }

    fn signal_fatal(&self, reason: &'static str) {
        {
            let node = LockNode::new();
            let mut fatal = self.fatal.lock(&node);
            if fatal.is_none() {
                *fatal = Some(reason);
            }
        }
        self.publication.fail(reason);
        self.wake_listener();
    }

    fn signal_root_loss(&self) {
        self.signal_fatal("mesh: export root lost");
    }

    fn poll_publication(
        &self,
        now_unix: u64,
        now_ms: u64,
    ) -> core::result::Result<SuccessorOutcome, &'static str> {
        if self.admission.is_reloading() {
            return Ok(SuccessorOutcome {
                installed: false,
                generation: self.publication.generation(),
                epoch: self.publication.epoch()?,
                closed_sessions: Vec::new(),
                downgraded: Vec::new(),
                fenced: Vec::new(),
            });
        }
        let _poll_guard = self.poll_gate.acquire();
        if let Some(reason) = self.fatal_reason() {
            self.shutdown(reason, now_ms);
            return Err(reason);
        }
        self.step_expire_detached(now_ms);
        match self.publication.stage_reload(now_unix) {
            Err(reason) => {
                self.shutdown(reason, now_ms);
                Err(reason)
            }
            Ok(None) => Ok(SuccessorOutcome {
                installed: false,
                generation: self.publication.generation(),
                epoch: self.publication.epoch()?,
                closed_sessions: Vec::new(),
                downgraded: Vec::new(),
                fenced: Vec::new(),
            }),
            Ok(Some(staged)) => self.apply_staged(staged, now_unix, now_ms),
        }
    }

    /// How many pollers parked on the poll gate (host tests: the gate must
    /// park a contender, never spin it).
    #[cfg(test)]
    pub(crate) fn poll_parks(&self) -> usize {
        self.poll_gate.parks()
    }

    /// Drive receipt recheck, detached expiry, and successor install. Host
    /// tests call this directly; workers call it between packets/timeouts.
    pub fn step_successor(
        &self,
        now_unix: u64,
        now_ms: u64,
    ) -> core::result::Result<SuccessorOutcome, &'static str> {
        let _ = self.feedback_publisher.publish(now_ms);
        self.poll_publication(now_unix, now_ms)
    }

    /// Install a staged successor obtained from
    /// [`PublicationState::stage_successor_artifacts`] in host tests.
    pub fn step_install_staged(
        &self,
        staged: StagedPublication,
        now_unix: u64,
        now_ms: u64,
    ) -> core::result::Result<SuccessorOutcome, &'static str> {
        let _ = self.feedback_publisher.publish(now_ms);
        let _poll_guard = self.poll_gate.acquire();
        self.apply_staged(staged, now_unix, now_ms)
    }

    fn apply_staged(
        &self,
        staged: StagedPublication,
        now_unix: u64,
        now_ms: u64,
    ) -> core::result::Result<SuccessorOutcome, &'static str> {
        if !self.admission.begin_reloading() {
            return Err("mesh: reload already in progress");
        }
        let result = self.apply_staged_inner(staged, now_unix, now_ms);
        self.admission.end_reloading();
        if let Err(reason) = &result
            && *reason != "mesh: rename gate busy"
        {
            self.shutdown(reason, now_ms);
        }
        result
    }

    fn apply_staged_inner(
        &self,
        staged: StagedPublication,
        now_unix: u64,
        now_ms: u64,
    ) -> core::result::Result<SuccessorOutcome, &'static str> {
        if !self.admission.drain_within(RELOAD_DRAIN_TIMEOUT_MS) {
            return Err("mesh: reload drain timeout");
        }
        let _rename = self
            .rename_gate
            .acquire_exclusive(RENAME_GATE_TIMEOUT_MS)
            .map_err(|_| "mesh: rename gate busy")?;
        let old_policy = {
            let node = LockNode::new();
            self.publication.policy_handle().lock(&node).clone()
        };
        let new_policy = staged.decoded.clone();
        let new_epoch = staged.snapshot.ack.crl.fields.current_epoch;
        let new_sequence = staged.decoded.header.policy_seq;

        let active_slots: Vec<(u32, ConnectionSlot)> = {
            let node = LockNode::new();
            let active = self.active.lock(&node);
            active.map.iter().map(|(id, slot)| (*id, Arc::clone(slot))).collect()
        };
        let detached_entries = {
            let node = LockNode::new();
            let registry = self.detached.lock(&node);
            registry.snapshot()
        };

        let mut close_active: BTreeSet<u32> = BTreeSet::new();
        let mut close_detached: Vec<(ResumeSelector, u32, Arc<Lock<Option<DetachedSession>>>)> =
            Vec::new();
        let mut fenced_clients: BTreeSet<u32> = BTreeSet::new();
        let mut perms_updates: Vec<(u32, u32, PermMask)> = Vec::new();
        let mut downgraded: Vec<(u32, ExportObjectId)> = Vec::new();

        struct PendingActive {
            connection_id: u32,
            client_id: u32,
            authority: Arc<Authority>,
            session_slot: Arc<Lock<Option<ExportSession>>>,
            prepared: crate::exportfs::PreparedSuccessor,
            before_leases: Vec<FidMetadataSnapshot>,
        }
        let mut pending_active: Vec<PendingActive> = Vec::new();
        for (connection_id, slot) in &active_slots {
            let extracted = {
                let node = LockNode::new();
                let guard = slot.lock(&node);
                match guard.as_ref() {
                    Some(record) => Some((
                        record.client_id,
                        Arc::clone(&record.authority),
                        Arc::clone(&record.session),
                        Arc::clone(&record.pio),
                    )),
                    None => None,
                }
            };
            let Some((client_id, authority, session_slot, pio_slot)) = extracted else {
                continue;
            };
            // Take the session and VFS out of their slot locks before
            // prepare_successor: lease downgrade callbacks run after the
            // session is restored so the connection worker can process the
            // client's RleaseAck while Reloading.
            let Some(mut session) = take_holder(&session_slot) else {
                close_active.insert(*connection_id);
                continue;
            };
            let Some(mut pio) = take_holder(&pio_slot) else {
                put_holder(&session_slot, session);
                close_active.insert(*connection_id);
                continue;
            };
            let Some(mut vfs) = pio.vfs.take() else {
                put_holder(&pio_slot, pio);
                put_holder(&session_slot, session);
                close_active.insert(*connection_id);
                continue;
            };
            let agent = pio.agent.take();
            let before_leases = session.fid_metadata_snapshot();
            let prepared = match session.prepare_successor(
                &staged.decoded,
                Some(&staged.snapshot),
                &mut *vfs,
                now_ms,
            ) {
                Ok(prepared) => prepared,
                Err(_) => crate::exportfs::PreparedSuccessor {
                    disposition: SuccessorDisposition::Close("successor recheck failed"),
                    demotions: Vec::new(),
                    updated_fids: Vec::new(),
                },
            };
            let snapshots = session.fid_metadata_snapshot();
            pio.vfs = Some(vfs);
            pio.agent = agent;
            put_holder(&pio_slot, pio);
            if matches!(prepared.disposition, SuccessorDisposition::Close(_)) {
                put_holder(&session_slot, session);
                self.reconcile_session_index(*connection_id, &snapshots);
                close_active.insert(*connection_id);
                continue;
            }
            if authority.credential_bytes().is_some()
                && authority.snapshot().is_some()
                && authority.survives_staged(&staged, now_unix).is_err()
            {
                put_holder(&session_slot, session);
                self.reconcile_session_index(*connection_id, &snapshots);
                close_active.insert(*connection_id);
                continue;
            }
            let Some(identity_snapshot) = authority.snapshot() else {
                put_holder(&session_slot, session);
                self.reconcile_session_index(*connection_id, &snapshots);
                close_active.insert(*connection_id);
                continue;
            };
            if policy_widens_for_identity(
                &old_policy,
                &new_policy,
                &identity_snapshot.verified_identity,
            ) {
                put_holder(&session_slot, session);
                self.reconcile_session_index(*connection_id, &snapshots);
                close_active.insert(*connection_id);
                continue;
            }
            if prepared.demotions.is_empty() {
                let disposition = session.finalize_successor(prepared, &BTreeMap::new());
                let snapshots = session.fid_metadata_snapshot();
                put_holder(&session_slot, session);
                self.reconcile_session_index(*connection_id, &snapshots);
                if matches!(disposition, SuccessorDisposition::Fenced) {
                    fenced_clients.insert(client_id);
                    close_active.insert(*connection_id);
                    continue;
                }
                self.collect_index_perm_updates(
                    *connection_id,
                    &identity_snapshot.verified_identity,
                    &new_policy,
                    &mut perms_updates,
                );
                continue;
            }
            session.set_reloading_ack_only(true);
            put_holder(&session_slot, session);
            self.reconcile_session_index(*connection_id, &snapshots);
            pending_active.push(PendingActive {
                connection_id: *connection_id,
                client_id,
                authority,
                session_slot,
                prepared,
                before_leases,
            });
        }

        for pending in pending_active {
            let connection_id = pending.connection_id;
            let client_id = pending.client_id;
            let broker = self.lease.clone();
            let mut lease_results: BTreeMap<u32, (u8, u64)> = BTreeMap::new();
            struct WaitingDemotion {
                fid: u32,
                object: crate::lease::LeaseObjectId,
                wait: crate::lease::LeaseWait,
                previous_generation: u64,
            }
            let mut waiting: Vec<WaitingDemotion> = Vec::new();
            for demotion in &pending.prepared.demotions {
                let lease_object = demotion.object_id.to_lease_object();
                if demotion.sync_failed {
                    lease_results.insert(
                        demotion.fid,
                        (0, demotion.previous_generation),
                    );
                    continue;
                }
                let Some(broker_ref) = broker.as_ref() else {
                    lease_results.insert(
                        demotion.fid,
                        (crate::lease::LEASE_MODE_READ, demotion.previous_generation),
                    );
                    continue;
                };
                match broker_ref.request_downgrade_object(
                    lease_object,
                    client_id,
                    now_ms,
                ) {
                    Ok(None) => {
                        let generation = broker_ref
                            .lease_generation_object(lease_object)
                            .unwrap_or(demotion.previous_generation);
                        let fenced = broker_ref.is_client_fenced(client_id)
                            || broker_ref
                                .validate_fence_object(
                                    lease_object,
                                    client_id,
                                    generation,
                                    false,
                                )
                                .is_err();
                        lease_results.insert(
                            demotion.fid,
                            (
                                if fenced { 0 } else { crate::lease::LEASE_MODE_READ },
                                generation,
                            ),
                        );
                    }
                    Ok(Some(wait)) => waiting.push(WaitingDemotion {
                        fid: demotion.fid,
                        object: lease_object,
                        wait,
                        previous_generation: demotion.previous_generation,
                    }),
                    Err(_) => {
                        let generation = broker_ref
                            .lease_generation_object(lease_object)
                            .unwrap_or(demotion.previous_generation);
                        lease_results.insert(demotion.fid, (0, generation));
                    }
                }
            }
            for item in waiting {
                let outcome = broker.as_ref().map(|broker_ref| {
                    broker_ref.wait_object(item.object, &item.wait, &export_now)
                });
                let generation = match outcome {
                    Some(Ok(current)) => {
                        let fenced = broker.as_ref().is_some_and(|broker_ref| {
                            broker_ref.is_client_fenced(client_id)
                                || broker_ref
                                    .validate_fence_object(
                                        item.object,
                                        client_id,
                                        current,
                                        false,
                                    )
                                    .is_err()
                        });
                        lease_results.insert(
                            item.fid,
                            (
                                if fenced { 0 } else { crate::lease::LEASE_MODE_READ },
                                current,
                            ),
                        );
                        current
                    }
                    Some(Err(_)) | None => {
                        let current = broker
                            .as_ref()
                            .and_then(|broker_ref| {
                                broker_ref.lease_generation_object(item.object)
                            })
                            .unwrap_or(item.previous_generation);
                        lease_results.insert(item.fid, (0, current));
                        current
                    }
                };
                let _ = generation;
            }
            let Some(mut session) = take_holder(&pending.session_slot) else {
                close_active.insert(connection_id);
                continue;
            };
            session.set_reloading_ack_only(false);
            let disposition = session.finalize_successor(pending.prepared, &lease_results);
            let snapshots = session.fid_metadata_snapshot();
            for after in &snapshots {
                if let Some(before) = pending
                    .before_leases
                    .iter()
                    .find(|before| before.fid == after.fid)
                    && before.lease_mode == crate::lease::LEASE_MODE_WRITE
                    && after.lease_mode == crate::lease::LEASE_MODE_READ
                {
                    downgraded.push((connection_id, after.object));
                }
            }
            put_holder(&pending.session_slot, session);
            self.reconcile_session_index(connection_id, &snapshots);
            if matches!(disposition, SuccessorDisposition::Fenced) {
                fenced_clients.insert(client_id);
                close_active.insert(connection_id);
                continue;
            }
            if let Some(snapshot) = pending.authority.snapshot() {
                self.collect_index_perm_updates(
                    connection_id,
                    &snapshot.verified_identity,
                    &new_policy,
                    &mut perms_updates,
                );
            }
        }

        let mut surviving_detached: Vec<(ResumeSelector, Arc<Lock<Option<DetachedSession>>>)> =
            Vec::new();
        for entry in &detached_entries {
            let (authority, client_id, session, vfs) = {
                let node = LockNode::new();
                let mut guard = entry.payload.lock(&node);
                match guard.as_mut() {
                    Some(detached) => (
                        Some(Arc::clone(&detached.authority)),
                        detached.client_id,
                        detached.session.take(),
                        detached.vfs.take(),
                    ),
                    None => (None, 0, None, None),
                }
            };
            let Some(authority) = authority else {
                close_detached.push((
                    entry.selector,
                    entry.connection_id,
                    Arc::clone(&entry.payload),
                ));
                continue;
            };
            let (mut session, mut vfs) = match (session, vfs) {
                (Some(session), Some(vfs)) => (session, vfs),
                (session, vfs) => {
                    let node = LockNode::new();
                    let mut guard = entry.payload.lock(&node);
                    if let Some(detached) = guard.as_mut() {
                        if detached.session.is_none() {
                            detached.session = session;
                        }
                        if detached.vfs.is_none() {
                            detached.vfs = vfs;
                        }
                    }
                    close_detached.push((
                        entry.selector,
                        entry.connection_id,
                        Arc::clone(&entry.payload),
                    ));
                    continue;
                }
            };
            let before_leases = session.fid_metadata_snapshot();
            let disposition = session
                .recheck_successor_with_publication(
                    &staged.decoded,
                    Some(&staged.snapshot),
                    &mut *vfs,
                    now_ms,
                )
                .unwrap_or(SuccessorDisposition::Close("successor recheck failed"));
            let snapshots = session.fid_metadata_snapshot();
            if !disposition.requires_close() {
                for after in &snapshots {
                    if let Some(before) =
                        before_leases.iter().find(|before| before.fid == after.fid)
                        && before.lease_mode == crate::lease::LEASE_MODE_WRITE
                        && after.lease_mode == crate::lease::LEASE_MODE_READ
                    {
                        downgraded.push((entry.connection_id, after.object));
                    }
                }
            }
            {
                let node = LockNode::new();
                let mut guard = entry.payload.lock(&node);
                if let Some(detached) = guard.as_mut() {
                    detached.session = Some(session);
                    detached.vfs = Some(vfs);
                }
            }
            self.reconcile_session_index(entry.connection_id, &snapshots);
            if disposition.requires_close() {
                close_detached.push((
                    entry.selector,
                    entry.connection_id,
                    Arc::clone(&entry.payload),
                ));
                continue;
            }
            if authority.credential_bytes().is_some()
                && authority.snapshot().is_some()
                && authority.survives_staged(&staged, now_unix).is_err()
            {
                close_detached.push((
                    entry.selector,
                    entry.connection_id,
                    Arc::clone(&entry.payload),
                ));
                continue;
            }
            let Some(snapshot) = authority.snapshot() else {
                close_detached.push((
                    entry.selector,
                    entry.connection_id,
                    Arc::clone(&entry.payload),
                ));
                continue;
            };
            if policy_widens_for_identity(
                &old_policy,
                &new_policy,
                &snapshot.verified_identity,
            ) {
                close_detached.push((
                    entry.selector,
                    entry.connection_id,
                    Arc::clone(&entry.payload),
                ));
                continue;
            }
            if matches!(disposition, SuccessorDisposition::Fenced) {
                fenced_clients.insert(client_id);
                close_detached.push((
                    entry.selector,
                    entry.connection_id,
                    Arc::clone(&entry.payload),
                ));
                continue;
            }
            surviving_detached.push((entry.selector, Arc::clone(&entry.payload)));
            self.collect_index_perm_updates(
                entry.connection_id,
                &snapshot.verified_identity,
                &new_policy,
                &mut perms_updates,
            );
        }

        if let Some(reason) = self.fatal_reason() {
            return Err(reason);
        }
        let new_generation = self.publication.install_staged(staged)?;
        if !perms_updates.is_empty() {
            let node = LockNode::new();
            let mut index = self.index.lock(&node);
            for (connection_id, fid, perms) in perms_updates {
                index.set_effective_perms(connection_id, fid, perms);
            }
        }
        for (id, slot) in &active_slots {
            if close_active.contains(id) {
                continue;
            }
            let node = LockNode::new();
            let mut guard = slot.lock(&node);
            if let Some(record) = guard.as_mut() {
                record.publication_generation = new_generation;
                record.authority.note_publication_generation(new_generation);
                let snode = LockNode::new();
                let mut session_guard = record.session.lock(&snode);
                if let Some(session) = session_guard.as_mut() {
                    session.bump_export_state_generation();
                }
            }
        }
        for (selector, payload) in &surviving_detached {
            {
                let node = LockNode::new();
                let mut registry = self.detached.lock(&node);
                let _ = registry.update_generation(selector, new_epoch, new_sequence);
            }
            let node = LockNode::new();
            let mut guard = payload.lock(&node);
            if let Some(detached) = guard.as_mut() {
                detached._publication_generation = new_generation;
                detached._binding.epoch = new_epoch;
                if new_sequence >= detached._binding.sequence {
                    detached._binding.sequence = new_sequence;
                }
                detached.authority.note_publication_generation(new_generation);
            }
        }
        let mut closed_sessions = Vec::new();
        for id in &close_active {
            let slot = {
                let node = LockNode::new();
                let mut active = self.active.lock(&node);
                active.map.remove(id)
            };
            if let Some(slot) = slot {
                self.close_active_slot(&slot, now_ms, false);
                closed_sessions.push(*id);
            }
        }
        for (selector, connection_id, payload) in close_detached {
            let removed = {
                let node = LockNode::new();
                let mut registry = self.detached.lock(&node);
                registry.remove(&selector)
            };
            if removed.is_some() {
                self.cleanup_detached_payload(&payload, now_ms);
                closed_sessions.push(connection_id);
            }
        }
        closed_sessions.sort_unstable();
        closed_sessions.dedup();
        downgraded.sort_by_key(|(connection_id, object)| (*connection_id, *object));
        downgraded.dedup();
        let mut fenced: Vec<u32> = fenced_clients.into_iter().collect();
        fenced.sort_unstable();
        Ok(SuccessorOutcome {
            installed: true,
            generation: new_generation,
            epoch: new_epoch,
            closed_sessions,
            downgraded,
            fenced,
        })
    }

    fn collect_index_perm_updates(
        &self,
        connection_id: u32,
        identity: &VerifiedIdentity,
        policy: &DecodedPolicy,
        perms_updates: &mut Vec<(u32, u32, PermMask)>,
    ) {
        let entries = {
            let node = LockNode::new();
            let index = self.index.lock(&node);
            index
                .entries_for_connection(connection_id)
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        };
        for entry in entries {
            let path = core::str::from_utf8(&entry.path).unwrap_or("/");
            let new_mask = policy
                .scope_by_path(path)
                .and_then(|scope| effective_perms_for_scope(policy, identity, scope.scope_id))
                .unwrap_or(PermMask::EMPTY);
            perms_updates.push((connection_id, entry.fid, new_mask));
        }
    }
}

/// A frame began and its remainder did not arrive in the reader's wait again.
/// The stream is mid-frame: a caller must close, never read on as if nothing
/// had arrived.
const STALLED: &str = "mesh: read stalled";

/// Read one length-prefixed frame, the same wait for its first byte and for
/// its rest (see [`read_frame_idle`]).
fn read_frame_timeout(
    io: &mut dyn MntIo,
    msize: u32,
    timeout_ms: u64,
) -> core::result::Result<Vec<u8>, &'static str> {
    read_frame_idle(io, msize, timeout_ms, timeout_ms)
}

/// Read one length-prefixed frame.  `idle_ms` bounds the wait for the
/// frame's first byte, in reads no longer than the time left to it, and
/// `mesh: read timeout` is returned only there: both callers take that error
/// as "nothing arrived" and read again, so the stream has to be at a frame
/// boundary when it is returned.  Once a byte is in hand the frame is read
/// to its end, with `rest_ms` for the rest; a peer that stops halfway gets
/// [`STALLED`].  The two waits are apart because a caller with a reason to
/// wake early (a reply falling due) shortens only the first: a frame that
/// has begun is finished at its own pace.
fn read_frame_idle(
    io: &mut dyn MntIo,
    msize: u32,
    idle_ms: u64,
    rest_ms: u64,
) -> core::result::Result<Vec<u8>, &'static str> {
    let mut prefix = [0u8; 4];
    let start = clock::now_ms();
    let mut read = 0usize;
    let mut rest_deadline = u64::MAX;
    while read < prefix.len() {
        if read == 0 {
            if clock::now_ms().saturating_sub(start) > idle_ms {
                return Err("mesh: read timeout");
            }
        } else if clock::now_ms() > rest_deadline {
            return Err(STALLED);
        }
        let now = clock::now_ms();
        let wait = if read == 0 {
            start.saturating_add(idle_ms).saturating_sub(now).clamp(1, 100)
        } else {
            100
        };
        match io.read_deadline(&mut prefix[read..], wait) {
            Ok(0) => return Err(DENIED),
            Ok(n) => {
                if read == 0 {
                    rest_deadline = now.saturating_add(rest_ms);
                }
                read += n as usize;
            }
            Err("connection timed out") | Err("mesh: read timeout") => continue,
            Err(e) => return Err(e),
        }
    }
    let size = u32::from_le_bytes(prefix) as usize;
    if size < 7 || size > msize as usize {
        return Err(DENIED);
    }
    let mut frame = vec![0u8; size];
    frame[..4].copy_from_slice(&prefix);
    let mut got = 4usize;
    while got < size {
        if clock::now_ms() > rest_deadline {
            return Err(STALLED);
        }
        match io.read_deadline(&mut frame[got..], 100) {
            Ok(0) => return Err(DENIED),
            Ok(n) => got += n as usize,
            Err("connection timed out") | Err("mesh: read timeout") => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(frame)
}

fn write_frame_checked(io: &mut dyn MntIo, frame: &[u8]) -> core::result::Result<(), &'static str> {
    let n = io.write_msg(frame)?;
    if n as usize != frame.len() {
        return Err(DENIED);
    }
    Ok(())
}

fn close_io_half(io: Option<&Arc<Lock<Box<dyn MntIo + Send>>>>) {
    let Some(io) = io else { return };
    let node = LockNode::new();
    if let Some(mut guard) = io.try_lock(&node) {
        guard.close_chan();
    }
}

/// Wraps a backend VFS to classify canonical root-loss errors and signal the
/// owning listener without taking any session lock in the VFS callback path.
struct RootWatchVfs {
    inner: Box<dyn ExportVfs>,
    instance: Weak<ExportInstance>,
}

impl RootWatchVfs {
    fn check<T>(
        &self,
        result: core::result::Result<T, &'static str>,
    ) -> core::result::Result<T, &'static str> {
        if let Err(error) = result
            && is_root_lost_error(error)
            && let Some(instance) = self.instance.upgrade()
        {
            instance.signal_root_loss();
        }
        result
    }
}

impl ExportVfs for RootWatchVfs {
    fn root_qid(&self) -> Qid {
        self.inner.root_qid()
    }

    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        let result = self.inner.walk(from, name);
        self.check(result)
    }

    fn open(
        &mut self,
        qid: &Qid,
        mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        let result = self.inner.open(qid, mode, format);
        self.check(result)
    }

    fn read(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        let result = self.inner.read(qid, offset, count);
        self.check(result)
    }

    fn read_with_format(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
        format: OpenFormat,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        let result = self.inner.read_with_format(qid, offset, count, format);
        self.check(result)
    }

    fn write(
        &mut self,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        let result = self.inner.write(qid, offset, data);
        self.check(result)
    }

    fn stat(&self, qid: &Qid) -> core::result::Result<Vec<u8>, &'static str> {
        let result = self.inner.stat(qid);
        self.check(result)
    }

    fn wstat(&mut self, qid: &Qid, stat: &[u8]) -> core::result::Result<(), &'static str> {
        let result = self.inner.wstat(qid, stat);
        self.check(result)
    }

    fn set_request_deadline(&mut self, deadline_ns: Option<u64>, arrived_ms: u64) {
        self.inner.set_request_deadline(deadline_ns, arrived_ms)
    }

    fn create(
        &mut self,
        from: &Qid,
        name: &[u8],
        mode: u8,
    ) -> core::result::Result<Qid, &'static str> {
        let result = self.inner.create(from, name, mode);
        self.check(result)
    }

    fn remove(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        let result = self.inner.remove(qid);
        self.check(result)
    }

    fn clunk(&mut self, qid: &Qid) {
        self.inner.clunk(qid)
    }

    fn volatility(&self, qid: &Qid) -> crate::fid::VolatilityClass {
        self.inner.volatility(qid)
    }

    fn page_manifest_capability(&self) -> Option<&dyn crate::exportfs::PageManifestCapability> {
        self.inner.page_manifest_capability()
    }

    fn sync(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        let result = self.inner.sync(qid);
        self.check(result)
    }

    fn on_lease_fence(&mut self, qid: &Qid, fence: crate::chan::tlv::LeaseFence) {
        self.inner.on_lease_fence(qid, fence)
    }

    fn sync_fenced(
        &mut self,
        qid: &Qid,
        lease_generation: u64,
    ) -> core::result::Result<(), &'static str> {
        let result = self.inner.sync_fenced(qid, lease_generation);
        self.check(result)
    }

    fn attach_fid(&mut self, fid: u32, aname: &[u8]) -> core::result::Result<Qid, &'static str> {
        let result = self.inner.attach_fid(fid, aname);
        self.check(result)
    }

    fn walk_fid(
        &mut self,
        fid: u32,
        from: &Qid,
        newfid: u32,
        name: &[u8],
    ) -> core::result::Result<Qid, &'static str> {
        let result = self.inner.walk_fid(fid, from, newfid, name);
        self.check(result)
    }

    fn clone_fid(
        &mut self,
        from_fid: u32,
        newfid: u32,
        qid: &Qid,
    ) -> core::result::Result<Qid, &'static str> {
        let result = self.inner.clone_fid(from_fid, newfid, qid);
        self.check(result)
    }

    fn open_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        let result = self.inner.open_fid(fid, qid, mode, format);
        self.check(result)
    }

    fn read_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        offset: u64,
        count: u32,
        format: OpenFormat,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        let result = self.inner.read_fid(fid, qid, offset, count, format);
        self.check(result)
    }

    fn write_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        let result = self.inner.write_fid(fid, qid, offset, data);
        self.check(result)
    }

    fn stat_fid(&self, fid: u32, qid: &Qid) -> core::result::Result<Vec<u8>, &'static str> {
        let result = self.inner.stat_fid(fid, qid);
        self.check(result)
    }

    fn wstat_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        stat: &[u8],
    ) -> core::result::Result<(), &'static str> {
        let result = self.inner.wstat_fid(fid, qid, stat);
        self.check(result)
    }

    fn create_fid(
        &mut self,
        fid: u32,
        from: &Qid,
        name: &[u8],
        perm: u32,
        mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<Qid, &'static str> {
        let result = self.inner.create_fid(fid, from, name, perm, mode, format);
        self.check(result)
    }

    fn rollback_create_fid(
        &mut self,
        fid: u32,
        parent: &Qid,
        name: &[u8],
        qid: &Qid,
    ) -> core::result::Result<(), &'static str> {
        let result = self.inner.rollback_create_fid(fid, parent, name, qid);
        self.check(result)
    }

    fn commit_create_fid(&mut self, fid: u32, qid: &Qid) {
        self.inner.commit_create_fid(fid, qid)
    }

    fn remove_fid(&mut self, fid: u32, qid: &Qid) -> core::result::Result<(), &'static str> {
        let result = self.inner.remove_fid(fid, qid);
        self.check(result)
    }

    fn clunk_fid(&mut self, fid: u32, qid: &Qid) {
        self.inner.clunk_fid(fid, qid)
    }

    fn discard_fid(&mut self, fid: u32, qid: &Qid) {
        self.inner.discard_fid(fid, qid)
    }

    fn volatility_fid(&self, fid: u32, qid: &Qid) -> crate::fid::VolatilityClass {
        self.inner.volatility_fid(fid, qid)
    }

    fn sync_fid(&mut self, fid: u32, qid: &Qid) -> core::result::Result<(), &'static str> {
        let result = self.inner.sync_fid(fid, qid);
        self.check(result)
    }

    fn sync_fid_fenced(
        &mut self,
        fid: u32,
        qid: &Qid,
        lease_generation: u64,
    ) -> core::result::Result<(), &'static str> {
        let result = self.inner.sync_fid_fenced(fid, qid, lease_generation);
        self.check(result)
    }

    fn object_identity(&self, fid: u32, qid: &Qid) -> ExportObjectId {
        self.inner.object_identity(fid, qid)
    }

    fn on_lease_fence_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        fence: crate::chan::tlv::LeaseFence,
    ) {
        self.inner.on_lease_fence_fid(fid, qid, fence)
    }

    fn reserve_create(
        &mut self,
        parent_fid: u32,
        parent: &Qid,
        name: &[u8],
    ) -> core::result::Result<(), &'static str> {
        let result = self.inner.reserve_create(parent_fid, parent, name);
        self.check(result)
    }

    fn release_create_reservation(&mut self, parent_fid: u32, parent: &Qid, name: &[u8]) {
        self.inner.release_create_reservation(parent_fid, parent, name)
    }

    fn reserve_open(
        &mut self,
        fid: u32,
        qid: &Qid,
        write: bool,
    ) -> core::result::Result<(), &'static str> {
        let result = self.inner.reserve_open(fid, qid, write);
        self.check(result)
    }

    fn release_open_reservation(&mut self, fid: u32, qid: &Qid) {
        self.inner.release_open_reservation(fid, qid)
    }
}

pub(super) fn control<'a>(verb: &str, mut words: impl Iterator<Item = &'a str>) -> Result<()> {
    if verb == "export" {
        let config = parse_export_fields(words)?;
        return export_control(config);
    }
    if verb != "mount" {
        return Err(DENIED);
    }
    let mut word = || words.next().ok_or(DENIED);
    let port = parse_u16(word()?)?;
    let name = word()?;
    let path = word()?;
    let user = word()?;
    validate_common_fields(port, name, path, user)?;
    let profile = format!("profile={name}");
    let ip = word()?;
    let target = word()?;
    if words.next().is_some()
        || !target.starts_with('/')
        || crate::devcons::current_user()? != user.as_bytes()
    {
        return Err(DENIED);
    }
    let endpoints = if ip.contains(',') {
        parse_mount_endpoints(ip, port)?
    } else {
        alloc::vec::Vec::new()
    };
    let multipath = endpoints.len() > 1;
    let rekey = ProtectedRekey::new(path.as_bytes(), profile.clone())?;
    if multipath {
        let local_node = rekey.local_node("client")?;
        let (r, w) = super::udp::client_udp(&endpoints)?;
        let mut rpc = FactotumRpc::open(path.as_bytes(), b"", b"")?;
        let agent = Rpc::new(|line: &[u8]| rpc.req(line).map_err(Into::into), 4096)?;
        let options = crate::aead_loop::CertifiedClientOptions {
            require_multipath: true,
            datagram_capable: true,
            local_node,
            endpoints: endpoints.clone(),
        };
        let mnt = crate::aead_loop::finish_certified_with_options(
            r,
            w,
            agent,
            &profile,
            user.as_bytes(),
            Some(Box::new(rekey)),
            &options,
        )?;
        let root = crate::devmnt::attach_as(&mnt, user.as_bytes(), b"")?;
        let root_fid = root.mnt_fid.as_ref().map(|fid| **fid).unwrap_or(0);
        bind_root(root, target.as_bytes())?;
        let node = LockNode::new();
        MOUNTS.lock(&node).push(MountRecord {
            id: NEXT_MOUNT_ID.fetch_add(1, Ordering::AcqRel),
            mnt: Arc::downgrade(&mnt),
            _held: Some(mnt),
            root_fid,
            auth: AuthMode { path: path.as_bytes().to_vec(), profile: name.as_bytes().to_vec() },
            ip: ip.as_bytes().to_vec(),
            port,
        });
    } else {
        let mut rpc = FactotumRpc::open(path.as_bytes(), b"", b"")?;
        let agent = Rpc::new(|line: &[u8]| rpc.req(line).map_err(Into::into), 4096)?;
        let (r, w) = dial(ip, port)?;
        let mnt = crate::aead_loop::finish_certified(
            r,
            w,
            agent,
            &profile,
            user.as_bytes(),
            Some(Box::new(rekey)),
        )?;
        mnt.set_read_timeout(MESH_READ_TIMEOUT_MS);
        let root = crate::devmnt::attach_as(&mnt, user.as_bytes(), b"")?;
        let root_fid = root.mnt_fid.as_ref().map(|fid| **fid).unwrap_or(0);
        bind_root(root, target.as_bytes())?;
        let node = LockNode::new();
        MOUNTS.lock(&node).push(MountRecord {
            id: NEXT_MOUNT_ID.fetch_add(1, Ordering::AcqRel),
            mnt: Arc::downgrade(&mnt),
            _held: Some(mnt),
            root_fid,
            auth: AuthMode { path: path.as_bytes().to_vec(), profile: name.as_bytes().to_vec() },
            ip: ip.as_bytes().to_vec(),
            port,
        });
    }
    Ok(())
}

fn parse_mount_endpoints(ip: &str, default_port: u16) -> Result<Vec<crate::mesh_route::Endpoint>> {
    let mut out = Vec::new();
    for item in ip.split(',') {
        if item.is_empty() {
            return Err(DENIED);
        }
        let (addr_text, port) = if let Some((addr, port_text)) = item.split_once('!') {
            (addr, parse_u16(port_text)?)
        } else {
            (item, default_port)
        };
        let addr = crate::devip::parse_ip(addr_text.as_bytes()).ok_or(DENIED)?;
        if addr == [0u8; 16] || port == 0 {
            return Err(DENIED);
        }
        let endpoint = crate::mesh_route::Endpoint::new(addr, port);
        if out.contains(&endpoint) || out.len() >= crate::mesh_route::MAX_ROUTES {
            return Err(DENIED);
        }
        out.push(endpoint);
    }
    if out.is_empty() {
        return Err(DENIED);
    }
    Ok(out)
}

fn export_control(config: ExportConfig) -> Result<()> {
    // iseve authorizes syntax/configuration only: never attach the export root
    // or backend state under the ctl/hostowner context.
    if !crate::devcons::iseve()? {
        return Err(DENIED);
    }
    let factotum = Arc::new(FactotumRpcFactory::resolve(config.rpc_path.as_bytes())?);
    let blueprint = NamespaceBlueprint::capture()?;
    dispatch_mapped_user_worker(config, blueprint, factotum)
}

fn dispatch_mapped_user_worker(
    config: ExportConfig,
    blueprint: NamespaceBlueprint,
    factotum: Arc<FactotumRpcFactory>,
) -> Result<()> {
    if crate::kproc::hooks().is_none() {
        return Err(DENIED);
    }
    ensure_export_worker()?;
    let token = enqueue_listener_job(config, blueprint, factotum)?;
    wait_export_job(token)
}

const MAX_EXPORT_WORKERS: u32 = (MAX_ACTIVE_CONNECTIONS as u32) + 4;
static EXPORT_WORKERS: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

fn ensure_export_worker() -> Result<()> {
    loop {
        let current = EXPORT_WORKERS.load(AtomicOrdering::Acquire);
        if current >= MAX_EXPORT_WORKERS {
            return Ok(());
        }
        if EXPORT_WORKERS
            .compare_exchange(
                current,
                current + 1,
                AtomicOrdering::AcqRel,
                AtomicOrdering::Acquire,
            )
            .is_ok()
        {
            if crate::kproc::kproc_create("mesh-export", export_job_entry).is_err() {
                EXPORT_WORKERS.fetch_sub(1, AtomicOrdering::AcqRel);
                return Err(DENIED);
            }
            return Ok(());
        }
    }
}

enum ExportJob {
    Listener {
        token: u64,
        config: ExportConfig,
        blueprint: NamespaceBlueprint,
        factotum: Arc<FactotumRpcFactory>,
    },
    Connection {
        instance: Arc<ExportInstance>,
        connection_id: u32,
        r: Box<dyn MntIo + Send>,
        w: Box<dyn MntIo + Send>,
    },
    Watchdog {
        instance: Arc<ExportInstance>,
    },
    UdpListener {
        instance: Arc<ExportInstance>,
        listener: super::udp::UdpListener,
    },
    QuotaWorker {
        instance: Arc<ExportInstance>,
        runtime: alloc::boxed::Box<dyn crate::quota_runtime::QuotaLifecycle>,
    },
}

struct ExportJobQueue {
    jobs: alloc::collections::VecDeque<ExportJob>,
    results: BTreeMap<u64, core::result::Result<(), &'static str>>,
    next_token: u64,
}

static EXPORT_JOBS: Lock<ExportJobQueue> = Lock::new(
    "mesh-export-jobs",
    ExportJobQueue {
        jobs: alloc::collections::VecDeque::new(),
        results: BTreeMap::new(),
        next_token: 1,
    },
);

const MAX_PENDING_EXPORT_JOBS: usize = 64;

fn enqueue_listener_job(
    config: ExportConfig,
    blueprint: NamespaceBlueprint,
    factotum: Arc<FactotumRpcFactory>,
) -> Result<u64> {
    let node = LockNode::new();
    let mut queue = EXPORT_JOBS.lock(&node);
    if queue.jobs.len() >= MAX_PENDING_EXPORT_JOBS {
        return Err(DENIED);
    }
    let token = queue.next_token;
    queue.next_token = queue.next_token.wrapping_add(1).max(1);
    queue.jobs.push_back(ExportJob::Listener { token, config, blueprint, factotum });
    Ok(token)
}

fn wait_export_job(token: u64) -> Result<()> {
    loop {
        {
            let node = LockNode::new();
            let mut queue = EXPORT_JOBS.lock(&node);
            if let Some(result) = queue.results.remove(&token) {
                return result.map_err(|_| DENIED);
            }
        }
        let _ = crate::kproc::sleep_ms(1);
    }
}

pub(crate) fn export_job_entry() -> ! {
    loop {
        let job = {
            let node = LockNode::new();
            let mut queue = EXPORT_JOBS.lock(&node);
            queue.jobs.pop_front()
        };
        match job {
            Some(ExportJob::Listener { token, config, blueprint, factotum }) => {
                let result = run_listener_worker(config, blueprint, factotum);
                let node = LockNode::new();
                let mut queue = EXPORT_JOBS.lock(&node);
                queue.results.insert(token, result);
            }
            Some(ExportJob::Connection { instance, connection_id, r, w }) => {
                run_connection_job(instance, connection_id, r, w);
            }
            Some(ExportJob::Watchdog { instance }) => {
                run_watchdog_job(instance);
            }
            Some(ExportJob::UdpListener { instance, listener }) => {
                run_udp_listener_job(instance, listener);
            }
            Some(ExportJob::QuotaWorker { instance, runtime }) => {
                run_quota_worker_job(instance, runtime);
            }
            None => {
                let _ = crate::kproc::sleep_ms(5);
            }
        }
    }
}

fn run_listener_worker(
    config: ExportConfig,
    blueprint: NamespaceBlueprint,
    factotum: Arc<FactotumRpcFactory>,
) -> core::result::Result<(), &'static str> {
    chan_vfs::enter_mapped_user(config.user_bytes())?;
    let instance = ExportInstance::load(config.clone(), blueprint)?;
    instance.set_factotum(factotum);
    super::note("exporting", "listening");
    instance.listening.store(true, AtomicOrdering::Release);
    let listener = match MeshListener::announce(config.port) {
        Ok(listener) => listener,
        Err(e) => {
            super::note("failed", e);
            return Err(DENIED);
        }
    };
    instance.attach_listener_stop(listener._announcer.get().dup());
    if let Some(runtime) = instance.take_quota_runtime() {
        if ensure_export_worker().is_err() {
            instance.wake_listener();
            return Err(DENIED);
        }
        let queued = {
            let node = LockNode::new();
            let mut queue = EXPORT_JOBS.lock(&node);
            if queue.jobs.len() >= MAX_PENDING_EXPORT_JOBS {
                false
            } else {
                queue.jobs.push_back(ExportJob::QuotaWorker {
                    instance: Arc::clone(&instance),
                    runtime,
                });
                true
            }
        };
        if !queued {
            instance.wake_listener();
            return Err(DENIED);
        }
        instance.quota_started.store(true, AtomicOrdering::Release);
    }
    let udp_listener = match super::udp::UdpListener::announce(config.port) {
        Ok(listener) => listener,
        Err(e) => {
            super::note("failed", e);
            return Err(DENIED);
        }
    };
    if ensure_export_worker().is_err() || ensure_export_worker().is_err() {
        instance.wake_listener();
        return Err(DENIED);
    }
    {
        let node = LockNode::new();
        let mut queue = EXPORT_JOBS.lock(&node);
        if queue.jobs.len() + 2 > MAX_PENDING_EXPORT_JOBS {
            drop(queue);
            drop(node);
            instance.wake_listener();
            return Err(DENIED);
        }
        queue.jobs.push_back(ExportJob::Watchdog { instance: Arc::clone(&instance) });
        queue.jobs.push_back(ExportJob::UdpListener {
            instance: Arc::clone(&instance),
            listener: udp_listener,
        });
    }
    loop {
        if let Some(reason) = instance.fatal_reason() {
            instance.shutdown(reason, clock::now_ms());
            return Err(reason);
        }
        let now_unix = unix_seconds()?;
        let now_ms = clock::now_ms();
        if let Err(reason) = instance.poll_publication(now_unix, now_ms) {
            return Err(reason);
        }
        instance.step_expire_detached(now_ms);
        if instance.active_count() >= MAX_ACTIVE_CONNECTIONS {
            let _ = crate::kproc::sleep_ms(1);
            continue;
        }
        let (mut r, mut w) = match listener.accept() {
            Ok(pair) => pair,
            Err(_) => {
                if instance.fatal_reason().is_some() {
                    continue;
                }
                let _ = crate::kproc::sleep_ms(1);
                continue;
            }
        };
        let connection_id = match instance.begin_accept() {
            Ok(id) => {
                instance.note_status_accept();
                id
            }
            Err(_) => {
                r.close_chan();
                w.close_chan();
                continue;
            }
        };
        if ensure_export_worker().is_err() {
            instance.abort_accept(connection_id);
            continue;
        }
        let job = ExportJob::Connection {
            instance: Arc::clone(&instance),
            connection_id,
            r,
            w,
        };
        let queued = {
            let node = LockNode::new();
            let mut queue = EXPORT_JOBS.lock(&node);
            if queue.jobs.len() >= MAX_PENDING_EXPORT_JOBS {
                false
            } else {
                queue.jobs.push_back(job);
                true
            }
        };
        if !queued {
            instance.abort_accept(connection_id);
            continue;
        }
    }
}

fn run_udp_listener_job(instance: Arc<ExportInstance>, mut listener: super::udp::UdpListener) {
    let writer = listener.writer();
    let mut peers: Vec<Arc<Lock<super::udp::UdpPeerInbox>>> = Vec::new();
    loop {
        if instance.fatal_reason().is_some() {
            return;
        }
        let now_ms = clock::now_ms();
        let now_unix = unix_seconds().unwrap_or(0);
        if instance.poll_publication(now_unix, now_ms).is_err() {
            return;
        }
        instance.step_expire_detached(now_ms);
        peers.retain(|state| !super::udp::peer_closed(state));
        let datagram = match listener.recv_timeout(50) {
            Ok(Some(datagram)) => datagram,
            Ok(None) => continue,
            Err(_) => {
                let _ = crate::kproc::sleep_ms(1);
                continue;
            }
        };
        let (src, payload) = datagram;
        let existing = peers.iter().find_map(|state| {
            let node = LockNode::new();
            let guard = state.lock(&node);
            (!guard.closed && guard.primary.port == src.port).then(|| Arc::clone(state))
        });
        if let Some(state) = existing {
            super::udp::peer_push(&state, src, payload);
            continue;
        }
        if instance.active_count() >= MAX_ACTIVE_CONNECTIONS {
            continue;
        }
        let state = super::udp::new_peer_state(src);
        super::udp::peer_push(&state, src, payload);
        peers.push(Arc::clone(&state));
        let r: Box<dyn MntIo + Send> = Box::new(super::udp::UdpServerRead::new(Arc::clone(&state)));
        let w: Box<dyn MntIo + Send> =
            Box::new(super::udp::UdpServerWrite::new(Arc::clone(&writer), src));
        let connection_id = match instance.begin_accept() {
            Ok(id) => {
                instance.note_status_accept();
                id
            }
            Err(_) => continue,
        };
        if ensure_export_worker().is_err() {
            instance.abort_accept(connection_id);
            continue;
        }
        let job = ExportJob::Connection {
            instance: Arc::clone(&instance),
            connection_id,
            r,
            w,
        };
        let queued = {
            let node = LockNode::new();
            let mut queue = EXPORT_JOBS.lock(&node);
            if queue.jobs.len() >= MAX_PENDING_EXPORT_JOBS {
                false
            } else {
                queue.jobs.push_back(job);
                true
            }
        };
        if !queued {
            instance.abort_accept(connection_id);
        }
    }
}

fn write_routed_connection_frames(
    instance: &Arc<ExportInstance>,
    connection_id: u32,
    slot: &ConnectionSlot,
    frames: Vec<crate::mesh_route::RoutedDatagram>,
    now_ms: u64,
) -> bool {
    if frames.is_empty() {
        return true;
    }
    let io_w = {
        let node = LockNode::new();
        let guard = slot.lock(&node);
        guard.as_ref().and_then(|record| record.io_w.clone())
    };
    let Some(io_w) = io_w else { return false };
    for reply in frames {
        let node = LockNode::new();
        let mut writer = io_w.lock(&node);
        match writer.write_routed(reply.route_id, reply.endpoint, &reply.datagram) {
            Ok(n) if n as usize == reply.datagram.len() => {}
            _ => {
                let _ = instance.close_connection(connection_id, now_ms);
                return false;
            }
        }
    }
    true
}

fn route_inner_frames(
    instance: &Arc<ExportInstance>,
    connection_id: u32,
    frames: Vec<Vec<u8>>,
    _now_ms: u64,
) -> core::result::Result<Vec<crate::mesh_route::RoutedDatagram>, &'static str> {
    if frames.is_empty() {
        return Ok(Vec::new());
    }
    let session_slot = {
        let node = LockNode::new();
        let active = instance.active.lock(&node);
        let slot = active.map.get(&connection_id).ok_or(DENIED)?;
        let guard = slot.lock(&node);
        let record = guard.as_ref().ok_or(DENIED)?;
        Arc::clone(&record.session)
    };
    let node = LockNode::new();
    let mut session = session_slot.lock(&node);
    let session = session.as_mut().ok_or(DENIED)?;
    let mut out = Vec::with_capacity(frames.len());
    for frame in frames {
        out.push(session.route_reply(frame).map_err(|_| DENIED)?);
    }
    Ok(out)
}

fn run_datagram_connection_loop(
    instance: &Arc<ExportInstance>,
    connection_id: u32,
    slot: &ConnectionSlot,
) {
    loop {
        let now_ms = clock::now_ms();
        if let Some(reason) = instance.fatal_reason() {
            instance.shutdown(reason, now_ms);
            return;
        }
        let now_unix = unix_seconds().unwrap_or(0);
        if instance.poll_publication(now_unix, now_ms).is_err() {
            return;
        }
        let (io_r, closed) = {
            let node = LockNode::new();
            let guard = slot.lock(&node);
            match guard.as_ref() {
                Some(record) => (record.io_r.clone(), record.closed || record.fenced),
                None => return,
            }
        };
        if closed {
            return;
        }
        let Some(io_r) = io_r else { return };
        let idle_ms = instance
            .deferred_wait_ms(connection_id, now_ms)
            .map_or(2, |wait| wait.min(2));
        let datagram = {
            let node = LockNode::new();
            let mut reader = io_r.lock(&node);
            reader.read_datagram(idle_ms)
        };
        let now = clock::now_ms();
        let mut replies = Vec::new();
        match datagram {
            Ok(Some((src, mut frame))) => {
                if instance
                    .poll_publication(unix_seconds().unwrap_or(0), now)
                    .is_err()
                {
                    return;
                }
                match instance.step_routed_packet(connection_id, src, &mut frame, now) {
                    Ok(mut routed) => replies.append(&mut routed),
                    Err(_) => {
                        if let Some(reason) = instance.fatal_reason() {
                            instance.shutdown(reason, now);
                        } else {
                            let _ = instance.close_connection(connection_id, now);
                        }
                        return;
                    }
                }
            }
            Ok(None) => {}
            Err(_) => {
                let _ = instance.step_detach(connection_id, now);
                return;
            }
        }
        match instance.step_deferred(connection_id, now) {
            Ok(deferred) => match route_inner_frames(instance, connection_id, deferred, now) {
                Ok(mut routed) => {
                    replies.append(&mut routed)
                }
                Err(_) => {
                    let _ = instance.close_connection(connection_id, now);
                    return;
                }
            },
            Err(_) => {
                if let Some(reason) = instance.fatal_reason() {
                    instance.shutdown(reason, now);
                } else {
                    let _ = instance.close_connection(connection_id, now);
                }
                return;
            }
        }
        match instance.poll_routed_reliability(connection_id, now) {
            Ok(mut timers) => replies.append(&mut timers),
            Err(_) => {
                let _ = instance.close_connection(connection_id, now);
                return;
            }
        }
        if !write_routed_connection_frames(instance, connection_id, slot, replies, now) {
            return;
        }
    }
}

fn run_quota_worker_job(
    instance: Arc<ExportInstance>,
    mut runtime: alloc::boxed::Box<dyn crate::quota_runtime::QuotaLifecycle>,
) {
    loop {
        if instance.quota_stop.load(AtomicOrdering::Acquire) || instance.fatal_reason().is_some() {
            break;
        }
        let now_unix_ms = unix_seconds().unwrap_or(0).saturating_mul(1000);
        runtime.step(now_unix_ms);
        for event in runtime.drain_events() {
            crate::println!("{}", event);
        }
        if instance.quota_stop.load(AtomicOrdering::Acquire) {
            break;
        }
        let _ = crate::kproc::sleep_ms(100);
    }
    let now_unix_ms = unix_seconds().unwrap_or(0).saturating_mul(1000);
    runtime.shutdown(now_unix_ms);
    for event in runtime.drain_events() {
        crate::println!("{}", event);
    }
    instance.quota_done.store(true, AtomicOrdering::Release);
}

fn run_watchdog_job(instance: Arc<ExportInstance>) {
    loop {
        let now_ms = clock::now_ms();
        if let Some(reason) = instance.fatal_reason() {
            instance.shutdown(reason, now_ms);
            return;
        }
        let now_unix = unix_seconds().unwrap_or(0);
        if instance.poll_publication(now_unix, now_ms).is_err() {
            return;
        }
        instance.step_expire_detached(now_ms);
        let _ = crate::kproc::sleep_ms(1000);
    }
}

fn run_connection_job(
    instance: Arc<ExportInstance>,
    connection_id: u32,
    r: Box<dyn MntIo + Send>,
    w: Box<dyn MntIo + Send>,
) {
    if chan_vfs::enter_mapped_user(instance.config.user_bytes()).is_err() {
        instance.abort_accept(connection_id);
        return;
    }
    let factotum = match instance.factotum().and_then(|factory| factory.open().ok()) {
        Some(rpc) => Box::new(rpc) as Box<dyn FactotumRpcChan>,
        None => {
            crate::println!(
                "mesh: certified session accept failed: factotum rpc unavailable"
            );
            instance.abort_accept(connection_id);
            return;
        }
    };
    let now_unix = unix_seconds().unwrap_or(0);
    if let Err(e) = instance.accept_with_id(connection_id, r, w, factotum, now_unix) {
        crate::println!("mesh: certified session accept failed: {e}");
        return;
    }
    run_connection_loop(&instance, connection_id);
}

fn write_connection_frames(
    instance: &Arc<ExportInstance>,
    connection_id: u32,
    slot: &ConnectionSlot,
    frames: Vec<Vec<u8>>,
    now_ms: u64,
) -> bool {
    if frames.is_empty() {
        return true;
    }
    let io_w = {
        let node = LockNode::new();
        let guard = slot.lock(&node);
        guard.as_ref().and_then(|record| record.io_w.clone())
    };
    let Some(io_w) = io_w else { return false };
    for reply in frames {
        let node = LockNode::new();
        let mut writer = io_w.lock(&node);
        if write_frame_checked(&mut **writer, &reply).is_err() {
            let _ = instance.close_connection(connection_id, now_ms);
            return false;
        }
    }
    true
}

/// How long a connection's read waits for a frame when no reply is due.
const IDLE_READ_MS: u64 = 1000;

fn run_connection_loop(instance: &Arc<ExportInstance>, connection_id: u32) {
    loop {
        let now_ms = clock::now_ms();
        if let Some(reason) = instance.fatal_reason() {
            instance.shutdown(reason, now_ms);
            return;
        }
        let now_unix = unix_seconds().unwrap_or(0);
        if instance.poll_publication(now_unix, now_ms).is_err() {
            return;
        }
        let slot = {
            let node = LockNode::new();
            let active = instance.active.lock(&node);
            match active.map.get(&connection_id) {
                Some(slot) => Arc::clone(slot),
                None => return,
            }
        };
        let (io_r, closed, datagram) = {
            let node = LockNode::new();
            let guard = slot.lock(&node);
            match guard.as_ref() {
                Some(record) => (
                    record.io_r.clone(),
                    record.closed || record.fenced,
                    record.datagram,
                ),
                None => return,
            }
        };
        if closed {
            return;
        }
        if datagram {
            run_datagram_connection_loop(instance, connection_id, &slot);
            return;
        }
        let Some(io_r) = io_r else { return };
        // A reply held for pacing wakes the read when it falls due; with none
        // held, the read idles for its whole wait.
        let idle_ms = instance
            .deferred_wait_ms(connection_id, now_ms)
            .map_or(IDLE_READ_MS, |wait| wait.min(IDLE_READ_MS));
        let frame = {
            let node = LockNode::new();
            let mut reader = io_r.lock(&node);
            read_frame_idle(
                &mut **reader,
                crate::devmnt::DEFAULT_MSIZE,
                idle_ms,
                IDLE_READ_MS,
            )
        };
        let mut frame = match frame {
            Ok(frame) => frame,
            Err("mesh: read timeout") => {
                let now = clock::now_ms();
                match instance.step_deferred(connection_id, now) {
                    Ok(frames) => {
                        if !write_connection_frames(
                            instance,
                            connection_id,
                            &slot,
                            frames,
                            now,
                        ) {
                            return;
                        }
                    }
                    Err(_) => {
                        if let Some(reason) = instance.fatal_reason() {
                            instance.shutdown(reason, now);
                        } else {
                            let _ = instance.close_connection(connection_id, now);
                        }
                        return;
                    }
                }
                continue;
            }
            Err(_) => {
                let _ = instance.step_detach(connection_id, now_ms);
                return;
            }
        };
        // Recheck after the blocking read so every request uses the latest publication.
        let now_ms = clock::now_ms();
        let now_unix = unix_seconds().unwrap_or(0);
        if instance.poll_publication(now_unix, now_ms).is_err() {
            return;
        }
        let mut replies = match instance.step_packet(connection_id, &mut frame, now_ms) {
            Ok(replies) => replies,
            Err(_) => {
                if let Some(reason) = instance.fatal_reason() {
                    instance.shutdown(reason, now_ms);
                } else {
                    let _ = instance.close_connection(connection_id, now_ms);
                }
                return;
            }
        };
        let now = clock::now_ms();
        if let Ok(mut deferred) = instance.step_deferred(connection_id, now) {
            replies.append(&mut deferred);
        }
        if !write_connection_frames(instance, connection_id, &slot, replies, now) {
            return;
        }
    }
}

impl ExportInstance {
    fn close_connection(&self, connection_id: u32, now_ms: u64) -> core::result::Result<(), &'static str> {
        let slot = {
            let node = LockNode::new();
            let mut active = self.active.lock(&node);
            active.map.remove(&connection_id).ok_or(DENIED)?
        };
        self.close_active_slot(&slot, now_ms, false);
        Ok(())
    }
}

#[cfg(test)]
static TEST_READ_HOOK: Lock<Option<fn(&str)>> = Lock::new("mesh-cert-test-read", None);

#[cfg(test)]
mod tests {
    use super::*;

    const EXPORT_PREFIX: &str = "export 564 profile /mnt/factotum/rpc alice 1001 7 \
        /var/lib/mesh/pub /var/lib/mesh/receipt /var/lib/mesh/witness";

    fn parse_extra(extra: &str) -> Result<ExportConfig> {
        parse_export_control(&alloc::format!("{EXPORT_PREFIX} {extra}"))
    }

    #[test]
    fn export_control_requires_explicit_root_and_defaults_options() {
        let config = parse_extra("root=/").expect("root=/");
        assert_eq!(config.port, 564);
        assert_eq!(config.profile, "profile");
        assert_eq!(config.rpc_path, "/mnt/factotum/rpc");
        assert_eq!(config.user, "alice");
        assert_eq!(config.uid, Uid::new(1001).unwrap());
        assert_eq!(config.epoch_floor, 7);
        assert_eq!(config.publication_dir, "/var/lib/mesh/pub");
        assert_eq!(config.receipt, "/var/lib/mesh/receipt");
        assert_eq!(config.witness_pubkey_file, "/var/lib/mesh/witness");
        assert_eq!(config.root, "/");
        assert_eq!(config.mode, ExportMode::ReadOnly);
        assert_eq!(config.telemetry, TelemetryMode::None);
        assert!(!config.mode.is_writable());
        assert!(!config.telemetry.is_enabled());
        assert!(config.root_components().is_empty());
    }

    #[test]
    fn export_control_parses_nested_root_and_ordered_explicit_options() {
        let config = parse_extra("root=/srv/export/tree mode=rw telemetry=mesh").expect("explicit");
        assert_eq!(config.root, "/srv/export/tree");
        assert_eq!(config.mode, ExportMode::ReadWrite);
        assert!(config.mode.is_writable());
        assert_eq!(config.telemetry, TelemetryMode::Mesh);
        assert!(config.telemetry.is_enabled());
        assert_eq!(config.root_components(), alloc::vec!["srv", "export", "tree"]);

        let ro = parse_extra("root=/srv/export mode=ro").expect("explicit ro");
        assert_eq!(ro.mode, ExportMode::ReadOnly);
        assert_eq!(ro.telemetry, TelemetryMode::None);

        let telemetry = parse_extra("root=/srv/export telemetry=mesh").expect("telemetry only");
        assert_eq!(telemetry.mode, ExportMode::ReadOnly);
        assert_eq!(telemetry.telemetry, TelemetryMode::Mesh);
    }

    #[test]
    fn export_control_full_width_uid_and_u16_bounds_parse() {
        let line = "export 65535 profile /rpc alice 18446744073709551615 65535 \
            /pub /receipt /witness root=/";
        let config = parse_export_control(line).expect("max bounds");
        assert_eq!(config.port, u16::MAX);
        assert_eq!(config.uid, Uid::new(u64::MAX).unwrap());
        assert_eq!(config.epoch_floor, u16::MAX);
    }

    #[test]
    fn export_root_validation_accepts_only_clean_absolute_paths() {
        for root in ["/", "/a", "/srv/export", "/srv/export/data", "/a.b/c-d/e_f"] {
            validate_export_root(root).expect(root);
            let config = parse_extra(&alloc::format!("root={root}")).expect(root);
            assert_eq!(config.root, root);
        }
        for bad in [
            "", "relative", "./a", "../a", "//", "//a", "/a/", "/a//b", "/.", "/..", "/./a",
            "/../a", "/a/.", "/a/..", "/a/./b", "/a/../b", "root=/a", "/a\0b",
        ] {
            assert!(validate_export_root(bad).is_err(), "accepted root {bad:?}");
            assert!(
                parse_extra(&alloc::format!("root={bad}")).is_err(),
                "accepted control root {bad:?}"
            );
        }
        assert!(parse_extra("root=").is_err());
    }

    #[test]
    fn export_control_parses_quota_config_last_and_rejects_malformed_quota() {
        let config = parse_extra("root=/srv/export mode=rw telemetry=mesh quota=/mesh/quota.cfg")
            .expect("quota config");
        assert_eq!(config.quota.as_deref(), Some("/mesh/quota.cfg"));
        let quota_only = parse_extra("root=/srv/export quota=/mesh/quota.cfg").expect("quota only");
        assert_eq!(quota_only.quota.as_deref(), Some("/mesh/quota.cfg"));
        for bad in [
            "root=/a quota=",
            "root=/a quota=relative",
            "root=/a quota=/a quota=/b",
            "root=/a quota=/a mode=ro",
            "root=/a quota=/a telemetry=mesh",
        ] {
            assert!(parse_extra(bad).is_err(), "accepted quota {bad:?}");
        }
    }

    #[test]
    fn export_control_rejects_missing_duplicate_misplaced_unknown_and_extra_operands() {
        assert!(parse_export_control(EXPORT_PREFIX).is_err());
        assert!(parse_extra("mode=ro").is_err());
        assert!(parse_extra("telemetry=none").is_err());
        assert!(parse_extra("root=/a root=/b").is_err());
        assert!(parse_extra("root=/a root=/b mode=ro").is_err());

        let misplaced = "export 564 profile /mnt/factotum/rpc alice 1001 7 \
            /pub /receipt /witness mode=ro root=/a";
        assert!(parse_export_control(misplaced).is_err());
        let telemetry_before_mode = "export 564 profile /mnt/factotum/rpc alice 1001 7 \
            /pub /receipt /witness telemetry=mesh mode=rw root=/a";
        assert!(parse_export_control(telemetry_before_mode).is_err());

        for extra in [
            "root=/a mode=ro mode=ro",
            "root=/a mode=ro mode=rw",
            "root=/a telemetry=none telemetry=mesh",
            "root=/a telemetry=mesh telemetry=mesh",
            "root=/a telemetry=mesh mode=rw",
            "root=/a telemetry=none mode=ro",
            "root=/a mode=rx",
            "root=/a telemetry=all",
            "root=/a mode=",
            "root=/a telemetry=",
            "root=/a mode=ro extra",
            "root=/a telemetry=none extra",
            "root=/a mode=ro telemetry=mesh extra",
            "root=/a unknown=1",
            "root=/a -v2",
            "root=/a mode=rw telemetry=mesh mode=ro",
        ] {
            assert!(parse_extra(extra).is_err(), "accepted extra {extra:?}");
        }
    }

    #[test]
    fn export_control_rejects_legacy_versioned_verbs_and_invalid_fields() {
        for verb in ["export-v2", "mount-v2", "mount"] {
            let line = alloc::format!(
                "{verb} 564 profile /mnt/factotum/rpc alice 1001 7 /pub /receipt /witness root=/a"
            );
            assert!(parse_export_control(&line).is_err(), "accepted verb {verb}");
        }
        assert_eq!(control("export-v2", core::iter::empty()).err(), Some(DENIED));
        assert_eq!(control("mount-v2", core::iter::empty()).err(), Some(DENIED));

        for bad in [
            "export 0 profile /mnt/factotum/rpc alice 1001 7 /pub /receipt /witness root=/a",
            "export 564 / /mnt/factotum/rpc alice 1001 7 /pub /receipt /witness root=/a",
            "export 564 bad!profile /mnt/factotum/rpc alice 1001 7 /pub /receipt /witness root=/a",
            "export 564 profile mnt/factotum/rpc alice 1001 7 /pub /receipt /witness root=/a",
            "export 564 profile /mnt/factotum/rpc none 1001 7 /pub /receipt /witness root=/a",
            "export 564 profile /mnt/factotum/rpc root 1001 7 /pub /receipt /witness root=/a",
            "export 564 profile /mnt/factotum/rpc al/ice 1001 7 /pub /receipt /witness root=/a",
            "export 564 profile /mnt/factotum/rpc .. 1001 7 /pub /receipt /witness root=/a",
            "export 564 profile /mnt/factotum/rpc alice 0 7 /pub /receipt /witness root=/a",
            "export 564 profile /mnt/factotum/rpc alice 18446744073709551616 7 /pub /receipt /witness root=/a",
            "export 564 profile /mnt/factotum/rpc alice 01001 7 /pub /receipt /witness root=/a",
            "export 564 profile /mnt/factotum/rpc alice -1 7 /pub /receipt /witness root=/a",
            "export 564 profile /mnt/factotum/rpc alice 1001 0 /pub /receipt /witness root=/a",
            "export 564 profile /mnt/factotum/rpc alice 1001 65536 /pub /receipt /witness root=/a",
            "export 564 profile /mnt/factotum/rpc alice 1001 7 pub /receipt /witness root=/a",
            "export 564 profile /mnt/factotum/rpc alice 1001 7 /pub receipt /witness root=/a",
            "export 564 profile /mnt/factotum/rpc alice 1001 7 /pub /receipt witness root=/a",
            "export 564 profile /mnt/factotum/rpc alice 1001 7 /pub /receipt",
            "export 564 profile /mnt/factotum/rpc alice 1001 7 /pub /receipt /witness",
        ] {
            assert!(parse_export_control(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn export_control_rejects_malformed_input_before_hooks_or_listener() {
        let no_root = alloc::vec![
            "564", "profile", "/mnt/factotum/rpc", "alice", "1001", "7", "/pub", "/receipt",
            "/witness"
        ];
        assert_eq!(control("export", no_root.into_iter()).err(), Some(DENIED));
        let bad_root = alloc::vec![
            "564", "profile", "/mnt/factotum/rpc", "alice", "1001", "7", "/pub", "/receipt",
            "/witness", "root=/../escape"
        ];
        assert_eq!(control("export", bad_root.into_iter()).err(), Some(DENIED));
    }

    #[test]
    fn namespace_index_is_bounded_and_rename_installs_all_affected_entries() {
        let mut index = NamespaceIndex::new();
        let make = |id: u32, fid: u32, path: &[u8], object: ExportObjectId| NamespaceEntry {
            connection_id: id,
            fid,
            path: path.to_vec(),
            scope_id: 0,
            object,
            lease_mode: 0,
            lease_generation: 0,
            opened: true,
            mode: 0,
            format: OpenFormat::Ascii,
            effective_perms: PermMask::EMPTY,
        };
        let obj = ExportObjectId::new(1, 2, 3);
        index.insert(make(1, 1, b"/dir", obj)).unwrap();
        index.insert(make(2, 7, b"/dir/child", obj)).unwrap();
        index.insert(make(3, 9, b"/other", ExportObjectId::new(1, 2, 4))).unwrap();
        let plan = index
            .precompute_rename(b"/dir", b"/moved", |path| if path.starts_with(b"/moved") { 4 } else { 1 })
            .expect("rename plan");
        assert_eq!(plan.updates.len(), 2);
        assert_eq!(index.get(1, 1).unwrap().path, b"/dir", "precompute has no side effect");
        index.install_rename(&plan).unwrap();
        assert_eq!(index.get(1, 1).unwrap().path, b"/moved");
        assert_eq!(index.get(1, 1).unwrap().scope_id, 4);
        assert_eq!(index.get(2, 7).unwrap().path, b"/moved/child");
        assert_eq!(index.get(3, 9).unwrap().path, b"/other", "unrelated fid untouched");
        // Rekey moves a detached session's indexed FIDs to the adopted connection.
        assert_eq!(index.rekey_connection(2, 20), 1);
        assert!(index.get(2, 7).is_none());
        assert_eq!(index.get(20, 7).unwrap().path, b"/moved/child");
        // A stale plan fails atomically.
        assert!(index.install_rename(&plan).is_err());
        // Collision with another object is rejected.
        let mut collision = NamespaceIndex::new();
        collision.insert(make(1, 1, b"/a", obj)).unwrap();
        collision.insert(make(2, 2, b"/b", ExportObjectId::new(1, 2, 5))).unwrap();
        assert!(collision.precompute_rename(b"/a", b"/b", |_| 0).is_err());
        // Capacity bound.
        let mut full = NamespaceIndex::new();
        for fid in 0..MAX_NAMESPACE_ENTRIES as u32 {
            full.insert(make(1, fid, b"/f", obj)).unwrap();
        }
        assert!(full.insert(make(1, u32::MAX, b"/x", obj)).is_err());
        assert_eq!(full.len(), MAX_NAMESPACE_ENTRIES);
    }

    #[test]
    fn rename_gate_blocks_ordinary_ops_until_exclusive_installs() {
        let gate = RenameGate::new();
        let shared = gate.acquire_shared(0).expect("shared");
        assert!(gate.try_exclusive().is_none());
        assert!(gate.acquire_exclusive(0).is_err());
        drop(shared);
        let exclusive = gate.try_exclusive().expect("exclusive after readers");
        assert!(gate.try_shared().is_none());
        assert!(gate.acquire_shared(0).is_err());
        drop(exclusive);
        let shared = gate.try_shared().expect("shared after writer");
        drop(shared);
    }

    #[test]
    fn admission_gate_stops_new_ops_and_drains_admitted_ops() {
        let gate = AdmissionGate::new();
        let guard = gate.try_admit().expect("admitted");
        assert_eq!(gate.admitted(), 1);
        assert!(gate.begin_reloading());
        assert!(!gate.begin_reloading());
        assert!(gate.is_reloading());
        assert!(gate.try_admit().is_none());
        assert!(!gate.drain_within(0));
        drop(guard);
        assert!(gate.drain_within(0));
        gate.end_reloading();
        assert!(gate.try_admit().is_some());
    }

    #[test]
    fn resume_selector_is_nonzero_distinct_and_tlv_roundtrip() {
        let cap = [0x5au8; 32];
        let selector = ResumeSelector::generate(&cap, |_| false).expect("selector");
        assert_ne!(selector.as_bytes(), &cap);
        assert_ne!(selector.as_bytes(), &[0u8; 32]);
        let record = encode_resume_selector_record(&selector);
        assert_eq!(record.len(), 40);
        let decoded = decode_resume_selector_tlv(EXT_RESUME_SELECTOR, &record)
            .expect("decode")
            .expect("present");
        assert_eq!(decoded, selector);
        assert!(decode_resume_selector_tlv(0, &record).is_err());
        let mut bad = record.clone();
        bad[2] = 31;
        assert!(decode_resume_selector_tlv(EXT_RESUME_SELECTOR, &bad).is_err());
        let mut padding = record.clone();
        padding[39] = 1;
        assert!(decode_resume_selector_tlv(EXT_RESUME_SELECTOR, &padding).is_err());
        let used = *selector.as_bytes();
        let next = ResumeSelector::generate(&cap, |candidate| *candidate == used)
            .expect("fresh selector");
        assert_ne!(next, selector);
        assert_ne!(next.as_bytes(), &cap);
    }

    fn test_binding(peer: u8) -> CertifiedExport {
        CertifiedExport {
            origin: Principal::Anonymous,
            mapped: Principal::Anonymous,
            leaf: crypto::identity::CertificateRef {
                domain: crypto::identity::Domain([1; 16]),
                issuer_id: crypto::identity::IssuerId::new([2; 16]).unwrap(),
                serial: crypto::identity::Serial::new(1).unwrap(),
            },
            parent: None,
            effective_digest: [3; 32],
            peer: [peer; 16],
            user: b"alice".to_vec(),
            epoch: 1,
            sequence: 1,
        }
    }

    #[test]
    fn detached_registry_enforces_ttl_bound_and_single_use_identity_checks() {
        let mut registry = DetachedRegistry::with_limits(2, DETACHED_TTL_MS);
        let selector = ResumeSelector::from_bytes([0x11; 32]);
        registry.mark_active(selector).unwrap();
        assert!(registry
            .take_for_adoption(selector.as_bytes(), 1, &test_binding(1), 0)
            .is_err());
        registry.clear_active(&selector);
        let cap = [0x22u8; 32];
        let binding = test_binding(1);
        registry
            .detach(selector, 1, 7, binding.clone(), cap, 100, ())
            .unwrap();
        assert_eq!(registry.get(&selector).unwrap().expires_at_ms, 100 + DETACHED_TTL_MS);
        // Wrong identity/leaf/parent/peer/export do not consume the selector.
        let mut wrong = binding.clone();
        wrong.peer = [9; 16];
        assert_eq!(
            registry.take_for_adoption(selector.as_bytes(), 1, &wrong, 100).err(),
            Some(SelectorRejection::WrongPeer)
        );
        assert_eq!(
            registry.take_for_adoption(selector.as_bytes(), 2, &binding, 100).err(),
            Some(SelectorRejection::WrongExport)
        );
        assert_eq!(
            registry.take_for_adoption(selector.as_bytes(), 1, &binding, 100).map(|_| ()).ok(),
            Some(())
        );
        // Single-use.
        assert_eq!(
            registry.take_for_adoption(selector.as_bytes(), 1, &binding, 100).err(),
            Some(SelectorRejection::Unknown)
        );
        // Expiry cleanup.
        let s2 = ResumeSelector::from_bytes([0x33; 32]);
        registry.detach(s2, 1, 7, binding.clone(), cap, 0, ()).unwrap();
        assert!(registry.take_for_adoption(s2.as_bytes(), 1, &binding, DETACHED_TTL_MS).is_err());
        let expired = registry.expire(DETACHED_TTL_MS);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].selector, s2);
        // Bound: two entries fill a max-2 registry.
        let mut bound = DetachedRegistry::with_limits(2, DETACHED_TTL_MS);
        let s3 = ResumeSelector::from_bytes([0x44; 32]);
        let s4 = ResumeSelector::from_bytes([0x55; 32]);
        let s5 = ResumeSelector::from_bytes([0x66; 32]);
        bound.detach(s3, 1, 1, binding.clone(), cap, 0, ()).unwrap();
        bound.detach(s4, 1, 2, binding.clone(), cap, 0, ()).unwrap();
        assert_eq!(
            bound.detach(s5, 1, 3, binding, cap, 0, ()).err(),
            Some(SelectorRejection::Full)
        );
    }

    fn test_decoded_policy() -> DecodedPolicy {
        use r9_rbac::{
            DecodedRbacHeader, DirectoryLabels, ProviderRecord, QuotaPolicy, ScopeMode, ScopeRecord,
            ScopeRuleEntry,
        };
        let domain_hash = [7u8; 16];
        let allow = PermMask::ALL_V1;
        let scopes = vec![
            ScopeRecord {
                scope_id: 0,
                parent_scope_id: 0,
                canon_path: "/".to_string(),
                path_hash64: r9_rbac::wire::scope_path_hash64(&domain_hash, "/"),
                scope_mode: ScopeMode::PosixGroupSet,
                stateless_epoch: 1,
                flags: 0,
            },
        ];
        let rules = vec![ScopeRuleEntry {
            scope_id: 0,
            role_id: 1,
            allow,
            guard_deny: PermMask::EMPTY,
        }];
        let quota = QuotaPolicy::default();
        DecodedPolicy {
            header: DecodedRbacHeader {
                issuer_kid: 1,
                flags: 0,
                policy_seq: 1,
                issued_epoch: 1,
                min_valid_epoch: 0,
                anon_perm_ceiling: PermMask::EMPTY,
                anon_flags: 0,
                anon_role_id: None,
                domain_hash,
                provider_count: 1,
                claim_count: 0,
                scope_count: scopes.len() as u32,
                rule_count: rules.len() as u32,
                principal_count: 1,
                projection_count: 0,
                quota_profile_count: quota.profiles.len() as u32,
                quota_binding_count: quota.bindings.len() as u32,
                arena_byte_len: 0,
                issuer_id: crypto::identity::IssuerId::new([9; 16]).unwrap(),
                body_blake3: [0; 32],
                ed25519_sig: [0; 64],
            },
            providers: vec![ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: domain_hash,
                group_ceiling: IdSet64::new(),
                allowed_perm_ceiling: allow,
                default_roles: vec![1],
                max_crl_staleness_sec: 0,
            }],
            claims: Vec::new(),
            scopes,
            scope_role_rules: rules,
            principals: Vec::new(),
            projections: Vec::new(),
            quota,
            directory: DirectoryLabels {
                sequence: 1,
                digest: [0; 32],
                user_labels: Vec::new(),
                group_labels: Vec::new(),
                block_len: 56,
            },
        }
    }

    fn test_publication(now: u64) -> Arc<PublicationState> {
        let pin = RootPin {
            domain: crypto::identity::Domain([1; 16]),
            key: crypto::identity::AuthorityKey {
                issuer_id: crypto::identity::IssuerId::new([2; 16]).unwrap(),
                kid: crypto::identity::KeyId::new(1).unwrap(),
                ed25519_pub: [3; 32],
            },
        };
        let ack = Checkpoint {
            pins: r9_identity_store::PinHistory { count: 1, digest: [5; 32] },
            pair: None,
            crl: r9_identity_store::CrlFloor {
                signer: pin,
                fields: crypto::identity::CrlFields {
                    seq: 5,
                    min_valid_epoch: 1,
                    current_epoch: 10,
                },
                digest: [4; 32],
                published_unix: now,
            },
        };
        let snapshot = PublicationSnapshot {
            ack,
            pin,
            receipt: vec![0u8; RECEIPT_LEN],
            witness_key: [0u8; 32],
            users: Vec::new(),
            signature: Vec::new(),
            policy_bytes: Vec::new(),
            crl_bytes: Vec::new(),
        };
        Arc::new(PublicationState {
            paths: PublicationPaths {
                dir: "/pub".to_string(),
                receipt: "/receipt".to_string(),
            },
            epoch_floor: 1,
            inner: Lock::new(
                "mesh-certified-test-publication",
                PublicationInner {
                    current: Some(Arc::new(snapshot)),
                    generation: 1,
                    fatal: None,
                },
            ),
            policy: Arc::new(Lock::new("mesh-certified-test-policy", test_decoded_policy())),
            last_now: AtomicU64::new(now),
            namespace: None,
        })
    }

    #[test]
    fn export_instance_caps_active_connections_and_shutdown_clears_all() {
        let config = parse_extra("root=/").expect("config");
        let blueprint = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/".to_vec(),
            mounts: Vec::new(),
        };
        let publication = test_publication(1000);
        let instance = ExportInstance::from_components(
            config,
            blueprint,
            publication,
            Arc::new(PrincipalMeterTable::new()),
            None,
        )
        .expect("instance");
        let mut ids = Vec::new();
        for _ in 0..MAX_ACTIVE_CONNECTIONS {
            ids.push(instance.begin_accept().expect("accept slot"));
        }
        assert_eq!(instance.active_count(), MAX_ACTIVE_CONNECTIONS);
        assert!(instance.begin_accept().is_err(), "33rd accept backpressured");
        instance.abort_accept(*ids.last().unwrap());
        let replacement = instance.begin_accept().expect("aborted slot reusable");
        ids.pop();
        ids.push(replacement);
        assert_eq!(instance.accepted_count(), 32 + 1);
        instance.shutdown("mesh: test failure", 0);
        assert_eq!(instance.active_count(), 0);
        assert_eq!(instance.fatal_reason(), Some("mesh: test failure"));
        assert_eq!(instance.shutdown_generation(), 1);
    }

    #[test]
    fn invalid_successor_artifacts_mark_publication_fatal() {
        let publication = test_publication(1000);
        let err = publication
            .stage_successor_artifacts(
                &[0u8; RECEIPT_LEN],
                &[],
                &[],
                &[],
                &[],
                1001,
            )
            .err();
        assert!(err.is_some());
        assert!(publication.fatal_reason().is_some());
    }

    struct FakeRevokeBroker {
        control: Arc<dyn crate::lease::LeaseControl>,
        revokes: Arc<core::sync::atomic::AtomicUsize>,
    }

    impl crate::lease::LeaseBroker for FakeRevokeBroker {
        fn acquire_read(
            &self,
            _qid: u64,
            _client_id: u32,
            _now_ms: u64,
        ) -> core::result::Result<u64, crate::lease::LeaseError> {
            Ok(1)
        }

        fn request_write(
            &self,
            _qid: u64,
            _writer: u32,
            _now_ms: u64,
        ) -> core::result::Result<
            Option<crate::lease::LeaseWait>,
            crate::lease::LeaseError,
        > {
            Ok(None)
        }

        fn request_downgrade_object(
            &self,
            object: crate::lease::LeaseObjectId,
            client_id: u32,
            now_ms: u64,
        ) -> core::result::Result<
            Option<crate::lease::LeaseWait>,
            crate::lease::LeaseError,
        > {
            let msg = Msg::TleaseRevoke {
                qid_path: object.qid_path,
                lease_gen: 1,
                target_mode: crate::lease::LEASE_MODE_READ,
                num_blocks: 1,
                block_ranges: alloc::vec![0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff],
            };
            let _ = self.control.send_revoke(0x8000, &msg);
            self.revokes.fetch_add(1, core::sync::atomic::Ordering::AcqRel);
            Ok(Some(crate::lease::LeaseWait {
                qid_path: object.qid_path,
                writer: client_id,
                lease_gen: 1,
                deadline_ms: now_ms.saturating_add(LEASE_DOWNGRADE_TIMEOUT_MS),
            }))
        }

        fn wait(
            &self,
            wait: &crate::lease::LeaseWait,
            _now: &dyn Fn() -> u64,
        ) -> core::result::Result<u64, crate::lease::LeaseError> {
            Ok(wait.lease_gen)
        }

        fn on_revoke_ack(
            &self,
            _qid: u64,
            _client_id: u32,
        ) -> core::result::Result<bool, crate::lease::LeaseError> {
            Ok(true)
        }

        fn release(
            &self,
            _qid: u64,
            _client_id: u32,
        ) -> core::result::Result<(), crate::lease::LeaseError> {
            Ok(())
        }

        fn is_client_fenced(&self, _client_id: u32) -> bool {
            false
        }

        fn register(&self, _client_id: u32, _control: Arc<dyn crate::lease::LeaseControl>) {}

        fn deregister(&self, _client_id: u32) {}
    }

    struct FakeIo;

    impl MntIo for FakeIo {
        fn write_msg(&mut self, buf: &[u8]) -> core::result::Result<u64, &'static str> {
            Ok(buf.len() as u64)
        }

        fn read_some(&mut self, _buf: &mut [u8]) -> core::result::Result<u64, &'static str> {
            Ok(0)
        }
    }

    /// A wire with a clock.  A timed read moves the thread's tick counter to
    /// the moment its next bytes arrive if that is within the read's wait, and
    /// hands out all of them; otherwise the clock moves on by the wait and the
    /// read times out.  An empty schedule is a peer that has gone quiet, or
    /// one that closed when `eof` is set.
    struct Wire {
        /// `(time in ms, bytes)`, ascending in time.
        schedule: std::collections::VecDeque<(u64, std::vec::Vec<u8>)>,
        eof: bool,
    }

    impl Wire {
        fn new(schedule: &[(u64, &[u8])]) -> Wire {
            Wire {
                schedule: schedule.iter().map(|(at, bytes)| (*at, bytes.to_vec())).collect(),
                eof: false,
            }
        }
    }

    impl MntIo for Wire {
        fn write_msg(&mut self, _buf: &[u8]) -> core::result::Result<u64, &'static str> {
            Ok(0)
        }

        fn read_some(&mut self, _buf: &mut [u8]) -> core::result::Result<u64, &'static str> {
            panic!("read_frame_timeout reads under a deadline")
        }

        fn read_deadline(
            &mut self,
            buf: &mut [u8],
            timeout_ms: u64,
        ) -> core::result::Result<u64, &'static str> {
            let now = crate::clock::now_ms();
            if let Some((at, bytes)) = self.schedule.front_mut()
                && *at <= now + timeout_ms
            {
                if *at > now {
                    crate::smp::test_hooks::set_ticks(*at);
                }
                let take = bytes.len().min(buf.len());
                buf[..take].copy_from_slice(&bytes[..take]);
                if take == bytes.len() {
                    self.schedule.pop_front();
                } else {
                    bytes.drain(..take);
                }
                return Ok(take as u64);
            }
            if self.schedule.is_empty() && self.eof {
                return Ok(0);
            }
            crate::smp::test_hooks::advance_ticks(timeout_ms);
            Err("connection timed out")
        }
    }

    /// A sealed frame of `len` bytes: the length prefix, a type byte, a tag.
    fn sealed_frame(len: usize) -> std::vec::Vec<u8> {
        let mut frame = (len as u32).to_le_bytes().to_vec();
        frame.push(110);
        frame.extend_from_slice(&[0x01, 0x00]);
        frame.resize(len, 0x5a);
        frame
    }

    const FRAME_MSIZE: u32 = crate::devmnt::DEFAULT_MSIZE;

    /// The discovery gate's red (2026-12-30): the client's walk reached the
    /// exporter 34 ms after the reader's idle deadline.  The reader answers
    /// its timeout at a frame boundary, a millisecond past the deadline and
    /// with nothing consumed; the loop steps what is due and reads again, and
    /// the frame is read whole.  (The reader it replaced consumed the prefix
    /// inside the read that crossed the deadline, then reported `mesh: read
    /// timeout`; the loop read on from inside the frame, refused it, and
    /// closed the mounted connection.)
    #[test]
    fn a_frame_arriving_after_the_idle_deadline_is_read_whole() {
        crate::smp::test_hooks::set_ticks(5_000);
        let frame = sealed_frame(91);
        let mut wire = Wire::new(&[(5_000 + 1_034, &frame)]);
        assert_eq!(
            read_frame_idle(&mut wire, FRAME_MSIZE, 1000, 1000),
            Err("mesh: read timeout")
        );
        assert_eq!(
            crate::clock::now_ms(),
            5_000 + 1_001,
            "the deadline, to the millisecond past it"
        );
        assert_eq!(wire.schedule.len(), 1, "nothing of the frame was consumed");
        let got = read_frame_idle(&mut wire, FRAME_MSIZE, 1000, 1000).expect("the frame is read");
        assert_eq!(got, frame);
        assert!(wire.schedule.is_empty());
    }

    #[test]
    fn a_frame_in_two_parts_after_the_idle_deadline_is_read_whole() {
        crate::smp::test_hooks::set_ticks(5_000);
        let frame = sealed_frame(91);
        let mut wire = Wire::new(&[(5_000 + 1_034, &frame[..1]), (5_000 + 1_250, &frame[1..])]);
        assert_eq!(
            read_frame_idle(&mut wire, FRAME_MSIZE, 1000, 1000),
            Err("mesh: read timeout")
        );
        assert_eq!(wire.schedule.len(), 2, "the prefix is left whole for the next read");
        let got = read_frame_idle(&mut wire, FRAME_MSIZE, 1000, 1000).expect("the frame is read");
        assert_eq!(got, frame);
        assert_eq!(crate::clock::now_ms(), 5_000 + 1_250);
    }

    #[test]
    fn an_idle_reader_times_out_at_a_frame_boundary() {
        crate::smp::test_hooks::set_ticks(9_000);
        let mut wire = Wire::new(&[]);
        assert_eq!(
            read_frame_timeout(&mut wire, FRAME_MSIZE, 1000),
            Err("mesh: read timeout")
        );
        assert_eq!(
            crate::clock::now_ms(),
            9_000 + 1_001,
            "nine reads of 100 ms, one of the millisecond left, then the deadline"
        );
        // Nothing was consumed: the next frame reads whole from its first byte.
        let frame = sealed_frame(97);
        wire.schedule.push_back((9_000 + 1_001, frame.clone()));
        assert_eq!(read_frame_timeout(&mut wire, FRAME_MSIZE, 1000), Ok(frame));
    }

    /// A caller with a reply falling due shortens the idle wait, and the
    /// reader keeps to it: the timeout comes a millisecond past that wait,
    /// not at the end of a 100 ms read.
    #[test]
    fn a_short_idle_wait_ends_at_its_deadline() {
        crate::smp::test_hooks::set_ticks(3_000);
        let mut wire = Wire::new(&[]);
        assert_eq!(
            read_frame_idle(&mut wire, FRAME_MSIZE, 6, 1000),
            Err("mesh: read timeout")
        );
        assert_eq!(crate::clock::now_ms(), 3_000 + 7, "six milliseconds, and the one past them");
    }

    /// A frame that begins inside a short idle wait is finished in its own
    /// time: the wait for its rest is the caller's, not what is left of the
    /// idle wait.
    #[test]
    fn a_frame_begun_in_a_short_idle_wait_gets_the_whole_wait_again() {
        crate::smp::test_hooks::set_ticks(0);
        let frame = sealed_frame(400);
        let mut wire = Wire::new(&[(3, &frame[..200]), (500, &frame[200..])]);
        let got = read_frame_idle(&mut wire, FRAME_MSIZE, 6, 1000).expect("the frame is read");
        assert_eq!(got, frame);
        assert_eq!(crate::clock::now_ms(), 500);
    }

    #[test]
    fn a_frame_that_stops_halfway_is_refused_within_the_wait_again() {
        crate::smp::test_hooks::set_ticks(0);
        let frame = sealed_frame(400);
        let mut wire = Wire::new(&[(0, &frame[..200])]);
        assert_eq!(
            read_frame_timeout(&mut wire, FRAME_MSIZE, 1000),
            Err("mesh: read stalled")
        );
        assert_eq!(
            crate::clock::now_ms(),
            1_100,
            "the frame's wait again, to the end of the read that crosses it"
        );
    }

    #[test]
    fn a_peer_closing_inside_a_frame_is_refused() {
        let frame = sealed_frame(40);
        let mut wire = Wire::new(&[(0, &frame[..4])]);
        wire.eof = true;
        assert_eq!(read_frame_timeout(&mut wire, FRAME_MSIZE, 1000), Err(DENIED));
    }

    #[test]
    fn staged_recheck_releases_session_lock_before_lease_revoke() {
        use std::sync::mpsc;
        use std::time::Duration;
        let holder: Arc<Lock<Option<ExportSession>>> =
            Arc::new(Lock::new("mesh-cert-test-holder", None));
        let io_w: Arc<Lock<Box<dyn MntIo + Send>>> =
            Arc::new(Lock::new("mesh-cert-test-io-w", Box::new(FakeIo)));
        let revokes = Arc::new(core::sync::atomic::AtomicUsize::new(0));
        let control: Arc<dyn crate::lease::LeaseControl> =
            Arc::new(ConnectionLeaseControl {
                session: Arc::clone(&holder),
                io_w: Some(io_w),
            });
        let broker = Arc::new(FakeRevokeBroker {
            control,
            revokes: Arc::clone(&revokes),
        });
        let broker_for_thread: Arc<dyn crate::lease::LeaseBroker> = broker.clone();
        let holder_for_thread = Arc::clone(&holder);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            // Mirrors apply_staged_inner: extract then drop the holder lock
            // before calling recheck_successor / lease downgrade.
            assert!(take_holder(&holder_for_thread).is_none());
            let object = crate::lease::LeaseObjectId::new(1, 2, 3);
            let wait = broker_for_thread
                .request_downgrade_object(object, 7, 100)
                .expect("downgrade request");
            let generation = broker_for_thread
                .wait_object(object, wait.as_ref().expect("wait"), &|| 100)
                .expect("wait ack");
            tx.send((wait.is_some(), generation)).expect("send");
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).expect("no deadlock"),
            (true, 1)
        );
        assert_eq!(revokes.load(core::sync::atomic::Ordering::Acquire), 1);
        let node = LockNode::new();
        assert!(holder.try_lock(&node).is_some(), "holder lock was released");
    }

    struct RootLostTestVfs;

    impl ExportVfs for RootLostTestVfs {
        fn root_qid(&self) -> Qid {
            Qid { path: 1, vers: 0, typ: 0x80 }
        }

        fn walk(
            &mut self,
            _from: &Qid,
            _name: &[u8],
        ) -> core::result::Result<Qid, &'static str> {
            Err(crate::exportfs::ROOT_LOST_ENAME)
        }

        fn read(
            &mut self,
            _qid: &Qid,
            _offset: u64,
            _count: u32,
        ) -> core::result::Result<Vec<u8>, &'static str> {
            Err(crate::exportfs::ROOT_LOST_ENAME)
        }

        fn write(
            &mut self,
            _qid: &Qid,
            _offset: u64,
            _data: &[u8],
        ) -> core::result::Result<u32, &'static str> {
            Err(crate::exportfs::ROOT_LOST_ENAME)
        }
    }

    #[test]
    fn root_watch_vfs_classifies_root_lost_errors_as_fatal() {
        let config = parse_extra("root=/").expect("config");
        let blueprint = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/".to_vec(),
            mounts: Vec::new(),
        };
        let instance = ExportInstance::from_components(
            config,
            blueprint,
            test_publication(1000),
            Arc::new(PrincipalMeterTable::new()),
            None,
        )
        .expect("instance");
        let mut vfs = RootWatchVfs {
            inner: Box::new(RootLostTestVfs),
            instance: Arc::downgrade(&instance),
        };
        let qid = vfs.root_qid();
        assert_eq!(vfs.walk(&qid, b"x").err(), Some(crate::exportfs::ROOT_LOST_ENAME));
        assert_eq!(instance.fatal_reason(), Some("mesh: export root lost"));
        assert_eq!(instance.shutdown_generation(), 0);
        instance.shutdown("mesh: export root lost", 0);
        assert_eq!(instance.shutdown_generation(), 1);
    }

    #[test]
    fn rename_coordinator_holds_exclusive_gate_and_releases_on_abort_or_commit() {
        let config = parse_extra("root=/").expect("config");
        let blueprint = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/".to_vec(),
            mounts: Vec::new(),
        };
        let instance = ExportInstance::from_components(
            config,
            blueprint,
            test_publication(1000),
            Arc::new(PrincipalMeterTable::new()),
            None,
        )
        .expect("instance");
        let coordinator = InstanceRenameCoordinator { instance: Arc::downgrade(&instance) };
        let request = crate::exportfs::RenameRequest {
            client_id: 1,
            fid: 2,
            old_path: b"/hello",
            new_path: b"/moved",
            old_scope_id: 0,
            new_scope_id: 0,
            new_parent_scope_id: 0,
        };
        let shared = instance.rename_gate().acquire_shared(0).expect("shared");
        assert_eq!(coordinator.prepare_rename(&request).err(), Some("rename gate busy"));
        drop(shared);
        let tx = coordinator.prepare_rename(&request).expect("prepare");
        assert!(instance.rename_gate().is_writing());
        tx.abort();
        assert!(!instance.rename_gate().is_writing());
        let tx = coordinator.prepare_rename(&request).expect("prepare again");
        tx.commit().expect("empty plan commit");
        assert!(!instance.rename_gate().is_writing());
        assert!(instance.rename_gate().try_exclusive().is_some());
    }

    #[test]
    fn detached_registry_rejects_epoch_rollback_and_tracks_successor_generation() {
        let mut registry = DetachedRegistry::new();
        let selector = ResumeSelector::from_bytes([0x71; 32]);
        let binding = test_binding(1);
        registry
            .detach(selector, 1, 5, binding.clone(), [0x22; 32], 10, ())
            .unwrap();
        let mut older = binding.clone();
        older.epoch = 0;
        assert_eq!(
            registry.take_for_adoption(selector.as_bytes(), 1, &older, 10).err(),
            Some(SelectorRejection::WrongEpoch)
        );
        let mut rolled = binding.clone();
        rolled.epoch = 1;
        rolled.sequence = 0;
        // binding.sequence was 1; a lower sequence is a rollback.
        assert_eq!(
            registry.take_for_adoption(selector.as_bytes(), 1, &rolled, 10).err(),
            Some(SelectorRejection::WrongEpoch)
        );
        assert!(registry.update_generation(&selector, 9, 88));
        let mut newer = binding.clone();
        newer.epoch = 9;
        newer.sequence = 88;
        assert!(registry
            .take_for_adoption(selector.as_bytes(), 1, &newer, 10)
            .is_ok());
    }

    #[test]
    fn successor_checkpoint_rejects_rollback_and_pin_changes() {
        let pin = RootPin {
            domain: crypto::identity::Domain([1; 16]),
            key: crypto::identity::AuthorityKey {
                issuer_id: crypto::identity::IssuerId::new([2; 16]).unwrap(),
                kid: crypto::identity::KeyId::new(1).unwrap(),
                ed25519_pub: [3; 32],
            },
        };
        let crl_fields = crypto::identity::CrlFields {
            seq: 5,
            min_valid_epoch: 1,
            current_epoch: 10,
        };
        let crl_floor = r9_identity_store::CrlFloor {
            signer: pin,
            fields: crl_fields,
            digest: [4; 32],
            published_unix: 100,
        };
        let pins = r9_identity_store::PinHistory { count: 1, digest: [5; 32] };
        let prev = Checkpoint { pins, pair: None, crl: crl_floor };
        let mut next = prev;
        next.crl.fields.seq = 6;
        next.crl.fields.current_epoch = 11;
        assert!(next.check_successor(prev).is_ok());
        let mut rollback = prev;
        rollback.crl.fields.seq = 4;
        assert!(rollback.check_successor(prev).is_err());
        let mut pin_change = next;
        pin_change.pins.digest = [9; 32];
        assert!(pin_change.check_successor(next).is_err());
        let mut conflict = prev;
        conflict.crl.digest = [7; 32];
        assert!(conflict.check_successor(prev).is_err());
    }

    static READ_HOOK_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    static READ_ENTRY: std::sync::Mutex<bool> = std::sync::Mutex::new(false);
    static READ_GO: std::sync::Mutex<bool> = std::sync::Mutex::new(false);
    static READ_WAIT: std::sync::Condvar = std::sync::Condvar::new();
    static READ_GO_WAIT: std::sync::Condvar = std::sync::Condvar::new();
    static READ_ARMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    fn blocking_read_hook(_path: &str) {
        if !READ_ARMED.swap(false, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        *READ_ENTRY.lock().unwrap() = true;
        READ_WAIT.notify_all();
        let mut go = READ_GO.lock().unwrap();
        while !*go {
            go = READ_GO_WAIT.wait(go).unwrap();
        }
    }

    #[test]
    fn a_second_poller_parks_while_the_first_blocks_in_a_publication_read() {
        let _serial = READ_HOOK_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        *READ_ENTRY.lock().unwrap() = false;
        *READ_GO.lock().unwrap() = false;
        READ_ARMED.store(true, std::sync::atomic::Ordering::Release);
        {
            let node = LockNode::new();
            *TEST_READ_HOOK.lock(&node) = Some(blocking_read_hook);
        }
        let config = parse_extra("root=/").expect("config");
        let blueprint = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/".to_vec(),
            mounts: Vec::new(),
        };
        let publication = test_publication(1000);
        let instance = ExportInstance::from_components(
            config,
            blueprint,
            publication,
            Arc::new(PrincipalMeterTable::new()),
            None,
        )
        .expect("instance");
        let first = Arc::clone(&instance);
        let a = std::thread::spawn(move || first.step_successor(1000, 1000));
        {
            let mut entered = READ_ENTRY.lock().unwrap();
            while !*entered {
                entered = READ_WAIT.wait(entered).unwrap();
            }
        }
        let second = Arc::clone(&instance);
        let b = std::thread::spawn(move || second.step_successor(1000, 1000));
        // The second poller must park while the first holds the poll gate
        // across the blocking read; an MCS spin on the timebase cpu freezes
        // every timeout (06-15 b018).
        let mut parked = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while std::time::Instant::now() < deadline {
            if instance.poll_parks() > 0 {
                parked = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        {
            let mut go = READ_GO.lock().unwrap();
            *go = true;
            READ_GO_WAIT.notify_all();
        }
        let _ = a.join().expect("first poller");
        let _ = b.join().expect("second poller");
        {
            let node = LockNode::new();
            *TEST_READ_HOOK.lock(&node) = None;
        }
        assert!(parked, "the second poller spun on the poll lock instead of parking");
    }
}
