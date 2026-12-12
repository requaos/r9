//! `cal` — a month or a year of calendar (`cal(1)`).

use std::io::Write;

const DAYS: &str = " S  M Tu  W Th  F  S";
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const SHORT: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    if args.len() > 2 {
        let _ = writeln!(err, "usage: cal [month] [year]");
        return 2;
    }
    let today = civil_today();
    let (month, year) = match args.len() {
        0 => (today.1 as usize, today.0),
        1 => {
            let value = number(&args[0]);
            if value < 0 || (1..=12).contains(&value) {
                let month = if value < 0 { (-value) as usize } else { value as usize };
                (month, today.0)
            } else {
                let year = value;
                if !(1..=9999).contains(&year) {
                    let _ = writeln!(out, "cal: bad argument");
                    return 1;
                }
                let _ = writeln!(out, "\n\n\n");
                let _ = writeln!(out, "{:32}{year}", "");
                let _ = writeln!(out);
                for group in (0..12).step_by(3) {
                    let _ = writeln!(
                        out,
                        "         {:<3}                    {:<3}                    {:<3}",
                        SHORT[group],
                        SHORT[group + 1],
                        SHORT[group + 2]
                    );
                    let _ = writeln!(out, "{DAYS}   {DAYS}   {DAYS}");
                    let one = month_rows(group + 1, year);
                    let two = month_rows(group + 2, year);
                    let three = month_rows(group + 3, year);
                    for row in 0..6 {
                        let _ = writeln!(
                            out,
                            "{:<24} {:<23} {:<23}",
                            one[row].trim_end(),
                            two[row].trim_end(),
                            three[row].trim_end()
                        );
                    }
                }
                let _ = writeln!(out, "\n\n\n");
                return 0;
            }
        }
        _ => {
            let first = number(&args[0]);
            let second = number(&args[1]);
            if first == 0 || second <= 0 {
                let _ = writeln!(out, "cal: bad argument");
                return 1;
            }
            let month = if first < 0 { (-first) as usize } else { first as usize };
            let year = second;
            (month, year)
        }
    };
    if !(1..=12).contains(&month) || !(1..=9999).contains(&year) {
        let _ = writeln!(out, "cal: bad argument");
        return 1;
    }
    let _ = writeln!(out, "   {} {}", MONTHS[month - 1], year);
    let _ = writeln!(out, "{DAYS}");
    for row in month_rows(month, year) {
        let _ = writeln!(out, "{}", row.trim_end());
    }
    0
}

fn number(text: &str) -> i64 {
    let lowered = text.to_ascii_lowercase();
    for (index, month) in MONTHS.iter().enumerate() {
        if lowered == month.to_ascii_lowercase()
            || lowered == SHORT[index].to_ascii_lowercase()
            || (index == 8 && lowered == "sept")
        {
            return -((index + 1) as i64);
        }
    }
    text.parse().unwrap_or(0)
}

pub fn month_rows(month: usize, year: i64) -> Vec<String> {
    let mut rows = vec![vec![' '; 24]; 6];
    let first = days_from_civil(year, month as u32, 1);
    let weekday = (first + 4).rem_euclid(7) as usize;
    let days = days_in_month(year, month);
    let mut column = weekday;
    let mut row = 0;
    for day in 1..=days {
        let place = 3 * column;
        let text = format!("{day:2}");
        rows[row][place] = text.as_bytes()[0] as char;
        rows[row][place + 1] = text.as_bytes()[1] as char;
        column += 1;
        if column == 7 {
            column = 0;
            row += 1;
            if row == 6 {
                break;
            }
        }
    }
    rows.into_iter().map(|row| row.into_iter().collect()).collect()
}

fn days_in_month(year: i64, month: usize) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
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

fn civil_today() -> (i64, u32) {
    let seconds = crate::text::now();
    let days = seconds.div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let month = if month_prime < 10 { month_prime + 3 } else { month_prime - 9 };
    (year + i64::from(month <= 2), month as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn january_1970_starts_on_thursday() {
        let rows = month_rows(1, 1970);
        assert_eq!(rows[0].trim_end(), "             1  2  3");
        assert_eq!(rows[1].trim_end(), " 4  5  6  7  8  9 10");
        assert_eq!(rows[2].trim_end(), "11 12 13 14 15 16 17");
        assert_eq!(rows[4].trim_end(), "25 26 27 28 29 30 31");
        assert_eq!(rows[5].trim_end(), "");
    }

    #[test]
    fn a_month_is_titled_as_the_donor() {
        let mut out = Vec::new();
        assert_eq!(run(&["1".into(), "1970".into()], &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("   January 1970\n S  M Tu  W Th  F  S\n"));
    }

    #[test]
    fn leap_february_has_twenty_nine() {
        let rows = month_rows(2, 2024);
        assert!(rows[4].contains("29"));
        assert!(!month_rows(2, 2023)[4].contains("29"));
    }
}
