# Phase GPUI.4: Unified Userland Migration (`chat-rs` on `gpui-kit` & End-to-End `r9SL` Wayland Host Bridge)

> **Media-mobility alignment (2026-12-29):** The current implementation baseline is `tools/r9-waybridge` with hand-encoded Wayland wire and software SHM. The NixOS/r9sl program in `.planning/media-mobility/` will not concurrently implement this older Smithay/vsock bridge architecture or the GPUI `ExternalVenusSurface` prerequisite. Treat this document as design history unless an explicit superseding ADR is approved.
## Encrypted Mesh Messaging (`sys/src/cmd/chat/`) & Seamless Per-Window Linux Wayland Compositing (`user/r9sl` + `r9-waybridge`) (Part 5 of 5 in the `r9-gpui` Series)

---

## 1. Executive Scope & Series Capstone

**Phase GPUI.4** concludes the five-part `r9-gpui` graphical architecture sequence—building directly upon **Phase GPUI.0 (`r9-gpui-0-foundation-plan.md`)**, **Phase GPUI.1 (`r9-gpui-1-platform-plan.md`)**, **Phase GPUI.2 (`r9-gpui-2-rio-plan.md`)**, and **Phase GPUI.3 (`r9-gpui-3-acme-plan.md`)**.

Phase GPUI.4 unifies Plan r9's cryptographically authenticated distributed mesh applications and hardware-virtualized Linux graphical applications (`r9SL`, `#V` `/dev/vm`) under a single, 60–120 FPS `#G` VirtIO-GPU Venus desktop inside GPUI-powered `rio`:

1. **Migrating `chat-rs` (`sys/src/cmd/chat/`) onto `gpui-kit` & `9P2000.aead`:**
   Replaces the legacy `#![no_std]` `r9-draw`/`r9-frame` manual box-cutting prototype with a rich, hardware-accelerated `gpui-kit` desktop client (`gpui-component` `InputState`/`Input`, `Button`, sidebar channel lists, unread badges, and `TextView` Markdown rendering with syntax-highlighted code blocks). `chat-rs` operates directly over `9P2000.aead` (`MeshLane::Metadata`) mounted namespaces (`/mail/box/<user>/dm/<peer>` via `upas/send` and `/n/fossil/chat/<enclave>/transcript`), enforcing `/proc/self/ctl` `private` + `rfork(RFNOLEGACY)` process hardening and `EXT_CAP_TOKEN` group-bitmask isolation (**verifying `minimega` Test Suite 5.1: Larry on `term01` <-> Curly on `cpu02` privacy against Moe on `term02` and Eve on `cpu05`**).
2. **End-to-End `r9-waybridge` <-> `user/r9sl` <-> GPUI `rio` Bridge (`Phase VM.4` Completion):**
   Implements the complete `#![no_std]`, `#![forbid(unsafe_code)]` binary `virtio-vsock` framing crate (`user/r9sl/wayproto/`), the host VMM `/dev/wsys` orchestrator (`user/r9sl/src/waybridge_host.rs`), the Plan 9 UTF-8 Rune-to-Linux `evdev` keymap translator (`user/r9sl/src/keymap.rs`), and the guest Smithay Wayland proxy compositor (`user/r9sl/guest/r9-waybridge/`):
   * **Zero-Copy `#G` Venus `ExternalVenusSurface` Binding:** When a Linux Wayland client (`lxapp firefox`, `lxapp code`, `lxapp weston-simple-egl`) commits a `wl_surface` backed by `/dev/dri/renderD128`, `r9-waybridge` extracts the 32-bit VirtIO-GPU Venus host resource handle (`gpu_res_id`) and sends `SurfaceCommit` over `virtio-vsock` (CID 2, Port 5909). `user/r9sl` allocates a native `rio` window via `/dev/wsys/new`, sets its titlebar label (`"Firefox (Linux)"`), and writes `"bind-gpu <gpu_res_id> <w> <h> <dx0> <dy0> <dx1> <dy1>\n"` to `/dev/wsys/<id>/wctl`. GPUI `rio` (`Phase GPUI.2`) samples `gpu_res_id` directly inside its `R9VenusRenderer` `Scene` via `ExternalVenusSurface` in `< 0.2 ms` with zero guest-RAM pixel copies!
   * **Bidirectional Input, Resize & Graceful Close:** Translates 49-byte `/dev/wsys/<id>/mouse` packets (`'m'` surface-local pointer + scroll-wheel bits and `'r'` window resize notifications) and `/dev/wsys/<id>/cons` (`"rawon"`) UTF-8 runes into `wl_pointer`, `xdg_toplevel.configure`, `xdg_toplevel.close`, and `wl_keyboard` events.
   * **Loop-Free `/dev/snarf` <-> `wl_data_device` Clipboard Synchronization:** Uses `rio`'s `/dev/snarfversion` monotonic generation counter alongside guest-origin tracking so copying text in GPUI `acme` or `chat-rs` pastes immediately into Linux Firefox/VS Code, and `Ctrl+C` in Linux writes cleanly back to `/dev/snarf` with zero echo loops.

```text
====================================================================================================
                  PHASE GPUI.4 UNIFIED DESKTOP & MESH TOPOLOGY (term01 / GPUI rio)
====================================================================================================

  [Native Mesh App: sys/src/cmd/chat/]                 [Linux VM (#V /dev/vm/0) + r9-waybridge]
  • gpui-kit Sidebar, Input, Unread Badges             • Smithay wayland-0 + /dev/waybridge_ctl
  • gpui_component::TextView Markdown Bubbles          • Extracts DRM Venus Blob ID (gpu_res_id)
  • RFNOLEGACY + /proc/self/ctl `private`              • Bridges Vsock <-> wl_pointer/keyboard/clip
  • 9P2000.aead (/mail/box & /n/fossil/chat)                         │
                   │                                                 │ virtio-vsock (CID 2, Port 5909)
                   │ /dev/wctl ("bind-gpu <res_id>")                 ▼
                   │ /dev/mouse, /dev/cons, /dev/snarf [Host VMM Bridge: user/r9sl/src/waybridge_host.rs]
                   │                                   • Walks /dev/wsys/new -> /dev/wsys/<id>/
                   │                                   • Writes "bind-gpu <res_id> <w> <h>" -> wctl
                   │                                   • Streams mouse/cons/snarfversion <-> vsock
                   └──────────────────────────┬──────────────────────┘
                                              ▼
  ┌────────────────────────────────────────────────────────────────────────────────────────────────┐
  │                 sys/src/cmd/rio/ (Root r9-gpui + gpui-kit Desktop Compositor)                  │
  │  • Composites acme, chat-rs, built-in rc shells, & r9SL Wayland apps via ExternalVenusSurface  │
  │  • Active Teal / Hold-Mode Blue Borders, SDF Drop Shadows, Top Taskbar, & B3 Sweep/Resize      │
  │  • Universal /dev/snarf + /dev/snarfversion Shared Across All Native GPUI & Linux Wayland Apps │
  └────────────────────────────────────────────────────────────────────────────────────────────────┘
```

---

## 2. Part A: `chat-rs` on GPUI + `gpui-kit` (`sys/src/cmd/chat/`)

### 2.1 Crate Layout, Security Contract & `Cargo.toml`

`sys/src/cmd/chat/` enforces `#![forbid(unsafe_code)]` across all application logic, UI views, Markdown message models, and `9P2000.aead` file streams, isolating the single `rfork(RFNOLEGACY)` security-hardening syscall in a 1-function `src/pal.rs` shim tracked in `UNSAFE-AUDIT.md`. Executing `rfork(RFNOLEGACY)` guarantees at the kernel boundary (`port/src/legacy_9p.rs`) that `chat-rs` can **never** accidentally traverse, bind, or leak private chat transcripts onto cleartext `9P2000.L` channels (such as `/n/linux`).

```text
sys/src/cmd/chat/
├── Cargo.toml
└── src/
    ├── main.rs             # RFNOLEGACY + `private` hardening, identity load, & r9-gpui launch
    ├── pal.rs              # Audited 1-call `rfork(RFNOLEGACY)` security shim (UNSAFE-AUDIT.md)
    ├── model.rs            # ChannelKind (upas DM vs. group enclave), ChatMessage, unread counts
    ├── mesh_stream.rs      # 9P2000.aead mailbox/enclave reader & writer + Eperm token handling
    ├── plumb_snarf.rs      # /dev/snarf clipboard & /mnt/plumb/send link/file router
    └── chat_view.rs        # Declarative `gpui-kit` UI (Sidebar, Markdown TextView, Input, Menus)
```

```toml
# sys/src/cmd/chat/Cargo.toml
[package]
name = "chat-rs"
version = "0.3.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "GPUI + gpui-kit encrypted mesh messaging client over 9P2000.aead"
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

### 2.2 `RFNOLEGACY` & Memory Hardening Boundary (`src/pal.rs`)

```rust
// sys/src/cmd/chat/src/pal.rs
//! Audited Plan 9 syscall boundary for `cmd/chat` (`UNSAFE-AUDIT.md`).
//! Enforces `RFNOLEGACY` so decrypted `9P2000.aead` chat buffers cannot touch cleartext legacy 9P mounts.

use std::fs::OpenOptions;
use std::io::Write;

/// Plan r9 `rfork` flag blocking traversal or inheritance of `CHAN_UNTRUSTED_WIRE` / `legacy_9p.rs` channels.
pub const RFNOLEGACY: i32 = 1 << 15;

pub fn harden_chat_security_domain() {
    // 1. Mark process memory `private` and `noswap` via `/proc/self/ctl` so neither `/proc/<pid>/mem`
    //    nor swap eviction can expose plaintext pairwise messages.
    if let Ok(mut ctl) = OpenOptions::new().write(true).open("/proc/self/ctl") {
        let _ = ctl.write_all(b"private\nnoswap\n");
    }

    // 2. Forbid all legacy unencrypted 9P2000 / 9P2000.L channel access for this process.
    // SAFETY: `rfork` accepts a pure integer flag bitmask with zero memory pointers.
    unsafe {
        let _ = r9_rt::rfork(RFNOLEGACY);
    }
}
```

### 2.3 Mesh Channel & Message State Model (`src/model.rs`)

Models both pairwise direct threads (`/mail/box/<user>/dm/<peer>` paired with `/bin/upas/send` or direct `9P2000.aead` append dropboxes) and shared `MeshCert` group enclaves (`/n/fossil/chat/<enclave>/transcript` protected by group bitmasks such as `0x0001` `#dev` and `0x0004` `#pair_ab`).

