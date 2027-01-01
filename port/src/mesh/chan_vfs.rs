//! FID-aware kernel VFS for canonical exports and the optional read-only
//! telemetry projection.
//!
//! [`ChanVfs`] owns a freshly reconstructed mapped-user namespace (`slash`,
//! `dot`, and [`Pgrp`]) and per-export-FID kernel `Chan` state.  All backend
//! operations use the kernel device bodies directly (`namec::walk_one_union`,
//! `namec::open_chan_mount_aware`, `namec::pread`, `namec::pwrite`,
//! `namec::create_chan_union`, `namec::remove_chan`, `namec::wstat_chan`,
//! `namec::stat_chan`, `namec::sync_chan`).  The synthetic `/net/mesh`
//! projection is a separate read-only decorator ([`MeshNamespaceVfs`]) so a
//! writable backend never exposes synthetic control or stats files.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use crate::dat::{
    Chan, DEV_MNT, DEV_PIPE, DEV_ROOT, MAFTER, MBEFORE, MCACHE, MCREATE, MNT_MESH_SOFT, MORDER,
    MREPL, OMASK, ORCLOSE, ORDWR, OREAD, OTRUNC, OWRITE, QTDIR, QTFILE, Qid,
};
use crate::exportfs::{ExportObjectId, ExportVfs, RbacPolicyHandle};
use crate::fid::VolatilityClass;
use crate::mcslock::{Lock, LockNode};
use crate::namec::NamecMode;
use r9_rbac::PermMask;
use crate::pgrp::{MountRecordKind, Pgrp};
use crate::quota_enforcer::VerifiedIdentity;
use crate::ras::OpenFormat;
use crate::Result;

pub use super::certified::{
    ExportConfig, ExportMode, NamespaceBlueprint, NamespaceMount, TelemetryMode,
};
use super::{
    emit_mesh_stat, eval_stats_perms, stats_authorized_rows, stats_authorized_snapshot,
    stats_can, stats_conn_dir_path, stats_conn_file_path, stats_conn_visible,
    stats_render_page, stats_row_exists, stats_row_metadata, stats_scope, stats_snapshot_lookup,
    stats_snapshot_store, write_mesh_stat_record, MeshStatsCaller, StatsFileKind,
    STATS_ROW_GEN,
};

const DENIED: &str = "mesh: certified export refused";
/// Maximum bytes one export `Tread` may allocate from an untrusted count.
pub const MAX_CHAN_VFS_READ: usize = 64 * 1024;
/// Maximum accepted single path component length.
pub const MAX_COMPONENT_LEN: usize = crate::namec::PATHMAX;

const VNET_NET: u64 = 1 << 63;
const VNET_MESH: u64 = VNET_NET | 1;
const VNET_STATS: u64 = VNET_NET | 2;
const VNET_FEEDBACK: u64 = VNET_NET | 3;
const VNET_CONN_MASK: u64 = 0xffff_ffff;
const VNET_CONN_BASE: u64 = 1 << 62;
const VNET_CONN_STATS_BASE: u64 = 1 << 61;
const VNET_CONN_FEEDBACK_BASE: u64 = 1 << 60;

/// Backend object identity `(dev, devno, qid.path)`, excluding `qid.vers`.
pub type BackendObjectId = (usize, u32, u64);

/// Extract the stable backend object identity of a kernel channel.
pub fn backend_object_id(chan: &Chan) -> BackendObjectId {
    (chan.dev, chan.devno, chan.qid.path)
}

/// One canonical export-backend classification used by mount validation,
/// reconstruction, and every operation-time guard.  Production is a
/// default-deny allowlist: only known storage-like backends that can be
/// freshly reattached under mapped-user custody are exportable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExportBackendClass {
    /// Storage-like backend (read-only devroot paqfs or raw block storage).
    StorageLike,
    /// Runtime/control/unknown backend; rejected at every layer.
    Denied,
}

/// Canonical production allowlist.  `DEV_ROOT` is the immutable initrd
/// paqfs storage tree; `DEV_SD` is the raw block storage device `#S`
/// (freshly attached through its device table, with control writes gated by
/// iseve).  No console/environment/service/process/pipe/network/mount/
/// mesh-control/runtime device is listed.  The cfg(test) entry is a
/// test-only in-memory backend and is never compiled into production.
pub(crate) fn classify_export_backend(dev: usize) -> ExportBackendClass {
    match dev {
        crate::dat::DEV_ROOT | crate::dat::DEV_SD => ExportBackendClass::StorageLike,
        #[cfg(test)]
        test_export_device::DEV => ExportBackendClass::StorageLike,
        _ => ExportBackendClass::Denied,
    }
}

fn is_mesh_ctl_chan(chan: &Chan) -> bool {
    chan.dev == crate::dat::DEV_MESH
        && (chan.qid.path == super::MESH_CTL
            || chan.path == b"/dev/mnt/ctl"
            || chan.path == b"#m/ctl")
}

fn denied_device_error(dev: usize) -> &'static str {
    match dev {
        crate::dat::DEV_ENV => "mesh: environment device is not exportable",
        crate::dat::DEV_SRV => "mesh: service registry device is not exportable",
        crate::dat::DEV_CONS => "mesh: console device is not exportable",
        crate::dat::DEV_PROC => "mesh: process device is not exportable",
        crate::dat::DEV_PIPE => "mesh: pipe device is not exportable",
        crate::dat::DEV_IP => "mesh: network device is not exportable",
        crate::dat::DEV_MESH => "mesh: synthetic control device is not exported",
        _ => "mesh: device is not exportable",
    }
}

/// A plain local service mount with reopenable `#s`/`/srv` provenance.
pub(crate) fn canonical_service_mount(spec: &[u8]) -> bool {
    spec.strip_prefix(b"#s/")
        .or_else(|| spec.strip_prefix(b"/srv/"))
        .is_some_and(|name| is_valid_component(name))
}

/// Whether the blueprint keeps one of the caller's mount records as filed: every
/// plain bind, a `#S` device attach, and the mount of a posted plain local service.
/// An authenticated mount, or one whose pipe or socket the caller holds, has no
/// source the worker could attach again.
fn kept_mount(kind: MountRecordKind, spec: &[u8], aname: &[u8]) -> bool {
    match kind {
        MountRecordKind::LocalBind => true,
        MountRecordKind::DevAttach => spec.starts_with(b"#S"),
        MountRecordKind::Remote9p => aname.is_empty() && canonical_service_mount(spec),
    }
}

/// Whether `path` is `point` or lies below it.
fn at_or_below(path: &[u8], point: &[u8]) -> bool {
    path == point || (path.starts_with(point) && path.get(point.len()) == Some(&b'/'))
}

/// The blueprint's mounts over the caller's exact records, in table order: every
/// record [`kept_mount`] keeps, with a bind inside a kept service filed as the bind
/// it is.
///
/// A `bind` of a directory that lives inside a mounted service arrives filed as that
/// service: the bound channel has a mount session, so the table calls it `Remote9p`,
/// unlabelled, its spec the path it was bound by.  Through a service the blueprint
/// replays where the caller had it, that path names the same thing in the namespace
/// the worker rebuilds, so there it is a bind of its path and is resolved against the
/// rebuilt namespace like any other.  Through the caller's root service it does not:
/// the rebuilt namespace has that service at `/` wherever the caller had it, so such
/// a record is left as filed, and dropped as it always was.
pub(crate) fn admit_mounts(
    records: Vec<crate::pgrp::DetailedMountRecord>,
    slash: &[u8],
) -> Vec<NamespaceMount> {
    // The record `reconstruct_namespace` takes as the rebuilt slash.
    let relocated = if slash.is_empty() || slash == b"/" {
        records.first().filter(|record| {
            record.labeled
                && record.mount_point == b"/root"
                && record.flags & MORDER as u16 == MREPL as u16
                && kept_mount(record.kind, &record.spec, &record.aname)
        })
    } else {
        records.first()
    };
    let moved = |point: &[u8]| relocated.is_some_and(|root| at_or_below(point, &root.mount_point));
    // The services the worker attaches again where the caller had them.
    let stable: Vec<Vec<u8>> = records
        .iter()
        .filter(|record| {
            record.kind == MountRecordKind::Remote9p
                && kept_mount(record.kind, &record.spec, &record.aname)
                && !moved(&record.mount_point)
        })
        .map(|record| record.mount_point.clone())
        .collect();
    records
        .into_iter()
        .filter_map(|record| {
            let mut kind = record.kind;
            if !record.labeled
                && kind == MountRecordKind::Remote9p
                && record.aname.is_empty()
                && record.spec.first() == Some(&b'/')
                && stable.iter().any(|point| at_or_below(&record.spec, point))
            {
                kind = MountRecordKind::LocalBind;
            }
            kept_mount(kind, &record.spec, &record.aname).then_some(NamespaceMount {
                mount_id: record.mount_id,
                mount_point: record.mount_point,
                flags: record.flags,
                kind,
                spec: record.spec,
                aname: record.aname,
            })
        })
        .collect()
}

/// Reject every synthetic/control/runtime/unknown backend, including `#e`
/// and `#s`, even when reached through a local bind, mount chain, pending
/// open result, or pre-existing descriptor.
fn ensure_exportable_chan(chan: &Chan) -> Result<()> {
    if chan.dev == DEV_MNT && chan.export_reattached {
        return Ok(());
    }
    if is_mesh_ctl_chan(chan) {
        return Err("mesh: synthetic control device is not exported");
    }
    match chan.dev {
        crate::dat::DEV_ENV => Err(denied_device_error(chan.dev)),
        crate::dat::DEV_SRV => Err(denied_device_error(chan.dev)),
        _ => match classify_export_backend(chan.dev) {
            ExportBackendClass::StorageLike => Ok(()),
            ExportBackendClass::Denied => Err(denied_device_error(chan.dev)),
        },
    }
}

/// Mutations additionally require an explicitly exportable storage backend;
/// runtime/control devices never become mutable merely because the export is
/// `mode=rw`.
fn ensure_exportable_mutation(chan: &Chan) -> Result<()> {
    match chan.dev {
        crate::dat::DEV_ENV => return Err(denied_device_error(chan.dev)),
        crate::dat::DEV_SRV => return Err(denied_device_error(chan.dev)),
        crate::dat::DEV_CONS | crate::dat::DEV_MESH => {
            return Err("mesh: control device is read-only in export");
        }
        _ => {}
    }
    ensure_exportable_chan(chan)?;
    if chan.dev == DEV_MNT && chan.export_reattached {
        return Ok(());
    }
    match classify_export_backend(chan.dev) {
        ExportBackendClass::StorageLike => Ok(()),
        ExportBackendClass::Denied => Err(denied_device_error(chan.dev)),
    }
}

/// Check every member of a mount/union chain at `c` without invoking any
/// backend.  Callers close their snapshots after this returns.
fn ensure_exportable_chain(pgrp: &Lock<Pgrp>, c: &Chan) -> Result<()> {
    let chain = {
        let node = LockNode::new();
        let guard = pgrp.lock(&node);
        guard.chain_snapshot(c)
    };
    let Some(entries) = chain else { return Ok(()) };
    let mut result = Ok(());
    for entry in &entries {
        if let Err(err) = ensure_exportable_chan(&entry.to) {
            result = Err(err);
            break;
        }
    }
    for mut entry in entries {
        entry.to.ring = None;
        crate::namec::close_chan(&entry.to);
    }
    result
}

/// Validate a `DevAttach` blueprint spec against the same default-deny
/// allowlist.  Only `#S` (raw block storage) with an optional clean suffix
/// path is accepted in production; `#e`, `#s`, `#c`, `#p`, `#|`, `#I`, `#m`,
/// `#M`, unknown runes, and malformed device specs are rejected.
fn validate_dev_attach_spec(spec: &[u8]) -> Result<()> {
    if spec.len() < 2 || spec[0] != b'#' || spec.contains(&0) {
        return Err(DENIED);
    }
    if matches!(
        spec.get(1),
        Some(b'e' | b's' | b'c' | b'p' | b'|' | b'I' | b'm' | b'M')
    ) {
        return Err(DENIED);
    }
    if let Some(suffix) = spec.strip_prefix(b"#S") {
        if suffix.is_empty() {
            return Ok(());
        }
        if suffix[0] != b'/' {
            return Err(DENIED);
        }
        for part in suffix[1..].split(|b| *b == b'/') {
            if !is_valid_component(part) {
                return Err(DENIED);
            }
        }
        return Ok(());
    }
    #[cfg(test)]
    if spec == test_export_device::SPEC {
        return Ok(());
    }
    Err(DENIED)
}

pub fn is_valid_component(name: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= MAX_COMPONENT_LEN
        && !matches!(name, b"." | b"..")
        && !name.contains(&b'/')
        && !name.contains(&0)
}

fn parse_path_components(path: &[u8], allow_root_empty: bool) -> Result<Vec<Vec<u8>>> {
    if path.contains(&0) {
        return Err(DENIED);
    }
    if path == b"/" || path.is_empty() {
        if path.is_empty() && !allow_root_empty {
            return Err(DENIED);
        }
        return Ok(Vec::new());
    }
    if path[0] != b'/' {
        return Err(DENIED);
    }
    let mut out = Vec::new();
    for part in path[1..].split(|b| *b == b'/') {
        if !is_valid_component(part) {
            return Err(DENIED);
        }
        out.push(part.to_vec());
    }
    Ok(out)
}

fn path_bytes(components: &[Vec<u8>]) -> Vec<u8> {
    if components.is_empty() {
        return b"/".to_vec();
    }
    let mut out = Vec::new();
    for comp in components {
        out.push(b'/');
        out.extend_from_slice(comp);
    }
    out
}

/// Enter the configured mapped-user custody before any namespace attach.
/// The current-user hooks are the kernel's proc-user custody seam; failure
/// to enter or verify the requested user is fail-closed.
pub fn enter_mapped_user(user: &[u8]) -> Result<()> {
    if !is_valid_component(user) || matches!(user, b"none" | b"root") {
        return Err(DENIED);
    }
    crate::devcons::set_current_user(user.to_vec())?;
    if crate::devcons::current_user()? != user {
        return Err(DENIED);
    }
    Ok(())
}

fn canonical_root_mount(mount: &NamespaceMount) -> bool {
    mount.kind == MountRecordKind::Remote9p
        && mount.aname.is_empty()
        && canonical_service_mount(&mount.spec)
        && mount.flags & (MORDER as u16) == MREPL as u16
}

/// Validate the immutable blueprint before any attach or mount side effect.
pub fn validate_blueprint(blueprint: &NamespaceBlueprint) -> Result<()> {
    let slash = parse_path_components(&blueprint.slash, true)?;
    let dot = parse_path_components(&blueprint.dot, true)?;
    if !slash.is_empty() {
        let root_mount = blueprint.mounts.first().is_some_and(|mount| {
            mount.mount_point == blueprint.slash && canonical_root_mount(mount)
        });
        if !root_mount || dot.len() < slash.len() || dot[..slash.len()] != slash[..] {
            return Err(DENIED);
        }
    }
    let mut last_id = 0u64;
    for mount in &blueprint.mounts {
        if mount.mount_id == 0 || mount.mount_id <= last_id {
            return Err(DENIED);
        }
        last_id = mount.mount_id;
        validate_mount(mount)?;
    }
    Ok(())
}

fn validate_flags(flags: u16) -> Result<(u32, u32)> {
    let order = u32::from(flags & (MORDER as u16));
    if !matches!(order, MREPL | MBEFORE | MAFTER) {
        return Err(DENIED);
    }
    let known = (MORDER | MCREATE | MCACHE | MNT_MESH_SOFT) as u16;
    if flags & !known != 0 {
        return Err(DENIED);
    }
    let mflag = u32::from(flags) & !MORDER;
    Ok((order, mflag))
}

fn validate_mount(mount: &NamespaceMount) -> Result<(u32, u32)> {
    parse_path_components(&mount.mount_point, false)?;
    let (order, mflag) = validate_flags(mount.flags)?;
    match mount.kind {
        MountRecordKind::LocalBind => {
            parse_path_components(&mount.spec, false)?;
        }
        MountRecordKind::DevAttach => {
            validate_dev_attach_spec(&mount.spec)?;
        }
        MountRecordKind::Remote9p => {
            // Only a posted plain local service is replayable without copying
            // the caller's Mnt/FID. Authenticated and unproven mounts fail here.
            if !mount.aname.is_empty() || !canonical_service_mount(&mount.spec) {
                return Err("mesh: unproven devmnt mount");
            }
        }
    }
    Ok((order, mflag))
}

/// Freshly reconstructed mapped-user namespace.  Backend FIDs/Mnts are never
/// copied from the caller's Pgrp; every mount source is attached/bound anew.
pub struct ReconstructedNamespace {
    slash: Option<Chan>,
    dot: Option<Chan>,
    pgrp: Option<Arc<Lock<Pgrp>>>,
}

impl ReconstructedNamespace {
    pub fn slash(&self) -> &Chan {
        self.slash.as_ref().expect("reconstructed slash")
    }

    pub fn dot(&self) -> &Chan {
        self.dot.as_ref().expect("reconstructed dot")
    }

    pub fn pgrp(&self) -> &Lock<Pgrp> {
        self.pgrp.as_ref().expect("reconstructed pgrp").as_ref()
    }

    fn close(&mut self) {
        if let Some(mut slash) = self.slash.take() {
            let _ = &mut slash;
            crate::namec::close_chan(&slash);
        }
        if let Some(mut dot) = self.dot.take() {
            let _ = &mut dot;
            crate::namec::close_chan(&dot);
        }
        if let Some(pgrp) = self.pgrp.take() {
            let chans = {
                let node = LockNode::new();
                let mut guard = pgrp.lock(&node);
                guard.take_mount_chans()
            };
            for c in chans {
                crate::namec::close_chan(&c);
            }
        }
    }

    /// Resolve and validate the export root through the reconstructed
    /// mapped-user namespace using namespace-aware `namec(..., Open)`.
    pub fn resolve_root(&self, root: &str) -> Result<Chan> {
        super::certified::validate_export_root(root)?;
        let slash = self.slash();
        let dot = self.dot();
        let pgrp = self.pgrp();
        let path = root.as_bytes();
        let resolved = crate::namec::namec(path, slash, dot, pgrp, NamecMode::Open)
            .map_err(|_| DENIED)?;
        if resolved.qid.typ & QTDIR == 0 {
            crate::namec::close_chan(&resolved);
            return Err(DENIED);
        }
        if let Err(err) = ensure_exportable_chan(&resolved) {
            crate::namec::close_chan(&resolved);
            return Err(err);
        }
        Ok(resolved)
    }

    pub fn into_chan_vfs_with_root(
        self,
        root: Chan,
        root_components: Vec<Vec<u8>>,
        writable: bool,
    ) -> Result<ChanVfs> {
        self.into_chan_vfs_with_root_anchor(root, None, root_components, writable)
    }

    pub fn into_chan_vfs_with_root_anchor(
        mut self,
        root: Chan,
        root_anchor: Option<Chan>,
        root_components: Vec<Vec<u8>>,
        writable: bool,
    ) -> Result<ChanVfs> {
        if root.qid.typ & QTDIR == 0 {
            crate::namec::close_chan(&root);
            if let Some(anchor) = root_anchor {
                crate::namec::close_chan(&anchor);
            }
            return Err(DENIED);
        }
        if let Err(err) = ensure_exportable_chan(&root) {
            crate::namec::close_chan(&root);
            if let Some(anchor) = root_anchor {
                crate::namec::close_chan(&anchor);
            }
            return Err(err);
        }
        if let Some(anchor) = &root_anchor {
            if let Err(err) = ensure_exportable_chan(anchor) {
                crate::namec::close_chan(&root);
                crate::namec::close_chan(anchor);
                return Err(err);
            }
            if let Err(err) = ensure_exportable_chain(self.pgrp(), anchor) {
                crate::namec::close_chan(&root);
                crate::namec::close_chan(anchor);
                return Err(err);
            }
        }
        if let Err(err) = ensure_exportable_chain(self.pgrp(), &root) {
            crate::namec::close_chan(&root);
            if let Some(anchor) = root_anchor {
                crate::namec::close_chan(&anchor);
            }
            return Err(err);
        }
        let slash = self.slash.take().ok_or(DENIED)?;
        let dot = self.dot.take().ok_or(DENIED)?;
        let pgrp = self.pgrp.take().ok_or(DENIED)?;
        Ok(ChanVfs::from_parts_with_anchor(
            root,
            root_anchor,
            slash,
            dot,
            pgrp,
            root_components,
            writable,
        ))
    }

    pub fn into_chan_vfs(
        self,
        root: &str,
        root_components: Vec<Vec<u8>>,
        writable: bool,
    ) -> Result<ChanVfs> {
        let root_chan = self.resolve_root(root)?;
        self.into_chan_vfs_with_root(root_chan, root_components, writable)
    }
}

impl Drop for ReconstructedNamespace {
    fn drop(&mut self) {
        self.close();
    }
}

/// Reconstruct the blueprint under `user` custody: enter mapped-user before
/// any attach, create fresh slash/dot/Pgrp, and replay every mount in order.
pub fn reconstruct_namespace(
    user: &[u8],
    blueprint: &NamespaceBlueprint,
) -> Result<ReconstructedNamespace> {
    validate_blueprint(blueprint)?;
    enter_mapped_user(user)?;

    let slash = crate::devroot::root()
        .ok_or(DENIED)?
        .attach_root()
        .map_err(|_| DENIED)?;
    if slash.qid.typ & QTDIR == 0 {
        crate::namec::close_chan(&slash);
        return Err(DENIED);
    }
    let pgrp = Arc::new(Lock::new("mesh-chan-vfs-pgrp", Pgrp::new()));
    let dot_initial = match crate::namec::redirect_clone(&slash) {
        Ok(d) => d,
        Err(_) => {
            crate::namec::close_chan(&slash);
            return Err(DENIED);
        }
    };
    let mut ns = ReconstructedNamespace {
        slash: Some(slash),
        dot: Some(dot_initial),
        pgrp: Some(Arc::clone(&pgrp)),
    };

    let root_mount = if blueprint.slash.is_empty() || blueprint.slash == b"/" {
        blueprint
            .mounts
            .first()
            .filter(|mount| mount.mount_point == b"/root" && canonical_root_mount(mount))
    } else {
        blueprint.mounts.first()
    };
    if let Some(mount) = root_mount {
        let mut resolved = match replay_mount(&ns, mount, true) {
            Ok(Some(chan)) => chan,
            Ok(None) => {
                ns.close();
                return Err(DENIED);
            }
            Err(err) => {
                ns.close();
                return Err(err);
            }
        };
        resolved.path = blueprint.slash.clone();
        if resolved.qid.typ & QTDIR == 0 {
            crate::namec::close_chan(&resolved);
            ns.close();
            return Err(DENIED);
        }
        if let Err(err) = ensure_exportable_chan(&resolved)
            .and_then(|_| ensure_exportable_chain(ns.pgrp(), &resolved))
        {
            crate::namec::close_chan(&resolved);
            ns.close();
            return Err(err);
        }
        if let Some(old) = ns.slash.replace(resolved) {
            crate::namec::close_chan(&old);
        }
    }
    for mount in blueprint.mounts.iter().skip(usize::from(root_mount.is_some())) {
        if let Err(err) = replay_mount(&ns, mount, false) {
            ns.close();
            return Err(err);
        }
    }

    // Re-resolve dot after the mounts are installed; chdir-style resolution
    // never crosses the final mount point.
    let dot_components = parse_path_components(&blueprint_dot(blueprint), false)?;
    let slash_ref = ns.slash();
    let new_dot = if dot_components.is_empty() {
        crate::namec::redirect_clone(slash_ref).map_err(|_| DENIED)?
    } else {
        let dot_path = path_bytes(&dot_components);
        let resolved = crate::namec::namec(
            &dot_path,
            slash_ref,
            slash_ref,
            ns.pgrp(),
            NamecMode::ToDir,
        )
        .map_err(|_| DENIED)?;
        if resolved.qid.typ & QTDIR == 0 {
            crate::namec::close_chan(&resolved);
            ns.close();
            return Err(DENIED);
        }
        if let Err(err) = ensure_exportable_chan(&resolved) {
            crate::namec::close_chan(&resolved);
            ns.close();
            return Err(err);
        }
        if let Err(err) = ensure_exportable_chain(ns.pgrp(), &resolved) {
            crate::namec::close_chan(&resolved);
            ns.close();
            return Err(err);
        }
        resolved
    };
    if let Some(old) = ns.dot.take() {
        crate::namec::close_chan(&old);
    }
    ns.dot = Some(new_dot);
    Ok(ns)
}

fn blueprint_dot(blueprint: &NamespaceBlueprint) -> Vec<u8> {
    if blueprint.dot.is_empty() || blueprint.slash.is_empty() || blueprint.slash == b"/" {
        return if blueprint.dot.is_empty() { b"/".to_vec() } else { blueprint.dot.clone() };
    }
    let Ok(slash) = parse_path_components(&blueprint.slash, true) else {
        return b"/".to_vec();
    };
    let Ok(dot) = parse_path_components(&blueprint.dot, true) else {
        return b"/".to_vec();
    };
    if dot.len() < slash.len() {
        return b"/".to_vec();
    }
    path_bytes(&dot[slash.len()..])
}

fn replay_service_mount(ns: &ReconstructedNamespace, spec: &[u8]) -> Result<Chan> {
    if !canonical_service_mount(spec) {
        return Err("mesh: unproven devmnt mount");
    }
    let slash = ns.slash();
    let pg = ns.pgrp();
    let source =
        crate::namec::namec(spec, slash, slash, pg, NamecMode::BindSource).map_err(|_| DENIED)?;
    let mut session = match crate::namec::open_chan(&source, ORDWR) {
        Ok(chan) => chan,
        Err(_) => {
            crate::namec::close_chan(&source);
            return Err(DENIED);
        }
    };
    crate::namec::close_chan(&source);
    if session.dev != DEV_PIPE {
        crate::namec::close_chan(&session);
        return Err(DENIED);
    }
    if session.mnt_session().is_none() && crate::devmnt::fversion(&mut session, 0, &mut []).is_err()
    {
        crate::namec::close_chan(&session);
        return Err(DENIED);
    }
    let Some(mnt) = session.mnt_session() else {
        crate::namec::close_chan(&session);
        return Err(DENIED);
    };
    if mnt.sealed_transport().is_some() || mnt.session_user().is_some() {
        crate::namec::close_chan(&session);
        return Err(DENIED);
    }
    let mut root = match crate::devmnt::attach(&mnt, b"") {
        Ok(chan) => chan,
        Err(_) => {
            crate::namec::close_chan(&session);
            return Err(DENIED);
        }
    };
    crate::namec::close_chan(&session);
    root.export_reattached = true;
    Ok(root)
}

