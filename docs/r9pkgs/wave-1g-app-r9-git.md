# Wave 1 (`R1G`): `r9-git` — Pure-Rust Git over `gix` with Geometric Packfile Maintenance & 64 KiB Paged `pread` Reader

* **Worktree / Branch:** `../wt-pkg-git` / `feat/app-r9-git` (from `main`)
* **Exclusive Scope:** `sys/src/libstd_r9/examples/r9-git/**` (brand-new standalone crate)
* **Parallelism:** Runs 100% in parallel with `R1A`–`R1F`, `docs/storage-root/`, and Venus GL bringup.

## Hard Rules
- Create ONLY files under `sys/src/libstd_r9/examples/r9-git/`.
- `#![forbid(unsafe_code)]`. Zero `unsafe`. Zero C libraries (`libgit2`, `libcurl`, `openssl`, C `zlib` are **strictly forbidden** — use pure-Rust `gix-*`, pure-Rust `flate2`/`miniz_oxide` or `zlib-rs`, pure-Rust `sha1`).
- **NO `mmap`:** Never depend on `mmap` syscalls! Base `.pack` files MUST be read through a bounded **64 KiB-paged LRU `pread` reader** (matching Venti's 64 KiB super-block size so every pack read aligns cleanly on Fossil/Venti cache boundaries).
- **Strict geometric packfile maintenance (default factor `r = 2`):** Base packfiles (`QTIMMUTABLE` / `StatelessCap`) MUST remain byte-for-byte untouched during normal `gc` / `repack --geometric`; full repacks are refused unless `--force-full-repack` is explicitly passed!
- NEVER add AI/Claude attribution lines to commit messages.

## Architectural Design (`QTIMMUTABLE` Packs + `QTLEASED` Worktrees)
* **Immutable base packs (`.git/objects/pack/pack-<hash>.{pack,idx}`):** Written once, never rewritten under geometric maintenance (`r = 2`), so Fossil/Venti deduplicates base blocks across all snapshots and cluster nodes cache them indefinitely via `QTIMMUTABLE` / `StatelessCap` (0 `Tlease_revoke`, 0 RPCs on `migd` migration).
* **Mutable working tree / `.git/index` / `.git/refs/*`:** Normal `QTLEASED` files on Fossil (`SharedRead` for status/diff/log readers, `ExclusiveWrite` only on touched files & refs).

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: 64 KiB-Paged `pread` Pack Reader (`src/paged_pack.rs`)
1. Implement `PagedFile` (`64 KiB` aligned pages, bounded LRU page cache configurable by `--pack-cache-mib`, default `16 MiB`, zero `mmap`!).
2. Provide safe random-access slice/read methods (`read_exact_at(offset: u64, dst: &mut [u8])`) used to read pack headers, delta chains, and `.idx` lookups without ever slurping multi-gigabyte base packs into RAM.
3. Expose cache telemetry (`hits`, `misses`, `evictions`, `pages_resident`) for tests and `r9-git gc --stats`.

### Task 2: Strict Geometric Packfile Maintainer (`src/geometric.rs`)
1. Implement `plan_geometric_repack(loose_count: u64, packs: &[PackSummary], factor: u64) -> GeometricPlan`:
   - Sorts existing packs ascending by `object_count` (tie-break by pack hash).
   - Computes the smallest split index `k` where `packs[k].object_count >= factor * (loose_count + sum(packs[0..k].object_count))` (default `factor = 2`).
   - `absorb = packs[0..k]` + loose objects; `untouched_base = packs[k..]`.
   - **Hard invariant:** Every pack in `untouched_base` is NEVER opened for writing, NEVER unlinked, and retains its exact pre-GC mtime, inode/Qid, and BLAKE3 digest!
2. Execute the plan using `gix-pack` (`gix-pack::bundle::write` / `gix-pack::data::output`):
   - Stream objects from loose store + `absorb` packs into a single fresh immutable `.pack` + `.idx` (and update `.git/objects/pack/multi-pack-index` when multiple packs exist).
   - Atomically rename new `.pack`/`.idx` into place before unlinking ONLY the absorbed loose objects and `absorb` packs.
   - `r9-git gc` runs geometric maintenance by default (`r = 2`); refuse `--aggressive` / full repack unless `--force-full-repack` is explicitly supplied.

### Task 3: Practical Daily & Self-Hosting CLI Surface (`src/main.rs`, `src/cli.rs`)
Wire over `gix-*` (pure Rust, supporting invocation as both `r9-git` and `git`):
* Core commands: `init`, `status`, `add`, `commit`, `log`, `diff`, `show`, `rev-parse`, `branch`, `checkout` / `switch`, `merge` (fast-forward + 3-way), `worktree`, `clone`, `fetch`, `pull`, `push`, `repack --geometric[=N]`, `gc [--stats] [--force-full-repack]`, `--version`.
* Transports (zero C `curl`/`openssl`):
  - Local / Fossil / `9P2000.aead` mounted repos (`file://` and plain paths `/n/fossil/...`).
  - `git://` over `std::net::TcpStream`.
  - `http://` over `webfs` (`/mnt/web`) or pure-Rust HTTP client.
  - Subprocess pipe transport (`ssh://` / `r9cpu://`) over `#|` pipes.

---

## RED-First Tests & Verification
1. Write host tests in `sys/src/libstd_r9/examples/r9-git/tests/`:
   - `paged_pack_reads_across_64k_boundaries_within_bounded_lru_cache`: verify reads crossing multiple 64 KiB pages stay strictly within cache cap and return bit-exact bytes.
   - `geometric_repack_preserves_base_pack_byte_for_byte_and_inode`: create a large base pack + several small incremental commits/packs, run `r9-git gc`, assert small packs + loose objects merged into one new pack while the base `.pack`/`.idx` file's **BLAKE3 digest and mtime are 100% unchanged**!
   - `full_repack_refused_without_explicit_force_flag`.
   - End-to-end `init -> add -> commit -> branch -> checkout -> diff -> log -> clone (local)` roundtrip producing repositories readable by host `git fsck --strict`!
2. Run TWICE consecutively:
```sh
cargo test --manifest-path sys/src/libstd_r9/examples/r9-git/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/r9-git/Cargo.toml
cargo xtask std --arch aarch64 --program r9-git
cargo xtask std --arch x86-64 --program r9-git
```
Commit cleanly on `feat/app-r9-git`.
