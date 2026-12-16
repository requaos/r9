//! `auth/crlsync`: keep each domain's `/n/dom/<dom>/revoked.roar` in step
//! with the domain authority (LOGIN-MESH-DESIGN §9, login step 9).
//!
//! Harvey has no CRL; the nearest shape is `aux/timesync`, a small daemon
//! that polls a remote source and installs what it learns locally, so the
//! name follows it (`crl` + `sync`) and it lives with the other auth
//! daemons.  Each poll reads the authority's CRL from a mounted export
//! (`/n/authdom/<dom>/revoked.roar` by default: the authority's `/n/dom`
//! mounted with `mount`, which tries the sealed MAEAD mount first), and:
//!
//! 1. verifies it against the `mesh_ca` key (signature, domain, body);
//! 2. refuses a rollback of `crl_seq` or the epoch (`crypto::crl::CrlFloor`,
//!    seeded from the file already installed);
//! 3. installs it by rewriting `/n/dom/<dom>/revoked.roar` in place (Plan 9
//!    wstat cannot rename onto an existing name; the r9-rebuild approach).
//!    A torn read fails the signature check and readers keep their last
//!    verified view.
//!
//! The same CRL confirmed again is rewritten too, so the file's date is the
//! last time the authority was seen to serve it: the wall-clock sanity
//! check in `crypto::crl::freshness` then measures how long this node has
//! been out of touch, and the epoch the authority publishes is recorded in
//! the installed header (factotum keeps it as `mesh_crl epoch=`).  Polling
//! stands in for QTLEASED invalidation until that exists.

#![forbid(unsafe_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crypto::cert::InlineAuthorityDir;
use crypto::crl::{Advance, CrlFloor, decode_crl};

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
    /// The installed CRL was confirmed (and re-dated).
    Confirmed { seq: u64, epoch: u16 },
}

/// One domain's sync state.
#[derive(Debug)]
pub struct Syncer {
    pub domain: Domain,
    authority: InlineAuthorityDir,
    floor: CrlFloor,
}

impl Syncer {
    /// Start from the CRL already installed, when it verifies.
    pub fn new(domain: Domain, authority: InlineAuthorityDir) -> Syncer {
        let floor = fs::read(domain.dst_file())
            .ok()
            .and_then(|raw| decode_crl(&raw, &domain.dom, &authority, 0, 0).ok())
            .map(|(_, h)| {
                let mut floor = CrlFloor::default();
                floor.raise(&h);
                floor
            })
            .unwrap_or_default();
        Syncer { domain, authority, floor }
    }

    /// The highest `crl_seq` and epoch installed.
    pub fn floor(&self) -> CrlFloor {
        self.floor
    }

    /// Fetch, verify, refuse a rollback, install.
    pub fn sync(&mut self) -> Result<Synced, String> {
        let src = self.domain.src_file();
        let raw = fs::read(&src).map_err(|e| format!("{}: {e}", src.display()))?;
        let (_, header) =
            decode_crl(&raw, &self.domain.dom, &self.authority, self.floor.epoch, self.floor.seq)
                .map_err(|e| format!("{}: CRL refused: {e:?}", src.display()))?;
        let advance = self.floor.admit(&header).map_err(|e| format!("{}: {e}", src.display()))?;
        rewrite_in_place(&self.domain.dst_file(), &raw)?;
        self.floor.raise(&header);
        let (seq, epoch) = (header.crl_seq(), header.current_epoch());
        Ok(match advance {
            Advance::Newer => Synced::Installed { seq, epoch },
            Advance::Same => Synced::Confirmed { seq, epoch },
        })
    }
}

/// Rewrite `path` in place: one write over the old bytes, truncating first
/// only when the new file is shorter (r9-rebuild `rewrite_file`).
pub fn rewrite_in_place(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let io = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let mut file =
        fs::OpenOptions::new().write(true).create(true).truncate(false).open(path).map_err(io)?;
    if file.metadata().map_err(io)?.len() > bytes.len() as u64 {
        file = fs::OpenOptions::new().write(true).truncate(true).open(path).map_err(io)?;
    }
    file.write_all(bytes).map_err(io)?;
    file.flush().map_err(io)
}

#[cfg(test)]
mod tests;
