//! `calendar` — lines dated today or tomorrow (`calendar(1)`).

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
const WEEKDAYS: [&str; 7] =
    ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut ahead = 0i64;
    let mut match_year = false;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-y" => match_year = true,
            "-d" => {}
            "-p" => {
                index += 1;
                match args.get(index).and_then(|value| value.parse::<i64>().ok()) {
                    Some(value) => ahead = value,
                    None => {
                        let _ = writeln!(err, "usage: calendar [-dy] [-p days] [files ...]");
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: calendar [-dy] [-p days] [files ...]");
                return 2;
            }
            other => names.push(other.to_string()),
        }
        index += 1;
    }
    if names.is_empty() {
        names.push("/lib/calendar".into());
    }
    let today = today();
    let targets: Vec<(u32, u32, usize)> = (0..=ahead.max(0))
        .map(|offset| {
            let days = today + offset;
            let (_, month, day) = civil_from_days(days);
            (month, day, weekday(days) as usize)
        })
        .collect();
    let mut failed = false;
    for name in &names {
        match std::fs::read(name) {
            Ok(bytes) => {
                for line in crate::text::lines_text(&bytes) {
                    if targets.iter().any(|&(month, day, weekday)| {
                        matches_line(&line, month, day, weekday, match_year)
                    }) {
                        let _ = writeln!(out, "{line}");
                    }
                }
            }
            Err(error) => {
                let _ = writeln!(err, "calendar: {name}: {error}");
                failed = true;
            }
        }
    }
    if failed { 1 } else { 0 }
}

fn today() -> i64 {
    crate::text::now().div_euclid(86_400)
}

fn weekday(days: i64) -> u32 {
    (days + 4).rem_euclid(7) as u32
}

pub fn matches_line(line: &str, month: u32, day: u32, weekday: usize, _match_year: bool) -> bool {
    let lowered = line.to_ascii_lowercase();
    if let Some(position) = lowered.find('/') {
        let before = &lowered[..position];
        let rest = &lowered[position + 1..];
        let left: String = before
            .chars()
            .rev()
            .take_while(|character| character.is_ascii_digit())
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let right: String =
            rest.chars().take_while(|character| character.is_ascii_digit()).collect();
        if let (Ok(left), Ok(right)) = (left.parse::<u32>(), right.parse::<u32>())
            && left == month
            && right == day
        {
            return true;
        }
    }
    for (index, name) in MONTHS.iter().enumerate() {
        let short = &name[..3];
        for form in [*name, short] {
            if let Some(at) = lowered.find(form) {
                let tail = &lowered[at + form.len()..];
                let number: String = tail
                    .chars()
                    .skip_while(|c| !c.is_ascii_digit())
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if number.parse::<u32>().ok() == Some(day) && index as u32 + 1 == month {
                    return true;
                }
            }
        }
    }
    WEEKDAYS.get(weekday).is_some_and(|name| {
        lowered
            .split_whitespace()
            .any(|word| word.trim_matches(|c: char| !c.is_ascii_alphabetic()) == *name)
    })
}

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

    #[test]
    fn a_date_and_a_weekday_match() {
        assert!(matches_line("Jan 1: party", 1, 1, 4, false));
        assert!(matches_line("1/1 party", 1, 1, 4, false));
        assert!(!matches_line("Jan 2: party", 1, 1, 4, false));
        assert!(matches_line("thursday lunch", 1, 2, 4, false));
    }

    #[test]
    fn a_file_is_filtered() {
        let dir = crate::text::scratch("calendar");
        let file = dir.join("cal");
        std::fs::write(&file, b"Jan 1 one\nDec 25 two\n").unwrap();
        let mut out = Vec::new();
        let args = ["-p".to_string(), "400".to_string(), file.to_string_lossy().into_owned()];
        assert_eq!(run(&args, &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("one"));
        crate::text::remove_scratch(&dir);
    }
}
