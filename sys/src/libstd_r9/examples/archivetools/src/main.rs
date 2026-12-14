//! `archivetools` multi-call entry point.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let invoked = args.first().map(|name| basename(name)).unwrap_or("archivetools").to_string();
    let (tool, operands): (String, &[String]) = if let Some(tool) = archivetools::canonical(&invoked) {
        (tool.to_string(), &args[1..])
    } else {
        match args.get(1).map(String::as_str) {
            Some("-l") | Some("--list") => {
                for tool in archivetools::TOOLS {
                    println!("{tool}");
                }
                return ExitCode::SUCCESS;
            }
            Some(tool) => match archivetools::canonical(tool) {
                Some(tool) => (tool.to_string(), &args[2..]),
                None => {
                    eprintln!("archivetools: unknown tool {tool}");
                    return ExitCode::from(2);
                }
            },
            None => {
                eprintln!("usage: archivetools <tool> [argument ...]");
                eprintln!("tools: {}", archivetools::TOOLS.join(" "));
                return ExitCode::from(2);
            }
        }
    };
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let code = archivetools::run(&tool, operands, &mut stdin, &mut stdout, &mut stderr);
    let _ = stdout.flush();
    ExitCode::from(code.clamp(0, 255))
}

fn basename(path: &str) -> &str {
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::basename;

    #[test]
    fn the_program_name_is_the_tool_name() {
        assert_eq!(basename("/bin/gzip"), "gzip");
        assert_eq!(basename("vacfs"), "vacfs");
    }

    #[test]
    fn the_images_h_prefixed_names_are_aliases() {
        assert_eq!(archivetools::canonical("tar"), Some("tar"));
        assert_eq!(archivetools::canonical("htar"), Some("tar"));
        assert_eq!(archivetools::canonical("hvacfs"), Some("vacfs"));
        assert_eq!(archivetools::canonical("hmk"), None);
        for tool in archivetools::TOOLS {
            assert_eq!(archivetools::canonical(&format!("h{tool}")), Some(*tool));
        }
    }
}
