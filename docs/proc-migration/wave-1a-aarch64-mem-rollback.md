# Wave 1 (`P1A`): `aarch64` Memory, Container, Quiesce & Rollback

* **Worktree / Branch:** `../wt-mig-a64` / `mig-a64` (branched from merged Wave 0)
* **Exclusive Scope:** `aarch64/src/{proc,proc_mig,fault,syscall}.rs`
* **Parallelism:** Runs 100% in parallel with `P1B`, `P1C`, `P1D`, `P2C`.

## Hard Rules
- Edit ONLY files inside `aarch64/src/`. Do NOT touch `port/`, `x86_64/`, `sys/`, `gates/`, or `UNSAFE-AUDIT.md` (record every new `unsafe` site `file:line` + invariant in your closing summary so Wave 3 reconciles `UNSAFE-AUDIT.md` with zero merge conflicts).
- ZERO new syscalls. Preserve existing `ChecksumResume` (`principal::take_resume`) path in `aarch64/src/syscall.rs` untouched!
- NEVER hold `PROC_TABLE` across `pagealloc::allocate_*`, `pagealloc::deallocate_*`, `port::smp::request_shootdown`, `ChunkReserve` allocation, or `namec::close_chan`.
- Do NOT implement `restore_proc_snap` or full FD/NS capture in this session — that is `P2A` on this same branch.
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~55k Tokens — Locate by Symbol Name)
1. `port/src/proc_mig.rs` (`ProcMigHooks`, `MigSegmentsLayout`, `AeadStageRecord`)
2. `port/src/pager_bridge.rs` (`BulkPageSegment`, `register_segment`, `unregister_process`, `pager_for`)
3. `aarch64/src/proc_mig.rs`
4. `aarch64/src/proc.rs`: grep & read `pub struct Segments`, `pub struct Proc`, `fn release_prev_proc`, `fn block`, `pub fn rfork_clone` (unwind order), and `exit` teardown
5. `aarch64/src/fault.rs`: grep `pager_for` / `sync_icache_user` to inspect the existing user `#PF` + `BulkPage` fault path
6. `aarch64/src/syscall.rs`: `fn sys_sleep` only

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: `Proc` Container & Quiesce Fields (`aarch64/src/proc.rs` & `syscall.rs`)
1. Add to `Proc`:
   - `pub is_mig_container: bool` (init `false`)
   - `pub freeze_interrupt: AtomicBool` (init `false`)
   - `pub mig_aead_stage: Option<Arc<Lock<ds::aead_pager::AeadStageTable>>>` (check exact `ds/src/aead_pager.rs` struct name — or integrate directly via `port::pager_bridge::BulkPageSegment` if cleaner!).
2. In `sys_sleep` (`aarch64/src/syscall.rs`): if woken while `proc.freeze_interrupt.swap(false, Ordering::AcqRel)` is true, record remaining ms (`sleep_until.saturating_sub(now)`) and exit cleanly to the EL0 return boundary where the `frozen != 0` check parks the thread with `blocked_in_kernel == false`.
3. Update `freeze_group` in `aarch64/src/proc_mig.rs`:
   - Reject `is_kproc`, `privatemem`, `Moribund`, `current_pid()`.
   - Wait off-CPU with a bounded spin budget.
   - If any member is `blocked_in_kernel == true` in `sys_sleep`, set `freeze_interrupt = true` and wake it so it parks cleanly at the EL0 boundary.
   - If any member remains `blocked_in_kernel == true` past the quiesce deadline, call `thaw_group(pid)` and return `Err("proc_mig: thread blocked in non-quiesceable kernel syscall")`.

### Task 2: `read_mig_segments` & `read_proc_mem` (`aarch64/src/proc_mig.rs`)
1. `read_mig_segments(pid)`: reject `privatemem`/`Moribund`/`is_kproc`; return `MigSegmentsLayout` from `build_segment_descs(proc.segments.as_ref())` + `heap`/`stack`/`tos` bounds + `image.entry()`.
2. `read_proc_mem(pid, offset, dst)`:
   - Require `offset % 4096 == 0`, `dst.len() > 0 && dst.len() % 4096 == 0`, `!privatemem`, `!is_kproc`.
   - For each 4 KiB page `va`:
     - Verify `va` lies inside `proc.segments` (refuse kernel VAs or unmapped holes).
     - If resident in `proc.root_table`: copy 4 KiB via kernel physical alias (`phys_to_virt(pa)`) with explicit `// SAFETY:` comment.
     - Else if `Text`/`Rodata`/`Data` and `proc.text_source` is `Some`: read from `ByteSource::read_at` (zero-padding tail) without dirtying PTEs.
     - Else (`Bss`/`Stack`/`Tos` unmapped): zero-fill.

