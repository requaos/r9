//! The `/mnt/acme` 9P2000 filesystem and the acme window model behind it.

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;

use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat, VolatilityClass};
use r9_draw::geom::Rectangle;

use crate::addr::{RuneRange, TextBuf, eval_address};
use crate::layout::{AcmeLayout, ColId, TextId, WinId};
use crate::look::Action;
use crate::plumb::{PlumbAction, PlumbMessage, RuleSet, resolve_path, split_file_line};

/// A file inside a window directory.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AcmeFile {
    /// Window control commands.
    Ctl,
    /// The tag line, and its commands.
    Tag,
    /// The whole body.
    Body,
    /// The current address.
    Addr,
    /// The body from the address to EOF.
    Data,
    /// The addressed range.
    Xdata,
    /// The acme event stream.
    Event,
    /// Per-window error text.
    Errors,
}

impl AcmeFile {
    fn name(self) -> &'static str {
        match self {
            Self::Ctl => "ctl",
            Self::Tag => "tag",
            Self::Body => "body",
            Self::Addr => "addr",
            Self::Data => "data",
            Self::Xdata => "xdata",
            Self::Event => "event",
            Self::Errors => "errors",
        }
    }

    fn code(self) -> u64 {
        match self {
            Self::Ctl => 0x11,
            Self::Tag => 0x12,
            Self::Body => 0x13,
            Self::Addr => 0x14,
            Self::Data => 0x15,
            Self::Xdata => 0x16,
            Self::Event => 0x17,
            Self::Errors => 0x18,
        }
    }

    fn writable(self) -> bool {
        !matches!(self, Self::Errors)
    }
}

/// A node in `/mnt/acme`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AcmeNode {
    /// The filesystem root.
    Root,
    /// The window index.
    Index,
    /// The action log.
    Log,
    /// The acme console.
    Cons,
    /// The allocation directory.
    New,
    /// One window's directory.
    WinDir(WinId),
    /// One file in a window directory.
    WinFile(WinId, AcmeFile),
}

impl AcmeNode {
    /// The last path element.
    pub fn name(self) -> String {
        match self {
            Self::Root => String::from("/"),
            Self::Index => String::from("index"),
            Self::Log => String::from("log"),
            Self::Cons => String::from("cons"),
            Self::New => String::from("new"),
            Self::WinDir(id) => id.to_string(),
            Self::WinFile(_, file) => file.name().to_owned(),
        }
    }

    /// Whether the node is a directory.
    pub fn is_dir(self) -> bool {
        matches!(self, Self::Root | Self::New | Self::WinDir(_))
    }

    fn path(self) -> u64 {
        match self {
            Self::Root => 1,
            Self::Index => 2,
            Self::Log => 3,
            Self::Cons => 4,
            Self::New => 5,
            Self::WinDir(id) => (u64::from(id) << 16) | 0x10,
            Self::WinFile(id, file) => (u64::from(id) << 16) | file.code(),
        }
    }
}

/// One acme window: its tag, body, address and event queue.
#[derive(Clone, Debug)]
pub struct Document {
    /// The window id.
    pub id: WinId,
    /// The column it lives in.
    pub col: ColId,
    /// The tag text.
    pub tag: String,
    /// The file it edits, if any.
    pub path: String,
    /// The body.
    pub body: TextBuf,
    /// The selection and default address for new fids.
    pub sel: RuneRange,
    /// Whether the body has unsaved changes.
    pub dirty: bool,
    /// Per-window errors.
    pub errors: String,
    /// Queued acme event lines.
    pub events: VecDeque<String>,
    /// The tag's selection.
    pub tag_sel: RuneRange,
    /// Open `event` fids: Harvey's `nopen[QWevent]`.
    pub event_open: usize,
}

impl Document {
    fn new(id: WinId, col: ColId, path: &str, tag: String, body: &str) -> Self {
        Self {
            id,
            col,
            path: path.to_owned(),
            body: TextBuf::from_text(body),
            sel: RuneRange::caret(0),
            dirty: false,
            errors: String::new(),
            events: VecDeque::new(),
            tag_sel: RuneRange::caret(tag.chars().count()),
            tag,
            event_open: 0,
        }
    }
}

/// The handler's per-fid state.
#[derive(Clone, Debug, Default)]
pub struct AcmeAux {
    /// Where the fid points.
    pub node: Option<AcmeNode>,
    /// The address the fid writes against.
    pub addr: RuneRange,
    /// Whether `Topen` succeeded.
    pub opened: bool,
}

