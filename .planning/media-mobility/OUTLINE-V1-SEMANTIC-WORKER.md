# Media Session and Rio Window Mobility — Program Outline

> **Status:** Proposed, unscheduled program outline. This document does not change the active milestone, phase numbering, or project state.
>
> **Adopted direction:** Option 3 — move the output window first, reconstruct and pre-roll the destination playback worker, then transfer the playback/session owner. Include the contracts and seams required by Option 2 later, but do not implement continuous remote-pixel playback in the core program.
>
> **Source assessment:** Current source and architecture documents checked 2026-12-29. No builds or tests were run for this outline.

## 1. Product goal

Starting on a laptop:

1. A user plays audio or video in a native rio window.
2. The user moves that window to a second computer's rio session.
3. The destination window appears immediately with a retained last frame and working input semantics.
4. The source playback worker is paused at a declared presentation timestamp while the destination worker is constructed and pre-rolled.
5. Playback resumes on the destination, the playback/session owner moves, and source resources are retired.
6. The laptop may then leave without the TV depending on it.

The externally visible state sequence is:

| State | Playback worker | Rio window and output |
|---|---|---|
| A | Source computer | Source computer |
| B | Source computer, paused at checkpoint | Destination computer, retained frame |
| C | Destination computer | Destination computer |

The implementation preserves a stable **media session and logical window**, not an operating-system PID or a backend-private pipeline.

## 2. Initial scope and evidence tiers

### In scope

- File-based audio and video playback; live streams are a later extension.
- Native r9 control, session, renderer, window, and audio-worker components.
- Symphonia-based native audio decoding.
- FFmpeg CLI compatibility workers using a versioned worker protocol.
- A timestamped local frame/PCM transport suitable for FFmpeg workers; NUT PIPE mode is the first candidate to prototype.
- Destination seek, decode/pre-roll, producer fencing, cutover, rollback, and cleanup.
- A future GStreamer renderer backend using the same session/checkpoint contracts.
- The data model, renderer interface, window proxy, clock, backpressure, and producer-generation groundwork needed by Option 2 later.
- Host tests and two-node r9 QEMU evidence, with explicit architecture and venue records.

### Evidence tiers

**Tier 1 — native audio:** Symphonia and the playback/session owner move logically between two native r9 nodes. This is the first literal r9-to-r9 mobility proof.

**Tier 2 — video with compatibility workers:** native r9 control/renderers move a video session between nodes while FFmpeg CLI workers run on associated hosted compatibility venues. The source and destination workers are distinct hosted processes associated with the two r9 nodes. Every worker, supervisor, content endpoint, renderer, and controller carries a declared venue/failure-domain binding. Functional tests may share a development host, but the source-independence acceptance test requires the destination and all its remaining dependencies to survive loss of both the source r9 node and the source hosted compatibility venue.

**Tier 3 — native-only video:** FFmpeg or GStreamer executing entirely on bare-metal r9. This is not claimed by the core program. It requires a separate native-port decision and plan after a feasibility study.

### Out of scope for the core program

- Transparent migration of arbitrary FFmpeg/GStreamer process memory.
- Preserving a PID as the user-visible identity.
- Native FFmpeg or GStreamer ports.
- Production physical Raspberry Pi audio/video acceptance.
- General DLNA, UPnP, Chromecast, AirPlay, Jellyfin, or TV-client compatibility.
- DRM migration.
- Live-stream handoff without a seekable checkpoint.
- Full media-library indexing and metadata products.
- Option 2's continuous full-quality remote-pixel playback. The core program only lays its groundwork.
- Claims based solely on design documents, host simulations, or existing migration plans. Each group records its actual evidence level.

## 3. Locked design direction for detailed planning

These are the working decisions for this outline. Turning the outline into scheduled phases is the point at which the owner confirms or amends them.

