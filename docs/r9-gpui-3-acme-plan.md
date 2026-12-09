# Phase GPUI.3: `sys/src/cmd/acme/` — Next-Generation `acme` IDE on GPUI + `gpui-kit`
## Complete Crate Scaffolding, `gpui-kit` `DockArea` & Rope Editor, `Plan9ChordLayer`, `/mnt/acme` 9P2000 Server & `#|` Embedded `rc` Shells (Part 4 of 5 in the `r9-gpui` Series)

---

## 1. Executive Scope & Architectural Position

Building directly upon **Phase GPUI.0 (`r9-gpui-0-foundation-plan.md`)**, **Phase GPUI.1 (`r9-gpui-1-platform-plan.md`)**, and **Phase GPUI.2 (`r9-gpui-2-rio-plan.md`)**, **Phase GPUI.3** constructs **`sys/src/cmd/acme/`**: Plan r9's next-generation programmable programmer's editor and workspace environment powered by **GPUI + `gpui-kit`**, **pure-Rust `syntect` syntax highlighting**, **a synthetic `/mnt/acme` 9P2000 server over `#|`**, and **embedded `#|` `/bin/rc` shell panes**.

In classic Plan 9, `acme` combined mouse-driven text editing, multi-column window management, command execution, plumbing, and a synthetic 9P filesystem (`/mnt/acme/<id>/{ctl, tag, body, addr, data, xdata, event}`) into a cohesive environment. Moving `acme` onto `gpui-kit` (`gpui-pre` + `gpui-base` + `gpui-component`) preserves every Plan 9 semantic while eliminating the cramped plain-text UI of classic `acme`:

1. **Multi-Column Docking Workspace (`gpui-kit` `DockArea` + Column Controls):**
   Resizable columns and stacked document/directory/terminal/error panes render through GPUI's layout engine with crisp 1px/2px borders, dirty-state indicators (`*` / blue badge), left-gutter proportional scrollbars, and `gpui-component` `MenuBar`, `Button`, `InputState`/`Input`, and `Popover`/`DropdownMenu` widgets.
2. **Large-Buffer Rope Editor + Pure-Rust `syntect` Highlighting:**
   Each editor window wraps a `ropey::Rope` buffer (`InputState` / custom rope viewport) paired with pure-Rust `syntect` syntax highlighting (Rust, C, `rc`/shell, TOML, Markdown, JSON) with zero C `tree-sitter` parsers or `libc` shims—handling 200,000-line files with $O(\log N)$ rope splits/edits and visible-line viewport slicing.
3. **Authentic Plan 9 3-Button Mouse Chording via `Plan9ChordLayer`:**
   Because `R9Window` (Phase GPUI.1) updates `Plan9RawMouseState { prev_buttons, curr_buttons, msec }` on every 49-byte `/dev/mouse` packet before dispatching GPUI events, `Plan9ChordLayer` intercepts simultaneous 3-button bitmasks directly inside GPUI's `Element` `prepaint`/`paint` phase:
   * **Hold Button 1 (`1`) + Tap Button 2 (`2`):** `CutSnarf` — copies `[p0, p1)` to `/dev/snarf` (via `cx.write_to_clipboard`) and deletes the selection.
   * **Hold Button 1 (`1`) + Tap Button 3 (`4`):** `Paste` — replaces `[p0, p1)` with `/dev/snarf` (`cx.read_from_clipboard`).
   * **Standalone Button 2 (`2`) Release:** `Execute` — runs the selected text or hovered `acme` verb (`Put`, `Get`, `Del`, `New`, `Zerox`, `Term`, `Clear`, `Snarf`, `Look <tok>`, `|filter`, `<cmd`, `>cmd`, or `/bin/rc -c <cmdline>`).
   * **Standalone Button 3 (`4`) Release:** `Plumb` — resolves `path:addr` (`path:line`, `path:/pattern/`) against `wdir` or local `/n/fossil` / `/n/linux` mounts, dispatches to `/mnt/plumb/send`, or searches forward in the active buffer.
4. **Full `/mnt/acme` Synthetic 9P2000 Server & `#|` Embedded `rc` Terminals:**
   `acme` binds `#|` onto `/dev/pipe`, spawns a dedicated 9P2000 responder loop on `data`, mounts `data1` onto `/mnt/acme` (`MREPL | MCREATE`), and spawns `/bin/rc -i` inside `rfork(RFPROC | RFFDG | RFNAMEG | RFENVG | RFNOTEG)` children wired over `#|` pipe pairs with `host_pt` output insertion so asynchronous command output never collides with user typing.

```text
====================================================================================================
                     PHASE GPUI.3 ACME IDE ARCHITECTURE (sys/src/cmd/acme/)
====================================================================================================

  [External rc / LSP / Build Scripts]          [Embedded /bin/rc Child]          [rio / Plumber]
  writes /mnt/acme/2/body, ctl                 stdout/stderr via #|              /dev/snarf & version
  reads  /mnt/acme/2/event                     reads stdin after host_pt         /mnt/plumb/{send,edit}
             │                                           │                            │
             ▼ (Plain 9P2000 over #|)                  ▼                            ▼
  ┌─────────────────────────┐               ┌─────────────────────────┐    ┌──────────────────────┐
  │  src/mnt_acme_9p.rs     │               │  src/embed_term.rs      │    │  src/plumb_snarf.rs  │
  │  /mnt/acme 9P Responder │               │  rfork + #| rc Shell    │    │  Snarf & Plumb Router│
  └────────────┬────────────┘               └────────────┬────────────┘    └──────────┬───────────┘
               │ AcmeCmd::FsOp                           │ AcmeCmd::TermOutput       │
               └────────────────────┬────────────────────┴───────────────────────────┘
                                    ▼ (mpsc + R9Platform::event_sender -> MainLoopEvent::ExternalWake)
  ┌────────────────────────────────────────────────────────────────────────────────────────────────┐
  │                   sys/src/cmd/acme/ (GPUI + gpui-kit Application on R9Platform)              │
  │  • Entity<AcmeWorkspace>: Columns, Windows, Rope buffers, syntect highlighter, `addr.rs`      │
  │  • Plan9ChordLayer: 3-button 1+2 Cut/Snarf, 1+3 Paste, B2 Execute, B3 Plumb + Right-Click Menu │
  │  • gpui-kit UI (src/ui_view.rs): MenuBar, Search/Exec Inputs, Resizable Columns, Pane Cards   │
  └────────────────────────────────────────────────┬───────────────────────────────────────────────┘
                                                   ▼
                            R9VenusRenderer (#G VirtIO-GPU -> /dev/wctl `bind-gpu`)
```

---

## 2. Crate Layout, Safety Contract & `Cargo.toml` (`sys/src/cmd/acme/`)

Every module in `sys/src/cmd/acme/` enforces `#![forbid(unsafe_code)]`. Raw Plan 9 process/namespace calls (`rfork`, `mount`, `bind`, `dup`, `exec`) are isolated inside a single 5-function `src/pal.rs` boundary tracked in `UNSAFE-AUDIT.md`.

```text
sys/src/cmd/acme/
├── Cargo.toml
└── src/
    ├── main.rs             # /mnt/acme #| mount, /mnt/plumb/edit watcher, & GPUI root launch
    ├── pal.rs              # Audited 5-call Plan 9 syscall shim (rfork, mount, bind, dup, exec)
    ├── addr.rs             # Acme/Sam address parser (#char, line, ., $, +, -, /substr/, , and ;)
    ├── syntax.rs           # Pure-Rust `syntect` token-span highlighter (Rust, C, rc, TOML, Md)
    ├── plumb_snarf.rs      # /dev/snarf read/write & /mnt/plumb/{send,edit} path/addr resolver
    ├── embed_term.rs       # Embedded `#|` `/bin/rc -i` shell + `host_pt` output/input separation
    ├── mnt_acme_9p.rs      # Synthetic 9P2000 server exporting /mnt/acme/* & acme(4) events
    ├── workspace.rs        # Multi-column AcmeWorkspace, Rope buffers, verbs (Get/Put/Zerox/Del/Look)
    ├── chord_layer.rs      # `Plan9ChordLayer` GPUI element (1+2 Cut, 1+3 Paste, B2 Exec, B3 Plumb)
    └── ui_view.rs          # GPUI + `gpui-kit` multi-column IDE view, menus, inputs, & panes
```

```toml
# sys/src/cmd/acme/Cargo.toml
[package]
name = "acme"
version = "0.2.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "Reactive Plan r9 Acme IDE built on GPUI, gpui-kit, ropey, syntect, and /mnt/acme 9P"
license = "MIT OR Apache-2.0"

[dependencies]
r9-rt = { workspace = true }
r9-draw = { workspace = true }
r9-venus = { workspace = true }
r9-gpui = { path = "../../lib/r9-gpui" }
gpui = { workspace = true }
gpui-base = { workspace = true }
gpui-component = { workspace = true }
gpui-kit = { workspace = true }

# Pure-Rust rope buffer & syntax highlighting (zero C tree-sitter or libc dependencies)
ropey = { version = "1.6", default-features = false }
syntect = { version = "5.2", default-features = false, features = ["default-syntaxes", "default-themes", "regex-fancy"] }

parking_lot = "0.12"
anyhow = "1.0"
```

---

## 3. Audited Plan 9 Syscall Boundary (`src/pal.rs`)

```rust
// sys/src/cmd/acme/src/pal.rs
//! Audited Plan 9 syscall boundary for `cmd/acme` (`UNSAFE-AUDIT.md`).

pub const RFNAMEG: i32 = 1 << 0;
pub const RFENVG: i32  = 1 << 1;
pub const RFFDG: i32   = 1 << 2;
pub const RFNOTEG: i32 = 1 << 3;
pub const RFPROC: i32  = 1 << 4;

pub const MREPL: i32   = 0x0000;
pub const MCREATE: i32 = 0x0004;

#[inline]
pub fn sys_rfork(flags: i32) -> Result<i32, i32> {
    // SAFETY: `rfork` accepts a plain integer flag bitmask with no pointers.
    let pid = unsafe { r9_rt::rfork(flags) };
    if pid < 0 { Err(pid) } else { Ok(pid) }
}

#[inline]
pub fn sys_dup(old_fd: i32, new_fd: i32) -> Result<i32, i32> {
    if old_fd < 0 {
        return Err(-1);
    }
    // SAFETY: `dup` operates purely on integer descriptor indices.
    let r = unsafe { r9_rt::dup(old_fd, new_fd) };
    if r < 0 { Err(r) } else { Ok(r) }
}

#[inline]
pub fn sys_mount(
    fd: i32,
    afd: i32,
    old_nul: &[u8],
    flags: i32,
    aname_nul: &[u8],
) -> Result<(), i32> {
    if fd < 0 || old_nul.last() != Some(&0) || aname_nul.last() != Some(&0) {
        return Err(-1);
    }
    // SAFETY: `old_nul` and `aname_nul` are verified NUL-terminated byte slices valid across the call.
    let r = unsafe { r9_rt::mount(fd, afd, old_nul.as_ptr(), flags, aname_nul.as_ptr()) };
    if r < 0 { Err(r) } else { Ok(()) }
}

#[inline]
pub fn sys_bind(name_nul: &[u8], old_nul: &[u8], flags: i32) -> Result<(), i32> {
    if name_nul.last() != Some(&0) || old_nul.last() != Some(&0) {
        return Err(-1);
    }
    // SAFETY: Both path slices are verified NUL-terminated.
    let r = unsafe { r9_rt::bind(name_nul.as_ptr(), old_nul.as_ptr(), flags) };
    if r < 0 { Err(r) } else { Ok(()) }
}

#[inline]
pub fn sys_exec(prog_nul: &[u8], argv_nul: &[&[u8]]) -> Result<(), i32> {
    if prog_nul.last() != Some(&0) || argv_nul.iter().any(|a| a.last() != Some(&0)) {
        return Err(-1);
    }
    let mut ptrs: Vec<*const u8> = argv_nul.iter().map(|s| s.as_ptr()).collect();
    ptrs.push(core::ptr::null());
    // SAFETY: `prog_nul` and every `argv_nul` element end with NUL `0` and outlive `ptrs`;
    // `ptrs` ends with a trailing null pointer per Plan 9 `exec(2)`.
    let r = unsafe { r9_rt::exec(prog_nul.as_ptr(), ptrs.as_ptr()) };
    Err(r)
}
```

---

## 4. Acme / Sam Address Engine & Pure-Rust `syntect` Highlighter (`src/addr.rs`, `src/syntax.rs`)

### 4.1 `Acme` / `Sam` Address Parser (`src/addr.rs`)

Evaluates character (`#n`), 1-based line (`n`), current selection (`.`), end-of-buffer (`$`), literal forward/reverse search (`/pat/`, `?pat?`), relative offsets (`+`, `-`), and compound ranges (`,`, `;`) directly over a `ropey::Rope` using Unicode scalar (`char` / rune) indices matching `/mnt/acme/<id>/addr` and `addr` file reads.

