//! Safe userland transport for the kernel's native `#G/v3d` device.
//!
//! [`NamespaceV3dDevice`] speaks the text control protocol on `/v3d/ctl`
//! and `/v3d/fence`, maps each allocated buffer object through
//! `segattach_fd` (`v3d-bo-<slot>`), and implements [`V3dDevice`] for
//! [`V3dPresenter`](super::presenter::V3dPresenter).  Host tests inject a
//! [`V3dNamespaceIo`] implementation; on r9 the real files and mapped
//! segments live in [`StdV3dIo`].

use std::collections::HashMap;
use std::io;
#[cfg(target_os = "r9")]
use std::path::{Path, PathBuf};

use crate::presenter::PresenterError;
use super::presenter::{V3dBo, V3dDevice, V3dDeviceInfo, V3dStats, V3dSubmit};

const INFO_MAX: usize = 512;
const REPLY_MAX: usize = 4096;
const STATS_MAX: usize = 2048;

/// One mapped buffer object.
pub trait V3dMapping {
    fn as_slice(&self) -> &[u8];
    fn as_mut_slice(&mut self) -> &mut [u8];
}

/// The file and mapping operations the namespace transport needs.
pub trait V3dNamespaceIo {
    type Mapping: V3dMapping;

    fn write_ctl(&mut self, data: &[u8]) -> io::Result<()>;
    fn read_ctl(&mut self, out: &mut [u8]) -> io::Result<usize>;
    fn write_fence(&mut self, data: &[u8]) -> io::Result<()>;
    fn read_info(&mut self, out: &mut [u8]) -> io::Result<usize>;
    /// Read the whole `#G/v3d/stats` snapshot (stateless: offset starts at 0).
    fn read_stats(&mut self, out: &mut [u8]) -> io::Result<usize>;
    fn map_bo(&mut self, slot: u32, len: usize) -> io::Result<Self::Mapping>;
}

/// The real r9 file-backed `#G/v3d` I/O.
#[cfg(target_os = "r9")]
pub struct StdV3dIo {
    ctl: std::fs::File,
    fence: std::fs::File,
    info: std::fs::File,
    stats_path: PathBuf,
}

#[cfg(target_os = "r9")]
impl StdV3dIo {
    pub fn open(prefix: &Path) -> io::Result<Self> {
        use std::fs::OpenOptions;
        let v3d = prefix.join("v3d");
        let ctl = OpenOptions::new().read(true).write(true).open(v3d.join("ctl"))?;
        let fence = OpenOptions::new().read(true).write(true).open(v3d.join("fence"))?;
        let info = OpenOptions::new().read(true).open(v3d.join("info"))?;
        let stats_path = v3d.join("stats");
        // Validate the read-only stats node now; reads reopen it because
        // synthetic namespace files track an offset and have no seek.
        OpenOptions::new().read(true).open(&stats_path)?;
        Ok(Self { ctl, fence, info, stats_path })
    }
}

#[cfg(target_os = "r9")]
pub struct StdMapping(std::os::r9::MappedSegment);

#[cfg(target_os = "r9")]
impl V3dMapping for StdMapping {
    fn as_slice(&self) -> &[u8] {
        self.0.as_slice()
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        self.0.as_mut_slice()
    }
}

#[cfg(target_os = "r9")]
impl V3dNamespaceIo for StdV3dIo {
    type Mapping = StdMapping;

    fn write_ctl(&mut self, data: &[u8]) -> io::Result<()> {
        use std::io::Write;
        self.ctl.write_all(data)
    }

    fn read_ctl(&mut self, out: &mut [u8]) -> io::Result<usize> {
        use std::io::Read;
        self.ctl.read(out)
    }

    fn write_fence(&mut self, data: &[u8]) -> io::Result<()> {
        use std::io::Write;
        self.fence.write_all(data)
    }

    fn read_info(&mut self, out: &mut [u8]) -> io::Result<usize> {
        use std::io::Read;
        self.info.read(out)
    }

    fn read_stats(&mut self, out: &mut [u8]) -> io::Result<usize> {
        use std::fs::OpenOptions;
        use std::io::Read;
        let mut stats = OpenOptions::new().read(true).open(&self.stats_path)?;
        stats.read(out)
    }

