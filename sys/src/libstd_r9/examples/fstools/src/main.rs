//! `fstools` multi-call entry point.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let invoked = args.first().map(|name| basename(name)).unwrap_or("fstools").to_string();
    let (tool, operands): (String, &[String]) = if let Some(tool) = fstools::canonical(&invoked) {
        (tool.to_string(), &args[1..])
    } else {
        match args.get(1).map(String::as_str) {
            Some("-l") | Some("--list") => {
                for tool in fstools::TOOLS {
                    println!("{tool}");
                }
                return ExitCode::SUCCESS;
            }
            Some(tool) => match fstools::canonical(tool) {
                Some(tool) => (tool.to_string(), &args[2..]),
                None => {
                    eprintln!("fstools: unknown tool {tool}");
                    return ExitCode::from(2);
                }
            },
            None => {
                eprintln!("usage: fstools <tool> [argument ...]");
                eprintln!("tools: {}", fstools::TOOLS.join(" "));
                return ExitCode::from(2);
            }
        }
    };
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let code = fstools::run(&tool, operands, &mut stdin, &mut stdout, &mut stderr);
    let _ = stdout.flush();
    ExitCode::from(code.clamp(0, 255))
}

fn basename(path: &str) -> &str {
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path)
}