fn replay_mount(
    ns: &ReconstructedNamespace,
    mount: &NamespaceMount,
    want_head: bool,
) -> Result<Option<Chan>> {
    let (order, mflag) = validate_mount(mount)?;
    let slash = ns.slash();
    let pg = ns.pgrp();

    let mount_point = parse_path_components(&mount.mount_point, false)?;
    let target_path = path_bytes(&mount_point);
    let target = crate::namec::namec(&target_path, slash, slash, pg, NamecMode::MountTarget)
        .map_err(|_| DENIED)?;
    if let Err(err) = ensure_exportable_chan(&target) {
        crate::namec::close_chan(&target);
        return Err(err);
    }
    if let Err(err) = ensure_exportable_chain(pg, &target) {
        crate::namec::close_chan(&target);
        return Err(err);
    }
    let source = match mount.kind {
        MountRecordKind::LocalBind => {
            let comps = parse_path_components(&mount.spec, false)?;
            let path = path_bytes(&comps);
            match crate::namec::namec(&path, slash, slash, pg, NamecMode::BindSource) {
                Ok(c) => c,
                Err(_) => {
                    crate::namec::close_chan(&target);
                    return Err(DENIED);
                }
            }
        }
        MountRecordKind::DevAttach => {
            match crate::namec::namec(&mount.spec, slash, slash, pg, NamecMode::BindSource) {
                Ok(c) => c,
                Err(_) => {
                    crate::namec::close_chan(&target);
                    return Err(DENIED);
                }
            }
        }
        MountRecordKind::Remote9p => match replay_service_mount(ns, &mount.spec) {
            Ok(c) => c,
            Err(err) => {
                crate::namec::close_chan(&target);
                return Err(err);
            }
        },
    };
    if let Err(err) = ensure_exportable_chan(&source) {
        crate::namec::close_chan(&source);
        crate::namec::close_chan(&target);
        return Err(err);
    }

    let head = if want_head {
        match crate::namec::redirect_clone(&source) {
            Ok(head) => Some(head),
            Err(_) => {
                crate::namec::close_chan(&source);
                crate::namec::close_chan(&target);
                return Err(DENIED);
            }
        }
    } else {
        None
    };
    let flag = order | mflag;
    let result = {
        let node = LockNode::new();
        let mut guard = pg.lock(&node);
        guard.bind_reclaim(source, &target, flag)
    };
    crate::namec::close_chan(&target);
    match result {
        Ok((_, evicted)) => {
            for c in evicted {
                crate::namec::close_chan(&c);
            }
            Ok(head)
        }
        Err((err, failed)) => {
            if let Some(head) = head {
                crate::namec::close_chan(&head);
            }
            crate::namec::close_chan(&failed);
            Err(err)
        }
    }
}

/// Reconstruct a [`ChanVfs`] for `config` under mapped-user custody.
pub fn reconstruct_chan_vfs(
    config: &ExportConfig,
    blueprint: &NamespaceBlueprint,
) -> Result<ChanVfs> {
    super::certified::validate_export_root(&config.root)?;
    let root_components = parse_path_components(config.root.as_bytes(), false)?;
    let ns = reconstruct_namespace(config.user_bytes(), blueprint)?;
    let root_chan = match ns.resolve_root(&config.root) {
        Ok(chan) => chan,
        Err(err) => return Err(err),
    };
    if let Err(err) = ensure_exportable_chan(&root_chan) {
        crate::namec::close_chan(&root_chan);
        return Err(err);
    }
    // For a root that is itself a mount point, keep the underlying target
    // Chan as the namespace anchor so child walks/open/create consult the
    // union chain while the visible qid remains the mounted head.
    let root_anchor = match crate::namec::namec(
        config.root.as_bytes(),
        ns.slash(),
        ns.dot(),
        ns.pgrp(),
        NamecMode::MountTarget,
    ) {
        Ok(anchor) => {
            if anchor.qid.typ & QTDIR == 0 {
                crate::namec::close_chan(&anchor);
                None
            } else {
                let has_chain = {
                    let node = LockNode::new();
                    let guard = ns.pgrp().lock(&node);
                    guard.chain_at(&anchor).is_some()
                };
                if has_chain
                    && ensure_exportable_chan(&anchor).is_ok()
                    && ensure_exportable_chain(ns.pgrp(), &anchor).is_ok()
                {
                    Some(anchor)
                } else if has_chain {
                    crate::namec::close_chan(&anchor);
                    crate::namec::close_chan(&root_chan);
                    return Err(DENIED);
                } else {
                    crate::namec::close_chan(&anchor);
                    None
                }
            }
        }
        Err(_) => None,
    };
    // Validate access before the export announces anything.  The root Chan
    // stays unopened for per-FID opens; the probe only exercises the
    // mapped-user backend permission check.
    let probe_base = root_anchor.as_ref().unwrap_or(&root_chan);
    let probe_source = match crate::namec::redirect_clone(probe_base) {
        Ok(source) => source,
        Err(_) => {
            crate::namec::close_chan(&root_chan);
            if let Some(anchor) = root_anchor {
                crate::namec::close_chan(&anchor);
            }
            return Err(DENIED);
        }
    };
    let probe = match crate::namec::open_chan_mount_aware(&probe_source, OREAD, ns.pgrp()) {
        Ok(probe) => probe,
        Err(_) => {
            crate::namec::close_chan(&probe_source);
            crate::namec::close_chan(&root_chan);
            if let Some(anchor) = root_anchor {
                crate::namec::close_chan(&anchor);
            }
            return Err(DENIED);
        }
    };
    crate::namec::close_chan(&probe_source);
    if ensure_exportable_chan(&probe).is_err()
        || ensure_exportable_chain(ns.pgrp(), &probe).is_err()
    {
        crate::namec::close_chan(&probe);
        crate::namec::close_chan(&root_chan);
        if let Some(anchor) = root_anchor {
            crate::namec::close_chan(&anchor);
        }
        return Err(DENIED);
    }
    crate::namec::close_chan(&probe);
    let vfs = ns.into_chan_vfs_with_root_anchor(
        root_chan,
        root_anchor,
        root_components,
        config.mode.is_writable(),
    )?;
    Ok(vfs)
}

/// Seam variant with an explicit exporter policy/caller for telemetry=mesh.
pub fn reconstruct_mapped_export_vfs_with(
    config: &ExportConfig,
    blueprint: &NamespaceBlueprint,
    caller: Option<MeshStatsCaller>,
    policy: Option<RbacPolicyHandle>,
) -> Result<alloc::boxed::Box<dyn ExportVfs>> {
    let inner = reconstruct_chan_vfs(config, blueprint)?;
    match config.telemetry {
        TelemetryMode::None => Ok(alloc::boxed::Box::new(inner)),
        TelemetryMode::Mesh => {
            let caller = caller.unwrap_or_else(|| {
                MeshStatsCaller::verified(VerifiedIdentity::domain_member(
                    0,
                    config.uid,
                    config.uid,
                    0,
                ))
            });
            Ok(alloc::boxed::Box::new(MeshNamespaceVfs::new(
                inner, caller, policy,
            )))
        }
    }
}

/// B1 seam: reconstruct the mapped-user VFS and apply optional telemetry.
pub fn reconstruct_mapped_export_vfs(
    config: &ExportConfig,
    blueprint: &NamespaceBlueprint,
) -> Result<alloc::boxed::Box<dyn ExportVfs>> {
    reconstruct_mapped_export_vfs_with(config, blueprint, None, super::stats_policy_handle())
}

// ---------------------------------------------------------------------------
// FID-aware kernel VFS
// ---------------------------------------------------------------------------

struct FidState {
    /// Visible resolved backend channel (mount head for a mount point).
    chan: Chan,
    /// Underlying mount-point target when `chan` was redirected to a head;
    /// used for namespace-aware walk/open/create chain consultation.
    anchor: Option<Chan>,
    /// Logical export qid returned to the client for this FID.
    qid: Qid,
    opened: bool,
    mode: u32,
    format: OpenFormat,
    /// Export-relative path components from the export root.
    components: Vec<Vec<u8>>,
}

fn close_fid_parts(chan: Chan, anchor: Option<Chan>, clear_rclose: bool) {
    let mut chan = chan;
    if clear_rclose {
        chan.rclose = None;
    }
    crate::namec::close_chan(&chan);
    if let Some(mut anchor) = anchor {
        anchor.rclose = None;
        crate::namec::close_chan(&anchor);
    }
}

pub struct ChanVfs {
    slash: Option<Chan>,
    dot: Option<Chan>,
    pgrp: Arc<Lock<Pgrp>>,
    root_template: Chan,
    root_anchor: Option<Chan>,
    root_qid: Qid,
    root_object: BackendObjectId,
    export_root_components: Vec<Vec<u8>>,
    writable: bool,
    fids: BTreeMap<u32, FidState>,
    pending_create_parents: BTreeMap<u32, FidState>,
}

impl ChanVfs {
    pub fn from_parts(
        root: Chan,
        slash: Chan,
        dot: Chan,
        pgrp: Arc<Lock<Pgrp>>,
        export_root_components: Vec<Vec<u8>>,
        writable: bool,
    ) -> ChanVfs {
        ChanVfs::from_parts_with_anchor(
            root,
            None,
            slash,
            dot,
            pgrp,
            export_root_components,
            writable,
        )
    }

    pub fn from_parts_with_anchor(
        root: Chan,
        root_anchor: Option<Chan>,
        slash: Chan,
        dot: Chan,
        pgrp: Arc<Lock<Pgrp>>,
        export_root_components: Vec<Vec<u8>>,
        writable: bool,
    ) -> ChanVfs {
        let root_qid = root.qid;
        let root_object = backend_object_id(&root);
        ChanVfs {
            slash: Some(slash),
            dot: Some(dot),
            pgrp,
            root_template: root,
            root_anchor,
            root_qid,
            root_object,
            export_root_components,
            writable,
            fids: BTreeMap::new(),
            pending_create_parents: BTreeMap::new(),
        }
    }

    /// Test/standalone constructor over a single root channel.  No mounts are
    /// installed; production callers use [`reconstruct_chan_vfs`].
    pub fn standalone(root: Chan, writable: bool) -> Result<ChanVfs> {
        if root.qid.typ & QTDIR == 0 {
            crate::namec::close_chan(&root);
            return Err("mesh: export root is not a directory");
        }
        if let Err(err) = ensure_exportable_chan(&root) {
            crate::namec::close_chan(&root);
            return Err(err);
        }
        let slash = root.dup();
        let dot = root.dup();
        let pgrp = Arc::new(Lock::new("mesh-chan-vfs-pgrp", Pgrp::new()));
        Ok(ChanVfs::from_parts(
            root,
            slash,
            dot,
            pgrp,
            Vec::new(),
            writable,
        ))
    }

    pub fn root_qid(&self) -> Qid {
        self.root_qid
    }

    pub fn is_writable(&self) -> bool {
        self.writable
    }

    pub fn export_root_components(&self) -> &[Vec<u8>] {
        &self.export_root_components
    }

    pub fn contains_fid(&self, fid: u32) -> bool {
        self.fids.contains_key(&fid)
    }

    pub fn fid_components(&self, fid: u32) -> Option<&[Vec<u8>]> {
        self.fids.get(&fid).map(|state| state.components.as_slice())
    }

    pub fn fid_qid(&self, fid: u32) -> Option<Qid> {
        self.fids.get(&fid).map(|state| state.qid)
    }

    fn find_fid_by_qid(&self, qid: &Qid) -> Option<u32> {
        self.fids
            .iter()
            .find(|(_, state)| qid_matches(&state.qid, qid))
            .map(|(fid, _)| *fid)
    }

    pub fn fid_format(&self, fid: u32) -> Option<OpenFormat> {
        self.fids.get(&fid).map(|state| state.format)
    }

    pub fn fid_mode(&self, fid: u32) -> Option<u32> {
        self.fids.get(&fid).map(|state| state.mode)
    }

    pub fn fid_offset(&self, fid: u32) -> Option<u64> {
        self.fids.get(&fid).map(|state| state.chan.offset)
    }

    /// Stable backend object identity of an export FID, excluding qid.vers.
    pub fn object_id(&self, fid: u32) -> Option<BackendObjectId> {
        self.fids.get(&fid).map(|state| backend_object_id(&state.chan))
    }

    fn clone_chan_for_fid(&self, c: &Chan) -> Result<Chan> {
        crate::namec::redirect_clone(c)
    }

    /// Check every mount/union member at `c` before a lookup can cross into
    /// it.  This closes the local-bind / pre-existing mount-table bypass:
    /// namec would otherwise invoke a denied backend before the returned
    /// channel is rechecked.
    fn check_mount_chain(&self, c: &Chan) -> Result<()> {
        ensure_exportable_chain(self.pgrp.as_ref(), c)
    }


    pub fn attach_fid_state(&mut self, fid: u32) -> Result<Qid> {
        if self.fids.contains_key(&fid) {
            return Err("mesh: fid already in use");
        }
        ensure_exportable_chan(&self.root_template)?;
        if let Some(anchor) = &self.root_anchor {
            ensure_exportable_chan(anchor)?;
        }
        self.check_mount_chain(&self.root_template)?;
        if let Some(anchor) = &self.root_anchor {
            self.check_mount_chain(anchor)?;
        }
        let chan = self.clone_chan_for_fid(&self.root_template)?;
        let anchor = match &self.root_anchor {
            Some(root_anchor) => Some(match self.clone_chan_for_fid(root_anchor) {
                Ok(clone) => clone,
                Err(err) => {
                    crate::namec::close_chan(&chan);
                    return Err(err);
                }
            }),
            None => None,
        };
        if let Err(err) = ensure_exportable_chan(&chan) {
            crate::namec::close_chan(&chan);
            if let Some(anchor) = anchor {
                crate::namec::close_chan(&anchor);
            }
            return Err(err);
        }
        if let Some(anchor) = &anchor
            && let Err(err) = ensure_exportable_chan(anchor)
        {
            crate::namec::close_chan(&chan);
            crate::namec::close_chan(anchor);
            return Err(err);
        }
        let qid = chan.qid;
        self.fids.insert(
            fid,
            FidState {
                qid,
                chan,
                anchor,
                opened: false,
                mode: 0,
                format: OpenFormat::Ascii,
                components: Vec::new(),
            },
        );
        Ok(qid)
    }

    fn check_fid_qid(&self, fid: u32, qid: &Qid) -> Result<()> {
        let state = self.fids.get(&fid).ok_or("mesh: bad fid")?;
        if !qid_matches(&state.qid, qid) {
            return Err("mesh: no such qid");
        }
        Ok(())
    }

    /// Zero-name clone: a fresh backend FID/Chan with unopened state.
    pub fn clone_fid(&mut self, from_fid: u32, new_fid: u32) -> Result<Qid> {
        if self.fids.contains_key(&new_fid) {
            return Err("mesh: fid already in use");
        }
        let source = self.fids.get(&from_fid).ok_or("mesh: bad fid")?;
        ensure_exportable_chan(&source.chan)?;
        if let Some(anchor) = &source.anchor {
            ensure_exportable_chan(anchor)?;
        }
        self.check_mount_chain(&source.chan)?;
        if let Some(anchor) = &source.anchor {
            self.check_mount_chain(anchor)?;
        }
        let chan = self.clone_chan_for_fid(&source.chan)?;
        let anchor = match &source.anchor {
            Some(anchor) => Some(match self.clone_chan_for_fid(anchor) {
                Ok(clone) => clone,
                Err(err) => {
                    crate::namec::close_chan(&chan);
                    return Err(err);
                }
            }),
            None => None,
        };
        let qid = source.qid;
        let components = source.components.clone();
        self.fids.insert(
            new_fid,
            FidState {
                chan,
                anchor,
                qid,
                opened: false,
                mode: 0,
                format: OpenFormat::Ascii,
                components,
            },
        );
        Ok(qid)
    }

    /// One-component namespace-aware walk.  On failure neither `from_fid` nor
    /// `new_fid` is modified or leaked.
    pub fn walk_fid_state(&mut self, from_fid: u32, new_fid: u32, name: &[u8]) -> Result<Qid> {
        if !is_valid_component(name) {
            return Err("mesh: bad name");
        }
        if new_fid != from_fid && self.fids.contains_key(&new_fid) {
            return Err("mesh: fid already in use");
        }
        let from = self.fids.get(&from_fid).ok_or("mesh: bad fid")?;
        if from.qid.typ & QTDIR == 0 {
            return Err("mesh: not a directory");
        }
        let walked = {
            let base = from.anchor.as_ref().unwrap_or(&from.chan);
            ensure_exportable_chan(base)?;
            if let Some(anchor) = &from.anchor {
                ensure_exportable_chan(anchor)?;
            }
            self.check_mount_chain(&from.chan)?;
            if let Some(anchor) = &from.anchor {
                self.check_mount_chain(anchor)?;
            }
            let pgrp = self.pgrp.as_ref();
            crate::namec::walk_one_union(base, name, pgrp, false).map_err(|err| {
                if err.as_bytes().windows(16).any(|w| w == b"permission denied") {
                    "permission denied"
                } else {
                    "mesh: no such file"
                }
            })?
        };
        let head = match crate::namec::mount_point_head(&walked, self.pgrp.as_ref()) {
            Ok(head) => head,
            Err(_) => {
                crate::namec::close_chan(&walked);
                return Err("mesh: no such file");
            }
        };
        let (visible, anchor, qid) = match head {
            Some(head) => {
                let qid = head.qid;
                (head, Some(walked), qid)
            }
            None => {
                let qid = walked.qid;
                (walked, None, qid)
            }
        };
        if let Err(err) = ensure_exportable_chan(&visible) {
            crate::namec::close_chan(&visible);
            if let Some(anchor) = anchor {
                crate::namec::close_chan(&anchor);
            }
            return Err(err);
        }
        if let Some(anchor) = &anchor
            && let Err(err) = ensure_exportable_chan(anchor)
        {
            crate::namec::close_chan(&visible);
            crate::namec::close_chan(anchor);
            return Err(err);
        }
        let mut components = self
            .fids
            .get(&from_fid)
            .ok_or("mesh: bad fid")?
            .components
            .clone();
        components.push(name.to_vec());
        let old = if new_fid == from_fid {
            self.fids.remove(&from_fid)
        } else {
            None
        };
        self.fids.insert(
            new_fid,
            FidState {
                chan: visible,
                anchor,
                qid,
                opened: false,
                mode: 0,
                format: OpenFormat::Ascii,
                components,
            },
        );
        if let Some(old) = old {
            close_fid_parts(old.chan, old.anchor, false);
        }
        Ok(qid)
    }

    /// Open a FID exactly once (same-request idempotence; no second OTRUNC).
    pub fn open_fid_state(&mut self, fid: u32, mode: u32, format: OpenFormat) -> Result<()> {
        {
            let state = self.fids.get(&fid).ok_or("mesh: bad fid")?;
            ensure_exportable_chan(&state.chan)?;
            if let Some(anchor) = &state.anchor {
                ensure_exportable_chan(anchor)?;
            }
            self.check_mount_chain(&state.chan)?;
            if let Some(anchor) = &state.anchor {
                self.check_mount_chain(anchor)?;
            }
            if state.opened {
                if state.mode == mode && state.format == format {
                    return Ok(());
                }
                return Err("mesh: fid already open");
            }
        }
        let access = mode & OMASK;
        let is_dir = self.fids[&fid].qid.typ & QTDIR != 0;
        if is_dir {
            if access != OREAD {
                return Err("mesh: directory opens OREAD only");
            }
            if format.is_binary() {
                return Err("mesh: binary format applies to files only");
            }
        }
        if !self.writable && (mode & OTRUNC != 0 || mode & ORCLOSE != 0) {
            return Err("mesh: export is read-only");
        }
        let full_mode = format.apply_open_mode(mode);
        let opened = {
            let state = self.fids.get(&fid).ok_or("mesh: bad fid")?;
            let base = state.anchor.as_ref().unwrap_or(&state.chan);
            crate::namec::open_chan_mount_aware(base, full_mode, self.pgrp.as_ref())
                .map_err(|_| "mesh: open failed")?
        };
        if let Err(err) = ensure_exportable_chan(&opened) {
            crate::namec::close_chan(&opened);
            return Err(err);
        }
        let old = {
            let state = self.fids.get_mut(&fid).ok_or("mesh: bad fid")?;
            let old = core::mem::replace(&mut state.chan, opened);
            state.opened = true;
            state.mode = mode;
            state.format = format;
            old
        };
        crate::namec::close_chan(&old);
        Ok(())
    }

    fn check_fid_policy(&self, fid: u32, mutation: bool) -> Result<()> {
        let state = self.fids.get(&fid).ok_or("mesh: bad fid")?;
        if mutation {
            ensure_exportable_mutation(&state.chan)?;
            if let Some(anchor) = &state.anchor {
                ensure_exportable_mutation(anchor)?;
            }
        } else {
            ensure_exportable_chan(&state.chan)?;
            if let Some(anchor) = &state.anchor {
                ensure_exportable_chan(anchor)?;
            }
        }
        self.check_mount_chain(&state.chan)?;
        if let Some(anchor) = &state.anchor {
            self.check_mount_chain(anchor)?;
        }
        Ok(())
    }

    pub fn read_fid_state(&mut self, fid: u32, offset: u64, count: u32) -> Result<Vec<u8>> {
        self.check_fid_policy(fid, false)?;
        let state = self.fids.get_mut(&fid).ok_or("mesh: bad fid")?;
        if !state.opened {
            return Err("mesh: file not open");
        }
        if state.mode & OMASK == OWRITE {
            return Err("mesh: file not open for reading");
        }
        let cap = (count as usize).min(MAX_CHAN_VFS_READ);
        offset
            .checked_add(count as u64)
            .ok_or("mesh: offset overflow")?;
        if cap == 0 {
            return Ok(Vec::new());
        }
        let mut buf = vec![0u8; cap];
        let n = crate::namec::pread(&mut state.chan, &mut buf, offset)? as usize;
        if n > cap {
            return Err("mesh: read exceeds requested count");
        }
        buf.truncate(n);
        Ok(buf)
    }

    pub fn read_fid_with_format_state(
        &mut self,
        fid: u32,
        offset: u64,
        count: u32,
        format: OpenFormat,
    ) -> Result<Vec<u8>> {
        self.check_fid_policy(fid, false)?;
        let latched = self.fid_format(fid).ok_or("mesh: bad fid")?;
        if latched != format {
            return Err("mesh: open format mismatch");
        }
        self.read_fid_state(fid, offset, count)
    }

    pub fn write_fid_state(&mut self, fid: u32, offset: u64, data: &[u8]) -> Result<u32> {
        self.check_fid_policy(fid, true)?;
        if !self.writable {
            return Err("mesh: export is read-only");
        }
        let state = self.fids.get_mut(&fid).ok_or("mesh: bad fid")?;
        if !state.opened {
            return Err("mesh: file not open");
        }
        let access = state.mode & OMASK;
        if access != OWRITE && access != ORDWR {
            return Err("mesh: file not open for writing");
        }
        if state.qid.typ & QTDIR != 0 {
            return Err("mesh: write to a directory");
        }
        let len = u64::try_from(data.len()).map_err(|_| "mesh: write too large")?;
        if data.len() > u32::MAX as usize {
            return Err("mesh: write too large");
        }
        offset.checked_add(len).ok_or("mesh: offset overflow")?;
        let wrote = crate::namec::pwrite(&mut state.chan, data, offset)?;
        if wrote > data.len() as u64 || wrote > u32::MAX as u64 {
            return Err("mesh: write count invalid");
        }
        Ok(wrote as u32)
    }

    /// Create under a directory FID.  `perm` is the full 32-bit 9P `Tcreate`
    /// permission word (including DMDIR when creating a directory).
    pub fn create_fid_state(
        &mut self,
        fid: u32,
        name: &[u8],
        mode: u32,
        perm: u32,
        format: OpenFormat,
    ) -> Result<Qid> {
        if !self.writable {
            return Err("mesh: export is read-only");
        }
        if !is_valid_component(name) {
            return Err("mesh: bad name");
        }
        let from = self.fids.get(&fid).ok_or("mesh: bad fid")?;
        if from.qid.typ & QTDIR == 0 {
            return Err("mesh: not a directory");
        }
        let full_mode = format.apply_open_mode(mode);
        let base = from.anchor.as_ref().unwrap_or(&from.chan);
        ensure_exportable_mutation(&from.chan)?;
        if let Some(anchor) = &from.anchor {
            ensure_exportable_mutation(anchor)?;
        }
        ensure_exportable_mutation(base)?;
        self.check_mount_chain(&from.chan)?;
        if let Some(anchor) = &from.anchor {
            self.check_mount_chain(anchor)?;
        }
        let mut created = crate::namec::create_chan_union(
            base,
            name,
            full_mode,
            perm,
            self.pgrp.as_ref(),
            false,
        )?;
        crate::namec::mark_fd_state(&mut created, full_mode);
        if let Err(err) = ensure_exportable_mutation(&created) {
            crate::namec::close_chan(&created);
            return Err(err);
        }
        let qid = created.qid;
        let mut components = self
            .fids
            .get(&fid)
            .ok_or("mesh: bad fid")?
            .components
            .clone();
        components.push(name.to_vec());
        let parent = self.fids.remove(&fid).ok_or("mesh: bad fid")?;
        if let Some(old) = self.pending_create_parents.insert(fid, parent) {
            close_fid_parts(old.chan, old.anchor, false);
        }
        self.fids.insert(
            fid,
            FidState {
                chan: created,
                anchor: None,
                qid,
                opened: true,
                mode,
                format,
                components,
            },
        );
        Ok(qid)
    }

    /// Remove the object named by a FID.  The FID is consumed exactly once on
    /// every outcome; root removal and read-only refusals never reach the
    /// backend remove hook.
    pub fn remove_fid_state(&mut self, fid: u32) -> Result<()> {
        if !self.fids.contains_key(&fid) {
            return Err("mesh: bad fid");
        }
        let state = self.fids.remove(&fid).ok_or("mesh: bad fid")?;
        let is_root = state.components.is_empty()
            || backend_object_id(&state.chan) == self.root_object;
        if let Err(err) = ensure_exportable_mutation(&state.chan) {
            close_fid_parts(state.chan, state.anchor, true);
            return Err(err);
        }
        if let Some(anchor) = &state.anchor
            && let Err(err) = ensure_exportable_mutation(anchor)
        {
            close_fid_parts(state.chan, state.anchor, true);
            return Err(err);
        }
        let chain_check = self.check_mount_chain(&state.chan);
        if let Err(err) = chain_check {
            close_fid_parts(state.chan, state.anchor, true);
            return Err(err);
        }
        if let Some(anchor) = &state.anchor
            && let Err(err) = self.check_mount_chain(anchor)
        {
            close_fid_parts(state.chan, state.anchor, true);
            return Err(err);
        }
        if !self.writable {
            close_fid_parts(state.chan, state.anchor, true);
            return Err("mesh: export is read-only");
        }
        if is_root {
            close_fid_parts(state.chan, state.anchor, true);
            return Err("mesh: cannot remove root");
        }
        let result = crate::namec::remove_chan(&state.chan);
        // Remove has already happened (or failed); clear ORCLOSE so the close
        // below can never issue a second remove on local devices.
        close_fid_parts(state.chan, state.anchor, true);
        result
    }

