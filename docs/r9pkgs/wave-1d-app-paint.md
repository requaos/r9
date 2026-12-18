# Wave 1 (`R1D`): `paint` — Interactive `r9-draw` Bitmap Painter (`examples/paint/`)

* **Worktree / Branch:** `../wt-pkg-paint` / `feat/app-paint` (from `main`)
* **Exclusive Scope:** `sys/src/libstd_r9/examples/paint/**` (brand-new standalone crate)
* **Parallelism:** Runs 100% in parallel with `R1A`–`R1C`, `R1E`, `R1F`, `docs/storage-root/`, and Venus GL bringup.

## Hard Rules
- Create ONLY files under `sys/src/libstd_r9/examples/paint/`.
- `#![forbid(unsafe_code)]`. Zero `unsafe`.
- Separate the pure canvas/tool/undo/codec engine (`src/canvas.rs`, `src/codec.rs`) from the live `r9-draw` UI loop (`src/main.rs`) so all drawing operations, flood-fill, undo/redo, and file I/O are 100% host-tested.
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~20k Tokens)
1. `sys/src/libstd_r9/examples/wheelstrip/Cargo.toml`
2. `sys/src/lib/r9-draw/src/{display,input,menu}.rs`
3. `sys/src/libstd_r9/examples/guitools/src/jpgtools.rs` (lines 480-570, `r9-draw` mouse + button-3 menu pattern)

---

## Specification (`paint [-w <W>] [-h <H>] [file]`)
* **Canvas & Tools (`src/canvas.rs`):**
  - RGBA canvas (default `640×480` or loaded from `[file]`, zoom `1×..16×`, pan via button-2 drag).
  - Drawing tools: freehand brush (Bresenham stroke with configurable radius `1..32`), line, rectangle, circle, bounded scanline flood-fill, eyedropper, eraser.
  - Bounded undo/redo stack (e.g., 32 snapshots or dirty-tile deltas).
  - Built-in classic Plan 9 16-color palette bar at the bottom/top of the window.
* **File I/O (`src/codec.rs`):**
  - Load and save PPM (`P6`) and PNG (via `image` crate or pure-Rust codec matching `guitools` Cargo.toml).
* **Live `rio` Event Loop (`src/main.rs`):**
  - Button 1 draws with current tool & color (or picks color when clicking palette swatch).
  - Button 2 pans / zooms.
  - Button 3 opens `r9_draw::menu::Menu` (`brush`, `line`, `rect`, `fill`, `size +`, `size -`, `undo`, `redo`, `clear`, `save`, `exit`).
  - Keyboard shortcuts (`u` undo, `r` redo, `c` clear, `s` save, `+`/`-` zoom, `q` quit).

---

## RED-First Tests & Verification
Write host tests covering brush stroke rasterization, line/rect/circle, flood-fill (including boundary clamping & same-color no-op), undo/redo roundtrip, palette hit-testing, and PPM/PNG save+reload byte equality.
Run TWICE consecutively:
```sh
cargo test --manifest-path sys/src/libstd_r9/examples/paint/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/paint/Cargo.toml
cargo xtask std --arch aarch64 --program paint
cargo xtask std --arch x86-64 --program paint
```
Commit cleanly on `feat/app-paint`.
