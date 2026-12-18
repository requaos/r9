# Wave 2 (`P2A`): `aarch64` Stacks/Tos, FDs & Namespace Restoration

* **Worktree / Branch:** `../wt-mig-a64` / `mig-a64` (continuing directly on top of `P1A`)
* **Exclusive Scope:** `aarch64/src/proc_mig.rs` (+ minimal `pub(crate)` visibility in `aarch64/src/{proc,trap}.rs` only if needed)
* **Parallelism:** Runs 100% in parallel with `P2B`, `P1C`, `P1D`, `P2C`.

## Hard Rules
- Edit ONLY files inside `aarch64/src/`. Do NOT touch `port/`, `x86_64/`, `sys/`, `gates/`, or `UNSAFE-AUDIT.md` (append any new `unsafe` sites `file:line` + invariant to your closing report for Wave 3).
- NEVER hold `PROC_TABLE`, `FdGroup`, `Pgrp`, or `EnvGroup` locks across `pagealloc`, TLB shootdowns, `ChunkReserve` allocation (`fdgrp::install_at`), `namec::close_chan`, or 9P RPCs.
- NEVER trust wire `SPSR_EL1` — ALWAYS restore `TrapFrame` through `TrapFrame::restore_from_saved` + `user_return_psr` (forcing EL0t, clearing DAIF/IL/SS) and verify `pc < USTACKTOP && sp < USTACKTOP`.
- Preserve `port::principal::check_member` on capture AND bind `PSNAP_WIRE_V3` principals via `port::principal::bind_migrated` + `p.user` on restore!
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~55k Tokens — Locate by Symbol Name)
1. `port/src/proc_mig.rs` (`ProcSnapData`, `SnapProcExt`, `ThreadExtMeta`, `SnapFdAux`, `SnapPipeState`, `NsMountEntry`)
2. `port/src/fdgrp.rs` (`fdgrp::install_at`, `copy_of`) & `port/src/principal.rs` (`bind_migrated`, `fork`, `exit`)
3. `aarch64/src/proc_mig.rs` (post-P1A version)
4. `aarch64/src/trap.rs` (`TrapFrame`, `restore_from_saved`, `user_return_psr`)
5. `aarch64/src/exec.rs` (`USTACKTOP`, `TOS_SIZE`, `TOS_CYCLEFREQ`, `raw_counter_freq()`)
6. `aarch64/src/proc.rs` (`rfmem_join`, `rfork_share_mapping`)

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: Complete `capture_proc_snap` on `aarch64`
1. Keep existing `port::principal::for_snapshot(pid)` + `check_member(identity, p.pid, &p.user)` checks across every family member, and assert every member has `frozen != FROZEN_NONE`, `on_cpu == false`, and `blocked_in_kernel == false`. Fail closed otherwise.
2. For every member thread (sorted by `pid`, leader at `slot = 0`):
   - Capture 280B `TrapFrame` + 528B `FpState` (`q0..q31`, `fpcr`, `fpsr`).
   - Populate `ThreadExtMeta`: `tid`, `flags` (`RFSTACK` from `proc.stack_shared`, `NOTIFIED`, `HAS_NOTIFY_HANDLER`), `notify_handler`, `note_ureg`, `note_stack`, `sleep_rem_ms`, `alarm_rem_ms`, `errstr`, `pending_notes`.
   - **Capture per-thread private 4 KiB `Tos` page** from THAT thread's `root_table` at `USTACKTOP - PAGE_SIZE_4K` (NEVER share leader's `Tos` across siblings).
   - If `slot > 0 && !proc.stack_shared`: capture that sibling's resident private `Stack` pages into `private_stack_pages`.
3. Classify every open FD in the growable `fd_group`:
   - Read `chan.shared_offset()` (NOT raw `chan.offset`!) and assign a shared `shared_off_group` ID whenever two open FDs point to the same `Arc::as_ptr` of `shared_off` (`dup()` semantics).
   - `DEV_MNT`: stateless cap -> `Stateless { cap }`; sealed stateful handle -> `Stateful { handle, lease_generation, volatility, chan_untrusted_wire }` + matching `u32` `mount_slot`.
   - `DEV_CONS` / `DEV_ROOT` / `DEV_ENV` / `DEV_DUP`: emit `LocalSynthetic` with accurate `dev_letter` + exact `chan.path` in `SnapFdAux` + `FD_FLAG_CEXEC` / `FD_FLAG_RCLOSE` / `FD_FLAG_UNTRUSTED_WIRE`.
   - `DEV_PIPE`: count references to `Arc::as_ptr(pipe)` inside the migrating group's `fd_group`(s); if `Arc::strong_count(pipe) > group_ref_count`, fail closed with `Err("proc_mig: pipe shared outside migrating group")`. Otherwise assign `pipe_group_id`, call `pipe.lock().snapshot_queues()`, and record `SnapPipeState` + `SnapFdAux { pipe_group_id, pipe_end }`.
   - Non-migratable local devices (`DEV_IP`, `DEV_ETHER`, `DEV_CAP`, external `DEV_PROC`): fail closed with `Err("proc_mig: unsupported local descriptor")`.
