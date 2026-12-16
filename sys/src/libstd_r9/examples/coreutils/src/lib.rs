//! Plan 9's everyday core utilities in safe Rust.
//!
//! One binary, many names: run as `grep …` it is `grep`; run as
//! `coreutils grep …` it is the same.  Every command is a pure core with
//! its standard streams handed in, so its pins run on the host and the
//! same code runs on r9.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]
#![allow(clippy::should_implement_trait)]

pub mod big;
pub mod cmd;
pub mod hash;
pub mod regex;
pub mod text;

use std::io::{BufRead, Write};

/// The command names this binary answers to.
pub const TOOLS: &[&str] = &[
    "cp",
    "mv",
    "rm",
    "mkdir",
    "grep",
    "sed",
    "sort",
    "uniq",
    "head",
    "tail",
    "tr",
    "seq",
    "sleep",
    "date",
    "ps",
    "kill",
    "ns",
    "diff",
    "unmount",
    "chgrp",
    "chmod",
    "cleanname",
    "pwd",
    "pbd",
    "walk",
    "test",
    "tee",
    "touch",
    "read",
    "srv",
    "mntgen",
    "syscall",
    "lock",
    "mtime",
    "seconds",
    "time",
    "ecp",
    "fcp",
    "pump",
    "dd",
    "du",
    "cmp",
    "comm",
    "basename",
    "split",
    "bsplit",
    "strings",
    "sum",
    "md5sum",
    "sha1sum",
    "xd",
    "file",
    "idiff",
    "iconv",
    "awk",
    "ed",
    "bc",
    "dc",
    "cal",
    "calendar",
    "units",
    "fmt",
    "join",
    "look",
    "pr",
    "col",
    "mc",
    "p",
    "ascii",
    "unicode",
    "factor",
    "primes",
    "freq",
    "histogram",
    "fortune",
    "random",
];

/// The names the boot images gave Harvey's tools, kept as aliases: the
/// chain-family images stage `seq`, `sort` and `awk` as `hseq`, `hsort`
/// and `hawk`, and the gates typed those names.
pub const IMAGE_ALIASES: &[(&str, &str)] = &[("hawk", "awk"), ("hseq", "seq"), ("hsort", "sort")];

/// The tool `name` runs: itself when it is one, an image alias, or any
/// `h<tool>` the images stage (`hbasename`, `hunits`, …).
pub fn canonical(name: &str) -> Option<&str> {
    if TOOLS.contains(&name) {
        return Some(name);
    }
    if let Some((_, tool)) = IMAGE_ALIASES.iter().find(|(alias, _)| *alias == name) {
        return Some(tool);
    }
    name.strip_prefix('h').filter(|tool| TOOLS.contains(tool))
}

/// The image and leading arguments that run `tool` again, as a detached
/// server's child: the tool's name goes first when the image is not called
/// by it.
pub fn reexec(tool: &str) -> std::io::Result<(std::path::PathBuf, Vec<String>)> {
    let program = r9_9p::post::self_program()?;
    let lead = reexec_lead(&program, tool);
    Ok((program, lead))
}

