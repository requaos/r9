# Media Mobility — Dependencies, Plan Overlaps, and Concurrent Ownership

> **Status:** Working coordination register for `OUTLINE.md`. This is not a claim that the referenced existing plans are complete or scheduled.
>
> **Purpose:** allow several implementation agents to proceed concurrently without treating older design documents as current evidence, editing the same subsystem independently, or silently changing each other's prerequisites.

## 1. Coordination rules

1. **The current product path is NixOS/r9sl.** `OUTLINE.md` is authoritative for the vertical media-mobility program. `OUTLINE-V1-SEMANTIC-WORKER.md` is future background, not parallel work.
2. **Current source outranks design prose.** Older plans contain valid architectural ideas but also unsupported claims of Linux 9P2000.L, guest graphics, migration, and remote presentation.
3. **Every assignment has an exclusive implementation owner.** Topic ownership alone is insufficient; the assignment names writable files, read-only interfaces, fixtures, and expected handoff artifacts.
4. **No shared-file race.** `r9sl` migration, P9, rio, r9-nixcfg, `port/src`, `flake.nix`, `xtask`, and CI files have one implementation owner at a time.
5. **Current worktree modifications are external active work.** They are integration dependencies, not files to overwrite or casually reformat.
6. **Contracts are handed off through tests.** A downstream agent consumes a versioned interface and its golden/failure fixtures, not a verbal description from another agent.
7. **Every wave has an integration owner.** Agents work in separate worktrees/branches; the integration owner serializes merges, shared build files, documentation truth updates, and verification.
8. **Existing approval rules remain.** `port/src` diffs require owner review; pushes require explicit owner approval; no AI attribution appears in commits.
9. **No inherited success claims.** M.6/M.7/M.8 design status does not establish working remote rio, guest Venus, Linux `.L`, VM migration, or independent store continuity.
10. **Unscheduled status remains explicit.** This register does not tick `REQUIREMENTS.md`, renumber `ROADMAP.md`, or reset `STATE.md`.

## 2. Current implementation/status authorities

Use these before older design prose when assigning work:

| Current authority | Role |
|---|---|
| `docs/architecture/virtualization-and-inference.md` | Current r9sl, Waybridge, VMM, and evidence boundary |
| `docs/architecture/live-process-migration.md` | Current native process-migration behavior and limitations |
| `tools/r9-waybridge/README.md` | Current Waybridge component contract; supersedes older Smithay/vsock designs unless an explicit ADR changes it |
| `sys/src/libstd_r9/examples/r9sl/README.md` | Current r9sl component documentation |
| `docs/desktop/applications-and-terminal.md` | Current rio/r9term and remote-presentation boundary |
| `gates/mig/README.md` and `tools/mig-verify/README.md` | Current standalone native migration harness and verification tooling |
| `docs/reference/status-and-roadmap.md` | High-level project status cross-check |
| `docs/minimega-experiments/{README.md,EXECUTION.md,VERIFICATION.md,HANDOFF.md}` | Cluster experiment execution and evidence, distinct from capability claims in experiment specifications |

## 3. Existing plans touching the same areas

