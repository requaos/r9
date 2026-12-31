# Plan 06-18 — Replicated Consensus Core, Durable Log/Snapshot & Static Signed Membership (`DIST-17`)

**Status (2026-12-31): PURE CORE IMPLEMENTATION COMPLETE; HOST/BUILD VERIFICATION GREEN TWICE CONSECUTIVELY. `DIST-17` remains unticked for 06-24 closure; no production daemon, discovery integration, or live three-node claim is made. No push; owner review required before 06-19.**

- **Baseline:** `06-16` frozen contracts / `06-17` durability barriers; branch rebased onto `origin/main` `9d477937`.
- **Verified code head:** `9cb61b68` on `planning/phase-6-decisions-d17-d27` (standalone crate + docs; not pushed).
- **Plan/contract:** `06-18-PLAN.md`, `docs/mesh/domstate.md` (§15 implementation map), `docs/protocols/fixtures/d17-d31-contract-v1.json` (copied unchanged to `sys/src/libstd_r9/examples/domstate/tests/fixtures/d17-d31-contract-v1.json`).

## Delivered artifacts

- **Standalone core:** `sys/src/libstd_r9/examples/domstate` (`#![forbid(unsafe_code)]`, `[workspace]`, not a root workspace member; no host-clock/network syscalls, no shell/daemon in this plan).
- **Canonical codecs:** `codec.rs` (`R9DSHARD\0` 186-byte hard state), `membership.rs` (`R9DSMBR\0` 276-byte signed static membership, endpoints, `StaticConfig`, `SignedBootstrapPermit`), `log.rs` (`R9DSLOG\0` hash-chained entries), `snapshot.rs` (`R9DSSNP\0` bounded state/live payloads); all exact lengths, reserved-zero rules, identifiers, digest labels, and tamper rejection match the frozen fixture.
- **Signed static membership:** strict Ed25519 verification against an independently supplied `RootPin` `(domain, issuer_id, kid)`, three sorted unique voters, quorum two, canonical endpoints, persisted configuration digest, initial-creation permit, and explicit stopped-cluster offline replacement. No runtime membership mutation, learners, joint consensus, or automatic wiped-replica restart API exists.
- **Durable storage adapter:** `storage.rs` `ConsensusStore<D: DurableBlockDevice>` with `load_hard_state`, `persist_hard_state`, `persist_commit_index`, `persist_applied_index`, `append`, `truncate_uncommitted`, `write_snapshot`, `read_snapshot`, `compact_log`, `recover`, and `BootstrapMode::{InitialCluster, OfflineReplacement, OpenExisting}`. Dual hard/snapshot slots plus explicit write/flush barriers model atomic replacement; missing/corrupt/wiped state is fatal, never reset to term zero; `require_durable` rejects volatile/unsupported devices.
- **Raft-style core:** `transport.rs` explicit `Clock`/`Transport` traits and vote/append/snapshot messages carrying term, domain, cluster, config digest, sender/incarnation, and proof fields; `raft.rs` `RaftNode<D, M>` with durable term/vote barrier, 300–600 ms deterministic seeded election timeouts, 50 ms heartbeats, log matching, leader completeness, current-term no-op before service, quorum commit + commit-index barrier before deterministic in-order apply, `NotLeader`/`NoQuorum`, authoritative read gate, authenticated snapshot install/restore with live reply retention, and compaction at 1,024 new entries or 1 MiB payload.
- **State-machine boundary:** `machine.rs` `StateMachine::{apply, snapshot, restore}` and bounded `ReplyCache` (65,536 replies / 64 MiB) persisted in snapshot live state; duplicate request IDs return stored replies without re-execution; snapshot restore preserves live replies.
- **Test-user registration:** `domstate` added to `USER_CORES` and `USER_INTEGRATION_SUITES`; measured integration timeout override 2.0 s (deterministic suite ~0.52 s). `cargo xtask test-user` now includes 3 domstate unit tests and 25 integration tests.

## RED evidence

`06-18-RED.log` (captured 2026-12-31 before implementation on the skeleton with all three suites active): `raft_core`, `raft_durability`, and `raft_deterministic` failed to compile against the unimplemented core; no test was ignored or reduced and the fixture was copied verbatim.

## GREEN evidence — host/build twice at `9cb61b68`