```rust
// sys/src/cmd/chat/src/model.rs
#![forbid(unsafe_code)]

use std::collections::HashMap;

pub type ChanId = u32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChannelKind {
    /// Pairwise direct thread (`Test Suite 5.1`: e.g. `larry` on `term01` <-> `curly` on `cpu02`).
    /// Protected by per-principal `EXT_CAP_TOKEN` & `Noise_IKpsk2` over `9P2000.aead`.
    DirectPeer {
        peer: String,
        inbox_path: String,
        outbox_path: String,
    },
    /// Shared group enclave backed by Fossil over `9P2000.aead` (`QTLEASED` / `MeshLane::Metadata`).
    GroupEnclave {
        name: String,
        required_mask_hex: &'static str,
        transcript_path: String,
    },
}

#[derive(Clone, Debug)]
pub struct ChatMessage {
    pub id: u64,
    pub sender: String,
    pub timestamp: String,
    pub markdown_body: String,
    pub is_self: bool,
}

#[derive(Clone, Debug)]
pub struct ChatChannel {
    pub id: ChanId,
    pub title: String,
    pub subtitle: String,
    pub kind: ChannelKind,
    pub messages: Vec<ChatMessage>,
    pub unread: usize,
    pub read_offset: u64,
    pub access_denied: bool, // Set when `EXT_CAP_TOKEN` lacks group bitmask (e.g. Moe on `#pair_ab`)
}

pub enum ChatEvent {
    MessageArrived {
        chan_id: ChanId,
        sender: String,
        timestamp: String,
        body: String,
        new_offset: u64,
    },
    PermissionDenied {
        chan_id: ChanId,
        reason: String,
    },
}

pub struct ChatWorkspace {
    pub local_user: String,
    pub domain: String,
    pub active_chan: ChanId,
    pub order: Vec<ChanId>,
    pub channels: HashMap<ChanId, ChatChannel>,
    next_chan_id: ChanId,
    next_msg_id: u64,
}

impl ChatWorkspace {
    pub fn new(local_user: String, domain: String) -> Self {
        let mut ws = Self {
            local_user: local_user.clone(),
            domain: domain.clone(),
            active_chan: 1,
            order: Vec::new(),
            channels: HashMap::new(),
            next_chan_id: 1,
            next_msg_id: 1,
        };

        // 1. Engineering general enclave (`group 0x0001`)
        ws.add_channel(
            "#dev",
            "Group 0x0001 • 9P2000.aead Metadata Lane",
            ChannelKind::GroupEnclave {
                name: String::from("dev"),
                required_mask_hex: "0x0001",
                transcript_path: String::from("/n/fossil/chat/dev/transcript"),
            },
        );

        // 2. Pairwise restricted enclave (`group 0x0004` — Larry & Curly authorized; Moe denied `Eperm`)
        ws.add_channel(
            "#pair_ab",
            "Group 0x0004 • Restricted Pairwise Enclave",
            ChannelKind::GroupEnclave {
                name: String::from("pair_ab"),
                required_mask_hex: "0x0004",
                transcript_path: String::from("/n/fossil/chat/pair_ab/transcript"),
            },
        );

        // 3. Default Direct Message peer (`Test Suite 5.1`: Larry <-> Curly)
        let default_peer = if local_user == "larry" { "curly" } else { "larry" };
        ws.add_direct_peer(default_peer);

        ws
    }

    pub fn add_direct_peer(&mut self, peer: &str) -> ChanId {
        let clean_peer = peer.trim();
        if let Some((&existing_id, _)) = self.channels.iter().find(|(_, c)| {
            matches!(&c.kind, ChannelKind::DirectPeer { peer: p, .. } if p == clean_peer)
        }) {
            return existing_id;
        }
        let me = self.local_user.clone();
        let dom = self.domain.clone();
        self.add_channel(
            &format!("@{clean_peer}"),
            &format!("Direct Message • {clean_peer}@{dom} (upas / Noise_IKpsk2)"),
            ChannelKind::DirectPeer {
                peer: clean_peer.to_owned(),
                inbox_path: format!("/mail/box/{me}/dm/{clean_peer}"),
                outbox_path: format!("/mail/box/{clean_peer}/dm/{me}"),
            },
        )
    }

    pub fn add_channel(&mut self, title: &str, subtitle: &str, kind: ChannelKind) -> ChanId {
        let id = self.next_chan_id;
        self.next_chan_id += 1;
        self.channels.insert(
            id,
            ChatChannel {
                id,
                title: title.to_owned(),
                subtitle: subtitle.to_owned(),
                kind,
                messages: Vec::with_capacity(64),
                unread: 0,
                read_offset: 0,
                access_denied: false,
            },
        );
        self.order.push(id);
        if self.order.len() == 1 {
            self.active_chan = id;
        }
        id
    }

    pub fn select_channel(&mut self, chan_id: ChanId) {
        if let Some(ch) = self.channels.get_mut(&chan_id) {
            self.active_chan = chan_id;
            ch.unread = 0;
        }
    }

    pub fn push_message(
        &mut self,
        chan_id: ChanId,
        sender: String,
        timestamp: String,
        markdown_body: String,
    ) {
        let msg_id = self.next_msg_id;
        self.next_msg_id += 1;
        let is_self = sender == self.local_user;
        let is_active = self.active_chan == chan_id;

        if let Some(ch) = self.channels.get_mut(&chan_id) {
            ch.messages.push(ChatMessage {
                id: msg_id,
                sender,
                timestamp,
                markdown_body,
                is_self,
            });
            // Cap retained in-memory UI history per channel to 2,000 messages
            if ch.messages.len() > 2000 {
                ch.messages.drain(0..200);
            }
            if !is_active && !is_self {
                ch.unread += 1;
            }
        }
    }
}
```

### 2.4 `9P2000.aead` Mailbox & Enclave Streamer (`src/mesh_stream.rs`, `src/plumb_snarf.rs`)

`mesh_stream.rs` transmits messages either through `/bin/upas/send <peer>` (when `upas` is mounted in `/bin/upas/send`) or by atomic `Twrite` append directly to the `9P2000.aead`-mounted `/mail/box/<peer>/dm/<self>` / `/n/fossil/chat/<group>/transcript` channel, waking `R9Platform::event_sender()` immediately on new data or `ErrorKind::PermissionDenied` (`Eperm` from `EXT_CAP_TOKEN`).

```rust
// sys/src/cmd/chat/src/mesh_stream.rs
#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use r9_gpui::MainLoopEvent;

use crate::model::{ChanId, ChannelKind, ChatEvent};

/// Dispatches an authenticated UTF-8 / Markdown message over `9P2000.aead`.
/// Escapes embedded newlines as `\n` inside the tab-separated wire record so multi-line Markdown
/// code fences survive line-framed 9P transcript appends cleanly!
pub fn transmit_message(local_user: &str, kind: &ChannelKind, markdown: &str) -> Result<(), String> {
    let trimmed = markdown.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let escaped_body = trimmed.replace('\\', "\\\\").replace('\n', "\\n");
    let record = format!("{epoch}\t{local_user}\t{escaped_body}\n");

    match kind {
        ChannelKind::DirectPeer {
            peer, outbox_path, ..
        } => {
            // Prefer `/bin/upas/send <peer>` if present (`Test Suite 5.1` workflow), falling back
            // to direct `9P2000.aead` `/mail/box/<peer>/dm/<local_user>` append.
            if Path::new("/bin/upas/send").exists() {
                if let Ok(mut child) = Command::new("/bin/upas/send")
                    .arg(peer)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                {
                    if let Some(mut sin) = child.stdin.take() {
                        let _ = sin.write_all(record.as_bytes());
                    }
                    if let Ok(status) = child.wait() {
                        if status.success() {
                            return Ok(());
                        }
                    }
                }
            }
            append_9p_record(outbox_path, &record)
        }
        ChannelKind::GroupEnclave {
            transcript_path, ..
        } => append_9p_record(transcript_path, &record),
    }
}

fn append_9p_record(path: &str, record: &str) -> Result<(), String> {
    if let Some(parent) = Path::new(path).parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("9P2000.aead write rejected ({path}): {e}"))?;
    f.write_all(record.as_bytes())
        .and_then(|_| f.flush())
        .map_err(|e| format!("9P2000.aead flush error: {e}"))
}

