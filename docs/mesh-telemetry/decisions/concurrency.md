# M0.4 Frozen Concurrency, GCRA, Pacing, and Cancellation Contract

Status: frozen M0 contract.

## 1. Rate accumulator ring

`ds/src/rate_ring.rs` is `#![forbid(unsafe_code)]`, `no_std`, fixed-size, and
allocation-free on telemetry paths.

### Representation

- 16 buckets (`RING_BUCKETS = 16`), each `#[repr(align(64))]` and exactly 64
  bytes (`size_of::<RateBucket>() == 64`), one per 64 ms tick
  (`BUCKET_SHIFT_MS = 6`), total horizon 1024 ms.
- Each bucket is a bounded seqlock with a writer CAS claim (a short lock-free
  critical section; CAS retry is lock-free, not wait-free):
  - `seq: AtomicU64` even = stable, odd = writer active; release/acquire
    ordering around all bucket fields.
  - `tick_plus_one: AtomicU64` (0 = never initialized; otherwise tick + 1, so
    tick 0 is representable).
  - `rx_bytes: AtomicU64`, `tx_bytes: AtomicU64`, `rtt_sum_us: AtomicU64`,
    `rtt_samples: AtomicU32`, `auth_drops: AtomicU32`,
    `security_rejects: AtomicU32`, reserved pad.
- Bucket fields form one coherent bucket snapshot. Global cumulative totals,
  RTT EWMA, minimum-RTT epoch, inflight, and flags are independent atomic live
  metrics; a multi-field global snapshot is explicitly approximate where
  independent fields are updated concurrently.

### ABA-safe rotation protocol

Writer claim for `target_tick`:

1. CAS `seq` from even `s` to `s+1` (Acquire).
2. With the writer bit held, load `tick_plus_one`.
3. If empty or `current_tick < target_tick`: zero all bucket payload fields and
   store `target_tick + 1` (rotation).
4. If `current_tick == target_tick`: update in place.
5. If `current_tick > target_tick`: this writer is stale/backward; release the
   bucket without mutation and count the event only in cumulative totals per
   caller policy (bucket mutation skipped).
6. Store payload atomically relative to the lock (single writer), then release
   `seq = s + 2` with Release ordering.

Because tick equality is validated *under* the writer claim (not before it), a
delayed writer paused before a rotation can never charge a recycled bucket:
after rotation its claim observes `current_tick > target_tick` and aborts. No
`ensure_tick -> fetch_add` protocol exists.

Readers use bounded optimistic seqlock retries (`MAX_SEQLOCK_PROBES = 4` per
bucket): load even `s1` Acquire, read payload, Acquire fence, load `s2`; accept
only `s1 == s2`. On exhaustion the bucket is treated as zero-width for that
snapshot (bounded wait-free reader progress); no lock is ever taken.

### Snapshot semantics

- Completed throughput window: ticks `[current_tick - 15, current_tick - 1]`
  (960 ms). Future buckets (`tick > current_tick`) are excluded.
- Warm-up denominator: let `oldest` be the oldest in-range completed bucket
  containing nonzero rx or tx; completed span =
  `min(960, (current_tick - oldest) * 64)` ms, minimum 64 ms. If no completed
  traffic exists, each axis independently falls back to the active bucket over
  `max(16, (now_ms & 63) + 1)` ms. RX and TX fallbacks are independent: RX with
  completed traffic uses the completed window while TX with only active traffic
  uses active elapsed time (and vice versa).
- `window_ms` reports the completed span when completed traffic exists, else
  active elapsed ms, else 0 when idle/cold.
- Backward `now_ms` inputs exclude buckets whose tick is greater than the
  snapshot tick and never underflow; stale writers skip bucket mutation.
- Totals are saturating monotonic `u64` (no wrapping). Cumulative
  authenticated drop and security-reject counters are `u64` saturating.
- Authenticated drops and security rejects have separate bucket fields and
  totals. `recent auth drops` sums buckets in ticks
  `[current_tick - 14, current_tick]` (15 x 64 ms = 960 ms, including active).
  Security rejects never appear in this sum.

### Inflight and RTT

- `record_tx(now, bytes, track_inflight)` adds TX bytes to buckets/totals and,
  only when `track_inflight`, adds to inflight saturating. Retransmissions call
  with `track_inflight = false`: wire bytes count, inflight does not double.
