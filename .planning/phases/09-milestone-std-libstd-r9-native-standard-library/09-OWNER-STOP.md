# Phase 9 Owner Stop Package — `libstd_r9` Native Standard Library (`09-15`)

**Prepared:** 2026-12-10
**Phase:** 9 — Milestone STD (`libstd_r9` Native Standard Library)
**Plans executed:** 20 / 20 (`09-01`..`09-05`, `09-05b`, `09-06`..`09-19`)
**Requirements covered:** `STD-01`..`STD-07` and `STD-K01`..`STD-K06` — **13 / 13 complete and ticked**

---

## 1. The Overlay (`sys/src/libstd_r9/`) — Full Review Inventory

Upstream Rust `std` (pinned nightly `1.95.0-nightly`) with an in-tree Plan 9 syscall overlay — zero POSIX shim, zero libc, native static **ELF64** on both `x86_64-unknown-r9` and `aarch64-unknown-r9` (`STD-K06`).

- **Targets (`sys/src/libstd_r9/targets/`):** `x86_64-unknown-r9.json` and `aarch64-unknown-r9.json` (`"os": "r9"`, static `rust-lld`, `panic = "abort"`, software key-based TLS via Tos page, SSE on x86_64 / NEON on aarch64).
- **Linker scripts (`sys/src/libstd_r9/ld/`):** `x86_64-r9-user.ld` (entry `0x200000`) and `aarch64-r9-user.ld` (entry `0x10000`, `-zmax-page-size=4096`), emitting ELF64 with symbols and no DWARF (`cargo xtask symbolize <elf> <pc>...`).
- **Exact-string upstream edits (`xtask/src/std_overlay.rs`):** 33 counted anchor edits (28 selecting r9 arms/deps + 5 from `09-13`: `thread/lifecycle.rs` join answer, `sys/path/unix.rs` absolute path, and 3 heap-packet edits in `sync/mpmc/zero.rs`).
- **29 overlay source files under `sys/src/libstd_r9/overlay/files/std/src/`:**

| Class | Files | Unsafe Blocks | Unsafe Fns | Unsafe Impls | Extern / `global_asm!` | Enforcement |
|---|---|---:|---:|---:|---|---|
| Floor 1 | `sys/pal/r9/raw.rs` | 36 | 21 | 0 | — | `overlay_lints` (`// SAFETY:` / `# Safety`) |
| Floor 2 | `sys/pal/r9/rt.rs` | 23 | 4 | 2 | 2 `global_asm!` | `overlay_lints` (`// SAFETY:` / `# Safety`) |
| Floor 3 | `sys/alloc/r9.rs` | 14 | 4 | 3 | 1 `extern "C"` | `overlay_lints` (`// SAFETY:` / `# Safety`) |
| Floor 4 | `sys/pal/r9/mod.rs` | 1 | 4 | 1 | — | `overlay_lints` (`// SAFETY:` / `# Safety`) |
| Floor 5 | `sys/thread_local/key/r9.rs` | 10 | 4 | 0 | — | `overlay_lints` (`// SAFETY:` / `# Safety`) |
| Signature dirs (5 files) | `os/fd/{mod,owned,raw}.rs`, `os/r9/{mod,fs}.rs` | 0 | 8 | 0 | — | `#![deny(unsafe_op_in_unsafe_fn)]` + `SIGNATURES` |
| Safe backends (19 files) | `sys/{args,env,fs,pipe,process,random,stdio,thread,time}/r9.rs`, `sys/io/{error,is_terminal}/r9.rs`, `sys/net/{connection,hostname}/r9.rs`, `sys/pal/r9/{family,futex,os,r9err,waiters}.rs`, `sys/process/r9/waitmsg.rs` | 0 | 0 | 0 | — | `#![forbid(unsafe_code)]` (lint cap lifted by `RUSTC_WRAPPER`) |
| **Total** | **29 files** | **84** | **45** | **6** | **1 extern, 2 `global_asm!`** | **0 undocumented sites, 0 policy findings** |

Mechanical verification (`UNSAFE-AUDIT.md`): `nix develop -c cargo test --manifest-path xtask/Cargo.toml overlay_lints` passes 9/9 (`the_overlay_keeps_its_policy`), and `nix develop -c cargo xtask clippy` exits 0 under `clippy::undocumented_unsafe_blocks = "deny"`.

---

## 2. Kernel Changes Delivered by Phase 9

Every `port/src` change followed the diff-first owner approval rule and is already landed on `main`:

1. **Exit sweep (`09-02` x86_64, `09-03` aarch64 — `STD-K01`):** Deferred reap returns process table slots, root page tables, and kernel stacks (`aarch64/src/kstack.rs`), asserting empty mapping logs and empty `PageCache::rmap_count_for`. Proven past table capacity (2,176 forks on 2,048-slot x86_64 table; 640 forks on 512-slot aarch64 table).
2. **Wall clock, `#c/bintime`, and `port/src/tod.rs` (`09-04`, `09-10` — `STD-K02`, `STD-06`):** x86_64 RTC boot anchor + `tos->cyclefreq`; aarch64 EL0 counter (`CNTKCTL_EL1`) + `tos->cyclefreq` (`09-14`); native-endian 24-byte `#c/bintime` with Plan 9's three cons(3) writes under seqlock.
3. **`segattach`/`segdetach`/`segfree` & lazily shared segments (`09-05`, `09-05b` — `STD-K03`):** Slots 30–32 (`IG-D03` amended) on both arches; lock-free frame-backed shared segment object (`2 GiB` shared fork on `1 GiB` guest) backing `std::thread` stacks/guard pages and `std::alloc` `>= 2 MiB` shared arena (`09-17`).
4. **IPv6 TCP/UDP & `devip` concurrency (`09-06`, `09-12` + stress fixes — `STD-K04`, `STD-03`):** Bracketed & unbracketed IPv6 dials/UDP `headers` on `::1`; lost-wake fix, x86_64 millisecond sweep fix, four-tuple lingering-socket reuse, multi-waiter wake, and closed-peer connect wake.
5. **Process/exec & thread primitives (`09-11`, `09-16`, `09-13`, `09-14` — `STD-04`, `STD-05`, `STD-07`):** Exec note reset before close-on-exec sweep; `RFSTACK` (`1 << 19`) for `std::thread::scope`; `#p/<pid>/ctl` `waitstop` on both arches; shared `FdGroup` fixes (`pipe` atomic pair install, op-ref for `fstat`/`fwstat`/`seek`, `Arc::into_inner` last-sharer drain, interruptible `await`); aarch64 `sys_sleep` wake loop, Tos page moved above stack growth (`USTACKTOP - 8`), and 2 MiB promoted-block `pin_page` cover; x86_64 q35 timer tick aligned to 1 ms (`ac8d41bc`).
6. **Native static ELF64 loader (`09-18` — `STD-K06`, `IG-D02` amended):** Unified `port/src/image.rs` (`SegKind::Rodata`, up to 16 loads, W^X and malformed-ELF refusals by name) beside Plan 9 `a.out`; `xtask/src/elf2aout.rs` deleted.
7. **Kernel unsafe delta (`09-14`):** `aarch64/src/exec.rs` +1 documented `unsafe` block (`cyclefreq` write into Tos page; 293 -> 294); `x86_64` +0 (261), `port` +0 (68), `ds` +0, `crypto` +0. No new kernel floor module.

---

## 3. Verification Evidence on Final Tree

| Check / Gate | Arch / Accel | Result | Source / Notes |
|---|---|---|---|
| `cargo xtask check` | Host + x86_64 + aarch64 | PASS (rc=0) | Run 2026-12-10 on final tree |
| `cargo xtask clippy` | Workspace + kernels | PASS (rc=0) | `undocumented_unsafe_blocks = deny` |
| `cargo xtask test` | Host (incl. `overlay_lints`, `r9-9p`, `factotum`, `cmdlib`, `port`, `ds`, `crypto`, `aarch64`) | **1,855 passed, 0 failed, 4 ignored** | Run 2026-12-10 on final tree |
| `overlay_lints` suite | `sys/src/libstd_r9/overlay/` | **9/9 passed** (0 undocumented, 0 findings) | Run 2026-12-10 on final tree |
| `boot-r9-std-x64` | x86_64 `-smp 2` KVM & TCG | **355/355 stages PASS** | Landed in `09-13` (`09-13-SUMMARY.md`) |
| `boot-r9-std-suite-x64` | x86_64 `-smp 2` KVM (×2) & TCG | **29/29 binaries held** (`stdsuite` 137/0/15; upstream 28: 461/3/35) | Landed in `09-13`; q35 1 ms tick fix (`ac8d41bc`) resolves `mpsc::stress_recv_timeout_two_threads` tick aliasing |
| `boot-r9-std-a64` | aarch64 `-smp 2` HVF & TCG | **ALL PASS** (`rhello`, `thrtest` 25, `timetest` 11, `synctest` 12, `fstest` 32, `alloctest` 12, `proctest` 16, `nettest` 15, `srvtest` 28, `semrace`, `elftest`, `factotum` start) | Run 2026-12-10 (`09-14-SUMMARY.md`) |
| `boot-r9-std-suite-a64` | aarch64 `-smp 2` HVF & TCG | **29/29 binaries held** (`stdsuite` 137/0/15; upstream 28: 460/3/35, `run-time-detect` pinned 0) | Run 2026-12-10 (`09-14-SUMMARY.md`) |

---

## 4. Handoff to Phase 6 (`factotum` & Mesh Bringup)

Phase 9 delivers everything Phase 6's first consumer (`factotum`, `USER-05`) and subsequent mesh userland (`domctl`, `beacon`, `discover`) require:
- **Shipped and proven (`09-19`, `06-01`):** `std::os::fd`, `std::os::r9` (`bind`, `unmount`, `mount`, `rfork_self`, `post_service`, `fork`, `wait`, `OpenOptionsExt`, `PermissionsExt`), safe `r9-9p` (`#![forbid(unsafe_code)]`), and Rust `factotum` replacing Harvey's `/amd64/bin/hfactotum` on x86_64 (`cpu`, `auth`, `services`, `tier`) and staged on aarch64 `bootfs`.
- **Two open items carried out of Phase 9 into CI / Phase 6:**
  1. **x86_64 live gate verification of `ac8d41bc` (1 ms q35 tick):** `ac8d41bc` was committed on the arm64 Mac where x64 ISO tooling is unavailable; CI's `boot-r9-std-x64` / `boot-r9-std-suite-x64` jobs and the x86_64 Linux host confirm it live.
  2. **aarch64 `factotumtest` `p9any-p9sk1-tcp-authsrv` empty cap (`USER-05`):** First 4 of 12 checks pass on aarch64 (`rc-mounted-factotum`, `spawn-and-srv-mount`, `ctl-masking-and-delkey`, `pass-protocol`); `p9any-p9sk1-tcp-authsrv` returns `""` cap on aarch64 where x86_64 passes all 12. `USER-05` remains unticked until resolved in Phase 6.
  3. **Recorded kernel limits pinned in `stdsuite` (non-blocking, owner's discretion):** a `kill` note does not wake a thread parked in `rendezvous(2)` (`limit_a_kill_note_does_not_end_a_process_parked_in_rendezvous`); `wstat` is unimplemented across kernel devices; `sleep(2)` counts ticks from the current tick.
