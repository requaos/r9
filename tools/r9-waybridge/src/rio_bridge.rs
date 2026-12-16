//! Per-surface translation between Wayland's `xdg_toplevel` model and `rio`.
//!
//! The bridge owns one [`RioHost`] connection. Each mapped `xdg_toplevel`
//! becomes one native window: geometry is sent with `resize -dx/-dy`, titles
//! with `label`, DMA-BUF textures with the three-argument `bind-gpu` verb from
//! `examples/rio/src/wctl.rs`, and software SHM buffers as `r9-draw`
//! `b` (allocate), `y` (load pixels), `d` (blit), `v` (flush) opcodes.
//!
//! [`MockRioHost`] records exact commands and injects host events for
//! deterministic tests. [`FsRioHost`] talks to a mounted
//! `/n/r9/dev/wsys` + `/n/r9/dev/draw` namespace.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::keymap;
use crate::wl_wire::{
    self, Arg, Event, Fixed, Interface, RawMessage, WireError, button_state, key_state,
    keymap_format, seat_capability, shm_format, toplevel_state,
};

/// Horizontal `rio` chrome: two 4px borders.
pub const RIO_CHROME_W: i32 = 8;
/// Vertical `rio` chrome: two 4px borders plus the 22px titlebar.
pub const RIO_CHROME_H: i32 = 30;
/// Border width used by `rio`.
pub const RIO_BORDER: i32 = 4;
/// Titlebar height used by `rio`.
pub const RIO_TITLEBAR: i32 = 22;
/// Default content size used for the initial `xdg_toplevel` configure.
pub const INITIAL_WIDTH: u32 = 640;
/// Default content height used for the initial configure.
pub const INITIAL_HEIGHT: u32 = 480;
/// Suffix that makes GPUI `rio` treat a window as an `r9SL` Linux surface.
pub const LINUX_LABEL_SUFFIX: &str = " (Linux)";

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const SCROLL_UP: i32 = 8;
const SCROLL_DOWN: i32 = 16;
const DRAW_IMAGE_BASE: u32 = 0x4000_0000;
const CLIP_BIG: i32 = 0x3fff_ffff;

/// Globals advertised on `wl_registry`, in deterministic name order.
pub const GLOBALS: &[(u32, &str, u32)] = &[
    (1, "wl_compositor", 4),
    (2, "wl_shm", 1),
    (3, "wl_seat", 7),
    (4, "xdg_wm_base", 3),
    (5, "wl_data_device_manager", 3),
];

const CLIPBOARD_MIMES: &[&str] = &["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];

/// A half-open pixel rectangle.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    /// Left edge.
    pub x0: i32,
    /// Top edge.
    pub y0: i32,
    /// Right edge (exclusive).
    pub x1: i32,
    /// Bottom edge (exclusive).
    pub y1: i32,
}

impl Rect {
    /// A rectangle from edges, canonicalised so `x0 <= x1` and `y0 <= y1`.
    #[must_use]
    pub fn from_coords(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { x0: x0.min(x1), y0: y0.min(y1), x1: x0.max(x1), y1: y0.max(y1) }
    }

    /// A rectangle from an origin and size.
    #[must_use]
    pub fn from_xywh(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self::from_coords(x, y, x.saturating_add(w), y.saturating_add(h))
    }

    /// Width, saturating at zero.
    #[must_use]
    pub const fn width(self) -> i32 {
        self.x1.saturating_sub(self.x0)
    }

    /// Height, saturating at zero.
    #[must_use]
    pub const fn height(self) -> i32 {
        self.y1.saturating_sub(self.y0)
    }

    /// Whether the rectangle has no area.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    /// The bounding box of two rectangles.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    /// Intersect with `other`, returning an empty rectangle when disjoint.
    #[must_use]
    pub fn intersect(self, other: Self) -> Self {
        Self {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
        }
    }
}

/// One 49-byte Plan 9 mouse record.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct MousePacket {
    /// Window-relative x.
    pub x: i32,
    /// Window-relative y.
    pub y: i32,
    /// Plan 9 button mask: 1 left, 2 middle, 4 right, 8/16 wheel.
    pub buttons: i32,
    /// Milliseconds.
    pub msec: u32,
    /// True for an `'r'` resize notification.
    pub resized: bool,
}

impl MousePacket {
    /// Decode one exact 49-byte `'m'`/`'r'` record.
    pub fn parse(packet: &[u8]) -> io::Result<Self> {
        if packet.len() != 49 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("mouse packet is {} bytes, expected 49", packet.len()),
            ));
        }
        let resized = match packet.first().copied() {
            Some(b'm') => false,
            Some(b'r') => true,
            Some(other) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("mouse opcode {other:#x}, expected 'm' or 'r'"),
                ));
            }
            None => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "empty mouse packet")),
        };
        Ok(Self {
            x: parse_i32_field(packet.get(1..13))?,
            y: parse_i32_field(packet.get(13..25))?,
            buttons: parse_i32_field(packet.get(25..37))?,
            msec: parse_u32_field(packet.get(37..49))?,
            resized,
        })
    }

    /// Encode the exact 49-byte record with 12-byte right-justified fields.
    pub fn encode_49b(&self) -> io::Result<[u8; 49]> {
        let mut out = [b' '; 49];
        out[0] = if self.resized { b'r' } else { b'm' };
        write_i32_field(&mut out[1..13], self.x)?;
        write_i32_field(&mut out[13..25], self.y)?;
        write_i32_field(&mut out[25..37], self.buttons)?;
        write_u32_field(&mut out[37..49], self.msec)?;
        Ok(out)
    }
}

fn parse_i32_field(field: Option<&[u8]>) -> io::Result<i32> {
    let field =
        field.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "short mouse field"))?;
    let text = std::str::from_utf8(field)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "mouse field is not ASCII"))?;
    text.trim().parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad mouse integer"))
}

fn parse_u32_field(field: Option<&[u8]>) -> io::Result<u32> {
    let field =
        field.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "short mouse field"))?;
    let text = std::str::from_utf8(field)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "mouse field is not ASCII"))?;
    text.trim().parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad mouse integer"))
}

fn write_field(field: &mut [u8], value: &str) -> io::Result<()> {
    if value.len() >= field.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "mouse field overflow"));
    }
    field.fill(b' ');
    let start = field.len() - 1 - value.len();
    field[start..start + value.len()].copy_from_slice(value.as_bytes());
    Ok(())
}

fn write_i32_field(field: &mut [u8], value: i32) -> io::Result<()> {
    write_field(field, &value.to_string())
}

fn write_u32_field(field: &mut [u8], value: u32) -> io::Result<()> {
    write_field(field, &value.to_string())
}

/// An event read from the host `rio` side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RioEvent {
    /// The user (or the WM) resized the window to a new content size.
    Resize {
        /// `rio` window id.
        wid: u32,
        /// Content width.
        width: u32,
        /// Content height.
        height: u32,
    },
    /// Keyboard focus changed.
    Focus {
        /// `rio` window id.
        wid: u32,
        /// Whether the window is now focused.
        focused: bool,
    },
    /// The user deleted the window.
    Close {
        /// `rio` window id.
        wid: u32,
    },
    /// A 49-byte mouse record.
    Mouse {
        /// `rio` window id.
        wid: u32,
        /// Decoded packet.
        packet: MousePacket,
    },
    /// One raw UTF-8 rune from `/dev/wsys/<wid>/cons`.
    Key {
        /// `rio` window id.
        wid: u32,
        /// The rune.
        rune: char,
    },
    /// A new host clipboard value from `/dev/snarf`.
    Snarf {
        /// Clipboard text.
        text: String,
    },
}

/// The host `rio` side of the bridge.
pub trait RioHost {
    /// Allocate a native `rio` window for a content size and return its id.
    fn alloc_window(&mut self, width: u32, height: u32) -> io::Result<u32>;

    /// Write one newline-delimited `wctl` command.
    fn wctl(&mut self, wid: u32, command: &str) -> io::Result<()>;

    /// Write raw `r9-draw` opcodes to the window's draw channel.
    fn draw(&mut self, wid: u32, bytes: &[u8]) -> io::Result<()>;

    /// Read the window's current outer rectangle, when the host can report it.
    fn window_rect(&mut self, wid: u32) -> io::Result<Option<Rect>> {
        let _ = wid;
        Ok(None)
    }

    /// Replace the host clipboard (`/dev/snarf`).
    fn set_snarf(&mut self, text: &str) -> io::Result<()>;

    /// Drain host events that arrived since the previous call.
    fn poll_events(&mut self) -> io::Result<Vec<RioEvent>>;
}

/// One recorded `wctl` write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WctlRecord {
    /// Window id.
    pub wid: u32,
    /// Exact command, without the trailing newline.
    pub command: String,
}

/// A deterministic in-memory host for tests.
#[derive(Debug)]
pub struct MockRioHost {
    next_wid: u32,
    allocs: Vec<(u32, u32, u32)>,
    wctl: Vec<WctlRecord>,
    draw: Vec<(u32, Vec<u8>)>,
    snarf: Vec<String>,
    events: VecDeque<RioEvent>,
    rects: HashMap<u32, Rect>,
}

impl Default for MockRioHost {
    fn default() -> Self {
        Self::new()
    }
}

impl MockRioHost {
    /// A host whose first window id is 100.
    #[must_use]
    pub fn new() -> Self {
        Self {
            next_wid: 100,
            allocs: Vec::new(),
            wctl: Vec::new(),
            draw: Vec::new(),
            snarf: Vec::new(),
            events: VecDeque::new(),
            rects: HashMap::new(),
        }
    }

    /// Queue a host event for the next [`Waybridge::pump_host`].
    pub fn inject(&mut self, event: RioEvent) {
        self.events.push_back(event);
    }

