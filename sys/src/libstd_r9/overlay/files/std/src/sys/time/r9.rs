//! r9's two clocks (plan 09-10, STD-06): `Instant` is the processor's
//! time-stamp counter at the rate the kernel publishes in the Tos —
//! `rdtsc`, a multiply and a divide, and no syscall — and `SystemTime` is
//! `#c/bintime`'s nanoseconds since the epoch, read as the donor's
//! `nsec()` reads it: the file opened, read once from its start, closed.
//!
//! Nothing here is `unsafe`: the counter and the Tos's word are `raw`'s
//! (the floor), and the arithmetic is `Duration`'s and this file's.
//! `Timespec` is the unix backend's shape — seconds signed, nanoseconds
//! below a second — so a `SystemTime` holds the day before the epoch as
//! Unix's does, and `MIN` and `MAX` are that shape's ends.
//!
//! Two things panic, each because the kernel's clock is not there to be
//! read: `Instant::now` when the kernel publishes no TSC rate
//! (`tos->cyclefreq` is 0), and `SystemTime::now` when `#c/bintime`
//! cannot be read.  The rate itself is never checked against `sleep`
//! here: the time leg (`timetest`) holds it to the kernel's tick.

#![forbid(unsafe_code)]

use crate::fmt;
use crate::sync::OnceLock;
use crate::sys::pal::raw;
use crate::time::Duration;

const NSEC_PER_SEC: u64 = 1_000_000_000;

/// The kernel's binary time (cons(3)): a read answers nanoseconds since
/// the epoch, then the fast clock's ticks and rate.
const BINTIME: &[u8] = b"#c/bintime\0";

// ---------------------------------------------------------------------------
// SystemTime
// ---------------------------------------------------------------------------

/// A measurement of the system clock, opaque and useful only with
/// [`Duration`].
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SystemTime {
    t: Timespec,
}

/// `1970-01-01 00:00:00 UTC`.
pub const UNIX_EPOCH: SystemTime = SystemTime { t: Timespec::zero() };

impl SystemTime {
    pub const MAX: SystemTime = SystemTime { t: Timespec::MAX };

    pub const MIN: SystemTime = SystemTime { t: Timespec::MIN };

    pub fn now() -> SystemTime {
        SystemTime { t: Timespec::from_nanos(bintime_nanos()) }
    }

    pub fn sub_time(&self, other: &SystemTime) -> Result<Duration, Duration> {
        self.t.sub_timespec(&other.t)
    }

    pub fn checked_add_duration(&self, other: &Duration) -> Option<SystemTime> {
        Some(SystemTime { t: self.t.checked_add_duration(other)? })
    }

    pub fn checked_sub_duration(&self, other: &Duration) -> Option<SystemTime> {
        Some(SystemTime { t: self.t.checked_sub_duration(other)? })
    }
}

impl fmt::Debug for SystemTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemTime")
            .field("tv_sec", &self.t.tv_sec)
            .field("tv_nsec", &self.t.tv_nsec)
            .finish()
    }
}

/// `#c/bintime`'s first number: nanoseconds since the epoch, read as the
/// donor's `nsec()` reads the file — opened, read once from its start,
/// closed.  Three syscalls a reading, as `nsec()` spends; nothing is kept
/// open, so no descriptor of the program's is taken.
fn bintime_nanos() -> u64 {
    let fd = raw::open(BINTIME, raw::OREAD);
    let mut nanos = [0u8; 8];
    if fd >= 0 {
        let n = raw::pread(fd as usize, &mut nanos, 0);
        let _ = raw::close(fd as usize);
        if n == 8 {
            return u64::from_ne_bytes(nanos);
        }
    }
    // The kernel's words.  The one way here is a process out of
    // descriptors (a process has 32): it cannot open the file.
    let mut why = [0u8; raw::ERRMAX];
    raw::errstr(&mut why);
    let end = why.iter().position(|&b| b == 0).unwrap_or(why.len());
    panic!("SystemTime::now: #c/bintime: {}", String::from_utf8_lossy(&why[..end]))
}

// ---------------------------------------------------------------------------
// Instant
// ---------------------------------------------------------------------------

/// The TSC's rate as the kernel publishes it in the Tos (`cyclefreq`),
/// read once: the kernel writes it at exec and never again.
static CYCLEFREQ: OnceLock<u64> = OnceLock::new();

/// A measurement of a monotonically nondecreasing clock. Opaque and
/// useful only with [`Duration`].
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Instant(Duration);

