//! The synthetic `/dev/wsys` 9P2000 server and the `r9-draw` compositor
//! pass over a mockable [`r9_draw::display::DrawTransport`].

use std::sync::{Arc, Mutex};

use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat, VolatilityClass};
use r9_desktop_config::{ColorRole, ResolvedDesktop};
use r9_draw::color::{Channel, Color, RGB24};
use r9_draw::display::{Display, DrawTransport};
use r9_draw::geom::Rectangle;
use r9_gpui::theme::{Theme, bevel_highlight, bevel_shadow, to_draw_color};

use crate::geometry::{bevel_is_highlight, rounded_row_span};
use crate::vdesk::VdeskEffect;
use crate::window::{
    BODY_COLOR, DESKTOP_COLOR, FOCUS_BORDER, IDLE_BORDER, TITLE_COLOR, WinId, Window, WindowManager,
};

/// A file in a window directory.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WsysFile {
    /// Console output.
    Cons,
    /// `rawon`, `rawoff`, `holdon`, `holdoff`.
    ConsCtl,
    /// Title bar text.
    Label,
    /// 49-byte mouse records.
    Mouse,
    /// Window control.
    Wctl,
    /// The window id as text.
    Window,
    /// The window id as text (alias).
    WinId,
    /// The shared snarf buffer.
    Snarf,
    /// Read-only wheel step: `N\n` or `page\n`.
    Scroll,
}

impl WsysFile {
    fn name(self) -> &'static str {
        match self {
            Self::Cons => "cons",
            Self::ConsCtl => "consctl",
            Self::Label => "label",
            Self::Mouse => "mouse",
            Self::Wctl => "wctl",
            Self::Window => "window",
            Self::WinId => "winid",
            Self::Snarf => "snarf",
            Self::Scroll => "scroll",
        }
    }

    fn code(self) -> u64 {
        match self {
            Self::Cons => 0x21,
            Self::ConsCtl => 0x22,
            Self::Label => 0x23,
            Self::Mouse => 0x24,
            Self::Wctl => 0x25,
            Self::Window => 0x26,
            Self::WinId => 0x27,
            Self::Snarf => 0x28,
            Self::Scroll => 0x29,
        }
    }

    fn writable(self) -> bool {
        matches!(self, Self::Cons | Self::ConsCtl | Self::Label | Self::Wctl | Self::Snarf)
    }
}

/// A node in `/dev/wsys`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum WsysNode {
    /// `/dev/wsys`.
    Root,
    /// The shared clipboard.
    Snarf,
    /// The clipboard generation counter.
    SnarfVersion,
    /// The virtual desktop table and control file.
    Vdesk,
    /// The directory of window directories.
    WsysDir,
    /// The allocation directory inside `wsys`.
    New,
    /// A root alias for the focused window's file.
    Alias(WsysFile),
    /// One window's directory.
    WinDir(WinId),
    /// One file in a window directory.
    WinFile(WinId, WsysFile),
}

impl WsysNode {
    /// The last path element.
    pub fn name(self) -> String {
        match self {
            Self::Root => String::from("/"),
            Self::Snarf => String::from("snarf"),
            Self::SnarfVersion => String::from("snarfversion"),
            Self::Vdesk => String::from("vdesk"),
            Self::WsysDir => String::from("wsys"),
            Self::New => String::from("new"),
            Self::Alias(file) => file.name().to_owned(),
            Self::WinDir(id) => id.to_string(),
            Self::WinFile(_, file) => file.name().to_owned(),
        }
    }

    /// Whether the node is a directory.
    pub fn is_dir(self) -> bool {
        matches!(self, Self::Root | Self::WsysDir | Self::New | Self::WinDir(_))
    }

    fn path(self) -> u64 {
        match self {
            Self::Root => 1,
            Self::Snarf => 2,
            Self::SnarfVersion => 3,
            Self::Vdesk => 4,
            Self::WsysDir => 5,
            Self::New => 6,
            Self::Alias(file) => 0x100 + file.code(),
            Self::WinDir(id) => (u64::from(id) << 16) | 0x20,
            Self::WinFile(id, file) => (u64::from(id) << 16) | file.code(),
        }
    }
}

