# Phase GPUI.0: `r9-gpui` Foundation — `libstd_r9` Shims, `#G` Venus Transport & Input Core
## Architecture Specification & Complete Crate Scaffolding (Part 1 of 5 in the `r9-gpui` Series)

---

## 1. Executive Scope & Architectural Role in the 5-Phase `r9-gpui` Series

Adopting **GPUI + `gpui-kit` (`gpui-pre` + `gpui-base` + `gpui-component`)** as Plan r9's universal userland GUI engine gives `rio`, `acme`, `chat-rs`, and cluster administration tools hardware-accelerated 60–120 FPS rendering, docking split-panes, popovers, command palettes, virtualized lists, and a 200,000-line `ropey`/`sum-tree` code editor out of the box.

Because Plan r9 enforces a **strictly closed syscall table**, **zero `libc` / zero POSIX sockets / zero `epoll`**, **`cargo -Zbuild-std` against `sys/src/libstd_r9/`**, and **explicit `UNSAFE-AUDIT.md` tracking**, **Phase GPUI.0** builds the exact OS-level foundation required before `gpui::Platform` (`Phase GPUI.1`) compiles cleanly on `x86_64` and `aarch64`.

### Complete 5-Document `r9-gpui` Master Roadmap

| Phase | Specification File | Target Crates / Directories | Core Deliverable |
| :--- | :--- | :--- | :--- |
| **Phase GPUI.0** *(This File)* | `r9-gpui-0-foundation-plan.md` | `sys/vendor/r9-patches/`, `sys/src/lib/r9-venus/`, `sys/src/lib/r9-draw/` | `libstd_r9` `[patch.crates-io]` shims (`parking_lot_core` via `semacquire`/`semrelease`, 9P `notify`, zero-`epoll` executor gating), `#G` (`/dev/gpu`) Venus blob/fence/command ring transport, and 49B `Mousectl` + raw UTF-8 `Keyboardctl` + `/dev/snarf`. |
| **Phase GPUI.1** | `r9-gpui-1-platform-plan.md` | `sys/src/lib/r9-gpui/` | Complete `gpui::Platform`, `PlatformDispatcher` (`#\|` pipe waker), `PlatformTextSystem` (`swash`/`cosmic-text` pure-Rust shaping), `PlatformAtlas` (`#G` `R8`/`RGBA8` textures), and `R9VenusRenderer` (6 offline SPIR-V shaders rendering `gpui::Scene`). |
| **Phase GPUI.2** | `r9-gpui-2-rio-plan.md` | `sys/src/cmd/rio/` | GPUI-powered `rio` window manager & `/dev/wsys` synthetic 9P2000 multiplexer, Button-3 sweep/menu chrome, universal `/dev/snarf`, and zero-copy `#G` `PolychromeSprite` compositing for native and `r9SL` Wayland windows. |
| **Phase GPUI.3** | `r9-gpui-3-acme-plan.md` | `sys/src/cmd/acme/` | Next-generation `acme` IDE built on `gpui-kit` (`DockArea`, 200K-line `ropey` + pure-Rust `syntect` editor, menus, inputs), `Plan9ChordLayer` (3-button `1+2`/`1+3`/`B2`/`B3` chords), `/mnt/acme` 9P server, and `#\|` embedded `rc` terminals. |
| **Phase GPUI.4** | `r9-gpui-4-chat-r9sl-plan.md` | `sys/src/cmd/chat/`, `user/r9sl/` | `chat-rs` built on `gpui-kit` (`TextView` Markdown, virtualized lists) over `9P2000.aead` (`EXT_CAP_TOKEN` enclave privacy) + end-to-end `wayproto` `virtio-vsock` bridge connecting Linux `r9-waybridge` Wayland windows into GPUI `rio`. |

```text
============================================================================================
                     PHASE GPUI.0 FOUNDATION STACK (USERLAND <-> KERNEL)
============================================================================================

       [Phase GPUI.1: sys/src/lib/r9-gpui (gpui::Platform + gpui-kit 0.12/0.13)]
                 │                              │                             │
                 ▼                              ▼                             ▼
  ┌────────────────────────────┐ ┌─────────────────────────────┐ ┌─────────────────────────┐
  │ 1. sys/vendor/r9-patches/  │ │ 2. sys/src/lib/r9-venus/    │ │ 3. sys/src/lib/r9-draw/ │
  │ • parking_lot_core (r9 sem)│ │ • /dev/gpu/clone -> <ctx>/  │ │ • 49B Mousectl ('m'/'r')│
  │ • notify-r9 (Qid.vers/9P)  │ │ • segattach SG_SHARED blobs │ │ • rawon UTF-8 Keyboard  │
  │ • gpui-kit feature pin     │ │ • Venus Vulkan wire encoder │ │ • /dev/draw/new & wctl  │
  │   (syntect, no C/smol)     │ │ • Fence sync & host blits   │ │ • /dev/snarf + version  │
  └──────────────┬─────────────┘ └──────────────┬──────────────┘ └────────────┬────────────┘
                 │                              │                             │
                 ▼                              ▼                             ▼
       semacquire / semrelease        #G (/dev/gpu/<ctx>/*)         #i (/dev/draw), /dev/mouse
       /dev/bintime, Tstat            VirtIO-GPU Venus Capset 4     /dev/cons, /dev/consctl
```

---

## 2. Workspace Dependency Strategy & `[patch.crates-io]` Matrix

Unlike `dioxus-core`, upstream `gpui-pre` and `gpui-kit` assume desktop OS crates (`parking_lot`, `notify`, `smol`, `instant`, and optional C `tree-sitter`). Rather than polluting `sys/src/libstd_r9/` with fake POSIX shims or `libc` symbols, Phase GPUI.0 pins a clean vendor overlay under `sys/vendor/` so `cargo xtask std --arch {x86-64,aarch64}` builds deterministically offline in Nix.

### 2.1 Transitive Dependency Audit & Resolution Table

| Upstream Crate | Pulled By | POSIX / C Hazard on `libstd_r9` | Phase GPUI.0 Resolution (`sys/vendor/`) |
| :--- | :--- | :--- | :--- |
| **`parking_lot_core`** (`0.9`) | `gpui-pre`, `gpui-component` | Selects `futex` (Linux), `ulock` (macOS), or `WaitOnAddress` (Windows) via `libc`. | Add `src/thread_parker/r9.rs` backed directly by Plan r9's hardened `semacquire` and `semrelease` syscalls (`semrace`-verified across `x86_64` & `aarch64`). |
| **`smol` / `async-io` / `polling`** | `gpui-component` | Pulls `polling` (`epoll` / `kqueue`) and `socket2` via `libc`. | Patch `gpui-component` Cargo manifest to drop unused `smol` runtime dependency; route all `Timer` and async background spawns through `gpui::BackgroundExecutor` (`R9Dispatcher` in Phase GPUI.1). |
| **`notify`** (`9.0`) | `gpui-kit` / editor reload | Pulls `inotify` (Linux) and `kqueue` via `libc`. | Replace via `[patch.crates-io]` with `sys/vendor/notify-r9/`: pure-Rust 9P watcher polling `std::fs::metadata` / `Tstat` `qid.vers` (and hooking `9P2000.aead` `Tlease_revoke` notifications when available). |
| **`tree-sitter` + C grammars** | `gpui-component` (`tree-sitter-languages` feature) | Compiles C11 parsers invoking `<stdlib.h>` / `<string.h>`. | Disable `tree-sitter-languages` feature; enable `gpui-kit`'s pure-Rust **`syntect`** (`default-syntaxes` + pure-Rust `onig` replacement `regex-fancy`), preserving zero C code in the build graph. |
| **`raw-window-handle`** (`0.6`) | `gpui-pre` | Pure `#![no_std]` Rust enums (`RawWindowHandle`, `RawDisplayHandle`). | Compiles unmodified; `r9-gpui` adds a custom `Plan9WindowHandle { wsys_id, draw_client_id, gpu_ctx_id }` wrapper internally while returning `AppKit`/`Wayland`-free custom handles if queried. |
| **`cosmic-text` / `swash`** | `r9-gpui` text shaper | Optional `fontconfig` / `mmap` features on Linux. | Configure `default-features = false, features = ["std", "swash"]` so font files load via plain `std::fs::read("/lib/font/ttf/...")` with zero `mmap` or `fontconfig` calls. |

### 2.2 Userland Workspace `Cargo.toml` Patch Configuration (`sys/Cargo.toml`)

```toml
# sys/Cargo.toml (Userland std workspace overlay for Plan r9)
[workspace]
resolver = "2"
members = [
    "src/lib/r9-rt",
    "src/lib/r9-draw",
    "src/lib/r9-venus",
    "src/lib/r9-gpui",      # Phase GPUI.1
    "src/cmd/factotum",
    "src/cmd/rio",          # Phase GPUI.2
    "src/cmd/acme",         # Phase GPUI.3
    "src/cmd/chat",         # Phase GPUI.4
    "vendor/parking_lot_core",
    "vendor/notify-r9",
]

[workspace.dependencies]
r9-rt = { path = "src/lib/r9-rt" }
r9-draw = { path = "src/lib/r9-draw" }
r9-venus = { path = "src/lib/r9-venus" }

# Pinned deterministic Longbridge GPUI + gpui-kit snapshot (vendored under sys/vendor/gpui-kit)
gpui = { package = "gpui-pre", path = "vendor/gpui-pre", default-features = false }
gpui-base = { path = "vendor/gpui-kit/crates/gpui-base", default-features = false }
gpui-component = { path = "vendor/gpui-kit/crates/gpui-component", default-features = false, features = ["syntect-highlighting"] }
gpui-kit = { path = "vendor/gpui-kit/crates/gpui-kit", default-features = false }

[patch.crates-io]
parking_lot_core = { path = "vendor/parking_lot_core" }
notify = { path = "vendor/notify-r9", package = "notify" }
```

---

## 3. Deliverable 1: `libstd_r9` Compatibility Shims (`sys/vendor/`)