/// `/mnt/acme`.
pub struct AcmeFs {
    /// The windows, by id.
    pub docs: BTreeMap<WinId, Document>,
    /// The columns and frames.
    pub layout: AcmeLayout,
    /// The shared clipboard.
    pub snarf: Vec<u8>,
    /// The action log.
    pub log: String,
    /// The plumbing rules used by `Look`.
    pub plumber: RuleSet,
    /// Commands the 9P side asked to run, for the GUI to start.
    pub pending_runs: VecDeque<(Option<WinId>, String)>,
    /// An `Exit` arrived through an event write.
    pub exit_requested: bool,
    /// Wakes the server when an event is queued.
    pub event_waker: Option<Box<dyn Fn() + Send>>,
    /// The plumber's `send` (`plumbsendfd`), when acme found a plumber.
    pub plumbsend: Option<crate::plumbing::PlumbSend>,
    /// Messages from the plumber's `edit` port, for the GUI to show.
    pub pending_plumb: VecDeque<r9_plumb::Plumbmsg>,
    /// acme's working directory (`wdir`), the plumb messages' fallback.
    pub wdir: String,
    /// `nuntitled`: windows `plumbshow` named `Untitled-n`.
    pub nuntitled: usize,
    next_id: WinId,
}

impl AcmeFs {
    /// An empty acme filesystem over `screen`.
    pub fn new(screen: Rectangle) -> Self {
        Self {
            docs: BTreeMap::new(),
            layout: AcmeLayout::new(screen),
            snarf: Vec::new(),
            log: String::new(),
            plumber: RuleSet::plan9_default(),
            pending_runs: VecDeque::new(),
            exit_requested: false,
            event_waker: None,
            plumbsend: None,
            pending_plumb: VecDeque::new(),
            wdir: String::from("/"),
            nuntitled: 0,
            next_id: 1,
        }
    }

    /// Allocate a window and return its id.
    pub fn alloc_window(&mut self, path: &str, body: &str, col: Option<ColId>) -> WinId {
        let id = self.next_id;
        self.next_id += 1;
        let col = col.unwrap_or_else(|| self.layout.default_column());
        let tag = if path.is_empty() {
            String::from(" Del Snarf Put Get Zerox | Look ")
        } else {
            format!("{path} Del Snarf Put Get Zerox | Look ")
        };
        self.docs.insert(id, Document::new(id, col, path, tag.clone(), body));
        let _ = self.layout.add_pane(col, id, tag, body);
        self.layout.focus(id);
        self.log.push_str(&format!("{id} new {path}\n"));
        id
    }

    /// A new empty window in the focused column.
    pub fn new_window(&mut self) -> WinId {
        let col = self.layout.default_column();
        self.alloc_window("", "", Some(col))
    }

    /// Close a window.
    pub fn close_window(&mut self, id: WinId) -> bool {
        let Some(doc) = self.docs.remove(&id) else { return false };
        self.layout.remove_pane(id);
        self.log.push_str(&format!("{id} del {}\n", doc.path));
        true
    }

    /// The window index table.
    pub fn index_text(&self) -> String {
        let mut out = String::new();
        for doc in self.docs.values() {
            out.push_str(&format!(
                "{:11} {:11} {:11} {:11} {:11} {}\n",
                doc.id,
                doc.tag.chars().count(),
                doc.body.len_chars(),
                0,
                u8::from(doc.dirty),
                doc.tag.trim_end()
            ));
        }
        out
    }

    /// The text acme's `cons` and `log` expose.
    pub fn log_text(&self) -> &str {
        &self.log
    }

    /// Append command output to the `+Errors` window, making it if needed.
    pub fn append_errors(&mut self, text: &str) {
        let id = match self.docs.values().find(|doc| doc.path == "+Errors") {
            Some(doc) => doc.id,
            None => self.alloc_window("+Errors", "", None),
        };
        if let Some(doc) = self.docs.get_mut(&id) {
            let at = doc.body.len_chars();
            doc.body.insert_chars(at, text);
            doc.sel = RuneRange::caret(at + text.chars().count());
        }
        self.sync_layout(id);
    }

    /// Queue one acme event line for a window.
    #[allow(clippy::too_many_arguments)]
    pub fn emit_event(
        &mut self,
        id: WinId,
        origin: char,
        action: char,
        q0: usize,
        q1: usize,
        flag: u32,
        text: &str,
    ) {
        let Some(doc) = self.docs.get_mut(&id) else { return };
        if doc.event_open == 0 {
            return;
        }
        if doc.events.len() < MAX_EVENTS {
            doc.events.push_back(format_event_line(origin, action, q0, q1, flag, text));
        }
        if let Some(wake) = &self.event_waker {
            wake();
        }
    }

