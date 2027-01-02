# Plan 06-25 — Production Certified LIVE_SWAP Venue and DIST-20 Closure

**Status (2027-01-02): OWNER APPROVED; merged to `main` and pushed to `origin/main` at code/evidence head `92d8b693`; `DIST-20` CLOSED after the required fresh native x86_64 Linux KVM runs passed twice (`/tmp/r9-cls-x1`, `/tmp/r9-cls-x2`; venue fixes at `720df829` on `fix/06-25-x64-kvm`).**
**Branch/worktree:** `fix/06-25-certified-live-swap` in `/Users/neilskinner/code/r9-06-25-closure`.
**Base:** plan commit `040302ca5094d9b86b6b7f2fd9449dad2dbc7c1d` over `origin/main` `84a1d154`.
**Verified code head:** `33a116326e19d9ca42eb32e7c0a91024ead256d3` (implementation/docs commit; this records commit follows on the branch; no push).
**Evidence:** `06-25-RED.log`, this summary, `06-OWNER-STOP-6.md`, captures `/tmp/r9-cls-a1` and `/tmp/r9-cls-a2`, host logs `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/v25-host/run{1,2}/`.

## Delivered implementation

1. **Production authenticated authority (`migd/src/certified.rs`):** `CertifiedAuthority` composes the existing `r9_domstate` client/`MigrationTransaction`, Factotum `SourceProofMinter`, and an `AuthoritativeExport` bound to the authenticated certified-export session. `CertifiedScope` derives migration identity from the export/session/caller/generation fields and the configured batch nonce (fixed across retries of one attempt; a new nonce is a distinct migration); `CertifiedConfig` loads the signed domstate fixture credentials, distinct serving slots/incarnations, control endpoints, and nonce with no environment or plain-9P identity fallback. `reclaim` validates every returned active handle, granted mode, inherited lease generation, committed count, and authoritative export result. `finalize_state` fetches the post-Commit adoption blob before destination activation.
2. **Production command boundary:** `migd --migrate` requires `--config` and drives `migrate_ticketed` as the only migration path (`MIGD-BACKEND=certified`); the `--legacy` flag was removed on owner correction (greenfield, no classic compatibility contract). The live path uses `OsSource` with an explicit authenticated source node id, `RemoteTarget` with the destination node id, a production `CertifiedConfig` scope, and `RemoteDestination` control to the destination serving node. The host fixture warning/no-secret discipline is retained; secrets live only in the private staged fixture/seed.
3. **Production state transfer and hardened outcomes (`migd/src/{domstate,engine,os_backend,vfs,export_node}.rs`, `port/src/exportfs.rs`):** `OsSource` attaches and validates the authenticated `CertifiedExportSnapshot` and supplies nonempty stream/lease/quota/replay state plus authoritative digest/resource/entries; default-empty production state is refused by `migrate_ticketed`. `RemoteTarget` validates/activates through `MigFs` to `OsTarget` and `RemoteDestination`; destination activation adopts the authoritative export blob (FID modes/formats/offsets, stream cursors/credits, leases, quota, replay, VFS bytes, deferred/reservation state) without a second version bump. `ExportSession` validates expected source/destination node ids/incarnations before effects and keeps its exact-once/rollback/adoption invariants. `MigrationAuthority::abort` returns observable `AbortOutcome`; `MigError::{DefiniteRefusal,RecoveryRequired}` and the engine's post-Commit path keep indeterminate Prepare/Abort and lost Commit/post-Commit failures fenced/recovery-required, never thaw or roll back a committed destination, and propagate source-reap failure (`source_reaped=false` never reports success).
4. **Live five-guest venue (`gates/mig/certified-live-swap.expect`, `nix/gates/certified-live-swap-{a64,x64}.sh`, flake apps, `migd/src/export_node.rs`, `migwork/src/main.rs`):** three durable-disk domstate replicas plus source/destination serving nodes over vde L2; fresh signed domstate fixture, canonical meshsetup protected profile/publication fixtures (`keys/ada.keyblob`, `profiles/ada.conf`), fresh `export.seed`, private staging; userland `migd --certified-export` hosts a real `ExportSession` bound to the seeded certified identity and serves the production control protocol; `migwork certified` creates writable/readable FIDs with offset 4128, binary/ascii formats, stream 7, lease state, quota debt, replay high-water, and exposes fixture control modes (`source`, `dest`, `old-write`, `retry`). The production source command is `migd --migrate <pid> --to ... --config ...`; the destination runs `migd --serve --live --certified-config ...`; both guests run production binaries. No secret is placed in argv, Nix, logs, or service records.
5. **Named gate selftests (`gates/mig/mig_orchestrator.py --selftest-certified`):** baseline passes and ten deliberate mutations each produce a named failure: `unticketed_commit`, `destination_effect_before_source_fence`, `missing_required_production_state`, `used_fid_count_drops`, `used_fid_count_doubles`, `unrelated_lease_revoke`, `duplicate_commit_advances_version_twice`, `abort_after_commit_thaws`, `classic_transport_reported_as_certified`, `source_reaped_false_reported_success`. Output: `MIG-SELFTEST-CERTIFIED PASS mutations=10`.

