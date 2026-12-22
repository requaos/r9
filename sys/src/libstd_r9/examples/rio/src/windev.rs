//! Per-window Plan 9 `/dev` 9P2000 server, mounted on `/mnt/wsys` and bound
//! `MBEFORE` on `/dev` inside each `rio` window's private namespace
//! (`rfork(RFNAMEG)`), as Harvey rio's `filsysmount`.
//!
//! Exposes `winname`, `winid`, `window`, `wctl`, `mouse`, `cons`, `consctl`,
//! `label`, `snarf`, the read-only `scroll` wheel step and Harvey's `cursor`,
//! `screen`, `text`, `wdir` and `wsys/` (every window's directory by id).
//! Blocking `Tread`s on `mouse` and `cons` run off the
//! dispatch loop so concurrent readers (e.g. a GUI app reading `/dev/mouse` on
//! one thread and `/dev/cons` on another) never head-of-line block each other.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, Read, Write};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

use r9_9p::{
    DMDIR, HEADER_LEN, IO_HDR_SZ, Msg, NOFID, Qid, Stat, VERSION, read_message, write_message,
};
use r9_draw::geom::Rectangle;
use r9_draw::input::MouseEvent;

use crate::mousequeue::{MouseQueue, PushOutcome};
use crate::scroll::SharedScroll;
use crate::window::WinId;

/// Asynchronous notices sent from a window's 9P `/dev` server back to `rio`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WinDevNotice {
    /// A GUI client opened (`true`) or closed (`false`) `/dev/mouse` (or raw `/dev/consctl`).
    GuiChanged { win_id: WinId, active: bool },
    /// `/dev/mouse` gained its first open (`true`) or lost its last (`false`), independent of raw cons.
    MouseChanged { win_id: WinId, open: bool },
    /// Text written directly to this window's `/dev/cons`.
    ConsWrite { win_id: WinId, text: String },
    /// A `wctl` verb written to this window's `/dev/wctl`.
    Wctl { win_id: WinId, command: String },
    /// The window's `/dev/label` was updated.
    Label { win_id: WinId, label: String },
    /// `/dev/cursor` was written: the window's cursor, or `None` for rio's arrow.
    Cursor { win_id: WinId, cursor: Option<WinCursor> },
    /// A control command written to `/dev/wsys/vdesk`.
    Vdesk { command: String },
}

/// A Plan 9 `Cursor` as `/dev/cursor` takes it: the hot-spot offset, then 16
/// rows of 16 bits of `clr` (white) and of `set` (black), big-endian.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WinCursor {
    pub offset: (i32, i32),
    pub clr: [u8; 32],
    pub set: [u8; 32],
}

/// The bytes Harvey's `xfidwrite` reads a cursor from: two longs and two
/// 32-byte bitmaps.
pub const CURSOR_BYTES: usize = 2 * 4 + 2 * 2 * 16;

impl WinCursor {
    /// The cursor a write gives: fewer than [`CURSOR_BYTES`] is the reset.
    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < CURSOR_BYTES {
            return None;
        }
        let long = |at: usize| i32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
        let mut clr = [0u8; 32];
        let mut set = [0u8; 32];
        clr.copy_from_slice(&data[8..40]);
        set.copy_from_slice(&data[40..72]);
        Some(Self { offset: (long(0), long(4)), clr, set })
    }

    /// Pixel `(x, y)` of the 16×16 cursor: black where `set`, else white
    /// where `clr`, else transparent (`None`).
    pub fn pixel(&self, x: usize, y: usize) -> Option<bool> {
        let byte = y * 2 + x / 8;
        let bit = 0x80 >> (x % 8);
        if self.set[byte] & bit != 0 {
            Some(true)
        } else if self.clr[byte] & bit != 0 {
            Some(false)
        } else {
            None
        }
    }
}

/// Serves `/dev/screen`: the whole screen as an uncompressed image(6) file.
pub type ScreenSource = Arc<dyn Fn() -> Option<Vec<u8>> + Send + Sync>;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum DevNode {
    Root,
    WinName,
    WinId,
    Window,
    Wctl,
    Mouse,
    Cons,
    ConsCtl,
    Label,
    Snarf,
    Scroll,
    Cursor,
    Screen,
    Text,
    Wdir,
    Wsys,
    Vdesk,
    VdeskMap,
}