    /// Allocations as `(wid, content_width, content_height)`.
    #[must_use]
    pub fn allocs(&self) -> &[(u32, u32, u32)] {
        &self.allocs
    }

    /// All `wctl` writes, in order.
    #[must_use]
    pub fn wctl_log(&self) -> &[WctlRecord] {
        &self.wctl
    }

    /// All `r9-draw` writes, in order.
    #[must_use]
    pub fn draw_log(&self) -> &[(u32, Vec<u8>)] {
        &self.draw
    }

    /// All `/dev/snarf` writes.
    #[must_use]
    pub fn snarf_log(&self) -> &[String] {
        &self.snarf
    }

    /// Clear recorded commands while keeping injected events.
    pub fn clear_logs(&mut self) {
        self.allocs.clear();
        self.wctl.clear();
        self.draw.clear();
        self.snarf.clear();
    }
}

impl RioHost for MockRioHost {
    fn alloc_window(&mut self, width: u32, height: u32) -> io::Result<u32> {
        let wid = self.next_wid;
        self.next_wid = self.next_wid.saturating_add(1);
        self.allocs.push((wid, width, height));
        self.rects.insert(
            wid,
            Rect::from_xywh(
                96,
                80,
                to_i32(width).saturating_add(RIO_CHROME_W),
                to_i32(height).saturating_add(RIO_CHROME_H),
            ),
        );
        Ok(wid)
    }

    fn wctl(&mut self, wid: u32, command: &str) -> io::Result<()> {
        self.wctl.push(WctlRecord { wid, command: command.to_owned() });
        if let Some(rect) = self.rects.get_mut(&wid) {
            apply_mock_geometry(rect, command);
        }
        Ok(())
    }

    fn draw(&mut self, wid: u32, bytes: &[u8]) -> io::Result<()> {
        self.draw.push((wid, bytes.to_vec()));
        Ok(())
    }

    fn window_rect(&mut self, wid: u32) -> io::Result<Option<Rect>> {
        Ok(self.rects.get(&wid).copied())
    }

    fn set_snarf(&mut self, text: &str) -> io::Result<()> {
        self.snarf.push(text.to_owned());
        Ok(())
    }

    fn poll_events(&mut self) -> io::Result<Vec<RioEvent>> {
        Ok(self.events.drain(..).collect())
    }
}

fn apply_mock_geometry(rect: &mut Rect, command: &str) {
    let tokens: Vec<&str> = command.split_whitespace().collect();
    match tokens.first().copied() {
        Some("resize") => {
            let mut dx = None;
            let mut dy = None;
            let mut i = 1;
            while i < tokens.len() {
                match tokens[i] {
                    "-dx" => {
                        dx = tokens.get(i + 1).and_then(|v| v.parse::<i32>().ok());
                        i += 2;
                    }
                    "-dy" => {
                        dy = tokens.get(i + 1).and_then(|v| v.parse::<i32>().ok());
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            if let Some(dx) = dx {
                rect.x1 = rect.x0.saturating_add(dx.max(1));
            }
            if let Some(dy) = dy {
                rect.y1 = rect.y0.saturating_add(dy.max(1));
            }
        }
        Some("move") => {
            let x = flag_value(&tokens, "-minx");
            let y = flag_value(&tokens, "-miny");
            let w = rect.width();
            let h = rect.height();
            if let Some(x) = x {
                rect.x0 = x;
                rect.x1 = x.saturating_add(w);
            }
            if let Some(y) = y {
                rect.y0 = y;
                rect.y1 = y.saturating_add(h);
            }
        }
        _ => {}
    }
}

fn flag_value(tokens: &[&str], name: &str) -> Option<i32> {
    let index = tokens.iter().position(|token| *token == name)?;
    tokens.get(index + 1).and_then(|value| value.parse().ok())
}

/// A host backed by a mounted `/n/r9/dev` namespace.
#[derive(Debug)]
pub struct FsRioHost {
    root: PathBuf,
    wctl_files: HashMap<u32, File>,
    draw_file: Option<File>,
    events: Arc<Mutex<VecDeque<RioEvent>>>,
    watched: HashSet<u32>,
    last_snarf: Option<String>,
}

impl Default for FsRioHost {
    fn default() -> Self {
        Self::new("/n/r9/dev")
    }
}

impl FsRioHost {
    /// A host rooted at `root` (usually `/n/r9/dev`).
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            wctl_files: HashMap::new(),
            draw_file: None,
            events: Arc::new(Mutex::new(VecDeque::new())),
            watched: HashSet::new(),
            last_snarf: None,
        }
    }

    /// The configured namespace root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn wsys_path(&self, wid: u32, file: &str) -> PathBuf {
        self.root.join("wsys").join(wid.to_string()).join(file)
    }

    fn spawn_readers(&mut self, wid: u32) {
        if !self.watched.insert(wid) {
            return;
        }
        let queue = Arc::clone(&self.events);
        let mouse_path = self.wsys_path(wid, "mouse");
        let wctl_path = self.wsys_path(wid, "wctl");
        let cons_path = self.wsys_path(wid, "cons");
        let consctl_path = self.wsys_path(wid, "consctl");

        let mouse_queue = Arc::clone(&queue);
        let _ = thread::Builder::new()
            .name(format!("waybridge-mouse-{wid}"))
            .spawn(move || pump_mouse(wid, mouse_path, wctl_path, mouse_queue));

        let _ = thread::Builder::new()
            .name(format!("waybridge-cons-{wid}"))
            .spawn(move || pump_cons(wid, cons_path, consctl_path, queue));
    }
}

impl RioHost for FsRioHost {
    fn alloc_window(&mut self, width: u32, height: u32) -> io::Result<u32> {
        let id_text = fs::read_to_string(self.root.join("wsys").join("new").join("winid"))?;
        let wid: u32 = id_text.trim().parse().map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid /dev/wsys/new/winid")
        })?;
        let wctl_path = self.wsys_path(wid, "wctl");
        let file = OpenOptions::new().append(true).open(&wctl_path)?;
        self.wctl_files.insert(wid, file);
        let _ = width;
        let _ = height;
        self.spawn_readers(wid);
        Ok(wid)
    }

    fn wctl(&mut self, wid: u32, command: &str) -> io::Result<()> {
        if !self.wctl_files.contains_key(&wid) {
            let path = self.wsys_path(wid, "wctl");
            let file = OpenOptions::new().append(true).open(path)?;
            self.wctl_files.insert(wid, file);
        }
        let file = self
            .wctl_files
            .get_mut(&wid)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "wctl file disappeared"))?;
        file.write_all(command.as_bytes())?;
        file.write_all(b"\n")?;
        file.flush()
    }

    fn draw(&mut self, wid: u32, bytes: &[u8]) -> io::Result<()> {
        let _ = wid;
        if self.draw_file.is_none() {
            let data = self.root.join("draw").join("data");
            let device = self.root.join("draw");
            let file = OpenOptions::new()
                .write(true)
                .open(&data)
                .or_else(|_| OpenOptions::new().write(true).open(&device))?;
            self.draw_file = Some(file);
        }
        let file = self
            .draw_file
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "draw channel disappeared"))?;
        file.write_all(bytes)
    }

    fn window_rect(&mut self, wid: u32) -> io::Result<Option<Rect>> {
        let path = self.wsys_path(wid, "wctl");
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        Ok(parse_wctl_rect(&text))
    }

    fn set_snarf(&mut self, text: &str) -> io::Result<()> {
        fs::write(self.root.join("snarf"), text.as_bytes())
    }

    fn poll_events(&mut self) -> io::Result<Vec<RioEvent>> {
        let mut out = Vec::new();
        if let Ok(mut queue) = self.events.lock() {
            out.extend(queue.drain(..));
        }
        if let Ok(text) = fs::read_to_string(self.root.join("snarf"))
            && self.last_snarf.as_deref() != Some(text.as_str())
        {
            self.last_snarf = Some(text.clone());
            out.push(RioEvent::Snarf { text });
        }
        Ok(out)
    }
}

fn parse_wctl_rect(text: &str) -> Option<Rect> {
    let line = text.lines().next()?;
    let mut tokens = line.split_whitespace();
    if tokens.next()? != "r" {
        return None;
    }
    let x0 = tokens.next()?.parse().ok()?;
    let y0 = tokens.next()?.parse().ok()?;
    let x1 = tokens.next()?.parse().ok()?;
    let y1 = tokens.next()?.parse().ok()?;
    Some(Rect::from_coords(x0, y0, x1, y1))
}

fn pump_mouse(
    wid: u32,
    mouse_path: PathBuf,
    wctl_path: PathBuf,
    queue: Arc<Mutex<VecDeque<RioEvent>>>,
) {
    let Ok(mut mouse) = File::open(mouse_path) else {
        return;
    };
    loop {
        let mut packet = [0u8; 49];
        if mouse.read_exact(&mut packet).is_err() {
            push_event(&queue, RioEvent::Close { wid });
            return;
        }
        match MousePacket::parse(&packet) {
            Ok(event) if event.resized => {
                if let Some(rect) =
                    fs::read_to_string(&wctl_path).ok().and_then(|text| parse_wctl_rect(&text))
                {
                    push_event(
                        &queue,
                        RioEvent::Resize {
                            wid,
                            width: clamp_u32(rect.width().saturating_sub(RIO_CHROME_W)),
                            height: clamp_u32(rect.height().saturating_sub(RIO_CHROME_H)),
                        },
                    );
                }
            }
            Ok(event) => push_event(&queue, RioEvent::Mouse { wid, packet: event }),
            Err(_) => {}
        }
    }
}

