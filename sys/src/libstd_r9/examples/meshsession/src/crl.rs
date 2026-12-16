//! The domain's revocation list, live: `/n/dom/<dom>/revoked.roar` (the
//! signed Roaring CRL), verified against the domain authority, re-read when
//! it changes, and the one freshness rule ([`crl_freshness`]).
//!
//! A [`LiveCrl`] is a [`CrlChecker`], so the per-frame checks (cpusrv's
//! sealed relay, a [`crate::SealedStream`] guard) see each refresh at once.
//! New sessions call [`LiveCrl::admit_new`] and are refused while the view
//! is stale; a running session is hung up by [`watch`] when its peer is
//! revoked.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crypto::cert::{
    CrlChecker, DalekEd25519, InlineAuthorityDir, NoRevocations, RoaringCrl, RoaringSet,
    SignedCrlHeader, hash_auth_domain,
};
use crypto::mac::Blake3;

use crate::MeshIdentity;

/// One epoch, the owner's unit (2026-12-16): a day.
pub const EPOCH_SECS: u64 = 86_400;
/// A CRL is fresh for its own epoch and one more: the authority re-signs
/// at least once an epoch, and a day's grace covers a late refresh.
pub const MAX_CRL_AGE_EPOCHS: u64 = 2;

/// Where a domain's CRL lives.
pub fn crl_path(dom: &str) -> String {
    format!("/n/dom/{dom}/revoked.roar")
}

/// What a verified CRL says about itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CrlStamp {
    pub seq: u64,
    /// The domain's current epoch, from the signed header.
    pub epoch: u16,
    /// When the file was written (its mtime), seconds since 1970.
    pub published_unix: u64,
}

/// The freshness rule, the only one: may a new mesh session start on this
/// view of the CRL?
///
/// * no verified CRL: stale;
/// * the header publishes no epoch (0): stale (the authority must sign
///   with `domctl pack-crl epoch=`);
/// * the epoch is below one already seen: stale (the epoch is monotonic;
///   an older file is a rollback);
/// * the wall clock, as a sanity check only: a file dated more than an
///   epoch in the future, or more than [`MAX_CRL_AGE_EPOCHS`] old, is stale.
///
/// The epoch itself comes from the authority, never from the clock.
pub fn crl_freshness(
    stamp: Option<&CrlStamp>,
    newest_epoch: u16,
    now_unix: u64,
) -> Result<(), String> {
    let Some(s) = stamp else {
        return Err("no verified domain CRL".into());
    };
    if s.epoch == 0 {
        return Err(format!("the domain CRL (seq {}) publishes no epoch", s.seq));
    }
    if s.epoch < newest_epoch {
        return Err(format!("the domain CRL epoch {} is behind epoch {newest_epoch}", s.epoch));
    }
    if s.published_unix > now_unix.saturating_add(EPOCH_SECS) {
        return Err("the domain CRL is dated in the future; check the clock".into());
    }
    let age = now_unix.saturating_sub(s.published_unix);
    if age > MAX_CRL_AGE_EPOCHS * EPOCH_SECS {
        return Err(format!(
            "the domain CRL (epoch {}) is {} hours old; refusing new sessions until it is refreshed",
            s.epoch,
            age / 3600
        ));
    }
    Ok(())
}

/// Verify a `revoked.roar` image: the envelope, the authority's signature
/// (a delegated signer's certificate checked at `current_epoch`) and the
/// two bitmaps.  `min_seq` refuses a rollback.
pub fn decode_crl(
    raw: &[u8],
    dom: &str,
    authority: &InlineAuthorityDir,
    current_epoch: u16,
    min_seq: u64,
) -> Result<(RoaringCrl, SignedCrlHeader), String> {
    let (header, serials, uids) = SignedCrlHeader::decode_and_verify_chained(
        &DalekEd25519,
        &NoRevocations,
        authority,
        raw,
        &hash_auth_domain(dom),
        current_epoch,
        min_seq,
    )
    .map_err(|e| format!("domain CRL: {e:?}"))?;
    let serials = RoaringSet::from_bytes(serials).map_err(|e| format!("CRL serials: {e:?}"))?;
    let uids = RoaringSet::from_bytes(uids).map_err(|e| format!("CRL uids: {e:?}"))?;
    Ok((RoaringCrl { serials, uids, min_valid_epoch: header.min_valid_epoch() }, header))
}

