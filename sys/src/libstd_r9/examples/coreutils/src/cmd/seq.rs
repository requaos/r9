//! `seq` — print sequences of numbers (`seq(1)`).
//!
//! The numbers are floating point and the loop is `for (val = min; val <=
//! max; val += incr)`.  `-w` equalizes widths with leading zeros; `-f`
//! takes a `print(2)`-style format, `%g` by default.

use std::io::Write;

const MAX_VALUES: usize = 1_000_000;

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut equalize = false;
    let mut format: Option<String> = None;
    let mut operands = Vec::new();
    let mut index = 0;
    let mut options = true;
    while index < args.len() {
        let argument = &args[index];
        if options && argument == "--" {
            options = false;
        } else if options && argument.starts_with('-') && argument != "-" {
            let letters: Vec<char> = argument[1..].chars().collect();
            let mut at = 0;
            while at < letters.len() {
                match letters[at] {
                    'w' => equalize = true,
                    'f' => {
                        let attached: String = letters[at + 1..].iter().collect();
                        let value = if attached.is_empty() {
                            index += 1;
                            match args.get(index) {
                                Some(value) => value.clone(),
                                None => {
                                    let _ = writeln!(err, "seq: option -f requires an argument");
                                    return 2;
                                }
                            }
                        } else {
                            attached
                        };
                        format = Some(value);
                        break;
                    }
                    other => {
                        let _ = writeln!(err, "seq: unknown option -{other}");
                        return 2;
                    }
                }
                at += 1;
            }
        } else {
            operands.push(argument.as_str());
            options = false;
        }
        index += 1;
    }
    if operands.is_empty() || operands.len() > 3 {
        let _ = writeln!(err, "usage: seq [-w] [-f format] [first [incr]] last");
        return 2;
    }
    let numbers: Result<Vec<f64>, _> = operands.iter().map(|value| value.parse::<f64>()).collect();
    let numbers = match numbers {
        Ok(numbers) => numbers,
        Err(_) => {
            let _ = writeln!(err, "seq: bad number");
            return 2;
        }
    };
    let (first, increment, last) = match numbers.as_slice() {
        [last] => (1.0, 1.0, *last),
        [first, last] => (*first, 1.0, *last),
        [first, increment, last] => (*first, *increment, *last),
        _ => unreachable!(),
    };
    if increment == 0.0 || !increment.is_finite() {
        let _ = writeln!(err, "seq: zero increment");
        return 2;
    }
    let mut values = Vec::new();
    let mut value = first;
    let forward = increment > 0.0;
    loop {
        if forward && value > last || !forward && value < last {
            break;
        }
        values.push(value);
        if values.len() > MAX_VALUES {
            let _ = writeln!(err, "seq: too many values");
            return 2;
        }
        value += increment;
    }
    let rendered: Vec<String> = if let Some(format) = &format {
        values.iter().map(|value| render_format(format, *value)).collect()
    } else if equalize {
        equalize_widths(&values)
    } else {
        values.iter().map(|value| format_g(*value)).collect()
    };
    for line in rendered {
        let line = if line.ends_with('\n') { line } else { format!("{line}\n") };
        if out.write_all(line.as_bytes()).is_err() {
            return 1;
        }
    }
    0
}

/// C's `%g` with the default precision of six significant digits.
pub fn format_g(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    if !value.is_finite() {
        return format!("{value}");
    }
    let precision = 6i32;
    let scientific = format!("{:.*e}", (precision - 1) as usize, value);
    let (mantissa, exponent) = scientific.split_once('e').expect("an exponent");
    let exponent: i32 = exponent.parse().expect("an integer exponent");
    if exponent < -4 || exponent >= precision {
        let mantissa = trim_fraction(mantissa);
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{mantissa}e{sign}{:02}", exponent.abs())
    } else {
        let decimals = (precision - 1 - exponent).max(0) as usize;
        trim_fraction(&format!("{value:.decimals$}"))
    }
}

fn trim_fraction(text: &str) -> String {
    if !text.contains('.') {
        return text.to_string();
    }
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "-" { "0".into() } else { trimmed.to_string() }
}

