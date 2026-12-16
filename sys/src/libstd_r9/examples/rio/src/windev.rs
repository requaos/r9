//! Per-window Plan 9 `/dev` 9P2000 server mounted `MBEFORE` on `/dev` inside
//! each `rio` window's private namespace (`rfork(RFNAMEG)`).
//!
//! Exposes `winname`, `winid`, `window`, `wctl`, `mouse`, `cons`, `consctl`,
//! `label`, `snarf` and the read-only `scroll` wheel step.  Blocking `Tread`s on `mouse` and `cons` run off the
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
}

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
}

impl DevNode {
    const CHILDREN: [DevNode; 10] = [
        DevNode::WinName,
        DevNode::WinId,
        DevNode::Window,
        DevNode::Wctl,
        DevNode::Mouse,
        DevNode::Cons,
        DevNode::ConsCtl,
        DevNode::Label,
        DevNode::Snarf,
        DevNode::Scroll,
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
        }
    }

    fn is_dir(self) -> bool {
        matches!(self, Self::Root)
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
        };
        (u64::from(win_id) << 16) | code
    }

    fn qid(self, win_id: WinId) -> Qid {
        Qid { r#type: if self.is_dir() { 0x80 } else { 0 }, vers: 0, path: self.qid_path(win_id) }
    }

    fn mode(self) -> u32 {
        match self {
            Self::Root => DMDIR | 0o555,
            Self::WinName | Self::WinId | Self::Window | Self::Mouse | Self::Scroll => 0o444,
            Self::Wctl | Self::Cons | Self::ConsCtl | Self::Label | Self::Snarf => 0o666,
        }
    }
}

struct WinDevInner {
    win_id: WinId,
    winname: String,
    inner_rect: Rectangle,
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

    /// True while `/dev/mouse` is open or `/dev/consctl` is raw.
    pub fn is_gui_active(&self) -> bool {
        self.lock().gui_active()
    }

    /// True while at least one fid has `/dev/mouse` open.
    pub fn is_mouse_open(&self) -> bool {
        self.lock().mouse_opens > 0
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
            DevNode::Wctl => format!(
                "{:11} {:11} {:11} {:11} {:11} {:11}\n",
                g.inner_rect.min.x,
                g.inner_rect.min.y,
                g.inner_rect.max.x,
                g.inner_rect.max.y,
                if g.focused { "current" } else { "notcurrent" },
                if g.hidden { "hidden" } else { "visible" },
            )
            .into_bytes(),
            DevNode::ConsCtl => if g.cons_raw { b"raw\n".to_vec() } else { b"cooked\n".to_vec() },
            DevNode::Label => format!("{}\n", g.label).into_bytes(),
            DevNode::Scroll => g.scroll.render().into_bytes(),
            DevNode::Snarf => {
                drop(g);
                self.snarf.lock().unwrap_or_else(|e| e.into_inner()).clone()
            }
            DevNode::Root | DevNode::Mouse | DevNode::Cons => Vec::new(),
        }
    }

    fn stat_for(&self, node: DevNode) -> Stat {
        let len = if matches!(node, DevNode::Root | DevNode::Mouse | DevNode::Cons) {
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
}

impl OpenFid {
    fn new(win_id: WinId, node: DevNode) -> Self {
        Self { win_id, node, opened: false }
    }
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
                let mut wqid = Vec::with_capacity(wname.len());
                let mut failed = false;
                for name in &wname {
                    let s = String::from_utf8_lossy(name);
                    let next = if s == ".." || s == "." {
                        Some(DevNode::Root)
                    } else if cur == DevNode::Root {
                        DevNode::from_name(&s)
                    } else {
                        None
                    };
                    if let Some(n) = next {
                        cur = n;
                        wqid.push(n.qid(win_id));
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
                    fids.insert(newfid, OpenFid::new(win_id, cur));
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
                let read_only = matches!(
                    ofid.node,
                    DevNode::Root
                        | DevNode::WinName
                        | DevNode::WinId
                        | DevNode::Window
                        | DevNode::Mouse
                        | DevNode::Scroll
                );
                if read_only && access != 0 {
                    send(&writer, &Msg::Rerror { tag, ename: b"permission denied".to_vec() })?;
                    continue;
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