/// The handler's per-fid state.
#[derive(Clone, Debug, Default)]
pub struct WsysAux {
    /// Where the fid points.
    pub node: Option<WsysNode>,
    /// Snarf bytes written but not yet committed.
    pub staging: Option<Vec<u8>>,
    /// Whether `Topen` succeeded.
    pub opened: bool,
    /// The window whose `mouse` this fid opened.
    pub mouse_win: Option<WinId>,
}

/// `/dev/wsys`.
pub struct WsysFs {
    /// The window manager.
    pub wm: WindowManager,
    /// Effects from the most recent `vdesk` write.
    pub last_effects: Vec<VdeskEffect>,
}

impl WsysFs {
    /// A filesystem with one boot window (`rc`) on the screen.
    pub fn new(width: i32, height: i32) -> Self {
        let screen = Rectangle::from_coords(0, 0, width.max(320), height.max(240));
        let mut wm = WindowManager::new(screen);
        wm.alloc_window("rc", "");
        Self { wm, last_effects: Vec::new() }
    }

    /// [`WsysFs::new`] laid out under a resolved style.
    pub fn with_style(width: i32, height: i32, resolved: &ResolvedDesktop) -> Self {
        let screen = Rectangle::from_coords(0, 0, width.max(320), height.max(240));
        let mut wm = WindowManager::new(screen);
        wm.apply_style(resolved);
        wm.alloc_window("rc", "");
        Self { wm, last_effects: Vec::new() }
    }

    /// A filesystem over a prepared manager.
    pub fn with_manager(wm: WindowManager) -> Self {
        Self { wm, last_effects: Vec::new() }
    }

    fn focused(&self) -> Option<WinId> {
        self.wm.focused()
    }

    fn target(&self, node: WsysNode) -> P9Result<(WinId, WsysFile)> {
        match node {
            WsysNode::Alias(file) => {
                let id = self.focused().ok_or_else(|| String::from("no current window"))?;
                Ok((id, file))
            }
            WsysNode::WinFile(id, file) => Ok((id, file)),
            _ => Err(String::from("not a window file")),
        }
    }

    fn children(&self, node: WsysNode) -> Vec<WsysNode> {
        match node {
            WsysNode::Root => vec![
                WsysNode::Snarf,
                WsysNode::SnarfVersion,
                WsysNode::Vdesk,
                WsysNode::WsysDir,
                WsysNode::Alias(WsysFile::Cons),
                WsysNode::Alias(WsysFile::ConsCtl),
                WsysNode::Alias(WsysFile::Label),
                WsysNode::Alias(WsysFile::Mouse),
                WsysNode::Alias(WsysFile::Window),
                WsysNode::Alias(WsysFile::Wctl),
            ],
            WsysNode::WsysDir => {
                let mut out = vec![WsysNode::New];
                out.extend(self.wm.windows().keys().map(|&id| WsysNode::WinDir(id)));
                out
            }
            WsysNode::WinDir(id) => vec![
                WsysNode::WinFile(id, WsysFile::Cons),
                WsysNode::WinFile(id, WsysFile::ConsCtl),
                WsysNode::WinFile(id, WsysFile::Label),
                WsysNode::WinFile(id, WsysFile::Mouse),
                WsysNode::WinFile(id, WsysFile::Snarf),
                WsysNode::WinFile(id, WsysFile::Wctl),
                WsysNode::WinFile(id, WsysFile::Window),
                WsysNode::WinFile(id, WsysFile::WinId),
                WsysNode::WinFile(id, WsysFile::Scroll),
            ],
            _ => Vec::new(),
        }
    }

    fn qid(&self, node: WsysNode) -> Qid {
        let vers = match node {
            WsysNode::Snarf | WsysNode::Alias(WsysFile::Snarf) => self.wm.snarf_version() as u32,
            WsysNode::Vdesk => self.wm.vdesk.qid_vers() as u32,
            WsysNode::WinFile(id, WsysFile::Cons) => {
                self.wm.window(id).map(|w| w.console.total_written() as u32).unwrap_or(0)
            }
            _ => 1,
        };
        Qid::new(if node.is_dir() { Qid::QTDIR } else { Qid::QTFILE }, vers, node.path())
    }

