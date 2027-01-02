# Live process migration

> **Status:** Partial — general-purpose migration is implemented, with explicit transport, identity, descriptor, lease, and evidence boundaries. Production `migd --migrate --config <serving-config>` drives the certified ticketed `LIVE_SWAP` engine through the authenticated `CertifiedAuthority` (`06-25`); `--legacy` remains an explicit, separately labeled classic compatibility path. The three-replica domstate + certified-export five-guest venue passed twice on aarch64 HVF; native x86_64 Linux KVM is required for the second venue and was unavailable on this host, so `DIST-20` remains open.
> **Verified against:** 2026-12-28 canonical source check, `06-22`/`06-24` implementation records, and fresh `06-25` host/build/docs evidence (see `06-25-SUMMARY.md`).
> **Contract status (2026-12-31 / 2027-01-02):** certified ticketed `LIVE_SWAP` migration through `domstate` (`06-16`, D-26) is implemented, production-wired, and exercised by the fresh aarch64 HVF five-guest venue; x86_64 KVM remains the named open venue.
> **Scope:** Native `libstd_r9` processes on `aarch64` and `x86_64`. The ARM64 register-only certified-session protocol is covered separately below. This page does not claim complete GPU, VM, production cluster, or physical-hardware migration.

The current implementation has three related but distinct migration paths:

1. **Production `migd --migrate --config` (certified default):** iterative memory pre-copy, whole-thread-group freeze, a canonical identity-bearing `R9PSNAP\0` process snapshot with a mandatory trailing `R9LOGIN\0` identity block, frozen target containers, and commit/rollback, driven through `migrate_ticketed`/`CertifiedAuthority`: authenticated `domstate` migration transaction (Prepare/Commit/Abort), source proof minting, authoritative certified-export `Treclaim(LIVE_SWAP)`, destination validation/activation, and source reap. The live peer transfer uses the target `migd --serve` `MigFs` over TCP; the serving nodes run the userland `migd --certified-export` fixture daemon hosting a real certified `ExportSession` in the five-guest venue.
2. **Explicit classic compatibility path `migd --migrate --legacy`:** the original iterative pre-copy/freeze/snapshot path with **classic `9P2000` over TCP** and plaintext OS target writes through `#p`. It prints `MIGD-BACKEND=classic (explicit uncertified compatibility path)` and is never counted as certified evidence. The certified default prints `MIGD-BACKEND=certified`.
3. **Certified `migd --send` / `--receive`:** a separate, sealed, policy-bound ARM64 handoff for the single-threaded, register-only `migsum` job using dedicated Factotum migration profiles and the canonical `R9PSNAP\0`/`R9LOGIN\0` envelope. It is not evidence that arbitrary address spaces or descriptors migrate.

Older design documents record rationale, not current status. The implementation and tests linked below take precedence.

## Components and trust boundaries

The source `OsSource` reads `#p`; `RemoteTarget` drives the destination's `MigFs`; the destination `OsTarget` creates and populates a frozen process through `/proc/migclone` and the per-PID files. Architecture backends perform the operations that portable code cannot: dirty-PTE harvesting, SMP shootdown, thread-group parking, register sanitization, page mapping, and container teardown.

```mermaid
flowchart LR
    subgraph A[Source r9 node]
        CLI[migd --migrate / migctl move]
        OS[OsSource]
        PROC[Source #p files]
        ARCHA[Source arch migration hooks]
        CLI --> OS --> PROC --> ARCHA
    end

    subgraph W[Current live peer path]
        TCP[Classic 9P2000 over TCP]
        PLAIN[Plaintext page and snapshot writes]
    end

    subgraph B[Destination r9 node]
        RT[RemoteTarget client]
        FS[MigFs session tree]
        OT[OsTarget]
        CLONE[/proc/migclone and target #p files/]
        ARCHB[Destination arch migration hooks]
        RT --> FS --> OT --> CLONE --> ARCHB
    end

    OS --> TCP --> RT
    OS --> PLAIN --> FS

    subgraph S[Separate server-side building block]
        RECLAIM[port::reclaim_batch]
        LEASE[FID slab + lease table]
        RECLAIM --> LEASE
    end

    FS -. session-local reclaim check only .-> OT
    FS -. classic live path; certified ticketed path separate .- RECLAIM
```

**Reading the diagram:** left-to-right arrows show the explicit `--legacy` classic `9P2000` path (formerly the only `migd --migrate` path). The certified default (`--config`) instead composes `CertifiedAuthority` with the authenticated `domstate` transaction client, the Factotum source-proof minter, the authoritative certified export, and `RemoteTarget` destination validation/activation (`06-25`); the classic path is not the sealed `9P2000.aead` path and is never reported as certified.

