//! The time of day: the wall clock's state, its reading without a lock,
//! and the donor's three adjustments (plan 09-10, STD-06; the owner's
//! D-12 and D-15 — the donor's `port/tod.c`).
//!
//! The clock is a fast counter read through two numbers — where the epoch
//! stood when the counter stood at zero (the anchor), and how fast the
//! counter runs (the rate) — and, while a trim is on, three more.  `port`
//! cannot read a counter: an architecture reads its own and asks here
//! what that reading means, so the arithmetic, and its consistency, are
//! written once for both.
//!
//! A reader may be anywhere — a syscall, the `#c/bintime` read, a timer
//! in the network stack — so a reading locks nothing.  The words sit
//! under a seqlock's version: a writer makes the version odd, stores, and
//! makes it even again; a reader that finds it odd, or finds it moved
//! across its reading, reads again.  So a reading is always one whole
//! state — an anchor of one rate, a trim with its own start — and never
//! two states' words mixed, which would name a time far from either.
//! The writers (the boot's anchor and the three writes) exclude each
//! other with the writers' lock, so two never stand inside one version.
//!
//! What the three writes mean, as the donor has them (cons(3)) — and the
//! places r9 reads them differently:
//!
//!   * `'n'`: the time is the nanoseconds written, from now; a trim in
//!     progress ends (the donor's `todset` clears its delta).  The time
//!     may step backwards: a set is a set.
//!   * `'d'`: the clock moves by `delta` nanoseconds, evenly, over
//!     `period` seconds from now — a slew, so the time never steps.  A
//!     trim replaced before its period ends keeps the part of it already
//!     gone (the clock stands where it stood) and the new one runs from
//!     there.  The donor adds whole nanoseconds per slow-clock tick
//!     (`delta / n`, truncated); here the ramp is exact nanoseconds of
//!     the fast clock and reaches `delta` at the period's end.  A period
//!     of zero is one second (the donor's rule).  A delta larger than
//!     its period has the period lengthened to the delta, so a trim
//!     never turns the clock's rate negative (the donor truncates its
//!     per-tick delta to keep that, and its reading stands still under
//!     its own monotonic guard).
//!   * `'f'`: the counter runs at the rate written, from now.  The donor
//!     re-reads the ticks since its last fix (a second or two back), so
//!     its reading steps by the correction accumulated there; here the
//!     reading is continuous at the write — the anchor moves with the
//!     rate, so the time is the same on both sides — and the new rate
//!     applies to what is measured after it.  A trim in progress goes
//!     on at its own slope: its part gone joins the anchor, and what is
//!     left of its delta runs over what is left of its period.
//!
//! What the three refuse is `parse`'s (the donor's `Ebadtimectl`): a
//! record too short for its letter, a letter that is none of the three, a
//! rate of zero, a time before the epoch.  The donor passes a letter it
//! does not know by in silence (its `switch` has no default) and takes a
//! negative `'n'` as a one-tick trim; both are refused here, loudly.
//!
//! One thing the writes do not touch: the rate the kernel's own tick and
//! `tos->cyclefreq` go by is the timer module's, measured at boot.  `'f'`
//! is the wall clock's rate alone.

use core::sync::atomic::{AtomicI64, AtomicU64, Ordering, fence};

use crate::mcslock::{Lock, LockNode};

/// The donor's `Ebadtimectl`: what a bad time control message answers.
pub const EBADTIMECTL: &str = "bad time control message";

/// What a write meets when no architecture anchored a clock.
pub const ENOCLOCK: &str = "devcons: no clock to set";

const NSEC_PER_SEC: u64 = 1_000_000_000;

/// One of `#c/bintime`'s three writes (cons(3)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adjust {
    /// `'n'` and eight bytes: the time is `nsec` nanoseconds since the
    /// epoch, from now.
    Nanoseconds(u64),
    /// `'d'`, eight bytes and four: the clock moves by `delta`
    /// nanoseconds, evenly, over `period` seconds from now.
    Drift { delta: i64, period: u32 },
    /// `'f'` and eight bytes: the counter runs at `hz` Hz from now.
    Frequency(u64),
}