fn equalize_widths(values: &[f64]) -> Vec<String> {
    let plain: Vec<String> = values.iter().map(|value| format_g(*value)).collect();
    if plain.iter().any(|text| text.contains('e') || text.contains("inf") || text.contains("nan")) {
        return plain;
    }
    let mut integer = 0usize;
    let mut fraction = 0usize;
    for text in &plain {
        let (whole, decimal) = match text.split_once('.') {
            Some((whole, decimal)) => (whole, decimal.len()),
            None => (text.as_str(), 0),
        };
        integer = integer.max(whole.trim_start_matches('-').len());
        fraction = fraction.max(decimal);
    }
    values
        .iter()
        .map(|value| {
            let mut text = format!("{value:.fraction$}");
            let (whole, decimal) = match text.split_once('.') {
                Some((whole, decimal)) => (whole.to_string(), Some(decimal.to_string())),
                None => (text.clone(), None),
            };
            let negative = whole.starts_with('-');
            let digits = whole.trim_start_matches('-');
            let padded = format!("{digits:0>integer$}");
            text = if negative { format!("-{padded}") } else { padded };
            if let Some(decimal) = decimal {
                text.push('.');
                text.push_str(&decimal);
            }
            text
        })
        .collect()
}

fn render_format(format: &str, value: f64) -> String {
    let Some(percent) = format.find('%') else {
        return format.to_string();
    };
    let rest = &format[percent + 1..];
    let mut spec = String::from("%");
    let mut conversion = None;
    for (index, ch) in rest.char_indices() {
        match ch {
            'g' | 'G' | 'e' | 'E' | 'f' | 'F' => {
                spec.push(ch);
                conversion = Some((ch, index));
                break;
            }
            'd' | 'i' => {
                spec.push('d');
                conversion = Some(('d', index));
                break;
            }
            's' => {
                spec.push('s');
                conversion = Some(('s', index));
                break;
            }
            '0'..='9' | '.' | '-' | '+' | ' ' | '#' => spec.push(ch),
            _ => return format.to_string(),
        }
    }
    let Some((conversion, index)) = conversion else {
        return format.to_string();
    };
    let body = match conversion {
        'g' | 'G' => format_g(value),
        'e' | 'E' => {
            let precision = precision_of(&spec).unwrap_or(6);
            let text = format!("{value:.precision$e}");
            if conversion == 'E' { text.to_uppercase() } else { text }
        }
        'f' | 'F' => {
            let precision = precision_of(&spec).unwrap_or(6);
            format!("{value:.precision$}")
        }
        'd' | 'i' => format!("{}", value as i64),
        's' => format_g(value),
        _ => unreachable!(),
    };
    let suffix = &rest[index + 1..];
    format!("{}{}{}", &format[..percent], body, suffix)
}

fn precision_of(spec: &str) -> Option<usize> {
    let dot = spec.find('.')?;
    let digits: String = spec[dot + 1..].chars().take_while(|ch| ch.is_ascii_digit()).collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    fn run_it(parts: &[&str]) -> (i32, String) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args(parts), &mut out, &mut err);
        (code, String::from_utf8_lossy(&out).into_owned())
    }

    #[test]
    fn counts_and_steps() {
        assert_eq!(run_it(&["3"]).1, "1\n2\n3\n");
        assert_eq!(run_it(&["2", "4"]).1, "2\n3\n4\n");
        assert_eq!(run_it(&["1", "2", "5"]).1, "1\n3\n5\n");
        assert_eq!(run_it(&["5", "-2", "1"]).1, "5\n3\n1\n");
        assert_eq!(run_it(&["0", ".05", ".1"]).1, "0\n0.05\n0.1\n");
    }

    #[test]
    fn equal_widths_pad_with_zeros() {
        assert_eq!(run_it(&["-w", "0", ".05", ".1"]).1, "0.00\n0.05\n0.10\n");
        assert_eq!(run_it(&["-w", "8", "10"]).1, "08\n09\n10\n");
    }

    #[test]
    fn formats_are_printf_style() {
        assert_eq!(run_it(&["-f", "%.2f", "3"]).1, "1.00\n2.00\n3.00\n");
        assert_eq!(run_it(&["-f", "x=%g", "2"]).1, "x=1\nx=2\n");
        assert_eq!(run_it(&["-f", "%d", "2"]).1, "1\n2\n");
    }

    #[test]
    fn zero_increment_and_usage() {
        assert_eq!(run_it(&["1", "0", "3"]).0, 2);
        assert_eq!(run_it(&[]).0, 2);
        assert_eq!(run_it(&["-z", "1"]).0, 2);
        assert_eq!(format_g(1_000_000.0), "1e+06");
        assert_eq!(format_g(0.00001), "1e-05");
        assert_eq!(format_g(123.456789), "123.457");
    }
}
