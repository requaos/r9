//! `date` — print the date and time (`date(1)`).
//!
//! `date [-un] [seconds]` prints `ctime(2)`'s form —
//! `Tue Aug 16 17:03:52 CDT 1977` — from the `timezone` environment
//! variable (or `/env/timezone`, or `/adm/timezone/local`).  `-u` is GMT,
//! `-n` the seconds since the epoch.

use std::io::Write;

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Zone {
    pub standard: String,
    pub standard_offset: i32,
    pub daylight: Option<String>,
    pub daylight_offset: i32,
    pub transitions: Vec<(i64, i64)>,
}

impl Zone {
    pub fn utc() -> Zone {
        Zone {
            standard: "GMT".into(),
            standard_offset: 0,
            daylight: None,
            daylight_offset: 0,
            transitions: Vec::new(),
        }
    }

    /// Parse the format `ctime(2)` describes: a name and offset, an
    /// optional daylight name and offset, then pairs of transition times.
    pub fn parse(text: &str) -> Option<Zone> {
        let mut tokens = text.split_whitespace();
        let standard = tokens.next()?.to_string();
        let standard_offset = parse_offset(tokens.next()?)?;
        let mut zone = Zone { standard, standard_offset, ..Zone::default() };
        let mut rest: Vec<&str> = tokens.collect();
        if rest.len() >= 2 && rest[0].parse::<i32>().is_err() {
            let name = rest.remove(0).to_string();
            if let Some(offset) = parse_offset(rest[0]) {
                zone.daylight = Some(name);
                zone.daylight_offset = offset;
                rest.remove(0);
            } else {
                return None;
            }
        }
        let numbers: Vec<i64> = rest.iter().filter_map(|token| token.parse().ok()).collect();
        for pair in numbers.chunks_exact(2) {
            zone.transitions.push((pair[0], pair[1]));
        }
        Some(zone)
    }

    /// The name and offset in force at `seconds`.
    pub fn at(&self, seconds: i64) -> (&str, i32) {
        if let Some(name) = &self.daylight {
            for &(start, end) in &self.transitions {
                if seconds >= start && seconds < end {
                    return (name, self.daylight_offset);
                }
            }
        }
        (&self.standard, self.standard_offset)
    }
}

fn parse_offset(text: &str) -> Option<i32> {
    text.parse().ok()
}

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut utc = false;
    let mut epoch = false;
    let mut seconds: Option<i64> = None;
    for argument in args {
        if argument == "-u" {
            utc = true;
        } else if argument == "-n" {
            epoch = true;
        } else if (argument.starts_with('-') && argument.len() > 1) || seconds.is_some() {
            let _ = writeln!(err, "usage: date [-un] [seconds]");
            return 2;
        } else {
            match argument.parse::<i64>() {
                Ok(value) => seconds = Some(value),
                Err(_) => {
                    let _ = writeln!(err, "date: bad time {argument}");
                    return 2;
                }
            }
        }
    }
    let now = seconds.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0)
    });
    if epoch {
        let _ = writeln!(out, "{now}");
        return 0;
    }
    let zone = if utc { Zone::utc() } else { system_zone() };
    let _ = out.write_all(format_time(now, &zone).as_bytes());
    0
}

/// The timezone file the environment names, then Plan 9's two defaults.
pub fn system_zone() -> Zone {
    if let Ok(text) = std::env::var("timezone")
        && let Some(zone) = Zone::parse(&text)
    {
        return zone;
    }
    for path in ["/env/timezone", "/adm/timezone/local"] {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Some(zone) = Zone::parse(&text)
        {
            return zone;
        }
    }
    Zone::utc()
}

/// `ctime`'s thirty-byte form: weekday, month, day, time, zone, year.
pub fn format_time(seconds: i64, zone: &Zone) -> String {
    let (name, offset) = zone.at(seconds);
    let local = seconds + offset as i64;
    let days = local.div_euclid(86_400);
    let day_seconds = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let weekday = (days + 4).rem_euclid(7) as usize;
    let hour = day_seconds / 3600;
    let minute = (day_seconds / 60) % 60;
    let second = day_seconds % 60;
    format!(
        "{} {} {:2} {:02}:{:02}:{:02} {} {}\n",
        WEEKDAYS[weekday],
        MONTHS[(month - 1) as usize],
        day,
        hour,
        minute,
        second,
        name,
        year
    )
}

/// Howard Hinnant's civil-from-days: a day count since 1970-01-01 to a
/// proleptic Gregorian year, month and day.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 { month_prime + 3 } else { month_prime - 9 };
    (year + i64::from(month <= 2), month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn the_epoch_is_a_thursday_in_gmt() {
        assert_eq!(format_time(0, &Zone::utc()), "Thu Jan  1 00:00:00 GMT 1970\n");
        assert_eq!(
            format_time(0, &Zone::parse("EST -18000 EDT -14400").unwrap()),
            "Wed Dec 31 19:00:00 EST 1969\n"
        );
    }

    #[test]
    fn the_donor_example_is_byte_for_byte() {
        let zone = Zone::parse("EST -18000 EDT -14400").unwrap();
        // 1977-08-16 17:03:52 CDT is 1977-08-16 22:03:52 GMT.
        let seconds = 240_617_032;
        let text = format_time(seconds, &Zone::parse("CDT -18000 CST -21600").unwrap());
        assert_eq!(text, "Tue Aug 16 17:03:52 CDT 1977\n");
        let _ = zone;
    }

    #[test]
    fn daylight_transitions_choose_the_alternate() {
        let zone = Zone::parse("EST -18000 EDT -14400\n0 1000").unwrap();
        assert_eq!(zone.at(500).0, "EDT");
        assert_eq!(zone.at(1500).0, "EST");
        assert_eq!(zone.at(500).1, -14400);
    }

    #[test]
    fn n_prints_the_epoch_number() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run(&args(&["-n", "0"]), &mut out, &mut err), 0);
        assert_eq!(out, b"0\n");
        let mut out = Vec::new();
        assert_eq!(run(&args(&["-u", "0"]), &mut out, &mut err), 0);
        assert_eq!(out, b"Thu Jan  1 00:00:00 GMT 1970\n");
    }

    #[test]
    fn bad_arguments() {
        assert_eq!(run(&args(&["x"]), &mut Vec::new(), &mut Vec::new()), 2);
        assert_eq!(run(&args(&["1", "2"]), &mut Vec::new(), &mut Vec::new()), 2);
        assert_eq!(run(&args(&["-z"]), &mut Vec::new(), &mut Vec::new()), 2);
    }
}