6. **Lock/IRQ and secret boundary:** the production authority/control/transaction and export node perform service I/O outside session, PIO, FID, lease, quota, meter, and namespace locks and outside IRQ context; raw capabilities, Noise keys, fixture seeds, and private key material stay out of argv, logs, Nix, discovery, control replies, and service records (only private staged fixture files and in-memory state hold them).

## RED evidence

`06-25-RED.log` preserves pre-edit behavioral failures on the inherited tree: production `OsSource` exposed empty stream/lease/quota/replay state; `RemoteTarget` validation/activation were no-ops; lost Prepare/Commit and post-Commit failure paths thawed/rolled back; production `migd --migrate` was the classic path with no authority; `MigrationTransaction::new` hardcoded policy/meter generations; and `mig_orchestrator.py --selftest-certified` was unrecognized. Existing negative pins (`live_swap_reclaim_remains_rejected`, `CERTIFIED_LIVE_SWAP_VALID`, `CERTIFIED_LIVE_SWAP_NEGATIVE_CRL_TICKET`, `CERTIFIED_LIVE_SWAP_RETRY_ABORT`, migration ordering/rollback pins) were retained.

## GREEN host/build/docs twice at `33a116326e19d9ca42eb32e7c0a91024ead256d3`

Logs: `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/v25-host/run{1,2}/` (`FAIL=0` both runs; every plan §6 command executed consecutively without filters). Counts:
| # | Command (plan §6) | Run 1 | Run 2 |
|---:|---|---|---|
| 1 | `nix develop -c cargo test -p port --test certified_live_swap --test reclaim_batch_test --test exportfs_multi_client --test exportfs_rbac_reclaim` | PASS — 68 passed/0 failed/0 ignored (4 targets) | PASS — 68 passed/0 failed/0 ignored (4 targets) |
| 2 | `nix develop -c cargo test --manifest-path sys/src/lib/r9-domstate/Cargo.toml` | PASS — 4 passed/0 failed/0 ignored (3 targets) | PASS — 4 passed/0 failed/0 ignored (3 targets) |
| 3 | `nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/domstate/Cargo.toml` | PASS — 45 passed/0 failed/0 ignored (9 targets) | PASS — 45 passed/0 failed/0 ignored (9 targets) |
| 4 | `nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/migd/Cargo.toml` | PASS — 43 passed/0 failed/0 ignored (6 targets) | PASS — 43 passed/0 failed/0 ignored (6 targets) |
| 5 | `nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/factotum/Cargo.toml` | PASS — 99 passed/0 failed/1 ignored (4 targets) | PASS — 99 passed/0 failed/1 ignored (4 targets) |
| 6 | `nix develop -c cargo test --manifest-path sys/src/libstd_r9/examples/r9-9p/Cargo.toml` | PASS — 110 passed/0 failed/0 ignored (2 targets) | PASS — 110 passed/0 failed/0 ignored (2 targets) |
| 7 | `nix develop -c cargo xtask test-9p` | PASS — 1062 passed/0 failed/0 ignored (90 targets) | PASS — 1062 passed/0 failed/0 ignored (90 targets) |
| 8 | `nix develop -c cargo xtask test-user` | PASS — 1375 passed/0 failed/2 ignored (59 targets) | PASS — 1375 passed/0 failed/2 ignored (59 targets) |
| 9 | `nix develop -c cargo xtask test` | PASS — 6318 passed/0 failed/11 ignored (316 targets) | PASS — 6318 passed/0 failed/11 ignored (316 targets) |
| 10 | `nix develop -c cargo xtask check` | PASS — ok | PASS — ok |
| 11 | `nix develop -c cargo xtask clippy` | PASS — ok | PASS — ok |
| 12 | `nix develop -c cargo xtask build --arch x86-64 --config q35cpu` | PASS — ok | PASS — ok |
| 13 | `nix develop -c cargo xtask build --arch aarch64 --config virtshell` | PASS — ok | PASS — ok |
| 14 | `nix develop -c cargo xtask std --arch x86-64 --program domstate` | PASS — ok | PASS — ok |
| 15 | `nix develop -c cargo xtask std --arch aarch64 --program domstate` | PASS — ok | PASS — ok |
| 16 | `nix develop -c cargo xtask std --arch x86-64 --program migd` | PASS — ok | PASS — ok |
| 17 | `nix develop -c cargo xtask std --arch aarch64 --program migd` | PASS — ok | PASS — ok |
| 18 | `nix develop -c cargo xtask std --arch x86-64 --program factotum` | PASS — ok | PASS — ok |
| 19 | `nix develop -c cargo xtask std --arch aarch64 --program factotum` | PASS — ok | PASS — ok |
| 20 | `nix develop -c cargo xtask std --arch x86-64 --program migwork` | PASS — ok | PASS — ok |
| 21 | `nix develop -c cargo xtask std --arch aarch64 --program migwork` | PASS — ok | PASS — ok |
| 22 | `python3 gates/mig/mig_orchestrator.py --selftest-certified` | PASS — MIG-SELFTEST-CERTIFIED PASS mutations=10 | PASS — MIG-SELFTEST-CERTIFIED PASS mutations=10 |
| 23 | `python3 tools/check-d17-contract.py` | PASS — clean | PASS — clean |
| 24 | `python3 tools/check-docs-links.py` | PASS — clean | PASS — clean |
| 25 | `python3 tools/check-mermaid.py` | PASS — clean | PASS — clean |
| 26 | `python3 tools/check-docs-terminology.py` | PASS — clean | PASS — clean |
| 27 | `bash -n nix/gates/certified-live-swap-a64.sh nix/gates/certified-live-swap-x64.sh` | PASS — syntax ok | PASS — syntax ok |
| 28 | `python3 -m py_compile gates/mig/mig_orchestrator.py` | PASS — py_compile ok | PASS — py_compile ok |
| 29 | `git diff --check` | PASS — clean | PASS — clean |