| Existing plan/document | Relationship to this program | Required alignment |
|---|---|---|
| `docs/r9-adr-008-aligned-migration-plan.md` | Parent architecture for process/GPU/VM migration and mesh verification | Use as architectural background only. The media program does not claim migration is “free”; real backend, device, transport, and recovery gates are required. |
| `docs/r9-m1-virtioport-cc-plan.md` | Cluster control transport | Reuse only after the media harness proves its own minimal control path. Do not make the full 12-node harness a V1 prerequisite. |
| `docs/r9-m2-migration-wire-plan.md` | Dirty page, VM state, and migration wire formats | Reuse versioned codecs after reviewing current implementation. Changes are owned by the VM migration track and require integration review. |
| `docs/r9-m3-proc-dirty-tlb-plan.md` | Native process memory/dirty tracking | Useful background for VM pre-copy, but native process migration does not prove guest-physical dirty tracking or VM device restoration. |
| `docs/r9-m4-reclaim-batch-plan.md` | Lease/FID handoff | Later live store continuity dependency. Do not require full `Treclaim(LIVE_SWAP)` for the first paused migration; reconstruct read-only P9 state explicitly first. |
| `docs/r9-m5-migd-aead-pager-plan.md` | Authenticated migration orchestration and sealed page staging | V6 dependency, not evidence of current VM transport. Keep classic/plaintext general `migd` behavior out of the media security claim. |
| `docs/r9-m6-gpu-venus-mig-plan.md` | GPU migration and local/remote rio surfaces | Future Venus/Option 2 alignment only. The vertical slice uses software Wayland SHM and must not inherit M.6 as a prerequisite. |
| `docs/r9-m7-vm-r9sl-mig-plan.md` | Closest existing whole-VM migration plan | Main overlap. Split it into a narrow software-first path here versus the broader Venus/v9fs/network vision. Real `FsVmBackend`, device backends, and transport remain required. |
| `docs/r9-m8-cluster-verification-plan.md` | Migration and cluster verification | Reuse harness patterns and add a separate media suite. Media gates do not mark M.7 or the full VM suite complete. |
| `docs/r9-virtual-machines-and-linux-subsystem.md` | Broad r9sl boot/storage/graphics architecture | Its Linux `.L` and seamless graphics descriptions are not current implementation. The media program introduces a real read-only `.L` backend and software SHM instead of assuming them. |
| `docs/r9-nixcfg-rebuild-plan.md` | Declarative node configuration and generation lifecycle | Integrate through a bounded guest/storage manifest. Full NixOS guest modules are evaluated by upstream Nix, not the r9 Rust subset evaluator. |
| `docs/nixcfg-coverage/` wave documents | Schema/realizer implementation ownership and parity | Reuse existing r9sl host-share declarations, but keep NixOS guest configuration in a separate guest-image scope. Current dirty schema/RBAC work has priority. |
| `docs/r9-nix-host-module-parity-plan.md`, `docs/r9-nix-options-reference.md`, `docs/r9-nixcfg-crate-design.md` | Host option/schema design | Do not confuse r9 host option parity with support for evaluating NixOS guests. |
| `docs/storage-root/` wave documents | Venti index, mkfossil, boot Fossil root, daemon/integration history | Treat as landed foundations, not fresh work packages. The Nix store is a new read-only export profile, not the same thing as a writable persistent root. |
| `docs/r9pkgs/` wave documents | Venti package indexes, generation-local `sw/` trees, rollback | Add a compatibility projection for the NixOS guest store; do not replace the existing `sw/` realization layout. Active handoff snapshots need explicit retention/pinning, not only package GC roots. |
| `.planning/CANONICAL-MESH-RBAC-*.md`, `CANONICAL-EXPORT-REXEC-FULL-PARITY-PLAN.md` | Active canonical RBAC/export work with dirty shared files | Exclusive external owner now. Media consumes stabilized APIs and does not create a second ACL/export model. |
| `docs/proc-migration/` wave documents | Native process-migration implementation history and exclusive ownership | Do not edit from NixOS, Waybridge, storage, or window agents. VM migration has its own real-backend track. |
| `docs/experiments/minimega/` and `docs/minimega-experiments/` | Advanced experiment specifications and evidence ledgers | Use as later cluster references only. Media gets small new gates and a separate ledger; no shared runner/schema rewrites. |
| `docs/r9-gpui-4-chat-r9sl-plan.md` | Older Smithay/vsock guest bridge architecture | Superseded for this program by the current zero-dependency `tools/r9-waybridge`; do not implement both bridge stacks. |
| `nixos/modules/virtualisation/qemu-vm.nix` upstream | Established `/nix/.ro-store`, bind, and writable-overlay model | Reuse semantics, not the QEMU launcher. r9sl needs its own device and boot integration. |
| `docs/storage/fossil-and-venti.md` | Current Fossil/Venti implementation and evidence boundary | Reuse committed snapshots and single-owner topology. Do not add Nix-specific POSIX behavior to core Fossil before trying the immutable sidecar manifest. |
| `docs/r9-network-audio.md` and `audiomux` implementation | PCM timing, jitter, and drift-control algorithms | Reuse queue/timing concepts and real sink work. Do not claim authenticated acoustic multi-room synchronization from simulated sinks. |
| `docs/r9-gpui-2b-vdbar-vdesk-plan.md` | Remote desktop viewport design | Not the per-window mechanism. The media window lease is new work; remote desktop control records are not production remote presentation. |
| `docs/r9-gpui-1-platform-plan.md` and current `r9-gpui` work | Native window/presentation integration | Consume stable interfaces where useful; avoid changing GPUI/Venus architecture for the software-only slice. |
| `docs/r9-m6-gpu-venus-mig-plan.md` Option 2-style damage streaming | Future continuous remote presentation | Share envelope/clock/producer-generation concepts later; no `RemoteAeadDamageStream` success claim in the core. |
| `.planning/ROADMAP.md` and `.planning/REQUIREMENTS.md` | Active milestone and requirement ownership | Leave unchanged until this program is scheduled. Avoid reusing requirement IDs or marking DIST/STOR/GFX/PERM items complete. |
| `.planning/desktop-milestone/RASPI4B-*` | Current physical boot/display orchestration | Separate venue work. Do not block the QEMU media slice or edit its plans without an explicit integration decision. |
| `OUTLINE-V1-SEMANTIC-WORKER.md` | Earlier native Symphonia/FFmpeg session-migration design | Preserve for a possible future lightweight native path. It is not implemented alongside the r9sl program. |