Sources: [`migd/src/engine.rs`](../../sys/src/libstd_r9/examples/migd/src/engine.rs), [`migd/src/os_backend.rs`](../../sys/src/libstd_r9/examples/migd/src/os_backend.rs), [`port/src/devproc.rs`](../../port/src/devproc.rs), and the architecture hooks in [`aarch64/src/proc_mig.rs`](../../aarch64/src/proc_mig.rs) and [`x86_64/src/proc_mig.rs`](../../x86_64/src/proc_mig.rs).

## Successful migration

The following is the current success flow, not a proposed flow. Round zero transfers non-Venti read-only segments. The first armed dirty harvest reports mapped writable pages so their initial contents are not lost; later harvests report changes. The source remains frozen until the target commits.

```mermaid
sequenceDiagram
    autonumber
    participant Op as Operator
    participant S as Source migd + #p
    participant R as RemoteTarget / MigFs
    participant T as Target OsTarget + #p

    Op->>S: migd --migrate PID --to IP:PORT
    S->>S: Read segments + initial R9DIRTY1
    S->>R: Tversion 9P2000, attach /mnt/mig
    R->>T: sessions/new + begin arch/pid/security/RAM
    T->>T: Open /proc/migclone -> frozen target PID
    S->>R: segments + generation-0 key material
    S->>R: Round 0 non-Venti read-only pages
    S->>S: ctl dirtylog on
    loop Until threshold, round cap, or two stall strikes
        S->>S: Read R9DIRTY1 and 4 KiB pages
        S->>R: Coalesced dirty pages through session mem
        R->>T: Plaintext writes to target mem
    end
    S->>S: ctl freeze (whole RFMEM family)
    S->>S: Final R9DIRTY1 with FROZEN_FINAL
    S->>R: Final pages + one R9PSNAP\0 write with R9LOGIN\0
    R->>T: Restore segments, identity snapshot, namespace, FDs, threads
    S->>R: reclaim nonce + proof for stateful records
    R->>T: Validate session snapshot and commit gate
    S->>R: commit
    R->>T: ctl commit -> target threads Ready
    T-->>S: committed target_pid
    S->>S: ctl reap frozen source husk
    S-->>Op: MIGRATED src_pid=... dst_pid=... rounds=...
```

**Evidence status:** this sequence is **current implementation**, exercised in host loopback tests with simulated process state and fake `#p` backends. The two-guest harness implements the same flow, but this page does not cite a named general-purpose QEMU transcript as a fresh pass. The key-install operation is a no-op in `OsTarget` and `RemoteTarget`; the page writes shown here are plaintext. Snapshot capture requires a named principal, and the target rejects a missing, zero, old, anonymous, closed, revoked, or mismatched identity block without fallback.

## Rollback and the commit point

Any error before target commit calls `target.abort`; if the source is frozen, the engine then thaws it. The explicit `--fail-before-commit` fault injection occurs after reclaim and before target commit. The target's `reap` operation unwinds the frozen container. After target commit, the code intentionally does not insert another fallible operation before source reap.

```mermaid
sequenceDiagram
    autonumber
    participant S as Source
    participant T as Target
    participant O as Observer / test

    S->>T: Staging, final delta, snapshot, reclaim complete
    Note over S,T: Forced error: --fail-before-commit
    S->>T: abort ROLLBACK-INJECTED
    T->>T: Mark session Aborted + ctl reap
    T->>T: Unregister pager state, scrub/free staged frames
    T->>T: Close groups, release principal, page tables, kstack, PID
    S->>S: ctl dirtylog off
    S->>S: ctl thaw
    S-->>O: Nonzero exit with ROLLBACK-INJECTED
    O->>S: Original workload resumes and completes
    O->>T: PID count returns to baseline
```

**Evidence status:** rollback orchestration and fake-`#p` teardown are **host evidence**. The QEMU orchestrator checks source completion and zero leaked destination PIDs. Do not infer zero leaked frames on physical hardware from the PID assertion alone; the architecture teardown code separately releases frames, mappings, principals, channels, page tables, kernel stacks, and process slots. There is no automatic double-execution recovery protocol for a failure after target commit/source reap.

## State machine

`SessionState` has four externally reported values: `Staging`, `Cutover`, `Committed`, and `Aborted`. `Preflight`, `Reaped`, and `SourceThawed` below are explanatory engine states, not additional `SessionState` variants.

