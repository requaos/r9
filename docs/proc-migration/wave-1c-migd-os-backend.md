# Wave 1 (`P1C`): Live `migd` OS Backend, Remote 9P Client & `migctl`

* **Worktree / Branch:** `../wt-mig-migd` / `mig-migd` (branched from merged Wave 0)
* **Exclusive Scope:** `sys/src/libstd_r9/examples/{migd,migctl}/**`
* **Parallelism:** Runs 100% in parallel with `P1A`, `P1B`, `P1D`, `P2C`.

## Hard Rules
- Edit ONLY files under `sys/src/libstd_r9/examples/migd/` and `sys/src/libstd_r9/examples/migctl/`.
- `#![forbid(unsafe_code)]` everywhere in `migd` and `migctl`. Zero `unsafe`.
- Keep ALL existing `migd` and `migctl` unit tests passing (`cargo xtask test-user`).
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~45k Tokens)
1. `port/src/proc_mig.rs` (`MigSegmentsLayout`, `ProcSnapData`, `encode_proc_snap`/`decode_proc_snap`, `AeadStageRecord`)
2. `sys/src/libstd_r9/examples/migd/src/main.rs`
3. `sys/src/libstd_r9/examples/migd/src/engine.rs`
4. `sys/src/libstd_r9/examples/migd/src/vfs.rs`
5. `sys/src/libstd_r9/examples/migctl/src/{main,cli,control}.rs`

## Locked CLI Contract (Consumed by P2C & Wave 3)
- `migd --serve [--live | --sim] [--listen <addr:port>]`
  - Default on `target_os = "r9"` is `--live` (`OsTarget`); default on host is `--sim` (`SimTarget`).
- `migd --migrate <pid> --to <ip:port> [--fail-before-commit]`
  - Runs `OsSource` against `/proc/<pid>` and `RemoteTarget` over TCP/9P to `<ip:port>`.
  - With `--fail-before-commit`: runs Phases 1–4 normally, then forces a rollback error right before `target.commit(sid)` so Node B aborts/reaps the container and Node A thaws the source process cleanly, exiting non-zero with `ROLLBACK-INJECTED` on stderr.
  - On success: prints `MIGRATED src_pid=<pid> dst_pid=<target_pid> rounds=<r>\n` and exits `0`.
- `migctl move <pid> --to <ip:port>` wires to the live migration path cleanly.

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: Fix `migd/src/vfs.rs` Snapshot & Segments Handling
1. Add `/mnt/mig/sessions/<sid>/segments` (`Node::SessionSegments(sid)`, write-only, forwards encoded `MigSegmentsLayout` to `MigTarget::install_segments(sid, &bytes)` with a default `Ok(())` on `MigTarget` so `SimTarget` stays green).
2. Fix `vfs.rs::install_snapshot_bytes`:
   - STOP creating empty `ThreadUreg { ureg: Vec::new(), fpu: Vec::new() }` stubs!
   - Validate via `port::proc_mig::decode_proc_snap(data)` and forward the full raw `R9PSNAP1` bytes to `MigTarget::install_snapshot_raw(sid, data)` (default method delegates to `install_snapshot` for `SimTarget`).
3. Support chunked writes to `SessionSnap` / `SessionSegments` when payloads exceed one 9P `iounit` (accumulate by offset; apply when `buf.len() == expected_total_len` from the header or on `ctl: snap_commit`).

### Task 2: `migd/src/engine.rs` Round 0 Immutable Transfer & Rollback Hook
1. Add `pub fail_before_commit: bool` (default `false`) to `MigrationConfig`.
2. Before Phase 2's dirty loop (Round 0):
   - Call `target.install_segments(sid, &source.segments_wire()?)?`.
   - For every segment in `source.segments()` without `SEG_FLAG_VENTI_BACKED` and with `seg_flags & SEG_FLAG_WRITE == 0` (`Text`/`Rodata`), stream its pages via `stage_round` so non-Venti binaries execute on Node B even when the binary does not exist on Node B.
3. Immediately before `target.commit(sid)`: if `cfg.fail_before_commit`, return `Err(MigError::Target("ROLLBACK-INJECTED".into()))` so `migrate()` runs Phase 5 rollback (`target.abort` + `source.thaw`).

### Task 3: Implement `migd/src/os_backend.rs` (`OsSource`, `OsTarget`, `RemoteTarget`)
1. **`OsSource` (implements `MigSource`):**
   - Reads `/proc/<pid>/dirty` (decoding `DirtyMapHeader`, `DirtySegmentDesc[]`, and `RoaringContainerHdr` Array/Bitmap/Run containers into `Vec<u64>` dirty `vpage`s), `/proc/<pid>/segments`, `/proc/<pid>/mem` (pread at `vpage << 12`), and `/proc/<pid>/snap`.
   - Writes `dirtylog on`, `dirtylog off`, `freeze`, `thaw`, `reap` to `/proc/<pid>/ctl`.
   - `thaw()` MUST write `dirtylog off` then `thaw`.
2. **`OsTarget` (implements `MigTarget`):**
   - `alloc_session` / `begin_session`: opens `/proc/migclone`, reads decimal `<target_pid>`, verifies arch & `!PRIVATE|!NOSWAP`.
   - `install_segments`: writes `MigSegmentsLayout` to `/proc/<target_pid>/segments`.
   - `stage_page`: writes 4 KiB page at `offset = vpage << 12` to `/proc/<target_pid>/mem` (plus optional sealed `aead_stage` path).
   - `install_snapshot_raw`: writes full `R9PSNAP1` bytes to `/proc/<target_pid>/snap`.
   - `commit`: writes `commit` to `/proc/<target_pid>/ctl` and returns `<target_pid>`.
   - `abort`: idempotently writes `reap` to `/proc/<target_pid>/ctl` and marks session `Aborted`.
3. **`RemoteTarget` (implements `MigTarget`):**
   - 9P2000 client over `std::net::TcpStream` (`Tversion`/`Tattach`/`Twalk`/`Topen`/`Tread`/`Twrite`/`Tclunk`) talking to Node B's `migd --serve` (`/sessions/new`, `<sid>/{ctl,segments,mem,snap,status}`).
   - Chunks writes cleanly within negotiated `msize - 24` (`iounit`).
   - Sends `abort` cleanly on rollback when TCP is still open.

---

## RED-First Tests & Verification
1. Add tests in `migd/tests/migration.rs` and `migd/tests/vfs.rs`:
   - `RemoteTarget` over loopback `TcpListener` running real `MigFs::new(SimTarget)` end-to-end (including `segments`, full `R9PSNAP1` raw preservation, Round 0 non-Venti `Text` pages, and `fail_before_commit` rollback).
   - Roaring container decoder pin (Array, Bitmap, Run containers in `R9DIRTY1`).
2. Verify TWICE consecutively:
```sh
cargo xtask test-user
cargo xtask test-user
cargo xtask std --arch aarch64 --program migd
cargo xtask std --arch aarch64 --program migctl
```
Commit cleanly on `mig-migd`.
