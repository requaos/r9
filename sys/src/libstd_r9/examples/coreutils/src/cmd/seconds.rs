//! `seconds` — an absolute date as seconds since the epoch (`seconds(1)`).

use std::io::Write;

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    if args.is_empty() {
        let _ = writeln!(err, "usage: seconds absolute_date ...");
        return 2;
    }
    let mut failed = false;
    for argument in args {
        match parse(argument) {
            Ok(seconds) => {
                let _ = writeln!(out, "{seconds}");
            }
            Err(message) => {
                let _ = writeln!(err, "seconds: {argument}: {message}");
                failed = true;
            }
        }
    }
    if failed { 1 } else { 0 }
}

pub fn parse(text: &str) -> Result<i64, String> {
    let text = text.trim().trim_end_matches(',');
    if text.is_empty() {
        return Err("empty date".into());
    }
    if let Some(iso) = parse_iso(text) {
        return Ok(iso);
    }
    let tokens: Vec<String> = text
        .split_whitespace()
        .map(|token| token.trim_end_matches(',').to_ascii_lowercase())
        .collect();
    let mut month = None;
    let mut day = None;
    let mut year = None;
    let mut hour = 0i64;
    let mut minute = 0i64;
    let mut second = 0i64;
    let mut pm = false;
    let mut am = false;
    for token in &tokens {
        if let Some(index) = MONTHS
            .iter()
            .position(|name| name.starts_with(token.as_str()))
            .or_else(|| short_month(token))
        {
            month = Some(index as u32 + 1);
            continue;
        }
        if token.contains(':') {
            let pieces: Vec<&str> = token.split(':').collect();
            if pieces.len() < 2 || pieces.len() > 3 {
                return Err("bad time".into());
            }
            hour = pieces[0].parse().map_err(|_| "bad hour".to_string())?;
            minute = pieces[1].parse().map_err(|_| "bad minute".to_string())?;
            second = pieces.get(2).and_then(|value| value.parse().ok()).unwrap_or(0);
            continue;
        }
        if token == "am" {
            am = true;
            continue;
        }
        if token == "pm" {
            pm = true;
            continue;
        }
        if token.chars().all(|character| character.is_ascii_digit()) {
            let value: i64 = token.parse().map_err(|_| "bad number".to_string())?;
            if token.len() == 4 {
                year = Some(value);
            } else if (1..=31).contains(&value) && day.is_none() {
                day = Some(value as u32);
            } else {
                year = Some(value);
            }
            continue;
        }
        if token.contains('/') {
            let pieces: Vec<&str> = token.split('/').collect();
            if pieces.len() != 2 && pieces.len() != 3 {
                return Err("bad date".into());
            }
            month = Some(pieces[0].parse().map_err(|_| "bad month".to_string())?);
            day = Some(pieces[1].parse().map_err(|_| "bad day".to_string())?);
            if let Some(value) = pieces.get(2) {
                year = Some(value.parse().map_err(|_| "bad year".to_string())?);
            }
            continue;
        }
        if token == "gmt" || token == "utc" || token.starts_with('+') || token.starts_with('-') {
            continue;
        }
        return Err(format!("unknown word {token}"));
    }
    if pm && hour < 12 {
        hour += 12;
    }
    if am && hour == 12 {
        hour = 0;
    }
    let day = day.ok_or("no day")?;
    let year = year.unwrap_or_else(current_year);
    let month = month.ok_or("no month")?;
    if !(1..=12).contains(&month) {
        return Err("bad month".into());
    }
    let days = days_from_civil(year, month, day);
    Ok(days * 86_400 + hour * 3600 + minute * 60 + second)
}

fn short_month(token: &str) -> Option<usize> {
    ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"]
        .iter()
        .position(|name| *name == token)
}

fn parse_iso(text: &str) -> Option<i64> {
    let (date, time) = match text.split_once(['T', ' ']) {
        Some((date, time)) => (date, Some(time)),
        None => (text, None),
    };
    if date.len() < 8 || date.matches('-').count() != 2 {
        return None;
    }
    let pieces: Vec<&str> = date.split('-').collect();
    if pieces.len() != 3 {
        return None;
    }
    let year: i64 = pieces[0].parse().ok()?;
    let month: u32 = pieces[1].parse().ok()?;
    let day: u32 = pieces[2].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (hour, minute, second) = match time {
        Some(time) => {
            let time = time.trim_end_matches('Z');
            let pieces: Vec<&str> = time.split(':').collect();
            let hour = pieces.first()?.parse().ok()?;
            let minute = pieces.get(1).and_then(|value| value.parse().ok()).unwrap_or(0);
            let second = pieces.get(2).and_then(|value| value.parse().ok()).unwrap_or(0);
            (hour, minute, second)
        }
        None => (0, 0, 0),
    };
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second)
}

fn current_year() -> i64 {
    let days = crate::text::now().div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    year_of_era + era * 400
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = i64::from(month) + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * month_prime + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_epoch_in_its_spellings() {
        assert_eq!(parse("1970-01-01").unwrap(), 0);
        assert_eq!(parse("Jan 1 1970").unwrap(), 0);
        assert_eq!(parse("January 1, 1970").unwrap(), 0);
        assert_eq!(parse("1/1/1970").unwrap(), 0);
        assert_eq!(parse("1970-01-02").unwrap(), 86_400);
    }

    #[test]
    fn times_and_meridiem() {
        assert_eq!(parse("1970-01-01 01:02:03").unwrap(), 3723);
        assert_eq!(parse("Jan 1 1970 12:00 am").unwrap(), 0);
        assert_eq!(parse("Jan 1 1970 12:00 pm").unwrap(), 43_200);
        assert_eq!(parse("1970-01-01T00:00:10Z").unwrap(), 10);
    }

    #[test]
    fn bad_dates_are_refused() {
        assert!(parse("not a date").is_err());
        assert!(parse("1970-13-01").is_err());
        assert_eq!(run(&[], &mut Vec::new(), &mut Vec::new()), 2);
    }
}
