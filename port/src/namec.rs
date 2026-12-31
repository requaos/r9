//! namec — path resolution for r9: the namespace core the
//! syscall layer routes through (resolution lives here, once).
//!
//! Semantics ported from 9k's chan.c namec/walk:
//! a leading "#x" selects the device-registry
//! entry (a hand-built rune → attach-fn table, no
//! generated devtab this era) with mount crossing suppressed (nomount);
//! absolute paths walk from the proc's slash; the rest from its dot.  At
//! each directory the proc's mount table is consulted: a mount-point
//! crossing redirects the walk into the mounted chan's tree, and a failed
//! component walk falls through the union in chain order (9k's
//! domount + union fallback).  The final component redirects for
//! open/stat-style resolution (Aopen) but NOT for bind targets (Amount —
//! "subsequent mounts attach to the original directory") or chdir
//! (Atodir).
//!
//! A mount consult matches the current chan's identity
//! (dev, devno, qid.path) against the mount table — never its path
//! string.  A final component resolved THROUGH a union member is a
//! different chan than the underlying file at the same path, so an
//! unrelated bind over that path never hijacks the head's resolution
//! (rio's winshell open of /dev/cons under a wsys union head, against
//! the cpu profile's REPL bind of the terminal cons at /dev/cons).
//!
//! Errors are `errstr::Words`.  A refused WALK reports the device's own words
//! behind the path to the failing element, rc-quoted, as the donor's
//! `namec` writes them: `'#c/nope' devcons: name not found`, and through a
//! mount the 9P server's own `Rerror` words.  A union tries every member
//! and reports the last one's words; a walk into a non-directory stops
//! at `'<the path so far>' not a directory`.  What fails before any
//! element is walked — an empty name, an unknown `#` device — stays bare
//! ("namec: …").  The dat.rs `Dev` trait
//! is NOT implemented here (its skeleton is non-constructible — see
//! devroot.rs's header); the registry is a plain match over attach fns,
//! the established free-function device idiom.

use alloc::collections::BTreeSet;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::Result;
use crate::dat::{
    Chan, DEV_AUDIO, DEV_CAP, DEV_CONS, DEV_DRAW, DEV_DUP, DEV_ENV, DEV_ETHER, DEV_GPU, DEV_IP,
    DEV_MESH, DEV_MNT, DEV_PIPE, DEV_PROC, DEV_ROOT, DEV_SD, DEV_SRV, DEV_SSL, DEV_VIRTIO_PORT,
    DEV_VM, MNT_MESH_SOFT, MountEntry,
};
use crate::errstr::{Words, namelenerror};
use crate::devras::DEV_RAS;
use crate::mcslock::{BusyCell, Lock, LockNode};
use crate::pgrp::Pgrp;
use crate::union::{CheckpointMountConfig, ProbeAnswer, UnionError, UnionProbe};

/// Plan 9 Qid type byte (sys/include/libc.h).
const QTDIR: u8 = 0x80;

// ---------------------------------------------------------------------------
// RFNOLEGACY containment (D-10)
// ---------------------------------------------------------------------------

/// The arch-side answer to "did the calling process take `RFNOLEGACY`?".
/// Port cannot see the arch proc table, so both arches register this at
/// boot (the devcons user-hook idiom).  An unregistered hook means the
/// calling context is not flagged.
static NO_LEGACY: Lock<Option<fn() -> bool>> = Lock::new("nolegacy", None);

/// Register the arch's current-process `RFNOLEGACY` reader.
pub fn set_no_legacy_hook(hook: fn() -> bool) {
    let node = LockNode::new();
    *NO_LEGACY.lock(&node) = Some(hook);
}

fn current_no_legacy() -> bool {
    let node = LockNode::new();
    match *NO_LEGACY.lock(&node) {
        Some(hook) => hook(),
        None => false,
    }
}

/// Whether `c` crosses the cleartext legacy gateway and the caller took
/// `RFNOLEGACY` — the single predicate every refusal point shares.
pub fn legacy_refused(c: &Chan) -> bool {
    c.untrusted_wire && current_no_legacy()
}

fn legacy_gate(c: &Chan) -> core::result::Result<(), Words> {
    if legacy_refused(c) {
        Err(Words::from("permission denied: RFNOLEGACY"))
    } else {
        Ok(())
    }
}

/// The longest path or name one system call takes from user memory, in
/// bytes without the NUL.  Plan 9 has no path limit: a path is resolved an
/// element at a time and never held whole, so this bounds only the one
/// string a call copies in. 16 KiB is the largest quick-fit size class.
pub const PATHMAX: usize = 16 * 1024;

/// The donor's `Enoattach`: RFNOMNT refused a mount or a `#` attach.
pub const ENOATTACH: &str = "mount/attach disallowed";

/// The donor's `Enocreate`: no union member carries `MCREATE`.
pub const ENOCREATE: &str = "mounted directory forbids creation";

/// What the caller intends — the donor namec's amode decides whether the
/// FINAL component crosses a mount point (chan.c: Aopen/Abind domount,
/// Amount/Atodir do not).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NamecMode {
    /// open/stat-style resolution (donor Aopen/Aaccess): redirect the
    /// final component to the union head.
    Open,
    /// bind's SOURCE (donor Abind): a source that is itself covered by a
    /// mount binds the union head.
    BindSource,
    /// bind's TARGET (donor Amount): never redirect — a stacked bind
    /// attaches to the original directory, not the replacement.
    MountTarget,
    /// chdir (donor Atodir): directories stay before the mount point.
    ToDir,
}

/// The device registry (a hand-built shape):
/// '#' + rune → the device's attach fn.  The spec (the bytes between the
/// rune and the next '/') is accepted and ignored by this era's devices
/// (devcons/devproc serve one tree each — devroot's attach precedent);
/// devenv is the exception: it VALIDATES the spec (empty only —
/// a "#ec" attach names the donor's config group, which the seeded root
/// group replaces; the loud error is boot's designed fail-soft path).
/// devroot is NOT a registry member: absolute paths reach it through the
/// proc's slash chan (the donor's slash is the boot root attach).
fn registry_attach(rune: char, spec: &[u8]) -> Result<Chan> {
    match rune {
        'c' => Ok(crate::devcons::attach()),
        'e' => crate::devenv::attach(spec),
        'p' => Ok(crate::devproc::attach()),
        // '#r' — devras (/dev/ras/events and /dev/ras/overflow; P3).
        'r' => Ok(crate::devras::attach()),
        // A FRESH pipe pair per attach (9k's pipeattach) — the
        // sys_pipe handler's entry point.
        '|' => Ok(crate::devpipe::attach()),
        // '#d' per-fd files (rcmain's interactive `. -i '#d/0'`)
        // and the '#s' service registry (boot's srvcreate).
        'd' => Ok(crate::devdup::attach()),
        's' => Ok(crate::devsrv::attach()),
        // '#l' — devether (the netif.h file tree over the virtio-net
        // driver).  The spec is the controller number (empty = unit 0);
        // attach errors Enodev-shaped when the bind never published.
        'l' => crate::devether::attach(spec),
        // '#I' — devip (the devip-exact /net tree over smoltcp; the
        // spec is the stack number — only 0/empty attaches this era,
        // anything else errors "bad specification").
        'I' => crate::devip::attach(spec),
        // U+00A4 occupies two UTF-8 bytes. Only attach is config-gated.
        #[cfg(dev_cap)]
        '¤' => Ok(crate::devcap::attach()),
        // pushssl hard-codes `#D`; it is available in every configuration.
        'D' => Ok(crate::devssl::attach()),
        #[cfg(dev_sd)]
        'S' => crate::devsd::attach(spec),
        // '#m' — the live two-VM mesh export/dial control (DIST-15
        // Part B): a ctl file starts the kernel listener or dials +
        // mounts into the caller's namespace.
        'm' => crate::mesh::attach(spec),
        'G' => crate::devgpu::attach(),
        #[cfg(dev_vport)]
        'P' => crate::devvirtioport::attach(),
        // '#A' — devaudio: the VirtIO-Sound tree over the backend the arch
        // bind published.  Without a bound device the attach errors, the
        // donor Enodev shape.
        'A' => crate::devaudio::attach(),
        // '#V' — devvm: the hypervisor tree over the arch's VmHypervisor
        // backend.  Without a bound backend the attach errors.
        'V' => crate::devvm::attach(),
        // Software memdraw everywhere; the `'v'` flush reaches the live 2D
        // scanout when the GPU bind published one.
        'i' => crate::devdraw::attach(),
        // '#M' — the boot-switch-gated in-kernel 9P2000.aead loopback mount
        // (SMP-13, D-28).  Dormant on every default boot: attach_root returns
        // the donor Enodev shape ("namec: unknown # device") when the exact
        // `aeadloop=1` boot token was absent.  When active it returns a fresh
        // fid-cloned DEV_MNT root chan, so userland reaches '#M/data0'..'#M/data7'
        // directly through the kernel device attach, surviving init's
        // rfork(RFCNAMEG)/newns with no writable /n in the read-only bootfs.paq.
        'M' => crate::aead_loop::attach_root(spec),
        #[cfg(test)]
        'x' => crate::mesh::chan_vfs::test_export_device::attach(spec),
        _ => Err("namec: unknown # device"),
    }
}

