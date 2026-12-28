# `cpusrv` suite

> **Status:** Planning only; all five flows are proposed and unexecuted on minimega.
> **Reference baseline:** canonical `R9CRED\0\0`, `R9CRL\0\0\0`, and `R9RBAC\0\0` CPU/export/rexec source and fixtures as of 2026-12-28.
> **Scope:** r9cpu cutover/devdraw behavior, service group admission, cpusrv-specific ancestral revocation, canonical writable export/multi-client/rebind, and canonical rx/rexec.

The proposed subset places the terminal client, CPU service, export service, delegated worker, and unauthorized callers on separate guests. The local pipe and devdraw storage fixture are instrumentation points for the compound cutover oracle. All flows below are proposed minimega scenarios, not executed results; host suites passing and the created host/QEMU gates are not minimega evidence.

The current canonical listener is `cpusrv serve addr=<ip:port> dom=<name> service=cpu|import user=<name> uid=<u64> profile=<name> rpc=<path> publication=<directory> receipt=<path> witness=<public-hex> node_digest=<public-hex> epoch_floor=<u16> [root=<tree>]`; each accepted connection runs `cpusrv session` with the same options (at most 32 active). It requires a numeric `addr=IP:port`, a dedicated non-hostowner account, a resident protected Factotum profile, and a current independent witness publication. Live admission uses the canonical `r9mesh\0\0` raw exchange, not plain `Tversion`/`Tauth`, and verifies the canonical credential chain, parent/full certificate references, fresh canonical `R9CRL\0\0\0`, and effective service-group membership (`cpu_access` for `service=cpu`, `import` for `service=import`) from the signed serving policy. Canonical `rexexec` is the separate per-call server on fds 0/1 under `listen1` on TCP 17009, using raw aname/service `rexec`, `Service::Rexec`, `cpu_access`, and a fixed mapped account with no `capuse`; `import` alone never authorizes shell execution.

The generation-0 clone reply `R9CPU1` is an independent protocol namespace, not a version of identity, RBAC, or telemetry. Current host role-inversion tests cover the sealed clone and generation-1 direction flip. Canonical host suites cover export/mount and rx/rexec, the canonical host loopback gate [`gates/mesh/canonical-export-rexec-clients.sh`](../../../../gates/mesh/canonical-export-rexec-clients.sh) exists and will be run, and the two-guest QEMU gate `nix run .#boot-r9-canonical-export-rexec-x64` is created but unrun. None of those are minimega evidence.

```mermaid
flowchart LR
  DA[da01<br/>Dan root and revocation]
  T[term01<br/>terminal client and devdraw]
  C[cpu01<br/>cpusrv and worker99 child]
  M[cpu02<br/>Moe unauthorized]
  E[term02<br/>Eve unauthorized]
  S[cpu03<br/>aligned storage fixture]
  DA --> C
  T -->|compound r9cpu session| C
  C --> S
  M --> C
  E --> C
```

## `cpu.gen1-cutover-devdraw`

**Functional oracle:** Prove transcript continuity, canonical `r9mesh\0\0` raw Noise admission and generation-0 sealed clone compound, local pipe short-circuit, terminal-capability injection, devdraw walk/open/read, and a correctly unpadded aligned storage read.

This **proposed flow** records the canonical handshake and clone transcript across cutover and compares the exact bytes returned from an aligned storage object, including the absence of padding.