    fn stat_of(&self, node: WsysNode) -> Stat {
        let dir = node.is_dir();
        Stat {
            qid: self.qid(node),
            mode: if dir { DMDIR | 0o755 } else { 0o666 },
            atime: 0,
            mtime: 0,
            length: if dir { 0 } else { self.file_len(node) as i64 },
            name: node.name().into_bytes(),
            uid: b"glenda".to_vec(),
            gid: b"rio".to_vec(),
            muid: b"glenda".to_vec(),
            ..Stat::default()
        }
    }

    fn file_len(&self, node: WsysNode) -> usize {
        match self.resolve(node) {
            Ok(file) => file.len(),
            Err(_) => 0,
        }
    }

    fn resolve(&self, node: WsysNode) -> P9Result<FileView> {
        match node {
            WsysNode::Snarf | WsysNode::Alias(WsysFile::Snarf) => {
                Ok(FileView::Bytes(self.wm.snarf().to_vec()))
            }
            WsysNode::SnarfVersion => {
                Ok(FileView::Bytes(format!("{}\n", self.wm.snarf_version()).into_bytes()))
            }
            WsysNode::Vdesk => Ok(FileView::Bytes(self.wm.vdesk.format_vdesk_table().into_bytes())),
            WsysNode::Alias(_) | WsysNode::WinFile(_, _) => {
                let (id, file) = self.target(node)?;
                let window =
                    self.wm.window(id).ok_or_else(|| format!("window {id} does not exist"))?;
                Ok(match file {
                    WsysFile::Cons => FileView::Stream(StreamKind::Cons, id),
                    WsysFile::Mouse => FileView::Stream(StreamKind::Mouse, id),
                    WsysFile::ConsCtl => FileView::Bytes(consctl_text(window)),
                    WsysFile::Label => FileView::Bytes(format!("{}\n", window.label).into_bytes()),
                    WsysFile::Wctl => FileView::Bytes(
                        format!(
                            "r {} {} {} {}\n",
                            window.rect.min.x,
                            window.rect.min.y,
                            window.rect.max.x,
                            window.rect.max.y
                        )
                        .into_bytes(),
                    ),
                    WsysFile::Window | WsysFile::WinId => {
                        FileView::Bytes(format!("{id}\n").into_bytes())
                    }
                    WsysFile::Snarf => FileView::Bytes(self.wm.snarf().to_vec()),
                    WsysFile::Scroll => FileView::Bytes(
                        crate::window::scroll_file_text(self.wm.scroll_step()).into_bytes(),
                    ),
                })
            }
            _ => Err(String::from("is a directory")),
        }
    }

    fn read_file(&mut self, fid: &Fid<WsysAux>, offset: i64, count: usize) -> P9Result<Vec<u8>> {
        let aux = fid.aux.as_ref().ok_or_else(|| String::from("unknown fid"))?;
        let node = aux.node.ok_or_else(|| String::from("unknown fid"))?;
        if let Some(id) = aux.mouse_win {
            let window =
                self.wm.window_mut(id).ok_or_else(|| format!("window {id} does not exist"))?;
            return Ok(window.read_mouse(u64::from(fid.number), count));
        }
        match self.resolve(node)? {
            FileView::Bytes(bytes) => Ok(slice_at(&bytes, offset, count)),
            FileView::Stream(StreamKind::Cons, id) => Ok(self.wm.console_read(id, count)),
            FileView::Stream(StreamKind::Mouse, _) => Err(String::from("mouse not open")),
        }
    }

    fn release_mouse(&mut self, fid: &Fid<WsysAux>) {
        let Some(id) = fid.aux.as_ref().and_then(|aux| aux.mouse_win) else { return };
        if let Some(window) = self.wm.window_mut(id) {
            window.close_mouse(u64::from(fid.number));
        }
    }

    fn commit_staging(&mut self, fid: &Fid<WsysAux>) {
        let Some(aux) = &fid.aux else { return };
        let Some(node) = aux.node else { return };
        let Some(bytes) = &aux.staging else { return };
        if is_snarf(node) {
            self.wm.set_snarf(bytes.clone());
        }
    }

