# Development timeline

> **Status:** Historical synthesis with complete, partial, planned, and unmerged work distinguished.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c` and `feat/minimega-experiments` through `84f9b01f`.
> **Scope:** Execution history from planning, summaries, verification ledgers, milestone archives, and Git history. Current behavior belongs to the linked topic pages, not to this chronology.

This timeline orders events by planning/implementation dates and Git topology. **Phase numbers are identifiers, not chronology.** Concurrent tracks appear as branches. Every event page identifies its driving plan, execution, outcome, deviations, evidence boundaries, deferrals, commits when available, and links to current documentation and original records.

## Reading the status labels

| Label | Meaning here |
|---|---|
| **Complete** | The event's stated requirement boundary closed with implementation and event-specific evidence. It does not imply every architecture, venue, or later requirement is complete. |
| **Partial** | Meaningful implementation and/or evidence exists, but requirements, architectures, venues, production activation, or acceptance rows remain open. |
| **Planned** | An approved or proposed design has no implementation evidence yet. |
| **Unmerged** | Work exists on named feature branches but is not integrated in the baseline. It remains partial unless its own ledger says otherwise. |

Host, QEMU, native-`cc`, minimega-functional, benchmark, and physical evidence are not interchangeable. A checked requirement is not proof of a live venue, and a plan is not proof of implementation.

## Foundations and native system

Arrows show the broad execution sequence; parallel native-std, memory, storage, Track P, and self-hosting work overlapped. Click a node for its event page. The table below is the accessible equivalent.

```mermaid
flowchart LR
    V1["Oct 30–Nov 4<br/>v1 boot revival"] --> V2["Nov 4–6<br/>v2 core network"] --> V21["Nov 6–22<br/>v2.1 full system"] --> V3["Nov 22–25<br/>v3.0 foundations"] --> SMP["Nov 25–Dec 1<br/>Early SMP and memory"]
    SMP --> STD["Nov 29–Dec 10<br/>Native std, ELF64, factotum"]
    SMP --> MEM["Dec 1–3<br/>Memory reclaim"]
    SMP --> RETIRE["Dec 1–14<br/>Track P and Harvey retirement"]
    STD --> DIST["Dec 8–13<br/>Distributed mesh"]
    RETIRE --> DIST
    RETIRE --> STOR["Dec 7–18<br/>Storage and persistent root"]
    DIST --> STOR
    MEM --> SELF["Dec 12–20<br/>Native self-hosting"]
    STOR --> SELF
    RETIRE --> AUDIT["Dec 14–15<br/>Post-retirement audit"] --> SELF
    SCALE["Dec 12<br/>SMP scale-out<br/>partial"] -.-> SELF

    click V1 "events/legacy-v1-boot-revival.md" "Legacy v1 event"
    click V2 "events/legacy-v2-core-network.md" "Legacy v2 core event"
    click V21 "events/legacy-v21-system-desktop.md" "Legacy v2.1 system event"
    click V3 "events/v3-foundations.md" "v3.0 foundations event"
    click SMP "events/early-smp-memory.md" "Early SMP and memory event"
    click STD "events/libstd-elf64-factotum.md" "Native std, ELF64 and factotum event"
    click MEM "events/memory-reclaim.md" "Memory reclaim event"
    click DIST "events/distributed-mesh.md" "Distributed mesh event"
    click STOR "events/storage-engine-root.md" "Storage and persistent root event"
    click RETIRE "events/track-p-harvey-retirement.md" "Track P and Harvey retirement event"
    click AUDIT "events/post-retirement-audit.md" "Post-retirement audit event"
    click SELF "events/native-self-hosting.md" "Native self-hosting event"
    click SCALE "events/smp-scale-out.md" "SMP scale-out event"

    class V1,V2,V21,V3,SMP,STD,MEM,RETIRE,AUDIT,SELF complete;
    class DIST,STOR,SCALE partial;
    classDef complete fill:#d8f3dc,stroke:#2c7a4b,color:#17202a;
    classDef partial fill:#fff3cd,stroke:#9a7400,color:#17202a;
