//! Write a fresh per-run seeded Fossil image for `perm.pair-share` and print
//! the canonical payload digest the guest probes compare against.

#![forbid(unsafe_code)]

use crypto::mac::blake3_hash;
use perm_suites::fixture::{FossilImage, PAIR_SHARE_PAYLOAD};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut out = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--out" => {
                index += 1;
                out = args.get(index).cloned();
            }
            "--payload-blake3-only" => {
                println!("payload_blake3={}", hex(&blake3_hash(PAIR_SHARE_PAYLOAD)));
                return;
            }
            other => {
                eprintln!("pair-share-seed: unknown argument {other}");
                std::process::exit(2);
            }
        }
        index += 1;
    }
    let Some(out) = out else {
        eprintln!("usage: pair-share-seed --out <image> | --payload-blake3-only");
        std::process::exit(2);
    };
    let image = FossilImage::seeded_compact();
    let bytes = image.bytes();
    if let Err(error) = std::fs::write(&out, bytes) {
        eprintln!("pair-share-seed: {out}: {error}");
        std::process::exit(1);
    }
    println!("image_bytes={}", bytes.len());
    println!("payload_blake3={}", hex(&blake3_hash(PAIR_SHARE_PAYLOAD)));
}
