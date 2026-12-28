# M0.5 Frozen Meshviz, Rendering, and Inference Bridge Contract

Status: frozen M0 contract.

## 1. Crate, dependencies, and ownership

- Target crate: `sys/src/libstd_r9/examples/meshviz/` as a standalone Cargo
  workspace (not a kernel member), tests via `cargo test --manifest-path`.
- Allowed dependencies: `r9-gpui`, `r9-draw`, `r9-9p` (or the sealed
  `meshsession` components via a GPUI-independent module), `ds` for the shared
  feedback math, and `crypto`/`r9-rbac` only where authenticated identity is
  required. No `gpui-kit`, `gpui-pre`, `r9_gpui::fs_aead`, upstream
  `Application`, `PathBuilder`, `sys/src/cmd`, or private `Native::present`.
- `meshviz` never calls rio's private presenter or direct flips; rio composites
  the published client frame through its own production path.
- One UI owner: worker completion messages carry
  `(PeerTarget, generation, result, actual_wire_bytes)` over a bounded channel;
  workers never mutate graph/layout/selection/painter/window state.

## 2. Decoder and collector contracts

- Strict decoder: hard caps `MAX_RECORD_BYTES = 152` (`R9CF0001`),
  `R9MS_RECORD_BYTES = 104`, `MAX_RECORDS_PER_READ = 512`, and
  `MAX_RESPONSE_BYTES = 77_824` (512 * 152, framing excluded); rejects
  wrong magic/version/reserved bytes/unaligned offsets/short buffers/trailing
  bytes; malformed response is an error sample, never an empty table.
- Pagination: aligned whole-record reads until a consistent snapshot completes;
  generation token checked; >80-record tables supported and tested; snapshot
  restart on stale generation; no record split.
- Identity and multi-link: edge key is
  `(reporter_node_id, conv_id, endpoints)`; reciprocal reports from different
  reporters do not blindly overwrite each other; per-reporter/per-conversation
  drop baselines and policy generations are tracked independently. A complete
  successful table from a reporter removes stale samples for that reporter;
  removed selections/layout coordinates/solver influence are cleared.
- `PeerTarget` carries authenticated endpoint/session identity (node id,
  provider/principal identity, policy generation, mount path/endpoint and
  conversation id), not merely a mounted path.
- Collector budgets (`TelemetryBudget`) use integer arithmetic:
  - measurement window fixed (default 1000 ms), per-interval allowance =
    `max(rate * window_ms / 1000, idle_floor * window_ms / 1000)` with explicit
    idle floor 1,536 B/s and 0.2% active-link target converted to integer bytes
    per window, rounded down with an explicit minimum;
  - start with no spendable burst beyond the current interval allowance;
  - reserve worst-case request + max response/framing before dispatch;
  - reconcile actual wire bytes, sustaining measured rate even while idle;
  - reset refill timestamp on quiesce/manual pause so hidden elapsed time
    cannot refill a resume burst.
- Single-flight: at most one in-flight operation per peer; next due time is
  scheduled after success, denial, malformed response, timeout, or cancellation.
- Denied cache is keyed by reporter/principal/policy state and target; an
  unrelated node's policy sequence change cannot re-enable a denied target.
  Revalidation occurs only on that target's authenticated policy-change
  notification or explicit operator refresh.
- Quiescence and cancellation use the concurrency contract in
  `decisions/concurrency.md` §5: active close/suppression, 250 ms cancellation
  acknowledgement, zero emissions from acknowledgement onward, pre-ack and
  teardown bytes logged separately.
- Bounded memory: fixed history/state/channels; no per-frame history cloning.

## 3. Shared coverage sprites and GPUI accessor

- Add one narrow public `R9Window` accessor returning the current presenter's
  `SharedGlyphAtlas` (e.g., `shared_atlas(&self) -> Option<SharedGlyphAtlas>`),
  reading the active presenter so a GPU->software fallback keeps the same
  atlas identity. `TextPainter::with_shared_atlas` must use that exact handle.
- Curves and nodes use bounded antialiased monochrome coverage sprites in the
  shared presenter atlas. No polychrome sprites as software-faithful RGBA
  curves, no rounded-quad node dots, no new path pipeline.