/// Spawns a background tailer on a `9P2000.aead` mailbox or group enclave file.
pub fn spawn_aead_channel_watcher(
    chan_id: ChanId,
    read_path: String,
    chat_tx: Sender<ChatEvent>,
    gpui_wake: Sender<MainLoopEvent>,
) {
    let _ = thread::Builder::new()
        .name(format!("chat-watch-{chan_id}"))
        .spawn(move || {
            let mut offset = 0u64;
            let mut denied_latched = false;
            let mut buf = vec![0u8; 8192];

            loop {
                match OpenOptions::new().read(true).open(&read_path) {
                    Ok(mut file) => {
                        denied_latched = false;
                        if file.seek(SeekFrom::Start(offset)).is_ok() {
                            if let Ok(n) = file.read(&mut buf) {
                                if n > 0 {
                                    offset += n as u64;
                                    let text = String::from_utf8_lossy(&buf[..n]);
                                    let mut emitted = false;
                                    for line in text.lines().filter(|l| !l.trim().is_empty()) {
                                        let (ts, sender, md_body) = decode_wire_record(line);
                                        if chat_tx
                                            .send(ChatEvent::MessageArrived {
                                                chan_id,
                                                sender,
                                                timestamp: ts,
                                                body: md_body,
                                                new_offset: offset,
                                            })
                                            .is_err()
                                        {
                                            return;
                                        }
                                        emitted = true;
                                    }
                                    if emitted {
                                        let _ = gpui_wake.send(MainLoopEvent::ExternalWake);
                                    }
                                }
                            }
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                        if !denied_latched {
                            denied_latched = true;
                            let _ = chat_tx.send(ChatEvent::PermissionDenied {
                                chan_id,
                                reason: format!("Eperm on {read_path} (EXT_CAP_TOKEN group mask denied)"),
                            });
                            let _ = gpui_wake.send(MainLoopEvent::ExternalWake);
                        }
                    }
                    Err(_) => {}
                }
                thread::sleep(Duration::from_millis(200));
            }
        });
}

fn decode_wire_record(line: &str) -> (String, String, String) {
    let mut cols = line.splitn(3, '\t');
    match (cols.next(), cols.next(), cols.next()) {
        (Some(epoch_str), Some(sender), Some(escaped)) => {
            let secs = epoch_str.parse::<u64>().unwrap_or(0);
            let hh = (secs / 3600) % 24;
            let mm = (secs / 60) % 60;
            let unescaped = unescape_markdown(escaped);
            (format!("{hh:02}:{mm:02}"), sender.to_owned(), unescaped)
        }
        _ => (String::from("--:--"), String::from("mesh"), line.to_owned()),
    }
}

fn unescape_markdown(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}
```

```rust
// sys/src/cmd/chat/src/plumb_snarf.rs
#![forbid(unsafe_code)]

use std::fs::File;
use std::io::Write;

use r9_draw::snarf::{read_snarf, write_snarf};

pub fn copy_to_snarf(text: &str) {
    if !text.is_empty() {
        let _ = write_snarf(text);
    }
}

pub fn paste_from_snarf() -> String {
    read_snarf()
}

pub fn plumb_reference(target: &str) {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Ok(mut f) = File::options().write(true).open("/mnt/plumb/send") {
        let pkt = format!("chat-rs\n\n/\ntext\n\n{}\n{trimmed}", trimmed.len());
        let _ = f.write_all(pkt.as_bytes());
    }
}
```

### 2.5 Declarative `gpui-kit` Chat View & Bootstrap (`src/chat_view.rs`, `src/main.rs`)

`ChatAppView` leverages `gpui_component::text::TextView` (`TextView::markdown(...)`) to render rich Markdown messages (inline code, fenced Rust/rc blocks, lists, and clickable links routed through `R9Platform::open_url` -> `/mnt/plumb/send`), `InputState`/`Input` for peer creation and message composition, and `Button` controls for instant `/dev/snarf` copy/paste and plumbing.

```rust
// sys/src/cmd/chat/src/chat_view.rs
#![forbid(unsafe_code)]

use std::sync::mpsc::{Receiver, Sender};

use gpui::{
    Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, Styled, Window, div, px, rgb,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputState};
use gpui_component::text::TextView;
use gpui_component::{Sizable, h_flex, v_flex};
use r9_gpui::MainLoopEvent;

use crate::mesh_stream::{spawn_aead_channel_watcher, transmit_message};
use crate::model::{ChannelKind, ChatEvent, ChatWorkspace};
use crate::plumb_snarf::{copy_to_snarf, paste_from_snarf, plumb_reference};

pub struct ChatAppView {
    pub ws: ChatWorkspace,
    pub event_rx: Receiver<ChatEvent>,
    pub event_tx: Sender<ChatEvent>,
    pub gpui_wake: Sender<MainLoopEvent>,
    pub dm_peer_input: Entity<InputState>,
    pub compose_input: Entity<InputState>,
    pub error_banner: Option<String>,
    focus_handle: FocusHandle,
}

impl ChatAppView {
    pub fn new(
        ws: ChatWorkspace,
        event_rx: Receiver<ChatEvent>,
        event_tx: Sender<ChatEvent>,
        gpui_wake: Sender<MainLoopEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let dm_peer_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("+ DM persona (e.g. curly)...")
        });
        let compose_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Write Markdown message over 9P2000.aead (Enter to send)...")
        });

        Self {
            ws,
            event_rx,
            event_tx,
            gpui_wake,
            dm_peer_input,
            compose_input,
            error_banner: None,
            focus_handle: cx.focus_handle(),
        }
    }

    fn drain_mesh_events(&mut self) {
        while let Ok(ev) = self.event_rx.try_recv() {
            match ev {
                ChatEvent::MessageArrived {
                    chan_id,
                    sender,
                    timestamp,
                    body,
                    new_offset,
                } => {
                    if let Some(ch) = self.ws.channels.get_mut(&chan_id) {
                        ch.read_offset = new_offset;
                    }
                    self.ws.push_message(chan_id, sender, timestamp, body);
                }
                ChatEvent::PermissionDenied { chan_id, reason } => {
                    if let Some(ch) = self.ws.channels.get_mut(&chan_id) {
                        ch.access_denied = true;
                    }
                    if self.ws.active_chan == chan_id {
                        self.error_banner = Some(reason);
                    }
                }
            }
        }
    }

    fn submit_active_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active_id = self.ws.active_chan;
        let Some(ch) = self.ws.channels.get(&active_id) else {
            return;
        };
        if ch.access_denied {
            self.error_banner =
                Some(String::from("Cannot send: EXT_CAP_TOKEN lacks enclave group bitmask"));
            cx.notify();
            return;
        }

        let body = self.compose_input.read(cx).value().to_string();
        if body.trim().is_empty() {
            return;
        }

        let kind = ch.kind.clone();
        let me = self.ws.local_user.clone();

        match transmit_message(&me, &kind, &body) {
            Ok(()) => {
                // DirectPeer writes target peer's dropbox; echo locally into our thread view
                if matches!(kind, ChannelKind::DirectPeer { .. }) {
                    self.ws
                        .push_message(active_id, me, String::from("now"), body.trim().to_owned());
                }
                self.compose_input.update(cx, |inp, cx| {
                    inp.set_value("", window, cx);
                });
                self.error_banner = None;
            }
            Err(e) => {
                self.error_banner = Some(e);
            }
        }
        cx.notify();
    }

    fn open_new_dm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let peer = self.dm_peer_input.read(cx).value().trim().to_owned();
        if peer.is_empty() {
            return;
        }
        let cid = self.ws.add_direct_peer(&peer);
        self.ws.select_channel(cid);
        if let Some(ch) = self.ws.channels.get(&cid) {
            if let ChannelKind::DirectPeer { ref inbox_path, .. } = ch.kind {
                spawn_aead_channel_watcher(
                    cid,
                    inbox_path.clone(),
                    self.event_tx.clone(),
                    self.gpui_wake.clone(),
                );
            }
        }
        self.dm_peer_input.update(cx, |inp, cx| {
            inp.set_value("", window, cx);
        });
        cx.notify();
    }
}

impl Focusable for ChatAppView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ChatAppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drain_mesh_events();

        let identity_badge = format!(
            "{}@{}  •  Noise_IKpsk2 + RFNOLEGACY",
            self.ws.local_user, self.ws.domain
        );
        let active_id = self.ws.active_chan;
        let active_ch = self.ws.channels.get(&active_id).cloned();

        let sidebar_items: Vec<_> = self
            .ws
            .order
            .iter()
            .filter_map(|cid| {
                let c = self.ws.channels.get(cid)?;
                Some((
                    c.id,
                    c.title.clone(),
                    c.unread,
                    c.access_denied,
                    c.id == active_id,
                ))
            })
            .collect();

        // Left Sidebar Column (`210px`)
        let mut sidebar = v_flex()
            .w(px(210.0))
            .h_full()
            .p_2()
            .gap_1p5()
            .bg(rgb(0xF1F5F9))
            .border_r_1()
            .border_color(rgb(0xCBD5E1))
            .child(
                div()
                    .px_1()
                    .py_0p5()
                    .text_xs()
                    .text_color(rgb(0x475569))
                    .child("MESH ENCLAVES & DMs"),
            );

        for (cid, title, unread, locked, is_sel) in sidebar_items {
            let label = if locked {
                format!("🔒 {title}")
            } else if unread > 0 {
                format!("{title}  [{unread}]")
            } else {
                title
            };
            let btn = Button::new(("chan-btn", cid))
                .small()
                .label(label)
                .on_click(cx.listener(move |this, _ev, _win, cx| {
                    this.ws.select_channel(cid);
                    this.error_banner = None;
                    cx.notify();
                }));
            sidebar = sidebar.child(if is_sel { btn.primary() } else { btn });
        }

        sidebar = sidebar.child(
            h_flex()
                .mt_2()
                .gap_1()
                .child(div().flex_1().child(Input::new(&self.dm_peer_input).xsmall()))
                .child(
                    Button::new("add-dm-btn")
                        .xsmall()
                        .label("Go")
                        .on_click(cx.listener(|this, _ev, win, cx| {
                            this.open_new_dm(win, cx);
                        })),
                ),
        );

        // Right Main Conversation Column
        let (hdr_title, hdr_sub, is_locked, messages) = match active_ch {
            Some(c) => (c.title, c.subtitle, c.access_denied, c.messages),
            None => (
                String::from("No Channel"),
                String::new(),
                false,
                Vec::new(),
            ),
        };

        let mut transcript_col = v_flex()
            .id("chat-transcript-scroll")
            .flex_1()
            .w_full()
            .p_3()
            .gap_2()
            .bg(rgb(0xFFFFFF))
            .overflow_hidden();

        if is_locked {
            transcript_col = transcript_col.child(
                div()
                    .p_3()
                    .rounded(px(6.0))
                    .bg(rgb(0xFEF2F2))
                    .border_1()
                    .border_color(rgb(0xFCA5A5))
                    .text_sm()
                    .text_color(rgb(0x991B1B))
                    .child(
                        "Access Denied (Eperm): Your MeshCert EXT_CAP_TOKEN does not include the required group bitmask for this enclave.",
                    ),
            );
        }

        // Render visible tail of Markdown message cards via `gpui_component::text::TextView`
        let start_idx = messages.len().saturating_sub(24);
        for msg in &messages[start_idx..] {
            let body_for_copy = msg.markdown_body.clone();
            let body_for_plumb = msg.markdown_body.clone();
            let card_bg = if msg.is_self {
                rgb(0xEFF6FF)
            } else {
                rgb(0xF8FAFC)
            };
            let card_border = if msg.is_self {
                rgb(0xBFDBFE)
            } else {
                rgb(0xE2E8F0)
            };

            let bubble = v_flex()
                .w_full()
                .p_2()
                .gap_1()
                .rounded(px(6.0))
                .bg(card_bg)
                .border_1()
                .border_color(card_border)
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x1E3A8A))
                                .child(format!("{}  •  {}", msg.sender, msg.timestamp)),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    Button::new(("snarf-msg", msg.id as u32))
                                        .xsmall()
                                        .label("Snarf")
                                        .on_click(move |_ev, _win, _cx| {
                                            copy_to_snarf(&body_for_copy);
                                        }),
                                )
                                .child(
                                    Button::new(("plumb-msg", msg.id as u32))
                                        .xsmall()
                                        .label("Plumb")
                                        .on_click(move |_ev, _win, _cx| {
                                            plumb_reference(&body_for_plumb);
                                        }),
                                ),
                        ),
                )
                .child(TextView::markdown(
                    ("md-msg", msg.id as u32),
                    msg.markdown_body.clone(),
                    window,
                    cx,
                ));

            transcript_col = transcript_col.child(bubble);
        }

        let mut right_pane = v_flex()
            .flex_1()
            .h_full()
            .child(
                // Conversation Header
                h_flex()
                    .w_full()
                    .h(px(40.0))
                    .px_3()
                    .justify_between()
                    .items_center()
                    .bg(rgb(0xF8FAFC))
                    .border_b_1()
                    .border_color(rgb(0xCBD5E1))
                    .child(
                        v_flex()
                            .child(div().text_sm().text_color(rgb(0x0F172A)).child(hdr_title))
                            .child(div().text_xs().text_color(rgb(0x64748B)).child(hdr_sub)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x0F766E))
                            .child(identity_badge),
                    ),
            )
            .child(transcript_col);

        if let Some(ref err) = self.error_banner {
            right_pane = right_pane.child(
                div()
                    .w_full()
                    .px_3()
                    .py_1()
                    .bg(rgb(0xFEE2E2))
                    .text_xs()
                    .text_color(rgb(0x991B1B))
                    .child(err.clone()),
            );
        }

        // Bottom Message Composer Bar
        right_pane = right_pane.child(
            h_flex()
                .w_full()
                .h(px(42.0))
                .px_2()
                .gap_2()
                .items_center()
                .bg(rgb(0xF1F5F9))
                .border_t_1()
                .border_color(rgb(0xCBD5E1))
                .child(div().flex_1().child(Input::new(&self.compose_input).small()))
                .child(
                    Button::new("paste-snarf-btn")
                        .small()
                        .label("Paste (/dev/snarf)")
                        .on_click(cx.listener(|this, _ev, win, cx| {
                            let clip = paste_from_snarf();
                            if !clip.is_empty() {
                                let mut cur = this.compose_input.read(cx).value().to_string();
                                cur.push_str(&clip);
                                this.compose_input.update(cx, |inp, cx| {
                                    inp.set_value(cur, win, cx);
                                });
                                cx.notify();
                            }
                        })),
                )
                .child(
                    Button::new("send-msg-btn")
                        .small()
                        .primary()
                        .label("Send")
                        .on_click(cx.listener(|this, _ev, win, cx| {
                            this.submit_active_message(win, cx);
                        })),
                ),
        );

        h_flex()
            .id("chat-rs-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, win, cx| {
                if ev.keystroke.key == "enter" && !ev.keystroke.modifiers.shift {
                    this.submit_active_message(win, cx);
                }
            }))
            .child(sidebar)
            .child(right_pane)
    }
}
```

```rust
// sys/src/cmd/chat/src/main.rs
#![forbid(unsafe_code)]

