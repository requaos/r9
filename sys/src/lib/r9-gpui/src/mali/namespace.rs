//! Safe userland transport for the kernel's native `#G/mali` namespace.
//!
//! [`NamespaceMaliDevice`] speaks the context text protocol on
//! `ctl`/`cmd`/`blob`/`fence`/`stats`, reads the live `display/mode`
//! geometry, and presents through `display/present`. Host tests inject a
//! [`MaliNamespaceIo`] implementation; on r9 the real files live in
//! [`StdMaliIo`]. Blobs are accessed through the namespace's `blob` text
//! protocol (`alloc`/`free`/`write`/`read` with hex data).
//!
//! Production Mali display remains fail-closed: opening requires a readable
//! `display/mode` line plus a present node, and construction requires a bound
//! render context. The `#G/mali` protocol exposes no display-release fence, so
//! [`MaliDevice::wait_display_release`] fails closed with an explicit error:
//! GPU completion fences alone cannot prove scanout release. Because no
//! production `MaliDisplayBackend` with release fences is published yet, the
//! live namespace rejects `display/mode`, so [`NamespaceMaliDevice::open`] and
//! the window factory return unavailable instead of pretending to present,
//! and Mali presentation remains disabled until that backend exists. Mock I/O
//! in tests is protocol-contract evidence only, never hardware proof.

use std::collections::HashMap;
use std::io;
#[cfg(target_os = "r9")]
use std::path::{Path, PathBuf};

use crate::presenter::PresenterError;

use super::pipeline::{MALI_JOB_HEADER_WORDS, MALI_JOB_MAGIC};
use super::presenter::{MaliBo, MaliDevice, MaliDeviceInfo, MaliStats, MaliSubmit};

const MODE_MAX: usize = 256;
const CTL_MAX: usize = 512;
const REPLY_MAX: usize = 4096;
const STATS_MAX: usize = 2048;
const BLOB_CHUNK_BYTES: usize = 2048;
const MAX_COMMAND_BYTES: usize = 64 * 1024;
const MAX_DISPLAY_DIM: u32 = 16_384;

/// The file operations the namespace transport needs.
pub trait MaliNamespaceIo {
    /// Read the whole `display/mode` line (`mode WxH@Hz`).
    fn read_mode(&mut self, out: &mut [u8]) -> io::Result<usize>;
    /// Read the context `ctl` status line.
    fn read_ctl(&mut self, out: &mut [u8]) -> io::Result<usize>;
    fn write_ctl(&mut self, data: &[u8]) -> io::Result<()>;
    fn write_cmd(&mut self, data: &[u8]) -> io::Result<()>;
    fn write_blob(&mut self, data: &[u8]) -> io::Result<()>;
    fn read_blob(&mut self, out: &mut [u8]) -> io::Result<usize>;
    fn write_fence(&mut self, data: &[u8]) -> io::Result<()>;
    fn read_fence(&mut self, out: &mut [u8]) -> io::Result<usize>;
    fn read_stats(&mut self, out: &mut [u8]) -> io::Result<usize>;
    fn write_present(&mut self, data: &[u8]) -> io::Result<()>;
}

/// The real r9 file-backed `#G/mali` I/O.
#[cfg(target_os = "r9")]
pub struct StdMaliIo {
    _clone: std::fs::File,
    ctl: std::fs::File,
    cmd: std::fs::File,
    blob: std::fs::File,
    fence: std::fs::File,
    fence_path: PathBuf,
    stats_path: PathBuf,
    mode_text: Vec<u8>,
    ctl_text: Vec<u8>,
    present: std::fs::File,
}

#[cfg(target_os = "r9")]
fn read_text_from<R: std::io::Read>(mut reader: R, max: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = [0u8; 256];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() > max {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "mali: overlong namespace text",
            ));
        }
    }
    Ok(out)
}

#[cfg(target_os = "r9")]
fn parse_clone_id(text: &[u8]) -> io::Result<u32> {
    let text = core::str::from_utf8(text)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "mali: clone id is not text"))?;
    let token = text
        .split_ascii_whitespace()
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "mali: empty clone id"))?;
    let id: u32 = token
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "mali: bad clone id"))?;
    if id == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "mali: zero clone id"));
    }
    Ok(id)
}