impl DevNode {
    const CHILDREN: [DevNode; 15] = [
        DevNode::Cons,
        DevNode::Cursor,
        DevNode::ConsCtl,
        DevNode::WinId,
        DevNode::WinName,
        DevNode::Label,
        DevNode::Mouse,
        DevNode::Screen,
        DevNode::Scroll,
        DevNode::Snarf,
        DevNode::Text,
        DevNode::Wdir,
        DevNode::Wctl,
        DevNode::Window,
        DevNode::Wsys,
    ];

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "winname" => Some(Self::WinName),
            "winid" => Some(Self::WinId),
            "window" => Some(Self::Window),
            "wctl" => Some(Self::Wctl),
            "mouse" => Some(Self::Mouse),
            "cons" => Some(Self::Cons),
            "consctl" => Some(Self::ConsCtl),
            "label" => Some(Self::Label),
            "snarf" => Some(Self::Snarf),
            "scroll" => Some(Self::Scroll),
            "cursor" => Some(Self::Cursor),
            "screen" => Some(Self::Screen),
            "text" => Some(Self::Text),
            "wdir" => Some(Self::Wdir),
            "wsys" => Some(Self::Wsys),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Root => "/",
            Self::WinName => "winname",
            Self::WinId => "winid",
            Self::Window => "window",
            Self::Wctl => "wctl",
            Self::Mouse => "mouse",
            Self::Cons => "cons",
            Self::ConsCtl => "consctl",
            Self::Label => "label",
            Self::Snarf => "snarf",
            Self::Scroll => "scroll",
            Self::Cursor => "cursor",
            Self::Screen => "screen",
            Self::Text => "text",
            Self::Wdir => "wdir",
            Self::Wsys => "wsys",
            Self::Vdesk => "vdesk",
            Self::VdeskMap => "vdeskmap",
        }
    }

    fn is_dir(self) -> bool {
        matches!(self, Self::Root | Self::Wsys)
    }

    /// Opened for reading only.
    fn read_only(self) -> bool {
        matches!(
            self,
            Self::Root
                | Self::WinName
                | Self::WinId
                | Self::Window
                | Self::Mouse
                | Self::Scroll
                | Self::Screen
                | Self::Text
                | Self::Wsys
                | Self::VdeskMap
        )
    }

    fn qid_path(self, win_id: WinId) -> u64 {
        let code = match self {
            Self::Root => 1,
            Self::WinName => 2,
            Self::WinId => 3,
            Self::Window => 4,
            Self::Wctl => 5,
            Self::Mouse => 6,
            Self::Cons => 7,
            Self::ConsCtl => 8,
            Self::Label => 9,
            Self::Snarf => 10,
            Self::Scroll => 11,
            Self::Cursor => 12,
            Self::Screen => 13,
            Self::Text => 14,
            Self::Wdir => 15,
            Self::Wsys => 16,
            Self::Vdesk => 17,
            Self::VdeskMap => 18,
        };
        (u64::from(win_id) << 16) | code
    }

    fn qid(self, win_id: WinId) -> Qid {
        Qid { r#type: if self.is_dir() { 0x80 } else { 0 }, vers: 0, path: self.qid_path(win_id) }
    }

    fn mode(self) -> u32 {
        match self {
            Self::Root | Self::Wsys => DMDIR | 0o555,
            Self::WinName
            | Self::WinId
            | Self::Window
            | Self::Mouse
            | Self::Scroll
            | Self::Screen
            | Self::Text
            | Self::VdeskMap => 0o444,
            Self::Wctl
            | Self::Cons
            | Self::ConsCtl
            | Self::Label
            | Self::Snarf
            | Self::Cursor
            | Self::Wdir
            | Self::Vdesk => 0o666,
        }
    }
}