    /// Throw away a FID without invoking the backend remove hook.
    pub fn discard_fid(&mut self, fid: u32) -> Result<()> {
        let state = self.fids.remove(&fid).ok_or("mesh: bad fid")?;
        close_fid_parts(state.chan, state.anchor, true);
        if let Some(parent) = self.pending_create_parents.remove(&fid) {
            close_fid_parts(parent.chan, parent.anchor, true);
        }
        Ok(())
    }

    pub fn wstat_fid_state(&mut self, fid: u32, stat: &[u8]) -> Result<()> {
        self.check_fid_policy(fid, true)?;
        if !self.writable {
            return Err("mesh: export is read-only");
        }
        let parsed = parse_stat_record(stat)?;
        let _mtime = parsed.mtime;
        let (is_dir, is_root, old_components) = {
            let state = self.fids.get(&fid).ok_or("mesh: bad fid")?;
            if parsed.uid.contains(&0) || parsed.gid.contains(&0) || parsed.muid.contains(&0) {
                return Err("mesh: malformed stat record");
            }
            if !parsed.name.is_empty() && !is_valid_component(parsed.name) {
                return Err("mesh: bad wstat name");
            }
            if parsed.mode != u32::MAX {
                if parsed.mode & !(0x8000_0000 | 0o7777) != 0 {
                    return Err("mesh: unsupported wstat mode");
                }
                let want_dir = parsed.mode & 0x8000_0000 != 0;
                let is_dir = state.qid.typ & QTDIR != 0;
                if want_dir != is_dir {
                    return Err("mesh: cannot change file type");
                }
            }
            let is_root = state.components.is_empty()
                || backend_object_id(&state.chan) == self.root_object;
            let is_dir = state.qid.typ & QTDIR != 0;
            (is_dir, is_root, state.components.clone())
        };
        if is_root && !parsed.name.is_empty() {
            return Err("mesh: cannot rename root");
        }
        if is_root && parsed.length != u64::MAX {
            return Err("mesh: cannot truncate root");
        }
        if is_dir && parsed.length != u64::MAX {
            return Err("mesh: cannot truncate a directory");
        }
        // All validation happens before the backend mutation.
        let new_name = if parsed.name.is_empty() {
            None
        } else {
            Some(parsed.name.to_vec())
        };
        crate::namec::wstat_chan(
            &self.fids.get(&fid).ok_or("mesh: bad fid")?.chan,
            stat,
        )?;
        if let Some(name) = new_name {
            if !old_components.is_empty() {
                let old_len = old_components.len();
                for state in self.fids.values_mut() {
                    if state.components.len() >= old_len
                        && state.components[..old_len] == old_components[..]
                    {
                        state.components[old_len - 1] = name.clone();
                    }
                }
            }
        }
        Ok(())
    }

    pub fn stat_fid_state(&self, fid: u32) -> Result<Vec<u8>> {
        let state = self.fids.get(&fid).ok_or("mesh: bad fid")?;
        ensure_exportable_chan(&state.chan)?;
        if let Some(anchor) = &state.anchor {
            ensure_exportable_chan(anchor)?;
        }
        self.check_mount_chain(&state.chan)?;
        if let Some(anchor) = &state.anchor {
            self.check_mount_chain(anchor)?;
        }
        stat_chan_exact(&state.chan)
    }

    pub fn clunk_fid_state(&mut self, fid: u32) -> Result<()> {
        let state = self.fids.remove(&fid).ok_or("mesh: bad fid")?;
        close_fid_parts(state.chan, state.anchor, false);
        if let Some(parent) = self.pending_create_parents.remove(&fid) {
            close_fid_parts(parent.chan, parent.anchor, false);
        }
        Ok(())
    }

    pub fn sync_fid_state(&mut self, fid: u32, lease_generation: Option<u64>) -> Result<()> {
        if !self.writable {
            return Err("mesh: export is read-only");
        }
        if let Some(generation) = lease_generation
            && generation == 0
        {
            return Err("mesh: invalid lease generation");
        }
        let state = self.fids.get(&fid).ok_or("mesh: bad fid")?;
        ensure_exportable_mutation(&state.chan)?;
        if let Some(anchor) = &state.anchor {
            ensure_exportable_mutation(anchor)?;
        }
        self.check_mount_chain(&state.chan)?;
        if let Some(anchor) = &state.anchor {
            self.check_mount_chain(anchor)?;
        }
        // A backend session that negotiated no FEAT_BURST_FENCED_WRITES
        // cannot speak Tsync, and has nothing a barrier would wait for: each
        // Twrite to it was answered before the next was sent.  The client's
        // sync is already complete; refusing it left that client holding
        // the fid open at every close of a written file.
        if state.chan.dev == DEV_MNT
            && state.chan.mnt_session().is_some_and(|mnt| {
                mnt.negotiated_features() & crate::features::FEAT_BURST_FENCED_WRITES == 0
            })
        {
            return Ok(());
        }
        crate::namec::sync_chan(&state.chan)
    }

    pub fn volatility_fid_state(&self, fid: u32) -> VolatilityClass {
        let Some(state) = self.fids.get(&fid) else {
            return VolatilityClass::Volatile;
        };
        if ensure_exportable_chan(&state.chan).is_err()
            || state.anchor.as_ref().is_some_and(|a| ensure_exportable_chan(a).is_err())
            || self.check_mount_chain(&state.chan).is_err()
            || state
                .anchor
                .as_ref()
                .is_some_and(|a| self.check_mount_chain(a).is_err())
        {
            return VolatilityClass::Volatile;
        }
        volatility_of_chan(&state.chan)
    }
}

fn qid_matches(a: &Qid, b: &Qid) -> bool {
    a.path == b.path && a.typ == b.typ
}

fn volatility_of_chan(chan: &Chan) -> VolatilityClass {
    let lease_class = chan.mnt_session().and_then(|mnt| {
        let fid = chan.mnt_fid_value()?;
        mnt.fid_lease_info(fid).map(|info| info.class)
    });
    if chan.qid.typ & QTDIR != 0 {
        return match lease_class {
            Some(VolatilityClass::Leased) => VolatilityClass::Leased,
            _ => VolatilityClass::Volatile,
        };
    }
    if let Some(class) = lease_class {
        return class;
    }
    match chan.dev {
        DEV_ROOT => VolatilityClass::Immutable,
        _ => VolatilityClass::Volatile,
    }
}

fn stat_chan_exact(chan: &Chan) -> Result<Vec<u8>> {
    let mut size = 4096usize;
    loop {
        let mut buf = vec![0u8; size];
        let n = crate::namec::stat_chan(chan, &mut buf)? as usize;
        if n > buf.len() {
            return Err("mesh: stat too large");
        }
        if n == 2 && chan.dev == DEV_MNT {
            let inner = u16::from_le_bytes([buf[0], buf[1]]) as usize;
            let need = inner.checked_add(2).ok_or("mesh: stat too large")?;
            if need > size && need <= 64 * 1024 {
                size = need;
                continue;
            }
        }
        buf.truncate(n);
        if buf.len() < 2 {
            return Err("mesh: malformed stat record");
        }
        let inner = u16::from_le_bytes([buf[0], buf[1]]) as usize;
        if inner < 39 || inner + 2 != buf.len() {
            return Err("mesh: malformed stat record");
        }
        return Ok(buf);
    }
}

struct StatRecord<'a> {
    mode: u32,
    mtime: u32,
    length: u64,
    name: &'a [u8],
    uid: &'a [u8],
    gid: &'a [u8],
    muid: &'a [u8],
}

fn parse_stat_record(stat: &[u8]) -> Result<StatRecord<'_>> {
    if stat.len() < 41 {
        return Err("mesh: malformed stat record");
    }
    let inner = u16::from_le_bytes([stat[0], stat[1]]) as usize;
    if inner.checked_add(2) != Some(stat.len()) {
        return Err("mesh: malformed stat record");
    }
    let mode = u32::from_le_bytes(stat[21..25].try_into().unwrap());
    let _atime = u32::from_le_bytes(stat[25..29].try_into().unwrap());
    let mtime = u32::from_le_bytes(stat[29..33].try_into().unwrap());
    let length = u64::from_le_bytes(stat[33..41].try_into().unwrap());
    let mut pos = 41usize;
    fn take<'a>(stat: &'a [u8], pos: &mut usize) -> Result<&'a [u8]> {
        if (*pos).checked_add(2).is_none_or(|end| end > stat.len()) {
            return Err("mesh: malformed stat record");
        }
        let len = u16::from_le_bytes([stat[*pos], stat[*pos + 1]]) as usize;
        *pos += 2;
        let end = (*pos).checked_add(len).ok_or("mesh: malformed stat record")?;
        if end > stat.len() {
            return Err("mesh: malformed stat record");
        }
        let out = &stat[*pos..end];
        *pos = end;
        Ok(out)
    }
    let name = take(stat, &mut pos)?;
    let uid = take(stat, &mut pos)?;
    let gid = take(stat, &mut pos)?;
    let muid = take(stat, &mut pos)?;
    if pos != stat.len() {
        return Err("mesh: malformed stat record");
    }
    Ok(StatRecord { mode, mtime, length, name, uid, gid, muid })
}



impl ChanVfs {
    pub fn attach_fid(&mut self, fid: u32, aname: &[u8]) -> Result<Qid> {
        <Self as ExportVfs>::attach_fid(self, fid, aname)
    }

    pub fn walk_fid(&mut self, fid: u32, from: &Qid, newfid: u32, name: &[u8]) -> Result<Qid> {
        <Self as ExportVfs>::walk_fid(self, fid, from, newfid, name)
    }

    pub fn open_fid(&mut self, fid: u32, qid: &Qid, mode: u8, format: OpenFormat) -> Result<()> {
        <Self as ExportVfs>::open_fid(self, fid, qid, mode, format)
    }

    pub fn read_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        offset: u64,
        count: u32,
        format: OpenFormat,
    ) -> Result<Vec<u8>> {
        <Self as ExportVfs>::read_fid(self, fid, qid, offset, count, format)
    }

    pub fn write_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> Result<u32> {
        <Self as ExportVfs>::write_fid(self, fid, qid, offset, data)
    }

    pub fn stat_fid(&self, fid: u32, qid: &Qid) -> Result<Vec<u8>> {
        <Self as ExportVfs>::stat_fid(self, fid, qid)
    }

    pub fn wstat_fid(&mut self, fid: u32, qid: &Qid, stat: &[u8]) -> Result<()> {
        <Self as ExportVfs>::wstat_fid(self, fid, qid, stat)
    }

    pub fn create_fid(
        &mut self,
        fid: u32,
        from: &Qid,
        name: &[u8],
        perm: u32,
        mode: u8,
        format: OpenFormat,
    ) -> Result<Qid> {
        <Self as ExportVfs>::create_fid(self, fid, from, name, perm, mode, format)
    }

    pub fn rollback_create_fid(
        &mut self,
        fid: u32,
        parent: &Qid,
        name: &[u8],
        qid: &Qid,
    ) -> Result<()> {
        <Self as ExportVfs>::rollback_create_fid(self, fid, parent, name, qid)
    }

    pub fn remove_fid(&mut self, fid: u32, qid: &Qid) -> Result<()> {
        <Self as ExportVfs>::remove_fid(self, fid, qid)
    }

    pub fn clunk_fid(&mut self, fid: u32, qid: &Qid) {
        <Self as ExportVfs>::clunk_fid(self, fid, qid)
    }

    pub fn volatility_fid(&self, fid: u32, qid: &Qid) -> VolatilityClass {
        <Self as ExportVfs>::volatility_fid(self, fid, qid)
    }

    pub fn sync_fid(&mut self, fid: u32, qid: &Qid) -> Result<()> {
        <Self as ExportVfs>::sync_fid(self, fid, qid)
    }

    pub fn sync_fid_fenced(&mut self, fid: u32, qid: &Qid, lease_generation: u64) -> Result<()> {
        <Self as ExportVfs>::sync_fid_fenced(self, fid, qid, lease_generation)
    }

    pub fn object_identity(&self, fid: u32, qid: &Qid) -> ExportObjectId {
        <Self as ExportVfs>::object_identity(self, fid, qid)
    }
}

impl Drop for ChanVfs {
    fn drop(&mut self) {
        let fids = core::mem::take(&mut self.fids);
        for (_, state) in fids {
            close_fid_parts(state.chan, state.anchor, false);
        }
        crate::namec::close_chan(&self.root_template);
        if let Some(anchor) = self.root_anchor.take() {
            crate::namec::close_chan(&anchor);
        }
        if let Some(mut slash) = self.slash.take() {
            let _ = &mut slash;
            crate::namec::close_chan(&slash);
        }
        if let Some(mut dot) = self.dot.take() {
            let _ = &mut dot;
            crate::namec::close_chan(&dot);
        }
        let chans = {
            let node = LockNode::new();
            let mut guard = self.pgrp.lock(&node);
            guard.take_mount_chans()
        };
        for c in chans {
            crate::namec::close_chan(&c);
        }
    }
}

impl ExportVfs for ChanVfs {
    fn root_qid(&self) -> Qid {
        self.root_qid
    }

    fn walk(&mut self, _from: &Qid, _name: &[u8]) -> core::result::Result<Qid, &'static str> {
        Err("mesh: fid-aware walk required")
    }

    fn open(
        &mut self,
        qid: &Qid,
        mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.open_fid_state(fid, u32::from(mode), format)
    }

    fn read(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.read_fid_state(fid, offset, count)
    }

    fn read_with_format(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
        format: OpenFormat,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.read_fid_with_format_state(fid, offset, count, format)
    }

    fn write(
        &mut self,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.write_fid_state(fid, offset, data)
    }

    fn stat(&self, qid: &Qid) -> core::result::Result<Vec<u8>, &'static str> {
        if let Some(fid) = self.find_fid_by_qid(qid) {
            return self.stat_fid_state(fid);
        }
        if qid.path == self.root_qid.path {
            return stat_chan_exact(&self.root_template);
        }
        Err("mesh: no such qid")
    }

    fn wstat(&mut self, qid: &Qid, stat: &[u8]) -> core::result::Result<(), &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.wstat_fid_state(fid, stat)
    }

    fn create(
        &mut self,
        _from: &Qid,
        _name: &[u8],
        _mode: u8,
    ) -> core::result::Result<Qid, &'static str> {
        Err("mesh: fid-aware create required")
    }

    fn remove(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.remove_fid_state(fid)
    }

    fn clunk(&mut self, qid: &Qid) {
        if let Some(fid) = self.find_fid_by_qid(qid) {
            let _ = self.clunk_fid_state(fid);
        }
    }

    fn volatility(&self, qid: &Qid) -> VolatilityClass {
        if let Some(fid) = self.find_fid_by_qid(qid) {
            return self.volatility_fid_state(fid);
        }
        if qid.path == self.root_qid.path {
            return volatility_of_chan(&self.root_template);
        }
        VolatilityClass::Volatile
    }

    fn sync(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.sync_fid_state(fid, None)
    }

    fn sync_fenced(
        &mut self,
        qid: &Qid,
        lease_generation: u64,
    ) -> core::result::Result<(), &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.sync_fid_state(fid, Some(lease_generation))
    }

    fn attach_fid(&mut self, fid: u32, aname: &[u8]) -> core::result::Result<Qid, &'static str> {
        if !aname.is_empty() {
            return Err("mesh: attach aname must be empty");
        }
        self.attach_fid_state(fid)
    }

    /// A 9P clone — the walk with no name.  The session records `new_fid`
    /// and asks the backend for it here.  The trait's default only answers
    /// the qid, which is right for a backend that knows objects by qid;
    /// this one knows fids, so a clone it did not make is refused as
    /// `mesh: bad fid` by the next request that names it.
    fn clone_fid(
        &mut self,
        from_fid: u32,
        new_fid: u32,
        qid: &Qid,
    ) -> core::result::Result<Qid, &'static str> {
        self.check_fid_qid(from_fid, qid)?;
        self.clone_fid(from_fid, new_fid)
    }

    fn walk_fid(
        &mut self,
        fid: u32,
        from: &Qid,
        newfid: u32,
        name: &[u8],
    ) -> core::result::Result<Qid, &'static str> {
        self.check_fid_qid(fid, from)?;
        self.walk_fid_state(fid, newfid, name)
    }

    fn open_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        self.check_fid_qid(fid, qid)?;
        self.open_fid_state(fid, u32::from(mode), format)
    }

    fn read_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        offset: u64,
        count: u32,
        format: OpenFormat,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.check_fid_qid(fid, qid)?;
        let latched = self.fid_format(fid).ok_or("mesh: bad fid")?;
        if latched != format {
            return Err("mesh: open format mismatch");
        }
        self.read_fid_state(fid, offset, count)
    }

    fn write_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        self.check_fid_qid(fid, qid)?;
        self.write_fid_state(fid, offset, data)
    }

    fn stat_fid(
        &self,
        fid: u32,
        qid: &Qid,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.check_fid_qid(fid, qid)?;
        self.stat_fid_state(fid)
    }

    fn wstat_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        stat: &[u8],
    ) -> core::result::Result<(), &'static str> {
        self.check_fid_qid(fid, qid)?;
        self.wstat_fid_state(fid, stat)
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
        self.check_fid_qid(fid, from)?;
        self.create_fid_state(fid, name, u32::from(mode), perm, format)
    }

    fn rollback_create_fid(
        &mut self,
        fid: u32,
        _parent: &Qid,
        _name: &[u8],
        qid: &Qid,
    ) -> core::result::Result<(), &'static str> {
        let target = if self.fids.get(&fid).is_some_and(|state| qid_matches(&state.chan.qid, qid)) {
            Some(fid)
        } else {
            self.fids
                .iter()
                .find(|(_, state)| qid_matches(&state.chan.qid, qid))
                .map(|(fid, _)| *fid)
        };
        let result = match target {
            Some(other) => self.remove_fid_state(other),
            None => Err("mesh: rollback target not found"),
        };
        if let Some(parent) = self.pending_create_parents.remove(&fid) {
            self.fids.insert(fid, parent);
        }
        result
    }

    fn commit_create_fid(&mut self, fid: u32, _qid: &Qid) {
        if let Some(parent) = self.pending_create_parents.remove(&fid) {
            close_fid_parts(parent.chan, parent.anchor, false);
        }
    }

    fn remove_fid(&mut self, fid: u32, qid: &Qid) -> core::result::Result<(), &'static str> {
        self.check_fid_qid(fid, qid)?;
        self.remove_fid_state(fid)
    }

    fn clunk_fid(&mut self, fid: u32, qid: &Qid) {
        if self.check_fid_qid(fid, qid).is_ok() {
            let _ = self.clunk_fid_state(fid);
        } else if self.fids.contains_key(&fid) {
            let _ = self.clunk_fid_state(fid);
        }
    }

    fn volatility_fid(&self, fid: u32, qid: &Qid) -> VolatilityClass {
        if self.fids.contains_key(&fid) {
            return self.volatility_fid_state(fid);
        }
        let _ = qid;
        VolatilityClass::Volatile
    }

    fn sync_fid(&mut self, fid: u32, qid: &Qid) -> core::result::Result<(), &'static str> {
        self.check_fid_qid(fid, qid)?;
        self.sync_fid_state(fid, None)
    }

    fn sync_fid_fenced(
        &mut self,
        fid: u32,
        qid: &Qid,
        lease_generation: u64,
    ) -> core::result::Result<(), &'static str> {
        self.check_fid_qid(fid, qid)?;
        self.sync_fid_state(fid, Some(lease_generation))
    }

    fn object_identity(&self, fid: u32, qid: &Qid) -> ExportObjectId {
        if let Some(state) = self.fids.get(&fid) {
            let chan = &state.chan;
            ExportObjectId::new(chan.dev as u32, chan.devno, chan.qid.path)
        } else {
            ExportObjectId::from_qid(qid)
        }
    }
}

// ---------------------------------------------------------------------------
// Optional read-only /net/mesh projection
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SynthKind {
    Net,
    Mesh,
    Stats,
    Feedback,
    ConnDir(u32),
    ConnStats(u32),
    ConnFeedback(u32),
}

impl SynthKind {
    fn qid(self) -> Qid {
        match self {
            SynthKind::Net => Qid { path: VNET_NET, vers: 0, typ: QTDIR },
            SynthKind::Mesh => Qid { path: VNET_MESH, vers: 0, typ: QTDIR },
            SynthKind::Stats => Qid { path: VNET_STATS, vers: 0, typ: QTFILE },
            SynthKind::Feedback => Qid { path: VNET_FEEDBACK, vers: 0, typ: QTFILE },
            SynthKind::ConnDir(conv) => Qid {
                path: VNET_CONN_BASE | u64::from(conv),
                vers: 0,
                typ: QTDIR,
            },
            SynthKind::ConnStats(conv) => Qid {
                path: VNET_CONN_STATS_BASE | u64::from(conv),
                vers: 0,
                typ: QTFILE,
            },
            SynthKind::ConnFeedback(conv) => Qid {
                path: VNET_CONN_FEEDBACK_BASE | u64::from(conv),
                vers: 0,
                typ: QTFILE,
            },
        }
    }

    fn from_qid_path(path: u64) -> Option<Self> {
        match path {
            VNET_NET => Some(SynthKind::Net),
            VNET_MESH => Some(SynthKind::Mesh),
            VNET_STATS => Some(SynthKind::Stats),
            VNET_FEEDBACK => Some(SynthKind::Feedback),
            p if p & !VNET_CONN_MASK == VNET_CONN_BASE => {
                Some(SynthKind::ConnDir((p & VNET_CONN_MASK) as u32))
            }
            p if p & !VNET_CONN_MASK == VNET_CONN_STATS_BASE => {
                Some(SynthKind::ConnStats((p & VNET_CONN_MASK) as u32))
            }
            p if p & !VNET_CONN_MASK == VNET_CONN_FEEDBACK_BASE => {
                Some(SynthKind::ConnFeedback((p & VNET_CONN_MASK) as u32))
            }
            _ => None,
        }
    }

    fn file_kind(self) -> Option<StatsFileKind> {
        match self {
            SynthKind::Stats => Some(StatsFileKind::AggregateStats),
            SynthKind::Feedback => Some(StatsFileKind::AggregateFeedback),
            SynthKind::ConnStats(conv) => Some(StatsFileKind::ConnStats(conv)),
            SynthKind::ConnFeedback(conv) => Some(StatsFileKind::ConnFeedback(conv)),
            _ => None,
        }
    }

    fn policy_path(self) -> String {
        match self {
            SynthKind::Net | SynthKind::Mesh => String::from("/net/mesh"),
            SynthKind::Stats => String::from("/net/mesh/stats"),
            SynthKind::Feedback => String::from("/net/mesh/feedback"),
            SynthKind::ConnDir(conv) => stats_conn_dir_path(conv),
            SynthKind::ConnStats(conv) => stats_conn_file_path(conv),
            SynthKind::ConnFeedback(conv) => format!("/net/mesh/{conv}/feedback"),
        }
    }

    fn name(self) -> String {
        match self {
            SynthKind::Net => String::from("net"),
            SynthKind::Mesh => String::from("mesh"),
            SynthKind::Stats => String::from("stats"),
            SynthKind::Feedback => String::from("feedback"),
            SynthKind::ConnDir(conv) => format!("{conv}"),
            SynthKind::ConnStats(_) => String::from("stats"),
            SynthKind::ConnFeedback(_) => String::from("feedback"),
        }
    }

    fn conv_id(self) -> Option<u32> {
        match self {
            SynthKind::ConnDir(c) | SynthKind::ConnStats(c) | SynthKind::ConnFeedback(c) => Some(c),
            _ => None,
        }
    }
}

struct SyntheticFid {
    kind: SynthKind,
    opened: bool,
    mode: u32,
    format: OpenFormat,
    snapshot_token: Option<u32>,
}

/// Read-only exporter-policy-gated `/net/mesh` projection.  Enabled only for
/// `telemetry=mesh`; handles reserved synthetic paths before backend lookup
/// and refuses every mutation without touching the backend.
pub struct MeshNamespaceVfs {
    inner: ChanVfs,
    caller: MeshStatsCaller,
    policy: Option<RbacPolicyHandle>,
    synthetic: BTreeMap<u32, SyntheticFid>,
}

impl MeshNamespaceVfs {
    pub fn new(
        inner: ChanVfs,
        caller: MeshStatsCaller,
        policy: Option<RbacPolicyHandle>,
    ) -> MeshNamespaceVfs {
        MeshNamespaceVfs {
            inner,
            caller,
            policy,
            synthetic: BTreeMap::new(),
        }
    }

    pub fn with_policy(
        inner: ChanVfs,
        caller: MeshStatsCaller,
        policy: RbacPolicyHandle,
    ) -> MeshNamespaceVfs {
        MeshNamespaceVfs::new(inner, caller, Some(policy))
    }

    pub fn inner(&self) -> &ChanVfs {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut ChanVfs {
        &mut self.inner
    }

    pub fn set_caller(&mut self, caller: MeshStatsCaller) {
        self.caller = caller;
    }

    pub fn set_policy(&mut self, policy: Option<RbacPolicyHandle>) {
        self.policy = policy;
    }

    pub fn caller(&self) -> &MeshStatsCaller {
        &self.caller
    }

    /// Register the exporter connection row using this decorator's caller as
    /// the owner basis (callers build the registration with the matching
    /// verified identity/owner).
    pub fn register_connection(&self, reg: super::MeshStatsRegistration) -> Result<()> {
        super::register_stats_connection(reg)
    }

    pub fn contains_fid(&self, fid: u32) -> bool {
        self.synthetic.contains_key(&fid) || self.inner.contains_fid(fid)
    }

    pub fn is_synthetic_fid(&self, fid: u32) -> bool {
        self.synthetic.contains_key(&fid)
    }

    pub fn synthetic_kind(&self, fid: u32) -> Option<Qid> {
        self.synthetic.get(&fid).map(|state| state.kind.qid())
    }

    fn reserve_legend(&self, fid: u32) -> Result<()> {
        if self.synthetic.contains_key(&fid) || self.inner.contains_fid(fid) {
            return Err("mesh: fid already in use");
        }
        Ok(())
    }

    fn authorize<T>(
        &self,
        f: impl FnOnce(&r9_rbac::DecodedPolicy, &MeshStatsCaller) -> core::result::Result<T, &'static str>,
    ) -> core::result::Result<T, &'static str> {
        let policy = self.policy.as_ref().ok_or("permission denied")?;
        let node = LockNode::new();
        let guard = policy.lock(&node);
        f(&guard, &self.caller)
    }

