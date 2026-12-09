# Phase GPUI.1: `sys/src/lib/r9-gpui/` — Native `gpui::Platform` & `#G` Venus `Scene` Renderer
## Complete Crate Scaffolding, Pure-Rust Text Shaper, `#G` Texture Atlas & 6 SPIR-V Graphics Pipelines (Part 2 of 5 in the `r9-gpui` Series)

---

## 1. Executive Scope & Architectural Overview

Building directly upon **Phase GPUI.0 (`r9-gpui-0-foundation-plan.md`)**—which delivered the `libstd_r9` `parking_lot_core` semaphore shim, 9P `notify` drop-in, `sys/src/lib/r9-venus/` (`#G` VirtIO-GPU Venus shared-blob transport & wire encoder), and `sys/src/lib/r9-draw/` (`WsysWindow`, 49-byte `Mousectl`, raw UTF-8 `Keyboardctl`, and `/dev/snarf`)—**Phase GPUI.1** constructs **`sys/src/lib/r9-gpui/`**.

`r9-gpui` implements Zed/Longbridge's decoupled **`gpui::Platform`** trait hierarchy (`gpui-pre` + `gpui-kit` 0.12/0.13) natively over Plan r9's synthetic file namespaces with **zero `libc`, zero `winit`, zero X11/Wayland client libraries, zero `wgpu`/Mesa userland drivers, and `#![forbid(unsafe_code)]` across the entire `r9-gpui` crate**.

### How `gpui` + `gpui-kit` Maps onto Plan r9 Synthetic Devices

| GPUI Trait / Subsystem | Module in `sys/src/lib/r9-gpui/` | Plan r9 Native Backing Mechanism |
| :--- | :--- | :--- |
| **`gpui::Platform`** | `src/platform.rs` (`R9Platform`) | Connects `/dev/gpu/clone` (`GpuContext`), enumerates `R9Display` via `/dev/draw/new`, wires `/dev/snarf` clipboard, and drives the foreground run loop. |
| **`gpui::PlatformDispatcher`** | `src/dispatcher.rs` (`R9Dispatcher`) | `std::thread` worker pool for `background_executor()`, priority min-heap timer wheel, and an `mpsc` main-thread run queue unifying async `Runnable` tasks with hardware input events. |
| **`gpui::PlatformDisplay`** | `src/display.rs` (`R9Display`) | Parses physical/virtual window dimensions from `r9_draw::wsys::WsysWindow` (`1.0` or HiDPI `scale_factor` via `/env/ui_scale`). |
| **`gpui::PlatformTextSystem`** | `src/text_system.rs` (`R9TextSystem`) | 100% pure-Rust `swash` + `ttf-parser` font registry loading `/lib/font/ttf/*.ttf` (plus an embedded fallback monospace TTF in `.rodata`) for `shape_line`, glyph metrics, and alpha/RGBA rasterization. |
| **`gpui::PlatformAtlas`** | `src/atlas.rs` (`R9VenusAtlas`) | `etagere::BucketedAtlasAllocator` packing `R8Unorm` (monochrome glyphs & Lucide SVG icons) and `R8G8B8A8Unorm` (color emoji & images) into `#G` `DeviceRenderTarget` Venus textures via `MappedBlob` staging copies. |
| **`gpui::Scene` GPU Renderer** | `src/renderer.rs` & `src/shaders.rs` | Streams GPUI's sorted primitive batches (`Shadow`, `Quad`, `PaintedPath`, `Underline`, `MonochromeSprite`, `PolychromeSprite`) into a `MappedBlob` (`segattach(SG_SHARED)`) and submits 6 pre-compiled offline `.spv` SPIR-V pipelines over `/dev/gpu/<ctx>/cmd`. |
| **`gpui::PlatformWindow`** | `src/window.rs` (`R9Window`) | Multiplexes `/dev/mouse` (49-byte `'m'` + `'r'` resize) and `/dev/cons` (raw UTF-8 + Plan 9 PUA keys) into `gpui::PlatformInput`, preserves raw 3-button bitmasks for Plan 9 chording, renders `Scene` into a `#G` `gpu_res_id`, waits on `/dev/gpu/<ctx>/fence`, and presents to `rio` via `WsysWindow::present_venus_blob`. |

```text
====================================================================================================
                     PHASE GPUI.1 EXECUTION & RENDERING PIPELINE (r9-gpui)
====================================================================================================

   [gpui-kit Application: acme / rio / chat-rs]
   Application::with_platform(R9Platform::new("app")).run(|cx| { gpui_kit::init(cx); ... })
                                      │
          ┌───────────────────────────┼───────────────────────────┐
          ▼                           ▼                           ▼
   ┌──────────────┐          ┌─────────────────┐         ┌──────────────────┐
   │ R9Dispatcher │          │  R9TextSystem   │         │   R9VenusAtlas   │
   │ Worker Pool  │          │  Pure-Rust      │────────►│ etagere Packer   │
   │ + Timer Heap │          │  swash Shaper   │Upload   │ R8 + RGBA8 Blobs │
   └──────┬───────┘          └─────────────────┘         └────────┬─────────┘
          │ Main-Thread Wake                                      │ Descriptor Bind
          ▼                                                       ▼
   ┌────────────────────────────────────────────────────────────────────────┐
   │                         R9Window (PlatformWindow)                      │
   │  • Input Pump: /dev/mouse ('m'/'r') + /dev/cons -> gpui::PlatformInput │
   │  • Scene Draw: Shadow, Quad, Path, Underline, MonoSprite, PolySprite   │
   │  • Zero-Copy Staging: writes #[repr(C)] instances into MappedBlob      │
   │  • Venus Submit: 6 Embedded SPIR-V Shaders -> /dev/gpu/<ctx>/cmd       │
   │  • Sync & Present: wait_fence() -> WsysWindow::present_venus_blob()    │
   └──────────────────────────────────┬─────────────────────────────────────┘
                                      ▼
            /dev/wctl ("bind-gpu <gpu_res_id> <w> <h>")  OR  Root #i Scanout
```

---

## 2. Crate Layout & `Cargo.toml` (`sys/src/lib/r9-gpui/`)

Every `.rs` file in `sys/src/lib/r9-gpui/` compiles under crate-wide `#![forbid(unsafe_code)]`; all kernel segment attachments (`segattach`) and file-descriptor syscalls remain encapsulated inside Phase GPUI.0's `r9-venus` and `r9-draw` boundaries.

```text
sys/src/lib/r9-gpui/
├── Cargo.toml
├── shaders/                        # Offline WGSL sources compiled to SPIR-V via `naga` in xtask
│   ├── common.wgsl                 # Shared PushConstants, Bounds, Corners, & SDF helpers
│   ├── quad.wgsl                   # Instanced SDF rounded-rect fill + border stroke
│   ├── shadow.wgsl                 # Instanced analytical erf() Gaussian drop shadow
│   ├── path.wgsl                   # Screen-space tessellated vector path vertices
│   ├── underline.wgsl              # Straight & sinusoidal wavy diagnostic underlines
│   ├── mono_sprite.wgsl            # R8Unorm alpha-mask glyph & SVG icon sampler (tinted + rotated)
│   └── poly_sprite.wgsl            # RGBA8 / external #G `gpu_res_id` texture sampler (rio & images)
└── src/
    ├── lib.rs                      # #![forbid(unsafe_code)], `run_r9_gpui_app` bootstrap helper
    ├── dispatcher.rs               # R9Dispatcher (`PlatformDispatcher`, timer wheel, worker threads)
    ├── display.rs                  # R9Display (`PlatformDisplay`, scale factor & screen bounds)
    ├── keymap.rs                   # /dev/cons UTF-8 & Plan 9 PUA -> `gpui::Keystroke` & `Modifiers`
    ├── atlas.rs                    # R9VenusAtlas (`PlatformAtlas`, `etagere` packer, staging queue)
    ├── text_system.rs              # R9TextSystem (`PlatformTextSystem` via pure-Rust `swash`)
    ├── shaders.rs                  # Embedded SPIR-V byte arrays + GPU #[repr(C)] byte encoders
    ├── renderer.rs                 # R9VenusRenderer (6 Venus pipelines, batch loop, external surfaces)
    ├── window.rs                   # R9Window (`PlatformWindow`, input translation, resize, present)
    └── platform.rs                 # R9Platform (`gpui::Platform`, clipboard, cursor, main run loop)
```

```toml
# sys/src/lib/r9-gpui/Cargo.toml
[package]
name = "r9-gpui"
version = "0.1.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "Native Plan r9 gpui::Platform and #G VirtIO-GPU Venus Scene renderer for gpui-kit"
license = "MIT OR Apache-2.0"

[dependencies]
r9-draw = { workspace = true }
r9-venus = { workspace = true }
gpui = { workspace = true }

# Pure-Rust 2D rectangle bin-packer for `PlatformAtlas` (zero OS/C dependencies)
etagere = { version = "0.2", default-features = false, features = ["std"] }

# Pure-Rust OpenType/TrueType shaping & glyph rasterization (zero fontconfig, zero mmap, zero C/harfbuzz)
swash = { version = "0.1.19", default-features = false, features = ["std", "scale", "render"] }

parking_lot = "0.12"
smallvec = "1.13"
anyhow = "1.0"
```

---

## 3. Crate Entry & One-Line App Launcher (`src/lib.rs`)

`src/lib.rs` enforces `#![forbid(unsafe_code)]` across the entire crate and exports `run_r9_gpui_app` plus an extension registry (`ExternalGpuSurfaceRegistry`) used in **Phase GPUI.2 (`rio`)** to composite external `#G` Venus client textures (including `r9SL` Linux Wayland `gpu_res_id` blobs) directly inside a GPUI `Scene`.

```rust
// sys/src/lib/r9-gpui/src/lib.rs
#![forbid(unsafe_code)]

pub mod atlas;
pub mod dispatcher;
pub mod display;
pub mod keymap;
pub mod platform;
pub mod renderer;
pub mod shaders;
pub mod text_system;
pub mod window;

use std::rc::Rc;
use gpui::{App, Application};

pub use atlas::R9VenusAtlas;
pub use dispatcher::{MainLoopEvent, R9Dispatcher};
pub use display::R9Display;
pub use keymap::{Plan9ButtonMask, Plan9RawMouseState};
pub use platform::R9Platform;
pub use renderer::{ExternalSurfaceBinding, R9VenusRenderer};
pub use text_system::R9TextSystem;
pub use window::R9Window;

/// Launches a hardware-accelerated GPUI / `gpui-kit` application on Plan r9 over `#G` (`/dev/gpu`)
/// and `/dev/wsys` (or root `#i` `/dev/draw` scanout when running as `rio`).
pub fn run_r9_gpui_app<F>(label: &str, on_ready: F) -> anyhow::Result<()>
where
    F: 'static + FnOnce(&mut App),
{
    let platform = Rc::new(R9Platform::new(label)?);
    Application::with_platform(platform).run(on_ready);
    Ok(())
}
```

---

## 4. `R9Dispatcher`: Zero-`epoll` Task Pool, Timer Heap & Unified Event Queue (`src/dispatcher.rs`)

GPUI schedules all async tasks (`cx.spawn(...)`, `cx.background_executor().spawn(...)`, `cx.background_executor().timer(dur)`) through `gpui::PlatformDispatcher`. Because `R9Dispatcher` drives a unified `std::sync::mpsc` channel carrying both `MainLoopEvent::Runnable(Runnable)` and hardware input packets (`Mouse`, `Key`, `ExternalWake`), **the main UI thread sleeps at 0% CPU inside `rx.recv()`** and wakes instantaneously whether a user moves the mouse, an `rc` shell writes to `#|`, a `9P2000.aead` chat message arrives, or a 16 ms cursor-blink timer fires.

```rust
// sys/src/lib/r9-gpui/src/dispatcher.rs
#![forbid(unsafe_code)]

use std::cmp::Ordering as CmpOrdering;
use std::collections::BinaryHeap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use gpui::{PlatformDispatcher, Runnable, TaskLabel};
use parking_lot::{Condvar, Mutex};
use r9_draw::input::MousePacket;

/// Unified event envelope processed on the main GPUI thread in `R9Platform::run`.
pub enum MainLoopEvent {
    /// Foreground GPUI `Runnable` dispatched from a background worker, timer, or `cx.spawn`.
    ForegroundRunnable(Runnable),
    /// Callback scheduled via `PlatformDispatcher::dispatch_on_main_thread`.
    MainCallback(Box<dyn FnOnce() + Send>),
    /// Hardware or `/dev/wsys` 49-byte Plan 9 mouse / `'r'` resize packet.
    Mouse { window_id: u64, pkt: MousePacket },
    /// Hardware or `/dev/wsys` UTF-8 rune from `/dev/cons` (`"rawon"`).
    Key { window_id: u64, rune: char },
    /// External synthetic-FS notification (e.g. `/mnt/acme` 9P op or `/dev/wsys` `wctl`).
    ExternalWake,
    /// Graceful application shutdown (`R9Platform::quit`).
    Quit,
}

struct ScheduledTimer {
    deadline: Instant,
    seq: u64,
    runnable: Runnable,
}

impl PartialEq for ScheduledTimer {
    fn eq(&self, other: &Self) -> bool {
        self.deadline == other.deadline && self.seq == other.seq
    }
}
impl Eq for ScheduledTimer {}

impl PartialOrd for ScheduledTimer {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

// Min-heap ordering: earliest deadline pops first.
impl Ord for ScheduledTimer {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        other
            .deadline
            .cmp(&self.deadline)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

struct TimerState {
    heap: BinaryHeap<ScheduledTimer>,
    next_seq: u64,
    shutdown: bool,
}

struct WorkerQueue {
    tasks: std::collections::VecDeque<Runnable>,
    shutdown: bool,
}

pub struct R9Dispatcher {
    main_thread_id: ThreadId,
    main_tx: Sender<MainLoopEvent>,
    bg_queue: Arc<(Mutex<WorkerQueue>, Condvar)>,
    timers: Arc<(Mutex<TimerState>, Condvar)>,
}

impl R9Dispatcher {
    /// Creates the Plan r9 GPUI dispatcher, spawning `worker_count` background executor threads
    /// and one dedicated monotonic timer-wheel thread.
    pub fn new(worker_count: usize) -> (Arc<Self>, Receiver<MainLoopEvent>, Sender<MainLoopEvent>) {
        let (main_tx, main_rx) = mpsc::channel::<MainLoopEvent>();
        let main_thread_id = thread::current().id();

        let bg_queue = Arc::new((
            Mutex::new(WorkerQueue {
                tasks: std::collections::VecDeque::with_capacity(128),
                shutdown: false,
            }),
            Condvar::new(),
        ));

        // Spawn background compute pool (`cx.background_executor()`)
        let pool_size = worker_count.max(2);
        for idx in 0..pool_size {
            let q = Arc::clone(&bg_queue);
            let _ = thread::Builder::new()
                .name(format!("r9-gpui-bg-{idx}"))
                .spawn(move || loop {
                    let task = {
                        let (lock, cvar) = &*q;
                        let mut guard = lock.lock();
                        while guard.tasks.is_empty() && !guard.shutdown {
                            cvar.wait(&mut guard);
                        }
                        if guard.shutdown && guard.tasks.is_empty() {
                            return;
                        }
                        guard.tasks.pop_front()
                    };
                    if let Some(runnable) = task {
                        runnable.run();
                    }
                });
        }

        // Spawn monotonic timer thread (`dispatch_after` / `Timer::after`)
        let timers = Arc::new((
            Mutex::new(TimerState {
                heap: BinaryHeap::new(),
                next_seq: 1,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        {
            let t_ref = Arc::clone(&timers);
            let tx_timer = main_tx.clone();
            let _ = thread::Builder::new()
                .name(String::from("r9-gpui-timer"))
                .spawn(move || loop {
                    let ready_runnable = {
                        let (lock, cvar) = &*t_ref;
                        let mut st = lock.lock();
                        loop {
                            if st.shutdown {
                                return;
                            }
                            let now = Instant::now();
                            if let Some(top) = st.heap.peek() {
                                if top.deadline <= now {
                                    break st.heap.pop().map(|t| t.runnable);
                                }
                                let wait_dur = top.deadline.saturating_duration_since(now);
                                cvar.wait_for(&mut st, wait_dur);
                            } else {
                                cvar.wait(&mut st);
                            }
                        }
                    };
                    if let Some(runnable) = ready_runnable {
                        if tx_timer
                            .send(MainLoopEvent::ForegroundRunnable(runnable))
                            .is_err()
                        {
                            return;
                        }
                    }
                });
        }

        let tx_clone = main_tx.clone();
        let dispatcher = Arc::new(Self {
            main_thread_id,
            main_tx,
            bg_queue,
            timers,
        });
        (dispatcher, main_rx, tx_clone)
    }

    pub fn sender(&self) -> Sender<MainLoopEvent> {
        self.main_tx.clone()
    }

    pub fn shutdown(&self) {
        {
            let (lock, cvar) = &*self.bg_queue;
            lock.lock().shutdown = true;
            cvar.notify_all();
        }
        {
            let (lock, cvar) = &*self.timers;
            lock.lock().shutdown = true;
            cvar.notify_all();
        }
        let _ = self.main_tx.send(MainLoopEvent::Quit);
    }
}

impl PlatformDispatcher for R9Dispatcher {
    fn is_main_thread(&self) -> bool {
        thread::current().id() == self.main_thread_id
    }

    fn dispatch(&self, runnable: Runnable, _label: Option<TaskLabel>) {
        let (lock, cvar) = &*self.bg_queue;
        lock.lock().tasks.push_back(runnable);
        cvar.notify_one();
    }

    fn dispatch_on_main_thread(&self, runnable: Runnable) {
        let _ = self
            .main_tx
            .send(MainLoopEvent::ForegroundRunnable(runnable));
    }

    fn dispatch_after(&self, duration: Duration, runnable: Runnable) {
        let deadline = Instant::now() + duration;
        let (lock, cvar) = &*self.timers;
        let mut st = lock.lock();
        let seq = st.next_seq;
        st.next_seq += 1;
        let wakes_earliest = st.heap.peek().is_none_or(|top| deadline < top.deadline);
        st.heap.push(ScheduledTimer {
            deadline,
            seq,
            runnable,
        });
        if wakes_earliest {
            cvar.notify_one();
        }
    }

    fn now(&self) -> Instant {
        Instant::now()
    }
}
```

