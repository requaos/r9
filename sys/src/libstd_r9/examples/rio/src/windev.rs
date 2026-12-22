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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;

use r9_9p::{
    COMPOUND_EINVAL, COMPOUND_ENOENT, COMPOUND_EIO, COMPOUND_OK, CallbackQueue, DMDIR,
    EXT_HEADER_LEN, EXT_IO_HDR_SZ, Exts, FID_CURRENT, HEADER_LEN, IO_HDR_SZ, MAX_COMPOUND_OPS, Msg,
    NOFID, Qid, QidVolatility, STREAM_CREDIT, STREAM_DATA, STREAM_FIN, STREAM_OPEN_READ,
    STREAM_OPEN_WRITE, STREAM_TIER_BULK, Stat, Type, VERSION, VERSION_EXTENDED, VolatilityClass,
    decode_ext_msg, encode_ext_msg, read_message, write_message,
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
    VdeskEvent,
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
            Self::VdeskEvent => "vdeskevent",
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
                | Self::VdeskEvent
        )
    }

    /// Files whose snapshot changes are advertised with `Leased` volatility.
    fn leased(self) -> bool {
        matches!(
            self,
            Self::Vdesk
                | Self::VdeskMap
                | Self::WinName
                | Self::Wctl
                | Self::Label
                | Self::Scroll
        )
    }

    /// Files served as credit-paced `Tstream`s in the extended dialect.
    fn streamable(self) -> bool {
        matches!(self, Self::Mouse | Self::Cons)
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
            Self::VdeskEvent => 19,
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
            | Self::VdeskMap
            | Self::VdeskEvent => 0o444,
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
    /// Monotonic change counter for `/dev/wsys/vdeskevent` readers.
    events: u64,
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
    event_cv: Condvar,
    snarf: Arc<Mutex<Vec<u8>>>,
    hub: Mutex<Option<Arc<LeaseHub>>>,
    scroll_subscribed: AtomicBool,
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
                events: 0,
            }),
            mouse_cv: Condvar::new(),
            cons_cv: Condvar::new(),
            event_cv: Condvar::new(),
            snarf,
            hub: Mutex::new(None),
            scroll_subscribed: AtomicBool::new(false),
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
        let changed = resized || g.focused != focused || g.hidden != hidden;
        g.inner_rect = inner_rect;
        g.focused = focused;
        g.hidden = hidden;
        if resized && g.mouse_opens > 0 && !g.closed {
            let ev = MouseEvent { xy: inner_rect.min, resized: true, ..MouseEvent::default() };
            g.mouse.push(&ev);
            self.mouse_cv.notify_all();
        }
        drop(g);
        if changed {
            self.changed_nodes(&[DevNode::Wctl]);
        }
    }

    /// The window's outer rectangle, as `wctl` reads report it.
    pub fn set_screen_rect(&self, screen_rect: Rectangle) {
        let mut g = self.lock();
        if g.screen_rect == Some(screen_rect) {
            return;
        }
        g.screen_rect = Some(screen_rect);
        drop(g);
        self.changed_nodes(&[DevNode::Wctl]);
    }

    fn attach_hub(self: &Arc<Self>, hub: Arc<LeaseHub>) {
        *self.hub.lock().unwrap_or_else(|e| e.into_inner()) = Some(hub);
        if !self.scroll_subscribed.swap(true, Ordering::AcqRel) {
            let weak = Arc::downgrade(self);
            let source = self.scroll_source();
            source.subscribe(Arc::new(move || match weak.upgrade() {
                Some(shared) => {
                    shared.revoke_node(DevNode::Scroll);
                    true
                }
                None => false,
            }));
        }
    }

    fn changed_nodes(&self, nodes: &[DevNode]) {
        let win_id = self.win_id();
        let hub = self.hub.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(hub) = hub {
            for &node in nodes {
                hub.revoke_path(node.qid_path(win_id));
            }
        }
        self.bump_event();
    }

    fn revoke_node(&self, node: DevNode) {
        self.changed_nodes(&[node]);
    }

    fn bump_event(&self) {
        let mut g = self.lock();
        g.events = g.events.wrapping_add(1);
        drop(g);
        self.event_cv.notify_all();
    }

    fn current_event(&self) -> u64 {
        self.lock().events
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
        self.event_cv.notify_all();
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
        reply: &ReadReply,
        conn: &Conn<W>,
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
            let mut w = conn.writer.lock().unwrap_or_else(|e| e.into_inner());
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
            return write_worker_reply(&mut *w, conn, fid, tag, data, reply);
        }
    }

    fn serve_cons_read<W: Write>(
        &self,
        serial: u64,
        fid: u32,
        tag: u16,
        count: usize,
        reply: &ReadReply,
        conn: &Conn<W>,
    ) -> io::Result<()> {
        let Some(data) = self.read_cons_blocking(serial, count) else { return Ok(()) };
        let mut w = conn.writer.lock().unwrap_or_else(|e| e.into_inner());
        write_worker_reply(&mut *w, conn, fid, tag, data, reply)
    }

    fn serve_event_read<W: Write>(
        &self,
        serial: u64,
        tag: u16,
        count: usize,
        seen: &mut u64,
        extended: bool,
        conn: &Conn<W>,
    ) -> io::Result<()> {
        let Some(data) = self.read_event_blocking(serial, count, seen) else { return Ok(()) };
        let mut w = conn.writer.lock().unwrap_or_else(|e| e.into_inner());
        write_frame(&mut *w, &Msg::Rread { tag, data }, &Exts::default(), extended)
    }

    fn read_event_blocking(&self, serial: u64, count: usize, seen: &mut u64) -> Option<Vec<u8>> {
        let mut g = self.lock();
        let res = loop {
            if g.flushed.contains(&serial) {
                break None;
            }
            if g.events != *seen {
                *seen = g.events;
                let text = format!("{}\n", *seen).into_bytes();
                let n = count.min(text.len());
                break Some(text[..n].to_vec());
            }
            if g.closed {
                break Some(Vec::new());
            }
            g = self.event_cv.wait(g).unwrap_or_else(|e| e.into_inner());
        };
        g.finish_read(serial);
        res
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
            self.event_cv.notify_all();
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
            | DevNode::VdeskMap
            | DevNode::VdeskEvent => Vec::new(),
        }
    }

    fn stat_for(&self, node: DevNode) -> Stat {
        let len = if node.is_dir()
            || matches!(node, DevNode::Mouse | DevNode::Cons | DevNode::VdeskEvent)
        {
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

trait LeaseSink: Send + Sync {
    fn revoke_path(&self, qid_path: u64);
}

#[derive(Default)]
struct LeaseHub {
    sinks: Mutex<Vec<Weak<dyn LeaseSink>>>,
}

impl LeaseHub {
    fn register(&self, sink: Weak<dyn LeaseSink>) {
        let mut sinks = self.sinks.lock().unwrap_or_else(|e| e.into_inner());
        sinks.retain(|existing| existing.strong_count() > 0);
        sinks.push(sink);
    }

    fn revoke_path(&self, qid_path: u64) {
        let sinks: Vec<Arc<dyn LeaseSink>> = {
            let mut guard = self.sinks.lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|existing| existing.strong_count() > 0);
            guard.iter().filter_map(Weak::upgrade).collect()
        };
        for sink in sinks {
            sink.revoke_path(qid_path);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct LeaseEntry {
    generation: u64,
    refs: usize,
}

#[derive(Clone, Copy, Debug)]
struct StreamRt {
    fid: u32,
    win_id: WinId,
    node: DevNode,
    readable: bool,
    writable: bool,
    ceiling: u32,
    credit: u32,
    committed: u64,
}

struct Conn<W: Write> {
    writer: Mutex<W>,
    extended: AtomicBool,
    callbacks: CallbackQueue,
    leases: Mutex<BTreeMap<u64, LeaseEntry>>,
    streams: Mutex<BTreeMap<u32, StreamRt>>,
}

fn frame_bytes(msg: &Msg, exts: &Exts, extended: bool) -> io::Result<Vec<u8>> {
    if extended {
        encode_ext_msg(msg, exts).ok_or_else(|| io::Error::other("9p extended encode"))
    } else {
        msg.to_vec().ok_or_else(|| io::Error::other("9p encode"))
    }
}

fn write_frame<W: Write>(to: &mut W, msg: &Msg, exts: &Exts, extended: bool) -> io::Result<()> {
    let bytes = frame_bytes(msg, exts, extended)?;
    write_message(to, &bytes)?;
    to.flush()
}

fn write_worker_reply<W: Write>(
    writer: &mut W,
    conn: &Conn<W>,
    fid: u32,
    tag: u16,
    data: Vec<u8>,
    reply: &ReadReply,
) -> io::Result<()> {
    match reply {
        ReadReply::Classic { extended } => {
            write_frame(writer, &Msg::Rread { tag, data }, &Exts::default(), *extended)
        }
        ReadReply::Stream { stream_id, offset } => {
            let accepted = u32::try_from(data.len()).unwrap_or(u32::MAX);
            let (committed, credit) = conn
                .stream_read_done(*stream_id, fid, *offset, accepted)
                .unwrap_or((offset.saturating_add(u64::from(accepted)), 0));
            let msg = Msg::Rstream { tag, stream_id: *stream_id, chunk_seq: committed, data };
            write_frame(writer, &msg, &stream_exts(credit), true)
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum ReadReply {
    Classic { extended: bool },
    Stream { stream_id: u32, offset: u64 },
}

struct ReadReq {
    shared: Arc<WinDevShared>,
    serial: u64,
    fid: u32,
    tag: u16,
    count: usize,
    reply: ReadReply,
}

fn stream_exts(credit: u32) -> Exts {
    Exts {
        stream_prio: Some((STREAM_TIER_BULK << 30) | credit.min(0x3fff_ffff)),
        qid_volatility: Some(QidVolatility::new(VolatilityClass::Volatile, 0, 0)),
        ..Exts::default()
    }
}

fn stream_ceiling(msize: u32) -> u32 {
    let overhead = EXT_HEADER_LEN as u32 + 32 + 16;
    msize.saturating_sub(overhead).clamp(1, 0x3fff_ffff)
}

impl<W: Write> Conn<W> {
    fn new(writer: W) -> Self {
        Self {
            writer: Mutex::new(writer),
            extended: AtomicBool::new(false),
            callbacks: CallbackQueue::new(),
            leases: Mutex::new(BTreeMap::new()),
            streams: Mutex::new(BTreeMap::new()),
        }
    }

    fn is_extended(&self) -> bool {
        self.extended.load(Ordering::Acquire)
    }

    fn write_msg(&self, msg: &Msg, exts: &Exts, extended: bool) -> io::Result<()> {
        let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        write_frame(&mut *writer, msg, exts, extended)
    }

    fn acquire_lease(&self, path: u64) -> u64 {
        let mut leases = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        let entry = leases.entry(path).or_insert(LeaseEntry { generation: 1, refs: 0 });
        entry.refs += 1;
        entry.generation
    }

    fn ensure_lease(&self, path: u64) -> u64 {
        let mut leases = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        leases.entry(path).or_insert(LeaseEntry { generation: 1, refs: 0 }).generation
    }

    fn release_lease(&self, path: u64) {
        let mut leases = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = leases.get_mut(&path) {
            entry.refs = entry.refs.saturating_sub(1);
        }
    }

    fn clear_session_state(&self) {
        self.streams.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.leases.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let _ = self.callbacks.drain();
    }

    fn flush_callbacks(&self) {
        if !self.is_extended() {
            let _ = self.callbacks.drain();
            return;
        }
        let callbacks = self.callbacks.drain();
        if callbacks.is_empty() {
            return;
        }
        let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        for callback in callbacks {
            let Ok(bytes) = frame_bytes(&callback, &Exts::default(), true) else { continue };
            if write_message(&mut *writer, &bytes).is_err() {
                break;
            }
        }
        let _ = writer.flush();
    }

    fn stream_read_done(
        &self,
        stream_id: u32,
        fid: u32,
        offset: u64,
        accepted: u32,
    ) -> Option<(u64, u32)> {
        let mut streams = self.streams.lock().unwrap_or_else(|e| e.into_inner());
        let runtime = streams.get_mut(&stream_id)?;
        if runtime.fid != fid {
            return None;
        }
        runtime.credit = runtime.credit.saturating_sub(accepted);
        if !runtime.writable && accepted != 0 {
            runtime.committed = offset.saturating_add(u64::from(accepted));
        }
        if accepted != 0 && runtime.credit == 0 {
            runtime.credit = runtime.ceiling;
        }
        Some((runtime.committed, runtime.credit))
    }

    fn stream_write_done(&self, stream_id: u32, fid: u32, accepted: u32) -> Option<(u64, u32)> {
        let mut streams = self.streams.lock().unwrap_or_else(|e| e.into_inner());
        let runtime = streams.get_mut(&stream_id)?;
        if runtime.fid != fid {
            return None;
        }
        runtime.credit = runtime.credit.saturating_sub(accepted);
        runtime.committed = runtime.committed.saturating_add(u64::from(accepted));
        if accepted != 0 && runtime.credit == 0 {
            runtime.credit = runtime.ceiling;
        }
        Some((runtime.committed, runtime.credit))
    }
}

impl<W: Write + Send + 'static> LeaseSink for Conn<W> {
    fn revoke_path(&self, qid_path: u64) {
        if !self.is_extended() {
            return;
        }
        let generation = {
            let mut leases = self.leases.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = leases.get_mut(&qid_path) else { return };
            entry.generation = if entry.generation >= u64::MAX - 1 { 2 } else { entry.generation + 1 };
            if entry.refs == 0 {
                return;
            }
            entry.generation
        };
        self.callbacks.push_whole_file_revoke(qid_path, generation, 2);
        self.flush_callbacks();
    }
}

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
#[derive(Clone)]
pub struct WinDevRegistry {
    inner: Arc<Mutex<Windows>>,
    hub: Arc<LeaseHub>,
}

impl Default for WinDevRegistry {
    fn default() -> Self {
        Self { inner: Arc::new(Mutex::new(Windows::default())), hub: Arc::new(LeaseHub::default()) }
    }
}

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
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn insert(&self, shared: Arc<WinDevShared>) {
        let id = shared.win_id();
        shared.attach_hub(Arc::clone(&self.hub));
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
        let (table_changed, map_changed, shares) = {
            let mut g = self.lock();
            let table_changed = g.vdesk_table != table;
            let map_changed = g.vdesk_map != map;
            if table_changed {
                g.vdesk_table = table;
            }
            if map_changed {
                g.vdesk_map = map;
            }
            let shares = if table_changed || map_changed {
                g.live.values().cloned().collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            (table_changed, map_changed, shares)
        };
        if shares.is_empty() {
            return;
        }
        let mut nodes = Vec::with_capacity(2);
        if table_changed {
            nodes.push(DevNode::Vdesk);
        }
        if map_changed {
            nodes.push(DevNode::VdeskMap);
        }
        for shared in shares {
            shared.changed_nodes(&nodes);
        }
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
    conn: &Arc<Conn<W>>,
    inflight: &Arc<Inflight>,
    win_id: WinId,
    fid: u32,
    node: DevNode,
    initial_event: u64,
) -> io::Result<(Sender<ReadReq>, JoinHandle<()>)> {
    let (tx, rx) = channel::<ReadReq>();
    let conn = Arc::clone(conn);
    let inflight = Arc::clone(inflight);
    let handle = std::thread::Builder::new().name(format!("rio-dev-{win_id}-{fid}")).spawn(
        move || {
            let mut event_seen = initial_event;
            while let Ok(req) = rx.recv() {
                let sent = match node {
                    DevNode::Mouse => {
                        req.shared.serve_mouse_read(
                            req.serial, req.fid, req.tag, req.count, &req.reply, &conn,
                        )
                    }
                    DevNode::Cons => {
                        req.shared.serve_cons_read(
                            req.serial, req.fid, req.tag, req.count, &req.reply, &conn,
                        )
                    }
                    _ => {
                        let extended = match req.reply {
                            ReadReply::Classic { extended } => extended,
                            ReadReply::Stream { .. } => true,
                        };
                        req.shared.serve_event_read(
                            req.serial,
                            req.tag,
                            req.count,
                            &mut event_seen,
                            extended,
                            &conn,
                        )
                    }
                };
                inflight.finish(req.serial);
                drop(req.shared);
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
) -> bool {
    inflight.cancel(&|f, _| f == fid);
    let Some(shared) = windows.get(ofid.win_id) else { return false };
    shared.lock().readers.remove(&fid);
    if ofid.opened {
        release_open(&shared, fid, ofid.node, notify)
    } else {
        false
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

enum Action {
    Reply(Msg, Exts),
    NoReply,
}

struct DevServer<W: Write, F: Fn(WinDevNotice) + Send + Sync + 'static> {
    windows: WinDevRegistry,
    notify: Arc<F>,
    inflight: Arc<Inflight>,
    conn: Arc<Conn<W>>,
    msize: u32,
    extended: bool,
    fids: BTreeMap<u32, OpenFid>,
    workers: Vec<JoinHandle<()>>,
    changes: Vec<(WinId, Vec<DevNode>)>,
}

impl<W: Write + Send + 'static, F: Fn(WinDevNotice) + Send + Sync + 'static> DevServer<W, F> {
    fn io_hdr(&self) -> u32 {
        if self.extended { EXT_IO_HDR_SZ as u32 } else { IO_HDR_SZ as u32 }
    }

    fn vol_exts(&self, node: DevNode, win_id: WinId, granted_mode: u8) -> Exts {
        if node.leased() {
            let generation = self.conn.ensure_lease(node.qid_path(win_id));
            Exts {
                qid_volatility: Some(QidVolatility::new(
                    VolatilityClass::Leased,
                    generation,
                    granted_mode,
                )),
                ..Exts::default()
            }
        } else {
            Exts {
                qid_volatility: Some(QidVolatility::new(VolatilityClass::Volatile, 0, granted_mode)),
                ..Exts::default()
            }
        }
    }

    fn mark_stream(&self, node: DevNode, exts: &mut Exts) {
        if self.extended && node.streamable() {
            exts.stream_prio = Some((STREAM_TIER_BULK << 30) | stream_ceiling(self.msize));
        }
    }

    fn add_fid(&mut self, fid: u32, win_id: WinId, node: DevNode) {
        if node.leased() {
            self.conn.acquire_lease(node.qid_path(win_id));
        }
        self.fids.insert(fid, OpenFid::new(win_id, node));
    }

    fn remove_fid(&mut self, fid: u32) -> Option<OpenFid> {
        let ofid = self.fids.remove(&fid)?;
        if ofid.node.leased() {
            self.conn.release_lease(ofid.node.qid_path(ofid.win_id));
        }
        Some(ofid)
    }

    fn defer_change(&mut self, win_id: WinId, node: DevNode) {
        if let Some((last_win, nodes)) = self.changes.last_mut()
            && *last_win == win_id
        {
            if !nodes.contains(&node) {
                nodes.push(node);
            }
            return;
        }
        self.changes.push((win_id, vec![node]));
    }

    fn flush_changes(&mut self) {
        let changes = std::mem::take(&mut self.changes);
        for (win_id, nodes) in changes {
            if let Some(shared) = self.windows.get(win_id) {
                shared.changed_nodes(&nodes);
            }
        }
    }

    fn clunk_current(&mut self) {
        if let Some(ofid) = self.remove_fid(FID_CURRENT) {
            let _ = close_fid(
                &self.windows,
                &self.inflight,
                FID_CURRENT,
                ofid,
                &*self.notify,
            );
        }
    }

    fn reset_session(&mut self) {
        for (fid, ofid) in std::mem::take(&mut self.fids) {
            let _ = close_fid(&self.windows, &self.inflight, fid, ofid, &*self.notify);
        }
        self.conn.clear_session_state();
        self.changes.clear();
    }

    fn run<R: Read>(&mut self, mut reader: R) -> io::Result<()> {
        loop {
            let raw = match read_message(&mut reader, self.msize as usize) {
                Ok(Some(raw)) => raw,
                Ok(None) => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Ok(()),
            };
            let classic = raw.len() >= 7 && raw[4] == Type::Tversion.number();
            let (msg, request_exts) = if classic || !self.extended {
                let Some((msg, _)) = Msg::decode(&raw) else { return Ok(()) };
                (msg, Exts::default())
            } else {
                let Some((msg, frame)) = decode_ext_msg(&raw) else { return Ok(()) };
                (msg, frame.exts)
            };
            if matches!(msg, Msg::RleaseAck { .. }) {
                continue;
            }
            if let Msg::Tversion { tag, msize: req, version } = msg {
                let extended = version == VERSION_EXTENDED;
                let reply_version = if extended {
                    VERSION_EXTENDED.to_vec()
                } else if version.starts_with(b"9P") {
                    VERSION.to_vec()
                } else {
                    b"unknown".to_vec()
                };
                self.reset_session();
                self.msize = req.clamp(HEADER_LEN as u32 + 64, 65_536);
                let reply = Msg::Rversion { tag, msize: self.msize, version: reply_version };
                self.conn.write_msg(&reply, &Exts::default(), false)?;
                self.extended = extended;
                self.conn.extended.store(extended, Ordering::Release);
                continue;
            }
            if !msg.kind().is_request() {
                let reply =
                    Msg::Rerror { tag: 0, ename: b"9P protocol botch".to_vec() };
                self.conn.write_msg(&reply, &Exts::default(), self.extended)?;
                continue;
            }
            match self.dispatch(msg, &request_exts, false) {
                Action::Reply(reply, exts) => {
                    self.conn.write_msg(&reply, &exts, self.extended)?;
                }
                Action::NoReply => {}
            }
            self.flush_changes();
        }
    }

    fn dispatch(&mut self, msg: Msg, request_exts: &Exts, compound: bool) -> Action {
        let tag = msg.tag();
        match self.dispatch_inner(msg, request_exts, compound) {
            Ok(action) => action,
            Err(ename) => {
                Action::Reply(Msg::Rerror { tag, ename: ename.into_bytes() }, Exts::default())
            }
        }
    }

    fn dispatch_inner(
        &mut self,
        msg: Msg,
        request_exts: &Exts,
        compound: bool,
    ) -> Result<Action, String> {
        let _ = request_exts;
        let tag = msg.tag();
        match msg {
            Msg::Tversion { .. } => Err("bad fcall type".into()),
            Msg::Tauth { .. } => Err("no auth".into()),
            Msg::Tattach { fid, afid, aname, .. } => {
                if afid != NOFID {
                    return Err("no auth".into());
                }
                if self.fids.contains_key(&fid) {
                    return Err("duplicate fid".into());
                }
                let Some(win_id) = self.windows.attach_id(&aname) else {
                    return Err(String::from_utf8_lossy(EUNKID).into_owned());
                };
                self.add_fid(fid, win_id, DevNode::Root);
                let exts = self.vol_exts(DevNode::Root, win_id, 0);
                Ok(Action::Reply(Msg::Rattach { tag, qid: DevNode::Root.qid(win_id) }, exts))
            }
            Msg::Tflush { oldtag, .. } => {
                self.inflight.cancel(&|_, t| t == oldtag);
                Ok(Action::Reply(Msg::Rflush { tag }, Exts::default()))
            }
            Msg::Twalk { fid, newfid, wname, .. } => {
                let Some((win_id, base_node, base_open)) =
                    self.fids.get(&fid).map(|f| (f.win_id, f.node, f.opened))
                else {
                    return Err("unknown fid".into());
                };
                if base_open {
                    return Err("walk of open fid".into());
                }
                if newfid != fid && self.fids.contains_key(&newfid) {
                    return Err("duplicate fid".into());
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
                        (name, DevNode::Root) => {
                            DevNode::from_name(name).map(|n| (cur_win, n))
                        }
                        ("vdesk", DevNode::Wsys) => Some((cur_win, DevNode::Vdesk)),
                        ("vdeskmap", DevNode::Wsys) => Some((cur_win, DevNode::VdeskMap)),
                        ("vdeskevent", DevNode::Wsys) => Some((cur_win, DevNode::VdeskEvent)),
                        (name, DevNode::Wsys) => name
                            .parse::<WinId>()
                            .ok()
                            .filter(|id| self.windows.get(*id).is_some())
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
                    return Err("file does not exist".into());
                }
                let exts = if !failed {
                    if newfid == fid {
                        let _ = self.remove_fid(fid);
                    }
                    self.add_fid(newfid, cur_win, cur);
                    self.vol_exts(cur, cur_win, 0)
                } else {
                    Exts::default()
                };
                Ok(Action::Reply(Msg::Rwalk { tag, wqid }, exts))
            }
            Msg::Topen { fid, mode, .. } => {
                let Some((win_id, node, opened)) =
                    self.fids.get(&fid).map(|f| (f.win_id, f.node, f.opened))
                else {
                    return Err("unknown fid".into());
                };
                let Some(shared) = self.windows.get(win_id) else {
                    return Err(EDELETED.into());
                };
                let access = mode & 3;
                if node.read_only() && access != 0 {
                    return Err("permission denied".into());
                }
                if node == DevNode::Screen && !opened {
                    let Some(image) = self.windows.screen() else {
                        return Err("no top-level screen".into());
                    };
                    if let Some(ofid) = self.fids.get_mut(&fid) {
                        ofid.screen = Some(Arc::new(image));
                    }
                }
                if !opened {
                    if matches!(node, DevNode::Mouse | DevNode::Cons | DevNode::VdeskEvent) {
                        let initial_event = shared.current_event();
                        let Ok((tx, handle)) = spawn_read_worker(
                            &self.conn,
                            &self.inflight,
                            win_id,
                            fid,
                            node,
                            initial_event,
                        ) else {
                            return Err("no reader".into());
                        };
                        shared.add_reader(fid, tx);
                        self.workers.retain(|h| !h.is_finished());
                        self.workers.push(handle);
                    }
                    match node {
                        DevNode::Mouse => {
                            for n in shared.open_mouse() {
                                (self.notify)(n);
                            }
                            self.defer_change(win_id, DevNode::Wctl);
                        }
                        DevNode::ConsCtl => shared.lock().consctl_opens += 1,
                        _ => {}
                    }
                    if let Some(ofid) = self.fids.get_mut(&fid) {
                        ofid.opened = true;
                    }
                }
                let granted = match mode & 3 {
                    0 => 1,
                    1 | 2 => 2,
                    _ => 0,
                };
                let mut exts = self.vol_exts(node, win_id, granted);
                self.mark_stream(node, &mut exts);
                Ok(Action::Reply(
                    Msg::Ropen {
                        tag,
                        qid: node.qid(win_id),
                        iounit: self.msize.saturating_sub(self.io_hdr()),
                    },
                    exts,
                ))
            }
            Msg::Tread { fid, offset, count, .. } => {
                let Some((win_id, node, opened)) =
                    self.fids.get(&fid).map(|f| (f.win_id, f.node, f.opened))
                else {
                    return Err("unknown fid".into());
                };
                let Some(shared) = self.windows.get(win_id) else {
                    return Err(EDELETED.into());
                };
                let max_count =
                    (count.min(self.msize.saturating_sub(self.io_hdr()))) as usize;
                match node {
                    DevNode::Root => {
                        let mut dir_bytes = Vec::new();
                        for child in DevNode::CHILDREN {
                            dir_bytes.extend_from_slice(&encode_stat(&shared.stat_for(child)));
                        }
                        let data = slice_at(&dir_bytes, offset, max_count);
                        Ok(Action::Reply(Msg::Rread { tag, data }, Exts::default()))
                    }
                    DevNode::Wsys => {
                        let mut dir_bytes = Vec::new();
                        let vdesk = self.windows.vdesk_table();
                        if !vdesk.is_empty() {
                            dir_bytes.extend_from_slice(&encode_stat(&node_stat(
                                0,
                                DevNode::Vdesk,
                                vdesk.len() as i64,
                            )));
                            let vmap = self.windows.vdesk_map();
                            dir_bytes.extend_from_slice(&encode_stat(&node_stat(
                                0,
                                DevNode::VdeskMap,
                                vmap.len() as i64,
                            )));
                            dir_bytes.extend_from_slice(&encode_stat(&node_stat(
                                0,
                                DevNode::VdeskEvent,
                                0,
                            )));
                        }
                        for id in self.windows.ids() {
                            dir_bytes.extend_from_slice(&encode_stat(&wsys_entry(id)));
                        }
                        let data = slice_at(&dir_bytes, offset, max_count);
                        Ok(Action::Reply(Msg::Rread { tag, data }, Exts::default()))
                    }
                    DevNode::Vdesk => {
                        let bytes = self.windows.vdesk_table();
                        let data = slice_at(&bytes, offset, max_count);
                        Ok(Action::Reply(Msg::Rread { tag, data }, Exts::default()))
                    }
                    DevNode::VdeskMap => {
                        let bytes = self.windows.vdesk_map();
                        let data = slice_at(&bytes, offset, max_count);
                        Ok(Action::Reply(Msg::Rread { tag, data }, Exts::default()))
                    }
                    DevNode::Cursor => Err("cursor read not implemented".into()),
                    DevNode::Screen => {
                        let data = match self.fids.get(&fid).and_then(|f| f.screen.as_ref()) {
                            Some(image) => slice_at(image, offset, max_count),
                            None => Vec::new(),
                        };
                        Ok(Action::Reply(Msg::Rread { tag, data }, Exts::default()))
                    }
                    node @ (DevNode::Mouse | DevNode::Cons | DevNode::VdeskEvent) => {
                        if compound {
                            return Err("blocking read in compound".into());
                        }
                        let Some(tx) = shared.reader(fid).filter(|_| opened) else {
                            return Err("fid not open".into());
                        };
                        if node == DevNode::Mouse && max_count == 0 {
                            return Ok(Action::Reply(
                                Msg::Rread { tag, data: Vec::new() },
                                Exts::default(),
                            ));
                        }
                        if node == DevNode::VdeskEvent && max_count == 0 {
                            return Ok(Action::Reply(
                                Msg::Rread { tag, data: Vec::new() },
                                Exts::default(),
                            ));
                        }
                        let serial = self.inflight.start(&shared, fid, tag);
                        let req = ReadReq {
                            shared: Arc::clone(&shared),
                            serial,
                            fid,
                            tag,
                            count: max_count,
                            reply: ReadReply::Classic { extended: self.extended },
                        };
                        if tx.send(req).is_err() {
                            self.inflight.finish(serial);
                            return Ok(Action::NoReply);
                        }
                        Ok(Action::NoReply)
                    }
                    other => {
                        let bytes = shared.snapshot_bytes(other);
                        let data = slice_at(&bytes, offset, max_count);
                        Ok(Action::Reply(Msg::Rread { tag, data }, Exts::default()))
                    }
                }
            }
            Msg::Twrite { fid, data, .. } => {
                let Some((win_id, node)) =
                    self.fids.get(&fid).map(|f| (f.win_id, f.node))
                else {
                    return Err("unknown fid".into());
                };
                let Some(shared) = self.windows.get(win_id) else {
                    return Err(EDELETED.into());
                };
                let count = data.len() as u32;
                match node {
                    DevNode::Cons => {
                        let text = String::from_utf8_lossy(&data).into_owned();
                        (self.notify)(WinDevNotice::ConsWrite { win_id, text });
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
                            (self.notify)(WinDevNotice::GuiChanged { win_id, active });
                            self.defer_change(win_id, DevNode::Wctl);
                        }
                    }
                    DevNode::Wctl => {
                        let command = String::from_utf8_lossy(&data).trim().to_owned();
                        if !command.is_empty() {
                            (self.notify)(WinDevNotice::Wctl { win_id, command });
                        }
                        self.defer_change(win_id, DevNode::Wctl);
                    }
                    DevNode::Vdesk => {
                        let command = String::from_utf8_lossy(&data).trim().to_owned();
                        if !command.is_empty() {
                            (self.notify)(WinDevNotice::Vdesk { command });
                        }
                        self.defer_change(win_id, DevNode::Vdesk);
                        self.defer_change(win_id, DevNode::VdeskMap);
                    }
                    DevNode::Label => {
                        let label = String::from_utf8_lossy(&data).trim().to_owned();
                        shared.lock().label = label.clone();
                        (self.notify)(WinDevNotice::Label { win_id, label });
                        self.defer_change(win_id, DevNode::Label);
                    }
                    DevNode::Snarf => {
                        *shared.snarf.lock().unwrap_or_else(|e| e.into_inner()) = data;
                    }
                    DevNode::Wdir => {
                        let mut g = shared.lock();
                        if let Some(dir) = apply_wdir(&g.dir, &data) {
                            g.dir = dir;
                        }
                    }
                    DevNode::Cursor => {
                        let cursor = WinCursor::parse(&data);
                        shared.lock().cursor = cursor;
                        (self.notify)(WinDevNotice::Cursor { win_id, cursor });
                    }
                    _ => return Err("permission denied".into()),
                }
                Ok(Action::Reply(Msg::Rwrite { tag, count }, Exts::default()))
            }
            Msg::Tclunk { fid, .. } => {
                match self.remove_fid(fid) {
                    Some(ofid) => {
                        let win_id = ofid.win_id;
                        if close_fid(&self.windows, &self.inflight, fid, ofid, &*self.notify) {
                            self.defer_change(win_id, DevNode::Wctl);
                        }
                    }
                    None => self.inflight.cancel(&|f, _| f == fid),
                }
                Ok(Action::Reply(Msg::Rclunk { tag }, Exts::default()))
            }
            Msg::Tstat { fid, .. } => {
                let Some((win_id, node)) =
                    self.fids.get(&fid).map(|f| (f.win_id, f.node))
                else {
                    return Err("unknown fid".into());
                };
                let stat = match self.windows.get(win_id) {
                    Some(shared) => shared.stat_for(node),
                    None => node_stat(win_id, node, 0),
                };
                Ok(Action::Reply(
                    Msg::Rstat { tag, stat: encode_stat(&stat) },
                    Exts::default(),
                ))
            }
            Msg::Tcreate { .. } | Msg::Tremove { .. } | Msg::Twstat { .. } => {
                Err("permission denied".into())
            }
            Msg::Tcompound { num_ops, op_stream, .. } => {
                if !self.extended {
                    return Err("bad fcall type".into());
                }
                let (num_completed, status, result_stream) =
                    self.handle_compound(num_ops, &op_stream);
                Ok(Action::Reply(
                    Msg::Rcompound { tag, num_completed, status, result_stream },
                    Exts::default(),
                ))
            }
            Msg::Tstream { fid_handle, stream_id, offset, count, flags, data, .. } => {
                if !self.extended {
                    return Err("bad fcall type".into());
                }
                self.handle_stream(
                    tag, fid_handle, stream_id, offset, count, flags, data, compound,
                )
            }
            _ => Err("bad fcall type".into()),
        }
    }

    fn handle_stream(
        &mut self,
        tag: u16,
        fid_handle: [u8; 8],
        stream_id: u32,
        offset: u64,
        count: u32,
        flags: u16,
        data: Vec<u8>,
        compound: bool,
    ) -> Result<Action, String> {
        let handle = u64::from_le_bytes(fid_handle);
        let fid = u32::try_from(handle).map_err(|_| "bad stream handle".to_string())?;
        let Some((win_id, node, opened)) =
            self.fids.get(&fid).map(|f| (f.win_id, f.node, f.opened))
        else {
            return Err("unknown fid".into());
        };
        if !node.streamable() {
            return Err("not a stream file".into());
        }
        let open_bits = flags & (STREAM_OPEN_READ | STREAM_OPEN_WRITE);
        if open_bits != 0 && flags & (STREAM_DATA | STREAM_CREDIT) == 0 {
            if !opened {
                return Err("fid not open".into());
            }
            if node == DevNode::Mouse && open_bits & STREAM_OPEN_WRITE != 0 {
                return Err("permission denied".into());
            }
            let ceiling = stream_ceiling(self.msize);
            let runtime = StreamRt {
                fid,
                win_id,
                node,
                readable: open_bits & STREAM_OPEN_READ != 0,
                writable: open_bits & STREAM_OPEN_WRITE != 0,
                ceiling,
                credit: ceiling,
                committed: offset,
            };
            self.conn
                .streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(stream_id, runtime);
            return Ok(Action::Reply(
                Msg::Rstream { tag, stream_id, chunk_seq: offset, data: Vec::new() },
                stream_exts(ceiling),
            ));
        }
        let Some(mut runtime) = self
            .conn
            .streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&stream_id)
            .copied()
        else {
            return Err("stream is not open".into());
        };
        if runtime.fid != fid || runtime.win_id != win_id || runtime.node != node {
            return Err("stream file mismatch".into());
        }
        if flags & STREAM_CREDIT != 0 {
            let credit = if count == 0 {
                runtime.ceiling
            } else {
                count.min(runtime.ceiling)
            };
            runtime.credit = credit;
            self.conn
                .streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(stream_id, runtime);
            return Ok(Action::Reply(
                Msg::Rstream {
                    tag,
                    stream_id,
                    chunk_seq: runtime.committed,
                    data: Vec::new(),
                },
                stream_exts(credit),
            ));
        }
        if flags & STREAM_FIN != 0 {
            self.conn
                .streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&stream_id);
            return Ok(Action::Reply(
                Msg::Rstream {
                    tag,
                    stream_id,
                    chunk_seq: runtime.committed,
                    data: Vec::new(),
                },
                stream_exts(0),
            ));
        }
        if flags & STREAM_DATA == 0 {
            return Err("stream flag has no data".into());
        }
        if count > runtime.credit {
            return Err("stream credit exceeded".into());
        }
        if offset.checked_add(u64::from(count)).is_none() {
            return Err("stream offset overflow".into());
        }
        if !data.is_empty() {
            if !runtime.writable {
                return Err("stream is not open for writing".into());
            }
            if offset != runtime.committed {
                return Err("stream write cursor mismatch".into());
            }
            if data.len() != count as usize {
                return Err("stream write count does not match the payload".into());
            }
            let Some(shared) = self.windows.get(win_id) else {
                return Err(EDELETED.into());
            };
            let accepted = match node {
                DevNode::Cons => {
                    let text = String::from_utf8_lossy(&data).into_owned();
                    (self.notify)(WinDevNotice::ConsWrite { win_id, text });
                    data.len() as u32
                }
                _ => return Err("permission denied".into()),
            };
            let (committed, credit) = self
                .conn
                .stream_write_done(stream_id, fid, accepted)
                .unwrap_or((runtime.committed.saturating_add(u64::from(accepted)), 0));
            let _ = shared;
            return Ok(Action::Reply(
                Msg::Rstream { tag, stream_id, chunk_seq: committed, data: Vec::new() },
                stream_exts(credit),
            ));
        }
        if !runtime.readable {
            return Err("stream is not open for reading".into());
        }
        if count == 0 {
            return Ok(Action::Reply(
                Msg::Rstream {
                    tag,
                    stream_id,
                    chunk_seq: runtime.committed,
                    data: Vec::new(),
                },
                stream_exts(runtime.credit),
            ));
        }
        if compound {
            return Err("blocking stream read in compound".into());
        }
        let Some(shared) = self.windows.get(win_id) else {
            return Err(EDELETED.into());
        };
        let Some(tx) = shared.reader(fid).filter(|_| opened) else {
            return Err("fid not open".into());
        };
        let want = count.min(stream_ceiling(self.msize));
        let serial = self.inflight.start(&shared, fid, tag);
        let req = ReadReq {
            shared: Arc::clone(&shared),
            serial,
            fid,
            tag,
            count: want as usize,
            reply: ReadReply::Stream { stream_id, offset },
        };
        if tx.send(req).is_err() {
            self.inflight.finish(serial);
            return Err("no reader".into());
        }
        Ok(Action::NoReply)
    }

    fn handle_compound(&mut self, num_ops: u16, op_stream: &[u8]) -> (u16, u16, Vec<u8>) {
        if num_ops as usize > MAX_COMPOUND_OPS {
            return (0, COMPOUND_EINVAL, Vec::new());
        }
        let mut ops = Vec::new();
        let mut rest = op_stream;
        while !rest.is_empty() {
            if rest.len() < 7 {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
            let size = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
            if size < 7 || size > rest.len() {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
            let Some((message, took)) = Msg::decode(&rest[..size]) else {
                return (0, COMPOUND_EINVAL, Vec::new());
            };
            if took != size || !message.kind().is_request() {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
            ops.push(message);
            rest = &rest[size..];
        }
        if ops.len() != num_ops as usize {
            return (0, COMPOUND_EINVAL, Vec::new());
        }
        let mut seen_mutator = false;
        let mut trailing = false;
        for message in &ops {
            let is_prefix = matches!(message, Msg::Twalk { .. } | Msg::Tstat { .. });
            let is_mutator = matches!(
                message,
                Msg::Topen { .. }
                    | Msg::Tcreate { .. }
                    | Msg::Twrite { .. }
                    | Msg::Tremove { .. }
                    | Msg::Twstat { .. }
            );
            let is_trailing = matches!(
                message,
                Msg::Tread { fid, .. } | Msg::Tclunk { fid, .. } if *fid == FID_CURRENT
            );
            if !is_prefix && !is_mutator && !is_trailing {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
            if is_trailing {
                trailing = true;
                continue;
            }
            if trailing {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
            if is_mutator {
                if seen_mutator {
                    return (0, COMPOUND_EINVAL, Vec::new());
                }
                seen_mutator = true;
            } else if seen_mutator {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
        }
        self.clunk_current();
        let mut results = Vec::new();
        let mut completed = 0u16;
        for message in ops {
            match self.dispatch(message, &Exts::default(), true) {
                Action::Reply(reply, _) => {
                    if let Msg::Rerror { ref ename, .. } = reply {
                        let status = match ename.as_slice() {
                            b"file does not exist"
                            | b"file not found"
                            | b"unknown fid"
                            | b"no such file"
                            | b"bad fid" => COMPOUND_ENOENT,
                            _ => COMPOUND_EIO,
                        };
                        self.clunk_current();
                        return (completed, status, results);
                    }
                    let Some(frame) = reply.to_vec() else {
                        self.clunk_current();
                        return (completed, COMPOUND_EIO, results);
                    };
                    results.extend_from_slice(&frame);
                    completed += 1;
                }
                Action::NoReply => {
                    self.clunk_current();
                    return (completed, COMPOUND_EIO, results);
                }
            }
        }
        (completed, COMPOUND_OK, results)
    }
}

/// Serve every window in `windows` over one 9P2000 connection until EOF, each
/// attached by its id, dispatching blocking `mouse`/`cons` reads on worker threads.
pub fn serve_windows<R, W, F>(
    reader: R,
    writer: W,
    windows: WinDevRegistry,
    notify: F,
) -> io::Result<()>
where
    R: Read,
    W: Write + Send + 'static,
    F: Fn(WinDevNotice) + Send + Sync + 'static,
{
    let notify = Arc::new(notify);
    let inflight = Arc::new(Inflight::default());
    let conn = Arc::new(Conn::new(writer));
    let sink: Arc<dyn LeaseSink> = conn.clone();
    windows.hub.register(Arc::downgrade(&sink));
    drop(sink);
    let mut server = DevServer {
        windows,
        notify,
        inflight,
        conn: Arc::clone(&conn),
        msize: 8192 + IO_HDR_SZ as u32,
        extended: false,
        fids: BTreeMap::new(),
        workers: Vec::new(),
        changes: Vec::new(),
    };
    let outcome = server.run(reader);
    server.reset_session();
    for h in server.workers.drain(..) {
        let _ = h.join();
    }
    outcome
}

fn release_open(
    shared: &WinDevShared,
    fid: u32,
    node: DevNode,
    notify: &dyn Fn(WinDevNotice),
) -> bool {
    let mut notices = Vec::new();
    let mut lifecycle_changed = false;
    {
        let mut g = shared.lock();
        let win_id = g.win_id;
        let was = g.gui_active();
        let mut mouse_closed = false;
        match node {
            DevNode::Mouse => {
                g.mouse.close_reader(u64::from(fid));
                g.mouse_opens = g.mouse_opens.saturating_sub(1);
                lifecycle_changed = true;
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
                lifecycle_changed = true;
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
    lifecycle_changed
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
            write_frame(&mut c_write, &msg, &Exts::default(), false).unwrap();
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