    fn synth_walk_auth(&self, kind: SynthKind) -> Result<()> {
        self.authorize(|policy, caller| {
            if !stats_can(policy, caller, &kind.policy_path(), PermMask::WALK) {
                return Err("permission denied");
            }
            if let Some(conv) = kind.conv_id()
                && !stats_conn_visible(policy, caller, conv)
            {
                return Err("mesh: no such file");
            }
            Ok(())
        })
        .map_err(|_| "permission denied")
    }

    fn synth_stat_auth(&self, kind: SynthKind) -> Result<()> {
        self.authorize(|policy, caller| {
            let required = if kind.qid().typ & QTDIR != 0 {
                PermMask::WALK
            } else {
                PermMask::STAT
            };
            if !stats_can(policy, caller, &kind.policy_path(), required) {
                return Err("permission denied");
            }
            if let Some(conv) = kind.conv_id()
                && !stats_conn_visible(policy, caller, conv)
            {
                return Err("mesh: no such file");
            }
            Ok(())
        })
        .map_err(|_| "permission denied")
    }

    fn synth_open_auth(&self, kind: SynthKind) -> Result<()> {
        if kind.qid().typ & QTDIR != 0 {
            return self.synth_walk_auth(kind);
        }
        self.authorize(|policy, caller| {
            let perms = eval_stats_perms(
                policy,
                caller,
                stats_scope(policy, &kind.policy_path()),
            )
            .ok_or("permission denied")?;
            if !perms.contains(PermMask::READ) {
                return Err("permission denied");
            }
            if let Some(conv) = kind.conv_id()
                && !stats_conn_visible(policy, caller, conv)
            {
                return Err("mesh: no such file");
            }
            Ok(())
        })
        .map_err(|_| "permission denied")
    }

    fn synth_dir_listing(&self, kind: SynthKind) -> Result<Vec<u8>> {
        self.authorize(|policy, caller| {
            let mut listing = Vec::new();
            match kind {
                SynthKind::Net => {
                    if stats_can(policy, caller, "/net/mesh", PermMask::WALK) {
                        emit_mesh_stat(&mut listing, b"mesh", VNET_MESH, QTDIR, 0o555)
                            .map_err(|_| "mesh: stat encoding failed")?;
                    }
                }
                SynthKind::Mesh => {
                    if !stats_can(policy, caller, "/net/mesh", PermMask::READ) {
                        return Err("permission denied");
                    }
                    if stats_can(policy, caller, "/net/mesh/stats", PermMask::WALK) {
                        emit_mesh_stat(&mut listing, b"stats", VNET_STATS, QTFILE, 0o444)
                            .map_err(|_| "mesh: stat encoding failed")?;
                    }
                    if stats_can(policy, caller, "/net/mesh/feedback", PermMask::WALK) {
                        emit_mesh_stat(&mut listing, b"feedback", VNET_FEEDBACK, QTFILE, 0o444)
                            .map_err(|_| "mesh: stat encoding failed")?;
                    }
                    let mut convs: Vec<u32> =
                        stats_row_metadata().into_iter().map(|(conv, _, _)| conv).collect();
                    convs.sort_unstable();
                    for conv in convs {
                        if stats_conn_visible(policy, caller, conv) {
                            let name = format!("{conv}");
                            emit_mesh_stat(
                                &mut listing,
                                name.as_bytes(),
                                VNET_CONN_BASE | u64::from(conv),
                                QTDIR,
                                0o555,
                            )
                            .map_err(|_| "mesh: stat encoding failed")?;
                        }
                    }
                }
                SynthKind::ConnDir(conv) => {
                    if !stats_row_exists(conv) || !stats_conn_visible(policy, caller, conv) {
                        return Err("mesh: no such file");
                    }
                    if !stats_can(policy, caller, &stats_conn_dir_path(conv), PermMask::READ) {
                        return Err("permission denied");
                    }
                    if stats_can(policy, caller, &stats_conn_file_path(conv), PermMask::WALK) {
                        emit_mesh_stat(
                            &mut listing,
                            b"stats",
                            VNET_CONN_STATS_BASE | u64::from(conv),
                            QTFILE,
                            0o444,
                        )
                        .map_err(|_| "mesh: stat encoding failed")?;
                    }
                    if stats_can(
                        policy,
                        caller,
                        &format!("/net/mesh/{conv}/feedback"),
                        PermMask::WALK,
                    ) {
                        emit_mesh_stat(
                            &mut listing,
                            b"feedback",
                            VNET_CONN_FEEDBACK_BASE | u64::from(conv),
                            QTFILE,
                            0o444,
                        )
                        .map_err(|_| "mesh: stat encoding failed")?;
                    }
                }
                _ => return Err("mesh: not a directory"),
            }
            Ok(listing)
        })
    }

    fn synth_open(&mut self, fid: u32, kind: SynthKind, mode: u32, format: OpenFormat) -> Result<()> {
        if let Some(state) = self.synthetic.get(&fid) {
            if state.opened {
                return if state.mode == mode && state.format == format {
                    Ok(())
                } else {
                    Err("mesh: fid already open")
                };
            }
        }
        let access = mode & OMASK;
        if access != OREAD || mode & (OTRUNC | ORCLOSE) != 0 {
            return Err("mesh: synthetic mesh namespace is read-only");
        }
        let is_dir = kind.qid().typ & QTDIR != 0;
        if is_dir && format.is_binary() {
            return Err("mesh: binary format applies to files only");
        }
        if kind.file_kind().is_some_and(|k| k.is_feedback()) && !format.is_binary() {
            return Err("mesh: feedback requires binary open");
        }
        self.synth_open_auth(kind)?;
        let snapshot_token = if let Some(file_kind) = kind.file_kind() {
            let token = self
                .authorize(|policy, caller| {
                    let (policy_seq, rows) = stats_authorized_snapshot(policy, caller, file_kind)?;
                    let row_gen = STATS_ROW_GEN.load(Ordering::Acquire);
                    Ok(stats_snapshot_store(
                        file_kind,
                        policy_seq,
                        row_gen,
                        caller.clone(),
                        rows,
                    ))
                })
                .map_err(|_| "permission denied")?;
            Some(token)
        } else {
            None
        };
        if let Some(state) = self.synthetic.get_mut(&fid) {
            state.opened = true;
            state.mode = mode;
            state.format = format;
            state.snapshot_token = snapshot_token;
        }
        Ok(())
    }

    fn synth_read(&mut self, fid: u32, offset: u64, count: u32) -> Result<Vec<u8>> {
        offset
            .checked_add(count as u64)
            .ok_or("mesh: offset overflow")?;
        let (kind, format, token) = {
            let state = self.synthetic.get(&fid).ok_or("mesh: bad fid")?;
            if !state.opened {
                return Err("mesh: file not open");
            }
            if state.mode & OMASK == OWRITE {
                return Err("mesh: file not open for reading");
            }
            (state.kind, state.format, state.snapshot_token)
        };
        let cap = (count as usize).min(MAX_CHAN_VFS_READ);
        if let Some(file_kind) = kind.file_kind() {
            if file_kind.is_feedback() && !format.is_binary() {
                return Err("mesh: feedback requires binary open");
            }
            let full = self.authorize(|policy, caller| {
                let perms = eval_stats_perms(
                    policy,
                    caller,
                    stats_scope(policy, &kind.policy_path()),
                )
                .ok_or("permission denied")?;
                if !perms.contains(PermMask::READ) {
                    return Err("permission denied");
                }
                let policy_seq = policy.header.policy_seq;
                let (rows, token, refresh) = if offset == 0 {
                    let rows = stats_authorized_rows(policy, caller, file_kind)?;
                    let row_gen = STATS_ROW_GEN.load(Ordering::Acquire);
                    let token = stats_snapshot_store(
                        file_kind,
                        policy_seq,
                        row_gen,
                        caller.clone(),
                        rows.clone(),
                    );
                    (rows, token, true)
                } else {
                    let row_gen = STATS_ROW_GEN.load(Ordering::Acquire);
                    let token = token.ok_or("mesh: stale snapshot")?;
                    let rows = stats_snapshot_lookup(
                        token,
                        file_kind,
                        policy_seq,
                        row_gen,
                        caller.clone(),
                    )?;
                    (rows, token, false)
                };
                let row_gen = STATS_ROW_GEN.load(Ordering::Acquire);
                let (bytes, _) = stats_render_page(
                    file_kind,
                    caller.clone(),
                    policy_seq,
                    row_gen,
                    token,
                    refresh,
                    &rows,
                    offset,
                    cap as u32,
                    format,
                )?;
                Ok((bytes, token))
            })?;
            let (bytes, new_token) = full;
            if let Some(state) = self.synthetic.get_mut(&fid) {
                if offset == 0 {
                    state.snapshot_token = Some(new_token);
                }
            }
            return Ok(bytes);
        }
        let listing = self.synth_dir_listing(kind)?;
        let start = usize::try_from(offset).map_err(|_| "mesh: invalid offset")?.min(listing.len());
        let end = start.saturating_add(cap).min(listing.len());
        Ok(listing[start..end].to_vec())
    }

    fn synth_stat(&self, kind: SynthKind) -> Result<Vec<u8>> {
        self.synth_stat_auth(kind)?;
        let qid = kind.qid();
        let name = kind.name();
        let mut buf = [0u8; 256];
        let typ = if qid.typ & QTDIR != 0 { QTDIR } else { QTFILE };
        let mode = if typ == QTDIR { 0o555 } else { 0o444 };
        let n = write_mesh_stat_record(&mut buf, name.as_bytes(), qid.path, typ, mode, 0)
            .map_err(|_| "mesh: stat encoding failed")? as usize;
        if n > buf.len() {
            return Err("mesh: stat encoding failed");
        }
        Ok(buf[..n].to_vec())
    }

    fn synth_walk(
        &mut self,
        from_fid: u32,
        new_fid: u32,
        name: &[u8],
    ) -> Result<Qid> {
        if !is_valid_component(name) {
            return Err("mesh: bad name");
        }
        if new_fid != from_fid {
            self.reserve_legend(new_fid)?;
        }
        let parent = self.synthetic.get(&from_fid).ok_or("mesh: bad fid")?;
        if parent.kind.qid().typ & QTDIR == 0 {
            return Err("mesh: not a directory");
        }
        let next = match (parent.kind, name) {
            (SynthKind::Net, b"mesh") => SynthKind::Mesh,
            (SynthKind::Mesh, b"stats") => SynthKind::Stats,
            (SynthKind::Mesh, b"feedback") => SynthKind::Feedback,
            (SynthKind::ConnDir(conv), b"stats") => SynthKind::ConnStats(conv),
            (SynthKind::ConnDir(conv), b"feedback") => SynthKind::ConnFeedback(conv),
            (SynthKind::Mesh, raw) => {
                let conv = canonical_u32(raw).ok_or("mesh: no such file")?;
                SynthKind::ConnDir(conv)
            }
            _ => return Err("mesh: no such file"),
        };
        self.synth_walk_auth(next)?;
        let qid = next.qid();
        self.synthetic.insert(
            new_fid,
            SyntheticFid {
                kind: next,
                opened: false,
                mode: 0,
                format: OpenFormat::Ascii,
                snapshot_token: None,
            },
        );
        Ok(qid)
    }

    fn synth_from_abs(&mut self, from_fid: u32, new_fid: u32, abs: &[Vec<u8>]) -> Result<Qid> {
        if new_fid != from_fid {
            self.reserve_legend(new_fid)?;
        }
        let kind = synth_kind_for_abs(abs)?;
        self.synth_walk_auth(kind)?;
        if new_fid == from_fid {
            let _ = self.inner.discard_fid(from_fid);
        }
        let qid = kind.qid();
        self.synthetic.insert(
            new_fid,
            SyntheticFid {
                kind,
                opened: false,
                mode: 0,
                format: OpenFormat::Ascii,
                snapshot_token: None,
            },
        );
        Ok(qid)
    }

    fn fid_abs_components(&self, fid: u32, inner_components: &[Vec<u8>]) -> Vec<Vec<u8>> {
        let _ = fid;
        let mut out = self.inner.export_root_components().to_vec();
        out.extend_from_slice(inner_components);
        out
    }

    fn backend_reserved(&self, fid: u32) -> bool {
        self.inner
            .fid_components(fid)
            .is_some_and(|comps| mesh_prefix_abs(&self.fid_abs_components(fid, comps)))
    }
}

fn canonical_u32(raw: &[u8]) -> Option<u32> {
    let text = core::str::from_utf8(raw).ok()?;
    if text.is_empty() || (text.len() > 1 && text.starts_with('0')) {
        return None;
    }
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let value: u32 = text.parse().ok()?;
    (format!("{value}") == text).then_some(value)
}

fn mesh_prefix_abs(abs: &[Vec<u8>]) -> bool {
    abs.len() >= 2 && abs[0] == b"net" && abs[1] == b"mesh"
}

fn synth_kind_for_abs(abs: &[Vec<u8>]) -> Result<SynthKind> {
    if abs.len() == 1 && abs[0] == b"net" {
        return Ok(SynthKind::Net);
    }
    if !mesh_prefix_abs(abs) {
        return Err("mesh: no such file");
    }
    match abs.len() {
        2 => Ok(SynthKind::Mesh),
        3 if abs[2] == b"stats" => Ok(SynthKind::Stats),
        3 if abs[2] == b"feedback" => Ok(SynthKind::Feedback),
        3 => {
            let conv = canonical_u32(&abs[2]).ok_or("mesh: no such file")?;
            Ok(SynthKind::ConnDir(conv))
        }
        4 if abs[3] == b"stats" => {
            let conv = canonical_u32(&abs[2]).ok_or("mesh: no such file")?;
            Ok(SynthKind::ConnStats(conv))
        }
        4 if abs[3] == b"feedback" => {
            let conv = canonical_u32(&abs[2]).ok_or("mesh: no such file")?;
            Ok(SynthKind::ConnFeedback(conv))
        }
        _ => Err("mesh: no such file"),
    }
}

fn reserved_synthetic_qid_path(path: u64) -> bool {
    matches!(path, VNET_NET | VNET_MESH | VNET_STATS | VNET_FEEDBACK)
        || path & !VNET_CONN_MASK == VNET_CONN_BASE
        || path & !VNET_CONN_MASK == VNET_CONN_STATS_BASE
        || path & !VNET_CONN_MASK == VNET_CONN_FEEDBACK_BASE
}

impl MeshNamespaceVfs {
    pub fn walk_fid_state(&mut self, from_fid: u32, new_fid: u32, name: &[u8]) -> Result<Qid> {
        if !is_valid_component(name) {
            return Err("mesh: bad name");
        }
        if new_fid != from_fid && self.contains_fid(new_fid) {
            return Err("mesh: fid already in use");
        }
        if self.synthetic.contains_key(&from_fid) {
            return self.synth_walk(from_fid, new_fid, name);
        }
        if !self.inner.contains_fid(from_fid) {
            return Err("mesh: bad fid");
        }
        let from_components = self
            .inner
            .fid_components(from_fid)
            .ok_or("mesh: bad fid")?
            .to_vec();
        if self.inner.fid_qid(from_fid).is_some_and(|q| q.typ & QTDIR == 0) {
            return Err("mesh: not a directory");
        }
        let mut abs = self.fid_abs_components(from_fid, &from_components);
        abs.push(name.to_vec());
        if mesh_prefix_abs(&abs) {
            return self.synth_from_abs(from_fid, new_fid, &abs);
        }
        if abs.len() == 1 && abs[0] == b"net" {
            match self.inner.walk_fid_state(from_fid, new_fid, name) {
                Ok(qid) => {
                    if reserved_synthetic_qid_path(qid.path) {
                        let _ = self.inner.discard_fid(new_fid);
                        return Err("mesh: reserved synthetic qid collision");
                    }
                    return Ok(qid);
                }
                Err(err) => {
                    if self.synthetic.contains_key(&new_fid) || self.inner.contains_fid(new_fid) {
                        return Err(err);
                    }
                    self.reserve_legend(new_fid)?;
                    self.synth_walk_auth(SynthKind::Net)?;
                    let kind = SynthKind::Net;
                    let qid = kind.qid();
                    self.synthetic.insert(
                        new_fid,
                        SyntheticFid {
                            kind,
                            opened: false,
                            mode: 0,
                            format: OpenFormat::Ascii,
                            snapshot_token: None,
                        },
                    );
                    return Ok(qid);
                }
            }
        }
        let qid = self.inner.walk_fid_state(from_fid, new_fid, name)?;
        if reserved_synthetic_qid_path(qid.path) {
            let _ = self.inner.discard_fid(new_fid);
            return Err("mesh: reserved synthetic qid collision");
        }
        Ok(qid)
    }

    pub fn clone_fid(&mut self, from_fid: u32, new_fid: u32) -> Result<Qid> {
        if self.contains_fid(new_fid) {
            return Err("mesh: fid already in use");
        }
        if let Some(source) = self.synthetic.get(&from_fid) {
            let copy = SyntheticFid {
                kind: source.kind,
                opened: false,
                mode: 0,
                format: OpenFormat::Ascii,
                snapshot_token: None,
            };
            let qid = copy.kind.qid();
            self.synthetic.insert(new_fid, copy);
            return Ok(qid);
        }
        self.inner.clone_fid(from_fid, new_fid)
    }

    pub fn open_fid_state(&mut self, fid: u32, mode: u32, format: OpenFormat) -> Result<()> {
        if let Some(kind) = self.synthetic.get(&fid).map(|state| state.kind) {
            return self.synth_open(fid, kind, mode, format);
        }
        self.inner.open_fid_state(fid, mode, format)
    }

    pub fn read_fid_state(&mut self, fid: u32, offset: u64, count: u32) -> Result<Vec<u8>> {
        if self.synthetic.contains_key(&fid) {
            return self.synth_read(fid, offset, count);
        }
        self.inner.read_fid_state(fid, offset, count)
    }

    pub fn write_fid_state(&mut self, fid: u32, offset: u64, data: &[u8]) -> Result<u32> {
        if self.synthetic.contains_key(&fid) || self.backend_reserved(fid) {
            return Err("mesh: synthetic mesh namespace is read-only");
        }
        self.inner.write_fid_state(fid, offset, data)
    }

    pub fn create_fid_state(
        &mut self,
        fid: u32,
        name: &[u8],
        mode: u32,
        perm: u32,
        format: OpenFormat,
    ) -> Result<Qid> {
        if !is_valid_component(name) {
            return Err("mesh: bad name");
        }
        if self.synthetic.contains_key(&fid) {
            return Err("mesh: synthetic mesh namespace is read-only");
        }
        let from_components = self
            .inner
            .fid_components(fid)
            .ok_or("mesh: bad fid")?
            .to_vec();
        let mut abs = self.fid_abs_components(fid, &from_components);
        abs.push(name.to_vec());
        if mesh_prefix_abs(&abs) || (abs.len() == 1 && abs[0] == b"net") {
            return Err("mesh: synthetic mesh namespace is read-only");
        }
        self.inner.create_fid_state(fid, name, mode, perm, format)
    }

    pub fn remove_fid_state(&mut self, fid: u32) -> Result<()> {
        if self.synthetic.remove(&fid).is_some() {
            return Err("mesh: synthetic mesh namespace is read-only");
        }
        if self.inner.contains_fid(fid) && self.backend_reserved(fid) {
            self.inner.discard_fid(fid)?;
            return Err("mesh: synthetic mesh namespace is read-only");
        }
        self.inner.remove_fid_state(fid)
    }

    pub fn wstat_fid_state(&mut self, fid: u32, stat: &[u8]) -> Result<()> {
        if self.synthetic.contains_key(&fid) || self.backend_reserved(fid) {
            return Err("mesh: synthetic mesh namespace is read-only");
        }
        self.inner.wstat_fid_state(fid, stat)
    }

    pub fn stat_fid_state(&self, fid: u32) -> Result<Vec<u8>> {
        if let Some(state) = self.synthetic.get(&fid) {
            return self.synth_stat(state.kind);
        }
        self.inner.stat_fid_state(fid)
    }

    pub fn clunk_fid_state(&mut self, fid: u32) -> Result<()> {
        if self.synthetic.remove(&fid).is_some() {
            return Ok(());
        }
        self.inner.clunk_fid_state(fid)
    }

    pub fn sync_fid_state(&mut self, fid: u32, lease_generation: Option<u64>) -> Result<()> {
        if self.synthetic.contains_key(&fid) {
            return Err("mesh: sync unsupported");
        }
        if self.backend_reserved(fid) {
            return Err("mesh: synthetic mesh namespace is read-only");
        }
        self.inner.sync_fid_state(fid, lease_generation)
    }

    pub fn volatility_fid_state(&self, fid: u32) -> VolatilityClass {
        if self.synthetic.contains_key(&fid) {
            return VolatilityClass::Volatile;
        }
        self.inner.volatility_fid_state(fid)
    }

    fn check_fid_qid(&self, fid: u32, qid: &Qid) -> Result<()> {
        if let Some(state) = self.synthetic.get(&fid) {
            return if qid_matches(&state.kind.qid(), qid) {
                Ok(())
            } else {
                Err("mesh: no such qid")
            };
        }
        let inner = self.inner.fid_qid(fid).ok_or("mesh: bad fid")?;
        if qid_matches(&inner, qid) {
            Ok(())
        } else {
            Err("mesh: no such qid")
        }
    }

    fn find_fid_by_qid(&self, qid: &Qid) -> Option<u32> {
        if let Some((fid, _)) = self
            .synthetic
            .iter()
            .find(|(_, state)| qid_matches(&state.kind.qid(), qid))
        {
            return Some(*fid);
        }
        self.inner.find_fid_by_qid(qid)
    }


}

impl MeshNamespaceVfs {
    pub fn attach_fid(&mut self, fid: u32, aname: &[u8]) -> Result<Qid> {
        <Self as ExportVfs>::attach_fid(self, fid, aname)
    }

    pub fn walk_fid(&mut self, fid: u32, from: &Qid, newfid: u32, name: &[u8]) -> Result<Qid> {
        <Self as ExportVfs>::walk_fid(self, fid, from, newfid, name)
    }

    pub fn open_fid(&mut self, fid: u32, qid: &Qid, mode: u8, format: OpenFormat) -> Result<()> {
        <Self as ExportVfs>::open_fid(self, fid, qid, mode, format)
    }

    pub fn read_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        offset: u64,
        count: u32,
        format: OpenFormat,
    ) -> Result<Vec<u8>> {
        <Self as ExportVfs>::read_fid(self, fid, qid, offset, count, format)
    }

    pub fn write_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> Result<u32> {
        <Self as ExportVfs>::write_fid(self, fid, qid, offset, data)
    }

    pub fn stat_fid(&self, fid: u32, qid: &Qid) -> Result<Vec<u8>> {
        <Self as ExportVfs>::stat_fid(self, fid, qid)
    }

    pub fn wstat_fid(&mut self, fid: u32, qid: &Qid, stat: &[u8]) -> Result<()> {
        <Self as ExportVfs>::wstat_fid(self, fid, qid, stat)
    }

    pub fn create_fid(
        &mut self,
        fid: u32,
        from: &Qid,
        name: &[u8],
        perm: u32,
        mode: u8,
        format: OpenFormat,
    ) -> Result<Qid> {
        <Self as ExportVfs>::create_fid(self, fid, from, name, perm, mode, format)
    }

    pub fn rollback_create_fid(
        &mut self,
        fid: u32,
        parent: &Qid,
        name: &[u8],
        qid: &Qid,
    ) -> Result<()> {
        <Self as ExportVfs>::rollback_create_fid(self, fid, parent, name, qid)
    }

    pub fn remove_fid(&mut self, fid: u32, qid: &Qid) -> Result<()> {
        <Self as ExportVfs>::remove_fid(self, fid, qid)
    }

    pub fn clunk_fid(&mut self, fid: u32, qid: &Qid) {
        <Self as ExportVfs>::clunk_fid(self, fid, qid)
    }

    pub fn volatility_fid(&self, fid: u32, qid: &Qid) -> VolatilityClass {
        <Self as ExportVfs>::volatility_fid(self, fid, qid)
    }

    pub fn sync_fid(&mut self, fid: u32, qid: &Qid) -> Result<()> {
        <Self as ExportVfs>::sync_fid(self, fid, qid)
    }

    pub fn sync_fid_fenced(&mut self, fid: u32, qid: &Qid, lease_generation: u64) -> Result<()> {
        <Self as ExportVfs>::sync_fid_fenced(self, fid, qid, lease_generation)
    }

    pub fn object_identity(&self, fid: u32, qid: &Qid) -> ExportObjectId {
        <Self as ExportVfs>::object_identity(self, fid, qid)
    }
}

impl ExportVfs for MeshNamespaceVfs {
    fn root_qid(&self) -> Qid {
        self.inner.root_qid()
    }

