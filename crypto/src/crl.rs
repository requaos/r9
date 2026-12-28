//! Encoding-independent CRL freshness and epoch policy.
//!
//! Verified canonical CRLs expose their sequence, epoch floor, and published
//! epoch through [`crate::identity::VerifiedCrl`]. This module owns only the
//! shared scalar rule:
//!
//! * The current epoch is published by the domain authority in a verified
//!   canonical CRL. It never moves backwards and the wall clock never
//!   advances it; 1 epoch = 1 day.
//! * The wall clock is only a sanity check on the CRL's trusted publication
//!   time: a list dated in the future, or older than [`MAX_CRL_AGE_EPOCHS`]
//!   epochs, is stale.
//! * A stale CRL refuses new mesh sessions until it is refreshed.
//!
//! Callers supply a [`CrlStamp`] built from verified canonical fields; this
//! module performs no parsing or decoding.

use core::fmt;

/// One epoch: a day.
pub const EPOCH_SECS: u64 = 86_400;

/// A CRL is fresh for its own epoch and one more: the authority re-signs at
/// least once an epoch, and a day's grace covers a late refresh.
pub const MAX_CRL_AGE_EPOCHS: u64 = 2;

/// What a verified CRL says about itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CrlStamp {
    /// The signed `crl_seq`.
    pub seq: u64,
    /// The domain's current epoch, from the signed CRL (0: none).
    pub epoch: u16,
    /// When the file was written (its mtime), seconds since 1970.
    pub published_unix: u64,
}

/// Why a CRL view is stale.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stale {
    /// No verified CRL.
    NoCrl,
    /// The CRL publishes no epoch (0): the authority must publish a nonzero
    /// current epoch.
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
/// * the CRL publishes no epoch (0): stale;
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

/// How a new verified CRL advanced the accepted state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Advance {
    /// The view already held: same `crl_seq`, same epoch.
    Same,
    /// A newer CRL was accepted.
    Newer,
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
