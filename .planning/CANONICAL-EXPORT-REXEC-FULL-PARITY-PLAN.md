# Canonical writable export/mount and `rx`/`rexexec` full-parity plan

Date: 2026-12-28  
Status: owner direction confirmed; implementation not started  
Repository: `/Users/neilskinner/code/r9-wt-canonical` (`feat/canonical-mesh-rbac`)  
Baseline: `6e8fe628fb0417704bebccdf46eb5da057343e1c` plus the dirty canonical cutover  
Mode: planning only; no production code, documentation, tests, or git state changed by this plan

> **2026-12-31 addendum (D-26, frozen by `06-16`):** Every statement below that keeps `LIVE_SWAP` rejected, disabled, or outside the contract is **superseded for the ticketed `domstate` migration transaction only (implemented by `06-22`; live migration unclaimed)**. Ticketed certified `LIVE_SWAP` is accepted only inside a current `domstate` migration transaction; unticketed certified `LIVE_SWAP` remains rejected, plain detached rebind is not `LIVE_SWAP`, and prior execution records remain factual. See the [contract freeze plan](phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-16-PLAN.md) and [domstate contract](../docs/mesh/domstate.md).

> **2027-01-01 implementation status (06-22/06-24):** the ticketed certified `LIVE_SWAP` path described in the 2026-12-31 addendum is implemented in `sys/src/lib/r9-domstate`, `sys/src/libstd_r9/examples/domstate`, `port/src/reclaim_batch.rs`, `port/src/exportfs.rs`, `port/src/mesh/certified.rs`, `sys/src/libstd_r9/examples/migd/src/{domstate,engine}.rs`, and `factotum/src/proto/migration.rs` (`EXT_MIGRATION_TICKET`, bit 15, exact 385-byte `R9DSMIG\0`, old-source fencing, atomic used-FID move, unchanged lease generations with zero unrelated revokes, no raw capability tokens or secret service records). Host/model evidence is recorded in `06-22-SUMMARY.md` and `06-24-EVIDENCE.md`; the live certified migration venue is skipped/not claimed. All prior execution records and the historical blanket certified-export `LIVE_SWAP` rejection remain factual for their dated scope and are not rewritten.

## 1. Executive summary and confirmed owner direction

The owner has now settled the two remaining functional parity choices:

1. **Implement full canonical kernel `#m/ctl export`/`mount` parity**, including writable operations and arbitrary-tree export. Do not accept the current read-only home-subtree restriction as completion and do not restore the removed legacy seam.
2. **Fully port `rx` and `rexexec`** to the canonical protected-profile transport, credential, directory, unified policy, and live-revocation stack. Do not retire them and do not reopen the legacy fixed-Noise path.

The recommended architecture is:

- Add explicit, mandatory `root=<absolute-tree>`, `mode=ro|rw` (default `ro`), and `telemetry=none|mesh` (default `none`) operands to canonical `#m/ctl export`; record a `NamespaceBlueprint` with reattachment provenance, reconstruct the caller-visible namespace under the mapped user, and use FID-aware, union/mount-aware kernel VFS operations rather than treating a root string, copied backend FID, or QID as sufficient confinement; do not shadow a real `/net/mesh` with an unconditional synthetic overlay.
- Restore the legacy listener model—a persistent accept loop with a bounded worker set—but share only listener-wide trust, policy, quota, and lease state. Every connection gets its own Factotum RPC, credential binding, VFS/FID state, and sealed session. Backend work runs as the configured mapped user, not implicitly as hostowner.
- Replace the current nonfunctional rebind promise with a real detached-session registry: a unique authenticated resume selector, full identity matching, bounded detached lifetime, and preservation of the same ExportSession/VFS, writable fids, leases, quota debt, and streams. `LIVE_SWAP` remains a separate migration concern. *(2026-12-31 addendum: superseded for the ticketed `domstate` migration transaction only (implemented by `06-22`; live migration unclaimed); `LIVE_SWAP` remains separate from ordinary rebind, unticketed certified `LIVE_SWAP` remains rejected, and earlier execution history is factual.)*
- Keep the `rexexec` executable as a per-call service on fds 0/1 under the existing `listen` mechanism on TCP 17009; the raw admission aname remains `rexec`. Reuse the existing `cpu` protected-profile kind and `cpu_access` label. Add a generic canonical byte-session/admission handoff instead of duplicating `cpusrv` verification inside `nettools`.
- Reuse the existing sealed `rx` application records unchanged: command, stdin, stdin EOF, stdout, stderr, and exit status, with a 65,536-byte record-body ceiling. No new transport magic, `r9cpu` exec mode, automatic replay, or legacy retry.
- Replace legacy `capuse` identity switching with the canonical fixed mapped-service-account check. `rx -l user` is only a claimed-name assertion checked against that mapping, never permission to choose an arbitrary account.

No canonical identity, credential, CRL, grant, RBAC, Noise, raw transport, storage, enrollment, or migration encoding needs to change. A new authenticated rebind/resume selector may be required to distinguish simultaneous sessions safely; its exact encoding is an explicit contract/owner decision, not permission to invent a field during implementation.

**Parity correction:** legacy production `#m` had a persistent worker-based listener but its `RootVfs` was also read-only and had no root operand. Writable/create/remove/wstat existed in generic export machinery, not as proven production `#m` behavior. This work combines actual legacy multi-connection/rebind behavior, generic writable operations, and the owner’s new arbitrary-tree requirement; it must not describe arbitrary writable roots as a recovered legacy feature.

## 2. Authoritative inputs and evidence boundary

Read and used:

- `.planning/CANONICAL-MESH-RBAC-CONTRACT.md`, especially §§5–8.
- `.planning/CANONICAL-MESH-RBAC-PLAN.md`, especially WP4 and the final checklist.
- `.planning/CANONICAL-MESH-RBAC-EXECUTION.md`, especially WP8 and skipped/unrun venues.
- `.planning/wp0/parity.md` and `.planning/wp0/wp4-groups.md`.
- Current kernel export/mount and exportfs sources/tests listed in the request.
- Current `nettools`, `meshsession`, `cpusrv`, Factotum, provisioning, Nix, gate, and documentation sources listed in the request.
- Baseline legacy source through read-only `git show 6e8fe...` comparisons.

No builds or tests were run for this planning document. Previous pass counts below are **recorded evidence from the existing execution log**, not newly reproduced results.

The previous execution record proves extensive host coverage but explicitly leaves QEMU/minimega/physical venues unrun. It also records that legacy paths were removed before this owner review. Do not rewrite that history to imply the contract’s stop-for-review happened before deletion; this plan and its eventual amendment are a later owner decision.

## 3. Verified current state and exact gaps

### 3.1 Canonical kernel export/mount

| Verified fact | Evidence | Consequence |
|---|---|---|
| Current export grammar has nine positional fields and no root operand; extra operands are rejected. | `port/src/mesh/certified.rs:315-447`; `docs/mesh/cpu-service.md:170-181` | Arbitrary-root configuration requires an explicit CLI/contract addition. |
| `serve` constructs `RootVfs`, then walks to `usr/<configured-user>`. | `port/src/mesh/certified.rs:274-288` | The current root is an implicit home subtree, not an operator-selected tree. |
| The listener announces, accepts once, drops the listener, and serves that connection. | `port/src/mesh/certified.rs:440-446` | A persistent multi-client listener must be implemented. |
| Baseline legacy `#m export` had a persistent announce/accept loop and dispatched accepted connections to a worker pool. | Baseline `port/src/mesh.rs:2244-2278` | Multi-connection support is a parity requirement, not an optional enhancement. |
| Baseline legacy `#m export` itself had no arbitrary-root operand and served the boot root. | Baseline `port/src/mesh.rs:1-16,1643-1657` | Configurable arbitrary roots are an owner-approved new canonical capability, not an old CLI form to recreate. |
| `RootVfs` holds a root `Chan` plus QID-keyed refcounted walked channels and synthetic mesh state; `opened` shares the first opened Chan for every fid naming that QID. Canonical `serve` never registers `stats_caller`, so the projection is not currently usable. | `port/src/mesh.rs:2475-2518`; `mesh/certified.rs:274-313` | Mutable export needs FID-owned backend state: same-QID fids can have different modes/formats, QIDs can collide across devices, create/remove/ORCLOSE/rebind are per-FID. Telemetry must become optional and correctly registered. |
| `namec::walk_one` performs device walking without nested mount-table consultation. | `port/src/namec.rs:932-951`; `mesh.rs:2616-2621` | Replacing only the root Chan cannot support nested mounts/binds/unions. A copied `Pgrp` would also copy backend mount/FID identity, so record reattachment provenance and reconstruct the namespace under the mapped user. |
| Canonical `serve` never calls `set_lease`; the arch lease-hub factory returns a fresh hub per call. | `port/src/exportfs.rs:1189-1211,1319-1340`; `port/src/mesh.rs:2059-2073`; arch main files | One deliberately retained lease hub per export/lease domain is required; repeated factory calls cannot provide cross-client leases. |
| Certified server sessions reject `TRECLAIM`, `adopt_transport` rejects certified sessions, and no backend VFS state is retained; the listener is gone after one accept. | `port/src/exportfs.rs:1555-1561,3371-3374`; `aead_loop.rs:2622-2655` | Current rebind is not functional end to end. A detached-session resume protocol and persistent backend state are required before retaining the verb. |
| `write` and `wstat` return the boot-tree read-only error. | `port/src/mesh.rs:2740-2750` | Writable operations are not exposed. |
| `create`, `remove`, and `sync` fall through to default `ExportVfs` refusals. | `port/src/exportfs.rs:727-768` | Documentation should describe all of these as unavailable, not claim they all return the same custom error. |
| Synthetic stats/feedback handling is interleaved with `RootVfs` walks/open/read/stat and has read-only checks. | `port/src/mesh.rs:2520-2738` | A writable backend must not make synthetic control/stats/feedback files writable or bypass their separate policy checks. |
| `Authority::permits` already recognizes attach/walk/create/open/read/write/stat/wstat/clunk/remove/flush/sync/stream. | `port/src/mesh/certified.rs:114-132` | Protocol admission is not the remaining writable blocker; VFS and listener behavior are. |
| Canonical bind checks grant/token, principal, leaf/parent refs, peer node, effective groups, unified policy, and quota table. | `port/src/mesh/certified.rs:242-271`; `port/src/exportfs/certified.rs:48-147` | These checks must remain ahead of every writable effect. |
| `Authority` stores one mutable credential slot overwritten by `arm`. | `port/src/mesh/certified.rs:42-59,242-253` | Sharing this object across concurrent connections would overwrite peer identity. Credential/binding state must become per connection. |
| The quota table is an `Arc<PrincipalMeterTable>`. | `port/src/mesh/certified.rs:190-200,426-438` | It can and must be shared across connections to prevent per-connection quota bypass. |
| `Watch` requires exact receipt bytes and monotonic time; `Authority::current` requires the original epoch/policy sequence. | `port/src/mesh/certified.rs:61-112,144-187` | Valid successor policy/CRL handling needs a deliberate design; currently any publication change closes the session. |
| `ExportVfs` exposes walk/open/read/write/stat/wstat/create/remove/clunk/volatility/sync/fenced-sync hooks; `SimpleVfs` supplies writable host behavior. The generic dispatcher currently drops `Tcreate.perm` before calling `create`. | `port/src/exportfs.rs:693-770,773-992,4150-4158` | Reuse session/authorization mechanics, but add FID-aware hooks carrying full permissions and transactional cleanup; implement real kernel `Chan` operations rather than pointing production at the in-memory test VFS. |
| Generic MAEAD session setup and `devmnt::attach` still hardcode `glenda`; IP-form rebind accepts trailing words. | `port/src/mesh.rs:1627-1643,2972-3019,3075-3097`; `devmnt.rs:5505-5521` | Mount/rebind integration must remove hardcoded identity and enforce exact arity and mapped-user ownership. |
| Mount attaches the canonical root with empty aname, binds at the requested target, and records rebind state. | `port/src/mesh/certified.rs:334-361` | Arbitrary server roots need no client-selected path or new mount alias. |
| The client attempts fresh canonical authentication and reclaim/stream resume, but certified server reclaim/adoption refusal and one-shot listener make the workflow nonfunctional. | `docs/mesh/cpu-service.md:182-183`; `port/src/aead_loop.rs:2622-2655`; `port/src/exportfs.rs:1555-1561,3371-3374` | Treat current rebind as an unimplemented promise. Implement detached-session resume and prove fencing/writable continuity rather than citing the client sequence as working evidence. |
| `#M` is a separate loopback test seam. | `docs/mesh/cpu-service.md:185-187` | Do not route production export/mount through `#M` or weaken the production boundary for tests. |

