# Phase 6 — Owner Stop 2 (Wave 2)

**Date:** 2026-12-12.  **Status: CLEARED by the owner (decision 1).**
**Scope:** plans 06-09, 06-10, 06-11.

**Read this with:** `06-WAVE-2-PORT-DIFF.patch` (`git diff
12bc766d..HEAD -- port/src/`, 32 files) and `06-11-SUMMARY.md`.

## What is green

- **06-09** (`DIST-01`, `DIST-02`, `DIST-05`) is complete: compound,
  stream credit/resume, 3-lane scheduling, reclaim and the grace sweep.
- **06-10** (`DIST-03`, `DIST-04`) is complete: the geometric spine,
  64-byte lease records, live two-session revoke/fencing, the client
  volatility cache, volatile unpadded data, 2 MiB promotion policy,
  silent-drop read deadlines and the star gate.
- **06-11 union (`DIST-06`):** the coordinator, Roaring filters, route
  cache, `MNT_MESH_SOFT` degrade/bypass and the live `namec` wiring are
  in; the arch builds the table on `FrameStore<ArchFrames>`.
- **06-11 health (`DIST-12`):** `#m/healthy_replicas` and `#m/ctl health`
  are live and invalidate the generation on every transition.
- **06-11 ring (`DIST-08`):** `Class::Ring` + `segattach_fd` map the
  file-backed segment; `#m/<conn>/ring` is per connection; `MappedRing`
  and the `ring-serve` kproc consume the SQ/CQ through the arch word
  hooks; the L2 `stream` gate submits a descriptor and reaps the kernel
  completion.
- **06-11 rebind:** a fresh Noise session swaps in place, every active
  `Treclaim` is replayed, and each open `Tstream` resumes at its
  committed 4 KiB cursor.  `#m/ctl rebind <mount_id> <ip> <port>` dials
  the new endpoint.
- Host 2,379/0/4 twice, `test-9p` 32 legs / 422 tests twice, check/clippy
  and both kernel builds rc=0; fixed and stream L2 gates pass; the
  `-smp 2` `boot-r9-smp-stress` gate (with health + ring) passes twice.

## Residuals

- Authenticated UDP `MeshRouteHeader` endpoint roaming: the TCP rebind
  path is live; the Stage-1 + Stage-2 MAC source-endpoint update is a
  **pre-start gate for 06-13**.
- The per-probe soft-mount deadline landed in `ae9fe390`
  (`SOFT_PROBE_DEADLINE_MS`, bounded `devmnt` walks, cached-route
  failover); this residual is closed.

`DIST-06`, `DIST-08` and `DIST-12` are deliberately **not ticked** until
the owner clears this stop.

## Owner decision

The owner approved the Wave 2 diff and the push, cleared Owner Stop 2,
and directed Wave 3 to start with `06-12`.  The fd-based rebind surface
(`/dev/mnt/ctl rebind <node_id> <new_fd>`) is scheduled at the start of
`06-13`, and authenticated UDP endpoint roaming must complete before
`06-13` starts.  `DIST-06`, `DIST-08` and `DIST-12` are ticked.