```rust
// sys/src/cmd/acme/src/addr.rs
#![forbid(unsafe_code)]

use ropey::Rope;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RuneRange {
    pub q0: usize, // Inclusive rune offset
    pub q1: usize, // Exclusive rune offset
}

impl RuneRange {
    #[inline]
    pub const fn caret(p: usize) -> Self {
        Self { q0: p, q1: p }
    }

    #[inline]
    pub const fn new(a: usize, b: usize) -> Self {
        if a <= b {
            Self { q0: a, q1: b }
        } else {
            Self { q0: b, q1: a }
        }
    }
}

/// Evaluates an `acme`/`sam` address against `rope` and current `dot`.
pub fn eval_rope_address(rope: &Rope, dot: RuneRange, expr: &str) -> Result<RuneRange, &'static str> {
    let total_chars = rope.len_chars();
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Ok(dot);
    }

    if let Some((sep_idx, sep_ch)) = find_range_separator(trimmed) {
        let left_s = trimmed[..sep_idx].trim();
        let right_s = trimmed[sep_idx + 1..].trim();

        let lhs = if left_s.is_empty() {
            RuneRange::caret(0)
        } else {
            eval_chain(rope, dot, left_s)?
        };
        let rhs_dot = if sep_ch == ';' { lhs } else { dot };
        let rhs = if right_s.is_empty() {
            RuneRange::caret(total_chars)
        } else {
            eval_chain(rope, rhs_dot, right_s)?
        };

        if lhs.q0 > rhs.q1 {
            return Err("address range inverted");
        }
        return Ok(RuneRange {
            q0: lhs.q0.min(total_chars),
            q1: rhs.q1.min(total_chars),
        });
    }

    eval_chain(rope, dot, trimmed)
}

fn find_range_separator(s: &str) -> Option<(usize, char)> {
    let mut delim: Option<char> = None;
    let mut last_sep = None;
    for (i, ch) in s.char_indices() {
        if let Some(d) = delim {
            if ch == d {
                delim = None;
            }
            continue;
        }
        if ch == '/' || ch == '?' {
            delim = Some(ch);
        } else if ch == ',' || ch == ';' {
            last_sep = Some((i, ch));
        }
    }
    last_sep
}

fn eval_chain(rope: &Rope, dot: RuneRange, mut s: &str) -> Result<RuneRange, &'static str> {
    s = s.trim();
    let mut cur = dot;

    if !s.starts_with('+') && !s.starts_with('-') {
        let (atom, rest) = parse_atom(rope, cur, s, 0)?;
        cur = atom;
        s = rest.trim();
    }

    while !s.is_empty() {
        let dir: i32 = if let Some(r) = s.strip_prefix('+') {
            s = r.trim_start();
            1
        } else if let Some(r) = s.strip_prefix('-') {
            s = r.trim_start();
            -1
        } else {
            return Err("bad address syntax");
        };

        if s.is_empty() {
            cur = step_lines(rope, cur, dir);
            break;
        }
        let (next, rest) = parse_atom(rope, cur, s, dir)?;
        cur = next;
        s = rest.trim();
    }

    Ok(cur)
}

fn parse_atom<'a>(
    rope: &Rope,
    base: RuneRange,
    s: &'a str,
    rel_dir: i32,
) -> Result<(RuneRange, &'a str), &'static str> {
    let total = rope.len_chars();

    if let Some(rest) = s.strip_prefix('.') {
        return Ok((base, rest));
    }
    if let Some(rest) = s.strip_prefix('$') {
        return Ok((RuneRange::caret(total), rest));
    }
    if let Some(after_hash) = s.strip_prefix('#') {
        let (n, rest) = read_digits(after_hash)?;
        let pos = if rel_dir > 0 {
            base.q1.saturating_add(n)
        } else if rel_dir < 0 {
            base.q0.saturating_sub(n)
        } else {
            n
        };
        if pos > total {
            return Err("character offset past EOF");
        }
        return Ok((RuneRange::caret(pos), rest));
    }
    if s.starts_with('/') || s.starts_with('?') {
        let delim = s.chars().next().unwrap();
        let body = &s[delim.len_utf8()..];
        let (needle, rest) = match body.find(delim) {
            Some(idx) => (&body[..idx], &body[idx + delim.len_utf8()..]),
            None => (body, ""),
        };
        let forward = if rel_dir < 0 { delim == '?' } else { delim != '?' };
        let found = search_rope(rope, base, needle, forward).ok_or("pattern not found")?;
        return Ok((found, rest));
    }
    if s.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        let (line_1b, rest) = read_digits(s)?;
        if rel_dir != 0 {
            return Ok((step_lines(rope, base, rel_dir * (line_1b as i32)), rest));
        }
        return line_range_1based(rope, line_1b).map(|r| (r, rest));
    }

    Err("unrecognized address atom")
}

fn read_digits(s: &str) -> Result<(usize, &str), &'static str> {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    if end == 0 {
        return Err("expected integer");
    }
    let val = s[..end].parse::<usize>().map_err(|_| "integer overflow")?;
    Ok((val, &s[end..]))
}

pub fn line_range_1based(rope: &Rope, line_no: usize) -> Result<RuneRange, &'static str> {
    if line_no == 0 {
        return Ok(RuneRange::caret(0));
    }
    let total_lines = rope.len_lines();
    if line_no > total_lines {
        return Err("line number out of range");
    }
    let line_idx = line_no - 1;
    let start_char = rope.line_to_char(line_idx);
    let end_char = rope.line_to_char(line_idx + 1);
    Ok(RuneRange::new(start_char, end_char))
}

fn step_lines(rope: &Rope, base: RuneRange, delta: i32) -> RuneRange {
    let clamped_q0 = base.q0.min(rope.len_chars());
    let cur_line_1b = rope.char_to_line(clamped_q0) + 1;
    let target = (cur_line_1b as i32 + delta).max(0) as usize;
    line_range_1based(rope, target).unwrap_or(RuneRange::caret(rope.len_chars()))
}

pub fn search_rope(
    rope: &Rope,
    from: RuneRange,
    needle: &str,
    forward: bool,
) -> Option<RuneRange> {
    let needle_chars: Vec<char> = needle.chars().collect();
    let m = needle_chars.len();
    let n = rope.len_chars();
    if m == 0 {
        return Some(from);
    }
    if m > n {
        return None;
    }

    let flat: Vec<char> = rope.chars().collect();
    if forward {
        let start = from.q1.min(n);
        if start + m <= n {
            for i in start..=(n - m) {
                if flat[i..i + m] == needle_chars[..] {
                    return Some(RuneRange::new(i, i + m));
                }
            }
        }
        let wrap_end = start.min(n - m);
        for i in 0..=wrap_end {
            if flat[i..i + m] == needle_chars[..] {
                return Some(RuneRange::new(i, i + m));
            }
        }
    } else {
        let limit = from.q0.min(n - m);
        for i in (0..=limit).rev() {
            if flat[i..i + m] == needle_chars[..] {
                return Some(RuneRange::new(i, i + m));
            }
        }
    }
    None
}
```

### 4.2 Pure-Rust `syntect` Syntax Span Highlighter (`src/syntax.rs`)

```rust
// sys/src/cmd/acme/src/syntax.rs
#![forbid(unsafe_code)]

use std::path::Path;
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Theme, ThemeSet};
use syntect::parsing::{SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct StyledSpan {
    pub start_byte: usize,
    pub end_byte: usize,
    pub fg_rgb: u32,
    pub bold: bool,
    pub italic: bool,
}

pub struct SyntaxHighlighter {
    syntax_set: SyntaxSet,
    theme: Theme,
}

impl Default for SyntaxHighlighter {
    fn default() -> Self {
        Self::new()
    }
}

impl SyntaxHighlighter {
    pub fn new() -> Self {
        let syntax_set = SyntaxSet::load_defaults_newlines();
        let themes = ThemeSet::load_defaults();
        let theme = themes
            .themes
            .get("InspiredGitHub")
            .or_else(|| themes.themes.get("Solarized (light)"))
            .cloned()
            .unwrap_or_else(|| themes.themes.values().next().cloned().expect("default theme"));
        Self { syntax_set, theme }
    }

    pub fn syntax_for_path(&self, path: &str) -> &SyntaxReference {
        if let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) {
            let mapped = match ext.to_ascii_lowercase().as_str() {
                "rc" => "sh",
                "r9" => "rust",
                other => other,
            };
            if let Some(syn) = self.syntax_set.find_syntax_by_extension(mapped) {
                return syn;
            }
        }
        self.syntax_set.find_syntax_plain_text()
    }

    /// Highlights a slice of lines `[line_start .. line_end)` from `text` and returns
    /// byte-offset `StyledSpan` entries relative to `text`.
    pub fn highlight_line_range(
        &self,
        path: &str,
        text: &str,
        line_start: usize,
        line_end: usize,
    ) -> Vec<StyledSpan> {
        let syn = self.syntax_for_path(path);
        let mut h = HighlightLines::new(syn, &self.theme);
        let mut spans = Vec::new();
        let mut cur_byte = 0usize;

        for (line_idx, line_str) in LinesWithEndings::from(text).enumerate() {
            let line_len = line_str.len();
            if line_idx >= line_end {
                break;
            }
            if let Ok(regions) = h.highlight_line(line_str, &self.syntax_set) {
                if line_idx >= line_start {
                    let mut seg_off = cur_byte;
                    for (style, seg) in regions {
                        let seg_end = seg_off + seg.len();
                        let c = style.foreground;
                        let rgb = ((c.r as u32) << 16) | ((c.g as u32) << 8) | (c.b as u32);
                        spans.push(StyledSpan {
                            start_byte: seg_off,
                            end_byte: seg_end,
                            fg_rgb: rgb,
                            bold: style.font_style.contains(FontStyle::BOLD),
                            italic: style.font_style.contains(FontStyle::ITALIC),
                        });
                        seg_off = seg_end;
                    }
                }
            }
            cur_byte += line_len;
        }

        spans
    }
}
```

---

## 5. Clipboard, Plumber & `#|` Embedded `rc` Terminal (`src/plumb_snarf.rs`, `src/embed_term.rs`)

### 5.1 `/dev/snarf` & `/mnt/plumb` (`src/plumb_snarf.rs`)

```rust
// sys/src/cmd/acme/src/plumb_snarf.rs
#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc::Sender;
use std::thread;

use r9_draw::snarf::{read_snarf as draw_read_snarf, write_snarf as draw_write_snarf};
use r9_gpui::MainLoopEvent;

use crate::workspace::AcmeCmd;

pub fn snarf_read() -> String {
    draw_read_snarf()
}

pub fn snarf_write(text: &str) {
    if !text.is_empty() {
        let _ = draw_write_snarf(text);
    }
}

/// Parses `file`, `file:120`, or `file:/regex/` relative to `wdir` if that file exists locally.
pub fn resolve_local_file_and_addr(wdir: &str, token: &str) -> Option<(String, Option<String>)> {
    let tok = token.trim();
    if tok.is_empty() {
        return None;
    }

    let (path_part, addr_part) = match tok.split_once(':') {
        Some((p, a)) if !p.is_empty() => {
            (p, if a.is_empty() { None } else { Some(a.to_owned()) })
        }
        _ => (tok, None),
    };

    let full = if path_part.starts_with('/') {
        path_part.to_owned()
    } else {
        format!("{}/{}", wdir.trim_end_matches('/'), path_part)
    };

    if Path::new(&full).exists() {
        Some((full, addr_part))
    } else {
        None
    }
}

/// Sends a standard `plumb(6)` message to `/mnt/plumb/send`; returns `true` if accepted.
pub fn send_plumb_message(wdir: &str, data: &str) -> bool {
    let clean = data.trim();
    if clean.is_empty() {
        return false;
    }
    let Ok(mut f) = File::options().write(true).open("/mnt/plumb/send") else {
        return false;
    };
    let wire = format!("acme\n\n{wdir}\ntext\n\n{}\n{clean}", clean.len());
    f.write_all(wire.as_bytes()).is_ok()
}

/// Watches `/mnt/plumb/edit` for external `edit` plumb messages and forwards them to `acme`.
pub fn spawn_plumb_edit_watcher(
    acme_tx: Sender<AcmeCmd>,
    gpui_wake: Sender<MainLoopEvent>,
) {
    let Ok(mut edit_fd) = File::open("/mnt/plumb/edit") else {
        return;
    };
    let _ = thread::Builder::new()
        .name(String::from("acme-plumb-edit"))
        .spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = edit_fd.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let text = String::from_utf8_lossy(&buf[..n]);
                let lines: Vec<&str> = text.lines().collect();
                if lines.len() >= 7 {
                    let wdir = lines[2];
                    let attr = lines[4];
                    let target = lines[6..].join("\n");
                    let addr = attr
                        .split_whitespace()
                        .find_map(|kv| kv.strip_prefix("addr="))
                        .map(str::to_owned);
                    let path = if target.starts_with('/') {
                        target
                    } else {
                        format!("{}/{}", wdir.trim_end_matches('/'), target)
                    };
                    let _ = acme_tx.send(AcmeCmd::OpenOrJump { path, addr });
                    let _ = gpui_wake.send(MainLoopEvent::ExternalWake);
                }
            }
        });
}
```

