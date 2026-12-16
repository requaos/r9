#![forbid(unsafe_code)]

//! `sam [-d] [-a] [-t samterm] [-s samname] [-r machine] [file ...]`, and,
//! run as `samterm`, the terminal.

use std::io::{self, BufReader};
use std::process::ExitCode;

const USAGE: &str = "usage: sam [-d] [-t samterm] [-s sam name] -r machine";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let invoked = args.first().map(|a| a.rsplit('/').next().unwrap_or(a)).unwrap_or("sam");
    if invoked == "samterm" {
        eprintln!("samterm: not built in this step");
        return ExitCode::from(1);
    }
    std::panic::set_hook(Box::new(|info| {
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        eprintln!("sam: panic: {msg}: ");
        if sam::host::DOWNLOADED.load(std::sync::atomic::Ordering::Relaxed) {
            eprintln!("sam: panic: {msg}: ");
        }
    }));
    let mut dflag = false;
    let mut rflag = false;
    let mut samterm: Option<String> = None;
    let mut termargs: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            i += 1;
            break;
        }
        if !a.starts_with('-') || a.len() < 2 {
            break;
        }
        let flags: Vec<char> = a[1..].chars().collect();
        let mut k = 0;
        while k < flags.len() {
            match flags[k] {
                'd' => dflag = true,
                'R' => rflag = true,
                'a' => termargs.push("-a".into()),
                c @ ('r' | 't' | 's') => {
                    let rest: String = flags[k + 1..].iter().collect();
                    let val = if !rest.is_empty() {
                        rest
                    } else {
                        i += 1;
                        match args.get(i) {
                            Some(v) => v.clone(),
                            None => {
                                eprintln!("{USAGE}");
                                return ExitCode::from(1);
                            }
                        }
                    };
                    match c {
                        'r' => {
                            // Harvey runs `rx machine sam -R`; r9's only remote
                            // authority is the mesh, and there is no mesh
                            // session client to carry sam yet.
                            eprintln!(
                                "sam: -r {val}: remote sam needs an r9 mesh session; rx and p9any are not used on r9"
                            );
                            return ExitCode::from(1);
                        }
                        't' => samterm = Some(val),
                        _ => {}
                    }
                    k = flags.len();
                    continue;
                }
                c => {
                    eprintln!("sam: unknown flag {c}");
                    eprintln!("{USAGE}");
                    return ExitCode::from(1);
                }
            }
            k += 1;
        }
        i += 1;
    }
    let files: Vec<String> = args[i..].to_vec();

    let input: Box<dyn io::Read> = Box::new(BufReader::new(io::stdin()));
    let mut s = sam::host::Sam::new(input, Box::new(io::stdout()), Box::new(io::stderr()));
    if let Some(t) = samterm {
        s.samterm = t;
    }
    if rflag && !dflag {
        // -R: the terminal is already on fd 0 and 1.
        s.startup_remote();
    } else if !dflag
        && let Err(e) = s.startup(&termargs)
    {
        eprintln!("sam: {e}");
        return ExitCode::from(1);
    }
    s.open_args(&files);
    s.run();
    if let Some(mut child) = s.term.take() {
        drop(s);
        let _ = child.wait();
    }
    ExitCode::SUCCESS
}