fn pump_cons(
    wid: u32,
    cons_path: PathBuf,
    consctl_path: PathBuf,
    queue: Arc<Mutex<VecDeque<RioEvent>>>,
) {
    let Ok(mut cons) = File::open(cons_path) else {
        return;
    };
    if let Ok(mut ctl) = OpenOptions::new().write(true).open(consctl_path) {
        let _ = ctl.write_all(b"rawon");
    }
    loop {
        let mut first = [0u8; 1];
        if cons.read_exact(&mut first).is_err() {
            return;
        }
        let width = utf8_width(first[0]);
        let mut bytes = [0u8; 4];
        bytes[0] = first[0];
        if width > 1 && cons.read_exact(&mut bytes[1..width]).is_err() {
            return;
        }
        if let Ok(text) = std::str::from_utf8(&bytes[..width])
            && let Some(rune) = text.chars().next()
        {
            push_event(&queue, RioEvent::Key { wid, rune });
        }
    }
}

fn push_event(queue: &Arc<Mutex<VecDeque<RioEvent>>>, event: RioEvent) {
    if let Ok(mut queue) = queue.lock() {
        queue.push_back(event);
    }
}

fn utf8_width(byte: u8) -> usize {
    match byte {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => 1,
    }
}

/// A failed bridge operation.
#[derive(Debug)]
pub enum BridgeError {
    /// The Wayland frame was malformed.
    Wire(WireError),
    /// The host namespace failed.
    Host(io::Error),
    /// The client sent an object or request the bridge cannot honour.
    Protocol(String),
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wire(err) => write!(f, "Wayland wire error: {err}"),
            Self::Host(err) => write!(f, "rio host error: {err}"),
            Self::Protocol(message) => write!(f, "Wayland protocol error: {message}"),
        }
    }
}

impl std::error::Error for BridgeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Wire(err) => Some(err),
            Self::Host(err) => Some(err),
            Self::Protocol(_) => None,
        }
    }
}

impl From<WireError> for BridgeError {
    fn from(err: WireError) -> Self {
        Self::Wire(err)
    }
}

impl From<io::Error> for BridgeError {
    fn from(err: io::Error) -> Self {
        Self::Host(err)
    }
}

#[derive(Clone, Debug)]
struct ImageBinding {
    id: u32,
    width: u32,
    height: u32,
}

#[derive(Default)]
struct Surface {
    xdg_surface: Option<u32>,
    toplevel: Option<u32>,
    pending_buffer: Option<u32>,
    damage: Option<Rect>,
    mapped: bool,
    rio_wid: Option<u32>,
    width: u32,
    height: u32,
    buffer_scale: i32,
    image: Option<ImageBinding>,
    frame_callbacks: Vec<u32>,
    configured_once: bool,
}

struct Toplevel {
    surface: u32,
    title: String,
    app_id: String,
    activated: bool,
    mapped: bool,
    close_sent: bool,
    last_width: u32,
    last_height: u32,
}

#[derive(Clone, Debug)]
struct BufferInfo {
    pool: u32,
    offset: i32,
    width: i32,
    height: i32,
    stride: i32,
    format: u32,
    gpu_res_id: Option<u32>,
}

/// The proxy state machine.
pub struct Waybridge<H: RioHost> {
    host: H,
    out: VecDeque<Vec<u8>>,
    serial: u32,
    time: u32,
    next_server_id: u32,
    clipboard_text: Option<String>,
    registry: HashSet<u32>,
    compositors: HashSet<u32>,
    wm_bases: HashSet<u32>,
    shms: HashSet<u32>,
    seats: HashSet<u32>,
    regions: HashSet<u32>,
    positioners: HashSet<u32>,
    data_managers: HashSet<u32>,
    data_devices: HashSet<u32>,
    data_sources: HashMap<u32, Vec<String>>,
    selection_source: Option<u32>,
    data_offers: HashSet<u32>,
    surfaces: HashMap<u32, Surface>,
    xdg_surfaces: HashMap<u32, u32>,
    toplevels: HashMap<u32, Toplevel>,
    wid_surfaces: HashMap<u32, u32>,
    pools: HashMap<u32, usize>,
    shm_data: HashMap<u32, Vec<u8>>,
    buffers: HashMap<u32, BufferInfo>,
    pointers: HashSet<u32>,
    keyboards: HashSet<u32>,
    pointer_enter: HashMap<u32, u32>,
    pointer_buttons: HashMap<u32, i32>,
    keyboard_focus: HashMap<u32, u32>,
}

impl<H: RioHost> Waybridge<H> {
    /// Create a bridge over `host`.
    #[must_use]
    pub fn new(host: H) -> Self {
        Self {
            host,
            out: VecDeque::new(),
            serial: 0,
            time: 0,
            next_server_id: 0xffff_0000,
            clipboard_text: None,
            registry: HashSet::new(),
            compositors: HashSet::new(),
            wm_bases: HashSet::new(),
            shms: HashSet::new(),
            seats: HashSet::new(),
            regions: HashSet::new(),
            positioners: HashSet::new(),
            data_managers: HashSet::new(),
            data_devices: HashSet::new(),
            data_sources: HashMap::new(),
            selection_source: None,
            data_offers: HashSet::new(),
            surfaces: HashMap::new(),
            xdg_surfaces: HashMap::new(),
            toplevels: HashMap::new(),
            wid_surfaces: HashMap::new(),
            pools: HashMap::new(),
            shm_data: HashMap::new(),
            buffers: HashMap::new(),
            pointers: HashSet::new(),
            keyboards: HashSet::new(),
            pointer_enter: HashMap::new(),
            pointer_buttons: HashMap::new(),
            keyboard_focus: HashMap::new(),
        }
    }

    /// Borrow the host.
    #[must_use]
    pub fn host(&self) -> &H {
        &self.host
    }

    /// Mutably borrow the host.
    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    /// Take every Wayland frame queued for the client.
    pub fn take_out(&mut self) -> Vec<Vec<u8>> {
        self.out.drain(..).collect()
    }

    /// The last clipboard value received from the host, if any.
    #[must_use]
    pub fn clipboard_text(&self) -> Option<&str> {
        self.clipboard_text.as_deref()
    }

    /// The guest data source currently owning the Wayland selection.
    #[must_use]
    pub fn selection_source(&self) -> Option<u32> {
        self.selection_source
    }

    /// MIME types advertised by the current guest selection source.
    #[must_use]
    pub fn selection_mimes(&self) -> Option<&[String]> {
        self.selection_source.and_then(|source| self.data_sources.get(&source)).map(Vec::as_slice)
    }

    /// Supply the backing bytes for a `wl_shm_pool`.
    ///
    /// A production daemon fills this from the `SCM_RIGHTS` descriptor; tests
    /// (and the in-memory harness) install bytes directly.
    pub fn set_shm_pool_data(&mut self, pool: u32, bytes: Vec<u8>) {
        if let Some(size) = self.pools.get_mut(&pool) {
            *size = (*size).max(bytes.len());
        }
        self.shm_data.insert(pool, bytes);
    }

    /// Mark a `wl_buffer` as backed by a VirtIO-GPU Venus resource.
    pub fn register_gpu_buffer(&mut self, buffer: u32, gpu_res_id: u32) {
        if let Some(info) = self.buffers.get_mut(&buffer) {
            info.gpu_res_id = Some(gpu_res_id);
        }
    }

    /// Publish guest clipboard text to `/dev/snarf`.
    pub fn set_guest_clipboard(&mut self, text: &str) -> Result<(), BridgeError> {
        self.host.set_snarf(text)?;
        self.clipboard_text = Some(text.to_owned());
        Ok(())
    }

    /// Decode and handle one complete frame.
    pub fn handle_frame(&mut self, frame: &[u8]) -> Result<(), BridgeError> {
        let (raw, _) = wl_wire::parse_frame(frame)?;
        self.handle_raw(raw)
    }

    /// Decode and handle the frame at the front of `buf`, returning consumed
    /// bytes. A partial frame yields [`WireError::Truncated`].
    pub fn handle_bytes(&mut self, buf: &[u8]) -> Result<usize, BridgeError> {
        let (raw, consumed) = wl_wire::parse_frame(buf)?;
        self.handle_raw(raw)?;
        Ok(consumed)
    }

    /// Drain host events and translate them into client frames.
    pub fn pump_host(&mut self) -> Result<usize, BridgeError> {
        let events = self.host.poll_events()?;
        let count = events.len();
        for event in events {
            self.handle_host_event(event)?;
        }
        Ok(count)
    }

    /// Delete every mapped host window and clear bridge state.
    pub fn shutdown(&mut self) {
        let mut wids: Vec<u32> = self.wid_surfaces.keys().copied().collect();
        wids.sort_unstable();
        for wid in wids {
            let _ = self.host.wctl(wid, "delete");
        }
        self.wid_surfaces.clear();
        self.surfaces.clear();
        self.toplevels.clear();
        self.xdg_surfaces.clear();
    }

    fn handle_raw(&mut self, raw: RawMessage<'_>) -> Result<(), BridgeError> {
        let interface = self.interface_for(raw.object_id).ok_or_else(|| {
            BridgeError::Protocol(format!("request for unknown object {}", raw.object_id))
        })?;
        let spec = interface
            .request(raw.opcode)
            .ok_or(WireError::UnknownOpcode { interface: interface.name(), opcode: raw.opcode })?;
        let args = wl_wire::decode_args(raw.payload, spec.signature)?;
        self.dispatch(raw.object_id, interface, raw.opcode, &args)
    }