/// Host integration-test fixture dispatch: the in-memory 9P test backend
/// labels its chans with the production-allowed `DEV_SD` index while keeping
/// their real `devmnt` session/fid metadata.  This seam is compiled out of
/// every kernel target (`target_os = "none"`) and all non-debug host builds;
/// production classification still allows only `DEV_ROOT` and `DEV_SD`.
#[cfg(all(debug_assertions, not(target_os = "none")))]
#[inline]
fn dispatch_dev(c: &Chan) -> usize {
    if c.dev == DEV_SD
        && c.mnt.is_some()
        && c.path.starts_with(b"#S/test-export")
    {
        DEV_MNT
    } else {
        c.dev
    }
}

#[cfg(not(all(debug_assertions, not(target_os = "none"))))]
#[inline(always)]
fn dispatch_dev(c: &Chan) -> usize {
    c.dev
}

/// Retag a devmnt result with the caller's fixture device index when the
/// host-only fixture seam is active.
fn fixture_retag(result: Result<Chan>, from: &Chan) -> Result<Chan> {
    result.map(|mut c| {
        c.dev = from.dev;
        c
    })
}

fn fixture_retag_words(
    result: core::result::Result<Chan, Words>,
    from: &Chan,
) -> core::result::Result<Chan, Words> {
    result.map(|mut c| {
        c.dev = from.dev;
        c
    })
}

/// UTF-8 decode of the first rune (9k chartorune) — device chars include
/// multibyte runes ('æ' in "#æ" is two bytes; boot's fail-soft binds need
/// a clean unknown-device error, never a mis-parse).
fn first_rune(b: &[u8]) -> Result<(char, usize)> {
    let Some(&b0) = b.first() else { return Err("namec: empty # device") };
    let width = if b0 < 0x80 {
        1
    } else if b0 >= 0xF0 {
        4
    } else if b0 >= 0xE0 {
        3
    } else if b0 >= 0xC0 {
        2
    } else {
        return Err("namec: bad # device encoding");
    };
    if b.len() < width {
        return Err("namec: bad # device encoding");
    }
    let s = core::str::from_utf8(&b[..width]).map_err(|_| "namec: bad # device encoding")?;
    Ok((s.chars().next().unwrap(), width))
}

/// The per-device walk dispatch (the registry's twin): a resolved chan
/// knows its device by index.  devroot's walk needs the mounted-image
/// handle (stateless-per-call over the published image).
fn dev_walk(c: &Chan, comp: &[u8]) -> core::result::Result<Chan, Words> {
    match dispatch_dev(c) {
        DEV_ROOT => crate::devroot::root()
            .ok_or("namec: devroot not mounted")
            .and_then(|r| r.walk(c, comp))
            .map_err(Words::from),
        DEV_CONS => crate::devcons::walk(c, comp).map_err(Words::from),
        DEV_PROC => crate::devproc::walk(c, comp).map_err(Words::from),
        DEV_RAS => crate::devras::walk(c, comp).map_err(Words::from),
        DEV_ENV => crate::devenv::walk(c, comp).map_err(Words::from),
        DEV_PIPE => crate::devpipe::walk(c, comp).map_err(Words::from),
        DEV_DUP => crate::devdup::walk(c, comp).map_err(Words::from),
        DEV_SRV => crate::devsrv::walk(c, comp).map_err(Words::from),
        DEV_ETHER => crate::devether::walk(c, comp).map_err(Words::from),
        DEV_IP => crate::devip::walk(c, comp).map_err(Words::from),
        DEV_CAP => crate::devcap::walk(c, comp).map_err(Words::from),
        DEV_SSL => crate::devssl::walk(c, comp).map_err(Words::from),
        DEV_SD => crate::devsd::walk(c, comp).map_err(Words::from),
        DEV_MESH => crate::mesh::walk(c, comp).map_err(Words::from),
        DEV_GPU => crate::devgpu::walk(c, comp).map_err(Words::from),
        DEV_VIRTIO_PORT => crate::devvirtioport::walk(c, comp).map_err(Words::from),
        DEV_DRAW => crate::devdraw::walk(c, comp).map_err(Words::from),
        DEV_AUDIO => crate::devaudio::walk(c, comp).map_err(Words::from),
        DEV_VM => crate::devvm::walk(c, comp).map_err(Words::from),
        // A walk into a mounted tree is a Twalk RPC (devmnt — the
        // mount entry's `to` chan carries the session + the attach fid).
        DEV_MNT => fixture_retag_words(crate::devmnt::walk(c, comp), c),
        #[cfg(test)]
        crate::mesh::chan_vfs::test_export_device::DEV => {
            crate::mesh::chan_vfs::test_export_device::walk(c, comp).map_err(Words::from)
        }
        _ => Err(Words::from("namec: chan with unknown device index")),
    }
}

/// The bounded DEV_MNT walk (the union's soft-probe budget); every other
/// device keeps its own read semantics.
fn dev_walk_with_deadline(
    c: &Chan,
    comp: &[u8],
    deadline_ms: u64,
) -> core::result::Result<Chan, Words> {
    if dispatch_dev(c) == DEV_MNT && deadline_ms > 0 {
        fixture_retag_words(
            crate::devmnt::walk_with_deadline(c, comp, deadline_ms),
            c,
        )
    } else {
        dev_walk(c, comp)
    }
}

/// r9's canonical timeout words: a transport deadline, a devip expiry, or any
/// string carrying the marker phrases.
fn is_timeout_err(err: &Words) -> bool {
    let bytes = err.as_bytes();
    bytes == b"connection timed out"
        || bytes == b"devmnt: read deadline expired"
        || bytes.windows(9).any(|w| w == b"timed out")
        || bytes.windows(16).any(|w| w == b"deadline expired")
}

/// Map the checkpoint mount configuration onto the chain's rank-private
/// target layers (MCREATE members in a union; the sole member for a
/// single-member mount) and return the selected chain index.  Refuses a
/// layer_count mismatch, an absent target layer, or a degraded selected
/// layer instead of relocating the rank's output.
fn checkpoint_chain_index(
    chain: &[MountEntry],
    config: &CheckpointMountConfig,
    cache: Option<&crate::pgrp::UnionCache>,
) -> core::result::Result<usize, &'static str> {
    config.validate().map_err(|_| "checkpoint: invalid layer configuration")?;
    let is_union = chain.len() > 1;
    let mut targets = Vec::new();
    for (index, entry) in chain.iter().enumerate() {
        if !is_union || entry.mflag & crate::dat::MCREATE != 0 {
            targets.push(index);
        }
    }
    if targets.is_empty() {
        return Err("checkpoint: no rank-private target layer");
    }
    let selected = crate::union::select_checkpoint_target(config, targets.len())
        .map_err(|_| "checkpoint: layer count does not match targets")?;
    let index = targets[selected];
    if cache.is_some_and(|cache| cache.is_layer_degraded(index)) {
        return Err("checkpoint: selected layer degraded");
    }
    Ok(index)
}

/// Walk one component on the checkpoint mount's selected rank-private target
/// layer.  Soft layers get the bounded probe deadline; a timeout marks the
/// selected layer degraded through the union coordinator and fails closed
/// (never falls through to another member).
fn checkpoint_walk_layer(
    c: &Chan,
    chain: &[MountEntry],
    config: &CheckpointMountConfig,
    cache: Option<&crate::pgrp::UnionCache>,
    name: &[u8],
) -> core::result::Result<Chan, Words> {
    let index = checkpoint_chain_index(chain, config, cache).map_err(Words::from)?;
    let Some(member) = chain.get(index) else {
        return Err(Words::from("checkpoint: selected layer is gone"));
    };
    legacy_gate(&member.to).map_err(|_| Words::from("permission denied: RFNOLEGACY"))?;
    let mut base = member.to.op_clone();
    base.path = c.path.clone();
    let soft = member.mflag & MNT_MESH_SOFT != 0;
    let walked = if soft {
        dev_walk_with_deadline(&base, name, SOFT_PROBE_DEADLINE_MS)
    } else {
        dev_walk(&base, name)
    };
    match walked {
        Ok(nc) => Ok(nc),
        Err(err) if soft && is_timeout_err(&err) => {
            if let Some(cache) = cache {
                cache.mark_degraded_and_invalidate(index);
            }
            Err(Words::from("checkpoint: selected layer degraded"))
        }
        Err(err) => Err(err),
    }
}

