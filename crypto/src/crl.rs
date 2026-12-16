//! The one CRL freshness and epoch policy (owner decisions Q4 and Q5,
//! 2026-12-16; LOGIN-MESH-DESIGN §9, login step 9).
//!
//! * The current epoch is the value the domain authority publishes in the
//!   signed CRL header ([`SignedCrlHeader::current_epoch`]).  It never moves
//!   backwards and the wall clock never advances it; 1 epoch = 1 day.
//! * The wall clock is only a sanity check on the CRL file's date: a file
//!   dated in the future, or older than [`MAX_CRL_AGE_EPOCHS`] epochs, is
//!   stale.
//! * A stale CRL allows a local console login with a warning; mesh dials,
//!   serving and new mesh sessions are refused until it is refreshed.
//!
//! factotum, meshsession, `auth/crlsync` and the login supervisors all call
//! [`freshness`], [`CrlFloor::admit`] and [`current_epoch`], so the rule is
//! written once.

use core::fmt;

use crate::cert::{
    AuthorityDirectory, CertError, CrlChecker, DalekEd25519, MeshCert, NoRevocations, RoaringCrl,
    RoaringSet, SignedCrlHeader, hash_auth_domain,
};

/// One epoch (owner Q4): a day.
pub const EPOCH_SECS: u64 = 86_400;

/// A CRL is fresh for its own epoch and one more: the authority re-signs at
/// least once an epoch, and a day's grace covers a late refresh.
pub const MAX_CRL_AGE_EPOCHS: u64 = 2;

/// What a verified CRL says about itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CrlStamp {
    /// The signed `crl_seq`.
    pub seq: u64,
    /// The domain's current epoch, from the signed header (0: none).
    pub epoch: u16,
    /// When the file was written (its mtime), seconds since 1970.
    pub published_unix: u64,
}

impl CrlStamp {
    /// The stamp of a verified header written at `published_unix`.
    pub fn of(header: &SignedCrlHeader, published_unix: u64) -> CrlStamp {
        CrlStamp { seq: header.crl_seq(), epoch: header.current_epoch(), published_unix }
    }
}

/// Why a CRL view is stale.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stale {
    /// No verified CRL.
    NoCrl,
    /// The header publishes no epoch (0): the authority must sign with
    /// `domctl pack-crl epoch=`.
    NoEpoch { seq: u64 },
    /// The file is dated more than an epoch in the future.
    FutureDated,
    /// The file is older than [`MAX_CRL_AGE_EPOCHS`] epochs.
    TooOld { epoch: u16, age_secs: u64 },
}

/// The verdict on a CRL view.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Freshness {
    /// New mesh sessions may start.
    Fresh,
    /// Local console login only, with a warning; no mesh dials or serving.
    Stale(Stale),
    /// The view's epoch is below one already seen: an older file was put
    /// back.  Treated like [`Freshness::Stale`], and never installed.
    Rollback { epoch: u16, newest: u16 },
}

impl Freshness {
    /// Whether new mesh sessions may start.
    pub fn is_fresh(&self) -> bool {
        matches!(self, Freshness::Fresh)
    }

    /// `Ok(())` when fresh, the verdict otherwise.
    pub fn into_result(self) -> Result<(), Freshness> {
        if self.is_fresh() { Ok(()) } else { Err(self) }
    }
}

impl fmt::Display for Freshness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Freshness::Fresh => f.write_str("the domain CRL is fresh"),
            Freshness::Stale(Stale::NoCrl) => f.write_str("no verified domain CRL"),
            Freshness::Stale(Stale::NoEpoch { seq }) => {
                write!(f, "the domain CRL (seq {seq}) publishes no epoch")
            }
            Freshness::Stale(Stale::FutureDated) => {
                f.write_str("the domain CRL is dated in the future; check the clock")
            }
            Freshness::Stale(Stale::TooOld { epoch, age_secs }) => write!(
                f,
                "the domain CRL (epoch {epoch}) is {} hours old; refusing new sessions until it is refreshed",
                age_secs / 3600
            ),
            Freshness::Rollback { epoch, newest } => {
                write!(f, "the domain CRL epoch {epoch} is behind epoch {newest}")
            }
        }
    }
}

