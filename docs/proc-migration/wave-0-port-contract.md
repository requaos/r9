# Wave 0 (`P0`): Portable Migration Contract (`port/src/` ONLY)

* **Worktree / Branch:** `../wt-mig-w0` / `mig-w0-port` (from `main`)
* **Exclusive Scope:** `port/src/{dat,devpipe,devproc,pgrp,proc_mig}.rs`, `port/tests/migration_wire_test.rs`
* **Parallelism:** Serial foundation. Unlocks Waves 1–2 (up to 5 parallel subagents with zero file overlap).

## Hard Rules
- Edit ONLY files under `port/src/` and `port/tests/`. Do NOT touch `aarch64/`, `x86_64/`, `sys/`, or `gates/`.
- `#![forbid(unsafe_code)]` across all of `port/`. Zero `unsafe`.
- All wire codecs use checked little-endian `to_le_bytes`/`from_le_bytes`, 8-byte padding, and strict zero-checks on all reserved/padding bytes.
- Every NEW method added to `port::proc_mig::ProcMigHooks` MUST have a default impl returning `Err(MIG_NOT_SUPPORTED)` so `aarch64/` and `x86_64/` compile green immediately.
- NEVER add AI/Claude attribution lines to commit messages. Keep comments concise.

## Read First (Context Budget: ~45k Tokens)
1. `port/src/devproc.rs`
2. `port/src/proc_mig.rs`
3. `port/src/pgrp.rs`
4. `port/src/dat.rs` (lines 1-210)
5. `port/src/devpipe.rs` (lines 1-160, 560-610)
6. `port/tests/migration_wire_test.rs` (patterns only)

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: `port/src/dat.rs` & `port/src/pgrp.rs` — Exact Mount Replay Metadata
1. Add `pub order: u32` to `MountEntry` in `port/src/dat.rs` (carrying `MREPL`, `MBEFORE`, or `MAFTER`). Update all `MountEntry` initializers in `port/src/pgrp.rs` (underlying `mountid: 0` entry uses `order: MREPL`).
2. In `port/src/pgrp.rs`, add:
   - `#[repr(u8)] #[derive(Copy, Clone, Debug, Eq, PartialEq)] pub enum MountRecordKind { LocalBind = 0, DevAttach = 1, Remote9p = 2 }`
   - `#[derive(Clone, Debug, Eq, PartialEq)] pub struct DetailedMountRecord { pub mount_id: u64, pub flags: u16, pub kind: MountRecordKind, pub spec: Vec<u8>, pub mount_point: Vec<u8> }`
   - `pub fn detailed_mount_snapshot(&self) -> Vec<DetailedMountRecord>`:
     - Walk every `MountPoint` and every `MountEntry` where `entry.mountid != 0` (**MUST skip `mountid == 0`** because `bind_reclaim` automatically inserts the underlying directory!).
     - Pack `flags = (entry.order as u16 & 0x3) | (entry.mflag as u16 & (MCREATE | MCACHE | MNT_MESH_SOFT) as u16)`.
     - Classify `kind`:
       - `DEV_MNT` -> `Remote9p` (spec from mount session peer/path).
       - Single-instance device roots (`DEV_CONS`, `DEV_PROC`, `DEV_ENV`, `DEV_ETHER`, `DEV_IP`, `DEV_SRV`, `DEV_MESH`, `DEV_GPU`, `DEV_VM`, `DEV_VIRTIO_PORT`, `DEV_PIPE`, `DEV_DUP`) -> `DevAttach` with `#<letter>`.
       - Otherwise -> `LocalBind` with `entry.to.path`.
     - Sort by ascending `mount_id` so replay order matches exact bind/mount history.

### Task 2: `port/src/devpipe.rs` — Safe Intra-Group Pipe Snapshot Helpers
Add two safe methods on `Pipe`:
- `pub fn snapshot_queues(&self) -> (Vec<u8>, Vec<u8>, bool, bool)` returning `(q[0] unread bytes, q[1] unread bytes, end0_closed, end1_closed)` without draining or mutating live queues.
- `pub fn from_snapshot(q0: &[u8], q1: &[u8], end0_closed: bool, end1_closed: bool) -> Result<Pipe>` building a `Pipe` pre-loaded with unread queue bytes and closed flags (respecting queue capacity bounds).