    fn map_bo(&mut self, slot: u32, len: usize) -> io::Result<Self::Mapping> {
        use std::os::fd::AsFd;
        let class = format!("v3d-bo-{slot}\0");
        let segment = std::os::r9::MappedSegment::attach_fd(
            self.ctl.as_fd(),
            class.as_bytes(),
            len,
        )?;
        Ok(StdMapping(segment))
    }
}

struct BoEntry<M: V3dMapping> {
    bo: V3dBo,
    map: M,
}

/// A [`V3dDevice`] over the kernel's `#G/v3d` namespace nodes.
pub struct NamespaceV3dDevice<I: V3dNamespaceIo> {
    io: I,
    info: V3dDeviceInfo,
    bos: HashMap<u32, BoEntry<I::Mapping>>,
}

impl<I: V3dNamespaceIo> NamespaceV3dDevice<I> {
    /// Build from already-opened namespace I/O, reading `/v3d/info`.
    pub fn with_io(mut io: I) -> Result<Self, PresenterError> {
        let mut buf = [0u8; INFO_MAX];
        let n = io.read_info(&mut buf).map_err(PresenterError::Io)?;
        let text = core::str::from_utf8(&buf[..n])
            .map_err(|_| ProtocolError::new("v3d: info is not text"))?;
        let info = parse_info(text)?;
        Ok(Self { io, info, bos: HashMap::new() })
    }

    fn read_reply(&mut self) -> Result<String, PresenterError> {
        let mut out = Vec::new();
        let mut buf = [0u8; 256];
        loop {
            let n = self.io.read_ctl(&mut buf).map_err(PresenterError::Io)?;
            if n == 0 {
                return Err(ProtocolError::new("v3d: empty ctl reply").into());
            }
            if let Some(pos) = buf[..n].iter().position(|&b| b == b'\n') {
                out.extend_from_slice(&buf[..=pos]);
                let text = core::str::from_utf8(&out)
                    .map_err(|_| ProtocolError::new("v3d: ctl reply is not text"))?;
                return Ok(text.to_owned());
            }
            out.extend_from_slice(&buf[..n]);
            if out.len() > REPLY_MAX {
                return Err(ProtocolError::new("v3d: overlong ctl reply").into());
            }
        }
    }

    fn ctl(&mut self, line: &str) -> Result<(), PresenterError> {
        self.io.write_ctl(line.as_bytes()).map_err(PresenterError::Io)
    }

    fn entry(&mut self, bo: &V3dBo) -> Result<&mut BoEntry<I::Mapping>, PresenterError> {
        self.bos.get_mut(&bo.id).ok_or_else(|| ProtocolError::new("v3d: unknown BO").into())
    }
}

