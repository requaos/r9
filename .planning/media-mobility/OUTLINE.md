# NixOS/r9sl Media and Rio Window Mobility — Program Outline

> **Status:** Proposed, unscheduled program outline. This does not change active milestone state or GSD phase numbering.
>
> **Current direction:** NixOS Linux guests under r9sl, GStreamer/Wayland playback, per-window output handoff, paused whole-VM migration, then live pre-copy VM migration.
>
> **Supersedes:** the previous semantic FFmpeg/Symphonia worker-reconstruction path, retained for future reference in `OUTLINE-V1-SEMANTIC-WORKER.md`.
>
> **Coordination:** read `DEPENDENCIES.md` for overlapping plans, component ownership, concurrent execution waves, and current-worktree collision risks.
>
> **Source assessment:** current source and planning documents checked 2026-12-29. No builds or tests were run for this outline.

## 1. Priority goal

Starting on a source computer:

1. A declaratively generated NixOS guest plays an H.264/AAC file through GStreamer.
2. Its video appears in a native rio window through `r9-waybridge` software shared-memory buffers; PCM reaches r9 `#A` through an explicit guest-forwarder.
3. The output window moves to a second computer's rio session and displays a retained last Wayland frame.
4. The whole Linux VM is quiesced and migrated while the NixOS application, GStreamer pipeline, and `r9-waybridge` state remain inside it.
5. Display, audio, and Fossil/Venti store sessions are rebound on the destination and the same Linux playback state resumes.
6. The source r9 node and all source-side dependencies can stop without disrupting the destination.

The core state sequence is:

| State | NixOS VM | Rio window/output |
|---|---|---|
| A | Source computer | Source computer |
| B | Source computer, quiesced at a presentation fence | Destination computer, retained frame |
| C | Destination computer | Destination computer |

The stable public identities are a **media session and logical window**, not a rio-local `WinId`, VMM PID, Wayland object ID, or GPU resource ID. Whole-VM migration preserves the Linux process internally; it does not make host VMM identity or rio window identity automatically portable.

## 2. Priority list

1. **NixOS/r9sl alignment and a real Linux userspace boot.**
2. **A genuine read-only Linux 9P2000.L backend and Fossil/Venti-backed `/nix/store`.**
3. **Software Wayland video and explicitly guest-forwarded PCM audio, then real GStreamer playback.**
4. **Per-window output mobility with a retained frame and recoverable window transaction.**
5. **Paused whole-VM migration with real-backend state restoration and external-session reconstruction.**
6. **Live iterative pre-copy migration with authenticated transport and independent destination recovery.**
7. **Expanded architecture, storage/network continuity, physical venues, and optional acceleration.**
8. **Future Option 2:** continuous remote presentation while the VM remains on the source, followed by VM cutover.

The first five priorities are the vertical product slice. Live pre-copy is not treated as a small automatic consequence of paused migration.

## 3. Scope boundaries

### In the core vertical slice

- NixOS configurations built through upstream Nix/`nixosSystem`.
- r9's declarative system consuming a versioned guest/device/storage manifest.
- One owner-selected architecture initially; parity is an explicit later gate.
- One vCPU initially.
- An unmodified Linux kernel and NixOS userspace.
- GStreamer with a small `appsink`-style Wayland presenter producing ARGB/XRGB.
- `r9-waybridge` inside the guest where practical, with `SCM_RIGHTS` and pool lifetime handling completed.
- Software `wl_shm`; no Venus requirement.
- A bounded read-only Linux 9P2000.L profile at r9sl's existing `P9Backend` seam.
- A single Fossil owner exporting committed snapshots backed by Venti.
- A versioned Nix-store sidecar manifest for symlinks, file types, modes, and other Linux metadata.
- `/nix/.ro-store` mounted from Fossil, with `/nix/store` bound to it.
- Test media included in the same Nix store generation to prove real content access.
- Sequence-numbered PCM forwarded from a small GStreamer audio sink to r9 `#A`; this is explicitly demo plumbing, not transparent ALSA/PipeWire audio.
- Immutable content/version identifiers, venue/failure-domain declarations, presentation fencing, durable handoff journals, and ambiguous-outcome recovery.
- Per-window mobility before VM migration.
- Real-backend paused migration before live pre-copy.

