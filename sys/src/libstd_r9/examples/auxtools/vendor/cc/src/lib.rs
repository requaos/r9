//! A `cc` build-script shim for r9.
//!
//! `blake3` names `cc` unconditionally, and `crypto` already selects every
//! pure-Rust backend, so no C is compiled.  Answering "no compiler" keeps
//! that choice explicit and leaves `libc` out of the graph; an attempted C
//! build fails loudly rather than silently producing an empty archive.

use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};

/// The failure of a compiler probe.
#[derive(Debug)]
pub struct Error {
    message: String,
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// The compiler a build would use.
#[derive(Clone, Debug)]
pub struct Tool {
    path: PathBuf,
}

impl Tool {
    /// The compiler's path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// A build invocation.
#[derive(Debug)]
pub struct Build {
    tool: Tool,
}

impl Build {
    /// A build with no C compiler.
    pub fn new() -> Self {
        Self { tool: Tool { path: PathBuf::from("cc") } }
    }

    /// Record a compiler flag.
    pub fn flag(&mut self, _flag: impl AsRef<OsStr>) -> &mut Self {
        self
    }

    /// Record a source file.
    pub fn file<P: AsRef<Path>>(&mut self, _path: P) -> &mut Self {
        self
    }

    /// Record a flag if it is supported.
    pub fn flag_if_supported(&mut self, _flag: impl AsRef<OsStr>) -> &mut Self {
        self
    }

    /// The compiler for this build.
    pub fn get_compiler(&self) -> Tool {
        self.tool.clone()
    }

    /// The compiler for this build, if one is configured.
    pub fn try_get_compiler(&self) -> Result<Tool, Error> {
        Ok(self.tool.clone())
    }

    /// Whether a flag is supported; r9 has no C toolchain.
    pub fn is_flag_supported(&self, _flag: impl AsRef<OsStr>) -> Result<bool, Error> {
        Err(Error { message: String::from("no C compiler for r9") })
    }

    /// Control environment-change rebuilds.
    pub fn emit_rerun_if_env_changed(&mut self, _emit: bool) -> &mut Self {
        self
    }

    /// Compile and archive the recorded sources.
    pub fn compile(&self, output: &str) {
        panic!("cc shim: refusing to compile C for r9 ({output})");
    }
}