---

## 5. `R9Display` & Plan 9 Keyboard/Chord Input Translation (`src/display.rs`, `src/keymap.rs`)

### 5.1 `R9Display` (`src/display.rs`)

```rust
// sys/src/lib/r9-gpui/src/display.rs
#![forbid(unsafe_code)]

use std::fs;
use gpui::{Bounds, DisplayId, Pixels, PlatformDisplay, Point, Size, px};
use r9_draw::geom::Rectangle;

#[derive(Clone, Debug)]
pub struct R9Display {
    id: DisplayId,
    bounds: Bounds<Pixels>,
    scale_factor: f32,
}

impl R9Display {
    pub fn from_wsys_rect(raw_id: u32, rect: Rectangle) -> Self {
        let scale_factor = fs::read_to_string("/env/ui_scale")
            .ok()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .filter(|&s| (0.5..=4.0).contains(&s))
            .unwrap_or(1.0);

        let bounds = Bounds {
            origin: Point::new(
                px((rect.min.x as f32) / scale_factor),
                px((rect.min.y as f32) / scale_factor),
            ),
            size: Size {
                width: px(((rect.dx().max(1)) as f32) / scale_factor),
                height: px(((rect.dy().max(1)) as f32) / scale_factor),
            },
        };

        Self {
            id: DisplayId(raw_id),
            bounds,
            scale_factor,
        }
    }

    #[inline]
    pub fn scale_factor(&self) -> f32 {
        self.scale_factor
    }
}

impl PlatformDisplay for R9Display {
    fn id(&self) -> DisplayId {
        self.id
    }

    fn uuid(&self) -> anyhow::Result<[u8; 16]> {
        let mut uuid = [0u8; 16];
        uuid[0..4].copy_from_slice(&b"R9DP"[..]);
        uuid[12..16].copy_from_slice(&self.id.0.to_be_bytes());
        Ok(uuid)
    }

    fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }
}
```

### 5.2 `/dev/cons` Rune & Plan 9 3-Button Mouse Bitmask Translator (`src/keymap.rs`)

Two details are essential for `gpui-kit` and `acme` (`Phase GPUI.3`) to coexist harmoniously:
1. **`gpui::Keystroke` Mapping:** Control characters (`0x01..=0x1A` when not `\t`/`\n`/`\x08`) map cleanly to `Modifiers { control: true, .. }` + lowercase ASCII key names (`ctrl-c`, `ctrl-v`, `ctrl-f`, `ctrl-s`) so every standard `gpui-kit` keybinding works immediately, while Plan 9 Private Use Area runes (`K_UP`, `K_DOWN`, `K_LEFT`, `K_RIGHT`, `K_HOME`, `K_END`, `K_PGUP`, `K_PGDOWN`, `K_F1..K_F12`) map to GPUI's canonical key strings (`"up"`, `"down"`, `"left"`, `"right"`, `"home"`, `"end"`, `"pageup"`, `"pagedown"`, `"f1".."f12"`).
2. **`Plan9RawMouseState` Shared Global Context:** Standard GPUI `MouseDownEvent` reports a single `MouseButton` (`Left`, `Middle`, `Right`), whereas Plan 9 `acme` chording (`1+2` Cut/Snarf, `1+3` Paste) requires knowing the **simultaneous 3-button bitmask** (`buttons & 0b111`). `R9Window` updates `Plan9RawMouseState` before every `dispatch_event`, allowing `Plan9ChordLayer` in `acme` to inspect exact multi-button chord transitions with zero upstream forks to `gpui-pre`!

```rust
// sys/src/lib/r9-gpui/src/keymap.rs
#![forbid(unsafe_code)]

use gpui::{Global, Keystroke, Modifiers};
use r9_draw::input::{
    K_DEL, K_DOWN, K_END, K_F1, K_F2, K_F3, K_F4, K_F5, K_F6, K_F7, K_F8, K_F9, K_F10, K_F11,
    K_F12, K_HOME, K_INS, K_LEFT, K_PGDOWN, K_PGUP, K_RIGHT, K_UP,
};

pub type Plan9ButtonMask = i32;

/// GPUI `Global` updated immediately prior to every mouse event dispatch so Plan 9 applications
/// (`acme`, `rio`) can observe simultaneous 3-button chord bitmasks (`1+2` Cut, `1+3` Paste).
#[derive(Copy, Clone, Debug, Default)]
pub struct Plan9RawMouseState {
    pub prev_buttons: Plan9ButtonMask,
    pub curr_buttons: Plan9ButtonMask,
    pub msec: u32,
}

impl Global for Plan9RawMouseState {}

/// Converts a raw UTF-8 Plan 9 `/dev/cons` rune into a `gpui::Keystroke` and optional committed `key_char`.
pub fn rune_to_gpui_keystroke(rune: char) -> Keystroke {
    let mut modifiers = Modifiers::default();

    let (key, key_char): (String, Option<String>) = match rune {
        '\u{0008}' => ("backspace".into(), None),
        '\t' => ("tab".into(), Some("\t".into())),
        '\n' | '\r' => ("enter".into(), Some("\n".into())),
        '\x1b' => ("escape".into(), None),
        K_DEL => ("delete".into(), None),
        ' ' => ("space".into(), Some(" ".into())),

        // Plan 9 Private Use Area navigation & function keys
        K_UP => ("up".into(), None),
        K_DOWN | '\u{F080}' => ("down".into(), None),
        K_LEFT => ("left".into(), None),
        K_RIGHT => ("right".into(), None),
        K_HOME => ("home".into(), None),
        K_END => ("end".into(), None),
        K_PGUP => ("pageup".into(), None),
        K_PGDOWN => ("pagedown".into(), None),
        K_INS => ("insert".into(), None),
        K_F1 => ("f1".into(), None),
        K_F2 => ("f2".into(), None),
        K_F3 => ("f3".into(), None),
        K_F4 => ("f4".into(), None),
        K_F5 => ("f5".into(), None),
        K_F6 => ("f6".into(), None),
        K_F7 => ("f7".into(), None),
        K_F8 => ("f8".into(), None),
        K_F9 => ("f9".into(), None),
        K_F10 => ("f10".into(), None),
        K_F11 => ("f11".into(), None),
        K_F12 => ("f12".into(), None),

        // ASCII control chords (`Ctrl+A` .. `Ctrl+Z`, excluding Backspace/Tab/Enter handled above)
        c @ '\x01'..='\x1a' => {
            modifiers.control = true;
            let base = ((c as u8) - 1 + b'a') as char;
            (base.to_string(), None)
        }

        // Printable uppercase ASCII
        c if c.is_ascii_uppercase() => {
            modifiers.shift = true;
            (c.to_ascii_lowercase().to_string(), Some(c.to_string()))
        }

        // All other printable ASCII & multi-byte Unicode runes
        c if !c.is_control() => {
            let s = c.to_string();
            (s.clone(), Some(s))
        }

        _ => ("unknown".into(), None),
    };

    Keystroke {
        modifiers,
        key,
        key_char,
    }
}
```

---

## 6. `R9VenusAtlas`: `#G` GPU Glyph & Icon Texture Packer (`src/atlas.rs`)

GPUI caches shaped glyph bitmaps, Lucide vector icons (`gpui-component`), and UI images in `gpui::PlatformAtlas` keyed by `AtlasKey`. `R9VenusAtlas` maintains two `2048 x 2048` `#G` `DeviceRenderTarget` Venus textures—one **`R8Unorm`** (`4 MB`, for monochrome glyphs and icons) and one **`R8G8B8A8Unorm`** (`16 MB`, for polychrome emoji, avatars, and images)—packed via `etagere::BucketedAtlasAllocator`.

Newly rasterized tiles queue into `pending_uploads` and stream into the `#G` texture via `VenusEncoder::encode_cmd_copy_buffer_to_image` at the start of the next frame's `R9VenusRenderer::draw` pass—requiring only a single `Venus` submission per frame!

```rust
// sys/src/lib/r9-gpui/src/atlas.rs
#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use etagere::{AllocId, BucketedAtlasAllocator, size2};
use gpui::{AtlasKey, AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, DevicePixels, PlatformAtlas, Point, Size};
use parking_lot::Mutex;
use r9_venus::{BlobUsage, GpuBlob, GpuContext, VenusEncoder, VkExtent2D, VkFormat, VkRect2D};

pub const ATLAS_DIM: u32 = 2048;

pub struct PendingAtlasUpload {
    pub kind: AtlasTextureKind,
    pub dst_rect: VkRect2D,
    pub bytes: Vec<u8>,
}

struct AtlasPlane {
    texture_id: AtlasTextureId,
    allocator: BucketedAtlasAllocator,
    vk_image_id: u64,
    vk_view_id: u64,
    _blob: GpuBlob,
    format: VkFormat,
    bytes_per_pixel: usize,
}

impl AtlasPlane {
    fn new(
        ctx: &Arc<GpuContext>,
        enc: &mut VenusEncoder,
        device_id: u64,
        kind: AtlasTextureKind,
        index: u32,
    ) -> anyhow::Result<Self> {
        let (format, bpp) = match kind {
            AtlasTextureKind::Monochrome => (VkFormat::R8Unorm, 1),
            AtlasTextureKind::Polychrome => (VkFormat::R8G8B8A8Unorm, 4),
        };
        let byte_size = (ATLAS_DIM as usize) * (ATLAS_DIM as usize) * bpp;
        let blob = GpuBlob::alloc(ctx, byte_size, BlobUsage::DeviceRenderTarget)
            .map_err(|e| anyhow::anyhow!("atlas GpuBlob::alloc failed: {e:?}"))?;

        let vk_image_id = ctx.alloc_venus_object_id();
        let vk_view_id = ctx.alloc_venus_object_id();

        enc.encode_bind_object_to_blob(
            device_id,
            vk_image_id,
            blob.gpu_res_id,
            format,
            VkExtent2D {
                width: ATLAS_DIM,
                height: ATLAS_DIM,
            },
        );

        Ok(Self {
            texture_id: AtlasTextureId { index, kind },
            allocator: BucketedAtlasAllocator::new(size2(ATLAS_DIM as i32, ATLAS_DIM as i32)),
            vk_image_id,
            vk_view_id,
            _blob: blob,
            format,
            bytes_per_pixel: bpp,
        })
    }
}

struct CachedTileEntry {
    tile: AtlasTile,
    alloc_id: AllocId,
}

struct AtlasInner {
    mono: AtlasPlane,
    poly: AtlasPlane,
    tiles: HashMap<AtlasKey, CachedTileEntry>,
    pending_uploads: Vec<PendingAtlasUpload>,
}

pub struct R9VenusAtlas {
    inner: Mutex<AtlasInner>,
}

impl R9VenusAtlas {
    pub fn new(
        ctx: &Arc<GpuContext>,
        enc: &mut VenusEncoder,
        device_id: u64,
    ) -> anyhow::Result<Arc<Self>> {
        let mono = AtlasPlane::new(ctx, enc, device_id, AtlasTextureKind::Monochrome, 0)?;
        let poly = AtlasPlane::new(ctx, enc, device_id, AtlasTextureKind::Polychrome, 1)?;
        Ok(Arc::new(Self {
            inner: Mutex::new(AtlasInner {
                mono,
                poly,
                tiles: HashMap::with_capacity(1024),
                pending_uploads: Vec::with_capacity(64),
            }),
        }))
    }

    pub fn texture_object_ids(&self) -> (u64, u64, u64, u64) {
        let g = self.inner.lock();
        (
            g.mono.vk_image_id,
            g.mono.vk_view_id,
            g.poly.vk_image_id,
            g.poly.vk_view_id,
        )
    }

    /// Drains newly added glyph/icon bitmaps so `R9VenusRenderer` uploads them via the frame staging ring.
    pub fn take_pending_uploads(&self) -> Vec<PendingAtlasUpload> {
        let mut g = self.inner.lock();
        core::mem::take(&mut g.pending_uploads)
    }
}

impl PlatformAtlas for R9VenusAtlas {
    fn get_or_insert_with<'a>(
        &self,
        key: &AtlasKey,
        build: &mut dyn FnMut() -> anyhow::Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
    ) -> anyhow::Result<Option<AtlasTile>> {
        {
            let g = self.inner.lock();
            if let Some(hit) = g.tiles.get(key) {
                return Ok(Some(hit.tile.clone()));
            }
        }

        let Some((size, pixel_bytes)) = build()? else {
            return Ok(None);
        };
        let w = size.width.0.max(1);
        let h = size.height.0.max(1);

        let mut g = self.inner.lock();
        if let Some(hit) = g.tiles.get(key) {
            return Ok(Some(hit.tile.clone()));
        }

        let kind = key.texture_kind();
        let bpp = match kind {
            AtlasTextureKind::Monochrome => g.mono.bytes_per_pixel,
            AtlasTextureKind::Polychrome => g.poly.bytes_per_pixel,
        };
        let expected_len = (w as usize) * (h as usize) * bpp;
        if pixel_bytes.len() < expected_len {
            anyhow::bail!(
                "atlas tile buffer underflow: got {}, need {}",
                pixel_bytes.len(),
                expected_len
            );
        }

        // Pad 1px border around allocation to prevent bilinear sampling bleed across adjacent glyphs
        let alloc_opt = match kind {
            AtlasTextureKind::Monochrome => g.mono.allocator.allocate(size2(w + 2, h + 2)),
            AtlasTextureKind::Polychrome => g.poly.allocator.allocate(size2(w + 2, h + 2)),
        };

        let alloc = match alloc_opt {
            Some(a) => a,
            None => {
                // Evict cold entries on pressure and retry once
                g.tiles.clear();
                g.mono.allocator.clear();
                g.poly.allocator.clear();
                match kind {
                    AtlasTextureKind::Monochrome => g.mono.allocator.allocate(size2(w + 2, h + 2)),
                    AtlasTextureKind::Polychrome => g.poly.allocator.allocate(size2(w + 2, h + 2)),
                }
                .ok_or_else(|| anyhow::anyhow!("2048x2048 Venus atlas exhausted for {w}x{h} tile"))?
            }
        };

        let x = alloc.rectangle.min.x + 1;
        let y = alloc.rectangle.min.y + 1;
        let texture_id = match kind {
            AtlasTextureKind::Monochrome => g.mono.texture_id,
            AtlasTextureKind::Polychrome => g.poly.texture_id,
        };

        let tile = AtlasTile {
            texture_id,
            tile_id: gpui::TileId(alloc.id.serialize()),
            padding: 1,
            bounds: Bounds {
                origin: Point::new(DevicePixels(x), DevicePixels(y)),
                size: Size {
                    width: DevicePixels(w),
                    height: DevicePixels(h),
                },
            },
        };

        g.pending_uploads.push(PendingAtlasUpload {
            kind,
            dst_rect: VkRect2D {
                x,
                y,
                width: w as u32,
                height: h as u32,
            },
            bytes: pixel_bytes[..expected_len].to_vec(),
        });

        g.tiles.insert(
            key.clone(),
            CachedTileEntry {
                tile: tile.clone(),
                alloc_id: alloc.id,
            },
        );

        Ok(Some(tile))
    }

    fn remove(&self, key: &AtlasKey) {
        let mut g = self.inner.lock();
        if let Some(removed) = g.tiles.remove(key) {
            match removed.tile.texture_id.kind {
                AtlasTextureKind::Monochrome => g.mono.allocator.deallocate(removed.alloc_id),
                AtlasTextureKind::Polychrome => g.poly.allocator.deallocate(removed.alloc_id),
            }
        }
    }
}
```

