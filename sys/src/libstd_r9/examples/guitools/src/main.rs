//! `guitools` — Plan 9's image codecs and graphical tools, one binary.
//!
//! As `png`, `vt`… (the name the program was run under) it is that tool;
//! as `guitools <tool> …` it names the tool first.  `-l` lists the names.

#![forbid(unsafe_code)]

use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let invoked = args.first().map(|name| basename(name)).unwrap_or("guitools").to_string();
    let (tool, operands): (String, &[String]) = if let Some(tool) = guitools::canonical(&invoked)
    {
        (tool.to_string(), &args[1..])
    } else {
        match args.get(1).map(String::as_str) {
            Some("-l") | Some("--list") => {
                for tool in guitools::TOOLS {
                    println!("{tool}");
                }
                return ExitCode::SUCCESS;
            }
            Some(tool) => match guitools::canonical(tool) {
                Some(tool) => (tool.to_string(), &args[2..]),
                None => {
                    eprintln!("guitools: unknown tool {tool}");
                    return ExitCode::from(2);
                }
            },
            None => {
                eprintln!("usage: guitools <tool> [argument ...]");
                eprintln!("tools: {}", guitools::TOOLS.join(" "));
                return ExitCode::from(2);
            }
        }
    };
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let code = guitools::tools::run(&tool, operands, &mut stdin, &mut stdout, &mut stderr);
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
        assert_eq!(basename("/bin/png"), "png");
        assert_eq!(basename("vt"), "vt");
        assert_eq!(basename("/bin/guitools/"), "guitools");
    }
}
