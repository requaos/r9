//! Canonical domain revocation list (`R9CRL\0\0\0`), live from
//! `/n/dom/<dom>/revoked.roar`, verified against the pinned domain authority,
//! re-read when it changes, and the one freshness rule ([`crl_freshness`]).
//!
//! A [`LiveCrl`] answers full certificate-reference and named-UID revocation
//! checks from the last verified snapshot. New sessions call
//! [`LiveCrl::admit_new`] and are refused while the view is stale; a running
//! session is hung up by [`watch`] when its leaf, parent or user is revoked.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crypto::identity::{
    AuthorityKey, CertificateRef, CrlError, CrlState, Domain, IssuerId, KeyId, Revocations,
    RootPin, Uid, VerifiedCrl,
};
use crypto::mac::blake3_hash;

use crate::MeshIdentity;

/// The policy constants and the stamp are `crypto::crl`'s: the one rule.
pub use crypto::crl::{CrlStamp, EPOCH_SECS, MAX_CRL_AGE_EPOCHS};

/// Where a domain's CRL lives.
pub fn crl_path(dom: &str) -> String {
    format!("/n/dom/{dom}/revoked.roar")
}

/// The freshness rule, the only one (`crypto::crl::freshness`): may a new
/// mesh session start on this view of the CRL?
pub fn crl_freshness(
    stamp: Option<&CrlStamp>,
    newest_epoch: u16,
    now_unix: u64,
) -> Result<(), String> {
    crypto::crl::freshness(stamp, newest_epoch, now_unix).into_result().map_err(|f| f.to_string())
}

/// Verify one canonical domain CRL image against its pinned root.
pub fn decode_crl(
    raw: &[u8],
    pin: &RootPin,
    published_unix: u64,
) -> Result<VerifiedCrl, String> {
    VerifiedCrl::verify(raw, pin, published_unix).map_err(|e| format!("domain CRL: {e:?}"))
}

/// The authority key a factotum `ctl` listing pins for `dom`
/// (`key proto=mesh_ca dom=<dom> kid=<k> pub=<64 hex> issuer=<32 hex>`).
pub fn root_pin_from_ctl(ctl: &str, dom: &str) -> Option<RootPin> {
    ctl.lines().find_map(|line| {
        let attr = |name: &str| {
            line.split_whitespace().find_map(|w| w.strip_prefix(name)?.strip_prefix('='))
        };
        if attr("proto") != Some("mesh_ca") || attr("dom") != Some(dom) {
            return None;
        }
        let kid = KeyId::new(attr("kid")?.parse().ok()?).ok()?;
        let ed25519_pub = hex32(attr("pub")?)?;
        if ed25519_pub == [0; 32] {
            return None;
        }
        let issuer = hex16(attr("issuer")?)?;
        let issuer_id = IssuerId::new(issuer).ok()?;
        Some(RootPin {
            domain: Domain::from_name(dom),
            key: AuthorityKey { issuer_id, kid, ed25519_pub },
        })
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
    let bytes = hex_bytes(s)?;
    bytes.try_into().ok()
}

/// 32 hex digits.
pub fn hex16(s: &str) -> Option<[u8; 16]> {
    let bytes = hex_bytes(s)?;
    bytes.try_into().ok()
}

fn hex_bytes(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for i in (0..s.len()).step_by(2) {
        out.push(u8::from_str_radix(s.get(i..i + 2)?, 16).ok()?);
    }
    Some(out)
}

/// Seconds since 1970 by the wall clock.
pub fn wall_clock() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

type Clock = Box<dyn Fn() -> u64 + Send + Sync>;

struct State {
    crl: CrlState,
    stamp: Option<CrlStamp>,
    newest_epoch: u16,
    digest: [u8; 32],
    error: Option<String>,
    generation: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            crl: CrlState::default(),
            stamp: None,
            newest_epoch: 0,
            digest: [0; 32],
            error: None,
            generation: 0,
        }
    }
}

/// The domain CRL as a session sees it: the last verified view, refreshed
/// from the file. A failed refresh keeps the last good view (and its age).
pub struct LiveCrl {
    path: PathBuf,
    dom: String,
    pin: RootPin,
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
    pub fn open(path: impl AsRef<Path>, dom: &str, pin: RootPin) -> LiveCrl {
        Self::with_clock(path, dom, pin, Box::new(wall_clock))
    }

    /// [`LiveCrl::open`] with another clock (tests).
    pub fn with_clock(
        path: impl AsRef<Path>,
        dom: &str,
        pin: RootPin,
        clock: Clock,
    ) -> LiveCrl {
        let crl = LiveCrl {
            path: path.as_ref().to_path_buf(),
            dom: dom.to_string(),
            pin,
            clock,
            state: RwLock::new(State::default()),
        };
        let _ = crl.refresh();
        crl
    }