- `retire_inflight(bytes)` saturates subtract; callers retire exactly once per
  tracked frame/ACK/reconciliation. Tests cover exact retirement and
  underflow.
- RTT EWMA (`srtt_us`, `rttvar_us`) updates via a single packed `AtomicU64`
  CAS loop: first sample `(R, R/2)` (clamp >=1); thereafter `srtt' = (7*srtt +
  R)/8`, `var' = (3*var + |srtt - R|)/4`, both >=1 on nonzero sample.
- Minimum-RTT epoch: epoch = `tick >> 8` (256 ticks = 16.384 s), packed
  `(epoch: u32, min_rtt: u32)`. First valid sample of a new epoch resets
  `min_rtt` to that sample even when it is larger than the prior epoch's
  minimum (no assumption `min_rtt <= srtt` during rotation). Snapshot returns
  the stored min only when its epoch equals the snapshot tick's epoch,
  otherwise 0.

## 2. Shared feedback curve and coherent publication

One pure fixed-point curve in `ds::gcra::compute_feedback_scales` is shared by
server and inspector:

- Ratios computed in `u128`, clamped before narrowing:
  `Q_fp10 = clamp_u32((max(srtt,125) * 1024) / max(min_rtt,125))`,
  `J_fp10 = clamp_u32(rttvar * 1024 / max(srtt,125))`.
- BDP = `max(peak_bps * max(min_rtt,250) / 1_000_000, 16_384)` in wide
  arithmetic with saturation; `under_bdp = inflight <= BDP`.
- Regimes and piecewise integer interpolation exactly match the frozen golden
  cases in `fixtures/four-class-v1-golden.json`:
  - Regime 3 (`Q_fp10 > 1638` or `authenticated_window_drops > 0`): Critical
    1024; Member 1024->665 (or 665 on drops); Roads 768->256 (or 256 on drops);
    Anon 154->51 (or 51 on drops). Heavy congestion true.
  - Regime 2 (`Q_fp10 > 1280` or `J_fp10 > 358`): Critical/Member 1024; Roads
    1024->768; Anon 1024->154. The jitter gap `0.25 < J <= 0.35` is closed:
    `J_fp10 > 358` enters Regime 2 (with jitter position
    `(J_fp10 - 358).min(358)`), never silently grants elastic borrow.
  - Regime 0/1: base 1024; elastic Member 2048 and Roads 1536 taper to 1024
    across `Q_fp10` 1177..=1280 when `under_bdp` and `J_fp10 <= 256`; outside
    under-BDP, when `J_fp10 > 256` (including the 0.25..0.35 gap), or when
    server shaping active, elastic is 1024. Critical/Anon never elastic.
  - `J_fp10 <= 256`, `Q_fp10 <= 1177`, under-BDP required for full elastic.
- `Authenticated drops force heavy`: any nonzero authenticated window drop
  forces Regime 3 even when `srtt_us == 0` (cold) and overrides nominal cold.
  Security rejects are not an input.
- `ClassFeedbackScales::nominal()` is all 1024; cold with zero drops yields
  nominal base/elastic (no blind elastic surge). Member Metadata IOPS remain
  1024 in every regime.

### `CachedFeedbackCell` coherent publication

- Two immutable publication slots plus an atomic descriptor. Each slot holds
  `base_fp10[4]` packed u64, `elastic_fp10[4]` packed u64, `flags`/`heavy`,
  `q8` anchor, `feedback_tick`, `published_generation`, and `prev_drop_count`.
- Descriptor `active: AtomicU64 = (generation << 1) | slot_index`; readers load
  descriptor Acquire, read that slot, reload descriptor and require identical
  full value (generation prevents ABA). Bounded retries; on exhaustion return
  the last fully validated published scales (never a mixed generation).