1. **DEC-01 — Session identity, not PID identity.** `MediaSessionId` is stable across handoff. Worker PIDs and backend process identities may change.
2. **DEC-02 — Window identity, not local `WinId`.** A `WindowLeaseId` maps to different rio-local window IDs over time.
3. **DEC-03 — Destination renderer owns presentation.** Once the destination window commits, its renderer owns the output clock and retained frame. Only the producer changes afterward.
4. **DEC-04 — Semantic checkpoints.** Checkpoints carry content, presentation timestamp, tracks, rate, output preferences, capabilities, window state, and generations—not FFmpeg/GStreamer internals.
5. **DEC-05 — Reconstruct and pre-roll.** Destination workers seek from an appropriate keyframe, decode toward the checkpoint, buffer output, and report readiness explicitly.
6. **DEC-06 — No fabricated readiness.** A backend that cannot seek, pre-roll, preserve timestamps, or meet a requested output contract reports an error. No silent direct-play fallback or success acknowledgment.
7. **DEC-07 — Recoverable saga, not pretend distributed atomicity.** Window, worker, renderer, content, and session-ownership steps have explicit prepare/commit/abort operations and compensated rollback.
8. **DEC-08 — Authenticated mobility control.** Production control and presentation paths use canonical authenticated r9 sessions. The general-purpose plaintext `migd` peer path is not reused as the media mobility protocol.
9. **DEC-09 — Userland first.** New functionality uses native userland services, synthetic filesystems, namespaces, and existing stream mechanisms. Any kernel or `port/src` change is separately identified and follows the owner's diff-approval rule.
10. **DEC-10 — Bounded everything.** Frames, queues, checkpoints, capabilities, pending readers, worker output, migration time, and rollback retries have explicit limits.
11. **DEC-11 — Option 2 is an interface requirement, not a feature claim.** Local and remote producer concepts exist from the first schema. Remote-pixel streaming remains disabled until its future group implements and verifies it.
12. **DEC-12 — Mobility before codec breadth.** Synthetic frames and native audio prove the mobility protocol before real video compatibility is introduced.
13. **DEC-13 — Uncertainty stays paused.** After source-first fencing, an unknown target outcome never permits source resume. Recovery requires a confirmed target abort/fence or deterministic journal recovery.
14. **DEC-14 — Checkpoint the presented output, not merely the producer.** The checkpoint is established at a renderer/device presentation fence covering the retained video frame, PCM already accepted downstream, and queued frames/samples.
15. **DEC-15 — Destination input is byte-identical.** Handoff requires an immutable content version and verified track/PTS mapping. A mutable or unversioned source fails closed.
16. **DEC-16 — Recovery state precedes activation.** Fence/commit records are durable locally and mirrored to the peer before the dependent transition. Destination independence requires the complete authoritative checkpoint and journal through owner commit.
17. **DEC-17 — Venue independence is tested, not inferred.** Worker, supervisor, content, renderer, and control dependencies have declared venues/failure domains. A same-host demonstration does not prove that the laptop can leave.

## 4. Dependency graph

```text
                         ┌────────────────────────────┐
                         │ A. Contracts and harness   │
                         │ schemas, threat model,     │
                         │ synthetic media, two nodes │
                         └──────────────┬─────────────┘
                                        │
             ┌──────────────────────────┼──────────────────────────┐
             │                          │                          │
             ▼                          ▼                          ▼
┌─────────────────────────┐ ┌─────────────────────────┐ ┌─────────────────────────┐
│ B. Session and content  │ │ C. Mobile rio window    │ │ D. Timestamped renderer │
│ control plane           │ │ and window lease        │ │ and native audio        │
│ ownership/capabilities  │ │ surrogate/input/frame   │ │ clock/PCM/Symphonia     │
└────────────┬────────────┘ └────────────┬────────────┘ └────────────┬────────────┘
             │                          │                          │
             │                          │                          │
             │             ┌────────────┴────────────┐             │
             │             │                         │             │
             │             ▼                         ▼             │
             │  ┌─────────────────────────┐   ┌────────────────────┐
             │  │ E. Native audio Option 3│   │ F. FFmpeg worker   │
             │  │ first complete A → B → C│   │ and local video    │
             │  └────────────┬────────────┘   └─────────┬──────────┘
             │               │                          │
             └───────────────┼──────────────────────────┘
                             │                          │
                             └────────────┬─────────────┘
                                          ▼
                           ┌────────────────────────────┐
                           │ G. Video Option 3 and      │
                           │ production acceptance      │
                           └──────────────┬─────────────┘
                                        │
                         ┌──────────────┴─────────────┐
                         ▼                            ▼
              ┌────────────────────┐       ┌────────────────────┐
              │ H. GStreamer       │       │ Core program done  │
              │ alternate renderer │       │                    │
              └──────────┬─────────┘       └────────────────────┘
                         │
                         ▼
              ┌────────────────────┐
              │ I. Future Option 2 │
              │ seamless handoff   │
              └────────────────────┘

Additional later branches:
- B + E → native `migd` research for a small Symphonia player.
- C + D + G + I → full remote-pixel/damage presentation.
- F/G → separate native FFmpeg portability program if Tier 3 is required.
- H → separate native GStreamer portability program only after a dedicated decision.
```

### Critical path

```text
A → B/C/D → E ─┐
               ├→ G
A → B + D → F ─┘
```

E and F have independent prerequisites and may run in parallel; G waits for both. H is not required for the first working video handoff. I and native migration work are deliberately outside the critical path.

### Useful parallelism after Group A

- B, C, and D can proceed independently against the versioned contracts.
- F depends on B + D, not E. Its FFmpeg worker-protocol spike can proceed once the media/frame contracts exist, but its integration waits for D.
- Test harness and fault-injection work should expand with every group rather than being deferred to G.

## 5. Shared architecture and invariants

### 5.1 Components

Names below are architectural roles, not assertions that these binaries already exist.

- **Media session service:** owns session state, checkpoints, worker selection, session-owner generation, and handoff coordination.
- **Content/source service:** provides a node-independent content reference, access capability, seekable reads, and provenance. Venti scores are suitable for immutable content; a 9P/HTTP-like source adapter can handle other content later.
- **Mobile window proxy:** presents a stable logical window to the player while mapping it to a source or destination rio window.
- **Renderer:** owns a local rio surface, retained frame, video/frame queue, audio output, presentation clock, renderer capabilities, and accepted producer generation.
- **Playback worker:** produces timestamped audio/video through a native Symphonia, FFmpeg CLI, or future GStreamer backend.
- **Handoff coordinator:** executes the recoverable sequence across window, renderer, content, worker, and session-owner leases.

