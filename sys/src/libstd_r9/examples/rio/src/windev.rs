//! Per-window Plan 9 `/dev` 9P2000 server mounted `MBEFORE` on `/dev` inside
//! each `rio` window's private namespace (`rfork(RFNAMEG)`).
//!
//! Exposes `winname`, `winid`, `window`, `wctl`, `mouse`, `cons`, `consctl`,
//! `label`, and `snarf`.  Blocking `Tread`s on `mouse` and `cons` run off the
//! dispatch loop so concurrent readers (e.g. a GUI app reading `/dev/mouse` on
//! one thread and `/dev/cons` on another) never head-of-line block each other.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex};

use r9_9p::{
    DMDIR, HEADER_LEN, IO_HDR_SZ, Msg, NOFID, Qid, Stat, VERSION, read_message, write_message,
};
use r9_draw::geom::Rectangle;
use r9_draw::input::{MOUSE_PACKET_LEN, MouseEvent};

use crate::window::WinId;

/// Asynchronous notices sent from a window's 9P `/dev` server back to `rio`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WinDevNotice {
    /// A GUI client opened (`true`) or closed (`false`) `/dev/mouse` (or raw `/dev/consctl`).
    GuiChanged { win_id: WinId, active: bool },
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
}

impl DevNode {
    const CHILDREN: [DevNode; 9] = [
        DevNode::WinName,
        DevNode::WinId,
        DevNode::Window,
        DevNode::Wctl,
        DevNode::Mouse,
        DevNode::Cons,
        DevNode::ConsCtl,
        DevNode::Label,
        DevNode::Snarf,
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
        };
        (u64::from(win_id) << 16) | code
    }

    fn qid(self, win_id: WinId) -> Qid {
        Qid { r#type: if self.is_dir() { 0x80 } else { 0 }, vers: 0, path: self.qid_path(win_id) }
    }

    fn mode(self) -> u32 {
        match self {
            Self::Root => DMDIR | 0o555,
            Self::WinName | Self::WinId | Self::Window | Self::Mouse => 0o444,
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
    mouse_queue: VecDeque<[u8; MOUSE_PACKET_LEN]>,
    mouse_partial: Option<([u8; MOUSE_PACKET_LEN], usize)>,
    mouse_opens: usize,
    cons_queue: VecDeque<u8>,
    cons_raw: bool,
    consctl_opens: usize,
    active_reads: BTreeSet<(u32, u16)>,
    flushed_tags: BTreeSet<u16>,
    closed: bool,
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
                mouse_queue: VecDeque::new(),
                mouse_partial: None,
                mouse_opens: 0,
                cons_queue: VecDeque::new(),
                cons_raw: false,
                consctl_opens: 0,
                active_reads: BTreeSet::new(),
                flushed_tags: BTreeSet::new(),
                closed: false,
            }),
            mouse_cv: Condvar::new(),
            cons_cv: Condvar::new(),
            snarf,
        }
    }

    pub fn win_id(&self) -> WinId {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).win_id
    }

    pub fn winname(&self) -> String {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).winname.clone()
    }

    pub fn is_gui_active(&self) -> bool {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.mouse_opens > 0 || g.cons_raw
    }

    pub fn set_window_state(&self, inner_rect: Rectangle, focused: bool, hidden: bool) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let resized = g.inner_rect != inner_rect;
        g.inner_rect = inner_rect;
        g.focused = focused;
        g.hidden = hidden;
        if resized && g.mouse_opens > 0 {
            let ev = MouseEvent { xy: inner_rect.min, resized: true, ..MouseEvent::default() };
            g.mouse_queue.push_back(ev.encode_49b());
            self.mouse_cv.notify_all();
        }
    }

    pub fn push_mouse(&self, event: &MouseEvent) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.mouse_opens == 0 || g.closed {
            return;
        }
        // Coalesce consecutive plain motion packets if the client is behind.
        if !event.resized && event.buttons == 0 && g.mouse_queue.len() > 8 {
            g.mouse_queue.pop_back();
        }
        if g.mouse_queue.len() < 128 {
            g.mouse_queue.push_back(event.encode_49b());
        }
        self.mouse_cv.notify_all();
    }

    pub fn push_cons_rune(&self, ch: char) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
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

    pub fn close(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.closed = true;
        self.mouse_cv.notify_all();
        self.cons_cv.notify_all();
    }

    fn register_read(&self, fid: u32, tag: u16) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.active_reads.insert((fid, tag));
    }

    fn read_mouse_blocking(&self, fid: u32, tag: u16, count: usize) -> Option<Vec<u8>> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.active_reads.insert((fid, tag));
        let res = loop {
            if g.flushed_tags.remove(&tag) {
                break None;
            }
            if let Some((rec, at)) = g.mouse_partial.take() {
                let n = count.min(MOUSE_PACKET_LEN - at);
                let out = rec[at..at + n].to_vec();
                if at + n < MOUSE_PACKET_LEN {
                    g.mouse_partial = Some((rec, at + n));
                }
                break Some(out);
            }
            if let Some(rec) = g.mouse_queue.pop_front() {
                let n = count.min(MOUSE_PACKET_LEN);
                let out = rec[..n].to_vec();
                if n < MOUSE_PACKET_LEN {
                    g.mouse_partial = Some((rec, n));
                }
                break Some(out);
            }
            if g.closed {
                break Some(Vec::new());
            }
            g = self.mouse_cv.wait(g).unwrap_or_else(|e| e.into_inner());
        };
        g.active_reads.remove(&(fid, tag));
        res
    }

    fn read_cons_blocking(&self, fid: u32, tag: u16, count: usize) -> Option<Vec<u8>> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.active_reads.insert((fid, tag));
        let res = loop {
            if g.flushed_tags.remove(&tag) {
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
        g.active_reads.remove(&(fid, tag));
        res
    }

    fn cancel_tag(&self, tag: u16) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.active_reads.iter().any(|&(_, t)| t == tag) {
            g.flushed_tags.insert(tag);
            self.mouse_cv.notify_all();
            self.cons_cv.notify_all();
        }
    }

    fn cancel_fid(&self, fid: u32) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let tags: Vec<u16> = g.active_reads.iter().filter(|&&(f, _)| f == fid).map(|&(_, t)| t).collect();
        if !tags.is_empty() {
            for tag in tags {
                g.flushed_tags.insert(tag);
            }
            self.mouse_cv.notify_all();
            self.cons_cv.notify_all();
        }
    }

    fn snapshot_bytes(&self, node: DevNode) -> Vec<u8> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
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
            DevNode::Snarf => {
                drop(g);
                self.snarf.lock().unwrap_or_else(|e| e.into_inner()).clone()
            }
            DevNode::Root | DevNode::Mouse | DevNode::Cons => Vec::new(),
        }
    }

    fn stat_for(&self, node: DevNode) -> Stat {
        let win_id = self.win_id();
        let len = if matches!(node, DevNode::Root | DevNode::Mouse | DevNode::Cons) {
            0
        } else {
            self.snapshot_bytes(node).len() as i64
        };
        Stat {
            r#type: 0,
            dev: 0,
            qid: node.qid(win_id),
            mode: node.mode(),
            atime: 0,
            mtime: 0,
            length: len,
            name: node.name().as_bytes().to_vec(),
            uid: b"glenda".to_vec(),
            gid: b"glenda".to_vec(),
            muid: b"glenda".to_vec(),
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

struct OpenFid {
    node: DevNode,
    opened: bool,
}

/// Serve a window's `/dev` 9P2000 session over separate reader and writer halves
/// until EOF, dispatching blocking `mouse`/`cons` reads on worker threads.
pub fn serve_window_dev<R, W, F>(
    mut reader: R,
    writer: W,
    shared: Arc<WinDevShared>,
    notify: F,
) -> io::Result<()>
where
    R: Read,
    W: Write + Send + 'static,
    F: Fn(WinDevNotice) + Send + Sync + 'static,
{
    let writer = Arc::new(Mutex::new(writer));
    let notify = Arc::new(notify);
    let io_hdr = IO_HDR_SZ as u32;
    let mut msize: u32 = 8192 + io_hdr;
    let mut fids: BTreeMap<u32, OpenFid> = BTreeMap::new();
    let win_id = shared.win_id();

    let (mouse_tx, mouse_rx) = std::sync::mpsc::channel::<(u32, u16, usize)>();
    let mouse_worker = {
        let shared_c = Arc::clone(&shared);
        let writer_c = Arc::clone(&writer);
        std::thread::Builder::new().name(format!("rio-dev-m-{win_id}")).spawn(move || {
            while let Ok((fid, tag, max_count)) = mouse_rx.recv() {
                if let Some(data) = shared_c.read_mouse_blocking(fid, tag, max_count) {
                    let mut w = writer_c.lock().unwrap_or_else(|e| e.into_inner());
                    if write_msg(&mut *w, &Msg::Rread { tag, data }).is_err() {
                        break;
                    }
                }
            }
        })
    };
    let (cons_tx, cons_rx) = std::sync::mpsc::channel::<(u32, u16, usize)>();
    let cons_worker = {
        let shared_c = Arc::clone(&shared);
        let writer_c = Arc::clone(&writer);
        std::thread::Builder::new().name(format!("rio-dev-c-{win_id}")).spawn(move || {
            while let Ok((fid, tag, max_count)) = cons_rx.recv() {
                if let Some(data) = shared_c.read_cons_blocking(fid, tag, max_count) {
                    let mut w = writer_c.lock().unwrap_or_else(|e| e.into_inner());
                    if write_msg(&mut *w, &Msg::Rread { tag, data }).is_err() {
                        break;
                    }
                }
            }
        })
    };

    let send = |writer: &Arc<Mutex<W>>, msg: &Msg| -> io::Result<()> {
        let mut w = writer.lock().unwrap_or_else(|e| e.into_inner());
        write_msg(&mut *w, msg)
    };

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
                fids.clear();
                send(&writer, &Msg::Rversion { tag, msize, version: reply_ver })?;
            }
            Msg::Tauth { tag, .. } => {
                send(&writer, &Msg::Rerror { tag, ename: b"no auth".to_vec() })?;
            }
            Msg::Tattach { tag, fid, afid, .. } => {
                if afid != NOFID {
                    send(&writer, &Msg::Rerror { tag, ename: b"no auth".to_vec() })?;
                    continue;
                }
                if fids.contains_key(&fid) {
                    send(&writer, &Msg::Rerror { tag, ename: b"duplicate fid".to_vec() })?;
                    continue;
                }
                fids.insert(fid, OpenFid { node: DevNode::Root, opened: false });
                send(&writer, &Msg::Rattach { tag, qid: DevNode::Root.qid(win_id) })?;
            }
            Msg::Tflush { tag, oldtag } => {
                shared.cancel_tag(oldtag);
                send(&writer, &Msg::Rflush { tag })?;
            }
            Msg::Twalk { tag, fid, newfid, wname } => {
                let Some(base_node) = fids.get(&fid).map(|f| f.node) else {
                    send(&writer, &Msg::Rerror { tag, ename: b"unknown fid".to_vec() })?;
                    continue;
                };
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
                    fids.insert(newfid, OpenFid { node: cur, opened: false });
                }
                send(&writer, &Msg::Rwalk { tag, wqid })?;
            }
            Msg::Topen { tag, fid, mode } => {
                let Some(ofid) = fids.get_mut(&fid) else {
                    send(&writer, &Msg::Rerror { tag, ename: b"unknown fid".to_vec() })?;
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
                );
                if read_only && access != 0 {
                    send(&writer, &Msg::Rerror { tag, ename: b"permission denied".to_vec() })?;
                    continue;
                }
                if !ofid.opened {
                    ofid.opened = true;
                    match ofid.node {
                        DevNode::Mouse => {
                            let became_active = {
                                let mut g = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                                let was = g.mouse_opens > 0 || g.cons_raw;
                                g.mouse_opens += 1;
                                !was
                            };
                            if became_active {
                                notify(WinDevNotice::GuiChanged { win_id, active: true });
                            }
                        }
                        DevNode::ConsCtl => {
                            let mut g = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                            g.consctl_opens += 1;
                        }
                        _ => {}
                    }
                }
                let qid = ofid.node.qid(win_id);
                send(&writer, &Msg::Ropen { tag, qid, iounit: msize.saturating_sub(io_hdr) })?;
            }
            Msg::Tread { tag, fid, offset, count } => {
                let Some(node) = fids.get(&fid).map(|f| f.node) else {
                    send(&writer, &Msg::Rerror { tag, ename: b"unknown fid".to_vec() })?;
                    continue;
                };
                let max_count = (count.min(msize.saturating_sub(io_hdr))) as usize;
                match node {
                    DevNode::Root => {
                        let mut dir_bytes = Vec::new();
                        for child in DevNode::CHILDREN {
                            dir_bytes.extend_from_slice(&encode_stat(&shared.stat_for(child)));
                        }
                        let data = slice_at(&dir_bytes, offset, max_count);
                        send(&writer, &Msg::Rread { tag, data })?;
                    }
                    DevNode::Mouse => {
                        shared.register_read(fid, tag);
                        let _ = mouse_tx.send((fid, tag, max_count));
                    }
                    DevNode::Cons => {
                        shared.register_read(fid, tag);
                        let _ = cons_tx.send((fid, tag, max_count));
                    }
                    other => {
                        let bytes = shared.snapshot_bytes(other);
                        let data = slice_at(&bytes, offset, max_count);
                        send(&writer, &Msg::Rread { tag, data })?;
                    }
                }
            }
            Msg::Twrite { tag, fid, data, .. } => {
                let Some(node) = fids.get(&fid).map(|f| f.node) else {
                    send(&writer, &Msg::Rerror { tag, ename: b"unknown fid".to_vec() })?;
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
                            let mut g = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                            let was = g.mouse_opens > 0 || g.cons_raw;
                            for word in text.split_whitespace() {
                                if word.starts_with("rawon") {
                                    g.cons_raw = true;
                                } else if word.starts_with("rawoff") {
                                    g.cons_raw = false;
                                }
                            }
                            let now = g.mouse_opens > 0 || g.cons_raw;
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
                            let mut g = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
                            g.label = label.clone();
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
                shared.cancel_fid(fid);
                if let Some(ofid) = fids.remove(&fid)
                    && ofid.opened
                {
                    release_open(&shared, ofid.node, &*notify);
                }
                send(&writer, &Msg::Rclunk { tag })?;
            }
            Msg::Tstat { tag, fid } => {
                let Some(node) = fids.get(&fid).map(|f| f.node) else {
                    send(&writer, &Msg::Rerror { tag, ename: b"unknown fid".to_vec() })?;
                    continue;
                };
                send(&writer, &Msg::Rstat { tag, stat: encode_stat(&shared.stat_for(node)) })?;
            }
            Msg::Tcreate { tag, .. } | Msg::Tremove { tag, .. } | Msg::Twstat { tag, .. } => {
                send(&writer, &Msg::Rerror { tag, ename: b"permission denied".to_vec() })?;
            }
            _ => {
                send(&writer, &Msg::Rerror { tag: 0, ename: b"9P protocol botch".to_vec() })?;
            }
        }
    }

    for (_, ofid) in fids {
        if ofid.opened {
            release_open(&shared, ofid.node, &*notify);
        }
    }
    drop(mouse_tx);
    drop(cons_tx);
    shared.close();
    if let Ok(h) = mouse_worker {
        let _ = h.join();
    }
    if let Ok(h) = cons_worker {
        let _ = h.join();
    }
    Ok(())
}

