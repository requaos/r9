//! `primes` — primes in a range (`primes(1)`).

use std::io::{Read, Write};

const LIMIT: u64 = 10_000_000;

pub fn run(args: &[String], stdin: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    if args.len() > 2 {
        let _ = writeln!(err, "usage: primes [start [finish]]");
        return 2;
    }
    if args.iter().any(|argument| argument.starts_with('-')) {
        let _ = writeln!(err, "usage: primes [start [finish]]");
        return 2;
    }
    let mut start = args.first().and_then(|value| value.parse::<u64>().ok()).unwrap_or(0);
    let mut finish = args.get(1).and_then(|value| value.parse::<u64>().ok()).unwrap_or(1000);
    if args.is_empty() {
        let mut text = String::new();
        if stdin.read_to_string(&mut text).is_ok()
            && let Some(line) = text.lines().next()
            && let Ok(value) = line.trim().parse::<u64>()
        {
            start = value;
        }
        finish = start.saturating_add(1000);
    }
    if finish > LIMIT {
        let _ = writeln!(err, "primes: limits exceeded: {finish} > {LIMIT}");
        return 1;
    }
    for prime in primes_between(start, finish) {
        let _ = writeln!(out, "{prime}");
    }
    0
}

pub fn primes_between(start: u64, finish: u64) -> Vec<u64> {
    if finish < 2 {
        return Vec::new();
    }
    let finish = finish.min(LIMIT) as usize;
    let mut sieve = vec![true; finish + 1];
    sieve[0] = false;
    sieve[1] = false;
    let mut candidate = 2usize;
    while candidate * candidate <= finish {
        if sieve[candidate] {
            let mut multiple = candidate * candidate;
            while multiple <= finish {
                sieve[multiple] = false;
                multiple += candidate;
            }
        }
        candidate += 1;
    }
    sieve
        .iter()
        .enumerate()
        .filter(|(index, prime)| **prime && *index as u64 >= start.max(2))
        .map(|(index, _)| index as u64)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_primes_are_the_donors_table() {
        assert_eq!(primes_between(0, 30), vec![2, 3, 5, 7, 11, 13, 17, 19, 23, 29]);
        assert_eq!(primes_between(10, 20), vec![11, 13, 17, 19]);
        assert_eq!(primes_between(24, 24), Vec::<u64>::new());
        assert_eq!(primes_between(0, 1), Vec::<u64>::new());
    }

    #[test]
    fn it_prints_one_a_line() {
        let mut out = Vec::new();
        assert_eq!(
            run(&["0".into(), "10".into()], &mut std::io::empty(), &mut out, &mut Vec::new()),
            0
        );
        assert_eq!(String::from_utf8(out).unwrap(), "2\n3\n5\n7\n");
        assert_eq!(run(&["a".into()], &mut std::io::empty(), &mut Vec::new(), &mut Vec::new()), 0);
        assert_eq!(
            run(
                &["0".into(), "99999999".into()],
                &mut std::io::empty(),
                &mut Vec::new(),
                &mut Vec::new()
            ),
            1
        );
    }
}