### 5.2 Stable identifiers

- `MediaSessionId`
- `WindowLeaseId`
- `RendererLeaseId`
- `TimelineId`
- `ContentId`, immutable `ContentVersion`/digest, byte length, and source provenance
- `WorkerVenue`, `SupervisorVenue`, `ContentVenue`, `RendererVenue`, and `ControlVenue` bindings for every active dependency
- `ProducerId` and monotonically increasing `ProducerGeneration`
- `SessionOwnerGeneration`
- `HandoffId`

All control messages and output frames identify the relevant session and generation. Stale producers and stale coordinators fail closed.

### 5.3 Semantic checkpoint

The checkpoint schema must version and bound at least:

- Session and handoff identities.
- Content reference, immutable version/digest and byte length, plus an access capability handle—not an ambient local path or an unversioned mutable file.
- Stable track identifiers and the destination-verified mapping from those tracks to the checkpoint PTS.
- Declared cutover presentation timestamp and timestamp domain, established by the renderer/device `PresentationFence` rather than inferred solely from the last worker call.
- Playback rate and pause/resume state.
- Selected audio, video, and subtitle tracks.
- Volume, audio zone, and whether audio follows the window.
- Window title, geometry, fullscreen state, and user-visible preferences.
- Source producer and session-owner generations.
- Backend-neutral output preferences and required capabilities.
- Optional container byte/keyframe hints as an optimization, never as the sole source of truth.

Backend-private decoder reference frames, GPU pointers, file descriptors, mutexes, sockets, and plugin state are excluded.

### 5.4 Presentation fence and journal custody

A producer pause is not itself a presentation checkpoint. Renderer, `audiomux`, and device queues may already contain output later than the producer's last reported PTS. The source therefore obtains a `PresentationFence` before creating the final checkpoint:

1. Stop accepting new producer frames/writes and mark the source producer generation as closing.
2. Account for renderer and `audiomux` queues plus `#A` buffered-frame/device-cursor telemetry.
3. Initially drain already accepted PCM to a bounded, known device cursor, recording the actual presented audio position; set the retained video frame from the same presentation timeline. A future discard/flush mode is a separate contract, not an assumption that ordinary `#A` writes flush old samples.
4. Discard or fence remaining queued output by generation and record the retained frame, presented audio/video PTS, device cursor, queue state, and any deliberate A/V offset.
5. Resume or roll back only from that recorded position with a fresh queue generation so old queued samples cannot play twice.

If a backend cannot establish this fence to the required accuracy, it reports that limit; sample-accurate handoff is not claimed. Any needed `#A`, `audiomux`, or `port/src` extension is identified in D and handled under DEC-09.

The recovery journal has explicit custody and durability rules:

- Each side has a bounded durable local journal with an explicit sync/persistence contract; an in-memory record is not called durable.
- The source persists its control fence, then mirrors it to the target. The target persists that mirror before acknowledging `CutoverArmed` or activating output.
- The target persists its output/owner commit before sending the corresponding acknowledgment. A lost acknowledgment leaves the source paused and fenced while the target's journal determines recovery.
- `SessionOwnerCommitted` requires the destination to hold the complete immutable checkpoint, required capabilities, lease generations, and journal records needed for independent recovery and a later backward handoff.
- A restart follows the latest fully recorded transition. No node elects itself owner from an incomplete record, and an unknown outcome remains paused until the peer/journal state resolves it.

### 5.5 Handoff state machine

```text
LocalSource
  → WindowPreparing
  → WindowPrepared          (destination surrogate exists, not yet visible)
  → OutputCommitted         (destination visible with retained frame; source paused)
  → TargetPreparing
  → TargetPrerolled
  → CutoverArmed
  → TargetCommitted         (destination producer and renderer active)
  → SessionOwnerCommitted   (destination accepts control; source is fenced)
  → Cleaning
  → LocalTarget
```

Rules:

- Failure before `OutputCommitted` leaves the source window and playback unchanged.
- Before `CutoverArmed`, source restoration is permitted only after a confirmed target abort/fence and cleanup of any destination output. The default policy in that region is source restoration; leaving the destination explicitly paused for retry is also valid.
- At or after `CutoverArmed`, an unknown result—including a lost `TargetCommitted` response—leaves both control and source playback paused/fenced. Source restoration requires a confirmed target abort/fence or deterministic journal recovery; the source must never infer target failure from a timeout alone.
- The source worker and hidden source window are retained until the relevant commit point.
- A target worker never publishes frames before its assigned generation is accepted.
- Session control is single-writer without requiring a consensus service. At `CutoverArmed`, the source durably fences new control writes and mirrors that fence before the target may activate playback. The target rejects external control until `SessionOwnerCommitted`; commands arriving between those states are bounded/queued or told to retry, never executed by both sides.
- A partition may leave the session paused, but cannot produce two active owners. Recovery follows the durable fencing/commit journal rather than allowing a node to elect itself.
- Cleanup is idempotent and safe to repeat after a crash.
- Every transition has a timeout, cancellation behavior, and an audit record; a timeout produces an unknown outcome, not permission to resume.