    fn interface_for(&self, id: u32) -> Option<Interface> {
        if id == 1 {
            return Some(Interface::WlDisplay);
        }
        if self.registry.contains(&id) {
            return Some(Interface::WlRegistry);
        }
        if self.compositors.contains(&id) {
            return Some(Interface::WlCompositor);
        }
        if self.regions.contains(&id) {
            return Some(Interface::WlRegion);
        }
        if self.surfaces.contains_key(&id) {
            return Some(Interface::WlSurface);
        }
        if self.shms.contains(&id) {
            return Some(Interface::WlShm);
        }
        if self.pools.contains_key(&id) {
            return Some(Interface::WlShmPool);
        }
        if self.buffers.contains_key(&id) {
            return Some(Interface::WlBuffer);
        }
        if self.wm_bases.contains(&id) {
            return Some(Interface::XdgWmBase);
        }
        if self.positioners.contains(&id) {
            return Some(Interface::XdgPositioner);
        }
        if self.xdg_surfaces.contains_key(&id) {
            return Some(Interface::XdgSurface);
        }
        if self.toplevels.contains_key(&id) {
            return Some(Interface::XdgToplevel);
        }
        if self.seats.contains(&id) {
            return Some(Interface::WlSeat);
        }
        if self.pointers.contains(&id) {
            return Some(Interface::WlPointer);
        }
        if self.keyboards.contains(&id) {
            return Some(Interface::WlKeyboard);
        }
        if self.data_managers.contains(&id) {
            return Some(Interface::WlDataDeviceManager);
        }
        if self.data_devices.contains(&id) {
            return Some(Interface::WlDataDevice);
        }
        if self.data_sources.contains_key(&id) {
            return Some(Interface::WlDataSource);
        }
        if self.data_offers.contains(&id) {
            return Some(Interface::WlDataOffer);
        }
        None
    }

    fn dispatch(
        &mut self,
        object: u32,
        interface: Interface,
        opcode: u16,
        args: &[Arg],
    ) -> Result<(), BridgeError> {
        match (interface, opcode) {
            (Interface::WlDisplay, 0) => {
                let callback = arg_new_id(args, 0)?;
                self.claim_id(callback)?;
                self.send(Event::CallbackDone { callback, callback_data: 0 })?;
                Ok(())
            }
            (Interface::WlDisplay, 1) => {
                let registry = arg_new_id(args, 0)?;
                self.claim_id(registry)?;
                self.registry.insert(registry);
                for (name, interface, version) in GLOBALS {
                    self.send(Event::RegistryGlobal {
                        registry,
                        name: *name,
                        interface: (*interface).to_owned(),
                        version: *version,
                    })?;
                }
                Ok(())
            }
            (Interface::WlDisplay, 2) => Ok(()),
            (Interface::WlRegistry, 0) => self.bind_global(args),
            (Interface::WlCompositor, 0) => {
                let id = arg_new_id(args, 0)?;
                self.claim_id(id)?;
                self.surfaces.insert(id, Surface { buffer_scale: 1, ..Surface::default() });
                Ok(())
            }
            (Interface::WlCompositor, 1) => {
                let id = arg_new_id(args, 0)?;
                self.claim_id(id)?;
                self.regions.insert(id);
                Ok(())
            }
            (Interface::WlRegion, 0) => {
                self.regions.remove(&object);
                Ok(())
            }
            (Interface::WlRegion, 1 | 2) => Ok(()),
            (Interface::WlSurface, 0) => self.destroy_surface(object),
            (Interface::WlSurface, 1) => {
                let buffer = arg_object(args, 0)?;
                if buffer != 0 && !self.buffers.contains_key(&buffer) {
                    return Err(BridgeError::Protocol(format!(
                        "attach to unknown buffer {buffer}"
                    )));
                }
                if let Some(surface) = self.surfaces.get_mut(&object) {
                    surface.pending_buffer = Some(buffer);
                }
                Ok(())
            }
            (Interface::WlSurface, 2 | 9) => {
                let x = arg_i32(args, 0)?;
                let y = arg_i32(args, 1)?;
                let w = arg_i32(args, 2)?;
                let h = arg_i32(args, 3)?;
                if w > 0
                    && h > 0
                    && let Some(surface) = self.surfaces.get_mut(&object)
                {
                    let rect = Rect::from_xywh(x, y, w, h);
                    surface.damage = Some(surface.damage.map_or(rect, |old| old.union(rect)));
                }
                Ok(())
            }
            (Interface::WlSurface, 3) => {
                let callback = arg_new_id(args, 0)?;
                self.claim_id(callback)?;
                if let Some(surface) = self.surfaces.get_mut(&object) {
                    surface.frame_callbacks.push(callback);
                }
                Ok(())
            }
            (Interface::WlSurface, 4 | 5) => Ok(()),
            (Interface::WlSurface, 6) => self.commit_surface(object),
            (Interface::WlSurface, 7) => Ok(()),
            (Interface::WlSurface, 8) => {
                let scale = arg_i32(args, 0)?.max(1);
                if let Some(surface) = self.surfaces.get_mut(&object) {
                    surface.buffer_scale = scale;
                }
                Ok(())
            }
            (Interface::WlSurface, 10) => Ok(()),
            (Interface::WlShm, 0) => {
                let id = arg_new_id(args, 0)?;
                let size = arg_i32(args, 2)?;
                if size < 0 {
                    return Err(BridgeError::Protocol(format!("negative shm pool size {size}")));
                }
                self.claim_id(id)?;
                self.pools.insert(id, size as usize);
                Ok(())
            }
            (Interface::WlShmPool, 0) => {
                let id = arg_new_id(args, 0)?;
                let offset = arg_i32(args, 1)?;
                let width = arg_i32(args, 2)?;
                let height = arg_i32(args, 3)?;
                let stride = arg_i32(args, 4)?;
                let format = arg_u32(args, 5)?;
                if width <= 0 || height <= 0 || stride < width.saturating_mul(4) || offset < 0 {
                    return Err(BridgeError::Protocol(String::from(
                        "invalid wl_shm buffer geometry",
                    )));
                }
                if format != shm_format::ARGB8888 && format != shm_format::XRGB8888 {
                    return Err(BridgeError::Protocol(format!(
                        "unsupported wl_shm format {format}"
                    )));
                }
                if let Some(pool_size) = self.pools.get(&object).copied() {
                    let end = usize::try_from(offset)
                        .unwrap_or(usize::MAX)
                        .saturating_add(
                            usize::try_from(stride)
                                .unwrap_or(0)
                                .saturating_mul(usize::try_from(height - 1).unwrap_or(0)),
                        )
                        .saturating_add(usize::try_from(width).unwrap_or(0).saturating_mul(4));
                    if end > pool_size {
                        return Err(BridgeError::Protocol(format!(
                            "wl_shm buffer ends at {end}, pool is {pool_size}"
                        )));
                    }
                }
                self.claim_id(id)?;
                self.buffers.insert(
                    id,
                    BufferInfo {
                        pool: object,
                        offset,
                        width,
                        height,
                        stride,
                        format,
                        gpu_res_id: None,
                    },
                );
                Ok(())
            }
            (Interface::WlShmPool, 1) => {
                self.pools.remove(&object);
                Ok(())
            }
            (Interface::WlShmPool, 2) => {
                let size = arg_i32(args, 0)?;
                if size < 0 {
                    return Err(BridgeError::Protocol(format!("negative shm pool resize {size}")));
                }
                self.pools.insert(object, size as usize);
                Ok(())
            }
            (Interface::WlBuffer, 0) => {
                self.buffers.remove(&object);
                Ok(())
            }
            (Interface::XdgWmBase, 0) => {
                self.wm_bases.remove(&object);
                Ok(())
            }
            (Interface::XdgWmBase, 1) => {
                let id = arg_new_id(args, 0)?;
                self.claim_id(id)?;
                self.positioners.insert(id);
                Ok(())
            }
            (Interface::XdgWmBase, 2) => {
                let id = arg_new_id(args, 0)?;
                let surface = arg_object(args, 1)?;
                if !self.surfaces.contains_key(&surface) {
                    return Err(BridgeError::Protocol(format!(
                        "xdg_surface for unknown surface {surface}"
                    )));
                }
                if self.surfaces.get(&surface).and_then(|state| state.xdg_surface).is_some() {
                    return Err(BridgeError::Protocol(format!(
                        "surface {surface} already has an xdg_surface"
                    )));
                }
                self.claim_id(id)?;
                self.xdg_surfaces.insert(id, surface);
                if let Some(surface) = self.surfaces.get_mut(&surface) {
                    surface.xdg_surface = Some(id);
                }
                Ok(())
            }
            (Interface::XdgWmBase, 3) => Ok(()),
            (Interface::XdgPositioner, _) => Ok(()),
            (Interface::XdgSurface, 0) => self.destroy_xdg_surface(object),
            (Interface::XdgSurface, 1) => {
                let id = arg_new_id(args, 0)?;
                let surface = self
                    .xdg_surfaces
                    .get(&object)
                    .copied()
                    .ok_or_else(|| BridgeError::Protocol(String::from("stale xdg_surface")))?;
                if self.surfaces.get(&surface).and_then(|state| state.toplevel).is_some() {
                    return Err(BridgeError::Protocol(format!(
                        "surface {surface} already has an xdg_toplevel"
                    )));
                }
                self.claim_id(id)?;
                self.toplevels.insert(
                    id,
                    Toplevel {
                        surface,
                        title: String::new(),
                        app_id: String::new(),
                        activated: false,
                        mapped: false,
                        close_sent: false,
                        last_width: INITIAL_WIDTH,
                        last_height: INITIAL_HEIGHT,
                    },
                );
                if let Some(surface) = self.surfaces.get_mut(&surface) {
                    surface.toplevel = Some(id);
                }
                Ok(())
            }
            (Interface::XdgSurface, 2) => {
                Err(BridgeError::Protocol(String::from("xdg_popup is not bridged")))
            }
            (Interface::XdgSurface, 3) => Ok(()),
            (Interface::XdgSurface, 4) => {
                let _serial = arg_u32(args, 0)?;
                Ok(())
            }
            (Interface::XdgToplevel, 0) => self.destroy_toplevel(object),
            (Interface::XdgToplevel, 1) => Ok(()),
            (Interface::XdgToplevel, 2) => {
                let title = arg_str(args, 0)?.to_owned();
                if let Some(toplevel) = self.toplevels.get_mut(&object) {
                    toplevel.title = title;
                }
                self.relabel_toplevel(object)
            }
            (Interface::XdgToplevel, 3) => {
                let app_id = arg_str(args, 0)?.to_owned();
                if let Some(toplevel) = self.toplevels.get_mut(&object) {
                    toplevel.app_id = app_id;
                }
                self.relabel_toplevel(object)
            }
            (Interface::XdgToplevel, 4..=6) => Ok(()),
            (Interface::XdgToplevel, 7..=13) => Ok(()),
            (Interface::WlSeat, 0) => {
                let id = arg_new_id(args, 0)?;
                self.claim_id(id)?;
                self.pointers.insert(id);
                Ok(())
            }
            (Interface::WlSeat, 1) => {
                let id = arg_new_id(args, 0)?;
                self.claim_id(id)?;
                self.keyboards.insert(id);
                self.send(Event::KeyboardKeymap {
                    keyboard: id,
                    format: keymap_format::NO_KEYMAP,
                    size: 0,
                })?;
                self.send(Event::KeyboardRepeatInfo { keyboard: id, rate: 25, delay: 250 })?;
                if let Some(surface) = self.focused_surface() {
                    self.keyboard_enter(id, surface)?;
                }
                Ok(())
            }
            (Interface::WlSeat, 2) => {
                Err(BridgeError::Protocol(String::from("wl_touch is not bridged")))
            }
            (Interface::WlSeat, 3) => {
                self.seats.remove(&object);
                Ok(())
            }
            (Interface::WlPointer, 0) => Ok(()),
            (Interface::WlPointer, 1) => {
                self.pointers.remove(&object);
                self.pointer_enter.remove(&object);
                self.pointer_buttons.remove(&object);
                Ok(())
            }
            (Interface::WlKeyboard, 0) => {
                self.keyboards.remove(&object);
                self.keyboard_focus.remove(&object);
                Ok(())
            }
            (Interface::WlDataDeviceManager, 0) => {
                let id = arg_new_id(args, 0)?;
                self.claim_id(id)?;
                self.data_sources.insert(id, Vec::new());
                Ok(())
            }
            (Interface::WlDataDeviceManager, 1) => {
                let id = arg_new_id(args, 0)?;
                self.claim_id(id)?;
                self.data_devices.insert(id);
                Ok(())
            }
            (Interface::WlDataDevice, 0) => Ok(()),
            (Interface::WlDataDevice, 1) => {
                let source = arg_object(args, 0)?;
                let _serial = arg_u32(args, 1)?;
                if source == 0 {
                    self.selection_source = None;
                    return Ok(());
                }
                if !self.data_sources.contains_key(&source) {
                    return Err(BridgeError::Protocol(format!(
                        "selection from unknown source {source}"
                    )));
                }
                self.selection_source = Some(source);
                Ok(())
            }
            (Interface::WlDataDevice, 2) => {
                self.data_devices.remove(&object);
                Ok(())
            }
            (Interface::WlDataSource, 0) => {
                let mime = arg_str(args, 0)?.to_owned();
                if let Some(mimes) = self.data_sources.get_mut(&object)
                    && !mimes.contains(&mime)
                {
                    mimes.push(mime);
                }
                Ok(())
            }
            (Interface::WlDataSource, 1) => {
                self.data_sources.remove(&object);
                if self.selection_source == Some(object) {
                    self.selection_source = None;
                }
                Ok(())
            }
            (Interface::WlDataSource, 2) => Ok(()),
            (Interface::WlDataOffer, 0 | 1 | 3 | 4) => Ok(()),
            (Interface::WlDataOffer, 2) => {
                self.data_offers.remove(&object);
                self.send(Event::DeleteId { id: object })?;
                Ok(())
            }
            _ => Err(BridgeError::Protocol(format!(
                "unhandled {} request {opcode}",
                interface.name()
            ))),
        }
    }

