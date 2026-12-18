# Wave 1 (`P1B`): `x86_64` Memory, Container, Quiesce & Rollback

* **Worktree / Branch:** `../wt-mig-x64` / `mig-x64` (branched from merged Wave 0)
* **Exclusive Scope:** `x86_64/src/{proc,proc_mig,fault,syscall}.rs`
* **Parallelism:** Runs 100% in parallel with `P1A`, `P1C`, `P1D`, `P2C`.

## Hard Rules
- Edit ONLY files inside `x86_64/src/`. Do NOT touch `port/`, `aarch64/`, `sys/`, `gates/`, or `UNSAFE-AUDIT.md` (record every new `unsafe` site `file:line` + invariant in your closing summary so Wave 3 reconciles `UNSAFE-AUDIT.md` with zero merge conflicts).
- ZERO new syscalls.
- NEVER hold `PROC_TABLE` across `pagealloc::allocate_*`, `pagealloc::deallocate_*`, `port::smp::request_shootdown`, `ChunkReserve` allocation, or `namec::close_chan`.
- Do NOT implement `restore_proc_snap` or full FD/NS capture in this session — that is `P2B` on this same branch.
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~55k Tokens — Locate by Symbol Name)
1. `port/src/proc_mig.rs` (`ProcMigHooks`, `MigSegmentsLayout`, `AeadStageRecord`)
2. `port/src/pager_bridge.rs` (`BulkPageSegment`, `register_segment`, `unregister_process`, `pager_for`)
3. `x86_64/src/proc_mig.rs`
4. `x86_64/src/proc.rs`: grep & read `pub struct Segments`, `pub struct Proc`, `fn release_prev_proc`, `pub fn rfork_clone` (unwind order), and `exit` teardown
5. `x86_64/src/` user `#PF` handler (grep `pager_for` / `aead_fault` in `x86_64/src/`)
6. `x86_64/src/syscall.rs`: `fn sys_sleep` only

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: `Proc` Container & Quiesce Fields (`x86_64/src/proc.rs` & `syscall.rs`)
1. Add to `Proc`:
   - `pub is_mig_container: bool` (init `false`)
   - `pub freeze_interrupt: AtomicBool` (init `false`)
   - `pub mig_aead_stage: Option<Arc<Lock<ds::aead_pager::AeadStageTable>>>` (check exact `ds/src/aead_pager.rs` struct name — or integrate directly via `port::pager_bridge::BulkPageSegment`).
2. In `sys_sleep` (`x86_64/src/syscall.rs`): if woken while `proc.freeze_interrupt.swap(false, Ordering::AcqRel)` is true, record remaining ms and exit cleanly to the ring-3 return boundary where `frozen != 0` parks the thread with `blocked_in_kernel == false`.
3. Update `freeze_group` in `x86_64/src/proc_mig.rs`:
   - Reject `is_kproc`, `privatemem`, `Moribund`, `current_pid()`.
   - Wait off-CPU with a bounded spin budget, quiesce sleeping `blocked_in_kernel` threads via `freeze_interrupt`, and if any member remains `blocked_in_kernel == true` past the quiesce deadline, call `thaw_group(pid)` and return `Err("proc_mig: thread blocked in non-quiesceable kernel syscall")`.

### Task 2: `read_mig_segments` & `read_proc_mem` (`x86_64/src/proc_mig.rs`)
1. `read_mig_segments(pid)`: reject `privatemem`/`Moribund`/`is_kproc`; return `MigSegmentsLayout` from `build_segment_descs(proc.segments.as_ref())` + `heap`/`stack`/`tos` bounds + `image.entry()`.
2. `read_proc_mem(pid, offset, dst)`:
   - Require `offset % 4096 == 0`, `dst.len() > 0 && dst.len() % 4096 == 0`, `!privatemem`, `!is_kproc`.
   - Validate each `va` lies inside `proc.segments` (strictly `< USTACKTOP`).
   - If resident in `proc.pml4_pa`: copy 4 KiB via `phys_ptr(pa)` / `KZERO + pa` alias with explicit `// SAFETY:` comment.
   - Else if `Text`/`Rodata`/`Data` and `proc.text_source` is `Some`: read from `ByteSource::read_at` (zero-padding tail) without dirtying PTEs.
   - Else (`Bss`/`Stack`/`Tos` unmapped): zero-fill.

