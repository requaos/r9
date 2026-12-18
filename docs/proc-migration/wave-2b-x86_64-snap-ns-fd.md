# Wave 2 (`P2B`): `x86_64` Stacks/Tos, FDs & Namespace Restoration

* **Worktree / Branch:** `../wt-mig-x64` / `mig-x64` (continuing directly on top of `P1B`)
* **Exclusive Scope:** `x86_64/src/proc_mig.rs` (+ minimal `pub(crate)` visibility in `x86_64/src/{proc,dat}.rs` only if needed)
* **Parallelism:** Runs 100% in parallel with `P2A`, `P1C`, `P1D`, `P2C`.

## Hard Rules
- Edit ONLY files inside `x86_64/src/`. Do NOT touch `port/`, `aarch64/`, `sys/`, `gates/`, or `UNSAFE-AUDIT.md` (append any new `unsafe` sites `file:line` + invariant to your closing report for Wave 3).
- NEVER hold `PROC_TABLE`, `FdGroup`, `Pgrp`, or `EnvGroup` locks across `pagealloc`, TLB shootdowns, `ChunkReserve` allocation (`fdgrp::install_at`), `namec::close_chan`, or 9P RPCs.
- NEVER trust wire `CS`/`SS`/`DS`/`ES`/`RFLAGS`/`RIP` — ALWAYS call `Ureg::force_user_return()` and verify canonical user `pc < USTACKTOP && sp < USTACKTOP`.
- Preserve `port::principal::check_member` on capture AND bind `PSNAP_WIRE_V3` principals via `port::principal::bind_migrated` + `p.user` on restore!
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~55k Tokens — Locate by Symbol Name)
1. `port/src/proc_mig.rs` (`ProcSnapData`, `SnapProcExt`, `ThreadExtMeta`, `SnapFdAux`, `SnapPipeState`, `NsMountEntry`)
2. `port/src/fdgrp.rs` (`fdgrp::install_at`, `copy_of`) & `port/src/principal.rs` (`bind_migrated`, `fork`, `exit`)
3. `x86_64/src/proc_mig.rs` (post-P1B version)
4. `x86_64/src/dat.rs` (`Ureg`, `force_user_return`)
5. `x86_64/src/exec.rs` (`USTACKTOP`, `seed_tos_va()`, `TOS_CYCLEFREQ`, `tsc_hz()`)
6. `x86_64/src/proc.rs` (`rfmem_join`, `rfork_share_mapping`)

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: Complete `capture_proc_snap` on `x86_64`
1. Keep existing `port::principal::for_snapshot(pid)` + `check_member(identity, p.pid, &p.user)` checks across every family member, and assert every member has `frozen != FROZEN_NONE`, `on_cpu == false`, and `blocked_in_kernel == false`. Fail closed otherwise.
2. For every member thread (sorted by `pid`, leader at `slot = 0`):
   - Capture 184B `Ureg` + 832B `FpState` (`fpsave.area`).
   - Populate `ThreadExtMeta`: `tid`, `flags` (`RFSTACK`, `NOTIFIED`, `HAS_NOTIFY_HANDLER`), `notify_handler`, `note_ureg`, `note_stack`, `sleep_rem_ms`, `alarm_rem_ms`, `errstr`, `pending_notes`.
   - **Capture per-thread private 4 KiB `Tos` page** from THAT thread's `pml4_pa` at `USTACKTOP - PAGE_SIZE_4K` (`0x0000_7fff_ffff_e000`).
   - If `slot > 0 && !proc.stack_shared`: capture that sibling's resident private `Stack` pages into `private_stack_pages`.