### Task 3: `create_mig_container`, `install_mig_segments`, `write_proc_mem`, `stage_aead_page`
1. `create_mig_container()`: allocate a new user `Proc` ("mig-container") with `state = ProcState::Blocked`, `frozen = FROZEN_PARKED`, `is_mig_container = true`, `blocked_in_kernel = false`, `on_cpu = false`, empty growable `FdGroup`/`Pgrp`/`EnvGroup`, fresh `root_table` + `kstack`. **NEVER call `enqueue_ready`!**
2. `install_mig_segments(pid, layout)`: require `is_mig_container && frozen != 0`; validate `validate_dirty_segment_set(&layout.segments)` and `end <= USTACKTOP`; construct `Segments` (`image`, `heap`, `stack`, `tos`, `attached`).
3. `write_proc_mem(pid, offset, src)`:
   - Require `is_mig_container && frozen != 0 && segments.is_some()`.
   - Allocate 4 KiB frames OUTSIDE `PROC_TABLE`!
   - Copy 4 KiB plaintext via kernel alias.
   - Enforce W^X leaf PTE attributes from `DirtySegmentDesc.seg_flags`: `READ|EXEC` -> `Entry::ro_user_exec()`, `READ` -> `Entry::ro_user_data()`, `READ|WRITE` -> `Entry::rw_user_data()`.
   - **MANDATORY ARMv8 I-cache sync (WINDOWS #49):** for every `SegKind::Text` page, call `vm::clean_dcache_to_pou(kva, PAGE_SIZE_4K)` before mapping and `vm::invalidate_icache_all()` before returning.
   - If `va` was already mapped by an earlier pre-copy round in this container, swap in the new frame and zeroize + deallocate the superseded frame OUTSIDE `PROC_TABLE`.
   - Record every mapping in `proc.mapping_log`.
4. `stage_aead_page(pid, rec)` + `aarch64/src/fault.rs` hook:
   - Allocate frame OUTSIDE `PROC_TABLE`, write `rec.ciphertext`, insert into `mig_aead_stage` (zeroizing + freeing any overwritten pre-copy frame).
   - In `aarch64/src/fault.rs`: on translation fault for a `va` present in `proc.mig_aead_stage` (alongside existing `pager_bridge::pager_for`), claim & decrypt (calling `aead_fault::sync_icache_user` if `Text`), map with exact W^X leaf, record in `mapping_log`, and resume EL0.

### Task 4: `commit_mig_container` & Zero-Leak `reap_frozen_group`
1. `commit_mig_container(pid)`: verify `is_mig_container`, `segments.is_some()`, and every family member has `!frame.is_null() && !blocked_in_kernel`. Under `PROC_TABLE`: clear `is_mig_container`, store `FROZEN_NONE`, `Blocked -> Ready`, drop `PROC_TABLE`, then `enqueue_ready` each member PID.
2. `reap_frozen_group(pid)`: refuse if any member has `frozen == FROZEN_NONE` or `on_cpu == true`. For each member, follow `rfork_clone`'s exact unwind order:
   1. `rfmem_leave`
   2. `page_cache().remove_proc_rmaps(p.rmap_slot())`
   3. `port::pager_bridge::unregister_process(p.pid)` + drain `mig_aead_stage`, zeroize & deallocate frames OUTSIDE `PROC_TABLE`
   4. Drain `mapping_log`, unmap leaves, release frames via `release_user_page` / `deallocate_phys*` OUTSIDE `PROC_TABLE`
   5. Drain `fd_group` + `pgrp.take_mount_chans()`, `close_chan` OUTSIDE all locks
   6. `port::principal::exit(p.pid)` (cleans up any bound `PSNAP_WIRE_V3` principal!)
   7. `release_proc_spaces`, `free_root_table_and_kstack`, `free_dead_slot`.

---

## RED-First Tests & Verification
Write host unit tests in `aarch64/src/proc_mig.rs` verifying W^X leaf selection, `Text` I-cache flag triggering, container state guards (`commit`/`reap`), and overwrite frame release accounting.
Run TWICE consecutively:
```sh
cargo xtask check
cargo xtask clippy
cargo xtask build --arch aarch64 --config virtshell
cargo xtask test
```
Commit on `mig-a64` and list every new `unsafe` site (`file:line` + invariant) in your closing report.