impl Instant {
    /// The TSC's nanoseconds — the counter scaled by the kernel's rate,
    /// with the arithmetic the kernel scales its own clock by
    /// (`x86_64/src/platform/q35/rtc.rs`: `tsc_ns`).
    pub fn now() -> Instant {
        let hz = *CYCLEFREQ.get_or_init(raw::cyclefreq);
        assert!(hz > 0, "Instant::now: the kernel published no TSC rate (tos->cyclefreq is 0)");
        // u128: the product overflows u64 within seconds at a modern rate.
        let nanos = u128::from(raw::rdtsc()) * u128::from(NSEC_PER_SEC) / u128::from(hz);
        Instant(Duration::from_nanos(nanos as u64))
    }

    pub fn checked_sub_instant(&self, other: &Instant) -> Option<Duration> {
        self.0.checked_sub(other.0)
    }

    pub fn checked_add_duration(&self, other: &Duration) -> Option<Instant> {
        Some(Instant(self.0.checked_add(*other)?))
    }

    pub fn checked_sub_duration(&self, other: &Duration) -> Option<Instant> {
        Some(Instant(self.0.checked_sub(*other)?))
    }
}

impl fmt::Debug for Instant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Instant").field("ns", &self.0.as_nanos()).finish()
    }
}

// ---------------------------------------------------------------------------
// The time's shape and its arithmetic — the unix backend's
// (`sys/pal/unix/time.rs`), its `Nanoseconds` niche taken as the `u32` it
// wraps.
// ---------------------------------------------------------------------------

/// A point in time: seconds since the epoch, signed, and nanoseconds past
/// the second.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Timespec {
    /// Seconds since the epoch: negative before it.
    tv_sec: i64,
    /// Nanoseconds past the second: always below a second.
    tv_nsec: u32,
}

impl Timespec {
    /// The latest time the shape holds.
    const MAX: Timespec = Timespec { tv_sec: i64::MAX, tv_nsec: 999_999_999 };

    /// The earliest.
    const MIN: Timespec = Timespec { tv_sec: i64::MIN, tv_nsec: 0 };

    /// The epoch.
    const fn zero() -> Timespec {
        Timespec { tv_sec: 0, tv_nsec: 0 }
    }

    /// The time `nanos` nanoseconds after the epoch names.
    fn from_nanos(nanos: u64) -> Timespec {
        Timespec { tv_sec: (nanos / NSEC_PER_SEC) as i64, tv_nsec: (nanos % NSEC_PER_SEC) as u32 }
    }

    /// The duration from `other` to `self`: `Err` with the duration the
    /// other way round when `self` is the earlier.
    fn sub_timespec(&self, other: &Timespec) -> Result<Duration, Duration> {
        fn sub_ge_to_unsigned(a: i64, b: i64) -> u64 {
            debug_assert!(a >= b);
            a.wrapping_sub(b).cast_unsigned()
        }

        if self >= other {
            let (secs, nsec) = if self.tv_nsec >= other.tv_nsec {
                (sub_ge_to_unsigned(self.tv_sec, other.tv_sec), self.tv_nsec - other.tv_nsec)
            } else {
                debug_assert!(self.tv_nsec < other.tv_nsec);
                debug_assert!(self.tv_sec > other.tv_sec);
                debug_assert!(self.tv_sec > i64::MIN);
                (
                    sub_ge_to_unsigned(self.tv_sec - 1, other.tv_sec),
                    self.tv_nsec + NSEC_PER_SEC as u32 - other.tv_nsec,
                )
            };

            Ok(Duration::new(secs, nsec))
        } else {
            match other.sub_timespec(self) {
                Ok(d) => Err(d),
                Err(d) => Ok(d),
            }
        }
    }

    fn checked_add_duration(&self, other: &Duration) -> Option<Timespec> {
        let mut secs = self.tv_sec.checked_add_unsigned(other.as_secs())?;

        let mut nsec = other.subsec_nanos() + self.tv_nsec;
        if nsec >= NSEC_PER_SEC as u32 {
            nsec -= NSEC_PER_SEC as u32;
            secs = secs.checked_add(1)?;
        }
        Some(Timespec { tv_sec: secs, tv_nsec: nsec })
    }

    fn checked_sub_duration(&self, other: &Duration) -> Option<Timespec> {
        let mut secs = self.tv_sec.checked_sub_unsigned(other.as_secs())?;

        let mut nsec = self.tv_nsec as i32 - other.subsec_nanos() as i32;
        if nsec < 0 {
            nsec += NSEC_PER_SEC as i32;
            secs = secs.checked_sub(1)?;
        }
        Some(Timespec { tv_sec: secs, tv_nsec: nsec as u32 })
    }
}