### Task 3: `create_mig_container`, `install_mig_segments`, `write_proc_mem`, `stage_aead_page`
1. `create_mig_container()`: allocate a new user `Proc` ("mig-container") with `state = ProcState::Blocked`, `frozen = FROZEN_PARKED`, `is_mig_container = true`, `blocked_in_kernel = false`, `on_cpu = false`, empty growable `FdGroup`/`Pgrp`/`EnvGroup`, fresh `pml4_pa` + `kstack`. **NEVER call `enqueue_ready`!**
2. `install_mig_segments(pid, layout)`: require `is_mig_container && frozen != 0`; validate `validate_dirty_segment_set(&layout.segments)` and `end <= USTACKTOP` (`0x0000_7fff_ffff_f000`); build `Segments` (`image`, `heap`, `stack`, `tos`, `attached`).
3. `write_proc_mem(pid, offset, src)`:
   - Require `is_mig_container && frozen != 0 && segments.is_some()`.
   - Allocate 4 KiB frames OUTSIDE `PROC_TABLE`!
   - Copy 4 KiB plaintext via `phys_ptr_mut(pa)`.
   - Enforce strict W^X leaf flags from `DirtySegmentDesc.seg_flags`: `READ|EXEC` -> `PTE_P | PTE_U` (no `PTE_W`, no `PTE_NX`); `READ` -> `PTE_P | PTE_U | PTE_NX`; `READ|WRITE` -> `PTE_P | PTE_U | PTE_W | PTE_NX`.
   - Record intermediate table pages in `proc.mapping_tables` and leaf mappings in `proc.mapping_log`.
   - If `va` was already mapped by an earlier pre-copy round in this container, swap in the new frame and zeroize + deallocate the superseded frame OUTSIDE `PROC_TABLE`.
4. `stage_aead_page(pid, rec)` + user `#PF` lazy-decrypt hook:
   - Stage sealed ciphertext frame in `mig_aead_stage` (zeroizing + freeing any overwritten pre-copy frame), and wire the user `#PF` path (alongside existing `pager_bridge::pager_for`) to claim, decrypt via `x86_64/src/aead_fault.rs`, map with exact W^X leaf, record in `mapping_log`, and resume ring 3.

### Task 4: `commit_mig_container` & Zero-Leak `reap_frozen_group`
1. `commit_mig_container(pid)`: verify `is_mig_container`, `segments.is_some()`, every family member has `!frame.is_null() && !blocked_in_kernel`. Under `PROC_TABLE`: clear `is_mig_container`, store `FROZEN_NONE`, `Blocked -> Ready`, drop `PROC_TABLE`, then `enqueue_ready` each member PID.
2. `reap_frozen_group(pid)`: refuse if any member is unfrozen or `on_cpu`; unwind in `rfork_clone`'s exact order:
   1. `rfmem_leave`
   2. `remove_proc_rmaps`
   3. `port::pager_bridge::unregister_process(p.pid)` + drain/zeroize/free `mig_aead_stage` OUTSIDE `PROC_TABLE`
   4. Drain `mapping_log` & free frames + `mapping_tables` OUTSIDE `PROC_TABLE`
   5. Drain & `close_chan` `fd_group` + `pgrp` OUTSIDE all locks
   6. `port::principal::exit(p.pid)`
   7. `release_proc_spaces`, `free_root_table_and_kstack`, `free_dead_slot`.

---

## RED-First Tests & Verification
Add unit tests in `x86_64/src/proc_mig.rs` verifying W^X PTE flag generation (`Text` never writable, writable segments set `PTE_NX`), container state guards (`commit`/`reap`), and overwrite frame release accounting.
Run TWICE consecutively:
```sh
cargo xtask check
cargo xtask clippy
cargo xtask build --arch x86-64 --config q35
cargo xtask test
```
Commit on `mig-x64` and list every new `unsafe` site (`file:line` + invariant) in your closing report.