    fn write_node(&mut self, node: WsysNode, offset: i64, data: &[u8]) -> P9Result<u32> {
        let written = data.len() as u32;
        match node {
            WsysNode::Snarf
            | WsysNode::Alias(WsysFile::Snarf)
            | WsysNode::WinFile(_, WsysFile::Snarf) => {
                self.wm.set_snarf(data.to_vec());
            }
            WsysNode::Vdesk => {
                let script = String::from_utf8_lossy(data);
                self.last_effects = self.wm.execute_vdesk_script(&script)?;
            }
            WsysNode::Alias(_) | WsysNode::WinFile(_, _) => {
                let (id, file) = self.target(node)?;
                if !file.writable() {
                    return Err(String::from("permission denied"));
                }
                match file {
                    WsysFile::Cons => self.wm.console_write(id, data),
                    WsysFile::ConsCtl => {
                        let Some(window) = self.wm.window_mut(id) else {
                            return Err(format!("window {id} does not exist"));
                        };
                        apply_consctl(window, &String::from_utf8_lossy(data))?;
                    }
                    WsysFile::Label => {
                        let text = String::from_utf8_lossy(data);
                        let label = text.trim_end_matches(['\n', '\r']);
                        if let Some(window) = self.wm.window_mut(id) {
                            window.label = label.to_owned();
                            window.dirty = true;
                        }
                    }
                    WsysFile::Wctl => {
                        let text = String::from_utf8_lossy(data);
                        let _ = offset;
                        self.wm.execute_wctl(id, &text)?;
                    }
                    WsysFile::Snarf => self.wm.set_snarf(data.to_vec()),
                    _ => return Err(String::from("permission denied")),
                }
            }
            _ => return Err(String::from("is a directory")),
        }
        Ok(written)
    }
}

enum FileView {
    Bytes(Vec<u8>),
    Stream(StreamKind, WinId),
}

enum StreamKind {
    Cons,
    Mouse,
}

impl FileView {
    fn len(&self) -> usize {
        match self {
            Self::Bytes(bytes) => bytes.len(),
            Self::Stream(StreamKind::Cons, _) | Self::Stream(StreamKind::Mouse, _) => 0,
        }
    }
}

fn is_snarf(node: WsysNode) -> bool {
    matches!(
        node,
        WsysNode::Snarf | WsysNode::Alias(WsysFile::Snarf) | WsysNode::WinFile(_, WsysFile::Snarf)
    )
}

fn consctl_text(window: &Window) -> Vec<u8> {
    let mut text = String::new();
    text.push_str(if window.cons_raw { "rawon" } else { "rawoff" });
    text.push(' ');
    text.push_str(if window.cons_hold { "holdon" } else { "holdoff" });
    text.push('\n');
    text.into_bytes()
}

fn apply_consctl(window: &mut Window, text: &str) -> P9Result<()> {
    for word in text.split_whitespace() {
        match word {
            "rawon" => window.cons_raw = true,
            "rawoff" => window.cons_raw = false,
            "holdon" => window.cons_hold = true,
            "holdoff" => window.cons_hold = false,
            other => return Err(format!("unknown consctl verb: {other}")),
        }
    }
    Ok(())
}

fn slice_at(bytes: &[u8], offset: i64, count: usize) -> Vec<u8> {
    let offset = match usize::try_from(offset) {
        Ok(offset) => offset,
        Err(_) => return Vec::new(),
    };
    if offset >= bytes.len() {
        return Vec::new();
    }
    bytes[offset..(offset + count).min(bytes.len())].to_vec()
}

impl Handler for WsysFs {
    type Aux = WsysAux;

    fn name(&self) -> &str {
        "rio"
    }

    fn attach(&mut self, fid: &mut Fid<Self::Aux>, _uname: &[u8], aname: &[u8]) -> P9Result<Qid> {
        let aname = String::from_utf8_lossy(aname);
        let aname = aname.trim();
        let node = if aname.is_empty() || aname == "/" {
            WsysNode::Root
        } else if let Some(spec) = aname.strip_prefix("new") {
            let spec = spec.trim();
            let id = self.wm.alloc_window("client", spec);
            WsysNode::WinDir(id)
        } else if aname == "snarf" {
            WsysNode::Snarf
        } else if aname == "vdesk" {
            WsysNode::Vdesk
        } else {
            let id: WinId = aname.parse().map_err(|_| format!("no such window: {aname}"))?;
            if self.wm.window(id).is_none() {
                return Err(format!("window {id} does not exist"));
            }
            WsysNode::WinDir(id)
        };
        fid.aux = Some(WsysAux { node: Some(node), ..WsysAux::default() });
        Ok(self.qid(node))
    }