```mermaid
sequenceDiagram
  participant R as Runner
  participant T as term01 terminal
  participant C as cpu01 cpusrv
  participant P as Local pipe endpoint
  participant D as devdraw and aligned storage
  Note over R,D: Proposed setup, unexecuted
  R->>T: Start terminal with devdraw fixture and terminal capability
  R->>C: Start cpusrv with protected profile, witness inputs, and aligned storage instrumentation
  Note over R,D: Proposed stimulus and messages
  T->>C: Begin canonical r9mesh raw exchange (aname, uname, Msg1) and record transcript
  C->>P: Exercise local pipe short-circuit during cutover
  P-->>C: Return local response without remote round trip
  C->>T: Inject terminal capability and complete clone compound
  T->>C: Continue generation-1 role-flipped transcript on cut-over session
  T->>D: Walk devdraw path then open and read object
  D-->>T: Return expected devdraw data
  T->>D: Read aligned storage object with known unpadded length
  D-->>T: Return exact aligned unpadded bytes
  Note over R,D: Proposed assertions
  R->>R: Verify continuous transcript canonical raw admission clone reply and pipe short-circuit
  R->>R: Verify terminal-cap injection and devdraw walk open read
  R->>R: Verify aligned read length bytes and absence of padding
  Note over R,D: Proposed teardown
  R->>C: Preserve transcripts pipe trace capabilities and byte comparisons
  R->>R: Close sessions and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#6-cpusrv); [cpusrv design](../../../cpusrv-r9cpu-daemon-design.md), lines 1288-1292; [canonical admission](../../../../sys/src/libstd_r9/examples/cpusrv/src/admission.rs).

## `cpu.group-admission`

**Functional oracle:** Reject Moe and Eve before the privileged CPU-service clone or `rfork` stage when their effective signed RBAC group set does not contain the `cpu_access` GID, and prove `import`-only membership does not authorize CPU or rexec shell access.

The **proposed flow** instruments raw Noise admission, the clone boundary, and `rfork` and proves none of those transitions is reached by either unauthorized caller.

```mermaid
sequenceDiagram
  participant R as Runner
  participant C as cpu01 cpusrv
  participant M as Moe without CPU group
  participant E as Eve without CPU group
  Note over R,E: Proposed setup, unexecuted
  R->>C: Require cpu_access GID in signed policy and instrument admission clone and rfork
  R->>M: Provision valid canonical credential without cpu_access effective membership
  R->>E: Provision valid canonical credential without cpu_access effective membership
  Note over R,E: Proposed stimulus and messages
  M->>C: Begin CPU-service canonical raw admission handshake
  C->>C: Evaluate effective signed RBAC group membership before clone or rfork
  C-->>M: Reject admission before privileged transition
  E->>C: Begin independent CPU-service canonical raw admission handshake
  C->>C: Evaluate effective signed RBAC group membership before clone or rfork
  C-->>E: Reject admission before privileged transition
  R->>C: Inspect admission clone rfork and child-process audit
  Note over R,E: Proposed assertions
  R->>R: Verify both Moe and Eve rejected before clone or rfork
  R->>R: Verify no unauthorized child session or CPU service was created
  R->>R: Verify import-only membership never authorizes CPU or rexec shell access
  Note over R,E: Proposed teardown
  R->>C: Preserve admission denials and boundary audit
  R->>R: Close sessions and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#6-cpusrv); [cpusrv design](../../../cpusrv-r9cpu-daemon-design.md), lines 1293-1294; [service admission and witness checks](../../../../sys/src/libstd_r9/examples/cpusrv/src/admission/live.rs).

## `cpu.ancestral-revocation`

**Functional oracle:** Revoking Dan's authority certificate reference in a fresh canonical `R9CRL\0\0\0` revokes Dan-signed worker99's live session, zeroizes lane keys, and posts kill to the child. Both leaf and parent full certificate references and any named UID are rechecked.

This **proposed flow** includes the cpusrv-specific child-kill and lane-key teardown assertions that distinguish it from the mesh ancestral-revocation scenario.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as Dan revocation authority
  participant W as worker99 live session
  participant C as cpusrv parent and child
  Note over R,C: Proposed setup, unexecuted
  R->>DA: Establish Dan-signed worker99 canonical credential chain
  W->>C: Open live CPU session and spawn child with lane keys
  C-->>R: Report live session child PID and nonzero lane-key handles
  Note over R,C: Proposed stimulus and messages
  R->>DA: Revoke Dan full authority certificate reference
  DA->>C: Publish fresh witnessed R9CRL\0\0\0
  C->>W: Recheck full references and close live worker99 session
  C->>C: Zeroize all session lane keys
  C->>C: Post kill to worker99 child
  W--xC: Attempt operation on revoked session
  R->>C: Inspect key storage child status and session table
  Note over R,C: Proposed assertions
  R->>R: Verify worker99 live session revoked through Dan authority reference
  R->>R: Verify lane keys zeroized and kill posted to child
  R->>R: Verify no post-revocation operation or surviving child session
  Note over R,C: Proposed teardown
  R->>C: Preserve revocation key-scrub kill and child-reap evidence
  R->>R: Reap child and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#6-cpusrv); [cpusrv design](../../../cpusrv-r9cpu-daemon-design.md), lines 1295-1296; [cpusrv role-inversion host fixtures](../../../../sys/src/libstd_r9/examples/cpusrv/tests/role_inversion.rs).

## `export.canonical-writable-root`

**Functional oracle:** Prove the canonical `#m/ctl export` grammar (`root=` mandatory, `mode=ro|rw` default `ro`, `telemetry=none|mesh` default `none`), mapped-user `NamespaceBlueprint` reconstruction with nested bind/ramfs/union and live-bind isolation, unproven `DEV_MNT` fail-closed refusal, FID-aware create/write/rename/remove/wstat/directory/sync/stream behavior, shared domain quota and lease coordination across two clients, valid-successor open-FID demotion/effective-set closure and leaf/parent/UID revocation, and unique detached-session selector rebind with 300,000 ms TTL, selector rotation, preserved writable FIDs/streams/debt, old-writer fencing, and `LIVE_SWAP` rejection. `#M` stays separate from production paths.