fn release_open(shared: &WinDevShared, node: DevNode, notify: &dyn Fn(WinDevNotice)) {
    let win_id = shared.win_id();
    let changed = {
        let mut g = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        let was = g.mouse_opens > 0 || g.cons_raw;
        match node {
            DevNode::Mouse => g.mouse_opens = g.mouse_opens.saturating_sub(1),
            DevNode::ConsCtl => {
                g.consctl_opens = g.consctl_opens.saturating_sub(1);
                if g.consctl_opens == 0 {
                    g.cons_raw = false;
                }
            }
            _ => {}
        }
        let now = g.mouse_opens > 0 || g.cons_raw;
        if g.mouse_opens == 0 {
            g.mouse_queue.clear();
            g.mouse_partial = None;
        }
        if !now {
            g.cons_queue.clear();
        }
        if was != now { Some(now) } else { None }
    };
    if let Some(active) = changed {
        notify(WinDevNotice::GuiChanged { win_id, active });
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

        // Read /dev/winname.
        assert!(matches!(
            rpc(Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"winname".to_vec()] }),
            Msg::Rwalk { .. }
        ));
        assert!(matches!(rpc(Msg::Topen { tag: 3, fid: 2, mode: 0 }), Msg::Ropen { .. }));
        match rpc(Msg::Tread { tag: 4, fid: 2, offset: 0, count: 64 }) {
            Msg::Rread { data, .. } => assert_eq!(data, b"win.7"),
            other => panic!("unexpected {other:?}"),
        }

        // Open /dev/mouse -> GuiChanged(true), push event, read 49 bytes, clunk -> GuiChanged(false).
        assert!(matches!(
            rpc(Msg::Twalk { tag: 5, fid: 1, newfid: 3, wname: vec![b"mouse".to_vec()] }),
            Msg::Rwalk { .. }
        ));
        assert!(matches!(rpc(Msg::Topen { tag: 6, fid: 3, mode: 0 }), Msg::Ropen { .. }));
        assert_eq!(nrx.recv().unwrap(), WinDevNotice::GuiChanged { win_id: 7, active: true });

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

        drop(c_write);
        drop(c_read);
        handle.join().unwrap();
    }
}
