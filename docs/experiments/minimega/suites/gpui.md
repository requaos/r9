# `gpui` suite

> **Status:** Planning only; all five flows are proposed and unexecuted.
> **Reference baseline:** canonical `R9CRED\0\0` credentials, `R9GRANT\0` grants, `R9CRL\0\0\0` revocation, and GPUI/rio source and host fixtures as of 2026-12-28.
> **Scope:** Venus composition, remote rio, live revocation, GPUI chat privacy, and the unified desktop.

The proposed subset requires Venus/GPU and graphical guests. `term01` hosts the local desktop; `cpu02` hosts remote rio/rendering and Linux/Wayland workloads. Eve is a capture/unauthorized client, not a trusted display peer.

```mermaid
flowchart LR
  DA[da01<br/>identity CRL and policy]
  T[term01<br/>Venus rio Acme chat and Wayland]
  C[cpu02<br/>remote rio and r9SL]
  L[cpu01<br/>Larry chat sender]
  M[cpu03<br/>Moe unauthorized]
  E[term02<br/>Eve capture and untrusted client]
  DA --> T
  DA --> C
  C -->|Noise RRF1 and remote damage| T
  L --> T
  M --> T
  E --> T
```

## `gpui.r9sl-venus-blit`

**Functional oracle:** On `term01`, composite `weston-simple-egl` directly from guest Venus resources with zero guest-RAM pixel copies and the correct badge; record **60 FPS / <0.2 ms** as specification benchmarks.

This **proposed flow** tracks resource ownership and pixel-copy counters while comparing the composited badge and image. FPS and blit time are measured separately from correctness.

```mermaid
sequenceDiagram
  participant R as Runner
  participant W as weston-simple-egl guest
  participant V as Venus resource plane
  participant T as term01 compositor
  Note over R,T: Proposed setup, unexecuted
  R->>T: Require Venus and start compositor with copy instrumentation
  R->>W: Start weston-simple-egl with known badge fixture
  Note over R,T: Proposed stimulus and messages
  W->>V: Render into guest Venus resources
  V->>T: Export resource handles without guest-RAM pixel copy
  T->>T: Composite directly from Venus resources
  T-->>R: Return frame badge and guest-RAM copy counters
  R->>T: Measure FPS and blit time as separate benchmark stream
  Note over R,T: Proposed assertions
  R->>R: Verify correct composited image and badge
  R->>R: Verify direct Venus resource path and zero guest-RAM pixel copies
  R->>R: Report 60 FPS and under 0.2 ms targets separately from verdict
  Note over R,T: Proposed teardown
  R->>T: Preserve frames resource traces counters and benchmark metadata
  R->>R: Stop guests and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#9-gpui); [rio GPUI design notes](../../../r9-gpui-2-rio-plan.md), lines 2851-2865.

## `gpui.vdbar-remote-rio`

**Functional oracle:** Discover/mount cpu02 rio from term01, complete canonical Noise with verified credentials and grant and clean RRF1 rendering, forward Acme cut/paste, and drop background remote frames to 0 B/s.

The **proposed flow** checks discovery before mount, exercises clipboard in both application states, and measures background frame traffic only after the remote window is backgrounded.

```mermaid
sequenceDiagram
  participant R as Runner
  participant T as term01 Acme and display
  participant C as cpu02 remote rio
  Note over R,C: Proposed setup, unexecuted
  R->>C: Start discoverable remote rio and RRF1 renderer
  R->>T: Start Acme and network byte counters
  Note over R,C: Proposed stimulus and messages
  C->>T: Advertise rio service for discovery
  T->>C: Mount discovered rio and complete canonical Noise credential and grant exchange
  C-->>T: Deliver clean RRF1 rendered frames
  T->>C: Forward Acme cut selection to remote application
  C-->>T: Return remote paste and updated rendering
  T->>C: Forward remote cut for local Acme paste
  R->>T: Background remote window
  T->>C: Suppress background remote frame delivery
  C--xT: Send zero background remote frame bytes
  Note over R,C: Proposed assertions
  R->>R: Verify discovery mount Noise and clean RRF1 rendering
  R->>R: Verify Acme cut paste forwarding and background rate 0 B/s
  Note over R,C: Proposed teardown
  R->>T: Preserve handshake frames clipboard events and byte counters
  R->>R: Unmount rio and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#9-gpui); [vdbar/vdesk design notes](../../../r9-gpui-2b-vdbar-vdesk-plan.md), line 1919.

## `gpui.vdbar-revocation`

**Functional oracle:** Reject untrusted bind/mount under `RFNOLEGACY`; after a fresh canonical `R9CRL\0\0\0` push revokes Dan, Dan becomes `remote-disc` and rose-red without wedging local rio.

The **proposed flow** tests namespace-containment rejection before establishing the remote session, then verifies visual/state changes and local desktop liveness after revocation.