### Explicitly not prerequisites

- Venus, DMA-BUF, guest GPU acceleration, or M.6 completion.
- Guest networking or network-hosted media.
- Writable shared Nix store or shared SQLite Nix database.
- Full `virtio-snd`, ALSA, PipeWire, or transparent Linux audio.
- Native FFmpeg/GStreamer ports to r9.
- Native Symphonia or the earlier FFmpeg/NUT worker protocol.
- Full Linux desktop environments.
- DLNA, UPnP, Cast, AirPlay, or Jellyfin support.
- Physical Raspberry Pi acceptance.
- Transparent migration of arbitrary native processes outside the VM model.

### Later work

- `virtio-snd` and standard Linux audio infrastructure.
- Shared/network content continuity and migration-safe network identity.
- Venus and zero-copy guest/host presentation.
- Second-architecture and physical-hardware evidence.
- Option 2 continuous remote presentation.
- Writable-store promotion into new Fossil generations.

## 4. Declarative NixOS and r9 configuration model

### 4.1 Two complementary evaluators

- **Upstream Nix/`nixosSystem`** evaluates the full NixOS guest, builds its closure, and produces kernel, initramfs, toplevel, playback services, and store metadata.
- **r9's configuration system** declares node placement, r9sl device shape, Fossil snapshot selection, renderer/audio exposure, migration policy, and service supervision.

`r9-nixcfg` is not expected to evaluate arbitrary full NixOS modules. It consumes the resulting bounded manifest.

Conceptually, an r9 declaration names:

- guest architecture and NixOS modules;
- `GuestGenerationId`;
- kernel/initramfs artifacts;
- memory/vCPU/device policy;
- `StoreSnapshotScore` and mount tag;
- read-only store and media policy;
- renderer/audio endpoint policy;
- migration target and failure-domain requirements.

### 4.2 Store layout

Follow the established NixOS VM model:

```text
/nix/.ro-store   read-only Fossil/Venti-backed 9P mount
/nix/store       bind mount of the lower store
```

The core has no source-hosted persistent writable volume. Its root writable state, `/nix/var`, `/tmp`, Nix daemon state, and any OverlayFS upper are **tmpfs inside guest RAM**, so they migrate with the VM memory snapshot. A shared SQLite Nix database on 9P is not part of the design.

If a later generation needs a writable store overlay or persistent local state, it uses:

```text
/nix/.ro-store   immutable Fossil lower
/nix/.rw-store   guest-local writable upper
/nix/store       OverlayFS
```

The initial upper remains tmpfs. A future virtio-blk-backed upper requires a separate block-state transfer/rebinding contract with quiescence, flush completion, in-flight I/O disposition, destination-independent backing, and restoration tests; it is not silently introduced into V5.

### 4.3 Store manifest

Each store generation includes a versioned manifest containing at least:

- `GuestGenerationId` and `StoreSnapshotScore`.
- Store-relative path and entry kind: file, directory, or symlink.
- Content score and logical size.
- Executable/mode bits and real timestamps.
- Symlink targets, resolved without following the link during lookup/getattr.
- Optional stable inode/link identity where required.

This avoids an immediate Fossil `R9DIR1` format migration. Ordinary bytes remain Venti-addressed.

### 4.4 Compatibility and retention

The NixOS store is a projection beside r9's existing generation-local `sw/` realization layout, not a replacement for it. Active handoff checkpoints, retained rollback generations, and destination-accessible store replicas have explicit Venti retention/lease roots; package-generation GC roots alone do not pin a media handoff.