This **proposed flow** is unexecuted on minimega. It instruments the export listener, mount client, authority publication, and storage fixture separately from the CPU-session flow.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01 authority
  participant A as cpu01 export server
  participant T1 as term01 client A
  participant T2 as term02 client B
  participant S as cpu03 writable storage
  Note over R,S: Proposed setup, unexecuted
  R->>A: Start canonical export root=/srv/export mode=rw telemetry=mesh under mapped-user custody
  R->>T1: Mount #m/ctl mount with protected profile
  R->>T2: Mount independent second client with separate credential
  Note over R,S: Proposed stimulus and messages
  T1->>A: Create write rename chmod wstat remove through exported root
  A->>S: Perform FID-aware mutations under mapped-user authority
  T1->>A: Mutate nested bind/ramfs/union tree
  R->>A: Add live bind after export announcement
  T2->>A: Read and write same objects with independent FID state
  A->>A: Share domain quota meters and lease hub across clients
  R->>DA: Publish valid successor with write removal and quota change
  DA->>A: Deliver witnessed successor receipt
  A->>T1: Reloading drain then demote open FID or fence silent writer
  R->>DA: Publish leaf parent and UID revocations in later successor
  DA->>A: Deliver witnessed revocation
  A-->>T1: Close affected session before further effect
  T2->>A: Detach session through selector-preserving transport
  R->>T2: Present unique selector on fresh authenticated Tattach
  A-->>T2: Rotate selector and adopt open writable FIDs streams and debt
  Note over R,S: Proposed assertions
  R->>R: Verify grammar rejection live-bind isolation DEV_MNT fail-closed and writable mutations
  R->>R: Verify shared quota lease successor demotion revocation and LIVE_SWAP rejection
  R->>R: Verify selector rotation TTL old-writer fencing and #M separation
  Note over R,S: Proposed teardown
  R->>A: Preserve publication successor selector and mutation traces
  R->>R: Close sessions and clean isolated resources
```

**Sources:** [canonical export parser and listener](../../../../port/src/mesh/certified.rs); [FID-aware namespace VFS](../../../../port/src/mesh/chan_vfs.rs); [canonical host loopback gate](../../../../gates/mesh/canonical-export-rexec-clients.sh).

## `rexec.canonical-session`

**Functional oracle:** Prove canonical `rx`/`rexexec` over protected-profile raw `r9mesh\0\0` transport on TCP 17009 under `listen1`, with raw aname `rexec`, `Service::Rexec`, `cpu_access`, fixed mapped account and no `capuse`; six record kinds with 64 KiB body ceiling and 4-byte `EXIT`; stdin/stdout/stderr/exit status; concurrent independent calls and child cleanup; 32-child cap/backpressure/watchdog and fd-2 sink isolation; unauthorized/import-only no-spawn behavior; and leaf/parent/UID revocation terminating the exact call before `EXIT` without claiming an independent client CRL guard.

This **proposed flow** is unexecuted on minimega. It tests the per-call `rexexec` executable under `listen1`, not a standalone daemon or an `r9cpu` exec mode.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01 authority
  participant S as cpu01 listen1 and rexexec
  participant T as term01 authorized client
  participant E as term02 unauthorized client
  participant W as worker99 child process
  Note over R,W: Proposed setup, unexecuted
  R->>S: Start listen1 -t on tcp!*!17009 with per-call rexexec and canonical trust fields
  R->>T: Start rx with protected profile and claimed user
  R->>E: Provision import-only or missing cpu_access caller
  Note over R,W: Proposed stimulus and messages
  T->>S: rx raw rexec exchange then CMD record and stdin
  S->>S: Preflight identity recheck newns mapped user RFNOLEGACY no capuse
  S->>W: Spawn /bin/rc -lc command with service=rx
  W-->>S: stdout stderr and exit status
  S-->>T: STDOUT STDERR records then exact EXIT and close
  T->>S: Start second concurrent rx call with separate child
  E->>S: Attempt raw rexec connection without cpu_access
  S-->>E: Reject before newns or spawn
  R->>DA: Publish fresh witnessed leaf parent or UID revocation
  DA->>S: Deliver updated receipt
  S->>W: Per-packet or idle guard fails and kills exact child
  S-->>T: Close channel without further output or EXIT
  Note over R,W: Proposed assertions
  R->>R: Verify records 64 KiB bound stdio separation exit and concurrency isolation
  R->>R: Verify unauthorized no-spawn 32-child supervision watchdog and fd2 isolation
  R->>R: Verify revocation stops exact call before EXIT with no client independent CRL claim
  Note over R,W: Proposed teardown
  R->>S: Preserve record stream child audit guard and fd2 traces
  R->>R: Reap children and clean isolated resources
```

**Sources:** [rx and rexexec](../../../../sys/src/libstd_r9/examples/nettools/src/remote/exec.rs); [listen supervision and fd-2 sink](../../../../sys/src/libstd_r9/examples/nettools/src/remote/listen.rs); [canonical byte-session handoff](../../../../sys/src/libstd_r9/examples/meshsession/src/segmented/stream.rs); [cpusrv admission](../../../../sys/src/libstd_r9/examples/cpusrv/src/admission.rs).

## Benchmarks

This suite defines no performance targets. Cutover or revocation timings are optional separate benchmarks and cannot replace transcript, admission, key-zeroization, or child-kill assertions.