    /// Execute one line of a tag command.
    pub fn apply_tag_command(&mut self, id: WinId, line: &str) -> bool {
        let line = line.trim();
        if line.is_empty() {
            return false;
        }
        let mut words = line.splitn(2, char::is_whitespace);
        let verb = words.next().unwrap_or("");
        let rest = words.next().unwrap_or("").trim();
        match verb {
            "Del" | "Delete" | "del" | "delete" => {
                let path = self.docs.get(&id).map(|doc| doc.path.clone()).unwrap_or_default();
                self.plumb_notify("close", &path);
                self.close_window(id);
                true
            }
            "Put" | "put" => {
                self.put_window(id);
                true
            }
            "Get" | "get" => {
                self.get_window(id);
                true
            }
            "New" | "new" => {
                let col = self.docs.get(&id).map(|doc| doc.col);
                self.alloc_window("", "", col);
                true
            }
            "Zerox" | "zerox" => {
                let Some(doc) = self.docs.get(&id) else { return false };
                let (path, body, col) = (doc.path.clone(), doc.body.as_string(), doc.col);
                self.alloc_window(&path, &body, Some(col));
                true
            }
            "Clear" | "clear" => {
                if let Some(doc) = self.docs.get_mut(&id) {
                    doc.body = TextBuf::new();
                    doc.sel = RuneRange::caret(0);
                    doc.dirty = true;
                }
                self.sync_layout(id);
                true
            }
            "Snarf" | "snarf" => {
                if let Some(doc) = self.docs.get(&id) {
                    self.snarf = doc.body.slice_chars(doc.sel).into_bytes();
                }
                true
            }
            "Term" | "term" => {
                let col = self.docs.get(&id).map(|doc| doc.col);
                self.alloc_window("", "", col);
                true
            }
            "Look" | "look" => {
                self.look(id, rest);
                true
            }
            other if other.starts_with('|') || other.starts_with('>') || other.starts_with('<') => {
                self.log.push_str(&format!("{id} exec {line}\n"));
                true
            }
            _ => false,
        }
    }

    fn put_window(&mut self, id: WinId) {
        let Some(doc) = self.docs.get_mut(&id) else { return };
        if !doc.path.is_empty()
            && let Err(err) = std::fs::write(&doc.path, doc.body.as_str())
        {
            doc.errors = format!("put {}: {err}\n", doc.path);
            return;
        }
        doc.dirty = false;
        let path = doc.path.clone();
        self.log.push_str(&format!("{id} put {path}\n"));
        self.plumb_notify("put", &path);
    }

    fn get_window(&mut self, id: WinId) {
        let path = {
            let Some(doc) = self.docs.get_mut(&id) else { return };
            if doc.path.is_empty() {
                return;
            }
            match std::fs::read_to_string(&doc.path) {
                Ok(text) => {
                    doc.body = TextBuf::from_text(&text);
                    doc.sel = RuneRange::caret(0);
                    doc.dirty = false;
                }
                Err(err) => doc.errors = format!("get {}: {err}\n", doc.path),
            }
            doc.path.clone()
        };
        self.sync_layout(id);
        self.log.push_str(&format!("{id} get {path}\n"));
    }

    /// Route a `Look` token or a selection through the plumber.
    pub fn look(&mut self, id: WinId, token: &str) {
        let token = token.trim();
        if token.is_empty() {
            return;
        }
        let Some(doc) = self.docs.get(&id) else { return };
        let col = doc.col;
        let mut candidate = token.to_owned();
        let mut line = None;
        if let Some((file, number)) = split_file_line(token) {
            candidate = file;
            line = Some(number);
        }
        let path = if candidate.starts_with('/') {
            candidate.clone()
        } else {
            let base = Path::new(&doc.path).parent().and_then(|p| p.to_str()).unwrap_or("/");
            resolve_path(base, &candidate)
        };
        if Path::new(&path).is_file() {
            let target = self.open_path(col, &path, line);
            self.layout.focus(target);
            return;
        }

        let message = PlumbMessage {
            src: doc.path.clone(),
            dst: String::new(),
            wdir: Path::new(&doc.path).parent().and_then(|p| p.to_str()).unwrap_or("/").to_owned(),
            kind: String::from("text"),
            attr: BTreeMap::new(),
            data: token.to_owned(),
        };
        let outcomes = self.plumber.dispatch(&message);
        for outcome in outcomes {
            match outcome.action {
                PlumbAction::To(_) => {
                    if let Some((file, number)) = split_file_line(&outcome.message.data) {
                        let target = self.open_path(col, &file, Some(number));
                        self.layout.focus(target);
                        return;
                    }
                }
                PlumbAction::Start(command) => {
                    self.log.push_str(&format!("{id} plumb {command}\n"));
                }
            }
        }

        if let Some(doc) = self.docs.get_mut(&id) {
            let regex = crate::regex::Regex::new(token);
            if let Some(found) = regex.find(doc.body.as_str()) {
                doc.sel = RuneRange::new(found.start, found.end);
            }
        }
    }