Writable recovery journals live in a separate writable Fossil location with the durability contract from §5.3 and are mirrored before dependent activation. The read-only store snapshot is never treated as the journal's writable home.

Linux `.L` is confined to the r9sl guest/shared-memory data path. Cross-node control, checkpoints, capabilities, and presentation use canonical authenticated sessions; the global legacy gateway is not enabled merely to provide the store.

## 5. Shared mobility invariants

### 5.1 Identities and venues

Every handoff carries:

- `MediaSessionId`, `WindowLeaseId`, `HandoffId`.
- `GuestGenerationId`, `StoreSnapshotScore`, `VmSnapshotId`.
- `ProducerGeneration` and `SessionOwnerGeneration`.
- Immutable content/media version where content is outside the guest image.
- Worker/VMM, supervisor, content, renderer, audio, and control venue/failure-domain bindings.

Same-host tests prove function only. Source-independence acceptance stops the source r9 node, source VMM/supervisor, and every content/storage dependency hosted on the source laptop.

### 5.2 Presentation fence

A producer pause is not a presentation checkpoint. Before final VM quiescence, r9 establishes a `PresentationFence` covering:

- the last Wayland buffer retained for the destination;
- presented audio/video timestamps and deliberate A/V offset;
- guest PCM forwarder sequence and generation;
- renderer/`audiomux` queues and `#A` buffered-frame/device-cursor telemetry;
- queued frames/samples that must be drained or fenced by generation.

The initial implementation drains accepted PCM within an explicit bound and records the actual presented position. Any future flush/discard device extension is separately scoped and owner-approved. Rollback uses a fresh queue generation so already presented samples cannot play twice.

### 5.3 Durable fencing and ambiguous outcomes

- The source durably fences new control writes and mirrors that record before the target can activate.
- Target commit records are durable before acknowledgment.
- A lost commit response after arming leaves the source paused/fenced. Timeouts never prove that the target aborted.
- Source resume requires confirmed target abort/fence or deterministic journal recovery.
- `SessionOwnerCommitted` leaves the complete checkpoint, required capabilities, lease generations, and recovery journal on the destination.
- No node elects itself from incomplete state. A partition can leave playback paused, but cannot produce two active owners.

### 5.4 Store/session continuity

Identical snapshot paths do not prove continuity. The migration contract must preserve or reconstruct:

- P9 backend and fid state, including fid→snapshot/path/open-file mappings;
- open-file offsets and shared-offset semantics;
- stable directory iteration/cookies;
- in-flight request disposition and retry behavior;
- lazy GStreamer plugin loading and `readlink` behavior;
- display/audio sessions and their producer generations;
- independent destination store access after source loss, including content replicas, capability issuance, and retention of the active/rollback snapshots;
- a pre-commit replication preflight proving that the complete manifest, sidecar metadata, media, and full plugin closure are readable from destination-controlled or otherwise source-independent storage. Scores are enumerated from the manifest rather than guessed from currently loaded plugins.

### 5.5 Option 2 groundwork without Option 2 claims

The core contracts support a future remote producer:

- location-neutral `PresentationMode` and renderer endpoint descriptions;
- serialized loopback frame/damage envelopes carrying session, window, producer generation, sequence, format, dimensions, and PTS;
- retained-frame and producer-switch-by-generation support;
- bounded credit/queue semantics and overload policy;
- renderer/timeline abstraction rather than a shared-monotonic-clock assumption;
- bandwidth, queue, presentation, and handoff measurements.

Remote streaming returns an explicit unsupported error until the future Option 2 group implements it.

## 6. Dependency graph

