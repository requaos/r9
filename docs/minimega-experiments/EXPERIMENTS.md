# Canonical Minimega Experiment Catalog

**Status:** initial registry specification; no experiment has run on minimega
**Architecture and decisions:** [README.md](README.md)

This is the scenario inventory to encode in `gates/minimega/registry.nix`. IDs are stable. Dotted router IDs map to Nix apps by replacing dots with hyphens. All entries default to native aarch64 and x86_64 targets unless a capability note says otherwise. Every entry remains blocked by the native-`cc` and vertical-slice gates until [VERIFICATION.md](VERIFICATION.md) records otherwise.

## 1. Suite map

| Suite | Members | Umbrella |
|---|---:|---|
| `control` | 1 native-`cc` infrastructure experiment | Prerequisite, not counted among the 67 source scenarios |
| `permissions.sharing` | 5 | `permissions` |
| `permissions.leases` | 4 | `permissions` |
| `permissions.federation` | 5 | `permissions` |
| `permissions.isolation` | 2 | `permissions` |
| `permissions.messaging` | 7 | `permissions` |
| `permissions.authority` | 3 | `permissions` |
| `discovery` | 9 | Core mesh |
| `migration.proc` | 5 | `migration` |
| `migration.gpu` | 2 | `migration` |
| `migration.vm` | 1 | `migration` |
| `cpusrv` | 3 | Security daemons |
| `domctl-rbac` | 7 | Security daemons |
| `roadssrv` | 3 | Security daemons |
| `gpui` | 5 | Advanced/capability-gated |
| `fleet` | 1 | Advanced |
| `vm` | 1 | Advanced/capability-gated |
| `inference` | 1 | Advanced/capability-gated |
| `telemetry` | 3 | Optional fleet evidence until explicitly enabled |

`all` includes every accepted functional experiment after `control` has passed. Benchmark measurements are attached to experiments and aggregated separately; they are not hidden functional prerequisites.

## 2. Control plane

| ID | Functional oracle | Source |
|---|---|---|
| `control.native-cc` | Against actual minimega, prove RON/gob handshake, readiness, foreground/background exec, exit/stdout/stderr, command IDs, kill/cancel, binary and large chunked send/recv, executable modes, response correlation, and reconnect. Run twice on both native targets. | Native requirement from pinned minimega RON/gob protocol; reusable guest logic in `sys/src/libstd_r9/examples/r9-cc/` |

No broad scenario work may claim live GREEN before this gate.

## 3. Permissions

### 3.1 `permissions.sharing`

| ID | Functional oracle | Primary source |
|---|---|---|
| `perm.pair-share` | Larry reads/writes owner content; Curly reads but cannot write `pair_ab`; Moe and Eve cannot traverse/read it; no unauthorized metadata leak. | `docs/r9-mesh-permissions-and-test-plan.md:279-299`; `tools/perm-suites/tests/suite1_sharing.rs:25-73` |
| `perm.team-explicit-deny` | Larry and Moe write team objects; Curly inherits read but explicit principal deny overrides inherited write; Eve is excluded. This is the only team-write variant. | `tools/perm-suites/tests/suite1_sharing.rs:75-112` |
| `perm.rbac-reload` | Signed policy sequence increases; an already-open fid fails after demotion and works after promotion without reconnect. | `tools/perm-suites/tests/suite1_sharing.rs:122-160` |
| `perm.group-leadership-rbac` | A leader performs signed RBAC group/policy mutation; a non-leader receives `Eperm`; no legacy `/adm/users` or literal `not group leader` dependency. | Owner decision replacing `.planning/r9-permissions-and-test-plan.md:262-270` |
| `perm.dynamic-group-pair-lm` | DA provisions replacement Larry/Moe certificates for new `pair_lm = 0x0040`, revokes old serials, and grants Moe without Curly or a Fossil restart. `pair_ab` remains `0x0004`. | `docs/r9-mesh-permissions-and-test-plan.md:301-313`, with owner-approved bit correction |