```mermaid
stateDiagram-v2
    [*] --> Preflight
    Preflight --> Staging: arch + security + RAM + begin accepted
    Preflight --> Aborted: preflight or begin failed
    Staging --> Staging: round 0 and iterative pre-copy
    Staging --> Cutover: freeze + final delta + snapshot installed
    Staging --> Aborted: staging error
    Cutover --> Cutover: reclaim batches committed
    Cutover --> Committed: target ctl commit
    Cutover --> Aborted: error before target commit
    Committed --> Reaped: source ctl reap
    Aborted --> SourceThawed: target reap; source thaw if frozen
    Reaped --> [*]
    SourceThawed --> [*]
```

The convergence policy is deterministic: stop when at most **64 dirty 4 KiB pages** remain, at the **8-round** ceiling, or after two consecutive rounds where the dirty count is at least 90% of the previous count. Dirty runs are capped at **64 pages (256 KiB)**. These are policy values, not a measured 15 ms service-level guarantee.

Sources: [`migd/src/policy.rs`](../../sys/src/libstd_r9/examples/migd/src/policy.rs) and [`migd/src/engine.rs`](../../sys/src/libstd_r9/examples/migd/src/engine.rs).

## Memory transfer decisions

The decision tree below applies to `OsSource`. Venti skipping is a bandwidth decision, not proof that a destination Venti service has fetched or verified the segment. The current source validates a Venti-backed segment by reading it and computing BLAKE3 over its bytes.

```mermaid
flowchart TD
    A[Segment or dirty harvest] --> B{SEG_FLAG_VENTI_BACKED?}
    B -- Yes --> C[Read segment and verify BLAKE3 backing_score]
    C --> D{Score matches?}
    D -- No --> X[Abort migration]
    D -- Yes --> E[Count skipped pages; send no page payload]
    B -- No --> F{SEG_FLAG_WRITE clear?}
    F -- Yes --> G[Round 0: transfer every page in segment]
    F -- No --> H[Iterative rounds: transfer pages named by R9DIRTY1]
    E --> I[Install R9SEGS01 layout on target]
    G --> I
    H --> J{Convergence decision}
    J -- More than 64 pages and budget remains --> H
    J -- At most 64 pages --> K[Freeze + final harvest]
    J -- 8 rounds or two >=90% strikes --> K
    K --> L[Final pages + R9PSNAP\0 with R9LOGIN\0]
    L --> M{Live target type}
    M -- OsTarget / RemoteTarget --> N[Plaintext writes to target mem]
    M -- SimTarget / pager tests --> O[Sealed tickets, overwrite coalescing, lazy decrypt]
```

**Evidence status:** the decision logic, score checking, overwrite coalescing, retiring-generation drain, and abort draining are **host evidence**. The sealed `AeadStageRecord` `#p` interface and architecture lazy-decrypt faults exist, but the live `OsTarget`/`RemoteTarget` path currently selects plaintext `mem` writes. Do not describe the general-purpose live path as zero-copy AEAD staging.

Architecture behavior:

- **`x86_64`:** arming marks mapped writable pages dirty; harvesting tests/clears the hardware dirty bit and fences PTE clears before returning. Restore forces user-mode `Ureg` state, sanitizes MXCSR reserved bits, enforces W^X/NX, and re-stamps the target `Tos.cyclefreq`.
- **`aarch64`:** harvesting uses `AP[2]`; writable pages are reported and re-protected, with a fault path able to make them writable again. Restore uses `user_return_psr`, synchronizes text I-cache, enforces W^X, and re-stamps `Tos.cyclefreq`.
- **`riscv64`:** no `ProcMigHooks` registration exists in the current architecture crate, so the migration files are not supported there.

## Descriptor decisions

Snapshot capture classifies descriptors and fails closed on state that cannot be reconstructed safely. `SnapFdAux` preserves paths, `cexec`/`rclose`/untrusted flags, shared-offset groups, and pipe identity. `R9PEXT01` carries unread pipe queues and per-thread metadata.