#[cfg(target_os = "r9")]
impl NamespaceV3dDevice<StdV3dIo> {
    /// Open `<prefix>/v3d/{ctl,fence,info}` on a live r9 namespace.
    #[cfg(target_os = "r9")]
    pub fn open(prefix: &Path) -> Result<Self, PresenterError> {
        let io = StdV3dIo::open(prefix).map_err(|_| PresenterError::NoGpu)?;
        Self::with_io(io)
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

fn parse_info(text: &str) -> Result<V3dDeviceInfo, PresenterError> {
    let mut tokens = text.split_ascii_whitespace();
    if tokens.next() != Some("v3d") {
        return Err(ProtocolError::new("v3d: bad info header").into());
    }
    let version = tokens.next().ok_or_else(|| ProtocolError::new("v3d: missing version"))?;
    if version != "4.2" {
        return Err(ProtocolError::new("v3d: unsupported version").into());
    }
    let mut width = None;
    let mut height = None;
    let mut pitch = None;
    let mut front = None;
    let mut back = None;
    while let Some(key) = tokens.next() {
        let value = tokens
            .next()
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or_else(|| ProtocolError::new("v3d: bad info value"))?;
        match key {
            "width" => width = Some(value),
            "height" => height = Some(value),
            "pitch" => pitch = Some(value),
            "front" => front = Some(value),
            "back" => back = Some(value),
            _ => {}
        }
    }
    let width = width.ok_or_else(|| ProtocolError::new("v3d: missing width"))?;
    let height = height.ok_or_else(|| ProtocolError::new("v3d: missing height"))?;
    let pitch = pitch.ok_or_else(|| ProtocolError::new("v3d: missing pitch"))?;
    let front = front.ok_or_else(|| ProtocolError::new("v3d: missing front"))?;
    if width == 0 || height == 0 || pitch < width.saturating_mul(4) || front == 0 {
        return Err(ProtocolError::new("v3d: invalid scanout geometry").into());
    }
    let back_gpu_va = match back {
        Some(0) | None => None,
        Some(va) => Some(va),
    };
    Ok(V3dDeviceInfo { width, height, pitch, front_gpu_va: front, back_gpu_va })
}

fn parse_alloc_reply(line: &str) -> Result<V3dBo, PresenterError> {
    let mut words = line.split_ascii_whitespace();
    let slot = words
        .next()
        .and_then(|w| w.parse::<u32>().ok())
        .ok_or_else(|| ProtocolError::new("v3d: bad alloc slot"))?;
    let gpu_va = words
        .next()
        .and_then(|w| w.parse::<u32>().ok())
        .ok_or_else(|| ProtocolError::new("v3d: bad alloc gpu_va"))?;
    let size = words
        .next()
        .and_then(|w| w.parse::<u32>().ok())
        .ok_or_else(|| ProtocolError::new("v3d: bad alloc size"))?;
    if slot == 0 || size == 0 || gpu_va == 0 {
        return Err(ProtocolError::new("v3d: invalid alloc reply").into());
    }
    if words.next().is_some() {
        return Err(ProtocolError::new("v3d: trailing alloc reply").into());
    }
    Ok(V3dBo { id: slot, gpu_va, size })
}

fn parse_stats(text: &str) -> Result<V3dStats, PresenterError> {
    let mut stats = V3dStats::default();
    let mut seen = [false; 12];
    let mut tokens = text.split_ascii_whitespace();
    while let Some(key) = tokens.next() {
        let value = tokens
            .next()
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(|| ProtocolError::new("v3d: bad stats value"))?;
        let (slot, index) = match key {
            "attempted" => (&mut stats.attempted, 0usize),
            "completed" => (&mut stats.completed, 1),
            "failed" => (&mut stats.failed, 2),
            "busy_ns" => (&mut stats.busy_ns, 3),
            "bin_ns" => (&mut stats.bin_ns, 4),
            "render_ns" => (&mut stats.render_ns, 5),
            "resets" => (&mut stats.resets, 6),
            "overflows" => (&mut stats.overflows, 7),
            "faults" => (&mut stats.faults, 8),
            "timeouts" => (&mut stats.timeouts, 9),
            "recoveries" => (&mut stats.recoveries, 10),
            "recover_failed" => (&mut stats.recover_failed, 11),
            _ => return Err(ProtocolError::new("v3d: unknown stats field").into()),
        };
        if seen[index] {
            return Err(ProtocolError::new("v3d: duplicate stats field").into());
        }
        seen[index] = true;
        *slot = value;
    }
    if !seen.iter().all(|&seen| seen) {
        return Err(ProtocolError::new("v3d: incomplete stats line").into());
    }
    Ok(stats)
}

impl<I: V3dNamespaceIo> V3dDevice for NamespaceV3dDevice<I> {
    fn info(&mut self) -> Result<V3dDeviceInfo, PresenterError> {
        Ok(self.info)
    }

    fn alloc_bo(&mut self, size: u32, align: u32) -> Result<V3dBo, PresenterError> {
        if size == 0 {
            return Err(ProtocolError::new("v3d: zero-sized BO").into());
        }
        let align = align.max(1);
        self.ctl(&format!("alloc {size} {align}\n"))?;
        let reply = self.read_reply()?;
        let bo = parse_alloc_reply(&reply)?;
        let map = match self.io.map_bo(bo.id, bo.size as usize) {
            Ok(map) => map,
            Err(err) => {
                let _ = self.ctl(&format!("free {}\n", bo.id));
                return Err(PresenterError::Io(err));
            }
        };
        self.bos.insert(bo.id, BoEntry { bo, map });
        Ok(bo)
    }

    fn free_bo(&mut self, bo: &V3dBo) -> Result<(), PresenterError> {
        self.bos.remove(&bo.id).ok_or_else(|| ProtocolError::new("v3d: free unknown BO"))?;
        self.ctl(&format!("free {}\n", bo.id))
    }

    fn write_bo(&mut self, bo: &V3dBo, offset: u32, data: &[u8]) -> Result<(), PresenterError> {
        let entry = self.entry(bo)?;
        let start = offset as usize;
        let end = start
            .checked_add(data.len())
            .ok_or_else(|| ProtocolError::new("v3d: BO write overflow"))?;
        if end > entry.bo.size as usize || end > entry.map.as_slice().len() {
            return Err(ProtocolError::new("v3d: BO write out of range").into());
        }
        entry.map.as_mut_slice()[start..end].copy_from_slice(data);
        Ok(())
    }

    fn read_bo(&mut self, bo: &V3dBo, offset: u32, out: &mut [u8]) -> Result<(), PresenterError> {
        let entry = self.entry(bo)?;
        let start = offset as usize;
        let end = start
            .checked_add(out.len())
            .ok_or_else(|| ProtocolError::new("v3d: BO read overflow"))?;
        if end > entry.bo.size as usize || end > entry.map.as_slice().len() {
            return Err(ProtocolError::new("v3d: BO read out of range").into());
        }
        out.copy_from_slice(&entry.map.as_slice()[start..end]);
        Ok(())
    }

    fn submit(&mut self, submit: &V3dSubmit) -> Result<u64, PresenterError> {
        if !self.bos.contains_key(&submit.rcl.bo.id) {
            return Err(ProtocolError::new("v3d: RCL BO is not allocated").into());
        }
        if let Some(bcl) = submit.bcl
            && !self.bos.contains_key(&bcl.bo.id)
        {
            return Err(ProtocolError::new("v3d: BCL BO is not allocated").into());
        }
        let mut write_slots = Vec::new();
        for bo in &submit.write_bos {
            if !self.bos.contains_key(&bo.id) {
                return Err(ProtocolError::new("v3d: write BO is not allocated").into());
            }
            if !write_slots.contains(&bo.id) {
                write_slots.push(bo.id);
            }
        }
        let mut line = if let Some(bcl) = submit.bcl {
            format!(
                "submit {} {} {} {} {} {} {}",
                bcl.bo.id,
                bcl.end,
                submit.rcl.bo.id,
                submit.rcl.end,
                submit.target_gpu_va,
                submit.tile_alloc_gpu_va,
                submit.tile_alloc_size
            )
        } else {
            format!(
                "submit-rcl {} {} {}",
                submit.rcl.bo.id, submit.rcl.end, submit.target_gpu_va
            )
        };
        line.push_str(" write");
        for slot in write_slots {
            line.push_str(&format!(" {slot}"));
        }
        line.push('\n');
        self.ctl(&line)?;
        let reply = self.read_reply()?;
        reply
            .trim()
            .parse::<u64>()
            .map_err(|_| ProtocolError::new("v3d: bad fence reply").into())
    }

    fn wait_fence(&mut self, fence: u64) -> Result<(), PresenterError> {
        if fence == 0 {
            return Ok(());
        }
        self.io
            .write_fence(format!("wait {fence}\n").as_bytes())
            .map_err(PresenterError::Io)
    }

    fn flip(&mut self, back: bool) -> Result<(), PresenterError> {
        self.ctl(if back { "flip 1\n" } else { "flip 0\n" })
    }

    fn reset(&mut self) -> Result<(), PresenterError> {
        // Fence reset keeps the wait/reset sequence on one atomic control
        // path; the kernel also accepts `reset` on ctl.
        self.io
            .write_fence(b"reset\n")
            .map_err(PresenterError::Io)
    }

    fn stats(&mut self) -> Result<V3dStats, PresenterError> {
        let mut buf = [0u8; STATS_MAX];
        let n = self.io.read_stats(&mut buf).map_err(PresenterError::Io)?;
        if n == 0 {
            return Err(ProtocolError::new("v3d: empty stats reply").into());
        }
        let text = core::str::from_utf8(&buf[..n])
            .map_err(|_| ProtocolError::new("v3d: stats is not text"))?;
        parse_stats(text)
    }

    fn selftest(&mut self) -> Result<(), PresenterError> {
        // Success is acknowledged by writing `selftest`; failures are
        // reported as a ctl write error by the kernel node.
        self.ctl("selftest\n")
    }
}

impl<I: V3dNamespaceIo> Drop for NamespaceV3dDevice<I> {
    fn drop(&mut self) {
        let slots: Vec<u32> = self.bos.keys().copied().collect();
        for slot in slots {
            let _ = self.ctl(&format!("free {slot}\n"));
        }
        self.bos.clear();
    }
}