    fn walk(&mut self, _from: &Qid, _name: &[u8]) -> core::result::Result<Qid, &'static str> {
        Err("mesh: fid-aware walk required")
    }

    fn open(
        &mut self,
        qid: &Qid,
        mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.open_fid_state(fid, u32::from(mode), format)
    }

    fn read(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.read_fid_state(fid, offset, count)
    }

    fn read_with_format(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
        format: OpenFormat,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        if let Some(state) = self.synthetic.get(&fid) {
            if state.format != format {
                return Err("mesh: open format mismatch");
            }
            return self.read_fid_state(fid, offset, count);
        }
        self.inner.read_fid_with_format_state(fid, offset, count, format)
    }

    fn write(
        &mut self,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.write_fid_state(fid, offset, data)
    }

    fn stat(&self, qid: &Qid) -> core::result::Result<Vec<u8>, &'static str> {
        if let Some(fid) = self.find_fid_by_qid(qid) {
            if let Some(state) = self.synthetic.get(&fid) {
                return self.synth_stat(state.kind);
            }
            return self.inner.stat_fid_state(fid);
        }
        if qid.path == self.inner.root_qid().path {
            return self.inner.stat(qid);
        }
        Err("mesh: no such qid")
    }

    fn wstat(&mut self, qid: &Qid, stat: &[u8]) -> core::result::Result<(), &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.wstat_fid_state(fid, stat)
    }

    fn create(
        &mut self,
        _from: &Qid,
        _name: &[u8],
        _mode: u8,
    ) -> core::result::Result<Qid, &'static str> {
        Err("mesh: fid-aware create required")
    }

    fn remove(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.remove_fid_state(fid)
    }

    fn clunk(&mut self, qid: &Qid) {
        if let Some(fid) = self.find_fid_by_qid(qid) {
            let _ = self.clunk_fid_state(fid);
        }
    }

    fn volatility(&self, qid: &Qid) -> VolatilityClass {
        if let Some(fid) = self.find_fid_by_qid(qid) {
            if self.synthetic.contains_key(&fid) {
                return VolatilityClass::Volatile;
            }
            return self.inner.volatility_fid_state(fid);
        }
        if SynthKind::from_qid_path(qid.path).is_some() {
            return VolatilityClass::Volatile;
        }
        self.inner.volatility(qid)
    }

    fn sync(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.sync_fid_state(fid, None)
    }

    fn sync_fenced(
        &mut self,
        qid: &Qid,
        lease_generation: u64,
    ) -> core::result::Result<(), &'static str> {
        let fid = self.find_fid_by_qid(qid).ok_or("mesh: no such qid")?;
        self.sync_fid_state(fid, Some(lease_generation))
    }

    fn attach_fid(&mut self, fid: u32, aname: &[u8]) -> core::result::Result<Qid, &'static str> {
        if !aname.is_empty() {
            return Err("mesh: attach aname must be empty");
        }
        let qid = self.inner.attach_fid_state(fid)?;
        if reserved_synthetic_qid_path(qid.path) {
            let _ = self.inner.clunk_fid_state(fid);
            return Err("mesh: reserved synthetic qid collision");
        }
        Ok(qid)
    }

    /// The session's clone reaches the projection here: a backend fid
    /// clones to a backend fid, a synthetic one to a synthetic one.
    fn clone_fid(
        &mut self,
        from_fid: u32,
        new_fid: u32,
        qid: &Qid,
    ) -> core::result::Result<Qid, &'static str> {
        self.check_fid_qid(from_fid, qid)?;
        self.clone_fid(from_fid, new_fid)
    }

    fn walk_fid(
        &mut self,
        fid: u32,
        from: &Qid,
        newfid: u32,
        name: &[u8],
    ) -> core::result::Result<Qid, &'static str> {
        self.check_fid_qid(fid, from)?;
        self.walk_fid_state(fid, newfid, name)
    }

    fn open_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        self.check_fid_qid(fid, qid)?;
        self.open_fid_state(fid, u32::from(mode), format)
    }

    fn read_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        offset: u64,
        count: u32,
        format: OpenFormat,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.check_fid_qid(fid, qid)?;
        let latched = if let Some(state) = self.synthetic.get(&fid) {
            state.format
        } else {
            self.inner.fid_format(fid).ok_or("mesh: bad fid")?
        };
        if latched != format {
            return Err("mesh: open format mismatch");
        }
        self.read_fid_state(fid, offset, count)
    }

    fn write_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        self.check_fid_qid(fid, qid)?;
        self.write_fid_state(fid, offset, data)
    }

    fn stat_fid(
        &self,
        fid: u32,
        qid: &Qid,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.check_fid_qid(fid, qid)?;
        self.stat_fid_state(fid)
    }

    fn wstat_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        stat: &[u8],
    ) -> core::result::Result<(), &'static str> {
        self.check_fid_qid(fid, qid)?;
        self.wstat_fid_state(fid, stat)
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
        self.check_fid_qid(fid, from)?;
        self.create_fid_state(fid, name, u32::from(mode), perm, format)
    }

    fn rollback_create_fid(
        &mut self,
        fid: u32,
        _parent: &Qid,
        _name: &[u8],
        qid: &Qid,
    ) -> core::result::Result<(), &'static str> {
        if self.synthetic.contains_key(&fid) {
            return Err("mesh: synthetic mesh namespace is read-only");
        }
        if self.inner.fids.get(&fid).is_some_and(|state| qid_matches(&state.chan.qid, qid)) {
            return self.inner.remove_fid_state(fid);
        }
        let other = self
            .inner
            .fids
            .iter()
            .find(|(_, state)| qid_matches(&state.chan.qid, qid))
            .map(|(fid, _)| *fid);
        match other {
            Some(other) => self.inner.remove_fid_state(other),
            None => Err("mesh: rollback target not found"),
        }
    }

    fn remove_fid(&mut self, fid: u32, qid: &Qid) -> core::result::Result<(), &'static str> {
        self.check_fid_qid(fid, qid)?;
        self.remove_fid_state(fid)
    }

    fn clunk_fid(&mut self, fid: u32, qid: &Qid) {
        if self.check_fid_qid(fid, qid).is_ok() || self.contains_fid(fid) {
            let _ = self.clunk_fid_state(fid);
        }
    }

    fn volatility_fid(&self, fid: u32, qid: &Qid) -> VolatilityClass {
        if self.synthetic.contains_key(&fid) {
            return VolatilityClass::Volatile;
        }
        if self.inner.contains_fid(fid) {
            return self.inner.volatility_fid_state(fid);
        }
        let _ = qid;
        VolatilityClass::Volatile
    }

    fn sync_fid(&mut self, fid: u32, qid: &Qid) -> core::result::Result<(), &'static str> {
        self.check_fid_qid(fid, qid)?;
        self.sync_fid_state(fid, None)
    }

    fn sync_fid_fenced(
        &mut self,
        fid: u32,
        qid: &Qid,
        lease_generation: u64,
    ) -> core::result::Result<(), &'static str> {
        self.check_fid_qid(fid, qid)?;
        self.sync_fid_state(fid, Some(lease_generation))
    }

    fn object_identity(&self, fid: u32, qid: &Qid) -> ExportObjectId {
        if self.synthetic.contains_key(&fid) {
            return ExportObjectId::new(crate::dat::DEV_MESH as u32, 0, qid.path);
        }
        if let Some(state) = self.inner.fids.get(&fid) {
            return ExportObjectId::new(
                state.chan.dev as u32,
                state.chan.devno,
                state.chan.qid.path,
            );
        }
        ExportObjectId::from_qid(qid)
    }

    fn reserve_create(
        &mut self,
        parent_fid: u32,
        _parent: &Qid,
        name: &[u8],
    ) -> core::result::Result<(), &'static str> {
        if self.synthetic.contains_key(&parent_fid) {
            return Err("mesh: synthetic mesh namespace is read-only");
        }
        if let Some(comps) = self.inner.fid_components(parent_fid) {
            let mut abs = self.fid_abs_components(parent_fid, comps);
            abs.push(name.to_vec());
            if mesh_prefix_abs(&abs) || (abs.len() == 1 && abs[0] == b"net") {
                return Err("mesh: synthetic mesh namespace is read-only");
            }
        }
        Ok(())
    }

    fn release_create_reservation(&mut self, _parent_fid: u32, _parent: &Qid, _name: &[u8]) {}

    fn reserve_open(
        &mut self,
        fid: u32,
        _qid: &Qid,
        write: bool,
    ) -> core::result::Result<(), &'static str> {
        if self.synthetic.contains_key(&fid) && write {
            return Err("mesh: synthetic mesh namespace is read-only");
        }
        if self.backend_reserved(fid) && write {
            return Err("mesh: synthetic mesh namespace is read-only");
        }
        Ok(())
    }

    fn release_open_reservation(&mut self, _fid: u32, _qid: &Qid) {}

    fn on_lease_fence_fid(
        &mut self,
        _fid: u32,
        _qid: &Qid,
        _fence: crate::chan::tlv::LeaseFence,
    ) {
    }
}

/// Test-only in-memory storage backend (`#x`) for FID/union/MCREATE tests.
/// Compiled only for `port` unit tests and never part of the production
/// export allowlist, the kernel device table, or deployment builds.
#[cfg(test)]
pub(crate) mod test_export_device {
    use super::*;
    use crate::dat::{Chan, Qid, QTDIR, QTFILE, StatWriter};
    use std::collections::BTreeMap;
    use std::sync::{Mutex, OnceLock};

    pub(crate) const DEV: usize = 250;
    pub(crate) const SPEC: &[u8] = b"#x";
    const ROOT_QID: u64 = 1;
    const KEEP_QID: u64 = 2;
    const KEEP_NAME: &[u8] = b"keep";
    const KEEP_CONTENT: &[u8] = b"test-keep";

    #[derive(Default, Clone, Copy, Debug, Eq, PartialEq)]
    pub(crate) struct Ops {
        pub attach: usize,
        pub walk: usize,
        pub open: usize,
        pub read: usize,
        pub write: usize,
        pub create: usize,
        pub remove: usize,
        pub stat: usize,
        pub close: usize,
    }

    struct Node {
        name: Vec<u8>,
        qid: u64,
        typ: u8,
        mode: u32,
        parent: Option<u64>,
        content: Vec<u8>,
        children: BTreeMap<Vec<u8>, u64>,
    }

    struct Tree {
        nodes: BTreeMap<u64, Node>,
        next_qid: u64,
    }

    struct State {
        next_devno: u32,
        trees: BTreeMap<u32, Tree>,
    }

    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    static OPS: OnceLock<Mutex<Ops>> = OnceLock::new();

    fn state() -> &'static Mutex<State> {
        STATE.get_or_init(|| {
            Mutex::new(State { next_devno: 1, trees: BTreeMap::new() })
        })
    }

    fn ops_lock() -> &'static Mutex<Ops> {
        OPS.get_or_init(|| Mutex::new(Ops::default()))
    }

    fn bump(f: impl FnOnce(&mut Ops)) {
        let mut ops = ops_lock().lock().unwrap_or_else(|p| p.into_inner());
        f(&mut ops);
    }

    pub(crate) fn reset_ops() {
        *ops_lock().lock().unwrap_or_else(|p| p.into_inner()) = Ops::default();
    }

    pub(crate) fn ops() -> Ops {
        *ops_lock().lock().unwrap_or_else(|p| p.into_inner())
    }

    fn tree_mut(state: &mut State, devno: u32) -> Result<&mut Tree> {
        state.trees.get_mut(&devno).ok_or("test export: bad device instance")
    }

    fn tree(state: &State, devno: u32) -> Result<&Tree> {
        state.trees.get(&devno).ok_or("test export: bad device instance")
    }

    fn node<'a>(tree: &'a Tree, qid: &Qid) -> Result<&'a Node> {
        tree.nodes.get(&qid.path).ok_or("test export: bad qid")
    }

    fn node_mut<'a>(tree: &'a mut Tree, qid: &Qid) -> Result<&'a mut Node> {
        tree.nodes.get_mut(&qid.path).ok_or("test export: bad qid")
    }

    fn chan_for(tree: &Tree, devno: u32, qid: u64, mode: u32, path: Vec<u8>) -> Chan {
        let typ = tree.nodes.get(&qid).map_or(QTFILE, |n| n.typ);
        let mut c = Chan::new(DEV, Qid { path: qid, vers: 0, typ }, mode);
        c.devno = devno;
        c.path = path;
        c
    }

    pub(crate) fn attach(spec: &[u8]) -> Result<Chan> {
        if !spec.is_empty() {
            return Err("test export: bad attach spec");
        }
        bump(|o| o.attach += 1);
        let mut state = state().lock().unwrap_or_else(|p| p.into_inner());
        let devno = state.next_devno;
        state.next_devno = state.next_devno.wrapping_add(1);
        let mut nodes = BTreeMap::new();
        nodes.insert(
            ROOT_QID,
            Node {
                name: b"#x".to_vec(),
                qid: ROOT_QID,
                typ: QTDIR,
                mode: 0x8000_0000 | 0o777,
                parent: None,
                content: Vec::new(),
                children: BTreeMap::new(),
            },
        );
        nodes.insert(
            KEEP_QID,
            Node {
                name: KEEP_NAME.to_vec(),
                qid: KEEP_QID,
                typ: QTFILE,
                mode: 0o600,
                parent: Some(ROOT_QID),
                content: KEEP_CONTENT.to_vec(),
                children: BTreeMap::new(),
            },
        );
        if let Some(root) = nodes.get_mut(&ROOT_QID) {
            root.children.insert(KEEP_NAME.to_vec(), KEEP_QID);
        }
        let tree = Tree { nodes, next_qid: KEEP_QID + 1 };
        state.trees.insert(devno, tree);
        Ok(chan_for(&state.trees[&devno], devno, ROOT_QID, 0, SPEC.to_vec()))
    }

    pub(crate) fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
        bump(|o| o.walk += 1);
        let state = state().lock().unwrap_or_else(|p| p.into_inner());
        let tree = tree(&state, c.devno)?;
        let parent = node(tree, &c.qid)?;
        if parent.typ & QTDIR == 0 {
            return Err("test export: not a directory");
        }
        let child = *parent.children.get(name).ok_or("test export: name not found")?;
        let mut path = c.path.clone();
        if path != SPEC {
            path.push(b'/');
        }
        path.extend_from_slice(name);
        Ok(chan_for(tree, c.devno, child, 0, path))
    }

    pub(crate) fn open(c: &Chan, mode: u32) -> Result<Chan> {
        bump(|o| o.open += 1);
        let mut_state = state();
        let mut state = mut_state.lock().unwrap_or_else(|p| p.into_inner());
        let tree = tree_mut(&mut state, c.devno)?;
        let access = mode & crate::dat::OMASK;
        let is_dir = {
            let n = node(tree, &c.qid)?;
            if n.typ & QTDIR != 0 {
                if access != crate::dat::OREAD {
                    return Err("test export: directory opens OREAD only");
                }
                true
            } else {
                false
            }
        };
        if !is_dir && mode & crate::dat::OTRUNC != 0 {
            node_mut(tree, &c.qid)?.content.clear();
        }
        Ok(chan_for(tree, c.devno, c.qid.path, access, c.path.clone()))
    }

    fn write_entry(out: &mut Vec<u8>, devno: u32, n: &Node) -> Result<()> {
        let name = if n.parent.is_none() { b"#x".as_slice() } else { &n.name };
        let start = out.len();
        let need = 41 + (2 + name.len()) + 3 * (2 + 4);
        out.resize(start + need, 0);
        let used = {
            let mut w = StatWriter::new(&mut out[start..]);
            w.u8(0);
            w.u8(0);
            w.u32(DEV as u32);
            w.u8(n.typ);
            w.u32(0);
            w.u64(n.qid);
            w.u32(n.mode);
            w.u32(0);
            w.u32(0);
            w.u64(n.content.len() as u64);
            w.string(name);
            w.string(b"test");
            w.string(b"test");
            w.string(b"test");
            w.finish()
        };
        out.truncate(start + used as usize);
        let _ = devno;
        Ok(())
    }

    pub(crate) fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
        bump(|o| o.read += 1);
        let state = state().lock().unwrap_or_else(|p| p.into_inner());
        let tree = tree(&state, c.devno)?;
        let n = node(tree, &c.qid)?;
        if n.typ & QTDIR != 0 {
            let mut listing = Vec::new();
            for (_, child) in &n.children {
                let child = tree.nodes.get(child).ok_or("test export: bad child")?;
                write_entry(&mut listing, c.devno, child)?;
            }
            let off = if offset == u64::MAX { c.offset } else { offset };
            let start = (off as usize).min(listing.len());
            let take = (listing.len() - start).min(buf.len());
            buf[..take].copy_from_slice(&listing[start..start + take]);
            if offset == u64::MAX {
                drop(state);
                c.offset = c.offset.saturating_add(take as u64);
            }
            Ok(take as u64)
        } else {
            let off = if offset == u64::MAX { c.offset } else { offset };
            let start = (off as usize).min(n.content.len());
            let take = (n.content.len() - start).min(buf.len());
            buf[..take].copy_from_slice(&n.content[start..start + take]);
            if offset == u64::MAX {
                drop(state);
                c.offset = c.offset.saturating_add(take as u64);
            }
            Ok(take as u64)
        }
    }

    pub(crate) fn write(c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64> {
        bump(|o| o.write += 1);
        let access = c.mode & crate::dat::OMASK;
        if access == crate::dat::OREAD {
            return Err("test export: not open for writing");
        }
        let state = state();
        let mut state = state.lock().unwrap_or_else(|p| p.into_inner());
        let tree = tree_mut(&mut state, c.devno)?;
        let n = node_mut(tree, &c.qid)?;
        if n.typ & QTDIR != 0 {
            return Err("test export: write of a directory");
        }
        let off = if offset == u64::MAX { c.offset } else { offset };
        let off = usize::try_from(off).map_err(|_| "test export: offset overflow")?;
        let end = off.checked_add(buf.len()).ok_or("test export: offset overflow")?;
        if end > 64 * 1024 {
            return Err("test export: file too large");
        }
        if n.content.len() < end {
            n.content.resize(end, 0);
        }
        n.content[off..end].copy_from_slice(buf);
        if offset == u64::MAX {
            drop(state);
            c.offset = c.offset.saturating_add(buf.len() as u64);
        }
        Ok(buf.len() as u64)
    }

    pub(crate) fn create(c: &Chan, name: &[u8], mode: u32, perm: u32) -> Result<Chan> {
        bump(|o| o.create += 1);
        if !is_valid_component(name) {
            return Err("test export: bad name");
        }
        let mut state = state().lock().unwrap_or_else(|p| p.into_inner());
        let tree = tree_mut(&mut state, c.devno)?;
        let parent_qid = c.qid.path;
        let parent = node(tree, &c.qid)?;
        if parent.typ & QTDIR == 0 {
            return Err("test export: not a directory");
        }
        if parent.children.contains_key(name) {
            return Err("test export: name exists");
        }
        let qid = tree.next_qid;
        tree.next_qid += 1;
        let is_dir = perm & 0x8000_0000 != 0;
        let typ = if is_dir { QTDIR } else { QTFILE };
        let node_mode = (perm & 0o7777) | if is_dir { 0x8000_0000 } else { 0 };
        let node = Node {
            name: name.to_vec(),
            qid,
            typ,
            mode: node_mode,
            parent: Some(parent_qid),
            content: Vec::new(),
            children: BTreeMap::new(),
        };
        tree.nodes.insert(qid, node);
        if let Some(parent) = tree.nodes.get_mut(&parent_qid) {
            parent.children.insert(name.to_vec(), qid);
        }
        let mut path = c.path.clone();
        if path != SPEC {
            path.push(b'/');
        }
        path.extend_from_slice(name);
        let access = mode & crate::dat::OMASK;
        Ok(chan_for(&state.trees[&c.devno], c.devno, qid, access, path))
    }

    pub(crate) fn remove(c: &Chan) -> Result<()> {
        bump(|o| o.remove += 1);
        let mut state = state().lock().unwrap_or_else(|p| p.into_inner());
        let tree = tree_mut(&mut state, c.devno)?;
        let n = node(tree, &c.qid)?;
        let parent_qid = n.parent.ok_or("test export: cannot remove root")?;
        if n.typ & QTDIR != 0 && !n.children.is_empty() {
            return Err("test export: directory not empty");
        }
        let name = n.name.clone();
        tree.nodes.remove(&c.qid.path);
        if let Some(parent) = tree.nodes.get_mut(&parent_qid) {
            parent.children.remove(&name);
        }
        Ok(())
    }

    pub(crate) fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
        bump(|o| o.stat += 1);
        let state = state().lock().unwrap_or_else(|p| p.into_inner());
        let tree = tree(&state, c.devno)?;
        let n = node(tree, &c.qid)?;
        let mut out = Vec::new();
        write_entry(&mut out, c.devno, n)?;
        if sb.len() < out.len() {
            return Err("test export: stat buffer too small");
        }
        sb[..out.len()].copy_from_slice(&out);
        Ok(out.len() as u64)
    }

    pub(crate) fn close(_c: &Chan) {
        bump(|o| o.close += 1);
    }
}

#[cfg(test)]
mod tests {
    use super::super::certified::{ExportMode, NamespaceBlueprint, NamespaceMount, TelemetryMode};
    use super::*;
    use crate::devmnt::{Mnt, MntIo};
    use alloc::collections::VecDeque;
    use crypto::identity::{IssuerId, Uid};
    use ds::idset64::IdSet64;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
    use std::sync::{Arc as StdArc, Mutex};

    const CONS_CONTENT: &[u8] = b"devroot's cons file\n";
    const KMSG_CONTENT: &[u8] = b"devroot's kmsg file\n";

    // Shared devroot image identical to namec_tests' image so concurrent
    // lib tests never disagree on the mounted tree.
    const BSIZE: usize = 512;
    const HEADER_SIZE: usize = 44;
    const TRAILER_SIZE: usize = 28;
    const BLOCK_HDR: usize = 12;
    const HEADER_MAGIC: u32 = 0x529AB12B;
    const BLOCK_MAGIC: u32 = 0x198A1CBF;
    const TRAILER_MAGIC: u32 = 0x6B46E688;
    const TYPE_DIR: u8 = 0;
    const TYPE_DATA: u8 = 1;
    const TYPE_PTR: u8 = 2;
    const ENC_NO: u8 = 0;
    const DMDIR: u32 = 0x8000_0000;

    fn adler32_seed0(buf: &[u8]) -> u32 {
        let mut s1 = 0u32;
        let mut s2 = 0u32;
        for &b in buf {
            s1 = (s1 + u32::from(b)) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        (s2 << 16) | s1
    }

    fn be16put(buf: &mut [u8], off: usize, v: u16) {
        buf[off..off + 2].copy_from_slice(&v.to_be_bytes());
    }

    fn be32put(buf: &mut [u8], off: usize, v: u32) {
        buf[off..off + 4].copy_from_slice(&v.to_be_bytes());
    }

    struct ImageBuilder {
        img: Vec<u8>,
    }

    impl ImageBuilder {
        fn new(label: &str) -> Self {
            let mut img = vec![0u8; HEADER_SIZE];
            be32put(&mut img, 0, HEADER_MAGIC);
            be16put(&mut img, 4, 1);
            be16put(&mut img, 6, BSIZE as u16);
            img[12..12 + label.len()].copy_from_slice(label.as_bytes());
            Self { img }
        }

        fn add_block(&mut self, typ: u8, payload: &[u8]) -> u32 {
            let off = self.img.len() as u32;
            let mut full = vec![0u8; BSIZE];
            full[..payload.len()].copy_from_slice(payload);
            let mut hdr = [0u8; BLOCK_HDR];
            be32put(&mut hdr, 0, BLOCK_MAGIC);
            be16put(&mut hdr, 4, BSIZE as u16);
            hdr[6] = typ;
            hdr[7] = ENC_NO;
            be32put(&mut hdr, 8, adler32_seed0(&full));
            self.img.extend_from_slice(&hdr);
            self.img.extend_from_slice(&full);
            off
        }

        fn finish(mut self, root_off: u32) -> Vec<u8> {
            let mut t = [0u8; TRAILER_SIZE];
            be32put(&mut t, 0, TRAILER_MAGIC);
            be32put(&mut t, 4, root_off);
            self.img.extend_from_slice(&t);
            self.img
        }
    }

    fn put_dir_entry(
        payload: &mut [u8],
        p: usize,
        qid: u32,
        mode: u32,
        length: u32,
        offset: u32,
        name: &[u8],
    ) -> usize {
        let uid = b"glenda";
        let gid = b"glenda";
        let size = 28 + name.len() + uid.len() + gid.len();
        be16put(payload, p, size as u16);
        be32put(payload, p + 2, qid);
        be32put(payload, p + 6, mode);
        be32put(payload, p + 10, 0);
        be32put(payload, p + 14, length);
        be32put(payload, p + 18, offset);
        let mut q = p + 22;
        for s in [name, uid.as_slice(), gid.as_slice()] {
            be16put(payload, q, (s.len() + 2) as u16);
            payload[q + 2..q + 2 + s.len()].copy_from_slice(s);
            q += 2 + s.len();
        }
        size
    }

    fn put_ptr_block(payload: &mut [u8], offs: &[u32]) {
        for (i, &o) in offs.iter().enumerate() {
            be32put(payload, i * 4, o);
        }
    }

    enum Node {
        File(&'static str, &'static [u8]),
        Dir(&'static str, &'static [Node]),
    }

    fn emit(b: &mut ImageBuilder, node: &Node, qid: &mut u32) -> (u32, u32, u32, u32, &'static str) {
        *qid += 1;
        let my_qid = *qid;
        match node {
            Node::File(name, content) => {
                let data_off = b.add_block(TYPE_DATA, content);
                let mut ptr = vec![0u8; BSIZE];
                put_ptr_block(&mut ptr, &[data_off]);
                let ptr_off = b.add_block(TYPE_PTR, &ptr);
                (my_qid, 0o644, content.len() as u32, ptr_off, name)
            }
            Node::Dir(name, children) => {
                let mut ents = vec![0u8; BSIZE];
                let mut p = 0;
                for child in children.iter() {
                    let (cqid, cmode, clen, coff, cname) = emit(b, child, qid);
                    p += put_dir_entry(&mut ents, p, cqid, cmode, clen, coff, cname.as_bytes());
                }
                let ents_off = b.add_block(TYPE_DIR, &ents);
                let mut ptr = vec![0u8; BSIZE];
                put_ptr_block(&mut ptr, &[ents_off]);
                let ptr_off = b.add_block(TYPE_PTR, &ptr);
                (my_qid, DMDIR | 0o755, 0, ptr_off, name)
            }
        }
    }

    static TREE: &[Node] =
        &[Node::Dir("dev", &[Node::File("cons", CONS_CONTENT), Node::File("kmsg", KMSG_CONTENT)])];
    static TEST_IMG: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();

    fn image() -> &'static [u8] {
        TEST_IMG.get_or_init(|| {
            let mut b = ImageBuilder::new("namec45-test");
            let mut qid = 1u32;
            let root = Node::Dir("root", TREE);
            let (rqid, rmode, rlen, roff, rname) = emit(&mut b, &root, &mut qid);
            let mut rootblk = vec![0u8; BSIZE];
            put_dir_entry(&mut rootblk, 0, rqid, rmode, rlen, roff, rname.as_bytes());
            let root_off = b.add_block(TYPE_DIR, &rootblk);
            b.finish(root_off)
        })
    }

    fn devroot_slash() -> Chan {
        crate::devroot::mount_initrd(image()).expect("mount_initrd");
        crate::devroot::root().expect("root mounted").attach_root().expect("attach root")
    }

    fn export_config(
        user: &str,
        root: &str,
        mode: ExportMode,
        telemetry: TelemetryMode,
    ) -> ExportConfig {
        ExportConfig {
            port: 564,
            profile: alloc::string::String::from("profile"),
            rpc_path: alloc::string::String::from("/mnt/factotum/rpc"),
            user: alloc::string::String::from(user),
            uid: Uid::new(1001).unwrap(),
            epoch_floor: 7,
            publication_dir: alloc::string::String::from("/var/lib/mesh/pub"),
            receipt: alloc::string::String::from("/var/lib/mesh/receipt"),
            witness_pubkey_file: alloc::string::String::from("/var/lib/mesh/witness"),
            root: alloc::string::String::from(root),
            mode,
            telemetry,
            quota: None,
        }
    }