```mermaid
flowchart TD
    A[Open descriptor in frozen group] --> B{Device class}
    B -- DEV_CONS / ROOT / ENV / DUP --> C[LocalSynthetic + exact path/mode/offset]
    B -- Internal DEV_PROC --> C
    B -- DEV_PIPE --> D{Any reference outside migrating group?}
    D -- Yes --> X[Fail closed: unsupported local descriptor]
    D -- No --> E[Shared pipe ID + both unread queues + closed flags]
    B -- DEV_IP / DEV_ETHER / DEV_CAP --> X
    B -- External proc or pipe --> X
    B -- DEV_MNT --> F{Sealed transport handle?}
    F -- Yes --> G[StatefulHandle; currently Volatile, lease_generation 0]
    F -- No --> H[Stateless record fallback; not an authenticated server reopen]
    C --> I[Restore into growable FdGroup]
    E --> I
    G --> J[Session reclaim metadata]
    H --> I
    J --> K{Current migd session}
    K --> L[Proof + snapshot membership + committed count]
    L --> M[Commit gate]
    K -. missing .-> N[Authoritative server FID rotation and lease transfer]
```

**Evidence status:** local descriptors, shared offsets, and intra-group pipes are **current implementation and host evidence**. Two limitations matter:

- The current `DEV_MNT` stateful capture is volatile with lease generation zero. The `migd` reclaim-entry builder also sets `requested_lease_mode = 1` for every stateful record. This is not a complete representation of exclusive-write leases.
- A non-sealed `DEV_MNT` fallback record must not be mistaken for a newly authenticated server capability or proof of transparent remote-FD migration. Unsupported remote and local states should be treated as fail-closed work remaining, not silently assumed correct.

## Namespace and identity restoration

The canonical `R9PSNAP\0` snapshot carries ordered mount records (`LocalBind`, `DevAttach`, `Remote9p`), environment, root/current directory, process name/argv, segment layout, per-thread `Tos` and private stacks, FD auxiliary data, pipes, and one mandatory trailing `R9LOGIN\0` principal block. `RFNOLEGACY` is latched before replay so an untrusted mount or descriptor cannot be introduced during restore. Anonymous capture is refused when the source process has no usable principal; restore rejects missing, zero, old-format, anonymous, closed-SID, revoked, and mismatched login blocks.

```mermaid
sequenceDiagram
    autonumber
    participant W as R9PSNAP\0 + R9PEXT01
    participant K as Target kernel restore
    participant P as Principal / policy
    participant N as Pgrp + EnvGroup
    participant F as FdGroup + threads

    W->>K: Decode exact envelope, arch, counts, padding, security flags
    K->>K: Require frozen migration container, reject private/noswap
    K->>K: Latch RFNOLEGACY first
    K->>P: Require R9LOGIN\0 and bind_migrated
    P-->>K: Verified open principal, bind failure aborts
    K->>N: Fresh Pgrp + root
    loop Mount records in snapshot order
        K->>N: Replay LocalBind / DevAttach / Remote9p or adopt existing mount
        K->>K: Reject untrusted wire when RFNOLEGACY
    end
    K->>N: Apply noattach after mounts, restore env, slash, dot, name, argv
    K->>F: Restore local FDs, pipes, shared offsets, mount-linked records
    K->>F: Restore leader + frozen siblings, RFMEM/RFSTACK sharing
    K->>F: Per-thread Tos, private stacks, FPU, sanitized return frame, notes
    K->>K: Any failure unwinds all newly created siblings and groups
```

**Evidence status:** codecs and restore logic are **current implementation and host evidence**. Remote namespace replay can adopt an existing mount; it does not manufacture a fresh authenticated remote session. `principal::bind_migrated` validates the canonical `R9LOGIN\0` block, requires an open session ID, rejoins a matching active session, refuses a closed, revoked, or mismatched one, and never transfers a display reservation. A separate `principal::check_target` helper can check a snapshot login against a current witnessed publication, live login, peer, epoch floor, and `cpu_access` membership; the general `migd` target path does not call it. The certified handoff additionally verifies image digest, current membership policy, and a burned one-use grant.

## Lease handoff: session gate versus authoritative server swap

These two mechanisms must not be conflated. The upper path is what live `migd` currently does. The lower path is the separately implemented and host-tested server algorithm in `port::reclaim_batch`; it is not called by the upper path.

```mermaid
flowchart TB
    subgraph L[Current migd session-local handoff]
        A[Stateful records in snapshot] --> B[Build entries; requested mode currently 1]
        B --> C[Keyed BLAKE3 proof over source, destination, nonce]
        C --> D[OsTarget verifies proof and handle membership in snapshot]
        D --> E[Committed count must cover stateful records before commit]
    end

    subgraph R[Separate authoritative server algorithm]
        F[Authenticated Control-lane TRECLAIM + cap token] --> G[Verify proof + principal/node CRL]
        G --> H[Validate every FID, epoch, owner, volatility, lease, fence]
        H --> I{Any entry invalid?}
        I -- Yes --> J[ABORTED; zero mutations]
        I -- No --> K[Rotate handle generation and transfer owner]
        K --> L[Shared reader: ref-counted ClientSet swap]
        K --> M[Exclusive writer: replace owner]
        L --> N[Preserve lease_generation; emit zero revokes]
        M --> N
        N --> O[Rreclaim + active handles + inherited generation]
    end

    E -. no call edge .- F
```