### 3.1 `parking_lot_core` Thread Parker over Plan r9 Semaphores (`sys/vendor/parking_lot_core/src/thread_parker/r9.rs`)

Plan r9's kernel recently hardened `semacquire(addr: *mut i32, block: i32) -> i32` and `semrelease(addr: *mut i32, count: i32) -> i32` across both `x86_64` and `aarch64` (verified by the `semrace` 2-CPU contention gate and `tsleep` timed-wakeup support via `tsemacquire(addr: *mut i32, ms: u32)`). Implementing `ThreadParkerT` directly over `semacquire`/`semrelease` requires zero `libc` symbols and gives GPUI's entity locks sub-microsecond uncontended paths and race-free kernel sleeping.

```rust
// sys/vendor/parking_lot_core/src/thread_parker/r9.rs
//! Plan r9 `ThreadParker` implementation for `parking_lot_core` backed by
//! native Plan 9 `semacquire`, `tsemacquire`, and `semrelease` syscalls.
//! Audited in `UNSAFE-AUDIT.md` (3 FFI call sites).

use core::sync::atomic::{AtomicI32, Ordering};
use std::time::Instant;

const STATE_EMPTY: i32 = 0;
const STATE_PARKED: i32 = -1;
const STATE_NOTIFIED: i32 = 1;

pub struct ThreadParker {
    /// Plan 9 kernel semaphore word (`*addr > 0` decrements & returns immediately; `0` sleeps).
    sem: AtomicI32,
    /// Userland park state tracking spurious vs. genuine `unpark` transitions.
    park_state: AtomicI32,
}

impl super::ThreadParkerT for ThreadParker {
    type UnparkHandle = UnparkHandle;

    const IS_CHEAP_TO_CONSTRUCT: bool = true;

    #[inline]
    fn new() -> ThreadParker {
        ThreadParker {
            sem: AtomicI32::new(0),
            park_state: AtomicI32::new(STATE_EMPTY),
        }
    }

    #[inline]
    unsafe fn prepare_park(&self) {
        self.park_state.store(STATE_PARKED, Ordering::Relaxed);
    }

    #[inline]
    unsafe fn timed_out(&self) -> bool {
        self.park_state.load(Ordering::Relaxed) != STATE_EMPTY
    }

    #[inline]
    unsafe fn park(&self) {
        while self.park_state.load(Ordering::Acquire) == STATE_PARKED {
            let sem_ptr = self.sem.as_ptr();
            // SAFETY: `self.sem` is a valid 4-byte aligned `i32` residing on the parked thread's
            // live stack/TLS frame for the entire duration of `park()` -> `unpark()`.
            let _ = unsafe { r9_rt::semacquire(sem_ptr, 1) };
        }
        self.park_state.store(STATE_EMPTY, Ordering::Relaxed);
    }

    #[inline]
    unsafe fn park_until(&self, timeout: Instant) -> bool {
        while self.park_state.load(Ordering::Acquire) == STATE_PARKED {
            let now = Instant::now();
            if now >= timeout {
                // Attempt to transition PARKED -> EMPTY; if an unparker already flipped to NOTIFIED,
                // consume the semaphore token so `self.sem` stays balanced at 0.
                if self
                    .park_state
                    .compare_exchange(
                        STATE_PARKED,
                        STATE_EMPTY,
                        Ordering::Acquire,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    return false;
                }
                let sem_ptr = self.sem.as_ptr();
                // SAFETY: `sem_ptr` points to `self.sem` (`AtomicI32`); `block = 1` drains the
                // token guaranteed to be posted (or about to be posted) by `UnparkHandle::unpark`.
                let _ = unsafe { r9_rt::semacquire(sem_ptr, 1) };
                self.park_state.store(STATE_EMPTY, Ordering::Relaxed);
                return true;
            }

            let rem_ms = timeout
                .saturating_duration_since(now)
                .as_millis()
                .clamp(1, u32::MAX as u128) as u32;
            let sem_ptr = self.sem.as_ptr();
            // SAFETY: `sem_ptr` is a valid 4-byte aligned `i32` live across the timed sleep.
            let r = unsafe { r9_rt::tsemacquire(sem_ptr, rem_ms) };
            if r < 0 && self.park_state.load(Ordering::Acquire) == STATE_PARKED {
                // Timed out in kernel before `semrelease`; loop re-checks `now >= timeout` above.
                continue;
            }
        }
        self.park_state.store(STATE_EMPTY, Ordering::Relaxed);
        true
    }

    #[inline]
    unsafe fn unpark_lock(&self) -> UnparkHandle {
        // We don't need an external lock prior to `unpark`, just return the pointer handle.
        UnparkHandle {
            thread_parker: self,
        }
    }
}

pub struct UnparkHandle {
    thread_parker: *const ThreadParker,
}

impl super::UnparkHandleT for UnparkHandle {
    #[inline]
    unsafe fn unpark(self) {
        // SAFETY: `parking_lot_core`'s queue lock guarantees `thread_parker` remains valid
        // until `park_state` is transitioned to `STATE_NOTIFIED` and `semrelease` completes.
        let parker = unsafe { &*self.thread_parker };
        if parker.park_state.swap(STATE_NOTIFIED, Ordering::Release) == STATE_PARKED {
            let sem_ptr = parker.sem.as_ptr();
            // SAFETY: Wakes the sleeping waiter on `parker.sem` (handles pre-sleep race via kernel `sem_wake`).
            unsafe {
                let _ = r9_rt::semrelease(sem_ptr, 1);
            }
        }
    }
}

#[inline]
pub fn thread_yield() {
    std::thread::yield_now();
}
```

### 3.2 Pure-Rust 9P File Watcher Replacement (`sys/vendor/notify-r9/`)

Replaces `notify` 9.0 (`inotify`/`kqueue`/`FSEvents`) with a 100% `#![forbid(unsafe_code)]` crate implementing `notify`'s public types (`RecommendedWatcher`, `Watcher`, `RecursiveMode`, `Event`, `EventKind`, `Config`) using lightweight background `std::fs::metadata` (`Tstat` length + modification timestamp) checks—zero `libc`, zero `epoll`, and compatible with both local Fossil mounts and remote `9P2000.aead` `QTLEASED` namespaces.

```toml
# sys/vendor/notify-r9/Cargo.toml
[package]
name = "notify"
version = "9.0.0"
edition = "2021"
description = "Pure-Rust Plan r9 9P metadata/lease watcher drop-in for notify"
license = "MIT OR Apache-2.0"
```

```rust
// sys/vendor/notify-r9/src/lib.rs
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RecursiveMode {
    Recursive,
    NonRecursive,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventKind {
    Any,
    Create,
    Modify,
    Remove,
}

#[derive(Clone, Debug)]
pub struct Event {
    pub kind: EventKind,
    pub paths: Vec<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct Config {
    poll_interval: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_millis(500),
        }
    }
}

impl Config {
    pub fn with_poll_interval(mut self, dur: Duration) -> Self {
        self.poll_interval = dur.max(Duration::from_millis(100));
        self
    }
}

#[derive(Debug)]
pub struct Error {
    msg: String,
}

impl Error {
    pub fn generic(msg: impl Into<String>) -> Self {
        Self { msg: msg.into() }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = core::result::Result<T, Error>;

pub trait EventHandler: Send + 'static {
    fn handle_event(&mut self, event: Result<Event>);
}

impl<F> EventHandler for F
where
    F: FnMut(Result<Event>) + Send + 'static,
{
    fn handle_event(&mut self, event: Result<Event>) {
        (self)(event);
    }
}

impl EventHandler for Sender<Result<Event>> {
    fn handle_event(&mut self, event: Result<Event>) {
        let _ = self.send(event);
    }
}

pub trait Watcher: Sized {
    fn new<F: EventHandler>(event_handler: F, config: Config) -> Result<Self>;
    fn watch(&mut self, path: &Path, recursive_mode: RecursiveMode) -> Result<()>;
    fn unwatch(&mut self, path: &Path) -> Result<()>;
}

#[derive(Copy, Clone, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

struct WatchState {
    roots: HashMap<PathBuf, RecursiveMode>,
    stamps: HashMap<PathBuf, FileStamp>,
    stopped: bool,
}

pub struct RecommendedWatcher {
    state: Arc<Mutex<WatchState>>,
}

impl Watcher for RecommendedWatcher {
    fn new<F: EventHandler>(mut event_handler: F, config: Config) -> Result<Self> {
        let state = Arc::new(Mutex::new(WatchState {
            roots: HashMap::new(),
            stamps: HashMap::new(),
            stopped: false,
        }));
        let worker_state = Arc::clone(&state);
        let interval = config.poll_interval;

        thread::spawn(move || loop {
            thread::sleep(interval);
            let mut events = Vec::new();
            {
                let Ok(mut st) = worker_state.lock() else {
                    break;
                };
                if st.stopped {
                    break;
                }
                let roots_snapshot: Vec<(PathBuf, RecursiveMode)> =
                    st.roots.iter().map(|(p, &m)| (p.clone(), m)).collect();

                let mut seen = HashMap::new();
                for (root, mode) in roots_snapshot {
                    collect_stamps(&root, mode == RecursiveMode::Recursive, &mut seen);
                }

                for (path, stamp) in &seen {
                    match st.stamps.get(path) {
                        None => events.push(Event {
                            kind: EventKind::Create,
                            paths: vec![path.clone()],
                        }),
                        Some(old) if old != stamp => events.push(Event {
                            kind: EventKind::Modify,
                            paths: vec![path.clone()],
                        }),
                        _ => {}
                    }
                }
                for old_path in st.stamps.keys() {
                    if !seen.contains_key(old_path) {
                        events.push(Event {
                            kind: EventKind::Remove,
                            paths: vec![old_path.clone()],
                        });
                    }
                }
                st.stamps = seen;
            }

            for ev in events {
                event_handler.handle_event(Ok(ev));
            }
        });

        Ok(Self { state })
    }

    fn watch(&mut self, path: &Path, recursive_mode: RecursiveMode) -> Result<()> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| Error::generic("watcher poisoned"))?;
        let p = path.to_path_buf();
        collect_stamps(
            &p,
            recursive_mode == RecursiveMode::Recursive,
            &mut st.stamps,
        );
        st.roots.insert(p, recursive_mode);
        Ok(())
    }

    fn unwatch(&mut self, path: &Path) -> Result<()> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| Error::generic("watcher poisoned"))?;
        st.roots.remove(path);
        Ok(())
    }
}

impl Drop for RecommendedWatcher {
    fn drop(&mut self) {
        if let Ok(mut st) = self.state.lock() {
            st.stopped = true;
        }
    }
}

pub fn recommended_watcher<F: EventHandler>(event_handler: F) -> Result<RecommendedWatcher> {
    RecommendedWatcher::new(event_handler, Config::default())
}

fn collect_stamps(path: &Path, recursive: bool, out: &mut HashMap<PathBuf, FileStamp>) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.is_file() {
        out.insert(
            path.to_path_buf(),
            FileStamp {
                len: meta.len(),
                modified: meta.modified().ok(),
            },
        );
    } else if meta.is_dir() {
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            let child = entry.path();
            if let Ok(cmeta) = entry.metadata() {
                if cmeta.is_file() {
                    out.insert(
                        child,
                        FileStamp {
                            len: cmeta.len(),
                            modified: cmeta.modified().ok(),
                        },
                    );
                } else if recursive && cmeta.is_dir() {
                    collect_stamps(&child, true, out);
                }
            }
        }
    }
}
```