    /// Open a file into a window, moving to `line` when given.
    pub fn open_path(&mut self, col: ColId, path: &str, line: Option<usize>) -> WinId {
        if let Some(existing) = self.docs.values().find(|doc| doc.path == path).map(|doc| doc.id) {
            if let Some(line) = line {
                self.goto_line(existing, line);
            }
            return existing;
        }
        let body = std::fs::read_to_string(path).unwrap_or_default();
        let id = self.alloc_window(path, &body, Some(col));
        if let Some(line) = line {
            self.goto_line(id, line);
        }
        id
    }

    /// Set a window's selection to a 1-based line.
    pub fn goto_line(&mut self, id: WinId, line: usize) -> bool {
        let Some(doc) = self.docs.get_mut(&id) else { return false };
        match eval_address(&doc.body, doc.sel, &line.to_string()) {
            Ok(range) => {
                doc.sel = range;
                true
            }
            Err(err) => {
                doc.errors = format!("{err}\n");
                false
            }
        }
    }

    /// Harvey `xfideventwrite`: each `cxq0 q1\n` line has acme run
    /// (`x`/`X`) or look up (`l`/`L`) that range of the tag or body.
    pub fn write_event(&mut self, id: WinId, data: &str) -> P9Result<()> {
        for line in data.split_inclusive('\n') {
            let (action, q0, q1) =
                parse_event_write(line).ok_or_else(|| String::from(EBADEVENT))?;
            let t = if action.is_ascii_lowercase() { TextId::Tag(id) } else { TextId::Body(id) };
            let len = self.text_of(t).map_or(0, |s| s.chars().count());
            if q0 > len || q1 > len || q0 > q1 {
                return Err(String::from(EBADEVENT));
            }
            let done = match action {
                'x' | 'X' => self.execute(t, q0, q1, true),
                'l' | 'L' => self.look3(t, q0, q1, true),
                _ => return Err(String::from(EBADEVENT)),
            };
            match done {
                Action::Run { win, command } => self.pending_runs.push_back((win, command)),
                Action::Exit => self.exit_requested = true,
                _ => {}
            }
            if !self.docs.contains_key(&id) {
                break;
            }
        }
        Ok(())
    }

    /// Select an address in a window's body.
    pub fn goto_address(&mut self, id: WinId, addr: &str) -> bool {
        let Some(doc) = self.docs.get_mut(&id) else { return false };
        match eval_address(&doc.body, doc.sel, addr) {
            Ok(range) => {
                doc.sel = range;
                self.layout.show(id, range.q0);
                true
            }
            Err(err) => {
                doc.errors = format!("{err}\n");
                false
            }
        }
    }

    fn sync_layout(&mut self, id: WinId) {
        let Some(doc) = self.docs.get(&id) else { return };
        let text = doc.body.as_string();
        let tag = doc.tag.clone();
        let _ = self.layout.set_pane_text(id, &text);
        let _ = self.layout.set_pane_tag(id, tag);
    }

    fn children(&self, node: AcmeNode) -> Vec<AcmeNode> {
        match node {
            AcmeNode::Root => {
                let mut out = vec![AcmeNode::Index, AcmeNode::Log, AcmeNode::Cons, AcmeNode::New];
                out.extend(self.docs.keys().map(|&id| AcmeNode::WinDir(id)));
                out
            }
            AcmeNode::WinDir(id) => vec![
                AcmeNode::WinFile(id, AcmeFile::Ctl),
                AcmeNode::WinFile(id, AcmeFile::Tag),
                AcmeNode::WinFile(id, AcmeFile::Body),
                AcmeNode::WinFile(id, AcmeFile::Addr),
                AcmeNode::WinFile(id, AcmeFile::Data),
                AcmeNode::WinFile(id, AcmeFile::Xdata),
                AcmeNode::WinFile(id, AcmeFile::Event),
                AcmeNode::WinFile(id, AcmeFile::Errors),
            ],
            _ => Vec::new(),
        }
    }