/// A write to `#c/bintime`: the one command it carries, and how many
/// bytes that command took (what stands after it is not the file's).
/// The record is in the processor's native byte order, as the read's is
/// (the owner's D-11).
pub fn parse(buf: &[u8]) -> crate::Result<(Adjust, usize)> {
    let Some((&letter, rest)) = buf.split_first() else {
        return Err(EBADTIMECTL);
    };
    // A number of the record, read the way a program on this processor
    // writes its own integers.
    let number = |at: usize| u64::from_ne_bytes(rest[at..at + 8].try_into().expect("eight bytes"));
    match letter {
        b'n' if rest.len() >= 8 => {
            let nsec = number(0);
            if nsec > i64::MAX as u64 {
                return Err(EBADTIMECTL);
            }
            Ok((Adjust::Nanoseconds(nsec), 9))
        }
        b'd' if rest.len() >= 12 => {
            let delta = i64::from_ne_bytes(rest[0..8].try_into().expect("eight bytes"));
            let period = u32::from_ne_bytes(rest[8..12].try_into().expect("four bytes"));
            Ok((Adjust::Drift { delta, period }, 13))
        }
        b'f' if rest.len() >= 8 && number(0) > 0 => Ok((Adjust::Frequency(number(0)), 9)),
        _ => Err(EBADTIMECTL),
    }
}

/// The clock's state: five words, consistent only under the version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Words {
    /// The clock's reading, in nanoseconds since the epoch, had the
    /// counter stood at zero: the raw reading is the anchor plus the
    /// counter's nanoseconds.
    anchor_ns: i64,
    /// The counter's rate in Hz: 0 until the boot's anchor publishes the
    /// clock, and never after it.
    hz: u64,
    /// The trim: `delta_ns` nanoseconds in all, spread evenly over
    /// `period_ns` nanoseconds of the raw clock from `start_ns`.  No
    /// trim: `period_ns` is 0.
    delta_ns: i64,
    period_ns: u64,
    start_ns: i64,
}

/// An architecture's wall clock: read from anywhere, written by the
/// boot's anchor and `#c/bintime`'s three writes.
pub struct Tod {
    /// The writers' lock: one writer at a time, so two never stand
    /// inside one version.  Readings never take it.
    writers: Lock<()>,
    /// The seqlock's version: odd while a write is in progress.
    version: AtomicU64,
    anchor_ns: AtomicI64,
    hz: AtomicU64,
    delta_ns: AtomicI64,
    period_ns: AtomicU64,
    start_ns: AtomicI64,
}

impl Tod {
    /// A clock not yet anchored: every reading is `None` until `publish`.
    pub const fn new() -> Tod {
        Tod {
            writers: Lock::new("tod", ()),
            version: AtomicU64::new(0),
            anchor_ns: AtomicI64::new(0),
            hz: AtomicU64::new(0),
            delta_ns: AtomicI64::new(0),
            period_ns: AtomicU64::new(0),
            start_ns: AtomicI64::new(0),
        }
    }

    /// Nanoseconds of `ticks` counts of a counter at `hz`.
    fn counter_ns(ticks: u64, hz: u64) -> i128 {
        (u128::from(ticks) * u128::from(NSEC_PER_SEC) / u128::from(hz)) as i128
    }

    /// The raw reading of `ticks`: the anchor and the counter.
    fn raw(ticks: u64, words: &Words) -> i128 {
        i128::from(words.anchor_ns) + Self::counter_ns(ticks, words.hz)
    }

    /// How much of the trim's period is gone by `ticks`: the raw clock
    /// since `start_ns`, and the whole period once it has passed.
    fn gone(ticks: u64, words: &Words) -> i128 {
        if words.period_ns == 0 {
            return 0;
        }
        (Self::raw(ticks, words) - i128::from(words.start_ns)).clamp(0, i128::from(words.period_ns))
    }

