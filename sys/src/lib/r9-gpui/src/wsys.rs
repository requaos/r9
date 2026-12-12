//! The `/dev/wsys`, `/dev/wctl` and `/dev/snarf` boundary.

use std::cell::Cell;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use r9_draw::Rectangle;

/// What the platform asks a window manager for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WindowRequest {
    pub label: String,
    pub rect: Rectangle,
}

impl WindowRequest {
    pub fn new(label: impl Into<String>, rect: Rectangle) -> Self {
        Self { label: label.into(), rect }
    }
}

/// A created window's identity and geometry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WsysHandle {
    pub id: u32,
    pub rect: Rectangle,
    pub wctl: PathBuf,
}

/// The window-manager operations `R9Window` and `R9Platform` need.
///
/// Methods take `&self`: a Plan 9 device write is stateless and the mock
/// backend keeps its own `RefCell`.
pub trait WsysBackend {
    fn create_window(&self, request: &WindowRequest) -> io::Result<WsysHandle>;
    fn query_rect(&self, window_id: u32) -> io::Result<Rectangle>;
    fn write_wctl(&self, window_id: u32, command: &str) -> io::Result<()>;
    fn close_window(&self, window_id: u32);
    fn read_snarf(&self) -> io::Result<String>;
    fn write_snarf(&self, text: &str) -> io::Result<()>;
}

/// The file-backed `/dev/wsys` window manager.
#[derive(Debug)]
pub struct FsWsysBackend {
    root: PathBuf,
    snarf: PathBuf,
    next_id: Cell<u32>,
}

impl FsWsysBackend {
    pub fn new() -> Self {
        Self::with_paths("/dev/wsys", "/dev/snarf")
    }

    pub fn with_paths(root: impl Into<PathBuf>, snarf: impl Into<PathBuf>) -> Self {
        Self { root: root.into(), snarf: snarf.into(), next_id: Cell::new(1) }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn wctl_path(&self, window_id: u32) -> PathBuf {
        self.root.join(window_id.to_string()).join("wctl")
    }

    fn allocate_id(&self) -> u32 {
        if let Ok(text) = fs::read_to_string(self.root.join("new"))
            && let Some(id) = parse_win_id(&text)
        {
            return id;
        }
        if let Ok(text) = fs::read_to_string("/dev/winid")
            && let Ok(id) = text.trim().parse::<u32>()
        {
            return id;
        }
        let id = self.next_id.get();
        self.next_id.set(id.saturating_add(1).max(1));
        id
    }
}

impl Default for FsWsysBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl WsysBackend for FsWsysBackend {
    fn create_window(&self, request: &WindowRequest) -> io::Result<WsysHandle> {
        let id = self.allocate_id();
        let wctl = self.wctl_path(id);
        if !request.label.is_empty() {
            write_file(&wctl, format!("label {}\n", request.label).as_bytes())?;
        }
        Ok(WsysHandle { id, rect: request.rect, wctl })
    }

    fn query_rect(&self, window_id: u32) -> io::Result<Rectangle> {
        let text = fs::read_to_string(self.wctl_path(window_id))?;
        parse_rect(&text).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "wctl status is not a rectangle")
        })
    }

    fn write_wctl(&self, window_id: u32, command: &str) -> io::Result<()> {
        write_file(&self.wctl_path(window_id), command.as_bytes())
    }

    fn close_window(&self, window_id: u32) {
        let _ = write_file(&self.wctl_path(window_id), b"delete\n");
    }

    fn read_snarf(&self) -> io::Result<String> {
        match fs::read_to_string(&self.snarf) {
            Ok(text) => Ok(text),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            Err(err) => Err(err),
        }
    }

    fn write_snarf(&self, text: &str) -> io::Result<()> {
        let mut file = OpenOptions::new().write(true).truncate(true).open(&self.snarf)?;
        file.write_all(text.as_bytes())
    }
}

fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).open(path)?;
    file.write_all(bytes)
}

/// The `resize` verb rio's `wctl` accepts: a rectangle with named edges.
pub fn resize_command(rect: Rectangle) -> String {
    format!(
        "resize -minx {} -miny {} -maxx {} -maxy {}\n",
        rect.min.x, rect.min.y, rect.max.x, rect.max.y
    )
}

/// Publish a Venus render target to rio.
pub fn bind_gpu_command(gpu_res_id: u32, width: u32, height: u32) -> String {
    format!("bind-gpu {gpu_res_id} {width} {height}\n")
}

pub fn parse_win_id(text: &str) -> Option<u32> {
    let mut words = text.split_ascii_whitespace();
    match words.next()? {
        "win" => words.next()?.parse().ok(),
        other => other.parse().ok(),
    }
}

/// Parse `minx miny maxx maxy [current] [visible]` from a `/dev/wctl` read.
pub fn parse_rect(text: &str) -> Option<Rectangle> {
    let values: Vec<i32> =
        text.split_ascii_whitespace().take(4).map(str::parse).collect::<Result<_, _>>().ok()?;
    let [x0, y0, x1, y1] = values.as_slice() else {
        return None;
    };
    Some(Rectangle::from_coords(*x0, *y0, *x1, *y1))
}
