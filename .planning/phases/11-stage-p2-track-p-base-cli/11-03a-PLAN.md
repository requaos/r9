---
phase: 11-stage-p2-track-p-base-cli
plan: 03a
type: execute
wave: 3a
depends_on:
  - "11-03"
files_modified:
  - port/src/devmnt.rs
  - .planning/phases/11-stage-p2-track-p-base-cli/11-03a-RED.log
  - .planning/phases/11-stage-p2-track-p-base-cli/11-03a-SUMMARY.md
  - .planning/phases/11-stage-p2-track-p-base-cli/11-KERNEL-TAG-DIFF.patch
autonomous: false
requirements:
  - CLI-05
estimate:
  tokens: 24000
  raw_tokens: 24000
  tasks: 3
  confidence: high
must_haves:
  truths:
    - "The client tag allocator issues only 0x0001..=0x7FFF, wraps 0x7FFF to 1, never issues 0 (invalid) or 0x8000..=0xFFFF (server callbacks, NOTAG)"
    - "A reply whose tag is 0x7FFF routes to its waiting slot; a reply whose tag is 0x8000 still queues as a server callback; the two spaces never collide"
    - "The 640-fork smoke sweep under the Rust echo completes on aarch64 and the whole smoke gate is green, proving the mount RPC churn no longer wedges"
    - "The kernel half is one port/src/devmnt.rs diff, shown first as 11-KERNEL-TAG-DIFF.patch, with no other kernel-side path"
  prohibitions:
    - statement: "No behaviour change beyond the tag partition: callback routing, NOTAG exchanges and the fid allocator stay as they are"
      status: resolved
      verification: the host pins for callbacks, Tversion/NOTAG and fids stay green; the diff touches alloc_tag and its test only
    - statement: "No push and no landing before the owner's word"
      status: resolved
      verification: the branch is local; 11-KERNEL-TAG-DIFF.patch is the review artifact
  artifacts:
    - path: "port/src/devmnt.rs"
      provides: "the client tag partition and its host pins"
      contains: "CLIENT_TAG_MAX"
    - path: ".planning/phases/11-stage-p2-track-p-base-cli/11-KERNEL-TAG-DIFF.patch"
      provides: "the one owner-visible kernel diff"
    - path: ".planning/phases/11-stage-p2-track-p-base-cli/11-03a-SUMMARY.md"
      provides: "the root cause, the fix, the sweep evidence and the venue"
  key_links:
    - from: "port/src/devmnt.rs::MntAlloc::alloc_tag"
      to: "port/src/devmnt.rs::Mnt::route"
      via: "client tags below 0x8000, callbacks at or above it; a client tag in the callback range would be queued, never routed to its slot"
---

<objective>
Fix the kernel limiter the `echo` swap exposed: the devmnt client tag allocator wraps at
`NOTAG - 1` (0xFFFE) and so issues tags inside the server-callback range
`0x8000..=0xFFFE`.  Phase 6's December-2026 wire partitions the tags —
client `0x0001..=0x7FFF`, callbacks `0x8000..=0xFFFE`, `NOTAG = 0xFFFF` — but
`alloc_tag` was never moved to the partition.  At about 32,768 mount RPCs the
next client tag is `0x8000`; its reply is queued as a callback, the waiting RPC
never completes, and the guest wedges fully idle.  The Rust echo's 286 KB image
(4,072-byte read chunks, ~72 Treads per exec) reaches that count at 433-435
sweep execs; Harvey's 62 KB echo did not.

Purpose: restore the tag partition and prove it with the existing 640-fork
smoke sweep.  Owner decision 2026-12-12: "Fix the kernel limiter now"; the
`port/src` diff is shown before landing, per the standing rule.

Output: the one-file fix, its host pins, `11-KERNEL-TAG-DIFF.patch`, the RED
log and the summary with the sweep evidence.
</objective>

<execution_context>
@/Users/neilskinner/.config/opencode/gsd-core/workflows/execute-plan.md
@/Users/neilskinner/.config/opencode/gsd-core/templates/summary.md
</execution_context>

