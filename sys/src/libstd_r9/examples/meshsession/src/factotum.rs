//! Factotum RPC line I/O and the canonical segmented RPC adapter.
//!
//! The canonical Factotum protocol is `r9-identity-transport`'s bounded
//! segmented RPC (`start proto=noise_ik role=... profile=...`, `part `,
//! `ok part `, `read`). This module owns only the line transport over the
//! `/mnt/factotum/rpc` file.

#![forbid(unsafe_code)]

use std::io::{Read, Write};

use r9_identity_transport::MAX_RPC;

/// One rpc exchange: a request line and factotum's bounded reply.
pub trait RpcLine {
    fn rpc(&mut self, line: &[u8]) -> Result<Vec<u8>, String>;
}

impl<T: RpcLine + ?Sized> RpcLine for Box<T> {
    fn rpc(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
        (**self).rpc(line)
    }
}

/// The rpc file: each request one write, each reply one read of at most 4096
/// bytes.
pub struct FileRpc<F: Read + Write> {
    file: F,
}

impl<F: Read + Write> FileRpc<F> {
    pub fn new(file: F) -> Self {
        Self { file }
    }
}

impl FileRpc<std::fs::File> {
    /// Open the rpc file at `path`.
    pub fn open(path: &str) -> Result<Self, String> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| format!("{path}: {e}"))?;
        Ok(Self { file })
    }
}

impl<F: Read + Write> RpcLine for FileRpc<F> {
    fn rpc(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
        if line.len() > MAX_RPC || line.len() >= MAX_RPC {
            return Err("factotum rpc request too long".into());
        }
        self.file.write_all(line).map_err(|e| format!("factotum rpc write: {e}"))?;
        let mut buf = vec![0u8; MAX_RPC];
        let n = self.file.read(&mut buf).map_err(|e| format!("factotum rpc read: {e}"))?;
        buf.truncate(n);
        Ok(buf)
    }
}

/// Wrap one `RpcLine` as the canonical segmented RPC transport. The closure
/// performs one atomic write and one bounded read.
pub fn line_rpc<R: RpcLine>(
    mut rpc: R,
    io_limit: usize,
) -> Result<r9_identity_transport::Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>>, &'static str>
{
    r9_identity_transport::Rpc::new(move |line: &[u8]| rpc.rpc(line), io_limit)
}