### 3.2 `rx` and `rexexec`

| Verified fact | Evidence | Consequence |
|---|---|---|
| `cmd_rx` and `cmd_rexexec` always print the explicit retirement message and return 1 without parsing or dialing. | `nettools/src/remote/exec.rs:207-220,417-426` | There is no production canonical workflow today. |
| The generic sealed driver remains, but there is no concrete production `AuthMethod` implementation or end-to-end caller. | `exec.rs:56-67,222-403`; repository search | Record framing is reusable; the authentication/admission boundary must be built. |
| The sealed record grammar is `kind:u8 || len:u32le || body`, body ≤65,536, kinds 1–6, exit `i32` LE. | `exec.rs:91-187` | Reuse and freeze this application protocol; no new wire invention. |
| The server reads one CMD record and lossy-converts it to UTF-8; stdin forwarding is unjoined; the child PID is one global atomic. | `exec.rs:274-288,384-402,428-480` | Production hardening is needed for oversized/multi-record commands, UTF-8, EOF, concurrency, and hangup targeting. |
| Current server logic uses `user != me` plus `capuse` and remounts Factotum before `newns`. | `exec.rs:351-373` | Do not carry this forward. Canonical `MeshIdentity` does not carry the legacy cap string, and a claimed name is not mapped identity. |
| `cpusrv` already verifies witnessed R9US/unified policy/canonical CRL and resolves full-width local identity/effective groups. | `cpusrv/src/admission.rs:17-320`; `r9-identity-store/src/current.rs:186-210` | Reuse this canonical admission path. |
| `cpusrv::listener::Profile::accept` returns `Connection`, but its fields and checks are private and `start` only runs CPU/import. | `admission/listener.rs:120-268`; `session.rs:170-173` | A small public generic byte-session + guard handoff is required; `Profile::accept` cannot currently be called from `nettools` as-is. |
| Canonical raw exchange uses `r9mesh\0\0`, service and user names, `u32` message lengths, and segmented Factotum RPC. | `meshsession/src/segmented/raw.rs:20-82`; `r9-identity-transport/src/segments.rs:20-50,313-393` | `rexec` can use the existing raw byte-stream bootstrap, not `r9cpu` clone semantics. |
| Factotum resident profiles currently support `cpu`, `import`, and `migration`; `cpu` maps to `cpu_access`. | `factotum/src/proto/noise_ik/resident.rs:90-115,357-377` | Reuse the `cpu` profile kind; no new profile format or service kind is needed. |
| Baseline `rexexec` ran per call on fd 0/1 under `listen`; it did not listen itself. | Baseline `exec.rs:527-583` | Preserve this deployment model on port 17009 unless the owner selects `cpusrv serve` integration. |
| Baseline `rx -l` supplied the claimed username; `-k dom=` selected legacy domain auth. `-e`, `-T`, and `-r` were accepted booleans but never implemented. | Baseline `exec.rs:266-407` | Preserve only meaningful `-l` and canonical `-k profile=... [user=...]`; do not invent behavior for stale flags. |
| `remote/ninep.rs` is an unused plain 9P2000 client with only self-tests. | `remote/ninep.rs:1-174`; repository search | It is not a canonical rexec solution; remove it only after a final repo-wide consumer check. |
| `rx` and `rexexec` aliases remain packaged, but no tcp17009 service is configured. | `nix/pkgs/r9pkgs.nix:138-148`; `r9-nixcfg/src/pkgs.rs:190-213`; `xtask/manifests/amd64/services.toml:546-551` | Porting commands does not require renaming packages; enabling a listener is a separate deployment choice. |

## 4. Owner decisions still needing confirmation, with recommendations

The choice to implement both features is settled. The remaining decisions concern exact interfaces and security semantics.

| ID | Decision | Recommendation |
|---|---|---|
| OD-1 | Export-root, mode, and telemetry grammar | Append mandatory `root=<absolute-path>` with optional `mode=ro|rw` (default `ro`) and `telemetry=none|mesh` (default `none`). Require root for every new export; no implicit home-root alias. Permit `root=/`. Writable mode must be explicit; synthetic telemetry is an optional registered read-only projection, never an unconditional shadow. |
| OD-2 | Namespace blueprint and worker privilege | `certified::control` validates syntax and records a `NamespaceBlueprint` describing the caller-visible mount topology and each mount’s reattachment provenance; it does not clone backend FIDs. A mapped-user worker reconstructs `slash`, `dot`, and `Pgrp` from that blueprint, freshly opens/attaches every required source, then resolves the root and performs all operations as that user. Every mount on the selected path must have reproducible device/bind/union provenance or canonical reauthentication. Otherwise reject the export or make userland delegation normative; never copy a hostowner-attached mount/FID. |
| OD-3 | Listener model and bound | Use a persistent accept loop matching legacy behavior, with at most 32 active connections and backpressure before accepting more. Share quota and lease/fencing state; use per-connection identity/RPC/VFS/FID state. Authentication failure of one call must not stop the listener. Fatal root/trust/clock failure closes the listener and all sessions. Keep the legacy blocking ctl lifecycle; do not add unexport without a separate amendment. |
| OD-4 | Valid successor publication semantics | Accept a fully verified successor receipt/directory/policy/CRL atomically, with a Reloading gate and an admitted-operation linearization point. Role/scope/quota changes use open-handle demotion, debt rebase, acknowledged write-to-read lease downgrade, and epoch rules. Membership/effective-set or credential-identity changes close affected sessions. Rollback/missing/stale/invalid state closes everything; never continue with the old authority after an invalid successor appears. |
| OD-5 | `rexec` deployment | Keep per-call `rexexec` on fds 0/1 under existing `listen` on TCP 17009, rather than creating a new daemon or an `r9cpu` exec mode. Add an owned listener supervisor with at most 32 active children, reaping/backpressure, and a per-call handshake watchdog. Redirect fd 2 to a restricted log/sink before authentication. Ship disabled by default; enable only with complete canonical configuration. |
| OD-6 | `rexec` authorization/profile | Add `Service::Rexec` to canonical admission with aname `rexec` and required label `cpu_access`; reuse the existing `cpu` resident profile kind. `import` alone never authorizes shell execution. Do not add a second profile format or new GID in this work. |
| OD-7 | Target-user model | Use one configured mapped account per listener/profile, exactly as canonical CPU/import. `-l user` must equal the resolved directory login and configured account. Use separate configured listeners with distinct addresses/ports for other accounts—they cannot all bind TCP 17009; never use `capuse` or the session token as a user-switch capability. |
| OD-8 | CLI compatibility | Canonical `rx [-l user] [-k profile=<name> [user=<name>]] [--] net!host command...`; reject duplicates, unknown flags, legacy domain/node/mask attributes, and `-e/-T/-r` explicitly. Canonical `rexexec` takes complete cpusrv-style trust fields; retain canonical `dom=`, reject legacy `crl=`, mask/key selectors, and the unused positional `netdir`. |
| OD-9 | Application protocol | Reuse the current six record kinds and 65,536-byte body limit. One command per authenticated connection; no automatic reconnect/replay of non-idempotent commands and no `r9cpu` protocol change. |
| OD-10 | Deployment configuration | Add a disabled-by-default `services.rexec` configuration block only if service-manager deployment is required. Reuse canonical publication/profile options and generate `listen` + per-call `rexexec`; no secrets in Nix, argv, logs, docs, or companions. |
| OD-11 | Rexec quota semantics | Match canonical CPU admission: verify and use unified RBAC for identity, membership, and policy freshness, but do not invent a process quota by misusing FID, byte-I/O, or stream meters. Enforce the listener/session and record bounds directly. Applying GCRA to rexec stdio would be a separate contract with new units and semantics, not parity work. |
| OD-12 | Resume selector and detached lifetime | Require a unique authenticated detached-session selector with full export/origin/mapped/leaf/parent/peer matching and fresh grant/token checks. Freeze its exact encoding and retention timeout before implementation; do not use peer node alone or expose the raw old capability token. Active, ambiguous, wrong-export, expired, or wrong-identity resume fails. |
| OD-13 | Quota and lease scopes | Prefer one meter registry per serving domain/authority, shared by that domain’s exports with full origin identity in the owner key; do not use an undifferentiated cross-domain global table. Retain one lease hub per export/lease domain using at least `(dev,devno,qid.path)`; if the same remote object must coordinate across mounts/exports, require a server-stable backend object identity because local mount identity is insufficient. |
| OD-14 | Ordinary rebind versus migration | Plain rebind/resume is required. Keep `TRECLAIM(LIVE_SWAP)` disabled unless its separate migration authorization/state-transfer contract is approved; do not bundle it into ordinary mount parity. **2026-12-31 addendum (D-26, frozen by `06-16`): superseded for the ticketed `domstate` migration transaction only (implemented by `06-22`; live migration unclaimed) — ticketed certified `LIVE_SWAP` is accepted inside a current `domstate` transaction; unticketed certified `LIVE_SWAP` remains rejected and plain rebind is not `LIVE_SWAP`.** |
| OD-15 | Rexec client revocation guard | Make server-side per-packet/idle witnessed-publication guards mandatory. The initial `rx` CLI has no independent trusted publication inputs, so client completion relies on server revocation closing the sealed channel plus any guard actually returned by the protected-profile handoff; do not claim independent client CRL checking. If independent client publication guards are required, freeze separate trust inputs/API first. |

If any recommendation is rejected, amend this plan and the contract before implementation. Do not let individual agents choose alternate syntax or trust semantics.

## 5. Contract, format, CLI, and configuration deltas

### 5.1 Canonical formats: none

Do not change:

- `R9RBAC\0\0`, `R9GRANT\0`, `R9CRED\0\0`, `R9CRL\0\0\0`, `R9LOGIN\0`, `R9PSNAP\0`, or `R9IDSET\0`;
- canonical Noise Msg1/Msg2/ClientDone/ServerDone sizes or the 33/17/1/50 maximum fragment counts;
- `r9mesh\0\0`, `u16` names, `u32` message lengths, raw maxima, or refusal framing;
- the 4096-byte Factotum RPC boundary or 4000-byte part payload;
- any storage, enrollment, directory, credential, revocation, or migration label/layout;
- `R9CPU1` or `r9cpu` role inversion.

Writable export enables more canonical 9P verbs; it does not create a new wire format. Separately, safe multi-session rebind requires an authenticated detached-session selector. If no existing authenticated field can carry it without ambiguity, its exact encoding is a new contract addition requiring OD-12 sign-off; it is not covered by the “no canonical format change” statement and must not be improvised.

### 5.2 Proposed export control grammar

```text
export <port> <profile> <rpc-path> <user> <uid> <epoch-floor> \
       <publication-dir> <receipt> <witness-pubkey-file> \
       root=<absolute-path> [mode=ro|rw] [telemetry=none|mesh]
mount  <port> <profile> <rpc-path> <user> <ip> <target>
rebind <id> <ip> <port>
rebind <id> <fd>
```

Rules:

