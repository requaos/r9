//! `plumber`: Harvey's plumber (`sys/src/cmd/plumb/{plumber,rules,match,
//! fsys}.c`) and the libregexp its rules match with, in safe Rust.
//!
//! [`rules`] parses plumb(6) rules, [`matching`] runs a message through
//! them, [`fsys`] serves `/mnt/plumb` (plumber(4)) and [`regexp`] is
//! libregexp. The program is `src/main.rs`: it reads `$home/lib/plumbing`
//! (or `-p file`), posts `/srv/plumb.$user.$pid`, sets `$plumbsrv`, mounts
//! the server on `/mnt/plumb` and returns, the server serving on.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

pub mod fsys;
pub mod matching;
pub mod regexp;
pub mod rules;
#[cfg(test)]
mod tests;

pub use fsys::{Fsys, Starter, serve};
pub use rules::{ParseError, Rules};

/// `stackargv`'s limits: at most 100 arguments of 8192 bytes together
/// (with their terminating zeros); what is past them is dropped.
pub fn stackargv(argv: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    let mut used = 0;
    let mut out = Vec::new();
    for a in argv.into_iter().take(100) {
        let n = a.len() + 1;
        if used + n >= 8192 {
            break;
        }
        used += n;
        out.push(a);
    }
    out
}

/// `execproc`'s program names: the first word as it is, then in `/bin`
/// unless it is rooted or `./` or `../` relative.
pub fn exec_candidates(arg0: &str) -> Vec<String> {
    let mut paths = vec![arg0.to_string()];
    if !arg0.starts_with('/') && !arg0.starts_with("./") && !arg0.starts_with("../") {
        paths.push(format!("/bin/{arg0}"));
    }
    paths
}