/// The authority key a factotum `ctl` listing pins for `dom`
/// (`key proto=mesh_ca dom=<dom> kid=<k> ... pub=<64 hex>`).
pub fn authority_from_ctl(ctl: &str, dom: &str) -> Option<InlineAuthorityDir> {
    ctl.lines().find_map(|line| {
        let attr = |name: &str| {
            line.split_whitespace().find_map(|w| w.strip_prefix(name)?.strip_prefix('='))
        };
        if attr("proto") != Some("mesh_ca") || attr("dom") != Some(dom) {
            return None;
        }
        let kid = attr("kid").and_then(|k| k.parse().ok()).unwrap_or(1);
        let key = hex32(attr("pub")?)?;
        Some(InlineAuthorityDir { root_kid: kid, root_ed25519_pub: key, delegated: None })
    })
}

/// The CRL file a factotum `ctl` listing names for `dom`
/// (`key proto=mesh_crl dom=<dom> path=<file>`).
pub fn crl_path_from_ctl(ctl: &str, dom: &str) -> Option<String> {
    ctl.lines().find_map(|line| {
        let attr = |name: &str| {
            line.split_whitespace().find_map(|w| w.strip_prefix(name)?.strip_prefix('='))
        };
        if attr("proto") != Some("mesh_crl") || attr("dom") != Some(dom) {
            return None;
        }
        attr("path").map(str::to_string)
    })
}

/// 64 hex digits.
pub fn hex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Seconds since 1970 by the wall clock.
pub fn wall_clock() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

type Clock = Box<dyn Fn() -> u64 + Send + Sync>;

#[derive(Default)]
struct State {
    crl: RoaringCrl,
    stamp: Option<CrlStamp>,
    newest_epoch: u16,
    digest: [u8; 32],
    error: Option<String>,
    generation: u64,
}

/// The domain CRL as a session sees it: the last verified view, refreshed
/// from the file.  A failed refresh keeps the last good view (and its age).
pub struct LiveCrl {
    path: PathBuf,
    dom: String,
    authority: InlineAuthorityDir,
    clock: Clock,
    state: RwLock<State>,
}

impl std::fmt::Debug for LiveCrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveCrl")
            .field("path", &self.path)
            .field("dom", &self.dom)
            .field("stamp", &self.stamp())
            .finish()
    }
}

impl LiveCrl {
    /// Load `path`; a CRL that cannot be read or verified leaves the view
    /// empty and stale, so no new session is admitted.
    pub fn open(path: impl AsRef<Path>, dom: &str, authority: InlineAuthorityDir) -> LiveCrl {
        Self::with_clock(path, dom, authority, Box::new(wall_clock))
    }

    /// [`LiveCrl::open`] with another clock (tests).
    pub fn with_clock(
        path: impl AsRef<Path>,
        dom: &str,
        authority: InlineAuthorityDir,
        clock: Clock,
    ) -> LiveCrl {
        let crl = LiveCrl {
            path: path.as_ref().to_path_buf(),
            dom: dom.to_string(),
            authority,
            clock,
            state: RwLock::new(State::default()),
        };
        let _ = crl.refresh();
        crl
    }

