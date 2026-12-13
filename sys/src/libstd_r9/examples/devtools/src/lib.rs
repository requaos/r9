//! `devtools` — Harvey's development, build, language, debugging and
//! profiling tools in one multi-call binary.
//!
//! As `mk`, `yacc`, `lex`, `nm`, `acid`… (the name the program was run
//! under) it is that tool; as `devtools <tool> …` it names the tool first.
//! `-l` lists the names it answers to.
//!
//! Every object reader understands both r9's native ELF64 and classic
//! Plan 9 `a.out`, and every tool is safe Rust: no `unsafe`, no libc and
//! no C dependency.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

pub mod build;
pub mod debug;
pub mod obj;
pub mod util;

/// Every name the binary answers to, in the order `-l` prints them.
pub const TOOLS: &[&str] = &[
    "cpp", "mk", "yacc", "lex", "cb", "calls", "ar", "nm", "size", "strip", "hoc", "ratrace",
    "iostats", "snap", "acid", "db", "prof", "tprof", "kprof", "ktrace", "trace", "rdbfs", "spin",
    "git",
];

/// The tool `name` runs: itself, or an image's `h<tool>` name.
pub fn canonical(name: &str) -> Option<&str> {
    if TOOLS.contains(&name) {
        return Some(name);
    }
    name.strip_prefix('h').filter(|tool| TOOLS.contains(tool))
}

/// Run `tool` with `args`, writing to the standard streams.  The exit
/// status is the tool's, clamped to what a process can return.
pub fn run(tool: &str, args: &[String]) -> i32 {
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    let code = run_with(tool, args, &mut out, &mut err);
    let _ = std::io::Write::flush(&mut out);
    code
}

/// Run `tool` against explicit streams: the seam every host test uses.
pub fn run_with(
    tool: &str,
    args: &[String],
    out: &mut dyn std::io::Write,
    err: &mut dyn std::io::Write,
) -> i32 {
    match tool {
        "cpp" => build::cpp::main(args, out, err),
        "mk" => build::mk::main(args, out, err),
        "yacc" => build::yacc::main(args, out, err),
        "lex" => build::lexgen::main(args, out, err),
        "cb" => build::cb::main(args, out, err),
        "calls" => build::calls::main(args, out, err),
        "ar" => obj::ar::main(args, out, err),
        "nm" => obj::nm::main(args, out, err),
        "size" => obj::size::main(args, out, err),
        "strip" => obj::strip::main(args, out, err),
        "hoc" => debug::hoc::main(args, out, err),
        "ratrace" => debug::ratrace::main(args, out, err),
        "iostats" => debug::iostats::main(args, out, err),
        "snap" => debug::snap::main(args, out, err),
        "acid" => debug::acid::main(args, out, err, false),
        "db" => debug::acid::main(args, out, err, true),
        "prof" => debug::prof::prof_main(args, out, err),
        "tprof" => debug::prof::tprof_main(args, out, err),
        "kprof" => debug::prof::kprof_main(args, out, err),
        "ktrace" => debug::prof::ktrace_main(args, out, err),
        "trace" => debug::prof::trace_main(args, out, err),
        "rdbfs" => debug::prof::rdbfs_main(args, out, err),
        "spin" => debug::spin::main(args, out, err),
        "git" => debug::git::main(args, out, err),
        other => {
            let _ = writeln!(err, "devtools: unknown tool {other}");
            2
        }
    }
}

pub use std::io::Write as _;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_images_h_prefixed_names_are_aliases() {
        assert_eq!(canonical("nm"), Some("nm"));
        assert_eq!(canonical("hnm"), Some("nm"));
        assert_eq!(canonical("hacid"), Some("acid"));
        assert_eq!(canonical("hhead"), None);
        for tool in TOOLS {
            assert_eq!(canonical(&format!("h{tool}")), Some(*tool));
        }
    }
}
