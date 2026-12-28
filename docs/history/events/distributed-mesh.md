# Distributed mesh: authenticated transport, leases, discovery, and sealed demand paging

> **Status:** Partial; most distributed requirements have execution evidence, but the complete certified cross-architecture evidence path remains pending in the current requirements ledger and evidence is architecture/venue-specific.
> **Planning:** 2026-11-29 to 2026-12-10; execution 2026-12-08 to 2026-12-13.
> **Milestone boundary:** distributed 9P extensions and service discovery, not a uniformly complete cluster milestone.
> **Verified against:** the four dated owner-review records, `0601a74a`, and the current requirements ledger.

## Driving plan and event boundary

With native std and factotum available, the distributed program moved from wire codecs to real sessions: multi-lane AEAD, Noise identity, export/mount, distributed operations, soft unions, discovery, and finally sealed-frame demand paging. The owner explicitly placed the pager last, after live sessions existed, and kept software RAM encryption out of scope.

## Execution and actual outcome

- Implemented Control/Metadata/BulkPage key schedules, two-stage Header/Payload authentication, route headers, callback tags, extension zones, relative deadlines, and stateless capabilities.
- Added `Noise_IKpsk2`, fixed-profile 152-byte certificates, signed Roaring CRLs, factotum `noise_ik`, and `domctl` for CA/node/cert/CRL/inspect operations.
- Built `exportfs`, TCP/mesh `devmnt`, and `#m` export/mount. Two-guest aarch64 gates mounted and executed remote ELF64 over slirp, stream, vmnet, and a three-host VDE chain; certified CRL and live rekey variants followed.
- Added prefix-atomic compound, credit-controlled bidirectional streams with 4 KiB resume, timed reclaim, per-client leases/revocation, volatility caching, parallel soft unions, healthy replica sets, and a file-backed ring with a live consumer.
- Added legacy 9P bounce containment and `RFNOLEGACY` bit-18 enforcement.
- Implemented the signed 208-byte fixed-frame discovery beacon, `beacon` and `discover`, relay/anti-replay handling, 30 s unhealthy/330 s dead lifecycle, alternate-route recovery, roaming rebind, and CRL pruning. The live discovery gate closed its initial harness defects and passed twice on HVF and once on TCG.
- Implemented sealed `BulkPage` staging, single-decrypt CAS, retiring-generation drain, arch store/SIMD scrub, and remote exec text that faults lazily. Node B staged 45 pages and faulted before `hello from std`; rekey drained staged text before old keys were scrubbed.

The work exposed and fixed integration defects rather than merely collecting host passes: a deep bootstrap stack overflow, guest console backpressure, incorrect discovery RPC framing, per-peer session reuse, and the initial split where remote exec text still arrived on Metadata. The final remote-exec follow-up closed that last gap.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Thousands of host/wire tests, default and scalar backends, lease/union/discovery/pager pins | Host models do not prove routed datacenter discovery or all production mount policies. |
| QEMU aarch64 | Two/three-guest mount/exec, certified CRL/rekey, leases/ring, discovery, and sealed exec on HVF/TCG | Strongest evidence is aarch64; not every scenario ran on every accelerator. |
| QEMU x86_64 | Kernel builds and selected x86_64/CI mesh gates | The complete certified cross-architecture evidence path remains pending in the current requirements ledger; several x86_64 legs were initially committed for a Linux venue. |
| Minimega | No canonical experiment-matrix claim | These were standalone QEMU gates, not native minimega RON/gob scenarios. |
| Physical | None | No routed multi-switch fabric or physical NIC evidence. |
| Integration | Recorded owner reviews cleared each implementation wave and the final pager work | The complete certified cross-architecture evidence path is still pending even though many other distributed requirements are complete. |

The legacy gateway was explicitly a compatibility boundary, not a return to legacy authority. Bounce buffers are scrubbed and untrusted channels are refused under `RFNOLEGACY`. The sealed pager decrypts **wire ciphertext** on fault; it does not reintroduce private RAM encryption, PKEYs, shadow frames, or crypto `rfork` flags.

## Deferrals and superseding decisions

- The complete certified cross-architecture evidence path remains open. The current requirements ledger should be consulted before describing the distributed work as complete.
- Routed site-local datacenter discovery across multi-hop IPv6 fabrics and general zero-copy binary struct producers for `/proc`, `#G`, `/net`, and `telescope` remained later work; this event's discovery evidence is not a routed-datacenter claim.
- The fixed-size certificate and Noise records here are a named legacy profile. Later variable-length identity records are not a global byte-size replacement.
- An earlier unauthenticated discovery-beacon design was superseded by the signed fixed-frame beacon implemented here; current documentation carries the canonical `MeshBeacon` wire contract.
- The permission suites and the unified minimega matrix remained separate and pending.

## Current documentation

- [9P2000.aead protocol](../../protocols/9p2000-aead.md)
- [Mesh domains and domctl](../../mesh/domains-and-domctl.md)
- [Discovery and enrollment](../../mesh/discovery-and-enrollment.md)
- [Identity and credential formats](../../mesh/identity-and-credential-formats.md)
- [CPU service and remote execution](../../mesh/cpu-service.md)
- [Live process migration](../../architecture/live-process-migration.md)

## Original records

- [First-wave implementation and review record](../../../.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-OWNER-STOP-1.md)
- [Union/ring execution summary](../../../.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-11-SUMMARY.md)
- [Discovery execution summary](../../../.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-13-SUMMARY.md)
- [Sealed pager execution summary](../../../.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-14-SUMMARY.md)
- [Final closing review record](../../../.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-OWNER-STOP-4.md)
- [Current requirement traceability](../../../.planning/REQUIREMENTS.md)