**Dispatch rule for all documents above:** they are **non-dispatchable for this program**. Only assignments derived from `OUTLINE.md` and this register are authorized. Header alignment notes alone do not make an older M./GPUI/VM plan executable.

### M.7 section-level supersession for this program

| M.7 area | Replacement used by media-mobility agents |
|---|---|
| Header “Depends On” M.1–M.6 | V0 contracts; V1 boot; V2 store; V3 playback; V4 window; canonical authenticated transport as V5 entry. Venus/M.6 is not a prerequisite. |
| §1 “Architectural Insight,” including automatic process/device-state, v9fs, and Wayland continuity claims | Explicit real-backend RAM/vCPU/device restoration plus separate V2 store, V3 presentation, V4 window, and V5 P9/display/audio/content reconstruction. No automatic continuity claim. |
| §2 `#V` synthetic file and trait extensions | V5 real `FsVmBackend` stop-and-copy first, then V6 guest-CPU plus VMM/device-write dirty pre-copy. |
| §3 symmetric hypervisor dirty tracking and lazy stage-2 page-in | V6 complete dirty coverage and real destination restoration; guest-CPU dirty bits alone are insufficient for VirtIO-written pages. |
| §4 dual-dirty pre-copy union and freeze ordering in `migd` | V5 paused migration with authenticated transport, then V6 running-source pre-copy and final presentation fence. Unknown outcomes remain paused. |
| §5 `UNSAFE-AUDIT.md` lockstep | V/integration updates only after actual implementation and evidence; no speculative audit claims. |
| §6 TDD implementation sequence and exit gates | Waves in this register: real store, local playback, window, paused migration, then live migration. No inherited M.8 timing or completion claim. |
| §7 files touched summary | Component ownership map in this register, with `vm_dev.rs` exclusively assigned to B-M and production coordination assigned to C. |

## 4. Component ownership map

“Owner” means the only implementation track allowed to edit the listed component during a wave. Other tracks propose changes through the integration owner.

