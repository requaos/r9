# Phase GPUI.2: `sys/src/cmd/rio/` — GPUI Window Manager, `/dev/wsys` 9P2000 Multiplexer & `#G` Venus Compositor
## Complete Crate Scaffolding, Zero-Copy External `gpu_res_id` Texture Sampling & `gpui-kit` Desktop Chrome (Part 3 of 5 in the `r9-gpui` Series)

---

## 1. Executive Scope & Architectural Position

Building directly upon **Phase GPUI.0 (`r9-gpui-0-foundation-plan.md`)** and **Phase GPUI.1 (`r9-gpui-1-platform-plan.md`)**, **Phase GPUI.2** constructs **`sys/src/cmd/rio/`**: Plan r9's pure-Rust window manager, synthetic `/dev/wsys` 9P2000 file server, and `#G` VirtIO-GPU Venus desktop compositor powered by **GPUI + `gpui-kit`**.

In classic Bell Labs Plan 9, `rio` acts as a virtualizing file server: every client application runs inside a private `rfork(RFNAMEG)` namespace where `/dev/mouse`, `/dev/cons`, `/dev/consctl`, `/dev/wctl`, `/dev/label`, `/dev/winid`, and `/dev/snarf` are served dynamically by `rio` from `/dev/wsys/<win_id>`. Rebuilding `rio` as the root `r9-gpui` client preserves 100% of that synthetic-filesystem contract while taking full advantage of GPUI's GPU `Scene` pipeline and `gpui-kit`'s desktop widgets:

1. **Unified `#G` Venus `Scene` Desktop Compositing (< 0.2 ms Zero-Copy VRAM Blits):**
   Every client window—whether a native `r9-gpui` application (`acme`, `chat-rs`), a legacy 2D `/dev/draw` utility, or a seamless per-window **Linux Wayland guest application (`r9SL` / `r9-waybridge`)**—publishes its offscreen `#G` VirtIO-GPU Venus render target via `/dev/wsys/<id>/wctl` (`bind-gpu <gpu_res_id> <width> <height> [damage]`). `rio` binds each window's `gpu_res_id` directly as an external Venus texture inside its GPUI `Scene` (`VenusSurfaceElement`), rendering SDF drop shadows, rounded or classic 4px teal Plan 9 borders, titlebars, floating `gpui-component` menus, and live 3D client surfaces in a **single `#G` dynamic-rendering pass** with zero guest-RAM pixel readbacks.
2. **Authentic Plan 9 Ergonomics + `gpui-kit` Desktop Polish:**
   * **Classic Button-3 Desktop Menu & Rubber-Band Sweep:** Right-clicking (`MouseButton::Right`) on the desktop background opens the floating `rio` window-management menu (`New`, `Resize`, `Move`, `Delete`, `Hide`, plus unhiding minimized windows), while Button-3 drag sweeps live translucent teal selection rectangles (`SweepNew` / `SweepResize`).
   * **Top `gpui-kit` Workspace Bar & Window Switcher:** A crisp 28px top bar built with `gpui_component::button::Button` and `Popover`/`DropdownMenu` provides one-click `New rc`, `acme`, and `chat-rs` launchers, focus/hidden pills (badging Linux Wayland windows with `[r9SL #G]`), and mesh node status (`/env/sysname` & `/dev/snarfversion`).
   * **Built-In Virtualized `rio` Terminal (`New`):** Sweeping a `New` window spawns `/bin/rc -i` in a private namespace (`MBEFORE` binding `/dev/wsys/<id>` onto `/dev`) wired over `#|` kernel pipes into a GPU-accelerated `RioTerminalView` supporting Plan 9 `Esc` **Hold Mode** (royal-blue `#0044AA` border), `1+2`/`1+3` `/dev/snarf` mouse chords, and PageUp/wheel scrollback.
3. **Non-Blocking Multi-Threaded `/dev/wsys` 9P2000 Server:**
   Served over `#|` and posted to `/srv/rio`, `wsys9p.rs` parks blocking client `Tread` calls on `/dev/wsys/<id>/mouse` and `/dev/wsys/<id>/cons` on per-window `parking_lot::Condvar` queues so idle background windows never block `wctl` `bind-gpu` commits or stall `rio`'s 60–120 FPS GPUI render loop.

```text
====================================================================================================
                   PHASE GPUI.2 RIO COMPOSITOR & /dev/wsys ARCHITECTURE
====================================================================================================

  [Native r9-gpui Client: acme / chat-rs]         [user/r9sl VMM + Guest r9-waybridge]
  R9Window::draw() -> #G Venus blob               Intercepts xdg_toplevel wl_surface.commit
  WsysWindow::present_venus_blob()                Walks /srv/rio -> /dev/wsys/new -> win <id>
  writes "bind-gpu 2051 1280 800" -> /dev/wctl    writes "bind-gpu 4098 1280 800" -> wctl
              │                                               │
              └───────────────────────┬───────────────────────┘
                                      ▼ (Local 9P2000 over #| + /srv/rio)
  ┌────────────────────────────────────────────────────────────────────────────────────────────────┐
  │                         sys/src/cmd/rio/src/wsys9p.rs (/dev/wsys)                              │
  │  • Virtual Tree: snarf, snarfversion, wsys/new, wsys/<id>/{mouse,cons,consctl,wctl,label,winid}│
  │  • Per-Window 49B Mouse Queue ('m' motion/buttons + 'r' resize trigger, motion coalescing)     │
  │  • Per-Window UTF-8 Rune Queue (rawon vs. cooked/holdon Esc discipline)                        │
  │  • Atomic Tclunk-Committed /dev/snarf + Monotonic /dev/snarfversion Counter                    │
  └───────────────────────────────────────────┬────────────────────────────────────────────────────┘
                                              │ RioControlMsg (mpsc + R9Platform::event_sender)
                                              ▼
  ┌────────────────────────────────────────────────────────────────────────────────────────────────┐
  │                   sys/src/cmd/rio/ (Root r9-gpui + gpui-kit Application)                       │
  │  • Entity<RioDesktop>: Z-order stack, focus routing, B3 sweep/resize/move state machine        │
  │  • BuiltinTerminal: rfork(RFNAMEG) + MBEFORE /dev/wsys/<id> + #| /bin/rc + Hold Mode           │
  │  • VenusSurfaceElement: Zero-copy GPUI Element sampling external #G `gpu_res_id` in VRAM       │
  │  • Single Atomic R9VenusRenderer::draw_scene() -> Physical Scanout (#i 'G' flip + #G fence)    │
  └────────────────────────────────────────────────────────────────────────────────────────────────┘
```

---

## 2. Zero-Copy External `#G` Surface Hook in `r9-gpui` (`VenusSurfaceElement`)

In Phase GPUI.1, `R9VenusRenderer` already exposed `bind_external_venus_surface(ExternalSurfaceBinding)` and `poly_sprite_pipe`. To let `rio`'s GPUI views embed any client window's `gpu_res_id` declaratively inside `render()` with **zero pixel copies**, add a 65-line custom `gpui::Element` (`ExternalVenusSurface`) to `sys/src/lib/r9-gpui/src/external_surface.rs` (and re-export it from `r9_gpui`):

```rust
// Addition to sys/src/lib/r9-gpui/src/external_surface.rs
#![forbid(unsafe_code)]

use gpui::{
    App, Bounds, Corners, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Style, Window, px,
};
use r9_venus::GpuResId;

/// Declarative GPUI `Element` that composites an external `#G` VirtIO-GPU Venus blob (`gpu_res_id`)
/// directly inside the parent GPUI `Scene` (used by `rio` for client GPUI apps & `r9SL` Wayland windows).
pub struct ExternalVenusSurface {
    id: ElementId,
    gpu_res_id: GpuResId,
    tex_width: u32,
    tex_height: u32,
    corner_radii: Corners<Pixels>,
}

impl ExternalVenusSurface {
    pub fn new(id: impl Into<ElementId>, gpu_res_id: GpuResId, tex_width: u32, tex_height: u32) -> Self {
        Self {
            id: id.into(),
            gpu_res_id,
            tex_width: tex_width.max(1),
            tex_height: tex_height.max(1),
            corner_radii: Corners::all(px(0.0)),
        }
    }

    pub fn rounded(mut self, radius: Pixels) -> Self {
        self.corner_radii = Corners::all(radius);
        self
    }
}

impl IntoElement for ExternalVenusSurface {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for ExternalVenusSurface {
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
        let mut style = Style::default();
        style.size.width = gpui::relative(1.0).into();
        style.size.height = gpui::relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        if self.gpu_res_id == 0 {
            return;
        }
        // Records an external `#G` texture quad tagged with `AtlasTextureId { index: gpu_res_id, kind: Polychrome }`.
        // `R9VenusRenderer::draw_scene` recognizes `index >= 0x1000` (or registered `external_surfaces`) and
        // binds `vk_image_id` backed by `gpu_res_id` directly in VRAM!
        let scale = window.scale_factor();
        let scaled_bounds = bounds.scale(scale);
        let scaled_radii = self.corner_radii.scale(scale);
        let tile = gpui::AtlasTile {
            texture_id: gpui::AtlasTextureId {
                index: self.gpu_res_id,
                kind: gpui::AtlasTextureKind::Polychrome,
            },
            tile_id: gpui::TileId(self.gpu_res_id),
            padding: 0,
            bounds: gpui::Bounds {
                origin: gpui::Point::new(gpui::DevicePixels(0), gpui::DevicePixels(0)),
                size: gpui::Size {
                    width: gpui::DevicePixels(self.tex_width as i32),
                    height: gpui::DevicePixels(self.tex_height as i32),
                },
            },
        };
        window.paint_polychrome_sprite(scaled_bounds, tile, scaled_radii, 1.0, false);
    }
}
```

In `R9VenusRenderer::draw_scene` (`Phase GPUI.1`), when a `PolychromeSprites` batch carries `texture_id.index != 1` (i.e., an external `gpu_res_id`), `draw_scene` calls `self.bind_external_venus_surface(...)` to bind that client's `#G` Venus `VkImageView` descriptor set for the batch and draws it with normalized `0.0..1.0` UVs (`atlas_dim = 1.0` flag in push constants). That single hook gives `rio` sub-`0.2 ms` hardware-accelerated compositing with full rounded-corner clipping and GPUI Z-ordering!

---

## 3. Crate Layout, Safety Contract & `Cargo.toml` (`sys/src/cmd/rio/`)

Every window-management, 9P2000 protocol, terminal buffer, and GPUI view module in `sys/src/cmd/rio/` enforces `#![forbid(unsafe_code)]`. Raw Plan 9 process/namespace syscalls (`rfork`, `mount`, `bind`, `dup`, `exec`) are confined to a single 5-function `src/pal.rs` shim tracked in `UNSAFE-AUDIT.md`.

```text
sys/src/cmd/rio/
├── Cargo.toml
└── src/
    ├── main.rs             # Root hardware /dev/draw + #G claim, /srv/rio #| mount, & GPUI launch
    ├── pal.rs              # Audited 5-call Plan 9 syscall boundary (rfork, mount, bind, dup, exec)
    ├── streams.rs          # Per-window blocking 49B mouse, raw/hold cons, & wctl Condvar queues
    ├── wsys9p.rs           # Multi-threaded synthetic 9P2000 server for /dev/wsys & /dev/snarf
    ├── term_pane.rs        # Built-in `#|` `/bin/rc` terminal session + Esc Hold Mode & scrollback
    ├── wm_state.rs         # Z-order stack, sweep/move/resize state machine, & `bind-gpu` parser
    └── desktop_ui.rs       # GPUI + `gpui-kit` root compositor view, chrome, taskbar, & B3 menu
```

```toml
# sys/src/cmd/rio/Cargo.toml
[package]
name = "rio"
version = "0.2.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "GPUI + gpui-kit powered Plan r9 Window Manager, /dev/wsys 9P server, and #G Venus compositor"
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

parking_lot = "0.12"
anyhow = "1.0"
```

---

## 4. Audited Plan 9 Syscall Boundary (`src/pal.rs`)

```rust
// sys/src/cmd/rio/src/pal.rs
//! Audited Plan 9 syscall boundary for `cmd/rio` (`UNSAFE-AUDIT.md`).