/// The freshness rule, the only one: may a new mesh session start on this
/// view of the CRL?
///
/// * no verified CRL: stale;
/// * the header publishes no epoch (0): stale;
/// * the epoch is below `newest_epoch`, one already seen: rollback;
/// * the wall clock, as a sanity check only: a file dated more than an
///   epoch in the future, or more than [`MAX_CRL_AGE_EPOCHS`] old, is stale.
///
/// The epoch itself comes from the authority, never from the clock.
pub fn freshness(stamp: Option<&CrlStamp>, newest_epoch: u16, now_unix: u64) -> Freshness {
    let Some(s) = stamp else {
        return Freshness::Stale(Stale::NoCrl);
    };
    if s.epoch == 0 {
        return Freshness::Stale(Stale::NoEpoch { seq: s.seq });
    }
    if s.epoch < newest_epoch {
        return Freshness::Rollback { epoch: s.epoch, newest: newest_epoch };
    }
    if s.published_unix > now_unix.saturating_add(EPOCH_SECS) {
        return Freshness::Stale(Stale::FutureDated);
    }
    let age_secs = now_unix.saturating_sub(s.published_unix);
    if age_secs > MAX_CRL_AGE_EPOCHS * EPOCH_SECS {
        return Freshness::Stale(Stale::TooOld { epoch: s.epoch, age_secs });
    }
    Freshness::Fresh
}

/// The epoch certificates are checked against: the highest epoch a
/// verified CRL has published, never below the configured floor (the
/// `mesh_ca epoch=` attribute).  The wall clock plays no part.
pub fn current_epoch(published: u16, configured_floor: u16) -> u16 {
    published.max(configured_floor)
}

/// What [`CrlFloor::admit`] makes of a verified header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Advance {
    /// The view already held: same `crl_seq`, same epoch.
    Same,
    /// A newer CRL; [`CrlFloor::raise`] records it.
    Newer,
}

/// A refused CRL: older than one already accepted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rollback {
    /// `crl_seq` below the accepted one.
    Seq { incoming: u64, accepted: u64 },
    /// The epoch below the accepted one.
    Epoch { incoming: u16, accepted: u16 },
    /// The accepted `crl_seq` again, with another epoch: two different
    /// signed CRLs under one sequence number.
    Conflict { seq: u64 },
}

impl fmt::Display for Rollback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Rollback::Seq { incoming, accepted } => {
                write!(f, "CRL rollback refused: seq {incoming} is below seq {accepted}")
            }
            Rollback::Epoch { incoming, accepted } => {
                write!(f, "CRL rollback refused: epoch {incoming} is below epoch {accepted}")
            }
            Rollback::Conflict { seq } => {
                write!(f, "CRL refused: seq {seq} was already accepted with another epoch")
            }
        }
    }
}

/// The highest `crl_seq` and epoch accepted so far: both only move up.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CrlFloor {
    /// The accepted `crl_seq` (0: none yet).
    pub seq: u64,
    /// The accepted epoch (0: none yet).
    pub epoch: u16,
}

impl CrlFloor {
    /// Whether a verified header may replace the accepted view.
    pub fn admit(&self, header: &SignedCrlHeader) -> Result<Advance, Rollback> {
        let (seq, epoch) = (header.crl_seq(), header.current_epoch());
        if seq < self.seq {
            return Err(Rollback::Seq { incoming: seq, accepted: self.seq });
        }
        if epoch < self.epoch {
            return Err(Rollback::Epoch { incoming: epoch, accepted: self.epoch });
        }
        if seq == self.seq && self.seq != 0 {
            return if epoch == self.epoch {
                Ok(Advance::Same)
            } else {
                Err(Rollback::Conflict { seq })
            };
        }
        Ok(Advance::Newer)
    }

    /// Record an admitted header.
    pub fn raise(&mut self, header: &SignedCrlHeader) {
        self.seq = self.seq.max(header.crl_seq());
        self.epoch = self.epoch.max(header.current_epoch());
    }
}

