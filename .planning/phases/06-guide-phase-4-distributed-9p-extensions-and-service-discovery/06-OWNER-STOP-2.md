# Phase 6 — Owner Stop 2 (Wave 2)

**Date:** 2026-12-11.  **Scope:** plans 06-09, 06-10, 06-11.

**Read this with:** `06-WAVE-2-PORT-DIFF.patch` (`git diff
12bc766d..HEAD -- port/src/`, 19 files) and `06-11-SUMMARY.md`.

## What is green

- **06-09** (`DIST-01`, `DIST-02`, `DIST-05`) is complete: compound,
  stream credit/resume, 3-lane scheduling, reclaim and the grace sweep.
- **06-10** (`DIST-03`, `DIST-04`) is complete: the geometric spine,
  64-byte lease records, live two-session revoke/fencing, the client
  volatility cache, volatile unpadded data, 2 MiB promotion policy,
  silent-drop read deadlines and the star gate.
- **06-11 host semantics:** the union coordinator and route cache, the
  `MNT_MESH_SOFT` flag/behavior, the `#m` healthy-replica bitmap and the
  ring design plus safe ring protocol are pinned (13 new tests).
- Host 2,089/0/4 twice, `test-9p` 32 legs / 414 tests twice, check/clippy
  and both kernel builds rc=0; fixed and stream L2 gates pass.

## What is not green yet

- The live `/dev/mnt/<conn>/ring` node over `segattach(SG_SHARED, …)`.
- `Mnt` transport `rebind`/`endpoint` roaming with `Treclaim` replay and
  `Tstream` resume.
- The two-CPU `-smp 2` semantics gate (compound, stream, leases, union
  soft-mount bypass, link drop/heal, rebind, ring).
- Wiring the union coordinator into `namec::walk_one_union`.

`DIST-06`, `DIST-08` and `DIST-12` are deliberately **not ticked**.

## Decision requested

1. **Finish the live 06-11 items first** — ring node, rebind, union
   integration and the `-smp 2` gate — then re-present Owner Stop 2.
2. **Approve Wave 3 now** (`06-12` discovery) and carry the live 06-11
   items as Wave 2 debt.
3. **Review the Wave 2 diff first** and direct specific changes.

No push or Wave 3 work starts until the owner answers.
