# Plan 06-16 — D-17..D-31 Contract Freeze, Golden Vectors & Named Verification Matrix

**Status (2026-12-31): COMPLETE — contract freeze only; awaiting owner contract review.
No production implementation, no requirement tick (DIST-17..DIST-21 remain unticked), no push.**

- **Baseline:** `bba2e8b2` (planning branch `planning/phase-6-decisions-d17-d27`; design commit `85e5ebca`).
- **Plan contract:** `06-16-PLAN.md`; owner decisions `06-CONTEXT.md` D-17..D-31 and `06-D17-D27-PLAN.md` §§1–7.
- **Gate:** `autonomous: false` — **OWNER CONTRACT REVIEW REQUIRED** before 06-17/06-18/06-23 or any other
  production work. No production file was modified by this plan.

## Commits (branches merged into the planning branch)

| Commit | Branch | Subject |
|---|---|---|
| `2f6b29e2` | `exec/06-16-records` | docs: add plan 06-16 contract checker, tests, and RED evidence |
| `6cd347c2` | `exec/06-16-records` | docs: freeze D-17..D-31 golden contract vectors |
| `cfdf1fc6` | `exec/06-16-records` | docs: add normative domstate service contract |
| `215bb4c4` | `exec/06-16-protocol` | docs(protocol): freeze AEAD operation-id, compound, migration, and multipath contract |
| `1f54760f` | `exec/06-16-quota` | docs: freeze domain allowance contract in quota specification |
| `9c0be451` | `exec/06-16-quota` | docs: add domstate discovery contract to service discovery specification |
| `0400fc42` | `exec/06-16-history` | docs: freeze ticketed LIVE_SWAP, durable quota, and multipath contracts |
| `e48926f5` | `exec/06-16-history` | planning: mark LIVE_SWAP and quota proposals frozen or superseded |
| `9b0b606b` | integration | merge: freeze the 06-16 contract vectors and domstate record contract |
| `ce55bdeb` | integration | merge: freeze the 9P2000.aead operation-id and migration contract |
| `ac6e4ae5` | integration | merge: freeze the domain allowance and domstate discovery contract |
| `61728493` | integration | merge: supersede old LIVE_SWAP statements and mark D-17..D-31 frozen |
| `8fc9fa69` | integration | docs: reconcile 06-16 contract anchors and remove duplicate wording |

No AI/Claude attribution or Co-Authored-By trailers were added.

## Delivered artifacts

- **`docs/protocols/fixtures/d17-d31-contract-v1.json`** — golden vectors:
  operation-ID TLV (bit 11, 24 bytes) and negatives; feature bit 6 (`0x40`); mutation
  classifier totality; BLAKE3 request fingerprints (`"r9 aead op fingerprint\0"`); status 122
  zero-effect compound refusal; canonical records and tamper cases for `R9DSMBR\0`,
  `R9DSHARD\0`, `R9DSLOG\0`, `R9DSSNP\0`, `R9DSLES\0`, `R9DSSES\0`, `R9DSOPR\0`, `R9DSMIG\0`;
  clock/cadence/retention constants; certified multipath offer `0x27`; LIVE_SWAP
  supersession markers. No signing seed is stored in vectors, logs, or commits.
- **`docs/mesh/domstate.md`** — normative byte-offset/limits tables and corruption cases for
  all eight records; signed static three-member membership, bootstrap and offline replacement;
  Raft hard state/log/snapshot, quorum/apply/no-op rules, `NotLeader` and `NoQuorum`; service
  commands and dedup; allowance lease/FID-headroom/crash-liability rules; logical session and
  detached absolute expiry; operation journal and backend reconciliation; migration ticket
  transaction; durability barriers; clock/cadence table; certified multipath offer; and all
  **39** named verification matrix rows with owner plan, venue, fault-injection point, and
  pass assertion.
- **`tools/check-d17-contract.py`** — stdlib-only checker with a pure-Python BLAKE3 verified
  against official vectors, optional Ed25519 verification when `cryptography` is importable,
  fixture/record validation, cross-document anchors, negation-aware dynamic-membership and
  false-durability rejection, and exact-once matrix validation.
- **`tools/tests/test_check_d17_contract.py`** — 20 tests (all nine required names, negative
  vectors, language checks, matrix checks, BLAKE3 vectors).
- **Canonical documents amended:** `docs/protocols/9p2000-aead.md` (§4.1/§4.8 bit 11, feature
  bit 6, classifier, fingerprints, replay/retention, durable mutation and reconciliation,
  status 122/CompoundPlan, durability barriers, certified offer `0x27`, ticketed LIVE_SWAP,
  §13.3 qualification, honest evidence matrix); `docs/mesh/rbac-and-quotas.md` (frozen domain
  allowance contract vs current process-local implementation); `docs/r9-mesh-service-discovery.md`
  (`domstate` resource class/instance, scope, endpoint-only boundary, persisted endpoints);
  `docs/architecture/live-process-migration.md`; `docs/architecture/security.md`;
  `docs/reference/{decisions,glossary}.md`.