### 5.6 Option 2 groundwork embedded in the core contracts

The following are required even though continuous remote presentation is not implemented:

- `PresentationMode` distinguishes local and remote producers conceptually.
- The renderer consumes timestamped frames through a location-neutral interface.
- A loopback serialized transport exercises the same frame envelope used by a future remote transport.
- Frame envelopes carry session, window, producer generation, PTS, format, dimensions, sequence, and bounded payload information.
- The renderer can retain the last frame without the producer remaining alive.
- The destination renderer can accept a new producer at a declared PTS/generation.
- Window proxy endpoints are location-independent.
- Clock access is behind a renderer/timeline abstraction; no worker assumes that another machine shares its monotonic epoch.
- Flow control uses bounded queues/credit and defines overload/drop behavior.
- Renderer capabilities describe accepted formats, dimensions, rates, queue limits, and optional remote-presentation support.
- Metrics distinguish local frame delivery, serialized/loopback delivery, decode, pre-roll, presentation, and handoff latency.
- Unsupported remote mode returns an explicit unsupported error until Group I.

These are design/test obligations, not dead placeholder APIs that report success without doing work.

## 6. Planning groups

Each group below is a candidate future GSD phase. Its plan list is a decomposition guide, not a commitment to a fixed number of plans. Each group receives its own context/research, dependency check, RED pins, implementation plans, verification, and closeout.

---

## Group A — Contracts, fixtures, and mobility harness

**Purpose:** Establish the semantic and verification foundation before multiple teams/components begin interpreting mobility differently.

**Depends on:** Owner acceptance of this outline and its evidence tiers.

### Scope

- Versioned session, checkpoint, window lease, renderer capability, frame, worker, and handoff schemas.
- State machine and rollback/cancellation rules.
- Threat model for untrusted media, checkpoints, capabilities, remote windows, and resource exhaustion.
- Synthetic frame/PCM generator with deterministic timestamps and content hashes.
- Two-node r9 test topology using canonical authenticated transport.
- Hosted compatibility-worker topology for later FFmpeg tests.
- Fault injection, transition tracing, and evidence conventions.

### Candidate plans

1. **A-01 Semantic contracts and threat model:** identifiers, schemas, state machine, resource ceilings, failure taxonomy, versioning, and an executable reference model for ambiguous commit/abort outcomes.
2. **A-02 Synthetic media and contract fixtures:** deterministic frames/PCM, long-GOP and seek fixtures later, malformed checkpoints, and golden transition traces.
3. **A-03 Two-node and hosted-worker harness:** source/destination r9 nodes, authenticated service enrollment, FFmpeg worker venues, fault-injection points, and log capture.

### Option 2 groundwork

- Versioned frame envelope and loopback serialization fixture.
- Local/remote presentation concepts and explicit unsupported behavior.
- Network-clock and bandwidth measurement seams.

### Exit evidence

- Contract golden vectors and malformed-input suites pass.
- Two r9 nodes authenticate and exchange bounded synthetic control messages.
- A versioned executable reference model of the handoff state machine cannot double-commit under generated transition/failure sequences, including a lost `TargetCommitted` response. This is model evidence only; proof of the real coordinator belongs to E/G.
- The harness distinguishes native-r9 evidence from hosted-worker evidence and records the venue/failure domain of every worker, supervisor, content endpoint, renderer, and controller.

---

## Group B — Media session, content, and ownership control plane

**Purpose:** Provide a stable session independent of a worker PID and make source/content access reconstructable on another node.

**Depends on:** A.

### Scope

- Media session service and persistent state model.
- Node-independent source descriptor and seekable source trait.
- Immutable content version/digest and byte length; destination verification of byte identity, stable track identifiers, and seek/PTS mapping. Mutable content without a pinable version is rejected for handoff.
- Capability issuance, destination reissue, revocation, expiry, and explicit content-venue binding.
- Session-owner lease, generations, source-first fencing, reconnect, and idempotent recovery.
- Durable local and mirrored handoff journals with explicit custody/sync rules: source fencing is persisted and mirrored before target activation; target commits are persisted before acknowledgment; owner commit leaves complete independent recovery state on the destination.
- Backend selection and capability negotiation.
- Checkpoint creation/validation and retention.
- No media decoding in this group beyond probe metadata needed for source description.

### Candidate plans

1. **B-01 Session and source services:** stable sessions, source adapters, content capabilities, and bounded persistent state.
2. **B-02 Checkpoints and worker/backend contracts:** semantic checkpoint, worker lifecycle, readiness reporting, and backend-neutral errors.
3. **B-03 Ownership transfer and recovery:** single-writer lease, fencing, reconnect, replay/idempotency, crash recovery, and rollback.

### Option 2 groundwork

- Producer-generation and timeline ownership are independent of worker location.
- Source and renderer locations are explicit, allowing future source-worker/destination-renderer separation.

### Exit evidence

