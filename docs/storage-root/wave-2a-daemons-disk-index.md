# Wave 2 (`S2A`): Wire Disk-Backed Index into `fossil/`, `ventisrv/` & `fossilsrv/` (`STOR-10`)

* **Worktree / Branch:** `../wt-stor-10` / `feat/stor-10-disk-index` (continuing directly on top of `S1A`)
* **Exclusive Scope:** `fossil/src/fs.rs`, `fossil/tests/*`, `sys/src/libstd_r9/examples/{ventisrv,fossilsrv}/**`
* **Parallelism:** Runs 100% in parallel with `S2B` and Venus GL bringup.

## Hard Rules
- Edit ONLY files inside `fossil/`, `sys/src/libstd_r9/examples/ventisrv/`, and `sys/src/libstd_r9/examples/fossilsrv/`. Do NOT touch `port/`, `aarch64/`, `x86_64/`, `examples/boot/`, `tools/mkfossil/`, or `gates/`.
- `#![forbid(unsafe_code)]`. Zero `unsafe`.
- Keep all existing in-memory `fossil` / `ventisrv` / `fossilsrv` tests and CLI invocations (`--dev` without `--index`) 100% backwards-compatible.
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~40k Tokens)
1. `venti/src/{index,disk_index,store,plan}.rs` (your S1A output)
2. `fossil/src/fs.rs` (`Fs<D, S>`, `open`, `format`, `flush`, `gc`)
3. `sys/src/libstd_r9/examples/ventisrv/src/{main,server}.rs`
4. `sys/src/libstd_r9/examples/fossilsrv/src/{lib,main,handler}.rs`

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: Generalize `fossil::Fs` Over `venti::index::ScoreIndex` (`fossil/src/fs.rs`)
1. Allow `fossil::Fs` to operate over either the default in-memory `VentiTphtIndex<S>` OR `venti::disk_index::DiskIndex<I>` (either via a generic `ScoreIndex` parameter with existing default `VentiTphtIndex<S>` or a clean `FsWithIndex` / `enum IndexBackend` — choose whichever keeps `Fs<D, S>` call sites 100% unchanged!).
2. Add `Fs::open_with_disk_index(dev, index_dev, opts)` and `Fs::format_with_disk_index(dev, index_dev, opts)` so Fossil writes/reads/snapshots/GC transparently use `DiskIndex<I>` and flush both devices cleanly on `flush()` / `snapshot()`.

### Task 2: Add `--index <path>` to `ventisrv` & `fossilsrv`
1. **`ventisrv` (`examples/ventisrv/src/{main,server}.rs`):**
   - Accept optional `--index <path>` flag.
   - When `--index <path>` is passed:
     - With `--format`: format both `--dev` (`R9VENTI1`) and `--index` (`R9VIDX01`).
     - Open via `VentiStore::open_with_index` using `DiskIndex<FileBlockDev>`, and print the updated `SizingPlan` mount report (explicitly naming disk-index buckets, overflow capacity, and bounded RAM cache size).
2. **`fossilsrv` (`examples/fossilsrv/src/{lib,main,handler}.rs`):**
   - Accept optional `--index <path>` flag alongside `--dev <path>`.
   - When `--index <path>` is passed:
     - With `--format`: format both devices and initialize an empty Fossil root.
     - Open via `Fs::open_with_disk_index` with `--budget <MiB>` strictly bounding the hot RAM cache + Fossil block cache.
   - Ensure `/adm/ctl` `stats` reports `index=disk` (with RAM cache hits/misses/evictions & overflow count) vs `index=mem`.

---

## RED-First Tests & Verification
1. Write failing tests first in `fossil/tests/disk_index.rs` and `fossilsrv`/`ventisrv` tests:
   - `fossil_with_disk_index_exceeds_ram_budget_and_persists`: open `fossil::Fs` with a tiny RAM index cache, write > 10× RAM-cache unique files across nested directories, commit a snapshot, run GC after deleting half, close, reopen (asserting fast tail-only replay), and verify every surviving file and snapshot entry reads back bit-exact.
   - `fossilsrv_ctl_stats_reports_disk_index_mode` and `ventisrv_cli_accepts_index_flag`.
2. Run TWICE consecutively:
```sh
cargo test -p venti -p fossil
cargo xtask test-user
cargo xtask test-user
cargo xtask std --arch aarch64 --program fossilsrv
cargo xtask std --arch x86-64 --program fossilsrv
cargo xtask std --arch aarch64 --program ventisrv
cargo xtask std --arch x86-64 --program ventisrv
```
Commit cleanly on `feat/stor-10-disk-index`.