/// Both architectures' PREAD(50) and each union member use this dispatch.
/// Each device reads what its qid names:
/// devcons its files (cons through the cooked/raw input path, a
/// directory its stat-wire listing), devroot the paqfs image at the
/// chan's entry, devproc the listings and the per-pid files, devenv the
/// operating proc's group, devpipe the end's queue (blocking on empty),
/// devdup the calling proc's open fds, devsrv the registry, devether and
/// devip their /net trees, devmnt chunked Treads over the session
/// (blocking — the pipe read schedules the server proc), devcap its
/// listings (the hash files are write-only), devssl the decrypted data,
/// devsd a unit's ctl text and its data at the offset.  devip drains the
/// stack's debt first (contract §12.1's idle corner); a missing devroot
/// image is "devroot: not mounted", the words the arches' arms had.
pub fn dev_read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    match dispatch_dev(c) {
        DEV_ROOT => match crate::devroot::root() {
            Some(root) => root.read(c, buf, offset),
            None => Err("devroot: not mounted"),
        },
        DEV_CONS => crate::devcons::read(c, buf, offset),
        DEV_PROC => crate::devproc::read(c, buf, offset),
        DEV_RAS => crate::devras::read(c, buf, offset),
        DEV_ENV => crate::devenv::read(c, buf, offset),
        DEV_PIPE => crate::devpipe::read(c, buf, offset),
        DEV_DUP => crate::devdup::read(c, buf, offset),
        DEV_SRV => crate::devsrv::read(c, buf, offset),
        DEV_ETHER => crate::devether::read(c, buf, offset),
        DEV_IP => {
            crate::devip::stack::drain_debt_if_set();
            crate::devip::read(c, buf, offset)
        }
        DEV_MNT => crate::devmnt::read(c, buf, offset),
        DEV_CAP => crate::devcap::read(c, buf, offset),
        DEV_SSL => crate::devssl::read(c, buf, offset),
        DEV_SD => crate::devsd::read(c, buf, offset),
        DEV_MESH => crate::mesh::read(c, buf, offset),
        DEV_GPU => crate::devgpu::read(c, buf, offset),
        DEV_VIRTIO_PORT => crate::devvirtioport::read(c, buf, offset),
        DEV_DRAW => crate::devdraw::read(c, buf, offset),
        DEV_AUDIO => crate::devaudio::read(c, buf, offset),
        DEV_VM => crate::devvm::read(c, buf, offset),
        #[cfg(test)]
        crate::mesh::chan_vfs::test_export_device::DEV => {
            crate::mesh::chan_vfs::test_export_device::read(c, buf, offset)
        }
        _ => Err("pread: unknown device"),
    }
}

/// One read of an op-referenced fd (PREAD(50)): a directory opened at a
/// union reads through its members; every other chan is its device's, at
/// the offset given or — u64::MAX, the pread convention — the chan's own,
/// which the device then advances.
pub fn pread(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    match c.union_dir.clone() {
        Some(union) => union_read(&union, c, buf, offset),
        None => dev_read(c, buf, offset),
    }
}

