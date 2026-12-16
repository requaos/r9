//! The std overlay's view of the kernel's growable descriptor table (H23).
//!
//! `sys::process::r9` closes 3..fd_end() in a child before its exec, and
//! `sys::pal::r9::os` closes 0..fd_end() at exit, where `fd_end` reads the
//! highest open fd from `#d` and falls back to the table's hard limit; a
//! fallback below the kernel's limit leaks every fd above it into the
//! exec'd child.
//!
//! Run with `cargo test -p xtask --test fd_table`.

use std::path::Path;

fn source(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// The value of the one `<prefix>N;` line in `rel`.
fn literal(rel: &str, prefix: &str) -> usize {
    let text = source(rel);
    let found: Vec<usize> = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix(prefix))
        .map(|v| v.trim_end_matches(';').trim().parse().expect("a literal"))
        .collect();
    assert_eq!(found.len(), 1, "{rel}: exactly one `{prefix}N;`");
    found[0]
}

const KERNELS: [&str; 2] = ["aarch64/src/proc.rs", "x86_64/src/proc.rs"];
const FDGRP: &str = "port/src/fdgrp.rs";
const WIRE: &str = "port/src/migration_wire.rs";
const OS: &str = "sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/os.rs";
const PROCESS: &str = "sys/src/libstd_r9/overlay/files/std/src/sys/process/r9.rs";

#[test]
fn both_kernels_take_the_limit_from_the_port_table() {
    for k in KERNELS {
        assert!(source(k).contains("pub const MAX_FDS: usize = port::fdgrp::FD_LIMIT;"), "{k}");
    }
    assert!(
        source(FDGRP).contains("pub const FD_LIMIT: usize = crate::migration_wire::MAX_SNAP_FDS as usize;"),
        "{FDGRP}: the limit is the snapshot's fd cap"
    );
}

#[test]
fn the_std_fallback_matches_the_kernel_limit() {
    let kernel = literal(WIRE, "pub const MAX_SNAP_FDS: u16 = ");
    assert_eq!(literal(OS, "const MAX_FDS: usize = "), kernel, "{OS}");
    assert!(!source(PROCESS).contains("const MAX_FDS"), "{PROCESS}: one copy, in os.rs");
}

#[test]
fn the_close_loops_run_to_the_highest_open_fd() {
    assert!(source(OS).contains("for fd in 0..fd_end() {"), "{OS}: the exit closes every open slot");
    assert!(
        source(PROCESS).contains("for fd in 3..crate::sys::pal::os::fd_end() {"),
        "{PROCESS}: the child closes past the streams"
    );
    assert!(source(OS).contains("raw::open(b\"#d\\0\", raw::OREAD)"), "{OS}: the top is read from #d");
}
