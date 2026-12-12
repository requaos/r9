//! Plan 9's everyday core utilities in safe Rust.
//!
//! One binary, many names: run as `grep …` it is `grep`; run as
//! `coreutils grep …` it is the same.  Every command is a pure core with
//! its standard streams handed in, so its pins run on the host and the
//! same code runs on r9.
//!
//! The utilities are those outside Phase 11's six (`rc`, `bind`, `mount`,
//! `cat`, `echo`, `ls`): `cp`, `mv`, `rm`, `mkdir`, `grep`, `sed`,
//! `sort`, `uniq`, `head`, `tail`, `tr`, `seq`, `sleep`, `date`, `ps`,
//! `kill`, `ns` and `diff`.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

pub mod cmd;
pub mod regexp;
pub mod text;

use std::io::{BufRead, Write};

/// The command names this binary answers to.
pub const TOOLS: &[&str] = &[
    "cp", "mv", "rm", "mkdir", "grep", "sed", "sort", "uniq", "head", "tail", "tr", "seq", "sleep",
    "date", "ps", "kill", "ns", "diff",
];

/// Run `tool` with `args` (the program name left off).  The exit status is
/// Plan 9's: 0 for success, 1 for "some difference"/failure, 2 for usage.
pub fn run(
    tool: &str,
    args: &[String],
    stdin: &mut dyn BufRead,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    match tool {
        "cp" => cmd::cp::run(args, stdout, stderr),
        "mv" => cmd::mv::run(args, stdout, stderr),
        "rm" => cmd::rm::run(args, stderr),
        "mkdir" => cmd::mkdir::run(args, stderr),
        "grep" => cmd::grep::run(args, stdin, stdout, stderr),
        "sed" => cmd::sed::run(args, stdin, stdout, stderr),
        "sort" => cmd::sort::run(args, stdin, stdout, stderr),
        "uniq" => cmd::uniq::run(args, stdin, stdout, stderr),
        "head" => cmd::head::run(args, stdin, stdout, stderr),
        "tail" => cmd::tail::run(args, stdin, stdout, stderr),
        "tr" => cmd::tr::run(args, stdin, stdout, stderr),
        "seq" => cmd::seq::run(args, stdout, stderr),
        "sleep" => cmd::sleep::run(args, stderr),
        "date" => cmd::date::run(args, stdout, stderr),
        "ps" => cmd::ps::run(args, stdout, stderr),
        "kill" => cmd::kill::run(args, stdout, stderr),
        "ns" => cmd::ns::run(args, stdout, stderr),
        "diff" => cmd::diff::run(args, stdout, stderr),
        other => {
            let _ = writeln!(stderr, "coreutils: unknown tool {other}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_is_dispatched() {
        for tool in TOOLS {
            let mut stdin = std::io::Cursor::new(Vec::new());
            let mut out = Vec::new();
            let mut err = Vec::new();
            // A missing operand is a usage refusal, not an unknown tool.
            let _ = run(tool, &[], &mut stdin, &mut out, &mut err);
            assert!(
                !String::from_utf8_lossy(&err).contains("unknown tool"),
                "{tool} is not dispatched"
            );
        }
    }
}