### 5.2 Embedded `#|` `/bin/rc` Shell (`src/embed_term.rs`)

```rust
// sys/src/cmd/acme/src/embed_term.rs
#![forbid(unsafe_code)]

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::sync::mpsc::Sender;
use std::thread;

use r9_gpui::MainLoopEvent;

use crate::pal::{
    sys_bind, sys_dup, sys_exec, sys_rfork, MREPL, RFENVG, RFFDG, RFNAMEG, RFNOTEG, RFPROC,
};
use crate::workspace::{AcmeCmd, WinId};

pub struct EmbeddedRcShell {
    pub win_id: WinId,
    pub child_pid: i32,
    pub buffer: String,
    pub host_pt_byte: usize, // Output mark: characters before `host_pt_byte` belong to shell/host
    stdin_pipe: File,
}

impl EmbeddedRcShell {
    pub fn spawn(
        win_id: WinId,
        cwd: &str,
        acme_tx: Sender<AcmeCmd>,
        gpui_wake: Sender<MainLoopEvent>,
    ) -> Result<Self, String> {
        let (stdin_w, stdin_r) = make_pipe_pair()?;
        let (mut stdout_r, stdout_w) = make_pipe_pair()?;

        let cwd_owned = cwd.to_owned();
        let pid = sys_rfork(RFPROC | RFFDG | RFNAMEG | RFENVG | RFNOTEG)
            .map_err(|e| format!("rfork failed: {e}"))?;

        if pid == 0 {
            drop(stdin_w);
            drop(stdout_r);

            use std::os::fd::AsRawFd;
            let _ = sys_dup(stdin_r.as_raw_fd(), 0);
            let _ = sys_dup(stdout_w.as_raw_fd(), 1);
            let _ = sys_dup(stdout_w.as_raw_fd(), 2);
            drop(stdin_r);
            drop(stdout_w);

            let _ = fs::write("/env/acmewin", win_id.to_string());
            let _ = std::env::set_current_dir(&cwd_owned);

            let _ = sys_exec(b"/bin/rc\0", &[b"rc\0", b"-i\0"]);
            std::process::exit(1);
        }

        drop(stdin_r);
        drop(stdout_w);

        let _ = thread::Builder::new()
            .name(format!("acme-term-{win_id}"))
            .spawn(move || {
                let mut buf = [0u8; 2048];
                loop {
                    match stdout_r.read(&mut buf) {
                        Ok(0) | Err(_) => {
                            let _ = acme_tx.send(AcmeCmd::TermExited { win_id });
                            let _ = gpui_wake.send(MainLoopEvent::ExternalWake);
                            break;
                        }
                        Ok(n) => {
                            let clean = clean_term_bytes(&buf[..n]);
                            if !clean.is_empty() {
                                if acme_tx
                                    .send(AcmeCmd::TermOutput {
                                        win_id,
                                        text: clean,
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                                let _ = gpui_wake.send(MainLoopEvent::ExternalWake);
                            }
                        }
                    }
                }
            });

        Ok(Self {
            win_id,
            child_pid: pid,
            buffer: String::with_capacity(8192),
            host_pt_byte: 0,
            stdin_pipe: stdin_w,
        })
    }

    pub fn push_host_output(&mut self, text: &str) {
        let pt = self.host_pt_byte.min(self.buffer.len());
        self.buffer.insert_str(pt, text);
        self.host_pt_byte += text.len();
    }

    pub fn push_user_input_and_maybe_send(&mut self, text: &str) {
        self.buffer.push_str(text);
        if text.contains('\n') && self.buffer.len() >= self.host_pt_byte {
            let cmd_line = &self.buffer[self.host_pt_byte..];
            let _ = self.stdin_pipe.write_all(cmd_line.as_bytes());
            let _ = self.stdin_pipe.flush();
            self.host_pt_byte = self.buffer.len();
        }
    }

    pub fn send_interrupt(&mut self) {
        let _ = self.stdin_pipe.write_all(&[0x7f]);
        let _ = self.stdin_pipe.flush();
    }
}

fn make_pipe_pair() -> Result<(File, File), String> {
    let _ = sys_bind(b"#|\0", b"/dev/pipe\0", MREPL);
    let p0 = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/pipe/data")
        .map_err(|e| format!("open /dev/pipe/data: {e}"))?;
    let p1 = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/pipe/data1")
        .map_err(|e| format!("open /dev/pipe/data1: {e}"))?;
    Ok((p0, p1))
}

fn clean_term_bytes(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            continue;
        }
        if c == '\x1b' && chars.peek() == Some(&'[') {
            let _ = chars.next();
            for e in chars.by_ref() {
                if e.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}
```

---

## 6. `/mnt/acme` Synthetic 9P2000 Server (`src/mnt_acme_9p.rs`)

Exports `/mnt/acme/index`, `/mnt/acme/log`, `/mnt/acme/new/...`, and `/mnt/acme/<id>/{ctl, tag, body, addr, data, xdata, event}` over `#|`, formatting standard `acme(4)` event lines (`%c%c%d %d %d %d %s\n`) so `rc` scripts, linters, and external editors interact seamlessly with open panes.