**Evidence status:** the classic `--legacy` path remains host/classic-loopback evidence only; it does not call the authoritative atomic lease engine. The certified default (`06-25`) composes `CertifiedAuthority` with the authenticated `domstate` transaction, authoritative certified-export `ExportSession`, production nonempty state collection/validation/activation, and hardened Abort/Commit outcomes. Fresh `06-25` evidence includes host/model production tests and two aarch64 HVF five-guest live passes of the production command; native x86_64 KVM remains unrun (`DIST-20` open).

## Certified ticketed `LIVE_SWAP` contract (frozen by `06-16`, D-26)

> **Contract status:** implemented by `06-22` in `sys/src/lib/r9-domstate`, `sys/src/libstd_r9/examples/domstate`, `port/src/reclaim_batch.rs`, `port/src/exportfs.rs`, `port/src/mesh/certified.rs`, `sys/src/libstd_r9/examples/migd/src/{domstate,engine}.rs`, and `factotum/src/proto/migration.rs`; production-wired by `06-25` in `migd/src/certified.rs`, `migd/src/{main,engine,domstate,os_backend,export_node}.rs`, `port/src/exportfs.rs`, and `port/src/reclaim_batch.rs`. Fresh `06-25` evidence includes host/model tests and the five-guest aarch64 HVF venue twice; x86_64 KVM remains the named open venue (`DIST-20` open). This contract supersedes the blanket certified-export `LIVE_SWAP` rejection for the ticketed `domstate` migration transaction only, without rewriting prior evidence or turning host/model evidence into live evidence.

Certified exports accept a magic-tagged `LIVE_SWAP` batch only inside a current `domstate` migration transaction, with full authenticated caller context, fresh canonical CRL/publication checks, matching source/destination/session identity, the expected operation-journal high-water mark, and a valid migration ticket. Unticketed, stale, wrong-node, wrong-principal, revoked, active, or ambiguous batches remain rejected. Plain detached-session rebind is not `LIVE_SWAP` and remains ordinary same-session recovery.

Only destination `migd`, authenticated as the same full user principal with fresh source and destination node credentials, a current canonical CRL/publication, and `WRITE` on the exact `svc://domstate/<32-lowercase-domain-hex>/<32-lowercase-cluster-hex>` scope, may initiate `MigrationPrepare`. Source initiation, anonymous identity, a mismatched principal, a stale CRL, the wrong cluster, or a peer-only assertion is invalid.

The transaction is `MigrationPrepare`/`MigrationCommit`/`MigrationAbort` in the replicated domain-state service described by the [domstate contract](../mesh/domstate.md): one migration group per domain replicated by consensus with a static signed three-replica configuration and quorum two. `R9DSMIG\0` binds the migration/request IDs, domain and cluster, source and destination `NodeId`s plus incarnations, export/session IDs and expected session version, batch nonce, full authenticated caller-context digest, complete `LIVE_SWAP` request fingerprint, FID/stream state digest, required resource vector, operation-journal high-water mark, issue/expiry, and state (`Prepared=0`, `Committed=1`, `Aborted=2`).

`MigrationPrepare` is quorum-committed before the source mints its handoff proof. The source mints the existing source/destination/nonce proof without exposing the raw capability token to the service or destination userland. The destination reserves the required resources, then submits the existing magic-tagged batch with the migration ticket and authenticated `ReclaimCallerCtx`; `reclaim_batch` remains the local whole-batch validate/commit primitive rather than a distributed protocol by itself. Commit atomically changes session ownership and used-FID accounting, fences the old source first, rotates the resume selector and handle generation without changing lease generations, emits no unrelated lease revokes, and activates the destination only after quorum commit and local observation. Commit and abort retries return the stored result; abort is destination-only while uncommitted and drives the existing source rollback/thaw path.

Migration preserves writable FIDs, formats, offsets, streams, leases, quota debt, and operation replay state. FID accounting moves without a release/reacquire window. The service and destination userland never receive the raw capability token.