mod chat_view;
mod mesh_stream;
mod model;
mod pal;
mod plumb_snarf;

use std::fs;
use std::rc::Rc;
use std::sync::mpsc;

use gpui::{App, AppContext, Application, Focusable, WindowOptions};
use gpui_component::Root;
use r9_gpui::R9Platform;

use crate::chat_view::ChatAppView;
use crate::mesh_stream::spawn_aead_channel_watcher;
use crate::model::{ChannelKind, ChatEvent, ChatWorkspace};
use crate::pal::harden_chat_security_domain;

fn main() {
    // Enforce `/proc/self/ctl` (`private`, `noswap`) + `rfork(RFNOLEGACY)` before opening any files
    harden_chat_security_domain();

    let local_user = fs::read_to_string("/env/user")
        .or_else(|_| fs::read_to_string("/dev/user"))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|_| String::from("larry"));

    let domain = fs::read_to_string("/env/dom")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|_| String::from("lab.r9"));

    let label = format!("chat-rs ({local_user}@{domain})");
    let platform = Rc::new(R9Platform::new(&label).expect("chat-rs: R9Platform init failed"));
    let gpui_wake = platform.event_sender();

    Application::with_platform(platform).run(move |cx: &mut App| {
        gpui_component::init(cx);

        let (event_tx, event_rx) = mpsc::channel::<ChatEvent>();
        let ws = ChatWorkspace::new(local_user, domain);

        for (&cid, ch) in &ws.channels {
            let watch_path = match &ch.kind {
                ChannelKind::DirectPeer { inbox_path, .. } => inbox_path.clone(),
                ChannelKind::GroupEnclave {
                    transcript_path, ..
                } => transcript_path.clone(),
            };
            spawn_aead_channel_watcher(cid, watch_path, event_tx.clone(), gpui_wake.clone());
        }

        let _ = cx.open_window(WindowOptions::default(), move |window, cx| {
            let view = cx.new(|cx| {
                let v =
                    ChatAppView::new(ws, event_rx, event_tx, gpui_wake, window, cx);
                v.focus_handle(cx).focus(window);
                v
            });
            cx.new(|cx| Root::new(view, window, cx))
        });
    });
}
```

---

## 3. Part B: End-to-End `r9-waybridge` <-> `user/r9sl` <-> GPUI `rio` Bridge (`Phase VM.4`)

In **Phase GPUI.2 (`rio`)**, `RioWmCore::execute_wctl` and `ExternalVenusSurface` established the host-compositor contract: any process that allocates a window via `/dev/wsys/new`, sets a title ending in `"(Linux)"`, and writes `"bind-gpu <gpu_res_id> <width> <height> [dx0 dy0 dx1 dy1]\n"` to `/dev/wsys/<id>/wctl` is composited directly in host GPU VRAM inside `rio`'s GPUI `Scene` with `[r9SL Wayland #G]` chrome and surface-local `(0, 0)` mouse coordinate translation.

Part B completes the remaining three crates connecting the unmodified Linux guest (`#V` `/dev/vm`) to GPUI `rio`:

```text
user/r9sl/
├── wayproto/                       # Shared #![no_std], #![forbid(unsafe_code)] vsock wire codec
│   ├── Cargo.toml
│   └── src/lib.rs
├── src/                            # Host VMM binary targeting sys/src/libstd_r9/
│   ├── keymap.rs                   # Plan 9 UTF-8 Rune / PUA -> Linux evdev scancode translator
│   └── waybridge_host.rs           # /dev/wsys/new + wctl `bind-gpu` + mouse/cons/snarfversion bridge
└── guest/r9-waybridge/             # Linux guest Wayland proxy compositor + /dev/waybridge_ctl
    ├── Cargo.toml
    └── src/main.rs
```

### 3.1 Shared `#![no_std]` Vsock Wire Protocol (`user/r9sl/wayproto/`)

Uses explicit little-endian byte framing (`magic = "W9"`, `opcode: u8`, `flags: u8`, `payload_len: u32`) over `virtio-vsock` (**Host CID = 2**, **Port = 5909**) so `x86_64` and `aarch64` guests/hosts interoperate with `#![forbid(unsafe_code)]` and zero struct-padding ambiguity.

```toml
# user/r9sl/wayproto/Cargo.toml
[package]
name = "wayproto"
version = "0.1.0"
edition = "2021"
description = "Shared #![no_std] virtio-vsock wire codec between user/r9sl and guest r9-waybridge"
license = "MIT OR Apache-2.0"
```

```rust
// user/r9sl/wayproto/src/lib.rs
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

pub const WAYPROTO_MAGIC: [u8; 2] = *b"W9";
pub const WAYBRIDGE_VSOCK_PORT: u32 = 5909;
pub const MAX_WAYPROTO_PAYLOAD: usize = 256 * 1024;

// Guest (`r9-waybridge`) -> Host (`user/r9sl`) Opcodes
pub const OP_G2H_SURFACE_CREATE: u8  = 0x01;
pub const OP_G2H_SURFACE_TITLE: u8   = 0x02;
pub const OP_G2H_SURFACE_COMMIT: u8  = 0x03;
pub const OP_G2H_SURFACE_DESTROY: u8 = 0x04;
pub const OP_G2H_CLIPBOARD_SET: u8   = 0x05;

// Host (`user/r9sl`) -> Guest (`r9-waybridge`) Opcodes
pub const OP_H2G_CONFIGURE: u8       = 0x81;
pub const OP_H2G_POINTER: u8         = 0x82;
pub const OP_H2G_KEY: u8             = 0x83;
pub const OP_H2G_CLOSE_REQ: u8       = 0x84;
pub const OP_H2G_CLIPBOARD_OFFER: u8 = 0x85;
pub const OP_H2G_EXEC_APP: u8        = 0x86;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestToHost {
    SurfaceCreate {
        guest_sid: u32,
        width: u32,
        height: u32,
        title: String,
    },
    SurfaceTitle {
        guest_sid: u32,
        title: String,
    },
    SurfaceCommit {
        guest_sid: u32,
        gpu_res_id: u32,
        width: u32,
        height: u32,
        damage_xyxy: (i32, i32, i32, i32),
    },
    SurfaceDestroy {
        guest_sid: u32,
    },
    ClipboardSet {
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostToGuest {
    Configure {
        guest_sid: u32,
        width: u32,
        height: u32,
        activated: bool,
    },
    Pointer {
        guest_sid: u32,
        x: i32,
        y: i32,
        buttons: i32,
        msec: u32,
    },
    Key {
        guest_sid: u32,
        evdev_code: u32,
        pressed: bool,
        utf8_rune: char,
    },
    CloseRequest {
        guest_sid: u32,
    },
    ClipboardOffer {
        snarf_version: u64,
        text: String,
    },
    ExecApp {
        cmdline: String,
    },
}

pub fn encode_guest_msg(msg: &GuestToHost) -> Vec<u8> {
    let mut body = Vec::new();
    let op = match msg {
        GuestToHost::SurfaceCreate {
            guest_sid,
            width,
            height,
            title,
        } => {
            body.extend_from_slice(&guest_sid.to_le_bytes());
            body.extend_from_slice(&width.to_le_bytes());
            body.extend_from_slice(&height.to_le_bytes());
            body.extend_from_slice(title.as_bytes());
            OP_G2H_SURFACE_CREATE
        }
        GuestToHost::SurfaceTitle { guest_sid, title } => {
            body.extend_from_slice(&guest_sid.to_le_bytes());
            body.extend_from_slice(title.as_bytes());
            OP_G2H_SURFACE_TITLE
        }
        GuestToHost::SurfaceCommit {
            guest_sid,
            gpu_res_id,
            width,
            height,
            damage_xyxy,
        } => {
            body.extend_from_slice(&guest_sid.to_le_bytes());
            body.extend_from_slice(&gpu_res_id.to_le_bytes());
            body.extend_from_slice(&width.to_le_bytes());
            body.extend_from_slice(&height.to_le_bytes());
            body.extend_from_slice(&damage_xyxy.0.to_le_bytes());
            body.extend_from_slice(&damage_xyxy.1.to_le_bytes());
            body.extend_from_slice(&damage_xyxy.2.to_le_bytes());
            body.extend_from_slice(&damage_xyxy.3.to_le_bytes());
            OP_G2H_SURFACE_COMMIT
        }
        GuestToHost::SurfaceDestroy { guest_sid } => {
            body.extend_from_slice(&guest_sid.to_le_bytes());
            OP_G2H_SURFACE_DESTROY
        }
        GuestToHost::ClipboardSet { text } => {
            body.extend_from_slice(text.as_bytes());
            OP_G2H_CLIPBOARD_SET
        }
    };
    seal_frame(op, &body)
}

pub fn decode_guest_msg(op: u8, body: &[u8]) -> Result<GuestToHost, &'static str> {
    match op {
        OP_G2H_SURFACE_CREATE => {
            if body.len() < 12 {
                return Err("short SurfaceCreate");
            }
            Ok(GuestToHost::SurfaceCreate {
                guest_sid: le_u32(&body[0..4]),
                width: le_u32(&body[4..8]),
                height: le_u32(&body[8..12]),
                title: core::str::from_utf8(&body[12..])
                    .map_err(|_| "invalid utf8")?
                    .into(),
            })
        }
        OP_G2H_SURFACE_TITLE => {
            if body.len() < 4 {
                return Err("short SurfaceTitle");
            }
            Ok(GuestToHost::SurfaceTitle {
                guest_sid: le_u32(&body[0..4]),
                title: core::str::from_utf8(&body[4..])
                    .map_err(|_| "invalid utf8")?
                    .into(),
            })
        }
        OP_G2H_SURFACE_COMMIT => {
            if body.len() < 32 {
                return Err("short SurfaceCommit");
            }
            Ok(GuestToHost::SurfaceCommit {
                guest_sid: le_u32(&body[0..4]),
                gpu_res_id: le_u32(&body[4..8]),
                width: le_u32(&body[8..12]),
                height: le_u32(&body[12..16]),
                damage_xyxy: (
                    le_i32(&body[16..20]),
                    le_i32(&body[20..24]),
                    le_i32(&body[24..28]),
                    le_i32(&body[28..32]),
                ),
            })
        }
        OP_G2H_SURFACE_DESTROY => {
            if body.len() < 4 {
                return Err("short SurfaceDestroy");
            }
            Ok(GuestToHost::SurfaceDestroy {
                guest_sid: le_u32(&body[0..4]),
            })
        }
        OP_G2H_CLIPBOARD_SET => Ok(GuestToHost::ClipboardSet {
            text: core::str::from_utf8(body)
                .map_err(|_| "invalid utf8")?
                .into(),
        }),
        _ => Err("unknown g2h opcode"),
    }
}

pub fn encode_host_msg(msg: &HostToGuest) -> Vec<u8> {
    let mut body = Vec::new();
    let op = match msg {
        HostToGuest::Configure {
            guest_sid,
            width,
            height,
            activated,
        } => {
            body.extend_from_slice(&guest_sid.to_le_bytes());
            body.extend_from_slice(&width.to_le_bytes());
            body.extend_from_slice(&height.to_le_bytes());
            body.push(u8::from(*activated));
            OP_H2G_CONFIGURE
        }
        HostToGuest::Pointer {
            guest_sid,
            x,
            y,
            buttons,
            msec,
        } => {
            body.extend_from_slice(&guest_sid.to_le_bytes());
            body.extend_from_slice(&x.to_le_bytes());
            body.extend_from_slice(&y.to_le_bytes());
            body.extend_from_slice(&buttons.to_le_bytes());
            body.extend_from_slice(&msec.to_le_bytes());
            OP_H2G_POINTER
        }
        HostToGuest::Key {
            guest_sid,
            evdev_code,
            pressed,
            utf8_rune,
        } => {
            body.extend_from_slice(&guest_sid.to_le_bytes());
            body.extend_from_slice(&evdev_code.to_le_bytes());
            body.push(u8::from(*pressed));
            body.extend_from_slice(&(*utf8_rune as u32).to_le_bytes());
            OP_H2G_KEY
        }
        HostToGuest::CloseRequest { guest_sid } => {
            body.extend_from_slice(&guest_sid.to_le_bytes());
            OP_H2G_CLOSE_REQ
        }
        HostToGuest::ClipboardOffer {
            snarf_version,
            text,
        } => {
            body.extend_from_slice(&snarf_version.to_le_bytes());
            body.extend_from_slice(text.as_bytes());
            OP_H2G_CLIPBOARD_OFFER
        }
        HostToGuest::ExecApp { cmdline } => {
            body.extend_from_slice(cmdline.as_bytes());
            OP_H2G_EXEC_APP
        }
    };
    seal_frame(op, &body)
}

pub fn decode_host_msg(op: u8, body: &[u8]) -> Result<HostToGuest, &'static str> {
    match op {
        OP_H2G_CONFIGURE => {
            if body.len() < 13 {
                return Err("short Configure");
            }
            Ok(HostToGuest::Configure {
                guest_sid: le_u32(&body[0..4]),
                width: le_u32(&body[4..8]),
                height: le_u32(&body[8..12]),
                activated: body[12] != 0,
            })
        }
        OP_H2G_POINTER => {
            if body.len() < 20 {
                return Err("short Pointer");
            }
            Ok(HostToGuest::Pointer {
                guest_sid: le_u32(&body[0..4]),
                x: le_i32(&body[4..8]),
                y: le_i32(&body[8..12]),
                buttons: le_i32(&body[12..16]),
                msec: le_u32(&body[16..20]),
            })
        }
        OP_H2G_KEY => {
            if body.len() < 13 {
                return Err("short Key");
            }
            Ok(HostToGuest::Key {
                guest_sid: le_u32(&body[0..4]),
                evdev_code: le_u32(&body[4..8]),
                pressed: body[8] != 0,
                utf8_rune: char::from_u32(le_u32(&body[9..13])).unwrap_or('\u{FFFD}'),
            })
        }
        OP_H2G_CLOSE_REQ => {
            if body.len() < 4 {
                return Err("short CloseRequest");
            }
            Ok(HostToGuest::CloseRequest {
                guest_sid: le_u32(&body[0..4]),
            })
        }
        OP_H2G_CLIPBOARD_OFFER => {
            if body.len() < 8 {
                return Err("short ClipboardOffer");
            }
            let snarf_version = u64::from_le_bytes([
                body[0], body[1], body[2], body[3], body[4], body[5], body[6], body[7],
            ]);
            Ok(HostToGuest::ClipboardOffer {
                snarf_version,
                text: core::str::from_utf8(&body[8..])
                    .map_err(|_| "invalid utf8")?
                    .into(),
            })
        }
        OP_H2G_EXEC_APP => Ok(HostToGuest::ExecApp {
            cmdline: core::str::from_utf8(body)
                .map_err(|_| "invalid utf8")?
                .into(),
        }),
        _ => Err("unknown h2g opcode"),
    }
}

fn seal_frame(op: u8, payload: &[u8]) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(8 + payload.len());
    pkt.extend_from_slice(&WAYPROTO_MAGIC);
    pkt.push(op);
    pkt.push(0);
    pkt.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    pkt.extend_from_slice(payload);
    pkt
}

#[inline]
fn le_u32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn le_i32(b: &[u8]) -> i32 {
    i32::from_le_bytes([b[0], b[1], b[2], b[3]])
}
```

### 3.2 Plan 9 Rune -> Linux `evdev` Keycode Translator (`user/r9sl/src/keymap.rs`)

Translates `/dev/wsys/<id>/cons` raw UTF-8 runes—including `Ctrl+A..Ctrl+Z` (`0x01..=0x1A`) and Plan 9 Private Use Area navigation/function runes (`\u{F001}..=\u{F800}`)—into standard Linux `<linux/input-event-codes.h>` scancodes and modifier flags (`needs_ctrl`, `needs_shift`) so Linux Wayland applications handle `Ctrl+C`, `Ctrl+V`, `Ctrl+L`, arrows, and Unicode input cleanly.

```rust
// user/r9sl/src/keymap.rs
#![forbid(unsafe_code)]

pub const EVKEY_ESC: u32       = 1;
pub const EVKEY_1: u32         = 2;
pub const EVKEY_0: u32         = 11;
pub const EVKEY_BACKSPACE: u32 = 14;
pub const EVKEY_TAB: u32       = 15;
pub const EVKEY_ENTER: u32     = 28;
pub const EVKEY_LEFTCTRL: u32  = 29;
pub const EVKEY_LEFTSHIFT: u32 = 42;
pub const EVKEY_SPACE: u32     = 57;
pub const EVKEY_F1: u32        = 59;
pub const EVKEY_HOME: u32      = 102;
pub const EVKEY_UP: u32        = 103;
pub const EVKEY_PAGEUP: u32    = 104;
pub const EVKEY_LEFT: u32      = 105;
pub const EVKEY_RIGHT: u32     = 106;
pub const EVKEY_END: u32       = 107;
pub const EVKEY_DOWN: u32      = 108;
pub const EVKEY_PAGEDOWN: u32  = 109;
pub const EVKEY_INSERT: u32    = 110;
pub const EVKEY_DELETE: u32    = 111;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EvdevStroke {
    pub code: u32,
    pub shift: bool,
    pub ctrl: bool,
}

pub fn plan9_rune_to_evdev(r: char) -> EvdevStroke {
    match r {
        '\x1b' => EvdevStroke { code: EVKEY_ESC, shift: false, ctrl: false },
        '\u{0008}' => EvdevStroke { code: EVKEY_BACKSPACE, shift: false, ctrl: false },
        '\t' => EvdevStroke { code: EVKEY_TAB, shift: false, ctrl: false },
        '\n' | '\r' => EvdevStroke { code: EVKEY_ENTER, shift: false, ctrl: false },
        ' ' => EvdevStroke { code: EVKEY_SPACE, shift: false, ctrl: false },
        '\x7f' => EvdevStroke { code: EVKEY_DELETE, shift: false, ctrl: false },

        // Plan 9 Private Use Area navigation & function keys
        '\u{F001}'..='\u{F00A}' => EvdevStroke {
            code: EVKEY_F1 + (r as u32 - 0xF001),
            shift: false,
            ctrl: false,
        },
        '\u{F00D}' => EvdevStroke { code: EVKEY_HOME, shift: false, ctrl: false },
        '\u{F00E}' => EvdevStroke { code: EVKEY_UP, shift: false, ctrl: false },
        '\u{F00F}' => EvdevStroke { code: EVKEY_PAGEUP, shift: false, ctrl: false },
        '\u{F011}' => EvdevStroke { code: EVKEY_LEFT, shift: false, ctrl: false },
        '\u{F012}' => EvdevStroke { code: EVKEY_RIGHT, shift: false, ctrl: false },
        '\u{F013}' => EvdevStroke { code: EVKEY_PAGEDOWN, shift: false, ctrl: false },
        '\u{F014}' => EvdevStroke { code: EVKEY_INSERT, shift: false, ctrl: false },
        '\u{F018}' => EvdevStroke { code: EVKEY_END, shift: false, ctrl: false },
        '\u{F800}' | '\u{F080}' => EvdevStroke { code: EVKEY_DOWN, shift: false, ctrl: false },

        // Control chords (`Ctrl+A` .. `Ctrl+Z`, excluding `\x08`, `\t`, `\n`, `\r` matched above)
        c @ '\x01'..='\x1a' => {
            let letter = ((c as u8) - 1 + b'a') as char;
            EvdevStroke {
                code: ascii_letter_scancode(letter),
                shift: false,
                ctrl: true,
            }
        }

        '1'..='9' => EvdevStroke {
            code: EVKEY_1 + (r as u32 - '1' as u32),
            shift: false,
            ctrl: false,
        },
        '0' => EvdevStroke { code: EVKEY_0, shift: false, ctrl: false },

        'a'..='z' => EvdevStroke { code: ascii_letter_scancode(r), shift: false, ctrl: false },
        'A'..='Z' => EvdevStroke {
            code: ascii_letter_scancode(r.to_ascii_lowercase()),
            shift: true,
            ctrl: false,
        },

        '!' => EvdevStroke { code: 2, shift: true, ctrl: false },
        '@' => EvdevStroke { code: 3, shift: true, ctrl: false },
        '#' => EvdevStroke { code: 4, shift: true, ctrl: false },
        '$' => EvdevStroke { code: 5, shift: true, ctrl: false },
        '%' => EvdevStroke { code: 6, shift: true, ctrl: false },
        '^' => EvdevStroke { code: 7, shift: true, ctrl: false },
        '&' => EvdevStroke { code: 8, shift: true, ctrl: false },
        '*' => EvdevStroke { code: 9, shift: true, ctrl: false },
        '(' => EvdevStroke { code: 10, shift: true, ctrl: false },
        ')' => EvdevStroke { code: 11, shift: true, ctrl: false },
        '-' => EvdevStroke { code: 12, shift: false, ctrl: false },
        '_' => EvdevStroke { code: 12, shift: true, ctrl: false },
        '=' => EvdevStroke { code: 13, shift: false, ctrl: false },
        '+' => EvdevStroke { code: 13, shift: true, ctrl: false },
        '[' => EvdevStroke { code: 26, shift: false, ctrl: false },
        '{' => EvdevStroke { code: 26, shift: true, ctrl: false },
        ']' => EvdevStroke { code: 27, shift: false, ctrl: false },
        '}' => EvdevStroke { code: 27, shift: true, ctrl: false },
        ';' => EvdevStroke { code: 39, shift: false, ctrl: false },
        ':' => EvdevStroke { code: 39, shift: true, ctrl: false },
        '\'' => EvdevStroke { code: 40, shift: false, ctrl: false },
        '"' => EvdevStroke { code: 40, shift: true, ctrl: false },
        '`' => EvdevStroke { code: 41, shift: false, ctrl: false },
        '~' => EvdevStroke { code: 41, shift: true, ctrl: false },
        '\\' => EvdevStroke { code: 43, shift: false, ctrl: false },
        '|' => EvdevStroke { code: 43, shift: true, ctrl: false },
        ',' => EvdevStroke { code: 51, shift: false, ctrl: false },
        '<' => EvdevStroke { code: 51, shift: true, ctrl: false },
        '.' => EvdevStroke { code: 52, shift: false, ctrl: false },
        '>' => EvdevStroke { code: 52, shift: true, ctrl: false },
        '/' => EvdevStroke { code: 53, shift: false, ctrl: false },
        '?' => EvdevStroke { code: 53, shift: true, ctrl: false },

        _ => EvdevStroke { code: EVKEY_SPACE, shift: false, ctrl: false },
    }
}