    fn qid(&self, node: AcmeNode) -> Qid {
        Qid::new(if node.is_dir() { Qid::QTDIR } else { Qid::QTFILE }, 1, node.path())
    }

    fn stat_of(&self, node: AcmeNode) -> Stat {
        let dir = node.is_dir();
        Stat {
            qid: self.qid(node),
            mode: if dir { DMDIR | 0o755 } else { 0o666 },
            atime: 0,
            mtime: 0,
            length: if dir { 0 } else { self.node_len(node) as i64 },
            name: node.name().into_bytes(),
            uid: b"glenda".to_vec(),
            gid: b"acme".to_vec(),
            muid: b"glenda".to_vec(),
            ..Stat::default()
        }
    }

    fn node_len(&self, node: AcmeNode) -> usize {
        match node {
            AcmeNode::Index => self.index_text().len(),
            AcmeNode::Log | AcmeNode::Cons => self.log.len(),
            AcmeNode::WinFile(id, file) => {
                let Some(doc) = self.docs.get(&id) else { return 0 };
                match file {
                    AcmeFile::Ctl => 80,
                    AcmeFile::Tag => doc.tag.len(),
                    AcmeFile::Body | AcmeFile::Data => doc.body.as_str().len(),
                    AcmeFile::Addr => 24,
                    AcmeFile::Xdata => doc.body.slice_chars(doc.sel).len(),
                    AcmeFile::Event => doc.events.front().map(String::len).unwrap_or(0),
                    AcmeFile::Errors => doc.errors.len(),
                }
            }
            _ => 0,
        }
    }

    fn read_node(
        &mut self,
        fid: &mut Fid<AcmeAux>,
        node: AcmeNode,
        offset: i64,
        count: usize,
    ) -> P9Result<Vec<u8>> {
        let (id, file) = match node {
            AcmeNode::WinFile(id, file) => (id, file),
            _ => {
                let bytes = match node {
                    AcmeNode::Index => self.index_text().into_bytes(),
                    AcmeNode::Log | AcmeNode::Cons => self.log.clone().into_bytes(),
                    _ => return Err(String::from("is a directory")),
                };
                return Ok(slice_at(&bytes, offset, count));
            }
        };
        let Some(doc) = self.docs.get_mut(&id) else {
            return Err(String::from("window closed"));
        };
        if file == AcmeFile::Event {
            return take_events(&mut doc.events, count);
        }
        let bytes = match file {
            AcmeFile::Ctl => format!(
                "{:11} {:11} {:11} {:11} {:11} r9-mono\n",
                id,
                doc.tag.chars().count(),
                doc.body.len_chars(),
                0,
                u8::from(doc.dirty)
            )
            .into_bytes(),
            AcmeFile::Tag => doc.tag.clone().into_bytes(),
            AcmeFile::Body => doc.body.as_str().as_bytes().to_vec(),
            AcmeFile::Addr => {
                let addr = fid.aux.as_ref().map(|aux| aux.addr).unwrap_or(doc.sel);
                format!("{:11} {:11} ", addr.q0, addr.q1).into_bytes()
            }
            AcmeFile::Data => {
                let start = fid.aux.as_ref().map(|aux| aux.addr.q0).unwrap_or(doc.sel.q0);
                doc.body.slice_chars(RuneRange::new(start, doc.body.len_chars())).into_bytes()
            }
            AcmeFile::Xdata => {
                let range = fid.aux.as_ref().map(|aux| aux.addr).unwrap_or(doc.sel);
                doc.body.slice_chars(range).into_bytes()
            }
            AcmeFile::Event => Vec::new(),
            AcmeFile::Errors => doc.errors.clone().into_bytes(),
        };
        Ok(slice_at(&bytes, offset, count))
    }

