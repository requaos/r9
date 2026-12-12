#![forbid(unsafe_code)]

use std::io::Read;
use std::process::ExitCode;

use sam::SamState;

const USAGE: &str = "\
usage: sam -d [file...]           read commands from stdin (pipe mode)
       sam -c <script> [file...]  run one script
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(output) => {
            print!("{output}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("sam: {message}");
            ExitCode::from(1)
        }
    }
}

fn run(args: &[String]) -> Result<String, String> {
    let mut files = Vec::new();
    let mut script: Option<String> = None;
    let mut pipe = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-d" => {
                pipe = true;
                index += 1;
            }
            "-c" => {
                let value = args.get(index + 1).ok_or_else(|| "-c needs a script".to_owned())?;
                script = Some(value.clone());
                index += 2;
            }
            "--help" | "-h" => return Err(USAGE.trim_end().to_owned()),
            other if other.starts_with('-') => {
                return Err(format!("unknown option '{other}'\n{USAGE}"));
            }
            other => {
                files.push(other.to_owned());
                index += 1;
            }
        }
    }

    if script.is_none() && !pipe {
        return Err(USAGE.trim_end().to_owned());
    }
    let script = match script {
        Some(script) => script,
        None => {
            let mut buffer = String::new();
            std::io::stdin()
                .read_to_string(&mut buffer)
                .map_err(|e| format!("read stdin: {e}"))?;
            buffer
        }
    };

    let mut state = SamState::new();
    if files.is_empty() {
        state.open(None, "");
    } else {
        for file in &files {
            state.open_file(file).map_err(|e| e.to_string())?;
        }
    }
    state.run(&script).map_err(|e| e.to_string())?;
    Ok(state.take_output())
}