    fn mount(record: &crate::pgrp::DetailedMountRecord) -> NamespaceMount {
        NamespaceMount {
            mount_id: record.mount_id,
            mount_point: record.mount_point.clone(),
            flags: record.flags,
            kind: record.kind,
            spec: record.spec.clone(),
            aname: record.aname.clone(),
        }
    }

    fn blueprint_from(
        pg: &Lock<Pgrp>,
        slash: &[u8],
        dot: &[u8],
    ) -> NamespaceBlueprint {
        let node = LockNode::new();
        let guard = pg.lock(&node);
        NamespaceBlueprint {
            slash: slash.to_vec(),
            dot: dot.to_vec(),
            mounts: guard.detailed_mount_snapshot().iter().map(mount).collect(),
        }
    }

    fn bind_source(
        pg: &Lock<Pgrp>,
        slash: &Chan,
        src: &[u8],
        target: &[u8],
        flag: u32,
    ) -> Result<()> {
        let s = crate::namec::namec(src, slash, slash, pg, NamecMode::BindSource)
            .map_err(|_| DENIED)?;
        let t = crate::namec::namec(target, slash, slash, pg, NamecMode::MountTarget)
            .map_err(|_| DENIED)?;
        let result = {
            let node = LockNode::new();
            let mut guard = pg.lock(&node);
            guard.bind_reclaim(s, &t, flag)
        };
        crate::namec::close_chan(&t);
        match result {
            Ok((_, evicted)) => {
                for c in evicted {
                    crate::namec::close_chan(&c);
                }
                Ok(())
            }
            Err((err, failed)) => {
                crate::namec::close_chan(&failed);
                Err(err)
            }
        }
    }

    fn test_vfs(writable: bool) -> ChanVfs {
        let root = test_export_device::attach(b"").expect("test backend attach");
        ChanVfs::standalone(root, writable).expect("test ChanVfs")
    }

    #[test]
    fn blueprint_rejects_malformed_paths_flags_and_unproven_mounts() {
        let base = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/".to_vec(),
            mounts: Vec::new(),
        };
        validate_blueprint(&base).expect("empty blueprint");

        for bad_slash in [&b"relative"[..], b"/a/..", b"/a//b"] {
            let bp = NamespaceBlueprint {
                slash: bad_slash.to_vec(),
                dot: b"/".to_vec(),
                mounts: Vec::new(),
            };
            assert!(validate_blueprint(&bp).is_err(), "slash {:?}", bad_slash);
        }
        for bad_dot in [&b"relative"[..], b"/a/.", b"/a/../b"] {
            let bp = NamespaceBlueprint {
                slash: b"/".to_vec(),
                dot: bad_dot.to_vec(),
                mounts: Vec::new(),
            };
            assert!(validate_blueprint(&bp).is_err(), "dot {:?}", bad_dot);
        }