```

## Desktop, identity, and protocol resilience

These tracks also overlapped. Declarative desktop work began before native self-hosting completed; modern shell and AEAD resilience followed, with appearance, ornaments, and telemetry on separate evidence paths.

```mermaid
flowchart LR
    SELF["Dec 12–20<br/>Native self-hosting"] --> DESK["Dec 15–21<br/>Declarative desktop"] --> SHELL["Dec 19<br/>Modern shell"] --> AEAD["Dec 23<br/>AEAD resilience"] --> ORN["Dec 23–26<br/>Appearance and ornaments"] --> TEL["Dec 26–27<br/>Mesh telemetry"]
    ID["Dec 15–17<br/>Identity, enrollment,<br/>bounded migration"] --> DESK

    click SELF "events/native-self-hosting.md" "Native self-hosting event"
    click DESK "events/declarative-desktop-launch.md" "Declarative desktop event"
    click SHELL "events/modern-shell-desktop.md" "Modern shell event"
    click AEAD "events/aead-resilience.md" "AEAD resilience event"
    click ORN "events/appearance-ornaments.md" "Appearance and ornaments event"
    click TEL "events/mesh-telemetry.md" "Mesh telemetry event"
    click ID "events/identity-enrollment-migration.md" "Identity and migration event"

    class SELF,SHELL,AEAD complete;
    class DESK,ID,ORN,TEL partial;
    classDef complete fill:#d8f3dc,stroke:#2c7a4b,color:#17202a;
    classDef partial fill:#fff3cd,stroke:#9a7400,color:#17202a;
```

## Current physical and minimega efforts

The physical program has host and QEMU evidence but no completed physical gate. Minimega has native-cc evidence on aarch64 only; its vertical slices and owner gate remain open. Dashed arrows lead to planned work rather than implying completion.

```mermaid
flowchart LR
    PHYS["Dec 23–24<br/>Physical hardware<br/>partial"] --> PWR["PowerVR<br/>planned"]
    MM["Dec 27<br/>Minimega<br/>unmerged, partial"] --> M24["M2.4 and remaining<br/>scenarios<br/>planned"]
    PHYS --> VENUE["Symmetric live venues<br/>planned"]
    MM --> VENUE

    click PHYS "events/physical-hardware.md" "Physical hardware event"
    click MM "events/minimega-experiments.md" "Minimega experiments event"
    click PWR "../orangepi-rv2-powervr/HANDOFF.md" "PowerVR planning handoff"
    click M24 "../minimega-experiments/VERIFICATION.md" "Minimega verification ledger"
    click VENUE "../reference/status-and-roadmap.md" "Current status and roadmap"

    class PHYS,MM partial;
    class PWR,M24,VENUE planned;
    classDef partial fill:#fff3cd,stroke:#9a7400,color:#17202a;
    classDef planned fill:#e5e7eb,stroke:#6b7280,color:#17202a;