    fn write_node(&mut self, fid: &mut Fid<AcmeAux>, node: AcmeNode, data: &[u8]) -> P9Result<u32> {
        let (id, file) = match node {
            AcmeNode::WinFile(id, file) => (id, file),
            AcmeNode::Cons => {
                self.append_errors(&String::from_utf8_lossy(data));
                return Ok(data.len() as u32);
            }
            _ => return Err(String::from("is a directory")),
        };
        let text = String::from_utf8_lossy(data).into_owned();
        let count = data.len() as u32;
        if !self.docs.contains_key(&id) {
            return Err(String::from("window closed"));
        }
        match file {
            AcmeFile::Addr => {
                let (body, dot) = {
                    let doc = &self.docs[&id];
                    (doc.body.clone(), doc.sel)
                };
                let range = eval_address(&body, dot, &text)?;
                if let Some(aux) = &mut fid.aux {
                    aux.addr = range;
                }
                if let Some(doc) = self.docs.get_mut(&id) {
                    doc.sel = range;
                }
            }
            AcmeFile::Data | AcmeFile::Xdata => {
                let range = fid.aux.as_ref().map(|aux| aux.addr).unwrap_or_default();
                let at = self.replace_text(TextId::Body(id), range, &text, 'F');
                self.set_sel(TextId::Body(id), at);
                if let Some(aux) = &mut fid.aux {
                    aux.addr = at;
                }
            }
            AcmeFile::Body => {
                let end = self.docs[&id].body.len_chars();
                let at = self.replace_text(TextId::Body(id), RuneRange::caret(end), &text, 'F');
                self.set_sel(TextId::Body(id), at);
                if let Some(aux) = &mut fid.aux {
                    aux.addr = at;
                }
            }
            AcmeFile::Tag => {
                for line in text.split_inclusive('\n') {
                    let command = line.trim();
                    let executed = line.ends_with('\n')
                        && !command.is_empty()
                        && self.apply_tag_command(id, command);
                    if executed {
                        if self.docs.contains_key(&id) {
                            self.emit_event(id, 'M', 'x', 0, 0, 0, command);
                        }
                    } else if let Some(doc) = self.docs.get_mut(&id) {
                        doc.tag.push_str(line);
                    }
                }
                self.sync_layout(id);
            }
            AcmeFile::Ctl => {
                let mut fid_addr = fid.aux.as_ref().map(|aux| aux.addr).unwrap_or_default();
                for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
                    match line {
                        "addr=dot" => {
                            if let Some(doc) = self.docs.get(&id) {
                                fid_addr = doc.sel;
                            }
                        }
                        "dot=addr" => {
                            if let Some(doc) = self.docs.get_mut(&id) {
                                let len = doc.body.len_chars();
                                doc.sel = fid_addr.clamp(len);
                            }
                        }
                        _ => self.apply_ctl(id, line)?,
                    }
                }
                if let Some(aux) = &mut fid.aux {
                    aux.addr = fid_addr;
                }
            }
            AcmeFile::Event => self.write_event(id, &text)?,
            AcmeFile::Errors => return Err(String::from("permission denied")),
        }
        Ok(count)
    }

    fn apply_ctl(&mut self, id: WinId, line: &str) -> P9Result<()> {
        let mut words = line.splitn(2, char::is_whitespace);
        let verb = words.next().unwrap_or("");
        let rest = words.next().unwrap_or("").trim();
        match verb {
            "clean" => {
                if let Some(doc) = self.docs.get_mut(&id) {
                    doc.dirty = false;
                }
            }
            "dirty" => {
                if let Some(doc) = self.docs.get_mut(&id) {
                    doc.dirty = true;
                }
            }
            "put" => self.put_window(id),
            "get" => self.get_window(id),
            "del" | "delete" => {
                self.close_window(id);
            }
            "name" => {
                if let Some(doc) = self.docs.get_mut(&id) {
                    doc.path = rest.to_owned();
                }
            }
            "show" => {}
            "cleartag" => {
                if let Some(doc) = self.docs.get_mut(&id) {
                    doc.tag.clear();
                }
                self.sync_layout(id);
            }
            other => return Err(format!("unknown ctl verb: {other}")),
        }
        Ok(())
    }
}

/// Harvey's `Ebadevent`.
pub const EBADEVENT: &str = "bad event syntax";
/// A read of an empty `event` file: the server holds the request until an
/// event arrives, as Harvey's `xfideventread` sleeps.
pub const EVENT_WAIT: &str = "acme: event read waits";
const MAX_EVENTS: usize = 4096;
const STREAM_CREDIT_WINDOW: u32 = 64 * 1024;

// Up to `count` bytes of queued events; a split line keeps its tail.
fn take_events(events: &mut VecDeque<String>, count: usize) -> P9Result<Vec<u8>> {
    if events.is_empty() {
        return Err(String::from(EVENT_WAIT));
    }
    let mut out = Vec::new();
    while let Some(line) = events.pop_front() {
        let room = count - out.len();
        if line.len() <= room {
            out.extend_from_slice(line.as_bytes());
            continue;
        }
        let mut cut = room;
        while !line.is_char_boundary(cut) {
            cut -= 1;
        }
        out.extend_from_slice(&line.as_bytes()[..cut]);
        events.push_front(line[cut..].to_owned());
        break;
    }
    Ok(out)
}