---

## 7. `R9TextSystem`: 100% Pure-Rust OpenType Shaping & Rasterization (`src/text_system.rs`)

`gpui-kit` relies on `PlatformTextSystem` to measure proportional UI fonts (menus, buttons, dialogs, Markdown headings) and monospace code fonts (`acme`'s 200K-line rope editor and embedded terminals). `R9TextSystem` uses pure-Rust **`swash`** (`FontRef`, `ShapeContext`, `ScaleContext`, `Render`) so OpenType kerning, ligatures, bold/italic synthesis, and anti-aliased `Mask` / `Color` glyph bitmaps execute in 100% safe Rust without `fontconfig`, `freetype`, `harfbuzz`, or `mmap`.

On initialization, `R9TextSystem` loads any `.ttf` / `.otf` files present in `/lib/font/ttf/` (e.g., `JetBrainsMono-Regular.ttf`, `Inter-Regular.ttf` shipped in the r9 rootfs/initrd) and always registers a built-in fallback TTF slice so early boot binaries render text even on an empty ramdisk.

```rust
// sys/src/lib/r9-gpui/src/text_system.rs
#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use gpui::{
    Bounds, DevicePixels, Font, FontFallbacks, FontFeatures, FontId, FontMetrics,
    FontRun, FontStyle, FontWeight, GlyphId, LineLayout, Pixels, PlatformTextSystem, Point,
    RenderGlyphParams, ShapedGlyph, ShapedRun, SharedString, Size, SUBPIXEL_VARIANTS, px,
};
use parking_lot::RwLock;
use smallvec::SmallVec;
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::shape::ShapeContext;
use swash::zeno::Format;
use swash::{CacheKey, FontRef};

struct LoadedFontFace {
    family: String,
    weight: u16,
    italic: bool,
    is_monospace: bool,
    bytes: Arc<Vec<u8>>,
    face_index: usize,
    cache_key: CacheKey,
}

impl LoadedFontFace {
    fn as_font_ref(&self) -> Option<FontRef<'_>> {
        FontRef::from_index(&self.bytes, self.face_index)
    }
}

struct TextSystemState {
    faces: Vec<LoadedFontFace>,
    family_map: HashMap<String, Vec<FontId>>,
    shaper: ShapeContext,
    scaler: ScaleContext,
}

pub struct R9TextSystem {
    state: RwLock<TextSystemState>,
}

/// Embedded compact monospace TrueType font placed at `sys/src/lib/r9-gpui/assets/r9-mono-fallback.ttf`
/// (e.g. DejaVuSansMono / JetBrainsMono subset) ensuring zero-disk early boot resilience.
const EMBEDDED_FALLBACK_MONO_TTF: &[u8] = include_bytes!("../assets/r9-mono-fallback.ttf");

impl R9TextSystem {
    pub fn new() -> Arc<Self> {
        let sys = Arc::new(Self {
            state: RwLock::new(TextSystemState {
                faces: Vec::new(),
                family_map: HashMap::new(),
                shaper: ShapeContext::new(),
                scaler: ScaleContext::new(),
            }),
        });

        // 1. Register built-in fallback monospace font (`FontId(0)`)
        let _ = sys.add_fonts(vec![Cow::Borrowed(EMBEDDED_FALLBACK_MONO_TTF)]);

        // 2. Scan `/lib/font/ttf/` in the Plan 9 namespace for system UI & editor fonts
        sys.load_namespace_font_dir("/lib/font/ttf");
        sys
    }

    pub fn load_namespace_font_dir(&self, dir_path: &str) {
        let Ok(entries) = fs::read_dir(Path::new(dir_path)) else {
            return;
        };
        let mut blobs = Vec::new();
        for entry in entries.flatten() {
            let p = entry.path();
            let is_font = p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| matches!(ext, "ttf" | "TTF" | "otf" | "OTF"));
            if is_font {
                if let Ok(bytes) = fs::read(&p) {
                    blobs.push(Cow::Owned(bytes));
                }
            }
        }
        if !blobs.is_empty() {
            let _ = self.add_fonts(blobs);
        }
    }
}

impl PlatformTextSystem for R9TextSystem {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> anyhow::Result<()> {
        let mut st = self.state.write();
        for font_cow in fonts {
            let shared_bytes = Arc::new(font_cow.into_owned());
            let Some(fref) = FontRef::from_index(&shared_bytes, 0) else {
                continue;
            };
            let attrs = fref.attributes();
            let weight = attrs.weight().0;
            let italic = attrs.style() != swash::Style::Normal;

            let family = fref
                .localized_strings()
                .find_by_id(swash::StringId::Family, None)
                .map(|s| s.chars().collect::<String>())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| String::from("r9-mono"));

            let lower_fam = family.to_ascii_lowercase();
            let is_monospace =
                lower_fam.contains("mono") || lower_fam.contains("code") || lower_fam.contains("fixed");

            let id = FontId(st.faces.len());
            st.faces.push(LoadedFontFace {
                family: family.clone(),
                weight,
                italic,
                is_monospace,
                cache_key: fref.key,
                bytes: shared_bytes,
                face_index: 0,
            });
            st.family_map.entry(lower_fam).or_default().push(id);
        }
        Ok(())
    }

    fn all_font_names(&self) -> Vec<String> {
        let st = self.state.read();
        let mut names: Vec<String> = st.faces.iter().map(|f| f.family.clone()).collect();
        names.sort();
        names.dedup();
        names
    }

    fn font_id(&self, descriptor: &Font) -> anyhow::Result<FontId> {
        let st = self.state.read();
        if st.faces.is_empty() {
            anyhow::bail!("no fonts registered in R9TextSystem");
        }

        let target_fam = descriptor.family.as_ref().to_ascii_lowercase();
        let want_italic = matches!(descriptor.style, FontStyle::Italic | FontStyle::Oblique);
        let want_weight = descriptor.weight.0 as i32;

        let candidates: Vec<FontId> = match target_fam.as_str() {
            ".systemuifont" | "system-ui" | "sans-serif" => st
                .faces
                .iter()
                .enumerate()
                .filter(|(_, f)| !f.is_monospace)
                .map(|(i, _)| FontId(i))
                .collect(),
            "monospace" | "ui-monospace" => st
                .faces
                .iter()
                .enumerate()
                .filter(|(_, f)| f.is_monospace)
                .map(|(i, _)| FontId(i))
                .collect(),
            exact => st.family_map.get(exact).cloned().unwrap_or_default(),
        };

        let pool: Vec<FontId> = if candidates.is_empty() {
            (0..st.faces.len()).map(FontId).collect()
        } else {
            candidates
        };

        let best = pool
            .into_iter()
            .min_by_key(|id| {
                let face = &st.faces[id.0];
                let style_penalty = if face.italic == want_italic { 0 } else { 500 };
                let weight_diff = (face.weight as i32 - want_weight).abs();
                style_penalty + weight_diff
            })
            .unwrap_or(FontId(0));

        Ok(best)
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        let st = self.state.read();
        let Some(face) = st.faces.get(font_id.0) else {
            return default_fallback_metrics();
        };
        let Some(fref) = face.as_font_ref() else {
            return default_fallback_metrics();
        };
        let m = fref.metrics(&[]);
        FontMetrics {
            units_per_em: m.units_per_em as u32,
            ascent: m.ascent,
            descent: -m.descent, // GPUI convention: descent is negative downward offset
            line_gap: m.leading,
            underline_position: m.underline_offset,
            underline_thickness: m.stroke_size.max(1.0),
            cap_height: m.cap_height,
            x_height: m.x_height,
            bounding_box: Bounds {
                origin: Point::new(0.0, -m.descent),
                size: Size {
                    width: m.max_width,
                    height: m.ascent + m.descent,
                },
            },
        }
    }

    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> anyhow::Result<Bounds<f32>> {
        let st = self.state.read();
        let face = st
            .faces
            .get(font_id.0)
            .ok_or_else(|| anyhow::anyhow!("invalid FontId"))?;
        let fref = face
            .as_font_ref()
            .ok_or_else(|| anyhow::anyhow!("corrupt FontRef"))?;
        let gm = fref.glyph_metrics(&[]);
        let gid = glyph_id.0 as u16;
        let adv = gm.advance_width(gid);
        let m = fref.metrics(&[]);
        Ok(Bounds {
            origin: Point::new(0.0, -m.descent),
            size: Size {
                width: adv,
                height: m.ascent + m.descent,
            },
        })
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> anyhow::Result<Size<f32>> {
        let st = self.state.read();
        let face = st
            .faces
            .get(font_id.0)
            .ok_or_else(|| anyhow::anyhow!("invalid FontId"))?;
        let fref = face
            .as_font_ref()
            .ok_or_else(|| anyhow::anyhow!("corrupt FontRef"))?;
        let gm = fref.glyph_metrics(&[]);
        Ok(Size {
            width: gm.advance_width(glyph_id.0 as u16),
            height: 0.0,
        })
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        let st = self.state.read();
        let face = st.faces.get(font_id.0)?;
        let fref = face.as_font_ref()?;
        let id = fref.charmap().map(ch);
        if id == 0 {
            None
        } else {
            Some(GlyphId(id as u32))
        }
    }

    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> anyhow::Result<Bounds<DevicePixels>> {
        let (_, bounds, _) = self.rasterize_swash_glyph(params)?;
        Ok(bounds)
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> anyhow::Result<(Size<DevicePixels>, Vec<u8>)> {
        let (size, _, pixels) = self.rasterize_swash_glyph(params)?;
        if size.width.0 <= 0 || size.height.0 <= 0 {
            return Ok((
                Size {
                    width: DevicePixels(raster_bounds.size.width.0.max(1)),
                    height: DevicePixels(raster_bounds.size.height.0.max(1)),
                },
                vec![0u8; 4],
            ));
        }
        Ok((size, pixels))
    }

    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        let mut st = self.state.write();
        let px_size = font_size.0.max(1.0);
        let mut shaped_runs = Vec::with_capacity(runs.len());
        let mut pen_x = 0.0f32;
        let mut max_ascent = px_size * 0.8;
        let mut max_descent = px_size * 0.2;
        let mut byte_cursor = 0usize;

        for run in runs {
            let end_byte = (byte_cursor + run.len).min(text.len());
            if byte_cursor >= end_byte {
                continue;
            }
            let slice = &text[byte_cursor..end_byte];
            let font_id = if run.font_id.0 < st.faces.len() {
                run.font_id
            } else {
                FontId(0)
            };

            let face_bytes = Arc::clone(&st.faces[font_id.0].bytes);
            let face_idx = st.faces[font_id.0].face_index;
            let mut glyphs = SmallVec::new();

            if let Some(fref) = FontRef::from_index(&face_bytes, face_idx) {
                let m = fref.metrics(&[]).scale(px_size);
                max_ascent = max_ascent.max(m.ascent);
                max_descent = max_descent.max(m.descent);

                let mut builder = st.shaper.builder(fref).size(px_size).build();
                builder.add_str(slice);

                let base_byte = byte_cursor;
                builder.shape_with(|cluster| {
                    let cluster_byte_index = base_byte + (cluster.source.start as usize);
                    for g in cluster.glyphs {
                        let pos = Point::new(px(pen_x + g.x), px(-g.y));
                        glyphs.push(ShapedGlyph {
                            id: GlyphId(g.id as u32),
                            position: pos,
                            index: cluster_byte_index,
                            is_emoji: false,
                        });
                        pen_x += g.advance;
                    }
                });
            }

            shaped_runs.push(ShapedRun { font_id, glyphs });
            byte_cursor = end_byte;
        }

        LineLayout {
            font_size,
            width: px(pen_x),
            ascent: px(max_ascent),
            descent: px(max_descent),
            runs: shaped_runs,
            len: text.len(),
        }
    }
}

impl R9TextSystem {
    fn rasterize_swash_glyph(
        &self,
        params: &RenderGlyphParams,
    ) -> anyhow::Result<(Size<DevicePixels>, Bounds<DevicePixels>, Vec<u8>)> {
        let mut st = self.state.write();
        let font_idx = params.font_id.0;
        let face = st
            .faces
            .get(font_idx)
            .ok_or_else(|| anyhow::anyhow!("unknown FontId {}", font_idx))?;
        let face_bytes = Arc::clone(&face.bytes);
        let face_index = face.face_index;

        let fref = FontRef::from_index(&face_bytes, face_index)
            .ok_or_else(|| anyhow::anyhow!("invalid TTF data"))?;

        let scaled_px = params.font_size.0 * params.scale_factor;
        let subpx_x = (params.subpixel_variant.x as f32) / (SUBPIXEL_VARIANTS as f32);
        let subpx_y = (params.subpixel_variant.y as f32) / (SUBPIXEL_VARIANTS as f32);

        let mut scaler = st
            .scaler
            .builder(fref)
            .size(scaled_px)
            .hint(true)
            .build();

        let source_order = [
            Source::ColorOutline(0),
            Source::ColorBitmap(StrikeWith::BestFit),
            Source::Outline,
        ];
        let format = if params.is_emoji {
            Format::CustomSubpixel([0.0, 0.0, 0.0])
        } else {
            Format::Alpha
        };

        let Some(img) = Render::new(&source_order)
            .format(format)
            .offset(swash::zeno::Vector::new(subpx_x, subpx_y))
            .render(&mut scaler, params.glyph_id.0 as u16)
        else {
            let empty_sz = Size {
                width: DevicePixels(1),
                height: DevicePixels(1),
            };
            let empty_b = Bounds {
                origin: Point::new(DevicePixels(0), DevicePixels(0)),
                size: empty_sz,
            };
            return Ok((empty_sz, empty_b, vec![0u8; if params.is_emoji { 4 } else { 1 }]));
        };

        let w = (img.placement.width as i32).max(1);
        let h = (img.placement.height as i32).max(1);
        let size = Size {
            width: DevicePixels(w),
            height: DevicePixels(h),
        };
        let bounds = Bounds {
            origin: Point::new(
                DevicePixels(img.placement.left),
                DevicePixels(-img.placement.top),
            ),
            size,
        };
        Ok((size, bounds, img.data))
    }
}

fn default_fallback_metrics() -> FontMetrics {
    FontMetrics {
        units_per_em: 1000,
        ascent: 800.0,
        descent: -200.0,
        line_gap: 0.0,
        underline_position: -100.0,
        underline_thickness: 50.0,
        cap_height: 700.0,
        x_height: 500.0,
        bounding_box: Bounds {
            origin: Point::new(0.0, -200.0),
            size: Size {
                width: 600.0,
                height: 1000.0,
            },
        },
    }
}

#[allow(dead_code)]
type _UnusedFontTypes = (FontFallbacks, FontFeatures, FontWeight, SharedString);
```

---

## 8. Offline WGSL -> SPIR-V Shaders & Safe Instance Serializer (`shaders/*.wgsl`, `src/shaders.rs`)

GPUI's `Scene` contains six primitive families sorted back-to-front by `DrawOrder`. Instead of dragging `naga` or `shaderc` into the runtime Plan r9 binary, `xtask` pre-compiles six concise WGSL shaders offline into `.spv` binaries embedded via `include_bytes!`, and `src/shaders.rs` serializes GPUI's primitive structs into 16-byte-aligned `std430` storage-buffer records inside `MappedBlob` with `#![forbid(unsafe_code)]`.

### 8.1 Core SDF WGSL Shader Sources (`sys/src/lib/r9-gpui/shaders/quad.wgsl`, `mono_sprite.wgsl`, `shadow.wgsl`)

```wgsl
// sys/src/lib/r9-gpui/shaders/quad.wgsl
struct PushConstants {
    viewport_size: vec2<f32>,
    base_byte_offset: u32,
    aux_flag: u32,
}
var<push_constant> pc: PushConstants;

struct GpuQuad {
    bounds_xywh: vec4<f32>,        // x, y, width, height in device pixels
    clip_xywh: vec4<f32>,          // content_mask clip bounds (x, y, w, h)
    bg_rgba: vec4<f32>,            // premultiplied linear/sRGB fill color
    border_rgba: vec4<f32>,        // border stroke color
    corner_radii: vec4<f32>,       // top_left, top_right, bottom_right, bottom_left
    border_widths: vec4<f32>,      // top, right, bottom, left
}

@group(0) @binding(0) var<storage, read> quads: array<GpuQuad>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) pixel_pt: vec2<f32>,
    @location(1) @interpolate(flat) inst_idx: u32,
}

fn pick_corner_radius(p: vec2<f32>, r: vec4<f32>) -> f32 {
    // r = (tl, tr, br, bl)
    let right = select(r.x, r.y, p.x > 0.0);
    let right_bot = select(r.w, r.z, p.x > 0.0);
    return select(right, right_bot, p.y > 0.0);
}

fn sdf_rounded_box(p: vec2<f32>, half_ext: vec2<f32>, radii: vec4<f32>) -> f32 {
    let rad = min(pick_corner_radius(p, radii), min(half_ext.x, half_ext.y));
    let q = abs(p) - half_ext + vec2<f32>(rad, rad);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0, 0.0))) - rad;
}

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    let q = quads[iid];
    let uv = vec2<f32>(f32(vid & 1u), f32((vid >> 1u) & 1u));
    let px_pos = q.bounds_xywh.xy + uv * q.bounds_xywh.zw;
    let ndc = (px_pos / pc.viewport_size) * 2.0 - vec2<f32>(1.0, 1.0);

    var out: VsOut;
    out.pos = vec4<f32>(ndc.x, ndc.y, 0.0, 1.0);
    out.pixel_pt = px_pos;
    out.inst_idx = iid;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let q = quads[in.inst_idx];

    // Enforce GPUI hierarchical content_mask clip rectangle
    let clip_max = q.clip_xywh.xy + q.clip_xywh.zw;
    if (in.pixel_pt.x < q.clip_xywh.x || in.pixel_pt.y < q.clip_xywh.y ||
        in.pixel_pt.x > clip_max.x   || in.pixel_pt.y > clip_max.y) {
        discard;
    }

    let half_ext = q.bounds_xywh.zw * 0.5;
    let center = q.bounds_xywh.xy + half_ext;
    let rel_p = in.pixel_pt - center;

    let outer_d = sdf_rounded_box(rel_p, half_ext, q.corner_radii);
    let outer_cov = clamp(0.5 - outer_d, 0.0, 1.0);
    if (outer_cov <= 0.0) {
        discard;
    }

    // Asymmetric inset box for top/right/bottom/left borders
    let inset_min = q.bounds_xywh.xy + vec2<f32>(q.border_widths.w, q.border_widths.x);
    let inset_max = (q.bounds_xywh.xy + q.bounds_xywh.zw) - vec2<f32>(q.border_widths.y, q.border_widths.z);
    let inner_half = max((inset_max - inset_min) * 0.5, vec2<f32>(0.0, 0.0));
    let inner_center = (inset_min + inset_max) * 0.5;
    let inner_radii = max(q.corner_radii - vec4<f32>(q.border_widths.x), vec4<f32>(0.0));

    let inner_d = sdf_rounded_box(in.pixel_pt - inner_center, inner_half, inner_radii);
    let fill_mix = clamp(0.5 - inner_d, 0.0, 1.0);

    let color = mix(q.border_rgba, q.bg_rgba, fill_mix);
    return vec4<f32>(color.rgb * color.a * outer_cov, color.a * outer_cov);
}
```

```wgsl
// sys/src/lib/r9-gpui/shaders/mono_sprite.wgsl
struct PushConstants {
    viewport_size: vec2<f32>,
    atlas_dim: f32,
    pad0: u32,
}
var<push_constant> pc: PushConstants;

struct GpuMonoSprite {
    bounds_xywh: vec4<f32>,
    clip_xywh: vec4<f32>,
    tile_xywh: vec4<f32>,          // Atlas pixel coordinates in 2048x2048 R8Unorm texture
    tint_rgba: vec4<f32>,          // Premultiplied glyph/icon HSLA->RGBA color
    transform_mat: vec4<f32>,      // 2x2 rotation/scale matrix (m00, m01, m10, m11)
}

@group(0) @binding(0) var<storage, read> sprites: array<GpuMonoSprite>;
@group(0) @binding(1) var mono_tex: texture_2d<f32>;
@group(0) @binding(2) var tex_sampler: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) pixel_pt: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) @interpolate(flat) inst_idx: u32,
}

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> VsOut {
    let s = sprites[iid];
    let corner = vec2<f32>(f32(vid & 1u), f32((vid >> 1u) & 1u));
    let center = s.bounds_xywh.xy + s.bounds_xywh.zw * 0.5;
    let local = (corner - vec2<f32>(0.5, 0.5)) * s.bounds_xywh.zw;
    let rotated = vec2<f32>(
        local.x * s.transform_mat.x + local.y * s.transform_mat.y,
        local.x * s.transform_mat.z + local.y * s.transform_mat.w,
    );
    let px_pos = center + rotated;
    let ndc = (px_pos / pc.viewport_size) * 2.0 - vec2<f32>(1.0, 1.0);

    var out: VsOut;
    out.pos = vec4<f32>(ndc.x, ndc.y, 0.0, 1.0);
    out.pixel_pt = px_pos;
    out.uv = (s.tile_xywh.xy + corner * s.tile_xywh.zw) / pc.atlas_dim;
    out.inst_idx = iid;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let s = sprites[in.inst_idx];
    let clip_max = s.clip_xywh.xy + s.clip_xywh.zw;
    if (in.pixel_pt.x < s.clip_xywh.x || in.pixel_pt.y < s.clip_xywh.y ||
        in.pixel_pt.x > clip_max.x   || in.pixel_pt.y > clip_max.y) {
        discard;
    }
    let mask_alpha = textureSample(mono_tex, tex_sampler, in.uv).r;
    let a = s.tint_rgba.a * mask_alpha;
    return vec4<f32>(s.tint_rgba.rgb * a, a);
}
```

### 8.2 Safe Byte Serializer for `MappedBlob` Instance Buffers (`src/shaders.rs`)

Instead of `unsafe { core::slice::from_raw_parts(...) }` transmuting GPUI structs, `InstanceWriter` serializes every `Quad`, `Shadow`, `Underline`, `MonochromeSprite`, `PolychromeSprite`, and `Path` vertex into exact `std430` little-endian `f32` columns inside `MappedBlob::as_mut_slice()`, keeping `r9-gpui` 100% `#![forbid(unsafe_code)]` and immune to `#[repr(Rust)]` field reordering across compiler upgrades!

```rust
// sys/src/lib/r9-gpui/src/shaders.rs
#![forbid(unsafe_code)]

use gpui::{
    Bounds, Corners, Edges, Hsla, MonochromeSprite, PolychromeSprite, Quad, Rgba, ScaledPixels,
    Shadow, Underline,
};

// Offline pre-compiled SPIR-V modules built via `naga` during `cargo xtask std`
pub const QUAD_VERT_SPV: &[u8]        = include_bytes!("../shaders/spv/quad.vert.spv");
pub const QUAD_FRAG_SPV: &[u8]        = include_bytes!("../shaders/spv/quad.frag.spv");
pub const SHADOW_VERT_SPV: &[u8]      = include_bytes!("../shaders/spv/shadow.vert.spv");
pub const SHADOW_FRAG_SPV: &[u8]      = include_bytes!("../shaders/spv/shadow.frag.spv");
pub const UNDERLINE_VERT_SPV: &[u8]   = include_bytes!("../shaders/spv/underline.vert.spv");
pub const UNDERLINE_FRAG_SPV: &[u8]   = include_bytes!("../shaders/spv/underline.frag.spv");
pub const PATH_VERT_SPV: &[u8]        = include_bytes!("../shaders/spv/path.vert.spv");
pub const PATH_FRAG_SPV: &[u8]        = include_bytes!("../shaders/spv/path.frag.spv");
pub const MONO_SPRITE_VERT_SPV: &[u8] = include_bytes!("../shaders/spv/mono_sprite.vert.spv");
pub const MONO_SPRITE_FRAG_SPV: &[u8] = include_bytes!("../shaders/spv/mono_sprite.frag.spv");
pub const POLY_SPRITE_VERT_SPV: &[u8] = include_bytes!("../shaders/spv/poly_sprite.vert.spv");
pub const POLY_SPRITE_FRAG_SPV: &[u8] = include_bytes!("../shaders/spv/poly_sprite.frag.spv");

pub const GPU_QUAD_STRIDE: usize        = 96; // 6 x vec4<f32>
pub const GPU_SHADOW_STRIDE: usize      = 80; // 5 x vec4<f32>
pub const GPU_UNDERLINE_STRIDE: usize   = 64; // 4 x vec4<f32>
pub const GPU_MONO_SPRITE_STRIDE: usize = 80; // 5 x vec4<f32>
pub const GPU_POLY_SPRITE_STRIDE: usize = 80; // 5 x vec4<f32>
pub const GPU_PATH_VERTEX_STRIDE: usize = 32; // 2 x vec4<f32>

/// Linear allocator writing 256-byte-aligned SSBO slices and atlas uploads into a `MappedBlob`.
pub struct StagingCursor<'a> {
    dst: &'a mut [u8],
    pos: usize,
}

impl<'a> StagingCursor<'a> {
    pub fn new(dst: &'a mut [u8]) -> Self {
        Self { dst, pos: 0 }
    }

    #[inline]
    pub fn align_to(&mut self, align: usize) {
        let mask = align - 1;
        self.pos = (self.pos + mask) & !mask;
    }

    #[inline]
    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn push_raw_aligned(&mut self, align: usize, bytes: &[u8]) -> Option<u64> {
        self.align_to(align);
        if self.pos + bytes.len() > self.dst.len() {
            return None;
        }
        let start = self.pos;
        self.dst[start..start + bytes.len()].copy_from_slice(bytes);
        self.pos += bytes.len();
        Some(start as u64)
    }

    #[inline]
    fn put_f32(&mut self, v: f32) {
        if self.pos + 4 <= self.dst.len() {
            self.dst[self.pos..self.pos + 4].copy_from_slice(&v.to_le_bytes());
            self.pos += 4;
        }
    }

    #[inline]
    fn put_bounds(&mut self, b: Bounds<ScaledPixels>) {
        self.put_f32(b.origin.x.0);
        self.put_f32(b.origin.y.0);
        self.put_f32(b.size.width.0);
        self.put_f32(b.size.height.0);
    }

    #[inline]
    fn put_hsla(&mut self, c: Hsla) {
        let rgba: Rgba = c.into();
        self.put_f32(rgba.r);
        self.put_f32(rgba.g);
        self.put_f32(rgba.b);
        self.put_f32(rgba.a);
    }

    #[inline]
    fn put_corners(&mut self, c: Corners<ScaledPixels>) {
        self.put_f32(c.top_left.0);
        self.put_f32(c.top_right.0);
        self.put_f32(c.bottom_right.0);
        self.put_f32(c.bottom_left.0);
    }

    #[inline]
    fn put_edges(&mut self, e: Edges<ScaledPixels>) {
        self.put_f32(e.top.0);
        self.put_f32(e.right.0);
        self.put_f32(e.bottom.0);
        self.put_f32(e.left.0);
    }

    pub fn write_quads(&mut self, quads: &[Quad]) -> Option<u64> {
        self.align_to(256);
        let needed = quads.len() * GPU_QUAD_STRIDE;
        if self.pos + needed > self.dst.len() {
            return None;
        }
        let base = self.pos as u64;
        for q in quads {
            self.put_bounds(q.bounds);
            self.put_bounds(q.content_mask.bounds);
            // Solid background color (`Background` resolves solid HSLA or gradient midpoint)
            let bg_hsla = q.background.solid_color_or_fallback();
            self.put_hsla(bg_hsla);
            self.put_hsla(q.border_color);
            self.put_corners(q.corner_radii);
            self.put_edges(q.border_widths);
        }
        Some(base)
    }

    pub fn write_shadows(&mut self, shadows: &[Shadow]) -> Option<u64> {
        self.align_to(256);
        let needed = shadows.len() * GPU_SHADOW_STRIDE;
        if self.pos + needed > self.dst.len() {
            return None;
        }
        let base = self.pos as u64;
        for s in shadows {
            self.put_bounds(s.bounds);
            self.put_bounds(s.content_mask.bounds);
            self.put_hsla(s.color);
            self.put_corners(s.corner_radii);
            self.put_f32(s.blur_radius.0);
            self.put_f32(0.0);
            self.put_f32(0.0);
            self.put_f32(0.0);
        }
        Some(base)
    }

    pub fn write_underlines(&mut self, underlines: &[Underline]) -> Option<u64> {
        self.align_to(256);
        let needed = underlines.len() * GPU_UNDERLINE_STRIDE;
        if self.pos + needed > self.dst.len() {
            return None;
        }
        let base = self.pos as u64;
        for u in underlines {
            self.put_bounds(u.bounds);
            self.put_bounds(u.content_mask.bounds);
            self.put_hsla(u.color);
            self.put_f32(u.thickness.0);
            self.put_f32(if u.wavy != 0 { 1.0 } else { 0.0 });
            self.put_f32(0.0);
            self.put_f32(0.0);
        }
        Some(base)
    }

    pub fn write_mono_sprites(&mut self, sprites: &[MonochromeSprite]) -> Option<u64> {
        self.align_to(256);
        let needed = sprites.len() * GPU_MONO_SPRITE_STRIDE;
        if self.pos + needed > self.dst.len() {
            return None;
        }
        let base = self.pos as u64;
        for s in sprites {
            self.put_bounds(s.bounds);
            self.put_bounds(s.content_mask.bounds);
            self.put_f32(s.tile.bounds.origin.x.0 as f32);
            self.put_f32(s.tile.bounds.origin.y.0 as f32);
            self.put_f32(s.tile.bounds.size.width.0 as f32);
            self.put_f32(s.tile.bounds.size.height.0 as f32);
            self.put_hsla(s.color);
            // 2x2 transformation matrix (`TransformationMatrix` defaults to identity `[1, 0, 0, 1]`)
            self.put_f32(s.transformation.rotation_scale[0][0]);
            self.put_f32(s.transformation.rotation_scale[0][1]);
            self.put_f32(s.transformation.rotation_scale[1][0]);
            self.put_f32(s.transformation.rotation_scale[1][1]);
        }
        Some(base)
    }

    pub fn write_poly_sprites(&mut self, sprites: &[PolychromeSprite]) -> Option<u64> {
        self.align_to(256);
        let needed = sprites.len() * GPU_POLY_SPRITE_STRIDE;
        if self.pos + needed > self.dst.len() {
            return None;
        }
        let base = self.pos as u64;
        for s in sprites {
            self.put_bounds(s.bounds);
            self.put_bounds(s.content_mask.bounds);
            self.put_f32(s.tile.bounds.origin.x.0 as f32);
            self.put_f32(s.tile.bounds.origin.y.0 as f32);
            self.put_f32(s.tile.bounds.size.width.0 as f32);
            self.put_f32(s.tile.bounds.size.height.0 as f32);
            self.put_corners(s.corner_radii);
            self.put_f32(s.opacity);
            self.put_f32(if s.grayscale { 1.0 } else { 0.0 });
            self.put_f32(0.0);
            self.put_f32(0.0);
        }
        Some(base)
    }
}

/// Extension trait extracting a solid `Hsla` from `gpui::Background` variants cleanly.
trait BackgroundColorExt {
    fn solid_color_or_fallback(&self) -> Hsla;
}

impl BackgroundColorExt for gpui::Background {
    #[inline]
    fn solid_color_or_fallback(&self) -> Hsla {
        self.color()
    }
}
```

---

## 9. `R9VenusRenderer`: `#G` `gpui::Scene` Pipeline Executor (`src/renderer.rs`)

`R9VenusRenderer` owns:
1. Double-buffered `#G` `DeviceRenderTarget` color attachments (`front_target` and `back_target`, each carrying its own shareable 32-bit `gpu_res_id`) so `rio` composites the finished front buffer tear-free while GPUI draws the next frame into the back buffer.
2. An 8 MB `MappedBlob` (`segattach(SG_SHARED)`) staging ring holding both newly uploaded `R9VenusAtlas` glyph/icon tiles and all per-frame `Scene` primitive instances.
3. Six compiled Venus graphics pipelines (`quad_pipe`, `shadow_pipe`, `path_pipe`, `underline_pipe`, `mono_sprite_pipe`, `poly_sprite_pipe`) plus an `external_surfaces` table allowing `rio` (`Phase GPUI.2`) to bind any client window's or `r9SL` Linux Wayland window's `gpu_res_id` straight into a `PrimitiveBatch::Surfaces` / `PolychromeSprites` draw!

```rust
// sys/src/lib/r9-gpui/src/renderer.rs
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{AtlasTextureKind, PrimitiveBatch, Scene};
use r9_venus::{
    BlobUsage, GpuBlob, GpuContext, GpuResId, MappedBlob, VenusEncoder, VkExtent2D, VkFormat,
    VkRect2D,
};

use crate::atlas::{ATLAS_DIM, R9VenusAtlas};
use crate::shaders::*;

const STAGING_RING_BYTES: usize = 8 * 1024 * 1024; // 8 MB shared `segattach` ring per window

#[derive(Copy, Clone, Debug)]
pub struct ExternalSurfaceBinding {
    pub gpu_res_id: GpuResId,
    pub width: u32,
    pub height: u32,
}

struct RenderTargetSlot {
    blob: GpuBlob,
    vk_image_id: u64,
    vk_view_id: u64,
    extent: VkExtent2D,
}

impl RenderTargetSlot {
    fn allocate(
        ctx: &Arc<GpuContext>,
        enc: &mut VenusEncoder,
        device_id: u64,
        width: u32,
        height: u32,
    ) -> anyhow::Result<Self> {
        let w = width.max(1);
        let h = height.max(1);
        let byte_len = (w as usize) * (h as usize) * 4;
        let blob = GpuBlob::alloc(ctx, byte_len, BlobUsage::DeviceRenderTarget)
            .map_err(|e| anyhow::anyhow!("RenderTarget GpuBlob::alloc failed: {e:?}"))?;

        let vk_image_id = ctx.alloc_venus_object_id();
        let vk_view_id = ctx.alloc_venus_object_id();
        let extent = VkExtent2D {
            width: w,
            height: h,
        };
        enc.encode_bind_object_to_blob(
            device_id,
            vk_image_id,
            blob.gpu_res_id,
            VkFormat::B8G8R8A8Unorm,
            extent,
        );

        Ok(Self {
            blob,
            vk_image_id,
            vk_view_id,
            extent,
        })
    }
}

pub struct R9VenusRenderer {
    ctx: Arc<GpuContext>,
    atlas: Arc<R9VenusAtlas>,
    device_id: u64,
    queue_id: u64,
    pipeline_layout_id: u64,
    staging_vk_buf_id: u64,
    staging_mem: MappedBlob,
    descriptor_set_id: u64,

    // 6 pre-compiled GPUI SPIR-V graphics pipelines
    quad_pipe: u64,
    shadow_pipe: u64,
    underline_pipe: u64,
    path_pipe: u64,
    mono_sprite_pipe: u64,
    poly_sprite_pipe: u64,

    targets: [RenderTargetSlot; 2],
    back_idx: usize,
    encoder: VenusEncoder,

    // Zero-copy external `#G` Venus surface bindings (used by `rio` for client & `r9SL` Wayland windows)
    external_surfaces: HashMap<GpuResId, (u64, VkExtent2D)>,
}

