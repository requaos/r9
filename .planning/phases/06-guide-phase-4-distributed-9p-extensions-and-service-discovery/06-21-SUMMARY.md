# Plan 06-21 — Operation-ID Wire, Durable Intent/Reply Journal, Backend Reconciliation, Replay & Whole-Compound Admission (`DIST-18`)

**Status (2027-01-01): OWNER APPROVED; LANDED ON `main` AND PUSHED TO `origin/main` AT `a00506ab` (FAST-FORWARD FROM `4213f043`). HOST/USERLAND/BUILD MATRIX GREEN TWICE CONSECUTIVELY AND LIVE TWO-VM aarch64 STREAM GATE GREEN TWICE CONSECUTIVELY. `06-22`/`06-24` NOT STARTED; `DIST-17`/`DIST-19` REMAIN FOR `06-24`.**

- **Work tree:** `/Users/neilskinner/code/r9-06-21-operation-id`, branch `fix/06-21-operation-id` at `a00506ab`, rebased onto `origin/main` `4213f043` (includes 06-20 x86_64 KVM quota gate results and `4adb09b1` shutdown-return clock-rollback fix); merged to `main` and pushed 2027-01-01.
- **Plan/contract:** `06-21-PLAN.md`, `06-21-RED.log`, `docs/protocols/9p2000-aead.md` §4.8/§8/§10.1/§11.3, `docs/mesh/domstate.md` §7, `docs/protocols/fixtures/d17-d31-contract-v1.json`.
- **Evidence boundary:** host/userland implementation and fault-injection evidence is distinct from live venue evidence. Existing certified `CERTIFIED_SERVER_FEATURES` remains `0x27` for pinned certified behavior; `CERTIFIED_SERVER_FEATURES_OPERATION_ID = 0x67` is opt-in when the journal-backed policy is selected.

## Delivered artifacts

### 1. Wire, feature and single classification
- `port/src/features.rs`: `FEAT_OPERATION_ID = 1 << 6` in `FEAT_KNOWN` with no new prerequisite closure; `CERTIFIED_SERVER_FEATURES_OPERATION_ID = 0x67`; `IMPLEMENTED_FEATURES` remains zero (opt-in policy only).
- `port/src/chan.rs`, `port/src/chan/tlv.rs`: `EXT_OPERATION_ID = 1 << 11`, `LEN_OPERATION_ID = 16`, `RECORD_OPERATION_ID = 24`; exact zero reserved/padding, nonzero 16-byte value, duplicate/order/trailing rejection; mask and encoded length accounting.
- `port/src/chan/wire.rs`: feature-gates the operation-ID record on negotiated bit 6, rejects it on every reply/control opcode, rejects a recognized record without bit 6, and subtracts the 24-byte record from `TWRITE`/`TSTREAM` request data capacity when negotiated.
- `port/src/operation.rs`: one central `classify_message`/`classify_compound_ops` (all `Topen` modes including read-only, `Tcreate`, zero/nonzero `Twrite`, `Tremove`, `Twstat`, ORCLOSE/unknown-provenance `Tclunk`, nonempty stream DATA, mutating compound, and all exempt operations), central `validate_operation_record`, `OperationKey`, `OperationHeader`, and golden canonical encoders/fingerprint `BLAKE3("r9 aead op fingerprint\0" || opcode_le_u16 || canonical_operation)`.
- Golden vectors pinned for Twrite/Topen/Tremove/Tcompound; transport tag/route/sequence/deadline/handle/session-version variants excluded from fingerprints.
- `sys/src/libstd_r9/examples/r9-9p/src/{fcall.rs,tlv.rs,operation.rs}` mirrors feature bit 6, the 24-byte TLV record, classification, validation, canonicalization and golden fingerprints; `client.rs` added `write_ext`; existing unknown-advisory tests moved from reserved bit 11 to unassigned bits 12/13.

### 2. Separate two-barrier operation journal
- `port/src/operation_journal.rs` (`#![forbid(unsafe_code)]`): exact `R9DSOPR\0` Intent/Completion/Fence codecs and fixture tamper/error pins; 4,096 record / 64 MiB reply / 16 MiB single-reply / 1 MiB canonical / 1,024-byte fence / 256×65,536-byte chunk bounds; unresolved intents never evicted; `MemoryJournalIo`; append-only `BlockJournalIo<D: DurableBlockDevice>` requiring durable capability, append and explicit barrier separated, torn-record/zero-padding validation.
- `OperationJournal`: `New -> InFlight -> Completed` + fenced states, single-flight duplicate join, fingerprint conflict before effects, semantic reply replay (wire type + body, never a sealed frame), explicit `NotApplied`/`Applied`/`RetryLater` reconciliation, completion-barrier failure fences entry/session while keeping unresolved intent, backup pending batches and replicated high-water mark tracking.
- Host journal tests in `port/tests/operation_journal.rs`: golden roundtrips, tamper/corruption rejection, two-barrier order, single-flight/conflict/replay, crash cuts (before intent, after intent/before effect, after effect/before completion record, completion present, barrier failure), NotApplied/Applied/RetryLater, bounds, backup batch drain, durable block device flush/torn record.