pub const RFNAMEG: i32 = 1 << 0;
pub const RFENVG: i32  = 1 << 1;
pub const RFFDG: i32   = 1 << 2;
pub const RFNOTEG: i32 = 1 << 3;
pub const RFPROC: i32  = 1 << 4;

pub const MREPL: i32   = 0x0000;
pub const MBEFORE: i32 = 0x0001;
pub const MCREATE: i32 = 0x0004;

#[inline]
pub fn sys_rfork(flags: i32) -> Result<i32, i32> {
    // SAFETY: `rfork` takes a plain integer flag bitmask with no pointers.
    let pid = unsafe { r9_rt::rfork(flags) };
    if pid < 0 { Err(pid) } else { Ok(pid) }
}

#[inline]
pub fn sys_dup(old_fd: i32, new_fd: i32) -> Result<i32, i32> {
    if old_fd < 0 {
        return Err(-1);
    }
    // SAFETY: `dup` operates purely on integer descriptor table indices.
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
    // SAFETY: `old_nul` and `aname_nul` are verified NUL-terminated slices valid across the call.
    let r = unsafe { r9_rt::mount(fd, afd, old_nul.as_ptr(), flags, aname_nul.as_ptr()) };
    if r < 0 { Err(r) } else { Ok(()) }
}