- Publication gate `gate: AtomicU64 = ((tick + 1) << 1) | in_progress`, 0 when
  never published:
  1. Claim only if no publish is in progress and `tick > published_tick` or
     unpublished, via CAS to `in_progress=1`. Tick 0 is publishable.
  2. A stale writer with `tick <= published_tick`, or a reader observing an
     in-progress publish, returns the current coherent publication; no waiting.
     A stalled publisher therefore leaves the previous coherent record readable.
  3. Compute snapshot + delta from the active publication's `prev_drop_count`
     (first publish baseline: zero previous count, delta = current drop total
     saturating; the first publish is explicitly flagged in diagnostics as a
     cold baseline, not a 960 ms latch). Publish into the inactive slot, bump
     `published_generation` by 1, store active descriptor Release, then store
     gate with `in_progress=0` and the new published tick Release.
  4. On contention/stale abort no slot or `prev_drop_count` is changed.
- `diagnostic_scavenger_scale_q8` derives from the published Anon base with the
  nearest/ties-up rule; it is never computed from a mixed read.
- `shaping_active` is true when any published base/elastic scale < 1024 or the
  current-window throttle count > 0; clearing restores false on the next
  publish.

## 3. GCRA meter, reservations, rebase, reset

- `GcraMeter` wraps one `AtomicU64` TAT (`tat_ns`) with `#![forbid(unsafe_code)]`
  and CAS loops (lock-free, not wait-free).
- All math is `u128`, checked/saturating; no overflow panic in release/debug:
  - `cost == 0`: Allowed, no TAT change (still no reservation needed).
  - `rate == u64::MAX` (canonical unlimited only via validated profile):
    Allowed, no TAT change.
  - `rate == 0` or (`burst_units == 0` and `cost > 0`): Throttle with
    `retry_after_ns = u64::MAX` (no credit, never an implicit 4 KiB window),
    TAT unchanged.
  - `cost > burst_units`: explicit oversize rejection: Throttle with
    `retry_after_ns = clamp_u64(inc_ns)`; TAT unchanged. Oversize is never
    allowed accidentally at idle.
  - Otherwise `inc_ns = max(1, floor(cost * 1e9 / rate))` (clamped u64),
    `tau_ns = floor(burst * 1e9 / rate)` clamped u64. `base = max(tat, now)`;
    `next = base + inc` in `u128`; if `next > u64::MAX` => Throttle with
    `retry_after_ns = u64::MAX`, TAT unchanged.
  - `allow_at = next.saturating_sub(tau)`. If `allow_at <= now`: Allowed,
    install `next`. Else `wait = allow_at - now`: if `wait > max_pace_ns`
    => Throttle (TAT not advanced); otherwise Pace{wait_ns} and install `next`.
- Reservation commit/cancel:
  - `reserve(...)` returns a `GcraReservation` token carrying the installed
    increment `delta_ns`, the installed TAT, and a `rate_at_install`.
  - `commit(self)` consumes the token and leaves debt in place (exact-once by
    ownership).
  - `cancel(self, now_ns)` consumes the token and removes exactly its reserved
    time: CAS loop loads current TAT; if current <= installed baseline
    (already elapsed/reset) clamp to `now`; else subtract `delta_ns` with
    floor `now` (`new = current.saturating_sub(delta).max(now)`). Because
    deductions commute with later TAT reservations, cancelling a deferred
    request never leaves uncommitted debt and never creates a negative TAT.
    Dropping a token without calling `commit`/`cancel` leaves debt charged
    (fail-safe; not an implied refund).
  - Any reply path must commit or cancel exactly once; `Tflush`, teardown,
    failed precharge, and deadline timeout cancel; successful dispatch commits.
- Live rate-change debt rebase:
  - `rebase_debt(now_ns, old_rate, new_rate)` changes only time scale, never
    quota allowance identity. `debt_time = TAT.saturating_sub(now)`.
    - old unlimited or new unlimited: clamp TAT to `now` (no accrued time
      debt under an unlimited policy; an unlimited policy does not manufacture
      debt when narrowing—the next charge starts from now).
    - old 0 or new 0: leave TAT unchanged (denied policy does not forgive or
      multiply debt).
    - otherwise `new_debt = ceil(debt_time * old_rate / new_rate)` in u128,
      clamped to u64; `new_tat = now + new_debt`; CAS from observed TAT.
  - Changing quota ID, path, or policy slot without a rate change never calls
    reset/rebase; debt persists across policy generations and bindings.