    fn clone(&mut self, from: &Fid<Self::Aux>, to: &mut Fid<Self::Aux>) -> P9Result<()> {
        if let Some(aux) = &from.aux {
            to.aux = Some(WsysAux { node: aux.node, ..WsysAux::default() });
        }
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Self::Aux>, name: &[u8]) -> P9Result<Qid> {
        let name = String::from_utf8_lossy(name);
        let name = name.as_ref();
        let current =
            fid.aux.as_ref().and_then(|aux| aux.node).ok_or_else(|| String::from("unknown fid"))?;
        if name == "." {
            return Ok(self.qid(current));
        }
        if name == ".." {
            let parent = match current {
                WsysNode::WinFile(id, _) => WsysNode::WinDir(id),
                WsysNode::WinDir(_) => WsysNode::WsysDir,
                _ => WsysNode::Root,
            };
            set_node(fid, parent);
            return Ok(self.qid(parent));
        }
        let next = match current {
            WsysNode::Root => match name {
                "snarf" => WsysNode::Snarf,
                "snarfversion" => WsysNode::SnarfVersion,
                "vdesk" => WsysNode::Vdesk,
                "wsys" => WsysNode::WsysDir,
                "cons" => WsysNode::Alias(WsysFile::Cons),
                "consctl" => WsysNode::Alias(WsysFile::ConsCtl),
                "label" => WsysNode::Alias(WsysFile::Label),
                "mouse" => WsysNode::Alias(WsysFile::Mouse),
                "window" => WsysNode::Alias(WsysFile::Window),
                "wctl" => WsysNode::Alias(WsysFile::Wctl),
                _ => return Err(format!("file does not exist: {name}")),
            },
            WsysNode::WsysDir => {
                if name == "new" {
                    let id = self.wm.alloc_window("client", "");
                    WsysNode::WinDir(id)
                } else {
                    let id: WinId =
                        name.parse().map_err(|_| format!("file does not exist: {name}"))?;
                    if self.wm.window(id).is_none() {
                        return Err(format!("window {id} does not exist"));
                    }
                    WsysNode::WinDir(id)
                }
            }
            WsysNode::WinDir(id) => match name {
                "cons" => WsysNode::WinFile(id, WsysFile::Cons),
                "consctl" => WsysNode::WinFile(id, WsysFile::ConsCtl),
                "label" => WsysNode::WinFile(id, WsysFile::Label),
                "mouse" => WsysNode::WinFile(id, WsysFile::Mouse),
                "snarf" => WsysNode::WinFile(id, WsysFile::Snarf),
                "wctl" => WsysNode::WinFile(id, WsysFile::Wctl),
                "window" => WsysNode::WinFile(id, WsysFile::Window),
                "winid" => WsysNode::WinFile(id, WsysFile::WinId),
                "scroll" => WsysNode::WinFile(id, WsysFile::Scroll),
                _ => return Err(format!("file does not exist: {name}")),
            },
            _ => return Err(String::from("not a directory")),
        };
        set_node(fid, next);
        Ok(self.qid(next))
    }

