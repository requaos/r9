//! Opt-in boot timing marks (`R9_BOOT_TIMING=1`), one stable line each:
//! `rio: timing phase=<name> ms=<n>` where `ms` is `#c/time`'s boot counter
//! (`ticks`/`hz`) converted to milliseconds, shared with the kernel marks.

use std::sync::OnceLock;

pub const ENV: &str = "R9_BOOT_TIMING";
const PREFIX: &str = "rio: timing";

static ENABLED: OnceLock<bool> = OnceLock::new();

fn enabled_value(value: Option<&str>) -> bool {
    value == Some("1")
}

pub fn enabled() -> bool {
    *ENABLED.get_or_init(|| enabled_value(std::env::var(ENV).ok().as_deref()))
}

pub fn ms_from_time_record(text: &str) -> Option<u64> {
    let mut fields = text.split_whitespace();
    let _seconds = fields.next()?;
    let _nanoseconds = fields.next()?;
    let ticks: u64 = fields.next()?.parse().ok()?;
    let hz: u64 = fields.next()?.parse().ok()?;
    if hz == 0 {
        return None;
    }
    Some(((u128::from(ticks) * 1000) / u128::from(hz)) as u64)
}

fn boot_ms() -> Option<u64> {
    let text = std::fs::read_to_string("#c/time").ok()?;
    ms_from_time_record(&text)
}

pub fn format_line(phase: &str, ms: u64) -> String {
    format!("{PREFIX} phase={phase} ms={ms}")
}

pub fn mark(phase: &str) {
    if !enabled() {
        return;
    }
    let Some(ms) = boot_ms() else { return };
    eprintln!("{}", format_line(phase, ms));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_record_converts_ticks_to_boot_milliseconds() {
        assert_eq!(ms_from_time_record("1 500000000 54000000 54000000\n"), Some(1000));
        assert_eq!(ms_from_time_record("0 0 0 54000000"), Some(0));
        assert_eq!(ms_from_time_record("1 0 27000000 54000000"), Some(500));
        assert_eq!(ms_from_time_record("1 0 0 0"), None);
        assert_eq!(ms_from_time_record("garbage"), None);
    }

    #[test]
    fn line_format_is_stable() {
        assert_eq!(
            format_line("rio-first-hardware-frame", 1234),
            "rio: timing phase=rio-first-hardware-frame ms=1234"
        );
    }

    #[test]
    fn timing_is_opt_in() {
        assert!(!enabled_value(None));
        assert!(!enabled_value(Some("")));
        assert!(!enabled_value(Some("0")));
        assert!(enabled_value(Some("1")));
    }
}
