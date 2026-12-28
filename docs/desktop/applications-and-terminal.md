# Desktop applications and r9term

> **Status:** Current implementation; verification boundaries noted below.
> **Verified against:** 2026-12-28 canonical source check.
> **Scope:** Native graphical libraries and applications, virtual desktops, the macOS/Linux and Android r9term clients, and related file-oriented audio. Rio configuration and ornament rendering are covered by [Rio appearance and window ornamentation](rio-appearance.md).

Native programs live under `sys/src/libstd_r9/examples/`; there is no current `sys/src/cmd/` tree. The implementation uses the repository's own GPUI-shaped `r9-gpui` crate rather than an upstream GPUI/`gpui-kit` application stack. Older design notes remain useful rationale, but they are not evidence for unimplemented rich widgets, remote-streaming protocols, or hardware results.

## Rendering and window stack

| Component | Current implementation |
|---|---|
| [`r9-draw`](../../sys/src/lib/r9-draw/) | Safe Rust bindings for Plan 9 `draw(3)` and `libframe`: little-endian `/dev/draw` operations, images and fonts, frames, menus, scrolling, and 49-byte mouse/UTF-8 keyboard input. Filesystem and in-memory transports share the same protocol implementation. |
| [`r9-venus`](../../sys/src/lib/r9-venus/) | Userland `#G` VirtIO-GPU Venus capset-4 transport: contexts, command buffers, blobs, fences, wire replies, mapped staging blobs, and migration replay records. The real backend uses `/dev/gpu/{clone,<ctx>/{ctl,cmd,blob,fence}}`; tests can inject an in-memory transport. |
| [`r9-gpui`](../../sys/src/lib/r9-gpui/) | GPUI-shaped scenes, geometry and input, shared glyph atlases, `R9Platform`, `/dev/wsys` windows, `R9Window`, software rendering, Venus presentation, and native V3D/Mali presenters. A missing or failing GPU path falls back to software and retries the same scene. |
| [`rio`](../../sys/src/libstd_r9/examples/rio/) | Native window manager and synthetic window filesystem. It owns desktop composition, per-window input/control files, snarf, virtual desktops, and full-scene presentation. |