### 3.2 `permissions.leases`

| ID | Functional oracle | Primary source |
|---|---|---|
| `perm.lease-cohort-revoke` | Three readers form an inline `ClientSet`; repeat reads avoid the wire; writer is excluded from revoke targets; acknowledgements grant the writer; dirty state flushes and the next read is coherent. | `tools/perm-suites/tests/suite2_leases.rs:16-100`; original separate 2.1/2.2 at `docs/r9-mesh-permissions-and-test-plan.md:319-336` |
| `perm.lease-pooled-fence` | After 5 s only silent Eve is fenced and generation advances; Bob remains healthy on the pooled transport and the writer unblocks. | `tools/perm-suites/tests/suite2_leases.rs:102-152` |
| `perm.lease-capability-validation` | Old-generation and wrong-client capabilities fail as stale/forged; the current writer capability succeeds. | `tools/perm-suites/tests/suite2_leases.rs:154-184` |
| `perm.wire-anti-splicing-replay` | Drop stale-sequence replay and reject cross-channel payload/FID splicing through keyed BLAKE3 AAD verification. This is a wire attack, not the lease-capability test above. | `.planning/r9-permissions-and-test-plan.md:296-304` |

### 3.3 `permissions.federation`

| ID | Functional oracle | Primary source |
|---|---|---|
| `perm.federation-registered` | Registered partner Alice maps to a high, non-anonymous federated UID and accesses only public and authorized federated scopes. | `tools/perm-suites/tests/suite3_federation.rs:12-69` |
| `perm.federation-unregistered` | A valid but unregistered partner identity maps to local UID 9999 with public-only access; anonymous is further attenuated and lacks stateful/lease privileges. Use an actually unregistered fixture identity. | `tools/perm-suites/tests/suite3_federation.rs:71-117`; older requirement `.planning/r9-permissions-and-test-plan.md:324-332` |
| `perm.federation-revocation` | A FROST-signed partner CRL rejects the revoked leaf at ingress and on an active capability. | `tools/perm-suites/tests/suite3_federation.rs:119-147` |
| `perm.domain-reject` | An `archive.r9` certificate presented to `lab.r9` aborts with `DomainMismatch` and derives no session keys. | `docs/r9-mesh-permissions-and-test-plan.md:351-358` |
| `perm.domain-dual-mount` | Larry maintains simultaneous `lab.r9` and `archive.r9` mounts with independent factotum credentials, distinct session secrets, and no key crosstalk. Routes are explicitly provisioned; do not preserve the old unroutable fixture. | `docs/r9-mesh-permissions-and-test-plan.md:360-367` |

### 3.4 `permissions.isolation`

| ID | Functional oracle | Primary source |
|---|---|---|
| `perm.mmu-rfnolegacy` | Hardware MMU isolates process address spaces; `RFNOLEGACY` survives fork/exec and rejects untrusted legacy bind/mount/open/walk/inherit; bounce frames are scrubbed. | `docs/r9-mesh-permissions-and-test-plan.md:373-382` |
| `perm.bulkpage-pager` | Ciphertext DMA is authenticated before decryption, decrypted once on fault at counter `1 + 64*page_idx`, uses the required cache/non-temporal writes, and scrubs SIMD registers. | `docs/r9-mesh-permissions-and-test-plan.md:384-393` |

These are the revised Phase 6 scenarios, not the retired software-RAM-encryption/PKEY variants.

### 3.5 `permissions.messaging`

