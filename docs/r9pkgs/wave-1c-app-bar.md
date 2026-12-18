# Wave 1 (`R1C`): `bar` — 9front-Style Desktop Status Bar (`examples/bar/`)

* **Worktree / Branch:** `../wt-pkg-bar` / `feat/app-bar` (from `main`)
* **Exclusive Scope:** `sys/src/libstd_r9/examples/bar/**` (brand-new standalone crate)
* **Parallelism:** Runs 100% in parallel with `R1A`, `R1B`, `R1D`–`R1F`, `docs/storage-root/`, and Venus GL bringup.

## Hard Rules
- Create ONLY files under `sys/src/libstd_r9/examples/bar/`.
- `#![forbid(unsafe_code)]`. Zero `unsafe`.
- Follow the exact standalone crate structure of `sys/src/libstd_r9/examples/wheelstrip/Cargo.toml` (using `r9-draw` for `Display`/`FsDrawTransport`/`Mousectl`/`Keyboardctl`).
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~20k Tokens)
1. `sys/src/libstd_r9/examples/wheelstrip/Cargo.toml` & `src/main.rs`
2. `sys/src/lib/r9-draw/src/{display,input}.rs` (public `Display`, `Mousectl`, `Keyboardctl`)
3. `port/src/devcons.rs` (format of `#c/sysstat`, `#c/swap`, `#c/time`, `#c/sysname`)

---

## Specification (`bar [-b] [-p <pos>] [-d <fmt>] [-s <sep>] [-w <width>]`)
* **Placement (`-p`):** `tl`, `tr`, `bl`, `br`, `t`, `b` (default `br` — bottom-right, or `-b` bottom full-width bar; writes `resize -r ...` to `/dev/wctl` when running inside `rio`).
* **Data sources (all pure safe reads, graceful fallback if a file is absent):**
  - Local date/time from `#c/time` / `SystemTime::now()`
  - Sysname from `#c/sysname`
  - CPU load % from `/dev/sysstat` delta + RAM/swap % from `/dev/swap`
  - Optional trailing status lines read non-blockingly from `stdin` (9front `bar` idiom: `some_script | bar` appends custom text to the bar!)
* **Interaction:**
  - Refreshes every 1 s (or immediately when stdin produces a new line).
  - Resize-safe (`display.reattach_winname()`), clean exit on `q` / Del / button-3 `exit`.
  - Pure testable core (`bar::StatusModel`, `bar::format_line`, `bar::render_bar`) separated from the live `r9-draw` event loop so host tests verify formatting, placement geometry, and rendering deterministically!

---

## RED-First Tests & Verification
Write host tests covering CLI parsing, `sysstat`/`swap` formatting, stdin custom-text override, placement rectangles (`tl`/`tr`/`bl`/`br`/`t`/`b`), and RGBA rendering.
Run TWICE consecutively:
```sh
cargo test --manifest-path sys/src/libstd_r9/examples/bar/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/bar/Cargo.toml
cargo xtask std --arch aarch64 --program bar
cargo xtask std --arch x86-64 --program bar
```
Commit cleanly on `feat/app-bar`.