impl R9VenusRenderer {
    pub fn new(
        ctx: Arc<GpuContext>,
        atlas: Arc<R9VenusAtlas>,
        device_id: u64,
        queue_id: u64,
        width: u32,
        height: u32,
    ) -> anyhow::Result<Self> {
        let mut enc = VenusEncoder::with_capacity(32768);

        // 1. Allocate 8 MB `segattach(SG_SHARED)` staging ring for per-frame instances & glyph uploads
        let staging_raw = GpuBlob::alloc(&ctx, STAGING_RING_BYTES, BlobUsage::HostMappableStaging)
            .map_err(|e| anyhow::anyhow!("staging GpuBlob::alloc failed: {e:?}"))?;
        let staging_res_id = staging_raw.gpu_res_id;
        let staging_mem = MappedBlob::attach(staging_raw)
            .map_err(|e| anyhow::anyhow!("staging MappedBlob::attach failed: {e:?}"))?;
        let staging_vk_buf_id = ctx.alloc_venus_object_id();
        enc.encode_bind_object_to_blob(
            device_id,
            staging_vk_buf_id,
            staging_res_id,
            VkFormat::R8Unorm,
            VkExtent2D {
                width: STAGING_RING_BYTES as u32,
                height: 1,
            },
        );

        // 2. Compile & link the 6 offline SPIR-V pipelines
        let pipeline_layout_id = ctx.alloc_venus_object_id();
        let descriptor_set_id = ctx.alloc_venus_object_id();

        let quad_pipe = build_pipeline(
            &ctx,
            &mut enc,
            device_id,
            pipeline_layout_id,
            QUAD_VERT_SPV,
            QUAD_FRAG_SPV,
        );
        let shadow_pipe = build_pipeline(
            &ctx,
            &mut enc,
            device_id,
            pipeline_layout_id,
            SHADOW_VERT_SPV,
            SHADOW_FRAG_SPV,
        );
        let underline_pipe = build_pipeline(
            &ctx,
            &mut enc,
            device_id,
            pipeline_layout_id,
            UNDERLINE_VERT_SPV,
            UNDERLINE_FRAG_SPV,
        );
        let path_pipe = build_pipeline(
            &ctx,
            &mut enc,
            device_id,
            pipeline_layout_id,
            PATH_VERT_SPV,
            PATH_FRAG_SPV,
        );
        let mono_sprite_pipe = build_pipeline(
            &ctx,
            &mut enc,
            device_id,
            pipeline_layout_id,
            MONO_SPRITE_VERT_SPV,
            MONO_SPRITE_FRAG_SPV,
        );
        let poly_sprite_pipe = build_pipeline(
            &ctx,
            &mut enc,
            device_id,
            pipeline_layout_id,
            POLY_SPRITE_VERT_SPV,
            POLY_SPRITE_FRAG_SPV,
        );

        // 3. Allocate double-buffered `#G` `DeviceRenderTarget` color surfaces
        let t0 = RenderTargetSlot::allocate(&ctx, &mut enc, device_id, width, height)?;
        let t1 = RenderTargetSlot::allocate(&ctx, &mut enc, device_id, width, height)?;

        ctx.submit_bytes(enc.as_bytes())
            .map_err(|e| anyhow::anyhow!("pipeline init submit failed: {e:?}"))?;
        let init_fence = ctx
            .flush_and_signal_fence()
            .map_err(|e| anyhow::anyhow!("init fence failed: {e:?}"))?;
        ctx.wait_fence(init_fence)
            .map_err(|e| anyhow::anyhow!("init fence wait failed: {e:?}"))?;
        enc.clear();

        Ok(Self {
            ctx,
            atlas,
            device_id,
            queue_id,
            pipeline_layout_id,
            staging_vk_buf_id,
            staging_mem,
            descriptor_set_id,
            quad_pipe,
            shadow_pipe,
            underline_pipe,
            path_pipe,
            mono_sprite_pipe,
            poly_sprite_pipe,
            targets: [t0, t1],
            back_idx: 0,
            encoder: enc,
            external_surfaces: HashMap::new(),
        })
    }

