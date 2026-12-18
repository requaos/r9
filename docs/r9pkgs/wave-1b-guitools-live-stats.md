# Wave 1 (`R1B`): Live `rio` GUI Promotion in `guitools` (`stats`, `winwatch`, `lens`, `page`, `vt`)

* **Worktree / Branch:** `../wt-pkg-stats` / `feat/guitools-live-gui` (from `main`)
* **Exclusive Scope:** `sys/src/libstd_r9/examples/guitools/**`
* **Parallelism:** Runs 100% in parallel with `R1A`, `R1C`–`R1F`, `docs/storage-root/`, and Venus GL bringup.

## Hard Rules
- Edit ONLY files inside `sys/src/libstd_r9/examples/guitools/`.
- `#![forbid(unsafe_code)]`. Zero `unsafe`.
- Preserve ALL existing offline CLI (`-o out.ppm` and piped stdin) behavior and existing unit tests (`cargo test --manifest-path sys/src/libstd_r9/examples/guitools/Cargo.toml`) 100% green!
- When `should_run_windowed(args)` is true (no `-o` flag AND `/dev/winname` exists inside `rio`), launch the real live interactive `r9-draw` window!
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~35k Tokens)
1. `sys/src/libstd_r9/examples/guitools/src/tools.rs` (`stats_tool`, `winwatch_tool`, `lens_tool`, `page_tool`, `vt_tool`, `should_run_windowed`, `run_win_gui`)
2. `sys/src/libstd_r9/examples/guitools/src/viewers.rs` (`SysStat`, `SwapStat`, `stats_image`, `WinWatch`, `Lens`, `PageViewer`)
3. `sys/src/libstd_r9/examples/guitools/src/jpgtools.rs` (button-3 `r9_draw::menu::Menu` + resize `reattach_winname` pattern)
4. `port/src/devcons.rs` (read ONLY the `#c/sysstat` and `#c/swap` output formats so `SysStat::parse` & `SwapStat::parse` match the real `r9` kernel output byte-for-byte!)

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: Live Plan 9 `stats(8)` Window (`stats_tool` + `viewers.rs`)
1. Verify `SysStat::parse` and `SwapStat::parse` parse the exact live output of `r9`'s `/dev/sysstat` and `/dev/swap` (plus `#I/ether0/stats` if present), computing **deltas between consecutive 1 s samples** (not cumulative totals!).
2. Support classic Plan 9 `stats` flags:
   - `-l` (load / CPU busy), `-m` (memory/swap), `-e` (ether/net), `-s` (syscalls), `-i` (interrupts), `-c` (context switches), `-f` (faults), `-w` (swap), `-8` (default `-lm`), `-S <scale>`, `-T <secs>`.
3. Maintain a scrolling ring history buffer per enabled metric (scaled dynamically to window width/height with crisp Plan 9 labeled strip-charts, gridlines, and color-coded fills).
4. Wire `should_run_windowed(args)` -> live `r9-draw` event loop:
   - Polls `/dev/sysstat` + `/dev/swap` every `1000 ms`.
   - Button-3 popup menu (`r9_draw::menu::Menu`) to toggle individual metrics (`load`, `mem`, `swap`, `syscall`, `intr`, `fault`, `ether`, `exit`) at runtime!
   - Handles window resize cleanly (`display.reattach_winname()`).

### Task 2: Live `winwatch`, `lens`, `page`, and `vt` Windowed Modes
1. **`winwatch`:** When windowed, poll `/dev/wsys` every `500 ms` reading each `<id>/label`, render clickable window tiles in `r9-draw`, and on button-1 click write `unhide\ntop\n` to `/dev/wsys/<id>/wctl`!
2. **`lens`:** When windowed, capture pixels around the pointer (from `/dev/screen` or image operand), track mouse movement, and support `+`/`-`/`1..9` zoom keys + button-3 menu (`zoom`, `grid`, `freeze`, `exit`).
3. **`page`:** When windowed, load image or text pages from file operands, support keyboard/mouse next/prev page (`space`/`b`/`q`), zoom/pan, and button-3 menu.
4. **`vt`:** When windowed, spawn `/bin/rc` (or operand command) on a pipe, feed output into `crate::vt::Terminal`, forward keyboard runes to child stdin, handle resize, and repaint via `r9-draw`.

---

## RED-First Tests & Verification
1. Add host unit tests in `guitools`:
   - `stats_parses_real_r9_devcons_sysstat_and_swap_deltas`: feed two consecutive real `r9` `/dev/sysstat` + `/dev/swap` snapshots into the ring history and verify exact delta rates & scrolling strip-chart rendering at multiple window sizes.
   - `stats_flags_select_metrics_and_toggle_menu_updates_visible_graphs`.
   - `winwatch_renders_and_hit_tests_window_tiles`.
2. Run TWICE consecutively:
```sh
cargo test --manifest-path sys/src/libstd_r9/examples/guitools/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/guitools/Cargo.toml
cargo xtask std --arch aarch64 --program guitools
cargo xtask std --arch x86-64 --program guitools
```
Commit cleanly on `feat/guitools-live-gui`.
