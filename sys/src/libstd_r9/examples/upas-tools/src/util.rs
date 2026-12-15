//! Shared helpers: RFC 5322 dates, safe quoting and test scratch space.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since the Unix epoch.
pub fn now_unix() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs() as i64,
        Err(_) => 0,
    }
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month = month as i64;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Civil date from days since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Split a Unix time into (year, month, day, hour, minute, second, weekday).
pub fn civil_time(unix: i64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let days = unix.div_euclid(86_400);
    let seconds = unix.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let weekday = (days + 4).rem_euclid(7) as u32; // 1970-01-01 was a Thursday.
    (
        year,
        month,
        day,
        (seconds / 3600) as u32,
        (seconds % 3600 / 60) as u32,
        (seconds % 60) as u32,
        weekday,
    )
}

const MONTHS: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
/// The three-letter English month names.
pub const MONTH_NAMES: [&str; 12] = MONTHS;
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// `Mon, 2 Jan 2006 15:04:05 +0000`.
pub fn format_rfc5322_date(unix: i64) -> String {
    let (year, month, day, hour, minute, second, weekday) = civil_time(unix);
    format!(
        "{}, {} {} {} {:02}:{:02}:{:02} +0000",
        WEEKDAYS[weekday as usize],
        day,
        MONTHS[(month - 1) as usize],
        year,
        hour,
        minute,
        second
    )
}

/// `Mon Jan  2 15:04:05 2006`, the shape of a `From ` separator.
pub fn format_ctime(unix: i64) -> String {
    let (year, month, day, hour, minute, second, weekday) = civil_time(unix);
    format!(
        "{} {} {:>2} {:02}:{:02}:{:02} {}",
        WEEKDAYS[weekday as usize],
        MONTHS[(month - 1) as usize],
        day,
        hour,
        minute,
        second,
        year
    )
}

/// A `From ` separator line for a sender and a time.
pub fn from_line(sender: &str, unix: i64) -> String {
    let clean: String = sender.chars().filter(|&c| c != '\r' && c != '\n').collect();
    format!("From {} {}", clean, format_ctime(unix))
}

/// Quote a value for a shell-like word: bare when safe, single quotes
/// otherwise, with embedded quotes doubled as `rc` writes them.
pub fn shell_quote(value: &str) -> String {
    let safe = !value.is_empty()
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_@%+.,/:-".contains(&byte));
    if safe {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Plan 9-style `key=value` for the environment of a spawned job.
pub fn unquote(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 && value.starts_with('\'') && value.ends_with('\'') {
        value[1..value.len() - 1].replace("''", "'")
    } else {
        value.to_owned()
    }
}

/// Read a whole file lossily as text.
pub fn read_text(path: &Path) -> std::io::Result<String> {
    fs::read(path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// A scratch directory that removes itself, for host tests.
pub struct TempDir {
    path: PathBuf,
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

impl TempDir {
    /// Make a fresh directory under the system temporary directory.
    pub fn new(tag: &str) -> std::io::Result<Self> {
        let base = std::env::temp_dir();
        for _ in 0..64 {
            let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("r9-{tag}-{}-{n}-{}", std::process::id(), now_unix()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "no scratch directory"))
    }

    /// The directory's path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Join a name under the directory.
    pub fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates_round_trip() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 2, 29), 11016);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(11016), (2000, 2, 29));
        let date = format_rfc5322_date(1_136_214_245);
        assert_eq!(date, "Mon, 2 Jan 2006 15:04:05 +0000");
        assert_eq!(format_ctime(1_136_214_245), "Mon Jan  2 15:04:05 2006");
        assert_eq!(from_line("a@b", 0), "From a@b Thu Jan  1 00:00:00 1970");
    }

    #[test]
    fn shell_quoting_is_rc_safe() {
        assert_eq!(shell_quote("plain"), "plain");
        assert_eq!(shell_quote("two words"), "'two words'");
        assert_eq!(shell_quote("it's"), "'it''s'");
        assert_eq!(unquote("'it''s'"), "it's");
    }
}
