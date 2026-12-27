//! `r9-cc` — the pure-Rust out-of-band cluster guest responder (Phase M.1).
//!
//! The daemon speaks two framings on `/dev/virtio-ports/cc`: binary `MMCC`
//! packets (`0x4D`) for minimega host bridges and single-line NDJSON
//! (`0x7B`) for `cargo xtask` socket gates.  [`proto`] owns both codecs,
//! [`fs_stage`] the path jail, [`runner`] the `/bin/rc` execution engine and
//! [`CcDaemon`] the request dispatcher.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

pub mod fs_stage;
pub mod native;
pub mod proto;
pub mod ron;
pub mod ron_gob;
pub mod runner;
pub mod sha256;

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use fs_stage::StageError;
use proto::{CcRequest, CcResponse, WireFormat, read_next_request, write_response};
use runner::{CmdExecutor, CommandExecutor, Runner};

/// The default multiport console path.
pub const DEFAULT_CC_PORT: &str = "/dev/virtio-ports/cc";
/// The default staging root.
pub const DEFAULT_STAGE_ROOT: &str = "/tmp/miniccc";

/// One daemon instance: a stage root, one executor and the request handler.
pub struct CcDaemon<E: CmdExecutor> {
    stage_root: PathBuf,
    runner: Runner<E>,
    sysname: String,
    port_path: String,
}

impl CcDaemon<CommandExecutor> {
    pub fn new(stage_root: PathBuf) -> Self {
        Self::with_executor(stage_root, CommandExecutor)
    }
}

impl<E: CmdExecutor> CcDaemon<E> {
    pub fn with_executor(stage_root: PathBuf, executor: E) -> Self {
        let runner = Runner::with_executor(stage_root.clone(), executor);
        Self {
            stage_root,
            runner,
            sysname: read_sysname(),
            port_path: String::from(DEFAULT_CC_PORT),
        }
    }

    /// Pin the sysname the `ping` reply carries (host tests).
    pub fn with_sysname(mut self, sysname: impl Into<String>) -> Self {
        self.sysname = sysname.into();
        self
    }

    /// Pin the port path the `status` reply carries.
    pub fn with_port_path(mut self, path: impl Into<String>) -> Self {
        self.port_path = path.into();
        self
    }

    pub fn stage_root(&self) -> &PathBuf {
        &self.stage_root
    }

    pub fn runner(&self) -> &Runner<E> {
        &self.runner
    }

    pub fn runner_mut(&mut self) -> &mut Runner<E> {
        &mut self.runner
    }

    /// Dispatch one request.
    pub fn handle(&mut self, req: CcRequest) -> CcResponse {
        match req {
            CcRequest::Ping { id } => {
                let text = format!("PONG {} {}\n", std::env::consts::ARCH, self.sysname);
                CcResponse::ok(id, text.into_bytes())
            }
            CcRequest::Exec { id, cmd, background } => {
                self.runner.handle_exec(id, &cmd, background)
            }
            CcRequest::FilePut { id, path, mode, data, allow_testbed_abs } => {
                let _ = mode;
                match fs_stage::stage_request(&self.stage_root, &path, &data, allow_testbed_abs) {
                    Ok(dest) => CcResponse::ok(id, format!("{}\n", dest.display()).into_bytes()),
                    Err(StageError::UnsafePath) => CcResponse::error(
                        id,
                        "Eperm: rejected path traversal outside the staging root",
                    ),
                    Err(StageError::Io(e)) => {
                        CcResponse::error(id, format!("staging {path} failed: {e}"))
                    }
                }
            }
            CcRequest::FileGet { id, path } => match read_guest_file(&path) {
                Ok(bytes) => CcResponse::ok(id, bytes),
                Err(e) => CcResponse::error(id, format!("read {path} failed: {e}")),
            },
            CcRequest::Kill { id, pid } => kill_plan9_proc(id, pid),
            CcRequest::Status { id } => {
                let text = format!(
                    "r9-cc version=0.1.0 arch={} port={} stage_root={}\n",
                    std::env::consts::ARCH,
                    self.port_path,
                    self.stage_root.display()
                );
                CcResponse::ok(id, text.into_bytes())
            }
        }
    }

    /// Serve frames until EOF or a framing error; the return is the handled
    /// frame count.
    pub fn run_stream<R: BufRead, W: Write>(
        &mut self,
        reader: &mut R,
        writer: &mut W,
    ) -> io::Result<usize> {
        let mut handled = 0;
        loop {
            let (format, request) = match read_next_request(reader) {
                Ok(frame) => frame,
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(handled),
                Err(e) => return Err(e),
            };
            let response = self.handle(request);
            write_response(writer, format, &response)?;
            handled += 1;
        }
    }

    /// Serve a borrowed slice; host tests drive interleaved streams here.
    pub fn serve_bytes(&mut self, input: &[u8]) -> io::Result<(usize, Vec<u8>)> {
        let mut reader = io::BufReader::new(input);
        let mut out = Vec::new();
        let handled = self.run_stream(&mut reader, &mut out)?;
        Ok((handled, out))
    }
}

fn read_guest_file(path: &str) -> io::Result<Vec<u8>> {
    if path.is_empty() || path.as_bytes().contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid guest path"));
    }
    fs::read(path)
}

/// Plan 9 native termination: write `"kill"` to `/proc/<pid>/note`.
fn kill_plan9_proc(id: u64, pid: u32) -> CcResponse {
    let note_path = format!("/proc/{pid}/note");
    match fs::write(&note_path, b"kill") {
        Ok(()) => CcResponse::ok(id, format!("killed {pid}\n").into_bytes()),
        Err(e) => CcResponse::error(id, format!("write {note_path} failed: {e}")),
    }
}

fn read_sysname() -> String {
    fs::read_to_string("/dev/sysname")
        .map(|name| name.trim().to_owned())
        .ok()
        .filter(|name| !name.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|name| !name.is_empty()))
        .unwrap_or_else(|| String::from("r9-node"))
}

/// The wire format a response used (re-exported for callers that log frames).
pub fn format_label(format: WireFormat) -> &'static str {
    match format {
        WireFormat::BinaryMmcc => "mmcc",
        WireFormat::Ndjson => "ndjson",
    }
}