    fn bind_global(&mut self, args: &[Arg]) -> Result<(), BridgeError> {
        let name = arg_u32(args, 0)?;
        let interface_name = arg_str(args, 1)?;
        let version = arg_u32(args, 2)?;
        let id = arg_new_id(args, 3)?;
        let Some((_, expected, advertised)) = GLOBALS.iter().find(|global| global.0 == name) else {
            return Err(BridgeError::Protocol(format!("unknown global name {name}")));
        };
        if *expected != interface_name {
            return Err(BridgeError::Protocol(format!(
                "global {name} is {expected}, not {interface_name}"
            )));
        }
        if version == 0 || version > *advertised {
            return Err(BridgeError::Protocol(format!(
                "unsupported {interface_name} version {version}"
            )));
        }
        self.claim_id(id)?;
        match *expected {
            "wl_compositor" => {
                self.compositors.insert(id);
            }
            "wl_shm" => {
                self.shms.insert(id);
                self.send(Event::ShmFormat { shm: id, format: shm_format::ARGB8888 })?;
                self.send(Event::ShmFormat { shm: id, format: shm_format::XRGB8888 })?;
            }
            "wl_seat" => {
                self.seats.insert(id);
                self.send(Event::SeatCapabilities {
                    seat: id,
                    capabilities: seat_capability::POINTER | seat_capability::KEYBOARD,
                })?;
                self.send(Event::SeatName { seat: id, name: String::from("waybridge") })?;
            }
            "xdg_wm_base" => {
                self.wm_bases.insert(id);
            }
            "wl_data_device_manager" => {
                self.data_managers.insert(id);
            }
            _ => return Err(BridgeError::Protocol(format!("unbindable {interface_name}"))),
        }
        Ok(())
    }

    fn commit_surface(&mut self, sid: u32) -> Result<(), BridgeError> {
        let Some(surface) = self.surfaces.get(&sid) else {
            return Err(BridgeError::Protocol(format!("commit for unknown surface {sid}")));
        };
        let buffer_id = surface.pending_buffer;
        let damage = surface.damage;
        let scale = surface.buffer_scale.max(1);
        let toplevel_id = surface.toplevel;
        let callbacks = {
            let surface = self.surfaces.get_mut(&sid).ok_or_else(|| {
                BridgeError::Protocol(format!("commit for unknown surface {sid}"))
            })?;
            surface.pending_buffer = None;
            surface.damage = None;
            std::mem::take(&mut surface.frame_callbacks)
        };

        match buffer_id {
            None => {
                if toplevel_id.is_some() {
                    self.ensure_initial_configure(sid)?;
                }
            }
            Some(0) => self.unmap_surface(sid)?,
            Some(buffer) => self.present_buffer(sid, buffer, damage, scale)?,
        }

        for callback in callbacks {
            self.send(Event::CallbackDone { callback, callback_data: 0 })?;
        }
        Ok(())
    }

    fn ensure_initial_configure(&mut self, sid: u32) -> Result<(), BridgeError> {
        let already = self.surfaces.get(&sid).is_some_and(|surface| surface.configured_once);
        if already {
            return Ok(());
        }
        let Some(toplevel_id) = self.surfaces.get(&sid).and_then(|surface| surface.toplevel) else {
            return Ok(());
        };
        if !self.toplevels.contains_key(&toplevel_id) {
            return Ok(());
        }
        if let Some(surface) = self.surfaces.get_mut(&sid) {
            surface.configured_once = true;
        }
        self.send_configure(toplevel_id, INITIAL_WIDTH, INITIAL_HEIGHT)?;
        Ok(())
    }

    fn present_buffer(
        &mut self,
        sid: u32,
        buffer_id: u32,
        damage: Option<Rect>,
        scale: i32,
    ) -> Result<(), BridgeError> {
        let info = self.buffers.get(&buffer_id).cloned().ok_or_else(|| {
            BridgeError::Protocol(format!("commit with unknown buffer {buffer_id}"))
        })?;
        let width = clamp_u32(info.width / scale).max(1);
        let height = clamp_u32(info.height / scale).max(1);
        let toplevel_id =
            self.surfaces.get(&sid).and_then(|surface| surface.toplevel).ok_or_else(|| {
                BridgeError::Protocol(String::from("buffer commit without xdg_toplevel"))
            })?;
        let (title, app_id) = {
            let toplevel = self
                .toplevels
                .get(&toplevel_id)
                .ok_or_else(|| BridgeError::Protocol(format!("stale toplevel {toplevel_id}")))?;
            (toplevel.title.clone(), toplevel.app_id.clone())
        };

        let (was_mapped, old_width, old_height) = self
            .surfaces
            .get(&sid)
            .map(|surface| (surface.mapped, surface.width, surface.height))
            .unwrap_or((false, 0, 0));
        let existing_wid = self.surfaces.get(&sid).and_then(|surface| surface.rio_wid);
        let (wid, fresh) = match existing_wid {
            Some(wid) => {
                if !was_mapped {
                    let _ = self.host.wctl(wid, "unhide");
                }
                (wid, false)
            }
            None => {
                let wid = self.host.alloc_window(width, height)?;
                self.wid_surfaces.insert(wid, sid);
                (wid, true)
            }
        };
        let resized = fresh || !was_mapped || old_width != width || old_height != height;

        if fresh {
            self.host.wctl(wid, &label_command(&rio_label(&title, &app_id, wid)))?;
        }
        if resized {
            self.host.wctl(wid, &resize_command(width, height))?;
        }
        if let Some(toplevel) = self.toplevels.get_mut(&toplevel_id) {
            toplevel.mapped = true;
            toplevel.activated = true;
            toplevel.last_width = width;
            toplevel.last_height = height;
        }
        if let Some(surface) = self.surfaces.get_mut(&sid) {
            surface.mapped = true;
            surface.rio_wid = Some(wid);
            surface.width = width;
            surface.height = height;
            surface.configured_once = true;
        }
        if !was_mapped {
            let mut keyboards: Vec<u32> = self.keyboards.iter().copied().collect();
            keyboards.sort_unstable();
            for keyboard in keyboards {
                self.keyboard_enter(keyboard, sid)?;
            }
        }

        if let Some(gpu_res_id) = info.gpu_res_id {
            self.host.wctl(
                wid,
                &bind_gpu_command(gpu_res_id, clamp_u32(info.width), clamp_u32(info.height)),
            )?;
        } else {
            self.upload_shm(sid, wid, &info, damage)?;
        }

        self.send(Event::BufferRelease { buffer: buffer_id })?;
        Ok(())
    }

