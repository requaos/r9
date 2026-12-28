# Identity enrollment, certified sessions, login, and bounded migration

> **Status:** Partial; isolated host and ARM64 guest evidence is strong, but production activation, deployment custody, and general-process migration remain open.
> **Planning and execution:** 2026-12-15 to 2026-12-17.
> **Milestone boundary:** identity scaling, certified CPU/import sessions, per-login principal, persistent views, and a narrow live handoff.
> **Terminology boundary:** The v3 label belongs only to the identity-bearing migration path; it is not a successor profile for every identity protocol.
> **Verified against:** certified-listener activation, offline-enrollment client, live-handoff, and integrated wire-verification records, including `5fe2ee40`, `a52a3ab1`, `b2153ac5`, `8e817aa9`, and `db9de721`.

## Driving plan and event boundary

The desktop and mesh work needed identity that survived real login and revocation rather than a demo p9sk1 domain. The program added offline enrollment, witnessed publications, protected Factotum profiles, certified CPU/import listeners, per-login SID lifecycle, persistent rio views, and a deliberately narrow process handoff. It also measured optional sparse/LZ4 bulk transfer without making those modes default.

## Execution and actual outcome

- Added offline enrollment invitation and staging with independent trust records, QR/SAS verification, exact credential companions, and fail-closed substitution tests ([offline enrollment client record](../../../.planning/desktop-milestone/IS4-CLIENTS.md)). Host suites covered large UIDs, serial limits, cancellation, stale/replaced CRLs, and malformed files.
- Added witnessed issuer receipts, protected identity-store restart/rollback, full-u64 identity sets, expiry routes, and independent profile pins. Production secrets, accounts, and deployed storage were not fabricated.
- Added certified CPU/import listeners with dedicated accounts, protected Factotum agents, sealed attach, reverse cutover, idle revocation, and per-connection setup bounds ([certified-listener activation record](../../../.planning/desktop-milestone/IS4-ACTIVATION.md)). Desktop and Android FFI loopback interop passed; managed-device and production activation were not claimed.
- Added per-login 128-bit SID, `#c/principal`, session list/detach/attach/logout, generation-checked views, and administrative revocation. A name or SID alone grants nothing; the kernel binds the immutable identity block to a one-use capability.
- Added persistent rio: a detached guest compositor and a physical viewer with generation-scoped publication, input, and teardown. Live evidence used three distinct scanouts and restored the original shell.
- Implemented the v3 identity-bearing migration path for one single-threaded ARM64 register-only `migsum` job. Source/destination Factotum instances verify image, peer, policy, SID, membership, and single-use permits; source retirement precedes commit; heartbeat loss stops the remote job.
- Measured raw, sparse, and sparse+LZ4 streams across reconnect and rekey. LZ4 saved 98,695 bytes (43.82%) on each link for the executable workload, while the report explicitly declined to infer a speed ranking from two samples.

The final ARM64 HVF acceptance run checked native read/revocation, process and cold restart, independent SID lifetimes, two guest-to-guest transfers, and three scanouts. Another run passed six single-guest boots and two fresh pairs with logout and domain-revocation teardown.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | Enrollment codecs, identity-store rollback, Factotum/meshsession/cpusrv tests, desktop/Android FFI, wire measurements | Synthetic identities and host fixtures are not production custody. |
| QEMU aarch64 | Certified guest admission, revocation/restart, SID/view lifecycle, narrow identity-bearing handoff, and raw/sparse/LZ4 reconnects | Only the register-only `migsum` job is proven for the v3 identity-bearing migration path; general processes need other restore support. |
| QEMU x86_64 | Cross-checks and selected hosted mesh/auth/SMP gates | No equivalent full live-handoff acceptance sequence is claimed. |
| Minimega | None | Two-QEMU guest pairs are not minimega-fleet evidence. |
| Physical | None | No production deployment, managed Android device, or physical migration. |
| Production | Explicit opt-in adapters and isolated guests | Production listener activation, deployment custody, and coordinated cutover remain pending. |

The handoff favors no double execution over automatic recovery: after the source retires its job, a failed destination is not presented as transparent failover. The v3 identity-bearing migration path restores only validated instruction positions and a count/sum, never an arbitrary remote stack pointer, exception level, or return address.

## Deferrals and superseding decisions

- Production activation is deferred even though the isolated guest gate passed. The desktop test image's opt-in CPU-service launcher flag only suppresses the fixture launcher; it supplies no trust or credentials.
- General processes with stacks, heaps, open files, other architectures, and arbitrary return state remain outside the proven migration boundary.
- The [identity wire-format design record](../../../.planning/desktop-milestone/IDENTITY-WIRE.md) documents the variable-length credential and login records separately from fixed-size legacy certificate and Noise records; they must not be parsed with the old fixed-size assumptions.
- Harvey authsrv/keyfs/p9cr/cram/PAK was superseded by mesh domain authority. Routine RBAC mutation is not certificate revocation.
- Sparse and LZ4 remain explicit opt-in at both endpoints; raw is the default.

## Current documentation

- [Identity and credential formats](../../mesh/identity-and-credential-formats.md)
- [Discovery and enrollment](../../mesh/discovery-and-enrollment.md)
- [CPU service and remote execution](../../mesh/cpu-service.md)
- [Live process migration](../../architecture/live-process-migration.md)
- [Desktop applications and r9term](../../desktop/applications-and-terminal.md)

## Original records

- [Certified-listener activation and evidence boundary](../../../.planning/desktop-milestone/IS4-ACTIVATION.md)
- [Offline enrollment client record](../../../.planning/desktop-milestone/IS4-CLIENTS.md)
- [Live handoff and ARM64 guest acceptance record](../../../.planning/desktop-milestone/IS5-HANDOFF.md)
- [Integrated wire verification](../../../.planning/desktop-milestone/WC7-VERIFICATION.md)
- [Desktop milestone tracker](../../../.planning/desktop-milestone/TRACKER.md)
