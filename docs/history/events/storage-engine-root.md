# Storage: virtio-blk, Venti/Fossil engines, disk index, and persistent root

> **Status:** Partial; persistent root and disk index closed on aarch64 evidence, while very-large-store and permission-suite work remains open.
> **Planning and execution:** 2026-12-07 to 2026-12-18.
> **Milestone boundary:** block device, Venti/Fossil engines, 64-bit geometry, disk-backed index, and persistent root have evidence; the manual very-large-store, long-name, and large-directory legs and the permission suites remain pending.
> **Verified against:** `9d617b6d`, `bd3990bc`, `2681d56e`, and the current requirements ledger.

## Driving plan and event boundary

Storage work proceeded from a real block device to content-addressed storage and a usable root filesystem. The early engine work deliberately used sparse host models for 64-bit geometry without pretending that they proved a 300 TiB guest. A later integration wave added the disk-backed index and persistent Fossil root that the initial RAM index could not sustain.

## Execution and actual outcome

- Implemented modern virtio-blk transport and Harvey-shaped `#S` (`sdctl`, `sdF<n>/{ctl,data}`, partitions, clipping and read-modify-write). Two-boot raw-image gates killed QEMU and compared every byte on x86_64 KVM/TCG and aarch64 TCG, including BARs and DMA pages above 4 GiB.
- Built the `venti` crate: BLAKE3 scores, 64-byte tags, Chained-TPHT index, checked 64-bit geometry, dedup, replay, write ordering, and corruption refusals. The 300 TiB sparse model has 4,955,731,456 super-blocks and exercises offsets past 32 bits without allocating the image.
- Built Fossil filesystem behavior, Son/Father snapshots, Zstd compression, per-arena Roaring GC, TRIM runs, and consolidation. GC aborts before mutation if any surviving root cannot be marked completely.
- Added mount/report and scale probes. The manual 300 TiB gate and exact 1 TiB read-back were implemented and host-selftested, but not run on a capable venue; the owner removed its CI job to keep CI fast and honest.
- Added `R9VIDX01` disk-backed score index with bounded hot RAM cache and tail-only replay, `mkfossil`, `fossil!` boot method, and daemon `--index` wiring.
- Integrated dual-disk `arenas+isect`: a 36 MiB-budget Fossil root mounted `fossil!#S/sdF0/data!#S/sdF1/data`, survived hard kills, reported `index=disk`, and preserved all burst and tail files bit-exactly on the second boot. The aarch64 gate passed twice; x86_64 BIOS/OVMF apps were wired for a Linux venue.

The initial in-memory index was explicitly partial: about 1.2 million entries at a 128 MiB budget against 4.96 billion blocks, returning `IndexFull` rather than silently dropping data. The disk index removed that architectural ceiling, but did not close the separate manual scale verification work.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Venti/Fossil unit/integration tests, mutation pins, 64-bit sparse geometry, GC and index models | Host sparse files are not guest scale evidence. |
| QEMU aarch64 | Raw disk persistence and two-boot dual-disk Fossil root twice | x86_64 BIOS/OVMF root runs remained venue-pending at this event. |
| QEMU x86_64 | `boot-r9-sd-x64` and high-frames persistence on KVM/TCG | The manual 300 TiB gate was not executed; the very-large-store, long-name, and large-directory checks remain pending. The storage-root ledger left BIOS/OVMF root legs venue-pending, while the launch-base baseline separately records KVM ×2, TCG ×1, and OVMF ×1 on 2026-12-18. |
| Minimega | None | Permission suites were untouched by the engine work. |
| Physical | None | No real NVMe power-cut or 300 TiB-backed filesystem evidence. |
| Integration | `9d617b6d` and merge `bd3990bc`; requirements-ledger update `2681d56e` | Later launch-base changes altered how root images are produced, not the underlying persistence evidence. |

The x86_64 root evidence is record-specific rather than uniform: the storage-root requirements ledger leaves BIOS/OVMF legs for a later venue, while the launch-base baseline records successful KVM, TCG, and OVMF runs on the same date. Preserve both boundaries instead of collapsing them into either “x86_64 unproven” or “all x86_64 root gates closed.”

The engine deviated from initial sketches where necessary: the tag region is zeroed incrementally rather than writing 4.9 GB at format, the minimum index budget is 32 MiB by the actual power-of-two formula, and consolidation feeds old blocks into the same TRIM plan so re-encoding does not leak space. These are implementation facts, not silent scope reductions.

## Deferrals and superseding decisions

- The very-large-store, long-name, and large-directory legs still require the manual very-large-store venue with a filesystem that can back the image and the unweakened read-back. The overall storage scale target stays open with them.
- The permission suites remain pending. Storage engine completion does not imply the permission matrix ran.
- PAQFS remains the small early-boot archive; it was not replaced conceptually by Fossil. The launch base later moved image creation and activation into declarative `r9Image`/`r9-rebuild`.
- The 64-byte tag has no nonce. An 80-byte alternative was recorded as a reversible design decision, not implemented.

## Current documentation

- [Fossil and Venti](../../storage/fossil-and-venti.md)
- [PAQFS and early boot](../../storage/paqfs-and-boot.md)
- [Packages, installation, and recovery](../../configuration/packages-and-installation.md)
- [Current status and roadmap](../../reference/status-and-roadmap.md)

## Original records

- [virtio-blk execution summary](../../../.planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-01-SUMMARY.md)
- [Venti foundation summary](../../../.planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-02-SUMMARY.md)
- [GC execution summary](../../../.planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-06-SUMMARY.md)
- [Scale-gate execution summary](../../../.planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-09-SUMMARY.md)
- [Storage-root plan and contracts](../../storage-root/README.md)
- [Integration closure plan](../../storage-root/wave-3-integration-closure.md)
- [Current requirements ledger](../../../.planning/REQUIREMENTS.md)