- `root=` is mandatory and precedes optional mode/telemetry. Each option appears at most once; `mode` defaults to `ro`, and `telemetry` defaults to `none`.
- Missing, duplicate, misplaced, unknown, or extra operands fail before announce. `mode=rw` is required before a mutable backend may be written; a genuinely read-only backend still refuses honestly in either mode.
- Root is absolute, NUL-free, and contains no empty, `.`, or `..` components. `root=/` is the explicit whole-root case and resolves through the mapped-user namespace reconstructed from the blueprint, not blindly through raw devroot or copied backend FIDs.
- Root must resolve to a directory in the mapped-user `Pgrp` reconstructed from the blueprint at listener creation. Do not re-resolve it through caller-supplied path text on each walk.
- `telemetry=mesh` is a deliberately registered, read-only/policy-gated projection using the exporter’s policy and connection identity. `telemetry=none` inserts nothing and never shadows a real `/net/mesh`.
- Existing no-root export invocations are rejected, not interpreted as the old home subtree.
- `mount`, `rebind`, mount(2) attributes, and canonical attach aname remain unchanged and empty for this export workflow.
- No `export-v2`, `mount-v2`, fixed secret, default seam, `root=boot`, or legacy alias is added.

### 5.3 Proposed `rx`/`rexexec` configuration

Client:

```text
rx [-l user] [-k profile=<name> [user=<name>]] [--] net!host command...
```

- Default claimed user from the local user; `-l` overrides only the claim.
- Exactly one valid profile is required. Optional `user=` must match `-l` or the default claim.
- Protected RPC uses the canonical default path; if a non-default path is required, freeze one explicit canonical operand before implementation rather than hiding it in legacy keyspec attributes.
- Dial parsing retains bare host, host:port, `net!host`, and `net!host!port`, defaulting to 17009.
- Command operands retain the historical single-space join and document it. `--` permits dashed command operands.

Per-call server under `listen`:

```text
rexexec dom=<domain> service=rexec user=<account> uid=<u64> \
      profile=<profile> rpc=<absolute-rpc> \
      publication=<directory> receipt=<file> \
      witness=<64hex> node_digest=<64hex> epoch_floor=<nonzero>
```

`service=rexec` may be implied by the `rexexec` binary but must normalize to the same `Service::Rexec` configuration. No `addr=` is needed under `listen`; if `cpusrv serve` integration is later selected, that is a separate amendment.

Reject `crl=`, `required_groups=`, `factotum_rpc=`, legacy static-key fields, numeric group masks, and positional `netdir`. `dom=` remains a canonical required field, not a legacy alias.

### 5.4 Application-record contract addition

Freeze reuse of:

```text
record = kind:u8 || body_len:u32-le || body
maximum individual body = 65,536 bytes
```

Kinds: CMD 1, STDIN 2, STDIN_EOF 3, STDOUT 4, STDERR 5, EXIT 6. EXIT body is exactly four-byte signed `i32` little-endian. The command is one CMD record, so its encoded command must fit 65,536 bytes; stdin/stdout/stderr streams may span many records. This is a generation-0 sealed byte-stream application protocol, not `r9cpu` and not a new canonical identity format.

### 5.5 Required contract amendment text

After OD-1–OD-15 sign-off, add a dated addendum to `.planning/CANONICAL-MESH-RBAC-CONTRACT.md`:

> **Owner direction — full mount/export and remote-exec parity:** The restricted read-only home-subtree export and fail-closed `rx`/`rexexec` stubs are not completion of WP4. Canonical `#m/ctl export` must support explicit arbitrary roots, writable/create/remove/wstat/directory/sync/stream behavior, persistent multi-connection listening, unified RBAC/quota, shared lease/fencing state, live successor/revocation handling, and mount/rebind/reclaim continuity. The exact `root=`, `mode=`, `telemetry=`, namespace-confinement, listener, successor, and detached-session resume-selector rules are recorded in `CANONICAL-EXPORT-REXEC-FULL-PARITY-PLAN.md`. `rx`/`rexexec` must use canonical protected-profile raw transport and witnessed R9US/unified-policy admission on TCP 17009, with the existing sealed application-record grammar. No legacy seam, decoder, cap-based user switch, anonymous downgrade, alias, or fallback is restored. Canonical identity, credential, CRL, grant, RBAC, Noise, storage, and existing transport encodings remain unchanged, except for the separately signed detached-session resume-selector encoding required by OD-12 if no existing authenticated field is sufficient.

Also:

- Add the rexec record grammar/ceiling to §5 without changing Noise limits.
- Add no-root export, legacy rexec trust selectors, old fixed-Noise/auth forms, cap-based user switching, and fallback attempts to §8 negative requirements.
- Do not weaken any existing rejection rule.

## 6. Full-parity matrix

### 6.1 Kernel export/mount

| Capability | Baseline/current gap | Required canonical outcome | Principal proof |
|---|---|---|---|
| Root selection | Current implicit `/usr/<user>`; baseline boot root had no root operand and was also read-only | Explicit mandatory `root=<absolute>`, `mode=ro|rw` default `ro`, and a provenance-backed `NamespaceBlueprint` reconstructing root `Chan` under mapped-user custody, including `/`; arbitrary writable roots are new owner-approved scope | Valid/invalid roots, root file/nonexistent, `/`, home, arbitrary nested tree, default/explicit mode |
| Namespace traversal | Current `walk_one` does not consult nested mount tables | Provenance-backed namespace reconstruction with MREPL/MBEFORE/MAFTER union/mount/create behavior; later live-namespace binds do not expand export and copied backend FIDs are never reused | Nested mount at root/intermediate/final component, unions, MCREATE refusal, live bind/unbind isolation |
| Attach/walk/open/read/stat/clunk | Existing read-only subset and QID-keyed shared open Chan | FID-owned backend Chan/open/format/lease state with same-QID independence and transactional cleanup | Same-QID different modes/devices, duplicate fid, failed walk/create/remove cleanup |
| Write | Refused by `RootVfs` | Checked `pwrite` with offset+length overflow protection, short-write/error propagation, no directory writes | Offset 0/middle/end, `u64::MAX`, short write, permission denial |
| Create | Default refusal | File and directory create with clean one-component name, mode/OTRUNC handling, duplicate refusal, QID/FID initialization | Create file/dir, duplicate, bad name, nested permission |
| Remove | Default refusal | Remove correct object with open-FID semantics, directory rules, no root removal, refcount-safe subsequent clunk | File/empty/nonempty dir/root/open-remove cases |
| `wstat` | Read-only refusal | Parsed exact stat record; safe rename, truncate, mode/owner/mtime semantics through kernel FS, no root rename/escape | Malformed record, rename, truncate, `..`/NUL/slash, owner/mode denial |
| Directories | Read-only listing only | Directory create/remove/rename and stat-format reads with offsets and no raw writes | Nested mutations and directory read offset cases |
| Sync | Default refusal | Durable commit hook returns success only after backend completion; fenced sync checks generation | Sync success/failure, write→sync→reopen, stale fence |
| Stream/volatility | Real boot files treated immutable | Correct mutable volatility; no false immutable/page-manifest claim; stream offsets/refcounts and open-mode checks | Volatile/leased/immutable fixtures, max/invalid stream, resume |
| Leases/fencing | Session-local lease maps plus optional broker | Shared listener-wide broker/coordinator so multiple clients cannot obtain conflicting leases or bypass revocation/fences | Two-client read/read, read/write, write/write, revoke, stale generation |
| Unified RBAC | Bound at session setup | Every mutation re-evaluates canonical path/verb permissions; open-handle demotion on valid policy successor | Role/narrow/guardrail/direct/provider/scope tests, seq >2^32 |
| Quota | Shared `Arc` exists but only one connection today | Prefer a serving-domain/authority meter registry shared across that domain’s exports with full origin identity in owner keys; no per-connection reset or cross-domain collision | Two clients/exports exceed aggregate BPS/IOPS/FID limits, debt rebase/cancel/commit, domain separation |
| DAC/ownership | Current listener requires `iseve` | Operations execute with mapped-user authority and normal backend permission checks; `iseve` configures but does not implicitly read/write everything | Mapped-user-only file, other-user file, owner/mode/wstat cases |
| Synthetic mesh stats | RootVfs contains a projection, but canonical serve never registers stats_caller, so it is not currently usable | `telemetry=none` inserts nothing; `telemetry=mesh` explicitly registers a read-only/policy-gated projection with correct owner/policy. No real `/net/mesh` is shadowed by default | telemetry modes, `/net/mesh*` access matrix, root `/`, root `/net`, mutation attempts |
| Publication updates | Exact receipt/sequence required | Verified successor atomically updates policy/CRL or closes on identity/effective-set change; rollback/stale/missing closes | Successor ACL/quota, group change, CRL revoke, receipt/clock rollback |
| Multiple clients | One accept then listener drop; legacy had persistent bounded workers, connection IDs, status and cleanup | Persistent bounded accept loop, per-connection identity/VFS/FID/RPC, shared quota/lease state, and accurate status/stats lifecycle | 32 concurrent + backpressure, independent credentials, one bad caller nonfatal, counters/rows cleaned up |
| Mount writes | Client mount supports 9P but server refuses | Writable mount with Rerror propagation and no client root selection | Create/write/readback/rename/remove through `#m/ctl mount` |
| Rebind/reclaim | Client attempts replay, but one-shot listener, certified reclaim/adopt refusal, and discarded VFS state make it nonfunctional | Authenticated unique detached-session selector; same ExportSession/VFS survives with open writable FIDs, formats, streams, leases and debt; old worker fenced before adoption | Rebind during write/stream/lease, wrong/active/ambiguous/expired selector rejected, restart |
| `#M` loopback | Separate test seam | Unchanged and never used to bypass production root/auth/RBAC | Loopback regression plus production-only negative tests |
| Retired forms | Removed in WP6 | Continue to reject fixed seam, old fixed Noise/CRL/policy, versioned verbs, no-root command, and anonymous fallback | Explicit negative tests, no listener side effect |

### 6.2 `rx`/`rexexec`

| Capability | Baseline/current gap | Required canonical outcome | Principal proof |
|---|---|---|---|
| Listener | Current stubs; baseline per-call under `listen` | Existing `listen` accepts on 17009 and execs configured `rexexec` per call | Two-guest and loopback calls, disabled-by-default config |
| Client dial/auth | No concrete canonical `AuthMethod` | Protected profile, generic raw `rexec` exchange, canonical ClientDone, sealed stream | Real client/server Factotum profiles and maximum fragments |
| Server auth/admission | No public generic cpusrv handoff | `Service::Rexec`, `cpu_access`, public authenticated session + guard/watch handoff | Wrong aname/profile/service and missing group denied |
| Identity mapping | Legacy claimed uname + capuse | Witnessed R9US name mapping and unified-policy mapped `User(dom,uid)` equal to configured account; no capuse | Full-width IDs, wrong claim/account, zero capuse assertion |
| Authorization label | `IMPORT_GROUP` constant might imply equivalence | Only `cpu_access` authorizes rexec; import-only has no shell authority | cpu allowed, import-only/missing label denied |
| `-l`/`-k` | Baseline meaningful but current stubs ignore | Strict canonical claim/profile parsing, duplicates/unknown/legacy attrs rejected | Attached/detached forms, `--`, mismatched user, stale flags |
| Server args | Legacy dom/crl/netdir insufficient | Complete witnessed publication/receipt/profile/node-digest/epoch config | Missing/unknown/legacy fields refused before call effects |
| Command | One lossy CMD record | One valid UTF-8 CMD ≤65,536; single-space join documented; no empty command | Boundary, oversize, multiple CMD, invalid UTF-8, dashed args |
| Standard I/O | Reusable but unjoined client stdin thread | Chunked stdin/stdout/stderr with half-close, backpressure, joined forwarding and no post-revocation output | Empty/large input, separated streams, early EOF, broken pipe |
| Exit status | Existing i32 record; multicall clamps locally | Remote exact 0/nonzero i32 record; EOF before EXIT and malformed EXIT fail | 0, 1, other nonzero, abnormal child, malformed/early EOF |
| Process execution | `RcRunner` plus global child PID | Per-call `newns(mapped_user)`, `RFNOLEGACY`, per-session child/process-group state, `/bin/rc -lc` | Correct user/namespace/env/cwd, two concurrent children no cross-kill |
| Revocation/policy | LiveCrl only is insufficient; profile-only client has no independent trusted publication guard | Server per-packet and idle receipt/publication/CRL/policy guard closes transport and exact child; client handles that closure and any guard actually returned by its handoff | Leaf/parent/UID revoke, policy/mapping/group change, clock/receipt rollback, client sees failure before EXIT |
| Resource bounds | No production session limit | Listener/session cap, 64 KiB record cap, handshake bounds, cancellation and no unbounded buffering | Max fragments/records, 32 sessions/backpressure, oversize rejection |
| Reconnect | None specified | No automatic replay; one command per authenticated call; caller may explicitly retry | Disconnect before/after CMD and before EXIT, no duplicate execution |
| Retired forms | Fail-closed stubs | Reject old fixed Noise, credentials/CRLs/grants, static keys/masks, `$dom`, `node=`, capuse and anonymous calls | Negative tests prove no newns/spawn/fallback |
| Dead code | `remote/ninep.rs` unused plain 9P client | Remove module/file only after repo-wide consumer check; retain wire rejection tests | Full nettools and workspace builds |

