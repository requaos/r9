# Wave 0 (`P0`): Portable Migration Contract (`port/src/` ONLY)

* **Worktree / Branch:** `../wt-mig-w0` / `mig-w0-port` (from `main`)
* **Exclusive Scope:** `port/src/{devpipe,devproc,pgrp,principal,proc_mig}.rs`, `port/tests/{migration_wire_test,proc_mig_test,proc_snap_wire_v2_test}.rs`
* **Parallelism:** Serial foundation. Unlocks Waves 1–2 (up to 5 parallel subagents with zero file overlap).

## Hard Rules
- Edit ONLY files under `port/src/` and `port/tests/`. Do NOT touch `aarch64/`, `x86_64/`, `sys/`, or `gates/`.
- `#![forbid(unsafe_code)]` across all of `port/`. Zero `unsafe`.
- Preserve ALL existing `PSNAP_WIRE_V1`/`V2`/`V3` (`R9LOGIN3` + `port::principal`), `SLOT_NOTEPG = 7`, `SLOT_NS = 8`, `ctl: kill`, and `ChecksumResume` behavior and tests!
- All new wire codecs use checked little-endian `to_le_bytes`/`from_le_bytes`, 8-byte padding, and strict zero-checks on all reserved/padding bytes.
- Every NEW method added to `port::proc_mig::ProcMigHooks` MUST have a default impl returning `Err(MIG_NOT_SUPPORTED)` so `aarch64/` and `x86_64/` compile green immediately.
- NEVER add AI/Claude attribution lines to commit messages. Keep comments concise.

## Read First (Context Budget: ~48k Tokens)
1. `port/src/devproc.rs`
2. `port/src/proc_mig.rs`
3. `port/src/pgrp.rs` (focus on `label_mount`, `ns_text`, `mount_snapshot`, `noattach`, `bind_reclaim`)
4. `port/src/principal.rs` (`for_snapshot`, `check_member`, `check_target`, `grant`, `exit`)
5. `port/src/devpipe.rs` (`Pipe`, `PipeQueue`)
6. `port/tests/proc_snap_wire_v2_test.rs` & `port/tests/proc_mig_test.rs`

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: `port/src/pgrp.rs` — Exact Mount Replay Metadata (Reusing `ChunkedSlab`, `anchor` & `MountLabel`)
Do NOT edit `MountEntry` in `port/src/dat.rs` — `Pgrp::ns_text()` ALREADY derives exact `MBEFORE`/`MAFTER`/`MREPL` order from chain position around the union `anchor`, and `MountEntry.label` ALREADY records `MountLabel { source, spec }`!
1. In `port/src/pgrp.rs`, add:
   - `#[repr(u8)] #[derive(Copy, Clone, Debug, Eq, PartialEq)] pub enum MountRecordKind { LocalBind = 0, DevAttach = 1, Remote9p = 2 }`
   - `#[derive(Clone, Debug, Eq, PartialEq)] pub struct DetailedMountRecord { pub mount_id: u64, pub flags: u16, pub kind: MountRecordKind, pub spec: Vec<u8>, pub mount_point: Vec<u8> }`
   - `pub fn detailed_mount_snapshot(&self) -> Vec<DetailedMountRecord>`:
     - Walk `self.order().into_iter().filter_map(|i| self.points.get(i))` using the exact same `anchor` logic as `Pgrp::ns_text()`.
     - Emit ONLY entries where `entry.mountid != 0` (**MUST skip `mountid == 0`** because `bind_reclaim` automatically inserts the underlying directory on `MBEFORE`/`MAFTER`!).
     - Pack `flags = (order as u16 & 0x3) | (entry.mflag as u16 & (MCREATE | MCACHE | MNT_MESH_SOFT) as u16)`.
     - Classify `kind`:
       - `entry.label.is_some() || entry.to.mnt_session().is_some()` -> `Remote9p` (packing `label.source` / `label.spec` or `chan_name(&entry.to)`).
       - Single-instance device roots (`DEV_CONS`, `DEV_PROC`, `DEV_ENV`, `DEV_ETHER`, `DEV_IP`, `DEV_SRV`, `DEV_MESH`, `DEV_GPU`, `DEV_VM`, `DEV_VIRTIO_PORT`, `DEV_PIPE`, `DEV_DUP`) -> `DevAttach` with `#<letter>`.
       - Otherwise -> `LocalBind` with `entry.to.path`.
     - Sort output by ascending `mount_id` so replay order matches exact bind/mount history.

### Task 2: `port/src/devpipe.rs` — Safe Intra-Group Pipe Snapshot Helpers
Add two safe methods on `Pipe`:
- `pub fn snapshot_queues(&self) -> (Vec<u8>, Vec<u8>, bool, bool)` returning `(q[0] unread bytes, q[1] unread bytes, end0_closed, end1_closed)` without draining or mutating live queues.
- `pub fn from_snapshot(q0: &[u8], q1: &[u8], end0_closed: bool, end1_closed: bool) -> Result<Pipe>` reconstructing a `Pipe` with pre-loaded unread buffers and closed flags (bounded by queue capacity).

