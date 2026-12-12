//! The core wire and CLI stubs, and the tools whose host form is a filter.
//!
//! `cfs`, `cifs`, `aquarela`, `cwfs`, `fscfs`, `ramcfs`, `ratfs`, `srvold9p`,
//! `9nfs` and `nfs` are network or cache file systems whose protocols need
//! services r9 has not ported here (SMB, NFS, AFS, the old 9P2000 server).
//! They are listed, documented and refused by name rather than shipped as
//! silent shells.  `cdfs` is a real reader: it serves ISO images through
//! `9660srv`.

use std::io::{Read, Write};

/// Why a tool is not a filesystem here.
pub fn not_ported(tool: &str) -> String {
    format!(
        "{tool}: not ported in this wave: its wire protocol needs a service outside this crate"
    )
}

/// `pipefile` — pass standard input through a command and its output back.
pub fn pipefile(
    command: &str,
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    let mut input = Vec::new();
    stdin.read_to_end(&mut input).map_err(|error| format!("pipefile: {error}"))?;
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let mut child = std::process::Command::new(&shell)
        .arg("-c")
        .arg(command)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| format!("pipefile: {error}"))?;
    child
        .stdin
        .take()
        .ok_or("pipefile: no stdin")?
        .write_all(&input)
        .map_err(|error| format!("pipefile: {error}"))?;
    let output = child.wait_with_output().map_err(|error| format!("pipefile: {error}"))?;
    if !output.status.success() {
        return Err(format!("pipefile: {command} exited {}", output.status));
    }
    stdout.write_all(&output.stdout).map_err(|error| format!("pipefile: {error}"))
}