/// The per-device write dispatch — PWRITE(51) over an op-referenced fd,
/// in port so both architectures share one device list (the arch side
/// keeps devcap's dynamic-error arm and calls here for everything else).
/// Each device writes what its qid names, at the offset given; the
/// streaming devices (cons, ssl, mesh) ignore it, as before.
pub fn dev_write(c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64> {
    match dispatch_dev(c) {
        DEV_CONS => crate::devcons::write(c, buf),
        DEV_ROOT => Err("devroot: read-only filesystem"),
        DEV_PROC => crate::devproc::write(c, buf),
        DEV_RAS => Err("devras: read-only filesystem"),
        DEV_ENV => crate::devenv::write(c, buf, offset),
        DEV_PIPE => crate::devpipe::write(c, buf, offset),
        DEV_DUP => Err("devdup: not writable (open #d/N to reach the fd)"),
        DEV_SRV => crate::devsrv::write(c, buf, offset),
        DEV_ETHER => crate::devether::write(c, buf, offset),
        DEV_IP => {
            crate::devip::stack::drain_debt_if_set();
            crate::devip::write(c, buf, offset)
        }
        DEV_MNT => crate::devmnt::write(c, buf, offset),
        DEV_SSL => crate::devssl::write(c, buf),
        DEV_SD => crate::devsd::write(c, buf, offset),
        DEV_MESH => crate::mesh::write(c, buf),
        DEV_GPU => crate::devgpu::write(c, buf, offset),
        DEV_VIRTIO_PORT => crate::devvirtioport::write(c, buf, offset),
        DEV_DRAW => crate::devdraw::write(c, buf, offset),
        DEV_AUDIO => crate::devaudio::write(c, buf, offset),
        DEV_VM => crate::devvm::write(c, buf, offset),
        #[cfg(test)]
        crate::mesh::chan_vfs::test_export_device::DEV => {
            crate::mesh::chan_vfs::test_export_device::write(c, buf, offset)
        }
        _ => Err("pwrite: unknown device"),
    }
}

/// One write of an op-referenced fd (PWRITE(51)).
pub fn pwrite(c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64> {
    dev_write(c, buf, offset)
}

/// A directory's union, as an open descriptor reads it — the donor's
/// union-read state on the chan (9/port/sysfile.c:323 `unionread`):
/// `umh` the mount head, `uri` the member's index, `umc` that member's
/// opened chan. A directory read advances through the entire chain.
pub struct UnionRead {
    /// The members in chain order, unopened: copies of the mount table's
    /// chans as the chain stood at the opening.  A mount's member is read
    /// through a fid of its own (`redirect_clone`), never the table's.
    members: Vec<Chan>,
    /// The member being read.
    uri: usize,
    /// That member, opened OREAD once it is read.
    umc: Option<Chan>,
    /// Entry names already yielded by earlier (higher-priority) union members.
    seen: BTreeSet<Vec<u8>>,
}

impl UnionRead {
    /// The union before its first read.
    fn new(members: Vec<Chan>) -> UnionRead {
        UnionRead { members, uri: 0, umc: None, seen: BTreeSet::new() }
    }

    /// unionrewind: back to the first member, the one open closed.
    fn rewind(&mut self) {
        if let Some(umc) = self.umc.take() {
            close_chan(&umc);
        }
        self.uri = 0;
        self.seen.clear();
    }

    /// Filter complete stat(5) records in `buf[..n]` in place, dropping any entry
    /// whose name was already yielded by an earlier (higher-priority) union member.
    /// Returns `(consumed, kept)`: `consumed` stops at the last whole stat record
    /// so a member that slices directory listings mid-record is re-read cleanly on
    /// the next call instead of leaking a truncated record to userland.
    fn dedup_stat_records(&mut self, buf: &mut [u8], n: usize) -> (usize, usize) {
        let mut pos = 0usize;
        let mut out = 0usize;
        while pos + 2 <= n {
            let rec_size = u16::from_le_bytes([buf[pos], buf[pos + 1]]) as usize;
            let total = 2 + rec_size;
            if rec_size < 41 {
                if pos == 0 {
                    return (n, n);
                }
                break;
            }
            if pos + total > n {
                if pos == 0 {
                    return (n, n);
                }
                break;
            }
            let name_len = u16::from_le_bytes([buf[pos + 41], buf[pos + 42]]) as usize;
            let keep = if 43 + name_len <= total {
                let name = &buf[pos + 43..pos + 43 + name_len];
                if self.seen.contains(name) {
                    false
                } else {
                    self.seen.insert(name.to_vec());
                    true
                }
            } else {
                true
            };
            if keep {
                if out != pos {
                    buf.copy_within(pos..pos + total, out);
                }
                out += total;
            }
            pos += total;
        }
        (pos, out)
    }

    /// unionread: the next bytes of the union — the member's own read at
    /// the member's offset, deduplicating names shadowed by earlier members.
    fn read(&mut self, buf: &mut [u8]) -> u64 {
        while self.uri < self.members.len() {
            if self.umc.is_none() {
                self.umc = self.open_member();
                if self.umc.is_none() {
                    self.uri += 1;
                    continue;
                }
            }
            let n = {
                let Some(member) = self.umc.as_mut() else {
                    continue;
                };
                dev_read(member, buf, member.offset).unwrap_or(0)
            };
            if n > 0 {
                let (consumed, kept) = self.dedup_stat_records(buf, n as usize);
                if let Some(member) = self.umc.as_mut() {
                    member.offset += if consumed > 0 { consumed as u64 } else { n };
                }
                if kept > 0 {
                    return kept as u64;
                }
                continue;
            }
            if let Some(spent) = self.umc.take() {
                close_chan(&spent);
            }
            self.uri += 1;
        }
        0
    }

    /// The member `uri` opened OREAD — the donor's `cclone(mount->to)`
    /// then `devtab[...]->open(umc, OREAD)`, none when either is
    /// refused.  A mount's member is read through a fid of its own,
    /// never the table's; the opened chan shares that fid (devmnt::open),
    /// so the clone's own drop is no close — but when the open is
    /// refused the fid it minted is clunked here (the donor's loop closes
    /// the half-made member as it advances).  A device's open mints its
    /// chan off the table's own: nothing is cloned.
    fn open_member(&self) -> Option<Chan> {
        let member = &self.members[self.uri];
        if dispatch_dev(member) != DEV_MNT {
            return open_chan(member, crate::dat::OREAD).ok();
        }
        let clone = redirect_clone(member).ok()?;
        match open_chan(&clone, crate::dat::OREAD) {
            Ok(opened) => Some(opened),
            Err(_) => {
                close_chan(&clone);
                None
            }
        }
    }
}

impl Drop for UnionRead {
    /// The last descriptor's close (the donor's chanfree): the member
    /// being read is closed — a mount's Tclunk — and each member's copy
    /// with it.  The copies are the chain snapshot's dups (pgrp.rs's
    /// chain_snapshot), so close_chan gives each back what its dup took
    /// (a mount's fid is clunked if this was its last reference).  (The
    /// corner `Chan::drop_op_ref` records applies: a close racing an op
    /// on the fd runs this under the fd-group lock.)
    fn drop(&mut self) {
        if let Some(umc) = self.umc.take() {
            close_chan(&umc);
        }
        for member in &mut self.members {
            member.ring = None;
            close_chan(member);
        }
    }
}

/// RAII guard for a `pgrp` mount-chain snapshot (`chain_snapshot` /
/// `union_snapshot`).  Every `MountEntry.to` in the snapshot was produced by
/// `Chan::dup()`, which increments device open counts (`DEV_PIPE`, `DEV_SSL`,
/// `DEV_IP`, `DEV_ETHER`, `DEV_GPU`, `DEV_DRAW`, `DEV_VM`) and clones `mnt_fid`
/// / `rclose` `Arc`s.  Unless handed off to `UnionRead` via `into_members()`,
/// dropping the snapshot outside `pg.lock` balances each `dup()` via
/// `close_chan`.
struct ChainSnap(Vec<MountEntry>);

impl ChainSnap {
    fn as_slice(&self) -> &[MountEntry] {
        &self.0
    }

    fn into_members(mut self) -> Vec<Chan> {
        core::mem::take(&mut self.0).into_iter().map(|entry| entry.to).collect()
    }
}

impl Drop for ChainSnap {
    fn drop(&mut self) {
        for entry in &mut self.0 {
            entry.to.ring = None;
            close_chan(&entry.to);
        }
    }
}

/// A directory read at a union (the donor sysfile.c `read`'s
/// `else if(c->umh) nn = unionread(c, p, n)`): offset 0 rewinds
/// (unionrewind); any other offset is not passed to the members — the
/// union reads on from where it stands.  The chan's offset advances by
/// what came back whoever gave the offset (the donor's `c->qid.type &
/// QTDIR || offp == nil`), so a streaming read after one placed at 0
/// reads on.  One reader at a time: a second parks and retries (devmnt's
/// contention park), never spins — the reader may be blocked in a
/// member's RPC.
fn union_read(
    union: &BusyCell<UnionRead>,
    c: &mut Chan,
    buf: &mut [u8],
    offset: u64,
) -> Result<u64> {
    let at = if offset == u64::MAX { c.offset } else { offset };
    let mut guard = loop {
        match union.enter() {
            Some(guard) => break guard,
            None => crate::devmnt::contention_park("namec: union directory is being read")?,
        }
    };
    if at == 0 {
        guard.rewind();
    }
    let n = guard.read(buf);
    drop(guard);
    c.offset += n;
    Ok(n)
}

/// Resolve `path` to a Chan.
///
/// LOCKING: the mount-table consults take the pgrp lock PER
/// CONSULT (snapshot the union chain via chain_snapshot, drop the lock,
/// then walk) — the lock is NEVER held across a device walk.  A walk into
/// a mounted tree is a devmnt Twalk RPC that BLOCKS mid-syscall (the pipe
/// read schedules the server proc); holding the pgrp lock across it
/// deadlocks the moment any 9P server proc sharing this pgrp (a fork()
/// child without RFNAMEG) takes the lock while serving.  This is
/// sys_mount's documented discipline ("NO pgrp lock is held across the
/// RPC") applied to resolution itself.
///
/// FID SWEEP: every DEV_MNT chan this walk MINTS and
/// walks PAST (walk-step results + redirect clones) collects in `swept`
/// and is devmnt::clunk_if_last'd on EVERY exit — Ok and Err alike.  The
/// Arc count is the second line of the discipline: the entry dup
/// (Arc-shares the caller's slash/dot fid), chain-snapshot clones (the
/// mount table's fid), and the RETURNED chan are structurally never
/// clunked here (the count is never 1 for the shared cases; the returned
/// chan is not in the sweep).
pub fn namec(
    path: &[u8],
    slash: &Chan,
    dot: &Chan,
    pg: &Lock<Pgrp>,
    mode: NamecMode,
) -> core::result::Result<Chan, Words> {
    if path.is_empty() {
        return Err(Words::from("namec: empty file name"));
    }
    let mut nomount = false;
    let (mut c, rest_start): (Chan, usize) = match path[0] {
        b'#' => {
            nomount = true;
            let (rune, w) = first_rune(&path[1..]).map_err(Words::from)?;
            // RFNOMNT sandboxing (the donor's namec): pipes, this process's
            // fds and env, cons and proc stay reachable; nothing else.
            let noattach = {
                let node = LockNode::new();
                pg.lock(&node).noattach()
            };
            if noattach && !"|decp".contains(rune) {
                return Err(Words::from(ENOATTACH));
            }
            let after = &path[1 + w..];
            let (spec, rest_start) = match after.iter().position(|&b| b == b'/') {
                Some(i) => (&after[..i], 1 + w + i + 1),
                None => (after, path.len()),
            };
            (registry_attach(rune, spec).map_err(Words::from)?, rest_start)
        }
        b'/' => (slash.dup(), 1),
        _ => (dot.dup(), 0),
    };

    let mut swept: alloc::vec::Vec<Chan> = alloc::vec::Vec::new();
    let result = match legacy_gate(&c) {
        Ok(()) => namec_walk(&mut c, path, rest_start, nomount, pg, mode, &mut swept),
        Err(err) => Err(err),
    };
    for s in swept.drain(..) {
        crate::devmnt::clunk_if_last(&s);
    }
    match result {
        Ok(()) => Ok(c),
        Err(msg) => {
            // The in-flight chan never reaches the caller — sweep it too
            // (clunk_if_last's count check protects the entry dup).
            crate::devmnt::clunk_if_last(&c);
            Err(msg)
        }
    }
}

/// The next non-empty slash-delimited component of `path` starting at `*pos`,
/// together with its ending byte offset in `path` (the donor `parsename`'s
/// `e.prefix + e.off[i]`).
fn next_component<'a>(path: &'a [u8], pos: &mut usize) -> Option<(&'a [u8], usize)> {
    while *pos < path.len() && path[*pos] == b'/' {
        *pos += 1;
    }
    if *pos >= path.len() {
        return None;
    }
    let start = *pos;
    while *pos < path.len() && path[*pos] != b'/' {
        *pos += 1;
    }
    Some((&path[start..*pos], *pos))
}

/// Format an error against `path[..prefix_len]` via `namelenerror` when at
/// least one element has been walked (donor `e.nerror > 0`), or return it
/// bare when `prefix_len == 0` (`e.nerror == 0`).
fn prefix_err(path: &[u8], prefix_len: usize, err: Words) -> Words {
    if prefix_len > 0 { namelenerror(path, prefix_len, err.as_bytes()) } else { err }
}

/// The walk loop + final-component redirect (namec's body, factored so
/// the fid sweep has ONE exit tail).  `c` is mutated in place; every
/// walked-past DEV_MNT chan is pushed to `swept` (clunked by the caller
/// on any exit).
fn namec_walk(
    c: &mut Chan,
    path: &[u8],
    rest_start: usize,
    nomount: bool,
    pg: &Lock<Pgrp>,
    mode: NamecMode,
    swept: &mut alloc::vec::Vec<Chan>,
) -> core::result::Result<(), Words> {
    // Walk the components (9k walk's loop): before each device walk,
    // cross a mount point if the current chan sits on one — then try the
    // component in the union chain's order (the crossing's head first, the
    // underlying dir in chain position, MAFTER tails last).  The
    // chain is SNAPSHOTED under a per-consult lock; the walks below run
    // lock-free.
    let mut pos = rest_start;
    let mut prev_end = 0usize;
    while let Some((comp, end)) = next_component(path, &mut pos) {
        if let Err(err) = legacy_gate(c) {
            return Err(prefix_err(path, prev_end, err));
        }
        if c.qid.typ & QTDIR == 0 {
            return Err(prefix_err(path, prev_end, Words::from("not a directory")));
        }
        let (chain, union_cache, checkpoint) = if nomount {
            (None, None, None)
        } else {
            let node = LockNode::new();
            let guard = pg.lock(&node);
            match guard.checkpoint_snapshot(c) {
                Some((entries, cache, checkpoint)) => {
                    (Some(ChainSnap(entries)), cache, checkpoint)
                }
                None => (None, None, None),
            }
        };
        // "." is the devwalk Accept arm (9k dev.c devwalk:
        // `strcmp(n, ".") == 0` keeps the current qid) — AFTER the mount
        // consultation, so "x/." (and ps's chdir("/proc") + open("."))
        // resolves to the UNION HEAD (the devproc attach), not the
        // underlying dir.  ".." stays unhandled (no measured caller this
        // era — the device walk errors loudly).
        if comp == b"." {
            if let Some(chain) = chain {
                let Some(head) = chain.as_slice().first() else {
                    return Err(prefix_err(
                        path,
                        prev_end,
                        Words::from("namec: empty union chain"),
                    ));
                };
                // DEV_MNT heads are fid-CLONED, never bare-dup'd —
                // the redirect's open/close lifecycle must not touch the
                // mount table's server-side fid (devmnt::clone_chan).
                legacy_gate(&head.to).map_err(|e| prefix_err(path, prev_end, e))?;
                let mut nc = redirect_clone(&head.to)
                    .map_err(|e| prefix_err(path, prev_end, Words::from(e)))?;
                nc.path = c.path.clone();
                let old = core::mem::replace(c, nc);
                if dispatch_dev(&old) == DEV_MNT {
                    swept.push(old);
                }
            } else if dispatch_dev(c) == DEV_MNT {
                let mut nc = crate::devmnt::clone_chan(c)
                    .map_err(|e| prefix_err(path, prev_end, Words::from(e)))?;
                nc.path = c.path.clone();
                let old = core::mem::replace(c, nc);
                swept.push(old);
            }
            prev_end = end;
            continue;
        }
        if let Some(chain) = chain {
            let walked = if let Some(config) = checkpoint {
                checkpoint_walk_layer(c, chain.as_slice(), &config, union_cache.as_ref(), comp)
            } else if let Some(cache) = &union_cache {
                union_walk(c, comp, chain.as_slice(), cache)
            } else {
                let mut walked = None;
                let mut last_err = Words::from("namec: empty union chain");
                for entry in chain.as_slice() {
                    // Re-root the chain entry's path at the mount point so the
                    // walked chan carries the caller-visible path (fd2path's
                    // future input; deeper mount points match on it).
                    if legacy_gate(&entry.to).is_err() {
                        last_err = Words::from("permission denied: RFNOLEGACY");
                        continue;
                    }
                    let mut base = entry.to.op_clone();
                    base.path = c.path.clone();
                    // The donor's ewalk loop (9/port/chan.c:1071-1077): every
                    // error in a member moves on to the next; when all members
                    // fail, the last member's words stand behind the failing
                    // path prefix.
                    match dev_walk(&base, comp) {
                        Ok(nc) => {
                            walked = Some(nc);
                            break;
                        }
                        Err(err) => {
                            last_err = err;
                        }
                    }
                }
                walked.ok_or(last_err)
            };
            let nc = walked.map_err(|err| namelenerror(path, end, err.as_bytes()))?;
            let old = core::mem::replace(c, nc);
            if dispatch_dev(&old) == DEV_MNT {
                swept.push(old);
            }
            prev_end = end;
            continue;
        }
        match dev_walk(c, comp) {
            Ok(nc) => {
                let old = core::mem::replace(c, nc);
                if dispatch_dev(&old) == DEV_MNT {
                    swept.push(old);
                }
                prev_end = end;
            }
            Err(err) => return Err(namelenerror(path, end, err.as_bytes())),
        }
    }

    // The final component's mount crossing (chan.c's namec tail):
    // open/stat-style resolution lands on the union head; bind targets and
    // chdir stay before the mount point. Snapshot under the group lock,
    // then clone a mounted head's server-side fid outside it: the redirected
    // open and close must not consume the mount table's fid.
    if !nomount
        && mode != NamecMode::MountTarget
        && mode != NamecMode::ToDir
    {
        let chain = {
            let node = LockNode::new();
            let guard = pg.lock(&node);
            guard.chain_snapshot(c).map(ChainSnap)
        };
        if let Some(chain) = chain {
            let Some(head) = chain.as_slice().first() else {
                return Err(prefix_err(path, prev_end, Words::from("namec: empty union chain")));
            };
            if let Err(err) = legacy_gate(&head.to) {
                return Err(prefix_err(path, prev_end, err));
            }
            let mut nc =
                redirect_clone(&head.to).map_err(|e| prefix_err(path, prev_end, Words::from(e)))?;
            nc.path = c.path.clone();
            // A directory opened at a union of two or more members reads
            // through the chain as it stands at open time.
            // One member is no union — the redirect alone reads it.
            if mode == NamecMode::Open && nc.qid.typ & QTDIR != 0 && chain.as_slice().len() > 1 {
                let mut members = chain.into_members();
                // A flagged caller's union listing skips legacy members, as its walks do.
                if current_no_legacy() {
                    members.retain_mut(|m| {
                        if m.untrusted_wire {
                            m.ring = None;
                            close_chan(m);
                        }
                        !m.untrusted_wire
                    });
                }
                if members.len() > 1 {
                    nc.union_dir = Some(Arc::new(BusyCell::new(UnionRead::new(members))));
                } else {
                    for m in &mut members {
                        m.ring = None;
                        close_chan(m);
                    }
                }
            }
            let old = core::mem::replace(c, nc);
            if dispatch_dev(&old) == DEV_MNT {
                swept.push(old);
            }
        }
    }
    Ok(())
}

/// The mount-redirect chan: a DEV_MNT head is fid-cloned (its own
/// server-side fid — devmnt::clone_chan, the zero-name Twalk idiom); every
/// other device value-dups as before.  pub for sys_create's dot redirect.
pub fn redirect_clone(c: &Chan) -> Result<Chan> {
    legacy_gate(c).map_err(|_| "permission denied: RFNOLEGACY")?;
    if dispatch_dev(c) == DEV_MNT {
        fixture_retag(crate::devmnt::clone_chan(c), c)
    } else {
        Ok(c.dup())
    }
}

/// A single-component walk from an already-resolved chan through the
/// device dispatch (sys_create's final-component probe).  No
/// mount-point consultation — the caller's parent already resolved with
/// the union semantics it needed.
pub fn walk_one(c: &Chan, name: &[u8]) -> core::result::Result<Chan, Words> {
    legacy_gate(c)?;
    dev_walk(c, name)
}

/// The per-probe soft-mount budget: short enough to fail over cleanly, long
/// enough for a healthy LAN/L2 hop.
pub const SOFT_PROBE_DEADLINE_MS: u64 = 1_000;

/// The live kernel union probe: walk each member the coordinator selected,
/// in chain order.  The walked chan is kept beside the qid answer so the
/// caller can return the exact member (the qid alone cannot rebuild a
/// DEV_MNT fid).
struct ChainProbe<'a> {
    chain: &'a [MountEntry],
    path: &'a [u8],
    walked: Vec<Option<Chan>>,
    last_err: Option<Words>,
}

