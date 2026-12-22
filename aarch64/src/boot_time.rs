//! Opt-in kernel boot timing.  Armed by the DTB `/chosen/bootargs` token
//! `boot_timing=1`; emits one stable line per mark:
//!
//! ```text
//! boot-timing phase=<name> ms=<n>
//! ```
//!
//! `ms` is the arm generic counter (`CNTPCT` / `CNTFRQ`) converted to
//! milliseconds since reset/boot, so userland marks reading `#c/time`'s
//! `ticks`/`hz` share the same time origin.  Disabled, a mark is one relaxed
//! atomic load and no formatting or I/O.

use alloc::format;
use core::sync::atomic::{AtomicBool, Ordering};

use port::fdt::DeviceTree;

static ENABLED: AtomicBool = AtomicBool::new(false);

pub(crate) fn parse_enabled(cmdline: &[u8]) -> bool {
    let end = cmdline.iter().position(|&b| b == 0).unwrap_or(cmdline.len());
    cmdline[..end]
        .split(|&b| b == b' ' || b == b'\t')
        .any(|token| token == b"boot_timing=1")
}

pub(crate) fn arm_from_dt(dt: &DeviceTree<'_>) {
    let enabled = (|| {
        let chosen = dt.find_by_path("/chosen")?;
        let prop = dt.property(&chosen, "bootargs")?;
        let raw = dt.property_value_bytes(&prop)?;
        Some(parse_enabled(raw))
    })()
    .unwrap_or(false);
    ENABLED.store(enabled, Ordering::Relaxed);
}

pub(crate) fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

#[cfg_attr(
    not(any(test, platform = "virt", platform = "raspi4b", platform = "orangepi5pro")),
    allow(dead_code)
)]
pub(crate) fn ms_from_ticks(ticks: u64, hz: u64) -> u64 {
    if hz == 0 {
        return 0;
    }
    (u128::from(ticks) * 1000 / u128::from(hz)) as u64
}

#[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
fn current_ms() -> u64 {
    ms_from_ticks(
        crate::platform::timer::raw_counter(),
        crate::platform::timer::raw_counter_freq(),
    )
}

#[cfg(not(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro")))]
fn current_ms() -> u64 {
    0
}

pub(crate) fn format_line(phase: &str, ms: u64) -> alloc::string::String {
    format!("boot-timing phase={phase} ms={ms}")
}

pub(crate) fn mark(phase: &str) {
    if !enabled() {
        return;
    }
    port::println!("{}", format_line(phase, current_ms()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_token_is_exact_and_whitespace_delimited() {
        assert!(parse_enabled(b"boot_timing=1"));
        assert!(parse_enabled(b"init=/init boot_timing=1 quiet"));
        assert!(parse_enabled(b"boot_timing=1\0junk"));
        assert!(parse_enabled(b"x=1\tboot_timing=1"));
        assert!(!parse_enabled(b""));
        assert!(!parse_enabled(b"boot_timing=0"));
        assert!(!parse_enabled(b"boot_timing=1x"));
        assert!(!parse_enabled(b"xboot_timing=1"));
        assert!(parse_enabled(b"boot_timing=1 junk"));
    }

    #[test]
    fn raw_counter_converts_to_milliseconds() {
        assert_eq!(ms_from_ticks(0, 54_000_000), 0);
        assert_eq!(ms_from_ticks(54_000_000, 54_000_000), 1000);
        assert_eq!(ms_from_ticks(27_000_000, 54_000_000), 500);
        assert_eq!(ms_from_ticks(62_500_000, 62_500_000), 1000);
        assert_eq!(ms_from_ticks(123, 0), 0);
    }

    #[test]
    fn line_format_is_stable() {
        assert_eq!(format_line("kernel-gpu", 42), "boot-timing phase=kernel-gpu ms=42");
    }
}