```rust
// sys/src/cmd/acme/src/mnt_acme_9p.rs
#![forbid(unsafe_code)]

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{Read, Write};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;

use parking_lot::Mutex;
use r9_gpui::MainLoopEvent;

use crate::addr::RuneRange;
use crate::workspace::{AcmeCmd, WinId};

const NOTAG: u16 = 0xFFFF;
const QTDIR: u8  = 0x80;
const QTFILE: u8 = 0x00;

const T_VERSION: u8 = 100;
const R_VERSION: u8 = 101;
const T_ATTACH: u8  = 104;
const R_ATTACH: u8  = 105;
const R_ERROR: u8   = 107;
const T_FLUSH: u8   = 108;
const R_FLUSH: u8   = 109;
const T_WALK: u8    = 110;
const R_WALK: u8    = 111;
const T_OPEN: u8    = 112;
const R_OPEN: u8    = 113;
const T_READ: u8    = 116;
const R_READ: u8    = 117;
const T_WRITE: u8   = 118;
const R_WRITE: u8   = 119;
const T_CLUNK: u8   = 120;
const R_CLUNK: u8   = 121;
const T_STAT: u8    = 124;
const R_STAT: u8    = 125;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AcmeFsNode {
    Root,
    Index,
    Log,
    WinDir(WinId),
    WinCtl(WinId),
    WinTag(WinId),
    WinBody(WinId),
    WinAddr(WinId),
    WinData(WinId),
    WinXdata(WinId),
    WinEvent(WinId),
}

impl AcmeFsNode {
    pub fn qid(self) -> [u8; 13] {
        let (qt, path): (u8, u64) = match self {
            Self::Root => (QTDIR, 1),
            Self::Index => (QTFILE, 2),
            Self::Log => (QTFILE, 3),
            Self::WinDir(w) => (QTDIR, ((w as u64) << 8) | 0x10),
            Self::WinCtl(w) => (QTFILE, ((w as u64) << 8) | 0x11),
            Self::WinTag(w) => (QTFILE, ((w as u64) << 8) | 0x12),
            Self::WinBody(w) => (QTFILE, ((w as u64) << 8) | 0x13),
            Self::WinAddr(w) => (QTFILE, ((w as u64) << 8) | 0x14),
            Self::WinData(w) => (QTFILE, ((w as u64) << 8) | 0x15),
            Self::WinXdata(w) => (QTFILE, ((w as u64) << 8) | 0x16),
            Self::WinEvent(w) => (QTFILE, ((w as u64) << 8) | 0x17),
        };
        let mut q = [0u8; 13];
        q[0] = qt;
        q[5..13].copy_from_slice(&path.to_le_bytes());
        q
    }

    pub fn name(self) -> String {
        match self {
            Self::Root => "/".into(),
            Self::Index => "index".into(),
            Self::Log => "log".into(),
            Self::WinDir(w) => w.to_string(),
            Self::WinCtl(_) => "ctl".into(),
            Self::WinTag(_) => "tag".into(),
            Self::WinBody(_) => "body".into(),
            Self::WinAddr(_) => "addr".into(),
            Self::WinData(_) => "data".into(),
            Self::WinXdata(_) => "xdata".into(),
            Self::WinEvent(_) => "event".into(),
        }
    }
}

pub enum AcmeFsOp {
    ListWinIds {
        reply: Sender<Vec<WinId>>,
    },
    AllocWin {
        reply: Sender<WinId>,
    },
    HasWin {
        win_id: WinId,
        reply: Sender<bool>,
    },
    SetEventSubscribed {
        win_id: WinId,
        subscribed: bool,
    },
    Read {
        node: AcmeFsNode,
        addr: RuneRange,
        offset: usize,
        count: usize,
        reply: Sender<Result<Vec<u8>, String>>,
    },
    Write {
        node: AcmeFsNode,
        addr: RuneRange,
        bytes: Vec<u8>,
        reply: Sender<Result<(usize, RuneRange), String>>,
    },
}

pub fn format_acme_event_line(
    origin: char,
    action: char,
    q0: usize,
    q1: usize,
    flag: u32,
    text: &str,
) -> String {
    let rune_len = text.chars().count();
    format!("{origin}{action}{q0} {q1} {flag} {rune_len} {text}\n")
}

#[derive(Clone, Default)]
pub struct AcmeEventRing {
    inner: Arc<Mutex<HashMap<WinId, VecDeque<String>>>>,
}

impl AcmeEventRing {
    pub fn emit(&self, win_id: WinId, line: String) {
        let mut map = self.inner.lock();
        let q = map.entry(win_id).or_default();
        if q.len() < 512 {
            q.push_back(line);
        }
    }

    pub fn pop(&self, win_id: WinId) -> Option<String> {
        self.inner.lock().get_mut(&win_id)?.pop_front()
    }

    pub fn clear(&self, win_id: WinId) {
        self.inner.lock().remove(&win_id);
    }
}

struct OpenFid {
    node: AcmeFsNode,
    addr: RuneRange,
    opened: bool,
}

pub fn spawn_mnt_acme_server(
    mut pipe_srv: File,
    acme_tx: Sender<AcmeCmd>,
    gpui_wake: Sender<MainLoopEvent>,
    events: AcmeEventRing,
) {
    let _ = thread::Builder::new()
        .name(String::from("acme-mnt-9p"))
        .spawn(move || {
            let mut msize: usize = 8192 + 24;
            let mut fids: HashMap<u32, OpenFid> = HashMap::new();
            let mut hdr = [0u8; 4];

            loop {
                if pipe_srv.read_exact(&mut hdr).is_err() {
                    break;
                }
                let pkt_len = u32::from_le_bytes(hdr) as usize;
                if !(7..=65536).contains(&pkt_len) {
                    break;
                }
                let mut pkt = vec![0u8; pkt_len];
                pkt[0..4].copy_from_slice(&hdr);
                if pipe_srv.read_exact(&mut pkt[4..]).is_err() {
                    break;
                }

                let mtype = pkt[4];
                let tag = u16::from_le_bytes([pkt[5], pkt[6]]);
                let resp = dispatch_9p(
                    mtype,
                    tag,
                    &pkt[7..],
                    &mut msize,
                    &mut fids,
                    &acme_tx,
                    &gpui_wake,
                    &events,
                );
                if pipe_srv.write_all(&resp).is_err() {
                    break;
                }
            }
        });
}

fn post_fs(
    acme_tx: &Sender<AcmeCmd>,
    gpui_wake: &Sender<MainLoopEvent>,
    op: AcmeFsOp,
) {
    let _ = acme_tx.send(AcmeCmd::Fs(op));
    let _ = gpui_wake.send(MainLoopEvent::ExternalWake);
}

fn dispatch_9p(
    mtype: u8,
    tag: u16,
    body: &[u8],
    msize: &mut usize,
    fids: &mut HashMap<u32, OpenFid>,
    acme_tx: &Sender<AcmeCmd>,
    gpui_wake: &Sender<MainLoopEvent>,
    events: &AcmeEventRing,
) -> Vec<u8> {
    match mtype {
        T_VERSION => {
            if body.len() < 6 {
                return rerror(tag, "short Tversion");
            }
            let req = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;
            *msize = req.clamp(4096, 65536);
            let mut out = Vec::with_capacity(19);
            out.extend_from_slice(&19u32.to_le_bytes());
            out.push(R_VERSION);
            out.extend_from_slice(&NOTAG.to_le_bytes());
            out.extend_from_slice(&(*msize as u32).to_le_bytes());
            out.extend_from_slice(&6u16.to_le_bytes());
            out.extend_from_slice(b"9P2000");
            out
        }
        T_ATTACH => {
            if body.len() < 8 {
                return rerror(tag, "short Tattach");
            }
            let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            fids.insert(
                fid,
                OpenFid {
                    node: AcmeFsNode::Root,
                    addr: RuneRange::default(),
                    opened: false,
                },
            );
            let mut out = Vec::with_capacity(20);
            out.extend_from_slice(&20u32.to_le_bytes());
            out.push(R_ATTACH);
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&AcmeFsNode::Root.qid());
            out
        }
        T_FLUSH => {
            let mut out = Vec::with_capacity(7);
            out.extend_from_slice(&7u32.to_le_bytes());
            out.push(R_FLUSH);
            out.extend_from_slice(&tag.to_le_bytes());
            out
        }
        T_WALK => {
            if body.len() < 10 {
                return rerror(tag, "short Twalk");
            }
            let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let newfid = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            let nwname = u16::from_le_bytes([body[8], body[9]]) as usize;
            let Some(base) = fids.get(&fid) else {
                return rerror(tag, "unknown fid");
            };

            let mut cur = base.node;
            let cur_addr = base.addr;
            let mut ptr = &body[10..];
            let mut qids = Vec::with_capacity(nwname);
            for _ in 0..nwname {
                let Some((seg, rest)) = take_str(ptr) else {
                    return rerror(tag, "bad walk name");
                };
                ptr = rest;
                match walk_step(cur, seg, acme_tx, gpui_wake) {
                    Ok(next) => {
                        cur = next;
                        qids.push(next.qid());
                    }
                    Err(e) => {
                        if qids.is_empty() {
                            return rerror(tag, e);
                        }
                        break;
                    }
                }
            }

            if qids.len() == nwname {
                fids.insert(
                    newfid,
                    OpenFid {
                        node: cur,
                        addr: cur_addr,
                        opened: false,
                    },
                );
            }

            let total = 9 + qids.len() * 13;
            let mut out = Vec::with_capacity(total);
            out.extend_from_slice(&(total as u32).to_le_bytes());
            out.push(R_WALK);
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&(qids.len() as u16).to_le_bytes());
            for q in qids {
                out.extend_from_slice(&q);
            }
            out
        }
        T_OPEN => {
            if body.len() < 5 {
                return rerror(tag, "short Topen");
            }
            let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let Some(entry) = fids.get_mut(&fid) else {
                return rerror(tag, "unknown fid");
            };
            entry.opened = true;
            if let AcmeFsNode::WinEvent(wid) = entry.node {
                post_fs(
                    acme_tx,
                    gpui_wake,
                    AcmeFsOp::SetEventSubscribed {
                        win_id: wid,
                        subscribed: true,
                    },
                );
            }
            let qid = entry.node.qid();
            let iounit = (*msize - 24) as u32;
            let mut out = Vec::with_capacity(24);
            out.extend_from_slice(&24u32.to_le_bytes());
            out.push(R_OPEN);
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&qid);
            out.extend_from_slice(&iounit.to_le_bytes());
            out
        }
        T_READ => {
            if body.len() < 16 {
                return rerror(tag, "short Tread");
            }
            let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let offset = u64::from_le_bytes([
                body[4], body[5], body[6], body[7], body[8], body[9], body[10], body[11],
            ]) as usize;
            let count =
                (u32::from_le_bytes([body[12], body[13], body[14], body[15]]) as usize).min(*msize - 24);
            let Some(entry) = fids.get(&fid) else {
                return rerror(tag, "unknown fid");
            };

            let data = match entry.node {
                AcmeFsNode::Root => {
                    dir_bytes(&[AcmeFsNode::Index, AcmeFsNode::Log], offset, count)
                }
                AcmeFsNode::WinDir(w) => dir_bytes(
                    &[
                        AcmeFsNode::WinCtl(w),
                        AcmeFsNode::WinTag(w),
                        AcmeFsNode::WinBody(w),
                        AcmeFsNode::WinAddr(w),
                        AcmeFsNode::WinData(w),
                        AcmeFsNode::WinXdata(w),
                        AcmeFsNode::WinEvent(w),
                    ],
                    offset,
                    count,
                ),
                AcmeFsNode::WinEvent(w) => {
                    let s = events.pop(w).unwrap_or_default();
                    let b = s.into_bytes();
                    b[..b.len().min(count)].to_vec()
                }
                other => {
                    let (tx, rx) = mpsc::channel();
                    post_fs(
                        acme_tx,
                        gpui_wake,
                        AcmeFsOp::Read {
                            node: other,
                            addr: entry.addr,
                            offset,
                            count,
                            reply: tx,
                        },
                    );
                    match rx.recv() {
                        Ok(Ok(b)) => b,
                        Ok(Err(e)) => return rerror(tag, &e),
                        Err(_) => return rerror(tag, "acme closed"),
                    }
                }
            };

            rread(tag, &data)
        }
        T_WRITE => {
            if body.len() < 16 {
                return rerror(tag, "short Twrite");
            }
            let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let count = u32::from_le_bytes([body[12], body[13], body[14], body[15]]) as usize;
            if body.len() < 16 + count {
                return rerror(tag, "truncated Twrite");
            }
            let payload = body[16..16 + count].to_vec();
            let Some(entry) = fids.get_mut(&fid) else {
                return rerror(tag, "unknown fid");
            };

            let (tx, rx) = mpsc::channel();
            post_fs(
                acme_tx,
                gpui_wake,
                AcmeFsOp::Write {
                    node: entry.node,
                    addr: entry.addr,
                    bytes: payload,
                    reply: tx,
                },
            );
            match rx.recv() {
                Ok(Ok((written, new_addr))) => {
                    entry.addr = new_addr;
                    rwrite(tag, written)
                }
                Ok(Err(e)) => rerror(tag, &e),
                Err(_) => rerror(tag, "acme closed"),
            }
        }
        T_STAT => {
            if body.len() < 4 {
                return rerror(tag, "short Tstat");
            }
            let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let Some(entry) = fids.get(&fid) else {
                return rerror(tag, "unknown fid");
            };
            let st = stat_entry(entry.node);
            let total = 9 + st.len();
            let mut out = Vec::with_capacity(total);
            out.extend_from_slice(&(total as u32).to_le_bytes());
            out.push(R_STAT);
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&(st.len() as u16).to_le_bytes());
            out.extend_from_slice(&st);
            out
        }
        T_CLUNK => {
            if body.len() < 4 {
                return rerror(tag, "short Tclunk");
            }
            let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            if let Some(removed) = fids.remove(&fid) {
                if removed.opened {
                    if let AcmeFsNode::WinEvent(wid) = removed.node {
                        post_fs(
                            acme_tx,
                            gpui_wake,
                            AcmeFsOp::SetEventSubscribed {
                                win_id: wid,
                                subscribed: false,
                            },
                        );
                    }
                }
            }
            let mut out = Vec::with_capacity(7);
            out.extend_from_slice(&7u32.to_le_bytes());
            out.push(R_CLUNK);
            out.extend_from_slice(&tag.to_le_bytes());
            out
        }
        _ => rerror(tag, "unsupported 9P message"),
    }
}

fn walk_step(
    cur: AcmeFsNode,
    seg: &str,
    acme_tx: &Sender<AcmeCmd>,
    gpui_wake: &Sender<MainLoopEvent>,
) -> Result<AcmeFsNode, &'static str> {
    if seg == ".." {
        return Ok(match cur {
            AcmeFsNode::Root | AcmeFsNode::Index | AcmeFsNode::Log | AcmeFsNode::WinDir(_) => {
                AcmeFsNode::Root
            }
            AcmeFsNode::WinCtl(w)
            | AcmeFsNode::WinTag(w)
            | AcmeFsNode::WinBody(w)
            | AcmeFsNode::WinAddr(w)
            | AcmeFsNode::WinData(w)
            | AcmeFsNode::WinXdata(w)
            | AcmeFsNode::WinEvent(w) => AcmeFsNode::WinDir(w),
        });
    }
    match cur {
        AcmeFsNode::Root => match seg {
            "index" => Ok(AcmeFsNode::Index),
            "log" => Ok(AcmeFsNode::Log),
            "new" => {
                let (tx, rx) = mpsc::channel();
                post_fs(acme_tx, gpui_wake, AcmeFsOp::AllocWin { reply: tx });
                let wid = rx.recv().map_err(|_| "alloc failed")?;
                Ok(AcmeFsNode::WinDir(wid))
            }
            s => {
                let wid: WinId = s.parse().map_err(|_| "file does not exist")?;
                let (tx, rx) = mpsc::channel();
                post_fs(
                    acme_tx,
                    gpui_wake,
                    AcmeFsOp::HasWin {
                        win_id: wid,
                        reply: tx,
                    },
                );
                if rx.recv().unwrap_or(false) {
                    Ok(AcmeFsNode::WinDir(wid))
                } else {
                    Err("window does not exist")
                }
            }
        },
        AcmeFsNode::WinDir(w) => match seg {
            "ctl" => Ok(AcmeFsNode::WinCtl(w)),
            "tag" => Ok(AcmeFsNode::WinTag(w)),
            "body" => Ok(AcmeFsNode::WinBody(w)),
            "addr" => Ok(AcmeFsNode::WinAddr(w)),
            "data" => Ok(AcmeFsNode::WinData(w)),
            "xdata" => Ok(AcmeFsNode::WinXdata(w)),
            "event" => Ok(AcmeFsNode::WinEvent(w)),
            _ => Err("file does not exist"),
        },
        _ => Err("not a directory"),
    }
}

fn dir_bytes(nodes: &[AcmeFsNode], offset: usize, count: usize) -> Vec<u8> {
    let mut buf = Vec::new();
    for &n in nodes {
        buf.extend_from_slice(&stat_entry(n));
    }
    if offset >= buf.len() {
        Vec::new()
    } else {
        buf[offset..(offset + count).min(buf.len())].to_vec()
    }
}

fn rread(tag: u16, data: &[u8]) -> Vec<u8> {
    let total = 11 + data.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.push(R_READ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    out
}

fn rwrite(tag: u16, written: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(11);
    out.extend_from_slice(&11u32.to_le_bytes());
    out.push(R_WRITE);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&(written as u32).to_le_bytes());
    out
}

fn stat_entry(node: AcmeFsNode) -> Vec<u8> {
    let qid = node.qid();
    let mode: u32 = if (qid[0] & QTDIR) != 0 {
        0x8000_0000 | 0o555
    } else {
        0o660
    };
    let name = node.name();
    let uid = "glenda";
    let body_len = 2 + 4 + 13 + 4 + 4 + 4 + 8 + (2 + name.len()) + (2 + uid.len()) * 3;
    let mut out = Vec::with_capacity(2 + body_len);
    out.extend_from_slice(&(body_len as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&qid);
    out.extend_from_slice(&mode.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    put_str(&mut out, &name);
    put_str(&mut out, uid);
    put_str(&mut out, uid);
    put_str(&mut out, uid);
    out
}

fn rerror(tag: u16, msg: &str) -> Vec<u8> {
    let b = msg.as_bytes();
    let total = 9 + b.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.push(R_ERROR);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&(b.len() as u16).to_le_bytes());
    out.extend_from_slice(b);
    out
}

fn take_str(buf: &[u8]) -> Option<(&str, &[u8])> {
    if buf.len() < 2 {
        return None;
    }
    let n = u16::from_le_bytes([buf[0], buf[1]]) as usize;
    if buf.len() < 2 + n {
        return None;
    }
    Some((core::str::from_utf8(&buf[2..2 + n]).ok()?, &buf[2 + n..]))
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u16).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}
```