---

## 4. Deliverable 2: `sys/src/lib/r9-venus/` (`#G` VirtIO-GPU Venus Transport Crate)

GPUI renders its per-frame `Scene` (`Shadow`, `Quad`, `PaintedPath`, `Underline`, `MonochromeSprite`, `PolychromeSprite`) as instanced GPU draws. Rather than pulling in `wgpu` or gigabyte-scale Mesa/LLVM userland drivers, **`sys/src/lib/r9-venus/`** speaks the **VirtIO-GPU Venus (Vulkan Capability Set 4)** wire protocol directly over Plan r9's synthetic `#G` device (`/dev/gpu/clone` -> `/dev/gpu/<ctx>/{ctl, cmd, blob, fence}`), sharing the exact lightweight pattern proven by `r9-infer`.

### 4.1 Crate Layout & `Cargo.toml` (`sys/src/lib/r9-venus/`)

```text
sys/src/lib/r9-venus/
├── Cargo.toml
└── src/
    ├── lib.rs              # #![no_std] compatible crate root, public exports
    ├── sys.rs              # Audited Plan 9 syscall boundary (open, read, write, close, segattach, segdetach)
    ├── context.rs          # /dev/gpu/clone context lifecycle, fence creation/wait, & scanout export
    ├── blob.rs             # Host-visible GPU staging & texture blobs + RAII `segattach(SG_SHARED)` mapping
    └── wire.rs             # Pure-Rust `#![forbid(unsafe_code)]` Venus Vulkan wire packet encoder
```

```toml
# sys/src/lib/r9-venus/Cargo.toml
[package]
name = "r9-venus"
version = "0.1.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "Pure-Rust Plan r9 #G (/dev/gpu) VirtIO-GPU Venus transport, shared blobs, and wire encoder"
license = "MIT OR Apache-2.0"

[dependencies]
r9-rt = { path = "../r9-rt" }
spin = { version = "0.9", default-features = false, features = ["spin_mutex"] }
```

### 4.2 Crate Root & Audited `#G` Syscall Boundary (`src/lib.rs`, `src/sys.rs`)

```rust
// sys/src/lib/r9-venus/src/lib.rs
#![no_std]

extern crate alloc;

pub mod blob;
pub mod context;
pub(crate) mod sys;
pub mod wire;

pub use blob::{BlobUsage, GpuBlob, MappedBlob};
pub use context::{FenceId, GpuContext, GpuResId, VenusError};
pub use wire::{VenusEncoder, VkExtent2D, VkFormat, VkRect2D};
```

```rust
// sys/src/lib/r9-venus/src/sys.rs
//! Audited Plan 9 syscall boundary for `r9-venus` (`UNSAFE-AUDIT.md`).
//! Wraps file descriptor I/O and `segattach` / `segdetach` for `#G` shared staging blobs.

pub const OREAD: i32 = 0;
pub const OWRITE: i32 = 1;
pub const ORDWR: i32 = 2;

/// Plan 9 `segattach` attribute flag for shared host-visible `#G` blob memory.
pub const SG_SHARED: i32 = 0x01;

#[inline]
pub fn sys_open(cpath_nul: &[u8], mode: i32) -> Result<i32, i32> {
    if cpath_nul.last() != Some(&0) {
        return Err(-1);
    }
    // SAFETY: `cpath_nul` is verified NUL-terminated and valid across the syscall.
    let fd = unsafe { r9_rt::open(cpath_nul.as_ptr(), mode) };
    if fd < 0 { Err(fd) } else { Ok(fd) }
}

#[inline]
pub fn sys_read(fd: i32, buf: &mut [u8]) -> Result<usize, i32> {
    if fd < 0 {
        return Err(-1);
    }
    // SAFETY: `buf` is writable for `buf.len()` bytes.
    let n = unsafe { r9_rt::read(fd, buf.as_mut_ptr(), buf.len()) };
    if n < 0 { Err(n as i32) } else { Ok(n as usize) }
}

#[inline]
pub fn sys_write(fd: i32, buf: &[u8]) -> Result<usize, i32> {
    if fd < 0 {
        return Err(-1);
    }
    // SAFETY: `buf` is readable for `buf.len()` bytes.
    let n = unsafe { r9_rt::write(fd, buf.as_ptr(), buf.len()) };
    if n < 0 { Err(n as i32) } else { Ok(n as usize) }
}

#[inline]
pub fn sys_close(fd: i32) {
    if fd >= 0 {
        // SAFETY: `fd` is a valid non-negative Plan 9 file descriptor.
        unsafe {
            r9_rt::close(fd);
        }
    }
}

/// Attaches a named kernel `#G` GPU blob segment (`"gpu-blob-<ctx>-<blob_id>\0"`) into user VA space.
#[inline]
pub fn sys_segattach_blob(class_nul: &[u8], len: usize) -> Result<*mut u8, i32> {
    if class_nul.last() != Some(&0) || len == 0 {
        return Err(-1);
    }
    // SAFETY: `class_nul` is NUL-terminated; `va = 0` lets the kernel choose a page-aligned free region
    // of exact size `len` bytes. Return value `-1isize as *mut u8` indicates failure per Plan 9 ABI.
    let ptr = unsafe { r9_rt::segattach(SG_SHARED, class_nul.as_ptr(), core::ptr::null_mut(), len) };
    if ptr.is_null() || (ptr as usize) == usize::MAX {
        Err(-1)
    } else {
        Ok(ptr)
    }
}

#[inline]
pub fn sys_segdetach_blob(addr: *mut u8) {
    if !addr.is_null() && (addr as usize) != usize::MAX {
        // SAFETY: `addr` is the base virtual address previously returned by `sys_segattach_blob`.
        unsafe {
            let _ = r9_rt::segdetach(addr);
        }
    }
}
```

### 4.3 `#G` Context, Fence Synchronization & Host Resource IDs (`src/context.rs`)

Opening `/dev/gpu/clone` (or a remote mesh GPU mounted at `/n/gpu/dev/gpu/clone`) allocates an isolated Venus context `<ctx>` and returns its decimal context ID on `read`. `GpuContext` opens `<ctx>/cmd`, `<ctx>/blob`, and `<ctx>/fence`, batches serialized Venus command streams up to 64 KB, and synchronizes frame presentation via 64-bit monotonic fences.

```rust
// sys/src/lib/r9-venus/src/context.rs
#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use spin::Mutex;

use crate::sys::{sys_close, sys_open, sys_read, sys_write, OREAD, ORDWR, OWRITE};

/// 32-bit VirtIO-GPU host resource handle (`RESOURCE_CREATE_BLOB` / `#i` `'G'` bind target).
pub type GpuResId = u32;
/// 64-bit monotonic `#G` fence sequence identifier.
pub type FenceId = u64;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum VenusError {
    OpenFailed(i32),
    MalformedContextId,
    WriteFailed(i32),
    FenceTimeout,
    BlobAllocFailed,
    SegmentMapFailed,
}

pub struct GpuContext {
    pub ctx_id: u32,
    prefix: String,
    ctl_fd: i32,
    cmd_fd: i32,
    blob_fd: i32,
    fence_fd: i32,
    next_obj_id: AtomicU64,
    next_blob_mem_id: AtomicU32,
    next_fence: AtomicU64,
    cmd_ring: Mutex<Vec<u8>>,
}