// `c1 c2 q0 q1\n`, spaces allowed before each number.
fn parse_event_write(line: &str) -> Option<(char, usize, usize)> {
    let mut chars = line.chars();
    let _owner = chars.next()?;
    let action = chars.next()?;
    let rest = chars.as_str().strip_suffix('\n')?;
    let mut fields = rest.split(' ').filter(|f| !f.is_empty());
    let q0 = fields.next()?.parse().ok()?;
    let q1 = fields.next()?.parse().ok()?;
    fields.next().is_none().then_some((action, q0, q1))
}

fn slice_at(bytes: &[u8], offset: i64, count: usize) -> Vec<u8> {
    let offset = usize::try_from(offset).unwrap_or(usize::MAX);
    if offset >= bytes.len() {
        return Vec::new();
    }
    bytes[offset..(offset + count).min(bytes.len())].to_vec()
}

/// Format one acme event line: `c1 c2 q0 q1 flag nr text`.
pub fn format_event_line(
    origin: char,
    action: char,
    q0: usize,
    q1: usize,
    flag: u32,
    text: &str,
) -> String {
    format!("{origin}{action}{q0} {q1} {flag} {} {text}\n", text.chars().count())
}

/// Parse an acme event line into source, action, q0, q1, flag and text.
pub fn parse_event_line(line: &str) -> Option<(char, char, usize, usize, u32, String)> {
    let mut chars = line.chars();
    let origin = chars.next()?;
    let action = chars.next()?;
    let rest: String = chars.collect();
    let mut fields = rest.splitn(4, ' ');
    let q0 = fields.next()?.trim().parse::<usize>().ok()?;
    let q1 = fields.next()?.trim().parse::<usize>().ok()?;
    let flag = fields.next()?.trim().parse::<u32>().ok()?;
    let tail = fields.next().unwrap_or("");
    let text = tail.split_once(' ').map(|(_, text)| text).unwrap_or("");
    let text = text.trim_end_matches(['\n', '\r']);
    Some((origin, action, q0, q1, flag, text.to_owned()))
}

impl Handler for AcmeFs {
    type Aux = AcmeAux;

    fn name(&self) -> &str {
        "acme"
    }

    fn attach(&mut self, fid: &mut Fid<Self::Aux>, _uname: &[u8], aname: &[u8]) -> P9Result<Qid> {
        let aname = String::from_utf8_lossy(aname);
        let aname = aname.trim();
        let node = if aname.is_empty() || aname == "/" {
            AcmeNode::Root
        } else if aname == "new" {
            AcmeNode::WinDir(self.new_window())
        } else {
            let id: WinId = aname.parse().map_err(|_| format!("no such window: {aname}"))?;
            if !self.docs.contains_key(&id) {
                return Err(format!("window {id} does not exist"));
            }
            AcmeNode::WinDir(id)
        };
        fid.aux = Some(AcmeAux { node: Some(node), addr: RuneRange::default(), opened: false });
        Ok(self.qid(node))
    }

