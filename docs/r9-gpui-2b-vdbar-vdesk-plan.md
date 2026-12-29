# Phase GPUI.2b: `vdbar` Virtual & Remote Desktop Switcher and `rio` `/dev/wsys/vdesk` Multiplexer

> **Media-mobility alignment (2026-12-29):** This plan concerns whole-desktop viewports, not migration of an individual logical window. The NixOS/r9sl media program owns a separate per-window lease/surrogate protocol under `.planning/media-mobility/`; agents must not use remote vdesk records as evidence of that feature or edit `vdesk.rs`/`remote_rio.rs`/`vdbar` to create a competing implementation. Integration into local vdesk slots may follow after the per-window contract works.

* **Document ID:** `r9-gpui-2b-vdbar-vdesk-plan.md`
* **Series:** Plan r9 Graphical Architecture (`r9-gpui` + `gpui-kit` + `#G` VirtIO-GPU Venus)
* **Sequel To:** `r9-gpui-2-rio-plan.md` (Phase GPUI.2 — `sys/src/cmd/rio/`)
* **Target Workspace Paths:** `sys/src/cmd/vdbar/`, `sys/src/cmd/rio/src/{vdesk.rs, remote_rio.rs, wsys.rs}`
* **Governed By:** Plan r9 v3.1 Invariants (Closed syscall table, `#![forbid(unsafe_code)]` in userland & `port/`, native static ELF64 via `libstd_r9` + `rust-lld`, `RFNOLEGACY` enforcement, symmetric `x86_64` & `aarch64` parity)

---

## 1. Executive Summary & Architectural Philosophy

Managing multiple local workspaces alongside remote graphical `rio` nodes on a distributed **Plan r9** mesh requires separating **compositing mechanism** (inside `sys/src/cmd/rio/`) from **desktop switching policy** (inside a standalone sticky client widget, `sys/src/cmd/vdbar/`).

