//! `auth/crlsync`: keep each domain's `/n/dom/<dom>/revoked.roar` in step
//! with the domain authority.
//!
//! Each poll reads the authority's canonical revocation list from a mounted
//! export (`/n/authdom/<dom>/revoked.roar` by default: the authority's
//! `/n/dom` mounted with `mount`), and:
//!
//! 1. verifies the canonical `R9CRL\0\0\0` list against the independently
//!    pinned domain root ([`VerifiedCrl::verify`]: signature, domain, issuer,
//!    key ID, body digest, and canonical sets);
//! 2. admits it through [`CrlState`] with the source file's publication time
//!    as `published_unix`, enforcing freshness and refusing sequence, epoch,
//!    and epoch-floor rollbacks or same-sequence conflicts;
//! 3. atomically publishes the exact source bytes to
//!    `/n/dom/<dom>/revoked.roar`, dated by the source publication time.
//!    Confirming the same list again re-publishes it so its date follows a
//!    fresh republication by the authority.
//!
//! An installed file is restored only after canonical re-verification against
//! the same pinned root. Old or corrupt installed state is refused rather
//! than silently reset. There is no legacy or interim CRL decoder and no
//! fallback.

#![forbid(unsafe_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crypto::crl::Advance;
use crypto::identity::{
    AuthorityKey, CrlFields, CrlState, Domain as MeshDomain, IssuerId, KeyId, RootPin, VerifiedCrl,
};

/// The CRL's file name in a domain directory.
pub const CRL_FILE: &str = "revoked.roar";
/// Where the authority's `/n/dom` export is mounted by default.
pub const AUTHDOM: &str = "/n/authdom";
/// Where the CRL is installed.
pub const DOMROOT: &str = "/n/dom";

/// One domain to keep in step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Domain {
    pub dom: String,
    /// The directory holding the authority's `revoked.roar`.
    pub src: PathBuf,
    /// The local domain directory (`/n/dom/<dom>`).
    pub dst: PathBuf,
}

impl Domain {
    /// `dom` or `dom=srcdir`, installed under `dstroot/<dom>`.
    pub fn parse(arg: &str, dstroot: &Path) -> Result<Domain, String> {
        let (dom, src) = match arg.split_once('=') {
            Some((dom, src)) => (dom, PathBuf::from(src)),
            None => (arg, Path::new(AUTHDOM).join(arg)),
        };
        if dom.is_empty() || dom.contains('/') {
            return Err(format!("bad domain {arg}"));
        }
        Ok(Domain { dom: dom.to_string(), src, dst: dstroot.join(dom) })
    }

    pub fn src_file(&self) -> PathBuf {
        self.src.join(CRL_FILE)
    }

    pub fn dst_file(&self) -> PathBuf {
        self.dst.join(CRL_FILE)
    }
}

/// What one poll did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Synced {
    /// A newer CRL was installed.
    Installed { seq: u64, epoch: u16 },
    /// The installed CRL was confirmed again.
    Confirmed { seq: u64, epoch: u16 },
}

/// The canonical root pin for `dom` from a factotum `ctl` listing or key file:
/// `key proto=mesh_ca dom=<dom> issuer=<32 hex> kid=<u16> pub=<64 hex>`.
/// The issuer ID is required; a legacy pin without one is refused.
pub fn root_pin_from_ctl(listing: &str, dom: &str) -> Result<RootPin, String> {
    if dom.is_empty() {
        return Err("empty domain".to_string());
    }
    let matches = |line: &str| {
        line.trim_start().starts_with("key ")
            && attr(line, "proto") == Some("mesh_ca")
            && attr(line, "dom") == Some(dom)
    };
    let mut found = listing.lines().filter(|line| matches(line));
    let line = found.next().ok_or_else(|| format!("no mesh_ca for dom {dom}"))?;
    if found.next().is_some() {
        return Err(format!("multiple mesh_ca keys for dom {dom}"));
    }
    let issuer = attr(line, "issuer")
        .ok_or_else(|| format!("mesh_ca for dom {dom} has no canonical issuer="))?;
    let issuer_id: IssuerId =
        issuer.parse().map_err(|_| format!("mesh_ca for dom {dom} has invalid issuer={issuer}"))?;
    let kid_text = attr(line, "kid").ok_or_else(|| format!("mesh_ca for dom {dom} has no kid="))?;
    let kid: KeyId = kid_text
        .parse()
        .map_err(|_| format!("mesh_ca for dom {dom} has invalid kid={kid_text}"))?;
    let pub_text = attr(line, "pub").ok_or_else(|| format!("mesh_ca for dom {dom} has no pub="))?;
    let ed25519_pub = hex32(pub_text)
        .ok_or_else(|| format!("mesh_ca for dom {dom} has invalid pub={pub_text}"))?;
    if ed25519_pub == [0; 32] {
        return Err(format!("mesh_ca for dom {dom} has zero pub"));
    }
    Ok(RootPin {
        domain: MeshDomain::from_name(dom),
        key: AuthorityKey { issuer_id, kid, ed25519_pub },
    })
}

fn attr<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.split_whitespace().find_map(|word| {
        let (key, value) = word.split_once('=')?;
        (key == name).then_some(value)
    })
}

fn nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn hex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (slot, pair) in out.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
        *slot = nibble(pair[0])? << 4 | nibble(pair[1])?;
    }
    Some(out)
}

/// One domain's sync state.
pub struct Syncer {
    pub domain: Domain,
    root: RootPin,
    state: CrlState,
    fields: Option<CrlFields>,
}