    /// The domain's file (factotum's `mesh_crl path=`, else [`crl_path`]),
    /// and the authority from this process's factotum.
    pub fn for_domain(dom: &str, factotum_ctl: &str) -> Result<LiveCrl, String> {
        let ctl =
            std::fs::read_to_string(factotum_ctl).map_err(|e| format!("{factotum_ctl}: {e}"))?;
        let authority = authority_from_ctl(&ctl, dom)
            .ok_or_else(|| format!("no mesh_ca key for dom {dom} in {factotum_ctl}"))?;
        let path = crl_path_from_ctl(&ctl, dom).unwrap_or_else(|| crl_path(dom));
        Ok(LiveCrl::open(path, dom, authority))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Re-read the file: `Ok(true)` when a new verified view replaced the
    /// last.  A file that is older (`crl_seq` or epoch) is refused.
    pub fn refresh(&self) -> Result<bool, String> {
        let result = self.reload();
        if let Ok(mut st) = self.state.write() {
            st.error = result.as_ref().err().cloned();
        }
        result
    }

    fn reload(&self) -> Result<bool, String> {
        let raw = std::fs::read(&self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        let published_unix = std::fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .map_err(|e| format!("{}: {e}", self.path.display()))?
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut h = Blake3::new();
        h.update(&raw);
        let digest = h.finalize();
        let (min_seq, newest) = {
            let st = self.state.read().map_err(|_| "CRL lock poisoned")?;
            if st.stamp.is_some() && st.digest == digest {
                return Ok(false);
            }
            (st.stamp.map(|s| s.seq).unwrap_or(0), st.newest_epoch)
        };
        let (crl, header) = decode_crl(&raw, &self.dom, &self.authority, newest, min_seq)?;
        let epoch = header.current_epoch();
        if epoch < newest {
            return Err(format!("domain CRL epoch {epoch} is behind epoch {newest}"));
        }
        let mut st = self.state.write().map_err(|_| "CRL lock poisoned")?;
        st.crl = crl;
        st.stamp = Some(CrlStamp { seq: header.crl_seq(), epoch, published_unix });
        st.newest_epoch = epoch;
        st.digest = digest;
        st.generation += 1;
        Ok(true)
    }

    /// The verified view's stamp.
    pub fn stamp(&self) -> Option<CrlStamp> {
        self.state.read().ok().and_then(|st| st.stamp)
    }

    /// Bumped by every accepted refresh.
    pub fn generation(&self) -> u64 {
        self.state.read().map(|st| st.generation).unwrap_or(0)
    }

    /// The last refresh's failure.
    pub fn last_error(&self) -> Option<String> {
        self.state.read().ok().and_then(|st| st.error.clone())
    }

    /// [`crl_freshness`] for the current view.
    pub fn fresh(&self) -> Result<(), String> {
        let st = self.state.read().map_err(|_| "CRL lock poisoned")?;
        let why = crl_freshness(st.stamp.as_ref(), st.newest_epoch, (self.clock)());
        match (&why, &st.error) {
            (Err(e), Some(read)) => Err(format!("{e} ({read})")),
            _ => why,
        }
    }

    /// May a new session start: refresh, then the freshness rule.
    pub fn admit_new(&self) -> Result<(), String> {
        let _ = self.refresh();
        self.fresh().map_err(|e| format!("Eperm: {e}"))
    }

    /// Whether the view revokes the peer: its leaf, its principal or the
    /// authority that delegated it.
    pub fn revokes(&self, id: &MeshIdentity) -> bool {
        revoked(self, id)
    }

    /// [`LiveCrl::revokes`] as an error.
    pub fn check(&self, id: &MeshIdentity) -> Result<(), String> {
        if self.revokes(id) {
            return Err(format!("Eperm: certificate serial {} is revoked", id.leaf_serial));
        }
        Ok(())
    }
}

/// The leaf, principal and delegating-authority checks of any CRL.
pub fn revoked<C: CrlChecker + ?Sized>(crl: &C, id: &MeshIdentity) -> bool {
    (id.leaf_serial != 0 && crl.is_serial_revoked(id.leaf_serial))
        || (id.principal_uid != 0 && crl.is_principal_revoked(id.principal_uid))
        || (id.delegated_parent_serial != 0 && crl.is_serial_revoked(id.delegated_parent_serial))
        || (id.delegated_parent_uid != 0 && crl.is_principal_revoked(id.delegated_parent_uid))
}

impl CrlChecker for LiveCrl {
    fn min_valid_epoch(&self) -> u16 {
        self.state.read().map(|st| st.crl.min_valid_epoch).unwrap_or(u16::MAX)
    }
    // A poisoned lock revokes: fail closed.
    fn is_serial_revoked(&self, serial_id: u32) -> bool {
        self.state.read().map(|st| st.crl.is_serial_revoked(serial_id)).unwrap_or(true)
    }
    fn is_principal_revoked(&self, principal_uid: u32) -> bool {
        self.state.read().map(|st| st.crl.is_principal_revoked(principal_uid)).unwrap_or(true)
    }
}

/// A running revocation watch; dropping it stops the watch.
pub struct Watch {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<bool>>,
}

impl Watch {
    /// Stop watching; `true` when the peer was revoked.
    pub fn stop(mut self) -> bool {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.take().map(|h| h.join().unwrap_or(false)).unwrap_or(false)
    }

    pub fn is_finished(&self) -> bool {
        self.handle.as_ref().is_none_or(|h| h.is_finished())
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Refresh `crl` every `every` and call `hangup` once if it comes to revoke
/// `id` (also when it already does).
pub fn watch(
    crl: Arc<LiveCrl>,
    id: MeshIdentity,
    every: Duration,
    hangup: impl FnOnce() + Send + 'static,
) -> Watch {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        loop {
            if crl.revokes(&id) {
                hangup();
                return true;
            }
            let mut slept = Duration::ZERO;
            while slept < every {
                if flag.load(Ordering::SeqCst) {
                    return false;
                }
                let step = (every - slept).min(Duration::from_millis(20));
                std::thread::sleep(step);
                slept += step;
            }
            let _ = crl.refresh();
        }
    });
    Watch { stop, handle: Some(handle) }
}