| Component | Owning track | Collision avoided / integration rule |
|---|---|---|
| `sys/src/libstd_r9/examples/r9sl/src/{cli,loader,mem}.rs` and boot code | **B — Boot/VMM** | NixOS guest configuration supplies artifacts; storage/presentation tracks do not alter the boot loop. `vm_dev.rs` is read-only for B. |
| `r9sl/src/vm_dev.rs`, including `FsVmBackend` | **B-M — VM migration** | Exclusive real-backend owner. B consumes its boot contract but cannot edit it concurrently. |
| `r9sl/src/virtio/p9.rs` and new Linux read-only protocol modules | **S — Storage/protocol** | One protocol owner. VMM and Nix tracks consume mount fixtures. |
| `r9sl/src/p9fs.rs` | **S — Storage/protocol** | Keep current host-share behavior distinct from the immutable Nix-store backend. |
| `r9sl/src/{mig,mmio}.rs` and real migration backend | **B-M — VM migration** | Covers `vm_dev.rs`/`FsVmBackend` as above; separate from boot-only changes; integration owner coordinates shared CLI/module edits. |
| `port/src/{devvm,vmm,migration_wire}.rs` and arch VMM code | **B-M — VM migration** | Owner diff review required. No presentation or storage agent edits independently. |
| `tools/r9-waybridge/` | **P — Presentation** | SHM, input, rio mapping, and pool lifetime. No VM migration claims from this track alone. |
| Guest PCM forwarder | **P-A — Audio/timing** | Demo PCM plumbing is separate from future `virtio-snd`. |
| `sys/src/libstd_r9/examples/audiomux/` | **P-A — Audio/timing** | Owns queue/timing/sink integration; Nix service-unit edits belong to N. No authenticated acoustic-sync claim from simulations. |
| `port/src/devaudio.rs` | **Out of core; separately approved audio extension only** | Any new flush/device semantics require a dedicated owner and owner diff review. |
| `port/src/legacy_9p.rs` | **Out of core; existing gateway owner** | Do not enable or expand the global legacy gateway for the Nix store. Linux `.L` stays in the r9sl guest data path. |
| `sys/src/libstd_r9/examples/{migd,migctl,migwork}/` | **Out of core; native process-migration owner** | Native process migration is not VM migration; no media edits from NixOS/storage/presentation tracks. |
| `sys/src/libstd_r9/examples/mediad/` (new coordinator crate) and runtime `/cfg/r9/mobility/journal/` | **C — Mobility coordinator** | Exclusive writable home for the composed transaction and durable journal. C never edits `migd`; V/reference model and other adapters are read-only inputs. |
| `sys/src/libstd_r9/examples/rio/` and mobile window proxy | **P-W — Window mobility** | One owner for window leases/surrogates/input. M.6 and vdesk work must not implement a competing per-window protocol. |
| `sys/src/lib/r9-draw/` | **P-W — Window mobility** | Reuse transport seams; GPUI/Venus changes are outside the vertical slice. |
| `sys/src/lib/r9-gpui/` and `r9-venus` | **Out of core; future M.6 owner** | No software-slice dependency or parallel redesign. |
| `sys/src/libstd_r9/examples/r9-9p/` | **S — Storage/protocol** | Linux `.L` profile is additive and truthful; base 9P behavior remains unchanged. |
| `tools/mkfossil/` and Nix-store packager/manifest | **S-N — Store image** | Symlink/metadata sidecar; no uncoordinated Fossil format migration. |
| `sys/src/libstd_r9/examples/fossilsrv/` | **S-N — Store image/export** | Single Fossil owner, snapshot export, and read-only semantics. |
| `fossil/src/` and `venti/src/` | **Shared library; integration owner only** | Avoid changes in the vertical slice. Any format/API change becomes a separately reviewed dependency. |
| `sys/src/lib/r9-nixcfg/src/schema/mod.rs` and related schema | **N — Configuration** | Currently modified externally: treat as a collision until that work lands. Consume a versioned manifest rather than editing concurrently. |
| `sys/src/libstd_r9/examples/r9-rebuild/src/generation.rs` | **N — Configuration** | One owner for guest launch/storage emission. Coordinate with existing r9sl units rather than replacing them. |
| `nix/modules/r9/desktop-apps.nix` | **N — Configuration** | Extend current r9sl declaration; do not confuse it with full NixOS guest evaluation. |
| `nix/modules/r9-node-options.nix` | **External active work / N after landing** | Currently modified externally. No media edits until integrated. |
| `flake.nix`, `xtask/`, `nix/gates/`, CI workflows | **V — Verification/integration** | One integration owner. Some are externally modified; do not overwrite. |
| `port/src/{mesh,exportfs,aead_loop*}` and certified mesh code | **External active work / integration owner** | Currently modified externally. The media program consumes the resulting canonical authenticated contract. |
| `UNSAFE-AUDIT.md`, architecture/evidence docs | **V — Integration** | Updated after code/evidence changes, not speculatively by each track. |

## 5. Current worktree collision register

The following areas were modified in the inspected worktree. They require an explicit integration check before assigning edits:

- `flake.nix`.
- `nix/modules/r9-node-options.nix` and `nix/modules/r9/security-mesh.nix`.
- `nix/gates/{cpu-session,mesh-*,smoke-r9-auth}*`.
- `port/src/{aead_loop.rs,aead_loop/,exportfs.rs,mesh.rs,mesh/}` and related tests.
- `sys/src/lib/r9-nixcfg/src/{emit.rs,rbac_quota.rs,schema/mod.rs}` and tests.
- `aarch64/src/proc.rs`, `x86_64/src/proc.rs`, and `sys/src/libstd_r9/examples/migctl/examples/mesh_fixture.rs`.
- `gates/mesh/` fixtures/drivers and `docs/mesh/` telemetry/capability documents.
- Architecture process files and mesh fixtures outside this program.

No media-mobility assignment should reset, bulk-format, or assume ownership of those diffs. The integration owner first determines whether the current work has landed and then rebases the relevant track.

## 6. Contract ownership and handoffs

| Contract | Producer → consumers | Required handoff |
|---|---|---|
| Guest generation and store snapshot manifest | **N + S-N → C, B, S, B-M, V** | Versioned artifact with kernel/initramfs/toplevel, closure, `GuestGenerationId`, `StoreSnapshotScore`, retention/pinning policy, and verification fixtures. Wave 1 is the base closure; N finalizes playback only after receiving P-A's versioned PCM-forwarder artifact. |
| Destination replication preflight | **S-N + S → C, B-M, V** | Complete manifest/score/media/sidecar set is readable from destination-controlled or otherwise source-independent storage before commit; active/rollback retention and independent capability custody are proven |
| Canonical authenticated mobility transport | **External SEC-CANON → C, B-M, V** | Named stabilized API/version and capability/CRL checks are an entry gate for V5, not deferred to V6. Guest-local `.L` remains separate. |
| Linux read-only `.L` profile | **S → B, N, V** | Wire golden tests, real Linux mount fixture, symlink-free smoke suite, then full closure suite |
| Wayland SHM and guest↔rio transport | **P → C, B, P-W, V** | V0 selects and freezes the scoped-9P device-share contract and version, including local `SCM_RIGHTS`, pool lifetime, disconnect/reconnect, and golden fixtures. No alternate adapter is chosen mid-wave. |
| PCM forwarder and `PresentationFence` | **P-A → C, N, P-W, B-M, V** | P-A supplies the versioned forwarder artifact before N's final playback closure, plus sequence/generation behavior, queue telemetry, and drain/rollback tests |
| Mobile window lease | **P-W → C, B-M, V** | Prepare/commit/abort API, retained frame, input routing, and rollback matrix |
| Real VM snapshot/restore | **B-M → C, S, P-W, V** | Real `FsVmBackend` restore, device-state contract, destination provisioning and failure taxonomy |
| P9/session reconstruction | **S → C, B-M, V** | Fid/snapshot/path/open-offset records, in-flight request rules, reconnect/replay tests |
| Production mobility coordinator and recovery journal | **C — Coordinator → B-M, P-W, V** | C exclusively implements the composed window→VM transaction, durable state machine, confirmed-abort handling, crash recovery, and independent destination custody. V supplies only the reference model and generated tests. |
| Media gate suite | **V → all** | Named native/hosted/architecture/venue results; no M.7 completion claim |

A contract version may change only after consumer-impact review. A track cannot silently weaken readiness, timestamp, fencing, or evidence semantics to make its own test pass.

## 7. Concurrent execution waves

### Wave 0 — Alignment and harness

Single integration-heavy wave; do not parallelize contract ownership.

- V0-01..05: scope, reference state model, fault taxonomy, venue model, this ownership register, and the frozen scoped-9P `GuestRioTransport` contract.
- Apply alignment notes to the overlapping plans listed above.
- Establish independent source/destination venue fixtures and synthetic media traces.

**Gate:** reference model cannot double-play/double-own; all tracks have named file ownership and input contracts. The scoped-9P `GuestRioTransport` contract is frozen. C owns the future production coordinator; V supplies only its model. The stabilized canonical authenticated mobility-transport API/version required by V5 is identified, or V5 is explicitly marked blocked pending SEC-CANON.

### Wave 1 — Independent foundations

These tasks may run concurrently because their writable components are disjoint:

| Agent/track | Assignment | Waits for |
|---|---|---|
| **N** | NixOS base guest generation and store manifest, excluding P-A's not-yet-produced forwarder | V0 |
| **B** | Real r9sl Linux userspace boot and launch manifest | V0 + N artifacts |
| **S** | Read-only Linux `.L` protocol and `LinuxRoP9Backend` smoke fixture | V0 |
| **S-N** | Fossil store ingestion and sidecar manifest/snapshot publisher | V0 + N closure |
| **P** | Wayland SHM completion and small presenter | V0 |
| **P-W** | Synthetic mobile window lease/surrogate and rollback | V0 |
| **B-M** | Real `FsVmBackend` migration gap analysis and stop-and-copy implementation | V0 + N boot artifacts; independent of full playback |
| **V** | Contract harness, golden traces, fault injection, evidence schema | V0 |

**Gate:** real Linux boot, `.L` smoke mount, SHM presenter, synthetic window move, and real-backend migration smoke each have separate evidence. None implies full playback or migration yet.

### Wave 2 — Local vertical slices

| Agent/track | Assignment | Waits for |
|---|---|---|
| **S + N + B** | Boot NixOS with the real Fossil `/nix/.ro-store`; run executables and `readlink` | B boot + S protocol + S-N snapshot |
| **P + P-A + B** | Guest↔rio software video and PCM forwarder | B boot + P SHM |
| **P-W** | Synthetic retained-frame/input behavior and window failure fixtures only; no real acceptance in this wave | Synthetic lease from Wave 1; real acceptance waits for Wave 3 after P-A's fence |
| **B-M + S** | P9/backend state checkpoint and reconstruction design/implementation | B-M real backend + S backend contract |
| **C** | Production composed-transaction coordinator and durable journal implementation | Reference model, P-W lease, B-M restore, canonical authenticated transport API |
| **V** | Local store/playback/migration fault fixtures and integration reports | Relevant Wave 1 outputs |

**Gate:** real local GStreamer playback from the mounted store and a real-backend paused VM restore are independently green. The core's tmpfs writable state requires no source-hosted persistent block backend; destination replication preflight and canonical transport readiness are demonstrated before V5 can proceed.

### Wave 3 — Option 3 integration

Mostly integration work led by **C**, the exclusive production mobility-coordinator owner; avoid starting unrelated new subsystems.

- V4 real per-window move with retained frame and input, using the B-M pause/P-A presentation-fence primitive delivered before full migration.
- V5 paused whole-VM migration with display, PCM, P9, content, and ownership reconstruction. Canonical authenticated transport and capability/CRL validation are already enabled as an entry requirement.
- Before commit, S-N/S prove that the complete manifest, sidecar metadata, media, plugin closure, and rollback generations are readable from destination-controlled or otherwise source-independent storage, with retention/capability custody transferred.
- Source-independence test stops source r9, VMM/supervisor, and source storage venues.
- C implements rollback/unknown-outcome recovery, confirmed target abort/fence, source-window restoration, and repeated-move tests. P-W and B-M supply adapters but do not own the composed transaction.

**Gate:** exact source-window → destination-window → destination-VM sequence works with real playback and no source dependency. A lost commit response cannot resume the source into possible dual playback.

### Wave 4 — Live migration

- V6 dirty pre-copy, final harvest, guest clock/IRQ/device continuity, reusing the authenticated transport and capability checks already gated at V5.
- Pre-copy starts while the source VM is still running and displaying locally. At output commit, the source reaches its presentation fence; final dirty harvesting and restoration follow. There is no unspecified resume-to-remote-presentation state in the core.
- Dirty coverage unions guest-CPU writes with VMM/device-worker writes. A dedicated fixture dirties a page through a VirtIO backend after an earlier pre-copy round and requires the destination to observe the final bytes.
- Fault/soak matrix and bidirectional migration.
- Performance measurements; no universal pause guarantee.

**Gate:** live pre-copy works repeatedly with store/session continuity, complete guest+device dirty coverage, and deterministic ambiguous-outcome recovery.

### Wave 5 — Expansion and Option 2

Parallel only after the core contracts are stable:

- Shared content/network continuity.
- `virtio-snd` and standard Linux audio.
- Venus/zero-copy and second architecture.
- Physical venues.
- Option 2 remote presentation and seamless VM cutover.

