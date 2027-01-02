# Plan 06-22 — Certified LIVE_SWAP Through `domstate` and Live `migd` (`DIST-20`)

**Status (2027-01-01): OWNER APPROVED; LANDED ON `main` AND PUSHED TO `origin/main` AT `44e18b93` (FAST-FORWARD FROM `6ab04bf0`). HOST/USERLAND/BUILD IMPLEMENTATION GREEN TWICE CONSECUTIVELY; LIVE CERTIFIED MIGRATION VENUE SKIPPED / NOT CLAIMED (RECORDED BELOW).**

- **Work tree:** `/Users/neilskinner/code/r9-06-22-live-swap`, branch `fix/06-22-live-swap` at `44e18b93`, based on `6ab04bf0` (includes landed 06-21 operation-ID journal); merged to `main` and pushed 2027-01-01.
- **Plan/contract:** `06-22-PLAN.md`, `06-16`/`06-19`/`06-21` contracts, `docs/mesh/domstate.md` §8, `docs/protocols/9p2000-aead.md` §13.2, `docs/architecture/live-process-migration.md`.
- **RED evidence:** `06-22-RED.log` (new/updated tests copied onto baseline `6ab04bf0` before production edits; missing APIs fail closed on baseline).
- **Evidence boundary:** host/model evidence below is not live migration evidence. The live certified migd/domstate three-replica venue was not extended or run in this pass; it is recorded skipped, and no live certified `LIVE_SWAP` claim is made.

## Delivered artifacts

### 1. Frozen ticket, canonical digests and transaction client
- `sys/src/lib/r9-domstate/src/record.rs`: canonical `caller_context_digest` (`r9 domstate caller ctx\0`), `fid_stream_state_digest` (`r9 domstate fid stream\0`), `live_swap_request_fingerprint` (`r9 domstate live swap\0`), `MigrationRecord::validate_request` and canonical trailing-digest validation; golden fixture checks pinned in `tests/records.rs`.
- `sys/src/lib/r9-domstate/src/client.rs`: `Client::{prepare_migration, commit_migration, abort_migration}` using the record's `prepare_request_id` and caller-supplied fixed commit/abort request IDs; retry tests pin stored-result behavior.
- `sys/src/libstd_r9/examples/domstate/src/service.rs`: `AuthenticatedCaller` now carries the authenticated full principal uid, initiating node/incarnation, source/destination credential verification flags, and the exact caller-context digest; only destination `migd` with the exact `svc://domstate/<domain>/<cluster>` WRITE scope and fresh flags may submit `MigrationPrepare`/`Commit`/`Abort` (service cluster test pins source initiation, anonymous, mismatched principal/digest, stale credentials/CRL and wrong incarnation refusing before propose).

### 2. Domstate migration transaction and atomic FID accounting
- `sys/src/libstd_r9/examples/domstate/src/state.rs`: Prepare validates canonical record/request-id binding, detached source session, source node/incarnation, ambiguity, journal high-water/unresolved-intent, source used-FID coverage and aggregate resource reservation bounds; Prepare quorum-commits the source fencing generation before returning the ticket.
- Commit atomically changes the quorum session's serving node/incarnation, advances session version and selector generation once, clears detached fields, and moves used stateful-FID accounting from the source node to the destination node with the aggregate total unchanged; Abort is valid only while prepared, releases the reservation semantics through terminal state, and leaves accounting unchanged. Used-FID accounting and snapshot round-trip are `node_used_fids`; state tests pin Prepare/Commit/Abort retries, wrong version/high-water, active/ambiguous/wrong-node/accounting-underflow rejections, and atomic move.
- `runtime`/`MeterSnapshot` records per-node used FIDs for the service; migration records remain the frozen 385-byte `R9DSMIG\0` layout (no ad hoc format).