/// Plan 9's `cleanname`: `.` and empty elements dropped, `..` taken back.
pub fn cleanname(path: &str) -> String {
    let rooted = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

/// Harvey's `Qwdir` write: one trailing newline dropped, a rooted name
/// replaces the directory and any other is taken relative to it.
pub fn apply_wdir(dir: &str, data: &[u8]) -> Option<String> {
    let data = data.strip_suffix(b"\n").unwrap_or(data);
    if data.is_empty() {
        return None;
    }
    let name = String::from_utf8_lossy(data);
    if name.starts_with('/') {
        Some(name.into_owned())
    } else {
        Some(cleanname(&format!("{dir}/{name}")))
    }
}

struct WinDevInner {
    win_id: WinId,
    winname: String,
    inner_rect: Rectangle,
    /// Harvey's `w->screenr`: the whole window, border included; `wctl` reports it.
    screen_rect: Option<Rectangle>,
    label: String,
    focused: bool,
    hidden: bool,
    mouse: MouseQueue,
    scroll: SharedScroll,
    mouse_opens: usize,
    cons_queue: VecDeque<u8>,
    cons_raw: bool,
    consctl_opens: usize,
    // Outstanding blocking reads by serial; serials never repeat, unlike reused 9P tags.
    active_reads: BTreeMap<u64, (u32, u16)>,
    flushed: BTreeSet<u64>,
    // Per-open readers by fid, so one blocked fid never stalls another; a closed window drops them.
    readers: BTreeMap<u32, Sender<ReadReq>>,
    closed: bool,
    /// Harvey's `wcontents`: the window's whole text, kept current by rio.
    text: String,
    /// Harvey's `w->dir`: the window's working directory.
    dir: String,
    cursor: Option<WinCursor>,
}

impl WinDevInner {
    fn gui_active(&self) -> bool {
        self.mouse_opens > 0 || self.cons_raw
    }

    fn finish_read(&mut self, serial: u64) {
        self.active_reads.remove(&serial);
        self.flushed.remove(&serial);
    }
}

/// Shared state between `rio`'s main loop and a window's 9P `/dev` server.
pub struct WinDevShared {
    inner: Mutex<WinDevInner>,
    mouse_cv: Condvar,
    cons_cv: Condvar,
    snarf: Arc<Mutex<Vec<u8>>>,
}

impl WinDevShared {
    pub fn new(
        win_id: WinId,
        winname: String,
        inner_rect: Rectangle,
        label: String,
        snarf: Arc<Mutex<Vec<u8>>>,
    ) -> Self {
        Self {
            inner: Mutex::new(WinDevInner {
                win_id,
                winname,
                inner_rect,
                screen_rect: None,
                label,
                focused: true,
                hidden: false,
                mouse: MouseQueue::new(),
                scroll: SharedScroll::default(),
                mouse_opens: 0,
                cons_queue: VecDeque::new(),
                cons_raw: false,
                consctl_opens: 0,
                active_reads: BTreeMap::new(),
                flushed: BTreeSet::new(),
                readers: BTreeMap::new(),
                closed: false,
                text: String::new(),
                dir: "/".into(),
                cursor: None,
            }),
            mouse_cv: Condvar::new(),
            cons_cv: Condvar::new(),
            snarf,
        }
    }

    fn lock(&self) -> MutexGuard<'_, WinDevInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn win_id(&self) -> WinId {
        self.lock().win_id
    }

    pub fn winname(&self) -> String {
        self.lock().winname.clone()
    }

    /// Serve `scroll` from `source`, typically one value shared by every window.
    pub fn set_scroll_source(&self, source: SharedScroll) {
        self.lock().scroll = source;
    }

    pub fn scroll_source(&self) -> SharedScroll {
        self.lock().scroll.clone()
    }

    /// What `/dev/text` serves: the window's transcript and input line.
    pub fn set_text(&self, text: String) {
        self.lock().text = text;
    }

    /// What `/dev/wdir` starts as: Harvey's window directory, rio's own.
    pub fn set_dir(&self, dir: String) {
        self.lock().dir = dir;
    }

    pub fn dir(&self) -> String {
        self.lock().dir.clone()
    }

    pub fn cursor(&self) -> Option<WinCursor> {
        self.lock().cursor
    }

    /// True while `/dev/mouse` is open or `/dev/consctl` is raw.
    pub fn is_gui_active(&self) -> bool {
        self.lock().gui_active()
    }

    /// True while at least one fid has `/dev/mouse` open.
    pub fn is_mouse_open(&self) -> bool {
        self.lock().mouse_opens > 0
    }

    /// True while `/dev/consctl` is in raw mode.
    pub fn is_cons_raw(&self) -> bool {
        self.lock().cons_raw
    }

    pub fn set_window_state(&self, inner_rect: Rectangle, focused: bool, hidden: bool) {
        let mut g = self.lock();
        let resized = g.inner_rect != inner_rect;
        g.inner_rect = inner_rect;
        g.focused = focused;
        g.hidden = hidden;
        if resized && g.mouse_opens > 0 && !g.closed {
            let ev = MouseEvent { xy: inner_rect.min, resized: true, ..MouseEvent::default() };
            g.mouse.push(&ev);
            self.mouse_cv.notify_all();
        }
    }

    /// The window's outer rectangle, as `wctl` reads report it.
    pub fn set_screen_rect(&self, screen_rect: Rectangle) {
        self.lock().screen_rect = Some(screen_rect);
    }

    /// Deliver one pointer sample under the shared [`MouseQueue`] policy.
    pub fn push_mouse(&self, event: &MouseEvent) -> PushOutcome {
        let mut g = self.lock();
        if g.closed {
            return PushOutcome::Suppressed;
        }
        if g.mouse_opens == 0 {
            g.mouse.observe(event);
            return PushOutcome::Suppressed;
        }
        let outcome = g.mouse.push(event);
        self.mouse_cv.notify_all();
        outcome
    }

    pub fn push_cons_rune(&self, ch: char) {
        let mut g = self.lock();
        if g.closed {
            return;
        }
        let mut buf = [0u8; 4];
        for &b in ch.encode_utf8(&mut buf).as_bytes() {
            if g.cons_queue.len() < 4096 {
                g.cons_queue.push_back(b);
            }
        }
        self.cons_cv.notify_all();
    }

    /// Pending reads end at EOF and the window's reader threads exit once idle.
    pub fn close(&self) {
        let mut g = self.lock();
        g.closed = true;
        g.readers.clear();
        self.mouse_cv.notify_all();
        self.cons_cv.notify_all();
    }

    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }

    fn add_reader(&self, fid: u32, tx: Sender<ReadReq>) {
        let mut g = self.lock();
        if !g.closed {
            g.readers.insert(fid, tx);
        }
    }

    fn reader(&self, fid: u32) -> Option<Sender<ReadReq>> {
        self.lock().readers.get(&fid).cloned()
    }

    fn register_read(&self, serial: u64, fid: u32, tag: u16) {
        self.lock().active_reads.insert(serial, (fid, tag));
    }

    // The writer is held across consume and reply, so a racing Tflush either cancels
    // before any byte is taken or has its Rflush ordered after this Rread.
    fn serve_mouse_read<W: Write>(
        &self,
        serial: u64,
        fid: u32,
        tag: u16,
        count: usize,
        writer: &Mutex<W>,
    ) -> io::Result<()> {
        let reader = u64::from(fid);
        loop {
            {
                let mut g = self.lock();
                loop {
                    if g.flushed.contains(&serial) {
                        g.finish_read(serial);
                        return Ok(());
                    }
                    if g.closed || g.mouse.has_data_for(reader) {
                        break;
                    }
                    g = self.mouse_cv.wait(g).unwrap_or_else(|e| e.into_inner());
                }
            }
            let mut w = writer.lock().unwrap_or_else(|e| e.into_inner());
            let mut g = self.lock();
            if g.flushed.contains(&serial) {
                g.finish_read(serial);
                return Ok(());
            }
            let data = g.mouse.read(reader, count);
            if data.is_empty() && !g.closed {
                continue;
            }
            g.finish_read(serial);
            drop(g);
            return write_msg(&mut *w, &Msg::Rread { tag, data });
        }
    }

    fn serve_cons_read<W: Write>(
        &self,
        serial: u64,
        tag: u16,
        count: usize,
        writer: &Mutex<W>,
    ) -> io::Result<()> {
        let Some(data) = self.read_cons_blocking(serial, count) else { return Ok(()) };
        let mut w = writer.lock().unwrap_or_else(|e| e.into_inner());
        write_msg(&mut *w, &Msg::Rread { tag, data })
    }

    fn read_cons_blocking(&self, serial: u64, count: usize) -> Option<Vec<u8>> {
        let mut g = self.lock();
        let res = loop {
            if g.flushed.contains(&serial) {
                break None;
            }
            if !g.cons_queue.is_empty() {
                let n = count.min(g.cons_queue.len());
                let out: Vec<u8> = g.cons_queue.drain(..n).collect();
                break Some(out);
            }
            if g.closed {
                break Some(Vec::new());
            }
            g = self.cons_cv.wait(g).unwrap_or_else(|e| e.into_inner());
        };
        g.finish_read(serial);
        res
    }

    fn cancel_where(&self, pred: &dyn Fn(u32, u16) -> bool) {
        let mut g = self.lock();
        let hits: Vec<u64> =
            g.active_reads.iter().filter(|&(_, &(f, t))| pred(f, t)).map(|(&s, _)| s).collect();
        if !hits.is_empty() {
            g.flushed.extend(hits);
            self.mouse_cv.notify_all();
            self.cons_cv.notify_all();
        }
    }

    fn open_mouse(&self) -> Vec<WinDevNotice> {
        let mut g = self.lock();
        let was_gui = g.gui_active();
        g.mouse_opens += 1;
        if g.mouse_opens > 1 {
            return Vec::new();
        }
        g.mouse.clear();
        let mut out = Vec::new();
        if !was_gui {
            out.push(WinDevNotice::GuiChanged { win_id: g.win_id, active: true });
        }
        out.push(WinDevNotice::MouseChanged { win_id: g.win_id, open: true });
        out
    }

    fn snapshot_bytes(&self, node: DevNode) -> Vec<u8> {
        let g = self.lock();
        match node {
            DevNode::WinName => g.winname.as_bytes().to_vec(),
            DevNode::WinId => format!("{}\n", g.win_id).into_bytes(),
            DevNode::Window => format!(
                "{} {} {} {}\n",
                g.inner_rect.min.x, g.inner_rect.min.y, g.inner_rect.max.x, g.inner_rect.max.y
            )
            .into_bytes(),
            DevNode::Wctl => {
                let r = g.screen_rect.unwrap_or(g.inner_rect);
                format!(
                    "{:11} {:11} {:11} {:11} {:11} {:11}\n",
                    r.min.x,
                    r.min.y,
                    r.max.x,
                    r.max.y,
                    if g.focused { "current" } else { "notcurrent" },
                    if g.hidden { "hidden" } else { "visible" },
                )
                .into_bytes()
            }
            DevNode::ConsCtl => if g.cons_raw { b"raw\n".to_vec() } else { b"cooked\n".to_vec() },
            DevNode::Label => format!("{}\n", g.label).into_bytes(),
            DevNode::Scroll => g.scroll.render().into_bytes(),
            DevNode::Snarf => {
                drop(g);
                self.snarf.lock().unwrap_or_else(|e| e.into_inner()).clone()
            }
            DevNode::Text => g.text.as_bytes().to_vec(),
            DevNode::Wdir => g.dir.as_bytes().to_vec(),
            DevNode::Root
            | DevNode::Mouse
            | DevNode::Cons
            | DevNode::Cursor
            | DevNode::Screen
            | DevNode::Wsys
            | DevNode::Vdesk
            | DevNode::VdeskMap => Vec::new(),
        }
    }

    fn stat_for(&self, node: DevNode) -> Stat {
        let len = if node.is_dir() || matches!(node, DevNode::Mouse | DevNode::Cons) {
            0
        } else {
            self.snapshot_bytes(node).len() as i64
        };
        node_stat(self.win_id(), node, len)
    }
}