    /// The trim's part gone by `ticks`: the delta's share of the period
    /// that is gone.
    fn trim(ticks: u64, words: &Words) -> i128 {
        if words.period_ns == 0 {
            return 0;
        }
        i128::from(words.delta_ns) * Self::gone(ticks, words) / i128::from(words.period_ns)
    }

    /// The reading of `ticks`: the raw reading and the trim's part gone.
    fn reading(ticks: u64, words: &Words) -> i128 {
        Self::raw(ticks, words) + Self::trim(ticks, words)
    }

    fn load(&self) -> Words {
        Words {
            anchor_ns: self.anchor_ns.load(Ordering::Relaxed),
            hz: self.hz.load(Ordering::Relaxed),
            delta_ns: self.delta_ns.load(Ordering::Relaxed),
            period_ns: self.period_ns.load(Ordering::Relaxed),
            start_ns: self.start_ns.load(Ordering::Relaxed),
        }
    }

    fn store(&self, words: &Words) {
        self.anchor_ns.store(words.anchor_ns, Ordering::Relaxed);
        self.hz.store(words.hz, Ordering::Relaxed);
        self.delta_ns.store(words.delta_ns, Ordering::Relaxed);
        self.period_ns.store(words.period_ns, Ordering::Relaxed);
        self.start_ns.store(words.start_ns, Ordering::Relaxed);
    }

    /// A writer's section: under the writers' lock, the version odd
    /// across the stores.  `f` changes the words and says whether it did;
    /// what it did not store is not published.
    fn write(&self, f: impl FnOnce(&mut Words) -> bool) -> bool {
        let node = LockNode::new();
        let _writers = self.writers.lock(&node);
        self.version.fetch_add(1, Ordering::Relaxed);
        fence(Ordering::Release);
        let mut words = self.load();
        let done = f(&mut words);
        if done {
            self.store(&words);
        }
        self.version.fetch_add(1, Ordering::Release);
        done
    }

    /// Anchor the clock: at the counter's `ticks` the time is `epoch_ns`
    /// nanoseconds since the epoch, and the counter runs at `hz`.  Once —
    /// a clock already anchored keeps its anchor (where an architecture
    /// anchors lazily, two first readings may both compute one, and the
    /// first stands); and never at a rate of zero.  False when nothing
    /// was anchored.
    pub fn publish(&self, ticks: u64, hz: u64, epoch_ns: u64) -> bool {
        self.write(|words| {
            if words.hz != 0 || hz == 0 {
                return false;
            }
            let Ok(anchor_ns) = i64::try_from(i128::from(epoch_ns) - Self::counter_ns(ticks, hz))
            else {
                return false;
            };
            *words = Words { anchor_ns, hz, delta_ns: 0, period_ns: 0, start_ns: 0 };
            true
        })
    }

    /// The time at the counter's `ticks`: nanoseconds since the epoch (a
    /// time before it reads 0) and the counter's rate in Hz — both of one
    /// state, so they describe one instant.  `None` until the clock is
    /// anchored.
    pub fn get(&self, ticks: u64) -> Option<(u64, u64)> {
        loop {
            let before = self.version.load(Ordering::Acquire);
            if before & 1 == 1 {
                // A writer stands inside its version: its words are not
                // one state yet.
                core::hint::spin_loop();
                continue;
            }
            let words = self.load();
            fence(Ordering::Acquire);
            if self.version.load(Ordering::Relaxed) != before {
                continue;
            }
            if words.hz == 0 {
                return None;
            }
            return Some((
                Self::reading(ticks, &words).clamp(0, i128::from(u64::MAX)) as u64,
                words.hz,
            ));
        }
    }