#[cfg(target_os = "r9")]
impl StdMaliIo {
    pub fn open(prefix: &Path) -> io::Result<Self> {
        use std::fs::OpenOptions;
        let mali = prefix.join("mali");
        let clone = OpenOptions::new().read(true).write(true).open(mali.join("clone"))?;
        let ctx_id = parse_clone_id(&read_text_from(&clone, 64)?)?;
        let ctx = mali.join(ctx_id.to_string());
        let ctl = OpenOptions::new().read(true).write(true).open(ctx.join("ctl"))?;
        let cmd = OpenOptions::new().write(true).open(ctx.join("cmd"))?;
        let blob = OpenOptions::new().read(true).write(true).open(ctx.join("blob"))?;
        let fence = OpenOptions::new().read(true).write(true).open(ctx.join("fence"))?;
        let fence_path = ctx.join("fence");
        let stats_path = ctx.join("stats");
        OpenOptions::new().read(true).open(&stats_path)?;
        let display = mali.join("display");
        let mode_text =
            read_text_from(OpenOptions::new().read(true).open(display.join("mode"))?, MODE_MAX)?;
        let present = OpenOptions::new().write(true).open(display.join("present"))?;
        let ctl_text =
            read_text_from(OpenOptions::new().read(true).open(ctx.join("ctl"))?, CTL_MAX)?;
        Ok(Self {
            _clone: clone,
            ctl,
            cmd,
            blob,
            fence,
            fence_path,
            stats_path,
            mode_text,
            ctl_text,
            present,
        })
    }
}

#[cfg(target_os = "r9")]
fn copy_text(text: &[u8], out: &mut [u8]) -> io::Result<usize> {
    let n = out.len().min(text.len());
    out[..n].copy_from_slice(&text[..n]);
    Ok(n)
}

#[cfg(target_os = "r9")]
impl MaliNamespaceIo for StdMaliIo {
    fn read_mode(&mut self, out: &mut [u8]) -> io::Result<usize> {
        copy_text(&self.mode_text, out)
    }

    fn read_ctl(&mut self, out: &mut [u8]) -> io::Result<usize> {
        copy_text(&self.ctl_text, out)
    }

    fn write_ctl(&mut self, data: &[u8]) -> io::Result<()> {
        use std::io::Write;
        self.ctl.write_all(data)
    }

    fn write_cmd(&mut self, data: &[u8]) -> io::Result<()> {
        use std::io::Write;
        self.cmd.write_all(data)
    }

    fn write_blob(&mut self, data: &[u8]) -> io::Result<()> {
        use std::io::Write;
        self.blob.write_all(data)
    }

    fn read_blob(&mut self, out: &mut [u8]) -> io::Result<usize> {
        use std::io::Read;
        self.blob.read(out)
    }

    fn write_fence(&mut self, data: &[u8]) -> io::Result<()> {
        use std::io::Write;
        self.fence.write_all(data)
    }

    fn read_fence(&mut self, out: &mut [u8]) -> io::Result<usize> {
        use std::fs::OpenOptions;
        use std::io::Read;
        let mut file = OpenOptions::new().read(true).open(&self.fence_path)?;
        file.read(out)
    }

    fn read_stats(&mut self, out: &mut [u8]) -> io::Result<usize> {
        use std::fs::OpenOptions;
        use std::io::Read;
        let mut file = OpenOptions::new().read(true).open(&self.stats_path)?;
        file.read(out)
    }

    fn write_present(&mut self, data: &[u8]) -> io::Result<()> {
        use std::io::Write;
        self.present.write_all(data)
    }
}

