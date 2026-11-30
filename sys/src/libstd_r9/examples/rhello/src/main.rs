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
//! The arguments avoid `=`: typed at rc's prompt, `=` does not reach a
//! program where it was typed (2026-11-29: `echo ab=cd` arrives as the
//! token `=b`), a defect of the console path this gate keeps clear of.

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
    if let Some(code) = code {
        std::process::exit(code);
    }
}
