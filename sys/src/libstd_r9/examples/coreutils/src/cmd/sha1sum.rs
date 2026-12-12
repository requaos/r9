//! `sha1sum` — SHA-1 and SHA-2 digests of files (`sha1sum(1)`).

use std::io::{Read, Write};

use crate::hash;

#[derive(Clone, Copy)]
enum Algorithm {
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
}

impl Algorithm {
    fn from_bits(bits: &str) -> Option<Algorithm> {
        match bits {
            "224" => Some(Algorithm::Sha224),
            "256" => Some(Algorithm::Sha256),
            "384" => Some(Algorithm::Sha384),
            "512" => Some(Algorithm::Sha512),
            _ => None,
        }
    }

    fn digest(self, data: &[u8]) -> String {
        match self {
            Algorithm::Sha1 => hash::hex(&hash::sha1(data)),
            Algorithm::Sha224 => hash::hex(&hash::sha224(data)),
            Algorithm::Sha256 => hash::hex(&hash::sha256(data)),
            Algorithm::Sha384 => hash::hex(&hash::sha384(data)),
            Algorithm::Sha512 => hash::hex(&hash::sha512(data)),
        }
    }
}

pub fn run(args: &[String], stdin: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut algorithm = Algorithm::Sha1;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        if args[index] == "-2" {
            index += 1;
            let bits = args.get(index).map(String::as_str).unwrap_or("");
            match Algorithm::from_bits(bits) {
                Some(selected) => algorithm = selected,
                None => {
                    let _ = writeln!(err, "sha1sum: unknown number of sha2 bits: {bits}");
                    return 2;
                }
            }
        } else if args[index].starts_with('-') && args[index] != "-" {
            let _ = writeln!(err, "usage: sha1sum [file...]");
            return 2;
        } else {
            names.push(args[index].clone());
        }
        index += 1;
    }
    if names.is_empty() {
        let mut data = Vec::new();
        if let Err(error) = stdin.read_to_end(&mut data) {
            let _ = writeln!(err, "sha1sum: reading stdin: {error}");
            return 1;
        }
        let _ = writeln!(out, "{}", algorithm.digest(&data));
        return 0;
    }
    let mut failed = false;
    for name in &names {
        match std::fs::read(name) {
            Ok(data) => {
                let _ = writeln!(out, "{}\t{name}", algorithm.digest(&data));
            }
            Err(error) => {
                let _ = writeln!(err, "sha1sum: can't open {name}: {error}");
                failed = true;
            }
        }
    }
    if failed { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(parts: &[&str], input: &[u8]) -> String {
        let mut out = Vec::new();
        let mut stdin = std::io::Cursor::new(input.to_vec());
        assert_eq!(
            run(
                &parts.iter().map(|part| part.to_string()).collect::<Vec<_>>(),
                &mut stdin,
                &mut out,
                &mut Vec::new()
            ),
            0
        );
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn the_standard_vectors() {
        assert_eq!(digest(&[], b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709\n");
        assert_eq!(digest(&[], b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d\n");
    }

    #[test]
    fn sha2_bits_are_selectable() {
        assert_eq!(
            digest(&["-2", "224"], b"abc"),
            "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7\n"
        );
        assert_eq!(
            digest(&["-2", "256"], b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n"
        );
        assert_eq!(
            digest(&["-2", "384"], b"abc"),
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed\
             8086072ba1e7cc2358baeca134c825a7\n"
        );
        assert_eq!(
            digest(&["-2", "512"], b"abc"),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f\n"
        );
    }

    #[test]
    fn a_bad_bit_count_is_refused() {
        let mut out = Vec::new();
        let mut input = std::io::Cursor::new(b"abc".to_vec());
        assert_eq!(run(&["-2".into(), "128".into()], &mut input, &mut out, &mut Vec::new()), 2);
        assert_eq!(run(&["-2".into()], &mut input, &mut Vec::new(), &mut Vec::new()), 2);
    }
}