fn ascii_letter_scancode(c: char) -> u32 {
    match c {
        'q' => 16, 'w' => 17, 'e' => 18, 'r' => 19, 't' => 20,
        'y' => 21, 'u' => 22, 'i' => 23, 'o' => 24, 'p' => 25,
        'a' => 30, 's' => 31, 'd' => 32, 'f' => 33, 'g' => 34,
        'h' => 35, 'j' => 36, 'k' => 37, 'l' => 38,
        'z' => 44, 'x' => 45, 'c' => 46, 'v' => 47, 'b' => 48,
        'n' => 49, 'm' => 50,
        _ => 30,
    }
}
```

### 3.3 Host VMM `/dev/wsys` Orchestrator (`user/r9sl/src/waybridge_host.rs`)

Connects `user/r9sl`'s emulated `virtio-vsock` Port `5909` stream directly to GPUI `rio`'s `/dev/wsys` tree (`Phase GPUI.2`), accounting for `rio`'s exact chrome dimensions (`BORDER_PX = 4` -> `8px` horizontal, `2 * 4 + TITLEBAR_PX (22) = 30px` vertical).

```rust
// user/r9sl/src/waybridge_host.rs
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use parking_lot::Mutex;
use wayproto::{
    decode_guest_msg, encode_host_msg, GuestToHost, HostToGuest, MAX_WAYPROTO_PAYLOAD,
    WAYPROTO_MAGIC,
};