<context>
@.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-03-SUMMARY.md
@.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-06-SUMMARY.md
@.planning/phases/11-stage-p2-track-p-base-cli/11-03-SUMMARY.md
@port/src/devmnt.rs
@gates/aarch64/smoke-r9.expect
</context>

<tasks>

<task type="auto">
  <name>Task 1: RED — the client tag partition and the routing collision, pinned on the host</name>
  <read_first>
    - port/src/devmnt.rs
    - .planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-03-SUMMARY.md
  </read_first>
  <files>port/src/devmnt.rs</files>
  <action>
    Add host pins in `devmnt.rs`'s test module, written first and captured failing in `11-03a-RED.log`:
    1. `client_tags_stay_below_the_callback_range`: allocate `0x8000` tags from a session and assert every one is in `0x0001..=0x7FFF`, that `0x8000` never appears, that the fifth allocation after `0x7FFB` is `0x7FFF` and the next is `0x0001` (the wrap), and that `0` never appears. On the current code this fails at allocation 32,768 with `0x8000`.
    2. `a_client_tag_at_the_top_routes_and_a_callback_tag_queues`: a session's `route` with a reply carrying tag `0x7FFF` reaches that tag's slot (build a slot with `MntSlot::new(0x7FFF)`, push it, route, assert the reply landed), while tag `0x8000` still queues via `take_callback`. This holds after the fix; write it with the first pin so the collision is explicit.
    Run `nix develop -c cargo test -p port devmnt::` and keep the failing output as `11-03a-RED.log`. Do not change the allocator yet.
  </action>
  <verify>
    <automated>nix develop -c cargo test -p port devmnt::client_tags_stay_below_the_callback_range 2>&1 | tail -20</automated>
    <automated>test -s .planning/phases/11-stage-p2-track-p-base-cli/11-03a-RED.log</automated>
  </verify>
  <acceptance_criteria>
    - The RED log shows the current allocator issuing `0x8000` and the test failing on it.
    - The callback-routing pin records that `0x8000` is a callback, not a client tag.
  </acceptance_criteria>
  <done>The tag-space collision is pinned red.</done>
</task>