Both consecutive runs executed all 12 verification commands from `06-18-PLAN.md` with exit 0 and identical results. Raw logs: `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/wave7-verify-{1,2}.log`.

| Command | Run 1 | Run 2 |
|---|---|---|
| `cargo test --manifest-path "$DOM" --test raft_core` | 14 passed | 14 passed |
| `cargo test --manifest-path "$DOM" --test raft_durability` | 4 passed | 4 passed |
| `cargo test --manifest-path "$DOM" --test raft_deterministic` | 4 passed (256 seeds × 2,000 steps; 0.52 s) | 4 passed (256 seeds × 2,000 steps; 0.51 s) |
| `cargo test --manifest-path "$DOM" --all-targets` | 25 passed (3 lib + 14 + 4 + 4) | 25 passed |
| `cargo clippy --manifest-path "$DOM" --all-targets -- -D warnings` | exit 0 | exit 0 |
| `cargo xtask test-user` | 1,348 passed / 2 ignored (55 result blocks; domstate 3 unit + 25 integration) | 1,348 passed / 2 ignored |
| `cargo xtask check` / `cargo xtask clippy` | exit 0 | exit 0 |
| `cargo xtask test` | 6,140 passed / 0 failed / 11 ignored (293 result blocks) | 6,140 passed / 0 failed / 11 ignored |
| `cargo xtask test-9p` | 976 passed / 78 result blocks | 976 passed / 78 result blocks |
| `cargo xtask build --arch x86-64` | exit 0 | exit 0 |
| `cargo xtask build --arch aarch64` | exit 0 | exit 0 |

`python3 tools/check-d17-contract.py` also reported `d17 contract check: clean (39 matrix rows)` after the docs update.

### Deterministic evidence and crash cuts

- `tests/raft_core.rs`: golden `R9DSMBR\0`/`R9DSHARD\0`/`R9DSLOG\0`/`R9DSSNP\0` vectors and every fixture tamper case rejected with the fixture's expected error category; signed pin/issuer/kid/key mismatch rejection; dynamic membership/wiped-voter refusal; election safety; split-vote recovery without a second leader; log-matching prev-index/term/hash conflict rejection; stale-candidate completeness refusal; current-term no-op service gate; quorum commit/local apply; no-quorum and stale-leader fencing plus authoritative-read gate; log-then-snapshot follower catch-up with retained live replies; unauthenticated/wrong-config snapshot refusal; higher-sequence signed config + authenticated snapshot offline replacement while runtime record, same-seq replacement, and wiped-voter restart are refused.
- `tests/raft_durability.rs`: crash-store cuts at vote persistence before/after flush (no vote/ack before durable barrier), log append before/after durable flush (no AppendEntries ack before durable append), every durable flush point while two commands commit (recovery yields committed prefix, in-order apply, each request effect exactly once, `last_applied == commit`), snapshot data flush, hard-state snapshot publication, and covered-log compaction (failed barrier leaves old publishable state; unpublished snapshot ignored; recovery survives each cut).
- `tests/raft_deterministic.rs`: `raft_deterministic_fault_seeds` runs seeds `0..=255` for 2,000 scheduler steps each (fault window with partitions, delays, loss, duplication, reorder, and replica crash/restart; then healed convergence), checking after every step: at most one leader per term, no divergent or truncated committed prefix, current-term no-op precedes every command, strictly in-order apply with at most-once request effects, and final identical committed state/machine state across all three replicas. Additional models cover one-replica-loss quorum success followed by isolated-leader `NoQuorum`, surviving-quorum election and commit after leader kill, leader kill before current-term no-op commit, and leader kill during command commit.
- **Live venues:** none claimed or required for this pure-core plan. There is no QEMU/physical/three-node network evidence; the deterministic model is host evidence only.

## Limitations and remaining work

- This plan deliberately implements no production daemon, discovery client, Noise/CRL/service API, allowance/meter/session/journal/migration state machines, or live three-node integration; those are assigned to `06-19` through `06-24`.
- No dynamic membership, learners, joint consensus, Byzantine fault tolerance, or automatic wiped-replica restart is provided.
- `DIST-17` remains unticked until `06-24` closure; `06-18` is the pure consensus-core milestone only.

No AI/Claude co-author trailer; branch is not pushed.