    fn open(&mut self, fid: &mut Fid<Self::Aux>, mode: u8) -> P9Result<(Qid, u32)> {
        let node =
            fid.aux.as_ref().and_then(|aux| aux.node).ok_or_else(|| String::from("unknown fid"))?;
        let writing = mode & 3 != r9_9p::OREAD;
        if writing && node.is_dir() {
            return Err(String::from("is a directory"));
        }
        if writing && matches!(node, WsysNode::SnarfVersion) {
            return Err(String::from("permission denied"));
        }
        if writing {
            if let WsysNode::Alias(file) = node
                && !file.writable()
            {
                return Err(String::from("permission denied"));
            }
            if let WsysNode::WinFile(_, file) = node
                && !file.writable()
            {
                return Err(String::from("permission denied"));
            }
        }
        let mouse_win = match node {
            WsysNode::Alias(WsysFile::Mouse) | WsysNode::WinFile(_, WsysFile::Mouse) => {
                let (id, _) = self.target(node)?;
                let window =
                    self.wm.window_mut(id).ok_or_else(|| format!("window {id} does not exist"))?;
                window.open_mouse();
                Some(id)
            }
            _ => None,
        };
        if let Some(aux) = &mut fid.aux {
            aux.opened = true;
            aux.mouse_win = mouse_win;
            if writing && is_snarf(node) {
                aux.staging = Some(Vec::new());
            }
        }
        Ok((self.qid(node), 0))
    }

    fn read(&mut self, fid: &mut Fid<Self::Aux>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let node =
            fid.aux.as_ref().and_then(|aux| aux.node).ok_or_else(|| String::from("unknown fid"))?;
        let data = if node.is_dir() {
            let mut all = Vec::new();
            for child in self.children(node) {
                if let Some(record) = self.stat_of(child).to_vec() {
                    all.extend_from_slice(&record);
                }
            }
            slice_at(&all, offset, buf.len())
        } else {
            self.read_file(fid, offset, buf.len())?
        };
        let n = data.len().min(buf.len());
        buf[..n].copy_from_slice(&data[..n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<Self::Aux>, offset: i64, data: &[u8]) -> P9Result<u32> {
        let node =
            fid.aux.as_ref().and_then(|aux| aux.node).ok_or_else(|| String::from("unknown fid"))?;
        if let Some(aux) = &mut fid.aux
            && let Some(staging) = &mut aux.staging
            && is_snarf(node)
        {
            staging.extend_from_slice(data);
            return Ok(data.len() as u32);
        }
        self.write_node(node, offset, data)
    }

    fn remove(&mut self, fid: &mut Fid<Self::Aux>) -> P9Result<()> {
        let node =
            fid.aux.as_ref().and_then(|aux| aux.node).ok_or_else(|| String::from("unknown fid"))?;
        match node {
            WsysNode::WinDir(id) => {
                if self.wm.close_window(id) {
                    Ok(())
                } else {
                    Err(format!("window {id} does not exist"))
                }
            }
            WsysNode::Root | WsysNode::WsysDir | WsysNode::New => {
                Err(String::from("remove prohibited"))
            }
            _ => Err(String::from("remove prohibited")),
        }
    }

    fn stat(&mut self, fid: &Fid<Self::Aux>) -> P9Result<Stat> {
        let node =
            fid.aux.as_ref().and_then(|aux| aux.node).ok_or_else(|| String::from("unknown fid"))?;
        Ok(self.stat_of(node))
    }

    fn volatility(&self, fid: &Fid<Self::Aux>) -> VolatilityClass {
        match fid.aux.as_ref().and_then(|aux| aux.node) {
            Some(WsysNode::Vdesk) => VolatilityClass::Leased,
            _ => VolatilityClass::Volatile,
        }
    }

    fn clunked(&mut self, fid: Fid<Self::Aux>) {
        self.commit_staging(&fid);
        self.release_mouse(&fid);
    }
}

fn set_node(fid: &mut Fid<WsysAux>, node: WsysNode) {
    if let Some(aux) = &mut fid.aux {
        aux.node = Some(node);
    }
}

/// A [`DrawTransport`] whose bytes can be inspected after a compositor
/// pass.  `r9-draw` takes its transport by value, so tests hold a clone.
#[derive(Clone, Default)]
pub struct CaptureTransport {
    bytes: Arc<Mutex<Vec<u8>>>,
}

impl CaptureTransport {
    /// The bytes written so far.
    pub fn written(&self) -> Vec<u8> {
        self.bytes.lock().map(|b| b.clone()).unwrap_or_default()
    }

    /// Forget what was written.
    pub fn clear(&self) {
        if let Ok(mut bytes) = self.bytes.lock() {
            bytes.clear();
        }
    }
}

impl DrawTransport for CaptureTransport {
    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        match self.bytes.lock() {
            Ok(mut out) => {
                out.extend_from_slice(bytes);
                Ok(())
            }
            Err(poisoned) => {
                poisoned.into_inner().extend_from_slice(bytes);
                Ok(())
            }
        }
    }
}

/// Fill `target` clipped to a rounded `shape` (same pixel-centre rule as the software compositor).
fn fill_clipped_rounded<T: DrawTransport + 'static>(
    display: &Display<T>,
    target: Rectangle,
    shape: Rectangle,
    radius: i32,
    color: r9_desktop_config::Rgba,
) -> std::io::Result<()> {
    if target.is_empty() {
        return Ok(());
    }
    let c = to_draw_color(color);
    if radius <= 0 {
        return display.fill_screen(target, c);
    }
    let mut run: Option<(i32, i32, i32)> = None;
    for y in target.min.y..target.max.y {
        let span = rounded_row_span(shape, radius, y)
            .map(|(a, b)| (a.max(target.min.x), b.min(target.max.x)))
            .filter(|(a, b)| a < b);
        if matches!(run, Some((x0, x1, _)) if Some((x0, x1)) == span) {
            continue;
        }
        if let Some((x0, x1, y0)) = run.take() {
            display.fill_screen(Rectangle::from_coords(x0, y0, x1, y), c)?;
        }
        run = span.map(|(a, b)| (a, b, y));
    }
    if let Some((x0, x1, y0)) = run {
        display.fill_screen(Rectangle::from_coords(x0, y0, x1, target.max.y), c)?;
    }
    Ok(())
}

