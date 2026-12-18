# Wave 1 (`P1C`): Live `migd` OS Backend, Remote 9P Client & `migctl`

* **Worktree / Branch:** `../wt-mig-migd` / `mig-migd` (branched from merged Wave 0)
* **Exclusive Scope:** `sys/src/libstd_r9/examples/{migd,migctl}/**`
* **Parallelism:** Runs 100% in parallel with `P1A`, `P1B`, `P1D`, `P2C`.

## Hard Rules
- Edit ONLY files under `sys/src/libstd_r9/examples/migd/` and `sys/src/libstd_r9/examples/migctl/`.
- `#![forbid(unsafe_code)]` everywhere in `migd` and `migctl`. Zero `unsafe`.
- **PRESERVE** `migd/src/live.rs` (`--send-v3` / `--receive-v3` for ARM64 `migsum` / `is5-migrate.expect`) completely intact!
- **PRESERVE** the existing single-write `MAX_SNAP_BYTES` (`1_048_552`) invariant and `migd/tests/vfs.rs::a_snapshot_too_long_for_one_write_is_refused_naming_its_size`! Do NOT accept partial writes on `sessions/<sid>/snap`.
- Keep ALL existing `migd` and `migctl` unit tests passing (`cargo xtask test-user`).
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~48k Tokens)
1. `port/src/proc_mig.rs` (`MigSegmentsLayout`, `ProcSnapData`, `encode_proc_snap`/`decode_proc_snap`, `AeadStageRecord`, `MAX_SNAP_BYTES`)
2. `sys/src/libstd_r9/examples/migd/src/{main,engine,vfs,live}.rs`
3. `sys/src/libstd_r9/examples/r9-9p/src/client.rs` (`r9_9p::client::Client`)
4. `sys/src/libstd_r9/examples/migctl/src/{main,cli,control}.rs`

## Locked CLI Contract (Consumed by P2C & Wave 3)
- Existing: `migd --send-v3 IP:PORT /client-profile` and `migd --receive-v3 IP:PORT /server-profile` (untouched).
- `migd --serve [--live | --sim] [--listen <addr:port>]`
  - Default on `target_os = "r9"` is `--live` (`OsTarget`); default on host is `--sim` (`SimTarget`).
- `migd --migrate <pid> --to <ip:port> [--fail-before-commit]`
  - Runs `OsSource` against `/proc/<pid>` and `RemoteTarget` over TCP/9P (`r9_9p::client::Client`) to `<ip:port>`.
  - With `--fail-before-commit`: runs Phases 1–4 normally, then forces a rollback error right before `target.commit(sid)` so Node B aborts/reaps the container and Node A thaws the source process cleanly, exiting non-zero with `ROLLBACK-INJECTED` on stderr.
  - On success: prints `MIGRATED src_pid=<pid> dst_pid=<target_pid> rounds=<r>\n` and exits `0`.
- `migctl move <pid> --to <ip:port>` wires to the live migration path cleanly.

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: Fix `migd/src/vfs.rs` Snapshot & Segments Handling (Preserving `MAX_SNAP_BYTES` Single-Write Pin)
1. Add `/mnt/mig/sessions/<sid>/segments` (`Node::SessionSegments(sid)`, write-only, forwards encoded `MigSegmentsLayout` to `MigTarget::install_segments(sid, &bytes)` with a default `Ok(())` on `MigTarget` so `SimTarget` stays green).
2. Fix `vfs.rs::install_snapshot_bytes`:
   - Keep the existing `MAX_SNAP_BYTES` single-write validation and exact error strings so `a_snapshot_too_long_for_one_write_is_refused_naming_its_size` stays 100% green!
   - Support BOTH `PSNAP_WIRE_VERSION` (v2) AND `PSNAP_WIRE_V3` (principal-bound) envelopes cleanly using `port::proc_mig::decode_proc_snap(data)`!
   - STOP constructing empty `ThreadUreg { ureg: Vec::new(), fpu: Vec::new() }` stubs — forward the full raw `R9PSNAP1` bytes to `MigTarget::install_snapshot_raw(sid, data)` (default delegates to `install_snapshot` for `SimTarget`).

### Task 2: `migd/src/engine.rs` Round 0 Immutable Transfer & Rollback Hook
1. Add `pub fail_before_commit: bool` (default `false`) to `MigrationConfig`.
2. Before Phase 2's dirty loop (Round 0):
   - Call `target.install_segments(sid, &source.segments_wire()?)?`.
   - For every segment in `source.segments()` without `SEG_FLAG_VENTI_BACKED` and with `seg_flags & SEG_FLAG_WRITE == 0` (`Text`/`Rodata`), stream its pages via `stage_round` so non-Venti binaries execute on Node B even when the binary does not exist on Node B.
3. Immediately before `target.commit(sid)`: if `cfg.fail_before_commit`, return `Err(MigError::Target("ROLLBACK-INJECTED".into()))` so `migrate()` runs Phase 5 rollback (`target.abort` + `source.thaw`).

### Task 3: Implement `migd/src/os_backend.rs` (`OsSource`, `OsTarget`, `RemoteTarget`)
1. **`OsSource` (implements `MigSource`):**
   - Reads `/proc/<pid>/dirty` (decoding `DirtyMapHeader`, `DirtySegmentDesc[]`, and `RoaringContainerHdr` Array/Bitmap/Run containers into `Vec<u64>` dirty `vpage`s), `/proc/<pid>/segments`, `/proc/<pid>/mem` (pread at `vpage << 12`), and `/proc/<pid>/snap` (in one read up to `MAX_SNAP_BYTES`).
   - Writes `dirtylog on`, `dirtylog off`, `freeze`, `thaw`, `reap` to `/proc/<pid>/ctl`.
   - `thaw()` MUST write `dirtylog off` then `thaw`.
2. **`OsTarget` (implements `MigTarget`):**
   - `alloc_session` / `begin_session`: opens `/proc/migclone`, reads decimal `<target_pid>`, verifies arch & `!PRIVATE|!NOSWAP`.
   - `install_segments`: writes `MigSegmentsLayout` to `/proc/<target_pid>/segments`.
   - `stage_page`: writes 4 KiB page at `offset = vpage << 12` to `/proc/<target_pid>/mem` (plus optional sealed `aead_stage` path).
   - `install_snapshot_raw`: writes full `R9PSNAP1` bytes (in one write `<= MAX_SNAP_BYTES`) to `/proc/<target_pid>/snap`.
   - `commit`: writes `commit` to `/proc/<target_pid>/ctl` and returns `<target_pid>`.
   - `abort`: idempotently writes `reap` to `/proc/<target_pid>/ctl` and marks session `Aborted`.
3. **`RemoteTarget` (implements `MigTarget`):**
   - Reuse `r9_9p::client::Client<TcpStream>` (do NOT hand-roll raw 9P framing!). Negotiate `msize = MAX_SNAP_BYTES + 24` (`1 MiB`) via `Tversion` so `SessionSnap` always arrives in a single `Twrite <= MAX_SNAP_BYTES`!
   - Walks & drives `/sessions/new`, `<sid>/{ctl,segments,mem,snap,status}`.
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