| ID | Functional oracle | Primary source |
|---|---|---|
| `perm.mail-fossil-acl` | Curly reads her Fossil mailbox; Moe and anonymous are denied. | `tools/perm-suites/tests/suite5_mail_chat.rs:16-36` |
| `perm.mail-upas-acl` | Curly reads native upas content; Moe, Eve, and anonymous mailbox walks fail closed. | `tools/perm-suites/tests/suite5_mail_chat.rs:38-57` |
| `perm.mail-live-reload` | An open upas body fid is denied after demotion and readable after promotion without reconnect. | `tools/perm-suites/tests/suite5_mail_chat.rs:59-81` |
| `perm.chat-private-room` | Larry posts and Curly reads private `pair_ab`; Eve and anonymous cannot traverse it. | `tools/perm-suites/tests/suite5_mail_chat.rs:83-112` |
| `perm.chat-public-live-demotion` | Eve can use the public lobby; removing Curly immediately denies his open post fid and re-adding restores it. | `tools/perm-suites/tests/suite5_mail_chat.rs:114-156` |
| `perm.chat-direct-privacy` | Larry→Curly direct mail/chat is hidden from Moe; Eve captures only authenticated ciphertext and tampering fails. | `docs/r9-mesh-permissions-and-test-plan.md:397-408` |
| `perm.chat-dual-visibility` | Moe→Larry CC `stooges` appears in Larry's user/group views and Curly's group view, but neither Bob nor Eve sees it. Requires an explicit dual-view fixture/API, not an inferred substitute. | `.planning/r9-permissions-and-test-plan.md:367-372` |

### 3.6 `permissions.authority`

| ID | Functional oracle | Primary source |
|---|---|---|
| `perm.authority-sub-issue` | Dan issues `worker99` without the root key; Fossil validates worker→Dan→root and grants only delegated identity/groups. | `docs/r9-mesh-permissions-and-test-plan.md:414-424` |
| `perm.authority-non-escalation` | Moe's counterfeit certificate for Eve fails `MissingRequiredRole(AUTHORITY)` and the connection drops. | `docs/r9-mesh-permissions-and-test-plan.md:426-434` |
| `perm.authority-emergency-revoke` | Revoking Dan denies Dan and subordinate worker sessions in O(1), without restarting storage or tearing down unrelated transports. | `docs/r9-mesh-permissions-and-test-plan.md:436-447` |

## 4. Discovery

| ID | Functional oracle | Primary source |
|---|---|---|
| `disc.wire` | Exact 208-byte `MeshBeaconV1` encoding, endianness/alignment/padding, 144-byte TBS signature, and malformed-bit rejection. | `docs/r9-mesh-service-discovery.md:693-695` |
| `disc.relay-flood` | Four-node A-B-C-D relay honors hop limit, suppresses duplicates, and forms no loops. | `docs/r9-mesh-service-discovery.md:696` |
| `disc.noise-ingress` | Discovered service completes 1-RTT Noise, validates the certificate, mints a 48-byte grant, and derives matching secrets. | `docs/r9-mesh-service-discovery.md:697` |
| `disc.group-acl` | Caller lacking required group `0x0004` receives `Eperm`. | `docs/r9-mesh-service-discovery.md:698` |
| `disc.staged-degrade` | Thirty-second silence marks unhealthy and clears the replica bit while keeping the active channel open. | `docs/r9-mesh-service-discovery.md:699` |
| `disc.alt-recovery` | A genuine secondary relay restores healthy state and the replica bit without re-keying; merely unblocking the original port is insufficient. | `docs/r9-mesh-service-discovery.md:700` |
| `disc.roaring-crl` | Mid-session revocation hot-reloads, rejects the active capability in O(1), and prunes discovery records without a crash. | `docs/r9-mesh-service-discovery.md:701` |
| `disc.dead-reap` | Beyond 330 s, `/srv` and `/n/dom` entries are removed and grants zeroized. Use `meshscale` for practical execution without weakening the state transition. | `.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-13-PLAN.md:87-100` |
| `disc.roaming-rebind` | A valid signed IP/link-generation change re-dials and rebinds the existing mount; forged endpoint updates fail and mounted reads continue. | Same Phase 6 plan, lines 92-100 |

Initial discovery/registration is a required setup assertion for every multi-node discovery experiment, not an additional ID.

## 5. Migration

### 5.1 `migration.proc`