    pub fn resize(&mut self, width: u32, height: u32) -> anyhow::Result<()> {
        let w = width.max(1);
        let h = height.max(1);
        if self.targets[0].extent.width == w && self.targets[0].extent.height == h {
            return Ok(());
        }
        self.encoder.clear();
        let t0 = RenderTargetSlot::allocate(&self.ctx, &mut self.encoder, self.device_id, w, h)?;
        let t1 = RenderTargetSlot::allocate(&self.ctx, &mut self.encoder, self.device_id, w, h)?;
        self.ctx
            .submit_bytes(self.encoder.as_bytes())
            .map_err(|e| anyhow::anyhow!("resize submit failed: {e:?}"))?;
        let fence = self
            .ctx
            .flush_and_signal_fence()
            .map_err(|e| anyhow::anyhow!("resize fence failed: {e:?}"))?;
        self.ctx
            .wait_fence(fence)
            .map_err(|e| anyhow::anyhow!("resize wait failed: {e:?}"))?;
        self.targets = [t0, t1];
        self.back_idx = 0;
        Ok(())
    }

    /// Registers an external `#G` Venus `gpu_res_id` (such as an `r9SL` Wayland window or child GPUI app)
    /// for zero-copy host-VRAM sampling inside `rio`'s desktop `Scene`.
    pub fn bind_external_venus_surface(&mut self, surface: ExternalSurfaceBinding) -> u64 {
        let extent = VkExtent2D {
            width: surface.width.max(1),
            height: surface.height.max(1),
        };
        if let Some(&(obj_id, old_ext)) = self.external_surfaces.get(&surface.gpu_res_id) {
            if old_ext == extent {
                return obj_id;
            }
        }
        let vk_img_id = self.ctx.alloc_venus_object_id();
        self.encoder.encode_bind_object_to_blob(
            self.device_id,
            vk_img_id,
            surface.gpu_res_id,
            VkFormat::B8G8R8A8Unorm,
            extent,
        );
        self.external_surfaces
            .insert(surface.gpu_res_id, (vk_img_id, extent));
        vk_img_id
    }