## 7. Recommended kernel export architecture

### 7.1 Configuration and listener state

Introduce an immutable `ExportConfig` parsed by `certified::control`, then dispatch a mapped-user worker before any root or backend attach. That worker constructs the long-lived `ExportInstance`; the iseve ctl context never resolves the root or attaches a mount that later workers reuse. The instance owns:

- port/profile/RPC path;
- configured mapped user and full-width UID;
- epoch floor/publication/receipt/witness paths and verified initial checkpoint;
- a `NamespaceBlueprint` containing the caller-visible topology and reattachment provenance, plus the reconstructed mapped-user `slash`, `dot`, `Pgrp`, root `Chan`, and mount/union state;
- owned artifact bytes needed to reconstruct `Authorized` in long-lived workers; the current borrowed `Authorized<'a>`/`Watch<'a>` cannot simply be moved into them;
- shared verified directory/policy/CRL state and current publication generation;
- the OD-13 scoped `PrincipalMeterTable` and one deliberately retained lease hub;
- bounded active/detached/closed connection registry, listener workers, telemetry rows, and shutdown generation.

Per accepted connection construct:

- a new Factotum RPC channel from the configured path;
- a fresh `Agent`/canonical server exchange;
- peer credential bytes and `CertifiedExport` binding (move the current single `Authority.credential` slot out of listener-wide state);
- a fresh `ConnectionState` containing `ExportSession`, FID/meta/generation state, open-file map, nonzero client ID, and per-connection lease registration;
- a fresh FID-aware kernel VFS rooted in the reconstructed mapped-user namespace; the ConnectionState and VFS have the same lifetime across active, detached, rebind, and closed states;
- independent sealed transport, receipt guard registration, telemetry-row guard, and close/watch handles.

A fresh connection normally gets a fresh FID space. Rebind selects exactly one detached ConnectionState through the OD-12 selector; it never adopts by peer node alone. Detached expiry clunks fids and releases quota, lease, telemetry, and VFS resources.

Shared and per-connection state must not be mixed merely to simplify `serve`’s signature.

Use a persistent accept loop with a maximum of 32 active workers. Stop accepting at the cap until a worker is reaped. A rejected caller does not close the listener. Fatal root loss, clock rollback, or trust/publication failure increments the shutdown generation and closes every session. Registry, queue, mount-chain, and detached-session tables all have independent bounds.

`iseve` authorizes syntax/configuration only. Enter mapped-user custody before capturing the namespace, root, mount, or backend FID. Each worker then operates as that user and opens a fresh protected-profile RPC conversation per handshake. If direct kernel namespace export cannot guarantee this ordering, make userland delegation the normative implementation rather than silently elevating.

The legacy command blocked in its listener loop; preserve that lifecycle unless the owner explicitly requests a registration/unexport API. Do not invent a new control verb or return an export ID as part of this work.

### 7.2 FID-aware kernel VFS and optional synthetic telemetry

Move/generalize the current `RootVfs` machinery into a configurable FID-aware kernel VFS, preferably a new `port/src/mesh/chan_vfs.rs` so `mesh.rs` does not grow further. Preserve synthetic telemetry as a separately optional decorator rather than duplicating or unconditionally inserting it in the mutable backend.

Recommended split:

- `ChanVfs`: reconstructed mapped-user namespace, per-FID root/walked `Chan`s and open state, real `(dev,devno,qid.path)` identity, mutation, sync, volatility, and refcounts.
- Optional `MeshNamespaceVfs` or equivalent decorator, enabled only by `telemetry=mesh`: reserved synthetic `/net/mesh` QIDs, correctly registered caller/stats rows, exporter-policy checks, and read-only open/read/stat/clunk behavior.
- `RootVfs` may remain as an internal implementation name during refactoring, but no public compatibility alias or implicit boot-root behavior remains. Final naming should describe the configurable FID-aware backend.

When telemetry is enabled:

- reserved synthetic paths are handled before real backend lookup and never collide with real `(dev,devno,qid.path)`/FID identities;
- only the existing authorized walk/open/read/stat/clunk paths are available;
- create/write/remove/wstat/truncate and unsupported sync never reach a writable synthetic file;
- stats use the exporter’s policy and correctly registered connection owner, not an unrelated global `STATS_POLICY` override.

When `telemetry=none`, no artificial nodes are inserted and a real `/net/mesh` is never shadowed. No synthetic `#m/ctl` is exported. Actual device/control nodes under an arbitrary root remain subject to mapped-user, export RBAC, and their own device authorization; refuse non-storage device nodes if those semantics cannot be guaranteed safely.

### 7.3 Root confinement and path safety

At listener creation:

1. Parse `root=`, `mode=`, and `telemetry=` with one canonical parser shared with control tests. Before worker dispatch, record a `NamespaceBlueprint` containing mount order/flags/union topology and source-specific reattachment provenance. Do not call `Pgrp::deep_copy`: its `dup()` preserves each mount’s backend `Mnt`/FID identity (`pgrp.rs:728-760`; `devmnt.rs:5557-5575`).
2. Enter mapped-user custody before any mount/backend attach. Reconstruct `slash`, `dot`, and `Pgrp` by freshly opening/binding/mounting each required source in blueprint order. Device/bind mounts need reproducible source and flags; authenticated `DEV_MNT` mounts need canonical reauthentication and a fresh backend attach. If any mount on the selected path lacks safe provenance, reject the export or use normative userland delegation.
3. Resolve and open/attach the configured absolute root with namespace-aware `namec(..., NamecMode::Open)` against that reconstructed namespace and require a directory. Validate root type, access, and initial mapped-user/backend permission policy before opening Factotum or announcing the port.
4. Retain the reconstructed namespace and root for the export lifetime. Later live-namespace binds/unmounts do not expand or redirect the export; underlying filesystems remain live and may mutate normally.

`root=/` means the caller-visible namespace topology recreated under mapped-user custody after normal final mount/union resolution, not the worker’s unrelated home namespace, cloned hostowner mounts, or raw devroot attach unless no mount covers `/`. RBAC paths are export-relative, not host-absolute paths.

For every client operation:

- accept only one nonempty component per walk/create step; reject `.`, `..`, `/`, NUL, invalid UTF-8 where the backend requires text, and oversized components;
- always walk relative to the current fid’s `Chan`, never by concatenating caller data into an absolute `namec` path;
- do not accept attach aname or wstat rename as a mechanism to escape the root;
- reject root removal/rename and writes to the root as though it were a regular file;
- use namespace-aware one-component walks with mount-chain consultation rather than `walk_one`; use `walk_one_union` semantics for MREPL/MBEFORE/MAFTER order (`port/src/namec.rs:1114-1165`) and `create_chan_union(..., nomount=false)` so MCREATE and server refusals are honored (`namec.rs:1336-1437`);
- open directories through `open_chan` for union snapshots and per-open formats; remove/wstat operate on the resolved backing `Chan`, never emulated with string rules;
- preserve host `Chan.path` for mount-table operations while maintaining a separate export-relative RBAC path; nested mount roots are not permission to remove the underlying mount point;
- recheck attachment/mount/QID/dev changes and root replacement/rename races rather than assuming initial resolution is permanent;
- apply optional synthetic telemetry rules independently of real path resolution.

Plan 9 has mounts/binds/unions rather than POSIX symlink semantics. Do not claim that rejecting `..` alone confines a namespace. Tests must include nested attachments, unions, final-component redirects, and dynamic live-namespace changes proving snapshot isolation.

### 7.4 Operation mapping and open-FID semantics

Add FID-aware hooks for the namespace backend while retaining default adapters for existing `ExportVfs` implementations. Attach/clone/walk carry source and destination FIDs; open/create carry FID, mode, format, and full `perm`; mutation/read/write/stat/wstat/sync/remove/clunk address exactly one FID. The dispatcher must reject duplicate live FIDs, clean partial walks, and preserve child-scope permission evaluation. For an existing object, acquire/reserve its lease before any open/truncation effect. Create has no object QID yet, so use a parent-directory/name reservation keyed by `(dev,devno,parent_qid.path,canonical_name)` to serialize conflicting creates across the listener. Hold that reservation through create, then atomically install the new object’s lease before any subsequent open/truncation effect. If the backend/broker cannot make create-plus-lease-installation atomic, either implement create without a lease under the parent/name reservation or reject leased creation; never leave a phantom object or pretend an object lease existed before its QID existed. Subsequent failure releases reservations without mutating storage. Transactional rollback alone is not valid for arbitrary backends—an OTRUNC mutation cannot be undone by deleting a newly created file.

| VFS operation | Required backend behavior |
|---|---|
| `walk` | Refcounted one-component relative walk; validate directory, confinement, QID/version, and map insertion without leaking channels on error |
| `open` | Idempotent-per-fid open with correct mode, directory rules, `OTRUNC`, `OAPPEND`, binary/ASCII format latch, and no accidental second truncation |
| `read`/`read_with_format` | Bounded allocation, checked offset/count, directory stat encoding, file pread, no stale open mode |
| `write` | Checked `offset + len`, regular-file/open-mode checks, pwrite/append semantics, short-write/error propagation |
| `stat` | Exact standalone stat record from current backend metadata, including current size/version/mode/owner |
| `wstat` | Fully parse record first; check source and destination scopes before rename; apply allowed rename/truncate/mode/owner/mtime changes and atomically update all affected FID/descendant path/scope/lease metadata; reject malformed/escape cases before mutation |
| `create` | Carry full `Tcreate.perm`; create file or directory under current dir with safe name/mode, initialize FID/QID/open state, no duplicate or channel leak; subsequent open uses child-scope permissions |
| `remove` | Consume exactly one FID on every outcome with normal directory/root rules; avoid a second ORCLOSE removal while keeping other FID/Chan refs valid |
| `clunk` | Exactly-once close of per-FID state and decrement of `Chan` refs; no double close after remove/reclaim/rebind |
| `volatility` | Return the actual class; mutable files must not be advertised immutable and no page-manifest capability is invented |
| `sync`/`sync_fenced` | Invoke the real durable backend hook and only then return success; stale lease fence never reports durable success |

#### Rename and scope transition

`Twstat` currently authorizes against the old FID scope and `FidAction::Touch` does not update `meta.path`/`scope_id` (`exportfs.rs:2224-2227,2372-2377,4184-4187`). Per-connection VFS/FID state remains owned by that ConnectionState, but a bounded listener-wide `NamespaceIndex` tracks `(connection_id,fid) -> path/scope/object/lease metadata` for coordination. A listener-wide `RenameGate` gives ordinary operations a shared/read side and rename an exclusive/write side, preventing another connection from operating between backend rename and metadata installation. C1 owns the index/gate; C2 owns per-session updates. This is coordinated shared metadata, not unrestricted shared VFS/FID state.