| ID | Functional oracle | Primary source |
|---|---|---|
| `mig.c1-live-swap` | Migrate Larry's multithreaded job with Fossil leases and Venti capability in <=15 ms specification freeze; preserve BLAKE3 state, zero third-party lease revokes, and zero Venti reopens. Both captured PCAPs are verified. | `docs/r9-m8-cluster-verification-plan.md:789` |
| `mig.c2-negative-security` | Reject Eve's group-mismatch target and Alice's foreign-domain target; source remains untouched. Automate both halves. | `docs/r9-m8-cluster-verification-plan.md:790` |
| `mig.c3-crl-rollback` | Pause immediately before live swap, revoke the worker, abort with the named CRL status, scrub all staged frames, avoid FID mutations, and thaw the source. | `docs/r9-m8-cluster-verification-plan.md:791` |
| `mig.c4-rekey-precopy` | Force two AEAD rekeys during pre-copy, drain retiring tickets before scrub, lazily fault remaining pages, and match the memory digest. | `docs/r9-m8-cluster-verification-plan.md:792` |
| `mig.c8-proactive-drain` | Drain eligible compute/inference/r9SL tasks to healthy matching peers while local private+noswap factotum is refused/skipped. | `docs/r9-m8-cluster-verification-plan.md:796` |

### 5.2 `migration.gpu`

| ID | Functional oracle | Primary source |
|---|---|---|
| `mig.c5-infer-stage` | Migrate inference stage 1 mid-token while stage 2 remains remote; skip Venti weight copying, replay Venus pipelines, preserve monotonic fences, and match reference tokens bit-for-bit. | `docs/r9-m8-cluster-verification-plan.md:793` |
| `mig.c6-rio-roundtrip` | Migrate a graphical app `term01→cpu02→term01`, demoting to remote AEAD damage and re-promoting to local zero-copy VRAM while preserving input/display. | `docs/r9-m8-cluster-verification-plan.md:794` |

### 5.3 `migration.vm`

| ID | Functional oracle | Primary source |
|---|---|---|
| `mig.c7-r9sl-wayland` | Migrate a running Linux microVM with Wayland/v9fs continuity, each dirty GPA copied at most once, monotonic clock preserved, <=25 ms specification pause, and `RFNOLEGACY` intact. Missing `/dev/vm/clone` is a failure, not a skip. | `docs/r9-m8-cluster-verification-plan.md:795` |

ADR Gate 4a/4b/4c are aliases of C1/C5/C7, not additional experiments.

## 6. `cpusrv`

| ID | Functional oracle | Primary source |
|---|---|---|
| `cpu.gen1-cutover-devdraw` | Prove transcript continuity, compound handshake, local pipe short-circuit, terminal-cap injection, devdraw walk/open/read, and correctly unpadded aligned storage read. | `docs/cpusrv-r9cpu-daemon-design.md:1288-1292` |
| `cpu.group-admission` | Reject Moe/Eve before Phase 2 or `rfork` when the required CPU-service group is absent. | `docs/cpusrv-r9cpu-daemon-design.md:1293-1294` |
| `cpu.ancestral-revocation` | Revoking Dan revokes Dan-signed worker99's live session, zeroizes lane keys, and posts kill to the child. | `docs/cpusrv-r9cpu-daemon-design.md:1295-1296` |

## 7. `domctl-rbac`

The executable catalog follows the seven current host tests, not the older prose count of six or the two-function excerpt.