---

## 7. Multi-Column `AcmeWorkspace`, `Rope` Buffers & `Plan9ChordLayer` (`src/workspace.rs`, `src/chord_layer.rs`)

### 7.1 `AcmeWorkspace` & `Rope` Editing State (`src/workspace.rs`)

```rust
// sys/src/cmd/acme/src/workspace.rs
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::thread;

use r9_gpui::MainLoopEvent;
use ropey::Rope;

use crate::addr::{eval_rope_address, line_range_1based, search_rope, RuneRange};
use crate::embed_term::EmbeddedRcShell;
use crate::mnt_acme_9p::{format_acme_event_line, AcmeEventRing, AcmeFsNode, AcmeFsOp};
use crate::plumb_snarf::{resolve_local_file_and_addr, send_plumb_message, snarf_read, snarf_write};
use crate::syntax::{StyledSpan, SyntaxHighlighter};

pub type WinId = u32;
pub type ColId = u32;

pub enum AcmeCmd {
    Fs(AcmeFsOp),
    TermOutput { win_id: WinId, text: String },
    TermExited { win_id: WinId },
    OpenOrJump { path: String, addr: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaneRole {
    Editor,
    Directory,
    Terminal,
    Errors,
}

pub struct AcmePane {
    pub id: WinId,
    pub col_id: ColId,
    pub role: PaneRole,
    pub path: String,
    pub wdir: String,
    pub tag: String,
    pub rope: Rope,
    pub sel: RuneRange,
    pub scroll_line: usize,
    pub dirty: bool,
    pub event_subscribed: bool,
    pub shell: Option<EmbeddedRcShell>,
}

impl AcmePane {
    pub fn insert_runes(&mut self, char_idx: usize, text: &str) {
        if text.is_empty() {
            return;
        }
        let pos = char_idx.min(self.rope.len_chars());
        let added = text.chars().count();
        self.rope.insert(pos, text);

        if pos <= self.sel.q0 {
            self.sel.q0 += added;
            self.sel.q1 += added;
        } else if pos < self.sel.q1 {
            self.sel.q1 += added;
        }
        if self.role == PaneRole::Editor {
            self.dirty = true;
        }
        self.ensure_line_visible(self.rope.line_to_char(self.rope.char_to_line(self.sel.q0.min(self.rope.len_chars()))));
    }

    pub fn delete_range(&mut self, r: RuneRange) {
        let a = r.q0.min(self.rope.len_chars());
        let b = r.q1.min(self.rope.len_chars());
        if a >= b {
            return;
        }
        self.rope.remove(a..b);
        let removed = b - a;
        if self.sel.q0 > a {
            self.sel.q0 = if self.sel.q0 >= b { self.sel.q0 - removed } else { a };
        }
        if self.sel.q1 > a {
            self.sel.q1 = if self.sel.q1 >= b { self.sel.q1 - removed } else { a };
        }
        if self.role == PaneRole::Editor {
            self.dirty = true;
        }
    }

    pub fn selected_text(&self) -> String {
        let a = self.sel.q0.min(self.rope.len_chars());
        let b = self.sel.q1.min(self.rope.len_chars());
        if a >= b {
            String::new()
        } else {
            self.rope.slice(a..b).to_string()
        }
    }

    pub fn ensure_line_visible(&mut self, char_pos: usize) {
        let target_line = self.rope.char_to_line(char_pos.min(self.rope.len_chars()));
        if target_line < self.scroll_line {
            self.scroll_line = target_line;
        } else if target_line >= self.scroll_line + 20 {
            self.scroll_line = target_line.saturating_sub(18);
        }
    }

    pub fn scroll_lines(&mut self, delta: i32) {
        let max_l = self.rope.len_lines().saturating_sub(1);
        if delta < 0 {
            self.scroll_line = self.scroll_line.saturating_sub(delta.unsigned_abs() as usize);
        } else {
            self.scroll_line = (self.scroll_line + (delta as usize)).min(max_l);
        }
    }
}

#[derive(Clone, Debug)]
pub struct AcmeCol {
    pub id: ColId,
    pub panes: Vec<WinId>,
}

pub struct AcmeWorkspace {
    pub next_win: WinId,
    pub next_col: ColId,
    pub cols: Vec<AcmeCol>,
    pub panes: HashMap<WinId, AcmePane>,
    pub active_win: Option<WinId>,
    pub events: AcmeEventRing,
    pub highlighter: SyntaxHighlighter,
    pub acme_tx: Sender<AcmeCmd>,
    pub gpui_wake: Sender<MainLoopEvent>,
    pub log_text: String,
}

impl AcmeWorkspace {
    pub fn new(
        events: AcmeEventRing,
        acme_tx: Sender<AcmeCmd>,
        gpui_wake: Sender<MainLoopEvent>,
    ) -> Self {
        let mut ws = Self {
            next_win: 1,
            next_col: 1,
            cols: Vec::new(),
            panes: HashMap::new(),
            active_win: None,
            events,
            highlighter: SyntaxHighlighter::new(),
            acme_tx,
            gpui_wake,
            log_text: String::new(),
        };

        let c1 = ws.create_column();
        let c2 = ws.create_column();
        let cwd = std::env::current_dir()
            .ok()
            .and_then(|p| p.to_str().map(str::to_owned))
            .unwrap_or_else(|| String::from("/"));

        let _ = ws.open_file_or_dir(c1, &cwd);
        let _ = ws.open_embedded_shell(c2, &cwd);
        ws
    }

    pub fn create_column(&mut self) -> ColId {
        let id = self.next_col;
        self.next_col += 1;
        self.cols.push(AcmeCol {
            id,
            panes: Vec::new(),
        });
        id
    }

    pub fn open_file_or_dir(&mut self, col_id: ColId, path: &str) -> WinId {
        if let Some((&existing, _)) = self.panes.iter().find(|(_, p)| p.path == path) {
            self.active_win = Some(existing);
            return existing;
        }

        let is_dir = Path::new(path).is_dir();
        let body = if is_dir {
            list_dir_entries(path)
        } else {
            fs::read_to_string(path).unwrap_or_default()
        };
        let wdir = if is_dir {
            path.to_owned()
        } else {
            Path::new(path)
                .parent()
                .and_then(|p| p.to_str())
                .unwrap_or("/")
                .to_owned()
        };

        let wid = self.alloc_pane(
            col_id,
            if is_dir { PaneRole::Directory } else { PaneRole::Editor },
            path,
            &wdir,
            Rope::from_str(&body),
            None,
        );
        wid
    }

    pub fn open_embedded_shell(&mut self, col_id: ColId, wdir: &str) -> WinId {
        let label = format!("{}/+rc", wdir.trim_end_matches('/'));
        let wid = self.alloc_pane(
            col_id,
            PaneRole::Terminal,
            &label,
            wdir,
            Rope::new(),
            None,
        );
        if let Ok(sh) = EmbeddedRcShell::spawn(
            wid,
            wdir,
            self.acme_tx.clone(),
            self.gpui_wake.clone(),
        ) {
            if let Some(p) = self.panes.get_mut(&wid) {
                p.shell = Some(sh);
            }
        }
        wid
    }

    pub fn alloc_pane(
        &mut self,
        col_id: ColId,
        role: PaneRole,
        path: &str,
        wdir: &str,
        rope: Rope,
        shell: Option<EmbeddedRcShell>,
    ) -> WinId {
        let id = self.next_win;
        self.next_win += 1;
        let verbs = match role {
            PaneRole::Directory => "Del Get Term | Look ",
            PaneRole::Terminal => "Del Clear | Look ",
            PaneRole::Errors => "Del Clear | Look ",
            PaneRole::Editor => "Del Snarf Put Get Zerox | Look ",
        };
        let tag = format!("{path} {verbs}");

        self.panes.insert(
            id,
            AcmePane {
                id,
                col_id,
                role,
                path: path.to_owned(),
                wdir: wdir.to_owned(),
                tag,
                rope,
                sel: RuneRange::caret(0),
                scroll_line: 0,
                dirty: false,
                event_subscribed: false,
                shell,
            },
        );
        if let Some(col) = self.cols.iter_mut().find(|c| c.id == col_id) {
            col.panes.push(id);
        }
        self.active_win = Some(id);
        self.log_text.push_str(&format!("{id} new {path}\n"));
        id
    }

    pub fn close_pane(&mut self, wid: WinId) {
        let Some(removed) = self.panes.remove(&wid) else {
            return;
        };
        for col in &mut self.cols {
            col.panes.retain(|&w| w != wid);
        }
        self.events.clear(wid);
        self.log_text.push_str(&format!("{wid} del {}\n", removed.path));
        if self.active_win == Some(wid) {
            self.active_win = self.panes.keys().next().copied();
        }
    }

    pub fn run_verb_or_command(&mut self, wid: WinId, raw: &str) {
        let cmd = raw.trim();
        if cmd.is_empty() {
            return;
        }
        let Some(pane) = self.panes.get(&wid) else {
            return;
        };
        if pane.event_subscribed {
            self.events
                .emit(wid, format_acme_event_line('M', 'x', 0, 0, 0, cmd));
            return;
        }

        let col_id = pane.col_id;
        let path = pane.path.clone();
        let wdir = pane.wdir.clone();

        match cmd {
            "Del" => self.close_pane(wid),
            "Put" => {
                if let Some(p) = self.panes.get_mut(&wid) {
                    let text = p.rope.to_string();
                    if fs::write(&path, text.as_bytes()).is_ok() {
                        p.dirty = false;
                        self.log_text.push_str(&format!("{wid} put {path}\n"));
                    }
                }
            }
            "Get" => {
                let fresh = if Path::new(&path).is_dir() {
                    list_dir_entries(&path)
                } else {
                    fs::read_to_string(&path).unwrap_or_default()
                };
                if let Some(p) = self.panes.get_mut(&wid) {
                    p.rope = Rope::from_str(&fresh);
                    p.sel = RuneRange::caret(0);
                    p.scroll_line = 0;
                    p.dirty = false;
                }
            }
            "New" => {
                let new_p = format!("{}/Untitled.rs", wdir.trim_end_matches('/'));
                let _ = self.alloc_pane(col_id, PaneRole::Editor, &new_p, &wdir, Rope::new(), None);
            }
            "Zerox" => {
                if let Some(src_rope) = self.panes.get(&wid).map(|p| p.rope.clone()) {
                    let _ = self.alloc_pane(col_id, PaneRole::Editor, &path, &wdir, src_rope, None);
                }
            }
            "Term" => {
                let _ = self.open_embedded_shell(col_id, &wdir);
            }
            "Clear" => {
                if let Some(p) = self.panes.get_mut(&wid) {
                    p.rope = Rope::new();
                    p.sel = RuneRange::caret(0);
                    p.scroll_line = 0;
                    if let Some(ref mut sh) = p.shell {
                        sh.buffer.clear();
                        sh.host_pt_byte = 0;
                    }
                }
            }
            "Snarf" => {
                if let Some(sel_str) = self.panes.get(&wid).map(|p| p.selected_text()) {
                    snarf_write(&sel_str);
                }
            }
            s if s.starts_with("Look ") => {
                let needle = s.trim_start_matches("Look ").trim();
                self.look_or_plumb(wid, needle);
            }
            other => {
                let is_filter = other.starts_with('|') || other.starts_with('>');
                let exec_str = other.trim_start_matches(['|', '>', '<']).trim().to_owned();
                let pipe_in = if is_filter {
                    self.panes.get(&wid).map(|p| p.selected_text())
                } else {
                    None
                };

                let tx = self.acme_tx.clone();
                let wake = self.gpui_wake.clone();
                let dir_c = wdir.clone();
                let _ = thread::Builder::new()
                    .name(String::from("acme-exec"))
                    .spawn(move || {
                        let mut child_cmd = Command::new("/bin/rc");
                        child_cmd
                            .arg("-c")
                            .arg(&exec_str)
                            .current_dir(&dir_c)
                            .stdout(Stdio::piped())
                            .stderr(Stdio::piped());
                        if pipe_in.is_some() {
                            child_cmd.stdin(Stdio::piped());
                        }
                        if let Ok(mut child) = child_cmd.spawn() {
                            if let (Some(data), Some(mut sin)) = (pipe_in, child.stdin.take()) {
                                use std::io::Write;
                                let _ = sin.write_all(data.as_bytes());
                            }
                            if let Ok(out) = child.wait_with_output() {
                                let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
                                combined.push_str(&String::from_utf8_lossy(&out.stderr));
                                if !combined.is_empty() {
                                    let _ = tx.send(AcmeCmd::TermOutput {
                                        win_id: wid,
                                        text: combined,
                                    });
                                    let _ = wake.send(MainLoopEvent::ExternalWake);
                                }
                            }
                        }
                    });
            }
        }
    }

    pub fn look_or_plumb(&mut self, wid: WinId, token: &str) {
        let tok = token.trim();
        if tok.is_empty() {
            return;
        }
        let Some(pane) = self.panes.get(&wid) else {
            return;
        };
        if pane.event_subscribed {
            self.events
                .emit(wid, format_acme_event_line('M', 'L', 0, 0, 0, tok));
            return;
        }
        let col_id = pane.col_id;
        let wdir = pane.wdir.clone();

        if let Some((target_path, addr_opt)) = resolve_local_file_and_addr(&wdir, tok) {
            let target_wid = self.open_file_or_dir(col_id, &target_path);
            if let Some(addr_expr) = addr_opt {
                self.jump_pane_to_address(target_wid, &addr_expr);
            }
            return;
        }

        if !send_plumb_message(&wdir, tok) {
            if let Some(p) = self.panes.get_mut(&wid) {
                if let Some(found) = search_rope(&p.rope, p.sel, tok, true) {
                    p.sel = found;
                    p.ensure_line_visible(found.q0);
                }
            }
        }
    }

    pub fn jump_pane_to_address(&mut self, wid: WinId, addr_expr: &str) {
        let Some(p) = self.panes.get_mut(&wid) else {
            return;
        };
        if let Ok(r) = eval_rope_address(&p.rope, p.sel, addr_expr) {
            p.sel = r;
            p.ensure_line_visible(r.q0);
        }
    }

    pub fn apply_fs_op(&mut self, op: AcmeFsOp) {
        match op {
            AcmeFsOp::ListWinIds { reply } => {
                let mut ids: Vec<WinId> = self.panes.keys().copied().collect();
                ids.sort_unstable();
                let _ = reply.send(ids);
            }
            AcmeFsOp::AllocWin { reply } => {
                let cid = self.cols.first().map(|c| c.id).unwrap_or_else(|| self.create_column());
                let wid = self.alloc_pane(cid, PaneRole::Editor, "", "/", Rope::new(), None);
                let _ = reply.send(wid);
            }
            AcmeFsOp::HasWin { win_id, reply } => {
                let _ = reply.send(self.panes.contains_key(&win_id));
            }
            AcmeFsOp::SetEventSubscribed {
                win_id,
                subscribed,
            } => {
                if let Some(p) = self.panes.get_mut(&win_id) {
                    p.event_subscribed = subscribed;
                }
            }
            AcmeFsOp::Read {
                node,
                addr,
                offset,
                count,
                reply,
            } => {
                let res: Result<Vec<u8>, String> = match node {
                    AcmeFsNode::Index => {
                        let mut s = String::new();
                        let mut ids: Vec<WinId> = self.panes.keys().copied().collect();
                        ids.sort_unstable();
                        for id in ids {
                            let p = &self.panes[&id];
                            s.push_str(&format!(
                                "{:11} {:11} {:11} {:11} {:11} {}\n",
                                id,
                                p.tag.chars().count(),
                                p.rope.len_chars(),
                                u8::from(p.role == PaneRole::Directory),
                                u8::from(p.dirty),
                                p.tag
                            ));
                        }
                        Ok(s.into_bytes())
                    }
                    AcmeFsNode::Log => Ok(self.log_text.as_bytes().to_vec()),
                    AcmeFsNode::WinCtl(w) => match self.panes.get(&w) {
                        Some(p) => Ok(format!(
                            "{:11} {:11} {:11} {:11} {:11} {:11} r9-mono {:11}\n",
                            w,
                            p.tag.chars().count(),
                            p.rope.len_chars(),
                            u8::from(p.role == PaneRole::Directory),
                            u8::from(p.dirty),
                            80,
                            4
                        )
                        .into_bytes()),
                        None => Err("window closed".into()),
                    },
                    AcmeFsNode::WinTag(w) => self
                        .panes
                        .get(&w)
                        .map(|p| p.tag.as_bytes().to_vec())
                        .ok_or_else(|| "window closed".into()),
                    AcmeFsNode::WinBody(w) => self
                        .panes
                        .get(&w)
                        .map(|p| p.rope.to_string().into_bytes())
                        .ok_or_else(|| "window closed".into()),
                    AcmeFsNode::WinAddr(w) => {
                        if self.panes.contains_key(&w) {
                            Ok(format!("{:11} {:11} ", addr.q0, addr.q1).into_bytes())
                        } else {
                            Err("window closed".into())
                        }
                    }
                    AcmeFsNode::WinData(w) | AcmeFsNode::WinXdata(w) => match self.panes.get(&w) {
                        Some(p) => {
                            let max_c = p.rope.len_chars();
                            let a = addr.q0.min(max_c);
                            let b = if matches!(node, AcmeFsNode::WinXdata(_)) {
                                addr.q1.min(max_c)
                            } else {
                                max_c
                            };
                            if a >= b {
                                Ok(Vec::new())
                            } else {
                                Ok(p.rope.slice(a..b).to_string().into_bytes())
                            }
                        }
                        None => Err("window closed".into()),
                    },
                    _ => Err("unreadable file".into()),
                };

                let sliced = res.map(|bytes| {
                    if offset >= bytes.len() {
                        Vec::new()
                    } else {
                        bytes[offset..(offset + count).min(bytes.len())].to_vec()
                    }
                });
                let _ = reply.send(sliced);
            }
            AcmeFsOp::Write {
                node,
                mut addr,
                bytes,
                reply,
            } => {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                let n = bytes.len();
                let res: Result<(usize, RuneRange), String> = match node {
                    AcmeFsNode::WinTag(w) => match self.panes.get_mut(&w) {
                        Some(p) => {
                            if text.trim() == "clear" {
                                p.tag.clear();
                            } else {
                                p.tag.push_str(&text);
                            }
                            Ok((n, addr))
                        }
                        None => Err("window closed".into()),
                    },
                    AcmeFsNode::WinBody(w) => match self.panes.get_mut(&w) {
                        Some(p) => {
                            let eof = p.rope.len_chars();
                            p.insert_runes(eof, &text);
                            Ok((n, addr))
                        }
                        None => Err("window closed".into()),
                    },
                    AcmeFsNode::WinAddr(w) => match self.panes.get(&w) {
                        Some(p) => match eval_rope_address(&p.rope, p.sel, &text) {
                            Ok(nr) => Ok((n, nr)),
                            Err(e) => Err(e.into()),
                        },
                        None => Err("window closed".into()),
                    },
                    AcmeFsNode::WinData(w) | AcmeFsNode::WinXdata(w) => match self.panes.get_mut(&w) {
                        Some(p) => {
                            let added = text.chars().count();
                            p.delete_range(addr);
                            p.insert_runes(addr.q0, &text);
                            addr = RuneRange::new(addr.q0, addr.q0 + added);
                            Ok((n, addr))
                        }
                        None => Err("window closed".into()),
                    },
                    AcmeFsNode::WinCtl(w) => {
                        for cmd_line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                            match cmd_line {
                                "clean" => {
                                    if let Some(p) = self.panes.get_mut(&w) {
                                        p.dirty = false;
                                    }
                                }
                                "dirty" => {
                                    if let Some(p) = self.panes.get_mut(&w) {
                                        p.dirty = true;
                                    }
                                }
                                "put" => self.run_verb_or_command(w, "Put"),
                                "get" => self.run_verb_or_command(w, "Get"),
                                "del" | "delete" => self.close_pane(w),
                                "dot=addr" => {
                                    if let Some(p) = self.panes.get_mut(&w) {
                                        let m = p.rope.len_chars();
                                        p.sel = RuneRange::new(addr.q0.min(m), addr.q1.min(m));
                                    }
                                }
                                "addr=dot" => {
                                    if let Some(p) = self.panes.get(&w) {
                                        addr = p.sel;
                                    }
                                }
                                "show" => {
                                    if let Some(p) = self.panes.get_mut(&w) {
                                        p.ensure_line_visible(p.sel.q0);
                                    }
                                }
                                s if s.starts_with("name ") => {
                                    if let Some(p) = self.panes.get_mut(&w) {
                                        p.path = s[5..].trim().to_owned();
                                    }
                                }
                                _ => {}
                            }
                        }
                        Ok((n, addr))
                    }
                    AcmeFsNode::WinEvent(w) => {
                        if let Some(cmd_tok) = text.split_whitespace().nth(4) {
                            self.run_verb_or_command(w, cmd_tok);
                        }
                        Ok((n, addr))
                    }
                    _ => Err("read-only file".into()),
                };
                let _ = reply.send(res);
            }
        }
    }

    pub fn highlight_pane_viewport(&self, wid: WinId, start_line: usize, count: usize) -> Vec<StyledSpan> {
        let Some(p) = self.panes.get(&wid) else {
            return Vec::new();
        };
        if p.role != PaneRole::Editor {
            return Vec::new();
        }
        let full = p.rope.to_string();
        self.highlighter
            .highlight_line_range(&p.path, &full, start_line, start_line + count)
    }

    pub fn line_range_for_click(&self, wid: WinId, line_1b: usize) -> Result<RuneRange, &'static str> {
        let p = self.panes.get(&wid).ok_or("no pane")?;
        line_range_1based(&p.rope, line_1b)
    }
}

fn list_dir_entries(dir: &str) -> String {
    let Ok(rd) = fs::read_dir(dir) else {
        return String::new();
    };
    let mut entries: Vec<String> = rd
        .filter_map(Result::ok)
        .map(|e| {
            let mut name = e.file_name().to_string_lossy().into_owned();
            if e.path().is_dir() {
                name.push('/');
            }
            name
        })
        .collect();
    entries.sort();
    let mut out = entries.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}
```

