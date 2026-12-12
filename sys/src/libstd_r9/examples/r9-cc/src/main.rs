//! `r9-cc` — the out-of-band cluster guest responder.
//!
//! Opens `/dev/virtio-ports/cc` (or `--port`), serves binary `MMCC` and
//! NDJSON frames, and reopens the port after a host disconnect.

#![forbid(unsafe_code)]

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufReader, ErrorKind};
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use r9_cc::{CcDaemon, DEFAULT_CC_PORT, DEFAULT_STAGE_ROOT};

const RECONNECT_DELAY: Duration = Duration::from_millis(250);

fn usage() {
    eprintln!(
        "usage: r9-cc [--port <path>] [--stage-root <dir>]

Serves the VirtIO multiport console with binary MMCC and NDJSON framing.
  --port <path>        console port (default {DEFAULT_CC_PORT})
  --stage-root <dir>   staging root (default {DEFAULT_STAGE_ROOT})"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut port_path = String::from(DEFAULT_CC_PORT);
    let mut stage_root = PathBuf::from(DEFAULT_STAGE_ROOT);
    let mut at = 0usize;
    while at < args.len() {
        match args[at].as_str() {
            "--help" | "-h" => {
                usage();
                return ExitCode::SUCCESS;
            }
            "--version" => {
                println!("r9-cc 0.1.0");
                return ExitCode::SUCCESS;
            }
            "--port" => {
                let Some(value) = args.get(at + 1) else {
                    usage();
                    return ExitCode::FAILURE;
                };
                port_path = value.clone();
                at += 2;
            }
            "--stage-root" => {
                let Some(value) = args.get(at + 1) else {
                    usage();
                    return ExitCode::FAILURE;
                };
                stage_root = PathBuf::from(value);
                at += 2;
            }
            other if other.starts_with('-') => {
                eprintln!("r9-cc: unknown flag {other}");
                usage();
                return ExitCode::FAILURE;
            }
            other => {
                port_path = String::from(other);
                at += 1;
            }
        }
    }

    if let Err(e) = fs::create_dir_all(stage_root.join("files")) {
        eprintln!("r9-cc: create {} failed: {e}", stage_root.display());
        return ExitCode::FAILURE;
    }

    let mut daemon = CcDaemon::new(stage_root).with_port_path(port_path.clone());
    loop {
        let file = match OpenOptions::new().read(true).write(true).open(&port_path) {
            Ok(file) => file,
            Err(_) => {
                // The port may not be hot-plugged or bound yet.
                thread::sleep(RECONNECT_DELAY);
                continue;
            }
        };
        let Ok(mut writer) = file.try_clone() else {
            thread::sleep(RECONNECT_DELAY);
            continue;
        };
        let mut reader = BufReader::with_capacity(8192, file);
        match daemon.run_stream(&mut reader, &mut writer) {
            Ok(_) => thread::sleep(RECONNECT_DELAY),
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => {
                thread::sleep(RECONNECT_DELAY);
            }
            Err(e) => {
                eprintln!("r9-cc: framing error on {port_path}: {e}");
                thread::sleep(RECONNECT_DELAY);
            }
        }
    }
}
