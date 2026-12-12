//! `upas-tools` — Plan 9 `upas` mail transport, queueing, retrieval and
//! filtering tools, one multi-call binary.
//!
//! As `send`, `smtp`, `nedmail`, … (the name the program was run under) it
//! is that tool; as `upas-tools <tool> …` it names the tool first.  `-l`
//! lists the names it answers to.

#![forbid(unsafe_code)]

use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let invoked = args.first().map(|name| basename(name)).unwrap_or("upas-tools").to_string();
    let (tool, operands): (String, &[String]) = if upas_tools::TOOLS.contains(&invoked.as_str()) {
        (invoked, &args[1..])
    } else {
        match args.get(1).map(String::as_str) {
            Some("-l") | Some("--list") => {
                for tool in upas_tools::TOOLS {
                    println!("{tool}");
                }
                return ExitCode::SUCCESS;
            }
            Some(tool) if upas_tools::TOOLS.contains(&tool) => (tool.to_string(), &args[2..]),
            Some(other) => {
                eprintln!("upas-tools: unknown tool {other}");
                return ExitCode::from(2);
            }
            None => {
                eprintln!("usage: upas-tools <tool> [argument ...]");
                eprintln!("tools: {}", upas_tools::TOOLS.join(" "));
                return ExitCode::from(2);
            }
        }
    };
    let code = upas_tools::run(&tool, operands);
    let _ = io::stdout().flush();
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
        assert_eq!(basename("/bin/upas/send"), "send");
        assert_eq!(basename("nedmail"), "nedmail");
        assert_eq!(basename("/bin/"), "bin");
    }
}