**Evidence status (`06-22` / `06-24` / `06-25`):** host/model tests for `reclaim_batch` and `ExportSession` cover the local validate/commit primitive, ticket validation (including `EXT_MIGRATION_TICKET` bit 15 exact 385-byte `R9DSMIG\0` value), rollback/duplicate replay, old-source fencing, unchanged lease generations, zero unrelated revokes, and exact-once session-version adoption; the named `CERTIFIED_LIVE_SWAP_VALID`, `CERTIFIED_LIVE_SWAP_NEGATIVE_CRL_TICKET`, and `CERTIFIED_LIVE_SWAP_RETRY_ABORT` checks run as host/userland evidence in `port/tests/certified_live_swap.rs` and the domstate/migd suites. `06-25` adds production authority/state/outcome tests (`migd/tests/production_certified.rs`), authenticated node/incarnation ticket checks, live refusal/retry/abort-after-Commit/rollback-injected markers, and the five-guest production `migd --migrate` venue: two aarch64 HVF passes (`06-25-SUMMARY.md`); native x86_64 Linux KVM was unavailable on this host (no `/dev/kvm`), so `DIST-20` remains open.

## `#p` operator interface

The migration files appear only when architecture hooks are registered. `devproc::open` does **not** require `EXT_OBINARY` for `dirty` or `snap`; only binary `status` uses that open-format negotiation.

| Path | Mode | Current behavior |
|---|---:|---|
| `/proc/migclone` | `0600` | Open `OREAD` allocates a frozen migration container; read returns `<target_pid>\n`. |
| `/proc/<pid>/dirty` | `0400` | Each read harvests and encodes `R9DIRTY1`: 64-byte header, 64-byte segment descriptors, and padded Roaring containers. |
| `/proc/<pid>/snap` | `0600` | Read emits a frozen canonical `R9PSNAP\0` stream with one mandatory trailing `R9LOGIN\0` identity block; anonymous capture returns `EANONYMOUS`. Write accepts one buffer up to **1,048,552 bytes**, decodes the exact envelope and identity, rejects missing, zero, old-format, anonymous, or closed-SID identity, and restores into the addressed container. |
| `/proc/<pid>/mem` | `0600` | Read/write whole 4 KiB pages at `vpage << 12`; offsets and buffer lengths must be page-aligned. |
| `/proc/<pid>/aead_stage` | `0200` | Write one 4,128-byte `AeadStageRecord` (32-byte metadata plus 4 KiB ciphertext). Not selected by live `OsTarget`. |
| `/proc/<pid>/segments` | `0600` | Read/write `R9SEGS01` (`MigSegmentsLayout`) with segment descriptors and heap/stack/Tos/entry bounds. |
| `/proc/<pid>/ns` | `0444` | Existing textual namespace view; detailed ordered replay metadata is carried inside the snapshot instead. |
| `/proc/<pid>/ctl` | `0640` | Migration verbs: `dirtylog on`, `dirtylog off`, `freeze`, `thaw`, `commit`, `reap`. `private` marks the process non-migratable. `noswap` is accepted as a compatibility no-op; `private` sets both wire security bits. |

Useful commands:

```rc
# Destination: live OS target (the default on r9)
migd --serve --live --listen 0.0.0.0:564

# Source: production certified migration (default; authenticated serving config)
migd --migrate 123 --to 169.254.9.2:564 --config /mesh/migd-src.cfg

# Explicit classic compatibility path (uncertified, separately labeled)
migd --migrate 123 --to 169.254.9.2:564 --legacy

# Same direct classic path through migctl (migd must be beside migctl or on path)
migctl move 123 --to 169.254.9.2:564

# Fault injection: production pre-Commit rollback/thaw, nonzero exit
migd --migrate 123 --to 169.254.9.2:564 --config /mesh/migd-rollback.cfg --fail-before-commit

# Certified-export serving-node fixture daemon (five-guest live venue)
migd --certified-export --config /mesh/migd-src.cfg --listen 127.0.0.1:18041 --role source
migd --serve --live --listen 0.0.0.0:564 --certified-config /mesh/migd-dst.cfg

# Discovery/control-tree operations (not the direct ip:port live path)
migctl ls-targets
migctl status
migctl drain --target auto --dry-run

# Separate ARM64 register-only certified handoff
migd --send 169.254.9.2:564 /client-profile
migd --receive 169.254.9.1:564 /server-profile
```

`migctl --to auto` resolves a discovered `node_hex` and writes the `/mnt/mig` control tree; it does not turn that identifier into a direct `ip:port` live endpoint. `migd --serve` defaults to `--live` on r9 and `--sim` on the host.

## Verification topology