/// Paint a rounded border band, optionally with a one-pixel bevel ring.
fn fill_border<T: DrawTransport + 'static>(
    display: &Display<T>,
    outer: Rectangle,
    outer_radius: i32,
    inner: Rectangle,
    inner_radius: i32,
    base: r9_desktop_config::Rgba,
    bevel: Option<(r9_desktop_config::Rgba, r9_desktop_config::Rgba)>,
) -> std::io::Result<()> {
    let inner = inner.intersect(outer);
    let inset = outer.inset(1);
    let inset_radius = (outer_radius - 1).max(0);
    for y in outer.min.y..outer.max.y {
        let Some((ox0, ox1)) = rounded_row_span(outer, outer_radius, y) else { continue };
        let hole = inner.and_then(|ir| rounded_row_span(ir, inner_radius, y));
        let mut run: Option<(i32, i32, r9_desktop_config::Rgba)> = None;
        for x in ox0..ox1 {
            if hole.is_some_and(|(a, b)| x >= a && x < b) {
                if let Some((x0, x1, c)) = run.take() {
                    display.fill_screen(
                        Rectangle::from_coords(x0, y, x1, y + 1),
                        to_draw_color(c),
                    )?;
                }
                continue;
            }
            let c = match bevel {
                Some((hi, sh)) => {
                    let in_ring = inset.is_empty()
                        || !crate::geometry::rounded_contains_pixel(inset, inset_radius, x, y);
                    if in_ring {
                        if bevel_is_highlight(outer, outer_radius, x, y) { hi } else { sh }
                    } else {
                        base
                    }
                }
                None => base,
            };
            match run {
                Some((x0, x1, rc)) if rc == c && x1 == x => {
                    run = Some((x0, x + 1, c));
                }
                Some((x0, x1, rc)) => {
                    display.fill_screen(
                        Rectangle::from_coords(x0, y, x1, y + 1),
                        to_draw_color(rc),
                    )?;
                    run = Some((x, x + 1, c));
                }
                None => run = Some((x, x + 1, c)),
            }
        }
        if let Some((x0, x1, c)) = run {
            display.fill_screen(Rectangle::from_coords(x0, y, x1, y + 1), to_draw_color(c))?;
        }
    }
    Ok(())
}

/// What a compositor pass drew.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct CompositorStats {
    /// Windows in the visible list.
    pub windows: usize,
    /// Windows backed by an external `#G` surface.
    pub gpu_surfaces: usize,
    /// Windows marked dirty before the pass.
    pub damaged: usize,
}

/// A `rio` compositor over a mockable draw transport.
pub struct Compositor<T: DrawTransport + 'static> {
    display: Display<T>,
    theme: Option<Theme>,
}

