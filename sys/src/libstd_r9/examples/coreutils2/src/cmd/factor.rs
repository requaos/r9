//! `factor` — print a number and its prime factors (`factor(1)`).

use std::io::{Read, Write};

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    if !args.is_empty() {
        let mut failed = false;
        for argument in args {
            match argument.parse::<u128>() {
                Ok(number) => show(number, out),
                Err(_) => {
                    let _ = writeln!(err, "factor: bad number {argument}");
                    failed = true;
                }
            }
        }
        return if failed { 1 } else { 0 };
    }
    let mut lines = Vec::new();
    let mut input = String::new();
    if let Err(error) = stdin.read_to_string(&mut input) {
        let _ = writeln!(err, "factor: {error}");
        return 1;
    }
    lines.extend(input.lines());
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match line.parse::<u128>() {
            Ok(number) => show(number, out),
            Err(_) => {
                let _ = writeln!(err, "factor: bad number {line}");
                return 1;
            }
        }
    }
    0
}

pub fn factors(mut number: u128) -> Vec<u128> {
    let mut factors = Vec::new();
    if number <= 1 {
        return factors;
    }
    for prime in [2u128, 3, 5, 7] {
        while number.is_multiple_of(prime) {
            factors.push(prime);
            number /= prime;
        }
    }
    let mut candidate = 11u128;
    let mut step = 2u128;
    while candidate * candidate <= number {
        while number.is_multiple_of(candidate) {
            factors.push(candidate);
            number /= candidate;
        }
        candidate += step;
        step = 6 - step;
    }
    if number > 1 {
        factors.push(number);
    }
    factors
}

fn show(number: u128, out: &mut dyn Write) {
    let _ = writeln!(out, "{number}");
    for factor in factors(number) {
        let _ = writeln!(out, "     {factor}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_numbers_factor_as_the_donor() {
        assert_eq!(factors(1), Vec::<u128>::new());
        assert_eq!(factors(2), vec![2]);
        assert_eq!(factors(12), vec![2, 2, 3]);
        assert_eq!(factors(97), vec![97]);
        assert_eq!(factors(360), vec![2, 2, 2, 3, 3, 5]);
        assert_eq!(factors(1_000_003), vec![1_000_003]);
    }

    #[test]
    fn output_is_the_number_then_indented_factors() {
        let mut out = Vec::new();
        assert_eq!(run(&["12".into()], &mut std::io::empty(), &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "12\n     2\n     2\n     3\n");
        let mut input = std::io::Cursor::new(b"6\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(run(&[], &mut input, &mut out, &mut Vec::new()), 0);
        assert_eq!(String::from_utf8(out).unwrap(), "6\n     2\n     3\n");
    }
}