- A session survives worker termination and reconstruction without changing its public identity.
- A destination can open exactly the authorized immutable source version and no broader namespace; a content digest/version mismatch or ambiguous track/PTS mapping refuses the handoff.
- Stale source/target controllers cannot both accept control writes, including when the control channel is partitioned after `CutoverArmed` or a target-commit acknowledgment is lost.
- Repeated/crashed ownership transfers converge without duplicate sessions; an interrupted transfer may remain paused but never self-elects two owners. After owner commit, the destination journal and capabilities are sufficient for independent recovery and a later backward handoff.

---

## Group C — Mobile rio window and destination renderer lease

**Purpose:** Move the visible output window without requiring a media codec or process migration.

**Depends on:** A.

### Scope

- Global window lease mapped to node-local rio windows.
- Mobile `wsys` proxy or equivalent file-oriented adapter.
- Destination surrogate-window creation, geometry, title, fullscreen, focus, and Z-order policy.
- Mouse/keyboard/resize routing and blocked-reader/FID draining.
- Snarf policy and explicit display-ownership handoff.
- Retained last-frame surface and damage/redraw behavior.
- Prepare/commit/abort and rollback of the window move.
- Integration study using `r9-draw` `DrawTransport`, persistent rio's generation model, and r9term's remote draw/input code without assuming those already provide per-window mobility.

### Candidate plans

1. **C-01 Window lease and mobile proxy:** global identity, local mappings, window descriptors, and lifecycle.
2. **C-02 Destination surrogate and input:** retained frame, rio allocation, input/focus/resize/snarf behavior, and stale-input fencing.
3. **C-03 Window transaction and failure recovery:** prepare/commit/abort, source restoration, crash cleanup, and repeated move tests.

### Option 2 groundwork

- Window endpoint and presentation endpoint are separate addresses.
- A retained-frame/damage envelope is tested through loopback serialization.
- The proxy can represent a remote renderer even while only local output is enabled.

### Exit evidence

- A synthetic animated window moves from source rio to destination rio while its producer remains allocated but paused on the source.
- The destination displays the exact retained source frame and accepts correctly routed input; continued remote animation is explicitly not claimed until Group I.
- Failure at every window step leaves exactly one authoritative visible window or an explicitly paused state—never two owners.
- No claim of general remote rio projection is made from this per-window mechanism.

---

## Group D — Timestamped renderer and native Symphonia audio

**Purpose:** Build the local media output path and native audio worker needed for the first complete mobility slice.

**Depends on:** A.

### Scope

- Timestamp domain, presentation timeline, frame sequence, and bounded queues.
- Local renderer for synthetic video frames and PCM, with no compressed video initially.
- Real `#A` output integration and replacement of simulated audio sinks where required.
- `PresentationFence` semantics covering producer pause, renderer/`audiomux` queues, `#A` buffered-frame/device telemetry, the retained video frame, and a common presented audio/video timeline position. Initial handoff drains accepted PCM within an explicit bound; any flush/discard extension is separately scoped under DEC-09.
- Symphonia streaming demux/decode, resampling/format conversion, gapless audio, seek, pause, and playback reporting.
- Audio underflow/overload behavior and resource limits.
- Renderer capabilities and timing/latency metrics.
- Loopback serialized frame transport for contract validation.

### Candidate plans

1. **D-01 Timestamped media core:** frame/PCM envelopes, presentation clock, queues, producer generations, retained frames, and synthetic playback.
2. **D-02 Real audio output and presentation fence:** `#A` backend, `audiomux` sink integration, bounded buffering, queue/device-cursor accounting, drain/rollback semantics, any separately approved device extension, and QEMU playback evidence.
3. **D-03 Symphonia native player:** streaming decode, FLAC/MP3/PCM first, seek/pause/rate/reporting, and playback control.

### Option 2 groundwork

- Location-neutral producer/renderer interface and serialized loopback.
- Presentation clock isolated behind an abstraction suitable for a future network clock.
- Producer cutover by generation and PTS without requiring a particular codec.

### Exit evidence

- Synthetic timestamped frames and PCM play locally with measured scheduling behavior.
- Symphonia audio plays from a seekable source without whole-file buffering.
- Real QEMU `#A` playback is demonstrated; simulated sinks are not counted as hardware evidence.
- A presentation-fence test shows which PCM was actually presented and which video frame was retained, accounts for buffered output, and proves rollback cannot replay stale queued samples.
- Queue limits and malformed media cannot cause unbounded memory growth.

---

## Group E — Native audio Option 3 end-to-end handoff

**Purpose:** Deliver the first complete A → B → C experience using only native r9 control, renderer, window, and audio worker components.

**Depends on:** B + C + D.

### Scope

- Source producer pause followed by a renderer/device `PresentationFence`; the checkpoint uses the actual presented PCM/video position after downstream queues are accounted for, not merely the producer's last decode position.
- Destination source open of the verified immutable content version, selected-track/PTS validation, seek, decode/pre-roll, and buffered readiness.
- Window-first commit with retained player UI/frame.
- Worker cutover, short audio ramp/crossfade policy, and stale-sample rejection.
- Session-owner transfer and client reconnection.
- Source worker/window retirement and post-move source independence.
- Rollback and crash recovery at every transition.