struct ProtocolError(&'static str);

impl ProtocolError {
    fn new(msg: &'static str) -> Self {
        Self(msg)
    }
}

impl From<ProtocolError> for PresenterError {
    fn from(err: ProtocolError) -> Self {
        PresenterError::Io(io::Error::new(io::ErrorKind::InvalidData, err.0))
    }
}

fn parse_mode(text: &str) -> Result<MaliDeviceInfo, PresenterError> {
    let mut tokens = text.split_ascii_whitespace();
    if tokens.next() != Some("mode") {
        return Err(ProtocolError::new("mali: bad mode header").into());
    }
    let spec = tokens.next().ok_or_else(|| ProtocolError::new("mali: missing mode"))?;
    if tokens.next().is_some() {
        return Err(ProtocolError::new("mali: trailing mode argument").into());
    }
    let (width_str, rest) =
        spec.split_once('x').ok_or_else(|| ProtocolError::new("mali: bad mode geometry"))?;
    let (height_str, refresh_str) =
        rest.split_once('@').ok_or_else(|| ProtocolError::new("mali: bad mode refresh"))?;
    let width: u32 = width_str.parse().map_err(|_| ProtocolError::new("mali: bad mode width"))?;
    let height: u32 =
        height_str.parse().map_err(|_| ProtocolError::new("mali: bad mode height"))?;
    let refresh_hz: u32 =
        refresh_str.parse().map_err(|_| ProtocolError::new("mali: bad mode refresh"))?;
    if width == 0
        || height == 0
        || refresh_hz == 0
        || width > MAX_DISPLAY_DIM
        || height > MAX_DISPLAY_DIM
    {
        return Err(ProtocolError::new("mali: invalid display mode").into());
    }
    let pitch =
        width.checked_mul(4).ok_or_else(|| ProtocolError::new("mali: mode pitch overflow"))?;
    Ok(MaliDeviceInfo { width, height, pitch, refresh_hz })
}

fn next_ctl_field<'a>(
    tokens: &mut core::str::SplitAsciiWhitespace<'a>,
    key: &str,
) -> Result<&'a str, PresenterError> {
    let got = tokens.next().ok_or_else(|| ProtocolError::new("mali: short ctl line"))?;
    if got != key {
        return Err(ProtocolError::new("mali: bad ctl field").into());
    }
    tokens.next().ok_or_else(|| ProtocolError::new("mali: short ctl line").into())
}

fn parse_ctl_bound(text: &str) -> Result<bool, PresenterError> {
    let mut tokens = text.split_ascii_whitespace();
    next_ctl_field(&mut tokens, "ctx")?
        .parse::<u32>()
        .map_err(|_| ProtocolError::new("mali: bad ctl ctx"))?;
    next_ctl_field(&mut tokens, "blobs")?
        .parse::<u32>()
        .map_err(|_| ProtocolError::new("mali: bad ctl blobs"))?;
    next_ctl_field(&mut tokens, "last")?
        .parse::<u64>()
        .map_err(|_| ProtocolError::new("mali: bad ctl last"))?;
    next_ctl_field(&mut tokens, "completed")?
        .parse::<u64>()
        .map_err(|_| ProtocolError::new("mali: bad ctl completed"))?;
    let bound: u32 = next_ctl_field(&mut tokens, "bound")?
        .parse()
        .map_err(|_| ProtocolError::new("mali: bad ctl bound"))?;
    if tokens.next().is_some() {
        return Err(ProtocolError::new("mali: trailing ctl field").into());
    }
    if bound > 1 {
        return Err(ProtocolError::new("mali: bad ctl bound").into());
    }
    Ok(bound == 1)
}

fn parse_alloc_reply(
    reply: &str,
    expected_slot: u32,
    requested_size: u32,
) -> Result<MaliBo, PresenterError> {
    let mut words = reply.split_ascii_whitespace();
    let slot: u32 = words
        .next()
        .and_then(|word| word.parse().ok())
        .ok_or_else(|| ProtocolError::new("mali: bad alloc slot"))?;
    let size: u32 = words
        .next()
        .and_then(|word| word.parse().ok())
        .ok_or_else(|| ProtocolError::new("mali: bad alloc size"))?;
    if words.next().is_some() {
        return Err(ProtocolError::new("mali: trailing alloc reply").into());
    }
    if slot != expected_slot {
        return Err(ProtocolError::new("mali: alloc slot mismatch").into());
    }
    if size == 0 || size < requested_size {
        return Err(ProtocolError::new("mali: invalid alloc size").into());
    }
    Ok(MaliBo { id: slot, size })
}