fn reexec_lead(program: &std::path::Path, tool: &str) -> Vec<String> {
    let named = program.file_name().and_then(|name| name.to_str());
    let mut lead = Vec::new();
    if named.and_then(canonical) != Some(tool) {
        lead.push(tool.to_string());
    }
    lead.push(r9_9p::post::CHILD.to_string());
    lead
}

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
        "unmount" => cmd::unmount::run(args, stderr),
        "chgrp" => cmd::chgrp::run(args, stderr),
        "chmod" => cmd::chmod::run(args, stderr),
        "cleanname" => cmd::cleanname::run(args, stdout, stderr),
        "pwd" => cmd::pwd::run(args, stdout, stderr),
        "pbd" => cmd::pbd::run(args, stdout),
        "walk" => cmd::walk::run(args, stdout, stderr),
        "test" => cmd::test::run(args),
        "tee" => cmd::tee::run(args, stdin, stdout, stderr),
        "touch" => cmd::touch::run(args, stderr),
        "read" => cmd::read::run(args, stdin, stdout, stderr),
        "srv" => cmd::srv::run(args, stderr),
        "mntgen" => cmd::mntgen::run(args, stderr),
        "syscall" => cmd::syscall::run(args, stdout, stderr),
        "lock" => cmd::lock::run(args, stderr),
        "mtime" => cmd::mtime::run(args, stdout, stderr),
        "seconds" => cmd::seconds::run(args, stdout, stderr),
        "time" => cmd::time::run(args, stderr),
        "ecp" => cmd::ecp::run(args, stderr),
        "fcp" => cmd::fcp::run(args, stderr),
        "pump" => cmd::pump::run(args, stdin, stdout, stderr),
        "dd" => cmd::dd::run(args, stdin, stdout, stderr),
        "du" => cmd::du::run(args, stdout, stderr),
        "cmp" => cmd::cmp::run(args, stdout, stderr),
        "comm" => cmd::comm::run(args, stdout, stderr),
        "basename" => cmd::basename::run(args, stdout, stderr),
        "split" => cmd::split::run(args, stdin, stderr),
        "bsplit" => cmd::bsplit::run(args, stdin, stderr),
        "strings" => cmd::strings::run(args, stdin, stdout, stderr),
        "sum" => cmd::sum::run(args, stdin, stdout, stderr),
        "md5sum" => cmd::md5sum::run(args, stdin, stdout, stderr),
        "sha1sum" => cmd::sha1sum::run(args, stdin, stdout, stderr),
        "xd" => cmd::xd::run(args, stdin, stdout, stderr),
        "file" => cmd::file::run(args, stdout, stderr),
        "idiff" => cmd::idiff::run(args, stdout, stderr),
        "iconv" => cmd::iconv::run(args, stdin, stdout, stderr),
        "awk" => cmd::awk::run(args, stdin, stdout, stderr),
        "ed" => cmd::ed::run(args, stdin, stdout, stderr),
        "bc" => cmd::bc::run(args, stdin, stdout, stderr),
        "dc" => cmd::dc::run(args, stdin, stdout, stderr),
        "cal" => cmd::cal::run(args, stdout, stderr),
        "calendar" => cmd::calendar::run(args, stdout, stderr),
        "units" => cmd::units::run(args, stdin, stdout, stderr),
        "fmt" => cmd::fmt::run(args, stdin, stdout, stderr),
        "join" => cmd::join::run(args, stdout, stderr),
        "look" => cmd::look::run(args, stdout, stderr),
        "pr" => cmd::pr::run(args, stdin, stdout, stderr),
        "col" => cmd::col::run(args, stdin, stdout, stderr),
        "mc" => cmd::mc::run(args, stdin, stdout, stderr),
        "p" => cmd::p::run(args, stdin, stdout, stderr),
        "ascii" => cmd::ascii::run(args, stdout, stderr),
        "unicode" => cmd::unicode::run(args, stdout, stderr),
        "factor" => cmd::factor::run(args, stdin, stdout, stderr),
        "primes" => cmd::primes::run(args, stdin, stdout, stderr),
        "freq" => cmd::freq::run(args, stdin, stdout, stderr),
        "histogram" => cmd::histogram::run(args, stdin, stdout, stderr),
        "fortune" => cmd::fortune::run(args, stdout, stderr),
        "random" => cmd::random::run(args, stdout, stderr),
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
    fn a_reexec_names_the_tool_unless_the_image_is_it() {
        use std::path::Path;
        assert_eq!(reexec_lead(Path::new("/bin/hsrv"), "srv"), ["--child"]);
        assert_eq!(reexec_lead(Path::new("/bin/coreutils"), "srv"), ["srv", "--child"]);
        assert_eq!(reexec_lead(Path::new("/bin/hmntgen"), "srv"), ["srv", "--child"]);
    }

    #[test]
    fn the_merged_wave_has_seventy_six_tools() {
        assert_eq!(TOOLS.len(), 76);
    }

    #[test]
    fn the_images_h_prefixed_names_are_aliases() {
        assert_eq!(canonical("seq"), Some("seq"));
        assert_eq!(canonical("hseq"), Some("seq"));
        assert_eq!(canonical("hsort"), Some("sort"));
        assert_eq!(canonical("hawk"), Some("awk"));
        assert_eq!(canonical("hbasename"), Some("basename"));
        assert_eq!(canonical("hunits"), Some("units"));
        assert_eq!(canonical("hcat"), None);
        for tool in TOOLS {
            assert_eq!(canonical(&format!("h{tool}")), Some(*tool));
        }
        for (alias, tool) in IMAGE_ALIASES {
            assert!(!TOOLS.contains(alias), "{alias} is a tool of its own");
            assert!(TOOLS.contains(tool), "{tool} is not a tool");
        }
    }

    #[test]
    fn every_tool_is_dispatched() {
        for tool in TOOLS {
            let mut stdin = std::io::Cursor::new(Vec::new());
            let mut out = Vec::new();
            let mut err = Vec::new();
            // A missing operand is a usage refusal, not an unknown tool;
            // the two tree walkers are given a path that cannot be walked.
            let operands: Vec<String> =
                if matches!(*tool, "walk" | "du") { vec!["--".into()] } else { Vec::new() };
            let _ = run(tool, &operands, &mut stdin, &mut out, &mut err);
            assert!(
                !String::from_utf8_lossy(&err).contains("unknown tool"),
                "{tool} is not dispatched"
            );
        }
    }
}