```

## Accessible chronological table

| Dates | Event and status | Actual outcome and evidence boundary |
|---|---|---|
| 2026-10-30 → 2026-11-04 | [Legacy v1: boot revival](events/legacy-v1-boot-revival.md) — **Complete** | Reproducible builds, donor toolchain, r9 exec/ABI, and an interactive rc shell. Clean checkouts and hosted CI passed; Harvey still supplied userland. |
| 2026-11-04 → 2026-11-06 | [Legacy v2: userspace and network](events/legacy-v2-core-network.md) — **Complete** | Full-tree core userspace, virtio-net, devip, DHCP/IPv6/AAN and TCP soak. Slirp was not L2 truth; tap verdict moved forward. |
| 2026-11-06 → 2026-11-22 | [Legacy v2.1: full system and parity](events/legacy-v21-system-desktop.md) — **Complete with deferrals** | x86_64 shell, tiers, tap networking, auth, encrypted drawterm/rio, and arm64 parity. Darwin GUI and final full HVF series were deferred. |
| 2026-11-22 → 2026-11-25 | [v3.0: harness and wire foundations](events/v3-foundations.md) — **Complete** | r9-owned gate, design lock, crypto/data structures, and host AEAD. No production two-machine AEAD session yet; plain 9P still booted rio. |
| 2026-11-25 → 2026-12-01 | [Early SMP and memory pools](events/early-smp-memory.md) — **Complete** | Slab FidTable, two-CPU scheduling, demand loading, pools/eviction, SIMD and stress/pressure on both architectures. Scale-out was not claimed. |
| 2026-11-29 → 2026-12-10 | [Native std, ELF64, and factotum](events/libstd-elf64-factotum.md) — **Complete** | Native `libstd_r9`, static ELF64 on both architectures, and Rust factotum with 12/12 checks. Native compilers were still future work. |
| 2026-12-01 → 2026-12-03 | [Memory reclaim](events/memory-reclaim.md) — **Complete** | Clock eviction, compressed swap, kernel pager, and 2 MiB blocks. Swap gates passed; large-page reads were not faster, and disk swap was deferred. |
| 2026-12-01 → 2026-12-14 | [Track P and Harvey retirement](events/track-p-harvey-retirement.md) — **Complete in-repo** | Native image surface and bootstrap supply, zero staged `HARVEY_REMAINING`, and Harvey-free gates. External GitHub archival remains. |
| 2026-12-07 → 2026-12-18 | [Storage engines and persistent root](events/storage-engine-root.md) — **Partial** | Virtio-blk, Venti/Fossil, disk index, and two-boot persistent root on aarch64. Very-large-store and permission suites remain open. |
| 2026-12-08 → 2026-12-13 | [Distributed mesh](events/distributed-mesh.md) — **Partial** | Authenticated mount/exec, leases, unions, discovery, and sealed demand paging. `DIST-15` and routed/physical evidence remain open. |
| 2026-12-12 → 2026-12-20 | [Native self-hosting](events/native-self-hosting.md) — **Complete on aarch64** | Native rustc/lld/Clang, r9-builds-r9 twice, and Stage-1/Stage-2 rustc producing identical `rhello` binaries twice. x86_64 has ELF/parity evidence, not every symmetric live run. |
| 2026-12-12 | [SMP scale-out](events/smp-scale-out.md) — **Partial** | Real per-CPU accounting and 4/8-CPU evidence on aarch64; clean x86_64 stress at 1/2/4 CPUs. Eight-way stall and full HVF series remain open. |
| 2026-12-14 → 2026-12-15 | [Post-retirement audit](events/post-retirement-audit.md) — **Complete** | Correctness/pruning/comment cleanup and truth-source sync. Residual ledger entries and x86_64 venue limits remain visible. |
| 2026-12-15 → 2026-12-17 | [Identity, enrollment, and migration](events/identity-enrollment-migration.md) — **Partial** | Offline enrollment, certified sessions, SID/persistent views, and narrow ARM64 `migsum` handoff. Production activation and general-process migration remain open. |
| 2026-12-15 → 2026-12-21 | [Declarative desktop and launch base](events/declarative-desktop-launch.md) — **Partial** | `r9-rebuild`, `r9Image`, `r9-vm`, package store, and two-architecture desktop convergence. Not every gate family or Contract 6 row closed. |
| 2026-12-19 | [Modern shell and Starship](events/modern-shell-desktop.md) — **Complete** | True color/Nerd Fonts, raw rc editor/history/completion, native Starship daemon, and package/Nix/rebuild parity. Not full upstream Starship coverage. |
| 2026-12-23 | [AEAD resilience](events/aead-resilience.md) — **Complete with venue limits** | All ten requirements integrated with default/scalar host gates and owner-approved main landing. Features default-off; q35, multi-node, NVMe, and physical venues remain. |
| 2026-12-23 → 2026-12-26 | [Appearance and ornaments](events/appearance-ornaments.md) — **Partial** | Full-scene rendering, rounded appearance with three x86_64 live passes, and host-complete living ornaments. Symmetric ornament QEMU and physical display remain open. |
| 2026-12-23 → 2026-12-24 | [Physical hardware](events/physical-hardware.md) — **Partial** | Default-off accelerator cores, RV2 platform/images, and native-inference N0. No physical Orange Pi acceptance; PowerVR is planning only. |
| 2026-12-26 → 2026-12-27 | [Mesh telemetry](events/mesh-telemetry.md) — **Partial** | R9MS/RBAC/meshviz host program, aarch64 telemetry and rebind gates twice, and 1000-probe soak twice. x86_64/fleet/physical gates remain open. |
| 2026-12-27 | [Minimega experiments](events/minimega-experiments.md) — **Unmerged, partial** | M1 and native-cc twice on aarch64. x86_64 native-cc blocked; pair-share/relay-flood not green; M2.4 and M3–M6 not started. |

## Open and planned work

This table is deliberately separate from executed events. It records work that must not be inferred from the existence of a plan or a partially related implementation.

| Work | Status and evidence boundary | Current references |
|---|---|---|
| Symmetric x86_64 live gates | **Planned/venue-pending.** Native self-hosting is complete on aarch64, but not every x86_64 native build, desktop, ornament, telemetry, or AEAD scenario has a recorded x86_64-linux run. | [Self-hosting](../development/self-hosting.md), [Testing and CI](../development/testing-and-ci.md), [Current status](../reference/status-and-roadmap.md) |
| SMP scale-out closure | **Partial.** Accounting exists; eight-way stall and full HVF series remain. `SMP-05/06/10/14` are pending. | [Scale-out event](events/smp-scale-out.md), [Kernel and memory](../architecture/kernel-and-memory.md) |
| `DIST-15` and permission suites | **Partial/planned.** `DIST-15` remains pending; `PERM-01..05` are pending. Storage and mesh implementation does not close the permission matrix. | [Distributed mesh event](events/distributed-mesh.md), [Minimega catalog](../experiments/minimega/README.md) |
| Very-large-store gate | **Planned/manual venue.** `STOR-09/11/12` require a real capable filesystem and the exact unweakened read-back. | [Storage event](events/storage-engine-root.md), [Fossil and Venti](../storage/fossil-and-venti.md) |
| GFX-05 reconciliation | **Evidence conflict to preserve.** The 14-02 summary records the triangle on both architectures; the broad requirement checkbox still says pending. Post-S-C x86_64 re-verification and some desktop legs remain open. | [Declarative desktop event](events/declarative-desktop-launch.md), [14-02 summary](../../.planning/phases/14-guide-phase-7-graphics/14-02-SUMMARY.md) |
| External Harvey archive | **Planned owner action.** In-repo retirement is complete; only the external read-only archive remains. | [Retirement event](events/track-p-harvey-retirement.md), [Current status](../reference/status-and-roadmap.md) |
| Datacenter discovery, general binary producers, Telescope | **Planned.** `SITE-01`, `OBIN-01`, and `TELE-01` are pending. Earlier discovery and P3-specific OBIN work do not close the general requirements. | [Current status](../reference/status-and-roadmap.md), [Discovery and enrollment](../mesh/discovery-and-enrollment.md) |
| Production identity activation and general migration | **Partial/planned.** Isolated certified guests passed; production custody and general-process restore are not complete. | [Identity event](events/identity-enrollment-migration.md), [Live process migration](../architecture/live-process-migration.md) |
| Orange Pi physical gates and native inference | **Partial.** Host cores and QEMU controls exist; physical display, NPU, installer apply, and native inference remain. | [Physical hardware event](events/physical-hardware.md), [Hardware platforms](../architecture/hardware.md) |
| PowerVR BXE-2-32 | **Planned only.** No firmware execution, native shader, GPUI pipeline, or physical acceptance. | [PowerVR handoff](../orangepi-rv2-powervr/HANDOFF.md) |
| Ornament symmetric QEMU and physical display | **Partial/planned.** Host implementation is complete; G10 QEMU and all physical gates remain. | [Appearance event](events/appearance-ornaments.md), [Ornament verification](../rio-living-window-ornaments/VERIFICATION.md) |
| Minimega M2.4 and remaining scenarios | **Partial/planned.** Native-cc is green on aarch64 only; pair-share and relay-flood need fresh green runs, x86_64 needs a native venue, and M3–M6 have not started. | [Minimega event](events/minimega-experiments.md), [Branch verification ledger](https://github.com/requaos/r9/blob/feat/minimega-experiments/docs/minimega-experiments/VERIFICATION.md) |
| AEAD live venues and P6B | **Partial/planned.** q35, multi-QEMU checkpoint, two-node forwarding, firmware topology, and NVMe power-cut evidence remain. P6B needs a separately locked manifest specification. | [AEAD event](events/aead-resilience.md), [Resilience plan](../9p2000-aead-improvements-implementation-plan.md) |

## Evidence and navigation

- [Current status and roadmap](../reference/status-and-roadmap.md)
- [Decision record](../reference/decisions.md)
- [Documentation source map](../reference/source-map.md)
- [Documentation guide](../development/documentation.md)
- [Current requirements ledger](../../.planning/REQUIREMENTS.md)
- [Current roadmap archive, including stale SELF rows](../../.planning/ROADMAP.md)
- [Milestone archive](../../.planning/MILESTONES.md)
- [Legacy milestone archive](../../.planning/legacy/MILESTONES.md)

The requirements ledger supersedes the stale roadmap for **SELF-01 through SELF-06**: all six are complete, with native aarch64 r9-builds-r9 and Stage-1/Stage-2 rustc producing identical `rhello` binaries each green twice. It does not supersede the need for symmetric x86_64 live evidence or other venue-specific work.