Before any rename:

1. Acquire the `RenameGate` exclusively after checking that it can be acquired within a bounded wait; otherwise reject without mutation. Compute source and destination export-relative paths and required permissions. Require the source WSTAT check plus destination-parent/destination-scope checks defined by policy; reject rename into a scope that the principal could not create or mutate in.
2. Resolve destination collision, root/mount-root, and descendant effects before backend mutation.
3. Precompute updates for the addressed FID, every other FID naming the same object, and every descendant FID when a directory moves. Include path, `scope_id`, cached-permission invalidation, lease object metadata, quota validation, and stateless-epoch/fencing implications across the shared listener registry.
4. If any affected FID cannot be safely reauthorized or lease/fence state cannot be transitioned, reject the rename before mutation.
5. Apply backend rename and atomically install all metadata updates in the `NamespaceIndex` and each owning ConnectionState while the exclusive gate remains held. Ordinary operations resume only after all updates succeed. Never leave subsequent operations authorized against the old path. Lease identity follows the backend object where possible, not stale path text, while lease permission is re-evaluated under the destination scope.

Test rename between differently restricted scopes, same-QID aliases, directory descendants, other connections, collision, and rollback. A successful backend rename with a failed metadata update is a fatal consistency bug and must not be reported as an ordinary successful operation.

QID-keyed `chans` state is not an acceptable mutable-production model. Key open backend state by export FID and use `(dev,devno,qid.path)` only for backend object/lease identity; `qid.vers` is an object version/generation and must never be part of the stable lease key. Same-QID FIDs must retain independent modes, formats, offsets, and ORCLOSE/lease behavior. Keep the trait change internal and coordinated across `exportfs.rs`, not a new public protocol.

Use `Immutable` only for genuinely read-only nodes, `Leased` for mutable regular files with valid leases, and `Volatile` for mutable directories/synthetic stats unless directory lease semantics are explicitly implemented. Failed create/open/lease/remove paths must leak no FID, Chan, quota token, or lease pin.

### 7.5 Authorization, ownership, quota, and lease ordering

For each operation, preserve this order:

1. Sealed-frame/replay/transaction validation.
2. Current receipt/publication/fresh-CRL and identical credential-binding check.
3. Certified protocol verb/path/base checks. Replace the current ignored `_base` with validated export-relative paths; host absolute paths never become RBAC scopes.
4. Unified RBAC evaluation against the canonical full-width origin/mapped identity, effective groups, scope, policy generation, and open-FID owner. Create checks the parent CREATE permission; the subsequent open/read/write uses the child scope rather than a cached parent mask.
5. Quota precharge/reservation using the OD-13 serving-domain/authority meter registry; cancellation on every failure path.
6. For an existing object, acquire/reserve its lease before open/truncation. For create, first acquire the parent-directory/name reservation; create itself has no QID on which to acquire an object lease. After create returns the QID, atomically install the object lease before subsequent open/truncation. Current `acquire_open_lease` runs after VFS open/create (`exportfs.rs:3740-3777,4144-4158`), so move admission ahead of effects rather than relying on rollback.
7. Backend operation under the configured mapped-user authority and normal filesystem DAC/ownership rules; `iseve` authorizes configuration, not blanket data access.
8. Commit actual quota and FID/generation/lease state, and emit the reply only after backend success. Later failure releases/downgrades the pre-acquired lease without touching storage.
9. Durable/fenced sync only after the relevant backend and lease generation checks succeed.

Required permission mapping must be explicit and covered by denial tests:

| Operation | Canonical permission requirement |
|---|---|
| Walk/traverse | `WALK` on every traversed scope |
| Read-open/read | `READ` |
| Execute-open | `EXEC` only; do not add a READ requirement |
| `Tstat` | `STAT`, not READ |
| Open/write/truncate/append | `WRITE`; OTRUNC is an effect and cannot precede lease admission |
| Create file/directory | `CREATE` on the parent; subsequent open uses the child scope’s required permission |
| Remove | `REMOVE` on the target/parent as defined by the unified evaluator |
| `wstat` | `WSTAT` on source plus destination-parent/destination-scope permission for rename; truncate also requires `WRITE` |
| Shared-read lease | `READ | LEASE_READ` |
| Exclusive-write lease | `WRITE | LEASE_WRITE` |
| Read stream | `READ | STREAM` |
| Write stream | `WRITE | STREAM` |
| Sync/fenced sync | `WRITE`; a write-lease-fenced sync additionally requires a valid current `LEASE_WRITE` generation |

`Tsync` currently branches to `handle_tsync` without `check_certified`/`rbac_action` (`exportfs.rs:3456-3460,4003-4050`), and stream currently checks only READ/WRITE (`exportfs.rs:2558-2564`). Add certified identity and the exact permission checks above before any backend sync/stream effect. Do not assume `Authority::permits` alone enforces RBAC on special paths.

Changing a file’s owner/mode does not change the authenticated principal, policy binding, or meter owner. Do not translate legacy user/group strings into mask authority.

Retain one lease hub per export/lease domain; repeated arch `lease_hub()` factory calls are not a singleton. `ExportSession.leases` is session-local and may remain so only for session-owned handles; conflict detection and revocation must use shared lease-domain state using at least `(dev,devno,qid.path)` and a server-stable backend object identity when coordinating one remote object across mounts/exports. Rebind must atomically transfer ownership and fence the old transport before any new write/stream effect.

`QuotaOwnerKey` must include enough domain/origin identity to prevent cross-domain collisions. Per-export tables alone permit cross-export aggregation bypass; an undifferentiated global table permits cross-domain collisions. Implement the OD-13 registry explicitly.

### 7.6 Successor publication and revocation

Replace exact-receipt-only state with a listener-wide `PublicationState` that can validate and install a successor atomically:

1. Read one bounded receipt and trusted time; reject rollback immediately. If bytes are unchanged, run ordinary freshness checks.
2. If changed, verify witness signature and `Checkpoint::check_successor(previous)`, then load bounded users/users.sig/policy/current.crl and build a completely new `Authorized` snapshot and unified `DecodedPolicy`. Use `refresh_crl` for CRL-only successors where applicable.
3. Recheck that the receipt did not advance during loading. Never expose a mixed old/new snapshot and never continue with old authority after observing an invalid successor.
4. Mark the export `Reloading` and stop new operations. Drain already-admitted operations; their completion is the revocation linearization point. Do not hold publication/policy locks across callback or network I/O.
5. Compute every session identity and every FID’s effective permissions under the staged policy. Prepare lease transitions, cancel deferred requests, and roll back their quota receipts exactly once.
6. Atomically install checkpoint, CRL, and contents of the existing shared policy handle, then update surviving sessions’ current identity/generation. Immutable initial epoch/sequence remain diagnostic handshake state, not equality requirements for every successor.
7. Close/fence only sessions whose credential, origin/mapped principal, user, import membership, leaf/parent refs, or effective-group bytes are no longer admitted. CRL-only and quota-only successors preserve lease generations.
8. For WRITE removal while READ remains, stop new writes, flush admitted dirty data, perform and acknowledge a write-to-read lease downgrade, update FID metadata, then activate demotion. Timeout/failure fences only the affected client. Add a policy-driven broker API rather than releasing stale write authority without invalidation.
9. Preserve debt by full origin owner, rebase rates, keep FID tokens balanced, block new opens above reduced FID ceilings rather than arbitrarily destroying existing FIDs, and never reset meters on reconnect or replacement.
10. Release the Reloading gate; surviving fids re-evaluate on their next operation.

Do not broaden an existing grant to match a new effective set. Such a change requires a fresh authenticated session. Publication must write artifacts first and publish the receipt last; the current `is4live` deploy fixture already provides that ordering model.

### 7.7 Mount-side behavior

No new mount-side root selector is needed:

- the client attaches the server-configured root with empty aname and may walk below it locally;
- writable 9P replies and Rerrors propagate through the existing mount driver without fallback;
- each mount is an independent canonical session and counts toward the listener cap;
- rebind presents the OD-12 authenticated detached-session selector after fresh canonical auth; the old worker is fenced before the same server session/VFS is adopted and open writable FIDs/streams resume;
- wrong-export, wrong-identity, active, ambiguous, expired, old-token, or peer-node-only adoption fails without mutating mount state; `LIVE_SWAP` remains rejected; *(2026-12-31 addendum: superseded for the ticketed `domstate` migration transaction only (implemented by `06-22`; live migration unclaimed); unticketed `LIVE_SWAP` remains rejected and ordinary rebind is not `LIVE_SWAP`.)*
- remove hardcoded `glenda` from generic MAEAD setup/`devmnt::attach`, require exact rebind arity on both forms, and bind mount records/rebind permission to the mapped user;
- rebind during active I/O either quiesces through the documented path or fails cleanly without an apparently usable mismatched mount;
- credential/reference changes require a new mount/authentication ceremony and never mutate an existing authenticated channel;
- multi-client lease and quota behavior is coordinated server-side, not inferred from independent client meters.

### 7.8 Alternatives and rejected shortcuts

- **Direct FID-aware kernel namespace export (recommended):** preserves the canonical `#m` listener and current protocol, but requires the worker identity, `Pgrp`, transactional dispatch, successor, and detached-resume work above. Making only `RootVfs::write` call `pwrite` is not a viable implementation.
- **Userland delegation:** a `#m` front end could delegate arbitrary trees to canonical `cpusrv import`/`exportfs`, gaining cleaner mapped-user custody. This still requires multi-connection, unified RBAC/quota, successor, and detached-rebind semantics without double enforcement. Make it the normative implementation if direct kernel workers cannot guarantee mapped-user custody before root/backend attach; do not present `cpusrv import` alone as `#m` parity.
- **Fail-stop on every receipt change:** safe but does not meet the requested valid-successor/open-handle demotion target without a new owner narrowing.
- **Multi-connection without rebind:** simpler, but requires explicitly rejecting/removing `rebind` and documenting lost open FIDs. Keeping the current verb while certified reclaim/adoption is impossible is not an acceptable end state.
- **Client-selected `aname` subtree or migration `LIVE_SWAP`:** outside the recommended initial contract. Server-side `root=` is sufficient for arbitrary export; `LIVE_SWAP` needs a separate migration proof. *(2026-12-31 addendum: superseded for the ticketed `domstate` migration transaction only (implemented by `06-22`; live migration unclaimed) through the separate migration contract; still outside ordinary mount parity and unticketed `LIVE_SWAP` remains rejected.)*
- **Legacy initial-mount retry count:** baseline made three attempts, but this is a reliability refinement rather than a security/operation prerequisite. Keep the current single canonical attempt unless the owner explicitly requests exact retry parity; never retry through a different auth format or leave a partially bound mount.

## 8. Recommended `rx`/`rexexec` architecture

### 8.1 Components and ownership

- `meshsession`: add a generic protected raw-dial and sealed byte-stream handoff parameterized by canonical service name, leaving CPU/import terminal behavior unchanged.
- `cpusrv`: add `Service::Rexec` with aname `rexec` and required label `cpu_access`; expose a small authenticated byte-session + per-packet guard + idle-watch handoff from the existing listener/admission stack.
- `nettools`: own strict CLI, the production adapters, record driver, per-call server, and `RcRunner`. Do not duplicate R9US/policy verification there.
- Factotum: no production change under the recommended design; reuse `cpu` protected profiles.
- `listen`: owns TCP acceptance and per-call exec on fds 0/1, exactly as the baseline deployment model. Add a service supervisor in `nettools/src/remote/listen.rs` with a 32-child cap, reaping/backpressure, and per-call handshake watchdog. Existing accept loops are unbounded (`listen.rs:564-591,742-781`), and `Exchange` checks deadlines only around potentially blocking I/O (`meshsession/src/segmented.rs:62-107`), so a generic handoff alone is insufficient.