- **Planning records:** `.planning/CANONICAL-MESH-RBAC-CONTRACT.md` (dated addendum),
  `.planning/CANONICAL-EXPORT-REXEC-FULL-PARITY-PLAN.md` (OD-14 and every LIVE_SWAP-rejected
  expectation marked superseded for the future ticketed transaction only),
  `06-D17-D27-PLAN.md` (proposals marked frozen by 06-16 without changing decisions/scope).

## RED evidence

**`06-16-RED.log`** (captured at baseline `bba2e8b2` before the fixture and `domstate.md`):

- `python3 -m unittest tools.tests.test_check_d17_contract -v` → exit 1: 20 tests, 10 errors
  + 2 failures (missing fixture; one false-durability phrase-detection failure fixed during
  GREEN). The remaining 8 negative/BLAKE3 tests passed.
- `python3 tools/check-d17-contract.py` → exit 1: 72 errors (missing fixture, missing
  `domstate.md`, 70 missing cross-document anchors).
- No existing pin or assertion was weakened or removed.

## Documentation verification (each iteration, both exit 0)

| Command | Result |
|---|---|
| `python3 -m unittest tools.tests.test_check_d17_contract` | **20 tests, OK** |
| `python3 tools/check-d17-contract.py` | **clean (39 matrix rows)** |
| `python3 tools/check-docs-links.py` | **78 canonical pages, all links valid and reachable** |
| `python3 tools/check-mermaid.py` | **168 diagrams rendered successfully** |
| `python3 tools/check-docs-terminology.py` | **80 files clean** |
| `cargo test --test threat_model` | **10 passed, 0 failed** |
| `cargo xtask check` | **exit 0** |
| `cargo xtask test-9p` | **944 passed, 0 failed, 0 ignored (74 test-result blocks)** |
| `cargo xtask test-user` | **1319 passed, 0 failed, 2 ignored (50 test-result blocks)** |

### Exact verification block (run twice consecutively, identical results)

```sh
set -eu
for run in 1 2; do
  python3 -m unittest tools.tests.test_check_d17_contract
  python3 tools/check-d17-contract.py
  python3 tools/check-docs-links.py
  python3 tools/check-mermaid.py
  python3 tools/check-docs-terminology.py
  cargo test --test threat_model
  cargo xtask check
  cargo xtask test-9p
  cargo xtask test-user
done
```

- **Run 1:** all nine commands exit 0; unittest 20 OK; checker clean (39 rows); links 78 pages;
  mermaid 168; terminology 80; cargo total 2273 passed, 0 failed, 2 ignored.
- **Run 2:** identical: all nine commands exit 0; unittest 20 OK; checker clean (39 rows); links
  78 pages; mermaid 168; terminology 80; cargo total 2273 passed, 0 failed, 2 ignored.
- Full raw iteration logs were captured at
  `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/06-16-verify-{1,2}.log`.

### Checker/vector digests

- `checker_sha256=6ab206c843c990d1b0f745950123738c694d964d5030715a3dfa5a27a66495e6`
- `fixture_sha256=cae82c823e8b5909e919a90bc84a8d90a83e216dea64d06bb3b7ad08fd18c48d`
- `contract_digest_sha256=2ea35f9404630dc47361949eb171a30a782d96e3747752325c396a7b3e6a920b`

## Baseline vs. integrated verification

- Baseline at `bba2e8b2`: `cargo test --test threat_model` 10 passed; `cargo xtask check` exit 0;
  `cargo xtask test-9p` + `cargo xtask test-user` 124 test-result blocks all `ok` (0 failed).
  Pre-existing host suites were green; no failures attributed to this plan.
- Integrated after all merges: all commands above green twice.

## Integration conflicts and resolution

- No file overlaps between the four agent branches. Four cross-document anchor mismatches were
  found by the contract checker after integration and fixed in `8fc9fa69` (phrasing in
  `docs/architecture/live-process-migration.md`, operation-ID/reconcile literals in
  `docs/reference/decisions.md`, plus duplicate wording cleanup in `docs/mesh/domstate.md`).

## Live/skipped venues and remaining limitations

- **Plan 06-16 is host docs/vector only.** No QEMU, minimega, physical, crash-injection, or live
  venue was required or run; none is claimed. All 06-17..06-24 implementation and live rows in
  the named matrix are **unrun / pending** and remain owned by their plans.
- Contracts are frozen documentation only: `domstate`, Raft, allowance leases, operation-ID
  journals/reconciliation, whole-compound status 122, certified ticketed LIVE_SWAP, and
  certified BulkPage multipath are **not implemented** and have no host or live evidence yet.
- **DIST-17..DIST-21 remain unticked**; `06-15` remains set aside.
- **Next owner action:** review and approve (or reject with required contract revisions) the
  frozen 06-16 contract. On approval, Wave 6 (`06-17` durability barrier and `06-23` certified
  multipath) may begin; neither has been started.