impl GpuContext {
    /// Opens `/dev/gpu/clone` (or a custom mount prefix such as `"/dev/gpu"`), reads the assigned
    /// `<ctx>` directory ID, and initializes the Venus capability-set-4 stream.
    pub fn open(prefix: &str) -> Result<Self, VenusError> {
        let base = prefix.trim_end_matches('/');
        let clone_cstr = nul_terminate(&format!("{base}/clone"));
        let ctl_fd = sys_open(&clone_cstr, ORDWR).map_err(VenusError::OpenFailed)?;

        let mut id_buf = [0u8; 32];
        let n = sys_read(ctl_fd, &mut id_buf).map_err(|e| {
            sys_close(ctl_fd);
            VenusError::OpenFailed(e)
        })?;
        let ctx_id = parse_ascii_u32(&id_buf[..n]).ok_or_else(|| {
            sys_close(ctl_fd);
            VenusError::MalformedContextId
        })?;

        let cmd_cstr = nul_terminate(&format!("{base}/{ctx_id}/cmd"));
        let blob_cstr = nul_terminate(&format!("{base}/{ctx_id}/blob"));
        let fence_cstr = nul_terminate(&format!("{base}/{ctx_id}/fence"));

        let cmd_fd = sys_open(&cmd_cstr, OWRITE).map_err(|e| {
            sys_close(ctl_fd);
            VenusError::OpenFailed(e)
        })?;
        let blob_fd = sys_open(&blob_cstr, ORDWR).map_err(|e| {
            sys_close(cmd_fd);
            sys_close(ctl_fd);
            VenusError::OpenFailed(e)
        })?;
        let fence_fd = sys_open(&fence_cstr, ORDWR).map_err(|e| {
            sys_close(blob_fd);
            sys_close(cmd_fd);
            sys_close(ctl_fd);
            VenusError::OpenFailed(e)
        })?;

        // Initialize context in Venus 3D mode (`capset venus` written to ctl)
        let _ = sys_write(ctl_fd, b"init capset=venus\n");

        Ok(Self {
            ctx_id,
            prefix: String::from(base),
            ctl_fd,
            cmd_fd,
            blob_fd,
            fence_fd,
            next_obj_id: AtomicU64::new(100),
            next_blob_mem_id: AtomicU32::new(1),
            next_fence: AtomicU64::new(1),
            cmd_ring: Mutex::new(Vec::with_capacity(65536)),
        })
    }

    #[inline]
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    #[inline]
    pub(crate) fn ctl_fd(&self) -> i32 {
        self.ctl_fd
    }

    #[inline]
    pub(crate) fn blob_fd(&self) -> i32 {
        self.blob_fd
    }

    /// Allocates a monotonically unique 64-bit Venus Vulkan object handle ID (`VkDevice`, `VkBuffer`, `VkImage`, `VkPipeline`, etc.).
    #[inline]
    pub fn alloc_venus_object_id(&self) -> u64 {
        self.next_obj_id.fetch_add(1, Ordering::Relaxed)
    }

    #[inline]
    pub(crate) fn alloc_blob_slot_id(&self) -> u32 {
        self.next_blob_mem_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Queues encoded Venus Vulkan command bytes into the context's 64 KB submission buffer.
    pub fn submit_bytes(&self, encoded_venus_cmds: &[u8]) -> Result<(), VenusError> {
        let mut ring = self.cmd_ring.lock();
        if ring.len() + encoded_venus_cmds.len() > 65536 && !ring.is_empty() {
            sys_write(self.cmd_fd, &ring).map_err(VenusError::WriteFailed)?;
            ring.clear();
        }
        if encoded_venus_cmds.len() > 65536 {
            sys_write(self.cmd_fd, encoded_venus_cmds).map_err(VenusError::WriteFailed)?;
        } else {
            ring.extend_from_slice(encoded_venus_cmds);
        }
        Ok(())
    }

    /// Flushes queued Venus commands to `/dev/gpu/<ctx>/cmd`, emits a host VirtIO fence, and returns its `FenceId`.
    pub fn flush_and_signal_fence(&self) -> Result<FenceId, VenusError> {
        {
            let mut ring = self.cmd_ring.lock();
            if !ring.is_empty() {
                sys_write(self.cmd_fd, &ring).map_err(VenusError::WriteFailed)?;
                ring.clear();
            }
        }
        let fence_id = self.next_fence.fetch_add(1, Ordering::Relaxed);
        let cmd = format!("emit {fence_id}\n");
        sys_write(self.fence_fd, cmd.as_bytes()).map_err(VenusError::WriteFailed)?;
        Ok(fence_id)
    }

    /// Blocks until the host GPU retires `target_fence` on `/dev/gpu/<ctx>/fence`.
    pub fn wait_fence(&self, target_fence: FenceId) -> Result<(), VenusError> {
        let wait_cmd = format!("wait {target_fence}\n");
        sys_write(self.fence_fd, wait_cmd.as_bytes()).map_err(VenusError::WriteFailed)?;

        let mut status = [0u8; 32];
        loop {
            let n = sys_read(self.fence_fd, &mut status).map_err(|_| VenusError::FenceTimeout)?;
            if n == 0 {
                return Err(VenusError::FenceTimeout);
            }
            if let Some(retired) = parse_ascii_u64(&status[..n]) {
                if retired >= target_fence {
                    return Ok(());
                }
            }
        }
    }

    /// Requests an immediate host-to-host VRAM blit between two `GpuResId` textures (used by `rio`).
    pub fn host_blit_resource(
        &self,
        src_res: GpuResId,
        dst_res: GpuResId,
        src_xywh: (i32, i32, i32, i32),
        dst_xywh: (i32, i32, i32, i32),
    ) -> Result<(), VenusError> {
        let ctl = format!(
            "blit {} {} {} {} {} {} {} {} {} {}\n",
            src_res,
            dst_res,
            src_xywh.0,
            src_xywh.1,
            src_xywh.2,
            src_xywh.3,
            dst_xywh.0,
            dst_xywh.1,
            dst_xywh.2,
            dst_xywh.3
        );
        sys_write(self.ctl_fd, ctl.as_bytes()).map_err(VenusError::WriteFailed)?;
        Ok(())
    }
}

impl Drop for GpuContext {
    fn drop(&mut self) {
        let _ = sys_write(self.ctl_fd, b"close\n");
        sys_close(self.fence_fd);
        sys_close(self.blob_fd);
        sys_close(self.cmd_fd);
        sys_close(self.ctl_fd);
    }
}

pub(crate) fn nul_terminate(s: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(s.len() + 1);
    v.extend_from_slice(s.as_bytes());
    v.push(0);
    v
}

pub(crate) fn parse_ascii_u32(buf: &[u8]) -> Option<u32> {
    parse_ascii_u64(buf).and_then(|v| u32::try_from(v).ok())
}

pub(crate) fn parse_ascii_u64(buf: &[u8]) -> Option<u64> {
    let s = core::str::from_utf8(buf).ok()?.trim();
    let token = s.split_whitespace().next()?;
    token.parse::<u64>().ok()
}

/// Dummy `OREAD` usage silencer when compiled without optional debug readers.
const _: i32 = OREAD;
```

### 4.4 Host-Visible `#G` GPU Blobs & `segattach` Zero-Copy Staging (`src/blob.rs`)

GPUI streams per-frame instance arrays (`Quad`, `Shadow`, `MonochromeSprite`, `PolychromeSprite`, `PaintedPath`, `Underline`) and glyph atlas tiles to the GPU. `GpuBlob::alloc` provisions a VirtIO-GPU `RESOURCE_CREATE_BLOB` via `/dev/gpu/<ctx>/blob`, returning its global 32-bit `gpu_res_id` (so offscreen window render targets can be exported straight to `rio` via `/dev/wsys/<id>/wctl` `bind-gpu <gpu_res_id> <w> <h>`!), while `MappedBlob` attaches host-mappable staging memory directly into userland VA space via `segattach(SG_SHARED)` with zero `mmap` syscalls.

```rust
// sys/src/lib/r9-venus/src/blob.rs
use alloc::format;
use alloc::sync::Arc;

use crate::context::{ nul_terminate, parse_ascii_u32, GpuContext, GpuResId, VenusError };
use crate::sys::{sys_segattach_blob, sys_segdetach_blob, sys_read, sys_write};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BlobUsage {
    /// Host-mappable coherent staging ring (`BLOBS_FLAG_USE_MAPPABLE`) for GPUI scene instance buffers & glyph uploads.
    HostMappableStaging,
    /// Shareable device-local render target / texture (`BLOBS_FLAG_USE_SHAREABLE`) exportable across `rio` & `r9SL`.
    DeviceRenderTarget,
}

/// RAII handle to a `#G` VirtIO-GPU Venus blob resource (`gpu_res_id`).
pub struct GpuBlob {
    ctx: Arc<GpuContext>,
    pub blob_slot_id: u32,
    pub gpu_res_id: GpuResId,
    pub size_bytes: usize,
    pub usage: BlobUsage,
}

impl GpuBlob {
    /// Allocates a page-aligned `#G` Venus blob and retrieves its host `gpu_res_id`.
    pub fn alloc(
        ctx: &Arc<GpuContext>,
        size_bytes: usize,
        usage: BlobUsage,
    ) -> Result<Self, VenusError> {
        let aligned_size = (size_bytes.max(4096) + 4095) & !4095;
        let slot_id = ctx.alloc_blob_slot_id();
        let mode_str = match usage {
            BlobUsage::HostMappableStaging => "mappable",
            BlobUsage::DeviceRenderTarget => "shareable",
        };

        // Request kernel `#G` driver to emit `VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB`
        let req = format!("alloc {slot_id} {aligned_size} {mode_str}\n");
        sys_write(ctx.blob_fd(), req.as_bytes()).map_err(|_| VenusError::BlobAllocFailed)?;

        let mut reply = [0u8; 48];
        let n = sys_read(ctx.blob_fd(), &mut reply).map_err(|_| VenusError::BlobAllocFailed)?;
        let gpu_res_id = parse_ascii_u32(&reply[..n]).ok_or(VenusError::BlobAllocFailed)?;

        Ok(Self {
            ctx: Arc::clone(ctx),
            blob_slot_id: slot_id,
            gpu_res_id,
            size_bytes: aligned_size,
            usage,
        })
    }