impl<'a> ChainProbe<'a> {
    fn new(chain: &'a [MountEntry], path: &'a [u8]) -> ChainProbe<'a> {
        ChainProbe { chain, path, walked: (0..chain.len()).map(|_| None).collect(), last_err: None }
    }

    fn take(&mut self, layer: usize) -> Option<Chan> {
        self.walked.get_mut(layer).and_then(Option::take)
    }
}

impl Drop for ChainProbe<'_> {
    fn drop(&mut self) {
        // Speculative non-winners hold real DEV_MNT fids: clunk the last refs.
        for slot in &mut self.walked {
            if let Some(ch) = slot.take() {
                crate::devmnt::clunk_if_last(&ch);
            }
        }
    }
}

impl UnionProbe for ChainProbe<'_> {
    fn probe(&mut self, name: &[u8], layers: &[usize], deadline_ms: u64) -> Vec<ProbeAnswer> {
        let mut answers = Vec::with_capacity(layers.len());
        for &layer in layers {
            let Some(entry) = self.chain.get(layer) else { continue };
            if legacy_gate(&entry.to).is_err() {
                self.last_err = Some(Words::from("permission denied: RFNOLEGACY"));
                answers.push(ProbeAnswer { layer, result: Err(UnionError::NoMatch) });
                continue;
            }
            let mut base = entry.to.op_clone();
            base.path = self.path.to_vec();
            let soft = entry.mflag & MNT_MESH_SOFT != 0;
            let walked = if soft && deadline_ms > 0 {
                dev_walk_with_deadline(&base, name, deadline_ms)
            } else {
                dev_walk(&base, name)
            };
            match walked {
                Ok(nc) => {
                    let qid = nc.qid;
                    self.walked[layer] = Some(nc);
                    answers.push(ProbeAnswer { layer, result: Ok(qid) });
                }
                Err(err) => {
                    let timed_out = soft && is_timeout_err(&err);
                    self.last_err = Some(err);
                    let result = if timed_out {
                        Err(UnionError::TimedOut)
                    } else {
                        Err(UnionError::NoMatch)
                    };
                    answers.push(ProbeAnswer { layer, result });
                }
            }
        }
        answers
    }
}