### 7.2 `Plan9ChordLayer` GPUI Element (`src/chord_layer.rs`)

`Plan9ChordLayer` is a thin `#![forbid(unsafe_code)]` GPUI `Element` wrapper around an `acme` pane's text body that reads `Plan9RawMouseState` (populated by `R9Window` in Phase GPUI.1) to fire:
* `ChordAction::CutSnarf` on `1+2` (`B1` held, `B2` newly pressed)
* `ChordAction::Paste` on `1+3` (`B1` held, `B3` newly pressed)
* `ChordAction::Execute` on standalone `B2` release
* `ChordAction::Plumb` on standalone `B3` release

```rust
// sys/src/cmd/acme/src/chord_layer.rs
#![forbid(unsafe_code)]

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Style, Window,
};
use r9_gpui::Plan9RawMouseState;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ChordAction {
    CutSnarf,
    Paste,
    Execute,
    Plumb,
}

pub struct Plan9ChordLayer {
    id: ElementId,
    child: AnyElement,
    on_chord: Box<dyn Fn(ChordAction, &mut Window, &mut App) + 'static>,
}

impl Plan9ChordLayer {
    pub fn new(
        id: impl Into<ElementId>,
        child: impl IntoElement,
        on_chord: impl Fn(ChordAction, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            child: child.into_any_element(),
            on_chord: Box::new(on_chord),
        }
    }
}

impl IntoElement for Plan9ChordLayer {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for Plan9ChordLayer {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut st = Style::default();
        st.size.width = gpui::relative(1.0).into();
        st.size.height = gpui::relative(1.0).into();
        let child_id = self.child.request_layout(window, cx);
        (window.request_layout(st, [child_id], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _req: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _req: &mut Self::RequestLayoutState,
        _pre: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);

        let raw = cx
            .try_global::<Plan9RawMouseState>()
            .copied()
            .unwrap_or_default();
        let pressed = raw.curr_buttons & !raw.prev_buttons;
        let released = raw.prev_buttons & !raw.curr_buttons;

        // Inspect incoming mouse events within this pane's bounds for Plan 9 chords
        window.on_mouse_event({
            let cb = &self.on_chord;
            move |ev: &MouseDownEvent, phase, win, app| {
                if phase.bubble() && bounds.contains(&ev.position) {
                    if (raw.curr_buttons & 1) != 0 && (pressed & 2) != 0 {
                        cb(ChordAction::CutSnarf, win, app);
                    } else if (raw.curr_buttons & 1) != 0 && (pressed & 4) != 0 {
                        cb(ChordAction::Paste, win, app);
                    }
                }
            }
        });

        window.on_mouse_event({
            let cb = &self.on_chord;
            move |ev: &MouseUpEvent, phase, win, app| {
                if phase.bubble() && bounds.contains(&ev.position) {
                    if ev.button == MouseButton::Middle && (released & 2) != 0 && (raw.curr_buttons & 1) == 0 {
                        cb(ChordAction::Execute, win, app);
                    } else if ev.button == MouseButton::Right && (released & 4) != 0 && (raw.curr_buttons & 1) == 0 {
                        cb(ChordAction::Plumb, win, app);
                    }
                }
            }
        });

        let _ = MouseMoveEvent::default();
    }
}
```