use crate::keymap::{plan9_rune_to_evdev, EVKEY_LEFTCTRL, EVKEY_LEFTSHIFT};

// Matches Phase GPUI.2 `cmd/rio/src/wm_state.rs` (`BORDER_PX = 4`, `TITLEBAR_PX = 22`)
const GPUI_RIO_CHROME_W: i32 = 8;
const GPUI_RIO_CHROME_H: i32 = 30;

pub trait VsockChannel: Read + Write + Send + 'static {
    fn clone_channel(&self) -> std::io::Result<Box<dyn VsockChannel>>;
}

struct ActiveGuestSurface {
    rio_wid: u32,
    wctl_file: File,
}

pub struct WaybridgeHostOrchestrator {
    vsock_tx: Arc<Mutex<Box<dyn VsockChannel>>>,
    surfaces: Arc<Mutex<HashMap<u32, ActiveGuestSurface>>>,
    guest_written_snarf_ver: Arc<Mutex<u64>>,
}

impl WaybridgeHostOrchestrator {
    /// Starts the bidirectional `r9-waybridge` <-> GPUI `rio` `/dev/wsys` bridge inside `user/r9sl`.
    pub fn spawn(mut vsock_rx: Box<dyn VsockChannel>) -> std::io::Result<Self> {
        let vsock_tx = Arc::new(Mutex::new(vsock_rx.clone_channel()?));
        let surfaces = Arc::new(Mutex::new(HashMap::new()));
        let guest_written_snarf_ver = Arc::new(Mutex::new(0u64));

        // 1. `/dev/snarfversion` -> Linux Wayland `wl_data_device` watcher
        {
            let tx_c = Arc::clone(&vsock_tx);
            let origin_ver = Arc::clone(&guest_written_snarf_ver);
            let _ = thread::Builder::new()
                .name(String::from("r9sl-snarf-sync"))
                .spawn(move || {
                    let mut last_seen = read_host_snarf_version();
                    loop {
                        thread::sleep(Duration::from_millis(180));
                        let cur = read_host_snarf_version();
                        if cur > last_seen {
                            last_seen = cur;
                            if cur != *origin_ver.lock() {
                                if let Ok(text) = fs::read_to_string("/dev/snarf") {
                                    write_vsock_msg(
                                        &tx_c,
                                        &HostToGuest::ClipboardOffer {
                                            snarf_version: cur,
                                            text,
                                        },
                                    );
                                }
                            }
                        }
                    }
                });
        }

        // 2. Vsock RX frame loop (`GuestToHost`)
        {
            let tx_m = Arc::clone(&vsock_tx);
            let surf_m = Arc::clone(&surfaces);
            let snarf_m = Arc::clone(&guest_written_snarf_ver);

            let _ = thread::Builder::new()
                .name(String::from("r9sl-waybridge-rx"))
                .spawn(move || {
                    let mut hdr = [0u8; 8];
                    loop {
                        if vsock_rx.read_exact(&mut hdr).is_err() {
                            break;
                        }
                        if hdr[0..2] != WAYPROTO_MAGIC {
                            break;
                        }
                        let op = hdr[2];
                        let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
                        if len > MAX_WAYPROTO_PAYLOAD {
                            break;
                        }
                        let mut payload = vec![0u8; len];
                        if len > 0 && vsock_rx.read_exact(&mut payload).is_err() {
                            break;
                        }
                        if let Ok(gmsg) = decode_guest_msg(op, &payload) {
                            process_guest_frame(gmsg, &tx_m, &surf_m, &snarf_m);
                        }
                    }
                });
        }

        Ok(Self {
            vsock_tx,
            surfaces,
            guest_written_snarf_ver,
        })
    }

    pub fn exec_linux_app(&self, cmdline: &str) {
        write_vsock_msg(
            &self.vsock_tx,
            &HostToGuest::ExecApp {
                cmdline: cmdline.to_owned(),
            },
        );
    }
}

fn process_guest_frame(
    msg: GuestToHost,
    tx: &Arc<Mutex<Box<dyn VsockChannel>>>,
    surfaces: &Arc<Mutex<HashMap<u32, ActiveGuestSurface>>>,
    guest_snarf_ver: &Arc<Mutex<u64>>,
) {
    match msg {
        GuestToHost::SurfaceCreate {
            guest_sid,
            width,
            height,
            title,
        } => {
            let Ok((rio_wid, wctl_file)) = create_gpui_rio_window(width, height, &title) else {
                return;
            };
            write_vsock_msg(
                tx,
                &HostToGuest::Configure {
                    guest_sid,
                    width,
                    height,
                    activated: true,
                },
            );

            spawn_wsys_mouse_pump(rio_wid, guest_sid, Arc::clone(tx));
            spawn_wsys_cons_pump(rio_wid, guest_sid, Arc::clone(tx));

            surfaces
                .lock()
                .insert(guest_sid, ActiveGuestSurface { rio_wid, wctl_file });
        }
        GuestToHost::SurfaceTitle { guest_sid, title } => {
            let wid_opt = surfaces.lock().get(&guest_sid).map(|s| s.rio_wid);
            if let Some(rio_wid) = wid_opt {
                // Appending `"(Linux)"` triggers GPUI `rio`'s `is_linux_wayland` badge & surface-local coords!
                let label = format!("{title} (Linux)");
                let _ = fs::write(format!("/dev/wsys/{rio_wid}/label"), label.as_bytes());
            }
        }
        GuestToHost::SurfaceCommit {
            guest_sid,
            gpu_res_id,
            width,
            height,
            damage_xyxy,
        } => {
            if let Some(surf) = surfaces.lock().get_mut(&guest_sid) {
                let cmd = format!(
                    "bind-gpu {} {} {} {} {} {} {}\n",
                    gpu_res_id,
                    width,
                    height,
                    damage_xyxy.0,
                    damage_xyxy.1,
                    damage_xyxy.2,
                    damage_xyxy.3
                );
                let _ = surf.wctl_file.write_all(cmd.as_bytes());
            }
        }
        GuestToHost::SurfaceDestroy { guest_sid } => {
            if let Some(mut surf) = surfaces.lock().remove(&guest_sid) {
                let _ = surf.wctl_file.write_all(b"delete\n");
            }
        }
        GuestToHost::ClipboardSet { text } => {
            if fs::write("/dev/snarf", text.as_bytes()).is_ok() {
                *guest_snarf_ver.lock() = read_host_snarf_version();
            }
        }
    }
}