/// Walk one resolved union layer, re-rooted at the mount point.  Soft layers
/// get the bounded per-probe budget; everything else keeps its own semantics.
fn walk_union_layer(
    c: &Chan,
    chain: &[MountEntry],
    layer: usize,
    name: &[u8],
    deadline_ms: u64,
) -> core::result::Result<Chan, Words> {
    let Some(member) = chain.get(layer) else {
        return Err(Words::from("namec: cached union layer is gone"));
    };
    legacy_gate(&member.to).map_err(|_| Words::from("permission denied: RFNOLEGACY"))?;
    let mut base = member.to.op_clone();
    base.path = c.path.clone();
    if member.mflag & MNT_MESH_SOFT != 0 && deadline_ms > 0 {
        dev_walk_with_deadline(&base, name, deadline_ms)
    } else {
        dev_walk(&base, name)
    }
}

/// Resolve one component through the union coordinator: skip nothing (the
/// live tree publishes no Roaring filters yet), probe the matching members
/// under the soft-probe budget, and return the highest-priority member's
/// chan; a cached route walks only the winner, failing over if it has gone
/// silent.
fn union_walk(
    c: &Chan,
    name: &[u8],
    chain: &[MountEntry],
    cache: &crate::pgrp::UnionCache,
) -> core::result::Result<Chan, Words> {
    let mut probe = ChainProbe::new(chain, &c.path);
    match cache.resolve_route_with_deadline(c.qid.path, name, &mut probe, SOFT_PROBE_DEADLINE_MS) {
        Ok(entry) => {
            if let Some(nc) = probe.take(entry.layer as usize) {
                return Ok(nc);
            }
            // A cached route: walk only the layer it names.
            let layer = entry.layer as usize;
            let soft = chain.get(layer).is_some_and(|m| m.mflag & MNT_MESH_SOFT != 0);
            match walk_union_layer(c, chain, layer, name, SOFT_PROBE_DEADLINE_MS) {
                Ok(nc) => Ok(nc),
                Err(err) if soft && is_timeout_err(&err) => {
                    // The cached soft layer went silent: degrade + invalidate,
                    // then resolve once more so the walk fails over cleanly.
                    cache.mark_degraded_and_invalidate(layer);
                    let mut retry = ChainProbe::new(chain, &c.path);
                    match cache.resolve_route_with_deadline(
                        c.qid.path,
                        name,
                        &mut retry,
                        SOFT_PROBE_DEADLINE_MS,
                    ) {
                        Ok(entry) => {
                            if let Some(nc) = retry.take(entry.layer as usize) {
                                return Ok(nc);
                            }
                            walk_union_layer(
                                c,
                                chain,
                                entry.layer as usize,
                                name,
                                SOFT_PROBE_DEADLINE_MS,
                            )
                        }
                        Err(UnionError::NoMatch) => Err(retry
                            .last_err
                            .clone()
                            .unwrap_or_else(|| Words::from("namec: no union member matched"))),
                        Err(_) => Err(Words::from("namec: union soft mount timed out")),
                    }
                }
                Err(err) => Err(err),
            }
        }
        Err(UnionError::NoMatch) => Err(probe
            .last_err
            .clone()
            .unwrap_or_else(|| Words::from("namec: no union member matched"))),
        Err(_) => Err(Words::from("namec: union soft mount timed out")),
    }
}

