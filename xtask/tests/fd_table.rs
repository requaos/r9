//! The std overlay's copies of the kernel's descriptor-table size.
//!
//! `sys::process::r9` closes 3..MAX_FDS in a child before its exec, and
//! `sys::pal::r9::os` closes 0..MAX_FDS at exit; a copy smaller than the
//! kernel's table leaks every fd above it into the exec'd child.
//!
//! Run with `cargo test -p xtask --test fd_table`.

use std::path::Path;

fn source(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// The value of the one `const MAX_FDS: usize = N;` in `rel`.
fn max_fds(rel: &str) -> usize {
    let text = source(rel);
    let found: Vec<usize> = text
        .lines()
        .filter_map(|l| {
            l.trim()
                .strip_prefix("pub const MAX_FDS: usize = ")
                .or_else(|| l.trim().strip_prefix("const MAX_FDS: usize = "))
        })
        .map(|v| v.trim_end_matches(';').trim().parse().expect("a literal MAX_FDS"))
        .collect();
    assert_eq!(found.len(), 1, "{rel}: exactly one MAX_FDS definition");
    found[0]
}

const KERNELS: [&str; 2] = ["aarch64/src/proc.rs", "x86_64/src/proc.rs"];
const OS: &str = "sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/os.rs";
const PROCESS: &str = "sys/src/libstd_r9/overlay/files/std/src/sys/process/r9.rs";

#[test]
fn the_kernels_hold_100_descriptors() {
    for k in KERNELS {
        assert_eq!(max_fds(k), 100, "{k}");
    }
}

#[test]
fn the_std_copies_match_the_kernel_table() {
    let kernel = max_fds(KERNELS[0]);
    assert_eq!(max_fds(KERNELS[1]), kernel, "both arches size the table alike");
    assert_eq!(max_fds(OS), kernel, "{OS}");
    assert_eq!(max_fds(PROCESS), kernel, "{PROCESS}");
}

#[test]
fn the_close_loops_run_to_the_table_end() {
    assert!(source(OS).contains("for fd in 0..MAX_FDS {"), "{OS}: the exit closes every slot");
    assert!(
        source(PROCESS).contains("for fd in 3..MAX_FDS {"),
        "{PROCESS}: the child closes past the streams"
    );
    assert!(max_fds(PROCESS) > 32, "the child's close covers fds at and above 32");
}