### Task 3: `port/src/proc_mig.rs` & `port/src/principal.rs` — Extended Snapshot Codecs (`v2` + `v3`) & `ProcMigHooks` Seam
1. Keep `DirtyMapHeader`, `ProcSnapHeader` (`v1`/`v2`/`v3`, `u32` `fd_count`/`ns_mount_count`, `MAX_SNAP_BYTES = 1_048_552`), and `SnapFdRecord` (`u32` `mount_slot`) unchanged!
2. Extend `NsMountEntry.flags` validation to accept `NS_FLAG_KNOWN_MASK`: order bits (`0x0003`) | `MCREATE` (`0x0004`) | `MCACHE` (`0x0010`) | `MNT_MESH_SOFT` (`0x0020`) | kind bits (`0x0300`, values `0..=2`). Reject unknown bits. (Keep `mount_slot: u32` as landed on `main`!)
3. Add canonical, 8-byte-padded, bounds-checked structs + `encode`/`decode`:
   - `MigSegmentsLayout` (magic `*b"R9SEGS01"`): `segments: Vec<DirtySegmentDesc>`, `heap: (u64, u64)`, `stack: (u64, u64)`, `tos: (u64, u64)`, `entry: u64`.
   - `AeadStageRecord`: `vpage: u64`, `session_id: u32`, `key_gen: u32`, `seq_nonce: u64`, `pkt_page_idx: u16`, `round: u16`, `ciphertext: [u8; 4096]`.
   - `ThreadExtMeta`: `tid: u32`, `flags: u32` (`THREAD_FLAG_RFSTACK=1`, `THREAD_FLAG_NOTIFIED=2`, `THREAD_FLAG_HAS_NOTIFY_HANDLER=4`), `notify_handler: u64`, `note_ureg: u64`, `note_stack_lo: u64`, `note_stack_hi: u64`, `sleep_rem_ms: u64`, `alarm_rem_ms: u64`, `tos_page: Vec<u8>` (0 or 4096B), `private_stack_pages: Vec<(u64, Vec<u8>)>`, `errstr: Vec<u8>`, `pending_notes: Vec<Vec<u8>>`.
   - `SnapFdAux`: `fd: u32`, `chan_flags: u16` (`FD_FLAG_CEXEC=1`, `FD_FLAG_RCLOSE=2`, `FD_FLAG_UNTRUSTED_WIRE=4`, `FD_FLAG_SHARED_FGRP=8`), `shared_off_group: u32` (non-zero when multiple FDs share one `Chan::shared_off` `Arc<AtomicU64>`), `pipe_group_id: u32`, `pipe_end: u8`, `path: Vec<u8>`.
   - `SnapPipeState`: `pipe_group_id: u32`, `end0_closed: bool`, `end1_closed: bool`, `q0: Vec<u8>`, `q1: Vec<u8>`.
   - `SnapProcExt` (magic `*b"R9PEXT01"`, appended inside `ns_blob` immediately after `NsMountEntry[ns_mount_count]` so `ProcSnapHeader.ns_blob_bytes` covers both cleanly and any `PSNAP_WIRE_V3` `R9LOGIN3` trailer remains untouched right after `ns_blob`!): `name: Vec<u8>`, `user: Vec<u8>`, `argv: Vec<u8>`, `cwd: Vec<u8>`, `root: Vec<u8>`, `noattach: bool`, `env: Vec<(Vec<u8>, Vec<u8>)>`, `segments: MigSegmentsLayout`, `thread_ext: Vec<ThreadExtMeta>`, `fd_aux: Vec<SnapFdAux>`, `pipes: Vec<SnapPipeState>`.
   - Add `pub ext: Option<SnapProcExt>` to `ProcSnapData`.
   - Update `encode_identified` / `encode_proc_snap` and implement `pub fn decode_proc_snap(buf: &[u8]) -> Result<(ProcSnapData, Option<Principal>)>`:
     - Uses `ProcSnapHeader::decode_envelope(buf)` so **both** `PSNAP_WIRE_VERSION` (v2, `principal = None`) and `PSNAP_WIRE_V3` (validates `R9LOGIN3` trailer via `snapshot_principal(buf)` -> `Some(principal)`) decode cleanly without ever dropping a v3 identity!
     - Enforces `MAX_SNAP_BYTES`, exact total length, zero padding, unique thread slots/FDs/mount slots, and `PRIVATE | NOSWAP` refusal.