| ID | Functional oracle | Primary source |
|---|---|---|
| `rbac.cst-mutation` | Lossless edits preserve comments, signed policy round-trips, guardrails/provider rules hold, affected epochs advance, and stale policy is rejected. | `sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs:160-245` |
| `rbac.atomic-publish` | Two CLI publications preserve comments and produce verified policy sequences 1 then 2 atomically. | Same file, lines 247-320 |
| `rbac.dag-cycle` | Cyclic role includes fail with `CyclicRoleHierarchy`. | Same file, lines 322-333 |
| `rbac.stacked-inheritance` | Inherited grants, child narrowing, guardrail deny, and replacement scope semantics evaluate correctly. | Same file, lines 335-359 |
| `rbac.precedence-provider-ceiling` | User allow/deny precedence holds and no direct allow escapes a federated provider ceiling. | Same file, lines 361-404 |
| `rbac.live-member-drop` | Member removal fences only affected open stateful handles and revokes only affected QTLEASED clients. | Same file, lines 406-459 |
| `rbac.stateless-epoch` | A scope epoch bump revokes only the affected immutable subtree; unrelated scopes remain valid. | Same file, starting line 461 |

## 8. `roadssrv`

The source claims five gates but supplies three compound test functions. Keep three experiment IDs and expose all internal assertions.

| ID | Functional oracle | Primary source |
|---|---|---|
| `roads.frost-user-service` | Two operators complete FROST 2-of-2 ceremonies for a standard-Ed25519 user leaf without AUTHORITY and a verified 256-byte service record preserving its endpoint. | `docs/r9-roadssrv-daemon-design.md:1496-1657` |
| `roads.flat-leaf-cheater` | Reject AUTHORITY on a roads leaf, accept valid NODE, and identify operator 2 when it submits a reused/corrupt share. | `docs/r9-roadssrv-daemon-design.md:1659-1755` |
| `roads.pop-pairwise-lifecycle` | Reject ticket replay, require Noise PoP before pairwise issuance, expire only squatted pending serials, and revoke master plus both pairwise serials for a UID. | `docs/r9-roadssrv-daemon-design.md:1757-1845` |

## 9. GPUI

| ID | Functional oracle | Primary source |
|---|---|---|
| `gpui.r9sl-venus-blit` | On `term01`, composite `weston-simple-egl` directly from guest Venus resources with zero guest-RAM pixel copies and correct badge; record 60 FPS/<0.2 ms as specification benchmarks. | `docs/r9-gpui-2-rio-plan.md:2851-2865` |
| `gpui.vdbar-remote-rio` | Discover/mount cpu02 rio from term01, complete Noise and clean RRF1 rendering, forward Acme cut/paste, and drop background remote frames to 0 B/s. | `docs/r9-gpui-2b-vdbar-vdesk-plan.md:1919` |
| `gpui.vdbar-revocation` | Reject legacy mount under `RFNOLEGACY`; after CRL push Dan becomes `remote-disc` and rose-red without wedging local rio. | `docs/r9-gpui-2b-vdbar-vdesk-plan.md:1920` |
| `gpui.chat-privacy` | Larry sends Markdown/fenced code to pair channel and Curly DM; Curly renders, Moe gets `Eperm`, Eve sees ciphertext, and `/n/linux` is blocked by `RFNOLEGACY` bit 18. | `docs/r9-gpui-4-chat-r9sl-plan.md:2210-2213` |
| `gpui.unified-desktop` | Acme, chat, and Linux Wayland coexist on term01; resize/configuration dimensions are correct and Acme→Linux→chat snarf has monotonic version/no echo loops. FPS/blit targets are benchmarks. | `docs/r9-gpui-4-chat-r9sl-plan.md:2214-2217` |

## 10. Fleet, VM, and inference

| ID | Suite | Functional oracle | Primary source |
|---|---|---|---|
| `fleet.declarative-join-rollback` | `fleet` | da01 installs Scenario 1A; selected peers join via Scenario 2 and single-use tokens; a broken cpu02 route triggers lease wakeup and automatic rollback to the prior generation within the 15 s specification target. Run against the declared 13-node profile and optionally the 12-node compatibility profile as separate attempts, not separate scenario IDs. | `docs/r9-nixcfg-rebuild-plan.md:582-591`; `docs/r9-inst-cmd-design.md:2782` |
| `vm.cluster-windows` | `vm` | Multiple compute nodes run r9SL with remote X11/Wayland apps and dynamic `/dev/wsys` windows; <16 ms frame time is a benchmark. | `docs/r9-virtual-machines-and-linux-subsystem.md:311-320` |
| `infer.two-node-pipeline` | `inference` | Split layers 0..15 and 16..31+LM head across two nodes, stream activations over AEAD, and verify generation plus KV-cache scaling against a defined reference. The vague phrase “linear KV-cache scaling” must receive a measurable oracle before the experiment becomes runnable. | `docs/r9-distributed-llm-plan.md:233-241` |