fn node_stat(win_id: WinId, node: DevNode, length: i64) -> Stat {
    Stat {
        r#type: 0,
        dev: 0,
        qid: node.qid(win_id),
        mode: node.mode(),
        atime: 0,
        mtime: 0,
        length,
        name: node.name().as_bytes().to_vec(),
        uid: b"glenda".to_vec(),
        gid: b"glenda".to_vec(),
        muid: b"glenda".to_vec(),
    }
}

/// Harvey rio's `Edeleted`: every request but walk, stat and clunk on a closed window's files.
pub const EDELETED: &str = "window deleted";
const EUNKID: &[u8] = b"unknown id in attach";

#[derive(Default)]
struct Windows {
    live: BTreeMap<WinId, Arc<WinDevShared>>,
    default: Option<WinId>,
    screen: Option<ScreenSource>,
    vdesk_table: String,
    vdesk_map: String,
}

/// The windows one `/dev` connection serves, attached by id; a window taken
/// out is deleted for every fid that still names it.
#[derive(Clone, Default)]
pub struct WinDevRegistry(Arc<Mutex<Windows>>);

impl WinDevRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// One window, also attached by the empty name.
    pub fn single(shared: Arc<WinDevShared>) -> Self {
        let reg = Self::new();
        reg.lock().default = Some(shared.win_id());
        reg.insert(shared);
        reg
    }

    fn lock(&self) -> MutexGuard<'_, Windows> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn insert(&self, shared: Arc<WinDevShared>) {
        let id = shared.win_id();
        self.lock().live.insert(id, shared);
    }

    /// Delete a window: pending reads end at EOF and later requests fail with [`EDELETED`].
    pub fn delete(&self, win_id: WinId) -> bool {
        let Some(shared) = self.lock().live.remove(&win_id) else { return false };
        shared.close();
        true
    }

    pub fn len(&self) -> usize {
        self.lock().live.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn get(&self, win_id: WinId) -> Option<Arc<WinDevShared>> {
        self.lock().live.get(&win_id).cloned()
    }

    /// What `/dev/screen` is read from; without one its open fails.
    pub fn set_screen_source(&self, source: ScreenSource) {
        self.lock().screen = Some(source);
    }

    fn screen(&self) -> Option<Vec<u8>> {
        let source = self.lock().screen.clone()?;
        source()
    }

    pub fn set_vdesk_snapshots(&self, table: String, map: String) {
        let mut g = self.lock();
        g.vdesk_table = table;
        g.vdesk_map = map;
    }

    fn vdesk_table(&self) -> Vec<u8> {
        self.lock().vdesk_table.as_bytes().to_vec()
    }

    fn vdesk_map(&self) -> Vec<u8> {
        self.lock().vdesk_map.as_bytes().to_vec()
    }

    fn ids(&self) -> Vec<WinId> {
        self.lock().live.keys().copied().collect()
    }

    fn attach_id(&self, aname: &[u8]) -> Option<WinId> {
        let g = self.lock();
        let name = String::from_utf8_lossy(aname);
        let id = match name.trim() {
            "" => g.default?,
            id => id.parse().ok()?,
        };
        g.live.contains_key(&id).then_some(id)
    }
}

/// Blocking reads in flight on one connection, by serial, holding their window only meanwhile.
#[derive(Default)]
struct Inflight(Mutex<Reads>);

type Reads = (u64, BTreeMap<u64, (u32, u16, Arc<WinDevShared>)>);