/// Verify a `revoked.roar` image for `dom`: the envelope, the authority's
/// signature (a delegated signer's certificate checked at `epoch`), the
/// body digest and both bitmaps.  `min_seq` refuses a sequence rollback.
pub fn decode_crl<D: AuthorityDirectory>(
    raw: &[u8],
    dom: &str,
    authorities: &D,
    epoch: u16,
    min_seq: u64,
) -> Result<(RoaringCrl, SignedCrlHeader), CertError> {
    let (header, serials, uids) = SignedCrlHeader::decode_and_verify_chained(
        &DalekEd25519,
        &NoRevocations,
        authorities,
        raw,
        &hash_auth_domain(dom),
        epoch,
        min_seq,
    )?;
    let crl = RoaringCrl {
        serials: RoaringSet::from_bytes(serials)?,
        uids: RoaringSet::from_bytes(uids)?,
        min_valid_epoch: header.min_valid_epoch(),
    };
    Ok((crl, header))
}

/// A live session's re-check of an already verified certificate against a
/// newer CRL and epoch: its serial, its principal, the CRL's epoch floor and
/// its validity window.  The signature was checked when it was accepted.
pub fn recheck<C: CrlChecker + ?Sized>(
    cert: &MeshCert,
    crl: &C,
    epoch: u16,
) -> Result<(), CertError> {
    if crl.is_serial_revoked(cert.serial_id()) {
        return Err(CertError::RevokedSerial(cert.serial_id()));
    }
    let uid = cert.principal_uid();
    if uid != 0 && crl.is_principal_revoked(uid) {
        return Err(CertError::RevokedPrincipal(uid));
    }
    if cert.valid_from_epoch() < crl.min_valid_epoch() {
        return Err(CertError::BelowCrlEpochFloor {
            cert_epoch: cert.valid_from_epoch(),
            floor: crl.min_valid_epoch(),
        });
    }
    if epoch != 0 && epoch > cert.expires_epoch() {
        return Err(CertError::Expired { current: epoch, expires: cert.expires_epoch() });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = EPOCH_SECS;
    const NOW: u64 = 1_800_000_000;

    fn stamp(seq: u64, epoch: u16, published_unix: u64) -> CrlStamp {
        CrlStamp { seq, epoch, published_unix }
    }

    #[test]
    fn a_dated_recent_crl_is_fresh() {
        assert_eq!(freshness(Some(&stamp(3, 412, NOW - DAY)), 412, NOW), Freshness::Fresh);
        assert_eq!(freshness(Some(&stamp(3, 413, NOW)), 412, NOW), Freshness::Fresh);
    }

    #[test]
    fn no_crl_and_no_epoch_are_stale() {
        assert_eq!(freshness(None, 0, NOW), Freshness::Stale(Stale::NoCrl));
        let v = freshness(Some(&stamp(9, 0, NOW)), 0, NOW);
        assert_eq!(v, Freshness::Stale(Stale::NoEpoch { seq: 9 }));
        assert_eq!(v.to_string(), "the domain CRL (seq 9) publishes no epoch");
    }

    #[test]
    fn an_epoch_behind_one_seen_is_a_rollback() {
        let v = freshness(Some(&stamp(3, 411, NOW)), 412, NOW);
        assert_eq!(v, Freshness::Rollback { epoch: 411, newest: 412 });
        assert!(!v.is_fresh());
        assert_eq!(v.to_string(), "the domain CRL epoch 411 is behind epoch 412");
    }

    #[test]
    fn the_wall_clock_is_a_sanity_check_on_the_file_date() {
        let old = freshness(Some(&stamp(3, 412, NOW - 2 * DAY - 1)), 412, NOW);
        assert_eq!(old, Freshness::Stale(Stale::TooOld { epoch: 412, age_secs: 2 * DAY + 1 }));
        assert!(old.to_string().contains("48 hours old"));
        assert!(freshness(Some(&stamp(3, 412, NOW - 2 * DAY)), 412, NOW).is_fresh());
        let future = freshness(Some(&stamp(3, 412, NOW + DAY + 1)), 412, NOW);
        assert_eq!(future, Freshness::Stale(Stale::FutureDated));
        assert!(freshness(Some(&stamp(3, 412, NOW + DAY)), 412, NOW).is_fresh());
    }

    #[test]
    fn the_current_epoch_comes_from_the_crl_never_below_the_floor() {
        assert_eq!(current_epoch(412, 1), 412);
        assert_eq!(current_epoch(0, 7), 7);
        assert_eq!(current_epoch(3, 7), 7);
    }
}