Host tests exercise the engine against `SimTarget`, real `RemoteTarget` loopback framing, fake `#p` backends, and architecture-independent codecs. The two-guest gate adds real kernels and `migwork` workloads. A cluster-scale minimega suite is a separate evidence class and remains pending in its own ledger.

```mermaid
flowchart TB
    subgraph H[Host evidence]
        UT[migd engine and loopback suites]
        WIRE[migration wire, snapshot, and reclaim suites]
        SIM[SimTarget + RemoteTarget loopback + fake #p]
        UT --> SIM
        WIRE --> SIM
    end

    subgraph Q[Standalone two-guest QEMU harness]
        CC[Host #P/cc NDJSON driver]
        NA[Node A: migwork + migd --migrate]
        NB[Node B: migd --serve --live]
        CC --> NA
        CC --> NB
        NA <-->|QEMU stream L2; classic 9P2000| NB
        NA --> OUT[compute / threads / nsfd / rollback / fail-closed]
        NB --> OUT
    end

    subgraph M[Minimega evidence — pending]
        MM[cluster migration topology and packet capture checks]
        PCAP[cpu03 + venti01 packet capture verification]
        MM --> PCAP
    end

    H -. does not prove booted guests .-> Q
    Q -. standalone QEMU is not minimega .-> M
```

The gate scripts are [`gates/mig/mig-two-vm-a64.sh`](../../gates/mig/mig-two-vm-a64.sh), [`gates/mig/mig-two-vm-x64.sh`](../../gates/mig/mig-two-vm-x64.sh), and [`gates/mig/mig_orchestrator.py`](../../gates/mig/mig_orchestrator.py). The workloads cover heap/stack/FPU continuity, `RFMEM|RFSTACK` and per-thread `Tos`, namespace/FD/pipe state, rollback, and corrupt-snapshot refusal.

## Architecture and evidence status

This page was checked against the current canonical source; no migration or guest gate was rerun for this documentation update. The table separates current implementation from the venues and boundaries that remain unverified.