    /// Fallback write path via `/dev/gpu/<ctx>/blob` when `segattach` is not requested.
    pub fn write_at(&self, offset: usize, data: &[u8]) -> Result<(), VenusError> {
        if offset + data.len() > self.size_bytes {
            return Err(VenusError::BlobAllocFailed);
        }
        if let Ok(mut mapped) = MappedBlob::attach_ref(self) {
            mapped.as_mut_slice()[offset..offset + data.len()].copy_from_slice(data);
            return Ok(());
        }
        Err(VenusError::SegmentMapFailed)
    }
}

impl Drop for GpuBlob {
    fn drop(&mut self) {
        let cmd = format!("free {}\n", self.gpu_res_id);
        let _ = sys_write(self.ctx.blob_fd(), cmd.as_bytes());
    }
}

/// Safe RAII wrapper around a `segattach(SG_SHARED)` mapping of a `HostMappableStaging` `GpuBlob`.
/// Audited in `UNSAFE-AUDIT.md` (1 slice projection over verified kernel segment bounds).
pub struct MappedBlob {
    blob: Option<GpuBlob>,
    base_ptr: *mut u8,
    len: usize,
}

// SAFETY: `MappedBlob` uniquely owns its userland virtual segment attachment `[base_ptr .. base_ptr + len)`
// and detaches it on `Drop`. Concurrent access across threads requires `&mut MappedBlob` or external sync.
unsafe impl Send for MappedBlob {}

impl MappedBlob {
    /// Consumes an owned `GpuBlob` and maps its host-visible backing pages into userland VA space.
    pub fn attach(blob: GpuBlob) -> Result<Self, VenusError> {
        if blob.usage != BlobUsage::HostMappableStaging {
            return Err(VenusError::SegmentMapFailed);
        }
        let seg_name = nul_terminate(&format!(
            "gpu-blob-{}-{}",
            blob.ctx.ctx_id, blob.blob_slot_id
        ));
        let ptr = sys_segattach_blob(&seg_name, blob.size_bytes)
            .map_err(|_| VenusError::SegmentMapFailed)?;
        let len = blob.size_bytes;
        Ok(Self {
            blob: Some(blob),
            base_ptr: ptr,
            len,
        })
    }

    fn attach_ref(blob: &GpuBlob) -> Result<Self, VenusError> {
        if blob.usage != BlobUsage::HostMappableStaging {
            return Err(VenusError::SegmentMapFailed);
        }
        let seg_name = nul_terminate(&format!(
            "gpu-blob-{}-{}",
            blob.ctx.ctx_id, blob.blob_slot_id
        ));
        let ptr = sys_segattach_blob(&seg_name, blob.size_bytes)
            .map_err(|_| VenusError::SegmentMapFailed)?;
        Ok(Self {
            blob: None,
            base_ptr: ptr,
            len: blob.size_bytes,
        })
    }

