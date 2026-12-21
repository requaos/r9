//! `games` — Plan 9's games, one multi-call binary.
//!
//! As `4s`, `life`… (the name the program was run under) it is that game;
//! as `games <tool> …` it names the tool first.  `-l` lists the names.

#![forbid(unsafe_code)]

use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let invoked = args.first().map(|name| basename(name)).unwrap_or("games").to_string();
    let (tool, operands): (String, &[String]) = if games::TOOLS.contains(&invoked.as_str()) {
        (invoked, &args[1..])
    } else {
        match args.get(1).map(String::as_str) {
            Some("-l") | Some("--list") => {
                for tool in games::TOOLS {
                    println!("{tool}");
                }
                return ExitCode::SUCCESS;
            }
            Some(tool) if games::TOOLS.contains(&tool) => (tool.to_string(), &args[2..]),
            Some(other) => {
                eprintln!("games: unknown tool {other}");
                return ExitCode::from(2);
            }
            None => {
                eprintln!("usage: games <tool> [argument ...]");
                eprintln!("tools: {}", games::TOOLS.join(" "));
                return ExitCode::from(2);
            }
        }
    };
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let code = games::tools::run(&tool, operands, &mut stdin, &mut stdout, &mut stderr);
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
        assert_eq!(basename("/bin/games/4s"), "4s");
        assert_eq!(basename("/bin/games/sudoku"), "sudoku");
        assert_eq!(basename("life"), "life");
        assert_eq!(basename("/bin/games/"), "games");
    }
}