```text
V0 Alignment and feasibility contracts
 │
 ├──────────────────────────────┬──────────────────────────────┐
 ▼                              ▼                              ▼
V1 NixOS guest + r9sl boot   V2 Linux 9P.L + store         V3 Wayland/PCM primitives
 │                              │                              │
 ├──────────────┬───────────────┘                              │
 │              │                                              │
 ▼              ▼                                              ▼
V2b Real store playback                               V3b Local GStreamer playback
 │                                                              │
 └──────────────────────────────┬───────────────────────────────┘
                                ▼
                     V4 Per-window output mobility
                                │
                                ▼
                     V5 Paused whole-VM handoff
                                │
                                ▼
                     V6 Live pre-copy migration
                                │
                                ▼
                     V7 Expanded evidence/deployment
                                │
                                ▼
                     V8 Future Option 2
```

V2 and V3 are independent after V0. V4 can develop against synthetic windows in parallel with V2/V3, but its real-media acceptance waits for local playback. V5 additionally requires the real migration-backend work described below; it must not begin from the assumption that the existing mock coordinator is sufficient.

## 7. Planning groups

### V0 — Alignment, contracts, and feasibility harness

**Purpose:** Freeze the NixOS/r9sl scope, coordinate overlapping plans, and establish executable reference models and test venues.

**Depends on:** Owner acceptance of this outline and the ownership register.

**Candidate plans:**

1. **V0-01 Scope and interface contracts:** guest/store/window/session identifiers, handoff state machine, venue bindings, error taxonomy, and compatibility boundaries.
2. **V0-02 Reference state model:** durable fencing, ambiguous commit/abort outcomes, recovery journal, and generated double-owner/double-playback checks.
3. **V0-03 Test topology and fixtures:** independent source/destination venues, synthetic Wayland buffers, PCM sequences, long playback traces, and fault injection.
4. **V0-04 Cross-plan alignment:** apply the ownership register to M.6/M.7/M.8, VM subsystem, Nix configuration, storage, and verification planning; mark older plans non-dispatchable and assign the production coordinator to C.
5. **V0-05 Guest↔rio transport contract:** select and freeze the scoped-9P device-share path and version, including local `SCM_RIGHTS`, pool lifetime, draw/wsys/input, disconnect/reconnect, and golden fixtures. No alternate adapter is chosen during implementation waves.

**Exit evidence:** contracts and reference model pass generated transition tests; the harness records every dependency's venue; the transport and its golden fixtures are frozen; C is the only production coordinator owner; and the canonical authenticated mobility-transport API/version required for V5 is either identified as stable or V5 is explicitly marked blocked. No real coordinator claim is made from the model alone.

---

### V1 — Declarative NixOS guest and real r9sl userspace boot

**Purpose:** Boot a reproducible NixOS guest under the real r9sl backend.

**Depends on:** V0.

**Candidate plans:**

1. **V1-01 NixOS base guest generation:** `nixosSystem`, base closure and forwarder interface, kernel/initramfs, r9-waybridge package, and immutable test clip. P-A's versioned PCM-forwarder artifact is produced before the final playback closure is assembled in V3.
2. **V1-02 r9sl boot closure:** real `#V` memory/vCPU/exit path, serial console, bounded device plan, and recorded Linux userspace evidence.
3. **V1-03 Declarative launch manifest:** r9-nixcfg/r9-rebuild integration without requiring full NixOS evaluation by the Rust subset evaluator.

**Exit evidence:** the generated NixOS guest reaches userspace on the real r9sl backend with console access and reproducible artifacts; no mock-only result is counted.

---

### V2 — Linux 9P2000.L and the Fossil/Venti Nix store

**Purpose:** Boot and run the playback closure from a real Fossil snapshot rather than a hidden local package copy.

**Depends on:** V0 for contracts; V1 for full guest integration.

**Candidate plans:**

1. **V2-01 Read-only Linux protocol profile:** truthful version negotiation, attach/walk/clunk, `lopen`, `getattr`, `readdir`, offset `read`, `statfs`, and numeric `Rlerror`.
2. **V2-02 Store image and sidecar manifest:** closure ingestion, symlink targets, real modes/timestamps, immutable scores, read-only Fossil snapshot publication, and explicit handoff/rollback retention roots.
3. **V2-03 `LinuxRoP9Backend`:** symlink-free smoke fixture first, then `readlink`, stable open fid/directory state, and full Nix closure behavior.
4. **V2-04 Store boot and verification:** `/nix/.ro-store` and `/nix/store`, executables, lazy plugins, offset reads, and store-hosted test media.