### 3. Session and backend integration
- `ExportSession` holds nonzero stable `export_id`/`logical_session_id` (operator override seam `set_operation_identity`), `session_version` starting at 1 and incrementing on same-node adoption/rebind, the journal plus pluggable `OperationJournalIo`, and `replay_operation_journal` scope-checked recovery.
- `ExportVfs` now exposes `mutation_support`, `begin_operation`, `finish_operation`, `reconcile_operation` with `ReconcileOutcome::{NotApplied, Applied(Vec<u8>), RetryLater}` and `BackendOperation` token/key/canonical context.
- Production/test backend disposition:
  - `SimpleVfs`: `Idempotent` — atomically records `(export_id, logical_session_id, operation_id)` → semantic reply and reconciles exactly; `write_calls` pin proves replay/reconcile does not reapply.
  - `ForwardVfs`: `Idempotent` only when the upstream negotiated `FEAT_OPERATION_ID`; records pending key/fingerprint, forwards each operation with its same ID, and reconciles unresolved writes by same-ID upstream write plus `Rsync` durability barrier; otherwise `Unsupported`.
  - `LoopVfs`, `ChanVfs`, `MeshNamespaceVfs`, `RootWatchVfs`, `aead_loop::batching::File`, `UpstreamExportClient` as a direct server backend, and test `ExportVfs` doubles: default `MutationSupport::Unsupported` → any AEAD mutation under bit 6 refuses with `operation id unsupported` before effect; reads/legacy sessions remain unaffected. Content comparison is never used as reconciliation.
  - Userland `Handler` has the matching default-refusal contract (`operation_idempotent`, `begin_operation`, `finish_operation`, `reconcile_operation`).
- Dispatch order for ordinary mutations: canonicalize/fingerprint/duplicate lookup → completed semantic replay before fresh RBAC/quota → reconcile `InFlight` → revalidate authority/reserve quota → intent barrier → backend `begin_operation` → backend apply once → reconcile actual charge/session result → backend `finish_operation` → semantic reply barrier → settle reservation once → response. Intent failure releases receipt with no backend call; completion failure after effect fences and emits `operation journal: session fenced` without false rollback.
- `port/tests/compound_quota.rs` session pins cover missing/unsupported/invalid IDs, same-ID replay with current tag, fingerprint conflict, old-feature refusal, write replay with `write_calls == 1`, completion-barrier fencing followed by fresh-session replay + backend `Applied` reconciliation without reapply, and unsupported backend refusal.

### 4. Whole-compound admission
- `port/src/exportfs.rs`: `COMPOUND_EQUOTA = 122`; `handle_compound_at` parses/validates shape/fence/certification, computes outer operation prep and completed/in-flight lookup/reconciliation before preflight, simulates `FID_CURRENT` cleanup in preflight without backend/hooks, precomputes every `FidAction` and whole-script quota/allowance receipts in order, and restores session state on refusal.
- Quota/allowance refusal returns `Rcompound.status = 122`, `num_completed = 0`, empty result stream, and zero `clunk_current`/VFS/FID/lease/stream/rename/metadata effects. Actual charges settle per completed op; failure of a later op rolls back its receipt and the unexecuted suffix; non-quota errors preserve completed-prefix status mapping. One outer operation ID journals/replays the whole compound outcome (`RCOMPOUND` semantic body).

### 5. Stream, burst and forwarding recovery
- Stream server reopen returns the existing persisted `committed` cursor and `credit` without resetting stream state; `devmnt::stream_open_at` adopts the server cursor/credit even when it differs from the requested offset. Stream write DATA mutations participate in operation-ID journaling/replay.
- `port/src/burst.rs`: journal version 2 records carry exact operation key (48 bytes) and 32-byte fingerprint with fixed v2 192-byte header, 136-byte pre-checksum prefix, payload after 192; legacy version-1/ID-less records are quarantined on open (`burst recovery: legacy record missing operation identity`) and never assigned fresh IDs; drain batches never merge distinct operation keys; burst watermark reclamation remains separate from the operation journal.
- `port/src/forward.rs`: `FORWARD_RECOVERY_VERSION = 2`; `ForwardWrite`/`ForwardWriteOp`/`ForwardRecoveryState` carry/preserve operation key and fingerprint; operation-tagged writes never coalesce and `preview_batch` pins separate ops; version-1 records lacking identity quarantine on restore; `UpstreamExportClient::write_with_operation` sends the exact ID when upstream bit 6 negotiated and records semantic replies; `ForwardVfs::reconcile_operation` uses same-ID upstream outcome plus durable sync before `Applied`.