| Area | Implementation | Host evidence boundary | QEMU `aarch64` | QEMU `x86_64` | minimega | Physical | Remaining work / boundary |
|---|---|---|---|---|---|---|---|
| General native process migration | Both architecture backends and live `migd` path present; canonical `R9PSNAP\0` with mandatory `R9LOGIN\0` | Engine, wire, snapshot, policy, loopback, rollback, fake-`#p` suites exist; not rerun here | Harness present; no named current general-purpose transcript claimed | Harness present; requires `x86_64-linux` venue; no current pass claimed | **Pending** in [verification ledger](../minimega-experiments/VERIFICATION.md) | None claimed | Run and record both standalone gates twice; do not infer from host tests |
| Dirty memory and thread restore | PTE harvest, SMP fence, RFMEM quiesce, W^X, per-thread Tos/FPU/return sanitization | Codec and architecture unit tests; `migwork` definitions; not rerun here | Same as above | Same as above | Pending | None | Booted evidence and performance measurement; 15 ms is a target, not a result |
| Anonymous and missing identity rejection | Capture requires a named principal; decode requires mandatory `R9LOGIN\0`; restore rejects missing/zero/old/anonymous/closed/revoked/mismatched identity | Wire, `proc_mig`, `principal`, and `migd` suites include negative rejection cases; not rerun here | Same as above | Same as above | Pending | None | General `migd` restore uses structural `bind_migrated`; `check_target` helper is not wired into `migd --serve` |
| Plaintext live transport | Classic `9P2000`, plaintext `mem` writes | Loopback transport tests; not rerun here | Same as above | Same as above | Pending | None | Sealed transport and actual sealed staging are not integrated into live OS backends |
| Sealed AEAD staging | `#p/aead_stage`, pager tickets, lazy decrypt paths | Host pager tests cover overwrite, rekey drain, and abort drain; not rerun here | No live general-purpose selection | No live general-purpose selection | Pending | None | Wire `OsTarget`/`RemoteTarget` to sealed records and authenticated transport |
| Session-local reclaim | Proof, snapshot membership, committed-count commit gate | Included in `migd` and VFS tests; not rerun here | No independent lease proof | No independent lease proof | Pending | None | Preserve actual lease modes and connect to authoritative servers |
| Authoritative `Treclaim(LIVE_SWAP)` | Two-phase FID/lease algorithm in `port::reclaim_batch` with full canonical CRL references and ticketed certified path in `ExportSession`/`domstate` | Host/model `reclaim_batch_test`, `certified_live_swap`, `domstate` and `migd` ticketed suites cover atomicity, CRL, reader cohorts, proof, generation, old-source fencing, zero unrelated revokes, and exact-once version adoption; `06-25` production authority/live refusal/retry markers add live coverage | Five-guest aarch64 HVF production `migd --migrate` venue passed twice (`06-25-SUMMARY.md`) | Native x86_64 Linux KVM unavailable on this host (no `/dev/kvm`); not run | Pending/not claimed | None claimed | Native x86_64 KVM venue remains required before `DIST-20` tick; unticketed batches remain rejected |
| Certified ticketed `LIVE_SWAP` via `domstate` | Implemented by `06-22` and production-wired by `06-25`: `R9DSMIG\0` transaction/prepare-commit-abort, `EXT_MIGRATION_TICKET`, `domstate` atomic used-FID move, authenticated `CertifiedAuthority`, production `migd --migrate --config` default, userland `migd --certified-export` fixture | Host/model production tests (`migd/tests/production_certified.rs`), `CERTIFIED_LIVE_SWAP_VALID`, `CERTIFIED_LIVE_SWAP_NEGATIVE_CRL_TICKET`, `CERTIFIED_LIVE_SWAP_RETRY_ABORT`, live refusal/retry/rollback markers, and `mig_orchestrator.py --selftest-certified` 10 mutations | Five-guest aarch64 HVF venue passed twice (valid continuity, old-source fence, refusal matrix, rollback-injected thaw, retry/abort-after-commit, domstate retry) | x64 live venue unavailable on aarch64-darwin; exact blocker recorded in `06-25-SUMMARY.md`/`06-X64-KVM-HANDOFF.md` | Pending/not claimed | None claimed | `DIST-20` remains open pending fresh native x86_64 Linux KVM passes twice; `--legacy` classic path is separate and not counted |
| Certified ARM64 register-only handoff | Sealed `migd --send`/`--receive` `migsum` path with migration profiles, policy, one-use grant, heartbeat | Identity/admission tests; not rerun here | Recorded ARM64 HVF evidence in the [certified handoff record](../../.planning/desktop-milestone/IS5-HANDOFF.md) | Not supported by this backend | Not claimed | None | Keep separate from general-purpose claims; ARM64 only |
| `#G` / `#V` migration | Wire types and separate coordinators exist | `r9sl` migration host tests; not rerun here | No full guest/Wayland migration claim | No full guest/Wayland migration claim | Pending | None | End-to-end GPU/VM + Wayland continuity and evidence |
| `riscv64` | No process migration hook registration | Not applicable | Not applicable | Not applicable | Not claimed | Not claimed | Unsupported, not a hidden third architecture target |

Host test entry points include `cargo test --manifest-path sys/src/libstd_r9/examples/migd/Cargo.toml` and `cargo test -p port --test migration_wire_test --test proc_snap_wire_v2_test --test reclaim_batch_test`. Those commands describe the suites; their historical pass counts are not presented as a new result here.

## Related material

- [Certified sessions](../certified-sessions.md) — operator workflow for authenticated logins and the separate register-only handoff.
- [General-purpose migration plan and wave contracts](../proc-migration/README.md) — implementation history and design rationale, not an evidence ledger.
- [Security architecture](security.md) — `RFNOLEGACY`, cleartext channel containment, certified identity, and unsafe-code boundaries.
- [Virtualization and inference](virtualization-and-inference.md) — `#V`, `r9sl`, Wayland, and distributed inference boundaries.
- [Minimega verification ledger](../minimega-experiments/VERIFICATION.md) — the pending cluster evidence class.

## 06-19/06-22 replicated migration records (host/model evidence)

The canonical `R9DSMIG\0` codec and deterministic prepare/commit/abort state transitions (including session-version, fingerprint, node-incarnation, high-water, fencing, and retry checks) are implemented in `sys/src/lib/r9-domstate` and `sys/src/libstd_r9/examples/domstate/src/state.rs`; the ticketed certified `LIVE_SWAP` acceptance, export lifecycle/rollback/adoption, and `migd` ticketed transaction/engine are implemented by `06-22` and production-wired by `06-25` (`CertifiedAuthority`, authenticated node/incarnation validation, production state collection/validation/activation, hardened abort/commit outcomes, and the five-guest live venue). The fresh aarch64 HVF venue passes twice and the x86_64 KVM venue is unavailable on the current aarch64-darwin host; evidence is recorded in `06-25-SUMMARY.md` and `06-OWNER-STOP-6.md`, and `DIST-20` remains open.