#[inline]
pub fn sys_bind(name_nul: &[u8], old_nul: &[u8], flags: i32) -> Result<(), i32> {
    if name_nul.last() != Some(&0) || old_nul.last() != Some(&0) {
        return Err(-1);
    }
    // SAFETY: Both path byte slices are verified NUL-terminated.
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

## 5. Per-Window Virtualized I/O Queues (`src/streams.rs`)

Each `RioWindow` owns an `Arc<ClientWindowStreams>` backed by `parking_lot::{Mutex, Condvar}` (running over Phase GPUI.0's `semacquire`/`semrelease` parker):
* **`mouse` Stream:** Formats canonical 49-byte Plan 9 mouse packets (`'m'` motion/button or `'r'` window resize) and coalesces consecutive pure-motion packets so background clients never accumulate stale drag lag.
* **`cons` & `consctl` Stream:** Supports `"rawon"` / `"rawoff"` (used by `r9-gpui` child apps like `acme` and `chat-rs`, as well as `user/r9sl` Wayland windows) and cooked/hold mode (`"holdon"` / `"holdoff"`, toggled via `Esc`) for standard Plan 9 CLI tools reading `/dev/cons`.
* **`wctl` Geometry Stream:** Queues `"minx miny maxx maxy current|notcurrent visible|hidden\n"` status transitions for clients watching `/dev/wctl`.

```rust
// sys/src/cmd/rio/src/streams.rs
#![forbid(unsafe_code)]

use std::collections::VecDeque;
use parking_lot::{Condvar, Mutex};
use r9_draw::geom::{Point, Rectangle};

#[derive(Default)]
struct StreamsInner {
    mouse_q: VecDeque<[u8; 49]>,
    cons_q: VecDeque<u8>,
    line_staging: Vec<u8>,
    wctl_q: VecDeque<String>,
    raw_mode: bool,
    hold_mode: bool,
    closed: bool,
}

#[derive(Default)]
pub struct ClientWindowStreams {
    inner: Mutex<StreamsInner>,
    mouse_cv: Condvar,
    cons_cv: Condvar,
}

impl ClientWindowStreams {
    /// Enqueues a 49-byte Plan 9 `/dev/mouse` record (`tag` = `b'm'` or `b'r'`).
    pub fn push_mouse(&self, tag: u8, xy: Point, buttons: i32, msec: u32) {
        let pkt = format_p9_mouse_record(tag, xy, buttons, msec);
        let mut g = self.inner.lock();
        if g.closed {
            return;
        }
        // Coalesce back-to-back motion packets with identical button bitmasks
        if tag == b'm' {
            if let Some(last) = g.mouse_q.back_mut() {
                if last[0] == b'm' && last[25..37] == pkt[25..37] {
                    *last = pkt;
                    self.mouse_cv.notify_one();
                    return;
                }
            }
        }
        if g.mouse_q.len() < 256 {
            g.mouse_q.push_back(pkt);
            self.mouse_cv.notify_one();
        }
    }

    /// Blocks a 9P worker thread until a 49-byte mouse packet arrives or the window closes.
    pub fn read_mouse_blocking(&self) -> Option<[u8; 49]> {
        let mut g = self.inner.lock();
        loop {
            if let Some(pkt) = g.mouse_q.pop_front() {
                return Some(pkt);
            }
            if g.closed {
                return None;
            }
            self.mouse_cv.wait(&mut g);
        }
    }

    /// Enqueues a keystroke rune from `rio`'s focused window router.
    /// Returns `(hold_mode_active, optional_committed_line_for_builtin_shell)`.
    pub fn push_key_rune(&self, rune: char) -> (bool, Option<String>) {
        let mut g = self.inner.lock();
        if g.closed {
            return (false, None);
        }

        // In cooked mode, ESC (`\x1b`) toggles Plan 9 Rio Hold Mode
        if !g.raw_mode && rune == '\x1b' {
            g.hold_mode = !g.hold_mode;
            let held = g.hold_mode;
            if !held && !g.line_staging.is_empty() {
                let bytes: Vec<u8> = g.line_staging.drain(..).collect();
                g.cons_q.extend(&bytes);
                self.cons_cv.notify_one();
                return (false, Some(String::from_utf8_lossy(&bytes).into_owned()));
            }
            return (held, None);
        }

        let mut tmp = [0u8; 4];
        let utf8 = rune.encode_utf8(&mut tmp).as_bytes();

        if g.raw_mode {
            g.cons_q.extend(utf8);
            self.cons_cv.notify_one();
            (false, None)
        } else {
            if rune == '\u{0008}' {
                // UTF-8-aware backspace in cooked staging buffer
                while let Some(&b) = g.line_staging.last() {
                    g.line_staging.pop();
                    if (b & 0xC0) != 0x80 {
                        break;
                    }
                }
            } else {
                g.line_staging.extend_from_slice(utf8);
            }

            if !g.hold_mode && (rune == '\n' || rune == '\u{0004}') {
                let bytes: Vec<u8> = g.line_staging.drain(..).collect();
                g.cons_q.extend(&bytes);
                self.cons_cv.notify_one();
                (false, Some(String::from_utf8_lossy(&bytes).into_owned()))
            } else {
                (g.hold_mode, None)
            }
        }
    }

    /// Blocks a 9P worker thread until `/dev/cons` bytes are ready or EOF/close occurs.
    pub fn read_cons_blocking(&self, max_bytes: usize) -> Option<Vec<u8>> {
        let mut g = self.inner.lock();
        loop {
            if !g.cons_q.is_empty() {
                let take = max_bytes.min(g.cons_q.len());
                let out: Vec<u8> = g.cons_q.drain(..take).collect();
                return Some(out);
            }
            if g.closed {
                return None;
            }
            self.cons_cv.wait(&mut g);
        }
    }

    pub fn apply_consctl(&self, ctl_text: &str) -> bool {
        let mut g = self.inner.lock();
        for tok in ctl_text.split_whitespace() {
            match tok {
                "rawon" => g.raw_mode = true,
                "rawoff" => g.raw_mode = false,
                "holdon" => g.hold_mode = true,
                "holdoff" => g.hold_mode = false,
                _ => {}
            }
        }
        g.hold_mode
    }

    pub fn push_wctl_status(&self, outer: Rectangle, is_current: bool, is_hidden: bool) {
        let mut g = self.inner.lock();
        let line = format!(
            "{:11} {:11} {:11} {:11} {:11} {:11}\n",
            outer.min.x,
            outer.min.y,
            outer.max.x,
            outer.max.y,
            if is_current { "current" } else { "notcurrent" },
            if is_hidden { "hidden" } else { "visible" }
        );
        if g.wctl_q.len() >= 16 {
            g.wctl_q.pop_front();
        }
        g.wctl_q.push_back(line);
    }

    pub fn pop_wctl_status(&self) -> Option<String> {
        self.inner.lock().wctl_q.pop_front()
    }

    pub fn close_all(&self) {
        let mut g = self.inner.lock();
        g.closed = true;
        self.mouse_cv.notify_all();
        self.cons_cv.notify_all();
    }
}

/// Formats a canonical 49-byte Plan 9 mouse record (`tag[1] + x[12] + y[12] + buttons[12] + msec[12]`).
pub fn format_p9_mouse_record(tag: u8, xy: Point, buttons: i32, msec: u32) -> [u8; 49] {
    let formatted = format!(
        "{}{:11} {:11} {:11} {:11} ",
        tag as char, xy.x, xy.y, buttons, msec
    );
    let mut pkt = [b' '; 49];
    let b = formatted.as_bytes();
    let n = b.len().min(49);
    pkt[..n].copy_from_slice(&b[..n]);
    pkt
}
```

---

## 6. Built-In `rio` `#|` Shell Terminal (`src/term_pane.rs`)

When the user sweeps a `New` window or clicks `+ rc` in the top `gpui-kit` workspace bar, `BuiltinTermSession::spawn` forks an isolated namespace, binds `/dev/wsys/<win_id>` **`MBEFORE` `/dev`** (so launching `acme` or `gpui_kit_smoke` inside that shell automatically binds to or spawns cleanly alongside `/srv/rio`!), wires stdin/stdout/stderr over `#|` kernel pipes, and maintains a ring-bounded virtualized line buffer with Plan 9 `host_pt` tracking so asynchronous command output never mangles partially typed user input.

```rust
// sys/src/cmd/rio/src/term_pane.rs
#![forbid(unsafe_code)]

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::sync::mpsc::Sender;
use std::thread;

use r9_gpui::MainLoopEvent;

use crate::pal::{
    sys_bind, sys_dup, sys_exec, sys_rfork, MBEFORE, MREPL, RFENVG, RFFDG, RFNAMEG, RFNOTEG, RFPROC,
};
use crate::wm_state::{RioControlMsg, WinId};

const MAX_SCROLLBACK_CHARS: usize = 256 * 1024; // 256 KB ring cap per built-in shell window

pub struct BuiltinTermSession {
    pub win_id: WinId,
    pub child_pid: i32,
    pub buffer: String,
    pub host_pt_byte: usize, // Byte offset separating committed shell output from live user typing
    pub cursor_byte: usize,
    pub scroll_bottom_offset_lines: usize,
    pub hold_mode: bool,
    stdin_tx: File,
}

impl BuiltinTermSession {
    pub fn spawn(
        win_id: WinId,
        cwd: &str,
        rio_tx: Sender<RioControlMsg>,
        gpui_wake: Sender<MainLoopEvent>,
    ) -> Result<Self, String> {
        let (stdin_w, stdin_r) = open_kernel_pipe_pair()?;
        let (mut stdout_r, stdout_w) = open_kernel_pipe_pair()?;

        let cwd_owned = cwd.to_owned();
        let pid = sys_rfork(RFPROC | RFFDG | RFNAMEG | RFENVG | RFNOTEG)
            .map_err(|e| format!("rfork failed: {e}"))?;

        if pid == 0 {
            drop(stdin_w);
            drop(stdout_r);

            // Bind `/dev/wsys/<win_id>` BEFORE `/dev` so child apps inherit per-window synthetic files
            let mut wsys_path = format!("/dev/wsys/{win_id}").into_bytes();
            wsys_path.push(0);
            let _ = sys_bind(&wsys_path, b"/dev\0", MBEFORE);

            use std::os::fd::AsRawFd;
            let _ = sys_dup(stdin_r.as_raw_fd(), 0);
            let _ = sys_dup(stdout_w.as_raw_fd(), 1);
            let _ = sys_dup(stdout_w.as_raw_fd(), 2);
            drop(stdin_r);
            drop(stdout_w);

            let _ = fs::write("/env/winid", win_id.to_string());
            let _ = std::env::set_current_dir(&cwd_owned);

            let _ = sys_exec(b"/bin/rc\0", &[b"rc\0", b"-i\0"]);
            std::process::exit(1);
        }

        drop(stdin_r);
        drop(stdout_w);

        let _ = thread::Builder::new()
            .name(format!("rio-rc-out-{win_id}"))
            .spawn(move || {
                let mut chunk = [0u8; 2048];
                loop {
                    match stdout_r.read(&mut chunk) {
                        Ok(0) | Err(_) => {
                            let _ = rio_tx.send(RioControlMsg::TermExited { win_id });
                            let _ = gpui_wake.send(MainLoopEvent::ExternalWake);
                            break;
                        }
                        Ok(n) => {
                            let clean = sanitize_output(&chunk[..n]);
                            if !clean.is_empty() {
                                if rio_tx
                                    .send(RioControlMsg::TermOutput {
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
            cursor_byte: 0,
            scroll_bottom_offset_lines: 0,
            hold_mode: false,
            stdin_tx: stdin_w,
        })
    }

    /// Inserts asynchronous `/bin/rc` stdout/stderr at `host_pt_byte`, sliding any unsubmitted
    /// user typing forward cleanly!
    pub fn insert_host_output(&mut self, text: &str) {
        let pt = self.host_pt_byte.min(self.buffer.len());
        self.buffer.insert_str(pt, text);
        self.host_pt_byte += text.len();
        self.cursor_byte += text.len();
        self.trim_scrollback_if_needed();
    }

    /// Handles a local keystroke echo inside the built-in terminal pane and flushes to `#|` stdin when ready.
    pub fn handle_key_echo_and_send(&mut self, rune: char, hold_active: bool) {
        self.hold_mode = hold_active;
        match rune {
            '\x1b' => {}
            '\u{0008}' => {
                // Only erase unsubmitted characters typed at or after `host_pt_byte`
                if self.buffer.len() > self.host_pt_byte {
                    let _ = self.buffer.pop();
                    self.cursor_byte = self.buffer.len();
                }
            }
            '\x7f' => {
                // Plan 9 DEL interrupt: send 0x7F immediately to child
                let _ = self.stdin_tx.write_all(&[0x7f]);
                let _ = self.stdin_tx.flush();
            }
            c if !c.is_control() || c == '\n' || c == '\t' => {
                self.buffer.push(c);
                self.cursor_byte = self.buffer.len();
                self.scroll_bottom_offset_lines = 0;

                if !self.hold_mode && c == '\n' && self.buffer.len() >= self.host_pt_byte {
                    let line = &self.buffer[self.host_pt_byte..];
                    let _ = self.stdin_tx.write_all(line.as_bytes());
                    let _ = self.stdin_tx.flush();
                    self.host_pt_byte = self.buffer.len();
                }
            }
            _ => {}
        }

        // If the user just exited Hold Mode (`Esc`) and pending lines end with `\n`, flush them now
        if !self.hold_mode && self.buffer.ends_with('\n') && self.buffer.len() > self.host_pt_byte {
            let pending = &self.buffer[self.host_pt_byte..];
            let _ = self.stdin_tx.write_all(pending.as_bytes());
            let _ = self.stdin_tx.flush();
            self.host_pt_byte = self.buffer.len();
        }
    }

    pub fn paste_snarf(&mut self, text: &str) {
        for ch in text.chars() {
            self.handle_key_echo_and_send(ch, self.hold_mode);
        }
    }

    fn trim_scrollback_if_needed(&mut self) {
        if self.buffer.len() <= MAX_SCROLLBACK_CHARS {
            return;
        }
        let excess = self.buffer.len() - (MAX_SCROLLBACK_CHARS * 3 / 4);
        // Cut cleanly on a newline boundary so line numbers/wrapping don't Tear mid-UTF-8
        let cut = self.buffer[excess..]
            .find('\n')
            .map(|i| excess + i + 1)
            .unwrap_or(excess);
        if cut <= self.host_pt_byte {
            self.buffer.drain(..cut);
            self.host_pt_byte -= cut;
            self.cursor_byte = self.cursor_byte.saturating_sub(cut);
        }
    }
}

fn open_kernel_pipe_pair() -> Result<(File, File), String> {
    let _ = sys_bind(b"#|\0", b"/dev/pipe\0", MREPL);
    let end0 = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/pipe/data")
        .map_err(|e| format!("open /dev/pipe/data: {e}"))?;
    let end1 = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/pipe/data1")
        .map_err(|e| format!("open /dev/pipe/data1: {e}"))?;
    Ok((end0, end1))
}

fn sanitize_output(raw: &[u8]) -> String {
    let lossy = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(lossy.len());
    let mut it = lossy.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\r' {
            continue;
        }
        if c == '\x1b' && it.peek() == Some(&'[') {
            let _ = it.next();
            for esc in it.by_ref() {
                if esc.is_ascii_alphabetic() {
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

## 7. Window Manager State, Z-Order Stack & `bind-gpu` Router (`src/wm_state.rs`)

`RioWmCore` tracks the desktop Z-order stack, interactive mouse modes (`Normal`, `SweepNew`, `SweepResize`, `DragMove`, `PickForResize`, `PickForMove`, `PickForDelete`, `PickForHide`), `/dev/snarf` + `/dev/snarfversion`, and both native GPUI client surfaces and `r9SL` Linux Wayland surfaces committed via `bind-gpu <gpu_res_id> <width> <height>`.

```rust
// sys/src/cmd/rio/src/wm_state.rs
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::sync::Arc;

use r9_draw::geom::{Point, Rectangle};
use r9_gpui::MainLoopEvent;
use r9_venus::GpuResId;

use crate::streams::ClientWindowStreams;
use crate::term_pane::BuiltinTermSession;
use crate::wsys9p::WsysRequest;

pub type WinId = u32;

pub const WORKSPACE_BAR_HEIGHT: i32 = 28;
pub const BORDER_PX: i32 = 4;
pub const TITLEBAR_PX: i32 = 22;
pub const MIN_WIN_W: i32 = 160;
pub const MIN_WIN_H: i32 = 100;

pub enum RioControlMsg {
    Wsys(WsysRequest),
    TermOutput { win_id: WinId, text: String },
    TermExited { win_id: WinId },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowKind {
    /// Built-in `rio` `#|` `/bin/rc` terminal rendered natively inside `rio`'s GPUI tree.
    BuiltinRc,
    /// External `#G` Venus client surface (either a native `r9-gpui` app like `acme`/`chat-rs`
    /// or a seamless Linux Wayland window bridged from `user/r9sl` `r9-waybridge`).
    VenusClient {
        gpu_res_id: GpuResId,
        tex_width: u32,
        tex_height: u32,
        is_linux_wayland: bool,
    },
}

pub struct ManagedWindow {
    pub id: WinId,
    pub label: String,
    pub outer: Rectangle,
    pub hidden: bool,
    pub kind: WindowKind,
    pub streams: Arc<ClientWindowStreams>,
    pub term: Option<BuiltinTermSession>,
}

impl ManagedWindow {
    pub fn content_rect(&self) -> Rectangle {
        Rectangle::from_coords(
            self.outer.min.x + BORDER_PX,
            self.outer.min.y + BORDER_PX + TITLEBAR_PX,
            (self.outer.max.x - BORDER_PX).max(self.outer.min.x + BORDER_PX + 1),
            (self.outer.max.y - BORDER_PX).max(self.outer.min.y + BORDER_PX + TITLEBAR_PX + 1),
        )
    }

    pub fn titlebar_rect(&self) -> Rectangle {
        Rectangle::from_coords(
            self.outer.min.x + BORDER_PX,
            self.outer.min.y + BORDER_PX,
            self.outer.max.x - BORDER_PX,
            self.outer.min.y + BORDER_PX + TITLEBAR_PX,
        )
    }

    pub fn is_hold_mode(&self) -> bool {
        self.term.as_ref().is_some_and(|t| t.hold_mode)
    }

    pub fn is_linux_wayland(&self) -> bool {
        matches!(
            self.kind,
            WindowKind::VenusClient {
                is_linux_wayland: true,
                ..
            }
        )
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DesktopDragMode {
    Normal,
    SweepNew {
        anchor: Option<Point>,
        current: Option<Rectangle>,
    },
    SweepResize {
        target: WinId,
        anchor: Option<Point>,
        current: Option<Rectangle>,
    },
    DragMove {
        target: WinId,
        grab_offset: Point,
    },
    PickToResize,
    PickToMove,
    PickToDelete,
    PickToHide,
}

pub struct RioWmCore {
    pub next_win_id: WinId,
    pub screen_rect: Rectangle,
    pub windows: HashMap<WinId, ManagedWindow>,
    pub z_order: Vec<WinId>, // Back-to-front; `z_order.last()` is topmost
    pub focused: Option<WinId>,
    pub drag_mode: DesktopDragMode,
    pub snarf_text: String,
    pub snarf_version: u64,
    pub rio_tx: Sender<RioControlMsg>,
    pub gpui_wake: Sender<MainLoopEvent>,
}

impl RioWmCore {
    pub fn new(
        screen_rect: Rectangle,
        rio_tx: Sender<RioControlMsg>,
        gpui_wake: Sender<MainLoopEvent>,
    ) -> Self {
        let mut core = Self {
            next_win_id: 1,
            screen_rect,
            windows: HashMap::new(),
            z_order: Vec::new(),
            focused: None,
            drag_mode: DesktopDragMode::Normal,
            snarf_text: String::new(),
            snarf_version: 1,
            rio_tx,
            gpui_wake,
        };

        // Open an initial interactive `/bin/rc` terminal window on desktop boot
        let default_r = Rectangle::from_coords(
            56,
            WORKSPACE_BAR_HEIGHT + 36,
            (screen_rect.max.x - 220).max(520),
            (screen_rect.max.y - 140).max(400),
        );
        core.spawn_builtin_rc(default_r, "rc");
        core
    }

    pub fn spawn_builtin_rc(&mut self, outer: Rectangle, label: &str) -> WinId {
        let id = self.next_win_id;
        self.next_win_id += 1;
        let clamped = self.clamp_outer(outer);
        let streams = Arc::new(ClientWindowStreams::default());
        streams.push_wctl_status(clamped, true, false);

        let term =
            BuiltinTermSession::spawn(id, "/", self.rio_tx.clone(), self.gpui_wake.clone()).ok();

        self.windows.insert(
            id,
            ManagedWindow {
                id,
                label: label.to_owned(),
                outer: clamped,
                hidden: false,
                kind: WindowKind::BuiltinRc,
                streams,
                term,
            },
        );
        self.focus_and_raise(id);
        id
    }

    /// Allocates an external client window requested via `/dev/wsys/new` or `mount /srv/rio /dev "new ..."`.
    pub fn alloc_wsys_client_window(&mut self, spec: &str) -> (WinId, Arc<ClientWindowStreams>) {
        let id = self.next_win_id;
        self.next_win_id += 1;

        let step = ((id as i32) % 8) * 28;
        let fallback = Rectangle::from_coords(
            84 + step,
            WORKSPACE_BAR_HEIGHT + 44 + step,
            840 + step,
            WORKSPACE_BAR_HEIGHT + 560 + step,
        );
        let outer = self.clamp_outer(parse_rect_flags(spec).unwrap_or(fallback));
        let streams = Arc::new(ClientWindowStreams::default());
        streams.push_wctl_status(outer, true, false);

        self.windows.insert(
            id,
            ManagedWindow {
                id,
                label: format!("client-{id}"),
                outer,
                hidden: false,
                kind: WindowKind::VenusClient {
                    gpu_res_id: 0,
                    tex_width: outer.dx().max(1) as u32,
                    tex_height: outer.dy().max(1) as u32,
                    is_linux_wayland: false,
                },
                streams: Arc::clone(&streams),
                term: None,
            },
        );
        self.focus_and_raise(id);
        (id, streams)
    }

    pub fn focus_and_raise(&mut self, wid: WinId) {
        if !self.windows.contains_key(&wid) {
            return;
        }
        let prev = self.focused;
        if let Some(w) = self.windows.get_mut(&wid) {
            w.hidden = false;
        }
        self.z_order.retain(|&x| x != wid);
        self.z_order.push(wid);
        self.focused = Some(wid);

        for (&id, win) in &self.windows {
            if Some(id) == prev || id == wid {
                win.streams
                    .push_wctl_status(win.outer, id == wid, win.hidden);
            }
        }
    }

    pub fn set_window_geometry(&mut self, wid: WinId, requested: Rectangle) {
        let clamped = self.clamp_outer(requested);
        let is_cur = self.focused == Some(wid);
        let Some(win) = self.windows.get_mut(&wid) else {
            return;
        };
        let resized = win.outer.dx() != clamped.dx() || win.outer.dy() != clamped.dy();
        win.outer = clamped;
        let crect = win.content_rect();
        win.streams.push_wctl_status(clamped, is_cur, win.hidden);
        if resized {
            win.streams.push_mouse(b'r', crect.min, 0, 0);
        }
    }

    pub fn hide_window(&mut self, wid: WinId) {
        if let Some(w) = self.windows.get_mut(&wid) {
            w.hidden = true;
            w.streams.push_wctl_status(w.outer, false, true);
        }
        if self.focused == Some(wid) {
            self.focused = self
                .z_order
                .iter()
                .rev()
                .copied()
                .find(|id| self.windows.get(id).is_some_and(|w| !w.hidden));
        }
    }

    pub fn close_window(&mut self, wid: WinId) {
        if let Some(removed) = self.windows.remove(&wid) {
            removed.streams.close_all();
        }
        self.z_order.retain(|&x| x != wid);
        if self.focused == Some(wid) {
            self.focused = self
                .z_order
                .iter()
                .rev()
                .copied()
                .find(|id| self.windows.get(id).is_some_and(|w| !w.hidden));
        }
    }

    pub fn hit_test_topmost(&self, pt: Point) -> Option<WinId> {
        self.z_order
            .iter()
            .rev()
            .copied()
            .find(|id| self.windows.get(id).is_some_and(|w| !w.hidden && w.outer.contains(pt)))
    }

    pub fn set_snarf(&mut self, text: String) {
        self.snarf_text = text;
        self.snarf_version += 1;
    }

    /// Processes `/dev/wsys/<id>/wctl` writes (`bind-gpu`, `resize`, `move`, `top`, `hide`, `unhide`, `delete`, `label`).
    pub fn execute_wctl(&mut self, wid: WinId, body: &str) -> Result<(), String> {
        for line in body.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let mut parts = line.split_whitespace();
            match parts.next().unwrap_or("") {
                "bind-gpu" => {
                    let gpu_res_id: u32 = parts
                        .next()
                        .ok_or("missing gpu_res_id")?
                        .parse()
                        .map_err(|_| "bad gpu_res_id")?;
                    let w: u32 = parts
                        .next()
                        .ok_or("missing width")?
                        .parse()
                        .map_err(|_| "bad width")?;
                    let h: u32 = parts
                        .next()
                        .ok_or("missing height")?
                        .parse()
                        .map_err(|_| "bad height")?;

                    if let Some(win) = self.windows.get_mut(&wid) {
                        let is_lx = win.label.ends_with("(Linux)") || win.is_linux_wayland();
                        win.kind = WindowKind::VenusClient {
                            gpu_res_id,
                            tex_width: w.max(1),
                            tex_height: h.max(1),
                            is_linux_wayland: is_lx,
                        };
                    }
                }
                "top" | "current" | "unhide" => self.focus_and_raise(wid),
                "bottom" => {
                    self.z_order.retain(|&x| x != wid);
                    self.z_order.insert(0, wid);
                }
                "hide" => self.hide_window(wid),
                "delete" => self.close_window(wid),
                "label" => {
                    let lbl = line.trim_start_matches("label").trim();
                    if let Some(win) = self.windows.get_mut(&wid) {
                        win.label = lbl.to_owned();
                        if win.label.ends_with("(Linux)") {
                            if let WindowKind::VenusClient {
                                ref mut is_linux_wayland,
                                ..
                            } = win.kind
                            {
                                *is_linux_wayland = true;
                            }
                        }
                    }
                }
                "resize" => {
                    if let Some(cur) = self.windows.get(&wid).map(|w| w.outer) {
                        let next = parse_rect_flags(line).unwrap_or(cur);
                        self.set_window_geometry(wid, next);
                    }
                }
                "move" => {
                    if let Some(cur) = self.windows.get(&wid).map(|w| w.outer) {
                        let mut min_x = cur.min.x;
                        let mut min_y = cur.min.y;
                        while let Some(k) = parts.next() {
                            match k {
                                "-minx" => {
                                    if let Some(v) = parts.next().and_then(|s| s.parse().ok()) {
                                        min_x = v;
                                    }
                                }
                                "-miny" => {
                                    if let Some(v) = parts.next().and_then(|s| s.parse().ok()) {
                                        min_y = v;
                                    }
                                }
                                _ => {}
                            }
                        }
                        self.set_window_geometry(
                            wid,
                            Rectangle::from_coords(min_x, min_y, min_x + cur.dx(), min_y + cur.dy()),
                        );
                    }
                }
                other => return Err(format!("unrecognized wctl verb: {other}")),
            }
        }
        Ok(())
    }

    pub fn clamp_outer(&self, r: Rectangle) -> Rectangle {
        let w = r.dx().max(MIN_WIN_W).min(self.screen_rect.dx());
        let h = r
            .dy()
            .max(MIN_WIN_H)
            .min((self.screen_rect.dy() - WORKSPACE_BAR_HEIGHT).max(MIN_WIN_H));
        let x0 = r
            .min
            .x
            .clamp(self.screen_rect.min.x, (self.screen_rect.max.x - w).max(0));
        let y0 = r.min.y.clamp(
            self.screen_rect.min.y + WORKSPACE_BAR_HEIGHT,
            (self.screen_rect.max.y - h).max(WORKSPACE_BAR_HEIGHT),
        );
        Rectangle::from_coords(x0, y0, x0 + w, y0 + h)
    }
}

pub fn normalize_sweep_rect(a: Point, b: Point) -> Rectangle {
    Rectangle::from_coords(a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y))
}

pub fn parse_rect_flags(spec: &str) -> Option<Rectangle> {
    let toks: Vec<&str> = spec.split_whitespace().collect();
    let mut i = 0;
    let mut minx = 96i32;
    let mut miny = 80i32;
    let mut dx = None;
    let mut dy = None;

    while i < toks.len() {
        match toks[i] {
            "-r" if i + 4 < toks.len() => {
                return Some(Rectangle::from_coords(
                    toks[i + 1].parse().ok()?,
                    toks[i + 2].parse().ok()?,
                    toks[i + 3].parse().ok()?,
                    toks[i + 4].parse().ok()?,
                ));
            }
            "-minx" if i + 1 < toks.len() => {
                minx = toks[i + 1].parse().ok()?;
                i += 2;
            }
            "-miny" if i + 1 < toks.len() => {
                miny = toks[i + 1].parse().ok()?;
                i += 2;
            }
            "-dx" if i + 1 < toks.len() => {
                dx = toks[i + 1].parse().ok();
                i += 2;
            }
            "-dy" if i + 1 < toks.len() => {
                dy = toks[i + 1].parse().ok();
                i += 2;
            }
            _ => i += 1,
        }
    }
    match (dx, dy) {
        (Some(w), Some(h)) => Some(Rectangle::from_coords(minx, miny, minx + w, miny + h)),
        _ => None,
    }
}
```

---

## 8. Multi-Threaded `/dev/wsys` Synthetic 9P2000 Server (`src/wsys9p.rs`)

`src/wsys9p.rs` serves `rio(4)`'s complete directory tree over `#|` (`snarf`, `snarfversion`, `wsys/new`, and `wsys/<id>/{mouse, cons, consctl, label, wctl, winid, snarf}`), detaching blocking `Tread` calls on `mouse` and `cons` onto lightweight worker threads while dispatching metadata/control writes (`bind-gpu`, `label`, `snarf` `Tclunk` commits) synchronously to `RioWmCore` and waking `R9Platform::event_sender()`.

```rust
// sys/src/cmd/rio/src/wsys9p.rs
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;

use parking_lot::Mutex;
use r9_gpui::MainLoopEvent;

use crate::streams::ClientWindowStreams;
use crate::wm_state::{RioControlMsg, WinId};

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
pub enum WsysNode {
    Root,
    Snarf,
    SnarfVersion,
    WsysDir,
    WinDir(WinId),
    WinMouse(WinId),
    WinCons(WinId),
    WinConsCtl(WinId),
    WinLabel(WinId),
    WinWctl(WinId),
    WinIdFile(WinId),
}

impl WsysNode {
    pub fn qid(self) -> [u8; 13] {
        let (qt, path): (u8, u64) = match self {
            Self::Root => (QTDIR, 1),
            Self::Snarf => (QTFILE, 2),
            Self::SnarfVersion => (QTFILE, 3),
            Self::WsysDir => (QTDIR, 4),
            Self::WinDir(w) => (QTDIR, ((w as u64) << 8) | 0x20),
            Self::WinMouse(w) => (QTFILE, ((w as u64) << 8) | 0x21),
            Self::WinCons(w) => (QTFILE, ((w as u64) << 8) | 0x22),
            Self::WinConsCtl(w) => (QTFILE, ((w as u64) << 8) | 0x23),
            Self::WinLabel(w) => (QTFILE, ((w as u64) << 8) | 0x24),
            Self::WinWctl(w) => (QTFILE, ((w as u64) << 8) | 0x25),
            Self::WinIdFile(w) => (QTFILE, ((w as u64) << 8) | 0x26),
        };
        let mut q = [0u8; 13];
        q[0] = qt;
        q[5..13].copy_from_slice(&path.to_le_bytes());
        q
    }

    pub fn name(self) -> String {
        match self {
            Self::Root => "/".into(),
            Self::Snarf => "snarf".into(),
            Self::SnarfVersion => "snarfversion".into(),
            Self::WsysDir => "wsys".into(),
            Self::WinDir(w) => w.to_string(),
            Self::WinMouse(_) => "mouse".into(),
            Self::WinCons(_) => "cons".into(),
            Self::WinConsCtl(_) => "consctl".into(),
            Self::WinLabel(_) => "label".into(),
            Self::WinWctl(_) => "wctl".into(),
            Self::WinIdFile(_) => "winid".into(),
        }
    }
}

pub enum WsysRequest {
    ListWindowIds {
        reply: Sender<Vec<WinId>>,
    },
    AllocWindow {
        spec: String,
        reply: Sender<(WinId, Arc<ClientWindowStreams>)>,
    },
    GetWindowStreams {
        win_id: WinId,
        reply: Sender<Option<Arc<ClientWindowStreams>>>,
    },
    ReadMeta {
        node: WsysNode,
        offset: usize,
        count: usize,
        reply: Sender<Result<Vec<u8>, String>>,
    },
    WriteMeta {
        node: WsysNode,
        data: Vec<u8>,
        reply: Sender<Result<usize, String>>,
    },
}

struct FidEntry {
    node: WsysNode,
    streams: Option<Arc<ClientWindowStreams>>,
    snarf_staging: Option<Vec<u8>>,
}

pub fn spawn_wsys_9p_server(
    pipe_srv: File,
    rio_tx: Sender<RioControlMsg>,
    gpui_wake: Sender<MainLoopEvent>,
) {
    let pipe_writer = Arc::new(Mutex::new(
        pipe_srv.try_clone().expect("clone /dev/wsys #| writer"),
    ));
    let mut pipe_reader = pipe_srv;

    let _ = thread::Builder::new()
        .name(String::from("rio-wsys-9p"))
        .spawn(move || {
            let mut msize: usize = 8192 + 24;
            let fids: Arc<Mutex<HashMap<u32, FidEntry>>> = Arc::new(Mutex::new(HashMap::new()));
            let mut hdr = [0u8; 4];

            loop {
                if pipe_reader.read_exact(&mut hdr).is_err() {
                    break;
                }
                let pkt_len = u32::from_le_bytes(hdr) as usize;
                if !(7..=65536).contains(&pkt_len) {
                    break;
                }
                let mut pkt = vec![0u8; pkt_len];
                pkt[0..4].copy_from_slice(&hdr);
                if pipe_reader.read_exact(&mut pkt[4..]).is_err() {
                    break;
                }

                let msg_type = pkt[4];
                let tag = u16::from_le_bytes([pkt[5], pkt[6]]);

                // Offload blocking `Tread` on `mouse` and `cons` onto non-blocking per-request waiters
                if msg_type == T_READ && pkt.len() >= 23 {
                    let fid = u32::from_le_bytes([pkt[7], pkt[8], pkt[9], pkt[10]]);
                    let count = (u32::from_le_bytes([pkt[19], pkt[20], pkt[21], pkt[22]]) as usize)
                        .min(msize - 24);

                    let stream_target = {
                        let g = fids.lock();
                        g.get(&fid).and_then(|e| match (e.node, e.streams.clone()) {
                            (WsysNode::WinMouse(_), Some(s)) => Some((true, s)),
                            (WsysNode::WinCons(_), Some(s)) => Some((false, s)),
                            _ => None,
                        })
                    };

                    if let Some((is_mouse, streams)) = stream_target {
                        let w_clone = Arc::clone(&pipe_writer);
                        thread::spawn(move || {
                            let bytes = if is_mouse {
                                streams
                                    .read_mouse_blocking()
                                    .map(|p| p[..p.len().min(count)].to_vec())
                                    .unwrap_or_default()
                            } else {
                                streams.read_cons_blocking(count).unwrap_or_default()
                            };
                            let resp = encode_rread(tag, &bytes);
                            let _ = w_clone.lock().write_all(&resp);
                        });
                        continue;
                    }
                }

                let reply = handle_sync_9p(
                    msg_type,
                    tag,
                    &pkt[7..],
                    &mut msize,
                    &fids,
                    &rio_tx,
                    &gpui_wake,
                );
                if pipe_writer.lock().write_all(&reply).is_err() {
                    break;
                }
            }
        });
}

fn send_wm_req(
    rio_tx: &Sender<RioControlMsg>,
    gpui_wake: &Sender<MainLoopEvent>,
    req: WsysRequest,
) {
    let _ = rio_tx.send(RioControlMsg::Wsys(req));
    let _ = gpui_wake.send(MainLoopEvent::ExternalWake);
}

fn handle_sync_9p(
    msg_type: u8,
    tag: u16,
    body: &[u8],
    msize: &mut usize,
    fids: &Arc<Mutex<HashMap<u32, FidEntry>>>,
    rio_tx: &Sender<RioControlMsg>,
    gpui_wake: &Sender<MainLoopEvent>,
) -> Vec<u8> {
    match msg_type {
        T_VERSION => {
            if body.len() < 6 {
                return encode_rerror(tag, "short Tversion");
            }
            let cli_msize = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;
            *msize = cli_msize.clamp(4096, 65536);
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
                return encode_rerror(tag, "short Tattach");
            }
            let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let aname = take_9p_str(&body[8..])
                .and_then(|(_, r)| take_9p_str(r))
                .map(|(a, _)| a)
                .unwrap_or("");

            let (node, streams) = if aname.starts_with("new") {
                let (tx, rx) = mpsc::channel();
                send_wm_req(
                    rio_tx,
                    gpui_wake,
                    WsysRequest::AllocWindow {
                        spec: aname.to_owned(),
                        reply: tx,
                    },
                );
                match rx.recv() {
                    Ok((wid, s)) => (WsysNode::WinDir(wid), Some(s)),
                    Err(_) => return encode_rerror(tag, "alloc window failed"),
                }
            } else {
                (WsysNode::Root, None)
            };

            fids.lock().insert(
                fid,
                FidEntry {
                    node,
                    streams,
                    snarf_staging: None,
                },
            );
            let mut out = Vec::with_capacity(20);
            out.extend_from_slice(&20u32.to_le_bytes());
            out.push(R_ATTACH);
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&node.qid());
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
                return encode_rerror(tag, "short Twalk");
            }
            let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let newfid = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            let nwname = u16::from_le_bytes([body[8], body[9]]) as usize;

            let Some((mut cur_node, mut cur_streams)) = fids
                .lock()
                .get(&fid)
                .map(|e| (e.node, e.streams.clone()))
            else {
                return encode_rerror(tag, "unknown fid");
            };

            let mut cursor = &body[10..];
            let mut qids = Vec::with_capacity(nwname);
            for _ in 0..nwname {
                let Some((seg, rest)) = take_9p_str(cursor) else {
                    return encode_rerror(tag, "bad walk name");
                };
                cursor = rest;
                match step_walk(cur_node, cur_streams.clone(), seg, rio_tx, gpui_wake) {
                    Ok((nn, ns)) => {
                        cur_node = nn;
                        cur_streams = ns;
                        qids.push(nn.qid());
                    }
                    Err(e) => {
                        if qids.is_empty() {
                            return encode_rerror(tag, e);
                        }
                        break;
                    }
                }
            }

            if qids.len() == nwname {
                fids.lock().insert(
                    newfid,
                    FidEntry {
                        node: cur_node,
                        streams: cur_streams,
                        snarf_staging: None,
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
                return encode_rerror(tag, "short Topen");
            }
            let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let mode = body[4];
            let Some(qid) = fids.lock().get_mut(&fid).map(|e| {
                if e.node == WsysNode::Snarf && (mode & 3) != 0 {
                    e.snarf_staging = Some(Vec::new());
                }
                e.node.qid()
            }) else {
                return encode_rerror(tag, "unknown fid");
            };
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
                return encode_rerror(tag, "short Tread");
            }
            let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let offset = u64::from_le_bytes([
                body[4], body[5], body[6], body[7], body[8], body[9], body[10], body[11],
            ]) as usize;
            let count =
                (u32::from_le_bytes([body[12], body[13], body[14], body[15]]) as usize).min(*msize - 24);

            let Some(node) = fids.lock().get(&fid).map(|e| e.node) else {
                return encode_rerror(tag, "unknown fid");
            };

            let payload = match node {
                WsysNode::Root => encode_dir_slice(
                    &[WsysNode::Snarf, WsysNode::SnarfVersion, WsysNode::WsysDir],
                    offset,
                    count,
                ),
                WsysNode::WsysDir => {
                    let (tx, rx) = mpsc::channel();
                    send_wm_req(rio_tx, gpui_wake, WsysRequest::ListWindowIds { reply: tx });
                    let ids = rx.recv().unwrap_or_default();
                    let nodes: Vec<WsysNode> = ids.into_iter().map(WsysNode::WinDir).collect();
                    encode_dir_slice(&nodes, offset, count)
                }
                WsysNode::WinDir(w) => encode_dir_slice(
                    &[
                        WsysNode::WinMouse(w),
                        WsysNode::WinCons(w),
                        WsysNode::WinConsCtl(w),
                        WsysNode::WinLabel(w),
                        WsysNode::WinWctl(w),
                        WsysNode::WinIdFile(w),
                        WsysNode::Snarf,
                    ],
                    offset,
                    count,
                ),
                other => {
                    let (tx, rx) = mpsc::channel();
                    send_wm_req(
                        rio_tx,
                        gpui_wake,
                        WsysRequest::ReadMeta {
                            node: other,
                            offset,
                            count,
                            reply: tx,
                        },
                    );
                    match rx.recv() {
                        Ok(Ok(b)) => b,
                        Ok(Err(e)) => return encode_rerror(tag, &e),
                        Err(_) => return encode_rerror(tag, "compositor closed"),
                    }
                }
            };
            encode_rread(tag, &payload)
        }
        T_WRITE => {
            if body.len() < 16 {
                return encode_rerror(tag, "short Twrite");
            }
            let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let count = u32::from_le_bytes([body[12], body[13], body[14], body[15]]) as usize;
            if body.len() < 16 + count {
                return encode_rerror(tag, "truncated Twrite");
            }
            let data = &body[16..16 + count];

            {
                let mut map = fids.lock();
                if let Some(entry) = map.get_mut(&fid) {
                    if let Some(ref mut staging) = entry.snarf_staging {
                        staging.extend_from_slice(data);
                        return encode_rwrite(tag, count);
                    }
                }
            }

            let Some(node) = fids.lock().get(&fid).map(|e| e.node) else {
                return encode_rerror(tag, "unknown fid");
            };

            let (tx, rx) = mpsc::channel();
            send_wm_req(
                rio_tx,
                gpui_wake,
                WsysRequest::WriteMeta {
                    node,
                    data: data.to_vec(),
                    reply: tx,
                },
            );
            match rx.recv() {
                Ok(Ok(n)) => encode_rwrite(tag, n),
                Ok(Err(e)) => encode_rerror(tag, &e),
                Err(_) => encode_rerror(tag, "compositor closed"),
            }
        }
        T_STAT => {
            if body.len() < 4 {
                return encode_rerror(tag, "short Tstat");
            }
            let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let Some(node) = fids.lock().get(&fid).map(|e| e.node) else {
                return encode_rerror(tag, "unknown fid");
            };
            let st = encode_stat(node);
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
                return encode_rerror(tag, "short Tclunk");
            }
            let fid = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let staged_snarf = fids.lock().remove(&fid).and_then(|e| e.snarf_staging);
            if let Some(bytes) = staged_snarf {
                let (tx, rx) = mpsc::channel();
                send_wm_req(
                    rio_tx,
                    gpui_wake,
                    WsysRequest::WriteMeta {
                        node: WsysNode::Snarf,
                        data: bytes,
                        reply: tx,
                    },
                );
                let _ = rx.recv();
            }
            let mut out = Vec::with_capacity(7);
            out.extend_from_slice(&7u32.to_le_bytes());
            out.push(R_CLUNK);
            out.extend_from_slice(&tag.to_le_bytes());
            out
        }
        _ => encode_rerror(tag, "unsupported 9P op"),
    }
}

fn step_walk(
    cur: WsysNode,
    cur_s: Option<Arc<ClientWindowStreams>>,
    seg: &str,
    rio_tx: &Sender<RioControlMsg>,
    gpui_wake: &Sender<MainLoopEvent>,
) -> Result<(WsysNode, Option<Arc<ClientWindowStreams>>), &'static str> {
    if seg == ".." {
        return Ok(match cur {
            WsysNode::Root | WsysNode::Snarf | WsysNode::SnarfVersion | WsysNode::WsysDir => {
                (WsysNode::Root, None)
            }
            WsysNode::WinDir(_) => (WsysNode::WsysDir, None),
            WsysNode::WinMouse(w)
            | WsysNode::WinCons(w)
            | WsysNode::WinConsCtl(w)
            | WsysNode::WinLabel(w)
            | WsysNode::WinWctl(w)
            | WsysNode::WinIdFile(w) => (WsysNode::WinDir(w), cur_s),
        });
    }
    match cur {
        WsysNode::Root => match seg {
            "snarf" => Ok((WsysNode::Snarf, None)),
            "snarfversion" => Ok((WsysNode::SnarfVersion, None)),
            "wsys" => Ok((WsysNode::WsysDir, None)),
            _ => Err("file does not exist"),
        },
        WsysNode::WsysDir => match seg {
            "new" => {
                let (tx, rx) = mpsc::channel();
                send_wm_req(
                    rio_tx,
                    gpui_wake,
                    WsysRequest::AllocWindow {
                        spec: String::from("new"),
                        reply: tx,
                    },
                );
                let (wid, s) = rx.recv().map_err(|_| "alloc failed")?;
                Ok((WsysNode::WinDir(wid), Some(s)))
            }
            num => {
                let wid: WinId = num.parse().map_err(|_| "file does not exist")?;
                let (tx, rx) = mpsc::channel();
                send_wm_req(
                    rio_tx,
                    gpui_wake,
                    WsysRequest::GetWindowStreams {
                        win_id: wid,
                        reply: tx,
                    },
                );
                let s = rx.recv().ok().flatten().ok_or("window does not exist")?;
                Ok((WsysNode::WinDir(wid), Some(s)))
            }
        },
        WsysNode::WinDir(w) => match seg {
            "mouse" => Ok((WsysNode::WinMouse(w), cur_s)),
            "cons" => Ok((WsysNode::WinCons(w), cur_s)),
            "consctl" => Ok((WsysNode::WinConsCtl(w), cur_s)),
            "label" => Ok((WsysNode::WinLabel(w), cur_s)),
            "wctl" => Ok((WsysNode::WinWctl(w), cur_s)),
            "winid" => Ok((WsysNode::WinIdFile(w), cur_s)),
            "snarf" => Ok((WsysNode::Snarf, None)),
            _ => Err("file does not exist"),
        },
        _ => Err("not a directory"),
    }
}

fn encode_dir_slice(nodes: &[WsysNode], offset: usize, count: usize) -> Vec<u8> {
    let mut all = Vec::new();
    for &n in nodes {
        all.extend_from_slice(&encode_stat(n));
    }
    if offset >= all.len() {
        Vec::new()
    } else {
        all[offset..(offset + count).min(all.len())].to_vec()
    }
}

fn encode_rread(tag: u16, payload: &[u8]) -> Vec<u8> {
    let total = 11 + payload.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.push(R_READ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn encode_rwrite(tag: u16, written: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(11);
    out.extend_from_slice(&11u32.to_le_bytes());
    out.push(R_WRITE);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&(written as u32).to_le_bytes());
    out
}

fn encode_stat(node: WsysNode) -> Vec<u8> {
    let qid = node.qid();
    let is_dir = (qid[0] & QTDIR) != 0;
    let mode: u32 = if is_dir { 0x8000_0000 | 0o555 } else { 0o660 };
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
    push_9p_str(&mut out, &name);
    push_9p_str(&mut out, uid);
    push_9p_str(&mut out, uid);
    push_9p_str(&mut out, uid);
    out
}

fn encode_rerror(tag: u16, msg: &str) -> Vec<u8> {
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

fn take_9p_str(buf: &[u8]) -> Option<(&str, &[u8])> {
    if buf.len() < 2 {
        return None;
    }
    let n = u16::from_le_bytes([buf[0], buf[1]]) as usize;
    if buf.len() < 2 + n {
        return None;
    }
    Some((core::str::from_utf8(&buf[2..2 + n]).ok()?, &buf[2 + n..]))
}

fn push_9p_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u16).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}
```

---

## 9. Declarative GPUI + `gpui-kit` Desktop Compositor View (`src/desktop_ui.rs`)

`RioDesktopView` implements `gpui::Render` using `gpui-component` controls (`Button`, `h_flex`, `v_flex`) paired with `ExternalVenusSurface` for zero-copy `#G` client & `r9SL` Wayland windows, SDF drop shadows, active teal / hold-mode royal-blue Plan 9 borders, interactive Button-3 sweep overlays, and the floating Plan 9 Button-3 desktop menu.

```rust
// sys/src/cmd/rio/src/desktop_ui.rs
#![forbid(unsafe_code)]

use std::sync::mpsc::Receiver;

use gpui::{
    Context, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point as GpuiPoint,
    Render, ScrollDelta, ScrollWheelEvent, StatefulInteractiveElement, Styled, Window, div, px,
    rgb, rgba,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{Sizable, h_flex, v_flex};
use r9_draw::geom::{Point as P9Point, Rectangle};
use r9_gpui::external_surface::ExternalVenusSurface;

use crate::wm_state::{
    BORDER_PX, DesktopDragMode, MIN_WIN_H, MIN_WIN_W, RioControlMsg, RioWmCore, TITLEBAR_PX,
    WORKSPACE_BAR_HEIGHT, WinId, WindowKind, normalize_sweep_rect,
};
use crate::wsys9p::{WsysNode, WsysRequest};

pub struct RioDesktopView {
    pub wm: RioWmCore,
    pub ctrl_rx: Receiver<RioControlMsg>,
    pub b3_menu_pos: Option<GpuiPoint<Pixels>>,
    focus_handle: FocusHandle,
}

impl RioDesktopView {
    pub fn new(wm: RioWmCore, ctrl_rx: Receiver<RioControlMsg>, cx: &mut Context<Self>) -> Self {
        Self {
            wm,
            ctrl_rx,
            b3_menu_pos: None,
            focus_handle: cx.focus_handle(),
        }
    }

    fn drain_control_messages(&mut self) {
        while let Ok(msg) = self.ctrl_rx.try_recv() {
            match msg {
                RioControlMsg::Wsys(req) => self.handle_wsys_request(req),
                RioControlMsg::TermOutput { win_id, text } => {
                    if let Some(w) = self.wm.windows.get_mut(&win_id) {
                        if let Some(ref mut term) = w.term {
                            term.insert_host_output(&text);
                        }
                    }
                }
                RioControlMsg::TermExited { win_id } => self.wm.close_window(win_id),
            }
        }
    }

    fn handle_wsys_request(&mut self, req: WsysRequest) {
        match req {
            WsysRequest::ListWindowIds { reply } => {
                let mut ids: Vec<WinId> = self.wm.windows.keys().copied().collect();
                ids.sort_unstable();
                let _ = reply.send(ids);
            }
            WsysRequest::AllocWindow { spec, reply } => {
                let res = self.wm.alloc_wsys_client_window(&spec);
                let _ = reply.send(res);
            }
            WsysRequest::GetWindowStreams { win_id, reply } => {
                let s = self
                    .wm
                    .windows
                    .get(&win_id)
                    .map(|w| std::sync::Arc::clone(&w.streams));
                let _ = reply.send(s);
            }
            WsysRequest::ReadMeta {
                node,
                offset,
                count,
                reply,
            } => {
                let raw = match node {
                    WsysNode::Snarf => Ok(self.wm.snarf_text.as_bytes().to_vec()),
                    WsysNode::SnarfVersion => {
                        Ok(format!("{}\n", self.wm.snarf_version).into_bytes())
                    }
                    WsysNode::WinLabel(w) => self
                        .wm
                        .windows
                        .get(&w)
                        .map(|win| win.label.as_bytes().to_vec())
                        .ok_or_else(|| "window closed".into()),
                    WsysNode::WinIdFile(w) => {
                        if self.wm.windows.contains_key(&w) {
                            Ok(format!("{:11} ", w).into_bytes())
                        } else {
                            Err("window closed".into())
                        }
                    }
                    WsysNode::WinWctl(w) => match self.wm.windows.get(&w) {
                        Some(win) => {
                            if let Some(queued) = win.streams.pop_wctl_status() {
                                Ok(queued.into_bytes())
                            } else {
                                let r = win.outer;
                                let cur = if self.wm.focused == Some(w) {
                                    "current"
                                } else {
                                    "notcurrent"
                                };
                                let vis = if win.hidden { "hidden" } else { "visible" };
                                Ok(format!(
                                    "{:11} {:11} {:11} {:11} {:11} {:11}\n",
                                    r.min.x, r.min.y, r.max.x, r.max.y, cur, vis
                                )
                                .into_bytes())
                            }
                        }
                        None => Err("window closed".into()),
                    },
                    _ => Err("unreadable node".into()),
                };
                let sliced = raw.map(|b| {
                    let off = offset.min(b.len());
                    b[off..(off + count).min(b.len())].to_vec()
                });
                let _ = reply.send(sliced);
            }
            WsysRequest::WriteMeta { node, data, reply } => {
                let text = String::from_utf8_lossy(&data).into_owned();
                let n = data.len();
                let res = match node {
                    WsysNode::Snarf => {
                        self.wm.set_snarf(text);
                        Ok(n)
                    }
                    WsysNode::WinLabel(w) => match self.wm.windows.get_mut(&w) {
                        Some(win) => {
                            win.label = text.trim().to_owned();
                            Ok(n)
                        }
                        None => Err("window closed".into()),
                    },
                    WsysNode::WinConsCtl(w) => match self.wm.windows.get_mut(&w) {
                        Some(win) => {
                            let held = win.streams.apply_consctl(&text);
                            if let Some(ref mut t) = win.term {
                                t.hold_mode = held;
                            }
                            Ok(n)
                        }
                        None => Err("window closed".into()),
                    },
                    WsysNode::WinCons(w) => match self.wm.windows.get_mut(&w) {
                        Some(win) => {
                            if let Some(ref mut t) = win.term {
                                t.insert_host_output(&text);
                            }
                            Ok(n)
                        }
                        None => Err("window closed".into()),
                    },
                    WsysNode::WinWctl(w) => self.wm.execute_wctl(w, &text).map(|()| n),
                    _ => Err("read-only file".into()),
                };
                let _ = reply.send(res);
            }
        }
    }

    fn on_desktop_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p9 = P9Point::new(ev.position.x.0 as i32, ev.position.y.0 as i32);

        // Handle modal pick/sweep operations first
        match self.wm.drag_mode {
            DesktopDragMode::SweepNew { .. } => {
                self.wm.drag_mode = DesktopDragMode::SweepNew {
                    anchor: Some(p9),
                    current: Some(Rectangle::new(p9, p9)),
                };
                cx.notify();
                return;
            }
            DesktopDragMode::PickToResize => {
                if let Some(wid) = self.wm.hit_test_topmost(p9) {
                    self.wm.focus_and_raise(wid);
                    self.wm.drag_mode = DesktopDragMode::SweepResize {
                        target: wid,
                        anchor: Some(p9),
                        current: Some(Rectangle::new(p9, p9)),
                    };
                } else {
                    self.wm.drag_mode = DesktopDragMode::Normal;
                }
                cx.notify();
                return;
            }
            DesktopDragMode::PickToMove => {
                if let Some(wid) = self.wm.hit_test_topmost(p9) {
                    self.wm.focus_and_raise(wid);
                    let origin = self.wm.windows[&wid].outer.min;
                    self.wm.drag_mode = DesktopDragMode::DragMove {
                        target: wid,
                        grab_offset: P9Point::new(p9.x - origin.x, p9.y - origin.y),
                    };
                } else {
                    self.wm.drag_mode = DesktopDragMode::Normal;
                }
                cx.notify();
                return;
            }
            DesktopDragMode::PickToDelete => {
                if let Some(wid) = self.wm.hit_test_topmost(p9) {
                    self.wm.close_window(wid);
                }
                self.wm.drag_mode = DesktopDragMode::Normal;
                cx.notify();
                return;
            }
            DesktopDragMode::PickToHide => {
                if let Some(wid) = self.wm.hit_test_topmost(p9) {
                    self.wm.hide_window(wid);
                }
                self.wm.drag_mode = DesktopDragMode::Normal;
                cx.notify();
                return;
            }
            _ => {}
        }

        // Dismiss B3 root menu on Left click
        if ev.button == MouseButton::Left {
            self.b3_menu_pos = None;
        }

        // Hit-test topmost visible window
        if let Some(wid) = self.wm.hit_test_topmost(p9) {
            if self.wm.focused != Some(wid) {
                self.wm.focus_and_raise(wid);
            }
            let title_r = self.wm.windows[&wid].titlebar_rect();
            let content_r = self.wm.windows[&wid].content_rect();

            if ev.button == MouseButton::Left && title_r.contains(p9) {
                let origin = self.wm.windows[&wid].outer.min;
                self.wm.drag_mode = DesktopDragMode::DragMove {
                    target: wid,
                    grab_offset: P9Point::new(p9.x - origin.x, p9.y - origin.y),
                };
                cx.notify();
                return;
            }

            if content_r.contains(p9) {
                let btn_bit = match ev.button {
                    MouseButton::Left => 1,
                    MouseButton::Middle => 2,
                    MouseButton::Right => 4,
                    _ => 0,
                };
                let win = &self.wm.windows[&wid];
                let client_pt = if win.is_linux_wayland() {
                    P9Point::new(p9.x - content_r.min.x, p9.y - content_r.min.y)
                } else {
                    p9
                };
                win.streams.push_mouse(b'm', client_pt, btn_bit, 0);
                cx.notify();
                return;
            }
        } else if ev.button == MouseButton::Right && p9.y >= WORKSPACE_BAR_HEIGHT {
            // Classic Plan 9 Button-3 click on bare desktop opens Rio Window Menu
            self.b3_menu_pos = Some(ev.position);
            cx.notify();
        }
    }

    fn on_desktop_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p9 = P9Point::new(ev.position.x.0 as i32, ev.position.y.0 as i32);

        match self.wm.drag_mode {
            DesktopDragMode::SweepNew {
                anchor: Some(a), ..
            } => {
                self.wm.drag_mode = DesktopDragMode::SweepNew {
                    anchor: Some(a),
                    current: Some(normalize_sweep_rect(a, p9)),
                };
                cx.notify();
                return;
            }
            DesktopDragMode::SweepResize {
                target,
                anchor: Some(a),
                ..
            } => {
                self.wm.drag_mode = DesktopDragMode::SweepResize {
                    target,
                    anchor: Some(a),
                    current: Some(normalize_sweep_rect(a, p9)),
                };
                cx.notify();
                return;
            }
            DesktopDragMode::DragMove {
                target,
                grab_offset,
            } => {
                if let Some(cur) = self.wm.windows.get(&target).map(|w| w.outer) {
                    let nx = p9.x - grab_offset.x;
                    let ny = p9.y - grab_offset.y;
                    self.wm.set_window_geometry(
                        target,
                        Rectangle::from_coords(nx, ny, nx + cur.dx(), ny + cur.dy()),
                    );
                    cx.notify();
                }
                return;
            }
            _ => {}
        }

        // Forward hover/drag motion into focused or hovered client window
        if let Some(wid) = self.wm.hit_test_topmost(p9) {
            let content_r = self.wm.windows[&wid].content_rect();
            if content_r.contains(p9) {
                let btn_bit = match ev.pressed_button {
                    Some(MouseButton::Left) => 1,
                    Some(MouseButton::Middle) => 2,
                    Some(MouseButton::Right) => 4,
                    _ => 0,
                };
                let win = &self.wm.windows[&wid];
                let client_pt = if win.is_linux_wayland() {
                    P9Point::new(p9.x - content_r.min.x, p9.y - content_r.min.y)
                } else {
                    p9
                };
                win.streams.push_mouse(b'm', client_pt, btn_bit, 0);
            }
        }
    }

    fn on_desktop_mouse_up(
        &mut self,
        ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p9 = P9Point::new(ev.position.x.0 as i32, ev.position.y.0 as i32);

        match self.wm.drag_mode {
            DesktopDragMode::SweepNew {
                anchor: Some(a), ..
            } => {
                let swept = normalize_sweep_rect(a, p9);
                self.wm.drag_mode = DesktopDragMode::Normal;
                if swept.dx() >= MIN_WIN_W && swept.dy() >= MIN_WIN_H {
                    self.wm.spawn_builtin_rc(swept, "rc");
                }
                cx.notify();
                return;
            }
            DesktopDragMode::SweepResize {
                target,
                anchor: Some(a),
                ..
            } => {
                let swept = normalize_sweep_rect(a, p9);
                self.wm.drag_mode = DesktopDragMode::Normal;
                if swept.dx() >= MIN_WIN_W && swept.dy() >= MIN_WIN_H {
                    self.wm.set_window_geometry(target, swept);
                }
                cx.notify();
                return;
            }
            DesktopDragMode::DragMove { .. } => {
                self.wm.drag_mode = DesktopDragMode::Normal;
                cx.notify();
                return;
            }
            _ => {}
        }

        if let Some(wid) = self.wm.hit_test_topmost(p9) {
            let content_r = self.wm.windows[&wid].content_rect();
            let win = &self.wm.windows[&wid];
            let client_pt = if win.is_linux_wayland() {
                P9Point::new(p9.x - content_r.min.x, p9.y - content_r.min.y)
            } else {
                p9
            };
            win.streams.push_mouse(b'm', client_pt, 0, 0);
        }
    }

    fn on_desktop_key_down(
        &mut self,
        ev: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(wid) = self.wm.focused else {
            return;
        };
        let Some(win) = self.wm.windows.get_mut(&wid) else {
            return;
        };

        let rune = match ev.keystroke.key.as_str() {
            "enter" => '\n',
            "backspace" => '\u{0008}',
            "tab" => '\t',
            "escape" => '\x1b',
            "delete" => '\x7f',
            "up" => r9_draw::input::K_UP,
            "down" => r9_draw::input::K_DOWN,
            "left" => r9_draw::input::K_LEFT,
            "right" => r9_draw::input::K_RIGHT,
            "home" => r9_draw::input::K_HOME,
            "end" => r9_draw::input::K_END,
            "pageup" => r9_draw::input::K_PGUP,
            "pagedown" => r9_draw::input::K_PGDOWN,
            _ => ev
                .keystroke
                .key_char
                .as_deref()
                .and_then(|s| s.chars().next())
                .unwrap_or('\0'),
        };

        if rune == '\0' {
            return;
        }

        let (hold_active, _flushed) = win.streams.push_key_rune(rune);
        if let Some(ref mut term) = win.term {
            if rune == r9_draw::input::K_PGUP {
                term.scroll_bottom_offset_lines = term.scroll_bottom_offset_lines.saturating_add(12);
            } else if rune == r9_draw::input::K_PGDOWN {
                term.scroll_bottom_offset_lines = term.scroll_bottom_offset_lines.saturating_sub(12);
            } else {
                term.handle_key_echo_and_send(rune, hold_active);
            }
        }
        cx.notify();
    }
}

impl Focusable for RioDesktopView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RioDesktopView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drain_control_messages();

        // Sync desktop bounds if physical scanout changed
        let vp = window.viewport_size();
        self.wm.screen_rect = Rectangle::from_coords(0, 0, vp.width.0 as i32, vp.height.0 as i32);

        let focused_id = self.wm.focused;
        let sweep_overlay = match self.wm.drag_mode {
            DesktopDragMode::SweepNew { current, .. }
            | DesktopDragMode::SweepResize { current, .. } => current,
            _ => None,
        };

        // Snapshot taskbar pills, hidden items, and visible Z-ordered windows
        let mut pills = Vec::new();
        let mut hidden_list = Vec::new();
        let mut z_cards = Vec::new();

        for &wid in &self.wm.z_order {
            if let Some(w) = self.wm.windows.get(&wid) {
                let is_cur = Some(wid) == focused_id;
                let is_lx = w.is_linux_wayland();
                pills.push((wid, w.label.clone(), w.hidden, is_cur, is_lx));
                if w.hidden {
                    hidden_list.push((wid, w.label.clone()));
                } else {
                    let term_text = w.term.as_ref().map(|t| {
                        render_visible_terminal_tail(
                            &t.buffer,
                            t.scroll_bottom_offset_lines,
                            ((w.content_rect().dy() / 18).max(4)) as usize,
                        )
                    });
                    z_cards.push((
                        wid,
                        w.label.clone(),
                        w.outer,
                        is_cur,
                        w.is_hold_mode(),
                        w.kind.clone(),
                        term_text,
                    ));
                }
            }
        }

        let snarf_ver = self.wm.snarf_version;

        let mut root = div()
            .id("rio-desktop-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .bg(rgb(0x557777)) // Classic Plan 9 Rio grey-teal backdrop
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_desktop_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_desktop_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_desktop_mouse_down))
            .on_mouse_move(cx.listener(Self::on_desktop_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_desktop_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_desktop_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_desktop_mouse_up))
            .on_key_down(cx.listener(Self::on_desktop_key_down))
            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _win, cx| {
                let p9 = P9Point::new(ev.position.x.0 as i32, ev.position.y.0 as i32);
                if let Some(wid) = this.wm.hit_test_topmost(p9) {
                    let dy = match ev.delta {
                        ScrollDelta::Lines(pt) => pt.y,
                        ScrollDelta::Pixels(pt) => pt.y.0 / 18.0,
                    };
                    if let Some(w) = this.wm.windows.get_mut(&wid) {
                        if let Some(ref mut term) = w.term {
                            if dy > 0.0 {
                                term.scroll_bottom_offset_lines =
                                    term.scroll_bottom_offset_lines.saturating_add(3);
                            } else if dy < 0.0 {
                                term.scroll_bottom_offset_lines =
                                    term.scroll_bottom_offset_lines.saturating_sub(3);
                            }
                            cx.notify();
                        } else {
                            let wheel_bit = if dy > 0.0 { 8 } else { 16 };
                            w.streams.push_mouse(b'm', p9, wheel_bit, 0);
                        }
                    }
                }
            }));

        // 1. Top `gpui-kit` Workspace Taskbar (`28px`)
        let mut bar_left = h_flex()
            .items_center()
            .gap_1p5()
            .child(
                Button::new("rio-menu-btn")
                    .xsmall()
                    .primary()
                    .label("Rio ▾")
                    .on_click(cx.listener(|this, _ev, _win, cx| {
                        this.b3_menu_pos = if this.b3_menu_pos.is_some() {
                            None
                        } else {
                            Some(GpuiPoint::new(px(6.0), px((WORKSPACE_BAR_HEIGHT + 4) as f32)))
                        };
                        cx.notify();
                    })),
            )
            .child(
                Button::new("new-rc-btn")
                    .xsmall()
                    .label("+ rc")
                    .on_click(cx.listener(|this, _ev, _win, cx| {
                        let r = Rectangle::from_coords(92, 68, 760, 490);
                        this.wm.spawn_builtin_rc(r, "rc");
                        cx.notify();
                    })),
            );

        for (wid, title, is_hidden, is_cur, is_lx) in pills {
            let pill_label = if is_lx {
                format!("[#G] {title}")
            } else if is_hidden {
                format!("({title})")
            } else {
                title
            };
            let btn = Button::new(("task-pill", wid))
                .xsmall()
                .label(pill_label)
                .on_click(cx.listener(move |this, _ev, _win, cx| {
                    this.wm.focus_and_raise(wid);
                    cx.notify();
                }));
            bar_left = bar_left.child(if is_cur { btn.primary() } else { btn });
        }

        let topbar = h_flex()
            .w_full()
            .h(px(WORKSPACE_BAR_HEIGHT as f32))
            .px_2()
            .items_center()
            .justify_between()
            .bg(rgb(0xEAF2F2))
            .border_b_1()
            .border_color(rgb(0x88AAAA))
            .child(bar_left)
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x335555))
                    .child(format!("/srv/rio  •  snarf v{snarf_ver}")),
            );

        root = root.child(topbar);

        // 2. Z-Ordered Overlapping Client Windows (`BuiltinRc` + Zero-Copy `#G` `ExternalVenusSurface`)
        for (wid, label, outer, is_cur, is_hold, kind, term_text_opt) in z_cards {
            let border_col = if is_hold {
                rgb(0x0044AA) // Classic Plan 9 Hold-Mode Royal Blue
            } else if is_cur {
                rgb(0x008888) // Active Plan 9 Rio Teal
            } else {
                rgb(0x9EB4B4) // Inactive Muted Grey-Teal
            };
            let hdr_bg = if is_hold {
                rgb(0xDCE6FA)
            } else if is_cur {
                rgb(0xE1F4F4)
            } else {
                rgb(0xF2F5F5)
            };

            let title_text = match &kind {
                WindowKind::VenusClient {
                    is_linux_wayland: true,
                    ..
                } => format!("{label}  [r9SL Wayland #G]"),
                WindowKind::BuiltinRc if is_hold => format!("{label}  [HOLD]"),
                _ => label,
            };

            let interior = match kind {
                WindowKind::BuiltinRc => div()
                    .size_full()
                    .bg(rgb(0xFFFFEA)) // Subtle Plan 9 pale-cream terminal canvas
                    .p_1p5()
                    .font_family("monospace")
                    .text_sm()
                    .text_color(rgb(0x111111))
                    .overflow_hidden()
                    .child(term_text_opt.unwrap_or_default())
                    .into_any_element(),
                WindowKind::VenusClient {
                    gpu_res_id,
                    tex_width,
                    tex_height,
                    ..
                } => div()
                    .size_full()
                    .bg(rgb(0xFFFFFF))
                    .child(ExternalVenusSurface::new(
                        ("venus-win", wid),
                        gpu_res_id,
                        tex_width,
                        tex_height,
                    ))
                    .into_any_element(),
            };

            let win_card = v_flex()
                .id(("rio-win-card", wid))
                .absolute()
                .left(px(outer.min.x as f32))
                .top(px(outer.min.y as f32))
                .w(px(outer.dx() as f32))
                .h(px(outer.dy() as f32))
                .bg(rgb(0xFFFFFF))
                .border(px(BORDER_PX as f32))
                .border_color(border_col)
                .shadow_lg()
                .child(
                    h_flex()
                        .w_full()
                        .h(px(TITLEBAR_PX as f32))
                        .px_2()
                        .items_center()
                        .justify_between()
                        .bg(hdr_bg)
                        .border_b_1()
                        .border_color(border_col)
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x102A2A))
                                .child(title_text),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    Button::new(("paste-win", wid))
                                        .xsmall()
                                        .label("Paste")
                                        .on_click(cx.listener(move |this, _ev, _win, cx| {
                                            let clip = this.wm.snarf_text.clone();
                                            if let Some(w) = this.wm.windows.get_mut(&wid) {
                                                if let Some(ref mut t) = w.term {
                                                    t.paste_snarf(&clip);
                                                }
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new(("hide-win", wid))
                                        .xsmall()
                                        .label("_")
                                        .on_click(cx.listener(move |this, _ev, _win, cx| {
                                            this.wm.hide_window(wid);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new(("close-win", wid))
                                        .xsmall()
                                        .label("×")
                                        .on_click(cx.listener(move |this, _ev, _win, cx| {
                                            this.wm.close_window(wid);
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .child(div().flex_1().w_full().overflow_hidden().child(interior));

            root = root.child(win_card);
        }

        // 3. Interactive Rubber-Band Sweep Rectangle (`SweepNew` / `SweepResize`)
        if let Some(sr) = sweep_overlay {
            if sr.dx() > 2 && sr.dy() > 2 {
                root = root.child(
                    div()
                        .absolute()
                        .left(px(sr.min.x as f32))
                        .top(px(sr.min.y as f32))
                        .w(px(sr.dx() as f32))
                        .h(px(sr.dy() as f32))
                        .bg(rgba(0x00888824))
                        .border_2()
                        .border_color(rgb(0xCC2222)),
                );
            }
        }

        // 4. Classic Plan 9 Button-3 Desktop Menu (`New`, `Resize`, `Move`, `Delete`, `Hide`, + Hidden Windows)
        if let Some(pos) = self.b3_menu_pos {
            let mut menu_box = v_flex()
                .id("rio-b3-menu")
                .absolute()
                .left(pos.x)
                .top(pos.y)
                .w(px(176.0))
                .p_1()
                .gap_0p5()
                .bg(rgb(0xF6FAFA))
                .border_1()
                .border_color(rgb(0x006666))
                .shadow_md()
                .child(
                    Button::new("b3-new")
                        .small()
                        .label("New (Sweep)")
                        .on_click(cx.listener(|this, _ev, _win, cx| {
                            this.wm.drag_mode = DesktopDragMode::SweepNew {
                                anchor: None,
                                current: None,
                            };
                            this.b3_menu_pos = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("b3-resize")
                        .small()
                        .label("Resize")
                        .on_click(cx.listener(|this, _ev, _win, cx| {
                            this.wm.drag_mode = DesktopDragMode::PickToResize;
                            this.b3_menu_pos = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("b3-move")
                        .small()
                        .label("Move")
                        .on_click(cx.listener(|this, _ev, _win, cx| {
                            this.wm.drag_mode = DesktopDragMode::PickToMove;
                            this.b3_menu_pos = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("b3-delete")
                        .small()
                        .label("Delete")
                        .on_click(cx.listener(|this, _ev, _win, cx| {
                            this.wm.drag_mode = DesktopDragMode::PickToDelete;
                            this.b3_menu_pos = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("b3-hide")
                        .small()
                        .label("Hide")
                        .on_click(cx.listener(|this, _ev, _win, cx| {
                            this.wm.drag_mode = DesktopDragMode::PickToHide;
                            this.b3_menu_pos = None;
                            cx.notify();
                        })),
                );

            for (h_wid, h_title) in hidden_list {
                menu_box = menu_box.child(
                    Button::new(("b3-unhide", h_wid))
                        .small()
                        .label(format!("Unhide: {h_title}"))
                        .on_click(cx.listener(move |this, _ev, _win, cx| {
                            this.wm.focus_and_raise(h_wid);
                            this.b3_menu_pos = None;
                            cx.notify();
                        })),
                );
            }

            root = root.child(menu_box);
        }

        root
    }
}

/// Extracts only the visible bottom window of terminal lines (`O(visible_rows)` reverse scan)
/// so 256 KB scrollback buffers render at 120 FPS without scanning from byte 0.
fn render_visible_terminal_tail(buf: &str, scroll_offset_lines: usize, visible_rows: usize) -> String {
    let mut rev_lines = buf.lines().rev().skip(scroll_offset_lines).take(visible_rows).collect::<Vec<_>>();
    rev_lines.reverse();
    let mut joined = rev_lines.join("\n");
    if scroll_offset_lines == 0 {
        joined.push('█');
    }
    joined
}
```

---

## 10. Root Hardware Claim, `/srv/rio` Mount & GPUI Bootstrap (`src/main.rs`)

On startup, `rio` **initializes `R9Platform` and opens its root fullscreen `R9Window` *before* mounting `/dev/wsys` onto `/dev` (`MBEFORE`)**—guaranteeing that `rio` itself holds the physical hardware `/dev/gpu`, `/dev/draw`, `/dev/mouse`, and `/dev/cons` channels, while every child process spawned afterwards (`rc`, `acme`, `chat-rs`, `user/r9sl`) transparently inherits the virtualized `/dev/wsys` and `/dev/snarf` namespace!

```rust
// sys/src/cmd/rio/src/main.rs
#![forbid(unsafe_code)]

mod desktop_ui;
mod pal;
mod streams;
mod term_pane;
mod wm_state;
mod wsys9p;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::fd::IntoRawFd;
use std::rc::Rc;
use std::sync::mpsc;

use gpui::{App, AppContext, Application, Focusable, WindowOptions};
use gpui_component::Root;
use r9_draw::geom::Rectangle;
use r9_gpui::{MainLoopEvent, R9Platform};

use crate::desktop_ui::RioDesktopView;
use crate::pal::{sys_bind, sys_mount, MBEFORE, MCREATE, MREPL};
use crate::wm_state::{RioControlMsg, RioWmCore};
use crate::wsys9p::spawn_wsys_9p_server;

fn mount_wsys_and_publish_srv(
    rio_tx: mpsc::Sender<RioControlMsg>,
    gpui_wake: mpsc::Sender<MainLoopEvent>,
) {
    let _ = fs::create_dir_all("/dev/wsys");
    let _ = sys_bind(b"#|\0", b"/dev/pipe\0", MREPL);

    let Ok(srv_end) = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/pipe/data")
    else {
        return;
    };
    let Ok(cli_end) = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/pipe/data1")
    else {
        return;
    };

    spawn_wsys_9p_server(srv_end, rio_tx, gpui_wake);

    let cli_fd = cli_end.into_raw_fd();

    // Publish `/srv/rio` so external `user/r9sl` (`r9-waybridge`) and `window` scripts attach cleanly
    let _ = fs::remove_file("/srv/rio");
    if let Ok(mut srv) = OpenOptions::new().write(true).create_new(true).open("/srv/rio") {
        let _ = write!(srv, "{cli_fd}");
    }

    // Bind `/dev/wsys` + `/dev/snarf` MBEFORE `/dev` for all descendant processes
    let _ = sys_mount(cli_fd, -1, b"/dev\0", MBEFORE | MCREATE, b"\0");
    let _ = fs::write("/env/wsys", "/srv/rio");
}

fn main() {
    // 1. Initialize root `#G` Venus GPUI platform BEFORE mounting `/dev/wsys`
    let platform = Rc::new(R9Platform::new("rio").expect("rio: failed to init R9Platform"));
    let gpui_wake = platform.event_sender();

    Application::with_platform(platform).run(move |cx: &mut App| {
        gpui_component::init(cx);

        let (rio_tx, rio_rx) = mpsc::channel::<RioControlMsg>();

        // 2. Open root hardware scanout window FIRST so `rio` claims physical `/dev/mouse` & `/dev/cons`
        let _ = cx.open_window(WindowOptions::default(), move |window, cx| {
            // 3. Now mount `/dev/wsys` + `/srv/rio` over `/dev` for all child shells & GUI apps!
            mount_wsys_and_publish_srv(rio_tx.clone(), gpui_wake.clone());

            let vp = window.viewport_size();
            let screen_rect =
                Rectangle::from_coords(0, 0, vp.width.0 as i32, vp.height.0 as i32);
            let wm_core = RioWmCore::new(screen_rect, rio_tx, gpui_wake);

            let desktop_view = cx.new(|cx| {
                let v = RioDesktopView::new(wm_core, rio_rx, cx);
                v.focus_handle(cx).focus(window);
                v
            });
            cx.new(|cx| Root::new(desktop_view, window, cx))
        });
    });
}
```

---

## 11. `UNSAFE-AUDIT.md` Registration & Phase GPUI.2 Verification Exit Gates

### 11.1 `UNSAFE-AUDIT.md` Delta (`sys/src/cmd/rio/src/pal.rs`)

Zero `unsafe` blocks exist in `streams.rs`, `wsys9p.rs`, `term_pane.rs`, `wm_state.rs`, `desktop_ui.rs`, `main.rs`, or `r9-gpui/src/external_surface.rs`. Only the five audited syscall wrappers in `src/pal.rs` are registered:

| File & Function | Target Syscall | Invariant Checked Prior to `unsafe` |
| :--- | :--- | :--- |
| `cmd/rio/src/pal.rs::sys_rfork` | `r9_rt::rfork` | Pure integer flag bitmask; negative return mapped to `Err(pid)`. |
| `cmd/rio/src/pal.rs::sys_dup` | `r9_rt::dup` | Verifies `old_fd >= 0` prior to descriptor duplication. |
| `cmd/rio/src/pal.rs::sys_mount` | `r9_rt::mount` | Verifies `fd >= 0` and trailing NUL byte `0` on `old_nul` and `aname_nul`. |
| `cmd/rio/src/pal.rs::sys_bind` | `r9_rt::bind` | Verifies trailing NUL byte `0` on both `name_nul` and `old_nul`. |
| `cmd/rio/src/pal.rs::sys_exec` | `r9_rt::exec` | Verifies trailing NUL byte `0` on `prog_nul` and all `argv_nul` slices; appends `null()`. |

### 11.2 Phase GPUI.2 Automated Verification Gates (`xtask`, Nix QEMU & `minimega`)

All gates execute symmetrically on **`x86_64` (`q35`, `-smp 2`, `-device virtio-vga-gl`)** and **`aarch64` (`virt`, `-smp 2`, `-device virtio-gpu-gl-device`)**:

1. **Host Protocol, Hold-Mode & Geometry Unit Gate (`cargo test -p rio --lib`):**
   * Verify `format_p9_mouse_record` round-trips bit-for-bit through `r9_draw::input::Mousectl`.
   * Verify `ClientWindowStreams` motion coalescing, `Esc` Hold-Mode toggling (`hold_mode` flips border to `#0044AA` and buffers input until `Esc` releases), and UTF-8 multi-byte backspace safety.
   * Verify `RioWmCore::execute_wctl` `bind-gpu`, `resize`, `move`, `hide`, `unhide`, and Z-order hit-testing.
2. **Nested GPUI Multi-Window Gate (`gpui2_rio_multiwindow_gate` in `gates/`):**
   * Boot `rio` via `cargo xtask std --arch {x86-64,aarch64} --program rio`.
   * From the initial built-in `rc` window, run `gpui_kit_smoke &` and sweep a second `New` `rc` terminal with Button 3.
   * Verify `gpui_kit_smoke` opens `/dev/wctl`, writes `bind-gpu <gpu_res_id> <w> <h>`, renders inside its movable/resizable `rio` card via `ExternalVenusSurface` with SDF drop shadows, receives `'r'` resize packets cleanly when swept, and shares `/dev/snarf` text with sibling `rc` shells.
3. **`#G` Zero-Copy `r9SL` Wayland Compositing Gate (`gpui2_rio_r9sl_venus_blit` on `term01`):**
   * Launch `r9sl-boot` and `lxapp weston-simple-egl` inside GPUI `rio`.
   * Confirm `ExternalVenusSurface` samples the Linux guest's Venus `gpu_res_id` directly in host VRAM at 60+ FPS (`< 0.2 ms` per composite frame, zero guest-RAM pixel copies) with `[r9SL Wayland #G]` titlebar badging.

---

*Specification authored for Plan r9 Architecture Series — Phase GPUI.2 (Part 3 of 5). Builds upon `r9-gpui-0-foundation-plan.md` and `r9-gpui-1-platform-plan.md`. Next in sequence: **Phase GPUI.3 (`r9-gpui-3-acme-plan.md`)** — `sys/src/cmd/acme/` (Next-Generation `acme` IDE on `gpui-kit` `DockArea`, 200K-Line `ropey` + `syntect` Editor, `Plan9ChordLayer`, `/mnt/acme` 9P Server, and `#|` Embedded Terminals).*