### 6. Userland `r9-9p`
- New `operation.rs` and `journal.rs` (in-memory bounded journal with same key/fingerprint/replay/conflict/fence rules); `fcall.rs`/`tlv.rs` wire parity; `serve.rs` enforces classification/required/unsupported/invalid/conflict/replay around `step_ext_execute`, with inner compound frames routed through the raw executor under the single outer compound ID; `Handler` reconciliation contract; `operation_id_tests` pin missing/unsupported/conflict/replay and single handler-call proof.

## RED evidence

`06-21-RED.log` records the captured pre-GREEN assertion failures and test-update evidence, including:
- journal completion golden chunking mismatch and crash-cut barrier count `left: 1, right: 2`;
- userland TLV unknown-advisory tests failing as `Err("tlv: record type not in mask")` / `record type out of order` after bit 11 became typed;
- compound quota RED showing 3 completed operations instead of zero-effect status 122 and later same-ID replay `operation id conflict`;
- burst v2 crash recovery initially returning `left: 0, right: 3` before v2 header digest framing was fixed.

## GREEN evidence — host/userland/build

Rebased-tree host matrix re-verified twice green after syncing origin/main; raw logs retained at `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/v21-1798845310/` (driver `verify-06-21.sh`); both runs `FAIL=0`.

| Command | Run 1 | Run 2 |
|---|---|---|
| `cargo test -p port --test operation_id` | 4 passed / 0 failed | 4 passed / 0 failed |
| `cargo test -p port --test operation_journal` | 5 passed / 0 failed | 5 passed / 0 failed |
| `cargo test -p port --test compound_quota` | 4 passed / 0 failed | 4 passed / 0 failed |
| `cargo test -p port --test aead_semantics` | 16 passed / 0 failed | 16 passed / 0 failed |
| `cargo test -p port --test aead_p5b_burst` | 10 passed / 0 failed | 10 passed / 0 failed |
| `cargo test -p port --test aead_p6c_forward` | 11 passed / 0 failed | 11 passed / 0 failed |
| `cargo test -p port --test exportfs_rbac_reclaim` | 28 passed / 0 failed | 28 passed / 0 failed |
| `cargo test --manifest-path sys/src/libstd_r9/examples/r9-9p/Cargo.toml` | 110 passed / 0 failed | 110 passed / 0 failed |
| `cargo xtask test-9p` | 1,038 passed / 0 failed (86 blocks) | 1,038 passed / 0 failed (86 blocks) |
| `cargo xtask test-user` | 1,367 passed / 0 failed / 2 ignored (58 blocks) | 1,367 passed / 0 failed / 2 ignored (58 blocks) |
| `cargo xtask test` | 6,274 passed / 0 failed / 11 ignored (309 blocks) | 6,274 passed / 0 failed / 11 ignored (309 blocks) |
| `cargo xtask check` | exit 0 | exit 0 |
| `cargo xtask clippy` | exit 0 | exit 0 |
| `cargo xtask build --arch x86-64 --config q35cpu` | exit 0 | exit 0 |
| `cargo xtask build --arch aarch64 --config virtshell` | exit 0 | exit 0 |

Notes: `xtask/src/test9p.rs` now registers `operation_id`, `operation_journal` and `compound_quota` in `PORT_TESTS` (43 default/twin legs, 86 specs) and its generator/list count pins were updated. `aead_tlv.rs`, `aead_wire.rs`, `aead_p0_resilience.rs`, and userland `tlv.rs` pins were updated for the new typed bit-11 record/bit-6 feature (unknown-advisory test vectors moved to unassigned bits 12/13). Resolved r9-9p `crypto` dependency lockfile refresh across dependent example/tool workspaces. A transient linker failure from an interrupted concurrent build was cleared by `cargo clean -p port`; the final two complete consecutive runs above are green.

## GREEN evidence — live venues

Live venue run on the owner's aarch64-darwin host with `R9_ACCEL=hvf`:

| Command | Run 1 | Run 2 |
|---|---|---|
| `R9_ACCEL=hvf R9_GATE_OUT=... nix run .#boot-r9-mesh-two-vm-stream-a64` | PASS (`target/gates/op21-final1/`, 2027-01-01) | PASS (`target/gates/op21-final2/`, 2027-01-01) |
| `R9_ACCEL=hvf nix run .#boot-r9-mesh-two-vm-x64` | skipped (aarch64-darwin host; no x86_64-linux KVM venue) | skipped |