4. Populate `SnapProcExt`: `name`, `user` (`proc.user`), `argv`, `cwd` (`dot.path`), `root` (`slash.path`), `noattach` (`pgrp.noattach()`), `env` (all `(k, v)` from `env_group`), `segments`, `thread_ext`, `fd_aux`, `pipes`, plus `Pgrp::detailed_mount_snapshot()` into `ns_mounts` (`u32` `mount_slot`).

### Task 2: Complete `restore_proc_snap` on `aarch64`
1. Require `proc.is_mig_container && proc.frozen != FROZEN_NONE`; reject `snap.arch != MigArch::Aarch64` and `PRIVATE | NOSWAP`.
2. **Principal & Security Latch FIRST:**
   - Latch `proc.no_legacy = (snap.sec_flags & PROC_SEC_RFNOLEGACY) != 0`.
   - If `principal` / `login_bytes` is `Some` (`PSNAP_WIRE_V3`), bind via `port::principal::bind_migrated(pid, login_bytes)?` and set `proc.user` from `ext.user` (verifying match against the principal). If `None`, restore `proc.user` from `ext.user` (or default).
3. **Reconstruct Namespace:**
   - Build fresh `Pgrp::new()` and `slash = Some(devroot::attach())`.
   - Replay `snap.ns_mounts` in ascending order:
     - `DevAttach` (`#c`, `#p`, `#e`, `#l`, `#I`, `#s`, `#P`, `#m`): attach device, walk `mount_point`, `bind_reclaim` (close evicted chans outside lock).
     - `LocalBind`: walk `spec` and `mount_point`, `bind_reclaim`.
     - `Remote9p`: bind/attach target `Arc<Mnt>` session for `mount_slot` (enforcing `!proc.no_legacy || !untrusted_wire`).
   - If `ext.noattach`, call `pgrp.set_noattach()` AFTER replaying mounts!
   - Populate fresh `EnvGroup` with all `ext.env` pairs.
   - Walk `ext.cwd` inside the reconstructed `Pgrp` to install `proc.dot`.
   - Restore `proc.name` and `proc.argv`.
4. **Reconstruct Descriptors (Growable `FdGroup` via `fdgrp::install_at`):**
   - For each `SnapPipeState`, construct `Arc::new(Lock::new("pipe", Pipe::from_snapshot(...)?))`.
   - Track reconstructed `shared_off_group -> Chan` so FDs sharing an offset group use `Chan::dup` (sharing `shared_off: Arc<AtomicU64>`!).
   - Install every `SnapFdRecord` + `SnapFdAux` at its exact `fd` slot using **`port::fdgrp::install_at(&proc.fd_group, fd, &mut chan)`** (which grows the `ChunkedSlab` safely outside the `FdGroup` lock!).
   - Set `offset` (via `shared_off`), `mode`, `cexec`, and refuse `untrusted_wire` when `proc.no_legacy`.
5. **Reconstruct Threads (`0..snap.threads.len()`):**
   - Thread 0 populates leader container; threads `1..N` allocate sibling frozen containers sharing `pgrp`, `env_group`, `fd_group` (when `FD_FLAG_SHARED_FGRP`), `segments`, inheriting principal via `port::principal::fork(leader_pid, sibling_pid)?`, and sharing non-`Tos` (and `Stack` when `RFSTACK`) physical pages via `rfork_share_mapping` + `rfmem_join`.
   - For EVERY thread `t`:
     - Map private 4 KiB `Tos` page from `ext.thread_ext[t].tos_page` at `USTACKTOP - PAGE_SIZE_4K` and **re-stamp `Tos.cyclefreq` at `tos_va + 40`** to `crate::platform::timer::raw_counter_freq()`!
     - If `t > 0 && !RFSTACK`, map `private_stack_pages` privately.
     - Restore 528B `FpState`.
     - Plant `TrapFrame` at `kstack_top - size_of::<TrapFrame>()`, restore 280B via `restore_from_saved` + **`user_return_psr(saved_psr, 0)`**, verify `pc < USTACKTOP && sp < USTACKTOP`, set `proc.frame = ptr`, `proc.blocked_in_kernel = false`.
     - Restore `notify_handler`, `note_ureg`, `notified`, `note_stack`, `note_queue`, `errstr`, and `alarm_at` from `alarm_rem_ms`.
6. **Atomic unwind:** if ANY step fails, reap any newly spawned sibling containers (including `principal::exit`) before returning `Err`.

---

## RED-First Tests & Verification
Add host unit tests in `aarch64/src/proc_mig.rs` verifying:
- `user_return_psr` strips EL1/DAIF/SS bits on malicious snapshot registers.
- `Tos` `cyclefreq` re-stamping overwrites ONLY bytes `[tos_off+40..tos_off+48]` while preserving user TLS bytes.
- Multi-thread snapshot rejects `blocked_in_kernel == true`.
Run TWICE consecutively:
```sh
cargo xtask check
cargo xtask clippy
cargo xtask build --arch aarch64 --config virtshell
cargo xtask test
```
Commit on `mig-a64` and list any new `unsafe` sites in your closing report.
