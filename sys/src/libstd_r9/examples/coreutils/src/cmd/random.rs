//! `random` — a random fraction or printable string (`random(1)`).

use std::io::Write;

const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub struct Rng(u64);

impl Rng {
    pub fn seeded(seed: u64) -> Rng {
        Rng(seed | 1)
    }

    pub fn from_clock() -> Rng {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0);
        Rng::seeded(nanos ^ u64::from(std::process::id()) ^ 0x9e37_79b9_7f4a_7c15)
    }

    pub fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }
}

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut length: Option<usize> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-s" => {
                index += 1;
                match args.get(index).and_then(|value| value.parse::<usize>().ok()) {
                    Some(value) => length = Some(value),
                    None => {
                        let _ = writeln!(err, "usage: random [-s nch]");
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') => {
                let _ = writeln!(err, "usage: random [-s nch]");
                return 2;
            }
            _ => {
                let _ = writeln!(err, "usage: random [-s nch]");
                return 2;
            }
        }
        index += 1;
    }
    let mut rng = Rng::from_clock();
    match length {
        None => {
            let value = rng.next() as f64 / u64::MAX as f64;
            let _ = writeln!(out, "{value:.6}");
        }
        Some(count) => {
            let mut text = String::with_capacity(count);
            for _ in 0..count {
                text.push(ALPHABET[(rng.next() % ALPHABET.len() as u64) as usize] as char);
            }
            let _ = writeln!(out, "{text}");
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_generator_repeats_and_moves() {
        let mut one = Rng::seeded(7);
        let mut two = Rng::seeded(7);
        let first = one.next();
        assert_eq!(first, two.next());
        assert_ne!(first, one.next());
    }

    #[test]
    fn a_string_is_the_requested_length_and_alphabet() {
        let mut out = Vec::new();
        assert_eq!(run(&["-s".into(), "20".into()], &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        let text = text.trim_end();
        assert_eq!(text.len(), 20);
        assert!(text.bytes().all(|byte| ALPHABET.contains(&byte)));
        let mut out = Vec::new();
        assert_eq!(run(&[], &mut out, &mut Vec::new()), 0);
        let number: f64 = String::from_utf8(out).unwrap().trim().parse().unwrap();
        assert!((0.0..=1.0).contains(&number));
        assert_eq!(run(&["-s".into()], &mut Vec::new(), &mut Vec::new()), 2);
    }
}
