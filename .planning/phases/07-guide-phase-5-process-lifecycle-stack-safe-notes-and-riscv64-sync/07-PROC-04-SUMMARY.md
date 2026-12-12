# Phase 7 Part A — PROC-04, stack-safe note delivery

**Date:** 2026-12-12
**Branch:** `phase-07/stack-safe-notes` (worktree `/Users/neilskinner/code/r9-p07-notes`)
**Requirement:** PROC-04 — note delivery requires a genuine stack and checked
arithmetic keeps the frame strictly within stack bounds; forged non-stack
frames are refused.

## What changed

* `x86_64/src/notes.rs`, `aarch64/src/notes.rs` — new
  `#![forbid(unsafe_code)]` modules (mounted from `proc.rs` with
  `#[path = "notes.rs"]`).  They plan the donor note layout in checked
  arithmetic and accept it only when the whole `[final_sp, sp)` window lies in
  one writable stack extent:
  * the primary `segments.stack` window with the `Tos` page cut out (x86_64's
    Tos sits inside the stack window; aarch64's above it);
  * a writable attached segment with an `SG_RONLY` guard page immediately
    below it — the `std::thread` shape (`rt.rs` attaches `memory` then the
    guard at `base - page`).  RFSTACK may mark that segment shared, so the
    guard below, not the class bit, is the discriminator.
  Text, rodata, data, bss/heap, guard pages, Tos, unmapped holes, kernel VAs,
  wraparound and windows straddling a stack edge all fail the plan.
* `deliver_notes` (x86_64 `syscall.rs`, aarch64 `trap.rs`) re-checks the
  registered handler PC in executable text at delivery, computes no write
  until the plan passes, and kills the process with
  `note: bad note stack (stack spoofing refused)` (or the spoofed-handler
  message) on refusal.  The exact writable extent is stored in
  `Proc::note_stack`.
* `sys_noted`/`plan_noted` (both architectures) validate the saved
  Ureg/TrapFrame window against that exact `note_stack` band before reading
  it, and require the NCONT/NRSTR resume SP (pointer) or the NSAVE 32-byte
  homes to rest in it.  Exec resets the band.
* Note stack residency pages by the segment's own kind (attached pages are
  recorded/mapped as attached, not as the primary stack).

## Tests

Host pins (both arch crates) in `notes.rs` and the NOTED decision table:

* valid primary-stack delivery (top page and the window below the Tos page);
* valid `std::thread`-shaped attached stack above its guard;
* spoofed SP in heap, data, text, rodata, Tos, guard, unmapped, kernel VA,
  wraparound, stack-bottom straddle, Tos-edge straddle and thread-stack foot;
* spoofed handler PC in data, rodata, stack, heap, guard, unmapped, kernel,
  and zero (plus an odd-but-in-text x86_64 PC);
* off-stack saved-Ureg and resume-SP refusals;
* x86_64 integration through `dispatch_proc(NOTED)` proving a tampered
  `note_ureg` gets `-1` and the named memory is untouched.

In-guest (`synctest`, now 13 checks): a normal-stack wake note is answered
`NCONT` and the child continues; children that move SP into a heap allocation
or immutable static data and spin in NSEC are both killed by the kernel with
the bad-note-stack refusal.  `std::os::r9::notify` exposes the std handler so
a program can arm the path without a timed park.

## Verification (in `nix develop`, two consecutive passes)

Pass 1 and pass 2 each: `cargo xtask check` rc=0, `cargo xtask clippy` rc=0,
`cargo xtask test` rc=0 (aarch64 host crate 133/0 twice; new `proc::notes`
and `noted_plan_tests` green in both cfg runs), `cargo xtask build --arch
x86-64 --config q35cpu` rc=0, `cargo xtask build --arch aarch64 --config
virtshell` rc=0.  Logs: `/tmp/p07-verify-1.log`, `/tmp/p07-verify-2.log`.

Live:

* `nix run .#boot-r9-std-a64` passed twice consecutively — `synctest: ok
  note-stack-bounds`, `synctest: PASS 13 checks`; the capture shows pid 176
  (heap) and pid 177 (rodata) refused with `note: bad note stack (stack
  spoofing refused)` and the legitimate timed-park note checks still green.
* `cargo xtask boot-test --arch aarch64 --config virtnotes` reaches every note
  marker (`smokenote: got note smoke`, `smokenote: resumed`, `smokesleep: got
  note alarm`, `smokesleep: interrupted`) but the gate's final
  `all user processes exited` marker never arrives because the swap pager
  kproc (pid 2, `name=pager`) parks forever.  Reproduced identically on a
  clean `main` worktree at `36370f26`; this is pre-existing and outside
  PROC-04.

## Commits

* `9503682a` — `fix(notes): refuse note frames off a writable stack (PROC-04)`
* `a78a23dc` — `test(synctest): probe spoofed note stacks in the guest`

## Limits

* x86_64 host tests cannot execute on this aarch64-darwin host (no
  `x86_64-apple-darwin` std, no Rosetta).  The x86_64 kernel builds and both
  clippy legs pass; the x86_64 test module mirrors the aarch64 pins and runs
  in CI's x86_64 `cargo xtask test` leg.
* `cargo xtask test` regenerates a pre-existing `tools/r9term/Cargo.lock`
  drift (a `r9-draw` dependency already in the tree); the file was reverted
  and is not part of these commits.