fn parse_fence_status(line: &str) -> Result<u64, PresenterError> {
    let mut words = line.split_ascii_whitespace();
    let completed: u64 = words
        .next()
        .and_then(|word| word.parse().ok())
        .ok_or_else(|| ProtocolError::new("mali: bad fence completed"))?;
    let last: u64 = words
        .next()
        .and_then(|word| word.parse().ok())
        .ok_or_else(|| ProtocolError::new("mali: bad fence last"))?;
    if words.next().is_some() {
        return Err(ProtocolError::new("mali: trailing fence status").into());
    }
    if last == 0 || completed > last {
        return Err(ProtocolError::new("mali: invalid fence status").into());
    }
    Ok(last)
}

fn parse_stats(text: &str) -> Result<MaliStats, PresenterError> {
    let mut stats = MaliStats::default();
    let mut seen = [false; 6];
    let mut tokens = text.split_ascii_whitespace();
    while let Some(key) = tokens.next() {
        let value: u64 = tokens
            .next()
            .and_then(|word| word.parse().ok())
            .ok_or_else(|| ProtocolError::new("mali: bad stats value"))?;
        let index = match key {
            "submitted" => {
                stats.submitted = value;
                0
            }
            "completed" => {
                stats.completed = value;
                1
            }
            "failed" => {
                stats.failed = value;
                2
            }
            "resets" => {
                stats.resets = u32::try_from(value)
                    .map_err(|_| ProtocolError::new("mali: stats value overflow"))?;
                3
            }
            "faults" => {
                stats.faults = u32::try_from(value)
                    .map_err(|_| ProtocolError::new("mali: stats value overflow"))?;
                4
            }
            "drains" => {
                stats.drains = u32::try_from(value)
                    .map_err(|_| ProtocolError::new("mali: stats value overflow"))?;
                5
            }
            _ => return Err(ProtocolError::new("mali: unknown stats field").into()),
        };
        if seen[index] {
            return Err(ProtocolError::new("mali: duplicate stats field").into());
        }
        seen[index] = true;
    }
    if !seen.iter().all(|seen| *seen) {
        return Err(ProtocolError::new("mali: incomplete stats line").into());
    }
    Ok(stats)
}