### 3. Certified ticketed LIVE_SWAP at the export
- `port/src/reclaim_batch.rs`: canonical caller-context encoder and digest; `MigrationTicketInputs`, non-forgeable `ValidatedMigrationTicket`, `validate_migration_ticket` checking state/expiry/export/session/version/caller digest/request fingerprint/node+nonce/journal high-water+replicated prefix/fid-stream digest/resource vector, and `process_certified_live_swap_batch` requiring the validated ticket before Phase 1. Existing uncertified `process_live_swap_batch` is preserved as a separate path.
- `port/src/chan.rs` / `port/src/chan/tlv.rs` / `port/src/migration_wire.rs`: advisory `EXT_MIGRATION_TICKET` (bit 15) carrying the exact 385-byte ticket; existing batch layout, handoff proof formula, statuses and results are unchanged.
- `port/src/exportfs.rs`: explicit `MigrationLifecycle` (`Active → Quiescing → Fenced → Committed`, `Aborted` only from uncommitted); `MigrationManifest` covering open FIDs (handle/qid/object/open mode/format/lease/owner/quota tokens), stream state, lease generations/cohorts, deferred tags and canonical journal records plus stable digest and resource vector. `begin_migration_quiesce` uses `OperationJournal::migration_ready` (no fence/unresolved intent; required backup high-water), installs the explicit source fence before any local commit, validates tickets against the manifest/caller/journal, enforces duplicate LIVE_SWAP replay of the stored semantic reply (no second transfer), same-ID/different-fingerprint conflict, pre-commit rollback descriptor and source thaw, post-commit abort refusal and exact-once session version advance, and `adopt_migrated_export_state` transfers FIDs/formats/streams/leases/deferred/journal/quota state to the fresh destination without another version bump. Unticketed/invalid certified LIVE_SWAP remains rejected (existing `exportfs_multi_client` negative pin retained).
- `port/src/mesh/certified.rs`: listener lifecycle seams (`step_migration_quiesce`, `step_migration_fence`, `step_migration_install_ticket`, `step_migration_commit`, `step_migration_abort`, `step_migration_manifest`) keep all service I/O outside session locks.
- `port/src/operation_journal.rs`: `migration_ready(required_high_water_mark)` blocks fenced journals, unresolved intents and unreplicated journal prefixes.

### 4. Migd ticketed engine, transaction and source-proof ceremony
- `sys/src/libstd_r9/examples/migd/src/domstate.rs`: `MigratedSessionState` (FID handle/mode/format/offset/lease generation, streams credit/cursor, leases, quota debt/reservation identity, replay records/high-water) with canonical digest/resource vector; `build_ticket`; `MigrationTransaction` with fixed request IDs, idempotent Prepare/Commit/Abort, lost-reply reconciliation and committed/aborted transition enforcements.
- `sys/src/libstd_r9/examples/migd/src/engine.rs`: `MigrationAuthority` trait and `migrate_ticketed`: pre-copy/stop-copy/snapshot, complete manifest, quorum Prepare **before** proof minting or authoritative batch effects, source proof, ticketed batch validation of every active handle/lease generation, all fallible target validation before quorum Commit, then only prepared target activation and source reap; any pre-commit failure aborts the transaction, rolls back the target and thaws only the source. Existing legacy `migrate` path is preserved separately.
- `gates/mig/mig-two-vm-{a64,x64}.sh`: pass `-b 65535` to `mkpaqfs` so the existing `r9-rebuild` guest binary fits the image block table (harness fix only; gate still stopped in pre-check as recorded below).
- `sys/src/libstd_r9/examples/factotum/src/proto/migration.rs` (exported from `proto/mod.rs`): source-proof minter over the existing `"r9 live fid swap" || src || dst || nonce_le` keyed-BLAKE3 formula; raw capability stays inside the minter and only the 32-byte proof/ticket leave the source. Unit test pins formula parity.
- `sys/src/libstd_r9/examples/migd/src/os_backend.rs` / `vfs.rs`: production node identifiers are no longer hardcoded constants (`runtime_node_id` reads `R9_NODE_ID` or derives from local node facts; `OsTarget`/`RemoteTarget` have explicit `with_node_id` seam), and `MigrationConfig`/`MigFs` no longer default to the old fixed `[0x5a;32]` handoff key (defaults are zero, with ticketed authority proofs taking precedence).

### 5. Tests and RED/GREEN evidence
- New `port/tests/certified_live_swap.rs` (registered in `xtask/src/test9p.rs`; 44 legs / 88 specs): `CERTIFIED_LIVE_SWAP_VALID`, `CERTIFIED_LIVE_SWAP_NEGATIVE_CRL_TICKET`, `CERTIFIED_LIVE_SWAP_RETRY_ABORT` using a real certified `ExportSession` binding, sealed Control lane, real `R9DSMIG\0` ticket TLV and real two-phase batch; valid continuity, duplicate replay, conflict, old-source fence refusal, no revoke/unchanged lease generations, all ticket/CRL rejection classes with zero effects, pre-commit abort rollback/thaw, and version exact-once adoption.
- Domstate state/service tests and `migd/tests/migration.rs` ticketed/transaction tests as above; `factotum` proof unit test.
- `port/tests/aead_p0_resilience.rs` unknown-advisory sanity moved from now-typed advisory bit 15 to unassigned bit 14 (no assertion weakened).

## GREEN evidence — host/userland/build

Run twice consecutively on the final tree; raw logs retained under `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/v22/` (driver `verify-06-22.sh`), both runs `FAIL=0`.