impl Inflight {
    fn lock(&self) -> MutexGuard<'_, Reads> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn start(&self, shared: &Arc<WinDevShared>, fid: u32, tag: u16) -> u64 {
        let serial = {
            let mut g = self.lock();
            g.0 += 1;
            let serial = g.0;
            g.1.insert(serial, (fid, tag, Arc::clone(shared)));
            serial
        };
        shared.register_read(serial, fid, tag);
        serial
    }

    fn finish(&self, serial: u64) {
        self.lock().1.remove(&serial);
    }

    fn cancel(&self, pred: &dyn Fn(u32, u16) -> bool) {
        let hit: Vec<Arc<WinDevShared>> = self
            .lock()
            .1
            .values()
            .filter(|(f, t, _)| pred(*f, *t))
            .map(|(_, _, s)| Arc::clone(s))
            .collect();
        for shared in hit {
            shared.cancel_where(pred);
        }
    }
}

fn encode_stat(stat: &Stat) -> Vec<u8> {
    let size = stat.encoded_size().unwrap_or(0);
    let mut buf = vec![0u8; size];
    let n = stat.encode_into(&mut buf).unwrap_or(0);
    buf.truncate(n);
    buf
}

fn write_msg<W: Write>(to: &mut W, msg: &Msg) -> io::Result<()> {
    let size = msg.encoded_size().ok_or_else(|| io::Error::other("9p encode size"))?;
    let mut buf = vec![0u8; size];
    let n = msg.encode_into(&mut buf).ok_or_else(|| io::Error::other("9p encode"))?;
    write_message(to, &buf[..n])?;
    to.flush()
}

type ReadReq = (Arc<WinDevShared>, u64, u16, usize);

struct OpenFid {
    win_id: WinId,
    node: DevNode,
    opened: bool,
    /// `/dev/screen` as it stood at the open, read in pieces from there.
    screen: Option<Arc<Vec<u8>>>,
}

impl OpenFid {
    fn new(win_id: WinId, node: DevNode) -> Self {
        Self { win_id, node, opened: false, screen: None }
    }
}

/// A window's directory as `wsys/` lists it: named by its id.
fn wsys_entry(win_id: WinId) -> Stat {
    let mut stat = node_stat(win_id, DevNode::Root, 0);
    stat.name = win_id.to_string().into_bytes();
    stat
}

fn spawn_read_worker<W: Write + Send + 'static>(
    writer: &Arc<Mutex<W>>,
    inflight: &Arc<Inflight>,
    win_id: WinId,
    fid: u32,
    node: DevNode,
) -> io::Result<(Sender<ReadReq>, JoinHandle<()>)> {
    let (tx, rx) = channel::<ReadReq>();
    let writer = Arc::clone(writer);
    let inflight = Arc::clone(inflight);
    let handle = std::thread::Builder::new().name(format!("rio-dev-{win_id}-{fid}")).spawn(
        move || {
            while let Ok((shared, serial, tag, count)) = rx.recv() {
                let sent = if node == DevNode::Mouse {
                    shared.serve_mouse_read(serial, fid, tag, count, &writer)
                } else {
                    shared.serve_cons_read(serial, tag, count, &writer)
                };
                inflight.finish(serial);
                drop(shared);
                if sent.is_err() {
                    break;
                }
            }
        },
    )?;
    Ok((tx, handle))
}

fn close_fid(
    windows: &WinDevRegistry,
    inflight: &Inflight,
    fid: u32,
    ofid: OpenFid,
    notify: &dyn Fn(WinDevNotice),
) {
    inflight.cancel(&|f, _| f == fid);
    let Some(shared) = windows.get(ofid.win_id) else { return };
    shared.lock().readers.remove(&fid);
    if ofid.opened {
        release_open(&shared, fid, ofid.node, notify);
    }
}

/// Serve one window's `/dev` until EOF; the window is closed when the session ends.
pub fn serve_window_dev<R, W, F>(
    reader: R,
    writer: W,
    shared: Arc<WinDevShared>,
    notify: F,
) -> io::Result<()>
where
    R: Read,
    W: Write + Send + 'static,
    F: Fn(WinDevNotice) + Send + Sync + 'static,
{
    let served = serve_windows(reader, writer, WinDevRegistry::single(Arc::clone(&shared)), notify);
    shared.close();
    served
}

