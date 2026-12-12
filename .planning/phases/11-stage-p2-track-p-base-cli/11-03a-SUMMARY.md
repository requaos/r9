---
phase: 11-stage-p2-track-p-base-cli
plan: 03a
subsystem: kernel-devmnt
tags: [r9, 9p, devmnt, tags, callback-demux, limiter, sweep, tdd, owner-review]

requires:
  - phase: 11-stage-p2-track-p-base-cli
    provides: "the Rust echo swap and the recorded 433-435-exec sweep wedge (plan 11-03)"
  - phase: 06-guide-phase-4-distributed-9p-extensions-and-service-discovery
    provides: "the December-2026 wire's tag partition: client 0x0001..=0x7FFF, callbacks 0x8000..=0xFFFE, NOTAG 0xFFFF (06-03); the callback demux (06-06)"

provides:
  - "MntAlloc::alloc_tag wraps at CLIENT_TAG_MAX = 0x7FFF to 1; client tags never enter 0x8000..=0xFFFE or NOTAG, and 0 is never issued"
  - "the allocator doc cites the tag partition and names the 0x8000-as-callback failure"
  - "three host pins: the 0x8000-allocation/wrap pin, the top-client-tag routing + callback-queue pin, and the pre-existing callback pins left green"
  - "the aarch64 640-fork smoke sweep now completes with the Rust echo, twice: the limiter is gone"
  - "11-KERNEL-TAG-DIFF.patch: the one owner-visible port/src/devmnt.rs diff (107 lines, one file), not pushed, not landed"

affects: [11-04, 11-05, 11-06, 11-13]

actuals:
  tokens: 1211
  tasks: 3
  commits: 2
  plan_head_before: b9156758dbb1d13812de265d81d1ef53a78c9903
  plan_head_after: 96ce1b8ecf0eb9f541a80e9f3714f6e71a320453

tech-stack:
  added: []
  patterns:
    - "a tag-space partition pinned over a full 0x8000-allocation wrap, not just a boundary sample"
    - "the client/callback collision expressed as a routing pin: the top client tag lands in its slot while 0x8000 still queues"

key-files:
  created:
    - .planning/phases/11-stage-p2-track-p-base-cli/11-03a-RED.log
    - .planning/phases/11-stage-p2-track-p-base-cli/11-KERNEL-TAG-DIFF.patch
  modified:
    - port/src/devmnt.rs

key-decisions:
  - "alloc_tag wraps at CLIENT_TAG_MAX = 0x7FFF to 1; the old wrap at NOTAG - 1 issued 0x8000 at the 32,768th RPC, and route queues a reply with that tag as a callback, so the RPC waits forever"
  - "the partition is cited from 06-03's December-2026 wire (client 0x0001..=0x7FFF, callbacks 0x8000..=0xFFFE, NOTAG 0xFFFF); route's callback arm, NOTAG exchanges, the fid allocator and the wire encoders are untouched"
  - "the smoke proof is the existing 640-fork sweep with the Rust echo on aarch64/HVF, run twice green; no second limiter surfaced"
  - "the plan's prose 'the fifth allocation after 0x7FFB is 0x7FFF' is arithmetically off by one; the pin asserts the run 0x7FFC, 0x7FFD, 0x7FFE, 0x7FFF, 0x0001 (4th is the top, 5th is the wrap)"

patterns-established:
  - "a limiter exposed by a userland swap is fixed red-first in the kernel engine and proven by the live gate that wedged, never by a synthetic count alone"

requirements-completed: [CLI-05]