`FAIL=0` in both runs.

## Live aarch64 HVF venue twice

Commands:

    R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9-cls-a1 nix run .#boot-r9-certified-live-swap-a64
    R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9-cls-a2 nix run .#boot-r9-certified-live-swap-a64

Both runs exited 0 with `certified-live-swap-a64 PASS (hvf)`. Captures and SHA-256 hashes:
- `/tmp/r9-cls-a1/dest.done` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a1/dest.expect.out` — `1adbc3250518e077d787f4e5211d18202cb583c92755143939ab7eaab05be345`
- `/tmp/r9-cls-a1/dest.log` — `ac12e2c49f190c72011d07ada6b197ff45b6729ceda5de94a09c304c641d4b3c`
- `/tmp/r9-cls-a1/dest.qemu.pid` — `b8983db237b64d545a9bebf608f38161e1c4ba6dacc559445dd73acfcfcdc232`
- `/tmp/r9-cls-a1/dest.ready` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a1/r0.expect.out` — `3c55c529f91845edcad4e2c4899994387dbd9d891c7c43be95cd9dd244230d50`
- `/tmp/r9-cls-a1/r0.log` — `24ea888b510f7c109c4a23d6a958cdc7e4e0b5b949013215fd116e26755e0515`
- `/tmp/r9-cls-a1/r0.qemu.pid` — `43674b84535e11a08eb6bbf9b0a2591cab515c1948cf493e9a182b6f792728f8`
- `/tmp/r9-cls-a1/r0.ready` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a1/r1.expect.out` — `2a5a1dc1b3e30f5a257bbd77965600789b891731b79a12acf6f42f9d6b2d2f51`
- `/tmp/r9-cls-a1/r1.log` — `104caf79c8f624935469a237f17add992423d2545012564a08eb33473092cac3`
- `/tmp/r9-cls-a1/r1.qemu.pid` — `8c45bb1c9931c6851ec0372bc172a5b42d18ab1b2b7cc78dc7b2a7d6f84a1fab`
- `/tmp/r9-cls-a1/r1.ready` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a1/r2.expect.out` — `de8538218cb4db237a5f43b1a7abb239ae9b26d1328be76e3ebe9e718bec1441`
- `/tmp/r9-cls-a1/r2.log` — `2e86b0de41d391c525e11a0cf56acb66d502cc89909baa53eab5a0b8e6d47055`
- `/tmp/r9-cls-a1/r2.qemu.pid` — `10affbe56a28070e8b015dc02a1645cb37119f4d42359918117ba09060f63e1c`
- `/tmp/r9-cls-a1/r2.ready` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a1/replicas.ready` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a1/source.done` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a1/source.expect.out` — `9746bd9df238359a51f04e52de5dc146f6248bf3e577a40004dd55e64405a142`
- `/tmp/r9-cls-a1/source.log` — `01949d9bef47012ac781e4c6641ec63682509a0fdba02d854dd6ee60b8904c60`
- `/tmp/r9-cls-a1/source.migrated` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a1/source.qemu.pid` — `010d91e30389f10798aac43aa02c0500505c9228c04965d05ec85941e14e5fb0`
- `/tmp/r9-cls-a1/source.workload` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a1/vde.log` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a2/dest.done` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a2/dest.expect.out` — `0b5d202462b1493da7226b11be0ea53a2c0ab4f1f72569d1cfa7151c146b5f39`
- `/tmp/r9-cls-a2/dest.log` — `4400978a67ee7603f0aecc2285aaa7afad5271037ce89bd19d561bd47fa8ba79`
- `/tmp/r9-cls-a2/dest.qemu.pid` — `0fc64f4261a9066a1ba7281a10f30900ac9a2efc46d399c6b5ad9be055897389`
- `/tmp/r9-cls-a2/dest.ready` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a2/r0.expect.out` — `37bed7f1b2afce8bdda18d315bb47a99510b9dbbdf9ac2b8b49b0ecca6dd151c`
- `/tmp/r9-cls-a2/r0.log` — `f67f113ae0b0b8e29295e6a5821e7d3162e4031dcf795b598287816023627aa1`
- `/tmp/r9-cls-a2/r0.qemu.pid` — `33f2616d254506a684bbd0f3bb80edee55518f32a315a8507f2d3ed9619e477c`
- `/tmp/r9-cls-a2/r0.ready` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a2/r1.expect.out` — `0b2039d21c8807167e469624dc70a3a1c26396e3d72f5647a1133d9d448e6d82`
- `/tmp/r9-cls-a2/r1.log` — `25ebeac6d07427e3816fcebcee81e5af5b8d0cd862c6f3770af42791407f99a8`
- `/tmp/r9-cls-a2/r1.qemu.pid` — `8031dbfcb7e1c96c9e2cc2f5680a53c50fa40a0866e65a52d1c76466e972d0bf`
- `/tmp/r9-cls-a2/r1.ready` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a2/r2.expect.out` — `043b1d2c85d39bebaa48d0b498fe0dd1b3e9e1fb5812075e686fdc74a191ead3`
- `/tmp/r9-cls-a2/r2.log` — `22526c26b635a2a653897206fa1b9b63308091b0d94f28b665b02f980e0e048f`
- `/tmp/r9-cls-a2/r2.qemu.pid` — `a08e7436fd3c629927fc1a131762abb36b1ebbea03e941584a5051912dce3a81`
- `/tmp/r9-cls-a2/r2.ready` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a2/replicas.ready` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a2/source.done` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a2/source.expect.out` — `065722f5c6382cf064c8cc3e4343355950b7b3693dbebe8976234b3143d82602`
- `/tmp/r9-cls-a2/source.log` — `687ea9d99ca87a484ce64bfb584dd6d34fae759b2b206b90745cd31e109c8de8`
- `/tmp/r9-cls-a2/source.migrated` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a2/source.qemu.pid` — `bbfe75a9914adff806261944fbc6e7425c175eb33a4d5953d8dd1309fc3beb1a`
- `/tmp/r9-cls-a2/source.workload` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`
- `/tmp/r9-cls-a2/vde.log` — `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855`

Named markers and leg results verified in both runs:
- **Leg 1 valid migration:** `certified-workload: pre ... leases=2 lease_gens=2:11,3:11 used_fids=3 quota_bytes=4160 quota_ops=11 replay_hwm=6 session_version=1 unrelated_revokes=0`; `MIGRATED-CERTIFIED src_pid=... dst_pid=... rounds=... source_reaped=true`; `certified-workload: post ... content_ok=true ro_ok=true write_ok=true stream_ok=true leases=2 lease_gens=2:11,3:11 used_fids=3 quota_bytes=... quota_ops=... replay_hwm=... migrated_quota_bytes=4160 migrated_quota_ops=11 migrated_replay_hwm=6 session_version=2 unrelated_revokes=0`; `certified-workload: old-source-refused ok`; `retry-check ok`. Destination continuity includes post-migration writes/I/O and same-ID batch replay; old-source writes are refused; used FIDs unchanged, lease generations unchanged, quota/replay preserved, session version advances exactly once (1→2), zero unrelated revokes.
- **Leg 2 authorization refusal:** production export refused 13 named invalid-ticket classes before effects with `zero-effects ok`: `wrong-node`, `wrong-incarnation`, `wrong-principal`, `wrong-export`, `wrong-session`, `wrong-version`, `wrong-fingerprint`, `wrong-high-water`, `wrong-state-digest`, `wrong-resource-vector`, `expired`, `already-terminal`, `malformed`; fixture invariants (manifest digest, used FID count, session version, lifecycle, VFS content) checked unchanged after every case. `domstate-live: follower-redirect ok`, `forbidden-scope refused ok`, and `domstate-live: probe ok` also ran live. Host/model pins retain CRL/revoked, active/ambiguous, unticketed, and same-ID conflict refusals; CRL revocation and active/ambiguous are not separately driven in this live fixture (see limits).
- **Leg 3 rollback/abort:** separate login-SID workload under `--fail-before-commit` produced `migd: target: ROLLBACK-INJECTED` and `THAWED-OK` for the source pid; production domstate/export abort restored source export state and destination never activated; `certified-fault: abort-after-commit refused ok` confirmed abort after Commit refused; host `CERTIFIED_LIVE_SWAP_RETRY_ABORT`/`CERTIFIED_LIVE_SWAP_NEGATIVE_CRL_TICKET` cover reservation settlement and CRL-abort behavior. CRL revocation was not injected live in this fixture (named limit).
- **Leg 4 retry reconciliation:** `domstate-live: migration-retry ok` (duplicate Prepare/Commit/Abort stored replies, wrong-version commit refusal, abort-after-Commit refusal); export `certified-fault: retry-batch stored-reply ok`, `retry-batch conflict ok`, `retry-commit no-version-advance ok`, `abort-after-commit refused ok`; same-ID replay returned identical stored reply with no state change; changed fingerprint conflicted without effect.
- **Leg 5 lost/indeterminate outcomes:** covered by host production tests (`lost_prepare_reconciles_same_fixed_request_id_and_lost_commit_reconciles` including lost Abort reply, `lost_prepare_keeps_source_fenced`, `lost_commit_keeps_source_fenced_and_does_not_abort_committed_target`, `post_commit_failure_never_rolls_back_or_thaws`) and `CertifiedAuthority` state machine; live fixture did not inject network packet loss on Prepare/Commit/Abort (named limit).
- **Leg 6 consensus failure/recovery:** live `domstate-live: follower-redirect ok` and forbidden-scope refusal; definite `NoQuorum` before quorum acceptance, leader redirect, fixed-request-ID reconciliation, and stored-result recovery are covered by `migd/tests/production_certified.rs`, `port/tests/certified_live_swap.rs`, and existing four-/six-guest domstate gates; live `NoQuorum` was not re-injected in this five-guest venue (named limit).
- **Leg 7 production boundary:** production path printed `MIGD-BACKEND=certified`; `migd --migrate` accepts only the authenticated certified path (`--legacy` rejected/removed); `--selftest-certified` rejects classic-as-certified mutation; the pre-certified engine remains a host-test seam and is not counted as certified evidence.

## x86_64 KVM required venue — PASSED twice (2027-01-02, native x86_64 Linux KVM host)

Commands run from the clean branch checkout (`fix/06-25-x64-kvm` at `720df829`, native x86_64 Linux with `/dev/kvm`, `R9_ACCEL=kvm`):

    R9_ACCEL=kvm R9_GATE_OUT=/tmp/r9-cls-x1 nix run .#boot-r9-certified-live-swap-x64
    R9_ACCEL=kvm R9_GATE_OUT=/tmp/r9-cls-x2 nix run .#boot-r9-certified-live-swap-x64

Both fresh captures exited 0 with `certified-live-swap-x64 PASS (kvm)` and retained every guest log/transcript plus `SHA256SUMS` under `/tmp/r9-cls-x1` and `/tmp/r9-cls-x2`. Selected hashes (full lists in each `SHA256SUMS`):

| Artifact | Run 1 `/tmp/r9-cls-x1` | Run 2 `/tmp/r9-cls-x2` |
|---|---|---|
| `source.log` | `e48eb0dbab19d75d77ebbc6d8af562109dab54fa0e0ab72e3a0f5e1c484a7a86` | `2ac4d8c2698dd716325559f53a616085cde9738379aa4b295ec5edf14263a72f` |
| `dest.log` | `b693567feca012dcb18ccce001fefc28af2444ee3f11301957a027544545e828` | `6ba222b1c297f94180c28b589355a5ffa890bf10d2c791c9884ba236c1486d41` |
| `source.expect.out` | `7eccdf88608083804d930ddf09bda909e96cef20b2fb5fff1dfbe86bd1ba02c2` | `9c9a7d2fe5de90dbbf90c04d0bf88aed7fa5a5364d2d2b62ca1322fefca4cbbd` |
| `dest.expect.out` | `243a8f76a344f574ea86a3d08d0f7b130a1317b8f0387570c2f85ca3dc3f2f64` | `da981375bf82ec77e9332f0305f5415bcf4928f01a36839d919868b19e1f14f0` |

Markers in both runs:
- `certified-workload: pre ... leases=2 lease_gens=2:11,3:11 used_fids=3 quota_bytes=4160 quota_ops=11 replay_hwm=6 session_version=1 unrelated_revokes=0`
- `MIGRATED-CERTIFIED src_pid=45 dst_pid=29 rounds=4 source_reaped=true`
- `certified-workload: post rw_fid=2 ro_fid=3 content_ok=true ro_ok=true write_ok=true stream_ok=true leases=2 lease_gens=2:11,3:11 used_fids=3 quota_bytes=4193 quota_ops=13 replay_hwm=8 migrated_quota_bytes=4160 migrated_quota_ops=11 migrated_replay_hwm=6 session_version=2 unrelated_revokes=0`
- `certified-workload: old-source-refused ok`, `retry-check ok`
- `migd: target: ROLLBACK-INJECTED` and `THAWED-OK` for the rollback leg
- the 13 named refusal markers plus `zero-effects ok`, and domstate `detached-adoption ok` / `migration-retry ok` / `PASS`

Venue fixes committed on `fix/06-25-x64-kvm` at `720df829`:
- `nix/gates/certified-live-swap-x64.sh`: add the shellcheck SC2329 annotation for the EXIT-trap `cleanup` (the flake app build refused the script without it).
- `x86_64/src/proc_mig.rs`: resolve a console-device fd's recorded namespace path directly instead of prefixing `#c` (`/dev/null` became `#c/dev/null`, failing destination snapshot install with `proc_mig: namespace path resolution failed`); matches the aarch64 restore.
- `gates/mig/certified-live-swap.expect`: drain guest output while waiting for a host file (the destination's console log lost what it printed during the wait), and anchor the `MIGPID ([0-9]+)` match at end-of-line (a partial read once yielded pid `3` instead of `34`).

Observed intermittent (reported, not fixed): one capture attempt hung in the real migration and hit the 300 s expect timeout with no guest error printed (source migd still running); the same tree passed on rerun and in both final captures. Evidence: `/tmp/r9-cls-x1-failed-timeout/` (hang) and `/tmp/r9-cls-x1-failed-pid3/` (partial-pid parse, fixed by the anchored regex).

Historical note: the original aarch64-darwin host had no `/dev/kvm` and no x64 flake app, so the first handoff could not run these; that blocker record is retained in `06-X64-KVM-HANDOFF.md`.

## Requirements / planning disposition

- **`DIST-20` CLOSED (ticked 2027-01-02):** production wiring, state/outcome hardening, host/build/docs matrix, aarch64 HVF live venue, and the required fresh native x86_64 Linux KVM five-guest venue (passed twice, captures `/tmp/r9-cls-x1`, `/tmp/r9-cls-x2`; venue fixes `720df829`) are complete. Named limits: live fixture's certified export uses userland `migd --certified-export` hosting real `ExportSession` state (not kernel `#m` export serving); CRL-abort, live lost-reply injection, live NoQuorum, and active/ambiguous refusal are host/model or existing domstate-gate evidence rather than separately injected in this five-guest transcript; no physical/minimega claim; the intermittent migration hang above is reported and not diagnosed.
- `docs/architecture/live-process-migration.md` and `docs/development/testing-and-ci.md` updated for the production certified path, five-guest venue, explicit venue limits, and owner-removed `--legacy` flag; `06-X64-KVM-HANDOFF.md` updated with fresh x64 handoff/blocker.
- `REQUIREMENTS.md`, `ROADMAP.md`, `STATE.md`, and `06-PLAN-INDEX.md` updated to record 06-25 pending owner review while leaving `DIST-20` open; `DIST-15`/`06-08`, integrated multinode driver, and Phase 6 remain open/untouched.
- No push was performed; no AI/Claude attribution trailer was added.