    fn clone(&mut self, from: &Fid<Self::Aux>, to: &mut Fid<Self::Aux>) -> P9Result<()> {
        if let Some(aux) = &from.aux {
            to.aux = Some(AcmeAux { node: aux.node, addr: aux.addr, opened: false });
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
                AcmeNode::WinFile(id, _) => AcmeNode::WinDir(id),
                AcmeNode::WinDir(_) | AcmeNode::New => AcmeNode::Root,
                _ => AcmeNode::Root,
            };
            set_node(fid, parent);
            return Ok(self.qid(parent));
        }
        let next = match current {
            AcmeNode::Root => match name {
                "index" => AcmeNode::Index,
                "log" => AcmeNode::Log,
                "cons" => AcmeNode::Cons,
                "new" => AcmeNode::WinDir(self.new_window()),
                _ => {
                    let id: WinId =
                        name.parse().map_err(|_| format!("file does not exist: {name}"))?;
                    if !self.docs.contains_key(&id) {
                        return Err(format!("window {id} does not exist"));
                    }
                    AcmeNode::WinDir(id)
                }
            },
            AcmeNode::WinDir(id) => match name {
                "ctl" => AcmeNode::WinFile(id, AcmeFile::Ctl),
                "tag" => AcmeNode::WinFile(id, AcmeFile::Tag),
                "body" => AcmeNode::WinFile(id, AcmeFile::Body),
                "addr" => AcmeNode::WinFile(id, AcmeFile::Addr),
                "data" => AcmeNode::WinFile(id, AcmeFile::Data),
                "xdata" => AcmeNode::WinFile(id, AcmeFile::Xdata),
                "event" => AcmeNode::WinFile(id, AcmeFile::Event),
                "errors" => AcmeNode::WinFile(id, AcmeFile::Errors),
                _ => return Err(format!("file does not exist: {name}")),
            },
            _ => return Err(String::from("not a directory")),
        };
        if let Some(aux) = &mut fid.aux {
            aux.node = Some(next);
            if let AcmeNode::WinFile(id, _) = next {
                aux.addr = self.docs.get(&id).map(|doc| doc.sel).unwrap_or_default();
            }
        }
        Ok(self.qid(next))
    }

    fn open(&mut self, fid: &mut Fid<Self::Aux>, mode: u8) -> P9Result<(Qid, u32)> {
        let node =
            fid.aux.as_ref().and_then(|aux| aux.node).ok_or_else(|| String::from("unknown fid"))?;
        let writing = mode & 3 != r9_9p::OREAD;
        if writing {
            if node.is_dir() {
                return Err(String::from("is a directory"));
            }
            if let AcmeNode::WinFile(_, file) = node
                && !file.writable()
            {
                return Err(String::from("permission denied"));
            }
            if matches!(node, AcmeNode::Index | AcmeNode::Log) {
                return Err(String::from("permission denied"));
            }
        }
        if let AcmeNode::WinFile(id, AcmeFile::Event) = node {
            let doc = self.docs.get_mut(&id).ok_or_else(|| String::from("window closed"))?;
            doc.event_open += 1;
        }
        if let Some(aux) = &mut fid.aux {
            aux.opened = true;
        }
        Ok((self.qid(node), 0))
    }

    fn clunked(&mut self, fid: Fid<Self::Aux>) {
        let Some(aux) = fid.aux else { return };
        if let (true, Some(AcmeNode::WinFile(id, AcmeFile::Event))) = (aux.opened, aux.node)
            && let Some(doc) = self.docs.get_mut(&id)
        {
            doc.event_open = doc.event_open.saturating_sub(1);
            if doc.event_open == 0 {
                doc.events.clear();
            }
        }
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
            self.read_node(fid, node, offset, buf.len())?
        };
        let n = data.len().min(buf.len());
        buf[..n].copy_from_slice(&data[..n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<Self::Aux>, _offset: i64, data: &[u8]) -> P9Result<u32> {
        let node =
            fid.aux.as_ref().and_then(|aux| aux.node).ok_or_else(|| String::from("unknown fid"))?;
        self.write_node(fid, node, data)
    }

    fn remove(&mut self, fid: &mut Fid<Self::Aux>) -> P9Result<()> {
        let node =
            fid.aux.as_ref().and_then(|aux| aux.node).ok_or_else(|| String::from("unknown fid"))?;
        match node {
            AcmeNode::WinDir(id) => {
                if self.close_window(id) {
                    Ok(())
                } else {
                    Err(format!("window {id} does not exist"))
                }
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
        let Some(node) = fid.aux.as_ref().and_then(|aux| aux.node) else {
            return VolatilityClass::Volatile;
        };
        match node {
            AcmeNode::Root
            | AcmeNode::Index
            | AcmeNode::New
            | AcmeNode::WinDir(_) => VolatilityClass::Leased,
            AcmeNode::Cons | AcmeNode::Log => VolatilityClass::Volatile,
            AcmeNode::WinFile(_, AcmeFile::Event | AcmeFile::Errors) => VolatilityClass::Volatile,
            AcmeNode::WinFile(_, _) => VolatilityClass::Leased,
        }
    }

    fn stream_marked(&self, fid: &Fid<Self::Aux>) -> bool {
        matches!(
            fid.aux.as_ref().and_then(|aux| aux.node),
            Some(AcmeNode::Log) | Some(AcmeNode::WinFile(_, AcmeFile::Event))
        )
    }

    fn stream_open(
        &mut self,
        fid: &mut Fid<Self::Aux>,
        _stream_id: u32,
        _flags: u16,
        _offset: u64,
    ) -> P9Result<u32> {
        if !self.stream_marked(fid) {
            return Err(String::from("stream not supported"));
        }
        Ok(STREAM_CREDIT_WINDOW)
    }

    fn stream_credit(
        &mut self,
        _fid: &mut Fid<Self::Aux>,
        _stream_id: u32,
        count: u32,
    ) -> P9Result<u32> {
        Ok(if count == 0 { STREAM_CREDIT_WINDOW } else { count.min(STREAM_CREDIT_WINDOW) })
    }
}

fn set_node(fid: &mut Fid<AcmeAux>, node: AcmeNode) {
    if let Some(aux) = &mut fid.aux {
        aux.node = Some(node);
    }
}