<task type="auto">
  <name>Task 2: The fix — client tags 0x0001..=0x7FFF, callback and NOTAG space untouched</name>
  <read_first>
    - port/src/devmnt.rs
  </read_first>
  <files>port/src/devmnt.rs</files>
  <action>
    In `MntAlloc::alloc_tag`, introduce `pub const CLIENT_TAG_MAX: u16 = 0x7FFF;` beside `NOTAG` (or in the
    allocator's own doc) and wrap `if tag == CLIENT_TAG_MAX { 1 } else { tag + 1 }`. Update the
    `MntAlloc` doc to cite the December-2026 partition: client `0x0001..=0x7FFF`, server callbacks
    `0x8000..=0xFFFE`, `NOTAG = 0xFFFF` (`.planning/phases/06-…/06-03-SUMMARY.md`; 06-06's callback
    demux). Change nothing else: `route`'s callback arm, `NOTAG` exchanges, the fid allocator and the
    wire encoders stay as they are.
    Run `nix develop -c cargo test -p port devmnt::` (both new pins and the existing suite green),
    `nix develop -c cargo test -p xtask`, `nix develop -c cargo xtask check`, and the two clippy legs
    (`cargo xtask clippy --arch x86-64 --config q35cpu` on this host, `--arch aarch64 --config virtshell`).
    Commit the fix as one commit (`fix(devmnt): keep client tags below the callback range`), no AI
    attribution.
  </action>
  <verify>
    <automated>grep -c 'CLIENT_TAG_MAX' port/src/devmnt.rs # [HEAD=0 EXPECT>0]</automated>
    <automated>nix develop -c cargo test -p port devmnt::</automated>
    <automated>nix develop -c cargo test -p xtask</automated>
    <automated>nix develop -c cargo xtask check</automated>
  </verify>
  <acceptance_criteria>
    - The allocator never issues `0`, `0x8000..=0xFFFE` or `0xFFFF`; it wraps `0x7FFF` to `1`.
    - Every existing devmnt test, the xtask tests and the build are green; the clippy legs are rc=0.
  </acceptance_criteria>
  <done>The client tag partition is restored and pinned.</done>
</task>

<task type="auto">
  <name>Task 3: The live sweep, the one diff and the summary</name>
  <read_first>
    - gates/aarch64/smoke-r9.expect
    - nix/gates/smoke-r9.sh
  </read_first>
  <files>.planning/phases/11-stage-p2-track-p-base-cli/11-KERNEL-TAG-DIFF.patch, .planning/phases/11-stage-p2-track-p-base-cli/11-03a-SUMMARY.md</files>
  <action>
    Run the aarch64 smoke gate with the Rust echo image: `nix run .#boot-r9-smoke`, twice if the
    first is green, and require every stage including `sweep-loop` (640 `spawn` lines) and the fresh
    prompt after it. Record the stage lines and the count in the summary; the pre-fix wedge was
    433-435 execs, so a pass at 640 is the proof. If the gate finds a second limiter, record it and
    stop — do not extend the fix without the owner.
    Produce `11-KERNEL-TAG-DIFF.patch` as `git diff b7c8f0e9..HEAD -- port/src/devmnt.rs` (the
    phase base, so the diff is the kernel half alone), verify it names only `port/src/devmnt.rs`,
    and write `11-03a-SUMMARY.md`: the root cause (tag 0x8000 queued as a callback, the RPC waits
    forever), the 06-03 partition citation, the fix, the host pins, the sweep counts, the venue, and
    the fact that the owner approved the fix on 2026-12-12 and will see the diff before it lands on
    `plan-11-base-cli`.
  </action>
  <verify>
    <automated>nix run .#boot-r9-smoke</automated>
    <automated>grep -c 'sweep-loop' target/gates/smoke-r9/smoke-r9.log 2>/dev/null || true</automated>
    <automated>git diff --name-only b7c8f0e9..HEAD -- port/src/devmnt.rs | wc -l # [HEAD=0 EXPECT==1]</automated>
    <automated>test -s .planning/phases/11-stage-p2-track-p-base-cli/11-KERNEL-TAG-DIFF.patch</automated>
  </verify>
  <acceptance_criteria>
    - The 640-fork sweep and the whole smoke gate pass with the Rust echo on aarch64.
    - The kernel diff is one file, shown in the summary; no push and no landing before the owner's word.
  </acceptance_criteria>
  <done>The limiter is fixed, the sweep is green, and the one-file diff is ready for the owner.</done>
</task>

</tasks>

<threat_model>
## Trust Boundaries

| Boundary | Description |
|----------|-------------|
| client tag allocator → 9P reply router | a tag in the callback range is queued, not routed; the waiting RPC never completes |
| server callback → client queue | callbacks must keep their own space, distinct from every client request |

## STRIDE Threat Register

| Threat ID | Category | Component | Severity | Disposition | Mitigation Plan |
|-----------|----------|-----------|----------|-------------|-----------------|
| T-11-27 | Denial of Service | `MntAlloc::alloc_tag` / `Mnt::route` | high | mitigate | The client tag range is capped at `0x7FFF` and pinned over a full wrap; `0x8000` remains a callback |
| T-11-SC | Tampering | npm/pip/cargo installs | high | mitigate | No registry dependency |
</threat_model>

<verification>
- `nix develop -c cargo test -p port devmnt::`
- `nix develop -c cargo test -p xtask`
- `nix develop -c cargo xtask check` and both clippy legs
- `nix run .#boot-r9-smoke` — all stages, `sweep-loop`, twice if green
- `11-KERNEL-TAG-DIFF.patch` names only `port/src/devmnt.rs`
</verification>

<success_criteria>
- The client tag space is `0x0001..=0x7FFF`, the callback space `0x8000..=0xFFFE`, `NOTAG` `0xFFFF`.
- The 640-fork smoke sweep completes with the Rust echo on aarch64.
- One owner-visible `port/src/devmnt.rs` diff, no push, no landing without the word.
</success_criteria>

<output>
Create `.planning/phases/11-stage-p2-track-p-base-cli/11-03a-SUMMARY.md` when done.
</output>