3. Classify every open FD in the growable `fd_group` identically to `P2A`:
   - Read `chan.shared_offset()` + `shared_off_group` ID for `dup()`'d FDs.
   - `DEV_MNT` (`Stateless` vs `Stateful` + `u32` `mount_slot`), `DEV_CONS`/`DEV_ROOT`/`DEV_ENV`/`DEV_DUP` with exact `chan.path` in `SnapFdAux`, intra-group `DEV_PIPE` (fail-closed if `Arc::strong_count(pipe) > group_ref_count`), fail-closed on local `DEV_IP`/`DEV_ETHER`/`DEV_CAP`/external `DEV_PROC`.
4. Populate `SnapProcExt` (`name`, `user`, `argv`, `cwd`, `root`, `noattach`, `env`, `segments`, `thread_ext`, `fd_aux`, `pipes`) and `Pgrp::detailed_mount_snapshot()` into `ns_mounts`.

### Task 2: Complete `restore_proc_snap` on `x86_64`
1. Require `proc.is_mig_container && proc.frozen != FROZEN_NONE`; reject `snap.arch != MigArch::X86_64` and `PRIVATE | NOSWAP`.
2. **Latch `proc.no_legacy = (snap.sec_flags & PROC_SEC_RFNOLEGACY) != 0` FIRST**, and bind `PSNAP_WIRE_V3` principal via `port::principal::bind_migrated(pid, login_bytes)?` + `proc.user`.
3. Reconstruct `Pgrp` (replaying `ns_mounts` in order via `bind_reclaim`, closing evicted chans outside lock, setting `pgrp.set_noattach()` after replay if `ext.noattach`), `EnvGroup`, `slash`, `dot` (`cwd`), `name`, `argv`.
4. Reconstruct growable `FdGroup` via `port::fdgrp::install_at` (`Pipe::from_snapshot` shared `Arc`s, `shared_off_group` `Chan::dup` preservation, `LocalSynthetic` path walks, `DEV_MNT` `Stateless`/`Stateful` with `RFNOLEGACY` check, `offset`/`mode`/`cexec`).
5. Reconstruct threads `0..N`:
   - Leader uses container; siblings `1..N` allocate frozen sibling containers sharing `pgrp`/`env_group`/`fd_group` (when `FD_FLAG_SHARED_FGRP`)/`segments`, inheriting principal via `port::principal::fork(leader_pid, sibling_pid)?`, and sharing `RFMEM` pages via `rfork_share_mapping` + `rfmem_join`.
   - For EVERY thread `t`:
     - Map private 4 KiB `Tos` page at `USTACKTOP - PAGE_SIZE_4K` and **re-stamp `Tos.cyclefreq` at `seed_tos_va() + TOS_CYCLEFREQ`** with `crate::platform::q35::timer::tsc_hz().unwrap_or(0)`!
     - If `t > 0 && !RFSTACK`, map `private_stack_pages` privately.
     - Restore 832B `fpsave.area` (sanitizing XSAVE header & MXCSR reserved bits so `XRSTOR`/`FXRSTOR` can NEVER `#GP`!).
     - Plant `Ureg` at `kstack_top - size_of::<Ureg>()`, call **`Ureg::force_user_return()`**, verify `pc < USTACKTOP && sp < USTACKTOP`, set `proc.frame = ptr`, `proc.blocked_in_kernel = false`.
     - Restore `notify_handler`, `note_ureg`, `notified`, `note_stack`, `note_queue`, `errstr`, and `alarm_at` from `alarm_rem_ms`.
6. Atomic unwind of any sibling containers (including `principal::exit`) on any error.

---

## RED-First Tests & Verification
Add host unit tests in `x86_64/src/proc_mig.rs` verifying `Ureg::force_user_return()` strips ring-0 `CS`/`SS`/IOPL/`IF=0`, `MXCSR` sanitization prevents `#GP`, `Tos.cyclefreq` re-stamping preserves TLS bytes, and `blocked_in_kernel == true` fails closed.
Run TWICE consecutively:
```sh
cargo xtask check
cargo xtask clippy
cargo xtask build --arch x86-64 --config q35
cargo xtask test
```
Commit on `mig-x64` and list any new `unsafe` sites in your closing report.
