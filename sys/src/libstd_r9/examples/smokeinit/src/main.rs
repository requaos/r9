//! `/init` for the aarch64 smoke image: the process's own entry, its
//! streams and its exit; the harness is `smokeinit::run`.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

#[cfg(target_os = "r9")]
use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    #[cfg(target_os = "r9")]
    {
        let mut out = std::io::stdout().lock();
        match smokeinit::run(&mut out) {
            Ok(()) => {
                let _ = out.flush();
                ExitCode::SUCCESS
            }
            Err(failure) => {
                let _ = out.flush();
                std::os::r9::exit(failure.status().as_bytes())
            }
        }
    }
    #[cfg(not(target_os = "r9"))]
    {
        println!("smokeinit: the r9 smoke initrd's /init; host builds run its tests");
        ExitCode::SUCCESS
    }
}