Do not use `cpusrv::client::dial_mesh` unchanged: it defaults to 17010, restricts terminal names, and enters CPU-specific channel/bootstrap behavior. Generalize the lower-level raw transport instead.

Do not use `AuthMethod::crl() -> Option<Arc<LiveCrl>>` as the production guard. Replace/extend the boundary with the canonical `admission::Session` and checks that recompute the witnessed unified policy binding.

### 8.2 Client sequence

1. Strictly parse `-l`, `-k`, operands, duplicates, and `--` before opening RPC or TCP.
2. Resolve the claimed username locally and validate optional `user=` agreement.
3. Validate the protected profile name and readiness; stale/missing trust state fails before dialing.
4. Open the protected Factotum RPC and dial port 17009.
5. Run raw `rexec` client exchange with canonical Msg1/Msg2 and complete `ClientDone`; reject zero secret/token/peer or wrong peer/service/user.
6. Seal the remaining byte stream. Install a client-side guard only if the generic protected-profile handoff actually returns one with trusted freshness inputs; otherwise rely on the server’s mandatory per-packet/idle witnessed-publication guard to close the channel. Do not fabricate or claim an independent client CRL guard from the current profile-only CLI.
7. Send one CMD record, forward stdin until EOF/half-close, and concurrently forward stdout/stderr without reordering within each stream.
8. Require one well-formed EXIT before clean completion. EOF, wrong record, revocation, or malformed status before EXIT is an error and never fabricates status 0.
9. Join forwarding tasks and close both halves; do not leave a detached stdin thread writing into a reused session.

No `$dom`, peer `node=`, legacy discovery, static keys, old profile selectors, or anonymous empty-certificate mode.

### 8.3 Server sequence per call

`listen` clones the network data file into stdin, stdout, and stderr (`listen.rs:523-540`). First parse silently into a validated configuration and reject invalid arguments before any process-visible effect. Then, before any diagnostic, namespace operation, preflight, or authentication, redirect process fd 2 to a restricted append-only log or deliberate sink with secret redaction. Never leave it attached to the call: server errors and even nonfatal `newns` messages would otherwise inject cleartext into the sealed stream. Child command stderr continues only through STDERR records; after revocation neither diagnostics nor EXIT may reach the call.

1. Parse complete canonical configuration and reject legacy/missing fields before any namespace or process effect.
2. Enter the isolated service context and preflight protected profile, publication, receipt, witness, node digest, and mapped account.
3. Run canonical raw server exchange through the public cpusrv admission handoff under a per-call watchdog/read-timeout that closes blocked I/O, reaps the child, and counts against the listener’s 32-session cap.
4. Require aname `rexec`, `Service::Rexec`, `cpu_access` in effective groups, mapped `User(dom,uid)`, resolved directory user, and current process user all equal to the configured account.
5. Recheck receipt/publication/CRL immediately before `newns` and again immediately before spawning the command.
6. Call `newns(mapped_user)` and apply `RFNOLEGACY`; never call `capuse` or remount Factotum based on a peer claim.
7. Construct the sealed byte stream using the authenticated session result; install per-packet and idle guards.
8. Read exactly one valid UTF-8 CMD record with a nonempty command and a 65,536-byte maximum.
9. Run `/bin/rc -lc <command>` with `service=rx`, canonical home/namespace, and per-session child/process-group state.
10. Pump stdin/stdout/stderr with backpressure. On revocation/policy failure, close transport, hang up/kill the exact child, and suppress further output and EXIT.
11. Otherwise emit the exact child exit status as four-byte `i32` LE, close write, and reap all child/forwarding state.

Use separate configured listeners for separate target accounts. No arbitrary cross-user switch is part of canonical parity.

As with canonical CPU admission, the unified policy supplies verified identity, membership, and freshness. Do not fabricate a command-process quota from FID or stream meters. The listener/session cap and 65,536-byte record bound are independent resource limits; any future stdio GCRA semantics require a separate owner-approved contract.

### 8.4 Record and process hardening

Retain the wire grammar but fix implementation hazards:

- Reject oversize, multiple, empty, or invalid-UTF-8 CMD records; do not use `from_utf8_lossy`.
- STDIN_EOF and EXIT must have the required body shape; reject STDIN after EOF and records after terminal status.
- Split large stream data into ≤64 KiB records without buffering the entire stream.
- Preserve stdout/stderr separation and per-stream order with synchronized writes.
- Handle half-close: stdin EOF must not force loss of remaining stdout/stderr/EXIT.
- Join or deliberately cancel all I/O threads; do not leave writes after session teardown.
- Replace global `CHILD: AtomicU32` with per-call child/process-group ownership so one revoked call cannot hang up another.
- Define abnormal child termination as nonzero and never confuse transport failure with remote exit.
- Do not auto-reconnect or replay a command after disconnect.

The record body ceiling is not a license to allocate unbounded aggregate command/stream buffers.

### 8.5 Dead code and deployment

After a repo-wide consumer audit, remove `remote/ninep.rs` and its `pub mod` if still unused; it is plain 9P2000 and supplies no canonical rexec functionality. Keep `remote/mod.rs` and package alias lists for `rx`/`rexexec` because they become real commands again.

If service-manager deployment is included, add a disabled `services.rexec` block that generates `listen` plus per-call `rexexec` using canonical trust configuration. Do not open 17009 by default. Reuse existing alias/package inventories; no rename is needed.

Fix the existing stale `meshsetup` `CpusrvSpec::args` emission of `factotum_rpc=` and `required_groups=` if that code is touched for rexec provisioning; current `cpusrv` rejects those fields. Do not copy that stale pattern into rexec configuration.

## 9. Work packages and disjoint ownership

WP-A must be complete before production edits. WP-B and WP-D can then run in parallel. WP-C depends on WP-B; WP-E depends on WP-D; WP-F depends on their public interfaces; WP-G verifies integrated code; WP-H records evidence last.

### WP-A — Freeze parity interfaces and build the test plan

**Files:** `.planning/CANONICAL-MESH-RBAC-CONTRACT.md`, this plan, `.planning/CANONICAL-MESH-RBAC-EXECUTION.md` only when decisions/results actually exist.

**Tasks:**

1. Obtain OD-1–OD-15 sign-off and insert the dated contract addendum.
2. Record that this decision postdates legacy deletion; do not alter the earlier execution chronology.
3. Turn the parity matrices into named host/live test cases and assign owners.
4. Confirm exact namespace-reattachment/union/FID-aware APIs and the generic cpusrv byte-session handoff shape against current source.
5. Freeze the resume-selector encoding, detached timeout, quota/lease scopes, successor linearization, and write-to-read lease downgrade contract.
6. Reserve file ownership and integration order for parallel agents.

**Exit:** signed exact CLI/config/record text, namespace/attachment semantics, listener bound, resume selector, quota/lease scopes, and no unresolved agent discretion about trust or identity.

### WP-B — Writable arbitrary-root kernel VFS

**Depends:** WP-A.  
**May run parallel with:** WP-D.

| Agent | Owned files |
|---|---|
| B1 root/config | `port/src/mesh/certified.rs` control parsing/root validation; associated mesh unit tests |
| B2 kernel VFS | new `port/src/mesh/chan_vfs.rs`; `port/src/mesh.rs` RootVfs extraction/optional telemetry only; `port/src/namec.rs` and `port/src/pgrp.rs` for namespace-snapshot/union helpers |
| B3 export session | `port/src/exportfs.rs`, `port/src/exportfs/certified.rs` only for internal FID/mutation/rebind hooks |
| B4 tests | new `port/tests/certified_export_parity.rs`; `port/tests/mesh_stats_namespace.rs`; `xtask/src/test9p.rs` registration by the integrator |

**Steps:**

1. Implement mandatory root plus mode/telemetry parsing and early validation.
2. Record the `NamespaceBlueprint` and reattachment provenance, reconstruct `Pgrp`/root under mapped-user custody, and implement namespace-aware nested mount/union/create operations without cloning backend FIDs.
3. Implement FID-owned backend state, full create permissions, pre-effect lease admission, transactional create/open/remove cleanup, mutation, directory, sync, volatility, and refcounts.
4. Keep canonical RBAC/quota/revocation ordering ahead of every effect and mapped-user backend custody.
5. Add path, union, same-QID, ownership, malformed-stat, offset, sync, and telemetry mutation tests.

**Exit:** single-connection arbitrary-root create/write/read/stat/wstat/create-dir/remove/sync/stream tests pass on host; nested mount/union, same-QID FID independence, root/path, transactional cleanup, and optional telemetry attacks fail safely; no multi-connection or rebind work claimed yet.

### WP-C — Persistent multi-client listener, successor policy, and mount continuity

**Depends:** WP-B.

| Agent | Owned files |
|---|---|
| C1 listener | `port/src/mesh/certified.rs` persistent config/accept/worker/per-connection Agent state plus bounded `NamespaceIndex` and `RenameGate` ownership |
| C2 shared policy/lease | `port/src/exportfs.rs`, `port/src/exportfs/certified.rs`, `port/src/lease.rs`, `port/src/quota_enforcer.rs` including successor Reloading/demotion, meter registry, and policy-driven write-to-read downgrade |
| C3 mount/rebind | `port/src/aead_loop.rs`, `port/src/aead_loop/certified.rs`, `port/src/devmnt.rs`, `port/src/reclaim_batch.rs` only where required; detached-session registry lives with C1 |
| C4 tests | `port/tests/{exportfs_rbac_reclaim,quota_enforcer,aead_exportfs,aead_lease,reclaim_batch_test}.rs` and new multi-client/rebind tests |

**Steps:**

1. Replace single credential slot and single accept with per-connection state, bounded workers, and mapped-user namespace custody.
2. Share the OD-13 quota registry and lease hub, not peer identity or mutable VFS/FID state.
3. Implement the bounded `NamespaceIndex`/`RenameGate`, atomic cross-connection rename metadata transitions, verified successor publication, Reloading linearization, identity/effective-set checks, and write-to-read lease downgrade.
4. Implement the OD-12 detached-session selector/registry, certified plain-reclaim/adoption, persistent VFS state, expiry cleanup, exact rebind arity/user checks, and removal of hardcoded `glenda`.
5. Prove open-handle demotion, debt rebase, lease/stateless fencing, revocation closure, writable rebind/reclaim/stream resume, and old-writer fencing while LIVE_SWAP stays rejected. *(2026-12-31 addendum: the rejection clause is superseded for the ticketed `domstate` migration transaction only (implemented by `06-22`; live migration unclaimed); unticketed `LIVE_SWAP` remains rejected.)*
6. Restore accurate export accept/mount counters, exporting/accepted notes, connection IDs, and stats-row cleanup without using unrelated global stats policy.

**Exit:** all multi-connection, successor, revocation, quota, lease, status, and rebind matrix rows pass; one bad caller is nonfatal; fatal trust/root failure closes all.

### WP-D — Generic rexec transport and canonical admission handoff

**Depends:** WP-A.  
**May run parallel with:** WP-B/C.

| Agent | Owned files |
|---|---|
| D1 raw stream | `meshsession/src/{raw.rs,segmented.rs,segmented/raw.rs,segmented/terminal.rs,sealed.rs}` and tests; prefer a new `segmented/stream.rs` for the generic handoff |
| D2 admission | `cpusrv/src/admission.rs`, `admission/{listener,live,registry}.rs`, `session.rs` guard handoff only, and admission/e2e tests |
| D3 listener supervision | `nettools/src/remote/listen.rs` and its tests: 32-child cap/reaping/backpressure, per-call watchdog/read-timeout wiring with D1, and pre-auth fd-2 log redirection |

**Steps:**