- Coverage limits:
  - quadratic flattening: max 64 segments per curve, tolerance 0.25 px,
    integer/decimal-deterministic output independent of platform floats;
  - tile: max 64 x 64 px monochrome coverage mask, 64-byte row alignment only
    for upload staging (mask logical width exact);
  - per graph: max 256 coverage tiles (edges halos/cores + nodes), max
    segments 4096;
  - shared monochrome atlas coverage budget: max 1 MiB (1024 x 1024 x 1 B)
    including glyphs; tile allocation fails closed to skip/omit decoration
    rather than unbounded allocation;
  - current-frame tiles are generation-pinned and protected from eviction;
    stale-generation tiles may be evicted LRU only after no reader/frame pin.
  - capsule/round-join coverage rasterization is pure safe Rust, deterministic
    (e.g., squared-distance coverage with fixed subscan sampling), and records
    masks/pixels for the oracle.
- Oracle output: deterministic scene summary (ordered primitives, clips,
  bounds, colors, atlas tile keys, mask digests) plus available software
  oracle pixels; generated via tests/fixtures.

## 4. Complete-scene frame contract

Every scheduled frame:

1. `FramePipeline::begin_frame` obtains a frame ticket.
2. Layout builds complete graph/inspector/chrome geometry, clips, hitboxes from
   retained state.
3. Prepaint tessellates/rasterizes bounded curves/nodes into durable monochrome
   coverage tiles, updates the shared atlas, and emits deterministic
   back-to-front order: explicit background, panels/chrome, violet shaping
   halos (iff shaping active and not degraded), edge cores, node masks/labels,
   then inspector selection/text.
4. Paint builds the native `PrepaintFrame` and calls
   `R9Window::draw_frame` exactly once; the ticket completes only after the
   presentation outcome. No partial upload, `present_damage`, per-rectangle
   `show`, direct flip, vsync path, or telemetry-time-driven repaint.

Idle frames do no layout/prepaint/paint, allocate no tiles, and submit nothing.

Graph/state rules:

- Empty graph retains chrome/panels/inspector header but emits no graph
  primitives (no edge/node/halo primitives).
- Degraded amber takes precedence over violet shaping halo; clearing either
  state removes its primitive on the next complete frame.
- Shaping halo requires `EDGE_FLAG_RBAC_SHAPING || scale_q8 < 255` and not
  degraded.
- Stale/removed nodes/edges and selections disappear next complete frame.
- Compare retained-state incremental output against a deterministic
  from-scratch scene build for identical retained state; never compare against
  a freshly constructed force solver with different retained velocities.
- Inspector shows regime, four base values (Critical/Member/Roads/Anon),
  elastic ceilings where applicable, Member `0.65x bulk / 1.00x meta` in
  heavy regime, Anon bulk gating, full `u64` policy sequence and checked
  R9MS narrow sequence, Q8 anchor, and reconstruction provenance.

## 5. Authenticated principal-capability bridge and inference controls

- Sealed transport exports a verified `PrincipalCapability` containing at
  least provider slot, principal UID, mapped local UID, auth tier, policy
  generation (`u64`), scope id, and effective capability/permission mask. The
  bridge is constructed only from the enclosing authenticated sealed session
  context; missing/invalid/expired bridge fails closed (no anonymous shared
  fallback).
- Inference ownership/session/model load/reset/enumeration decisions use only
  this capability. Unauthenticated `uname`, process name, environment, or
  display context never selects identity or grants control.
- Limits enforced by inference guardrails (M5.3 consumer): bounded active
  sessions (default 32), per-principal ownership, prompt bytes, output bytes,
  token budget, and admission; anonymous principals cannot load/reset models or
  enumerate foreign sessions; model load/reset requires authenticated
  capability permission.
- Scope is remote `/mnt/llm` and exported GPU service only. Controls never
  affect local GPUI `/dev/wsys`, meshviz rendering, display release, or
  presentation. Tests use synthetic fixtures only; no model weights are
  downloaded.
- An executable fixture in `fixtures/inference-bridge-v1.json` pins:
  explicit full-width principal/mapped UID capability claims, anonymous denial,
  valid member ownership, federated provider identity, system pool
  no-implicit-permission, policy generation across `u32::MAX` / `2^32`,
  missing bridge fail-closed, and uname-spoof rejection.

## 6. Fixture vertical slice

`meshviz` initially runs against fixture streams with no live probe dependency:
a standalone shell decodes fixture R9MS/R9CF records, builds deterministic
layout, rasterizes coverage masks, emits a complete ordered `Scene` through
`R9Window::draw_frame` on a software/mock backend, and proves idle skip, one
presentation, atlas sharing/lifetime, empty graph chrome, and deterministic
oracle output. Live sealed transport integrates only after the M4.2 service and
M2 transport gates pass.
