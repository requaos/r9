//! `coreutils2` — run as a tool's name, or name the tool first.

#![forbid(unsafe_code)]

use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let invoked = args.first().map(|name| basename(name)).unwrap_or("coreutils2").to_string();
    let (tool, operands): (String, &[String]) = if coreutils2::TOOLS.contains(&invoked.as_str()) {
        (invoked, &args[1..])
    } else {
        match args.get(1).map(String::as_str) {
            Some("-l") | Some("--list") => {
                for tool in coreutils2::TOOLS {
                    println!("{tool}");
                }
                return ExitCode::SUCCESS;
            }
            Some(tool) if coreutils2::TOOLS.contains(&tool) => (tool.to_string(), &args[2..]),
            Some(other) => {
                eprintln!("coreutils2: unknown tool {other}");
                return ExitCode::from(2);
            }
            None => {
                eprintln!("usage: coreutils2 <tool> [argument ...]");
                eprintln!("tools: {}", coreutils2::TOOLS.join(" "));
                return ExitCode::from(2);
            }
        }
    };
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let code = coreutils2::run(&tool, operands, &mut stdin, &mut stdout, &mut stderr);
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
        assert_eq!(basename("/bin/awk"), "awk");
        assert_eq!(basename("awk"), "awk");
        assert_eq!(basename("/bin/"), "bin");
    }
}