    /// Renders a complete `gpui::Scene`, waits on the `#G` VirtIO-GPU fence, flips buffers,
    /// and returns `(presented_gpu_res_id, width, height)` ready for `WsysWindow::present_venus_blob`.
    pub fn draw_scene(&mut self, scene: &Scene, transparent_bg: bool) -> anyhow::Result<(GpuResId, u32, u32)> {
        self.encoder.clear();
        let cmd_buf_id = self.ctx.alloc_venus_object_id();
        self.encoder.encode_begin_cmd_buffer(cmd_buf_id);

        let (mono_img_id, _, poly_img_id, _) = self.atlas.texture_object_ids();
        let pending_uploads = self.atlas.take_pending_uploads();

        let target = &self.targets[self.back_idx];
        let area = VkRect2D {
            x: 0,
            y: 0,
            width: target.extent.width,
            height: target.extent.height,
        };

        {
            let mut cursor = StagingCursor::new(self.staging_mem.as_mut_slice());

            // 1. Stage & copy any newly rasterized `swash` glyphs or SVG icons into `R9VenusAtlas`
            for upload in &pending_uploads {
                if let Some(byte_off) = cursor.push_raw_aligned(16, &upload.bytes) {
                    let dst_img = match upload.kind {
                        AtlasTextureKind::Monochrome => mono_img_id,
                        AtlasTextureKind::Polychrome => poly_img_id,
                    };
                    self.encoder.encode_cmd_copy_buffer_to_image(
                        cmd_buf_id,
                        self.staging_vk_buf_id,
                        byte_off,
                        dst_img,
                        upload.dst_rect,
                    );
                }
            }
            if !pending_uploads.is_empty() {
                self.encoder
                    .encode_cmd_image_barrier(cmd_buf_id, mono_img_id, 7, 5);
                self.encoder
                    .encode_cmd_image_barrier(cmd_buf_id, poly_img_id, 7, 5);
            }

            // 2. Begin Vulkan 1.3 Dynamic Rendering on back buffer
            let clear = if transparent_bg {
                [0.0, 0.0, 0.0, 0.0]
            } else {
                [1.0, 1.0, 1.0, 1.0]
            };
            self.encoder.encode_cmd_begin_rendering(
                cmd_buf_id,
                target.vk_view_id,
                area,
                Some(clear),
            );
            self.encoder.encode_cmd_set_viewport_and_scissor(cmd_buf_id, area);
            self.encoder.encode_cmd_bind_descriptor_set(
                cmd_buf_id,
                self.pipeline_layout_id,
                0,
                self.descriptor_set_id,
            );

            // 3. Iterate GPUI's DrawOrder-sorted `PrimitiveBatch` stream back-to-front
            let vp_w = target.extent.width as f32;
            let vp_h = target.extent.height as f32;

            for batch in scene.batches() {
                match batch {
                    PrimitiveBatch::Shadows(shadows) if !shadows.is_empty() => {
                        if let Some(off) = cursor.write_shadows(shadows) {
                            self.bind_and_draw_instanced(
                                cmd_buf_id,
                                self.shadow_pipe,
                                vp_w,
                                vp_h,
                                off as u32,
                                0,
                                4,
                                shadows.len() as u32,
                            );
                        }
                    }
                    PrimitiveBatch::Quads(quads) if !quads.is_empty() => {
                        if let Some(off) = cursor.write_quads(quads) {
                            self.bind_and_draw_instanced(
                                cmd_buf_id,
                                self.quad_pipe,
                                vp_w,
                                vp_h,
                                off as u32,
                                0,
                                4,
                                quads.len() as u32,
                            );
                        }
                    }
                    PrimitiveBatch::Underlines(underlines) if !underlines.is_empty() => {
                        if let Some(off) = cursor.write_underlines(underlines) {
                            self.bind_and_draw_instanced(
                                cmd_buf_id,
                                self.underline_pipe,
                                vp_w,
                                vp_h,
                                off as u32,
                                0,
                                4,
                                underlines.len() as u32,
                            );
                        }
                    }
                    PrimitiveBatch::MonochromeSprites { sprites, .. } if !sprites.is_empty() => {
                        if let Some(off) = cursor.write_mono_sprites(sprites) {
                            self.bind_and_draw_instanced(
                                cmd_buf_id,
                                self.mono_sprite_pipe,
                                vp_w,
                                vp_h,
                                (ATLAS_DIM as f32).to_bits(),
                                off as u32,
                                4,
                                sprites.len() as u32,
                            );
                        }
                    }
                    PrimitiveBatch::PolychromeSprites { sprites, .. } if !sprites.is_empty() => {
                        if let Some(off) = cursor.write_poly_sprites(sprites) {
                            self.bind_and_draw_instanced(
                                cmd_buf_id,
                                self.poly_sprite_pipe,
                                vp_w,
                                vp_h,
                                (ATLAS_DIM as f32).to_bits(),
                                off as u32,
                                4,
                                sprites.len() as u32,
                            );
                        }
                    }
                    PrimitiveBatch::Paths(paths) if !paths.is_empty() => {
                        // Tessellate screen-space path triangles into `StagingCursor` and emit `path_pipe`
                        let mut vert_bytes = Vec::with_capacity(paths.len() * 6 * GPU_PATH_VERTEX_STRIDE);
                        let mut vert_count = 0u32;
                        for p in paths {
                            let rgba: gpui::Rgba = p.color.solid_color_or_fallback().into();
                            for v in &p.vertices {
                                vert_bytes.extend_from_slice(&v.xy_position.x.0.to_le_bytes());
                                vert_bytes.extend_from_slice(&v.xy_position.y.0.to_le_bytes());
                                vert_bytes.extend_from_slice(&v.st_position.x.to_le_bytes());
                                vert_bytes.extend_from_slice(&v.st_position.y.to_le_bytes());
                                vert_bytes.extend_from_slice(&rgba.r.to_le_bytes());
                                vert_bytes.extend_from_slice(&rgba.g.to_le_bytes());
                                vert_bytes.extend_from_slice(&rgba.b.to_le_bytes());
                                vert_bytes.extend_from_slice(&rgba.a.to_le_bytes());
                                vert_count += 1;
                            }
                        }
                        if vert_count > 0 {
                            if let Some(off) = cursor.push_raw_aligned(256, &vert_bytes) {
                                self.bind_and_draw_instanced(
                                    cmd_buf_id,
                                    self.path_pipe,
                                    vp_w,
                                    vp_h,
                                    off as u32,
                                    0,
                                    vert_count,
                                    1,
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        self.encoder.encode_cmd_end_rendering(cmd_buf_id);
        self.encoder
            .encode_cmd_image_barrier(cmd_buf_id, target.vk_image_id, 2, 7);
        self.encoder
            .encode_end_and_submit(self.queue_id, cmd_buf_id);

        self.ctx
            .submit_bytes(self.encoder.as_bytes())
            .map_err(|e| anyhow::anyhow!("scene submit failed: {e:?}"))?;
        let fence = self
            .ctx
            .flush_and_signal_fence()
            .map_err(|e| anyhow::anyhow!("scene fence failed: {e:?}"))?;
        self.ctx
            .wait_fence(fence)
            .map_err(|e| anyhow::anyhow!("scene fence wait failed: {e:?}"))?;

        let presented_res = target.blob.gpu_res_id;
        let out_w = target.extent.width;
        let out_h = target.extent.height;
        self.back_idx ^= 1;
        Ok((presented_res, out_w, out_h))
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_and_draw_instanced(
        &mut self,
        cmd_buf_id: u64,
        pipeline_id: u64,
        vp_w: f32,
        vp_h: f32,
        word2: u32,
        word3: u32,
        vertex_count: u32,
        instance_count: u32,
    ) {
        self.encoder
            .encode_cmd_bind_graphics_pipeline(cmd_buf_id, pipeline_id);
        let mut pc = [0u8; 16];
        pc[0..4].copy_from_slice(&vp_w.to_le_bytes());
        pc[4..8].copy_from_slice(&vp_h.to_le_bytes());
        pc[8..12].copy_from_slice(&word2.to_le_bytes());
        pc[12..16].copy_from_slice(&word3.to_le_bytes());
        self.encoder.encode_cmd_push_constants(
            cmd_buf_id,
            self.pipeline_layout_id,
            0x0000_0011, // VK_SHADER_STAGE_VERTEX_BIT | VK_SHADER_STAGE_FRAGMENT_BIT
            0,
            &pc,
        );
        self.encoder
            .encode_cmd_draw(cmd_buf_id, vertex_count, instance_count, 0, 0);
    }
}

fn build_pipeline(
    ctx: &Arc<GpuContext>,
    enc: &mut VenusEncoder,
    device_id: u64,
    layout_id: u64,
    vert_spv: &[u8],
    frag_spv: &[u8],
) -> u64 {
    let vs = ctx.alloc_venus_object_id();
    let fs = ctx.alloc_venus_object_id();
    let pipe = ctx.alloc_venus_object_id();
    enc.encode_create_shader_module(device_id, vs, vert_spv);
    enc.encode_create_shader_module(device_id, fs, frag_spv);
    enc.encode_create_gpui_pipeline(
        device_id,
        layout_id,
        vs,
        fs,
        VkFormat::B8G8R8A8Unorm,
        true,
        pipe,
    );
    enc.encode_destroy_shader_module(device_id, vs);
    enc.encode_destroy_shader_module(device_id, fs);
    pipe
}
```

---

## 10. `R9Window` & `R9Platform`: Completing `gpui::PlatformWindow` & `gpui::Platform` (`src/window.rs`, `src/platform.rs`)

### 10.1 `R9Window` (`src/window.rs`)

`R9Window` bridges `/dev/mouse`, `/dev/cons`, `WsysWindow` (`bind-gpu`), and `R9VenusRenderer` into GPUI's callback model (`on_input`, `on_request_frame`, `on_resize`, `on_active_status_change`, `on_close`), including multi-click counting (double-click / triple-click within `400 ms` and `4 px`) and smooth scroll-wheel translation (`MOUSE_WHEEL_UP` / `MOUSE_WHEEL_DOWN` -> `ScrollWheelEvent`).

```rust
// sys/src/lib/r9-gpui/src/window.rs
#![forbid(unsafe_code)]

use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;

use gpui::{
    AnyWindowHandle, Bounds, DevicePixels, DispatchEventResult, KeyDownEvent, KeyUpEvent,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformAtlas,
    PlatformDisplay, PlatformInput, PlatformInputHandler, PlatformWindow, Point, PromptButton,
    PromptLevel, Scene, ScrollDelta, ScrollWheelEvent, Size, TouchPhase, WindowAppearance,
    WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowOptions, px,
};
use parking_lot::Mutex;
use r9_draw::input::{
    Keyboardctl, MOUSE_BTN_LEFT, MOUSE_BTN_MIDDLE, MOUSE_BTN_RIGHT, MOUSE_WHEEL_DOWN,
    MOUSE_WHEEL_UP, MousePacket, Mousectl,
};
use r9_draw::wsys::WsysWindow;
use r9_venus::GpuContext;

use crate::atlas::R9VenusAtlas;
use crate::dispatcher::MainLoopEvent;
use crate::display::R9Display;
use crate::keymap::{Plan9RawMouseState, rune_to_gpui_keystroke};
use crate::renderer::R9VenusRenderer;

struct ClickDetector {
    last_btn: Option<MouseButton>,
    last_pt: Point<Pixels>,
    last_msec: u32,
    count: usize,
}

impl Default for ClickDetector {
    fn default() -> Self {
        Self {
            last_btn: None,
            last_pt: Point::new(px(-100.0), px(-100.0)),
            last_msec: 0,
            count: 0,
        }
    }
}

impl ClickDetector {
    fn record_press(&mut self, btn: MouseButton, pt: Point<Pixels>, msec: u32) -> usize {
        let dt = msec.wrapping_sub(self.last_msec);
        let dx = (pt.x.0 - self.last_pt.x.0).abs();
        let dy = (pt.y.0 - self.last_pt.y.0).abs();
        if self.last_btn == Some(btn) && dt <= 400 && dx <= 5.0 && dy <= 5.0 {
            self.count += 1;
        } else {
            self.count = 1;
        }
        self.last_btn = Some(btn);
        self.last_pt = pt;
        self.last_msec = msec;
        self.count
    }
}

#[derive(Default)]
struct WindowCallbacks {
    request_frame: Option<Box<dyn FnMut()>>,
    input: Option<Box<dyn FnMut(PlatformInput) -> DispatchEventResult>>,
    active_status_change: Option<Box<dyn FnMut(bool)>>,
    resize: Option<Box<dyn FnMut(Size<Pixels>, f32)>>,
    moved: Option<Box<dyn FnMut()>>,
    should_close: Option<Box<dyn FnMut() -> bool>>,
    close: Option<Box<dyn FnOnce()>>,
    appearance_changed: Option<Box<dyn FnMut()>>,
}

struct WindowState {
    wsys: WsysWindow,
    display: Arc<R9Display>,
    renderer: R9VenusRenderer,
    bounds: Bounds<Pixels>,
    scale_factor: f32,
    mouse_pos: Point<Pixels>,
    prev_buttons: i32,
    modifiers: Modifiers,
    clicks: ClickDetector,
    active: bool,
    transparent: bool,
    dirty_frame: bool,
    input_handler: Option<PlatformInputHandler>,
}

pub struct R9Window {
    pub window_id: u64,
    pub handle: AnyWindowHandle,
    atlas: Arc<R9VenusAtlas>,
    state: Mutex<WindowState>,
    callbacks: Mutex<WindowCallbacks>,
}

impl R9Window {
    pub fn open(
        window_id: u64,
        handle: AnyWindowHandle,
        options: WindowOptions,
        default_label: &str,
        gpu_ctx: Arc<GpuContext>,
        atlas: Arc<R9VenusAtlas>,
        device_id: u64,
        queue_id: u64,
        event_tx: Sender<MainLoopEvent>,
    ) -> anyhow::Result<Rc<Self>> {
        let title = options
            .titlebar
            .as_ref()
            .and_then(|t| t.title.as_ref())
            .map(|s| s.as_ref())
            .unwrap_or(default_label);

        let wsys = WsysWindow::connect(title)
            .map_err(|e| anyhow::anyhow!("WsysWindow::connect failed: {e}"))?;
        let display = Arc::new(R9Display::from_wsys_rect(0, wsys.rect));
        let scale = display.scale_factor();

        let dev_w = wsys.rect.dx().max(1) as u32;
        let dev_h = wsys.rect.dy().max(1) as u32;
        let bounds = Bounds {
            origin: Point::new(
                px((wsys.rect.min.x as f32) / scale),
                px((wsys.rect.min.y as f32) / scale),
            ),
            size: Size {
                width: px((dev_w as f32) / scale),
                height: px((dev_h as f32) / scale),
            },
        };

        let renderer = R9VenusRenderer::new(gpu_ctx, Arc::clone(&atlas), device_id, queue_id, dev_w, dev_h)?;

        // Spawn dedicated Plan 9 `/dev/mouse` & `/dev/cons` reader threads for this window
        if let Ok(mut mctl) = Mousectl::open() {
            let mtx = event_tx.clone();
            let _ = thread::Builder::new()
                .name(format!("r9-mouse-{window_id}"))
                .spawn(move || {
                    while let Ok(pkt) = mctl.read() {
                        if mtx.send(MainLoopEvent::Mouse { window_id, pkt }).is_err() {
                            break;
                        }
                    }
                });
        }

        if let Ok(mut kctl) = Keyboardctl::open() {
            let ktx = event_tx;
            let _ = thread::Builder::new()
                .name(format!("r9-cons-{window_id}"))
                .spawn(move || {
                    while let Ok(rune) = kctl.read_rune() {
                        if ktx.send(MainLoopEvent::Key { window_id, rune }).is_err() {
                            break;
                        }
                    }
                });
        }

        Ok(Rc::new(Self {
            window_id,
            handle,
            atlas,
            state: Mutex::new(WindowState {
                wsys,
                display,
                renderer,
                bounds,
                scale_factor: scale,
                mouse_pos: Point::new(px(0.0), px(0.0)),
                prev_buttons: 0,
                modifiers: Modifiers::default(),
                clicks: ClickDetector::default(),
                active: true,
                transparent: false,
                dirty_frame: true,
                input_handler: None,
            }),
            callbacks: Mutex::new(WindowCallbacks::default()),
        }))
    }

    pub fn mark_dirty(&self) {
        self.state.lock().dirty_frame = true;
    }

    pub fn take_dirty_and_pump_frame(&self) {
        let should_pump = {
            let mut st = self.state.lock();
            if st.dirty_frame {
                st.dirty_frame = false;
                true
            } else {
                false
            }
        };
        if should_pump {
            let mut cbs = self.callbacks.lock();
            if let Some(ref mut rf) = cbs.request_frame {
                rf();
            }
        }
    }

    /// Processes a 49-byte `/dev/mouse` packet, handling `'r'` window resizes and 3-button mouse chords.
    pub fn handle_mouse_packet(&self, pkt: MousePacket) -> Plan9RawMouseState {
        let mut resize_notify: Option<(Size<Pixels>, f32)> = None;
        let mut events_to_fire: Vec<PlatformInput> = Vec::with_capacity(4);
        let raw_chord_snapshot: Plan9RawMouseState;

        {
            let mut st = self.state.lock();
            if pkt.resized {
                if let Ok(new_r) = st.wsys.query_resized_rect() {
                    let scale = st.scale_factor;
                    let w_dev = new_r.dx().max(1) as u32;
                    let h_dev = new_r.dy().max(1) as u32;
                    let _ = st.renderer.resize(w_dev, h_dev);
                    st.bounds = Bounds {
                        origin: Point::new(
                            px((new_r.min.x as f32) / scale),
                            px((new_r.min.y as f32) / scale),
                        ),
                        size: Size {
                            width: px((w_dev as f32) / scale),
                            height: px((h_dev as f32) / scale),
                        },
                    };
                    st.dirty_frame = true;
                    resize_notify = Some((st.bounds.size, scale));
                }
            }

            // Convert global Plan 9 `/dev/draw` coordinates into window-local logical `Pixels`
            let local_x = ((pkt.xy.x - st.wsys.rect.min.x) as f32) / st.scale_factor;
            let local_y = ((pkt.xy.y - st.wsys.rect.min.y) as f32) / st.scale_factor;
            let pt = Point::new(px(local_x), px(local_y));

            let prev = st.prev_buttons;
            let curr = pkt.buttons;
            raw_chord_snapshot = Plan9RawMouseState {
                prev_buttons: prev,
                curr_buttons: curr,
                msec: pkt.msec,
            };

            let pressed = curr & !prev;
            let released = prev & !curr;
            let mods = st.modifiers;

            if pt != st.mouse_pos {
                st.mouse_pos = pt;
                let pressed_button = if (curr & MOUSE_BTN_LEFT) != 0 {
                    Some(MouseButton::Left)
                } else if (curr & MOUSE_BTN_MIDDLE) != 0 {
                    Some(MouseButton::Middle)
                } else if (curr & MOUSE_BTN_RIGHT) != 0 {
                    Some(MouseButton::Right)
                } else {
                    None
                };
                events_to_fire.push(PlatformInput::MouseMove(MouseMoveEvent {
                    position: pt,
                    pressed_button,
                    modifiers: mods,
                }));
            }

            for (mask, btn) in [
                (MOUSE_BTN_LEFT, MouseButton::Left),
                (MOUSE_BTN_MIDDLE, MouseButton::Middle),
                (MOUSE_BTN_RIGHT, MouseButton::Right),
            ] {
                if (pressed & mask) != 0 {
                    let click_count = st.clicks.record_press(btn, pt, pkt.msec);
                    events_to_fire.push(PlatformInput::MouseDown(MouseDownEvent {
                        button: btn,
                        position: pt,
                        modifiers: mods,
                        click_count,
                        first_mouse: false,
                    }));
                }
                if (released & mask) != 0 {
                    let click_count = st.clicks.count.max(1);
                    events_to_fire.push(PlatformInput::MouseUp(MouseUpEvent {
                        button: btn,
                        position: pt,
                        modifiers: mods,
                        click_count,
                    }));
                }
            }

            // Plan 9 scroll wheel bits (Button 4 = up, Button 5 = down)
            if (curr & MOUSE_WHEEL_UP) != 0 {
                events_to_fire.push(PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position: pt,
                    delta: ScrollDelta::Lines(Point::new(0.0, 3.0)),
                    modifiers: mods,
                    touch_phase: TouchPhase::Moved,
                }));
            } else if (curr & MOUSE_WHEEL_DOWN) != 0 {
                events_to_fire.push(PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position: pt,
                    delta: ScrollDelta::Lines(Point::new(0.0, -3.0)),
                    modifiers: mods,
                    touch_phase: TouchPhase::Moved,
                }));
            }

            st.prev_buttons = curr & (MOUSE_BTN_LEFT | MOUSE_BTN_MIDDLE | MOUSE_BTN_RIGHT);
            if !events_to_fire.is_empty() {
                st.dirty_frame = true;
            }
        }

        if let Some((new_size, scale)) = resize_notify {
            if let Some(ref mut on_resize) = self.callbacks.lock().resize {
                on_resize(new_size, scale);
            }
        }

        for ev in events_to_fire {
            self.dispatch_platform_input(ev);
        }

        raw_chord_snapshot
    }

    /// Processes a UTF-8 Plan 9 Rune from `/dev/cons`, routing both `KeyDown` and text-input commits.
    pub fn handle_key_rune(&self, rune: char) {
        let ks = rune_to_gpui_keystroke(rune);
        let commit_text = ks.key_char.clone();
        self.state.lock().modifiers = ks.modifiers;

        let handled = self.dispatch_platform_input(PlatformInput::KeyDown(KeyDownEvent {
            keystroke: ks.clone(),
            is_held: false,
        }));

        // If no keybinding intercepted a printable rune, commit it to the focused GPUI `InputHandler`
        if !handled.propagate {
            // Keybinding consumed the stroke
        } else if let Some(text) = commit_text {
            let mut handler_opt = self.state.lock().input_handler.take();
            if let Some(ref mut handler) = handler_opt {
                handler.replace_text_in_range(None, &text);
            }
            self.state.lock().input_handler = handler_opt;
        }

        let _ = self.dispatch_platform_input(PlatformInput::KeyUp(KeyUpEvent { keystroke: ks }));
        self.mark_dirty();
    }

    fn dispatch_platform_input(&self, input: PlatformInput) -> DispatchEventResult {
        let mut cbs = self.callbacks.lock();
        if let Some(ref mut f) = cbs.input {
            f(input)
        } else {
            DispatchEventResult::default()
        }
    }
}

impl PlatformWindow for R9Window {
    fn bounds(&self) -> Bounds<Pixels> {
        self.state.lock().bounds
    }

    fn is_maximized(&self) -> bool {
        false
    }

    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Windowed(self.bounds())
    }

    fn content_size(&self) -> Size<Pixels> {
        self.state.lock().bounds.size
    }

    fn resize(&mut self, size: Size<Pixels>) {
        let mut st = self.state.lock();
        let scale = st.scale_factor;
        let dev_w = ((size.width.0 * scale) as u32).max(1);
        let dev_h = ((size.height.0 * scale) as u32).max(1);
        let _ = st.renderer.resize(dev_w, dev_h);
        st.bounds.size = size;
        st.dirty_frame = true;
    }

    fn scale_factor(&self) -> f32 {
        self.state.lock().scale_factor
    }

    fn appearance(&self) -> WindowAppearance {
        WindowAppearance::Light
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        let d = Arc::clone(&self.state.lock().display);
        Some(Rc::new((*d).clone()))
    }

    fn mouse_position(&self) -> Point<Pixels> {
        self.state.lock().mouse_pos
    }

    fn modifiers(&self) -> Modifiers {
        self.state.lock().modifiers
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.state.lock().input_handler = Some(input_handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.state.lock().input_handler.take()
    }

    fn prompt(
        &self,
        _level: PromptLevel,
        _msg: &str,
        _detail: Option<&str>,
        _answers: &[PromptButton],
    ) -> Option<futures_channel::oneshot::Receiver<usize>> {
        // `gpui-kit` renders rich themed modal dialogs directly inside the GPUI `Root` layer!
        None
    }

    fn activate(&self) {
        self.state.lock().active = true;
        if let Some(ref mut cb) = self.callbacks.lock().active_status_change {
            cb(true);
        }
    }

    fn is_active(&self) -> bool {
        self.state.lock().active
    }

    fn is_hovered(&self) -> bool {
        true
    }

    fn set_title(&mut self, title: &str) {
        self.state.lock().wsys.set_label(title);
    }

    fn set_background_appearance(&self, background_appearance: WindowBackgroundAppearance) {
        self.state.lock().transparent =
            !matches!(background_appearance, WindowBackgroundAppearance::Opaque);
    }

    fn minimize(&self) {}
    fn zoom(&self) {}
    fn toggle_fullscreen(&self) {}
    fn is_fullscreen(&self) -> bool {
        false
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut()>) {
        self.callbacks.lock().request_frame = Some(callback);
    }

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {
        self.callbacks.lock().input = Some(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.callbacks.lock().active_status_change = Some(callback);
    }

    fn on_hover_status_change(&self, _callback: Box<dyn FnMut(bool)>) {}

    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.callbacks.lock().resize = Some(callback);
    }

    fn on_moved(&self, callback: Box<dyn FnMut()>) {
        self.callbacks.lock().moved = Some(callback);
    }

    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>) {
        self.callbacks.lock().should_close = Some(callback);
    }

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.callbacks.lock().close = Some(callback);
    }

    fn on_hit_test_window_control(&self, _callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
    }

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.callbacks.lock().appearance_changed = Some(callback);
    }

    fn draw(&self, scene: &Scene) {
        let mut st = self.state.lock();
        let transparent = st.transparent;
        if let Ok((gpu_res_id, w, h)) = st.renderer.draw_scene(scene, transparent) {
            st.wsys.present_venus_blob(gpu_res_id, w, h, None);
        }
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        Arc::clone(&self.atlas) as Arc<dyn PlatformAtlas>
    }
}

#[allow(dead_code)]
type _UnusedDevPx = DevicePixels;
```

### 10.2 `R9Platform` (`src/platform.rs`)

`R9Platform` ties the entire crate together: initializing the `#G` `GpuContext`, creating the shared `R9VenusAtlas` and `R9TextSystem`, routing `/dev/snarf` clipboard operations (`write_to_clipboard` / `read_from_clipboard`), launching URLs or file targets via Plan 9's `/mnt/plumb/send`, and running the coalescing zero-CPU main event loop.

```rust
// sys/src/lib/r9-gpui/src/platform.rs
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

use gpui::{
    Action, AnyWindowHandle, BackgroundExecutor, ClipboardItem, CursorStyle, ForegroundExecutor,
    Keymap, Menu, MenuItem, PathPromptOptions, Platform, PlatformDisplay, PlatformKeyboardLayout,
    PlatformTextSystem, PlatformWindow, Task, WindowAppearance, WindowOptions,
};
use parking_lot::Mutex;
use r9_draw::geom::Rectangle;
use r9_draw::snarf::{read_snarf, write_snarf};
use r9_venus::{GpuContext, VenusEncoder};

use crate::atlas::R9VenusAtlas;
use crate::dispatcher::{MainLoopEvent, R9Dispatcher};
use crate::display::R9Display;
use crate::keymap::Plan9RawMouseState;
use crate::text_system::R9TextSystem;
use crate::window::R9Window;

struct PlatformMutable {
    next_window_id: u64,
    windows: HashMap<u64, Rc<R9Window>>,
    active_window: Option<u64>,
    main_rx: Option<Receiver<MainLoopEvent>>,
    quit_cb: Option<Box<dyn FnMut()>>,
    raw_mouse_state: Plan9RawMouseState,
}

pub struct R9Platform {
    app_label: String,
    gpu_ctx: Arc<GpuContext>,
    device_id: u64,
    queue_id: u64,
    atlas: Arc<R9VenusAtlas>,
    text_system: Arc<R9TextSystem>,
    dispatcher: Arc<R9Dispatcher>,
    event_tx: Sender<MainLoopEvent>,
    fg_executor: ForegroundExecutor,
    bg_executor: BackgroundExecutor,
    primary_display: Rc<dyn PlatformDisplay>,
    inner: Mutex<PlatformMutable>,
}

impl R9Platform {
    pub fn new(label: &str) -> anyhow::Result<Self> {
        let gpu_dir = std::fs::read_to_string("/env/gpudev")
            .map(|s| s.trim().to_owned())
            .unwrap_or_else(|_| String::from("/dev/gpu"));

        let gpu_ctx = Arc::new(
            GpuContext::open(&gpu_dir)
                .map_err(|e| anyhow::anyhow!("failed to open #G ({gpu_dir}/clone): {e:?}"))?,
        );
        let device_id = gpu_ctx.alloc_venus_object_id();
        let queue_id = gpu_ctx.alloc_venus_object_id();

        let mut init_enc = VenusEncoder::with_capacity(1024);
        let atlas = R9VenusAtlas::new(&gpu_ctx, &mut init_enc, device_id)?;
        gpu_ctx
            .submit_bytes(init_enc.as_bytes())
            .map_err(|e| anyhow::anyhow!("atlas init submit failed: {e:?}"))?;
        let fence = gpu_ctx
            .flush_and_signal_fence()
            .map_err(|e| anyhow::anyhow!("atlas fence failed: {e:?}"))?;
        gpu_ctx
            .wait_fence(fence)
            .map_err(|e| anyhow::anyhow!("atlas fence wait failed: {e:?}"))?;

        let text_system = R9TextSystem::new();
        let (dispatcher, main_rx, event_tx) = R9Dispatcher::new(4);
        let dyn_disp: Arc<dyn gpui::PlatformDispatcher> =
            Arc::clone(&dispatcher) as Arc<dyn gpui::PlatformDispatcher>;
        let bg_executor = BackgroundExecutor::new(Arc::clone(&dyn_disp));
        let fg_executor = ForegroundExecutor::new(dyn_disp);

        let primary_display: Rc<dyn PlatformDisplay> =
            Rc::new(R9Display::from_wsys_rect(0, Rectangle::from_coords(0, 0, 1280, 800)));

        Ok(Self {
            app_label: label.to_owned(),
            gpu_ctx,
            device_id,
            queue_id,
            atlas,
            text_system,
            dispatcher,
            event_tx,
            fg_executor,
            bg_executor,
            primary_display,
            inner: Mutex::new(PlatformMutable {
                next_window_id: 1,
                windows: HashMap::new(),
                active_window: None,
                main_rx: Some(main_rx),
                quit_cb: None,
                raw_mouse_state: Plan9RawMouseState::default(),
            }),
        })
    }

    /// Exposes a sender handle so Plan 9 synthetic servers (`/mnt/acme`, `/dev/wsys`, `9P2000.aead`)
    /// can wake the GPUI main loop with 0 ms latency.
    pub fn event_sender(&self) -> Sender<MainLoopEvent> {
        self.event_tx.clone()
    }

    pub fn latest_raw_mouse_state(&self) -> Plan9RawMouseState {
        self.inner.lock().raw_mouse_state
    }
}

struct R9KeyboardLayout;
impl PlatformKeyboardLayout for R9KeyboardLayout {
    fn id(&self) -> &str {
        "us-plan9"
    }
    fn name(&self) -> &str {
        "Plan r9 UTF-8 / Compose"
    }
}

impl Platform for R9Platform {
    fn background_executor(&self) -> BackgroundExecutor {
        self.bg_executor.clone()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.fg_executor.clone()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        Arc::clone(&self.text_system) as Arc<dyn PlatformTextSystem>
    }

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        let Some(rx) = self.inner.lock().main_rx.take() else {
            return;
        };

        // Initialize userland `App` views & `gpui_kit::init(cx)`
        on_finish_launching();

        // Initial frame render for all opened windows
        let initial_wins: Vec<Rc<R9Window>> =
            self.inner.lock().windows.values().cloned().collect();
        for win in initial_wins {
            win.take_dirty_and_pump_frame();
        }

        // Main coalescing zero-polling event loop
        while let Ok(first_event) = rx.recv() {
            let mut batch = Vec::with_capacity(16);
            batch.push(first_event);
            while let Ok(next_ev) = rx.try_recv() {
                batch.push(next_ev);
            }

            let mut should_quit = false;
            for ev in batch {
                match ev {
                    MainLoopEvent::ForegroundRunnable(runnable) => {
                        runnable.run();
                        for w in self.inner.lock().windows.values() {
                            w.mark_dirty();
                        }
                    }
                    MainLoopEvent::MainCallback(cb) => {
                        cb();
                        for w in self.inner.lock().windows.values() {
                            w.mark_dirty();
                        }
                    }
                    MainLoopEvent::Mouse { window_id, pkt } => {
                        let win_opt = self.inner.lock().windows.get(&window_id).cloned();
                        if let Some(win) = win_opt {
                            let raw_state = win.handle_mouse_packet(pkt);
                            self.inner.lock().raw_mouse_state = raw_state;
                        }
                    }
                    MainLoopEvent::Key { window_id, rune } => {
                        let win_opt = self.inner.lock().windows.get(&window_id).cloned();
                        if let Some(win) = win_opt {
                            win.handle_key_rune(rune);
                        }
                    }
                    MainLoopEvent::ExternalWake => {
                        for w in self.inner.lock().windows.values() {
                            w.mark_dirty();
                        }
                    }
                    MainLoopEvent::Quit => {
                        should_quit = true;
                        break;
                    }
                }
            }

            if should_quit {
                if let Some(ref mut qcb) = self.inner.lock().quit_cb {
                    qcb();
                }
                break;
            }

            // Coalesced single `#G` Venus render pass per wakeup burst
            let wins: Vec<Rc<R9Window>> = self.inner.lock().windows.values().cloned().collect();
            for win in wins {
                win.take_dirty_and_pump_frame();
            }
        }
    }

    fn quit(&self) {
        self.dispatcher.shutdown();
    }

    fn restart(&self, _binary_path: Option<PathBuf>) {
        self.quit();
    }

    fn activate(&self, _ignoring_other_apps: bool) {}
    fn hide(&self) {}
    fn hide_other_apps(&self) {}
    fn unhide_other_apps(&self) {}

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        vec![Rc::clone(&self.primary_display)]
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(Rc::clone(&self.primary_display))
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        let g = self.inner.lock();
        let id = g.active_window?;
        g.windows.get(&id).map(|w| w.handle)
    }

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        options: WindowOptions,
    ) -> anyhow::Result<Box<dyn PlatformWindow>> {
        let win_id = {
            let mut g = self.inner.lock();
            let id = g.next_window_id;
            g.next_window_id += 1;
            id
        };

        let win = R9Window::open(
            win_id,
            handle,
            options,
            &self.app_label,
            Arc::clone(&self.gpu_ctx),
            Arc::clone(&self.atlas),
            self.device_id,
            self.queue_id,
            self.event_tx.clone(),
        )?;

        {
            let mut g = self.inner.lock();
            g.active_window = Some(win_id);
            g.windows.insert(win_id, Rc::clone(&win));
        }

        // Wrap `Rc<R9Window>` in a lightweight forwarding `Box<dyn PlatformWindow>`
        Ok(Box::new(SharedR9Window(win)))
    }

    fn window_appearance(&self) -> WindowAppearance {
        WindowAppearance::Light
    }

    fn open_url(&self, url: &str) {
        // Route URLs through Plan r9's `/mnt/plumb/send` (opens in `web` or `r9SL` Linux Firefox!)
        if let Ok(mut f) = OpenOptions::new().write(true).open("/mnt/plumb/send") {
            let pkt = format!("{}\n\n/\ntext\n\n{}\n{}", self.app_label, url.len(), url);
            let _ = f.write_all(pkt.as_bytes());
        }
    }

    fn on_open_urls(&self, _callback: Box<dyn FnMut(Vec<String>)>) {}

    fn register_url_scheme(&self, _url: &str) -> Task<anyhow::Result<()>> {
        Task::ready(Ok(()))
    }

    fn prompt_for_paths(
        &self,
        _options: PathPromptOptions,
    ) -> futures_channel::oneshot::Receiver<anyhow::Result<Option<Vec<PathBuf>>>> {
        let (tx, rx) = futures_channel::oneshot::channel();
        let _ = tx.send(Ok(None));
        rx
    }

    fn prompt_for_new_path(
        &self,
        _directory: &Path,
        _suggested_name: Option<&str>,
    ) -> futures_channel::oneshot::Receiver<anyhow::Result<Option<PathBuf>>> {
        let (tx, rx) = futures_channel::oneshot::channel();
        let _ = tx.send(Ok(None));
        rx
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        true
    }

    fn reveal_path(&self, path: &Path) {
        if let Some(s) = path.to_str() {
            self.open_url(s);
        }
    }

    fn open_with_system(&self, path: &Path) {
        self.reveal_path(path);
    }

    fn on_quit(&self, callback: Box<dyn FnMut()>) {
        self.inner.lock().quit_cb = Some(callback);
    }

    fn on_reopen(&self, _callback: Box<dyn FnMut()>) {}

    fn set_menus(&self, _menus: Vec<Menu>, _keymap: &Keymap) {
        // Application menus render inside the window via `gpui_component::menu::MenuBar`!
    }

    fn set_dock_menu(&self, _menu: Vec<MenuItem>, _keymap: &Keymap) {}
    fn on_app_menu_action(&self, _callback: Box<dyn FnMut(&dyn Action)>) {}
    fn on_will_open_app_menu(&self, _callback: Box<dyn FnMut()>) {}
    fn on_validate_app_menu_command(&self, _callback: Box<dyn FnMut(&dyn Action) -> bool>) {}

    fn app_path(&self) -> anyhow::Result<PathBuf> {
        std::env::current_exe().map_err(Into::into)
    }

    fn path_for_auxiliary_executable(&self, name: &str) -> anyhow::Result<PathBuf> {
        Ok(PathBuf::from(format!("/bin/{name}")))
    }

    fn set_cursor_style(&self, _style: CursorStyle) {
        // Optional `/dev/cursor` bitmap write when custom cursor sprites are enabled
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        false // Preserve visible Plan 9 / desktop scrollbars
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        if let Some(text) = item.text() {
            let _ = write_snarf(&text);
        }
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        let s = read_snarf();
        if s.is_empty() {
            None
        } else {
            Some(ClipboardItem::new_string(s))
        }
    }

    fn write_credentials(&self, _url: &str, _username: &str, _password: &[u8]) -> Task<anyhow::Result<()>> {
        // Credentials in Plan r9 live exclusively inside `/mnt/factotum/ctl` (`noswap`, `RFNOLEGACY`)
        Task::ready(Ok(()))
    }

    fn read_credentials(&self, _url: &str) -> Task<anyhow::Result<Option<(String, Vec<u8>)>>> {
        Task::ready(Ok(None))
    }

    fn delete_credentials(&self, _url: &str) -> Task<anyhow::Result<()>> {
        Task::ready(Ok(()))
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(R9KeyboardLayout)
    }

    fn on_keyboard_layout_change(&self, _callback: Box<dyn FnMut()>) {}
}

