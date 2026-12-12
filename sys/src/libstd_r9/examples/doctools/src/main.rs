//! `doctools` — Plan 9's typesetting and document utilities, one binary.
//!
//! As `troff`, `tcs`… (the name the program was run under) it is that
//! tool; as `doctools <tool> …` it names the tool first.  `-l` lists the
//! names.

#![forbid(unsafe_code)]

use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let invoked = args.first().map(|name| basename(name)).unwrap_or("doctools").to_string();
    let (tool, operands): (String, &[String]) = if doctools::TOOLS.contains(&invoked.as_str()) {
        (invoked, &args[1..])
    } else {
        match args.get(1).map(String::as_str) {
            Some("-l") | Some("--list") => {
                for tool in doctools::TOOLS {
                    println!("{tool}");
                }
                return ExitCode::SUCCESS;
            }
            Some(tool) if doctools::TOOLS.contains(&tool) => (tool.to_string(), &args[2..]),
            Some(other) => {
                eprintln!("doctools: unknown tool {other}");
                return ExitCode::from(2);
            }
            None => {
                eprintln!("usage: doctools <tool> [argument ...]");
                eprintln!("tools: {}", doctools::TOOLS.join(" "));
                return ExitCode::from(2);
            }
        }
    };
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let code = doctools::tools::run(&tool, operands, &mut stdin, &mut stdout, &mut stderr);
    let _ = stdout.flush();
    ExitCode::from(code)
}

fn basename(path: &str) -> &str {
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::basename;

    #[test]
    fn the_program_name_is_the_tool_name() {
        assert_eq!(basename("/bin/troff"), "troff");
        assert_eq!(basename("tcs"), "tcs");
        assert_eq!(basename("/bin/doctools/"), "doctools");
    }
}