Each has a separate owner and acceptance matrix; none is silently backfilled into the core definition of done.

## 8. Subagent assignment template

Every implementation assignment should include:

```text
Goal and user-visible behavior:
Required inputs and proven contract versions:
Exclusive writable files/modules:
Read-only dependencies and forbidden edits:
External plan/worktree collisions:
Tests and RED pin:
Handoff artifact and consumer:
Native/hosted/architecture/venue evidence:
Rollback and resource-limit behavior:
Integration owner and merge order:
```

An assignment that cannot name its exclusive writable surface belongs in research/design, not concurrent implementation.

## 9. Conflict-resolution policies for shared areas

### VM migration

- **Policy:** one real-backend migration owner; storage and presentation supply reconstruction adapters.
- **Forbidden:** assuming mock `MigrationVm`, queue indices, or M.7 prose establishes real migration.
- **Escalation:** missing IRQ/device/backend semantics blocks V5, not hidden behind a successful RAM copy.

### Rio and remote presentation

- **Policy:** one per-window lease owner for the vertical slice.
- **Forbidden:** using vdesk remote records or M.6 planned damage streaming as proof of per-window handoff.
- **Escalation:** if GPUI/Venus changes are needed, stop and coordinate with M.6 instead of expanding scope inline.

### Storage and Linux `.L`

- **Policy:** one protocol owner and one store-image owner, with a real Linux mount as arbiter.
- **Forbidden:** negotiating `.L` while answering base 9P, treating symlink-free fixtures as a full Nix closure, or following symlinks during lookup.
- **Escalation:** required Fossil format changes return to integration review; sidecar manifest is the default initial route.
- **Dialect boundary:** `.L` is confined to the r9sl guest/shared-memory data path. Cross-node control, checkpoints, capabilities, and presentation use canonical authenticated sessions; do not enable the global legacy gateway for this feature.
- **Layout compatibility:** the NixOS store is a projection beside the existing generation-local `sw/` layout, not a replacement. Handoff/rollback snapshots require explicit retention or lease roots, and writable recovery journals live in a separate writable Fossil location mirrored before activation.

### Nix and NixOS configuration

- **Policy:** upstream Nix evaluates NixOS; r9 consumes a bounded manifest.
- **Forbidden:** expanding the Rust evaluator into a second full Nix implementation as a side effect of media work.
- **Escalation:** current modified schema files require landing/rebase before the configuration track edits them.

### Audio

- **Policy:** custom sequence-numbered PCM demo first; standard audio later.
- **Forbidden:** describing guest PCM forwarding as `virtio-snd`, ALSA, or synchronized multi-room audio.
- **Escalation:** new `#A` or `port/src` semantics require owner diff review and a separate contract.

### Verification

- **Policy:** additive media suite with venue labels.
- **Forbidden:** marking M.7/M.8 or unrelated active requirements complete from media-specific evidence.
- **Escalation:** shared `flake.nix`, `xtask`, and CI changes go through the single integration owner, especially while externally modified.

## 10. Plan-maintenance protocol

When an overlapping plan changes:

1. Record the change and affected contract in this register.
2. Identify whether it is a prerequisite, a competing implementation, or only background.
3. Update ownership and wave dependencies before dispatching more agents.
4. Re-run the affected contract and integration gates.
5. Update truth documents only after the corresponding implementation/evidence exists.

This register is intended to make concurrent execution possible without allowing concurrent architecture drift.

## 11. Wiki and roadmap presentation

- `docs/reference/status-and-roadmap.md` links the proposal separately as **proposed and unscheduled**, not as active baseline work or a numbered integration priority.
- `docs/history/timeline.md` lists it only in **Open and planned work**, not in executed history or an event page.
- `docs/reference/source-map.md` records this directory as retained planning state and identifies `OUTLINE-V1-SEMANTIC-WORKER.md` as superseded background.
- No planning topic page, decision-record entry, GSD phase, requirement allocation, or historical event is created before owner acceptance and actual implementation evidence.
- When implementation begins, update the relevant current topic pages and create the event/history entry from resulting code and verification, not anticipated outcomes.
- `.planning/media-mobility/` must be included in the same publication commit as the navigation links. Wiki links are commit-pinned and otherwise point to nonexistent blobs on GitHub.