coverage:
  - id: D1
    description: "The client tag allocator issues only 0x0001..=0x7FFF, wraps 0x7FFF to 1, and never issues 0 or the callback/NOTAG space"
    requirement: CLI-05
    verification:
      - kind: unit
        ref: "nix develop -c cargo test -p port devmnt::push_tests::client_tags_stay_below_the_callback_range"
        status: pass
      - kind: unit
        ref: "nix develop -c cargo test -p port devmnt::"
        status: pass
    human_judgment: false
  - id: D2
    description: "A reply with tag 0x7FFF routes to its waiting slot; 0x8000 still queues as a server callback"
    requirement: CLI-05
    verification:
      - kind: unit
        ref: "nix develop -c cargo test -p port devmnt::push_tests::a_client_tag_at_the_top_routes_and_a_callback_tag_queues"
        status: pass
      - kind: unit
        ref: "nix develop -c cargo test -p port devmnt::push_tests::server_push_tags_are_queued_not_dropped"
        status: pass
    human_judgment: false
  - id: D3
    description: "The 640-fork sweep under the Rust echo completes on aarch64 and the whole smoke gate is green, twice"
    requirement: CLI-05
    verification:
      - kind: e2e
        ref: "nix run .#boot-r9-smoke (run 1 and run 2; 640 spawn lines in each capture)"
        status: pass
      - kind: integration
        ref: "nix develop -c cargo test -p xtask; nix develop -c cargo xtask check; cargo xtask clippy --arch x86-64 --config q35cpu; cargo xtask clippy --arch aarch64 --config virtshell"
        status: pass
    human_judgment: false
  - id: D4
    description: "One owner-visible port/src/devmnt.rs diff, not pushed and not landed, shown as 11-KERNEL-TAG-DIFF.patch"
    requirement: CLI-05
    verification:
      - kind: other
        ref: "git diff --name-only b7c8f0e9..HEAD -- port/src/devmnt.rs | wc -l == 1; 11-KERNEL-TAG-DIFF.patch is that diff"
        status: pass
    human_judgment: true
    rationale: "The owner approved the fix on 2026-12-12 and the standing rule requires the kernel diff be shown before it lands on plan-11-base-cli; landing is the owner's call."

duration: 6min
completed: 2026-12-12
status: complete
---

# Phase 11 Plan 03a: The devmnt client tag partition Summary

**`alloc_tag` now wraps at `CLIENT_TAG_MAX = 0x7FFF`, so the 32,768th mount RPC no longer issues `0x8000`, its reply routes to the waiting slot instead of the callback queue, and the 640-fork smoke sweep under the Rust echo completes twice on aarch64.**

## Performance

- **Duration:** 6min
- **Started:** 2026-12-12T06:07:19Z
- **Completed:** 2026-12-12T06:13:43Z
- **Tasks:** 3
- **Files modified:** 1 code file + 2 planning records

## Root cause

Phase 6's December-2026 wire partitions the tags — client `0x0001..=0x7FFF`,
server callbacks `0x8000..=0xFFFE`, `NOTAG = 0xFFFF`
(`.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-03-SUMMARY.md`
"Tags" bullet; 06-06's callback demux).  `Mnt::route` implements the demux
(`port/src/devmnt.rs`: `if (0x8000..=0xFFFE).contains(&tag)` → `callbacks`).
But `MntAlloc::alloc_tag` still wrapped at `NOTAG - 1` (`0xFFFE`), so its
32,768th allocation issued `0x8000` — the first callback tag.  The server's
reply to that RPC arrived with tag `0x8000`, `route` queued it as a callback,
the waiting slot never filled, and the RPC waited forever.  With the Rust
echo's 286 KB image (~72 `Tread`s per exec, `SYS_EXEC` staging the whole file
through the 9P client) the sweep crossed 32,768 mount RPCs at 433-435 execs —
exactly where 11-03's sweep wedged, fully idle.

## The fix

`port/src/devmnt.rs`, `MntAlloc::alloc_tag`:

```rust
a.next_tag = if tag == CLIENT_TAG_MAX { 1 } else { tag + 1 };
```

with `pub const CLIENT_TAG_MAX: u16 = 0x7FFF;` beside `NOTAG` and the
allocator's doc updated to cite the partition.  Nothing else changed:
`route`'s callback arm, NOTAG exchanges, the fid allocator and the wire
encoders are untouched.  The one-file diff is
`11-KERNEL-TAG-DIFF.patch` (`git diff b7c8f0e9..HEAD -- port/src/devmnt.rs`,
107 lines, one file) — not pushed, not landed; the owner sees it first.

## The pins (red first)

`11-03a-RED.log` keeps the failing run: on the unchanged allocator the
partition pin panics with **"the allocator issued 0x8000, in the
0x8000..=0xFFFF server-callback/NOTAG space"**.

- `client_tags_stay_below_the_callback_range` allocates `0x8000` tags and
  asserts none is 0 or `>= 0x8000`, and that after `0x7FFB` the run is
  `0x7FFC, 0x7FFD, 0x7FFE, 0x7FFF, 0x0001` (wrap to 1).
- `a_client_tag_at_the_top_routes_and_a_callback_tag_queues` builds a
  `MntSlot::new(0x7FFF)`, pushes it, routes a reply with tag `0x7FFF` and
  asserts it lands in the slot; then routes `0x8000` and asserts
  `take_callback` delivers it.  It passes before and after — it is the
  collision's explicit regression pin.

## Sweep evidence (the limiter is gone)

`nix run .#boot-r9-smoke`, two consecutive green runs:

- **Run 1** (06:09Z): `stage ok — sweep-fn-def`, `stage ok — sweep-loop`,
  `stage ok — restart-print`, `stage ok — restart-prompt`,
  `stage ok — sweep (640 processes born and exited in one boot at a 512-slot
  table)`, `smoke-r9: ALL STAGES PASS`; capture 23,671 lines, 640 `spawn`
  lines.  Throughout: banner, clock-bintime, smp-online, smp-shootdown,
  paqfs, stacksmoke, prompt, echo typed/answered/`echo -n` flush, ls, ps,
  cat + missing-file status, #c/sysname unset/written/read, DEL safety,
  pid-warning-absent, sysname-boot-line-absent, nic-bind,
  user-hooks-registered, no-unknown-device, no-unsupported-era.
- **Run 2** (06:12Z): identical stage list, ALL STAGES PASS; capture 23,432
  lines, 640 `spawn` lines.

Pre-fix wedge: 433-435 execs (11-03-SUMMARY §"The blocker").  Post-fix: 640
execs complete, twice.  **No second limiter surfaced.**

## Venue

Darwin/arm64, `virt,gic-version=3 accel=hvf cpu=host`, `-smp 2`, 1 GiB
(the gate's default HVF leg).  Kernel package:
`/nix/store/wqagp5dar8np62jzw832spc1qdbjncc4-r9-kernel-virt-96ce1b8/kernel-virt.elf`
— built from `96ce1b8`, i.e. this fix.  Image:
`target/images/aarch64/bootfs.paq`, sha256
`465dc23cc9794df583861027ff79377fee1f6688eeada401afde879e79e13671`, 166
members; `/arm64/bin/echo` is `source = "rust"` from
`target/std/aarch64/echo.elf` (11-03's swap, `xtask/manifests/arm64/bootfs.toml`).

## Host gates

- `nix develop -c cargo test -p port devmnt::` — 6 passed (both new pins and
  the pre-existing callback/routing/lease/deadline/scheduler pins).
- `nix develop -c cargo test -p xtask` — rc=0.
- `nix develop -c cargo xtask check` — rc=0.
- `cargo xtask clippy --arch x86-64 --config q35cpu` — rc=0.
- `cargo xtask clippy --arch aarch64 --config virtshell` — rc=0.

## Task Commits

1. **Task 1: RED — the tag partition pinned** — `a39ea0c4` (test)
2. **Task 2: the fix — `CLIENT_TAG_MAX` wrap + partition doc** — `96ce1b8e` (fix)
3. **Task 3: sweep + diff + summary** — this record commits as `docs(11-03a): …`

## Files Created/Modified

- `port/src/devmnt.rs` — `CLIENT_TAG_MAX`, the wrap, the allocator doc, the
  two host pins.
- `11-03a-RED.log` — the failing run naming `0x8000`.
- `11-KERNEL-TAG-DIFF.patch` — the one-file kernel diff for the owner.
- `11-03a-SUMMARY.md` — this record.

## Deviations from Plan

- **[Rule 1 — plan prose slip] "the fifth allocation after 0x7FFB is
  0x7FFF".**  Four allocations after `0x7FFB` reach `0x7FFF`; the fifth is
  the wrap to 1.  The pin asserts the full five-value run
  (`0x7FFC, 0x7FFD, 0x7FFE, 0x7FFF, 0x0001`), which covers the plan's
  intent (top reached, wrap to 1); no code impact.
- **No other deviations.**  No second limiter found; no other kernel-side
  path, manifest change, push or landing.

## Decisions Made

- Wrap at `CLIENT_TAG_MAX` (0x7FFF) rather than shrinking the callback
  space: the partition is the Phase 6 contract; the client allocator was
  the half that never moved.
- Keep the routing pin red-first alongside the allocator pin so the
  collision is explicit even though both `0x7FFF`-routes and
  `0x8000`-queues already held on the old code.

## Owner review

Owner decision 2026-12-12: "Fix the kernel limiter now."  Per the standing
rule, the `port/src` diff is shown first as `11-KERNEL-TAG-DIFF.patch`
(one file, 107 lines).  The branch is local (`plan-11-kernel-tags`, based on
the `plan-11-base-cli` tip); nothing is pushed and nothing lands on
`plan-11-base-cli` before the owner's word.

## Self-Check: PASSED

- Created files exist: `11-03a-RED.log`, `11-KERNEL-TAG-DIFF.patch`, `11-03a-SUMMARY.md`.
- Commits exist on HEAD: `a39ea0c4` (test), `96ce1b8e` (fix).
- `CLIENT_TAG_MAX` present in `port/src/devmnt.rs`; the phase-base diff names exactly one file (`port/src/devmnt.rs`).
