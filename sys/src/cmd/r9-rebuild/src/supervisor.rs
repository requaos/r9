#![forbid(unsafe_code)]

//! Pure supervisor reconciliation and watchdog state machines.
//!
//! This module never spawns a process, opens `/srv`, or reads `/proc`.

/// Host-model watchdog ceiling, matching the documented one-hour clamp.
pub const MAX_WATCHDOG_SECS: u64 = 3600;