    #[inline]
    pub fn gpu_res_id(&self) -> Option<GpuResId> {
        self.blob.as_ref().map(|b| b.gpu_res_id)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `self.base_ptr` was attached by the kernel via `segattach(SG_SHARED, ..., self.len)`
        // and remains valid and exclusively borrowed via `&self` until `segdetach` in `Drop`.
        unsafe { core::slice::from_raw_parts(self.base_ptr, self.len) }
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: `self.base_ptr` is valid for `self.len` bytes and `&mut self` guarantees exclusive access.
        unsafe { core::slice::from_raw_parts_mut(self.base_ptr, self.len) }
    }
}

impl Drop for MappedBlob {
    fn drop(&mut self) {
        sys_segdetach_blob(self.base_ptr);
        // `self.blob` drops immediately after `segdetach`, freeing the `#G` resource if owned.
    }
}
```

### 4.5 Pure-Rust Venus Vulkan Wire Encoder (`src/wire.rs`)

Encodes 4-byte-aligned Venus command packets (`#![forbid(unsafe_code)]`) for the exact Vulkan entry points required by `r9-gpui`'s 6 SPIR-V `Scene` pipelines (`Phase GPUI.1`): shader module creation from embedded `&[u32]` SPIR-V words, image/sampler creation for `PlatformAtlas`, dynamic rendering (`vkCmdBeginRendering` / `vkCmdEndRendering`), descriptor/push-constant binding, and instanced draws (`vkCmdDraw`).

```rust
// sys/src/lib/r9-venus/src/wire.rs
#![forbid(unsafe_code)]

use alloc::vec::Vec;
use crate::context::GpuResId;

/// Subset of Vulkan `VkFormat` discriminants used by GPUI render targets and glyph/icon atlases.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum VkFormat {
    R8Unorm = 9,            // Monochrome glyph & Lucide icon mask atlas
    R8G8B8A8Unorm = 37,     // Polychrome emoji / image atlas & subpixel masks
    B8G8R8A8Unorm = 44,     // Standard GPUI / Wayland window scanout format
    B8G8R8A8Srgb = 50,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct VkExtent2D {
    pub width: u32,
    pub height: u32,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct VkRect2D {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

// Venus Command Type Discriminants (`VnCommandTypeEXT`, 4-byte wire header: `[cmd_type, cmd_flags]`)
const VN_CMD_CREATE_SHADER_MODULE: u32          = 39;
const VN_CMD_DESTROY_SHADER_MODULE: u32         = 40;
const VN_CMD_CREATE_GRAPHICS_PIPELINES: u32     = 45;
const VN_CMD_BIND_IMAGE_MEMORY_BLOB_R9: u32     = 0x7900_0001; // Bind VkImage/VkBuffer obj_id -> #G gpu_res_id
const VN_CMD_BEGIN_COMMAND_BUFFER: u32          = 75;
const VN_CMD_END_COMMAND_BUFFER: u32            = 76;
const VN_CMD_CMD_BIND_PIPELINE: u32             = 78;
const VN_CMD_CMD_SET_VIEWPORT: u32              = 79;
const VN_CMD_CMD_SET_SCISSOR: u32               = 80;
const VN_CMD_CMD_BIND_DESCRIPTOR_SETS: u32      = 88;
const VN_CMD_CMD_DRAW: u32                      = 91;
const VN_CMD_CMD_COPY_BUFFER_TO_IMAGE: u32      = 101;
const VN_CMD_CMD_PUSH_CONSTANTS: u32            = 107;
const VN_CMD_CMD_PIPELINE_BARRIER: u32          = 108;
const VN_CMD_CMD_BEGIN_RENDERING: u32           = 261; // Vulkan 1.3 Dynamic Rendering (zero VkRenderPass boilerplate)
const VN_CMD_CMD_END_RENDERING: u32             = 262;
const VN_CMD_QUEUE_SUBMIT: u32                  = 71;

/// Pure-Rust 4-byte-aligned Venus wire serializer (`#![forbid(unsafe_code)]`).
pub struct VenusEncoder {
    buf: Vec<u8>,
}

impl Default for VenusEncoder {
    fn default() -> Self {
        Self::with_capacity(16384)
    }
}

impl VenusEncoder {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    #[inline]
    pub fn clear(&mut self) {
        self.buf.clear();
    }

    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    #[inline]
    pub fn put_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn put_i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn put_u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn put_f32(&mut self, v: f32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn put_padded_bytes(&mut self, bytes: &[u8]) {
        self.put_u64(bytes.len() as u64);
        self.buf.extend_from_slice(bytes);
        let rem = bytes.len() & 3;
        if rem != 0 {
            for _ in 0..(4 - rem) {
                self.buf.push(0);
            }
        }
    }

    #[inline]
    fn begin_cmd(&mut self, cmd_type: u32, flags: u32) {
        self.put_u32(cmd_type);
        self.put_u32(flags);
    }

    /// Encodes `vkCreateShaderModule` from an offline pre-compiled `.spv` byte slice.
    pub fn encode_create_shader_module(
        &mut self,
        device_id: u64,
        shader_obj_id: u64,
        spirv_bytes: &[u8],
    ) {
        self.begin_cmd(VN_CMD_CREATE_SHADER_MODULE, 0);
        self.put_u64(device_id);
        self.put_padded_bytes(spirv_bytes);
        self.put_u64(shader_obj_id);
    }

    pub fn encode_destroy_shader_module(&mut self, device_id: u64, shader_obj_id: u64) {
        self.begin_cmd(VN_CMD_DESTROY_SHADER_MODULE, 0);
        self.put_u64(device_id);
        self.put_u64(shader_obj_id);
    }

    /// Binds a Venus `VkImage` or `VkBuffer` object ID directly to an allocated `#G` `gpu_res_id` blob.
    pub fn encode_bind_object_to_blob(
        &mut self,
        device_id: u64,
        vk_obj_id: u64,
        gpu_res_id: GpuResId,
        format: VkFormat,
        extent: VkExtent2D,
    ) {
        self.begin_cmd(VN_CMD_BIND_IMAGE_MEMORY_BLOB_R9, 0);
        self.put_u64(device_id);
        self.put_u64(vk_obj_id);
        self.put_u32(gpu_res_id);
        self.put_u32(format as u32);
        self.put_u32(extent.width);
        self.put_u32(extent.height);
    }

    /// Creates one of GPUI's 6 instanced alpha-blended graphics pipelines (`quad`, `shadow`, `path`, `underline`, `mono_sprite`, `poly_sprite`).
    pub fn encode_create_gpui_pipeline(
        &mut self,
        device_id: u64,
        pipeline_layout_id: u64,
        vert_shader_id: u64,
        frag_shader_id: u64,
        color_format: VkFormat,
        premultiplied_alpha: bool,
        pipeline_out_id: u64,
    ) {
        self.begin_cmd(VN_CMD_CREATE_GRAPHICS_PIPELINES, 0);
        self.put_u64(device_id);
        self.put_u64(pipeline_layout_id);
        self.put_u64(vert_shader_id);
        self.put_u64(frag_shader_id);
        self.put_u32(color_format as u32);
        self.put_u32(u32::from(premultiplied_alpha));
        self.put_u64(pipeline_out_id);
    }

    pub fn encode_begin_cmd_buffer(&mut self, cmd_buf_id: u64) {
        self.begin_cmd(VN_CMD_BEGIN_COMMAND_BUFFER, 0);
        self.put_u64(cmd_buf_id);
        self.put_u32(0x0000_0001); // VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT
    }

    /// Begins a Vulkan 1.3 dynamic render pass targeting `target_image_view_id` with optional clear color.
    pub fn encode_cmd_begin_rendering(
        &mut self,
        cmd_buf_id: u64,
        target_image_view_id: u64,
        area: VkRect2D,
        clear_rgba: Option<[f32; 4]>,
    ) {
        self.begin_cmd(VN_CMD_CMD_BEGIN_RENDERING, 0);
        self.put_u64(cmd_buf_id);
        self.put_u64(target_image_view_id);
        self.put_i32(area.x);
        self.put_i32(area.y);
        self.put_u32(area.width);
        self.put_u32(area.height);
        match clear_rgba {
            Some(c) => {
                self.put_u32(1); // VK_ATTACHMENT_LOAD_OP_CLEAR
                self.put_f32(c[0]);
                self.put_f32(c[1]);
                self.put_f32(c[2]);
                self.put_f32(c[3]);
            }
            None => {
                self.put_u32(0); // VK_ATTACHMENT_LOAD_OP_LOAD
                self.put_f32(0.0);
                self.put_f32(0.0);
                self.put_f32(0.0);
                self.put_f32(0.0);
            }
        }
    }

    pub fn encode_cmd_set_viewport_and_scissor(&mut self, cmd_buf_id: u64, area: VkRect2D) {
        self.begin_cmd(VN_CMD_CMD_SET_VIEWPORT, 0);
        self.put_u64(cmd_buf_id);
        self.put_f32(area.x as f32);
        self.put_f32(area.y as f32);
        self.put_f32(area.width as f32);
        self.put_f32(area.height as f32);
        self.put_f32(0.0);
        self.put_f32(1.0);

        self.begin_cmd(VN_CMD_CMD_SET_SCISSOR, 0);
        self.put_u64(cmd_buf_id);
        self.put_i32(area.x);
        self.put_i32(area.y);
        self.put_u32(area.width);
        self.put_u32(area.height);
    }

    pub fn encode_cmd_bind_graphics_pipeline(&mut self, cmd_buf_id: u64, pipeline_id: u64) {
        self.begin_cmd(VN_CMD_CMD_BIND_PIPELINE, 0);
        self.put_u64(cmd_buf_id);
        self.put_u32(0); // VK_PIPELINE_BIND_POINT_GRAPHICS
        self.put_u64(pipeline_id);
    }

    pub fn encode_cmd_bind_descriptor_set(
        &mut self,
        cmd_buf_id: u64,
        pipeline_layout_id: u64,
        set_index: u32,
        descriptor_set_id: u64,
    ) {
        self.begin_cmd(VN_CMD_CMD_BIND_DESCRIPTOR_SETS, 0);
        self.put_u64(cmd_buf_id);
        self.put_u32(0); // VK_PIPELINE_BIND_POINT_GRAPHICS
        self.put_u64(pipeline_layout_id);
        self.put_u32(set_index);
        self.put_u64(descriptor_set_id);
    }

    /// Uploads GPUI per-batch push constants (`viewport_size: [f32; 2]`, `instance_base_offset: u32`, `atlas_kind: u32`).
    pub fn encode_cmd_push_constants(
        &mut self,
        cmd_buf_id: u64,
        pipeline_layout_id: u64,
        stage_flags: u32,
        offset: u32,
        constants: &[u8],
    ) {
        self.begin_cmd(VN_CMD_CMD_PUSH_CONSTANTS, 0);
        self.put_u64(cmd_buf_id);
        self.put_u64(pipeline_layout_id);
        self.put_u32(stage_flags);
        self.put_u32(offset);
        self.put_padded_bytes(constants);
    }

    /// Copies newly rasterized glyph or SVG icon tiles from the `MappedBlob` staging ring into the `#G` `PlatformAtlas` texture.
    pub fn encode_cmd_copy_buffer_to_image(
        &mut self,
        cmd_buf_id: u64,
        staging_buf_id: u64,
        buffer_offset: u64,
        dst_image_id: u64,
        dst_rect: VkRect2D,
    ) {
        self.begin_cmd(VN_CMD_CMD_COPY_BUFFER_TO_IMAGE, 0);
        self.put_u64(cmd_buf_id);
        self.put_u64(staging_buf_id);
        self.put_u64(buffer_offset);
        self.put_u64(dst_image_id);
        self.put_i32(dst_rect.x);
        self.put_i32(dst_rect.y);
        self.put_u32(dst_rect.width);
        self.put_u32(dst_rect.height);
    }

    pub fn encode_cmd_image_barrier(
        &mut self,
        cmd_buf_id: u64,
        image_id: u64,
        old_layout: u32,
        new_layout: u32,
    ) {
        self.begin_cmd(VN_CMD_CMD_PIPELINE_BARRIER, 0);
        self.put_u64(cmd_buf_id);
        self.put_u64(image_id);
        self.put_u32(old_layout);
        self.put_u32(new_layout);
    }

    /// Emits an instanced draw (`4` or `6` triangle-strip vertices per GPUI `Quad` / `Shadow` / `Sprite` instance).
    pub fn encode_cmd_draw(
        &mut self,
        cmd_buf_id: u64,
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    ) {
        self.begin_cmd(VN_CMD_CMD_DRAW, 0);
        self.put_u64(cmd_buf_id);
        self.put_u32(vertex_count);
        self.put_u32(instance_count);
        self.put_u32(first_vertex);
        self.put_u32(first_instance);
    }

    pub fn encode_cmd_end_rendering(&mut self, cmd_buf_id: u64) {
        self.begin_cmd(VN_CMD_CMD_END_RENDERING, 0);
        self.put_u64(cmd_buf_id);
    }

    pub fn encode_end_and_submit(&mut self, queue_id: u64, cmd_buf_id: u64) {
        self.begin_cmd(VN_CMD_END_COMMAND_BUFFER, 0);
        self.put_u64(cmd_buf_id);

        self.begin_cmd(VN_CMD_QUEUE_SUBMIT, 0);
        self.put_u64(queue_id);
        self.put_u64(cmd_buf_id);
    }
}
```

---

## 5. Deliverable 3: Streamlined `sys/src/lib/r9-draw/` (Window Negotiation, Input & `/dev/snarf`)

Because GPUI handles all font shaping, glyph atlasing, and SDF vector rendering through `r9-venus` (`#G`), **`r9-draw` becomes dramatically leaner in the GPUI architecture**—no custom subfont bitmap parser or `r9-frame` dependency is required for GUI widgets! Instead, `r9-draw` focuses cleanly on Plan 9 synthetic window negotiation (`/dev/draw/new`, `/dev/wsys` `wctl` `bind-gpu`), 49-byte `/dev/mouse` packets (`'m'` + `'r'` resize), raw UTF-8 `/dev/cons` keystrokes (including Plan 9 Private Use Area modifier/navigation runes), and `/dev/snarf` clipboard I/O.

### 5.1 Crate Layout (`sys/src/lib/r9-draw/`)

```text
sys/src/lib/r9-draw/
├── Cargo.toml
└── src/
    ├── lib.rs              # #![no_std] crate root
    ├── sys.rs              # Audited 4-call Plan 9 syscall boundary (open, read, write, close)
    ├── p9num.rs            # 12-byte Plan 9 ASCII integer parser & zero-alloc path formatter
    ├── geom.rs             # Point, Rectangle, clipping helpers
    ├── wsys.rs             # /dev/draw/new geometry handshake, /dev/wctl `bind-gpu`, & /dev/label
    ├── input.rs            # 49-byte Mousectl ('m'/'r') & rawon UTF-8 Keyboardctl + PUA key table
    └── snarf.rs            # /dev/snarf & /dev/snarfversion clipboard helpers
```

### 5.2 Audited Syscall Shim & 12-Byte ASCII Parser (`src/sys.rs`, `src/p9num.rs`)

```rust
// sys/src/lib/r9-draw/src/lib.rs
#![no_std]

extern crate alloc;

pub mod geom;
pub mod input;
pub(crate) mod p9num;
pub mod snarf;
pub(crate) mod sys;
pub mod wsys;
```

```rust
// sys/src/lib/r9-draw/src/sys.rs
//! Audited Plan 9 syscall boundary for `r9-draw` (`UNSAFE-AUDIT.md`).

pub const OREAD: i32 = 0;
pub const OWRITE: i32 = 1;
pub const ORDWR: i32 = 2;
pub const OTRUNC: i32 = 16;

#[inline]
pub fn sys_open(cpath_nul: &[u8], mode: i32) -> Result<i32, i32> {
    if cpath_nul.last() != Some(&0) {
        return Err(-1);
    }
    // SAFETY: `cpath_nul` is verified NUL-terminated and valid for the duration of the syscall.
    let fd = unsafe { r9_rt::open(cpath_nul.as_ptr(), mode) };
    if fd < 0 { Err(fd) } else { Ok(fd) }
}

#[inline]
pub fn sys_read(fd: i32, buf: &mut [u8]) -> Result<usize, i32> {
    if fd < 0 {
        return Err(-1);
    }
    // SAFETY: `buf.as_mut_ptr()` is writable for `buf.len()` bytes.
    let n = unsafe { r9_rt::read(fd, buf.as_mut_ptr(), buf.len()) };
    if n < 0 { Err(n as i32) } else { Ok(n as usize) }
}

#[inline]
pub fn sys_write(fd: i32, buf: &[u8]) -> Result<usize, i32> {
    if fd < 0 {
        return Err(-1);
    }
    // SAFETY: `buf.as_ptr()` is readable for `buf.len()` bytes.
    let n = unsafe { r9_rt::write(fd, buf.as_ptr(), buf.len()) };
    if n < 0 { Err(n as i32) } else { Ok(n as usize) }
}

#[inline]
pub fn sys_close(fd: i32) {
    if fd >= 0 {
        // SAFETY: `fd` is a valid non-negative Plan 9 file descriptor.
        unsafe {
            r9_rt::close(fd);
        }
    }
}
```

```rust
// sys/src/lib/r9-draw/src/p9num.rs
#![forbid(unsafe_code)]

pub fn parse_i32_field(field: &[u8]) -> Result<i32, i32> {
    let trimmed = trim_ascii(field);
    if trimmed.is_empty() {
        return Err(-1);
    }
    let (neg, digits) = match trimmed[0] {
        b'-' => (true, &trimmed[1..]),
        b'+' => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    if digits.is_empty() {
        return Err(-1);
    }
    let mut acc: i64 = 0;
    for &b in digits {
        if !b.is_ascii_digit() {
            return Err(-1);
        }
        acc = acc * 10 + (b - b'0') as i64;
    }
    let signed = if neg { -acc } else { acc };
    i32::try_from(signed).map_err(|_| -1)
}

pub fn parse_u32_field(field: &[u8]) -> Result<u32, i32> {
    let trimmed = trim_ascii(field);
    if trimmed.is_empty() {
        return Err(-1);
    }
    let mut acc: u64 = 0;
    for &b in trimmed {
        if !b.is_ascii_digit() {
            return Err(-1);
        }
        acc = acc * 10 + (b - b'0') as u64;
    }
    u32::try_from(acc).map_err(|_| -1)
}

#[inline]
pub fn trim_ascii(mut s: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = s.split_first() {
        if matches!(first, b' ' | b'\t' | b'\n' | 0) {
            s = rest;
        } else {
            break;
        }
    }
    while let Some((&last, head)) = s.split_last() {
        if matches!(last, b' ' | b'\t' | b'\n' | 0) {
            s = head;
        } else {
            break;
        }
    }
    s
}
```

### 5.3 Geometry, Window Negotiation & `#G` Surface Binding (`src/geom.rs`, `src/wsys.rs`)

```rust
// sys/src/lib/r9-draw/src/geom.rs
#![forbid(unsafe_code)]

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    #[inline]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Rectangle {
    pub min: Point,
    pub max: Point,
}

impl Rectangle {
    #[inline]
    pub const fn new(min: Point, max: Point) -> Self {
        Self { min, max }
    }

    #[inline]
    pub const fn from_coords(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self {
            min: Point::new(x0, y0),
            max: Point::new(x1, y1),
        }
    }

    #[inline]
    pub const fn dx(&self) -> i32 {
        self.max.x - self.min.x
    }

    #[inline]
    pub const fn dy(&self) -> i32 {
        self.max.y - self.min.y
    }

    #[inline]
    pub const fn contains(&self, p: Point) -> bool {
        p.x >= self.min.x && p.x < self.max.x && p.y >= self.min.y && p.y < self.max.y
    }

    pub fn clip(&self, other: Self) -> Option<Self> {
        let x0 = self.min.x.max(other.min.x);
        let y0 = self.min.y.max(other.min.y);
        let x1 = self.max.x.min(other.max.x);
        let y1 = self.max.y.min(other.max.y);
        if x0 < x1 && y0 < y1 {
            Some(Self::from_coords(x0, y0, x1, y1))
        } else {
            None
        }
    }
}
```

```rust
// sys/src/lib/r9-draw/src/wsys.rs
#![forbid(unsafe_code)]

use alloc::format;
use crate::geom::Rectangle;
use crate::p9num::{parse_i32_field, parse_u32_field};
use crate::sys::{sys_close, sys_open, sys_read, sys_write, OREAD, ORDWR, OWRITE};

/// Connects a `r9-gpui` window to `/dev/draw/new` and `/dev/wctl` (when hosted under `rio`).
pub struct WsysWindow {
    pub draw_client_id: u32,
    pub screen_image_id: u32,
    pub rect: Rectangle,
    draw_ctl_fd: i32,
    draw_data_fd: i32,
    wctl_fd: i32,
}

impl WsysWindow {
    /// Connects to `/dev/draw/new` to discover screen/window dimensions and opens `/dev/wctl` if under `rio`.
    pub fn connect(label: &str) -> Result<Self, i32> {
        let draw_ctl_fd = sys_open(b"/dev/draw/new\0", ORDWR)?;
        let mut ctl_buf = [0u8; 160];
        let n = sys_read(draw_ctl_fd, &mut ctl_buf).map_err(|e| {
            sys_close(draw_ctl_fd);
            e
        })?;

        let (client_id, img_id, rect) = parse_draw_ctl_rect(&ctl_buf[..n]).unwrap_or((
            0,
            0,
            Rectangle::from_coords(0, 0, 1280, 800),
        ));

        let mut data_path = format!("/dev/draw/{client_id}/data\0").into_bytes();
        let draw_data_fd = match sys_open(&data_path, OWRITE) {
            Ok(fd) => fd,
            Err(_) => {
                data_path.clear();
                sys_open(b"/dev/draw/data\0", OWRITE).map_err(|e| {
                    sys_close(draw_ctl_fd);
                    e
                })?
            }
        };

        let wctl_fd = sys_open(b"/dev/wctl\0", ORDWR).unwrap_or(-1);
        let win = Self {
            draw_client_id: client_id,
            screen_image_id: img_id,
            rect,
            draw_ctl_fd,
            draw_data_fd,
            wctl_fd,
        };
        win.set_label(label);
        Ok(win)
    }

    pub fn set_label(&self, label: &str) {
        if label.is_empty() {
            return;
        }
        if let Ok(fd) = sys_open(b"/dev/label\0", OWRITE) {
            let _ = sys_write(fd, label.as_bytes());
            sys_close(fd);
        } else if self.wctl_fd >= 0 {
            let cmd = format!("label {label}\n");
            let _ = sys_write(self.wctl_fd, cmd.as_bytes());
        }
    }

    /// Publishes this GPUI window's `#G` Venus render-target `gpu_res_id` to `rio` via `/dev/wctl`
    /// (or directly binds it to root scanout `#i` when running standalone without `rio`).
    pub fn present_venus_blob(
        &self,
        gpu_res_id: u32,
        width: u32,
        height: u32,
        damage: Option<Rectangle>,
    ) {
        if self.wctl_fd >= 0 {
            let cmd = match damage {
                Some(d) => format!(
                    "bind-gpu {} {} {} {} {} {} {}\n",
                    gpu_res_id, width, height, d.min.x, d.min.y, d.max.x, d.max.y
                ),
                None => format!("bind-gpu {gpu_res_id} {width} {height}\n"),
            };
            let _ = sys_write(self.wctl_fd, cmd.as_bytes());
        } else {
            // Standalone root framebuffer mode (e.g. `rio` itself): bind `gpu_res_id` onto root image 0
            // using the 33-byte `#i` `'G'` packet + `'v'` flush.
            let mut pkt = [0u8; 34];
            pkt[0] = b'G';
            pkt[1..5].copy_from_slice(&self.screen_image_id.to_le_bytes());
            pkt[5..9].copy_from_slice(&gpu_res_id.to_le_bytes());
            pkt[9..13].copy_from_slice(&0x2818_4828u32.to_le_bytes()); // RGBA32
            pkt[13..17].copy_from_slice(&0i32.to_le_bytes());
            pkt[17..21].copy_from_slice(&0i32.to_le_bytes());
            pkt[21..25].copy_from_slice(&(width as i32).to_le_bytes());
            pkt[25..29].copy_from_slice(&(height as i32).to_le_bytes());
            pkt[29..33].copy_from_slice(&1u32.to_le_bytes()); // flag 1 = immediate scanout flip
            pkt[33] = b'v';
            let _ = sys_write(self.draw_data_fd, &pkt);
        }
    }

