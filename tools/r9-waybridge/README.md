# r9-waybridge

A standalone, pure-Rust Wayland proxy compositor for the r9SL Linux guest. It
intercepts `wl_surface` / `xdg_toplevel` commits and maps each Linux top-level
onto a native Plan r9 `rio` window through `/dev/wsys` and `/dev/draw`.

* `#![forbid(unsafe_code)]` — no `unsafe`, no C `libwayland`.
* Zero external crates. The Wayland wire format, `wctl` verbs, `r9-draw`
  opcodes, and 49-byte mouse records are encoded directly.
* A deterministic `MockRioHost` makes every host-side command and event
  testable without a running `rio`.

## Layout

```
tools/r9-waybridge/
├── src/wl_wire.rs     # bounds-checked Wayland framing + core interfaces
├── src/rio_bridge.rs  # xdg_toplevel <-> rio translator, Fs/Mock hosts
├── src/keymap.rs      # Plan 9 rune -> Linux evdev
├── src/main.rs        # Unix-socket proxy daemon
└── tests/             # wire, handshake, and host-event round trips
```

## Window mapping

The first committed `xdg_toplevel` buffer allocates a window. Geometry and
title use the exact verbs parsed by `sys/src/libstd_r9/examples/rio/src/wctl.rs`:

```text
label Firefox (Linux)
resize -dx 208 -dy 180
bind-gpu 2051 200 150
```

`resize` takes the *outer* rectangle, so the bridge adds rio's 8 px horizontal
and 30 px vertical chrome (`BORDER_PX = 4`, `TITLEBAR_PX = 22`). `bind-gpu`
takes exactly three arguments, matching the ground-truth parser. An empty
attach emits `hide`; a later commit emits `unhide`; destroying the top-level
emits `delete`.

Software `wl_shm` buffers are uploaded with raw `r9-draw` opcodes:

1. `b` — allocate an off-screen image (`RGBA32`, `0x4444`).
2. `y` — load the tightly packed ARGB/XRGB pixels.
3. `d` — draw the image into the window's content rectangle.
4. `v` — flush.

`XRGB8888` alpha bytes are forced to `0xff`. A buffer registered as a Venus
DMA-BUF (`Waybridge::register_gpu_buffer`) uses `bind-gpu` instead of pixels.
The FD-bearing side of `wl_shm_pool` is deliberately behind
`Waybridge::set_shm_pool_data`; a transport that receives `SCM_RIGHTS`
descriptors installs the mapped bytes through that seam.

## Host events

`RioHost::poll_events` yields `Resize`, `Focus`, `Close`, `Mouse`, `Key`, and
`Snarf`. The bridge turns them into:

| rio event | Wayland event(s) |
| --- | --- |
| resize | `xdg_toplevel.configure` + `xdg_surface.configure` |
| focus | configure with/without `ACTIVATED`; `wl_keyboard.enter`/`leave` |
| close | `xdg_toplevel.close` |
| 49-byte mouse record | `wl_pointer.enter/motion/button/axis/frame` |
| UTF-8 cons rune | `wl_keyboard.key` (+ Shift/Ctrl and modifiers) |
| `/dev/snarf` | `wl_data_device.data_offer` + `wl_data_offer.offer` + `selection` |

`FsRioHost` spawns readers for `/n/r9/dev/wsys/<id>/mouse` and `cons`, parses
raw UTF-8 runes, and watches `/dev/snarf`. `MockRioHost` records exact `wctl`
lines, draw bytes, snarf writes, and accepts injected events.

## Run

```sh
cargo build --release
WAYLAND_DISPLAY=wayland-0 XDG_RUNTIME_DIR=/run/user/1000 \
  ./target/release/r9-waybridge --wsys-root /n/r9/dev
```

`--socket <path>` overrides `$WAYLAND_DISPLAY`; `--once` serves one client and
exits. The socket is created `0600` and a stale socket is replaced.

## Verify

```sh
cargo test
cargo clippy --all-targets
```
