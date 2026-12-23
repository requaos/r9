//! Monotonic millisecond timers shared by ACK delay, RTO, revoke and rekey
//! deadlines.
//!
//! The portable clock is the architecture's monotonic tick counter exposed
//! through [`crate::smp::ticks`].  Host tests steer that counter through the
//! existing SMP test hooks; all deadline arithmetic here is saturating and
//! never reads a wall clock.

/// The current monotonic time in milliseconds.
pub fn now_ms() -> u64 {
    crate::smp::ticks()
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