| Command | Run 1 | Run 2 |
|---|---|---|
| `cargo test -p port --test reclaim_batch_test --test exportfs_rbac_reclaim --test exportfs_multi_client --test certified_live_swap` | 68 passed / 0 failed (4 blocks) | 68 passed / 0 failed (4 blocks) |
| `cargo test --manifest-path sys/src/lib/r9-domstate/Cargo.toml` | 4 passed / 0 failed | 4 passed / 0 failed |
| `cargo test --manifest-path sys/src/libstd_r9/examples/domstate/Cargo.toml` | 40 passed / 0 failed (8 blocks) | 40 passed / 0 failed (8 blocks) |
| `cargo test --manifest-path sys/src/libstd_r9/examples/migd/Cargo.toml` | 35 passed / 0 failed (5 blocks) | 35 passed / 0 failed (5 blocks) |
| `cargo test --manifest-path sys/src/libstd_r9/examples/factotum/Cargo.toml` | 99 passed / 0 failed / 1 ignored (4 blocks) | 99 passed / 0 failed / 1 ignored (4 blocks) |
| `cargo xtask test-9p` | 1,046 passed / 0 failed (88 blocks) | 1,046 passed / 0 failed (88 blocks) |
| `cargo xtask test-user` | 1,370 passed / 0 failed / 2 ignored (58 blocks) | 1,370 passed / 0 failed / 2 ignored (58 blocks) |
| `cargo xtask test` | 6,289 passed / 0 failed / 11 ignored (312 blocks) | 6,289 passed / 0 failed / 11 ignored (312 blocks) |
| `cargo xtask check` | exit 0 | exit 0 |
| `cargo xtask clippy` | exit 0 | exit 0 |
| `cargo xtask build --arch x86-64 --config q35cpu` | exit 0 | exit 0 |
| `cargo xtask build --arch aarch64 --config virtshell` | exit 0 | exit 0 |
| `cargo xtask std --arch x86-64 --program domstate` | exit 0 | exit 0 |
| `cargo xtask std --arch aarch64 --program domstate` | exit 0 | exit 0 |
| `cargo xtask std --arch x86-64 --program migd` | exit 0 | exit 0 |
| `cargo xtask std --arch aarch64 --program migd` | exit 0 | exit 0 |
| `cargo xtask std --arch x86-64 --program factotum` | exit 0 | exit 0 |
| `cargo xtask std --arch aarch64 --program factotum` | exit 0 | exit 0 |

`port/tests/certified_live_swap.rs` contributes the three frozen names `CERTIFIED_LIVE_SWAP_VALID`, `CERTIFIED_LIVE_SWAP_NEGATIVE_CRL_TICKET`, `CERTIFIED_LIVE_SWAP_RETRY_ABORT`; `xtask/src/test9p.rs` registers the new file and updates the leg/spec pins (44 legs / 88 specs).

## Live venues and skipped evidence

- **Live certified migration gate (`gates/mig/mig-two-vm-{a64,x64}.sh` with three-replica domstate fixture and certified export):** **SKIPPED / NOT CLAIMED** in this pass. The existing `migd --migrate` daemon/main path still speaks the separate legacy/classic memory/9P migration transport and has not been switched to a live authenticated domstate-authoritative-certified-export control client on both architectures; the two-VM migration harness has not been extended with the 06-19 three-replica fixture and certified export assertions. Therefore no live certified migration claim is made and `CERTIFIED_LIVE_SWAP_*` frozen names are host/userland evidence only in this summary.
- **Legacy aarch64 `mig-two-vm-a64.sh` harness attempt:** not a certified result and not counted as live migration evidence. The first attempt failed before boot because the existing `r9-rebuild` guest binary (4.4 MiB) exceeded `mkpaqfs`'s default 4 MiB block limit; the driver was updated to pass `-b 65535` in both architecture drivers. A retry booted both guests but stopped in the pre-check harness with `r9-cc: cc port read timed out` / `devvirtioport: host is not connected` before the orchestrator's migration scenarios ran; no gate stage result is claimed. This is a harness availability failure, not a host or live migration pass.
- **x86_64 KVM venue:** unavailable on this aarch64-darwin host (skipped; no result inferred).
- **Physical power-cut / NVMe durability / cross-node journal adoption / real restart replay:** not claimed; host journal/adoption evidence is in-process only.
- **Classic `RemoteTarget`/`MigFs` channel:** remains a separately documented legacy transport; it is not claimed to be sealed, certified, or authoritative for certified `LIVE_SWAP`.

## Remaining limits / review notes

- Owner review required; `autonomous: false`; no push, no 06-24 closure, `DIST-20` remains unticked for `06-24`.
- The live `migd` production migration command path and `gates/mig` drivers still need the certified domstate/certified-export wiring and three-replica fixture work before the live venue requirement of the plan can be considered satisfied; host ticketed engine/transaction/source-proof/export evidence is complete and green as recorded above.
- `06-15` remains set aside; no incident edits.