**Exit evidence:** Linux mounts the Fossil snapshot with `9P2000.L`; executable files and `readlink` work; GStreamer loads plugins from the mounted closure; no fallback playback closure is embedded in initramfs. A symlink-free fixture is labeled smoke evidence, not a complete Nix store.

---

### V3 — Software Wayland, guest PCM, and local GStreamer playback

**Purpose:** Produce a real local video+audio rio playback window without Venus or guest networking.

**Depends on:** V0 for primitives; V1 for guest integration; V2 for running the closure from the store.

**Candidate plans:**

1. **V3-01 Wayland SHM completion:** `SCM_RIGHTS`, pool mapping/lifetime, ARGB/XRGB upload, and `appsink`-style presenter.
2. **V3-02 Scoped-9P guest↔rio transport:** implement the V0-selected device-share contract with bidirectional draw/wsys/input/disconnect/reconnect semantics and its versioned fixtures.
3. **V3-03 PCM forwarder artifact and presentation fence:** P-A supplies the versioned forwarder artifact, N finalizes the playback closure with it, and audio gains sequence/generation tags, `#A` output, queue/device telemetry, and drain/rollback behavior.
4. **V3-04 GStreamer local playback:** H.264/AAC, pause/seek/resume, A/V sync, and real local rio evidence.

**Exit evidence:** a NixOS GStreamer pipeline plays the store-hosted clip into a native rio window with audible PCM and responsive input. The PCM path is labeled custom guest forwarding, not `virtio-snd` or generic Linux audio.

---

### V4 — Per-window output mobility

**Purpose:** Move the visible output before moving the VM, retaining the last Wayland frame and a recoverable window lease.

**Depends on:** V0 for synthetic work; V3 for real playback; the smaller B-M VM-quiescence and P-A presentation-fence primitives for real acceptance. Full V5 migration is not a prerequisite.

**Candidate plans:**

1. **V4-01 Window lease and surrogate:** global identity, destination rio allocation, geometry/focus/fullscreen policy, and retained frame.
2. **V4-02 Input and presentation ownership:** mouse/keyboard/resize/snarf routing, blocked-reader draining, and stale-input fencing.
3. **V4-03 Window transaction and recovery:** C implements prepare/commit/abort using B-M quiescence and the P-A presentation fence, source restoration after confirmed abort, crash cleanup, and repeated moves.

**Exit evidence:** the destination rio displays the exact retained buffer and accepts routed input while the VM remains allocated but paused on the source. No continued remote animation or general remote-rio claim is made.

---

### V5 — Paused whole-VM migration and external-session reconstruction

**Purpose:** Move the actual Linux playback environment after the output window has moved.

**Depends on:** V1 + V2 + V3 + V4, the real migration-backend track, and a stabilized canonical authenticated mobility-transport API/version with capability/CRL validation. If that transport is not ready, V5 is blocked; it is not deferred to V6.

**Candidate plans:**

1. **V5-01 Authenticated migration entry gate:** enable and validate the canonical mobility transport, capability/CRL checks, snapshot authentication, rollback/scrubbing, and the named stabilized contract version.
2. **V5-02 Real-backend stop-and-copy:** B-M exclusively owns `vm_dev.rs`/`FsVmBackend`, destination provisioning, RAM/vCPU/IRQ/timer state, queue/device-worker quiescence, and real restoration.
3. **V5-03 Destination replication preflight:** prove the complete manifest and every required score/metadata/media/plugin/rollback object is readable from source-independent destination storage before commit.
4. **V5-04 Device/session reconstruction:** P9 backend/fids, Wayland/PCM endpoints, content capabilities, open offsets, in-flight I/O disposition, stale-session fencing, and tmpfs-writable-state continuity. No source-hosted persistent writable volume is required.
5. **V5-05 Presentation and ownership cutover:** C implements destination window reattach, fresh audio queue generation, owner commit, source retirement, confirmed-abort recovery, and unknown-outcome pausing.
6. **V5-06 Source-independence acceptance:** stop the source r9 node, VMM/supervisor, and source storage dependencies while destination playback and independent recovery continue.