    fn upload_shm(
        &mut self,
        sid: u32,
        wid: u32,
        info: &BufferInfo,
        damage: Option<Rect>,
    ) -> Result<(), BridgeError> {
        let width = clamp_u32(info.width);
        let height = clamp_u32(info.height);
        let pixels = self.pack_shm_pixels(info, width, height);
        let image_id = DRAW_IMAGE_BASE.wrapping_add(wid);
        let old_image = self.surfaces.get(&sid).and_then(|surface| surface.image.clone());
        let needs_alloc =
            old_image.as_ref().is_none_or(|image| image.width != width || image.height != height);
        if needs_alloc {
            if let Some(old) = old_image {
                self.host.draw(wid, &encode_free_image(old.id))?;
            }
            self.host.draw(wid, &encode_alloc_image(image_id, width, height))?;
            if let Some(surface) = self.surfaces.get_mut(&sid) {
                surface.image = Some(ImageBinding { id: image_id, width, height });
            }
        }

        let load = encode_load_pixels(image_id, width, height, &pixels)?;
        self.host.draw(wid, &load)?;

        let dest = self
            .host
            .window_rect(wid)?
            .map(|rect| content_rect(rect, width, height))
            .unwrap_or_else(|| Rect::from_xywh(0, 0, to_i32(width), to_i32(height)));
        let _ = damage;
        self.host.draw(wid, &encode_draw_image(0, image_id, dest))?;
        self.host.draw(wid, b"v")?;
        Ok(())
    }

    fn pack_shm_pixels(&self, info: &BufferInfo, width: u32, height: u32) -> Vec<u8> {
        let row_bytes = usize::try_from(width.saturating_mul(4)).unwrap_or(0);
        let total = row_bytes.saturating_mul(usize::try_from(height).unwrap_or(0));
        let mut out = vec![0u8; total];
        let Some(data) = self.shm_data.get(&info.pool) else {
            make_opaque(&mut out);
            return out;
        };
        let stride = usize::try_from(info.stride.max(0)).unwrap_or(0);
        let offset = usize::try_from(info.offset.max(0)).unwrap_or(0);
        let source_width = usize::try_from(info.width.max(0)).unwrap_or(0);
        let usable_width = source_width.min(usize::try_from(width).unwrap_or(0));
        for y in 0..usize::try_from(height).unwrap_or(0) {
            let src_row = offset.saturating_add(y.saturating_mul(stride));
            let dst_row = y.saturating_mul(row_bytes);
            let copy_bytes = usable_width.saturating_mul(4).min(row_bytes);
            if let Some(src) = data.get(src_row..src_row.saturating_add(copy_bytes))
                && let Some(dst) = out.get_mut(dst_row..dst_row.saturating_add(copy_bytes))
            {
                dst.copy_from_slice(src);
            }
        }
        if info.format == shm_format::XRGB8888 {
            make_opaque(&mut out);
        }
        out
    }

    fn unmap_surface(&mut self, sid: u32) -> Result<(), BridgeError> {
        let hidden_wid = self
            .surfaces
            .get(&sid)
            .filter(|surface| surface.mapped)
            .and_then(|surface| surface.rio_wid);
        if let Some(wid) = hidden_wid {
            let _ = self.host.wctl(wid, "hide");
        }
        if let Some(surface) = self.surfaces.get_mut(&sid) {
            surface.mapped = false;
            if let Some(toplevel_id) = surface.toplevel
                && let Some(toplevel) = self.toplevels.get_mut(&toplevel_id)
            {
                toplevel.mapped = false;
            }
        }
        self.pointer_leave_surface(sid)?;
        self.keyboard_leave_surface(sid)?;
        Ok(())
    }

    fn pointer_leave_surface(&mut self, sid: u32) -> Result<(), BridgeError> {
        let mut pointers: Vec<u32> = self.pointers.iter().copied().collect();
        pointers.sort_unstable();
        for pointer in pointers {
            if self.pointer_enter.get(&pointer).copied() == Some(sid) {
                let serial = self.bump_serial();
                self.send(Event::PointerLeave { pointer, serial, surface: sid })?;
                self.send(Event::PointerFrame { pointer })?;
                self.pointer_enter.remove(&pointer);
                self.pointer_buttons.remove(&pointer);
            }
        }
        Ok(())
    }

    fn keyboard_leave_surface(&mut self, sid: u32) -> Result<(), BridgeError> {
        let mut keyboards: Vec<u32> = self.keyboards.iter().copied().collect();
        keyboards.sort_unstable();
        for keyboard in keyboards {
            self.keyboard_leave(keyboard, sid)?;
        }
        Ok(())
    }

    fn relabel_toplevel(&mut self, toplevel_id: u32) -> Result<(), BridgeError> {
        let Some(toplevel) = self.toplevels.get(&toplevel_id) else {
            return Ok(());
        };
        let surface_id = toplevel.surface;
        let title = toplevel.title.clone();
        let app_id = toplevel.app_id.clone();
        let Some(wid) = self.surface_wid(surface_id) else {
            return Ok(());
        };
        let label = label_command(&rio_label(&title, &app_id, wid));
        self.host.wctl(wid, &label)?;
        Ok(())
    }

    fn surface_wid(&self, sid: u32) -> Option<u32> {
        self.surfaces.get(&sid).and_then(|surface| surface.rio_wid)
    }

    fn send(&mut self, event: Event) -> Result<(), BridgeError> {
        self.out.push_back(event.encode()?);
        Ok(())
    }

    fn claim_id(&self, id: u32) -> Result<(), BridgeError> {
        if id == 0 || id == 1 {
            return Err(BridgeError::Protocol(format!("reserved object id {id}")));
        }
        if self.interface_for(id).is_some() {
            return Err(BridgeError::Protocol(format!("object id {id} is already in use")));
        }
        Ok(())
    }

    fn bump_serial(&mut self) -> u32 {
        self.serial = self.serial.wrapping_add(1);
        if self.serial == 0 {
            self.serial = 1;
        }
        self.serial
    }

    fn alloc_server_id(&mut self) -> u32 {
        for _ in 0..0x1_0000 {
            let id = self.next_server_id;
            self.next_server_id = self.next_server_id.wrapping_add(1);
            if self.next_server_id < 0xffff_0000 {
                self.next_server_id = 0xffff_0000;
            }
            if self.interface_for(id).is_none() {
                return id;
            }
        }
        0
    }

    fn destroy_surface(&mut self, sid: u32) -> Result<(), BridgeError> {
        let Some(surface) = self.surfaces.remove(&sid) else {
            return Ok(());
        };
        self.pointer_leave_surface(sid)?;
        self.keyboard_leave_surface(sid)?;
        if let Some(wid) = surface.rio_wid {
            if let Some(image) = &surface.image {
                let _ = self.host.draw(wid, &encode_free_image(image.id));
            }
            let _ = self.host.wctl(wid, "delete");
            self.wid_surfaces.remove(&wid);
        }
        if let Some(toplevel_id) = surface.toplevel {
            self.toplevels.remove(&toplevel_id);
        }
        if let Some(xdg_surface) = surface.xdg_surface {
            self.xdg_surfaces.remove(&xdg_surface);
        }
        self.xdg_surfaces.retain(|_, surface_id| *surface_id != sid);
        for callback in surface.frame_callbacks {
            self.send(Event::CallbackDone { callback, callback_data: 0 })?;
        }
        Ok(())
    }

    fn destroy_xdg_surface(&mut self, xdg_surface: u32) -> Result<(), BridgeError> {
        let Some(surface_id) = self.xdg_surfaces.remove(&xdg_surface) else {
            return Ok(());
        };
        let toplevel =
            self.surfaces.get_mut(&surface_id).and_then(|surface| surface.toplevel.take());
        if let Some(toplevel) = toplevel {
            self.destroy_toplevel(toplevel)?;
        }
        if let Some(surface) = self.surfaces.get_mut(&surface_id) {
            surface.xdg_surface = None;
        }
        Ok(())
    }

    fn destroy_toplevel(&mut self, toplevel_id: u32) -> Result<(), BridgeError> {
        let Some(toplevel) = self.toplevels.remove(&toplevel_id) else {
            return Ok(());
        };
        if let Some(surface) = self.surfaces.get_mut(&toplevel.surface) {
            surface.toplevel = None;
            surface.mapped = false;
            if let Some(image) = surface.image.take()
                && let Some(wid) = surface.rio_wid
            {
                let _ = self.host.draw(wid, &encode_free_image(image.id));
            }
            if let Some(wid) = surface.rio_wid.take() {
                let _ = self.host.wctl(wid, "delete");
                self.wid_surfaces.remove(&wid);
            }
        }
        self.pointer_leave_surface(toplevel.surface)?;
        self.keyboard_leave_surface(toplevel.surface)?;
        Ok(())
    }

    fn send_configure(
        &mut self,
        toplevel_id: u32,
        width: u32,
        height: u32,
    ) -> Result<(), BridgeError> {
        let Some(toplevel) = self.toplevels.get(&toplevel_id) else {
            return Ok(());
        };
        let surface_id = toplevel.surface;
        let activated = toplevel.activated;
        let mut states = Vec::new();
        if activated {
            states.push(toplevel_state::ACTIVATED);
        }
        let serial = self.bump_serial();
        self.send(Event::ToplevelConfigure {
            toplevel: toplevel_id,
            width: to_i32(width.max(1)),
            height: to_i32(height.max(1)),
            states,
        })?;
        if let Some(xdg_surface) =
            self.surfaces.get(&surface_id).and_then(|surface| surface.xdg_surface)
        {
            self.send(Event::XdgSurfaceConfigure { xdg_surface, serial })?;
        }
        Ok(())
    }