## 11. Telemetry

| ID | Functional oracle | Primary source |
|---|---|---|
| `telemetry.anti-congestion-quiescence` | Under 40 ms jitter and BulkPage saturation, probe intervals back off, telemetry stays within budget, Eve has bounded denial/no retry storm, and switching away from meshviz yields zero remote stats packets/s within 250 ms. | `docs/mesh-telemetry/Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md:2381-2390` |
| `telemetry.live-requota` | Move an active stream from 50M to a 4M provider ceiling through signed policy seq 1→2; converge to 4 MiB/s ±10% within 300 ms without reconnect. Correct session/policy continuity is functional; timing/throughput tolerances are benchmark criteria until approved for the venue. | `docs/mesh-telemetry/Plan r9 RBAC Feedback-Driven Rate Limiting & Congestion Control Specification.md:1134-1135` |
| `telemetry.sustained-load` | Exercise bounded ring/cache/meter/slot/atlas/collector pressure, malformed floods, recovery, memory/queue bounds, network overhead, and p50/p95/p99 reporting under the optional fleet evidence umbrella. Includes companion full-scene/lifecycle/backend assertions; these are not separate fleet IDs. | `docs/mesh-telemetry/VERIFICATION.md:38`; rendering companion at `docs/mesh-telemetry/Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md:2391-2402` |

## 12. Retired, superseded, and duplicate definitions

Record these in `retired.nix` without generating apps:

| Definition | Disposition |
|---|---|
| Older symmetric Curly/Larry team append | Superseded by owner-approved `perm.team-explicit-deny`; not executable. |
| Legacy `/adm/users` group leadership and literal error | Superseded by `perm.group-leadership-rbac`. |
| Dynamic `pair_lm = 0x0004` | Invalid collision with `pair_ab`; corrected to `0x0040` in `perm.dynamic-group-pair-lm`. |
| RFCKEY sibling-memory cryptographic partitioning | Retired with software RAM encryption. |
| PKEY/WRPKRU read-only-base enforcement | Retired with the PKEY design. |
| Standalone nine-node `r9mig` topology | Superseded by the unified mesh topology. |
| ADR Gate 4a/4b/4c | Aliases of M8-C1/C5/C7. |
| NIX.4 and `GATE_FLEET_12VM` prose | One `fleet.declarative-join-rollback` scenario with explicit topology profiles. |
| GPUI.4 chat versus mesh Suite 5.1 | Separate variants: `gpui.chat-privacy` adds GPUI Markdown and containment; `perm.chat-direct-privacy` retains the base mesh/mail oracle. |
| M8-C5 versus distributed inference | Separate: migration correctness versus baseline two-node pipeline/scaling. |
| M8-C7 versus `vm.cluster-windows` | Separate: migration continuity versus stationary multi-node window creation. |
| cpusrv ancestral revocation versus mesh 6.3 | Separate: cpusrv adds child kill and lane-key teardown. |
| Discovery initial registration | Setup assertion, not another experiment. |
| Telemetry renderer/backend bullets | Assertions inside anti-congestion/sustained-load, not independent fleet scenarios. |

## 13. Requirement-label warning

Use `.planning/REQUIREMENTS.md` for requirement identity: `PERM-01` is the testbed/fixtures, `PERM-02` Suite 1, `PERM-03` Suite 2, `PERM-04` Suite 3, and `PERM-05` Suite 5. The labels in `tools/perm-suites/README.md` do not follow that mapping. Stable experiment IDs above are authoritative and deliberately independent of that discrepancy.