/// Serve every window in `windows` over one 9P2000 connection until EOF, each
/// attached by its id, dispatching blocking `mouse`/`cons` reads on worker threads.
pub fn serve_windows<R, W, F>(
    mut reader: R,
    writer: W,
    windows: WinDevRegistry,
    notify: F,
) -> io::Result<()>
where
    R: Read,
    W: Write + Send + 'static,
    F: Fn(WinDevNotice) + Send + Sync + 'static,
{
    let writer = Arc::new(Mutex::new(writer));
    let notify = Arc::new(notify);
    let inflight = Arc::new(Inflight::default());
    let io_hdr = IO_HDR_SZ as u32;
    let mut msize: u32 = 8192 + io_hdr;
    let mut fids: BTreeMap<u32, OpenFid> = BTreeMap::new();
    let mut workers: Vec<JoinHandle<()>> = Vec::new();

    let send = |writer: &Arc<Mutex<W>>, msg: &Msg| -> io::Result<()> {
        let mut w = writer.lock().unwrap_or_else(|e| e.into_inner());
        write_msg(&mut *w, msg)
    };
    let deleted = |tag: u16| Msg::Rerror { tag, ename: EDELETED.as_bytes().to_vec() };

    loop {
        let raw = match read_message(&mut reader, msize as usize) {
            Ok(Some(raw)) => raw,
            Ok(None) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let Some((msg, _)) = Msg::decode(&raw) else {
            break;
        };
        match msg {
            Msg::Tversion { tag, msize: req, version } => {
                msize = req.clamp(HEADER_LEN as u32 + 64, 65_536);
                let reply_ver = if version.starts_with(b"9P2000") {
                    VERSION.to_vec()
                } else {
                    b"unknown".to_vec()
                };
                for (fid, ofid) in std::mem::take(&mut fids) {
                    close_fid(&windows, &inflight, fid, ofid, &*notify);
                }
                send(&writer, &Msg::Rversion { tag, msize, version: reply_ver })?;
            }
            Msg::Tauth { tag, .. } => {
                send(&writer, &Msg::Rerror { tag, ename: b"no auth".to_vec() })?;
            }
            Msg::Tattach { tag, fid, afid, aname, .. } => {
                if afid != NOFID {
                    send(&writer, &Msg::Rerror { tag, ename: b"no auth".to_vec() })?;
                    continue;
                }
                if fids.contains_key(&fid) {
                    send(&writer, &Msg::Rerror { tag, ename: b"duplicate fid".to_vec() })?;
                    continue;
                }
                let Some(win_id) = windows.attach_id(&aname) else {
                    send(&writer, &Msg::Rerror { tag, ename: EUNKID.to_vec() })?;
                    continue;
                };
                fids.insert(fid, OpenFid::new(win_id, DevNode::Root));
                send(&writer, &Msg::Rattach { tag, qid: DevNode::Root.qid(win_id) })?;
            }
            Msg::Tflush { tag, oldtag } => {
                inflight.cancel(&|_, t| t == oldtag);
                send(&writer, &Msg::Rflush { tag })?;
            }
            Msg::Twalk { tag, fid, newfid, wname } => {
                let Some((win_id, base_node, base_open)) =
                    fids.get(&fid).map(|f| (f.win_id, f.node, f.opened))
                else {
                    send(&writer, &Msg::Rerror { tag, ename: b"unknown fid".to_vec() })?;
                    continue;
                };
                if base_open {
                    send(&writer, &Msg::Rerror { tag, ename: b"walk of open fid".to_vec() })?;
                    continue;
                }
                if newfid != fid && fids.contains_key(&newfid) {
                    send(&writer, &Msg::Rerror { tag, ename: b"duplicate fid".to_vec() })?;
                    continue;
                }
                let mut cur = base_node;
                let mut cur_win = win_id;
                let mut wqid = Vec::with_capacity(wname.len());
                let mut failed = false;
                for name in &wname {
                    let s = String::from_utf8_lossy(name);
                    let next = match (&*s, cur) {
                        (".", DevNode::Wsys) => Some((cur_win, DevNode::Wsys)),
                        (".", _) | ("..", _) => Some((cur_win, DevNode::Root)),
                        (name, DevNode::Root) => DevNode::from_name(name).map(|n| (cur_win, n)),
                        ("vdesk", DevNode::Wsys) => Some((cur_win, DevNode::Vdesk)),
                        ("vdeskmap", DevNode::Wsys) => Some((cur_win, DevNode::VdeskMap)),
                        (name, DevNode::Wsys) => name
                            .parse::<WinId>()
                            .ok()
                            .filter(|id| windows.get(*id).is_some())
                            .map(|id| (id, DevNode::Root)),
                        _ => None,
                    };
                    if let Some((w, n)) = next {
                        cur = n;
                        cur_win = w;
                        wqid.push(n.qid(w));
                    } else {
                        failed = true;
                        break;
                    }
                }
                if failed && wqid.is_empty() {
                    send(&writer, &Msg::Rerror { tag, ename: b"file does not exist".to_vec() })?;
                    continue;
                }
                if !failed {
                    fids.insert(newfid, OpenFid::new(cur_win, cur));
                }
                send(&writer, &Msg::Rwalk { tag, wqid })?;
            }
            Msg::Topen { tag, fid, mode } => {
                let Some(ofid) = fids.get_mut(&fid) else {
                    send(&writer, &Msg::Rerror { tag, ename: b"unknown fid".to_vec() })?;
                    continue;
                };
                let Some(shared) = windows.get(ofid.win_id) else {
                    send(&writer, &deleted(tag))?;
                    continue;
                };
                let access = mode & 3;
                if ofid.node.read_only() && access != 0 {
                    send(&writer, &Msg::Rerror { tag, ename: b"permission denied".to_vec() })?;
                    continue;
                }
                if ofid.node == DevNode::Screen && !ofid.opened {
                    let Some(image) = windows.screen() else {
                        send(&writer, &Msg::Rerror { tag, ename: b"no top-level screen".to_vec() })?;
                        continue;
                    };
                    ofid.screen = Some(Arc::new(image));
                }
                if !ofid.opened {
                    if matches!(ofid.node, DevNode::Mouse | DevNode::Cons) {
                        let Ok((tx, handle)) =
                            spawn_read_worker(&writer, &inflight, ofid.win_id, fid, ofid.node)
                        else {
                            send(&writer, &Msg::Rerror { tag, ename: b"no reader".to_vec() })?;
                            continue;
                        };
                        shared.add_reader(fid, tx);
                        workers.retain(|h| !h.is_finished());
                        workers.push(handle);
                    }
                    match ofid.node {
                        DevNode::Mouse => {
                            for n in shared.open_mouse() {
                                notify(n);
                            }
                        }
                        DevNode::ConsCtl => shared.lock().consctl_opens += 1,
                        _ => {}
                    }
                    ofid.opened = true;
                }
                let qid = ofid.node.qid(ofid.win_id);
                send(&writer, &Msg::Ropen { tag, qid, iounit: msize.saturating_sub(io_hdr) })?;
            }
            Msg::Tread { tag, fid, offset, count } => {
                let Some(ofid) = fids.get(&fid) else {
                    send(&writer, &Msg::Rerror { tag, ename: b"unknown fid".to_vec() })?;
                    continue;
                };
                let Some(shared) = windows.get(ofid.win_id) else {
                    send(&writer, &deleted(tag))?;
                    continue;
                };
                let max_count = (count.min(msize.saturating_sub(io_hdr))) as usize;
                match ofid.node {
                    DevNode::Root => {
                        let mut dir_bytes = Vec::new();
                        for child in DevNode::CHILDREN {
                            dir_bytes.extend_from_slice(&encode_stat(&shared.stat_for(child)));
                        }
                        let data = slice_at(&dir_bytes, offset, max_count);
                        send(&writer, &Msg::Rread { tag, data })?;
                    }
                    DevNode::Wsys => {
                        let mut dir_bytes = Vec::new();
                        let vdesk = windows.vdesk_table();
                        if !vdesk.is_empty() {
                            dir_bytes.extend_from_slice(&encode_stat(&node_stat(
                                0,
                                DevNode::Vdesk,
                                vdesk.len() as i64,
                            )));
                            let vmap = windows.vdesk_map();
                            dir_bytes.extend_from_slice(&encode_stat(&node_stat(
                                0,
                                DevNode::VdeskMap,
                                vmap.len() as i64,
                            )));
                        }
                        for id in windows.ids() {
                            dir_bytes.extend_from_slice(&encode_stat(&wsys_entry(id)));
                        }
                        let data = slice_at(&dir_bytes, offset, max_count);
                        send(&writer, &Msg::Rread { tag, data })?;
                    }
                    DevNode::Vdesk => {
                        let bytes = windows.vdesk_table();
                        let data = slice_at(&bytes, offset, max_count);
                        send(&writer, &Msg::Rread { tag, data })?;
                    }
                    DevNode::VdeskMap => {
                        let bytes = windows.vdesk_map();
                        let data = slice_at(&bytes, offset, max_count);
                        send(&writer, &Msg::Rread { tag, data })?;
                    }
                    DevNode::Cursor => {
                        let ename = b"cursor read not implemented".to_vec();
                        send(&writer, &Msg::Rerror { tag, ename })?;
                    }
                    DevNode::Screen => {
                        let data = match &ofid.screen {
                            Some(image) => slice_at(image, offset, max_count),
                            None => Vec::new(),
                        };
                        send(&writer, &Msg::Rread { tag, data })?;
                    }
                    node @ (DevNode::Mouse | DevNode::Cons) => {
                        let Some(tx) = shared.reader(fid).filter(|_| ofid.opened) else {
                            send(&writer, &Msg::Rerror { tag, ename: b"fid not open".to_vec() })?;
                            continue;
                        };
                        if node == DevNode::Mouse && max_count == 0 {
                            send(&writer, &Msg::Rread { tag, data: Vec::new() })?;
                            continue;
                        }
                        let serial = inflight.start(&shared, fid, tag);
                        if tx.send((shared, serial, tag, max_count)).is_err() {
                            inflight.finish(serial);
                        }
                    }
                    other => {
                        let bytes = shared.snapshot_bytes(other);
                        let data = slice_at(&bytes, offset, max_count);
                        send(&writer, &Msg::Rread { tag, data })?;
                    }
                }
            }
            Msg::Twrite { tag, fid, data, .. } => {
                let Some((win_id, node)) = fids.get(&fid).map(|f| (f.win_id, f.node)) else {
                    send(&writer, &Msg::Rerror { tag, ename: b"unknown fid".to_vec() })?;
                    continue;
                };
                let Some(shared) = windows.get(win_id) else {
                    send(&writer, &deleted(tag))?;
                    continue;
                };
                let count = data.len() as u32;
                match node {
                    DevNode::Cons => {
                        let text = String::from_utf8_lossy(&data).into_owned();
                        notify(WinDevNotice::ConsWrite { win_id, text });
                        send(&writer, &Msg::Rwrite { tag, count })?;
                    }
                    DevNode::ConsCtl => {
                        let text = String::from_utf8_lossy(&data);
                        let changed = {
                            let mut g = shared.lock();
                            let was = g.gui_active();
                            for word in text.split_whitespace() {
                                if word.starts_with("rawon") {
                                    g.cons_raw = true;
                                } else if word.starts_with("rawoff") {
                                    g.cons_raw = false;
                                }
                            }
                            let now = g.gui_active();
                            if was != now { Some(now) } else { None }
                        };
                        if let Some(active) = changed {
                            notify(WinDevNotice::GuiChanged { win_id, active });
                        }
                        send(&writer, &Msg::Rwrite { tag, count })?;
                    }
                    DevNode::Wctl => {
                        let command = String::from_utf8_lossy(&data).trim().to_owned();
                        if !command.is_empty() {
                            notify(WinDevNotice::Wctl { win_id, command });
                        }
                        send(&writer, &Msg::Rwrite { tag, count })?;
                    }
                    DevNode::Vdesk => {
                        let command = String::from_utf8_lossy(&data).trim().to_owned();
                        if !command.is_empty() {
                            notify(WinDevNotice::Vdesk { command });
                        }
                        send(&writer, &Msg::Rwrite { tag, count })?;
                    }
                    DevNode::Label => {
                        let label = String::from_utf8_lossy(&data).trim().to_owned();
                        {
                            shared.lock().label = label.clone();
                        }
                        notify(WinDevNotice::Label { win_id, label });
                        send(&writer, &Msg::Rwrite { tag, count })?;
                    }
                    DevNode::Snarf => {
                        *shared.snarf.lock().unwrap_or_else(|e| e.into_inner()) = data;
                        send(&writer, &Msg::Rwrite { tag, count })?;
                    }
                    DevNode::Wdir => {
                        let mut g = shared.lock();
                        if let Some(dir) = apply_wdir(&g.dir, &data) {
                            g.dir = dir;
                        }
                        drop(g);
                        send(&writer, &Msg::Rwrite { tag, count })?;
                    }
                    DevNode::Cursor => {
                        let cursor = WinCursor::parse(&data);
                        shared.lock().cursor = cursor;
                        notify(WinDevNotice::Cursor { win_id, cursor });
                        send(&writer, &Msg::Rwrite { tag, count })?;
                    }
                    _ => {
                        send(&writer, &Msg::Rerror { tag, ename: b"permission denied".to_vec() })?;
                    }
                }
            }
            Msg::Tclunk { tag, fid } => {
                match fids.remove(&fid) {
                    Some(ofid) => close_fid(&windows, &inflight, fid, ofid, &*notify),
                    None => inflight.cancel(&|f, _| f == fid),
                }
                send(&writer, &Msg::Rclunk { tag })?;
            }
            Msg::Tstat { tag, fid } => {
                let Some((win_id, node)) = fids.get(&fid).map(|f| (f.win_id, f.node)) else {
                    send(&writer, &Msg::Rerror { tag, ename: b"unknown fid".to_vec() })?;
                    continue;
                };
                let stat = match windows.get(win_id) {
                    Some(shared) => shared.stat_for(node),
                    None => node_stat(win_id, node, 0),
                };
                send(&writer, &Msg::Rstat { tag, stat: encode_stat(&stat) })?;
            }
            Msg::Tcreate { tag, .. } | Msg::Tremove { tag, .. } | Msg::Twstat { tag, .. } => {
                send(&writer, &Msg::Rerror { tag, ename: b"permission denied".to_vec() })?;
            }
            _ => {
                send(&writer, &Msg::Rerror { tag: 0, ename: b"9P protocol botch".to_vec() })?;
            }
        }
    }

    for (fid, ofid) in std::mem::take(&mut fids) {
        close_fid(&windows, &inflight, fid, ofid, &*notify);
    }
    for h in workers {
        let _ = h.join();
    }
    Ok(())
}

fn release_open(shared: &WinDevShared, fid: u32, node: DevNode, notify: &dyn Fn(WinDevNotice)) {
    let mut notices = Vec::new();
    {
        let mut g = shared.lock();
        let win_id = g.win_id;
        let was = g.gui_active();
        let mut mouse_closed = false;
        match node {
            DevNode::Mouse => {
                g.mouse.close_reader(u64::from(fid));
                g.mouse_opens = g.mouse_opens.saturating_sub(1);
                if g.mouse_opens == 0 {
                    g.mouse.clear();
                    mouse_closed = true;
                }
                shared.mouse_cv.notify_all();
            }
            DevNode::ConsCtl => {
                g.consctl_opens = g.consctl_opens.saturating_sub(1);
                if g.consctl_opens == 0 {
                    g.cons_raw = false;
                }
            }
            _ => {}
        }
        let now = g.gui_active();
        if !now {
            g.cons_queue.clear();
        }
        if was != now {
            notices.push(WinDevNotice::GuiChanged { win_id, active: now });
        }
        if mouse_closed {
            notices.push(WinDevNotice::MouseChanged { win_id, open: false });
        }
    }
    for n in notices {
        notify(n);
    }
}

fn slice_at(bytes: &[u8], offset: i64, count: usize) -> Vec<u8> {
    if offset < 0 {
        return Vec::new();
    }
    let start = usize::try_from(offset).unwrap_or(usize::MAX);
    if start >= bytes.len() {
        return Vec::new();
    }
    let end = start.saturating_add(count).min(bytes.len());
    bytes[start..end].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn win_dev_serves_winname_and_tracks_gui_mouse_lifecycle() {
        let (c_read, s_write) = io::pipe().unwrap();
        let (s_read, mut c_write) = io::pipe().unwrap();
        let mut c_read = c_read;
        let snarf = Arc::new(Mutex::new(Vec::new()));
        let shared = Arc::new(WinDevShared::new(
            7,
            "win.7".into(),
            Rectangle::from_coords(10, 20, 310, 220),
            "rc 7".into(),
            snarf,
        ));
        let (ntx, nrx) = mpsc::channel();
        let shared_srv = Arc::clone(&shared);
        let handle = std::thread::spawn(move || {
            let _ = serve_window_dev(s_read, s_write, shared_srv, move |n| {
                let _ = ntx.send(n);
            });
        });

        let mut rpc = |msg: Msg| -> Msg {
            write_msg(&mut c_write, &msg).unwrap();
            let raw = read_message(&mut c_read, 16384).unwrap().unwrap();
            Msg::decode(&raw).unwrap().0
        };

        assert!(matches!(
            rpc(Msg::Tversion { tag: 0xffff, msize: 16384, version: VERSION.to_vec() }),
            Msg::Rversion { .. }
        ));
        assert!(matches!(
            rpc(Msg::Tattach { tag: 1, fid: 1, afid: NOFID, uname: b"glenda".to_vec(), aname: vec![] }),
            Msg::Rattach { .. }
        ));

        assert!(matches!(
            rpc(Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"winname".to_vec()] }),
            Msg::Rwalk { .. }
        ));
        assert!(matches!(rpc(Msg::Topen { tag: 3, fid: 2, mode: 0 }), Msg::Ropen { .. }));
        match rpc(Msg::Tread { tag: 4, fid: 2, offset: 0, count: 64 }) {
            Msg::Rread { data, .. } => assert_eq!(data, b"win.7"),
            other => panic!("unexpected {other:?}"),
        }

        // The lifetime of the open mouse fid controls GUI mode.
        assert!(matches!(
            rpc(Msg::Twalk { tag: 5, fid: 1, newfid: 3, wname: vec![b"mouse".to_vec()] }),
            Msg::Rwalk { .. }
        ));
        assert!(matches!(rpc(Msg::Topen { tag: 6, fid: 3, mode: 0 }), Msg::Ropen { .. }));
        assert_eq!(nrx.recv().unwrap(), WinDevNotice::GuiChanged { win_id: 7, active: true });
        assert_eq!(nrx.recv().unwrap(), WinDevNotice::MouseChanged { win_id: 7, open: true });

        shared.push_mouse(&MouseEvent { xy: r9_draw::geom::Point::new(50, 60), buttons: 1, msec: 9, resized: false });
        match rpc(Msg::Tread { tag: 7, fid: 3, offset: 0, count: 49 }) {
            Msg::Rread { data, .. } => {
                assert_eq!(data.len(), 49);
                assert_eq!(data[0], b'm');
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(rpc(Msg::Tclunk { tag: 8, fid: 3 }), Msg::Rclunk { .. }));
        assert_eq!(nrx.recv().unwrap(), WinDevNotice::GuiChanged { win_id: 7, active: false });
        assert_eq!(nrx.recv().unwrap(), WinDevNotice::MouseChanged { win_id: 7, open: false });

        drop(c_write);
        drop(c_read);
        handle.join().unwrap();
    }
}
