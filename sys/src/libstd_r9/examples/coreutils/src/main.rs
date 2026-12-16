//! `coreutils` — Plan 9's everyday utilities, one multi-call binary.
//!
//! As `grep`, `sed`, `sort`… (the name the program was run under) it is
//! that tool; as `coreutils <tool> …` it names the tool first.  `-l`
//! lists the names it answers to.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let invoked = args.first().map(|name| basename(name)).unwrap_or("coreutils").to_string();
    let (tool, operands): (String, &[String]) = if let Some(tool) = coreutils::canonical(&invoked)
    {
        (tool.to_string(), &args[1..])
    } else {
        match args.get(1).map(String::as_str) {
            Some("-l") | Some("--list") => {
                for tool in coreutils::TOOLS {
                    println!("{tool}");
                }
                return ExitCode::SUCCESS;
            }
            Some(tool) => match coreutils::canonical(tool) {
                Some(tool) => (tool.to_string(), &args[2..]),
                None => {
                    eprintln!("coreutils: unknown tool {tool}");
                    return ExitCode::from(2);
                }
            },
            None => {
                eprintln!("usage: coreutils <tool> [argument ...]");
                eprintln!("tools: {}", coreutils::TOOLS.join(" "));
                return ExitCode::from(2);
            }
        }
    };
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    // read(1) and dd(1) read the descriptor itself: a buffer would take bytes the next process is owed.
    let raw = coreutils::RAW_STDIN.contains(&tool.as_str());
    let code = match raw.then(coreutils::text::raw_stdin).and_then(Result::ok) {
        Some(raw) => {
            let mut stdin = io::BufReader::with_capacity(1, raw);
            coreutils::run(&tool, operands, &mut stdin, &mut stdout, &mut stderr)
        }
        None => {
            let mut stdin = io::stdin().lock();
            coreutils::run(&tool, operands, &mut stdin, &mut stdout, &mut stderr)
        }
    };
    let _ = stdout.flush();
    ExitCode::from(code.clamp(0, 255) as u8)
}

fn basename(path: &str) -> &str {
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::basename;

    #[test]
    fn the_program_name_is_the_tool_name() {
        assert_eq!(basename("/bin/grep"), "grep");
        assert_eq!(basename("grep"), "grep");
        assert_eq!(basename("/bin/"), "bin");
    }
}