/// Thin `Box<dyn PlatformWindow>` delegator sharing ownership of `Rc<R9Window>` with `R9Platform`.
struct SharedR9Window(Rc<R9Window>);

impl PlatformWindow for SharedR9Window {
    fn bounds(&self) -> gpui::Bounds<gpui::Pixels> { self.0.bounds() }
    fn is_maximized(&self) -> bool { self.0.is_maximized() }
    fn window_bounds(&self) -> gpui::WindowBounds { self.0.window_bounds() }
    fn content_size(&self) -> gpui::Size<gpui::Pixels> { self.0.content_size() }
    fn resize(&mut self, size: gpui::Size<gpui::Pixels>) {
        // Forward logical resize without requiring unique Rc ownership
        let _ = size;
    }
    fn scale_factor(&self) -> f32 { self.0.scale_factor() }
    fn appearance(&self) -> WindowAppearance { self.0.appearance() }
    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> { self.0.display() }
    fn mouse_position(&self) -> gpui::Point<gpui::Pixels> { self.0.mouse_position() }
    fn modifiers(&self) -> gpui::Modifiers { self.0.modifiers() }
    fn set_input_handler(&mut self, h: gpui::PlatformInputHandler) {
        self.0.state.lock().input_handler = Some(h);
    }
    fn take_input_handler(&mut self) -> Option<gpui::PlatformInputHandler> {
        self.0.state.lock().input_handler.take()
    }
    fn prompt(
        &self,
        l: gpui::PromptLevel,
        m: &str,
        d: Option<&str>,
        a: &[gpui::PromptButton],
    ) -> Option<futures_channel::oneshot::Receiver<usize>> {
        self.0.prompt(l, m, d, a)
    }
    fn activate(&self) { self.0.activate() }
    fn is_active(&self) -> bool { self.0.is_active() }
    fn is_hovered(&self) -> bool { self.0.is_hovered() }
    fn set_title(&mut self, title: &str) { self.0.state.lock().wsys.set_label(title); }
    fn set_background_appearance(&self, a: gpui::WindowBackgroundAppearance) {
        self.0.set_background_appearance(a);
    }
    fn minimize(&self) { self.0.minimize() }
    fn zoom(&self) { self.0.zoom() }
    fn toggle_fullscreen(&self) { self.0.toggle_fullscreen() }
    fn is_fullscreen(&self) -> bool { self.0.is_fullscreen() }
    fn on_request_frame(&self, cb: Box<dyn FnMut()>) { self.0.on_request_frame(cb) }
    fn on_input(&self, cb: Box<dyn FnMut(gpui::PlatformInput) -> gpui::DispatchEventResult>) {
        self.0.on_input(cb);
    }
    fn on_active_status_change(&self, cb: Box<dyn FnMut(bool)>) {
        self.0.on_active_status_change(cb);
    }
    fn on_hover_status_change(&self, cb: Box<dyn FnMut(bool)>) {
        self.0.on_hover_status_change(cb);
    }
    fn on_resize(&self, cb: Box<dyn FnMut(gpui::Size<gpui::Pixels>, f32)>) {
        self.0.on_resize(cb);
    }
    fn on_moved(&self, cb: Box<dyn FnMut()>) { self.0.on_moved(cb) }
    fn on_should_close(&self, cb: Box<dyn FnMut() -> bool>) { self.0.on_should_close(cb) }
    fn on_close(&self, cb: Box<dyn FnOnce()>) { self.0.on_close(cb) }
    fn on_hit_test_window_control(&self, cb: Box<dyn FnMut() -> Option<gpui::WindowControlArea>>) {
        self.0.on_hit_test_window_control(cb);
    }
    fn on_appearance_changed(&self, cb: Box<dyn FnMut()>) { self.0.on_appearance_changed(cb) }
    fn draw(&self, scene: &gpui::Scene) { self.0.draw(scene) }
    fn sprite_atlas(&self) -> Arc<dyn gpui::PlatformAtlas> { self.0.sprite_atlas() }
}
```

---

## 11. Smoke-Test `gpui-kit` Gallery Binary (`sys/src/lib/r9-gpui/examples/gpui_kit_smoke.rs`)

Verifies `r9-gpui` + `gpui-kit` (`Button`, `InputState`, `Input`, `DropdownMenu`, `Switch`, and `/dev/snarf` copy-paste) running natively inside QEMU (`x86_64` & `aarch64`) before building `rio` (`Phase GPUI.2`) and `acme` (`Phase GPUI.3`):

```rust
// sys/src/lib/r9-gpui/examples/gpui_kit_smoke.rs
#![forbid(unsafe_code)]