1. Add generic canonical raw client/server byte-stream APIs without changing CPU/import behavior.
2. Add `Service::Rexec` with `cpu_access` and aname `rexec`.
3. Expose authenticated session, sealed-I/O prerequisites, per-packet guard, and idle-watch/close factory publicly.
4. Reuse `cpu` Factotum profiles; no profile format changes.
5. Add listener 32-child accounting/reaping/backpressure, a watchdog that interrupts blocked handshake I/O, and pre-auth fd-2 redirection.
6. Implement OD-15 client semantics: return a client guard only when its trusted freshness inputs actually exist; otherwise prove server revocation closes the client before any EXIT without claiming independent client CRL checks.
7. Test wrong service/user/group, full-width identity, exact effective-frame agreement, maximum fragments, handshake timeout, cleartext-fd2 isolation, and successor/revocation behavior.

**Exit:** a consumer outside cpusrv can complete a canonical rexec byte session without duplicating admission or fabricating `MeshIdentity`; listener caps/backpressure/watchdogs/fd-2 isolation and existing cpusrv suites pass.

### WP-E — Production `rx`/`rexexec`, strict CLI, and process/record lifecycle

**Depends:** WP-D.

| Agent | Owned files |
|---|---|
| E1 commands/driver | `nettools/src/remote/exec.rs`, `remote/mod.rs`, `lib.rs` only if dispatcher validation changes |
| E2 tests | `nettools/src/remote/exec/tests.rs` and new canonical integration fixtures |
| E3 manifest/dead code | `nettools/Cargo.toml`, `nettools/Cargo.lock`, `remote/ninep.rs` removal after consumer audit; integrator owns dependency conflicts |

**Steps:**

1. Implement strict client/server parsing and production canonical adapters.
2. Replace capuse with mapped-account assertions and pre-spawn rechecks.
3. Harden records, I/O joining, exit propagation, and per-call child ownership.
4. Remove `RETIRED` stubs and stale usage; remove unused `ninep` only after search.
5. Add real Factotum socketpair/TCP end-to-end tests with stdout/stderr/stdin/status and negative auth/revocation cases.

**Exit:** complete host loopback command workflows pass, including concurrency and revocation; no anonymous, legacy, capuse, or replay path remains.

### WP-F — Deployment, manifests, fixtures, and live-gate construction

**Depends:** WP-B/C and WP-E public interfaces.

| Agent | Owned files |
|---|---|
| F1 Nix/config | `nix/modules/r9/security-mesh.nix`, `r9-nixcfg` schema/emit/options tests, generated option reference through the normal generator |
| F2 packaging | `nix/pkgs/r9pkgs.nix`, `r9-nixcfg/src/pkgs.rs`, affected `xtask/manifests/{amd64,arm64}/` |
| F3 provisioning | `meshsetup/src/{cpusrv,runtime,state}.rs` and tests only if rexec provisioning is included; fix stale cpusrv args then |
| F4 gates | new canonical loopback/two-guest fixtures based on `is4live`; `gates/mesh/`, `gates/nix/`, `nix/gates/`, `flake.nix` only as needed |

**Steps:**

1. Add disabled-by-default rexec service configuration and any explicit export invocation configuration needed by images.
2. Stage nettools/cpusrv/Factotum and required canonical publication inputs without secrets in Nix.
3. Create fresh canonical loopback and two-guest fixtures for export and rexec; do not reuse stale CPU-session scripts unchanged.
4. Add service/session caps and log redaction.
5. Register only gates that exist and can be executed; document unavailable venues separately.

**Exit:** cross-target images contain the intended commands/configuration; fixtures parse/build; gates exercise real canonical inputs and no legacy staging.

### WP-G — Integrated verification and security review

**Depends:** WP-B–F.

Run the complete matrix in §10 with separate agents for:

- export VFS/confinement and synthetic isolation;
- multi-client RBAC/quota/lease/successor/rebind;
- rexec transport/admission/CLI/process/revocation;
- cross-target builds and host suites;
- live-gate execution and evidence capture;
- read-only no-compatibility and secret-leak audits.

No agent may mark a venue passed from code inspection alone.

**Exit:** all required host checks pass, available live gates have actual logs, skipped venues are listed, and every negative test fails closed without side effects.

### WP-H — Documentation and execution-record closure

**Depends:** WP-G evidence.

**Tasks:**

1. Update all documentation in §11 with final supported behavior and actual evidence.
2. Append commands/results/limitations to `.planning/CANONICAL-MESH-RBAC-EXECUTION.md`; do not rewrite old entries.
3. Update `.planning/CANONICAL-MESH-RBAC-PLAN.md` checkboxes only when their exact gates are met.
4. Re-run documentation checks and local wiki rendering.
5. Present owner review with any remaining open limitations; no commit/push/publication without approval.

**Exit:** source, docs, contract, evidence, and checkboxes agree.

## 10. Detailed verification matrix and commands

### 10.1 Focused host suites

```sh
cargo test -p port --lib
cargo test -p port --test exportfs_rbac_reclaim \
  --test quota_enforcer --test aead_exportfs \
  --test aead_lease --test reclaim_batch_test
cargo test -p port --test certified_export_parity

cargo test --manifest-path sys/src/libstd_r9/examples/meshsession/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/cpusrv/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/nettools/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/factotum/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/meshsetup/Cargo.toml

cargo test --manifest-path sys/src/lib/r9-identity-store/Cargo.toml --all-features
cargo test --manifest-path sys/src/lib/r9-identity-transport/Cargo.toml
cargo test --manifest-path sys/src/lib/r9-rbac/Cargo.toml
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo test --manifest-path tools/r9term/Cargo.toml --workspace
```

`certified_export_parity` is a proposed new test target; register it in the normal port test harness instead of invoking an unregistered file.

### 10.2 Export functional and negative tests

- Every parity row in §6.1, including all mutation/directory/sync/stream paths.
- Root `/`, home, arbitrary nested root, root file, nonexistent root, missing/duplicate/misplaced root operand.
- `..`, `.`, empty/double-slash components, NUL, slash in component, invalid UTF-8, oversized names, attach aname escape, wstat rename escape.
- NamespaceBlueprint reconstruction is isolated from later live binds/unmounts and never reuses copied backend FIDs; hostowner-only/unproven mounts are rejected, device/bind and canonical DEV_MNT reattachments use mapped-user custody, MREPL/MBEFORE/MAFTER unions, nested mount at root/intermediate/final component, MCREATE accepted/refused, and no outside-target metadata leak.
- Mapped-user versus iseve-only objects; owner/mode/group and wstat privilege checks.
- Offset/count overflow, short reads/writes, append, truncate, directory raw write, duplicate create, nonempty-dir/root removal, open-remove/clunk.
- Duplicate FIDs/newFIDs, walks/hardlinks/same QIDs on one or different devices with independent open modes/formats/ORCLOSE/leases; full create perm and child-scope permissions; failed create/open/lease/remove leaks no FID/Chan/quota/lease state, lease-conflicted OTRUNC leaves bytes unchanged; conflicting parent/name create reservations serialize across connections, and failed create-plus-object-lease installation leaves no phantom object or lease, and remove never double-removes through ORCLOSE.
- Rename into differently restricted scopes, same-object aliases, directory descendants and other connections; destination checks and atomic path/scope/lease updates occur before success, with no stale old-path authorization.
- Tstat requires STAT, execute-open requires EXEC without an added READ requirement, sync requires WRITE, fenced sync requires current LEASE_WRITE, read/write stream requires STREAM plus directional permission, and every special path requires certified/RBAC recheck before backend effects; sync/fenced-sync failure and stale generation never produce successful Rsync.
- Two-client RBAC allow/deny/narrow/guardrail/provider/scope and policy sequence above `2^32`.
- Aggregate quota BPS/IOPS/FID limits, commit/cancel/short-write reconciliation, debt rebase, and no reconnect reset.
- Shared/exclusive lease conflicts, acknowledged write-to-read policy downgrade and timeout fencing, CRL/quota-only generation stability, stateless epoch, deferred cancellation, and old/new rebind writer fencing.
- Valid successor ACL/quota update, membership/effective-set change, leaf/parent/UID revocation, receipt/clock/sequence rollback, missing/stale/mixed publication, and admitted-operation linearization during a mutation.
- Rebind root and multiple same-QID FIDs, dirty ranges/stream offsets, fresh token, wrong export/identity/leaf/parent/peer/selector, active/ambiguous/expired sessions, detached cleanup, and old/new writer fencing; LIVE_SWAP remains rejected. *(2026-12-31 addendum: superseded for the ticketed `domstate` migration transaction only (implemented by `06-22`; live migration unclaimed); unticketed `LIVE_SWAP` remains rejected.)*
- 32 active sessions plus backpressure, interleaved different credentials with no credential overwrite, same-peer independent mounts with no FID adoption, one bad caller nonfatal, root/trust fatal closes all.
- `telemetry=none` inserts no artificial nodes; `telemetry=mesh` has correct owner/exporter-policy/read-only/snapshot behavior and every mutation attempt fails; real `/net/mesh` is not shadowed by default and no synthetic `#m/ctl` exists.
- Old seam/fixed Noise/old policy/old credential/no-root export/versioned verbs rejected without announce or side effect.

### 10.3 Rexec functional and negative tests

- CLI attached/detached `-l`/`-k`, `--`, dashed command, duplicates, unknown flags, explicit `-e/-T/-r` rejection, missing values, invalid/mismatched profile/user.
- Server missing/duplicate/unknown fields and legacy `crl=`, masks, static keys, `factotum_rpc=`, `required_groups=`, positional netdir.
- Real protected client/server profiles with full-width UID/GID and exact R9US/R9RBAC effective-frame agreement, including a quota-bearing unified policy whose identity/membership successor is checked without inventing FID debt for command execution.
- cpu_access admitted; import-only, missing group, node/anonymous/empty credential, wrong aname/user/UID/current account denied.
- Assert exact `newns(mapped_user)`, `RFNOLEGACY`, and zero `capuse` calls before spawn.
- Record exact 64 KiB boundary, multi-record stdio, empty input, oversize length, truncation, wrong kind/order/body, multiple/oversize/empty/non-UTF-8 CMD, EOF before EXIT.
- stdout/stderr separation, large bidirectional I/O/backpressure, stdin half-close, broken pipe, remote 0/nonzero/abnormal exit, no fabricated success.
- Two concurrent commands with different exit statuses and independent children; revoking one never kills or writes to the other.
- Leaf/parent/UID revocation, policy/mapping/group change, receipt/clock rollback and stale/missing CRL before and during execution; no post-revocation EXIT.
- Maximum canonical handshake fragments (33/17/1/50), oversized messages, raw refusal/truncation, blocked-read watchdog timeout and incomplete-state cleanup.
- Listener 32-child cap/backpressure/reaping and distinct per-account addresses; pre-auth errors and `newns` diagnostics never write cleartext to the network fd, child stderr appears only as STDERR records, and revocation emits no fd-2 bytes or EXIT.
- Client observes server-driven revocation/channel failure before EXIT without claiming an independent client CRL guard; if the handoff returns a real trusted client guard, test that separately.
- Disconnect before CMD, during command, and before EXIT; no automatic replay or duplicate execution.
- Old fixed Noise/auth/credential/grant/CRL, `$dom`, `node=`, static keys, masks and anonymous access rejected without `newns` or spawn.

### 10.4 Loopback, cross-target, and workspace checks

Existing loopback baseline:

```sh
bash gates/mesh/is4-clients.sh
```

Add a dedicated canonical export/rexec loopback gate rather than overloading the desktop/Android-only result name, for example:

```sh
bash gates/mesh/canonical-export-rexec-clients.sh
```

This is a proposed new gate name; create it before documenting it as runnable. It must drive real protected profiles and witnessed publication, including revocation and multi-client cases.

Cross-target builds:

```sh
for arch in aarch64 x86-64; do
  for program in nettools cpusrv factotum meshsetup is4live; do
    cargo xtask std --arch "$arch" --program "$program"
  done
done
```