    fn focused_surface(&self) -> Option<u32> {
        let mut ids: Vec<u32> = self.toplevels.keys().copied().collect();
        ids.sort_unstable();
        ids.into_iter().find_map(|id| {
            let toplevel = self.toplevels.get(&id)?;
            (toplevel.activated && toplevel.mapped).then_some(toplevel.surface)
        })
    }

    fn keyboard_enter(&mut self, keyboard: u32, sid: u32) -> Result<(), BridgeError> {
        if self.keyboard_focus.get(&keyboard).copied() == Some(sid) {
            return Ok(());
        }
        let serial = self.bump_serial();
        self.send(Event::KeyboardEnter { keyboard, serial, surface: sid, keys: Vec::new() })?;
        let serial = self.bump_serial();
        self.send(Event::KeyboardModifiers {
            keyboard,
            serial,
            depressed: 0,
            latched: 0,
            locked: 0,
            group: 0,
        })?;
        self.keyboard_focus.insert(keyboard, sid);
        Ok(())
    }

    fn keyboard_leave(&mut self, keyboard: u32, sid: u32) -> Result<(), BridgeError> {
        if self.keyboard_focus.get(&keyboard).copied() != Some(sid) {
            return Ok(());
        }
        let serial = self.bump_serial();
        self.send(Event::KeyboardLeave { keyboard, serial, surface: sid })?;
        let serial = self.bump_serial();
        self.send(Event::KeyboardModifiers {
            keyboard,
            serial,
            depressed: 0,
            latched: 0,
            locked: 0,
            group: 0,
        })?;
        self.keyboard_focus.remove(&keyboard);
        Ok(())
    }

    fn handle_host_event(&mut self, event: RioEvent) -> Result<(), BridgeError> {
        match event {
            RioEvent::Resize { wid, width, height } => {
                let Some(sid) = self.wid_surfaces.get(&wid).copied() else {
                    return Ok(());
                };
                let Some(toplevel_id) =
                    self.surfaces.get(&sid).and_then(|surface| surface.toplevel)
                else {
                    return Ok(());
                };
                if let Some(surface) = self.surfaces.get_mut(&sid) {
                    surface.width = width;
                    surface.height = height;
                }
                if let Some(toplevel) = self.toplevels.get_mut(&toplevel_id) {
                    toplevel.last_width = width;
                    toplevel.last_height = height;
                }
                self.send_configure(toplevel_id, width, height)
            }
            RioEvent::Focus { wid, focused } => {
                let Some(sid) = self.wid_surfaces.get(&wid).copied() else {
                    return Ok(());
                };
                let Some(toplevel_id) =
                    self.surfaces.get(&sid).and_then(|surface| surface.toplevel)
                else {
                    return Ok(());
                };
                let (width, height) = if let Some(toplevel) = self.toplevels.get_mut(&toplevel_id) {
                    toplevel.activated = focused;
                    (toplevel.last_width, toplevel.last_height)
                } else {
                    (INITIAL_WIDTH, INITIAL_HEIGHT)
                };
                self.send_configure(toplevel_id, width, height)?;
                let mut keyboards: Vec<u32> = self.keyboards.iter().copied().collect();
                keyboards.sort_unstable();
                for keyboard in keyboards {
                    if focused {
                        self.keyboard_enter(keyboard, sid)?;
                    } else {
                        self.keyboard_leave(keyboard, sid)?;
                    }
                }
                Ok(())
            }
            RioEvent::Close { wid } => {
                let Some(sid) = self.wid_surfaces.get(&wid).copied() else {
                    return Ok(());
                };
                let Some(toplevel_id) =
                    self.surfaces.get(&sid).and_then(|surface| surface.toplevel)
                else {
                    return Ok(());
                };
                let Some(toplevel) = self.toplevels.get_mut(&toplevel_id) else {
                    return Ok(());
                };
                if !toplevel.close_sent {
                    toplevel.close_sent = true;
                    self.send(Event::ToplevelClose { toplevel: toplevel_id })?;
                }
                Ok(())
            }
            RioEvent::Mouse { wid, packet } => {
                self.time = packet.msec;
                let Some(sid) = self.wid_surfaces.get(&wid).copied() else {
                    return Ok(());
                };
                if packet.resized {
                    return Ok(());
                }
                self.pointer_event(sid, packet)
            }
            RioEvent::Key { wid, rune } => {
                let Some(sid) = self.wid_surfaces.get(&wid).copied() else {
                    return Ok(());
                };
                self.keyboard_event(sid, rune)
            }
            RioEvent::Snarf { text } => self.snarf_event(text),
        }
    }

    fn pointer_event(&mut self, sid: u32, packet: MousePacket) -> Result<(), BridgeError> {
        let mut pointers: Vec<u32> = self.pointers.iter().copied().collect();
        pointers.sort_unstable();
        let x = Fixed::from_int(packet.x);
        let y = Fixed::from_int(packet.y);
        for pointer in pointers {
            let entered = self.pointer_enter.get(&pointer).copied();
            if entered != Some(sid) {
                if let Some(old) = entered {
                    let serial = self.bump_serial();
                    self.send(Event::PointerLeave { pointer, serial, surface: old })?;
                }
                let serial = self.bump_serial();
                self.send(Event::PointerEnter { pointer, serial, surface: sid, x, y })?;
                self.pointer_enter.insert(pointer, sid);
            }
            self.send(Event::PointerMotion { pointer, time: self.time, x, y })?;
            let previous = self.pointer_buttons.get(&pointer).copied().unwrap_or(0);
            for (bit, code) in [(1, BTN_LEFT), (2, BTN_MIDDLE), (4, BTN_RIGHT)] {
                let was = previous & bit != 0;
                let is = packet.buttons & bit != 0;
                if was != is {
                    let serial = self.bump_serial();
                    self.send(Event::PointerButton {
                        pointer,
                        serial,
                        time: self.time,
                        button: code,
                        state: if is { button_state::PRESSED } else { button_state::RELEASED },
                    })?;
                }
            }
            if packet.buttons & SCROLL_UP != 0 || packet.buttons & SCROLL_DOWN != 0 {
                self.send(Event::PointerAxisSource {
                    pointer,
                    axis_source: wl_wire::axis_source::WHEEL,
                })?;
                if packet.buttons & SCROLL_UP != 0 {
                    self.send(Event::PointerAxis {
                        pointer,
                        time: self.time,
                        axis: wl_wire::pointer_axis::VERTICAL,
                        value: Fixed::from_f64(-10.0),
                    })?;
                }
                if packet.buttons & SCROLL_DOWN != 0 {
                    self.send(Event::PointerAxis {
                        pointer,
                        time: self.time,
                        axis: wl_wire::pointer_axis::VERTICAL,
                        value: Fixed::from_f64(10.0),
                    })?;
                }
            }
            self.pointer_buttons.insert(pointer, packet.buttons & 7);
            self.send(Event::PointerFrame { pointer })?;
        }
        Ok(())
    }

    fn keyboard_event(&mut self, sid: u32, rune: char) -> Result<(), BridgeError> {
        let stroke = keymap::plan9_rune_to_evdev(rune);
        let mut keyboards: Vec<u32> = self.keyboards.iter().copied().collect();
        keyboards.sort_unstable();
        for keyboard in keyboards {
            if self.keyboard_focus.get(&keyboard).copied() != Some(sid) {
                continue;
            }
            let depressed = stroke.modifiers();
            let serial = self.bump_serial();
            self.send(Event::KeyboardModifiers {
                keyboard,
                serial,
                depressed,
                latched: 0,
                locked: 0,
                group: 0,
            })?;
            if stroke.shift {
                self.send_key_down(keyboard, keymap::code::LEFTSHIFT)?;
            }
            if stroke.ctrl {
                self.send_key_down(keyboard, keymap::code::LEFTCTRL)?;
            }
            self.send_key_down(keyboard, stroke.code)?;
            self.send_key_up(keyboard, stroke.code)?;
            if stroke.ctrl {
                self.send_key_up(keyboard, keymap::code::LEFTCTRL)?;
            }
            if stroke.shift {
                self.send_key_up(keyboard, keymap::code::LEFTSHIFT)?;
            }
            let serial = self.bump_serial();
            self.send(Event::KeyboardModifiers {
                keyboard,
                serial,
                depressed: 0,
                latched: 0,
                locked: 0,
                group: 0,
            })?;
        }
        Ok(())
    }

    fn send_key_down(&mut self, keyboard: u32, key: u32) -> Result<(), BridgeError> {
        let serial = self.bump_serial();
        self.send(Event::KeyboardKey {
            keyboard,
            serial,
            time: self.time,
            key,
            state: key_state::PRESSED,
        })
    }

    fn send_key_up(&mut self, keyboard: u32, key: u32) -> Result<(), BridgeError> {
        let serial = self.bump_serial();
        self.send(Event::KeyboardKey {
            keyboard,
            serial,
            time: self.time,
            key,
            state: key_state::RELEASED,
        })
    }

    fn snarf_event(&mut self, text: String) -> Result<(), BridgeError> {
        self.clipboard_text = Some(text);
        let mut devices: Vec<u32> = self.data_devices.iter().copied().collect();
        devices.sort_unstable();
        for device in devices {
            let offer = self.alloc_server_id();
            self.data_offers.insert(offer);
            self.send(Event::DataDeviceDataOffer { device, id: offer })?;
            for mime in CLIPBOARD_MIMES {
                self.send(Event::DataOfferOffer { offer, mime: (*mime).to_owned() })?;
            }
            self.send(Event::DataDeviceSelection { device, id: offer })?;
        }
        Ok(())
    }
}

