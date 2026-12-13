//! `auxtools` — Plan 9 auth, aux and USB system helpers, one multi-call
//! binary.
//!
//! As `cron`, `secstore`, `usbd`, … (the name the program was run under) it
//! is that tool; as `auxtools <tool> …` it names the tool first.  `-l`
//! lists the names it answers to.

#![forbid(unsafe_code)]

use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let invoked = args.first().map(|name| basename(name)).unwrap_or("auxtools").to_string();
    let (tool, operands): (String, &[String]) = if let Some(tool) = auxtools::canonical(&invoked) {
        (tool.to_string(), &args[1..])
    } else {
        match args.get(1).map(String::as_str) {
            Some("-l") | Some("--list") => {
                for tool in auxtools::TOOLS {
                    println!("{tool}");
                }
                return ExitCode::SUCCESS;
            }
            Some(tool) => match auxtools::canonical(tool) {
                Some(tool) => (tool.to_string(), &args[2..]),
                None => {
                    eprintln!("auxtools: unknown tool {tool}");
                    return ExitCode::from(2);
                }
            },
            None => {
                eprintln!("usage: auxtools <tool> [argument ...]");
                eprintln!("tools: {}", auxtools::TOOLS.join(" "));
                return ExitCode::from(2);
            }
        }
    };
    let code = auxtools::run(&tool, operands);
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
        assert_eq!(basename("/bin/aux/usbd"), "usbd");
        assert_eq!(basename("cron"), "cron");
        assert_eq!(basename("/bin/"), "bin");
    }
}