Add `exportfs` to the loop if its userland source or launch configuration changes. `nettools` is explicitly supported by its Cargo manifest’s `cargo xtask std --program nettools` instruction. Kernel changes are covered by `cargo xtask check`/`clippy`; do not substitute `cargo check -p x86_64`, which the previous record identifies as the wrong build path here.

Workspace regression:

```sh
cargo xtask test-9p
cargo xtask test-user
cargo xtask test
cargo xtask check
cargo xtask clippy
bash gates/installer/validate-fixtures.sh
git diff --check
```

Run `bash -n` on edited shell gates, `nix-instantiate --parse` on edited Nix files, and the normal generated-option freshness/parity tests.

### 10.5 Live guest, minimega, and physical evidence

Create fresh canonical two-guest scenarios based on `is4live`’s current provisioner. Prove:

- arbitrary-root writable export through real `#m/ctl mount`, including nested mount/union mutations, RBAC/quota, two clients, lease fencing, successor policy, revocation, and detached-session rebind/reclaim;
- ramfs/service-backed writable trees, Fossil-backed `DEV_MNT` trees, and read-only paqfs as a negative control;
- `rx` on 17009 with stdin/stdout/stderr/exit status, unauthorized no-spawn behavior, concurrent sessions, and active leaf/parent revocation killing the exact command;
- no legacy listener, static secret, anonymous fallback, or capuse.

Do not reuse the current CPU-session scripts unchanged: the audit found old key/feed material, stale `factotum_rpc=`/missing canonical fields, and historical log expectations. Replace those inputs first.

Candidate existing venues, only after updating them for canonical inputs:

```sh
nix run .#boot-r9-cpu-session-x64
nix run .#boot-r9-mesh-two-vm-a64
nix run .#boot-r9-mesh-two-vm-x64
```

Candidate ARM64 certified fixture pattern:

```sh
R9_IS4_DEPLOY=1 R9_IS4_TCP=1 R9_ACCEL=tcg \
  bash gates/mesh/is4-live-a64.sh
```

Prefer a clearly named new export/rexec gate over claiming the old CPU-session scenario covers these features.

The previous execution record left all of these QEMU venues unrun. Native minimega had no implementation/CI lane, and physical Raspberry Pi/Orange Pi/desktop/Android hardware was not run. Those remain **expected skipped venues unless a real venue is supplied during execution**. Cross-target compilation and host loopback are not substitutes for them.

## 11. Documentation and records impact

### 11.1 Current documentation updates

- `docs/mesh/cpu-service.md`
  - replace the read-only parity boundary with final root/mode/telemetry grammar, writable FID/namespace semantics, multi-client lifecycle, policy successor behavior, and authenticated detached-session rebind guarantees;
  - replace retired rx prose with final canonical listener/CLI/identity/record/process behavior;
  - correct the current plain `Tversion`/`Tauth` description where the live listener actually uses `r9mesh\0\0` raw exchange;
  - distinguish dispatcher-recognized verbs from operations actually available before this work;
  - update evidence only with new results.
- `docs/architecture/security.md`
  - document root confinement, mapped-user versus iseve, shared quota/lease state, synthetic read-only isolation, valid successor versus identity-change closure, and rexec no-capuse/no-anonymous guarantees.
- `docs/mesh/rbac-and-quotas.md`
  - describe multi-client debt/lease coordination and valid successor demotion on canonical export.
- `docs/reference/status-and-roadmap.md`
  - replace the two owner-review limitations with actual completion or remaining venue limits; do not imply broader evidence than obtained.
- `docs/reference/decisions.md`
  - link the owner-approved full-parity decision and final interface contract.
- `docs/experiments/minimega/suites/cpusrv.md`
  - add canonical export/rexec oracles only when implemented; label unexecuted scenarios proposed.
- `docs/development/testing-and-ci.md`
  - list new host/live gates and their evidence tiers.
- `HowItWorks.md`
  - update export/rexec architecture and remove the old restriction/retirement narrative.
- `docs/r9-nix-options-reference.md`
  - regenerate only through the normal option generator if new service options land.

### 11.2 Planning records

- Amend `.planning/CANONICAL-MESH-RBAC-CONTRACT.md` after OD sign-off, before production edits.
- Append implementation commands/results and skipped venues to `.planning/CANONICAL-MESH-RBAC-EXECUTION.md` as evidence appears.
- Do not rewrite `.planning/wp0/parity.md` as though its baseline audit predicted the final implementation; add/link the new owner decision instead.
- Update `.planning/CANONICAL-MESH-RBAC-PLAN.md` checkboxes only after the exact gate is satisfied.
- Keep this plan’s checklists pending until evidence exists.

### 11.3 Documentation checks

```sh
python3 tools/check-docs-terminology.py
python3 tools/check-docs-terminology.py --self-test
python3 tools/tests/test_check_docs_terminology.py
python3 tools/check-docs-links.py
python3 tools/check-mermaid.py

python3 tools/publish-wiki.py \
  --destination <temporary-wiki-directory> \
  --repository <owner>/<repo> \
  --sha "$(git rev-parse HEAD)"
```

The publisher is a local render check only. Do not manually edit or publish the GitHub Wiki mirror.

## 12. Risks, invariants, and rollback/abandonment

### 12.1 Security invariants

- Root text is never a capability by itself; the provenance-backed `NamespaceBlueprint`, freshly reattached mapped-user `Pgrp`, verified root `Chan`, and namespace-aware FID walks are.
- `iseve` configures export but never becomes an ambient read/write bypass for exported data.
- Synthetic mesh control/stats/feedback remains non-writable and separately authorized for every root.
- Peer credentials and operational VFS/FID state are connection-owned. Only the bounded `NamespaceIndex` metadata needed for atomic rename/lease coordination is shared, and all cross-connection transitions hold the `RenameGate`.
- Quota debt uses the OD-13 scope and lease conflict/fencing uses a retained lease-domain hub; reconnect/rebind cannot reset them.
- Rebind requires a unique authenticated detached-session selector and full identity match; peer node alone never adopts a session.
- No successor snapshot is partially installed and no existing grant is widened to new effective groups.
- `rx -l` is an assertion, not an account-selection capability; `capuse` is never called.
- `import` does not imply shell execution and no anonymous/node/empty credential is accepted.
- No command is replayed automatically after disconnect and revocation never emits a fabricated success/EXIT.
- No secret enters Nix, argv, logs, docs, or companions.
- No legacy alias, fallback, auto-detection, dual decoder, fixed shared secret, low-mask substitution, or anonymous downgrade is introduced.

### 12.2 Principal risks

- Mount/bind and root replacement races can defeat string-only confinement.
- QID-keyed open state can conflate distinct fids/open modes; `(dev,QID)` alone can also alias separate mount instances, so backend identity requires at least `(dev,devno,qid.path)` and cross-mount coordination needs server-stable identity.
- Lease admission after open/create can irreversibly mutate before denial; rename without descendant scope transitions can preserve stale authority.
- Unbounded `listen` children, deadline checks around blocking I/O, and network-attached fd 2 can defeat session bounds or corrupt the sealed rexec stream.
- Multi-connection acceptance can overwrite peer identity, reset debt, or create conflicting leases if current singleton state is reused naively.
- A mixed old/new publication snapshot can authorize against inconsistent directory/policy/CRL state.
- A policy successor can accidentally broaden an existing grant instead of requiring new authentication.
- Rebind can leave two writable owners unless old-transport fencing precedes new effects.
- `rexec` can become a privilege escalation through claimed names, capuse, import-only membership, or incorrect current-account checks.
- Global child state and unjoined I/O threads can kill the wrong command or emit output after revocation.
- Durable sync and quota commit can be reported before the actual backend effect succeeds.
- Existing stale live-gate fixtures can produce a false appearance of canonical end-to-end coverage.

### 12.3 Rollback and abandonment

Do not restore any removed legacy implementation as a rollback mechanism. Revert the affected canonical work-package commits while preserving the current restricted export and fail-closed rexec stubs until a safe replacement is ready.

If full parity cannot be completed:

1. Stop before exposing a partially writable listener or partially authenticated rexec service.
2. Record the exact technical blocker and unproven behaviors in the execution log.
3. Obtain a new explicit owner acknowledgment for every intentionally unsupported operation; the current owner direction is full implementation, so silent narrowing is not allowed.
4. Amend the contract and documentation instead of hiding the limitation behind aliases, read-only fallback, or legacy retry.

## 13. Final checklist for genuine parity closure

### Export/mount

- [x] Mandatory explicit arbitrary root, including `/`, explicit `mode=rw`, and optional telemetry are implemented with provenance-backed namespace reconstruction and no copied backend mount/FID reuse.
- [x] Writable/create/remove/wstat/directory/sync/stream operations pass real FID-aware kernel-VFS tests, including nested mounts/unions and full create perms.
- [x] Existing-object leases precede open/truncation; parent/name reservations precede create and new-object leases install before subsequent open/truncation; sync/stream/lease permissions and `RenameGate`-protected cross-connection scope transitions are checked explicitly.
- [x] Root, path, attachment, ownership, same-QID FID/refcount, transactional cleanup, and telemetry mutation attacks fail closed.
- [x] Persistent bounded multi-client listener has per-connection identity/VFS/RPC/FID state, with root/backend attach and all operations under mapped-user custody before any hostowner authority can be reused.
- [x] Unified RBAC and OD-13-scoped aggregate quota/debt apply to every operation and connection without cross-domain collisions.
- [x] One retained lease-domain hub coordinates conflicts, acknowledged write-to-read downgrade, fencing, and stateless epochs across clients and rebinds.
- [x] Valid successor policy/CRL handling, Reloading linearization, identity-change closure, and rollback/stale rejection pass.
- [x] Authenticated unique detached-session resume preserves writable mount/FID/VFS/stream/lease/debt state and fences the old writer; LIVE_SWAP remains rejected. *(2026-12-31 addendum: the rejection statement is superseded for the ticketed `domstate` migration transaction only (implemented by `06-22`; live migration unclaimed); unticketed `LIVE_SWAP` remains rejected and the historical checklist record remains factual.)*
- [x] `#M` remains separate and all legacy/no-root/fixed-seam forms are rejected.

### `rx`/`rexexec`

- [x] Canonical protected-profile raw client/server byte transport works on 17009 under `listen`.
- [x] `Service::Rexec` uses witnessed R9US/unified policy and `cpu_access`; import-only is denied.
- [x] Fixed mapped-account identity is checked before namespace creation and spawn; no capuse exists.
- [x] Strict client/server CLI rejects legacy, duplicate, unknown, stale, and malformed forms.
- [x] CMD/stdin/stdout/stderr/EXIT semantics pass boundary, fragmentation, concurrency, and failure tests.
- [x] Per-call `newns`, `RFNOLEGACY`, `/bin/rc -lc`, and per-child cleanup/hangup work.
- [x] Live receipt/policy/CRL checks terminate the correct active call without cross-session effects; client failure semantics do not claim an unprovided independent guard.
- [x] Listener 32-child backpressure/reaping and handshake watchdog work, and fd-2 diagnostics never inject cleartext into the sealed call.
- [x] No anonymous, legacy, automatic replay, or fallback path exists.

### Evidence and records

- [x] All focused host, workspace, and cross-target checks pass.
- [x] Available loopback and live-guest scenarios have actual logs; skipped venues remain explicit.
- [x] No minimega/physical claim is made without a real run.
- [x] Documentation and generated option references match final source and evidence.
- [x] Documentation terminology/link/Mermaid/render checks pass.
- [x] Execution log contains new evidence and does not rewrite prior history.
- [ ] WP4 “Canonical mount/export and CPU/import satisfy the approved workflow parity scope” can be checked.
- [ ] Final workflow-parity checkbox can be checked for these workflows without concealing limitations.
- [ ] Re-evaluate the original “WP0–WP8 exit gates” and final owner-review items independently: this plan alone does not erase unrelated online-enrollment, Android Kotlin, composed-image, venue, or owner-review limitations.
- [ ] Owner reviews the final evidence before commit, push, or wiki publication.
