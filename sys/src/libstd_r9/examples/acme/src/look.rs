//! Button 2 and button 3: Harvey `exec.c:execute` and `look.c:look3`.
//! When a client has a window's `event` file open, the click is handed to
//! it as events instead; the client writes them back to have acme act.

use crate::addr::RuneRange;
use crate::fs::AcmeFs;
use crate::layout::{TextId, WinId};
use crate::plumbing::PlumbLook;
use crate::text::event_text;

/// Harvey's `exectab` names: flag 1 of an `x` event.
pub const BUILTINS: [&str; 28] = [
    "Abort", "Cut", "Del", "Delcol", "Delete", "Dump", "Edit", "Exit", "Font", "Get", "ID", "Incl",
    "Indent", "Kill", "Load", "Local", "Look", "New", "Newcol", "Paste", "Put", "Putall", "Redo",
    "Send", "Snarf", "Sort", "Undo", "Zerox",
];

/// What a click did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    /// Nothing under the click.
    None,
    /// Sent to the window's event client.
    Delivered { win: WinId },
    /// A builtin ran.
    Builtin { command: String },
    /// An external command to run for a window.
    Run { win: Option<WinId>, command: String },
    /// `Exit`.
    Exit,
    /// Button 3 looked the token up.
    Looked { token: String },
}

fn is_builtin(word: &str) -> bool {
    BUILTINS.contains(&word)
}

impl AcmeFs {
    fn event_client(&self, t: TextId) -> Option<WinId> {
        t.window().filter(|id| self.docs.get(id).is_some_and(|doc| doc.event_open > 0))
    }

    /// `execute(t, aq0, aq1, external)`.
    pub fn execute(&mut self, t: TextId, aq0: usize, aq1: usize, external: bool) -> Action {
        let Some(range) = self.expand_exec(t, aq0, aq1) else { return Action::None };
        let runes = self.runes_of(t);
        let command: String = runes[range.q0..range.q1].iter().collect();
        let word = command.split_whitespace().next().unwrap_or("").to_owned();
        if !external && let Some(win) = self.event_client(t) {
            let c = if t.is_body() { 'X' } else { 'x' };
            let expanded = range != RuneRange::new(aq0, aq1);
            let flag = u32::from(is_builtin(&word)) | if expanded { 2 } else { 0 };
            let clicked: String =
                runes[aq0.min(runes.len())..aq1.min(runes.len())].iter().collect();
            self.emit_event(win, 'M', c, aq0, aq1, flag, event_text(&clicked));
            if expanded {
                self.emit_event(win, 'M', c, range.q0, range.q1, 0, event_text(&command));
            }
            return Action::Delivered { win };
        }
        self.run_command(t, command.trim())
    }

    /// Run a command line as acme does: a builtin, else an external command.
    pub fn run_command(&mut self, t: TextId, command: &str) -> Action {
        let word = command.split_whitespace().next().unwrap_or("");
        if word.is_empty() {
            return Action::None;
        }
        if word == "Exit" {
            return Action::Exit;
        }
        let done = match t.window() {
            Some(id) => self.window_builtin(id, command),
            None => self.global_builtin(t, command),
        };
        if done {
            return Action::Builtin { command: command.to_owned() };
        }
        if is_builtin(word) {
            self.append_errors(&format!("{word}: not implemented in r9 acme\n"));
            return Action::Builtin { command: command.to_owned() };
        }
        Action::Run { win: t.window(), command: command.to_owned() }
    }

    fn window_builtin(&mut self, id: WinId, command: &str) -> bool {
        match command.split_whitespace().next().unwrap_or("") {
            "Cut" | "Paste" => self.edit_builtin(id, command),
            "Newcol" | "Putall" | "Delcol" | "Sort" => {
                let col = self.docs.get(&id).map(|doc| doc.col);
                self.global_builtin(col.map_or(TextId::RowTag, TextId::ColTag), command)
            }
            _ => self.apply_tag_command(id, command),
        }
    }