`R9Platform::new` connects through `/dev/draw` and `/dev/wsys` without requiring a GPU factory. Callers with a Venus context can inject `VenusWindowFactory`; `R9Window` then publishes a rendered Venus resource with `bind-gpu`. Native V3D/Mali presentation identifiers stay in their own namespaces. All scheduled native rio frames follow the [Layout → Prepaint → Paint contract](rio-appearance.md#full-scene-composition).

## Native applications

### Acme

[`acme`](../../sys/src/libstd_r9/examples/acme/) is a safe-Rust programmer's editor and rio client, not merely a scene mock. Its current implementation includes:

- row, column, tag, and pane layout with rune buffers, addresses, regular expressions, selections, scrolling, and dirty state;
- Plan 9 mouse behavior: Button 1 selects, Button 2 executes, Button 3 looks/plumbs, Button 1+2 cuts, and Button 1+3 pastes;
- built-in commands and external command execution, plumber integration, snarf, and shared desktop theme/font watching;
- an `AcmeGpuiView` that builds an `r9-gpui::Scene` and presents it through `R9Window`, with software fallback;
- a 9P2000 `/mnt/acme` filesystem served over an internal pipe that commands started by acme mount, exposing document control, body, tag, address, event, and related files.

Run `acme [file ...]` inside rio; `-f <font>` pins a drawing face instead of following theme font changes. The host-only executable deliberately reports that acme requires an r9 rio window. Host tests exercise the model, addresses, layout, plumbing, 9P filesystem, chords, and scene construction without claiming a booted desktop.

The historical `gpui-kit`/`ropey`/`syntect` design is not the current production description: the present editor uses its own model and GPUI scene view.

### vdbar, `bar`, and vdesk

The name **vdbar** appears in desktop configuration and in rio's GPUI compositor. The standalone virtual-desktop pager executable is currently named **`bar`**, implemented in [`examples/bar`](../../sys/src/libstd_r9/examples/bar/). It uses `r9-draw`, marks itself sticky, and renders miniature desktop tiles containing window outlines only—not window contents or CPU/RAM/clock statistics.

`bar` reads:

- `/dev/wsys/vdesk` for slot identity, kind, active marker, window count, target, and label;
- `/dev/wsys/vdeskmap` for screen and window-outline geometry;
- `/dev/wsys/vdeskevent` for change wakeups, with adaptive polling if the event file is unavailable.

It discovers local `/srv/rio.*` exports and peer exports under `/n/dom/<peer>/srv/rio.*`, follows the shared desktop palette, and writes focus/create/mount/remove commands back to `vdesk`. Useful invocations are:

```rc
bar --once                 # print the current model without entering the UI loop
bar -p br -w 280           # bottom-right pager, 280 pixels wide
bar -b                     # bottom placement
```

The [`VdeskManager`](../../sys/src/libstd_r9/examples/rio/src/vdesk.rs) inside rio owns at most 64 slots. Local slots retain independent window Z-order and focus. Sticky windows remain visible across desktops, `nofocus` prevents focus theft, and top/bottom struts reserve at most 128 px from the work area. Per-window `wctl` also accepts `vdesk <id>` to move a window between local slots.

`/dev/wsys/vdesk` accepts newline-delimited commands:

| Command | Effect |
|---|---|
| `focus <id>`, `focus next`, `focus prev` | Select a slot or cycle in visual order. |
| `new local <label>`, `newfocus local <label>` | Create a local slot, optionally focusing it. |
| `mount <absolute-path> <label>` | Register a remote endpoint and request a remote-mount effect. |
| `reconnect <id>`, `unmount <id>` | Request remote reconnection or teardown. |
| `close <id>` | Close a local slot and preserve its windows on another local slot; the last local slot cannot be closed. |
| `rename <id> <label>`, `swap <a> <b>` | Rename or reorder slots. |

**Remote-boundary caveat:** remote slot records and `VdeskEffect` values exist, but the current tree does not contain the designed production `remote_rio` frame/input streaming implementation. `r9term-draw` has an RRI1 input-record formatter, but no production vdesk path connects it to remote scanout streaming. `exportRemoteRio` currently emits a `beacon.rio` unit, not a remote renderer. Do not infer working zero-copy remote rio projection from `mount`, that option, or earlier remote-rendering design notes. The standalone pager's discovery and the registry/control plane are implemented; end-to-end remote scanout streaming is not established here.

`services.desktop.vdbar.*` supplies launch metadata and workspace count. It is distinct from `services.desktop.bar.*`; neither option should be used as evidence for the unimplemented remote-streaming path.

### chat-rs

[`chat-rs`](../../sys/src/libstd_r9/examples/chat-rs/) contains both a 9P chat server and a transport-agnostic client/workspace model.

- `chat-rs --serve` runs the shared `r9-9p` server on standard input/output and exports `/mnt/chat/{ctl,<room>/{ctl,log,post,members}}`.
- Room visibility and posting are checked through compiled canonical `R9RBAC\0\0` policies on walks and opens. Rooms have membership and public/private modes; denied callers do not receive transcript bytes.
- The default client negotiates `9P2000` with an in-process loopback server. It supports room listing/selection, transcript refresh, posting, and an interactive stdin command loop. Host tests also cover the server's extended `9P2000.aead-local` compound/stream behavior; that local dialect is not itself an authenticated network session.
- `--user`, `--room`, and `--send` select identity and an initial post. `--gui` opens an `R9Platform` window on a separate thread and redraws its scene on shared-theme changes; `--headless` disables that window.

The current binary does **not** itself dial an authenticated mesh chat service, and its GUI thread is not the rich interactive `gpui-kit` Markdown client described by earlier design notes. A mounted or proxied 9P transport can carry the server, but `9P2000.aead`, `RFNOLEGACY` hardening, and cross-node privacy must be demonstrated by the surrounding deployment rather than assumed from the chat crate description.

### guitools

[`guitools`](../../sys/src/libstd_r9/examples/guitools/) is one safe-Rust multicall binary over `r9-draw` and `r9-9p`. It currently registers 39 tool names covering:

| Group | Examples |
|---|---|
| Image codecs and conversion | `png`, `jpg`, `gif`, `bmp`, `ico`, `ppm`, `tga`, `topng`, `togif`, `resample`, `crop` |
| Viewers and documents | `page`, `gview`, `lens`, `getmap`, `map` |
| Desktop accessories | `clock`, `colors`, `faces`, `screenlock`, `stats`, `winwatch`, `tweak` |
| Terminal and remote display | `vt`, `vncs`, `vncv` (RFB 3.8) |
| Graphs and other tools | `graph`, `plot`, `scat`, `astro`, `abaco`, `awd` |

Use `guitools -l` for the authoritative list. Invoke either `guitools <tool> ...` or a link named for the tool, such as `page` or `vt`; image staging also recognizes `h`-prefixed aliases such as `hpage` and `hvt`. The `vt` module provides the shared terminal grid used by graphical terminal workflows, including indexed and true-color SGR handling.

## r9term desktop and mobile

r9term is a host-side drawterm: remote r9 applications use a synthetic terminal filesystem while the local client owns presentation and platform input. It is separate from native rio's in-guest compositor.

| Crate / frontend | Role |
|---|---|
| [`r9term-desktop`](../../tools/r9term/crates/r9term-desktop/) | Native macOS/Linux `winit` window and safe `wgpu` Metal/Vulkan swapchain, local demo, remote sessions, enrollment profiles, clipboard, keyboard, mouse chords, and resize handling. |
| [`r9term-android-ffi`](../../tools/r9term/crates/r9term-android-ffi/) | JNI session and platform bridge, `ANativeWindow` presentation with Vulkan primary and OpenGL ES fallback, QR decoding, Android audio, and Storage Access Framework file descriptors. |
| [`r9term-proto`](../../tools/r9term/crates/r9term-proto/) | Pure protocol core for canonical enrollment (`R9ENROL\0`, `R9QR\0`, `r9enroll://`), the `r9mesh\0\0` r9cpu bootstrap with canonical Noise/grant framing, sealed multi-lane `9P2000.aead` framing, compound messages, and generation cutover. |
| [`r9term-draw`](../../tools/r9term/crates/r9term-draw/) | `/dev/draw` interpreter, software raster/images, atlas support, and the touch/stylus/mouse-to-Plan-9 chord machine, including 49-byte mouse and compact 20-byte RRI1 input encoders. |
| [`r9term-vfs`](../../tools/r9term/crates/r9term-vfs/) | Synthetic `/mnt/term` 9P server and generation-1 reverse-session loop for draw, input, snarf, audio, Android devices, and SAF storage. |

### Desktop client

With no arguments, `r9term-desktop` opens its local demo. Remote mode defaults to TCP port 17010 and remote command `rio`. It has two canonical login paths:

1. a protected Factotum profile: `--profile <name>` with the default `/mnt/factotum/rpc` or an absolute `--factotum-rpc <path>`;
2. a saved canonical enrolled profile: `--enrolled-profile <name>` or `connect --name <profile>`.

The static pinned mode and profile-specific compatibility flags are removed; unknown flags fail closed. Desktop input maps physical left/middle/right to B1/B2/B3, Option+Left to B2, Command+Left to B3, and Option+Command+Left to B2|B3. Command+V pastes into `/dev/cons` and `/dev/kbd`; resize records and wheel pulses use the same synthetic input queues as Android.

Guided offline enrollment and later reconnection use:

```sh
r9term-desktop enroll --name my-mac [--user glenda] [--domain lab.r9] \
  [--bundle path] [--qr-file path] [--sas 123456] [--epoch N] [--no-connect]
r9term-desktop connect --name my-mac
# Equivalent to connect:
r9term-desktop --enrolled-profile my-mac
```

Enrollment prints the locally generated client X25519 public key, accepts a canonical offline `R9ENROL\0` file plus its `r9enroll://` verification QR (pasted interactively, read as a QR file, or raw `R9QR\0` bytes), verifies the file commitment, trust anchor, both credential chains, domain, and six-digit SAS, and then saves the profile. Online ticket enrollment is refused by the desktop client; use the offline file and verification QR. The client secret never leaves the profile, and a reconnect or repeat save does not rotate it. Profile directories are private `0700` with `0600` files written atomically: `client.key`, an `enrollment` text file with canonical fields (`domain`, `user`, `endpoint`, `root_kid`, `root_issuer`, `root_ed25519_pub`, `observed_epoch`, `user_cred`, `gateway_cred`, `psk`, `server_pub`), and binary `R9CRED\0\0` credential companions named by lowercase hex digest. Profiles carrying old version or certificate fields are rejected without migration; debug and error paths redact secrets. See the [desktop client guide](../../tools/r9term/crates/r9term-desktop/README.md) and [release packaging notes](../releases.md#r9term).

### Android client

The Android app combines Jetpack Compose controls, a `SurfaceView`, and the shared Rust crates. It provides:

- canonical QR enrollment (`EnrollmentCoordinator`) for online ticket or offline file invitations: online tickets POST the 80-byte claim request to the QR endpoint and verify the returned `R9ENROL\0` bundle, while offline files verify against the scanned `R9QR\0` kind-2 QR; both check SAS, domain, and pinned root fields before saving;
- Android Keystore wrapping of each domain X25519 key with a non-exportable AES-256-GCM key and the domain as associated data, with canonical profile fields in `SharedPreferences` and exact `R9CRED\0\0` credentials stored in app-private files named by digest;
- a managed-profile connection flow through restrictions `r9_endpoint`, `r9_domain`, `r9_profile`, and `r9_factotum_rpc`, using the same protected Factotum profile and sealed terminal as desktop;
- touch, stylus, mouse, wheel, IME, and accessory-bar input, including B1 hold, B2 Exec/Cut, B3 Look/Paste, snarf, scrolling, and special keys;
- `/mnt/term/dev/{draw,mouse,cons,consctl,kbd,snarf,audio,audioctl}` and `/mnt/term/android/{storage,sensors,camera,notify,intent}` through the platform host;
- a bounded S16LE 48 kHz stereo queue to Android `AudioTrack`.

The QR screen prompts `Scan an r9enroll:// invitation`. Old profile layouts and old invitation errors are rejected without migration. Offline client profiles carry no independently published CRL snapshot; they verify canonical chain signatures, validity, key bindings, and principal bindings locally, while the live server session enforces current revocation. The [Android build guide](../../tools/r9term/android-app/README.md) documents the pinned Nix SDK/NDK/Rust environment and Gradle/cargo-ndk commands. Building an APK is not physical-device evidence, and no physical-device provisioning run is claimed here.

### Bootstrap and reverse terminal protocol

The following is the **current code path**, not a proposed flow. Host tests exercise these exchanges and their failure cases; the diagram does not claim a physical Android or desktop run.

```mermaid
sequenceDiagram
    participant T as r9term client
    participant C as cpusrv / CPU node
    participant R as Remote rio and applications
    T->>C: r9mesh\0\0 raw hello and canonical Noise Msg1 with R9CRED\0\0
    C-->>T: Canonical Noise Msg2 with R9GRANT\0 grant
    Note over T,C: Gateway key, chain, epoch, grant, and effective groups fail closed
    T->>C: Sealed Tattach(/mnt/cpu) with EXT_CAP_TOKEN
    T->>C: Sealed Tcompound clone, reverse-aead cmd=rio
    C->>R: Start the requested remote session
    C-->>T: OK R9CPU1 clone grant and reverse-session parameters
    Note over T,C: Cut over to generation 1 with fresh lane keys
    loop Reverse /mnt/term session
        C->>T: Sealed 9P T-messages for terminal devices
        T-->>C: Sealed R-messages
        T->>T: Interpret draw writes and supply local input, snarf, audio, and platform files
    end
```

After the raw `r9mesh\0\0` bootstrap carries the canonical Noise exchange (Msg1 with the client's exact `R9CRED\0\0`, Msg2 with the `R9GRANT\0` grant), the sealed `/mnt/cpu` attach and one-RTT compound clone establish the remote command. Generation 1 reverses the file-service direction: `cpusrv` sends T-messages to the client's `/mnt/term` server. The stream mux prefixes a lane byte to each sealed packet. Its authenticated envelope has a 28-byte header, a 16-byte keyed-BLAKE3 Header MAC, ChaCha20 ciphertext, and a 32-byte Payload MAC when a body is present. Generation cutover rederives lane keys and zeroizes generation-zero key material; malformed frames, replay/out-of-order sequences, bad capabilities, and authentication failures close rather than downgrade.

## Related network audio

[`audiomux`](../../sys/src/libstd_r9/examples/audiomux/) is the native file-oriented audio companion to these applications. It implements the 64-byte `AudioStatRecord` codec, bounded PCM rings, lead-delay planning, PI drift compensation, Hermite resampling, multi-endpoint sessions, mixing, and a 9P `/dev/audio*` server.

```rc
audiomux serve               # 9P2000 server on stdin/stdout
audiomux sim                 # deterministic synchronization simulation
audiomux stat path=/dev/audiostat
audiomux play /n/audio/node  < input.raw
```

The [network audio specification](../r9-network-audio.md) explains the intended `#A`, discovery, namespace, and synchronization architecture. Current host code and simulations do not establish synchronized playback on physical DACs. Android's `/mnt/term/dev/audio` sink is a separate local platform output path, not evidence for multi-endpoint phase alignment.

## Verification boundaries and reproduction

No test suite was rerun solely for this documentation page. The table records implementation and existing evidence without promoting host tests to guest or hardware success.

| Area | Current host evidence | QEMU / composed boundary | Physical boundary |
|---|---|---|---|
| GPUI/draw/Venus and native full scene | Unit, integration, in-memory transport, packet, mock, and full-frame oracle suites; see the [full-scene ledger](../rio-gpui-full-scene/VERIFICATION.md) | aarch64 `virt` 2D full-frame evidence is recorded; q35 needs an x86_64-linux venue; this is not Venus pixel evidence | V3D/Venus/VOP2/Mali display evidence pending; Mali production presentation fail-closed |
| Acme, bar/vdesk, chat-rs, guitools | Crate-local model, protocol, input, filesystem, and scene tests | No current per-application booted-desktop claim is made here | No current per-application physical claim is made here |
| r9term desktop/protocol | Host suites in `tools/r9term` cover protocol/enrollment, desktop profiles, enrolled sessions, and Android FFI, with `cpusrv` end-to-end and stored enrolled-profile responder tests; not rerun here. The opt-in `gates/mesh/is4-clients.sh` runs the desktop and Android Rust clients against a loopback service | Guest/QEMU rows remain pending until explicitly run; see [installer acceptance](../installer/acceptance.md) | No recorded macOS/Linux enrolled-client or Android physical-device run; Raspberry Pi bare-metal acceptance remains hardware-pending |
| Network audio | Codec, ring, mixer, resampler, PI-controller, VFS, and deterministic simulation tests | No synchronized multi-node QEMU result claimed here | No physical multi-DAC synchronization result claimed here |

Useful host checks from the repository root are:

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/acme/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/bar/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/chat-rs/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/guitools/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/audiomux/Cargo.toml
cargo test --manifest-path tools/r9term/Cargo.toml --workspace
cargo test --manifest-path sys/src/libstd_r9/examples/cpusrv/Cargo.toml e2e::
```

For native r9 binaries, use `cargo xtask std --arch <arch> --program <name>` and then a named guest scenario. A successful host build or test is not a substitute for that guest run, and neither is a substitute for physical display, audio, or mobile-device evidence.