- Quiescent reset: `reset_if_idle(now_ns) -> bool` CASes TAT to 0 only when
  current TAT <= now; returns false with debt outstanding. Slot reclamation
  requires idle TATs and zero open fids.
- Q8 helper: frozen nearest/ties-up function above; never inverted into exact
  FP10 values.

## 4. Deferred export pacing, Tflush, teardown, and stream credit

Production export integration must satisfy these contracts without sleeping
under the export session lock:

- **Early admission**: quota charge occurs before large frame allocation;
  ExemptControl (`Tversion`, `Tflush`, `Tclunk`, `Tremove` cleanup,
  `Rlease_ack`, `Trekey`, lease control) never touches data/IOPS meters and
  always progresses.
- **Bounded deferred state**: per-session deferred table capped at 64 entries
  and a global/session timer queue bounded; admission failure returns a
  Rerror/backpressure result rather than unbounded allocation. Deferred entry
  holds tag, fid, op class, reservation token, absolute due time, absolute
  deadline, and minimal response metadata; it never holds the session lock
  while waiting.
- **Exact-once reply**: every deferred entry transitions once from `Queued` to
  `Replied` or `Cancelled`. A timer tick emits either the success reply (when
  `now >= due` and `due <= deadline`) or a deadline error reply (when
  `now >= deadline`), commits the reservation, removes the entry, and never
  emits again. A flushed/torn-down entry emits no original reply after its
  cancellation acknowledgement.
- **Tflush**: matching queued deferred tag is removed, reservation cancelled,
  and `Rflush` emitted immediately; the original request never replies later.
  Tags may be reused only after `Rflush` is sent. If the tag already completed,
  normal 9P behavior applies (no double reply).
- **Deadline rebasing**: `EXT_DEADLINE` is relative nanoseconds; every relay
  subtracts residence with the existing checked helper, expired frames are
  dropped with authenticated deadline-drop accounting, and deferred entry
  scheduled success only when due <= remaining deadline at that relay.
- **Teardown/clunk**: connection close, clunk of the fid, rekey, or policy
  demotion cancels all deferred entries for the affected tags/fids, releases
  reservations and fid counts, and permanently suppresses their replies.
- **Control progress**: `Tclunk`, `Tflush`, `Trekey`, lease revoke/ack and
  control-lane traffic complete even when data/IOPS meters are saturated.
- **Replacement credit**: the low 30 bits of advertised `EXT_STREAM_PRIO`
  equal the exact installed `StreamEngine` credit after the reply is applied;
  advertisements replace, never add. Zero rate/burst yields credit 0.
  `StreamEngine` must not clamp to a 4 KiB implicit minimum when policy credit
  is zero. Short reads reconcile the charged bytes to actual bytes emitted
  (refund/cancel unused reservation) exactly once. Failed precharges roll back
  fid/IOPS/byte state. Installing newly advertised credit triggers the
  zero-credit wakeup path so a blocked sender resumes when credit > 0; FIN/clunk
  wakes and retires waiters. Actual credit on server and client must agree.

## 5. Collector transport cancellation contract

- Quiescence (actual `/dev/winid`, `/dev/wctl`, vdesk map/event state) stops
  new probes, invalidates queued generation-checked work, and actively closes
  any in-flight sealed transport request/connection, suppressing
  retransmissions and timers. Local result invalidation alone is not
  cancellation evidence.
- The extended sealed probe client sends `Walk -> Open(OBIN) -> Read -> Clunk`
  as one bounded compound with `SOFT_MOUNT` and relative `EXT_DEADLINE`; it
  reports actual request/response wire bytes including framing to the collector.
- Cancellation acknowledgement must complete within 250 ms. From the
  acknowledgement instant onward the transport emits zero telemetry
  requests/replies/retransmissions/timer packets. Packets before
  acknowledgement and any teardown close frame are recorded separately, never
  hidden from logs.
- Denied targets are cached keyed by target identity + authenticated
  principal/policy state and revalidated only on that target's authenticated
  policy-change notification or explicit operator refresh.
- Collector budgets use integers, reserve worst-case request + max response /
  framing bytes, reconcile actual wire bytes, maintain measured rates while
  idle, enforce the explicit 1,536 B/s idle floor plus burst semantics, and
  reset refill time on quiesce/manual pause so hidden time cannot refill a
  resume burst.