**Exit evidence:** the same NixOS application and GStreamer state resume on the destination without a new media session or seek. No new Wayland client session, duplicate PCM, stale frame, backward media clock, or source dependency remains.

---

### V6 — Live iterative pre-copy migration

**Purpose:** Replace the coarse stop-and-copy migration with real pre-copy while preserving the same presentation and ownership contracts.

**Depends on:** V5.

**Candidate plans:**

1. **V6-01 Running-source pre-copy:** begin iterative pre-copy while the source VM is still running and displaying locally, before window preparation. At output commit, reach the presentation fence, then perform final dirty harvest/restoration. The core has no ambiguous resume-to-remote-presentation state.
2. **V6-02 Complete dirty coverage:** union hardware guest-CPU dirty tracking with VMM/device-worker write logging/dirty harvesting, bounded rounds, convergence/stall policy, and content-addressed dedup opportunities. Device workers are quiesced for the final fence.
3. **V6-03 Clock/IRQ/device continuity:** vCPU quiescence, monotonic guest time, IRQ state, VirtIO workers, destination resume, and the authenticated transport/capability checks already gated at V5.
4. **V6-04 Fault and soak matrix:** lost commit responses, source/target loss, repeated bidirectional migration, long playback, and resource trends. A dedicated fixture has a VirtIO backend dirty a page after an earlier pre-copy round and requires the destination to observe the final bytes.

**Exit evidence:** pre-copy runs before final output quiescence, the final VM state converges on the destination with both guest-CPU and VMM/device writes covered, and repeated migrations preserve playback, store access, clocks, and single ownership. No unmeasured pause-time guarantee is made.

---

### V7 — Expanded deployment and optional acceleration

**Purpose:** Broaden the proven slice without confusing those additions with initial feasibility.

**Candidate plans:**

1. **V7-01 Shared content and network continuity:** live storage leases, migration-safe network identity, and connection disposition.
2. **V7-02 Standard audio:** `virtio-snd`, Linux ALSA/PipeWire/GStreamer integration, and its migration state model.
3. **V7-03 Venus/zero-copy and second architecture:** real guest buffer transport, GPU state, and independent architecture evidence.
4. **V7-04 Physical venues and product hardening:** named hardware, thermal/performance/resource measurements, and long-run UAT.
5. **V7-05 Optional persistent guest volumes:** if virtio-blk-backed writable state is introduced, add block-content/backend-state transfer, quiescence, flush/in-flight completion, destination-independent backing, and restoration tests before relying on it.

**Exit evidence:** each addition has its own live matrix; Venus is not inferred from `NullForwarder`, and physical results are not inferred from QEMU.

---

### V8 — Future Option 2: continuous remote presentation

**Purpose:** Keep playback visible while the source VM continues producing, then cut over to the restored VM.

**Depends on:** V4 + V5 + V6; V7 only if a selected implementation requires its clock/GPU work.

**Candidate plans:**

1. **V8-01 Remote frame/damage transport:** authenticated credit-based delivery, quality negotiation, keyframe recovery, and bandwidth policy.
2. **V8-02 Network presentation timeline:** clock synchronization, latency/jitter budgets, and audio/video drift control.
3. **V8-03 Seamless VM cutover:** remote source presentation continues during pre-copy and resumes locally after VM restoration.
4. **V8-04 Performance tiers:** full-quality wired, reduced-resolution/frame-rate handoff, overload behavior, and measured 1080p/4K limits.

The core program is complete without V8.

## 8. Concurrent execution summary