impl Syncer {
    /// Restore the canonical installed CRL, when present and valid under `root`.
    /// A missing installed file starts at an empty floor; an old, corrupt, or
    /// wrongly signed installed file is an error, never a silent reset.
    pub fn open(domain: Domain, root: RootPin) -> Result<Syncer, String> {
        let dst = domain.dst_file();
        let (state, fields) = match load_installed(&dst, &root)? {
            Some((state, fields)) => (state, Some(fields)),
            None => (CrlState::default(), None),
        };
        Ok(Syncer { domain, root, state, fields })
    }

    /// The highest admitted fields (None before the first install).
    pub fn floor(&self) -> Option<CrlFields> {
        self.fields
    }

    /// Require a fresh admitted list at `now_unix` (for the local installed view).
    pub fn fresh(&self, now_unix: u64) -> Result<CrlFields, String> {
        self.state
            .fresh(now_unix)
            .map(|view| view.fields())
            .map_err(|e| format!("CRL refused: {e:?}"))
    }

    /// Fetch, verify, refuse a rollback, install.
    pub fn sync(&mut self) -> Result<Synced, String> {
        self.sync_at(wall_clock())
    }

    /// [`Syncer::sync`] with an explicit local clock.
    pub fn sync_at(&mut self, now_unix: u64) -> Result<Synced, String> {
        let src = self.domain.src_file();
        let raw = fs::read(&src).map_err(|e| format!("{}: {e}", src.display()))?;
        let published_unix = file_mtime(&src)?;
        let verified = VerifiedCrl::verify(&raw, &self.root, published_unix)
            .map_err(|e| format!("{}: CRL refused: {e:?}", src.display()))?;
        let fields = verified.fields();
        let advance = self
            .state
            .publish(verified, now_unix)
            .map_err(|e| format!("{}: CRL refused: {e:?}", src.display()))?;
        let dst = self.domain.dst_file();
        if let Err(error) = install_atomic(&dst, &raw, published_unix) {
            // Keep the in-memory floor aligned with the still-installed file.
            if let Ok(Some((state, fields))) = load_installed(&dst, &self.root) {
                self.state = state;
                self.fields = Some(fields);
            }
            return Err(error);
        }
        self.fields = Some(fields);
        let (seq, epoch) = (fields.seq, fields.current_epoch);
        Ok(match advance {
            Advance::Newer => Synced::Installed { seq, epoch },
            Advance::Same => Synced::Confirmed { seq, epoch },
        })
    }
}

fn load_installed(path: &Path, root: &RootPin) -> Result<Option<(CrlState, CrlFields)>, String> {
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let published_unix = file_mtime(path)?;
    let verified = VerifiedCrl::verify(&raw, root, published_unix)
        .map_err(|e| format!("{}: installed CRL refused: {e:?}", path.display()))?;
    let fields = verified.fields();
    Ok(Some((CrlState::restore(verified), fields)))
}

fn file_mtime(path: &Path) -> Result<u64, String> {
    let modified = fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    modified
        .duration_since(UNIX_EPOCH)
        .map(|age| age.as_secs())
        .map_err(|_| format!("{}: modification time is before the epoch", path.display()))
}

fn wall_clock() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|age| age.as_secs()).unwrap_or(0)
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_path(path: &Path) -> PathBuf {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or(CRL_FILE);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = format!(".{name}.tmp.{}.{seq}", std::process::id());
    match path.parent() {
        Some(parent) => parent.join(tmp),
        None => PathBuf::from(tmp),
    }
}

fn publication_time(secs: u64) -> Result<SystemTime, String> {
    UNIX_EPOCH
        .checked_add(Duration::from_secs(secs))
        .ok_or_else(|| format!("publication time {secs} out of range"))
}

/// Atomically publish `bytes` with the source publication time as its mtime.
///
/// On r9 a 9P server may refuse `wstat` rename onto an existing name; there
/// the writer falls back to a synced in-place rewrite. Readers always reject a
/// torn CRL by its signature.
pub fn install_atomic(path: &Path, bytes: &[u8], published_unix: u64) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let when = publication_time(published_unix)?;
    let tmp = temp_path(path);
    let write_tmp = || -> Result<(), String> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        file.write_all(bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
        file.set_modified(when).map_err(|e| format!("{}: {e}", tmp.display()))?;
        file.sync_all().map_err(|e| format!("{}: {e}", tmp.display()))?;
        Ok(())
    };
    if let Err(error) = write_tmp() {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    match fs::rename(&tmp, path) {
        Ok(()) => {
            sync_parent(path);
            Ok(())
        }
        Err(error) => {
            #[cfg(not(target_os = "r9"))]
            {
                let _ = fs::remove_file(&tmp);
                Err(format!("{}: {error}", path.display()))
            }
            #[cfg(target_os = "r9")]
            {
                let _ = &error;
                let _ = fs::remove_file(path);
                if fs::rename(&tmp, path).is_ok() {
                    sync_parent(path);
                    return Ok(());
                }
                let rewrite = || -> std::io::Result<()> {
                    let mut file = fs::OpenOptions::new()
                        .write(true)
                        .create(true)
                        .truncate(true)
                        .open(path)?;
                    file.write_all(bytes)?;
                    file.set_modified(when)?;
                    file.sync_all()
                };
                let result = rewrite();
                let _ = fs::remove_file(&tmp);
                result.map_err(|e| format!("{}: {e}", path.display()))
            }
        }
    }
}

fn sync_parent(path: &Path) {
    #[cfg(not(target_os = "r9"))]
    if let Some(parent) = path.parent()
        && let Ok(dir) = fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    #[cfg(target_os = "r9")]
    let _ = path;
}

#[cfg(test)]
mod tests;
