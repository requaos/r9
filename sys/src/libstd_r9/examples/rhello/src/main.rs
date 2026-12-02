//! `rhello` — the first program written with ordinary `std` for r9, and
//! the std gate's workload.  It exercises what the first overlay gives:
//! the standard streams, the heap through `brk_`, `HashMap` with the
//! kernel's random keys, `env::args()`, `process::id()`.
//!
//! Its lines are what the gate requires:
//!
//!   hello from std on r9: <n> argument(s), pid <pid>
//!   heap works: 100 elements, sum 14950
//!   hashmap works: m[answer] = 42
//!   stderr works too
//!
//! A decimal argument is the exit code (the code spelled in the exit
//! message, as every Rust program on r9 does).
//!
//! `read` and `readline` are two more modes (2026-12-01, 09-01's second
//! finding): each reads one line of the console — `read` into a stack
//! buffer through `Read::read`, `readline` through `Read::read_line`, the
//! `BufRead` path — and prints its length and bytes.  Until that day the
//! overlay gave the standard input a buffer of no bytes, and every
//! `BufRead` method saw end of file at once.
//!
//! No argument spells `=`: in Plan 9's rc `=` ends a word, and an unquoted
//! `ab=cd` after a command is a syntax error of the shell's own (the same
//! from `9 rc -Y` on a host) — not the console's doing.  Quote it.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut code: Option<i32> = None;
    for a in &args {
        if let Ok(c) = a.parse::<i32>() {
            code = Some(c);
        }
    }
    println!("hello from std on r9: {} argument(s), pid {}", args.len() + 1, std::process::id());
    let mut v: Vec<u64> = (0..100u64).collect();
    v.iter_mut().for_each(|x| *x = x.wrapping_mul(3).wrapping_add(1));
    let sum: u64 = v.iter().sum();
    println!("heap works: {} elements, sum {sum}", v.len());
    let mut m: std::collections::HashMap<&str, u32> = std::collections::HashMap::new();
    m.insert("answer", 42);
    println!("hashmap works: m[answer] = {}", m["answer"]);
    eprintln!("stderr works too");
    for mode in ["read", "readline"] {
        if args.iter().any(|a| a == mode) {
            use std::io::{BufRead, Read};
            let mut buf = [0u8; 64];
            let mut line = String::new();
            let n = if mode == "read" {
                std::io::stdin().read(&mut buf).expect("stdin read")
            } else {
                std::io::stdin().read_line(&mut line).expect("stdin read_line")
            };
            let bytes: &[u8] = if mode == "read" { &buf[..n] } else { line.as_bytes() };
            println!("{mode}: {n} bytes: {:02x?}", bytes);
            std::process::exit(0);
        }
    }
    if let Some(code) = code {
        std::process::exit(code);
    }
}
