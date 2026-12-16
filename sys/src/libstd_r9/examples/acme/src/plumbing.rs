//! acme and the plumber: Harvey `look.c`'s plumb half of `look3`, its
//! `plumblook` and `plumbshow` for messages on the `edit` port, and the
//! `close` and `put` messages of `exec.c`'s `del` and `put`.

use r9_plumb::{Plumbattr, Plumbmsg};

use crate::addr::RuneRange;
use crate::fs::AcmeFs;
use crate::layout::{TextId, WinId};

/// acme's message size (`messagesize`, 8192 plus the 9P header); a look
/// sends only data under it less 1024, as the donor does.
const MESSAGESIZE: usize = 8192 + 24;

/// Sends one message to the plumber's `send`; false when it was refused
/// (no rule matched, or the plumber is gone).
pub type PlumbSend = Box<dyn FnMut(&Plumbmsg) -> bool + Send>;

/// What the plumb half of `look3` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlumbLook {
    /// No plumber: acme looks it up itself.
    NoPlumber,
    /// The plumber took the text.
    Sent(String),
    /// A click on blank space: nothing is looked up at all.
    Nothing,
    /// The plumber refused it: acme looks it up itself.
    Refused,
}

impl AcmeFs {
    /// `dirname(t, nil, 0)`: the window's name up to its last slash, or
    /// acme's own directory.
    pub fn plumb_wdir(&self, t: TextId) -> String {
        let dir = t
            .window()
            .and_then(|id| self.docs.get(&id))
            .and_then(|doc| doc.path.rfind('/').map(|slash| doc.path[..slash].to_string()))
            .unwrap_or_default();
        if dir.is_empty() || dir == "." { self.wdir.clone() } else { dir }
    }

    /// `look3`'s message to the plumber: the selection when the click is in
    /// it, else the blank-delimited word with the click's offset in it.
    pub fn plumb_look(&mut self, t: TextId, q0: usize, q1: usize) -> PlumbLook {
        if self.plumbsend.is_none() {
            return PlumbLook::NoPlumber;
        }
        let runes = self.runes_of(t);
        let (mut q0, mut q1) = (q0.min(runes.len()), q1.min(runes.len()));
        let mut attr = Vec::new();
        if q1 == q0 {
            let sel = self.sel_of(t);
            if sel.q1 > sel.q0 && sel.q0 <= q0 && q0 <= sel.q1 {
                q0 = sel.q0;
                q1 = sel.q1;
            } else {
                let p = q0;
                let blank = |c: char| c == ' ' || c == '\t' || c == '\n';
                while q0 > 0 && !blank(runes[q0 - 1]) {
                    q0 -= 1;
                }
                while q1 < runes.len() && !blank(runes[q1]) {
                    q1 += 1;
                }
                if q1 == q0 {
                    return PlumbLook::Nothing;
                }
                attr.push(Plumbattr::new("click", &(p - q0).to_string()));
            }
        }
        let data: String = runes[q0..q1].iter().collect();
        let m = Plumbmsg {
            src: b"acme".to_vec(),
            dst: Vec::new(),
            wdir: self.plumb_wdir(t).into_bytes(),
            r#type: b"text".to_vec(),
            attr,
            data: data.clone().into_bytes(),
        };
        let sent = m.data.len() < MESSAGESIZE - 1024
            && self.plumbsend.as_mut().is_some_and(|send| send(&m));
        if sent { PlumbLook::Sent(data) } else { PlumbLook::Refused }
    }

    /// `del`'s and `put`'s notice: a message to the `close` or `put`
    /// port, the file name its data, its directory the working directory.
    pub fn plumb_notify(&mut self, dst: &str, name: &str) {
        if name.is_empty() || name.len() >= MESSAGESIZE - 1024 {
            return;
        }
        let wdir = name.rfind('/').map_or(name, |slash| &name[..slash]);
        let m = Plumbmsg::text("acme", dst, wdir, name.as_bytes());
        if let Some(send) = self.plumbsend.as_mut() {
            send(&m);
        }
    }

    /// A message from the `edit` port (the main loop's `MPlumb` case):
    /// text messages open their file (`showfile`, the default) or show
    /// their data in a new window (`showdata`).
    pub fn plumb_message(&mut self, m: &Plumbmsg) -> Option<WinId> {
        if m.r#type != b"text" {
            return None;
        }
        match m.lookup("action") {
            None | Some(b"showfile") => self.plumblook(m),
            Some(b"showdata") => Some(self.plumbshow(m)),
            Some(_) => None,
        }
    }

    /// `plumblook`: the file the data names, at the `addr` attribute.
    fn plumblook(&mut self, m: &Plumbmsg) -> Option<WinId> {
        if m.data.len() >= MESSAGESIZE {
            self.append_errors(&format!(
                "insanely long file name ({} bytes) in plumb message ({:.32}...)\n",
                m.data.len(),
                String::from_utf8_lossy(&m.data)
            ));
            return None;
        }
        if m.data.first().is_none_or(|&b| b == 0) {
            return None;
        }
        let name = String::from_utf8_lossy(&m.data).into_owned();
        let col = self.layout.default_column();
        let id = self.open_path(col, &name, None);
        if let Some(addr) = m.lookup("addr").filter(|a| !a.is_empty()) {
            self.goto_address(id, &String::from_utf8_lossy(addr));
        }
        self.layout.focus(id);
        Some(id)
    }

    /// `plumbshow`: a new clean window holding the data, named by the
    /// `filename` attribute (in the message's directory) or `Untitled-n`.
    fn plumbshow(&mut self, m: &Plumbmsg) -> WinId {
        let mut name = match m.lookup("filename") {
            Some(name) => String::from_utf8_lossy(name).into_owned(),
            None => {
                self.nuntitled += 1;
                format!("Untitled-{}", self.nuntitled)
            }
        };
        if !name.starts_with('/') && !m.wdir.is_empty() {
            name = format!("{}/{name}", String::from_utf8_lossy(&m.wdir));
        }
        let body = String::from_utf8_lossy(&m.data).into_owned();
        let id = self.alloc_window(&name, &body, None);
        if let Some(doc) = self.docs.get_mut(&id) {
            doc.dirty = false;
            doc.sel = RuneRange::caret(0);
        }
        id
    }
}