    fn global_builtin(&mut self, t: TextId, command: &str) -> bool {
        let col = match t {
            TextId::ColTag(col) => Some(col),
            _ => self.layout.focused().and_then(|id| self.docs.get(&id)).map(|doc| doc.col),
        };
        let focused = self.layout.focused();
        match command.split_whitespace().next().unwrap_or("") {
            "Newcol" => {
                let col = self.layout.add_column();
                self.alloc_window("", "", Some(col));
            }
            "New" => {
                let col = col.unwrap_or_else(|| self.layout.default_column());
                self.alloc_window("", "", Some(col));
            }
            "Delcol" => {
                if let Some(col) = col {
                    for id in self.layout.remove_column(col) {
                        if let Some(doc) = self.docs.remove(&id) {
                            self.log.push_str(&format!("{id} del {}\n", doc.path));
                        }
                    }
                }
            }
            "Putall" => {
                let dirty: Vec<WinId> = self
                    .docs
                    .values()
                    .filter(|doc| doc.dirty && !doc.path.is_empty())
                    .map(|doc| doc.id)
                    .collect();
                for id in dirty {
                    self.apply_tag_command(id, "Put");
                }
            }
            "Sort" => {
                if let Some(col) = col {
                    self.sort_column(col);
                }
            }
            "Cut" | "Paste" | "Snarf" | "Zerox" => {
                if let Some(id) = focused {
                    return self.edit_builtin(id, command);
                }
            }
            _ => return false,
        }
        true
    }

    fn edit_builtin(&mut self, id: WinId, command: &str) -> bool {
        let body = TextId::Body(id);
        let sel = self.sel_of(body);
        match command.split_whitespace().next().unwrap_or("") {
            "Cut" => {
                self.snarf =
                    self.runes_of(body)[sel.q0..sel.q1].iter().collect::<String>().into_bytes();
                self.replace_text(body, sel, "", 'M');
                self.set_sel(body, RuneRange::caret(sel.q0));
            }
            "Paste" => {
                let text = String::from_utf8_lossy(&self.snarf).into_owned();
                let at = self.replace_text(body, sel, &text, 'M');
                self.set_sel(body, at);
            }
            _ => return self.apply_tag_command(id, command),
        }
        true
    }

    fn sort_column(&mut self, col: crate::layout::ColId) {
        let Some(column) = self.layout.column_mut(col) else { return };
        column.panes.sort_by(|a, b| a.tag.cmp(&b.tag));
        self.layout.relayout();
    }

    /// `look3(t, q0, q1, external)`.
    pub fn look3(&mut self, t: TextId, q0: usize, q1: usize, external: bool) -> Action {
        let expanded = self.expand_look(t, q0, q1);
        let runes = self.runes_of(t);
        if !external && let Some(win) = self.event_client(t) {
            let Some(e) = expanded else { return Action::None };
            let c = if t.is_body() { 'L' } else { 'l' };
            let window_named =
                e.name.as_ref().is_some_and(|n| self.docs.values().any(|d| &d.path == n));
            let mut flag = u32::from(window_named || (e.addr.is_some() && e.name.is_none()));
            if q0 != e.q0 || q1 != e.q1 {
                flag |= 2;
            }
            if e.name.is_some() {
                flag |= 4;
            }
            let (a, b) = (q0.min(runes.len()), q1.min(runes.len()));
            let clicked: String = runes[a..b].iter().collect();
            self.emit_event(win, 'M', c, q0, q1, flag, event_text(&clicked));
            if q0 != e.q0 || q1 != e.q1 {
                let token = e.token(&runes);
                self.emit_event(win, 'M', c, e.q0, e.q1, flag & !2, event_text(&token));
            }
            return Action::Delivered { win };
        }
        // Harvey: the whitespace-delimited word goes to the plumber first;
        // acme looks it up itself only when the plumber is absent or refuses.
        match self.plumb_look(t, q0, q1) {
            PlumbLook::Sent(token) => return Action::Looked { token },
            PlumbLook::Nothing => return Action::None,
            PlumbLook::NoPlumber | PlumbLook::Refused => {}
        }
        let Some(e) = expanded else { return Action::None };
        let token = e.token(&runes);
        match t.window() {
            Some(id) => self.look(id, &token),
            None => {
                if let Some(name) = &e.name
                    && std::path::Path::new(name).is_file()
                {
                    let col = self.layout.default_column();
                    let target = self.open_path(col, name, None);
                    if let Some(addr) = &e.addr {
                        self.goto_address(target, addr);
                    }
                    self.layout.focus(target);
                }
            }
        }
        Action::Looked { token }
    }
}