### Candidate plans

1. **E-01 Audio checkpoint and destination pre-roll:** exact timeline semantics, seek/readiness, and output alignment.
2. **E-02 Coordinated audio handoff:** window → worker → session-owner transaction and cleanup.
3. **E-03 Audio fault/soak acceptance:** injected failures, repeated moves, backward moves, long playback, and bounded resources.

### Option 2 groundwork

- The state machine records where a future `RemoteStreaming` source state fits without implementing it.
- The destination renderer's producer-switch path is tested independently of window movement.

### Exit evidence

- Starting on the source, the window moves first, the destination worker prepares second, and playback/control resume on the destination.
- The source can then be stopped without disrupting playback.
- A failed destination prepare before `CutoverArmed` restores the source only after confirmed target abort/fence. A lost commit response after arming leaves the source paused until journal recovery proves the outcome.
- Repeated source→TV→source moves retain one session/window identity and bounded resources without duplicating PCM that was already presented or queued under an old generation.
- Pause duration, pre-roll work, audio discontinuity, and timing error are measured and reported; targets are set from the Group A/E discussion rather than invented retrospectively.

---

## Group F — FFmpeg CLI worker and local video playback

**Purpose:** Add real compressed-video compatibility without coupling r9 to libav FFI, while keeping the migration contract backend-neutral.

**Depends on:** D for renderer integration; B for source/worker contracts. E is not required for the local-video spike, but F must not delay E.

### Scope

- Versioned FFmpeg CLI worker protocol and hosted worker supervisor.
- Probe, open, play, pause, seek, snapshot-position, stop, cancellation, timeout, and error behavior.
- Timestamp-preserving decoded output. Prototype NUT PIPE carrying raw video/PCM before committing to a custom frame protocol.
- Bounded backpressure and process/resource isolation.
- Local A/V playback through the native renderer.
- H.264/AAC compatibility baseline plus explicitly negotiated additional formats.
- Source and destination hosted worker instances for later handoff tests, with explicit worker/supervisor/content/control venue bindings. Same-host fixtures are labeled functional only; source-independence tests use independent source and destination failure domains.
- Clear evidence labels: hosted FFmpeg process, native r9 renderer, no native FFmpeg claim.

### Candidate plans

1. **F-01 FFmpeg worker protocol and supervisor:** hosted process lifecycle, commands/events, resource limits, cancellation, and version/configuration reporting.
2. **F-02 Timestamped decode transport:** NUT feasibility/implementation, PTS preservation, bounded queues, raw frame/PCM ingestion, and malformed/truncated stream handling.
3. **F-03 Local video player:** real file playback, seek/pause/resume, A/V sync, output capabilities, and compatibility fixtures.

### Option 2 groundwork

- Worker output transport is usable across a process boundary and has a serialized representation.
- Renderer accepts producer generations and timestamps independently of FFmpeg.
- Metrics separate decode, transport, queue, and presentation costs.

### Exit evidence

- Real H.264/AAC fixtures play locally through the native renderer with correct timestamp progression.
- Raw timestamp-free output is not silently accepted as sufficient for migration.
- Seek and pre-roll behavior are measured on short- and long-GOP fixtures, and the destination verifies immutable byte identity plus selected-track/PTS equivalence before readiness.
- Killing a worker does not kill the session service or corrupt renderer state.
- Worker resource ceilings and protocol-version mismatches fail closed.

### Native-port gate

Before anyone claims Tier 3, a separate feasibility decision must cover FFmpeg's build/runtime dependencies, the available r9 C/toolchain environment, file/pipe/thread/clock/network requirements, enabled codec/muxer set, and maintenance ownership. That becomes its own program, not an implied task inside F.

---

## Group G — Video Option 3 and program acceptance

**Purpose:** Apply the proven audio handoff to real video and close the core program with fault, performance, and compatibility evidence.

**Depends on:** E + F.

### Scope

- Video cutover checkpoint and previous-keyframe seek.
- Destination decode/pre-roll with output suppression until the cutover PTS.
- Retained-frame display during preparation.
- Atomic renderer producer switch and audio/video generation fencing.
- Hosted source and destination FFmpeg worker ownership with declared, independent failure domains for the source-departure acceptance test.
- Session-owner transfer and source independence, including destination custody of content access or an independent content venue/replica, renderer/control dependencies, capabilities, and the complete recovery journal.
- Long-GOP behavior, variable frame rate, subtitle/track policy, and unsupported-feature errors.
- Rollback, crash, timeout, partial stream, and source-content failure injection.
- Repeated bidirectional migration, long playback, memory/CPU/network measurements, and user acceptance.

### Candidate plans

1. **G-01 Video destination reconstruction:** seek, decode/pre-roll, PTS filtering, retained frame, and readiness.
2. **G-02 Video/session cutover:** renderer generation switch, audio continuity, session-owner transfer, cleanup, and rollback.
3. **G-03 Compatibility and fault matrix:** codec/container/GOP/VFR cases, malformed input, worker death, node loss, and recovery.
4. **G-04 Performance, soak, and UAT:** measured budgets, repeated migrations, long-run stability, and exact scenario acceptance.