    /// Re-queries window geometry after `/dev/mouse` delivers an `'r'` resize notification.
    pub fn query_resized_rect(&mut self) -> Result<Rectangle, i32> {
        let _ = sys_write(self.draw_data_fd, b"v");
        let ctl_path = format!("/dev/draw/{}/ctl\0", self.draw_client_id).into_bytes();
        let mut buf = [0u8; 160];
        let n = if let Ok(fd) = sys_open(&ctl_path, OREAD) {
            let r = sys_read(fd, &mut buf);
            sys_close(fd);
            r?
        } else {
            sys_read(self.draw_ctl_fd, &mut buf)?
        };
        if let Ok((_, img_id, r)) = parse_draw_ctl_rect(&buf[..n]) {
            self.screen_image_id = img_id;
            self.rect = r;
        }
        Ok(self.rect)
    }
}

impl Drop for WsysWindow {
    fn drop(&mut self) {
        if self.wctl_fd >= 0 {
            sys_close(self.wctl_fd);
        }
        sys_close(self.draw_data_fd);
        sys_close(self.draw_ctl_fd);
    }
}

fn parse_draw_ctl_rect(buf: &[u8]) -> Result<(u32, u32, Rectangle), i32> {
    if buf.len() < 96 {
        return Err(-1);
    }
    let client_id = parse_u32_field(&buf[0..12])?;
    let image_id = parse_u32_field(&buf[12..24])?;
    let rect = Rectangle::from_coords(
        parse_i32_field(&buf[48..60])?,
        parse_i32_field(&buf[60..72])?,
        parse_i32_field(&buf[72..84])?,
        parse_i32_field(&buf[84..96])?,
    );
    Ok((client_id, image_id, rect))
}
```

### 5.4 49-Byte `Mousectl`, Raw UTF-8 `Keyboardctl` & `/dev/snarf` (`src/input.rs`, `src/snarf.rs`)

`input.rs` exposes all Plan 9 Private Use Area key constants (`Kup`, `Kdown`, `Kleft`, `Kright`, `Khome`, `Kend`, `Kpgup`, `Kpgdown`, `Kins`, `Kdel`, `Kf1..Kf12`, `Kshift`, `Kctl`, `Kalt`) so `Phase GPUI.1` maps `/dev/cons` runes losslessly into `gpui::Keystroke` and `gpui::Modifiers`.

```rust
// sys/src/lib/r9-draw/src/input.rs
#![forbid(unsafe_code)]

use crate::geom::Point;
use crate::p9num::{parse_i32_field, parse_u32_field};
use crate::sys::{sys_close, sys_open, sys_read, sys_write, OREAD, OWRITE};

// Plan 9 Private Use Area (`0xF000..=0xF8FF`) special keyboard runes
pub const K_F1: char      = '\u{F001}';
pub const K_F2: char      = '\u{F002}';
pub const K_F3: char      = '\u{F003}';
pub const K_F4: char      = '\u{F004}';
pub const K_F5: char      = '\u{F005}';
pub const K_F6: char      = '\u{F006}';
pub const K_F7: char      = '\u{F007}';
pub const K_F8: char      = '\u{F008}';
pub const K_F9: char      = '\u{F009}';
pub const K_F10: char     = '\u{F00A}';
pub const K_F11: char     = '\u{F00B}';
pub const K_F12: char     = '\u{F00C}';
pub const K_HOME: char    = '\u{F00D}';
pub const K_UP: char      = '\u{F00E}';
pub const K_PGUP: char    = '\u{F00F}';
pub const K_LEFT: char    = '\u{F011}';
pub const K_RIGHT: char   = '\u{F012}';
pub const K_PGDOWN: char  = '\u{F013}';
pub const K_INS: char     = '\u{F014}';
pub const K_END: char     = '\u{F018}';
pub const K_DOWN: char    = '\u{F800}';
pub const K_DEL: char     = '\u{007F}';

// Plan 9 `/dev/mouse` button bitmasks
pub const MOUSE_BTN_LEFT: i32        = 1 << 0; // Plan 9 Button 1
pub const MOUSE_BTN_MIDDLE: i32      = 1 << 1; // Plan 9 Button 2 (Execute)
pub const MOUSE_BTN_RIGHT: i32       = 1 << 2; // Plan 9 Button 3 (Plumb / Sweep)
pub const MOUSE_WHEEL_UP: i32        = 1 << 3; // Plan 9 Button 4
pub const MOUSE_WHEEL_DOWN: i32      = 1 << 4; // Plan 9 Button 5

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct MousePacket {
    pub xy: Point,
    pub buttons: i32,
    pub msec: u32,
    pub resized: bool,
}

pub struct Mousectl {
    fd: i32,
    pub current: MousePacket,
}

impl Mousectl {
    pub fn open() -> Result<Self, i32> {
        let fd = sys_open(b"/dev/mouse\0", OREAD)?;
        Ok(Self {
            fd,
            current: MousePacket::default(),
        })
    }