    /// Apply one of the three writes, `ticks` the counter now.  A clock
    /// that was never anchored is the one refusal; an adjustment whose
    /// anchor or start would overflow `i64` answers `EBADTIMECTL`.
    pub fn adjust(&self, ticks: u64, adjust: Adjust) -> crate::Result<()> {
        let mut err: Option<&'static str> = None;
        self.write(|words| {
            if words.hz == 0 {
                err = Some(ENOCLOCK);
                return false;
            }
            // The clock as it stands at `ticks`, and the anchor that reads
            // it there with no trim.
            let now = Self::reading(ticks, words);
            let anchor_at = |hz: u64| i64::try_from(now - Self::counter_ns(ticks, hz)).ok();
            match adjust {
                Adjust::Nanoseconds(nsec) => {
                    let Ok(anchor_ns) =
                        i64::try_from(i128::from(nsec) - Self::counter_ns(ticks, words.hz))
                    else {
                        err = Some(EBADTIMECTL);
                        return false;
                    };
                    words.anchor_ns = anchor_ns;
                    // The time is set: a trim in progress is over.
                    words.delta_ns = 0;
                    words.period_ns = 0;
                }
                Adjust::Drift { delta, period } => {
                    // The part of a trim already gone is kept: the new one
                    // runs from where the clock stands.
                    let (Some(anchor_ns), Ok(start_ns)) =
                        (anchor_at(words.hz), i64::try_from(now))
                    else {
                        err = Some(EBADTIMECTL);
                        return false;
                    };
                    words.anchor_ns = anchor_ns;
                    words.start_ns = start_ns;
                    words.delta_ns = 0;
                    words.period_ns = 0;
                    if delta != 0 {
                        words.delta_ns = delta;
                        let period_ns = u64::from(period.max(1)) * NSEC_PER_SEC;
                        words.period_ns = period_ns.max(delta.unsigned_abs());
                    }
                }
                Adjust::Frequency(hz) => {
                    if hz == 0 {
                        err = Some(EBADTIMECTL);
                        return false;
                    }
                    // The same reading on both sides of the new rate, and
                    // a trim in progress goes on at its own slope: the
                    // part of it gone joins the anchor, and what is left
                    // of the delta runs over what is left of the period.
                    // (Both read off the words as they stand, before the
                    // anchor moves.)
                    let (part, gone) = (Self::trim(ticks, words), Self::gone(ticks, words));
                    let Some(anchor_ns) = anchor_at(hz) else {
                        err = Some(EBADTIMECTL);
                        return false;
                    };
                    if words.period_ns != 0 {
                        let (Ok(part_i64), Ok(start_ns), Ok(rem_period)) = (
                            i64::try_from(part),
                            i64::try_from(now),
                            u64::try_from(i128::from(words.period_ns) - gone),
                        ) else {
                            err = Some(EBADTIMECTL);
                            return false;
                        };
                        let Some(new_delta) = words.delta_ns.checked_sub(part_i64) else {
                            err = Some(EBADTIMECTL);
                            return false;
                        };
                        words.delta_ns = new_delta;
                        words.period_ns = rem_period;
                        words.start_ns = start_ns;
                        if words.period_ns == 0 {
                            words.delta_ns = 0;
                        }
                    }
                    words.anchor_ns = anchor_ns;
                    words.hz = hz;
                }
            }
            true
        });
        match err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

impl Default for Tod {
    fn default() -> Tod {
        Tod::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clock at a billion Hz: one count is one nanosecond.
    const HZ: u64 = 1_000_000_000;

    /// One second, in nanoseconds.
    const SEC: u64 = NSEC_PER_SEC;

    /// A clock anchored at count 1,000 to five seconds past the epoch.
    fn anchored() -> Tod {
        let tod = Tod::new();
        assert!(tod.publish(1_000, HZ, 5 * SEC));
        tod
    }

    /// `tod`'s reading at `ticks`, as a signed number.
    fn ns(tod: &Tod, ticks: u64) -> i128 {
        i128::from(tod.get(ticks).expect("anchored").0)
    }

    /// A record of `#c/bintime`: a letter and its numbers, each as a
    /// program on this processor writes it.
    fn record(letter: u8, numbers: &[&[u8]]) -> Vec<u8> {
        let mut buf = alloc::vec![letter];
        for number in numbers {
            buf.extend_from_slice(number);
        }
        buf
    }

    #[test]
    fn nothing_answers_before_the_anchor() {
        let tod = Tod::new();
        assert_eq!(tod.get(1_000), None);
        assert_eq!(tod.adjust(1_000, Adjust::Nanoseconds(5 * SEC)), Err(ENOCLOCK));
        // Never at a rate of zero.
        assert!(!tod.publish(1_000, 0, 5 * SEC));
        assert_eq!(tod.get(1_000), None);
    }

    #[test]
    fn the_anchor_reads_the_counter_at_its_rate() {
        let tod = anchored();
        assert_eq!(ns(&tod, 1_000), i128::from(5 * SEC));
        assert_eq!(ns(&tod, 1_500), i128::from(5 * SEC + 500));
        assert_eq!(ns(&tod, 0), i128::from(5 * SEC - 1_000));
        assert_eq!(tod.get(1_000), Some((5 * SEC, HZ)));
        // Half the rate: a count is two nanoseconds.
        let tod = Tod::new();
        assert!(tod.publish(1_000, 500_000_000, 5 * SEC));
        assert_eq!(ns(&tod, 2_000), i128::from(5 * SEC + 2_000));
    }

    /// The scaling is exact where it should be and never overflows: a
    /// decade of a 10 GHz counter scaled in u128 — the count times a
    /// thousand million is ten million million times u64's range — and
    /// the nanosecond result fits (the x86_64 clock's own pin, moved here
    /// with the arithmetic).
    #[test]
    fn the_counter_scales_whole_and_never_overflows() {
        let tod = Tod::new();
        let decade = 10_000_000_000 * 315_360_000;
        assert!(tod.publish(decade, 10_000_000_000, 1_000_000_000_000_000_000));
        assert_eq!(tod.get(decade), Some((1_000_000_000_000_000_000, 10_000_000_000)));
        assert_eq!(ns(&tod, decade + 10_000_000_000), i128::from(1_000_000_001_000_000_000u64));
        // Half a second of a 2.4 GHz counter is 500 ms.
        let tod = Tod::new();
        assert!(tod.publish(0, 2_400_000_000, 0));
        assert_eq!(ns(&tod, 1_200_000_000), i128::from(500_000_000));
    }

    #[test]
    fn the_anchor_is_taken_once() {
        let tod = anchored();
        assert!(!tod.publish(9_000, HZ, 9 * SEC));
        assert_eq!(ns(&tod, 1_000), i128::from(5 * SEC));
    }

    #[test]
    fn a_set_moves_the_time_and_ends_a_trim() {
        let tod = anchored();
        tod.adjust(2_000, Adjust::Drift { delta: (SEC as i64), period: 2 }).expect("anchored");
        // Ten seconds past the epoch from count 2,000, with no trim left.
        tod.adjust(2_000, Adjust::Nanoseconds(10 * SEC)).expect("anchored");
        assert_eq!(ns(&tod, 2_000), i128::from(10 * SEC));
        assert_eq!(ns(&tod, 12_000), i128::from(10 * SEC + 10_000));
        // And backwards is allowed: a set is a set.
        tod.adjust(2_000, Adjust::Nanoseconds(SEC)).expect("anchored");
        assert_eq!(ns(&tod, 2_000), i128::from(SEC));
    }

    #[test]
    fn a_trim_is_even_and_ends_at_its_delta() {
        let tod = anchored();
        // From count 3,000 (five seconds and two microseconds past the
        // epoch): a second over two.
        tod.adjust(3_000, Adjust::Drift { delta: (SEC as i64), period: 2 }).expect("anchored");
        assert_eq!(ns(&tod, 3_000), i128::from(5 * SEC + 2_000));
        assert_eq!(ns(&tod, 3_000 + SEC), i128::from(5 * SEC + 2_000 + SEC + SEC / 2));
        assert_eq!(ns(&tod, 3_000 + 2 * SEC), i128::from(5 * SEC + 2_000 + 2 * SEC + SEC));
        // The period gone, the whole delta is in and nothing more comes.
        assert_eq!(ns(&tod, 3_000 + 9 * SEC), i128::from(5 * SEC + 2_000 + 9 * SEC + SEC));
        // A second trim replaces the first, from where the clock stands
        // with the first's half second in: at 3,000 + one second, six
        // and a half seconds past the epoch.
        tod.adjust(3_000 + SEC, Adjust::Drift { delta: -(SEC as i64), period: 4 })
            .expect("anchored");
        // Two seconds into a four-second trim of a second back: half a
        // second of it is gone.
        assert_eq!(
            ns(&tod, 3_000 + 3 * SEC),
            i128::from(5 * SEC + 2_000 + SEC + SEC / 2 + 2 * SEC - SEC / 2)
        );
    }

    #[test]
    fn a_trim_backwards_is_even_too() {
        let tod = anchored();
        tod.adjust(3_000, Adjust::Drift { delta: -(SEC as i64), period: 2 }).expect("anchored");
        assert_eq!(ns(&tod, 3_000 + SEC), i128::from(5 * SEC + 2_000 + SEC / 2));
        assert_eq!(ns(&tod, 3_000 + 2 * SEC), i128::from(5 * SEC + 2_000 + SEC));
    }

    #[test]
    fn a_trims_period_has_its_floor_and_never_turns_the_rate_negative() {
        let tod = anchored();
        // Zero is one second: a second in, the second is all in.
        tod.adjust(0, Adjust::Drift { delta: (SEC as i64), period: 0 }).expect("anchored");
        assert_eq!(ns(&tod, SEC), i128::from(5 * SEC - 1_000 + SEC + SEC));
        // A delta past its period lengthens the period to the delta:
        // five seconds over five, not one.
        tod.adjust(0, Adjust::Drift { delta: (5 * SEC) as i64, period: 1 }).expect("anchored");
        assert_eq!(ns(&tod, SEC), i128::from(5 * SEC - 1_000 + SEC + SEC));
        assert_eq!(ns(&tod, 5 * SEC), i128::from(5 * SEC - 1_000 + 5 * SEC + 5 * SEC));
        // A second back over one second: the clock stands still for it,
        // and never goes back.
        tod.adjust(0, Adjust::Drift { delta: -(SEC as i64), period: 1 }).expect("anchored");
        assert_eq!(ns(&tod, SEC / 2), i128::from(5 * SEC - 1_000));
        assert_eq!(ns(&tod, SEC), i128::from(5 * SEC - 1_000));
        // No delta is no trim.
        tod.adjust(0, Adjust::Drift { delta: 0, period: 7 }).expect("anchored");
        assert_eq!(ns(&tod, SEC), i128::from(5 * SEC - 1_000 + SEC));
    }

    #[test]
    fn a_reading_before_the_epoch_reads_zero() {
        let tod = Tod::new();
        // The counter a second past the anchor of one second past the epoch.
        assert!(tod.publish(2 * SEC, HZ, SEC));
        assert_eq!(tod.get(0), Some((0, HZ)));
        assert_eq!(tod.get(3 * SEC), Some((2 * SEC, HZ)));
    }

    #[test]
    fn a_new_rate_keeps_the_reading_and_changes_the_clock_after_it() {
        let tod = anchored();
        assert_eq!(ns(&tod, 3_000), i128::from(5 * SEC + 2_000));
        tod.adjust(3_000, Adjust::Frequency(2 * HZ)).expect("anchored");
        // The same instant on both sides; then two counts a nanosecond.
        assert_eq!(tod.get(3_000), Some((5 * SEC + 2_000, 2 * HZ)));
        assert_eq!(ns(&tod, 4_000), i128::from(5 * SEC + 2_500));
        // A second over one second from count 4,000 — five seconds, two
        // and a half microseconds past the epoch — and a quarter of a
        // second in (half a second of counts at the fast rate) the rate
        // goes back: the reading stands, and the three quarters left of
        // the delta run over the three quarters left of the period.
        tod.adjust(4_000, Adjust::Drift { delta: (SEC as i64), period: 1 }).expect("anchored");
        let changed = 4_000 + SEC / 2;
        assert_eq!(ns(&tod, changed), i128::from(5 * SEC + 2_500 + SEC / 2));
        tod.adjust(changed, Adjust::Frequency(HZ)).expect("anchored");
        assert_eq!(ns(&tod, changed), i128::from(5 * SEC + 2_500 + SEC / 2));
        // Half a second on, the trim's slope holds: three quarters of a
        // delta over three quarters of a period is a second a second, so
        // half a second more of it is in.
        assert_eq!(ns(&tod, changed + SEC / 2), i128::from(5 * SEC + 2_500 + SEC / 2 + SEC));
        // A second on: the trim is done, its last three quarters in.
        assert_eq!(
            ns(&tod, changed + SEC),
            i128::from(5 * SEC + 2_500 + SEC / 2 + SEC + 3 * SEC / 4)
        );
        // And a set through a new rate is still a set.
        tod.adjust(changed + SEC, Adjust::Nanoseconds(SEC)).expect("anchored");
        assert_eq!(ns(&tod, changed + SEC), i128::from(SEC));
    }

    #[test]
    fn the_three_records_parse_and_nothing_else_does() {
        let n = record(b'n', &[&0x0102_0304_0506_0708u64.to_ne_bytes()]);
        assert_eq!(parse(&n), Ok((Adjust::Nanoseconds(0x0102_0304_0506_0708), 9)));
        let d = record(b'd', &[&(-1i64).to_ne_bytes(), &2u32.to_ne_bytes()]);
        assert_eq!(parse(&d), Ok((Adjust::Drift { delta: -1, period: 2 }, 13)));
        let f = record(b'f', &[&0x028f_0d18_0000_0000u64.to_ne_bytes()]);
        assert_eq!(parse(&f), Ok((Adjust::Frequency(0x028f_0d18_0000_0000), 9)));
        // What stands after a command is not the file's.
        let mut longer = n.clone();
        longer.extend_from_slice(b"xy");
        assert_eq!(parse(&longer), Ok((Adjust::Nanoseconds(0x0102_0304_0506_0708), 9)));
        // Too short for the letter.
        assert_eq!(parse(&n[..8]), Err(EBADTIMECTL));
        assert_eq!(parse(&d[..12]), Err(EBADTIMECTL));
        // A letter that is none of the three, nothing at all, a rate of
        // zero, a time no signed count of nanoseconds holds.
        assert_eq!(parse(b"x00000000"), Err(EBADTIMECTL));
        assert_eq!(parse(&[]), Err(EBADTIMECTL));
        assert_eq!(parse(&record(b'f', &[&0u64.to_ne_bytes()])), Err(EBADTIMECTL));
        let (signed, before) = (i64::MAX as u64, i64::MIN as u64);
        assert_eq!(
            parse(&record(b'n', &[&signed.to_ne_bytes()])),
            Ok((Adjust::Nanoseconds(signed), 9))
        );
        assert_eq!(parse(&record(b'n', &[&before.to_ne_bytes()])), Err(EBADTIMECTL));
    }

    /// The seqlock.  The clock is anchored at count 1,000,000,000 and
    /// the writer alternates the time between `here`, at the fast rate,
    /// and `there`, at a rate a thousandth as fast — so the anchor of a
    /// state depends on the rate it was written under by a thousand
    /// seconds, and a reading that mixed one state's anchor with the
    /// other's rate would stand about a thousand seconds from every
    /// reading a whole state gives.  Five threads read a millisecond (of
    /// the fast counter) past the anchor while the writer moves the
    /// clock, and every reading must be one of the four a whole state
    /// gives there — two of them the instants between a set and the rate
    /// change that follows it: `here` read a millisecond and a second on,
    /// `there` the same.
    #[test]
    fn a_reading_is_one_whole_state_while_a_writer_moves_it() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;

        const AT: u64 = 1_000_000_000;
        const SLOW: u64 = HZ / 1_000;
        const MILLI: i128 = 1_000_000;
        const HERE: u64 = 5 * SEC;
        const THERE: u64 = HERE + 2_000 * SEC;

        /// Is `nsec` one of the four readings a whole state gives a
        /// millisecond past the anchor?
        fn whole(nsec: u64) -> bool {
            let near = |want: i128| (i128::from(nsec) - want).abs() <= MILLI;
            let (here, there) = (i128::from(HERE), i128::from(THERE));
            near(here + MILLI)
                || near(here + SEC as i128)
                || near(there + MILLI)
                || near(there + SEC as i128)
        }

        let tod = Arc::new(Tod::new());
        assert!(tod.publish(AT, HZ, HERE));
        let stop = Arc::new(AtomicBool::new(false));
        let writer = {
            let (tod, stop) = (tod.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut round = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    if round.is_multiple_of(2) {
                        tod.adjust(AT, Adjust::Nanoseconds(HERE)).expect("anchored");
                        tod.adjust(AT, Adjust::Frequency(HZ)).expect("anchored");
                    } else {
                        tod.adjust(AT, Adjust::Nanoseconds(THERE)).expect("anchored");
                        tod.adjust(AT, Adjust::Frequency(SLOW)).expect("anchored");
                    }
                    round += 1;
                }
                round
            })
        };
        let readers: Vec<_> = (0..5)
            .map(|_| {
                let (tod, stop) = (tod.clone(), stop.clone());
                std::thread::spawn(move || {
                    let (mut reads, mut bad) = (0u64, 0u64);
                    let mut mixed = alloc::vec::Vec::new();
                    while !stop.load(Ordering::Relaxed) {
                        if let Some((nsec, hz)) = tod.get(AT + 1_000_000) {
                            if !whole(nsec) {
                                bad += 1;
                                if mixed.len() < 8 {
                                    mixed.push((nsec, hz));
                                }
                            }
                            reads += 1;
                        }
                    }
                    (reads, bad, mixed)
                })
            })
            .collect();
        std::thread::sleep(Duration::from_millis(300));
        stop.store(true, Ordering::Relaxed);
        let rounds = writer.join().expect("the writer ended");
        let mut total = (0u64, 0u64, alloc::vec::Vec::new());
        for reader in readers {
            let one = reader.join().expect("a reader ended");
            total = (total.0 + one.0, total.1 + one.1, [total.2, one.2].concat());
        }
        let (_, bad, mixed) = &total;
        assert!(
            rounds > 1_000 && total.0 > 100_000,
            "{rounds} writes and {} reads: nothing raced",
            total.0
        );
        assert_eq!(
            *bad, 0,
            "{bad} of {} readings were two states mixed; the first: {mixed:?}",
            total.0
        );
    }

    #[test]
    fn adjust_refuses_anchor_i64_overflow_without_corrupting_clock() {
        let tod = anchored();
        // At `ticks = 20_000_000_000` (20s at 1 GHz), switching `hz` to 1 Hz makes
        // `counter_ns(ticks, 1) = 2e19 > i64::MAX`, so `now - counter_ns < i64::MIN`.
        // `adjust` must refuse with `EBADTIMECTL` rather than wrapping `i128 as i64`!
        let ticks_20s = 20_000_000_000u64;
        let before = tod.get(ticks_20s).unwrap();
        assert_eq!(tod.adjust(ticks_20s, Adjust::Frequency(1)), Err(EBADTIMECTL));
        assert_eq!(tod.adjust(10_000_000_000_000_000_000, Adjust::Nanoseconds(0)), Err(EBADTIMECTL));
        assert_eq!(tod.adjust(ticks_20s, Adjust::Frequency(0)), Err(EBADTIMECTL));
        assert_eq!(tod.get(ticks_20s), Some(before));
    }
}