### Option 2 groundwork

- All cutover operations are expressed in terms of producer generation and presentation timestamp, not local process IDs.
- The renderer can switch from a future remote source producer to a local target producer without changing window ownership again.
- Remote-presentation bandwidth/latency metrics have collection points even though the remote mode is disabled.

### Exit evidence

- The exact laptop→TV-window→TV-worker sequence works with real video.
- The retained frame remains until the target has valid output; no black/undefined surface is presented.
- Frames/samples from the retired producer cannot appear after cutover.
- After session-owner commit, the test stops both the source r9 node and its hosted compatibility venue; destination playback and control continue without any source-laptop dependency. A same-host run is explicitly insufficient for this gate.
- A lost `TargetCommitted` response never causes source playback to resume while the target may be active; recovery follows the durable journal.
- Every injected pre-arm failure follows the documented confirmed-abort rollback path; ambiguous post-arm outcomes remain paused until recovery proves the outcome; post-commit recovery follows the documented forward-recovery path.
- Performance and pause measurements are reported per venue without extrapolating to unmeasured hardware.

---

## Group H — GStreamer alternate renderer backend

**Purpose:** Add a renderer backend better suited to mature A/V pipelines, hardware acceleration, and zero-copy sinks without changing the mobility protocol.

**Depends on:** F; may run after G or alongside late F/G once contracts stabilize.

### Scope

- Hosted GStreamer backend implementing the same worker/session contracts.
- `playbin`/custom-sink or `appsink` feasibility and timestamp/segment semantics.
- Renderer/audio sink integration design.
- Pause, seek, preroll, latency, and dynamic pipeline behavior mapped to r9's checkpoint model.
- Network clock evaluation using GStreamer's clock/network-clock facilities.
- Hardware decode/zero-copy evaluation and explicit CPU-copy fallback reporting.
- Parity tests against the FFmpeg backend.

### Candidate plans

1. **H-01 Hosted GStreamer worker:** backend lifecycle, sinks, timestamps, seek/preroll, and contract parity.
2. **H-02 Clock and hardware evaluation:** network clocks, device latency, zero-copy paths, and measured tradeoffs.
3. **H-03 GStreamer handoff parity:** destination reconstruction and the same fault/compat matrix as FFmpeg where supported.

### Option 2 groundwork

- Compare GStreamer's network-clock and distributed-pipeline model with r9's renderer/timeline abstraction.
- Identify which remote-presentation functions belong in GStreamer and which must remain r9-owned.

### Exit evidence

- The same semantic checkpoint can drive FFmpeg and GStreamer backends without backend-specific product logic.
- GStreamer readiness and timestamp behavior are externally tested, not inferred from pipeline state names.
- Hardware and zero-copy claims name the actual plugins, venue, and measured path.
- No native r9 GStreamer support is claimed without a separate port program.

---

## 7. Future groups deliberately enabled but not implemented by the core

### Group I — Option 2: continuous remote presentation and seamless handoff

**Depends on:** C + D + G; H if its clock/backend work is selected.

1. **I-01 Remote frame/damage transport:** authenticated credit-based delivery, format/quality negotiation, keyframe/retained-frame recovery, and bandwidth controls.
2. **I-02 Renderer-owned network timeline:** clock synchronization, latency budgets, jitter behavior, and audio/video drift control.
3. **I-03 Dual-producer seamless cutover:** source continues remote playback while target pre-rolls, then switches at an exact PTS with rollback.
4. **I-04 Quality and performance policies:** full-quality wired mode, reduced-resolution/frame-rate transition mode, overload behavior, and measured 1080p/4K limits.

The core program is successful without I. Its schemas and local tests must make I an additive transport/presentation mode rather than a redesign of session ownership.

### Group J — Native process and GPU migration research

**Depends on:** B + E for a useful native workload; not required by A–I.

1. **J-01 Native Symphonia `migd` experiment:** explicit media quiescence, source/#A/pipe reconstruction, retained-frame redraw, and comparison with semantic handoff.
2. **J-02 Authenticated descriptor/lease rebind:** close the specific media-resource gaps rather than declaring arbitrary media-process migration.
3. **J-03 GPU integration:** connect existing `#G` freeze/state/replay/remap primitives to live migration and the already-mobile window, with actual end-to-end evidence.

This group explores literal memory/PID migration. It does not replace the backend-neutral product path.

### Group K — Native-only video worker enablement

**Depends on:** F/G and an owner decision that Tier 3 is required.

- Native FFmpeg portability research and, if approved, a separately scoped build/runtime/codec program.
- Native GStreamer portability only as another independent decision after H establishes why GStreamer is needed.
- Board-level audio/video backends and physical-hardware acceptance as separate plans with named venues.

## 8. Cross-group contract ownership

To prevent interface drift:

| Contract | Owning group | Consumers |
|---|---|---|
| IDs, checkpoint, error/version envelope | A, then B | All |
| Session-owner and producer generations | B | C, D, E, F, G, H, I |
| Window lease and surrogate protocol | C | E, G, I, J |
| Frame/PCM envelope and timeline | D | E, F, G, H, I |
| Worker command/event protocol | B and F | F, G, H |
| Handoff saga and recovery journal | A/B, completed in E | E, G, H, I |
| Renderer capability negotiation | D | F, G, H, I |
| Evidence levels and venue matrix | A | Every group |

Changes to a contract require a version decision and consumer impact review; no group silently renames semantics to fit a backend.

## 9. Verification strategy

### Every group

- Committed RED pin before implementation.
- Host/unit/protocol tests plus relevant live evidence.
- GREEN verification twice for the group's named acceptance gates.
- Explicit venue, architecture, backend, and native/hosted labels.
- Golden-invariant regression checks appropriate to changed components.
- Bounded malformed-input and resource-exhaustion tests.
- No success from a simulation is presented as physical or distributed evidence.

### Program-level fault matrix

At minimum inject:

- Destination rio unavailable.
- Window prepare succeeds, commit fails.
- Source/content capability denied or revoked.
- Destination worker unsupported codec/output.
- Worker crash before readiness and after cutover.
- `TargetCommitted` or abort response lost after source fencing, including target-active/source-unknown and target-aborted/source-unknown variants.
- Pre-roll timeout and long-GOP overrun.
- Partial/truncated frame or checkpoint.
- Stale producer frames arriving after cutover.
- Duplicate/replayed handoff command.
- Source coordinator loss before and after owner commit.
- Target coordinator loss before and after owner commit.
- Cleanup repeated after crash.
- Repeated source→destination→source migration.

### Program-level measurements

- Window-transfer latency.
- Source pause/retained-frame duration.
- Seek and pre-roll duration by GOP/codec/content source.
- Frame/sample PTS discontinuity at cutover.
- Audio discontinuity and renderer underflow counts.
- Frames rejected from stale producers.
- Memory and queue high-water marks.
- Worker CPU and transport bandwidth.
- Recovery and cleanup time.
- Repeated-migration resource trend.

Numeric acceptance budgets are assigned during A/E/F/G planning from fixture and venue requirements, then measured honestly. No universal subsecond or real-time guarantee is made in this outline.

## 10. Major risks and where they are addressed

| Risk | Owning group(s) |
|---|---|
| Window move is more than geometry: FIDs, readers, input, focus, images | C |
| Process migration does not include compositor pixels or external device state | C, D, E, J |
| Destination seek cannot resume exactly at the requested PTS | D, E, F, G |
| Producer pause leaves later PCM/video in renderer or device queues | D, E, G |
| Mutable or different source bytes/tracks appear at the destination | B, F, G |
| Recovery journal is lost with the source laptop | B, E, G |
| Long GOP causes an unacceptable frozen-frame interval | F, G; seamless fallback later in I |
| FFmpeg raw output loses timestamps | F |
| Two producers or coordinators remain active after failure | A, B, E, G |
| Source media path/capability is not valid on destination | B |
| A/V clock epoch changes when the worker moves | D, E, G, H |
| Hosted FFmpeg evidence is mistaken for native r9 video | F, G, K |
| Option 2 requires a later rewrite | A–G contract reviews and loopback tests |
| Native `migd` or planned GPU documents are treated as working media migration | J only, after core acceptance |
| Untrusted media/checkpoint causes unbounded allocation or blocking | A, D, F, G |

## 11. Recommended scheduling order

1. Approve scope, evidence tiers, and DEC-01…DEC-17.
2. Plan and execute A.
3. Execute B, C, and D with controlled parallelism and contract reviews.
4. Integrate E and accept native audio mobility before adding video.
5. Execute F's local FFmpeg worker path while E stabilizes; do not delay E for codec work.
6. Execute G and accept the exact real-video scenario.
7. Decide whether H is needed for renderer/hardware capability or whether the native renderer is sufficient.
8. Schedule I only when continuous playback during handoff is worth its bandwidth and clock complexity.
9. Treat J and K as separate research/port programs, not unfinished promises of this one.

## 12. Definition of done for the core program

The core program is done when:

- Native audio demonstrates the complete source-window → destination-window → destination-worker/session sequence on two r9 nodes.
- Real video demonstrates the same sequence using the declared hosted FFmpeg compatibility topology.
- A stable session and logical window survive repeated bidirectional handoffs.
- The destination shows a retained frame while its worker reconstructs and pre-rolls.
- Producer and session-owner generations prevent split-brain output/control.
- Rollback and recovery are demonstrated at every named failure point.
- Source resources can be retired and playback continues independently on the destination. For Tier 2, the acceptance run stops the source r9 node and its hosted compatibility venue while the destination retains every required worker, content, renderer, control, capability, and journal dependency.
- A lost commit acknowledgment after source fencing is proven not to resume the source into possible dual playback; ambiguous outcomes remain paused until deterministic recovery.
- The contracts and loopback tests needed by Option 2 are present and exercised, while unsupported remote streaming fails explicitly.
- GStreamer remains a compatible optional backend rather than a second mobility architecture.
- Documentation states precisely what ran native, what ran hosted, which architectures/venues were tested, and what remains future work.
