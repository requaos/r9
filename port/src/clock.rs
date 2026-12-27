//! Monotonic millisecond timers shared by ACK delay, RTO, revoke and rekey
//! deadlines.
//!
//! The portable clock is the architecture's monotonic tick counter exposed
//! through [`crate::smp::ticks`].  Host tests steer that counter through the
//! existing SMP test hooks; all deadline arithmetic here is saturating and
//! never reads a wall clock.

/// Default ACK-delay timer (spec §3.4).
pub const ACK_DELAY_MS: u64 = 5;
/// Minimum configurable ACK-delay timer (spec §3.4).
pub const ACK_DELAY_MIN_MS: u64 = 1;
/// Maximum configurable ACK-delay timer (spec §3.4).
pub const ACK_DELAY_MAX_MS: u64 = 10;
/// Initial retransmission timeout (spec §3.4).
pub const INITIAL_RTO_MS: u64 = 100;
/// Minimum retransmission timeout (spec §3.4).
pub const MIN_RTO_MS: u64 = 20;
/// Maximum base retransmission timeout (spec §3.4).
pub const MAX_BASE_RTO_MS: u64 = 800;
/// Retransmission backoff ceiling as a multiple of the base RTO (spec §3.4).
pub const BACKOFF_CEILING_FACTOR: u64 = 8;
/// Per-sequence NACK cooldown (spec §3.4).
pub const NACK_COOLDOWN_MS: u64 = 20;
/// Rekey drain timeout (spec §3.4/§3.7).
pub const REKEY_DRAIN_TIMEOUT_MS: u64 = 5_000;

/// The current monotonic time in milliseconds.
pub fn now_ms() -> u64 {
    crate::smp::ticks()
}

/// Checked conversion from milliseconds to nanoseconds.
pub const fn ms_to_ns_checked(ms: u64) -> Option<u64> {
    ms.checked_mul(1_000_000)
}

/// Checked conversion from nanoseconds to whole milliseconds (floor).
pub const fn ns_to_ms_floor(ns: u64) -> u64 {
    ns / 1_000_000
}

/// Current monotonic time in nanoseconds, or `None` on overflow.
pub fn now_ns_checked() -> Option<u64> {
    ms_to_ns_checked(now_ms())
}

/// Clamp a configured ACK delay to the spec range `1..=10` ms.
pub const fn clamp_ack_delay_ms(ms: u64) -> u64 {
    if ms < ACK_DELAY_MIN_MS {
        ACK_DELAY_MIN_MS
    } else if ms > ACK_DELAY_MAX_MS {
        ACK_DELAY_MAX_MS
    } else {
        ms
    }
}

/// Truncated exponential RTO backoff for `attempt` (0 = base), capped at
/// [`BACKOFF_CEILING_FACTOR`] times `base_rto_ms`.  All arithmetic saturates.
pub const fn rto_backoff_ms(base_rto_ms: u64, attempt: u32) -> u64 {
    let ceiling = base_rto_ms.saturating_mul(BACKOFF_CEILING_FACTOR);
    if attempt >= 64 {
        return ceiling;
    }
    let delay = base_rto_ms.saturating_mul(1u64 << attempt);
    if delay > ceiling {
        ceiling
    } else {
        delay
    }
}

/// `now + delay_ms`, saturating at `u64::MAX`.
pub const fn deadline_after(now_ms: u64, delay_ms: u64) -> u64 {
    now_ms.saturating_add(delay_ms)
}

/// True when `now` has reached `deadline`.
pub const fn expired(now_ms: u64, deadline_ms: u64) -> bool {
    now_ms >= deadline_ms
}

/// A monotonic timer anchor, updated by subtracting elapsed time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MonotonicTimer {
    start_ms: u64,
}

impl MonotonicTimer {
    /// Start a timer at `now`.
    pub const fn start(now_ms: u64) -> MonotonicTimer {
        MonotonicTimer { start_ms: now_ms }
    }

    /// Restart at `now`.
    pub fn reset(&mut self, now_ms: u64) {
        self.start_ms = now_ms;
    }

    /// Milliseconds elapsed since start, saturating.
    pub const fn elapsed(&self, now_ms: u64) -> u64 {
        now_ms.saturating_sub(self.start_ms)
    }

    /// True when `delay_ms` has elapsed.
    pub const fn elapsed_at_least(&self, now_ms: u64, delay_ms: u64) -> bool {
        self.elapsed(now_ms) >= delay_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_timers_saturate_and_check_deadlines() {
        assert_eq!(deadline_after(100, 25), 125);
        assert_eq!(deadline_after(u64::MAX - 5, 10), u64::MAX);
        assert_eq!(deadline_after(u64::MAX, u64::MAX), u64::MAX);
        assert!(!expired(124, 125));
        assert!(expired(125, 125));
        assert!(expired(126, 125));
        assert!(expired(u64::MAX, u64::MAX));

        let mut timer = MonotonicTimer::start(100);
        assert_eq!(timer.elapsed(175), 75);
        assert!(timer.elapsed_at_least(175, 75));
        assert!(!timer.elapsed_at_least(174, 75));
        assert_eq!(timer.elapsed(50), 0, "a backwards reading saturates to zero");
        assert_eq!(timer.elapsed(u64::MAX), u64::MAX - 100);
        timer.reset(500);
        assert_eq!(timer.elapsed(500), 0);
        assert_eq!(timer.elapsed(510), 10);
        assert_eq!(MonotonicTimer::default().elapsed(0), 0);
        assert_eq!(ms_to_ns_checked(1), Some(1_000_000));
        assert_eq!(ms_to_ns_checked(u64::MAX), None);
        assert_eq!(ns_to_ms_floor(1_999_999), 1);
        assert_eq!(ns_to_ms_floor(u64::MAX), u64::MAX / 1_000_000);
    }
}