4. In `port/src/principal.rs`, add a safe helper `pub fn bind_migrated(pid: u64, login_block: &[u8]) -> Result<Principal>` (if not already covered by `grant`) that validates an `R9LOGIN3` block against active/non-revoked state and binds `pid` to that principal on restore (ensuring `principal::exit(pid)` cleans it up on reap).
5. Add defaulted methods to `pub trait ProcMigHooks: Sync`:
   - `fn create_mig_container(&self) -> Result<u64> { Err(MIG_NOT_SUPPORTED) }`
   - `fn read_proc_mem(&self, _pid: u64, _offset: u64, _dst: &mut [u8]) -> Result<usize> { Err(MIG_NOT_SUPPORTED) }`
   - `fn write_proc_mem(&self, _pid: u64, _offset: u64, _src: &[u8]) -> Result<usize> { Err(MIG_NOT_SUPPORTED) }`
   - `fn stage_aead_page(&self, _pid: u64, _rec: &AeadStageRecord) -> Result<()> { Err(MIG_NOT_SUPPORTED) }`
   - `fn read_mig_segments(&self, _pid: u64) -> Result<MigSegmentsLayout> { Err(MIG_NOT_SUPPORTED) }`
   - `fn install_mig_segments(&self, _pid: u64, _layout: &MigSegmentsLayout) -> Result<()> { Err(MIG_NOT_SUPPORTED) }`
   - `fn restore_proc_snap(&self, _pid: u64, _snap: &ProcSnapData, _principal: Option<Principal>, _login_bytes: Option<&[u8]>) -> Result<()> { Err(MIG_NOT_SUPPORTED) }`
   - `fn commit_mig_container(&self, _pid: u64) -> Result<()> { Err(MIG_NOT_SUPPORTED) }`
   - `fn reap_frozen_group(&self, _pid: u64) -> Result<()> { Err(MIG_NOT_SUPPORTED) }`

### Task 4: `port/src/devproc.rs` — Non-Colliding Slots `9..=11`, `/proc/migclone` & `ctl` Verbs
**CRITICAL:** `SLOTS = 16` is ALREADY landed and `SLOT_NOTEPG = 7`, `SLOT_NS = 8` are ALREADY in use! Do NOT alter slots `1..=8`.
1. Add root file `/proc/migclone` (`MIGCLONE_QID_PATH = 1`, `0o600`, listed in root dir iff `proc_mig::is_supported()`):
   - `open` calls `hooks.create_mig_container()?` and encodes `target_pid` in the returned `Chan` (`qid.path = MIGCLONE_OPEN_BASE + target_pid`, where `MIGCLONE_OPEN_BASE = 1u64 << 60`).
   - `read` serves decimal `<target_pid>\n`.
2. Add per-pid slots `9..=11` (hidden when `!proc_mig::is_supported()`, update `PID_FILES` alphabetically and `is_mig_slot`):
   - `SLOT_MEM = 9` (`0o600`, `OREAD | OWRITE`): require 4 KiB-aligned `off` and non-zero 4 KiB-multiple `buf.len()`; dispatch to `read_proc_mem` / `write_proc_mem`.
   - `SLOT_AEAD_STAGE = 10` (`0o200`, `OWRITE`): decode `AeadStageRecord`, call `stage_aead_page`.
   - `SLOT_SEGMENTS = 11` (`0o600`, `OREAD | OWRITE`): encode/decode `MigSegmentsLayout`, call `read_mig_segments` / `install_mig_segments`.
   - Allow `SLOT_SNAP = 6` to open `OREAD` or `OWRITE`:
     - `read` preserves existing `principal::for_snapshot` + `PSNAP_WIRE_V3` / `encode_proc_snap` logic unchanged.
     - `write` enforces single-write `buf.len() <= MAX_SNAP_BYTES`, decodes via `decode_proc_snap(buf)` + `snapshot_login(buf)`, and calls `hooks.restore_proc_snap(pid, &snap, principal, login_bytes)`.
3. Add `SLOT_CTL` verbs: `commit` -> `hooks.commit_mig_container(pid)?` and `reap` -> `hooks.reap_frozen_group(pid)?` (preserving `kill` and all existing verbs).

---

## RED-First Tests & Exit Gate
1. Write failing host tests first covering:
   - `encode_proc_snap` <-> `decode_proc_snap` roundtrip with `SnapProcExt` for BOTH v2 (anonymous) AND v3 (principal-bound `R9LOGIN3`), plus rejection of truncated buffers, nonzero padding, bad magic, unknown `NsMountEntry.flags`, oversized `> MAX_SNAP_BYTES`, and `PRIVATE|NOSWAP`.
   - `Pgrp::detailed_mount_snapshot()` skipping `mountid == 0`, preserving ascending `mount_id`, `MREPL`/`MBEFORE`/`MAFTER`, `MountLabel`, and `noattach`.
   - `Pipe::snapshot_queues` <-> `Pipe::from_snapshot`.
   - `devproc` routing for `/proc/migclone`, slots `9..=11` (`mem`, `aead_stage`, `segments`), `snap` write, `ctl` `commit`/`reap`, while keeping `notepg` (7), `ns` (8), and `kill` green.
2. Implement and verify TWICE consecutively:
```sh
cargo xtask check
cargo xtask clippy
cargo xtask test
cargo xtask test
```
3. Commit cleanly on `mig-w0-port`, report `git diff --stat port/src/`, and pause for owner review of the `port/src/` diff before launching Wave 1.