/// Probe sys_create's final component across the union before creating:
/// an existing file may be in a later member. Snapshot under the pgrp lock
/// and walk after unlocking. `nomount` bypasses mounts for `#` paths.
pub fn walk_one_union(
    c: &Chan,
    name: &[u8],
    pg: &Lock<Pgrp>,
    nomount: bool,
) -> core::result::Result<Chan, Words> {
    legacy_gate(c)?;
    if nomount {
        return dev_walk(c, name);
    }
    let (chain, union_cache, checkpoint) = {
        let node = LockNode::new();
        let guard = pg.lock(&node);
        match guard.checkpoint_snapshot(c) {
            Some((entries, cache, checkpoint)) => {
                (Some(ChainSnap(entries)), cache, checkpoint)
            }
            None => (None, None, None),
        }
    };
    if let (Some(chain), Some(config)) = (&chain, &checkpoint) {
        return checkpoint_walk_layer(c, chain.as_slice(), config, union_cache.as_ref(), name);
    }
    if let (Some(chain), Some(cache)) = (&chain, &union_cache) {
        return union_walk(c, name, chain.as_slice(), cache);
    }
    let Some(chain) = chain else {
        return dev_walk(c, name);
    };
    let mut last_err = Words::from("namec: empty union chain");
    for entry in chain.as_slice() {
        if legacy_gate(&entry.to).is_err() {
            last_err = Words::from("permission denied: RFNOLEGACY");
            continue;
        }
        // Re-root the member at the mount point (the multi-component
        // walker's shape: the walked chan carries the caller-visible
        // path so deeper mount points match on it).  Failed member
        // bases drop unclunked exactly like the walker's — the entry
        // dup Arc-shares the mount table's fid (never the last ref).
        let mut base = entry.to.op_clone();
        base.path = c.path.clone();
        match dev_walk(&base, name) {
            Ok(nc) => return Ok(nc),
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

/// The open dispatch for a resolved chan (per-device open by dev index —
/// the registry's twin).  Each device's open enforces its own mode
/// discipline (devroot rejects write-side modes and OTRUNC; the flag bits
/// beyond the access mode are the device's business per 9k convention).
/// devenv gets the FULL mode (its open honors OTRUNC — the setenv flow's
/// create-on-existing → OTRUNC-open fallback per 9k chan.c Acreate).
pub fn open_chan(c: &Chan, mode: u32) -> Result<Chan> {
    legacy_gate(c).map_err(|_| "permission denied: RFNOLEGACY")?;
    let access = mode & crate::dat::OMASK;
    let mut opened = match dispatch_dev(c) {
        DEV_ROOT => {
            if mode & crate::dat::OTRUNC != 0 {
                return Err("devroot: read-only filesystem");
            }
            crate::devroot::root().ok_or("namec: devroot not mounted")?.open(c, access)?
        }
        DEV_CONS => crate::devcons::open(c, access)?,
        // devproc/devras get the full mode so the open-time OBIN latch
        // reaches the per-open format state (ASCII remains the default).
        DEV_PROC => crate::devproc::open(c, mode)?,
        DEV_RAS => crate::devras::open(c, mode)?,
        DEV_ENV => crate::devenv::open(c, mode)?,
        DEV_PIPE => crate::devpipe::open(c, access)?,
        DEV_DUP => crate::devdup::open(c, access)?,
        DEV_SRV => crate::devsrv::open(c, mode)?,
        DEV_ETHER => crate::devether::open(c, access)?,
        // devip gets the FULL mode (its ndb file honors OTRUNC —
        // contract §2's zero-on-open; the devenv precedent).
        DEV_IP => crate::devip::open(c, mode)?,
        DEV_CAP => crate::devcap::open(c, access)?,
        DEV_SSL => crate::devssl::open(c, access)?,
        DEV_SD => crate::devsd::open(c, access)?,
        DEV_MESH => crate::mesh::open(c, mode)?,
        DEV_GPU => crate::devgpu::open(c, access)?,
        DEV_VIRTIO_PORT => crate::devvirtioport::open(c, access)?,
        DEV_DRAW => crate::devdraw::open(c, access)?,
        DEV_AUDIO => crate::devaudio::open(c, access)?,
        DEV_VM => crate::devvm::open(c, access)?,
        // Topen over the session (devmnt gets the FULL mode — it
        // masks the wire byte itself, OTRUNC included for the server to
        // refuse).
        DEV_MNT => {
            let mut opened = crate::devmnt::open(c, mode)?;
            opened.dev = c.dev;
            opened
        }
        #[cfg(test)]
        crate::mesh::chan_vfs::test_export_device::DEV => {
            crate::mesh::chan_vfs::test_export_device::open(c, mode)?
        }
        _ => return Err("namec: chan with unknown device index"),
    };
    // The donor's COPEN — every funnel-opened chan is marked;
    // Chan::dup's pipe-reference rule and close_chan's dispatch read it.
    opened.copen = true;
    // A device may hand back another chan (devsrv's posted conversation): it
    // keeps the walked chan's mark, and a marked one is refused here too.
    opened.untrusted_wire |= c.untrusted_wire;
    if legacy_refused(&opened) {
        close_chan(&opened);
        return Err("open: permission denied: RFNOLEGACY");
    }
    // The union the walked directory sits at rides to the opened chan
    // (the donor opens the walked chan itself; a device's open here
    // mints a fresh one).
    opened.union_dir = c.union_dir.clone();
    // Record fd state on the returned chan even when the device took only
    // the access bits. Mounted opens also send ORCLOSE to the server.
    mark_fd_state(&mut opened, mode);
    Ok(opened)
}

/// Clone the mount-point head visible at `c` without copying any backend
/// FID: the snapshot is taken under the pgrp lock, the head is freshly cloned
/// (a DEV_MNT head gets its own server fid), and the snapshot copies are
/// closed before returning.  `None` when `c` is not a mount point.
pub fn mount_point_head(c: &Chan, pg: &Lock<Pgrp>) -> core::result::Result<Option<Chan>, Words> {
    let chain = {
        let node = LockNode::new();
        let guard = pg.lock(&node);
        guard.chain_snapshot(c)
    };
    let Some(chain) = chain else {
        return Ok(None);
    };
    let result = (|| {
        let head = chain.first().ok_or("namec: empty union chain")?;
        legacy_gate(&head.to).map_err(|_| Words::from("permission denied: RFNOLEGACY"))?;
        let mut nc = redirect_clone(&head.to).map_err(Words::from)?;
        nc.path = c.path.clone();
        Ok(nc)
    })();
    for mut entry in chain {
        entry.to.ring = None;
        close_chan(&entry.to);
    }
    result.map(Some)
}

/// Open a chan while consulting the mount table at the final component.
/// Mirrors namec's Open tail: a mount point redirects to the union head, and
/// a directory opened over a union snapshots the members into `union_dir`.
/// Devices remain the authority for open-mode and per-open format rules.
pub fn open_chan_mount_aware(c: &Chan, mode: u32, pg: &Lock<Pgrp>) -> Result<Chan> {
    let chain = {
        let node = LockNode::new();
        let guard = pg.lock(&node);
        guard.chain_snapshot(c).map(ChainSnap)
    };
    let Some(chain) = chain else {
        return open_chan(c, mode);
    };
    let Some(head) = chain.as_slice().first() else {
        return Err("namec: empty union chain");
    };
    legacy_gate(&head.to).map_err(|_| "permission denied: RFNOLEGACY")?;
    let mut nc = redirect_clone(&head.to)?;
    nc.path = c.path.clone();
    if nc.qid.typ & QTDIR != 0
        && mode & crate::dat::OMASK == crate::dat::OREAD
        && chain.as_slice().len() > 1
    {
        let mut members = chain.into_members();
        if current_no_legacy() {
            members.retain_mut(|m| {
                if m.untrusted_wire {
                    m.ring = None;
                    close_chan(m);
                }
                !m.untrusted_wire
            });
        }
        if members.len() > 1 {
            nc.union_dir = Some(Arc::new(BusyCell::new(UnionRead::new(members))));
        } else {
            for m in &mut members {
                m.ring = None;
                close_chan(m);
            }
        }
    }
    let opened = match open_chan(&nc, mode) {
        Ok(opened) => opened,
        Err(err) => {
            close_chan(&nc);
            return Err(err);
        }
    };
    close_chan(&nc);
    Ok(opened)
}

/// Record an open or create mode's fd-state bits on the chan the device
/// returned (the donor chan.c Aopen/Acreate arms, which set CCEXEC and
/// CRCLOSE after the device op): OCEXEC → `cexec` (exec's close-on-exec
/// sweep), ORCLOSE → a fresh `rclose` reference (close_chan's
/// remove-on-close arm).  open_chan calls it, and the arch sys_create's
/// new-file arm must too: every arm that yields an open chan.
pub fn mark_fd_state(c: &mut Chan, mode: u32) {
    if mode & crate::dat::OCEXEC != 0 {
        c.cexec = true;
    }
    if mode & crate::dat::ORCLOSE != 0 {
        c.rclose = Some(alloc::sync::Arc::new(()));
    }
}

/// The per-device remove dispatch (the donor's `c->dev->remove(c)`):
/// the one routing for both REMOVE(25)'s sysremove and the ORCLOSE
/// close path.  Ported arms run; every other device refuses LOUDLY,
/// naming the gap, never a silent 0.  DEV_MNT is the Tremove RPC
/// (devmnt::remove — `rm` through a mounted tree); remove_if_last_rclose
/// never routes a DEV_MNT chan here (its ORCLOSE rides the wire).
pub fn remove_chan(c: &Chan) -> Result<()> {
    match dispatch_dev(c) {
        DEV_CAP => crate::devcap::remove(c),
        DEV_SRV => crate::devsrv::remove(c),
        DEV_ENV => crate::devenv::remove(c),
        DEV_MNT => crate::devmnt::remove(c),
        #[cfg(test)]
        crate::mesh::chan_vfs::test_export_device::DEV => {
            crate::mesh::chan_vfs::test_export_device::remove(c)
        }
        _ => Err("remove: device does not implement remove"),
    }
}

/// The wstat dispatch (sys_wstat/sys_fwstat, after validstat): DEV_MNT
/// forwards Twstat to its server; every other device refuses loudly.
pub fn wstat_chan(c: &Chan, stat: &[u8]) -> Result<()> {
    match dispatch_dev(c) {
        DEV_MNT => crate::devmnt::wstat(c, stat),
        _ => Err("wstat: device does not implement wstat"),
    }
}

/// The durable commit dispatch: a mounted 9P session carries a whole-FID
/// Tsync barrier and a `#S` channel carries the block device barrier.
/// Success means the backend completed the barrier, never a local no-op.
pub fn sync_chan(c: &Chan) -> Result<()> {
    match dispatch_dev(c) {
        DEV_MNT => {
            let mnt = c.mnt_session().ok_or("sync: not a mounted session")?;
            let fid = c.mnt_fid_value().ok_or("sync: fid-less channel")?;
            mnt.sync(fid)
        }
        DEV_SD => crate::devsd::sync(c),
        _ => Err("sync: device does not implement sync"),
    }
}

/// Best-effort local ORCLOSE for `#s` and `#e` only. The strong count is a
/// snapshot shared by descriptor copies and transient operations. Mounted
/// opens carry ORCLOSE in Topen/Tcreate; the server acts on Tclunk.
///
/// Lock ordering: `FdGroup::op_done` calls `Chan::drop_op_ref` with the
/// group locked. If close raced the operation, this path can remove a
/// service and close its posted chan, acquiring further device locks.
pub(crate) fn remove_if_last_rclose(c: &Chan) {
    let Some(r) = &c.rclose else { return };
    if alloc::sync::Arc::strong_count(r) != 1 {
        return;
    }
    #[cfg(test)]
    let removable = matches!(c.dev, DEV_SRV | DEV_ENV)
        || c.dev == crate::mesh::chan_vfs::test_export_device::DEV;
    #[cfg(not(test))]
    let removable = matches!(c.dev, DEV_SRV | DEV_ENV);
    if removable {
        let _ = remove_chan(c);
    }
}

/// The stat dispatch for a resolved chan (sys_stat/sys_fstat
/// ride this): per-device stat by dev index.  Returns the stat(5) wire
/// byte count (the size prefix included — convD2M's contract).
pub fn stat_chan(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    match dispatch_dev(c) {
        DEV_ROOT => crate::devroot::root().ok_or("namec: devroot not mounted")?.stat(c, sb),
        DEV_CONS => crate::devcons::stat(c, sb),
        DEV_PROC => crate::devproc::stat(c, sb),
        DEV_RAS => crate::devras::stat(c, sb),
        DEV_ENV => crate::devenv::stat(c, sb),
        DEV_PIPE => crate::devpipe::stat(c, sb),
        DEV_DUP => crate::devdup::stat(c, sb),
        DEV_SRV => crate::devsrv::stat(c, sb),
        DEV_ETHER => crate::devether::stat(c, sb),
        DEV_IP => crate::devip::stat(c, sb),
        DEV_CAP => crate::devcap::stat(c, sb),
        DEV_SSL => crate::devssl::stat(c, sb),
        DEV_SD => crate::devsd::stat(c, sb),
        DEV_MESH => crate::mesh::stat(c, sb),
        DEV_GPU => crate::devgpu::stat(c, sb),
        DEV_VIRTIO_PORT => crate::devvirtioport::stat(c, sb),
        DEV_DRAW => crate::devdraw::stat(c, sb),
        DEV_AUDIO => crate::devaudio::stat(c, sb),
        DEV_VM => crate::devvm::stat(c, sb),
        // Tstat over the session (settime's stat of the /tmp mount).
        DEV_MNT => crate::devmnt::stat(c, sb),
        #[cfg(test)]
        crate::mesh::chan_vfs::test_export_device::DEV => {
            crate::mesh::chan_vfs::test_export_device::stat(c, sb)
        }
        _ => Err("namec: chan with unknown device index"),
    }
}

/// The create dispatch (sys_create — the donor chan.c Acreate's
/// device half): per-device create by dev index, returning the new chan
/// OPEN (copen marked here — the open funnel's twin).  Devices without a
/// create op error loudly (never a silent no-op); devenv (env keys),
/// devsrv (service names), and devmnt (Tcreate) support creation.
pub fn create_chan(c: &Chan, name: &[u8], mode: u32, perm: u32) -> Result<Chan> {
    legacy_gate(c).map_err(|_| "create: permission denied: RFNOLEGACY")?;
    let mut created = match dispatch_dev(c) {
        DEV_ENV => crate::devenv::create(c, name, mode, perm)?,
        DEV_SRV => crate::devsrv::create(c, name, mode, perm)?,
        // The mounted server decides whether to allow creation.
        DEV_MNT => {
            let created = crate::devmnt::create(c, name, mode, perm)?;
            let mut created = created;
            created.dev = c.dev;
            created
        }
        #[cfg(test)]
        crate::mesh::chan_vfs::test_export_device::DEV => {
            crate::mesh::chan_vfs::test_export_device::create(c, name, mode, perm)?
        }
        _ => return Err("namec: device has no create"),
    };
    created.copen = true;
    Ok(created)
}

/// Create in a directory that may be a mount point. Union mounts
/// (`chain.len() > 1`) require `MCREATE`; single-member `MREPL` mounts do not.
/// Only devices without a create op advance the chain; server refusals
/// propagate. `nomount` bypasses the mount table.
pub fn create_chan_union(
    c: &Chan,
    name: &[u8],
    mode: u32,
    perm: u32,
    pg: &Lock<Pgrp>,
    nomount: bool,
) -> Result<Chan> {
    if nomount {
        return create_chan(c, name, mode, perm);
    }
    let (chain, union_cache, checkpoint) = {
        let node = LockNode::new();
        let guard = pg.lock(&node);
        match guard.checkpoint_snapshot(c) {
            Some((entries, cache, checkpoint)) => {
                (Some(ChainSnap(entries)), cache, checkpoint)
            }
            None => (None, None, None),
        }
    };
    let Some(chain) = chain else {
        return create_chan(c, name, mode, perm);
    };
    let entries = chain.as_slice();
    if let Some(config) = checkpoint {
        let index = checkpoint_chain_index(entries, &config, union_cache.as_ref())?;
        let Some(entry) = entries.get(index) else {
            return Err("checkpoint: selected layer is gone");
        };
        if legacy_refused(&entry.to) {
            return Err("create: permission denied: RFNOLEGACY");
        }
        // Segment names include run_id and rank so independent rank layers
        // never rely on same-name file merging.
        let segment = config
            .segment_name(name)
            .map_err(|_| "checkpoint: invalid segment name")?;
        let mut base = entry.to.op_clone();
        base.path = c.path.clone();
        let soft = entry.mflag & MNT_MESH_SOFT != 0;
        let mut created = match dispatch_dev(&base) {
            DEV_MNT => {
                let result = if soft {
                    crate::devmnt::create_compound_with_deadline(
                        &base,
                        &segment,
                        mode,
                        perm,
                        SOFT_PROBE_DEADLINE_MS,
                    )
                } else {
                    crate::devmnt::create_compound(&base, &segment, mode, perm)
                };
                match result {
                    Ok(mut created) => {
                        created.dev = base.dev;
                        created
                    }
                    Err(err) if soft && is_timeout_err(&Words::from(err)) => {
                        if let Some(cache) = &union_cache {
                            cache.mark_degraded_and_invalidate(index);
                        }
                        return Err("checkpoint: selected layer degraded");
                    }
                    Err(err) => return Err(err),
                }
            }
            DEV_ENV | DEV_SRV => create_chan(&base, &segment, mode, perm)?,
            _ => return Err("namec: device has no create"),
        };
        created.copen = true;
        return Ok(created);
    }
    let is_union = entries.len() > 1;
    let mut saw_mcreate = false;
    let mut refused = false;
    for entry in entries {
        if is_union && entry.mflag & crate::dat::MCREATE == 0 {
            continue;
        }
        saw_mcreate = true;
        if legacy_refused(&entry.to) {
            refused = true;
            continue;
        }
        let mut base = entry.to.op_clone();
        base.path = c.path.clone();
        match dispatch_dev(&base) {
            DEV_ENV | DEV_SRV | DEV_MNT => return create_chan(&base, name, mode, perm),
            #[cfg(test)]
            crate::mesh::chan_vfs::test_export_device::DEV => {
                return create_chan(&base, name, mode, perm);
            }
            _ => continue,
        }
    }
    if refused {
        return Err("create: permission denied: RFNOLEGACY");
    }
    if is_union && !saw_mcreate {
        return Err(ENOCREATE);
    }
    Err("namec: device has no create")
}

/// The close dispatch (the donor's devclose): called when an
/// open chan LEAVES an fd slot (sys_close's pop, sys_dup's overwrite
/// eviction, sys_pipe/sys_open's error paths) — and whenever a
/// WALKED-but-never-installed DEV_MNT chan leaves scope
/// (namec's walk sweep, the syscall callers' walked-past chans).  Only
/// devices with close semantics act: devpipe decrements the end's open
/// count — COPEN-gated (the last close hangs the peer's read queue up —
/// the EOF path the connectembed teardown rides); devmnt Tclunks the fid
/// via clunk_if_last REGARDLESS of copen (best-effort, never
/// fails; walked-unopened chans hold fids too, and the Arc count makes
/// non-last refs a no-op).  Non-open chans of close-less devices are
/// no-ops.
pub fn close_chan(c: &Chan) {
    if let Some(id) = c.ring
        && c.dev != DEV_VM
        && c.dev != DEV_GPU
    {
        crate::attach::release_ring(id);
    }
    remove_if_last_rclose(c);
    match dispatch_dev(c) {
        DEV_PIPE => {
            if c.copen {
                crate::devpipe::close(c);
            }
        }
        DEV_ETHER => {
            // devether: an open data/ctl chan's close decrements the
            // conversation's open count; the last close resets the
            // conversation (netifclose's shape).
            if c.copen {
                crate::devether::close(c);
            }
        }
        DEV_IP => {
            // devip: an open ctl/data/err chan's close runs closeconv
            // (the last close resets the conv and wakes its blocked
            // readers to EOF).
            if c.copen {
                crate::devip::close(c);
            }
        }
        DEV_MNT => crate::devmnt::clunk_if_last(c),
        // devssl: an open conv file chan drops a conv reference (the
        // last close frees the slot + releases the fd chan — donor
        // sslclose).
        DEV_SSL => {
            if c.copen {
                crate::devssl::close(c);
            }
        }
        // devgpu: an open context/file chan drops a context reference (the
        // last close frees the resources and destroys the context).
        DEV_GPU => {
            if c.copen {
                crate::devgpu::close(c);
            }
        }
        // devvirtioport: an open port chan drops a guest-open reference
        // (the last close sends PORT_OPEN(0)).
        DEV_VIRTIO_PORT => {
            if c.copen {
                crate::devvirtioport::close(c);
            }
        }
        // devdraw: an open client/file chan drops a client reference (the
        // last close frees the images).
        DEV_DRAW => {
            if c.copen {
                crate::devdraw::close(c);
            }
        }
        // devvm: an open node chan drops a VM reference; the last close
        // destroys the backend VM.
        DEV_VM => {
            if c.copen {
                crate::devvm::close(c);
            }
        }
        #[cfg(test)]
        crate::mesh::chan_vfs::test_export_device::DEV => {
            crate::mesh::chan_vfs::test_export_device::close(c);
        }
        _ => {}
    }
}