### Task 3: `port/src/proc_mig.rs` — Extended Snapshot Codecs & `ProcMigHooks` Seam
1. Keep existing 64B `DirtyMapHeader`, `ProcSnapHeader`, and `SnapFdRecord` wire headers unchanged.
2. Extend `NsMountEntry.flags` validation to accept `NS_FLAG_KNOWN_MASK`: order bits (`0x0003`) | `MCREATE` (`0x0004`) | `MCACHE` (`0x0010`) | `MNT_MESH_SOFT` (`0x0020`) | kind bits (`0x0300`, values `0..=2`). Reject unknown bits.
3. Add canonical, 8-byte-padded, bounds-checked structs + `encode`/`decode`:
   - `MigSegmentsLayout` (magic `*b"R9SEGS01"`): `segments: Vec<DirtySegmentDesc>`, `heap: (u64, u64)`, `stack: (u64, u64)`, `tos: (u64, u64)`, `entry: u64`.
   - `AeadStageRecord`: `vpage: u64`, `session_id: u32`, `key_gen: u32`, `seq_nonce: u64`, `pkt_page_idx: u16`, `round: u16`, `ciphertext: [u8; 4096]`.
   - `ThreadExtMeta`: `tid: u32`, `flags: u32` (`THREAD_FLAG_RFSTACK=1`, `THREAD_FLAG_NOTIFIED=2`, `THREAD_FLAG_HAS_NOTIFY_HANDLER=4`), `notify_handler: u64`, `note_ureg: u64`, `note_stack_lo: u64`, `note_stack_hi: u64`, `sleep_rem_ms: u64`, `alarm_rem_ms: u64`, `tos_page: Vec<u8>` (0 or 4096B), `private_stack_pages: Vec<(u64, Vec<u8>)>`, `errstr: Vec<u8>`, `pending_notes: Vec<Vec<u8>>`.
   - `SnapFdAux`: `fd: u32`, `chan_flags: u16` (`FD_FLAG_CEXEC=1`, `FD_FLAG_RCLOSE=2`, `FD_FLAG_UNTRUSTED_WIRE=4`, `FD_FLAG_SHARED_FGRP=8`), `pipe_group_id: u32`, `pipe_end: u8`, `path: Vec<u8>`.
   - `SnapPipeState`: `pipe_group_id: u32`, `end0_closed: bool`, `end1_closed: bool`, `q0: Vec<u8>`, `q1: Vec<u8>`.
   - `SnapProcExt` (magic `*b"R9PEXT01"`, appended inside `ns_blob` immediately after `NsMountEntry[ns_mount_count]` so `ProcSnapHeader.ns_blob_bytes` covers both cleanly): `name: Vec<u8>`, `argv: Vec<u8>`, `cwd: Vec<u8>`, `root: Vec<u8>`, `env: Vec<(Vec<u8>, Vec<u8>)>`, `segments: MigSegmentsLayout`, `thread_ext: Vec<ThreadExtMeta>`, `fd_aux: Vec<SnapFdAux>`, `pipes: Vec<SnapPipeState>`.
   - Add `pub ext: Option<SnapProcExt>` to `ProcSnapData`. Update `encode_proc_snap` and implement `pub fn decode_proc_snap(buf: &[u8]) -> Result<ProcSnapData>` as its exact inverse (checking magic, lengths, nonzero padding, duplicate slots/fds/mounts, and `PRIVATE|NOSWAP`).