Captures retained at `target/gates/op21-final1/{node-a.log,node-b.log,node-a.out,node-b.out,node-a.stages}` and the run-2 sibling. Both runs reached `A: ok announce`, `B: ok mounted`, the canonical rhello/meshviz execution assertions, and `== mesh-two-vm-stream-a64 PASS (stream)` with no panic/CRL/export refusal marker.

Gate infrastructure adjustment required for the live venue: plan 06-20 made production `ExportInstance::load` require a trailing `quota=<config>` and load the signed domstate fixture; the existing two-guest mesh gate had no domstate service and failed closed with `mesh: certified export refused`. The gate now stages a generated signed fixture (`domstate fixture --out ... --loopback`, new optional flag preserving the default `169.254.9.11-13` endpoints) plus `/mesh/quota-a.cfg` (`slot=0`, `incarnation=101`, ample local grant), attaches three 8 MiB virtio-blk replica disks to Node A, binds the loopback interface with `127.0.0.11-13`, starts three `domstate serve` replicas on Node A, and passes `quota=/mesh/quota-a.cfg` to the export command. The client retries the initial mount while Node A's quota worker asynchronously acquires its first local allowance from the local quorum; after allowance acquisition the existing canonical mount/exec/ringtest assertions run unchanged. The same quota-fixture staging and loopback replica setup were added to the aarch64/x64 slirp scripts and `two-vm-virtionet.expect`; those slirp venues were not rerun here.

## Crash-boundary and recovery matrix

| Cutpoint | Evidence |
|---|---|
| Before intent append | `journal_failure_cuts_retain_or_fence_unresolved_intents`: append failure leaves zero records/no backend effect and quota rollback path |
| After intent barrier / before effect | Replay yields unresolved `InFlight`; backend `NotApplied` clears entry and allows one fresh same-ID apply |
| After effect / before completion append | Backend `SimpleVfs` holds applied semantic reply; fresh session replays committed intent, reconciles `Applied`, returns reply, `write_calls == 1` |
| After completion append / before response | Replayed journal finds completed reply and returns it under current tag/session keys without reapply |
| Completion barrier failure after effect | Session/entry fenced; unresolved intent retained; no ordinary rollback; fresh session reconciliation completes reply |
| Backend `RetryLater` | Journal fenced; unresolved intent retained; no blind replay |
| Backend unsupported | `operation id unsupported` before effect with quota rollback |
| Duplicate live / conflict | Single-flight `InFlight`/completed replay; same ID different fingerprint returns `operation id conflict` before quota/effects |
| Rebind/adoption | Same-node adoption increments session version and preserves export/session/journal records; failed adoption does not increment |
| Compound quota refusal | Status 122, zero completed/results/effects including implicit `FID_CURRENT`; retry same ID after allowance raise succeeds |
| Burst/forward restart | v2 key/fingerprint preserved; v1 ID-less records quarantine; distinct IDs never coalesce; forward uncertainty needs same-ID outcome + durable sync |

## Host-vs-live boundary, skipped venues, deviations

- **Live two-guest stream gate:** the live two-guest stream gate passed twice as above; it exercises the existing legacy certified two-guest path (`0x27` offer) now with the 06-20 quota/domstate fixture. Same-ID operation replay/rebind/restart assertions are **not** enabled in the live expect driver (the live kernel mesh client does not emit `EXT_OPERATION_ID`); those assertions and crash-boundary proofs are host/userland evidence in `operation_id`, `operation_journal`, `compound_quota`, `aead_semantics`, `aead_p5b_burst`, `aead_p6c_forward` and userland `r9-9p` tests only. No live operation-ID claim is made.
- **x86_64 live venue (`boot-r9-mesh-two-vm-x64`):** skipped on this aarch64-darwin host; existing `nix/gates/mesh-two-vm-x64.sh` and `gates/mesh/two-vm-virtionet.expect` remain the venue path (no x64 live result claimed).
- **Uncertified restart replay / cross-node journal adoption:** not claimed. Host journal and `BlockJournalIo` barrier/reconciliation tests prove the local system; operator-provisioned durable uncertified resume and replicated `06-19` backup high-water adoption remain gated, and no invented outcome is claimed when the local journal is lost before required backup.
- **Physical power-cut/venue durability:** `BlockJournalIo` exercises a fault-injecting durable block device with append/barrier separation and torn-record refusal; no physical `#S`/NVMe power-cut claim is made.
- **Production mutable backends:** all unsupported mutable implementations fail closed pre-effect under bit 6 as listed above; exact reconciliation is implemented for `SimpleVfs` and upstream-ID-aware `ForwardVfs`, not silently guessed for other backends.
- **Contract closure:** `autonomous: false`; stop for owner review. Do not start `06-22`/`06-24`; `DIST-17`/`DIST-19` remain open for `06-24`.