        let m = |id, point: &[u8], flags, kind, spec: &[u8]| NamespaceMount {
            mount_id: id,
            mount_point: point.to_vec(),
            flags,
            kind,
            spec: spec.to_vec(),
            aname: Vec::new(),
        };
        let valid_local = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/".to_vec(),
            mounts: vec![m(1, b"/dev", MREPL as u16, MountRecordKind::LocalBind, b"/dev/cons")],
        };
        validate_blueprint(&valid_local).expect("valid local mount");
        for spec in [&b"#S"[..], b"#S/sdF0", b"#S/sdF0/data"] {
            let bp = NamespaceBlueprint {
                slash: b"/".to_vec(),
                dot: b"/".to_vec(),
                mounts: vec![m(1, b"/dev", MREPL as u16, MountRecordKind::DevAttach, spec)],
            };
            validate_blueprint(&bp).expect("storage device allowed");
        }
        for spec in [&b"#s/boot"[..], b"/srv/boot"] {
            let bp = NamespaceBlueprint {
                slash: b"/".to_vec(),
                dot: b"/".to_vec(),
                mounts: vec![m(1, b"/mnt", MREPL as u16, MountRecordKind::Remote9p, spec)],
            };
            validate_blueprint(&bp).expect("posted service syntax allowed");
        }
        for spec in [
            &b"#e"[..], b"#s", b"#c", b"#p", b"#|", b"#I", b"#m", b"#M", b"#d", b"#r",
            b"#D", b"#l", b"#G", b"#i", b"#A", b"#P", b"#V", b"#F", b"#z", b"#SsdF0",
            b"#S/../x", b"#S/a//b", b"#S/",
        ] {
            let bp = NamespaceBlueprint {
                slash: b"/".to_vec(),
                dot: b"/".to_vec(),
                mounts: vec![m(1, b"/dev", MREPL as u16, MountRecordKind::DevAttach, spec)],
            };
            assert!(validate_blueprint(&bp).is_err(), "accepted denied device {spec:?}");
        }
        let bad_cases = [
            m(0, b"/dev", MREPL as u16, MountRecordKind::DevAttach, b"#S"),
            m(1, b"/dev", MREPL as u16, MountRecordKind::LocalBind, b"relative"),
            m(1, b"/dev", MREPL as u16, MountRecordKind::LocalBind, b"/dev/../x"),
            m(1, b"/dev", MREPL as u16, MountRecordKind::LocalBind, b"#s"),
            m(1, b"/dev", MREPL as u16, MountRecordKind::Remote9p, b"#I/tcp/0/data"),
            m(1, b"/a//b", MREPL as u16, MountRecordKind::DevAttach, b"#S"),
            m(1, b"relative", MREPL as u16, MountRecordKind::DevAttach, b"#S"),
        ];
        for (i, mount) in bad_cases.into_iter().enumerate() {
            let bp = NamespaceBlueprint {
                slash: b"/".to_vec(),
                dot: b"/".to_vec(),
                mounts: vec![mount],
            };
            assert!(validate_blueprint(&bp).is_err(), "bad blueprint case {i}");
        }
        let duplicate_ids = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/".to_vec(),
            mounts: vec![
                m(1, b"/dev", MREPL as u16, MountRecordKind::LocalBind, b"/dev/cons"),
                m(1, b"/dev", MREPL as u16, MountRecordKind::LocalBind, b"/dev/cons"),
            ],
        };
        assert!(validate_blueprint(&duplicate_ids).is_err());
        let unknown_flags = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/".to_vec(),
            mounts: vec![m(1, b"/dev", 0x40, MountRecordKind::LocalBind, b"/dev/cons")],
        };
        assert!(validate_blueprint(&unknown_flags).is_err());
        let bad_order = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/".to_vec(),
            mounts: vec![m(1, b"/dev", 3, MountRecordKind::LocalBind, b"/dev/cons")],
        };
        assert!(validate_blueprint(&bad_order).is_err());
    }

    #[test]
    fn blueprint_reconstructs_union_bind_device_under_mapped_user_and_isolates_live_changes() {
        let _seam = crate::devcons::tests::seam_guard();
        crate::devcons::tests::install_user_hooks_once();
        crate::devcons::tests::set_stub_user(b"bob");

        let slash = devroot_slash();
        let dot = slash.dup();
        let pg = Lock::new("chan-vfs-blueprint-test", Pgrp::new());
        // Local file bind: /dev/cons replaces /dev/kmsg.
        bind_source(&pg, &slash, b"/dev/cons", b"/dev/kmsg", MREPL).expect("local bind");
        // Test-only storage attach union over /dev: #x first, then the
        // underlying devroot directory.
        bind_source(&pg, &slash, b"#x", b"/dev", MBEFORE | MCREATE).expect("device union");
        let blueprint = blueprint_from(&pg, b"/", b"/dev");
        validate_blueprint(&blueprint).expect("captured blueprint valid");

        // Live namespace changes after capture must not alter the snapshot.
        bind_source(&pg, &slash, b"/", b"/dev", MAFTER).expect("live bind");
        let target = crate::namec::namec(b"/dev", &slash, &slash, &pg, NamecMode::MountTarget)
            .expect("target");
        let evicted = {
            let node = LockNode::new();
            let mut guard = pg.lock(&node);
            guard.unmount(&target, None, None).expect("unmount live")
        };
        for c in evicted {
            crate::namec::close_chan(&c);
        }
        crate::namec::close_chan(&target);

        let config = export_config("alice", "/", ExportMode::ReadOnly, TelemetryMode::None);
        let mut vfs = reconstruct_chan_vfs(&config, &blueprint).expect("reconstruct vfs");
        assert_eq!(crate::devcons::current_user().expect("user"), b"alice");
        let root = vfs.attach_fid(1, b"").expect("attach");
        let dev = vfs.walk_fid(1, &root, 2, b"dev").expect("walk dev");
        let keep = vfs.walk_fid(2, &dev, 3, b"keep").expect("walk test backend file");
        vfs.open_fid(3, &keep, OREAD as u8, OpenFormat::Ascii).expect("open keep");
        assert_eq!(vfs.read_fid(3, &keep, 0, 64, OpenFormat::Ascii).expect("read keep"), b"test-keep");
        let kmsg = vfs.walk_fid(2, &dev, 4, b"cons").expect("walk underlying cons");
        vfs.open_fid(4, &kmsg, OREAD as u8, OpenFormat::Ascii).expect("open cons");
        let data = vfs.read_fid(4, &kmsg, 0, 64, OpenFormat::Ascii).expect("read kmsg");
        assert_eq!(data, CONS_CONTENT, "reconstructed local bind survives live unmount");

        // Arbitrary nested root (a blueprint without the union head at /dev)
        // and root=/ explicit whole root.
        let local_only = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/dev".to_vec(),
            mounts: vec![blueprint.mounts[0].clone()],
        };
        let nested = export_config("alice", "/dev", ExportMode::ReadOnly, TelemetryMode::None);
        let mut vfs_nested = reconstruct_chan_vfs(&nested, &local_only).expect("root /dev");
        let nroot = vfs_nested.attach_fid(1, b"").expect("attach /dev");
        assert!(nroot.typ & QTDIR != 0);
        let kmsg = vfs_nested.walk_fid(1, &nroot, 2, b"kmsg").expect("walk kmsg");
        assert!(kmsg.typ & QTDIR == 0);
        vfs_nested.open_fid(2, &kmsg, OREAD as u8, OpenFormat::Ascii).expect("open kmsg");
        let nested_data =
            vfs_nested.read_fid(2, &kmsg, 0, 64, OpenFormat::Ascii).expect("read kmsg");
        assert_eq!(nested_data, CONS_CONTENT);
        assert!(vfs_nested.walk_fid(1, &nroot, 3, b"missing").is_err());
        assert!(vfs_nested.create_fid(1, &nroot, b"new", 0o644, 0, OpenFormat::Ascii).is_err());

        // Root file and nonexistent roots fail closed.
        for bad_root in ["/dev/cons", "/does/not/exist"] {
            let cfg = export_config("alice", bad_root, ExportMode::ReadOnly, TelemetryMode::None);
            assert!(reconstruct_chan_vfs(&cfg, &blueprint).is_err(), "root {bad_root}");
        }

        // A captured live bind cannot be in the earlier blueprint; each
        // reconstruction gets a fresh backend instance.
        let config2 = export_config("alice", "/", ExportMode::ReadOnly, TelemetryMode::None);
        let mut vfs2 = reconstruct_chan_vfs(&config2, &blueprint).expect("reconstruct again");
        let r2 = vfs2.attach_fid(1, b"").expect("attach");
        let d2 = vfs2.walk_fid(1, &r2, 2, b"dev").expect("dev");
        assert!(vfs2.walk_fid(2, &d2, 3, b"keep").is_ok());
        let keep1_id = {
            let r = vfs.attach_fid(10, b"").expect("root");
            let d = vfs.walk_fid(10, &r, 11, b"dev").expect("dev");
            let _k = vfs.walk_fid(11, &d, 12, b"keep").expect("keep");
            vfs.object_id(12).expect("identity")
        };
        let keep2_id = vfs2.object_id(3).expect("identity");
        assert_ne!(keep1_id.1, keep2_id.1, "fresh backend devno per reconstruction");

        crate::namec::close_chan(&slash);
        crate::namec::close_chan(&dot);
    }

    #[test]
    fn blueprint_rejects_unproven_devmnt_and_never_reuses_fids() {
        let _seam = crate::devcons::tests::seam_guard();
        crate::devcons::tests::install_user_hooks_once();
        crate::devcons::tests::set_stub_user(b"alice");
        let slash = devroot_slash();
        let dot = slash.dup();
        let pg = Lock::new("chan-vfs-unproven", Pgrp::new());
        let target = crate::namec::namec(b"/dev", &slash, &slash, &pg, NamecMode::MountTarget)
            .expect("target");
        let mut fake = Chan::new(DEV_MNT, Qid { path: 0x77, vers: 5, typ: QTDIR }, 0);
        fake.path = b"/dev".to_vec();
        {
            let node = LockNode::new();
            let mut guard = pg.lock(&node);
            guard.bind(fake, &target, MREPL).expect("fake devmnt bind");
            assert!(guard.label_mount(0, 0x77, b"/srv/x", b"spec"));
        }
        let blueprint = blueprint_from(&pg, b"/", b"/");
        assert_eq!(
            blueprint.mounts.first().map(|m| m.kind),
            Some(MountRecordKind::Remote9p)
        );
        assert!(validate_blueprint(&blueprint).is_err());
        let config = export_config("alice", "/dev", ExportMode::ReadOnly, TelemetryMode::None);
        assert!(reconstruct_chan_vfs(&config, &blueprint).is_err());
        crate::namec::close_chan(&target);
        let drained = {
            let node = LockNode::new();
            let mut guard = pg.lock(&node);
            guard.take_mount_chans()
        };
        for c in drained {
            crate::namec::close_chan(&c);
        }
        // Fresh allowed test-backend attach: each reconstruction gets a new
        // backend instance instead of cloning a captured Chan/FID.
        let pg = Lock::new("bp-fresh", Pgrp::new());
        bind_source(&pg, &slash, b"#x", b"/dev", MREPL).expect("bind test backend");
        let fresh_bp = blueprint_from(&pg, b"/", b"/");
        let ns1 = reconstruct_namespace(b"alice", &fresh_bp).expect("reconstruct 1");
        let root1 = ns1.resolve_root("/dev").expect("resolve /dev 1");
        let ns2 = reconstruct_namespace(b"alice", &fresh_bp).expect("reconstruct 2");
        let root2 = ns2.resolve_root("/dev").expect("resolve /dev 2");
        assert_eq!(root1.dev, test_export_device::DEV);
        assert_eq!(root2.dev, test_export_device::DEV);
        assert_ne!(root1.devno, root2.devno, "fresh backend instance per reconstruction");
        crate::namec::close_chan(&root1);
        crate::namec::close_chan(&root2);
        crate::namec::close_chan(&slash);
        crate::namec::close_chan(&dot);
    }

    #[test]
    fn chan_vfs_same_qid_fids_keep_independent_modes_formats_and_offsets() {
        let slash = devroot_slash();
        let mut vfs = ChanVfs::standalone(slash, false).expect("vfs");
        let root = vfs.attach_fid(1, b"").expect("attach");
        let dev = vfs.walk_fid(1, &root, 2, b"dev").expect("dev");
        let c1 = vfs.walk_fid(2, &dev, 3, b"cons").expect("first cons fid");
        let c2 = vfs.walk_fid(2, &dev, 4, b"cons").expect("second cons fid");
        assert_eq!(c1.path, c2.path);
        assert_eq!((c1.path, c1.typ), (c2.path, c2.typ));

        assert!(vfs.attach_fid(1, b"").is_err());
        assert!(vfs.walk_fid(2, &dev, 3, b"cons").is_err());
        assert!(vfs.walk_fid(2, &dev, 5, b"..").is_err());
        assert!(vfs.walk_fid(2, &dev, 5, b"a/b").is_err());

        vfs.open_fid(3, &c1, OREAD as u8, OpenFormat::Ascii).expect("open ascii");
        vfs.open_fid(4, &c2, OREAD as u8, OpenFormat::BINARY_V1).expect("open binary");
        assert_eq!(vfs.fid_format(3), Some(OpenFormat::Ascii));
        assert_eq!(vfs.fid_format(4), Some(OpenFormat::BINARY_V1));
        // Same request is idempotent; a different mode is refused.
        vfs.open_fid(3, &c1, OREAD as u8, OpenFormat::Ascii).expect("idempotent open");
        assert!(vfs.open_fid(3, &c1, OWRITE as u8, OpenFormat::Ascii).is_err());

        let a = vfs.read_fid(3, &c1, 0, 5, OpenFormat::Ascii).expect("read offset 0");
        assert_eq!(a, b"devro");
        let b = vfs
            .read_fid(4, &c2, 8, 8, OpenFormat::BINARY_V1)
            .expect("read binary fid at offset 8");
        assert_eq!(b, &CONS_CONTENT[8..16]);
        let c = vfs.read_fid(3, &c1, 0, 5, OpenFormat::Ascii).expect("offset independence");
        assert_eq!(c, a);
        assert!(vfs.read_fid(3, &c1, 0, 5, OpenFormat::BINARY_V1).is_err());
        assert!(vfs
            .read_fid(3, &c1, u64::MAX, 1, OpenFormat::Ascii)
            .is_err());

        // Read-only export refuses write-side opens and mutations.
        let c3 = vfs.walk_fid(2, &dev, 5, b"cons").expect("third cons fid");
        assert!(vfs.open_fid(5, &c3, OWRITE as u8, OpenFormat::Ascii).is_err());
        assert!(vfs
            .open_fid(5, &c3, (OREAD | OTRUNC) as u8, OpenFormat::Ascii)
            .is_err());
        vfs.clunk_fid(3, &c1);
        vfs.clunk_fid(4, &c2);
        assert!(vfs.clunk_fid_state(3).is_err());
        vfs.clunk_fid(5, &c3);
    }

    #[test]
    fn chan_vfs_create_rollback_restores_parent_fid_and_removes_child() {
        let _seam = crate::devcons::tests::seam_guard();
        crate::devcons::tests::install_user_hooks_once();
        crate::devcons::tests::set_stub_user(b"alice");
        test_export_device::reset_ops();
        let mut vfs = test_vfs(true);
        let root = vfs.attach_fid(1, b"").expect("root");
        let created = vfs
            .create_fid(1, &root, b"chanvfs-rollback", 0o600, OWRITE as u8, OpenFormat::Ascii)
            .expect("create transforms fid");
        vfs.rollback_create_fid(1, &root, b"chanvfs-rollback", &created)
            .expect("rollback removes child and restores parent");
        // Parent fid 1 still names the original root after rollback; the child
        // entry is gone.
        let root_matcher = vfs.attach_fid(2, b"").expect("second root");
        assert!(vfs.stat_fid(1, &root).is_ok(), "restored parent fid remains usable");
        assert!(vfs.walk_fid(1, &root, 3, b"chanvfs-rollback").is_err());
        assert!(vfs.walk_fid(2, &root_matcher, 4, b"chanvfs-rollback").is_err());
        // Successful create commits and discards the retained parent state.
        let committed = vfs
            .create_fid(1, &root, b"chanvfs-commit", 0o600, OWRITE as u8, OpenFormat::Ascii)
            .expect("create commit");
        vfs.commit_create_fid(1, &committed);
        assert!(vfs.pending_create_parents.is_empty());
        vfs.clunk_fid(2, &root_matcher);
    }

    #[test]
    fn chan_vfs_create_write_remove_orclose_and_cleanup_use_real_chans() {
        let _seam = crate::devcons::tests::seam_guard();
        crate::devcons::tests::install_user_hooks_once();
        crate::devcons::tests::set_stub_user(b"alice");
        test_export_device::reset_ops();
        let mut vfs = test_vfs(true);
        let root = vfs.attach_fid(1, b"").expect("root");
        let svc = vfs
            .create_fid(
                1,
                &root,
                b"chanvfs-svc",
                0o600,
                (OWRITE | ORCLOSE) as u8,
                OpenFormat::Ascii,
            )
            .expect("create file");
        let stat = vfs.stat_fid(1, &svc).expect("stat created file");
        assert_eq!(u32::from_le_bytes(stat[21..25].try_into().unwrap()), 0o600);
        assert_eq!(vfs.write_fid(1, &svc, 0, b"abc").expect("write file"), 3);

        // Duplicate create fails and leaves the parent directory fid usable.
        let root2 = vfs.attach_fid(2, b"").expect("second root");
        assert!(vfs
            .create_fid(2, &root2, b"chanvfs-svc", 0o600, OWRITE as u8, OpenFormat::Ascii)
            .is_err());
        let qid_s = vfs.walk_fid(2, &root2, 3, b"chanvfs-svc").expect("parent fid intact");
        let qid_s2 = vfs.walk_fid(2, &root2, 4, b"chanvfs-svc").expect("same qid fid");
        assert_eq!(qid_s.path, qid_s2.path);

        // Same-QID fids keep independent modes and formats.
        vfs.open_fid(3, &qid_s, OREAD as u8, OpenFormat::Ascii).expect("open read fid");
        vfs.open_fid(4, &qid_s2, OWRITE as u8, OpenFormat::BINARY_V1).expect("open write fid");
        assert_eq!(vfs.fid_format(3), Some(OpenFormat::Ascii));
        assert_eq!(vfs.fid_format(4), Some(OpenFormat::BINARY_V1));
        assert!(vfs.write_fid(3, &qid_s, 0, b"x").is_err());
        assert!(vfs.read_fid(4, &qid_s2, 0, 1, OpenFormat::BINARY_V1).is_err());
        assert!(vfs_write_oob(&mut vfs, 4, &qid_s2));
        assert_eq!(vfs.write_fid(4, &qid_s2, 1, b"out").expect("write through fid"), 3);
        let got = vfs.read_fid(3, &qid_s, 0, 4, OpenFormat::Ascii).expect("read fid");
        assert_eq!(got, b"aout");

        // Unsupported sync refuses honestly.
        assert_eq!(vfs.sync_fid(3, &qid_s).err(), Some("sync: device does not implement sync"));

        // ORCLOSE removes exactly once at clunk of the created file fid.
        vfs.clunk_fid(3, &qid_s);
        vfs.clunk_fid(4, &qid_s2);
        vfs.clunk_fid(1, &svc);
        assert!(vfs.clunk_fid_state(1).is_err());
        let root3 = vfs.attach_fid(6, b"").expect("third root");
        assert!(vfs.walk_fid(6, &root3, 7, b"chanvfs-svc").is_err());

        // Remove consumes the fid and root removal is refused without backend remove.
        assert!(vfs.remove_fid(6, &root3).is_err());
        assert!(vfs.clunk_fid_state(6).is_err());
        let root4 = vfs.attach_fid(8, b"").expect("fourth root");
        let rm = vfs
            .create_fid(8, &root4, b"chanvfs-rm", 0o600, OWRITE as u8, OpenFormat::Ascii)
            .expect("create removable");
        vfs.remove_fid(8, &rm).expect("remove file");
        assert!(vfs.remove_fid(8, &rm).is_err());
        let root5 = vfs.attach_fid(9, b"").expect("fifth root");
        assert!(vfs.walk_fid(9, &root5, 10, b"chanvfs-rm").is_err());
        assert!(test_export_device::ops().create >= 1);
        assert!(test_export_device::ops().remove >= 1);
    }

    fn vfs_write_oob(vfs: &mut ChanVfs, fid: u32, qid: &Qid) -> bool {
        vfs.write_fid(fid, qid, u64::MAX, b"x").is_err()
    }

    #[test]
    fn union_mcreate_traversal_order_and_refusals() {
        let _seam = crate::devcons::tests::seam_guard();
        crate::devcons::tests::install_user_hooks_once();
        crate::devcons::tests::set_stub_user(b"alice");

        // MAFTER|MCREATE over /dev: devroot first (no create), test backend
        // accepts create.
        let slash = devroot_slash();
        let dot = slash.dup();
        let pg = StdArc::new(Lock::new("chan-vfs-union-a", Pgrp::new()));
        bind_source(&pg, &slash, b"#x", b"/dev", MAFTER | MCREATE).expect("bind #x MCREATE");
        let mut vfs = ChanVfs::from_parts(
            devroot_slash(),
            slash.dup(),
            dot.dup(),
            StdArc::clone(&pg),
            Vec::new(),
            true,
        );
        let root = vfs.attach_fid(1, b"").expect("root");
        let dev = vfs.walk_fid(1, &root, 2, b"dev").expect("dev");
        let created = vfs
            .create_fid(2, &dev, b"chanvfs-u", 0o600, OWRITE as u8, OpenFormat::Ascii)
            .expect("union create reaches MCREATE member");
        vfs.remove_fid(2, &created).expect("remove created");
        let root2 = vfs.attach_fid(3, b"").expect("root2");
        let dev2 = vfs.walk_fid(3, &root2, 4, b"dev").expect("dev2");
        assert!(vfs.walk_fid(4, &dev2, 5, b"chanvfs-u").is_err());

        // Without MCREATE the union refuses creation and never calls create.
        let pg2 = StdArc::new(Lock::new("chan-vfs-union-b", Pgrp::new()));
        let slash2 = devroot_slash();
        bind_source(&pg2, &slash2, b"#x", b"/dev", MAFTER).expect("bind #x no MCREATE");
        let mut vfs2 = ChanVfs::from_parts(
            devroot_slash(),
            slash2.dup(),
            slash2.dup(),
            StdArc::clone(&pg2),
            Vec::new(),
            true,
        );
        let root3 = vfs2.attach_fid(1, b"").expect("root");
        let dev = vfs2.walk_fid(1, &root3, 2, b"dev").expect("dev");
        test_export_device::reset_ops();
        assert_eq!(
            vfs2.create_fid(2, &dev, b"forbidden", 0o600, OWRITE as u8, OpenFormat::Ascii).err(),
            Some("mounted directory forbids creation")
        );
        assert_eq!(test_export_device::ops().create, 0);
        let dev_before = vfs2.walk_fid(1, &root3, 3, b"dev").expect("dev again");
        assert!(vfs2.walk_fid(3, &dev_before, 4, b"forbidden").is_err());

        // MBEFORE head wins when it has the name; fallthrough reaches
        // underlying devroot files.
        let pg3 = StdArc::new(Lock::new("chan-vfs-union-c", Pgrp::new()));
        let slash3 = devroot_slash();
        bind_source(&pg3, &slash3, b"#x", b"/dev", MBEFORE).expect("bind #x MBEFORE");
        let mut vfs3 = ChanVfs::from_parts(
            devroot_slash(),
            slash3.dup(),
            slash3.dup(),
            StdArc::clone(&pg3),
            Vec::new(),
            true,
        );
        let root4 = vfs3.attach_fid(1, b"").expect("root");
        let dev = vfs3.walk_fid(1, &root4, 2, b"dev").expect("dev");
        let head_q = vfs3.walk_fid(2, &dev, 3, b"keep").expect("head resolves");
        assert_eq!(head_q.typ & QTDIR, 0);
        let cons = vfs3.walk_fid(2, &dev, 4, b"cons").expect("fallthrough to underlying");
        assert_eq!(cons.typ & QTDIR, 0);

        for c in [slash, dot, slash2, slash3] {
            crate::namec::close_chan(&c);
        }
    }

    #[test]
    fn root_mount_union_anchor_walks_children_and_creates_through_head() {
        let _seam = crate::devcons::tests::seam_guard();
        crate::devcons::tests::install_user_hooks_once();
        crate::devcons::tests::set_stub_user(b"alice");

        let slash = devroot_slash();
        let dot = slash.dup();
        let pg = Lock::new("chan-vfs-root-union", Pgrp::new());
        bind_source(&pg, &slash, b"#x", b"/", MBEFORE | MCREATE).expect("bind #x MCREATE /");
        let blueprint = blueprint_from(&pg, b"/", b"/");
        let config = export_config("alice", "/", ExportMode::ReadWrite, TelemetryMode::None);
        let mut vfs = reconstruct_chan_vfs(&config, &blueprint).expect("root union vfs");
        let root = vfs.attach_fid(1, b"").expect("root fid");
        assert!(root.typ & QTDIR != 0);
        let dev = vfs.walk_fid(1, &root, 2, b"dev").expect("walk child via anchor");
        assert!(dev.typ & QTDIR != 0);
        let created = vfs
            .create_fid(
                1,
                &root,
                b"chanvfs-root-svc",
                0o600,
                (OWRITE | ORCLOSE) as u8,
                OpenFormat::Ascii,
            )
            .expect("create via root union head");
        vfs.clunk_fid(1, &created);
        let root2 = vfs.attach_fid(3, b"").expect("root2");
        assert!(vfs.walk_fid(3, &root2, 4, b"chanvfs-root-svc").is_err());
        crate::namec::close_chan(&slash);
        crate::namec::close_chan(&dot);
    }

    #[test]
    fn denied_blueprints_and_indirect_binds_fail_before_any_backend_effect() {
        let _seam = crate::devcons::tests::seam_guard();
        crate::devcons::tests::install_user_hooks_once();
        crate::devcons::tests::set_stub_user(b"alice");
        let slash = devroot_slash();
        let dot = slash.dup();
        let pg = StdArc::new(Lock::new("chan-vfs-denied-blueprint", Pgrp::new()));
        let before = blueprint_from(&pg, b"/", b"/");
        test_export_device::reset_ops();
        let m = |id, point: &[u8], kind, spec: &[u8]| NamespaceMount {
            mount_id: id,
            mount_point: point.to_vec(),
            flags: MREPL as u16,
            kind,
            spec: spec.to_vec(),
            aname: Vec::new(),
        };
        for spec in [
            &b"#e"[..], b"#s", b"#c", b"#p", b"#|", b"#I", b"#m", b"#M", b"#d", b"#r",
            b"#D", b"#l", b"#G", b"#i", b"#A", b"#P", b"#V", b"#F", b"#z",
        ] {
            let direct = NamespaceBlueprint {
                slash: b"/".to_vec(),
                dot: b"/".to_vec(),
                mounts: vec![m(1, b"/dev", MountRecordKind::DevAttach, spec)],
            };
            assert_eq!(validate_blueprint(&direct).err(), Some(DENIED));
            let indirect = NamespaceBlueprint {
                slash: b"/".to_vec(),
                dot: b"/".to_vec(),
                mounts: vec![
                    m(1, b"/srv", MountRecordKind::DevAttach, spec),
                    m(2, b"/dev", MountRecordKind::LocalBind, b"/srv/child"),
                ],
            };
            assert_eq!(validate_blueprint(&indirect).err(), Some(DENIED));
            let cfg = export_config("mallory", "/dev", ExportMode::ReadWrite, TelemetryMode::None);
            assert!(reconstruct_chan_vfs(&cfg, &direct).is_err());
            assert!(reconstruct_chan_vfs(&cfg, &indirect).is_err());
            assert_eq!(
                crate::devcons::current_user().expect("user"),
                b"alice",
                "validation must fail before enter_mapped_user/backend attach"
            );
        }
        assert_eq!(test_export_device::ops(), test_export_device::Ops::default());
        assert_eq!(blueprint_from(&pg, b"/", b"/").mounts, before.mounts);
        // A pre-existing denied channel cannot be exported through standalone
        // or a manual mount chain either.
        for dev in [
            crate::dat::DEV_ENV,
            crate::dat::DEV_SRV,
            crate::dat::DEV_CONS,
            crate::dat::DEV_PROC,
            crate::dat::DEV_PIPE,
            crate::dat::DEV_MESH,
            crate::dat::DEV_IP,
            crate::dat::DEV_DUP,
        ] {
            let root = Chan::new(dev, Qid { path: 0, vers: 0, typ: QTDIR }, 0);
            assert!(ChanVfs::standalone(root, true).is_err(), "accepted dev {dev}");
        }
        assert_eq!(test_export_device::ops(), test_export_device::Ops::default());
        // Bind a denied device over an allowed namespace and ensure walking
        // rejects it before its backend is invoked.
        let target = crate::namec::namec(b"/dev", &slash, &slash, &pg, NamecMode::MountTarget)
            .expect("target");
        let denied = Chan::new(crate::dat::DEV_ENV, Qid { path: 0, vers: 0, typ: QTDIR }, 0);
        {
            let node = LockNode::new();
            let mut guard = pg.lock(&node);
            guard.bind(denied, &target, MREPL).expect("manual denied mount");
        }
        crate::namec::close_chan(&target);
        let root_chan = crate::devroot::root()
            .expect("devroot")
            .attach_root()
            .expect("root");
        let mut vfs = ChanVfs::from_parts(
            root_chan,
            slash.dup(),
            dot.dup(),
            StdArc::clone(&pg),
            Vec::new(),
            true,
        );
        let r = vfs.attach_fid(1, b"").expect("root");
        assert_eq!(
            vfs.walk_fid(1, &r, 2, b"dev").err(),
            Some("mesh: environment device is not exportable")
        );
        let drained = {
            let node = LockNode::new();
            let mut guard = pg.lock(&node);
            guard.take_mount_chans()
        };
        for c in drained {
            crate::namec::close_chan(&c);
        }
        crate::namec::close_chan(&slash);
        crate::namec::close_chan(&dot);
    }

    fn wstat_record(name: &[u8], mode: u32, length: u64) -> Vec<u8> {
        let mut buf = vec![0u8; 256];
        let used = {
            let mut w = crate::dat::StatWriter::new(&mut buf);
            w.u16(0);
            w.u32(0);
            w.u8(0);
            w.u32(0);
            w.u64(0);
            w.u32(mode);
            w.u32(0);
            w.u32(0);
            w.u64(length);
            w.string(name);
            w.string(b"");
            w.string(b"");
            w.string(b"");
            w.finish() as usize
        };
        buf.truncate(used);
        buf
    }

    #[test]
    fn wstat_validation_rejects_malformed_root_rename_and_escape_before_backend() {
        let mut vfs = ChanVfs::standalone(devroot_slash(), true).expect("vfs");
        let root = vfs.attach_fid(1, b"").expect("root");
        assert_eq!(
            vfs.wstat_fid(1, &root, &[0u8; 41]).err(),
            Some("mesh: malformed stat record")
        );
        assert_eq!(
            vfs.wstat_fid(1, &root, &wstat_record(b"newname", u32::MAX, u64::MAX)).err(),
            Some("mesh: cannot rename root")
        );
        assert_eq!(
            vfs.wstat_fid(1, &root, &wstat_record(b"", 0x8000_0000 | 0o755, 0)).err(),
            Some("mesh: cannot truncate root")
        );
        let dev = vfs.walk_fid(1, &root, 2, b"dev").expect("dev");
        let cons = vfs.walk_fid(2, &dev, 3, b"cons").expect("cons");
        assert_eq!(
            vfs.wstat_fid(3, &cons, &wstat_record(b"..", u32::MAX, u64::MAX)).err(),
            Some("mesh: bad wstat name")
        );
        assert_eq!(
            vfs.wstat_fid(3, &cons, &wstat_record(b"a/b", u32::MAX, u64::MAX)).err(),
            Some("mesh: bad wstat name")
        );
        assert_eq!(
            vfs.wstat_fid(3, &cons, &wstat_record(b"", 0x8000_0000 | 0o644, u64::MAX)).err(),
            Some("mesh: cannot change file type")
        );
        assert_eq!(
            vfs.wstat_fid(3, &cons, &wstat_record(b"cons2", u32::MAX, u64::MAX)).err(),
            Some("wstat: device does not implement wstat")
        );
        let malformed_extra = {
            let mut v = wstat_record(b"", u32::MAX, u64::MAX);
            v.push(0);
            v
        };
        assert_eq!(
            vfs.wstat_fid(3, &cons, &malformed_extra).err(),
            Some("mesh: malformed stat record")
        );
        vfs.clunk_fid(3, &cons);
        vfs.clunk_fid(2, &dev);
        vfs.clunk_fid(1, &root);
    }

    struct MockEntry {
        qid: Qid,
        dir: bool,
        data: Vec<u8>,
    }

    struct NestedTestVfs {
        entries: BTreeMap<Vec<u8>, MockEntry>,
        mutations: StdArc<AtomicUsize>,
    }

    impl NestedTestVfs {
        fn new() -> Self {
            let muts = StdArc::new(AtomicUsize::new(0));
            let mut entries = BTreeMap::new();
            entries.insert(
                b"/".to_vec(),
                MockEntry { qid: Qid { path: 1, vers: 0, typ: QTDIR }, dir: true, data: Vec::new() },
            );
            entries.insert(
                b"/net".to_vec(),
                MockEntry { qid: Qid { path: 2, vers: 0, typ: QTDIR }, dir: true, data: Vec::new() },
            );
            entries.insert(
                b"/net/mesh".to_vec(),
                MockEntry { qid: Qid { path: 3, vers: 0, typ: QTDIR }, dir: true, data: Vec::new() },
            );
            entries.insert(
                b"/net/mesh/marker".to_vec(),
                MockEntry {
                    qid: Qid { path: 4, vers: 0, typ: QTFILE },
                    dir: false,
                    data: b"real-net-mesh".to_vec(),
                },
            );
            NestedTestVfs { entries, mutations: muts }
        }

        fn path_of(&self, qid: &Qid) -> Option<&Vec<u8>> {
            self.entries.iter().find(|(_, e)| e.qid.path == qid.path).map(|(p, _)| p)
        }

        fn stat_record(&self, qid: &Qid, name: &[u8], typ: u8, len: u64) -> Result<Vec<u8>> {
            let mut buf = vec![0u8; 128];
            let used = {
                let mut w = crate::dat::StatWriter::new(&mut buf);
                w.u16(0);
                w.u32(0);
                w.u8(typ);
                w.u32(qid.vers);
                w.u64(qid.path);
                w.u32(if typ == QTDIR { 0x8000_0000 | 0o755 } else { 0o644 });
                w.u32(0);
                w.u32(0);
                w.u64(len);
                w.string(name);
                w.string(b"alice");
                w.string(b"alice");
                w.string(b"alice");
                w.finish() as usize
            };
            buf.truncate(used);
            Ok(buf)
        }
    }

    impl ExportVfs for NestedTestVfs {
        fn root_qid(&self) -> Qid {
            Qid { path: 1, vers: 0, typ: QTDIR }
        }

        fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
            if !is_valid_component(name) {
                return Err("bad name");
            }
            let path = self.path_of(from).ok_or("no such qid")?.clone();
            let parent = self.entries.get(&path).ok_or("no such qid")?;
            if !parent.dir {
                return Err("not a directory");
            }
            let mut child = path;
            if child != b"/" {
                child.push(b'/');
            }
            child.extend_from_slice(name);
            self.entries.get(&child).map(|e| e.qid).ok_or("no such file")
        }

        fn open(
            &mut self,
            _qid: &Qid,
            _mode: u8,
            _format: OpenFormat,
        ) -> core::result::Result<(), &'static str> {
            Ok(())
        }

        fn read(
            &mut self,
            qid: &Qid,
            offset: u64,
            count: u32,
        ) -> core::result::Result<Vec<u8>, &'static str> {
            let path = self.path_of(qid).ok_or("no such qid")?.clone();
            let entry = self.entries.get(&path).ok_or("no such qid")?;
            if entry.dir {
                return Err("is a directory");
            }
            let start = usize::try_from(offset).map_err(|_| "offset")?.min(entry.data.len());
            let end = start.saturating_add(count as usize).min(entry.data.len());
            Ok(entry.data[start..end].to_vec())
        }

        fn write(
            &mut self,
            _qid: &Qid,
            _offset: u64,
            _data: &[u8],
        ) -> core::result::Result<u32, &'static str> {
            self.mutations.fetch_add(1, AtomicOrdering::SeqCst);
            Err("mock backend mutated")
        }

        fn stat(&self, qid: &Qid) -> core::result::Result<Vec<u8>, &'static str> {
            let path = self.path_of(qid).ok_or("no such qid")?;
            let entry = self.entries.get(path).ok_or("no such qid")?;
            let name = path.rsplit(|b| *b == b'/').next().unwrap_or(b"");
            let name = if name.is_empty() { b"/" } else { name };
            let typ = if entry.dir { QTDIR } else { QTFILE };
            self.stat_record(qid, name, typ, entry.data.len() as u64)
        }

        fn create(
            &mut self,
            _from: &Qid,
            _name: &[u8],
            _mode: u8,
        ) -> core::result::Result<Qid, &'static str> {
            self.mutations.fetch_add(1, AtomicOrdering::SeqCst);
            Err("mock backend mutated")
        }

        fn remove(&mut self, _qid: &Qid) -> core::result::Result<(), &'static str> {
            self.mutations.fetch_add(1, AtomicOrdering::SeqCst);
            Err("mock backend mutated")
        }

        fn wstat(&mut self, _qid: &Qid, _stat: &[u8]) -> core::result::Result<(), &'static str> {
            self.mutations.fetch_add(1, AtomicOrdering::SeqCst);
            Err("mock backend mutated")
        }

        fn sync(&mut self, _qid: &Qid) -> core::result::Result<(), &'static str> {
            self.mutations.fetch_add(1, AtomicOrdering::SeqCst);
            Err("mock backend mutated")
        }
    }

    struct LoopState {
        vfs: NestedTestVfs,
        fids: BTreeMap<u32, Qid>,
        mutations: StdArc<AtomicUsize>,
        msize: u32,
    }

    struct LoopShared {
        state: Mutex<LoopState>,
        out: Mutex<VecDeque<u8>>,
    }

    struct LoopIo(StdArc<LoopShared>);

    fn plain_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(7 + body.len());
        out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
        out.push(typ);
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(body);
        out
    }

    fn error_frame(tag: u16, ename: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        let _ = crate::chan::msg::encode_body(
            &crate::chan::msg::Msg::Rerror { ename: ename.to_vec() },
            &mut body,
        );
        plain_frame(crate::chan::wire::RERROR, tag, &body)
    }

    fn loop_process(state: &mut LoopState, frame: &[u8]) -> Vec<u8> {
        use crate::chan::msg::Msg;
        use crate::chan::wire;
        if frame.len() < 7 {
            return error_frame(0, b"short frame");
        }
        let typ = frame[4];
        let tag = u16::from_le_bytes([frame[5], frame[6]]);
        let body = &frame[7..];
        let msg = match crate::chan::msg::decode_body(typ, body) {
            Ok(m) => m,
            Err(_) => return error_frame(tag, b"bad message"),
        };
        let (rtype, reply) = match msg {
            Msg::Tversion { msize, .. } => {
                state.msize = msize.min(8192);
                (
                    wire::RVERSION,
                    Msg::Rversion {
                        msize: state.msize,
                        version: b"9P2000".to_vec(),
                        epoch: None,
                        feature_mask: None,
                    },
                )
            }
            Msg::Tattach { fid, .. } => {
                let qid = state.vfs.root_qid();
                state.fids.insert(fid, qid);
                (wire::RATTACH, Msg::Rattach { qid })
            }
            Msg::Twalk { fid, newfid, wname } => {
                let mut from = match state.fids.get(&fid).copied() {
                    Some(q) => q,
                    None => return error_frame(tag, b"bad fid"),
                };
                let mut qids = Vec::new();
                for name in wname {
                    match state.vfs.walk(&from, &name) {
                        Ok(q) => {
                            qids.push(q);
                            from = q;
                        }
                        Err(e) => return error_frame(tag, e.as_bytes()),
                    }
                }
                state.fids.insert(newfid, from);
                (wire::RWALK, Msg::Rwalk { wqid: qids })
            }
            Msg::Topen { fid, mode } => {
                let Some(qid) = state.fids.get(&fid).copied() else {
                    return error_frame(tag, b"bad fid");
                };
                if let Err(e) = state.vfs.open(&qid, mode, OpenFormat::Ascii) {
                    return error_frame(tag, e.as_bytes());
                }
                (wire::ROPEN, Msg::Ropen { qid, iounit: state.msize })
            }
            Msg::Tread { fid, offset, count } => {
                let Some(qid) = state.fids.get(&fid).copied() else {
                    return error_frame(tag, b"bad fid");
                };
                // Twrite is not exposed; synthetic mutation attempts must
                // never reach the mock backend counter.
                match state.vfs.read(&qid, offset, count) {
                    Ok(data) => (wire::RREAD, Msg::Rread { data }),
                    Err(e) => return error_frame(tag, e.as_bytes()),
                }
            }
            Msg::Tstat { fid } => {
                let Some(qid) = state.fids.get(&fid).copied() else {
                    return error_frame(tag, b"bad fid");
                };
                match state.vfs.stat(&qid) {
                    Ok(stat) => (wire::RSTAT, Msg::Rstat { stat }),
                    Err(e) => return error_frame(tag, e.as_bytes()),
                }
            }
            Msg::Tclunk { fid } => {
                state.fids.remove(&fid);
                (wire::RCLUNK, Msg::Rclunk)
            }
            Msg::Twrite { .. }
            | Msg::Tcreate { .. }
            | Msg::Twstat { .. }
            | Msg::Tremove { .. } => {
                state.mutations.fetch_add(1, AtomicOrdering::SeqCst);
                return error_frame(tag, b"mock backend mutated");
            }
            _ => return error_frame(tag, b"unsupported"),
        };
        let mut encoded = Vec::new();
        if crate::chan::msg::encode_body(&reply, &mut encoded).is_err() {
            return error_frame(tag, b"encode failed");
        }
        plain_frame(rtype, tag, &encoded)
    }

    impl MntIo for LoopIo {
        fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
            let reply = {
                let mut state = self.0.state.lock().unwrap();
                loop_process(&mut state, buf)
            };
            let mut out = self.0.out.lock().unwrap();
            out.extend(reply);
            Ok(buf.len() as u64)
        }

        fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
            let mut out = self.0.out.lock().unwrap();
            if out.is_empty() {
                return Err("loopback: no reply");
            }
            let n = buf.len().min(out.len());
            for slot in buf.iter_mut().take(n) {
                *slot = out.pop_front().unwrap();
            }
            Ok(n as u64)
        }
    }

    fn mock_mnt() -> (StdArc<Mnt>, StdArc<AtomicUsize>) {
        let vfs = NestedTestVfs::new();
        let mutations = StdArc::clone(&vfs.mutations);
        let shared = StdArc::new(LoopShared {
            state: Mutex::new(LoopState {
                vfs,
                fids: BTreeMap::new(),
                mutations: StdArc::clone(&mutations),
                msize: 8192,
            }),
            out: Mutex::new(VecDeque::new()),
        });
        let mnt = Mnt::negotiate(
            Box::new(LoopIo(StdArc::clone(&shared))),
            Box::new(LoopIo(shared)),
            8192,
        )
        .expect("mock mnt negotiate");
        (StdArc::new(mnt), mutations)
    }

    fn mesh_policy(seq: u64) -> RbacPolicyHandle {
        use r9_rbac::{
            DecodedPolicy, DecodedRbacHeader, DirectoryLabels, PrincipalRecord, ProviderRecord,
            QuotaPolicy, ScopeMode, ScopeRecord, ScopeRuleEntry,
        };
        let allow = PermMask::WALK.union(PermMask::READ).union(PermMask::STAT);
        let domain_hash = [0u8; 16];
        let rules = vec![ScopeRuleEntry {
            scope_id: 2,
            role_id: 1,
            allow,
            guard_deny: PermMask::EMPTY,
        }];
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
            ScopeRecord {
                scope_id: 2,
                parent_scope_id: 0,
                canon_path: "/net/mesh".to_string(),
                path_hash64: r9_rbac::wire::scope_path_hash64(&domain_hash, "/net/mesh"),
                scope_mode: ScopeMode::ExplicitAcl,
                stateless_epoch: 1,
                flags: 0,
            },
        ];
        let quota = QuotaPolicy::default();
        let base = DecodedPolicy {
            header: DecodedRbacHeader {
                issuer_kid: 1,
                flags: 0,
                policy_seq: seq,
                issued_epoch: 1,
                min_valid_epoch: 0,
                anon_perm_ceiling: allow,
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
                issuer_id: IssuerId::new([1; 16]).unwrap(),
                body_blake3: [0u8; 32],
                ed25519_sig: [0u8; 64],
            },
            providers: vec![ProviderRecord {
                provider_slot: 0,
                enabled: true,
                crl_fail_closed: true,
                provider_domain_hash: domain_hash,
                group_ceiling: IdSet64::new(),
                allowed_perm_ceiling: PermMask::ALL_V1,
                default_roles: Vec::new(),
                max_crl_staleness_sec: 0,
            }],
            claims: Vec::new(),
            scopes,
            scope_role_rules: rules,
            principals: vec![PrincipalRecord {
                provider_slot: 0,
                flags: 1,
                uid: Uid::new(1001).unwrap(),
                mapped_uid: Uid::new(1001).unwrap(),
                projected_groups: IdSet64::new(),
                active_roles: vec![1],
                overrides: Vec::new(),
            }],
            projections: Vec::new(),
            quota,
            directory: DirectoryLabels {
                sequence: 1,
                digest: [0u8; 32],
                user_labels: Vec::new(),
                group_labels: Vec::new(),
                block_len: 56,
            },
        };
        StdArc::new(Lock::new("chan-vfs-test-policy", base))
    }

    #[test]
    fn telemetry_none_never_shadows_real_net_mesh_and_mesh_projection_is_read_only() {
        let (mnt, mutations) = mock_mnt();
        let mut root_chan =
            crate::devmnt::attach_as(&mnt, b"alice", b"").expect("attach mock root");
        root_chan.dev = crate::dat::DEV_SD;
        root_chan.path = b"#S/test-export".to_vec();
        let mut plain = ChanVfs::standalone(root_chan, true).expect("plain vfs");
        let root = plain.attach_fid(1, b"").expect("root");
        let net = plain.walk_fid(1, &root, 2, b"net").expect("net");
        let mesh = plain.walk_fid(2, &net, 3, b"mesh").expect("real mesh");
        let marker = plain.walk_fid(3, &mesh, 4, b"marker").expect("real marker");
        assert_eq!(mesh.path, 3, "telemetry=none keeps the real backend qid");
        plain.open_fid(4, &marker, OREAD as u8, OpenFormat::Ascii).expect("open marker");
        let data = plain.read_fid(4, &marker, 0, 64, OpenFormat::Ascii).expect("read marker");
        assert_eq!(data, b"real-net-mesh");
        drop(plain);

        let (mnt, mutations2) = mock_mnt();
        let mut root_chan =
            crate::devmnt::attach_as(&mnt, b"alice", b"").expect("attach mock root");
        root_chan.dev = crate::dat::DEV_SD;
        root_chan.path = b"#S/test-export".to_vec();
        let inner = ChanVfs::standalone(root_chan, true).expect("inner");
        let caller = MeshStatsCaller::verified(VerifiedIdentity::domain_member(
            0,
            Uid::new(1001).unwrap(),
            Uid::new(1001).unwrap(),
            9,
        ));
        let mut vfs = MeshNamespaceVfs::new(inner, caller, Some(mesh_policy(9)));
        let root = vfs.attach_fid(1, b"").expect("root");
        let net = vfs.walk_fid(1, &root, 2, b"net").expect("real net still walks");
        assert!(!vfs.is_synthetic_fid(2));
        let mesh_dir = vfs.walk_fid(2, &net, 3, b"mesh").expect("synthetic mesh");
        assert!(vfs.is_synthetic_fid(3));
        assert_eq!(mesh_dir.path, VNET_MESH);
        assert!(vfs.walk_fid(3, &mesh_dir, 4, b"marker").is_err());
        assert!(vfs.walk_fid(3, &mesh_dir, 4, b"ctl").is_err());
        let stats = vfs.walk_fid(3, &mesh_dir, 5, b"stats").expect("synthetic stats");
        assert_eq!(
            vfs.open_fid(5, &stats, (OREAD | OTRUNC) as u8, OpenFormat::BINARY_V1),
            Err("mesh: synthetic mesh namespace is read-only")
        );
        vfs.open_fid(5, &stats, OREAD as u8, OpenFormat::BINARY_V1).expect("open stats");
        assert_eq!(
            vfs.write_fid(5, &stats, 0, b"x"),
            Err("mesh: synthetic mesh namespace is read-only")
        );
        assert!(vfs.wstat_fid(5, &stats, &[0u8; 41]).is_err());
        assert!(vfs.sync_fid(5, &stats).is_err());
        assert_eq!(
            vfs.create_fid(3, &mesh_dir, b"x", 0o644, 0, OpenFormat::Ascii).err(),
            Some("mesh: synthetic mesh namespace is read-only")
        );
        assert_eq!(
            vfs.create_fid(2, &net, b"mesh", 0o644, 0, OpenFormat::Ascii).err(),
            Some("mesh: synthetic mesh namespace is read-only")
        );
        let rm = vfs.walk_fid(3, &mesh_dir, 6, b"stats").expect("second stats");
        assert_eq!(
            vfs.remove_fid(6, &rm),
            Err("mesh: synthetic mesh namespace is read-only")
        );
        assert!(vfs.clunk_fid_state(6).is_err(), "remove consumed the synthetic fid");
        assert_eq!(mutations2.load(AtomicOrdering::SeqCst), 0);
        assert_eq!(mutations.load(AtomicOrdering::SeqCst), 0);
        vfs.clunk_fid(5, &stats);
        vfs.clunk_fid(3, &mesh_dir);
        vfs.clunk_fid(2, &net);
        vfs.clunk_fid(1, &root);
    }

    #[test]
    fn telemetry_walk_replaces_one_current_fid_without_leaking_or_losing_it() {
        let (mnt, _) = mock_mnt();
        let mut root_chan =
            crate::devmnt::attach_as(&mnt, b"alice", b"").expect("attach mock root");
        root_chan.dev = crate::dat::DEV_SD;
        root_chan.path = b"#S/test-export".to_vec();
        let inner = ChanVfs::standalone(root_chan, true).expect("inner");
        let caller = MeshStatsCaller::verified(VerifiedIdentity::domain_member(
            0,
            Uid::new(1001).unwrap(),
            Uid::new(1001).unwrap(),
            9,
        ));
        let mut vfs = MeshNamespaceVfs::new(inner, caller, Some(mesh_policy(9)));
        let root = vfs.attach_fid(1, b"").expect("root");
        let net = vfs.walk_fid(1, &root, 2, b"net").expect("net");
        let mesh = vfs.walk_fid(2, &net, 2, b"mesh").expect("same-fid mesh");
        assert_eq!(mesh.path, VNET_MESH);
        assert!(vfs.is_synthetic_fid(2));
        let stats = vfs.walk_fid(2, &mesh, 2, b"stats").expect("same-fid stats");
        assert_eq!(stats.path, VNET_STATS);
        vfs.open_fid(2, &stats, OREAD as u8, OpenFormat::BINARY_V1).expect("open stats");
        let data = vfs.read_fid(2, &stats, 0, 104, OpenFormat::BINARY_V1).expect("read stats");
        assert_eq!(data.len() % 104, 0);
        vfs.clunk_fid(2, &stats);
        vfs.clunk_fid(1, &root);
    }

    #[test]
    fn export_backend_allowlist_is_exact_and_default_deny() {
        use crate::dat::*;
        assert_eq!(classify_export_backend(DEV_ROOT), ExportBackendClass::StorageLike);
        assert_eq!(classify_export_backend(DEV_SD), ExportBackendClass::StorageLike);
        assert_eq!(classify_export_backend(test_export_device::DEV), ExportBackendClass::StorageLike);
        for dev in [DEV_ROOT, DEV_SD, test_export_device::DEV] {
            let c = Chan::new(dev, Qid { path: 1, vers: 0, typ: QTDIR }, 0);
            ensure_exportable_chan(&c).unwrap_or_else(|e| panic!("dev {dev}: {e}"));
            ensure_exportable_mutation(&c).unwrap_or_else(|e| panic!("dev {dev}: {e}"));
        }
        let q = Qid { path: 1, vers: 0, typ: QTDIR };
        assert_eq!(
            ensure_exportable_chan(&Chan::new(DEV_ENV, q, 0)).err(),
            Some("mesh: environment device is not exportable")
        );
        assert_eq!(
            ensure_exportable_mutation(&Chan::new(DEV_ENV, q, 0)).err(),
            Some("mesh: environment device is not exportable")
        );
        assert_eq!(
            ensure_exportable_chan(&Chan::new(DEV_SRV, q, 0)).err(),
            Some("mesh: service registry device is not exportable")
        );
        assert_eq!(
            ensure_exportable_mutation(&Chan::new(DEV_SRV, q, 0)).err(),
            Some("mesh: service registry device is not exportable")
        );
        assert_eq!(
            ensure_exportable_chan(&Chan::new(DEV_CONS, q, 0)).err(),
            Some("mesh: console device is not exportable")
        );
        assert_eq!(
            ensure_exportable_mutation(&Chan::new(DEV_CONS, q, 0)).err(),
            Some("mesh: control device is read-only in export")
        );
        assert_eq!(
            ensure_exportable_mutation(&Chan::new(DEV_MESH, q, 0)).err(),
            Some("mesh: control device is read-only in export")
        );
        let denied = [
            DEV_CONS,
            DEV_PROC,
            DEV_ENV,
            DEV_PIPE,
            DEV_DUP,
            DEV_SRV,
            DEV_MNT,
            DEV_ETHER,
            DEV_IP,
            DEV_CAP,
            DEV_SSL,
            DEV_MESH,
            DEV_GPU,
            DEV_DRAW,
            DEV_AUDIO,
            DEV_VIRTIO_PORT,
            DEV_VM,
            crate::devras::DEV_RAS,
            199,
            251,
            usize::MAX,
        ];
        for dev in denied {
            assert_eq!(classify_export_backend(dev), ExportBackendClass::Denied, "dev {dev}");
            let c = Chan::new(dev, q, 0);
            assert!(ensure_exportable_chan(&c).is_err(), "read allowed dev {dev}");
            assert!(ensure_exportable_mutation(&c).is_err(), "mutation allowed dev {dev}");
        }
        for spec in [
            &b"#S"[..],
            b"#S/sdF0",
            b"#S/sdF0/data",
            b"#x",
        ] {
            if spec == b"#x" {
                validate_dev_attach_spec(spec).expect("cfg(test) test backend spec");
            } else {
                validate_dev_attach_spec(spec).expect("production storage spec");
            }
        }
        for spec in [
            &b"#"[..],
            b"#e",
            b"#s",
            b"#c",
            b"#p",
            b"#|",
            b"#I",
            b"#m",
            b"#M",
            b"#d",
            b"#r",
            b"#D",
            b"#l",
            b"#G",
            b"#i",
            b"#A",
            b"#P",
            b"#V",
            b"#F",
            b"#X",
            b"#z",
            b"#S/",
            b"#S//x",
            b"#S/..",
            b"#S/./x",
            b"#S/../x",
            b"#S/a//b",
            b"#S/a/",
            b"#SsdF0",
            b"#S/a\0b",
            b"relative",
            b"",
        ] {
            assert_eq!(validate_dev_attach_spec(spec).err(), Some(DENIED), "accepted {spec:?}");
        }
    }

    #[test]
    fn failed_reconstruction_closes_acquired_backend_chans() {
        let _seam = crate::devcons::tests::seam_guard();
        crate::devcons::tests::install_user_hooks_once();
        crate::devcons::tests::set_stub_user(b"alice");
        let _ = devroot_slash();
        let bp = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/missing".to_vec(),
            mounts: vec![NamespaceMount {
                mount_id: 1,
                mount_point: b"/dev".to_vec(),
                flags: MREPL as u16,
                kind: MountRecordKind::DevAttach,
                spec: test_export_device::SPEC.to_vec(),
                aname: Vec::new(),
            }],
        };
        validate_blueprint(&bp).expect("blueprint valid before replay");
        test_export_device::reset_ops();
        let cfg = export_config("alice", "/", ExportMode::ReadOnly, TelemetryMode::None);
        assert!(reconstruct_chan_vfs(&cfg, &bp).is_err(), "missing dot must fail replay");
        let ops = test_export_device::ops();
        assert_eq!(ops.attach, 1, "one allowed backend attach happened before dot failure");
        assert_eq!(ops.close, 1, "failed reconstruction must close the attached backend chan");
        assert_eq!(
            OpsSummary::of(ops),
            OpsSummary { attach: 1, close: 1 },
            "no other backend side effect on failed reconstruction"
        );
    }

    #[derive(Debug, Eq, PartialEq)]
    struct OpsSummary {
        attach: usize,
        close: usize,
    }

    impl OpsSummary {
        fn of(ops: test_export_device::Ops) -> OpsSummary {
            OpsSummary {
                attach: ops.attach,
                close: ops.close,
            }
        }
    }

    /// The canonical gate's red (2026-12-30): the kernel client creates
    /// through a clone of its directory's fid — a walk with no name — and
    /// the next request names the clone.  The session clones through the
    /// trait's three-argument `clone_fid`; the backend's own clone was not
    /// reached through it, so the session knew the fid and the backend did
    /// not, and the create was refused `mesh: bad fid`.
    #[test]
    fn a_clone_through_the_trait_is_a_fid_the_backend_can_create_through() {
        use crate::dat::*;
        let root = test_export_device::attach(b"").expect("test root");
        let slash = root.dup();
        let dot = root.dup();
        let pg = StdArc::new(Lock::new("chan-vfs-clone", Pgrp::new()));
        let mut vfs = ChanVfs::from_parts(root, slash, dot, StdArc::clone(&pg), Vec::new(), true);
        let root_qid = vfs.attach_fid(1, b"").expect("root fid");
        let cloned = ExportVfs::clone_fid(&mut vfs, 1, 2, &root_qid).expect("the clone");
        assert_eq!(cloned.path, root_qid.path);
        assert!(vfs.contains_fid(2), "the backend holds the clone");
        let made = vfs
            .create_fid(2, &root_qid, b"made", 0o600, ORDWR as u8, OpenFormat::Ascii)
            .expect("create through the clone");
        assert_eq!(made.typ & QTDIR, 0, "a file, not a directory");
        // A clone is independent of its source: the directory's fid walks on.
        let walked = vfs.walk_fid(1, &root_qid, 3, b"made").expect("the directory walks on");
        assert_eq!(walked.path, made.path);
        // An unknown source, or a fid in use, is refused as every operation is.
        assert_eq!(
            ExportVfs::clone_fid(&mut vfs, 9, 4, &root_qid).err(),
            Some("mesh: bad fid")
        );
        assert_eq!(
            ExportVfs::clone_fid(&mut vfs, 1, 3, &root_qid).err(),
            Some("mesh: fid already in use")
        );
        assert!(!vfs.contains_fid(4));
    }

    /// The same clone through the projection: a backend fid clones to a
    /// backend fid the next request can name, a synthetic one to a
    /// synthetic one.
    #[test]
    fn telemetry_clone_keeps_a_backend_fid_a_backend_fid_and_a_synthetic_one_synthetic() {
        use crate::dat::*;
        let (mnt, mutations) = mock_mnt();
        let mut root_chan =
            crate::devmnt::attach_as(&mnt, b"alice", b"").expect("attach mock root");
        root_chan.dev = DEV_SD;
        root_chan.path = b"#S/test-export".to_vec();
        let inner = ChanVfs::standalone(root_chan, true).expect("inner");
        let caller = MeshStatsCaller::verified(VerifiedIdentity::domain_member(
            0,
            Uid::new(1001).unwrap(),
            Uid::new(1001).unwrap(),
            9,
        ));
        let mut vfs = MeshNamespaceVfs::new(inner, caller, Some(mesh_policy(9)));
        let root = vfs.attach_fid(1, b"").expect("root");
        let net = vfs.walk_fid(1, &root, 2, b"net").expect("real net");
        let mesh_dir = vfs.walk_fid(2, &net, 3, b"mesh").expect("synthetic mesh");

        let net_clone = ExportVfs::clone_fid(&mut vfs, 2, 6, &net).expect("clone of a backend fid");
        assert_eq!(net_clone.path, net.path);
        assert!(!vfs.is_synthetic_fid(6));
        assert!(vfs.inner().contains_fid(6), "the backend holds the clone");
        let mesh_again = vfs.walk_fid(6, &net_clone, 7, b"mesh").expect("walk from the clone");
        assert!(vfs.is_synthetic_fid(7));
        assert!(mesh_again.path == VNET_MESH);

        let mesh_clone = ExportVfs::clone_fid(&mut vfs, 3, 8, &mesh_dir).expect("clone of a synthetic fid");
        assert!(mesh_clone.path == VNET_MESH);
        assert!(vfs.is_synthetic_fid(8));
        let stats = vfs.walk_fid(8, &mesh_clone, 9, b"stats").expect("walk from the synthetic clone");
        vfs.open_fid(9, &stats, OREAD as u8, OpenFormat::BINARY_V1).expect("open stats");
        assert_eq!(
            ExportVfs::clone_fid(&mut vfs, 2, 7, &net).err(),
            Some("mesh: fid already in use")
        );
        assert_eq!(mutations.load(AtomicOrdering::SeqCst), 0);
        vfs.clunk_fid(9, &stats);
        vfs.clunk_fid(8, &mesh_clone);
        vfs.clunk_fid(7, &mesh_again);
        vfs.clunk_fid(6, &net_clone);
        vfs.clunk_fid(3, &mesh_dir);
        vfs.clunk_fid(2, &net);
        vfs.clunk_fid(1, &root);
    }

    /// A client that negotiated fenced writes closes a written file with a
    /// Tsync, and keeps the fid if that is refused.  The exporter answered
    /// it by syncing the backend, and a backend session without the feature
    /// refused that sync itself: every close of a written file on a plain
    /// service failed (boot-r9-canonical-export-rexec-x64, 2026-12-30).
    /// Nothing is in flight on such a backend, so its sync is complete.
    #[test]
    fn a_sync_of_a_backend_that_cannot_speak_it_is_already_complete() {
        let (mnt, mutations) = mock_mnt();
        assert_eq!(mnt.negotiated_features() & crate::features::FEAT_BURST_FENCED_WRITES, 0);
        let mut root_chan =
            crate::devmnt::attach_as(&mnt, b"alice", b"").expect("attach mock root");
        root_chan.export_reattached = true;
        let mut vfs = ChanVfs::standalone(root_chan, true).expect("vfs over the plain mount");
        let root = vfs.attach_fid(1, b"").expect("root");
        let net = vfs.walk_fid(1, &root, 2, b"net").expect("net");
        let mesh = vfs.walk_fid(2, &net, 3, b"mesh").expect("mesh");
        let marker = vfs.walk_fid(3, &mesh, 4, b"marker").expect("marker");
        vfs.sync_fid(4, &marker).expect("a plain backend has nothing to drain");
        vfs.sync_fid_fenced(4, &marker, 7).expect("the same under a lease generation");
        assert_eq!(
            vfs.sync_fid_fenced(4, &marker, 0),
            Err("mesh: invalid lease generation")
        );
        assert_eq!(vfs.sync_fid(9, &marker), Err("mesh: bad fid"));
        assert_eq!(mutations.load(AtomicOrdering::SeqCst), 0);
    }

    #[test]
    fn denied_mount_chains_are_rejected_before_effect_for_every_operation() {
        use crate::dat::*;
        let _seam = crate::devcons::tests::seam_guard();
        crate::devcons::tests::install_user_hooks_once();
        crate::devcons::tests::set_stub_user(b"alice");
        let root = test_export_device::attach(b"").expect("test root");
        let root_devno = root.devno;
        let slash = root.dup();
        let dot = root.dup();
        let pg = StdArc::new(Lock::new("chan-vfs-denied-chain-ops", Pgrp::new()));
        let mut vfs = ChanVfs::from_parts(
            root,
            slash,
            dot,
            StdArc::clone(&pg),
            Vec::new(),
            true,
        );
        let root_qid = vfs.attach_fid(1, b"").expect("root fid");
        assert_eq!(root_qid.path, root_qid.path);
        let keep = vfs.walk_fid(1, &root_qid, 2, b"keep").expect("keep fid");
        vfs.open_fid(2, &keep, ORDWR as u8, OpenFormat::Ascii).expect("open keep");

        // Install a denied env backend at the root point and at the opened
        // file point, as a local bind or union member would have.
        let denied_dir = Chan::new(DEV_ENV, Qid { path: 0, vers: 0, typ: QTDIR }, 0);
        let mut root_target = Chan::new(test_export_device::DEV, root_qid, 0);
        root_target.devno = root_devno;
        let denied_file = Chan::new(DEV_ENV, Qid { path: 1, vers: 0, typ: QTFILE }, 0);
        let mut keep_target = Chan::new(test_export_device::DEV, keep, 0);
        keep_target.devno = root_devno;
        {
            let node = LockNode::new();
            let mut guard = pg.lock(&node);
            guard.bind(denied_dir, &root_target, MREPL).expect("denied root bind");
            guard.bind(denied_file, &keep_target, MREPL).expect("denied keep bind");
        }
        test_export_device::reset_ops();
        let denied = "mesh: environment device is not exportable";
        assert_eq!(vfs.attach_fid(3, b"").err(), Some(denied));
        assert!(!vfs.contains_fid(3));
        assert_eq!(vfs.walk_fid(1, &root_qid, 4, b"keep").err(), Some(denied));
        assert!(!vfs.contains_fid(4));
        assert_eq!(vfs.open_fid(2, &keep, OREAD as u8, OpenFormat::Ascii).err(), Some(denied));
        assert_eq!(vfs.read_fid(2, &keep, 0, 4, OpenFormat::Ascii).err(), Some(denied));
        assert_eq!(vfs.write_fid(2, &keep, 0, b"x").err(), Some(denied));
        assert_eq!(vfs.stat_fid(2, &keep).err(), Some(denied));
        assert_eq!(vfs.wstat_fid(2, &keep, &[0u8; 41]).err(), Some(denied));
        assert_eq!(vfs.sync_fid(2, &keep).err(), Some(denied));
        assert_eq!(vfs.clone_fid(2, 5).err(), Some(denied));
        assert!(!vfs.contains_fid(5));
        assert_eq!(vfs.volatility_fid(2, &keep), VolatilityClass::Volatile);
        assert_eq!(vfs.create_fid(1, &root_qid, b"new", 0o600, OWRITE as u8, OpenFormat::Ascii).err(), Some(denied));
        let ops = test_export_device::ops();
        assert_eq!(
            (ops.open, ops.read, ops.write, ops.create, ops.stat, ops.remove),
            (0, 0, 0, 0, 0, 0),
            "denied operation reached backend: {ops:?}"
        );
        assert_eq!(vfs.remove_fid(2, &keep).err(), Some(denied));
        assert_eq!(test_export_device::ops().remove, 0);
        assert!(!vfs.contains_fid(2), "remove consumed the denied fid");

        // Direct operation-time rejection of every denied device index.
        let denied_devs = [
            DEV_CONS,
            DEV_PROC,
            DEV_ENV,
            DEV_PIPE,
            DEV_DUP,
            DEV_SRV,
            DEV_MNT,
            DEV_ETHER,
            DEV_IP,
            DEV_CAP,
            DEV_SSL,
            DEV_MESH,
            DEV_GPU,
            DEV_DRAW,
            DEV_AUDIO,
            DEV_VIRTIO_PORT,
            DEV_VM,
            crate::devras::DEV_RAS,
            199,
            251,
        ];
        for dev in denied_devs {
            let root = test_export_device::attach(b"").expect("test root");
            let target_qid = root.qid;
            let devno = root.devno;
            let slash = root.dup();
            let dot = root.dup();
            let pg = StdArc::new(Lock::new("chan-vfs-denied-device", Pgrp::new()));
            let mut vfs = ChanVfs::from_parts(
                root,
                slash,
                dot,
                StdArc::clone(&pg),
                Vec::new(),
                true,
            );
            test_export_device::reset_ops();
            let mut target = Chan::new(test_export_device::DEV, target_qid, 0);
            target.devno = devno;
            let denied_source = Chan::new(dev, Qid { path: 0, vers: 0, typ: QTDIR }, 0);
            {
                let node = LockNode::new();
                let mut guard = pg.lock(&node);
                guard.bind(denied_source, &target, MBEFORE).expect("denied bind");
            }
            assert!(vfs.attach_fid(1, b"").is_err(), "dev {dev} attach allowed");
            assert!(!vfs.contains_fid(1));
            let ops = test_export_device::ops();
            assert_eq!(
                (ops.attach, ops.walk, ops.open, ops.read, ops.write, ops.create, ops.remove, ops.stat),
                (0, 0, 0, 0, 0, 0, 0, 0),
                "dev {dev} side effect: {ops:?}"
            );
            let drained = {
                let node = LockNode::new();
                let mut guard = pg.lock(&node);
                guard.take_mount_chans()
            };
            for c in drained {
                crate::namec::close_chan(&c);
            }
        }
    }

}