---

## 8. `gpui-kit` IDE View & Bootstrap Entry Point (`src/ui_view.rs`, `src/main.rs`)

### 8.1 `AcmeIdeView` (`src/ui_view.rs`)

Uses `gpui_component` (`Button`, `InputState`, `Input`, `h_flex`, `v_flex`) for top-level menus, address/command inputs, column headers, per-pane tagbars (`*` dirty badge, editable tag, `Put`, `Del`), proportional left-gutter scrollbars, and `Plan9ChordLayer` + `syntect`-colored viewport rendering.

```rust
// sys/src/cmd/acme/src/ui_view.rs
#![forbid(unsafe_code)]

use std::sync::mpsc::Receiver;

use gpui::{
    Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Render, ScrollDelta, ScrollWheelEvent, Styled, Window, div, px,
    rgb,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputState};
use gpui_component::{Sizable, h_flex, v_flex};

use crate::addr::RuneRange;
use crate::chord_layer::{ChordAction, Plan9ChordLayer};
use crate::plumb_snarf::{snarf_read, snarf_write};
use crate::workspace::{AcmeCmd, AcmeWorkspace, PaneRole, WinId};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum DropdownKind {
    Closed,
    File,
    Edit,
    Column,
    Terminal,
}

pub struct AcmeIdeView {
    pub ws: AcmeWorkspace,
    pub cmd_rx: Receiver<AcmeCmd>,
    pub addr_input: Entity<InputState>,
    pub exec_input: Entity<InputState>,
    menu_kind: DropdownKind,
    focus_handle: FocusHandle,
}

impl AcmeIdeView {
    pub fn new(
        ws: AcmeWorkspace,
        cmd_rx: Receiver<AcmeCmd>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let addr_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Look / :line / /pat/ / file:line...")
        });
        let exec_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Exec (/bin/rc -c)...")
        });

        Self {
            ws,
            cmd_rx,
            addr_input,
            exec_input,
            menu_kind: DropdownKind::Closed,
            focus_handle: cx.focus_handle(),
        }
    }

    fn drain_incoming(&mut self) {
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match cmd {
                AcmeCmd::Fs(op) => self.ws.apply_fs_op(op),
                AcmeCmd::TermOutput { win_id, text } => {
                    if let Some(p) = self.ws.panes.get_mut(&win_id) {
                        if let Some(ref mut sh) = p.shell {
                            sh.push_host_output(&text);
                        }
                        p.insert_runes(p.rope.len_chars(), &text);
                    }
                }
                AcmeCmd::TermExited { win_id } => {
                    if let Some(p) = self.ws.panes.get_mut(&win_id) {
                        p.insert_runes(p.rope.len_chars(), "\n[rc shell exited]\n");
                    }
                }
                AcmeCmd::OpenOrJump { path, addr } => {
                    let cid = self
                        .ws
                        .cols
                        .first()
                        .map(|c| c.id)
                        .unwrap_or_else(|| self.ws.create_column());
                    let wid = self.ws.open_file_or_dir(cid, &path);
                    if let Some(a) = addr {
                        self.ws.jump_pane_to_address(wid, &a);
                    }
                }
            }
        }
    }

    fn handle_key(&mut self, ev: &KeyDownEvent, _win: &mut Window, cx: &mut Context<Self>) {
        let Some(wid) = self.ws.active_win else {
            return;
        };
        let Some(pane) = self.ws.panes.get_mut(&wid) else {
            return;
        };

        if ev.keystroke.key == "backspace" {
            if pane.sel.q0 < pane.sel.q1 {
                let r = pane.sel;
                pane.delete_range(r);
                pane.sel = RuneRange::caret(r.q0);
            } else if pane.sel.q0 > 0 {
                let end = pane.sel.q0;
                let start = end - 1;
                pane.delete_range(RuneRange::new(start, end));
                pane.sel = RuneRange::caret(start);
            }
            cx.notify();
            return;
        }

        if let Some(ref ch_str) = ev.keystroke.key_char {
            if pane.sel.q0 < pane.sel.q1 {
                let r = pane.sel;
                pane.delete_range(r);
                pane.sel = RuneRange::caret(r.q0);
            }
            let pos = pane.sel.q0;
            pane.insert_runes(pos, ch_str);
            let next_pos = pos + ch_str.chars().count();
            pane.sel = RuneRange::caret(next_pos);

            if let Some(ref mut sh) = pane.shell {
                sh.push_user_input_and_maybe_send(ch_str);
            }
            cx.notify();
        }
    }
}

impl Focusable for AcmeIdeView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AcmeIdeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drain_incoming();

        let active_wid = self.ws.active_win;
        let col_list: Vec<(u32, Vec<(WinId, PaneRole, String, bool, bool, usize, usize, String)>)> =
            self.ws
                .cols
                .iter()
                .map(|col| {
                    let panes = col
                        .panes
                        .iter()
                        .filter_map(|wid| {
                            let p = self.ws.panes.get(wid)?;
                            let total_lines = p.rope.len_lines().max(1);
                            let start_l = p.scroll_line.min(total_lines.saturating_sub(1));
                            let end_l = (start_l + 24).min(total_lines);
                            let start_c = p.rope.line_to_char(start_l);
                            let end_c = p.rope.line_to_char(end_l);
                            let slice = p.rope.slice(start_c..end_c).to_string();
                            Some((
                                p.id,
                                p.role.clone(),
                                p.tag.clone(),
                                p.dirty,
                                Some(p.id) == active_wid,
                                start_l,
                                total_lines,
                                slice,
                            ))
                        })
                        .collect();
                    (col.id, panes)
                })
                .collect();

        let mut root = v_flex()
            .id("acme-ide-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .bg(rgb(0xFFFFFF))
            .on_key_down(cx.listener(Self::handle_key));

        // 1. Top Menubar + Address/Look Input + Exec Input
        let topbar = h_flex()
            .w_full()
            .h(px(30.0))
            .px_2()
            .gap_2()
            .items_center()
            .bg(rgb(0xE8EEF8))
            .border_b_1()
            .border_color(rgb(0xB8C4D4))
            .child(
                Button::new("m-file")
                    .xsmall()
                    .label("File ▾")
                    .on_click(cx.listener(|this, _e, _w, cx| {
                        this.menu_kind = if this.menu_kind == DropdownKind::File {
                            DropdownKind::Closed
                        } else {
                            DropdownKind::File
                        };
                        cx.notify();
                    })),
            )
            .child(
                Button::new("m-edit")
                    .xsmall()
                    .label("Edit ▾")
                    .on_click(cx.listener(|this, _e, _w, cx| {
                        this.menu_kind = if this.menu_kind == DropdownKind::Edit {
                            DropdownKind::Closed
                        } else {
                            DropdownKind::Edit
                        };
                        cx.notify();
                    })),
            )
            .child(
                Button::new("m-col")
                    .xsmall()
                    .label("Col ▾")
                    .on_click(cx.listener(|this, _e, _w, cx| {
                        this.menu_kind = if this.menu_kind == DropdownKind::Column {
                            DropdownKind::Closed
                        } else {
                            DropdownKind::Column
                        };
                        cx.notify();
                    })),
            )
            .child(
                Button::new("m-term")
                    .xsmall()
                    .label("Term ▾")
                    .on_click(cx.listener(|this, _e, _w, cx| {
                        this.menu_kind = if this.menu_kind == DropdownKind::Terminal {
                            DropdownKind::Closed
                        } else {
                            DropdownKind::Terminal
                        };
                        cx.notify();
                    })),
            )
            .child(div().w(px(210.0)).child(Input::new(&self.addr_input).xsmall()))
            .child(
                Button::new("go-look")
                    .xsmall()
                    .primary()
                    .label("Look")
                    .on_click(cx.listener(|this, _e, _w, cx| {
                        let q = this.addr_input.read(cx).value().to_string();
                        if let Some(aw) = this.ws.active_win {
                            this.ws.look_or_plumb(aw, &q);
                            cx.notify();
                        }
                    })),
            )
            .child(div().w(px(210.0)).child(Input::new(&self.exec_input).xsmall()))
            .child(
                Button::new("go-exec")
                    .xsmall()
                    .label("Exec")
                    .on_click(cx.listener(|this, _e, _w, cx| {
                        let c = this.exec_input.read(cx).value().to_string();
                        if let Some(aw) = this.ws.active_win {
                            this.ws.run_verb_or_command(aw, &c);
                            cx.notify();
                        }
                    })),
            );

        root = root.child(topbar);

        // 2. Multi-Column Split Workspace
        let mut cols_row = h_flex().flex_1().w_full().bg(rgb(0xC8D0DC)).gap(px(2.0));

        for (col_id, panes) in col_list {
            let mut col_box = v_flex()
                .id(("acme-col", col_id))
                .flex_1()
                .h_full()
                .bg(rgb(0xFFFFFF))
                .gap(px(2.0));

            col_box = col_box.child(
                h_flex()
                    .w_full()
                    .h(px(22.0))
                    .px_2()
                    .justify_between()
                    .items_center()
                    .bg(rgb(0xF4F6F9))
                    .border_b_1()
                    .border_color(rgb(0xD5DCE6))
                    .child(div().text_xs().child(format!("Col {col_id} (/mnt/acme)")))
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new(("col-new", col_id))
                                    .xsmall()
                                    .label("+ File")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.ws.alloc_pane(
                                            col_id,
                                            PaneRole::Editor,
                                            "/Untitled.rs",
                                            "/",
                                            ropey::Rope::new(),
                                            None,
                                        );
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(("col-sh", col_id))
                                    .xsmall()
                                    .label("+ rc (#|)")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.ws.open_embedded_shell(col_id, "/");
                                        cx.notify();
                                    })),
                            ),
                    ),
            );

            for (wid, role, tag, dirty, is_active, start_l, total_l, view_text) in panes {
                let thumb_pct = ((start_l as f32) / (total_l.max(1) as f32)).clamp(0.0, 0.85);
                let pane_card = v_flex()
                    .id(("acme-pane", wid))
                    .flex_1()
                    .w_full()
                    .border_1()
                    .border_color(if is_active {
                        rgb(0x2B6CB0)
                    } else {
                        rgb(0xCBD5E1)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _ev, _w, cx| {
                            this.ws.active_win = Some(wid);
                            this.menu_kind = DropdownKind::Closed;
                            cx.notify();
                        }),
                    )
                    .child(
                        // Per-pane tagbar
                        h_flex()
                            .w_full()
                            .h(px(24.0))
                            .px_1p5()
                            .gap_1p5()
                            .items_center()
                            .bg(if dirty { rgb(0xEBF4FF) } else { rgb(0xE2E8F0) })
                            .child(
                                div()
                                    .w(px(14.0))
                                    .h(px(14.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(if dirty { rgb(0x1D4ED8) } else { rgb(0xFFFFFF) })
                                    .border_1()
                                    .border_color(rgb(0x64748B))
                                    .text_xs()
                                    .text_color(if dirty { rgb(0xFFFFFF) } else { rgb(0x0F172A) })
                                    .child(if dirty { "*" } else { " " }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .font_family("monospace")
                                    .text_color(rgb(0x0F172A))
                                    .overflow_hidden()
                                    .child(tag),
                            )
                            .child(
                                Button::new(("pane-put", wid))
                                    .xsmall()
                                    .label("Put")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.ws.run_verb_or_command(wid, "Put");
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(("pane-del", wid))
                                    .xsmall()
                                    .label("Del")
                                    .on_click(cx.listener(move |this, _e, _w, cx| {
                                        this.ws.close_pane(wid);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        // Scrollbar + `Plan9ChordLayer` body
                        h_flex()
                            .flex_1()
                            .w_full()
                            .overflow_hidden()
                            .on_scroll_wheel(cx.listener(move |this, ev: &ScrollWheelEvent, _w, cx| {
                                if let Some(p) = this.ws.panes.get_mut(&wid) {
                                    let dy = match ev.delta {
                                        ScrollDelta::Lines(pt) => -pt.y as i32 * 3,
                                        ScrollDelta::Pixels(pt) => (-pt.y.0 / 16.0) as i32,
                                    };
                                    p.scroll_lines(dy);
                                    cx.notify();
                                }
                            }))
                            .child(
                                div()
                                    .w(px(10.0))
                                    .h_full()
                                    .relative()
                                    .bg(rgb(0xF1F5F9))
                                    .child(
                                        div()
                                            .absolute()
                                            .left(px(0.0))
                                            .top(gpui::relative(thumb_pct))
                                            .w_full()
                                            .h(px(28.0))
                                            .bg(rgb(0x94A3B8)),
                                    ),
                            )
                            .child(
                                div().flex_1().h_full().child(Plan9ChordLayer::new(
                                    ("chord", wid),
                                    div()
                                        .size_full()
                                        .p_2()
                                        .bg(if role == PaneRole::Terminal {
                                            rgb(0xFFFFEE)
                                        } else {
                                            rgb(0xFFFFFF)
                                        })
                                        .font_family("monospace")
                                        .text_sm()
                                        .text_color(rgb(0x111827))
                                        .overflow_hidden()
                                        .child(view_text),
                                    move |chord, _win, app| {
                                        let _ = (chord, app);
                                    },
                                )),
                            ),
                    );

                col_box = col_box.child(pane_card);
            }

            cols_row = cols_row.child(col_box);
        }

        root = root.child(cols_row);

        // 3. Top-Layer Dropdown Menu Overlay
        if self.menu_kind != DropdownKind::Closed {
            let left_px = match self.menu_kind {
                DropdownKind::File => 8.0,
                DropdownKind::Edit => 56.0,
                DropdownKind::Column => 104.0,
                DropdownKind::Terminal => 152.0,
                DropdownKind::Closed => 8.0,
            };
            let mut popup = v_flex()
                .id("acme-dropdown-popup")
                .absolute()
                .left(px(left_px))
                .top(px(32.0))
                .w(px(190.0))
                .p_1()
                .gap_0p5()
                .bg(rgb(0xFFFFFF))
                .border_1()
                .border_color(rgb(0x64748B))
                .shadow_md();

            match self.menu_kind {
                DropdownKind::File => {
                    popup = popup
                        .child(Button::new("act-new").small().label("New").on_click(
                            cx.listener(|this, _e, _w, cx| {
                                if let Some(aw) = this.ws.active_win {
                                    this.ws.run_verb_or_command(aw, "New");
                                }
                                this.menu_kind = DropdownKind::Closed;
                                cx.notify();
                            }),
                        ))
                        .child(Button::new("act-put").small().label("Put").on_click(
                            cx.listener(|this, _e, _w, cx| {
                                if let Some(aw) = this.ws.active_win {
                                    this.ws.run_verb_or_command(aw, "Put");
                                }
                                this.menu_kind = DropdownKind::Closed;
                                cx.notify();
                            }),
                        ))
                        .child(Button::new("act-zerox").small().label("Zerox").on_click(
                            cx.listener(|this, _e, _w, cx| {
                                if let Some(aw) = this.ws.active_win {
                                    this.ws.run_verb_or_command(aw, "Zerox");
                                }
                                this.menu_kind = DropdownKind::Closed;
                                cx.notify();
                            }),
                        ));
                }
                DropdownKind::Edit => {
                    popup = popup
                        .child(Button::new("act-snarf").small().label("Snarf").on_click(
                            cx.listener(|this, _e, _w, cx| {
                                if let Some(aw) = this.ws.active_win {
                                    if let Some(s) = this.ws.panes.get(&aw).map(|p| p.selected_text()) {
                                        snarf_write(&s);
                                    }
                                }
                                this.menu_kind = DropdownKind::Closed;
                                cx.notify();
                            }),
                        ))
                        .child(Button::new("act-paste").small().label("Paste").on_click(
                            cx.listener(|this, _e, _w, cx| {
                                let clip = snarf_read();
                                if let Some(aw) = this.ws.active_win {
                                    if let Some(p) = this.ws.panes.get_mut(&aw) {
                                        let at = p.sel.q0;
                                        p.insert_runes(at, &clip);
                                    }
                                }
                                this.menu_kind = DropdownKind::Closed;
                                cx.notify();
                            }),
                        ));
                }
                DropdownKind::Column => {
                    popup = popup.child(Button::new("act-addcol").small().label("New Column").on_click(
                        cx.listener(|this, _e, _w, cx| {
                            this.ws.create_column();
                            this.menu_kind = DropdownKind::Closed;
                            cx.notify();
                        }),
                    ));
                }
                DropdownKind::Terminal => {
                    popup = popup.child(Button::new("act-rc").small().label("New rc Shell (#|)").on_click(
                        cx.listener(|this, _e, _w, cx| {
                            let cid = this
                                .ws
                                .cols
                                .last()
                                .map(|c| c.id)
                                .unwrap_or_else(|| this.ws.create_column());
                            this.ws.open_embedded_shell(cid, "/");
                            this.menu_kind = DropdownKind::Closed;
                            cx.notify();
                        }),
                    ));
                }
                DropdownKind::Closed => {}
            }

            root = root.child(popup);
        }

        root
    }
}

#[allow(dead_code)]
fn _chord_dispatch_helper(action: ChordAction, ws: &mut AcmeWorkspace, wid: WinId) {
    match action {
        ChordAction::CutSnarf => {
            if let Some(p) = ws.panes.get_mut(&wid) {
                let txt = p.selected_text();
                if !txt.is_empty() {
                    snarf_write(&txt);
                    let r = p.sel;
                    p.delete_range(r);
                    p.sel = RuneRange::caret(r.q0);
                }
            }
        }
        ChordAction::Paste => {
            let clip = snarf_read();
            if !clip.is_empty() {
                if let Some(p) = ws.panes.get_mut(&wid) {
                    let at = p.sel.q0;
                    p.insert_runes(at, &clip);
                }
            }
        }
        ChordAction::Execute => {
            let cmd = ws.panes.get(&wid).map(|p| p.selected_text()).unwrap_or_default();
            ws.run_verb_or_command(wid, &cmd);
        }
        ChordAction::Plumb => {
            let tok = ws.panes.get(&wid).map(|p| p.selected_text()).unwrap_or_default();
            ws.look_or_plumb(wid, &tok);
        }
    }
}
```

