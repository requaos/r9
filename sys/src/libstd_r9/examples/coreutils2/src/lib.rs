//! `coreutils2` — the rest of Plan 9's userland in one multi-call binary.
//!
//! Every tool is a module with a pure core over its argument list and
//! streams, so the pins run on the host and the same code runs on r9.
//! Namespace tools that need the kernel answer `unimplemented` on the
//! host; their parsing is pinned all the same.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]
#![allow(clippy::should_implement_trait)]

pub mod big;
pub mod cmd;
pub mod hash;
pub mod regex;
pub mod text;

use std::io::{Read, Write};

/// The command names this binary answers to.
pub const TOOLS: &[&str] = &[
    // Namespace & system.
    "unmount", "chgrp", "chmod", "cleanname", "pwd", "pbd", "walk", "test", "tee", "touch",
    "read", "srv", "mntgen", "syscall", "lock", "mtime", "seconds", "time", "ecp", "fcp", "pump",
    // Data, binary and checksums.
    "dd", "du", "cmp", "comm", "basename", "split", "bsplit", "strings", "sum", "md5sum",
    "sha1sum", "xd", "file", "idiff", "iconv",
    // Text, line editor and math.
    "awk", "ed", "bc", "dc", "cal", "calendar", "units", "fmt", "join", "look", "pr", "col",
    "mc", "p", "ascii", "unicode", "factor", "primes", "freq", "histogram", "fortune", "random",
];

/// Run `tool` with its operands.  Plan 9's status: 0 for success, 1 for
/// a difference or a failure, 2 for usage.
pub fn run(
    tool: &str,
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    cmd::run(tool, args, stdin, stdout, stderr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wave_has_fifty_eight_tools() {
        assert_eq!(TOOLS.len(), 58);
    }

    #[test]
    fn every_tool_is_dispatched_and_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for tool in TOOLS {
            assert!(seen.insert(*tool), "{tool} is listed twice");
            let mut stdin = std::io::Cursor::new(Vec::new());
            let mut out = Vec::new();
            let mut err = Vec::new();
            let _ = run(tool, &[], &mut stdin, &mut out, &mut err);
            assert!(
                !String::from_utf8_lossy(&err).contains("unknown tool"),
                "{tool} is not dispatched"
            );
        }
    }
}