`DEPENDENCIES.md` is the authoritative detailed ownership map. The intended concurrency is:

- **Track B — Boot/VMM:** V1 boot work; `vm_dev.rs` is read-only for B.
- **Track B-M — VM migration:** real `FsVmBackend`, stop-and-copy, dirty pre-copy, and migration-device state; exclusively owns `vm_dev.rs`.
- **Track S — Storage/protocol:** V2, Nix-store manifest, destination replication preflight, and P9 session reconstruction.
- **Track P/P-A — Presentation/audio:** V3 Wayland/PCM and presentation-fence primitives.
- **Track P-W — Window mobility:** V4 surrogate/input adapter; not the composed transaction owner.
- **Track C — Mobility coordinator:** the only production owner of the composed window→VM state machine and durable recovery journal, with exclusive writes to the new `sys/src/libstd_r9/examples/mediad/` crate and runtime `/cfg/r9/mobility/journal/`.
- **Track N — NixOS/configuration:** guest generation and host launch/storage manifests.
- **Track V — Verification/integration:** reference model, fixtures, fault injection, and evidence assembly; V never implements the production coordinator.

Rules:

- Track ownership includes files and interfaces, not merely topics.
- Shared files such as `r9sl/src/mig.rs`, `r9sl/src/virtio/p9.rs`, `r9-nixcfg/src/schema/mod.rs`, `r9-rebuild/src/generation.rs`, `rio` window code, and `port/src/{devvm,vmm,migration_wire}.rs` have exactly one assigned implementation owner at a time.
- Other tracks integrate through versioned contracts and tests rather than editing those files concurrently.
- `flake.nix`, `xtask`, shared manifests, and CI wiring are integration-owner changes, not free-for-all edits.
- Current modified worktree files are treated as active external work and are not overwritten for this program.
- Every wave has an integration gate before dependent work claims its outputs.

## 9. Program acceptance matrix

| Acceptance | Required evidence |
|---|---|
| Declarative NixOS | Same guest/store generation builds and launches reproducibly |
| Real Linux boot | NixOS userspace on real r9sl, not mock-only |
| Real store | Linux 9P2000.L mount from Fossil snapshot; symlinks, modes, offsets, lazy plugins |
| Local playback | GStreamer video + PCM in native rio using software SHM |
| Window first | Destination rio owns retained frame and input while source VM remains paused |
| Paused VM migration | Authenticated real-backend restore, complete destination replica preflight, device/P9/audio/session reconstruction, no new media session |
| Live migration | Guest-CPU plus VMM/device-write dirty pre-copy and final state continuity with authenticated transport |
| Store continuity | Same snapshot score, open offsets, `readlink`, plugin loads, no `EIO`/`ESTALE` |
| Ambiguity safety | Lost commit response never resumes source into possible dual playback |
| Source independence | Complete destination replica/capability/journal custody proven; source r9, VMM/supervisor, and source storage venues all stop; tmpfs writable state requires no block backend |
| Option 2 readiness | Loopback contracts and producer/clock/queue seams tested; remote mode still explicitly unsupported |
| Truthful scope | No Venus, ALSA, `virtio-snd`, network, second-architecture, or physical claim without its own evidence |

## 10. Definition of done for the core program

The core program is done when:

- A declaratively built NixOS guest plays real video/audio from a Fossil/Venti-backed store in a native rio window.
- The output window moves first with an exact retained frame and working input.
- The same Linux VM and playback state then resume on the destination through real-backend paused migration and, subsequently, live pre-copy migration.
- Store, P9, display, PCM, capabilities, and recovery state are reconstructed or handed off without source dependence.
- Immutable generations, durable journals, source-first fencing, and ambiguous-outcome pauses prevent dual playback/control.
- Repeated migrations and named failure injections remain bounded and recoverable.
- The work needed by Option 2 is present as tested interfaces, not fake remote-success paths.
- All evidence states architecture, venue, native/hosted status, and what remains unimplemented.