4. Add defaulted methods to `pub trait ProcMigHooks: Sync`:
   - `fn create_mig_container(&self) -> Result<u64> { Err(MIG_NOT_SUPPORTED) }`
   - `fn read_proc_mem(&self, _pid: u64, _offset: u64, _dst: &mut [u8]) -> Result<usize> { Err(MIG_NOT_SUPPORTED) }`
   - `fn write_proc_mem(&self, _pid: u64, _offset: u64, _src: &[u8]) -> Result<usize> { Err(MIG_NOT_SUPPORTED) }`
   - `fn stage_aead_page(&self, _pid: u64, _rec: &AeadStageRecord) -> Result<()> { Err(MIG_NOT_SUPPORTED) }`
   - `fn read_mig_segments(&self, _pid: u64) -> Result<MigSegmentsLayout> { Err(MIG_NOT_SUPPORTED) }`
   - `fn install_mig_segments(&self, _pid: u64, _layout: &MigSegmentsLayout) -> Result<()> { Err(MIG_NOT_SUPPORTED) }`
   - `fn restore_proc_snap(&self, _pid: u64, _snap: &ProcSnapData) -> Result<()> { Err(MIG_NOT_SUPPORTED) }`
   - `fn commit_mig_container(&self, _pid: u64) -> Result<()> { Err(MIG_NOT_SUPPORTED) }`
   - `fn reap_frozen_group(&self, _pid: u64) -> Result<()> { Err(MIG_NOT_SUPPORTED) }`

### Task 4: `port/src/devproc.rs` — Qid Stride 16 & New `#p` Migration Files
1. Widen Qid stride from `8` to `16`: root `0`, pid dir `pid * 16`, per-pid file `pid * 16 + slot`, overflow guard `(u64::MAX - 15) / 16`.
2. Add root file `/proc/migclone` (`MIGCLONE_QID_PATH = 1`, `0o600`, listed in root dir iff `proc_mig::is_supported()`):
   - `open` calls `hooks.create_mig_container()?` and encodes `target_pid` in the returned `Chan` (`qid.path = MIGCLONE_OPEN_BASE + target_pid`, where `MIGCLONE_OPEN_BASE = 1u64 << 60`).
   - `read` serves decimal `<target_pid>\n`.
3. Add per-pid slots (hidden when `!proc_mig::is_supported()`):
   - `SLOT_MEM = 7` (`0o600`, `OREAD | OWRITE`): require 4 KiB-aligned `off` and non-zero 4 KiB-multiple `buf.len()`; dispatch to `read_proc_mem` / `write_proc_mem`.
   - `SLOT_AEAD_STAGE = 8` (`0o200`, `OWRITE`): decode `AeadStageRecord`, call `stage_aead_page`.
   - `SLOT_SEGMENTS = 9` (`0o600`, `OREAD | OWRITE`): encode/decode `MigSegmentsLayout`, call `read_mig_segments` / `install_mig_segments`.
   - Allow `SLOT_SNAP = 6` to open `OREAD` or `OWRITE`: `read` encodes `ProcSnapData`; `write` decodes via `decode_proc_snap` and calls `restore_proc_snap`.
4. Add `SLOT_CTL` verbs: `commit` -> `hooks.commit_mig_container(pid)?` and `reap` -> `hooks.reap_frozen_group(pid)?`.

---

## RED-First Tests & Exit Gate
1. Write failing host tests first covering:
   - `encode_proc_snap` <-> `decode_proc_snap` roundtrip with `SnapProcExt`, plus rejection of truncated buffers, nonzero padding, bad magic, unknown `NsMountEntry.flags`, and `PRIVATE|NOSWAP`.
   - `Pgrp::detailed_mount_snapshot()` skipping `mountid == 0` and preserving ascending `mount_id` + `MREPL`/`MBEFORE`/`MAFTER`.
   - `Pipe::snapshot_queues` <-> `Pipe::from_snapshot`.
   - `devproc` routing for `/proc/migclone`, `mem`, `segments`, `aead_stage`, `snap` write, `ctl` `commit`/`reap`.
2. Implement and verify TWICE consecutively:
```sh
cargo xtask check
cargo xtask clippy
cargo xtask test
cargo xtask test
```
3. Commit cleanly on `mig-w0-port`, report `git diff --stat port/src/`, and pause for owner review of the `port/src/` diff before launching Wave 1.