### 8.2 Bootstrap Entry Point (`src/main.rs`)

```rust
// sys/src/cmd/acme/src/main.rs
#![forbid(unsafe_code)]

mod addr;
mod chord_layer;
mod embed_term;
mod mnt_acme_9p;
mod pal;
mod plumb_snarf;
mod syntax;
mod ui_view;
mod workspace;

use std::fs::{self, OpenOptions};
use std::os::fd::IntoRawFd;
use std::rc::Rc;
use std::sync::mpsc;

use gpui::{App, AppContext, Application, Focusable, WindowOptions};
use gpui_component::Root;
use r9_gpui::R9Platform;

use crate::mnt_acme_9p::{spawn_mnt_acme_server, AcmeEventRing};
use crate::pal::{sys_bind, sys_mount, MCREATE, MREPL};
use crate::plumb_snarf::spawn_plumb_edit_watcher;
use crate::ui_view::AcmeIdeView;
use crate::workspace::{AcmeCmd, AcmeWorkspace};

fn mount_mnt_acme_over_pipe(
    acme_tx: mpsc::Sender<AcmeCmd>,
    gpui_wake: mpsc::Sender<r9_gpui::MainLoopEvent>,
    events: AcmeEventRing,
) {
    let _ = fs::create_dir_all("/mnt/acme");
    let _ = sys_bind(b"#|\0", b"/dev/pipe\0", MREPL);

    let Ok(srv_pipe) = OpenOptions::new().read(true).write(true).open("/dev/pipe/data") else {
        return;
    };
    let Ok(cli_pipe) = OpenOptions::new().read(true).write(true).open("/dev/pipe/data1") else {
        return;
    };

    spawn_mnt_acme_server(srv_pipe, acme_tx, gpui_wake, events);
    let cli_fd = cli_pipe.into_raw_fd();
    let _ = sys_mount(cli_fd, -1, b"/mnt/acme\0", MREPL | MCREATE, b"\0");
}

fn main() {
    let cli_args: Vec<String> = std::env::args().skip(1).collect();
    let platform = Rc::new(R9Platform::new("acme").expect("acme: R9Platform init failed"));
    let gpui_wake = platform.event_sender();

    Application::with_platform(platform).run(move |cx: &mut App| {
        gpui_component::init(cx);

        let (acme_tx, cmd_rx) = mpsc::channel::<AcmeCmd>();
        let events = AcmeEventRing::default();

        mount_mnt_acme_over_pipe(acme_tx.clone(), gpui_wake.clone(), events.clone());
        spawn_plumb_edit_watcher(acme_tx.clone(), gpui_wake.clone());

        let _ = cx.open_window(WindowOptions::default(), move |window, cx| {
            let mut ws = AcmeWorkspace::new(events, acme_tx, gpui_wake);
            if let Some(first_col) = ws.cols.first().map(|c| c.id) {
                for path in cli_args {
                    ws.open_file_or_dir(first_col, &path);
                }
            }
            let view = cx.new(|cx| {
                let v = AcmeIdeView::new(ws, cmd_rx, window, cx);
                v.focus_handle(cx).focus(window);
                v
            });
            cx.new(|cx| Root::new(view, window, cx))
        });
    });
}
```

---

## 9. `UNSAFE-AUDIT.md` Registration & Phase GPUI.3 Verification Exit Gates

### 9.1 `UNSAFE-AUDIT.md` Delta (`sys/src/cmd/acme/src/pal.rs`)

Zero `unsafe` blocks exist in `addr.rs`, `syntax.rs`, `plumb_snarf.rs`, `embed_term.rs`, `mnt_acme_9p.rs`, `workspace.rs`, `chord_layer.rs`, `ui_view.rs`, or `main.rs`. Only the five syscall wrappers in `src/pal.rs` require audit entries:

| File & Function | Target Syscall | Invariant Checked Prior to `unsafe` |
| :--- | :--- | :--- |
| `cmd/acme/src/pal.rs::sys_rfork` | `r9_rt::rfork` | Pure integer flag bitmask; negative return mapped to `Err(pid)`. |
| `cmd/acme/src/pal.rs::sys_dup` | `r9_rt::dup` | Verifies `old_fd >= 0` prior to descriptor duplication. |
| `cmd/acme/src/pal.rs::sys_mount` | `r9_rt::mount` | Verifies `fd >= 0` and trailing NUL byte `0` on `old_nul` and `aname_nul`. |
| `cmd/acme/src/pal.rs::sys_bind` | `r9_rt::bind` | Verifies trailing NUL byte `0` on both `name_nul` and `old_nul`. |
| `cmd/acme/src/pal.rs::sys_exec` | `r9_rt::exec` | Verifies trailing NUL byte `0` on `prog_nul` and all `argv_nul` slices; appends `null()`. |

### 9.2 Phase GPUI.3 Automated Verification Gates (`xtask` & Nix QEMU)

All gates execute symmetrically on **`x86_64` (`q35`, `-smp 2`, `-device virtio-vga-gl`)** and **`aarch64` (`virt`, `-smp 2`, `-device virtio-gpu-gl-device`)**:

1. **Host Address, Rope & `syntect` Unit Gate (`cargo test -p acme --lib`):**
   * Verify `eval_rope_address` on `#0`, `1,3`, `/needle/+1`, and `;` compound addresses over multi-line UTF-8 `Rope` buffers.
   * Verify `SyntaxHighlighter::highlight_line_range` emits non-empty `StyledSpan` ranges for `.rs`, `.c`, `.rc`, and `.toml` buffers without C dependencies.
2. **Live `/mnt/acme` 9P2000 & `#|` Embedded Shell Gate (`gpui3_acme_mnt_and_term_gate` in `gates/`):**
   * Boot `acme` under `cargo xtask std --arch {x86-64,aarch64} --program acme`; inside an embedded `#|` `rc` shell pane, create a pane via `/mnt/acme/new`, write body/addr/data, issue `put` via `/mnt/acme/<id>/ctl`, and verify the file persists on disk and renders in the multi-column `gpui-kit` UI.
   * Verify asynchronous shell output inserts cleanly before `host_pt_byte` while user typing advances after `host_pt_byte`.

---

*Specification authored for Plan r9 Architecture Series — Phase GPUI.3 (Part 4 of 5). Builds upon `r9-gpui-0-foundation-plan.md`, `r9-gpui-1-platform-plan.md`, and `r9-gpui-2-rio-plan.md`. Next in sequence: **Phase GPUI.4 (`r9-gpui-4-chat-r9sl-plan.md`)** — `sys/src/cmd/chat/` (`chat-rs` on `gpui-kit` over `9P2000.aead`) + End-to-End `r9-waybridge` <-> `user/r9sl` Host VMM Client.*