Historical Plan 9 setups (such as 9front's `riow`) simulate virtual desktops from outside the window manager by iterating over `/mnt/wsys/*/wctl` and spamming `hide` and `unhide` writes on individual windows. That external loop suffers from window-order races, visible flicker, inability to reserve dock struts, and zero awareness of remote `rio` desktop mounts.

**Phase GPUI.2b** introduces first-class local and remote desktop slots directly inside `rio`'s synthetic `/dev/wsys` 9P2000 server while keeping `rio` policy-free:

1. **Synthetic Control Plane (`/dev/wsys/vdesk` & `wctl` extensions):** `rio` exposes a blocking/event-driven table of virtual and remote desktop slots at `/dev/wsys/vdesk` and adds `sticky`, `nofocus`, `strut`, and `vdesk <id>` verbs to per-window `/dev/wsys/<win_id>/wctl`.
2. **$O(1)$ Local Workspace Switching (`DesktopKind::Local`):** Each local virtual desktop owns an isolated window z-order stack and keyboard-focus target inside `rio`. Switching local desktops swaps the active workspace index in $O(1)$ without unmapping `#G` VirtIO-GPU Venus `gpu_res_id` textures, `ExternalVenusSurface` streams (from migrated processes), or seamless `r9SL` Linux Wayland windows (`user/r9sl` $\leftrightarrow$ `r9-waybridge`).
3. **Zero-Copy Remote `rio` Desktop Projection (`DesktopKind::Remote`):** Remote terminal/compute nodes export their `rio` scanout and input endpoints over **`9P2000.aead`** (`MeshLane::BulkPage` / `Tstream` dirty-tile damage feed + multiplexed `mouse`, `cons`, and `snarf`) announced via `MeshBeaconV1` (`rio:desk`) and posted to `/srv/<node_hex>_rio_desk` by `cmd/discover`. Selecting a remote box in `vdbar` foregrounds a borderless `ExternalVenusSurface` viewport inside the local work area (respecting `vdbar`'s top strut) and routes local keyboard, 3-button mouse chords, and `/dev/snarf` clipboard transactions directly into the remote `rio` session.
4. **Single-Click Sticky Pager Widget (`sys/src/cmd/vdbar/`):** A compact `r9-gpui` horizontal strip docked at the top (or bottom) of the display (`sticky` + `nofocus` + `strut top 28`). Single left-clicking any box switches the active local or remote `rio` desktop immediately without stealing keyboard focus from the target workspace's active `acme` or `rc` window.

---

## 2. End-to-End Architecture & Compositing Topology

```text
┌─────────────────────────────────────────────────────────────────────────────────┐
│ Physical Display Scanout (`term01` — `#G` /dev/gpu/0 Venus Compositor)          │
│ ┌─────────────────────────────────────────────────────────────────────────────┐ │
│ │ `vdbar` (Sticky Strut: y=0..28, `sticky`, `nofocus`)                        │ │
│ │  [ 1:code (3) ]*  [ 2:build (2) ]  [ 3:r9sl (1) ]  [ @cpu02 (4) ]  [ + ]    │ │
│ └──────┬───────────────────────────────────────────────────┬──────────────────┘ │
│        │ write "focus 1"                                   │ write "focus 4"    │
│        ▼                                                   ▼                    │
│ ┌────────────────────────────────────┐  ┌─────────────────────────────────────┐ │
│ │ Work Area (y=28..1080): Local Slot │  │ Work Area (y=28..1080): Remote Slot │ │
│ │ • Native `r9-gpui` (`acme`, `chat`)│  │ • Full-bleed `RemoteRioViewport`    │ │
│ │ • Built-in `rio` `#|` `rc` shells  │  │ • `ExternalVenusSurface` `#G` blob  │ │
│ │ • `r9SL` Linux Wayland (`#G` blit) │  │   fed by `9P2000.aead` `Rstream`    │ │
│ └────────────────────────────────────┘  └──────────────────┬──────────────────┘ │
└────────────────────────────────────────────────────────────┼────────────────────┘
                                                             │ 9P2000.aead (VLAN 20/30)
                                                             │ Noise_IKpsk2 + EXT_CAP_TOKEN
                                                             ▼
                                          ┌─────────────────────────────────────┐
                                          │ Remote Node (`cpu02` / `term02`)    │
                                          │ • Headless or physical `rio --srv`  │
                                          │ • `/srv/rio_export` (`Tstream`      │
                                          │   LZ4/raw damage tiles + input mux) │
                                          └─────────────────────────────────────┘
```

---

## 3. Synthetic `/dev/wsys` File Interface & Wire Contracts

All communication between `vdbar`, `rc` scripts, keyboard shortcut daemons, and `rio` occurs through standard UTF-8 text reads and writes over `/dev/wsys` (`QTVOLATILE`), requiring zero custom IPC sockets or syscalls.

### 3.1 `/dev/wsys/vdesk` Read Format

Reading `/dev/wsys/vdesk` at offset `0` returns the current snapshot of all registered desktop slots, one slot per `\n`-terminated line, with 6 whitespace-separated fields (the 6th field `<label>` consumes the remainder of the line up to `\n`, trimmed of control characters):

```text
<id> <kind> <active> <win_count> <target> <label>\n
```

| Field | Domain | Description |
|---|---|---|
| `<id>` | `u32` (`1..=64`) | Monotonically assigned slot identifier (`1` is always seeded at `rio` startup). |
| `<kind>` | `local` \| `remote` \| `remote-disc` \| `remote-stale` | `local`: local workspace; `remote`: active `9P2000.aead` remote `rio` mount; `remote-disc`: disconnected/unmounted peer; `remote-stale`: `MeshBeaconV1` entered 30s `Unhealthy` degradation window. |
| `<active>` | `*` \| `-` | `*` for the single currently displayed desktop slot on this `rio` display; `-` otherwise. |
| `<win_count>` | `usize` | Number of non-sticky client windows on a `local` slot, or remote window count reported by the remote `rio`'s `/dev/wsys/vdesk` summary. |
| `<target>` | Path or `-` | `-` for `local` slots; `/srv/<name>` or `/n/<host>/srv/rio_export` for remote slots. |
| `<label>` | UTF-8 (`1..=32` chars) | Human-readable box title rendered inside `vdbar` (e.g., `code`, `r9sl`, `cpu02`). |

**Example `/dev/wsys/vdesk` Snapshot:**
```text
1 local * 3 - code
2 local - 2 - build
3 local - 1 - r9sl
4 remote - 5 /srv/8f3a1c90_rio_desk cpu02
5 remote-disc - 0 /srv/44b10e12_rio_desk term02
```

**Event-Driven Blocking Reads (Zero-Polling Option):**
* When a client holds an open file descriptor to `/dev/wsys/vdesk`:
  * The first `read()` returns the current snapshot table and records `last_seen_vers = vdesk_qid_vers` on that open `Fid`.
  * Once EOF of the current snapshot is reached, if the client seeks back to offset `0` (`pread(fd, buf, len, 0)` or `seek(0)` + `read()`), `rio` returns immediately if `vdesk_qid_vers > fid.last_seen_vers`; otherwise, if opened without `ONONBLOCK`, `rio` parks the `Tread` tag in `VdeskWaitQueue` and completes it the instant any slot focus, window count, creation, rename, or remote connection health transition increments `vdesk_qid_vers` (or cancels cleanly on `Tflush`).

### 3.2 `/dev/wsys/vdesk` Control Verbs (Write Interface)

Multiple newline-delimited commands may be written in a single `Twrite`:

| Command Syntax | Semantics & Error Conditions |
|---|---|
| `focus <id>` | Switches the displayed workspace to `<id>` in $O(1)$. If `<id>` is `remote-disc`, triggers an asynchronous reconnect task and displays a subtle connecting banner inside the remote viewport. Returns `Ebadarg` if `<id>` does not exist. |
| `focus next` \| `focus prev` | Cycles focus forward or backward in visual slot order. |
| `new local <label>` | Allocates a new local virtual desktop slot appended to the row and increments `vdesk_qid_vers` (does **not** auto-switch focus unless `newfocus local <label>` is used). Maximum 64 slots (`Enomem` if exceeded). |
| `newfocus local <label>` | Allocates a new local virtual desktop slot and immediately focuses it. |
| `mount <srv_or_dir> <label>` | Attaches a remote `rio` session exported at `<srv_or_dir>` (either a posted `/srv/*_rio_*` service FD or an already-mounted `/n/<host>/dev/wsys` directory). Enforces `RFNOLEGACY` check on the remote channel if `rio` runs with `RFNOLEGACY`. |
| `reconnect <id>` | Forces a transport re-dial / remount of a `remote-disc` or `remote-stale` slot. |
| `unmount <id>` | Cleanly closes the remote `9P2000.aead` `Tstream` viewport and removes remote slot `<id>`. |
| `close <id>` | Removes local slot `<id>`. If non-sticky windows still reside on `<id>`, migrates them cleanly onto the nearest remaining local slot (`1` by default) rather than killing user work; refuses with `Eperm` if `<id>` is the sole remaining local desktop. |
| `rename <id> <new_label>` | Updates the human-readable box label (`1..=32` UTF-8 runes) and bumps `vdesk_qid_vers`. |
| `swap <id_a> <id_b>` | Reorders two boxes in `vdbar`'s visual slot list without changing their stable `<id>` numbers. |

### 3.3 Per-Window `/dev/wsys/<win_id>/wctl` Extensions

Standard Plan 9 `wctl` verbs (`resize`, `move`, `current`, `top`, `bottom`, `hide`, `unhide`, `delete`, `scroll`, `noscroll`, `label`) are augmented with four composable verbs:

| `wctl` Verb | Semantics |
|---|---|
| `sticky` / `unsticky` | Marks the window omnipresent across **all** `local` and `remote` desktop views. Sticky windows render in an overlay z-layer above the active workspace and remote viewport. |
| `nofocus` / `focusable` | Prevents mouse clicks inside this window from stealing keyboard focus (`rio`'s `active_kbd_win`) from the currently focused client window on the active workspace. Essential for `vdbar` so clicking a desktop box leaves `acme`/`rc` ready for immediate typing. |
| `strut <top\|bottom> <px>` | Reserves `<px>` pixels (clamped to `0..=128`) along the top or bottom screen edge. `rio` subtracts active struts when computing default window placement, fullscreen bounds, and remote `rio` viewport geometry (`work_area`). Struts are automatically released if the owning window closes. |
| `vdesk <id>` | Moves this client window from its current local workspace to local slot `<id>`. If `<id>` is a `remote` slot, returns `Eperm` (cross-node live process + `#G` window migration is handled cleanly by `migctl migrate <pid> <node>` per ADR-008 / Phase M.5–M.6!). |

---

## 4. Remote `rio` Session Export & `9P2000.aead` Transport Protocol

To make switching to a remote `rio` box feel indistinguishable from switching to a local workspace, `rio` implements a symmetrical **Remote Desktop Exporter (`--export-srv` / `/srv/rio_export`)** and **Remote Desktop Client (`RemoteRioSession`)**.

### 4.1 Synthetic Directory Tree of an Exported Remote `rio`

Every `rio` instance (whether driving a physical terminal display on `term02` or running headless as a virtual session server on `cpu02` via `rio --headless 1920x1052`) posts a mountable 9P service descriptor and advertises `service="rio:desk"` via `cmd/beacon` (`MeshBeaconV1`). Once mounted via `9P2000.aead`, its root exposes:

```text
/n/cpu02_rio/
├── ctl          # R/W: session geometry ("resize 1920 1052"), keyframe requests ("keyframe"), summary stats
├── frame.stream # R-only (`EXT_OBINARY` + `Tstream`): dirty-rectangle RGBA8 / BGRA8 damage frames
├── input.bin    # W-only (`EXT_OBINARY`): batched local mouse + UTF-8 rune packets
├── snarf        # R/W: synchronized `/dev/snarf` clipboard buffer (`QTLEASED` / versioned)
└── vdesk        # R/W: remote `rio`'s own `/dev/wsys/vdesk` table (optional nested workspace inspection)
```

### 4.2 Zero-Unsafe `RemoteRioFrameHeader` Wire Codec (`EXT_OBINARY`)

Rather than running heavyweight H.264/RDP encoders or unencrypted VNC, `rio` streams dirty scanout tiles over `9P2000.aead` `Tstream` (`MeshLane::BulkPage` for keyframes, `MeshLane::Stream` for incremental sub-frame cursor/typing damage). All headers are 32-byte aligned, little-endian, and decoded via bounds-checked `from_le_bytes` with `#![forbid(unsafe_code)]`:

```text
Offset  Size  Field           Description
──────  ────  ──────────────  ───────────────────────────────────────────────────────
0x00    4     magic           0x31465252 ("RRF1" in little-endian)
0x04    2     flags           Bit 0: KEYFRAME, Bit 1: RLE_ROW_DELTA, Bit 2: CURSOR_POS
0x06    2     rect_count      Number of `DamageRectHeader` records following (`1..=256`)
0x08    4     frame_seq       Monotonic frame sequence counter
0x0C    2     canvas_w        Remote `rio` desktop width in pixels (e.g., 1920)
0x0E    2     canvas_h        Remote `rio` desktop height in pixels (e.g., 1052)
0x10    2     remote_win_cnt  Active window count on remote `rio` (populates `vdbar` badge)
0x12    2     cursor_x        Remote cursor X hotspot
0x14    2     cursor_y        Remote cursor Y hotspot
0x16    2     reserved0       Must be 0x0000
0x18    8      timestamp_ns   Remote `/dev/bintime` presentation timestamp
──────  ────
Total: 32 bytes, followed by `rect_count` × (16-byte `DamageRectHeader` + pixel payload)
```

Each `DamageRectHeader` (16 bytes: `x: u16, y: u16, w: u16, h: u16, stride: u32, payload_len: u32`) uploads directly into `rio`'s local `#G` VirtIO-GPU Venus staging blob (`ExternalVenusSurface::upload_subrect`) and issues `TRANSFER_TO_HOST_2D` + `RESOURCE_FLUSH` only when that remote slot is currently active!

### 4.3 Background Bandwidth & CPU Quiescence

* **Active Remote Slot (`slot.active == true`):** `rio` writes `"stream active <work_w> <work_h>\n"` to `/n/<peer>/ctl`. The remote `rio` resizes its virtual scanout to match `term01`'s exact `work_area` (e.g., `1920 × 1052` below a `28px` `vdbar`), sends an immediate `KEYFRAME`, and streams 60 FPS dirty tiles as the user types or drags windows.
* **Backgrounded Remote Slot (`slot.active == false`):** The instant the user clicks another box in `vdbar`, local `rio` writes `"stream pause\n"` to `/n/<peer>/ctl`. The remote `rio` pauses pixel `Rstream` emission completely (zero network bandwidth while unfocused), keeping only lightweight `vdesk` window-count metadata alive.
* **Bidirectional `/dev/snarf` Sync:** On focus transition *into* a remote slot, if local `/dev/snarf`'s `qid.vers` increased since last sync, `rio` pushes local snarf text to `/n/<peer>/snarf`. On focus transition *out* of a remote slot (or upon remote snarf version bump), `rio` pulls `/n/<peer>/snarf` into local `/dev/snarf`, enabling seamless 1+2 Cut on `@cpu02` followed by single-click switch to `1:code` and 1+3 Paste into local `acme`.

---

## 5. `rio` Server-Side Implementation (`sys/src/cmd/rio/`)

The following modules plug cleanly into Phase GPUI.2's `sys/src/cmd/rio/` architecture (`#![forbid(unsafe_code)]`).

### 5.1 Workspace Multiplexer & Strut Geometry (`sys/src/cmd/rio/src/vdesk.rs`)

```rust
// sys/src/cmd/rio/src/vdesk.rs
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;

pub type VdeskId = u32;
pub type WinId = u32;

pub const MAX_VDESK_SLOTS: usize = 64;
pub const MAX_STRUT_PX: u32 = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrutEdge {
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DockStrut {
    pub owner_win: WinId,
    pub edge: StrutEdge,
    pub thickness_px: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteLinkState {
    Connected,
    Stale,        // MeshBeaconV1 > 30s Unhealthy threshold
    Disconnected, // Transport closed or > 330s Dead threshold
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotBackend {
    Local {
        /// Back-to-front z-order stack of non-sticky client windows on this workspace.
        z_order: Vec<WinId>,
        /// Last keyboard-focused window on this workspace, restored automatically on switch.
        focused_win: Option<WinId>,
    },
    Remote {
        /// Path in `/srv` or `/n` used to mount the remote `9P2000.aead` rio session.
        target_endpoint: String,
        state: RemoteLinkState,
        remote_window_count: usize,
        /// `#G` Venus `ExternalVenusSurface` resource ID backing the remote scanout.
        venus_surface_id: u32,
    },
}

#[derive(Clone, Debug)]
pub struct VdeskSlot {
    pub id: VdeskId,
    pub label: String,
    pub backend: SlotBackend,
}

impl VdeskSlot {
    pub fn kind_wire_tag(&self) -> &'static str {
        match &self.backend {
            SlotBackend::Local { .. } => "local",
            SlotBackend::Remote { state: RemoteLinkState::Connected, .. } => "remote",
            SlotBackend::Remote { state: RemoteLinkState::Stale, .. } => "remote-stale",
            SlotBackend::Remote { state: RemoteLinkState::Disconnected, .. } => "remote-disc",
        }
    }

    pub fn window_count(&self) -> usize {
        match &self.backend {
            SlotBackend::Local { z_order, .. } => z_order.len(),
            SlotBackend::Remote { remote_window_count, .. } => *remote_window_count,
        }
    }

    pub fn target_wire_str(&self) -> &str {
        match &self.backend {
            SlotBackend::Local { .. } => "-",
            SlotBackend::Remote { target_endpoint, .. } => target_endpoint.as_str(),
        }
    }
}

/// Action emitted by `VdeskManager` for `rio`'s compositor & 9P transport tasks to execute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VdeskEffect {
    None,
    /// Restore keyboard focus to `Option<WinId>` on a newly activated local desktop.
    ActivatedLocal {
        slot_id: VdeskId,
        restore_focus: Option<WinId>,
        paused_remote: Option<VdeskId>,
    },
    /// Foreground a remote `rio` viewport and send `"stream active <w> <h>"` to peer.
    ActivatedRemote {
        slot_id: VdeskId,
        endpoint: String,
        work_area: ScreenRect,
        paused_prev_remote: Option<VdeskId>,
    },
    /// Trigger asynchronous `9P2000.aead` dial/mount for a new or reconnecting remote slot.
    SpawnRemoteMount {
        slot_id: VdeskId,
        endpoint: String,
        work_area: ScreenRect,
    },
    /// Tear down an existing remote `9P2000.aead` session cleanly.
    TeardownRemote {
        slot_id: VdeskId,
    },
}

pub struct VdeskManager {
    next_id: VdeskId,
    /// Visual left-to-right box order displayed by `vdbar`.
    visual_order: Vec<VdeskId>,
    slots: BTreeMap<VdeskId, VdeskSlot>,
    active_slot: VdeskId,
    /// Windows pinned via `echo sticky > /dev/wsys/<id>/wctl` (e.g., `vdbar`, stats clock).
    sticky_z_order: Vec<WinId>,
    /// Windows marked via `echo nofocus > /dev/wsys/<id>/wctl`.
    nofocus_windows: BTreeMap<WinId, bool>,
    /// Active dock struts subtracted from `physical_screen` to compute `work_area()`.
    struts: Vec<DockStrut>,
    physical_w: u32,
    physical_h: u32,
    /// Monotonic version bumped on every observable `/dev/wsys/vdesk` state change.
    qid_vers: u64,
    /// Pending blocking `Tread` tags parked waiting for `qid_vers` to advance.
    parked_readers: VecDeque<u16>,
}

impl VdeskManager {
    pub fn new(physical_w: u32, physical_h: u32) -> Self {
        let mut slots = BTreeMap::new();
        slots.insert(
            1,
            VdeskSlot {
                id: 1,
                label: String::from("main"),
                backend: SlotBackend::Local {
                    z_order: Vec::new(),
                    focused_win: None,
                },
            },
        );

        Self {
            next_id: 2,
            visual_order: vec![1],
            slots,
            active_slot: 1,
            sticky_z_order: Vec::new(),
            nofocus_windows: BTreeMap::new(),
            struts: Vec::new(),
            physical_w,
            physical_h,
            qid_vers: 1,
            parked_readers: VecDeque::new(),
        }
    }

    #[inline]
    pub fn qid_vers(&self) -> u64 {
        self.qid_vers
    }

    #[inline]
    pub fn active_slot_id(&self) -> VdeskId {
        self.active_slot
    }

    fn bump_version(&mut self) {
        self.qid_vers = self.qid_vers.wrapping_add(1);
    }

    pub fn park_reader_tag(&mut self, tag: u16) {
        if !self.parked_readers.contains(&tag) {
            self.parked_readers.push_back(tag);
        }
    }

    pub fn cancel_reader_tag(&mut self, tag: u16) -> bool {
        if let Some(pos) = self.parked_readers.iter().position(|&t| t == tag) {
            self.parked_readers.remove(pos);
            true
        } else {
            false
        }
    }

    pub fn drain_ready_readers(&mut self) -> Vec<u16> {
        self.parked_readers.drain(..).collect()
    }

    /// Computes the usable desktop rectangle after subtracting all sticky dock struts (`vdbar`).
    pub fn work_area(&self) -> ScreenRect {
        let mut top_inset: u32 = 0;
        let mut bottom_inset: u32 = 0;
        for s in &self.struts {
            match s.edge {
                StrutEdge::Top => top_inset = top_inset.max(s.thickness_px),
                StrutEdge::Bottom => bottom_inset = bottom_inset.max(s.thickness_px),
            }
        }
        let consumed = top_inset.saturating_add(bottom_inset);
        let h = self.physical_h.saturating_sub(consumed).max(64);
        ScreenRect {
            x: 0,
            y: top_inset as i32,
            w: self.physical_w,
            h,
        }
    }

    /// Formats the canonical `/dev/wsys/vdesk` text table.
    pub fn format_vdesk_table(&self) -> String {
        let mut out = String::with_capacity(self.visual_order.len() * 48);
        for &id in &self.visual_order {
            if let Some(slot) = self.slots.get(&id) {
                let active_ch = if id == self.active_slot { '*' } else { '-' };
                let _ = writeln!(
                    out,
                    "{} {} {} {} {} {}",
                    slot.id,
                    slot.kind_wire_tag(),
                    active_ch,
                    slot.window_count(),
                    slot.target_wire_str(),
                    slot.label
                );
            }
        }
        out
    }

    /// Registers a newly spawned client window onto the currently focused local workspace
    /// (or the fallback primary local workspace if a remote desktop is currently focused).
    pub fn attach_new_window(&mut self, win_id: WinId) -> VdeskId {
        let target_id = match self.slots.get(&self.active_slot) {
            Some(VdeskSlot { backend: SlotBackend::Local { .. }, .. }) => self.active_slot,
            _ => self
                .visual_order
                .iter()
                .copied()
                .find(|id| matches!(self.slots.get(id), Some(VdeskSlot { backend: SlotBackend::Local { .. }, .. })))
                .unwrap_or(1),
        };

        if let Some(VdeskSlot {
            backend: SlotBackend::Local { z_order, focused_win },
            ..
        }) = self.slots.get_mut(&target_id)
        {
            z_order.push(win_id);
            if !self.is_nofocus(win_id) {
                *focused_win = Some(win_id);
            }
        }
        self.bump_version();
        target_id
    }

    /// Removes a closed window from workspaces, sticky layers, nofocus flags, and dock struts.
    pub fn remove_window(&mut self, win_id: WinId) {
        self.sticky_z_order.retain(|&w| w != win_id);
        self.nofocus_windows.remove(&win_id);
        self.struts.retain(|s| s.owner_win != win_id);

        for slot in self.slots.values_mut() {
            if let SlotBackend::Local { z_order, focused_win } = &mut slot.backend {
                z_order.retain(|&w| w != win_id);
                if *focused_win == Some(win_id) {
                    *focused_win = z_order
                        .iter()
                        .rev()
                        .copied()
                        .find(|&w| !self.nofocus_windows.get(&w).copied().unwrap_or(false));
                }
            }
        }
        self.bump_version();
    }

    pub fn set_sticky(&mut self, win_id: WinId, sticky: bool) {
        if sticky {
            for slot in self.slots.values_mut() {
                if let SlotBackend::Local { z_order, focused_win } = &mut slot.backend {
                    z_order.retain(|&w| w != win_id);
                    if *focused_win == Some(win_id) {
                        *focused_win = z_order.last().copied();
                    }
                }
            }
            if !self.sticky_z_order.contains(&win_id) {
                self.sticky_z_order.push(win_id);
            }
        } else {
            self.sticky_z_order.retain(|&w| w != win_id);
            let _ = self.attach_new_window(win_id);
        }
        self.bump_version();
    }

    pub fn set_nofocus(&mut self, win_id: WinId, nofocus: bool) {
        self.nofocus_windows.insert(win_id, nofocus);
    }

    pub fn is_nofocus(&self, win_id: WinId) -> bool {
        self.nofocus_windows.get(&win_id).copied().unwrap_or(false)
    }

    pub fn set_strut(&mut self, owner_win: WinId, edge: StrutEdge, thickness_px: u32) {
        let clamped = thickness_px.min(MAX_STRUT_PX);
        self.struts.retain(|s| s.owner_win != owner_win);
        if clamped > 0 {
            self.struts.push(DockStrut {
                owner_win,
                edge,
                thickness_px: clamped,
            });
        }
        self.bump_version();
    }

    /// Moves a local window to another local virtual desktop (`echo vdesk <id> > wctl`).
    pub fn move_window_to_slot(&mut self, win_id: WinId, dst_id: VdeskId) -> Result<(), &'static str> {
        if self.sticky_z_order.contains(&win_id) {
            return Err("sticky window belongs to all desktops");
        }
        match self.slots.get(&dst_id) {
            Some(VdeskSlot { backend: SlotBackend::Local { .. }, .. }) => {}
            Some(VdeskSlot { backend: SlotBackend::Remote { .. }, .. }) => {
                return Err("Eperm: use migctl migrate for cross-node window migration");
            }
            None => return Err("Ebadarg: unknown vdesk id"),
        }

        for slot in self.slots.values_mut() {
            if let SlotBackend::Local { z_order, focused_win } = &mut slot.backend {
                z_order.retain(|&w| w != win_id);
                if *focused_win == Some(win_id) {
                    *focused_win = z_order.last().copied();
                }
            }
        }

        if let Some(VdeskSlot {
            backend: SlotBackend::Local { z_order, focused_win },
            ..
        }) = self.slots.get_mut(&dst_id)
        {
            z_order.push(win_id);
            if !self.is_nofocus(win_id) {
                *focused_win = Some(win_id);
            }
        }

        self.bump_version();
        Ok(())
    }

    /// Returns the exact back-to-front draw list for `rio`'s 60 FPS `#G` Venus compositor pass.
    pub fn visible_client_windows(&self) -> Vec<WinId> {
        let mut out = Vec::new();
        if let Some(VdeskSlot {
            backend: SlotBackend::Local { z_order, .. },
            ..
        }) = self.slots.get(&self.active_slot)
        {
            out.extend_from_slice(z_order);
        }
        // Sticky windows (`vdbar`) always composite above normal workspace surfaces.
        out.extend_from_slice(&self.sticky_z_order);
        out
    }

    /// Updates connection health & window count from the `RemoteRioSession` worker task.
    pub fn update_remote_status(
        &mut self,
        slot_id: VdeskId,
        state: RemoteLinkState,
        remote_window_count: usize,
        venus_surface_id: u32,
    ) {
        if let Some(VdeskSlot {
            backend:
                SlotBackend::Remote {
                    state: st,
                    remote_window_count: cnt,
                    venus_surface_id: surf,
                    ..
                },
            ..
        }) = self.slots.get_mut(&slot_id)
        {
            if *st != state || *cnt != remote_window_count || *surf != venus_surface_id {
                *st = state;
                *cnt = remote_window_count;
                *surf = venus_surface_id;
                self.bump_version();
            }
        }
    }

    /// Executes a newline-delimited batch of commands written to `/dev/wsys/vdesk`.
    pub fn execute_control_script(&mut self, script: &str) -> Result<Vec<VdeskEffect>, &'static str> {
        let mut effects = Vec::new();
        for raw_line in script.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let effect = self.execute_single_cmd(line)?;
            if effect != VdeskEffect::None {
                effects.push(effect);
            }
        }
        Ok(effects)
    }

    fn execute_single_cmd(&mut self, line: &str) -> Result<VdeskEffect, &'static str> {
        let mut parts = line.splitn(3, ' ');
        let verb = parts.next().ok_or("Ebadarg: empty command")?;

        match verb {
            "focus" => {
                let arg = parts.next().ok_or("Ebadarg: focus requires <id|next|prev>")?;
                let target_id = match arg {
                    "next" => self.adjacent_slot(1),
                    "prev" => self.adjacent_slot(-1),
                    num => num.parse::<VdeskId>().map_err(|_| "Ebadarg: invalid slot id")?,
                };
                self.focus_slot(target_id)
            }
            "new" | "newfocus" => {
                let kind = parts.next().ok_or("Ebadarg: expected 'local'")?;
                if kind != "local" {
                    return Err("Ebadarg: use 'mount <srv> <label>' for remote desktops");
                }
                if self.visual_order.len() >= MAX_VDESK_SLOTS {
                    return Err("Enomem: maximum 64 desktop slots reached");
                }
                let raw_label = parts.next().unwrap_or("desk");
                let label = sanitize_label(raw_label, self.next_id);
                let id = self.next_id;
                self.next_id += 1;

                self.slots.insert(
                    id,
                    VdeskSlot {
                        id,
                        label,
                        backend: SlotBackend::Local {
                            z_order: Vec::new(),
                            focused_win: None,
                        },
                    },
                );
                self.visual_order.push(id);
                self.bump_version();

                if verb == "newfocus" {
                    self.focus_slot(id)
                } else {
                    Ok(VdeskEffect::None)
                }
            }
            "mount" => {
                if self.visual_order.len() >= MAX_VDESK_SLOTS {
                    return Err("Enomem: maximum 64 desktop slots reached");
                }
                let endpoint = parts.next().ok_or("Ebadarg: mount requires <srv_path>")?;
                if endpoint.is_empty() || !endpoint.starts_with('/') {
                    return Err("Ebadarg: remote endpoint must be an absolute /srv or /n path");
                }
                // Deduplicate: if this endpoint is already mounted, simply trigger reconnect if needed.
                if let Some((&existing_id, existing_slot)) = self.slots.iter().find(|(_, s)| {
                    matches!(&s.backend, SlotBackend::Remote { target_endpoint, .. } if target_endpoint == endpoint)
                }) {
                    if matches!(
                        existing_slot.backend,
                        SlotBackend::Remote { state: RemoteLinkState::Disconnected, .. }
                    ) {
                        return Ok(VdeskEffect::SpawnRemoteMount {
                            slot_id: existing_id,
                            endpoint: endpoint.to_string(),
                            work_area: self.work_area(),
                        });
                    }
                    return Ok(VdeskEffect::None);
                }

                let id = self.next_id;
                self.next_id += 1;
                let label = sanitize_label(parts.next().unwrap_or("remote"), id);

                self.slots.insert(
                    id,
                    VdeskSlot {
                        id,
                        label,
                        backend: SlotBackend::Remote {
                            target_endpoint: endpoint.to_string(),
                            state: RemoteLinkState::Disconnected,
                            remote_window_count: 0,
                            venus_surface_id: 0,
                        },
                    },
                );
                self.visual_order.push(id);
                self.bump_version();

                Ok(VdeskEffect::SpawnRemoteMount {
                    slot_id: id,
                    endpoint: endpoint.to_string(),
                    work_area: self.work_area(),
                })
            }
            "reconnect" => {
                let id = parts
                    .next()
                    .ok_or("Ebadarg: reconnect requires <id>")?
                    .parse::<VdeskId>()
                    .map_err(|_| "Ebadarg: invalid id")?;
                match self.slots.get(&id) {
                    Some(VdeskSlot {
                        backend: SlotBackend::Remote { target_endpoint, .. },
                        ..
                    }) => Ok(VdeskEffect::SpawnRemoteMount {
                        slot_id: id,
                        endpoint: target_endpoint.clone(),
                        work_area: self.work_area(),
                    }),
                    _ => Err("Ebadarg: slot is not a remote rio desktop"),
                }
            }
            "unmount" => {
                let id = parts
                    .next()
                    .ok_or("Ebadarg: unmount requires <id>")?
                    .parse::<VdeskId>()
                    .map_err(|_| "Ebadarg: invalid id")?;
                if !matches!(self.slots.get(&id), Some(VdeskSlot { backend: SlotBackend::Remote { .. }, .. })) {
                    return Err("Ebadarg: slot is not a remote desktop");
                }
                self.remove_slot_and_refocus(id)?;
                Ok(VdeskEffect::TeardownRemote { slot_id: id })
            }
            "close" => {
                let id = parts
                    .next()
                    .ok_or("Ebadarg: close requires <id>")?
                    .parse::<VdeskId>()
                    .map_err(|_| "Ebadarg: invalid id")?;

                let local_count = self
                    .slots
                    .values()
                    .filter(|s| matches!(s.backend, SlotBackend::Local { .. }))
                    .count();
                if matches!(self.slots.get(&id), Some(VdeskSlot { backend: SlotBackend::Local { .. }, .. }))
                    && local_count <= 1
                {
                    return Err("Eperm: cannot close the last local virtual desktop");
                }

                // Rescue any remaining windows onto the first surviving local desktop.
                let orphan_wins = match self.slots.get(&id) {
                    Some(VdeskSlot { backend: SlotBackend::Local { z_order, .. }, .. }) => z_order.clone(),
                    Some(VdeskSlot { backend: SlotBackend::Remote { .. }, .. }) => {
                        self.remove_slot_and_refocus(id)?;
                        return Ok(VdeskEffect::TeardownRemote { slot_id: id });
                    }
                    None => return Err("Ebadarg: unknown slot id"),
                };

                self.remove_slot_and_refocus(id)?;

                if !orphan_wins.is_empty() {
                    let fallback_local = self
                        .visual_order
                        .iter()
                        .copied()
                        .find(|sid| matches!(self.slots.get(sid), Some(VdeskSlot { backend: SlotBackend::Local { .. }, .. })))
                        .unwrap_or(1);
                    if let Some(VdeskSlot {
                        backend: SlotBackend::Local { z_order, .. },
                        ..
                    }) = self.slots.get_mut(&fallback_local)
                    {
                        for w in orphan_wins {
                            if !z_order.contains(&w) {
                                z_order.push(w);
                            }
                        }
                    }
                }
                Ok(VdeskEffect::None)
            }
            "rename" => {
                let id = parts
                    .next()
                    .ok_or("Ebadarg: rename requires <id> <label>")?
                    .parse::<VdeskId>()
                    .map_err(|_| "Ebadarg: invalid id")?;
                let raw_label = parts.next().ok_or("Ebadarg: missing new label")?;
                let slot = self.slots.get_mut(&id).ok_or("Ebadarg: unknown slot id")?;
                slot.label = sanitize_label(raw_label, id);
                self.bump_version();
                Ok(VdeskEffect::None)
            }
            "swap" => {
                let rest = parts.next().ok_or("Ebadarg: swap requires <id_a> <id_b>")?;
                let id_a = rest.parse::<VdeskId>().map_err(|_| "Ebadarg: invalid id_a")?;
                let id_b = parts
                    .next()
                    .ok_or("Ebadarg: swap requires <id_b>")?
                    .trim()
                    .parse::<VdeskId>()
                    .map_err(|_| "Ebadarg: invalid id_b")?;
                let pos_a = self.visual_order.iter().position(|&x| x == id_a).ok_or("Ebadarg: id_a not found")?;
                let pos_b = self.visual_order.iter().position(|&x| x == id_b).ok_or("Ebadarg: id_b not found")?;
                self.visual_order.swap(pos_a, pos_b);
                self.bump_version();
                Ok(VdeskEffect::None)
            }
            _ => Err("Ebadarg: unrecognized /dev/wsys/vdesk command"),
        }
    }

    fn focus_slot(&mut self, target_id: VdeskId) -> Result<VdeskEffect, &'static str> {
        if !self.slots.contains_key(&target_id) {
            return Err("Ebadarg: unknown vdesk slot id");
        }
        if self.active_slot == target_id {
            return Ok(VdeskEffect::None);
        }

        let prev_remote = match self.slots.get(&self.active_slot) {
            Some(VdeskSlot { backend: SlotBackend::Remote { .. }, .. }) => Some(self.active_slot),
            _ => None,
        };

        self.active_slot = target_id;
        self.bump_version();
        let work_area = self.work_area();

        match &self.slots.get(&target_id).ok_or("Ebadarg: slot missing")?.backend {
            SlotBackend::Local { focused_win, .. } => Ok(VdeskEffect::ActivatedLocal {
                slot_id: target_id,
                restore_focus: *focused_win,
                paused_remote: prev_remote,
            }),
            SlotBackend::Remote { target_endpoint, .. } => Ok(VdeskEffect::ActivatedRemote {
                slot_id: target_id,
                endpoint: target_endpoint.clone(),
                work_area,
                paused_prev_remote: prev_remote,
            }),
        }
    }

    fn adjacent_slot(&self, delta: isize) -> VdeskId {
        if self.visual_order.is_empty() {
            return 1;
        }
        let cur_idx = self
            .visual_order
            .iter()
            .position(|&id| id == self.active_slot)
            .unwrap_or(0) as isize;
        let len = self.visual_order.len() as isize;
        let next_idx = (cur_idx + delta).rem_euclid(len) as usize;
        self.visual_order[next_idx]
    }

    fn remove_slot_and_refocus(&mut self, id: VdeskId) -> Result<(), &'static str> {
        let pos = self
            .visual_order
            .iter()
            .position(|&x| x == id)
            .ok_or("Ebadarg: unknown slot id")?;
        self.visual_order.remove(pos);
        self.slots.remove(&id);

        if self.active_slot == id {
            let fallback_idx = pos.saturating_sub(1).min(self.visual_order.len().saturating_sub(1));
            self.active_slot = self.visual_order.get(fallback_idx).copied().unwrap_or(1);
        }
        self.bump_version();
        Ok(())
    }
}

fn sanitize_label(raw: &str, fallback_id: u32) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && *c != '\n' && *c != '\r')
        .map(|c| if c.is_whitespace() { '-' } else { c })
        .take(32)
        .collect();
    if cleaned.is_empty() {
        format!("ws-{fallback_id}")
    } else {
        cleaned
    }
}
```

### 5.2 Safe `EXT_OBINARY` Remote `rio` Stream & Input Codec (`sys/src/cmd/rio/src/remote_rio.rs`)

```rust
// sys/src/cmd/rio/src/remote_rio.rs
#![forbid(unsafe_code)]

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};

use crate::vdesk::{ScreenRect, VdeskId};

pub const REMOTE_FRAME_MAGIC: u32 = 0x3146_5252; // "RRF1"
pub const REMOTE_INPUT_MAGIC: u32 = 0x3149_5252; // "RRI1"

pub const FRAME_FLAG_KEYFRAME: u16 = 1 << 0;
pub const FRAME_FLAG_RLE_DELTA: u16 = 1 << 1;
pub const FRAME_FLAG_CURSOR_POS: u16 = 1 << 2;

pub const INPUT_KIND_MOUSE: u8 = 1;
pub const INPUT_KIND_KEY_RUNE: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoteRioFrameHeader {
    pub flags: u16,
    pub rect_count: u16,
    pub frame_seq: u32,
    pub canvas_w: u16,
    pub canvas_h: u16,
    pub remote_win_cnt: u16,
    pub cursor_x: u16,
    pub cursor_y: u16,
    pub timestamp_ns: u64,
}

impl RemoteRioFrameHeader {
    pub const WIRE_LEN: usize = 32;

    pub fn encode(&self) -> [u8; Self::WIRE_LEN] {
        let mut buf = [0u8; Self::WIRE_LEN];
        buf[0..4].copy_from_slice(&REMOTE_FRAME_MAGIC.to_le_bytes());
        buf[4..6].copy_from_slice(&self.flags.to_le_bytes());
        buf[6..8].copy_from_slice(&self.rect_count.to_le_bytes());
        buf[8..12].copy_from_slice(&self.frame_seq.to_le_bytes());
        buf[12..14].copy_from_slice(&self.canvas_w.to_le_bytes());
        buf[14..16].copy_from_slice(&self.canvas_h.to_le_bytes());
        buf[16..18].copy_from_slice(&self.remote_win_cnt.to_le_bytes());
        buf[18..20].copy_from_slice(&self.cursor_x.to_le_bytes());
        buf[20..22].copy_from_slice(&self.cursor_y.to_le_bytes());
        // bytes 22..24 reserved0 = 0
        buf[24..32].copy_from_slice(&self.timestamp_ns.to_le_bytes());
        buf
    }

    pub fn decode(buf: &[u8]) -> Result<Self, &'static str> {
        if buf.len() < Self::WIRE_LEN {
            return Err("short RemoteRioFrameHeader");
        }
        let magic = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        if magic != REMOTE_FRAME_MAGIC {
            return Err("bad RemoteRioFrameHeader magic");
        }
        let reserved = u16::from_le_bytes([buf[22], buf[23]]);
        if reserved != 0 {
            return Err("non-zero reserved field in RemoteRioFrameHeader");
        }
        let rect_count = u16::from_le_bytes([buf[6], buf[7]]);
        if rect_count == 0 || rect_count > 256 {
            return Err("invalid DamageRectHeader count");
        }
        Ok(Self {
            flags: u16::from_le_bytes([buf[4], buf[5]]),
            rect_count,
            frame_seq: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
            canvas_w: u16::from_le_bytes([buf[12], buf[13]]),
            canvas_h: u16::from_le_bytes([buf[14], buf[15]]),
            remote_win_cnt: u16::from_le_bytes([buf[16], buf[17]]),
            cursor_x: u16::from_le_bytes([buf[18], buf[19]]),
            cursor_y: u16::from_le_bytes([buf[20], buf[21]]),
            timestamp_ns: u64::from_le_bytes([
                buf[24], buf[25], buf[26], buf[27], buf[28], buf[29], buf[30], buf[31],
            ]),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageRectHeader {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub stride: u32,
    pub payload_len: u32,
}

impl DamageRectHeader {
    pub const WIRE_LEN: usize = 16;

    pub fn encode(&self) -> [u8; Self::WIRE_LEN] {
        let mut b = [0u8; Self::WIRE_LEN];
        b[0..2].copy_from_slice(&self.x.to_le_bytes());
        b[2..4].copy_from_slice(&self.y.to_le_bytes());
        b[4..6].copy_from_slice(&self.w.to_le_bytes());
        b[6..8].copy_from_slice(&self.h.to_le_bytes());
        b[8..12].copy_from_slice(&self.stride.to_le_bytes());
        b[12..16].copy_from_slice(&self.payload_len.to_le_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Result<Self, &'static str> {
        if b.len() < Self::WIRE_LEN {
            return Err("short DamageRectHeader");
        }
        let payload_len = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
        if payload_len > 32 * 1024 * 1024 {
            return Err("DamageRectHeader payload exceeds 32 MiB sanity cap");
        }
        Ok(Self {
            x: u16::from_le_bytes([b[0], b[1]]),
            y: u16::from_le_bytes([b[2], b[3]]),
            w: u16::from_le_bytes([b[4], b[5]]),
            h: u16::from_le_bytes([b[6], b[7]]),
            stride: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
            payload_len,
        })
    }
}

/// Fixed 24-byte input event frame written to `/n/remote_rio_<id>/input.bin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteInputEvent {
    Mouse {
        /// Coordinates translated relative to `work_area.x` / `work_area.y`.
        x: i32,
        y: i32,
        /// Full Plan 9 button bitmask (B1=1, B2=2, B3=4, ScrollUp=8, ScrollDown=16) preserving 1+2 / 1+3 chords!
        buttons: u32,
        msec: u32,
    },
    KeyRune {
        rune: char,
    },
}

impl RemoteInputEvent {
    pub const WIRE_LEN: usize = 24;

    pub fn encode(&self) -> [u8; Self::WIRE_LEN] {
        let mut b = [0u8; Self::WIRE_LEN];
        b[0..4].copy_from_slice(&REMOTE_INPUT_MAGIC.to_le_bytes());
        match *self {
            RemoteInputEvent::Mouse { x, y, buttons, msec } => {
                b[4] = INPUT_KIND_MOUSE;
                b[8..12].copy_from_slice(&x.to_le_bytes());
                b[12..16].copy_from_slice(&y.to_le_bytes());
                b[16..20].copy_from_slice(&buttons.to_le_bytes());
                b[20..24].copy_from_slice(&msec.to_le_bytes());
            }
            RemoteInputEvent::KeyRune { rune } => {
                b[4] = INPUT_KIND_KEY_RUNE;
                b[8..12].copy_from_slice(&(rune as u32).to_le_bytes());
            }
        }
        b
    }

    pub fn decode(b: &[u8]) -> Result<Self, &'static str> {
        if b.len() < Self::WIRE_LEN {
            return Err("short RemoteInputEvent");
        }
        let magic = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        if magic != REMOTE_INPUT_MAGIC {
            return Err("bad RemoteInputEvent magic");
        }
        match b[4] {
            INPUT_KIND_MOUSE => Ok(RemoteInputEvent::Mouse {
                x: i32::from_le_bytes([b[8], b[9], b[10], b[11]]),
                y: i32::from_le_bytes([b[12], b[13], b[14], b[15]]),
                buttons: u32::from_le_bytes([b[16], b[17], b[18], b[19]]),
                msec: u32::from_le_bytes([b[20], b[21], b[22], b[23]]),
            }),
            INPUT_KIND_KEY_RUNE => {
                let code = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
                let rune = char::from_u32(code).ok_or("invalid UTF-8 scalar in KeyRune")?;
                Ok(RemoteInputEvent::KeyRune { rune })
            }
            _ => Err("unknown RemoteInputEvent kind"),
        }
    }
}

/// Client handle managing a mounted remote `9P2000.aead` `rio` desktop inside local `rio`.
pub struct RemoteRioClient {
    pub slot_id: VdeskId,
    pub mount_dir: String,
    ctl_file: File,
    input_file: File,
    stream_file: File,
    last_local_snarf: String,
}

impl RemoteRioClient {
    /// Connects to an already-mounted `/n/remote_rio_<id>` tree (mounted from `/srv/*_rio_*`).
    pub fn open_mounted(slot_id: VdeskId, mount_dir: String) -> io::Result<Self> {
        let ctl_file = OpenOptions::new().read(true).write(true).open(format!("{mount_dir}/ctl"))?;
        let input_file = OpenOptions::new().write(true).open(format!("{mount_dir}/input.bin"))?;
        let stream_file = OpenOptions::new().read(true).open(format!("{mount_dir}/frame.stream"))?;
        Ok(Self {
            slot_id,
            mount_dir,
            ctl_file,
            input_file,
            stream_file,
            last_local_snarf: String::new(),
        })
    }

    pub fn set_active_viewport(&mut self, active: bool, work_area: ScreenRect) -> io::Result<()> {
        if active {
            writeln!(self.ctl_file, "stream active {} {}", work_area.w, work_area.h)?;
            self.push_local_snarf_if_changed();
        } else {
            self.pull_remote_snarf();
            writeln!(self.ctl_file, "stream pause")?;
        }
        Ok(())
    }

    /// Translates physical local mouse coordinates into work-area-local coordinates and forwards chords.
    pub fn forward_mouse(&mut self, phys_x: i32, phys_y: i32, buttons: u32, msec: u32, work_area: ScreenRect) -> io::Result<()> {
        let rel_x = (phys_x - work_area.x).clamp(0, work_area.w.saturating_sub(1) as i32);
        let rel_y = (phys_y - work_area.y).clamp(0, work_area.h.saturating_sub(1) as i32);
        let pkt = RemoteInputEvent::Mouse {
            x: rel_x,
            y: rel_y,
            buttons,
            msec,
        }
        .encode();
        self.input_file.write_all(&pkt)
    }

    pub fn forward_key(&mut self, rune: char) -> io::Result<()> {
        let pkt = RemoteInputEvent::KeyRune { rune }.encode();
        self.input_file.write_all(&pkt)
    }

    /// Reads the next `RemoteRioFrameHeader` + dirty tile payloads from `frame.stream`.
    pub fn read_next_damage_frame<F>(&mut self, mut on_tile: F) -> io::Result<RemoteRioFrameHeader>
    where
        F: FnMut(DamageRectHeader, &[u8]),
    {
        let mut hdr_buf = [0u8; RemoteRioFrameHeader::WIRE_LEN];
        self.stream_file.read_exact(&mut hdr_buf)?;
        let hdr = RemoteRioFrameHeader::decode(&hdr_buf)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        let mut rect_buf = [0u8; DamageRectHeader::WIRE_LEN];
        let mut tile_scratch = Vec::new();
        for _ in 0..hdr.rect_count {
            self.stream_file.read_exact(&mut rect_buf)?;
            let rect = DamageRectHeader::decode(&rect_buf)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            tile_scratch.resize(rect.payload_len as usize, 0);
            self.stream_file.read_exact(&mut tile_scratch)?;
            on_tile(rect, &tile_scratch);
        }
        Ok(hdr)
    }

    fn push_local_snarf_if_changed(&mut self) {
        if let Ok(cur) = fs::read_to_string("/dev/wsys/snarf") {
            if !cur.is_empty() && cur != self.last_local_snarf {
                if fs::write(format!("{}/snarf", self.mount_dir), cur.as_bytes()).is_ok() {
                    self.last_local_snarf = cur;
                }
            }
        }
    }

    fn pull_remote_snarf(&mut self) {
        if let Ok(remote_clip) = fs::read_to_string(format!("{}/snarf", self.mount_dir)) {
            if !remote_clip.is_empty() && remote_clip != self.last_local_snarf {
                let _ = fs::write("/dev/wsys/snarf", remote_clip.as_bytes());
                self.last_local_snarf = remote_clip;
            }
        }
    }
}
```

---

## 6. Userland Widget Implementation: `sys/src/cmd/vdbar/`

`vdbar` is a self-contained, `#![forbid(unsafe_code)]` Plan r9 binary built on `sys/src/lib/r9-gpui/` and `libstd_r9`. It docks at `(0, 0)` across the full screen width, registers `sticky`, `nofocus`, and `strut top 28` via `/dev/wsys/wctl`, watches `/dev/wsys/vdesk` via blocking 9P reads (zero busy-polling!) alongside auto-discovery of `/srv/*_rio_*` mesh peers, and renders a crisp Plan 9-styled row of clickable desktop boxes.

### 6.1 Crate Layout & `Cargo.toml`

```text
sys/src/cmd/vdbar/
├── Cargo.toml
└── src/
    ├── main.rs       # Entry point, window options (`focus: false`), CLI flags (`--bottom`, `--height`)
    ├── client.rs     # `/dev/wsys/vdesk`, `/dev/wsys/wctl`, and `/srv/*_rio_*` mesh discovery client
    └── view.rs       # `r9-gpui` horizontal box strip, B1/B2/B3 mouse ergonomics, inline rename & menu
```

```toml
# sys/src/cmd/vdbar/Cargo.toml
[package]
name = "vdbar"
version = "0.1.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "Sticky virtual and remote 9P2000.aead rio desktop switcher widget"
license = "MIT OR Apache-2.0"

[dependencies]
r9-gpui = { path = "../../lib/r9-gpui" }
gpui = { workspace = true }
gpui-kit = { workspace = true, default-features = false }
```

### 6.2 `/dev/wsys/vdesk` & `/srv` Discovery Client (`sys/src/cmd/vdbar/src/client.rs`)

```rust
// sys/src/cmd/vdbar/src/client.rs
#![forbid(unsafe_code)]

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarEdge {
    Top,
    Bottom,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopKind {
    Local,
    RemoteConnected { endpoint: String },
    RemoteStale { endpoint: String },
    RemoteDisconnected { endpoint: String },
}

impl DesktopKind {
    pub fn is_remote(&self) -> bool {
        !matches!(self, DesktopKind::Local)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopSlot {
    pub id: u32,
    pub label: String,
    pub kind: DesktopKind,
    pub active: bool,
    pub window_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnmountedMeshPeer {
    pub srv_path: String,
    pub host_label: String,
}

pub struct VdeskClient {
    vdesk_path: &'static str,
    wctl_path: &'static str,
}

impl VdeskClient {
    pub const fn new() -> Self {
        Self {
            vdesk_path: "/dev/wsys/vdesk",
            wctl_path: "/dev/wsys/wctl",
        }
    }

    /// Reads physical display bounds from `/dev/draw/new` or falls back to `1920x1080`.
    pub fn detect_screen_size() -> (u32, u32) {
        if let Ok(ctl) = fs::read_to_string("/dev/wsys/screen_ctl") {
            let nums: Vec<u32> = ctl
                .split_whitespace()
                .filter_map(|t| t.parse::<u32>().ok())
                .collect();
            if nums.len() >= 4 {
                let w = nums[2].saturating_sub(nums[0]).max(640);
                let h = nums[3].saturating_sub(nums[1]).max(480);
                return (w, h);
            }
        }
        (1920, 1080)
    }

    /// Docks `vdbar` at the top or bottom edge, reserves a strut, and sets `sticky` + `nofocus`.
    pub fn configure_dock_window(&self, screen_w: u32, screen_h: u32, bar_h: u32, edge: BarEdge) -> io::Result<()> {
        let mut f = OpenOptions::new().write(true).open(self.wctl_path)?;
        let (y0, y1, edge_word) = match edge {
            BarEdge::Top => (0, bar_h, "top"),
            BarEdge::Bottom => (screen_h.saturating_sub(bar_h), screen_h, "bottom"),
        };
        writeln!(f, "resize -r 0 {y0} {screen_w} {y1}")?;
        writeln!(f, "sticky")?;
        writeln!(f, "nofocus")?;
        writeln!(f, "strut {edge_word} {bar_h}")?;
        writeln!(f, "label vdbar")?;
        Ok(())
    }

    /// Parses a `/dev/wsys/vdesk` text snapshot into typed `DesktopSlot` records.
    pub fn parse_table(raw: &str) -> Vec<DesktopSlot> {
        raw.lines()
            .filter_map(|line| {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    return None;
                }
                let mut parts = trimmed.splitn(6, ' ');
                let id = parts.next()?.parse::<u32>().ok()?;
                let kind_str = parts.next()?;
                let active = parts.next()? == "*";
                let window_count = parts.next()?.parse::<usize>().unwrap_or(0);
                let target = parts.next()?.to_string();
                let label = parts.next().unwrap_or("desk").to_string();

                let kind = match kind_str {
                    "remote" => DesktopKind::RemoteConnected { endpoint: target },
                    "remote-stale" => DesktopKind::RemoteStale { endpoint: target },
                    "remote-disc" => DesktopKind::RemoteDisconnected { endpoint: target },
                    _ => DesktopKind::Local,
                };

                Some(DesktopSlot {
                    id,
                    label,
                    kind,
                    active,
                    window_count,
                })
            })
            .collect()
    }

    pub fn read_snapshot(&self) -> Vec<DesktopSlot> {
        fs::read_to_string(self.vdesk_path)
            .map(|s| Self::parse_table(&s))
            .unwrap_or_default()
    }

    /// Blocking watcher thread body: keeps one open FD to `/dev/wsys/vdesk` and blocks on
    /// `rio`'s `VdeskWaitQueue` (`seek(0)` + `read()`) until `qid.vers` increments.
    pub fn open_blocking_watcher(&self) -> io::Result<VdeskWatcher> {
        let file = OpenOptions::new().read(true).open(self.vdesk_path)?;
        Ok(VdeskWatcher { file })
    }

    /// Scans `/srv` for `cmd/discover`-posted `*_rio_*` mesh services not yet mounted in `slots`.
    pub fn discover_unmounted_peers(&self, mounted_slots: &[DesktopSlot]) -> Vec<UnmountedMeshPeer> {
        let Ok(entries) = fs::read_dir("/srv") else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let Some(name) = fname.to_str() else { continue };
            if name.ends_with(".status") || !name.contains("_rio_") {
                continue;
            }
            let srv_path = format!("/srv/{name}");
            let already_mounted = mounted_slots.iter().any(|s| match &s.kind {
                DesktopKind::RemoteConnected { endpoint }
                | DesktopKind::RemoteStale { endpoint }
                | DesktopKind::RemoteDisconnected { endpoint } => endpoint == &srv_path,
                DesktopKind::Local => false,
            });
            if !already_mounted {
                let host_label = name.split("_rio_").next().unwrap_or(name).to_string();
                out.push(UnmountedMeshPeer { srv_path, host_label });
            }
        }
        out.sort_by(|a, b| a.host_label.cmp(&b.host_label));
        out
    }

    pub fn send_cmd(&self, cmd: &str) -> io::Result<()> {
        let mut f = OpenOptions::new().write(true).open(self.vdesk_path)?;
        writeln!(f, "{cmd}")
    }

    /// Button-1 (Single Left-Click): switch active local or remote desktop immediately.
    pub fn focus_slot(&self, id: u32) {
        let _ = self.send_cmd(&format!("focus {id}"));
    }

    /// Button-2 (Middle-Click): send the currently focused window on the active workspace to `dst_slot_id`.
    pub fn send_focused_window_to_slot(&self, dst_slot_id: u32) {
        // `/dev/wsys/focused_wctl` is a symlink/alias inside `rio` pointing to the active non-sticky window's `wctl`.
        if let Ok(mut wctl) = OpenOptions::new().write(true).open("/dev/wsys/focused_wctl") {
            let _ = writeln!(wctl, "vdesk {dst_slot_id}");
        }
    }

    pub fn create_local(&self, label: &str, focus_immediately: bool) {
        let verb = if focus_immediately { "newfocus" } else { "new" };
        let _ = self.send_cmd(&format!("{verb} local {label}"));
    }

    pub fn mount_remote(&self, srv_path: &str, label: &str) {
        let _ = self.send_cmd(&format!("mount {srv_path} {label}"));
    }

    pub fn reconnect_remote(&self, id: u32) {
        let _ = self.send_cmd(&format!("reconnect {id}"));
    }

    pub fn close_or_unmount(&self, slot: &DesktopSlot) {
        if slot.kind.is_remote() {
            let _ = self.send_cmd(&format!("unmount {}", slot.id));
        } else {
            let _ = self.send_cmd(&format!("close {}", slot.id));
        }
    }
}

pub struct VdeskWatcher {
    file: File,
}

impl VdeskWatcher {
    pub fn wait_next_snapshot(&mut self) -> io::Result<Vec<DesktopSlot>> {
        self.file.seek(SeekFrom::Start(0))?;
        let mut buf = String::with_capacity(512);
        self.file.read_to_string(&mut buf)?;
        Ok(VdeskClient::parse_table(&buf))
    }
}
```

### 6.3 GPUI Box Strip View & Plan 9 3-Button Ergonomics (`sys/src/cmd/vdbar/src/view.rs`)

```rust
// sys/src/cmd/vdbar/src/view.rs
#![forbid(unsafe_code)]

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use gpui::*;

use crate::client::{BarEdge, DesktopKind, DesktopSlot, UnmountedMeshPeer, VdeskClient};

pub struct VdBarView {
    client: VdeskClient,
    slots: Vec<DesktopSlot>,
    discovered_peers: Vec<UnmountedMeshPeer>,
    /// Optional slot currently showing an inline quick-action pill (triggered by Button-3 right-click).
    context_slot_id: Option<u32>,
    bar_height: f32,
}

impl VdBarView {
    pub fn new(screen_w: u32, screen_h: u32, bar_h: u32, edge: BarEdge, cx: &mut Context<Self>) -> Self {
        let client = VdeskClient::new();
        let _ = client.configure_dock_window(screen_w, screen_h, bar_h, edge);

        let initial_slots = client.read_snapshot();
        let discovered_peers = client.discover_unmounted_peers(&initial_slots);

        // Spawn a dedicated std::thread blocking on `/dev/wsys/vdesk` QID version transitions
        // and forwarding snapshots over a channel into GPUI's foreground executor.
        let (tx, rx) = mpsc::channel::<Vec<DesktopSlot>>();
        thread::spawn(move || {
            let c = VdeskClient::new();
            if let Ok(mut watcher) = c.open_blocking_watcher() {
                while let Ok(snapshot) = watcher.wait_next_snapshot() {
                    if tx.send(snapshot).is_err() {
                        break;
                    }
                }
            } else {
                // Fallback 250ms poll only if running outside `rio` during standalone UI unit testing
                loop {
                    thread::sleep(Duration::from_millis(250));
                    if tx.send(c.read_snapshot()).is_err() {
                        break;
                    }
                }
            }
        });

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(32)).await;
                let mut latest: Option<Vec<DesktopSlot>> = None;
                while let Ok(snap) = rx.try_recv() {
                    latest = Some(snap);
                }
                if let Some(slots) = latest {
                    let peers = VdeskClient::new().discover_unmounted_peers(&slots);
                    let _ = this.update(cx, |view, cx| {
                        view.slots = slots;
                        view.discovered_peers = peers;
                        cx.notify();
                    });
                }
            }
        })
        .detach();

        // Periodic `/srv/*_rio_*` scan every 3 seconds to pick up newly beaconed mesh nodes
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let _ = this.update(cx, |view, cx| {
                    let peers = view.client.discover_unmounted_peers(&view.slots);
                    if view.discovered_peers != peers {
                        view.discovered_peers = peers;
                        cx.notify();
                    }
                });
            }
        })
        .detach();

        Self {
            client,
            slots: initial_slots,
            discovered_peers,
            context_slot_id: None,
            bar_height: bar_h as f32,
        }
    }

    fn render_desktop_box(&self, slot: &DesktopSlot, cx: &mut Context<Self>) -> impl IntoElement {
        let slot_id = slot.id;
        let slot_clone = slot.clone();

        // Classic Plan 9 palette tokens:
        // - Active box: crisp pale-cyan fill (`0x9eeeee`) with deep teal 1px border (`0x005577`)
        // - Idle local box: warm acme cream (`0xffffea`) with olive-grey border (`0x888877`)
        // - Idle remote connected: cool periwinkle (`0xe8eef8`) with slate border (`0x556688`)
        // - Stale / Disconnected remote: muted amber or rose tint signaling link state at a glance
        let (bg_hex, border_hex, text_hex, status_dot_hex) = match (&slot.kind, slot.active) {
            (_, true) => (0x9eeeee, 0x005577, 0x000000, 0x006688),
            (DesktopKind::Local, false) => (0xffffea, 0x888877, 0x222222, 0x888877),
            (DesktopKind::RemoteConnected { .. }, false) => (0xe8eef8, 0x556688, 0x112244, 0x228844),
            (DesktopKind::RemoteStale { .. }, false) => (0xfdf3d8, 0xaa8833, 0x554400, 0xcc8800),
            (DesktopKind::RemoteDisconnected { .. }, false) => (0xf6e6e6, 0xaa5555, 0x662222, 0xbb3333),
        };

        let title = match &slot.kind {
            DesktopKind::Local => format!("{}:{}", slot.id, slot.label),
            _ => format!("@{}", slot.label),
        };

        let count_badge = format!("{}", slot.window_count);
        let show_actions = self.context_slot_id == Some(slot_id);

        div()
            .id(ElementId::Integer(slot_id as u64))
            .h(px(self.bar_height - 6.0))
            .min_w(px(84.0))
            .px(px(7.0))
            .gap(px(5.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .bg(rgb(bg_hex))
            .border_1()
            .border_color(rgb(border_hex))
            .text_xs()
            .text_color(rgb(text_hex))
            .cursor_pointer()
            // Button 1 (Single Left-Click): Switch active local or remote rio desktop immediately!
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _evt, _win, cx| {
                    this.context_slot_id = None;
                    // Optimistic local UI highlight before 9P wakeup round-trip completes (<1 ms feel)
                    for s in &mut this.slots {
                        s.active = s.id == slot_id;
                    }
                    this.client.focus_slot(slot_id);
                    cx.notify();
                }),
            )
            // Button 2 (Middle-Click): Send currently focused window to this desktop without leaving current view
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _evt, _win, cx| {
                    this.context_slot_id = None;
                    this.client.send_focused_window_to_slot(slot_id);
                    cx.notify();
                }),
            )
            // Button 3 (Right-Click): Toggle compact inline [Reconnect] / [×] pill on the box
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _evt, _win, cx| {
                    if this.context_slot_id == Some(slot_id) {
                        this.context_slot_id = None;
                    } else {
                        this.context_slot_id = Some(slot_id);
                    }
                    cx.notify();
                }),
            )
            // Status / occupancy dot + desktop title
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .w(px(5.0))
                            .h(px(5.0))
                            .bg(rgb(status_dot_hex)),
                    )
                    .child(title),
            )
            // Window count pill or right-click inline action controls
            .child(if show_actions {
                let is_disc = matches!(
                    slot_clone.kind,
                    DesktopKind::RemoteDisconnected { .. } | DesktopKind::RemoteStale { .. }
                );
                let close_slot = slot_clone.clone();
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(3.0))
                    .when(is_disc, |el| {
                        el.child(
                            div()
                                .id(ElementId::Integer(10_000 + slot_id as u64))
                                .px(px(3.0))
                                .bg(rgb(0xddeedd))
                                .border_1()
                                .border_color(rgb(0x448844))
                                .child("↻")
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _evt, _win, cx| {
                                        cx.stop_propagation();
                                        this.client.reconnect_remote(slot_id);
                                        this.context_slot_id = None;
                                        cx.notify();
                                    }),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id(ElementId::Integer(20_000 + slot_id as u64))
                            .px(px(4.0))
                            .bg(rgb(0xf4dada))
                            .border_1()
                            .border_color(rgb(0x994444))
                            .child("×")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _evt, _win, cx| {
                                    cx.stop_propagation();
                                    this.client.close_or_unmount(&close_slot);
                                    this.context_slot_id = None;
                                    cx.notify();
                                }),
                            ),
                    )
                    .into_any_element()
            } else {
                div()
                    .px(px(4.0))
                    .bg(rgb(if slot.active { 0x77dada } else { 0xeeeee0 }))
                    .text_color(rgb(0x333333))
                    .child(count_badge)
                    .into_any_element()
            })
    }

    /// Renders dashed one-click attachment boxes for auto-discovered `/srv/*_rio_*` mesh peers.
    fn render_discovered_peer_box(&self, peer: &UnmountedMeshPeer, idx: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let srv = peer.srv_path.clone();
        let host = peer.host_label.clone();
        let label = format!("+@{host}");

        div()
            .id(ElementId::Integer(50_000 + idx as u64))
            .h(px(self.bar_height - 6.0))
            .px(px(7.0))
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(0xe4e8ec))
            .border_1()
            .border_color(rgb(0x8899aa))
            .text_xs()
            .text_color(rgb(0x334455))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _evt, _win, cx| {
                    this.client.mount_remote(&srv, &host);
                    cx.notify();
                }),
            )
            .child(label)
    }
}

impl Render for VdBarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let next_local_num = self
            .slots
            .iter()
            .filter(|s| matches!(s.kind, DesktopKind::Local))
            .count()
            + 1;

        div()
            .size_full()
            .h(px(self.bar_height))
            .px(px(4.0))
            .gap(px(4.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .bg(rgb(0xd9d9d9))
            .border_b_1()
            .border_color(rgb(0x666666))
            // Left cluster: active local + mounted remote desktop boxes + `[+]` button
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .children(self.slots.iter().map(|slot| self.render_desktop_box(slot, cx)))
                    // Single Left-Click `[+]`: create a new local desktop
                    // Middle-Click `[+]`: create AND immediately switch to the new local desktop
                    .child(
                        div()
                            .id("vdbar-new-local")
                            .h(px(self.bar_height - 6.0))
                            .w(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(rgb(0xeeeeee))
                            .border_1()
                            .border_color(rgb(0x777777))
                            .text_xs()
                            .text_color(rgb(0x111111))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _evt, _win, _cx| {
                                    this.client.create_local(&format!("ws-{next_local_num}"), false);
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Middle,
                                cx.listener(move |this, _evt, _win, _cx| {
                                    this.client.create_local(&format!("ws-{next_local_num}"), true);
                                }),
                            )
                            .child("+"),
                    ),
            )
            // Right cluster: unmounted auto-discovered `9P2000.aead` mesh `rio` peers (`+@cpu02`)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .children(
                        self.discovered_peers
                            .iter()
                            .enumerate()
                            .map(|(i, p)| self.render_discovered_peer_box(p, i, cx)),
                    ),
            )
    }
}
```

### 6.4 Binary Entry Point (`sys/src/cmd/vdbar/src/main.rs`)

```rust
// sys/src/cmd/vdbar/src/main.rs
#![forbid(unsafe_code)]

mod client;
mod view;

use std::env;
use gpui::*;
use client::{BarEdge, VdeskClient};
use view::VdBarView;

fn parse_cli() -> (BarEdge, u32) {
    let mut edge = BarEdge::Top;
    let mut height: u32 = 28;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--bottom" | "-b" => edge = BarEdge::Bottom,
            "--top" | "-t" => edge = BarEdge::Top,
            "--height" | "-h" => {
                if let Some(val) = args.next().and_then(|v| v.parse::<u32>().ok()) {
                    height = val.clamp(22, 64);
                }
            }
            _ => {}
        }
    }
    (edge, height)
}

fn main() {
    let (edge, bar_h) = parse_cli();
    let (screen_w, screen_h) = VdeskClient::detect_screen_size();
    let y_origin = match edge {
        BarEdge::Top => 0.0,
        BarEdge::Bottom => screen_h.saturating_sub(bar_h) as f32,
    };

    r9_gpui::run_r9_gpui_app("vdbar", move |cx: &mut App| {
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.0), px(y_origin)),
                size(px(screen_w as f32), px(bar_h as f32)),
            ))),
            titlebar: None,
            focus: false, // Critical: clicking a desktop box never steals keyboard focus from acme/rc
            ..Default::default()
        };
        let _ = cx.open_window(opts, move |_win, cx| {
            cx.new(|cx| VdBarView::new(screen_w, screen_h, bar_h, edge, cx))
        });
    });
}
```

---

## 7. Operational Workflows (`riostart`, `acme` Tag Integration & Live Migration Synergy)

### 7.1 Standard `$home/lib/riostart` Configuration

```rc
#!/bin/rc
# $home/lib/riostart — Launches sticky vdbar + seeds local & mesh rio desktops

# 1. Dock vdbar across top 28px strut
vdbar --top --height 28 &

# 2. Rename slot 1 and create dedicated local workspaces
echo 'rename 1 code'   > /dev/wsys/vdesk
echo 'new local build' > /dev/wsys/vdesk
echo 'new local r9sl'  > /dev/wsys/vdesk

# 3. Auto-attach any trusted remote rio sessions posted by cmd/discover
for(s in /srv/*_rio_desk) {
    if(test -e $s) {
        peer = `{echo $s | sed 's#/srv/([^_]+)_rio_desk#\1#'}
        echo mount $s $peer > /dev/wsys/vdesk
    }
}

# 4. Spawn acme on desktop 1 ('code')
acme &
```

### 7.2 Interoperability with `r9SL` (Linux Wayland) and ADR-008 Live Migration

* **Dedicated `r9SL` Linux Workspace (`3:r9sl`):** You can keep Firefox or VS Code surfaces spawned by `user/r9sl` (`r9-waybridge`) organized on `3:r9sl`—or middle-click (`Button 2`) box `1:code` in `vdbar` to pull a single Linux Wayland browser window right alongside native `acme` on desktop `1`. Because `rio` composites both via `#G` `gpu_res_id` textures, switching back and forth takes `< 0.2 ms` with zero Wayland unmap/remap stutter.
* **Complementary to Phase M.5/M.6 Live Process Migration:** `vdbar` gives you two distinct distributed workflows on the same mesh:
  1. **View the Remote Machine (`@cpu02` box in `vdbar`):** Keep a persistent `rio` desktop running on `cpu02` and single left-click `@cpu02` whenever you want to interact with all windows living on `cpu02`.
  2. **Pull an Individual App Home (`migctl migrate <pid> term01`):** Migrate a specific `#G` or compute process off `cpu02` directly onto `term01`, where its `ExternalVenusSurface` automatically re-promotes to local zero-copy VRAM blitting on your active local `vdbar` slot.

---

## 8. Security, Memory Safety & Invariant Compliance

| Plan r9 Invariant | Phase GPUI.2b Enforcement |
|---|---|
| **Closed Syscall Table** | **0 syscalls added.** Everything operates over Plan 9 `open`, `pread`, `pwrite`, `seek`, `close`, and `#|` pipes inside `/dev/wsys` and `/srv`. |
| **`#![forbid(unsafe_code)]`** | Enforced at crate root of `sys/src/cmd/vdbar/` and across `vdesk.rs` / `remote_rio.rs` in `sys/src/cmd/rio/`. All `EXT_OBINARY` frame and input packets decode via bounds-checked `from_le_bytes` with a 32 MiB payload sanity ceiling (`UNSAFE-AUDIT.md` delta: **0 new blocks**). |
| **`RFNOLEGACY` & `9P2000.aead`** | When `rio` runs under `RFNOLEGACY`, `mount <srv_path> <label>` inspects `CHAN_UNTRUSTED_WIRE` / dialect negotiation and rejects unencrypted legacy `9P2000` / `9P2000.L` remote desktop mounts with `Eperm`, permitting only `Noise_IKpsk2`-authenticated `9P2000.aead` peers validated against `revoked.roar`. |
| **`factotum` Isolation** | Remote `rio` mounts authenticate via `/mnt/factotum/rpc` without ever exposing raw keys to `rio` or `vdbar`. Clipboard synchronization (`/dev/snarf`) only runs on explicit user focus switches and respects `private` window flags (e.g., password prompts written with `nosnarf`). |
| **`x86_64` & `aarch64` Parity** | 100% architecture-independent Rust on `libstd_r9` + `#G` VirtIO-GPU Venus (`q35` on `x86_64`, `virt` on `aarch64`). |

---

## 9. Build Wiring (`xtask`) & Symmetric Verification Gates (`gates/`)

### 9.1 `xtask` Build Targets

Add `vdbar` to the standard userland native-ELF64 build registration in `xtask/src/std_programs.rs`:

```bash
cargo xtask std --arch x86-64 --program rio
cargo xtask std --arch x86-64 --program vdbar
cargo xtask std --arch aarch64 --program rio
cargo xtask std --arch aarch64 --program vdbar
```

### 9.2 Verification Gate Matrix (`gates/gpui_2b_vdbar.rs` & `minimega`)

| Gate ID | Environment (`x86_64` & `aarch64`) | Test Procedure | Pass Criteria (2x GREEN Required) |
|---|---|---|---|
| **G-VDBAR-1 (Local $O(1)$ Switch & Focus Preservation)** | Single-node QEMU (`boot-r9-gpui-x64` & `boot-r9-gpui-arm64`) | Boot `rio` + `vdbar`; create `1:code` (`acme`) and `2:build` (`rc`); synthesize single Button-1 left-click on box `2:build` followed immediately by keystrokes `"echo ok\n"` without clicking inside `rc`. | `/dev/wsys/vdesk` marks `2 local *`; `vdbar` `nofocus` keeps keyboard focus on `rc` (`"ok"` printed to `rc` stdout); switch latency `< 1 ms`. |
| **G-VDBAR-2 (Dock Strut & Middle-Click Window Send)** | Single-node QEMU (`x86_64` & `aarch64`) | Verify `work_area.y == 28` after `vdbar` writes `strut top 28`; spawn a window on `1:code`, synthesize Button-2 middle-click on box `2:build` in `vdbar`. | Window count transitions `1:code (0)` $\to$ `2:build (1)` while active desktop remains `1:code`; blocking `VdeskWatcher` wakes in `< 5 ms` with 0 polling loops. |
| **G-VDBAR-3 (2-Node `9P2000.aead` Remote `rio` Switch & Chord Forwarding)** | 2-node QEMU / `minimega` (`term01` + `cpu02` over `virtio-net` VLAN 20) | `cpu02` runs `rio --headless 1920x1052` + `beacon`; `term01` `vdbar` auto-discovers `+@cpu02`; left-click `+@cpu02` to mount, then left-click `@cpu02` box; execute 1+2 Cut chord on remote `acme`, left-click `1:code`, execute 1+3 Paste chord on local `acme`. | `Noise_IKpsk2` handshake succeeds; `RRF1` keyframe renders cleanly in `y=28..1080`; remote cut string appears verbatim in local `acme` via `/dev/snarf` sync; backgrounding `@cpu02` drops remote `frame.stream` wire traffic to `0 B/s`. |
| **G-VDBAR-4 (`RFNOLEGACY` & `revoked.roar` Rejection)** | 3-node `minimega` (`da01`, `term01`, compromised `dan` node) | Attempt `echo mount /srv/legacy_9p_rio bad > /dev/wsys/vdesk` under `RFNOLEGACY`, then revoke `dan`'s `principal_uid` on `da01` while `@dan` is displayed in `vdbar`. | Legacy mount fails immediately with `Eperm`; `dan` stream transitions to `remote-disc` within 1 CRL push and `vdbar` turns box `@dan` rose-red without wedging local `rio` input or `1:code` windows. |