    /// Reads and parses one 49-byte Plan 9 `/dev/mouse` record (`'m'` or `'r'` + 4x12-byte ASCII fields).
    pub fn read(&mut self) -> Result<MousePacket, i32> {
        let mut buf = [0u8; 49];
        let mut filled = 0usize;
        while filled < 49 {
            let n = sys_read(self.fd, &mut buf[filled..])?;
            if n == 0 {
                return Err(-1);
            }
            filled += n;
        }

        let resized = match buf[0] {
            b'm' => false,
            b'r' => true,
            _ => return Err(-1),
        };

        let pkt = MousePacket {
            xy: Point::new(
                parse_i32_field(&buf[1..13])?,
                parse_i32_field(&buf[13..25])?,
            ),
            buttons: parse_i32_field(&buf[25..37])?,
            msec: parse_u32_field(&buf[37..49])?,
            resized,
        };
        self.current = pkt;
        Ok(pkt)
    }
}

impl Drop for Mousectl {
    fn drop(&mut self) {
        sys_close(self.fd);
    }
}

pub struct Keyboardctl {
    cons_fd: i32,
    consctl_fd: i32,
}

impl Keyboardctl {
    pub fn open() -> Result<Self, i32> {
        let cons_fd = sys_open(b"/dev/cons\0", OREAD)?;
        let consctl_fd = match sys_open(b"/dev/consctl\0", OWRITE) {
            Ok(cfd) => {
                let _ = sys_write(cfd, b"rawon");
                cfd
            }
            Err(_) => -1,
        };
        Ok(Self {
            cons_fd,
            consctl_fd,
        })
    }

    /// Reads one complete UTF-8 Plan 9 Rune (1..=4 bytes) from `/dev/cons`.
    pub fn read_rune(&mut self) -> Result<char, i32> {
        let mut utf8 = [0u8; 4];
        if sys_read(self.cons_fd, &mut utf8[..1])? == 0 {
            return Err(-1);
        }
        let width = utf8_width(utf8[0]);
        let mut have = 1usize;
        while have < width {
            let n = sys_read(self.cons_fd, &mut utf8[have..width])?;
            if n == 0 {
                return Err(-1);
            }
            have += n;
        }
        Ok(core::str::from_utf8(&utf8[..width])
            .ok()
            .and_then(|s| s.chars().next())
            .unwrap_or('\u{FFFD}'))
    }
}

impl Drop for Keyboardctl {
    fn drop(&mut self) {
        if self.consctl_fd >= 0 {
            let _ = sys_write(self.consctl_fd, b"rawoff");
            sys_close(self.consctl_fd);
        }
        sys_close(self.cons_fd);
    }
}

#[inline]
fn utf8_width(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if (first & 0xE0) == 0xC0 {
        2
    } else if (first & 0xF0) == 0xE0 {
        3
    } else if (first & 0xF8) == 0xF0 {
        4
    } else {
        1
    }
}
```

```rust
// sys/src/lib/r9-draw/src/snarf.rs
#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec::Vec;
use crate::p9num::trim_ascii;
use crate::sys::{sys_close, sys_open, sys_read, sys_write, OREAD, OTRUNC, OWRITE};

pub fn read_snarf() -> String {
    let Ok(fd) = sys_open(b"/dev/snarf\0", OREAD) else {
        return String::new();
    };
    let mut out = Vec::new();
    let mut chunk = [0u8; 2048];
    while let Ok(n) = sys_read(fd, &mut chunk) {
        if n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n]);
    }
    sys_close(fd);
    String::from_utf8(out).unwrap_or_default()
}

pub fn write_snarf(text: &str) -> Result<(), i32> {
    let fd = sys_open(b"/dev/snarf\0", OWRITE | OTRUNC)?;
    let res = sys_write(fd, text.as_bytes());
    sys_close(fd);
    res.map(|_| ())
}

pub fn read_snarf_version() -> u64 {
    let Ok(fd) = sys_open(b"/dev/snarfversion\0", OREAD) else {
        return 0;
    };
    let mut buf = [0u8; 32];
    let ver = match sys_read(fd, &mut buf) {
        Ok(n) if n > 0 => core::str::from_utf8(trim_ascii(&buf[..n]))
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0),
        _ => 0,
    };
    sys_close(fd);
    ver
}
```

---

## 6. `UNSAFE-AUDIT.md` Registration & Phase GPUI.0 Verification Exit Gates

### 6.1 `UNSAFE-AUDIT.md` Delta Table

Every wire encoder, watcher, geometry parser, and input state machine across Phase GPUI.0 enforces `#![forbid(unsafe_code)]`. Only three tightly isolated syscall/segment boundary files contain `unsafe` blocks:

| File & Symbol | Target Primitive | Invariant Verified Prior to `unsafe` |
| :--- | :--- | :--- |
| `vendor/parking_lot_core/.../r9.rs::ThreadParker` | `r9_rt::{semacquire, tsemacquire, semrelease}` | `AtomicI32` resides on live parked thread frame; `parking_lot_core` bucket lock holds `UnparkHandle` valid through `semrelease`. |
| `lib/r9-venus/src/sys.rs::{sys_open..sys_segdetach_blob}` | `r9_rt::{open, read, write, close, segattach, segdetach}` | Verifies NUL-terminated path/class slices, `fd >= 0`, `len > 0`, and rejects null / `-1isize` segment return pointers. |
| `lib/r9-venus/src/blob.rs::MappedBlob::{as_slice, as_mut_slice}` | `core::slice::from_raw_parts(_mut)` | Projects slice of exact kernel-attached `self.len` bytes; `Drop` calls `sys_segdetach_blob` before freeing `GpuBlob`. |
| `lib/r9-draw/src/sys.rs::{sys_open..sys_close}` | `r9_rt::{open, read, write, close}` | Verifies NUL-terminated path slices and `fd >= 0`. |

### 6.2 Phase GPUI.0 Automated Verification Gates (`xtask` & Nix QEMU)

All verification gates run symmetrically on **`x86_64` (`q35`, `-smp 2`, `-device virtio-vga-gl`)** and **`aarch64` (`virt`, `-smp 2`, `-device virtio-gpu-gl-device`)**:

1. **Semaphore Contention & `parking_lot` Stress Gate (`gpui0_parking_lot_semrace`):**
   * Spawn 8 `std::thread` workers hammering `parking_lot::Mutex`, `parking_lot::RwLock`, and timed `Condvar::wait_for(Duration::from_millis(5))` under `-smp 2` on both `x86_64` and `aarch64`.
   * Assert zero lost wakeups, zero semaphore count drift on timeout races, and completion within 2 seconds.
2. **`#G` Venus Clear-and-Fence Smoke Gate (`gpui0_venus_clear_smoke`):**
   * Build `sys/src/lib/r9-venus/examples/venus_clear.rs` via `cargo xtask std --arch {x86-64,aarch64} --program venus_clear`.
   * Open `/dev/gpu/clone`, allocate a `1280x800` `BlobUsage::DeviceRenderTarget` (`gpu_res_id`) and a `64 KB` `MappedBlob` (`segattach`), encode `encode_cmd_begin_rendering` with Plan 9 teal clear color (`[0.33, 0.47, 0.47, 1.0]`), flush & wait on `/dev/gpu/<ctx>/fence`, and present `gpu_res_id` via `WsysWindow::present_venus_blob`.
3. **Zero-`libc` Dependency Audit Gate (`cargo tree -p gpui-kit --target {x86_64,aarch64}-unknown-r9`):**
   * Assert `cargo tree` contains **zero** occurrences of `libc`, `mio`, `polling`, `async-io`, `inotify`, `winit`, `wayland-client`, `x11rb`, or `cc`-built `tree-sitter-*` crates prior to starting Phase GPUI.1.

---

*Specification authored for Plan r9 Architecture Series — Phase GPUI.0 (Part 1 of 5). Next in sequence: **Phase GPUI.1 (`r9-gpui-1-platform-plan.md`)** — `sys/src/lib/r9-gpui/` (`gpui::Platform`, `PlatformTextSystem`, `PlatformAtlas`, and the 6 SPIR-V `#G` Venus `Scene` pipelines).*