#[cfg(test)]
mod admit_tests {
    use super::{admit_mounts, MAFTER, MCREATE, MREPL};
    use crate::dat::MBEFORE;
    use crate::pgrp::{DetailedMountRecord, MountRecordKind};

    fn rec(
        id: u64,
        point: &[u8],
        flags: u16,
        kind: MountRecordKind,
        spec: &[u8],
        labeled: bool,
    ) -> DetailedMountRecord {
        DetailedMountRecord {
            mount_id: id,
            flags,
            kind,
            spec: spec.to_vec(),
            aname: Vec::new(),
            mount_point: point.to_vec(),
            labeled,
        }
    }

    fn shape() -> Vec<DetailedMountRecord> {
        vec![
            // the launch base: its root service at /root, its /tmp posted
            rec(1, b"/root", MREPL as u16, MountRecordKind::Remote9p, b"#s/boot", true),
            rec(2, b"/tmp", (MREPL | MCREATE) as u16, MountRecordKind::Remote9p, b"#s/tmp", true),
            // the canonical fixture: a union of two binds inside /tmp, then a
            // ramfs it mounted over a pipe it holds
            rec(3, b"/tmp/export-root/sub/union", MREPL as u16, MountRecordKind::Remote9p, b"/tmp/export-root/union-a", false),
            rec(4, b"/tmp/export-root/sub/union", MAFTER as u16, MountRecordKind::Remote9p, b"/tmp/export-root/union-b", false),
            rec(5, b"/tmp/export-root/sub/mem", (MREPL | MCREATE) as u16, MountRecordKind::Remote9p, b"#|/data1", true),
            // the launch base's /bin members: binds through its root service
            rec(6, b"/bin", MREPL as u16, MountRecordKind::Remote9p, b"/root/amd64/bin", false),
            rec(7, b"/bin", MAFTER as u16, MountRecordKind::Remote9p, b"/root/rc/bin", false),
            // control devices, a device bind, a plain bind
            rec(8, b"/dev", MREPL as u16, MountRecordKind::DevAttach, b"#c", false),
            rec(9, b"/n", MREPL as u16, MountRecordKind::LocalBind, b"/srv/child", false),
            rec(10, b"/mnt", MBEFORE as u16, MountRecordKind::DevAttach, b"#S/sdF0/data", false),
        ]
    }

    fn outline(mounts: &[super::NamespaceMount]) -> Vec<(u64, MountRecordKind, Vec<u8>)> {
        mounts.iter().map(|m| (m.mount_id, m.kind, m.spec.clone())).collect()
    }

    #[test]
    fn a_bind_inside_a_kept_service_is_filed_as_its_path() {
        let mounts = admit_mounts(shape(), b"/");
        assert_eq!(
            outline(&mounts),
            vec![
                (1, MountRecordKind::Remote9p, b"#s/boot".to_vec()),
                (2, MountRecordKind::Remote9p, b"#s/tmp".to_vec()),
                (3, MountRecordKind::LocalBind, b"/tmp/export-root/union-a".to_vec()),
                (4, MountRecordKind::LocalBind, b"/tmp/export-root/union-b".to_vec()),
                (9, MountRecordKind::LocalBind, b"/srv/child".to_vec()),
                (10, MountRecordKind::DevAttach, b"#S/sdF0/data".to_vec()),
            ]
        );
        // the refiled binds keep their place, their point and their order bits
        assert_eq!((mounts[2].mount_point.clone(), mounts[2].mount_id), (b"/tmp/export-root/sub/union".to_vec(), 3));
        assert_eq!(mounts[3].flags, MAFTER as u16);
        assert_eq!(mounts[2].flags, MREPL as u16);
    }

    #[test]
    fn nothing_through_the_root_service_or_an_unkept_source_is_refiled() {
        let mounts = admit_mounts(shape(), b"/");
        // /root/amd64/bin and /root/rc/bin: filed as the root service, dropped as before
        assert!(!mounts.iter().any(|m| m.spec.starts_with(b"/root")));
        // the pipe the caller holds is not a posted service
        assert!(!mounts.iter().any(|m| m.mount_point == b"/tmp/export-root/sub/mem"));
        // and a control device never is
        assert!(!mounts.iter().any(|m| m.mount_point == b"/dev"));
    }

    #[test]
    fn a_labelled_mount_is_never_refiled_whatever_its_spec_names() {
        let mut records = shape();
        records.push(rec(11, b"/tmp/export-root/sub/union", MAFTER as u16, MountRecordKind::Remote9p, b"/tmp/export-root/union-c", true));
        let mounts = admit_mounts(records, b"/");
        assert!(!mounts.iter().any(|m| m.spec == b"/tmp/export-root/union-c"));
    }

    #[test]
    fn a_bind_below_a_service_that_is_not_kept_is_left_as_filed() {
        let records = vec![
            rec(1, b"/root", MREPL as u16, MountRecordKind::Remote9p, b"#s/boot", true),
            // a mount over a socket: not replayable, so nothing below it is either
            rec(2, b"/net", MREPL as u16, MountRecordKind::Remote9p, b"#I/tcp/0/data", true),
            rec(3, b"/n", MREPL as u16, MountRecordKind::Remote9p, b"/net/remote", false),
            // nor below a service that is itself below the relocated root
            rec(4, b"/root/srv", MREPL as u16, MountRecordKind::Remote9p, b"#s/s", true),
            rec(5, b"/n2", MREPL as u16, MountRecordKind::Remote9p, b"/root/srv/x", false),
        ];
        let mounts = admit_mounts(records, b"/");
        // the service under /root is admitted as filed, as it always was; it is
        // no stable prefix, so the bind below it stays as filed and is dropped
        assert_eq!(
            outline(&mounts),
            vec![
                (1, MountRecordKind::Remote9p, b"#s/boot".to_vec()),
                (4, MountRecordKind::Remote9p, b"#s/s".to_vec()),
            ]
        );
        assert!(!mounts.iter().any(|m| m.spec == b"/net/remote" || m.spec == b"/root/srv/x"));
    }

    #[test]
    fn a_chrooted_callers_first_mount_is_not_a_stable_prefix() {
        // slash is not `/`: `reconstruct_namespace` takes the first record as the
        // rebuilt root, wherever it was mounted
        let mut records = shape();
        records.remove(0);
        let mounts = admit_mounts(records.clone(), b"/tmp");
        // the first record, /tmp, is the rebuilt root: its binds are not refiled
        assert!(!mounts.iter().any(|m| m.kind == MountRecordKind::LocalBind && m.spec.starts_with(b"/tmp")));
        // and it is still the one record kept of the two that follow it
        assert_eq!(mounts[0].mount_point, b"/tmp");
        // with the whole root as slash the same records refile the binds
        let mounts = admit_mounts(records, b"/");
        assert!(mounts.iter().any(|m| m.kind == MountRecordKind::LocalBind && m.spec == b"/tmp/export-root/union-b"));
    }

    #[test]
    fn a_prefix_is_a_path_component_not_a_string_start() {
        let records = vec![
            rec(1, b"/root", MREPL as u16, MountRecordKind::Remote9p, b"#s/boot", true),
            rec(2, b"/tmp", MREPL as u16, MountRecordKind::Remote9p, b"#s/tmp", true),
            rec(3, b"/n", MREPL as u16, MountRecordKind::Remote9p, b"/tmporary/x", false),
        ];
        assert_eq!(admit_mounts(records, b"/").len(), 2);
    }

    #[test]
    fn an_empty_table_admits_nothing() {
        assert!(admit_mounts(Vec::new(), b"/").is_empty());
    }
}