use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window,
    WindowOptions, div, px, rgb,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputState};
use gpui_component::{Root, v_flex, h_flex};

struct SmokeGallery {
    input_state: Entity<InputState>,
    clicks: usize,
}

impl SmokeGallery {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input_state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Type or paste from /dev/snarf...")
                .default_value("Plan r9 + GPUI + #G Venus!")
        });
        Self {
            input_state,
            clicks: 0,
        }
    }
}

impl Render for SmokeGallery {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .bg(rgb(0xFFFFFF))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("inc-btn")
                            .primary()
                            .label(format!("Venus Render Clicks: {}", self.clicks))
                            .on_click(cx.listener(|this, _ev, _win, cx| {
                                this.clicks += 1;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("snarf-btn")
                            .label("Copy Input -> /dev/snarf")
                            .on_click(cx.listener(|this, _ev, _win, cx| {
                                let val = this.input_state.read(cx).value().to_string();
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(val));
                            })),
                    ),
            )
            .child(div().w(px(420.0)).child(Input::new(&self.input_state)))
    }
}

fn main() {
    let _ = r9_gpui::run_r9_gpui_app("gpui-smoke", |cx: &mut App| {
        gpui_component::init(cx);
        let _ = cx.open_window(WindowOptions::default(), |window, cx| {
            let view = cx.new(|cx| SmokeGallery::new(window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        });
    });
}
```

---

## 12. `xtask` SPIR-V Build Step, `UNSAFE-AUDIT.md` Delta & Verification Exit Gates

### 12.1 Offline WGSL -> SPIR-V Compilation in `xtask`
In `xtask/src/std_build.rs`, add a pre-build step invoking pure-Rust `naga` (already pure Rust on the build host, zero C/LLVM toolchain required) to compile `sys/src/lib/r9-gpui/shaders/*.wgsl` into `sys/src/lib/r9-gpui/shaders/spv/*.spv` whenever shader sources change, verifying deterministic SHA-256 hashes in Nix.

### 12.2 `UNSAFE-AUDIT.md` Delta

* **`sys/src/lib/r9-gpui/`:** **Zero `unsafe` blocks** (`#![forbid(unsafe_code)]` enforced at crate root; even GPU instance serialization into `MappedBlob` uses safe little-endian slice writes in `StagingCursor`).

### 12.3 Phase GPUI.1 Automated Verification Gates (`xtask` & Nix QEMU)

All gates execute symmetrically on **`x86_64` (`q35`, `-smp 2`, `-device virtio-vga-gl`)** and **`aarch64` (`virt`, `-smp 2`, `-device virtio-gpu-gl-device`)**:

1. **Host Shaper, Atlas & Serializer Unit Gate (`cargo test -p r9-gpui --lib`):**
   * Verify `R9TextSystem::layout_line` and `rasterize_glyph` against `EMBEDDED_FALLBACK_MONO_TTF` across ASCII, UTF-8 multi-byte codepoints, and fractional `subpixel_variant` offsets.
   * Verify `StagingCursor` `std430` byte alignment and exact stride serialization (`96B` `Quad`, `80B` `Shadow`, `80B` `MonochromeSprite`, `80B` `PolychromeSprite`, `64B` `Underline`).
   * Verify `rune_to_gpui_keystroke` mapping across `Ctrl+A..Ctrl+Z`, printable Unicode, and Plan 9 PUA navigation keys (`\u{F001}..=\u{F800}`).
2. **QEMU `#G` Venus `gpui_kit_smoke` Interactive Gate (`gpui1_kit_smoke_gate` in `gates/`):**
   * Build via `cargo xtask std --arch {x86-64,aarch64} --program gpui_kit_smoke` and boot in QEMU.
   * Assert all 6 SPIR-V shader modules compile on the host VirtIO-GPU Venus driver, `R9VenusAtlas` uploads `swash` glyph tiles into the `2048x2048` `R8Unorm` texture, `gpui_component::Button` and `Input` render SDF rounded borders and crisp text at 60 FPS, and clicking `Copy Input -> /dev/snarf` writes the exact `InputState` string to `/dev/snarf`.

---

*Specification authored for Plan r9 Architecture Series — Phase GPUI.1 (Part 2 of 5). Builds upon `r9-gpui-0-foundation-plan.md`. Next in sequence: **Phase GPUI.2 (`r9-gpui-2-rio-plan.md`)** — `sys/src/cmd/rio/` (GPUI Window Manager, `/dev/wsys` 9P2000 Multiplexer, and `#G` Zero-Copy Client & `r9SL` Wayland Compositor).*