```mermaid
sequenceDiagram
  participant R as Runner
  participant DA as da01 CRL authority
  participant T as term01 local and remote rio
  participant D as Dan remote session
  participant E as Untrusted mount client
  Note over R,E: Proposed setup, unexecuted
  R->>T: Enable RFNOLEGACY and start healthy local rio
  D->>T: Establish authorized remote rio session
  Note over R,E: Proposed stimulus and messages
  E->>T: Attempt untrusted bind/mount under RFNOLEGACY
  T-->>E: Reject untrusted mount
  R->>DA: Publish fresh canonical R9CRL\0\0\0 revoking Dan certificate reference
  DA->>T: Hot-reload verified revocation into remote rio state
  T->>D: Transition Dan to remote-disc
  T->>T: Render rose-red revocation badge
  D--xT: Attempt revoked remote operation
  R->>T: Operate local rio window after revocation
  T-->>R: Return responsive local rendering and input
  Note over R,E: Proposed assertions
  R->>R: Verify untrusted-mount rejection remote-disc state and rose-red badge
  R->>R: Verify Dan denied and local rio remains responsive
  Note over R,E: Proposed teardown
  R->>T: Preserve CRL state badge frames and local-liveness evidence
  R->>R: Close sessions and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#9-gpui); [vdbar/vdesk design notes](../../../r9-gpui-2b-vdbar-vdesk-plan.md), line 1920.

## `gpui.chat-privacy`

**Functional oracle:** Larry sends Markdown/fenced code to the pair channel and Curly DM; Curly renders, Moe gets `Eperm`, Eve sees ciphertext, and `/n/linux` is blocked by `RFNOLEGACY` bit 18.

This **proposed flow** is distinct from base mesh direct privacy: it validates GPUI rendering of Markdown/fenced code and the explicit Linux-namespace containment bit.

```mermaid
sequenceDiagram
  participant R as Runner
  participant L as Larry sender
  participant T as term01 GPUI chat
  participant C as Curly renderer
  participant M as Moe
  participant E as Eve capture
  Note over R,E: Proposed setup, unexecuted
  R->>T: Configure pair channel Curly DM and RFNOLEGACY bit 18
  R->>E: Capture chat traffic without plaintext keys
  Note over R,E: Proposed stimulus and messages
  L->>T: Send Markdown and fenced code to pair channel
  L->>T: Send Markdown and fenced code to Curly DM
  T->>C: Deliver both authorized messages
  C->>C: Render Markdown and fenced code correctly
  M->>T: Attempt pair and Curly DM reads
  T-->>M: Return Eperm
  L->>E: Chat traffic crosses capture as ciphertext
  E-->>R: Confirm captured bytes do not expose rendered plaintext
  C->>T: Attempt n/linux access with RFNOLEGACY bit 18
  T-->>C: Block Linux namespace path under RFNOLEGACY
  Note over R,E: Proposed assertions
  R->>R: Verify both channels Curly rendering Moe Eperm and Eve ciphertext only
  R->>R: Verify n/linux blocked specifically under RFNOLEGACY bit 18
  Note over R,E: Proposed teardown
  R->>T: Preserve rendered frames ACL results ciphertext and flag evidence
  R->>R: Remove chat fixtures and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#9-gpui); [chat and r9SL design notes](../../../r9-gpui-4-chat-r9sl-plan.md), lines 2210-2213.

## `gpui.unified-desktop`

**Functional oracle:** Acme, chat, and Linux Wayland coexist on term01; resize/configuration dimensions are correct and Acme→Linux→chat snarf has monotonic version/no echo loops. FPS/blit targets are benchmarks.

The **proposed flow** resizes and reconfigures all three surfaces, then moves one snarf through the specified chain and checks version updates and quiescence.

```mermaid
sequenceDiagram
  participant R as Runner
  participant T as term01 unified desktop
  participant A as Acme surface
  participant L as Linux Wayland surface
  participant C as Chat surface
  Note over R,C: Proposed setup, unexecuted
  R->>T: Start Acme chat and Linux Wayland together
  R->>T: Record initial window configuration and snarf version
  Note over R,C: Proposed stimulus and messages
  R->>A: Resize Acme and verify configured dimensions
  R->>L: Resize Linux Wayland and verify configured dimensions
  R->>C: Resize chat and verify configured dimensions
  A->>T: Publish source snarf with next monotonic version
  T->>L: Paste Acme snarf into Linux
  L->>T: Publish Linux snarf with later monotonic version
  T->>C: Paste Linux snarf into chat
  C->>T: Render final snarf without echoing to origin
  R->>T: Observe snarf versions and wait for no-echo quiescence
  R->>T: Measure FPS and blit metrics separately
  Note over R,C: Proposed assertions
  R->>R: Verify coexistence and every resize configuration dimension
  R->>R: Verify Acme Linux chat content monotonic versions and no echo loops
  Note over R,C: Proposed teardown
  R->>T: Preserve layouts snarf trace frames and separate benchmarks
  R->>R: Stop surfaces and clean isolated resources
```

**Sources:** [catalog oracle](../../../minimega-experiments/EXPERIMENTS.md#9-gpui); [chat and r9SL design notes](../../../r9-gpui-4-chat-r9sl-plan.md), lines 2214-2217.

## Benchmarks

The **60 FPS / <0.2 ms** Venus targets and unified-desktop FPS/blit targets are specification benchmarks, not functional prerequisites without an approved venue budget. The **0 B/s background remote-frame** requirement is a functional quiescence assertion. All badge, copy-path, rendering, privacy, revocation, layout, and snarf assertions remain functional.
