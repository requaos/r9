//! `nettools` — one multi-call binary for Plan 9's networking, IP, NDB and
//! web userland.  Run as `hget …` it is `hget`; run as `nettools hget …`
//! it is the same; `-l` lists every name it answers to.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let invoked = args.first().map(|name| basename(name)).unwrap_or("nettools").to_string();
    let (tool, operands): (String, &[String]) = if let Some(tool) = nettools::canonical(&invoked)
    {
        (tool.to_string(), &args[1..])
    } else {
        match args.get(1).map(String::as_str) {
            Some("-l") | Some("--list") => {
                for tool in nettools::TOOLS {
                    println!("{tool}");
                }
                return ExitCode::SUCCESS;
            }
            Some("ip") | Some("ndb") | Some("remote") | Some("web") if args.get(2).map(String::as_str) == Some("-l") => {
                if let Some(tools) = nettools::family(args[1].as_str()) {
                    for tool in tools {
                        println!("{tool}");
                    }
                    return ExitCode::SUCCESS;
                }
                return ExitCode::from(2);
            }
            Some(tool) => match nettools::canonical(tool) {
                Some(tool) => (tool.to_string(), &args[2..]),
                None => {
                    eprintln!("nettools: unknown tool {tool}");
                    return ExitCode::from(2);
                }
            },
            None => {
                eprintln!("usage: nettools <tool> [argument ...]");
                eprintln!("tools: {}", nettools::TOOLS.join(" "));
                return ExitCode::from(2);
            }
        }
    };
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let code = nettools::run(&tool, operands, &mut stdin, &mut stdout, &mut stderr);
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
        assert_eq!(basename("/bin/hget"), "hget");
        assert_eq!(basename("hget"), "hget");
        assert_eq!(basename("/bin/"), "bin");
    }
}