fn create_gpui_rio_window(width: u32, height: u32, title: &str) -> std::io::Result<(u32, File)> {
    let winid_str = fs::read_to_string("/dev/wsys/new/winid")?;
    let rio_wid: u32 = winid_str
        .trim()
        .parse()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid winid"))?;

    let label = if title.is_empty() {
        format!("Wayland #{rio_wid} (Linux)")
    } else {
        format!("{title} (Linux)")
    };
    let _ = fs::write(format!("/dev/wsys/{rio_wid}/label"), label.as_bytes());

    let mut wctl = OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!("/dev/wsys/{rio_wid}/wctl"))?;

    let outer_w = (width.max(160) as i32) + GPUI_RIO_CHROME_W;
    let outer_h = (height.max(120) as i32) + GPUI_RIO_CHROME_H;
    let cmd = format!("resize -dx {outer_w} -dy {outer_h}\n");
    let _ = wctl.write_all(cmd.as_bytes());

    Ok((rio_wid, wctl))
}

fn spawn_wsys_mouse_pump(
    rio_wid: u32,
    guest_sid: u32,
    tx: Arc<Mutex<Box<dyn VsockChannel>>>,
) {
    let _ = thread::Builder::new()
        .name(format!("r9sl-mouse-{rio_wid}"))
        .spawn(move || {
            let Ok(mut mfd) = File::open(format!("/dev/wsys/{rio_wid}/mouse")) else {
                return;
            };
            let mut buf = [0u8; 49];
            loop {
                let mut got = 0;
                while got < 49 {
                    match mfd.read(&mut buf[got..]) {
                        Ok(0) | Err(_) => {
                            write_vsock_msg(&tx, &HostToGuest::CloseRequest { guest_sid });
                            return;
                        }
                        Ok(n) => got += n,
                    }
                }

                if buf[0] == b'r' {
                    if let Some((w, h, active)) = query_inner_surface_size(rio_wid) {
                        write_vsock_msg(
                            &tx,
                            &HostToGuest::Configure {
                                guest_sid,
                                width: w,
                                height: h,
                                activated: active,
                            },
                        );
                    }
                } else if buf[0] == b'm' {
                    let x = parse_12b(&buf[1..13]).unwrap_or(0);
                    let y = parse_12b(&buf[13..25]).unwrap_or(0);
                    let buttons = parse_12b(&buf[25..37]).unwrap_or(0);
                    let msec = parse_12b(&buf[37..49]).unwrap_or(0).max(0) as u32;
                    write_vsock_msg(
                        &tx,
                        &HostToGuest::Pointer {
                            guest_sid,
                            x,
                            y,
                            buttons,
                            msec,
                        },
                    );
                }
            }
        });
}

fn spawn_wsys_cons_pump(
    rio_wid: u32,
    guest_sid: u32,
    tx: Arc<Mutex<Box<dyn VsockChannel>>>,
) {
    let _ = thread::Builder::new()
        .name(format!("r9sl-cons-{rio_wid}"))
        .spawn(move || {
            let mut _consctl = OpenOptions::new()
                .write(true)
                .open(format!("/dev/wsys/{rio_wid}/consctl"))
                .ok();
            if let Some(ref mut ctl) = _consctl {
                let _ = ctl.write_all(b"rawon");
            }

            let Ok(mut cons) = File::open(format!("/dev/wsys/{rio_wid}/cons")) else {
                return;
            };
            let mut utf8 = [0u8; 4];
            loop {
                if cons.read_exact(&mut utf8[..1]).is_err() {
                    break;
                }
                let w = if utf8[0] < 0x80 {
                    1
                } else if (utf8[0] & 0xE0) == 0xC0 {
                    2
                } else if (utf8[0] & 0xF0) == 0xE0 {
                    3
                } else {
                    4
                };
                if w > 1 && cons.read_exact(&mut utf8[1..w]).is_err() {
                    break;
                }
                let Some(rune) = core::str::from_utf8(&utf8[..w])
                    .ok()
                    .and_then(|s| s.chars().next())
                else {
                    continue;
                };

                let stroke = plan9_rune_to_evdev(rune);
                if stroke.ctrl {
                    send_key(&tx, guest_sid, EVKEY_LEFTCTRL, true, '\0');
                }
                if stroke.shift {
                    send_key(&tx, guest_sid, EVKEY_LEFTSHIFT, true, '\0');
                }
                send_key(&tx, guest_sid, stroke.code, true, rune);
                send_key(&tx, guest_sid, stroke.code, false, rune);
                if stroke.shift {
                    send_key(&tx, guest_sid, EVKEY_LEFTSHIFT, false, '\0');
                }
                if stroke.ctrl {
                    send_key(&tx, guest_sid, EVKEY_LEFTCTRL, false, '\0');
                }
            }
        });
}

fn send_key(
    tx: &Arc<Mutex<Box<dyn VsockChannel>>>,
    guest_sid: u32,
    evdev_code: u32,
    pressed: bool,
    utf8_rune: char,
) {
    write_vsock_msg(
        tx,
        &HostToGuest::Key {
            guest_sid,
            evdev_code,
            pressed,
            utf8_rune,
        },
    );
}

fn query_inner_surface_size(rio_wid: u32) -> Option<(u32, u32, bool)> {
    let line = fs::read_to_string(format!("/dev/wsys/{rio_wid}/wctl")).ok()?;
    let cols: Vec<&str> = line.split_whitespace().collect();
    if cols.len() < 6 {
        return None;
    }
    let x0: i32 = cols[0].parse().ok()?;
    let y0: i32 = cols[1].parse().ok()?;
    let x1: i32 = cols[2].parse().ok()?;
    let y1: i32 = cols[3].parse().ok()?;
    let active = cols[4] == "current";
    let w = (x1 - x0 - GPUI_RIO_CHROME_W).max(64) as u32;
    let h = (y1 - y0 - GPUI_RIO_CHROME_H).max(64) as u32;
    Some((w, h, active))
}