impl<T: DrawTransport + 'static> Compositor<T> {
    /// An unconfigured compositor over `screen`, drawing the legacy colours.
    pub fn new(transport: T, screen: Rectangle) -> Self {
        Self { display: Display::new(transport, screen, RGB24), theme: None }
    }

    /// A compositor painting `theme`'s roles; geometry comes from the manager.
    pub fn with_theme(transport: T, screen: Rectangle, theme: Theme) -> Self {
        Self { display: Display::new(transport, screen, RGB24), theme: Some(theme) }
    }

    /// The configured theme, if any.
    pub fn theme(&self) -> Option<&Theme> {
        self.theme.as_ref()
    }

    /// Swap in a theme for the next pass.
    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = Some(theme);
    }

    /// Draw the desktop and every visible window, then flush.
    pub fn compose(&mut self, wm: &mut WindowManager) -> std::io::Result<CompositorStats> {
        let mut stats = CompositorStats::default();
        let screen = wm.screen();
        self.display.resize_screen(screen);
        let desktop = self
            .theme
            .as_ref()
            .map_or(Color(DESKTOP_COLOR), |t| to_draw_color(t.rgba(ColorRole::Desktop)));
        self.display.fill_screen(screen, desktop)?;

        let visible = wm.visible_windows();
        for id in visible {
            let Some(window) = wm.window(id) else { continue };
            if window.has_gpu() {
                stats.gpu_surfaces += 1;
            }
            match &self.theme {
                None => self.draw_legacy(window)?,
                Some(theme) => self.draw_themed(window, theme)?,
            }
            if window.dirty {
                stats.damaged += 1;
            }
            stats.windows += 1;
        }
        self.display.flush()?;
        for window in wm.windows_mut() {
            window.dirty = false;
        }
        Ok(stats)
    }

    fn draw_legacy(&self, window: &Window) -> std::io::Result<()> {
        let border = if window.current { FOCUS_BORDER } else { IDLE_BORDER };
        self.display.fill_screen(window.rect, Color(border))?;
        self.display.fill_screen(window.titlebar_rect(), Color(TITLE_COLOR))?;
        let body = if window.has_gpu() { 0x2A2A_2AFF } else { BODY_COLOR };
        self.display.fill_screen(window.content_rect(), Color(body))
    }

    fn draw_themed(&self, window: &Window, t: &Theme) -> std::io::Result<()> {
        let g = window.geometry();
        let fill = |r: Rectangle, c| {
            if r.is_empty() { Ok(()) } else { self.display.fill_screen(r, to_draw_color(c)) }
        };
        let radius = g.outer_radius();
        let inner_radius = g.inner_radius();
        let body = if window.has_gpu() {
            t.rgba(ColorRole::GpuPlaceholder)
        } else {
            t.window_background(window.current)
        };
        if radius == 0 && !t.window_bevel {
            if g.has_border() {
                for strip in g.border_strips() {
                    fill(strip, t.border(window.current))?;
                }
            }
            if let Some(title) = g.titlebar() {
                fill(title, t.rgba(ColorRole::TitleBg))?;
            }
            return fill(g.content(), body);
        }
        if g.has_border() {
            let base = t.border(window.current);
            let bevel = t
                .window_bevel
                .then_some((bevel_highlight(base), bevel_shadow(base)));
            fill_border(
                &self.display,
                g.outer(),
                radius,
                g.inner(),
                inner_radius,
                base,
                bevel,
            )?;
        }
        if let Some(title) = g.titlebar() {
            fill_clipped_rounded(
                &self.display,
                title,
                g.inner(),
                inner_radius,
                t.rgba(ColorRole::TitleBg),
            )?;
        }
        fill_clipped_rounded(&self.display, g.content(), g.inner(), inner_radius, body)
    }

    /// The display, for callers that want to draw more.
    pub fn display(&self) -> &Display<T> {
        &self.display
    }

    /// Flush pending drawing.
    pub fn flush(&self) -> std::io::Result<()> {
        self.display.flush()
    }
}

/// The channel a compositor writes in.
pub const COMPOSITOR_CHANNEL: Channel = RGB24;