fn read_line_with<F>(mut read: F, msg: &'static str, max: usize) -> Result<String, PresenterError>
where
    F: FnMut(&mut [u8]) -> io::Result<usize>,
{
    let mut out = Vec::new();
    let mut buf = [0u8; 256];
    loop {
        let n = read(&mut buf).map_err(PresenterError::Io)?;
        if n == 0 {
            if out.is_empty() {
                return Err(ProtocolError::new(msg).into());
            }
            break;
        }
        if let Some(pos) = buf[..n].iter().position(|&b| b == b'\n') {
            out.extend_from_slice(&buf[..=pos]);
            let text = core::str::from_utf8(&out).map_err(|_| ProtocolError::new(msg))?;
            return Ok(text.to_owned());
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() > max {
            return Err(ProtocolError::new(msg).into());
        }
    }
    let text = core::str::from_utf8(&out).map_err(|_| ProtocolError::new(msg))?;
    Ok(text.to_owned())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn hex_decode(text: &str) -> Result<Vec<u8>, PresenterError> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(ProtocolError::new("mali: odd hex reply").into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0]).ok_or_else(|| ProtocolError::new("mali: bad hex reply"))?;
        let lo = hex_nibble(pair[1]).ok_or_else(|| ProtocolError::new("mali: bad hex reply"))?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn blob_line<I: MaliNamespaceIo>(io: &mut I) -> Result<String, PresenterError> {
    read_line_with(|buf| io.read_blob(buf), "mali: bad blob reply", REPLY_MAX)
}

fn fence_line<I: MaliNamespaceIo>(io: &mut I) -> Result<String, PresenterError> {
    read_line_with(|buf| io.read_fence(buf), "mali: bad fence reply", REPLY_MAX)
}

/// A [`MaliDevice`] over the kernel's `#G/mali` namespace nodes.
pub struct NamespaceMaliDevice<I: MaliNamespaceIo> {
    io: I,
    info: MaliDeviceInfo,
    bos: HashMap<u32, u32>,
    next_slot: u32,
}

impl<I: MaliNamespaceIo> NamespaceMaliDevice<I> {
    /// Build from already-opened namespace I/O, reading `display/mode` and
    /// the context `ctl` status.
    pub fn with_io(mut io: I) -> Result<Self, PresenterError> {
        let mut mode_buf = [0u8; MODE_MAX];
        let n = io.read_mode(&mut mode_buf).map_err(|_| PresenterError::NoGpu)?;
        if n == 0 {
            return Err(PresenterError::NoGpu);
        }
        let mode_text = core::str::from_utf8(&mode_buf[..n])
            .map_err(|_| ProtocolError::new("mali: mode is not text"))?;
        let info = parse_mode(mode_text)?;
        let mut ctl_buf = [0u8; CTL_MAX];
        let n = io.read_ctl(&mut ctl_buf).map_err(|_| PresenterError::NoGpu)?;
        if n == 0 {
            return Err(PresenterError::NoGpu);
        }
        let ctl_text = core::str::from_utf8(&ctl_buf[..n])
            .map_err(|_| ProtocolError::new("mali: ctl is not text"))?;
        if !parse_ctl_bound(ctl_text)? {
            return Err(PresenterError::NoGpu);
        }
        Ok(Self { io, info, bos: HashMap::new(), next_slot: 1 })
    }

    fn check_bo(&self, bo: &MaliBo) -> Result<(), PresenterError> {
        match self.bos.get(&bo.id) {
            Some(&size) if size == bo.size => Ok(()),
            Some(_) => Err(ProtocolError::new("mali: stale BO handle").into()),
            None => Err(ProtocolError::new("mali: unknown BO").into()),
        }
    }

    fn write_blob_text(&mut self, data: &str) -> Result<(), PresenterError> {
        self.io.write_blob(data.as_bytes()).map_err(PresenterError::Io)
    }
}

#[cfg(target_os = "r9")]
impl NamespaceMaliDevice<StdMaliIo> {
    /// Open `<prefix>/mali` on a live r9 namespace.
    pub fn open(prefix: &Path) -> Result<Self, PresenterError> {
        let io = StdMaliIo::open(prefix).map_err(|_| PresenterError::NoGpu)?;
        Self::with_io(io)
    }
}

impl<I: MaliNamespaceIo> MaliDevice for NamespaceMaliDevice<I> {
    fn info(&mut self) -> Result<MaliDeviceInfo, PresenterError> {
        Ok(self.info)
    }

    fn alloc_bo(&mut self, size: u32, _align: u32) -> Result<MaliBo, PresenterError> {
        if size == 0 {
            return Err(ProtocolError::new("mali: zero-sized BO").into());
        }
        let slot = self.next_slot;
        let next = slot
            .checked_add(1)
            .ok_or_else(|| ProtocolError::new("mali: blob slot space exhausted"))?;
        self.write_blob_text(&format!("alloc {slot} {size}\n"))?;
        let reply = blob_line(&mut self.io)?;
        let bo = parse_alloc_reply(&reply, slot, size)?;
        self.next_slot = next;
        self.bos.insert(slot, bo.size);
        Ok(bo)
    }

    fn free_bo(&mut self, bo: &MaliBo) -> Result<(), PresenterError> {
        self.check_bo(bo)?;
        self.write_blob_text(&format!("free {}\n", bo.id))?;
        self.bos.remove(&bo.id);
        Ok(())
    }

    fn write_bo(&mut self, bo: &MaliBo, offset: u32, data: &[u8]) -> Result<(), PresenterError> {
        self.check_bo(bo)?;
        let start = offset as usize;
        let end = start
            .checked_add(data.len())
            .ok_or_else(|| ProtocolError::new("mali: BO write overflow"))?;
        if end > bo.size as usize {
            return Err(ProtocolError::new("mali: BO write out of range").into());
        }
        let mut chunk_offset = offset;
        for chunk in data.chunks(BLOB_CHUNK_BYTES) {
            let hex = hex_encode(chunk);
            let line = format!("write {} {} {hex}\n", bo.id, chunk_offset);
            self.write_blob_text(&line)?;
            chunk_offset = chunk_offset
                .checked_add(chunk.len() as u32)
                .ok_or_else(|| ProtocolError::new("mali: BO write offset overflow"))?;
        }
        Ok(())
    }

    fn read_bo(&mut self, bo: &MaliBo, offset: u32, out: &mut [u8]) -> Result<(), PresenterError> {
        self.check_bo(bo)?;
        let start = offset as usize;
        let end = start
            .checked_add(out.len())
            .ok_or_else(|| ProtocolError::new("mali: BO read overflow"))?;
        if end > bo.size as usize {
            return Err(ProtocolError::new("mali: BO read out of range").into());
        }
        let mut chunk_offset = offset;
        for chunk in out.chunks_mut(BLOB_CHUNK_BYTES) {
            let request = format!("read {} {} {}\n", bo.id, chunk_offset, chunk.len());
            self.write_blob_text(&request)?;
            let reply = blob_line(&mut self.io)?;
            let bytes = hex_decode(reply.trim_end_matches('\n'))?;
            if bytes.len() != chunk.len() {
                return Err(ProtocolError::new("mali: blob read length mismatch").into());
            }
            chunk.copy_from_slice(&bytes);
            chunk_offset = chunk_offset
                .checked_add(chunk.len() as u32)
                .ok_or_else(|| ProtocolError::new("mali: BO read offset overflow"))?;
        }
        Ok(())
    }

    fn submit(&mut self, submit: &MaliSubmit) -> Result<u64, PresenterError> {
        if submit.job.words.len() < MALI_JOB_HEADER_WORDS || submit.job.words[0] != MALI_JOB_MAGIC {
            return Err(ProtocolError::new("mali: malformed job header").into());
        }
        let byte_len = submit
            .job
            .words
            .len()
            .checked_mul(4)
            .ok_or_else(|| ProtocolError::new("mali: job size overflow"))?;
        if byte_len > MAX_COMMAND_BYTES {
            return Err(ProtocolError::new("mali: job exceeds command buffer").into());
        }
        self.check_bo(&submit.target)?;
        for bo in &submit.write_bos {
            self.check_bo(bo)?;
        }
        let mut bytes = Vec::with_capacity(byte_len);
        for word in &submit.job.words {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        self.io.write_cmd(&bytes).map_err(PresenterError::Io)?;
        self.io.write_fence(b"emit\n").map_err(PresenterError::Io)?;
        let status = fence_line(&mut self.io)?;
        parse_fence_status(&status)
    }

    fn wait_fence(&mut self, fence: u64) -> Result<(), PresenterError> {
        if fence == 0 {
            return Ok(());
        }
        self.io.write_fence(format!("wait {fence}\n").as_bytes()).map_err(PresenterError::Io)
    }

    fn flip(&mut self, slot: u32, fence: u64) -> Result<(), PresenterError> {
        self.io
            .write_present(format!("present {slot} {fence}\n").as_bytes())
            .map_err(PresenterError::Io)
    }

    /// `#G/mali` has no display-release fence query. Fail closed until a
    /// production `MaliDisplayBackend` publishes one; never fake release from
    /// a GPU completion fence.
    fn wait_display_release(&mut self, _fence: u64) -> Result<(), PresenterError> {
        Err(ProtocolError::new("mali: display release fences unavailable").into())
    }

    fn stats(&mut self) -> Result<MaliStats, PresenterError> {
        let mut buf = [0u8; STATS_MAX];
        let n = self.io.read_stats(&mut buf).map_err(PresenterError::Io)?;
        if n == 0 {
            return Err(ProtocolError::new("mali: empty stats reply").into());
        }
        let text = core::str::from_utf8(&buf[..n])
            .map_err(|_| ProtocolError::new("mali: stats is not text"))?;
        parse_stats(text)
    }

    fn drain(&mut self) -> Result<(), PresenterError> {
        self.io.write_ctl(b"drain\n").map_err(PresenterError::Io)
    }
}

impl<I: MaliNamespaceIo> Drop for NamespaceMaliDevice<I> {
    fn drop(&mut self) {
        let mut slots: Vec<u32> = self.bos.keys().copied().collect();
        slots.sort_unstable();
        for slot in slots {
            let _ = self.io.write_blob(format!("free {slot}\n").as_bytes());
        }
        self.bos.clear();
    }
}