fn read_host_snarf_version() -> u64 {
    fs::read_to_string("/dev/snarfversion")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

fn parse_12b(slice: &[u8]) -> Option<i32> {
    core::str::from_utf8(slice).ok()?.trim().parse::<i32>().ok()
}

fn write_vsock_msg(tx: &Arc<Mutex<Box<dyn VsockChannel>>>, msg: &HostToGuest) {
    let raw = encode_host_msg(msg);
    let mut g = tx.lock();
    let _ = g.write_all(&raw);
    let _ = g.flush();
}
```

### 3.4 Guest `r9-waybridge` Wayland Proxy Daemon (`user/r9sl/guest/r9-waybridge/src/main.rs`)

Runs inside the unmodified Linux guest (`#V` `/dev/vm`), serving `WAYLAND_DISPLAY=wayland-0`, listening on `/dev/waybridge_ctl` (`echo exec firefox > /n/linux/dev/waybridge_ctl`), resolving committed VirtIO-GPU DMA-BUF handles into `gpu_res_id`, and translating `HostToGuest` packets into Smithay `xdg_shell` / `wl_seat` / `wl_data_device` events.

```rust
// user/r9sl/guest/r9-waybridge/src/main.rs (Linux Guest Daemon)
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use wayproto::{
    decode_host_msg, encode_guest_msg, GuestToHost, HostToGuest, MAX_WAYPROTO_PAYLOAD,
    WAYBRIDGE_VSOCK_PORT, WAYPROTO_MAGIC,
};

pub struct ToplevelEntry {
    pub guest_sid: u32,
    pub width: u32,
    pub height: u32,
    pub title: String,
    pub buttons_mask: i32,
}

pub struct WaybridgeSession<W: Write + Send + 'static> {
    vsock_tx: Arc<Mutex<W>>,
    pub toplevels: HashMap<u32, ToplevelEntry>,
    pub latest_host_clipboard: String,
    next_sid: u32,
}

impl<W: Write + Send + 'static> WaybridgeSession<W> {
    pub fn new(vsock_tx: Arc<Mutex<W>>) -> Self {
        Self {
            vsock_tx,
            toplevels: HashMap::new(),
            latest_host_clipboard: String::new(),
            next_sid: 1,
        }
    }

    pub fn on_toplevel_created(&mut self, title: String, width: u32, height: u32) -> u32 {
        let sid = self.next_sid;
        self.next_sid += 1;
        self.toplevels.insert(
            sid,
            ToplevelEntry {
                guest_sid: sid,
                width,
                height,
                title: title.clone(),
                buttons_mask: 0,
            },
        );
        self.send_to_host(GuestToHost::SurfaceCreate {
            guest_sid: sid,
            width,
            height,
            title,
        });
        sid
    }

    pub fn on_title_changed(&mut self, guest_sid: u32, title: String) {
        if let Some(tl) = self.toplevels.get_mut(&guest_sid) {
            tl.title = title.clone();
            self.send_to_host(GuestToHost::SurfaceTitle { guest_sid, title });
        }
    }

    pub fn on_dmabuf_commit(
        &mut self,
        guest_sid: u32,
        gpu_res_id: u32,
        width: u32,
        height: u32,
        damage_xyxy: (i32, i32, i32, i32),
    ) {
        self.send_to_host(GuestToHost::SurfaceCommit {
            guest_sid,
            gpu_res_id,
            width,
            height,
            damage_xyxy,
        });
    }

    pub fn on_toplevel_destroyed(&mut self, guest_sid: u32) {
        self.toplevels.remove(&guest_sid);
        self.send_to_host(GuestToHost::SurfaceDestroy { guest_sid });
    }

    pub fn on_guest_clipboard_copy(&mut self, text: String) {
        if text != self.latest_host_clipboard {
            self.send_to_host(GuestToHost::ClipboardSet { text });
        }
    }

    pub fn handle_host_packet(&mut self, pkt: HostToGuest) {
        match pkt {
            HostToGuest::Configure {
                guest_sid,
                width,
                height,
                activated: _,
            } => {
                if let Some(tl) = self.toplevels.get_mut(&guest_sid) {
                    tl.width = width;
                    tl.height = height;
                }
            }
            HostToGuest::Pointer {
                guest_sid,
                x: _,
                y: _,
                buttons,
                msec: _,
            } => {
                if let Some(tl) = self.toplevels.get_mut(&guest_sid) {
                    tl.buttons_mask = buttons;
                }
            }
            HostToGuest::Key { .. } => {}
            HostToGuest::CloseRequest { guest_sid } => {
                let _ = self.toplevels.get(&guest_sid);
            }
            HostToGuest::ClipboardOffer {
                snarf_version: _,
                text,
            } => {
                self.latest_host_clipboard = text;
            }
            HostToGuest::ExecApp { cmdline } => {
                launch_wayland_process(&cmdline);
            }
        }
    }

    fn send_to_host(&self, msg: GuestToHost) {
        let bytes = encode_guest_msg(&msg);
        if let Ok(mut tx) = self.vsock_tx.lock() {
            let _ = tx.write_all(&bytes);
            let _ = tx.flush();
        }
    }
}

pub fn spawn_waybridge_ctl_watcher() {
    thread::spawn(|| {
        let path = "/dev/waybridge_ctl";
        if !std::path::Path::new(path).exists() {
            let _ = fs::write(path, b"");
        }
        loop {
            if let Ok(file) = OpenOptions::new().read(true).open(path) {
                for line in BufReader::new(file).lines().map_while(Result::ok) {
                    if let Some(cmd) = line.trim().strip_prefix("exec ") {
                        launch_wayland_process(cmd);
                    }
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
    });
}

fn launch_wayland_process(cmdline: &str) {
    let clean = cmdline.trim();
    if clean.is_empty() {
        return;
    }
    let _ = Command::new("/bin/sh")
        .arg("-c")
        .arg(clean)
        .env("WAYLAND_DISPLAY", "wayland-0")
        .env("XDG_RUNTIME_DIR", "/run/waybridge")
        .env("GDK_BACKEND", "wayland")
        .env("QT_QPA_PLATFORM", "wayland")
        .env("MOZ_ENABLE_WAYLAND", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

pub fn pump_vsock_host_events<R: Read, W: Write + Send + 'static>(
    mut rx: R,
    session: Arc<Mutex<WaybridgeSession<W>>>,
) {
    let mut hdr = [0u8; 8];
    while rx.read_exact(&mut hdr).is_ok() {
        if hdr[0..2] != WAYPROTO_MAGIC {
            break;
        }
        let op = hdr[2];
        let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
        if len > MAX_WAYPROTO_PAYLOAD {
            break;
        }
        let mut body = vec![0u8; len];
        if len > 0 && rx.read_exact(&mut body).is_err() {
            break;
        }
        if let Ok(msg) = decode_host_msg(op, &body) {
            if let Ok(mut s) = session.lock() {
                s.handle_host_packet(msg);
            }
        }
    }
}

fn main() {
    let _ = fs::create_dir_all("/run/waybridge");
    let _ = WAYBRIDGE_VSOCK_PORT;
    spawn_waybridge_ctl_watcher();
    // Connects `AF_VSOCK` to `(VMADDR_CID_HOST = 2, WAYBRIDGE_VSOCK_PORT = 5909)` and enters
    // Smithay's Wayland display loop (`wayland-0`) backed by `/dev/dri/renderD128` Venus blobs.
}
```

---

## 4. Complete 5-Phase `r9-gpui` Architectural Suite Master Summary

Across all five standalone specifications, Plan r9 achieves a unified, memory-safe, hardware-accelerated desktop and distributed mesh application stack with zero POSIX `libc`/`epoll` leakage into the host OS:

| Phase | Standalone Plan File | Target Crates / Directories | Host `UNSAFE-AUDIT.md` Footprint | Architectural Milestone |
| :--- | :--- | :--- | :--- | :--- |
| **GPUI.0** | `r9-gpui-0-foundation-plan.md` | `sys/vendor/`, `r9-venus`, `r9-draw` | `parking_lot` semaphores (3), `r9-venus` `#G` + `segattach` (7), `r9-draw` `sys.rs` (4) | `libstd_r9` patches (`parking_lot_core` on `semacquire`/`semrelease`, 9P `notify`), `#G` Venus transport + `MappedBlob`, 49B `Mousectl` & UTF-8 `Keyboardctl`. |
| **GPUI.1** | `r9-gpui-1-platform-plan.md` | `sys/src/lib/r9-gpui/` | **0 `unsafe` blocks** (`#![forbid(unsafe_code)]`) | Full `gpui::Platform`, zero-`epoll` `R9Dispatcher`, pure-Rust `swash` OpenType shaper, `etagere` `#G` texture atlas, and 6 offline SPIR-V `Scene` pipelines. |
| **GPUI.2** | `r9-gpui-2-rio-plan.md` | `sys/src/cmd/rio/`, `ExternalVenusSurface` | 5 audited calls in `cmd/rio/src/pal.rs` | GPUI-powered `rio` desktop compositor, `/dev/wsys` + `/srv/rio` 9P2000 multiplexer, built-in `#\|` `rc` Hold-Mode terminals, and `< 0.2 ms` `#G` `ExternalVenusSurface` blits. |
| **GPUI.3** | `r9-gpui-3-acme-plan.md` | `sys/src/cmd/acme/` | 5 audited calls in `cmd/acme/src/pal.rs` | Multi-column `gpui-kit` `acme` IDE, 200K-line `ropey` + pure-Rust `syntect` editor, 3-button `Plan9ChordLayer`, `/mnt/acme` 9P2000 server, and `#\|` `rc` terminals. |
| **GPUI.4** | `r9-gpui-4-chat-r9sl-plan.md` | `sys/src/cmd/chat/`, `user/r9sl/` | 1 audited `rfork(RFNOLEGACY)` call in `cmd/chat/src/pal.rs`; **0** in `wayproto` & `waybridge_host` | `gpui-kit` Markdown `chat-rs` over `9P2000.aead` (`EXT_CAP_TOKEN` enclave isolation) + end-to-end `wayproto` `virtio-vsock` bridge for seamless `r9SL` Linux Wayland windows. |

---

## 5. `UNSAFE-AUDIT.md` Registration & Phase GPUI.4 Verification Exit Gates

### 5.1 `UNSAFE-AUDIT.md` Delta

Only a single 1-line `unsafe` FFI call exists across all Plan r9 host code added in Phase GPUI.4:

| File & Function | Target Syscall | Invariant Checked Prior to `unsafe` |
| :--- | :--- | :--- |
| `cmd/chat/src/pal.rs::harden_chat_security_domain` | `r9_rt::rfork(RFNOLEGACY)` | Pure constant integer flag (`1 << 15`), zero memory pointers; permanently bars `chat-rs` from traversing cleartext legacy 9P channels. |

* **`sys/src/cmd/chat/src/{main, model, mesh_stream, plumb_snarf, chat_view}.rs`:** `#![forbid(unsafe_code)]`.
* **`user/r9sl/wayproto/` & `user/r9sl/src/{keymap, waybridge_host}.rs`:** `#![forbid(unsafe_code)]`.

### 5.2 Automated Verification Gates (`xtask`, Nix QEMU & 12-Node `minimega`)

All host gates execute symmetrically on **`x86_64` (`q35`, `-smp 2`, `-device virtio-vga-gl`)** and **`aarch64` (`virt`, `-smp 2`, `-device virtio-gpu-gl-device`)**:

1. **Host Wire Codec, Escaping & `evdev` Keymap Unit Gate (`cargo test -p wayproto -p chat-rs`):**
   * Round-trip all 11 `GuestToHost` and `HostToGuest` `wayproto` frames (`SurfaceCreate`, `SurfaceCommit` with damage coordinates, `Configure`, `Pointer`, `Key`, `CloseRequest`, `ClipboardOffer`, `ExecApp`).
   * Verify `plan9_rune_to_evdev` across `Ctrl+C`/`Ctrl+V`, shifted punctuation, and Plan 9 Private Use Area keys (`\u{F001}..=\u{F800}`).
   * Verify multi-line fenced Markdown code blocks round-trip losslessly through `mesh_stream` `\n` escaping/unescaping.
2. **Cluster Test Suite 5.1 & `RFNOLEGACY` Containment Gate (`gpui4_chat_aead_privacy_gate` on `minimega` `term01`, `cpu02`, `term02`, `cpu05`):**
   * Launch GPUI `rio` + `chat-rs` on `term01` as `larry` (`groups = 0x0005`) and on `term02` as `moe` (`groups = 0x0003`).
   * Verify `larry` sends Markdown messages with fenced Rust code blocks to `#pair_ab` (`0x0004`) and `@curly` (`upas/send curly` / `/mail/box/curly/dm/larry`); `curly` (`cpu02`) receives and renders formatted `TextView::markdown` cards; `moe` receives `Eperm` (`🔒 #pair_ab` + red capability denial banner); `eve` (`cpu05`) captures only authenticated ChaCha20-BLAKE3 ciphertext on VLAN 20.
   * Verify attempting to open `/n/linux/...` from inside `chat-rs` fails immediately with `Eperm` due to `rfork(RFNOLEGACY)`.
3. **Capstone Unified GPUI Desktop Gate (`gpui4_unified_rio_acme_chat_r9sl_gate` on `term01`):**
   * Inside GPUI `rio` on `term01`, run GPUI `acme`, GPUI `chat-rs`, and `r9sl-boot` + `lxapp weston-simple-egl` (and `lxapp firefox`).
   * Drag and Button-3 sweep-resize the Linux Wayland window over `acme` and `chat-rs`; assert `'r'` resize dispatches `HostToGuest::Configure` (`outer - (8, 30)` chrome inset) and `ExternalVenusSurface` composites at 60+ FPS (`< 0.2 ms` host VRAM blit).
   * Perform a 3-way `/dev/snarf` round-trip: `1+2` chord cut in `acme` -> `Ctrl+V` paste in the Linux Wayland window -> `Ctrl+C` copy in Linux -> click `Paste (/dev/snarf)` in `chat-rs` and transmit over `9P2000.aead`—confirming `/dev/snarfversion` increments monotonically with zero echo loops.

---

*Specification authored for Plan r9 Architecture Series — Phase GPUI.4 (Part 5 of 5). Completes the 5-file `r9-gpui` (`GPUI` + `gpui-kit` + `#G` VirtIO-GPU Venus) Architectural Plan.*