    /// The domain's file (factotum's `mesh_crl path=`, else [`crl_path`]),
    /// and the authority pin from this process's factotum.
    pub fn for_domain(dom: &str, factotum_ctl: &str) -> Result<LiveCrl, String> {
        let ctl =
            std::fs::read_to_string(factotum_ctl).map_err(|e| format!("{factotum_ctl}: {e}"))?;
        let pin = root_pin_from_ctl(&ctl, dom)
            .ok_or_else(|| format!("no mesh_ca key for dom {dom} in {factotum_ctl}"))?;
        let path = crl_path_from_ctl(&ctl, dom).unwrap_or_else(|| crl_path(dom));
        Ok(LiveCrl::open(path, dom, pin))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Re-read the file: `Ok(true)` when a new verified view replaced the
    /// last. A file with an older sequence or epoch is refused.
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
        let digest = blake3_hash(&raw);
        let newest = {
            let mut st = self.state.write().map_err(|_| "CRL lock poisoned")?;
            if st.digest == digest && st.stamp.is_some() {
                if let Some(stamp) = st.stamp.as_mut() {
                    // The same verified bytes, rewritten: auth/crlsync confirmed
                    // them with the authority again, so the date moves on.
                    stamp.published_unix = stamp.published_unix.max(published_unix);
                }
                return Ok(false);
            }
            st.newest_epoch
        };
        let verified = VerifiedCrl::verify(&raw, &self.pin, published_unix)
            .map_err(|e| format!("domain CRL: {e:?}"))?;
        let fields = verified.fields();
        if fields.current_epoch < newest {
            return Err(format!(
                "domain CRL epoch {} is behind epoch {newest}",
                fields.current_epoch
            ));
        }
        let now = (self.clock)();
        let mut st = self.state.write().map_err(|_| "CRL lock poisoned")?;
        st.crl.publish(verified, now).map_err(crl_error)?;
        st.stamp = Some(CrlStamp {
            seq: fields.seq,
            epoch: fields.current_epoch,
            published_unix,
        });
        st.newest_epoch = fields.current_epoch.max(newest);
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

    fn with_revocations<T>(&self, f: impl FnOnce(&crypto::identity::FreshCrl<'_>) -> T) -> Option<T> {
        let st = self.state.read().ok()?;
        let stamp = st.stamp?;
        // The snapshot was accepted at an epoch within the freshness window;
        // querying with its own publication time avoids re-reading the clock.
        let at = stamp.published_unix.saturating_add(EPOCH_SECS);
        let fresh = st.crl.fresh(at).ok()?;
        Some(f(&fresh))
    }

    /// Whether the view revokes a full certificate reference.
    pub fn revokes_reference(&self, reference: CertificateRef) -> bool {
        self.with_revocations(|v| v.is_certificate_revoked(reference)).unwrap_or(true)
    }

    /// Whether the view revokes a named user in the domain.
    pub fn revokes_user(&self, domain: Domain, uid: Uid) -> bool {
        self.with_revocations(|v| v.is_user_revoked(domain, uid)).unwrap_or(true)
    }

    /// Whether the view revokes the peer: its leaf, its parent authority or
    /// its named user.
    pub fn revokes(&self, id: &MeshIdentity) -> bool {
        revoked(self, id)
    }

    /// [`LiveCrl::revokes`] as an error.
    pub fn check(&self, id: &MeshIdentity) -> Result<(), String> {
        if self.revokes(id) {
            return Err(format!("Eperm: certificate {} is revoked", id.leaf.serial));
        }
        Ok(())
    }
}

fn crl_error(error: CrlError) -> String {
    match error {
        CrlError::Freshness(f) => format!("domain CRL: {f}"),
        other => format!("domain CRL: {other:?}"),
    }
}

/// The leaf, parent and named-UID revocation checks.
pub fn revoked(crl: &LiveCrl, id: &MeshIdentity) -> bool {
    crl.revokes_reference(id.leaf)
        || id.parent.is_some_and(|parent| crl.revokes_reference(parent))
        || id.uid.is_some_and(|uid| crl.revokes_user(id.leaf.domain, uid))
}

/// Revocation predicate over a checked `Revocations` snapshot.
pub fn revoked_in<R: Revocations + ?Sized>(crl: &R, domain: Domain, id: &MeshIdentity) -> bool {
    id.leaf.domain != crl.domain()
        || id.leaf.domain != domain
        || crl.is_certificate_revoked(id.leaf)
        || id.parent.is_some_and(|parent| crl.is_certificate_revoked(parent))
        || id.uid.is_some_and(|uid| crl.is_user_revoked(domain, uid))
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
    watch_check(
        every,
        move || {
            let _ = crl.refresh();
            !crl.revokes(&id)
        },
        hangup,
    )
}

/// Check idle sessions as well as the per-frame authorization path.
pub fn watch_check(
    every: Duration,
    admitted: impl Fn() -> bool + Send + 'static,
    hangup: impl FnOnce() + Send + 'static,
) -> Watch {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        loop {
            if !admitted() {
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
        }
    });
    Watch { stop, handle: Some(handle) }
}