fn arg_u32(args: &[Arg], index: usize) -> Result<u32, BridgeError> {
    args.get(index)
        .and_then(Arg::as_u32)
        .ok_or_else(|| BridgeError::Protocol(format!("missing uint argument {index}")))
}

fn arg_i32(args: &[Arg], index: usize) -> Result<i32, BridgeError> {
    args.get(index)
        .and_then(Arg::as_i32)
        .ok_or_else(|| BridgeError::Protocol(format!("missing int argument {index}")))
}

fn arg_new_id(args: &[Arg], index: usize) -> Result<u32, BridgeError> {
    match args.get(index) {
        Some(Arg::NewId(id)) => Ok(*id),
        _ => Err(BridgeError::Protocol(format!("missing new_id argument {index}"))),
    }
}

fn arg_object(args: &[Arg], index: usize) -> Result<u32, BridgeError> {
    match args.get(index) {
        Some(Arg::Object(id)) => Ok(*id),
        _ => Err(BridgeError::Protocol(format!("missing object argument {index}"))),
    }
}

fn arg_str(args: &[Arg], index: usize) -> Result<&str, BridgeError> {
    args.get(index)
        .and_then(Arg::as_str)
        .ok_or_else(|| BridgeError::Protocol(format!("missing string argument {index}")))
}

fn to_i32(value: u32) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

fn clamp_u32(value: i32) -> u32 {
    u32::try_from(value.max(0)).unwrap_or(0)
}

/// The exact `rio` resize line for a content size.
#[must_use]
pub fn resize_command(width: u32, height: u32) -> String {
    let outer_w = i64::from(width).saturating_add(i64::from(RIO_CHROME_W));
    let outer_h = i64::from(height).saturating_add(i64::from(RIO_CHROME_H));
    format!("resize -dx {} -dy {}", clamp_i64(outer_w), clamp_i64(outer_h))
}

/// The exact three-argument `rio` `bind-gpu` line.
#[must_use]
pub fn bind_gpu_command(gpu_res_id: u32, width: u32, height: u32) -> String {
    format!("bind-gpu {gpu_res_id} {width} {height}")
}

/// The exact `new` line for a child window, including chrome.
#[must_use]
pub fn new_command(width: u32, height: u32) -> String {
    let outer_w = i64::from(width).saturating_add(i64::from(RIO_CHROME_W));
    let outer_h = i64::from(height).saturating_add(i64::from(RIO_CHROME_H));
    format!("new -dx {} -dy {}", clamp_i64(outer_w), clamp_i64(outer_h))
}

/// The exact `move` line for a window's top-left corner.
#[must_use]
pub fn move_command(x: i32, y: i32) -> String {
    format!("move -minx {x} -miny {y}")
}

/// A `label` line with the `(Linux)` suffix expected by GPUI `rio`.
#[must_use]
pub fn label_command(label: &str) -> String {
    let clean = sanitize_label(label);
    format!("label {clean}")
}

/// Build the `rio` titlebar label for a Wayland toplevel.
#[must_use]
pub fn rio_label(title: &str, app_id: &str, wid: u32) -> String {
    let base = if !title.trim().is_empty() {
        title.trim().to_owned()
    } else if !app_id.trim().is_empty() {
        app_id.trim().to_owned()
    } else {
        format!("Wayland #{wid}")
    };
    let base = sanitize_label(&base);
    if base.ends_with(LINUX_LABEL_SUFFIX) { base } else { format!("{base}{LINUX_LABEL_SUFFIX}") }
}

fn sanitize_label(label: &str) -> String {
    let clean: String =
        label.chars().map(|ch| if ch.is_control() { ' ' } else { ch }).take(240).collect();
    let clean = clean.trim();
    if clean.is_empty() { String::from("Wayland") } else { clean.to_owned() }
}

fn clamp_i64(value: i64) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

fn content_rect(outer: Rect, width: u32, height: u32) -> Rect {
    Rect::from_xywh(
        outer.x0.saturating_add(RIO_BORDER),
        outer.y0.saturating_add(RIO_BORDER).saturating_add(RIO_TITLEBAR),
        to_i32(width),
        to_i32(height),
    )
}

fn make_opaque(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        if let Some(alpha) = pixel.get_mut(3) {
            *alpha = 0xff;
        }
    }
}

fn encode_free_image(id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(5);
    out.push(b'f');
    out.extend_from_slice(&id.to_le_bytes());
    out
}

/// Plan 9 `ARGB32` ("a8r8g8b8"): its little-endian word is wl_shm ARGB8888,
/// so shm rows load as B,G,R,A without a swizzle.
const CHAN_ARGB32: u32 = 0x4808_1828;

fn encode_alloc_image(id: u32, width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(51);
    out.push(b'b');
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.push(0);
    out.extend_from_slice(&CHAN_ARGB32.to_le_bytes());
    out.push(0);
    push_rect(&mut out, Rect::from_xywh(0, 0, to_i32(width), to_i32(height)));
    out.extend_from_slice(&(-CLIP_BIG).to_le_bytes());
    out.extend_from_slice(&(-CLIP_BIG).to_le_bytes());
    out.extend_from_slice(&CLIP_BIG.to_le_bytes());
    out.extend_from_slice(&CLIP_BIG.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out
}

fn encode_load_pixels(
    id: u32,
    width: u32,
    height: u32,
    pixels: &[u8],
) -> Result<Vec<u8>, BridgeError> {
    let expected = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        .and_then(|count| count.checked_mul(4))
        .ok_or_else(|| BridgeError::Protocol(String::from("pixel rectangle overflow")))?;
    if pixels.len() != expected {
        return Err(BridgeError::Protocol(format!(
            "pixel payload {} bytes, expected {expected}",
            pixels.len()
        )));
    }
    let mut out = Vec::with_capacity(21 + pixels.len());
    out.push(b'y');
    out.extend_from_slice(&id.to_le_bytes());
    push_rect(&mut out, Rect::from_xywh(0, 0, to_i32(width), to_i32(height)));
    out.extend_from_slice(pixels);
    Ok(out)
}

/// draw(3) `d`: dst src mask R sp mp (45 bytes); mask 0, both points zero.
fn encode_draw_image(dst: u32, src: u32, rect: Rect) -> Vec<u8> {
    let mut out = Vec::with_capacity(45);
    out.push(b'd');
    out.extend_from_slice(&dst.to_le_bytes());
    out.extend_from_slice(&src.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    push_rect(&mut out, rect);
    out.extend_from_slice(&[0u8; 16]);
    out
}

fn push_rect(out: &mut Vec<u8>, rect: Rect) {
    out.extend_from_slice(&rect.x0.to_le_bytes());
    out.extend_from_slice(&rect.y0.to_le_bytes());
    out.extend_from_slice(&rect.x1.to_le_bytes());
    out.extend_from_slice(&rect.y1.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_packets_round_trip_with_chords_and_resize() {
        for resized in [false, true] {
            let packet = MousePacket { x: -12, y: 345, buttons: 7, msec: 1150, resized };
            let bytes = packet.encode_49b().unwrap();
            assert_eq!(bytes.len(), 49);
            assert_eq!(bytes[0], if resized { b'r' } else { b'm' });
            assert_eq!(MousePacket::parse(&bytes).unwrap(), packet);
        }
    }

    #[test]
    fn malformed_mouse_packets_are_rejected() {
        assert!(MousePacket::parse(b"m").is_err());
        let mut bytes = MousePacket::default().encode_49b().unwrap();
        bytes[0] = b'x';
        assert!(MousePacket::parse(&bytes).is_err());
        bytes[0] = b'm';
        bytes[1..13].copy_from_slice(b"not-a-number");
        assert!(MousePacket::parse(&bytes).is_err());
    }

    #[test]
    fn wctl_commands_match_the_rio_verbs() {
        assert_eq!(bind_gpu_command(2051, 1280, 800), "bind-gpu 2051 1280 800");
        assert_eq!(new_command(200, 150), "new -dx 208 -dy 180");
        assert_eq!(move_command(96, 80), "move -minx 96 -miny 80");
        assert_eq!(resize_command(800, 600), "resize -dx 808 -dy 630");
        assert_eq!(resize_command(1, 1), "resize -dx 9 -dy 31");
        assert_eq!(label_command("Firefox"), "label Firefox");
        assert_eq!(rio_label("Firefox", "", 100), "Firefox (Linux)");
        assert_eq!(rio_label("", "org.example.App", 100), "org.example.App (Linux)");
        assert_eq!(rio_label("", "", 100), "Wayland #100 (Linux)");
    }

    #[test]
    fn labels_cannot_inject_extra_wctl_lines() {
        assert_eq!(label_command("evil\nlabel pwned"), "label evil label pwned");
        assert_eq!(label_command("a\rb\tc"), "label a b c");
        assert_eq!(rio_label("Firefox (Linux)", "", 1), "Firefox (Linux)");
    }

    #[test]
    fn rectangles_union_and_intersect_safely() {
        let a = Rect::from_coords(0, 0, 10, 10);
        let b = Rect::from_coords(-5, 5, 5, 20);
        assert_eq!(a.union(b), Rect::from_coords(-5, 0, 10, 20));
        assert_eq!(a.intersect(b), Rect::from_coords(0, 5, 5, 10));
        assert_eq!(a.union(Rect::default()), a);
        assert!(Rect::from_coords(0, 0, 0, 0).is_empty());
    }

    #[test]
    fn content_rect_subtracts_rio_chrome() {
        let outer = Rect::from_coords(96, 80, 304, 260);
        assert_eq!(content_rect(outer, 200, 150), Rect::from_coords(100, 106, 300, 256));
    }
}
